//! Font discovery without OS font APIs.
//!
//! A small set of well-known font files is registered per platform and
//! mapped to the CSS generic families. The collection is built once per
//! process and cloned for each document. Files are mapped, not read, so a
//! page only takes memory for the parts of the fonts it uses.
//! `HEADLESS_CHICKEN_FONT_DIRS` (a
//! path-separated list) adds directories whose `.ttf`/`.otf`/`.ttc` files are
//! all registered.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use parley::FontContext;
use parley::fontique::{
    Collection, CollectionOptions, FallbackKey, FamilyId, GenericFamily, Script, SourceCache,
};

/// Candidate files per generic family, first existing file wins. Several
/// platforms are listed; missing files are skipped.
const CANDIDATES: &[(GenericFamily, &[&str])] = &[
    (
        GenericFamily::SansSerif,
        &[
            "/System/Library/Fonts/Helvetica.ttc",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "C:\\Windows\\Fonts\\arial.ttf",
        ],
    ),
    (
        GenericFamily::Serif,
        &[
            "/System/Library/Fonts/Times.ttc",
            "/System/Library/Fonts/Supplemental/Times New Roman.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf",
            "/usr/share/fonts/dejavu/DejaVuSerif.ttf",
            "/usr/share/fonts/TTF/DejaVuSerif.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSerif-Regular.ttf",
            "C:\\Windows\\Fonts\\times.ttf",
        ],
    ),
    (
        GenericFamily::Monospace,
        &[
            "/System/Library/Fonts/Menlo.ttc",
            "/System/Library/Fonts/Courier.ttc",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
            "C:\\Windows\\Fonts\\consola.ttf",
        ],
    ),
];

/// The platform UI font, loaded only for pages that ask for it
/// (`system-ui`, `-apple-system`, `BlinkMacSystemFont`): on macOS it is
/// 7.8 MB, more than all other base fonts together.
const SYSTEM_UI: &[&str] = &[
    "/System/Library/Fonts/SFNS.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "C:\\Windows\\Fonts\\segoeui.ttf",
];
const SYSTEM_UI_HINTS: &[&str] = &["system-ui", "-apple-system", "BlinkMacSystemFont"];

/// Per-script fallback fonts, loaded only when a page contains that script
/// (several are 20+ MB). Each entry: ISO 15924 script tags, Unicode ranges
/// that trigger it, candidate files (all existing ones are used, in order).
struct ScriptFallback {
    scripts: &'static [[u8; 4]],
    ranges: &'static [(u32, u32)],
    files: &'static [&'static str],
}

