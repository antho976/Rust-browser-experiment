//! Global registration and the ordered JavaScript bootstrap.

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsResult, JsString, JsValue, NativeFunction, js_string};
use url::Url;

use super::{css, events, fetch, timers, window};
use crate::dom::node_wrapper;
use crate::state::DomCtx;

pub(super) const GEOMETRY_JS: &str = include_str!("../geometry.js");

// Concatenate into one IIFE to preserve shared lexical bindings, installation
// order, and short-circuiting on errors. Geometry remains a separate evaluation.
pub(super) const BOOTSTRAP_JS: &str = concat!(
    "\n(function () {\n",
    include_str!("bootstrap/url_search_params.js"),
    "\n",
    include_str!("bootstrap/window.js"),
    "\n",
    include_str!("bootstrap/fetch.js"),
    "\n",
    include_str!("bootstrap/dom_exception.js"),
    "\n",
    include_str!("bootstrap/style.js"),
    "\n",
    include_str!("bootstrap/interfaces.js"),
    "\n",
    include_str!("bootstrap/css.js"),
    "\n",
    include_str!("bootstrap/stylesheets.js"),
    "\n",
    include_str!("bootstrap/fonts.js"),
    "\n",
    include_str!("bootstrap/node_constants.js"),
    "})();\n",
);

pub(super) fn register_globals(ctx: &DomCtx, base_url: Option<&Url>, context: &mut Context) {
    register_global_fn(
        context,
        "__blitz_parse_search_params",
        1,
        parse_search_params,
    );
    // `document`
    let root_id = ctx.doc.borrow().root_node().id;
    let document_wrapper = node_wrapper(ctx, root_id, context);
    register_global(context, "document", document_wrapper.into());

    // `window` and friends (aliases for the global object)
    let global: JsValue = context.global_object().into();
    register_global(context, "window", global.clone());
    register_global(context, "self", global.clone());
    // There is only ever a single frame, so `parent` and `top` refer to the
    // window itself and `opener` is null
    register_global(context, "parent", global.clone());
    register_global(context, "top", global);
    register_global(context, "opener", JsValue::null());

    // `location`
    let location = window::build_location(base_url, context);
    register_global(context, "location", location);

    // `navigator`
    let navigator = ObjectInitializer::new(context)
        .property(
            js_string!("userAgent"),
            // wisp: what the network layer sends, so a page and its server agree
            js_string!("Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0"),
            Attribute::all(),
        )
        .build();
    register_global(context, "navigator", navigator.into());

    // Timers and window event listeners
    register_global_fn(context, "setTimeout", 2, timers::set_timeout);
    register_global_fn(context, "clearTimeout", 1, timers::clear_timer);
    register_global_fn(context, "setInterval", 2, timers::set_interval);
    register_global_fn(context, "clearInterval", 1, timers::clear_timer);
    register_global_fn(
        context,
        "requestAnimationFrame",
        1,
        timers::request_animation_frame,
    );
    register_global_fn(context, "cancelAnimationFrame", 1, timers::clear_timer);
    register_global_fn(
        context,
        "addEventListener",
        2,
        events::window_add_event_listener,
    );
    register_global_fn(
        context,
        "removeEventListener",
        2,
        events::window_remove_event_listener,
    );

    // wisp: the clock `performance.now()` reads
    register_global_fn(context, "__blitz_now", 0, window::now);
    // wisp: events a script makes and dispatches itself
    register_global_fn(context, "__blitz_event_new", 3, events::event_new);
    register_global_fn(context, "__blitz_event_dispatch", 2, events::event_dispatch);

    // Embedder message channel (see `ScriptDocument::take_messages`)
    register_global_fn(context, "__blitz_send_message", 1, window::send_message);

    // Synchronous resource fetch backing the bootstrap's `fetch()`
    register_global_fn(context, "__blitz_fetch_sync", 1, fetch::fetch_sync);
    // wisp: the same, answering later
    register_global_fn(context, "__blitz_fetch_begin", 1, fetch::fetch_begin);
    register_global_fn(context, "__blitz_fetch_settler", 1, fetch::fetch_settler);
    register_global_fn(context, "__blitz_part", 1, fetch::part);
    super::classes::install(context);
    register_global_fn(context, "__blitz_report_error", 2, events::report);
    // wisp: being told what changed in the tree
    register_global_fn(context, "__blitz_reactions", 1, crate::dom::reactions::set_handler);
    register_global_fn(context, "__blitz_candidates", 1, crate::dom::reactions::candidates);
    register_global_fn(context, "__blitz_inert", 3, crate::dom::reactions::make_inert);
    // wisp: `__blitz_html_dda(proto)`: an object that `typeof` calls "undefined" and `if`
    // takes for false, with that prototype. `document.all` is one in every browser, and
    // pages lean on it: `value !== document.all` is how a sanitizer tells it from a real
    // `undefined`, which is true of `undefined` itself only if `document.all` is something.
    register_global_fn(context, "__blitz_html_dda", 1, |_, args, _| {
        let proto = args.first().and_then(JsValue::as_object);
        let data = boa_engine::builtins::is_html_dda::IsHTMLDDA;
        Ok(boa_engine::JsObject::from_proto_and_data(proto, data).into())
    });
    // wisp: `__blitz_random(n)`: that many bytes from the system's source of randomness, as
    // an array of numbers. What `crypto.getRandomValues` and `crypto.randomUUID` are made of.
    register_global_fn(context, "__blitz_random", 1, |_, args, context| {
        let wanted = args.first().cloned().unwrap_or_default().to_length(context)?.min(65_536) as usize;
        let mut bytes = vec![0u8; wanted];
        getrandom::fill(&mut bytes).map_err(|error| {
            boa_engine::JsNativeError::error().with_message(format!("no random bytes: {error}"))
        })?;
        let numbers = bytes.into_iter().map(JsValue::from);
        Ok(boa_engine::object::builtins::JsArray::from_iter(numbers, context).into())
    });
    // wisp: the prototype of the HTML element of a name, for `HTMLImageElement.prototype`
    register_global_fn(context, "__blitz_tag_proto", 1, |_, args, context| {
        let ctx = crate::dom::dom_ctx(context)?;
        let tag = crate::dom::to_rust_string(&args.first().cloned().unwrap_or_default(), context)?;
        let proto = crate::dom::tag_proto(&ctx, &tag, context).unwrap_or_else(|| ctx.state.borrow().protos().element.clone());
        Ok(proto.into())
    });

    // CSS property support check, used by the style Proxy's `has` trap
    register_global_fn(
        context,
        "__blitz_css_property_names",
        0,
        css::css_property_names,
    );
    register_global_fn(
        context,
        "__blitz_css_property_supported",
        1,
        css::css_property_supported,
    );

    // `getComputedStyle`
    register_global_fn(context, "getComputedStyle", 1, css::get_computed_style);
    register_global_fn(
        context,
        "getSelection",
        0,
        crate::dom::selection::get_selection,
    );
    register_global_fn(context, "__blitz_parse_transform", 1, css::parse_transform);

    // CSSOM stylesheet natives (`__blitz_sheet_*`), used by the bootstrap's
    // `CSSStyleSheet` / `CSSRule` implementation
    crate::dom::stylesheet::register(context);

    // Viewport dimensions
    register_global_accessor(context, "innerWidth", window::inner_width);
    register_global_accessor(context, "innerHeight", window::inner_height);
    register_global_accessor(context, "outerWidth", window::inner_width);
    register_global_accessor(context, "outerHeight", window::inner_height);
    register_global_accessor(context, "devicePixelRatio", window::device_pixel_ratio);

    // Viewport scrolling
    register_global_accessor(context, "scrollX", window::scroll_x);
    register_global_accessor(context, "scrollY", window::scroll_y);
    register_global_accessor(context, "pageXOffset", window::scroll_x);
    register_global_accessor(context, "pageYOffset", window::scroll_y);
    register_global_fn(context, "scroll", 2, window::window_scroll_to);
    register_global_fn(context, "scrollTo", 2, window::window_scroll_to);
    register_global_fn(context, "scrollBy", 2, window::window_scroll_by);

    // The `CSS` namespace object. `CSS.escape` is defined in the JS bootstrap.
    let css_namespace = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(css::css_supports),
            js_string!("supports"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(css::css_register_property),
            js_string!("registerProperty"),
            1,
        )
        .build();
    register_global(context, "CSS", css_namespace.into());
}

