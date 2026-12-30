//! The Driver Buddy window.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui::emath::GuiRounding as _;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame,
    Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2,
};

use crate::engine::{self, Level, Msg, UpdateRow, VendorHint, Worker, install};
use crate::mascot::{self, Mood};
use crate::motion::{self, Presence};
use crate::settings::Settings;
use crate::updater::{self, Release};

/// How often a running Driver Buddy looks for a new version of itself.
const UPDATE_CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// Results from the background thread that checks for and downloads app updates.
enum UpdateEvent {
    Checked {
        result: Result<Option<Release>, String>,
        manual: bool,
    },
    Step(updater::Step),
    Applied(Result<PathBuf, String>),
}

const BG: Color32 = Color32::from_rgb(0xF5, 0xF0, 0xE8);
const CARD: Color32 = Color32::WHITE;
const BORDER: Color32 = Color32::from_rgb(0xE6, 0xDC, 0xCF);
const TEXT: Color32 = Color32::from_rgb(0x3D, 0x32, 0x29);
const TITLE: Color32 = Color32::from_rgb(0x2B, 0x20, 0x18);
const MUTED: Color32 = Color32::from_rgb(0x6B, 0x5E, 0x52);
const FAINT: Color32 = Color32::from_rgb(0xA0, 0x8F, 0x80);
const ORANGE: Color32 = Color32::from_rgb(0xD9, 0x77, 0x57);
const SOFT: Color32 = Color32::from_rgb(0xED, 0xE5, 0xDA);
const RED: Color32 = Color32::from_rgb(0xB4, 0x3C, 0x2E);
const GREEN: Color32 = Color32::from_rgb(0x3E, 0x7D, 0x4A);
const AMBER: Color32 = Color32::from_rgb(0xA8, 0x6A, 0x12);

pub struct DriverBuddyApp {
    worker: Worker,
    rows: Vec<UpdateRow>,
    mood: Mood,
    busy: bool,
    scanned_once: bool,
    bubble: String,
    empty_text: String,
    step_text: String,
    /// The device being checked right now; shown instead of `step_text` while there is one.
    now_text: Option<String>,
    /// When `step_text` last changed, for the timer on long, silent steps.
    step_since: Instant,
    /// When the running scan started. None when no scan is running.
    scan_started: Option<Instant>,
    /// Seconds the running download still needs.
    download_left: Option<f32>,
    percent: Option<f32>,
    log: Vec<(Level, String)>,
    last_logged: String,
    details_open: bool,
    /// Height of the options/details/buttons section, measured on the previous frame.
    bottom_height: f32,
    /// Updates finished and Windows wants a restart: show "Restart now" instead of the scan buttons.
    restart_offered: bool,
    confirm_close: Presence,
    allow_close: bool,
    started: Instant,
    blink_until: f64,
    next_blink: f64,
    hints: Vec<VendorHint>,
    settings: Settings,
    // App updates
    update_tx: Sender<UpdateEvent>,
    update_rx: Receiver<UpdateEvent>,
    update: Option<Release>,
    update_dialog: Presence,
    /// Where a running self-update is; None while not updating.
    update_step: Option<updater::Step>,
    /// Installed: when, and the new exe to start after a short "restarting" moment.
    update_done: Option<(Instant, PathBuf)>,
    update_error: Option<String>,
    checking_update: bool,
    last_update_check: Instant,
    // Other dialogs
    setup: Option<Setup>,
    about_dialog: Presence,
    uninstall_dialog: Option<UninstallStage>,
    uninstall_pres: Presence,
    /// When the current update list appeared, for its staggered entrance.
    rows_shown_at: Instant,
    /// When each row in the list starts its entrance (rows arrive live during a scan).
    row_times: Vec<Instant>,
    menu_opened: Instant,
    // Mascot motion: when it last hopped or shook (seconds since start), and the mood it fades from.
    hop_at: Option<f64>,
    shake_at: Option<f64>,
    prev_mood: Mood,
    mood_changed: Instant,
    // Speech bubble crossfade: the text on screen, the text it replaced, and when.
    bubble_shown: String,
    bubble_prev: String,
    bubble_changed: Instant,
    /// When the current Update available badge first appeared, for its entrance.
    update_found_at: Instant,
    // Progress shown on the bar: eases toward the real value, and creeps toward the end of a step
    // that can't measure itself, so it always counts up from 0% to 100%.
    shown_percent: f32,
    ceiling: Option<f32>,
    eta: Option<f32>,
    creep_from: f32,
    creep_since: Instant,
    last_tick: Instant,
    // Window placement: reopen on the monitor and at the size it was left (off in demo scenes).
    remember_window: bool,
    hwnd: Option<isize>,
    placement_restored: bool,
    placement_checked: Instant,
}

