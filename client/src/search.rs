//! The Search page: the posts stored on this device whose text contains the words
//! typed, newest first. The node searches its own storage (`api::search_posts`), so
//! this works offline and asks no server; Discover searches a discovery server.

use crate::align::AlignLabel;
use crate::app::go_back;
use crate::bridge::Node;
use crate::cache::Cache;
use crate::post_list::{PostList, PostListOwner, load_related};
use crate::translate::tr;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, Size, h_flex, v_flex};
use gpui_kit::{
    AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, Subscription, TestSupportExt, Window, div, prelude::*,
};
use node::api;

const PAGE_SIZE: usize = 30;

/// Whose posts a search reads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SearchScope {
    /// Every post stored on the device.
    All,
    /// The user's own posts.
    Mine,
}

const SCOPES: [SearchScope; 2] = [SearchScope::All, SearchScope::Mine];

/// A search field above the posts found. The search runs as the user types.
pub struct SearchView {
    posts: PostList,
    cache: Entity<Cache>,
    input: Entity<InputState>,
    scope: SearchScope,
    /// The text searched for, trimmed; empty while nothing is searched.
    query: String,
    /// The first page of `query` has not arrived.
    searching: bool,
    loading: bool,
    exhausted: bool,
    /// Counts searches, so that the answers to an earlier one are dropped.
    generation: u64,
    /// The page was opened and its field has not taken the keyboard yet.
    focus: bool,
    _subscriptions: Vec<Subscription>,
}

impl SearchView {
    pub fn new(cache: Entity<Cache>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(tr!("Search posts...")));
        let subscriptions = vec![
            cx.observe(&cache, |_, _, cx| cx.notify()),
            cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.search(cx);
                }
            }),
        ];
        Self {
            posts: PostList::new(cache.clone(), cx),
            cache,
            input,
            scope: SearchScope::All,
            query: String::new(),
            searching: false,
            loading: false,
            exhausted: false,
            generation: 0,
            focus: false,
            _subscriptions: subscriptions,
        }
    }

    /// The page is being shown from elsewhere: its field takes the keyboard.
    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.focus = true;
        cx.notify();
    }

    #[cfg(test)]
    pub fn scope(&self) -> SearchScope {
        self.scope
    }

    fn set_scope(&mut self, scope: SearchScope, cx: &mut Context<Self>) {
        if self.scope != scope {
            self.scope = scope;
            self.search(cx);
        }
    }

    /// The node's search for the text in the field, after the post at `before`.
    fn fetch(
        &self,
        before: Option<(u64, protocol::Id)>,
        cx: &mut Context<Self>,
    ) -> impl Future<Output = node::error::CmdResult<Vec<protocol::Post>>> + use<> {
        let node = Node::global(cx);
        let query = self.query.clone();
        let author = (self.scope == SearchScope::Mine).then(|| node.pubkey().clone());
        let (before, before_id) = before.unzip();
        node.call(move |state| async move {
            api::search_posts(&state, query, author, Some(PAGE_SIZE), before, before_id).await
        })
    }

    /// Search for the text in the field and show what is found from its newest post;
    /// also after posts left storage, as when a user was blocked.
    pub fn search(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.query = self.input.read(cx).value().trim().to_string();
        self.loading = false;
        self.exhausted = false;
        self.searching = !self.query.is_empty();
        if !self.searching {
            self.posts.clear();
            cx.notify();
            return;
        }
        let fetch = self.fetch(None, cx);
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.searching = false;
                this.posts.clear();
                match result {
                    Ok(posts) => {
                        this.exhausted = posts.len() < PAGE_SIZE;
                        let added = this.posts.append(posts);
                        load_related(added, &this.cache, cx);
                    }
                    Err(e) => log::warn!("searching posts: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.searching || self.loading || self.exhausted {
            return;
        }
        let Some(last) = self.posts.last() else {
            return;
        };
        self.loading = true;
        let fetch = self.fetch(Some((last.timestamp, last.id.clone())), cx);
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(posts) => {
                        this.exhausted = posts.len() < PAGE_SIZE;
                        let added = this.posts.append(posts);
                        load_related(added, &this.cache, cx);
                        cx.notify();
                    }
                    Err(e) => log::warn!("searching older posts: {e}"),
                }
            });
        })
        .detach();
    }
}

impl PostListOwner for SearchView {
    fn posts(&self) -> &PostList {
        &self.posts
    }

    fn posts_mut(&mut self) -> &mut PostList {
        &mut self.posts
    }

    fn near_end(&mut self, cx: &mut Context<Self>) {
        self.load_more(cx);
    }
}

