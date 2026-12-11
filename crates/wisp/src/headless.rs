//! Loading and painting a page with no window: the mode every measurement runs in.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::time::Instant;

use anyrender::{AntiAliasing, ImageRenderer as _, PaintScene as _};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::BaseDocument;
use blitz_dom::util::Color;
use blitz_paint::paint_scene;
use peniko::Fill;
use peniko::kurbo::Rect;
use url::Url;

use crate::page::{self, Loader};
use crate::stats;

pub struct Options {
    pub url: Url,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    /// Paint the whole page instead of the first viewport, up to this many CSS pixels tall.
    pub full_page: Option<u32>,
    pub screenshot: Option<String>,
    pub print_stats: bool,
    /// Paint this many more frames, scrolling between them, and report what a frame costs.
    pub scroll_frames: u32,
    /// Load the page this many times, keeping every one, and measure the last.
    pub loads: u32,
    /// An expression to evaluate in the loaded page and print: for finding out what a page's
    /// scripts see.
    pub eval: Option<String>,
    /// Keep what servers send in this folder. A headless load keeps nothing unless told to, so
    /// that a cold load is cold.
    pub cache: Option<std::path::PathBuf>,
}

pub fn run(opts: Options) -> Result<(), String> {
    let mut start = Instant::now();
    let loader = Loader::new(opts.cache.clone());
    let viewport = || page::viewport(opts.width, opts.height, opts.scale);
    // Earlier loads stay alive, as the pages in other tabs do. The one measured is the last:
    // with more than one, its time no longer includes starting the process.
    let mut earlier = Vec::new();
    for _ in 1..opts.loads {
        earlier.push(loader.load(&opts.url, viewport())?);
        start = Instant::now();
    }
    let mut page = loader.load(&opts.url, viewport())?;

    let doc_height = page.document.inner().root_element().final_layout().size.height;
    let paint_height = match opts.full_page {
        Some(cap) => (doc_height.ceil() as u32).clamp(opts.height, cap),
        None => opts.height,
    };
    let scale = opts.scale as f64;
    let px_w = (opts.width as f64 * scale) as u32;
    let px_h = (paint_height as f64 * scale) as u32;

    let t = Instant::now();
    let buffer = paint(&mut page.document.inner_mut(), px_w, px_h, scale);
    let paint_ms = t.elapsed().as_secs_f64() * 1000.0;
    let total_ms = start.elapsed().as_secs_f64() * 1000.0;

    // Read the counters before the PNG is written: encoding is the harness's cost, not a load's.
    let usage = stats::usage();

    if let Some(path) = &opts.screenshot {
        write_png(Path::new(path), &buffer, px_w, px_h)?;
    }

    if opts.scroll_frames > 0 {
        scroll_frames(&mut page.document.inner_mut(), px_w, px_h, scale, opts.scroll_frames);
    }

    if let Some(expression) = &opts.eval {
        match page.document.eval(expression) {
            Some(value) => println!("{value}"),
            None => eprintln!("wisp: --eval: this page runs no scripts, so it has no engine"),
        }
    }

    if opts.print_stats {
        let t = page.times;
        // The script engine's collector, if this thread ran one: collections, their time,
        // and the boxes it holds now.
        let (gc_collections, gc_ms, gc_bytes, gc_boxes) = blitz_vibey_script::gc_stats();
        println!(
            concat!(
                "{{\"url\":{:?},\"fetch_ms\":{:.1},\"parse_ms\":{:.1},\"resources_ms\":{:.1},",
                "\"layout_ms\":{:.1},\"paint_ms\":{:.1},\"total_ms\":{:.1},\"passes\":{},",
                "\"unfinished\":{},\"doc_height\":{:.0},\"painted\":[{},{}],",
                "\"peak_rss_kib\":{},\"rss_kib\":{},\"pss_kib\":{},\"anon_kib\":{},\"file_kib\":{},",
                "\"user_ms\":{},\"sys_ms\":{},",
                "\"threads\":{},\"scripts\":{},\"script_fetch_ms\":{:.1},\"script_ms\":{:.1},\"js_errors\":{},",
                "\"gc_collections\":{},\"gc_ms\":{:.1},\"gc_heap_kib\":{},\"gc_boxes\":{}}}"
            ),
            page.url, t.fetch_ms, t.parse_ms, t.resources_ms, t.layout_ms, paint_ms, total_ms,
            t.passes, t.unfinished, doc_height, px_w, px_h,
            usage.peak_rss_kib, usage.rss_kib, usage.pss_kib, usage.anon_kib, usage.file_kib,
            usage.user_ms, usage.sys_ms,
            usage.threads, t.script.external, t.script_fetch_ms, t.script.ms, t.script.errors,
            gc_collections, gc_ms, gc_bytes / 1024, gc_boxes,
        );
    }
    Ok(())
}