impl DriverBuddyApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        updater::cleanup_previous();
        let settings = Settings::load();
        let setup = Self::initial_setup(&settings);
        let mut app = Self::build(cc, Worker::start(cc.egui_ctx.clone()), settings, setup);
        app.remember_window = true;
        app.check_for_update(&cc.egui_ctx, false);
        app
    }

    fn build(
        cc: &eframe::CreationContext<'_>,
        worker: Worker,
        settings: Settings,
        setup: Option<Setup>,
    ) -> Self {
        setup_style(&cc.egui_ctx);
        let (update_tx, update_rx) = channel();
        Self {
            worker,
            rows: Vec::new(),
            mood: Mood::Idle,
            busy: false,
            scanned_once: false,
            bubble: "Hi, I'm Driver Buddy! Press Start scan and I'll check all your drivers."
                .into(),
            empty_text: "Nothing scanned yet.".into(),
            step_text: String::new(),
            now_text: None,
            step_since: Instant::now(),
            scan_started: None,
            download_left: None,
            percent: Some(0.0),
            log: Vec::new(),
            last_logged: String::new(),
            details_open: false,
            bottom_height: 90.0,
            restart_offered: false,
            confirm_close: Presence::default(),
            allow_close: false,
            started: Instant::now(),
            blink_until: 0.0,
            next_blink: 3.0,
            hints: Vec::new(),
            setup,
            settings,
            update_tx,
            update_rx,
            update: None,
            update_dialog: Presence::default(),
            update_step: None,
            update_done: None,
            update_error: None,
            checking_update: false,
            last_update_check: Instant::now(),
            about_dialog: Presence::default(),
            uninstall_dialog: None,
            uninstall_pres: Presence::default(),
            rows_shown_at: Instant::now(),
            row_times: Vec::new(),
            menu_opened: Instant::now(),
            hop_at: None,
            shake_at: None,
            prev_mood: Mood::Idle,
            mood_changed: Instant::now(),
            bubble_shown: String::new(),
            bubble_prev: String::new(),
            bubble_changed: Instant::now(),
            update_found_at: Instant::now(),
            shown_percent: 0.0,
            ceiling: None,
            eta: None,
            creep_from: 0.0,
            creep_since: Instant::now(),
            last_tick: Instant::now(),
            remember_window: false,
            hwnd: None,
            placement_restored: false,
            placement_checked: Instant::now(),
        }
    }

    /// The window filled with example data for one scene, without starting the worker, checking for
    /// updates or touching settings. Used by `examples/screenshots.rs` for the README pictures.
    #[doc(hidden)]
    pub fn demo(cc: &eframe::CreationContext<'_>, scene: DemoScene) -> Self {
        let mut app = Self::build(cc, Worker::idle(), Settings::default(), None);
        let row =
            |device: &str, installed: &str, latest: &str, source: &str, size: &str| UpdateRow {
                device: device.into(),
                installed: installed.into(),
                latest: latest.into(),
                source: source.into(),
                size: size.into(),
                selected: true,
            };
        let rows = vec![
            row(
                "NVIDIA GeForce RTX 4070",
                "621.40",
                "622.07",
                "NVIDIA",
                "1.05 GB",
            ),
            row(
                "Realtek High Definition Audio",
                "6.0.9.1",
                "Realtek Audio Driver Update (6.0.9.9)",
                "Windows Update",
                "40.2 MB",
            ),
            row(
                "Intel Wi-Fi 6E AX211",
                "23.40.0.4",
                "Intel Wireless Driver Update (23.60.1.2)",
                "Windows Update",
                "28.7 MB",
            ),
        ];
        // The example update is always one minor version ahead of this build.
        let next_version = {
            let mut p = updater::current_version()
                .split('.')
                .map(|x| x.parse::<u64>().unwrap_or(0));
            format!("{}.{}.0", p.next().unwrap_or(1), p.next().unwrap_or(0) + 1)
        };
        let notes = "- Shows how long a scan usually takes\n- Icons on the main buttons\n- Friendlier install screens";
        match scene {
            DemoScene::Welcome => {
                app.setup = Some(Setup {
                    screen: SetupScreen::Welcome,
                    desktop_shortcut: true,
                    delete_download: true,
                    download: Some(PathBuf::from("DriverBuddy.exe")),
                });
            }
            DemoScene::Updates => {
                app.scanned_once = true;
                app.rows = rows;
                app.percent = Some(100.0);
                app.step_text = "Scan finished: 3 update(s) found.".into();
                app.bubble = "I checked 242 devices and found 3 update(s). Press Update all, or untick what you'd rather skip.".into();
                app.update = Some(updater::Release::demo(&next_version, notes));
            }
            DemoScene::Installing => {
                app.scanned_once = true;
                app.rows = rows;
                app.busy = true;
                app.mood = Mood::Working;
                app.percent = Some(46.0);
                app.step_text = "Downloading NVIDIA 622.07 (480 of 1,042 MB)".into();
                app.download_left = Some(110.0);
                app.bubble = "On it! Updating 3 drivers. Feel free to grab a coffee.".into();
            }
            DemoScene::Done => {
                app.scanned_once = true;
                app.mood = Mood::Happy;
                app.percent = Some(100.0);
                app.step_text = "All done.".into();
                app.bubble = "Done! 3 drivers updated. Windows needs a restart to finish. Restart now, or later when it suits you.".into();
                app.restart_offered = true;
                app.empty_text = "Everything's installed. Restart when it suits you.".into();
            }
            DemoScene::UpdatePopup => {
                app.scanned_once = true;
                app.mood = Mood::Happy;
                app.percent = Some(100.0);
                app.step_text = "Scan finished: 0 update(s) found.".into();
                app.bubble = "All 242 devices are up to date. Nothing for you to do!".into();
                app.empty_text = "Nothing to update.".into();
                app.update = Some(updater::Release::demo(&next_version, notes));
                app.update_dialog.show();
            }
            DemoScene::Scanning => {
                // Mid-scan: NVIDIA's answer is in, Windows Update is still searching.
                app.scanned_once = true;
                app.busy = true;
                app.mood = Mood::Working;
                app.rows = rows.into_iter().take(1).collect();
                app.percent = Some(52.0);
                app.step_text = "Asking Windows Update...".into();
                app.bubble = "Found 1 so far. Still checking the rest...".into();
                app.settings.scan_secs = vec![22.0, 31.0, 48.0];
                app.scan_started = Some(Instant::now());
            }
            DemoScene::Vendors => {
                let hint = |device: &str, vendor: &str, note: &str| VendorHint {
                    device: device.into(),
                    vendor: vendor.into(),
                    url: if vendor.is_empty() {
                        ""
                    } else {
                        "https://example.com"
                    }
                    .into(),
                    note: note.into(),
                };
                app.scanned_once = true;
                app.mood = Mood::Happy;
                app.percent = Some(100.0);
                app.step_text = "Scan finished: 0 update(s) found.".into();
                app.bubble = "I checked 242 devices and found nothing newer. A few drivers only come from their maker; they're listed below.".into();
                app.empty_text = "Nothing to update.".into();
                app.hints = vec![
                    hint(
                        "AMD: 3 drivers",
                        "AMD",
                        "AMD's own installer has its newest chipset drivers.",
                    ),
                    hint(
                        "Logitech: 8 drivers",
                        "Logitech",
                        "Logitech G HUB updates these.",
                    ),
                    hint("Razer: 9 drivers", "Razer", "Razer Synapse updates these."),
                    hint(
                        "Samsung: 1 driver",
                        "Samsung",
                        "Samsung has its SSD drivers and firmware on its own site.",
                    ),
                    hint(
                        "Other drivers",
                        "",
                        "Only their makers update these: Oracle Corporation, VB-Audio Software.",
                    ),
                    hint(
                        "BIOS 2803 from 2022",
                        "ASUS",
                        "Newer ones often fix security issues. Your board: ROG STRIX B550-A GAMING.",
                    ),
                ];
            }
            DemoScene::Updating => {
                app.scanned_once = true;
                app.mood = Mood::Happy;
                app.percent = Some(100.0);
                app.step_text = "Scan finished: 0 update(s) found.".into();
                app.bubble = "All 242 devices are up to date. Nothing for you to do!".into();
                app.empty_text = "Nothing to update.".into();
                app.update = Some(updater::Release::demo(&next_version, notes));
                app.update_step = Some(updater::Step::Installing);
                app.update_dialog.show();
            }
        }
        app.shown_percent = app.percent.unwrap_or(0.0);
        // Screenshots show everything fully arrived.
        let long_ago = Instant::now()
            .checked_sub(Duration::from_secs(30))
            .unwrap_or_else(Instant::now);
        app.rows_shown_at = long_ago;
        app.row_times = vec![long_ago; app.rows.len()];
        app.bubble_changed = long_ago;
        app.update_found_at = long_ago;
        app.mood_changed = long_ago;
        app.bubble_shown = app.bubble.clone();
        app
    }

    // ------------------------------------------------------------- app updates

    fn check_for_update(&mut self, ctx: &egui::Context, manual: bool) {
        if self.checking_update {
            return;
        }
        self.checking_update = true;
        self.last_update_check = Instant::now();
        if manual {
            self.bubble = "Let me see if there's a newer version of me...".into();
        }
        let tx = self.update_tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(UpdateEvent::Checked {
                result: updater::check(),
                manual,
            });
            ctx.request_repaint();
        });
    }

    fn start_app_update(&mut self, ctx: &egui::Context) {
        let Some(release) = self.update.clone() else {
            return;
        };
        self.update_error = None;
        self.update_step = Some(updater::Step::Downloading(0.0));
        let tx = self.update_tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let progress_tx = tx.clone();
            let progress_ctx = ctx.clone();
            let result = updater::apply(&release, move |f| {
                let _ = progress_tx.send(UpdateEvent::Step(f));
                progress_ctx.request_repaint();
            });
            let _ = tx.send(UpdateEvent::Applied(result));
            ctx.request_repaint();
        });
    }

    fn receive_update_events(&mut self) {
        while let Ok(event) = self.update_rx.try_recv() {
            match event {
                UpdateEvent::Checked { result, manual } => {
                    self.checking_update = false;
                    match result {
                        Ok(Some(release)) => {
                            // Pop up once per version; after "Later" the title-bar badge stays.
                            let dismissed = self.settings.dismissed_update.as_deref()
                                == Some(release.version.as_str());
                            if manual || !dismissed {
                                self.update_dialog.show();
                            }
                            if self.update.is_none() {
                                self.update_found_at = Instant::now();
                            }
                            self.update = Some(release);
                        }
                        Ok(None) if manual => {
                            self.bubble = format!(
                                "You're on the latest version ({}). Nothing to update here!",
                                updater::current_version()
                            );
                        }
                        Err(e) if manual => {
                            self.bubble = format!("I couldn't check for a new version: {e}");
                        }
                        Ok(None) => {}
                        Err(e) => self.add_log(Level::Warn, format!("Update check failed: {e}")),
                    }
                }
                UpdateEvent::Step(step) => {
                    if std::mem::discriminant(&step)
                        != self
                            .update_step
                            .map(|s| std::mem::discriminant(&s))
                            .unwrap_or(std::mem::discriminant(&step))
                    {}
                    self.update_step = Some(step);
                }
                UpdateEvent::Applied(Ok(exe)) => {
                    // Installed. Show that for a moment, then start the new version (see logic()).
                    self.update_done = Some((Instant::now(), exe));
                }
                UpdateEvent::Applied(Err(e)) => {
                    self.update_step = None;
                    self.update_error = Some(e);
                }
            }
        }
    }

    fn uninstall_dialog(&mut self, ctx: &egui::Context) {
        let Some(stage) = self.uninstall_dialog.clone() else {
            return;
        };
        let shown = animated_modal(
            ctx,
            "uninstall-dialog",
            &mut self.uninstall_pres,
            380.0,
            |ui| {
                // Enter picks the safe default, like Windows does: keep it (or close once removed).
                uninstall_body(ui, &stage).or_else(|| {
                    enter_pressed(ui).then(|| match stage {
                        UninstallStage::Done => UninstallAction::Close,
                        _ => UninstallAction::Keep,
                    })
                })
            },
        );
        let Some((action, should_close)) = shown else {
            // The exit animation has finished.
            self.uninstall_dialog = None;
            return;
        };
        let action = action.or_else(|| match (&stage, should_close) {
            (UninstallStage::Done, true) => Some(UninstallAction::Close),
            (_, true) => Some(UninstallAction::Keep),
            _ => None,
        });
        match action {
            Some(UninstallAction::Uninstall) => {
                self.uninstall_dialog = Some(match install::uninstall() {
                    Ok(()) => UninstallStage::Done,
                    Err(e) => UninstallStage::Failed(e),
                });
            }
            Some(UninstallAction::Keep) => self.uninstall_pres.hide(),
            Some(UninstallAction::Close) => {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            None => {}
        }
    }

    fn add_log(&mut self, level: Level, text: String) {
        // Download progress repeats the same message with new numbers; log it once.
        let stem = match text.find(" (") {
            Some(i) if text.ends_with("MB)") => text[..i].to_string(),
            _ => text.clone(),
        };
        if stem == self.last_logged {
            return;
        }
        self.last_logged = stem;
        let stamp = chrono::Local::now().format("%H:%M:%S");
        self.log.push((level, format!("[{stamp}] {text}")));
    }

    fn start_scan(&mut self) {
        self.scanned_once = true;
        self.restart_offered = false;
        self.busy = true;
        self.set_mood(Mood::Working);
        self.rows.clear();
        self.row_times.clear();
        self.percent = Some(0.0);
        self.ceiling = None;
        self.shown_percent = 0.0;
        self.empty_text = "Scanning...".into();
        self.bubble =
            "I'm checking every device and asking NVIDIA and Microsoft what's new...".into();
        self.scan_started = Some(Instant::now());
        self.add_log(Level::Info, "Scan started.".into());
        self.worker.scan();
    }

    fn start_install(&mut self) {
        let picked: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.selected)
            .map(|(i, _)| i)
            .collect();
        if picked.is_empty() {
            self.bubble = "Tick at least one driver and I'll get to work.".into();
            return;
        }
        self.busy = true;
        self.set_mood(Mood::Working);
        self.percent = Some(0.0);
        self.ceiling = None;
        self.shown_percent = 0.0;
        self.bubble = format!(
            "On it! Updating {} driver(s). Feel free to grab a coffee.",
            picked.len()
        );
        self.add_log(Level::Info, format!("Updating {} driver(s).", picked.len()));
        self.worker.install(picked);
    }

    fn restart_now(&mut self) {
        self.add_log(
            Level::Warn,
            "Restarting Windows to finish the updates.".into(),
        );
        self.bubble = "Restarting now. See you in a minute!".into();
        let _ = Command::new("shutdown")
            .args([
                "/r",
                "/t",
                "5",
                "/c",
                "Driver Buddy: restarting to finish driver updates.",
            ])
            .spawn();
    }

    fn receive(&mut self) {
        while let Ok(msg) = self.worker.messages.try_recv() {
            match msg {
                Msg::Now(text) => self.now_text = text,
                Msg::Progress {
                    percent,
                    text,
                    level,
                    ceiling,
                    eta,
                    left,
                } => {
                    match percent {
                        Some(_) => self.ceiling = None,
                        None => {
                            // A step that can't measure itself: creep from here toward its end,
                            // at the pace of how long that step usually takes.
                            if self.ceiling != ceiling || self.eta != eta {
                                self.creep_from = self.shown_percent;
                                self.creep_since = Instant::now();
                            }
                            self.ceiling = ceiling;
                            self.eta = eta;
                        }
                    }
                    self.percent = percent;
                    self.now_text = None;
                    self.download_left = left;
                    if self.step_text != text {
                        self.step_since = Instant::now();
                    }
                    self.step_text = text.clone();
                    self.add_log(level, text);
                }
                Msg::Found(batch) => {
                    // Live results: rows slide in the moment they're found, 30 ms apart.
                    let now = Instant::now();
                    for (j, row) in batch.into_iter().enumerate() {
                        self.rows.push(row);
                        self.row_times
                            .push(now + Duration::from_secs_f32(motion::STAGGER * j as f32));
                    }
                    self.bubble = format!(
                        "Found {} so far. Still checking the rest...",
                        self.rows.len()
                    );
                }
                Msg::Scanned {
                    devices,
                    updates,
                    hints,
                    unreachable,
                } => {
                    self.busy = false;
                    // A scan that couldn't ask everyone says nothing about how long one takes.
                    if let Some(at) = self.scan_started.take()
                        && unreachable.is_empty()
                    {
                        self.settings.add_scan_time(motion::secs_since(at));
                    }
                    // Rows that already arrived live keep their place and entrance; only new ones animate in.
                    let now = Instant::now();
                    let mut times = Vec::with_capacity(updates.len());
                    let mut fresh = 0u32;
                    for row in &updates {
                        let earlier = self
                            .rows
                            .iter()
                            .position(|r| r.device == row.device && r.latest == row.latest)
                            .map(|i| self.row_times[i]);
                        times.push(earlier.unwrap_or_else(|| {
                            fresh += 1;
                            now + Duration::from_secs_f32(motion::STAGGER * (fresh - 1) as f32)
                        }));
                    }
                    self.rows = updates;
                    self.row_times = times;
                    self.rows_shown_at = now;
                    self.hints = hints;
                    if !unreachable.is_empty() {
                        // Never call it up to date when part of the check didn't happen.
                        self.set_mood(Mood::Sad);
                        self.shake_at = Some(self.started.elapsed().as_secs_f64());
                        self.empty_text = "The check isn't complete.".into();
                        let missed = unreachable.join(" and ");
                        self.bubble = if self.rows.is_empty() {
                            format!(
                                "I couldn't check {missed}, so I may have missed something. Scan again, or press Show details to see why."
                            )
                        } else {
                            format!(
                                "I found {} update(s), but couldn't check {missed}. Scan again later for the rest.",
                                self.rows.len()
                            )
                        };
                    } else if self.rows.is_empty() {
                        self.set_mood(Mood::Happy);
                        self.hop_at = Some(self.started.elapsed().as_secs_f64()); // done: a little hop to confirm it
                        self.empty_text = "Nothing to update.".into();
                        self.bubble = if self.hints.is_empty() {
                            format!("All {devices} devices are up to date. Nothing for you to do!")
                        } else {
                            format!(
                                "I checked {devices} devices and found nothing newer. A few drivers only come from their maker; they're listed below."
                            )
                        };
                    } else {
                        self.set_mood(Mood::Idle);
                        self.hop_at = Some(self.started.elapsed().as_secs_f64()); // done: a little hop to confirm it
                        self.bubble = format!(
                            "I checked {devices} devices and found {} update(s). Press Update all, or untick what you'd rather skip.",
                            self.rows.len()
                        );
                    }
                }
                Msg::Installed {
                    results,
                    reboot_needed,
                    stopped,
                } => {
                    self.busy = false;
                    for r in &results {
                        let level = if r.ok { Level::Ok } else { Level::Error };
                        self.add_log(
                            level,
                            format!(
                                "{} {}: {}",
                                if r.ok { "OK  " } else { "FAIL" },
                                r.update,
                                r.detail
                            ),
                        );
                    }
                    if let Some(why) = stopped {
                        // Nothing changed, so the list stays for another try.
                        self.set_mood(Mood::Sad);
                        self.shake_at = Some(self.started.elapsed().as_secs_f64()); // failed: a quick shake
                        self.bubble = format!("I stopped before changing anything: {why}");
                        continue;
                    }
                    let installed = results.iter().filter(|r| r.ok).count();
                    let waiting = results.iter().filter(|r| !r.ok && r.restart).count();
                    let failed = results.len() - installed - waiting;
                    if failed > 0 {
                        self.set_mood(Mood::Sad);
                        self.shake_at = Some(self.started.elapsed().as_secs_f64()); // failed: a quick shake
                        self.bubble = format!(
                            "{installed} of {} updated, but {failed} failed. Show details to see why.",
                            results.len()
                        );
                    } else if waiting > 0 {
                        // Not a failure, not done either: be clear about the one thing left to do.
                        self.set_mood(Mood::Idle);
                        self.bubble = "Almost there! The installer needs a restart to finish. Restart now, and if the update is still listed afterwards, press Update all once more.".into();
                    } else {
                        self.set_mood(Mood::Happy);
                        self.hop_at = Some(self.started.elapsed().as_secs_f64()); // done: a little hop to confirm it
                        self.bubble = format!("Done! {} driver(s) updated.", results.len());
                    }
                    if waiting > 0 {
                        self.restart_offered = true;
                    } else if reboot_needed {
                        self.restart_offered = true;
                        self.bubble.push_str(" Windows needs a restart to finish. Restart now, or later when it suits you.");
                    }
                    self.rows.clear();
                    self.row_times.clear();
                    self.empty_text = if waiting > 0 {
                        "Restart to finish installing.".into()
                    } else if self.restart_offered && failed == 0 {
                        "Everything's installed. Restart when it suits you.".into()
                    } else {
                        "Press Scan again to check for more.".into()
                    };
                }
                Msg::Failed(e) => {
                    self.busy = false;
                    self.scan_started = None;
                    self.set_mood(Mood::Sad);
                    self.shake_at = Some(self.started.elapsed().as_secs_f64()); // failed: a quick shake
                    self.percent = Some(0.0);
                    self.bubble = format!("Oops, something went wrong: {e}");
                    self.add_log(Level::Error, e);
                }
            }
        }
    }

    fn shown_mood(&mut self, t: f64) -> Mood {
        if self.busy {
            if self.mood != Mood::Working {
                self.set_mood(Mood::Working);
            }
            return Mood::Working;
        }
        if self.mood == Mood::Idle {
            if t > self.next_blink {
                self.blink_until = t + 0.15;
                self.next_blink = t + 3.0 + (t * 7.3).sin().abs() * 2.5;
            }
            if t < self.blink_until {
                return Mood::Blink;
            }
        }
        self.mood
    }

    /// True while something on screen is moving and needs every frame: a scan or install, the bar
    /// catching up, a hop, shake or crossfade, rows arriving, the badge appearing,
    /// or a dialog or the menu opening or closing. (Hover and checkbox fades ask egui for
    /// their own frames.)
    fn animating(&self) -> bool {
        let t = self.started.elapsed().as_secs_f64();
        let recent = |at: Instant, secs: f32| motion::secs_since(at) < secs;
        let within = |at: Option<f64>, secs: f64| at.is_some_and(|s| t - s < secs);
        let progress_target = match (self.percent, self.ceiling) {
            (Some(p), _) => p,
            (None, Some(_)) => f32::MAX, // creeping toward the step's end
            (None, None) => self.shown_percent,
        };
        self.busy
            || (progress_target - self.shown_percent).abs() > 0.05
            || within(self.hop_at, 0.8)
            || within(self.shake_at, 0.5)
            || recent(self.mood_changed, 0.2)
            || recent(self.bubble_changed, motion::ENTER + 0.05)
            || recent(self.rows_shown_at, motion::ENTER + 0.05)
            // Rows still sliding in (a row's time can lie slightly ahead, within its batch).
            || self.row_times.iter().any(|t| {
                Instant::now().saturating_duration_since(*t).as_secs_f32() < motion::ENTER + 0.05
            })
            || recent(self.update_found_at, 1.0)
            || recent(self.menu_opened, 0.25)
            || self.update_dialog.is_animating()
            || self.about_dialog.is_animating()
            || self.uninstall_pres.is_animating()
            || self.confirm_close.is_animating()
            || self.update_step.is_some()
    }

    /// Full frame rate (the monitor's, usually 60 Hz) only while something moves. Idle and in front:
    /// 20 frames a second for the mascot's slow breathing and blinks. In the background or minimized:
    /// no frames at all, just one wake-up for the next update check. Clicks, keys and the worker
    /// wake the window up by themselves.
    fn schedule_repaint(&self, ctx: &egui::Context) {
        let (minimized, focused) = ctx.input(|i| {
            (
                i.viewport().minimized.unwrap_or(false),
                i.viewport().focused.unwrap_or(true),
            )
        });
        if minimized {
            ctx.request_repaint_after(
                UPDATE_CHECK_EVERY.saturating_sub(self.last_update_check.elapsed()),
            );
        } else if self.animating() {
            ctx.request_repaint();
        } else if focused {
            ctx.request_repaint_after(Duration::from_millis(50));
        } else {
            ctx.request_repaint_after(
                UPDATE_CHECK_EVERY.saturating_sub(self.last_update_check.elapsed()),
            );
        }
    }

    /// The mascot's vertical offset at time `t` (seconds since start): its gentle bob plus any hop.
    fn body_y(&self, t: f64) -> f32 {
        let bob = if self.busy {
            (t * 8.0).sin() * 4.0
        } else {
            (t * 1.6).sin() * 2.0
        } as f32;
        bob + self.hop_motion(t).1
    }

    /// Hop timeline (celebrating, or when clicked): a short crouch to wind up (anticipation),
    /// a jump along an arc with a little stretch, and a squash on landing that eases back.
    /// Returns (sx, y-offset, sy, x-offset).
    fn hop_motion(&self, t: f64) -> (f32, f32, f32, f32) {
        let Some(start) = self.hop_at else {
            return (1.0, 0.0, 1.0, 0.0);
        };
        let e = (t - start) as f32;
        let (wind, air, land) = (0.12, 0.40, 0.24);
        if e < 0.0 || e > wind + air + land {
            (1.0, 0.0, 1.0, 0.0)
        } else if e < wind {
            let k = motion::ease_out(e / wind);
            (1.0 + 0.08 * k, 0.0, 1.0 - 0.12 * k, 0.0)
        } else if e < wind + air {
            let u = (e - wind) / air;
            let height = 20.0 * (std::f32::consts::PI * u).sin();
            let stretch = 0.08 * (1.0 - u).max(0.0);
            // A small sideways arc, so it doesn't just go straight up and down.
            let drift = 5.0
                * (std::f32::consts::PI * u).sin()
                * if (start * 10.0) as i64 % 2 == 0 {
                    1.0
                } else {
                    -1.0
                };
            (1.0 - stretch * 0.6, -height, 1.0 + stretch, drift)
        } else {
            let k = 1.0 - motion::ease_out((e - wind - air) / land);
            (1.0 + 0.10 * k, 0.0, 1.0 - 0.14 * k, 0.0)
        }
    }

    /// A quick shake when something fails: exaggerated, short feedback.
    fn shake_x(&self, t: f64) -> f32 {
        let Some(start) = self.shake_at else {
            return 0.0;
        };
        let e = (t - start) as f32;
        if !(0.0..0.45).contains(&e) {
            return 0.0;
        }
        5.0 * (e * 42.0).sin() * (1.0 - e / 0.45)
    }

    fn set_mood(&mut self, mood: Mood) {
        if mood != self.mood {
            self.prev_mood = self.mood;
            self.mood_changed = Instant::now();
            self.mood = mood;
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, t: f64) {
        ui.horizontal(|ui| {
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(128.0, 136.0), Sense::click());
            // A click on the mascot makes it hop: a little secondary action, just for fun.
            if resp.clicked() && !self.busy {
                self.hop_at = Some(t);
            }
            let (sx, hop_y, sy, drift) = self.hop_motion(t);
            let lift = -hop_y;
            let feet = Pos2::new(
                rect.center().x + drift + self.shake_x(t),
                rect.top() + 4.0 + 16.0 * 8.0 + self.body_y(t),
            );
            // Soft shadow on the ground: smaller and fainter while it's in the air.
            let ground = Pos2::new(rect.center().x, rect.top() + 4.0 + 16.0 * 8.0 + 2.0);
            let shadow = (1.0 - lift / 40.0).clamp(0.4, 1.0);
            ui.painter().add(egui::Shape::ellipse_filled(
                ground,
                Vec2::new(40.0 * shadow * sx, 5.0 * shadow),
                Color32::from_black_alpha((30.0 * shadow) as u8),
            ));
            // Follow-through: the spark on its head trails the body a moment behind.
            let spark_dy = (self.body_y(t - 0.07) - self.body_y(t)).clamp(-5.0, 5.0);
            let mood = self.shown_mood(t);
            let pose = mascot::Pose {
                sx,
                sy,
                spark_dy,
                alpha: 1.0,
            };
            // Moods crossfade over 150 ms instead of snapping (blinks stay instant).
            let fade = motion::ease_out(motion::secs_since(self.mood_changed) / 0.15);
            if fade < 1.0 && mood != Mood::Blink && self.prev_mood != mood {
                mascot::paint_posed(
                    ui.painter(),
                    feet,
                    8.0,
                    self.prev_mood,
                    mascot::Pose {
                        alpha: 1.0 - fade,
                        ..pose
                    },
                );
                mascot::paint_posed(
                    ui.painter(),
                    feet,
                    8.0,
                    mood,
                    mascot::Pose {
                        alpha: fade,
                        ..pose
                    },
                );
            } else {
                mascot::paint_posed(ui.painter(), feet, 8.0, mood, pose);
            }
            if !self.busy {
                resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            }

            ui.add_space(20.0);
            ui.vertical(|ui| {
                ui.add_space(14.0);
                ui.label(
                    RichText::new("Driver Buddy")
                        .font(FontId::new(30.0, bold()))
                        .color(TITLE),
                );
                ui.add_space(8.0);
                Frame::new()
                    .fill(CARD)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(12.0)
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if self.bubble != self.bubble_shown {
                            self.bubble_prev =
                                std::mem::replace(&mut self.bubble_shown, self.bubble.clone());
                            self.bubble_changed = Instant::now();
                        }
                        // Crossfade: the new text fades in while the old one fades out in the same spot.
                        let fade = motion::ease_out(
                            motion::secs_since(self.bubble_changed) / motion::ENTER,
                        );
                        let top_left = ui.cursor().min;
                        ui.scope(|ui| {
                            ui.multiply_opacity(fade);
                            ui.label(RichText::new(&self.bubble).size(14.5).color(TEXT));
                        });
                        if fade < 1.0 && !self.bubble_prev.is_empty() {
                            let old = ui.painter().layout(
                                self.bubble_prev.clone(),
                                FontId::new(14.5, FontFamily::Proportional),
                                TEXT.gamma_multiply(1.0 - fade),
                                ui.available_width(),
                            );
                            ui.painter().galley(top_left, old, TEXT);
                        }
                    });
            });
        });
    }

    /// How long it takes, where that can be said honestly: a scan from how long the last ones took,
    /// a download from its speed. Windows doesn't say how far a restore point or an install is.
    fn time_hint(&self) -> Option<String> {
        if !self.busy {
            return None;
        }
        if let Some(at) = self.scan_started {
            return Some(scan_hint(&self.settings.scan_secs, motion::secs_since(at)));
        }
        self.download_left.map(left_hint)
    }

    /// The bar, and under it a small line with what's being checked right now.
    fn progress(&self, ui: &mut egui::Ui, t: f64) {
        bar(ui, self.shown_percent, self.busy, t);
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            ui.label(
                RichText::new(format!("{:.0}%", self.shown_percent.floor()))
                    .size(13.0)
                    .color(MUTED)
                    .strong(),
            );
            if let Some(hint) = self.time_hint() {
                ui.label(RichText::new(hint).size(13.0).color(MUTED));
                ui.add_space(4.0);
            }
            let text = self.now_text.as_ref().unwrap_or(&self.step_text);
            // A running timer on long, silent steps, so it's clear they're still going.
            let waited = motion::secs_since(self.step_since) as u64;
            let silent = self.busy && self.now_text.is_none() && self.download_left.is_none();
            let text = if silent && waited >= 8 {
                format!("{text} ({}:{:02})", waited / 60, waited % 60)
            } else {
                text.clone()
            };
            ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                ui.add(egui::Label::new(RichText::new(text).size(13.0).color(TEXT)).truncate());
            });
        });
    }

    /// Moves the shown percentage toward the real one each frame (easing, never backwards within
    /// a job). For a step that can't measure itself it creeps toward the step's end: fast at first,
    /// then slower, stopping just short so the real result can finish it.
    fn tick_progress(&mut self) {
        let dt = self.last_tick.elapsed().as_secs_f32().min(0.1);
        self.last_tick = Instant::now();
        let target = match (self.percent, self.ceiling) {
            (Some(p), _) => p,
            (None, Some(end)) => {
                let t = motion::secs_since(self.creep_since);
                // About 80% of the way at the expected time, then ever slower, never quite there.
                let tau = self.eta.unwrap_or(10.0).max(1.0) / 1.9;
                self.creep_from + (end - self.creep_from) * 0.95 * (1.0 - (-t / tau).exp())
            }
            (None, None) => self.shown_percent,
        };
        let ease = 1.0 - (-dt * 8.0).exp();
        let target = target.max(self.shown_percent);
        self.shown_percent += (target - self.shown_percent) * ease;
        if (target - self.shown_percent).abs() < 0.05 {
            self.shown_percent = target;
        }
    }

    fn update_list(&mut self, ui: &mut egui::Ui, height: f32) {
        Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(10.0)
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // `height` is the card's outer height; take off the padding and border.
                ui.set_height((height - 22.0).max(60.0));
                if self.rows.is_empty() {
                    // During a new scan the previous scan's cards would be stale.
                    let hints = if self.busy {
                        Vec::new()
                    } else {
                        self.hints.clone()
                    };
                    ui.vertical_centered(|ui| {
                        let hints_height = hints.len() as f32 * 54.0;
                        ui.add_space(
                            ((ui.available_height() - hints_height) / 2.0 - 12.0).max(8.0),
                        );
                        // Fades in with the scan result, like the rows do.
                        ui.multiply_opacity(motion::ease_out(
                            motion::secs_since(self.rows_shown_at) / motion::ENTER,
                        ));
                        ui.label(RichText::new(&self.empty_text).size(14.0).color(FAINT));
                    });
                    if !hints.is_empty() {
                        ui.add_space(14.0);
                        egui::ScrollArea::vertical()
                            .id_salt("hints")
                            .auto_shrink([false, false])
                            .show(ui, |ui| vendor_hints(ui, &hints));
                    }
                    return;
                }
                let busy = self.busy;
                let hints = self.hints.clone();
                egui::ScrollArea::vertical()
                    .id_salt("updates")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // Columns: checkbox | device (with its source underneath) | now | new.
                        // Device and New share what the checkbox, Now, gaps and scrollbar leave.
                        let (check_w, now_w, gap) = (22.0, 70.0, 14.0);
                        let flexible =
                            (ui.available_width() - check_w - now_w - 3.0 * gap - 12.0).max(300.0);
                        let (device_w, new_w) = (flexible * 0.46, flexible * 0.54);
                        let pad = 6.0;
                        // Header, aligned with the row contents below.
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            ui.add_space(pad);
                            for (h, w) in [
                                ("", check_w),
                                ("Device", device_w),
                                ("Now", now_w),
                                ("New", new_w),
                            ] {
                                fixed_width(ui, w, |ui| {
                                    ui.label(RichText::new(h).size(12.5).color(MUTED).strong());
                                });
                            }
                        });
                        ui.add_space(6.0);

                        let now = Instant::now();
                        let ctx = ui.ctx().clone();
                        let row_times = self.row_times.clone();
                        for (i, row) in self.rows.iter_mut().enumerate() {
                            // Each row enters when it arrives (staggered within a batch): fade in
                            // while rising 6 px.
                            let since = row_times
                                .get(i)
                                .map(|t| now.saturating_duration_since(*t).as_secs_f32())
                                .unwrap_or(f32::MAX);
                            let appear = motion::ease_out(since / motion::ENTER);
                            let rise = (6.0 * (1.0 - appear)).round() as i8;
                            let check_t = ctx.animate_bool_with_time(
                                ui.scope_id().with(("check", i)),
                                row.selected,
                                0.12,
                            );
                            let bg = ui.painter().add(egui::Shape::Noop);
                            let cells = ui.scope(|ui| {
                                ui.multiply_opacity(appear);
                                // Top and bottom padding trade places as it rises, so the height stays put.
                                Frame::new()
                                    .inner_margin(Margin {
                                        left: pad as i8,
                                        right: pad as i8,
                                        top: 6 + rise,
                                        bottom: 12 - rise,
                                    })
                                    .show(ui, |ui| {
                                        ui.horizontal_top(|ui| {
                                            ui.spacing_mut().item_spacing.x = gap;
                                            fixed_width(ui, check_w, |ui| {
                                                let (r, _) = ui.allocate_exact_size(
                                                    Vec2::new(check_w, 20.0),
                                                    Sense::hover(),
                                                );
                                                checkmark_box(
                                                    ui.painter(),
                                                    Pos2::new(r.left(), r.top() + 1.0),
                                                    check_t,
                                                    busy,
                                                );
                                            });
                                            fixed_width(ui, device_w, |ui| {
                                                ui.spacing_mut().item_spacing.y = 2.0;
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&row.device).color(TEXT),
                                                    )
                                                    .wrap()
                                                    .selectable(false),
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(format!(
                                                            "via {}",
                                                            row.source
                                                        ))
                                                        .size(12.0)
                                                        .color(FAINT),
                                                    )
                                                    .selectable(false),
                                                );
                                            });
                                            fixed_width(ui, now_w, |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&row.installed).color(TEXT),
                                                    )
                                                    .selectable(false),
                                                );
                                            });
                                            fixed_width(ui, new_w, |ui| {
                                                ui.spacing_mut().item_spacing.y = 2.0;
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&row.latest).color(TEXT),
                                                    )
                                                    .wrap()
                                                    .selectable(false),
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&row.size)
                                                            .size(12.0)
                                                            .color(FAINT),
                                                    )
                                                    .selectable(false),
                                                );
                                            });
                                        });
                                    });
                            });
                            // The whole row ticks or unticks the driver: a much bigger target than the box.
                            let rect = cells.response.rect;
                            let sense = if busy { Sense::hover() } else { Sense::click() };
                            let resp = ui.interact(rect, ui.scope_id().with(("row", i)), sense);
                            if resp.clicked() {
                                row.selected = !row.selected;
                            }
                            let hover_t = ctx.animate_bool_with_time(
                                resp.id.with("hover"),
                                resp.hovered() && !busy,
                                motion::HOVER,
                            );
                            let held = !busy && resp.is_pointer_button_down_on();
                            let fill = if held {
                                SOFT
                            } else {
                                BG.gamma_multiply(hover_t * appear)
                            };
                            ui.painter().set(
                                bg,
                                egui::Shape::rect_filled(rect, CornerRadius::same(8), fill),
                            );
                            if !busy {
                                resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                            }
                        }
                        if !hints.is_empty() {
                            ui.add_space(14.0);
                            vendor_hints(ui, &hints);
                        }
                    });
            });
    }

    /// The log panel, shown above the bottom row while "Show details" is on.
    fn details(&mut self, ui: &mut egui::Ui) {
        if self.details_open {
            Frame::new()
                .fill(CARD)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(8.0)
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .id_salt("log")
                        .max_height(110.0)
                        .auto_shrink([false, false])
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for (level, line) in &self.log {
                                let color = match level {
                                    Level::Info => TEXT,
                                    Level::Ok => GREEN,
                                    Level::Warn => AMBER,
                                    Level::Error => RED,
                                };
                                ui.label(RichText::new(line).monospace().size(11.5).color(color));
                            }
                        });
                    if link(ui, "Open log folder").clicked() {
                        let _ = std::fs::create_dir_all(engine::logs_dir());
                        let _ = Command::new("explorer").arg(engine::logs_dir()).spawn();
                    }
                });
            ui.add_space(10.0);
        }
    }

    /// Bottom row: the details toggle on the left, one main action on the right.
    fn bottom_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let label = if self.details_open {
                "Hide details"
            } else {
                "Show details"
            };
            if link(ui, label).clicked() {
                self.details_open = !self.details_open;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.restart_offered {
                    if pill_icon(ui, Some(Icon::Restart), "Restart now", true, true).clicked() {
                        self.restart_now();
                    }
                    ui.add_space(6.0);
                    if pill(ui, "Later", false, true).clicked() {
                        self.restart_offered = false;
                    }
                } else if !self.rows.is_empty() {
                    let label = if self.rows.iter().all(|r| r.selected) {
                        "Update all"
                    } else {
                        "Update selected"
                    };
                    if pill_icon(ui, Some(Icon::Download), label, true, !self.busy).clicked() {
                        self.start_install();
                    }
                    ui.add_space(6.0);
                    if pill_icon(ui, Some(Icon::Search), "Scan again", false, !self.busy).clicked()
                    {
                        self.start_scan();
                    }
                } else {
                    let label = if self.scanned_once {
                        "Scan again"
                    } else {
                        "Start scan"
                    };
                    if pill_icon(ui, Some(Icon::Search), label, true, !self.busy).clicked() {
                        self.start_scan();
                    }
                }
            });
        });
    }

    /// Custom title bar: drag to move, double-click to maximize, mascot + name, and the
    /// menu, minimize, maximize and close buttons in the app's colors.
    fn title_bar(&mut self, ui: &mut egui::Ui) {
        let height = 38.0;
        let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
        let (bar, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), height),
            Sense::click_and_drag(),
        );
        if response.double_clicked() {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        } else if response.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let painter = ui.painter();
        mascot::paint(
            painter,
            Pos2::new(bar.left() + 14.0, bar.top() + 9.0),
            1.25,
            Mood::Idle,
        );
        let name = painter.text(
            Pos2::new(bar.left() + 42.0, bar.center().y),
            egui::Align2::LEFT_CENTER,
            "Driver Buddy",
            FontId::new(13.0, FontFamily::Proportional),
            MUTED,
        );
        // The version, quietly next to the name: handy when someone reports a problem.
        painter.text(
            Pos2::new(name.right() + 8.0, bar.center().y),
            egui::Align2::LEFT_CENTER,
            format!("v{}", updater::current_version()),
            FontId::new(12.0, FontFamily::Proportional),
            FAINT,
        );

        let button = Vec2::new(46.0, height);
        let close_rect = Rect::from_min_size(Pos2::new(bar.right() - button.x, bar.top()), button);
        let max_rect =
            Rect::from_min_size(Pos2::new(close_rect.left() - button.x, bar.top()), button);
        let min_rect =
            Rect::from_min_size(Pos2::new(max_rect.left() - button.x, bar.top()), button);
        let menu_rect =
            Rect::from_min_size(Pos2::new(min_rect.left() - button.x, bar.top()), button);

        let hand = egui::CursorIcon::PointingHand;
        let close = ui
            .interact(
                close_rect,
                ui.scope_id().with("title-close"),
                Sense::click(),
            )
            .on_hover_text("Close")
            .on_hover_cursor(hand);
        let maximize = ui
            .interact(max_rect, ui.scope_id().with("title-max"), Sense::click())
            .on_hover_text(if maximized { "Restore" } else { "Maximize" })
            .on_hover_cursor(hand);
        let minimize = ui
            .interact(min_rect, ui.scope_id().with("title-min"), Sense::click())
            .on_hover_text("Minimize")
            .on_hover_cursor(hand);
        let menu = ui
            .interact(menu_rect, ui.scope_id().with("title-menu"), Sense::click())
            .on_hover_text("Menu")
            .on_hover_cursor(egui::CursorIcon::PointingHand);

        // "Update available" badge, so a dismissed update stays one click away.
        if let Some(release) = &self.update {
            let text = "Update available";
            let galley =
                ui.painter()
                    .layout_no_wrap(text.into(), FontId::new(12.5, bold()), Color32::WHITE);
            let size = Vec2::new(galley.size().x + 22.0, 24.0);
            let badge = Rect::from_min_size(
                Pos2::new(
                    menu_rect.left() - size.x - 6.0,
                    bar.center().y - size.y / 2.0,
                ),
                size,
            );
            let resp = ui
                .interact(badge, ui.scope_id().with("title-update"), Sense::click())
                .on_hover_text(format!("Version {} is ready to install", release.version))
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let (hover_t, _) = press_feedback(ui, &resp, false);
            let fill = mix(ORANGE, Color32::from_rgb(0xC9, 0x66, 0x47), hover_t);
            // Fades in when it first appears, then sends out one gentle ring so it's noticed.
            let age = motion::secs_since(self.update_found_at);
            let appear = motion::ease_out(age / motion::ENTER);
            ui.painter()
                .rect_filled(badge, 12.0, fill.gamma_multiply(appear));
            let ring = ((age - 0.25) / 0.7).clamp(0.0, 1.0);
            if ring > 0.0 && ring < 1.0 {
                let k = motion::ease_out(ring);
                ui.painter().rect_stroke(
                    badge.expand(6.0 * k),
                    12.0 + 6.0 * k,
                    Stroke::new(2.0, ORANGE.gamma_multiply(0.5 * (1.0 - k))),
                    StrokeKind::Outside,
                );
            }
            ui.painter().galley(
                badge.center() - galley.size() / 2.0,
                galley,
                Color32::WHITE.gamma_multiply(appear),
            );
            if resp.clicked() {
                self.update_dialog.show();
            }
        }

        let painter = ui.painter();
        for (resp, rect) in [
            (&minimize, min_rect),
            (&maximize, max_rect),
            (&menu, menu_rect),
        ] {
            let t = ui.ctx().animate_bool_with_time(
                resp.id.with("hover"),
                resp.hovered(),
                motion::HOVER,
            );
            if t > 0.0 {
                painter.rect_filled(rect, 0.0, SOFT.gamma_multiply(t));
            }
        }
        // Maximize: one square. Restore: two overlapping squares, like Windows.
        let c = max_rect.center();
        let line = Stroke::new(1.1, TEXT);
        if maximized {
            let back = Rect::from_min_size(Pos2::new(c.x - 3.0, c.y - 6.0), Vec2::splat(8.0));
            let front = Rect::from_min_size(Pos2::new(c.x - 5.0, c.y - 3.5), Vec2::splat(8.0));
            painter.line_segment([back.left_top(), back.right_top()], line);
            painter.line_segment(
                [back.right_top(), back.right_bottom() - Vec2::new(0.0, 2.5)],
                line,
            );
            painter.rect_filled(front, 0.0, if maximize.hovered() { SOFT } else { BG });
            painter.rect_stroke(front, 0.0, line, StrokeKind::Inside);
        } else {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::splat(10.0)),
                0.0,
                line,
                StrokeKind::Inside,
            );
        }
        let c = menu_rect.center();
        for dx in [-6.0, 0.0, 6.0] {
            painter.circle_filled(Pos2::new(c.x + dx, c.y), 1.6, TEXT);
        }
        let close_t =
            ui.ctx()
                .animate_bool_with_time(close.id.with("hover"), close.hovered(), motion::HOVER);
        if close_t > 0.0 {
            painter.rect_filled(
                close_rect,
                0.0,
                Color32::from_rgb(0xC4, 0x2B, 0x1C).gamma_multiply(close_t),
            );
        }
        let close_color = mix(TEXT, Color32::WHITE, close_t);
        let c = min_rect.center();
        painter.line_segment(
            [Pos2::new(c.x - 5.0, c.y), Pos2::new(c.x + 5.0, c.y)],
            Stroke::new(1.2, TEXT),
        );
        let c = close_rect.center();
        let s = Stroke::new(1.2, close_color);
        painter.line_segment(
            [
                Pos2::new(c.x - 5.0, c.y - 5.0),
                Pos2::new(c.x + 5.0, c.y + 5.0),
            ],
            s,
        );
        painter.line_segment(
            [
                Pos2::new(c.x - 5.0, c.y + 5.0),
                Pos2::new(c.x + 5.0, c.y - 5.0),
            ],
            s,
        );

        if minimize.clicked() {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if maximize.clicked() {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }
        if close.clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }

        let ctx = ui.ctx().clone();
        // Fixed width, opening below the ⋯ button and lined up with its right edge.
        if menu.clicked() {
            self.menu_opened = Instant::now();
        }
        let menu_fade = motion::ease_out(motion::secs_since(self.menu_opened) / 0.18);
        let popup = egui::Popup::menu(&menu)
            .width(MENU_WIDTH)
            .align(egui::RectAlign::BOTTOM_END)
            .gap(4.0)
            .show(|ui| {
                ui.multiply_opacity(menu_fade);
                ui.set_width(MENU_WIDTH);
                let installed = install::is_installed_copy();
                let check_label = if self.checking_update {
                    "Checking for updates..."
                } else {
                    "Check for updates"
                };
                if menu_item(ui, check_label, !self.checking_update).clicked() {
                    self.check_for_update(&ctx, true);
                }
                if let Some(release) = &self.update {
                    if menu_item(ui, &format!("Update to version {}", release.version), true)
                        .clicked()
                    {
                        self.update_dialog.show();
                    }
                }
                if !installed && menu_item(ui, "Install on this PC", true).clicked() {
                    self.open_setup();
                }
                if menu_item(ui, "Open log folder", true).clicked() {
                    let _ = std::fs::create_dir_all(engine::logs_dir());
                    let _ = Command::new("explorer").arg(engine::logs_dir()).spawn();
                }
                if menu_item(ui, "About Driver Buddy", true).clicked() {
                    self.about_dialog.show();
                }
                if installed {
                    ui.separator();
                    if menu_item(ui, "Uninstall Driver Buddy", !self.busy).clicked() {
                        self.uninstall_dialog = Some(UninstallStage::Confirm);
                        self.uninstall_pres.show();
                    }
                }
            });
        // The menu grows out of the ⋯ button (its top-right corner) and fades in, 180 ms.
        if let Some(popup) = popup {
            let v = motion::ease_out(motion::secs_since(self.menu_opened) / 0.18);
            motion::scale_layer(
                &ctx,
                popup.response.layer_id,
                popup.response.rect.right_top(),
                0.95 + 0.05 * v,
            );
        }
    }

    fn update_dialog(&mut self, ctx: &egui::Context) {
        let Some(release) = self.update.clone() else {
            return;
        };
        // Not on top of the setup screens; the title-bar badge still shows.
        if self.setup.is_some() {
            return;
        }
        let downloading = self.update_step;
        let done = self.update_done.is_some();
        let (update_error, busy) = (self.update_error.clone(), self.busy);
        let shown = animated_modal(ctx, "update-dialog", &mut self.update_dialog, 400.0, |ui| {
            let mut action = None;
            if let Some(step) = downloading {
                ui.label(
                    RichText::new("Updating Driver Buddy")
                        .font(FontId::new(19.0, bold()))
                        .color(TITLE),
                );
                ui.add_space(12.0);
                let (percent, text) = match (done, step) {
                    (true, _) => (100.0, "Installed! Restarting Driver Buddy...".to_string()),
                    (false, updater::Step::Downloading(p)) => (
                        90.0 * p,
                        format!(
                            "Downloading version {}... {:.0}%",
                            release.version,
                            (p * 100.0).floor()
                        ),
                    ),
                    (false, updater::Step::Checking) => {
                        (94.0, "Checking the download is genuine...".to_string())
                    }
                    (false, updater::Step::Installing) => {
                        (97.0, format!("Installing version {}...", release.version))
                    }
                };
                let t = ui.input(|i| i.time);
                bar(ui, percent, !done, t);
                ui.label(RichText::new(text).color(TEXT));
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Driver Buddy restarts by itself when it's done.")
                        .size(12.5)
                        .color(MUTED),
                );
                return None;
            }
            ui.label(
                RichText::new("A new version is ready")
                    .font(FontId::new(19.0, bold()))
                    .color(TITLE),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "Driver Buddy {} is available. You have {}.",
                    release.version,
                    updater::current_version()
                ))
                .color(TEXT),
            );
            if !release.notes.is_empty() {
                ui.add_space(12.0);
                ui.label(RichText::new("What's new").size(12.5).color(MUTED).strong());
                ui.add_space(4.0);
                Frame::new()
                    .fill(BG)
                    .corner_radius(8.0)
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt("release-notes")
                            .max_height(150.0)
                            .show(ui, |ui| {
                                release_notes(ui, &release.notes);
                            });
                    });
            }
            if let Some(err) = &update_error {
                ui.add_space(10.0);
                ui.label(RichText::new(err).color(RED));
            }
            if busy {
                ui.add_space(10.0);
                ui.label(
                    RichText::new("Finish the current driver update first.")
                        .size(12.5)
                        .color(MUTED),
                );
            }
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if link(ui, "View on GitHub").clicked() {
                    open_url(&release.page);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if update_error.is_some() {
                        "Try again"
                    } else {
                        "Update now"
                    };
                    if pill_icon(ui, Some(Icon::Download), label, true, !busy).clicked() {
                        action = Some(true);
                    }
                    ui.add_space(6.0);
                    if pill(ui, "Later", false, true).clicked() {
                        action = Some(false);
                    }
                });
            });
            // Enter is the default button: Update now.
            if action.is_none() && !busy && enter_pressed(ui) {
                action = Some(true);
            }
            action
        });
        let Some((action, should_close)) = shown else {
            return;
        };
        match action {
            Some(true) => self.start_app_update(ctx),
            Some(false) => self.dismiss_update(&release),
            // Esc or a click outside counts as "Later", except while downloading.
            None if should_close && downloading.is_none() => self.dismiss_update(&release),
            None => {}
        }
    }

    fn dismiss_update(&mut self, release: &Release) {
        self.update_dialog.hide();
        self.update_error = None;
        self.settings.dismissed_update = Some(release.version.clone());
        self.settings.save();
    }

    // ------------------------------------------------------------- setup screens

    /// What to show for a copy that isn't the installed one, or None to go straight to the app.
    fn initial_setup(settings: &Settings) -> Option<Setup> {
        // A test build ("1.3.0-test") is for trying out, not for replacing the installed copy.
        let test_build = updater::current_version().contains("-test");
        if test_build || install::is_installed_copy() || settings.install_prompt_dismissed {
            return None;
        }
        let download = install::downloaded_copy();
        let screen = match install::installed_version() {
            Some(version) => SetupScreen::AlreadyInstalled { version },
            None => SetupScreen::Welcome,
        };
        Some(Setup {
            screen,
            desktop_shortcut: true,
            delete_download: download.is_some(),
            download,
        })
    }

    fn open_setup(&mut self) {
        let download = install::downloaded_copy();
        self.setup = Some(Setup {
            screen: SetupScreen::Welcome,
            desktop_shortcut: true,
            delete_download: download.is_some(),
            download,
        });
    }

    fn skip_setup(&mut self) {
        self.setup = None;
        self.settings.install_prompt_dismissed = true;
        self.settings.save();
    }

    fn run_install(&mut self, desktop: bool) {
        let Some(setup) = &mut self.setup else { return };
        setup.screen = match install::install_self(desktop) {
            Ok(exe) => SetupScreen::Done { exe, desktop },
            Err(e) => SetupScreen::Failed(e),
        };
    }

    /// Starts the installed copy, removes the download if asked, and closes this one.
    fn open_installed(&mut self, ctx: &egui::Context, exe: &std::path::Path) {
        if let Some(setup) = &self.setup {
            if setup.delete_download {
                if let Some(path) = &setup.download {
                    install::delete_on_exit(path.clone());
                }
            }
        }
        let _ = Command::new(exe).arg("--wait").spawn();
        self.allow_close = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn setup_screen(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, t: f64) {
        let Some(setup) = self.setup.clone() else {
            return;
        };
        let bob = ((t * 1.6).sin() * 2.0) as f32;
        let mood = match setup.screen {
            SetupScreen::Done { .. } => Mood::Happy,
            SetupScreen::Failed(_) => Mood::Sad,
            _ => Mood::Idle,
        };
        ui.vertical_centered(|ui| {
            ui.add_space(18.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(112.0, 120.0), Sense::hover());
            mascot::paint(
                ui.painter(),
                rect.min + Vec2::new(0.0, 4.0 + bob),
                7.0,
                mood,
            );
            ui.add_space(14.0);
        });

        let this_version = updater::current_version();
        match &setup.screen {
            SetupScreen::Welcome => {
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("Welcome to Driver Buddy")
                            .font(FontId::new(26.0, bold()))
                            .color(TITLE),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Keeps your drivers up to date, the easy way.")
                            .size(15.0)
                            .color(MUTED),
                    );
                });
                ui.add_space(22.0);
                setup_card(ui, |ui| {
                    feature_row(ui, "Finds outdated drivers on Microsoft Update and NVIDIA");
                    feature_row(ui, "Makes a restore point before it changes anything");
                    feature_row(ui, "Updates itself when a new version comes out");
                });
                ui.add_space(16.0);
                let s = self.setup.as_mut().unwrap();
                checkbox(ui, &mut s.desktop_shortcut, "Add a shortcut to my desktop");
                if s.download.is_some() {
                    checkbox(
                        ui,
                        &mut s.delete_download,
                        "Delete the downloaded file afterwards",
                    );
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Installs just for you, in your user folder. No admin rights needed.",
                    )
                    .size(12.5)
                    .color(FAINT),
                );
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    if link(ui, "Try it without installing").clicked() {
                        self.skip_setup();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if pill(ui, "Install Driver Buddy", true, true).clicked() {
                            let desktop = self.setup.as_ref().is_some_and(|s| s.desktop_shortcut);
                            self.run_install(desktop);
                        }
                    });
                });
            }
            SetupScreen::AlreadyInstalled { version } => {
                let newer = updater::is_newer(this_version, version);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Driver Buddy is already installed").font(FontId::new(24.0, bold())).color(TITLE));
                    ui.add_space(6.0);
                    let text = if newer {
                        format!("You have version {version}. This download is version {this_version}, a newer one.")
                    } else {
                        format!("Version {version} is installed on this PC. You don't need this download.")
                    };
                    ui.label(RichText::new(text).size(14.5).color(MUTED));
                });
                ui.add_space(22.0);
                let s = self.setup.as_mut().unwrap();
                if s.download.is_some() {
                    checkbox(
                        ui,
                        &mut s.delete_download,
                        "Delete the downloaded file afterwards",
                    );
                    ui.add_space(14.0);
                }
                ui.horizontal(|ui| {
                    if link(ui, "Use this copy instead").clicked() {
                        self.skip_setup();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if newer {
                            if pill(ui, &format!("Update to {this_version}"), true, true).clicked()
                            {
                                // Updating keeps the existing shortcuts; it doesn't add a desktop one unasked.
                                self.run_install(false);
                            }
                        } else if pill(ui, "Open Driver Buddy", true, true).clicked() {
                            self.open_installed(ctx, &install::installed_exe());
                        }
                    });
                });
            }
            SetupScreen::Done { exe, desktop } => {
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("You're all set!")
                            .font(FontId::new(26.0, bold()))
                            .color(TITLE),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Driver Buddy is installed and ready.")
                            .size(15.0)
                            .color(MUTED),
                    );
                });
                ui.add_space(22.0);
                setup_card(ui, |ui| {
                    check_row(ui, "Installed for your account");
                    check_row(
                        ui,
                        "Added to the Start menu: just search for \"Driver Buddy\"",
                    );
                    if *desktop {
                        check_row(ui, "Shortcut on your desktop");
                    }
                    check_row(ui, "Listed in Installed apps, so you can remove it anytime");
                });
                ui.add_space(22.0);
                let exe = exe.clone();
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if pill(ui, "Open Driver Buddy", true, true).clicked() {
                            self.open_installed(ctx, &exe);
                        }
                    });
                });
            }
            SetupScreen::Failed(e) => {
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("That didn't work")
                            .font(FontId::new(24.0, bold()))
                            .color(TITLE),
                    );
                    ui.add_space(6.0);
                    ui.label(RichText::new(e).color(RED));
                });
                ui.add_space(22.0);
                ui.horizontal(|ui| {
                    if link(ui, "Try it without installing").clicked() {
                        self.skip_setup();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if pill(ui, "Try again", true, true).clicked() {
                            if let Some(s) = &mut self.setup {
                                s.screen = SetupScreen::Welcome;
                            }
                        }
                    });
                });
            }
        }
    }

    fn about_dialog(&mut self, ctx: &egui::Context) {
        let shown = animated_modal(ctx, "about-dialog", &mut self.about_dialog, 360.0, |ui| {
            let mut close = false;
            ui.vertical_centered(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(80.0), Sense::hover());
                mascot::paint(ui.painter(), rect.min, 5.0, Mood::Happy);
                ui.add_space(8.0);
                ui.label(RichText::new("Driver Buddy").font(FontId::new(22.0, bold())).color(TITLE));
                ui.label(RichText::new(format!("Version {}", updater::current_version())).color(MUTED));
                ui.add_space(10.0);
                ui.label(
                    RichText::new("Finds outdated drivers and updates them from Windows Update and NVIDIA, with a restore point first.")
                        .color(TEXT),
                );
                ui.add_space(6.0);
                ui.label(RichText::new("Free and open source (MIT license). Made by Appixo.").size(12.5).color(MUTED));
                ui.add_space(14.0);
            });
            ui.horizontal(|ui| {
                if link(ui, "View on GitHub").clicked() {
                    open_url(install::REPO_URL);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if pill(ui, "Close", true, true).clicked() {
                        close = true;
                    }
                });
            });
            (close || enter_pressed(ui)).then_some(())
        });
        if let Some((action, should_close)) = shown {
            if action.is_some() || should_close {
                self.about_dialog.hide();
            }
        }
    }

    fn close_dialog(&mut self, ctx: &egui::Context) {
        let shown = animated_modal(ctx, "confirm-close", &mut self.confirm_close, 340.0, |ui| {
            let mut action = None;
            ui.label(
                RichText::new("Driver Buddy is still working")
                    .font(FontId::new(17.0, bold()))
                    .color(TITLE),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new("Closing now could leave a driver half installed. Close anyway?")
                    .color(TEXT),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if pill(ui, "Keep working", true, true).clicked() {
                        action = Some(false);
                    }
                    ui.add_space(6.0);
                    if pill(ui, "Close anyway", false, true).clicked() {
                        action = Some(true);
                    }
                })
            });
            // Enter keeps working: the safe default.
            action.or_else(|| enter_pressed(ui).then_some(false))
        });
        let Some((action, should_close)) = shown else {
            return;
        };
        match action {
            Some(true) => {
                self.confirm_close.hide();
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Some(false) => self.confirm_close.hide(),
            None if should_close => self.confirm_close.hide(),
            None => {}
        }
    }
}

