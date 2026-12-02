# Benchmarks

Produced by `python3 scripts/bench.py` on a cloud sandbox (Linux x64, shared CPU, rustc 1.97.0), release build, version 0.5.0.
These are indicative numbers for noticing regressions on one machine. They say nothing about phones, other CPUs, or real model latency
(the end-to-end line uses a scripted model: it measures Nexdra's own start-up and bookkeeping only).

```
== kernel micro-benchmarks (release build)
  json parse (230 B)              100000 ops     141.2 ms      708329 ops/s
  json serialize (230 B)          100000 ops      81.5 ms     1227076 ops/s
  command analysis                100000 ops     174.4 ms      573453 ops/s
== end-to-end scripted run: process start to saved session (ms)
  runs=15  median=193  min=184  max=217
```
