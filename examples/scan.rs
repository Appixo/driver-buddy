//! Runs a real scan without the window and prints what it finds. Changes nothing.
//!
//!     cargo run --example scan

use std::time::{Duration, Instant};

use driver_buddy::engine::{Msg, Worker};

fn main() {
    let started = Instant::now();
    let worker = Worker::start(eframe::egui::Context::default());
    worker.scan();
    while let Ok(msg) = worker.messages.recv_timeout(Duration::from_secs(180)) {
        let t = started.elapsed().as_secs_f32();
        match msg {
            Msg::Progress { text, level, .. } => println!("{t:5.1}s {level:?}: {text}"),
            Msg::Now(text) => println!("{t:5.1}s   under the bar: {text:?}"),
            Msg::Scanned {
                devices,
                updates,
                hints,
                unreachable,
            } => {
                println!("\n{devices} devices, couldn't reach: {unreachable:?}");
                for u in updates {
                    println!(
                        "UPDATE [{}] {}: {} -> {} ({}) via {}",
                        if u.selected { "x" } else { " " },
                        u.device,
                        u.installed,
                        u.latest,
                        u.size,
                        u.source
                    );
                }
                for h in hints {
                    println!("CARD {} | {} | {}", h.device, h.note, h.url);
                }
                return;
            }
            Msg::Failed(e) => {
                eprintln!("Scan failed: {e}");
                std::process::exit(1);
            }
            _ => {}
        }
    }
    eprintln!("The scan gave no result within 3 minutes.");
    std::process::exit(1);
}
