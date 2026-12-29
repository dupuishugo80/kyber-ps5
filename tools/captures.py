"""Records, keeps the last seconds and takes a screenshot: captures.py <folder> <command...>"""
import os
SETTINGS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "settings.py")
exec(open(SETTINGS, encoding="utf8").read().split("time.sleep(3); print(main()[1])")[0])
send = lambda id: u.PostMessageW(main()[0], 0x111, id, 0)
u.GetMenuStringW.argtypes = [W.HMENU, W.UINT, W.LPWSTR, C.c_int, W.UINT]
def label(id): b = C.create_unicode_buffer(80); u.GetMenuStringW(u.GetMenu(main()[0]), id, b, 80, 0); return b.value
time.sleep(12)
send(5); time.sleep(1.2); print(main()[1][:60], "|", label(5)); time.sleep(6.8); send(7); time.sleep(1); print(main()[1])
send(6); time.sleep(2); print(main()[1]); send(5); time.sleep(1); print(main()[1], "|", label(5))
send(5); time.sleep(3); send(4); print("exit while recording", p.wait(20))
