"""Windows display helpers for GOLAGOL.

- list_displays(): attached displays + the virtual display, each mapped to its ddagrab output index.
- Topology: extend onto the virtual display, "phone only" (real monitors off, like Win+P ->
  Second screen only), and restore. The original layout is saved to disk before any change, so it
  can be restored even after a crash (and there are fallbacks if the exact restore fails).
"""
import ctypes
import json
import os
import uuid
from ctypes import wintypes

user32 = ctypes.windll.user32

ATTACHED, PRIMARY = 0x1, 0x4
ENUM_CURRENT = 0xFFFFFFFF
DM_POSITION, DM_PELSWIDTH, DM_PELSHEIGHT, DM_FREQ = 0x20, 0x80000, 0x100000, 0x400000
CDS_UPDATEREGISTRY, CDS_SET_PRIMARY, CDS_NORESET = 0x1, 0x10, 0x10000000
QDC_ONLY_ACTIVE_PATHS = 0x2
SDC_TOPOLOGY_EXTEND, SDC_USE_SUPPLIED, SDC_APPLY, SDC_SAVE_DB, SDC_ALLOW_CHANGES = 0x4, 0x20, 0x80, 0x200, 0x400
PATH_SIZE, MODE_SIZE = 72, 64  # sizeof(DISPLAYCONFIG_PATH_INFO), sizeof(DISPLAYCONFIG_MODE_INFO)


class DISPLAY_DEVICEW(ctypes.Structure):
    _fields_ = [("cb", wintypes.DWORD), ("DeviceName", wintypes.WCHAR * 32), ("DeviceString", wintypes.WCHAR * 128),
                ("StateFlags", wintypes.DWORD), ("DeviceID", wintypes.WCHAR * 128), ("DeviceKey", wintypes.WCHAR * 128)]


class DEVMODEW(ctypes.Structure):
    _fields_ = [("dmDeviceName", wintypes.WCHAR * 32), ("dmSpecVersion", wintypes.WORD),
                ("dmDriverVersion", wintypes.WORD), ("dmSize", wintypes.WORD), ("dmDriverExtra", wintypes.WORD),
                ("dmFields", wintypes.DWORD), ("dmPositionX", wintypes.LONG), ("dmPositionY", wintypes.LONG),
                ("dmDisplayOrientation", wintypes.DWORD), ("dmDisplayFixedOutput", wintypes.DWORD),
                ("dmColor", ctypes.c_short), ("dmDuplex", ctypes.c_short), ("dmYResolution", ctypes.c_short),
                ("dmTTOption", ctypes.c_short), ("dmCollate", ctypes.c_short), ("dmFormName", wintypes.WCHAR * 32),
                ("dmLogPixels", wintypes.WORD), ("dmBitsPerPel", wintypes.DWORD), ("dmPelsWidth", wintypes.DWORD),
                ("dmPelsHeight", wintypes.DWORD), ("dmDisplayFlags", wintypes.DWORD),
                ("dmDisplayFrequency", wintypes.DWORD), ("dmICMMethod", wintypes.DWORD),
                ("dmICMIntent", wintypes.DWORD), ("dmMediaType", wintypes.DWORD), ("dmDitherType", wintypes.DWORD),
                ("dmReserved1", wintypes.DWORD), ("dmReserved2", wintypes.DWORD),
                ("dmPanningWidth", wintypes.DWORD), ("dmPanningHeight", wintypes.DWORD)]


assert ctypes.sizeof(DEVMODEW) == 220

user32.EnumDisplayDevicesW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD]
user32.EnumDisplaySettingsW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, ctypes.c_void_p]
user32.ChangeDisplaySettingsExW.argtypes = [wintypes.LPCWSTR, ctypes.c_void_p, wintypes.HWND, wintypes.DWORD,
                                            ctypes.c_void_p]
user32.GetDisplayConfigBufferSizes.argtypes = [wintypes.UINT, ctypes.POINTER(wintypes.UINT),
                                               ctypes.POINTER(wintypes.UINT)]
user32.QueryDisplayConfig.argtypes = [wintypes.UINT, ctypes.POINTER(wintypes.UINT), ctypes.c_void_p,
                                      ctypes.POINTER(wintypes.UINT), ctypes.c_void_p, ctypes.c_void_p]
user32.SetDisplayConfig.argtypes = [wintypes.UINT, ctypes.c_void_p, wintypes.UINT, ctypes.c_void_p, wintypes.UINT]


# ------------------------------------------------------------------ DXGI (ddagrab output order)
class _GUID(ctypes.Structure):
    _fields_ = [("b", ctypes.c_ubyte * 16)]


