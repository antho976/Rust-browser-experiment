//! Event dispatch, window listeners, and uncaught exception reporting.

use blitz_dom::NodeId;
use blitz_traits::events::{DomEvent, EventState};
use boa_engine::object::JsObject;
use boa_engine::{Context, JsError, JsResult, JsString, JsValue, js_string};

use super::ScriptRuntime;
use crate::dom::event::{EventRef, create_event, create_event_for_dom_event};
use crate::dom::{dom_ctx, js_str, node_wrapper};
use crate::state::{DomCtx, Listener};

/// Report an unhandled JavaScript error: record it in the runtime state for the
/// embedder to collect via
/// [`ScriptDocument::take_js_errors`](crate::ScriptDocument::take_js_errors),
/// then fire an `error` event at the window (the HTML "report an exception"
/// steps) so that `window.onerror` / `addEventListener("error")` handlers
/// observe it.
pub(super) fn report_js_error(ctx: &DomCtx, context: &mut Context, what: &str, error: &JsError) {
    #[cfg(feature = "tracing")]
    tracing::error!("Uncaught JS error in {what}: {error}");
    let text = error_text(context, what, error);
    let already_dispatching = {
        let mut state = ctx.state.borrow_mut();
        state.record_error(text);
        std::mem::replace(&mut state.dispatching_error_event, true)
    };
    if already_dispatching {
        return;
    }
    dispatch_error_event(ctx, context, error);
    ctx.state.borrow_mut().dispatching_error_event = false;
}

/// wisp: what is recorded of an error nobody caught.
pub(super) fn error_text(context: &mut Context, what: &str, error: &JsError) -> String {
    // wisp: with the stack, when the embedder asked for it: an error thrown by a native
    // function is reported with no place at all otherwise.
    let stack = if crate::ERROR_STACKS.load(std::sync::atomic::Ordering::Relaxed) {
        error
            .clone()
            .into_opaque(context)
            .ok()
            .and_then(|value| value.as_object())
            .and_then(|object| object.get(js_string!("stack"), context).ok())
            .filter(|stack| stack.is_string())
            .and_then(|stack| stack.to_string(context).ok())
            .map(|stack| format!("\n{}", stack.to_std_string_lossy()))
            .unwrap_or_default()
    } else {
        String::new()
    };
    format!("Uncaught JS error in {what}: {error}{stack}")
}

/// wisp: `__blitz_report_error(error, what)`: report an exception a callback threw, now, as
/// an uncaught one. For setup code that calls a page's callbacks one after another and must
/// go on to the next (a custom element's reactions).
pub(super) fn report(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = crate::dom::dom_ctx(context)?;
    let error = JsError::from_opaque(args.first().cloned().unwrap_or_default());
    let what = match args.get(1) {
        Some(what) if what.is_string() => what.to_string(context)?.to_std_string_lossy(),
        _ => "a callback".to_string(),
    };
    report_js_error(&ctx, context, &what, &error);
    Ok(JsValue::undefined())
}

/// Fire an `ErrorEvent`-shaped `error` event at the window for an uncaught
/// exception. Exceptions thrown by the handlers themselves are recorded (via
/// [`report_js_error`]) but do not fire further `error` events.
fn dispatch_error_event(ctx: &DomCtx, context: &mut Context, error: &JsError) {
    let listeners: Vec<Listener> = {
        let mut state = ctx.state.borrow_mut();
        match state.window_listeners.get_mut("error") {
            Some(listeners) => {
                let cloned = listeners.clone();
                listeners.retain(|l| !l.once);
                cloned
            }
            None => Vec::new(),
        }
    };
    let onerror = context
        .global_object()
        .get(js_string!("onerror"), context)
        .ok()
        .and_then(|handler| handler.as_object().filter(|h| h.is_callable()));
    if listeners.is_empty() && onerror.is_none() {
        return;
    }

    let global: JsValue = context.global_object().into();
    let event_obj = create_event(ctx, "error", false, true, &global, context);
    crate::dom::define_value(&event_obj, "currentTarget", global.clone(), context);
    let error_value = error
        .clone()
        .into_opaque(context)
        .unwrap_or_else(|_| js_str(&error.to_string()));
    let message = error_value
        .as_object()
        .and_then(|obj| obj.get(js_string!("message"), context).ok())
        .filter(|message| message.is_string())
        .unwrap_or_else(|| js_str(&error.to_string()));
    crate::dom::define_value(&event_obj, "message", message.clone(), context);
    crate::dom::define_value(&event_obj, "filename", js_str(""), context);
    crate::dom::define_value(&event_obj, "lineno", JsValue::from(0), context);
    crate::dom::define_value(&event_obj, "colno", JsValue::from(0), context);
    crate::dom::define_value(&event_obj, "error", error_value.clone(), context);

    for listener in listeners {
        if let Err(error) = listener
            .callback
            .call(&global, &[event_obj.clone().into()], context)
        {
            report_js_error(ctx, context, "error event listener", &error);
        }
    }
    // `window.onerror(message, source, lineno, colno, error)`
    if let Some(handler) = onerror {
        let args = [
            message,
            js_str(""),
            JsValue::from(0),
            JsValue::from(0),
            error_value,
        ];
        if let Err(error) = handler.call(&global, &args, context) {
            report_js_error(ctx, context, "error event listener", &error);
        }
    }
}

