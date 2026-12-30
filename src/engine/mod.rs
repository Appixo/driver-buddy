//! Scanning and installing.
//!
//! The window runs as the normal user: scanning needs no admin rights. Installing does, so
//! "Update all" writes the chosen updates to a job file and starts this same exe elevated in
//! install mode (`--install <job>`). That helper writes its progress to a file next to the job,
//! which the window's worker follows and shows live.

mod catalog;
mod devices;
mod hdaudio;
pub mod install;
mod nvidia;
mod system;
mod vendors;
mod winupdate;

pub use system::{data_dir, logs_dir};

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::thread;
use std::time::Duration;

use eframe::egui;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Level {
    Info,
    Ok,
    Warn,
    Error,
}

/// What the UI shows for one update.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateRow {
    pub device: String,
    pub installed: String,
    pub latest: String,
    pub source: String,
    pub size: String,
    pub selected: bool,
}

/// Something to check at the vendor itself, because no official source covers it (fully).
/// Without a `url` it's only a note.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VendorHint {
    pub device: String,
    pub vendor: String,
    pub url: String,
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResultRow {
    pub update: String,
    pub ok: bool,
    pub detail: String,
    /// Not installed yet: the installer needs Windows to restart first.
    #[serde(default)]
    pub restart: bool,
}

/// Messages to the window. The install helper sends the same messages, one JSON object per line.
#[derive(Debug, Serialize, Deserialize)]
pub enum Msg {
    /// The device being checked at this moment, for the line under the bar. It changes too often to
    /// log. None goes back to the text of the last `Progress`.
    Now(Option<String>),
    /// `percent` is None while a step has no measurable progress.
    Progress {
        percent: Option<f32>,
        text: String,
        level: Level,
        /// Where the bar may creep to while `percent` is None (the end of the current step).
        #[serde(default)]
        ceiling: Option<f32>,
        /// Roughly how long the current unmeasured step usually takes, in seconds, so the bar
        /// creeps at a matching pace instead of rushing to the end and waiting there.
        #[serde(default)]
        eta: Option<f32>,
        /// Seconds a running download still needs at its speed so far.
        #[serde(default)]
        left: Option<f32>,
    },
    /// Updates found so far during a scan, to show right away. `Scanned` follows with the full list.
    Found(Vec<UpdateRow>),
    Scanned {
        devices: usize,
        updates: Vec<UpdateRow>,
        hints: Vec<VendorHint>,
        /// Sources that couldn't be asked, so "nothing found" isn't the whole story.
        unreachable: Vec<String>,
    },
    Installed {
        results: Vec<ResultRow>,
        reboot_needed: bool,
        stopped: Option<String>,
    },
    Failed(String),
}

enum Command {
    Scan,
    Install { picked: Vec<usize> },
}

/// Handle to the background worker.
pub struct Worker {
    commands: Sender<Command>,
    pub messages: Receiver<Msg>,
}

impl Worker {
    pub fn start(ctx: egui::Context) -> Self {
        let (cmd_tx, cmd_rx) = channel::<Command>();
        let (msg_tx, msg_rx) = channel::<Msg>();
        thread::spawn(move || worker_main(cmd_rx, msg_tx, ctx));
        Worker {
            commands: cmd_tx,
            messages: msg_rx,
        }
    }

    /// A worker that does nothing: for the screenshot scenes.
    pub fn idle() -> Self {
        let (cmd_tx, _) = channel::<Command>();
        let (_, msg_rx) = channel::<Msg>();
        Worker {
            commands: cmd_tx,
            messages: msg_rx,
        }
    }

    pub fn scan(&self) {
        let _ = self.commands.send(Command::Scan);
    }

    pub fn install(&self, picked: Vec<usize>) {
        let _ = self.commands.send(Command::Install { picked });
    }
}

/// Sends progress somewhere: to the window, or (in the install helper) to the progress file.
/// A step owns a slice of the bar (`base`..`base + span`); fractions inside it map onto that slice.
pub struct Reporter {
    sink: Box<dyn Fn(Msg) + Send>,
    base: f32,
    span: f32,
}

