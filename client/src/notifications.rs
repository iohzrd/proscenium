//! System notifications: a direct message that the node allows a notification for, unless
//! its conversation is on screen in the active window, and a mention, unless the Activity
//! page is. They go through GPUI's `show_system_notification`, which the desktop
//! platforms implement and the vendored gpui-mobile implements on Android.
//!
//! The tag of a message's notification names its conversation, so a newer message from
//! the same peer replaces it where the platform supports that (Android). A tap on a
//! notification opens the conversation or the post it is about (`Subject`). Once the
//! conversation, or the Activity page, is read in the app, its notifications are dismissed
//! (`conversation_read`, `mentions_read`).
//!
//! Every tag also names the account it was shown for. Android keeps notifications after
//! the process ended, so one shown before an account switch or a recovery can be tapped
//! in another account, where opening the conversation would have the user answer from the
//! wrong identity: such a tap opens nothing.

use crate::app::{open_conversation, open_thread};
use crate::bridge::Node;
use crate::translate::tr;
use gpui_kit::{App, Global, SystemNotification};
use node::api;
use protocol::{Id, Post, Pubkey, StoredMessage, short_id, truncate_chars};
use std::collections::HashSet;

/// Most characters of a message or post that a notification shows.
const BODY_CHARS: usize = 100;

/// What a notification is about, which its tag names.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Subject {
    /// The conversation with this user.
    Conversation(Pubkey),
    /// This post.
    Post(Id),
    /// This call, coming in.
    Call(Id),
    /// The follow request of this user.
    FollowRequest(Pubkey),
}

impl Subject {
    /// The tag of its notification in the account `own`.
    fn tag(&self, own: &Pubkey) -> String {
        match self {
            Subject::Conversation(peer) => format!("{own}/{MESSAGE_TAG}{peer}"),
            Subject::Post(id) => format!("{own}/{MENTION_TAG}{id}"),
            Subject::Call(id) => format!("{own}/{CALL_TAG}{id}"),
            Subject::FollowRequest(pubkey) => format!("{own}/{FOLLOW_REQUEST_TAG}{pubkey}"),
        }
    }

    /// The subject of `tag`, if it is a notification of the account `own`.
    fn from_tag(tag: &str, own: &Pubkey) -> Option<Self> {
        let tag = tag.strip_prefix(&format!("{own}/"))?;
        if let Some(peer) = tag.strip_prefix(MESSAGE_TAG) {
            return peer.parse().ok().map(Subject::Conversation);
        }
        if let Some(id) = tag.strip_prefix(CALL_TAG) {
            return id.parse().ok().map(Subject::Call);
        }
        if let Some(pubkey) = tag.strip_prefix(FOLLOW_REQUEST_TAG) {
            return pubkey.parse().ok().map(Subject::FollowRequest);
        }
        tag.strip_prefix(MENTION_TAG)?
            .parse()
            .ok()
            .map(Subject::Post)
    }

    /// Show it.
    fn open(self, cx: &mut App) {
        match self {
            Subject::Conversation(peer) => open_conversation(peer, cx),
            Subject::Post(id) => open_thread(id, cx),
            // The call shows over every page of the app, which the tap brought up.
            Subject::Call(_) => {}
            Subject::FollowRequest(_) => crate::app::open_follow_requests(cx),
        }
    }
}

/// The account whose notifications are shown: none before the node runs.
fn own(cx: &App) -> Option<Pubkey> {
    cx.try_global::<Node>().map(|node| node.pubkey().clone())
}

/// The tags of the notifications shown and not dismissed yet.
#[derive(Default)]
struct Shown(HashSet<String>);

impl Global for Shown {}

/// Dismiss the notifications of `tags` that are shown.
fn dismiss(cx: &mut App, tags: impl FnOnce(&HashSet<String>) -> Vec<String>) {
    let Some(shown) = cx.try_global::<Shown>() else {
        return;
    };
    let tags = tags(&shown.0);
    if tags.is_empty() {
        return;
    }
    for tag in tags {
        cx.global_mut::<Shown>().0.remove(&tag);
        cx.dismiss_system_notification(&tag).detach();
    }
}

