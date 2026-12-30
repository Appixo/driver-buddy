//! NVIDIA High Definition Audio: the sound over HDMI and DisplayPort on NVIDIA graphics cards.
//!
//! NVIDIA ships this driver inside its graphics driver package and has no lookup of its own. Its
//! installer keeps the HD Audio driver of the last install in Program Files, so that is the version
//! that belongs with the graphics driver you have. Other tools sometimes swap in a different build
//! (one with a lower version but a later date, for example); then this puts NVIDIA's version back.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    INSTALLFLAG_FORCE, UpdateDriverForPlugAndPlayDevicesW,
};
use windows::core::{BOOL, HSTRING};

use super::devices::{self, Device};
use super::{Reporter, ResultRow};

#[derive(Clone, Serialize, Deserialize)]
pub struct HdAudioUpdate {
    pub device: String,
    pub device_id: String,
    /// The device ID as NVIDIA's driver file lists it, e.g. HDAUDIO\FUNC_01&VEN_10DE&DEV_009A.
    pub hardware_id: String,
    pub installed: String,
    pub latest: String,
    /// NVIDIA's nvhda.inf from its last install.
    pub inf: PathBuf,
}

/// NVIDIA's HD Audio function, recognised by its hardware ID: an HDAUDIO device with NVIDIA's
/// vendor code 10DE. (Windows lists its manufacturer as Microsoft, the generic audio class.)
pub fn matches(dev: &Device) -> bool {
    let id = dev.hardware_id.to_ascii_uppercase();
    dev.class.eq_ignore_ascii_case("MEDIA")
        && id.starts_with("HDAUDIO\\")
        && id.contains("&VEN_10DE&")
}

/// Where NVIDIA's installer keeps the components of its last install. Only admins can change it.
fn installer_dir() -> PathBuf {
    let base = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    PathBuf::from(base)
        .join("NVIDIA Corporation")
        .join("Installer2")
}

/// The HD Audio driver from NVIDIA's most recent install: its INF and version.
fn nvidia_package_driver() -> Option<(PathBuf, String)> {
    let newest = fs::read_dir(installer_dir())
        .ok()?
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("HDAudio.Driver")
        })
        .filter_map(|e| {
            let inf = e.path().join("nvhda.inf");
            let modified = e.metadata().ok()?.modified().ok()?;
            inf.exists().then_some((modified, inf))
        })
        .max_by_key(|(modified, _)| *modified)?
        .1;
    let version = driver_version(&fs::read_to_string(&newest).ok()?)?;
    Some((newest, version))
}

/// The version from an INF's `DriverVer=MM/DD/YYYY,1.4.6.6` line.
fn driver_version(inf: &str) -> Option<String> {
    inf.lines()
        .map(str::trim)
        .find(|l| l.to_ascii_lowercase().starts_with("driverver"))?
        .split(',')
        .nth(1)
        .map(|v| v.trim().to_string())
}

/// The first three parts of a device ID (bus, function, vendor and device), the form NVIDIA's
/// driver file lists: HDAUDIO\FUNC_01&VEN_10DE&DEV_009A&SUBSYS_...&REV_... becomes
/// HDAUDIO\FUNC_01&VEN_10DE&DEV_009A.
fn short_id(hardware_id: &str) -> String {
    hardware_id.split('&').take(3).collect::<Vec<_>>().join("&")
}

/// An update when the active driver isn't the one that came with the NVIDIA graphics driver.
/// None when it matches, or when NVIDIA's installer left nothing to compare with.
pub fn check(dev: &Device) -> Result<Option<HdAudioUpdate>, String> {
    let Some((inf, latest)) = nvidia_package_driver() else {
        return Ok(None);
    };
    if dev.version == latest {
        return Ok(None);
    }
    let hardware_id = short_id(&dev.hardware_id);
    let listed = fs::read_to_string(&inf)
        .map(|t| t.to_lowercase().contains(&hardware_id.to_lowercase()))
        .unwrap_or(false);
    if !listed {
        return Err(format!(
            "NVIDIA's HD Audio driver doesn't list this device ({hardware_id})."
        ));
    }
    Ok(Some(HdAudioUpdate {
        device: dev.name.clone(),
        device_id: dev.device_id.clone(),
        hardware_id,
        installed: dev.version.clone(),
        latest,
        inf,
    }))
}

