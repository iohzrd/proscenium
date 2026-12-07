use crate::cache::Cache;
use crate::composer::{ComposeTarget, Composer, ComposerEvent};
use crate::post::{CardActions, ClickHandler, is_repost, post_card};
use crate::util::{AUTO_FETCH_MAX_BYTES, is_image, mentions};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, ClickEvent, Context, Entity, FontWeight, IntoElement,
    ListAlignment, ListOffset, ListState, ParentElement, Styled, Subscription, TestSupportExt,
    Window, div, list, prelude::*, px,
};
use proscenium_types::Post;
use std::collections::HashSet;

/// A new page is wanted when the last visible post is this close to the end.
const LOAD_MORE_THRESHOLD: usize = 5;

/// A view that shows a `PostList`.
pub trait PostListOwner: Sized + 'static {
    fn posts(&self) -> &PostList;
    fn posts_mut(&mut self) -> &mut PostList;
    /// The list scrolled to within a few posts of its end.
    fn near_end(&mut self, cx: &mut Context<Self>);
}

/// Posts newest first, or oldest first in a thread, by timestamp and then id, in a
/// virtual list. A reply or quote composer can be open under one of them.
pub struct PostList {
    posts: Vec<Post>,
    /// Whether the first post is scrolled out of view.
    scrolled_away: bool,
    /// The post whose thread this list shows.
    thread: Option<String>,
    /// Whether cards name their author; a profile's list leaves out its owner.
    authors: bool,
    list: ListState,
    cache: Entity<Cache>,
    composing: Option<InlineComposer>,
    /// In a thread, the reply composer always shown under the replies heading.
    reply_composer: Option<Entity<Composer>>,
}

/// A composer under the post `card`.
struct InlineComposer {
    card: String,
    composer: Entity<Composer>,
    _events: Subscription,
}

