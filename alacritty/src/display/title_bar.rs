//! Windows title bar with a title drawn by Alacritty, since the native one can't be centered.
//!
//! The client area is extended to the top of the window, while the native frame is extended into it
//! by the same amount. Windows then draws the background and buttons of the title bar below all
//! transparent pixels, so they always match other windows. It also handles clicks on the title bar,
//! like for dragging, snapping, and the system menu.

use std::cell::Cell;
use std::mem;
use std::ptr;
use std::rc::Rc;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DWMSBT_MAINWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DwmDefWindowProc, DwmExtendFrameIntoClientArea,
    DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, GetSystemMetricsForDpi,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GWL_EXSTYLE, GWL_STYLE, GWLP_WNDPROC, GetClientRect, GetPropW,
    GetWindowLongPtrW, GetWindowRect, HTCAPTION, HTCLIENT, HTCLOSE, HTMAXBUTTON, HTMINBUTTON,
    HTTOP, IsZoomed, NCCALCSIZE_PARAMS, RemovePropW, SM_CXPADDEDBORDER, SM_CYCAPTION,
    SM_CYSIZEFRAME, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SetPropW, SetWindowLongPtrW, SetWindowPos, WINDOWPOS, WM_DPICHANGED, WM_NCCALCSIZE,
    WM_NCDESTROY, WM_NCHITTEST, WM_WINDOWPOSCHANGING, WNDPROC, WS_CAPTION,
};
use windows_sys::core::{PCWSTR, w};

/// Window property storing the title bar's state.
const STATE_PROPERTY: PCWSTR = w!("AlacrittyTitleBar");

/// Width of all native buttons in logical pixels.
const BUTTONS_WIDTH: f32 = 138.;

const EMPTY_RECT: RECT = RECT { left: 0, top: 0, right: 0, bottom: 0 };

/// State shared with the window procedure.
struct State {
    original_proc: WNDPROC,
    height: Cell<i32>,
    dpi_changing: Cell<bool>,
}

/// Title bar of a window.
pub struct TitleBar {
    hwnd: HWND,
    state: Rc<State>,
}

impl TitleBar {
    /// Extend a window's client area over its title bar.
    ///
    /// The window must belong to the current thread. This returns `None` if the native title bar
    /// couldn't be replaced.
    pub fn new(hwnd: HWND) -> Option<Self> {
        unsafe {
            let original_proc = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
            let state = Rc::new(State {
                original_proc: mem::transmute::<isize, WNDPROC>(original_proc),
                height: Default::default(),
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

            // Use the same background as native title bars on Windows 11, since the frame would be
            // black inside of the client area. This fails on older versions, which don't need it.
            let backdrop = DWMSBT_MAINWINDOW;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE as u32,
                &backdrop as *const _ as *const _,
                size_of_val(&backdrop) as u32,
            );

            Some(Self { hwnd, state })
        }
    }

    /// Height of a native title bar in physical pixels.
    pub fn native_height(&self) -> f32 {
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        let caption = unsafe { GetSystemMetricsForDpi(SM_CYCAPTION, dpi) };
        (caption + frame_height(dpi)) as f32
    }

    /// Width of the native buttons in physical pixels.
    pub fn buttons_width(scale_factor: f32) -> f32 {
        (BUTTONS_WIDTH * scale_factor).ceil()
    }

    /// Set the height of the area in which Windows draws the title bar.
    pub fn set_height(&self, height: f32) {
        let height = height as i32;
        if self.state.height.replace(height) != height {
            let margins =
                MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: height, cyBottomHeight: 0 };
            unsafe { DwmExtendFrameIntoClientArea(self.hwnd, &margins) };
        }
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
}

/// Height of the border for resizing the window, including its padding.
fn frame_height(dpi: u32) -> i32 {
    unsafe {
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

/// Get the title bar's element at a distance from the right edge of the window.
fn caption_hit_test(distance: f32, scale_factor: f32) -> u32 {
    let button_width = TitleBar::buttons_width(scale_factor) / 3.;
    match (distance / button_width).ceil() as u32 {
        0 | 1 => HTCLOSE,
        2 => HTMAXBUTTON,
        3 => HTMINBUTTON,
        _ => HTCAPTION,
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

        // Let Windows handle its buttons.
        let mut result = 0;
        if has_frame && DwmDefWindowProc(hwnd, message, wparam, lparam, &mut result) != 0 {
            return result;
        }

        match message {
            WM_NCCALCSIZE if wparam != 0 && has_frame => {
                let params = lparam as *mut NCCALCSIZE_PARAMS;
                let top = (*params).rgrc[0].top;
                let result = original();

                // Maximized windows are larger than the screen by the size of their borders.
                let is_maximized = IsZoomed(hwnd) != 0;
                let inset = if is_maximized { frame_height(GetDpiForWindow(hwnd)) } else { 0 };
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

                let is_maximized = IsZoomed(hwnd) != 0;
                if !is_maximized && point.y < frame_height(GetDpiForWindow(hwnd)) {
                    HTTOP as LRESULT
                } else if point.y < state.height.get() {
                    // Windows doesn't detect its own buttons while the window is maximized.
                    let mut client = EMPTY_RECT;
                    GetClientRect(hwnd, &mut client);
                    let scale_factor = GetDpiForWindow(hwnd) as f32 / 96.;
                    caption_hit_test((client.right - point.x) as f32, scale_factor) as LRESULT
                } else {
                    result
                }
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
                    let dpi = GetDpiForWindow(hwnd);
                    let mut frame = EMPTY_RECT;
                    AdjustWindowRectExForDpi(&mut frame, style, 0, ex_style, dpi);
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
    fn caption_buttons() {
        assert_eq!(caption_hit_test(1., 1.), HTCLOSE);
        assert_eq!(caption_hit_test(46., 1.), HTCLOSE);
        assert_eq!(caption_hit_test(47., 1.), HTMAXBUTTON);
        assert_eq!(caption_hit_test(138., 1.), HTMINBUTTON);
        assert_eq!(caption_hit_test(139., 1.), HTCAPTION);
        assert_eq!(caption_hit_test(139., 2.), HTMAXBUTTON);
    }
}
