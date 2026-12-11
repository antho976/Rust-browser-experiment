//! JavaScript, for the pages that have some.
//!
//! A page is parsed once. If nothing in it can run a script (no `<script>` a browser would
//! execute, no `on...` attribute) it stays a plain document and no engine is ever created for
//! it: the static web pays nothing for JavaScript existing. Otherwise the document is handed to
//! the engine (Boa, through Blitz's bindings), the scripts it names by URL are fetched, and then
//! all of them run in document order.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use blitz_dom::{BaseDocument, DocGuard, DocGuardMut, Document, DocumentConfig};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_net::Provider;
use blitz_traits::net::Request;
use blitz_traits::shell::{ShellProvider, Viewport};
use blitz_vibey_script::{DefaultScriptFetcher, FetchAnswer, FetchError, FetchRequest, ScriptDocument, ScriptFetcher};
use std::sync::mpsc::{self, Receiver, Sender};
use tokio::runtime::Handle;
use url::Url;

static DISABLED: AtomicBool = AtomicBool::new(false);

/// Turn JavaScript off for this process (`--no-js`, or `WISP_JS=0`).
pub fn disable() {
    DISABLED.store(true, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    !DISABLED.load(Ordering::Relaxed)
}

/// The errors printed so far. Kept only when `WISP_JS_LOG` is set, for `--eval`.
static LOGGED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Print a page's script errors when `WISP_JS_LOG` is set.
fn log_errors(errors: &[String]) {
    if std::env::var_os("WISP_JS_LOG").is_none() {
        return;
    }
    for error in errors {
        eprintln!("wisp: js: {error}");
    }
    LOGGED.lock().unwrap().extend(errors.iter().cloned());
}

/// What running a page's scripts took.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ran {
    /// Scripts named by URL (inline ones are not counted).
    pub external: usize,
    pub ms: f64,
    /// Errors nothing in the page caught.
    pub errors: usize,
}

/// A page as the rest of the browser holds it.
pub enum PageDoc {
    Static(Box<HtmlDocument>),
    Scripted(Box<ScriptDocument>),
}

impl PageDoc {
    pub fn inner(&self) -> DocGuard<'_> {
        match self {
            Self::Static(document) => document.inner(),
            Self::Scripted(document) => document.inner(),
        }
    }

    pub fn inner_mut(&mut self) -> DocGuardMut<'_> {
        match self {
            Self::Static(document) => document.inner_mut(),
            Self::Scripted(document) => document.inner_mut(),
        }
    }

    /// Run what is due: timers, promise jobs, queued events. True if anything ran.
    pub fn poll(&mut self) -> bool {
        match self {
            Self::Static(document) => document.poll(None),
            Self::Scripted(document) => document.poll(None),
        }
    }

    /// The errors the page's scripts have thrown since they were last asked for: those of a
    /// timer, of a script the page added, of a callback. Printed when `WISP_JS_LOG` is set.
    pub fn later_errors(&mut self) -> usize {
        let Self::Scripted(document) = self else { return 0 };
        let errors = document.take_js_errors();
        log_errors(&errors);
        errors.len()
    }

    /// How long until a timer the page set is due, if it set one.
    pub fn next_timer(&self) -> Option<Duration> {
        match self {
            Self::Static(_) => None,
            Self::Scripted(document) => {
                let due = document.next_timer_deadline()?;
                Some(due.saturating_duration_since(document.clock_now()))
            }
        }
    }

    /// Requests the page's scripts have made and not yet had an answer to.
    pub fn pending_fetches(&self) -> usize {
        match self {
            Self::Static(_) => 0,
            Self::Scripted(document) => document.pending_fetches(),
        }
    }

    /// The value of a JavaScript expression in the page, as text. `None` for a page with no
    /// engine.
    pub fn eval(&mut self, expression: &str) -> Option<String> {
        let Self::Scripted(document) = self else { return None };
        // As a string of escapes, so the expression cannot close the wrapper it is run in.
        let escaped = |text: &str| {
            let mut literal = String::from("\"");
            for unit in text.encode_utf16() {
                literal.push_str(&format!("\\u{unit:04x}"));
            }
            literal.push('"');
            literal
        };
        let literal = escaped(expression);
        // With `WISP_JS_LOG`, the expression can read this load's errors as `wispErrors`: a
        // page that serves different code each time has to be asked about the lines its
        // errors name in the same load.
        let logged = LOGGED.lock().unwrap().iter().map(|error| escaped(error)).collect::<Vec<_>>().join(",");
        if !logged.is_empty() {
            document.eval(&format!("globalThis.wispErrors = [{logged}];"));
        }
        document.eval(&format!(
            "try {{ __blitz_send_message(String((0, eval)({literal}))); }} \
             catch (error) {{ __blitz_send_message('threw ' + error); }}"
        ));
        document.take_messages().pop()
    }

    pub fn boxed(self) -> Box<dyn Document> {
        match self {
            Self::Static(document) => document,
            Self::Scripted(document) => document,
        }
    }
}

