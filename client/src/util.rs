use crate::translate::{tr, tr_key, tr_n};
use gpui_kit::{ImageFormat, Pixels, SharedString, Size, px, size};
use image::metadata::Orientation;
use image::{ImageDecoder, ImageReader};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use protocol::{MAX_POSTER_SIZE, MediaAttachment, Pubkey};
use std::io::Cursor;
use std::ops::Range;

/// Attachments up to this size are downloaded without the user asking.
pub const AUTO_FETCH_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// Length of a hex pubkey.
const PUBKEY_HEX_LEN: usize = 2 * Pubkey::LEN;

pub fn is_image(mime_type: &str) -> bool {
    mime_type.starts_with("image/")
}

/// The pictures of `media` downloaded without the user asking, by ticket, each with the
/// most bytes it may have: images up to `AUTO_FETCH_MAX_BYTES` and videos' posters.
pub fn auto_loaded_pictures(media: &[MediaAttachment]) -> impl Iterator<Item = (String, u64)> {
    media
        .iter()
        .filter_map(|attachment| match &attachment.poster {
            Some(poster) => Some((poster.ticket.clone(), MAX_POSTER_SIZE)),
            None => (is_image(&attachment.mime_type) && attachment.size <= AUTO_FETCH_MAX_BYTES)
                .then(|| (attachment.ticket.clone(), AUTO_FETCH_MAX_BYTES)),
        })
}

/// The format of an encoded image and its size in pixels as GPUI draws it, read from its
/// headers; `None` unless GPUI can decode the format. The size accounts for an EXIF
/// orientation that turns the image by 90 degrees, which GPUI applies when it decodes.
pub fn probe_image(bytes: &[u8]) -> Option<(ImageFormat, Size<u32>)> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let format = match reader.format()? {
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::WebP => ImageFormat::Webp,
        image::ImageFormat::Gif => ImageFormat::Gif,
        image::ImageFormat::Bmp => ImageFormat::Bmp,
        image::ImageFormat::Tiff => ImageFormat::Tiff,
        image::ImageFormat::Ico => ImageFormat::Ico,
        image::ImageFormat::Pnm => ImageFormat::Pnm,
        _ => return None,
    };
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let turned = matches!(
        decoder.orientation().ok()?,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    );
    let size = if turned {
        size(height, width)
    } else {
        size(width, height)
    };
    Some((format, size))
}

/// The largest size with the aspect ratio of `natural` that fits in `max` and is no larger
/// than `natural`.
pub fn fit(natural: Size<u32>, max: Size<Pixels>) -> Size<Pixels> {
    let (width, height) = (natural.width as f32, natural.height as f32);
    let (max_width, max_height) = (max.width.as_f32(), max.height.as_f32());
    if width <= max_width && height <= max_height {
        size(px(width), px(height))
    } else if max_width / width <= max_height / height {
        size(max.width, px(height * max_width / width))
    } else {
        size(px(width * max_height / height), max.height)
    }
}

/// A unit of `age`.
struct AgeUnit {
    /// Length in milliseconds.
    ms: u64,
    /// The text for a count of units ago.
    ago: fn(u64) -> SharedString,
    /// The text for a count of units ahead.
    ahead: fn(u64) -> SharedString,
    /// The texts for one unit ago and one unit ahead, if not those of `ago` and `ahead`.
    one: Option<(&'static str, &'static str)>,
}

impl AgeUnit {
    const fn new(
        ms: u64,
        ago: fn(u64) -> SharedString,
        ahead: fn(u64) -> SharedString,
        one: Option<(&'static str, &'static str)>,
    ) -> Self {
        Self {
            ms,
            ago,
            ahead,
            one,
        }
    }
}

