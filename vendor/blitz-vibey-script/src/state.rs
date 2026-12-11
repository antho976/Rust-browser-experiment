//! Shared state accessible from both the Rust side (`ScriptDocument`) and the
//! JavaScript side (native functions registered with the Boa `Context`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use blitz_dom::{BaseDocument, NodeId};
use boa_engine::object::JsObject;
use boa_engine::{Finalize, JsData, Trace};
use url::Url;

use crate::clock::ScriptClock;
use crate::fetch::ScriptFetcher;
use crate::timers::TimerQueue;

/// Prototype objects for the DOM wrapper classes
pub(crate) struct DomProtos {
    pub node: JsObject,
    pub element: JsObject,
    /// wisp: what `Text.prototype`, `Comment.prototype` and `DocumentFragment.prototype` are
    /// (the first two under upstream's one prototype for both, now `CharacterData.prototype`)
    pub text: JsObject,
    pub comment: JsObject,
    pub fragment: JsObject,
    pub document: JsObject,
    pub event: JsObject,
    pub style: JsObject,
    pub computed_style: JsObject,
}

/// The document's `readyState`
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ReadyState {
    #[default]
    Loading,
    Interactive,
    Complete,
}

impl ReadyState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Interactive => "interactive",
            Self::Complete => "complete",
        }
    }
}

/// An event listener registered via `addEventListener`
#[derive(Clone)]
pub(crate) struct Listener {
    pub callback: JsObject,
    pub capture: bool,
    pub once: bool,
}

pub(crate) type ListenerMap = HashMap<String, Vec<Listener>>;

/// State owned by the script runtime but shared (via `Rc`) with the native
/// functions exposed to JavaScript.
///
/// Note: this struct stores Boa GC handles (`JsObject`s) in ordinary Rust
/// collections. That is sound because Boa GC handles held outside of the GC
/// heap act as roots (they keep their referents alive).
#[derive(Default)]
pub(crate) struct RuntimeState {
    /// Prototypes for DOM wrapper objects. Set once during runtime initialisation.
    pub protos: Option<DomProtos>,
    /// Cache of JS wrapper objects, keyed by node id.
    ///
    /// DOM wrappers must be cached so that a given DOM node is always represented
    /// by the *same* JS object: scripts rely on object identity (`===`) and on
    /// expando properties persisting across accesses.
    pub node_wrappers: HashMap<NodeId, JsObject>,
    /// The document's single JS Selection wrapper.
    pub selection: Option<JsObject>,
    /// Event listeners registered on nodes, keyed by node id then event type.
    pub node_listeners: HashMap<NodeId, ListenerMap>,
    /// Event listeners registered on `window`.
    pub window_listeners: ListenerMap,
    /// Pending timers (`setTimeout`/`setInterval`/`requestAnimationFrame`)
    pub timers: TimerQueue,
    /// The clock driving timer deadlines and `Date`
    pub clock: ScriptClock,
    /// Messages sent from JavaScript to the embedder via the
    /// `__blitz_send_message` native function. Drained with
    /// [`ScriptDocument::take_messages`](crate::ScriptDocument::take_messages).
    pub outbound_messages: Vec<String>,
    /// The value exposed as `document.readyState`
    pub ready_state: ReadyState,
    /// Uncaught JavaScript errors (from script loading/evaluation, event
    /// listeners, timer callbacks and promise jobs). Drained with
    /// [`ScriptDocument::take_js_errors`](crate::ScriptDocument::take_js_errors).
    pub uncaught_errors: Vec<String>,
    /// Set while a window `error` event is being dispatched for an uncaught
    /// exception, so that exceptions thrown by `error` handlers themselves are
    /// only recorded and not re-dispatched
    pub dispatching_error_event: bool,
    /// The document base URL, against which `fetch()` URLs are resolved
    pub base_url: Option<Url>,
    /// Fetcher backing `fetch()` (shared with `<script src>` and module loading)
    pub fetcher: Option<Rc<RefCell<Box<dyn ScriptFetcher>>>>,
    /// wisp: the id the next `fetch()` that answers later will carry
    pub next_fetch: u64,
    /// wisp: `fetch()`es begun and not yet answered
    pub pending_fetches: std::collections::HashSet<u64>,
    /// wisp: the bootstrap's function that settles a `fetch()` promise when its answer lands
    pub fetch_settle: Option<JsObject>,
    /// wisp: the script side's function that is told what changed in the tree, once a page
    /// has asked to be told (see `dom/reactions.rs`)
    pub reactions: Option<JsObject>,
    /// wisp: what changed since that function was last called
    pub changes: Vec<crate::dom::reactions::Change>,
    /// wisp: the prototype of each HTML element met so far that has properties of its own,
    /// by its name; `None` for one that has none (`dom::tag_proto`)
    pub tag_protos: HashMap<String, Option<JsObject>>,
    /// wisp: promises that were rejected with nobody to hear of it, until the jobs of the
    /// moment are done (`runtime/rejections.rs`)
    pub rejected: Vec<JsObject>,
    /// wisp: the fragments that are not of the page's document: what a `<template>` holds,
    /// and fragments made by the document those belong to (`dom/reactions.rs`, `inert`)
    pub inert_roots: std::collections::HashSet<NodeId>,
    /// wisp: the document a script holds for such a root, when it is one a script was given
    /// (`DOMParser`, `createHTMLDocument`): what `ownerDocument` answers under it
    pub other_documents: HashMap<NodeId, JsObject>,
    /// wisp: the function each `on<event>` attribute met so far stands for, with the text it
    /// was made from; `None` for text that would not compile (`runtime/events.rs`)
    pub attribute_handlers: HashMap<(NodeId, String), (String, Option<JsObject>)>,
    /// wisp: images that have not been told how their picture went (`runtime/images.rs`)
    pub awaited_images: Vec<crate::runtime::images::Awaited>,
    /// wisp: and those that have, with the source they were told about and the picture
    pub told_images: HashMap<NodeId, (String, Option<u64>)>,
    /// wisp: nodes that may be such images, or hold some, not looked at yet
    pub images_to_look_at: Vec<NodeId>,
    /// wisp: script elements a script made, which have not started (`runtime/inserted.rs`)
    pub fresh_scripts: Vec<NodeId>,
    /// wisp: those that started and wait for their text, in the order they were added
    pub waiting_scripts: crate::runtime::inserted::Queue,
    /// wisp: the `<script>` element whose code is running (`document.currentScript`)
    pub current_script: Option<NodeId>,
}

