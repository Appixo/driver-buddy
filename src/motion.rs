//! Motion rules shared by the whole window, so every animation feels like the same app:
//! entrances ease out over 200 ms, exits ease in and are 20% shorter, everyday UI never bounces
//! (only the mascot does, when it celebrates).

use std::time::Instant;

use eframe::egui::{self, Pos2, emath::TSTransform};

/// Entrances: dialogs, menus, list rows.
pub const ENTER: f32 = 0.20;
/// Exits are 20% shorter than entrances.
pub const EXIT: f32 = 0.16;
/// Hover and press colour changes.
pub const HOVER: f32 = 0.10;
/// Delay between list rows when they appear one after another.
pub const STAGGER: f32 = 0.03;

pub fn ease_out(t: f32) -> f32 {
    egui::emath::easing::cubic_out(t.clamp(0.0, 1.0))
}

pub fn ease_in(t: f32) -> f32 {
    egui::emath::easing::cubic_in(t.clamp(0.0, 1.0))
}

pub fn ease_in_out(t: f32) -> f32 {
    egui::emath::easing::cubic_in_out(t.clamp(0.0, 1.0))
}

pub fn secs_since(t0: Instant) -> f32 {
    t0.elapsed().as_secs_f32()
}

/// Whether something (a dialog) is shown, including its entrance and exit animations.
#[derive(Default, Clone)]
pub struct Presence {
    open: bool,
    closing: bool,
    since: Option<Instant>,
}

/// What to draw this frame: `visible` goes 0→1 while entering and 1→0 while leaving.
#[derive(Clone, Copy)]
pub struct Visual {
    pub visible: f32,
    pub closing: bool,
}

impl Presence {
    pub fn show(&mut self) {
        if !self.open || self.closing {
            self.open = true;
            self.closing = false;
            self.since = Some(Instant::now());
        }
    }

    /// Starts the exit animation; the thing disappears once it has played.
    pub fn hide(&mut self) {
        if self.open && !self.closing {
            self.closing = true;
            self.since = Some(Instant::now());
        }
    }

    /// Still entering or leaving, so the window has to keep drawing frames.
    pub fn is_animating(&self) -> bool {
        let elapsed = self.since.map(secs_since).unwrap_or(f32::MAX);
        self.open && (self.closing || elapsed < ENTER)
    }

    /// Open and not on its way out.
    pub fn is_open(&self) -> bool {
        self.open && !self.closing
    }

    /// None when nothing should be drawn. Finishes the exit once it has played.
    pub fn frame(&mut self) -> Option<Visual> {
        if !self.open {
            return None;
        }
        let elapsed = self.since.map(secs_since).unwrap_or(f32::MAX);
        if self.closing {
            let p = elapsed / EXIT;
            if p >= 1.0 {
                self.open = false;
                self.closing = false;
                return None;
            }
            Some(Visual {
                visible: 1.0 - ease_in(p),
                closing: true,
            })
        } else {
            Some(Visual {
                visible: ease_out(elapsed / ENTER),
                closing: false,
            })
        }
    }
}

/// Scales everything on a layer (a dialog, a menu) around `origin`.
pub fn scale_layer(ctx: &egui::Context, layer: egui::LayerId, origin: Pos2, scale: f32) {
    ctx.set_transform_layer(
        layer,
        TSTransform::new(origin.to_vec2() * (1.0 - scale), scale),
    );
}

/// Popovers start at 95% and grow to full size; on the way out they shrink only slightly.
pub fn popover_scale(v: Visual) -> f32 {
    if v.closing {
        0.97 + 0.03 * v.visible
    } else {
        0.95 + 0.05 * v.visible
    }
}
