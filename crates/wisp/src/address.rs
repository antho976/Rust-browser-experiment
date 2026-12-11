//! Turning what a person typed, on the command line or in the URL bar, into a URL.

use std::net::IpAddr;
use std::path::Path;

use url::Url;

/// A scheme the browser can load is kept; a path that exists on disk becomes `file:`; a bare
/// host gets `https:`, or `http:` when it is this machine or an IP address.
pub fn from_typed(text: &str) -> Option<Url> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(url) = Url::parse(text)
        && matches!(url.scheme(), "http" | "https" | "file" | "data")
    {
        return Some(url);
    }
    let path = Path::new(text);
    if path.exists()
        && let Ok(absolute) = path.canonicalize()
        && let Ok(url) = Url::from_file_path(absolute)
    {
        return Some(url);
    }
    let secure = Url::parse(&format!("https://{text}")).ok()?;
    let local = match secure.host_str() {
        Some("localhost") => true,
        Some(host) => host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok(),
        None => false,
    };
    if local { Url::parse(&format!("http://{text}")).ok() } else { Some(secure) }
}

#[cfg(test)]
mod tests {
    use super::from_typed;

    fn typed(text: &str) -> String {
        from_typed(text).map(|u| u.to_string()).unwrap_or_default()
    }

    #[test]
    fn schemes_hosts_and_this_machine() {
        assert_eq!(typed("https://example.org/a"), "https://example.org/a");
        assert_eq!(typed(" example.org "), "https://example.org/");
        assert_eq!(typed("example.org/path?q=1"), "https://example.org/path?q=1");
        assert_eq!(typed("localhost:8000/x"), "http://localhost:8000/x");
        assert_eq!(typed("127.0.0.1:8000"), "http://127.0.0.1:8000/");
        assert_eq!(typed("[::1]:8000"), "http://[::1]:8000/");
        assert_eq!(typed(""), "");
    }

    #[test]
    fn a_path_on_disk_is_a_file() {
        let dir = std::env::temp_dir();
        assert!(typed(dir.to_str().unwrap()).starts_with("file:///"));
    }
}
