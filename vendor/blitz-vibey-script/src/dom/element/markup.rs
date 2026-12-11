//! Element text, HTML serialization, template content, and style access.

use crate::dom::reactions;
use crate::dom::{dom_ctx, this_node_id};
use crate::dom::{js_str, node_wrapper, to_rust_string};
use boa_engine::object::JsObject;
use boa_engine::{Context, JsResult, JsValue};

pub(super) fn get_inner_text(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let mut doc = ctx.doc.borrow_mut();
    doc.resolve_at_frame_time();
    let text = doc
        .get_node(node_id)
        .map(crate::inner_text::inner_text)
        .unwrap_or_default();
    Ok(js_str(&text))
}

// === Style ===

pub(super) fn get_style(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let proto = ctx.state.borrow().protos().style.clone();
    let obj = JsObject::from_proto_and_data(Some(proto), crate::dom::NodeRef { node_id });
    Ok(crate::dom::wrap_style_object(obj, context))
}

/// `HTMLStyleElement.sheet` / `HTMLLinkElement.sheet`: the `CSSStyleSheet`
/// object (built by the JS bootstrap) for the element's stylesheet, or `null`
pub(super) fn get_sheet(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    this_node_id(this)?;
    let sheet = crate::dom::call_js_helper(
        "__blitz_sheet_for_node",
        std::slice::from_ref(this),
        context,
    )?;
    Ok(if sheet.is_undefined() {
        JsValue::null()
    } else {
        sheet
    })
}

// === innerHTML / outerHTML ===

pub(super) fn get_inner_html(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    // wisp: a template's markup is that of its contents
    let node_id = template_contents(&ctx, node_id).unwrap_or(node_id);
    let doc = ctx.doc.borrow();
    let mut html = String::new();
    write_children(&doc, node_id, &mut html);
    Ok(js_str(&html))
}

// wisp: markup as HTML writes it. Blitz's own writer is XML's: an element with no children
// came out as `<p />`, which read back as HTML is a `<p>` left open, so a page that set
// markup it had just read got another tree; comments and a template's contents were left
// out.

/// The elements HTML writes with no end tag.
const VOID: &[&str] = &[
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input",
    "keygen", "link", "meta", "param", "source", "track", "wbr",
];
/// The elements whose text is written as it is.
const RAW_TEXT: &[&str] = &["style", "script", "xmp", "iframe", "noembed", "noframes", "plaintext"];

fn escape(text: &str, attribute: bool, out: &mut String) {
    for char in text.chars() {
        match char {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            other => out.push(other),
        }
    }
}

fn write_children(doc: &blitz_dom::BaseDocument, node_id: blitz_dom::NodeId, out: &mut String) {
    let Some(node) = doc.get_node(node_id) else { return };
    for child in &node.children {
        write_node(doc, *child, out);
    }
}

fn write_node(doc: &blitz_dom::BaseDocument, node_id: blitz_dom::NodeId, out: &mut String) {
    use blitz_dom::NodeData;
    let Some(node) = doc.get_node(node_id) else { return };
    let html = blitz_dom::ns!(html);
    match &node.data {
        NodeData::Element(element) => {
            let name: &str = &element.name.local;
            out.push('<');
            out.push_str(name);
            for attribute in element.attrs() {
                out.push(' ');
                if let Some(prefix) = &attribute.name.prefix {
                    out.push_str(prefix);
                    out.push(':');
                }
                out.push_str(&attribute.name.local);
                out.push_str("=\"");
                escape(&attribute.value, true, out);
                out.push('"');
            }
            out.push('>');
            if element.name.ns == html && VOID.contains(&name) {
                return;
            }
            // A template's children are its contents.
            write_children(doc, element.template_contents.unwrap_or(node_id), out);
            out.push_str("</");
            out.push_str(name);
            out.push('>');
        }
        NodeData::Text(text) => {
            let raw = node
                .parent
                .and_then(|parent| doc.get_node(parent))
                .and_then(|parent| parent.element_data())
                .is_some_and(|parent| parent.name.ns == html && RAW_TEXT.contains(&&*parent.name.local));
            if raw {
                out.push_str(&text.content);
            } else {
                escape(&text.content, false, out);
            }
        }
        NodeData::Comment { contents } => {
            out.push_str("<!--");
            out.push_str(contents);
            out.push_str("-->");
        }
        _ => write_children(doc, node_id, out),
    }
}

pub(super) fn set_inner_html(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let html = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;

    // wisp: a template's markup goes into its contents, which are no part of the page. It is
    // parsed as a template's (rows and cells may stand alone there), then moved across.
    if let Some(contents) = template_contents(&ctx, node_id) {
        let mut doc = ctx.doc.borrow_mut();
        let mut mutr = doc.mutate();
        for child_id in mutr.child_ids(contents) {
            mutr.remove_node(child_id);
        }
        mutr.set_inner_html(node_id, &html);
        let parsed = mutr.child_ids(node_id);
        for child_id in &parsed {
            mutr.remove_node(*child_id);
        }
        mutr.append_children(contents, &parsed);
        return Ok(JsValue::undefined());
    }
    // wisp: what goes and what comes, for whoever watches
    let gone = reactions::leaving(&ctx, &reactions::children(&ctx, node_id));
    let now = {
        let mut doc = ctx.doc.borrow_mut();
        let mut mutr = doc.mutate();
        // Detach (rather than drop) any existing children so that JS wrappers
        // referencing them remain valid.
        for child_id in mutr.child_ids(node_id) {
            mutr.remove_node(child_id);
        }
        mutr.set_inner_html(node_id, &html);
        mutr.child_ids(node_id)
    };
    reactions::left(&ctx, gone);
    reactions::joined(&ctx, node_id, &now);
    Ok(JsValue::undefined())
}

/// wisp: the contents fragment of `node_id` when it is a `<template>`, made if it has none.
fn template_contents(ctx: &crate::state::DomCtx, node_id: blitz_dom::NodeId) -> Option<blitz_dom::NodeId> {
    let is_template = ctx
        .doc
        .borrow()
        .get_node(node_id)
        .and_then(|node| node.element_data())
        .is_some_and(|element| element.name.local == blitz_dom::local_name!("template"));
    is_template.then(|| ctx.doc.borrow_mut().mutate().template_contents(node_id))
}

/// `HTMLTemplateElement.content`: the template's inert contents fragment.
/// Returns `undefined` for non-template elements.
pub(super) fn get_content(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;

    let is_template = ctx
        .doc
        .borrow()
        .get_node(node_id)
        .and_then(|node| node.element_data())
        .is_some_and(|element| element.name.local == blitz_dom::local_name!("template"));
    if !is_template {
        return Ok(JsValue::undefined());
    }

    // Lazily create the contents fragment for templates created by script
    let contents_id = ctx.doc.borrow_mut().mutate().template_contents(node_id);
    // wisp: what it holds is not of the page's document (`reactions::inert`)
    ctx.state.borrow_mut().inert_roots.insert(contents_id);
    Ok(node_wrapper(&ctx, contents_id, context).into())
}

pub(super) fn get_outer_html(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let doc = ctx.doc.borrow();
    let mut html = String::new();
    write_node(&doc, node_id, &mut html);
    Ok(js_str(&html))
}