/// The units of `age`, largest first, with the texts of
/// `Intl.RelativeTimeFormat("en-US", { numeric: "auto" })`.
const AGE_UNITS: [AgeUnit; 7] = [
    AgeUnit::new(
        365 * 86_400_000,
        |n| tr_n!("{n} year ago", "{n} years ago", n = n),
        |n| tr_n!("in {n} year", "in {n} years", n = n),
        Some((tr_key!("last year"), tr_key!("next year"))),
    ),
    AgeUnit::new(
        30 * 86_400_000,
        |n| tr_n!("{n} month ago", "{n} months ago", n = n),
        |n| tr_n!("in {n} month", "in {n} months", n = n),
        Some((tr_key!("last month"), tr_key!("next month"))),
    ),
    AgeUnit::new(
        7 * 86_400_000,
        |n| tr_n!("{n} week ago", "{n} weeks ago", n = n),
        |n| tr_n!("in {n} week", "in {n} weeks", n = n),
        Some((tr_key!("last week"), tr_key!("next week"))),
    ),
    AgeUnit::new(
        86_400_000,
        |n| tr_n!("{n} day ago", "{n} days ago", n = n),
        |n| tr_n!("in {n} day", "in {n} days", n = n),
        Some((tr_key!("yesterday"), tr_key!("tomorrow"))),
    ),
    AgeUnit::new(
        3_600_000,
        |n| tr_n!("{n} hour ago", "{n} hours ago", n = n),
        |n| tr_n!("in {n} hour", "in {n} hours", n = n),
        None,
    ),
    AgeUnit::new(
        60_000,
        |n| tr_n!("{n} minute ago", "{n} minutes ago", n = n),
        |n| tr_n!("in {n} minute", "in {n} minutes", n = n),
        None,
    ),
    AgeUnit::new(
        1_000,
        |n| tr_n!("{n} second ago", "{n} seconds ago", n = n),
        |n| tr_n!("in {n} second", "in {n} seconds", n = n),
        None,
    ),
];

/// Age of a Unix-millisecond timestamp at `now_ms`, in the largest unit not longer than
/// the distance between the two: `now`, `5 seconds ago`, `1 hour ago`, `yesterday`, `last
/// week`, `in 2 minutes`, `next year`. Also the Unix-millisecond time at which that text
/// changes next.
pub fn age(timestamp_ms: u64, now_ms: u64) -> (String, u64) {
    let past = now_ms >= timestamp_ms;
    let distance = now_ms.abs_diff(timestamp_ms);
    let unit = AGE_UNITS
        .iter()
        .position(|unit| distance >= unit.ms)
        .unwrap_or(AGE_UNITS.len() - 1);
    let AgeUnit {
        ms: unit_ms,
        ago,
        ahead,
        one,
    } = AGE_UNITS[unit];
    let count = distance / unit_ms;
    let text = match (count, one) {
        (0, _) => tr!("now"),
        (1, Some((one_ago, one_ahead))) => {
            crate::translate::text(if past { one_ago } else { one_ahead })
        }
        _ if past => ago(count),
        _ => ahead(count),
    };
    let changes_at = if past || count == 0 {
        // The count goes up by one, or the distance reaches the next larger unit.
        let next_count = (count + 1).saturating_mul(unit_ms);
        let next_unit = unit
            .checked_sub(1)
            .map_or(u64::MAX, |larger| AGE_UNITS[larger].ms);
        timestamp_ms.saturating_add(next_count.min(next_unit))
    } else {
        // The distance goes below `count` units.
        timestamp_ms - count * unit_ms + 1
    };
    (text.to_string(), changes_at)
}

/// A Unix-millisecond timestamp's date and time in `tz`, as `toLocaleString` formats it
/// in en-US: `12/6/2026, 3:13:20 PM`.
pub fn date_time(timestamp_ms: u64, tz: &TimeZone) -> String {
    zoned(timestamp_ms, tz)
        .strftime("%-m/%-d/%Y, %-I:%M:%S %p")
        .to_string()
}

fn zoned(timestamp_ms: u64, tz: &TimeZone) -> ZonedDateTime {
    let ms = i64::try_from(timestamp_ms).unwrap_or(i64::MAX);
    Timestamp::from_millisecond(ms)
        .unwrap_or(Timestamp::MAX)
        .to_zoned_datetime(tz.clone())
}

