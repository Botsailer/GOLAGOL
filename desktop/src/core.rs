//! Streaming core (port of the tested pc/golagol_pc.py Streamer):
//! phone socket (over `adb reverse`), ffmpeg capture + hardware encode -> RTP -> frames -> phone,
//! screen-mode switching, PC audio.

use crate::config::{self, Config};
use crate::win::{self, Display, Topology};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub const PORT: u16 = 7777;
const RTP_PORT: u16 = 7790;
/// Frames that may wait for the USB link before the PC gives up on them (~80 ms at 100 fps).
/// Short hiccups are ridden out instead of freezing the picture until the next key frame.
const MAX_BACKLOG: usize = 8;
pub const NO_WINDOW: u32 = 0x0800_0000;
pub const VIRTUAL_SIZES: &[&str] = &["auto", "1920x1080", "1280x720", "1600x900", "2560x1440", "3840x2160",
                                     "1920x1200", "1440x1080", "1200x1080", "1080x1080"];

#[derive(Clone, Default)]
pub struct Phone {
    pub w: f64,
    pub h: f64,
    pub xdpi: f64,
    pub refresh: f64,
}

/// One-second health report from the phone, plus the PC's own numbers for the same second.
#[derive(Clone, Default)]
pub struct Health {
    pub rx: u32,
    pub rx_gap: u32,
    pub kbps: u32,
    pub shown: u32,
    pub show_gap: u32,
    pub drop: u32,
    pub wait_key: u32,
    pub pan: (i64, i64),
    pub mic_route: String,
    pub speaker_route: String,
    pub heap_mb: u32,
    pub pc_drop: u32,
    pub send_max_ms: u32,
    pub capture_gap_ms: u32,
    pub at: Option<Instant>,
}

impl Health {
    pub fn smooth(&self) -> bool {
        self.drop == 0 && self.wait_key == 0 && self.pc_drop == 0 && self.show_gap < 70
    }
}

#[derive(Clone, Default)]
pub struct StreamInfo {
    pub what: String,
    pub size: (u32, u32),
    pub fps: u32,
    pub encoder: String,
    pub gpu_only: bool,
}

pub struct Core {
    pub cfg: Mutex<Config>,
    logs: Mutex<VecDeque<String>>,
    pub phone: Mutex<Option<Phone>>,
    writer: Mutex<Option<PacketWriter>>,
    conn_id: AtomicU64,
    shutting_down: AtomicBool,
    pub frames: AtomicU64,
    pub health: Mutex<Option<Health>>,
    pc_drops: AtomicU64,
    send_max_us: AtomicU64,
    capture_max_us: AtomicU64,
    last_hiccup_log: Mutex<Option<Instant>>,
    pipe: Mutex<Option<Pipeline>>,
    capture_retry_at: Mutex<Option<Instant>>,
    gfxcapture_failed: AtomicBool,
    stream_lock: Mutex<()>,
    pub topo: Topology,
    encoder: Mutex<Option<String>>,
    audio: Mutex<Option<AudioHandle>>,
    audio_rate: Mutex<u32>,
    restore_gen: AtomicU64,
    pub mic: AtomicBool,
    pub wifi_ready: AtomicBool,
    pub usb_ready: AtomicBool,
    session: Mutex<String>,
    head_center_request: AtomicU64,
    pub ffmpeg: PathBuf,
    pub info: Mutex<Option<StreamInfo>>,
    geom: Mutex<Option<(u32, u32)>>,
    pub repaint: Mutex<Option<Box<dyn Fn() + Send>>>,
}

pub fn log_time() -> String {
    // local wall-clock HH:MM:SS without extra crates
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let off = tz_offset_secs();
    let t = (secs as i64 + off).rem_euclid(86400);
    format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}

fn tz_offset_secs() -> i64 {
    #[repr(C)]
    struct TzInfo { bias: i32, rest: [u8; 168] }
    #[link(name = "kernel32")]
    unsafe extern "system" { fn GetTimeZoneInformation(tz: *mut TzInfo) -> u32; }
    let mut tz = TzInfo { bias: 0, rest: [0; 168] };
    let r = unsafe { GetTimeZoneInformation(&mut tz) };
    let dst_bias = if r == 2 { i32::from_le_bytes([tz.rest[164], tz.rest[165], tz.rest[166], tz.rest[167]]) } else { 0 };
    -((tz.bias + dst_bias) as i64) * 60
}

struct PacketWriter {
    socket: TcpStream,
    packet: Vec<u8>,
    wifi: Option<TcpStream>,
}

