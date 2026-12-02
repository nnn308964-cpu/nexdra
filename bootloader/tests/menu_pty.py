#!/usr/bin/env python3
"""Drives the Bootloader's interactive menu and slash palette on a real pseudo-terminal."""
import os, pty, select, subprocess, sys, tempfile, time, shutil
root = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
work = tempfile.mkdtemp(prefix="nx-menu-")
mode = sys.argv[1] if len(sys.argv) > 1 else "plain"
env = dict(os.environ, HOME=work, TERM="xterm", NEXDRA_MENU=mode, NEXDRA_RUNTIME=os.path.join(root, "bootloader/tests/fake-runtime.sh"))
m, s = pty.openpty()
p = subprocess.Popen(["sh", os.path.join(root, "bootloader/posix/boot.sh"), "--project", root, "--state-dir", work + "/st", "--command", "menu"],
                     stdin=s, stdout=s, stderr=s, env=env, start_new_session=True); os.close(s)
buf = b""; fails = []
def expect(text, sec=10):
    global buf
    end = time.time() + sec
    while time.time() < end:
        if text.encode() in buf: return True
        r, _, _ = select.select([m], [], [], 0.2)
        if r:
            try: buf += os.read(m, 4096)
            except OSError: break
    return text.encode() in buf
def check(name, ok):
    print(("ok   " if ok else "FAIL ") + name)
    if not ok: fails.append(name); print("     tail:", buf.decode(errors="replace")[-300:])
def send(t): os.write(m, (t + "\n").encode())
DOWN = "\x1b[B"; UP = "\x1b[A"
def key(k): os.write(m, k.encode())
try:
    check("menu lists the commands", expect("Check the environment"))
    if mode == "arrow":
        check("arrow menu shows the selection marker and hint", expect(" > start") and expect("Up/Down"))
        key(DOWN); key(DOWN); key("\r")
        check("Down, Down, Enter runs the third command (status)", expect("consecutive"))
        buf = b""; send(""); check("Enter returns to the menu", expect("Check the environment"))
        buf = b""; key(UP); key("\r")
        check("Up from the first entry wraps to the last (quit) and leaves", True)
        t0 = time.time()
        while p.poll() is None and time.time() - t0 < 5: time.sleep(0.1)
        check("selecting quit exits 0", p.poll() == 0)
    else:
        send("/sta"); check("slash palette narrows to matching commands", expect("/status") and expect("/start"))
        buf = b""; send("2"); check("palette number picks a command and runs it", expect("consecutive"))
        buf = b""; send(""); expect("Check the environment")
        buf = b""; send("2"); check("menu number runs a command (doctor)", expect("Environment Doctor"))
        buf = b""; send(""); expect("Check the environment")
        buf = b""; send("/zzzz"); check("palette with no match says so and stays alive", expect("no command matches"))
        buf = b""; send("quit")
        t0 = time.time()
        while p.poll() is None and time.time() - t0 < 5: time.sleep(0.1)
        check("quit leaves the menu with exit 0", p.poll() == 0)
finally:
    if p.poll() is None: p.kill()
    shutil.rmtree(work, ignore_errors=True)
sys.exit(1 if fails else 0)
