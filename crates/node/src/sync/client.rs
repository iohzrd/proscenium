use super::orchestration::SyncOneResult;
use super::processing::FrameIngest;
use crate::constants::{
    PEER_CLOSE_NOT_AUTHORIZED, SYNC_CONNECT_TIMEOUT, SYNC_MAX_FRAME_BYTES, SYNC_MAX_SUMMARY_BYTES,
    SYNC_STEP_TIMEOUT,
};
use crate::error::AppError;
use crate::framing::{read_frame_limited, read_to_end_timeout, write_all_timeout};
use crate::host::{AppEvent, Host};
use crate::ingest::verify_and_store_profile;
use crate::state::SharedIdentity;
use crate::storage::Storage;
use iroh::{Endpoint, EndpointAddr, EndpointId};
use protocol::{
    Id, MAX_SYNC_IDS, PEER_ALPN, PeerRequest, Pubkey, SyncFrame, SyncMode, SyncRequest,
    SyncSummary, post_ids_digest, short_id, verify_linked_devices_announcement,
};
use tokio::time::Instant;

/// The node that answers a sync request for an author.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SyncSource {
    /// A device of the author.
    Author,
    /// Another device of the local user; the author is the local user.
    OwnDevice,
    /// A node of another user that stores the author's posts (see
    /// `sync::server::authorize_mirror_requester`).
    Mirror,
}

