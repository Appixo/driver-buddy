//! NVIDIA GeForce: finds the latest Game Ready driver for each NVIDIA GPU and installs it silently.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use super::devices::{self, Device};
use super::system;
use super::{Level, Reporter, ResultRow};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct NvidiaUpdate {
    pub device: String,
    pub device_id: String,
    pub installed: String,
    pub latest: String,
    pub size: String,
    pub url: String,
}

pub fn matches(dev: &Device) -> bool {
    dev.class.eq_ignore_ascii_case("DISPLAY") && dev.manufacturer.to_lowercase().contains("nvidia")
}

/// Windows shows NVIDIA drivers as e.g. 32.0.16.2140; NVIDIA calls that 621.40.
/// The NVIDIA number is the last digit of the third part plus the four-digit fourth part.
pub fn nvidia_version(windows_version: &str) -> Option<String> {
    let parts: Vec<&str> = windows_version.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let digits = format!("{}{:0>4}", parts[2].chars().last()?, parts[3]);
    let major: u32 = digits.get(0..3)?.parse().ok()?;
    Some(format!("{major}.{}", digits.get(3..5)?))
}

fn version_key(v: &str) -> (u32, u32) {
    let mut it = v.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0))
}

struct Product {
    name: String,
    series: String,
    id: String,
}

static PRODUCTS: Mutex<Option<Vec<Product>>> = Mutex::new(None);

fn get_text(url: &str) -> Result<String, String> {
    ureq::get(url)
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())
}

/// NVIDIA's own product list maps a GPU name to the series and product ids its driver lookup needs.
fn find_product(device_name: &str) -> Result<Option<(String, String)>, String> {
    let mut cache = PRODUCTS.lock().unwrap();
    if cache.is_none() {
        let xml = get_text("https://www.nvidia.com/Download/API/lookupValueSearch.aspx?TypeID=3")?;
        let doc = roxmltree::Document::parse(&xml).map_err(|e| e.to_string())?;
        let list = doc
            .descendants()
            .filter(|n| n.has_tag_name("LookupValue"))
            .filter_map(|n| {
                let child = |tag: &str| {
                    n.children()
                        .find(|c| c.has_tag_name(tag))
                        .and_then(|c| c.text())
                        .map(str::to_string)
                };
                Some(Product {
                    name: child("Name")?,
                    id: child("Value")?,
                    series: n.attribute("ParentID")?.to_string(),
                })
            })
            .collect();
        *cache = Some(list);
    }
    let name = device_name.trim().trim_start_matches("NVIDIA ").trim();
    Ok(cache
        .as_ref()
        .unwrap()
        .iter()
        .find(|p| p.name == name)
        .map(|p| (p.series.clone(), p.id.clone())))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(b) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn check(dev: &Device) -> Result<Option<NvidiaUpdate>, String> {
    let installed = nvidia_version(&dev.version)
        .ok_or_else(|| format!("unexpected driver version {}", dev.version))?;
    let (series, product) = find_product(&dev.name)?
        .ok_or_else(|| format!("NVIDIA's product list has no entry named '{}'", dev.name))?;

    let url = format!(
        "https://gfwsl.geforce.com/services_toolkit/services/com/nvidia/services/AjaxDriverService.php\
         ?func=DriverManualLookup&psid={series}&pfid={product}&osID=57&languageCode=1033\
         &isWHQL=1&dch=1&upCRD=0&sort1=0&numberOfResults=1"
    );
    let json: serde_json::Value =
        serde_json::from_str(&get_text(&url)?).map_err(|e| e.to_string())?;
    let info = &json["IDS"][0]["downloadInfo"];
    let latest = info["Version"]
        .as_str()
        .ok_or("NVIDIA's answer had no driver version")?
        .to_string();
    if version_key(&latest) <= version_key(&installed) {
        return Ok(None);
    }
    Ok(Some(NvidiaUpdate {
        device: dev.name.clone(),
        device_id: dev.device_id.clone(),
        installed,
        latest,
        size: percent_decode(info["DownloadURLFileSize"].as_str().unwrap_or("")),
        url: info["DownloadURL"]
            .as_str()
            .ok_or("NVIDIA's answer had no download link")?
            .to_string(),
    }))
}

/// Streams the download so progress can be shown; the file only gets its real name once complete.
fn download(u: &NvidiaUpdate, path: &Path, rep: &Reporter) -> Result<(), String> {
    system::log_line(&format!("Downloading NVIDIA {}", u.latest));
    let resp = ureq::get(&u.url).call().map_err(|e| e.to_string())?;
    let total: f64 = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    let mut reader = resp.into_body().into_reader();
    let part = path.with_extension("part");
    let mut out = fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 1 << 20];
    let (mut done, mut last_pct) = (0f64, -1i64);
    let started = std::time::Instant::now();
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as f64;
        if total > 0.0 {
            let pct = (100.0 * done / total) as i64;
            if pct != last_pct {
                last_pct = pct;
                rep.downloading(
                    format!(
                        "Downloading NVIDIA {} ({:.0} of {:.0} MB)",
                        u.latest,
                        done / 1048576.0,
                        total / 1048576.0
                    ),
                    (0.6 * done / total) as f32,
                    super::secs_left(started.elapsed().as_secs_f32(), done, total),
                );
            }
        }
    }
    drop(out);
    fs::rename(&part, path).map_err(|e| e.to_string())
}

