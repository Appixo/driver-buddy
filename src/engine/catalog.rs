//! Microsoft Update Catalog: drivers vendors published through Microsoft that Windows Update doesn't
//! offer to this PC by itself (staged, optional, or simply not pushed yet).
//!
//! The catalog has no API, so this reads its web pages. To stay safe it only offers a driver that
//! lists the very ID the current driver was matched on (or a more specific one), so a variant made
//! for another PC maker is never offered, and that is newer by both version and date. The elevated
//! helper looks everything up again itself, checks the file's SHA-256 and leaves the final say to
//! Windows, which only installs signed drivers and keeps the current one if that fits better.

use std::fs;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::devices::{self, Device};
use super::system;
use super::{Reporter, ResultRow};

const SITE: &str = "https://www.catalog.update.microsoft.com";
/// Lookups at the same time: quick enough, without hammering Microsoft's site.
const PARALLEL: usize = 4;
/// How many newer-looking results to open to find one for exactly this device.
const MAX_DETAILS: usize = 6;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CatalogOffer {
    pub update_id: String,
    pub device: String,
    pub device_id: String,
    pub installed: String,
    pub latest: String,
    pub title: String,
    pub size: String,
    /// A network adapter's driver; those go last.
    #[serde(default)]
    pub network: bool,
}

/// What the catalog says about one device.
#[derive(Clone, Debug, Default)]
pub struct Lookup {
    /// The catalog has drivers for this device, so "nothing newer" means something.
    pub listed: bool,
    pub offer: Option<CatalogOffer>,
}

/// Whether the catalog can say anything useful about this device: real hardware with a driver from
/// its vendor (Microsoft's own drivers come with Windows' updates), or hardware without a driver.
pub fn matches(dev: &Device) -> bool {
    !dev.class.eq_ignore_ascii_case("FIRMWARE")
        && !dev.provider.to_lowercase().starts_with("microsoft")
        && search_ids(dev).next().is_some()
}

/// The IDs to search for. With a driver: the ID it was matched on. Without: the hardware IDs.
fn search_ids(dev: &Device) -> impl Iterator<Item = &str> {
    let ids: Vec<&str> = if dev.has_driver() {
        vec![dev.matching_id.as_str()]
    } else {
        dev.hardware_ids.iter().map(String::as_str).collect()
    };
    ids.into_iter().filter(|id| is_specific(id)).take(4)
}

/// Names one product of one maker, unlike class-wide IDs such as PCI\VEN_1022&CC_0601.
fn is_specific(id: &str) -> bool {
    let id = id.to_ascii_uppercase();
    let Some((bus, rest)) = id.split_once('\\') else {
        return false;
    };
    match bus {
        "ACPI" | "MONITOR" => rest.len() >= 7,
        "PCI" | "USB" | "HDAUDIO" | "HID" | "INTELAUDIO" | "SCSI" | "BTHENUM" | "BTHUSB" => {
            (rest.contains("VEN_") && rest.contains("DEV_"))
                || (rest.contains("VID_") && rest.contains("PID_"))
        }
        _ => false,
    }
}

/// Whether a driver listing `ids` fits this device at least as precisely as the current one.
fn fits(dev: &Device, ids: &[String]) -> bool {
    let lists = |id: &str| ids.iter().any(|x| x.eq_ignore_ascii_case(id));
    if !dev.has_driver() {
        return dev
            .hardware_ids
            .iter()
            .any(|id| is_specific(id) && lists(id));
    }
    // Hardware IDs run from most to least specific; stop at the one in use now.
    let current = dev
        .hardware_ids
        .iter()
        .position(|id| id.eq_ignore_ascii_case(&dev.matching_id));
    let better = &dev.hardware_ids[..current.unwrap_or(dev.hardware_ids.len())];
    lists(&dev.matching_id) || better.iter().any(|id| is_specific(id) && lists(id))
}

// ------------------------------------------------------------------ reading the catalog

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into()
}

fn get(agent: &ureq::Agent, page: &str, key: &str, value: &str) -> Result<String, String> {
    agent
        .get(format!("{SITE}/{page}"))
        .query(key, value)
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())
}

