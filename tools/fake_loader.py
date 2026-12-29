"""Stands in for the console's ELF loader: fake_loader.py <server.exe> <elf size> <launches>"""
import socket, subprocess, sys
size, runs = int(sys.argv[2]), int(sys.argv[3])
s = socket.create_server(("127.0.0.1", 19021)); s.settimeout(60)
for i in range(runs):
    c, _ = s.accept(); got = 0
    while got < size: got += len(c.recv(65536))
    p = subprocess.Popen([sys.argv[1]], stdout=subprocess.PIPE)
    for line in p.stdout: c.sendall(line)
    print(f"launch {i + 1} exited {p.wait()}", flush=True); c.close()
