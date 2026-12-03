#!/usr/bin/env python3
"""The Build Manager's progress board on a real pseudo-terminal, with a stand-in `cargo` whose pace the test controls.
What is on the *screen* is judged through a small terminal emulator (vt.py), so duplicated text would show up as such.
Covers: in-place updates, elapsed time, no ETA without data, an ETA from history, failure, interruption, a Termux-like
narrow terminal, the plain-text fallback, and success reported only after Cargo's exit status and the binary check."""
import fcntl, os, pty, re, select, shutil, signal, struct, subprocess, sys, tempfile, termios, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from vt import Screen
SRC = os.environ.get("NX_TEST_ROOT") or os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
fails = []
def check(name, ok, detail=None):
    print(("ok   " if ok else "FAIL ") + name)
    if not ok:
        fails.append(name)
        if detail is not None: print("     detail:", detail)

FAKE = r'''#!/bin/sh
case "$1" in
  --version) echo "cargo 1.90.0"; exit 0 ;;
  tree) [ -n "${FAKE_TREE:-}" ] || exit 1; for n in $FAKE_TREE; do echo "$n v0.13.0 (/x/$n)"; done; exit 0 ;;
esac
for n in ${FAKE_FRESH:-}; do echo "       Fresh $n v0.13.0 (/x/$n)"; done
for n in ${FAKE_COMPILE:-}; do echo "   Compiling $n v0.13.0 (/x/$n)"; sleep ${FAKE_STEP:-1}; done
echo "warning: unused variable: x"
case "${FAKE_MODE:-ok}" in
  fail) echo "error[E0425]: cannot find value y in this scope"; echo "error: could not compile \`nexdra-host\` (lib) due to 1 previous error"; exit 101 ;;
  hang) exec sleep 60 ;;
esac
while [ ! -e "$FAKE_GATE" ]; do sleep 0.2; done
[ "${FAKE_MODE:-ok}" = nobinary ] || { mkdir -p target/release && cp "$FAKE_HOST" target/release/nexdra-host; }
echo "    Finished \`release\` profile [optimized] target(s) in 1.2s"
'''

