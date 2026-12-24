//! ES module loading: `<script type="module">`, `import` and `import()`.
//!
//! Module names are absolute URLs, so relative imports resolve against the
//! importing module like in a browser. Sources come through the page's
//! [`ResourceLoader`](crate::ResourceLoader) and count against its load
//! limit. Bare specifiers (`import "react"`) need an import map, which is
//! not supported, and fail to resolve.

use std::cell::RefCell;
use std::rc::Rc;

use rquickjs::loader::ImportAttributes;
use rquickjs::module::Declared;
use rquickjs::{Ctx, Error, Module};
use url::Url;

use crate::State;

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
        let resolved = if relative {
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
                "bare module specifiers need an import map, which Headless Chicken does not support",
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
            Ok((status, source)) if status < 400 => Module::declare(ctx.clone(), name, source),
            Ok((status, _)) => Err(Error::new_loading_message(name, format!("HTTP {status}"))),
            Err(err) => Err(Error::new_loading_message(name, err)),
        }
    }
}
