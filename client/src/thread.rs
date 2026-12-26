use crate::align::AlignLabel;
use crate::app::{go_back, open_profile};
use crate::bridge::Node;
use crate::cache::Cache;
use crate::composer::{ComposeTarget, Composer, ComposerEvent};
use crate::post_list::{PostList, PostListOwner, load_related};
use crate::translate::tr;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Size, h_flex, v_flex};
use gpui_kit::{
    AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, Subscription, Window, div,
};
use node::api;
use protocol::{Id, Post, Pubkey};

const PAGE_SIZE: usize = 50;
/// Most replies one refresh reads again.
const REFRESH_MAX: usize = 200;

/// A post and its direct replies, oldest first. Replies come from storage a page at a
/// time.
pub struct ThreadView {
    id: Id,
    /// The post's author, if the view was opened from a link: a post that is not stored
    /// is asked for from their device, once.
    author: Option<Pubkey>,
    /// Whether the author's device is being asked.
    asking: bool,
    asked: bool,
    cache: Entity<Cache>,
    /// The post, then its replies.
    posts: PostList,
    /// Whether the post is stored, once known.
    found: Option<bool>,
    /// Why storage could not be read for the post, shown with Retry.
    error: Option<SharedString>,
    loading: bool,
    exhausted: bool,
    /// Counts cuts of the list, so that a page requested before one is dropped.
    generation: u64,
    /// Events of the reply composer under the replies heading.
    _reply: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

impl ThreadView {
    pub fn new(
        id: Id,
        author: Option<Pubkey>,
        cache: Entity<Cache>,
        cx: &mut Context<Self>,
    ) -> Self {
        let posts = PostList::new(cache.clone(), cx).thread(id.clone());
        let mut this = Self {
            id,
            author,
            asking: false,
            asked: false,
            _subscriptions: vec![cx.observe(&cache, |_, _, cx| cx.notify())],
            cache,
            posts,
            found: None,
            error: None,
            loading: false,
            exhausted: false,
            generation: 0,
            _reply: None,
        };
        this.load_post(cx);
        this
    }

    pub fn id(&self) -> &Id {
        &self.id
    }

    /// The user published `post`; a reply to this post goes at the end.
    pub fn posted(&mut self, post: &Post, cx: &mut Context<Self>) {
        if post.reply_to.as_ref() == Some(&self.id) {
            self.refresh(cx);
        }
    }

