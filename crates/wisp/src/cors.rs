//! What a page's scripts may ask of the network and what they may read of the answer: the
//! same-origin rule, with CORS as the way a server lifts it.
//!
//! A page reads freely from where it came from. From anywhere else it reads only what that
//! server says its origin may read (`Access-Control-Allow-Origin`), and a request a plain
//! form could not have made (another method, a header of its own, a JSON body) is asked
//! about first with a preflight. Without this any page could read the owner's router, or a
//! service on this machine, through `fetch()`.

use blitz_net::Provider;
use blitz_traits::net::http::header::{HeaderName, HeaderValue};
use blitz_traits::net::{Body, Bytes, HeaderMap, Method, Request};
use blitz_vibey_script::{FetchAnswer, FetchRequest};
use url::Url;

/// The origin as an `Origin` header spells it. A page from a file has none to speak of.
fn origin_of(url: &Url) -> String {
    match url.scheme() {
        "http" | "https" => url.origin().ascii_serialization(),
        _ => "null".to_string(),
    }
}

/// Headers a script may not set: the browser's own to send.
fn forbidden(name: &str) -> bool {
    const OURS: [&str; 20] = [
        "accept-charset", "accept-encoding", "access-control-request-headers",
        "access-control-request-method", "connection", "content-length", "cookie", "cookie2",
        "date", "dnt", "expect", "host", "keep-alive", "origin", "referer", "te", "trailer",
        "transfer-encoding", "upgrade", "via",
    ];
    OURS.contains(&name) || name == "user-agent" || name.starts_with("proxy-") || name.starts_with("sec-")
}

/// A header a form could have sent, which needs no preflight.
fn plain_header(name: &str, value: &str) -> bool {
    match name {
        "accept" | "accept-language" | "content-language" => true,
        "content-type" => {
            let kind = value.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
            matches!(kind.as_str(), "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain")
        }
        _ => false,
    }
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
}

/// Whether an answer with these headers may be read by a page of `origin`. A request to
/// another origin is sent without the person's cookies, so `*` is enough.
fn readable(origin: &str, headers: &[(String, String)]) -> bool {
    header(headers, "access-control-allow-origin").is_some_and(|allowed| {
        let allowed = allowed.trim();
        allowed == "*" || allowed == origin
    })
}

fn lists(headers: &[(String, String)], name: &str, wanted: &str) -> bool {
    header(headers, name).is_some_and(|list| {
        list.split(',').map(str::trim).any(|item| item == "*" || item.eq_ignore_ascii_case(wanted))
    })
}

/// Whether a preflight's answer lets the real request go.
fn permitted(origin: &str, method: &str, asked: &[String], status: u16, headers: &[(String, String)]) -> bool {
    (200..300).contains(&status)
        && readable(origin, headers)
        && (matches!(method, "GET" | "HEAD" | "POST") || lists(headers, "access-control-allow-methods", method))
        && asked.iter().all(|name| lists(headers, "access-control-allow-headers", name))
}

/// Whether a script of `document` may be handed the text at `url` with nobody asked: the
/// blocking path, which is how a file is read and how a request is made while the page waits.
/// A page reads its own origin. A page from a file reads files beside it or below, not the
/// rest of the disk: one saved from the web and opened must not be able to read a key file
/// and send it away.
pub fn may_read_at_once(document: Option<&Url>, url: &Url) -> bool {
    match url.scheme() {
        "data" | "blob" => true,
        "file" => {
            let Some(folder) = document.filter(|document| document.scheme() == "file").and_then(|document| document.join(".").ok())
            else {
                return false;
            };
            url.path().starts_with(folder.path())
        }
        "http" | "https" => document.is_some_and(|document| origin_of(document) == origin_of(url)),
        _ => false,
    }
}

