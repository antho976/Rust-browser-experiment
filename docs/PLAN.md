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
- [x] find in page (Ctrl+F): it searches the text the engine laid out and marks the match with
      the engine's own selection, so the page's DOM is never touched
- [x] a loading state the eye can follow: the tab says "Loading…", reload becomes stop (Esc)
- [x] a disk cache: the window keeps what servers send in `~/.cache/wisp/http`; a headless load
      keeps nothing unless told to (`docs/perf/CACHE-2026-12-10.md` for what it costs and saves)

Done when Wikipedia, Hacker News and docs.rs are comfortable to read, and the budgets below
hold.

### 2. JavaScript and the core DOM
A JavaScript engine and the bindings between it and the DOM: `document`, elements, events,
timers, `fetch`, the event loop.

- [x] scripts run (2026-12-10): Boa, through Blitz's bindings (`blitz-vibey-script`, about
      10,400 lines that already exist, now carried in `vendor/`; no other engine has them). A
      page with nothing that can run a script never gets an engine. Inline and external scripts
      in document order, events, timers, `fetch`. See `docs/perf/JS-2026-12-10.md` for what it
      costs.
- [x] the corpus has a script-built page (`bench/pages/app.html`): fetch, state, `innerHTML`,
      clicks, typing, `#fragment` routing, a timer
- [x] `fetch` does not hold the page: the request runs on the network threads and its promise
      settles when the answer lands, also for a tab that was out of sight meanwhile. (`import`
      of a module still waits: a module graph is loaded before any of it runs.)
- [x] `defer`, `async` and module scripts run in their order, `nomodule` ones do not run, and
      `document.currentScript` is set
- [x] scripts can make and dispatch events (`new Event`, `CustomEvent`, `dispatchEvent`)
- [x] Wikipedia, docs.rs, Hacker News and Lobsters load with no script error
- [x] the engine question, measured (`docs/perf/ENGINES-2026-12-10.md`): Boa is 3.5 to 31
      times slower than QuickJS and uses 1.8 to 7 times the memory on the same scripts; V8
      without its JIT is faster again at near QuickJS's memory. Boa was chosen because the
      bindings exist for it. Moving them is the first of the rewrite candidates below.

Done when small script-driven pages and a simple single-page app work: they do.

Left for phase 3, where the list of sites decides the order: `document.write`; a module
`import` that does not wait; `location.href = ...` and the other ways a script navigates;
`click()` and script-made events doing what the real ones do (following the link, ticking the
box); custom elements that upgrade; a `MutationObserver` that reports; `document.cookie` and
`localStorage` that reach the network's cookie jar and the disk (today both live in the page's
memory and die with it); a text box's `placeholder`. `bench/probe/` lists the web APIs that are
missing altogether (138 names today, `XMLHttpRequest`, `Intl`, `FormData`, `AbortController`,
`crypto`, shadow DOM and `DOMParser` among them):

    target/release/wisp --headless --eval "$(cat bench/probe/probe.js)" bench/probe/page.html

### 3. Platform breadth
Forms, cookies, storage, history, custom elements, the observers, more CSS. This phase has no
natural end; it is driven by a list of sites. Done when GitHub is usable and YouTube's page
renders without playback.

Started 2026-12-11; the list and where each site stands is in `docs/perf/SITES-2026-12-11.md`.
Done so far: a current `User-Agent`, import maps and `import.meta.url`, `fetch()` with
methods, headers and bodies under a same-origin rule (CORS, no cookies across origins),
`XMLHttpRequest`, `AbortController`, `EventTarget`, `TreeWalker`, attributes as properties;
then custom elements that come to life, a `MutationObserver` that reports, scripts a script
adds, `Range`, the DOM's prototypes as pages expect them, each element with the properties
of its own tag only, request bodies as bytes; then `crypto`, `Intl`, shadow trees a script
can use (not drawn), sheets a script makes, and a fix to the engine's `this`.
**YouTube's home page renders**, with no script errors, at about 6 s of CPU (20.6 before the
engine's scopes got an index, `docs/perf/SCOPES-2026-12-11.md`) and 480 MiB. **GitHub's
repository page loads**, with no script errors, at 2.4 s and 215 MiB. **YouTube's search
results render** with their thumbnails (19 s, 760 MiB), and **its watch page renders**
without playing, comments included (21.7 s, 770 MiB), which is where this phase was to
end. **GitHub's issue list, pull requests and file views load, and a click on a tab goes
there by the page's own navigation**, which took events that go down before they go up,
`DOMParser` with documents of their own, and marks that are kept; a promise nobody handles
is now reported. Next: what a list item costs on those pages (CPU and memory), a canvas
that draws, then drawing shadow trees.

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
| hello | 40 ms | 35 ms | 35 MiB | 28 ms, 24 ms, 24 MiB |
| article | 80 ms | 75 ms | 60 MiB | 58, 55, 34 |
| table | 160 ms | 160 ms | 100 MiB | 141, 138, 100.5: memory at the line |
| cards | 100 ms | 100 ms | 75 MiB | 79, 74, 52 |

