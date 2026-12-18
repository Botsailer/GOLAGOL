"""GOLAGOL PC sender: streams a monitor to the phone over USB (adb reverse) and
lets you tune every viewer setting live (lens spacing, scale, offsets, distortion...).

Requires: Python 3 (tkinter included), ffmpeg on PATH, adb (Android SDK platform-tools).
"""
import ctypes
import json
import os
import queue
import shutil
import array
import socket
import struct
import subprocess
import sys
import threading
import time
import tkinter as tk
from tkinter import ttk

import displays

PORT = 7777
RTP_PORT = 7790
CFG_FILE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "golagol_pc.json")
RESTORE_FILE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "display_restore.json")
MODES = (("mirror", "Mirror my monitor"), ("extend", "Extend (phone = 2nd screen)"),
         ("phone_only", "Phone only (monitor off)"))
VIRTUAL_SIZES = ["1920x1080", "1280x720", "1600x900", "2560x1440", "3840x2160", "1920x1200",
                 "1440x1080", "1200x1080", "1080x1080"]
NOWIN = getattr(subprocess, "CREATE_NO_WINDOW", 0)

DEFAULTS = dict(
    lens_mm=63.0, ppi=0.0, ipd_trim=0.0, scale=1.0, v_off=0.0, converge=0.0,
    k1=0.0, k2=0.0, brightness=1.0, stereo=True,
    fps=60, bitrate_mbps=25, stream_width=1920, encoder="auto", backend="ddagrab",
    monitor=0, auto=True,
    rot=0.0, h_off=0.0, zoom_x=1.0, zoom_y=1.0, flip_h=False, flip_v=False, volume=1.0, audio=True,
    display_mode="mirror", virtual_res="1920x1080", virtual_hz=0,
)
LIVE_KEYS = ("lens_mm", "ppi", "ipd_trim", "scale", "v_off", "converge", "k1", "k2", "brightness", "stereo")


# ---------------------------------------------------------------- helpers
def find_adb():
    cands = []
    for env in ("ANDROID_HOME", "ANDROID_SDK_ROOT"):
        if os.environ.get(env):
            cands.append(os.path.join(os.environ[env], "platform-tools", "adb.exe"))
    cands.append(os.path.join(os.environ.get("LOCALAPPDATA", ""), "Android", "Sdk", "platform-tools", "adb.exe"))
    for c in cands:
        if os.path.isfile(c):
            return c
    return shutil.which("adb")


try:
    ctypes.windll.user32.SetProcessDPIAware()  # real pixel coordinates for capture
except Exception:
    pass


def physical_monitors():
    """Attached real monitors (primary first), each with its ddagrab index."""
    ds = [d for d in displays.list_displays() if d["attached"] and not d["virtual"]]
    return ds or [dict(name="", virtual=False, attached=True, primary=True, x=0, y=0, w=1920, h=1080, hz=60, dda=0)]


def nal_types(data, limit=300):
    out, i, n = [], 0, min(len(data) - 4, limit)
    while i < n:
        if data[i] == 0 and data[i + 1] == 0 and data[i + 2] == 1:
            out.append(data[i + 3] & 0x1F)
            i += 3
        else:
            i += 1
    return out


def has_key(au):
    t = nal_types(au)
    return 5 in t or 7 in t


