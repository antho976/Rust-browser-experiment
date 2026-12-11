//! wisp: telling the page's script side what changed in the tree.
//!
//! Custom elements and `MutationObserver` both need to know when a node joins or leaves the
//! tree, when an attribute changes and when text does. They need it from here, under the
//! DOM's own functions, and not from wrappers around `appendChild` and the rest: a page's
//! polyfill (YouTube runs on one) keeps the functions it found at startup and calls those.
//!
//! Each function that changes the tree notes what it did in a queue; every native method and
//! setter, once it has run, hands the queue to one function the script side registered with
//! `__blitz_reactions`. Until a page registers one (its first `customElements.define` or
//! `MutationObserver.observe`), nothing is noted and nothing is handed over.

use std::cell::Cell;

use blitz_dom::{BaseDocument, NodeId};
use boa_engine::object::builtins::JsArray;
use boa_engine::{Context, JsResult, JsValue, js_string};

use super::{dom_ctx, js_str, node_id_of_value, node_wrapper};
use crate::state::DomCtx;

thread_local! {
    /// Whether anything was noted since the last hand-over: what a native asks, once it has
    /// run, before it goes looking for the queue.
    static PENDING: Cell<bool> = const { Cell::new(false) };
}

pub(crate) enum Change {
    Added { parent: NodeId, nodes: Vec<NodeId> },
    Removed { parent: NodeId, nodes: Vec<NodeId>, connected: bool },
    Attribute { node: NodeId, name: String, old: Option<String> },
    Text { node: NodeId, old: String },
    /// An element made by `createElement`, or the root of a clone.
    Made { node: NodeId },
}

/// A node about to leave its parent.
pub(crate) struct Gone {
    parent: NodeId,
    node: NodeId,
    connected: bool,
}

fn watching(ctx: &DomCtx) -> bool {
    ctx.state.borrow().reactions.is_some()
}

fn note(ctx: &DomCtx, change: Change) {
    ctx.state.borrow_mut().changes.push(change);
    PENDING.set(true);
}

pub(crate) fn connected(doc: &BaseDocument, mut id: NodeId) -> bool {
    let root = doc.root_node().id;
    loop {
        if id == root {
            return true;
        }
        match doc.get_node(id).and_then(|node| node.parent) {
            Some(parent) => id = parent,
            None => return false,
        }
    }
}

/// Whether `node` is in a tree that is not of the page's document: under what a
/// `<template>` holds, or under a fragment the document of such trees made. An element
/// there is not alive: it is no custom element until it is brought into the page's own
/// document, and what is cloned from it there is not either.
pub(crate) fn inert(ctx: &DomCtx, id: NodeId) -> bool {
    inert_root(ctx, id).is_some()
}

/// The root of the tree `id` is in, when that tree is not of the page's document.
pub(crate) fn inert_root(ctx: &DomCtx, mut id: NodeId) -> Option<NodeId> {
    let state = ctx.state.borrow();
    if state.inert_roots.is_empty() {
        return None;
    }
    let doc = ctx.doc.borrow();
    while let Some(parent) = doc.get_node(id).and_then(|node| node.parent) {
        id = parent;
    }
    state.inert_roots.contains(&id).then_some(id)
}