/// Requester side of the sync protocol: fetch the content of `author` from the NodeId
/// `target`, verifying and storing each frame when it arrives. The request carries the
/// local signed device list, except to a mirror: any node can be a gossip neighbor.
///
/// Frames stored before an error or before `deadline` stay stored; the next sync
/// continues from there. An error is returned only if no summary was received or the
/// summary could not be used; it is `AppError::NotAuthorized` if a device of the author
/// answered that it does not serve the local user.
///
/// The request covers the posts and interactions from `request_since` on: its counts and
/// digest are those of the stored content in that range, posts and interactions older
/// than it in the response are skipped, and only interactions in it are deleted for
/// lacking from the responder's set.
///
/// The device list and stage announcement of the summary are used only from
/// `SyncSource::Author`: device sync exchanges device lists, and a mirror is not a device
/// of the author. Local interactions of the author that the responder lacks are deleted
/// only after a sync from `SyncSource::Author`: neither of two own devices holds the
/// complete set, and a mirror sends no interactions (interactions in a mirror's frames
/// are discarded). Posts are deleted only by signed tombstones, from any source. A
/// Public profile in the summary of `SyncSource::Author` is recorded with
/// `Storage::confirm_public_profile`.
///
/// Emits `AppEvent::FeedUpdated` once at the end if a post row was inserted or deleted or
/// a new tombstone was stored. Rows that already existed produce no event.
#[allow(clippy::too_many_arguments)]
pub(super) async fn sync_from_peer(
    endpoint: &Endpoint,
    storage: &Storage,
    identity: &SharedIdentity,
    target: EndpointId,
    author: &Pubkey,
    host: &Host,
    label: &str,
    deadline: Instant,
    source: SyncSource,
) -> Result<SyncOneResult, AppError> {
    let start = Instant::now();
    let my_id = identity.read().await.master_pubkey.clone();
    let my_devices = if source == SyncSource::Mirror {
        None
    } else {
        Some(crate::announcement::build_own_announcement(storage, identity).await?)
    };
    let conn = tokio::time::timeout(
        SYNC_CONNECT_TIMEOUT,
        endpoint.connect(EndpointAddr::from(target), PEER_ALPN),
    )
    .await
    .map_err(|_| AppError::Other("sync connect timed out".into()))??;

    // Request: counts, newest timestamps, digest of the stored post ids, of the content
    // at or after `since`.
    // Ordered by timestamp ascending: the last `MAX_SYNC_IDS` entries are the newest.
    let mut known = storage.get_post_ids_with_timestamps(author).await?;
    let since = request_since(storage, &my_id, author, source, &known).await?;
    known.retain(|(_, timestamp)| *timestamp >= since);
    let post_count = known.len() as u64;
    let newest_timestamp = known.last().map_or(0, |(_, timestamp)| *timestamp);
    let mut known_ids: Vec<Id> = known.into_iter().map(|(id, _)| id).collect();
    let interaction_count = match since.checked_sub(1) {
        None => storage.count_interactions_by_author(author).await?,
        Some(before) => storage.count_interactions_after(author, before).await?,
    };
    let newest_interaction_timestamp = storage.newest_interaction_timestamp(author).await?;
    let tombstone_count = storage.count_post_tombstones(author).await?;
    let ids_for_diff: Vec<Id> = known_ids
        .iter()
        .skip(known_ids.len().saturating_sub(MAX_SYNC_IDS))
        .cloned()
        .collect();
    let ids_digest = post_ids_digest(&mut known_ids);
    drop(known_ids);

    let request = PeerRequest::Sync(SyncRequest {
        author: author.clone(),
        post_count,
        interaction_count,
        newest_timestamp,
        newest_interaction_timestamp,
        post_ids_digest: ids_digest,
        tombstone_count,
        since,
        announcement: my_devices,
    });
    let request_bytes = protocol::to_wire(&request)?;

    let from_author = source == SyncSource::Author;
    let exchange = async {
        let (mut send, mut recv) = tokio::time::timeout(SYNC_STEP_TIMEOUT, conn.open_bi())
            .await
            .map_err(|_| AppError::Other("sync stream open timed out".into()))??;
        write_all_timeout(&mut send, &request_bytes, SYNC_STEP_TIMEOUT).await?;
        read_to_end_timeout(&mut recv, SYNC_MAX_SUMMARY_BYTES, SYNC_STEP_TIMEOUT).await
    };
    let summary_bytes = match exchange.await {
        Ok(bytes) => bytes,
        // The author's device closed the connection with the code that says it does
        // not serve this requester (`sync::server::handle_sync`).
        Err(_) if from_author && not_authorized(&conn) => return Err(AppError::NotAuthorized),
        Err(e) => return Err(e),
    };
    let summary: SyncSummary = protocol::from_wire(&summary_bytes)?;
    // A mirror's post count is not the author's.
    let remote_post_count = from_author.then_some(summary.server_post_count);

    // The responder's signed device list: the current NodeIds of the author.
    if from_author && let Some(announcement) = &summary.announcement {
        if announcement.master_pubkey != author {
            log::warn!("[{label}] sync summary carries a device list of another user");
        } else if let Err(reason) = verify_linked_devices_announcement(announcement) {
            log::warn!("[{label}] invalid device announcement in sync summary: {reason}");
        } else if let Err(e) = storage
            .cache_peer_announcement(announcement, Some(&Pubkey::from(target)))
            .await
        {
            log::warn!("[{label}] rejected device announcement in sync summary: {e}");
        }
    }

    if let Some(profile) = &summary.profile {
        match verify_and_store_profile(storage, author, profile).await {
            Ok(changed) => {
                if changed {
                    host.emit(AppEvent::ProfileUpdated(author.clone()));
                }
                if from_author
                    && profile.visibility == protocol::Visibility::Public
                    && let Err(e) = storage
                        .confirm_public_profile(author, protocol::now_millis())
                        .await
                {
                    log::warn!("[{label}] failed to record the Public profile: {e}");
                }
            }
            Err(e) => log::warn!("[{label}] rejected profile in sync summary: {e}"),
        }
    }

    if from_author && let Some(stage) = &summary.active_stage {
        crate::ingest::emit_verified_stage(stage, author, host, label);
    }

    log::info!(
        "[{label}] {} from {source:?} mode={:?}, remote=({}/{}/{}), local=({post_count}/{interaction_count}/{tombstone_count})",
        short_id(author),
        summary.mode,
        summary.server_post_count,
        summary.server_interaction_count,
        summary.server_tombstone_count,
    );

    if summary.mode == SyncMode::UpToDate {
        conn.close(0u32.into(), b"done");
        return Ok(SyncOneResult {
            stored: 0,
            posts: Vec::new(),
            remote_post_count,
        });
    }

    // The responder sends every interaction of the author, not only newer ones, when the
    // count difference is not explained by interactions after the newest local timestamp.
    let full_interaction_set = summary.server_interaction_count != interaction_count
        && !protocol::sends_only_newer_interactions(
            summary.server_interaction_count,
            interaction_count,
            summary.interactions_after_count,
        );

    let mut ingest = FrameIngest::new(
        storage,
        author,
        label,
        &my_id,
        host,
        full_interaction_set,
        source != SyncSource::Mirror,
        since,
    );
    let complete = receive_frames(
        &conn,
        &mut ingest,
        summary.mode,
        &ids_for_diff,
        deadline,
        label,
    )
    .await;
    conn.close(0u32.into(), b"done");

    // The stream ended with its end marker and carried the responder's complete
    // interaction set at or after `since`: local interactions of the author in that
    // range that the responder no longer has were deleted by the author and are removed.
    if complete
        && from_author
        && let Some(received_ids) = ingest.take_interaction_ids()
        && received_ids.len() as u64 == summary.server_interaction_count
    {
        match storage
            .delete_interactions_not_in(author, since, &received_ids)
            .await
        {
            Ok(0) => {}
            Ok(removed) => log::info!(
                "[{label}] removed {removed} interactions that {} deleted",
                short_id(author)
            ),
            Err(e) => log::error!("[{label}] failed to remove deleted interactions: {e}"),
        }
    }

    // One event per sync, and only if the stored content changed: a new post row, a
    // deleted post row, or a tombstone that was not stored before.
    if ingest.posts_stored > 0 || ingest.posts_removed > 0 || ingest.tombstones_added > 0 {
        host.emit(AppEvent::FeedUpdated);
    }

    log::info!(
        "[{label}] stored {} posts, removed {} from {} via {} ({source:?}) in {:.1}s (mode={:?}, complete={complete})",
        ingest.posts_stored,
        ingest.posts_removed,
        short_id(author),
        target.fmt_short(),
        start.elapsed().as_secs_f64(),
        summary.mode,
    );

    Ok(SyncOneResult {
        stored: ingest.posts_stored,
        posts: ingest.take_new_posts(),
        remote_post_count,
    })
}

