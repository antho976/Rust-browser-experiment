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

Cold launch to the first viewport written as a PNG, median of 9 (`JS-2026-12-10.md`,
`BASELINE-2026-12-10.md`):

| page | | wall ms | CPU ms | peak memory MiB |
|---|---|---|---|---|
| tiny page | Wisp | 28 | 24 | 34 |
| | Firefox 161 | 353 | 415 | 205 |
| | Chromium 158 | 229 | 306 | 200 |
| long article | Wisp | 58 | 54 | 64 |
| | Firefox 161 | 369 | 444 | 215 |
| | Chromium 158 | 297 | 336 | 198 |
| 2,000-row table | Wisp | 126 | 121 | 138 |
| | Firefox 161 | 404 | 528 | 236 |
| | Chromium 158 | 399 | 498 | 271 |
| page built by its script | Wisp | (214) | 62 | 68 |
| | Firefox 161 | 358 | 432 | 209 |
| | Chromium 158 | 243 | 346 | 201 |

Wisp's wall time on the script-built page includes up to 250 ms of running the page's timers
before the picture is taken, which the others do not do.

A window open on the article and nobody touching it, median of 3 (`REST-2026-12-10.md`,
`SCROLL-2026-12-10.md`):

| | CPU ms per s | wakeups per s | memory MiB | processes |
|---|---|---|---|---|
| Wisp | 0.00 | 0 | 73 | 1 |
| Chromium 158 | 0.59 | 89 | 248 | 14 |

Firefox gave no stable at-rest reading and is left out of that table.

**Where Wisp loses: scrolling.** The wheel turning 60 times a second, CPU ms per second, median
of 3 (`SCROLL-2026-12-10.md`):

| page | Wisp | Chromium 158 | Firefox 161 |
|---|---|---|---|
| long article | 123 | 78 | 103 |
| 600 cards with shadows | 283 | 104 | 131 |

It paints on the CPU and repaints the whole window every frame. Those numbers were 208 and 650
before a glyph cache and a shadow clip; it dropped no frame in either state.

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
```

`contained` shows a page that crashes the engine as a crashed tab; `release` exits, and is up
to 30 % faster at layout for it (`docs/perf/JS-2026-12-10.md`).

In the window: Ctrl+T and Ctrl+W open and close a tab, Ctrl+Tab moves between them; Ctrl+L for
the URL bar; Alt+Left and Alt+Right for back and forward; F5 or Ctrl+R to reload; Page Up and
Down, space, the arrows, Home and End scroll. `--no-js` runs no scripts. A tab out of sight
keeps its page and stops its timers.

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
| JavaScript | [Boa](https://boajs.dev), through Blitz's `blitz-vibey-script` bindings, for pages that have a script |
| window and input | winit, through `blitz-shell` |
| network | reqwest, rustls |

`vendor/` holds dependencies carried with a fix, under their own licenses; the change is marked
`wisp:` in the source and its measurement is in `docs/perf/`.
