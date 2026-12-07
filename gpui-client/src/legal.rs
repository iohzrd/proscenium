//! The terms of use and the privacy policy (`docs/`), shown as the Svelte client's
//! `src/lib/legal` shows them, and the acceptance the app asks for before it is used.

use crate::node::Node;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{ActiveTheme, Disableable, WindowExt, h_flex, v_flex};
use gpui_kit::{
    App, Context, EventEmitter, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, TestSupportExt, Window, div, prelude::*, rems,
};
use proscenium_core::api;
use std::sync::LazyLock;

const TERMS_SOURCE: &str = include_str!("../../docs/terms-of-use.md");
const PRIVACY_SOURCE: &str = include_str!("../../docs/privacy-policy.md");
const LAST_UPDATED: &str = "Last updated: ";

#[derive(Debug, PartialEq)]
pub enum Block {
    Title(String),
    Heading(String),
    Paragraph(String),
    List(Vec<String>),
}

/// Parse the Markdown subset of the documents: a `# ` title, `## ` headings, paragraphs
/// and `- ` list items. A line indented below a list item continues the item.
pub fn parse(source: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut list: Option<Vec<String>> = None;
    let flush = |blocks: &mut Vec<Block>, paragraph: &mut Vec<&str>, list: &mut Option<_>| {
        if !paragraph.is_empty() {
            blocks.push(Block::Paragraph(paragraph.join(" ")));
            paragraph.clear();
        }
        if let Some(items) = list.take() {
            blocks.push(Block::List(items));
        }
    };
    for raw in source.split('\n') {
        let line = raw.trim();
        if line.is_empty() {
            flush(&mut blocks, &mut paragraph, &mut list);
        } else if let Some(title) = line.strip_prefix("# ") {
            flush(&mut blocks, &mut paragraph, &mut list);
            blocks.push(Block::Title(title.to_string()));
        } else if let Some(heading) = line.strip_prefix("## ") {
            flush(&mut blocks, &mut paragraph, &mut list);
            blocks.push(Block::Heading(heading.to_string()));
        } else if let Some(item) = line.strip_prefix("- ") {
            if !paragraph.is_empty() {
                flush(&mut blocks, &mut paragraph, &mut list);
            }
            list.get_or_insert_default().push(item.to_string());
        } else if let Some(last) = list
            .as_mut()
            .filter(|_| raw.starts_with(char::is_whitespace))
            .and_then(|items| items.last_mut())
        {
            last.push(' ');
            last.push_str(line);
        } else {
            if list.is_some() {
                flush(&mut blocks, &mut paragraph, &mut list);
            }
            paragraph.push(line);
        }
    }
    flush(&mut blocks, &mut paragraph, &mut list);
    blocks
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Document {
    Terms,
    Privacy,
}

impl Document {
    fn blocks(self) -> &'static [Block] {
        static TERMS: LazyLock<Vec<Block>> = LazyLock::new(|| parse(TERMS_SOURCE));
        static PRIVACY: LazyLock<Vec<Block>> = LazyLock::new(|| parse(PRIVACY_SOURCE));
        match self {
            Document::Terms => &TERMS,
            Document::Privacy => &PRIVACY,
        }
    }

    fn title(self) -> &'static str {
        self.blocks()
            .iter()
            .find_map(|block| match block {
                Block::Title(title) => Some(title.as_str()),
                _ => None,
            })
            .unwrap_or("Document")
    }
}

/// The version of the terms of use: the date of their "Last updated:" line. The app asks
/// for acceptance again when it changes.
pub fn terms_version() -> &'static str {
    Document::Terms
        .blocks()
        .iter()
        .find_map(|block| match block {
            Block::Paragraph(text) => text.strip_prefix(LAST_UPDATED),
            _ => None,
        })
        .expect("terms-of-use.md has a 'Last updated:' line")
}

/// Show `document` in a dialog.
pub fn open_document(document: Document, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, window, cx| {
        let theme = cx.theme();
        let (muted, foreground) = (theme.muted_foreground, theme.foreground);
        let blocks = document.blocks().iter().map(|block| match block {
            Block::Title(text) => div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(foreground)
                .child(text.clone())
                .into_any_element(),
            Block::Heading(text) => div()
                .pt_3()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(foreground)
                .child(text.clone())
                .into_any_element(),
            Block::Paragraph(text) => div().child(text.clone()).into_any_element(),
            Block::List(items) => v_flex()
                .gap_1()
                .children(items.iter().map(|item| {
                    h_flex()
                        .gap_2()
                        .items_start()
                        .child(div().flex_none().child("•"))
                        .child(div().flex_1().min_w_0().child(item.clone()))
                }))
                .into_any_element(),
        });
        dialog
            .title(document.title())
            .w(rems(40.).to_pixels(window.rem_size()))
            .child(
                div()
                    .id("legal-document")
                    .test_support()
                    .max_h(rems(32.5))
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .gap_2()
                            .text_sm()
                            .text_color(muted)
                            .children(blocks),
                    ),
            )
            .footer(
                Button::new("legal-close")
                    .label("Close")
                    .outline()
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
    });
}

