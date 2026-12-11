//! Synchronous fetching of external script sources (`<script src="...">`)

use std::fmt;

use url::Url;

#[derive(Debug)]
pub enum FetchError {
    UnsupportedScheme(String),
    /// The requesting document is not allowed to load this URL
    /// (see [`document_may_load`])
    Forbidden(Url),
    Io(std::io::Error),
    InvalidData(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedScheme(scheme) => {
                write!(f, "unsupported URL scheme for script: {scheme}")
            }
            Self::Forbidden(url) => write!(f, "not allowed to load {url} from this document"),
            Self::Io(error) => write!(f, "IO error fetching script: {error}"),
            Self::InvalidData(msg) => write!(f, "invalid script data: {msg}"),
        }
    }
}

impl std::error::Error for FetchError {}

/// Trait for synchronously fetching external script sources.
///
/// Scripts are fetched synchronously because the HTML spec requires classic
/// scripts to execute in document order, blocking parsing.
pub trait ScriptFetcher: 'static {
    fn fetch(&self, url: &Url) -> Result<String, FetchError>;

    /// wisp: start fetching `url` for a script's `fetch()` without waiting for it. The
    /// answer is collected later through [`answers`](Self::answers), under the same `id`.
    /// Returning `false` (the default) means "not supported": `fetch()` then falls back to
    /// the blocking [`fetch`](Self::fetch).
    fn begin(&self, _id: u64, _request: &FetchRequest) -> bool {
        false
    }

    /// wisp: a piece of script text the embedder keeps for its own setup code, by name
    /// (`__blitz_part(name)`): code it compiles only when a page first needs it, without the
    /// text sitting in every page's memory until then.
    fn part(&self, _name: &str) -> Option<&'static str> {
        None
    }

    /// wisp: whether a script of `document` may read `url` through the blocking path of
    /// `fetch()`, which hands it the text whatever the server thinks of that. The default
    /// is yes: an embedder with a same-origin rule says no here.
    fn may_read_at_once(&self, _document: Option<&Url>, _url: &Url) -> bool {
        true
    }

    /// wisp: the answers that have arrived since the last call, for fetches
    /// [`begin`](Self::begin) accepted. The document asks on every
    /// [`poll`](blitz_dom::Document::poll), so the embedder only has to get the document
    /// polled when one lands. An `Err` is a request that got no answer at all.
    fn answers(&self) -> Vec<(u64, Result<FetchAnswer, String>)> {
        Vec::new()
    }
}

/// wisp: what a server answered to a script's `fetch()`. An answer with an error status is
/// still an answer (`fetch()` resolves, with `ok` false); only a request that got no answer
/// at all rejects.
#[derive(Debug, Clone)]
pub struct FetchAnswer {
    pub status: u16,
    /// The words after the status, such as `Not Found`.
    pub status_text: String,
    /// The address after redirects.
    pub url: Url,
    /// The response's headers, names in lower case.
    pub headers: Vec<(String, String)>,
    pub text: String,
}

/// wisp: what a script's `fetch()` asks for.
#[derive(Debug, Clone)]
pub struct FetchRequest {
    pub url: Url,
    /// In upper case: `GET`, `POST`.
    pub method: String,
    pub headers: Vec<(String, String)>,
    /// The bytes to send: a string's as UTF-8, a buffer's as they are.
    pub body: Option<Vec<u8>>,
    /// The document that asks, for the embedder to decide what one origin may read of another.
    pub document: Option<Url>,
    /// The answer is a script the page added, to be run and never read by the page: the
    /// embedder fetches it whatever its origin says about reading.
    pub script: bool,
}

/// Whether a document at `document_url` may load `url` (via `<script src>`,
/// `import` or `fetch()`). `file:` URLs may only be loaded by `file:` documents,
/// so that remote pages cannot read local files.
pub fn document_may_load(document_url: Option<&Url>, url: &Url) -> bool {
    url.scheme() != "file"
        || document_url.is_some_and(|document_url| document_url.scheme() == "file")
}

/// The default [`ScriptFetcher`]: supports `file:` and `data:` URLs.
pub struct DefaultScriptFetcher;

impl ScriptFetcher for DefaultScriptFetcher {
    fn fetch(&self, url: &Url) -> Result<String, FetchError> {
        match url.scheme() {
            "file" => {
                let path = url
                    .to_file_path()
                    .map_err(|_| FetchError::InvalidData(format!("invalid file URL: {url}")))?;
                std::fs::read_to_string(path).map_err(FetchError::Io)
            }
            "data" => {
                let data_url = data_url::DataUrl::process(url.as_str())
                    .map_err(|err| FetchError::InvalidData(format!("{err:?}")))?;
                let (bytes, _) = data_url
                    .decode_to_vec()
                    .map_err(|err| FetchError::InvalidData(format!("{err:?}")))?;
                String::from_utf8(bytes).map_err(|err| FetchError::InvalidData(format!("{err:?}")))
            }
            scheme => Err(FetchError::UnsupportedScheme(scheme.to_string())),
        }
    }
}
