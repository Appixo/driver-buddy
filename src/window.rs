//! Remembers where the window was: which monitor, its size, and whether it was maximized.
//! (The same code as in Workout Board.)
//!
//! Uses Windows' own window placement. Its "normal" rectangle stays valid while the window is
//! minimized (unlike the current size, which is 0x0 then), and Windows moves a restored window
//! back onto a screen if the monitor it was on is gone.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub maximized: bool,
}

#[cfg(windows)]
mod win {
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct Point {
        pub x: i32,
        pub y: i32,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct RectI {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct WindowPlacement {
        pub length: u32,
        pub flags: u32,
        pub show_cmd: u32,
        pub min_position: Point,
        pub max_position: Point,
        pub normal_position: RectI,
    }

    pub const SW_SHOWNORMAL: u32 = 1;
    pub const SW_SHOWMINIMIZED: u32 = 2;
    pub const SW_SHOWMAXIMIZED: u32 = 3;
    pub const WPF_RESTORETOMAXIMIZED: u32 = 2;

    unsafe extern "system" {
        pub fn GetWindowPlacement(hwnd: isize, placement: *mut WindowPlacement) -> i32;
        pub fn SetWindowPlacement(hwnd: isize, placement: *const WindowPlacement) -> i32;
    }
}

/// The window's normal rectangle and maximized state, or None if Windows can't tell.
#[cfg(windows)]
pub fn get(hwnd: isize) -> Option<Placement> {
    use win::*;
    let mut wp = WindowPlacement {
        length: std::mem::size_of::<WindowPlacement>() as u32,
        ..Default::default()
    };
    if unsafe { GetWindowPlacement(hwnd, &mut wp) } == 0 {
        return None;
    }
    let r = wp.normal_position;
    let maximized = wp.show_cmd == SW_SHOWMAXIMIZED
        || (wp.show_cmd == SW_SHOWMINIMIZED && wp.flags & WPF_RESTORETOMAXIMIZED != 0);
    let p = Placement {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
        maximized,
    };
    sane(&p).then_some(p)
}

/// Puts the window back where it was (Windows keeps it on a screen that exists).
#[cfg(windows)]
pub fn set(hwnd: isize, p: &Placement) {
    use win::*;
    if !sane(p) {
        return;
    }
    let wp = WindowPlacement {
        length: std::mem::size_of::<WindowPlacement>() as u32,
        flags: 0,
        show_cmd: if p.maximized {
            SW_SHOWMAXIMIZED
        } else {
            SW_SHOWNORMAL
        },
        normal_position: RectI {
            left: p.left,
            top: p.top,
            right: p.right,
            bottom: p.bottom,
        },
        ..Default::default()
    };
    unsafe { SetWindowPlacement(hwnd, &wp) };
}

#[cfg(not(windows))]
pub fn get(_hwnd: isize) -> Option<Placement> {
    None
}

#[cfg(not(windows))]
pub fn set(_hwnd: isize, _p: &Placement) {}

/// Ignores nonsense such as a 0x0 window or the off-screen spot Windows parks minimized windows at.
pub fn sane(p: &Placement) -> bool {
    let (w, h) = (p.right - p.left, p.bottom - p.top);
    (300..=20_000).contains(&w)
        && (300..=20_000).contains(&h)
        && p.left > -20_000
        && p.top > -20_000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_broken_sizes() {
        let ok = Placement {
            left: 2000,
            top: -400,
            right: 3080,
            bottom: 1500,
            maximized: false,
        }; // portrait monitor to the right
        assert!(sane(&ok));
        assert!(!sane(&Placement {
            left: -32000,
            top: -32000,
            right: -31840,
            bottom: -31972,
            maximized: false
        }));
        assert!(!sane(&Placement {
            left: 0,
            top: 0,
            right: 80,
            bottom: 103,
            maximized: false
        }));
    }
}