/// The conversation with `peer` was read in the app: dismiss its notification.
pub fn conversation_read(peer: &Pubkey, cx: &mut App) {
    dismiss_subject(Subject::Conversation(peer.clone()), cx);
}

/// Dismiss the notification of `subject` if it is shown.
fn dismiss_subject(subject: Subject, cx: &mut App) {
    let Some(own) = own(cx) else {
        return;
    };
    let tag = subject.tag(&own);
    dismiss(cx, |shown| {
        if shown.contains(&tag) {
            vec![tag]
        } else {
            Vec::new()
        }
    });
}

/// Dismiss the shown notifications whose subject's tag starts with `kind`.
fn dismiss_kind(kind: &str, cx: &mut App) {
    let Some(own) = own(cx) else {
        return;
    };
    let prefix = format!("{own}/{kind}");
    dismiss(cx, |shown| {
        shown
            .iter()
            .filter(|tag| tag.starts_with(&prefix))
            .cloned()
            .collect()
    });
}

/// The Activity page was read in the app: dismiss the notifications of mentions.
pub fn mentions_read(cx: &mut App) {
    dismiss_kind(MENTION_TAG, cx);
}

const MESSAGE_TAG: &str = "message-";
const MENTION_TAG: &str = "mention-";
const CALL_TAG: &str = "call-";
const FOLLOW_REQUEST_TAG: &str = "follow-request-";

/// Give the platform the app's identity, which notifications need, and on Android ask for
/// the permission to post them. A tap on a notification opens what it is about.
pub fn init(cx: &mut App) {
    cx.set_app_identity(crate::APP_ID, crate::APP_NAME);
    cx.on_system_notification_response(|response, cx| {
        let subject = own(cx).and_then(|own| Subject::from_tag(&response.tag, &own));
        match subject {
            Some(subject) => subject.open(cx),
            None => log::warn!("a tap on a notification of another account or an unknown one"),
        }
    });
    #[cfg(target_os = "android")]
    cx.spawn(async move |cx| {
        match gpui_mobile::android::notifications::request_permission().await {
            Ok(status) => log::info!("notification permission: {status:?}"),
            Err(e) => log::warn!("asking for the notification permission: {e}"),
        }
        // Android drops what is posted before the user allows notifications, the
        // notification of the background service among it: post that one again.
        cx.update(crate::background::init);
    })
    .detach();
}

/// Notify of `message` from `from`. The text of a stranger's message is not shown
/// outside the app.
pub fn message(from: Pubkey, message: &StoredMessage, stranger: bool, cx: &mut App) {
    let body = if stranger {
        tr!("New message request").to_string()
    } else {
        excerpt(&message.content, &tr!("Sent a message"))
    };
    let subject = Subject::Conversation(from.clone());
    show(from, |name| name, subject, body, cx);
}

/// Notify of `post`, which mentions the user.
pub fn mention(post: &Post, cx: &mut App) {
    let body = excerpt(&post.content, &tr!("Mentioned you in a post"));
    let subject = Subject::Post(post.id.clone());
    show(
        post.author.clone(),
        |name| tr!("{name} mentioned you", name = name).to_string(),
        subject,
        body,
        cx,
    );
}

/// Notify of the call `call_id` coming in from `from`.
pub fn incoming_call(from: Pubkey, call_id: &Id, cx: &mut App) {
    let subject = Subject::Call(call_id.clone());
    let body = tr!("Incoming call").to_string();
    show(
        from,
        |name| tr!("{name} is calling", name = name).to_string(),
        subject,
        body,
        cx,
    );
}

/// The call `call_id` is no longer coming in: answered, declined or over.
pub fn call_ended(call_id: &Id, cx: &mut App) {
    dismiss_subject(Subject::Call(call_id.clone()), cx);
}

/// The follow requests were shown in the app: their notifications are dismissed.
pub fn follow_requests_read(cx: &mut App) {
    dismiss_kind(FOLLOW_REQUEST_TAG, cx);
}