/// Carry out a script's request under those rules. With `WISP_JS_LOG`, say what was asked
/// and what came of it: a page that shows "could not load" has usually been refused here.
pub async fn ask(provider: &Provider, request: FetchRequest) -> Result<FetchAnswer, String> {
    static TOLD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*TOLD.get_or_init(|| std::env::var_os("WISP_JS_LOG").is_some()) {
        return answer(provider, request).await;
    }
    let asked = format!("{} {}", request.method, request.url);
    let answer = answer(provider, request).await;
    match &answer {
        Ok(answer) => eprintln!("wisp: js: asked {asked}: {} ({} bytes)", answer.status, answer.text.len()),
        Err(error) => eprintln!("wisp: js: asked {asked}: refused, {error}"),
    }
    answer
}

async fn answer(provider: &Provider, request: FetchRequest) -> Result<FetchAnswer, String> {
    let FetchRequest { url, method, headers, body, document, script } = request;
    if matches!(method.as_str(), "CONNECT" | "TRACE" | "TRACK") {
        return Err(format!("{method} is not a method a page may use"));
    }
    let verb = Method::from_bytes(method.as_bytes()).map_err(|_| format!("{method:?} is not a method"))?;
    let origin = document.as_ref().map_or_else(|| "null".to_string(), origin_of);
    let same = |url: &Url| origin != "null" && origin_of(url) == origin;
    let headers: Vec<(String, String)> = headers
        .into_iter()
        .map(|(name, value)| (name.to_ascii_lowercase(), value))
        .filter(|(name, _)| !forbidden(name))
        .collect();

    if !same(&url) {
        let mut asked: Vec<String> =
            headers.iter().filter(|(name, value)| !plain_header(name, value)).map(|(name, _)| name.clone()).collect();
        asked.sort();
        asked.dedup();
        if !matches!(method.as_str(), "GET" | "HEAD" | "POST") || !asked.is_empty() {
            let mut preflight = Request::get(url.clone());
            preflight.method = Method::OPTIONS;
            let mut say = |name: &'static str, value: &str| -> Result<(), String> {
                let value = HeaderValue::from_str(value).map_err(|_| format!("a header that cannot be sent: {name}"))?;
                preflight.headers.insert(name, value);
                Ok(())
            };
            say("origin", &origin)?;
            say("access-control-request-method", &method)?;
            if !asked.is_empty() {
                say("access-control-request-headers", &asked.join(","))?;
            }
            let answer = provider.ask(preflight, false).await.map_err(|error| error.to_string())?;
            if !permitted(&origin, &method, &asked, answer.status, &answer.headers) {
                return Err(format!("{} does not let a page from {origin} ask this of it", origin_of(&url)));
            }
        }
    }

    let mut map = HeaderMap::new();
    let mut content_type = None;
    for (name, value) in &headers {
        if name == "content-type" {
            content_type = Some(value.clone());
            continue;
        }
        let (Ok(name), Ok(value)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(value)) else {
            return Err(format!("a header that cannot be sent: {name}"));
        };
        map.append(name, value);
    }
    if (!same(&url) || !matches!(method.as_str(), "GET" | "HEAD"))
        && let Ok(value) = HeaderValue::from_str(&origin)
    {
        map.insert("origin", value);
    }
    let body = match body {
        // The type of a body of text was named by the script side when the page named none;
        // bytes go without one, as a browser sends them.
        Some(bytes) => Body::Bytes(Bytes::from(bytes)),
        None => Body::Empty,
    };
    let mut request = Request::get(url.clone());
    (request.method, request.content_type, request.headers, request.body) = (verb, content_type, map, body);
    let known = same(&url);
    let simple = matches!(method.as_str(), "GET" | "HEAD");
    let again = (request.method.clone(), request.headers.clone());
    let mut answer = provider.ask(request, known).await.map_err(|error| error.to_string())?;
    // Where the answer came from, after redirects, is what decides who may read it.
    let mut landed = Url::parse(&answer.url).unwrap_or(url);
    if known && !same(&landed) {
        // The page's own server sent the request on to another one, and the person's cookies
        // for that one went with it. Ask that one again as a stranger, or not at all.
        if !simple {
            return Err(format!("sent on to {}, which a page from {origin} may not write to this way", origin_of(&landed)));
        }
        let (method, headers) = again;
        let mut request = Request::get(landed.clone());
        (request.method, request.headers) = (method, headers);
        answer = provider.ask(request, false).await.map_err(|error| error.to_string())?;
        landed = Url::parse(&answer.url).unwrap_or(landed);
    }
    // A script the page added is run, not read: any origin may be the source of one.
    if !script && !same(&landed) && !readable(&origin, &answer.headers) {
        return Err(format!("{} does not let a page from {origin} read this", origin_of(&landed)));
    }
    Ok(FetchAnswer {
        status: answer.status,
        status_text: answer.status_text,
        url: landed,
        headers: answer.headers,
        text: crate::text::decode(&answer.body).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    #[test]
    fn an_answer_is_read_only_by_an_origin_the_server_names() {
        let page = "https://a.example";
        assert!(readable(page, &headers(&[("Access-Control-Allow-Origin", "*")])));
        assert!(readable(page, &headers(&[("access-control-allow-origin", "https://a.example")])));
        assert!(!readable(page, &headers(&[("access-control-allow-origin", "https://b.example")])));
        assert!(!readable(page, &headers(&[("content-type", "text/html")])));
        // A page from a file is nobody a server can name.
        assert_eq!(origin_of(&Url::parse("file:///tmp/a.html").unwrap()), "null");
        assert_eq!(origin_of(&Url::parse("https://a.example:443/x?y").unwrap()), "https://a.example");
        assert_eq!(origin_of(&Url::parse("http://a.example:8080/x").unwrap()), "http://a.example:8080");
    }

    #[test]
    fn a_preflight_must_allow_the_method_and_every_header_asked_about() {
        let page = "https://a.example";
        let asked = vec!["authorization".to_string(), "content-type".to_string()];
        let yes = headers(&[
            ("access-control-allow-origin", "https://a.example"),
            ("access-control-allow-methods", "GET, PUT"),
            ("access-control-allow-headers", "Authorization, Content-Type"),
        ]);
        assert!(permitted(page, "PUT", &asked, 204, &yes));
        assert!(!permitted(page, "DELETE", &asked, 204, &yes));
        assert!(!permitted(page, "PUT", &asked, 403, &yes));
        assert!(!permitted(page, "PUT", &["x-own".to_string()], 204, &yes));
        assert!(permitted(page, "POST", &[], 200, &headers(&[("access-control-allow-origin", "*")])));
    }

    #[test]
    fn a_page_from_a_file_reads_beside_itself_and_no_further() {
        let url = |text: &str| Url::parse(text).unwrap();
        let page = url("file:///home/someone/saved/page.html");
        assert!(may_read_at_once(Some(&page), &url("file:///home/someone/saved/data.json")));
        assert!(may_read_at_once(Some(&page), &url("file:///home/someone/saved/more/data.json")));
        assert!(!may_read_at_once(Some(&page), &url("file:///home/someone/.ssh/id_ed25519")));
        assert!(!may_read_at_once(Some(&page), &url("file:///home/someone/saved/../.ssh/id_ed25519")));
        assert!(!may_read_at_once(Some(&page), &url("file:///home/someone/saved-elsewhere/x")));
        assert!(!may_read_at_once(Some(&page), &url("http://127.0.0.1:8080/")));
        let site = url("https://a.example/app/");
        assert!(may_read_at_once(Some(&site), &url("https://a.example/data")));
        assert!(!may_read_at_once(Some(&site), &url("https://b.example/data")));
        assert!(!may_read_at_once(Some(&site), &url("file:///etc/passwd")));
        assert!(may_read_at_once(None, &url("data:text/plain,hi")));
    }

    #[test]
    fn what_a_form_could_send_needs_no_asking() {
        assert!(plain_header("content-type", "text/plain;charset=UTF-8"));
        assert!(plain_header("accept", "*/*"));
        assert!(!plain_header("content-type", "application/json"));
        assert!(!plain_header("x-requested-with", "XMLHttpRequest"));
        assert!(forbidden("cookie") && forbidden("sec-fetch-mode") && forbidden("user-agent"));
        assert!(!forbidden("authorization"));
    }
}