impl PostList {
    /// An empty list owned by the view `V`.
    pub fn new<V: PostListOwner>(cache: Entity<Cache>, cx: &mut Context<V>) -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(1000.));
        let view = cx.weak_entity();
        list.set_scroll_handler(move |event, _, cx| {
            let last_visible = event.visible_range.end;
            let view = view.clone();
            // The list is borrowed while it reports a scroll; changing it has to wait.
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| {
                    let list = this.posts_mut();
                    let scrolled_away = list.list.logical_scroll_top().item_ix > 0;
                    if scrolled_away != list.scrolled_away {
                        list.scrolled_away = scrolled_away;
                        cx.notify();
                    }
                    if last_visible + LOAD_MORE_THRESHOLD >= this.posts().posts.len() {
                        this.near_end(cx);
                    }
                });
            });
        });
        Self {
            posts: Vec::new(),
            scrolled_away: false,
            thread: None,
            authors: true,
            list,
            cache,
            composing: None,
            reply_composer: None,
        }
    }

    /// Show the thread of the post `id`: oldest first, and without the reply context of
    /// replies to that post.
    pub fn thread(mut self, id: String) -> Self {
        self.thread = Some(id);
        self
    }

    /// Leave out the author of each card, except on a repost of someone else's post, as
    /// the Svelte profile does.
    pub fn without_authors(mut self) -> Self {
        self.authors = false;
        self
    }

    /// Open a composer for `target` under the post `card`, or close it if that one is
    /// open.
    pub fn toggle_composer<V: PostListOwner>(
        owner: &mut V,
        card: String,
        target: ComposeTarget,
        window: &mut Window,
        cx: &mut Context<V>,
    ) {
        let list = owner.posts_mut();
        let open = list.composing.as_ref().is_some_and(|inline| {
            inline.card == card && inline.composer.read(cx).target() == Some(&target)
        });
        list.close_composer();
        if open {
            cx.notify();
            return;
        }
        let cache = list.cache.clone();
        let composer = cx.new(|cx| Composer::new(cache.clone(), Some(target.clone()), window, cx));
        let events = cx.subscribe_in(
            &composer,
            window,
            move |this: &mut V, _, event: &ComposerEvent, _, cx| {
                this.posts_mut().close_composer();
                if let ComposerEvent::Posted(post) = event {
                    let (ComposeTarget::Reply { id, .. } | ComposeTarget::Quote { id, .. }) =
                        &target;
                    cache.update(cx, |cache, cx| cache.load_engagement([id.clone()], cx));
                    crate::app::posted((**post).clone(), cx);
                }
                cx.notify();
            },
        );
        composer.update(cx, |composer, cx| composer.focus(window, cx));
        let list = owner.posts_mut();
        list.composing = Some(InlineComposer {
            card,
            composer,
            _events: events,
        });
        list.remeasure_composer_row();
        cx.notify();
    }

    /// Show `composer` under the replies heading of a thread.
    pub fn set_reply_composer(&mut self, composer: Entity<Composer>) {
        self.reply_composer = Some(composer);
        if !self.posts.is_empty() {
            self.list.remeasure_items(0..1);
        }
    }

    pub fn reply_composer(&self) -> Option<&Entity<Composer>> {
        self.reply_composer.as_ref()
    }

    fn close_composer(&mut self) {
        self.remeasure_composer_row();
        self.composing = None;
    }

    fn remeasure_composer_row(&self) {
        let Some(inline) = &self.composing else {
            return;
        };
        if let Some(ix) = self.posts.iter().position(|p| p.id == inline.card) {
            self.list.remeasure_items(ix..ix + 1);
        }
    }

    #[cfg(test)]
    pub fn composer(&self) -> Option<&Entity<Composer>> {
        self.composing.as_ref().map(|inline| &inline.composer)
    }

    /// Whether the list shows its very top.
    pub fn is_at_top(&self) -> bool {
        self.list.logical_scroll_top() == ListOffset::default()
    }

    pub fn scroll_to_top(&mut self) {
        self.list.scroll_to(ListOffset::default());
        self.scrolled_away = false;
    }

    pub fn len(&self) -> usize {
        self.posts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.posts.is_empty()
    }

    #[cfg(test)]
    pub fn posts(&self) -> &[Post] {
        &self.posts
    }

    pub fn first(&self) -> Option<&Post> {
        self.posts.first()
    }

    pub fn last(&self) -> Option<&Post> {
        self.posts.last()
    }

    pub fn clear(&mut self) {
        self.posts.clear();
        self.scrolled_away = false;
        self.composing = None;
        self.reply_composer = None;
        self.list.reset(0);
    }

    /// Insert the posts of `posts` that are newer than every shown post at the top of a
    /// newest-first list. Returns the inserted posts.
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
        sort(&mut fresh, false);
        let count = fresh.len();
        // The list keeps the post at its top in place; at the very top the new posts show.
        let at_top = self.list.logical_scroll_top() == ListOffset::default();
        self.posts.splice(0..0, fresh);
        self.list.splice(0..0, count);
        if at_top {
            self.list.scroll_to(ListOffset::default());
        }
        &self.posts[..count]
    }

    /// Remove the post `id`. Returns whether it was shown.
    pub fn remove(&mut self, id: &str) -> bool {
        let Some(ix) = self.posts.iter().position(|p| p.id == id) else {
            return false;
        };
        if self
            .composing
            .as_ref()
            .is_some_and(|inline| inline.card == id)
        {
            self.composing = None;
        }
        self.posts.remove(ix);
        self.list.splice(ix..ix + 1, 0);
        true
    }

    /// Remove the reposts of `target` by `author`. Returns whether any was shown.
    pub fn drop_reposts(&mut self, author: &str, target: &str) -> bool {
        let reposts: Vec<String> = self
            .posts
            .iter()
            .filter(|p| p.author == author && p.quote_of.as_deref() == Some(target) && is_repost(p))
            .map(|p| p.id.clone())
            .collect();
        for id in &reposts {
            self.remove(id);
        }
        !reposts.is_empty()
    }

    /// Make the start of the list match `fresh`, the first `limit` posts in storage in
    /// this list's order: remove the shown posts in its range that storage no longer has
    /// and insert the ones not shown. Posts after its range stay, unless `fresh` is
    /// shorter than `limit` and so holds every post. A thread keeps its own post. Returns
    /// the inserted posts and whether `fresh` holds every post.
    pub fn merge_head(&mut self, fresh: Vec<Post>, limit: usize) -> (Vec<Post>, bool) {
        let every = fresh.len() < limit;
        let oldest_first = self.thread.is_some();
        let mut fresh = fresh;
        sort(&mut fresh, oldest_first);
        fresh.dedup_by(|a, b| a.id == b.id);
        let fresh_ids: HashSet<&str> = fresh.iter().map(|p| p.id.as_str()).collect();
        let last = fresh.last().map(|p| (p.timestamp, p.id.as_str()));
        // Whether `post` comes after the range of `fresh`.
        let after_range = |post: &Post| {
            !every
                && last.is_some_and(|last| {
                    let position = (post.timestamp, post.id.as_str());
                    if oldest_first {
                        position > last
                    } else {
                        position < last
                    }
                })
        };
        let gone: Vec<String> = self
            .posts
            .iter()
            .filter(|p| {
                !fresh_ids.contains(p.id.as_str())
                    && !after_range(p)
                    && self.thread.as_deref() != Some(p.id.as_str())
            })
            .map(|p| p.id.clone())
            .collect();
        let at_top = self.list.logical_scroll_top() == ListOffset::default();
        for id in &gone {
            self.remove(id);
        }
        let shown: HashSet<String> = self.posts.iter().map(|p| p.id.clone()).collect();
        let mut added = Vec::new();
        for post in fresh.into_iter().filter(|p| !shown.contains(&p.id)) {
            let position = (post.timestamp, post.id.as_str());
            let ix = self.posts.partition_point(|p| {
                let shown = (p.timestamp, p.id.as_str());
                if oldest_first {
                    shown < position
                } else {
                    shown > position
                }
            });
            self.posts.insert(ix, post.clone());
            self.list.splice(ix..ix, 1);
            added.push(post);
        }
        if at_top && !(gone.is_empty() && added.is_empty()) {
            self.list.scroll_to(ListOffset::default());
        }
        (added, every)
    }

    /// Add the next page at the end, without the posts already shown: older posts in a
    /// newest-first list, newer ones in an oldest-first list. Returns the added posts.
    pub fn append(&mut self, posts: Vec<Post>) -> &[Post] {
        let shown: HashSet<&str> = self.posts.iter().map(|p| p.id.as_str()).collect();
        let mut older: Vec<Post> = posts
            .into_iter()
            .filter(|p| !shown.contains(p.id.as_str()))
            .collect();
        sort(&mut older, self.thread.is_some());
        let start = self.posts.len();
        let count = older.len();
        self.posts.extend(older);
        self.list.splice(start..start, count);
        &self.posts[start..]
    }

    /// The list element, rendered by the view `V` that owns this list.
    pub fn element<V: PostListOwner>(&self, cx: &Context<V>) -> AnyElement {
        div()
            .id("posts")
            .test_support()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                list(
                    self.list.clone(),
                    cx.processor(move |this: &mut V, ix: usize, _, cx| {
                        let list = this.posts();
                        let post = &list.posts[ix];
                        let thread_post = list.thread.as_ref() == Some(&post.id);
                        let actions = card_actions(post, thread_post, cx);
                        let context = list.thread.is_none() || post.reply_to != list.thread;
                        let card = post_card(post, &list.cache, actions, context, list.authors, cx);
                        let composer = list
                            .composing
                            .as_ref()
                            .filter(|inline| inline.card == post.id)
                            .map(|inline| inline.composer.clone());
                        let heading =
                            thread_post.then(|| replies_heading(&post.id, &list.cache, cx));
                        let reply_composer = list.reply_composer.clone().filter(|_| thread_post);
                        if composer.is_none() && heading.is_none() {
                            return card.into_any_element();
                        }
                        v_flex()
                            .child(card)
                            .children(composer)
                            .children(heading)
                            .children(reply_composer.map(|composer| div().p_3().child(composer)))
                            .into_any_element()
                    }),
                )
                .size_full(),
            )
            .vertical_scrollbar(&self.list)
            .when(self.scrolled_away, |this| {
                let theme = cx.theme();
                this.child(
                    div()
                        .id("scroll-top")
                        .test_support()
                        .absolute()
                        .bottom_4()
                        .right_6()
                        .px_3()
                        .py_1()
                        .rounded_full()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.secondary)
                        .text_sm()
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.secondary_hover))
                        .child("Top")
                        .on_click(cx.listener(|this: &mut V, _, _, cx| {
                            this.posts_mut().scroll_to_top();
                            cx.notify();
                        })),
                )
            })
            .into_any_element()
    }
}

