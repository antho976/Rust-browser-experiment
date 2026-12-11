//! Loading a page: fetch, parse, fetch what it names, style and lay out.
//!
//! Every phase is timed, because the experiment is about where the time and memory go.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use blitz_dom::DocumentConfig;
use blitz_net::Provider;
use blitz_traits::net::{NetHandler, NetProvider, NetWaker, Request};
use blitz_traits::shell::{ColorScheme, Viewport};
use url::Url;

use crate::script::{self, PageDoc, Parsed, Ran};

/// Milliseconds spent in each phase of a load.
#[derive(Debug, Clone, Copy, Default)]
pub struct LoadTimes {
    /// The document itself: connect, request, body.
    pub fetch_ms: f64,
    /// HTML to a DOM tree.
    pub parse_ms: f64,
    /// Waiting on stylesheets, images and fonts, resolving as they land.
    pub resources_ms: f64,
    /// The last style and layout pass, with everything in hand.
    pub layout_ms: f64,
    /// Style and layout passes run while resources were still arriving.
    pub passes: u32,
    /// Resources still outstanding when the wait gave up.
    pub unfinished: usize,
    /// Fetching the scripts the page names, and running all of them. Zero for a static page.
    pub script_fetch_ms: f64,
    pub script: Ran,
}

pub struct Page {
    pub document: PageDoc,
    pub url: String,
    pub times: LoadTimes,
}

/// The network: a small runtime and the provider every document fetches through.
pub struct Net {
    pub runtime: tokio::runtime::Runtime,
    pub provider: Arc<Provider>,
    documents: Arc<OnRuntime>,
}

impl Net {
    /// `waker` is called, from a network thread, each time a document's resource lands.
    /// Nothing is kept on disk.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(waker: Arc<dyn NetWaker>) -> Self {
        Self::with_cache(waker, None)
    }

    /// As `new`, keeping what servers send in `cache` between runs when it is given.
    pub fn with_cache(waker: Arc<dyn NetWaker>, cache: Option<PathBuf>) -> Self {
        // Two workers: the network is waiting, not computing. The blocking pool is for name
        // lookups and the cache's files; its threads leave soon after the work does.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(4)
            .thread_keep_alive(Duration::from_secs(2))
            .thread_name("wisp-net")
            .enable_all()
            .build()
            .expect("tokio runtime");
        let provider = {
            let _guard = runtime.enter();
            Arc::new(Provider::with_cache(Some(waker), cache))
        };
        let documents =
            Arc::new(OnRuntime { handle: runtime.handle().clone(), provider: Arc::clone(&provider) });
        Self { runtime, provider, documents }
    }

    /// What a script needs to make its own requests.
    pub fn for_scripts(&self) -> (tokio::runtime::Handle, Arc<Provider>) {
        (self.runtime.handle().clone(), Arc::clone(&self.provider))
    }

    /// The provider to hand a document for its stylesheets, images and fonts.
    pub fn for_documents(&self) -> Arc<dyn NetProvider> {
        Arc::clone(&self.documents) as _
    }
}

/// A document asks for a resource from whatever thread is laying it out, at any time: during a
/// redraw, long after the load. The provider spawns onto the runtime, so the runtime is entered
/// here rather than trusting every caller to have done it.
struct OnRuntime {
    handle: tokio::runtime::Handle,
    provider: Arc<Provider>,
}

impl NetProvider for OnRuntime {
    fn fetch(&self, doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let _guard = self.handle.enter();
        self.provider.fetch(doc_id, request, handler);
    }
}

/// A document's provider that also calls `landed` when each thing the document asked for has
/// arrived or failed: for whoever is waiting on that document before it is shown.
pub fn telling(inner: Arc<dyn NetProvider>, landed: Landed) -> Arc<dyn NetProvider> {
    Arc::new(Telling { inner, landed })
}

pub type Landed = Arc<dyn Fn() + Send + Sync>;

struct Telling {
    inner: Arc<dyn NetProvider>,
    landed: Landed,
}

impl NetProvider for Telling {
    fn fetch(&self, doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let told = Told { inner: handler, landed: self.landed.clone() };
        self.inner.fetch(doc_id, request, Box::new(told));
    }
}

struct Told {
    inner: Box<dyn NetHandler>,
    landed: Landed,
}

impl NetHandler for Told {
    fn bytes(self: Box<Self>, resolved_url: String, bytes: blitz_traits::net::Bytes) {
        self.inner.bytes(resolved_url, bytes);
        (self.landed)();
    }