impl Reporter {
    fn new(sink: impl Fn(Msg) + Send + 'static) -> Self {
        Reporter {
            sink: Box::new(sink),
            base: 0.0,
            span: 100.0,
        }
    }

    pub fn step(&mut self, base: f32, span: f32) {
        self.base = base;
        self.span = span;
    }

    pub fn report(&self, text: impl Into<String>, fraction: Option<f32>, level: Level) {
        let percent = fraction.map(|f| self.base + self.span * f.clamp(0.0, 1.0));
        let text = text.into();
        system::log_line(&text);
        (self.sink)(Msg::Progress {
            percent,
            text,
            level,
            ceiling: fraction.is_none().then_some(self.base + self.span),
            eta: None,
            left: None,
        });
    }

    /// A step that can't measure its own progress and usually takes about `expected_secs`.
    pub fn waiting(&self, text: impl Into<String>, expected_secs: f32) {
        let text = text.into();
        system::log_line(&text);
        (self.sink)(Msg::Progress {
            percent: None,
            text,
            level: Level::Info,
            ceiling: Some(self.base + self.span),
            eta: Some(expected_secs),
            left: None,
        });
    }

    /// Download progress. `left` comes from `secs_left`. It comes many times per download, so the
    /// log file only gets a line from the download itself, when it starts.
    pub fn downloading(&self, text: impl Into<String>, fraction: f32, left: Option<f32>) {
        (self.sink)(Msg::Progress {
            percent: Some(self.base + self.span * fraction.clamp(0.0, 1.0)),
            text: text.into(),
            level: Level::Info,
            ceiling: None,
            eta: None,
            left,
        });
    }

    pub fn info(&self, text: impl Into<String>, fraction: Option<f32>) {
        self.report(text, fraction, Level::Info);
    }

    fn send(&self, msg: Msg) {
        (self.sink)(msg);
    }
}

/// Seconds a download still needs at its average speed so far. None in the first seconds, when
/// that speed says little, and when the size is unknown.
fn secs_left(elapsed: f32, done: f64, total: f64) -> Option<f32> {
    (elapsed >= 3.0 && done > 0.0 && total >= done)
        .then(|| (f64::from(elapsed) * (total - done) / done) as f32)
}

/// One found update and what is needed to install it.
enum Update {
    Nvidia(nvidia::NvidiaUpdate),
    NvidiaAudio(hdaudio::HdAudioUpdate),
    Windows(winupdate::WuOffer),
    Catalog(catalog::CatalogOffer),
}

impl Update {
    fn row(&self) -> UpdateRow {
        match self {
            Update::Nvidia(u) => UpdateRow {
                device: u.device.clone(),
                installed: u.installed.clone(),
                latest: u.latest.clone(),
                source: "NVIDIA".into(),
                size: u.size.clone(),
                selected: true,
            },
            Update::NvidiaAudio(u) => UpdateRow {
                device: u.device.clone(),
                installed: u.installed.clone(),
                latest: u.latest.clone(),
                source: "NVIDIA".into(),
                // Nothing to download: it comes from NVIDIA's last graphics driver install.
                size: "Comes with your graphics driver".into(),
                selected: true,
            },
            Update::Windows(u) => UpdateRow {
                device: u.device.clone(),
                installed: u.installed.clone(),
                latest: u.title.clone(),
                source: "Windows Update".into(),
                size: u.size.clone(),
                selected: true,
            },
            Update::Catalog(u) => UpdateRow {
                device: u.device.clone(),
                installed: u.installed.clone(),
                latest: u.latest.clone(),
                source: "Microsoft Catalog".into(),
                size: u.size.clone(),
                selected: true,
            },
        }
    }
}

/// What the window hands to the elevated helper.
#[derive(Serialize, Deserialize)]
struct Job {
    nvidia: Vec<nvidia::NvidiaUpdate>,
    #[serde(default)]
    nvidia_audio: Vec<hdaudio::HdAudioUpdate>,
    windows: Vec<WuJob>,
    #[serde(default)]
    catalog: Vec<catalog::CatalogOffer>,
}