/// Maximum number of errors stored in [`RuntimeState::uncaught_errors`] between
/// drains, so that memory use is bounded for embedders which never drain them
const MAX_STORED_ERRORS: usize = 256;

impl RuntimeState {
    /// Record an error for the embedder to collect via
    /// [`ScriptDocument::take_js_errors`](crate::ScriptDocument::take_js_errors).
    /// Errors beyond [`MAX_STORED_ERRORS`] are dropped (with a marker) until the
    /// stored errors are drained.
    pub fn record_error(&mut self, message: String) {
        use std::cmp::Ordering;
        match self.uncaught_errors.len().cmp(&MAX_STORED_ERRORS) {
            Ordering::Less => self.uncaught_errors.push(message),
            Ordering::Equal => self
                .uncaught_errors
                .push("(further errors suppressed)".to_string()),
            Ordering::Greater => {}
        }
    }

    pub fn protos(&self) -> &DomProtos {
        self.protos
            .as_ref()
            .expect("DOM prototypes not initialised")
    }
}

/// Cloneable handle to the document and the runtime state. This is stored as
/// host-defined data on the Boa [`Context`](boa_engine::Context) so that native
/// functions can access the DOM.
#[derive(Clone, Trace, Finalize, JsData)]
pub(crate) struct DomCtx {
    #[unsafe_ignore_trace]
    pub doc: Rc<RefCell<BaseDocument>>,
    #[unsafe_ignore_trace]
    pub state: Rc<RefCell<RuntimeState>>,
}

impl DomCtx {
    pub fn new(doc: Rc<RefCell<BaseDocument>>) -> Self {
        // Start the script clock at the document's frame time, so that timers and `Date`
        // run on the same timeline as the document's animations
        let state = RuntimeState {
            clock: ScriptClock::new(doc.borrow().frame_time()),
            ..Default::default()
        };
        Self {
            doc,
            state: Rc::new(RefCell::new(state)),
        }
    }
}
