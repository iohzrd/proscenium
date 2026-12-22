use crate::error::AppError;
use crate::host::{AppEvent, Host};
use crate::storage::{Storage, TombstoneOutcome};
use protocol::{
    Id, Interaction, Post, PostTombstone, Profile, Pubkey, StageAnnouncement, StageEnd, now_millis,
    parse_mentions, short_id, validate_interaction, validate_post, validate_profile,
    verify_delete_post_signature, verify_interaction_signature, verify_post_signature,
    verify_profile_signature, verify_stage_announcement, verify_stage_ended,
};

/// Result of offering one interaction to `verify_and_store_interaction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionOutcome {
    /// Wrong author, failed validation, bad signature, tombstoned, or a storage error.
    Rejected,
    /// Valid, and a row for it already existed.
    AlreadyStored,
    /// Valid, and a new row was inserted.
    Stored,
}

/// Store a notification (`Storage::insert_notification`) and emit
/// `AppEvent::NotificationReceived` if a row was inserted. A storage error is logged.
/// Returns whether a row was inserted.
pub(crate) async fn notify(
    storage: &Storage,
    host: &Host,
    kind: &str,
    actor: &Pubkey,
    target_post_id: Option<&Id>,
    post_id: Option<&Id>,
    timestamp: u64,
) -> bool {
    match storage
        .insert_notification(kind, actor, target_post_id, post_id, timestamp)
        .await
    {
        Ok(true) => {
            host.emit(AppEvent::NotificationReceived);
            true
        }
        Ok(false) => false,
        Err(e) => {
            log::error!(
                "[notifications] failed to store a {kind} notification of {}: {e}",
                short_id(actor)
            );
            false
        }
    }
}

/// Validate a post, verify that its author signed it, and insert it unless a tombstone
/// exists for its `(author, id)`.
///
/// Returns `true` only if a new row was inserted. Mention, reply and quote notifications
/// and their events are produced only in that case.
pub async fn verify_and_store_post(
    storage: &Storage,
    post: &Post,
    label: &str,
    my_id: &Pubkey,
    host: &Host,
) -> bool {
    if let Err(reason) = validate_post(post) {
        log::error!("[{label}] rejected post {}: {reason}", short_id(&post.id));
        return false;
    }
    if let Err(reason) = verify_post_signature(post) {
        log::error!(
            "[{label}] rejected post {} (bad sig): {reason}",
            short_id(&post.id)
        );
        return false;
    }
    match storage.is_post_tombstoned(&post.author, &post.id).await {
        Ok(false) => {}
        Ok(true) => {
            log::debug!("[{label}] ignored deleted post {}", short_id(&post.id));
            return false;
        }
        Err(e) => {
            log::error!("[{label}] tombstone lookup failed: {e}");
            return false;
        }
    }
    match storage.insert_post(post).await {
        Ok(true) => {}
        Ok(false) => return false,
        Err(e) => {
            log::error!("[{label}] failed to store post: {e}");
            return false;
        }
    }
    // A tombstone stored between the lookup above and the insert removes the new row.
    match storage.is_post_tombstoned(&post.author, &post.id).await {
        Ok(false) => {}
        Ok(true) => {
            if let Err(e) = storage
                .remove_post_if_tombstoned(&post.author, &post.id)
                .await
            {
                log::error!("[{label}] failed to remove deleted post: {e}");
            }
            return false;
        }
        Err(e) => log::error!("[{label}] tombstone lookup failed: {e}"),
    }

    if post.author != my_id {
        let notification = |kind, target| {
            notify(
                storage,
                host,
                kind,
                &post.author,
                target,
                Some(&post.id),
                post.timestamp,
            )
        };
        if parse_mentions(&post.content).iter().any(|m| m == my_id)
            && notification("mention", None).await
        {
            host.emit(AppEvent::MentionedInPost(post.clone()));
        }
        if post.reply_to_author.as_ref() == Some(my_id) {
            notification("reply", post.reply_to.as_ref()).await;
        }
        if post.quote_of_author.as_ref() == Some(my_id) {
            notification("quote", post.quote_of.as_ref()).await;
        }
    }
    true
}