/// A Windows Update offer, by its update ID; the helper looks it up again, since COM objects can't cross processes.
#[derive(Serialize, Deserialize)]
struct WuJob {
    update_id: String,
    title: String,
}

fn worker_main(commands: Receiver<Command>, tx: Sender<Msg>, ctx: egui::Context) {
    system::init_com();
    system::prune_logs(20);
    install::refresh_registration();

    let mut rep = Reporter::new(move |msg| {
        let _ = tx.send(msg);
        ctx.request_repaint();
    });
    let mut found: Vec<Update> = Vec::new();

    while let Ok(cmd) = commands.recv() {
        match cmd {
            Command::Scan => {
                system::log_line("Scan started.");
                match scan(&mut rep) {
                    Ok(s) => {
                        let rows = s.updates.iter().map(Update::row).collect();
                        found = s.updates;
                        rep.send(Msg::Scanned {
                            devices: s.devices,
                            updates: rows,
                            hints: s.hints,
                            unreachable: s.unreachable,
                        });
                    }
                    Err(e) => rep.send(Msg::Failed(e)),
                }
            }
            Command::Install { picked } => {
                let mut job = Job {
                    nvidia: Vec::new(),
                    nvidia_audio: Vec::new(),
                    windows: Vec::new(),
                    catalog: Vec::new(),
                };
                for u in found
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| picked.contains(i))
                    .map(|(_, u)| u)
                {
                    match u {
                        Update::Nvidia(n) => job.nvidia.push(n.clone()),
                        Update::NvidiaAudio(a) => job.nvidia_audio.push(a.clone()),
                        Update::Windows(w) => job.windows.push(WuJob {
                            update_id: w.update_id.clone(),
                            title: w.title.clone(),
                        }),
                        Update::Catalog(c) => job.catalog.push(c.clone()),
                    }
                }
                system::log_line(&format!(
                    "Updating {} driver(s).",
                    job.nvidia.len()
                        + job.nvidia_audio.len()
                        + job.windows.len()
                        + job.catalog.len()
                ));
                let msg = run_elevated_install(&mut rep, &job);
                rep.send(msg);
            }
        }
    }
}

/// Waits for a result and meanwhile shows which device is being looked up, at a pace that can be
/// read. None when the other side stopped without a result.
fn wait_showing_names<T>(
    rep: &Reporter,
    result: &Receiver<T>,
    names: &Receiver<String>,
) -> Option<T> {
    let mut showing = false;
    loop {
        match result.recv_timeout(Duration::from_millis(400)) {
            Ok(r) => return Some(r),
            Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) => {}
        }
        let mut latest = None;
        let finished = loop {
            match names.try_recv() {
                Ok(name) => latest = Some(name),
                Err(e) => break e == TryRecvError::Disconnected,
            }
        };
        if let Some(name) = latest {
            rep.send(Msg::Now(Some(format!("Checking {name}..."))));
            showing = true;
        } else if finished && showing {
            rep.send(Msg::Now(None));
            showing = false;
        }
    }
}

/// Everything a scan found.
struct Scan {
    devices: usize,
    updates: Vec<Update>,
    hints: Vec<VendorHint>,
    unreachable: Vec<String>,
}