/// `__blitz_inert(what, ...)`: what the document of such trees makes, none of it alive.
/// `"element", namespace or null, name`; `"fragment"`; `"clone", node, deep`. And two that
/// make nothing: `"root", node, document` says that `node` is the root of that document's
/// tree (so that `ownerDocument` under it answers the document), `"unroot", node` that it
/// no longer is.
pub(crate) fn make_inert(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let what = args.first().cloned().unwrap_or_default().to_string(context)?.to_std_string_escaped();
    let text = |index: usize, context: &mut Context| -> JsResult<Option<String>> {
        match args.get(index) {
            Some(value) if !value.is_null_or_undefined() => Ok(Some(value.to_string(context)?.to_std_string_escaped())),
            _ => Ok(None),
        }
    };
    let made = match what.as_str() {
        "element" => {
            let namespace = text(1, context)?;
            let name = text(2, context)?.unwrap_or_default();
            let name = match namespace {
                Some(namespace) => super::qual_name_ns(&name, &namespace),
                None => super::qual_name(&name.to_ascii_lowercase()),
            };
            ctx.doc.borrow_mut().mutate().create_element(name, Vec::new())
        }
        "root" | "unroot" => {
            let Some(node) = args.get(1).and_then(node_id_of_value) else { return Ok(JsValue::undefined()) };
            let mut state = ctx.state.borrow_mut();
            match args.get(2).and_then(JsValue::as_object).filter(|_| what == "root") {
                Some(document) => {
                    state.inert_roots.insert(node);
                    state.other_documents.insert(node, document);
                }
                None => {
                    state.inert_roots.remove(&node);
                    state.other_documents.remove(&node);
                }
            }
            return Ok(JsValue::undefined());
        }
        "clone" => {
            let Some(node) = args.get(1).and_then(node_id_of_value) else { return Ok(JsValue::null()) };
            super::node::clone(&ctx, node, args.get(2).is_some_and(JsValue::to_boolean))
        }
        _ => {
            let fragment = ctx.doc.borrow_mut().mutate().create_element(super::qual_name("#document-fragment"), Vec::new());
            ctx.state.borrow_mut().inert_roots.insert(fragment);
            fragment
        }
    };
    Ok(node_wrapper(&ctx, made, context).into())
}

/// Where `nodes` are now, before they are moved or removed. Empty when nobody watches.
pub(crate) fn leaving(ctx: &DomCtx, nodes: &[NodeId]) -> Vec<Gone> {
    if nodes.is_empty() || !watching(ctx) {
        return Vec::new();
    }
    let doc = ctx.doc.borrow();
    nodes
        .iter()
        .filter_map(|&node| {
            let parent = doc.get_node(node)?.parent?;
            Some(Gone { parent, node, connected: connected(&doc, parent) })
        })
        .collect()
}

/// The children of `node`, when somebody watches (and nothing otherwise).
pub(crate) fn children(ctx: &DomCtx, node: NodeId) -> Vec<NodeId> {
    if !watching(ctx) {
        return Vec::new();
    }
    ctx.doc.borrow().get_node(node).map(|node| node.children.to_vec()).unwrap_or_default()
}

pub(crate) fn parent_of(ctx: &DomCtx, node: NodeId) -> Option<NodeId> {
    ctx.doc.borrow().get_node(node).and_then(|node| node.parent)
}

/// Note that what [`leaving`] saw has gone.
pub(crate) fn left(ctx: &DomCtx, gone: Vec<Gone>) {
    let mut gone = gone.into_iter().peekable();
    while let Some(first) = gone.next() {
        let mut nodes = vec![first.node];
        while let Some(next) = gone.next_if(|next| next.parent == first.parent) {
            nodes.push(next.node);
        }
        note(ctx, Change::Removed { parent: first.parent, nodes, connected: first.connected });
    }
}

/// A script element a script made: it starts once it is in the page with something to run
/// (see `runtime/inserted.rs`).
pub(crate) fn fresh_script(ctx: &DomCtx, node: NodeId) {
    ctx.state.borrow_mut().fresh_scripts.push(node);
}

/// Something changed that may have made a waiting script element ready to start.
pub(crate) fn scripts_may_start(ctx: &DomCtx) {
    if !ctx.state.borrow().fresh_scripts.is_empty() {
        PENDING.set(true);
    }
}

pub(crate) fn joined(ctx: &DomCtx, parent: NodeId, nodes: &[NodeId]) {
    scripts_may_start(ctx);
    crate::runtime::images::joined(ctx, nodes);
    if !nodes.is_empty() && watching(ctx) {
        note(ctx, Change::Added { parent, nodes: nodes.to_vec() });
    }
}

pub(crate) fn made(ctx: &DomCtx, node: NodeId) {
    if watching(ctx) {
        note(ctx, Change::Made { node });
    }
}

/// The attribute's value before a change, when somebody watches: `Some(None)` for one that
/// is not there yet.
pub(crate) fn attribute_before(ctx: &DomCtx, node: NodeId, name: &str) -> Option<Option<String>> {
    watching(ctx).then(|| super::element::read_attr(ctx, node, name))
}

