//! Windows display helpers (port of the tested pc/displays.py):
//! list displays with their ddagrab output index, extend / phone-only switching with a saved
//! layout that can always be restored, plus a few small Win32 bits (DPI, hotkey, socket buffer).

use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::path::PathBuf;

#[repr(C)]
#[derive(Clone, Copy)]
struct DisplayDeviceW {
    cb: u32,
    device_name: [u16; 32],
    device_string: [u16; 128],
    state_flags: u32,
    device_id: [u16; 128],
    device_key: [u16; 128],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DevModeW {
    device_name: [u16; 32],
    spec_version: u16,
    driver_version: u16,
    size: u16,
    driver_extra: u16,
    fields: u32,
    position_x: i32,
    position_y: i32,
    display_orientation: u32,
    display_fixed_output: u32,
    color: i16,
    duplex: i16,
    y_resolution: i16,
    tt_option: i16,
    collate: i16,
    form_name: [u16; 32],
    log_pixels: u16,
    bits_per_pel: u32,
    pels_width: u32,
    pels_height: u32,
    display_flags: u32,
    display_frequency: u32,
    icm_method: u32,
    icm_intent: u32,
    media_type: u32,
    dither_type: u32,
    reserved1: u32,
    reserved2: u32,
    panning_width: u32,
    panning_height: u32,
}
const _: () = assert!(std::mem::size_of::<DevModeW>() == 220);

impl DevModeW {
    fn new() -> Self {
        // SAFETY: plain-old-data struct, all-zero is a valid value.
        let mut d: Self = unsafe { std::mem::zeroed() };
        d.size = std::mem::size_of::<Self>() as u16;
        d
    }
}

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

#[repr(C)]
struct OutputDesc {
    device_name: [u16; 32],
    rect: [i32; 4],
    attached: i32,
    rotation: u32,
    monitor: *mut c_void,
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

// Plain import libraries (bundled with the Rust GNU toolchain). raw-dylib imports were left
// unbound by the GNU linker and crashed the exe at startup.
#[link(name = "user32")]
unsafe extern "system" {
    fn MonitorFromPoint(point: Point, flags: u32) -> *mut c_void;
    fn EnumDisplayDevicesW(dev: *const u16, i: u32, dd: *mut DisplayDeviceW, flags: u32) -> i32;
    fn EnumDisplaySettingsW(name: *const u16, mode: u32, dm: *mut DevModeW) -> i32;
    fn ChangeDisplaySettingsExW(name: *const u16, dm: *const DevModeW, hwnd: *mut c_void, flags: u32,
                                lparam: *mut c_void) -> i32;
    fn GetDisplayConfigBufferSizes(flags: u32, np: *mut u32, nm: *mut u32) -> i32;
    fn QueryDisplayConfig(flags: u32, np: *mut u32, paths: *mut u8, nm: *mut u32, modes: *mut u8,
                          topo: *mut c_void) -> i32;
    fn SetDisplayConfig(np: u32, paths: *const u8, nm: u32, modes: *const u8, flags: u32) -> i32;
    fn RegisterHotKey(hwnd: *mut c_void, id: i32, mods: u32, vk: u32) -> i32;
    fn GetMessageW(msg: *mut u8, hwnd: *mut c_void, min: u32, max: u32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *const c_void;
    fn CreateJobObjectW(attr: *mut c_void, name: *const u16) -> *mut c_void;
    fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const u8, len: u32) -> i32;
    fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
}

/// Puts GOLAGOL in a job that Windows kills as a whole when GOLAGOL exits (even on a crash or
/// "End task"), so ffmpeg and adb never keep running in the background on their own.
pub fn kill_children_on_exit() {
    unsafe {
        let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        if job.is_null() {
            return;
        }
        // JOBOBJECT_EXTENDED_LIMIT_INFORMATION (144 bytes); LimitFlags is at offset 16.
        let mut info = [0u8; 144];
        info[16..20].copy_from_slice(&0x2000u32.to_le_bytes()); // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if SetInformationJobObject(job, 9, info.as_ptr(), info.len() as u32) != 0 {
            AssignProcessToJobObject(job, GetCurrentProcess());
        }
        // The job handle stays open for the life of the process on purpose.
    }
}

/// dxgi.dll has no import library in the toolchain, so it is loaded at runtime.
unsafe fn create_dxgi_factory1(riid: *const Guid, out: *mut *mut c_void) -> i32 {
    type Create = unsafe extern "system" fn(*const Guid, *mut *mut c_void) -> i32;
    unsafe {
        let m = LoadLibraryW(wide("dxgi.dll").as_ptr());
        if m.is_null() {
            return -1;
        }
        let f = GetProcAddress(m, b"CreateDXGIFactory1\0".as_ptr());
        if f.is_null() {
            return -1;
        }
        std::mem::transmute::<*const c_void, Create>(f)(riid, out)
    }
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    fn setsockopt(s: usize, level: i32, name: i32, val: *const i32, len: i32) -> i32;
}

const ATTACHED: u32 = 0x1;
const PRIMARY: u32 = 0x4;
const ENUM_CURRENT: u32 = 0xFFFF_FFFF;
const DM_POSITION: u32 = 0x20;
const DM_PELSWIDTH: u32 = 0x80000;
const DM_PELSHEIGHT: u32 = 0x100000;
const DM_FREQ: u32 = 0x400000;
const CDS_UPDATEREGISTRY: u32 = 0x1;
const CDS_SET_PRIMARY: u32 = 0x10;
const CDS_NORESET: u32 = 0x1000_0000;
const QDC_ONLY_ACTIVE_PATHS: u32 = 0x2;
const SDC_TOPOLOGY_EXTEND: u32 = 0x4;
const SDC_USE_SUPPLIED: u32 = 0x20;
const SDC_APPLY: u32 = 0x80;
const SDC_SAVE_DB: u32 = 0x200;
const SDC_ALLOW_CHANGES: u32 = 0x400;
const PATH_SIZE: usize = 72;
const MODE_SIZE: usize = 64;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

/// Bigger UDP receive buffer so key frames (many RTP packets at once) are never dropped.
pub fn set_recv_buffer(sock: &std::net::UdpSocket, bytes: i32) {
    use std::os::windows::io::AsRawSocket;
    unsafe { setsockopt(sock.as_raw_socket() as usize, 0xFFFF, 0x1002, &bytes, 4) };
}

/// Blocks forever, calling `on_press` for every Ctrl+Alt+Backspace. Returns false if taken.
pub fn hotkey_loop(on_press: impl Fn()) -> bool {
    unsafe {
        if RegisterHotKey(std::ptr::null_mut(), 1, 0x0001 | 0x0002 | 0x4000, 0x08) == 0 {
            return false;
        }
        let mut msg = [0u8; 64];
        while GetMessageW(msg.as_mut_ptr(), std::ptr::null_mut(), 0, 0) > 0 {
            if u32::from_le_bytes([msg[8], msg[9], msg[10], msg[11]]) == 0x0312 {
                on_press();
            }
        }
    }
    true
}

// ------------------------------------------------------------------ DXGI output order
unsafe fn vfn(obj: *mut c_void, idx: usize) -> *const c_void {
    unsafe {
        let vtbl = *(obj as *const *const *const c_void);
        *vtbl.add(idx)
    }
}

/// Device names in the order ffmpeg's ddagrab numbers them (outputs of the default adapter).
pub fn dda_outputs() -> Vec<String> {
    type Enum = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
    type Desc = unsafe extern "system" fn(*mut c_void, *mut OutputDesc) -> i32;
    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    let mut names = Vec::new();
    let iid = Guid(0x770aae78, 0xf26f, 0x4dba, [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87]);
    unsafe {
        let mut factory: *mut c_void = std::ptr::null_mut();
        if create_dxgi_factory1(&iid, &mut factory) != 0 || factory.is_null() {
            return names;
        }
        let release = |o: *mut c_void| {
            let f: Release = std::mem::transmute(vfn(o, 2));
            f(o);
        };
        let mut adapter: *mut c_void = std::ptr::null_mut();
        let enum_adapters: Enum = std::mem::transmute(vfn(factory, 12)); // EnumAdapters1
        if enum_adapters(factory, 0, &mut adapter) == 0 && !adapter.is_null() {
            let enum_outputs: Enum = std::mem::transmute(vfn(adapter, 7));
            let mut i = 0;
            loop {
                let mut out: *mut c_void = std::ptr::null_mut();
                if enum_outputs(adapter, i, &mut out) != 0 || out.is_null() {
                    break;
                }
                let mut d: OutputDesc = std::mem::zeroed();
                let get_desc: Desc = std::mem::transmute(vfn(out, 7));
                get_desc(out, &mut d);
                names.push(from_wide(&d.device_name));
                release(out);
                i += 1;
            }
            release(adapter);
        }
        release(factory);
    }
    names
}

// ------------------------------------------------------------------ listing
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Display {
    pub name: String,
    #[serde(rename = "virtual")]
    pub is_virtual: bool,
    pub attached: bool,
    pub primary: bool,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub hz: u32,
    pub dda: Option<usize>,
}

pub fn monitor_handle(display: &Display) -> Option<usize> {
    let point = Point {
        x: display.x + (display.w / 2) as i32,
        y: display.y + (display.h / 2) as i32,
    };
    let monitor = unsafe { MonitorFromPoint(point, 0) };
    (!monitor.is_null()).then_some(monitor as usize)
}

fn devices() -> Vec<DisplayDeviceW> {
    let mut v = Vec::new();
    for i in 0.. {
        let mut d: DisplayDeviceW = unsafe { std::mem::zeroed() };
        d.cb = std::mem::size_of::<DisplayDeviceW>() as u32;
        if unsafe { EnumDisplayDevicesW(std::ptr::null(), i, &mut d, 0) } == 0 {
            break;
        }
        v.push(d);
    }
    v
}

fn current_mode(name: &str) -> Option<DevModeW> {
    let mut dm = DevModeW::new();
    let n = wide(name);
    (unsafe { EnumDisplaySettingsW(n.as_ptr(), ENUM_CURRENT, &mut dm) } != 0).then_some(dm)
}

/// Attached displays plus the virtual one — attached first, primary first.
pub fn list_displays() -> Vec<Display> {
    let dda = dda_outputs();
    let mut res = Vec::new();
    for d in devices() {
        let name = from_wide(&d.device_name);
        let is_virtual = from_wide(&d.device_string).contains("Virtual Display");
        let attached = d.state_flags & ATTACHED != 0;
        if !attached && !is_virtual {
            continue;
        }
        let dm = if attached { current_mode(&name) } else { None };
        res.push(Display {
            dda: dda.iter().position(|n| *n == name),
            is_virtual,
            attached,
            primary: d.state_flags & PRIMARY != 0,
            x: dm.map_or(0, |m| m.position_x),
            y: dm.map_or(0, |m| m.position_y),
            w: dm.map_or(0, |m| m.pels_width),
            h: dm.map_or(0, |m| m.pels_height),
            hz: dm.map_or(0, |m| m.display_frequency),
            name,
        });
    }
    res.sort_by_key(|m| (!m.attached, !m.primary, m.x, m.y));
    res
}

pub fn virtual_display() -> Option<Display> {
    list_displays().into_iter().find(|d| d.is_virtual)
}

pub fn physical_monitors() -> Vec<Display> {
    let v: Vec<_> = list_displays().into_iter().filter(|d| d.attached && !d.is_virtual).collect();
    if v.is_empty() {
        vec![Display { name: String::new(), is_virtual: false, attached: true, primary: true, x: 0, y: 0,
                       w: 1920, h: 1080, hz: 60, dda: Some(0) }]
    } else {
        v
    }
}

fn supported_modes(name: &str) -> Vec<(u32, u32, u32)> {
    let n = wide(name);
    let mut v = Vec::new();
    for i in 0.. {
        let mut dm = DevModeW::new();
        if unsafe { EnumDisplaySettingsW(n.as_ptr(), i, &mut dm) } == 0 {
            break;
        }
        v.push((dm.pels_width, dm.pels_height, dm.display_frequency));
    }
    v.sort();
    v.dedup();
    v
}

fn best_mode(name: &str, w: u32, h: u32, hz: u32) -> (u32, u32, u32) {
    let modes = supported_modes(name);
    let mut same: Vec<_> = modes.iter().copied().filter(|m| m.0 == w && m.1 == h).collect();
    if same.is_empty() {
        let area = (w * h) as i64;
        if let Some(m) = modes.iter().min_by_key(|m| ((m.0 * m.1) as i64 - area).abs()) {
            same = modes.iter().copied().filter(|x| x.0 == m.0 && x.1 == m.1).collect();
        }
    }
    same.into_iter()
        .min_by_key(|m| ((m.2 as i64 - hz as i64).abs(), -(m.2 as i64)))
        .unwrap_or((w, h, hz))
}

// ------------------------------------------------------------------ changing the layout
fn set_mode(name: &str, x: i32, y: i32, w: u32, h: u32, hz: u32, primary: bool) -> i32 {
    let mut dm = DevModeW::new();
    dm.fields = DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT | if hz > 0 { DM_FREQ } else { 0 };
    dm.position_x = x;
    dm.position_y = y;
    dm.pels_width = w;
    dm.pels_height = h;
    dm.display_frequency = hz;
    let flags = CDS_UPDATEREGISTRY | CDS_NORESET | if primary { CDS_SET_PRIMARY } else { 0 };
    let n = wide(name);
    unsafe { ChangeDisplaySettingsExW(n.as_ptr(), &dm, std::ptr::null_mut(), flags, std::ptr::null_mut()) }
}

fn detach(name: &str) -> i32 {
    set_mode(name, 0, 0, 0, 0, 0, false)
}

fn apply() -> i32 {
    unsafe { ChangeDisplaySettingsExW(std::ptr::null(), std::ptr::null(), std::ptr::null_mut(), 0, std::ptr::null_mut()) }
}

#[derive(Serialize, Deserialize, Clone)]
struct SavedConfig {
    paths: String,
    np: u32,
    modes: String,
    nm: u32,
}

#[derive(Serialize, Deserialize, Default)]
struct SavedState {
    config: Option<SavedConfig>,
    displays: Vec<Display>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).filter_map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()).collect()
}

