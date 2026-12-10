# Wisp

An experiment: how little CPU and memory can a web browser use? Wisp is written in Rust and
assembled from existing engine parts, with every choice measured against Firefox and Chromium on
the same machine. "Wisp" is a working name.

It is early. Today it loads a page, styles it, lays it out and paints it with no window
(`--headless`), which is the mode all measuring runs in. There is no window, no JavaScript and
no video yet; `docs/PLAN.md` has the phases, ending at YouTube.

## First readings

Cold launch to the first viewport written as a PNG, median of 9 runs, 1280x800, on a Ryzen 7
9800X3D (2026-12-10). CPU and memory are for the whole process tree. Full table, method and
caveats: `docs/perf/BASELINE-2026-12-10.md`.

| page | | wall ms | CPU ms | peak memory MiB |
|---|---|---|---|---|
| tiny page | Wisp | 28 | 24 | 30 |
| | Firefox 161 | 352 | 431 | 210 |
| | Chromium 158 | 231 | 307 | 197 |
| long article | Wisp | 58 | 54 | 55 |
| | Firefox 161 | 365 | 492 | 232 |
| | Chromium 158 | 302 | 342 | 197 |
| 2,000-row table | Wisp | 123 | 122 | 134 |
| | Firefox 161 | 400 | 572 | 278 |
| | Chromium 158 | 402 | 505 | 273 |

These pages need no JavaScript, and Wisp cannot run any yet. The gap will narrow as Wisp learns
to do what the others already do; the point of the harness is to watch it happen.

## Build, run, measure

```sh
cargo build --release
target/release/wisp --headless --screenshot out.png --stats https://news.ycombinator.com/
bench/measure.py                 # Wisp, Firefox and Chromium on the generated corpus
```

`bench/measure.py` needs Linux with systemd (it runs each launch in its own cgroup) and never
opens a window. To find where time goes: `cargo build --profile quick --features profile`, then
`WISP_PROFILE=out.svg target/quick/wisp --headless <page>` writes a flame graph and prints the
hottest functions. It samples from inside the process, so it works where `perf` is not allowed.

## What it is made of

| part | from |
|---|---|
| DOM, style and layout glue, painting | [Blitz](https://github.com/DioxusLabs/blitz) (`blitz-dom`, `blitz-html`, `blitz-paint`) |
| HTML parsing | html5ever (Servo) |
| CSS parsing and cascade | Stylo (Firefox, Servo) |
| box layout | Taffy |
| text shaping and line breaking | Parley, with `vendor/fontique` carrying one fix |
| rasterising | vello_cpu |
| network | reqwest, rustls |

`vendor/` holds dependencies carried with a fix, under their own licenses; the change is marked
`wisp:` in the source and its measurement is in `docs/perf/`.
