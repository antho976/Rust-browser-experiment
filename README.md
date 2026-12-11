# Wisp

An experiment: how little CPU and memory can a web browser use? Wisp is written in Rust and
assembled from existing engine parts, with every choice measured against Firefox and Chromium on
the same machine. "Wisp" is a working name.

It is early. Today it opens a window with a URL bar, back, forward and reload, and reads
pages that need no script: it loads a page, styles it, lays it out and paints it. There is no
JavaScript, no video and no tabs yet; `docs/PLAN.md` has the phases, ending at YouTube.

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

With a window open on the article and nobody touching it (median of 3,
`docs/perf/REST-2026-12-10.md`):

| | CPU ms per s | wakeups per s | memory MiB | processes |
|---|---|---|---|---|
| Wisp | 0.00 | 0 | 65 | 1 |
| Chromium 158 | 0.59 | 89 | 248 | 14 |

Firefox gave no stable at-rest reading and is left out of that table.

These pages need no JavaScript, and Wisp cannot run any yet. The gap will narrow as Wisp learns
to do what the others already do; the point of the harness is to watch it happen.

## Build, run, measure

```sh
cargo build --release
target/release/wisp https://news.ycombinator.com/           # a window
target/release/wisp --headless --screenshot out.png --stats https://news.ycombinator.com/
bench/measure.py                 # cold loads: Wisp, Firefox and Chromium on the generated corpus
bench/rest.py                    # the three with a window open, at rest
```

In the window: Ctrl+L for the URL bar, Alt+Left and Alt+Right for back and forward, F5 or
Ctrl+R to reload.

Both harnesses need Linux with systemd (each launch runs in its own cgroup) and never show a
window: `rest.py` opens them inside a private `kwin_wayland --virtual`. To find where time goes: `cargo build --profile quick --features profile`, then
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
| rasterising | vello_cpu, into a shared-memory window buffer (no GPU context) |
| window and input | winit, through `blitz-shell` |
| network | reqwest, rustls |

`vendor/` holds dependencies carried with a fix, under their own licenses; the change is marked
`wisp:` in the source and its measurement is in `docs/perf/`.