fn query_config() -> Option<SavedConfig> {
    let (mut np, mut nm) = (0u32, 0u32);
    unsafe {
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != 0 {
            return None;
        }
        let mut paths = vec![0u8; PATH_SIZE * np as usize];
        let mut modes = vec![0u8; MODE_SIZE * nm as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(),
                              std::ptr::null_mut()) != 0 {
            return None;
        }
        paths.truncate(PATH_SIZE * np as usize);
        modes.truncate(MODE_SIZE * nm as usize);
        Some(SavedConfig { paths: hex(&paths), np, modes: hex(&modes), nm })
    }
}

fn set_config(c: &SavedConfig) -> i32 {
    let paths = unhex(&c.paths);
    let modes = unhex(&c.modes);
    if paths.len() != PATH_SIZE * c.np as usize || modes.len() != MODE_SIZE * c.nm as usize {
        return -1;
    }
    unsafe {
        SetDisplayConfig(c.np, paths.as_ptr(), c.nm, modes.as_ptr(),
                         SDC_APPLY | SDC_USE_SUPPLIED | SDC_ALLOW_CHANGES | SDC_SAVE_DB)
    }
}

pub struct Topology {
    pub state_file: PathBuf,
}

impl Topology {
    pub fn changed(&self) -> bool {
        self.state_file.exists()
    }

