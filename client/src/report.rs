//! Reporting a user or a post to the operator of a discovery server, from a dialog, in
//! the builds for Android and iOS (`ON_THIS_PLATFORM`): the user picks a reason, and
//! nothing else is sent with the user's key and the post's id.
//! Once the report is sent, the dialog offers to block the user, which is what removes
//! their posts from this device.

use crate::app::reload_feed;
use crate::bridge::Node;
use crate::cache::Cache;
use crate::translate::tr;
use crate::welcome::DEFAULT_DISCOVERY_SERVER;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, WindowExt, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled,
    TestSupportExt, Window, div, prelude::*, px, rems,
};
use node::api;
use node::error::{AppError, CmdResult};
use protocol::{Id, Pubkey, ReportReason};
use std::rc::Rc;

/// Whether this build offers Report: the app stores ask an app with posts of its users
/// for it, and the desktop builds are not in one. The tests run the dialog on desktop.
pub const ON_THIS_PLATFORM: bool = cfg!(any(target_os = "android", target_os = "ios", test));

/// How far the report is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Choosing,
    Sending,
    Sent,
    Blocking,
}

/// The server a report goes to.
struct Destination {
    url: String,
    /// What the dialog calls it: its name, or its address without the scheme.
    name: SharedString,
}

pub struct ReportView {
    target: Pubkey,
    post: Option<Id>,
    /// The display name of the reported user.
    name: SharedString,
    cache: Entity<Cache>,
    /// Run once the user is blocked from the dialog.
    after_block: Rc<dyn Fn(&mut App)>,
    /// `None` while it is being read.
    destination: Option<Destination>,
    /// Whether the reported user is blocked already: then blocking is not offered.
    blocked: bool,
    reason: Option<ReportReason>,
    stage: Stage,
    error: Option<SharedString>,
}

/// Open the dialog that reports the user `target`, or with `post` that post of theirs.
/// `after_block` runs if the user blocks `target` from the dialog.
pub fn open(
    target: Pubkey,
    post: Option<Id>,
    cache: Entity<Cache>,
    after_block: impl Fn(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let title = if post.is_some() {
        tr!("Report post")
    } else {
        tr!("Report user")
    };
    let after_block: Rc<dyn Fn(&mut App)> = Rc::new(after_block);
    let view = cx.new(|cx| ReportView::new(target, post, cache, after_block, cx));
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .title(title.clone())
            .w(rems(26.).to_pixels(window.rem_size()))
            .child(view.clone())
    });
}

