#![windows_subsystem = "windows"]

mod adb;
mod audio;
mod bundle;
mod config;
mod core;
mod win;

use crate::adb::Adb;
use crate::core::{Core, VIRTUAL_SIZES};
use eframe::egui::{self, Color32, RichText};
use std::os::windows::process::CommandExt;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const GREEN: Color32 = Color32::from_rgb(80, 200, 120);
const AMBER: Color32 = Color32::from_rgb(240, 180, 60);
const RED: Color32 = Color32::from_rgb(235, 90, 90);

struct App {
    core: Arc<Core>,
    adb: Arc<Adb>,
    bundle: bundle::Bundle,
    pending_push: bool,
    calibrate_on_connect: bool,
    previous_picture: Option<config::Config>,
    last_push: Instant,
    dirty_since: Option<Instant>,
    vdd_busy: Arc<std::sync::atomic::AtomicBool>,
    has_vdd: bool,
    last_vdd_check: Instant,
}

impl App {
    fn spawn(&self, f: impl FnOnce(Arc<Core>) + Send + 'static) {
        let c = self.core.clone();
        std::thread::spawn(move || f(c));
    }

    fn mode_changed(&self) {
        self.spawn(|c| {
            if c.connected() {
                if c.cfg().auto {
                    c.auto_adjust(false);
                }
                c.start_stream();
            } else if c.cfg().display_mode == "mirror" {
                c.restore_displays();
            } else {
                c.log("Screen mode saved - it switches when the phone connects");
            }
        });
    }

    fn restart_stream(&self) {
        self.spawn(|c| {
            c.start_stream();
            c.start_audio();
        });
    }

    fn install_vdd(&self, uninstall: bool) {
        let script = self.bundle.path("vdd/install_vdd.ps1");
        let busy = self.vdd_busy.clone();
        busy.store(true, Ordering::SeqCst);
        self.core.log(if uninstall { "Removing the virtual display - accept the Windows admin prompt" }
                      else { "Installing the virtual display - accept the Windows admin prompt" });
        self.spawn(move |c| {
            let extra = if uninstall { ",'-Uninstall'" } else { "" };
            let ps = format!("$p = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -WindowStyle Hidden \
                -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','\"{}\"'{extra}; exit $p.ExitCode",
                script.display());
            let r = std::process::Command::new("powershell.exe").args(["-NoProfile", "-Command", &ps])
                .creation_flags(core::NO_WINDOW).status();
            std::thread::sleep(Duration::from_secs(4));
            let ok = win::virtual_display().is_some();
            match (uninstall, ok) {
                (false, true) => {
                    c.topo.detach_virtual();
                    c.log("Virtual display ready - pick 'Extend' or 'Phone only'");
                }
                (false, false) => c.log(format!("Virtual display install did not finish (code {:?}). \
                    If you pressed 'No' on the admin prompt, try again.", r.ok().and_then(|s| s.code()))),
                (true, _) => c.log("Virtual display removed"),
            }
            busy.store(false, Ordering::SeqCst);
        });
    }
}

fn section(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style()).inner_margin(10.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).strong().size(16.0));
        ui.add_space(4.0);
        add(ui);
    });
    ui.add_space(6.0);
}

// Reset image geometry without changing calibrated lens centers or spacing.
fn fit_desktop(c: &mut config::Config, zoom: f32) {
    c.native_render = true;
    c.stereo = true;
    c.head_tracking = true;
    c.reading_zoom = zoom;
    c.fit = 0;
    c.scale = 1.0;
    c.zoom_x = 1.0;
    c.zoom_y = 1.0;
    c.rot = 0.0;
    c.k1 = 0.0;
    c.k2 = 0.0;
    c.brightness = 1.0;
    c.sharpness = 0.25;
}