/// The Reply and Quote actions of the card of `post`. For a repost they answer the post
/// reposted. Reply on the post of a thread focuses the thread's reply composer.
fn card_actions<V: PostListOwner>(
    post: &Post,
    thread_post: bool,
    cx: &mut Context<V>,
) -> CardActions {
    let (id, author) = match (&post.quote_of, &post.quote_of_author) {
        (Some(id), Some(author)) if is_repost(post) => (id.clone(), author.clone()),
        _ => (post.id.clone(), post.author.clone()),
    };
    let open = |target: ComposeTarget, cx: &mut Context<V>| {
        let card = post.id.clone();
        Box::new(
            cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
                PostList::toggle_composer(this, card.clone(), target.clone(), window, cx);
            }),
        ) as ClickHandler
    };
    let reply = if thread_post && !is_repost(post) {
        Box::new(cx.listener(|this: &mut V, _: &ClickEvent, window, cx| {
            if let Some(composer) = this.posts().reply_composer.clone() {
                composer.update(cx, |composer, cx| composer.focus(window, cx));
            }
        })) as ClickHandler
    } else {
        open(
            ComposeTarget::Reply {
                id: id.clone(),
                author: author.clone(),
            },
            cx,
        )
    };
    CardActions {
        reply: Some(reply),
        quote: Some(open(ComposeTarget::Quote { id, author }, cx)),
    }
}

