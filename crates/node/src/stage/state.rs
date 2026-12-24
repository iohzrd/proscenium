use crate::host::Host;
use crate::stage::command::ActorSender;
use crate::stage::control::{ControlPlane, ControlSigner, PRESENCE_EXPIRY};
use crate::stage::fanout::Fanout;
use crate::stage::mixer::MixerHandle;
use crate::stage::topology::TopologyManager;
use crate::util::RateWindow;
use iroh::endpoint::Connection;
use iroh::{Endpoint, PublicKey};
use protocol::{
    Id, MAX_STAGE_BANNED, MAX_STAGE_PARTICIPANTS, MAX_STAGE_SPEAKERS, MAX_TIMESTAMP_DRIFT_MS,
    Pubkey, RoomState, StageRole, StageTicket,
};
use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Listener connections one node serves. The topology manager assigns at most this many
/// listeners to the host.
pub(super) const LISTENER_CAPACITY: usize = 64;
/// Extra listener connections the host accepts above `LISTENER_CAPACITY`. Covers the
/// upstream connections of relays, which the topology manager does not count.
pub(super) const LISTENER_CAPACITY_RESERVE: usize = MAX_STAGE_SPEAKERS;
/// A speaker or co-host that offers to relay does so once the stage has this many
/// listeners, before the host's direct slots run out.
pub(super) const RELAY_LISTENER_THRESHOLD: usize = LISTENER_CAPACITY * 3 / 4;

// ---- Role rules ---------------------------------------------------------

/// A moderation action applied by one participant to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Moderation {
    Promote,
    Demote,
    Mute,
    Kick,
    Ban,
}

/// Roles assigned by the host. On the host this is the authoritative copy; on every
/// other node it is the copy of the last host-signed `RoomState`, plus moderation
/// messages applied since. All pubkeys are master pubkeys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RoomRoles {
    pub(super) host_pubkey: Pubkey,
    pub(super) version: u64,
    pub(super) co_hosts: HashSet<Pubkey>,
    pub(super) speakers: HashSet<Pubkey>,
    pub(super) host_muted: HashSet<Pubkey>,
    pub(super) banned: HashSet<Pubkey>,
}

impl RoomRoles {
    pub(super) fn new(host_pubkey: Pubkey) -> Self {
        Self {
            host_pubkey,
            version: 0,
            co_hosts: HashSet::new(),
            speakers: HashSet::new(),
            host_muted: HashSet::new(),
            banned: HashSet::new(),
        }
    }

    /// Role of `pubkey`. A pubkey the host did not assign a role to is a listener.
    pub(super) fn role_of(&self, pubkey: &Pubkey) -> StageRole {
        if pubkey == self.host_pubkey {
            StageRole::Host
        } else if self.co_hosts.contains(pubkey) {
            StageRole::CoHost
        } else if self.speakers.contains(pubkey) {
            StageRole::Speaker
        } else {
            StageRole::Listener
        }
    }

    pub(super) fn is_banned(&self, pubkey: &Pubkey) -> bool {
        self.banned.contains(pubkey)
    }

    pub(super) fn is_host_muted(&self, pubkey: &Pubkey) -> bool {
        self.host_muted.contains(pubkey)
    }

    /// Number of speakers and co-hosts, not counting the host.
    pub(super) fn speaker_count(&self) -> usize {
        self.co_hosts.len() + self.speakers.len()
    }

    /// True if `actor` may apply `action` to `target`.
    ///
    /// The host may apply every action to every other participant. A co-host may promote,
    /// demote, mute and kick participants that are neither the host nor a co-host.
    /// Nobody else may moderate, and nobody may moderate the host.
    pub(super) fn may_moderate(&self, actor: &Pubkey, target: &Pubkey, action: Moderation) -> bool {
        if target == self.host_pubkey {
            return false;
        }
        match self.role_of(actor) {
            StageRole::Host => true,
            StageRole::CoHost => {
                action != Moderation::Ban && self.role_of(target) != StageRole::CoHost
            }
            StageRole::Speaker | StageRole::Listener => false,
        }
    }

