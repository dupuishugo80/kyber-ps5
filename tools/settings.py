"""Drives the settings window of a running stand-in session: settings.py <screenshot folder> <command...>"""
import ctypes as C, ctypes.wintypes as W, os, struct, subprocess, sys, time, zlib
u, g = C.windll.user32, C.windll.gdi32; u.SetProcessDpiAwarenessContext(C.c_void_p(-4))
ENUM = C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
u.GetWindowThreadProcessId.argtypes = [W.HWND, C.POINTER(W.DWORD)]; u.IsWindowVisible.argtypes = [W.HWND]
u.PostMessageW.argtypes = [W.HWND, W.UINT, W.WPARAM, W.LPARAM]; u.SendDlgItemMessageW.argtypes = [W.HWND, C.c_int, W.UINT, W.WPARAM, C.c_void_p]
u.CheckDlgButton.argtypes = [W.HWND, C.c_int, W.UINT]
u.GetWindowRect.argtypes = [W.HWND, C.POINTER(W.RECT)]; u.GetDC.restype = W.HDC; u.GetDC.argtypes = [W.HWND]
g.BitBlt.argtypes = [W.HDC] + [C.c_int] * 4 + [W.HDC, C.c_int, C.c_int, W.DWORD]; u.SetForegroundWindow.argtypes = [W.HWND]; u.GetMenu.argtypes = [W.HWND]; u.GetMenu.restype = W.HMENU
g.CreateCompatibleDC.argtypes = [W.HDC]; g.CreateCompatibleDC.restype = W.HDC; g.CreateCompatibleBitmap.argtypes = [W.HDC, C.c_int, C.c_int]
g.CreateCompatibleBitmap.restype = W.HBITMAP; g.SelectObject.argtypes = [W.HDC, W.HANDLE]
g.GetDIBits.argtypes = [W.HDC, W.HBITMAP, W.UINT, W.UINT, C.c_void_p, C.c_void_p, W.UINT]
folder = sys.argv[1]; ini = sys.argv[2][:-3] + "ini"
p = subprocess.Popen(sys.argv[2:])
def windows(kind):
    found = []
    def see(h, _):
        d = W.DWORD(); name = C.create_unicode_buffer(64); title = C.create_unicode_buffer(200)
        u.GetWindowThreadProcessId(h, C.byref(d)); u.GetClassNameW(W.HWND(h), name, 64); u.GetWindowTextW(W.HWND(h), title, 200)
        if d.value == p.pid and name.value == kind and u.IsWindowVisible(h): found.append((h, title.value))
        return True
    u.EnumWindows(ENUM(see), 0); return found
def main(): return windows("KyberShare")[0]
def boxes(): return {t: h for h, t in windows("#32770")}
def shot(h, name):
    # What is on the screen, not PrintWindow: that one misses controls at random.
    u.SetWindowPos(W.HWND(h), W.HWND(-1), 0, 0, 0, 0, 0x13); time.sleep(.3)
    r = W.RECT(); u.GetWindowRect(h, C.byref(r)); w, hh = r.right - r.left, r.bottom - r.top
    s = u.GetDC(None); dc = g.CreateCompatibleDC(s); b = g.CreateCompatibleBitmap(s, w, hh); g.SelectObject(dc, b); g.BitBlt(dc, 0, 0, w, hh, s, r.left, r.top, 0xCC0020)
    head = (C.c_uint32 * 10)(40, w, (-hh) & 0xffffffff, 1 | 32 << 16, 0, 0, 0, 0, 0, 0); data = C.create_string_buffer(w * hh * 4)
    g.GetDIBits(dc, b, 0, hh, data, head, 0); rgb = bytearray(w * hh * 3)
    for i in range(3): rgb[i::3] = data.raw[2 - i::4]
    rows = b"".join(b"\0" + rgb[y * w * 3:(y + 1) * w * 3] for y in range(hh))
    chunk = lambda k, d: struct.pack(">I", len(d)) + k + d + struct.pack(">I", zlib.crc32(k + d))
    with open(os.path.join(folder, name), "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, hh, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))
def opened():
    u.PostMessageW(main()[0], 0x111, 1, 0); time.sleep(.6); return boxes()["Paramètres de Kyber Share"]
def press(h, id): u.PostMessageW(h, 0x111, id, 0); time.sleep(.6)
def write(h, id, text): u.SendDlgItemMessageW(h, id, 0x0C, 0, C.cast(C.c_wchar_p(text), C.c_void_p))
def slide(h, mbps): u.SendDlgItemMessageW(h, 103, 0x405, 1, mbps); u.PostMessageW(h, 0x114, 0, 0); time.sleep(.3)
def text_of(h, id):
    b = C.create_unicode_buffer(64); u.SendDlgItemMessageW(h, id, 0x0D, 64, C.cast(b, C.c_void_p)); return b.value
def check(what, ok): print("ok  " if ok else "FAIL", what, flush=True)
time.sleep(3); print(main()[1]); shot(main()[0], "window.png")
d = opened(); shot(d, "settings.png")
write(d, 104, "999"); press(d, 1); check("wrong volume refused", "Kyber Share" in boxes()); press(boxes()["Kyber Share"], 2)
check("settings still open", d in boxes().values())
slide(d, 8); check("bitrate shown", text_of(d, 106) == "8 Mbps"); write(d, 104, "40"); write(d, 105, "50"); write(d, 107, "45"); u.CheckDlgButton(d, 111, 1)
press(d, 1); check("closed after saving", not boxes()); time.sleep(3); print(main()[1])
text = open(ini).read(); check("file written", all(x in text for x in ("kbps=8000", "volume=40", "sound_margin_ms=50", "vsync=1", "replay_s=45")) and "120" not in text)
d = opened(); u.CheckDlgButton(d, 114, 1); press(d, 1); check("120 Hz asks first", "Kyber Share" in boxes())
press(boxes()["Kyber Share"], 7); check("no: settings still open", d in boxes().values()); press(d, 1); press(boxes()["Kyber Share"], 6); time.sleep(3); print(main()[1])
d = opened(); press(d, 120); shot(d, "defaults.png"); press(d, 2); check("cancel keeps the file", open(ini).read() == text)
for key in (0x7A, 0x48, 0x56, 0x1B): u.PostMessageW(main()[0], 0x100, key, 0)
time.sleep(.5); check("keys do nothing", bool(u.GetMenu(main()[0])) and not boxes())
u.PostMessageW(main()[0], 0x111, 2, 0); time.sleep(1); check("full screen hides the bar", not u.GetMenu(main()[0]))
u.PostMessageW(main()[0], 0x205, 0, 0); time.sleep(.6); menu = windows("#32768"); check("right click menu", bool(menu))
if menu: shot(menu[0][0], "menu.png"); u.PostMessageW(main()[0], 0x1F, 0, 0); time.sleep(.4)
u.PostMessageW(main()[0], 0x111, 2, 0); time.sleep(.6); check("windowed again", bool(u.GetMenu(main()[0])))
u.PostMessageW(main()[0], 0x111, 4, 0); print("exit", p.wait(15)); print(open(ini).read())