#[derive(Debug, PartialEq)]
struct Row {
    update_id: String,
    title: String,
    products: String,
    version: String,
    size: String,
}

/// The text between `start` and `end`.
fn between<'a>(s: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let from = s.find(start)? + start.len();
    Some(&s[from..from + s[from..].find(end)?])
}

/// HTML to plain text: no tags, single spaces.
fn text(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_guid(s: &str) -> bool {
    s.len() == 36 && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// The rows of a search result page, newest first as the catalog lists them.
fn parse_rows(html: &str) -> Vec<Row> {
    html.split("<tr id=\"")
        .skip(1)
        .filter_map(|part| {
            let id = part.get(..36).filter(|id| is_guid(id))?;
            let row = part.split("</tr>").next()?;
            let cell = |n: usize| {
                between(row, &format!("{id}_C{n}_R"), "</td>")
                    .and_then(|c| c.split_once('>'))
                    .map(|(_, c)| text(c))
            };
            let title = cell(1)?;
            let version = cell(5)
                .filter(|v| parse_version(v).is_some())
                .or_else(|| version_in_title(&title))?;
            Some(Row {
                update_id: id.to_string(),
                products: cell(2)?,
                version,
                size: between(row, &format!("{id}_size\">"), "<").map(text)?,
                title,
            })
        })
        .collect()
}

/// Older entries only have the version in the title: "Logitech - Image - 1.4.40.0".
fn version_in_title(title: &str) -> Option<String> {
    title
        .rsplit([' ', '('])
        .map(|w| w.trim_matches([')', '(']))
        .find(|w| parse_version(w).is_some())
        .map(str::to_string)
}

/// "2.1.5.15" as numbers, so 2.1.5.15 counts as newer than 2.1.5.9.
fn parse_version(v: &str) -> Option<[u64; 4]> {
    let mut out = [0; 4];
    let parts: Vec<&str> = v.trim().split('.').collect();
    if !(2..=4).contains(&parts.len()) {
        return None;
    }
    for (slot, p) in out.iter_mut().zip(parts) {
        *slot = p.parse().ok()?;
    }
    Some(out)
}

/// The catalog's "7/22/2026" as 20260722.
fn parse_date(s: &str) -> Option<u32> {
    let mut p = s.trim().split('/').map(|x| x.parse::<u32>().ok());
    let (m, d, y) = (p.next()??, p.next()??, p.next()??);
    Some(y * 10000 + m * 100 + d)
}

/// Whether a result is meant for this Windows build, from its products, such as
/// "Windows 11 Client, version 25H2 and later, Servicing Drivers".
fn for_this_windows(products: &str, build: u32) -> bool {
    const RELEASES: [(&str, u32); 7] = [
        ("version 21H2", 22000),
        ("version 22H2", 22621),
        ("version 23H2", 22631),
        ("version 24H2", 26100),
        ("version 25H2", 26200),
        ("version 26H2", 26300),
        ("version 26H1", 28000),
    ];
    let p = products.to_lowercase();
    if p.contains("server") && !p.contains("client") {
        return false;
    }
    if p.contains("windows 10") {
        return p.contains("and later");
    }
    p.contains("client")
        && RELEASES.iter().any(|(name, from)| {
            build >= *from && p.contains(&format!("{} and later", name.to_lowercase()))
        })
}

struct Details {
    version: String,
    date: u32,
    hardware_ids: Vec<String>,
}

fn parse_details(html: &str) -> Option<Details> {
    let span = |id: &str| between(html, &format!("id=\"ScopedViewHandler_{id}\">"), "<").map(text);
    // The IDs sit in a list between two headings; as text they're separated by spaces.
    let plain = text(html);
    let ids = between(&plain, "Supported Hardware IDs", "Supported Update IDs")
        .or_else(|| plain.split_once("Supported Hardware IDs").map(|(_, r)| r))?;
    Some(Details {
        version: span("version")?,
        date: parse_date(&span("versionDate")?)?,
        hardware_ids: ids
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|w| w.contains('\\'))
            .map(str::to_string)
            .collect(),
    })
}

/// Opens one catalog entry and confirms it's newer and made for this device.
/// Both the scan and the elevated helper decide with this.
fn confirm(agent: &ureq::Agent, update_id: &str, dev: &Device) -> Result<Option<Details>, String> {
    if !is_guid(update_id) {
        return Err("That isn't a catalog update ID.".into());
    }
    let html = get(agent, "ScopedViewInline.aspx", "updateid", update_id)?;
    let d = parse_details(&html).ok_or("Microsoft's catalog page looks different than expected")?;
    let newer = !dev.has_driver()
        || (parse_version(&d.version) > parse_version(&dev.version) && d.date >= dev.date);
    Ok((newer && fits(dev, &d.hardware_ids)).then_some(d))
}

fn check(agent: &ureq::Agent, dev: &Device, build: u32) -> Result<Lookup, String> {
    let mut out = Lookup::default();
    for id in search_ids(dev) {
        let html = get(agent, "Search.aspx", "q", &format!("\"{id}\""))?;
        let rows = parse_rows(&html);
        if rows.is_empty() && !html.contains("ctl00_catalogBody") {
            return Err("Microsoft's catalog page looks different than expected".into());
        }
        out.listed |= !rows.is_empty();
        let mut newer: Vec<Row> = rows
            .into_iter()
            .filter(|r| for_this_windows(&r.products, build))
            .filter(|r| {
                !dev.has_driver() || parse_version(&r.version) > parse_version(&dev.version)
            })
            .collect();
        // Newest version first; the sort keeps the catalog's newest-date order within a version.
        newer.sort_by_key(|r| std::cmp::Reverse(parse_version(&r.version)));
        for r in newer.into_iter().take(MAX_DETAILS) {
            if let Some(d) = confirm(agent, &r.update_id, dev)? {
                out.offer = Some(CatalogOffer {
                    update_id: r.update_id,
                    device: dev.name.clone(),
                    device_id: dev.device_id.clone(),
                    installed: if dev.has_driver() {
                        dev.version.clone()
                    } else {
                        "None".into()
                    },
                    latest: d.version,
                    title: r.title,
                    size: r.size,
                    network: dev.class.eq_ignore_ascii_case("NET"),
                });
                return Ok(out);
            }
        }
    }
    Ok(out)
}

/// Looks up all `devices`, a few at a time, calling `starting` as each one begins. The answers come
/// back in the same order.
pub fn check_all(
    devices: &[Device],
    starting: impl Fn(&Device) + Sync,
) -> Vec<Result<Lookup, String>> {
    let agent = agent();
    let build = system::windows_build();
    let next = AtomicUsize::new(0);
    let answers: Mutex<Vec<Option<Result<Lookup, String>>>> = Mutex::new(vec![None; devices.len()]);
    std::thread::scope(|s| {
        for _ in 0..PARALLEL.min(devices.len()) {
            s.spawn(|| {
                while let Some((i, dev)) = {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    devices.get(i).map(|d| (i, d))
                } {
                    starting(dev);
                    let answer = check(&agent, dev, build);
                    answers.lock().unwrap()[i] = Some(answer);
                }
            });
        }
    });
    answers
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|a| a.unwrap_or_else(|| Err("not checked".into())))
        .collect()
}