/// wisp: the text of `node`'s `on<event>` attribute, if it has one.
fn handler_attribute(doc: &blitz_dom::BaseDocument, node: NodeId, on_name: &str) -> Option<String> {
    let element = doc.get_node(node)?.element_data()?;
    let found = element.attrs().iter().find(|attribute| &*attribute.name.local == on_name)?;
    Some(found.value.clone())
}

/// wisp: the function `node`'s `on<event>` attribute stands for, made once for each text the
/// attribute has had. Its code sees the element's and the document's properties as names,
/// as HTML has it: `<input onchange="send(value)">`.
fn attribute_handler(ctx: &DomCtx, node: NodeId, on_name: &str, context: &mut Context) -> Option<JsObject> {
    let code = handler_attribute(&ctx.doc.borrow(), node, on_name)?;
    let key = (node, on_name.to_string());
    if let Some((made_from, handler)) = ctx.state.borrow().attribute_handlers.get(&key) {
        if *made_from == code {
            return handler.clone();
        }
    }
    let maker = format!("(function () {{ with (document) {{ with (this) {{ return function (event) {{\n{code}\n}}; }} }} }})");
    let element: JsValue = node_wrapper(ctx, node, context).into();
    let handler = context
        .eval(boa_engine::Source::from_bytes(maker.as_bytes()))
        .and_then(|maker| match maker.as_object() {
            Some(maker) => maker.call(&element, &[], context),
            None => Ok(JsValue::undefined()),
        });
    let handler = match handler {
        Ok(handler) => handler.as_object(),
        Err(error) => {
            report_js_error(ctx, context, &format!("the {on_name} attribute"), &error);
            None
        }
    };
    ctx.state.borrow_mut().attribute_handlers.insert(key, (code, handler.clone()));
    handler
}

impl ScriptRuntime {
    /// Install the `<body onload="...">` attribute (if any) as the window's
    /// `load` event handler, per the HTML spec (event handler attributes on
    /// `<body>` apply to the window). Handlers assigned to `window.onload` by
    /// scripts take precedence.
    pub fn install_body_onload_attribute(&mut self) {
        let code: Option<String> = {
            let doc = self.ctx.doc.borrow();
            let mut stack = vec![doc.root_node().id];
            let mut code = None;
            while let Some(node_id) = stack.pop() {
                let Some(node) = doc.get_node(node_id) else {
                    continue;
                };
                if let Some(element) = node.element_data() {
                    if element.name.local == blitz_dom::local_name!("body") {
                        code = element
                            .attr(blitz_dom::local_name!("onload"))
                            .map(str::to_string);
                        break;
                    }
                }
                stack.extend(node.children.iter().rev().copied());
            }
            code
        };
        let Some(code) = code else { return };

        // Don't override a handler assigned via `window.onload = ...`
        let already_set = self
            .context
            .global_object()
            .get(js_string!("onload"), &mut self.context)
            .ok()
            .and_then(|value| value.as_object())
            .is_some_and(|obj| obj.is_callable());
        if already_set {
            return;
        }

        let script = format!("window.onload = function (event) {{\n{code}\n}};");
        self.eval_internal(&script, "<body onload attribute>");
    }

