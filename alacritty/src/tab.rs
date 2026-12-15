//! Terminal tabs.

use std::error::Error;
#[cfg(not(windows))]
use std::os::unix::io::{AsRawFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use log::info;
use winit::event_loop::EventLoopProxy;
use winit::window::WindowId;

use alacritty_terminal::event::{Event as TerminalEvent, Notify};
use alacritty_terminal::event_loop::{EventLoop as PtyEventLoop, Msg, Notifier};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::tty;

use crate::cli::TerminalOptions;
use crate::config::UiConfig;
use crate::display::SizeInfo;
use crate::event::{Event, EventProxy, InlineSearchState, SearchState};
#[cfg(windows)]
use crate::shell_integration;

/// Process-wide unique identifier of a tab.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct TabId(u64);

impl TabId {
    fn next() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        Self(NEXT_ID.fetch_add(1, Ordering::Relaxed))
    }
}

/// Target for changing the active tab.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum TabSelection {
    Next,
    Previous,
    Index(usize),
    Last,
}

impl TabSelection {
    /// Resolve the selection to a tab index.
    pub fn index(self, active: usize, count: usize) -> Option<usize> {
        match self {
            Self::Next => Some((active + 1) % count),
            Self::Previous => Some((active + count - 1) % count),
            Self::Index(index) => Some(index).filter(|index| *index < count),
            Self::Last => Some(count - 1),
        }
    }
}

/// Terminal with its PTY, and all the state which isn't shared between a window's tabs.
pub struct Tab {
    pub id: TabId,
    pub terminal: Arc<FairMutex<Term<EventProxy>>>,
    pub notifier: Notifier,
    pub search_state: SearchState,
    pub inline_search_state: InlineSearchState,
    pub prev_bell_cmd: Option<Instant>,
    pub preserve_title: bool,

    /// Keep the tab open after its terminal exits.
    pub hold: bool,

    /// Title of the tab while it's in the background.
    ///
    /// The active tab's title is the title of its window.
    pub title: String,

    #[cfg(not(windows))]
    pub master_fd: RawFd,
    #[cfg(not(windows))]
    pub shell_pid: u32,
}

impl Tab {
    pub fn new(
        size_info: SizeInfo,
        window_id: WindowId,
        config: &UiConfig,
        options: &TerminalOptions,
        title: String,
        preserve_title: bool,
        proxy: EventLoopProxy<Event>,
    ) -> Result<Self, Box<dyn Error>> {
        let mut pty_config = config.pty_config();
        options.override_pty_config(&mut pty_config);

        #[cfg(windows)]
        shell_integration::inject(&mut pty_config);

        info!("PTY dimensions: {:?} x {:?}", size_info.screen_lines(), size_info.columns());

        let id = TabId::next();
        let event_proxy = EventProxy::new(proxy, window_id, id);

        // Create the terminal.
        //
        // This object contains all of the state about what's being displayed. It's
        // wrapped in a clonable mutex since both the I/O loop and display need to
        // access it.
        let terminal = Term::new(config.term_options(), &size_info, event_proxy.clone());
        let terminal = Arc::new(FairMutex::new(terminal));

        // Create the PTY.
        //
        // The PTY forks a process to run the shell on the slave side of the
        // pseudoterminal. A file descriptor for the master side is retained for
        // reading/writing to the shell.
        let pty = tty::new(&pty_config, size_info.into(), window_id.into())?;

        #[cfg(not(windows))]
        let master_fd = pty.file().as_raw_fd();
        #[cfg(not(windows))]
        let shell_pid = pty.child().id();

        // Create the pseudoterminal I/O loop.
        //
        // PTY I/O is ran on another thread as to not occupy cycles used by the
        // renderer and input processing. Note that access to the terminal state is
        // synchronized since the I/O loop updates the state, and the display
        // consumes it periodically.
        let event_loop = PtyEventLoop::new(
            Arc::clone(&terminal),
            event_proxy.clone(),
            pty,
            pty_config.drain_on_exit,
            config.debug.ref_test,
        )?;

        // The event loop channel allows write requests from the event processor
        // to be sent to the pty loop and ultimately written to the pty.
        let loop_tx = event_loop.channel();

        // Kick off the I/O thread.
        let _io_thread = event_loop.spawn();

        // Start cursor blinking, in case `Focused` isn't sent on startup.
        if config.cursor.style().blinking {
            event_proxy.send_event(TerminalEvent::CursorBlinkingChange.into());
        }

        Ok(Self {
            preserve_title,
            terminal,
            title,
            id,
            #[cfg(not(windows))]
            master_fd,
            #[cfg(not(windows))]
            shell_pid,
            hold: options.hold,
            notifier: Notifier(loop_tx),
            inline_search_state: Default::default(),
            prev_bell_cmd: Default::default(),
            search_state: Default::default(),
        })
    }

    /// Update the terminal focus, reporting changes to the running application.
    ///
    /// This returns the previous focus state.
    pub fn set_focused(&mut self, is_focused: bool) -> bool {
        let mut terminal = self.terminal.lock();

        let was_focused = terminal.is_focused;
        terminal.is_focused = is_focused;

        if was_focused != is_focused && terminal.mode().contains(TermMode::FOCUS_IN_OUT) {
            let report: &[u8] = if is_focused { b"\x1b[I" } else { b"\x1b[O" };
            self.notifier.notify(report);
        }

        was_focused
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        // Shutdown the terminal's PTY.
        let _ = self.notifier.0.send(Msg::Shutdown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_selection() {
        assert_eq!(TabSelection::Next.index(0, 3), Some(1));
        assert_eq!(TabSelection::Next.index(2, 3), Some(0));
        assert_eq!(TabSelection::Previous.index(0, 3), Some(2));
        assert_eq!(TabSelection::Previous.index(2, 3), Some(1));
        assert_eq!(TabSelection::Index(2).index(0, 3), Some(2));
        assert_eq!(TabSelection::Index(3).index(0, 3), None);
        assert_eq!(TabSelection::Last.index(0, 3), Some(2));
    }
}