// ------------------------------------------------------------------ installing (elevated helper)

/// The driver's CAB file and its SHA-256 (base64), from the catalog's download dialog.
fn parse_download(html: &str) -> Option<(String, String)> {
    let url = between(html, ".files[0].url = '", "'")?;
    let sha256 = between(html, ".files[0].sha256 = '", "'")?;
    (!sha256.is_empty() && url.to_ascii_lowercase().ends_with(".cab"))
        .then(|| (url.to_string(), sha256.to_string()))
}

fn is_microsoft_download(url: &str) -> bool {
    url.split_once("://")
        .filter(|(scheme, _)| matches!(*scheme, "https" | "http"))
        .and_then(|(_, rest)| rest.split('/').next())
        .is_some_and(|host| {
            let host = host.to_ascii_lowercase();
            host.ends_with(".windowsupdate.com") || host.ends_with(".update.microsoft.com")
        })
}

fn base64(bytes: &[u8]) -> String {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (0..3).fold(0u32, |n, i| {
            (n << 8) | u32::from(*chunk.get(i).unwrap_or(&0))
        });
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                SET[(n >> (18 - 6 * i)) as usize & 63] as char
            } else {
                '='
            });
        }
    }
    out
}

/// Downloads to `path` and returns the SHA-256 of what was written, as base64.
fn download(
    url: &str,
    path: &Path,
    offer: &CatalogOffer,
    rep: &Reporter,
) -> Result<String, String> {
    system::log_line(&format!("Downloading {} {}", offer.device, offer.latest));
    let resp = ureq::get(url).call().map_err(|e| e.to_string())?;
    let total: f64 = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    let mut reader = resp.into_body().into_reader();
    let mut out = fs::File::create(path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let (mut done, mut last_pct) = (0f64, -1i64);
    let started = Instant::now();
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as f64;
        let pct = if total > 0.0 {
            (20.0 * done / total) as i64
        } else {
            0
        };
        if pct != last_pct {
            last_pct = pct;
            rep.downloading(
                format!("Downloading {} {}", offer.device, offer.latest),
                0.05 * pct as f32 * 0.6,
                super::secs_left(started.elapsed().as_secs_f32(), done, total),
            );
        }
    }
    Ok(base64(&hash.finalize()))
}

