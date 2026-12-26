//! ES module loading: `<script type="module">`, `import` and `import()`.
//!
//! Module names are absolute URLs, so relative imports resolve against the
//! importing module like in a browser. Sources come through the page's
//! [`ResourceLoader`](crate::ResourceLoader) and count against its load
//! limit. Bare specifiers (`import "react"`) are looked up in the page's
//! import maps; `scopes` in those are not supported.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use rquickjs::loader::ImportAttributes;
use rquickjs::module::Declared;
use rquickjs::{Ctx, Error, Module};
use url::Url;

use crate::State;

/// Most entries read from a page's import maps.
const MAX_IMPORTS: usize = 10_000;

/// Where bare specifiers lead: `react`, or everything below `lib/`.
#[derive(Debug, Default)]
pub(crate) struct ImportMap(BTreeMap<String, Url>);

impl ImportMap {
    /// Reads the `<script type="importmap">` elements of a page. For a name
    /// in several of them the first counts, as in browsers.
    pub(crate) fn of(doc: &headless_chicken_dom::Document) -> Self {
        #[derive(serde::Deserialize)]
        struct Source {
            #[serde(default)]
            imports: BTreeMap<String, serde_json::Value>,
        }
        let mut map = BTreeMap::new();
        for id in doc.elements_by_tag("script") {
            let ty = doc.attribute(id, "type").unwrap_or("").trim();
            if !ty.eq_ignore_ascii_case("importmap") {
                continue;
            }
            let Ok(source) = serde_json::from_str::<Source>(&doc.text_content(id)) else {
                continue;
            };
            for (name, target) in source.imports {
                if map.len() >= MAX_IMPORTS {
                    return Self(map);
                }
                let url = target.as_str().and_then(|target| match doc.base_url() {
                    Some(base) => base.join(target).ok(),
                    None => Url::parse(target).ok(),
                });
                if let Some(url) = url {
                    map.entry(name).or_insert(url);
                }
            }
        }
        Self(map)
    }

    fn find(&self, name: &str) -> Option<Url> {
        if let Some(url) = self.0.get(name) {
            return Some(url.clone());
        }
        // The longest prefix that ends in a slash.
        name.rmatch_indices('/').find_map(|(at, _)| {
            let (folder, rest) = name.split_at(at + 1);
            self.0.get(folder)?.join(rest).ok()
        })
    }
}

pub(crate) struct Resolver(pub(crate) Rc<RefCell<State>>);

impl rquickjs::loader::Resolver for Resolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let relative = name.starts_with('/') || name.starts_with("./") || name.starts_with("../");
        let mapped = (!relative).then(|| self.0.borrow_mut().import_map().find(name));
        let resolved = if let Some(Some(url)) = mapped {
            Some(url)
        } else if relative {
            // Classic scripts have no URL of their own; they import
            // relative to the document.
            Url::parse(base)
                .ok()
                .or_else(|| self.0.borrow().doc.base_url().cloned())
                .and_then(|base| base.join(name).ok())
        } else {
            Url::parse(name).ok()
        };
        match resolved {
            Some(url) if matches!(url.scheme(), "http" | "https") => Ok(url.into()),
            Some(url) => Err(Error::new_resolving_message(
                base,
                name,
                format!("scheme `{}` is not allowed", url.scheme()),
            )),
            None => Err(Error::new_resolving_message(
                base,
                name,
                "no import map of the page has this name",
            )),
        }
    }
}

pub(crate) struct Loader(pub(crate) Rc<RefCell<State>>);

impl rquickjs::loader::Loader for Loader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        let url = Url::parse(name).map_err(|e| Error::new_loading_message(name, e.to_string()))?;
        // The borrow ends before the module is declared: declaring resolves
        // and loads its imports, which comes back here.
        let loaded = self.0.borrow_mut().load(&url);
        match loaded {
            Ok((status, source)) if status < 400 => {
                let module = Module::declare(ctx.clone(), name, source)?;
                module.meta()?.set("url", name)?;
                Ok(module)
            }
            Ok((status, _)) => Err(Error::new_loading_message(name, format!("HTTP {status}"))),
            Err(err) => Err(Error::new_loading_message(name, err)),
        }
    }
}
