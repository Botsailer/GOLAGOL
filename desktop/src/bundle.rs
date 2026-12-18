//! Unpacks the Android app and viewer assets. GitHub releases fetch upstream tools on first launch.

use std::path::{Path, PathBuf};

const APK: &[u8] = include_bytes!("../res/golagol.apk");

static FILES: &[(&str, &[u8])] = &[
    ("golagol.apk", APK),
    ("vdd/vdd_settings.xml", include_bytes!("../../pc/vdd/vdd_settings.xml")),
    ("vdd/install_vdd.ps1", include_bytes!("../../pc/vdd/install_vdd.ps1")),
    #[cfg(not(feature = "bundled-tools"))]
    ("setup_runtime.ps1", include_bytes!("../setup_runtime.ps1")),
];

#[cfg(feature = "bundled-tools")]
static TOOLS: &[(&str, &[u8])] = &[
    ("adb.exe", include_bytes!("../res/adb.exe")),
    ("AdbWinApi.dll", include_bytes!("../res/AdbWinApi.dll")),
    ("AdbWinUsbApi.dll", include_bytes!("../res/AdbWinUsbApi.dll")),
    ("ffmpeg.exe", include_bytes!("../res/ffmpeg.exe")),
    ("vdd/MttVDD.dll", include_bytes!("../res/vdd/MttVDD.dll")),
    ("vdd/MttVDD.inf", include_bytes!("../res/vdd/MttVDD.inf")),
    ("vdd/mttvdd.cat", include_bytes!("../res/vdd/mttvdd.cat")),
];

pub struct Bundle {
    pub dir: PathBuf,
    pub apk_hash: String,
}

impl Bundle {
    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

fn fnv(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn unpack() -> std::io::Result<Bundle> {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let version = if cfg!(feature = "bundled-tools") {
        env!("CARGO_PKG_VERSION")
    } else {
        concat!("release-", env!("CARGO_PKG_VERSION"))
    };
    let dir = base.join("GOLAGOL").join(version);
    unpack_files(&dir, FILES)?;
    #[cfg(feature = "bundled-tools")]
    unpack_files(&dir, TOOLS)?;
    #[cfg(not(feature = "bundled-tools"))]
    provision_tools(&dir)?;
    Ok(Bundle { dir, apk_hash: format!("{:016x}", fnv(APK)) })
}

fn unpack_files(dir: &Path, files: &[(&str, &[u8])]) -> std::io::Result<()> {
    for (name, data) in files {
        let p = dir.join(name);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let same = if data.len() < 1024 * 1024 {
            std::fs::read(&p).is_ok_and(|current| current == *data)
        } else {
            std::fs::metadata(&p).is_ok_and(|m| m.len() == data.len() as u64)
        };
        if !same {
            write_atomic(&p, data)?;
        }
    }
    Ok(())
}

#[cfg(not(feature = "bundled-tools"))]
fn provision_tools(dir: &Path) -> std::io::Result<()> {
    let required = [
        "adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll", "ffmpeg.exe",
        "vdd/MttVDD.dll", "vdd/MttVDD.inf", "vdd/mttvdd.cat",
    ];
    if required.iter().all(|name| dir.join(name).is_file()) {
        return Ok(());
    }
    let windows = std::env::var_os("SystemRoot")
        .ok_or_else(|| std::io::Error::other("Windows SystemRoot is unavailable"))?;
    let powershell = PathBuf::from(windows)
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let status = std::process::Command::new(powershell)
        .args(["-NoLogo", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(dir.join("setup_runtime.ps1"))
        .arg("-Destination")
        .arg(dir)
        .status()?;
    if !status.success() || !required.iter().all(|name| dir.join(name).is_file()) {
        return Err(std::io::Error::other(format!("Could not download the required tools ({status})")));
    }
    Ok(())
}

fn write_atomic(p: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = p.with_extension("part");
    std::fs::write(&tmp, data)?;
    let result = std::fs::rename(&tmp, p);
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}
