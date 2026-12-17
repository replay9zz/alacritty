//! Windows title bar which is drawn by Alacritty, to show the tab bar in place of the native one.
//!
//! Only the top of the native frame is removed. All other borders are kept, so the window's shadow
//! and resizing it from the outside continue to work. Since clicks on the title bar are reported as
//! such to Windows, dragging, snapping, and the system menu are handled natively.

use std::cell::Cell;
use std::mem;
use std::ptr;
use std::rc::Rc;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{RDW_INTERNALPAINT, RedrawWindow, ScreenToClient};
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, GetSystemMetricsForDpi,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GWL_EXSTYLE, GWL_STYLE, GWLP_WNDPROC, GetClientRect, GetPropW,
    GetWindowLongPtrW, GetWindowRect, HTCAPTION, HTCLIENT, HTCLOSE, HTMAXBUTTON, HTMINBUTTON,
    HTTOP, IsZoomed, NCCALCSIZE_PARAMS, PostMessageW, RemovePropW, SC_CLOSE, SC_MAXIMIZE,
    SC_MINIMIZE, SC_RESTORE, SM_CXPADDEDBORDER, SM_CYSIZEFRAME, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetPropW, SetWindowLongPtrW, SetWindowPos, WINDOWPOS,
    WM_DPICHANGED, WM_MOUSEMOVE, WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK,
    WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_SYSCOMMAND,
    WM_WINDOWPOSCHANGING, WNDPROC, WS_CAPTION,
};
use windows_sys::core::{PCWSTR, w};

use crate::display::color::Rgb;
use crate::renderer::rects::RenderRect;

/// Window property storing the title bar's state.
const STATE_PROPERTY: PCWSTR = w!("AlacrittyTitleBar");

/// Minimum height of the title bar in logical pixels.
const MIN_HEIGHT: f32 = 32.;

/// Width of a caption button in logical pixels.
const BUTTON_WIDTH: f32 = 46.;

/// Size of a caption button's icon in logical pixels.
const ICON_SIZE: f32 = 10.;

/// Background of the close button while the mouse is above it.
const CLOSE_BUTTON_HOVER_COLOR: Rgb = Rgb::new(0xc4, 0x2b, 0x1c);

/// Foreground of the close button while the mouse is above it.
const CLOSE_BUTTON_HOVER_ICON_COLOR: Rgb = Rgb::new(0xff, 0xff, 0xff);

const EMPTY_RECT: RECT = RECT { left: 0, top: 0, right: 0, bottom: 0 };

/// Button for controlling the window.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum CaptionButton {
    Minimize,
    Maximize,
    Close,
}

impl CaptionButton {
    /// All buttons, from left to right.
    const ALL: [Self; 3] = [Self::Minimize, Self::Maximize, Self::Close];

    fn hit_test_code(self) -> u32 {
        match self {
            Self::Minimize => HTMINBUTTON,
            Self::Maximize => HTMAXBUTTON,
            Self::Close => HTCLOSE,
        }
    }

    fn from_hit_test_code(code: WPARAM) -> Option<Self> {
        Self::ALL.into_iter().find(|button| button.hit_test_code() as WPARAM == code)
    }
}

/// Areas of the title bar in physical pixels.
#[derive(Default, Debug, Copy, Clone, PartialEq)]
struct Layout {
    /// Height of the title bar.
    height: f32,
    /// End of the area which behaves like a native title bar, starting at the left edge.
    caption_end: f32,
    /// Left edge of the first caption button.
    buttons_start: f32,
    button_width: f32,
}

impl Layout {
    /// Get the hit test code at a position inside the client area.
    fn hit_test(&self, x: f32, y: f32) -> u32 {
        if y >= self.height {
            HTCLIENT
        } else if x >= self.buttons_start {
            let index = ((x - self.buttons_start) / self.button_width) as usize;
            CaptionButton::ALL[index.min(CaptionButton::ALL.len() - 1)].hit_test_code()
        } else if x < self.caption_end {
            HTCAPTION
        } else {
            HTCLIENT
        }
    }
}

/// State shared with the window procedure.
struct State {
    original_proc: WNDPROC,
    layout: Cell<Layout>,
    hovered: Cell<Option<CaptionButton>>,
    pressed: Cell<Option<CaptionButton>>,
    dpi_changing: Cell<bool>,
}

/// Colors of the caption buttons.
pub struct ButtonColors {
    pub background: Rgb,
    pub hover_background: Rgb,
    pub foreground: Rgb,
}

/// Title bar of a window.
pub struct TitleBar {
    hwnd: HWND,
    state: Rc<State>,
}