class Run:
    def __init__(self, cols=80, rows=30, term="xterm", env=None, history=None):
        self.cols, self.rows = cols, rows
        self.w = tempfile.mkdtemp(prefix="nx-build-"); w = self.w
        self.pkg = os.path.join(w, "pkg"); self.st = os.path.join(w, "state"); bindir = os.path.join(w, "bin")
        os.makedirs(bindir); os.makedirs(self.pkg + "/kernel/src"); os.makedirs(self.pkg + "/host/src"); os.makedirs(self.pkg + "/intelligence"); os.makedirs(self.pkg + "/interfaces/cli_typescript")
        for f in ("START-NEXDRA-UNIX.sh", "bootstrap", "bootloader", "rescue", "manifests"):
            (shutil.copytree if os.path.isdir(os.path.join(SRC, f)) else shutil.copy)(os.path.join(SRC, f), os.path.join(self.pkg, f))
        for f, t in (("Cargo.toml", ""), ("Cargo.lock", ""), ("kernel/src/a.rs", "fn a(){}\n"), ("host/src/lib.rs", "fn h(){}\n"), ("intelligence/a.py", "x=1\n"), ("interfaces/cli_typescript/a.ts", "let a=1\n")):
            open(os.path.join(self.pkg, f), "w").write(t)
        subprocess.run(["sh", os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "scripts", "gen_manifests.sh"), self.pkg], cwd=self.pkg, stdout=subprocess.DEVNULL, check=True)
        pid = [l.split("=", 1)[1].strip() for l in open(self.pkg + "/manifests/project.manifest") if l.startswith("project_id=")][0]
        self.pd = os.path.join(self.st, "projects", pid)
        ver = [l.split("=", 1)[1].strip() for l in open(SRC + "/manifests/distribution.manifest") if l.startswith("version=")][0]
        self.host = os.path.join(w, "stub-host")
        open(self.host, "w").write("#!/bin/sh\n[ \"$1\" = version ] && echo '{\"type\":\"version\",\"version\":\"%s\"}'\nexit 0\n" % ver); os.chmod(self.host, 0o755)
        open(os.path.join(bindir, "cargo"), "w").write(FAKE); os.chmod(os.path.join(bindir, "cargo"), 0o755)
        self.gate = os.path.join(w, "gate")
        if history is not None:
            os.makedirs(self.pd, exist_ok=True); open(os.path.join(self.pd, "build-history"), "w").write(history)
        e = dict(os.environ, HOME=w, TERM=term, PATH=bindir + ":" + os.environ["PATH"], COLUMNS=str(cols), FAKE_GATE=self.gate, FAKE_HOST=self.host, NEXDRA_RUNTIME="")
        for k in ("NEXDRA_NO_LIVE", "NEXDRA_BUILD_UI"): e.pop(k, None)
        e.update(env or {})
        self.m, s = pty.openpty(); fcntl.ioctl(s, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
        self.p = subprocess.Popen(["sh", os.path.join(self.pkg, "bootloader/posix/boot.sh"), "--project", self.pkg, "--state-dir", self.st, "--no-prompt", "--command", "build"],
                                  stdin=s, stdout=s, stderr=s, env=e, cwd=w, start_new_session=True); os.close(s)
        self.raw = b""; self.t0 = time.time()
    def pump(self, sec):
        end = time.time() + sec
        while time.time() < end:
            r, _, _ = select.select([self.m], [], [], 0.1)
            if r:
                try: self.raw += os.read(self.m, 8192)
                except OSError: break
    def until(self, text, sec=20):
        end = time.time() + sec
        while time.time() < end:
            if text.encode() in self.raw: return True
            self.pump(0.2)
        return text.encode() in self.raw
    def screen(self):
        s = Screen(self.cols); s.feed(self.raw); return s.text()
    def finish(self, sec=20):
        self.pump(0.3); end = time.time() + sec
        while self.p.poll() is None and time.time() < end: self.pump(0.2)
        self.pump(0.3); return self.p.poll()
    def release(self): open(self.gate, "w").write("go")
    def close(self):
        if self.p.poll() is None: os.killpg(self.p.pid, signal.SIGKILL)
        shutil.rmtree(self.w, ignore_errors=True)
def line(lines, label):
    for l in lines:
        if l.startswith(label): return l[len(label):].strip()
    return None
TREE = "nexdra-kernel nexdra-state nexdra-agent nexdra-tools nexdra-host"

# ---- 1. a build in progress, then success -------------------------------------------------------------------------
r = Run(env={"FAKE_TREE": TREE, "FAKE_FRESH": "nexdra-kernel", "FAKE_COMPILE": "nexdra-state nexdra-agent nexdra-tools nexdra-host", "FAKE_STEP": "1"})
try:
    check("the board appears", r.until("Nexdra Build Manager") and r.until("Current activity"))
    r.until("nexdra-tools", 15); r.pump(1.2)
    mid = r.screen()
    check("mid-build: state is BUILDING and the title is on the screen exactly once", "BUILDING" in mid and sum(1 for l in mid if l.startswith("Nexdra Build Manager")) == 1, mid[-22:])
    check("mid-build: every board line appears once (no duplicated interface)", all(sum(1 for l in mid if l.startswith(k)) == 1 for k in ("Source files detected", "Elapsed time", "Estimated remaining", "Current activity", "Last update", "Build units completed", "Remaining build units", "Failed build units")), mid[-22:])
    check("mid-build: percentage is below 100 and counts are consistent (total 5 known from cargo tree)", re.search(r"\b([0-9]{1,2})%", " ".join(mid)) is not None and "100%" not in " ".join(mid), mid[-22:])
    done = int(line(mid, "Build units completed") or -1); rem = line(mid, "Remaining build units")
    check("mid-build: completed + remaining equals the known total", rem is not None and rem.isdigit() and done + int(rem) == 5, (done, rem))
    check("mid-build: source files are counted separately from build units", (line(mid, "Source files detected") or "").isdigit() and int(line(mid, "Source files detected")) >= 4)
    check("mid-build: the estimate says Calculating... when there is not enough data", (line(mid, "Estimated remaining") or "").startswith("Calculating"), line(mid, "Estimated remaining"))
    el = line(mid, "Elapsed time") or ""; mm = re.match(r"^(\d\d):(\d\d)$", el)
    secs = int(mm.group(1)) * 60 + int(mm.group(2)) if mm else -1
    real = time.time() - r.t0
    check("mid-build: elapsed time matches the clock (within 3 s)", secs >= 0 and abs(secs - real) <= 3, (el, round(real, 1)))
    check("the build is not reported as finished before Cargo finishes (no 100%, no SUCCEEDED yet)", "SUCCEEDED" not in "\n".join(mid) and "build succeeded" not in "\n".join(mid))
    r.release(); rc = r.finish()
    fin = r.screen(); txt = "\n".join(fin)
    check("success: exit status 0, board says SUCCEEDED with 100%, only after Cargo and the binary check", rc == 0 and "SUCCEEDED" in txt and "100%" in txt and "build succeeded in" in txt, (rc, fin[-24:]))
    check("success: the board was printed once in the byte stream (the rest are in-place rewrites)", r.raw.count(b"Nexdra Build Manager") == 1, r.raw.count(b"Nexdra Build Manager"))
    check("success: warnings are counted and are not errors", "1 warning(s), 0 error(s)" in txt, fin[-24:])
    esc = set(re.findall(rb"\x1b\[[0-9;?]*([A-Za-z])", r.raw))
    check("Termux-compatible: only cursor up/down, erase-line and colour sequences are used", esc <= {b"A", b"B", b"K", b"m"}, esc)
    hist = open(os.path.join(r.pd, "build-history")).read() if os.path.exists(os.path.join(r.pd, "build-history")) else ""
    check("success: the build is added to the history (used for later estimates)", re.match(r"^\d+\|0\|\d+\|\d+\|", hist) is not None, hist)
finally: r.close()

# ---- 2. an estimate from history ------------------------------------------------------------------------------------
arch = subprocess.run(["uname", "-m"], capture_output=True, text=True).stdout.strip()
r = Run(history="1|0|20|10|%s\n2|0|20|10|%s\n" % (arch, arch), env={"FAKE_TREE": TREE, "FAKE_COMPILE": "nexdra-kernel nexdra-state nexdra-agent nexdra-tools nexdra-host", "FAKE_STEP": "1"})
try:
    r.until("nexdra-kernel", 15); r.pump(1.5); mid = r.screen(); eta = line(mid, "Estimated remaining") or ""
    check("with earlier builds on this CPU an estimate is shown and says where it comes from", re.match(r"^\d\d:\d\d \(estimate, earlier builds\)", eta) is not None, eta)
    r.release(); r.finish()
finally: r.close()

# ---- 3. no total known: no percentage ---------------------------------------------------------------------------------
r = Run(env={"FAKE_COMPILE": "nexdra-kernel nexdra-host", "FAKE_STEP": "1"})
try:
    r.until("nexdra-host", 15); r.pump(0.5); mid = r.screen()
    check("when Cargo cannot report the total, no percentage and no remaining count are invented", "n/a" in "\n".join(mid) and line(mid, "Remaining build units") == "unknown" and not re.search(r"\b\d+%", "\n".join(mid)), mid[-22:])
    r.release(); r.finish()
finally: r.close()

# ---- 4. failure ---------------------------------------------------------------------------------------------------------
r = Run(env={"FAKE_TREE": TREE, "FAKE_COMPILE": "nexdra-kernel nexdra-host", "FAKE_STEP": "0", "FAKE_MODE": "fail"})
try:
    rc = r.finish(); txt = "\n".join(r.screen())
    check("failure: non-zero exit, board says FAILED, one failed unit, no 100%, no success line", rc not in (0, None) and "FAILED" in txt and "100%" not in txt and "SUCCEEDED" not in txt and "build succeeded" not in txt and re.search(r"Failed build units\s+1", txt) is not None, (rc, txt[-900:]))
    check("failure: the reason and the log location are shown", "cannot find value" in txt and "full log" in txt, txt[-600:])
    check("failure: a failed build is not recorded in the history", not os.path.exists(os.path.join(r.pd, "build-history")))
finally: r.close()

# ---- 5. interruption ------------------------------------------------------------------------------------------------------
r = Run(env={"FAKE_TREE": TREE, "FAKE_COMPILE": "nexdra-kernel", "FAKE_STEP": "0", "FAKE_MODE": "hang"})
try:
    r.until("Compiling nexdra-kernel", 15); r.pump(1.0)
    os.killpg(r.p.pid, signal.SIGINT); rc = r.finish(20); txt = "\n".join(r.screen())
    log = [f for f in os.listdir(os.path.join(r.pd, "logs")) if f.startswith("build-")] if os.path.isdir(os.path.join(r.pd, "logs")) else []
    check("interrupt: reported as interrupted, not as success, exit status non-zero", rc not in (0, None) and "INTERRUPTED" in txt and "build interrupted" in txt and "SUCCEEDED" not in txt and "build succeeded" not in txt, (rc, txt[-700:]))
    check("interrupt: the progress so far is in the log and nothing is marked as built", bool(log) and not os.path.exists(os.path.join(r.pd, "fingerprints", "rust.fp")) and not os.path.exists(os.path.join(r.pd, "build-history")), log)
finally: r.close()

# ---- 6. Termux-like narrow terminal ------------------------------------------------------------------------------------------
r = Run(cols=45, rows=24, env={"FAKE_TREE": TREE, "FAKE_FRESH": "nexdra-kernel", "FAKE_COMPILE": "nexdra-state nexdra-agent nexdra-tools nexdra-host", "FAKE_STEP": "1"})
try:
    r.until("nexdra-tools", 15); r.pump(1.2); mid = r.screen()
    check("narrow terminal (45x24): no board line is wider than the screen and the board is not duplicated", all(len(l) <= 44 for l in mid[[i for i, l in enumerate(mid) if l.startswith("Nexdra Build Manager")][0]:]) and sum(1 for l in mid if l.startswith("Nexdra Build Manager")) == 1 and sum(1 for l in mid if l.startswith("Elapsed time")) == 1, [l for l in mid if len(l) > 44][-3:])
    r.release(); rc = r.finish()
    check("narrow terminal: the build still succeeds and the final screen is consistent", rc == 0 and sum(1 for l in r.screen() if l.startswith("Nexdra Build Manager")) == 1)
finally: r.close()

# ---- 7. a terminal too short for the board, and a terminal that cannot move the cursor: plain text ----------------------------------
for name, kw in (("TERM=dumb", dict(term="dumb")), ("NEXDRA_BUILD_UI=plain", dict(env={"NEXDRA_BUILD_UI": "plain"})), ("a screen too short for the board", dict(rows=12))):
    env = {"FAKE_TREE": TREE, "FAKE_FRESH": "nexdra-kernel", "FAKE_COMPILE": "nexdra-state nexdra-agent nexdra-tools nexdra-host", "FAKE_STEP": "1"}
    env.update(kw.pop("env", {}))
    r = Run(env=env, **kw)
    try:
        r.until("nexdra-tools", 15); r.release(); rc = r.finish(); raw = r.raw.decode(errors="replace")
        check("plain fallback (%s): no cursor movement, no board, progress lines instead, success reported" % name,
              rc == 0 and re.search(r"\x1b\[[0-9;]*[ABK]", raw) is None and "Nexdra Build Manager" not in raw and re.search(r"\[\d+:\d\d\] .*units", raw) is not None and "build succeeded in" in raw, raw[-600:])
        check("plain fallback (%s): no percentage above 99 before success and no repeated lines" % name, "100%" not in raw and len(set(l for l in raw.splitlines() if l.strip().startswith("[") )) == len([l for l in raw.splitlines() if l.strip().startswith("[")]))
    finally: r.close()

# ---- 8. cargo succeeded but the binary is missing: not a success ----------------------------------------------------------------
r = Run(env={"FAKE_TREE": TREE, "FAKE_COMPILE": "nexdra-kernel", "FAKE_STEP": "0", "FAKE_MODE": "nobinary"})
try:
    r.release(); rc = r.finish(); txt = "\n".join(r.screen())
    check("cargo exit 0 but no binary: the build is not reported as successful and 100% is not shown", rc not in (0, None) and "SUCCEEDED" not in txt and "100%" not in txt and "build succeeded" not in txt and "FAILED" in txt, (rc, txt[-600:]))
finally: r.close()
sys.exit(1 if fails else 0)
