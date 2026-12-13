//! `proscenium://` links: a link to a profile, `proscenium://profile/<pubkey>` (or
//! `user/<pubkey>`) with an optional `transport=<node id>` that the profile follows
//! through when the node knows no device of the user, and a link to a post,
//! `proscenium://post/<author>/<id>`. Anything else is ignored.
//!
//! Links reach the app as `Incoming` messages: from the platform (Android intents,
//! macOS), from the command line, and from a second launch of the app on Linux
//! (`single_instance`) and Windows (`windows_instance`).

use crate::app::{open_post_link, open_profile_link};
use gpui_kit::App;
use protocol::{Id, Pubkey};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use url::Url;

/// The URL scheme of the app's links.
pub const SCHEME: &str = "proscenium";

/// What reaches the running app from outside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Incoming {
    /// A link to open.
    Link(String),
    /// Another launch of the app, with the link it was started with: the window comes
    /// to the front.
    #[cfg(any(target_os = "linux", windows))]
    Relaunch(Option<String>),
}

/// The profile a link names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileLink {
    pub pubkey: Pubkey,
    /// A node ID of the user's device to follow them through.
    pub transport: Option<Pubkey>,
}

/// The profile `link` names, if it is a `proscenium://` profile link.
pub fn parse(link: &str) -> Option<ProfileLink> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != SCHEME || !matches!(url.host_str(), Some("profile" | "user")) {
        return None;
    }
    let pubkey = url.path().strip_prefix('/')?.parse().ok()?;
    let transport = url
        .query_pairs()
        .find(|(key, _)| key == "transport")
        .and_then(|(_, value)| value.parse().ok());
    Some(ProfileLink { pubkey, transport })
}

/// The post a link names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostLink {
    pub author: Pubkey,
    pub id: Id,
}

/// The post `link` names, if it is a `proscenium://` post link.
pub fn parse_post(link: &str) -> Option<PostLink> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != SCHEME || url.host_str() != Some("post") {
        return None;
    }
    let (author, id) = url.path().strip_prefix('/')?.split_once('/')?;
    Some(PostLink {
        author: author.parse().ok()?,
        id: id.parse().ok()?,
    })
}

/// The profile a scanned code names: as `parse`, but a code whose `transport` is not a
/// node ID is refused rather than read without it.
pub fn parse_scanned(text: &str) -> Option<ProfileLink> {
    let link = parse(text)?;
    let named = Url::parse(text)
        .ok()?
        .query_pairs()
        .any(|(key, _)| key == "transport");
    (link.transport.is_some() || !named).then_some(link)
}

/// The link among the command-line arguments `args` (the program first): the only
/// argument, if it is a `proscenium:` URL, which is how the desktop starts the app for a
/// link.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn from_args(args: &[String]) -> Option<String> {
    match args {
        [_, link] if Url::parse(link).is_ok_and(|url| url.scheme() == SCHEME) => Some(link.clone()),
        _ => None,
    }
}

/// Where `Incoming` messages are sent from.
pub fn channel() -> (UnboundedSender<Incoming>, UnboundedReceiver<Incoming>) {
    tokio::sync::mpsc::unbounded_channel()
}

/// Act on the messages from `incoming` for as long as the app runs.
pub fn listen(mut incoming: UnboundedReceiver<Incoming>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Some(message) = incoming.recv().await {
            cx.update(|cx| receive(message, cx));
        }
    })
    .detach();
}

fn receive(message: Incoming, cx: &mut App) {
    match message {
        Incoming::Link(link) => open(&link, cx),
        #[cfg(any(target_os = "linux", windows))]
        Incoming::Relaunch(link) => {
            cx.activate(true);
            if let Some(window) = cx.windows().into_iter().next() {
                let _ = window.update(cx, |_, window, _| window.activate_window());
            }
            if let Some(link) = link {
                open(&link, cx);
            }
        }
    }
}

