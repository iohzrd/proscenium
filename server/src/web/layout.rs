use crate::content::{Token, tokenize};
use maud::{DOCTYPE, Html, html};
use protocol::Pubkey;

/// What a link to a page shows where it is shared (Open Graph), and the link that opens
/// the page's subject in the app.
pub struct Preview {
    /// `article` for a post, `profile` for a user.
    pub kind: &'static str,
    pub title: String,
    pub description: String,
    /// The page's address on this server, with `server.public_url`.
    pub url: String,
    /// The `proscenium://` link to the page's subject.
    pub app_link: String,
}

/// The longest description of a preview, in characters.
const PREVIEW_DESCRIPTION_CHARS: usize = 200;

/// `text` as the description of a preview: runs of whitespace become one space, and a
/// text longer than `PREVIEW_DESCRIPTION_CHARS` characters ends in an ellipsis.
pub fn preview_description(text: &str) -> String {
    let mut words = text.split_whitespace();
    let mut out = String::new();
    let mut chars = 0;
    for word in words.by_ref() {
        let separator = usize::from(!out.is_empty());
        let length = word.chars().count();
        if chars + separator + length > PREVIEW_DESCRIPTION_CHARS {
            if out.is_empty() {
                out.extend(word.chars().take(PREVIEW_DESCRIPTION_CHARS));
            }
            out.push('\u{2026}');
            return out;
        }
        if separator == 1 {
            out.push(' ');
        }
        out.push_str(word);
        chars += separator + length;
    }
    out
}

/// The address of `path` on the server whose `server.public_url` is `public_url`.
pub fn absolute_url(public_url: &str, path: &str) -> String {
    format!("{}{path}", public_url.trim_end_matches('/'))
}

pub fn page(title: &str, server_name: &str, content: Html) -> Html {
    render_page(title, server_name, None, content)
}

/// A page whose link shows `preview` where it is shared.
pub fn page_with_preview(server_name: &str, preview: &Preview, content: Html) -> Html {
    render_page(&preview.title, server_name, Some(preview), content)
}

fn render_page(title: &str, server_name: &str, preview: Option<&Preview>, content: Html) -> Html {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " - " (server_name) }
                @if let Some(preview) = preview {
                    meta name="description" content=(preview.description);
                    link rel="canonical" href=(preview.url);
                    meta property="og:type" content=(preview.kind);
                    meta property="og:site_name" content=(server_name);
                    meta property="og:title" content=(preview.title);
                    meta property="og:description" content=(preview.description);
                    meta property="og:url" content=(preview.url);
                    meta name="twitter:card" content="summary";
                }
                style { (Html::from_already_escaped_const(CSS)) }
            }
            body {
                header {
                    nav {
                        a.logo href="/" { (server_name) }
                        div.nav-links {
                            a href="/" { "Arc" }
                            a href="/trending" { "Trending" }
                            a href="/users" { "Users" }
                        }
                    }
                }
                main { (content) }
                footer {
                    div.app-cta {
                        p { "Join the conversation" }
                        a.btn href="https://github.com/iohzrd/proscenium/releases" target="_blank" rel="noopener" {
                            "Get the App"
                        }
                    }
                    p.footer-links {
                        @for document in &super::documents::DOCUMENTS {
                            a href=(document.path) { (document.name) }
                        }
                        a href="/report" { "Report" }
                    }
                    p.footer-note { "Powered by Proscenium -- a peer-to-peer social network" }
                }
            }
        }
    }
}

pub fn format_time(timestamp_ms: u64) -> String {
    let diff = protocol::now_millis().saturating_sub(timestamp_ms) / 1000;

    if diff < 60 {
        "just now".to_string()
    } else if diff < 3600 {
        let m = diff / 60;
        format!("{m}m ago")
    } else if diff < 86400 {
        let h = diff / 3600;
        format!("{h}h ago")
    } else if diff < 604800 {
        let d = diff / 86400;
        format!("{d}d ago")
    } else {
        let weeks = diff / 604800;
        format!("{weeks}w ago")
    }
}

