use crate::cache::Cache;
use crate::post::post_card;
use crate::util::{AUTO_FETCH_MAX_BYTES, is_image, mentions};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::{
    AnyElement, App, Context, Entity, IntoElement, ListAlignment, ListState, ParentElement, Styled,
    div, list, px,
};
use proscenium_types::Post;
use std::collections::HashSet;

/// A new page is wanted when the last visible post is this close to the end.
const LOAD_MORE_THRESHOLD: usize = 5;

/// Posts newest first, by timestamp and then id, in a virtual list.
pub struct PostList {
    posts: Vec<Post>,
    list: ListState,
}

impl PostList {
    /// An empty list owned by the view `V`, where `list_of` finds it. `near_end` runs on
    /// `V` when the list scrolls to within a few posts of its end.
    pub fn new<V: 'static>(
        list_of: fn(&V) -> &PostList,
        near_end: fn(&mut V, &mut Context<V>),
        cx: &mut Context<V>,
    ) -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(1000.));
        let view = cx.weak_entity();
        list.set_scroll_handler(move |event, _, cx| {
            let last_visible = event.visible_range.end;
            let view = view.clone();
            // The list is borrowed while it reports a scroll; changing it has to wait.
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| {
                    if last_visible + LOAD_MORE_THRESHOLD >= list_of(this).posts.len() {
                        near_end(this, cx);
                    }
                });
            });
        });
        Self {
            posts: Vec::new(),
            list,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.posts.is_empty()
    }

    #[cfg(test)]
    pub fn posts(&self) -> &[Post] {
        &self.posts
    }

    pub fn last(&self) -> Option<&Post> {
        self.posts.last()
    }

    pub fn clear(&mut self) {
        self.posts.clear();
        self.list.reset(0);
    }

    /// Insert the posts of `posts` that are newer than every shown post at the top.
    /// Returns the inserted posts.
    pub fn add_newer(&mut self, posts: Vec<Post>) -> &[Post] {
        let shown: HashSet<&str> = self.posts.iter().map(|p| p.id.as_str()).collect();
        let newest = self.posts.first().map(|p| (p.timestamp, p.id.clone()));
        let mut fresh: Vec<Post> = posts
            .into_iter()
            .filter(|p| !shown.contains(p.id.as_str()))
            .filter(|p| {
                newest
                    .as_ref()
                    .is_none_or(|(ts, id)| (p.timestamp, &p.id) > (*ts, id))
            })
            .collect();
        sort_newest_first(&mut fresh);
        let count = fresh.len();
        self.posts.splice(0..0, fresh);
        self.list.splice(0..0, count);
        &self.posts[..count]
    }

    /// Remove the reposts of `target` by `author`. Returns whether any was shown.
    pub fn drop_reposts(&mut self, author: &str, target: &str) -> bool {
        let mut dropped = false;
        for ix in (0..self.posts.len()).rev() {
            let post = &self.posts[ix];
            if post.author == author
                && post.quote_of.as_deref() == Some(target)
                && post.content.is_empty()
                && post.media.is_empty()
            {
                self.posts.remove(ix);
                self.list.splice(ix..ix + 1, 0);
                dropped = true;
            }
        }
        dropped
    }

    /// Add a page of older posts at the end, without those already shown. Returns the
    /// added posts.
    pub fn append(&mut self, posts: Vec<Post>) -> &[Post] {
        let shown: HashSet<&str> = self.posts.iter().map(|p| p.id.as_str()).collect();
        let mut older: Vec<Post> = posts
            .into_iter()
            .filter(|p| !shown.contains(p.id.as_str()))
            .collect();
        sort_newest_first(&mut older);
        let start = self.posts.len();
        let count = older.len();
        self.posts.extend(older);
        self.list.splice(start..start, count);
        &self.posts[start..]
    }

    /// The list element, rendered by the view `V` where `list_of` finds this list.
    pub fn element<V: 'static>(
        &self,
        cache: &Entity<Cache>,
        list_of: fn(&V) -> &PostList,
        cx: &Context<V>,
    ) -> AnyElement {
        let cache = cache.clone();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                list(
                    self.list.clone(),
                    cx.processor(move |this, ix: usize, _, cx| {
                        post_card(&list_of(this).posts[ix], &cache, cx).into_any_element()
                    }),
                )
                .size_full(),
            )
            .vertical_scrollbar(&self.list)
            .into_any_element()
    }
}

fn sort_newest_first(posts: &mut [Post]) {
    posts.sort_by(|a, b| (b.timestamp, &b.id).cmp(&(a.timestamp, &a.id)));
}

/// Start loading the profiles and the automatically fetched images that `posts` show.
pub fn load_related(posts: &[Post], cache: &Entity<Cache>, cx: &mut App) {
    let mut pubkeys = Vec::new();
    let mut images = Vec::new();
    let ids: Vec<String> = posts.iter().map(|p| p.id.clone()).collect();
    for post in posts {
        pubkeys.push(post.author.clone());
        pubkeys.extend(post.reply_to_author.clone());
        pubkeys.extend(post.quote_of_author.clone());
        pubkeys.extend(mentions(&post.content).iter().map(|m| m.pubkey.to_string()));
        images.extend(
            post.media
                .iter()
                .filter(|m| is_image(&m.mime_type) && m.size <= AUTO_FETCH_MAX_BYTES)
                .map(|m| m.ticket.clone()),
        );
    }
    cache.update(cx, |cache, cx| {
        cache.load_profiles(pubkeys, cx);
        cache.load_engagement(ids, cx);
        for ticket in images {
            cache.load_image(ticket, Some(AUTO_FETCH_MAX_BYTES), cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AppContext, TestAppContext};

    struct Holder {
        posts: PostList,
    }

    fn post(id: &str, timestamp: u64) -> Post {
        Post {
            id: id.into(),
            author: String::new(),
            content: String::new(),
            timestamp,
            media: Vec::new(),
            reply_to: None,
            reply_to_author: None,
            quote_of: None,
            quote_of_author: None,
            signature: String::new(),
        }
    }

    fn ids(list: &PostList) -> Vec<&str> {
        list.posts.iter().map(|p| p.id.as_str()).collect()
    }

    #[gpui_kit::test]
    fn posts_stay_newest_first_without_duplicates(cx: &mut TestAppContext) {
        let holder = cx.new(|cx| Holder {
            posts: PostList::new(|this: &Holder| &this.posts, |_, _| {}, cx),
        });
        holder.update(cx, |holder, _| {
            let list = &mut holder.posts;
            let added: Vec<_> = list
                .add_newer(vec![post("b", 2), post("d", 4), post("c", 2)])
                .iter()
                .map(|p| p.id.clone())
                .collect();
            assert_eq!(added, ["d", "c", "b"]);
            // Only posts newer than the newest shown go on top.
            assert_eq!(list.add_newer(vec![post("e", 5), post("a", 1)]).len(), 1);
            assert_eq!(list.append(vec![post("a", 1), post("b", 2)]).len(), 1);
            assert_eq!(ids(list), ["e", "d", "c", "b", "a"]);
            assert_eq!(list.list.item_count(), 5);
            list.clear();
            assert!(list.is_empty());
            assert_eq!(list.list.item_count(), 0);
        });
    }
}
