# Carried dependencies

Each folder is a copy of someone else's crate, under its own license, carried because Wisp
changes it. Every change is marked `wisp:` in the source (`grep -rn "wisp:" vendor/<crate>`),
and where a change is about speed or memory its reading is in `docs/perf/`. None of these
changes has been offered upstream yet.

| crate | from | what Wisp changes | reading |
|---|---|---|---|
| `fontique` | crates.io 0.14 | The fallback font list for a script is looked up once, not on every text run. | `FIXES-2026-12-10.md` |
| `vello_cpu` | crates.io 0.5.0 | A glyph atlas page is 512x512, not 4096x4096. | `SCROLL-2026-12-10.md` |
| `anyrender_vello_cpu` | crates.io 0.20.0 | A blurred shadow is computed only outside its box. | `SCROLL-2026-12-10.md` |
| `blitz-net` | Blitz, git `0d1c3fb` | The disk cache's folder is given at run time, or none is. A current `User-Agent`. `ask`: a server's whole answer (status, headers, body) whatever the status, and a second client with no cookie jar for what a script asks of another origin. | `CACHE-2026-12-10.md` |
| `blitz-vibey-script` | Blitz, git `0d1c3fb` | `fetch()` that does not hold the page; `defer`, `async` and `nomodule`; `document.currentScript`; `new Event(...)` and `dispatchEvent`; a clock for `performance.now()`. Its upstream tests come along and run with `cargo test`. Import maps and `import.meta.url`. `fetch()` with a method, headers, a body and a signal, and an answer with its real status and headers; `Request`; a question to the embedder before the blocking read. `navigator.userAgent` is the string the network sends. Ninety attributes as properties of an element (`dom/element/reflect.rs`). `__blitz_part(name)`: script text the embedder keeps outside the page. | `JS-2026-12-10.md` |

The two Blitz crates must stay on the git revision `crates/wisp/Cargo.toml` names: moving
Blitz means copying them again and applying the `wisp:` changes again.