/// First 6 and last 6 hex digits of `pubkey` joined by `...`.
pub fn short_pubkey(pubkey: &Pubkey) -> String {
    let hex = pubkey.to_string();
    format!("{}...{}", &hex[..6], &hex[hex.len() - 6..])
}

/// Render post text: each URL and hashtag token becomes a link, all other text is
/// emitted as text. Every token is escaped by maud when it is written.
pub fn render_content(content: &str) -> Html {
    html! {
        @for token in tokenize(content) {
            @match token {
                Token::Text(text) => (text),
                Token::Url(url) => {
                    a href=(url) target="_blank" rel="noopener noreferrer" { (url) }
                }
                Token::Hashtag(tag) => {
                    a href=(tag_href(tag)) { "#" (tag) }
                }
            }
        }
    }
}

/// Path of the page that lists posts with the hashtag `tag`.
pub fn tag_href(tag: &str) -> String {
    format!("/trending?tag={}", encode_query_value(tag))
}

/// Percent-encode `value` for use as a URL query value: every byte except ASCII
/// letters, digits, `-`, `.`, `_` and `~` is encoded.
fn encode_query_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

const CSS: &str = r#"
*, *::before, *::after { box-sizing: border-box; margin: 0; padding: 0; }

:root {
    --bg: #0a0a0f;
    --bg-card: #12121a;
    --bg-hover: #1a1a25;
    --border: #222233;
    --text: #e0e0e8;
    --text-dim: #888899;
    --text-faint: #555566;
    --accent: #6c8cff;
    --accent-hover: #8ca4ff;
    --radius: 12px;
    --max-w: 640px;
}

body {
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
    background: var(--bg);
    color: var(--text);
    line-height: 1.5;
    min-height: 100vh;
    display: flex;
    flex-direction: column;
}

a { color: var(--accent); text-decoration: none; }
a:hover { color: var(--accent-hover); }

header {
    border-bottom: 1px solid var(--border);
    position: sticky;
    top: 0;
    background: var(--bg);
    z-index: 100;
}

nav {
    max-width: var(--max-w);
    margin: 0 auto;
    padding: 0.75rem 1rem;
    display: flex;
    align-items: center;
    justify-content: space-between;
}

.logo {
    font-size: 1.15rem;
    font-weight: 700;
    color: var(--text);
}

.nav-links { display: flex; gap: 1.25rem; }
.nav-links a { color: var(--text-dim); font-size: 0.9rem; }
.nav-links a:hover { color: var(--text); }

main {
    max-width: var(--max-w);
    margin: 0 auto;
    padding: 0 1rem;
    width: 100%;
    flex: 1;
}

footer {
    border-top: 1px solid var(--border);
    text-align: center;
    padding: 2rem 1rem;
    margin-top: 2rem;
}

.app-cta { margin-bottom: 1rem; }
.app-cta p { color: var(--text-dim); margin-bottom: 0.5rem; }

.btn {
    display: inline-block;
    background: var(--accent);
    color: #fff;
    padding: 0.6rem 1.5rem;
    border-radius: 8px;
    font-weight: 600;
    font-size: 0.9rem;
    transition: background 0.15s;
}
.btn:hover { background: var(--accent-hover); color: #fff; }

.footer-links {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 0.4rem 1.25rem;
    margin-bottom: 0.75rem;
    font-size: 0.85rem;
}
.footer-links a { color: var(--text-dim); }
.footer-links a:hover { color: var(--text); }

.footer-note { color: var(--text-faint); font-size: 0.8rem; }

/* Policy documents */
.document { padding: 1rem 0; }
.document h1 { font-size: 1.5rem; margin-bottom: 0.75rem; }
.document h2 { font-size: 1.1rem; margin: 1.5rem 0 0.5rem; }
.document p { margin-bottom: 0.75rem; color: var(--text); }
.document ul { margin: 0 0 0.75rem 1.25rem; }
.document li { margin-bottom: 0.35rem; }
.document a { word-break: break-all; }

/* Report form */
.report-form { display: flex; flex-direction: column; gap: 0.35rem; padding: 0.5rem 0 1rem; }
.report-form label { color: var(--text-dim); font-size: 0.85rem; margin-top: 0.6rem; }
.report-form input, .report-form select, .report-form textarea {
    background: var(--bg-card);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 0.55rem 0.7rem;
    font: inherit;
    width: 100%;
}
.report-form input:focus, .report-form select:focus, .report-form textarea:focus {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
}
.report-form button { border: none; cursor: pointer; margin-top: 1rem; align-self: flex-start; }
.form-extra { position: absolute; left: -9999px; width: 1px; height: 1px; overflow: hidden; }
.form-error {
    border: 1px solid #a04040;
    background: #2a1416;
    color: #ffb4b4;
    border-radius: 8px;
    padding: 0.6rem 0.8rem;
    margin-top: 0.75rem;
}
.form-note { color: var(--text-dim); font-size: 0.9rem; margin: 0.75rem 0; }
.open-in-app {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.75rem;
    flex-wrap: wrap;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-card);
    padding: 0.75rem 1rem;
    margin: 1rem 0;
    color: var(--text-dim);
    font-size: 0.9rem;
}
.report-link { color: var(--text-faint); }
.report-link:hover { color: var(--text-dim); }