    fn load_post(&mut self, cx: &mut Context<Self>) {
        let id = self.id.clone();
        let fetch =
            Node::global(cx).call(move |state| async move { api::get_post(&state, id).await });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Some(post)) => {
                        this.error = None;
                        this.found = Some(true);
                        let added = this.posts.append(vec![post]);
                        load_related(added, &this.cache, cx);
                        this.load_more(cx);
                    }
                    Ok(None) => {
                        this.error = None;
                        this.found = Some(false);
                        this.ask_author(cx);
                    }
                    Err(e) => {
                        log::warn!("loading a post: {e}");
                        this.error = Some(tr!("The post could not be read: {error}", error = e));
                        this.found = Some(false);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Ask the author's device for their posts, once, then look for the post again. The
    /// device sends the author's newest posts, so an old post may still be missing.
    fn ask_author(&mut self, cx: &mut Context<Self>) {
        let Some(author) = self.author.clone().filter(|_| !self.asked) else {
            return;
        };
        self.asked = true;
        self.asking = true;
        let sync = Node::global(cx)
            .call(move |state| async move { api::sync_posts(&state, author).await });
        cx.spawn(async move |this, cx| {
            let result = sync.await;
            let _ = this.update(cx, |this, cx| {
                this.asking = false;
                match result {
                    Ok(_) => this.load_post(cx),
                    Err(e) => log::info!("asking for the post {}: {e}", this.id),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Load the replies after the last one shown.
    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.exhausted || self.found != Some(true) {
            return;
        }
        let Some(last) = self.posts.last() else {
            return;
        };
        self.loading = true;
        let (id, after, after_id) = (self.id.clone(), last.timestamp, last.id.clone());
        let fetch = Node::global(cx).call(move |state| async move {
            api::get_replies(
                &state,
                id,
                Some(PAGE_SIZE as u32),
                Some(after),
                Some(after_id),
            )
            .await
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(replies) => {
                        this.exhausted = replies.len() < PAGE_SIZE;
                        let added = this.posts.append(replies);
                        load_related(added, &this.cache, cx);
                    }
                    Err(e) => log::warn!("loading replies: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Read the post and its first replies again, as many as are shown up to
    /// `REFRESH_MAX`, and make the list match them: new replies show and deleted ones
    /// leave. A deleted post leaves the page saying it is not stored, and a post that was
    /// not stored is looked for again.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        match self.found {
            Some(true) => {}
            // The post may have been stored since.
            Some(false) => return self.load_post(cx),
            None => return,
        }
        let Some(token) = self.posts.start_refresh() else {
            return;
        };
        let limit = self
            .posts
            .len()
            .saturating_sub(1)
            .clamp(PAGE_SIZE, REFRESH_MAX);
        let id = self.id.clone();
        let fetch = Node::global(cx).call(move |state| async move {
            let post = api::get_post(&state, id.clone()).await?;
            let replies = api::get_replies(&state, id, Some(limit as u32), None, None).await?;
            Ok((post, replies))
        });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                let end = this.posts.finish_refresh(token);
                if end.again {
                    this.refresh(cx);
                }
                match result {
                    // The list changed meanwhile: the refresh asked for above reads it.
                    Ok(_) if !end.merge => {}
                    Ok((None, _)) => {
                        this.found = Some(false);
                        this.posts.clear();
                    }
                    Ok((Some(_), replies)) => {
                        let merge = this.posts.merge_head(replies, limit);
                        this.exhausted = merge.every;
                        if merge.cut {
                            // A page requested before the cut no longer follows the
                            // list's last reply.
                            this.generation += 1;
                            this.loading = false;
                        }
                        load_related(&merge.added, &this.cache, cx);
                    }
                    Err(e) => log::warn!("loading replies: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl PostListOwner for ThreadView {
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

impl ThreadView {
    /// Put the reply composer under the replies heading once the post is shown. A reply
    /// written there goes to the end of the thread.
    fn add_reply_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.posts.reply_composer().is_some() {
            return;
        }
        let Some(post) = self.posts.first() else {
            return;
        };
        let target = ComposeTarget::Reply {
            id: post.id.clone(),
            author: post.author.clone(),
        };
        let cache = self.cache.clone();
        let composer = cx.new(|cx| Composer::new(cache, Some(target), window, cx).permanent());
        self._reply = Some(cx.subscribe_in(
            &composer,
            window,
            |this, _, event: &ComposerEvent, _, cx| {
                if let ComposerEvent::Posted(post) = event {
                    let id = this.id.clone();
                    this.cache
                        .update(cx, |cache, cx| cache.load_engagement([id], cx));
                    crate::app::posted((**post).clone(), cx);
                }
            },
        ));
        self.posts.set_reply_composer(composer);
    }
}

impl Render for ThreadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.found == Some(true) {
            self.add_reply_composer(window, cx);
        }
        let theme = cx.theme();
        let header = h_flex()
            .gap_3()
            .p_3()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Button::new("thread-back")
                    .label(tr!("Back"))
                    .ghost()
                    .label_at_start(Size::Small)
                    .on_click(|_, _, cx| go_back(cx)),
            )
            .child(div().font_weight(FontWeight::SEMIBOLD).child(tr!("Post")));
        let body = match self.found {
            Some(true) => self.posts.element(cx),
            Some(false) if self.error.is_some() => v_flex()
                .p_4()
                .gap_2()
                .items_start()
                .text_color(theme.danger)
                .children(self.error.clone())
                .child(
                    Button::new("thread-retry")
                        .label(tr!("Retry"))
                        .outline()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.error = None;
                            this.found = None;
                            this.load_post(cx);
                            cx.notify();
                        })),
                )
                .into_any_element(),
            Some(false) if self.asking => div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(tr!("Asking the author's device for the post..."))
                .into_any_element(),
            Some(false) => v_flex()
                .p_4()
                .gap_2()
                .items_start()
                .text_color(theme.muted_foreground)
                .child(tr!("This post is not stored on this device."))
                .child(div().text_sm().child(if self.asked {
                    tr!(
                        "The author's device did not send it: the device could not be reached, \
                         the post is older than the posts it sends, or the post was deleted."
                    )
                } else {
                    tr!("It may not have been synced yet. Try its author's profile.")
                }))
                .children(self.author.clone().map(|author| {
                    Button::new("thread-author")
                        .label(tr!("Author's profile"))
                        .outline()
                        .on_click(move |_, _, cx| open_profile(author.clone(), cx))
                }))
                .into_any_element(),
            None => div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(tr!("Loading..."))
                .into_any_element(),
        };
        v_flex().size_full().child(header).child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, reveal, shows};
    use crate::app::{go_back, open_post_link, open_thread};
    use crate::post_list::PostListOwner;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{App, AppContext, TestAppContext};
    use std::time::Duration;

    #[gpui_kit::test]
    fn a_post_opens_with_its_replies_oldest_first(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        let write = |node: &TestNode, text: &str, reply_to: Option<&Post>| {
            // Posts written in the same millisecond would be ordered by id.
            std::thread::sleep(Duration::from_millis(5));
            let text = text.to_string();
            let reply = reply_to.map(|p| (p.id.clone(), p.author.clone()));
            node.run(move |state| async move {
                let (id, author) = reply.unzip();
                api::create_post(
                    &state,
                    api::NewPost {
                        content: text,
                        reply_to: id,
                        reply_to_author: author,
                        ..Default::default()
                    },
                )
                .await
            })
        };
        let post = write(&peer, "From Bea", None);
        let first = write(&peer, "First reply", Some(&post));
        let second = write(&peer, "Second reply", Some(&post));
        node.befriend(&peer);
        let bea = peer.pubkey();
        let sync = move |node: &TestNode| {
            let bea = bea.clone();
            node.run(move |state| async move { api::sync_posts(&state, bea).await });
        };
        sync(&node);
        let (window, app) = open(cx, node.take_events());
        let thread = |cx: &mut TestAppContext| app.read_with(cx, |app, _| app.thread());
        let shown = |cx: &mut TestAppContext| {
            let thread = thread(cx).expect("a thread is shown");
            thread.read_with(cx, |thread, _| {
                thread
                    .posts
                    .posts()
                    .iter()
                    .map(|p| p.content.clone())
                    .collect::<Vec<_>>()
            })
        };

        // The age of a post opens its thread.
        let time = format!("time-{}", post.id);
        wait_until(cx, |cx| shows(window, &time, cx));
        click(window, &time, cx);
        wait_until(cx, |cx| thread(cx).is_some_and(|_| shown(cx).len() == 3));
        assert_eq!(shown(cx), ["From Bea", "First reply", "Second reply"]);
        assert!(shows(window, &format!("author-{}", first.id), cx));
        assert!(shows(window, &format!("author-{}", second.id), cx));
        // Replies to the post do not repeat it above themselves.
        assert!(!shows(window, &format!("context-{}", first.id), cx));

        // The reply composer under the heading stays open, without Cancel; Reply on the
        // post focuses it rather than opening another.
        let reply_composer = |cx: &mut TestAppContext| {
            thread(cx)
                .expect("a thread is shown")
                .read_with(cx, |thread, _| thread.posts.reply_composer().cloned())
                .expect("a reply composer")
        };
        assert!(!shows(window, "cancel-compose", cx));
        click(window, &format!("reply-{}", post.id), cx);
        cx.run_until_parked();
        let inline = thread(cx)
            .unwrap()
            .read_with(cx, |thread, _| thread.posts.composer().is_some());
        assert!(!inline);

        // A reply written there shows at the end, and the composer empties.
        let act = |cx: &mut TestAppContext, action: &dyn Fn(&mut Window, &mut App)| {
            cx.update_window(window, |_, window, cx| action(window, cx))
                .expect("app window");
            cx.run_until_parked();
        };
        act(cx, &|window, cx| window.input("Mine", cx));
        assert_eq!(reply_composer(cx).read_with(cx, |c, cx| c.text(cx)), "Mine");
        act(cx, &|window, cx| window.press("enter", cx));
        wait_until(cx, |cx| shown(cx).len() == 4);
        assert_eq!(shown(cx)[3], "Mine");
        assert_eq!(reply_composer(cx).read_with(cx, |c, cx| c.text(cx)), "");
        let newest = app
            .read_with(cx, |app, _| app.feed().clone())
            .read_with(cx, |feed, _| {
                feed.posts().posts().first().map(|p| p.content.clone())
            });
        assert_eq!(newest.as_deref(), Some("Mine"));

        // A reply that arrives later shows too.
        write(&peer, "Third reply", Some(&post));
        sync(&node);
        wait_until(cx, |cx| shown(cx).len() == 5);
        assert_eq!(shown(cx)[4], "Third reply");

        // A reply its author deleted leaves the thread.
        let deleted = first.id.clone();
        peer.run(move |state| async move { api::delete_post(&state, deleted).await });
        sync(&node);
        wait_until(cx, |cx| shown(cx).len() == 4);
        assert_eq!(
            shown(cx),
            ["From Bea", "Second reply", "Mine", "Third reply"]
        );

        // Back returns to the feed, which is read again: the deleted reply has left it.
        // There a quote opens the thread of the quoted post.
        cx.update(go_back);
        cx.run_until_parked();
        assert!(thread(cx).is_none());
        let feed = app.read_with(cx, |app, _| app.feed().clone());
        wait_until(cx, |cx| {
            feed.read_with(cx, |feed, _| {
                feed.posts().posts().iter().all(|p| p.id != first.id)
            })
        });
        let (id, author) = (post.id.clone(), post.author.clone());
        let quote = peer.run(move |state| async move {
            api::create_post(
                &state,
                api::NewPost {
                    content: "See this".into(),
                    quote_of: Some(id),
                    quote_of_author: Some(author),
                    ..Default::default()
                },
            )
            .await
        });
        sync(&node);
        let quoted = format!("quoted-{}", quote.id);
        wait_until(cx, |cx| shows(window, &quoted, cx));
        click(window, &quoted, cx);
        wait_until(cx, |cx| thread(cx).is_some_and(|_| shown(cx).len() == 4));
        let opened =
            |cx: &mut TestAppContext| thread(cx).map(|t| t.read_with(cx, |t, _| t.id().clone()));
        assert_eq!(opened(cx), Some(post.id.clone()));
        cx.update(go_back);
        cx.run_until_parked();
        assert!(thread(cx).is_none());

        // In the feed a reply starts with the post it replies to, which opens its thread.
        let context = format!("context-{}", second.id);
        wait_until(cx, |cx| shows(window, &context, cx));
        reveal(window, "posts", &context, cx);
        click(window, &context, cx);
        cx.run_until_parked();
        assert_eq!(opened(cx), Some(post.id.clone()));
        cx.update(go_back);
        cx.run_until_parked();

        // A post not stored here says so.
        cx.update(|cx| open_thread(protocol::test_util::id("missing"), cx));
        wait_until(cx, |cx| {
            thread(cx).is_some_and(|t| t.read_with(cx, |t, _| t.found == Some(false)))
        });
    }

    #[gpui_kit::test]
    fn a_post_stored_after_its_thread_opened_shows(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        let post =
            peer.run(
                |state| async move { api::create_post(&state, api::NewPost::text("Later")).await },
            );
        let (_window, app) = open(cx, node.take_events());
        let id = post.id.clone();
        cx.update(|cx| open_thread(id, cx));
        let thread = |cx: &mut TestAppContext| app.read_with(cx, |app, _| app.thread());
        wait_until(cx, |cx| {
            thread(cx).is_some_and(|t| t.read_with(cx, |t, _| t.found == Some(false)))
        });

        node.befriend(&peer);
        let bea = peer.pubkey();
        node.run(move |state| async move { api::sync_posts(&state, bea).await });
        wait_until(cx, |cx| {
            thread(cx).is_some_and(|t| {
                t.read_with(cx, |t, _| t.found == Some(true) && t.posts.len() == 1)
            })
        });
    }

    #[gpui_kit::test]
    fn a_linked_post_is_asked_for_from_its_authors_device(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        let post = peer.run(|state| async move {
            api::create_post(&state, api::NewPost::text("From Bea")).await
        });
        node.befriend(&peer);
        let (window, app) = open(cx, node.take_events());
        let thread = |cx: &mut TestAppContext| app.read_with(cx, |app, _| app.thread());
        let shown = |cx: &mut TestAppContext| {
            thread(cx).is_some_and(|thread| {
                thread.read_with(cx, |thread, _| {
                    thread.posts.posts().iter().any(|p| p.content == "From Bea")
                })
            })
        };

        let (author, id) = (post.author.clone(), post.id.clone());
        cx.update(|cx| open_post_link(author, id, cx));
        wait_until(cx, shown);

        // A post the author's device does not send: the page says so and leads to the
        // author's profile.
        cx.update(go_back);
        let missing = protocol::Id::from_bytes([9; protocol::Id::LEN]);
        let author = post.author.clone();
        cx.update(|cx| open_post_link(author, missing, cx));
        wait_until(cx, |cx| shows(window, "thread-author", cx));
        let asked = thread(cx)
            .expect("a thread is shown")
            .read_with(cx, |thread, _| (thread.asked, thread.asking, thread.found));
        assert_eq!(asked, (true, false, Some(false)));
        click(window, "thread-author", cx);
        let profile = app.read_with(cx, |app, cx| {
            app.profile().map(|p| p.read(cx).pubkey().clone())
        });
        assert_eq!(profile, Some(post.author.clone()));
    }
}