impl Core {
    pub fn new(cfg: Config, ffmpeg: PathBuf) -> Arc<Self> {
        let core = Arc::new(Core {
            cfg: Mutex::new(cfg),
            logs: Mutex::new(VecDeque::new()),
            phone: Mutex::new(None),
            writer: Mutex::new(None),
            conn_id: AtomicU64::new(0),
            shutting_down: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            health: Mutex::new(None),
            pc_drops: AtomicU64::new(0),
            send_max_us: AtomicU64::new(0),
            capture_max_us: AtomicU64::new(0),
            last_hiccup_log: Mutex::new(None),
            pipe: Mutex::new(None),
            capture_retry_at: Mutex::new(None),
            gfxcapture_failed: AtomicBool::new(false),
            stream_lock: Mutex::new(()),
            topo: Topology { state_file: config::data_dir().join("display_restore.json") },
            encoder: Mutex::new(None),
            audio: Mutex::new(None),
            audio_rate: Mutex::new(0),
            restore_gen: AtomicU64::new(0),
            mic: AtomicBool::new(false),
            wifi_ready: AtomicBool::new(false),
            usb_ready: AtomicBool::new(false),
            session: Mutex::new(String::new()),
            head_center_request: AtomicU64::new(0),
            ffmpeg,
            info: Mutex::new(None),
            geom: Mutex::new(None),
            repaint: Mutex::new(None),
        });
        if core.topo.changed() {
            core.log("Restoring your monitor layout from the last session");
        }
        let c2 = core.clone();
        core.topo.restore(&|m| c2.log(m));
        let c3 = core.clone();
        thread::spawn(move || c3.serve());
        let watchdog = core.clone();
        thread::spawn(move || watchdog.watch_capture());
        core
    }

