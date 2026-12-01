//! Windows Update driver offers, through the Windows Update Agent COM API.

use windows::Win32::Foundation::{VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::UpdateAgent::{
    ISearchResult, IUpdate, IUpdateCollection, IUpdateSession, IWindowsDriverUpdate,
    UpdateCollection, UpdateSession, ssOthers, ssWindowsUpdate,
};
use windows::core::{BSTR, Interface};

use super::devices::Device;
use super::{Reporter, ResultRow};

/// A Windows Update driver offer as plain data, so a scan can find it on its own thread.
#[derive(Clone, Debug)]
pub struct WuOffer {
    /// Stable Windows Update ID, used to find the same offer again in the elevated helper.
    pub update_id: String,
    pub title: String,
    pub size: String,
    pub vendor: String,
    pub class: String,
    /// The device it's for, and its current driver version; filled in by `match_device`.
    pub device: String,
    pub installed: String,
    hwid: String,
    model: String,
}

impl WuOffer {
    /// Finds the device this driver is for, by hardware ID, to show its name and current version.
    pub fn match_device(&mut self, devices: &[Device]) {
        let dev = devices.iter().find(|d| {
            !self.hwid.is_empty() && d.hardware_id.to_lowercase().starts_with(&self.hwid)
        });
        self.device = dev
            .map(|d| d.name.clone())
            .unwrap_or_else(|| self.model.clone());
        self.installed = dev.map(|d| d.version.clone()).unwrap_or_else(|| "?".into());
    }
}

/// An offer plus the COM object needed to install it (only in the elevated helper).
pub struct WuUpdate {
    pub offer: WuOffer,
    update: IUpdate,
}
fn session() -> windows::core::Result<IUpdateSession> {
    unsafe {
        let s: IUpdateSession = CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER)?;
        s.SetClientApplicationID(&BSTR::from("Driver Buddy"))?;
        Ok(s)
    }
}

/// The driver offers as plain data. Needs nothing else, so a scan runs it on its own thread
/// while it lists devices and asks NVIDIA. Asks Microsoft online (about 10 seconds).
pub fn search_offers() -> Result<Vec<WuOffer>, String> {
    unsafe { search_inner(true) }
        .map(|v| v.into_iter().map(|u| u.offer).collect())
        .map_err(|e| e.message().to_string())
}

/// What Windows found in its own most recent update check, without going online: about a second.
/// A head start for the list; the online search confirms it.
pub fn cached_offers() -> Result<Vec<WuOffer>, String> {
    unsafe { search_inner(false) }
        .map(|v| v.into_iter().map(|u| u.offer).collect())
        .map_err(|e| e.message().to_string())
}

/// The offers with what's needed to install them, matched to `devices` (for the install helper).
pub fn search(devices: &[Device]) -> Result<Vec<WuUpdate>, String> {
    let mut found = unsafe { search_inner(true) }.map_err(|e| e.message().to_string())?;
    for u in &mut found {
        u.offer.match_device(devices);
    }
    Ok(found)
}

/// Microsoft Update: Windows Update plus drivers and products Microsoft distributes beyond it.
const MICROSOFT_UPDATE: &str = "7971f918-a847-4430-9279-4a52d1efe18d";
const DRIVER_QUERY: &str = "IsInstalled=0 and Type='Driver' and IsHidden=0";

/// Searches Microsoft Update when the PC has it turned on, otherwise plain Windows Update.
/// `online` false uses only what Windows found in its last own check.
unsafe fn run_search(online: bool) -> windows::core::Result<ISearchResult> {
    let online_flag = if online { VARIANT_TRUE } else { VARIANT_FALSE };
    unsafe {
        let searcher = session()?.CreateUpdateSearcher()?;
        searcher.SetOnline(online_flag)?;
        searcher.SetServerSelection(ssOthers)?;
        searcher.SetServiceID(&BSTR::from(MICROSOFT_UPDATE))?;
        if let Ok(result) = searcher.Search(&BSTR::from(DRIVER_QUERY)) {
            return Ok(result);
        }
        let searcher = session()?.CreateUpdateSearcher()?;
        searcher.SetOnline(online_flag)?;
        searcher.SetServerSelection(ssWindowsUpdate)?;
        searcher.Search(&BSTR::from(DRIVER_QUERY))
    }
}