    /// Dispatch a Blitz DOM event to JavaScript event listeners registered on
    /// the nodes in `chain` (which is ordered target-first).
    ///
    /// Returns `true` if any listener was invoked.
    pub fn dispatch_dom_event(
        &mut self,
        chain: &[NodeId],
        event: &DomEvent,
        event_state: &mut EventState,
    ) -> bool {
        let name = event.name().to_string();
        let any_called = Self::dispatch_event_inner(
            &self.ctx,
            &mut self.context,
            chain,
            &name,
            event.bubbles,
            |ctx, target, context| create_event_for_dom_event(ctx, event, target, context),
            event_state,
        );

        if any_called {
            self.run_jobs("event microtasks");
        }

        any_called
    }

    /// Dispatch an event named `name` along `chain`, using `make_event` to lazily
    /// construct the JS event object. Returns `true` if any listener was invoked.
    // wisp: takes the context instead of `&mut self`, so that `dispatchEvent` (a native
    // function, which is handed only the context) can use it too.
    fn dispatch_event_inner(
        ctx: &DomCtx,
        context: &mut Context,
        chain: &[NodeId],
        name: &str,
        bubbles: bool,
        make_event: impl FnOnce(&DomCtx, &JsValue, &mut Context) -> JsObject,
        event_state: &mut EventState,
    ) -> bool {
        let ctx = ctx.clone();
        let on_text = format!("on{name}");
        let on_name = JsString::from(on_text.as_str());

        // wisp: the window is at the top of the path of an event whose target is in the
        // page, except for `load`.
        let through_window =
            name != "load" && chain.last().is_some_and(|last| *last == ctx.doc.borrow().root_node().id);

        // Fast path: bail if no listener of this type could possibly be registered
        let may_have_listeners = {
            let state = ctx.state.borrow();
            let registry_hit = chain.iter().any(|node_id| {
                state
                    .node_listeners
                    .get(node_id)
                    .and_then(|map| map.get(name))
                    .is_some_and(|listeners| !listeners.is_empty())
            }) || state
                .window_listeners
                .get(name)
                .is_some_and(|listeners| !listeners.is_empty());
            // `on<event>` handlers can only exist on nodes that script has touched
            // (i.e. nodes with a cached wrapper)
            let wrapper_hit = chain
                .iter()
                .any(|node_id| state.node_wrappers.contains_key(node_id));
            // wisp: or on one whose markup has the handler (`<a onclick="...">`)
            registry_hit || wrapper_hit || {
                let doc = ctx.doc.borrow();
                chain.iter().any(|node_id| handler_attribute(&doc, *node_id, &on_text).is_some())
            }
        };
        if !may_have_listeners {
            return false;
        }

        let target: JsValue = node_wrapper(&ctx, chain[0], context).into();
        let event_obj = make_event(&ctx, &target, context);

        // `window.event`: the event being dispatched is readable from the global
        // object for the duration of the dispatch, for listeners written against
        // the old IE-style API (`window.event.keyCode`) rather than the argument.
        let window = context.global_object();
        let previous_event = window
            .get(JsString::from("event"), context)
            .unwrap_or(JsValue::undefined());
        crate::dom::define_value(&window, "event", event_obj.clone().into(), context);
        let event_ref = |event_obj: &JsObject, f: &dyn Fn(&EventRef) -> bool| -> bool {
            event_obj
                .downcast_ref::<EventRef>()
                .map(|event| f(&event))
                .unwrap_or(false)
        };
        // wisp: what `event.composedPath()` answers while the event is on its way
        if let Some(event) = event_obj.downcast_ref::<EventRef>() {
            *event.path.borrow_mut() = chain.to_vec();
            event.through_window.set(through_window);
        }

        // wisp: the three phases of a dispatch. Upstream walked from the target up once and
        // ran every listener it met on the way, so one that asked to hear an event on its
        // way down (`capture`) heard it on the way up, after the target, and never heard an
        // event that does not bubble (`focus`, `load`): which is what such listeners are
        // mostly for. Down from the window to the target's parent for those; the target,
        // where they run first; then up again for the rest, if the event bubbles.
        const CAPTURING: i32 = 1;
        const AT_TARGET: i32 = 2;
        const BUBBLING: i32 = 3;
        let mut stops: Vec<(Option<NodeId>, i32)> = Vec::with_capacity(chain.len() * 2 + 1);
        if through_window {
            stops.push((None, CAPTURING));
        }
        stops.extend(chain[1..].iter().rev().map(|node| (Some(*node), CAPTURING)));
        stops.push((Some(chain[0]), AT_TARGET));
        if bubbles {
            stops.extend(chain[1..].iter().map(|node| (Some(*node), BUBBLING)));
            if through_window {
                stops.push((None, BUBBLING));
            }
        }

        let listeners_at = |state: &crate::state::RuntimeState, stop: Option<NodeId>| -> Vec<Listener> {
            match stop {
                Some(node) => state.node_listeners.get(&node).and_then(|map| map.get(name)).cloned(),
                None => state.window_listeners.get(name).cloned(),
            }
            .unwrap_or_default()
        };
        let mut any_called = false;
        let mut phase_shown = 0;

        'stops: for (stop, phase) in stops {
            // What hears the event here: the listeners of this phase in the order they were
            // added (at the target, those that asked for the way down first), and a handler
            // set as a property or written in the markup, which is of the way up.
            let mut registered = listeners_at(&ctx.state.borrow(), stop);
            match phase {
                CAPTURING => registered.retain(|listener| listener.capture),
                BUBBLING => registered.retain(|listener| !listener.capture),
                _ => registered.sort_by_key(|listener| !listener.capture),
            }
            let mut by_property = None;
            let mut by_attribute = None;
            if phase != CAPTURING {
                match stop {
                    Some(node_id) => {
                        let wrapper = ctx.state.borrow().node_wrappers.get(&node_id).cloned();
                        by_property = wrapper
                            .and_then(|wrapper| wrapper.get(on_name.clone(), context).ok())
                            .and_then(|handler| handler.as_object())
                            .filter(|handler| handler.is_callable());
                        // The handler written in the markup, when script has set none in
                        // its place.
                        if by_property.is_none() {
                            by_attribute = attribute_handler(&ctx, node_id, &on_text, context);
                        }
                    }
                    // `window.onerror` is called another way, with other arguments.
                    None if name != "error" => {
                        by_property = context
                            .global_object()
                            .get(on_name.clone(), context)
                            .ok()
                            .and_then(|handler| handler.as_object())
                            .filter(|handler| handler.is_callable());
                    }
                    None => {}
                }
            }
            if registered.is_empty() && by_property.is_none() && by_attribute.is_none() {
                continue;
            }

            let current_target: JsValue = match stop {
                Some(node_id) => node_wrapper(&ctx, node_id, context).into(),
                None => context.global_object().into(),
            };
            crate::dom::define_value(&event_obj, "currentTarget", current_target.clone(), context);
            if phase_shown != phase {
                crate::dom::define_value(&event_obj, "eventPhase", JsValue::from(phase), context);
                phase_shown = phase;
            }

            // The handler of the markup was there before any listener a script added.
            let handlers = by_attribute.iter().map(|handler| (handler.clone(), None));
            let listeners = registered.into_iter().map(|listener| (listener.callback.clone(), Some(listener)));
            let properties = by_property.iter().map(|handler| (handler.clone(), None));
            let calls: Vec<(JsObject, Option<Listener>)> = handlers.chain(listeners).chain(properties).collect();
            for (callback, listener) in calls {
                if let Some(listener) = &listener {
                    // A listener taken away while the event was on its way does not hear
                    // it; one that asked to hear a single event is taken away as it does.
                    let mut state = ctx.state.borrow_mut();
                    let list = match stop {
                        Some(node) => state.node_listeners.get_mut(&node).and_then(|map| map.get_mut(name)),
                        None => state.window_listeners.get_mut(name),
                    };
                    let Some(list) = list else { continue };
                    let Some(at) = list.iter().position(|other| {
                        other.capture == listener.capture && JsObject::equals(&other.callback, &callback)
                    }) else {
                        continue;
                    };
                    if listener.once {
                        list.remove(at);
                    }
                }
                any_called = true;
                // A listener is a function, or an object with a `handleEvent` to call.
                let answer = if callback.is_callable() {
                    callback.call(&current_target, &[event_obj.clone().into()], context)
                } else {
                    match callback.get(js_string!("handleEvent"), context) {
                        Ok(handle) => match handle.as_callable() {
                            Some(handle) => handle.call(&callback.clone().into(), &[event_obj.clone().into()], context),
                            None => Ok(JsValue::undefined()),
                        },
                        Err(error) => Err(error),
                    }
                };
                match answer {
                    Err(error) => report_js_error(&ctx, context, "event listener", &error),
                    // wisp: `onclick="return false"` is how markup cancels an event
                    Ok(answer) => {
                        let cancels = answer.as_boolean() == Some(false)
                            && by_attribute.as_ref().is_some_and(|handler| JsObject::equals(handler, &callback));
                        if cancels {
                            let cancel = event_obj.get(JsString::from("preventDefault"), context);
                            if let Some(cancel) = cancel.ok().and_then(|cancel| cancel.as_object()) {
                                let _ = cancel.call(&event_obj.clone().into(), &[], context);
                            }
                        }
                    }
                }
                if event_ref(&event_obj, &|event| event.stopped_immediate.get()) {
                    break 'stops;
                }
            }

            if event_ref(&event_obj, &|event| event.stopped.get()) {
                break;
            }
        }