// Mirror the renderer's "whole picture" bounds after neutralizing manual stretch.
fn text_zoom(c: &config::Config, phone: &core::Phone, size: (u32, u32)) -> Option<f32> {
    let (vw, vh) = size;
    if vw == 0 || vh == 0 { return None; }
    let ppi = if c.ppi > 0.0 { c.ppi as f64 } else { phone.xdpi };
    let gap = c.lens_mm as f64 * ppi / 25.4 + c.ipd_trim as f64 - 2.0 * c.converge as f64;
    let width = gap.min(phone.w - gap) - 2.0 * c.h_off.abs() as f64;
    let height = phone.h - 2.0 * c.v_off.abs() as f64;
    let fit = (width / vw as f64).min(height / vh as f64);
    if !fit.is_finite() || fit <= 0.0 { return None; }
    // Prefer native sampling. Keep the full desktop if it already fits at native size.
    Some(((100.0 / fit).round() / 100.0).clamp(1.0, 2.5) as f32)
}

fn restore_picture(c: &mut config::Config, old: &config::Config) {
    c.native_render = old.native_render;
    c.stereo = old.stereo;
    c.head_tracking = old.head_tracking;
    c.reading_zoom = old.reading_zoom;
    c.fit = old.fit;
    c.scale = old.scale;
    c.zoom_x = old.zoom_x;
    c.zoom_y = old.zoom_y;
    c.rot = old.rot;
    c.k1 = old.k1;
    c.k2 = old.k2;
    c.brightness = old.brightness;
    c.sharpness = old.sharpness;
}

fn gyro_help(ui: &mut egui::Ui, c: &config::Config, size: Option<(u32, u32)>) {
    let x = 0.49_f32.to_degrees() / c.gyro_x;
    let y = 0.38_f32.to_degrees() / c.gyro_y;
    if c.reading_zoom > 1.0 {
        ui.small(format!("Tilt from center to full pan: X {x:.1} deg, Y {y:.1} deg"));
        if let Some((w, h)) = size {
            // Match Android's readingTravel, including the margin for lens visibility.
            let span = c.reading_zoom.recip();
            let fit_travel = 1.0 - span;
            let lens_margin = (0.4 * span).min(3.0 * fit_travel);
            let travel = (fit_travel + lens_margin) * 0.5;
            ui.small(format!("Approx. stream pixels per degree: X {:.1}, Y {:.1}",
                travel * w as f32 / x, travel * h as f32 / y));
        }
    }
}

fn slider(ui: &mut egui::Ui, v: &mut f32, range: std::ops::RangeInclusive<f32>, label: &str, step: f64) {
    ui.horizontal(|ui| {
        let name = ui.add_sized([190.0, 18.0], egui::Label::new(label).sense(egui::Sense::click()));
        let rail = ui.add(egui::Slider::new(v, range.clone()).step_by(step).show_value(false))
            .labelled_by(name.id);
        if ui.is_enabled() && (name.clicked() || rail.is_pointer_button_down_on()) {
            rail.request_focus();
        }
        if ui.is_enabled() && rail.has_focus() {
            // egui steps horizontal sliders on Left/Right. Keep Up/Down here too.
            ui.memory_mut(|m| m.set_focus_lock_filter(rail.id, egui::EventFilter {
                horizontal_arrows: true, vertical_arrows: true, ..Default::default()
            }));
            let delta = ui.input(|i| i.num_presses(egui::Key::ArrowUp) as i32
                - i.num_presses(egui::Key::ArrowDown) as i32);
            if delta != 0 {
                *v = ((*v as f64 + delta as f64 * step) as f32).clamp(*range.start(), *range.end());
            }
            ui.painter().rect_stroke(rail.rect.expand(1.0), 4.0,
                ui.visuals().selection.stroke, egui::StrokeKind::Outside);
        }
        ui.add(egui::DragValue::new(v).range(range).speed(step)
            .fixed_decimals(if step >= 1.0 { 0 } else if step < 0.01 { 3 } else { 2 }));
    });
}