impl ReportView {
    fn new(
        target: Pubkey,
        post: Option<Id>,
        cache: Entity<Cache>,
        after_block: Rc<dyn Fn(&mut App)>,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cache.read(cx).display_name(&target);
        let pubkey = target.clone();
        let read = Node::global(cx).call(move |state| async move {
            let server = api::report_server(&state).await?;
            let blocked = api::is_blocked(&state, pubkey).await?;
            CmdResult::Ok((server, blocked))
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |this, cx| {
                // Without a server of the user's own, the report goes to the one the app
                // offers at setup.
                let (server, blocked) = result.unwrap_or((None, false));
                this.destination = Some(match server {
                    Some(server) => Destination {
                        name: if server.name.is_empty() {
                            host(&server.url)
                        } else {
                            server.name.into()
                        },
                        url: server.url,
                    },
                    None => Destination {
                        url: DEFAULT_DISCOVERY_SERVER.to_string(),
                        name: host(DEFAULT_DISCOVERY_SERVER),
                    },
                });
                this.blocked = blocked;
                cx.notify();
            });
        })
        .detach();
        Self {
            target,
            post,
            name,
            cache,
            after_block,
            destination: None,
            blocked: false,
            reason: None,
            stage: Stage::Choosing,
            error: None,
        }
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let (Some(reason), Some(destination)) = (self.reason, &self.destination) else {
            return;
        };
        if self.stage != Stage::Choosing {
            return;
        }
        self.stage = Stage::Sending;
        self.error = None;
        let (url, target, post) = (
            destination.url.clone(),
            self.target.clone(),
            self.post.clone(),
        );
        let sending = Node::global(cx).call(move |state| async move {
            api::send_report(&state, url, target, post, reason).await
        });
        cx.spawn(async move |this, cx| {
            let result = sending.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.stage = Stage::Sent,
                    Err(e) => {
                        this.stage = Stage::Choosing;
                        this.error = Some(tr!("The report was not sent: {error}", error = e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Block the reported user, which also unfollows them; with `delete_posts`, what this
    /// device stores of them is deleted too. The dialog closes once that is done.
    fn block(&mut self, delete_posts: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.stage != Stage::Sent {
            return;
        }
        self.stage = Stage::Blocking;
        self.error = None;
        let pubkey = self.target.clone();
        let blocking = Node::global(cx).call(move |state| async move {
            api::block_user(&state, pubkey.clone()).await?;
            if delete_posts {
                api::delete_blocked_user_content(&state, pubkey)
                    .await
                    .map_err(|e| {
                        AppError::Other(
                            tr!(
                                "the user is blocked, but their posts and messages were not deleted: {error}",
                                error = e
                            )
                            .to_string(),
                        )
                    })?;
            }
            Ok(())
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = blocking.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(()) => {
                    // A blocked user is shown without their avatar, and the feed leaves
                    // them out.
                    let pubkey = this.target.clone();
                    this.cache
                        .update(cx, |cache, cx| cache.reload_profile(pubkey, cx));
                    reload_feed(cx);
                    (this.after_block)(cx);
                    window.close_dialog(cx);
                }
                Err(e) => {
                    this.stage = Stage::Sent;
                    this.blocked = true;
                    this.error = Some(tr!("That failed: {error}", error = e));
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The reasons, one of which is chosen, and where the report goes.
    fn choosing(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, primary, border) = (theme.muted_foreground, theme.primary, theme.border);
        let sending = self.stage == Stage::Sending;
        let reasons = ReportReason::ALL.map(|reason| {
            let chosen = self.reason == Some(reason);
            h_flex()
                .id(SharedString::from(format!(
                    "report-reason-{}",
                    reason.as_str()
                )))
                .test_support()
                .gap_2()
                .py_1()
                .items_center()
                .cursor_pointer()
                .child(
                    div()
                        .flex_none()
                        .size(px(14.))
                        .rounded_full()
                        .border_1()
                        .border_color(if chosen { primary } else { border })
                        .when(chosen, |mark| mark.bg(primary)),
                )
                .child(div().flex_1().min_w_0().child(reason_label(reason)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.stage == Stage::Choosing {
                        this.reason = Some(reason);
                        cx.notify();
                    }
                }))
        });
        let destination = match &self.destination {
            Some(destination) => tr!(
                "The report goes to the operator of the discovery server {server}, who can \
                 remove the post or the user from that server only. It names neither you nor \
                 this device. To stop seeing {name} on your devices, block them.",
                server = destination.name,
                name = self.name
            ),
            None => tr!("Loading..."),
        };
        v_flex()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(tr!("Why are you reporting {name}?", name = self.name)),
            )
            .child(v_flex().text_sm().children(reasons))
            .child(
                div()
                    .id("report-destination")
                    .test_support()
                    .text_xs()
                    .text_color(muted)
                    .child(destination),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("report-cancel")
                            .label(tr!("Cancel"))
                            .outline()
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("report-send")
                            .label(if sending {
                                tr!("Sending...")
                            } else {
                                tr!("Send report")
                            })
                            .primary()
                            .disabled(
                                sending || self.reason.is_none() || self.destination.is_none(),
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                    ),
            )
    }

    /// What follows a sent report: the offer to block the user.
    fn sent(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let blocking = self.stage == Stage::Blocking;
        let server = self
            .destination
            .as_ref()
            .map(|destination| destination.name.clone())
            .unwrap_or_default();
        v_flex()
            .gap_3()
            .child(div().id("report-sent").test_support().child(tr!(
                "Report sent to the discovery server {server}.",
                server = server
            )))
            .when(!self.blocked, |this| {
                this.child(div().text_sm().text_color(muted).child(tr!(
                    "You can also block {name}: their posts are hidden, and your devices stop \
                     exchanging content with them. With their posts, the media of those \
                     posts, their likes and their profile picture are deleted from this \
                     device, and your conversation with them from all your devices.",
                    name = self.name
                )))
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("report-close")
                            .label(tr!("Close"))
                            .outline()
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .when(!self.blocked, |row| {
                        row.child(
                            Button::new("report-block")
                                .label(tr!("Block"))
                                .outline()
                                .disabled(blocking)
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.block(false, window, cx)
                                    }),
                                ),
                        )
                        .child(
                            Button::new("report-block-delete")
                                .label(tr!("Block and delete"))
                                .primary()
                                .disabled(blocking)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.block(true, window, cx)),
                                ),
                        )
                    }),
            )
    }
}

/// What `reason` is called where it is chosen: the texts of `ReportReason::label`.
fn reason_label(reason: ReportReason) -> SharedString {
    match reason {
        ReportReason::ChildSafety => tr!("Sexual exploitation or endangerment of a child"),
        ReportReason::Harassment => tr!("Threats, harassment or bullying"),
        ReportReason::Hate => tr!("Violence, terrorism or hatred against a group"),
        ReportReason::SexualContent => tr!("Sexual content without consent"),
        ReportReason::PrivateInformation => tr!("Private information of a person"),
        ReportReason::Impersonation => tr!("Impersonation"),
        ReportReason::Scam => tr!("Scam, phishing or fraud"),
        ReportReason::Spam => tr!("Spam or malware"),
        ReportReason::Illegal => tr!("Other illegal content"),
        ReportReason::Other => tr!("Something else"),
    }
}

/// The address `url` without its scheme.
fn host(url: &str) -> SharedString {
    url.split_once("://")
        .map_or(url, |(_, rest)| rest)
        .to_string()
        .into()
}

impl Render for ReportView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let danger = cx.theme().danger;
        let content = match self.stage {
            Stage::Choosing | Stage::Sending => self.choosing(cx).into_any_element(),
            Stage::Sent | Stage::Blocking => self.sent(cx).into_any_element(),
        };
        v_flex()
            .id("report")
            .test_support()
            .gap_3()
            .child(content)
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .id("report-error")
                        .test_support()
                        .text_sm()
                        .text_color(danger)
                        .child(error),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{click, open, shows};
    use crate::test_node::{TestNode, wait_until};
    use crate::test_server::discovery;
    use gpui_kit::TestAppContext;
    use node::api;

    /// Report is offered on the posts and the profile of another user, except to a user
    /// with a Private profile and no server; the report goes to the user's server, and
    /// the dialog then blocks the reported user.
    /// The reasons are named here as the protocol names them, which is what a server's
    /// report form shows.
    #[test]
    fn the_reasons_have_the_protocols_names() {
        for reason in protocol::ReportReason::ALL {
            assert_eq!(super::reason_label(reason), reason.label());
        }
    }

    #[gpui_kit::test]
    fn a_post_and_a_user_are_reported_and_the_user_blocked(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        let post = peer.run(|state| async move {
            api::create_post(&state, api::NewPost::text("From Bea")).await
        });
        node.befriend(&peer);
        let bea = peer.pubkey();
        let author = bea.clone();
        node.run(move |state| async move { api::sync_posts(&state, author).await });
        // A Private profile and no server: nothing is offered.
        node.run(|state| async move {
            api::save_my_profile(
                &state,
                "Tess".into(),
                String::new(),
                None,
                None,
                "private".into(),
            )
            .await
        });
        let server = discovery("Commons", Vec::new(), Vec::new());
        let reports = || {
            let sent = server.requests();
            sent.iter().filter(|r| *r == "POST /api/v1/reports").count()
        };

        let (window, app) = open(cx, node.take_events());
        let cache = app.read_with(cx, |app, _| app.cache().clone());
        let profile = bea.clone();
        cx.update(|cx| crate::app::open_profile(profile, cx));
        let report_post = format!("report-{}", post.id);
        let more = format!("more-{}", post.id);
        wait_until(cx, |cx| shows(window, &more, cx));
        assert!(!shows(window, "report-user", cx));
        click(window, &more, cx);
        cx.run_until_parked();
        assert!(shows(window, &format!("link-{}", post.id), cx));
        assert!(!shows(window, &report_post, cx));
        click(window, &more, cx);
        cx.run_until_parked();

        // With a server, both are.
        let url = server.url().to_string();
        node.run(move |state| async move { api::add_server(&state, url).await });
        cache.update(cx, |cache, cx| cache.reload_reporting(cx));
        wait_until(cx, |cx| shows(window, "report-user", cx));
        click(window, &more, cx);
        cx.run_until_parked();
        assert!(shows(window, &report_post, cx));

        // A report needs a reason, and says where it goes.
        click(window, &report_post, cx);
        wait_until(cx, |cx| shows(window, "report-reason-spam", cx));
        click(window, "report-send", cx);
        cx.run_until_parked();
        assert_eq!(reports(), 0);
        click(window, "report-reason-spam", cx);
        click(window, "report-send", cx);
        wait_until(cx, |cx| shows(window, "report-sent", cx));
        assert_eq!(reports(), 1);
        click(window, "report-close", cx);
        wait_until(cx, |cx| !shows(window, "report-sent", cx));
        let blocked = |node: &TestNode| {
            let pubkey = bea.clone();
            node.run(move |state| async move { api::is_blocked(&state, pubkey).await })
        };
        assert!(!blocked(&node));

        // Reporting the user, and blocking them from the dialog.
        click(window, "report-user", cx);
        wait_until(cx, |cx| shows(window, "report-reason-harassment", cx));
        click(window, "report-reason-harassment", cx);
        click(window, "report-send", cx);
        wait_until(cx, |cx| shows(window, "report-block", cx));
        assert_eq!(reports(), 2);
        click(window, "report-block", cx);
        wait_until(cx, |cx| !shows(window, "report-sent", cx));
        assert!(blocked(&node));
    }
}