    fn error(self: Box<Self>, url: String, error: String) {
        self.inner.error(url, error);
        (self.landed)();
    }
}

pub struct Loader {
    net: Net,
    woken: Receiver<()>,
    wake: mpsc::Sender<()>,
}

/// How long a load waits on sub-resources before it lays out what it has.
const RESOURCE_BUDGET: Duration = Duration::from_secs(20);
/// A headless load runs the timers a page sets for up to this far ahead, then stops: enough for
/// a page that builds itself in a `setTimeout`, not an invitation to run its clock forever.
const TIMER_HORIZON: Duration = Duration::from_millis(250);
/// `--settle`: that horizon as the command line gave it, in milliseconds, when it did. A page
/// that takes seconds to build itself out of timers (YouTube's) is cut off part-built at the
/// default, at a different point on each load.
static SETTLE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn settle_for(ms: u64) {
    SETTLE_MS.store(ms, std::sync::atomic::Ordering::Relaxed);
}

impl Loader {
    pub fn new(cache: Option<PathBuf>) -> Self {
        let (tx, woken) = mpsc::channel();
        let wake = tx.clone();
        let net = Net::with_cache(
            Arc::new(move |_doc: usize| {
                let _ = tx.send(());
            }),
            cache,
        );
        Self { net, woken, wake }
    }

    pub fn load(&self, url: &Url, viewport: Viewport) -> Result<Page, String> {
        let mut times = LoadTimes::default();

        let t = Instant::now();
        let (final_url, body) = self
            .net
            .runtime
            .block_on(self.net.provider.fetch_async(Request::get(url.clone())))
            .map_err(|e| format!("{url}: {e}"))?;
        times.fetch_ms = ms(t);
        // The #fragment never reaches a server; the page's scripts and its scroll position
        // still need it.
        let final_url = match (Url::parse(&final_url), url.fragment()) {
            (Ok(mut landed), Some(fragment)) if landed.fragment().is_none() => {
                landed.set_fragment(Some(fragment));
                landed.to_string()
            }
            _ => final_url,
        };

        let t = Instant::now();
        let html = crate::text::decode(&body);
        let parsed = script::parse(
            &html,
            DocumentConfig {
                base_url: Some(final_url.clone()),
                net_provider: Some(self.net.for_documents()),
                viewport: Some(viewport),
                font_ctx: crate::fonts::for_document(),
                ..Default::default()
            },
        );
        drop(html);
        drop(body);
        times.parse_ms = ms(t);

        let mut document = match parsed {
            Parsed::Ready(document) => document,
            Parsed::Scripted(scripted) => {
                let t = Instant::now();
                let fetches: Vec<_> = scripted
                    .wanted
                    .iter()
                    .map(|url| self.net.runtime.spawn(script::fetch_source(Arc::clone(&self.net.provider), url.clone())))
                    .collect();
                let sources = self.net.runtime.block_on(async {
                    let mut sources = std::collections::HashMap::new();
                    for fetch in fetches {
                        if let Ok(Some((url, text))) = fetch.await {
                            sources.insert(url, text);
                        }
                    }
                    sources
                });
                times.script_fetch_ms = ms(t);
                let wake = self.wake.clone();
                let (document, ran) = scripted.run(
                    sources,
                    self.net.for_scripts(),
                    Arc::new(move || {
                        let _ = wake.send(());
                    }),
                );
                times.script = ran;
                document
            }
        };

        // Resolve once so the document asks for what it needs, then sleep until something lands:
        // a load must not spin a core while it waits on the network.
        let t = Instant::now();
        let horizon = match SETTLE_MS.load(std::sync::atomic::Ordering::Relaxed) {
            0 => TIMER_HORIZON,
            ms => Duration::from_millis(ms),
        };
        let deadline = t + RESOURCE_BUDGET.max(horizon);
        loop {
            document.poll();
            document.inner_mut().resolve_at_time_origin();
            times.passes += 1;
            // A timer due beyond the horizon will not be run: it is no reason to wait. (It
            // was one: a page with a timer half a minute off held a headless load for the
            // whole 20 s, and every GitHub page has one.)
            let timer = document.next_timer().filter(|due| t.elapsed() + *due < horizon);
            // What a script has asked the network for is part of the page: wait for it too.
            if self.net.provider.is_empty() && timer.is_none() && document.pending_fetches() == 0 {
                break;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                times.unfinished = self.net.provider.count() + document.pending_fetches();
                break;
            }
            let _ = self.woken.recv_timeout(timer.map_or(left, |timer| timer.min(left)));
            // Several resources often land together; take them in one pass.
            while self.woken.try_recv().is_ok() {}
        }
        times.resources_ms = ms(t);
        // What went wrong after the parser's scripts had run counts as well.
        times.script.errors += document.later_errors();

        let t = Instant::now();
        document.inner_mut().resolve_at_time_origin();
        times.layout_ms = ms(t);

        Ok(Page { document, url: final_url, times })
    }
}

