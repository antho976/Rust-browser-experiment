//! JavaScript execution on top of Blitz
//!
//! This crate implements a [`ScriptDocument`]: a wrapper around a [`BaseDocument`](blitz_dom::BaseDocument)
//! which can execute the JavaScript contained in (or referenced by) the document's `<script>` tags
//! using the [Boa](https://boajs.dev) JavaScript engine, and which exposes JavaScript DOM APIs
//! (`document`, elements, events, timers, etc) backed by `blitz-dom` to the scripts it runs.
//!
//! It is capable of running real-world JavaScript frameworks such as [Preact](https://preactjs.com/).
//!
//! ### Example
//!
//! ```rust
//! use blitz_vibey_script::ScriptDocument;
//! use blitz_dom::DocumentConfig;
//!
//! let mut doc = ScriptDocument::from_html(
//!     r#"
//!         <div id="root"></div>
//!         <script>
//!             const el = document.createElement("h1");
//!             el.textContent = "Hello from JS";
//!             document.getElementById("root").appendChild(el);
//!         </script>
//!     "#,
//!     DocumentConfig::default(),
//! );
//! doc.execute_scripts();
//! ```

#![allow(clippy::collapsible_if)]

mod clock;
mod document;
mod dom;
mod event_handler;
mod fetch;
mod inner_text;
mod runtime;
mod state;
mod timers;

pub use document::ScriptDocument;
/// wisp: set to have each recorded script error carry its stack. For diagnosis: a stack is
/// long, and a page can throw thousands of errors.
/// wisp: what the script engine's garbage collector has done on this thread: how many
/// collections, the milliseconds they took, the bytes and the number of the boxes it holds.
pub fn gc_stats() -> (usize, f64, usize, usize) {
    let stats = boa_gc::stats();
    (stats.collections, stats.nanos as f64 / 1e6, stats.bytes, stats.boxes)
}

/// wisp: see `boa_gc::set_used_space_percentage`.
pub fn set_gc_used_space_percentage(percent: usize) {
    boa_gc::set_used_space_percentage(percent);
}

pub static ERROR_STACKS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub use fetch::{
    DefaultScriptFetcher, FetchAnswer, FetchError, FetchRequest, ScriptFetcher, document_may_load,
};
