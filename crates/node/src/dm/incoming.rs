use crate::error::AppError;
use crate::host::AppEvent;
use crate::storage::{ReceivedDm, Storage};
use iroh::EndpointId;
use protocol::{
    DmAck, DmEnvelope, DmPayload, MAX_TIMESTAMP_DRIFT_MS, Pubkey, StoredMessage, now_millis,
    short_id, verify_linked_devices_announcement,
};

use super::{CallSignal, DmHandler, validate_direct_message};

/// Check a payload: the message limits of `validate_direct_message`, and the id format of
/// every message id and call id.
fn validate_payload(payload: &DmPayload) -> Result<(), String> {
    match payload {
        DmPayload::Message(message) => validate_direct_message(message),
        DmPayload::Typing
        | DmPayload::Read { .. }
        | DmPayload::Delivered { .. }
        | DmPayload::CallOffer { .. }
        | DmPayload::CallAnswer { .. }
        | DmPayload::CallReject { .. }
        | DmPayload::CallHangup { .. } => Ok(()),
    }
}

/// The timestamp a received message is stored with: the sender's `sent`, or `None` if it
/// is more than `MAX_TIMESTAMP_DRIFT_MS` after the local clock `now`.
///
/// Every device of the user stores a message with the same timestamp, whether it received
/// it from the sender or from another device in a device sync: a deleted conversation is
/// recorded up to the newest timestamp of its messages (`Storage::delete_conversation`),
/// and another device deletes its copies up to that time, so a copy stored with a later
/// time on one device would survive the deletion there. Clamping to the local clock would
/// give each device a different time. A message too far ahead is therefore not stored
/// with a changed time but not accepted yet: the sender keeps it queued and sends it
/// again, and once the local clock has caught up, it is stored with its own timestamp.
fn received_timestamp(sent: u64, now: u64) -> Option<u64> {
    (sent <= now.saturating_add(MAX_TIMESTAMP_DRIFT_MS)).then_some(sent)
}

/// Reason to refuse `envelope` received from the device `remote` by `me`, or `None` if
/// it passes: the recipient is `me`, the sender is another user, and `sender_devices`
/// verifies and lists `remote`.
fn envelope_refusal(envelope: &DmEnvelope, remote: &Pubkey, me: &Pubkey) -> Option<&'static str> {
    if envelope.recipient != me {
        Some("the envelope is for another user")
    } else if envelope.sender_devices.master_pubkey == me {
        Some("the envelope is from the local identity")
    } else if verify_linked_devices_announcement(&envelope.sender_devices).is_err()
        || !envelope
            .sender_devices
            .devices
            .iter()
            .any(|device| device.node_id == remote)
    {
        Some("the device list does not list the sending device")
    } else {
        None
    }
}

