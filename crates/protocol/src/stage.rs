use crate::ids::{Id, Pubkey, Signature};
use crate::signing::{canonical_bytes, sign_bytes, verify_signed_by};
use iroh::SecretKey;
use iroh_gossip::TopicId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt;
use std::str::FromStr;

/// QUIC ALPN for the Stage audio transport protocol.
pub const STAGE_ALPN: &[u8] = b"proscenium/stage/3";

/// Maximum stage title length in characters.
pub const MAX_STAGE_TITLE_CHARS: usize = 200;
/// Maximum chat message length in characters.
pub const MAX_STAGE_CHAT_CHARS: usize = 500;
/// Maximum reaction length in characters.
pub const MAX_STAGE_REACTION_CHARS: usize = 16;
/// Maximum number of speakers and co-hosts combined, not counting the host.
pub const MAX_STAGE_SPEAKERS: usize = 16;
/// Maximum number of banned master pubkeys per stage.
pub const MAX_STAGE_BANNED: usize = 256;
/// Maximum number of participant entries a node tracks per stage.
pub const MAX_STAGE_PARTICIPANTS: usize = 1000;
/// Maximum number of listener pubkeys in one `RelayAssignment`.
pub const MAX_RELAY_ASSIGNMENT_LISTENERS: usize = 100;
/// Maximum length of an encoded `StageTicket` string.
pub const MAX_STAGE_TICKET_LEN: usize = 8192;

const STAGE_CONTROL_TAG: &str = "proscenium/stage-control/3";

/// Derive the iroh-gossip TopicId for a Stage room's control plane.
pub fn stage_control_topic(stage_id: &Id) -> TopicId {
    let mut hasher = Sha256::new();
    hasher.update(b"proscenium-stage-v3:");
    hasher.update(stage_id.as_bytes());
    TopicId::from_bytes(hasher.finalize().into())
}

/// A participant's role in a Stage room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StageRole {
    /// Room creator; mixes all speaker audio and distributes host-mixed stream.
    Host,
    /// Speaker who can also promote, demote, mute and kick participants that are
    /// neither the host nor a co-host.
    CoHost,
    /// Active audio sender; has an open QUIC stream to the host.
    Speaker,
    /// Receive-only; gets host-mixed audio via the relay tree.
    Listener,
}

/// Roles assigned by the host. Signed by the host as `StageControl::RoomState`.
/// Every pubkey is a master pubkey. A participant in none of the lists is a listener.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomState {
    /// Incremented by the host on every change. A receiver applies a snapshot only
    /// if `version` is higher than the last one it applied.
    pub version: u64,
    pub co_hosts: Vec<Pubkey>,
    pub speakers: Vec<Pubkey>,
    /// Speakers whose audio the host discards.
    pub host_muted: Vec<Pubkey>,
    pub banned: Vec<Pubkey>,
}

/// Control-plane messages exchanged over the iroh-gossip Stage topic.
/// The acting participant is the master pubkey that signed the enclosing
/// `SignedStageControl`; a `pubkey` field names the target of the action and is a master
/// pubkey.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StageControl {
    /// Host signals the room has ended.
    End,
    /// Participant heartbeat (15 s interval). Also sent as the first frame of every
    /// audio connection.
    Presence {
        /// Transport NodeId of the sending device.
        node_id: Pubkey,
    },
    /// Host publishes the roles it assigned.
    RoomState(RoomState),
    /// A speaker or co-host offers to serve the mixed stream to up to `capacity`
    /// listeners, or with a `capacity` of 0 withdraws its offer.
    RelayVolunteer { capacity: u32 },
    /// Host tells the listed listeners which node serves them the mixed stream.
    RelayAssignment {
        /// Transport NodeId of the relay, or of the host.
        source_node_id: Pubkey,
        listener_pubkeys: Vec<Pubkey>,
    },
    /// Sender requests a speaker slot.
    RaiseHand,
    /// Sender withdraws the request.
    LowerHand,
    /// Host or co-host promotes a listener to speaker.
    PromoteSpeaker { pubkey: Pubkey },
    /// Host or co-host demotes a speaker to listener.
    DemoteSpeaker { pubkey: Pubkey },
    /// Host or co-host makes the host discard a speaker's audio.
    MuteSpeaker { pubkey: Pubkey },
    /// Sender reports its own microphone mute state.
    SelfMuteToggle { muted: bool },
    /// Host or co-host removes a participant from the room.
    Kick { pubkey: Pubkey },
    /// Host removes a participant and rejects it for the rest of the room.
    Ban { pubkey: Pubkey },
    /// Text reaction (at most `MAX_STAGE_REACTION_CHARS` characters).
    Reaction { emoji: String },
    /// In-room text chat message (at most `MAX_STAGE_CHAT_CHARS` characters).
    Chat { text: String },
}