fn seven_zip() -> Option<PathBuf> {
    for base in [
        std::env::var("ProgramFiles"),
        std::env::var("ProgramFiles(x86)"),
    ]
    .into_iter()
    .flatten()
    {
        let p = Path::new(&base).join("7-Zip").join("7z.exe");
        if p.exists() {
            return Some(p);
        }
    }
    None
}

fn require_nvidia_signature(path: &Path) -> Result<(), String> {
    let signer = system::verified_signer(path)?;
    if signer != "NVIDIA Corporation" {
        return Err(format!(
            "{} is signed by '{signer}', not NVIDIA Corporation. Not running it.",
            path.display()
        ));
    }
    Ok(())
}

pub fn install(u: &NvidiaUpdate, rep: &Reporter) -> ResultRow {
    let label = format!("{} {} -> {}", u.device, u.installed, u.latest);
    match try_install(u, rep) {
        Ok(Outcome::Installed(detail)) => ResultRow {
            update: label,
            ok: true,
            detail,
            restart: false,
        },
        Ok(Outcome::NeedsRestart(detail)) => ResultRow {
            update: label,
            ok: false,
            detail,
            restart: true,
        },
        Ok(Outcome::Failed(detail)) | Err(detail) => ResultRow {
            update: label,
            ok: false,
            detail,
            restart: false,
        },
    }
}

enum Outcome {
    Installed(String),
    /// NVIDIA's installer did part of the work and needs Windows to restart before it can finish.
    NeedsRestart(String),
    Failed(String),
}

/// The job file comes from a folder the normal user can write, so only accept NVIDIA's own download servers.
fn is_nvidia_download(url: &str) -> bool {
    url.strip_prefix("https://")
        .and_then(|rest| rest.split('/').next())
        .is_some_and(|host| {
            host.eq_ignore_ascii_case("nvidia.com")
                || host.to_ascii_lowercase().ends_with(".nvidia.com")
        })
}

