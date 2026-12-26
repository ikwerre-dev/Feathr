// Copyright 2021 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use alloc::vec::Vec;

use fontique::{Attributes, Collection, FamilyId, Query, QueryFamily, QueryStatus, SourceCache};

use crate::FontData;
use parley_engine::FontInstance;

/// A font database/cache (wrapper around a Fontique [`Collection`] and [`SourceCache`]).
///
/// This type is designed to be a global resource with only one per-application (or per-thread).
#[derive(Default)]
pub struct FontContext {
    pub collection: Collection,
    pub source_cache: SourceCache,
    /// headless-chicken: call [`FirstFonts::clear`] after changing `collection`.
    pub first_fonts: FirstFonts,
}

impl Clone for FontContext {
    fn clone(&self) -> Self {
        Self {
            collection: self.collection.clone(),
            source_cache: self.source_cache.clone(),
            first_fonts: FirstFonts::default(),
        }
    }
}

/// headless-chicken: the first font of each list of families in use.
///
/// Most texts of a page need no other, and looking it up again for every one of
/// them takes as long as shaping it.
#[derive(Default)]
#[allow(unnameable_types)]
pub struct FirstFonts(Vec<FirstFont>);

pub(crate) struct FirstFont {
    families: Vec<FamilyId>,
    attributes: Attributes,
    /// The ASCII characters the font has, a bit for each.
    ascii: u128,
    /// `None` if none of the families has a font.
    pub(crate) font: Option<FontInstance>,
}

impl FirstFont {
    pub(crate) fn has(&self, ch: char) -> bool {
        ch.is_ascii() && self.ascii & (1 << (ch as u32)) != 0
    }
}

impl FirstFonts {
    /// Most lists remembered.
    const MAX: usize = 32;

    /// Forgets everything.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn get(&self, index: usize) -> Option<&FirstFont> {
        self.0.get(index)
    }

    /// Finds or adds an entry and returns its index, and whether `query` was used.
    pub(crate) fn find(
        &mut self,
        query: &mut Query<'_>,
        families: &[FamilyId],
        attributes: Attributes,
    ) -> (usize, bool) {
        let known = self
            .0
            .iter()
            .position(|f| f.attributes == attributes && f.families == families);
        if let Some(index) = known {
            return (index, false);
        }
        if self.0.len() >= Self::MAX {
            self.0.clear();
        }
        query.set_families(families.iter().copied().map(QueryFamily::Id));
        query.set_attributes(attributes);
        let mut ascii = 0;
        let mut found = None;
        query.matches_with(|font| {
            // Anything else is a fallback, which depends on the script.
            if families.contains(&font.family.0) {
                if let Some(charmap) = font.charmap() {
                    for ch in ' '..='~' {
                        if font.in_unicode_range(ch) && charmap.map(ch).is_some_and(|g| g != 0) {
                            ascii |= 1 << (ch as u32);
                        }
                    }
                }
                found = Some(FontInstance {
                    font: FontData {
                        data: font.blob.clone(),
                        index: font.index,
                    },
                    synthesis: font.synthesis,
                });
            }
            QueryStatus::Stop
        });
        self.0.push(FirstFont {
            families: families.to_vec(),
            attributes,
            ascii,
            font: found,
        });
        (self.0.len() - 1, true)
    }
}

impl FontContext {
    /// Create a new `FontContext`, discovering system fonts if available.
    pub fn new() -> Self {
        Self::default()
    }
}