    pub fn log(&self, m: impl Into<String>) {
        let line = format!("{} {}", log_time(), m.into());
        {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true)
                .open(crate::config::data_dir().join("log.txt")) {
                let _ = writeln!(f, "{line}");
            }
        }
        let mut l = self.logs.lock().unwrap();
        l.push_back(line);
        while l.len() > 300 {
            l.pop_front();
        }
        drop(l);
        if let Some(r) = self.repaint.lock().unwrap().as_ref() {
            r();
        }
    }

    pub fn logs(&self) -> Vec<String> {
        self.logs.lock().unwrap().iter().cloned().collect()
    }

    pub fn reconnect(&self) {
        if let Some(w) = self.writer.lock().unwrap().as_ref() {
            let _ = w.socket.shutdown(std::net::Shutdown::Both);
        }
    }

    pub fn connected(&self) -> bool {
        self.writer.lock().unwrap().is_some()
    }

    pub fn cfg(&self) -> Config {
        self.cfg.lock().unwrap().clone()
    }

    // ------------------------------------------------------------- phone socket
    fn serve(self: Arc<Self>) {
        let listener = match TcpListener::bind(("127.0.0.1", PORT)) {
            Ok(l) => l,
            Err(e) => {
                self.log(format!("Port {PORT} busy ({e}) - is another GOLAGOL already running?"));
                return;
            }
        };
        for conn in listener.incoming().flatten() {
            let me = self.clone();
            thread::spawn(move || me.handle(conn));
        }
    }

    fn handle(self: Arc<Self>, conn: TcpStream) {
        let _ = conn.set_nodelay(true);
        let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
        let mut line = String::new();
        let Ok(mut reader) = conn.try_clone().map(BufReader::new) else { return };
        if reader.read_line(&mut line).is_err() || line.is_empty() {
            return;
        }
        let Ok(hello) = serde_json::from_str::<serde_json::Value>(&line) else { return };
        if hello["role"] == "wifi" {
            if !self.wifi_ready.load(Ordering::Relaxed) || !self.cfg().bond { return; }
            let mut guard = self.writer.lock().unwrap();
            let session = self.session.lock().unwrap();
            if session.len() == 36 && hello["session"].as_str() == Some(session.as_str())
                && let Some(writer) = guard.as_mut() {
                let _ = conn.set_write_timeout(Some(Duration::from_millis(15)));
                writer.wifi = Some(conn);
                drop(guard);
                self.log("USB + Wi-Fi video connected");
            }
            return;
        }
        if hello["role"] == "mic" {
            let id = self.conn_id.load(Ordering::SeqCst);
            let session = self.session.lock().unwrap().clone();
            let active = || self.mic.load(Ordering::Relaxed) && self.usb_ready.load(Ordering::Relaxed)
                && self.conn_id.load(Ordering::SeqCst) == id && self.connected();
            if active() && session.len() == 36 && session.is_ascii()
                && hello["proof"].as_str() == Some(&session[..18]) {
                let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
                if let Err(e) = crate::audio::phone_mic(conn, &session[18..], active) {
                    if active() { self.log(format!("Phone mic: {e}")); }
                }
            }
            return;
        }
        if hello["app"] != "golagol" { return; }
        let phone = Phone {
            w: hello["w"].as_f64().unwrap_or(1920.0),
            h: hello["h"].as_f64().unwrap_or(1080.0),
            xdpi: hello["xdpi"].as_f64().unwrap_or(400.0),
            refresh: hello["refresh"].as_f64().unwrap_or(60.0),
        };
        // On Windows a cloned socket keeps its own timeout: clear it on both handles, otherwise
        // the idle phone "times out" after 5 s and gets dropped.
        let _ = conn.set_read_timeout(None);
        let _ = reader.get_ref().set_read_timeout(None);
        let Ok(socket) = conn.try_clone() else { return };
        if socket.set_write_timeout(Some(Duration::from_millis(500))).is_err() {
            return;
        }
        let id;
        {
            let _guard = self.stream_lock.lock().unwrap();
            if self.shutting_down.load(Ordering::Relaxed) {
                return;
            }
            self.stop_stream();
            self.stop_audio();
            id = self.conn_id.fetch_add(1, Ordering::SeqCst) + 1;
            *self.session.lock().unwrap() = hello["session"].as_str().unwrap_or("").to_owned();
            let writer = PacketWriter { socket, wifi: None, packet: Vec::new() };
            if let Some(old) = self.writer.lock().unwrap().replace(writer) {
                let _ = old.socket.shutdown(std::net::Shutdown::Both);
            }
            *self.health.lock().unwrap() = None;
            *self.last_hiccup_log.lock().unwrap() = None;
            self.capture_max_us.store(0, Ordering::Relaxed);
            self.send_max_us.store(0, Ordering::Relaxed);
            self.pc_drops.store(0, Ordering::Relaxed);
            *self.phone.lock().unwrap() = Some(phone.clone());
            self.restore_gen.fetch_add(1, Ordering::SeqCst);
            self.log(format!("Phone connected: {:.0}x{:.0}, {:.0} ppi, {:.0} Hz", phone.w, phone.h, phone.xdpi, phone.refresh));
            if self.cfg().auto {
                self.auto_adjust(false);
            }
            self.gfxcapture_failed.store(false, Ordering::Relaxed);
            self.start_stream_locked();
            self.start_audio();
        }
        // The phone sends one JSON health line per second until it disconnects.
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) if self.conn_id.load(Ordering::SeqCst) == id => self.on_health(&line),
                Ok(_) => break,
                Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    | std::io::ErrorKind::Interrupted) => {}
                Err(_) => break,
            }
        }
        let _guard = self.stream_lock.lock().unwrap();
        if self.conn_id.load(Ordering::SeqCst) == id {
            *self.health.lock().unwrap() = None;
            *self.writer.lock().unwrap() = None;
            self.stop_stream();
            self.stop_audio();
            self.log("Phone disconnected");
            self.schedule_restore(4.0);
        }
    }

    fn on_health(&self, line: &str) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else { return };
        if v["wifi_failed"] == true {
            if let Some(writer) = self.writer.lock().unwrap().as_mut() {
                if writer.wifi.take().is_none() { return; }
            }
            self.log("Wi-Fi delayed. Resuming USB video.");
            return;
        }
        if v.get("health").is_none() {
            return;
        }
        let n = |k: &str| v[k].as_u64().unwrap_or(0) as u32;
        let h = Health {
            pan: (v["pan_x"].as_i64().unwrap_or(0), v["pan_y"].as_i64().unwrap_or(0)),
            mic_route: v["mic_route"].as_str().unwrap_or("Off").into(),
            speaker_route: v["speaker_route"].as_str().unwrap_or("Off").into(),
            rx: n("rx"), rx_gap: n("rx_gap"), kbps: n("kbps"), shown: n("shown"), show_gap: n("show_gap"),
            drop: n("drop"), wait_key: n("wait_key"), heap_mb: n("heap_mb"),
            pc_drop: self.pc_drops.swap(0, Ordering::Relaxed) as u32,
            send_max_ms: (self.send_max_us.swap(0, Ordering::Relaxed) / 1000) as u32,
            capture_gap_ms: (self.capture_max_us.swap(0, Ordering::Relaxed) / 1000) as u32,
            at: Some(Instant::now()),
        };
        let diagnostics = std::env::var_os("GOLAGOL_STREAM_DIAGNOSTICS").is_some();
        if diagnostics || !h.smooth() {
            let mut last = self.last_hiccup_log.lock().unwrap();
            if last.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
                *last = Some(Instant::now());
                drop(last);
                self.log(format!(
                    "Stream: phone decoded for display {} fps (gap {} ms), received {} fps (gap {} ms), \
                     capture gap {} ms, dropped {} on phone + {} on PC, slowest USB write {} ms",
                    h.shown, h.show_gap, h.rx, h.rx_gap, h.capture_gap_ms, h.drop + h.wait_key, h.pc_drop, h.send_max_ms));
            }
        }
        *self.health.lock().unwrap() = Some(h);
    }

    pub fn send_packet(&self, typ: u8, payload: &[u8]) -> bool {
        let mut w = self.writer.lock().unwrap();
        let Some(s) = w.as_mut() else { return false };
        s.send(typ, payload)
    }

    // ------------------------------------------------------------- settings
    pub fn settings_json(&self) -> String {
        let c = self.cfg();
        let xdpi = self.phone.lock().unwrap().as_ref().map_or(400.0, |p| p.xdpi);
        let ppi = if c.ppi > 0.0 { c.ppi as f64 } else { xdpi };
        let mut v = serde_json::json!({
            "ipd_px": c.lens_mm as f64 / 25.4 * ppi + c.ipd_trim as f64,
            "scale": c.scale, "v_off": c.v_off, "converge": c.converge, "k1": c.k1, "k2": c.k2,
            "brightness": c.brightness, "stereo": c.stereo, "rot": c.rot, "h_off": c.h_off,
            "zoom_x": c.zoom_x, "zoom_y": c.zoom_y, "flip_h": c.flip_h, "flip_v": c.flip_v,
            "volume": c.volume, "fit": c.fit, "native_render": c.native_render,
            "sharpness": c.sharpness, "head_tracking": c.head_tracking, "reading_zoom": c.reading_zoom,
            "gyro_x": c.gyro_x, "gyro_y": c.gyro_y,
            "head_center_request": self.head_center_request.load(Ordering::Relaxed),
            "bond": c.bond && self.wifi_ready.load(Ordering::Relaxed),
            "mic": self.mic.load(Ordering::Relaxed) && self.usb_ready.load(Ordering::Relaxed),
            "session": self.session.lock().unwrap().clone(), "output": c.output,
            "audio_rate": *self.audio_rate.lock().unwrap(), "audio_ch": 2,
        });
        if let Some((w, h)) = *self.geom.lock().unwrap() {
            v["vw"] = w.into();
            v["vh"] = h.into();
        }
        v.to_string()
    }

    pub fn recenter_head(&self) {
        self.head_center_request.fetch_add(1, Ordering::Relaxed);
    }

    pub fn push_settings(&self) {
        if (!self.cfg().bond || !self.wifi_ready.load(Ordering::Relaxed))
            && let Some(writer) = self.writer.lock().unwrap().as_mut() {
            writer.wifi = None;
        }
        self.send_packet(0, self.settings_json().as_bytes());
    }

    fn phone_hz(&self) -> u32 {
        let r = self.phone.lock().unwrap().as_ref().map_or(60.0, |p| p.refresh);
        *[60u32, 72, 90, 100, 120].iter().min_by_key(|&&x| (x as f64 - r).abs() as i64).unwrap()
    }

    /// Virtual screen size; "auto" picks the size whose shape best matches one lens area.
    pub fn virtual_size(&self) -> (u32, u32) {
        let c = self.cfg();
        let parse = |s: &str| -> Option<(u32, u32)> {
            let (a, b) = s.split_once('x')?;
            Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
        };
        if let Some(s) = parse(&c.virtual_res) {
            return s;
        }
        let Some(p) = self.phone.lock().unwrap().clone() else { return (1920, 1080) };
        let ppi = if c.ppi > 0.0 { c.ppi as f64 } else { p.xdpi };
        let ipd = c.lens_mm as f64 / 25.4 * ppi + c.ipd_trim as f64;
        let (eye_w, eye_h) = if c.stereo {
            let lens_x = (p.w / 2.0 - ipd / 2.0).clamp(1.0, p.w / 2.0 - 1.0);
            (2.0 * lens_x.min(p.w / 2.0 - lens_x), p.h)
        } else {
            (p.w, p.h)
        };
        let want = eye_w / eye_h;
        VIRTUAL_SIZES.iter().filter_map(|s| parse(s))
            .min_by(|a, b| {
                let da = ((a.0 as f64 / a.1 as f64) / want).ln().abs();
                let db = ((b.0 as f64 / b.1 as f64) / want).ln().abs();
                da.partial_cmp(&db).unwrap()
            })
            .unwrap_or((1920, 1080))
    }

    pub fn auto_adjust(&self, reset: bool) {
        if self.phone.lock().unwrap().is_none() {
            return;
        }
        let (w, hz) = if self.cfg().display_mode == "mirror" {
            let mons = win::physical_monitors();
            let m = &mons[self.cfg().monitor.min(mons.len() - 1)];
            (m.w, m.hz)
        } else {
            (self.virtual_size().0, self.phone_hz())
        };
        let mut c = self.cfg.lock().unwrap();
        if reset {
            let d = Config::default();
            c.ppi = 0.0; c.ipd_trim = 0.0; c.scale = 1.0; c.v_off = 0.0; c.h_off = 0.0; c.converge = 0.0;
            c.zoom_x = 1.0; c.zoom_y = 1.0; c.rot = 0.0; c.k1 = 0.0; c.k2 = 0.0; c.fit = d.fit;
        }
        c.stream_width = w;
        // When the display clocks differ, prefer a rate the phone can present evenly.
        let phone_hz = self.phone_hz();
        c.fps = if c.display_mode == "mirror" && hz != phone_hz {
            [120, 100, 90, 72, 60, 50, 48, 45, 36, 30].into_iter()
                .find(|&rate| rate <= hz && phone_hz % rate == 0)
                .unwrap_or(hz.clamp(30, 144))
        } else {
            hz.clamp(30, 144)
        };
    }

    // ------------------------------------------------------------- screen switching
    fn target(&self) -> Display {
        let c = self.cfg();
        let log = |m: String| self.log(m);
        if c.display_mode == "extend" || c.display_mode == "phone_only" {
            match win::virtual_display() {
                None => self.log("Virtual display not installed - press 'Install virtual display'. Mirroring instead."),
                Some(v) => {
                    let (w, h) = self.virtual_size();
                    let hz = if c.virtual_hz > 0 { c.virtual_hz } else { self.phone_hz() };
                    let physical_on = win::list_displays().iter().any(|d| d.attached && !d.is_virtual);
                    let mut ok = if c.display_mode == "phone_only" {
                        v.attached && v.primary && !physical_on
                    } else {
                        v.attached && !v.primary && physical_on
                    };
                    ok = ok && (v.w, v.h, v.hz) == (w, h, hz);
                    if !ok {
                        if c.display_mode == "extend" && self.topo.changed() && !physical_on {
                            self.topo.restore(&log); // leaving phone-only: monitors back first
                            thread::sleep(Duration::from_millis(1000));
                        }
                        if c.display_mode == "phone_only" {
                            self.topo.phone_only(w, h, hz, &log);
                        } else {
                            self.topo.extend(w, h, hz, &log);
                        }
                        thread::sleep(Duration::from_millis(1500)); // let Windows finish switching
                    }
                    if let Some(v) = win::virtual_display().filter(|v| v.attached) {
                        return v;
                    }
                }
            }
        }
        if self.topo.changed() {
            self.topo.restore(&log);
            thread::sleep(Duration::from_millis(1000));
        } else {
            self.topo.detach_virtual();
        }
        let mons = win::physical_monitors();
        mons[c.monitor.min(mons.len() - 1)].clone()
    }

    pub fn schedule_restore(self: &Arc<Self>, delay: f64) {
        if !self.topo.changed() {
            return;
        }
        let token = self.restore_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let me = self.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs_f64(delay));
            if me.restore_gen.load(Ordering::SeqCst) == token && !me.connected() {
                me.restore_displays();
            }
        });
    }

    pub fn restore_displays(&self) {
        self.restore_gen.fetch_add(1, Ordering::SeqCst);
        let _g = self.stream_lock.lock().unwrap();
        self.topo.restore(&|m| self.log(m));
    }

    // ------------------------------------------------------------- encoder / pipeline
    fn pick_encoder(&self) -> String {
        let want = self.cfg().encoder;
        if want != "auto" {
            return want;
        }
        if let Some(e) = self.encoder.lock().unwrap().clone() {
            return e;
        }
        let mut found = "libx264".to_string();
        for enc in ["h264_nvenc", "h264_amf", "h264_qsv"] {
            let ok = Command::new(&self.ffmpeg)
                .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=c=black:s=640x360:r=30",
                       "-frames:v", "5", "-c:v", enc, "-f", "null", "-"])
                .stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(NO_WINDOW)
                .status().map(|s| s.success()).unwrap_or(false);
            if ok {
                found = enc.to_string();
                break;
            }
        }
        self.log(format!("Encoder: {found}"));
        *self.encoder.lock().unwrap() = Some(found.clone());
        found
    }

    pub fn start_stream(self: &Arc<Self>) {
        let _g = self.stream_lock.lock().unwrap();
        self.gfxcapture_failed.store(false, Ordering::Relaxed);
        self.start_stream_locked();
    }

    fn start_stream_locked(self: &Arc<Self>) {
        self.stop_stream();
        if self.shutting_down.load(Ordering::Relaxed) || !self.connected() {
            return;
        }
        let c = self.cfg();
        let t = self.target();
        let (mw, mh) = (t.w.max(2), t.h.max(2));
        let monitor = if matches!(c.backend.as_str(), "auto" | "gfxcapture")
            && !self.gfxcapture_failed.load(Ordering::Relaxed)
        {
            win::monitor_handle(&t)
        } else {
            None
        };
        let backend = if monitor.is_some() {
            "gfxcapture"
        } else if c.backend != "gdigrab" && t.dda.is_some() {
            "ddagrab"
        } else {
            "gdigrab"
        };
        let sw = if t.is_virtual { mw / 2 * 2 } else { (c.stream_width.min(mw).max(320)) / 2 * 2 };
        let sh = ((sw as f64 * mh as f64 / mw as f64 / 2.0).round() as u32) * 2;
        let fps = if t.is_virtual && t.hz > 0 { t.hz } else { c.fps }.clamp(15, 240);
        let bits = (c.bitrate_mbps * 1_000_000.0) as u64;
        let enc = self.pick_encoder();
        // Key frame once a second (a lost frame heals within 1 s) and room for ~6 frames in the
        // rate buffer, so key frames aren't starved into a blurry "pulse".
        let gop = fps.max(15).to_string();
        let br = bits.to_string();
        let buf = (bits / fps as u64 * 6).max(300_000).to_string();
        let idx = t.dda.unwrap_or(0);

        let mut a: Vec<String> = ["-hide_banner", "-loglevel", "error", "-fflags", "nobuffer"].map(String::from).to_vec();
        let can_encode_texture = enc == "h264_nvenc" || enc == "h264_amf";
        let gpu_only = can_encode_texture && (monitor.is_some() || backend == "ddagrab" && (sw, sh) == (mw, mh));
        let dda = format!("ddagrab=output_idx={idx}:framerate={fps}:draw_mouse=1");
        if let Some(monitor) = monitor {
            let gfx = format!(
                "gfxcapture=hmonitor={monitor}:max_framerate={fps}:width={sw}:height={sh}:resize_mode=scale,fps={fps}"
            );
            a.extend(["-f".into(), "lavfi".into(), "-i".into(), gfx]);
            if !gpu_only {
                a.extend(["-vf".into(), "hwdownload,format=bgra,format=yuv420p".into()]);
            }
        } else if gpu_only {
            // Zero-copy: frames stay on the GPU from capture straight into the hardware encoder.
            a.extend(["-f", "lavfi", "-i", &dda].map(String::from));
        } else if backend == "ddagrab" {
            a.extend(["-f".into(), "lavfi".into(), "-i".into(), dda.clone(), "-vf".into(),
                      format!("hwdownload,format=bgra,scale={sw}:{sh}:flags=fast_bilinear,format=yuv420p")]);
        } else {
            a.extend(["-f".into(), "gdigrab".into(), "-framerate".into(), fps.to_string(), "-offset_x".into(),
                      t.x.to_string(), "-offset_y".into(), t.y.to_string(), "-video_size".into(), format!("{mw}x{mh}"),
                      "-draw_mouse".into(), "1".into(), "-i".into(), "desktop".into(), "-vf".into(),
                      format!("scale={sw}:{sh}:flags=fast_bilinear,format=yuv420p")]);
        }
        a.push("-an".into());
        // Baseline profile = no frame reordering, so phone decoders output each frame immediately.
        let e: Vec<&str> = match enc.as_str() {
            "h264_nvenc" => vec!["-c:v", "h264_nvenc", "-preset", "p1", "-tune", "ull", "-profile:v", "baseline", "-rc",
                                 "cbr", "-b:v", &br, "-maxrate", &br, "-bufsize", &buf, "-g", &gop, "-bf", "0",
                                 "-delay", "0", "-rc-lookahead", "0", "-zerolatency", "1", "-forced-idr", "1"],
            "h264_amf" => vec!["-c:v", "h264_amf", "-usage", "ultralowlatency", "-quality", "speed", "-profile:v",
                               "constrained_baseline", "-rc", "cbr", "-b:v", &br, "-g", &gop, "-bf", "0"],
            "h264_qsv" => vec!["-c:v", "h264_qsv", "-preset", "veryfast", "-profile:v", "baseline", "-look_ahead",
                               "0", "-async_depth", "1", "-b:v", &br, "-g", &gop, "-bf", "0"],
            _ => vec!["-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-profile:v", "baseline",
                      "-b:v", &br, "-maxrate", &br, "-bufsize", &buf, "-g", &gop, "-x264-params", "repeat-headers=1"],
        };
        a.extend(e.into_iter().map(String::from));
        a.extend(["-fps_mode".into(), "passthrough".into(), "-bsf:v".into(), "dump_extra=freq=keyframe".into(), "-f".into(), "rtp".into(),
                  "-payload_type".into(), "96".into(),
                  format!("rtp://127.0.0.1:{RTP_PORT}?pkt_size=32000&rtcpport={}", RTP_PORT + 1)]);

        *self.geom.lock().unwrap() = Some((sw, sh));
        self.push_settings(); // tells the phone the video size before the first frame
        match Pipeline::start(self.clone(), &self.ffmpeg, &a, monitor.is_some()) {
            Ok(p) => {
                *self.pipe.lock().unwrap() = Some(p);
                let what = if t.is_virtual { "virtual screen".to_string() } else { format!("monitor {}", t.name.trim_start_matches(r"\\.\")) };
                self.log(format!("Streaming {what} ({mw}x{mh}) as {sw}x{sh} @ {fps} fps, {} Mbit/s, {backend}, {enc}, {}",
                                 c.bitrate_mbps, if gpu_only { "GPU zero-copy" } else { "CPU conversion" }));
                *self.info.lock().unwrap() = Some(StreamInfo { what, size: (sw, sh), fps, encoder: enc, gpu_only });
            }
            Err(e) => {
                self.log(format!("Could not start capture: {e}"));
                *self.capture_retry_at.lock().unwrap() = Some(Instant::now() + Duration::from_secs(2));
            }
        }
    }

    fn watch_capture(self: Arc<Self>) {
        while !self.shutting_down.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(400));
            let _guard = self.stream_lock.lock().unwrap();
            if self.shutting_down.load(Ordering::Relaxed) || !self.connected() {
                continue;
            }
            let retry = self.capture_retry_at.lock().unwrap().is_some_and(|at| Instant::now() >= at);
            let failure = if retry {
                Some(("could not start".into(), false))
            } else {
                self.pipe.lock().unwrap().as_ref().and_then(|pipe| {
                    let reason = pipe.failure()?;
                    Some((reason, pipe.gfxcapture && pipe.last_frame.lock().unwrap().is_none()))
                })
            };
            if let Some((reason, fallback)) = failure {
                if fallback {
                    self.gfxcapture_failed.store(true, Ordering::Relaxed);
                    self.log("Windows Graphics Capture produced no frames. Using the legacy capture backend for this connection");
                }
                self.log(format!("Capture {reason}. Restarting capture on the existing USB connection"));
                self.start_stream_locked();
            }
        }
    }

    pub fn stop_stream(&self) {
        *self.capture_retry_at.lock().unwrap() = None;
        if let Some(p) = self.pipe.lock().unwrap().take() {
            p.stop();
        }
        *self.info.lock().unwrap() = None;
    }

    // ------------------------------------------------------------- audio
    pub fn start_audio(self: &Arc<Self>) {
        self.stop_audio();
        if !self.cfg().audio || !self.connected() {
            self.push_settings();
            return;
        }
        match crate::audio::start(self.clone()) {
            Ok((h, rate)) => {
                *self.audio_rate.lock().unwrap() = rate;
                *self.audio.lock().unwrap() = Some(h);
                self.push_settings(); // tells the phone the audio format
                self.log(format!("Audio: streaming PC sound ({rate} Hz)"));
            }
            Err(e) => self.log(format!("Audio off: {e}")),
        }
    }

    pub fn stop_audio(&self) {
        *self.audio_rate.lock().unwrap() = 0;
        if let Some(h) = self.audio.lock().unwrap().take() {
            h.stop();
        }
    }

    pub fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::Relaxed);
        {
            let _guard = self.stream_lock.lock().unwrap();
            if let Some(writer) = self.writer.lock().unwrap().take() {
                let _ = writer.socket.shutdown(std::net::Shutdown::Both);
            }
            self.stop_stream();
            self.stop_audio();
        }
        self.restore_displays();
    }
}

