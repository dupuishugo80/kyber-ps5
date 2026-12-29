"""Console absent, asleep, then awake: sleep.py <folder> <server.exe> <elf size> <command...>
With "none" as server, the payload never starts: checks that the retries end.
With KYBER_SHARE_FAIL_AFTER, only checks the banner while the capture restarts."""
import ctypes, os, socket, subprocess, sys, threading, time
folder, server, size = sys.argv[1], sys.argv[2], int(sys.argv[3]); del sys.argv[2:4]
PORT = 19022 if server == "none" else 19021
SETTINGS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "settings.py")
exec(open(SETTINGS, encoding="utf8").read().split("time.sleep(3); print(main()[1])")[0])
u.FindWindowExW.argtypes = [W.HWND, W.HWND, W.LPCWSTR, W.LPCWSTR]; u.FindWindowExW.restype = W.HWND
u.WindowFromPoint.argtypes = [W.POINT]; u.WindowFromPoint.restype = W.HWND
nt = ctypes.windll.ntdll; nt.NtSuspendProcess.argtypes = nt.NtResumeProcess.argtypes = [W.HANDLE]
class Loader:
    def __init__(self): self.runs = []; self.launches = 0; self.delay = 0; self.listen()
    def listen(self):
        self.socket = socket.create_server(("127.0.0.1", PORT)); threading.Thread(target=self.accept, args=(self.socket,), daemon=True).start()
    def accept(self, s):
        while True:
            try: c, _ = s.accept()
            except OSError: return
            threading.Thread(target=self.launch, args=(c,), daemon=True).start()
    def launch(self, c):
        got = 0
        while got < size:
            n = len(c.recv(65536)); got += n
            if not n: return
        self.launches += 1
        if self.launches > 1: time.sleep(self.delay)
        if server != "none":
            r = subprocess.Popen([server], stdout=subprocess.PIPE); self.runs.append(r)
            try:
                for line in r.stdout: c.sendall(line)
            except OSError: pass
        c.close()
    def sleep(self):
        self.socket.close()
        for r in self.runs: r.poll() is None and nt.NtSuspendProcess(int(r._handle))
    def wake(self):
        for r in self.runs: r.poll() is None and nt.NtResumeProcess(int(r._handle))
        self.listen()
def panel(): return u.FindWindowExW(main()[0], None, "KyberPanel", None)
def banner():
    b = C.create_unicode_buffer(40); h = panel()
    if h: u.GetWindowTextW(W.HWND(h), b, 40)
    return b.value
def button(name): return bool(panel() and u.FindWindowExW(panel(), None, "Button", name))
def wait(what, test, limit):
    t = time.time()
    while not test() and time.time() - t < limit: time.sleep(.1)
    check(f"{what} ({time.time() - t:.1f} s)", bool(test()))
playing = lambda: not panel() and " i/s" in main()[1]
time.sleep(1)
try:
    if server == "none":
        loader = Loader()
        wait("trouble shown", panel, 20); check("no retry button yet", not button("Réessayer"))
        wait("retries end", lambda: button("Réessayer"), 220); shot(main()[0], "stopped.png"); n = loader.launches; print(n, "launches")
        time.sleep(12); check("really stopped", loader.launches == n)
        press(panel(), 9); time.sleep(1); check("retry button works", loader.launches > n)
    elif "KYBER_SHARE_FAIL_AFTER" in os.environ:
        loader = Loader(); loader.delay = 3; wait("playing", playing, 15)
        wait("banner", panel, 20); time.sleep(.2); check("says it resumes", banner() == "Reprise..."); shot(main()[0], "resuming.png")
        seen = set(); t = time.time()
        while panel() and time.time() - t < 8: seen.add(banner()); time.sleep(.05)
        print(f"{time.time() - t:.1f} s", seen); check("only that message", seen <= {"Reprise...", ""}); t = time.time(); back = False
        while time.time() - t < 2.5: back = back or bool(panel()); time.sleep(.05)
        check("banner stays away", not back); check("playing again", playing()); shot(main()[0], "resumed.png")
    else:
        wait("console absent", panel, 10); shot(main()[0], "absent.png")
        r = W.RECT(); u.GetWindowRect(panel(), C.byref(r)); b = W.RECT(); target = u.FindWindowExW(panel(), None, "Button", None); u.GetWindowRect(target, C.byref(b))
        at = lambda x, y: u.WindowFromPoint(W.POINT(x, y))
        check("a click reaches the button", at((b.left + b.right) // 2, (b.top + b.bottom) // 2) == target)
        check("and the panel elsewhere", at(r.left + 40, r.top + 40) == panel())
        u.PostMessageW(panel(), 0x205, 0, 0); time.sleep(.6); check("right click menu", bool(windows("#32768"))); u.PostMessageW(main()[0], 0x1F, 0, 0); time.sleep(.4)
        for full in (True, False): u.PostMessageW(panel(), 0x203, 0, 0); time.sleep(.8); check(f"double click, full screen {full}", bool(u.GetMenu(main()[0])) != full)
        press(panel(), 1); d = boxes().get("Paramètres de Kyber Share"); check("panel opens the settings", bool(d))
        write(d, 101, "127.0.0.1"); press(d, 1); wait("then loader absent", lambda: "chargeur" in main()[1], 12); time.sleep(.5); shot(main()[0], "loader.png")
        loader = Loader(); wait("starts by itself", playing, 15); time.sleep(2); shot(main()[0], "playing.png")
        u.PostMessageW(main()[0], 0x111, 5, 0); time.sleep(3); loader.sleep(); wait("lost", lambda: banner() == "Connexion perdue", 8); shot(main()[0], "lost.png"); wait("asleep", lambda: button(None), 25); shot(main()[0], "asleep.png")
        u.PostMessageW(main()[0], 0x111, 2, 0); time.sleep(1); shot(main()[0], "asleep_full.png"); u.PostMessageW(main()[0], 0x111, 2, 0)
        wait("recording closed", lambda: "Enregistre " in main()[1], 40)
        loader.wake(); wait("awake", playing, 40); print(loader.launches, "launches"); time.sleep(2); shot(main()[0], "awake.png")
        u.PostMessageW(main()[0], 0x111, 6, 0); time.sleep(2); print(main()[1])
finally:
    u.PostMessageW(main()[0], 0x111, 4, 0); print("exit", p.wait(20))
    if server != "none":
        for r in loader.runs: r.poll() is None and r.kill()