/// The terms were accepted.
pub struct Accepted;

/// Shown instead of the app until the current terms are accepted.
pub struct TermsAcceptance {
    agreed: bool,
    saving: bool,
    error: Option<SharedString>,
}

impl EventEmitter<Accepted> for TermsAcceptance {}

impl TermsAcceptance {
    pub fn new() -> Self {
        Self {
            agreed: false,
            saving: false,
            error: None,
        }
    }

    fn accept(&mut self, cx: &mut Context<Self>) {
        if !self.agreed || self.saving {
            return;
        }
        self.saving = true;
        self.error = None;
        let accept = Node::global(cx).call(|state| async move {
            api::accept_terms(&state, terms_version().to_string()).await
        });
        cx.spawn(async move |this, cx| {
            let result = accept.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(()) => cx.emit(Accepted),
                    Err(e) => {
                        this.error = Some(format!("Could not save the acceptance: {e}").into())
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for TermsAcceptance {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger, background) = (theme.muted_foreground, theme.danger, theme.background);
        let document = |id: &'static str, label: &'static str, document: Document| {
            Button::new(id)
                .label(label)
                .outline()
                .on_click(move |_, window, cx| open_document(document, window, cx))
        };
        v_flex()
            .id("terms-acceptance")
            .test_support()
            .size_full()
            .items_center()
            .justify_center()
            .p_4()
            .bg(background)
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(26.25))
                    .gap_4()
                    .items_center()
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Before you start"),
                    )
                    .child(div().text_color(muted).text_center().child(format!(
                        "Proscenium is used under its Terms of Use. The Privacy Policy describes \
                         what the app stores and where it sends data. Terms dated {}.",
                        terms_version()
                    )))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(document(
                                "acceptance-terms",
                                "Terms of Use",
                                Document::Terms,
                            ))
                            .child(document(
                                "acceptance-privacy",
                                "Privacy Policy",
                                Document::Privacy,
                            )),
                    )
                    .child(
                        Checkbox::new("agree-terms")
                            .label("I agree to the Terms of Use and have read the Privacy Policy.")
                            .checked(self.agreed)
                            .on_change(cx.listener(|this, agreed: &bool, _, cx| {
                                this.agreed = *agreed;
                                cx.notify();
                            })),
                    )
                    .when_some(self.error.clone(), |column, error| {
                        column.child(div().text_sm().text_color(danger).child(error))
                    })
                    .child(
                        Button::new("accept-terms")
                            .label("Continue")
                            .primary()
                            .w_full()
                            .disabled(!self.agreed || self.saving)
                            .on_click(cx.listener(|this, _, _, cx| this.accept(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, shows};
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    #[gpui_kit::test]
    fn the_app_waits_until_the_current_terms_are_accepted(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        // Accepted terms of an earlier date are asked for again.
        node.run(|state| async move { api::accept_terms(&state, "2000-01-01".into()).await });
        let (window, _) = open(cx, node.take_events());
        wait_until(cx, |cx| shows(window, "terms-acceptance", cx));
        assert!(!shows(window, "nav-feed", cx));

        click(window, "acceptance-terms", cx);
        wait_until(cx, |cx| shows(window, "legal-document", cx));
        click(window, "legal-close", cx);
        wait_until(cx, |cx| !shows(window, "legal-document", cx));

        let disabled = |cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find("accept-terms").disabled() == Some(true)
            })
            .expect("app window")
        };
        assert!(disabled(cx));
        click(window, "agree-terms", cx);
        assert!(!disabled(cx));
        click(window, "accept-terms", cx);
        wait_until(cx, |cx| shows(window, "nav-feed", cx));
        assert!(!shows(window, "terms-acceptance", cx));
        let accepted = node.run(|state| async move { api::get_terms_accepted(&state).await });
        assert_eq!(accepted.as_deref(), Some(terms_version()));
    }

    #[test]
    fn documents_are_parsed_as_the_svelte_client_parses_them() {
        let source = "# Title\n\nLast updated: 2026-01-02\n\nFirst line\nsecond line.\n\
                      ## Heading\n- one\n  continued\n- two\nAfter the list.\n\n  \n## End\n";
        assert_eq!(
            parse(source),
            vec![
                Block::Title("Title".into()),
                Block::Paragraph("Last updated: 2026-01-02".into()),
                Block::Paragraph("First line second line.".into()),
                Block::Heading("Heading".into()),
                Block::List(vec!["one continued".into(), "two".into()]),
                Block::Paragraph("After the list.".into()),
                Block::Heading("End".into()),
            ]
        );
        // A list item ends a paragraph; an unindented line after a list starts one.
        assert_eq!(
            parse("Text\n- item\nmore"),
            vec![
                Block::Paragraph("Text".into()),
                Block::List(vec!["item".into()]),
                Block::Paragraph("more".into()),
            ]
        );
        assert!(!terms_version().is_empty());
        assert_eq!(Document::Terms.title(), "Terms of Use");
        assert_eq!(Document::Privacy.title(), "Privacy Policy");
    }
}