# ---------------------------------------------------------------- streaming
class Pipeline:
    """One ffmpeg process -> access units -> bounded queue -> socket."""

    def __init__(self, cmd, send_packet, log):
        self.send_packet, self.log = send_packet, log
        self.q = queue.Queue(maxsize=3)
        self.skip_until_key = False
        self.alive = True
        # ffmpeg sends RTP over loopback UDP: the marker bit tells us exactly when a frame is
        # complete, so each frame is forwarded the instant it's encoded (no 1-frame wait).
        self.rtp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.rtp.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 8 << 20)
        self.rtp.bind(("127.0.0.1", RTP_PORT))
        self.rtp.settimeout(0.5)
        self.rtcp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)  # absorbs RTCP reports
        self.rtcp.bind(("127.0.0.1", RTP_PORT + 1))
        self.proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                     stderr=subprocess.PIPE, creationflags=NOWIN)
        threading.Thread(target=self._read, daemon=True).start()
        threading.Thread(target=self._send, daemon=True).start()
        threading.Thread(target=self._err, daemon=True).start()

    def stop(self):
        self.alive = False
        try:
            self.proc.kill()
            self.proc.wait(2)
        except Exception:
            pass
        for s in (self.rtp, self.rtcp):
            try:
                s.close()
            except OSError:
                pass

    def _err(self):
        for line in iter(self.proc.stderr.readline, b""):
            self.log("ffmpeg: " + line.decode(errors="replace").rstrip())

    def _emit(self, au):
        if self.skip_until_key:
            if not has_key(au):
                return
            self.skip_until_key = False
        try:
            self.q.put_nowait(au)
        except queue.Full:  # client too slow: drop backlog, resume on next key frame
            while True:
                try:
                    self.q.get_nowait()
                except queue.Empty:
                    break
            self.skip_until_key = not has_key(au)
            if not self.skip_until_key:
                self.q.put_nowait(au)

    def _read(self):
        """RTP (RFC 6184) -> Annex-B access units. Handles single NAL, STAP-A and FU-A."""
        sc = b"\x00\x00\x00\x01"
        au, last_seq, broken = bytearray(), None, False
        while self.alive:
            try:
                pkt = self.rtp.recv(65536)
            except socket.timeout:
                if self.proc.poll() is not None:
                    break
                continue
            except OSError:
                break
            if len(pkt) < 13:
                continue
            b0 = pkt[0]
            off = 12 + 4 * (b0 & 0x0F)
            if b0 & 0x10:  # header extension
                if len(pkt) < off + 4:
                    continue
                off += 4 + 4 * struct.unpack_from(">H", pkt, off + 2)[0]
            end = len(pkt) - (pkt[-1] if b0 & 0x20 else 0)
            seq = struct.unpack_from(">H", pkt, 2)[0]
            if last_seq is not None and seq != (last_seq + 1) & 0xFFFF:
                broken = True  # lost a packet: this frame is damaged
            last_seq = seq
            p = pkt[off:end]
            if p:
                t = p[0] & 0x1F
                if 1 <= t <= 23:
                    au += sc
                    au += p
                elif t == 24:  # STAP-A
                    i = 1
                    while i + 2 <= len(p):
                        n = struct.unpack_from(">H", p, i)[0]
                        i += 2
                        au += sc
                        au += p[i:i + n]
                        i += n
                elif t == 28 and len(p) >= 2:  # FU-A
                    if p[1] & 0x80:
                        au += sc
                        au.append((p[0] & 0xE0) | (p[1] & 0x1F))
                    au += p[2:]
            if pkt[1] & 0x80:  # marker: end of frame
                if broken:
                    self.skip_until_key, broken = True, False
                elif au:
                    self._emit(bytes(au))
                au = bytearray()
        if self.alive:
            self.log("capture/encoder stopped (see ffmpeg messages above)")

    def _send(self):
        while self.alive:
            try:
                au = self.q.get(timeout=0.5)
            except queue.Empty:
                continue
            if not self.send_packet(1, au):
                break