impl DriverBuddyApp {
    /// Finds the window once, then puts it back where it was last time (monitor, size, maximized).
    fn remember_window(&mut self, frame: &eframe::Frame) {
        if !self.remember_window {
            return;
        }
        if self.hwnd.is_none() {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = frame.window_handle() {
                if let RawWindowHandle::Win32(w) = h.as_raw() {
                    self.hwnd = Some(w.hwnd.get());
                }
            }
        }
        if let (false, Some(hwnd)) = (self.placement_restored, self.hwnd) {
            self.placement_restored = true;
            if let Some(p) = self.settings.window.filter(crate::window::sane) {
                crate::window::set(hwnd, &p);
            }
        }
    }
}

impl eframe::App for DriverBuddyApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive();
        self.receive_update_events();
        self.tick_progress();
        // Self-update installed: after a short moment showing "Installed! Restarting", start the
        // new version and close this one.
        if let Some((at, exe)) = &self.update_done {
            if at.elapsed() >= Duration::from_millis(900) {
                let _ = Command::new(exe).arg("--wait").spawn();
                self.update_done = None;
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        // F5 scans, like refresh in other Windows apps. Not while busy, during setup or under a dialog.
        let dialog_open = self.update_dialog.is_open()
            || self.about_dialog.is_open()
            || self.uninstall_pres.is_open();
        if ctx.input(|i| i.key_pressed(egui::Key::F5))
            && !self.busy
            && self.setup.is_none()
            && !self.restart_offered
            && !dialog_open
        {
            self.start_scan();
        }
        if self.last_update_check.elapsed() > UPDATE_CHECK_EVERY {
            self.check_for_update(ctx, false);
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.busy && !self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_close.show();
        }
        // Note where the window is now and then, so it reopens there (a write only when it moved).
        if self.remember_window && self.placement_checked.elapsed() > Duration::from_secs(2) {
            self.placement_checked = Instant::now();
            if let Some(p) = self.hwnd.and_then(crate::window::get) {
                if self.settings.window != Some(p) {
                    self.settings.window = Some(p);
                    self.settings.save();
                }
            }
        }
        self.schedule_repaint(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.remember_window(frame);
        let t = self.started.elapsed().as_secs_f64();
        let ctx = ui.ctx().clone();
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG))
            .show(ui, |ui| {
                let window = ui.max_rect();
                self.title_bar(ui);
                if self.setup.is_some() {
                    // First run from a download: the setup screens take the whole window.
                    Frame::new()
                        .inner_margin(Margin {
                            left: 40,
                            right: 40,
                            top: 4,
                            bottom: 22,
                        })
                        .show(ui, |ui| {
                            self.setup_screen(ui, &ctx, t);
                        });
                } else {
                    Frame::new()
                        .inner_margin(Margin {
                            left: 24,
                            right: 24,
                            top: 4,
                            bottom: 22,
                        })
                        .show(ui, |ui| {
                            self.header(ui, t);
                            ui.add_space(16.0);
                            // Nothing to show before the first scan: no empty "0%" bar.
                            if self.scanned_once || self.busy {
                                self.progress(ui, t);
                                ui.add_space(16.0);
                            }

                            // The list takes whatever the bottom section (details, buttons) leaves.
                            // That section's height is measured each frame, so the buttons always fit.
                            let list_height =
                                (ui.available_height() - self.bottom_height).max(140.0);
                            self.update_list(ui, list_height);
                            let bottom_start = ui.cursor().top();
                            ui.add_space(14.0);
                            self.details(ui);
                            self.bottom_row(ui);

                            let measured = ui.cursor().top() - bottom_start;
                            if (measured - self.bottom_height).abs() > 0.5 {
                                self.bottom_height = measured;
                                ui.ctx().request_repaint();
                            }
                        });
                }
                let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
                if !maximized {
                    resize_edges(ui, window);
                    // Without the Windows frame, a thin border keeps the window's edge visible on any background.
                    ui.painter().rect_stroke(
                        window,
                        0.0,
                        Stroke::new(1.0, Color32::from_rgb(0xCF, 0xC1, 0xAF)),
                        StrokeKind::Inside,
                    );
                }
            });
        self.update_dialog(&ctx);
        self.about_dialog(&ctx);
        self.uninstall_dialog(&ctx);
        self.close_dialog(&ctx);
    }
}

