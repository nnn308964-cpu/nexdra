#!/usr/bin/env python3
"""Real pseudo-terminal check of the Bootloader -> runtime terminal handoff: the Bootloader's screen is cleared and the
cursor shown before the runtime starts, ownership is announced to the runtime, and the saved tty modes come back."""
import os, pty, select, subprocess, sys, tempfile, time, shutil, termios, stat
root = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
work = tempfile.mkdtemp(prefix="nx-handoff-")
rt = os.path.join(work, "rt.sh")
open(rt, "w").write('#!/bin/sh\necho "OWNER=$NEXDRA_TERMINAL_OWNER"\nstty raw -echo\nexec sh "%s"\n' % os.path.join(root, "bootloader/tests/fake-runtime.sh"))
os.chmod(rt, 0o755)
m, s = pty.openpty()
before = termios.tcgetattr(s)
env = dict(os.environ, HOME=work, TERM="xterm", NEXDRA_RUNTIME=rt, FAKE_LIFETIME="2", NEXDRA_START_DIRECT="1", NEXDRA_UI="0")
p = subprocess.Popen(["sh", os.path.join(root, "bootloader/posix/boot.sh"), "--project", root, "--state-dir", work + "/st", "--command", "start", "--yes"],
                     stdin=s, stdout=s, stderr=s, env=env, start_new_session=True)
buf = b""; end = time.time() + 20
while p.poll() is None and time.time() < end:
    r, _, _ = select.select([m], [], [], 0.2)
    if r:
        try: buf += os.read(m, 4096)
        except OSError: break
rest = select.select([m], [], [], 0.2)[0]
while rest:
    try: buf += os.read(m, 4096)
    except OSError: break
    rest = select.select([m], [], [], 0.1)[0]
after = termios.tcgetattr(s)
fails = []
def check(n, ok):
    print(("ok   " if ok else "FAIL ") + n)
    if not ok: fails.append(n)
i_clear = buf.find(b"\x1b[2J\x1b[H"); i_rt = buf.find(b"OWNER=runtime"); i_note = buf.find(b"starting Nexdra")
check("screen is cleared and the cursor shown before the runtime starts", 0 <= i_note < i_clear < i_rt and b"\x1b[?25h" in buf[:i_rt])
check("the runtime is told it owns the terminal", i_rt >= 0)
check("tty modes are restored after the runtime ends (it left raw mode on)", after[3] == before[3] and after[0] == before[0])
shutil.rmtree(work, ignore_errors=True)
sys.exit(1 if fails else 0)
