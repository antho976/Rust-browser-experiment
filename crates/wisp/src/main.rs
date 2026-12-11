//! Wisp: a browser built to use as little CPU and memory as it can.

mod address;
mod cors;
mod find;
mod fonts;
mod headless;
mod page;
#[cfg(feature = "profile")]
mod profile;
mod script;
mod stats;
mod text;
mod window;

use std::process::ExitCode;

use url::Url;

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Ask the kernel for memory 4 KiB at a time, not 2 MiB.
///
/// Where transparent huge pages are set to `always` (Arch and its relatives; most others say
/// `madvise`, and nothing changes there), the first byte written to any 2 MiB of the heap makes
/// all 2 MiB resident. That held 19 MiB for a page with three boxes that touches 10, and 49 MiB
/// for the article against 22. Small pages cost page faults instead: 6 to 13 % more CPU on a
/// cold load, none on a scroll frame (`docs/perf/MEMORY-2026-12-10.md`). `WISP_HUGE_PAGES=1`
/// leaves the system's setting alone.
///
/// It runs from `.init_array`, before the first allocation, because pages already handed out
/// keep their size. Nothing here may allocate.
#[cfg(target_os = "linux")]
#[used]
#[unsafe(link_section = ".init_array")]
static SMALL_PAGES: extern "C" fn() = {
    extern "C" fn small_pages() {
        // SAFETY: `getenv` is handed a NUL-terminated name and its answer is only read, before
        // any other thread exists; `prctl` with this option takes plain numbers and changes one
        // flag of this process.
        unsafe {
            let asked = libc::getenv(c"WISP_HUGE_PAGES".as_ptr());
            if !asked.is_null() && *asked == b'1' as libc::c_char {
                return;
            }
            libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
        }
    }
    small_pages
};

const USAGE: &str = "\
wisp [options] <url or file>

  --headless            load and paint with no window, then exit
  --screenshot <png>    write what was painted
  --full-page[=<px>]    paint the whole page, up to <px> CSS pixels tall (default 8000)
  --size <w>x<h>        viewport in CSS pixels (default 1280x800)
  --fullscreen          open the window fullscreen
  --scale <n>           device pixels per CSS pixel (default 1)
  --stats               print one line of JSON: phase times, memory, CPU
  --scroll-frames <n>   after loading, paint <n> frames scrolling 15 px each and time them
  --loads <n>           load the page <n> times, keeping each as a tab would, and report the
                        last: what one more page costs a browser that is already running
  --arrival             drive the window's own code with no window: open a blank tab, go to
                        the page, and print how long its arrival held the window's thread
                        (with --loads <n>, go there <n> times and report the last;
                        with --screenshot, write the window as it then is, toolbar and all)
  --no-js               never run a page's scripts (also WISP_JS=0)
  --settle <ms>         headless: run the page's timers this long (250 unless said)
  --eval <js>           after loading, print the value of this expression in the page
  --cache-dir <dir>     keep what servers send here (the window's default is ~/.cache/wisp/http;
                        a headless load keeps nothing unless this is given)
  --no-cache            keep nothing on disk (also WISP_CACHE=0)
";

/// Two of the allocator's options, by their place in mimalloc 3's list: the sys crate names
/// only the options mimalloc 2 had. A test below reads their defaults through these, to notice
/// if the list ever moves.
#[cfg(feature = "mimalloc")]
const PURGE_DELAY: libmimalloc_sys::mi_option_t = 15;
#[cfg(feature = "mimalloc")]
const PAGE_RECLAIM_ON_FREE: libmimalloc_sys::mi_option_t = 35;

/// Two settings for a program that holds memory for hours and is mostly asleep
/// (`docs/perf/ARRIVAL-2026-12-10.md`):
///
/// - Freed memory goes back to the kernel at once. The default keeps it a second, and only
///   looks again when the thread that freed it next allocates: a browser gone quiet never
///   does, and sat on everything the last page left. `WISP_PURGE_DELAY=<ms>` to compare.
/// - A thread that frees into another thread's memory may take that memory over. A page is
///   made on the page thread and freed by the window's. `WISP_PAGE_RECLAIM=0` to compare.
fn prompt_memory() {
    #[cfg(feature = "mimalloc")]
    {
        let asked = |name: &str, or: i64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
        // SAFETY: an option's value is one integer; this runs before any other thread exists.
        unsafe {
            libmimalloc_sys::mi_option_set(PURGE_DELAY, asked("WISP_PURGE_DELAY", 0) as _);
            libmimalloc_sys::mi_option_set(PAGE_RECLAIM_ON_FREE, asked("WISP_PAGE_RECLAIM", 1) as _);
        }
    }
}

/// Have this thread's share of the heap take in what other threads freed into it, and give
/// back what that leaves empty.
pub fn tidy_memory() {
    #[cfg(feature = "mimalloc")]
    // SAFETY: no arguments to get wrong; it works on the calling thread's own heap.
    unsafe {
        libmimalloc_sys::mi_collect(true)
    };
}