/// Scenes for the README screenshots (see `DriverBuddyApp::demo`).
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DemoScene {
    Welcome,
    Updates,
    Installing,
    Done,
    UpdatePopup,
    Updating,
    Scanning,
    /// Nothing newer, plus cards for drivers only their maker can update.
    Vendors,
}

impl DemoScene {
    pub const ALL: [(&'static str, DemoScene); 8] = [
        ("welcome", DemoScene::Welcome),
        ("updates", DemoScene::Updates),
        ("installing", DemoScene::Installing),
        ("done", DemoScene::Done),
        ("update-popup", DemoScene::UpdatePopup),
        ("updating", DemoScene::Updating),
        ("scanning", DemoScene::Scanning),
        ("vendors", DemoScene::Vendors),
    ];

    pub fn from_name(name: &str) -> Option<DemoScene> {
        Self::ALL.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
    }
}

// ------------------------------------------------------------------ setup screens

#[derive(Clone)]
struct Setup {
    screen: SetupScreen,
    desktop_shortcut: bool,
    delete_download: bool,
    /// This exe's path when it was run from Downloads.
    download: Option<PathBuf>,
}

#[derive(Clone)]
enum SetupScreen {
    Welcome,
    AlreadyInstalled { version: String },
    Done { exe: PathBuf, desktop: bool },
    Failed(String),
}

fn setup_card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12.0)
        .inner_margin(Margin::symmetric(18, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 10.0;
            add(ui);
        });
}