/// Validate an interaction of `expected_author`, verify that its author signed it, and
/// insert it unless a tombstone exists for its `(author, id)`.
///
/// A "like" notification is produced only for `InteractionOutcome::Stored` and only if
/// the liked post is stored locally and authored by `my_id`.
pub async fn verify_and_store_interaction(
    storage: &Storage,
    interaction: &Interaction,
    expected_author: &Pubkey,
    label: &str,
    my_id: &Pubkey,
    host: &Host,
) -> InteractionOutcome {
    if interaction.author != expected_author {
        return InteractionOutcome::Rejected;
    }
    if let Err(reason) = validate_interaction(interaction) {
        log::error!(
            "[{label}] rejected interaction {}: {reason}",
            short_id(&interaction.id)
        );
        return InteractionOutcome::Rejected;
    }
    if let Err(reason) = verify_interaction_signature(interaction) {
        log::error!(
            "[{label}] rejected interaction {} (bad sig): {reason}",
            short_id(&interaction.id)
        );
        return InteractionOutcome::Rejected;
    }
    match storage
        .is_interaction_tombstoned(&interaction.author, &interaction.id)
        .await
    {
        Ok(false) => {}
        Ok(true) => return InteractionOutcome::Rejected,
        Err(e) => {
            log::error!("[{label}] tombstone lookup failed: {e}");
            return InteractionOutcome::Rejected;
        }
    }
    match storage.save_interaction(interaction).await {
        Ok(true) => {}
        Ok(false) => return InteractionOutcome::AlreadyStored,
        Err(e) => {
            log::error!("[{label}] failed to store interaction: {e}");
            return InteractionOutcome::Rejected;
        }
    }
    // A tombstone stored between the lookup above and the insert removes the new row.
    if let Ok(true) = storage
        .remove_interaction_if_tombstoned(&interaction.author, &interaction.id)
        .await
    {
        return InteractionOutcome::Rejected;
    }

    if interaction.target_author == my_id
        && interaction.author != my_id
        && storage
            .has_post(my_id, &interaction.target_post_id)
            .await
            .unwrap_or(false)
    {
        notify(
            storage,
            host,
            "like",
            &interaction.author,
            Some(&interaction.target_post_id),
            None,
            interaction.timestamp,
        )
        .await;
    }
    InteractionOutcome::Stored
}

/// Validate a profile of `author`, verify that `author` signed it, and store it under the
/// rule of `Storage::save_profile`.
///
/// Returns `Ok(true)` if the profile row changed.
pub async fn verify_and_store_profile(
    storage: &Storage,
    author: &Pubkey,
    profile: &Profile,
) -> Result<bool, AppError> {
    validate_profile(profile)?;
    verify_profile_signature(profile, author)?;
    storage.save_profile(author, profile).await
}

/// Verify signed post deletions by `author`, store them as tombstones and delete the
/// posts they identify. If the user chose to keep deleted posts
/// (`preferences::KEEP_DELETED_POSTS`) and `author` is not the local user `my_id`, the
/// posts stay stored under their tombstones instead.
///
/// Entries with another author, an invalid id or an invalid signature are skipped, and
/// so are those already stored, before their signatures are checked: a sync sends the
/// newest `MAX_SYNC_TOMBSTONES` whenever the counts differ.
/// Returns the number of post rows deleted or kept and of tombstone rows inserted; all
/// are 0 if storing failed.
pub async fn verify_and_apply_post_tombstones(
    storage: &Storage,
    author: &Pubkey,
    tombstones: &[PostTombstone],
    label: &str,
    my_id: &Pubkey,
) -> TombstoneOutcome {
    let ids: Vec<Id> = tombstones
        .iter()
        .filter(|t| t.author == *author)
        .map(|t| t.id.clone())
        .collect();
    let stored = match storage.stored_post_tombstones(author, &ids).await {
        Ok(stored) => stored,
        Err(e) => {
            log::error!("[{label}] failed to read the stored post deletions: {e}");
            return TombstoneOutcome::default();
        }
    };
    let valid: Vec<PostTombstone> = tombstones
        .iter()
        .filter(|t| {
            if t.author != *author || stored.contains(&t.id) {
                return false;
            }
            match verify_delete_post_signature(&t.id, &t.author, &t.signature) {
                Ok(()) => true,
                Err(reason) => {
                    log::warn!(
                        "[{label}] bad delete-post signature from {}: {reason}",
                        short_id(author)
                    );
                    false
                }
            }
        })
        .cloned()
        .collect();
    if valid.is_empty() {
        return TombstoneOutcome::default();
    }
    let keep = author != my_id && crate::preferences::get_keep_deleted_posts(storage).await;
    match storage
        .apply_post_tombstones(author, &valid, now_millis(), keep)
        .await
    {
        Ok(outcome) => outcome,
        Err(e) => {
            log::error!("[{label}] failed to apply post deletions: {e}");
            TombstoneOutcome::default()
        }
    }
}