pub enum Parsed {
    Ready(PageDoc),
    /// The page has scripts; `wanted` are the ones to fetch before `run`.
    Scripted(Box<Scripted>),
}

pub struct Scripted {
    document: ScriptDocument,
    pub wanted: Vec<Url>,
}

pub fn parse(markup: &str, config: DocumentConfig) -> Parsed {
    read(markup, config).finish()
}

/// A page's markup read into a document, and nothing yet that has to happen on the thread that
/// will show it: `read` and `lay_out` may run anywhere, `finish` where the page will live.
pub struct Markup {
    /// Boxed: a document is 9 KiB of fields, and this is passed from thread to thread.
    document: Box<HtmlDocument>,
    scripted: bool,
}

// SAFETY: the compiler's whole objection to moving an `HtmlDocument` to another thread is two
// trait objects declared without `Send`: the HTML parser hook, which here is always
// `HtmlProvider` (a struct with no fields, set in `read`), and Stylo's font-metrics hook, which
// Blitz fills with a struct holding only an `Arc<Mutex<FontContext>>`. Both are `Send` as the
// types they are. A `Markup` is built on one thread, sent once and never touched by its maker
// again; no script engine exists yet (that is `finish`), and what style and layout leave in
// thread-local storage is scratch for the pass that made it, with the per-thread font contexts
// kept inside the document itself.
unsafe impl Send for Markup {}

pub fn read(markup: &str, mut config: DocumentConfig) -> Markup {
    // Lets a script's `innerHTML = ...` reach the HTML parser.
    config.html_parser_provider = Some(Arc::new(HtmlProvider));
    let document = HtmlDocument::from_markup(markup, config);
    let scripted = enabled() && can_run_script(&document.inner());
    Markup { document: Box::new(document), scripted }
}

impl Markup {
    /// Take in what has landed and, if this page runs no scripts, its stylesheets are all in
    /// and `area` (the size of the place pages are shown in) is known, style it and lay it
    /// out: the expensive part of showing a page, done before the window's thread ever sees
    /// it. False while it is still waiting for any of those. A page with scripts is left
    /// alone: they run first, and they run where the page lives.
    pub fn lay_out(&mut self, area: Option<&Viewport>) -> bool {
        if self.scripted {
            return true;
        }
        let mut document = self.document.inner_mut();
        document.handle_messages();
        let Some(area) = area else { return false };
        if document.has_pending_critical_resources() {
            return false;
        }
        if document.viewport() != area {
            document.set_viewport(area.clone());
        }
        document.resolve_at_time_origin();
        true
    }

    /// Join the page to the window it is about to be shown in: the window's shell, which is
    /// how a page asks to be repainted, and the size of the place it will be shown in. Neither
    /// could be given to it when it was asked for: the first page of a window is asked for
    /// before there is a window, and a window can be resized while a page is on its way. When
    /// the size it was read for is still right, as it nearly always is, this costs nothing;
    /// when it is not, the next frame lays the page out again.
    pub fn join(&mut self, shell: Arc<dyn ShellProvider>, viewport: Viewport) {
        let mut document = self.document.inner_mut();
        document.set_shell_provider(shell);
        if *document.viewport() != viewport {
            document.set_viewport(viewport);
        }
    }

    /// The page, or the page and its engine. On the thread the page will live on: a script
    /// engine cannot change threads.
    pub fn finish(self) -> Parsed {
        if !self.scripted {
            return Parsed::Ready(PageDoc::Static(self.document));
        }
        // The timer thread wakes the window when a timer is due, and exists only once one is set.
        let document = ScriptDocument::from_base_document((*self.document).into());
        let mut wanted = document.external_script_urls();
        wanted.sort();
        wanted.dedup();
        Parsed::Scripted(Box::new(Scripted { document, wanted }))
    }
}