class Streamer:
    def __init__(self, cfg, log, on_phone):
        self.cfg, self.log, self.on_phone = cfg, log, on_phone
        self.conn = None
        self.phone = {}
        self.pipe = None
        self.geom = None
        self.encoder_cache = None
        self.audio_fmt = None
        self.audio_stop = None
        self.send_lock = threading.Lock()
        self.stream_lock = threading.RLock()
        self.restore_timer = None
        self.topo = displays.Topology(RESTORE_FILE, log)
        if self.topo.changed:  # last run ended while the monitor was switched: put it back
            log("Restoring your monitor layout from the last session")
        self.topo.restore()
        self.ffmpeg = shutil.which("ffmpeg")
        threading.Thread(target=self._serve, daemon=True).start()

    # -- socket
    def _serve(self):
        srv = socket.socket()
        srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        srv.bind(("127.0.0.1", PORT))
        srv.listen(2)
        while True:
            conn, _ = srv.accept()
            threading.Thread(target=self._handle, args=(conn,), daemon=True).start()

    def send_packet(self, typ, payload):
        conn = self.conn
        if conn is None:
            return False
        try:
            with self.send_lock:
                conn.sendall(struct.pack(">BI", typ, len(payload)) + payload)
            return True
        except OSError:
            return False

    def _handle(self, conn):
        try:
            conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            conn.settimeout(5)
            line = b""
            while not line.endswith(b"\n"):
                part = conn.recv(1024)
                if not part:
                    return
                line += part
            phone = json.loads(line)
            conn.settimeout(None)
        except Exception:
            conn.close()
            return
        if self.conn is not None:  # newest phone connection wins
            try:
                self.conn.close()
            except OSError:
                pass
        self.conn, self.phone = conn, phone
        self.cancel_restore()
        self.log(f"Phone connected: {phone.get('w')}x{phone.get('h')} @ {phone.get('xdpi', 0):.0f} ppi, "
                 f"{phone.get('refresh', 0):.0f} Hz")
        self.on_phone(phone)
        self.start_stream()
        self.start_audio()
        try:
            while conn.recv(1024):
                pass
        except OSError:
            pass
        if self.conn is conn:
            self.conn = None
            self.stop_stream()
            self.stop_audio()
            self.log("Phone disconnected")
            self.on_phone(None)
            self.schedule_restore()
        conn.close()

    # -- settings
    def settings_dict(self):
        s = self.cfg
        ppi = s["ppi"] or self.phone.get("xdpi", 400.0)
        d = dict(
            ipd_px=s["lens_mm"] / 25.4 * ppi + s["ipd_trim"], scale=s["scale"], v_off=s["v_off"],
            converge=s["converge"], k1=s["k1"], k2=s["k2"], brightness=s["brightness"], stereo=bool(s["stereo"]),
            rot=s["rot"], h_off=s["h_off"], zoom_x=s["zoom_x"], zoom_y=s["zoom_y"],
            flip_h=bool(s["flip_h"]), flip_v=bool(s["flip_v"]), volume=s["volume"],
            audio_rate=self.audio_fmt[0] if self.audio_fmt else 0, audio_ch=2,
        )
        if self.geom:
            d["vw"], d["vh"] = self.geom
        return d

    def push_settings(self):
        self.send_packet(0, json.dumps(self.settings_dict()).encode())

    # -- audio (WASAPI loopback of the default output device)
    def start_audio(self):
        self.stop_audio()
        if not self.cfg["audio"]:
            return
        try:
            import pyaudiowpatch as pa
        except ImportError:
            self.log("Audio off: run  pip install PyAudioWPatch  once, then restart this tool")
            return
        stop = self.audio_stop = threading.Event()
        threading.Thread(target=self._audio_loop, args=(pa, stop), daemon=True).start()

    def stop_audio(self):
        if self.audio_stop:
            self.audio_stop.set()
        self.audio_stop = None
        self.audio_fmt = None

    def _audio_loop(self, pa, stop):
        p = None
        try:
            p = pa.PyAudio()
            dev = p.get_device_info_by_index(p.get_host_api_info_by_type(pa.paWASAPI)["defaultOutputDevice"])
            if not dev.get("isLoopbackDevice"):
                for lb in p.get_loopback_device_info_generator():
                    if dev["name"] in lb["name"]:
                        dev = lb
                        break
            rate, ch = int(dev["defaultSampleRate"]), int(dev["maxInputChannels"])

            def cb(data, _frames, _t, _status):
                if stop.is_set():
                    return (None, pa.paComplete)
                if ch != 2:
                    a = array.array("h")
                    a.frombytes(data)
                    out = array.array("h", bytes(2 * 2 * (len(a) // ch)))
                    out[0::2] = a[0::ch]
                    out[1::2] = a[1 % ch::ch]
                    data = out.tobytes()
                self.send_packet(2, data)
                return (None, pa.paContinue)

            stream = p.open(format=pa.paInt16, channels=ch, rate=rate, input=True,
                            input_device_index=dev["index"], frames_per_buffer=rate // 100, stream_callback=cb)
            self.audio_fmt = (rate, 2)
            self.push_settings()  # tells the phone the audio format
            self.log(f"Audio: streaming '{dev['name']}' ({rate} Hz)")
            stop.wait()
            stream.stop_stream()
            stream.close()
        except Exception as e:
            self.log(f"Audio error: {e}")
        finally:
            if p:
                p.terminate()

    # -- encoder / pipeline
    def pick_encoder(self):
        if self.cfg["encoder"] != "auto":
            return self.cfg["encoder"]
        if self.encoder_cache:
            return self.encoder_cache
        for enc in ("h264_nvenc", "h264_amf", "h264_qsv"):
            r = subprocess.run([self.ffmpeg, "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i",
                                "color=c=black:s=640x360:r=30", "-frames:v", "5", "-c:v", enc, "-f", "null", "-"],
                               capture_output=True, creationflags=NOWIN)
            if r.returncode == 0:
                self.encoder_cache = enc
                break
        else:
            self.encoder_cache = "libx264"
        self.log(f"Encoder: {self.encoder_cache}")
        return self.encoder_cache

    # -- which screen to capture (and switching the Windows display layout for it)
    def _phone_hz(self):
        r = self.phone.get("refresh", 60) or 60
        return min((60, 72, 90, 100, 120), key=lambda x: abs(x - r))

    def _virtual_size(self):
        try:
            w, h = (int(v) for v in str(self.cfg["virtual_res"]).lower().split("x"))
            return w, h
        except ValueError:
            return 1920, 1080

    def _target(self):
        s, mode = self.cfg, self.cfg["display_mode"]
        if mode in ("extend", "phone_only"):
            v = displays.virtual_display()
            if v is None:
                self.log("Virtual display not installed - use 'Install virtual display'. Mirroring instead.")
            else:
                w, h = self._virtual_size()
                hz = int(s["virtual_hz"]) or self._phone_hz()
                physical_on = any(d["attached"] and not d["virtual"] for d in displays.list_displays())
                if mode == "phone_only":
                    ok = v["attached"] and v["primary"] and not physical_on
                else:
                    ok = v["attached"] and not v["primary"] and physical_on
                ok = ok and (v["w"], v["h"], v["hz"]) == (w, h, hz)
                if not ok:
                    if mode == "extend" and self.topo.changed and not physical_on:
                        self.topo.restore()  # leaving phone-only: monitors back first
                        time.sleep(1.0)
                    v = self.topo.phone_only(w, h, hz) if mode == "phone_only" else self.topo.extend(w, h, hz)
                    time.sleep(1.5)  # let Windows finish switching before capturing
                    v = displays.virtual_display()
                if v and v["attached"]:
                    return v
        if self.topo.changed:
            self.topo.restore()
            time.sleep(1.0)
        else:
            self.topo.detach_virtual()
        mons = physical_monitors()
        return mons[min(int(s["monitor"]), len(mons) - 1)]

    def schedule_restore(self, delay=4.0):
        """Phone gone: bring the real monitor back unless it reconnects within `delay` seconds."""
        self.cancel_restore()
        if self.topo.changed:
            self.restore_timer = threading.Timer(delay, lambda: self.conn is None and self.restore_displays())
            self.restore_timer.daemon = True
            self.restore_timer.start()

    def cancel_restore(self):
        if self.restore_timer:
            self.restore_timer.cancel()
            self.restore_timer = None

    def restore_displays(self):
        self.cancel_restore()
        with self.stream_lock:
            self.topo.restore()

    def start_stream(self):
        with self.stream_lock:
            self._start_stream()

    def _start_stream(self):
        self.stop_stream()
        if not self.ffmpeg:
            self.log("ffmpeg not found on PATH")
            return
        s = self.cfg
        t = self._target()
        mx, my, mw, mh, idx = t["x"], t["y"], t["w"], t["h"], t["dda"]
        backend = s["backend"] if idx is not None else "gdigrab"
        sw = max(320, min(int(s["stream_width"]), mw)) // 2 * 2
        if t["virtual"]:
            sw = mw // 2 * 2  # the virtual screen is already sized for the phone
        sh = round(sw * mh / mw / 2) * 2
        fps = int(t["hz"]) if (s["auto"] or t["virtual"]) and t["hz"] else int(s["fps"])
        bits = int(s["bitrate_mbps"] * 1_000_000)
        enc = self.pick_encoder()
        gop = str(max(15, fps // 2))
        br, buf = str(bits), str(max(bits // fps * 2, 100_000))

        cmd = [self.ffmpeg, "-hide_banner", "-loglevel", "error", "-fflags", "nobuffer"]
        gpu_only = backend == "ddagrab" and enc in ("h264_nvenc", "h264_amf") and (sw, sh) == (mw, mh)
        if gpu_only:
            # Zero-copy: frames stay on the GPU from capture straight into the hardware encoder.
            cmd += ["-f", "lavfi", "-i", f"ddagrab=output_idx={idx}:framerate={fps}:draw_mouse=1"]
        elif backend == "ddagrab":
            cmd += ["-f", "lavfi", "-i", f"ddagrab=output_idx={idx}:framerate={fps}:draw_mouse=1",
                    "-vf", f"hwdownload,format=bgra,scale={sw}:{sh}:flags=fast_bilinear,format=yuv420p"]
        else:
            cmd += ["-f", "gdigrab", "-framerate", str(fps), "-offset_x", str(mx), "-offset_y", str(my),
                    "-video_size", f"{mw}x{mh}", "-draw_mouse", "1", "-i", "desktop",
                    "-vf", f"scale={sw}:{sh}:flags=fast_bilinear,format=yuv420p"]
        cmd += ["-an"]
        # Baseline profile = no frame reordering, so phone decoders output each frame immediately.
        if enc == "h264_nvenc":
            cmd += ["-c:v", enc, "-preset", "p1", "-tune", "ull", "-profile:v", "baseline", "-rc", "cbr",
                    "-b:v", br, "-maxrate", br, "-bufsize", buf, "-g", gop, "-bf", "0", "-delay", "0",
                    "-rc-lookahead", "0", "-zerolatency", "1", "-forced-idr", "1"]
        elif enc == "h264_amf":
            cmd += ["-c:v", enc, "-usage", "ultralowlatency", "-quality", "speed", "-profile:v",
                    "constrained_baseline", "-rc", "cbr", "-b:v", br, "-g", gop, "-bf", "0"]
        elif enc == "h264_qsv":
            cmd += ["-c:v", enc, "-preset", "veryfast", "-profile:v", "baseline", "-look_ahead", "0",
                    "-async_depth", "1", "-b:v", br, "-g", gop, "-bf", "0"]
        else:
            cmd += ["-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-profile:v", "baseline",
                    "-b:v", br, "-maxrate", br, "-bufsize", buf, "-g", gop, "-x264-params", "repeat-headers=1"]
        cmd += ["-bsf:v", "dump_extra=freq=keyframe", "-f", "rtp", "-payload_type", "96",
                f"rtp://127.0.0.1:{RTP_PORT}?pkt_size=32000&rtcpport={RTP_PORT + 1}"]

        self.geom = (sw, sh)
        self.push_settings()  # tells the phone the video size before the first frame
        self.pipe = Pipeline(cmd, self.send_packet, self.log)
        what = "virtual screen" if t["virtual"] else f"monitor {t['name'][-8:].strip(chr(92) + '.')}"
        self.log(f"Streaming {what} ({mw}x{mh}) as {sw}x{sh} @ {fps} fps, {s['bitrate_mbps']} Mbit/s, "
                 f"{enc}, {'GPU zero-copy' if gpu_only else 'CPU resize'}")

    def stop_stream(self):
        if self.pipe:
            self.pipe.stop()
            self.pipe = None

    # -- auto adjust from the phone's real display metrics
    def auto_adjust(self, reset=True):
        """reset=True also clears manual tweaks; on-connect auto keeps your saved tweaks."""
        p = self.phone
        if not p:
            return
        c = self.cfg
        if reset:
            c.update(ppi=0.0, ipd_trim=0.0, scale=1.0, v_off=0.0, h_off=0.0, converge=0.0,
                     zoom_x=1.0, zoom_y=1.0, rot=0.0, k1=0.0, k2=0.0)
        if c["display_mode"] == "mirror":
            mons = physical_monitors()
            m = mons[min(int(c["monitor"]), len(mons) - 1)]
            mw, hz = m["w"], m["hz"]
        else:
            mw, hz = self._virtual_size()[0], self._phone_hz()
        # Native resolution keeps the whole pipeline on the GPU (no CPU resize); the phone scales.
        c["stream_width"] = int(mw)
        # Capturing at the screen's own refresh rate gives the most even frame pacing.
        c["fps"] = int(min(144, max(30, hz)))


# ---------------------------------------------------------------- GUI
SLIDERS = [
    ("lens_mm", "Gap between lenses (mm)", 40, 80, 0.5),
    ("volume", "Phone volume", 0, 1, 0.01),
    ("ipd_trim", "Spacing fine-tune (px)", -300, 300, 1),
    ("ppi", "Phone pixels/inch (0 = auto)", 0, 800, 1),
    ("scale", "Zoom", 0.3, 2.5, 0.01),
    ("zoom_x", "Stretch width", 0.5, 1.5, 0.01),
    ("zoom_y", "Stretch height", 0.5, 1.5, 0.01),
    ("rot", "Rotation (degrees)", -180, 180, 0.5),
    ("h_off", "Horizontal shift (px)", -400, 400, 1),
    ("v_off", "Vertical shift (px)", -400, 400, 1),
    ("converge", "Convergence (px)", -150, 150, 1),
    ("k1", "Lens distortion k1", -0.6, 0.6, 0.005),
    ("k2", "Lens distortion k2", -0.6, 0.6, 0.005),
    ("brightness", "Brightness", 0.3, 1.5, 0.01),
]


class App:
    def __init__(self):
        self.cfg = dict(DEFAULTS)
        try:
            with open(CFG_FILE) as f:
                self.cfg.update(json.load(f))
        except Exception:
            pass
        self.logq = queue.Queue()
        self.root = tk.Tk()
        self.root.title("GOLAGOL - PC sender")
        self.vars = {}
        self._pending = None
        self._build()
        self.streamer = Streamer(self.cfg, self.logq.put, self._phone_changed)
        self.adb = find_adb()
        self.logq.put(f"adb: {self.adb or 'NOT FOUND - install platform-tools'}")
        threading.Thread(target=self._adb_loop, daemon=True).start()
        threading.Thread(target=self._hotkey_loop, daemon=True).start()
        if displays.virtual_display() is not None:
            self.install_btn.pack_forget()
        self.root.protocol("WM_DELETE_WINDOW", self._quit)
        self.root.after(100, self._poll_log)
        self.root.mainloop()

    def _build(self):
        r = self.root
        top = ttk.Frame(r, padding=8)
        top.pack(fill="x")
        self.status = ttk.Label(top, text="Phone: not connected", font=("Segoe UI", 11, "bold"))
        self.status.pack(anchor="w")

        scr = ttk.LabelFrame(r, text="Screen", padding=8)
        scr.pack(fill="x", padx=8, pady=4)
        self.mode = tk.StringVar(value=self.cfg["display_mode"])
        row = ttk.Frame(scr)
        row.pack(fill="x")
        for key, label in MODES:
            ttk.Radiobutton(row, text=label, value=key, variable=self.mode,
                            command=self._mode_changed).pack(side="left", padx=(0, 14))
        row2 = ttk.Frame(scr)
        row2.pack(fill="x", pady=(6, 0))
        ttk.Label(row2, text="Virtual screen size").pack(side="left")
        self.vres = tk.StringVar(value=self.cfg["virtual_res"])
        cb = ttk.Combobox(row2, textvariable=self.vres, values=VIRTUAL_SIZES, width=11, state="readonly")
        cb.pack(side="left", padx=6)
        cb.bind("<<ComboboxSelected>>", lambda _e: self._mode_changed())
        ttk.Button(row2, text="Restore my monitor now", command=self._restore_now).pack(side="left", padx=6)
        self.install_btn = ttk.Button(row2, text="Install virtual display", command=self._install_vdd)
        self.install_btn.pack(side="left", padx=6)
        ttk.Label(scr, foreground="#a33",
                  text="Monitor stuck off? Press Ctrl+Alt+Backspace, or unplug the phone "
                       "(it comes back after 4 s).").pack(anchor="w", pady=(6, 0))

        box = ttk.LabelFrame(r, text="Live viewer settings (applied instantly)", padding=8)
        box.pack(fill="x", padx=8, pady=4)
        for key, label, lo, hi, res in SLIDERS:
            v = tk.DoubleVar(value=self.cfg[key])
            self.vars[key] = v
            row = ttk.Frame(box)
            row.pack(fill="x")
            ttk.Label(row, text=label, width=28).pack(side="left")
            tk.Scale(row, from_=lo, to=hi, resolution=res, orient="horizontal", variable=v, length=340,
                     command=lambda _x, k=key: self._changed(k)).pack(side="left", fill="x", expand=True)
        self.stereo = tk.BooleanVar(value=bool(self.cfg["stereo"]))
        opts = ttk.Frame(box)
        opts.pack(fill="x", pady=2)
        ttk.Checkbutton(opts, text="Two lenses (off = one big image)", variable=self.stereo,
                        command=lambda: self._changed("stereo")).pack(side="left")
        self.bools = {}
        for k, label in (("flip_h", "Mirror left/right"), ("flip_v", "Flip upside-down")):
            self.bools[k] = tk.BooleanVar(value=bool(self.cfg[k]))
            ttk.Checkbutton(opts, text=label, variable=self.bools[k],
                            command=lambda k=k: self._changed(k)).pack(side="left", padx=8)
        rotrow = ttk.Frame(box)
        rotrow.pack(fill="x")
        ttk.Label(rotrow, text="Orientation presets:").pack(side="left")
        for deg in (0, 90, 180, -90):
            ttk.Button(rotrow, text=f"{deg}°", width=6,
                       command=lambda d=deg: self._set_rot(d)).pack(side="left", padx=2)

        stream = ttk.LabelFrame(r, text="Stream (press Apply to restart)", padding=8)
        stream.pack(fill="x", padx=8, pady=4)
        self.svars = {}
        fields = [("fps", "FPS", [30, 60, 75, 90, 100, 120, 144]), ("bitrate_mbps", "Bitrate Mbit/s", [8, 15, 25, 40, 60, 100]),
                  ("stream_width", "Stream width", [1280, 1600, 1920, 2560, 3840]),
                  ("encoder", "Encoder", ["auto", "h264_nvenc", "h264_amf", "h264_qsv", "libx264"]),
                  ("backend", "Capture", ["ddagrab", "gdigrab"]),
                  ("monitor", "Monitor #", [0, 1, 2, 3])]
        for i, (k, label, vals) in enumerate(fields):
            ttk.Label(stream, text=label).grid(row=i // 3, column=(i % 3) * 2, sticky="e", padx=4, pady=2)
            v = tk.StringVar(value=str(self.cfg[k]))
            self.svars[k] = v
            ttk.Combobox(stream, textvariable=v, values=[str(x) for x in vals], width=11).grid(
                row=i // 3, column=(i % 3) * 2 + 1, padx=4)

        btns = ttk.Frame(r, padding=8)
        btns.pack(fill="x")
        ttk.Button(btns, text="Auto-adjust from phone", command=self._auto).pack(side="left")
        ttk.Button(btns, text="Apply (restart stream)", command=self._apply).pack(side="left", padx=6)
        self.autovar = tk.BooleanVar(value=bool(self.cfg["auto"]))
        ttk.Checkbutton(btns, text="Auto-adjust on connect", variable=self.autovar).pack(side="left", padx=6)
        self.audiovar = tk.BooleanVar(value=bool(self.cfg["audio"]))
        ttk.Checkbutton(btns, text="Stream PC audio", variable=self.audiovar).pack(side="left", padx=6)

        self.log = tk.Text(r, height=8, state="disabled", bg="#111", fg="#ddd")
        self.log.pack(fill="both", expand=True, padx=8, pady=(0, 8))

    # -- screen mode
    def _mode_changed(self):
        self.cfg["display_mode"] = self.mode.get()
        self.cfg["virtual_res"] = self.vres.get()
        self._save()
        st = self.streamer
        if st.conn:
            if self.autovar.get():
                st.auto_adjust(reset=False)
                self._sync_widgets()
            threading.Thread(target=st.start_stream, daemon=True).start()
        elif self.cfg["display_mode"] == "mirror":
            threading.Thread(target=st.restore_displays, daemon=True).start()
        else:
            self.logq.put("Screen mode set - it switches when the phone connects")

    def _restore_now(self):
        self.mode.set("mirror")
        self._mode_changed()
        threading.Thread(target=self.streamer.restore_displays, daemon=True).start()

    def _install_vdd(self):
        script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "vdd", "install_vdd.ps1")
        self.logq.put("Installing virtual display - accept the Windows admin prompt...")

        def run():
            ps = (f"$p = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -WindowStyle Hidden "
                  f"-ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','\"{script}\"'; exit $p.ExitCode")
            r = subprocess.run(["powershell.exe", "-NoProfile", "-Command", ps], creationflags=NOWIN)
            time.sleep(4)
            ok = displays.virtual_display() is not None
            self.logq.put("Virtual display ready" if ok else f"Virtual display install failed (code {r.returncode})")
            if ok:
                self.streamer.topo.detach_virtual()
        threading.Thread(target=run, daemon=True).start()

    def _hotkey_loop(self):
        """Global Ctrl+Alt+Backspace: emergency 'give me my monitor back'."""
        u = ctypes.windll.user32
        if not u.RegisterHotKey(None, 1, 0x0001 | 0x0002 | 0x4000, 0x08):  # ALT|CTRL|NOREPEAT, VK_BACK
            self.logq.put("Note: Ctrl+Alt+Backspace hotkey is taken by another app")
            return
        msg = ctypes.create_string_buffer(64)
        while u.GetMessageW(msg, None, 0, 0) > 0:
            if int.from_bytes(msg.raw[8:12], "little") == 0x0312:  # WM_HOTKEY
                self.logq.put("Hotkey: restoring your monitor")
                self.root.after(0, self._restore_now)

    # -- events
    def _changed(self, key):
        if key == "stereo":
            self.cfg["stereo"] = self.stereo.get()
        elif key in self.bools:
            self.cfg[key] = self.bools[key].get()
        else:
            self.cfg[key] = self.vars[key].get()
        if self._pending is None:  # throttle to ~30 updates/s
            self._pending = self.root.after(33, self._flush)

    def _set_rot(self, deg):
        self.vars["rot"].set(deg)
        self._changed("rot")

    def _flush(self):
        self._pending = None
        self.streamer.push_settings()

    def _sync_widgets(self):
        for k, v in self.vars.items():
            v.set(self.cfg[k])
        for k, v in self.svars.items():
            v.set(str(self.cfg[k]))

    def _auto(self):
        self.streamer.auto_adjust()
        self._sync_widgets()
        self._apply()

    def _apply(self):
        for k, v in self.svars.items():
            raw = v.get()
            if k in ("encoder", "backend", "virtual_res"):
                self.cfg[k] = raw
            else:
                try:
                    self.cfg[k] = float(raw) if k == "bitrate_mbps" else int(float(raw))
                except ValueError:
                    pass
        self.cfg["auto"] = self.autovar.get()
        self.cfg["audio"] = self.audiovar.get()
        self._save()
        if self.streamer.conn:
            def restart():
                self.streamer.start_stream()
                self.streamer.start_audio()
            threading.Thread(target=restart, daemon=True).start()

    def _phone_changed(self, phone):
        def ui():
            if phone:
                self.status.config(text=f"Phone: connected  ({phone['w']}x{phone['h']}, {phone['xdpi']:.0f} ppi)")
                if self.autovar.get():
                    self.streamer.auto_adjust(reset=False)
                    self._sync_widgets()
                    self.streamer.push_settings()
            else:
                self.status.config(text="Phone: not connected")
        self.root.after(0, ui)

    def _save(self):
        try:
            with open(CFG_FILE, "w") as f:
                json.dump(self.cfg, f, indent=1)
        except OSError:
            pass

    def _poll_log(self):
        try:
            while True:
                line = self.logq.get_nowait()
                self.log.config(state="normal")
                self.log.insert("end", line + "\n")
                self.log.see("end")
                self.log.config(state="disabled")
        except queue.Empty:
            pass
        self.root.after(150, self._poll_log)

    def _adb_loop(self):
        last = None
        while True:
            if self.adb:
                try:
                    out = subprocess.run([self.adb, "devices"], capture_output=True, text=True, timeout=8,
                                         creationflags=NOWIN).stdout
                    devs = [l.split() for l in out.splitlines()[1:] if l.strip()]
                    ok = any(d[1] == "device" for d in devs if len(d) > 1)
                    state = "ok" if ok else ("unauthorized" if any(len(d) > 1 and d[1] == "unauthorized" for d in devs) else "none")
                    if ok:
                        subprocess.run([self.adb, "reverse", f"tcp:{PORT}", f"tcp:{PORT}"], capture_output=True,
                                       timeout=8, creationflags=NOWIN)
                    if state != last:
                        last = state
                        self.logq.put({"ok": "USB device ready - tunnel set up (open the app on the phone)",
                                       "unauthorized": "Phone found: accept the USB debugging prompt on it",
                                       "none": "No phone over USB: plug in and enable USB debugging"}[state])
                except Exception as e:
                    self.logq.put(f"adb error: {e}")
            time.sleep(2.5)

    def _quit(self):
        self.cfg["auto"] = self.autovar.get()
        self.cfg["audio"] = self.audiovar.get()
        self._save()
        self.streamer.stop_stream()
        try:
            self.streamer.restore_displays()  # never leave the monitor switched off
        except Exception:
            pass
        self.root.destroy()
        os._exit(0)


if __name__ == "__main__":
    if sys.platform != "win32":
        sys.exit("This tool currently supports Windows only.")
    App()
