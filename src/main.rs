// No console window: this is a regular Windows app.
#![windows_subsystem = "windows"]

use std::time::Duration;

use driver_buddy::engine::install;
use driver_buddy::{app, mascot, single_instance};
use eframe::egui;

fn icon() -> egui::IconData {
    egui::IconData {
        rgba: mascot::icon_rgba(64),
        width: 64,
        height: 64,
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    let flag = |name: &str| args.iter().skip(1).any(|a| a == name);

    // `--install <job>`: the elevated helper the window starts for "Update all". No window of its own.
    if args.len() >= 3 && args[1] == "--install" {
        std::process::exit(driver_buddy::engine::run_install_helper(
            std::path::Path::new(&args[2]),
        ));
    }

    // `--uninstall`: what Windows' Installed apps list runs. Shows the uninstall screen.
    if flag("--uninstall") {
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_title("Uninstall Driver Buddy")
                .with_inner_size([440.0, 330.0])
                .with_decorations(false)
                .with_resizable(false)
                .with_icon(icon()),
            centered: true,
            ..Default::default()
        };
        let result = eframe::run_native(
            "Uninstall Driver Buddy",
            options,
            Box::new(|cc| Ok(Box::new(app::UninstallApp::new(cc)))),
        );
        install::run_exit_tasks();
        return result;
    }

    // One window at a time. Right after an update or install (`--wait`), give the old copy a moment to close.
    let wait = if flag("--wait") {
        Duration::from_secs(10)
    } else {
        Duration::ZERO
    };
    if !single_instance::claim(wait) {
        single_instance::focus_existing();
        return Ok(());
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Driver Buddy")
            .with_inner_size([640.0, 720.0])
            .with_min_inner_size([600.0, 640.0])
            // Own title bar instead of the Windows one; app.rs draws the buttons and resize edges.
            .with_decorations(false)
            .with_resizable(true)
            .with_icon(icon()),
        centered: true,
        ..Default::default()
    };
    let result = eframe::run_native(
        "Driver Buddy",
        options,
        Box::new(|cc| Ok(Box::new(app::DriverBuddyApp::new(cc)))),
    );
    install::run_exit_tasks();
    result
}
