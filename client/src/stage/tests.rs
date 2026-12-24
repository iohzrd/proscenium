use super::model::*;
use super::view::*;
use crate::app::AppView;
use crate::app::tests::{click, open, open_sized, shows};
use crate::test_node::{TestNode, wait_until};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, Bounds, ElementId, Pixels, TestAppContext, px, size};
use gpui_kit::{AppContext, Entity, SharedString};
use node::api;
use node::host::AppEvent;
use node::types::{StageEvent, StageParticipant, StageState};
use protocol::test_util::*;
use protocol::{Id, Pubkey, StageRole, now_millis, short_id};

/// The element id `{prefix}-{stage id}` of the stage `id(name)`.
fn stage_element(prefix: &str, name: &str) -> String {
    format!("{prefix}-{}", id(name))
}

fn pubkey() -> Pubkey {
    Pubkey::from(iroh::SecretKey::generate().public())
}

/// The text painted inside the element `id` in the next frame, in paint order,
/// joined by spaces.
fn text_in(window: AnyWindowHandle, id: &str, cx: &mut TestAppContext) -> String {
    let id = ElementId::Name(SharedString::from(id.to_string()));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        gpui_kit::base::test_support::texts(window)
            .iter()
            .filter(|text| text.path().contains(&id))
            .map(|text| text.text().to_string())
            .collect::<Vec<_>>()
            .join(" ")
    })
    .expect("app window")
}

fn bounds(window: AnyWindowHandle, id: &str, cx: &mut TestAppContext) -> Bounds<Pixels> {
    let id = SharedString::from(id.to_string());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.find(id).bounds()
    })
    .expect("app window")
}

/// Give `pubkey` a stored profile named `display_name` in the app's cache, which
/// names stage participants.
fn name(app: &Entity<AppView>, pubkey: &Pubkey, display_name: &str, cx: &mut TestAppContext) {
    let cache = app.read_with(cx, |app, _| app.cache().clone());
    let profile = protocol::Profile {
        display_name: display_name.into(),
        bio: String::new(),
        avatar_hash: None,
        avatar_ticket: None,
        visibility: protocol::Visibility::Public,
        updated_at: 0,
        signature: Signature::default(),
    };
    cache.update(cx, |cache, cx| {
        cache.insert_profile(pubkey.clone(), profile, cx)
    });
}

fn member(pubkey: &Pubkey, role: StageRole) -> StageParticipant {
    StageParticipant {
        pubkey: pubkey.clone(),
        role,
        hand_raised: false,
        self_muted: false,
        host_muted: false,
    }
}

fn snapshot(
    stage_id: &Id,
    me: &Pubkey,
    my_role: StageRole,
    participants: Vec<StageParticipant>,
) -> AppEvent {
    AppEvent::Stage(StageEvent::StateSnapshot(StageState {
        stage_id: stage_id.clone(),
        title: format!("Stage {stage_id}"),
        host_pubkey: participants[0].pubkey.clone(),
        my_pubkey: me.clone(),
        my_role,
        participants,
        started_at: now_millis(),
        ticket: (my_role == StageRole::Host).then(|| format!("ticket-{stage_id}")),
        self_muted: false,
        hand_raised: false,
        relaying: false,
    }))
}