/// The heading between a thread's post and its replies, with the number of replies
/// stored.
fn replies_heading(id: &str, cache: &Entity<Cache>, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let replies = cache
        .read(cx)
        .engagement(id)
        .map(|engagement| engagement.counts.replies);
    let text = match replies {
        Some(0) => "No replies yet.".to_string(),
        Some(n) => format!("Replies ({n})"),
        None => "Replies".to_string(),
    };
    div()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn sort(posts: &mut [Post], oldest_first: bool) {
    posts.sort_by(|a, b| {
        let order = (a.timestamp, &a.id).cmp(&(b.timestamp, &b.id));
        if oldest_first { order } else { order.reverse() }
    });
}

/// Start loading the profiles and the automatically fetched images that `posts` show.
pub fn load_related(posts: &[Post], cache: &Entity<Cache>, cx: &mut App) {
    let mut pubkeys = Vec::new();
    let mut images = Vec::new();
    let ids: Vec<String> = posts.iter().map(|p| p.id.clone()).collect();
    let related: Vec<String> = posts
        .iter()
        .flat_map(|p| [p.quote_of.clone(), p.reply_to.clone()])
        .flatten()
        .collect();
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
        cache.load_posts(related, cx);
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

    impl PostListOwner for Holder {
        fn posts(&self) -> &PostList {
            &self.posts
        }

        fn posts_mut(&mut self) -> &mut PostList {
            &mut self.posts
        }

        fn near_end(&mut self, _: &mut Context<Self>) {}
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
            posts: PostList::new(cx.new(Cache::new), cx),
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

    #[gpui_kit::test]
    fn a_fresh_first_page_replaces_the_start_of_the_list(cx: &mut TestAppContext) {
        let holder = cx.new(|cx| Holder {
            posts: PostList::new(cx.new(Cache::new), cx),
        });
        holder.update(cx, |holder, _| {
            let list = &mut holder.posts;
            list.append(vec![post("e", 5), post("d", 4), post("c", 3), post("b", 2)]);
            // "d" was deleted and "f" is new; "b" is after the range and stays.
            let (added, every) = list.merge_head(vec![post("f", 6), post("e", 5), post("c", 3)], 3);
            assert_eq!(
                added.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
                ["f"]
            );
            assert!(!every);
            assert_eq!(ids(list), ["f", "e", "c", "b"]);
            assert_eq!(list.list.item_count(), 4);
            // A page shorter than the limit is every post.
            let (added, every) = list.merge_head(vec![post("e", 5), post("c", 3)], 3);
            assert!(added.is_empty() && every);
            assert_eq!(ids(list), ["e", "c"]);
            assert_eq!(list.list.item_count(), 2);
        });
    }

    #[gpui_kit::test]
    fn a_thread_keeps_its_post_and_orders_replies_oldest_first(cx: &mut TestAppContext) {
        let holder = cx.new(|cx| Holder {
            posts: PostList::new(cx.new(Cache::new), cx).thread("p".into()),
        });
        holder.update(cx, |holder, _| {
            let list = &mut holder.posts;
            list.append(vec![post("p", 1)]);
            list.append(vec![post("r3", 4), post("r1", 2)]);
            assert_eq!(ids(list), ["p", "r1", "r3"]);
            let (added, every) = list.merge_head(vec![post("r2", 3), post("r3", 4)], 50);
            assert_eq!(
                added.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
                ["r2"]
            );
            assert!(every);
            assert_eq!(ids(list), ["p", "r2", "r3"]);
            assert_eq!(list.list.item_count(), 3);
        });
    }
}