pub(crate) fn attribute(ctx: &DomCtx, node: NodeId, name: &str, old: Option<String>) {
    note(ctx, Change::Attribute { node, name: name.to_string(), old });
}

/// A text node's text before a change, when somebody watches.
pub(crate) fn text_before(ctx: &DomCtx, node: NodeId) -> Option<String> {
    if !watching(ctx) {
        return None;
    }
    let doc = ctx.doc.borrow();
    match doc.get_node(node).map(|node| &node.data) {
        Some(blitz_dom::node::NodeData::Text(data)) => Some(data.content.clone()),
        _ => None,
    }
}

pub(crate) fn text(ctx: &DomCtx, node: NodeId, old: String) {
    note(ctx, Change::Text { node, old });
}

/// Hand what was noted to the script side. Called by every native method and setter once it
/// has run; what the script side then does may change the tree again, and those natives hand
/// over their own.
pub(crate) fn flush(context: &mut Context) {
    if !PENDING.replace(false) {
        return;
    }
    let Ok(ctx) = dom_ctx(context) else { return };
    crate::runtime::inserted::start(&ctx, context);
    let (handler, changes) = {
        let mut state = ctx.state.borrow_mut();
        (state.reactions.clone(), std::mem::take(&mut state.changes))
    };
    let Some(handler) = handler else { return };
    if changes.is_empty() {
        return;
    }
    let mut batch = Vec::with_capacity(changes.len());
    for change in changes {
        let wrap = |id: NodeId, context: &mut Context| JsValue::from(node_wrapper(&ctx, id, context));
        let list = |ids: Vec<NodeId>, context: &mut Context| {
            let nodes: Vec<JsValue> = ids.into_iter().map(|id| wrap(id, context)).collect();
            JsValue::from(JsArray::from_iter(nodes, context))
        };
        let entry = match change {
            Change::Added { parent, nodes } => {
                vec![js_string!("added").into(), wrap(parent, context), list(nodes, context)]
            }
            Change::Removed { parent, nodes, connected } => {
                vec![js_string!("removed").into(), wrap(parent, context), list(nodes, context), connected.into()]
            }
            Change::Attribute { node, name, old } => vec![
                js_string!("attribute").into(),
                wrap(node, context),
                js_str(&name),
                old.map_or(JsValue::null(), |old| js_str(&old)),
            ],
            Change::Text { node, old } => vec![js_string!("text").into(), wrap(node, context), js_str(&old)],
            Change::Made { node } => vec![js_string!("made").into(), wrap(node, context)],
        };
        batch.push(JsValue::from(JsArray::from_iter(entry, context)));
    }
    let batch = JsArray::from_iter(batch, context);
    if let Err(error) = handler.call(&JsValue::undefined(), &[batch.into()], context) {
        ctx.state.borrow_mut().record_error(format!("Uncaught JS error in a reaction: {error}"));
    }
}

/// `__blitz_reactions(fn)`: from now on, hand every change to `fn` as a list of
/// `["added", parent, nodes]`, `["removed", parent, nodes, wasConnected]`,
/// `["attribute", element, name, oldValue]`, `["text", node, oldValue]` and `["made", node]`.
pub(crate) fn set_handler(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    ctx.state.borrow_mut().reactions =
        args.first().and_then(|value| value.as_object()).filter(|object| object.is_callable());
    Ok(JsValue::undefined())
}

/// `__blitz_candidates(root)`: the elements at and under `root` whose name has a hyphen, in
/// tree order: the only ones that can be custom elements. What is inside a `<template>` is
/// not under it.
pub(crate) fn candidates(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let found = {
        let doc = ctx.doc.borrow();
        let mut found = Vec::new();
        let mut stack: Vec<NodeId> = args.first().and_then(node_id_of_value).into_iter().collect();
        while let Some(id) = stack.pop() {
            let Some(node) = doc.get_node(id) else { continue };
            if let Some(element) = node.element_data() {
                let name = &*element.name.local;
                if name.contains('-') && !name.starts_with('#') {
                    found.push(id);
                }
            }
            stack.extend(node.children.iter().rev().copied());
        }
        found
    };
    let found: Vec<JsValue> = found.into_iter().map(|id| node_wrapper(&ctx, id, context).into()).collect();
    Ok(JsArray::from_iter(found, context).into())
}