/// The earliest timestamp of the content of `author` to request (`SyncRequest::since`),
/// 0 for all of it. For a user the local user does not follow, the floor of what a
/// profile view keeps (`Storage::viewed_author_since`): older content would be trimmed
/// again. For an author of whom more than `MAX_SYNC_IDS` posts are stored, at most the
/// timestamp of the oldest of the newest `MAX_SYNC_IDS`, the oldest post the id list can
/// name: the responder would otherwise send every older post again, as the requester
/// could not list it. Posts and interactions older than that are not requested; post
/// deletions are, whatever their age. 0 from another device of the local user, which
/// fetches all of the user's own content.
///
/// `known` holds `(id, timestamp)` of the stored posts of `author` that a sync counts,
/// in ascending order.
async fn request_since(
    storage: &Storage,
    me: &Pubkey,
    author: &Pubkey,
    source: SyncSource,
    known: &[(Id, u64)],
) -> Result<u64, AppError> {
    if source == SyncSource::OwnDevice || author == me {
        return Ok(0);
    }
    let viewed = if storage.is_following(me, author).await? {
        0
    } else {
        storage.viewed_author_since(author).await?
    };
    let listed = known
        .len()
        .checked_sub(MAX_SYNC_IDS)
        .filter(|unlisted| *unlisted > 0)
        .and_then(|unlisted| known.get(unlisted))
        .map_or(0, |(_, timestamp)| *timestamp);
    Ok(viewed.max(listed))
}

/// Whether the remote closed `conn` with `PEER_CLOSE_NOT_AUTHORIZED`.
fn not_authorized(conn: &iroh::endpoint::Connection) -> bool {
    matches!(
        conn.close_reason(),
        Some(iroh::endpoint::ConnectionError::ApplicationClosed(close))
            if close.error_code == PEER_CLOSE_NOT_AUTHORIZED.into()
    )
}

/// Open the data stream, send the id list if the mode requires it, and pass every frame
/// to `ingest`. Returns `true` if the stream ended with the zero-length end marker.
async fn receive_frames(
    conn: &iroh::endpoint::Connection,
    ingest: &mut FrameIngest<'_>,
    mode: SyncMode,
    ids_for_diff: &[Id],
    deadline: Instant,
    label: &str,
) -> bool {
    let opened = tokio::time::timeout(SYNC_STEP_TIMEOUT, conn.open_bi()).await;
    let (mut data_send, mut data_recv) = match opened {
        Ok(Ok(streams)) => streams,
        Ok(Err(e)) => {
            log::warn!("[{label}] failed to open sync data stream: {e}");
            return false;
        }
        Err(_) => {
            log::warn!("[{label}] opening the sync data stream timed out");
            return false;
        }
    };

    let id_list = if mode == SyncMode::NeedIdDiff {
        match protocol::to_wire(ids_for_diff) {
            Ok(bytes) => bytes,
            Err(e) => {
                log::error!("[{label}] failed to encode post id list: {e}");
                return false;
            }
        }
    } else {
        Vec::new()
    };
    if let Err(e) = write_all_timeout(&mut data_send, &id_list, SYNC_STEP_TIMEOUT).await {
        log::warn!("[{label}] failed to send post id list: {e}");
        return false;
    }

    loop {
        if Instant::now() >= deadline {
            log::warn!("[{label}] sync time limit reached, keeping the frames stored so far");
            return false;
        }
        let frame_bytes = match read_frame_limited(&mut data_recv, SYNC_MAX_FRAME_BYTES).await {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return true,
            Err(e) => {
                log::warn!("[{label}] sync frame read failed: {e}");
                return false;
            }
        };
        let frame: SyncFrame = match protocol::from_wire(&frame_bytes) {
            Ok(frame) => frame,
            Err(e) => {
                log::warn!("[{label}] sync frame does not parse: {e}");
                return false;
            }
        };
        drop(frame_bytes);
        if let Err(e) = ingest.process(frame).await {
            log::warn!("[{label}] sync stopped: {e}");
            return false;
        }
    }
}
