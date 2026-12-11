#!/usr/bin/env python3
"""A page whose one script keeps N names in a single function, each read by a function of its
own: what a large site's bundled script looks like to the engine's scope analysis.

    bench/gen_names.py 8000 > /tmp/names-8000.html
    target/release/wisp --headless --stats /tmp/names-8000.html     # read script_ms

docs/perf/SCOPES-2026-12-11.md has the readings.
"""
import sys
n = int(sys.argv[1])
out = ["<!doctype html><body><p id='out'>-</p><script>", "(function () {"]
for i in range(n):
    out.append(f"var n{i} = {i};")
uses = " + ".join(f"n{i}" for i in range(0, n, max(1, n // 200)))
for i in range(n):
    out.append(f"function f{i}() {{ return n{i} + n{(i * 7) % n}; }}")
out.append(f"document.getElementById('out').textContent = String({uses}) + ' ' + f{n - 1}();")
out.append("})();</script>")
print("\n".join(out))
