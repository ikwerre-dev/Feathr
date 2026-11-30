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

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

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
    ///
    /// The structure and content streams are collected into buffers and
    /// hashed once each (one BLAKE3 call instead of thousands of tiny
    /// updates). Similarity features use a fast non-cryptographic hash and
    /// are deduplicated before weighting, so a page with thousands of
    /// elements but a few hundred distinct shapes costs a few hundred
    /// 64-bit weight updates.
    pub fn of(doc: &Document) -> Self {
        let mut structure: Vec<u8> = Vec::with_capacity(16 * 1024);
        let mut content: Vec<u8> = Vec::with_capacity(32 * 1024);
        let mut features: HashMap<u64, i32, BuildHasherDefault<PrehashedHasher>> =
            HashMap::default();
        let mut path: Vec<&str> = Vec::with_capacity(32);

        doc.walk(|visit| match visit {
            Visit::Element {
                tag, depth, role, ..
            } => {
                path.truncate(depth.saturating_sub(1));
                let parent = path.last().copied().unwrap_or("");
                path.push(tag);

                // Exact structure: depth + tag + role.
                structure.extend_from_slice(&(depth as u32).to_le_bytes());
                structure.extend_from_slice(tag.as_bytes());
                structure.push(0);
                if let Some(role) = role {
                    structure.extend_from_slice(role.as_bytes());
                }
                structure.push(0x1f);

                // Similarity features: the element itself and its parent edge.
                let own = feature_hash(&[tag.as_bytes(), b"@", &[depth.min(255) as u8]]);
                let edge = feature_hash(&[parent.as_bytes(), b">", tag.as_bytes()]);
                *features.entry(own).or_default() += 1;
                *features.entry(edge).or_default() += 1;
            }
            Visit::Text { text, .. } => {
                for word in text.split_whitespace() {
                    if !content.is_empty() {
                        content.push(b' ');
                    }
                    content.extend_from_slice(word.as_bytes());
                }
            }
        });

        let mut weights = [0i32; 64];
        for (hash, count) in features {
            for (bit, weight) in weights.iter_mut().enumerate() {
                *weight += if hash & (1 << bit) != 0 {
                    count
                } else {
                    -count
                };
            }
        }
        let simhash =
            weights.iter().enumerate().fold(
                0u64,
                |acc, (bit, w)| if *w > 0 { acc | (1 << bit) } else { acc },
            );

        Self {
            structure: short_hex(&blake3::hash(&structure)),
            content: short_hex(&blake3::hash(&content)),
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

/// FNV-1a over the parts, finished with a SplitMix64 mix so every output
/// bit depends on every input bit (simhash needs well-spread bits). Stable
/// across runs and platforms.
fn feature_hash(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for byte in *part {
            h ^= u64::from(*byte);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

/// Keys are already well-mixed hashes, so the map can use them directly.
#[derive(Default)]
struct PrehashedHasher(u64);

impl Hasher for PrehashedHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = (self.0 << 8) | u64::from(*b);
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = n;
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
