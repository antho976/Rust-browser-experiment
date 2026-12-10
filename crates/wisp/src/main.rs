//! Wisp: a browser built to use as little CPU and memory as it can.

mod headless;
mod page;
#[cfg(feature = "profile")]
mod profile;
mod stats;

use std::process::ExitCode;

use url::Url;

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const USAGE: &str = "\
wisp --headless [options] <url or file>

  --headless            load and paint with no window (the only mode so far)
  --screenshot <png>    write what was painted
  --full-page[=<px>]    paint the whole page, up to <px> CSS pixels tall (default 8000)
  --size <w>x<h>        viewport in CSS pixels (default 1280x800)
  --scale <n>           device pixels per CSS pixel (default 1)
  --stats               print one line of JSON: phase times, memory, CPU
";

fn main() -> ExitCode {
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

fn run(opts: headless::Options) -> Result<(), String> {
    #[cfg(feature = "profile")]
    let _profile = profile::Session::from_env();
    headless::run(opts)
}

fn parse(args: impl Iterator<Item = String>) -> Result<headless::Options, String> {
    let mut args = args.peekable();
    let (mut width, mut height, mut scale) = (1280u32, 800u32, 1.0f32);
    let (mut headless, mut full_page, mut screenshot, mut print_stats) = (false, None, None, false);
    let mut target = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--headless" => headless = true,
            "--stats" => print_stats = true,
            "--full-page" => full_page = Some(8000),
            "--screenshot" => screenshot = Some(args.next().ok_or("--screenshot needs a path")?),
            "--size" => {
                let v = args.next().ok_or("--size needs <w>x<h>")?;
                let (w, h) = v.split_once('x').ok_or("--size needs <w>x<h>")?;
                width = w.parse().map_err(|_| "--size: bad width")?;
                height = h.parse().map_err(|_| "--size: bad height")?;
            }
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

    if !headless {
        return Err("only --headless exists so far".into());
    }
    let target = target.ok_or("no url given")?;
    Ok(headless::Options { url: to_url(&target)?, width, height, scale, full_page, screenshot, print_stats })
}

/// A URL as typed: a scheme is kept, a path on disk becomes `file:`, anything else gets `https:`.
fn to_url(input: &str) -> Result<Url, String> {
    // A one-letter scheme is a Windows drive, not a URL.
    if let Ok(url) = Url::parse(input)
        && url.scheme().len() > 1
    {
        return Ok(url);
    }
    let path = std::path::Path::new(input);
    if path.exists() {
        let abs = path.canonicalize().map_err(|e| format!("{input}: {e}"))?;
        return Url::from_file_path(abs).map_err(|()| format!("{input}: not a usable path"));
    }
    Url::parse(&format!("https://{input}")).map_err(|e| format!("{input}: {e}"))
}
