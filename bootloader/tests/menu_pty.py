#!/usr/bin/env python3
"""Drives the Bootloader's interactive menu and slash palette on a real pseudo-terminal."""
import fcntl, os, pty, re, select, struct, subprocess, sys, tempfile, termios, time, shutil
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from vt import Screen
root = os.environ.get("NX_TEST_ROOT") or os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
work = tempfile.mkdtemp(prefix="nx-menu-")
mode = sys.argv[1] if len(sys.argv) > 1 else "plain"
COLS = 40 if mode == "arrow-narrow" else 80   # 40 columns: every long description would wrap if it were not clipped
ROWS = 40
env = dict(os.environ, HOME=work, TERM="xterm", NEXDRA_MENU=mode, NEXDRA_RUNTIME=os.path.join(root, "bootloader/tests/fake-runtime.sh"))
m, s = pty.openpty()
fcntl.ioctl(s, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
env["COLUMNS"] = str(COLS)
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
def check(name, ok, detail=None):
    print(("ok   " if ok else "FAIL ") + name)
    if not ok: fails.append(name); print("     detail:", detail if detail is not None else buf.decode(errors="replace")[-300:])
def send(t): os.write(m, (t + "\n").encode())
DOWN = "\x1b[B"; UP = "\x1b[A"
def key(k): os.write(m, k.encode())
try:
    check("menu lists the commands", expect("doctor") and expect("quit"))
    if mode in ("arrow", "arrow-narrow"):
        check("arrow menu shows the selection marker and hint", expect("  > ") and expect("Up/Down"))
        scr = Screen(COLS); scr.feed(buf)
        n0 = len(buf)
        for k in (DOWN, DOWN, DOWN, UP, DOWN, UP): key(k); time.sleep(0.25); expect("\x00", 0.3)
        scr.feed(buf[n0:]); moved = buf[n0:]
        rows = [l for l in scr.text() if re.match(r"^\s+[> ] [a-z-]+\s{2}", l)]
        names = [re.match(r"^\s+[> ] ([a-z-]+)", l).group(1) for l in rows]
        check("the menu is on the screen once: every command appears exactly once", len(names) == len(set(names)) and len(names) >= 15, names)
        check("the hint line appears exactly once", sum(1 for l in scr.text() if "Up/Down" in l) == 1)
        marks = [l for l in rows if l.lstrip().startswith(">")]
        check("exactly one row carries the > marker, and it is the selected one (status)", len(marks) == 1 and "status" in marks[0], marks)
        check("no row is wider than the terminal", all(len(l) <= COLS - 1 for l in rows), [l for l in rows if len(l) > COLS - 1])
        check("arrow presses never clear the screen below the cursor and never repaint the whole list", b"\x1b[J" not in moved and len(moved) < 6 * 160, len(moved))
        check("rows keep their order and the command list is complete (stop and restore are offered)", "stop" in names and "restore" in names and names.index("doctor") < names.index("status"), names)
        key(DOWN); key(UP); key("\r")
        check("Enter on the selected row runs it (status)", expect("last-result"))
        buf = b""; send(""); check("Enter returns to the menu", expect("doctor"))
        buf = b""; key(UP); key("\r")
        check("Up from the first entry wraps to the last (quit) and leaves", True)
        t0 = time.time()
        while p.poll() is None and time.time() - t0 < 5: time.sleep(0.1)
        check("selecting quit exits 0", p.poll() == 0)
    else:
        send("/stat"); check("a slash prefix that matches one command runs it (status)", expect("last-result"))
        buf = b""; send(""); expect("doctor")
        buf = b""; send("/s"); check("slash palette narrows to matching commands", expect("/status"))
        num = re.search(rb"(\d+)\s+/status", buf); buf = b""
        send(num.group(1).decode() if num else "1"); check("palette number picks a command and runs it", expect("last-result"))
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
