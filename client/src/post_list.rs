use crate::cache::Cache;
use crate::composer::{ComposeTarget, Composer, ComposerEvent};
use crate::post::{CardActions, ClickHandler, is_repost, post_card};
use crate::translate::tr;
use crate::util::{auto_loaded_pictures, mentions};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, ClickEvent, Context, Entity, FontWeight, IntoElement,
    ListAlignment, ListOffset, ListState, ParentElement, Styled, Subscription, TestSupportExt,
    Window, div, list, prelude::*, px,
};
use protocol::{Id, Post, Pubkey};
use std::collections::{HashMap, HashSet};

/// A new page is wanted when the last visible post is this close to the end.
const LOAD_MORE_THRESHOLD: usize = 5;
/// Most posts a list shows at once: no card is shorter than a screen divided by this.
pub const SHOWN_POSTS: usize = 30;
/// Posts before and after the shown ones counted as shown (`PostList::shown_ids`).
pub const SHOWN_AROUND: usize = 5;
/// A repost collapses into the post it reposts, or into a newer repost of it, when that
/// is at most this many posts away in the list (`PostList::collapsing_reposts`).
const COLLAPSE_WITHIN: usize = 50;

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
    thread: Option<Id>,
    /// Whether cards name their author; a profile's list leaves out its owner.
    authors: bool,
    list: ListState,
    cache: Entity<Cache>,
    composing: Option<InlineComposer>,
    /// In a thread, the reply composer always shown under the replies heading.
    reply_composer: Option<Entity<Composer>>,
    /// Posts added or removed here, not by `merge_head`, counted: a refresh read before
    /// the last of them would undo it, so it is not merged (`finish_refresh`).
    changes: u64,
    /// Whether a post and its reposts near each other show once.
    collapse_reposts: bool,
    /// The reposts not shown for that reason. They keep their rows, without a height, so
    /// that rows and posts stay the same and pages follow the last post read.
    collapsed: HashSet<Id>,
    /// By the repost shown for them, who else reposted the same post.
    also_reposted: HashMap<Id, Vec<Pubkey>>,
    /// Whether a refresh is being read.
    refreshing: bool,
    /// Whether another refresh was asked for while one was being read: it runs after it.
    refresh_again: bool,
}

/// How a refresh of a `PostList` ended (`PostList::finish_refresh`).
pub struct RefreshEnd {
    /// Whether the posts read are to be merged: nothing changed the list meanwhile.
    pub merge: bool,
    /// Whether to refresh again: it was asked for meanwhile, or the list changed.
    pub again: bool,
}

/// A composer under the post `card`.
struct InlineComposer {
    card: Id,
    composer: Entity<Composer>,
    _events: Subscription,
}