impl TitleBar {
    /// Replace the native title bar of a window.
    ///
    /// The window must belong to the current thread. This returns `None` if the native title bar
    /// couldn't be replaced.
    pub fn new(hwnd: HWND) -> Option<Self> {
        unsafe {
            let original_proc = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
            let state = Rc::new(State {
                original_proc: mem::transmute::<isize, WNDPROC>(original_proc),
                layout: Default::default(),
                hovered: Default::default(),
                pressed: Default::default(),
                dpi_changing: Default::default(),
            });

            // This reference is released once the window is destroyed.
            let property = Rc::into_raw(state.clone());
            if SetPropW(hwnd, STATE_PROPERTY, property as _) == 0 {
                drop(Rc::from_raw(property));
                return None;
            }
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, window_proc as *const () as isize);

            // Apply the new frame.
            let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
            SetWindowPos(hwnd, ptr::null_mut(), 0, 0, 0, 0, flags);

            Some(Self { hwnd, state })
        }
    }

    /// Minimum height of the title bar in physical pixels.
    pub fn min_height(scale_factor: f32) -> f32 {
        (MIN_HEIGHT * scale_factor).floor()
    }

    /// Width of all caption buttons in physical pixels.
    pub fn buttons_width(scale_factor: f32) -> f32 {
        (BUTTON_WIDTH * scale_factor).floor() * CaptionButton::ALL.len() as f32
    }

    /// Update the areas of the title bar.
    ///
    /// Everything before `caption_end` behaves like a native title bar.
    pub fn set_layout(&self, width: f32, height: f32, caption_end: f32, scale_factor: f32) {
        let buttons_width = Self::buttons_width(scale_factor);
        self.state.layout.set(Layout {
            height,
            caption_end,
            buttons_start: width - buttons_width,
            button_width: buttons_width / CaptionButton::ALL.len() as f32,
        });
    }

    /// Resize the window's client area.
    ///
    /// Winit can't be used for this, since it would add the height of the native title bar.
    pub fn request_inner_size(&self, width: u32, height: u32) {
        unsafe {
            let (mut outer, mut inner) = (EMPTY_RECT, EMPTY_RECT);
            GetWindowRect(self.hwnd, &mut outer);
            GetClientRect(self.hwnd, &mut inner);
            let width = width as i32 + (outer.right - outer.left) - inner.right;
            let height = height as i32 + (outer.bottom - outer.top) - inner.bottom;
            let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
            SetWindowPos(self.hwnd, ptr::null_mut(), 0, 0, width, height, flags);
        }
    }

    /// Add the caption buttons.
    pub fn push_button_rects(
        &self,
        scale_factor: f32,
        colors: &ButtonColors,
        rects: &mut Vec<RenderRect>,
    ) {
        let layout = self.state.layout.get();
        let is_maximized = unsafe { IsZoomed(self.hwnd) != 0 };
        let size = (ICON_SIZE * scale_factor).round();
        let stroke = scale_factor.round().max(1.);

        for (i, button) in CaptionButton::ALL.into_iter().enumerate() {
            let is_hovered = self.state.hovered.get() == Some(button);
            let (bg, fg) = match button {
                CaptionButton::Close if is_hovered => {
                    (CLOSE_BUTTON_HOVER_COLOR, CLOSE_BUTTON_HOVER_ICON_COLOR)
                },
                _ if is_hovered => (colors.hover_background, colors.foreground),
                _ => (colors.background, colors.foreground),
            };

            let button_x = layout.buttons_start + i as f32 * layout.button_width;
            rects.push(RenderRect::new(button_x, 0., layout.button_width, layout.height, bg, 1.));

            let x = button_x + ((layout.button_width - size) / 2.).floor();
            let y = ((layout.height - size) / 2.).floor();
            match button {
                CaptionButton::Minimize => {
                    let y = y + (size / 2.).floor();
                    rects.push(RenderRect::new(x, y, size, stroke, fg, 1.));
                },
                CaptionButton::Maximize if is_maximized => {
                    // The front window covers most of the one behind it.
                    let offset = (2. * scale_factor).round();
                    let size = size - offset;
                    push_outline(x + offset, y, size, stroke, fg, rects);
                    rects.push(RenderRect::new(x, y + offset, size, size, bg, 1.));
                    push_outline(x, y + offset, size, stroke, fg, rects);
                },
                CaptionButton::Maximize => push_outline(x, y, size, stroke, fg, rects),
                CaptionButton::Close => push_cross(x, y, size, stroke, fg, rects),
            }
        }
    }
}

/// Add the outline of a square.
fn push_outline(x: f32, y: f32, size: f32, stroke: f32, color: Rgb, rects: &mut Vec<RenderRect>) {
    let end = size - stroke;
    rects.push(RenderRect::new(x, y, size, stroke, color, 1.));
    rects.push(RenderRect::new(x, y + end, size, stroke, color, 1.));
    rects.push(RenderRect::new(x, y, stroke, size, color, 1.));
    rects.push(RenderRect::new(x + end, y, stroke, size, color, 1.));
}

/// Add two crossing diagonal lines.
fn push_cross(x: f32, y: f32, size: f32, stroke: f32, color: Rgb, rects: &mut Vec<RenderRect>) {
    for row in 0..size as usize {
        let row = row as f32;
        for column in [row, size - 1. - row] {
            // Smooth the edges with translucent pixels on both sides.
            let start = x + column - ((stroke - 1.) / 2.).floor();
            rects.push(RenderRect::new(start - 1., y + row, stroke + 2., 1., color, 0.35));
            rects.push(RenderRect::new(start, y + row, stroke, 1., color, 1.));
        }
    }
}

