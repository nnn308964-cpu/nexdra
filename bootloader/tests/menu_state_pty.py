#!/usr/bin/env python3
"""The Bootloader menu reflects the real build state (pseudo-terminal, plain numbered menu)."""
import os, pty, select, subprocess, sys, tempfile, time, shutil
root = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
fails = []
def menu_text(extra_env, cmd=("--command", "menu")):
    work = tempfile.mkdtemp(prefix="nx-mstate-")
    env = dict(os.environ, HOME=work, TERM="xterm", NEXDRA_MENU="plain", NEXDRA_RUNTIME=os.path.join(root, "bootloader/tests/fake-runtime.sh"), **extra_env)
    m, s = pty.openpty()
    p = subprocess.Popen(["sh", os.path.join(root, "bootloader/posix/boot.sh"), "--project", root, "--state-dir", work + "/st", *cmd],
                         stdin=s, stdout=s, stderr=s, env=env, start_new_session=True); os.close(s)
    buf = b""; end = time.time() + 10
    while time.time() < end and b"palette" not in buf:
        r, _, _ = select.select([m], [], [], 0.2)
        if r:
            try: buf += os.read(m, 4096)
            except OSError: break
    os.write(m, b"quit\n"); time.sleep(0.3)
    if p.poll() is None: p.kill()
    shutil.rmtree(work, ignore_errors=True)
    return buf.decode(errors="replace")
def check(name, ok, t=""):
    print(("ok   " if ok else "FAIL ") + name)
    if not ok: fails.append(name); print("     ", t[-300:])
empty = tempfile.mkdtemp(prefix="nx-empty-target-")
t = menu_text({"CARGO_TARGET_DIR": empty})
check("no compiled runtime: Build is offered first and Start is not", "Build Nexdra (no compiled runtime yet)" in t and "Start Nexdra" not in t, t)
# a host that does not run: Repair, not Start
os.makedirs(empty + "/release"); open(empty + "/release/nexdra-host", "w").write("#!/bin/sh\nexit 1\n"); os.chmod(empty + "/release/nexdra-host", 0o755)
t = menu_text({"CARGO_TARGET_DIR": empty})
check("a compiled host that does not run: Repair is offered, Start is not", "Repair: rebuild the runtime (corrupted)" in t and "Start Nexdra" not in t, t)
shutil.rmtree(empty, ignore_errors=True)
# plain invocation (no command, no arguments) on a terminal opens the menu; NEXDRA_START_DIRECT=1 does not
t = menu_text({}, cmd=())
check("plain nexdra on a terminal opens the menu", "Check the environment" in t, t)
t = menu_text({"NEXDRA_START_DIRECT": "1"}, cmd=())
check("NEXDRA_START_DIRECT=1 starts straight away (no menu)", "Check the environment" not in t, t)
sys.exit(1 if fails else 0)