/// The day of a Unix-millisecond timestamp in `tz`.
pub fn local_date(timestamp_ms: u64, tz: &TimeZone) -> Date {
    zoned(timestamp_ms, tz).date()
}

/// The time of day of a Unix-millisecond timestamp in `tz`, on a 24-hour clock: `09:05`.
pub fn clock_time(timestamp_ms: u64, tz: &TimeZone) -> String {
    zoned(timestamp_ms, tz).strftime("%H:%M").to_string()
}

/// A day divider label: `Today`, `Yesterday`, `Mar 5`, or `Mar 5, 2024` outside the
/// current year.
pub fn day_label(date: Date, today: Date) -> String {
    if date == today {
        tr!("Today").to_string()
    } else if today.yesterday().is_ok_and(|yesterday| yesterday == date) {
        tr!("Yesterday").to_string()
    } else if date.year() == today.year() {
        date.strftime("%b %-d").to_string()
    } else {
        date.strftime("%b %-d, %Y").to_string()
    }
}

/// Most characters of a suggested file name.
const MAX_FILENAME_CHARS: usize = 128;
/// Most characters of an extension kept when a file name is shortened.
const MAX_EXTENSION_CHARS: usize = 16;

/// A file name to suggest when saving an attachment named `name` by its sender: the last
/// path component without control or bidirectional formatting characters, with characters
/// that Windows forbids replaced, without leading dots or spaces or trailing ones, and at
/// most `MAX_FILENAME_CHARS` characters, keeping a short extension.
pub fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let control_or_bidi = |c: char| matches!(c as u32, 0..=0x1f | 0x7f..=0x9f | 0x200e | 0x200f | 0x202a..=0x202e | 0x2066..=0x2069);
    let cleaned: String = base
        .chars()
        .filter(|&c| !control_or_bidi(c))
        .map(|c| if "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    let edge = |c: char| c == '.' || c.is_whitespace();
    let cleaned = cleaned.trim_start_matches(edge).trim_end_matches(edge);
    let chars: Vec<char> = cleaned.chars().collect();
    if chars.is_empty() {
        return "download".to_string();
    }
    if chars.len() <= MAX_FILENAME_CHARS {
        return cleaned.to_string();
    }
    let extension = match chars.iter().rposition(|&c| c == '.') {
        Some(dot) if dot > 0 && chars.len() - dot <= MAX_EXTENSION_CHARS => &chars[dot..],
        _ => &[][..],
    };
    chars[..MAX_FILENAME_CHARS - extension.len()]
        .iter()
        .chain(extension)
        .collect()
}

/// The first `max_chars` characters of `text`, with `...` when it is longer.
pub fn preview(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_string(),
    }
}

pub fn format_size(bytes: u64) -> String {
    /// The units after bytes: KB, MB and GB.
    const LARGER_UNITS: usize = 3;
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < LARGER_UNITS {
        value /= 1024.0;
        unit += 1;
    }
    let scaled = format!("{value:.1}");
    match unit {
        0 => tr!("{size} B", size = bytes),
        1 => tr!("{size} KB", size = scaled),
        2 => tr!("{size} MB", size = scaled),
        _ => tr!("{size} GB", size = scaled),
    }
    .to_string()
}

/// A mention in post text: the byte range of `@<pubkey>` and the pubkey.
pub struct Mention {
    pub range: Range<usize>,
    pub pubkey: Pubkey,
}

/// The mentions in `text`: `@` followed by exactly 64 hex digits, as
/// `protocol::parse_mentions` reads them.
pub fn mentions(text: &str) -> Vec<Mention> {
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
            if end - start == PUBKEY_HEX_LEN
                && let Ok(pubkey) = text[start..end].to_lowercase().parse()
            {
                found.push(Mention {
                    range: i..end,
                    pubkey,
                });
            }
            i = end.max(i + 1);
        } else {
            i += 1;
        }
    }
    found
}

/// The URL scheme of mention links in `body_markdown`: `mention:<pubkey>`.
const MENTION_SCHEME: &str = "mention:";