fn scan(rep: &mut Reporter) -> Result<Scan, String> {
    // The Windows Update search is the slow part (about 10 seconds) and needs nothing else, so it
    // starts right away on its own thread while devices are listed and NVIDIA is asked.
    // First what Windows already found in its own last check (about a second, no internet), as a
    // head start; then the full online search, which confirms the list.
    let wu_started = std::time::Instant::now();
    let (wu_tx, wu_rx) = channel::<Result<Vec<winupdate::WuOffer>, String>>();
    thread::spawn(move || {
        system::init_com();
        let _ = wu_tx.send(winupdate::cached_offers());
        let _ = wu_tx.send(winupdate::search_offers());
    });

    rep.step(0.0, 15.0);
    rep.waiting("Looking at all your devices...", 3.0);
    let devices =
        devices::installed_drivers().map_err(|e| format!("Couldn't list devices: {e}"))?;
    rep.report(
        format!("Found {} devices with drivers.", devices.len()),
        Some(1.0),
        Level::Ok,
    );

    let mut updates = Vec::new();
    let mut unreachable: Vec<String> = Vec::new();

    let without_driver = devices::without_driver().unwrap_or_else(|e| {
        rep.report(
            format!("Couldn't check for devices without a driver: {e}"),
            None,
            Level::Error,
        );
        Vec::new()
    });
    for d in &without_driver {
        rep.report(format!("{}: has no driver", d.name), None, Level::Warn);
    }
    // The catalog is asked at the same time as Windows Update, so it adds little or no time.
    let lookups: Vec<devices::Device> = devices
        .iter()
        .filter(|d| !nvidia::matches(d) && !hdaudio::matches(d))
        .chain(&without_driver)
        .filter(|d| catalog::matches(d))
        .cloned()
        .collect();
    let (name_tx, names) = channel::<String>();
    let (catalog_tx, catalog_rx) = channel();
    thread::spawn(move || {
        let answers = catalog::check_all(&lookups, |dev| {
            let _ = name_tx.send(dev.name.clone());
        });
        let _ = catalog_tx.send(lookups.into_iter().zip(answers).collect::<Vec<_>>());
    });

    rep.step(15.0, 15.0);
    let gpus: Vec<_> = devices.iter().filter(|d| nvidia::matches(d)).collect();
    for (i, dev) in gpus.iter().enumerate() {
        let done = (i + 1) as f32 / gpus.len() as f32;
        rep.info(
            format!("Asking NVIDIA about {}...", dev.name),
            Some(i as f32 / gpus.len() as f32),
        );
        match nvidia::check(dev) {
            Ok(Some(u)) => {
                rep.report(
                    format!("{}: {} -> {} available", dev.name, u.installed, u.latest),
                    Some(done),
                    Level::Warn,
                );
                let update = Update::Nvidia(u);
                // Live: show it in the list now, without waiting for Windows Update.
                rep.send(Msg::Found(vec![update.row()]));
                updates.push(update);
            }
            Ok(None) => rep.report(format!("{}: up to date", dev.name), Some(done), Level::Ok),
            Err(e) => {
                unreachable.push("NVIDIA".into());
                rep.report(
                    format!("{}: check failed: {e}", dev.name),
                    Some(done),
                    Level::Error,
                )
            }
        }
    }

    // NVIDIA's HD Audio (sound over HDMI/DisplayPort) should be the build that came with the
    // graphics driver. With a graphics update pending, NVIDIA's package brings the right one along.
    let gpu_update_found = updates.iter().any(|u| matches!(u, Update::Nvidia(_)));
    for dev in devices.iter().filter(|d| hdaudio::matches(d)) {
        if gpu_update_found {
            rep.report(
                format!("{}: comes with the graphics driver update", dev.name),
                None,
                Level::Info,
            );
            continue;
        }
        match hdaudio::check(dev) {
            Ok(Some(a)) => {
                rep.report(
                    format!(
                        "{}: {} -> {} (the version from your NVIDIA graphics driver)",
                        dev.name, a.installed, a.latest
                    ),
                    None,
                    Level::Warn,
                );
                let update = Update::NvidiaAudio(a);
                rep.send(Msg::Found(vec![update.row()]));
                updates.push(update);
            }
            Ok(None) => rep.report(format!("{}: up to date", dev.name), None, Level::Ok),
            Err(e) => rep.report(
                format!("{}: check failed: {e}", dev.name),
                None,
                Level::Error,
            ),
        }
    }

    rep.step(30.0, 60.0);
    let to_updates = |offers: Vec<winupdate::WuOffer>| -> Vec<Update> {
        offers
            .into_iter()
            .filter(|o| !covered_by_nvidia_check(o))
            .map(|mut o| {
                o.match_device(&devices);
                Update::Windows(o)
            })
            .collect()
    };
    // Head start: show what Windows already knows right away.
    let mut shown: Vec<String> = Vec::new();
    if let Ok(Ok(cached)) = wu_rx.recv() {
        let early = to_updates(cached);
        if !early.is_empty() {
            rep.report(
                format!(
                    "Windows' last check found {}; confirming online...",
                    early.len()
                ),
                None,
                Level::Info,
            );
            shown = early.iter().filter_map(update_id).collect();
            rep.send(Msg::Found(early.iter().map(Update::row).collect()));
        }
    }
    // It has been searching since the start; expect only the rest of its usual ~12 seconds.
    let left = (12.0 - wu_started.elapsed().as_secs_f32()).max(2.0);
    rep.waiting("Asking Windows Update...", left);
    let offers = wait_showing_names(rep, &wu_rx, &names)
        .unwrap_or_else(|| Err("the Windows Update search stopped unexpectedly".into()));
    match offers {
        Ok(offers) => {
            let found = to_updates(offers);
            rep.report(
                format!("Windows Update offers {} driver update(s).", found.len()),
                Some(1.0),
                Level::Ok,
            );
            // Only what the head start didn't show yet; Scanned has the final list.
            let new: Vec<UpdateRow> = found
                .iter()
                .filter(|u| update_id(u).is_none_or(|id| !shown.contains(&id)))
                .map(Update::row)
                .collect();
            if !new.is_empty() {
                rep.send(Msg::Found(new));
            }
            updates.extend(found);
        }
        Err(e) => {
            unreachable.push("Windows Update".into());
            rep.report(
                format!("Windows Update search failed: {e}"),
                Some(1.0),
                Level::Error,
            )
        }
    }

    rep.step(90.0, 10.0);
    rep.waiting("Asking Microsoft's driver catalog...", 4.0);
    let answers = wait_showing_names(rep, &catalog_rx, &names).unwrap_or_default();
    let mut listed: Vec<String> = Vec::new();
    let mut offers: Vec<catalog::CatalogOffer> = Vec::new();
    let mut failed = 0;
    for (dev, answer) in &answers {
        match answer {
            Ok(a) => {
                if a.listed {
                    listed.push(dev.device_id.clone());
                }
                offers.extend(a.offer.clone());
            }
            Err(e) => {
                failed += 1;
                rep.report(
                    format!("{}: catalog check failed: {e}", dev.name),
                    None,
                    Level::Error,
                );
            }
        }
    }
    if failed > 0 {
        unreachable.push("Microsoft's catalog".into());
    }
    // Windows Update's own offer for a device wins, and one driver for several devices is one row.
    let offered: Vec<String> = updates.iter().map(|u| u.row().device).collect();
    let mut seen: Vec<(String, String)> = Vec::new();
    offers.retain(|o| {
        let key = (o.title.clone(), o.device.clone());
        let keep = !offered.contains(&o.device) && !seen.contains(&key);
        seen.push(key);
        keep
    });
    rep.report(
        format!(
            "Microsoft's catalog knows {} of your vendor devices and has {} newer driver(s).",
            listed.len(),
            offers.len()
        ),
        Some(1.0),
        if failed > 0 { Level::Warn } else { Level::Ok },
    );
    let found: Vec<Update> = offers.into_iter().map(Update::Catalog).collect();
    if !found.is_empty() {
        rep.send(Msg::Found(found.iter().map(Update::row).collect()));
        updates.extend(found);
    }

    // AMD and Intel graphics with no update offered here: point to the vendor's own driver page.
    let mut hints = devices
        .iter()
        .filter(|d| d.class.eq_ignore_ascii_case("DISPLAY"))
        .filter(|d| !updates.iter().any(|u| u.row().device == d.name))
        .filter_map(|d| {
            let m = d.manufacturer.to_lowercase();
            let (vendor, url) = if m.contains("advanced micro devices") || m.contains("amd") {
                (
                    "AMD",
                    "https://www.amd.com/en/support/download/drivers.html",
                )
            } else if m.contains("intel") {
                (
                    "Intel",
                    "https://www.intel.com/content/www/us/en/support/detect.html",
                )
            } else {
                return None;
            };
            Some(VendorHint {
                device: d.name.clone(),
                vendor: vendor.into(),
                url: url.into(),
                note: format!(
                    "{vendor} doesn't always put its newest graphics driver on Windows Update."
                ),
            })
        })
        .collect::<Vec<_>>();
    for d in &without_driver {
        if !updates.iter().any(|u| u.row().device == d.name) {
            hints.push(VendorHint {
                device: d.name.clone(),
                vendor: String::new(),
                url: String::new(),
                note: "Has no driver, and Microsoft has none for it. Check your PC maker's site."
                    .into(),
            });
        }
    }
    // Vendor drivers nobody could be asked about: name them instead of calling them up to date.
    let unchecked: Vec<&devices::Device> = devices
        .iter()
        .filter(|d| !d.provider.is_empty() && !d.provider.to_lowercase().starts_with("microsoft"))
        .filter(|d| !nvidia::matches(d) && !hdaudio::matches(d))
        .filter(|d| !listed.contains(&d.device_id))
        .filter(|d| {
            !answers
                .iter()
                .any(|(a, r)| r.is_err() && a.device_id == d.device_id)
        })
        .filter(|d| !updates.iter().any(|u| u.row().device == d.name))
        .collect();
    for d in &unchecked {
        rep.report(
            format!(
                "{} {} ({}): only the vendor can tell",
                d.name, d.version, d.provider
            ),
            None,
            Level::Info,
        );
    }
    hints.extend(vendors::hints(&unchecked));
    hints.extend(
        devices::board().and_then(|b| vendors::bios_hint(&b, chrono::Local::now().date_naive())),
    );

    rep.step(100.0, 0.0);
    rep.report(
        format!("Scan finished: {} update(s) found.", updates.len()),
        Some(1.0),
        Level::Ok,
    );
    unreachable.dedup();
    Ok(Scan {
        devices: devices.len() + without_driver.len(),
        updates,
        hints,
        unreachable,
    })
}

