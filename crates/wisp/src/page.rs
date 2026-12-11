//! Loading a page: fetch, parse, fetch what it names, style and lay out.
//!
//! Every phase is timed, because the experiment is about where the time and memory go.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use blitz_dom::DocumentConfig;
use blitz_html::HtmlDocument;
use blitz_net::Provider;
use blitz_traits::net::{NetHandler, NetProvider, NetWaker, Request};
use blitz_traits::shell::{ColorScheme, Viewport};
use url::Url;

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
}

pub struct Page {
    pub document: HtmlDocument,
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
    pub fn new(waker: Arc<dyn NetWaker>) -> Self {
        // Two workers: the network is waiting, not computing.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("wisp-net")
            .enable_all()
            .build()
            .expect("tokio runtime");
        let provider = {
            let _guard = runtime.enter();
            Arc::new(Provider::new(Some(waker)))
        };
        let documents =
            Arc::new(OnRuntime { handle: runtime.handle().clone(), provider: Arc::clone(&provider) });
        Self { runtime, provider, documents }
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

pub struct Loader {
    net: Net,
    woken: Receiver<()>,
}

/// How long a load waits on sub-resources before it lays out what it has.
const RESOURCE_BUDGET: Duration = Duration::from_secs(20);

impl Loader {
    pub fn new() -> Self {
        let (tx, woken) = mpsc::channel();
        let net = Net::new(Arc::new(move |_doc: usize| {
            let _ = tx.send(());
        }));
        Self { net, woken }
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

        let t = Instant::now();
        let html = String::from_utf8_lossy(&body);
        let mut document = HtmlDocument::from_html(
            &html,
            DocumentConfig {
                base_url: Some(final_url.clone()),
                net_provider: Some(self.net.for_documents()),
                viewport: Some(viewport),
                ..Default::default()
            },
        );
        drop(html);
        drop(body);
        times.parse_ms = ms(t);

        // Resolve once so the document asks for what it needs, then sleep until something lands:
        // a load must not spin a core while it waits on the network.
        let t = Instant::now();
        let deadline = t + RESOURCE_BUDGET;
        loop {
            document.resolve_at_time_origin();
            times.passes += 1;
            if self.net.provider.is_empty() {
                break;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                times.unfinished = self.net.provider.count();
                break;
            }
            let _ = self.woken.recv_timeout(left);
            // Several resources often land together; take them in one pass.
            while self.woken.try_recv().is_ok() {}
        }
        times.resources_ms = ms(t);

        let t = Instant::now();
        document.resolve_at_time_origin();
        times.layout_ms = ms(t);

        Ok(Page { document, url: final_url, times })
    }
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