/// The request for a page itself. `fresh` is a reload: the server is asked whether its copy
/// has changed even when the one on disk has not run out, which is what reload is for. The
/// page's own resources still come from the cache, as they do in other browsers.
pub fn document_request(url: Url, fresh: bool) -> Request {
    use blitz_traits::net::http::header::{CACHE_CONTROL, HeaderValue};
    let mut request = Request::get(url);
    if fresh {
        request.headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    request
}

/// Where the window keeps what servers send, when nobody says otherwise: the cache folder the
/// desktop gives each person, under Wisp's name.
pub fn default_cache_dir() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_CACHE_HOME").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(std::env::var_os("HOME").filter(|dir| !dir.is_empty())?).join(".cache"),
    };
    base.is_absolute().then(|| base.join("wisp").join("http"))
}

pub fn viewport(width: u32, height: u32, scale: f32) -> Viewport {
    Viewport::new(
        (width as f32 * scale) as u32,
        (height as f32 * scale) as u32,
        scale,
        ColorScheme::Light,
    )
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A server whose every answer may be kept for an hour, and a count of what it was asked.
    fn cacheable() -> (Url, Arc<AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let root = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let asked = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&asked);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let count = Arc::clone(&count);
                std::thread::spawn(move || {
                    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                    let request = lines.next().and_then(Result::ok).unwrap_or_default();
                    for line in lines {
                        if line.map_or(true, |line| line.is_empty()) {
                            break;
                        }
                    }
                    count.fetch_add(1, Ordering::SeqCst);
                    let (kind, body) = if request.contains("/look.css") {
                        ("text/css", "p { color: rgb(1, 2, 3) }")
                    } else {
                        ("text/html", "<link rel=stylesheet href=look.css><p>kept</p>")
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncache-control: max-age=3600\r\n\
                         content-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                });
            }
        });
        (root, asked)
    }

    /// A page with a timer far off was waited on until the load's time ran out.
    #[test]
    fn a_timer_beyond_the_horizon_does_not_hold_a_load() {
        let dir = std::env::temp_dir().join(format!("wisp-far-timer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("far.html");
        std::fs::write(
            &file,
            "<!doctype html><p id='out'>-</p><script>\
             setTimeout(() => { document.getElementById('out').textContent = 'late'; }, 30000);\
             setTimeout(() => { document.getElementById('out').textContent = 'soon'; }, 50);</script>",
        )
        .unwrap();
        let began = Instant::now();
        let mut page = Loader::new(None).load(&Url::from_file_path(&file).unwrap(), viewport(800, 600, 1.0)).expect("the page loads");
        assert!(began.elapsed() < Duration::from_secs(5), "the load took {:?}", began.elapsed());
        assert_eq!(page.document.eval("document.getElementById('out').textContent").as_deref(), Some("soon"));
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_dir(&dir);
    }

    /// One visit by a browser that has just started.
    fn visit(url: &Url, cache: Option<PathBuf>) {
        let page = Loader::new(cache).load(url, viewport(800, 600, 1.0)).expect("the page loads");
        assert_eq!(page.times.unfinished, 0);
    }

    #[test]
    fn a_second_visit_is_answered_from_the_disk_cache() {
        let dir = std::env::temp_dir().join(format!("wisp-test-cache-{}", std::process::id()));
        let (url, asked) = cacheable();

        visit(&url, Some(dir.clone()));
        assert_eq!(asked.load(Ordering::SeqCst), 2, "the page and its stylesheet");
        visit(&url, Some(dir.clone()));
        assert_eq!(asked.load(Ordering::SeqCst), 2, "a second visit asks the server nothing");

        // A reload asks the server about the page again, cache or no cache.
        let loader = Loader::new(Some(dir.clone()));
        let request = document_request(url.clone(), true);
        loader.net.runtime.block_on(loader.net.provider.fetch_async(request)).expect("an answer");
        assert_eq!(asked.load(Ordering::SeqCst), 3, "reload reaches the server");

        // With no cache folder, nothing is kept and nothing kept is read.
        visit(&url, None);
        assert_eq!(asked.load(Ordering::SeqCst), 5);
        let _ = std::fs::remove_dir_all(dir);
    }
}