/// A line with a small orange dot in front.
fn feature_row(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(16.0, 18.0), Sense::hover());
        ui.painter().circle_filled(rect.center(), 3.5, ORANGE);
        ui.label(RichText::new(text).size(14.0).color(TEXT));
    });
}

/// A line with an orange check mark in front.
fn check_row(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(18.0, 18.0), Sense::hover());
        let c = rect.center();
        ui.painter().circle_filled(c, 9.0, ORANGE);
        let s = Stroke::new(1.8, Color32::WHITE);
        ui.painter().line_segment(
            [
                Pos2::new(c.x - 4.0, c.y + 0.5),
                Pos2::new(c.x - 1.0, c.y + 3.5),
            ],
            s,
        );
        ui.painter().line_segment(
            [
                Pos2::new(c.x - 1.0, c.y + 3.5),
                Pos2::new(c.x + 4.5, c.y - 3.0),
            ],
            s,
        );
        ui.add_space(4.0);
        ui.label(RichText::new(text).size(14.0).color(TEXT));
    });
}

fn checkbox(ui: &mut egui::Ui, value: &mut bool, text: &str) {
    ui.checkbox(value, RichText::new(text).size(14.0).color(TEXT))
        .on_hover_cursor(egui::CursorIcon::PointingHand);
}

