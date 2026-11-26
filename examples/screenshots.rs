//! Takes the README screenshots: opens the real window with example data for one scene, saves a
//! PNG and closes. Not part of DriverBuddy.exe.
//!
//!     cargo run --release --example screenshots -- <scene> <out.png> [--annotate]
//!
//! Scenes: welcome, updates, installing, done, update-popup. `--annotate` adds the numbered
//! labels used by the README's tour (only for the "updates" scene).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use driver_buddy::app::{DemoScene, DriverBuddyApp};
use driver_buddy::mascot;
use eframe::App;
use eframe::egui::{self, Color32, FontFamily, FontId, Pos2, Stroke};

/// Numbered labels for the overview picture, as (number, x, y) in points from the window's top-left.
const OVERVIEW_LABELS: &[(u8, f32, f32)] = &[
    (1, 171.0, 20.0),  // version
    (2, 318.0, 20.0),  // update available badge
    (3, 479.0, 48.0),  // menu
    (4, 174.0, 116.0), // mascot and speech bubble
    (5, 14.0, 236.0),  // steps and progress
    (6, 26.0, 308.0),  // update list
    (7, 114.0, 672.0), // show details
    (8, 500.0, 660.0), // main action
];

struct Shot {
    app: DriverBuddyApp,
    out: PathBuf,
    annotate: bool,
    frames: u32,
    requested: bool,
    image: Arc<Mutex<Option<Arc<egui::ColorImage>>>>,
}

impl App for Shot {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
        let ctx = ui.ctx().clone();
        if self.annotate {
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::unique("labels"),
            ));
            for &(n, x, y) in OVERVIEW_LABELS {
                let c = Pos2::new(x, y);
                painter.circle_filled(c, 12.0, Color32::from_rgb(0x2B, 0x20, 0x18));
                painter.circle_stroke(c, 12.0, Stroke::new(2.0, Color32::WHITE));
                painter.text(
                    c,
                    egui::Align2::CENTER_CENTER,
                    n.to_string(),
                    FontId::new(13.0, FontFamily::Proportional),
                    Color32::WHITE,
                );
            }
        }

        // Give layout and fonts a few frames to settle, then ask for a screenshot.
        self.frames += 1;
        if self.frames == 20 && !self.requested {
            self.requested = true;
            let slot = self.image.clone();
            ctx.request_screenshot(move |img| *slot.lock().unwrap() = Some(img));
        }
        let image = self.image.lock().unwrap().take();
        if let Some(image) = image {
            let [w, h] = image.size;
            image::save_buffer(
                &self.out,
                image.as_raw(),
                w as u32,
                h as u32,
                image::ExtendedColorType::Rgba8,
            )
            .expect("saving the screenshot failed");
            // Exit directly: a "busy" scene would rightly refuse a normal close and ask to confirm.
            std::process::exit(0);
        }
        ctx.request_repaint();
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    let scene = args
        .get(1)
        .and_then(|s| DemoScene::from_name(s))
        .expect("first argument: a scene name");
    let out = PathBuf::from(args.get(2).expect("second argument: output PNG path"));
    let annotate = args.iter().any(|a| a == "--annotate");

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Driver Buddy")
            .with_inner_size([640.0, 720.0])
            .with_decorations(false)
            .with_resizable(false)
            .with_icon(egui::IconData {
                rgba: mascot::icon_rgba(64),
                width: 64,
                height: 64,
            }),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "Driver Buddy screenshots",
        options,
        Box::new(move |cc| {
            Ok(Box::new(Shot {
                app: DriverBuddyApp::demo(cc, scene),
                out,
                annotate,
                frames: 0,
                requested: false,
                image: Arc::default(),
            }))
        }),
    )
}