pub struct AudioHandle {
    pub stop: std::sync::mpsc::Sender<()>,
}

impl AudioHandle {
    fn stop(self) {
        let _ = self.stop.send(());
    }
}

// ------------------------------------------------------------- pipeline
struct AuQueue {
    q: Mutex<VecDeque<Vec<u8>>>,
    cv: Condvar,
}

pub fn has_key(au: &[u8]) -> bool {
    let n = au.len().saturating_sub(4).min(300);
    let mut i = 0;
    while i < n {
        if au[i] == 0 && au[i + 1] == 0 && au[i + 2] == 1 {
            let t = au[i + 3] & 0x1f;
            if t == 5 || t == 7 {
                return true;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    false
}

struct Pipeline {
    child: Mutex<Child>,
    alive: Arc<AtomicBool>,
    last_frame: Arc<Mutex<Option<Instant>>>,
    started_at: Instant,
    gfxcapture: bool,
    threads: Vec<thread::JoinHandle<()>>,
}

impl Pipeline {
    fn start(core: Arc<Core>, ffmpeg: &PathBuf, args: &[String], gfxcapture: bool) -> std::io::Result<Pipeline> {
        // ffmpeg sends RTP over loopback UDP: the marker bit says exactly when a frame is complete,
        // so each frame is forwarded the instant it's encoded (no 1-frame wait).
        let rtp = UdpSocket::bind(("127.0.0.1", RTP_PORT))?;
        win::set_recv_buffer(&rtp, 8 << 20);
        rtp.set_read_timeout(Some(Duration::from_millis(300)))?;
        let rtcp = UdpSocket::bind(("127.0.0.1", RTP_PORT + 1))?; // absorbs RTCP reports
        let mut child = Command::new(ffmpeg).args(args)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped())
            .creation_flags(NO_WINDOW).spawn()?;
        let alive = Arc::new(AtomicBool::new(true));
        let queue = Arc::new(AuQueue { q: Mutex::new(VecDeque::new()), cv: Condvar::new() });
        let mut threads = Vec::new();
        let started_at = Instant::now();
        let last_frame = Arc::new(Mutex::new(None));

        if let Some(err) = child.stderr.take() {
            let c = core.clone();
            threads.push(thread::spawn(move || {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    c.log(format!("ffmpeg: {line}"));
                }
            }));
        }
        {
            let (alive, queue, core) = (alive.clone(), queue.clone(), core.clone());
            let last_frame = last_frame.clone();
            threads.push(thread::spawn(move || {
                let _keep = rtcp;
                rtp_loop(&rtp, &alive, &queue, &core, &last_frame);
            }));
        }
        {
            let (alive, queue, core) = (alive.clone(), queue.clone(), core.clone());
            threads.push(thread::spawn(move || {
                while alive.load(Ordering::Relaxed) {
                    let au = {
                        let mut q = queue.q.lock().unwrap();
                        while q.is_empty() && alive.load(Ordering::Relaxed) {
                            q = queue.cv.wait_timeout(q, Duration::from_millis(300)).unwrap().0;
                        }
                        q.pop_front()
                    };
                    if let Some(au) = au {
                        let t = Instant::now();
                        if !core.send_packet(1, &au) {
                            break;
                        }
                        core.send_max_us.fetch_max(t.elapsed().as_micros() as u64, Ordering::Relaxed);
                        core.frames.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }));
        }
        Ok(Pipeline { child: Mutex::new(child), alive, last_frame, started_at, gfxcapture, threads })
    }

    fn failure(&self) -> Option<String> {
        if self.started_at.elapsed() < Duration::from_secs(2) {
            return None;
        }
        match self.child.lock().unwrap().try_wait() {
            Ok(Some(status)) => Some(format!("exited ({status})")),
            Err(e) => Some(format!("status check failed ({e})")),
            Ok(None) => {
                let deadline = Duration::from_secs(3);
                match *self.last_frame.lock().unwrap() {
                    None if self.started_at.elapsed() > deadline => Some("produced no video for 3 seconds".into()),
                    // Windows Graphics Capture can stop emitting frames on an unchanged desktop.
                    Some(last) if !self.gfxcapture && last.elapsed() > deadline => Some("stalled for 3 seconds".into()),
                    _ => None,
                }
            }
        }
    }

    fn stop(self) {
        self.alive.store(false, Ordering::SeqCst);
        {
            let mut c = self.child.lock().unwrap();
            let _ = c.kill();
            let _ = c.wait();
        }
        for t in self.threads {
            let _ = t.join(); // releases the UDP ports before the next start
        }
    }
}

/// RTP (RFC 6184) -> Annex-B access units. Handles single NAL, STAP-A and FU-A.
fn rtp_loop(sock: &UdpSocket, alive: &AtomicBool, queue: &AuQueue, core: &Core, last_frame: &Mutex<Option<Instant>>) {
    const SC: [u8; 4] = [0, 0, 0, 1];
    let mut pkt = vec![0u8; 65536];
    let mut au: Vec<u8> = Vec::with_capacity(1 << 20);
    let mut last_seq: Option<u16> = None;
    let mut broken = false;
    let mut skip_until_key = false;
    let mut previous_frame = None::<Instant>;
    while alive.load(Ordering::Relaxed) {
        let Ok(n) = sock.recv(&mut pkt) else { continue };
        if n < 13 {
            continue;
        }
        let p = &pkt[..n];
        let b0 = p[0];
        let mut off = 12 + 4 * (b0 & 0x0f) as usize;
        if b0 & 0x10 != 0 {
            if n < off + 4 {
                continue;
            }
            off += 4 + 4 * u16::from_be_bytes([p[off + 2], p[off + 3]]) as usize;
        }
        let end = if b0 & 0x20 != 0 { n.saturating_sub(p[n - 1] as usize) } else { n };
        if off >= end {
            continue;
        }
        let seq = u16::from_be_bytes([p[2], p[3]]);
        if last_seq.is_some_and(|l| seq != l.wrapping_add(1)) {
            broken = true; // lost a packet: this frame is damaged
        }
        last_seq = Some(seq);
        let pl = &p[off..end];
        let t = pl[0] & 0x1f;
        match t {
            1..=23 => {
                au.extend_from_slice(&SC);
                au.extend_from_slice(pl);
            }
            24 => {
                let mut i = 1;
                while i + 2 <= pl.len() {
                    let len = u16::from_be_bytes([pl[i], pl[i + 1]]) as usize;
                    i += 2;
                    if i + len > pl.len() {
                        break;
                    }
                    au.extend_from_slice(&SC);
                    au.extend_from_slice(&pl[i..i + len]);
                    i += len;
                }
            }
            28 if pl.len() >= 2 => {
                if pl[1] & 0x80 != 0 {
                    au.extend_from_slice(&SC);
                    au.push((pl[0] & 0xe0) | (pl[1] & 0x1f));
                }
                au.extend_from_slice(&pl[2..]);
            }
            _ => {}
        }
        if p[1] & 0x80 != 0 {
            // marker bit: frame complete
            if broken {
                skip_until_key = true;
                broken = false;
            } else if !au.is_empty() {
                let now = Instant::now();
                *last_frame.lock().unwrap() = Some(now);
                if let Some(previous) = previous_frame.replace(now) {
                    core.capture_max_us.fetch_max(now.duration_since(previous).as_micros() as u64, Ordering::Relaxed);
                }
                let key = has_key(&au);
                if skip_until_key && !key {
                    au.clear();
                    continue;
                }
                skip_until_key = false;
                let mut q = queue.q.lock().unwrap();
                if q.len() >= MAX_BACKLOG {
                    // USB/phone stuck for a while: drop the backlog and resume on the next key frame
                    core.pc_drops.fetch_add(q.len() as u64 + u64::from(!key), Ordering::Relaxed);
                    q.clear();
                    if !key {
                        skip_until_key = true;
                        au.clear();
                        continue;
                    }
                }
                q.push_back(std::mem::take(&mut au));
                queue.cv.notify_one();
            }
            au.clear();
        }
    }
}

impl PacketWriter {
    fn send(&mut self, typ: u8, payload: &[u8]) -> bool {
        self.packet.clear();
        // Send the tail first so both transports can drain concurrently.
        let mut end = payload.len();
        if typ == 1 && end >= 32768 && let Some(link) = self.wifi.as_mut() {
            let split = end - end / 4;
            if link.write_all(&payload[split..]).is_ok() {
                end = split;
            } else {
                self.wifi = None;
            }
        }
        self.packet.push(if end == payload.len() { typ } else { 3 });
        self.packet.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        self.packet.extend_from_slice(&payload[..end]);
        if self.socket.write_all(&self.packet).is_err() {
            // A partial packet makes the byte stream unusable. Wake the reader to reconnect.
            let _ = self.socket.shutdown(std::net::Shutdown::Both);
            return false;
        }
        true
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;
    use std::io::Read;
    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let tx = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let rx = l.accept().unwrap().0;
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        (tx, rx)
    }
    #[test]
    fn split_and_failover() {
        let (socket, mut usb) = pair();
        let (wifi, mut radio) = pair();
        let mut writer = PacketWriter { socket, wifi: Some(wifi), packet: Vec::new() };
        let bytes: Vec<_> = (0..40003).map(|i| i as u8).collect();
        for (kind, expected) in [(2, 2), (1, 3), (1, 1)] {
            assert!(writer.send(kind, &bytes));
            let mut header = [0u8; 5];
            usb.read_exact(&mut header).unwrap();
            assert_eq!(header[0], expected);
            assert_eq!(u32::from_be_bytes(header[1..].try_into().unwrap()) as usize, bytes.len());
            let mut received = vec![0; bytes.len()];
            if expected == 3 {
                let cut = bytes.len() - bytes.len()/4;
                usb.read_exact(&mut received[..cut]).unwrap();
                radio.read_exact(&mut received[cut..]).unwrap();
                writer.wifi.as_ref().unwrap().shutdown(std::net::Shutdown::Both).unwrap();
            } else {
                usb.read_exact(&mut received).unwrap();
            }
            assert_eq!(received, bytes);
        }
    }
}
