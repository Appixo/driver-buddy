//! Driver Buddy: scans this PC for outdated drivers and updates them all from official sources.
//! The app lives here as a library so its tests can run on their own.

pub mod app;
pub mod engine;
pub mod gem;
pub mod mascot;
pub mod motion;
pub mod settings;
pub mod single_instance;
pub mod updater;
pub mod window;