// ------------------------------------------------------------------ uninstall screen

#[derive(Clone)]
enum UninstallStage {
    Confirm,
    Done,
    Failed(String),
}

enum UninstallAction {
    Uninstall,
    Keep,
    Close,
}

/// The uninstall screen's content, shared by the in-app dialog and the standalone window that
/// Windows' Installed apps list opens.
fn uninstall_body(ui: &mut egui::Ui, stage: &UninstallStage) -> Option<UninstallAction> {
    let mut action = None;
    let (mood, title, text) = match stage {
        UninstallStage::Confirm => (
            Mood::Sad,
            "Uninstall Driver Buddy?".to_string(),
            "This removes Driver Buddy, its Start menu entry and its logs. Your drivers stay exactly as they are."
                .to_string(),
        ),
        UninstallStage::Done => (
            Mood::Happy,
            "Driver Buddy was removed".to_string(),
            "Thanks for giving it a try. You can always download it again from GitHub.".to_string(),
        ),
        UninstallStage::Failed(e) => (Mood::Sad, "Couldn't uninstall Driver Buddy".to_string(), e.clone()),
    };
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::hover());
        mascot::paint(ui.painter(), rect.min, 4.0, mood);
        ui.add_space(10.0);
        ui.label(
            RichText::new(title)
                .font(FontId::new(19.0, bold()))
                .color(TITLE),
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new(text).color(if matches!(stage, UninstallStage::Failed(_)) {
                RED
            } else {
                TEXT
            }),
        );
        ui.add_space(18.0);
    });
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| match stage {
            UninstallStage::Confirm => {
                if pill(ui, "Uninstall", true, true).clicked() {
                    action = Some(UninstallAction::Uninstall);
                }
                ui.add_space(6.0);
                if pill(ui, "Keep Driver Buddy", false, true).clicked() {
                    action = Some(UninstallAction::Keep);
                }
            }
            UninstallStage::Done => {
                if pill(ui, "Close", true, true).clicked() {
                    action = Some(UninstallAction::Close);
                }
            }
            UninstallStage::Failed(_) => {
                if pill(ui, "Try again", true, true).clicked() {
                    action = Some(UninstallAction::Uninstall);
                }
                ui.add_space(6.0);
                if pill(ui, "Close", false, true).clicked() {
                    action = Some(UninstallAction::Keep);
                }
            }
        });
    });
    action
}

