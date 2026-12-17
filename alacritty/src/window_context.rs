//! Terminal window context.

use std::error::Error;
use std::fs::File;
use std::io::Write;
use std::mem;
use std::rc::Rc;
use std::time::Instant;

use glutin::config::Config as GlutinConfig;
use glutin::display::GetGlDisplay;
#[cfg(all(feature = "x11", not(any(target_os = "macos", windows))))]
use glutin::platform::x11::X11GlConfigExt;
use log::warn;
use serde_json as json;
use winit::event::{Event as WinitEvent, Modifiers, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::raw_window_handle::HasDisplayHandle;
use winit::window::WindowId;

use alacritty_terminal::event::{Event as TerminalEvent, Notify, WindowSize};
use alacritty_terminal::event_loop::Notifier;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::Direction;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::NamedColor;

use crate::cli::{ParsedOptions, TerminalOptions, WindowOptions};
use crate::clipboard::Clipboard;
use crate::config::UiConfig;
use crate::daemon::spawn_daemon;
use crate::display::Display;
use crate::display::color::Rgb;
use crate::display::tab_bar::TabBar;
use crate::display::window::Window;
use crate::event::{
    ActionContext, BELL_CMD_COOLDOWN, Event, EventProxy, Mouse, SearchState, TouchPurpose,
};
#[cfg(unix)]
use crate::logging::LOG_TARGET_IPC_CONFIG;
use crate::message_bar::MessageBuffer;
use crate::scheduler::{Scheduler, TimerId, Topic};
use crate::tab::{Tab, TabId, TabSelection};
use crate::{input, renderer};

/// Event context for one individual Alacritty window.
pub struct WindowContext {
    pub message_buffer: MessageBuffer,
    pub display: Display,
    pub dirty: bool,
    event_queue: Vec<WinitEvent<Event>>,
    tabs: Vec<Tab>,
    active_tab: usize,
    cursor_blink_timed_out: bool,
    modifiers: Modifiers,
    mouse: Mouse,
    touch: TouchPurpose,
    occluded: bool,
    window_config: ParsedOptions,
    config: Rc<UiConfig>,
}

impl WindowContext {
    /// Create initial window context that does bootstrapping the graphics API we're going to use.
    pub fn initial(
        event_loop: &ActiveEventLoop,
        proxy: EventLoopProxy<Event>,
        config: Rc<UiConfig>,
        mut options: WindowOptions,
    ) -> Result<Self, Box<dyn Error>> {
        let raw_display_handle = event_loop.display_handle().unwrap().as_raw();

        let mut identity = config.window.identity.clone();
        options.window_identity.override_identity_config(&mut identity);

        // Windows has different order of GL platform initialization compared to any other platform;
        // it requires the window first.
        #[cfg(windows)]
        let window = Window::new(event_loop, &config, &identity, &mut options)?;
        #[cfg(windows)]
        let raw_window_handle = Some(window.raw_window_handle());

        #[cfg(not(windows))]
        let raw_window_handle = None;

        let gl_display = renderer::platform::create_gl_display(
            raw_display_handle,
            raw_window_handle,
            config.debug.prefer_egl,
        )?;
        let gl_config = renderer::platform::pick_gl_config(&gl_display, raw_window_handle)?;

        #[cfg(not(windows))]
        let window = Window::new(
            event_loop,
            &config,
            &identity,
            &mut options,
            #[cfg(all(feature = "x11", not(any(target_os = "macos", windows))))]
            gl_config.x11_visual(),
        )?;

        // Create context.
        let gl_context =
            renderer::platform::create_gl_context(&gl_display, &gl_config, raw_window_handle)?;

        let display = Display::new(window, gl_context, &config, false)?;

        Self::new(display, config, options, proxy)
    }

    /// Create additional context with the graphics platform other windows are using.
    pub fn additional(
        gl_config: &GlutinConfig,
        event_loop: &ActiveEventLoop,
        proxy: EventLoopProxy<Event>,
        config: Rc<UiConfig>,
        mut options: WindowOptions,
        config_overrides: ParsedOptions,
    ) -> Result<Self, Box<dyn Error>> {
        let gl_display = gl_config.display();

        let mut identity = config.window.identity.clone();
        options.window_identity.override_identity_config(&mut identity);

        // Check if new window will be opened as a tab.
        // This must be done before `Window::new()`, which unsets `window_tabbing_id`.
        #[cfg(target_os = "macos")]
        let tabbed = options.window_tabbing_id.is_some();
        #[cfg(not(target_os = "macos"))]
        let tabbed = false;

        let window = Window::new(
            event_loop,
            &config,
            &identity,
            &mut options,
            #[cfg(all(feature = "x11", not(any(target_os = "macos", windows))))]
            gl_config.x11_visual(),
        )?;

        // Create context.
        let raw_window_handle = window.raw_window_handle();
        let gl_context =
            renderer::platform::create_gl_context(&gl_display, gl_config, Some(raw_window_handle))?;

        let display = Display::new(window, gl_context, &config, tabbed)?;

        let mut window_context = Self::new(display, config, options, proxy)?;

        // Set the config overrides at startup.
        //
        // These are already applied to `config`, so no update is necessary.
        window_context.window_config = config_overrides;

        Ok(window_context)
    }

    /// Create a new terminal window context.
    fn new(
        display: Display,
        config: Rc<UiConfig>,
        options: WindowOptions,
        proxy: EventLoopProxy<Event>,
    ) -> Result<Self, Box<dyn Error>> {
        let tab = Tab::new(
            display.size_info,
            display.window.id(),
            &config,
            &options.terminal_options,
            display.window.title().into(),
            options.window_identity.title.is_some(),
            proxy,
        )?;

        // Create context for the Alacritty window.
        Ok(WindowContext {
            display,
            config,
            tabs: vec![tab],
            active_tab: Default::default(),
            cursor_blink_timed_out: Default::default(),
            message_buffer: Default::default(),
            window_config: Default::default(),
            event_queue: Default::default(),
            modifiers: Default::default(),
            occluded: Default::default(),
            mouse: Default::default(),
            touch: Default::default(),
            dirty: Default::default(),
        })
    }

    /// Create a new tab and activate it.
    pub fn create_tab(
        &mut self,
        proxy: EventLoopProxy<Event>,
        scheduler: &mut Scheduler,
        options: &TerminalOptions,
    ) -> Result<(), Box<dyn Error>> {
        // Account for the tab bar showing up, to avoid resizing the PTY right after startup.
        let mut size_info = self.display.size_info;
        if !self.display.tab_bar.is_visible() {
            size_info.reserve_tab_bar(self.display.window.min_tab_bar_height());
        }

        let title = self.config.window.identity.title.clone();
        let tab = Tab::new(size_info, self.id(), &self.config, options, title, false, proxy)?;

        // Open new tabs next to the active one.
        let index = self.active_tab + 1;
        self.tabs.insert(index, tab);
        self.activate_tab(scheduler, index);

        Ok(())
    }

    /// Change the active tab.
    pub fn select_tab(&mut self, scheduler: &mut Scheduler, selection: TabSelection) {
        match selection.index(self.active_tab, self.tabs.len()) {
            Some(index) if index != self.active_tab => self.activate_tab(scheduler, index),
            _ => (),
        }
    }

    /// Close a tab.
    ///
    /// This returns `false` without closing the tab if it is the only one left.
    pub fn close_tab(&mut self, scheduler: &mut Scheduler, id: TabId) -> bool {
        let index = match self.tabs.iter().position(|tab| tab.id == id) {
            Some(index) => index,
            None => return true,
        };

        if self.tabs.len() == 1 {
            return false;
        }

        // Switch to an adjacent tab before closing the active one.
        if index == self.active_tab {
            let new_index = if index + 1 < self.tabs.len() { index + 1 } else { index - 1 };
            self.activate_tab(scheduler, new_index);
        }

        self.tabs.remove(index);
        if index < self.active_tab {
            self.active_tab -= 1;
        }

        // Hide the tab bar if there's only one tab left.
        self.update_tab_bar();
        self.resize_active_tab();

        // Update the mouse cursor, since the grid might have moved below it.
        self.event_queue.push(Event::new(TerminalEvent::MouseCursorDirty.into(), None).into());

        self.dirty = true;

        true
    }

    /// Switch from the active tab to a different one.
    fn activate_tab(&mut self, scheduler: &mut Scheduler, index: usize) {
        // Stop timers tied to the old tab's terminal.
        let window_id = self.id();
        scheduler.unschedule(TimerId::new(Topic::SelectionScrolling, window_id));
        scheduler.unschedule(TimerId::new(Topic::DelayedSearch, window_id));

        let old_tab = &mut self.tabs[self.active_tab];
        old_tab.title = self.display.window.title().into();
        let is_focused = old_tab.set_focused(false);

        self.active_tab = index;
        let new_tab = &mut self.tabs[index];
        new_tab.set_focused(is_focused);
        self.display.window.set_title(new_tab.title.clone());

        self.update_tab_bar();
        self.display.reset_terminal_state();
        self.resize_active_tab();

        // Update state depending on the terminal's modes.
        for event in [TerminalEvent::CursorBlinkingChange, TerminalEvent::MouseCursorDirty] {
            self.event_queue.push(Event::new(event.into(), None).into());
        }

        self.dirty = true;
    }

    /// Resize the active tab's terminal to match the display.
    ///
    /// Background tabs aren't resized together with the window, so this must be done before any
    /// event is processed, since the display's size is used to access the terminal's grid.
    fn resize_active_tab(&mut self) {
        let tab = &mut self.tabs[self.active_tab];
        let is_searching = tab.search_state.history_index.is_some();
        Self::submit_display_update(
            &mut tab.terminal.lock(),
            &mut self.display,
            &mut tab.notifier,
            &self.message_buffer,
            &mut tab.search_state,
            is_searching,
            &self.config,
        );
    }

    /// Synchronize the displayed tab bar with this window's tabs.
    fn update_tab_bar(&mut self) {
        let is_title_bar = self.display.window.has_title_bar();

        // Avoid unnecessary allocations if there's no tab bar.
        if self.tabs.len() == 1 && !is_title_bar {
            self.display.tab_bar = TabBar::default();
            return;
        }

        let window_title = self.display.window.title();
        let titles = self.tabs.iter().enumerate().map(|(i, tab)| {
            if i == self.active_tab { window_title.into() } else { tab.title.clone() }
        });
        let close_button = self.config.window.tab_close_button;
        self.display.tab_bar = TabBar::new(titles.collect(), self.active_tab, close_button);
        self.display.tab_bar.set_title_bar(is_title_bar);

        // Always recompute the hovered element, since tabs can move below a resting mouse cursor.
        if self.mouse.inside_window {
            let hovered = self.display.tab_bar_element(self.mouse.x, self.mouse.y);
            self.display.tab_bar.set_hovered(hovered);
        }
    }

    /// ID of the active tab.
    pub fn active_tab_id(&self) -> TabId {
        self.tabs[self.active_tab].id
    }

    /// Get the ID of the tab at `index`, or the active tab without an index.
    pub fn tab_id(&self, index: Option<usize>) -> Option<TabId> {
        self.tabs.get(index.unwrap_or(self.active_tab)).map(|tab| tab.id)
    }

    /// Check if a tab should be closed once its terminal exits.
    pub fn closes_on_exit(&self, id: TabId) -> bool {
        self.tabs.iter().any(|tab| tab.id == id && !tab.hold)
    }

    /// Process terminal events for tabs which aren't active.
    pub fn handle_background_event(&mut self, id: TabId, event: TerminalEvent) {
        let index = match self.tabs.iter().position(|tab| tab.id == id) {
            Some(index) => index,
            None => return,
        };

        match event {
            TerminalEvent::Title(title) => self.set_background_title(index, title),
            TerminalEvent::ResetTitle => {
                self.set_background_title(index, self.config.window.identity.title.clone());
            },
            TerminalEvent::Bell => {
                // Set window urgency hint when window is not focused.
                let window_focused = self.tabs[self.active_tab].terminal.lock().is_focused;
                let tab = &mut self.tabs[index];
                if !window_focused && tab.terminal.lock().mode().contains(TermMode::URGENCY_HINTS) {
                    self.display.window.set_urgent(true);
                }

                // Execute bell command.
                if let Some(bell_command) = &self.config.bell.command {
                    if tab.prev_bell_cmd.is_none_or(|i| i.elapsed() >= BELL_CMD_COOLDOWN) {
                        let (program, args) = (bell_command.program(), bell_command.args());
                        #[cfg(not(windows))]
                        let result = spawn_daemon(program, args, tab.master_fd, tab.shell_pid);
                        #[cfg(windows)]
                        let result = spawn_daemon(program, args);

                        if let Err(err) = result {
                            warn!("Unable to launch {program} with args {args:?}: {err}");
                        }

                        tab.prev_bell_cmd = Some(Instant::now());
                    }
                }
            },
            TerminalEvent::ColorRequest(index_color, format) => {
                let tab = &self.tabs[index];
                let color = match tab.terminal.lock().colors()[index_color] {
                    Some(color) => Rgb(color),
                    // Ignore cursor color requests unless it was changed.
                    None if index_color == NamedColor::Cursor as usize => return,
                    None => self.display.colors[index_color],
                };
                tab.notifier.notify(format(color.0).into_bytes());
            },
            TerminalEvent::TextAreaSizeRequest(format) => {
                let tab = &self.tabs[index];

                // Background tabs are resized lazily, so use the terminal's current dimensions.
                let mut size: WindowSize = self.display.size_info.into();
                let terminal = tab.terminal.lock();
                size.num_lines = terminal.screen_lines() as u16;
                size.num_cols = terminal.columns() as u16;
                drop(terminal);

                tab.notifier.notify(format(size).into_bytes());
            },
            TerminalEvent::PtyWrite(text) => self.tabs[index].notifier.notify(text.into_bytes()),
            // Clipboard access is limited to focused terminals, the remaining events only affect
            // what is currently displayed or are handled by the event loop.
            TerminalEvent::ClipboardStore(..)
            | TerminalEvent::ClipboardLoad(..)
            | TerminalEvent::MouseCursorDirty
            | TerminalEvent::CursorBlinkingChange
            | TerminalEvent::Exit
            | TerminalEvent::ChildExit(_)
            | TerminalEvent::Wakeup => (),
        }
    }

    /// Update the title of a tab which isn't active.
    fn set_background_title(&mut self, index: usize, title: String) {
        let tab = &mut self.tabs[index];
        if tab.preserve_title || !self.config.window.dynamic_title {
            return;
        }
        tab.title = title;

        // Redraw the tab bar once the next frame is ready.
        self.dirty = true;
        if self.display.window.has_frame {
            self.display.window.request_redraw();
        }
    }

    /// Update the terminal window to the latest config.
    pub fn update_config(&mut self, new_config: Rc<UiConfig>) {
        let old_config = mem::replace(&mut self.config, new_config);

        // Apply ipc config if there are overrides.
        self.config = self.window_config.override_config_rc(self.config.clone());

        self.display.update_config(&self.config);
        for tab in &self.tabs {
            tab.terminal.lock().set_options(self.config.term_options());
        }

        // Reload cursor if its thickness has changed.
        if (old_config.cursor.thickness() - self.config.cursor.thickness()).abs() > f32::EPSILON {
            self.display.pending_update.set_cursor_dirty();
        }

        if old_config.font != self.config.font {
            let scale_factor = self.display.window.scale_factor as f32;
            // Do not update font size if it has been changed at runtime.
            if self.display.font_size == old_config.font.size().scale(scale_factor) {
                self.display.font_size = self.config.font.size().scale(scale_factor);
            }

            let font = self.config.font.clone().with_size(self.display.font_size);
            self.display.pending_update.set_font(font);
        }

        // Always reload the theme to account for auto-theme switching.
        self.display.window.set_theme(self.config.window.theme());

        // Update display if either padding options or resize increments were changed.
        let window_config = &old_config.window;
        if window_config.padding(1.) != self.config.window.padding(1.)
            || window_config.dynamic_padding != self.config.window.dynamic_padding
            || window_config.resize_increments != self.config.window.resize_increments
        {
            self.display.pending_update.dirty = true;
        }

        // Update title on config reload according to the following table.
        //
        // │cli │ dynamic_title │ current_title == old_config ││ set_title │
        // │ Y  │       _       │              _              ││     N     │
        // │ N  │       Y       │              Y              ││     Y     │
        // │ N  │       Y       │              N              ││     N     │
        // │ N  │       N       │              _              ││     Y     │
        self.tabs[self.active_tab].title = self.display.window.title().into();
        for tab in self.tabs.iter_mut().filter(|tab| !tab.preserve_title) {
            if !self.config.window.dynamic_title || tab.title == old_config.window.identity.title {
                tab.title = self.config.window.identity.title.clone();
            }
        }
        self.display.window.set_title(self.tabs[self.active_tab].title.clone());

        let opaque = self.config.window_opacity() >= 1.;

        // Disable shadows for transparent windows on macOS.
        #[cfg(target_os = "macos")]
        self.display.window.set_has_shadow(opaque);

        #[cfg(target_os = "macos")]
        self.display.window.set_option_as_alt(self.config.window.option_as_alt());

        // Change opacity and blur state.
        self.display.window.set_transparent(!opaque);
        self.display.window.set_blur(self.config.window.blur);

        // Update hint keys.
        self.display.hint_state.update_alphabet(self.config.hints.alphabet());

        // Update cursor blinking.
        let event = Event::new(TerminalEvent::CursorBlinkingChange.into(), None);
        self.event_queue.push(event.into());

        self.dirty = true;
    }

    /// Get reference to the window's configuration.
    #[cfg(unix)]
    pub fn config(&self) -> &UiConfig {
        &self.config
    }

    /// Clear the window config overrides.
    #[cfg(unix)]
    pub fn reset_window_config(&mut self, config: Rc<UiConfig>) {
        // Clear previous window errors.
        self.message_buffer.remove_target(LOG_TARGET_IPC_CONFIG);

        self.window_config.clear();

        // Reload current config to pull new IPC config.
        self.update_config(config);
    }

    /// Add new window config overrides.
    #[cfg(unix)]
    pub fn add_window_config(&mut self, config: Rc<UiConfig>, options: &ParsedOptions) {
        // Clear previous window errors.
        self.message_buffer.remove_target(LOG_TARGET_IPC_CONFIG);

        self.window_config.extend_from_slice(options);

        // Reload current config to pull new IPC config.
        self.update_config(config);
    }

    /// Draw the window.
    pub fn draw(&mut self, scheduler: &mut Scheduler) {
        self.display.window.requested_redraw = false;

        if self.occluded {
            return;
        }

        self.dirty = false;

        // Force the display to process any pending display update.
        self.display.process_renderer_update();

        // Request immediate re-draw if visual bell animation is not finished yet.
        if !self.display.visual_bell.completed() {
            // We can get an OS redraw which bypasses alacritty's frame throttling, thus
            // marking the window as dirty when we don't have frame yet.
            if self.display.window.has_frame {
                self.display.window.request_redraw();
            } else {
                self.dirty = true;
            }
        }

        self.update_tab_bar();

        // Redraw the window.
        let tab = &mut self.tabs[self.active_tab];
        let terminal = tab.terminal.lock();
        self.display.draw(
            terminal,
            scheduler,
            &self.message_buffer,
            &self.config,
            &mut tab.search_state,
        );
    }

    /// Process events for this terminal window.
    pub fn handle_event(
        &mut self,
        #[cfg(target_os = "macos")] event_loop: &ActiveEventLoop,
        event_proxy: &EventLoopProxy<Event>,
        clipboard: &mut Clipboard,
        scheduler: &mut Scheduler,
        event: WinitEvent<Event>,
    ) {
        match event {
            WinitEvent::AboutToWait
            | WinitEvent::WindowEvent { event: WindowEvent::RedrawRequested, .. } => {
                // Skip further event handling with no staged updates.
                if self.event_queue.is_empty() {
                    return;
                }

                // Continue to process all pending events.
            },
            event => {
                self.event_queue.push(event);
                return;
            },
        }

        let tab = &mut self.tabs[self.active_tab];
        let mut terminal = tab.terminal.lock();

        let old_is_searching = tab.search_state.history_index.is_some();

        let context = ActionContext {
            cursor_blink_timed_out: &mut self.cursor_blink_timed_out,
            prev_bell_cmd: &mut tab.prev_bell_cmd,
            message_buffer: &mut self.message_buffer,
            inline_search_state: &mut tab.inline_search_state,
            search_state: &mut tab.search_state,
            modifiers: &mut self.modifiers,
            notifier: &mut tab.notifier,
            display: &mut self.display,
            mouse: &mut self.mouse,
            touch: &mut self.touch,
            dirty: &mut self.dirty,
            occluded: &mut self.occluded,
            terminal: &mut terminal,
            #[cfg(not(windows))]
            master_fd: tab.master_fd,
            #[cfg(not(windows))]
            shell_pid: tab.shell_pid,
            preserve_title: tab.preserve_title,
            config: &self.config,
            event_proxy,
            #[cfg(target_os = "macos")]
            event_loop,
            clipboard,
            scheduler,
        };
        let mut processor = input::Processor::new(context);

        for event in self.event_queue.drain(..) {
            processor.handle_event(event);
        }

        // Process DisplayUpdate events.
        if self.display.pending_update.dirty {
            Self::submit_display_update(
                &mut terminal,
                &mut self.display,
                &mut tab.notifier,
                &self.message_buffer,
                &mut tab.search_state,
                old_is_searching,
                &self.config,
            );
            self.dirty = true;
        }

        if self.dirty || self.mouse.hint_highlight_dirty {
            self.dirty |= self.display.update_highlighted_hints(
                &terminal,
                &self.config,
                &self.mouse,
                self.modifiers.state(),
            );
            self.mouse.hint_highlight_dirty = false;
        }

        // Don't call `request_redraw` when event is `RedrawRequested` since the `dirty` flag
        // represents the current frame, but redraw is for the next frame.
        if self.dirty
            && self.display.window.has_frame
            && !self.occluded
            && !matches!(event, WinitEvent::WindowEvent { event: WindowEvent::RedrawRequested, .. })
        {
            self.display.window.request_redraw();
        }
    }

    /// ID of this terminal context.
    pub fn id(&self) -> WindowId {
        self.display.window.id()
    }

    /// Write the ref test results to the disk.
    pub fn write_ref_test_results(&self) {
        // Dump grid state.
        let mut grid = self.tabs[self.active_tab].terminal.lock().grid().clone();
        grid.initialize_all();
        grid.truncate();

        let serialized_grid = json::to_string(&grid).expect("serialize grid");

        let size_info = &self.display.size_info;
        let size = TermSize::new(size_info.columns(), size_info.screen_lines());
        let serialized_size = json::to_string(&size).expect("serialize size");

        let serialized_config = format!("{{\"history_size\":{}}}", grid.history_size());

        File::create("./grid.json")
            .and_then(|mut f| f.write_all(serialized_grid.as_bytes()))
            .expect("write grid.json");

        File::create("./size.json")
            .and_then(|mut f| f.write_all(serialized_size.as_bytes()))
            .expect("write size.json");

        File::create("./config.json")
            .and_then(|mut f| f.write_all(serialized_config.as_bytes()))
            .expect("write config.json");
    }

    /// Submit the pending changes to the `Display`.
    fn submit_display_update(
        terminal: &mut Term<EventProxy>,
        display: &mut Display,
        notifier: &mut Notifier,
        message_buffer: &MessageBuffer,
        search_state: &mut SearchState,
        old_is_searching: bool,
        config: &UiConfig,
    ) {
        // Compute cursor positions before resize.
        let num_lines = terminal.screen_lines();
        let cursor_at_bottom = terminal.grid().cursor.point.line + 1 == num_lines;
        let origin_at_bottom = if terminal.mode().contains(TermMode::VI) {
            terminal.vi_mode_cursor.point.line == num_lines - 1
        } else {
            search_state.direction == Direction::Left
        };

        display.handle_update(terminal, notifier, message_buffer, search_state, config);

        let new_is_searching = search_state.history_index.is_some();
        if !old_is_searching && new_is_searching {
            // Scroll on search start to make sure origin is visible with minimal viewport motion.
            let display_offset = terminal.grid().display_offset();
            if display_offset == 0 && cursor_at_bottom && !origin_at_bottom {
                terminal.scroll_display(Scroll::Delta(1));
            } else if display_offset != 0 && origin_at_bottom {
                terminal.scroll_display(Scroll::Delta(-1));
            }
        }
    }
}