/// Emit `AppEvent::StageAnnounced` for a stage announcement received from `author` in a
/// sync summary or a push, only if `author` is its host and signed it.
pub fn emit_verified_stage(stage: &StageAnnouncement, author: &Pubkey, host: &Host, label: &str) {
    if stage.host_pubkey != author {
        log::warn!("[{label}] ignored stage announcement with another host");
        return;
    }
    if let Err(reason) = verify_stage_announcement(
        &stage.stage_id,
        &stage.title,
        &stage.ticket,
        &stage.host_pubkey,
        stage.started_at,
        &stage.signature,
    ) {
        log::warn!(
            "[{label}] bad stage announcement from {}: {reason}",
            short_id(author)
        );
        return;
    }
    log::info!(
        "[{label}] live stage {} hosted by {}",
        short_id(&stage.stage_id),
        short_id(author),
    );
    host.emit(AppEvent::StageAnnounced {
        stage_id: stage.stage_id.clone(),
        title: stage.title.clone(),
        ticket: stage.ticket.to_string(),
        host_pubkey: stage.host_pubkey.clone(),
        started_at: stage.started_at,
    });
}

/// Emit `AppEvent::StageEndedRemote` for the end of a stage received from `author` in a
/// push, only if `author` is its host and signed it.
pub fn emit_verified_stage_end(end: &StageEnd, author: &Pubkey, host: &Host, label: &str) {
    if end.host_pubkey != author {
        log::warn!("[{label}] ignored stage end with another host");
        return;
    }
    if let Err(reason) = verify_stage_ended(&end.stage_id, &end.host_pubkey, &end.signature) {
        log::warn!(
            "[{label}] bad stage end from {}: {reason}",
            short_id(author)
        );
        return;
    }
    log::info!("[{label}] stage {} ended", short_id(&end.stage_id));
    host.emit(AppEvent::StageEndedRemote(end.stage_id.clone()));
}

#[cfg(test)]
mod tests {
    //! The stored state after a set of signed records must not depend on the order in
    //! which the records arrive or on how often each arrives.

    use super::*;
    use iroh::SecretKey;
    use protocol::test_util::*;
    use protocol::{
        InteractionKind, LinkedDevicesAnnouncement, sign_delete_post, sign_interaction,
        sign_linked_devices_announcement, sign_post, sign_profile,
    };
    use std::collections::HashSet;
    use std::fmt::Debug;
    use std::hash::Hash;

    const LABEL: &str = "test";