fn main() -> ExitCode {
    prompt_memory();
    match parse(std::env::args().skip(1)) {
        Ok(opts) => match run(opts) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("wisp: {e}");
                ExitCode::FAILURE
            }
        },
        Err(e) => {
            eprintln!("wisp: {e}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn run(mode: Mode) -> Result<(), String> {
    #[cfg(feature = "profile")]
    let _profile = profile::Session::from_env();
    match mode {
        Mode::Headless(opts) => headless::run(opts),
        Mode::Arrival { url, width, height, scale, loads, screenshot } => window::arrival(url, width, height, scale, loads, screenshot),
        Mode::Window { url, width, height, fullscreen, cache } => window::run(url, width, height, fullscreen, cache),
    }
}

enum Mode {
    Headless(headless::Options),
    Arrival { url: Url, width: u32, height: u32, scale: f32, loads: u32, screenshot: Option<String> },
    Window { url: Url, width: u32, height: u32, fullscreen: bool, cache: Option<std::path::PathBuf> },
}

fn parse(args: impl Iterator<Item = String>) -> Result<Mode, String> {
    let mut args = args.peekable();
    let (mut width, mut height, mut scale) = (1280u32, 800u32, 1.0f32);
    let (mut headless, mut full_page, mut screenshot, mut print_stats) = (false, None, None, false);
    let mut fullscreen = false;
    let mut scroll_frames = 0;
    let mut loads = 1;
    let mut arrival = false;
    let mut eval = None;
    let mut cache_dir: Option<std::path::PathBuf> = None;
    let mut no_cache = std::env::var_os("WISP_CACHE").is_some_and(|v| v == "0");
    let mut target = None;
    if std::env::var_os("WISP_JS").is_some_and(|v| v == "0") {
        script::disable();
    }

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--headless" => headless = true,
            "--stats" => print_stats = true,
            "--arrival" => arrival = true,
            "--fullscreen" => fullscreen = true,
            "--no-js" => script::disable(),
            "--settle" => {
                let ms = args.next().and_then(|v| v.parse().ok()).ok_or("--settle needs milliseconds")?;
                page::settle_for(ms);
            }
            "--full-page" => full_page = Some(8000),
            "--screenshot" => screenshot = Some(args.next().ok_or("--screenshot needs a path")?),
            "--size" => {
                let v = args.next().ok_or("--size needs <w>x<h>")?;
                let (w, h) = v.split_once('x').ok_or("--size needs <w>x<h>")?;
                width = w.parse().map_err(|_| "--size: bad width")?;
                height = h.parse().map_err(|_| "--size: bad height")?;
            }
            "--scroll-frames" => {
                scroll_frames = args.next().and_then(|v| v.parse().ok()).ok_or("--scroll-frames needs a count")?;
            }
            "--loads" => {
                loads = args.next().and_then(|v| v.parse().ok()).filter(|n| *n > 0).ok_or("--loads needs a count")?;
            }
            "--cache-dir" => cache_dir = Some(args.next().ok_or("--cache-dir needs a folder")?.into()),
            "--no-cache" => no_cache = true,
            "--eval" => eval = Some(args.next().ok_or("--eval needs an expression")?),
            "--scale" => {
                scale = args.next().and_then(|v| v.parse().ok()).ok_or("--scale needs a number")?;
            }
            a if a.starts_with("--full-page=") => {
                full_page = Some(a["--full-page=".len()..].parse().map_err(|_| "--full-page: bad height")?);
            }
            a if a.starts_with("--") => return Err(format!("unknown option {a}")),
            _ => target = Some(arg),
        }
    }

    let target = target.ok_or("no url given")?;
    if !headless {
        if full_page.is_some() || screenshot.is_some() || print_stats || scroll_frames > 0 || eval.is_some() || loads > 1 || arrival {
            return Err("--screenshot, --full-page, --stats, --scroll-frames, --loads, --arrival and --eval need --headless".into());
        }
        let cache = if no_cache { None } else { cache_dir.or_else(page::default_cache_dir) };
        return Ok(Mode::Window { url: address::from_typed(&target).ok_or_else(|| format!("{target}: not a URL"))?, width, height, fullscreen, cache });
    }
    if arrival {
        let url = address::from_typed(&target).ok_or_else(|| format!("{target}: not a URL"))?;
        return Ok(Mode::Arrival { url, width, height, scale, loads, screenshot });
    }
    Ok(Mode::Headless(headless::Options { url: address::from_typed(&target).ok_or_else(|| format!("{target}: not a URL"))?, width, height, scale, full_page, screenshot, print_stats, scroll_frames, loads, eval, cache: cache_dir.filter(|_| !no_cache) }))
}

#[cfg(all(test, feature = "mimalloc"))]
mod tests {
    /// `PURGE_DELAY` and `PAGE_RECLAIM_ON_FREE` are numbers, not names. If another mimalloc
    /// moves its list, these stop reading the defaults that the options they mean have.
    #[test]
    fn the_allocator_options_are_the_ones_meant() {
        if std::env::vars().any(|(name, _)| name.starts_with("MIMALLOC_")) {
            return;
        }
        // SAFETY: reading an option's value.
        let (purge, reclaim) = unsafe {
            (libmimalloc_sys::mi_option_get(super::PURGE_DELAY), libmimalloc_sys::mi_option_get(super::PAGE_RECLAIM_ON_FREE))
        };
        assert_eq!((purge, reclaim), (1000, 0));
    }
}