/// The microphone keeps recording off screen while the user speaks on a stage or has
/// raised their hand to, and not while they only listen.
#[gpui_kit::test]
fn speaking_on_a_stage_keeps_the_microphone(cx: &mut TestAppContext) {
    use crate::background::tests::{RECORDING, record_how};
    cx.update(gpui_kit::init);
    let mut node = TestNode::start(cx);
    node.set_profile("Tess");
    let asked = record_how(cx);
    let (_window, app) = open(cx, node.take_events());
    let model = app.read_with(cx, |app, _| app.stage().clone());
    let (me, host) = (node.pubkey(), pubkey());
    let role = |cx: &mut TestAppContext| {
        model.read_with(cx, |model, _| model.stage().map(|stage| stage.my_role))
    };

    node.emit(snapshot(
        &id("one"),
        &me,
        StageRole::Listener,
        vec![
            member(&host, StageRole::Host),
            member(&me, StageRole::Listener),
        ],
    ));
    wait_until(cx, |cx| role(cx) == Some(StageRole::Listener));
    assert!(asked.borrow().is_empty());

    node.emit(AppEvent::Stage(StageEvent::HandRaised {
        pubkey: me.clone(),
    }));
    wait_until(cx, |_| !asked.borrow().is_empty());
    assert_eq!(*asked.borrow(), [RECORDING]);
    node.emit(AppEvent::Stage(StageEvent::RoleChanged {
        pubkey: me.clone(),
        role: StageRole::Speaker,
    }));
    node.emit(AppEvent::Stage(StageEvent::HandLowered {
        pubkey: me.clone(),
    }));
    wait_until(cx, |cx| role(cx) == Some(StageRole::Speaker));
    cx.run_until_parked();
    assert_eq!(*asked.borrow(), [RECORDING]);

    node.emit(AppEvent::Stage(StageEvent::RoleChanged {
        pubkey: me.clone(),
        role: StageRole::Listener,
    }));
    wait_until(cx, |cx| role(cx) == Some(StageRole::Listener));
    cx.run_until_parked();
    assert_eq!(*asked.borrow(), [RECORDING, None]);

    node.emit(AppEvent::Stage(StageEvent::RoleChanged {
        pubkey: me.clone(),
        role: StageRole::CoHost,
    }));
    wait_until(cx, |cx| role(cx) == Some(StageRole::CoHost));
    node.emit(AppEvent::Stage(StageEvent::Ended {
        stage_id: id("one"),
    }));
    wait_until(cx, |cx| role(cx).is_none());
    cx.run_until_parked();
    assert_eq!(*asked.borrow(), [RECORDING, None, RECORDING, None]);
}

