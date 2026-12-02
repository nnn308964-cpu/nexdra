#!/usr/bin/env bash
# Owner-run verification for the things the developer's sandbox cannot do: a REAL provider with tool calling, and a
# REAL device (for example Android ARM32 in Termux). It prints nothing secret and writes one report you can send back.
#   NEXDRA_HOST=/path/to/nexdra-host   (default: nexdra-host on PATH, else target/release/nexdra-host)
#   NEXDRA_VERIFY_ARGS="..."           extra arguments for `run`, e.g. a provider/model you configured beforehand
# Prerequisite for the provider probes: configure a provider and select a model first (`nexdra provider add ...`,
# `nexdra model select ...`); credentials stay in your configuration or environment and are never read or printed here.
# Usage: scripts/owner_verify.sh [--out FILE] [--skip-provider]
set -u
out="owner-verification-report.json"; skip=0
while [ $# -gt 0 ]; do
  case "$1" in
    --out) out="$2"; shift 2 ;;
    --skip-provider) skip=1; shift ;;
    -h|--help) sed -n 2,11p "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done
here="$(cd "$(dirname "$0")/.." && pwd)"
host="${NEXDRA_HOST:-}"
[ -n "$host" ] || host="$(command -v nexdra-host || true)"
[ -n "$host" ] || host="$here/target/release/nexdra-host"
[ -x "$host" ] || { echo "cannot find nexdra-host (set NEXDRA_HOST)" >&2; exit 1; }
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
mkdir -p "$work/ws" "$work/state"
token="NEXDRA-VERIFY-$(date +%s)-$$"
printf '%s\n' "$token" > "$work/ws/VERIFY.txt"
python3 - "$host" "$work" "$token" "$skip" "$out" <<'PY'
import json, os, platform, subprocess, sys, time
host, work, token, skip, out = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4] == "1", sys.argv[5]
rep = {"kind": "nexdra-owner-verification", "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
       "machine": platform.machine(), "system": platform.system(), "python": platform.python_version(), "checks": []}
def add(name, ok, detail=""):
    rep["checks"].append({"name": name, "ok": ok, "detail": str(detail)[:300]})
    print(("PASS " if ok else "FAIL ") + name + (": " + str(detail)[:200] if detail and not ok else ""))
v = subprocess.run([host, "version"], capture_output=True, text=True, timeout=30)
add("host runs and reports its version", v.returncode == 0, v.stdout.strip()[:120] or v.stderr.strip()[:120])
rep["host_version"] = v.stdout.strip()[:120]
if skip:
    add("provider tool-calling probes", False, "skipped by --skip-provider (NOT verified)")
else:
    extra = os.environ.get("NEXDRA_VERIFY_ARGS", "").split()
    def run(prompt, timeout=240):
        cmd = [host, "run", "--mode", "read", "--workspace", work + "/ws", "--state", work + "/state", "--prompt", prompt, "--no-stream"] + extra
        t0 = time.time()
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
        res = {}
        for l in p.stdout.splitlines():
            try:
                o = json.loads(l)
            except ValueError:
                continue
            if o.get("type") == "result":
                res = o
            if o.get("type") == "error":
                res.setdefault("error", str(o.get("message", ""))[:200])
        return p.returncode, res, round(time.time() - t0, 1)
    try:
        code, res, secs = run("Read the file VERIFY.txt in the workspace and reply with exactly its contents and nothing else.")
        add("real model calls the read tool and reports the file contents (tool calling works)", token in str(res.get("final_text", "")) and res.get("outcome") == "completed", f"outcome={res.get('outcome')} error={res.get('error','') or str(res.get('detail',''))[:150]} seconds={secs}")
        code, res, secs = run("What can you do? Answer in three short bullet points.")
        add("real model answers a plain question", res.get("outcome") == "completed" and len(str(res.get("final_text", ""))) > 20, f"outcome={res.get('outcome')} error={res.get('error','') or str(res.get('detail',''))[:150]}")
    except subprocess.TimeoutExpired:
        add("provider probes", False, "timed out")
json.dump(rep, open(out, "w"), indent=2)
print("report written to", out, "(contains no credentials; safe to send)")
sys.exit(0 if all(c["ok"] for c in rep["checks"]) else 1)
PY