/// Height of the border for resizing the window, without its invisible padding.
fn resize_border(dpi: u32) -> i32 {
    unsafe { GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) }
}

/// Set the hovered button, and redraw the window if it has changed.
fn set_hovered(hwnd: HWND, state: &State, hovered: Option<CaptionButton>) {
    if state.hovered.replace(hovered) != hovered {
        state.pressed.set(None);
        unsafe { RedrawWindow(hwnd, ptr::null(), ptr::null_mut(), RDW_INTERNALPAINT) };
    }
}

/// Window procedure handling the title bar, before passing messages on to winit.
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let property = GetPropW(hwnd, STATE_PROPERTY) as *const State;
        if property.is_null() {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }

        // Keep the state alive, even if the window is destroyed by this message.
        Rc::increment_strong_count(property);
        let state = Rc::from_raw(property);
        let original = || CallWindowProcW(state.original_proc, hwnd, message, wparam, lparam);

        // Fullscreen windows have no frame.
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let has_frame = style & WS_CAPTION == WS_CAPTION;

        match message {
            WM_NCCALCSIZE if wparam != 0 && has_frame => {
                let params = lparam as *mut NCCALCSIZE_PARAMS;
                let top = (*params).rgrc[0].top;
                let result = original();

                // Maximized windows are larger than the screen by the size of their borders.
                let dpi = GetDpiForWindow(hwnd);
                let inset = if IsZoomed(hwnd) != 0 {
                    resize_border(dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
                } else {
                    0
                };
                (*params).rgrc[0].top = top + inset;

                result
            },
            WM_NCHITTEST if has_frame => {
                let result = original();
                if result != HTCLIENT as LRESULT {
                    return result;
                }

                // Screen coordinates can be negative with multiple monitors.
                let mut point = POINT { x: lparam as i16 as i32, y: (lparam >> 16) as i16 as i32 };
                ScreenToClient(hwnd, &mut point);

                if IsZoomed(hwnd) == 0 && point.y < resize_border(GetDpiForWindow(hwnd)) {
                    return HTTOP as LRESULT;
                }

                state.layout.get().hit_test(point.x as f32, point.y as f32) as LRESULT
            },
            WM_NCMOUSEMOVE => {
                let button = CaptionButton::from_hit_test_code(wparam);
                set_hovered(hwnd, &state, button);
                if button.is_none() {
                    return original();
                }

                let mut event = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut event);
                0
            },
            WM_NCMOUSELEAVE | WM_MOUSEMOVE => {
                set_hovered(hwnd, &state, None);
                original()
            },
            // Windows would draw its own buttons if it handled these clicks.
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK | WM_NCLBUTTONUP => {
                let Some(button) = CaptionButton::from_hit_test_code(wparam) else {
                    return original();
                };

                if message != WM_NCLBUTTONUP {
                    state.pressed.set(Some(button));
                } else if state.pressed.take() == Some(button) {
                    let command = match button {
                        CaptionButton::Minimize => SC_MINIMIZE,
                        CaptionButton::Maximize if IsZoomed(hwnd) != 0 => SC_RESTORE,
                        CaptionButton::Maximize => SC_MAXIMIZE,
                        CaptionButton::Close => SC_CLOSE,
                    };
                    PostMessageW(hwnd, WM_SYSCOMMAND, command as WPARAM, 0);
                }
                0
            },
            WM_DPICHANGED => {
                state.dpi_changing.set(true);
                let result = original();
                state.dpi_changing.set(false);
                result
            },
            // Winit adds the native title bar's height when it resizes the window for a new DPI.
            WM_WINDOWPOSCHANGING if state.dpi_changing.get() && has_frame => {
                let position = lparam as *mut WINDOWPOS;
                if (*position).flags & SWP_NOSIZE == 0 && IsZoomed(hwnd) == 0 {
                    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                    let mut frame = EMPTY_RECT;
                    AdjustWindowRectExForDpi(&mut frame, style, 0, ex_style, GetDpiForWindow(hwnd));
                    (*position).cy += frame.top;
                }
                original()
            },
            WM_NCDESTROY => {
                let result = original();
                RemovePropW(hwnd, STATE_PROPERTY);
                drop(Rc::from_raw(property));
                result
            },
            _ => original(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_test() {
        let layout =
            Layout { height: 32., caption_end: 100., buttons_start: 150., button_width: 50. };
        assert_eq!(layout.hit_test(0., 0.), HTCAPTION);
        assert_eq!(layout.hit_test(99., 31.), HTCAPTION);
        assert_eq!(layout.hit_test(100., 0.), HTCLIENT);
        assert_eq!(layout.hit_test(150., 0.), HTMINBUTTON);
        assert_eq!(layout.hit_test(200., 0.), HTMAXBUTTON);
        assert_eq!(layout.hit_test(299., 31.), HTCLOSE);
        assert_eq!(layout.hit_test(300., 31.), HTCLOSE);
        assert_eq!(layout.hit_test(299., 32.), HTCLIENT);
        assert_eq!(Layout::default().hit_test(0., 0.), HTCLIENT);
    }
}