        crate::dom::define_value(&event_obj, "currentTarget", JsValue::null(), context);
        crate::dom::define_value(&event_obj, "eventPhase", JsValue::from(0), context);
        if let Some(event) = event_obj.downcast_ref::<EventRef>() {
            event.path.borrow_mut().clear();
        }
        let window = context.global_object();
        crate::dom::define_value(&window, "event", previous_event, context);

        // Feed `preventDefault` / `stopPropagation` back into Blitz
        if event_ref(&event_obj, &|event| event.prevented.get()) {
            event_state.prevent_default();
        }
        if event_ref(&event_obj, &|event| event.stopped.get()) {
            event_state.stop_propagation();
        }
        if any_called {
            event_state.request_redraw();
        }

        any_called
    }

    /// Dispatch a simple event (e.g. `DOMContentLoaded`) targeting the document node
    pub fn dispatch_document_event(&mut self, name: &str) -> bool {
        let root_id = self.ctx.doc.borrow().root_node().id;
        let mut event_state = EventState::default();
        let ran = Self::dispatch_event_inner(
            &self.ctx,
            &mut self.context,
            &[root_id],
            name,
            true,
            |ctx, target, context| create_event(ctx, name, true, false, target, context),
            &mut event_state,
        );
        if ran {
            self.run_jobs("event microtasks");
        }
        ran
    }

    /// wisp: dispatch a simple event that does not bubble (`load`, `error`) at one node
    pub fn dispatch_node_event(&mut self, node_id: NodeId, name: &str) -> bool {
        let mut event_state = EventState::default();
        let ran = Self::dispatch_event_inner(
            &self.ctx,
            &mut self.context,
            &[node_id],
            name,
            false,
            |ctx, target, context| create_event(ctx, name, false, false, target, context),
            &mut event_state,
        );
        if ran {
            self.run_jobs("event microtasks");
        }
        ran
    }

    /// Dispatch a simple event (e.g. `load`) targeting the window
    pub fn dispatch_window_event(&mut self, name: &str) -> bool {
        let ctx = self.ctx.clone();
        let context = &mut self.context;

        let listeners: Vec<Listener> = {
            let mut state = ctx.state.borrow_mut();
            match state.window_listeners.get_mut(name) {
                Some(listeners) => {
                    let cloned = listeners.clone();
                    listeners.retain(|l| !l.once);
                    cloned
                }
                None => Vec::new(),
            }
        };

        let global: JsValue = context.global_object().into();
        let event_obj = create_event(&ctx, name, false, false, &global, context);
        crate::dom::define_value(&event_obj, "currentTarget", global.clone(), context);

        let mut any_called = false;
        for listener in listeners {
            any_called = true;
            if let Err(error) =
                listener
                    .callback
                    .call(&global, &[event_obj.clone().into()], context)
            {
                report_js_error(&ctx, context, "event listener", &error);
            }
        }

        // `window.onload = ...` style handler
        let on_name = JsString::from(format!("on{name}"));
        if let Ok(handler) = context.global_object().get(on_name, context) {
            if let Some(handler) = handler.as_object() {
                if handler.is_callable() {
                    any_called = true;
                    if let Err(error) = handler.call(&global, &[event_obj.into()], context) {
                        report_js_error(&ctx, context, "event listener", &error);
                    }
                }
            }
        }

        if any_called {
            self.run_jobs("event microtasks");
        }
        any_called
    }
}