/// What `PostList::merge_head` did.
pub struct HeadMerge {
    /// The inserted posts.
    pub added: Vec<Post>,
    /// Whether the fresh posts are every post in storage, so the list is complete.
    pub every: bool,
    /// Whether the shown posts after the fresh ones were removed, so the list no longer
    /// reaches the last post in storage and older pages have to be read again.
    pub cut: bool,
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
                    let top = list.list.logical_scroll_top().item_ix;
                    let scrolled_away = list.visible_in(0, top) > 0;
                    if scrolled_away != list.scrolled_away {
                        list.scrolled_away = scrolled_away;
                        cx.notify();
                    }
                    let shown = list.shown_ids();
                    list.cache
                        .clone()
                        .update(cx, |cache, cx| cache.load_stale_engagement(shown, cx));
                    let list = this.posts();
                    if list.visible_in(last_visible, list.len()) <= LOAD_MORE_THRESHOLD {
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
            changes: 0,
            collapse_reposts: false,
            collapsed: HashSet::new(),
            also_reposted: HashMap::new(),
            refreshing: false,
            refresh_again: false,
        }
    }

    /// Start a refresh, which feed updates ask for many times in a row: unless one is
    /// being read, in which case one more runs after it (`None`). The token goes to
    /// `finish_refresh`, which the owner calls whatever the refresh's result.
    pub fn start_refresh(&mut self) -> Option<u64> {
        if self.refreshing {
            self.refresh_again = true;
            return None;
        }
        self.refreshing = true;
        Some(self.changes)
    }

    /// The refresh started with `token` was read.
    pub fn finish_refresh(&mut self, token: u64) -> RefreshEnd {
        self.refreshing = false;
        let merge = token == self.changes;
        let again = std::mem::take(&mut self.refresh_again) || !merge;
        RefreshEnd { merge, again }
    }

    /// Show the thread of the post `id`: oldest first, and without the reply context of
    /// replies to that post.
    pub fn thread(mut self, id: Id) -> Self {
        self.thread = Some(id);
        self
    }

    /// Leave out the author of each card, except on a repost of someone else's post.
    pub fn without_authors(mut self) -> Self {
        self.authors = false;
        self
    }

    /// Show a post and its reposts once where they are near each other: the post itself,
    /// or else its newest repost, which names the others who reposted it.
    pub fn collapsing_reposts(mut self) -> Self {
        self.collapse_reposts = true;
        self
    }

    /// Work out again which reposts collapse, after the posts or the open composer
    /// changed. A repost with a composer open under it stays.
    fn collapse(&mut self) {
        if !self.collapse_reposts {
            return;
        }
        let rows: HashMap<&Id, usize> = self
            .posts
            .iter()
            .enumerate()
            .map(|(ix, post)| (&post.id, ix))
            .collect();
        let composing = self.composing.as_ref().map(|inline| &inline.card);
        let mut collapsed = HashSet::new();
        let mut also_reposted: HashMap<Id, Vec<Pubkey>> = HashMap::new();
        // By the post reposted, the row of its last repost that shows.
        let mut shown: HashMap<&Id, usize> = HashMap::new();
        for (ix, post) in self.posts.iter().enumerate() {
            let Some(target) = post.quote_of.as_ref().filter(|_| is_repost(post)) else {
                continue;
            };
            let near = |row: &&usize| ix.abs_diff(**row) <= COLLAPSE_WITHIN;
            if composing == Some(&post.id) {
                shown.insert(target, ix);
            } else if rows.get(target).filter(near).is_some() {
                collapsed.insert(post.id.clone());
            } else if let Some(row) = shown.get(target).filter(near) {
                collapsed.insert(post.id.clone());
                let repost = &self.posts[*row];
                let also = also_reposted.entry(repost.id.clone()).or_default();
                if post.author != repost.author && !also.contains(&post.author) {
                    also.push(post.author.clone());
                }
            } else {
                shown.insert(target, ix);
            }
        }
        for (ix, post) in self.posts.iter().enumerate() {
            if collapsed.contains(&post.id) != self.collapsed.contains(&post.id)
                || also_reposted.get(&post.id) != self.also_reposted.get(&post.id)
            {
                self.list.remeasure_items(ix..ix + 1);
            }
        }
        self.collapsed = collapsed;
        self.also_reposted = also_reposted;
    }

    /// How many of the posts from row `start` up to row `end` show.
    fn visible_in(&self, start: usize, end: usize) -> usize {
        self.posts
            .get(start..end.min(self.posts.len()))
            .unwrap_or_default()
            .iter()
            .filter(|post| !self.collapsed.contains(&post.id))
            .count()
    }

    /// How many posts show: all but the collapsed reposts.
    pub fn visible_len(&self) -> usize {
        self.visible_in(0, self.posts.len())
    }

    /// Open a composer for `target` under the post `card`, or close it if that one is
    /// open.
    pub fn toggle_composer<V: PostListOwner>(
        owner: &mut V,
        card: Id,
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
        list.collapse();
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
        self.collapse();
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

    /// Whether the list shows its very top. Scrolled back there, the list is at its first
    /// row with a height, after any collapsed reposts.
    pub fn is_at_top(&self) -> bool {
        let top = self.list.logical_scroll_top();
        top.offset_in_item == px(0.) && self.visible_in(0, top.item_ix) == 0
    }

    pub fn scroll_to_top(&mut self) {
        self.list.scroll_to(ListOffset::default());
        self.scrolled_away = false;
    }

    /// The ids of the posts shown and of a few around them: the posts whose engagement
    /// is kept current (`Cache::reload_engagement`).
    pub fn shown_ids(&self) -> Vec<Id> {
        let top = self.list.logical_scroll_top().item_ix;
        let start = top.saturating_sub(SHOWN_AROUND);
        let mut left = SHOWN_POSTS + SHOWN_AROUND;
        let rows = self
            .posts
            .get(top..)
            .unwrap_or_default()
            .iter()
            .take_while(|post| {
                if self.collapsed.contains(&post.id) {
                    return true;
                }
                let within = left > 0;
                left = left.saturating_sub(1);
                within
            })
            .count();
        let end = (top + rows).min(self.posts.len());
        // A repost card shows the counts of the post it reposts, and a quote the quoted
        // post's.
        self.posts
            .get(start..end)
            .unwrap_or_default()
            .iter()
            .filter(|post| !self.collapsed.contains(&post.id))
            .flat_map(|post| std::iter::once(post.id.clone()).chain(post.quote_of.clone()))
            .collect()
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
        self.collapsed.clear();
        self.also_reposted.clear();
        self.list.reset(0);
    }

    /// Insert the posts of `posts` that are newer than every shown post at the top of a
    /// newest-first list. Returns the inserted posts.
    pub fn add_newer(&mut self, posts: Vec<Post>) -> &[Post] {
        let shown: HashSet<&Id> = self.posts.iter().map(|p| &p.id).collect();
        let newest = self.posts.first().map(|p| (p.timestamp, p.id.clone()));
        let mut fresh: Vec<Post> = posts
            .into_iter()
            .filter(|p| !shown.contains(&p.id))
            .filter(|p| {
                newest
                    .as_ref()
                    .is_none_or(|(ts, id)| (p.timestamp, &p.id) > (*ts, id))
            })
            .collect();
        sort(&mut fresh, false);
        let count = fresh.len();
        // The list keeps the post at its top in place; at the very top the new posts show.
        let at_top = self.is_at_top();
        if count > 0 {
            self.changes += 1;
        }
        self.posts.splice(0..0, fresh);
        self.list.splice(0..0, count);
        self.collapse();
        if at_top {
            self.list.scroll_to(ListOffset::default());
        }
        &self.posts[..count]
    }

    /// Remove the post `id`. Returns whether it was shown.
    pub fn remove(&mut self, id: &Id) -> bool {
        let removed = self.take_out(id);
        if removed {
            self.changes += 1;
            self.collapse();
        }
        removed
    }

    /// Remove the post `id` from the list. Returns whether it was shown.
    fn take_out(&mut self, id: &Id) -> bool {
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
    pub fn drop_reposts(&mut self, author: &Pubkey, target: &Id) -> bool {
        let reposts: Vec<Id> = self
            .posts
            .iter()
            .filter(|p| p.author == author && p.quote_of.as_ref() == Some(target) && is_repost(p))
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
    /// shorter than `limit` and so holds every post, or its last post was not shown:
    /// storage may then hold posts between that one and the next shown one, which a next
    /// page read from the end of the list would skip, so the list is cut after the range
    /// and the next page follows `fresh`. A thread keeps its own post.
    pub fn merge_head(&mut self, fresh: Vec<Post>, limit: usize) -> HeadMerge {
        let every = fresh.len() < limit;
        let oldest_first = self.thread.is_some();
        let mut fresh = fresh;
        sort(&mut fresh, oldest_first);
        fresh.dedup_by(|a, b| a.id == b.id);
        let fresh_ids: HashSet<&Id> = fresh.iter().map(|p| &p.id).collect();
        let last = fresh.last().map(|p| (p.timestamp, &p.id));
        // Whether `post` comes after the range of `fresh`.
        let after_range = |post: &Post| {
            !every
                && last.is_some_and(|last| {
                    let position = (post.timestamp, &post.id);
                    if oldest_first {
                        position > last
                    } else {
                        position < last
                    }
                })
        };
        let cut = !every
            && last.is_some_and(|(_, id)| !self.posts.iter().any(|p| p.id == id))
            && self
                .posts
                .iter()
                .any(|p| after_range(p) && self.thread.as_ref() != Some(&p.id));
        let gone: Vec<Id> = self
            .posts
            .iter()
            .filter(|p| {
                let left = if after_range(p) {
                    cut
                } else {
                    !fresh_ids.contains(&p.id)
                };
                left && self.thread.as_ref() != Some(&p.id)
            })
            .map(|p| p.id.clone())
            .collect();
        let at_top = self.is_at_top();
        for id in &gone {
            self.take_out(id);
        }
        let shown: HashSet<Id> = self.posts.iter().map(|p| p.id.clone()).collect();
        let mut added = Vec::new();
        for post in fresh.into_iter().filter(|p| !shown.contains(&p.id)) {
            let position = (post.timestamp, &post.id);
            let ix = self.posts.partition_point(|p| {
                let shown = (p.timestamp, &p.id);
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
        self.collapse();
        if at_top && !(gone.is_empty() && added.is_empty()) {
            self.list.scroll_to(ListOffset::default());
        }
        HeadMerge { added, every, cut }
    }

    /// Add the next page at the end, without the posts already shown: older posts in a
    /// newest-first list, newer ones in an oldest-first list. Returns the added posts.
    pub fn append(&mut self, posts: Vec<Post>) -> &[Post] {
        let shown: HashSet<&Id> = self.posts.iter().map(|p| &p.id).collect();
        let mut older: Vec<Post> = posts
            .into_iter()
            .filter(|p| !shown.contains(&p.id))
            .collect();
        sort(&mut older, self.thread.is_some());
        let start = self.posts.len();
        let count = older.len();
        self.posts.extend(older);
        self.list.splice(start..start, count);
        self.collapse();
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
                        if list.collapsed.contains(&post.id) {
                            return div().into_any_element();
                        }
                        let thread_post = list.thread.as_ref() == Some(&post.id);
                        let actions = card_actions(post, thread_post, cx);
                        let context = list.thread.is_none() || post.reply_to != list.thread;
                        let also = list.also_reposted.get(&post.id);
                        let card = post_card(
                            post,
                            also.map_or(&[], Vec::as_slice),
                            &list.cache,
                            actions,
                            context,
                            list.authors,
                            cx,
                        );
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
                        // As wide as the list: a row is laid out at the width of its
                        // content unless it sets one.
                        v_flex()
                            .w_full()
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
                        // Over the posts, which open their thread when pressed.
                        .occlude()
                        .child(tr!("Top"))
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
fn replies_heading(id: &Id, cache: &Entity<Cache>, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let replies = cache
        .read(cx)
        .engagement(id)
        .map(|engagement| engagement.counts.replies);
    let text = match replies {
        Some(0) => tr!("No replies yet."),
        Some(n) => tr!("Replies ({count})", count = n),
        None => tr!("Replies"),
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
    let ids: Vec<Id> = posts.iter().map(|p| p.id.clone()).collect();
    let related: Vec<Id> = posts
        .iter()
        .flat_map(|p| [p.quote_of.clone(), p.reply_to.clone()])
        .flatten()
        .collect();
    for post in posts {
        pubkeys.push(post.author.clone());
        pubkeys.extend(post.reply_to_author.clone());
        pubkeys.extend(post.quote_of_author.clone());
        pubkeys.extend(mentions(&post.content).into_iter().map(|m| m.pubkey));
        images.extend(
            auto_loaded_pictures(&post.media)
                .map(|(ticket, max_size)| (post.author.clone(), ticket, max_size)),
        );
    }
    cache.update(cx, |cache, cx| {
        cache.load_profiles(pubkeys, cx);
        cache.load_engagement(ids, cx);
        cache.load_posts(related, cx);
        cache.load_pictures(images, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AppContext, TestAppContext};
    use protocol::test_util::*;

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

    /// A post whose id is `id(name)`.
    fn post(name: &str, timestamp: u64) -> Post {
        Post {
            id: id(name),
            author: pk("author"),
            content: String::new(),
            timestamp,
            media: Vec::new(),
            reply_to: None,
            reply_to_author: None,
            quote_of: None,
            quote_of_author: None,
            signature: Signature::default(),
        }
    }

    /// The name `post` was given.
    fn name(post: &Post) -> String {
        let bytes = post.id.as_bytes().iter().take_while(|b| **b != 0).copied();
        String::from_utf8(bytes.collect()).expect("a name")
    }

    fn ids(list: &PostList) -> Vec<String> {
        list.posts.iter().map(name).collect()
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
                .map(name)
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

    /// A repost of the post `target`, by `author`.
    fn repost(name: &str, timestamp: u64, author: &str, target: &str) -> Post {
        Post {
            author: pk(author),
            quote_of: Some(id(target)),
            quote_of_author: Some(pk("author")),
            ..post(name, timestamp)
        }
    }

    /// The names of the posts that show.
    fn visible(list: &PostList) -> Vec<String> {
        let shown = list
            .posts
            .iter()
            .filter(|p| !list.collapsed.contains(&p.id));
        shown.map(name).collect()
    }

    #[gpui_kit::test]
    fn a_post_and_its_reposts_nearby_show_once(cx: &mut TestAppContext) {
        let holder = cx.new(|cx| Holder {
            posts: PostList::new(cx.new(Cache::new), cx).collapsing_reposts(),
        });
        holder.update(cx, |holder, _| {
            let list = &mut holder.posts;
            // The post is in the list: its repost does not show, a quote does.
            let quote = Post {
                content: "Look".into(),
                ..repost("quote", 203, "bea", "a")
            };
            list.append(vec![quote, repost("r", 202, "bea", "a"), post("a", 201)]);
            assert_eq!(visible(list), ["quote", "a"]);
            assert_eq!(list.visible_len(), 2);
            // Rows and posts stay the same.
            assert_eq!(list.list.item_count(), 3);
            assert_eq!(list.shown_ids(), [id("quote"), id("a"), id("a")]);
            // The post is deleted: the repost shows.
            list.remove(&id("a"));
            assert_eq!(visible(list), ["quote", "r"]);
            list.clear();

            // The post is not in the list: its newest repost shows and names the others,
            // each once.
            list.append(vec![
                repost("r4", 204, "tess", "old"),
                repost("r3", 203, "bea", "old"),
                repost("r2", 202, "cara", "old"),
                repost("r1", 201, "bea", "old"),
            ]);
            assert_eq!(visible(list), ["r4"]);
            assert_eq!(list.also_reposted[&id("r4")], [pk("bea"), pk("cara")]);
            assert!(list.is_at_top());
            // The newest is undone: the next one takes its place.
            assert!(list.drop_reposts(&pk("tess"), &id("old")));
            assert_eq!(visible(list), ["r3"]);
            assert_eq!(list.also_reposted[&id("r3")], [pk("cara")]);
            list.clear();

            // A post too far down does not hide its repost.
            list.append(vec![repost("r", 200, "bea", "a")]);
            let between = 0..COLLAPSE_WITHIN as u64;
            list.append(between.map(|n| post(&format!("p{n}"), 199 - n)).collect());
            list.append(vec![post("a", 100)]);
            assert_eq!(list.visible_len(), COLLAPSE_WITHIN + 2);
            // One post fewer between them, and it does.
            list.remove(&id("p0"));
            assert_eq!(list.visible_len(), COLLAPSE_WITHIN);
            assert!(list.collapsed.contains(&id("r")));
        });
    }

    #[gpui_kit::test]
    fn only_the_feed_collapses_reposts(cx: &mut TestAppContext) {
        let holder = cx.new(|cx| Holder {
            posts: PostList::new(cx.new(Cache::new), cx),
        });
        holder.update(cx, |holder, _| {
            let list = &mut holder.posts;
            list.append(vec![repost("r", 2, "author", "a"), post("a", 1)]);
            assert_eq!(visible(list), ["r", "a"]);
        });
    }

    #[gpui_kit::test]
    fn a_refresh_read_before_a_change_is_not_merged(cx: &mut TestAppContext) {
        let holder = cx.new(|cx| Holder {
            posts: PostList::new(cx.new(Cache::new), cx),
        });
        holder.update(cx, |holder, _| {
            let list = &mut holder.posts;
            list.append(vec![post("b", 2), post("a", 1)]);
            let token = list.start_refresh().expect("none running");
            // Asked for again while one is read: it runs after.
            assert!(list.start_refresh().is_none());
            // The user posts "c" meanwhile; the refresh, read before, does not have it.
            list.add_newer(vec![post("c", 3)]);
            let end = list.finish_refresh(token);
            assert!(!end.merge && end.again);
            assert_eq!(ids(list), ["c", "b", "a"]);

            let token = list.start_refresh().expect("none running");
            let end = list.finish_refresh(token);
            assert!(end.merge && !end.again);
            // A removal also makes a refresh read before it stale.
            let token = list.start_refresh().expect("none running");
            list.remove(&id("a"));
            assert!(!list.finish_refresh(token).merge);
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
            let merge = list.merge_head(vec![post("f", 6), post("e", 5), post("c", 3)], 3);
            assert_eq!(merge.added.iter().map(name).collect::<Vec<_>>(), ["f"]);
            assert!(!merge.every && !merge.cut);
            assert_eq!(ids(list), ["f", "e", "c", "b"]);
            assert_eq!(list.list.item_count(), 4);
            // A page shorter than the limit is every post.
            let merge = list.merge_head(vec![post("e", 5), post("c", 3)], 3);
            assert!(merge.added.is_empty() && merge.every && !merge.cut);
            assert_eq!(ids(list), ["e", "c"]);
            assert_eq!(list.list.item_count(), 2);
        });
    }

    #[gpui_kit::test]
    fn a_fresh_first_page_that_ends_on_a_new_post_cuts_the_list_after_it(cx: &mut TestAppContext) {
        let holder = cx.new(|cx| Holder {
            posts: PostList::new(cx.new(Cache::new), cx),
        });
        holder.update(cx, |holder, _| {
            let list = &mut holder.posts;
            list.append(vec![post("h", 8), post("b", 2), post("a", 1)]);
            // A sync stored "c" to "g", more than a page: storage may hold posts between
            // "e", the last of the page, and "b", so "b" and "a" wait for their page.
            let merge = list.merge_head(
                vec![post("h", 8), post("g", 7), post("f", 6), post("e", 5)],
                4,
            );
            assert_eq!(
                merge.added.iter().map(name).collect::<Vec<_>>(),
                ["g", "f", "e"]
            );
            assert!(!merge.every && merge.cut);
            assert_eq!(ids(list), ["h", "g", "f", "e"]);
            assert_eq!(list.list.item_count(), 4);
            assert_eq!(
                list.append(vec![post("d", 4), post("c", 3), post("b", 2)])
                    .len(),
                3
            );
            // A page whose last post is new, with nothing shown after it, cuts nothing.
            let merge = list.merge_head(vec![post("i", 9), post("h", 8)], 2);
            assert!(!merge.cut);
            assert_eq!(ids(list), ["i", "h", "g", "f", "e", "d", "c", "b"]);
        });
    }

    #[gpui_kit::test]
    fn a_thread_keeps_its_post_and_orders_replies_oldest_first(cx: &mut TestAppContext) {
        let holder = cx.new(|cx| Holder {
            posts: PostList::new(cx.new(Cache::new), cx).thread(id("p")),
        });
        holder.update(cx, |holder, _| {
            let list = &mut holder.posts;
            list.append(vec![post("p", 1)]);
            list.append(vec![post("r3", 4), post("r1", 2)]);
            assert_eq!(ids(list), ["p", "r1", "r3"]);
            let merge = list.merge_head(vec![post("r2", 3), post("r3", 4)], 50);
            assert_eq!(merge.added.iter().map(name).collect::<Vec<_>>(), ["r2"]);
            assert!(merge.every);
            assert_eq!(ids(list), ["p", "r2", "r3"]);
            assert_eq!(list.list.item_count(), 3);
        });
    }
}
