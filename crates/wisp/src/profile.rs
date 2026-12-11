//! A sampling profiler inside the process (`--features profile`, `WISP_PROFILE=out.svg`).
//!
//! `perf` needs kernel permission that agent sessions and some machines do not have; a timer
//! signal needs none. On drop it writes a flame graph and prints the functions with the most
//! samples, by self time and by time including what they call. Beside the flame graph it
//! writes every stack with its count (`<path>.folded`, outermost frame first), which is the
//! form to ask questions of: who calls this, what does it call.
//!
//! The unwinder is `framehop`, which reads the stack through the unwind tables and checks
//! each address before reading it. The crate's default one calls into the system's unwinder
//! from the signal handler, and crashed on long script-heavy loads.

use std::collections::HashMap;
use std::fs::File;

pub struct Session {
    guard: pprof::ProfilerGuard<'static>,
    path: String,
}

impl Session {
    pub fn from_env() -> Option<Self> {
        let path = std::env::var("WISP_PROFILE").ok()?;
        let guard = pprof::ProfilerGuardBuilder::default().frequency(1999).build().ok()?;
        Some(Self { guard, path })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let Ok(report) = self.guard.report().build() else { return };
        if let Ok(file) = File::create(&self.path) {
            let _ = report.flamegraph(file);
        }

        // A name as the debug information has it is short (`get<u32>`): the file it is
        // from says whose it is.
        let named = |symbol: &pprof::Symbol| {
            let file = symbol.filename();
            let mut parts: Vec<&str> = file.rsplit('/').take(3).collect();
            parts.reverse();
            format!("{} [{}]", symbol.name(), parts.join("/"))
        };
        let mut folded = String::new();
        let mut own: HashMap<String, isize> = HashMap::new();
        let mut with_callees: HashMap<String, isize> = HashMap::new();
        let mut total = 0;
        for (frames, count) in &report.data {
            total += count;
            let stack: Vec<String> = frames.frames.iter().rev().flat_map(|frame| frame.iter().rev().map(named)).collect();
            folded.push_str(&format!("{} {count}\n", stack.join(";")));
            let mut seen = Vec::new();
            for (depth, frame) in frames.frames.iter().enumerate() {
                for symbol in frame {
                    let name = named(symbol);
                    if depth == 0 && seen.is_empty() {
                        *own.entry(name.clone()).or_default() += count;
                    }
                    if !seen.contains(&name) {
                        *with_callees.entry(name.clone()).or_default() += count;
                        seen.push(name);
                    }
                }
            }
        }
        let _ = std::fs::write(format!("{}.folded", self.path), folded);
        for (title, map, rows) in [("self", own, 30), ("with callees", with_callees, 60)] {
            let mut rows_sorted: Vec<_> = map.into_iter().collect();
            rows_sorted.sort_by_key(|(_, n)| -n);
            eprintln!("\n== {title} ({total} samples) ==");
            for (name, n) in rows_sorted.into_iter().take(rows) {
                let short: String = name.chars().take(130).collect();
                eprintln!("{:5.1}%  {short}", n as f64 * 100.0 / total as f64);
            }
        }
    }
}
