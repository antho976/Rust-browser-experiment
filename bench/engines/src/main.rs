//! Run one script in one JavaScript engine and say what it cost.
//!
//!     engines <boa|quickjs|v8|v8-jitless> <script.js>
//!
//! Prints one line of JSON: the time to bring the engine up, the time to compile and run the
//! script, the script's value (so the engines can be checked against each other), the
//! process's peak memory and how many threads it ended with. One engine per process: a peak is
//! only a peak if nothing else ran before it.

use std::time::Instant;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(engine), Some(path)) = (args.next(), args.next()) else {
        eprintln!("engines <boa|quickjs|v8|v8-jitless> <script.js>");
        std::process::exit(2);
    };
    let code = std::fs::read_to_string(&path).expect("the script");
    let (start_ms, run_ms, value) = match engine.as_str() {
        "boa" => boa(&code),
        "quickjs" => quickjs(&code),
        "v8" => v8(&code, false),
        "v8-jitless" => v8(&code, true),
        other => panic!("no engine called {other}"),
    };
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|number| number.parse::<u64>().ok())
            .unwrap_or(0)
    };
    println!(
        "{{\"engine\":{engine:?},\"start_ms\":{start_ms:.3},\"run_ms\":{run_ms:.3},\"value\":{value:?},\
         \"peak_rss_kib\":{},\"threads\":{}}}",
        field("VmHWM:"),
        field("Threads:")
    );
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1e3
}

fn boa(code: &str) -> (f64, f64, String) {
    use boa_engine::{Context, Source};
    let t = Instant::now();
    let mut context = Context::default();
    let start = ms(t);
    let t = Instant::now();
    let value = context.eval(Source::from_bytes(code)).expect("the script runs");
    let _ = context.run_jobs();
    let text = value.to_string(&mut context).expect("a value").to_std_string_lossy();
    (start, ms(t), text)
}

fn quickjs(code: &str) -> (f64, f64, String) {
    use rquickjs::{Coerced, Context, Runtime};
    let t = Instant::now();
    let runtime = Runtime::new().expect("a runtime");
    let context = Context::full(&runtime).expect("a context");
    let start = ms(t);
    let t = Instant::now();
    let text = context.with(|ctx| {
        let value: Coerced<String> = ctx.eval(code).expect("the script runs");
        value.0
    });
    (start, ms(t), text)
}

fn v8(code: &str, jitless: bool) -> (f64, f64, String) {
    let t = Instant::now();
    if jitless {
        v8::V8::set_flags_from_string("--jitless");
    }
    let platform = v8::new_default_platform(0, false).make_shared();
    v8::V8::initialize_platform(platform);
    v8::V8::initialize();
    let isolate = &mut v8::Isolate::new(v8::CreateParams::default());
    v8::scope!(let handle_scope, isolate);
    let context = v8::Context::new(handle_scope, Default::default());
    let scope = &v8::ContextScope::new(handle_scope, context);
    let start = ms(t);
    let t = Instant::now();
    let source = v8::String::new(scope, code).expect("a string");
    let script = v8::Script::compile(scope, source, None).expect("the script compiles");
    let value = script.run(scope).expect("the script runs");
    let text = value.to_string(scope).expect("a value").to_rust_string_lossy(scope);
    (start, ms(t), text)
}