const SCRIPT_FALLBACKS: &[ScriptFallback] = &[
    ScriptFallback {
        scripts: &[*b"Arab"],
        ranges: &[
            (0x0600, 0x06FF),
            (0x0750, 0x077F),
            (0xFB50, 0xFDFF),
            (0xFE70, 0xFEFF),
        ],
        files: &[
            "/System/Library/Fonts/SFArabic.ttf",
            "/System/Library/Fonts/GeezaPro.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ],
    },
    ScriptFallback {
        scripts: &[*b"Hebr"],
        ranges: &[(0x0590, 0x05FF)],
        files: &[
            "/System/Library/Fonts/SFHebrew.ttf",
            "/usr/share/fonts/truetype/noto/NotoSansHebrew-Regular.ttf",
        ],
    },
    ScriptFallback {
        scripts: &[*b"Hani", *b"Hira", *b"Kana", *b"Bopo"],
        ranges: &[
            (0x3040, 0x30FF),
            (0x3400, 0x4DBF),
            (0x4E00, 0x9FFF),
            (0xF900, 0xFAFF),
            (0x3000, 0x303F),
            (0xFF00, 0xFFEF),
        ],
        files: &[
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        ],
    },
    ScriptFallback {
        scripts: &[*b"Hang"],
        ranges: &[(0xAC00, 0xD7AF), (0x1100, 0x11FF), (0x3130, 0x318F)],
        files: &[
            "/System/Library/Fonts/AppleSDGothicNeo.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        ],
    },
    ScriptFallback {
        scripts: &[*b"Thai"],
        ranges: &[(0x0E00, 0x0E7F)],
        files: &[
            "/System/Library/Fonts/ThonburiUI.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansThai-Regular.ttf",
        ],
    },
    ScriptFallback {
        scripts: &[*b"Deva"],
        ranges: &[(0x0900, 0x097F)],
        files: &[
            "/System/Library/Fonts/Kohinoor.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf",
        ],
    },
];

/// Broad-coverage last resort, registered alongside any script fallback.
const WIDE_COVERAGE: &[&str] = &["/System/Library/Fonts/Supplemental/Arial Unicode.ttf"];

static COLLECTION: OnceLock<Collection> = OnceLock::new();

/// A font context with Headless Chicken's base fonts plus fallbacks for any scripts
/// that appear in `text` (the page source is a good enough sample).
pub(crate) fn context(text: &str) -> FontContext {
    let mut collection = COLLECTION.get_or_init(build).clone();
    if SYSTEM_UI_HINTS.iter().any(|hint| text.contains(hint)) {
        let families = first_of(&mut collection, SYSTEM_UI);
        if !families.is_empty() {
            collection.set_generic_families(GenericFamily::SystemUi, families.into_iter());
        }
    }
    let needed = scripts_in(text);
    if needed.iter().any(|n| *n) {
        let mut wide: Option<Vec<FamilyId>> = None;
        for (fallback, needed) in SCRIPT_FALLBACKS.iter().zip(needed) {
            if !needed {
                continue;
            }
            let mut families: Vec<FamilyId> = Vec::new();
            for file in fallback.files {
                families.extend(register(&mut collection, Path::new(file)));
            }
            families.extend(&*wide.get_or_insert_with(|| {
                WIDE_COVERAGE
                    .iter()
                    .flat_map(|file| register(&mut collection, Path::new(file)))
                    .collect()
            }));
            for script in fallback.scripts {
                collection.append_fallbacks(
                    FallbackKey::new(Script::from_bytes(*script), None),
                    families.iter().copied(),
                );
            }
        }
    }
    FontContext {
        collection,
        source_cache: SourceCache::default(),
        ..FontContext::default()
    }
}

fn scripts_in(text: &str) -> Vec<bool> {
    let mut needed = vec![false; SCRIPT_FALLBACKS.len()];
    for ch in text.chars().filter(|c| *c as u32 >= 0x0590) {
        let cp = ch as u32;
        for (i, fallback) in SCRIPT_FALLBACKS.iter().enumerate() {
            if !needed[i]
                && fallback
                    .ranges
                    .iter()
                    .any(|(lo, hi)| (*lo..=*hi).contains(&cp))
            {
                needed[i] = true;
            }
        }
        if needed.iter().all(|n| *n) {
            break;
        }
    }
    needed
}

/// Adds the first of `files` that exists.
fn first_of(collection: &mut Collection, files: &[&str]) -> Vec<FamilyId> {
    files
        .iter()
        .map(Path::new)
        .find(|path| path.exists())
        .map(|path| register(collection, path))
        .unwrap_or_default()
}

/// Adds the fonts of a file and returns their families, plainest name first
/// ("Helvetica" before "Helvetica Light").
fn register(collection: &mut Collection, path: &Path) -> Vec<FamilyId> {
    // Fonts added from a path are not reported back, so look on the side.
    let mut alone = Collection::new(PRIVATE);
    alone.load_fonts_from_paths([path]);
    let mut names: Vec<String> = alone.family_names().map(str::to_owned).collect();
    if names.is_empty() {
        return Vec::new();
    }
    names.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    collection.load_fonts_from_paths([path]);
    names
        .iter()
        .filter_map(|name| collection.family_id(name))
        .collect()
}

const PRIVATE: CollectionOptions = CollectionOptions {
    shared: false,
    system_fonts: false,
};

fn build() -> Collection {
    let mut collection = Collection::new(PRIVATE);
    let mut any: Vec<FamilyId> = Vec::new();
    for (generic, files) in CANDIDATES {
        let families = first_of(&mut collection, files);
        if !families.is_empty() {
            collection.set_generic_families(*generic, families.iter().copied());
            any.extend(&families);
        }
    }
    if let Ok(dirs) = std::env::var("HEADLESS_CHICKEN_FONT_DIRS") {
        for dir in std::env::split_paths(&dirs) {
            for file in font_files(&dir) {
                any.extend(register(&mut collection, &file));
            }
        }
    }
    // Make sure the generic families used by default CSS always resolve.
    if !any.is_empty() {
        for generic in [
            GenericFamily::SansSerif,
            GenericFamily::Serif,
            GenericFamily::Monospace,
            GenericFamily::SystemUi,
        ] {
            if collection.generic_families(generic).next().is_none() {
                collection.set_generic_families(generic, any.iter().copied());
            }
        }
    }
    collection
}

fn font_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_come_in_the_same_order_every_time() {
        // Names of fonts are kept in a map with a random order.
        let families = || {
            let mut fonts = context("\u{e2a}\u{4f60}\u{627}");
            let mut names = Vec::new();
            for script in [*b"Thai", *b"Hani", *b"Arab"] {
                let key = FallbackKey::new(Script::from_bytes(script), None);
                let ids: Vec<_> = fonts.collection.fallback_families(key).collect();
                names.extend(
                    ids.into_iter()
                        .filter_map(|id| fonts.collection.family_name(id).map(str::to_owned)),
                );
            }
            names
        };
        let first = families();
        assert!((0..8).all(|_| families() == first));
    }

    #[test]
    fn missing_files_add_nothing() {
        let mut collection = Collection::new(PRIVATE);
        assert!(register(&mut collection, Path::new("/no/such/font.ttf")).is_empty());
    }
}
