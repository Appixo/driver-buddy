//! Scanning and installing.
//!
//! The window runs as the normal user: scanning needs no admin rights. Installing does, so
//! "Update all" writes the chosen updates to a job file and starts this same exe elevated in
//! install mode (`--install <job>`). That helper writes its progress to a file next to the job,
//! which the window's worker follows and shows live.

mod devices;
pub mod install;
mod nvidia;
mod system;
mod winupdate;

pub use system::{data_dir, logs_dir};

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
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

/// A graphics card whose vendor doesn't always put its newest driver on Windows Update.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VendorHint {
    pub device: String,
    pub vendor: String,
    pub url: String,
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
    /// The named steps of the job that's starting (shown as a step indicator). Empty clears it.
    Stages(Vec<String>),
    /// `percent` is None while a step has no measurable progress. `stage` is the index into the
    /// last `Stages`; equal to its length once everything is done.
    Progress {
        percent: Option<f32>,
        text: String,
        level: Level,
        #[serde(default)]
        stage: Option<usize>,
        /// Where the bar may creep to while `percent` is None (the end of the current step).
        #[serde(default)]
        ceiling: Option<f32>,
        /// Roughly how long the current unmeasured step usually takes, in seconds, so the bar
        /// creeps at a matching pace instead of rushing to the end and waiting there.
        #[serde(default)]
        eta: Option<f32>,
    },
    /// Updates found so far during a scan, to show right away. `Scanned` follows with the full list.
    Found(Vec<UpdateRow>),
    Scanned {
        devices: usize,
        updates: Vec<UpdateRow>,
        hints: Vec<VendorHint>,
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
/// Each `step` call also moves on to the next named stage announced by `stages`.
pub struct Reporter {
    sink: Box<dyn Fn(Msg) + Send>,
    base: f32,
    span: f32,
    stage: Option<usize>,
}

impl Reporter {
    fn new(sink: impl Fn(Msg) + Send + 'static) -> Self {
        Reporter {
            sink: Box::new(sink),
            base: 0.0,
            span: 100.0,
            stage: None,
        }
    }

    /// Announces the named steps of a job; the following `step` calls walk through them in order.
    pub fn stages(&mut self, names: Vec<String>) {
        self.stage = None;
        (self.sink)(Msg::Stages(names));
    }

    pub fn step(&mut self, base: f32, span: f32) {
        self.base = base;
        self.span = span;
        self.stage = Some(self.stage.map_or(0, |s| s + 1));
    }

    pub fn report(&self, text: impl Into<String>, fraction: Option<f32>, level: Level) {
        let percent = fraction.map(|f| self.base + self.span * f.clamp(0.0, 1.0));
        let text = text.into();
        system::log_line(&text);
        (self.sink)(Msg::Progress {
            percent,
            text,
            level,
            stage: self.stage,
            ceiling: fraction.is_none().then_some(self.base + self.span),
            eta: None,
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
            stage: self.stage,
            ceiling: Some(self.base + self.span),
            eta: Some(expected_secs),
        });
    }

    pub fn info(&self, text: impl Into<String>, fraction: Option<f32>) {
        self.report(text, fraction, Level::Info);
    }

    fn send(&self, msg: Msg) {
        (self.sink)(msg);
    }
}

/// One found update and what is needed to install it.
enum Update {
    Nvidia(nvidia::NvidiaUpdate),
    Windows(winupdate::WuOffer),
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
            Update::Windows(u) => UpdateRow {
                device: u.device.clone(),
                installed: u.installed.clone(),
                latest: u.title.clone(),
                source: "Windows Update".into(),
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
    windows: Vec<WuJob>,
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
                    Ok((devices, updates, hints)) => {
                        let rows = updates.iter().map(Update::row).collect();
                        found = updates;
                        rep.send(Msg::Scanned {
                            devices,
                            updates: rows,
                            hints,
                        });
                    }
                    Err(e) => rep.send(Msg::Failed(e)),
                }
            }
            Command::Install { picked } => {
                let mut job = Job {
                    nvidia: Vec::new(),
                    windows: Vec::new(),
                };
                for u in found
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| picked.contains(i))
                    .map(|(_, u)| u)
                {
                    match u {
                        Update::Nvidia(n) => job.nvidia.push(n.clone()),
                        Update::Windows(w) => job.windows.push(WuJob {
                            update_id: w.update_id.clone(),
                            title: w.title.clone(),
                        }),
                    }
                }
                system::log_line(&format!(
                    "Updating {} driver(s).",
                    job.nvidia.len() + job.windows.len()
                ));
                let msg = run_elevated_install(&mut rep, &job);
                rep.send(msg);
            }
        }
    }
}

fn scan(rep: &mut Reporter) -> Result<(usize, Vec<Update>, Vec<VendorHint>), String> {
    rep.stages(vec![
        "Your devices".into(),
        "NVIDIA".into(),
        "Windows Update".into(),
    ]);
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
            Err(e) => rep.report(
                format!("{}: check failed: {e}", dev.name),
                Some(done),
                Level::Error,
            ),
        }
    }

    rep.step(30.0, 70.0);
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
    rep.waiting("Asking Windows Update (this can take a minute)...", left);
    let offers = wu_rx
        .recv()
        .unwrap_or_else(|_| Err("the Windows Update search stopped unexpectedly".into()));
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
        Err(e) => rep.report(
            format!("Windows Update search failed: {e}"),
            Some(1.0),
            Level::Error,
        ),
    }
    // AMD and Intel graphics with no update offered here: point to the vendor's own driver page.
    let hints = devices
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
            })
        })
        .collect::<Vec<_>>();

    rep.step(100.0, 0.0);
    rep.report(
        format!("Scan finished: {} update(s) found.", updates.len()),
        Some(1.0),
        Level::Ok,
    );
    Ok((devices.len(), updates, hints))
}

/// The Windows Update ID of an update, to recognize the same offer from the cached and online search.
fn update_id(u: &Update) -> Option<String> {
    match u {
        Update::Windows(o) => Some(o.update_id.clone()),
        Update::Nvidia(_) => None,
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

    // The helper announces its own steps once it runs; until then just the waiting message.
    rep.stages(Vec::new());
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
                Ok(msg @ (Msg::Progress { .. } | Msg::Stages(_))) => rep.send(msg),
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
    let mut stages = vec!["Restore point".to_string()];
    for u in &job.nvidia {
        stages.push(if job.nvidia.len() > 1 {
            format!("NVIDIA ({})", u.device)
        } else {
            "NVIDIA driver".into()
        });
    }
    if !job.windows.is_empty() {
        stages.push("Windows Update".into());
    }
    rep.stages(stages);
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

    let steps = job.nvidia.len() + usize::from(!job.windows.is_empty());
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
    }

    rep.step(100.0, 0.0);
    rep.report("All done.", Some(1.0), Level::Ok);
    Msg::Installed {
        results,
        reboot_needed: reboot || system::reboot_pending(),
        stopped: None,
    }
}