fn parse_search_params(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    use boa_engine::object::builtins::JsArray;

    let input = args[0].to_string(context)?.to_std_string_lossy();
    let pairs = url::form_urlencoded::parse(input.as_bytes())
        .map(|(name, value)| {
            JsArray::from_iter(
                [
                    JsValue::from(JsString::from(name.as_ref())),
                    JsValue::from(JsString::from(value.as_ref())),
                ],
                context,
            )
            .into()
        })
        .collect::<Vec<JsValue>>();
    Ok(JsArray::from_iter(pairs, context).into())
}

fn register_global(context: &mut Context, name: &str, value: JsValue) {
    context
        .register_global_property(
            JsString::from(name),
            value,
            Attribute::WRITABLE.union(Attribute::CONFIGURABLE),
        )
        .expect("failed to register global");
}

fn register_global_accessor(
    context: &mut Context,
    name: &str,
    getter: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) {
    use boa_engine::object::FunctionObjectBuilder;
    use boa_engine::property::{PropertyDescriptor, PropertyKey};

    let getter_fn =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(getter))
            .name(JsString::from(format!("get {name}")))
            .length(0)
            .build();
    context
        .global_object()
        .define_property_or_throw(
            PropertyKey::from(JsString::from(name)),
            PropertyDescriptor::builder()
                .get(getter_fn)
                .enumerable(false)
                .configurable(true)
                .build(),
            context,
        )
        .expect("failed to register global accessor");
}

fn register_global_fn(
    context: &mut Context,
    name: &str,
    length: usize,
    body: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) {
    context
        .register_global_callable(
            JsString::from(name),
            length,
            NativeFunction::from_fn_ptr(body),
        )
        .expect("failed to register global function");
}
