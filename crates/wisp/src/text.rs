//! Turning a page's bytes into text.

use std::borrow::Cow;

use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};

/// Decode a page as a browser would with no `Content-Type` header to go by: a byte-order mark
/// decides, then a `<meta charset>` in the first kilobyte, then UTF-8 if the bytes are valid
/// UTF-8, then windows-1252, which is what the web's unlabelled legacy pages are.
pub fn decode(bytes: &[u8]) -> Cow<'_, str> {
    if let Some((encoding, _)) = Encoding::for_bom(bytes) {
        return encoding.decode_with_bom_removal(bytes).0;
    }
    if let Some(encoding) = declared(&bytes[..bytes.len().min(1024)]) {
        return encoding.decode_without_bom_handling(bytes).0;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Cow::Borrowed(text),
        Err(_) => WINDOWS_1252.decode_without_bom_handling(bytes).0,
    }
}

/// The encoding a `<meta charset=...>` or `<meta ... content="...; charset=...">` names.
fn declared(head: &[u8]) -> Option<&'static Encoding> {
    let lower = head.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = find(&lower[from..], b"charset") {
        let mut rest = &lower[from + at + b"charset".len()..];
        from += at + b"charset".len();
        rest = rest.trim_ascii_start();
        let Some(value) = rest.strip_prefix(b"=") else { continue };
        let value = value.trim_ascii_start();
        let value = value.strip_prefix(b"\"").or_else(|| value.strip_prefix(b"'")).unwrap_or(value);
        let end = value
            .iter()
            .position(|b| matches!(b, b'"' | b'\'' | b';' | b'>' | b'/') || b.is_ascii_whitespace())
            .unwrap_or(value.len());
        if let Some(encoding) = Encoding::for_label(&value[..end]) {
            // A page cannot be read far enough to find this tag in UTF-16, whatever it claims.
            let honest = encoding != encoding_rs::UTF_16LE && encoding != encoding_rs::UTF_16BE;
            return Some(if honest { encoding } else { UTF_8 });
        }
    }
    None
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn utf8_is_read_as_it_is() {
        assert_eq!(decode("<p>caf\u{e9} \u{2603}</p>".as_bytes()), "<p>caf\u{e9} \u{2603}</p>");
    }

    #[test]
    fn a_meta_tag_names_the_encoding() {
        let page = b"<meta charset=\"iso-8859-1\"><p>caf\xe9</p>";
        assert!(decode(page).ends_with("<p>caf\u{e9}</p>"));
        let page = b"<meta http-equiv='Content-Type' content='text/html; charset=Shift_JIS'><p>\x93\xfa\x96\x7b</p>";
        assert!(decode(page).ends_with("<p>\u{65e5}\u{672c}</p>"));
    }

    #[test]
    fn unlabelled_legacy_bytes_are_windows_1252() {
        assert_eq!(decode(b"<p>caf\xe9 \x93quoted\x94</p>"), "<p>caf\u{e9} \u{201c}quoted\u{201d}</p>");
    }

    #[test]
    fn a_byte_order_mark_wins() {
        let page = b"\xff\xfe<\x00p\x00>\x00";
        assert_eq!(decode(page), "<p>");
        assert_eq!(decode(b"\xef\xbb\xbf<p>"), "<p>");
    }
}