unsafe fn search_inner(online: bool) -> windows::core::Result<Vec<WuUpdate>> {
    unsafe {
        let result = run_search(online)?;
        let updates = result.Updates()?;
        let mut out = Vec::new();
        for i in 0..updates.Count()? {
            let update = updates.get_Item(i)?;
            let driver: IWindowsDriverUpdate = update.cast()?;
            let size = update.MaxDownloadSize()?.Anonymous2.Lo64 as f64 / 1048576.0;
            out.push(WuUpdate {
                offer: WuOffer {
                    update_id: update.Identity()?.UpdateID()?.to_string(),
                    title: update.Title()?.to_string(),
                    size: format!("{size:.1} MB"),
                    vendor: driver.DriverManufacturer()?.to_string(),
                    class: driver.DriverClass()?.to_string(),
                    device: String::new(),
                    installed: String::new(),
                    hwid: driver.DriverHardwareID()?.to_string().to_lowercase(),
                    model: driver
                        .DriverModel()
                        .map(|m| m.to_string())
                        .unwrap_or_default(),
                },
                update,
            });
        }
        Ok(out)
    }
}
/// Downloads and installs the given updates. Returns one result per update and whether a restart is needed.
pub fn install(items: &[WuUpdate], rep: &Reporter) -> Result<(Vec<ResultRow>, bool), String> {
    unsafe { install_inner(items, rep) }.map_err(|e| e.message().to_string())
}

unsafe fn install_inner(
    items: &[WuUpdate],
    rep: &Reporter,
) -> windows::core::Result<(Vec<ResultRow>, bool)> {
    unsafe {
        let mut results = Vec::new();
        let coll: IUpdateCollection =
            CoCreateInstance(&UpdateCollection, None, CLSCTX_INPROC_SERVER)?;
        let mut queued = Vec::new();
        for item in items {
            if item.update.EulaAccepted()?.0 == 0 {
                results.push(ResultRow { restart: false,
                    update: item.offer.title.clone(),
                    ok: false,
                    detail: "Needs a license agreement accepted; install it from Windows Update yourself.".into(),
                });
                continue;
            }
            coll.Add(&item.update)?;
            queued.push(item.offer.title.clone());
        }
        if queued.is_empty() {
            return Ok((results, false));
        }

        let session = session()?;
        rep.info(
            format!(
                "Downloading {} driver(s) from Windows Update...",
                queued.len()
            ),
            Some(0.05),
        );
        let downloader = session.CreateUpdateDownloader()?;
        downloader.SetUpdates(&coll)?;
        downloader.Download()?;

        rep.info("Installing Windows Update driver(s)...", Some(0.5));
        let installer = session.CreateUpdateInstaller()?;
        installer.SetUpdates(&coll)?;
        let res = installer.Install()?;

        let mut reboot = false;
        for (i, title) in queued.into_iter().enumerate() {
            let r = res.GetUpdateResult(i as i32)?;
            // ResultCode: 2 = succeeded, 3 = succeeded with errors, 4 = failed, 5 = aborted
            let code = r.ResultCode()?.0;
            let ok = code == 2 || code == 3;
            reboot |= r.RebootRequired()?.0 != 0;
            results.push(ResultRow {
                restart: false,
                update: title,
                ok,
                detail: if ok {
                    "Installed".into()
                } else {
                    format!(
                        "Failed, result {code}, HResult 0x{:08X}",
                        r.HResult()? as u32
                    )
                },
            });
        }
        Ok((results, reboot))
    }
}