/// What the window does for each frame of a scroll, without the window: move the page 15 px,
/// rebuild the scene, rasterise it. Down for three seconds' worth of frames, then back up.
fn scroll_frames(document: &mut BaseDocument, width: u32, height: u32, scale: f64, frames: u32) {
    let mut renderer = renderer(width, height);
    let mut buffer = vec![0u8; (width * height * 4) as usize];
    let (mut scene_ms, mut frame_ms) = (Vec::new(), Vec::new());
    let cpu_before = stats::usage();
    for frame in 0..frames {
        let began = Instant::now();
        let down = (frame / 180) % 2 == 0;
        document.scroll_viewport_by(0.0, if down { -15.0 } else { 15.0 });
        document.resolve_at_frame_time();
        let mut scene = 0.0;
        renderer.reset();
        renderer.render(
            |painter| {
                let t = Instant::now();
                painter.fill(
                    Fill::NonZero,
                    Default::default(),
                    Color::WHITE,
                    Default::default(),
                    &Rect::new(0.0, 0.0, width as f64, height as f64),
                    AntiAliasing::Enabled,
                );
                paint_scene(painter, document, scale, width, height, 0, 0);
                scene = t.elapsed().as_secs_f64() * 1e3;
            },
            &mut buffer,
        );
        scene_ms.push(scene);
        frame_ms.push(began.elapsed().as_secs_f64() * 1e3);
    }
    let cpu = stats::usage();
    let at = |values: &mut Vec<f64>, q: f64| {
        values.sort_by(f64::total_cmp);
        values[((values.len() as f64 * q) as usize).min(values.len() - 1)]
    };
    println!(
        "{{\"scroll_frames\":{},\"frame_p50_ms\":{:.2},\"frame_p95_ms\":{:.2},\"frame_max_ms\":{:.2},\"scene_p50_ms\":{:.2},\"cpu_ms_per_frame\":{:.2},\"scrolled_to\":{:.0}}}",
        frames,
        at(&mut frame_ms, 0.5),
        at(&mut frame_ms, 0.95),
        at(&mut frame_ms, 1.0),
        at(&mut scene_ms, 0.5),
        ((cpu.user_ms + cpu.sys_ms) - (cpu_before.user_ms + cpu_before.sys_ms)) as f64 / frames as f64,
        document.viewport_scroll().y,
    );
}

/// The rasteriser, as the window and every measurement use it.
///
/// Letters are drawn once into an atlas and copied from it afterwards. Without that, each one
/// is filled from its outline again in every frame, which was four fifths of a scroll frame
/// (`docs/perf/SCROLL-2026-12-10.md`). `WISP_GLYPH_CACHE=0` turns it off, to measure against.
pub fn renderer(width: u32, height: u32) -> VelloCpuImageRenderer {
    let mut renderer = VelloCpuImageRenderer::new(width, height);
    renderer.set_glyph_caching(std::env::var_os("WISP_GLYPH_CACHE").is_none_or(|v| v != "0"));
    renderer
}

/// Paint a document's first `width` x `height` device pixels over white, as RGBA.
pub fn paint(document: &mut BaseDocument, width: u32, height: u32, scale: f64) -> Vec<u8> {
    let mut buffer = Vec::new();
    renderer(width, height).render_to_vec(
        |scene| {
            scene.fill(
                Fill::NonZero,
                Default::default(),
                Color::WHITE,
                Default::default(),
                &Rect::new(0.0, 0.0, width as f64, height as f64),
                AntiAliasing::Enabled,
            );
            paint_scene(scene, document, scale, width, height, 0, 0);
        },
        &mut buffer,
    );
    buffer
}

/// Paint a document and write it as a PNG.
pub fn shot(document: &mut BaseDocument, path: &str, width: u32, height: u32, scale: f64) -> Result<(), String> {
    let buffer = paint(document, width, height, scale);
    write_png(Path::new(path), &buffer, width, height)
}

pub fn write_png(path: &Path, rgba: &[u8], width: u32, height: u32) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgba).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())
}
