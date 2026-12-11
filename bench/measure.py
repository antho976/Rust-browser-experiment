#!/usr/bin/env python3
"""Measure browsers loading the corpus: cold launch to the first viewport written as a PNG.

Each run starts a fresh process with no window (nothing is ever opened on a screen), inside its
own cgroup, and records wall time, CPU time and peak memory for the whole process tree. Runs are
interleaved across browsers so drift on the machine lands on all of them alike.

  bench/measure.py                      # every browser, the generated corpus, 5 runs
  bench/measure.py --runs 9 --browsers wisp,firefox-nojs --pages article,table
  bench/measure.py --pages https://news.ycombinator.com/     # a live page: wall time is noise

Raw runs go to bench/out/, the summary table to stdout.
"""
import argparse
import functools
import http.server
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
PAGES = HERE / "out" / "pages"
SIZE = (1280, 800)

FIREFOX_PREFS = {
    "browser.shell.checkDefaultBrowser": False,
    "browser.aboutwelcome.enabled": False,
    "datareporting.policy.dataSubmissionEnabled": False,
    "toolkit.telemetry.reportingpolicy.firstRun": False,
    "app.update.enabled": False,
    "browser.startup.homepage_override.mstone": "ignore",
    "browser.sessionstore.resume_from_crash": False,
}


def firefox_profile(path, js):
    path.mkdir(parents=True, exist_ok=True)
    prefs = dict(FIREFOX_PREFS, **{"javascript.enabled": js})
    lines = [f'user_pref("{k}", {json.dumps(v)});' for k, v in prefs.items()]
    (path / "user.js").write_text("\n".join(lines) + "\n")


def browsers(tmp, wisp):
    w, h = SIZE
    table = {}
    if wisp:
        table["wisp"] = lambda url, png: [
            wisp, "--headless", "--size", f"{w}x{h}", "--screenshot", png, url]
    ff = shutil.which("firefox")
    if ff:
        for name, js in (("firefox", True), ("firefox-nojs", False)):
            prof = tmp / name
            firefox_profile(prof, js)
            table[name] = lambda url, png, prof=prof: [
                ff, "--headless", "--no-remote", "--profile", str(prof),
                "--window-size", f"{w},{h}", "--screenshot", png, url]
    cr = shutil.which("chromium") or shutil.which("google-chrome-stable")
    if cr:
        # No script-off variant: headless Chromium writes no screenshot with scripting disabled.
        prof = tmp / "chromium"
        table["chromium"] = lambda url, png: [
            cr, "--headless=new", f"--user-data-dir={prof}", "--no-first-run",
            "--no-default-browser-check", "--hide-scrollbars", f"--window-size={w},{h}",
            f"--screenshot={png}", url]
    return table


def run_once(cmd, timeout):
    env = [f"--setenv={k}={os.environ[k]}" for k in ("HOME", "PATH", "XDG_RUNTIME_DIR") if k in os.environ]
    full = ["systemd-run", "--user", "--wait", "--collect", "--quiet", "--pipe", *env,
            sys.executable, str(HERE / "cgrun.py"), str(timeout), "--", *cmd]
    out = subprocess.run(full, capture_output=True, text=True)
    try:
        return json.loads(out.stdout.strip().splitlines()[-1])
    except (IndexError, ValueError):
        return {"ok": False, "error": (out.stderr or out.stdout).strip()[-300:]}


def serve():
    handler = functools.partial(QuietHandler, directory=str(PAGES))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    # Headers and body leave together. Unbuffered they are two small packets, and on a
    # connection that has been used before the second waits about 40 ms for the first to be
    # acknowledged: a delay of this server's own, charged to whichever browser asked.
    wbufsize = 1 << 16

    def do_GET(self):
        super().do_GET()
        self.wfile.flush()

    def log_message(self, *args):
        pass


def med(values):
    return statistics.median(values) if values else float("nan")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--browsers", default="")
    ap.add_argument("--pages", default="hello,article,table,cards")
    ap.add_argument("--wisp", default=str(ROOT / "target" / "release" / "wisp"))
    ap.add_argument("--timeout", type=float, default=60)
    ap.add_argument("--label", default="")
    args = ap.parse_args()

    if not (PAGES / "article.html").exists():
        subprocess.run([sys.executable, str(HERE / "gen_pages.py")], check=True, stdout=subprocess.DEVNULL)

    server = serve()
    port = server.server_address[1]
    pages = {}
    for p in args.pages.split(","):
        if "://" in p:
            pages[p.split("://", 1)[1].strip("/").split("/")[0]] = p
        else:
            pages[p] = f"http://127.0.0.1:{port}/{p}.html"

    with tempfile.TemporaryDirectory(prefix="wisp-bench-", dir=HERE / "out") as tmp:
        tmp = Path(tmp)
        table = browsers(tmp, args.wisp if Path(args.wisp).exists() else None)
        names = [b for b in (args.browsers.split(",") if args.browsers else table) if b in table]
        png = str(tmp / "shot.png")

        # One unmeasured launch each: first-run profile setup is not what a load costs.
        for b in names:
            run_once(table[b](pages[next(iter(pages))], png), args.timeout)

        runs = []
        for i in range(args.runs):
            for page, url in pages.items():
                for b in names:
                    Path(png).unlink(missing_ok=True)
                    r = run_once(table[b](url, png), args.timeout)
                    r["ok"] = bool(r.get("ok")) and Path(png).exists() and Path(png).stat().st_size > 0
                    r.update(browser=b, page=page, run=i)
                    runs.append(r)
                    print(f"  {i + 1}/{args.runs} {page:10} {b:14} "
                          + (f"{r['wall_ms']:8.0f} ms {r['cpu_ms']:8.0f} cpu-ms {r['peak_pss_kib'] / 1024:7.1f} MiB"
                             if r["ok"] else f"FAILED {r}"), file=sys.stderr)

    meta = {
        "when": time.strftime("%Y-%m-%d %H:%M:%S"),
        "machine": platform.machine(),
        "kernel": platform.release(),
        "viewport": SIZE,
        "runs": args.runs,
        "label": args.label,
    }
    out = HERE / "out" / f"runs-{time.strftime('%Y%m%d-%H%M%S')}.json"
    out.write_text(json.dumps({"meta": meta, "runs": runs}, indent=1))

    print(f"\n| page | browser | wall ms (median, min-max) | CPU ms | peak PSS MiB | peak anon MiB | procs | ok |")
    print("|---|---|---|---|---|---|---|---|")
    for page in pages:
        for b in names:
            rs = [r for r in runs if r["page"] == page and r["browser"] == b and r["ok"]]
            n = len([r for r in runs if r["page"] == page and r["browser"] == b])
            if not rs:
                print(f"| {page} | {b} | failed | | | | | 0/{n} |")
                continue
            wall = [r["wall_ms"] for r in rs]
            print(f"| {page} | {b} | {med(wall):.0f} ({min(wall):.0f}-{max(wall):.0f}) "
                  f"| {med([r['cpu_ms'] for r in rs]):.0f} "
                  f"| {med([r['peak_pss_kib'] for r in rs]) / 1024:.1f} "
                  f"| {med([r['peak_anon_kib'] for r in rs]) / 1024:.1f} "
                  f"| {max(r['peak_procs'] for r in rs)} | {len(rs)}/{n} |")
    print(f"\nraw runs: {out.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