fn validate_pubkey_list(name: &str, list: &[Pubkey], max: usize) -> Result<(), String> {
    if list.len() > max {
        return Err(format!("{name} has {} entries (max {max})", list.len()));
    }
    let mut seen = HashSet::with_capacity(list.len());
    if !list.iter().all(|pubkey| seen.insert(pubkey)) {
        return Err(format!("{name} holds a repeated pubkey"));
    }
    Ok(())
}

/// Check the list sizes of a `RoomState` and that no list repeats a pubkey.
pub fn validate_room_state(state: &RoomState) -> Result<(), String> {
    if state.co_hosts.len() + state.speakers.len() > MAX_STAGE_SPEAKERS {
        return Err(format!(
            "room state lists more than {MAX_STAGE_SPEAKERS} speakers"
        ));
    }
    validate_pubkey_list("co_hosts", &state.co_hosts, MAX_STAGE_SPEAKERS)?;
    validate_pubkey_list("speakers", &state.speakers, MAX_STAGE_SPEAKERS)?;
    validate_pubkey_list("host_muted", &state.host_muted, MAX_STAGE_SPEAKERS)?;
    validate_pubkey_list("banned", &state.banned, MAX_STAGE_BANNED)
}

/// Check the size limits of a control payload.
pub fn validate_stage_control(control: &StageControl) -> Result<(), String> {
    match control {
        StageControl::End
        | StageControl::RaiseHand
        | StageControl::LowerHand
        | StageControl::SelfMuteToggle { .. }
        | StageControl::RelayVolunteer { .. }
        | StageControl::Presence { .. }
        | StageControl::PromoteSpeaker { .. }
        | StageControl::DemoteSpeaker { .. }
        | StageControl::MuteSpeaker { .. }
        | StageControl::Kick { .. }
        | StageControl::Ban { .. } => Ok(()),
        StageControl::RoomState(state) => validate_room_state(state),
        StageControl::RelayAssignment {
            listener_pubkeys, ..
        } => validate_pubkey_list(
            "listener_pubkeys",
            listener_pubkeys,
            MAX_RELAY_ASSIGNMENT_LISTENERS,
        ),
        StageControl::Reaction { emoji } => {
            let chars = emoji.chars().count();
            if chars == 0 || chars > MAX_STAGE_REACTION_CHARS {
                return Err(format!("reaction has {chars} characters"));
            }
            Ok(())
        }
        StageControl::Chat { text } => {
            let chars = text.chars().count();
            if chars == 0 || chars > MAX_STAGE_CHAT_CHARS {
                return Err(format!("chat message has {chars} characters"));
            }
            Ok(())
        }
    }
}

/// A signed StageControl message for authenticated gossip broadcast.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedStageControl {
    /// Stage this message belongs to. Covered by the signature.
    pub stage_id: Id,
    /// Master pubkey of the sender.
    pub sender_pubkey: Pubkey,
    /// Unix timestamp milliseconds when this was signed. Strictly increasing per sender.
    pub timestamp: u64,
    /// The control message payload.
    pub control: StageControl,
    /// Ed25519 signature (hex) by `sender_pubkey` over the canonical bytes.
    pub signature: Signature,
}

/// Canonical bytes for signing a StageControl message.
fn stage_control_signing_bytes(
    stage_id: &Id,
    sender_pubkey: &Pubkey,
    timestamp: u64,
    control: &StageControl,
) -> Vec<u8> {
    canonical_bytes(&(
        STAGE_CONTROL_TAG,
        stage_id,
        sender_pubkey,
        timestamp,
        control,
    ))
}

