//! Lists devices and their installed drivers through WMI.

use serde::Deserialize;
use wmi::WMIConnection;

#[derive(Clone, Debug)]
pub struct Device {
    pub name: String,
    pub class: String,
    pub manufacturer: String,
    pub version: String,
    pub hardware_id: String,
    pub device_id: String,
}

#[allow(non_camel_case_types, non_snake_case)]
#[derive(Deserialize)]
struct Win32_PnPSignedDriver {
    DeviceName: Option<String>,
    DeviceClass: Option<String>,
    Manufacturer: Option<String>,
    DriverVersion: Option<String>,
    HardWareID: Option<String>,
    DeviceID: Option<String>,
}

pub fn installed_drivers() -> Result<Vec<Device>, String> {
    let wmi = WMIConnection::new().map_err(|e| e.to_string())?;
    let rows: Vec<Win32_PnPSignedDriver> = wmi.query().map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            Some(Device {
                name: r.DeviceName?,
                version: r.DriverVersion?,
                class: r.DeviceClass.unwrap_or_default(),
                manufacturer: r.Manufacturer.unwrap_or_default(),
                hardware_id: r.HardWareID.unwrap_or_default(),
                device_id: r.DeviceID.unwrap_or_default(),
            })
        })
        .collect())
}

/// The driver version a device reports right now.
pub fn current_version(device_id: &str) -> Option<String> {
    installed_drivers()
        .ok()?
        .into_iter()
        .find(|d| d.device_id == device_id)
        .map(|d| d.version)
}
