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

use headless_chicken_dom::{Document, Visit};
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
    /// are tallied per bit with packed byte counters, about a dozen
    /// instructions per feature.
    pub fn of(doc: &Document) -> Self {
        let mut structure: Vec<u8> = Vec::with_capacity(16 * 1024);
        let mut content = String::with_capacity(32 * 1024);
        let mut features = BitCounts::default();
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
                features.add(own);
                features.add(edge);
            }
            Visit::Text { text, .. } => headless_chicken_dom::push_words(&mut content, text),
        });

        let simhash = features.simhash();

        Self {
            structure: short_hex(&blake3::hash(&structure)),
            content: short_hex(&blake3::hash(content.as_bytes())),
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

/// `SPREAD[b]` has byte `i` set to bit `i` of `b`.
const SPREAD: [u64; 256] = {
    let mut table = [0u64; 256];
    let mut b = 0;
    while b < 256 {
        let mut i = 0;
        while i < 8 {
            if b & (1 << i) != 0 {
                table[b] |= 1 << (8 * i);
            }
            i += 1;
        }
        b += 1;
    }
    table
};

/// For each of the 64 bit positions, how many added hashes have that bit
/// set. Hashes are tallied eight positions per `u64` in byte-wide counters,
/// which are folded into `ones` before they can overflow.
struct BitCounts {
    packed: [u64; 8],
    pending: u32,
    ones: [u64; 64],
    total: u64,
}

impl Default for BitCounts {
    fn default() -> Self {
        Self {
            packed: [0; 8],
            pending: 0,
            ones: [0; 64],
            total: 0,
        }
    }
}

impl BitCounts {
    fn add(&mut self, hash: u64) {
        for (i, lane) in self.packed.iter_mut().enumerate() {
            *lane += SPREAD[((hash >> (8 * i)) & 0xff) as usize];
        }
        self.total += 1;
        self.pending += 1;
        if self.pending == 255 {
            self.fold();
        }
    }

    fn fold(&mut self) {
        for (i, lane) in self.packed.iter_mut().enumerate() {
            for j in 0..8 {
                self.ones[8 * i + j] += (*lane >> (8 * j)) & 0xff;
            }
            *lane = 0;
        }
        self.pending = 0;
    }

    /// Bit `i` is set when more than half of the hashes have it set: the
    /// sign of the classic simhash weight `ones - (total - ones)`.
    fn simhash(mut self) -> u64 {
        self.fold();
        let total = self.total;
        self.ones.iter().enumerate().fold(0, |acc, (bit, &ones)| {
            if 2 * ones > total {
                acc | (1 << bit)
            } else {
                acc
            }
        })
    }
}

fn short_hex(hash: &blake3::Hash) -> String {
    hash.to_hex()[..32].to_owned()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// The weighting the packed counters replace.
    fn simhash_reference(hashes: &[u64]) -> u64 {
        let mut weights = [0i64; 64];
        for hash in hashes {
            for (bit, weight) in weights.iter_mut().enumerate() {
                *weight += if hash & (1 << bit) != 0 { 1 } else { -1 };
            }
        }
        weights.iter().enumerate().fold(
            0,
            |acc, (bit, w)| if *w > 0 { acc | (1 << bit) } else { acc },
        )
    }

    #[test]
    fn bit_counts_match_the_weighted_sum() {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        for len in [0usize, 1, 2, 3, 254, 255, 256, 511, 1000, 5000] {
            let hashes: Vec<u64> = (0..len)
                .map(|i| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    // Repeats and skewed bits, like real pages.
                    if i % 3 == 0 { state | 0xff00 } else { state }
                })
                .collect();
            let mut counts = BitCounts::default();
            hashes.iter().for_each(|&h| counts.add(h));
            assert_eq!(counts.simhash(), simhash_reference(&hashes), "len {len}");
        }
    }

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