/* Post card */
.post {
    border-bottom: 1px solid var(--border);
    padding: 1rem 0;
}
.post:last-child { border-bottom: none; }
.post:hover { background: var(--bg-hover); margin: 0 -1rem; padding: 1rem; border-radius: var(--radius); }

.post-header {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    margin-bottom: 0.4rem;
}

.post-author {
    font-weight: 600;
    color: var(--text);
}

.post-pubkey {
    color: var(--text-faint);
    font-size: 0.8rem;
    font-family: monospace;
}

.post-time {
    color: var(--text-faint);
    font-size: 0.8rem;
    margin-left: auto;
}

.post-content {
    word-break: break-word;
    white-space: pre-wrap;
}

.post-content a { word-break: break-all; }

.post-meta {
    display: flex;
    gap: 1rem;
    margin-top: 0.5rem;
    color: var(--text-faint);
    font-size: 0.8rem;
}

.post-reply-context {
    color: var(--text-dim);
    font-size: 0.85rem;
    margin-bottom: 0.3rem;
}

.post-stats {
    display: flex;
    gap: 1.25rem;
    margin-top: 0.5rem;
    color: var(--text-dim);
    font-size: 0.8rem;
}
.post-stats .stat { color: var(--text-faint); }

/* Profile */
.profile-header {
    padding: 1.5rem 0;
    border-bottom: 1px solid var(--border);
    margin-bottom: 0.5rem;
}

.profile-name {
    font-size: 1.4rem;
    font-weight: 700;
}

.profile-pubkey {
    font-family: monospace;
    font-size: 0.8rem;
    color: var(--text-faint);
    word-break: break-all;
    margin-top: 0.25rem;
}

.profile-bio {
    margin-top: 0.5rem;
    color: var(--text-dim);
}

.profile-stats {
    display: flex;
    gap: 1.5rem;
    margin-top: 0.75rem;
    color: var(--text-dim);
    font-size: 0.9rem;
}
.profile-stats strong { color: var(--text); }

/* Trending */
.tag-list { list-style: none; }

.tag-item {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0.75rem 0;
    border-bottom: 1px solid var(--border);
}

.tag-name { font-size: 1.1rem; font-weight: 600; }
.tag-stats { color: var(--text-dim); font-size: 0.85rem; }

/* Users list */
.user-card {
    display: block;
    padding: 0.75rem 0;
    border-bottom: 1px solid var(--border);
    color: inherit;
}
.user-card:hover { background: var(--bg-hover); margin: 0 -1rem; padding: 0.75rem 1rem; border-radius: var(--radius); }
.user-name { font-weight: 600; }
.user-bio { color: var(--text-dim); font-size: 0.9rem; margin-top: 0.15rem; }
.user-meta { color: var(--text-faint); font-size: 0.8rem; margin-top: 0.15rem; }

.section-title {
    font-size: 1.2rem;
    font-weight: 700;
    padding: 1rem 0 0.5rem;
    border-bottom: 1px solid var(--border);
    margin-bottom: 0.5rem;
}