/// Stages are not created, joined or spoken in here: that opens audio devices. The
/// node's stage events are delivered as it would emit them; leaving, ending and
/// moderating are clicked, and the node, in no stage, refuses them.
#[gpui_kit::test]
fn a_stage_is_shown_from_its_events(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut node = TestNode::start(cx);
    node.set_profile("Tess");
    let (window, app) = open(cx, node.take_events());
    wait_until(cx, |cx| shows(window, "nav-stage", cx));
    cx.run_until_parked();
    let model = app.read_with(cx, |app, _| app.stage().clone());
    let me = node.pubkey();
    let (speaker, raiser, listener, newcomer) = (pubkey(), pubkey(), pubkey(), pubkey());

    click(window, "nav-stage", cx);
    wait_until(cx, |cx| shows(window, "stage-landing", cx));
    assert!(!shows(window, "stage-indicator", cx));

    name(&app, &speaker, "Sam", cx);
    let mut muted_speaker = member(&speaker, StageRole::Speaker);
    muted_speaker.self_muted = true;
    let mut hand = member(&raiser, StageRole::Listener);
    hand.hand_raised = true;
    node.emit(snapshot(
        &id("one"),
        &me,
        StageRole::Host,
        vec![
            member(&me, StageRole::Host),
            muted_speaker,
            hand,
            member(&listener, StageRole::Listener),
        ],
    ));
    wait_until(cx, |cx| shows(window, "stage-title", cx));
    for id in [
        format!("speaker-{me}"),
        format!("speaker-{speaker}"),
        format!("muted-{speaker}"),
        format!("listener-{raiser}"),
        format!("hand-{raiser}"),
        format!("promote-hand-{raiser}"),
        format!("listener-{listener}"),
        "stage-invite".into(),
        "stage-mute".into(),
        "stage-end".into(),
        "chat-empty".into(),
    ] {
        assert!(shows(window, &id, cx), "{id}");
    }
    assert!(!shows(window, "stage-leave", cx));
    assert!(!shows(window, "stage-hand", cx));
    assert!(!shows(window, &format!("speaker-{raiser}"), cx));

    // Chat names a participant by their stage name and a sender without a profile by
    // short id.
    node.emit(AppEvent::Stage(StageEvent::Chat {
        pubkey: speaker.clone(),
        text: "hello".into(),
    }));
    node.emit(AppEvent::Stage(StageEvent::Chat {
        pubkey: newcomer.clone(),
        text: "x".repeat(MAX_CHAT_CHARS + 10),
    }));
    wait_until(cx, |cx| {
        model.read_with(cx, |model, _| model.chat.len() == 2)
    });
    let (first, second) = model.read_with(cx, |model, _| {
        assert_eq!(model.chat[0].text, "hello");
        assert_eq!(model.chat[1].text.chars().count(), MAX_CHAT_CHARS);
        (model.chat[0].id, model.chat[1].id)
    });
    assert_eq!(text_in(window, &format!("chat-{first}"), cx), "Sam");
    assert_eq!(
        text_in(window, &format!("chat-{second}"), cx),
        short_id(&newcomer)
    );
    assert!(!shows(window, "chat-empty", cx));

    // Reactions float for a moment.
    node.emit(AppEvent::Stage(StageEvent::Reaction {
        pubkey: speaker.clone(),
        emoji: QUICK_REACTIONS[0].into(),
    }));
    wait_until(cx, |cx| {
        model.read_with(cx, |model, _| !model.reactions.is_empty())
    });
    let reaction = model.read_with(cx, |model, _| model.reactions[0].id);
    assert!(shows(window, &format!("floating-{reaction}"), cx));
    cx.executor().advance_clock(REACTION_LIFETIME);
    assert!(!shows(window, &format!("floating-{reaction}"), cx));

    // Joins, departures, roles, mutes and hands.
    for event in [
        StageEvent::ParticipantJoined {
            pubkey: newcomer.clone(),
            role: StageRole::Listener,
        },
        StageEvent::ParticipantLeft {
            pubkey: raiser.clone(),
        },
        StageEvent::RoleChanged {
            pubkey: listener.clone(),
            role: StageRole::Speaker,
        },
        StageEvent::MuteChanged {
            pubkey: speaker.clone(),
            self_muted: false,
            host_muted: false,
        },
        StageEvent::HandRaised {
            pubkey: newcomer.clone(),
        },
    ] {
        node.emit(AppEvent::Stage(event));
    }
    wait_until(cx, |cx| shows(window, &format!("hand-{newcomer}"), cx));
    assert!(shows(window, &format!("listener-{newcomer}"), cx));
    assert!(!shows(window, &format!("listener-{raiser}"), cx));
    assert!(shows(window, &format!("speaker-{listener}"), cx));
    assert!(!shows(window, &format!("listener-{listener}"), cx));
    assert!(!shows(window, &format!("muted-{speaker}"), cx));
    node.emit(AppEvent::Stage(StageEvent::HandLowered {
        pubkey: newcomer.clone(),
    }));
    wait_until(cx, |cx| !shows(window, &format!("hand-{newcomer}"), cx));
    model.read_with(cx, |model, _| {
        let stage = model.stage().expect("in a stage");
        assert_eq!(stage.participants.len(), 4);
    });

    // A host mute shows on the speaker; the user's own mute shows on the controls.
    node.emit(AppEvent::Stage(StageEvent::MuteChanged {
        pubkey: speaker.clone(),
        self_muted: false,
        host_muted: true,
    }));
    node.emit(AppEvent::Stage(StageEvent::MuteChanged {
        pubkey: me.clone(),
        self_muted: true,
        host_muted: false,
    }));
    wait_until(cx, |cx| shows(window, &format!("muted-{me}"), cx));
    assert!(shows(window, &format!("muted-{speaker}"), cx));
    assert!(model.read_with(cx, |model, _| model.stage().is_some_and(|s| s.self_muted)));

    // The host's actions for a speaker; a refused one is shown and closes them.
    click(window, &format!("speaker-{speaker}"), cx);
    wait_until(cx, |cx| shows(window, "participant-actions", cx));
    assert!(shows(window, "action-demote", cx));
    assert!(!shows(window, "action-promote", cx));
    let mute_disabled = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("action-mute").disabled() == Some(true)
        })
        .expect("app window");
    assert!(
        mute_disabled,
        "a speaker muted by the host cannot be muted again"
    );
    click(window, "action-ban", cx);
    wait_until(cx, |cx| shows(window, "action-ban-confirm", cx));
    click(window, "action-close", cx);
    wait_until(cx, |cx| !shows(window, "participant-actions", cx));
    click(window, &format!("listener-{newcomer}"), cx);
    wait_until(cx, |cx| shows(window, "action-promote", cx));
    assert!(!shows(window, "action-ban-confirm", cx));
    click(window, "action-kick", cx);
    wait_until(cx, |cx| shows(window, "stage-toast", cx));
    assert!(!shows(window, "participant-actions", cx));
    // The user's own card has no actions.
    click(window, &format!("speaker-{me}"), cx);
    cx.run_until_parked();
    assert!(!shows(window, "participant-actions", cx));
    cx.executor().advance_clock(TOAST_DURATION);
    assert!(!shows(window, "stage-toast", cx));

    node.emit(AppEvent::Stage(StageEvent::MicrophoneUnavailable {
        reason: "no device".into(),
    }));
    wait_until(cx, |cx| shows(window, "stage-warning", cx));

    // Other pages show the indicator, which opens the stage again.
    click(window, "nav-feed", cx);
    wait_until(cx, |cx| shows(window, "stage-indicator", cx));
    assert!(shows(window, "indicator-mute", cx));
    click(window, "indicator-open", cx);
    wait_until(cx, |cx| shows(window, "stage-title", cx));
    assert!(!shows(window, "stage-indicator", cx));

    // The node is in no stage, so ending fails there and the stage is left.
    click(window, "stage-end", cx);
    wait_until(cx, |cx| shows(window, "stage-landing", cx));
    assert!(!shows(window, "stage-error", cx));
    assert!(!shows(window, "stage-toast", cx));

    // A listener's stage: raising a hand, leaving, no host actions.
    let host = pubkey();
    node.emit(snapshot(
        &id("two"),
        &me,
        StageRole::Listener,
        vec![
            member(&host, StageRole::Host),
            member(&me, StageRole::Listener),
        ],
    ));
    wait_until(cx, |cx| shows(window, "stage-hand", cx));
    assert!(shows(window, "stage-leave", cx));
    assert!(!shows(window, "stage-end", cx));
    assert!(!shows(window, "stage-invite", cx));
    assert!(!shows(window, "stage-mute", cx));
    assert!(shows(window, "chat-empty", cx));
    click(window, &format!("speaker-{host}"), cx);
    cx.run_until_parked();
    assert!(!shows(window, "participant-actions", cx));
    assert!(!shows(window, "stage-relaying", cx));

    // A speaker whose node relays the stage is told so.
    let AppEvent::Stage(StageEvent::StateSnapshot(mut relaying)) = snapshot(
        &id("two"),
        &me,
        StageRole::Speaker,
        vec![
            member(&host, StageRole::Host),
            member(&me, StageRole::Speaker),
        ],
    ) else {
        unreachable!("snapshot() builds a StateSnapshot");
    };
    relaying.relaying = true;
    node.emit(AppEvent::Stage(StageEvent::StateSnapshot(relaying)));
    wait_until(cx, |cx| shows(window, "stage-relaying", cx));

    // The chat stays with its stage.
    let chat = |cx: &mut TestAppContext| model.read_with(cx, |model, _| model.chat.len());
    node.emit(AppEvent::Stage(StageEvent::Chat {
        pubkey: host.clone(),
        text: "welcome".into(),
    }));
    let listeners = vec![
        member(&host, StageRole::Host),
        member(&me, StageRole::Listener),
    ];
    node.emit(snapshot(
        &id("two"),
        &me,
        StageRole::Listener,
        listeners.clone(),
    ));
    wait_until(cx, |cx| chat(cx) == 1);
    node.emit(snapshot(&id("four"), &me, StageRole::Listener, listeners));
    wait_until(cx, |cx| chat(cx) == 0);

    click(window, "nav-feed", cx);
    wait_until(cx, |cx| shows(window, "stage-indicator", cx));
    assert!(!shows(window, "indicator-mute", cx));

    // The end of another stage is not this one's.
    node.emit(AppEvent::Stage(StageEvent::Ended {
        stage_id: id("two"),
    }));
    cx.run_until_parked();
    assert!(shows(window, "stage-indicator", cx));
    node.emit(AppEvent::Stage(StageEvent::Ended {
        stage_id: id("four"),
    }));
    wait_until(cx, |cx| !shows(window, "stage-indicator", cx));
    click(window, "nav-stage", cx);
    wait_until(cx, |cx| shows(window, "stage-error", cx));
    assert_eq!(
        model.read_with(cx, |model, _| model.notice.clone()),
        Some("The stage ended.".into())
    );

    node.emit(snapshot(
        &id("three"),
        &me,
        StageRole::Speaker,
        vec![
            member(&host, StageRole::Host),
            member(&me, StageRole::Speaker),
        ],
    ));
    wait_until(cx, |cx| shows(window, "stage-mute", cx));
    assert!(model.read_with(cx, |model, _| model.notice.is_none()));
    node.emit(AppEvent::Stage(StageEvent::MuteChanged {
        pubkey: me.clone(),
        self_muted: false,
        host_muted: true,
    }));
    wait_until(cx, |cx| shows(window, "stage-muted-by-host", cx));
    node.emit(AppEvent::Stage(StageEvent::Kicked));
    wait_until(cx, |cx| shows(window, "stage-landing", cx));
    assert_eq!(
        model.read_with(cx, |model, _| model.notice.clone()),
        Some("You were removed from the stage.".into())
    );
}

