#!/usr/bin/env python3
"""What a disk cache is worth: the same page visited twice by two builds.

A page with a stylesheet, a script and 24 images, every answer marked as fresh for an hour,
served from this machine with a chosen delay per answer (a stand-in for a network). Wisp loads
it twice, keeping nothing, and twice with a cache folder that starts empty: the first of those
visits pays for filling the cache, the second shows what the cache saves.

    bench/revisit.py [--wisp target/release/wisp] [--delay-ms 0,40] [--runs 5]

Prints a table; --json writes the raw runs.
"""
import argparse
import json
import os
import statistics
import struct
import subprocess
import sys
import tempfile
import threading
import time
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

IMAGES = 24


def png(seed: int, size: int = 96) -> bytes:
    """A valid PNG that does not compress to nothing: noise from a small generator."""
    state, rows = seed * 2654435761 % 2**32 or 1, bytearray()
    for _ in range(size):
        rows.append(0)
        for _ in range(size * 3):
            state = (state * 1103515245 + 12345) % 2**31
            rows.append(state >> 16 & 0xFF)
    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    head = struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(bytes(rows))) + chunk(b"IEND", b"")


def site() -> dict:
    css = "body{font:16px sans-serif;margin:2em}" + "".join(
        f".c{i}{{color:#{i * 7919 % 0xFFFFFF:06x};padding:{i % 9}px}}" for i in range(1500))
    js = "window.total=0;" + "".join(f"window.total+={i};" for i in range(1500)) + \
        "document.getElementById('out').textContent='script ran '+window.total;"
    imgs = "".join(f'<img src="/img/{i}.png" width="96" height="96" alt="">' for i in range(IMAGES))
    html = f'<!doctype html><title>Revisit</title><link rel="stylesheet" href="/site.css">' \
           f'<h1 class="c3">Revisit</h1><p id="out">no script</p><p>{imgs}</p><script src="/site.js"></script>'
    files = {"/": ("text/html; charset=utf-8", html.encode()),
             "/site.css": ("text/css", css.encode()),
             "/site.js": ("text/javascript", js.encode())}
    for i in range(IMAGES):
        files[f"/img/{i}.png"] = ("image/png", png(i + 1))
    return files


def serve(files: dict, delay: float):
    seen = []

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        # Headers and body leave in one write. Unbuffered, they go as two small packets and
        # the second waits 40 ms for the first to be acknowledged: a delay of the server's own.
        wbufsize = 1 << 16

        def do_GET(self):
            seen.append(self.path)
            time.sleep(delay)
            kind, body = files.get(self.path, ("text/plain", b""))
            self.send_response(200 if self.path in files else 404)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "max-age=3600")
            self.end_headers()
            self.wfile.write(body)
            self.wfile.flush()

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, seen


def visit(binary: str, url: str, cache: str | None) -> dict:
    keep = ["--cache-dir", cache] if cache else []
    out = subprocess.run([binary, "--headless", "--stats", *keep, url], capture_output=True, text=True)
    if out.returncode != 0:
        sys.exit(f"{binary}: {out.stderr.strip()[-300:]}")
    stats = json.loads(out.stdout.splitlines()[-1])
    if stats["unfinished"] or stats["js_errors"]:
        sys.exit(f"{binary}: the page did not load cleanly: {stats}")
    return {"wall_ms": stats["total_ms"], "cpu_ms": stats["user_ms"] + stats["sys_ms"],
            "peak_rss_mib": stats["peak_rss_kib"] / 1024, "threads": stats["threads"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--wisp", default=os.path.join(os.path.dirname(__file__), "..", "target", "release", "wisp"))
    parser.add_argument("--delay-ms", default="0,40", help="delays per answer to try (default 0,40)")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--json")
    args = parser.parse_args()

    # Beside the other harnesses' scratch files, on disk: a cache measured in a RAM-backed
    # /tmp would not be paying for a disk.
    out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "out")
    os.makedirs(out, exist_ok=True)
    files, raw, rows = site(), [], []
    for delay in [int(d) for d in args.delay_ms.split(",")]:
        for label in ("no cache", "disk cache"):
            first, second, asked, on_disk = [], [], [], []
            for _ in range(args.runs):
                server, seen = serve(files, delay / 1000)
                url = f"http://127.0.0.1:{server.server_address[1]}/"
                with tempfile.TemporaryDirectory(prefix="wisp-revisit-", dir=out) as home:
                    cache = home if label == "disk cache" else None
                    first.append(visit(args.wisp, url, cache))
                    before = len(seen)
                    second.append(visit(args.wisp, url, cache))
                    asked.append(len(seen) - before)
                    on_disk.append(sum(os.path.getsize(os.path.join(d, f)) for d, _, fs in os.walk(home) for f in fs) / 1024)
                server.shutdown()
            raw.append({"delay_ms": delay, "build": label, "first": first, "second": second,
                        "second_visit_requests": asked, "cache_kib": on_disk})
            med = lambda runs, key: statistics.median(run[key] for run in runs)
            for visit_name, runs in (("first", first), ("second", second)):
                rows.append((delay, label, visit_name, med(runs, "wall_ms"), med(runs, "cpu_ms"),
                             med(runs, "peak_rss_mib"), med(runs, "threads"),
                             statistics.median(asked) if visit_name == "second" else len(files),
                             statistics.median(on_disk)))

    print("| delay per answer | build | visit | wall ms | CPU ms | peak RSS MiB | threads | requests | cache on disk KiB |")
    print("|---|---|---|---|---|---|---|---|---|")
    for delay, label, name, wall, cpu, rss, threads, asked, disk in rows:
        print(f"| {delay} ms | {label} | {name} | {wall:.0f} | {cpu:.0f} | {rss:.1f} | {threads:.0f} | {asked:.0f} | {disk:.0f} |")
    if args.json:
        with open(args.json, "w") as out:
            json.dump({"runs": args.runs, "resources": len(files), "raw": raw}, out, indent=1)


if __name__ == "__main__":
    main()
