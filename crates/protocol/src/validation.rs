use crate::ids::Pubkey;
use crate::signing::compute_post_id;
use crate::types::{Interaction, MediaAttachment, Post, Poster, Profile};
use std::collections::HashSet;
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_POST_CONTENT_LEN: usize = 10_000;
pub const MAX_MEDIA_COUNT: usize = 10;
pub const MAX_TIMESTAMP_DRIFT_MS: u64 = 5 * 60 * 1000;
pub const MAX_BLOB_SIZE: usize = 50 * 1024 * 1024;
pub const MAX_DISPLAY_NAME_LEN: usize = 200;
pub const MAX_BIO_LEN: usize = 2_000;
pub const MAX_BLOB_TICKET_LEN: usize = 2_048;
pub const MAX_MIME_TYPE_LEN: usize = 127;
pub const MAX_FILENAME_LEN: usize = 255;
/// The largest poster blob of a video, in bytes.
pub const MAX_POSTER_SIZE: u64 = 256 * 1024;
/// The longest side of a poster, in pixels.
pub const MAX_POSTER_SIDE: u32 = 1_024;

/// Return the longest prefix of `s` holding at most `max_chars` characters.
pub fn truncate_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

/// The first 8 characters of the string form of `id`, or all of it if shorter: for logs.
pub fn short_id(id: &(impl fmt::Display + ?Sized)) -> String {
    truncate_chars(&id.to_string(), 8).to_string()
}

/// Milliseconds since the Unix epoch; 0 if the system clock is before the epoch.
pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// True if `timestamp` is at most `MAX_TIMESTAMP_DRIFT_MS` away from the local clock.
pub fn is_recent_timestamp(timestamp: u64) -> bool {
    timestamp.abs_diff(now_millis()) <= MAX_TIMESTAMP_DRIFT_MS
}

pub fn validate_media_attachment(media: &MediaAttachment) -> Result<(), String> {
    if media.ticket.is_empty() || media.ticket.len() > MAX_BLOB_TICKET_LEN {
        return Err(format!(
            "media ticket length {} out of range (1..={MAX_BLOB_TICKET_LEN})",
            media.ticket.len()
        ));
    }
    if media.mime_type.len() > MAX_MIME_TYPE_LEN {
        return Err(format!(
            "media mime type too long: {} bytes (max {MAX_MIME_TYPE_LEN})",
            media.mime_type.len()
        ));
    }
    if media.filename.len() > MAX_FILENAME_LEN {
        return Err(format!(
            "media filename too long: {} bytes (max {MAX_FILENAME_LEN})",
            media.filename.len()
        ));
    }
    if media.size > MAX_BLOB_SIZE as u64 {
        return Err(format!(
            "media size {} exceeds {MAX_BLOB_SIZE} bytes",
            media.size
        ));
    }
    if let Some(poster) = &media.poster {
        if !media.mime_type.starts_with("video/") {
            return Err(format!("a poster on media of type {}", media.mime_type));
        }
        validate_poster(poster)?;
    }
    Ok(())
}

fn validate_poster(poster: &Poster) -> Result<(), String> {
    if poster.ticket.is_empty() || poster.ticket.len() > MAX_BLOB_TICKET_LEN {
        return Err(format!(
            "poster ticket length {} out of range (1..={MAX_BLOB_TICKET_LEN})",
            poster.ticket.len()
        ));
    }
    if poster.size == 0 || poster.size > MAX_POSTER_SIZE {
        return Err(format!(
            "poster size {} out of range (1..={MAX_POSTER_SIZE})",
            poster.size
        ));
    }
    let sides = 1..=MAX_POSTER_SIDE;
    if !sides.contains(&poster.width) || !sides.contains(&poster.height) {
        return Err(format!(
            "poster size {}x{} out of range (1..={MAX_POSTER_SIDE} a side)",
            poster.width, poster.height
        ));
    }
    Ok(())
}

/// Validate a list of attachments: count, per-item bounds, no repeated hash.
pub fn validate_media_list(media: &[MediaAttachment]) -> Result<(), String> {
    if media.len() > MAX_MEDIA_COUNT {
        return Err(format!(
            "too many media attachments: {} (max {MAX_MEDIA_COUNT})",
            media.len()
        ));
    }
    let mut seen = HashSet::with_capacity(media.len());
    for item in media {
        validate_media_attachment(item)?;
        if !seen.insert(&item.hash) {
            return Err(format!("duplicate media hash {}", short_id(&item.hash)));
        }
    }
    Ok(())
}

/// Check `profile` with `validate_profile_fields`, and that `updated_at` is at most
/// `MAX_TIMESTAMP_DRIFT_MS` after the local clock.
pub fn validate_profile(profile: &Profile) -> Result<(), String> {
    validate_profile_fields(profile)?;
    if profile.updated_at > now_millis() + MAX_TIMESTAMP_DRIFT_MS {
        return Err("profile updated_at is too far in the future".to_string());
    }
    Ok(())
}

