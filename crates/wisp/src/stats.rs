//! What this process has cost so far, read from the kernel.
//!
//! These are the experiment's own readings; `bench/measure.py` reads the same counters from
//! outside for every browser, so the two can be checked against each other.

use std::fs;

#[derive(Debug, Clone, Copy, Default)]
pub struct Usage {
    /// Peak resident set (`VmHWM`), in KiB.
    pub peak_rss_kib: u64,
    /// Resident set now (`VmRSS`), in KiB.
    pub rss_kib: u64,
    /// Proportional set size now: shared pages divided among their users, in KiB.
    pub pss_kib: u64,
    /// Resident memory that is this process's alone and backed by no file (`RssAnon`), in KiB:
    /// the heap and the stacks. The one memory reading that does not move with where the
    /// binary sits or what the file cache holds, so the one to compare two builds by.
    pub anon_kib: u64,
    /// Resident pages of files and shared memory (`RssFile` + `RssShmem`), in KiB: the binary,
    /// libraries, fonts. The kernel maps a file's neighbouring cached pages along with the one
    /// asked for, so the same binary reads 7 MiB from a RAM disk and 21 MiB from a disk.
    pub file_kib: u64,
    /// CPU time in user mode, all threads, in milliseconds.
    pub user_ms: u64,
    /// CPU time in the kernel, all threads, in milliseconds.
    pub sys_ms: u64,
    pub threads: u64,
}

fn field_kib(text: &str, key: &str) -> u64 {
    text.lines()
        .find_map(|line| line.strip_prefix(key))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

pub fn usage() -> Usage {
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let rollup = fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();

    // SAFETY: `getrusage` fills the struct it is handed and reads nothing else.
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    let ms = |tv: libc::timeval| tv.tv_sec as u64 * 1000 + tv.tv_usec as u64 / 1000;

    Usage {
        peak_rss_kib: field_kib(&status, "VmHWM:"),
        rss_kib: field_kib(&status, "VmRSS:"),
        pss_kib: field_kib(&rollup, "Pss:"),
        anon_kib: field_kib(&status, "RssAnon:"),
        file_kib: field_kib(&status, "RssFile:") + field_kib(&status, "RssShmem:"),
        user_ms: ms(ru.ru_utime),
        sys_ms: ms(ru.ru_stime),
        threads: field_kib(&status, "Threads:"),
    }
}
