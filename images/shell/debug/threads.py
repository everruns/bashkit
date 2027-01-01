import gdb
gdb.execute("set pagination off")
P = gdb.lookup_type("unsigned long")
inf = gdb.selected_inferior()
def word(a): return int.from_bytes(inf.read_memory(a, 8).tobytes(), "little")
def show(title, sp, n=700):
    print("   ", title, hex(sp)); seen = 0
    for i in range(n):
        try: v = word(sp + 8*i)
        except Exception: break
        b = gdb.execute("info symbol %d" % v, to_string=True) if 0x100000 <= v < 0x1000000 else ""
        if " in section .text" in b and "+" in b:
            print("      ", hex(v), b.split(" in section")[0]); seen += 1
            if seen > 28: break
print("rip", gdb.execute("info symbol $rip", to_string=True).strip(), gdb.parse_and_eval("$eflags"))
show("current stack", int(gdb.parse_and_eval("(unsigned long)$rsp")), 200)
s = gdb.parse_and_eval("uk_sched_head")
t = s["thread_list"]["tqh_first"]
while int(t):
    th = t.dereference()
    print("thread", hex(int(t)), th["name"], "flags", hex(int(th["flags"])), "wakeup", int(th["wakeup_time"]), "waits on", hex(int(th["wait_ticket"]["wq"])), "regs", th["ctx"])
    show("stack", int(th["ctx"]["sp"]))
    t = th["thread_list"]["tqe_next"]
for v in ("input_len", "input_ended", "input_start", "arrived", "input_lock", "send_lock", "port->name"):
    try: print(v, gdb.parse_and_eval("'hostio.c'::" + v))
    except gdb.error as e: print(v, e)
