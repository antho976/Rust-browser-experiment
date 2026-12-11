# Working in this repository

Wisp is an experiment in how little CPU and memory a browser can use. Read `docs/PLAN.md`
first: the phases, the rules of the experiment, the budgets and the open leads.

## Verifying a change

```sh
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
bench/measure.py --browsers wisp          # cold load of the corpus, Wisp only: about 10 s
bench/rest.py --browsers wisp             # a window at rest, in a hidden compositor
```

`cargo test` drives the browser document (toolbar, navigation, scrolling) with no window: put
new window behaviour there first.

Look at what it painted: `target/release/wisp --headless --screenshot out.png <page>` and read
the PNG. A change that alters rendering says so; one that should not is checked by comparing
screenshots byte for byte.

## Performance is the point

- No performance claim without a before and an after from the same machine and the `release`
  profile. `quick` is for diagnosis only. Readings go in `docs/perf/` in the existing format,
  raw runs beside them.
- Compare with Firefox and Chromium when the change could move the comparison
  (`bench/measure.py` with no `--browsers`).
- Find the cost before changing code. `perf` and valgrind do not work in agent sessions on the
  owner's machine; use `--features profile` with `WISP_PROFILE=out.svg`, and
  `--features phase-times` for Blitz's own breakdown of a style-and-layout pass.
- Anything that adds a thread, a cache, a timer or a dependency states its cost at rest.

## Never open a window on the desktop

Tests and measurements run headless. When a real window is needed, open it only inside a
virtual compositor (`kwin_wayland --virtual --no-lockscreen --socket=<name>`, then run with
`WAYLAND_DISPLAY=<name>` and no `DISPLAY`), never on the owner's screen, and wrap the run in
`timeout`. With `WISP_SHOT=<png>` set, F12 writes what the window shows to that file. The owner
opens it on their own screen, or asks for it.

## Dependencies

Borrow engine parts; rewrite one only when a profile says it is the cost. A dependency that
needs a fix is copied into `vendor/`, patched in through `[patch.crates-io]`, with the change
marked `wisp:` in its source and the measurement in `docs/perf/`. The Blitz crates are pinned
to one git revision (its JavaScript binding is not published): move them together.

## Commits

One commit per one or two features. Push to `dev`.