/// Sign a StageControl message for `stage_id` with the sender's master key.
pub fn sign_stage_control(
    stage_id: &Id,
    control: StageControl,
    master_key: &SecretKey,
    timestamp: u64,
) -> SignedStageControl {
    let sender_pubkey = Pubkey::from(master_key.public());
    let bytes = stage_control_signing_bytes(stage_id, &sender_pubkey, timestamp, &control);
    SignedStageControl {
        stage_id: stage_id.clone(),
        sender_pubkey,
        timestamp,
        control,
        signature: sign_bytes(master_key, &bytes),
    }
}

/// Verify that a StageControl message was signed by the key `signed.sender_pubkey`.
/// The caller checks `stage_id` and `timestamp`.
pub fn verify_stage_control(signed: &SignedStageControl) -> Result<(), String> {
    verify_signed_by(
        &signed.sender_pubkey,
        &stage_control_signing_bytes(
            &signed.stage_id,
            &signed.sender_pubkey,
            signed.timestamp,
            &signed.control,
        ),
        &signed.signature,
        "stage control",
    )
}

/// Identity and device named by a verified `Presence` message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPresence {
    pub master_pubkey: Pubkey,
    pub node_id: Pubkey,
}

/// Verify a signed `Presence`: the message signature.
/// The caller checks `stage_id`, `timestamp` and, on an audio connection, that
/// `node_id` equals the remote NodeId.
pub fn verify_presence(signed: &SignedStageControl) -> Result<VerifiedPresence, String> {
    let StageControl::Presence { node_id } = &signed.control else {
        return Err("not a presence message".to_string());
    };
    verify_stage_control(signed)?;
    Ok(VerifiedPresence {
        master_pubkey: signed.sender_pubkey.clone(),
        node_id: node_id.clone(),
    })
}

/// Shareable invite ticket for joining a Stage room.
/// Written as the hex of its wire encoding by Display and read by FromStr.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageTicket {
    pub stage_id: Id,
    /// Host's master pubkey. Its key signs the host's control messages and the
    /// checkpoints of the mixed audio stream.
    pub host_pubkey: Pubkey,
    /// Transport NodeId of the host (for direct QUIC connection).
    pub host_node_id: Pubkey,
    pub title: String,
}

impl StageTicket {
    /// Check the title length.
    pub fn verify(&self) -> Result<(), String> {
        if self.title.chars().count() > MAX_STAGE_TITLE_CHARS {
            return Err("stage title too long".to_string());
        }
        Ok(())
    }
}

impl fmt::Display for StageTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bytes = crate::wire::to_wire(self).map_err(|_| fmt::Error)?;
        write!(f, "{}", hex::encode(bytes))
    }
}

