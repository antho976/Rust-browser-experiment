//! The native resource bridge used by the JavaScript fetch implementation.

use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue};
use url::Url;

use crate::dom::dom_ctx;
use crate::fetch::{FetchError, document_may_load};

/// `__blitz_fetch_sync(url)`: resolve `url` against the document base URL and
/// fetch it via the document's [`ScriptFetcher`](crate::fetch::ScriptFetcher) if the
/// document may load it ([`document_may_load`]). Returns `[status, url, text]`:
/// a missing resource yields a 404 (like an HTTP server would), any other
/// failure throws a `TypeError` (a network error, in `fetch()` terms).
pub(super) fn fetch_sync(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    use boa_engine::object::builtins::JsArray;

    let ctx = dom_ctx(context)?;
    let input = args
        .first()
        .unwrap_or(&JsValue::undefined())
        .to_string(context)?
        .to_std_string_lossy();

    let (base_url, fetcher) = {
        let state = ctx.state.borrow();
        (state.base_url.clone(), state.fetcher.clone())
    };
    let url = match &base_url {
        Some(base) => base.join(&input),
        None => Url::parse(&input),
    }
    .map_err(|_| JsNativeError::typ().with_message(format!("Failed to parse URL from {input}")))?;
    let fetcher =
        fetcher.ok_or_else(|| JsNativeError::typ().with_message("fetch is unavailable"))?;

    let result = if document_may_load(base_url.as_ref(), &url) {
        fetcher.borrow().fetch(&url)
    } else {
        Err(FetchError::Forbidden(url.clone()))
    };
    let (status, text) = match result {
        Ok(text) => (200, text),
        Err(FetchError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            (404, String::new())
        }
        Err(error) => {
            return Err(JsNativeError::typ()
                .with_message(format!("Failed to fetch {url}: {error}"))
                .into());
        }
    };

    Ok(JsArray::from_iter(
        [
            JsValue::from(status),
            JsString::from(url.as_str()).into(),
            JsString::from(text).into(),
        ],
        context,
    )
    .into())
}

/// wisp: `__blitz_fetch_begin(url)`: start a fetch that answers later. Returns its id, or
/// `null` when the document's fetcher only fetches synchronously (the bootstrap then uses
/// `__blitz_fetch_sync`). Throws a `TypeError` for a URL the document may not load.
pub(super) fn fetch_begin(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let input = args
        .first()
        .unwrap_or(&JsValue::undefined())
        .to_string(context)?
        .to_std_string_lossy();
    let (base_url, fetcher) = {
        let state = ctx.state.borrow();
        (state.base_url.clone(), state.fetcher.clone())
    };
    let url = match &base_url {
        Some(base) => base.join(&input),
        None => Url::parse(&input),
    }
    .map_err(|_| JsNativeError::typ().with_message(format!("Failed to parse URL from {input}")))?;
    let fetcher =
        fetcher.ok_or_else(|| JsNativeError::typ().with_message("fetch is unavailable"))?;
    if !document_may_load(base_url.as_ref(), &url) {
        return Err(JsNativeError::typ()
            .with_message(format!(
                "Failed to fetch {url}: {}",
                FetchError::Forbidden(url.clone())
            ))
            .into());
    }
    let id = {
        let mut state = ctx.state.borrow_mut();
        state.next_fetch += 1;
        state.next_fetch
    };
    if !fetcher.borrow().begin(id, &url) {
        return Ok(JsValue::null());
    }
    ctx.state.borrow_mut().pending_fetches.insert(id);
    Ok(JsValue::from(id as f64))
}

/// wisp: `__blitz_fetch_settler(fn)`: the bootstrap registers the function that settles a
/// pending `fetch()`: `fn(id, status, url, text, error)`.
pub(super) fn fetch_settler(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    ctx.state.borrow_mut().fetch_settle = args
        .first()
        .and_then(|value| value.as_object())
        .filter(|object| object.is_callable());
    Ok(JsValue::undefined())
}

impl super::ScriptRuntime {
    /// wisp: settle the `fetch()` begun as `id`, then run what was waiting on it.
    pub fn finish_fetch(&mut self, id: u64, answer: Result<crate::fetch::FetchAnswer, String>) {
        let settle = {
            let mut state = self.ctx.state.borrow_mut();
            if !state.pending_fetches.remove(&id) {
                return;
            }
            state.fetch_settle.clone()
        };
        let Some(settle) = settle else { return };
        let args = match answer {
            Ok(answer) => [
                JsValue::from(id as f64),
                JsValue::from(answer.status),
                JsString::from(answer.url.as_str()).into(),
                JsString::from(answer.text).into(),
                JsValue::undefined(),
            ],
            Err(error) => [
                JsValue::from(id as f64),
                JsValue::from(0),
                JsValue::undefined(),
                JsValue::undefined(),
                JsString::from(error).into(),
            ],
        };
        if let Err(error) = settle.call(&JsValue::undefined(), &args, &mut self.context) {
            super::events::report_js_error(&self.ctx, &mut self.context, "fetch", &error);
        }
        self.run_jobs("fetch");
    }
}