    /// Make `pubkey` a speaker. Returns false if it already has a speaking role, is
    /// banned, or the speaker limit is reached.
    pub(super) fn promote(&mut self, pubkey: &Pubkey) -> bool {
        if self.role_of(pubkey) != StageRole::Listener
            || self.is_banned(pubkey)
            || self.speaker_count() >= MAX_STAGE_SPEAKERS
        {
            return false;
        }
        self.speakers.insert(pubkey.clone())
    }

    /// Make `pubkey` a listener and clear its host mute. Returns false if it had no
    /// speaking role.
    pub(super) fn demote(&mut self, pubkey: &Pubkey) -> bool {
        let was_speaker = self.speakers.remove(pubkey);
        let was_co_host = self.co_hosts.remove(pubkey);
        self.host_muted.remove(pubkey);
        was_speaker || was_co_host
    }

    /// Mark a speaker or co-host as muted by the host. Returns false if `pubkey` has no
    /// speaking role or is already muted.
    pub(super) fn mute(&mut self, pubkey: &Pubkey) -> bool {
        matches!(self.role_of(pubkey), StageRole::Speaker | StageRole::CoHost)
            && self.host_muted.insert(pubkey.clone())
    }

    /// Remove every role of `pubkey`.
    pub(super) fn remove(&mut self, pubkey: &Pubkey) {
        self.demote(pubkey);
    }

    /// Remove every role of `pubkey` and add it to the banned set.
    /// Returns false if the banned set is full or `pubkey` is the host.
    pub(super) fn ban(&mut self, pubkey: &Pubkey) -> bool {
        if pubkey == self.host_pubkey {
            return false;
        }
        if !self.banned.contains(pubkey) && self.banned.len() >= MAX_STAGE_BANNED {
            return false;
        }
        self.remove(pubkey);
        self.banned.insert(pubkey.clone());
        true
    }

    /// Build the snapshot the host signs. Lists are sorted.
    pub(super) fn snapshot(&self) -> RoomState {
        fn sorted(set: &HashSet<Pubkey>) -> Vec<Pubkey> {
            let mut list: Vec<Pubkey> = set.iter().cloned().collect();
            list.sort_unstable();
            list
        }
        RoomState {
            version: self.version,
            co_hosts: sorted(&self.co_hosts),
            speakers: sorted(&self.speakers),
            host_muted: sorted(&self.host_muted),
            banned: sorted(&self.banned),
        }
    }

    /// Replace the role sets with a host-signed snapshot.
    /// Returns `None` if `state.version` is lower than the version already applied,
    /// otherwise whether any set changed. Entries naming the host are ignored.
    pub(super) fn apply_snapshot(&mut self, state: &RoomState) -> Option<bool> {
        if state.version < self.version {
            return None;
        }
        let host = self.host_pubkey.clone();
        let to_set = |list: &[Pubkey]| -> HashSet<Pubkey> {
            list.iter().filter(|pk| **pk != host).cloned().collect()
        };
        let banned = to_set(&state.banned);
        let co_hosts: HashSet<Pubkey> = to_set(&state.co_hosts)
            .into_iter()
            .filter(|pk| !banned.contains(pk))
            .collect();
        let speakers: HashSet<Pubkey> = to_set(&state.speakers)
            .into_iter()
            .filter(|pk| !banned.contains(pk) && !co_hosts.contains(pk))
            .collect();
        let host_muted: HashSet<Pubkey> = to_set(&state.host_muted)
            .into_iter()
            .filter(|pk| co_hosts.contains(pk) || speakers.contains(pk))
            .collect();

        let changed = banned != self.banned
            || co_hosts != self.co_hosts
            || speakers != self.speakers
            || host_muted != self.host_muted;
        self.version = state.version;
        self.banned = banned;
        self.co_hosts = co_hosts;
        self.speakers = speakers;
        self.host_muted = host_muted;
        Some(changed)
    }
}

// ---- Sender table (replay rejection) ------------------------------------

/// Master pubkeys admitted by a verified `Presence` (or by the stage ticket, for the
/// host), with the highest `SignedStageControl.timestamp` accepted from each.
#[derive(Default)]
pub(super) struct SenderTable {
    last_timestamps: HashMap<Pubkey, u64>,
}

impl SenderTable {
    /// Largest number of senders tracked.
    const MAX_ENTRIES: usize = 2 * MAX_STAGE_PARTICIPANTS;