impl Scripted {
    /// Run the page's scripts. `sources` holds the text of those it names by URL. What a
    /// script asks for later goes through `net`: a `fetch()` without holding the page (`wake`
    /// is called, from a network thread, when its answer is ready for the next `poll`), an
    /// `import` blocking, because the engine's module loader waits for its answer.
    pub fn run(self, sources: HashMap<Url, String>, net: (Handle, Arc<Provider>), wake: Wake) -> (PageDoc, Ran) {
        let began = Instant::now();
        let external = self.wanted.len();
        if std::env::var_os("WISP_JS_LOG").is_some() {
            blitz_vibey_script::ERROR_STACKS.store(true, Ordering::Relaxed);
        }
        // For measuring: how full the engine's heap may stay after a collection.
        if let Some(percent) = std::env::var("WISP_GC_PERCENT").ok().and_then(|percent| percent.parse().ok()) {
            blitz_vibey_script::set_gc_used_space_percentage(percent);
        }
        let (tx, rx) = mpsc::channel();
        let mut document = self.document.with_fetcher(Fetcher { sources, net, wake, tx, rx });
        let limits = document.runtime_limits_mut();
        let depth = script_depth();
        limits.set_recursion_limit(depth);
        // The engine's other limit, on the values calls in progress hold: its default allows
        // 20 a call, and 32 was too few for YouTube's machine-written code, whose functions
        // hold hundreds each. The values are on the heap, 8 bytes each: at the deepest
        // nesting this lets a runaway script hold 4 MiB before it is stopped.
        limits.set_stack_size_limit(depth * 128);
        document.eval(include_str!("prelude.js"));
        let prelude_ms = began.elapsed().as_secs_f64() * 1e3;
        // For finding out what a live page does: a script of the person's own, run before
        // any of the page's, where it can wrap what the page will call.
        if let Some(first) = std::env::var_os("WISP_JS_FIRST").and_then(|path| std::fs::read_to_string(path).ok()) {
            document.eval(&first);
        }
        document.execute_scripts();
        let errors = document.take_js_errors();
        if std::env::var_os("WISP_JS_LOG").is_some() {
            eprintln!("wisp: js: prelude {prelude_ms:.2} ms");
        }
        log_errors(&errors);
        let ran = Ran { external, ms: began.elapsed().as_secs_f64() * 1e3, errors: errors.len() };
        (PageDoc::Scripted(Box::new(document)), ran)
    }
}

/// Fetch one script's text. A script that cannot be fetched is left out: the page runs without
/// it and the engine reports it as an error.
pub async fn fetch_source(provider: Arc<Provider>, url: Url) -> Option<(Url, String)> {
    let (_, body) = provider.fetch_async(Request::get(url.clone())).await.ok()?;
    Some((url, crate::text::decode(&body).into_owned()))
}

/// Whether anything in the document would make a browser run JavaScript.
fn can_run_script(document: &BaseDocument) -> bool {
    document.tree().iter().any(|(_, node)| {
        let Some(element) = node.element_data() else { return false };
        if element.name.local == blitz_dom::local_name!("script") {
            // `type` names a script language, or data that is not a script (JSON-LD, templates).
            let kind = element.attr(blitz_dom::local_name!("type")).unwrap_or("").trim().to_ascii_lowercase();
            return matches!(
                kind.as_str(),
                "" | "module" | "text/javascript" | "application/javascript" | "text/ecmascript"
                    | "application/ecmascript" | "application/x-javascript"
            );
        }
        element.attrs().iter().any(|attr| attr.name.local.starts_with("on"))
    })
}

/// The parts of the prelude a page seldom needs. The prelude asks for one by name and compiles
/// it when a page first names what it holds, so a page that never does is spared the
/// compiling: 0.2 ms and some 37 KiB for every kilobyte of script, on every page.
fn prelude_part(name: &str) -> Option<&'static str> {
    Some(match name {
        "events" => include_str!("prelude/events.js"),
        "page" => include_str!("prelude/page.js"),
        "dom" => include_str!("prelude/dom.js"),
        "crypto" => include_str!("prelude/crypto.js"),
        "intl" => include_str!("prelude/intl.js"),
        "timing" => include_str!("prelude/timing.js"),
        "canvas" => include_str!("prelude/canvas.js"),
        "shadow" => include_str!("prelude/shadow.js"),
        "observers" => include_str!("prelude/observers.js"),
        "reactions" => include_str!("prelude/reactions.js"),
        "range" => include_str!("prelude/range.js"),
        "lists" => include_str!("prelude/lists.js"),
        "attributes" => include_str!("prelude/attributes.js"),
        "interfaces" => include_str!("prelude/interfaces.js"),
        "xhr" => include_str!("prelude/xhr.js"),
        "walker" => include_str!("prelude/walker.js"),
        _ => return None,
    })
}

/// Called from a network thread to get the page polled.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

type Answer = (u64, Result<FetchAnswer, String>);

struct Fetcher {
    sources: HashMap<Url, String>,
    net: (Handle, Arc<Provider>),
    wake: Wake,
    /// Answers to the page's `fetch()`es, from the network threads to the page's `poll`.
    tx: Sender<Answer>,
    rx: Receiver<Answer>,
}