pub(super) fn window_add_event_listener(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let event_type =
        crate::dom::to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    // wisp: with `capture` and `once`, as for a node (upstream kept neither for the window)
    let Some(listener) = crate::dom::node::listener_of(args, context)? else {
        return Ok(JsValue::undefined());
    };

    let mut state = ctx.state.borrow_mut();
    let listeners = state.window_listeners.entry(event_type).or_default();
    if !listeners
        .iter()
        .any(|l| JsObject::equals(&l.callback, &listener.callback) && l.capture == listener.capture)
    {
        listeners.push(listener);
    }
    Ok(JsValue::undefined())
}

pub(super) fn window_remove_event_listener(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let event_type =
        crate::dom::to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let Some(callback) = args.get(1).and_then(|value| value.as_object()) else {
        return Ok(JsValue::undefined());
    };
    let capture = crate::dom::node::capture_of(args.get(2), context)?;

    let mut state = ctx.state.borrow_mut();
    if let Some(listeners) = state.window_listeners.get_mut(&event_type) {
        listeners.retain(|l| !(JsObject::equals(&l.callback, &callback) && l.capture == capture));
    }
    Ok(JsValue::undefined())
}

/// wisp: `__blitz_event_new(type, bubbles, cancelable)`: an event object a script made. The
/// bootstrap's `Event` constructor (and its subclasses) are built on it.
pub(super) fn event_new(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let event_type =
        crate::dom::to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let flag = |index: usize| args.get(index).is_some_and(|value| value.to_boolean());
    let event = create_event(&ctx, &event_type, flag(1), flag(2), &JsValue::null(), context);
    crate::dom::define_value(&event, "isTrusted", JsValue::from(false), context);
    Ok(event.into())
}