fn unpack(cab: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let status = Command::new(system::system32().join("expand.exe"))
        .arg(cab)
        .arg("-F:*")
        .arg(to)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!(
            "Couldn't unpack the driver (exit {}).",
            status.code().unwrap_or(-1)
        ));
    }
    Ok(())
}

/// Installs one catalog driver. Also returns whether Windows wants a restart.
///
/// The job file comes from a folder the normal user can write, so only its two IDs are used, and
/// both are looked up again: the device on this PC, the driver in Microsoft's catalog.
pub fn install(job: &CatalogOffer, rep: &Reporter) -> (ResultRow, bool) {
    let (ok, detail, restart) = match try_install(job, rep) {
        Ok(done) => done,
        Err(e) => (false, e, false),
    };
    let row = ResultRow {
        update: format!("{} {} -> {}", job.device, job.installed, job.latest),
        ok,
        detail,
        restart: false,
    };
    (row, restart)
}

fn try_install(job: &CatalogOffer, rep: &Reporter) -> Result<(bool, String, bool), String> {
    rep.info(format!("Checking {} again...", job.device), Some(0.0));
    let dev = devices::installed_drivers()?
        .into_iter()
        .chain(devices::without_driver()?)
        .find(|d| d.device_id == job.device_id)
        .ok_or("This device is no longer connected.")?;
    let agent = agent();
    let details = confirm(&agent, &job.update_id, &dev)?
        .ok_or("Microsoft's catalog no longer lists this as a newer driver for this device.")?;

    let ask = serde_json::json!([{
        "size": 0, "languages": "", "uidInfo": job.update_id, "updateID": job.update_id
    }])
    .to_string();
    let html = agent
        .post(format!("{SITE}/DownloadDialog.aspx"))
        .send_form([("updateIDs", ask.as_str())])
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let (url, sha256) =
        parse_download(&html).ok_or("Microsoft's catalog gave no download link.")?;
    if !is_microsoft_download(&url) {
        return Err(format!(
            "Refusing a download link that isn't Microsoft's: {url}"
        ));
    }

    // Admin-only folder, so nothing can swap the files between the check and the install.
    let dir = system::admin_work_dir()?.join(format!("catalog-{}", job.update_id));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let result = (|| {
        let cab = dir.join("driver.cab");
        if download(&url, &cab, job, rep)? != sha256 {
            return Err(
                "The download doesn't match Microsoft's checksum. Not installing it.".into(),
            );
        }
        let files = dir.join("files");
        unpack(&cab, &files)?;
        rep.waiting(
            format!("Installing {} {}...", dev.name, details.version),
            20.0,
        );
        // Not forced: Windows checks the signature and only switches when this driver fits better.
        let code = Command::new(system::system32().join("pnputil.exe"))
            .arg("/add-driver")
            .arg(files.join("*.inf"))
            .args(["/subdirs", "/install"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(std::process::Stdio::null())
            .status()
            .map_err(|e| e.to_string())?
            .code()
            .unwrap_or(-1);
        const RESTART_REQUIRED: i32 = 3010;
        let restart = code == RESTART_REQUIRED;
        let now = devices::current_version(&dev.device_id).unwrap_or_else(|| "none".into());
        Ok(if now == details.version {
            (
                true,
                format!("Installed; the device now uses {now}."),
                restart,
            )
        } else if restart {
            (
                true,
                "Installed; Windows switches to it after a restart.".into(),
                true,
            )
        } else {
            (
                false,
                format!("Windows kept the current driver ({now}); pnputil exit {code}."),
                false,
            )
        })
    })();
    let _ = fs::remove_dir_all(&dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "fb91283a-9f24-4f9c-98ae-b905123a372c";

    fn device(version: &str, date: u32, matching: &str, ids: &[&str]) -> Device {
        Device {
            version: version.into(),
            date,
            matching_id: matching.into(),
            hardware_ids: ids.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn reads_search_results() {
        let html = format!(
            r#"<tr id="headerRow"><td>Title</td></tr>
            <tr id="{ID}_R0" style="x"><td id="{ID}_C0_R0"></td>
            <td class="a" id="{ID}_C1_R0"><a id='{ID}_link'> Intel Net Driver
              Update (2.1.5.15) </a></td>
            <td id="{ID}_C2_R0">Windows 11 Client,  version 25H2 and later,  Upgrade &amp; Servicing Drivers</td>
            <td id="{ID}_C5_R0"> 2.1.5.15 </td>
            <td id="{ID}_C6_R0"><span id="{ID}_size">379 KB</span></td></tr>"#
        );
        assert_eq!(
            parse_rows(&html),
            vec![Row {
                update_id: ID.into(),
                title: "Intel Net Driver Update (2.1.5.15)".into(),
                products: "Windows 11 Client, version 25H2 and later, Upgrade & Servicing Drivers"
                    .into(),
                version: "2.1.5.15".into(),
                size: "379 KB".into(),
            }]
        );
        let old = html.replace(" 2.1.5.15 ", "n/a").replace(
            "Intel Net Driver\n              Update (2.1.5.15)",
            "Logitech - Image - 1.4.40.0",
        );
        assert_eq!(parse_rows(&old)[0].version, "1.4.40.0");
    }

    #[test]
    fn reads_details() {
        let html = r#"<span id="ScopedViewHandler_version">2.0.0.29</span>
            <span id="ScopedViewHandler_versionDate">7/8/2026</span>
            <span>Supported Hardware IDs</span><div>pci\ven_1022&amp;dev_14ec</div>
            <div>pci\ven_1022&amp;dev_790b</div><span>Supported Update IDs</span>"#;
        let d = parse_details(html).unwrap();
        assert_eq!((d.version.as_str(), d.date), ("2.0.0.29", 20260708));
        assert_eq!(
            d.hardware_ids,
            [r"pci\ven_1022&dev_14ec", r"pci\ven_1022&dev_790b"]
        );
        assert!(parse_details("<html>an error page</html>").is_none());
    }

    #[test]
    fn compares_versions_as_numbers() {
        assert!(parse_version("2.1.5.15") > parse_version("2.1.5.9"));
        assert!(parse_version("2.0.0.14") < parse_version("2.0.0.29"));
        assert_eq!(parse_version("n/a"), None);
    }

    #[test]
    fn only_takes_results_for_this_windows() {
        let v25 = "Windows 11 Client, version 25H2 and later, Servicing Drivers";
        assert!(for_this_windows(v25, 26300));
        assert!(!for_this_windows(v25, 26100));
        assert!(for_this_windows(
            "Windows 10, Vibranium and later, Servicing Drivers",
            26300
        ));
        assert!(!for_this_windows("Windows 8.1 Drivers", 26300));
        assert!(!for_this_windows(
            "Windows Server 2025 and later, Servicing Drivers",
            26300
        ));
        assert!(!for_this_windows(
            "Windows 11 Client, version 26H1 and later, Servicing Drivers",
            26300
        ));
    }

    #[test]
    fn never_swaps_in_a_less_specific_or_other_makers_driver() {
        let full = r"HDAUDIO\FUNC_01&VEN_10EC&DEV_1168&SUBSYS_104387C5";
        let realtek = device("6.0.1.1", 20260728, full, &[full]);
        assert!(fits(&realtek, &[full.to_lowercase()]));
        assert!(!fits(
            &realtek,
            &[r"HDAUDIO\FUNC_01&VEN_10EC&DEV_1168".into()]
        ));
        assert!(!fits(
            &realtek,
            &[r"HDAUDIO\FUNC_01&VEN_10EC&DEV_1168&SUBSYS_10280ABC".into()]
        ));
        // Matched on a general ID: the same one, or one for exactly this board, both fit.
        let board = r"PCI\VEN_1022&DEV_790B&SUBSYS_87C01043";
        let smbus = device("2.0.0.14", 20230718, r"pci\ven_1022&dev_790b", &[board]);
        assert!(fits(&smbus, &[r"PCI\VEN_1022&DEV_790B".into()]));
        assert!(fits(&smbus, &[board.into()]));
        assert!(!fits(
            &smbus,
            &[r"PCI\VEN_1022&DEV_790B&SUBSYS_00000000".into()]
        ));
    }

    #[test]
    fn skips_software_and_class_wide_ids() {
        assert!(is_specific(r"USB\VID_2357&PID_0604"));
        assert!(is_specific(r"ACPI\AMDI0010"));
        assert!(!is_specific(r"PCI\VEN_1022&CC_0601"));
        assert!(!is_specific(r"root\LGHUBVirtualBus"));
        assert!(!is_specific("sun_vboxnetadp"));
    }

    #[test]
    fn reads_download_link_and_only_accepts_microsoft() {
        let html = "downloadInformation[0].files[0].url = 'https://catalog.s.download.windowsupdate.com/c/x.cab';\n\
                    downloadInformation[0].files[0].sha256 = 'er3A688=';";
        let (url, sha) = parse_download(html).unwrap();
        assert!(is_microsoft_download(&url));
        assert_eq!(sha, "er3A688=");
        assert!(parse_download(&html.replace("er3A688=", "")).is_none());
        assert!(!is_microsoft_download(
            "https://windowsupdate.com.evil.example/x.cab"
        ));
        assert!(!is_microsoft_download(
            "https://evilwindowsupdate.com/x.cab"
        ));
        assert!(!is_microsoft_download("file://a.windowsupdate.com/x.cab"));
    }

    #[test]
    fn encodes_base64() {
        assert_eq!(base64(b"abc"), "YWJj");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"a"), "YQ==");
    }

    /// Windows' own tools make and unpack the cab: an INF and its signature catalog, as in the
    /// smallest real driver package.
    #[test]
    fn unpacks_a_cab() {
        let dir = std::env::temp_dir().join(format!("driver-buddy-cab-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("demo.inf"), "[Version]").unwrap();
        fs::write(dir.join("demo.cat"), "signature").unwrap();
        let at = dir.display();
        let recipe = format!(
            ".Set CabinetNameTemplate=demo.cab\r\n.Set DiskDirectoryTemplate=\"{at}\"\r\n\
             .Set RptFileName=nul\r\n.Set InfFileName=nul\r\n\"{at}\\demo.inf\"\r\n\"{at}\\demo.cat\"\r\n"
        );
        fs::write(dir.join("demo.ddf"), recipe).unwrap();
        let made = Command::new(system::system32().join("makecab.exe"))
            .arg("/F")
            .arg(dir.join("demo.ddf"))
            .current_dir(&dir)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(made.success());
        unpack(&dir.join("demo.cab"), &dir.join("files")).unwrap();
        let read = |name: &str| fs::read_to_string(dir.join("files").join(name)).unwrap();
        assert_eq!(
            (read("demo.inf"), read("demo.cat")),
            ("[Version]".into(), "signature".into())
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
