//! Phone over USB: watches for the device, keeps the `adb reverse` tunnel up, installs/updates the
//! bundled app automatically (with all permissions) and opens it.

use crate::config;
use crate::core::{Core, NO_WINDOW, PORT};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const PACKAGE: &str = "com.example.golagol";

#[derive(Clone, Default, PartialEq)]
pub struct DeviceState {
    /// "none", "unauthorized", "offline", "ok"
    pub usb: String,
    pub serial: String,
    pub model: String,
    /// "", "checking", "installing", "installed", "failed"
    pub app: String,
}

pub struct Adb {
    pub exe: PathBuf,
    apk: PathBuf,
    apk_hash: String,
    pub state: Mutex<DeviceState>,
    pub force_install: AtomicBool,
    pub launch: AtomicBool,
}

impl Adb {
    pub fn new(exe: PathBuf, apk: PathBuf, apk_hash: String) -> Arc<Self> {
        Arc::new(Adb { exe, apk, apk_hash, state: Mutex::new(DeviceState { usb: "none".into(), ..Default::default() }),
                       force_install: AtomicBool::new(false), launch: AtomicBool::new(false) })
    }

    fn run(&self, args: &[&str], timeout_note: &str) -> Option<String> {
        let out = Command::new(&self.exe).args(args).stdin(Stdio::null()).creation_flags(NO_WINDOW).output();
        match out {
            Ok(o) => Some(format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))),
            Err(e) => {
                if !timeout_note.is_empty() {
                    eprintln!("{timeout_note}: {e}");
                }
                None
            }
        }
    }

    pub fn state(&self) -> DeviceState {
        self.state.lock().unwrap().clone()
    }

    fn set(&self, f: impl FnOnce(&mut DeviceState)) {
        f(&mut self.state.lock().unwrap());
    }

    pub fn watch(self: Arc<Self>, core: Arc<Core>) {
        let mut last_usb = String::new();
        let mut handled_serial = String::new();
        loop {
            let out = self.run(&["devices"], "adb devices").unwrap_or_default();
            let devs: Vec<(String, String)> = out.lines().skip(1)
                .filter_map(|l| {
                    let mut it = l.split_whitespace();
                    Some((it.next()?.to_string(), it.next()?.to_string()))
                }).collect();
            let (usb, serial) = if let Some(d) = devs.iter().find(|d| d.1 == "device") {
                ("ok", d.0.clone())
            } else if let Some(d) = devs.iter().find(|d| d.1 == "unauthorized") {
                ("unauthorized", d.0.clone())
            } else if let Some(d) = devs.first() {
                ("offline", d.0.clone())
            } else {
                ("none", String::new())
            };
            if usb != last_usb {
                core.log(match usb {
                    "ok" => "Phone found over USB".to_string(),
                    "unauthorized" => "Phone found: tap 'Allow' on the USB debugging prompt on the phone".to_string(),
                    "offline" => "Phone is offline - unplug and plug it back in".to_string(),
                    _ => "No phone: plug it in with USB debugging turned on".to_string(),
                });
                last_usb = usb.to_string();
            }
            self.set(|s| {
                s.usb = usb.into();
                if s.serial != serial {
                    s.app.clear();
                    s.model.clear();
                }
                s.serial = serial.clone();
            });
            if usb == "ok" {
                let sp = ["-s", serial.as_str()];
                let fwd = format!("tcp:{PORT}");
                if !core.connected() {
                    self.run(&[sp[0], sp[1], "reverse", "--no-rebind", &fwd, &fwd], "");
                }
                if self.state().model.is_empty() {
                    let m = self.run(&[sp[0], sp[1], "shell", "getprop", "ro.product.model"], "").unwrap_or_default();
                    self.set(|s| s.model = m.trim().to_string());
                }
                let first_time = handled_serial != serial;
                if first_time || self.force_install.swap(false, Ordering::SeqCst) {
                    self.ensure_app(&core, &serial, !first_time);
                    handled_serial = serial.clone();
                    self.launch.store(true, Ordering::SeqCst);
                }
                if self.launch.swap(false, Ordering::SeqCst) && !core.connected() && self.state().app == "installed" {
                    let act = format!("{PACKAGE}/.MainActivity");
                    self.run(&[sp[0], sp[1], "shell", "am", "start", "-n", &act], "");
                    core.log("Opened GOLAGOL on the phone");
                }
            } else {
                handled_serial.clear();
            }
            std::thread::sleep(Duration::from_millis(2000));
        }
    }

    /// Installs the bundled APK if missing, changed since we last installed it, or `force`.
    fn ensure_app(&self, core: &Core, serial: &str, force: bool) {
        self.set(|s| s.app = "checking".into());
        let listed = self.run(&["-s", serial, "shell", "pm", "path", PACKAGE], "").unwrap_or_default();
        let present = listed.contains("package:");
        let known = core.cfg().installed.get(serial).cloned().unwrap_or_default();
        if present && known == self.apk_hash && !force {
            self.set(|s| s.app = "installed".into());
            return;
        }
        core.log(if present { "Updating the GOLAGOL app on the phone..." } else { "Installing the GOLAGOL app on the phone..." });
        self.set(|s| s.app = "installing".into());
        let apk = self.apk.to_string_lossy().to_string();
        let out = self.run(&["-s", serial, "install", "-r", "-g", &apk], "adb install").unwrap_or_default();
        if out.contains("Success") {
            let mut c = core.cfg.lock().unwrap();
            c.installed.insert(serial.to_string(), self.apk_hash.clone());
            config::save(&c);
            drop(c);
            self.set(|s| s.app = "installed".into());
            core.log("App installed on the phone (all permissions granted)");
        } else {
            self.set(|s| s.app = "failed".into());
            let reason = out.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("unknown error").trim().to_string();
            core.log(format!("App install failed: {reason}"));
            if reason.contains("INSTALL_FAILED_USER_RESTRICTED") || reason.contains("canceled") {
                core.log("On the phone: allow 'Install via USB' in Developer options, then press Install app again");
            }
        }
    }
}