    /// Admit `sender`. Returns false if the table is full.
    pub(super) fn admit(&mut self, sender: &Pubkey) -> bool {
        if self.last_timestamps.contains_key(sender) {
            return true;
        }
        if self.last_timestamps.len() >= Self::MAX_ENTRIES {
            return false;
        }
        self.last_timestamps.insert(sender.clone(), 0);
        true
    }

    /// True if `sender` was admitted.
    pub(super) fn contains(&self, sender: &Pubkey) -> bool {
        self.last_timestamps.contains_key(sender)
    }

    /// Record the timestamp of a message from `sender`. Returns false for a sender that
    /// was not admitted and for a timestamp that is not higher than the last one accepted
    /// from that sender (a replayed or reordered message).
    pub(super) fn accept_timestamp(&mut self, sender: &Pubkey, timestamp: u64) -> bool {
        match self.last_timestamps.get_mut(sender) {
            Some(last) if timestamp > *last => {
                *last = timestamp;
                true
            }
            _ => false,
        }
    }

    /// Remove senders that `keep` rejects and whose last message is older than the
    /// accepted timestamp window. A replay of such a message fails the window check.
    pub(super) fn prune(&mut self, now_ms: u64, keep: impl Fn(&Pubkey) -> bool) {
        let cutoff = now_ms.saturating_sub(2 * MAX_TIMESTAMP_DRIFT_MS);
        self.last_timestamps
            .retain(|sender, last| *last >= cutoff || keep(sender));
    }
}

// ---- Host liveness ------------------------------------------------------

/// Time without a sign of the host after which a node other than the host ends the stage:
/// ten of the host's Presence heartbeats. A host whose device vanished, by a crash, a lost
/// network or a closed app, sends no `End`, and its connections cannot close with
/// `CLOSE_ENDED`; the audio pipelines would dial it forever.
pub(super) const HOST_SILENCE_LIMIT: Duration = Duration::from_secs(150);

/// When a node other than the host last had a sign of the host: an accepted control
/// message whose actor is the host, verified audio of the host's mixed stream, received
/// from the host or a relay, or an open speaker connection to the host. Shared with the
/// audio pipelines, which record the latter two.
#[derive(Clone)]
pub(super) struct HostHeard(Arc<AtomicU64>);

impl HostHeard {
    pub(super) fn new(now_ms: u64) -> Self {
        Self(Arc::new(AtomicU64::new(now_ms)))
    }

    pub(super) fn record(&self, now_ms: u64) {
        self.0.fetch_max(now_ms, Ordering::Relaxed);
    }

    /// True if there was no sign of the host for `HOST_SILENCE_LIMIT` before `now_ms`.
    pub(super) fn is_silent(&self, now_ms: u64) -> bool {
        let limit = u64::try_from(HOST_SILENCE_LIMIT.as_millis()).unwrap_or(u64::MAX);
        now_ms.saturating_sub(self.0.load(Ordering::Relaxed)) >= limit
    }

    /// Called by the presence sweep at `now_ms`, the previous sweep having run at
    /// `previous_sweep_ms`. Returns true, and records a sign of the host at `now_ms`, if
    /// more than `AWAY_LIMIT` passed between the two: the local node was away, frozen in
    /// the background, asleep or set forward by a clock change, and heard nothing because
    /// it ran nothing. Its silence says nothing about the host then, and the sweep that
    /// runs first on resume would otherwise end the stage before gossip or audio could
    /// bring a sign of the host. The host gets a fresh `HOST_SILENCE_LIMIT` instead.
    pub(super) fn resume_if_away(&self, previous_sweep_ms: u64, now_ms: u64) -> bool {
        let limit = u64::try_from(AWAY_LIMIT.as_millis()).unwrap_or(u64::MAX);
        let away = now_ms.saturating_sub(previous_sweep_ms) > limit;
        if away {
            self.record(now_ms);
        }
        away
    }
}

/// Time between two presence sweeps, which run every `PRESENCE_EXPIRY`, beyond which the
/// local node counts as having been away (`HostHeard::resume_if_away`). Twice the interval
/// leaves room for a busy runtime, and stays below `HOST_SILENCE_LIMIT`.
pub(super) const AWAY_LIMIT: Duration = PRESENCE_EXPIRY.saturating_mul(2);

