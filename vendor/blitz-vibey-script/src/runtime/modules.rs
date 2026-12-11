//! Synchronous ES module loading, caching, and evaluation.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use boa_engine::builtins::promise::PromiseState;
use boa_engine::module::{Module, ModuleLoader, ModuleRequest, Referrer};
use boa_engine::{Context, JsError, JsNativeError, JsResult, Source};
use url::Url;

use super::{ScriptRuntime, events::report_js_error};
use crate::fetch::{FetchError, ScriptFetcher, document_may_load};

/// A [`ModuleLoader`] which fetches ES module imports synchronously via the
/// document's [`ScriptFetcher`], resolving specifiers as URLs (relative to the
/// importing module, or to the document base URL).
pub(super) struct BlitzModuleLoader {
    fetcher: Rc<RefCell<Box<dyn ScriptFetcher>>>,
    base_url: Option<Url>,
    /// Modules already fetched and parsed, keyed by resolved URL. Serving
    /// repeat imports from here breaks import cycles (e.g. `a.js` importing
    /// `b.js` which imports `a.js`), which would otherwise load forever.
    modules: RefCell<HashMap<Url, Module>>,
    /// wisp: what the page's `<script type="importmap">` says, if it has one.
    import_map: RefCell<ImportMap>,
}

/// wisp: an import map (https://html.spec.whatwg.org/multipage/webappapis.html#import-maps):
/// where a module specifier that is not a URL, such as `react`, is to be fetched from.
/// Without it a site built this way (GitHub is one) cannot load a single module.
#[derive(Default)]
struct ImportMap {
    imports: SpecifierMap,
    /// Maps that apply only to modules under a URL prefix, longest prefix first.
    scopes: Vec<(String, SpecifierMap)>,
}

/// Specifier to address, sorted so that a longer key comes before any key it starts with.
/// An address of `None` is one the map could not make sense of: the specifier then fails.
type SpecifierMap = Vec<(String, Option<Url>)>;

/// A specifier that is a URL: absolute, or relative with an explicit `/`, `./` or `../`.
fn url_like(specifier: &str, base: &Url) -> Option<Url> {
    if specifier.starts_with('/') || specifier.starts_with("./") || specifier.starts_with("../") {
        return base.join(specifier).ok();
    }
    Url::parse(specifier).ok()
}

fn specifier_map(value: Option<&serde_json::Value>, base: &Url) -> SpecifierMap {
    let Some(entries) = value.and_then(serde_json::Value::as_object) else {
        return Vec::new();
    };
    let mut map: SpecifierMap = entries
        .iter()
        .filter(|(key, _)| !key.is_empty())
        .map(|(key, address)| {
            let key = url_like(key, base).map_or_else(|| key.clone(), String::from);
            let address = address
                .as_str()
                .and_then(|address| url_like(address, base))
                // A key for everything under a path needs an address that is a path too.
                .filter(|address| !key.ends_with('/') || address.as_str().ends_with('/'));
            (key, address)
        })
        .collect();
    map.sort_by(|a, b| b.0.cmp(&a.0));
    map
}

impl ImportMap {
    fn add(&mut self, json: &str, base: &Url) {
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(json) else {
            return;
        };
        // A page may carry several maps; an earlier one's entries win.
        for entry in specifier_map(parsed.get("imports"), base) {
            if !self.imports.iter().any(|known| known.0 == entry.0) {
                self.imports.push(entry);
            }
        }
        self.imports.sort_by(|a, b| b.0.cmp(&a.0));
        if let Some(scopes) = parsed.get("scopes").and_then(serde_json::Value::as_object) {
            for (prefix, map) in scopes {
                let Ok(prefix) = base.join(prefix) else { continue };
                let prefix = String::from(prefix);
                if !self.scopes.iter().any(|known| known.0 == prefix) {
                    self.scopes.push((prefix, specifier_map(Some(map), base)));
                }
            }
            self.scopes.sort_by(|a, b| b.0.cmp(&a.0));
        }
    }

    /// Where the map sends `specifier` when a module at `base` imports it. `None` when the map
    /// has nothing to say; `Some(None)` when it names the specifier and gives no usable address.
    fn resolve(&self, specifier: &str, base: &Url) -> Option<Option<Url>> {
        if self.imports.is_empty() && self.scopes.is_empty() {
            return None;
        }
        let as_url = url_like(specifier, base);
        let normalized = as_url.as_ref().map_or(specifier, Url::as_str);
        let lookup = |map: &SpecifierMap| -> Option<Option<Url>> {
            for (key, address) in map {
                if key == normalized {
                    return Some(address.clone());
                }
                let special = as_url.as_ref().is_none_or(|url| matches!(url.scheme(), "http" | "https" | "file" | "ws" | "wss" | "ftp"));
                if key.ends_with('/') && normalized.starts_with(key.as_str()) && special {
                    let Some(address) = address else { return Some(None) };
                    let found = address.join(&normalized[key.len()..]).ok();
                    // `../` in what follows the key must not climb out of the address.
                    return Some(found.filter(|found| found.as_str().starts_with(address.as_str())));
                }
            }
            None
        };
        let base = base.as_str();
        for (prefix, map) in &self.scopes {
            if (prefix == base || (prefix.ends_with('/') && base.starts_with(prefix.as_str())))
                && let Some(found) = lookup(map)
            {
                return Some(found);
            }
        }
        lookup(&self.imports)
    }
}

