//! wisp: attributes as properties (`script.src`, `img.alt`, `a.target`, `input.name`...).
//!
//! Upstream gives an element `id`, `className`, `href`, `value` and a handful more; every
//! other one read as `undefined`, and the first `script.src.indexOf(...)` on a page ended its
//! script. All elements share one prototype here, so each of these is on every element:
//! `div.src` is `""` where a browser says `undefined`.
//!
//! Native, one function pair per property, because the same table written in the page's own
//! language cost 0.7 MiB and 1.5 ms on every scripted page (docs/perf/SITES-2026-12-11.md).

use boa_engine::object::JsObject;
use boa_engine::{Context, JsResult, JsValue};

use super::attributes::{attr_getter, attr_setter, clear_attr, read_attr, write_attr};
use crate::dom::{define_accessor, dom_ctx, js_str, this_node_id};

fn first(args: &[JsValue]) -> JsValue {
    args.first().cloned().unwrap_or_default()
}

/// An address is given back whole, against the document's own.
fn url_getter(name: &str, this: &JsValue, context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some(value) = read_attr(&ctx, this_node_id(this)?, name) else {
        return Ok(js_str(""));
    };
    let base = ctx.state.borrow().base_url.clone();
    let whole = base.and_then(|base| base.join(value.trim()).ok());
    Ok(js_str(whole.as_ref().map_or(value.as_str(), |url| url.as_str())))
}

fn flag_getter(name: &str, this: &JsValue, context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    Ok(read_attr(&ctx, this_node_id(this)?, name).is_some().into())
}

fn flag_setter(name: &str, this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    if first(args).to_boolean() {
        if read_attr(&ctx, node_id, name).is_none() {
            write_attr(&ctx, node_id, name, "");
        }
    } else {
        clear_attr(&ctx, node_id, name);
    }
    Ok(JsValue::undefined())
}

/// `null` when the attribute is absent, and setting `null` removes it.
fn maybe_getter(name: &str, this: &JsValue, context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    Ok(read_attr(&ctx, this_node_id(this)?, name).map_or(JsValue::null(), |value| js_str(&value)))
}

fn maybe_setter(name: &str, this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = first(args);
    if !value.is_null() {
        return attr_setter(name, this, args, context);
    }
    let ctx = dom_ctx(context)?;
    clear_attr(&ctx, this_node_id(this)?, name);
    Ok(JsValue::undefined())
}

fn number_getter(name: &str, fallback: i32, this: &JsValue, context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let value = read_attr(&ctx, this_node_id(this)?, name).and_then(|value| value.trim().parse::<i32>().ok());
    Ok(value.unwrap_or(fallback).into())
}

fn number_setter(name: &str, this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let value = first(args).to_i32(context)?;
    write_attr(&ctx, node_id, name, &value.to_string());
    Ok(JsValue::undefined())
}

/// `tabIndex` without the attribute: 0 on what takes the focus by itself, -1 elsewhere.
fn tab_index(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    if let Some(value) = read_attr(&ctx, node_id, "tabindex").and_then(|value| value.trim().parse::<i32>().ok()) {
        return Ok(value.into());
    }
    let doc = ctx.doc.borrow();
    let name = doc.get_node(node_id).and_then(|node| node.element_data()).map(|element| element.name.local.to_string());
    let takes = matches!(
        name.as_deref(),
        Some("a" | "area" | "button" | "iframe" | "input" | "select" | "textarea" | "summary")
    );
    Ok(if takes { 0 } else { -1 }.into())
}

fn set_tab_index(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    number_setter("tabindex", this, args, context)
}

macro_rules! reflect {
    ($proto:ident, $context:ident, $get:ident, $set:ident, [$($property:literal => $attribute:literal),* $(,)?]) => {$({
        fn get(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
            $get($attribute, this, context)
        }
        fn set(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
            $set($attribute, this, args, context)
        }
        define_accessor($proto, $property, Some(get), Some(set), $context);
    })*};
}

macro_rules! reflect_number {
    ($proto:ident, $context:ident, [$($property:literal => $attribute:literal, $fallback:literal);* $(;)?]) => {$({
        fn get(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
            number_getter($attribute, $fallback, this, context)
        }
        fn set(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
            number_setter($attribute, this, args, context)
        }
        define_accessor($proto, $property, Some(get), Some(set), $context);
    })*};
}

pub(super) fn install(proto: &JsObject, context: &mut Context) {
    reflect!(proto, context, attr_getter, attr_setter, [
        "title" => "title", "lang" => "lang", "dir" => "dir", "slot" => "slot", "name" => "name",
        "target" => "target", "rel" => "rel", "alt" => "alt", "as" => "as", "integrity" => "integrity",
        "referrerPolicy" => "referrerpolicy", "loading" => "loading", "decoding" => "decoding",
        "srcset" => "srcset", "sizes" => "sizes", "method" => "method", "enctype" => "enctype",
        "autocomplete" => "autocomplete", "pattern" => "pattern", "min" => "min", "max" => "max",
        "step" => "step", "accept" => "accept", "wrap" => "wrap", "label" => "label", "scope" => "scope",
        "abbr" => "abbr", "content" => "content", "httpEquiv" => "http-equiv", "nonce" => "nonce",
        "role" => "role", "download" => "download", "hreflang" => "hreflang", "coords" => "coords",
        "shape" => "shape", "useMap" => "usemap", "srcdoc" => "srcdoc", "sandbox" => "sandbox",
        "allow" => "allow", "htmlFor" => "for", "kind" => "kind", "srclang" => "srclang",
        "inputMode" => "inputmode", "enterKeyHint" => "enterkeyhint", "accessKey" => "accesskey",
        "charset" => "charset", "align" => "align", "rev" => "rev", "defaultValue" => "value",
    ]);
    reflect!(proto, context, url_getter, attr_setter, [
        "src" => "src", "action" => "action", "poster" => "poster", "cite" => "cite", "data" => "data",
        "formAction" => "formaction", "longDesc" => "longdesc",
    ]);
    reflect!(proto, context, maybe_getter, maybe_setter, [
        "crossOrigin" => "crossorigin", "fetchPriority" => "fetchpriority",
    ]);
    reflect!(proto, context, flag_getter, flag_setter, [
        "async" => "async", "defer" => "defer", "noModule" => "nomodule", "required" => "required",
        "readOnly" => "readonly", "multiple" => "multiple", "open" => "open", "controls" => "controls",
        "loop" => "loop", "muted" => "muted", "autoplay" => "autoplay", "playsInline" => "playsinline",
        "allowFullscreen" => "allowfullscreen", "inert" => "inert", "noValidate" => "novalidate",
        "formNoValidate" => "formnovalidate", "default" => "default", "reversed" => "reversed",
        "isMap" => "ismap", "selected" => "selected", "defaultChecked" => "checked",
    ]);
    reflect_number!(proto, context, [
        "maxLength" => "maxlength", -1; "minLength" => "minlength", -1; "colSpan" => "colspan", 1;
        "rowSpan" => "rowspan", 1; "span" => "span", 1; "start" => "start", 1; "cols" => "cols", 20;
        "rows" => "rows", 2; "size" => "size", 0;
    ]);
    define_accessor(proto, "tabIndex", Some(tab_index), Some(set_tab_index), context);
}