// ---- Participant tracking -----------------------------------------------

/// Live participant entry, created by a verified `Presence` and keyed by master pubkey.
/// The role and host-mute state are read from `RoomRoles`.
pub(super) struct Participant {
    pub(super) pubkey: Pubkey,
    pub(super) hand_raised: bool,
    pub(super) self_muted: bool,
    pub(super) last_seen_ms: u64,
    /// Chat messages shown of the participant (`MAX_CHATS` per `CHAT_WINDOW`).
    pub(super) chats: RateWindow,
    /// Reactions shown of the participant (`MAX_REACTIONS` per `CHAT_WINDOW`).
    pub(super) reactions: RateWindow,
}

/// Chat messages of one participant shown per `CHAT_WINDOW`; more are dropped.
pub(super) const MAX_CHATS: usize = 5;
/// Reactions of one participant shown per `CHAT_WINDOW`; more are dropped.
pub(super) const MAX_REACTIONS: usize = 10;
pub(super) const CHAT_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);

impl Participant {
    pub(super) fn new(pubkey: Pubkey, now_ms: u64) -> Self {
        Self {
            pubkey,
            hand_raised: false,
            self_muted: false,
            last_seen_ms: now_ms,
            chats: RateWindow::new(MAX_CHATS, CHAT_WINDOW),
            reactions: RateWindow::new(MAX_REACTIONS, CHAT_WINDOW),
        }
    }
}

// ---- Audio connections --------------------------------------------------

/// An accepted listener connection.
pub(super) struct ListenerConn {
    pub(super) conn_id: u64,
    pub(super) master_pubkey: Pubkey,
    pub(super) conn: Connection,
    /// Stops the task that writes the mixed stream to this connection.
    pub(super) cancel: CancellationToken,
}

/// Serves the mixed stream to listener connections. Present on the host and on relays.
pub(super) struct MixedStreamServer {
    pub(super) fanout: Arc<Fanout>,
    /// Maximum number of entries in `conns`.
    pub(super) capacity: usize,
    /// Transport NodeId -> connection. One connection per NodeId.
    pub(super) conns: HashMap<Pubkey, ListenerConn>,
    /// Relay only: stops the task that reads the mixed stream from the host.
    pub(super) upstream_cancel: Option<CancellationToken>,
}

impl MixedStreamServer {
    pub(super) fn new(fanout: Arc<Fanout>, capacity: usize) -> Self {
        Self {
            fanout,
            capacity,
            conns: HashMap::new(),
            upstream_cancel: None,
        }
    }

    /// Close every connection with `code` and stop the upstream task.
    pub(super) fn shutdown(&mut self, code: u32, reason: &'static [u8]) {
        if let Some(cancel) = self.upstream_cancel.take() {
            cancel.cancel();
        }
        for (_, entry) in self.conns.drain() {
            entry.cancel.cancel();
            entry.conn.close(code.into(), reason);
        }
    }

    /// Close the connections of `master_pubkey` with the given close code.
    pub(super) fn close_identity(
        &mut self,
        master_pubkey: &Pubkey,
        code: u32,
        reason: &'static [u8],
    ) {
        self.conns.retain(|_, entry| {
            if entry.master_pubkey != master_pubkey {
                return true;
            }
            entry.cancel.cancel();
            entry.conn.close(code.into(), reason);
            false
        });
    }
}

/// An accepted speaker connection (host only).
pub(super) struct SpeakerConn {
    pub(super) conn_id: u64,
    pub(super) master_pubkey: Pubkey,
    pub(super) conn: Connection,
    /// Stops the receive loop and the forwarding streams of this connection.
    pub(super) cancel: CancellationToken,
    /// This speaker's raw Opus frames, forwarded to the other speakers.
    pub(super) fanout: Arc<Fanout>,
    /// While set, the receive loop discards this speaker's frames.
    pub(super) muted: Arc<AtomicBool>,
}