class _DXGI_OUTPUT_DESC(ctypes.Structure):
    _fields_ = [("DeviceName", wintypes.WCHAR * 32), ("rc", wintypes.RECT), ("Attached", wintypes.BOOL),
                ("Rotation", ctypes.c_uint), ("Monitor", ctypes.c_void_p)]


def _vcall(obj, index, *argtypes):
    vtbl = ctypes.cast(obj, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
    fn = ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, *argtypes)(vtbl[index])
    return lambda *a: fn(obj, *a)


def dda_outputs():
    """Device names in the order ffmpeg's ddagrab numbers them (outputs of the default adapter)."""
    names = []
    iid = _GUID()
    iid.b[:] = uuid.UUID("770aae78-f26f-4dba-a829-253c83d1b387").bytes_le  # IDXGIFactory1
    factory = ctypes.c_void_p()
    try:
        if ctypes.windll.dxgi.CreateDXGIFactory1(ctypes.byref(iid), ctypes.byref(factory)) != 0:
            return names
    except OSError:
        return names
    adapter = ctypes.c_void_p()
    try:
        if _vcall(factory, 12, ctypes.c_uint, ctypes.c_void_p)(0, ctypes.byref(adapter)) != 0:  # EnumAdapters1
            return names
        i = 0
        while True:
            out = ctypes.c_void_p()
            if _vcall(adapter, 7, ctypes.c_uint, ctypes.c_void_p)(i, ctypes.byref(out)) != 0:  # EnumOutputs
                break
            desc = _DXGI_OUTPUT_DESC()
            _vcall(out, 7, ctypes.c_void_p)(ctypes.byref(desc))  # GetDesc
            names.append(desc.DeviceName)
            _vcall(out, 2)()  # Release
            i += 1
        _vcall(adapter, 2)()
    finally:
        _vcall(factory, 2)()
    return names


# ------------------------------------------------------------------ listing
def _devices():
    i = 0
    while True:
        d = DISPLAY_DEVICEW()
        d.cb = ctypes.sizeof(d)
        if not user32.EnumDisplayDevicesW(None, i, ctypes.byref(d), 0):
            return
        yield d
        i += 1


def _current_mode(name):
    dm = DEVMODEW()
    dm.dmSize = ctypes.sizeof(dm)
    return dm if user32.EnumDisplaySettingsW(name, ENUM_CURRENT, ctypes.byref(dm)) else None


def list_displays():
    """[{name, virtual, attached, primary, x, y, w, h, hz, dda}] — primary first."""
    dda = dda_outputs()
    res = []
    for d in _devices():
        virtual = "Virtual Display" in d.DeviceString
        attached = bool(d.StateFlags & ATTACHED)
        if not attached and not virtual:
            continue
        dm = _current_mode(d.DeviceName) if attached else None
        res.append(dict(
            name=d.DeviceName, virtual=virtual, attached=attached, primary=bool(d.StateFlags & PRIMARY),
            x=dm.dmPositionX if dm else 0, y=dm.dmPositionY if dm else 0,
            w=dm.dmPelsWidth if dm else 0, h=dm.dmPelsHeight if dm else 0, hz=dm.dmDisplayFrequency if dm else 0,
            dda=dda.index(d.DeviceName) if d.DeviceName in dda else None))
    res.sort(key=lambda m: (not m["attached"], not m["primary"], m["x"], m["y"]))
    return res


def virtual_display():
    return next((d for d in list_displays() if d["virtual"]), None)


def supported_modes(name):
    modes, i = set(), 0
    while True:
        dm = DEVMODEW()
        dm.dmSize = ctypes.sizeof(dm)
        if not user32.EnumDisplaySettingsW(name, i, ctypes.byref(dm)):
            return modes
        modes.add((dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency))
        i += 1


def best_mode(name, w, h, hz):
    modes = supported_modes(name)
    same = [m for m in modes if m[0] == w and m[1] == h] or \
        sorted(modes, key=lambda m: abs(m[0] * m[1] - w * h))[:1]
    if not same:
        return w, h, hz
    return min(same, key=lambda m: (abs(m[2] - hz), -m[2]))


# ------------------------------------------------------------------ changing the layout
def _set(name, x, y, w, h, hz, primary=False):
    dm = DEVMODEW()
    dm.dmSize = ctypes.sizeof(dm)
    dm.dmFields = DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT | (DM_FREQ if hz else 0)
    dm.dmPositionX, dm.dmPositionY, dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency = x, y, w, h, hz
    flags = CDS_UPDATEREGISTRY | CDS_NORESET | (CDS_SET_PRIMARY if primary else 0)
    return user32.ChangeDisplaySettingsExW(name, ctypes.byref(dm), None, flags, None)