impl FromStr for StageTicket {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.len() > MAX_STAGE_TICKET_LEN {
            return Err(format!("ticket too long: {} bytes", s.len()));
        }
        let bytes = hex::decode(s).map_err(|e| format!("invalid ticket hex: {e}"))?;
        crate::wire::from_wire(&bytes).map_err(|e| format!("invalid ticket: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validation::now_millis;

    const STAGE_ID: Id = Id::from_bytes([1; 16]);

    struct TestIdentity {
        master_pubkey: Pubkey,
        key: SecretKey,
    }

    fn identity(seed: u8) -> TestIdentity {
        let key = SecretKey::from_bytes(&[seed; 32]);
        TestIdentity {
            master_pubkey: key.public().into(),
            key,
        }
    }

    fn node_id(seed: u8) -> Pubkey {
        SecretKey::from_bytes(&[seed; 32]).public().into()
    }

    fn presence(id: &TestIdentity, node: &Pubkey) -> SignedStageControl {
        sign_stage_control(
            &STAGE_ID,
            StageControl::Presence {
                node_id: node.clone(),
            },
            &id.key,
            now_millis(),
        )
    }

    #[test]
    fn control_signature_covers_stage_id_timestamp_and_payload() {
        let id = identity(1);
        let signed = sign_stage_control(
            &STAGE_ID,
            StageControl::Chat {
                text: "hello".to_string(),
            },
            &id.key,
            1000,
        );
        assert!(verify_stage_control(&signed).is_ok());

        let mut other_stage = signed.clone();
        other_stage.stage_id = Id::from_bytes([2; 16]);
        assert!(verify_stage_control(&other_stage).is_err());

        let mut other_time = signed.clone();
        other_time.timestamp = 1001;
        assert!(verify_stage_control(&other_time).is_err());

        let mut other_payload = signed.clone();
        other_payload.control = StageControl::Chat {
            text: "bye".to_string(),
        };
        assert!(verify_stage_control(&other_payload).is_err());

        let mut other_sender = signed;
        other_sender.sender_pubkey = identity(2).master_pubkey;
        assert!(verify_stage_control(&other_sender).is_err());
    }

    #[test]
    fn presence_names_master_pubkey_of_signer() {
        let a = identity(1);
        let node = node_id(40);
        let verified = verify_presence(&presence(&a, &node)).unwrap();
        assert_eq!(verified.master_pubkey, a.master_pubkey);
        assert_eq!(verified.node_id, node);
    }

    #[test]
    fn presence_signed_by_another_identity_is_rejected() {
        let a = identity(1);
        let b = identity(2);
        // Signed by b's key, naming a as the sender.
        let mut forged = presence(&b, &node_id(40));
        forged.sender_pubkey = a.master_pubkey.clone();
        assert!(verify_presence(&forged).is_err());

        // Not a presence message.
        let chat = sign_stage_control(
            &STAGE_ID,
            StageControl::Chat {
                text: "hi".to_string(),
            },
            &a.key,
            now_millis(),
        );
        assert!(verify_presence(&chat).is_err());
    }

    #[test]
    fn ticket_round_trip_and_verification() {
        let host = identity(3);
        let ticket = StageTicket {
            stage_id: STAGE_ID,
            host_pubkey: host.master_pubkey.clone(),
            host_node_id: node_id(41),
            title: "title".to_string(),
        };
        let parsed: StageTicket = ticket.to_string().parse().unwrap();
        assert!(parsed.verify().is_ok());
        assert_eq!(parsed.stage_id, ticket.stage_id);
        assert_eq!(parsed.host_pubkey, host.master_pubkey);

        let mut long_title = parsed;
        long_title.title = "t".repeat(MAX_STAGE_TITLE_CHARS + 1);
        assert!(long_title.verify().is_err());

        assert!("zz".parse::<StageTicket>().is_err());
        assert!(
            "ab".repeat(MAX_STAGE_TICKET_LEN)
                .parse::<StageTicket>()
                .is_err()
        );
    }

    #[test]
    fn control_payload_bounds() {
        let ok_key = identity(5).master_pubkey;
        assert!(
            validate_stage_control(&StageControl::Chat {
                text: "a".repeat(MAX_STAGE_CHAT_CHARS)
            })
            .is_ok()
        );
        assert!(
            validate_stage_control(&StageControl::Chat {
                text: "a".repeat(MAX_STAGE_CHAT_CHARS + 1)
            })
            .is_err()
        );
        assert!(
            validate_stage_control(&StageControl::Chat {
                text: String::new()
            })
            .is_err()
        );
        assert!(
            validate_stage_control(&StageControl::Reaction {
                emoji: "a".repeat(MAX_STAGE_REACTION_CHARS + 1)
            })
            .is_err()
        );
        assert!(
            validate_stage_control(&StageControl::RelayAssignment {
                source_node_id: ok_key.clone(),
                listener_pubkeys: vec![ok_key.clone(); 2],
            })
            .is_err()
        );
        let too_many: Vec<Pubkey> = (0..=MAX_STAGE_SPEAKERS as u8)
            .map(|i| identity(i + 10).master_pubkey)
            .collect();
        assert!(
            validate_room_state(&RoomState {
                version: 1,
                speakers: too_many,
                ..RoomState::default()
            })
            .is_err()
        );
        assert!(
            validate_room_state(&RoomState {
                version: 1,
                speakers: vec![ok_key],
                ..RoomState::default()
            })
            .is_ok()
        );
    }
}