/// State held only by the host.
pub(super) struct HostState {
    pub(super) mixer: MixerHandle,
    /// The host's own voice, forwarded to every speaker connection.
    pub(super) host_sfu_fanout: Arc<Fanout>,
    /// Transport NodeId -> speaker connection. One connection per NodeId and per
    /// master pubkey.
    pub(super) speaker_conns: HashMap<Pubkey, SpeakerConn>,
    pub(super) topology: TopologyManager,
    /// Master pubkey of a relay's owner -> NodeId the relay is registered under.
    pub(super) relay_owners: HashMap<Pubkey, Pubkey>,
    pub(super) ticket: StageTicket,
    /// Set when a `RoomState` must be broadcast at the next tick.
    pub(super) room_state_pending: bool,
    pub(super) last_room_state_ms: u64,
}

/// State held while the local user is a speaker or co-host (not the host).
pub(super) struct SpeakerSession {
    /// Stops the speaker pipeline, the microphone thread and the speaker mixer actor
    /// (which owns the playback stream).
    pub(super) cancel: CancellationToken,
}

// ---- ActiveStage --------------------------------------------------------

/// Handles the stage state uses to start pipelines and report to the frontend.
#[derive(Clone)]
pub(super) struct StageRuntime {
    pub(super) endpoint: Endpoint,
    pub(super) host: Host,
    /// Sender of the `StageActor` command channel, for background tasks.
    pub(super) cmd_tx: ActorSender,
}

/// Time a kicked identity is refused by this node.
pub(super) const KICK_DURATION_MS: u64 = 10 * 60 * 1000;
/// Kicked identities remembered; a new kick replaces the one that expires first.
const MAX_KICKED: usize = 256;

/// Identities kicked from the stage, with the time until which they are refused. Kick
/// removes an identity for `KICK_DURATION_MS`; Ban removes it for the session.
#[derive(Debug, Default)]
pub(super) struct KickList(HashMap<Pubkey, u64>);

impl KickList {
    /// Refuse `pubkey` until `now + KICK_DURATION_MS`.
    pub(super) fn kick(&mut self, pubkey: &Pubkey, now: u64) {
        self.0.retain(|_, until| *until > now);
        if self.0.len() >= MAX_KICKED
            && !self.0.contains_key(pubkey)
            && let Some(first) = self
                .0
                .iter()
                .min_by_key(|(_, until)| **until)
                .map(|(key, _)| key.clone())
        {
            self.0.remove(&first);
        }
        self.0
            .insert(pubkey.clone(), now.saturating_add(KICK_DURATION_MS));
    }

    /// True if `pubkey` was kicked and the kick has not expired at `now`.
    pub(super) fn is_kicked(&self, pubkey: &Pubkey, now: u64) -> bool {
        self.0.get(pubkey).is_some_and(|until| *until > now)
    }
}

/// All live state for an active Stage session.
pub(crate) struct ActiveStage {
    pub(super) rt: StageRuntime,
    pub(super) stage_id: Id,
    pub(super) title: String,
    /// Master pubkey of the local user.
    pub(super) my_pubkey: Pubkey,
    /// Transport NodeId of this device.
    pub(super) my_node_id: Pubkey,
    /// Role this node acts in. Follows the role the host assigned, except that a
    /// promotion takes effect only while `hand_raised` is set.
    pub(super) my_role: StageRole,
    /// Host-assigned roles; `roles.host_pubkey` is the host's master pubkey.
    pub(super) roles: RoomRoles,
    /// The host's master public key. It signs the host's control messages and audio
    /// checkpoints.
    pub(super) host_key: PublicKey,
    /// The host's transport NodeId. Speakers and relays always dial this node.
    pub(super) host_node_id: Pubkey,
    /// Whether this node has muted its own microphone. Shared with the microphone
    /// thread so mute takes effect without a round trip through the actor.
    pub(super) self_muted: Arc<AtomicBool>,
    /// Whether the local user requested a speaker slot.
    pub(super) hand_raised: bool,
    pub(super) started_at: u64,
    /// Live participant list, keyed by master pubkey.
    pub(super) participants: HashMap<Pubkey, Participant>,
    pub(super) senders: SenderTable,
    /// Identities kicked in this session; refused until their kick expires.
    pub(super) kicked: KickList,
    /// Signs this node's control messages.
    pub(super) signer: Arc<ControlSigner>,
    /// Gossip control plane for this room.
    pub(super) control_plane: ControlPlane,
    /// Cancellation token for this stage session's background tasks.
    pub(super) cancel: CancellationToken,
    pub(super) host: Option<HostState>,
    /// Host and relays: the listener connections this node serves.
    pub(super) serving: Option<MixedStreamServer>,
    pub(super) speaker: Option<SpeakerSession>,
    /// The host accepted the current connection of the speaker pipeline. The host
    /// registers a relay only for an identity with a speaker connection.
    pub(super) speaker_accepted: bool,
    /// The local user lets this node relay the mixed stream (`preferences::STAGE_RELAY`).
    pub(super) offer_relay: bool,
    /// Transport NodeId the listener pipeline receives from (host or relay).
    pub(super) listener_upstream_id: Option<Pubkey>,
    /// Cancellation token for the current listener audio pipeline.
    pub(super) listener_pipeline_cancel: Option<CancellationToken>,
    /// Relays that failed; assignments to them are ignored.
    pub(super) failed_upstreams: HashSet<Pubkey>,
    /// Highest checkpoint sequence number verified in this session. A stream whose
    /// checkpoints are not above it is rejected as a replay.
    pub(super) checkpoint_floor: Arc<AtomicU64>,
    /// When this node last had a sign of the host. Not read on the host.
    pub(super) host_heard: HostHeard,
    /// When the presence sweep last ran (`HostHeard::resume_if_away`).
    pub(super) last_sweep_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::test_util::*;

