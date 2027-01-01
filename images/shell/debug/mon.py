import socket, sys, time
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(0.25)
def ask(c):
    s.sendall(c.encode() + b"\n"); out = b""
    try:
        while True:
            d = s.recv(65536)
            if not d: break
            out += d
    except TimeoutError: pass
    return out.split(b"\r\n", 1)[-1].decode(errors="replace").replace("\x1b[K", "").replace("\x1b[D", "")
ask("")
print(ask("info pic")); print(ask("info irq")); q = ask("info virtio"); print(q)
for l in q.splitlines():
    if l.startswith("/"):
        dev = l.split()[0]
        for n in range(4): print(dev, n, ask(f"info virtio-queue-status {dev} {n}"))
print(ask("info chardev")); print(ask("info registers")[:900])
