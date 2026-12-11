# Plan

The question: what does a browser cost when using little CPU and memory is the first design
rule instead of the last? The route: assemble an engine from existing Rust parts, get it
working, measure everything, and rewrite a part only when a measurement says it is the cost.
YouTube is the finish line, because it needs nearly the whole web platform.

## Rules of the experiment

1. Every performance claim is a before and an after from `bench/measure.py` or a profile, same
   machine, release build. Readings go in `docs/perf/`.
2. Wisp is compared with Firefox and Chromium on the same page in the same run. Standing
   target: at most half the CPU and half the memory of the lighter of the two.
3. A feature that costs memory or CPU at rest (a thread, a cache, a timer) says what it costs.
4. Borrow first. Rewrite later, and only what a profile points at.
5. Nothing is ever opened on a screen by a test or a measurement.

## Phases

### 0. Baseline and harness (done, 2026-12-10)
A headless load-and-paint pipeline, a harness that measures whole process trees in cgroups, an
in-process profiler, and the first comparison. See `docs/perf/BASELINE-2026-12-10.md`.

### 1. The static web
- [x] fetch, parse, style, lay out, paint (headless)
- [x] a window: page view, wheel scrolling, links, back and forward, reload, a URL bar
      (2026-12-10; the toolbar is a page the engine renders, painting is on the CPU)
- [x] at-rest readings: memory, CPU and wakeups with a window open (`bench/rest.py`)
- [ ] frame times while scrolling
- [ ] the window's gaps: keyboard scrolling, find in page, tabs, a loading state the eye can
      follow, scrolling to `#fragment` on load, back to a scrolled position
- [ ] text encodings other than UTF-8; a disk cache
- [ ] a ratchet: checked-in ceilings for CPU ms and peak memory per corpus page, checked in CI

Done when Wikipedia, Hacker News and docs.rs are comfortable to read, and the budgets below
hold.

### 2. JavaScript and the core DOM
A JavaScript engine and the bindings between it and the DOM: `document`, elements, events,
timers, `fetch`, the event loop. The engine choice is the experiment's biggest trade: a JIT
(V8) spends memory to save CPU, an interpreter (QuickJS, Boa, or V8 with `--jitless`) the
reverse. Measure both before choosing. Blitz already has an unpublished Boa binding
(`blitz-vibey-script`) to learn from. Done when small script-driven pages and a simple
single-page app work.

### 3. Platform breadth
Forms, cookies, storage, history, custom elements, the observers, more CSS. This phase has no
natural end; it is driven by a list of sites. Done when GitHub is usable and YouTube's page
renders without playback.

### 4. Media
`<video>` and audio for plain files, then Media Source Extensions for streaming. Decoders will
be existing libraries (rav1d for AV1 is Rust; H.264 and VP9 are C or hardware). Done when
YouTube plays, first at 360p, then adaptively.

### 5. Efficiency as the product
Tab sleeping, memory budgets per tab, hardware video decode, ad and tracker blocking (the
largest single saving on the real web), then bookmarks, history and downloads.

### 6. Hardening
Sandboxing and process isolation, each priced. Until this phase, do not sign in to an account
that matters.

## Budgets (phase 1, this machine, release build)

Cold launch to first viewport painted, from `bench/measure.py`:

| page | wall | CPU | peak memory (PSS) |
|---|---|---|---|
| hello | 40 ms | 35 ms | 35 MiB |
| article | 80 ms | 75 ms | 60 MiB |
| table | 160 ms | 160 ms | 100 MiB (today 134: over budget, see leads) |
| cards | 100 ms | 100 ms | 75 MiB |

A window at rest on a static page, from `bench/rest.py`: 0 wakeups per second, under
1 CPU ms per minute, and no more than 10 MiB above the page's headless peak (article: 65 MiB
today against 55, at the edge). A scroll-frame budget waits for a way to measure frames.

## Open leads

Things the first readings showed and nobody has explained yet.

- The table page holds 122 MiB of anonymous memory for 12,000 cells, about 10 KiB a cell. No
  heap profile has been taken.
- The floor: 18.5 MiB anonymous, 30 MiB PSS for a page with three boxes. Candidates: the system
  font list, ICU data, the user-agent stylesheets, the network runtime.
- Creating a document costs about 13 ms before any HTML is parsed (14 of the tiny page's 17 ms).
  Unprofiled; the system font list is the first suspect.
- A page is parsed on the window's thread when its bytes arrive: tens of milliseconds during
  which the window cannot react. Parsing on another thread is untried.
- Every page builds its own font context (the 13 ms above, and its memory). Blitz lets documents
  share one; untried.
- The wheel does nothing until the pointer has moved inside the window: the shell tracks the
  pointer from its first move, not from its entering. Upstream gap in `blitz-shell`.
- A live Wikipedia article ran 12 style-and-layout passes while its resources arrived, one per
  wakeup. Coalescing them is untried.
- Blitz's `parallel-construct` (text layout on several threads) is off. It trades CPU time and
  threads for wall time; unmeasured.
- The stripped binary is 17.7 MiB. Unexamined.
- Firefox has no fair at-rest reading (`docs/perf/REST-2026-12-10.md`).
- The fontique fix in `vendor/` belongs upstream (linebender/parley).
