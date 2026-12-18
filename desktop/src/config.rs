use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct Config {
    // live viewer settings (sent to the phone instantly)
    pub lens_mm: f32,
    pub ppi: f32,
    pub ipd_trim: f32,
    pub scale: f32,
    pub zoom_x: f32,
    pub zoom_y: f32,
    pub rot: f32,
    pub h_off: f32,
    pub v_off: f32,
    pub converge: f32,
    pub k1: f32,
    pub k2: f32,
    pub brightness: f32,
    pub volume: f32,
    pub stereo: bool,
    pub native_render: bool,
    pub head_tracking: bool,
    pub gyro_x: f32,
    pub gyro_y: f32,
    pub sharpness: f32,
    pub reading_zoom: f32,
    pub flip_h: bool,
    pub flip_v: bool,
    /// 0 = whole picture, 1 = fill height, 2 = fill eye
    pub fit: i32,
    // stream (restart needed)
    pub fps: u32,
    pub bitrate_mbps: f32,
    pub stream_width: u32,
    pub encoder: String,
    pub backend: String,
    pub monitor: usize,
    pub auto: bool,
    pub audio: bool,
    pub output: u8,
    pub bond: bool,
    // screen
    pub display_mode: String,
    pub virtual_res: String,
    pub virtual_hz: u32,
    // bookkeeping: bundled APK hash installed per phone serial
    pub installed: HashMap<String, String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            lens_mm: 63.0, ppi: 0.0, ipd_trim: 0.0, scale: 1.0, zoom_x: 1.0, zoom_y: 1.0, rot: 0.0,
            h_off: 0.0, v_off: 0.0, converge: 0.0, k1: 0.0, k2: 0.0, brightness: 1.0, volume: 1.0,
            stereo: true, native_render: true, flip_h: false, flip_v: false, fit: 0,
            sharpness: 0.45, head_tracking: true, gyro_x: 1.0, gyro_y: 1.0, reading_zoom: 1.6,
            fps: 60, bitrate_mbps: 25.0, stream_width: 1920, encoder: "auto".into(), backend: "auto".into(),
            monitor: 0, auto: true, audio: true, output: 0, bond: false,
            display_mode: "mirror".into(), virtual_res: "auto".into(), virtual_hz: 0,
            installed: HashMap::new(),
        }
    }
}

impl Config {
    /// Everything except the live viewer values — used to detect "needs stream restart".
    pub fn live_key(&self) -> String {
        format!("{:?}{:?}",
                (self.lens_mm, self.ppi, self.ipd_trim, self.scale, self.zoom_x, self.zoom_y, self.rot, self.h_off, self.v_off),
                (self.converge, self.k1, self.k2, self.brightness, self.volume, self.stereo, self.flip_h, self.flip_v, self.fit, self.native_render, self.head_tracking, (self.reading_zoom, self.sharpness, self.output, self.bond, self.gyro_x, self.gyro_y)))
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let d = base.join("GOLAGOL");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn load() -> Config {
    std::fs::read_to_string(data_dir().join("config.json")).ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save(c: &Config) {
    if let Ok(s) = serde_json::to_string_pretty(c) {
        let _ = std::fs::write(data_dir().join("config.json"), s);
    }
}