fn chip(ui: &mut egui::Ui, color: Color32, text: impl Into<String>) {
    ui.label(RichText::new(format!("● {}", text.into())).color(color));
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut apply_reading = false;
        let before = self.core.cfg();
        let mut c = before.clone();
        let dev = self.adb.state();
        let connected = self.core.connected();
        if self.last_vdd_check.elapsed() > Duration::from_secs(3) {
            self.has_vdd = win::virtual_display().is_some();
            self.last_vdd_check = Instant::now();
        }

        egui::Panel::top("status").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading(RichText::new("GOLAGOL").strong());
                ui.label("PC screen in your VR box, over USB");
            });
            ui.horizontal_wrapped(|ui| {
                match (dev.usb.as_str(), dev.app.as_str(), connected) {
                    (_, _, true) => chip(ui, GREEN, format!("Phone connected{}",
                        if dev.model.is_empty() { String::new() } else { format!(" ({})", dev.model) })),
                    ("ok", "installing", _) => chip(ui, AMBER, "Installing app on phone..."),
                    ("ok", "failed", _) => chip(ui, RED, "App install failed - see log"),
                    ("ok", _, _) => chip(ui, AMBER, "Phone found - opening the app..."),
                    ("unauthorized", _, _) => chip(ui, AMBER, "Tap 'Allow' on the phone"),
                    ("offline", _, _) => chip(ui, RED, "Phone offline - replug USB"),
                    _ => chip(ui, RED, "No phone connected"),
                }
                ui.separator();
                if self.has_vdd {
                    chip(ui, GREEN, "Virtual display installed");
                } else {
                    chip(ui, AMBER, "Virtual display not installed");
                }
                ui.separator();
                match self.core.info.lock().unwrap().clone() {
                    Some(i) => chip(ui, GREEN, format!("Streaming {} {}x{} @ {} fps · {} · {}", i.what, i.size.0,
                        i.size.1, i.fps, i.encoder.trim_start_matches("h264_").to_uppercase(),
                        if i.gpu_only { "GPU only" } else { "CPU resize" })),
                    None => chip(ui, Color32::GRAY, "Not streaming"),
                }
                let health = self.core.health.lock().unwrap().clone();
                if let Some(h) = health.filter(|h| h.at.is_some_and(|t| t.elapsed() < Duration::from_secs(3))) {
                    ui.separator();
                    let color = if h.smooth() { GREEN } else { AMBER };
                    chip(ui, color, format!(
                        "{} fps · display gap {} ms · capture gap {} ms · {} frames lost",
                        h.shown, h.show_gap, h.capture_gap_ms, h.drop + h.wait_key + h.pc_drop
                    ));
                    chip(ui, Color32::GRAY, format!(
                        "{:.1} Mbit/s video · {} ms max write · {} MiB Java heap",
                        h.kbps as f32 / 1000.0, h.send_max_ms, h.heap_mb
                    ));
                }
            });
            ui.add_space(6.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                section(ui, "1  Phone", |ui| {
                    if dev.usb != "ok" && !connected {
                        ui.label("On the phone: Settings → About phone → tap 'Build number' 7 times → \
                                  Developer options → turn on 'USB debugging' (and 'Install via USB' if shown). \
                                  Then plug it into this PC. The app installs and opens by itself.");
                    } else {
                        ui.label("The app is installed and opened automatically. Put the phone in the VR box \
                                  once the picture appears.");
                    }
                    ui.horizontal(|ui| {
                        let usb_ok = dev.usb == "ok";
                        if ui.add_enabled(usb_ok, egui::Button::new("Install / update app on phone")).clicked() {
                            self.adb.force_install.store(true, Ordering::SeqCst);
                        }
                        if ui.add_enabled(usb_ok, egui::Button::new("Open app on phone")).clicked() {
                            self.adb.launch.store(true, Ordering::SeqCst);
                        }
                    });
                });

                section(ui, "2  Screen", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.radio_value(&mut c.display_mode, "mirror".to_string(), "Mirror my monitor");
                        ui.radio_value(&mut c.display_mode, "extend".to_string(), "Extend (phone = 2nd screen)");
                        ui.radio_value(&mut c.display_mode, "phone_only".to_string(), "Phone only (monitor off)");
                    });
                    ui.horizontal(|ui| {
                        ui.label("Virtual screen size");
                        let shown = if c.virtual_res == "auto" {
                            let (w, h) = self.core.virtual_size();
                            format!("auto ({w}x{h})")
                        } else {
                            c.virtual_res.clone()
                        };
                        egui::ComboBox::from_id_salt("vres").selected_text(shown).show_ui(ui, |ui| {
                            for s in VIRTUAL_SIZES {
                                let label = if *s == "auto" { "auto (fits the lens)" } else { s };
                                ui.selectable_value(&mut c.virtual_res, s.to_string(), label);
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        if !self.has_vdd {
                            let busy = self.vdd_busy.load(Ordering::SeqCst);
                            if ui.add_enabled(!busy, egui::Button::new(RichText::new("Install virtual display").strong()))
                                .on_hover_text("Needed for Extend and Phone only. Shows one Windows admin prompt.")
                                .clicked() {
                                self.install_vdd(false);
                            }
                        }
                        if ui.button("Restore my monitor now").clicked() {
                            c.display_mode = "mirror".into();
                            self.spawn(|c| c.restore_displays());
                        }
                    });
                    ui.label(RichText::new("Monitor stuck off? Press Ctrl+Alt+Backspace, or unplug the phone \
                                            (it comes back after 4 s).").color(RED).small());
                });

                section(ui, "3  Picture (changes show instantly)", |ui| {
                    ui.small("Click a slider label or drag the slider, then use arrow keys to fine-tune.");
                    ui.checkbox(&mut c.native_render, "Native phone resolution")
                        .on_hover_text("Use the phone’s full render resolution for small text. Turn off to use less graphics memory.");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut c.head_tracking, "Head tracking (gyro)");
                        if ui.add_enabled(c.stereo && c.head_tracking && connected, egui::Button::new("Set current view as center")).clicked() {
                            self.core.recenter_head();
                            self.pending_push = true;
                        }
                    });
                    if c.stereo && c.head_tracking {
                        if let Some(h) = self.core.health.lock().unwrap().as_ref() {
                            ui.small(format!("Head position   X {:+}%   Y {:+}%   |   Recenter while looking straight ahead", h.pan.0, h.pan.1));
                        }
                    }
                    let size = self.core.info.lock().unwrap().as_ref().map(|i| i.size);
                    let phone = self.core.phone.lock().unwrap().clone();
                    let zoom = if connected {
                        phone.as_ref().zip(size).and_then(|(p, s)| text_zoom(&c, p, s))
                    } else { None };
                    ui.horizontal_wrapped(|ui| {
                        let apply = ui.add_enabled(zoom.is_some(), egui::Button::new("Auto-calibrate text"))
                            .on_hover_text("Use the live resolution and lens spacing to target one display pixel per stream pixel. Resets stretch, rotation, distortion and brightness.")
                            .on_disabled_hover_text("Start streaming and check that both lens centers are inside their screen halves.")
                            .clicked();
                        if let Some(z) = zoom {
                            if apply || self.calibrate_on_connect {
                                self.calibrate_on_connect = false;
                                self.previous_picture = Some(c.clone());
                                fit_desktop(&mut c, z);
                                self.core.log(format!("Auto-calibrated text at {z:.2}x reading zoom"));
                            }
                            ui.label(format!("Target {z:.2}x"));
                        }
                        if self.previous_picture.is_some() && ui.button("Undo calibration").clicked() {
                            if let Some(old) = self.previous_picture.take() {
                                restore_picture(&mut c, &old);
                            }
                        }
                    });
                    ui.add_enabled_ui(c.stereo && c.head_tracking, |ui| {
                        slider(ui, &mut c.gyro_x, 0.25..=3.0, "Gyro sensitivity X", 0.05);
                        slider(ui, &mut c.gyro_y, 0.25..=3.0, "Gyro sensitivity Y", 0.05);
                        gyro_help(ui, &c, size);
                    });
                    if ui.button("Show entire desktop").clicked() {
                        fit_desktop(&mut c, 1.0);
                    }
                    if ui.button("Reading preset (up to 1920 px, 60 fps)").clicked() {
                        fit_desktop(&mut c, 1.5);
                        self.core.recenter_head();
                        self.pending_push = true;
                        c.auto = false;
                        c.stream_width = 1920;
                        c.fps = 60;
                        c.bitrate_mbps = 45.0;
                        apply_reading = true;
                    }
                    slider(ui, &mut c.sharpness, 0.0..=1.0, "Text sharpness", 0.05);
                    ui.add_enabled_ui(c.stereo && c.head_tracking, |ui| {
                        slider(ui, &mut c.reading_zoom, 1.0..=2.5, "Reading zoom", 0.01);
                        if c.reading_zoom <= 1.0 {
                            ui.small("Full desktop visible. Raise Reading zoom above 1.00 to pan.");
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Fit:");
                        ui.radio_value(&mut c.fit, 0, "Whole picture");
                        ui.radio_value(&mut c.fit, 1, "Fill height (crops sides)");
                        ui.radio_value(&mut c.fit, 2, "Fill lens area (no black bars)");
                    });
                    slider(ui, &mut c.scale, 0.3..=4.0, "Zoom", 0.01);
                    slider(ui, &mut c.zoom_x, 0.5..=2.0, "Stretch width", 0.01);
                    slider(ui, &mut c.zoom_y, 0.5..=2.0, "Stretch height", 0.01);
                    slider(ui, &mut c.lens_mm, 40.0..=80.0, "Gap between lenses (mm)", 0.5);
                    slider(ui, &mut c.ipd_trim, -300.0..=300.0, "Gap fine-tune (px)", 1.0);
                    slider(ui, &mut c.h_off, -600.0..=600.0, "Move left / right (px)", 1.0);
                    slider(ui, &mut c.v_off, -600.0..=600.0, "Move up / down (px)", 1.0);
                    slider(ui, &mut c.converge, -200.0..=200.0, "Convergence (px)", 1.0);
                    slider(ui, &mut c.rot, -180.0..=180.0, "Rotation (°)", 0.5);
                    ui.horizontal(|ui| {
                        ui.add_sized([190.0, 18.0], egui::Label::new("Orientation"));
                        for d in [0.0f32, 90.0, 180.0, -90.0] {
                            if ui.button(format!("{d}°")).clicked() {
                                c.rot = d;
                            }
                        }
                    });
                    slider(ui, &mut c.k1, -0.6..=0.6, "Lens distortion k1", 0.005);
                    slider(ui, &mut c.k2, -0.6..=0.6, "Lens distortion k2", 0.005);
                    slider(ui, &mut c.brightness, 0.3..=1.5, "Brightness", 0.01);
                    slider(ui, &mut c.ppi, 0.0..=800.0, "Phone pixels/inch (0 = auto)", 1.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(&mut c.stereo, "Two lenses (off = one big image)");
                        ui.checkbox(&mut c.flip_h, "Mirror left/right");
                        ui.checkbox(&mut c.flip_v, "Upside-down");
                    });
                    if ui.button("Reset picture").clicked() {
                        let d = config::Config::default();
                        c.scale = d.scale; c.zoom_x = d.zoom_x; c.zoom_y = d.zoom_y; c.ipd_trim = 0.0;
                        c.h_off = 0.0; c.v_off = 0.0; c.converge = 0.0; c.rot = 0.0; c.k1 = 0.0; c.k2 = 0.0;
                        c.brightness = 1.0; c.ppi = 0.0; c.fit = d.fit; c.flip_h = false; c.flip_v = false;
                        c.native_render = d.native_render;
                        c.head_tracking = d.head_tracking;
                        c.gyro_x = d.gyro_x;
                        c.gyro_y = d.gyro_y;
                        c.sharpness = d.sharpness;
                        c.reading_zoom = d.reading_zoom;
                    }
                });

                section(ui, "4  Sound", |ui| {
                    ui.checkbox(&mut c.audio, "Play PC sound on the phone");
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Phone output");
                        for (id, name) in ["Auto", "Speaker", "3.5 mm", "Bluetooth"].iter().enumerate() {
                            ui.selectable_value(&mut c.output, id as u8, *name);
                        }
                    });
                    let mut mic = self.core.mic.load(Ordering::Relaxed);
                    if ui.add_enabled(connected && self.core.usb_ready.load(Ordering::Relaxed),
                        egui::Checkbox::new(&mut mic, "USB phone mic (install VB-CABLE if needed)")).changed() {
                        self.spawn(move |core| {
                            if mic && (!audio::ensure_cable(&core) || !core.connected() ||
                                !core.usb_ready.load(Ordering::Relaxed)) { return; }
                            core.mic.store(mic, Ordering::SeqCst);
                            core.push_settings();
                        });
                    }
                    if let Some(h) = self.core.health.lock().unwrap().as_ref() {
                        ui.small(format!("Active phone output: {}    Microphone: {}", h.speaker_route, h.mic_route));
                    }
                    ui.small("In Windows calls select CABLE Output as microphone. Use normal speakers for playback.");
                    slider(ui, &mut c.volume, 0.0..=1.0, "Phone volume", 0.01);
                });

                egui::CollapsingHeader::new(RichText::new("Advanced stream settings").strong()).show(ui, |ui| {
                    ui.checkbox(&mut c.bond, "Split large frames across USB + paired Wi-Fi");
                    if c.bond && !self.core.wifi_ready.load(Ordering::Relaxed) {
                        ui.small("Waiting for USB and Android Wireless debugging on the same phone.");
                    }
                    ui.checkbox(&mut c.auto, "Auto (native resolution + the screen's own refresh rate)");
                    ui.add_enabled_ui(!c.auto, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("FPS");
                            egui::ComboBox::from_id_salt("fps").selected_text(c.fps.to_string()).show_ui(ui, |ui| {
                                for f in [30u32, 60, 72, 90, 100, 120, 144] {
                                    ui.selectable_value(&mut c.fps, f, f.to_string());
                                }
                            });
                            ui.label("Stream width");
                            egui::ComboBox::from_id_salt("sw").selected_text(c.stream_width.to_string()).show_ui(ui, |ui| {
                                for w in [1280u32, 1600, 1920, 2560, 3840] {
                                    ui.selectable_value(&mut c.stream_width, w, w.to_string());
                                }
                            });
                        });
                    });
                    slider(ui, &mut c.bitrate_mbps, 5.0..=100.0, "Bitrate (Mbit/s)", 1.0);
                    ui.horizontal(|ui| {
                        ui.label("Encoder");
                        egui::ComboBox::from_id_salt("enc").selected_text(c.encoder.clone()).show_ui(ui, |ui| {
                            for e in ["auto", "h264_nvenc", "h264_amf", "h264_qsv", "libx264"] {
                                ui.selectable_value(&mut c.encoder, e.to_string(), e);
                            }
                        });
                        ui.label("Capture");
                        egui::ComboBox::from_id_salt("cap").selected_text(c.backend.clone()).show_ui(ui, |ui| {
                            for e in ["auto", "gfxcapture", "ddagrab", "gdigrab"] {
                                ui.selectable_value(&mut c.backend, e.to_string(), e);
                            }
                        });
                        ui.label("Monitor #");
                        let mut m = c.monitor as u32;
                        ui.add(egui::DragValue::new(&mut m).range(0..=7));
                        c.monitor = m as usize;
                    });
                    ui.horizontal(|ui| {
                        if ui.add_enabled(connected, egui::Button::new("Apply (restart stream)")).clicked() {
                            self.restart_stream();
                        }
                        if self.has_vdd && ui.small_button("Remove virtual display").clicked() {
                            self.install_vdd(true);
                        }
                    });
                });

                egui::CollapsingHeader::new(RichText::new("Log").strong()).default_open(true).show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(180.0).stick_to_bottom(true).show(ui, |ui| {
                        for l in self.core.logs() {
                            ui.label(RichText::new(l).monospace().small());
                        }
                    });
                });
            });
        });

        // ---- apply changes
        if c != before {
            let mode_changed = c.display_mode != before.display_mode || c.virtual_res != before.virtual_res;
            let audio_changed = c.audio != before.audio;
            {
                // Apply only what the user changed this frame; other threads (adb, auto-adjust)
                // may have updated other fields meanwhile.
                let mut cur = self.core.cfg.lock().unwrap();
                *cur = merge_cfg(&before, &c, &cur);
            }
            if c.live_key() != before.live_key() {
                self.pending_push = true;
            }
            if mode_changed {
                self.mode_changed();
            }
            if audio_changed {
                self.spawn(|c| c.start_audio());
            }
            self.dirty_since = Some(Instant::now());
        }
        if apply_reading && connected { self.restart_stream(); }
        if self.pending_push {
            if self.last_push.elapsed() >= Duration::from_millis(33) {
                self.core.push_settings();
                self.pending_push = false;
                self.last_push = Instant::now();
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(35));
            }
        }
        if self.dirty_since.is_some_and(|t| t.elapsed() > Duration::from_secs(1)) {
            config::save(&self.core.cfg());
            self.dirty_since = None;
        } else if self.dirty_since.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(1100));
        }
        ui.ctx().request_repaint_after(Duration::from_millis(700)); // status refresh
    }
}