/// wisp: `__blitz_event_dispatch(target, event)`: `target.dispatchEvent(event)` for a node or
/// the window. Listeners run before it returns. Returns false if one of them called
/// `preventDefault()`. No default action follows: the event did not come from the user.
pub(super) fn event_dispatch(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let event = args
        .get(1)
        .and_then(|value| value.as_object())
        .filter(|object| object.downcast_ref::<EventRef>().is_some())
        .ok_or_else(|| {
            boa_engine::JsNativeError::typ().with_message("dispatchEvent: not an Event")
        })?;
    let name = event
        .get(js_string!("type"), context)?
        .to_string(context)?
        .to_std_string_lossy();
    let bubbles = event.get(js_string!("bubbles"), context)?.to_boolean();
    let prevented = |event: &JsObject| {
        event
            .downcast_ref::<EventRef>()
            .is_some_and(|event| event.prevented.get())
    };

    let target = args.first().cloned().unwrap_or(JsValue::undefined());
    if let Some(node_id) = crate::dom::node_id_of_value(&target) {
        // The target, then each ancestor up to the document
        let chain: Vec<NodeId> = {
            let doc = ctx.doc.borrow();
            let mut chain = vec![node_id];
            let mut at = doc.get_node(node_id).and_then(|node| node.parent);
            while let Some(parent) = at {
                chain.push(parent);
                at = doc.get_node(parent).and_then(|node| node.parent);
            }
            chain
        };
        let mut event_state = EventState::default();
        let made = event.clone();
        ScriptRuntime::dispatch_event_inner(
            &ctx,
            context,
            &chain,
            &name,
            bubbles,
            move |_, target, context| {
                crate::dom::define_value(&made, "target", target.clone(), context);
                crate::dom::define_value(&made, "srcElement", target.clone(), context);
                made
            },
            &mut event_state,
        );
        return Ok(JsValue::from(!prevented(&event)));
    }

    // The window: its listeners, then an `on<type>` handler
    let global: JsValue = context.global_object().into();
    crate::dom::define_value(&event, "target", global.clone(), context);
    crate::dom::define_value(&event, "srcElement", global.clone(), context);
    crate::dom::define_value(&event, "currentTarget", global.clone(), context);
    let mut callbacks: Vec<JsObject> = {
        let mut state = ctx.state.borrow_mut();
        match state.window_listeners.get_mut(&name) {
            Some(listeners) => {
                let callbacks = listeners.iter().map(|l| l.callback.clone()).collect();
                listeners.retain(|l| !l.once);
                callbacks
            }
            None => Vec::new(),
        }
    };
    let on_name = JsString::from(format!("on{name}"));
    if let Some(handler) = context
        .global_object()
        .get(on_name, context)?
        .as_object()
        .filter(|handler| handler.is_callable())
    {
        callbacks.push(handler);
    }
    for callback in callbacks {
        if let Err(error) = callback.call(&global, &[event.clone().into()], context) {
            report_js_error(&ctx, context, "event listener", &error);
        }
        let stopped = event
            .downcast_ref::<EventRef>()
            .is_some_and(|event| event.stopped_immediate.get());
        if stopped {
            break;
        }
    }
    crate::dom::define_value(&event, "currentTarget", JsValue::null(), context);
    Ok(JsValue::from(!prevented(&event)))
}