fn try_install(u: &NvidiaUpdate, rep: &Reporter) -> Result<Outcome, String> {
    if !is_nvidia_download(&u.url) {
        return Err(format!(
            "Refusing a download link that isn't on nvidia.com: {}",
            u.url
        ));
    }
    // Admin-only folder: nothing running as the normal user can swap the installer
    // between the signature check and running it elevated.
    let dir = system::admin_work_dir()?.join(format!("nvidia-{}", u.latest));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file_name = u.url.rsplit('/').next().unwrap_or("nvidia-driver.exe");
    let pkg = dir.join(file_name);

    if pkg.exists() {
        rep.info("Using the NVIDIA package downloaded earlier.", Some(0.6));
    } else {
        download(u, &pkg, rep)?;
    }
    require_nvidia_signature(&pkg)?;
    rep.report(
        "Package is signed by NVIDIA Corporation.",
        Some(0.62),
        Level::Ok,
    );

    // With 7-Zip, unpack and run setup.exe after checking its own signature too. Without it, run
    // the signed package itself: it passes the silent-install switches on to its setup.exe.
    let extract = dir.join("extracted");
    let _ = fs::remove_dir_all(&extract);
    let setup = match seven_zip() {
        Some(sz) => {
            rep.waiting("Unpacking the NVIDIA package...", 12.0);
            let status = Command::new(sz)
                .arg("x")
                .arg(&pkg)
                .arg(format!("-o{}", extract.display()))
                .arg("-y")
                .creation_flags_no_window()
                .status()
                .map_err(|e| e.to_string())?;
            if !status.success() {
                return Err(format!(
                    "7-Zip could not unpack the package (exit {}).",
                    status.code().unwrap_or(-1)
                ));
            }
            let setup = extract.join("setup.exe");
            require_nvidia_signature(&setup)?;
            setup
        }
        None => pkg.clone(),
    };

    // A normal install keeps NVIDIA settings. Only when that doesn't take, retry as a clean
    // install, which resets them but clears whatever blocked the first attempt.
    // NVIDIA's installer takes a few minutes (621.47 took 4 min 23 s on an RTX 3080) and reports
    // nothing while it works.
    rep.waiting(
        format!(
            "Installing NVIDIA {}. The screen may flicker; this takes a few minutes...",
            u.latest
        ),
        240.0,
    );
    let (mut code, mut now) = run_setup(&setup, false, u)?;
    // Exit code 1 (or a restart Windows now wants) means NVIDIA's installer did part of the job,
    // like removing old components, and has to continue after a restart. Retrying right away
    // can't work then: a clean install started with that restart pending failed within seconds.
    if now != u.latest && (code == 1 || system::reboot_pending()) {
        let _ = fs::remove_dir_all(&extract);
        return Ok(Outcome::NeedsRestart(format!(
            "NVIDIA's installer needs Windows to restart before it can finish (setup exit {code}). Restart your PC; if this update is still listed afterwards, press Update all once more."
        )));
    }
    let mut clean_retry = false;
    if now != u.latest {
        clean_retry = true;
        rep.report(
            format!(
                "The normal install didn't take (setup exit {code}); trying a clean install..."
            ),
            None,
            Level::Warn,
        );
        (code, now) = run_setup(&setup, true, u)?;
    }
    rep.info("Checking the GPU reports the new version...", Some(0.95));
    let _ = fs::remove_dir_all(&extract);

    let how = if clean_retry {
        "clean install; NVIDIA settings were reset"
    } else {
        "settings kept"
    };
    if now == u.latest {
        // Done with the ~1 GB package; on failure it stays so a retry doesn't download it again.
        let _ = fs::remove_dir_all(&dir);
        Ok(Outcome::Installed(format!(
            "Installed ({how}); the GPU now reports {now}."
        )))
    } else {
        Ok(Outcome::Failed(format!(
            "Setup exit {code} (0x{:08X}), also with a clean install; the GPU still reports {now}. You can run the package by hand: {}",
            code as u32,
            pkg.display()
        )))
    }
}

/// Runs NVIDIA's silent setup and returns its exit code and the version the GPU reports afterwards.
fn run_setup(setup: &Path, clean: bool, u: &NvidiaUpdate) -> Result<(i32, String), String> {
    let mut args = vec!["-s", "-noreboot", "-noeula"];
    if clean {
        args.push("-clean");
    }
    let code = Command::new(setup)
        .args(&args)
        .status()
        .map_err(|e| e.to_string())?
        .code()
        .unwrap_or(-1);
    let now = devices::current_version(&u.device_id)
        .and_then(|v| nvidia_version(&v))
        .unwrap_or_else(|| "?".into());
    Ok((code, now))
}

trait NoWindow {
    fn creation_flags_no_window(&mut self) -> &mut Self;
}

impl NoWindow for Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        self.creation_flags(CREATE_NO_WINDOW)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_windows_version_to_nvidia_version() {
        assert_eq!(nvidia_version("32.0.16.2140").as_deref(), Some("621.40"));
        assert_eq!(nvidia_version("32.0.16.2124").as_deref(), Some("621.24"));
        assert_eq!(nvidia_version("32.0.15.8097").as_deref(), Some("580.97"));
        assert_eq!(nvidia_version("31.0.15.0612").as_deref(), Some("506.12"));
    }

    #[test]
    fn compares_versions() {
        assert!(version_key("621.40") > version_key("621.24"));
        assert!(version_key("622.07") > version_key("621.40"));
    }

    #[test]
    fn only_accepts_nvidia_download_links() {
        assert!(is_nvidia_download(
            "https://us.download.nvidia.com/Windows/621.40/621.40-desktop.exe"
        ));
        assert!(!is_nvidia_download("http://us.download.nvidia.com/x.exe"));
        assert!(!is_nvidia_download("https://nvidia.com.evil.example/x.exe"));
        assert!(!is_nvidia_download("https://evilnvidia.com/x.exe"));
    }

    #[test]
    fn decodes_percent_escapes() {
        assert_eq!(percent_decode("1.04%20GB"), "1.04 GB");
        assert_eq!(percent_decode("Windows%2011"), "Windows 11");
    }
}
