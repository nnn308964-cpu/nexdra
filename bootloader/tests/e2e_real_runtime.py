#!/usr/bin/env python3
"""Bootloader + the REAL Nexdra runtime (node CLI REPL on a pseudo-terminal): start, health, instance listing, graceful
shutdown requested through the protocol, and the verified end state. Needs node, python3, a built nexdra-host."""
import os, pty, select, subprocess, sys, tempfile, time, shutil, re

root = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
work = tempfile.mkdtemp(prefix="nx-e2e-")
state = os.path.join(work, "state")
home = os.path.join(work, "home"); os.makedirs(home)
env = dict(os.environ, HOME=home, TERM="xterm", NEXDRA_NO_HISTORY="1", NEXDRA_START_DIRECT="1", NEXDRA_UI="0")
env.pop("NEXDRA_RUNTIME", None)
# HOME is replaced by an empty directory so no real settings are touched; the Rust toolchain (rustup's cargo shim) lives under the REAL home, so it
# must still be found when the Bootloader decides to build the host.
_real_home = os.environ.get("HOME") or os.path.expanduser("~")
for _var, _dir in (("RUSTUP_HOME", ".rustup"), ("CARGO_HOME", ".cargo")):
    if _var not in env and os.path.isdir(os.path.join(_real_home, _dir)):
        env[_var] = os.path.join(_real_home, _dir)
fails = []
def check(name, ok, detail=""):
    print(("ok   " if ok else "FAIL ") + name + ("" if ok else "\n     " + detail));
    if not ok: fails.append(name)

boot = os.path.join(root, "bootloader", "posix", "boot.sh")
base = ["sh", boot, "--project", root, "--state-dir", state, "--no-prompt"]
master, slave = pty.openpty()
p = subprocess.Popen(base, stdin=slave, stdout=slave, stderr=slave, env=env, start_new_session=True, close_fds=True)
os.close(slave)
buf = b""
def pump(seconds):
    global buf
    end = time.time() + seconds
    while time.time() < end:
        r, _, _ = select.select([master], [], [], 0.2)
        if r:
            try: d = os.read(master, 4096)
            except OSError: return
            if not d: return
            buf += d
        if p.poll() is not None and not r: return
try:
    t0 = time.time()
    while time.time() - t0 < 60 and b"Type a request" not in buf and p.poll() is None: pump(0.5)
    check("real runtime reached its prompt under the Bootloader", b"Type a request" in buf, buf.decode(errors="replace")[-400:])
    pdir = os.path.join(state, "projects")
    proj = os.path.join(pdir, os.listdir(pdir)[0])
    inst = os.path.join(proj, "instances")
    t0 = time.time()
    rec = None
    while time.time() - t0 < 15:
        for d in os.listdir(inst) if os.path.isdir(inst) else []:
            f = os.path.join(inst, d, "instance.rec")
            if os.path.exists(f): rec = f
        if rec and "healthy_since=-" not in open(rec).read(): break
        time.sleep(0.2)
    check("runtime published a healthy instance record", rec is not None and re.search(r"^healthy_since=\d+", open(rec).read(), re.M) is not None, open(rec).read() if rec else "no record")
    time.sleep(1.0)
    attempts = sorted(os.listdir(os.path.join(proj, "attempts")))
    st = open(os.path.join(proj, "attempts", attempts[-1])).read()
    check("attempt marked success while the runtime is still running", "state=success" in st, st)
    check("known-good recorded", os.path.exists(os.path.join(proj, "lkg", "lkg.state")))
    iid = os.path.basename(os.path.dirname(rec))
    r = subprocess.run(base + ["--command", "instances"], capture_output=True, text=True, env=env)
    check("instances lists the live runtime with its capabilities", "healthy" in r.stdout and "shutdown" in r.stdout, r.stdout + r.stderr)
    r = subprocess.run(base + ["--command", "drain", "--target", iid, "--yes"], capture_output=True, text=True, env=env)
    time.sleep(0.5)
    check("drain through the protocol: the real runtime reports state=draining", r.returncode == 0 and "state=draining" in open(rec).read(), r.stdout + r.stderr)
    buf = b""; os.write(master, b"hello"); pump(0.3); os.write(master, b"\r"); pump(1.5)  # Enter is its own key press: text and a newline in one read are a paste, which never submits
    check("a draining runtime refuses new requests at its prompt", b"draining or in maintenance" in buf, buf.decode(errors="replace")[-300:])
    r = subprocess.run(base + ["--command", "resume", "--target", iid], capture_output=True, text=True, env=env)
    time.sleep(0.5)
    check("resume returns the real runtime to running", r.returncode == 0 and "state=running" in open(rec).read(), r.stdout + r.stderr)
    r = subprocess.run(base + ["--command", "attach", "--target", iid], capture_output=True, text=True, env=env)
    check("attach reports pid and terminal without taking over", r.returncode == 0 and "terminal=" in r.stdout and "does not take over" in r.stdout, r.stdout + r.stderr)
    r = subprocess.run(base + ["--command", "stop", "--target", iid, "--yes"], capture_output=True, text=True, env=env)
    check("graceful shutdown through the protocol succeeds and the process is gone", r.returncode == 0 and "process is gone" in r.stdout, r.stdout + r.stderr)
    pump(3)
    check("the Bootloader session ended by itself after the shutdown", p.poll() is not None, "still running")
    st = open(os.path.join(proj, "attempts", attempts[-1])).read()
    check("a requested shutdown is not a failed start", "state=success" in st and open(os.path.join(proj, "boot.state")).read().count("consecutive_failures=0") == 1)
finally:
    if p.poll() is None:
        p.kill()
    shutil.rmtree(work, ignore_errors=True)
print("e2e failures:", len(fails))
sys.exit(1 if fails else 0)
