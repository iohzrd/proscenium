use crate::ids::{Id, Pubkey};
use crate::messages::LinkedDevicesAnnouncement;
use crate::types::MediaAttachment;
use serde::{Deserialize, Serialize};

pub const DM_ALPN: &[u8] = b"proscenium/dm/4";
pub const CALL_ALPN: &[u8] = b"proscenium/call/3";

// -- Wire types (sent over QUIC) --

/// A DM payload sent to one device of the recipient, as one encoded value on a QUIC
/// bi-stream (write_all + finish); the receiver answers with a `DmAck`.
///
/// The QUIC connection encrypts the envelope and authenticates both devices. The sending
/// device is the remote NodeId of the connection; `sender_devices` maps it to the sender.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DmEnvelope {
    /// Master pubkey of the recipient.
    pub recipient: Pubkey,
    /// The sender's signed device list. Its `master_pubkey` is the sender. Must list the
    /// sending device.
    pub sender_devices: LinkedDevicesAnnouncement,
    pub payload: DmPayload,
}

/// Answer of the receiving device to a `DmEnvelope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DmAck {
    /// The payload was applied.
    Ok,
    /// The payload was not applied: the sender is blocked, or the envelope or its payload
    /// is invalid. Sending again gives the same answer.
    Rejected,
}

// -- Payload (inside `DmEnvelope`) --

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DmPayload {
    Message(DirectMessage),
    Typing,
    /// The reader read every message the recipient of this receipt sent in their
    /// conversation up to and including `message_id`, in the recipient's
    /// `(timestamp, id)` order. One receipt covers all messages read at once.
    Read {
        message_id: Id,
    },
    Delivered {
        message_id: Id,
    },
    /// Offer to start a call. Sent by the caller.
    CallOffer {
        call_id: Id,
        /// Whether video is offered (audio is always included).
        video: bool,
    },
    /// Accept an incoming call. Sent by the callee.
    CallAnswer {
        call_id: Id,
    },
    /// Reject or cancel an incoming call.
    CallReject {
        call_id: Id,
    },
    /// End an active call.
    CallHangup {
        call_id: Id,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectMessage {
    pub id: Id,
    pub content: String,
    pub timestamp: u64,
    pub media: Vec<MediaAttachment>,
    pub reply_to: Option<Id>,
}

/// A direct message as the user's devices store it and copy it to each other.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredMessage {
    pub id: Id,
    pub conversation_id: String,
    pub from_pubkey: Pubkey,
    pub to_pubkey: Pubkey,
    pub content: String,
    pub timestamp: u64,
    pub media: Vec<MediaAttachment>,
    pub read: bool,
    pub delivered: bool,
    pub reply_to: Option<Id>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ack_round_trips() {
        for ack in [DmAck::Ok, DmAck::Rejected] {
            let bytes = crate::wire::to_wire(&ack).unwrap();
            assert!(bytes.len() <= 64);
            assert_eq!(crate::wire::from_wire::<DmAck>(&bytes).unwrap(), ack);
        }
    }
}