    #[test]
    fn a_participant_is_shown_a_few_chats_and_reactions_per_window() {
        let mut participant = Participant::new(pk("talker"), 0);
        let start = std::time::Instant::now();
        let shown = |rate: &mut RateWindow, at: std::time::Instant| {
            (0..MAX_REACTIONS * 2).filter(|_| rate.admit(at)).count()
        };
        assert_eq!(shown(&mut participant.chats, start), MAX_CHATS);
        assert_eq!(shown(&mut participant.reactions, start), MAX_REACTIONS);
        // The next window shows as many again.
        let later = start + CHAT_WINDOW;
        assert_eq!(shown(&mut participant.chats, later), MAX_CHATS);
    }

    #[test]
    fn the_host_is_silent_only_after_the_limit_without_any_sign() {
        let limit = u64::try_from(HOST_SILENCE_LIMIT.as_millis()).unwrap();
        let heard = HostHeard::new(1_000);
        assert!(!heard.is_silent(1_000 + limit - 1));
        assert!(heard.is_silent(1_000 + limit));
        // A sign recorded by a pipeline, through a clone, counts for the actor.
        heard.clone().record(5_000);
        assert!(!heard.is_silent(1_000 + limit));
        assert!(heard.is_silent(5_000 + limit));
        // An earlier time recorded late does not move it back.
        heard.record(2_000);
        assert!(!heard.is_silent(5_000 + limit - 1));
    }

    #[test]
    fn a_node_that_was_away_gives_the_host_a_fresh_window() {
        let limit = u64::try_from(HOST_SILENCE_LIMIT.as_millis()).unwrap();
        let away = u64::try_from(AWAY_LIMIT.as_millis()).unwrap();
        let sweep = u64::try_from(PRESENCE_EXPIRY.as_millis()).unwrap();
        assert!(away < limit);
        let heard = HostHeard::new(1_000);
        // Sweeps on time leave the silence as it is.
        assert!(!heard.resume_if_away(1_000, 1_000 + sweep));
        assert!(!heard.resume_if_away(1_000 + sweep, 1_000 + 2 * sweep));
        assert!(!heard.is_silent(1_000 + 2 * sweep));
        // Frozen for ten minutes: the silence counts from the resume, not from before.
        let resumed = 1_000 + 2 * sweep + 600_000;
        assert!(heard.is_silent(resumed));
        assert!(heard.resume_if_away(1_000 + 2 * sweep, resumed));
        assert!(!heard.is_silent(resumed));
        assert!(!heard.is_silent(resumed + limit - 1));
        // A host still silent after the fresh window ends the stage at a sweep on time.
        let mut previous = resumed;
        let mut now = resumed;
        while now < resumed + limit {
            now += sweep;
            assert!(!heard.resume_if_away(previous, now));
            previous = now;
        }
        assert!(heard.is_silent(now));
        // A clock set back is no absence.
        assert!(!heard.resume_if_away(now, now - 60_000));
    }

