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
use blitz_vibey_script::{DefaultScriptFetcher, FetchError, ScriptDocument, ScriptFetcher};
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

pub fn parse(markup: &str, mut config: DocumentConfig) -> Parsed {
    // Lets a script's `innerHTML = ...` reach the HTML parser.
    config.html_parser_provider = Some(Arc::new(HtmlProvider));
    let document = HtmlDocument::from_markup(markup, config);
    if !enabled() || !can_run_script(&document.inner()) {
        return Parsed::Ready(PageDoc::Static(Box::new(document)));
    }
    // The timer thread wakes the window when a timer is due, and exists only once one is set.
    let document = ScriptDocument::from_base_document(document.into());
    let mut wanted = document.external_script_urls();
    wanted.sort();
    wanted.dedup();
    Parsed::Scripted(Box::new(Scripted { document, wanted }))
}

impl Scripted {
    /// Run the page's scripts. `sources` holds the text of those it names by URL; anything a
    /// script asks for later (`fetch`, an `import`) is fetched through `net`, blocking.
    pub fn run(self, sources: HashMap<Url, String>, net: (Handle, Arc<Provider>)) -> (PageDoc, Ran) {
        let began = Instant::now();
        let external = self.wanted.len();
        let mut document = self.document.with_fetcher(Fetcher { sources, net });
        document.eval(include_str!("prelude.js"));
        document.execute_scripts();
        let errors = document.take_js_errors();
        if std::env::var_os("WISP_JS_LOG").is_some() {
            for error in &errors {
                eprintln!("wisp: js: {error}");
            }
        }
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

struct Fetcher {
    sources: HashMap<Url, String>,
    net: (Handle, Arc<Provider>),
}

/// How long a script's own request may hold the page.
const SCRIPT_FETCH_BUDGET: Duration = Duration::from_secs(10);

impl ScriptFetcher for Fetcher {
    fn fetch(&self, url: &Url) -> Result<String, FetchError> {
        if let Some(source) = self.sources.get(url) {
            return Ok(source.clone());
        }
        if !matches!(url.scheme(), "http" | "https") {
            return DefaultScriptFetcher.fetch(url);
        }
        // The engine's `fetch` is synchronous underneath: the page, and the window, wait here.
        let (handle, provider) = &self.net;
        let request = provider.fetch_async(Request::get(url.clone()));
        let answer = handle.block_on(async { tokio::time::timeout(SCRIPT_FETCH_BUDGET, request).await });
        match answer {
            Ok(Ok((_, body))) => Ok(crate::text::decode(&body).into_owned()),
            Ok(Err(error)) => Err(FetchError::InvalidData(error.to_string())),
            Err(_) => Err(FetchError::InvalidData("timed out".into())),
        }
    }
}
