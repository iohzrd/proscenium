//! The policy documents of `docs/` as pages: the terms of use, the privacy policy, the
//! child safety standards and how to delete one's data.

use super::layout;
use crate::api::AppState;
use crate::content::{Token, tokenize};
use axum::Router;
use axum::extract::State;
use axum::response::Html;
use axum::routing::get;
use maud::html;
use protocol::document::{Block, parse};

/// What the documents hold where the operator's contact address belongs.
const CONTACT_PLACEHOLDER: &str = "[CONTACT EMAIL]";
/// Shown for the placeholder when `server.contact` is not set.
const NO_CONTACT: &str = "(this server has no contact address configured)";

/// A document: its path, its name in the footer and its source.
pub struct Document {
    pub path: &'static str,
    pub name: &'static str,
    source: &'static str,
}

pub const DOCUMENTS: [Document; 4] = [
    Document {
        path: "/terms",
        name: "Terms",
        source: include_str!("../../../docs/terms-of-use.md"),
    },
    Document {
        path: "/privacy",
        name: "Privacy",
        source: include_str!("../../../docs/privacy-policy.md"),
    },
    Document {
        path: "/child-safety",
        name: "Child safety",
        source: include_str!("../../../docs/child-safety.md"),
    },
    Document {
        path: "/data-deletion",
        name: "Deleting your data",
        source: include_str!("../../../docs/data-deletion.md"),
    },
];

/// Text of a document: each URL becomes a link, everything else is text.
fn render_text(text: &str) -> maud::Html {
    html! {
        @for token in tokenize(text) {
            @match token {
                Token::Text(text) => (text),
                Token::Url(url) => {
                    a href=(url) rel="noopener noreferrer" { (url) }
                }
                Token::Hashtag(tag) => { "#" (tag) }
            }
        }
    }
}

/// `document` as HTML, with `contact` in place of the contact placeholder. Returns the
/// title too.
fn render(document: &Document, contact: Option<&str>) -> (String, maud::Html) {
    let source = document
        .source
        .replace(CONTACT_PLACEHOLDER, contact.unwrap_or(NO_CONTACT));
    let blocks = parse(&source);
    let title = blocks
        .iter()
        .find_map(|block| match block {
            Block::Title(title) => Some(title.clone()),
            _ => None,
        })
        .unwrap_or_else(|| document.name.to_string());
    let body = html! {
        article.document {
            @for block in &blocks {
                @match block {
                    Block::Title(text) => { h1 { (text) } }
                    Block::Heading(text) => { h2 { (text) } }
                    Block::Paragraph(text) => { p { (render_text(text)) } }
                    Block::List(items) => {
                        ul {
                            @for item in items {
                                li { (render_text(item)) }
                            }
                        }
                    }
                }
            }
        }
    };
    (title, body)
}

async fn document_page(State(state): State<AppState>, document: &'static Document) -> Html<String> {
    let server = &state.config.server;
    let (title, body) = render(document, server.contact.as_deref());
    Html(layout::page(&title, &server.name, body).into_string())
}

pub fn routes() -> Router<AppState> {
    let mut router = Router::new();
    for document in &DOCUMENTS {
        router = router.route(
            document.path,
            get(move |state: State<AppState>| document_page(state, document)),
        );
    }
    router
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_document_has_a_title_and_shows_the_contact() {
        for document in &DOCUMENTS {
            let (title, body) = render(document, Some("operator@server.test"));
            let body = body.into_string();
            assert!(
                body.contains(&format!("<h1>{title}</h1>")),
                "{}",
                document.path
            );
            assert!(!body.contains(CONTACT_PLACEHOLDER), "{}", document.path);
            assert!(body.contains("operator@server.test"), "{}", document.path);

            let (_, body) = render(document, None);
            let body = body.into_string();
            assert!(!body.contains(CONTACT_PLACEHOLDER), "{}", document.path);
            assert!(body.contains(NO_CONTACT), "{}", document.path);
        }
    }

    #[test]
    fn a_contact_with_markup_is_escaped() {
        let (_, body) = render(&DOCUMENTS[0], Some("<b>a@b.test</b>"));
        let body = body.into_string();
        assert!(body.contains("&lt;b&gt;a@b.test&lt;/b&gt;"));
        assert!(!body.contains("<b>"));
    }
}