A window at rest: 0 wakeups per second, under 1 CPU ms per minute, and no more than 10 MiB
above the page's headless peak (article: 45.6 MiB against 34.4, over by one).

A page arriving in a window that is open, from `bench/arrival.py`: no single turn of the
window's thread over 16 ms (pages without scripts: 2 to 6 ms; the script-built page: 14.9,
and a larger one would be over).

Scrolling at 60 wheel events a second: no frame over 25 ms (one in 3,616 on the cards page
came at 25.1; such a frame comes and goes between runs), and no more CPU than the lighter of
Firefox and Chromium (article 109 ms/s against 78, cards 193 against 104: not held).

## Rewrite candidates

Parts we could write ourselves for a measured gain, once everything is built. One at a time,
each with a profile that says it is the cost. Small ones are done as they are found; these are
the large ones.

- **Scroll painting.** Every frame repaints the whole window. Scrolling by moving the pixels
  already painted and painting only the strip that came into view would make a scroll frame
  cost what the strip costs.
- **Per-node memory.** About 10 KiB a table cell today. A compact store for style and layout
  results.
- **The script bindings, onto another engine.** First in line: 7,830 lines of Rust and 2,580
  of JavaScript written against Boa, and Boa is several times slower and larger than QuickJS
  or V8 without its JIT on every script measured (`docs/perf/ENGINES-2026-12-10.md`). Every
  script call into the page crosses them, and what a crossing costs is unmeasured.
- **The network layer.** A small HTTP client and cache built for few threads and little memory
  in place of the general-purpose one.
- **Tab sleeping.** Freezing a hidden tab to disk. Nothing borrowed does it. (Today a hidden tab
  keeps its memory and stops its timers.)

Not candidates: the CSS engine (Stylo is Firefox's) and a JavaScript engine of our own.

## Open leads

Things the readings showed and nobody has explained or acted on yet.

- The table page holds 85 MiB of private memory for 12,000 cells, about 7 KiB a cell. No heap
  profile has been taken.
- The floor: 8.6 MiB private for a page with three boxes. Candidates: the system font list,
  ICU data, the user-agent stylesheets, the network runtime.
- The first document of a process costs about 13 ms before any HTML is parsed: fontconfig
  loading its configuration and listing the system's fonts. Later documents share the result
  (`docs/perf/FONTS-2026-12-10.md`); the first still pays, and the window pays it for its
  toolbar.
- A page with scripts still holds the window's thread while it arrives: the engine is made
  and the scripts run there, 15.7 ms at the longest and 56 ms in all for the corpus's
  script-built page (`bench/arrival.py`, `docs/perf/ARRIVAL-2026-12-10.md`). Pages without
  scripts are laid out on the page thread and hold it 2 to 7 ms, which is their first paint.
  A script engine cannot change threads; a page's scripts running on a thread of the page's own
  is the larger change this points at.
- The page thread costs up to 3 MiB after many arrivals in one tab: a page is made by one
  thread and freed by another, and the allocator keeps memory per thread. Freeing a page on
  the thread that made it is untried (a page with scripts cannot be).
- On arrival a page is painted in full on the window's thread: 6.5 ms for the table. See
  "Scroll painting" above.
- Small memory pages cost the table 12 ms of page faults on a cold load
  (`docs/perf/MEMORY-2026-12-10.md`). Having the allocator ask the kernel to populate what it
  is about to hand out is untried.
- Every scripted page has the engine compile the bindings' own JavaScript (62 kB) before the
  page's first script: a one-line page costs 12.7 MiB and 23 ms against 8.4 MiB and 14 ms for
  the same page with no script, and Boa cannot snapshot a started engine. Script compiled at
  startup costs about 0.2 ms and 37 KiB a kilobyte, a function object 0.4 to 0.6 KiB
  (`docs/perf/SITES-2026-12-11.md`). Wisp's prelude is now compiled on demand (1.45 ms,
  0.43 MiB); the bindings' own files are not, and `stylesheets.js` alone is 22 kB that most
  pages never use. Untried: the same treatment for them.