impl BlitzModuleLoader {
    pub(super) fn new(fetcher: Rc<RefCell<Box<dyn ScriptFetcher>>>, base_url: Option<Url>) -> Self {
        Self {
            fetcher,
            base_url,
            modules: RefCell::new(HashMap::new()),
            import_map: RefCell::default(),
        }
    }

    /// wisp: take in the text of a `<script type="importmap">`.
    pub(super) fn add_import_map(&self, json: &str) {
        if let Some(base) = &self.base_url {
            self.import_map.borrow_mut().add(json, base);
        }
    }

    fn resolve_specifier(&self, referrer: &Referrer, specifier: &str) -> Option<Url> {
        let referrer_url = referrer
            .path()
            .and_then(|path| path.to_str())
            .and_then(|path| Url::parse(path).ok());
        // wisp: the page's import map is asked first.
        if let Some(base) = referrer_url.as_ref().or(self.base_url.as_ref())
            && let Some(mapped) = self.import_map.borrow().resolve(specifier, base)
        {
            return mapped;
        }
        if let Ok(url) = Url::parse(specifier) {
            return Some(url);
        }
        let base = referrer_url.or_else(|| self.base_url.clone())?;
        base.join(specifier).ok()
    }

    fn get(&self, url: &Url) -> Option<Module> {
        self.modules.borrow().get(url).cloned()
    }

    fn insert(&self, url: Url, module: Module) {
        self.modules.borrow_mut().insert(url, module);
    }
}

impl ModuleLoader for BlitzModuleLoader {
    async fn load_imported_module(
        self: Rc<Self>,
        referrer: Referrer,
        request: ModuleRequest,
        context: &RefCell<&mut Context>,
    ) -> JsResult<Module> {
        let specifier = request.specifier().to_std_string_escaped();
        let url = self
            .resolve_specifier(&referrer, &specifier)
            .ok_or_else(|| {
                JsError::from(
                    JsNativeError::typ()
                        .with_message(format!("could not resolve module specifier {specifier:?}")),
                )
            })?;
        if let Some(module) = self.get(&url) {
            return Ok(module);
        }
        let result = if document_may_load(self.base_url.as_ref(), &url) {
            self.fetcher.borrow().fetch(&url)
        } else {
            Err(FetchError::Forbidden(url.clone()))
        };
        let code = result.map_err(|error| {
            JsError::from(
                JsNativeError::typ().with_message(format!("failed to fetch module {url}: {error}")),
            )
        })?;
        let source = Source::from_reader(code.as_bytes(), Some(Path::new(url.as_str())));
        let module = Module::parse(source, None, &mut context.borrow_mut())?;
        self.insert(url, module.clone());
        Ok(module)
    }

    /// wisp: `import.meta.url`, the address a module was loaded from. Bundlers' output reads
    /// it to find the files beside it, and gives up at once without it.
    fn init_import_meta(self: Rc<Self>, import_meta: &boa_engine::JsObject, module: &Module, context: &mut Context) {
        let url = module
            .path()
            .and_then(Path::to_str)
            .map(str::to_string)
            .or_else(|| self.base_url.as_ref().map(|base| base.to_string()));
        if let Some(url) = url {
            let _ = import_meta.create_data_property_or_throw(
                boa_engine::js_string!("url"),
                boa_engine::JsString::from(url),
                context,
            );
        }
    }
}

impl ScriptRuntime {
    /// wisp: take in the text of a `<script type="importmap">`, before any module runs.
    pub fn add_import_map(&self, json: &str) {
        self.module_loader.add_import_map(json);
    }

    /// Evaluate an ES module script: parse it, load its imports (via the module
    /// loader), then link and evaluate it. Uncaught errors are logged (but not
    /// propagated), matching [`eval`](Self::eval).
    pub fn eval_module(&mut self, code: &str, url: Option<&Url>) {
        let description = url
            .map(Url::as_str)
            .unwrap_or("<inline module>")
            .to_string();
        let path = url.map(|url| Path::new(url.as_str()));
        let source = Source::from_reader(code.as_bytes(), path);

        let module = match Module::parse(source, None, &mut self.context) {
            Ok(module) => module,
            Err(error) => {
                report_js_error(&self.ctx, &mut self.context, &description, &error);
                return;
            }
        };
        // Register the module so that imports resolving to this URL (including
        // circular ones) reuse it rather than re-fetching
        if let Some(url) = url
            && self.module_loader.get(url).is_none()
        {
            self.module_loader.insert(url.clone(), module.clone());
        }

        let promise = module.load_link_evaluate(&mut self.context);
        // wisp: this promise is heard here, below: it is not one nobody handled.
        self.run_jobs_without_rejections(&description);
        let heard: boa_engine::JsObject = promise.clone().into();
        self.ctx.state.borrow_mut().rejected.retain(|other| !boa_engine::JsObject::equals(other, &heard));
        self.report_rejections();
        if let PromiseState::Rejected(reason) = promise.state() {
            report_js_error(
                &self.ctx,
                &mut self.context,
                &description,
                &JsError::from_opaque(reason),
            );
        }
    }
}
