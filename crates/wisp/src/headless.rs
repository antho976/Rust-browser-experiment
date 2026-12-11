//! Loading and painting a page with no window: the mode every measurement runs in.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::time::Instant;

use anyrender::{AntiAliasing, PaintScene as _, render_to_buffer};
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
}

pub fn run(opts: Options) -> Result<(), String> {
    let start = Instant::now();
    let loader = Loader::new();
    let mut page = loader.load(&opts.url, page::viewport(opts.width, opts.height, opts.scale))?;

    let doc_height = page.document.as_ref().root_element().final_layout().size.height;
    let paint_height = match opts.full_page {
        Some(cap) => (doc_height.ceil() as u32).clamp(opts.height, cap),
        None => opts.height,
    };
    let scale = opts.scale as f64;
    let px_w = (opts.width as f64 * scale) as u32;
    let px_h = (paint_height as f64 * scale) as u32;

    let t = Instant::now();
    let buffer = paint(page.document.as_mut(), px_w, px_h, scale);
    let paint_ms = t.elapsed().as_secs_f64() * 1000.0;
    let total_ms = start.elapsed().as_secs_f64() * 1000.0;

    // Read the counters before the PNG is written: encoding is the harness's cost, not a load's.
    let usage = stats::usage();

    if let Some(path) = &opts.screenshot {
        write_png(Path::new(path), &buffer, px_w, px_h)?;
    }

    if opts.print_stats {
        let t = page.times;
        println!(
            concat!(
                "{{\"url\":{:?},\"fetch_ms\":{:.1},\"parse_ms\":{:.1},\"resources_ms\":{:.1},",
                "\"layout_ms\":{:.1},\"paint_ms\":{:.1},\"total_ms\":{:.1},\"passes\":{},",
                "\"unfinished\":{},\"doc_height\":{:.0},\"painted\":[{},{}],",
                "\"peak_rss_kib\":{},\"rss_kib\":{},\"pss_kib\":{},\"user_ms\":{},\"sys_ms\":{},",
                "\"threads\":{}}}"
            ),
            page.url, t.fetch_ms, t.parse_ms, t.resources_ms, t.layout_ms, paint_ms, total_ms,
            t.passes, t.unfinished, doc_height, px_w, px_h,
            usage.peak_rss_kib, usage.rss_kib, usage.pss_kib, usage.user_ms, usage.sys_ms,
            usage.threads,
        );
    }
    Ok(())
}

/// Paint a document's first `width` x `height` device pixels over white, as RGBA.
fn paint(document: &mut BaseDocument, width: u32, height: u32, scale: f64) -> Vec<u8> {
    render_to_buffer::<VelloCpuImageRenderer, _>(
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
        width,
        height,
    )
}

/// Paint a document and write it as a PNG.
pub fn shot(document: &mut BaseDocument, path: &str, width: u32, height: u32, scale: f64) -> Result<(), String> {
    let buffer = paint(document, width, height, scale);
    write_png(Path::new(path), &buffer, width, height)
}

fn write_png(path: &Path, rgba: &[u8], width: u32, height: u32) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgba).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())
}