fn merge_cfg(before: &config::Config, mine: &config::Config, cur: &config::Config) -> config::Config {
    use serde_json::Value;
    let (Ok(Value::Object(b)), Ok(Value::Object(m)), Ok(Value::Object(mut out))) =
        (serde_json::to_value(before), serde_json::to_value(mine), serde_json::to_value(cur)) else {
        return mine.clone();
    };
    for (k, v) in m {
        if b.get(&k) != Some(&v) {
            out.insert(k, v);
        }
    }
    serde_json::from_value(Value::Object(out)).unwrap_or_else(|_| mine.clone())
}

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(h: *mut std::ffi::c_void, text: *const u16, cap: *const u16, t: u32) -> i32;
    fn FindWindowW(class: *const u16, title: *const u16) -> *mut std::ffi::c_void;
    fn ShowWindow(h: *mut std::ffi::c_void, cmd: i32) -> i32;
    fn SetForegroundWindow(h: *mut std::ffi::c_void) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateMutexW(attr: *mut std::ffi::c_void, owner: i32, name: *const u16) -> *mut std::ffi::c_void;
    fn GetLastError() -> u32;
}

/// True if this is the only GOLAGOL running; otherwise brings the open window to the front.
fn single_instance() -> bool {
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    unsafe {
        // The handle is deliberately never closed: the mutex lives as long as the process.
        let m = CreateMutexW(std::ptr::null_mut(), 0, w("Local\\GOLAGOL-single-instance").as_ptr());
        if !m.is_null() && GetLastError() == 183 {
            let h = FindWindowW(std::ptr::null(), w("GOLAGOL").as_ptr());
            if !h.is_null() {
                ShowWindow(h, 9);
                SetForegroundWindow(h);
            }
            return false;
        }
    }
    true
}

