//! wisp: `load` and `error` for images, and what an image knows of itself.
//!
//! Upstream an `<img>` said neither, and `naturalWidth` was the width it was laid out at. A
//! page that keeps a picture invisible until it has loaded (YouTube's thumbnails) kept it so.
//!
//! An image is waited for from the moment its `src` is set, or it joins the page with one.
//! Each time the document is driven, those waited for are looked at: one whose picture is
//! there is told `load`. Blitz says nothing when a picture fails, so `error` is told for an
//! empty source at once, and otherwise only when nothing has come for [`GIVE_UP`].

use std::time::{Duration, Instant};

use blitz_dom::node::ImageData;
use blitz_dom::{BaseDocument, NodeId, local_name};
use boa_engine::{Context, JsResult, JsValue};

use super::ScriptRuntime;
use crate::dom::{dom_ctx, this_node_id};
use crate::state::DomCtx;

/// How long a picture may take before its element is told it failed.
const GIVE_UP: Duration = Duration::from_secs(30);

/// An image that has not been told how its picture went.
pub(crate) struct Awaited {
    node: NodeId,
    src: String,
    since: Instant,
    /// The picture it showed when this one was asked for: until that changes, what is there
    /// is the old one.
    had: Option<u64>,
}

/// The `src` of `node` when it is an `<img>` that has one. One without asks for nothing.
fn source(doc: &BaseDocument, node: NodeId) -> Option<String> {
    let element = doc.get_node(node)?.element_data()?;
    if element.name.local != local_name!("img") {
        return None;
    }
    element.attr(local_name!("src")).map(str::to_string)
}

/// What tells one picture from another: `None` for no picture.
fn picture(doc: &BaseDocument, node: NodeId) -> Option<u64> {
    match doc.get_node(node)?.element_data()?.image_data()? {
        ImageData::Raster(raster) => Some(raster.data.id()),
        ImageData::None => None,
        #[allow(unreachable_patterns)]
        _ => Some(0),
    }
}

/// `node`'s source was set: if it is an image, its picture will be waited for. Only noted
/// here, for the document may be in the middle of a change.
pub(crate) fn asked(ctx: &DomCtx, node: NodeId) {
    ctx.state.borrow_mut().images_to_look_at.push(node);
}

/// The same for every image among `nodes` and under them, which have joined the page.
pub(crate) fn joined(ctx: &DomCtx, nodes: &[NodeId]) {
    ctx.state.borrow_mut().images_to_look_at.extend_from_slice(nodes);
}

/// Start waiting for the images among what was noted, and under it.
fn look(doc: &BaseDocument, state: &mut crate::state::RuntimeState) {
    let mut left = std::mem::take(&mut state.images_to_look_at);
    while let Some(id) = left.pop() {
        let Some(node) = doc.get_node(id) else { continue };
        left.extend(node.children.iter().copied());
        let Some(src) = source(doc, id) else { continue };
        // The picture it was last told of is the one it shows until the next arrives.
        let had = match state.told_images.get(&id) {
            Some((told, _)) if *told == src => continue,
            Some((_, picture)) => *picture,
            None => None,
        };
        let waiting = Awaited { node: id, src, since: Instant::now(), had };
        match state.awaited_images.iter_mut().find(|awaited| awaited.node == id) {
            Some(awaited) if awaited.src == waiting.src => {}
            Some(awaited) => *awaited = waiting,
            None => state.awaited_images.push(waiting),
        }
    }
}

enum Verdict {
    Wait,
    Forget,
    Tell(&'static str, Option<u64>),
}

impl ScriptRuntime {
    /// Whether any image is waited for.
    pub fn awaits_images(&self) -> bool {
        let state = self.ctx.state.borrow();
        !state.awaited_images.is_empty() || !state.images_to_look_at.is_empty()
    }

    /// Tell the images whose pictures are here, or are not coming. Says whether any was told.
    pub fn settle_images(&mut self) -> bool {
        let mut tell = Vec::new();
        {
            let doc = self.ctx.doc.borrow();
            let mut state = self.ctx.state.borrow_mut();
            look(&doc, &mut state);
            let mut told = Vec::new();
            state.awaited_images.retain(|awaited| {
                let verdict = match source(&doc, awaited.node) {
                    // Gone, or asked for another picture since (which is waited for apart).
                    None => Verdict::Forget,
                    Some(src) if src != awaited.src => Verdict::Forget,
                    Some(src) => match picture(&doc, awaited.node) {
                        // The picture asked for, or the same one asked for again.
                        Some(now) if Some(now) != awaited.had || awaited.since.elapsed() > Duration::from_millis(250) => {
                            Verdict::Tell("load", Some(now))
                        }
                        Some(_) => Verdict::Wait,
                        None if src.trim().is_empty() => Verdict::Tell("error", None),
                        // An image that is not in the page is not fetched: it may yet join.
                        None if !crate::dom::reactions::connected(&doc, awaited.node) => {
                            if awaited.since.elapsed() > GIVE_UP * 4 { Verdict::Forget } else { Verdict::Wait }
                        }
                        None if awaited.since.elapsed() > GIVE_UP => Verdict::Tell("error", None),
                        None => Verdict::Wait,
                    },
                };
                match verdict {
                    Verdict::Wait => true,
                    Verdict::Forget => false,
                    Verdict::Tell(event, picture) => {
                        tell.push((awaited.node, event));
                        told.push((awaited.node, (awaited.src.clone(), picture)));
                        false
                    }
                }
            });
            state.told_images.extend(told);
        }
        for (node, event) in &tell {
            self.dispatch_node_event(*node, event);
        }
        !tell.is_empty()
    }
}

/// `img.complete`: it has no source, or has been told how the one it has went.
pub(crate) fn complete(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node = this_node_id(this)?;
    let Some(src) = source(&ctx.doc.borrow(), node) else { return Ok(true.into()) };
    let told = ctx.state.borrow().told_images.get(&node).is_some_and(|(told, _)| *told == src);
    Ok(told.into())
}

fn natural(this: &JsValue, context: &mut Context, width: bool) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node = this_node_id(this)?;
    let doc = ctx.doc.borrow();
    let size = doc
        .get_node(node)
        .and_then(|node| node.element_data())
        .and_then(|element| element.raster_image_data())
        .map_or(0, |raster| if width { raster.width } else { raster.height });
    Ok(size.into())
}

/// `img.naturalWidth`: the picture's own width, 0 until it is here.
pub(crate) fn natural_width(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    natural(this, context, true)
}

/// `img.naturalHeight`.
pub(crate) fn natural_height(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    natural(this, context, false)
}