impl DmHandler {
    /// Handle an envelope received from the device `remote` and return the answer.
    ///
    /// The envelope is applied only if `envelope_refusal` finds nothing, the sender is
    /// not blocked and the payload is valid. A message from a stranger beyond the limits
    /// of `Storage::receive_dm_message` is refused. The device list, delivered by `remote`,
    /// is cached under the rule of `Storage::cache_peer_announcement` after a message was
    /// stored, or for another payload if a conversation with the sender exists or the
    /// sender is followed, so signals from unknown identities add no rows.
    ///
    /// A stored message is reported with `AppEvent::DmReceived`. Its `notify` is set for
    /// a message of a contact, and for the first message of a new stranger conversation
    /// within `MAX_STRANGER_NOTIFICATIONS` per `STRANGER_WINDOW`.
    ///
    /// `Ok(DmAck::Rejected)` means the envelope was refused. `Err` means a local failure
    /// (storage), or a message dated after the local clock (`received_timestamp`); no
    /// answer is sent, so the sender keeps the message queued.
    pub(super) async fn handle_envelope(
        &self,
        remote: EndpointId,
        envelope: DmEnvelope,
    ) -> Result<DmAck, AppError> {
        let me = self.identity.read().await.master_pubkey.clone();
        let sender = envelope.sender_devices.master_pubkey.clone();
        if let Some(reason) = envelope_refusal(&envelope, &Pubkey::from(remote), &me) {
            log::warn!(
                "[dm] rejecting envelope from node {}: {reason}",
                short_id(&Pubkey::from(remote))
            );
            return Ok(DmAck::Rejected);
        }
        if self.storage.is_blocked(&sender).await? {
            log::debug!(
                "[dm] rejecting envelope from blocked user {}",
                short_id(&sender)
            );
            return Ok(DmAck::Rejected);
        }
        if let Err(reason) = validate_payload(&envelope.payload) {
            log::warn!(
                "[dm] rejecting envelope from {}: {reason}",
                short_id(&sender)
            );
            return Ok(DmAck::Rejected);
        }

        let known_sender = self.storage.has_conversation(&sender).await?
            || self.storage.is_following(&me, &sender).await?;
        let conv_id = Storage::conversation_id(&me, &sender);
        let mut cache_list = known_sender;
        match envelope.payload {
            DmPayload::Message(msg) => {
                let stranger = self.storage.is_stranger(&me, &sender).await?;
                // A stranger is not followed, so `known_sender` is false only if no
                // conversation with it exists.
                let new_stranger_conversation = stranger && !known_sender;
                let Some(timestamp) = received_timestamp(msg.timestamp, now_millis()) else {
                    log::info!(
                        "[dm] not accepting message {} from {} yet: dated after the local clock",
                        short_id(&msg.id),
                        short_id(&sender)
                    );
                    return Err(AppError::Other(
                        "message timestamp is ahead of the local clock".into(),
                    ));
                };
                let stored_msg = StoredMessage {
                    id: msg.id.clone(),
                    conversation_id: conv_id.clone(),
                    from_pubkey: sender.clone(),
                    to_pubkey: me.clone(),
                    content: msg.content.clone(),
                    timestamp,
                    media: msg.media.clone(),
                    read: false,
                    delivered: true,
                    reply_to: msg.reply_to.clone(),
                };
                let preview = crate::util::message_preview(&stored_msg.content);
                match self
                    .storage
                    .receive_dm_message(&sender, &stored_msg, &preview)
                    .await?
                {
                    ReceivedDm::Stored => {
                        cache_list = true;
                        log::info!("[dm] received message from {}", short_id(&sender));
                        let notify = !stranger
                            || (new_stranger_conversation && self.admit_stranger_notification());
                        self.host.emit(AppEvent::DmReceived {
                            from: sender.clone(),
                            message: stored_msg.clone(),
                            stranger,
                            notify,
                        });
                    }
                    ReceivedDm::Duplicate => log::debug!(
                        "[dm] message {} from {} is already stored",
                        short_id(&msg.id),
                        short_id(&sender)
                    ),
                    ReceivedDm::Refused => {
                        log::warn!(
                            "[dm] refusing message from {}: message limit of an unanswered sender",
                            short_id(&sender)
                        );
                        return Ok(DmAck::Rejected);
                    }
                }
            }
            DmPayload::Delivered { message_id } => {
                // Only a message the local user sent in this conversation is updated.
                if self
                    .storage
                    .mark_dm_delivered(&conv_id, &me, &message_id)
                    .await?
                {
                    self.host.emit(AppEvent::DmDelivered { message_id });
                }
            }
            DmPayload::Read { message_id } => {
                if self
                    .storage
                    .mark_dm_read_up_to(&conv_id, &me, &message_id)
                    .await?
                {
                    self.host.emit(AppEvent::DmRead { message_id });
                }
            }
            DmPayload::Typing => {
                self.host.emit(AppEvent::TypingIndicator {
                    peer: sender.clone(),
                });
            }
            payload @ (DmPayload::CallOffer { .. }
            | DmPayload::CallAnswer { .. }
            | DmPayload::CallReject { .. }
            | DmPayload::CallHangup { .. }) => {
                let _ = self.call_signal_tx.send(CallSignal {
                    peer_pubkey: sender.clone(),
                    peer_device: remote,
                    payload,
                });
            }
        }

        if cache_list
            && let Err(e) = self
                .storage
                .cache_peer_announcement(&envelope.sender_devices, Some(&Pubkey::from(remote)))
                .await
        {
            log::warn!(
                "[dm] failed to store the device list of {}: {e}",
                short_id(&sender)
            );
        }

        // The peer is reachable: attempt its queued messages without waiting for their
        // retry delay.
        self.retry_peer_outbox_now(&sender).await;

        Ok(DmAck::Ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;
    use protocol::test_util::*;
    use protocol::{DeviceEntry, LinkedDevicesAnnouncement, sign_linked_devices_announcement};

    struct Party {
        master: SecretKey,
        device: SecretKey,
    }

    impl Party {
        fn new(seed: u8) -> Self {
            Self {
                master: SecretKey::from_bytes(&[seed; 32]),
                device: SecretKey::from_bytes(&[seed.wrapping_add(100); 32]),
            }
        }

        fn pubkey(&self) -> Pubkey {
            Pubkey::from(self.master.public())
        }

        fn node_id(&self) -> Pubkey {
            Pubkey::from(self.device.public())
        }

        fn devices(&self) -> LinkedDevicesAnnouncement {
            let mut announcement = LinkedDevicesAnnouncement {
                master_pubkey: self.pubkey(),
                devices: vec![DeviceEntry {
                    node_id: self.node_id(),
                    device_name: "d".to_string(),
                    added_at: 1,
                }],
                removed: vec![],
                version: 1,
                signature: Signature::default(),
            };
            sign_linked_devices_announcement(&mut announcement, &self.master);
            announcement
        }

        fn envelope_to(&self, to: &Party) -> DmEnvelope {
            DmEnvelope {
                recipient: to.pubkey(),
                sender_devices: self.devices(),
                payload: DmPayload::Typing,
            }
        }
    }

    #[test]
    fn a_message_ahead_of_the_clock_is_not_accepted_yet() {
        let now = 10 * MAX_TIMESTAMP_DRIFT_MS;
        assert_eq!(received_timestamp(now - 5, now), Some(now - 5));
        let ahead = now + MAX_TIMESTAMP_DRIFT_MS;
        assert_eq!(received_timestamp(ahead, now), Some(ahead));
        assert_eq!(received_timestamp(ahead + 1, now), None);
        assert_eq!(received_timestamp(u64::MAX, u64::MAX), Some(u64::MAX));
    }

    /// Two devices of the user receive the same message, dated after both clocks, at
    /// different times. Deleting the conversation on one and applying the deletion on
    /// the other leaves nothing that device sync could bring back.
    #[tokio::test]
    async fn a_deletion_removes_the_copies_received_at_other_times() {
        let (me, peer) = (pk("me"), pk("peer"));
        let conv = Storage::conversation_id(&me, &peer);
        let sent = 1_000_000;
        let (phone, laptop) = (
            Storage::open_in_memory().await.unwrap(),
            Storage::open_in_memory().await.unwrap(),
        );
        let mut copies = Vec::new();
        for (device, now) in [(&phone, sent - 60_000), (&laptop, sent - 1_000)] {
            let message = StoredMessage {
                id: id("m1"),
                conversation_id: conv.clone(),
                from_pubkey: peer.clone(),
                to_pubkey: me.clone(),
                content: "hi".into(),
                timestamp: received_timestamp(sent, now).unwrap(),
                media: vec![],
                read: false,
                delivered: true,
                reply_to: None,
            };
            assert_eq!(
                device
                    .receive_dm_message(&peer, &message, "hi")
                    .await
                    .unwrap(),
                ReceivedDm::Stored
            );
            copies.push(message);
        }

        assert_eq!(phone.delete_conversation(&me, &peer).await.unwrap(), 1);
        for deletion in phone.get_dm_deletions(10).await.unwrap() {
            laptop.apply_dm_deletion(&me, &deletion).await.unwrap();
        }
        assert!(laptop.get_conversations().await.unwrap().is_empty());
        assert!(
            laptop
                .get_dm_messages(&conv, 10, None, None)
                .await
                .unwrap()
                .is_empty()
        );
        // Neither device takes a copy back from the other.
        for (device, copy) in [(&phone, &copies[1]), (&laptop, &copies[0])] {
            assert!(!device.import_synced_dm(&peer, copy, true).await.unwrap());
        }
    }

    #[test]
    fn envelope_fields_are_checked() {
        let (alice, bob) = (Party::new(1), Party::new(2));
        let valid = alice.envelope_to(&bob);
        let check = |envelope: &DmEnvelope, remote: &Pubkey| {
            envelope_refusal(envelope, remote, &bob.pubkey())
        };
        assert_eq!(check(&valid, &alice.node_id()), None);

        // Sent by a device the sender's list does not list.
        assert!(check(&valid, &bob.node_id()).is_some());

        // Addressed to another user.
        let carol = Party::new(4);
        assert!(envelope_refusal(&valid, &alice.node_id(), &carol.pubkey()).is_some());

        // A list of another identity that does not list the sending device, and a changed
        // list.
        let mut foreign_list = valid.clone();
        foreign_list.sender_devices = carol.devices();
        assert!(check(&foreign_list, &alice.node_id()).is_some());
        let mut tampered_list = valid.clone();
        tampered_list.sender_devices.devices[0].node_id = carol.node_id();
        assert!(check(&tampered_list, &carol.node_id()).is_some());

        // From the local identity.
        let own = bob.envelope_to(&bob);
        assert!(envelope_refusal(&own, &bob.node_id(), &bob.pubkey()).is_some());
    }
}
