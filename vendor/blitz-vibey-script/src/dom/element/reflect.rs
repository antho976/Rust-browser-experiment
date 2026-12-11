//! wisp: attributes as properties (`script.src`, `img.alt`, `a.target`, `input.name`...).
//!
//! Upstream gives an element `id`, `className`, `href`, `value` and a handful more; every
//! other one read as `undefined`, and the first `script.src.indexOf(...)` on a page ended its
//! script.
//!
//! Each is on the elements HTML gives it to and no other (`install_for`), and the few every
//! element has are on the prototype they all share (`install`). They were all on every
//! element at first, and that is not a harmless excess: `"data" in element` is how a page's
//! sanitizer tells a property of the browser's from one of the page's own (YouTube's does,
//! on an element of a made-up name), and an element that keeps its content in `this.data`
//! must not have it written into an attribute.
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
    ($tag:ident, $proto:ident, $context:ident, $get:ident, $set:ident, [$($property:literal => $attribute:literal, $tags:literal);* $(;)?]) => {$({
        fn get(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
            $get($attribute, this, context)
        }
        fn set(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
            $set($attribute, this, args, context)
        }
        if has($tags, $tag) {
            define_accessor($proto, $property, Some(get), Some(set), $context);
        }
    })*};
}

macro_rules! reflect_number {
    ($tag:ident, $proto:ident, $context:ident, [$($property:literal => $attribute:literal, $fallback:literal, $tags:literal);* $(;)?]) => {$({
        fn get(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
            number_getter($attribute, $fallback, this, context)
        }
        fn set(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
            number_setter($attribute, this, args, context)
        }
        if has($tags, $tag) {
            define_accessor($proto, $property, Some(get), Some(set), $context);
        }
    })*};
}

/// Whether `tag` is one of the names in `tags`, which are separated by spaces. `*` is every
/// element.
pub(in crate::dom) fn has(tags: &str, tag: &str) -> bool {
    tags.split(' ').any(|name| name == tag)
}

/// What every element has, on the prototype they share.
pub(super) fn install(proto: &JsObject, context: &mut Context) {
    let tag = "*";
    reflect!(tag, proto, context, attr_getter, attr_setter, [
        "title" => "title", "*"; "lang" => "lang", "*"; "dir" => "dir", "*"; "slot" => "slot", "*";
        "nonce" => "nonce", "*"; "role" => "role", "*"; "inputMode" => "inputmode", "*";
        "enterKeyHint" => "enterkeyhint", "*"; "accessKey" => "accesskey", "*";
    ]);
    reflect!(tag, proto, context, flag_getter, flag_setter, ["inert" => "inert", "*"]);
    define_accessor(proto, "tabIndex", Some(tab_index), Some(set_tab_index), context);
}

