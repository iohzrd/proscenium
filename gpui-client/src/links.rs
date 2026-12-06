//! `proscenium://` links, as the Svelte layout's `handleDeepLink`: a link to a profile,
//! `proscenium://profile/<pubkey>` (or `user/<pubkey>`) with an optional
//! `transport=<node id>` that the profile follows through when the node knows no device
//! of the user. Anything else is ignored.
//!
//! Links reach the app as `Incoming` messages: from the platform (Android intents,
//! macOS), from the command line, and from a second launch of the app on Linux
//! (`single_instance`).

use crate::app::open_profile_link;
use gpui_kit::App;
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
    #[cfg(target_os = "linux")]
    Relaunch(Option<String>),
}

/// The profile a link names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileLink {
    pub pubkey: String,
    /// A node ID of the user's device to follow them through.
    pub transport: Option<String>,
}

/// The profile `link` names, if it is a `proscenium://` profile link.
pub fn parse(link: &str) -> Option<ProfileLink> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != SCHEME || !matches!(url.host_str(), Some("profile" | "user")) {
        return None;
    }
    let pubkey = url.path().strip_prefix('/')?;
    if !is_pubkey_format(pubkey) {
        return None;
    }
    let transport = url
        .query_pairs()
        .find(|(key, _)| key == "transport")
        .map(|(_, value)| value.into_owned())
        .filter(|transport| is_pubkey_format(transport));
    Some(ProfileLink {
        pubkey: pubkey.to_string(),
        transport,
    })
}

/// The profile a scanned code names, as the Svelte `ScannerModal` reads it: as `parse`,
/// but a code whose `transport` is not a node ID is refused rather than read without it.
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
        #[cfg(target_os = "linux")]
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

/// Show the profile `link` names; other links are ignored.
fn open(link: &str, cx: &mut App) {
    match parse(link) {
        Some(ProfileLink { pubkey, transport }) => open_profile_link(pubkey, transport, cx),
        None => log::info!("ignoring the link {link}"),
    }
}

/// 64 lowercase hexadecimal digits: the text form of a public key or node ID, as the
/// Svelte `isPubkeyFormat`.
fn is_pubkey_format(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_links_as_the_svelte_layout_reads_them() {
        let (a, b) = ("a".repeat(64), "0123456789abcdef".repeat(4));
        let link = |text: &str| parse(text);
        let profile = |pubkey: &str, transport: Option<&str>| {
            Some(ProfileLink {
                pubkey: pubkey.into(),
                transport: transport.map(Into::into),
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
            format!("proscenium://profile/{}", a.to_uppercase()),
            format!("proscenium://profile/{a}/more"),
            "proscenium://profile/".to_string(),
            "proscenium://profile".to_string(),
            "not a link".to_string(),
        ] {
            assert_eq!(link(&other), None, "{other}");
        }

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

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    fn the_desktop_starts_the_app_with_the_link_as_its_only_argument() {
        let args = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let link = format!("proscenium://profile/{}", "a".repeat(64));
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
        use proscenium_core::api;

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
                app.profile().map(|p| p.read(cx).pubkey().to_string())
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
