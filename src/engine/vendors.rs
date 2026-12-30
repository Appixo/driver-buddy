//! Drivers no official source can check automatically: says so honestly, and points to the vendor.

use chrono::Datelike;

use super::VendorHint;
use super::devices::{Board, Device};

struct Vendor {
    /// How the driver's provider name starts, in lower case.
    prefix: &'static str,
    name: &'static str,
    note: &'static str,
    url: &'static str,
}

const VENDORS: &[Vendor] = &[
    Vendor {
        prefix: "advanced micro devices",
        name: "AMD",
        note: "AMD's own installer has its newest chipset drivers.",
        url: "https://www.amd.com/en/support/download/drivers.html",
    },
    Vendor {
        prefix: "intel",
        name: "Intel",
        note: "Intel's Driver & Support Assistant checks these.",
        url: "https://www.intel.com/content/www/us/en/support/detect.html",
    },
    Vendor {
        prefix: "logitech",
        name: "Logitech",
        note: "Logitech G HUB updates these.",
        url: "https://www.logitechg.com/en-us/software/ghub",
    },
    Vendor {
        prefix: "razer",
        name: "Razer",
        note: "Razer Synapse updates these.",
        url: "https://www.razer.com/synapse-4",
    },
    Vendor {
        prefix: "samsung",
        name: "Samsung",
        note: "Samsung has its SSD drivers and firmware on its own site.",
        url: "https://semiconductor.samsung.com/consumer-storage/support/tools/",
    },
];

/// Motherboard and PC makers: how the board's maker name starts, the name to show, support page.
const BOARD_MAKERS: &[(&str, &str, &str)] = &[
    (
        "asus",
        "ASUS",
        "https://www.asus.com/support/download-center/",
    ),
    (
        "asrock",
        "ASRock",
        "https://www.asrock.com/support/index.asp",
    ),
    ("micro-star", "MSI", "https://www.msi.com/support/download"),
    ("gigabyte", "Gigabyte", "https://www.gigabyte.com/Support"),
    ("dell", "Dell", "https://www.dell.com/support/home"),
    ("hp", "HP", "https://support.hp.com/drivers"),
    ("hewlett", "HP", "https://support.hp.com/drivers"),
    ("lenovo", "Lenovo", "https://pcsupport.lenovo.com"),
];

/// One card per vendor for the `unchecked` devices, plus one for everything else.
pub fn hints(unchecked: &[&Device]) -> Vec<VendorHint> {
    let vendor_of = |d: &Device| {
        let provider = d.provider.to_lowercase();
        VENDORS.iter().find(|v| provider.starts_with(v.prefix))
    };
    let mut out: Vec<VendorHint> = VENDORS
        .iter()
        .filter_map(|v| {
            let n = unchecked
                .iter()
                .filter(|d| vendor_of(d).is_some_and(|x| x.name == v.name))
                .count();
            (n > 0).then(|| VendorHint {
                device: format!("{}: {n} driver{}", v.name, if n == 1 { "" } else { "s" }),
                vendor: v.name.into(),
                url: v.url.into(),
                note: v.note.into(),
            })
        })
        .collect();
    let mut others: Vec<&str> = unchecked
        .iter()
        .filter(|d| vendor_of(d).is_none())
        .map(|d| d.provider.as_str())
        .filter(|p| !p.is_empty())
        .collect();
    others.sort_unstable_by_key(|p| p.to_lowercase());
    others.dedup_by_key(|p| p.to_lowercase());
    if !others.is_empty() {
        out.push(VendorHint {
            device: "Other drivers".into(),
            vendor: String::new(),
            url: String::new(),
            note: format!("Only their makers update these: {}.", others.join(", ")),
        });
    }
    out
}

/// A reminder when the BIOS is over a year old. It holds security fixes too, but a failed BIOS
/// update can leave a PC unable to start, so it's never installed from here.
pub fn bios_hint(board: &Board, today: chrono::NaiveDate) -> Option<VendorHint> {
    let year_ago = (today.year() as u32 - 1) * 10000 + today.month() * 100 + today.day();
    if board.bios_date == 0 || board.bios_date > year_ago {
        return None;
    }
    let maker = board.maker.to_lowercase();
    let (_, name, url) = BOARD_MAKERS.iter().find(|(p, _, _)| maker.starts_with(p))?;
    Some(VendorHint {
        device: format!("BIOS {} from {}", board.bios, board.bios_date / 10000),
        vendor: (*name).into(),
        url: (*url).into(),
        note: format!(
            "Newer ones often fix security issues. Your board: {}.",
            board.model
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by(provider: &str) -> Device {
        Device {
            provider: provider.into(),
            ..Default::default()
        }
    }

    #[test]
    fn groups_devices_by_vendor() {
        let devs = [
            by("Logitech"),
            by("Razer Inc"),
            by("Logitech"),
            by("VB-Audio Software"),
            by("Oracle Corporation"),
        ];
        let hints = hints(&devs.iter().collect::<Vec<_>>());
        let titles: Vec<&str> = hints.iter().map(|h| h.device.as_str()).collect();
        assert_eq!(
            titles,
            ["Logitech: 2 drivers", "Razer: 1 driver", "Other drivers"]
        );
        assert_eq!(
            hints[2].note,
            "Only their makers update these: Oracle Corporation, VB-Audio Software."
        );
    }

    #[test]
    fn mentions_only_an_old_bios() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        let mut board = Board {
            maker: "ASUSTeK COMPUTER INC.".into(),
            model: "ROG STRIX B550-A GAMING".into(),
            bios: "2803".into(),
            bios_date: 20220427,
        };
        let hint = bios_hint(&board, today).unwrap();
        assert_eq!(
            (hint.device.as_str(), hint.vendor.as_str()),
            ("BIOS 2803 from 2022", "ASUS")
        );
        board.bios_date = 20260901;
        assert!(bios_hint(&board, today).is_none());
    }
}
