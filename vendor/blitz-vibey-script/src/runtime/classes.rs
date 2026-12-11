//! wisp: `Function.prototype.toString` says a class is a class.
//!
//! The engine keeps the source text of a function and gives it back from `toString`, but not
//! that of a class: for one it answers `function Name() { [native code] }`. Pages ask
//! `/\bclass\b/.test(class {}.toString())` to learn whether classes are real (YouTube does,
//! and otherwise calls its element classes as plain functions, which throws). So for a class
//! a script defined the answer becomes `class Name { [native code] }`. A built-in keeps
//! reading as a native function: libraries test for exactly that text before trusting one.

use boa_engine::builtins::function::OrdinaryFunction;
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::{Context, JsString, JsValue, NativeFunction, js_string};

const NATIVE: &str = "() { [native code] }";

pub(super) fn install(context: &mut Context) {
    let prototype = context.intrinsics().constructors().function().prototype();
    let Ok(original) = prototype.get(js_string!("toString"), context) else { return };
    let Some(original) = original.as_object() else { return };
    let to_string = NativeFunction::from_copy_closure_with_captures(
        |this, args, original, context| {
            let text = original.call(this, args, context)?;
            // A class is the one kind of function a script writes whose `prototype` cannot
            // be assigned.
            let class = this.as_object().is_some_and(|object| {
                object.is::<OrdinaryFunction>()
                    && object
                        .borrow()
                        .properties()
                        .get(&PropertyKey::from(js_string!("prototype")))
                        .is_some_and(|prototype| prototype.writable() == Some(false))
            });
            if class
                && let Some(text) = text.as_string()
                && let Some(named) = text.to_std_string_lossy().strip_suffix(NATIVE)
                && let Some(name) = named.strip_prefix("function ")
            {
                return Ok(JsValue::from(JsString::from(format!("class {name} {{ [native code] }}"))));
            }
            Ok(text)
        },
        original,
    );
    let function = FunctionObjectBuilder::new(context.realm(), to_string)
        .name(js_string!("toString"))
        .length(0)
        .build();
    let descriptor = PropertyDescriptor::builder().value(function).writable(true).enumerable(false).configurable(true);
    let _ = prototype.define_property_or_throw(js_string!("toString"), descriptor, context);
}
