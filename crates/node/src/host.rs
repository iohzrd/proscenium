//! The interface between the node and the frontend that runs it.
//!
//! The node reports changes as `AppEvent`s and asks the user through `Frontend::confirm`.
//! A frontend implements `Frontend` and passes it to `crate::start`.

use crate::state::AppState;
use crate::types::{CallEvent, StageEvent};
use futures_lite::future::Boxed;
use protocol::{Id, Interaction, Post, Pubkey, StoredMessage};
use std::sync::{Arc, OnceLock, Weak};

/// A change the frontend may show.
#[derive(Debug, Clone)]
pub enum AppEvent {
    /// The feed holds new, changed or deleted posts or interactions.
    FeedUpdated,
    /// A new notification was stored.
    NotificationReceived,
    /// A post mentions the local user.
    MentionedInPost(Post),
    /// The stored profile of the master pubkey changed.
    ProfileUpdated(Pubkey),
    /// An interaction was stored.
    InteractionReceived(Interaction),
    /// An interaction was deleted.
    InteractionDeleted { id: Id, author: Pubkey },
    /// The online state of the follower with this master pubkey changed.
    FollowerChanged(Pubkey),
    /// A new follower with this master pubkey.
    NewFollower(Pubkey),
    /// A follow request from this master pubkey was stored.
    FollowRequestReceived(Pubkey),
    /// What is known about why the posts of this followed user do not arrive changed
    /// (`api::get_follow_access`).
    FollowAccessChanged(Pubkey),
    /// A direct message was stored.
    DmReceived {
        from: Pubkey,
        message: StoredMessage,
        stranger: bool,
        notify: bool,
    },
    /// A message the local user sent was delivered.
    DmDelivered { message_id: Id },
    /// A message the local user sent to `peer` will not be sent again: the peer rejected
    /// it, or it stayed undelivered for `OUTBOX_MAX_AGE`. `api::retry_dm` queues it
    /// again; `api::get_failed_dm_ids` lists the failed messages of a conversation.
    DmFailed { peer: Pubkey, message_id: Id },
    /// The peer read the messages up to this one.
    DmRead { message_id: Id },
    /// A device sync imported messages of the conversation with `peer`.
    DmSynced {
        peer: Pubkey,
        messages: Vec<StoredMessage>,
    },
    /// The peer is typing.
    TypingIndicator { peer: Pubkey },
    /// The state of a call changed.
    CallState(CallEvent),
    /// A followed user started a stage. The host signed the announcement.
    StageAnnounced {
        stage_id: Id,
        title: String,
        ticket: String,
        host_pubkey: Pubkey,
        started_at: u64,
    },
    /// The stage with this id ended. The host signed the end.
    StageEndedRemote(Id),
    /// A change in the stage the local user is in.
    Stage(StageEvent),
    /// The device list of the local user changed.
    LinkedDevicesChanged,
    /// The link code both devices show while linking.
    DeviceLinkCode(String),
    /// A step of a device link this device serves.
    DeviceLinkProgress(LinkProgress),
}

/// A step of a device link served by this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkProgress {
    /// The new device connected; the user compares the link code.
    Confirming,
    /// The user declined the link code.
    Declined,
    /// The confirmation could not be shown.
    Failed,
    /// The link bundle was sent to the new device.
    BundleSent,
}

/// A question with a confirm and a cancel answer, asked before an operation that destroys
/// data or reveals key material.
#[derive(Debug, Clone)]
pub struct ConfirmRequest {
    pub title: String,
    pub message: String,
    /// Label of the confirm answer.
    pub confirm_label: String,
}

/// What the node needs from the frontend that runs it.
pub trait Frontend: Send + Sync + 'static {
    /// Show `event`. Called from any thread; must not block.
    fn emit(&self, event: AppEvent);

    /// Ask the user `request`; resolves to `true` only if the user chose the confirm
    /// answer. The question must be shown where content the node received cannot answer
    /// it, such as a native dialog.
    fn confirm(&self, request: ConfirmRequest) -> Boxed<bool>;

    /// Restart the application.
    fn request_restart(&self);
}

/// Handle to the frontend, held by the services of the node. Also reaches the
/// `AppState` once `crate::start` built it.
#[derive(Clone)]
pub struct Host {
    frontend: Arc<dyn Frontend>,
    state: Arc<OnceLock<Weak<AppState>>>,
}

impl Host {
    pub(crate) fn new(frontend: Arc<dyn Frontend>) -> Self {
        Self {
            frontend,
            state: Arc::new(OnceLock::new()),
        }
    }

    pub(crate) fn emit(&self, event: AppEvent) {
        self.frontend.emit(event);
    }

    /// Ask the user to confirm; see `Frontend::confirm`.
    pub(crate) async fn confirm(&self, title: &str, message: &str, confirm_label: &str) -> bool {
        self.frontend
            .confirm(ConfirmRequest {
                title: title.to_string(),
                message: message.to_string(),
                confirm_label: confirm_label.to_string(),
            })
            .await
    }

    pub(crate) fn request_restart(&self) {
        self.frontend.request_restart();
    }

    /// Store the state of the node. Only the first call has an effect.
    pub(crate) fn set_state(&self, state: &Arc<AppState>) {
        let _ = self.state.set(Arc::downgrade(state));
    }

    /// The state of the node, or `None` while `crate::start` has not built it yet.
    pub(crate) fn state(&self) -> Option<Arc<AppState>> {
        self.state.get().and_then(Weak::upgrade)
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use std::sync::Mutex;

    /// A frontend that records events, answers every confirmation with `confirm` and
    /// ignores restart requests.
    #[derive(Default)]
    pub(crate) struct TestFrontend {
        pub(crate) events: Mutex<Vec<AppEvent>>,
        pub(crate) confirm: bool,
    }

    impl Frontend for TestFrontend {
        fn emit(&self, event: AppEvent) {
            self.events.lock().unwrap().push(event);
        }

        fn confirm(&self, _request: ConfirmRequest) -> Boxed<bool> {
            let confirm = self.confirm;
            Box::pin(async move { confirm })
        }

        fn request_restart(&self) {}
    }

    /// A `Host` with a `TestFrontend` that confirms nothing.
    pub(crate) fn test_host() -> Host {
        Host::new(Arc::new(TestFrontend::default()))
    }
}