/// The small window `DriverBuddy.exe --uninstall` shows (that's what Windows' Installed apps runs).
pub struct UninstallApp {
    stage: UninstallStage,
}

impl UninstallApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_style(&cc.egui_ctx);
        UninstallApp {
            stage: UninstallStage::Confirm,
        }
    }
}

impl eframe::App for UninstallApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG))
            .show(ui, |ui| {
                let window = ui.max_rect();
                mini_title_bar(ui, "Uninstall Driver Buddy");
                let mut action = None;
                Frame::new()
                    .inner_margin(Margin {
                        left: 24,
                        right: 24,
                        top: 8,
                        bottom: 20,
                    })
                    .show(ui, |ui| {
                        action = uninstall_body(ui, &self.stage);
                    });
                match action {
                    Some(UninstallAction::Uninstall) => {
                        self.stage = if crate::single_instance::other_is_running() {
                            // Its files can't be removed while it runs.
                            UninstallStage::Failed(
                                "Driver Buddy is still open. Close it first, then try again."
                                    .into(),
                            )
                        } else {
                            match install::uninstall() {
                                Ok(()) => UninstallStage::Done,
                                Err(e) => UninstallStage::Failed(e),
                            }
                        };
                    }
                    Some(UninstallAction::Keep | UninstallAction::Close) => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close)
                    }
                    None => {}
                }
                ui.painter().rect_stroke(
                    window,
                    0.0,
                    Stroke::new(1.0, Color32::from_rgb(0xCF, 0xC1, 0xAF)),
                    StrokeKind::Inside,
                );
            });
    }
}

/// Title bar for small windows: drag to move, mascot + title, close button.
fn mini_title_bar(ui: &mut egui::Ui, title: &str) {
    let height = 38.0;
    let (bar, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), height),
        Sense::click_and_drag(),
    );
    if response.drag_started() {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    mascot::paint(
        ui.painter(),
        Pos2::new(bar.left() + 14.0, bar.top() + 9.0),
        1.25,
        Mood::Idle,
    );
    ui.painter().text(
        Pos2::new(bar.left() + 42.0, bar.center().y),
        egui::Align2::LEFT_CENTER,
        title,
        FontId::new(13.0, FontFamily::Proportional),
        MUTED,
    );
    let close_rect = Rect::from_min_size(
        Pos2::new(bar.right() - 46.0, bar.top()),
        Vec2::new(46.0, height),
    );
    let close = ui
        .interact(close_rect, ui.scope_id().with("mini-close"), Sense::click())
        .on_hover_text("Close")
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let color = if close.hovered() {
        ui.painter()
            .rect_filled(close_rect, 0.0, Color32::from_rgb(0xC4, 0x2B, 0x1C));
        Color32::WHITE
    } else {
        TEXT
    };
    let c = close_rect.center();
    let s = Stroke::new(1.2, color);
    ui.painter().line_segment(
        [
            Pos2::new(c.x - 5.0, c.y - 5.0),
            Pos2::new(c.x + 5.0, c.y + 5.0),
        ],
        s,
    );
    ui.painter().line_segment(
        [
            Pos2::new(c.x - 5.0, c.y + 5.0),
            Pos2::new(c.x + 5.0, c.y - 5.0),
        ],
        s,
    );
    if close.clicked() {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

/// Invisible grab zones on the window's edges and corners. Without the Windows frame these replace
/// its resize borders: hovering shows the resize cursor, dragging hands the resize to Windows.
/// Registered after the content, so they sit on top of it.
fn resize_edges(ui: &mut egui::Ui, w: Rect) {
    use egui::CursorIcon as C;
    use egui::viewport::ResizeDirection as D;
    let e = 6.0; // edge thickness
    let k = 14.0; // corner size
    let zones = [
        (
            Rect::from_min_max(w.left_top(), Pos2::new(w.left() + k, w.top() + k)),
            D::NorthWest,
            C::ResizeNwSe,
        ),
        (
            Rect::from_min_max(
                Pos2::new(w.right() - k, w.top()),
                Pos2::new(w.right(), w.top() + k),
            ),
            D::NorthEast,
            C::ResizeNeSw,
        ),
        (
            Rect::from_min_max(
                Pos2::new(w.left(), w.bottom() - k),
                Pos2::new(w.left() + k, w.bottom()),
            ),
            D::SouthWest,
            C::ResizeNeSw,
        ),
        (
            Rect::from_min_max(Pos2::new(w.right() - k, w.bottom() - k), w.right_bottom()),
            D::SouthEast,
            C::ResizeNwSe,
        ),
        (
            Rect::from_min_max(
                Pos2::new(w.left() + k, w.top()),
                Pos2::new(w.right() - k, w.top() + e),
            ),
            D::North,
            C::ResizeVertical,
        ),
        (
            Rect::from_min_max(
                Pos2::new(w.left() + k, w.bottom() - e),
                Pos2::new(w.right() - k, w.bottom()),
            ),
            D::South,
            C::ResizeVertical,
        ),
        (
            Rect::from_min_max(
                Pos2::new(w.left(), w.top() + k),
                Pos2::new(w.left() + e, w.bottom() - k),
            ),
            D::West,
            C::ResizeHorizontal,
        ),
        (
            Rect::from_min_max(
                Pos2::new(w.right() - e, w.top() + k),
                Pos2::new(w.right(), w.bottom() - k),
            ),
            D::East,
            C::ResizeHorizontal,
        ),
    ];
    for (i, (rect, direction, cursor)) in zones.into_iter().enumerate() {
        let resp = ui.interact(rect, ui.scope_id().with(("resize-edge", i)), Sense::drag());
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(cursor);
        }
        if resp.drag_started() {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
        }
    }
}

/// "Usually 20 to 50 sec", from how long the last scans took, in steps of 5 seconds.
fn scan_hint(recent: &[f32], elapsed: f32) -> String {
    let slowest = recent.iter().copied().fold(0.0, f32::max);
    let limit = if recent.is_empty() { 60.0 } else { slowest };
    if elapsed > limit + 5.0 {
        return "Taking longer than usual".into();
    }
    if recent.is_empty() {
        return "Usually under a minute".into();
    }
    let fastest = recent.iter().copied().fold(f32::MAX, f32::min);
    let from = ((fastest / 5.0).floor() * 5.0).max(5.0);
    let to = ((slowest / 5.0).ceil() * 5.0).max(from);
    if to - from <= 5.0 {
        format!("Usually about {to:.0} sec")
    } else {
        format!("Usually {from:.0} to {to:.0} sec")
    }
}

/// Rounded, so it counts down calmly instead of jumping around.
fn left_hint(secs: f32) -> String {
    if secs < 10.0 {
        "A few seconds left".into()
    } else if secs <= 50.0 {
        format!("About {:.0} sec left", (secs / 10.0).ceil() * 10.0)
    } else {
        format!("About {:.0} min left", (secs / 60.0).round().max(1.0))
    }
}

/// The progress bar: a row of chunky blocks, about the size of the mascot's own pixels, filled to
/// `percent`. While `active`, the next block blinks so a slow step never looks frozen.
fn bar(ui: &mut egui::Ui, percent: f32, active: bool, t: f64) {
    const GAP: f32 = 3.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 18.0), Sense::hover());
    let count = ((rect.width() + GAP) / 20.0).round().max(1.0);
    let pitch = (rect.width() + GAP) / count;
    let filled = (percent / 100.0).clamp(0.0, 1.0) * count;
    let pixels = ui.ctx().pixels_per_point();
    for i in 0..count as usize {
        let block = egui::Rect::from_min_size(
            Pos2::new(rect.left() + i as f32 * pitch, rect.top()),
            Vec2::new(pitch - GAP, rect.height()),
        );
        let next = i == filled as usize;
        let color = if (i as f32) < filled.floor() {
            ORANGE
        } else if active && next && (t * 3.0) as i64 % 2 == 0 {
            mix(BORDER, ORANGE, 0.5)
        } else {
            BORDER
        };
        // On whole screen pixels, so every edge is sharp.
        ui.painter()
            .rect_filled(block.round_to_pixels(pixels), 0.0, color);
    }
}

/// Release notes from GitHub are Markdown: show headings in bold and list items as bullets, and
/// drop the "Full Changelog" link line, instead of raw `##` and `*` characters.
fn release_notes(ui: &mut egui::Ui, notes: &str) {
    ui.spacing_mut().item_spacing.y = 4.0;
    for line in notes.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.starts_with("**Full Changelog**") {
            continue;
        }
        let clean = line.replace("**", "").replace('`', "");
        if let Some(heading) = clean.strip_prefix('#') {
            let heading = heading.trim_start_matches('#').trim();
            // The dialog already labels this box "What's new"; don't say it twice.
            if heading.eq_ignore_ascii_case("what's new")
                || heading.eq_ignore_ascii_case("whats new")
            {
                continue;
            }
            ui.label(RichText::new(heading).size(13.0).color(TITLE).strong());
        } else if let Some(item) = clean
            .strip_prefix("* ")
            .or_else(|| clean.strip_prefix("- "))
        {
            ui.label(RichText::new(format!("•  {item}")).size(13.0).color(TEXT));
        } else {
            ui.label(RichText::new(clean).size(13.0).color(TEXT));
        }
    }
}

/// A dialog that grows in from 95% and fades in (200 ms, ease-out), and shrinks a little while it
/// fades out (160 ms, ease-in). Returns None once it's fully gone. While leaving, its buttons are
/// ignored. Returns the content's action and whether Esc or a click outside asked to close.
fn animated_modal<R>(
    ctx: &egui::Context,
    id: &str,
    presence: &mut Presence,
    width: f32,
    content: impl FnOnce(&mut egui::Ui) -> Option<R>,
) -> Option<(Option<R>, bool)> {
    let v = presence.frame()?;
    let response = egui::Modal::new(egui::Id::unique(id))
        .frame(dialog_frame())
        .backdrop_color(Color32::from_black_alpha((100.0 * v.visible) as u8))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.multiply_opacity(v.visible);
            content(ui)
        });
    motion::scale_layer(
        ctx,
        response.response.layer_id,
        response.response.rect.center(),
        motion::popover_scale(v),
    );
    if v.closing {
        return Some((None, false));
    }
    let should_close = response.should_close();
    Some((response.inner, should_close))
}

