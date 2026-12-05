//! The interface between the node and the frontend that runs it.
//!
//! The node reports changes as `AppEvent`s and asks the user through `Frontend::confirm`.
//! A frontend implements `Frontend` and passes it to `crate::start`.

use crate::state::AppState;
use futures_lite::future::Boxed;
use proscenium_types::{CallEvent, Interaction, Post, StageEvent, StoredMessage};
use serde::Serialize;
use std::sync::{Arc, OnceLock, Weak};

/// A change the frontend may show. Serializes to the event payload only: a unit variant
/// as `null`, a newtype variant as its value, a struct variant as a map. `name` returns
/// the event name.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum AppEvent {
    /// The feed holds new, changed or deleted posts or interactions.
    FeedUpdated,
    /// A new notification was stored.
    NotificationReceived,
    /// A post mentions the local user.
    MentionedInPost(Post),
    /// The stored profile of the master pubkey changed.
    ProfileUpdated(String),
    /// An interaction was stored.
    InteractionReceived(Interaction),
    /// An interaction was deleted.
    InteractionDeleted { id: String, author: String },
    /// The online state of the follower with this master pubkey changed.
    FollowerChanged(String),
    /// A new follower with this master pubkey.
    NewFollower(String),
    /// A follow request from this master pubkey was stored.
    FollowRequestReceived(String),
    /// A direct message was stored.
    DmReceived {
        from: String,
        message: StoredMessage,
        stranger: bool,
        notify: bool,
    },
    /// A message the local user sent was delivered.
    DmDelivered { message_id: String },
    /// The peer read the messages up to this one.
    DmRead { message_id: String },
    /// A device sync imported messages of the conversation with `peer`.
    DmSynced {
        peer: String,
        messages: Vec<StoredMessage>,
    },
    /// The peer is typing.
    TypingIndicator { peer: String },
    /// The state of a call changed.
    CallState(CallEvent),
    /// A followed user started a stage. The host signed the announcement.
    StageAnnounced {
        stage_id: String,
        title: String,
        ticket: String,
        host_pubkey: String,
        started_at: u64,
    },
    /// The stage with this id ended. The host signed the end.
    StageEndedRemote(String),
    /// A change in the stage the local user is in.
    Stage(StageEvent),
    /// The device list of the local user changed.
    LinkedDevicesChanged,
    /// The link code both devices show while linking.
    DeviceLinkCode(String),
    /// A step of a device link this device serves.
    DeviceLinkProgress(LinkProgress),
}

impl AppEvent {
    /// The event name.
    pub fn name(&self) -> &'static str {
        match self {
            Self::FeedUpdated => "feed-updated",
            Self::NotificationReceived => "notification-received",
            Self::MentionedInPost(_) => "mentioned-in-post",
            Self::ProfileUpdated(_) => "profile-updated",
            Self::InteractionReceived(_) => "interaction-received",
            Self::InteractionDeleted { .. } => "interaction-deleted",
            Self::FollowerChanged(_) => "follower-changed",
            Self::NewFollower(_) => "new-follower",
            Self::FollowRequestReceived(_) => "follow-request-received",
            Self::DmReceived { .. } => "dm-received",
            Self::DmDelivered { .. } => "dm-delivered",
            Self::DmRead { .. } => "dm-read",
            Self::DmSynced { .. } => "dm-synced",
            Self::TypingIndicator { .. } => "typing-indicator",
            Self::CallState(_) => "call-state",
            Self::StageAnnounced { .. } => "stage-announced",
            Self::StageEndedRemote(_) => "stage-ended-remote",
            Self::Stage(_) => "stage-event",
            Self::LinkedDevicesChanged => "linked-devices-changed",
            Self::DeviceLinkCode(_) => "device-link-code",
            Self::DeviceLinkProgress(_) => "device-link-progress",
        }
    }
}

/// A step of a device link served by this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn payloads_serialize_without_the_variant_name() {
        let payload = |event: AppEvent| serde_json::to_value(&event).unwrap();
        assert_eq!(payload(AppEvent::FeedUpdated), json!(null));
        assert_eq!(payload(AppEvent::ProfileUpdated("pk".into())), json!("pk"));
        assert_eq!(
            payload(AppEvent::DmRead {
                message_id: "m".into()
            }),
            json!({ "message_id": "m" })
        );
        assert_eq!(
            payload(AppEvent::InteractionDeleted {
                id: "i".into(),
                author: "a".into()
            }),
            json!({ "id": "i", "author": "a" })
        );
        assert_eq!(
            payload(AppEvent::DeviceLinkProgress(LinkProgress::BundleSent)),
            json!("bundle_sent")
        );
        assert_eq!(
            payload(AppEvent::Stage(StageEvent::Kicked)),
            json!({ "type": "kicked" })
        );
    }
}