/// The pubkey a mention link of `body_markdown` points to; `None` for any other URL.
pub fn mention_link_pubkey(url: &str) -> Option<Pubkey> {
    url.strip_prefix(MENTION_SCHEME)?.parse().ok()
}

/// CommonMark (0.31.2) that renders the post or message `text` literally:
/// - ASCII punctuation is backslash-escaped, so it has no Markdown meaning (§2.4);
/// - a line break inside a paragraph is a backslash hard break (§6.7) and an empty line
///   separates paragraphs;
/// - leading spaces and tabs are dropped, so a line cannot open an indented code block
///   (§4.4); a paragraph drops them anyway (§4.8);
/// - `http://` and `https://` URLs are autolinks (§6.5), with trailing sentence
///   punctuation left outside;
/// - a mention becomes a link to `mention:<pubkey>` labelled `@` and the name `name_of`
///   gives.
pub fn body_markdown(text: &str, name_of: impl Fn(&Pubkey) -> String) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::with_capacity(text.len() * 2);
    let blank = |line: &str| line.trim().is_empty();
    for (ix, line) in lines.iter().enumerate() {
        if !blank(line) {
            push_line(&mut out, line.trim_start_matches([' ', '\t']), &name_of);
        }
        if let Some(next) = lines.get(ix + 1) {
            if !blank(line) && !blank(next) {
                out.push('\\');
            }
            out.push('\n');
        }
    }
    out
}

fn push_escaped(out: &mut String, text: &str) {
    for ch in text.chars() {
        if ch.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(ch);
    }
}

/// The length of the `http://` or `https://` URL at the start of `text`, without the
/// sentence punctuation that may follow it, or `None` if `text` does not start with one.
fn url_len(text: &str) -> Option<usize> {
    if !(text.starts_with("https://") || text.starts_with("http://")) {
        return None;
    }
    let end = text
        .find(|c: char| c.is_whitespace() || c.is_control() || c == '<' || c == '>')
        .unwrap_or(text.len());
    let url = text[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '\'', '"']);
    (url.len() > "https://".len()).then_some(url.len())
}