fn enter_pressed(ui: &egui::Ui) -> bool {
    ui.input(|i| i.key_pressed(egui::Key::Enter))
}

fn dialog_frame() -> Frame {
    Frame::new()
        .fill(CARD)
        .corner_radius(14.0)
        .inner_margin(Margin::same(22))
        .stroke(Stroke::new(1.0, BORDER))
}

const MENU_WIDTH: f32 = 220.0;

/// A menu row: soft highlight on hover, darker while pressed, hand cursor. Disabled rows fade out.
fn menu_item(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(MENU_WIDTH, 32.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let held = enabled && resp.is_pointer_button_down_on();
    let (hover_t, release) = press_feedback(ui, &resp, held);
    if enabled && (hover_t > 0.0 || held) {
        let fill = if held {
            Color32::from_rgb(0xE2, 0xD6, 0xC7)
        } else {
            SOFT.gamma_multiply(hover_t)
        };
        let scale = if held { 0.98 } else { 1.0 - 0.02 * release };
        ui.painter()
            .rect_filled(rect.scale_from_center(scale), CornerRadius::same(6), fill);
    }
    ui.painter().text(
        Pos2::new(rect.left() + 10.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        FontId::new(13.5, FontFamily::Proportional),
        if enabled { TEXT } else { FAINT },
    );
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn open_url(url: &str) {
    if url.starts_with("https://") {
        let _ = Command::new("explorer").arg(url).spawn();
    }
}

/// Cards for drivers only their vendor can update, pointing to the vendor's own page.
fn vendor_hints(ui: &mut egui::Ui, hints: &[VendorHint]) {
    for h in hints {
        Frame::new()
            .fill(BG)
            .corner_radius(8.0)
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&h.device).color(TEXT).strong());
                        ui.label(RichText::new(&h.note).size(12.5).color(MUTED));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !h.url.is_empty()
                            && link(ui, &format!("Check {}'s site", h.vendor)).clicked()
                        {
                            open_url(&h.url);
                        }
                    });
                });
            });
        ui.add_space(6.0);
    }
}

/// A 16 px rounded checkbox at `top_left`. `t` is how ticked it is (0..1, animated): the box fills
/// orange and the check mark fades in.
fn checkmark_box(painter: &egui::Painter, top_left: Pos2, t: f32, disabled: bool) {
    let rect = egui::Rect::from_min_size(top_left, Vec2::splat(16.0));
    let fade = if disabled { 0.5 } else { 1.0 };
    painter.rect_filled(
        rect,
        CornerRadius::same(4),
        mix(CARD, ORANGE, t).gamma_multiply(fade),
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(
            1.0,
            mix(Color32::from_rgb(0xBF, 0xB0, 0x9F), ORANGE, t).gamma_multiply(fade),
        ),
        StrokeKind::Inside,
    );
    if t > 0.01 {
        let c = rect.center();
        let s = Stroke::new(1.8, Color32::WHITE.gamma_multiply(t * fade));
        painter.line_segment(
            [
                Pos2::new(c.x - 4.0, c.y + 0.3),
                Pos2::new(c.x - 1.2, c.y + 3.2),
            ],
            s,
        );
        painter.line_segment(
            [
                Pos2::new(c.x - 1.2, c.y + 3.2),
                Pos2::new(c.x + 4.2, c.y - 3.0),
            ],
            s,
        );
    }
}

/// A grid cell of a set width, so long text wraps at a sensible width instead of a sliver.
fn fixed_width(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
        ui.set_width(width);
        add(ui);
    });
}

/// Underlined text link: fades to orange on hover, with the hand cursor. It takes the space of
/// its text, but reacts to a larger area around it, since thin text is hard to hit.
fn link(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let font = FontId::new(13.5, FontFamily::Proportional);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, MUTED);
    let (rect, _) = ui.allocate_exact_size(galley.size() + Vec2::new(0.0, 4.0), Sense::hover());
    let hit = rect.expand2(Vec2::new(8.0, 7.0));
    let resp = ui.interact(hit, ui.next_auto_id().with(text), Sense::click());
    let (hover_t, _) = press_feedback(ui, &resp, false);
    let color = mix(MUTED, ORANGE, hover_t);
    let top = rect.left_top();
    let baseline = top.y + galley.size().y + 1.0;
    ui.painter().galley(top, galley, color);
    ui.painter().line_segment(
        [
            Pos2::new(rect.left(), baseline),
            Pos2::new(rect.right(), baseline),
        ],
        Stroke::new(1.0, color),
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

#[derive(Clone, Copy)]
enum Icon {
    Search,
    Download,
    Restart,
}

/// Draws a 14x14 line icon centered on `c`.
fn draw_icon(painter: &egui::Painter, icon: Icon, c: Pos2, color: Color32) {
    let s = Stroke::new(1.7, color);
    match icon {
        Icon::Search => {
            painter.circle_stroke(Pos2::new(c.x - 1.5, c.y - 1.5), 4.6, s);
            painter.line_segment(
                [
                    Pos2::new(c.x + 2.0, c.y + 2.0),
                    Pos2::new(c.x + 5.5, c.y + 5.5),
                ],
                s,
            );
        }
        Icon::Download => {
            painter.line_segment([Pos2::new(c.x, c.y - 6.0), Pos2::new(c.x, c.y + 2.5)], s);
            painter.line_segment(
                [Pos2::new(c.x - 3.8, c.y - 1.2), Pos2::new(c.x, c.y + 2.6)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x + 3.8, c.y - 1.2), Pos2::new(c.x, c.y + 2.6)],
                s,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - 5.5, c.y + 6.0),
                    Pos2::new(c.x + 5.5, c.y + 6.0),
                ],
                s,
            );
        }
        Icon::Restart => {
            // An open circle with an arrowhead at its top end.
            let r = 5.5;
            let points: Vec<Pos2> = (0..=24)
                .map(|i| {
                    let a = (-60.0 + 300.0 * i as f32 / 24.0).to_radians();
                    Pos2::new(c.x + r * a.cos(), c.y + r * a.sin())
                })
                .collect();
            let end = *points.last().unwrap();
            painter.add(egui::Shape::line(points, s));
            painter.line_segment([end, Pos2::new(end.x + 3.6, end.y - 0.6)], s);
            painter.line_segment([end, Pos2::new(end.x + 0.4, end.y - 3.6)], s);
        }
    }
}

/// Shared hover/press motion for clickable things: how far the hover colour has faded in (0..1,
/// 100 ms), and how much of the press is left to ease back after release (1 → 0, 120 ms).
fn press_feedback(ui: &egui::Ui, resp: &egui::Response, held: bool) -> (f32, f32) {
    let ctx = ui.ctx();
    let hover_t = ctx.animate_bool_with_time(resp.id.with("hover"), resp.hovered(), motion::HOVER);
    let release = ctx.animate_bool_with_time_and_easing(
        resp.id.with("press"),
        held,
        0.12,
        egui::emath::easing::cubic_out,
    );
    (hover_t, release)
}

/// Linear mix between two colours.
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        ch(a.r(), b.r()),
        ch(a.g(), b.g()),
        ch(a.b(), b.b()),
        ch(a.a(), b.a()),
    )
}

fn pill(ui: &mut egui::Ui, text: &str, primary: bool, enabled: bool) -> egui::Response {
    pill_icon(ui, None, text, primary, enabled)
}

/// Rounded button with an optional icon. Primary is orange; secondary is soft beige. Both darken on
/// hover and a bit more while pressed, and show the hand cursor. Disabled buttons fade and ignore clicks.
fn pill_icon(
    ui: &mut egui::Ui,
    icon: Option<Icon>,
    text: &str,
    primary: bool,
    enabled: bool,
) -> egui::Response {
    let family = if primary {
        bold()
    } else {
        FontFamily::Proportional
    };
    let font = FontId::new(14.0, family);
    let text_color = if primary { Color32::WHITE } else { TEXT };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), text_color);
    // Center on the letters, not the line box: Segoe UI's line box has extra room above the letters.
    // "H" gives the cap height band to center on, the same for every label.
    let cap = ui
        .painter()
        .layout_no_wrap("H".into(), font, text_color)
        .mesh_bounds;

    let icon_w = if icon.is_some() { 14.0 + 8.0 } else { 0.0 };
    let content_w = icon_w + galley.size().x;
    let size = Vec2::new((content_w + 36.0).max(108.0), 36.0);
    let (rect, resp) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );

    let (normal, hover, pressed) = if primary {
        (
            ORANGE,
            Color32::from_rgb(0xC9, 0x66, 0x47),
            Color32::from_rgb(0xB5, 0x57, 0x3A),
        )
    } else {
        (
            SOFT,
            Color32::from_rgb(0xE2, 0xD6, 0xC7),
            Color32::from_rgb(0xD6, 0xC8, 0xB6),
        )
    };
    let held = enabled && resp.is_pointer_button_down_on();
    let (hover_t, release) = press_feedback(ui, &resp, held);
    let fill = if !enabled {
        normal.gamma_multiply(0.45)
    } else if held {
        pressed
    } else {
        mix(normal, hover, hover_t)
    };
    // Pressed: 97% straight away (no tween while held); released: eases back to full size.
    let scale = if held { 0.97 } else { 1.0 - 0.03 * release };
    let painter = ui.painter();
    painter.rect_filled(rect.scale_from_center(scale), CornerRadius::same(9), fill);
    let color = if enabled {
        text_color
    } else {
        text_color.gamma_multiply(0.6)
    };

    let left = rect.center().x - content_w / 2.0;
    if let Some(icon) = icon {
        draw_icon(painter, icon, Pos2::new(left + 7.0, rect.center().y), color);
    }
    let text_pos = Pos2::new(left + icon_w, rect.center().y - cap.center().y);
    painter.galley(text_pos, galley, color);

    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Light theme in Driver Buddy's colors, with Segoe UI when Windows has it.
fn setup_style(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let load = |name: &str| std::fs::read(format!(r"C:\Windows\Fonts\{name}")).ok();
    let regular = load("segoeui.ttf");
    let semibold = load("seguisb.ttf").or_else(|| load("segoeuib.ttf"));
    if let Some(bytes) = regular {
        fonts
            .font_data
            .insert("segoe".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe".into());
    }
    let bold_font = if let Some(bytes) = semibold {
        fonts.font_data.insert(
            "segoe-semibold".into(),
            Arc::new(FontData::from_owned(bytes)),
        );
        "segoe-semibold".to_string()
    } else {
        fonts.families[&FontFamily::Proportional][0].clone()
    };
    let mut bold_family = vec![bold_font];
    bold_family.extend(fonts.families[&FontFamily::Proportional].iter().cloned());
    fonts.families.insert(bold(), bold_family);
    ctx.set_fonts(fonts);

    ctx.set_visuals(egui::Visuals::light());
    ctx.global_style_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.text_styles.insert(
            egui::TextStyle::Body,
            FontId::new(13.5, FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Button,
            FontId::new(14.0, FontFamily::Proportional),
        );
        style.visuals.panel_fill = BG;
        style.visuals.window_fill = CARD;
        style.visuals.selection.bg_fill = ORANGE;
        style.visuals.widgets.hovered.weak_bg_fill = SOFT;
        // Checkboxes: white boxes with a visible border.
        style.visuals.widgets.inactive.bg_fill = CARD;
        style.visuals.widgets.inactive.bg_stroke =
            Stroke::new(1.0, Color32::from_rgb(0xBF, 0xB0, 0x9F));
        style.visuals.widgets.hovered.bg_fill = CARD;
        style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ORANGE);
        style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.5, TEXT);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_how_long_a_scan_usually_takes() {
        assert_eq!(scan_hint(&[], 5.0), "Usually under a minute");
        assert_eq!(scan_hint(&[31.0, 22.0, 48.0], 5.0), "Usually 20 to 50 sec");
        assert_eq!(scan_hint(&[31.0, 32.0], 5.0), "Usually about 35 sec");
        assert_eq!(scan_hint(&[31.0, 32.0], 38.0), "Taking longer than usual");
        assert_eq!(scan_hint(&[], 70.0), "Taking longer than usual");
    }

    #[test]
    fn rounds_the_time_left() {
        assert_eq!(left_hint(4.0), "A few seconds left");
        assert_eq!(left_hint(31.0), "About 40 sec left");
        assert_eq!(left_hint(55.0), "About 1 min left");
        assert_eq!(left_hint(110.0), "About 2 min left");
    }
}
