//! The icons the app draws: gpui-component's default bundle, which its checkboxes,
//! dialogs, selects and inputs use, and the Lucide icons of the bottom navigation bar, of
//! the feed's pull-to-refresh indicator, of a video's poster, of the keys and links of a
//! profile and of a post's actions.

use gpui_kit::assets::{Assets, icon_assets};
use gpui_kit::{AssetSource, Result, SharedString};
use std::borrow::Cow;

icon_assets!(
    NavigationIcons,
    [
        House,
        MessageCircle,
        Compass,
        Radio,
        Users,
        RotateCw,
        Play,
        Copy,
        QrCode,
        Link,
        Repeat2,
        Heart,
        Bookmark,
        BookmarkCheck,
        Quote,
        Flag,
        Trash
    ]
);

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = NavigationIcons.load(path)? {
            return Ok(Some(bytes));
        }
        Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = Assets.list(path)?;
        paths.extend(NavigationIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::assets::IconName;

    #[test]
    fn the_icons_in_use_are_bundled() {
        let used = [
            IconName::House,
            IconName::Bell,
            IconName::MessageCircle,
            IconName::Compass,
            IconName::Radio,
            IconName::Ellipsis,
            IconName::User,
            IconName::Users,
            IconName::Settings,
            IconName::RotateCw,
            IconName::Play,
            IconName::Copy,
            IconName::QrCode,
            IconName::Link,
            IconName::Repeat2,
            IconName::Heart,
            IconName::Bookmark,
            IconName::BookmarkCheck,
            IconName::Quote,
            IconName::Flag,
            IconName::Trash,
            // gpui-component's own.
            IconName::Check,
            IconName::Close,
            IconName::ChevronDown,
        ];
        for icon in used {
            let path = icon.path();
            let svg = AppAssets.load(&path).expect("load").expect("bundled");
            assert!(svg.starts_with(b"<svg"), "{path}");
        }
        // Only the selected icons of the catalog are embedded.
        let unused = IconName::Camera.path();
        assert!(AppAssets.load(&unused).ok().flatten().is_none());
        let listed = AppAssets.list("icons/").expect("list");
        assert!(listed.iter().any(|path| *path == IconName::House.path()));
        assert!(listed.iter().any(|path| *path == IconName::Check.path()));
    }
}
