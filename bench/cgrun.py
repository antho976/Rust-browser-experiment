#!/usr/bin/env python3
"""Run one command and report what its whole process tree cost.

`measure.py` starts this inside a fresh cgroup (a transient systemd unit), so every process the
command spawns is in the cgroup and nothing else is: a browser with eight helper processes is
counted whole. Prints one line of JSON.

  cpu_ms        CPU time of the tree, from the cgroup's own counter (exact)
  wall_ms       launch to exit of the command
  peak_pss_kib  highest sum of proportional set sizes seen, sampled every 10 ms
  peak_anon_kib the anonymous part of that: memory the tree allocated, which no already-running
                copy of the same browser can make look smaller by sharing its libraries
"""
import json
import os
import resource
import signal
import subprocess
import sys
import time

INTERVAL = 0.01


def cgroup_dir():
    with open("/proc/self/cgroup") as f:
        return "/sys/fs/cgroup" + f.read().strip().split("::", 1)[1]


def pids(cg, me):
    try:
        with open(cg + "/cgroup.procs") as f:
            return [int(p) for p in f.read().split() if int(p) != me]
    except OSError:
        return []


def pss(pid):
    total = anon = 0
    try:
        with open(f"/proc/{pid}/smaps_rollup") as f:
            for line in f:
                if line.startswith("Pss:"):
                    total = int(line.split()[1])
                elif line.startswith("Pss_Anon:"):
                    anon = int(line.split()[1])
    except OSError:
        pass
    return total, anon


def cpu_usec(cg):
    with open(cg + "/cpu.stat") as f:
        for line in f:
            if line.startswith("usage_usec"):
                return int(line.split()[1])
    return 0


def main():
    timeout = float(sys.argv[1])
    cmd = sys.argv[3:]
    cg, me = cgroup_dir(), os.getpid()

    start = time.monotonic()
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    peak = peak_anon = peak_procs = 0
    timed_out = False
    while proc.poll() is None:
        ps = pids(cg, me)
        total = anon = 0
        for p in ps:
            t, a = pss(p)
            total += t
            anon += a
        if total > peak:
            peak, peak_anon = total, anon
        peak_procs = max(peak_procs, len(ps))
        if time.monotonic() - start > timeout:
            timed_out = True
            break
        try:
            # Waiting on the process, not sleeping, so its exit is seen at once.
            proc.wait(timeout=INTERVAL)
        except subprocess.TimeoutExpired:
            pass
    wall_ms = (time.monotonic() - start) * 1000

    # Helpers can outlive the main process by a moment; their CPU still belongs to the run.
    deadline = time.monotonic() + (0 if timed_out else 3)
    while pids(cg, me) and time.monotonic() < deadline:
        time.sleep(0.01)
    for p in pids(cg, me):
        try:
            os.kill(p, signal.SIGKILL)
        except OSError:
            pass
    time.sleep(0.02)

    own = resource.getrusage(resource.RUSAGE_SELF)
    own_usec = (own.ru_utime + own.ru_stime) * 1e6
    print(json.dumps({
        "ok": proc.returncode == 0 and not timed_out,
        "exit": proc.returncode,
        "timed_out": timed_out,
        "wall_ms": round(wall_ms, 1),
        "cpu_ms": round((cpu_usec(cg) - own_usec) / 1000, 1),
        "peak_pss_kib": peak,
        "peak_anon_kib": peak_anon,
        "peak_procs": peak_procs,
    }))


if __name__ == "__main__":
    main()
