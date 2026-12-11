//! One font setup for the whole browser.
//!
//! A document that is handed no fonts builds its own: it asks fontconfig to load its
//! configuration and list every font on the system. That is most of what an empty document
//! costs to create, and the engine does it again for the toolbar, for every page and for
//! every tab. Here it is done once, by the first document that needs it; each document gets a
//! clone.
//!
//! A clone shares the list of system fonts and the font files already read. What a page adds
//! with `@font-face` stays in that page's clone: one site's fonts are never offered to another.
//!
//! Building them on a thread of their own while the first request is out was tried: it hides
//! up to 13 ms of a cold start and leaves 0.4 to 0.9 MiB more resident for good, so it is not
//! done. `WISP_SHARED_FONTS=0` gives every document its own again, to measure the difference
//! (`docs/perf/FONTS-2026-12-10.md`).

use std::sync::{Arc, Mutex, OnceLock};

use blitz_dom::FontContext;
use parley::fontique::{Blob, Collection, CollectionOptions, SourceCache};

static SHARED: OnceLock<Mutex<FontContext>> = OnceLock::new();

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("WISP_SHARED_FONTS").is_none_or(|v| v != "0"))
}

/// What a document builds for itself when it is given nothing, built the same way.
fn build() -> Mutex<FontContext> {
    let mut fonts = FontContext {
        source_cache: SourceCache::new_shared(),
        collection: Collection::new(CollectionOptions { shared: false, system_fonts: true }),
    };
    // The glyphs for list bullets and disclosure triangles.
    fonts.collection.register_fonts(Blob::new(Arc::new(blitz_dom::BULLET_FONT) as _), None);
    Mutex::new(fonts)
}

/// The fonts for a new document: `DocumentConfig::font_ctx`. `None` leaves the document to
/// build its own.
pub fn for_document() -> Option<FontContext> {
    enabled().then(|| SHARED.get_or_init(build).lock().unwrap_or_else(|e| e.into_inner()).clone())
}
