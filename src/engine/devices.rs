//! Lists devices and their installed drivers through WMI and the registry.

use serde::Deserialize;
use serde::de::DeserializeOwned;
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;
use wmi::WMIConnection;

#[derive(Clone, Debug, Default)]
pub struct Device {
    pub name: String,
    pub class: String,
    pub manufacturer: String,
    /// Who made the driver, e.g. "Intel", or "Microsoft" for the ones that come with Windows.
    pub provider: String,
    /// Empty when the device has no driver.
    pub version: String,
    /// The driver's date as a number, e.g. 20260324; 0 when unknown.
    pub date: u32,
    pub hardware_id: String,
    /// All hardware IDs, from most to least specific.
    pub hardware_ids: Vec<String>,
    /// The ID Windows matched the current driver on.
    pub matching_id: String,
    pub device_id: String,
}

impl Device {
    pub fn has_driver(&self) -> bool {
        !self.version.is_empty()
    }
}

#[allow(non_camel_case_types, non_snake_case)]
#[derive(Deserialize)]
struct Win32_PnPSignedDriver {
    DeviceName: Option<String>,
    DeviceClass: Option<String>,
    Manufacturer: Option<String>,
    DriverProviderName: Option<String>,
    DriverVersion: Option<String>,
    DriverDate: Option<String>,
    HardWareID: Option<String>,
    DeviceID: Option<String>,
}

pub fn installed_drivers() -> Result<Vec<Device>, String> {
    let wmi = WMIConnection::new().map_err(|e| e.to_string())?;
    let rows: Vec<Win32_PnPSignedDriver> = wmi.query().map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let device_id = r.DeviceID.unwrap_or_default();
            let live = registry(&device_id);
            Some(Device {
                name: r.DeviceName?,
                version: live.version.or(r.DriverVersion)?,
                class: r.DeviceClass.unwrap_or_default(),
                manufacturer: r.Manufacturer.unwrap_or_default(),
                provider: live.provider.or(r.DriverProviderName).unwrap_or_default(),
                date: live
                    .date
                    .unwrap_or_else(|| wmi_date(r.DriverDate.as_deref())),
                hardware_id: r.HardWareID.unwrap_or_default(),
                hardware_ids: live.hardware_ids,
                matching_id: live.matching_id,
                device_id,
            })
        })
        .collect())
}

/// WMI's 20260324000000.000000+000 as 20260324.
fn wmi_date(s: Option<&str>) -> u32 {
    s.and_then(|s| s.get(..8))
        .and_then(|d| d.parse().ok())
        .unwrap_or(0)
}

/// The registry's 7-8-2026 (month first) as 20260708.
fn registry_date(s: &str) -> Option<u32> {
    let mut p = s.split('-').map(|x| x.parse::<u32>().ok());
    let (m, d, y) = (p.next()??, p.next()??, p.next()??);
    Some(y * 10000 + m * 100 + d)
}

/// What the registry says about a device and the driver it uses right now. WMI can keep giving the
/// old driver's version for a while after an update, so what's here goes first.
#[derive(Default)]
struct Live {
    version: Option<String>,
    date: Option<u32>,
    provider: Option<String>,
    hardware_ids: Vec<String>,
    matching_id: String,
}

fn registry(device_id: &str) -> Live {
    let set = r"SYSTEM\CurrentControlSet";
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let Ok(dev) = hklm.open_subkey(format!(r"{set}\Enum\{device_id}")) else {
        return Live::default();
    };
    let driver = dev
        .get_value::<String, _>("Driver")
        .and_then(|d| hklm.open_subkey(format!(r"{set}\Control\Class\{d}")))
        .ok();
    let value = |name: &str| driver.as_ref()?.get_value::<String, _>(name).ok();
    Live {
        version: value("DriverVersion"),
        date: value("DriverDate").and_then(|d| registry_date(&d)),
        provider: value("ProviderName"),
        hardware_ids: dev.get_value("HardwareID").unwrap_or_default(),
        matching_id: value("MatchingDeviceId").unwrap_or_default(),
    }
}

#[allow(non_snake_case)]
#[derive(Deserialize)]
struct PnpEntity {
    Name: Option<String>,
    Manufacturer: Option<String>,
    DeviceID: Option<String>,
}

/// Devices Windows has no driver for at all (Device Manager's yellow marks, problem code 28).
/// They're missing from the list of installed drivers.
pub fn without_driver() -> Result<Vec<Device>, String> {
    let rows: Vec<PnpEntity> = query(
        "SELECT Name, Manufacturer, DeviceID FROM Win32_PnPEntity WHERE ConfigManagerErrorCode = 28",
    )?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let device_id = r.DeviceID?;
            let hardware_ids = registry(&device_id).hardware_ids;
            Some(Device {
                name: r.Name.unwrap_or_else(|| "Unknown device".into()),
                manufacturer: r.Manufacturer.unwrap_or_default(),
                hardware_id: hardware_ids.first().cloned().unwrap_or_default(),
                hardware_ids,
                device_id,
                ..Default::default()
            })
        })
        .collect())
}

fn query<T: DeserializeOwned>(wql: &str) -> Result<Vec<T>, String> {
    WMIConnection::new()
        .and_then(|wmi| wmi.raw_query(wql))
        .map_err(|e| e.to_string())
}

/// The motherboard (or laptop) and its BIOS.
pub struct Board {
    pub maker: String,
    pub model: String,
    pub bios: String,
    /// e.g. 20220427; 0 when unknown.
    pub bios_date: u32,
}

#[allow(non_snake_case)]
#[derive(Deserialize)]
struct BaseBoard {
    Manufacturer: Option<String>,
    Product: Option<String>,
}

#[allow(non_snake_case)]
#[derive(Deserialize)]
struct Bios {
    SMBIOSBIOSVersion: Option<String>,
    ReleaseDate: Option<String>,
}

pub fn board() -> Option<Board> {
    let board: BaseBoard = query("SELECT Manufacturer, Product FROM Win32_BaseBoard")
        .ok()?
        .into_iter()
        .next()?;
    let bios: Bios = query("SELECT SMBIOSBIOSVersion, ReleaseDate FROM Win32_BIOS")
        .ok()?
        .into_iter()
        .next()?;
    Some(Board {
        maker: board.Manufacturer?,
        model: board.Product.unwrap_or_default(),
        bios: bios.SMBIOSBIOSVersion.unwrap_or_default(),
        bios_date: wmi_date(bios.ReleaseDate.as_deref()),
    })
}

/// The version of the driver a device uses right now.
pub fn current_version(device_id: &str) -> Option<String> {
    registry(device_id).version
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_kinds_of_dates() {
        assert_eq!(registry_date("7-8-2026"), Some(20260708));
        assert_eq!(registry_date("soon"), None);
        assert_eq!(wmi_date(Some("20260324000000.000000+000")), 20260324);
    }
}
