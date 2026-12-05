use gpui_kit::ImageFormat;
use proscenium_types::now_millis;
use std::ops::Range;

/// Attachments up to this size are downloaded without the user asking, as in the Tauri
/// frontend (`AUTO_FETCH_MAX_BYTES` in `src/lib/blobs.ts`).
pub const AUTO_FETCH_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// Length of a hex pubkey.
const PUBKEY_HEX_LEN: usize = 64;

pub fn is_image(mime_type: &str) -> bool {
    mime_type.starts_with("image/")
}

/// The format of an image from its MIME type, or else from its first bytes.
pub fn image_format(mime_type: Option<&str>, bytes: &[u8]) -> Option<ImageFormat> {
    if let Some(format) = mime_type.and_then(ImageFormat::from_mime_type) {
        return Some(format);
    }
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some(ImageFormat::Png),
        [0xFF, 0xD8, 0xFF, ..] => Some(ImageFormat::Jpeg),
        [b'G', b'I', b'F', b'8', ..] => Some(ImageFormat::Gif),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some(ImageFormat::Webp),
        [b'B', b'M', ..] => Some(ImageFormat::Bmp),
        _ => None,
    }
}

/// Age of a Unix-millisecond timestamp in the largest whole unit: `45s`, `3m`, `2h`, `5d`.
pub fn relative_time(timestamp_ms: u64) -> String {
    let secs = now_millis().saturating_sub(timestamp_ms) / 1000;
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// A mention in post text: the byte range of `@<pubkey>` and the pubkey.
pub struct Mention<'a> {
    pub range: Range<usize>,
    pub pubkey: &'a str,
}

/// The mentions in `text`: `@` followed by exactly 64 hex digits, as
/// `proscenium_types::parse_mentions` reads them.
pub fn mentions(text: &str) -> Vec<Mention<'_>> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
                end += 1;
            }
            if end - start == PUBKEY_HEX_LEN {
                found.push(Mention {
                    range: i..end,
                    pubkey: &text[start..end],
                });
            }
            i = end.max(i + 1);
        } else {
            i += 1;
        }
    }
    found
}

/// Replace each mention in `text` with `@` and the name `name_of` gives for its pubkey.
/// Returns the new text and the byte ranges of the replaced mentions in it.
pub fn resolve_mentions(
    text: &str,
    name_of: impl Fn(&str) -> String,
) -> (String, Vec<Range<usize>>) {
    let mut out = String::with_capacity(text.len());
    let mut ranges = Vec::new();
    let mut last = 0;
    for mention in mentions(text) {
        out.push_str(&text[last..mention.range.start]);
        let start = out.len();
        out.push('@');
        out.push_str(&name_of(mention.pubkey));
        ranges.push(start..out.len());
        last = mention.range.end;
    }
    out.push_str(&text[last..]);
    (out, ranges)
}

/// The `@` query being typed at `cursor`: the byte range from the `@` to the cursor and
/// the text after the `@`. The `@` must start the text or follow whitespace, and the query
/// holds no whitespace.
pub fn mention_query(text: &str, cursor: usize) -> Option<(Range<usize>, &str)> {
    let before = text.get(..cursor)?;
    let at = before.rfind('@')?;
    let query = &before[at + 1..];
    if query.len() > PUBKEY_HEX_LEN || query.chars().any(char::is_whitespace) {
        return None;
    }
    if !before[..at]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace)
    {
        return None;
    }
    Some((at..cursor, query))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PK: &str = "afeff39fe7a010b279ab9fb9c1f005e51cf47a0b30d065a4fd8246c5fed59473";

    #[test]
    fn mentions_require_exactly_64_hex_digits() {
        let text = format!("hi @{PK} and @{PK}0 and @abc");
        let found = mentions(&text);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].pubkey, PK);
        assert_eq!(&text[found[0].range.clone()], format!("@{PK}"));
    }

    #[test]
    fn resolve_mentions_reports_ranges_in_the_new_text() {
        let (text, ranges) = resolve_mentions(&format!("hey @{PK}!"), |_| "Alice".into());
        assert_eq!(text, "hey @Alice!");
        assert_eq!(ranges, vec![4..10]);
    }

    #[test]
    fn mention_query_needs_a_word_start_and_no_whitespace() {
        assert_eq!(mention_query("hi @al", 6), Some((3..6, "al")));
        assert_eq!(mention_query("@", 1), Some((0..1, "")));
        assert_eq!(mention_query("mail@host", 9), None);
        assert_eq!(mention_query("hi @al ice", 10), None);
        assert_eq!(mention_query("hi @al", 2), None);
    }

    #[test]
    fn image_format_falls_back_to_magic_bytes() {
        assert_eq!(image_format(None, b"\x89PNG\r\n"), Some(ImageFormat::Png));
        assert_eq!(
            image_format(Some("image/jpg"), b""),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(image_format(None, b"text"), None);
    }
}