/// Notify of the follow request of `from`.
pub fn follow_request(from: Pubkey, cx: &mut App) {
    let subject = Subject::FollowRequest(from.clone());
    let body = tr!("Wants to follow you").to_string();
    show(from, |name| name, subject, body, cx);
}

/// The first `BODY_CHARS` characters of `text`, or `fallback` when it is empty.
fn excerpt(text: &str, fallback: &str) -> String {
    match truncate_chars(text, BODY_CHARS) {
        "" => fallback.to_string(),
        text => text.to_string(),
    }
}

/// Show a notification titled after the display name of `pubkey`, once it is read.
fn show(
    pubkey: Pubkey,
    title: impl FnOnce(String) -> String + 'static,
    subject: Subject,
    body: String,
    cx: &mut App,
) {
    let node = Node::global(cx);
    let own = node.pubkey().clone();
    let tag = subject.tag(&own);
    let short = short_id(&pubkey).to_string();
    let you = tr!("You");
    // "You", the stored profile's name, or the short id.
    let name = node.call(move |state| async move {
        if pubkey == own {
            return Ok(you.to_string());
        }
        Ok(
            match api::get_remote_profile(&state, pubkey.clone()).await {
                Ok(Some(profile)) if !profile.display_name.is_empty() => profile.display_name,
                _ => short_id(&pubkey).to_string(),
            },
        )
    });
    cx.spawn(async move |cx| {
        let name = name.await.unwrap_or(short);
        cx.update(|cx| {
            cx.default_global::<Shown>().0.insert(tag.clone());
            cx.show_system_notification(SystemNotification {
                tag: tag.into(),
                title: title(name).into(),
                body: body.into(),
                actions: Vec::new(),
            })
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::open_conversation;
    use crate::app::tests::{click, open, shows};
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::{AnyWindowHandle, AppContext, TestAppContext, VisualTestContext};
    use node::host::AppEvent;
    use protocol::test_util::*;

    /// The notifications shown so far, as (tag, title, body).
    fn shown(cx: &TestAppContext) -> Vec<(String, String, String)> {
        cx.shown_system_notifications()
            .into_iter()
            .map(|n| (n.tag.to_string(), n.title.to_string(), n.body.to_string()))
            .collect()
    }

    /// The app's active window, with the identity notifications need.
    fn active_app(cx: &mut TestAppContext, node: &mut TestNode) -> AnyWindowHandle {
        let (window, _) = open(cx, node.take_events());
        cx.update(init);
        // The test platform leaves a new window inactive until something activates it.
        cx.update_window(window, |_, window, _| window.activate_window())
            .expect("app window");
        window
    }

    /// Whether `node` stores the message `content` from `peer` as read.
    fn read(node: &TestNode, peer: &Pubkey, content: &str) -> bool {
        let peer = peer.clone();
        let messages = node.run(move |state| async move {
            api::get_dm_messages(&state, peer, None, None, None).await
        });
        messages.iter().any(|m| m.content == content && m.read)
    }

    fn message(from: &Pubkey, content: &str) -> StoredMessage {
        StoredMessage {
            id: Id::random(),
            conversation_id: "conversation".into(),
            from_pubkey: from.clone(),
            to_pubkey: pk("me"),
            content: content.into(),
            timestamp: 1,
            media: Vec::new(),
            read: false,
            delivered: true,
            reply_to: None,
        }
    }

    fn received(from: &Pubkey, content: &str, stranger: bool, notify: bool) -> AppEvent {
        AppEvent::DmReceived {
            from: from.clone(),
            message: message(from, content),
            stranger,
            notify,
        }
    }

    fn mentioned(author: &Pubkey, id: &Id, content: &str) -> AppEvent {
        AppEvent::MentionedInPost(Post {
            id: id.clone(),
            author: author.clone(),
            content: content.into(),
            timestamp: 1,
            media: Vec::new(),
            reply_to: None,
            reply_to_author: None,
            quote_of: None,
            quote_of_author: None,
            signature: Signature::default(),
        })
    }

    #[gpui_kit::test]
    fn a_call_notifies_while_the_window_is_inactive_until_it_stops_coming_in(
        cx: &mut TestAppContext,
    ) {
        use node::types::{CallEvent, CallState};
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let window = active_app(cx, &mut node);
        let bea = pk("bea");
        let call = |state: CallState, call_id: &Id| {
            AppEvent::CallState(CallEvent {
                call_id: call_id.clone(),
                peer_pubkey: bea.clone(),
                state,
            })
        };
        // In the active window the call shows in the app only.
        cx.run_until_parked();
        let active = cx
            .update_window(window, |_, window, _| window.is_window_active())
            .unwrap();
        assert!(active);
        let first = Id::random();
        node.emit(call(CallState::Incoming, &first));
        cx.run_until_parked();
        assert!(shown(cx).is_empty(), "{:?}", shown(cx));

        VisualTestContext::from_window(window, cx).deactivate_window();
        let second = Id::random();
        node.emit(call(CallState::Incoming, &second));
        let own = node.pubkey();
        let tag = format!("{own}/call-{second}");
        wait_until(cx, |cx| shown(cx).len() == 1);
        assert_eq!(shown(cx)[0].0, tag);
        node.emit(call(CallState::Ended, &second));
        wait_until(cx, |cx| {
            cx.dismissed_system_notifications() == [tag.as_str()]
        });

        // A follow request notifies too, and a tap opens the requests.
        node.emit(AppEvent::FollowRequestReceived(bea.clone()));
        let tag = format!("{own}/follow-request-{bea}");
        wait_until(cx, |cx| shown(cx).len() == 2);
        assert_eq!(shown(cx)[1].0, tag);
        cx.simulate_system_notification_response(gpui_kit::SystemNotificationResponse {
            tag: tag.into(),
            action_id: None,
        });
        wait_until(cx, |cx| shows(window, "follows-list", cx));
    }

    #[gpui_kit::test]
    fn a_message_notifies_unless_its_conversation_is_on_screen(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        node.befriend(&peer);
        let window = active_app(cx, &mut node);
        let (tess, bea) = (node.pubkey(), peer.pubkey());
        let send = |content: &str| {
            let (to, content) = (tess.clone(), content.to_string());
            peer.run(
                move |state| async move { api::send_dm(&state, to, content, None, None).await },
            );
        };
        let tag = format!("{tess}/message-{bea}");

        // The Feed page is shown.
        send("Hi Tess");
        wait_until(cx, |cx| shown(cx).len() == 1);
        assert_eq!(shown(cx), [(tag.clone(), "Bea".into(), "Hi Tess".into())]);

        // The conversation is on screen in the active window: no notification.
        cx.update(|cx| open_conversation(bea.clone(), cx));
        wait_until(cx, |cx| shows(window, "dm-peer", cx));
        // Read in the app, the conversation's notification is dismissed.
        wait_until(cx, |cx| {
            cx.dismissed_system_notifications() == [tag.as_str()]
        });
        send("Still here");
        wait_until(cx, |_| read(&node, &bea, "Still here"));
        cx.run_until_parked();
        assert_eq!(shown(cx).len(), 1);

        // In an inactive window the conversation is not being read.
        VisualTestContext::from_window(window, cx).deactivate_window();
        send("Hello?");
        wait_until(cx, |cx| shown(cx).len() == 2);
        assert_eq!(shown(cx)[1], (tag.clone(), "Bea".into(), "Hello?".into()));
        // The newer message's notification replaced the older one.
        assert_eq!(cx.delivered_system_notifications().len(), 1);
        // Back in the window, the message is read and its notification dismissed.
        cx.update_window(window, |_, window, _| window.activate_window())
            .unwrap();
        wait_until(cx, |cx| cx.dismissed_system_notifications().len() == 2);
    }

    #[gpui_kit::test]
    fn what_notifications_show_of_messages_and_mentions(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let window = active_app(cx, &mut node);
        let stranger = pk("stranger");
        let short = short_id(&stranger).to_string();
        let own = node.pubkey();
        let tag = format!("{own}/message-{stranger}");

        // A stranger's text stays out of the notification.
        node.emit(received(&stranger, "Buy now", true, true));
        wait_until(cx, |cx| shown(cx).len() == 1);
        assert_eq!(
            shown(cx)[0],
            (tag.clone(), short.clone(), "New message request".into())
        );

        // A message the node does not allow a notification for shows none; an empty one
        // is described, and a long one cut short.
        node.emit(received(&stranger, "Quiet", true, false));
        node.emit(received(&stranger, "", false, true));
        wait_until(cx, |cx| shown(cx).len() == 2);
        assert_eq!(
            shown(cx)[1],
            (tag.clone(), short.clone(), "Sent a message".into())
        );
        node.emit(received(&stranger, &"é".repeat(150), false, true));
        wait_until(cx, |cx| shown(cx).len() == 3);
        assert_eq!(shown(cx)[2].2, "é".repeat(BODY_CHARS));

        // A mention, off the Activity page.
        node.emit(mentioned(&stranger, &id("p1"), "Hello @Tess"));
        wait_until(cx, |cx| shown(cx).len() == 4);
        assert_eq!(
            shown(cx)[3],
            (
                format!("{own}/mention-{}", id("p1")),
                format!("{short} mentioned you"),
                "Hello @Tess".into()
            )
        );
        node.emit(mentioned(&stranger, &id("p2"), ""));
        wait_until(cx, |cx| shown(cx).len() == 5);
        assert_eq!(shown(cx)[4].2, "Mentioned you in a post");

        // On the Activity page in the active window a mention shows none. The message
        // after it shows that the mention was handled.
        click(window, "nav-activity", cx);
        // Read there, the mentions' notifications are dismissed.
        wait_until(cx, |cx| {
            let dismissed = cx.dismissed_system_notifications();
            dismissed.len() == 2
                && dismissed
                    .iter()
                    .all(|tag| tag.starts_with(&format!("{own}/{MENTION_TAG}")))
        });
        node.emit(mentioned(&stranger, &id("p3"), "Seen"));
        node.emit(received(&stranger, "After", false, true));
        wait_until(cx, |cx| shown(cx).len() == 6);
        assert_eq!(shown(cx)[5].2, "After");
        let seen = format!("{own}/mention-{}", id("p3"));
        assert!(!shown(cx).iter().any(|(tag, ..)| *tag == seen));
    }

    #[gpui_kit::test]
    fn a_tap_on_a_notification_opens_what_it_is_about(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let window = active_app(cx, &mut node);
        let post = node.run(|state| async move {
            api::create_post(&state, api::NewPost::text("Hello @Tess")).await
        });
        let stranger = pk("stranger");
        node.emit(received(&stranger, "Hi", false, true));
        wait_until(cx, |cx| shown(cx).len() == 1);
        let tap = |tag: String, cx: &mut TestAppContext| {
            cx.simulate_system_notification_response(gpui_kit::SystemNotificationResponse {
                tag: tag.into(),
                action_id: None,
            });
            cx.run_until_parked();
        };

        tap(shown(cx)[0].0.clone(), cx);
        wait_until(cx, |cx| shows(window, "dm-peer", cx));

        tap(Subject::Post(post.id.clone()).tag(&node.pubkey()), cx);
        wait_until(cx, |cx| shows(window, &format!("text-{}", post.id), cx));
        // An unknown tag opens nothing, nor does one of another account.
        tap("other".into(), cx);
        click(window, "nav-feed", cx);
        tap(
            Subject::Conversation(stranger.clone()).tag(&pk("other account")),
            cx,
        );
        assert!(!shows(window, "dm-peer", cx));
    }

    #[test]
    fn tags_name_their_subject_and_account() {
        let own = pk("own");
        for subject in [Subject::Conversation(pk("peer")), Subject::Post(id("p1"))] {
            assert_eq!(
                Subject::from_tag(&subject.tag(&own), &own),
                Some(subject.clone())
            );
            assert_eq!(Subject::from_tag(&subject.tag(&pk("other")), &own), None);
        }
        assert_eq!(
            Subject::from_tag(&format!("{own}/message-nonsense"), &own),
            None
        );
        assert_eq!(Subject::from_tag("other", &own), None);
    }
}