    fn roles() -> RoomRoles {
        let mut roles = RoomRoles::new(pk("host"));
        roles.co_hosts.insert(pk("cohost"));
        roles.co_hosts.insert(pk("cohost2"));
        roles.speakers.insert(pk("speaker"));
        roles
    }

    #[test]
    fn kick_refuses_an_identity_until_it_expires() {
        let mut kicked = KickList::default();
        kicked.kick(&pk("a"), 1_000);
        assert!(kicked.is_kicked(&pk("a"), 1_000));
        assert!(kicked.is_kicked(&pk("a"), 1_000 + KICK_DURATION_MS - 1));
        assert!(!kicked.is_kicked(&pk("a"), 1_000 + KICK_DURATION_MS));
        assert!(!kicked.is_kicked(&pk("b"), 1_000));
        // The list is bounded: the kick that expires first is replaced.
        for i in 0..MAX_KICKED {
            kicked.kick(&pk(&format!("k{i}")), 2_000 + i as u64);
        }
        kicked.kick(&pk("late"), 5_000);
        assert!(kicked.is_kicked(&pk("late"), 5_000));
        assert!(!kicked.is_kicked(&pk("k0"), 5_000));
        assert!(kicked.is_kicked(&pk("k1"), 5_000));
    }

    #[test]
    fn role_is_derived_from_host_assigned_sets() {
        let roles = roles();
        assert_eq!(roles.role_of(&pk("host")), StageRole::Host);
        assert_eq!(roles.role_of(&pk("cohost")), StageRole::CoHost);
        assert_eq!(roles.role_of(&pk("speaker")), StageRole::Speaker);
        assert_eq!(roles.role_of(&pk("listener")), StageRole::Listener);
        assert_eq!(roles.role_of(&pk("unknown")), StageRole::Listener);
    }

    #[test]
    fn host_may_moderate_everyone_but_itself() {
        let roles = roles();
        for action in [
            Moderation::Promote,
            Moderation::Demote,
            Moderation::Mute,
            Moderation::Kick,
            Moderation::Ban,
        ] {
            assert!(roles.may_moderate(&pk("host"), &pk("listener"), action));
            assert!(roles.may_moderate(&pk("host"), &pk("speaker"), action));
            assert!(roles.may_moderate(&pk("host"), &pk("cohost"), action));
            assert!(!roles.may_moderate(&pk("host"), &pk("host"), action));
        }
    }

    #[test]
    fn co_host_may_moderate_only_speakers_and_listeners_and_never_ban() {
        let roles = roles();
        for action in [
            Moderation::Promote,
            Moderation::Demote,
            Moderation::Mute,
            Moderation::Kick,
        ] {
            assert!(roles.may_moderate(&pk("cohost"), &pk("listener"), action));
            assert!(roles.may_moderate(&pk("cohost"), &pk("speaker"), action));
            assert!(!roles.may_moderate(&pk("cohost"), &pk("cohost2"), action));
            assert!(!roles.may_moderate(&pk("cohost"), &pk("host"), action));
        }
        assert!(!roles.may_moderate(&pk("cohost"), &pk("listener"), Moderation::Ban));
    }

    #[test]
    fn speakers_and_listeners_may_not_moderate() {
        let roles = roles();
        for actor in ["speaker", "listener", "unknown"] {
            for action in [
                Moderation::Promote,
                Moderation::Demote,
                Moderation::Mute,
                Moderation::Kick,
                Moderation::Ban,
            ] {
                assert!(!roles.may_moderate(&pk(actor), &pk("listener"), action));
                assert!(!roles.may_moderate(&pk(actor), &pk("host"), action));
            }
        }
    }

    #[test]
    fn promote_respects_limit_and_bans() {
        let mut roles = RoomRoles::new(pk("host"));
        assert!(roles.ban(&pk("banned")));
        assert!(!roles.promote(&pk("banned")));
        assert!(!roles.promote(&pk("host")));
        for i in 0..MAX_STAGE_SPEAKERS {
            assert!(roles.promote(&pk(&format!("s{i}"))));
        }
        assert!(!roles.promote(&pk("one-more")));
        assert!(!roles.promote(&pk("s0")));
        assert!(roles.demote(&pk("s0")));
        assert!(roles.promote(&pk("one-more")));
    }

