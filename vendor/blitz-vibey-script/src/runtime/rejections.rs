//! wisp: a promise that is rejected with nobody to hear of it.
//!
//! Upstream said nothing: an `async` function that threw simply stopped, with no event and no
//! word in the log, and a page that went quiet half way through a step (GitHub's move from
//! one page to the next) gave no sign of why. The engine tells its host of each such promise
//! and of each that gets a handler after all. Those still unheard when the jobs of the moment
//! are done are told to the window as `unhandledrejection`, and, unless a listener there
//! takes the event for its own, recorded with the errors of the page.

use boa_engine::builtins::promise::{OperationType, PromiseState};
use boa_engine::context::HostHooks;
use boa_engine::object::builtins::JsPromise;
use boa_engine::{Context, JsError, JsObject, JsValue, js_string};

use super::ScriptRuntime;
use crate::dom::event::{EventRef, create_event};

pub(super) struct Hooks;

impl HostHooks for Hooks {
    fn promise_rejection_tracker(
        &self,
        promise: &JsObject<boa_engine::builtins::promise::Promise>,
        operation: OperationType,
        context: &mut Context,
    ) {
        let Ok(ctx) = crate::dom::dom_ctx(context) else { return };
        let promise = promise.clone().upcast();
        let mut state = ctx.state.borrow_mut();
        match operation {
            OperationType::Reject => state.rejected.push(promise),
            OperationType::Handle => state.rejected.retain(|other| !JsObject::equals(other, &promise)),
        }
    }
}

impl ScriptRuntime {
    /// Tell the window of the promises that were rejected and are still unheard.
    pub(super) fn report_rejections(&mut self) {
        // Telling may reject more; a page that rejects one for each it is told of is
        // stopped after a few rounds.
        for _ in 0..4 {
            let rejected = std::mem::take(&mut self.ctx.state.borrow_mut().rejected);
            if rejected.is_empty() {
                return;
            }
            for promise in rejected {
                let Ok(PromiseState::Rejected(reason)) = JsPromise::from_object(promise.clone()).map(|promise| promise.state())
                else {
                    continue;
                };
                if !self.tell_of_rejection(&promise, &reason) {
                    let error = JsError::from_opaque(reason);
                    let text = super::events::error_text(&mut self.context, "a promise nobody handled", &error);
                    self.ctx.state.borrow_mut().record_error(text);
                }
            }
            if let Err(error) = self.context.run_jobs() {
                super::events::report_js_error(&self.ctx, &mut self.context, "unhandledrejection microtasks", &error);
            }
        }
    }

    /// `unhandledrejection` at the window. True if a listener called `preventDefault()`.
    fn tell_of_rejection(&mut self, promise: &JsObject, reason: &JsValue) -> bool {
        let context = &mut self.context;
        let name = "unhandledrejection";
        let global: JsValue = context.global_object().into();
        let mut callbacks: Vec<JsObject> = {
            let state = self.ctx.state.borrow();
            state.window_listeners.get(name).map(|listeners| listeners.iter().map(|l| l.callback.clone()).collect()).unwrap_or_default()
        };
        let handler = context.global_object().get(js_string!("onunhandledrejection"), context);
        callbacks.extend(handler.ok().and_then(|handler| handler.as_object()).filter(|handler| handler.is_callable()));
        if callbacks.is_empty() {
            return false;
        }
        let event = create_event(&self.ctx, name, false, true, &global, context);
        crate::dom::define_value(&event, "currentTarget", global.clone(), context);
        crate::dom::define_value(&event, "promise", promise.clone().into(), context);
        crate::dom::define_value(&event, "reason", reason.clone(), context);
        for callback in callbacks {
            if !callback.is_callable() {
                continue;
            }
            if let Err(error) = callback.call(&global, &[event.clone().into()], context) {
                super::events::report_js_error(&self.ctx, context, "event listener", &error);
            }
        }
        event.downcast_ref::<EventRef>().is_some_and(|event| event.prevented.get())
    }
}