fn push_line(out: &mut String, line: &str, name_of: &impl Fn(&Pubkey) -> String) {
    let mentions = mentions(line);
    let mut mentions = mentions.iter().peekable();
    let mut plain_start = 0;
    let mut i = 0;
    while i < line.len() {
        if let Some(mention) = mentions.next_if(|m| m.range.start == i) {
            push_escaped(out, &line[plain_start..i]);
            out.push_str("[@");
            push_escaped(out, &name_of(&mention.pubkey));
            out.push_str("](");
            out.push_str(MENTION_SCHEME);
            out.push_str(&mention.pubkey.to_string());
            out.push(')');
            i = mention.range.end;
            plain_start = i;
            continue;
        }
        let at_word_start = line[..i]
            .chars()
            .next_back()
            .is_none_or(char::is_whitespace);
        if at_word_start && let Some(len) = url_len(&line[i..]) {
            push_escaped(out, &line[plain_start..i]);
            out.push('<');
            out.push_str(&line[i..i + len]);
            out.push('>');
            i += len;
            plain_start = i;
            continue;
        }
        i += line[i..].chars().next().map_or(1, char::len_utf8);
    }
    push_escaped(out, &line[plain_start..]);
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

    /// The texts are those of `Intl.RelativeTimeFormat("en-US", { numeric: "auto" })`.
    /// Each changes when its count does, or at the next larger unit.
    #[test]
    fn ages_change_when_their_count_does() {
        const S: u64 = 1_000;
        const M: u64 = 60 * S;
        const H: u64 = 60 * M;
        const D: u64 = 24 * H;
        let t = 1_700_000_000_000;
        let past = [
            (0, "now", S),
            (999, "now", S),
            (S, "1 second ago", 2 * S),
            (30_400, "30 seconds ago", 31 * S),
            (M - 1, "59 seconds ago", M),
            (M, "1 minute ago", 2 * M),
            (2 * M, "2 minutes ago", 3 * M),
            (H - 1, "59 minutes ago", H),
            (H, "1 hour ago", 2 * H),
            (7_300_000, "2 hours ago", 3 * H),
            (D - 1, "23 hours ago", D),
            (D, "yesterday", 2 * D),
            (2 * D, "2 days ago", 3 * D),
            (7 * D - 1, "6 days ago", 7 * D),
            (7 * D, "last week", 14 * D),
            (14 * D, "2 weeks ago", 21 * D),
            // 4 weeks is followed by 1 month, at 30 days, not by 5 weeks.
            (28 * D, "4 weeks ago", 30 * D),
            (30 * D - 1, "4 weeks ago", 30 * D),
            (30 * D, "last month", 60 * D),
            (60 * D, "2 months ago", 90 * D),
            // 12 months is followed by 1 year, at 365 days.
            (365 * D - 1, "12 months ago", 365 * D),
            (365 * D, "last year", 730 * D),
            (730 * D, "2 years ago", 1095 * D),
        ];
        for (elapsed, text, changes_after) in past {
            assert_eq!(
                age(t, t + elapsed),
                (text.to_string(), t + changes_after),
                "{elapsed} ms ago"
            );
        }
        // A timestamp ahead of now: the text changes when the distance goes below its
        // count of units, and `now` changes a second after the timestamp.
        let ahead = [
            (999, "now", t + S),
            (S, "in 1 second", t - S + 1),
            (5 * S, "in 5 seconds", t - 5 * S + 1),
            (M - 1, "in 59 seconds", t - 59 * S + 1),
            (M, "in 1 minute", t - M + 1),
            (H, "in 1 hour", t - H + 1),
            (D, "tomorrow", t - D + 1),
            (2 * D, "in 2 days", t - 2 * D + 1),
            (7 * D, "next week", t - 7 * D + 1),
            (30 * D, "next month", t - 30 * D + 1),
            (365 * D, "next year", t - 365 * D + 1),
        ];
        for (distance, text, changes_at) in ahead {
            assert_eq!(
                age(t, t - distance),
                (text.to_string(), changes_at),
                "{distance} ms ahead"
            );
        }
        assert_eq!(age(0, u64::MAX).1, u64::MAX);
        assert_eq!(
            age(u64::MAX, 0).0,
            format!("in {} years", u64::MAX / (365 * D))
        );
    }

    /// The texts are those of `toLocaleString` in en-US.
    #[test]
    fn date_times_are_month_day_year_and_12_hour_time() {
        let utc = TimeZone::UTC;
        assert_eq!(date_time(1_796_614_763_000, &utc), "12/7/2026, 3:39:23 AM");
        assert_eq!(date_time(1_796_570_000_000, &utc), "12/6/2026, 3:13:20 PM");
        assert_eq!(date_time(1_796_515_200_000, &utc), "12/6/2026, 12:00:00 AM");
        assert_eq!(date_time(1_796_558_400_000, &utc), "12/6/2026, 12:00:00 PM");
        assert_eq!(date_time(946_684_800_000, &utc), "1/1/2000, 12:00:00 AM");
        let cet = TimeZone::fixed(jiff::tz::offset(1));
        assert_eq!(date_time(1_796_570_000_000, &cet), "12/6/2026, 4:13:20 PM");
    }

    #[test]
    fn mentions_require_exactly_64_hex_digits() {
        let text = format!("hi @{PK} and @{PK}0 and @abc");
        let found = mentions(&text);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].pubkey.to_string(), PK);
        assert_eq!(&text[found[0].range.clone()], format!("@{PK}"));
    }

    #[test]
    fn body_markdown_escapes_breaks_and_links() {
        let text = format!("# hi *you*\n  1. x\n\nsee https://a.b/c_d. @{PK}!");
        assert_eq!(
            body_markdown(&text, |_| "Al_ice".into()),
            format!(
                "\\# hi \\*you\\*\\\n1\\. x\n\nsee <https://a.b/c_d>\\. \
                 [@Al\\_ice](mention:{PK})\\!"
            )
        );
    }

    #[test]
    fn mention_links_name_the_pubkey() {
        assert_eq!(
            mention_link_pubkey(&format!("mention:{PK}")),
            PK.parse().ok()
        );
        assert_eq!(mention_link_pubkey("https://example.com"), None);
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
    fn probe_image_reads_the_format_and_size_from_the_bytes() {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, 3, 2);
        encoder.set_color(png::ColorType::Rgb);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[0; 18])
            .unwrap();
        assert_eq!(probe_image(&png), Some((ImageFormat::Png, size(3, 2))));
        assert_eq!(probe_image(&png[..8]), None);
        assert_eq!(probe_image(b"<svg></svg>"), None);
        assert_eq!(probe_image(b"text"), None);
    }

    #[test]
    fn probe_image_swaps_the_size_of_a_jpeg_turned_by_exif() {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(&[0; 3 * 16 * 8], 16, 8, image::ExtendedColorType::Rgb8)
            .unwrap();
        assert_eq!(probe_image(&jpeg), Some((ImageFormat::Jpeg, size(16, 8))));
        // An APP1 segment with a big-endian TIFF IFD holding Orientation (0x0112) = 6.
        let exif: &[u8] = b"\xFF\xE1\x00\x22Exif\0\0MM\0\x2A\0\0\0\x08\0\x01\
                            \x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        jpeg.splice(2..2, exif.iter().copied());
        assert_eq!(probe_image(&jpeg), Some((ImageFormat::Jpeg, size(8, 16))));
    }

    #[test]
    fn fit_keeps_the_aspect_ratio_and_never_enlarges() {
        let max = size(px(480.), px(360.));
        assert_eq!(fit(size(900, 600), max), size(px(480.), px(320.)));
        assert_eq!(fit(size(400, 1000), max), size(px(144.), px(360.)));
        assert_eq!(fit(size(100, 50), max), size(px(100.), px(50.)));
    }

    #[test]
    fn message_times_are_local_and_days_are_named_relative_to_today() {
        let tz = TimeZone::fixed(jiff::tz::offset(2));
        let ms: Timestamp = "2024-03-05T22:30:00Z".parse().unwrap();
        let ms = ms.as_millisecond() as u64;
        assert_eq!(clock_time(ms, &tz), "00:30");
        let day = local_date(ms, &tz);
        assert_eq!(day, jiff::civil::date(2024, 3, 6));
        assert_eq!(day_label(day, day), "Today");
        assert_eq!(day_label(day, jiff::civil::date(2024, 3, 7)), "Yesterday");
        assert_eq!(day_label(day, jiff::civil::date(2024, 12, 31)), "Mar 6");
        assert_eq!(day_label(day, jiff::civil::date(2025, 1, 1)), "Mar 6, 2024");
    }

    #[test]
    fn previews_cut_on_characters() {
        assert_eq!(preview("short", 10), "short");
        assert_eq!(preview("caf\u{e9} au lait", 4), "caf\u{e9}...");
        assert_eq!(preview("", 3), "");
    }

    #[test]
    fn file_names_from_senders_are_made_safe_to_suggest() {
        assert_eq!(sanitize_filename("photo.png"), "photo.png");
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("C:\\Users\\me\\a.txt"), "a.txt");
        assert_eq!(sanitize_filename("a<b>c:d.txt"), "a_b_c_d.txt");
        assert_eq!(sanitize_filename("evil\u{202e}gnp.exe"), "evilgnp.exe");
        assert_eq!(sanitize_filename("  ..hidden. "), "hidden");
        assert_eq!(sanitize_filename("..."), "download");
        assert_eq!(sanitize_filename(""), "download");
        let long = format!("{}.jpeg", "x".repeat(200));
        let short = sanitize_filename(&long);
        assert_eq!(short.chars().count(), MAX_FILENAME_CHARS);
        assert!(short.ends_with("x.jpeg"));
        let no_extension = "y".repeat(200);
        assert_eq!(
            sanitize_filename(&no_extension).chars().count(),
            MAX_FILENAME_CHARS
        );
    }
}