/// The Windows Update ID of an update, to recognize the same offer from the cached and online search.
fn update_id(u: &Update) -> Option<String> {
    match u {
        Update::Windows(o) => Some(o.update_id.clone()),
        Update::Nvidia(_) | Update::NvidiaAudio(_) | Update::Catalog(_) => None,
    }
}

/// NVIDIA graphics drivers come from the NVIDIA check; skip Windows Update's copy of them.
fn covered_by_nvidia_check(o: &winupdate::WuOffer) -> bool {
    o.class.eq_ignore_ascii_case("Display") && o.vendor.to_lowercase().contains("nvidia")
}

/// Windows Update driver offers with what's needed to install them (for the install helper).
fn search_windows_update(devices: &[devices::Device]) -> Result<Vec<winupdate::WuUpdate>, String> {
    Ok(winupdate::search(devices)?
        .into_iter()
        .filter(|u| !covered_by_nvidia_check(&u.offer))
        .collect())
}
// ------------------------------------------------------------------ window side of installing

/// Starts the elevated helper for `job` and relays its progress until it finishes.
fn run_elevated_install(rep: &mut Reporter, job: &Job) -> Msg {
    let jobs_dir = system::data_dir().join("jobs");
    let _ = fs::create_dir_all(&jobs_dir);
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let job_path = jobs_dir.join(format!("job-{stamp}.json"));
    let progress_path = progress_path_for(&job_path);
    let _ = fs::remove_file(&progress_path);
    if let Err(e) = serde_json::to_string(job)
        .map_err(|e| e.to_string())
        .and_then(|s| fs::write(&job_path, s).map_err(|e| e.to_string()))
    {
        return Msg::Failed(format!("Couldn't prepare the install: {e}"));
    }

    rep.step(0.0, 100.0);
    // Some(0.0), not None: the bar must not creep while Windows waits for the user.
    rep.info("Waiting for you to allow admin rights...", Some(0.0));
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return Msg::Failed(e.to_string()),
    };
    let helper = match system::launch_elevated(
        &exe,
        &format!("--install \"{}\"", job_path.display()),
    ) {
        Ok(h) => h,
        Err(system::LaunchError::Cancelled) => {
            let _ = fs::remove_file(&job_path);
            return Msg::Installed {
                results: Vec::new(),
                reboot_needed: false,
                stopped: Some("Installing drivers needs admin rights, and the prompt was cancelled. Nothing was changed.".into()),
            };
        }
        Err(system::LaunchError::Other(e)) => {
            let _ = fs::remove_file(&job_path);
            return Msg::Failed(format!("Couldn't start the installer: {e}"));
        }
    };

    // Follow the progress file: forward each complete line, stop at the final message or when the helper exits.
    let mut offset = 0u64;
    let mut pending = String::new();
    let mut last: Option<Msg> = None;
    loop {
        let exited = helper.wait(Duration::from_millis(200));
        if let Ok(mut f) = File::open(&progress_path) {
            if f.seek(SeekFrom::Start(offset)).is_ok() {
                let mut chunk = String::new();
                if let Ok(n) = f.read_to_string(&mut chunk) {
                    offset += n as u64;
                    pending.push_str(&chunk);
                }
            }
        }
        while let Some(nl) = pending.find('\n') {
            let line: String = pending.drain(..=nl).collect();
            match serde_json::from_str::<Msg>(line.trim()) {
                Ok(msg @ Msg::Progress { .. }) => rep.send(msg),
                Ok(msg) => last = Some(msg),
                Err(_) => {}
            }
        }
        if exited {
            break;
        }
    }
    let code = helper.exit_code();
    let _ = fs::remove_file(&job_path);
    let _ = fs::remove_file(&progress_path);
    last.unwrap_or_else(|| {
        Msg::Failed(format!(
            "The installer stopped unexpectedly (exit code {code})."
        ))
    })
}

