#!/usr/bin/env python3
"""Two variants of Wisp on the corpus, run turn about: what did a change cost or save?

A variant is a binary and, optionally, environment variables. Each page is loaded cold by A,
then by B, then by A again, so that whatever else the machine is doing lands on both. The
readings are Wisp's own (`--stats`, `--scroll-frames`): CPU time, wall time, private memory
(`anon`, which does not depend on where the binary's file sits), peak resident set, threads,
and the cost of one frame of scrolling.

  bench/ab.py --a old/wisp --b target/release/wisp
  bench/ab.py --b-env WISP_HUGE_PAGES=1            # one binary, one setting changed
  bench/ab.py --runs 15 --pages article,table --json docs/perf/raw/<name>.json
  bench/ab.py --wisp-args="--loads 2" ...          # the second page in a running process

A difference smaller than the spread printed beside it is not a result.
"""
import argparse
import json
import os
import statistics
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from measure import HERE, PAGES, ROOT, SIZE, serve  # noqa: E402


def env_of(pairs):
    env = dict(os.environ)
    for pair in pairs:
        key, _, value = pair.partition("=")
        env[key] = value
    return env


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    default = str(ROOT / "target" / "release" / "wisp")
    ap.add_argument("--a", default=default)
    ap.add_argument("--b", default=default)
    ap.add_argument("--a-env", action="append", default=[], metavar="KEY=VALUE")
    ap.add_argument("--b-env", action="append", default=[], metavar="KEY=VALUE")
    ap.add_argument("--a-name", default="A")
    ap.add_argument("--b-name", default="B")
    ap.add_argument("--runs", type=int, default=9)
    ap.add_argument("--pages", default="hello,article,table,cards,app")
    ap.add_argument("--no-scroll", action="store_true", help="skip the scroll frames")
    ap.add_argument("--wisp-args", default="", help="more arguments for both, such as '--loads 2'")
    ap.add_argument("--json")
    args = ap.parse_args()

    if not (PAGES / "article.html").exists():
        subprocess.run([sys.executable, str(HERE / "gen_pages.py")], check=True, stdout=subprocess.DEVNULL)
    server = serve()
    port = server.server_address[1]
    variants = [(args.a_name, args.a, env_of(args.a_env)), (args.b_name, args.b, env_of(args.b_env))]
    w, h = SIZE
    more = args.wisp_args.split()
    raw = []

    print("| page | | CPU ms | wall ms | private MiB | peak resident MiB | threads | scroll frame ms |")
    print("|---|---|---|---|---|---|---|---|")
    for page in args.pages.split(","):
        url = f"http://127.0.0.1:{port}/{page}.html"
        loads = {name: [] for name, _, _ in variants}
        frames = {name: [] for name, _, _ in variants}
        for _ in range(args.runs):
            for name, binary, env in variants:
                out = subprocess.run([binary, "--headless", "--size", f"{w}x{h}", *more, "--stats", url],
                                     capture_output=True, text=True, env=env)
                if out.returncode != 0:
                    sys.exit(f"{name} on {page}: {out.stderr.strip()[-300:]}")
                loads[name].append(json.loads(out.stdout.splitlines()[-1]))
        for _ in range(0 if args.no_scroll else 3):
            for name, binary, env in variants:
                out = subprocess.run([binary, "--headless", "--size", f"{w}x{h}", "--scroll-frames", "600", url],
                                     capture_output=True, text=True, env=env, check=True).stdout
                frames[name].append(json.loads(out.splitlines()[0])["frame_p50_ms"])
        for name, _, _ in variants:
            runs = loads[name]
            cpu = [run["user_ms"] + run["sys_ms"] for run in runs]
            wall = [run["total_ms"] for run in runs]
            # A build from before `anon_kib` was reported has none to give.
            anon = [run.get("anon_kib", 0) / 1024 for run in runs]
            peak = [run["peak_rss_kib"] / 1024 for run in runs]
            spread = lambda values, digits: (f"{statistics.median(values):.{digits}f} "
                                             f"({min(values):.{digits}f} to {max(values):.{digits}f})")
            scroll = f"{statistics.median(frames[name]):.2f}" if frames[name] else ""
            print(f"| {page} | {name} | {spread(cpu, 0)} | {spread(wall, 0)} | {spread(anon, 1)} | "
                  f"{statistics.median(peak):.1f} | {statistics.median(run['threads'] for run in runs):.0f} | {scroll} |")
            raw.append({"page": page, "variant": name, "loads": runs, "scroll_frame_p50_ms": frames[name]})

    if args.json:
        Path(args.json).write_text(json.dumps({
            "a": {"name": args.a_name, "env": args.a_env}, "b": {"name": args.b_name, "env": args.b_env},
            "runs": args.runs, "wisp_args": more, "raw": raw}, indent=1) + "\n")


if __name__ == "__main__":
    main()