/// Participants, chat senders and announcing hosts are named from their stored
/// profiles; without one, by short id.
#[gpui_kit::test]
fn participants_are_named_from_their_stored_profiles(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut node = TestNode::start(cx);
    let peer = TestNode::start_peer();
    node.set_profile("Tess");
    peer.set_profile("Bea");
    node.befriend(&peer);
    let (me, bea, stranger) = (node.pubkey(), peer.pubkey(), pubkey());
    let stored = {
        let bea = bea.clone();
        node.run(move |state| async move { api::get_remote_profile(&state, bea).await })
    };
    assert_eq!(stored.map(|p| p.display_name).as_deref(), Some("Bea"));
    let (window, app) = open(cx, node.take_events());
    wait_until(cx, |cx| shows(window, "nav-stage", cx));
    cx.run_until_parked();
    let model = app.read_with(cx, |app, _| app.stage().clone());

    click(window, "nav-stage", cx);
    let mut hand = member(&bea, StageRole::Listener);
    hand.hand_raised = true;
    node.emit(snapshot(
        &id("one"),
        &me,
        StageRole::Host,
        vec![
            member(&me, StageRole::Host),
            hand,
            member(&stranger, StageRole::Listener),
        ],
    ));
    wait_until(cx, |cx| {
        text_in(window, &format!("raised-{bea}"), cx).ends_with("Bea")
    });
    assert!(text_in(window, &format!("speaker-{me}"), cx).ends_with("Tess"));
    assert_eq!(text_in(window, &format!("listener-{bea}"), cx), "Bea");
    assert_eq!(
        text_in(window, &format!("listener-{stranger}"), cx),
        short_id(&stranger)
    );

    node.emit(AppEvent::Stage(StageEvent::Chat {
        pubkey: bea.clone(),
        text: "hi".into(),
    }));
    wait_until(cx, |cx| {
        model.read_with(cx, |model, _| model.chat.len() == 1)
    });
    let chat_id = model.read_with(cx, |model, _| model.chat[0].id);
    assert_eq!(text_in(window, &format!("chat-{chat_id}"), cx), "Bea");

    node.emit(AppEvent::StageAnnounced {
        stage_id: id("a"),
        title: "Stage a".into(),
        ticket: "ticket-a".into(),
        host_pubkey: bea.clone(),
        started_at: now_millis(),
    });
    click(window, "nav-feed", cx);
    wait_until(cx, |cx| shows(window, &stage_element("live-host", "a"), cx));
    assert!(text_in(window, &stage_element("live-host", "a"), cx).starts_with("Bea"));
}