.empty {
    text-align: center;
    color: var(--text-dim);
    padding: 3rem 1rem;
}

.load-more {
    display: block;
    text-align: center;
    padding: 1rem;
    color: var(--accent);
    font-size: 0.9rem;
}

@media (max-width: 480px) {
    nav { padding: 0.5rem 0.75rem; }
    .nav-links { gap: 0.75rem; }
    main { padding: 0 0.75rem; }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn render(content: &str) -> String {
        render_content(content).into_string()
    }

    #[test]
    fn url_with_fragment_is_one_link() {
        assert_eq!(
            render("https://example.com/page#section"),
            r#"<a href="https://example.com/page#section" target="_blank" rel="noopener noreferrer">https://example.com/page#section</a>"#
        );
    }

    #[test]
    fn text_is_escaped_and_entities_are_not_rewritten() {
        assert_eq!(
            render("<script>alert(1)</script> &#39; \"q\""),
            "&lt;script&gt;alert(1)&lt;/script&gt; &amp;#39; &quot;q&quot;"
        );
        assert_eq!(render("a & b"), "a &amp; b");
    }

    #[test]
    fn hashtag_links_are_percent_encoded() {
        assert_eq!(
            render("#rust and #\u{65e5}\u{672c}"),
            "<a href=\"/trending?tag=rust\">#rust</a> and \
             <a href=\"/trending?tag=%E6%97%A5%E6%9C%AC\">#\u{65e5}\u{672c}</a>"
        );
    }

    #[test]
    fn url_ends_before_quote_and_markup_characters() {
        assert_eq!(
            render("see http://a.test/x\"onmouseover=\"1"),
            "see <a href=\"http://a.test/x\" target=\"_blank\" rel=\"noopener noreferrer\">http://a.test/x</a>&quot;onmouseover=&quot;1"
        );
    }

    #[test]
    fn newlines_are_kept_as_text() {
        assert_eq!(render("a\nb"), "a\nb");
    }

    #[test]
    fn preview_descriptions_are_one_line_and_cut_between_words() {
        assert_eq!(preview_description("  a\n\nb\tc  "), "a b c");
        assert_eq!(preview_description(""), "");
        let exact = ["word"; 40].join(" ");
        assert_eq!(exact.chars().count(), 199);
        assert_eq!(preview_description(&exact), exact);
        let longer = format!("{exact} more");
        assert_eq!(preview_description(&longer), format!("{exact}\u{2026}"));
        // One word longer than the limit is cut inside the word, on a character.
        let word = "\u{e9}".repeat(300);
        let cut = preview_description(&word);
        assert_eq!(cut.chars().count(), 201);
        assert!(cut.ends_with('\u{2026}'));
    }

    #[test]
    fn absolute_urls_join_the_public_url_and_the_path() {
        assert_eq!(absolute_url("https://a.test/", "/x"), "https://a.test/x");
        assert_eq!(absolute_url("https://a.test", "/x"), "https://a.test/x");
    }

    #[test]
    fn a_preview_is_escaped_in_the_head() {
        let preview = Preview {
            kind: "article",
            title: "\"><script>".to_string(),
            description: "a \"quoted\" <b>".to_string(),
            url: "https://a.test/post/1".to_string(),
            app_link: String::new(),
        };
        let page = page_with_preview("Server", &preview, html! {}).into_string();
        assert!(page.contains(r#"<meta property="og:type" content="article">"#));
        assert!(page.contains(
            r#"<meta property="og:description" content="a &quot;quoted&quot; &lt;b&gt;">"#
        ));
        assert!(page.contains(r#"<meta property="og:url" content="https://a.test/post/1">"#));
        assert!(!page.contains("<script>"));
    }

    #[test]
    fn short_pubkey_keeps_six_hex_digits_at_each_end() {
        let key = Pubkey::from(iroh::SecretKey::from_bytes(&[1u8; 32]).public());
        let hex = key.to_string();
        assert_eq!(
            short_pubkey(&key),
            format!("{}...{}", &hex[..6], &hex[58..])
        );
    }
}
