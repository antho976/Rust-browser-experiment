//! A sampling profiler inside the process (`--features profile`, `WISP_PROFILE=out.svg`).
//!
//! `perf` needs kernel permission that agent sessions and some machines do not have; a timer
//! signal needs none. On drop it writes a flame graph and prints the functions with the most
//! samples, by self time and by time including what they call.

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

        let mut own: HashMap<String, isize> = HashMap::new();
        let mut with_callees: HashMap<String, isize> = HashMap::new();
        let mut total = 0;
        for (frames, count) in &report.data {
            total += count;
            let mut seen = Vec::new();
            for (depth, frame) in frames.frames.iter().enumerate() {
                for symbol in frame {
                    let name = symbol.name();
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