/// How long a script's own request may take: holding the page for an `import`, or before a
/// `fetch()` is told it failed.
/// The most calls a page's scripts may have in progress. The engine's own limit is 512, and a
/// page of nested custom elements, each building its children inside the call that added it,
/// passes that: YouTube's does.
const DEEPEST: usize = 4096;

/// The thread's stack set aside for each of those calls. A call from script to script takes
/// none, but one that goes through a native function and back does, and a page that nests
/// without end must be stopped by the engine's count before the thread's stack runs out,
/// which would end the process. Measured over thirty-four ways of calling back (an array's
/// `forEach`, a getter, `eval`, an element's callbacks, ...), the dearest is the reviver of
/// `JSON.parse`: 0.95 KiB a call in an optimized build and 4.2 KiB in an unoptimized one.
/// Twice that is set aside.
const CALL_STACK: usize = if cfg!(debug_assertions) { 8 << 10 } else { 2 << 10 };

/// How many calls deep scripts may nest on this thread: what its stack has room for, up to
/// `DEEPEST`. 4,096 on the 8 MiB a window's thread has; fewer on a smaller stack, such as a
/// test's 2 MiB.
fn script_depth() -> usize {
    thread_local! {
        /// Asked once a thread: for the first thread of a process the C library reads
        /// `/proc/self/maps` to answer.
        static FLOOR: Option<usize> = stack_floor();
    }
    let here = 0u8;
    let at = std::hint::black_box(&here) as *const u8 as usize;
    match FLOOR.with(|floor| *floor) {
        Some(floor) => (at.saturating_sub(floor) / CALL_STACK).clamp(64, DEEPEST),
        // Not known: the engine's own limit.
        None => 512,
    }
}

/// The lowest address of this thread's stack.
#[cfg(target_os = "linux")]
fn stack_floor() -> Option<usize> {
    // SAFETY: the attributes are written by `pthread_getattr_np` before they are read, and
    // freed once; the two out-pointers are to locals.
    unsafe {
        let mut attributes = std::mem::MaybeUninit::<libc::pthread_attr_t>::uninit();
        if libc::pthread_getattr_np(libc::pthread_self(), attributes.as_mut_ptr()) != 0 {
            return None;
        }
        let mut attributes = attributes.assume_init();
        let (mut floor, mut size) = (std::ptr::null_mut(), 0usize);
        let known = libc::pthread_attr_getstack(&attributes, &mut floor, &mut size) == 0;
        libc::pthread_attr_destroy(&mut attributes);
        known.then_some(floor as usize)
    }
}

#[cfg(not(target_os = "linux"))]
fn stack_floor() -> Option<usize> {
    None
}

const SCRIPT_FETCH_BUDGET: Duration = Duration::from_secs(10);

impl ScriptFetcher for Fetcher {
    fn fetch(&self, url: &Url) -> Result<String, FetchError> {
        if let Some(source) = self.sources.get(url) {
            return Ok(source.clone());
        }
        if !matches!(url.scheme(), "http" | "https") {
            return DefaultScriptFetcher.fetch(url);
        }
        // A module `import`, or a script not fetched ahead: the page, and the window, wait here.
        let (handle, provider) = &self.net;
        let request = provider.fetch_async(Request::get(url.clone()));
        let answer = handle.block_on(async { tokio::time::timeout(SCRIPT_FETCH_BUDGET, request).await });
        match answer {
            Ok(Ok((_, body))) => Ok(crate::text::decode(&body).into_owned()),
            Ok(Err(error)) => Err(FetchError::InvalidData(error.to_string())),
            Err(_) => Err(FetchError::InvalidData("timed out".into())),
        }
    }

    fn begin(&self, id: u64, request: &FetchRequest) -> bool {
        // A local file or a `data:` URL is read on the spot; only the network is worth not
        // waiting for.
        if !matches!(request.url.scheme(), "http" | "https") {
            return false;
        }
        let (handle, provider) = &self.net;
        let (provider, tx, wake, request) = (Arc::clone(provider), self.tx.clone(), Arc::clone(&self.wake), request.clone());
        handle.spawn(async move {
            let asked = crate::cors::ask(&provider, request);
            let answer = tokio::time::timeout(SCRIPT_FETCH_BUDGET, asked).await.unwrap_or_else(|_| Err("timed out".to_string()));
            // The page may be gone by now; then nobody is listening and that is fine.
            if tx.send((id, answer)).is_ok() {
                wake();
            }
        });
        true
    }

    fn part(&self, name: &str) -> Option<&'static str> {
        prelude_part(name)
    }

    fn may_read_at_once(&self, document: Option<&Url>, url: &Url) -> bool {
        crate::cors::may_read_at_once(document, url)
    }

    fn answers(&self) -> Vec<Answer> {
        self.rx.try_iter().collect()
    }
}