/// What the element named `tag` has of its own, onto `proto`. The lists are HTML's.
pub(super) fn install_for(tag: &str, proto: &JsObject, context: &mut Context) {
    reflect!(tag, proto, context, attr_getter, attr_setter, [
        "name" => "name", "a button details embed fieldset form iframe img input map meta object output param select slot textarea";
        "target" => "target", "a area base form link";
        "rel" => "rel", "a area form link";
        "alt" => "alt", "area img input";
        "as" => "as", "link";
        "integrity" => "integrity", "link script";
        "referrerPolicy" => "referrerpolicy", "a area iframe img link script";
        "loading" => "loading", "iframe img";
        "decoding" => "decoding", "img";
        "srcset" => "srcset", "img source";
        "sizes" => "sizes", "img link source";
        "method" => "method", "form";
        "enctype" => "enctype", "form";
        "autocomplete" => "autocomplete", "form input select textarea";
        "pattern" => "pattern", "input";
        "min" => "min", "input meter";
        "max" => "max", "input meter progress";
        "step" => "step", "input";
        "accept" => "accept", "input";
        "wrap" => "wrap", "textarea";
        "label" => "label", "optgroup option track";
        "scope" => "scope", "th";
        "abbr" => "abbr", "td th";
        "content" => "content", "meta";
        "httpEquiv" => "http-equiv", "meta";
        "download" => "download", "a area";
        "hreflang" => "hreflang", "a link";
        "coords" => "coords", "a area";
        "shape" => "shape", "a area";
        "useMap" => "usemap", "img input object";
        "srcdoc" => "srcdoc", "iframe";
        "sandbox" => "sandbox", "iframe";
        "allow" => "allow", "iframe";
        "htmlFor" => "for", "label output script";
        "kind" => "kind", "track";
        "srclang" => "srclang", "track";
        "charset" => "charset", "a link meta script";
        "align" => "align", "caption col colgroup div embed h1 h2 h3 h4 h5 h6 hr iframe img input legend object p table tbody td tfoot th thead tr";
        "rev" => "rev", "a link";
        "defaultValue" => "value", "input output textarea";
    ]);
    reflect!(tag, proto, context, url_getter, attr_setter, [
        "src" => "src", "audio embed frame iframe img input script source track video";
        "currentSrc" => "src", "audio img source video";
        "action" => "action", "form";
        "poster" => "poster", "video";
        "cite" => "cite", "blockquote del ins q";
        "data" => "data", "object";
        "formAction" => "formaction", "button input";
        "longDesc" => "longdesc", "frame iframe img";
    ]);
    reflect!(tag, proto, context, maybe_getter, maybe_setter, [
        "crossOrigin" => "crossorigin", "audio img link script video";
        "fetchPriority" => "fetchpriority", "iframe img link script";
    ]);
    reflect!(tag, proto, context, flag_getter, flag_setter, [
        "async" => "async", "script"; "defer" => "defer", "script"; "noModule" => "nomodule", "script";
        "required" => "required", "input select textarea"; "readOnly" => "readonly", "input textarea";
        "multiple" => "multiple", "input select"; "open" => "open", "details dialog";
        "controls" => "controls", "audio video"; "loop" => "loop", "audio video";
        "muted" => "muted", "audio video"; "autoplay" => "autoplay", "audio video";
        "playsInline" => "playsinline", "video"; "allowFullscreen" => "allowfullscreen", "iframe";
        "noValidate" => "novalidate", "form"; "formNoValidate" => "formnovalidate", "button input";
        "default" => "default", "track"; "reversed" => "reversed", "ol"; "isMap" => "ismap", "img";
        "selected" => "selected", "option"; "defaultChecked" => "checked", "input";
    ]);
    reflect_number!(tag, proto, context, [
        "maxLength" => "maxlength", -1, "input textarea"; "minLength" => "minlength", -1, "input textarea";
        "colSpan" => "colspan", 1, "td th"; "rowSpan" => "rowspan", 1, "td th";
        "span" => "span", 1, "col colgroup"; "start" => "start", 1, "ol";
        "cols" => "cols", 20, "textarea"; "rows" => "rows", 2, "textarea"; "size" => "size", 0, "input select";
    ]);
    if tag == "canvas" {
        // wisp: a canvas hands these to the script side, which is compiled when first asked
        // (`__blitz_canvas(member, canvas, ...arguments)`).
        macro_rules! script_side {
            ($($member:literal),*) => {$({
                fn call(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
                    crate::dom::this_node_id(this)?;
                    let canvas = context.global_object().get(boa_engine::js_string!("__blitz_canvas"), context)?;
                    let Some(canvas) = canvas.as_callable() else { return Ok(JsValue::null()) };
                    let mut all = vec![JsValue::from(boa_engine::js_string!($member)), this.clone()];
                    all.extend_from_slice(args);
                    canvas.call(&JsValue::undefined(), &all, context)
                }
                crate::dom::define_method(proto, $member, 1, call, context);
            })*};
        }
        script_side!("getContext", "toDataURL", "toBlob");
    }
    if tag == "img" {
        use crate::runtime::images;
        define_accessor(proto, "complete", Some(images::complete), None, context);
        define_accessor(proto, "naturalWidth", Some(images::natural_width), None, context);
        define_accessor(proto, "naturalHeight", Some(images::natural_height), None, context);
    }
    if has("a option script title", tag) {
        use crate::dom::node::{set_text_content, text_content};
        define_accessor(proto, "text", Some(text_content), Some(set_text_content), context);
    }
}
