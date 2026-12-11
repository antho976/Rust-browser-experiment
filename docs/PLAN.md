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
- [x] what scrolling costs: `bench/rest.py --scroll` in the window against the other browsers,
      `wisp --headless --scroll-frames` for one frame's cost (`docs/perf/SCROLL-2026-12-10.md`)
- [x] tabs, keyboard scrolling, scrolling to `#fragment` on load, back to a scrolled position
- [x] text encodings other than UTF-8
- [x] a ratchet: `bench/ratchet.py`, checked-in ceilings for CPU, peak memory and scroll frame
      cost per corpus page. It is run by hand on the machine the ceilings were taken on; CI
      would need a count that does not depend on the machine, and there is none yet.
- [ ] find in page; a loading state the eye can follow
- [ ] a disk cache (Blitz's network layer has one behind a feature; unmeasured)

Done when Wikipedia, Hacker News and docs.rs are comfortable to read, and the budgets below
hold.

### 2. JavaScript and the core DOM
A JavaScript engine and the bindings between it and the DOM: `document`, elements, events,
timers, `fetch`, the event loop.

- [x] scripts run (2026-12-10): Boa, through Blitz's bindings (`blitz-vibey-script`, about
      12,000 lines that already exist; no other engine has them). A page with nothing that can
      run a script never gets an engine. Inline and external scripts in document order, events,
      timers, `fetch`. See `docs/perf/JS-2026-12-10.md` for what it costs.
- [x] the corpus has a script-built page (`bench/pages/app.html`): fetch, state, `innerHTML`,
      clicks, typing, `#fragment` routing, a timer
- [ ] `fetch` and `import` block the page while they wait (the binding's fetch is synchronous)
- [ ] the engine question, measured: a JIT (V8) spends memory to save CPU, an interpreter
      (QuickJS, Boa, V8 with `--jitless`) the reverse. Boa was chosen because the bindings
      exist for it, not because it won a measurement. Moving the bindings to another engine is
      a rewrite of those 12,000 lines.
- [ ] scripts that arrive while the page is parsed (`document.write`, `async`, `defer` order)

Done when small script-driven pages and a simple single-page app work.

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

## Budgets (this machine, release build)

`bench/ceilings.json` holds what each corpus page costs today, and `bench/ratchet.py` fails
when one costs more. The targets below are where those ceilings should end up.

Cold launch to first viewport painted, from `bench/measure.py`:

| page | wall | CPU | peak memory (PSS) | today |
|---|---|---|---|---|
| hello | 40 ms | 35 ms | 35 MiB | 28 ms, 24 ms, 34 MiB |
| article | 80 ms | 75 ms | 60 MiB | 58, 54, 64: memory over |
| table | 160 ms | 160 ms | 100 MiB | 126, 121, 138: memory over |
| cards | 100 ms | 100 ms | 75 MiB | 71, 69, 76: memory over |

A window at rest: 0 wakeups per second, under 1 CPU ms per minute, and no more than 10 MiB
above the page's headless peak (article: 73 MiB against 64, at the edge).

Scrolling at 60 wheel events a second: no frame over 25 ms (held), and no more CPU than the
lighter of Firefox and Chromium (article 123 ms/s against 78, cards 283 against 104: not held).

## Rewrite candidates

Parts we could write ourselves for a measured gain, once everything is built. One at a time,
each with a profile that says it is the cost. Small ones are done as they are found; these are
the large ones.

- **Scroll painting.** Every frame repaints the whole window. Scrolling by moving the pixels
  already painted and painting only the strip that came into view would make a scroll frame
  cost what the strip costs.
- **Per-node memory.** About 10 KiB a table cell today. A compact store for style and layout
  results.
- **The script bindings.** Every script call into the page crosses them; they also decide which
  engine can be used.
- **The network layer.** A small HTTP client and cache built for few threads and little memory
  in place of the general-purpose one.
- **Tab sleeping.** Freezing a hidden tab to disk. Nothing borrowed does it. (Today a hidden tab
  keeps its memory and stops its timers.)

Not candidates: the CSS engine (Stylo is Firefox's) and a JavaScript engine.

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
- While the wheel turns 60 times a second, the window draws 77 to 91 frames a second on a
  60 Hz output. Whether those extra frames are a second paint of the same refresh or the
  hidden test compositor asking for them is not known; on a real screen they would be waste.
- A scripted page with a repeating timer makes a headless load wait 250 ms (it runs timers
  that far ahead, then stops). Cold-load times of such pages include that wait.
- The wheel does nothing until the pointer has moved inside the window: the shell tracks the
  pointer from its first move, not from its entering. Upstream gap in `blitz-shell`.
- A live Wikipedia article ran 12 style-and-layout passes while its resources arrived, one per
  wakeup. Coalescing them is untried.
- Blitz's `parallel-construct` (text layout on several threads) is off. It trades CPU time and
  threads for wall time; unmeasured.
- The stripped binary is 17.7 MiB. Unexamined.
- Firefox has no fair at-rest reading (`docs/perf/REST-2026-12-10.md`).
- The fontique fix in `vendor/` belongs upstream (linebender/parley).