/// In a phone-width window the chat is under the participants, and no control or
/// name reaches past the window's right edge.
#[gpui_kit::test]
fn a_narrow_room_fits_its_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut node = TestNode::start(cx);
    node.set_profile("Tess");
    let width = px(400.);
    let (window, app) = open_sized(cx, node.take_events(), size(width, px(800.)));
    wait_until(cx, |cx| shows(window, "nav-stage", cx));
    cx.run_until_parked();
    click(window, "nav-stage", cx);
    let (me, raiser) = (node.pubkey(), pubkey());
    let mut hand = member(&raiser, StageRole::Listener);
    hand.hand_raised = true;
    name(
        &app,
        &raiser,
        "A listener whose name is longer than the column",
        cx,
    );
    node.emit(snapshot(
        &id("one"),
        &me,
        StageRole::Host,
        vec![member(&me, StageRole::Host), hand],
    ));
    wait_until(cx, |cx| {
        shows(window, &format!("promote-hand-{raiser}"), cx)
    });
    for id in [
        format!("promote-hand-{raiser}"),
        format!("raised-{raiser}"),
        format!("listener-{raiser}"),
        format!("hand-{raiser}"),
        "stage-chat-panel".into(),
        "chat-send".into(),
        "stage-mute".into(),
        format!("reaction-{}", QUICK_REACTIONS.len() - 1),
        "stage-end".into(),
    ] {
        let right = bounds(window, &id, cx).right();
        assert!(right <= width, "{id} ends at {right:?}");
    }
    let (room, chat) = (
        bounds(window, "stage-room", cx),
        bounds(window, "stage-chat-panel", cx),
    );
    assert!(chat.top() >= room.bottom(), "{room:?} {chat:?}");
    // The long name is cut at the column's edge, not shrunk to nothing.
    let chip = bounds(window, &format!("listener-{raiser}"), cx);
    assert!(chip.size.width > width / 2., "{chip:?}");
    // The reactions have a row of their own above Mute and End Stage.
    let (reaction, end) = (
        bounds(window, "reaction-0", cx),
        bounds(window, "stage-end", cx),
    );
    assert!(reaction.bottom() <= end.top(), "{reaction:?} {end:?}");
}

