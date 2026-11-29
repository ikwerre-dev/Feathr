//! Page signatures and the plan cache.
//!
//! A [`Signature`] fingerprints a page three ways:
//!
//! * **structure**: an exact hash of the element tree (tags, depth, roles),
//!   ignoring text and volatile attributes. Two pages rendered from the same
//!   template with the same shape share it.
//! * **content**: an exact hash of the visible text. Unchanged content means
//!   the page does not need to be processed again.
//! * **simhash**: a 64-bit locality-sensitive hash of the structure, so
//!   *similar* pages (same template, a few more list items) land close
//!   together. See [`Signature::similarity`].
//!
//! [`PlanCache`] maps signatures to whatever an agent learned about a page
//! (selectors, an action sequence, …) so a known page type can be handled
//! without re-discovering it.

mod cache;

pub use cache::{CacheHit, PlanCache};

use feathr_dom::{Document, Visit};
use serde::{Deserialize, Serialize};

/// Fingerprint of a page. Cheap to clone, compare and serialize.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Signature {
    /// 128-bit structural hash, hex encoded.
    pub structure: String,
    /// 128-bit visible-text hash, hex encoded.
    pub content: String,
    /// 64-bit structural simhash, hex encoded (a string so it survives JSON
    /// consumers that only have 53-bit integers).
    pub simhash: String,
}

impl Signature {
    /// Computes the signature of a parsed document in a single tree walk.
    pub fn of(doc: &Document) -> Self {
        let mut structure = blake3::Hasher::new();
        let mut content = blake3::Hasher::new();
        let mut weights = [0i32; 64];
        let mut path: Vec<&str> = Vec::with_capacity(32);
        let mut wrote_text = false;

        doc.walk(|visit| match visit {
            Visit::Element {
                tag, depth, role, ..
            } => {
                path.truncate(depth.saturating_sub(1));
                let parent = path.last().copied().unwrap_or("");
                path.push(tag);

                // Exact structure: depth + tag + role.
                structure.update(&(depth as u32).to_le_bytes());
                structure.update(tag.as_bytes());
                structure.update(b"\0");
                if let Some(role) = role {
                    structure.update(role.as_bytes());
                }
                structure.update(b"\x1f");

                // Similarity features: the element itself and its parent edge.
                add_feature(
                    &mut weights,
                    &[tag.as_bytes(), b"@", &[depth.min(255) as u8]],
                );
                add_feature(&mut weights, &[parent.as_bytes(), b">", tag.as_bytes()]);
            }
            Visit::Text { text, .. } => {
                for word in text.split_whitespace() {
                    if wrote_text {
                        content.update(b" ");
                    }
                    content.update(word.as_bytes());
                    wrote_text = true;
                }
            }
        });

        let simhash =
            weights.iter().enumerate().fold(
                0u64,
                |acc, (bit, w)| if *w > 0 { acc | (1 << bit) } else { acc },
            );

        Self {
            structure: short_hex(&structure.finalize()),
            content: short_hex(&content.finalize()),
            simhash: format!("{simhash:016x}"),
        }
    }

    /// The simhash as an integer.
    pub fn simhash_bits(&self) -> u64 {
        u64::from_str_radix(&self.simhash, 16).unwrap_or(0)
    }

    /// Structural similarity in `0.0..=1.0` (1.0 means identical simhash).
    pub fn similarity(&self, other: &Self) -> f32 {
        let distance = (self.simhash_bits() ^ other.simhash_bits()).count_ones();
        1.0 - distance as f32 / 64.0
    }

    /// True when both structure and content are identical.
    pub fn same_page(&self, other: &Self) -> bool {
        self.structure == other.structure && self.content == other.content
    }
}

fn add_feature(weights: &mut [i32; 64], parts: &[&[u8]]) {
    let mut hasher = blake3::Hasher::new();
    for part in parts {
        hasher.update(part);
    }
    let bytes = hasher.finalize();
    let mut first = [0u8; 8];
    first.copy_from_slice(&bytes.as_bytes()[..8]);
    let h = u64::from_le_bytes(first);
    for (bit, weight) in weights.iter_mut().enumerate() {
        *weight += if h & (1 << bit) != 0 { 1 } else { -1 };
    }
}

fn short_hex(hash: &blake3::Hash) -> String {
    hash.to_hex()[..32].to_owned()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn listing(items: &[&str]) -> String {
        let lis: String = items
            .iter()
            .map(|t| format!("<li class=item><a href=#>{t}</a><span>$1</span></li>"))
            .collect();
        format!(
            "<html><head><title>Shop</title></head><body><header><nav role=navigation>\
             <a href=/>Home</a></nav></header><main><h1>Products</h1><ul>{lis}</ul></main>\
             <footer>(c)</footer></body></html>"
        )
    }

    fn sig(html: &str) -> Signature {
        Signature::of(&Document::parse(html, None))
    }

    #[test]
    fn identical_pages_have_identical_signatures() {
        let a = sig(&listing(&["a", "b"]));
        let b = sig(&listing(&["a", "b"]));
        assert_eq!(a, b);
        assert!(a.same_page(&b));
        assert_eq!(a.similarity(&b), 1.0);
    }

    #[test]
    fn same_template_different_text_shares_structure() {
        let a = sig(&listing(&["apples", "pears"]));
        let b = sig(&listing(&["boots", "hats"]));
        assert_eq!(a.structure, b.structure);
        assert_ne!(a.content, b.content);
        assert!(!a.same_page(&b));
    }

    #[test]
    fn more_items_change_structure_but_stay_similar() {
        let a = sig(&listing(&["a", "b", "c", "d", "e", "f"]));
        let b = sig(&listing(&["a", "b", "c", "d", "e", "f", "g"]));
        assert_ne!(a.structure, b.structure);
        assert!(
            a.similarity(&b) >= 0.9,
            "similarity was {}",
            a.similarity(&b)
        );
    }

    #[test]
    fn different_layouts_are_dissimilar() {
        let shop = sig(&listing(&["a", "b", "c"]));
        let article = sig(
            "<html><body><article><h2>T</h2><p>x</p><p>y</p><table><tr><td>1</td></tr>\
             </table><form><input><select><option>o</option></select></form></article></body></html>",
        );
        assert!(
            shop.similarity(&article) < 0.85,
            "similarity was {}",
            shop.similarity(&article)
        );
    }

    #[test]
    fn hidden_text_does_not_affect_content_hash() {
        let a = sig("<body><p>hi</p><script>1</script></body>");
        let b = sig("<body><p>hi</p><script>2</script></body>");
        assert_eq!(a.content, b.content);
    }

    #[test]
    fn whitespace_does_not_affect_content_hash() {
        assert_eq!(sig("<p>a   b</p>").content, sig("<p>a\n b</p>").content);
    }

    #[test]
    fn serializes_as_strings() {
        let json = serde_json::to_value(sig("<p>x</p>")).unwrap();
        assert_eq!(json["structure"].as_str().unwrap().len(), 32);
        assert_eq!(json["simhash"].as_str().unwrap().len(), 16);
    }
}