fn fatal(msg: &str) {
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    unsafe { MessageBoxW(std::ptr::null_mut(), w(msg).as_ptr(), w("GOLAGOL").as_ptr(), 0x10) };
}

fn main() {
    if !single_instance() {
        return;
    }
    win::kill_children_on_exit();
    let _ = std::fs::write(config::data_dir().join("log.txt"), "");
    let bundle = match bundle::unpack() {
        Ok(b) => b,
        Err(e) => {
            fatal(&format!("Could not unpack GOLAGOL's files: {e}"));
            return;
        }
    };
    let core = Core::new(config::load(), bundle.path("ffmpeg.exe"));
    let adb = Adb::new(bundle.path("adb.exe"), bundle.path("golagol.apk"), bundle.apk_hash.clone());
    {
        let (a, c) = (adb.clone(), core.clone());
        std::thread::spawn(move || a.watch(c));
    }
    {
        let c = core.clone();
        std::thread::spawn(move || {
            let c2 = c.clone();
            let ok = win::hotkey_loop(move || {
                c2.log("Ctrl+Alt+Backspace: restoring your monitor");
                c2.cfg.lock().unwrap().display_mode = "mirror".into();
                let c3 = c2.clone();
                std::thread::spawn(move || {
                    c3.restore_displays();
                    if c3.connected() {
                        c3.start_stream();
                    }
                });
            });
            if !ok {
                c.log("Note: Ctrl+Alt+Backspace is used by another app - use 'Restore my monitor now' instead");
            }
        });
    }

    if std::env::var_os("GOLAGOL_NO_UI").is_some() {
        // diagnostics: run everything except the window, to measure the window's own cost
        std::thread::sleep(Duration::from_secs(30));
        core.shutdown();
        return;
    }
    // DX12 only: probing Vulkan/OpenGL as well loads NVIDIA's GL/Vulkan driver for every GPU.
    // (Software rendering via WARP was tried: no memory saved, and it burned a full CPU core.)
    let mut setup = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = eframe::wgpu::Backends::DX12;
    setup.power_preference = eframe::wgpu::PowerPreference::LowPower;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("GOLAGOL").with_inner_size([780.0, 900.0])
            .with_min_inner_size([560.0, 420.0]),
        wgpu_options: eframe::WgpuConfiguration {
            wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(setup),
            ..Default::default()
        },
        ..Default::default()
    };
    let app_core = core.clone();
    let has_vdd = win::virtual_display().is_some();
    let res = eframe::run_native("GOLAGOL", options, Box::new(move |cc| {
        let ctx = cc.egui_ctx.clone();
        *app_core.repaint.lock().unwrap() = Some(Box::new(move || ctx.request_repaint()));
        Ok(Box::new(App {
            core: app_core,
            adb,
            bundle,
            pending_push: false,
            calibrate_on_connect: std::env::args().any(|a| a == "--calibrate-text"),
            previous_picture: None,
            last_push: Instant::now(),
            dirty_since: None,
            vdd_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            has_vdd,
            last_vdd_check: Instant::now(),
        }))
    }));
    // Window closed: never leave the monitor switched off.
    config::save(&core.cfg());
    core.shutdown();
    if let Err(e) = res {
        fatal(&format!("GOLAGOL could not open its window: {e}"));
    }
}

