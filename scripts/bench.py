#!/usr/bin/env python3
"""Runs the benchmarks and prints a table. Numbers are machine-dependent: they exist to catch regressions on one
machine, never to claim performance. Needs a release build of nexdra-host (cargo build --release -p nexdra-host)."""
import os
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def rust_micro():
    r = subprocess.run(["cargo", "test", "--release", "-p", "nexdra-kernel", "--test", "bench", "--", "--ignored", "--nocapture"], cwd=ROOT, capture_output=True, text=True)
    if r.returncode != 0:
        sys.exit("micro-benchmarks failed:\n" + r.stdout + r.stderr)
    return [l[len("BENCH "):] for l in r.stdout.splitlines() if l.startswith("BENCH ")]


def host_run(n=15):
    """End to end: host start, intelligence module start, one scripted model answer, session saved. Scripted = no network."""
    host = os.path.join(ROOT, "target", "release", "nexdra-host")
    if not os.path.exists(host):
        sys.exit("build the release host first")
    ws = tempfile.mkdtemp(prefix="nexdra-bench-")
    providers = os.path.join(ws, "providers.json")
    script = os.path.join(ws, "script.json")
    with open(script, "w") as f:
        f.write('[{"text":"hello","finish_reason":"stop"}]')
    with open(providers, "w") as f:
        f.write('[{"name":"scripted","type":"scripted","script_file":"%s"}]' % script)
    times = []
    for _ in range(n):
        t = time.perf_counter()
        r = subprocess.run([host, "run", "--prompt", "hi", "--workspace", ws, "--providers", providers, "--register", "scripted/m", "--allow-test-providers", "--state", os.path.join(ws, "state")], capture_output=True, text=True, env=dict(os.environ, NEXDRA_HOME=ROOT))
        times.append((time.perf_counter() - t) * 1000)
        if r.returncode != 0:
            sys.exit("host run failed:\n" + r.stdout[-800:] + r.stderr[-800:])
    return times


if __name__ == "__main__":
    print("== kernel micro-benchmarks (release build)")
    for line in rust_micro():
        print(" ", line)
    print("== end-to-end scripted run: process start to saved session (ms)")
    t = host_run()
    print(f"  runs={len(t)}  median={statistics.median(t):.0f}  min={min(t):.0f}  max={max(t):.0f}")