    /// Every ordering of `items`.
    fn orderings<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
        if items.len() <= 1 {
            return vec![items.to_vec()];
        }
        let mut result = Vec::new();
        for i in 0..items.len() {
            let mut rest = items.to_vec();
            let first = rest.remove(i);
            for mut tail in orderings(&rest) {
                tail.insert(0, first.clone());
                result.push(tail);
            }
        }
        result
    }

    /// Apply every ordering of `items` to a new storage with `apply`, read the result
    /// with `read`, and require one result for all orderings.
    async fn assert_order_independent<T, S, A, F>(items: &[T], apply: A, read: F)
    where
        T: Clone,
        S: Eq + Hash + Debug,
        A: AsyncFn(&Storage, &T),
        F: AsyncFn(&Storage) -> S,
    {
        let mut results = HashSet::new();
        for order in orderings(items) {
            let storage = Storage::open_in_memory().await.unwrap();
            for item in &order {
                apply(&storage, item).await;
            }
            results.insert(read(&storage).await);
        }
        assert_eq!(results.len(), 1, "{results:?}");
    }

    fn identity(seed: u8) -> (SecretKey, Pubkey) {
        let key = SecretKey::from_bytes(&[seed; 32]);
        let pubkey = Pubkey::from(key.public());
        (key, pubkey)
    }

    fn post(key: &SecretKey, content: &str, timestamp: u64) -> Post {
        let mut post = Post {
            id: Id::default(),
            author: Pubkey::from(key.public()),
            content: content.to_string(),
            timestamp,
            media: vec![],
            reply_to: None,
            reply_to_author: None,
            quote_of: None,
            quote_of_author: None,
            signature: Signature::default(),
        };
        sign_post(&mut post, key);
        post
    }

    #[derive(Clone)]
    enum Item {
        Post(Post),
        PostDeletion(PostTombstone),
        Like(Interaction),
        LikeDeletion(Id),
    }

    #[tokio::test]
    async fn a_deleted_post_is_kept_only_by_choice_and_only_if_anothers() {
        let host = crate::host::test_support::test_host();
        let storage = Storage::open_in_memory().await.unwrap();
        let (key, author) = identity(1);
        let (my_key, me) = identity(2);
        let deletion = |post: &Post, key: &SecretKey| PostTombstone {
            id: post.id.clone(),
            author: post.author.clone(),
            signature: sign_delete_post(&post.id, &post.author, key),
        };
        let first = post(&key, "first", 1_000);
        let second = post(&key, "second", 2_000);
        let late = post(&key, "late", 3_000);
        let mine = post(&my_key, "mine", 1_000);
        for post in [&first, &second, &mine] {
            assert!(verify_and_store_post(&storage, post, LABEL, &me, &host).await);
        }

        // Off, as by default: the post is deleted.
        let outcome = verify_and_apply_post_tombstones(
            &storage,
            &author,
            &[deletion(&first, &key)],
            LABEL,
            &me,
        )
        .await;
        assert_eq!((outcome.posts_removed, outcome.posts_kept), (1, 0));

        storage
            .set_bool_preference(crate::preferences::KEEP_DELETED_POSTS, true)
            .await
            .unwrap();
        let outcome = verify_and_apply_post_tombstones(
            &storage,
            &author,
            &[deletion(&second, &key), deletion(&late, &key)],
            LABEL,
            &me,
        )
        .await;
        assert_eq!((outcome.posts_removed, outcome.posts_kept), (0, 1));
        assert!(storage.is_post_kept(&second.id).await.unwrap());
        // A deleted post that was not stored is not stored afterwards.
        assert!(!verify_and_store_post(&storage, &late, LABEL, &me, &host).await);
        // The user's own post, deleted on another device, is not kept.
        let outcome = verify_and_apply_post_tombstones(
            &storage,
            &me,
            &[deletion(&mine, &my_key)],
            LABEL,
            &me,
        )
        .await;
        assert_eq!((outcome.posts_removed, outcome.posts_kept), (1, 0));
    }

    #[tokio::test]
    async fn posts_and_post_deletions_do_not_depend_on_arrival_order() {
        let host = crate::host::test_support::test_host();
        let (key, author) = identity(1);
        let kept = post(&key, "kept", 1_000);
        let deleted = post(&key, "deleted", 2_000);
        let deletion = PostTombstone {
            id: deleted.id.clone(),
            author: author.clone(),
            signature: sign_delete_post(&deleted.id, &author, &key),
        };
        let items = [
            Item::Post(kept),
            Item::Post(deleted.clone()),
            Item::PostDeletion(deletion),
            Item::Post(deleted),
        ];
        assert_order_independent(
            &items,
            async |storage: &Storage, item: &Item| match item {
                Item::Post(post) => {
                    verify_and_store_post(storage, post, LABEL, &pk("me"), &host).await;
                }
                Item::PostDeletion(tombstone) => {
                    verify_and_apply_post_tombstones(
                        storage,
                        &author,
                        std::slice::from_ref(tombstone),
                        LABEL,
                        &pk("me"),
                    )
                    .await;
                }
                _ => unreachable!(),
            },
            async |storage: &Storage| {
                let mut posts = storage.get_post_ids_by_author(&author).await.unwrap();
                posts.sort();
                let tombstones: Vec<Id> = storage
                    .get_post_tombstones(&author, usize::MAX)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|t| t.id)
                    .collect();
                (posts, tombstones)
            },
        )
        .await;
    }

    #[tokio::test]
    async fn likes_and_like_deletions_do_not_depend_on_arrival_order() {
        let host = crate::host::test_support::test_host();
        let (key, author) = identity(1);
        let (other_key, _) = identity(2);
        let like = |target: &Post, n: u32| {
            let mut like = Interaction {
                id: Id::from((u128::from(n)).to_be_bytes()),
                author: author.clone(),
                kind: InteractionKind::Like,
                target_post_id: target.id.clone(),
                target_author: target.author.clone(),
                timestamp: 1_000 + u64::from(n),
                signature: Signature::default(),
            };
            sign_interaction(&mut like, &key);
            like
        };
        let kept = like(&post(&other_key, "a", 1), 1);
        let deleted = like(&post(&other_key, "b", 2), 2);
        let items = [
            Item::Like(kept),
            Item::Like(deleted.clone()),
            Item::LikeDeletion(deleted.id.clone()),
            Item::Like(deleted),
        ];
        assert_order_independent(
            &items,
            async |storage: &Storage, item: &Item| match item {
                Item::Like(like) => {
                    verify_and_store_interaction(storage, like, &author, LABEL, &pk("me"), &host)
                        .await;
                }
                Item::LikeDeletion(id) => {
                    storage
                        .apply_interaction_deletion(&author, id, 1)
                        .await
                        .unwrap();
                }
                _ => unreachable!(),
            },
            async |storage: &Storage| {
                let mut likes: Vec<Id> = storage
                    .get_interactions_paged(&author, 100, None)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|i| i.id)
                    .collect();
                likes.sort();
                likes
            },
        )
        .await;
    }

    #[tokio::test]
    async fn stored_profile_does_not_depend_on_arrival_order() {
        let (key, author) = identity(1);
        let profile = |name: &str, updated_at: u64| {
            let mut profile = Profile {
                display_name: name.to_string(),
                bio: String::new(),
                avatar_hash: None,
                avatar_ticket: None,
                visibility: protocol::Visibility::Public,
                updated_at,
                signature: Signature::default(),
            };
            sign_profile(&mut profile, &author, &key);
            profile
        };
        // Two profiles with the same `updated_at`, an older one and a duplicate.
        let items = [
            profile("a", 10),
            profile("b", 10),
            profile("old", 9),
            profile("a", 10),
        ];
        assert_order_independent(
            &items,
            async |storage: &Storage, profile: &Profile| {
                verify_and_store_profile(storage, &author, profile)
                    .await
                    .unwrap();
            },
            async |storage: &Storage| {
                let stored = storage.get_profile(&author).await.unwrap().unwrap();
                (stored.display_name, stored.updated_at, stored.signature)
            },
        )
        .await;
    }

    #[tokio::test]
    async fn stored_device_list_does_not_depend_on_arrival_order() {
        let (key, master) = identity(1);
        let node_id = |seed: u8| Pubkey::from(SecretKey::from_bytes(&[seed; 32]).public());
        let list = |version: u64, device: u8| {
            let mut list = LinkedDevicesAnnouncement {
                master_pubkey: master.clone(),
                devices: vec![protocol::DeviceEntry {
                    node_id: node_id(device),
                    device_name: "device".to_string(),
                    added_at: 1,
                }],
                removed: vec![],
                version,
                signature: Signature::default(),
            };
            sign_linked_devices_announcement(&mut list, &key);
            list
        };
        // Two lists with the same version, an older one and a duplicate.
        let items = [list(5, 50), list(5, 60), list(4, 70), list(5, 60)];
        assert_order_independent(
            &items,
            async |storage: &Storage, list: &LinkedDevicesAnnouncement| {
                storage.cache_peer_announcement(list, None).await.unwrap();
            },
            async |storage: &Storage| storage.get_peer_transport_node_ids(&master).await.unwrap(),
        )
        .await;
    }
}
