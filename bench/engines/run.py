#!/usr/bin/env python3
"""The same scripts in four engines: time to start, time to run, peak memory.

    bench/engines/run.py [--runs 5] [--json out.json]

Builds the harness (the first build downloads V8's prebuilt library) and prints one table.
`parse` is generated here: about 1 MiB of functions of which a handful run, which is what a
page's bundle mostly is.
"""
import argparse
import json
import pathlib
import statistics
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
ENGINES = ["boa", "quickjs", "v8-jitless", "v8"]
SCRIPTS = ["startup", "parse", "objects", "json", "strings"]


def bundle() -> str:
    parts = ["(function () { const table = {};"]
    for i in range(9000):
        parts.append(
            f"table.f{i} = function (a, b) {{ const x = a * {i % 97} + b; if (x > {i}) {{ return x - {i % 13}; }} "
            f"const list = [a, b, x]; return list.map((v) => v + {i % 5}).join('-') + '{i}'; }};")
    parts.append("let sum = 0; for (let i = 0; i < 9000; i += 300) sum += String(table['f' + i](i, 2)).length;"
                 " return sum; })()")
    return "\n".join(parts)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--json")
    args = parser.parse_args()

    (HERE / "js" / "parse.js").write_text(bundle())
    build = subprocess.run(["cargo", "build", "--release", "--manifest-path", str(HERE / "Cargo.toml")])
    if build.returncode != 0:
        sys.exit("the harness did not build")
    binary = HERE / "target" / "release" / "engines"

    raw, values = [], {}
    print("| script | engine | start ms | run ms | peak memory MiB | threads |")
    print("|---|---|---|---|---|---|")
    for script in SCRIPTS:
        for engine in ENGINES:
            runs = []
            for _ in range(args.runs):
                out = subprocess.run([str(binary), engine, str(HERE / "js" / f"{script}.js")],
                                     capture_output=True, text=True)
                if out.returncode != 0:
                    sys.exit(f"{engine} on {script}: {out.stderr.strip()[-400:]}")
                runs.append(json.loads(out.stdout))
            values.setdefault(script, set()).add(runs[0]["value"])
            raw.append({"script": script, "engine": engine, "runs": runs})
            med = lambda key: statistics.median(run[key] for run in runs)
            print(f"| {script} | {engine} | {med('start_ms'):.2f} | {med('run_ms'):.1f} | "
                  f"{med('peak_rss_kib') / 1024:.1f} | {med('threads'):.0f} |")
    for script, seen in values.items():
        if len(seen) != 1:
            sys.exit(f"{script}: the engines disagree on the answer: {seen}")
    if args.json:
        pathlib.Path(args.json).write_text(json.dumps({"runs": args.runs, "raw": raw}, indent=1))


if __name__ == "__main__":
    main()
