# Wisp

An experiment: how little CPU and memory can a web browser use? Wisp is written in Rust and
assembled from existing engine parts, with every choice measured against Firefox and Chromium on
the same machine. "Wisp" is a working name.

It is early. Today it opens a window with tabs, a URL bar, back, forward and reload, reads
static pages, and runs the scripts of small script-driven ones. Much of the web platform is
missing, and there is no video; `docs/PLAN.md` has the phases, ending at YouTube.

## Readings

On a Ryzen 7 9800X3D, 1280x800, 2026-12-10. CPU and memory are for the whole process tree.
Method, raw runs and caveats are in `docs/perf/`.

Cold launch to the first viewport written as a PNG, median of 9
(`raw/2026-12-11-cold-three-browsers.json`; memory is peak PSS):

| page | | wall ms | CPU ms | peak memory MiB |
|---|---|---|---|---|
| tiny page | Wisp | 28 | 24 | 24 |
| | Firefox 161 | 346 | 424 | 211 |
| | Chromium 158 | 224 | 306 | 216 |
| long article | Wisp | 58 | 55 | 34 |
| | Firefox 161 | 367 | 460 | 220 |
| | Chromium 158 | 276 | 335 | 216 |
| 2,000-row table | Wisp | 141 | 138 | 101 |
| | Firefox 161 | 414 | 570 | 276 |
| | Chromium 158 | 409 | 501 | 285 |
| 600 cards with shadows | Wisp | 79 | 74 | 52 |
| | Firefox 161 | 381 | 517 | 261 |
| | Chromium 158 | 330 | 389 | 216 |
| page built by its script | Wisp | 150 | 68 | 47 |
| | Firefox 161 | 355 | 439 | 216 |
| | Chromium 158 | 244 | 340 | 217 |

A window open on the article and nobody touching it, median of 3 (`ARRIVAL-2026-12-10.md` for
Wisp, `REST-2026-12-10.md` for Chromium, which was not run again):

| | CPU ms per s | wakeups per s | memory MiB | processes |
|---|---|---|---|---|
| Wisp | 0.00 | 0 | 46 | 1 |
| Chromium 158 | 0.59 | 89 | 248 | 14 |

Firefox gave no stable at-rest reading and is left out of that table.

A page arriving in a window that is already open, the longest the window's thread is held
(`bench/arrival.py`, `ARRIVAL-2026-12-10.md`): 2 to 6 ms for the four pages without scripts
(the table was 92 ms before pages were laid out on a thread of their own), 15 ms for the page
built by its script. The other two browsers have not been measured this way.

**Where Wisp loses: scrolling.** The wheel turning 60 times a second, CPU ms per second, median
of 3 (`PACING-2026-12-10.md` for Wisp; the others from `SCROLL-2026-12-10.md`, not run again):

| page | Wisp | Chromium 158 | Firefox 161 |
|---|---|---|---|
| long article | 108 | 78 | 103 |
| 600 cards with shadows | 192 | 104 | 131 |

It paints on the CPU and repaints the whole window every frame. Those numbers were 208 and 650
at the start of the day, before a glyph cache, a shadow clip and painting at the screen's pace.

**And scripts.** The engine Wisp runs, Boa, is 3.5 to 31 times slower than QuickJS on the same
scripts and uses up to 7 times the memory (`ENGINES-2026-12-10.md`). The script-built page
above is small enough not to show it.

The pages here are small. The gap will narrow as Wisp learns to do what the others already do;
the point of the harness is to watch it happen.

## Build, run, measure

```sh
cargo build --profile contained
target/contained/wisp https://news.ycombinator.com/         # a window, to browse with

cargo build --release                                        # the build every reading comes from
target/release/wisp --headless --screenshot out.png --stats https://news.ycombinator.com/
bench/measure.py                 # cold loads: Wisp, Firefox and Chromium on the generated corpus
bench/rest.py                    # the three with a window open, at rest; --scroll for scrolling
bench/ratchet.py                 # fail if Wisp costs more than bench/ceilings.json
bench/ab.py --a old/wisp         # two builds or two settings, run turn about on the corpus
bench/revisit.py                 # a second visit, with and without the disk cache
bench/arrival.py                 # how long a page arriving holds the window's thread
bench/engines/run.py             # Boa, QuickJS and V8 on the same scripts
```

`wisp --headless --eval '<js>' <page>` prints what an expression is worth in the loaded page;
`bench/probe/` uses it to list the web APIs that are missing.

`contained` shows a page that crashes the engine as a crashed tab; `release` exits, and is up
to 30 % faster at layout for it (`docs/perf/JS-2026-12-10.md`).

In the window: Ctrl+T and Ctrl+W open and close a tab, Ctrl+Tab moves between them; Ctrl+L for
the URL bar; Alt+Left and Alt+Right for back and forward; F5 or Ctrl+R to reload, Esc to stop a
load; Ctrl+F finds in the page (Enter, Shift+Enter, F3 step through the matches); Page Up and
Down, space, the arrows, Home and End scroll. `--no-js` runs no scripts. A tab out of sight
keeps its page and stops its timers.

The window keeps what servers send in `~/.cache/wisp/http` (`--cache-dir`, `--no-cache`); a
headless load keeps nothing unless told to. Wisp asks the kernel for small memory pages
whatever the system's setting (`WISP_HUGE_PAGES=1` to leave it alone; `docs/perf/MEMORY-2026-12-10.md`),
and gives freed memory back to it at once (`docs/perf/ARRIVAL-2026-12-10.md`). A page is read,
and laid out if it runs no scripts, on a thread of its own, so the window stays live while
it arrives (`WISP_LOAD_THREAD=0` to compare).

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
| rasterising | vello_cpu, into a shared-memory window buffer (no GPU context); `vendor/vello_cpu` and `vendor/anyrender_vello_cpu` each carry one fix |
| JavaScript | [Boa](https://boajs.dev), through Blitz's `blitz-vibey-script` bindings (carried in `vendor/` with changes), for pages that have a script |
| window and input | winit, through `blitz-shell` |
| network | reqwest, rustls, through `blitz-net` (carried in `vendor/` with one change); `http-cache` and `cacache` for the disk cache |

`vendor/` holds dependencies carried with a change, under their own licenses; `vendor/README.md`
lists them, each change is marked `wisp:` in the source and its measurement is in `docs/perf/`.
