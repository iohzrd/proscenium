//! Links to a profile or a post: the `proscenium://` links the app opens, and the paths of
//! their pages on a discovery server. Keys and ids are lowercase hex, which a URL holds
//! unescaped.

use crate::ids::{Id, Pubkey};

/// The URL scheme of the app's links.
pub const APP_SCHEME: &str = "proscenium";

/// The app's link to the profile of `pubkey`. With `transport`, the node ID of a device of
/// the user, an app that knows no device of theirs can follow them through that device.
pub fn profile_link(pubkey: &Pubkey, transport: Option<&Pubkey>) -> String {
    match transport {
        Some(transport) => format!("{APP_SCHEME}://profile/{pubkey}?transport={transport}"),
        None => format!("{APP_SCHEME}://profile/{pubkey}"),
    }
}

/// The app's link to the post `id` of `author`.
pub fn post_link(author: &Pubkey, id: &Id) -> String {
    format!("{APP_SCHEME}://post/{author}/{id}")
}

/// The path of the page of the user `pubkey` on a discovery server.
pub fn user_page_path(pubkey: &Pubkey) -> String {
    format!("/user/{pubkey}")
}

/// The path of the page of the post `id` of `author` on a discovery server.
pub fn post_page_path(author: &Pubkey, id: &Id) -> String {
    format!("/post/{author}/{id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::pk;

    #[test]
    fn links_name_the_key_and_the_id_in_hex() {
        let (user, device) = (pk("user"), pk("device"));
        let id = Id::from_bytes([0xab; Id::LEN]);
        assert_eq!(
            profile_link(&user, None),
            format!("proscenium://profile/{user}")
        );
        assert_eq!(
            profile_link(&user, Some(&device)),
            format!("proscenium://profile/{user}?transport={device}")
        );
        assert_eq!(
            post_link(&user, &id),
            format!("proscenium://post/{user}/{}", "ab".repeat(16))
        );
        assert_eq!(user_page_path(&user), format!("/user/{user}"));
        assert_eq!(post_page_path(&user, &id), format!("/post/{user}/{id}"));
    }
}
