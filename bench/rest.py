#!/usr/bin/env python3
"""Measure browsers at rest: a window open on a page, nobody touching it.

Each browser opens its real window inside a private, invisible compositor (`kwin_wayland
--virtual`): nothing appears on a screen. It runs in its own cgroup, so helper processes are
counted. After a settling time, the harness watches for a while and reports:

  cpu_ms_per_s   CPU time used per second of doing nothing
  wakeups_per_s  voluntary context switches per second, all threads: how often it wakes up
  pss / anon     memory held (see cgrun.py for the two columns)

  bench/rest.py                              # every browser on the article page, 3 runs
  bench/rest.py --browsers wisp --pages hello,article --watch 30
"""
import argparse
import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from cgrun import pss  # noqa: E402
from measure import HERE, PAGES, ROOT, SIZE, firefox_profile, serve  # noqa: E402


def start_compositor():
    sock = f"wisp-rest-{os.getpid()}"
    proc = subprocess.Popen(
        ["kwin_wayland", "--virtual", "--no-lockscreen", f"--socket={sock}",
         "--width", str(SIZE[0]), "--height", str(SIZE[1])],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    path = Path(os.environ["XDG_RUNTIME_DIR"]) / sock
    for _ in range(200):
        if path.exists():
            return proc, sock
        time.sleep(0.05)
    proc.kill()
    sys.exit("the private compositor did not start")


def browsers(wisp):
    """Name -> (command for a URL and a fresh profile directory, extra environment).

    Every run gets a new profile: the harness stops a browser by killing it, and one that finds
    its last session "crashed" restores it on the next launch and measures as several.
    """
    table = {}
    if wisp:
        table["wisp"] = (lambda url, prof: [wisp, "--fullscreen", url], {})
    ff = shutil.which("firefox")
    if ff:
        def firefox(url, prof):
            firefox_profile(prof, True)
            return [ff, "--no-remote", "--profile", str(prof), url]
        table["firefox"] = (firefox, {"MOZ_ENABLE_WAYLAND": "1"})
    cr = shutil.which("chromium") or shutil.which("google-chrome-stable")
    if cr:
        table["chromium"] = (lambda url, prof: [cr, "--ozone-platform=wayland", f"--user-data-dir={prof}",
                                                "--no-first-run", "--no-default-browser-check", url], {})
    return table


def cgroup_of(unit):
    out = subprocess.run(["systemctl", "--user", "show", "-p", "ControlGroup", "--value", unit],
                         capture_output=True, text=True).stdout.strip()
    return Path("/sys/fs/cgroup" + out) if out else None


def read(cg):
    """CPU microseconds, voluntary context switches, PSS, anonymous PSS, processes, threads."""
    cpu = 0
    for line in (cg / "cpu.stat").read_text().splitlines():
        if line.startswith("usage_usec"):
            cpu = int(line.split()[1])
    pids = [int(p) for p in (cg / "cgroup.procs").read_text().split()]
    switches = threads = total = anon = 0
    for pid in pids:
        t, a = pss(pid)
        total += t
        anon += a
        for task in Path(f"/proc/{pid}/task").glob("*/status"):
            try:
                for line in task.read_text().splitlines():
                    if line.startswith("voluntary_ctxt_switches"):
                        switches += int(line.split()[1])
                threads += 1
            except OSError:
                pass
    return cpu, switches, total, anon, len(pids), threads


def run_once(name, cmd, extra_env, sock, settle, watch):
    unit = f"wisp-rest-{os.getpid()}-{int(time.time() * 1000) % 100000}"
    env = {k: os.environ[k] for k in ("HOME", "PATH", "XDG_RUNTIME_DIR") if k in os.environ}
    # Only the private compositor is reachable: no DISPLAY, and WAYLAND_DISPLAY is ours.
    env.update(WAYLAND_DISPLAY=sock, **extra_env)
    start = ["systemd-run", "--user", "--quiet", "--collect", f"--unit={unit}",
             *[f"--setenv={k}={v}" for k, v in env.items()], *cmd]
    subprocess.run(start, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        time.sleep(settle)
        cg = cgroup_of(unit)
        if not cg or not cg.exists():
            return {"ok": False, "error": "exited before it settled"}
        cpu0, sw0, *_ = read(cg)
        t0 = time.monotonic()
        time.sleep(watch)
        cpu1, sw1, total, anon, procs, threads = read(cg)
        secs = time.monotonic() - t0
        return {"ok": procs > 0, "cpu_ms_per_s": (cpu1 - cpu0) / 1000 / secs,
                "wakeups_per_s": (sw1 - sw0) / secs, "pss_kib": total, "anon_kib": anon,
                "procs": procs, "threads": threads}
    finally:
        subprocess.run(["systemctl", "--user", "stop", unit],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--browsers", default="")
    ap.add_argument("--pages", default="article")
    ap.add_argument("--wisp", default=str(ROOT / "target" / "release" / "wisp"))
    ap.add_argument("--settle", type=float, default=8, help="seconds to wait after launch")
    ap.add_argument("--watch", type=float, default=20, help="seconds to watch")
    args = ap.parse_args()

    if not (PAGES / "article.html").exists():
        subprocess.run([sys.executable, str(HERE / "gen_pages.py")], check=True, stdout=subprocess.DEVNULL)
    server = serve()
    port = server.server_address[1]
    pages = {p: f"http://127.0.0.1:{port}/{p}.html" for p in args.pages.split(",")}

    compositor, sock = start_compositor()
    runs = []
    try:
        with tempfile.TemporaryDirectory(prefix="wisp-rest-", dir=HERE / "out") as tmp:
            table = browsers(args.wisp if Path(args.wisp).exists() else None)
            names = [b for b in (args.browsers.split(",") if args.browsers else table) if b in table]
            for i in range(args.runs):
                for page, url in pages.items():
                    for b in names:
                        make, env = table[b]
                        profile = Path(tmp) / f"{b}-{page}-{i}"
                        r = run_once(b, make(url, profile), env, sock, args.settle, args.watch)
                        r.update(browser=b, page=page, run=i)
                        runs.append(r)
                        print(f"  {i + 1}/{args.runs} {page:10} {b:10} "
                              + (f"{r['cpu_ms_per_s']:7.2f} cpu-ms/s {r['wakeups_per_s']:8.1f} wakeups/s "
                                 f"{r['pss_kib'] / 1024:7.1f} MiB" if r["ok"] else f"FAILED {r}"),
                              file=sys.stderr)
    finally:
        compositor.terminate()

    out = HERE / "out" / f"rest-{time.strftime('%Y%m%d-%H%M%S')}.json"
    meta = {"when": time.strftime("%Y-%m-%d %H:%M:%S"), "viewport": SIZE, "runs": args.runs,
            "settle_s": args.settle, "watch_s": args.watch}
    out.write_text(json.dumps({"meta": meta, "runs": runs}, indent=1))

    med = lambda rs, k: statistics.median(r[k] for r in rs)
    print("\n| page | browser | CPU ms per s | wakeups per s | PSS MiB | anon MiB | processes | threads | ok |")
    print("|---|---|---|---|---|---|---|---|---|")
    for page in pages:
        for b in names:
            every = [r for r in runs if r["page"] == page and r["browser"] == b]
            rs = [r for r in every if r["ok"]]
            if not rs:
                print(f"| {page} | {b} | failed | | | | | | 0/{len(every)} |")
                continue
            print(f"| {page} | {b} | {med(rs, 'cpu_ms_per_s'):.2f} | {med(rs, 'wakeups_per_s'):.1f} "
                  f"| {med(rs, 'pss_kib') / 1024:.1f} | {med(rs, 'anon_kib') / 1024:.1f} "
                  f"| {max(r['procs'] for r in rs)} | {max(r['threads'] for r in rs)} | {len(rs)}/{len(every)} |")
    print(f"\nraw runs: {out.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
