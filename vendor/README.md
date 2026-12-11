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
| `blitz-vibey-script` | Blitz, git `0d1c3fb` | `fetch()` that does not hold the page; `defer`, `async` and `nomodule`; `document.currentScript`; `new Event(...)` and `dispatchEvent`; a clock for `performance.now()`. Its upstream tests come along and run with `cargo test`. Import maps and `import.meta.url`. `fetch()` with a method, headers, a body and a signal, and an answer with its real status and headers; `Request`; a question to the embedder before the blocking read. `navigator.userAgent` is the string the network sends. Ninety attributes as properties of an element (`dom/element/reflect.rs`). `__blitz_part(name)`: script text the embedder keeps outside the page. What changed in the tree is noted and handed to the script side after each native (`dom/reactions.rs`: custom elements and `MutationObserver` are built on it). Script elements a script adds run (`runtime/inserted.rs`). Text, comments and fragments have prototypes of their own; a template's `innerHTML` goes to its contents; a comment's text can be read; a class's `toString` says `class` (`runtime/classes.rs`); errors carry the script's address and can be reported from setup code. `classList` is gone from the bootstrap (the embedder's own), and upstream's one test of it with it. A prototype per HTML tag, made on first use, holding the properties of that tag alone (`dom::tag_proto`): upstream, and Wisp's first table of attributes as properties, put every one on every element. A request body may be bytes. `input.type` without the attribute is `"text"`. The engine's `Intl` is switched on (`intl_bundled`). `__blitz_random(n)`, the system's random bytes for `crypto`. `new CSSStyleSheet()` asks the embedder for the sheet (`__blitz_constructed_sheet`). `innerHTML` and `outerHTML` are written as HTML writes markup, not by Blitz's XML writer (`dom/element/markup.rs`). `__blitz_html_dda(proto)`, the object `document.all` has to be. With error stacks asked for, `console.error` and `console.warn` are printed. | `JS-2026-12-10.md` |
| `boa_ast` | Boa, the DioxusLabs fork, git `781f6b1` | A scope with more than eight names finds them through an index, not by comparing with each in turn (`scope.rs`). An arrow inside an arrow has the `this` of the function around both: upstream told the outer arrow to keep it, which has none (`Scope::escape_this_in_enclosing_function_scope`). Its `Cargo.toml` is written out, since the crate is copied without the workspace it inherits from; its upstream tests come along. | `SCOPES-2026-12-11.md`, `SITES-2026-12-11.md` |

The two Blitz crates must stay on the git revision `crates/wisp/Cargo.toml` names: moving
Blitz means copying them again and applying the `wisp:` changes again. `boa_ast` likewise
stays on the revision of Boa that `blitz-vibey-script/Cargo.toml` names, which its own
`Cargo.toml` repeats for the three sibling crates it needs.
