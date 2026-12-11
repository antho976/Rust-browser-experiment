# Working in this repository

Wisp is an experiment in how little CPU and memory a browser can use. Read `docs/PLAN.md`
first: the phases, the rules of the experiment, the budgets and the open leads.

## Verifying a change

```sh
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
bench/ratchet.py                          # CPU, memory and scroll-frame ceilings: about 30 s
bench/measure.py --browsers wisp          # cold load of the corpus, Wisp only: about 10 s
bench/rest.py --browsers wisp             # a window at rest, in a hidden compositor
```

`bench/ratchet.py` fails when a page costs more than `bench/ceilings.json`. A change that is
meant to cost something says so in its commit and raises that ceiling by hand; one that makes
a page cheaper lowers them with `--lower`.

For a before and an after, `bench/ab.py` runs two builds, or one build with two settings
(`--b-env KEY=VALUE`), turn about on the corpus and prints the spread beside each median; add
`--wisp-args="--loads 2"` for what a second page costs a running browser. Compare two builds
by `anon_kib` (private memory), never by peak resident set: that one moves with where the
binary's file sits (`docs/perf/MEMORY-2026-12-10.md`).

`bench/arrival.py` is the same for the window's own code: how long a page arriving holds the
window's thread (`wisp --headless --arrival`), which is the number for anything that touches
how a page gets from the network to the screen. A page is made on the page thread and shown
on the window's: what a page needs from the window (its shell, its size) is given in
`Markup::join` on arrival, never taken when the page is asked for, because the first page of
a window is asked for before the window exists.

`cargo test` drives the browser document (toolbar, tabs, navigation, scrolling, scripts, the
corpus's script-built page) with no window: put new window behaviour there first. A gap in the
script bindings that is short to fill in JavaScript goes in the prelude, and where in the
prelude matters: `crates/wisp/src/prelude.js` is compiled on every scripted page (about
0.2 ms and 37 KiB a kilobyte), so only a few lines belong there. Anything longer goes in a
part under `crates/wisp/src/prelude/`, compiled when a page first names what it holds
(`onDemand` for globals, `members` for members of a prototype). Many small properties are
cheaper native, in the bindings.

Three profiles: `release` is what is measured (a panic aborts); `contained` is `release` with
panics unwinding, so the window can show a crashed tab, and is the one to browse with; `quick`
is for diagnosis only.

Look at what it painted: `target/release/wisp --headless --screenshot out.png <page>` and read
the PNG. A change that alters rendering says so; one that should not is checked by comparing
screenshots byte for byte. Ask a page's scripts what they see with
`--headless --eval '<js>' <page>`. `WISP_JS_LOG=1` prints every script error of a headless
load with its stack, and gives them to the `--eval` expression as `wispErrors`: a site that
serves different code on each load has to be asked about its errors in the load that had
them. It also prints `console.error` and `console.warn`, and each request a script makes with
what came of it. `WISP_JS_FIRST=<file>` runs a script of yours before any of the page's, to
wrap what the page will call; `bench/probes/` has two, for errors a page catches itself. A
headless load runs a page's timers for 250 ms and stops; `--settle <ms>` lets a page
that builds itself over seconds (YouTube) finish first.

## Performance is the point

- No performance claim without a before and an after from the same machine and the `release`
  profile. `quick` is for diagnosis only. Readings go in `docs/perf/` in the existing format,
  raw runs beside them.
- Compare with Firefox and Chromium when the change could move the comparison
  (`bench/measure.py` with no `--browsers`).
- Find the cost before changing code. `perf` and valgrind do not work in agent sessions on the
  owner's machine; use `--features profile` with `WISP_PROFILE=out.svg` (it also writes
  `out.svg.folded`, every stack with its count: `bench/stacks.py` says who calls a function
  and what it calls), and `--features phase-times` for Blitz's own breakdown of a
  style-and-layout pass.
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
marked `wisp:` in its source, listed in `vendor/README.md`, and the measurement in
`docs/perf/`. The Blitz crates are pinned to one git revision; two of them (`blitz-net`,
`blitz-vibey-script`) are carried in `vendor/` as copies of that revision: move them all
together. Those two are workspace members, so `cargo test` and clippy cover them, the
bindings' own upstream tests included. The layout engine (`taffy`) is a member as well, for
its own tests. Three crates of the script engine are carried the same way, patched in by
the engine's git address: `boa_ast` and `boa_gc` (its garbage collector), which are members
too, and `boa_engine`, its main crate, which is not: its own tests take long and are not
run here, so a change to it needs a test in Wisp. `--stats` reports what the collector did
(`gc_collections`, `gc_ms`).

## Commits

One commit per one or two features. Push to `dev`.