def _detach(name):
    return _set(name, 0, 0, 0, 0, 0)


def _apply():
    return user32.ChangeDisplaySettingsExW(None, None, None, 0, None)


def _query_config():
    np_, nm = wintypes.UINT(), wintypes.UINT()
    if user32.GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, ctypes.byref(np_), ctypes.byref(nm)) != 0:
        return None
    paths = ctypes.create_string_buffer(PATH_SIZE * np_.value)
    modes = ctypes.create_string_buffer(MODE_SIZE * nm.value)
    if user32.QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, ctypes.byref(np_), paths, ctypes.byref(nm), modes, None) != 0:
        return None
    return dict(paths=paths.raw[:PATH_SIZE * np_.value].hex(), np=np_.value,
                modes=modes.raw[:MODE_SIZE * nm.value].hex(), nm=nm.value)


def _set_config(cfg):
    paths = ctypes.create_string_buffer(bytes.fromhex(cfg["paths"]))
    modes = ctypes.create_string_buffer(bytes.fromhex(cfg["modes"]))
    return user32.SetDisplayConfig(cfg["np"], paths, cfg["nm"], modes,
                                   SDC_APPLY | SDC_USE_SUPPLIED | SDC_ALLOW_CHANGES | SDC_SAVE_DB)


class Topology:
    def __init__(self, state_file, log=print):
        self.state_file, self.log = state_file, log

    @property
    def changed(self):
        return os.path.exists(self.state_file)

    def _save(self):
        if self.changed:  # keep the very first (original) layout
            return
        state = dict(config=_query_config(), displays=[d for d in list_displays() if d["attached"]])
        with open(self.state_file, "w") as f:
            json.dump(state, f)

    def extend(self, w, h, hz):
        """Virtual display to the right of the real monitors. Returns the virtual display or None."""
        v = virtual_display()
        if not v:
            return None
        self._save()
        right = max((d["x"] + d["w"] for d in list_displays() if d["attached"] and not d["virtual"]), default=0)
        mw, mh, mhz = best_mode(v["name"], w, h, hz)
        r1 = _set(v["name"], right, 0, mw, mh, mhz)
        r2 = _apply()
        self.log(f"Display: extend {mw}x{mh}@{mhz} -> {r1}/{r2}")
        return virtual_display()

    def phone_only(self, w, h, hz):
        """Virtual display becomes the only (primary) screen; real monitors switch off."""
        v = virtual_display()
        if not v:
            return None
        self._save()
        mw, mh, mhz = best_mode(v["name"], w, h, hz)
        r1 = _set(v["name"], 0, 0, mw, mh, mhz, primary=True)
        for d in list_displays():
            if d["attached"] and not d["virtual"]:
                _detach(d["name"])
        r2 = _apply()
        self.log(f"Display: phone only {mw}x{mh}@{mhz} -> {r1}/{r2}")
        if r2 != 0:  # could not switch: bring everything back right away
            self.restore()
            return None
        return virtual_display()

    def detach_virtual(self):
        v = virtual_display()
        if v and v["attached"] and any(d["attached"] and not d["virtual"] for d in list_displays()):
            _detach(v["name"])
            _apply()

    def restore(self):
        """Put the original layout back. Safe to call any time."""
        if not self.changed:
            self.detach_virtual()
            return True
        try:
            with open(self.state_file) as f:
                state = json.load(f)
        except (OSError, ValueError):
            state = {}
        ok = False
        if state.get("config"):
            ok = _set_config(state["config"]) == 0  # exact restore (also keeps clone/duplicate setups)
        if not ok and state.get("displays"):
            for d in state["displays"]:
                _set(d["name"], d["x"], d["y"], d["w"], d["h"], d["hz"], primary=d["primary"])
            v = virtual_display()
            if v and not any(d["virtual"] for d in state["displays"]):
                _detach(v["name"])
            ok = _apply() == 0
        if not any(d["attached"] and not d["virtual"] for d in list_displays()):
            # Last resort: turn every display on (like Win+P -> Extend).
            user32.SetDisplayConfig(0, None, 0, None, SDC_APPLY | SDC_TOPOLOGY_EXTEND)
            ok = False
        if any(d["attached"] and not d["virtual"] for d in list_displays()):
            try:
                os.remove(self.state_file)
            except OSError:
                pass
        self.detach_virtual()
        self.log(f"Display: restored ({'exact' if ok else 'fallback'})")
        return True