#[cfg(test)]
mod slider_tests {
    use super::*;

    #[test]
    fn click_label_then_step_only_the_selected_slider() {
        use egui::{Event, Key, Modifiers, PointerButton};
        let ctx = egui::Context::default();
        let mut a = 0.50;
        let mut b = 0.30;
        let mut frame = |events| {
            let input = egui::RawInput { events, ..Default::default() };
            let _ = ctx.run_ui(input, |ui| {
                slider(ui, &mut a, 0.0..=0.60, "First", 0.05);
                slider(ui, &mut b, 0.0..=1.00, "Second", 0.05);
            });
            ((a * 100.).round() as i32, (b * 100.).round() as i32)
        };
        let pos = egui::pos2(90., 10.);
        let click = |pressed| Event::PointerButton {
            pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE
        };
        frame(vec![]);
        frame(vec![Event::PointerMoved(pos), click(true)]);
        assert_eq!(frame(vec![click(false)]), (50, 30));
        frame(vec![]);
        for (key, expected) in [(Key::ArrowRight, 55), (Key::ArrowUp, 60),
            (Key::ArrowUp, 60), (Key::ArrowDown, 55), (Key::ArrowLeft, 50)] {
            let event = |pressed| Event::Key {
                key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE
            };
            assert_eq!(frame(vec![event(true), event(false)]), (expected, 30), "{key:?}");
        }
    }
}