/// Show the profile or the post `link` names; other links are ignored.
fn open(link: &str, cx: &mut App) {
    if let Some(ProfileLink { pubkey, transport }) = parse(link) {
        open_profile_link(pubkey, transport, cx);
    } else if let Some(PostLink { author, id }) = parse_post(link) {
        open_post_link(author, id, cx);
    } else {
        log::info!("ignoring the link {link}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::test_util::*;

    #[test]
    fn profile_links_are_read() {
        // Keys with hex letters, which an uppercase link changes.
        let (a, b) = (pk("zz"), pk("b"));
        let link = |text: &str| parse(text);
        let profile = |pubkey: &Pubkey, transport: Option<&Pubkey>| {
            Some(ProfileLink {
                pubkey: pubkey.clone(),
                transport: transport.cloned(),
            })
        };
        assert_eq!(
            link(&format!("proscenium://profile/{a}")),
            profile(&a, None)
        );
        assert_eq!(
            link(&format!("proscenium://user/{a}?transport={b}")),
            profile(&a, Some(&b))
        );
        // The scheme is not case-sensitive; the host is.
        assert_eq!(
            link(&format!("PROSCENIUM://profile/{a}")),
            profile(&a, None)
        );
        assert_eq!(link(&format!("proscenium://Profile/{a}")), None);
        // A transport that is no node ID is left out.
        assert_eq!(
            link(&format!(
                "proscenium://profile/{a}?transport=x&transport={b}"
            )),
            profile(&a, None)
        );
        for other in [
            format!("https://profile/{a}"),
            format!("proscenium://post/{a}"),
            format!("proscenium://profile/{}", a.to_string().to_uppercase()),
            format!("proscenium://profile/{a}/more"),
            "proscenium://profile/".to_string(),
            "proscenium://profile".to_string(),
            "not a link".to_string(),
        ] {
            assert_eq!(link(&other), None, "{other}");
        }

        // A link to a post is no link to a profile.
        let id = Id::from_bytes([7; Id::LEN]);
        assert_eq!(link(&format!("proscenium://post/{a}/{id}")), None);

        // A scanned code with a transport that is no node ID is refused.
        assert_eq!(
            parse_scanned(&format!("proscenium://user/{a}?transport={b}")),
            profile(&a, Some(&b))
        );
        assert_eq!(
            parse_scanned(&format!("proscenium://profile/{a}")),
            profile(&a, None)
        );
        assert_eq!(
            parse_scanned(&format!("proscenium://profile/{a}?transport=x")),
            None
        );
        assert_eq!(parse_scanned("not a link"), None);
    }

    #[test]
    fn post_links_are_read() {
        let (a, id) = (pk("zz"), Id::from_bytes([0xab; Id::LEN]));
        let post = Some(PostLink {
            author: a.clone(),
            id: id.clone(),
        });
        assert_eq!(parse_post(&format!("proscenium://post/{a}/{id}")), post);
        assert_eq!(parse_post(&format!("PROSCENIUM://post/{a}/{id}?x=1")), post);
        for other in [
            format!("https://post/{a}/{id}"),
            format!("proscenium://profile/{a}/{id}"),
            format!("proscenium://post/{a}"),
            format!("proscenium://post/{a}/"),
            format!("proscenium://post/{a}/{id}/more"),
            format!("proscenium://post/{id}/{a}"),
            format!("proscenium://post/{a}/{}", id.to_string().to_uppercase()),
            "proscenium://post/1".to_string(),
        ] {
            assert_eq!(parse_post(&other), None, "{other}");
        }
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    fn the_desktop_starts_the_app_with_the_link_as_its_only_argument() {
        let args = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let link = format!("proscenium://profile/{}", pk("a"));
        assert_eq!(from_args(&args(&["app", &link])), Some(link.clone()));
        assert_eq!(from_args(&args(&["app"])), None);
        assert_eq!(from_args(&args(&["app", &link, "more"])), None);
        assert_eq!(from_args(&args(&["app", "https://example.com"])), None);
    }

    #[cfg(target_os = "linux")]
    #[gpui_kit::test]
    fn a_link_opens_the_profile_which_follows_through_the_device_it_names(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use crate::app::tests::{click, open, shows};
        use crate::test_node::{TestNode, wait_until};
        use gpui_kit::{AppContext, TestAppContext};
        use node::api;

        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        peer.set_profile("Bea");
        // The node can reach Bea's device but knows of no device of hers.
        node.introduce(&peer);
        let (window, app) = open(cx, node.take_events());
        let (sender, receiver) = channel();
        cx.update(|cx| listen(receiver, cx));
        let active = |cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, _| window.is_window_active())
                .expect("app window")
        };
        let shown_profile = |cx: &mut TestAppContext| {
            app.read_with(cx, |app, cx| {
                app.profile().map(|p| p.read(cx).pubkey().clone())
            })
        };
        assert!(!active(cx));

        // Another launch brings the window to the front; a link to no profile is ignored.
        sender
            .send(Incoming::Link("proscenium://post/1".into()))
            .expect("sent");
        sender.send(Incoming::Relaunch(None)).expect("sent");
        wait_until(cx, active);
        assert_eq!(shown_profile(cx), None);

        let bea = peer.pubkey();
        let link = format!("proscenium://profile/{bea}?transport={}", peer.node_id());
        sender.send(Incoming::Relaunch(Some(link))).expect("sent");
        wait_until(cx, |cx| shown_profile(cx).as_ref() == Some(&bea));
        wait_until(cx, |cx| shows(window, "follow", cx));
        click(window, "follow", cx);
        let follows = |node: &TestNode| {
            node.run(|state| async move { api::get_follows(&state).await })
                .into_iter()
                .map(|follow| follow.pubkey)
                .collect::<Vec<_>>()
        };
        wait_until(cx, |_| follows(&node) == [bea.clone()]);
    }
}
