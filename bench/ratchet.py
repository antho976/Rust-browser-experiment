#!/usr/bin/env python3
"""Fail when Wisp costs more than the checked-in ceilings.

For each corpus page: the CPU a cold load takes, the memory it holds when the page is painted,
and what one frame of scrolling costs. All three are read from Wisp itself (`--stats`,
`--scroll-frames`): its own CPU clock and the kernel's count of its private memory (`RssAnon`:
heap and stacks). Not the peak resident set: that includes pages of the binary and of fonts,
and how many of those the kernel maps depends on what the file cache holds, so the same build
read 33, 36 and 45 MiB for one page depending on where its file sat. The ceilings in
bench/ceilings.json are this machine's readings plus a margin for noise; they only ever go
down.

  bench/ratchet.py            # check; exit 1 if a ceiling is passed
  bench/ratchet.py --lower    # rewrite the ceilings from this run where it is below them

The ceilings belong to the machine they were taken on (the file names it). On another machine
the first run is `--lower --reset`, which takes them all from that run.
"""
import argparse
import json
import platform
import statistics
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from measure import HERE, PAGES, ROOT, SIZE, serve  # noqa: E402

CEILINGS = HERE / "ceilings.json"
RUNS = 9
# A ceiling is the reading plus this much: run-to-run spread on one machine is a few per cent
# for CPU time and under one per cent for memory.
MARGIN = {"cpu_ms": 1.12, "anon_mib": 1.03, "scroll_frame_ms": 1.12}
PAGE_NAMES = ["hello", "article", "table", "cards", "app"]


def cpu_model():
    for line in Path("/proc/cpuinfo").read_text().splitlines():
        if line.startswith("model name"):
            return line.split(":", 1)[1].strip()
    return platform.processor()


def measure(wisp):
    if not (PAGES / "article.html").exists():
        subprocess.run([sys.executable, str(HERE / "gen_pages.py")], check=True, stdout=subprocess.DEVNULL)
    server = serve()
    port = server.server_address[1]
    w, h = SIZE
    readings = {}
    for page in PAGE_NAMES:
        url = f"http://127.0.0.1:{port}/{page}.html"
        base = [wisp, "--headless", "--size", f"{w}x{h}"]
        loads, frames = [], []
        for _ in range(RUNS):
            out = subprocess.run([*base, "--stats", url], capture_output=True, text=True)
            if out.returncode != 0:
                sys.exit(f"{page}: a load failed: {out.stderr.strip()[-300:]}")
            loads.append(json.loads(out.stdout.splitlines()[-1]))
        if any(load["js_errors"] or load["unfinished"] for load in loads):
            sys.exit(f"{page}: a load did not finish cleanly: {loads[0]}")
        for _ in range(3):
            out = subprocess.run([*base, "--scroll-frames", "600", url],
                                 capture_output=True, text=True, check=True).stdout
            frames.append(json.loads(out.splitlines()[0])["frame_p50_ms"])
        readings[page] = {
            "cpu_ms": statistics.median(load["user_ms"] + load["sys_ms"] for load in loads),
            "anon_mib": round(statistics.median(load["anon_kib"] for load in loads) / 1024, 2),
            "scroll_frame_ms": statistics.median(frames),
        }
    return readings


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--wisp", default=str(ROOT / "target" / "release" / "wisp"))
    ap.add_argument("--lower", action="store_true", help="lower ceilings this run is below")
    ap.add_argument("--reset", action="store_true", help="with --lower: take every ceiling from this run")
    args = ap.parse_args()

    stored = json.loads(CEILINGS.read_text()) if CEILINGS.exists() else {"pages": {}}
    machine = cpu_model()
    if stored.get("machine") not in (None, machine) and not args.reset:
        print(f"ceilings were taken on {stored['machine']!r}; this is {machine!r}.\n"
              "They do not carry over: run with --lower --reset to take new ones.")
        return 0

    readings = measure(args.wisp)
    # A metric this script no longer reads is dropped from the file on the next --lower.
    ceilings = {} if args.reset else {
        page: {metric: value for metric, value in values.items() if metric in MARGIN}
        for page, values in stored["pages"].items()
    }
    failed = False
    print("| page | metric | reading | ceiling | |")
    print("|---|---|---|---|---|")
    for page, values in readings.items():
        for metric, value in values.items():
            ceiling = ceilings.get(page, {}).get(metric)
            verdict = "new" if ceiling is None else "ok" if value <= ceiling else "OVER"
            failed |= verdict == "OVER"
            wanted = round(value * MARGIN[metric], 2)
            if args.lower and (ceiling is None or wanted < ceiling):
                ceilings.setdefault(page, {})[metric] = wanted
                verdict += f", ceiling now {wanted}"
            print(f"| {page} | {metric} | {value:.2f} | {'' if ceiling is None else ceiling} | {verdict} |")

    if args.lower:
        CEILINGS.write_text(json.dumps({"machine": machine, "pages": ceilings}, indent=1) + "\n")
    if failed:
        print("\nover a ceiling: find the cost, or say in the commit why it is worth it and raise "
              "the ceiling by hand in bench/ceilings.json")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