fn progress_path_for(job: &Path) -> PathBuf {
    job.with_extension("progress")
}

// ------------------------------------------------------------------ elevated helper

/// Entry point for `DriverBuddy.exe --install <job>`, started elevated by the window.
/// Returns the process exit code.
pub fn run_install_helper(job_path: &Path) -> i32 {
    system::init_com();
    let progress = match OpenOptions::new()
        .create(true)
        .append(true)
        .open(progress_path_for(job_path))
    {
        Ok(f) => Mutex::new(f),
        Err(_) => return 2,
    };
    let mut rep = Reporter::new(move |msg| {
        if let (Ok(mut f), Ok(line)) = (progress.lock(), serde_json::to_string(&msg)) {
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        }
    });
    let job: Job = match fs::read_to_string(job_path)
        .map_err(|e| e.to_string())
        .and_then(|s| serde_json::from_str(&s).map_err(|e| e.to_string()))
    {
        Ok(j) => j,
        Err(e) => {
            rep.send(Msg::Failed(format!("Couldn't read the install job: {e}")));
            return 1;
        }
    };
    let msg = install(&mut rep, job);
    rep.send(msg);
    0
}

fn install(rep: &mut Reporter, job: Job) -> Msg {
    rep.step(0.0, 8.0);
    rep.waiting("Making a restore point first, just in case...", 20.0);
    match system::create_restore_point() {
        Ok(detail) => rep.report(detail, Some(1.0), Level::Ok),
        Err(detail) => {
            rep.report(detail.clone(), Some(1.0), Level::Error);
            return Msg::Installed {
                results: Vec::new(),
                reboot_needed: false,
                stopped: Some(format!("{detail} Nothing was changed.")),
            };
        }
    }

    let steps = job.nvidia.len()
        + usize::from(!job.nvidia_audio.is_empty())
        + usize::from(!job.windows.is_empty())
        + usize::from(!job.catalog.is_empty());
    let span = 92.0 / steps.max(1) as f32;
    let mut base = 8.0;
    let mut results = Vec::new();
    let mut reboot = false;

    for u in &job.nvidia {
        rep.step(base, span);
        rep.info(
            format!("Updating {} to {}...", u.device, u.latest),
            Some(0.0),
        );
        let r = nvidia::install(u, rep);
        rep.report(
            format!("{}: {}", r.update, r.detail),
            Some(1.0),
            if r.ok { Level::Ok } else { Level::Error },
        );
        results.push(r);
        base += span;
    }

    if !job.nvidia_audio.is_empty() {
        rep.step(base, span);
        for a in &job.nvidia_audio {
            let r = hdaudio::install(a, rep);
            rep.report(
                format!("{}: {}", r.update, r.detail),
                Some(1.0),
                if r.ok { Level::Ok } else { Level::Error },
            );
            results.push(r);
        }
        base += span;
    }

    if !job.windows.is_empty() {
        rep.step(base, span);
        rep.waiting("Looking up the Windows Update drivers again...", 12.0);
        let offers = devices::installed_drivers().and_then(|d| search_windows_update(&d));
        match offers {
            Ok(offers) => {
                let mut chosen = Vec::new();
                for w in &job.windows {
                    match offers.iter().position(|o| o.offer.update_id == w.update_id) {
                        Some(i) => chosen.push(i),
                        None => results.push(ResultRow {
                            restart: false,
                            update: w.title.clone(),
                            ok: false,
                            detail: "Windows Update no longer offers this driver.".into(),
                        }),
                    }
                }
                let chosen: Vec<_> = offers
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| chosen.contains(i))
                    .map(|(_, o)| o)
                    .collect();
                if !chosen.is_empty() {
                    match winupdate::install(&chosen, rep) {
                        Ok((rows, needs_reboot)) => {
                            reboot |= needs_reboot;
                            for r in &rows {
                                rep.report(
                                    format!("{}: {}", r.update, r.detail),
                                    Some(1.0),
                                    if r.ok { Level::Ok } else { Level::Error },
                                );
                            }
                            results.extend(rows);
                        }
                        Err(e) => {
                            rep.report(
                                format!("Windows Update install failed: {e}"),
                                Some(1.0),
                                Level::Error,
                            );
                            results.push(ResultRow {
                                restart: false,
                                update: "Windows Update drivers".into(),
                                ok: false,
                                detail: e,
                            });
                        }
                    }
                }
            }
            Err(e) => {
                rep.report(
                    format!("Windows Update search failed: {e}"),
                    Some(1.0),
                    Level::Error,
                );
                results.push(ResultRow {
                    restart: false,
                    update: "Windows Update drivers".into(),
                    ok: false,
                    detail: e,
                });
            }
        }
        base += span;
    }

    if !job.catalog.is_empty() {
        rep.step(base, span);
        // Network drivers last: installing one can cut the internet the others still need.
        let (network, others): (Vec<_>, Vec<_>) = job.catalog.iter().partition(|c| c.network);
        for c in others.into_iter().chain(network) {
            let (r, needs_reboot) = catalog::install(c, rep);
            reboot |= needs_reboot;
            rep.report(
                format!("{}: {}", r.update, r.detail),
                Some(1.0),
                if r.ok { Level::Ok } else { Level::Error },
            );
            results.push(r);
        }
    }

    rep.step(100.0, 0.0);
    rep.report("All done.", Some(1.0), Level::Ok);
    Msg::Installed {
        results,
        reboot_needed: reboot || system::reboot_pending(),
        stopped: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_a_download_from_its_speed() {
        // A quarter in 10 seconds: 30 more to go.
        assert_eq!(secs_left(10.0, 25.0, 100.0), Some(30.0));
        assert_eq!(secs_left(1.0, 25.0, 100.0), None); // too early to say
        assert_eq!(secs_left(10.0, 25.0, 0.0), None); // size unknown
    }
}