#[cfg(test)]
mod calibration_tests {
    use super::*;

    #[test]
    fn targets_native_pixels_with_manual_spacing_and_offsets() {
        let phone = core::Phone { w: 2712., h: 1220., xdpi: 446., refresh: 120. };
        let mut c = config::Config { ppi: 500., lens_mm: 64., ipd_trim: 10.,
            converge: -50., ..Default::default() };
        assert_eq!(text_zoom(&c, &phone, (1920, 1080)), Some(1.43));
        c.h_off = -30.;
        assert_eq!(text_zoom(&c, &phone, (1920, 1080)), Some(1.50));
        c.v_off = 250.;
        assert_eq!(text_zoom(&c, &phone, (1920, 1080)), Some(1.50));
        c.v_off = 310.;
        assert_eq!(text_zoom(&c, &phone, (1920, 1080)), Some(1.80));
        assert_eq!(text_zoom(&c, &phone, (3840, 2160)), Some(2.50));
        assert_eq!(text_zoom(&c, &phone, (640, 360)), Some(1.0));
        c.v_off = 620.;
        assert_eq!(text_zoom(&c, &phone, (1920, 1080)), None);
    }

    #[test]
    fn calibration_preserves_stream_and_undo_leaves_sensitivity_alone() {
        let mut c: config::Config = serde_json::from_str(r#"{"scale":0.3,"fps":120,"zoom_y":1.8}"#).unwrap();
        assert_eq!((c.gyro_x, c.gyro_y), (1., 1.));
        let old = c.clone();
        fit_desktop(&mut c, 1.43);
        assert_eq!((c.scale, c.zoom_y, c.fps), (1., 1., 120));
        let live = c.live_key();
        c.gyro_y = 1.5;
        assert_ne!(c.live_key(), live);
        restore_picture(&mut c, &old);
        assert_eq!((c.scale, c.zoom_y, c.gyro_y), (0.3, 1.8, 1.5));
    }
}
