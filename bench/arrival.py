#!/usr/bin/env python3
"""How long does a page arriving hold the window's thread?

While that thread is busy the window can do nothing else: no key, no scroll, no paint of the
page that is still on screen. `wisp --headless --arrival` opens a blank tab on the window's
own code, with no window, goes to the page, and times every turn of its loop:

  longest   the longest single turn, in ms: the worst freeze a person could feel
  busy      all turns together
  shown     from asking for the page to the end of the first frame with the page in it
  private   private memory when the page has settled

Two variants run turn about, as in bench/ab.py:

  bench/arrival.py --a-env WISP_LOAD_THREAD=0        # all on the window's thread, against now
  bench/arrival.py --a old/wisp --b target/release/wisp --runs 15
  bench/arrival.py --wisp-args="--loads 5" ...       # the fifth arrival in one tab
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

FIELDS = [("longest_ms", "longest"), ("busy_ms", "busy"), ("shown_ms", "shown")]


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
    ap.add_argument("--wisp-args", default="", help="more arguments for both, such as '--loads 5'")
    ap.add_argument("--json")
    args = ap.parse_args()

    if not (PAGES / "article.html").exists():
        subprocess.run([sys.executable, str(HERE / "gen_pages.py")], check=True, stdout=subprocess.DEVNULL)
    server = serve()
    port = server.server_address[1]
    variants = [(args.a_name, args.a, env_of(args.a_env)), (args.b_name, args.b, env_of(args.b_env))]
    w, h = SIZE
    raw = []
    for page in args.pages.split(","):
        url = f"http://127.0.0.1:{port}/{page}.html"
        for run in range(args.runs):
            for name, binary, env in variants:
                cmd = [binary, "--headless", "--arrival", "--size", f"{w}x{h}", *args.wisp_args.split(), url]
                out = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=120)
                try:
                    reading = json.loads(out.stdout.strip().splitlines()[-1])
                except (IndexError, ValueError):
                    sys.exit(f"{name} on {page}: {(out.stderr or out.stdout).strip()[-300:]}")
                raw.append({"page": page, "variant": name, "run": run, **reading})

    def col(page, name, key):
        return [r[key] for r in raw if r["page"] == page and r["variant"] == name]

    def cell(values):
        return f"{statistics.median(values):.1f} ({min(values):.1f}-{max(values):.1f})"

    print(f"{args.runs} runs each, turn about; median (least-most); ms, private memory in MiB\n")
    print("| page | | " + " | ".join(label for _, label in FIELDS) + " | private | threads |")
    print("|---|---|" + "---|" * (len(FIELDS) + 2))
    for page in args.pages.split(","):
        for name, _, _ in variants:
            cells = [cell(col(page, name, key)) for key, _ in FIELDS]
            cells.append(cell([v / 1024 for v in col(page, name, "anon_kib")]))
            cells.append(f"{statistics.median(col(page, name, 'threads')):.0f}")
            print(f"| {page} | {name} | " + " | ".join(cells) + " |")
    if args.json:
        Path(args.json).write_text(json.dumps({"runs": args.runs, "args": args.wisp_args, "readings": raw}, indent=1) + "\n")


if __name__ == "__main__":
    main()
