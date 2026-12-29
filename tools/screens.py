"""Shows the viewer on each screen, windowed then full screen: screens.py <seconds> <command...>"""
import ctypes as C, ctypes.wintypes as W, subprocess, sys, time
u = C.windll.user32; u.SetProcessDpiAwarenessContext(C.c_void_p(-4))
ENUM = C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM); MON = C.WINFUNCTYPE(W.BOOL, W.HMONITOR, W.HDC, C.POINTER(W.RECT), W.LPARAM)
u.GetWindowThreadProcessId.argtypes = [W.HWND, C.POINTER(W.DWORD)]; u.IsWindowVisible.argtypes = [W.HWND]
u.PostMessageW.argtypes = [W.HWND, W.UINT, W.WPARAM, W.LPARAM]
u.SetWindowPos.argtypes = [W.HWND, W.HWND] + [C.c_int] * 4 + [W.UINT]
p = subprocess.Popen(sys.argv[2:]); start = time.time(); time.sleep(2); found = []; screens = []
def window(h, _):
    d = W.DWORD(); u.GetWindowThreadProcessId(h, C.byref(d))
    if d.value == p.pid and u.IsWindowVisible(h): found.append(h)
    return True
def screen(m, dc, r, _): screens.append((r[0].left, r[0].top)); return True
u.EnumWindows(ENUM(window), 0); u.EnumDisplayMonitors(None, None, MON(screen), 0); h = found[0]
toggle = lambda: u.PostMessageW(h, 0x111, 2, 0)
for x, y in screens:
    u.SetWindowPos(h, None, x + 80, y + 60, 1280, 720, 4)
    print(f"{time.time() - start:6.1f} screen at {x},{y} window", flush=True); time.sleep(float(sys.argv[1]))
    toggle(); print(f"{time.time() - start:6.1f} screen at {x},{y} full screen", flush=True); time.sleep(float(sys.argv[1])); toggle(); time.sleep(.3)
u.PostMessageW(h, 0x10, 0, 0); print("exit", p.wait(15))