- `--stats` reads memory without collecting the engine's garbage first, so a small change in
  script can move the reading by more than it holds. A reading after a forced collection
  would be the steadier number to compare builds by.
- YouTube's home page costs about 6 s of CPU and 480 MiB. The CPU was profiled once
  (`docs/perf/SCOPES-2026-12-11.md`); the memory never.
- A script with n names in one function still costs more than n: 8,000 names take 151 ms of
  script time and 32,000 take 1,827 ms (`bench/gen_names.py`). Not profiled.
- What a server answers is handed to a script as text: `arrayBuffer()` and a binary
  `XMLHttpRequest` get the text's bytes back, which is wrong for anything that is not text.
- A headless load of YouTube's home page reports a document height of 0 once the page has
  built itself. Not looked into.
- Scripts a page adds run in the order added, so one slow script holds back the ones after
  it that did not need it. Running them as they arrive, except where the page asks for
  order (`async = false`), is untried.
- The window counts a page's script errors once, after the parser's scripts; only a headless
  load counts the later ones. `script_ms` likewise covers only the parser's scripts.
- A script element made with `createElement` and never put in the page is looked at again on
  every insertion for as long as it exists.
- The disk cache has no size limit and nothing evicts from it.
- A scripted page with a repeating timer makes a headless load wait 250 ms (it runs timers
  that far ahead, then stops). Cold-load times of such pages include that wait.
- The wheel does nothing until the pointer has moved inside the window: the shell tracks the
  pointer from its first move, not from its entering. Upstream gap in `blitz-shell`.
- A live Wikipedia article ran 12 style-and-layout passes while its resources arrived, one per
  wakeup. Coalescing them is untried.
- Blitz's `parallel-construct` (text layout on several threads) is off. It trades CPU time and
  threads for wall time; unmeasured.
- The stripped binary is 44.9 MiB: 20.0 before the script engine, 30.5 with it, and 14.4
  more for `Intl`'s data in every locale. A smaller set of locales has not been tried.
- YouTube's check of the browser now and then reaches the engine's limit on the values
  calls hold, thirteen calls deep (`docs/perf/SITES-2026-12-11.md`, eighth round).
- A canvas takes every drawing call and draws nothing; no WebGL
  (`docs/perf/SITES-2026-12-11.md`, seventh round).
- `Intl`: no `RelativeTimeFormat`, no currencies or units (the engine refuses them), no
  word-breaking data for `Segmenter`; where the percent sign goes is known for some thirty
  languages.
- A picture that fails is told `error` only after 30 s (Blitz does not say it failed), and
  an image outside the page is never fetched (`docs/perf/SITES-2026-12-11.md`, sixth round).
- YouTube's search page: 14 s of CPU and 750 MiB; its watch page with comments 16 s and
  790 MiB. Of the watch page's load 28% is the script engine's garbage collector, which
  collects whenever its heap has grown by 43%. Letting it double instead saves 13% of the
  CPU and costs 11% more memory, which does not come back (`WISP_GC_PERCENT`; the default
  is the engine's; `docs/perf/GC-2026-12-11.md`). What would make a collection cheaper is
  in the engine's main crate, 154,000 lines that are not carried.
- A script's question about a box when nothing has changed still walks the tree in Blitz
  (0.07 ms on 10,000 boxes), and one after a change rounds every box (0.7 ms).
- Shadow trees are not drawn (`docs/perf/SITES-2026-12-11.md`, fourth round).
- There is no `crypto.subtle`.
- XML given to `DOMParser` is read by the HTML parser: names lose their case.
- A document a script was given (`DOMParser`, `createHTMLDocument`) takes no listeners and
  has no `doctype`; a node moved out of one by `appendChild` rather than `adoptNode` or
  `importNode` is alive only if it is no custom element.
- GitHub has been driven by script-made clicks only, never by a pointer in a window.
- GitHub's repository page waits out the 20 s limit of a load for something that never
  arrives.
- Firefox has no fair at-rest reading (`docs/perf/REST-2026-12-10.md`); neither Firefox nor
  Chromium has been run with huge pages off, which would say how much of their memory on this
  machine is the same effect Wisp had.
- Wisp's changes in `vendor/` (five crates, `vendor/README.md`) have not been offered upstream.
