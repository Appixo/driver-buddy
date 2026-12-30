# Driver Buddy

A small, friendly Windows app that finds outdated drivers and updates them for you, from official sources only.

<p align="center">
  <img src="docs/screenshots/updates.png" alt="Driver Buddy after a scan, showing three driver updates" width="560">
</p>

- **One click:** press **Start scan**, then **Update all**.
- **Safe:** makes a System Restore point before changing anything, and only installs drivers from Microsoft and NVIDIA. NVIDIA installers must be signed by NVIDIA, or they don't run.
- **No admin prompt until it matters:** scanning runs as you. Windows only asks for admin rights when you press Update all.
- **Keeps itself up to date:** when a new version is out, Driver Buddy tells you and updates itself in one click.
- **Free and open source**, no ads, no tracking.

## Download

1. Go to [Releases](https://github.com/Appixo/driver-buddy/releases/latest) and download **DriverBuddy.exe**.
2. Run it. Windows will probably show **"Windows protected your PC"**, because Driver Buddy isn't code-signed (signing certificates cost money). Click **More info**, then **Run anyway**.
3. Driver Buddy offers to install itself. Say yes and it adds itself to your Start menu and Windows' Installed apps. No admin rights needed.

Want to check the download? Each release has a `DriverBuddy.exe.sha256` file. Compare it with:

```powershell
Get-FileHash .\DriverBuddy.exe -Algorithm SHA256
```

Requires Windows 11, 64-bit. Windows 10 should work but hasn't been tested.

## A quick tour

<p align="center">
  <img src="docs/screenshots/overview.png" alt="Driver Buddy's window with numbered labels" width="560">
</p>

1. **Version:** the version you're running.
2. **Update available:** shows up when a new version of Driver Buddy is out. Click it to update in one go.
3. **Menu (⋯):** Check for updates, Open log folder, About Driver Buddy, and Uninstall.
4. **Driver Buddy itself:** tells you what's going on and what to do next.
5. **Progress:** one bar for the whole scan or install, with what's being checked right now and how long it takes under it.
6. **Updates found:** where each driver comes from and how big the download is. Untick anything you want to skip.
7. **Show details:** the full log of what happened, with a link to the log folder.
8. **The main button:** always the next step. **Start scan**, then **Update all**, then **Restart now** if Windows needs it.

<table>
  <tr>
    <td align="center" width="50%"><img src="docs/screenshots/welcome.png" alt="Welcome screen"><br><b>First start:</b> install in one click, no admin rights needed</td>
    <td align="center" width="50%"><img src="docs/screenshots/installing.png" alt="Installing drivers"><br><b>Updating:</b> restore point first, then each driver</td>
  </tr>
  <tr>
    <td align="center"><img src="docs/screenshots/done.png" alt="All done"><br><b>Done:</b> restart now, or later when it suits you</td>
    <td align="center"><img src="docs/screenshots/update-popup.png" alt="New version popup"><br><b>New version:</b> update now, or later from the title bar</td>
  </tr>
</table>

## What it checks

| Source | What it covers |
| --- | --- |
| **Microsoft Update** (or Windows Update when Microsoft Update isn't turned on) | Drivers that Intel, AMD, Realtek, Qualcomm, chipset, Wi-Fi, Bluetooth, audio, USB and many other vendors publish through Microsoft |
| **NVIDIA** | The latest GeForce Game Ready driver for your NVIDIA graphics card, straight from NVIDIA, usually days before it reaches Windows Update |
| **Microsoft Update Catalog** | Newer drivers for your exact hardware that vendors published through Microsoft, but that Windows Update doesn't offer your PC by itself. Untick any you'd rather leave alone |

No tool can check every driver from an official source. For the rest, Driver Buddy tells you instead of calling them up to date:

- Drivers only their maker updates (Logitech, Razer, Samsung and others) are listed with a link to that maker.
- Devices without any driver are named, with a driver from the catalog if Microsoft has one.
- A BIOS older than a year gets a reminder with a link. Driver Buddy never installs a BIOS.
- AMD and Intel don't always put their newest graphics drivers on Windows Update right away, so those get a link too.

## What happens when you press Update all

1. Windows asks for admin rights.
2. Driver Buddy makes a System Restore point. If that isn't possible (for example, System Protection is off), it stops without changing anything.
3. NVIDIA: downloads the driver, checks it's signed by NVIDIA, installs it silently, and checks your graphics card reports the new version. If a normal install doesn't take, it retries once as a clean install, which resets NVIDIA Control Panel settings.
4. Microsoft Update drivers are downloaded and installed through Windows' own update service.
5. Catalog drivers you ticked: looks each one up again, checks the download against Microsoft's SHA-256 checksum, and lets Windows install it. Windows checks the signature and keeps the current driver if that one fits better. Network drivers go last, because installing one can briefly cut the internet.
6. If Windows needs a restart, you choose **Restart now** or **Later**.

Something went wrong? Open **⋯ > Open log folder**, or **Show details** in the window.

## Privacy

Driver Buddy collects nothing and sends nothing about you. It only connects to:

- Microsoft Update / Windows Update, to find and download drivers
- catalog.update.microsoft.com, to look up newer drivers. It gets the hardware IDs of your devices (their make and model, not a serial number)
- nvidia.com, to look up and download NVIDIA drivers
- api.github.com, to check for a new version of Driver Buddy

Logs stay on your PC, in `%LOCALAPPDATA%\Driver Buddy\logs`.

## Uninstall

Settings > Apps > Installed apps > **Driver Buddy** > Uninstall, or **⋯ > Uninstall Driver Buddy** in the app. Your drivers stay as they are.

## For developers

Built with Rust and [egui](https://github.com/emilk/egui).

```powershell
cargo test --lib
cargo build --release      # target\release\DriverBuddy.exe
```

The README pictures come from `examples/screenshots.rs`, which opens the real window with example data and saves a PNG:

```powershell
cargo run --example screenshots -- updates docs\screenshots\updates.png
cargo run --example screenshots -- updates docs\screenshots\overview.png --annotate
```

Scenes: `welcome`, `updates`, `installing`, `done`, `update-popup`, `vendors`.

`cargo run --example scan` runs a real scan without the window and prints the result. It changes nothing.

| File | What |
| --- | --- |
| `src/main.rs` | Starts the window, or the elevated install helper (`--install <job>`), or the uninstaller (`--uninstall`) |
| `src/app.rs` | The window: title bar, menu, mascot, progress, update list, dialogs |
| `src/updater.rs` | Self-update from GitHub releases, with SHA-256 check |
| `src/settings.rs` | Remembered choices (dismissed update, install prompt) |
| `src/mascot.rs` | The pixel mascot and its moods |
| `src/gem.rs` | The app icon |
| `src/engine/mod.rs` | Scan, hand-off to the elevated helper, install flow |
| `src/engine/devices.rs` | Installed drivers (WMI, with the live version from the registry) |
| `src/engine/nvidia.rs` | NVIDIA lookup, download, signature check, silent install |
| `src/engine/hdaudio.rs` | NVIDIA HD Audio (sound over HDMI and DisplayPort) |
| `src/engine/winupdate.rs` | Microsoft Update / Windows Update search and install |
| `src/engine/catalog.rs` | Microsoft Update Catalog lookup, matching and install |
| `src/engine/vendors.rs` | Cards for drivers only their maker can update, and an old BIOS |
| `src/engine/install.rs` | Per-user install, Start menu, Installed apps entry, uninstall |
| `src/engine/system.rs` | Elevation, restore point, signatures, logs |

How installing works: the window writes the chosen updates to a job file and starts `DriverBuddy.exe --install <job>` with admin rights. That helper streams its progress back as JSON lines, which the window shows live. NVIDIA packages are downloaded to `%ProgramData%\Driver Buddy`, which only administrators can change.

### Releasing a new version

1. Bump `version` in `Cargo.toml` and commit.
2. Tag and push: `git tag v1.1.0` then `git push origin v1.1.0`.
3. The Release workflow builds `DriverBuddy.exe`, writes its checksum and publishes the release. Running copies of Driver Buddy pick it up within 6 hours, or straight away on their next start.

## License

[MIT](LICENSE)