#[gpui_kit::test]
fn announced_stages_are_shown_until_they_end_or_expire(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut node = TestNode::start(cx);
    node.set_profile("Tess");
    let (window, app) = open(cx, node.take_events());
    wait_until(cx, |cx| shows(window, "nav-feed", cx));
    cx.run_until_parked();
    let announce = |id: &Id| {
        node.emit(AppEvent::StageAnnounced {
            stage_id: id.clone(),
            title: format!("Stage {id}"),
            ticket: format!("ticket-{id}"),
            host_pubkey: pubkey(),
            started_at: now_millis() - 5 * 60 * 1000,
        })
    };

    announce(&id("a"));
    announce(&id("b"));
    wait_until(cx, |cx| shows(window, &stage_element("live", "b"), cx));
    assert!(shows(window, &stage_element("live", "a"), cx));
    // The window is too narrow for the panel beside the page.
    assert!(!shows(window, "live-panel", cx));
    click(window, &stage_element("live-join", "a"), cx);
    wait_until(cx, |cx| shows(window, "stage-landing", cx));
    let ticket = app.read_with(cx, |app, cx| {
        app.stage_view()
            .read(cx)
            .ticket_input()
            .read(cx)
            .value()
            .to_string()
    });
    assert_eq!(ticket, format!("ticket-{}", id("a")));

    click(window, "nav-feed", cx);
    wait_until(cx, |cx| shows(window, &stage_element("live", "a"), cx));
    node.emit(AppEvent::StageEndedRemote(id("a")));
    wait_until(cx, |cx| !shows(window, &stage_element("live", "a"), cx));
    // An announcement sent before the end does not bring the stage back.
    announce(&id("a"));
    announce(&id("b"));
    cx.run_until_parked();
    assert!(!shows(window, &stage_element("live", "a"), cx));

    // Announcements expire unless repeated.
    cx.executor()
        .advance_clock(ANNOUNCEMENT_TTL - ANNOUNCEMENT_SWEEP);
    announce(&id("c"));
    cx.run_until_parked();
    cx.executor().advance_clock(ANNOUNCEMENT_SWEEP * 2);
    assert!(!shows(window, &stage_element("live", "b"), cx));
    assert!(shows(window, &stage_element("live", "c"), cx));
    let live: Vec<Id> = app.read_with(cx, |app, cx| {
        app.stage()
            .read(cx)
            .live()
            .iter()
            .map(|live| live.stage_id.clone())
            .collect()
    });
    assert_eq!(live, [id("c")]);
}

#[gpui_kit::test]
fn a_wide_window_shows_live_stages_beside_every_page(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut node = TestNode::start(cx);
    node.set_profile("Tess");
    let (window, _) = open_sized(cx, node.take_events(), size(px(1200.), px(800.)));
    wait_until(cx, |cx| shows(window, "nav-discover", cx));
    cx.run_until_parked();
    assert!(!shows(window, "live-panel", cx));
    node.emit(AppEvent::StageAnnounced {
        stage_id: id("a"),
        title: "Stage a".into(),
        ticket: "ticket-a".into(),
        host_pubkey: pubkey(),
        started_at: now_millis(),
    });
    wait_until(cx, |cx| shows(window, &stage_element("panel", "a"), cx));
    assert!(
        shows(window, &stage_element("live", "a"), cx),
        "the feed shows it too"
    );
    click(window, "nav-discover", cx);
    cx.run_until_parked();
    assert!(shows(window, &stage_element("panel", "a"), cx));
    assert!(!shows(window, &stage_element("live", "a"), cx));
    click(window, &stage_element("panel-join", "a"), cx);
    wait_until(cx, |cx| shows(window, "stage-landing", cx));
    assert!(shows(window, "live-panel", cx));
}

#[test]
fn elapsed_times_are_read() {
    let start = 1_000_000;
    assert_eq!(elapsed_label(start, start + 59_999), "just started");
    assert_eq!(elapsed_label(start, start + 60_000), "1m");
    assert_eq!(elapsed_label(start, start + 59 * 60_000), "59m");
    assert_eq!(elapsed_label(start, start + 125 * 60_000), "2h 5m");
    assert_eq!(elapsed_label(start + 10, start), "just started");
}