/// Check the length limits of the fields of `profile`. Does not check `updated_at`.
pub fn validate_profile_fields(profile: &Profile) -> Result<(), String> {
    if profile.display_name.len() > MAX_DISPLAY_NAME_LEN {
        return Err(format!(
            "display name too long: {} bytes (max {})",
            profile.display_name.len(),
            MAX_DISPLAY_NAME_LEN
        ));
    }
    if profile.bio.len() > MAX_BIO_LEN {
        return Err(format!(
            "bio too long: {} bytes (max {})",
            profile.bio.len(),
            MAX_BIO_LEN
        ));
    }
    if profile
        .avatar_ticket
        .as_ref()
        .is_some_and(|t| t.len() > MAX_BLOB_TICKET_LEN)
    {
        return Err(format!(
            "avatar ticket too long (max {MAX_BLOB_TICKET_LEN} bytes)"
        ));
    }
    Ok(())
}

pub fn validate_interaction(interaction: &Interaction) -> Result<(), String> {
    let now = now_millis();
    if interaction.timestamp > now + MAX_TIMESTAMP_DRIFT_MS {
        return Err(format!(
            "interaction timestamp {} is too far in the future (now: {})",
            interaction.timestamp, now
        ));
    }
    Ok(())
}

pub fn validate_post(post: &Post) -> Result<(), String> {
    if post.content.len() > MAX_POST_CONTENT_LEN {
        return Err(format!(
            "post content too long: {} bytes (max {})",
            post.content.len(),
            MAX_POST_CONTENT_LEN
        ));
    }
    validate_media_list(&post.media)?;
    if post.reply_to.is_some() != post.reply_to_author.is_some() {
        return Err("reply_to and reply_to_author must be set together".to_string());
    }
    if post.quote_of.is_some() != post.quote_of_author.is_some() {
        return Err("quote_of and quote_of_author must be set together".to_string());
    }
    let now = now_millis();
    if post.timestamp > now + MAX_TIMESTAMP_DRIFT_MS {
        return Err(format!(
            "post timestamp {} is too far in the future (now: {})",
            post.timestamp, now
        ));
    }
    // The id is a hash of the other fields, so two authors cannot hold the same id.
    if post.id != compute_post_id(post) {
        return Err("post id does not match post content".to_string());
    }
    Ok(())
}

/// The pubkeys mentioned in post content, each once, in order of first mention.
/// A mention is `@` followed by the hex form of a public key.
pub fn parse_mentions(content: &str) -> Vec<Pubkey> {
    let mut mentions = Vec::new();
    let bytes = content.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
                end += 1;
            }
            let len = end - start;
            if len == 2 * Pubkey::LEN
                && let Ok(pubkey) = content[start..end].to_lowercase().parse::<Pubkey>()
                && !mentions.contains(&pubkey)
            {
                mentions.push(pubkey);
            }
            i = end;
        } else {
            i += 1;
        }
    }
    mentions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_chars_stops_on_char_boundary() {
        assert_eq!(short_id("aaaaaaa\u{20ac}bcd"), "aaaaaaa\u{20ac}");
        assert_eq!(short_id("abc"), "abc");
        assert_eq!(short_id(""), "");
        let cjk = "\u{65e5}".repeat(30);
        assert_eq!(truncate_chars(&cjk, 77), cjk);
        assert_eq!(truncate_chars(&cjk, 2).chars().count(), 2);
    }

    #[test]
    fn mentions_are_hex_keys_in_order_without_repeats() {
        let key = |seed: u8| Pubkey::from(iroh::SecretKey::from_bytes(&[seed; 32]).public());
        let (a, b) = (key(1), key(2));
        let content = format!(
            "hi @{a} and @{} and @{a}, not @{}x",
            b.to_string().to_uppercase(),
            &a.to_string()[..60]
        );
        assert_eq!(parse_mentions(&content), vec![a, b]);
    }

    #[test]
    fn only_a_video_has_a_poster_within_the_limits() {
        let poster = Poster {
            hash: crate::BlobHash::from([2; 32]),
            ticket: "p".into(),
            size: MAX_POSTER_SIZE,
            width: MAX_POSTER_SIDE,
            height: 1,
        };
        let video = |poster: Poster| MediaAttachment {
            hash: crate::BlobHash::from([1; 32]),
            ticket: "t".into(),
            mime_type: "video/webm".into(),
            filename: "a.webm".into(),
            size: 1,
            poster: Some(poster),
        };
        assert!(validate_media_attachment(&video(poster.clone())).is_ok());

        let mut picture = video(poster.clone());
        picture.mime_type = "image/png".into();
        assert!(validate_media_attachment(&picture).is_err());

        let refused = [
            Poster {
                ticket: String::new(),
                ..poster.clone()
            },
            Poster {
                ticket: "p".repeat(MAX_BLOB_TICKET_LEN + 1),
                ..poster.clone()
            },
            Poster {
                size: 0,
                ..poster.clone()
            },
            Poster {
                size: MAX_POSTER_SIZE + 1,
                ..poster.clone()
            },
            Poster {
                width: 0,
                ..poster.clone()
            },
            Poster {
                height: MAX_POSTER_SIDE + 1,
                ..poster.clone()
            },
        ];
        for poster in refused {
            assert!(validate_media_attachment(&video(poster)).is_err());
        }
    }
}
