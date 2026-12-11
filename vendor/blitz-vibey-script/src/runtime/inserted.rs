//! wisp: the script elements a script adds to the page.
//!
//! The parser's scripts are run by `execute_scripts`. One made with `createElement` runs when
//! it is in the page and has something to run: text at once, inside the call that put it
//! there; a `src` when it has been fetched, followed by `load` on the element (or `error`).
//! Markup set through `innerHTML` makes script elements that never run, as everywhere.
//!
//! Fetched scripts run in the order they were added, not in the order they arrive: a page
//! that adds two and needs the first to have run is right either way, and one that did not
//! care waits a little longer for the second.

use std::collections::VecDeque;

use blitz_dom::NodeId;
use boa_engine::{Context, Source};
use url::Url;

use crate::dom::reactions;
use crate::fetch::{FetchAnswer, FetchRequest, document_may_load};
use crate::runtime::events::report_js_error;
use crate::state::DomCtx;

/// A script that is to run once its text is here.
pub(crate) struct Waiting {
    /// The fetch it waits for; 0 for one that never asked the network.
    id: u64,
    node: NodeId,
    module: bool,
    url: Option<Url>,
    text: Option<Result<String, String>>,
}

pub(crate) type Queue = VecDeque<Waiting>;

enum Look {
    /// Not in the page, or with nothing to run yet: ask again when something changes.
    NotYet,
    /// Not a script this engine runs.
    Never,
    Inline { text: String, module: bool },
    External { url: Url, module: bool },
}

fn look(ctx: &DomCtx, node_id: NodeId) -> Look {
    let doc = ctx.doc.borrow();
    let Some(node) = doc.get_node(node_id) else { return Look::Never };
    let Some(element) = node.element_data() else { return Look::Never };
    if !reactions::connected(&doc, node_id) {
        return Look::NotYet;
    }
    let kind = element.attr(blitz_dom::local_name!("type")).unwrap_or("").trim().to_ascii_lowercase();
    let module = kind == "module";
    let runs = matches!(kind.as_str(), "" | "text/javascript" | "application/javascript" | "module");
    if !runs || element.attrs().iter().any(|attr| &*attr.name.local == "nomodule") {
        return Look::Never;
    }
    match element.attr(blitz_dom::local_name!("src")) {
        Some(src) => {
            let base = ctx.state.borrow().base_url.clone();
            let url = match &base {
                Some(base) => base.join(src).ok(),
                None => Url::parse(src).ok(),
            };
            match url {
                Some(url) if !src.is_empty() => Look::External { url, module },
                _ => Look::Never,
            }
        }
        None => {
            let text = node.text_content();
            if text.is_empty() { Look::NotYet } else { Look::Inline { text, module } }
        }
    }
}

/// Start the scripts that were made and are now in the page. Called after the native that
/// may have put one there has returned, while the page's own script is still running.
pub(crate) fn start(ctx: &DomCtx, context: &mut Context) {
    let fresh = std::mem::take(&mut ctx.state.borrow_mut().fresh_scripts);
    if fresh.is_empty() {
        return;
    }
    let mut later = Vec::new();
    for node in fresh {
        match look(ctx, node) {
            Look::NotYet => later.push(node),
            Look::Never => {}
            Look::Inline { text, module: false } => {
                let before = ctx.state.borrow_mut().current_script.replace(node);
                if let Err(error) = context.eval(Source::from_bytes(text.as_bytes())) {
                    report_js_error(ctx, context, "<inline script>", &error);
                }
                ctx.state.borrow_mut().current_script = before;
            }
            // A module never runs inside the call that added it.
            Look::Inline { text, module: true } => {
                let waiting = Waiting { id: 0, node, module: true, url: None, text: Some(Ok(text)) };
                ctx.state.borrow_mut().waiting_scripts.push_back(waiting);
            }
            Look::External { url, module } => {
                let (fetcher, document, id) = {
                    let mut state = ctx.state.borrow_mut();
                    state.next_fetch += 1;
                    (state.fetcher.clone(), state.base_url.clone(), state.next_fetch)
                };
                let request = FetchRequest {
                    url: url.clone(),
                    method: "GET".to_string(),
                    headers: Vec::new(),
                    body: None,
                    document: document.clone(),
                    script: true,
                };
                let text = match fetcher {
                    Some(fetcher) if fetcher.borrow().begin(id, &request) => None,
                    // No way to ask without waiting (a file beside a file): read it now. It
                    // still runs after the script that added it, as one from the network.
                    Some(fetcher) if document_may_load(document.as_ref(), &url) => {
                        Some(fetcher.borrow().fetch(&url).map_err(|error| error.to_string()))
                    }
                    _ => Some(Err("not allowed from this document".to_string())),
                };
                let waiting = Waiting { id, node, module, url: Some(url), text };
                ctx.state.borrow_mut().waiting_scripts.push_back(waiting);
            }
        }
    }
    // Those not ready stay first; an inline script that ran may have made more.
    let mut state = ctx.state.borrow_mut();
    later.append(&mut state.fresh_scripts);
    state.fresh_scripts = later;
}

impl super::ScriptRuntime {
    /// An answer from the network: `None` when it was a waiting script's (it runs with
    /// [`run_arrived_scripts`](Self::run_arrived_scripts)), the answer back when it was not.
    pub fn script_arrived(
        &mut self,
        id: u64,
        answer: Result<FetchAnswer, String>,
    ) -> Option<Result<FetchAnswer, String>> {
        let mut state = self.ctx.state.borrow_mut();
        let Some(waiting) = state.waiting_scripts.iter_mut().find(|waiting| waiting.id == id && id != 0) else {
            return Some(answer);
        };
        waiting.text = Some(match answer {
            Ok(answer) if (200..300).contains(&answer.status) => Ok(answer.text),
            Ok(answer) => Err(format!("the server answered {}", answer.status)),
            Err(error) => Err(error),
        });
        None
    }

    /// Run the added scripts whose text is here, in the order they were added, stopping at
    /// the first that is still on its way. Says whether any ran.
    pub fn run_arrived_scripts(&mut self) -> bool {
        let mut ran = false;
        loop {
            let next = {
                let mut state = self.ctx.state.borrow_mut();
                match state.waiting_scripts.front() {
                    Some(waiting) if waiting.text.is_some() => state.waiting_scripts.pop_front(),
                    _ => None,
                }
            };
            let Some(Waiting { node, module, url, text, .. }) = next else { return ran };
            ran = true;
            match text.expect("checked above") {
                Ok(code) => {
                    self.sync_named_element_globals();
                    if module {
                        let base = self.ctx.state.borrow().base_url.clone();
                        self.eval_module(&code, url.as_ref().or(base.as_ref()));
                    } else {
                        let description = url.as_ref().map_or("<inline script>", Url::as_str).to_string();
                        self.ctx.state.borrow_mut().current_script = Some(node);
                        self.eval(&code, &description);
                        self.ctx.state.borrow_mut().current_script = None;
                    }
                    if url.is_some() {
                        self.dispatch_node_event(node, "load");
                    }
                }
                Err(error) => {
                    let url = url.as_ref().map_or("", Url::as_str);
                    self.ctx.state.borrow_mut().record_error(format!("failed to fetch script {url}: {error}"));
                    self.dispatch_node_event(node, "error");
                }
            }
        }
    }

    /// How many added scripts are still to run.
    pub fn waiting_scripts(&self) -> usize {
        self.ctx.state.borrow().waiting_scripts.len()
    }
}