    fn save(&self) {
        if self.changed() {
            return; // keep the very first (original) layout
        }
        let state = SavedState {
            config: query_config(),
            displays: list_displays().into_iter().filter(|d| d.attached).collect(),
        };
        if let Ok(s) = serde_json::to_string(&state) {
            let _ = std::fs::write(&self.state_file, s);
        }
    }

    fn any_physical_on() -> bool {
        list_displays().iter().any(|d| d.attached && !d.is_virtual)
    }

    /// Virtual display to the right of the real monitors.
    pub fn extend(&self, w: u32, h: u32, hz: u32, log: &dyn Fn(String)) -> Option<Display> {
        let v = virtual_display()?;
        self.save();
        let right = list_displays().iter().filter(|d| d.attached && !d.is_virtual)
            .map(|d| d.x + d.w as i32).max().unwrap_or(0);
        let (mw, mh, mhz) = best_mode(&v.name, w, h, hz);
        let r1 = set_mode(&v.name, right, 0, mw, mh, mhz, false);
        let r2 = apply();
        log(format!("Display: extend {mw}x{mh}@{mhz} -> {r1}/{r2}"));
        virtual_display()
    }

    /// Virtual display becomes the only (primary) screen; real monitors switch off.
    pub fn phone_only(&self, w: u32, h: u32, hz: u32, log: &dyn Fn(String)) -> Option<Display> {
        let v = virtual_display()?;
        self.save();
        let (mw, mh, mhz) = best_mode(&v.name, w, h, hz);
        let r1 = set_mode(&v.name, 0, 0, mw, mh, mhz, true);
        for d in list_displays() {
            if d.attached && !d.is_virtual {
                detach(&d.name);
            }
        }
        let r2 = apply();
        log(format!("Display: phone only {mw}x{mh}@{mhz} -> {r1}/{r2}"));
        if r2 != 0 {
            self.restore(log); // could not switch: bring everything back right away
            return None;
        }
        virtual_display()
    }