    #[test]
    fn demote_clears_host_mute_and_ban_clears_roles() {
        let mut roles = roles();
        assert!(roles.mute(&pk("speaker")));
        assert!(!roles.mute(&pk("speaker")));
        assert!(!roles.mute(&pk("listener")));
        assert!(roles.demote(&pk("speaker")));
        assert!(!roles.is_host_muted(&pk("speaker")));
        assert_eq!(roles.role_of(&pk("speaker")), StageRole::Listener);

        assert!(roles.ban(&pk("cohost")));
        assert_eq!(roles.role_of(&pk("cohost")), StageRole::Listener);
        assert!(roles.is_banned(&pk("cohost")));
        assert!(!roles.ban(&pk("host")));
    }

    #[test]
    fn snapshot_round_trip_and_stale_version_rejected() {
        let mut host = roles();
        host.mute(&pk("speaker"));
        host.ban(&pk("troll"));
        host.version = 7;

        let mut joiner = RoomRoles::new(pk("host"));
        assert_eq!(joiner.apply_snapshot(&host.snapshot()), Some(true));
        assert_eq!(joiner, host);
        // The same version again changes nothing.
        assert_eq!(joiner.apply_snapshot(&host.snapshot()), Some(false));

        let mut old = host.snapshot();
        old.version = 6;
        old.speakers.clear();
        assert_eq!(joiner.apply_snapshot(&old), None);
        assert_eq!(joiner.role_of(&pk("speaker")), StageRole::Speaker);
    }

    #[test]
    fn snapshot_cannot_assign_a_role_to_the_host_or_a_banned_pubkey() {
        let mut joiner = RoomRoles::new(pk("host"));
        let state = RoomState {
            version: 1,
            co_hosts: vec![pk("a")],
            speakers: vec![pk("host"), pk("a"), pk("b")],
            host_muted: vec![pk("c"), pk("b")],
            banned: vec![pk("host"), pk("b")],
        };
        assert_eq!(joiner.apply_snapshot(&state), Some(true));
        assert_eq!(joiner.role_of(&pk("host")), StageRole::Host);
        assert!(!joiner.is_banned(&pk("host")));
        assert_eq!(joiner.role_of(&pk("a")), StageRole::CoHost);
        assert_eq!(joiner.role_of(&pk("b")), StageRole::Listener);
        assert!(joiner.host_muted.is_empty());
    }

    #[test]
    fn sender_table_rejects_unadmitted_and_replayed_messages() {
        let mut table = SenderTable::default();
        assert!(!table.accept_timestamp(&pk("master-a"), 100));
        assert!(!table.contains(&pk("master-a")));

        assert!(table.admit(&pk("master-a")));
        assert!(table.contains(&pk("master-a")));
        assert!(table.admit(&pk("master-a")));

        assert!(table.accept_timestamp(&pk("master-a"), 100));
        // Same message again.
        assert!(!table.accept_timestamp(&pk("master-a"), 100));
        // Older message.
        assert!(!table.accept_timestamp(&pk("master-a"), 99));
        assert!(table.accept_timestamp(&pk("master-a"), 101));
        // Admitting again keeps the last timestamp.
        assert!(table.admit(&pk("master-a")));
        assert!(!table.accept_timestamp(&pk("master-a"), 101));
    }

    #[test]
    fn sender_table_is_bounded_and_prunes_departed_senders() {
        let mut table = SenderTable::default();
        for i in 0..SenderTable::MAX_ENTRIES {
            assert!(table.admit(&pk(&format!("master-{i}"))));
        }
        assert!(!table.admit(&pk("master-full")));

        let now = 10 * MAX_TIMESTAMP_DRIFT_MS;
        assert!(table.accept_timestamp(&pk("master-0"), now));
        table.prune(now, |sender| *sender == pk("master-1"));
        assert!(table.contains(&pk("master-0")));
        assert!(table.contains(&pk("master-1")));
        assert!(!table.contains(&pk("master-2")));
        assert!(table.admit(&pk("master-x")));
    }
}