/// The job comes from a folder the normal user can write: only accept NVIDIA's own nvhda.inf
/// from its installer folder, never an INF from anywhere else.
fn is_nvidia_installer_inf(inf: &Path) -> bool {
    let (Ok(inf), Ok(dir)) = (inf.canonicalize(), installer_dir().canonicalize()) else {
        return false;
    };
    inf.starts_with(&dir)
        && inf
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("nvhda.inf"))
}

/// Puts NVIDIA's HD Audio driver back on the device. Forced, because Windows would otherwise keep
/// a build with a later date even when it has a lower version.
pub fn install(u: &HdAudioUpdate, rep: &Reporter) -> ResultRow {
    let label = format!("{} {} -> {}", u.device, u.installed, u.latest);
    let row = |ok: bool, detail: String| ResultRow {
        update: label.clone(),
        ok,
        detail,
        restart: false,
    };
    if !is_nvidia_installer_inf(&u.inf) {
        return row(
            false,
            format!(
                "Refusing a driver file outside NVIDIA's installer folder: {}",
                u.inf.display()
            ),
        );
    }
    rep.info(
        format!("Putting back NVIDIA's HD Audio driver {}...", u.latest),
        Some(0.3),
    );
    let mut reboot = BOOL(0);
    let result = unsafe {
        UpdateDriverForPlugAndPlayDevicesW(
            None,
            &HSTRING::from(u.hardware_id.as_str()),
            &HSTRING::from(u.inf.as_os_str()),
            INSTALLFLAG_FORCE,
            Some(&mut reboot),
        )
    };
    if let Err(e) = result {
        return row(false, format!("Windows didn't install it: {}", e.message()));
    }
    let now = devices::current_version(&u.device_id).unwrap_or_else(|| "?".into());
    if now == u.latest {
        let restart = if reboot.as_bool() {
            " Windows wants a restart to finish."
        } else {
            ""
        };
        row(
            true,
            format!("Installed; the device now uses {now}.{restart}"),
        )
    } else {
        row(
            false,
            format!("Windows installed it, but the device still reports {now}."),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_driver_version_from_inf() {
        let inf = "[Version]\nSignature=\"$WINDOWS NT$\"\nDriverVer=08/25/2026,1.4.6.6\nCatalogFile=nvhda.cat\n";
        assert_eq!(driver_version(inf).as_deref(), Some("1.4.6.6"));
        assert_eq!(
            driver_version("DriverVer = 09/02/2026, 1.4.6.3").as_deref(),
            Some("1.4.6.3")
        );
        assert_eq!(driver_version("[Version]\n"), None);
    }

    #[test]
    fn recognises_nvidia_hd_audio_by_hardware_id() {
        let dev = |name: &str, class: &str, id: &str| Device {
            name: name.into(),
            class: class.into(),
            manufacturer: "Microsoft".into(),
            version: "1.0".into(),
            hardware_id: id.into(),
            ..Default::default()
        };
        assert!(matches(&dev(
            "NVIDIA High Definition Audio",
            "MEDIA",
            r"HDAUDIO\FUNC_01&VEN_10DE&DEV_009A&SUBSYS_14623897&REV_1001"
        )));
        assert!(!matches(&dev(
            "Realtek High Definition Audio",
            "MEDIA",
            r"HDAUDIO\FUNC_01&VEN_10EC&DEV_1168&SUBSYS_104387C5&REV_1001"
        )));
        assert!(!matches(&dev(
            "High Definition Audio Controller",
            "SYSTEM",
            r"PCI\VEN_10DE&DEV_1AEF&SUBSYS_38971462&REV_A1"
        )));
    }

    #[test]
    fn shortens_device_id_to_the_inf_form() {
        assert_eq!(
            short_id(r"HDAUDIO\FUNC_01&VEN_10DE&DEV_009A&SUBSYS_14623897&REV_1001"),
            r"HDAUDIO\FUNC_01&VEN_10DE&DEV_009A"
        );
    }
}