    pub fn detach_virtual(&self) {
        if let Some(v) = virtual_display() {
            if v.attached && Self::any_physical_on() {
                detach(&v.name);
                apply();
            }
        }
    }

    /// Put the original layout back. Safe to call any time.
    pub fn restore(&self, log: &dyn Fn(String)) {
        if !self.changed() {
            self.detach_virtual();
            return;
        }
        let state: SavedState = std::fs::read_to_string(&self.state_file).ok()
            .and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let mut ok = state.config.as_ref().is_some_and(|c| set_config(c) == 0);
        if !ok && !state.displays.is_empty() {
            for d in &state.displays {
                set_mode(&d.name, d.x, d.y, d.w, d.h, d.hz, d.primary);
            }
            if let Some(v) = virtual_display() {
                if !state.displays.iter().any(|d| d.is_virtual) {
                    detach(&v.name);
                }
            }
            ok = apply() == 0;
        }
        if !Self::any_physical_on() {
            // Last resort: turn every display on (like Win+P -> Extend).
            unsafe { SetDisplayConfig(0, std::ptr::null(), 0, std::ptr::null(), SDC_APPLY | SDC_TOPOLOGY_EXTEND) };
            ok = false;
        }
        if Self::any_physical_on() {
            let _ = std::fs::remove_file(&self.state_file);
        }
        self.detach_virtual();
        log(format!("Display: monitor restored ({})", if ok { "exact" } else { "fallback" }));
    }
}