impl Render for SearchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus) {
            self.input.update(cx, |input, cx| input.focus(window, cx));
        }
        let theme = cx.theme();
        let header = h_flex()
            .gap_3()
            .p_3()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Button::new("search-back")
                    .label(tr!("Back"))
                    .ghost()
                    .label_at_start(Size::Small)
                    .on_click(|_, _, cx| go_back(cx)),
            )
            .child(div().font_weight(FontWeight::SEMIBOLD).child(tr!("Search")));
        let selected = SCOPES
            .iter()
            .position(|scope| *scope == self.scope)
            .unwrap_or(0);
        let tabs = TabBar::new("search-tabs")
            .underline()
            .selected_index(selected)
            .child(Tab::new().label(tr!("All posts")))
            .child(Tab::new().label(tr!("My posts")))
            .on_click(cx.listener(|this, ix: &usize, _, cx| this.set_scope(SCOPES[*ix], cx)));
        let note = |id: &'static str, text: SharedString| {
            div()
                .id(id)
                .test_support()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(text)
                .into_any_element()
        };
        let body = if self.query.is_empty() {
            note(
                "search-hint",
                tr!("Finds the posts on this device that contain every word you type."),
            )
        } else if !self.posts.is_empty() {
            self.posts.element(cx)
        } else if self.searching {
            div().into_any_element()
        } else {
            note("search-empty", tr!("No posts contain these words."))
        };
        v_flex()
            .size_full()
            .child(header)
            .child(div().px_4().py_2().child(Input::new(&self.input)))
            .child(tabs)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::SearchScope;
    use crate::app::tests::{click, open, shows};
    use crate::post_list::PostListOwner;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, TestAppContext};
    use node::api;

    /// Search from the feed: the posts stored on the device that contain the words, the
    /// user's own on the second tab, and a deleted post leaves the results.
    #[gpui_kit::test]
    fn stored_posts_are_found_by_their_words(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        let post = |node: &TestNode, text: &'static str| {
            node.run(move |state| async move {
                api::create_post(&state, api::NewPost::text(text)).await
            })
        };
        let own = post(&node, "Rehearsal moved to Friday");
        post(&node, "Nothing to see");
        let theirs = post(&peer, "See you at the REHEARSAL");
        node.befriend(&peer);
        let bea = peer.pubkey();
        node.run(move |state| async move { api::sync_posts(&state, bea).await });
        let (window, app) = open(cx, node.take_events());
        wait_until(cx, |cx| shows(window, "open-search", cx));

        click(window, "open-search", cx);
        wait_until(cx, |cx| shows(window, "search-hint", cx));
        let view = app.read_with(cx, |app, _| app.search().clone());
        let found = |cx: &mut TestAppContext| {
            view.read_with(cx, |view, _| {
                let ids: Vec<_> = view.posts().posts().iter().map(|p| p.id.clone()).collect();
                (!view.searching).then_some(ids)
            })
        };
        // The field has the keyboard as the page opens.
        cx.update_window(window, |_, window, cx| window.input("rehearsal", cx))
            .unwrap();
        wait_until(cx, |cx| {
            found(cx) == Some(vec![theirs.id.clone(), own.id.clone()])
        });

        // Every word has to be in the post.
        cx.update_window(window, |_, window, cx| window.input(" friday", cx))
            .unwrap();
        wait_until(cx, |cx| found(cx) == Some(vec![own.id.clone()]));
        cx.update_window(window, |_, window, cx| window.input(" never", cx))
            .unwrap();
        wait_until(cx, |cx| shows(window, "search-empty", cx));

        // The user's own posts.
        let input = view.read_with(cx, |view, _| view.input.clone());
        cx.update_window(window, |_, window, cx| {
            input.update(cx, |input, cx| input.set_value("", window, cx));
            window.input("rehearsal", cx);
        })
        .unwrap();
        wait_until(cx, |cx| found(cx).is_some_and(|ids| ids.len() == 2));
        cx.update_window(window, |_, window, cx| {
            window.within("search-tabs").click(1usize, cx)
        })
        .unwrap();
        assert_eq!(
            view.read_with(cx, |view, _| view.scope()),
            SearchScope::Mine
        );
        wait_until(cx, |cx| found(cx) == Some(vec![own.id.clone()]));

        // A post opens from the results, and the results are there on the way back.
        cx.update(|cx| crate::app::open_thread(own.id.clone(), cx));
        wait_until(cx, |cx| shows(window, "thread-back", cx));
        click(window, "thread-back", cx);
        wait_until(cx, |cx| shows(window, "search-back", cx));
        assert_eq!(found(cx), Some(vec![own.id.clone()]));

        // A deleted post leaves them.
        cx.update(|cx| crate::app::post_deleted(own.id.clone(), cx));
        wait_until(cx, |cx| shows(window, "search-empty", cx));
        click(window, "search-back", cx);
        wait_until(cx, |cx| shows(window, "open-search", cx));
    }
}
