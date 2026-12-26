use super::*;
use protocol::test_util::*;
use protocol::*;
use protocol::{Id, Pubkey, Signature};

async fn test_storage() -> Storage {
    Storage::open_in_memory().await.expect("open in-memory db")
}

/// Unread messages over all conversations.
async fn total_unread_count(s: &Storage) -> i64 {
    sqlx::query_scalar("SELECT COALESCE(SUM(unread_count), 0) FROM dm_conversations")
        .fetch_one(&s.pool)
        .await
        .unwrap()
}

/// Pending follow requests that have not expired at `now`.
async fn pending_follow_request_count(s: &Storage, now: u64) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM follow_requests WHERE status='pending' AND expires_at > ?1",
    )
    .bind(now as i64)
    .fetch_one(&s.pool)
    .await
    .unwrap()
}

fn make_post(id: &Id, author: &Pubkey, ts: u64) -> Post {
    Post {
        id: id.clone(),
        author: author.clone(),
        content: format!("content of {id}"),
        timestamp: ts,
        media: vec![],
        reply_to: None,
        reply_to_author: None,
        quote_of: None,
        quote_of_author: None,
        signature: sig(),
    }
}

fn make_interaction(
    id: &Id,
    author: &Pubkey,
    target_post: &Id,
    target_author: &Pubkey,
    ts: u64,
) -> Interaction {
    Interaction {
        id: id.clone(),
        author: author.clone(),
        kind: InteractionKind::Like,
        target_post_id: target_post.clone(),
        target_author: target_author.clone(),
        timestamp: ts,
        signature: sig(),
    }
}

fn make_profile(name: &str) -> Profile {
    Profile {
        display_name: name.to_string(),
        bio: "test bio".to_string(),
        avatar_hash: None,
        avatar_ticket: None,
        visibility: Visibility::Public,
        updated_at: 0,
        signature: sig(),
    }
}

/// A `VerifiedIdentity` with the devices `pk(name)` of `nodes` and version, sent by the
/// first device. Storage does not check signatures, so the signature fields are placeholders.
fn make_identity(master: &Pubkey, nodes: &[&str], version: u64) -> VerifiedIdentity {
    VerifiedIdentity {
        master_pubkey: master.clone(),
        announcement: LinkedDevicesAnnouncement {
            master_pubkey: master.clone(),
            devices: nodes
                .iter()
                .map(|n| DeviceEntry {
                    node_id: pk(n),
                    device_name: "device".to_string(),
                    added_at: 1,
                })
                .collect(),
            removed: vec![],
            version,
            signature: sig(),
        },
        profile: None,
        node_id: pk(nodes[0]),
    }
}

async fn follow(s: &Storage, me: &Pubkey, pubkey: &Pubkey) {
    let entry = SocialGraphEntry {
        pubkey: pubkey.clone(),
        followed_at: 1,
        first_seen: 0,
        last_seen: 0,
        is_online: false,
    };
    s.follow(me, &entry).await.unwrap();
}

fn ids(posts: &[Post]) -> Vec<Id> {
    posts.iter().map(|p| p.id.clone()).collect()
}

fn make_stored_message(
    id: &Id,
    conv_id: &str,
    from: &Pubkey,
    to: &Pubkey,
    content: &str,
    ts: u64,
) -> StoredMessage {
    StoredMessage {
        id: id.clone(),
        conversation_id: conv_id.to_string(),
        from_pubkey: from.clone(),
        to_pubkey: to.clone(),
        content: content.to_string(),
        timestamp: ts,
        media: vec![],
        read: false,
        delivered: false,
        reply_to: None,
    }
}

// ── Profiles ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn profile_save_and_get() {
    let s = test_storage().await;
    let profile = make_profile("Alice");
    s.save_profile(&pk("pk_alice"), &profile).await.unwrap();

    let loaded = s.get_profile(&pk("pk_alice")).await.unwrap().unwrap();
    assert_eq!(loaded.display_name, "Alice");
    assert_eq!(loaded.bio, "test bio");
    assert_eq!(loaded.visibility, Visibility::Public);
}

#[tokio::test]
async fn profile_upsert_replaces_a_newer_profile() {
    let s = test_storage().await;
    s.save_profile(&pk("pk_a"), &make_profile("V1"))
        .await
        .unwrap();
    let newer = Profile {
        updated_at: 1,
        ..make_profile("V2")
    };
    assert!(s.save_profile(&pk("pk_a"), &newer).await.unwrap());
    // The same `(updated_at, signature)` again writes nothing.
    assert!(!s.save_profile(&pk("pk_a"), &newer).await.unwrap());

    let loaded = s.get_profile(&pk("pk_a")).await.unwrap().unwrap();
    assert_eq!(loaded.display_name, "V2");
}

#[tokio::test]
async fn profile_get_nonexistent_returns_none() {
    let s = test_storage().await;
    assert!(s.get_profile(&pk("no_such_key")).await.unwrap().is_none());
}

#[tokio::test]
async fn profile_visibility_round_trip() {
    let s = test_storage().await;
    let mut profile = make_profile("Private User");
    profile.visibility = Visibility::Private;
    s.save_profile(&pk("pk_priv"), &profile).await.unwrap();

    let loaded = s.get_profile(&pk("pk_priv")).await.unwrap().unwrap();
    assert_eq!(loaded.visibility, Visibility::Private);
}

// ── Posts ──────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn post_insert_and_get() {
    let s = test_storage().await;
    let post = make_post(&id("p1"), &pk("author_a"), 1000);
    s.insert_post(&post).await.unwrap();

    let loaded = s.get_post_by_id(&id("p1")).await.unwrap().unwrap();
    assert_eq!(loaded.id, id("p1"));
    assert_eq!(loaded.author, pk("author_a"));
    assert_eq!(loaded.timestamp, 1000);
}

#[tokio::test]
async fn post_insert_duplicate_is_ignored() {
    let s = test_storage().await;
    let post = make_post(&id("p1"), &pk("author_a"), 1000);
    s.insert_post(&post).await.unwrap();
    s.insert_post(&post).await.unwrap(); // should not error
    assert_eq!(s.count_posts_by_author(&pk("author_a")).await.unwrap(), 1);
}

#[tokio::test]
async fn post_delete() {
    let s = test_storage().await;
    s.insert_post(&make_post(&id("p1"), &pk("a"), 1000))
        .await
        .unwrap();
    assert!(s.delete_post(&pk("a"), &id("p1"), &sig()).await.unwrap());
    assert!(s.get_post_by_id(&id("p1")).await.unwrap().is_none());
    // The signed deletion is stored in the same transaction.
    assert!(s.is_post_tombstoned(&pk("a"), &id("p1")).await.unwrap());
    assert!(!s.delete_post(&pk("a"), &id("p1"), &sig()).await.unwrap()); // already deleted
}

#[tokio::test]
async fn received_tombstone_removes_the_rows_that_refer_to_the_post() {
    let s = test_storage().await;
    s.insert_post(&make_post(&id("p1"), &pk("a"), 1000))
        .await
        .unwrap();
    s.save_interaction(&make_interaction(
        &id("i1"),
        &pk("liker"),
        &id("p1"),
        &pk("a"),
        2000,
    ))
    .await
    .unwrap();
    s.toggle_bookmark(&id("p1")).await.unwrap();
    let tombstone = PostTombstone {
        id: id("p1"),
        author: pk("a"),
        signature: sig(),
    };
    let outcome = s
        .apply_post_tombstones(&pk("a"), &[tombstone], 3000, false)
        .await
        .unwrap();
    assert_eq!(outcome.posts_removed, 1);
    assert_eq!(
        s.get_post_counts(&pk("me"), &id("p1")).await.unwrap().likes,
        0
    );
    assert!(!s.is_bookmarked(&id("p1")).await.unwrap());
}

/// The blobs the media index names, by source and owner.
async fn media_refs(s: &Storage) -> Vec<(String, String, String)> {
    sqlx::query_as("SELECT hash, source, owner FROM media_refs ORDER BY source, owner, hash")
        .fetch_all(s.pool())
        .await
        .unwrap()
}

fn attachment(hash: u8, poster: Option<u8>) -> MediaAttachment {
    MediaAttachment {
        hash: BlobHash::from([hash; 32]),
        ticket: "t".into(),
        mime_type: "video/webm".into(),
        filename: "a.webm".into(),
        size: 1,
        poster: poster.map(|poster| protocol::Poster {
            hash: BlobHash::from([poster; 32]),
            ticket: "t".into(),
            size: 1,
            width: 1,
            height: 1,
        }),
    }
}

#[tokio::test]
async fn the_media_index_follows_posts_messages_and_profiles() {
    let s = test_storage().await;
    let blob = |byte: u8| BlobHash::from([byte; 32]).to_string();
    let mut video = make_post(&id("p1"), &pk("a"), 1000);
    video.media = vec![attachment(1, Some(2))];
    s.insert_post(&video).await.unwrap();
    let mut same = make_post(&id("p2"), &pk("b"), 1000);
    same.media = vec![attachment(1, None)];
    s.insert_post(&same).await.unwrap();
    s.insert_post(&make_post(&id("p3"), &pk("a"), 1000))
        .await
        .unwrap();
    let conv_id = Storage::conversation_id(&pk("me"), &pk("bob"));
    let mut message = make_stored_message(&id("m1"), &conv_id, &pk("me"), &pk("bob"), "hi", 1);
    message.media = vec![attachment(3, None)];
    s.insert_outgoing_dm(&message, "hi", "{}", 0).await.unwrap();
    let mut profile = make_profile("Ann");
    profile.avatar_hash = Some(BlobHash::from([4; 32]));
    s.save_profile(&pk("a"), &profile).await.unwrap();

    let owner = |author: &str, post: &str| format!("{}/{}", pk(author), id(post));
    let row = |hash: u8, source: &str, owner: String| (blob(hash), source.to_string(), owner);
    let mut expected = vec![
        row(4, "avatar", pk("a").to_string()),
        row(3, "dm", id("m1").to_string()),
        row(1, "post", owner("a", "p1")),
        row(2, "post", owner("a", "p1")),
        row(1, "post", owner("b", "p2")),
    ];
    expected.sort_by(|x, y| (&x.1, &x.2, &x.0).cmp(&(&y.1, &y.2, &y.0)));
    assert_eq!(media_refs(&s).await, expected);

    // The migration's backfill of rows stored before it gives the same index.
    let migration = include_str!("../../migrations/007_media_refs.sql");
    let backfill = &migration[migration.find("-- The rows stored before").unwrap()..];
    sqlx::query("DELETE FROM media_refs")
        .execute(s.pool())
        .await
        .unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(backfill))
        .execute(s.pool())
        .await
        .unwrap();
    assert_eq!(media_refs(&s).await, expected);

    // A new avatar replaces the old one; deleted posts and messages leave the index.
    let mut newer = make_profile("Ann");
    newer.updated_at = profile.updated_at + 1;
    newer.avatar_hash = Some(BlobHash::from([5; 32]));
    s.save_profile(&pk("a"), &newer).await.unwrap();
    assert!(
        media_refs(&s)
            .await
            .contains(&row(5, "avatar", pk("a").to_string()))
    );
    assert!(
        !media_refs(&s)
            .await
            .contains(&row(4, "avatar", pk("a").to_string()))
    );
    // Deleting the posts of `a` deletes their profile too: nothing refers to them.
    s.delete_author_content(&pk("a")).await.unwrap();
    s.delete_conversation(&pk("me"), &pk("bob")).await.unwrap();
    assert_eq!(media_refs(&s).await, vec![row(1, "post", owner("b", "p2"))]);
}

#[tokio::test]
async fn deleting_a_users_content_deletes_their_deletions_and_unused_profile() {
    let s = test_storage().await;
    let count = |sql: &'static str, author: Pubkey| {
        let pool = s.pool().clone();
        async move {
            sqlx::query_scalar::<_, i64>(sql)
                .bind(author)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    for (user, byte) in [("viewed", 1), ("blocked", 2), ("friend", 3)] {
        let author = pk(user);
        let mut profile = make_profile(user);
        profile.avatar_hash = Some(BlobHash::from([byte; 32]));
        s.save_profile(&author, &profile).await.unwrap();
        s.insert_post(&make_post(&id(&format!("{user}-kept")), &author, 1000))
            .await
            .unwrap();
        s.save_interaction(&make_interaction(
            &id(&format!("{user}-like")),
            &author,
            &id("target"),
            &pk("me"),
            1000,
        ))
        .await
        .unwrap();
        for sql in [
            "INSERT INTO post_tombstones (author, id, signature, deleted_at) VALUES (?1, 'gone', '', 1)",
            "INSERT INTO interaction_tombstones (author, id, deleted_at) VALUES (?1, 'gone', 1)",
        ] {
            sqlx::query(sql)
                .bind(&author)
                .execute(s.pool())
                .await
                .unwrap();
        }
    }
    s.block_user(&pk("blocked")).await.unwrap();
    // A conversation refers to the friend.
    let conv_id = Storage::conversation_id(&pk("me"), &pk("friend"));
    let message = make_stored_message(&id("m1"), &conv_id, &pk("me"), &pk("friend"), "hi", 1);
    s.insert_outgoing_dm(&message, "hi", "{}", 0).await.unwrap();

    s.delete_content_unless_kept(&pk("me"), &pk("viewed"))
        .await
        .unwrap();
    s.delete_blocked_user_content(&pk("blocked")).await.unwrap();
    s.delete_content_unless_kept(&pk("me"), &pk("friend"))
        .await
        .unwrap();

    for user in ["viewed", "blocked", "friend"] {
        let author = pk(user);
        for sql in [
            "SELECT COUNT(*) FROM post_tombstones WHERE author=?1",
            "SELECT COUNT(*) FROM interaction_tombstones WHERE author=?1",
            "SELECT COUNT(*) FROM posts WHERE author=?1",
            "SELECT COUNT(*) FROM interactions WHERE author=?1",
        ] {
            assert_eq!(count(sql, author.clone()).await, 0, "{user}: {sql}");
        }
    }
    // Only the profile that nothing refers to is gone, and its avatar is marked.
    assert!(s.get_profile(&pk("viewed")).await.unwrap().is_none());
    assert!(s.get_profile(&pk("blocked")).await.unwrap().is_some());
    assert!(s.get_profile(&pk("friend")).await.unwrap().is_some());
    let marked: Vec<String> = sqlx::query_scalar(
        "SELECT hash FROM media_downloads WHERE downloaded_at < 0 ORDER BY hash",
    )
    .fetch_all(s.pool())
    .await
    .unwrap();
    let blob = |byte: u8| BlobHash::from([byte; 32]).to_string();
    // The blocked user's avatar is marked too: it is not shown.
    assert_eq!(marked, vec![blob(1), blob(2)]);
}

#[tokio::test]
async fn followers_seen_on_the_topic_are_capped() {
    let s = test_storage().await;
    let me = pk("me");
    // Online followers up to the cap, but for three: an approved one, one the user
    // follows back, and one seen long ago, all offline.
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?2)
         INSERT INTO social_graph (follower, followee, first_seen, last_seen, is_online)
         SELECT printf('%064x', i), ?1, 1000, 1000 + i, 1 FROM n",
    )
    .bind(&me)
    .bind(social::MAX_GOSSIP_FOLLOWERS - 3)
    .execute(s.pool())
    .await
    .unwrap();
    for (follower, last_seen) in [("approved", 1), ("mutual", 2)] {
        s.upsert_follower(&me, &pk(follower), last_seen)
            .await
            .unwrap();
        s.set_follower_offline(&me, &pk(follower)).await.unwrap();
    }
    sqlx::query(
        "INSERT INTO follow_requests (pubkey, timestamp, status, created_at, expires_at)
         VALUES (?1, 1, 'approved', 1, 1)",
    )
    .bind(pk("approved"))
    .execute(s.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO social_graph (follower, followee, state, last_changed_at)
         VALUES (?1, ?2, 'active', 1)",
    )
    .bind(&me)
    .bind(pk("mutual"))
    .execute(s.pool())
    .await
    .unwrap();
    s.upsert_follower(&me, &pk("old"), 3).await.unwrap();
    s.save_profile(&pk("old"), &make_profile("Old"))
        .await
        .unwrap();
    let followers = |s: &Storage| {
        let pool = s.pool().clone();
        let me = me.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM social_graph WHERE followee=?1 AND first_seen IS NOT NULL",
            )
            .bind(me)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(followers(&s).await, social::MAX_GOSSIP_FOLLOWERS);

    // The old follower is online again: no one can be replaced.
    s.upsert_follower(&me, &pk("old"), 3).await.unwrap();
    assert_eq!(
        s.record_gossip_follower(&me, &pk("new"), 5000)
            .await
            .unwrap(),
        None
    );
    // A known follower is recorded at the cap.
    assert_eq!(
        s.record_gossip_follower(&me, &pk("old"), 5000)
            .await
            .unwrap(),
        Some(false)
    );
    // Offline, the follower seen longest ago, neither approved nor followed, makes room,
    // and its profile goes with it.
    s.set_follower_offline(&me, &pk("old")).await.unwrap();
    sqlx::query("UPDATE social_graph SET last_seen = 3 WHERE follower = ?1")
        .bind(pk("old"))
        .execute(s.pool())
        .await
        .unwrap();
    assert_eq!(
        s.record_gossip_follower(&me, &pk("new"), 5000)
            .await
            .unwrap(),
        Some(true)
    );
    assert_eq!(followers(&s).await, social::MAX_GOSSIP_FOLLOWERS);
    for (follower, kept) in [
        ("old", false),
        ("new", true),
        ("approved", true),
        ("mutual", true),
    ] {
        let listed: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM social_graph WHERE follower=?1 AND followee=?2",
        )
        .bind(pk(follower))
        .bind(&me)
        .fetch_one(s.pool())
        .await
        .unwrap();
        assert_eq!(listed, kept, "{follower}");
    }
    assert!(s.get_profile(&pk("old")).await.unwrap().is_none());
}

#[tokio::test]
async fn profiles_of_many_users_match_the_single_lookups() {
    let s = test_storage().await;
    s.save_profile(&pk("a"), &make_profile("Ann"))
        .await
        .unwrap();
    s.save_profile(&pk("b"), &make_profile("Ben"))
        .await
        .unwrap();
    s.block_user(&pk("b")).await.unwrap();
    s.block_user(&pk("c")).await.unwrap();

    let found = s
        .get_profiles(&[pk("c"), pk("a"), pk("b"), pk("a"), pk("d")])
        .await
        .unwrap();
    let summary: Vec<(Pubkey, Option<String>, bool)> = found
        .iter()
        .map(|(pubkey, profile, blocked)| {
            let name = profile.as_ref().map(|p| p.display_name.clone());
            (pubkey.clone(), name, *blocked)
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (pk("c"), None, true),
            (pk("a"), Some("Ann".into()), false),
            (pk("b"), Some("Ben".into()), true),
            (pk("d"), None, false),
        ]
    );
    for (pubkey, profile, _) in found {
        let single = s.get_profile(&pubkey).await.unwrap();
        assert_eq!(format!("{profile:?}"), format!("{single:?}"));
    }
    assert!(s.get_profiles(&[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn engagement_of_many_posts_matches_the_single_lookups() {
    let s = test_storage().await;
    let me = pk("me");
    s.insert_post(&make_post(&id("p1"), &pk("a"), 1000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p2"), &pk("a"), 1100))
        .await
        .unwrap();
    let mut reply = make_post(&id("r1"), &pk("b"), 1200);
    reply.reply_to = Some(id("p1"));
    s.insert_post(&reply).await.unwrap();
    for (i, liker) in [("i1", &me), ("i2", &pk("c"))] {
        s.save_interaction(&make_interaction(&id(i), liker, &id("p1"), &pk("a"), 2000))
            .await
            .unwrap();
    }
    s.toggle_bookmark(&id("p2")).await.unwrap();

    let ids = [id("p2"), id("p1"), id("missing"), id("p2")];
    let found = s.get_engagement(&me, &ids).await.unwrap();
    let order: Vec<Id> = found.iter().map(|(id, ..)| id.clone()).collect();
    assert_eq!(order, vec![id("p2"), id("p1"), id("missing")]);
    for (post, counts, bookmarked, deleted) in found {
        let single = s.get_post_counts(&me, &post).await.unwrap();
        assert_eq!(
            (counts.likes, counts.replies, counts.reposts),
            (single.likes, single.replies, single.reposts)
        );
        assert_eq!(counts.liked_by_me, single.liked_by_me);
        assert_eq!(counts.reposted_by_me, single.reposted_by_me);
        assert_eq!(bookmarked, s.is_bookmarked(&post).await.unwrap());
        assert_eq!(deleted, s.is_post_kept(&post).await.unwrap());
    }
    let p1 = s.get_engagement(&me, &[id("p1")]).await.unwrap();
    assert_eq!(
        (p1[0].1.likes, p1[0].1.replies, p1[0].1.liked_by_me),
        (2, 1, true)
    );
    assert!(s.get_engagement(&me, &[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn post_delete_by_author() {
    let s = test_storage().await;
    s.insert_post(&make_post(&id("p1"), &pk("a"), 1000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p2"), &pk("a"), 2000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p3"), &pk("b"), 3000))
        .await
        .unwrap();

    let deleted = s.delete_author_content(&pk("a")).await.unwrap();
    assert_eq!(deleted, 2);
    assert_eq!(s.count_posts_by_author(&pk("a")).await.unwrap(), 0);
    assert_eq!(s.count_posts_by_author(&pk("b")).await.unwrap(), 1);
}

#[tokio::test]
async fn post_count_and_newest_timestamp() {
    let s = test_storage().await;
    s.insert_post(&make_post(&id("p1"), &pk("a"), 1000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p2"), &pk("a"), 2000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p3"), &pk("a"), 3000))
        .await
        .unwrap();

    assert_eq!(s.count_posts_by_author(&pk("a")).await.unwrap(), 3);
    assert_eq!(s.newest_post_timestamp(&pk("a")).await.unwrap(), 3000);
    assert_eq!(s.newest_post_timestamp(&pk("nobody")).await.unwrap(), 0);
}

#[tokio::test]
async fn post_count_after() {
    let s = test_storage().await;
    s.insert_post(&make_post(&id("p1"), &pk("a"), 1000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p2"), &pk("a"), 2000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p3"), &pk("a"), 3000))
        .await
        .unwrap();

    assert_eq!(s.count_posts_after(&pk("a"), 1500).await.unwrap(), 2);
    assert_eq!(s.count_posts_after(&pk("a"), 3000).await.unwrap(), 0);
    assert_eq!(s.count_posts_after(&pk("a"), 0).await.unwrap(), 3);
}

#[tokio::test]
async fn post_get_ids_by_author() {
    let s = test_storage().await;
    s.insert_post(&make_post(&id("p1"), &pk("a"), 1000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p2"), &pk("a"), 2000))
        .await
        .unwrap();

    let ids = s.get_post_ids_by_author(&pk("a")).await.unwrap();
    assert_eq!(ids, vec![id("p1"), id("p2")]);
}

#[tokio::test]
async fn post_feed_returns_desc_order() {
    let s = test_storage().await;
    s.insert_post(&make_post(&id("p1"), &pk("a"), 1000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p2"), &pk("a"), 2000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p3"), &pk("b"), 1500))
        .await
        .unwrap();
    follow(&s, &pk("me"), &pk("a")).await;
    follow(&s, &pk("me"), &pk("b")).await;

    let feed = s.get_feed(&pk("me"), 10, None).await.unwrap();
    assert_eq!(feed.len(), 3);
    assert_eq!(feed[0].id, id("p2")); // newest first
    assert_eq!(feed[2].id, id("p1")); // oldest last
}

#[tokio::test]
async fn post_feed_cursor_pagination() {
    let s = test_storage().await;
    s.insert_post(&make_post(&id("p1"), &pk("a"), 1000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p2"), &pk("a"), 2000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p3"), &pk("a"), 3000))
        .await
        .unwrap();
    follow(&s, &pk("me"), &pk("a")).await;

    let page1 = s.get_feed(&pk("me"), 2, None).await.unwrap();
    assert_eq!(page1.len(), 2);
    assert_eq!(page1[0].id, id("p3"));

    let last = page1.last().unwrap();
    let page2 = s
        .get_feed(&pk("me"), 2, Some((last.timestamp, Some(&last.id))))
        .await
        .unwrap();
    assert_eq!(page2.len(), 1);
    assert_eq!(page2[0].id, id("p1"));
}

#[tokio::test]
async fn post_feed_excludes_muted_and_blocked() {
    let s = test_storage().await;
    s.insert_post(&make_post(&id("p1"), &pk("good"), 1000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p2"), &pk("muted_user"), 2000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p3"), &pk("blocked_user"), 3000))
        .await
        .unwrap();

    for author in ["good", "muted_user", "blocked_user"] {
        follow(&s, &pk("me"), &pk(author)).await;
    }
    s.mute_user(&pk("muted_user")).await.unwrap();
    s.block_user(&pk("blocked_user")).await.unwrap();

    let feed = s.get_feed(&pk("me"), 10, None).await.unwrap();
    assert_eq!(feed.len(), 1);
    assert_eq!(feed[0].author, pk("good"));
}

#[tokio::test]
async fn post_replies() {
    let s = test_storage().await;
    let parent = make_post(&id("parent"), &pk("a"), 1000);
    s.insert_post(&parent).await.unwrap();

    let mut reply1 = make_post(&id("r1"), &pk("b"), 2000);
    reply1.reply_to = Some(id("parent"));
    reply1.reply_to_author = Some(pk("a"));
    s.insert_post(&reply1).await.unwrap();

    let mut reply2 = make_post(&id("r2"), &pk("c"), 3000);
    reply2.reply_to = Some(id("parent"));
    reply2.reply_to_author = Some(pk("a"));
    s.insert_post(&reply2).await.unwrap();

    let replies = s.get_replies(&id("parent"), 10, None).await.unwrap();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0].id, id("r1")); // ASC order
}

#[tokio::test]
async fn post_delete_repost_by_target() {
    let s = test_storage().await;
    let mut repost = make_post(&id("rp1"), &pk("a"), 2000);
    repost.content = String::new();
    repost.quote_of = Some(id("target_post"));
    repost.quote_of_author = Some(pk("b"));
    s.insert_post(&repost).await.unwrap();

    let deleted = s
        .delete_repost_by_target(&pk("a"), &id("target_post"), |_| sig())
        .await
        .unwrap();
    assert_eq!(deleted, vec![id("rp1")]);
    assert!(s.get_post_by_id(&id("rp1")).await.unwrap().is_none());
}

#[tokio::test]
async fn post_media_filter() {
    let s = test_storage().await;

    let text_post = make_post(&id("t1"), &pk("a"), 1000);
    s.insert_post(&text_post).await.unwrap();

    let mut img_post = make_post(&id("i1"), &pk("a"), 2000);
    img_post.media = vec![MediaAttachment {
        hash: BlobHash::from([1; 32]),
        ticket: "t1".into(),
        mime_type: "image/png".into(),
        filename: "photo.png".into(),
        size: 1024,
        poster: None,
    }];
    s.insert_post(&img_post).await.unwrap();

    let text_only = s
        .get_posts_by_author(&pk("a"), 10, None, Some("text"))
        .await
        .unwrap();
    assert_eq!(text_only.len(), 1);
    assert_eq!(text_only[0].id, id("t1"));

    let images = s
        .get_posts_by_author(&pk("a"), 10, None, Some("images"))
        .await
        .unwrap();
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].id, id("i1"));
}

#[tokio::test]
async fn post_feed_holds_only_followed_authors_and_self() {
    let s = test_storage().await;
    s.insert_post(&make_post(&id("own"), &pk("me"), 1000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("followed"), &pk("friend"), 2000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("pushed"), &pk("stranger"), 3000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("old"), &pk("unfollowed"), 4000))
        .await
        .unwrap();
    follow(&s, &pk("me"), &pk("friend")).await;
    follow(&s, &pk("me"), &pk("unfollowed")).await;
    s.unfollow(&pk("me"), &pk("unfollowed")).await.unwrap();
    // A follower row (stranger follows me) does not put the follower's posts in the feed.
    s.upsert_follower(&pk("me"), &pk("stranger"), 1)
        .await
        .unwrap();

    let feed = s.get_feed(&pk("me"), 10, None).await.unwrap();
    assert_eq!(ids(&feed), vec![id("followed"), id("own")]);
}

#[tokio::test]
async fn post_feed_cursor_returns_every_post_with_equal_timestamps() {
    let s = test_storage().await;
    follow(&s, &pk("me"), &pk("a")).await;
    for i in 0..5 {
        s.insert_post(&make_post(&id(&format!("p{i}")), &pk("a"), 1000))
            .await
            .unwrap();
    }
    s.insert_post(&make_post(&id("older"), &pk("a"), 500))
        .await
        .unwrap();

    let mut seen: Vec<Id> = Vec::new();
    let mut cursor: Option<(u64, Id)> = None;
    loop {
        let before = cursor.as_ref().map(|(ts, id)| (*ts, Some(id)));
        let page = s.get_feed(&pk("me"), 2, before).await.unwrap();
        let Some(last) = page.last() else { break };
        cursor = Some((last.timestamp, last.id.clone()));
        seen.extend(page.iter().map(|p| p.id.clone()));
    }
    assert_eq!(
        seen,
        ["p4", "p3", "p2", "p1", "p0", "older"].map(id).to_vec()
    );
}

#[tokio::test]
async fn post_feed_cursor_without_id_starts_below_the_timestamp() {
    let s = test_storage().await;
    follow(&s, &pk("me"), &pk("a")).await;
    s.insert_post(&make_post(&id("p1"), &pk("a"), 1000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p2"), &pk("a"), 1000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p0"), &pk("a"), 999))
        .await
        .unwrap();

    let page = s.get_feed(&pk("me"), 10, Some((1000, None))).await.unwrap();
    assert_eq!(ids(&page), vec![id("p0")]);
}

#[tokio::test]
async fn post_by_author_cursor_returns_every_post_with_equal_timestamps() {
    let s = test_storage().await;
    for i in 0..5 {
        s.insert_post(&make_post(&id(&format!("p{i}")), &pk("a"), 1000))
            .await
            .unwrap();
    }
    s.insert_post(&make_post(&id("other"), &pk("b"), 1000))
        .await
        .unwrap();

    let page1 = s
        .get_posts_by_author(&pk("a"), 3, None, None)
        .await
        .unwrap();
    assert_eq!(ids(&page1), vec![id("p4"), id("p3"), id("p2")]);
    let last = page1.last().unwrap();
    let page2 = s
        .get_posts_by_author(&pk("a"), 3, Some((last.timestamp, Some(&last.id))), None)
        .await
        .unwrap();
    assert_eq!(ids(&page2), vec![id("p1"), id("p0")]);
}

#[tokio::test]
async fn post_replies_cursor_returns_later_replies_in_ascending_order() {
    let s = test_storage().await;
    // Six replies: four share one timestamp.
    for (name, ts) in [
        ("r0", 1000),
        ("r1", 2000),
        ("r2", 2000),
        ("r3", 2000),
        ("r4", 2000),
        ("r5", 3000),
    ] {
        let mut reply = make_post(&id(name), &pk("b"), ts);
        reply.reply_to = Some(id("parent"));
        s.insert_post(&reply).await.unwrap();
    }

    let page1 = s.get_replies(&id("parent"), 3, None).await.unwrap();
    assert_eq!(ids(&page1), vec![id("r0"), id("r1"), id("r2")]);
    let last = page1.last().unwrap();
    let page2 = s
        .get_replies(&id("parent"), 3, Some((last.timestamp, Some(&last.id))))
        .await
        .unwrap();
    assert_eq!(ids(&page2), vec![id("r3"), id("r4"), id("r5")]);
    let last = page2.last().unwrap();
    let page3 = s
        .get_replies(&id("parent"), 3, Some((last.timestamp, Some(&last.id))))
        .await
        .unwrap();
    assert!(page3.is_empty());
}

#[tokio::test]
async fn post_delete_removes_rows_that_refer_to_the_post() {
    let s = test_storage().await;
    s.insert_post(&make_post(&id("p1"), &pk("a"), 1000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p2"), &pk("a"), 2000))
        .await
        .unwrap();
    for target in [id("p1"), id("p2")] {
        s.save_interaction(&make_interaction(
            &id(&format!("like_{}", &target.to_string()[..4])),
            &pk("liker"),
            &target,
            &pk("a"),
            3000,
        ))
        .await
        .unwrap();
        s.toggle_bookmark(&target).await.unwrap();
        s.insert_notification("like", &pk("liker"), Some(&target), None, 3000)
            .await
            .unwrap();
        s.insert_notification("reply", &pk("replier"), Some(&id("x")), Some(&target), 3000)
            .await
            .unwrap();
    }

    // Another author cannot delete the post or the rows that refer to it.
    assert!(!s.delete_post(&pk("b"), &id("p1"), &sig()).await.unwrap());
    assert!(s.get_post_by_id(&id("p1")).await.unwrap().is_some());
    assert_eq!(
        s.get_post_counts(&pk("me"), &id("p1")).await.unwrap().likes,
        1
    );
    assert!(s.is_bookmarked(&id("p1")).await.unwrap());

    assert!(s.delete_post(&pk("a"), &id("p1"), &sig()).await.unwrap());
    assert!(s.get_post_by_id(&id("p1")).await.unwrap().is_none());
    assert_eq!(
        s.get_post_counts(&pk("me"), &id("p1")).await.unwrap().likes,
        0
    );
    assert!(!s.is_bookmarked(&id("p1")).await.unwrap());

    // Rows that refer to the other post are kept.
    assert_eq!(
        s.get_post_counts(&pk("me"), &id("p2")).await.unwrap().likes,
        1
    );
    assert!(s.is_bookmarked(&id("p2")).await.unwrap());
    let notifications = s.get_notifications(10, None).await.unwrap();
    assert_eq!(notifications.len(), 2);
    assert!(
        notifications
            .iter()
            .all(|n| n.target_post_id == Some(id("p2")) || n.post_id == Some(id("p2")))
    );
}

#[tokio::test]
async fn post_repost_is_distinct_from_quote() {
    let s = test_storage().await;
    s.insert_post(&make_post(&id("target"), &pk("b"), 1000))
        .await
        .unwrap();

    // A quote: `quote_of` with text.
    let mut quote = make_post(&id("quote"), &pk("me"), 2000);
    quote.quote_of = Some(id("target"));
    s.insert_post(&quote).await.unwrap();

    assert!(!s.has_repost(&pk("me"), &id("target")).await.unwrap());
    let counts = s.get_post_counts(&pk("me"), &id("target")).await.unwrap();
    assert_eq!(counts.reposts, 1);
    assert!(!counts.reposted_by_me);
    assert!(
        s.delete_repost_by_target(&pk("me"), &id("target"), |_| sig())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(s.get_post_by_id(&id("quote")).await.unwrap().is_some());

    // A quote with media and no text is not a repost either.
    let mut media_quote = make_post(&id("media_quote"), &pk("me"), 2500);
    media_quote.content = String::new();
    media_quote.quote_of = Some(id("target"));
    media_quote.media = vec![MediaAttachment {
        hash: BlobHash::from([2; 32]),
        ticket: "t".into(),
        mime_type: "image/png".into(),
        filename: "a.png".into(),
        size: 1,
        poster: None,
    }];
    s.insert_post(&media_quote).await.unwrap();
    assert!(!s.has_repost(&pk("me"), &id("target")).await.unwrap());

    // Two reposts of the same target (for example from two devices).
    for (name, ts) in [("repost1", 3000), ("repost2", 4000)] {
        let mut repost = make_post(&id(name), &pk("me"), ts);
        repost.content = String::new();
        repost.quote_of = Some(id("target"));
        s.insert_post(&repost).await.unwrap();
    }
    assert!(s.has_repost(&pk("me"), &id("target")).await.unwrap());
    assert!(
        !s.has_repost(&pk("someone_else"), &id("target"))
            .await
            .unwrap()
    );
    assert!(
        s.get_post_counts(&pk("me"), &id("target"))
            .await
            .unwrap()
            .reposted_by_me
    );

    let mut deleted = s
        .delete_repost_by_target(&pk("me"), &id("target"), |_| sig())
        .await
        .unwrap();
    deleted.sort();
    assert_eq!(deleted, vec![id("repost1"), id("repost2")]);
    assert!(!s.has_repost(&pk("me"), &id("target")).await.unwrap());
    assert!(s.get_post_by_id(&id("quote")).await.unwrap().is_some());
    assert!(
        s.get_post_by_id(&id("media_quote"))
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn post_get_by_id_is_deterministic_when_authors_share_an_id() {
    let s = test_storage().await;
    s.insert_post(&make_post(&id("shared"), &pk("b"), 1000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("shared"), &pk("a"), 2000))
        .await
        .unwrap();

    let post = s.get_post_by_id(&id("shared")).await.unwrap().unwrap();
    assert_eq!(post.author, pk("a"));

    // A delete by one author keeps the other author's row.
    assert!(
        s.delete_post(&pk("a"), &id("shared"), &sig())
            .await
            .unwrap()
    );
    let post = s.get_post_by_id(&id("shared")).await.unwrap().unwrap();
    assert_eq!(post.author, pk("b"));
}

#[tokio::test]
async fn post_page_size_is_capped() {
    let s = test_storage().await;
    for i in 0..MAX_PAGE_SIZE + 5 {
        s.insert_post(&make_post(&id(&format!("p{i:04}")), &pk("a"), i as u64))
            .await
            .unwrap();
    }
    // `usize::MAX as i64` is -1, which SQLite reads as "no limit".
    let page = s
        .get_posts_by_author(&pk("a"), usize::MAX, None, None)
        .await
        .unwrap();
    assert_eq!(page.len(), MAX_PAGE_SIZE);
}

#[tokio::test]
async fn post_ids_by_author_order_equal_timestamps_by_id() {
    let s = test_storage().await;
    for name in ["c", "a", "d", "b"] {
        s.insert_post(&make_post(&id(name), &pk("author"), 1000))
            .await
            .unwrap();
    }
    assert_eq!(
        s.get_post_ids_by_author(&pk("author")).await.unwrap(),
        vec![id("a"), id("b"), id("c"), id("d")]
    );
}

#[tokio::test]
async fn post_delete_by_author_keeps_interactions_and_other_authors() {
    let s = test_storage().await;
    s.insert_post(&make_post(&id("p1"), &pk("a"), 1000))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p2"), &pk("b"), 1000))
        .await
        .unwrap();
    s.save_interaction(&make_interaction(
        &id("i1"),
        &pk("me"),
        &id("p1"),
        &pk("a"),
        2000,
    ))
    .await
    .unwrap();
    s.insert_notification("mention", &pk("a"), None, Some(&id("p1")), 2000)
        .await
        .unwrap();
    s.insert_notification("mention", &pk("b"), None, Some(&id("p2")), 2000)
        .await
        .unwrap();

    assert_eq!(s.delete_author_content(&pk("a")).await.unwrap(), 1);
    assert!(s.get_post_by_id(&id("p2")).await.unwrap().is_some());
    assert_eq!(s.count_interactions_by_author(&pk("me")).await.unwrap(), 1);
    let notifications = s.get_notifications(10, None).await.unwrap();
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0].post_id, Some(id("p2")));
}

// ── Social (follows/followers) ────────────────────────────────────────────────

#[tokio::test]
async fn social_follow_and_unfollow() {
    let s = test_storage().await;
    let entry = SocialGraphEntry {
        pubkey: pk("peer_a"),
        followed_at: 1000,
        first_seen: 0,
        last_seen: 0,
        is_online: false,
    };
    s.follow(&pk("me"), &entry).await.unwrap();

    assert!(s.is_following(&pk("me"), &pk("peer_a")).await.unwrap());
    let follows = s.get_follows(&pk("me")).await.unwrap();
    assert_eq!(follows.len(), 1);
    assert_eq!(follows[0].pubkey, pk("peer_a"));

    s.unfollow(&pk("me"), &pk("peer_a")).await.unwrap();
    assert!(!s.is_following(&pk("me"), &pk("peer_a")).await.unwrap());
    assert!(s.get_follows(&pk("me")).await.unwrap().is_empty());
}

#[tokio::test]
async fn social_refollow_after_unfollow() {
    let s = test_storage().await;
    let entry = SocialGraphEntry {
        pubkey: pk("peer_a"),
        followed_at: 1000,
        first_seen: 0,
        last_seen: 0,
        is_online: false,
    };
    s.follow(&pk("me"), &entry).await.unwrap();
    s.unfollow(&pk("me"), &pk("peer_a")).await.unwrap();
    assert!(!s.is_following(&pk("me"), &pk("peer_a")).await.unwrap());

    // Re-follow
    s.follow(&pk("me"), &entry).await.unwrap();
    assert!(s.is_following(&pk("me"), &pk("peer_a")).await.unwrap());
}

#[tokio::test]
async fn social_followers() {
    let s = test_storage().await;
    let is_new = s.upsert_follower(&pk("me"), &pk("f1"), 1000).await.unwrap();
    assert!(is_new);

    let is_new2 = s.upsert_follower(&pk("me"), &pk("f1"), 2000).await.unwrap();
    assert!(!is_new2); // already exists

    assert!(s.is_follower(&pk("me"), &pk("f1")).await.unwrap());
    assert!(!s.is_follower(&pk("me"), &pk("nobody")).await.unwrap());

    let followers = s.get_followers(&pk("me")).await.unwrap();
    assert_eq!(followers.len(), 1);
    assert!(followers[0].is_online);
    assert_eq!(followers[0].last_seen, 2000);

    assert!(s.set_follower_offline(&pk("me"), &pk("f1")).await.unwrap());
    assert!(!s.set_follower_offline(&pk("me"), &pk("f1")).await.unwrap());
    let followers = s.get_followers(&pk("me")).await.unwrap();
    assert!(!followers[0].is_online);
}

#[tokio::test]
async fn followers_come_online_only_as_neighbors() {
    let s = test_storage().await;
    let me = pk("me");
    let online = || async {
        s.get_followers(&me)
            .await
            .unwrap()
            .into_iter()
            .filter(|f| f.is_online)
            .map(|f| f.pubkey)
            .collect::<Vec<_>>()
    };

    // Approving a request records an offline follower.
    s.record_follow_request(&pk("a"), 1, 1000, 9000)
        .await
        .unwrap();
    assert!(s.approve_follow_request(&me, &pk("a"), 1000).await.unwrap());
    s.approve_follower_directly(&me, &pk("b"), 1, 1000, 9000)
        .await
        .unwrap();
    assert_eq!(s.get_followers(&me).await.unwrap().len(), 2);
    assert!(online().await.is_empty());

    // A neighbor marks a recorded follower online; an approval then keeps that state
    // and the time it was seen.
    assert_eq!(
        s.set_follower_online(&me, &pk("b"), 2000).await.unwrap(),
        Some(true)
    );
    assert_eq!(
        s.set_follower_online(&me, &pk("b"), 2500).await.unwrap(),
        Some(false)
    );
    assert_eq!(
        s.set_follower_online(&me, &pk("stranger"), 2000)
            .await
            .unwrap(),
        None
    );
    s.approve_follower_directly(&me, &pk("b"), 2, 3000, 9000)
        .await
        .unwrap();
    let b = s
        .get_followers(&me)
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.pubkey == pk("b"))
        .unwrap();
    assert!(b.is_online);
    assert_eq!(b.last_seen, 2500);
    s.upsert_follower(&me, &pk("c"), 2000).await.unwrap();
    s.upsert_follower(&pk("other"), &pk("d"), 2000)
        .await
        .unwrap();

    // Every follower of `me` goes offline at once, as when the own feed topic closes.
    let mut changed = s.set_followers_offline(&me).await.unwrap();
    changed.sort();
    let mut expected = vec![pk("b"), pk("c")];
    expected.sort();
    assert_eq!(changed, expected);
    assert!(online().await.is_empty());
    assert!(s.set_followers_offline(&me).await.unwrap().is_empty());
    assert!(s.get_followers(&pk("other")).await.unwrap()[0].is_online);
}

#[tokio::test]
async fn social_mutual() {
    let s = test_storage().await;
    let entry = SocialGraphEntry {
        pubkey: pk("peer"),
        followed_at: 1000,
        first_seen: 0,
        last_seen: 0,
        is_online: false,
    };
    s.follow(&pk("me"), &entry).await.unwrap();
    assert!(!s.is_mutual(&pk("me"), &pk("peer")).await.unwrap()); // not an approved follower yet

    // A follower row alone (for example from the gossip topic) does not make a mutual.
    s.upsert_follower(&pk("me"), &pk("peer"), 2000)
        .await
        .unwrap();
    assert!(!s.is_mutual(&pk("me"), &pk("peer")).await.unwrap());

    s.record_follow_request(&pk("peer"), 1, 2000, 9000)
        .await
        .unwrap();
    assert!(
        s.approve_follow_request(&pk("me"), &pk("peer"), 2000)
            .await
            .unwrap()
    );
    assert!(s.is_mutual(&pk("me"), &pk("peer")).await.unwrap());

    // Unfollowing ends it even though the follow request stays approved.
    assert!(s.unfollow(&pk("me"), &pk("peer")).await.unwrap());
    assert!(!s.is_mutual(&pk("me"), &pk("peer")).await.unwrap());
}

#[tokio::test]
async fn social_visibility_defaults_to_public() {
    let s = test_storage().await;
    let vis = s.get_visibility(&pk("nonexistent")).await.unwrap();
    assert_eq!(vis, Visibility::Public);
}

#[tokio::test]
async fn social_visibility_from_profile() {
    let s = test_storage().await;
    let mut profile = make_profile("User");
    profile.visibility = Visibility::Listed;
    s.save_profile(&pk("pk_listed"), &profile).await.unwrap();

    let vis = s.get_visibility(&pk("pk_listed")).await.unwrap();
    assert_eq!(vis, Visibility::Listed);
}

#[tokio::test]
async fn social_visibility_invalid_value_is_error() {
    let s = test_storage().await;
    s.save_profile(&pk("pk"), &make_profile("User"))
        .await
        .unwrap();
    sqlx::query("UPDATE profiles SET visibility='friends' WHERE pubkey=?1")
        .bind(pk("pk"))
        .execute(&s.pool)
        .await
        .unwrap();
    assert!(s.get_visibility(&pk("pk")).await.is_err());
}

#[tokio::test]
async fn social_unfollow_reports_whether_a_follow_existed() {
    let s = test_storage().await;
    assert!(!s.unfollow(&pk("me"), &pk("stranger")).await.unwrap());

    let entry = SocialGraphEntry {
        pubkey: pk("peer_a"),
        followed_at: 1000,
        first_seen: 0,
        last_seen: 0,
        is_online: false,
    };
    s.follow(&pk("me"), &entry).await.unwrap();
    assert!(s.unfollow(&pk("me"), &pk("peer_a")).await.unwrap());
    assert!(!s.unfollow(&pk("me"), &pk("peer_a")).await.unwrap());
}

fn remote_entry(pubkey: &Pubkey, ts: u64) -> SocialGraphEntry {
    SocialGraphEntry {
        pubkey: pubkey.clone(),
        followed_at: ts,
        first_seen: ts,
        last_seen: ts,
        is_online: true,
    }
}

#[tokio::test]
async fn social_remote_lists_do_not_change_local_relationships() {
    let s = test_storage().await;
    let me = seeded_pk(1);
    let remote = seeded_pk(2);
    let other = seeded_pk(3);

    // The lists of the remote user contain the local user as followee and as follower,
    // and a third user as followee.
    s.cache_remote_list(
        &remote,
        RemoteListKind::Follows,
        &[remote_entry(&me, 10), remote_entry(&other, 20)],
        false,
    )
    .await
    .unwrap();
    s.cache_remote_list(
        &remote,
        RemoteListKind::Followers,
        &[remote_entry(&me, 30)],
        false,
    )
    .await
    .unwrap();

    assert!(!s.is_follower(&me, &remote).await.unwrap());
    assert!(!s.is_following(&me, &remote).await.unwrap());
    assert!(!s.is_mutual(&me, &remote).await.unwrap());
    assert!(s.get_follows(&me).await.unwrap().is_empty());
    assert!(s.get_followers(&me).await.unwrap().is_empty());
    assert!(s.get_follows(&remote).await.unwrap().is_empty());

    let follows = s
        .get_cached_remote_list(&remote, RemoteListKind::Follows)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(follows.entries.len(), 2);
    assert_eq!(follows.entries[0].pubkey, other); // followed_at DESC
    assert!(!follows.hidden);
    assert!(follows.fetched_at.is_some());
    let followers = s
        .get_cached_remote_list(&remote, RemoteListKind::Followers)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(followers.entries.len(), 1);
}

#[tokio::test]
async fn social_remote_list_refetch_keeps_local_follow_and_follower() {
    let s = test_storage().await;
    let me = seeded_pk(1);
    let remote = seeded_pk(2);

    s.follow(&me, &remote_entry(&remote, 100)).await.unwrap();
    s.upsert_follower(&me, &remote, 200).await.unwrap();

    // Two fetches of both lists, the second one without the local user.
    for entries in [vec![remote_entry(&me, 10)], vec![]] {
        s.cache_remote_list(&remote, RemoteListKind::Follows, &entries, false)
            .await
            .unwrap();
        s.cache_remote_list(&remote, RemoteListKind::Followers, &entries, false)
            .await
            .unwrap();
    }

    assert!(s.is_following(&me, &remote).await.unwrap());
    assert!(s.is_follower(&me, &remote).await.unwrap());
    assert_eq!(s.get_followers(&me).await.unwrap().len(), 1);
    let cached = s
        .get_cached_remote_list(&remote, RemoteListKind::Follows)
        .await
        .unwrap()
        .unwrap();
    assert!(cached.entries.is_empty());
}

#[tokio::test]
async fn social_remote_list_is_absent_before_fetch() {
    let s = test_storage().await;
    let remote = seeded_pk(2);
    assert!(
        s.get_cached_remote_list(&remote, RemoteListKind::Follows)
            .await
            .unwrap()
            .is_none()
    );

    s.cache_remote_list(
        &remote,
        RemoteListKind::Follows,
        &[remote_entry(&seeded_pk(3), 2)],
        true,
    )
    .await
    .unwrap();
    let cached = s
        .get_cached_remote_list(&remote, RemoteListKind::Follows)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cached.entries.len(), 1);
    assert!(cached.hidden);
    // The follower list of the same user was not fetched.
    assert!(
        s.get_cached_remote_list(&remote, RemoteListKind::Followers)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn social_push_recipients_follow_visibility() {
    let s = test_storage().await;
    for requester in ["approved_followed", "approved_only", "pending", "blocked"] {
        s.record_follow_request(&pk(requester), 1, 1000, 9000)
            .await
            .unwrap();
    }
    for requester in ["approved_followed", "approved_only", "blocked"] {
        assert!(
            s.approve_follow_request(&pk("me"), &pk(requester), 1000)
                .await
                .unwrap()
        );
    }
    s.block_user(&pk("blocked")).await.unwrap();
    let entry = SocialGraphEntry {
        pubkey: pk("approved_followed"),
        followed_at: 1000,
        first_seen: 0,
        last_seen: 0,
        is_online: false,
    };
    s.follow(&pk("me"), &entry).await.unwrap();
    // A follower recorded from the gossip topic without an approved request.
    s.upsert_follower(&pk("me"), &pk("gossip_follower"), 1000)
        .await
        .unwrap();

    assert!(
        s.get_push_recipients(&pk("me"), Visibility::Public)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        s.get_push_recipients(&pk("me"), Visibility::Listed)
            .await
            .unwrap(),
        vec![pk("approved_followed"), pk("approved_only")]
    );
    assert_eq!(
        s.get_push_recipients(&pk("me"), Visibility::Private)
            .await
            .unwrap(),
        vec![pk("approved_followed")]
    );
}

// ── Interactions ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn interaction_save_and_delete() {
    let s = test_storage().await;
    let i = make_interaction(&id("i1"), &pk("liker"), &id("p1"), &pk("author"), 1000);
    s.save_interaction(&i).await.unwrap();

    assert_eq!(
        s.count_interactions_by_author(&pk("liker")).await.unwrap(),
        1
    );
    assert!(s.delete_interaction(&id("i1"), &pk("liker")).await.unwrap());
    assert_eq!(
        s.count_interactions_by_author(&pk("liker")).await.unwrap(),
        0
    );
}

#[tokio::test]
async fn interaction_duplicate_ignored() {
    let s = test_storage().await;
    let i = make_interaction(&id("i1"), &pk("liker"), &id("p1"), &pk("author"), 1000);
    s.save_interaction(&i).await.unwrap();
    s.save_interaction(&i).await.unwrap(); // no error
    assert_eq!(
        s.count_interactions_by_author(&pk("liker")).await.unwrap(),
        1
    );
}

#[tokio::test]
async fn interaction_delete_by_target() {
    let s = test_storage().await;
    let i = make_interaction(&id("i1"), &pk("liker"), &id("p1"), &pk("author"), 1000);
    s.save_interaction(&i).await.unwrap();

    let deleted_id = s
        .delete_interaction_by_target(&pk("liker"), "Like", &id("p1"))
        .await
        .unwrap();
    assert_eq!(deleted_id, Some(id("i1")));
    assert_eq!(
        s.count_interactions_by_author(&pk("liker")).await.unwrap(),
        0
    );
}

#[tokio::test]
async fn interaction_post_counts() {
    let s = test_storage().await;

    // Create a target post
    s.insert_post(&make_post(&id("p1"), &pk("author_a"), 1000))
        .await
        .unwrap();

    // Likes from different users
    s.save_interaction(&make_interaction(
        &id("i1"),
        &pk("liker1"),
        &id("p1"),
        &pk("author_a"),
        2000,
    ))
    .await
    .unwrap();
    s.save_interaction(&make_interaction(
        &id("i2"),
        &pk("liker2"),
        &id("p1"),
        &pk("author_a"),
        3000,
    ))
    .await
    .unwrap();
    s.save_interaction(&make_interaction(
        &id("i3"),
        &pk("me"),
        &id("p1"),
        &pk("author_a"),
        4000,
    ))
    .await
    .unwrap();

    // A reply
    let mut reply = make_post(&id("r1"), &pk("replier"), 5000);
    reply.reply_to = Some(id("p1"));
    s.insert_post(&reply).await.unwrap();

    // A repost (quote)
    let mut repost = make_post(&id("q1"), &pk("quoter"), 6000);
    repost.quote_of = Some(id("p1"));
    s.insert_post(&repost).await.unwrap();

    let counts = s.get_post_counts(&pk("me"), &id("p1")).await.unwrap();
    assert_eq!(counts.likes, 3);
    assert_eq!(counts.replies, 1);
    assert_eq!(counts.reposts, 1);
    assert!(counts.liked_by_me);
    assert!(!counts.reposted_by_me);
}

#[tokio::test]
async fn interaction_newest_timestamp() {
    let s = test_storage().await;
    s.save_interaction(&make_interaction(
        &id("i1"),
        &pk("a"),
        &id("p1"),
        &pk("b"),
        1000,
    ))
    .await
    .unwrap();
    s.save_interaction(&make_interaction(
        &id("i2"),
        &pk("a"),
        &id("p2"),
        &pk("b"),
        5000,
    ))
    .await
    .unwrap();

    assert_eq!(
        s.newest_interaction_timestamp(&pk("a")).await.unwrap(),
        5000
    );
    assert_eq!(
        s.newest_interaction_timestamp(&pk("nobody")).await.unwrap(),
        0
    );
}

#[tokio::test]
async fn interaction_count_and_get_after() {
    let s = test_storage().await;
    s.save_interaction(&make_interaction(
        &id("i1"),
        &pk("a"),
        &id("p1"),
        &pk("b"),
        1000,
    ))
    .await
    .unwrap();
    s.save_interaction(&make_interaction(
        &id("i2"),
        &pk("a"),
        &id("p2"),
        &pk("b"),
        2000,
    ))
    .await
    .unwrap();
    s.save_interaction(&make_interaction(
        &id("i3"),
        &pk("a"),
        &id("p3"),
        &pk("b"),
        3000,
    ))
    .await
    .unwrap();

    assert_eq!(s.count_interactions_after(&pk("a"), 1500).await.unwrap(), 2);

    let after = s
        .get_interactions_after(&pk("a"), 1500, 10, None)
        .await
        .unwrap();
    assert_eq!(after.len(), 2);
    assert_eq!(after[0].id, id("i2")); // ASC
}

#[tokio::test]
async fn interaction_get_by_target() {
    let s = test_storage().await;
    assert!(
        s.get_interaction_by_target(&pk("liker"), "Like", &id("p1"))
            .await
            .unwrap()
            .is_none()
    );
    s.save_interaction(&make_interaction(
        &id("i1"),
        &pk("liker"),
        &id("p1"),
        &pk("author"),
        1000,
    ))
    .await
    .unwrap();
    // A second id for the same author and target is not stored.
    assert!(
        !s.save_interaction(&make_interaction(
            &id("i2"),
            &pk("liker"),
            &id("p1"),
            &pk("author"),
            2000
        ))
        .await
        .unwrap()
    );

    let stored = s
        .get_interaction_by_target(&pk("liker"), "Like", &id("p1"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.id, id("i1"));
    assert_eq!(stored.timestamp, 1000);
    assert!(
        s.get_interaction_by_target(&pk("other"), "Like", &id("p1"))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn interaction_delete_removes_like_notification() {
    let s = test_storage().await;
    for (name, liker) in [("i1", "liker1"), ("i2", "liker2"), ("i3", "liker3")] {
        s.save_interaction(&make_interaction(
            &id(name),
            &pk(liker),
            &id("p1"),
            &pk("me"),
            1000,
        ))
        .await
        .unwrap();
        s.insert_notification("like", &pk(liker), Some(&id("p1")), None, 1000)
            .await
            .unwrap();
    }
    s.insert_notification(
        "reply",
        &pk("liker1"),
        Some(&id("p1")),
        Some(&id("r1")),
        1000,
    )
    .await
    .unwrap();

    assert!(
        s.delete_interaction(&id("i1"), &pk("liker1"))
            .await
            .unwrap()
    );
    assert_eq!(
        s.delete_interaction_by_target(&pk("liker2"), "Like", &id("p1"))
            .await
            .unwrap(),
        Some(id("i2"))
    );
    // An id that belongs to another author deletes nothing.
    assert!(
        !s.delete_interaction(&id("i3"), &pk("liker1"))
            .await
            .unwrap()
    );

    let mut remaining: Vec<(String, Pubkey)> = s
        .get_notifications(10, None)
        .await
        .unwrap()
        .into_iter()
        .map(|n| (n.kind, n.actor))
        .collect();
    remaining.sort();
    assert_eq!(
        remaining,
        vec![
            ("like".to_string(), pk("liker3")),
            ("reply".to_string(), pk("liker1")),
        ]
    );
}

#[tokio::test]
async fn interaction_paged_orders_equal_timestamps_by_id() {
    let s = test_storage().await;
    for (name, target) in [("c", "p1"), ("a", "p2"), ("d", "p3"), ("b", "p4")] {
        s.save_interaction(&make_interaction(
            &id(name),
            &pk("liker"),
            &id(target),
            &pk("author"),
            1000,
        ))
        .await
        .unwrap();
    }
    s.save_interaction(&make_interaction(
        &id("e"),
        &pk("liker"),
        &id("p5"),
        &pk("author"),
        900,
    ))
    .await
    .unwrap();
    let page_ids = |page: &[Interaction]| page.iter().map(|i| i.id.clone()).collect::<Vec<_>>();
    let first = s
        .get_interactions_paged(&pk("liker"), 3, None)
        .await
        .unwrap();
    assert_eq!(page_ids(&first), vec![id("e"), id("a"), id("b")]);
    // The next page starts after the last interaction of the previous one, even within
    // equal timestamps.
    let cursor = first.last().map(|i| (i.timestamp, i.id.clone()));
    let second = s
        .get_interactions_paged(&pk("liker"), 3, cursor.as_ref())
        .await
        .unwrap();
    assert_eq!(page_ids(&second), vec![id("c"), id("d")]);
    let after = s
        .get_interactions_after(&pk("liker"), 999, 10, None)
        .await
        .unwrap();
    assert_eq!(page_ids(&after), vec![id("a"), id("b"), id("c"), id("d")]);
    let cursor = (1000, id("b"));
    let after = s
        .get_interactions_after(&pk("liker"), 999, 10, Some(&cursor))
        .await
        .unwrap();
    assert_eq!(page_ids(&after), vec![id("c"), id("d")]);
    // An interaction stored between two pages before the cursor does not shift the
    // next page.
    s.save_interaction(&make_interaction(
        &id("0"),
        &pk("liker"),
        &id("p6"),
        &pk("author"),
        950,
    ))
    .await
    .unwrap();
    let after = s
        .get_interactions_after(&pk("liker"), 0, 10, Some(&cursor))
        .await
        .unwrap();
    assert_eq!(page_ids(&after), vec![id("c"), id("d")]);
}

// ── Moderation (mute/block/bookmark) ─────────────────────────────────────────

#[tokio::test]
async fn moderation_mute_unmute() {
    let s = test_storage().await;
    assert!(!s.is_muted(&pk("bad_user")).await.unwrap());

    s.mute_user(&pk("bad_user")).await.unwrap();
    assert!(s.is_muted(&pk("bad_user")).await.unwrap());
    assert_eq!(s.get_muted_pubkeys().await.unwrap(), vec![pk("bad_user")]);

    s.unmute_user(&pk("bad_user")).await.unwrap();
    assert!(!s.is_muted(&pk("bad_user")).await.unwrap());
    assert!(s.get_muted_pubkeys().await.unwrap().is_empty());
}

#[tokio::test]
async fn moderation_block_unblock() {
    let s = test_storage().await;
    assert!(!s.is_blocked(&pk("bad_user")).await.unwrap());

    s.block_user(&pk("bad_user")).await.unwrap();
    assert!(s.is_blocked(&pk("bad_user")).await.unwrap());
    assert_eq!(s.get_blocked_pubkeys().await.unwrap(), vec![pk("bad_user")]);

    s.unblock_user(&pk("bad_user")).await.unwrap();
    assert!(!s.is_blocked(&pk("bad_user")).await.unwrap());
}

#[tokio::test]
async fn moderation_is_hidden() {
    let s = test_storage().await;
    assert!(!s.is_hidden(&pk("user")).await.unwrap());

    s.mute_user(&pk("user")).await.unwrap();
    assert!(s.is_hidden(&pk("user")).await.unwrap());

    s.unmute_user(&pk("user")).await.unwrap();
    assert!(!s.is_hidden(&pk("user")).await.unwrap());

    s.block_user(&pk("user")).await.unwrap();
    assert!(s.is_hidden(&pk("user")).await.unwrap());
}

#[tokio::test]
async fn moderation_remute_after_unmute() {
    let s = test_storage().await;
    s.mute_user(&pk("user")).await.unwrap();
    s.unmute_user(&pk("user")).await.unwrap();
    s.mute_user(&pk("user")).await.unwrap();
    assert!(s.is_muted(&pk("user")).await.unwrap());
}

#[tokio::test]
async fn moderation_bookmark_toggle() {
    let s = test_storage().await;
    assert!(!s.is_bookmarked(&id("p1")).await.unwrap());

    let is_now = s.toggle_bookmark(&id("p1")).await.unwrap();
    assert!(is_now);
    assert!(s.is_bookmarked(&id("p1")).await.unwrap());

    let is_now = s.toggle_bookmark(&id("p1")).await.unwrap();
    assert!(!is_now);
    assert!(!s.is_bookmarked(&id("p1")).await.unwrap());
}

// ── Notifications ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn notification_insert_and_get() {
    let s = test_storage().await;
    s.insert_notification("like", &pk("actor_a"), Some(&id("p1")), None, 1000)
        .await
        .unwrap();
    s.insert_notification(
        "reply",
        &pk("actor_b"),
        Some(&id("p1")),
        Some(&id("r1")),
        2000,
    )
    .await
    .unwrap();

    let notifications = s.get_notifications(10, None).await.unwrap();
    assert_eq!(notifications.len(), 2);
    assert_eq!(notifications[0].kind, "reply"); // DESC order
    assert!(!notifications[0].read);
}

#[tokio::test]
async fn notification_deduplication() {
    let s = test_storage().await;
    // Same inputs produce same hash-based ID
    s.insert_notification("like", &pk("actor"), Some(&id("p1")), None, 1000)
        .await
        .unwrap();
    s.insert_notification("like", &pk("actor"), Some(&id("p1")), None, 1000)
        .await
        .unwrap();
    assert_eq!(s.get_unread_notification_count().await.unwrap(), 1);
}

#[tokio::test]
async fn notification_mark_read() {
    let s = test_storage().await;
    s.insert_notification("like", &pk("a"), Some(&id("p1")), None, 1000)
        .await
        .unwrap();
    s.insert_notification("reply", &pk("b"), Some(&id("p1")), Some(&id("r1")), 2000)
        .await
        .unwrap();

    assert_eq!(s.get_unread_notification_count().await.unwrap(), 2);
    s.mark_notifications_read().await.unwrap();
    assert_eq!(s.get_unread_notification_count().await.unwrap(), 0);

    let notifications = s.get_notifications(10, None).await.unwrap();
    assert!(notifications.iter().all(|n| n.read));
}

#[tokio::test]
async fn notification_excludes_muted_and_blocked() {
    let s = test_storage().await;
    s.insert_notification("like", &pk("good_actor"), Some(&id("p1")), None, 1000)
        .await
        .unwrap();
    s.insert_notification("like", &pk("muted_actor"), Some(&id("p2")), None, 2000)
        .await
        .unwrap();
    s.insert_notification("like", &pk("blocked_actor"), Some(&id("p3")), None, 3000)
        .await
        .unwrap();

    s.mute_user(&pk("muted_actor")).await.unwrap();
    s.block_user(&pk("blocked_actor")).await.unwrap();

    let notifications = s.get_notifications(10, None).await.unwrap();
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0].actor, pk("good_actor"));
}

#[tokio::test]
async fn notification_cursor_pagination() {
    let s = test_storage().await;
    for i in 1..=5 {
        s.insert_notification(
            "like",
            &pk(&format!("actor_{i}")),
            Some(&id(&format!("p{i}"))),
            None,
            i * 1000,
        )
        .await
        .unwrap();
    }

    let page1 = s.get_notifications(2, None).await.unwrap();
    assert_eq!(page1.len(), 2);

    let last = page1.last().unwrap();
    let page2 = s
        .get_notifications(2, Some((last.timestamp, Some(&last.id))))
        .await
        .unwrap();
    assert_eq!(page2.len(), 2);
    assert!(page2[0].timestamp < page1.last().unwrap().timestamp);
}

#[tokio::test]
async fn notification_cursor_returns_every_row_with_equal_timestamps() {
    let s = test_storage().await;
    for i in 0..5 {
        s.insert_notification(
            "like",
            &pk(&format!("actor_{i}")),
            Some(&id("p1")),
            None,
            1000,
        )
        .await
        .unwrap();
    }

    let mut seen = std::collections::HashSet::new();
    let mut cursor: Option<(u64, Id)> = None;
    loop {
        let before = cursor.as_ref().map(|(ts, id)| (*ts, Some(id)));
        let page = s.get_notifications(2, before).await.unwrap();
        let Some(last) = page.last() else { break };
        cursor = Some((last.timestamp, last.id.clone()));
        for n in &page {
            assert!(seen.insert(n.actor.clone()), "row returned twice");
        }
    }
    assert_eq!(seen.len(), 5);
}

#[tokio::test]
async fn notification_table_keeps_newest_rows_up_to_the_cap() {
    let s = test_storage().await;
    let cap = super::notifications::MAX_NOTIFICATIONS as u64;
    for i in 0..cap + 3 {
        s.insert_notification(
            "like",
            &pk(&format!("actor_{i}")),
            Some(&id("p1")),
            None,
            1000 + i,
        )
        .await
        .unwrap();
    }
    assert_eq!(s.get_unread_notification_count().await.unwrap() as u64, cap);

    let newest = s.get_notifications(1, None).await.unwrap();
    assert_eq!(newest[0].actor, pk(&format!("actor_{}", cap + 2)));
    // The three oldest rows were deleted.
    let oldest: i64 = sqlx::query_scalar("SELECT MIN(timestamp) FROM notifications")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    assert_eq!(oldest, 1003);
}

// ── Messaging (DMs) ──────────────────────────────────────────────────────────

#[tokio::test]
async fn messaging_conversation_id_is_symmetric() {
    let id1 = Storage::conversation_id(&pk("alice"), &pk("bob"));
    let id2 = Storage::conversation_id(&pk("bob"), &pk("alice"));
    assert_eq!(id1, id2);
}

#[tokio::test]
async fn messaging_conversation_id_differs_per_peer_pair() {
    let ab = Storage::conversation_id(&pk("a"), &pk("b"));
    assert_ne!(ab, Storage::conversation_id(&pk("a"), &pk("c")));
    // The two keys are hashed with a separator, so ("a", "bc") and ("ab", "c") differ.
    assert_ne!(
        Storage::conversation_id(&pk("a"), &pk("bc")),
        Storage::conversation_id(&pk("ab"), &pk("c"))
    );
    assert_eq!(ab.len(), 64);
    assert!(ab.bytes().all(|b| b.is_ascii_hexdigit()));
}

/// Store an outgoing message from "me" with an outbox entry that is due at `next_attempt_at`.
async fn send_message(
    s: &Storage,
    id: &Id,
    to: &Pubkey,
    content: &str,
    ts: u64,
    next_attempt_at: u64,
) {
    let conv_id = Storage::conversation_id(&pk("me"), to);
    let msg = make_stored_message(id, &conv_id, &pk("me"), to, content, ts);
    s.insert_outgoing_dm(
        &msg,
        content,
        &format!(r#"{{"payload":"{id}"}}"#),
        next_attempt_at,
    )
    .await
    .unwrap();
}

/// Store a message received from `from`. Returns whether the message was inserted.
async fn receive_message(s: &Storage, id: &Id, from: &Pubkey, content: &str, ts: u64) -> bool {
    let conv_id = Storage::conversation_id(&pk("me"), from);
    let msg = make_stored_message(id, &conv_id, from, &pk("me"), content, ts);
    s.receive_dm_message(from, &msg, content).await.unwrap() == ReceivedDm::Stored
}

#[tokio::test]
async fn messaging_send_and_get_conversations() {
    let s = test_storage().await;
    send_message(&s, &id("m1"), &pk("bob"), "hello!", 1000, 0).await;
    send_message(&s, &id("m2"), &pk("carol"), "hey!", 2000, 0).await;

    let convos = s.get_conversations().await.unwrap();
    assert_eq!(convos.len(), 2);
    assert_eq!(convos[0].peer_pubkey, pk("carol")); // newest first
    assert_eq!(convos[0].last_message_preview, "hey!");
}

#[tokio::test]
async fn messaging_send_updates_preview() {
    let s = test_storage().await;
    send_message(&s, &id("m1"), &pk("bob"), "first message", 1000, 0).await;
    send_message(&s, &id("m2"), &pk("bob"), "second message", 2000, 0).await;

    let convos = s.get_conversations().await.unwrap();
    assert_eq!(convos.len(), 1);
    assert_eq!(convos[0].last_message_preview, "second message");
    assert_eq!(convos[0].last_message_at, 2000);
    assert_eq!(convos[0].unread_count, 0);
}

#[tokio::test]
async fn messaging_insert_and_get_messages() {
    let s = test_storage().await;
    let conv_id = Storage::conversation_id(&pk("me"), &pk("bob"));
    send_message(&s, &id("m1"), &pk("bob"), "hello", 1000, 0).await;

    let messages = s.get_dm_messages(&conv_id, 50, None, None).await.unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].content, "hello");
    assert!(!messages[0].read);
    assert!(!messages[0].delivered);
}

#[tokio::test]
async fn messaging_mark_delivered_and_read() {
    let s = test_storage().await;
    let conv_id = Storage::conversation_id(&pk("me"), &pk("bob"));
    send_message(&s, &id("m1"), &pk("bob"), "hello", 1000, 0).await;

    assert!(
        s.mark_dm_delivered(&conv_id, &pk("me"), &id("m1"))
            .await
            .unwrap()
    );
    let messages = s.get_dm_messages(&conv_id, 50, None, None).await.unwrap();
    assert!(messages[0].delivered);
    assert!(!messages[0].read);

    assert!(
        s.mark_dm_read_up_to(&conv_id, &pk("me"), &id("m1"))
            .await
            .unwrap()
    );
    let messages = s.get_dm_messages(&conv_id, 50, None, None).await.unwrap();
    assert!(messages[0].read);
}

#[tokio::test]
async fn read_receipt_covers_every_earlier_own_message() {
    let s = test_storage().await;
    let conv_id = Storage::conversation_id(&pk("me"), &pk("bob"));
    send_message(&s, &id("m1"), &pk("bob"), "one", 1000, 0).await;
    send_message(&s, &id("m2"), &pk("bob"), "two", 2000, 0).await;
    send_message(&s, &id("m3"), &pk("bob"), "three", 3000, 0).await;
    assert!(receive_message(&s, &id("b1"), &pk("bob"), "from bob", 1500).await);

    assert!(
        s.mark_dm_read_up_to(&conv_id, &pk("me"), &id("m2"))
            .await
            .unwrap()
    );
    let messages = s.get_dm_messages(&conv_id, 50, None, None).await.unwrap();
    let read = |id: &Id| messages.iter().find(|m| m.id == id).unwrap().read;
    assert!(read(&id("m1")) && read(&id("m2")));
    assert!(!read(&id("m3")));
    // A message of the peer is not changed by a receipt for the local user's messages.
    assert!(!read(&id("b1")));
    // A receipt naming a message of another sender changes nothing.
    assert!(
        !s.mark_dm_read_up_to(&conv_id, &pk("me"), &id("b1"))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn messaging_unread_count() {
    let s = test_storage().await;
    send_message(&s, &id("m0"), &pk("bob"), "msg1", 1000, 0).await;
    assert_eq!(total_unread_count(&s).await, 0);

    // Simulate receiving: use receive_dm_message_atomically which increments unread
    assert!(receive_message(&s, &id("m1"), &pk("bob"), "hello", 2000).await);
    assert_eq!(total_unread_count(&s).await, 1);

    s.mark_conversation_read(&pk("bob"), &pk("me"))
        .await
        .unwrap();
    assert_eq!(total_unread_count(&s).await, 0);

    // The received message is read; the own message keeps its flag until a receipt.
    let conv_id = Storage::conversation_id(&pk("me"), &pk("bob"));
    let messages = s.get_dm_messages(&conv_id, 50, None, None).await.unwrap();
    let read = |id: &Id| messages.iter().find(|m| m.id == id).unwrap().read;
    assert!(read(&id("m1")));
    assert!(!read(&id("m0")));
}

#[tokio::test]
async fn messaging_outbox() {
    let s = test_storage().await;
    send_message(&s, &id("msg1"), &pk("peer_a"), "one", 1000, 0).await;
    send_message(&s, &id("msg2"), &pk("peer_b"), "two", 2000, 0).await;

    let entries = s.get_due_outbox_entries(5000, false, 10).await.unwrap();
    assert_eq!(
        entries,
        vec![(id("msg1"), pk("peer_a"), 0), (id("msg2"), pk("peer_b"), 0),]
    ); // oldest first
    assert_eq!(
        s.get_outbox_payload(&id("msg1")).await.unwrap().as_deref(),
        Some(format!(r#"{{"payload":"{}"}}"#, id("msg1")).as_str())
    );

    s.fail_queued_dm(&id("msg1"), &pk("me")).await.unwrap();
    assert!(s.get_outbox_payload(&id("msg1")).await.unwrap().is_none());
    assert_eq!(
        s.get_due_outbox_entries(5000, false, 10)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn messaging_message_pagination() {
    let s = test_storage().await;
    let conv_id = Storage::conversation_id(&pk("me"), &pk("bob"));
    for i in 1..=5 {
        send_message(
            &s,
            &id(&format!("m{i}")),
            &pk("bob"),
            &format!("msg {i}"),
            i * 1000,
            0,
        )
        .await;
    }

    let page1 = s.get_dm_messages(&conv_id, 2, None, None).await.unwrap();
    assert_eq!(page1.len(), 2);
    // Messages are returned in ASC order after reversal
    assert_eq!(page1[0].id, id("m4"));
    assert_eq!(page1[1].id, id("m5"));

    let page2 = s
        .get_dm_messages(&conv_id, 2, Some(page1[0].timestamp), None)
        .await
        .unwrap();
    assert_eq!(page2.len(), 2);
    assert_eq!(page2[0].id, id("m2"));
    assert_eq!(page2[1].id, id("m3"));
}

#[tokio::test]
async fn messaging_pagination_cursor_separates_equal_timestamps() {
    let s = test_storage().await;
    let conv_id = Storage::conversation_id(&pk("me"), &pk("bob"));
    // Five messages with the same timestamp, one older and one newer.
    send_message(&s, &id("old"), &pk("bob"), "old", 500, 0).await;
    for name in ["a", "b", "c", "d", "e"] {
        send_message(&s, &id(name), &pk("bob"), name, 1000, 0).await;
    }
    send_message(&s, &id("new"), &pk("bob"), "new", 2000, 0).await;

    let mut seen: Vec<Id> = Vec::new();
    let mut cursor: Option<(u64, Id)> = None;
    loop {
        let page = s
            .get_dm_messages(
                &conv_id,
                2,
                cursor.as_ref().map(|c| c.0),
                cursor.as_ref().map(|c| &c.1),
            )
            .await
            .unwrap();
        let Some(oldest) = page.first() else { break };
        cursor = Some((oldest.timestamp, oldest.id.clone()));
        // Each page is ascending; collect newest first.
        seen.extend(page.iter().rev().map(|m| m.id.clone()));
    }
    assert_eq!(seen, ["new", "e", "d", "c", "b", "a", "old"].map(id));

    // A timestamp-only cursor skips every message with that timestamp.
    let page = s
        .get_dm_messages(&conv_id, 10, Some(1000), None)
        .await
        .unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].id, id("old"));
}

#[tokio::test]
async fn messaging_duplicate_message_id_changes_nothing() {
    let s = test_storage().await;
    let conv_id = Storage::conversation_id(&pk("me"), &pk("bob"));
    assert!(receive_message(&s, &id("m1"), &pk("bob"), "original", 2000).await);

    // Same id again with other content and a later timestamp.
    let duplicate =
        make_stored_message(&id("m1"), &conv_id, &pk("bob"), &pk("me"), "replaced", 9000);
    let inserted = s
        .receive_dm_message(&pk("bob"), &duplicate, "replaced")
        .await
        .unwrap();
    assert_eq!(inserted, ReceivedDm::Duplicate);

    let convos = s.get_conversations().await.unwrap();
    assert_eq!(convos.len(), 1);
    assert_eq!(convos[0].unread_count, 1);
    assert_eq!(convos[0].last_message_preview, "original");
    assert_eq!(convos[0].last_message_at, 2000);
    let messages = s.get_dm_messages(&conv_id, 50, None, None).await.unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].content, "original");

    // An id that exists in another conversation creates no conversation row.
    let carol_conv = Storage::conversation_id(&pk("me"), &pk("carol"));
    let other = make_stored_message(
        &id("m1"),
        &carol_conv,
        &pk("carol"),
        &pk("me"),
        "mine now",
        9500,
    );
    assert_eq!(
        s.receive_dm_message(&pk("carol"), &other, "mine now")
            .await
            .unwrap(),
        ReceivedDm::Duplicate
    );
    assert_eq!(s.get_conversations().await.unwrap().len(), 1);
}

#[tokio::test]
async fn synced_messages_count_as_unread_only_if_incoming_and_unread() {
    let s = test_storage().await;
    let conv_id = Storage::conversation_id(&pk("me"), &pk("bob"));
    let incoming = make_stored_message(&id("m1"), &conv_id, &pk("bob"), &pk("me"), "in", 1000);
    let mut read_incoming =
        make_stored_message(&id("m2"), &conv_id, &pk("bob"), &pk("me"), "read", 2000);
    read_incoming.read = true;
    let outgoing = make_stored_message(&id("m3"), &conv_id, &pk("me"), &pk("bob"), "out", 3000);

    assert!(
        s.import_synced_dm(&pk("bob"), &incoming, true)
            .await
            .unwrap()
    );
    assert!(
        s.import_synced_dm(&pk("bob"), &read_incoming, true)
            .await
            .unwrap()
    );
    assert!(
        s.import_synced_dm(&pk("bob"), &outgoing, false)
            .await
            .unwrap()
    );
    // A known id is skipped.
    assert!(
        !s.import_synced_dm(&pk("bob"), &incoming, true)
            .await
            .unwrap()
    );

    let convos = s.get_conversations().await.unwrap();
    assert_eq!(convos.len(), 1);
    assert_eq!(convos[0].peer_pubkey, pk("bob"));
    assert_eq!(convos[0].unread_count, 1);
    assert_eq!(convos[0].last_message_preview, "out");
    assert_eq!(convos[0].last_message_at, 3000);
}

#[tokio::test]
async fn synced_copies_bring_delivery_and_read_state_to_stored_messages() {
    let s = test_storage().await;
    let (me, bob, carol) = (pk("me"), pk("bob"), pk("carol"));
    let conv = Storage::conversation_id(&me, &bob);
    let copy = |message: &str, from: &Pubkey, to: &Pubkey, ts: u64| {
        make_stored_message(&id(message), &conv, from, to, "x", ts)
    };
    // Own messages: m1 given up here, m2 still queued, m3 a copy another device sent
    // before its delivery. Two unread messages of bob, and a read one of carol.
    send_message(&s, &id("m1"), &bob, "one", 1000, 0).await;
    s.fail_queued_dm(&id("m1"), &me).await.unwrap();
    send_message(&s, &id("m2"), &bob, "two", 1100, 0).await;
    assert!(
        s.import_synced_dm(&bob, &copy("m3", &me, &bob, 2000), false)
            .await
            .unwrap()
    );
    assert!(receive_message(&s, &id("b1"), &bob, "hi", 1500).await);
    assert!(receive_message(&s, &id("b2"), &bob, "there", 2500).await);
    assert!(receive_message(&s, &id("c1"), &carol, "read", 3000).await);
    s.mark_conversation_read(&carol, &me).await.unwrap();

    // The undelivered own messages that are not failed and the newest unread message of
    // each conversation.
    assert_eq!(
        s.get_unsettled_dm_ids(&me, 0, 10).await.unwrap(),
        vec![id("b2"), id("m3"), id("m2")]
    );
    assert_eq!(
        s.get_unsettled_dm_ids(&me, 0, 1).await.unwrap(),
        vec![id("b2")]
    );

    // Copies delivered on the other device clear the failed state and the queue entry.
    for message in ["m1", "m2"] {
        let mut delivered = copy(message, &me, &bob, 1000);
        delivered.delivered = true;
        let merged = s.merge_synced_dm_flags(&delivered).await.unwrap();
        assert!(merged.delivered && !merged.read);
        assert!(s.get_outbox_payload(&id(message)).await.unwrap().is_none());
        // The same copy again changes nothing.
        assert_eq!(
            s.merge_synced_dm_flags(&delivered).await.unwrap(),
            Default::default()
        );
    }
    assert!(s.get_failed_dm_ids(&conv).await.unwrap().is_empty());

    // A copy that names another sender changes nothing.
    let mut forged = copy("m3", &bob, &me, 2000);
    (forged.delivered, forged.read) = (true, true);
    assert_eq!(
        s.merge_synced_dm_flags(&forged).await.unwrap(),
        Default::default()
    );

    // Bob's newest message read on the other device: the earlier one is read too, and
    // the conversation has no unread message left.
    let mut read = copy("b2", &bob, &me, 2500);
    read.read = true;
    let merged = s.merge_synced_dm_flags(&read).await.unwrap();
    assert!(merged.read && !merged.delivered);
    let unread = |convos: Vec<crate::types::ConversationMeta>| {
        convos
            .into_iter()
            .find(|c| c.peer_pubkey == bob)
            .map(|c| c.unread_count)
    };
    assert_eq!(unread(s.get_conversations().await.unwrap()), Some(0));

    // Own m3 read by bob, as a read receipt on the other device told: m3 and the own
    // messages before it are read.
    let mut read = copy("m3", &me, &bob, 2000);
    read.read = true;
    assert!(s.merge_synced_dm_flags(&read).await.unwrap().read);
    let messages = s.get_dm_messages(&conv, 10, None, None).await.unwrap();
    assert!(messages.iter().all(|m| m.read));
    assert!(s.get_unsettled_dm_ids(&me, 0, 10).await.unwrap().is_empty());
}

/// Messages that may never settle leave the unsettled set, so another device does not send
/// them at every sync for good: own messages the outbox gave up or sent before `since`,
/// unread messages sent before `since`, and the message requests of strangers.
#[tokio::test]
async fn messages_that_never_settle_are_not_unsettled() {
    let s = test_storage().await;
    let (me, bob, erin) = (pk("me"), pk("bob"), pk("erin"));
    follow(&s, &me, &erin).await;
    // Own messages to bob: one sent before `since`, one given up, one still queued.
    send_message(&s, &id("m_old"), &bob, "old", 1000, 0).await;
    send_message(&s, &id("m_failed"), &bob, "failed", 3000, 0).await;
    s.fail_queued_dm(&id("m_failed"), &me).await.unwrap();
    send_message(&s, &id("m_new"), &bob, "new", 3100, 0).await;
    // Unread: bob's message before `since`, a stranger's message request, and a message of
    // a followed user.
    assert!(receive_message(&s, &id("b_old"), &bob, "old", 1500).await);
    assert!(receive_message(&s, &id("d1"), &pk("dave"), "request", 4000).await);
    assert!(receive_message(&s, &id("e1"), &erin, "hi", 3500).await);

    assert_eq!(
        s.get_unsettled_dm_ids(&me, 2000, 10).await.unwrap(),
        vec![id("e1"), id("m_new")]
    );
    // Writing to the stranger makes the conversation an ordinary one.
    send_message(&s, &id("m_dave"), &pk("dave"), "reply", 4100, 0).await;
    assert_eq!(
        s.get_unsettled_dm_ids(&me, 2000, 10).await.unwrap(),
        vec![id("m_dave"), id("d1"), id("e1"), id("m_new")]
    );
}

#[tokio::test]
async fn a_deleted_conversation_is_gone_and_its_messages_are_not_imported_again() {
    let s = test_storage().await;
    let me = pk("me");
    let bob_conv = Storage::conversation_id(&me, &pk("bob"));
    assert!(receive_message(&s, &id("m1"), &pk("bob"), "hi", 1000).await);
    send_message(&s, &id("m2"), &pk("bob"), "queued", 2000, 0).await;
    assert!(receive_message(&s, &id("c1"), &pk("carol"), "other", 1500).await);

    assert_eq!(s.delete_conversation(&me, &pk("bob")).await.unwrap(), 2);
    let convos = s.get_conversations().await.unwrap();
    assert_eq!(convos.len(), 1);
    assert_eq!(convos[0].peer_pubkey, pk("carol"));
    assert!(s.get_outbox_payload(&id("m2")).await.unwrap().is_none());
    assert_eq!(
        s.get_dm_deletions(10).await.unwrap(),
        vec![DmDeletion {
            peer: pk("bob"),
            through: 2000
        }]
    );

    // A deleted message is not stored again from another device; a later one is.
    let old = make_stored_message(&id("m1"), &bob_conv, &pk("bob"), &me, "hi", 1000);
    assert!(!s.import_synced_dm(&pk("bob"), &old, true).await.unwrap());
    let later = make_stored_message(&id("m3"), &bob_conv, &pk("bob"), &me, "later", 3000);
    assert!(s.import_synced_dm(&pk("bob"), &later, true).await.unwrap());
    // A message sent live after the deletion starts the conversation again too.
    assert!(receive_message(&s, &id("m4"), &pk("bob"), "live", 4000).await);

    // An older deletion from another device changes nothing; a newer one deletes up to
    // its time, and the conversation follows the message left.
    let deletion = |through| DmDeletion {
        peer: pk("bob"),
        through,
    };
    assert!(!s.apply_dm_deletion(&me, &deletion(1500)).await.unwrap());
    assert!(s.apply_dm_deletion(&me, &deletion(3000)).await.unwrap());
    let left = s.get_dm_messages(&bob_conv, 10, None, None).await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, id("m4"));
    let bob = s
        .get_conversations()
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.peer_pubkey == pk("bob"))
        .unwrap();
    assert_eq!(
        (
            bob.last_message_at,
            bob.last_message_preview.as_str(),
            bob.unread_count
        ),
        (4000, "live", 1)
    );
    // A deletion of the user's own conversation with themselves is ignored.
    assert!(
        !s.apply_dm_deletion(
            &me,
            &DmDeletion {
                peer: me.clone(),
                through: 9000
            }
        )
        .await
        .unwrap()
    );
}

#[tokio::test]
async fn newest_dm_ids_and_lookup_by_id() {
    let s = test_storage().await;
    for (name, ts) in [("m1", 1000), ("m2", 3000), ("m3", 2000)] {
        assert!(receive_message(&s, &id(name), &pk("bob"), name, ts).await);
    }
    assert_eq!(
        s.get_newest_dm_ids(10).await.unwrap(),
        vec![id("m2"), id("m3"), id("m1")]
    );
    assert_eq!(
        s.get_newest_dm_ids(2).await.unwrap(),
        vec![id("m2"), id("m3")]
    );

    let ids = [id("m2"), id("missing"), id("m1")];
    let found: Vec<Id> = s
        .get_dm_messages_by_ids(&ids)
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(found, vec![id("m1"), id("m2")]);
    assert!(s.get_dm_messages_by_ids(&[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn messaging_older_message_keeps_newer_preview() {
    let s = test_storage().await;
    assert!(receive_message(&s, &id("m2"), &pk("bob"), "newer", 5000).await);
    // A message queued by the sender earlier arrives later.
    assert!(receive_message(&s, &id("m1"), &pk("bob"), "older", 1000).await);

    let convos = s.get_conversations().await.unwrap();
    assert_eq!(convos[0].last_message_preview, "newer");
    assert_eq!(convos[0].last_message_at, 5000);
    assert_eq!(convos[0].unread_count, 2);
}

#[tokio::test]
async fn messaging_receipts_are_scoped_to_conversation_and_sender() {
    let s = test_storage().await;
    let bob_conv = Storage::conversation_id(&pk("me"), &pk("bob"));
    let carol_conv = Storage::conversation_id(&pk("me"), &pk("carol"));
    send_message(&s, &id("to_bob"), &pk("bob"), "for bob", 1000, 0).await;
    send_message(&s, &id("to_carol"), &pk("carol"), "for carol", 1100, 0).await;
    assert!(receive_message(&s, &id("from_bob"), &pk("bob"), "hi", 1200).await);

    // Bob names a message of the conversation with Carol.
    assert!(
        !s.mark_dm_delivered(&bob_conv, &pk("me"), &id("to_carol"))
            .await
            .unwrap()
    );
    assert!(
        !s.mark_dm_read_up_to(&bob_conv, &pk("me"), &id("to_carol"))
            .await
            .unwrap()
    );
    // Bob names a message he sent himself.
    assert!(
        !s.mark_dm_delivered(&bob_conv, &pk("me"), &id("from_bob"))
            .await
            .unwrap()
    );
    assert!(
        !s.mark_dm_read_up_to(&bob_conv, &pk("me"), &id("from_bob"))
            .await
            .unwrap()
    );
    // Unknown id.
    assert!(
        !s.mark_dm_delivered(&bob_conv, &pk("me"), &id("nothing"))
            .await
            .unwrap()
    );

    let carol_msgs = s
        .get_dm_messages(&carol_conv, 50, None, None)
        .await
        .unwrap();
    assert!(!carol_msgs[0].delivered && !carol_msgs[0].read);
    assert!(
        s.get_outbox_payload(&id("to_carol"))
            .await
            .unwrap()
            .is_some()
    );
    let bob_msgs = s.get_dm_messages(&bob_conv, 50, None, None).await.unwrap();
    let from_bob = bob_msgs.iter().find(|m| m.id == id("from_bob")).unwrap();
    assert!(!from_bob.read);

    // The message the local user sent to Bob is updated, and its outbox entry removed.
    assert!(
        s.mark_dm_delivered(&bob_conv, &pk("me"), &id("to_bob"))
            .await
            .unwrap()
    );
    assert!(
        s.mark_dm_read_up_to(&bob_conv, &pk("me"), &id("to_bob"))
            .await
            .unwrap()
    );
    let bob_msgs = s.get_dm_messages(&bob_conv, 50, None, None).await.unwrap();
    let to_bob = bob_msgs.iter().find(|m| m.id == id("to_bob")).unwrap();
    assert!(to_bob.delivered && to_bob.read);
    assert!(s.get_outbox_payload(&id("to_bob")).await.unwrap().is_none());
}

#[tokio::test]
async fn messaging_outbox_new_entry_is_not_due_before_its_time() {
    let s = test_storage().await;
    send_message(
        &s,
        &id("m1"),
        &pk("bob"),
        "first attempt running",
        1000,
        60_000,
    )
    .await;

    assert!(
        s.get_due_outbox_entries(59_999, false, 10)
            .await
            .unwrap()
            .is_empty()
    );
    // A forced pass selects only entries with a failed attempt.
    assert!(
        s.get_due_outbox_entries(59_999, true, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(s.make_peer_outbox_due(&pk("bob"), 2000).await.unwrap(), 0);
    assert_eq!(
        s.get_due_outbox_entries(60_000, false, 10)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn messaging_outbox_failure_sets_attempts_and_delays_the_peer() {
    let s = test_storage().await;
    send_message(&s, &id("b1"), &pk("bob"), "1", 1000, 0).await;
    send_message(&s, &id("b2"), &pk("bob"), "2", 2000, 0).await;
    send_message(&s, &id("c1"), &pk("carol"), "3", 3000, 0).await;

    s.record_outbox_failure(&id("b1"), &pk("bob"), 50_000)
        .await
        .unwrap();

    // Both entries for bob wait until 50_000; carol's entry is unaffected.
    let due = s.get_due_outbox_entries(10_000, false, 10).await.unwrap();
    assert_eq!(due, vec![(id("c1"), pk("carol"), 0)]);
    let due = s.get_due_outbox_entries(50_000, false, 10).await.unwrap();
    assert_eq!(
        due,
        vec![
            (id("b1"), pk("bob"), 1),
            (id("b2"), pk("bob"), 0),
            (id("c1"), pk("carol"), 0),
        ]
    );

    // A later time of another entry is not moved earlier.
    s.record_outbox_failure(&id("b2"), &pk("bob"), 20_000)
        .await
        .unwrap();
    let due = s.get_due_outbox_entries(20_000, false, 10).await.unwrap();
    assert_eq!(
        due.iter().map(|e| e.0.clone()).collect::<Vec<_>>(),
        ["b2", "c1"].map(id)
    );

    // A forced pass includes entries with a failed attempt regardless of their time.
    let forced = s.get_due_outbox_entries(10_000, true, 10).await.unwrap();
    assert_eq!(
        forced.iter().map(|e| e.0.clone()).collect::<Vec<_>>(),
        ["b1", "b2", "c1"].map(id)
    );
    // The limit applies after ordering by age.
    let limited = s.get_due_outbox_entries(10_000, true, 1).await.unwrap();
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].0, id("b1"));

    // After the peer was seen, its failed entries are due at once.
    assert_eq!(s.make_peer_outbox_due(&pk("bob"), 10_000).await.unwrap(), 2);
    assert_eq!(s.make_peer_outbox_due(&pk("bob"), 10_000).await.unwrap(), 0);
    let due = s.get_due_outbox_entries(10_000, false, 10).await.unwrap();
    assert_eq!(due.len(), 3);
}

#[tokio::test]
async fn messaging_outbox_expiry() {
    let s = test_storage().await;
    send_message(&s, &id("old"), &pk("bob"), "old", 1000, 0).await;
    send_message(&s, &id("new"), &pk("bob"), "new", 9000, 0).await;

    assert!(s.expire_outbox(1000).await.unwrap().is_empty());
    assert_eq!(
        s.expire_outbox(5000).await.unwrap(),
        vec![(id("old"), pk("bob"))]
    );
    assert!(s.get_outbox_payload(&id("old")).await.unwrap().is_none());
    assert!(s.get_outbox_payload(&id("new")).await.unwrap().is_some());

    // The message row stays, marked failed; only the queued copy is discarded.
    let conv_id = Storage::conversation_id(&pk("me"), &pk("bob"));
    assert_eq!(
        s.get_dm_messages(&conv_id, 50, None, None)
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        s.get_failed_dm_ids(&conv_id).await.unwrap(),
        vec![id("old")]
    );
}

#[tokio::test]
async fn a_failed_message_is_queued_again_and_cleared_by_delivery() {
    let s = test_storage().await;
    let (me, bob) = (pk("me"), pk("bob"));
    let conv_id = Storage::conversation_id(&me, &bob);
    send_message(&s, &id("m1"), &bob, "one", 1000, 0).await;
    send_message(&s, &id("m2"), &bob, "two", 2000, 0).await;
    assert!(receive_message(&s, &id("in"), &bob, "in", 1500).await);

    // A queued message cannot be queued twice, nor can one of the peer.
    assert!(!s.requeue_dm(&id("m1"), &me, "{}", 3000).await.unwrap());
    assert!(!s.requeue_dm(&id("in"), &me, "{}", 3000).await.unwrap());
    assert_eq!(s.fail_queued_dm(&id("in"), &me).await.unwrap(), None);

    // A rejected message is marked failed and leaves the outbox.
    assert_eq!(
        s.fail_queued_dm(&id("m1"), &me).await.unwrap(),
        Some(bob.clone())
    );
    assert!(s.get_outbox_payload(&id("m1")).await.unwrap().is_none());
    assert_eq!(s.get_failed_dm_ids(&conv_id).await.unwrap(), vec![id("m1")]);

    // Queued again: due at once, created now, and no longer failed.
    assert!(s.requeue_dm(&id("m1"), &me, "payload", 3000).await.unwrap());
    assert!(s.get_failed_dm_ids(&conv_id).await.unwrap().is_empty());
    assert_eq!(
        s.get_outbox_payload(&id("m1")).await.unwrap().as_deref(),
        Some("payload")
    );
    assert!(
        s.get_due_outbox_entries(0, false, 10)
            .await
            .unwrap()
            .contains(&(id("m1"), bob.clone(), 0))
    );
    assert!(s.expire_outbox(2500).await.unwrap() == vec![(id("m2"), bob.clone())]);
    assert!(s.get_outbox_payload(&id("m1")).await.unwrap().is_some());

    // A delivery receipt that arrives after the message was given up clears the state.
    assert_eq!(s.get_failed_dm_ids(&conv_id).await.unwrap(), vec![id("m2")]);
    assert!(s.mark_dm_delivered(&conv_id, &me, &id("m2")).await.unwrap());
    assert!(s.get_failed_dm_ids(&conv_id).await.unwrap().is_empty());
    // A delivered message is not queued again.
    assert!(!s.requeue_dm(&id("m2"), &me, "{}", 4000).await.unwrap());
}

// ── Peer Identities ──────────────────────────────────────────────────────────

#[tokio::test]
async fn peer_identity_cache_and_retrieve() {
    let s = test_storage().await;
    let response = make_identity(&pk("master_pk"), &["transport_1", "transport_2"], 1);
    s.cache_peer_identity(&response).await.unwrap();

    let ids = s
        .get_peer_transport_node_ids(&pk("master_pk"))
        .await
        .unwrap();
    assert_eq!(ids, vec![pk("transport_1"), pk("transport_2")]);
}

#[tokio::test]
async fn a_repeated_device_list_writes_nothing() {
    let s = test_storage().await;
    let total_changes = || async {
        sqlx::query_scalar::<_, i64>("SELECT total_changes()")
            .fetch_one(s.pool())
            .await
            .unwrap()
    };
    let a = make_identity(&pk("a"), &["node"], 1);
    let delivered = Some(&a.node_id);
    assert_eq!(
        s.cache_peer_announcement(&a.announcement, delivered)
            .await
            .unwrap(),
        AnnouncementOutcome::Stored
    );
    let before = total_changes().await;
    for _ in 0..3 {
        assert_eq!(
            s.cache_peer_announcement(&a.announcement, delivered)
                .await
                .unwrap(),
            AnnouncementOutcome::NotNewer
        );
    }
    assert_eq!(total_changes().await, before);
    assert_eq!(
        s.try_get_master_pubkey_for_transport(&pk("node"))
            .await
            .unwrap(),
        Some(pk("a"))
    );

    // The same list delivered by a NodeId mapped to another user maps it back.
    let b = make_identity(&pk("b"), &["node"], 1);
    s.cache_peer_announcement(&b.announcement, Some(&b.node_id))
        .await
        .unwrap();
    assert_eq!(
        s.try_get_master_pubkey_for_transport(&pk("node"))
            .await
            .unwrap(),
        Some(pk("b"))
    );
    s.cache_peer_announcement(&a.announcement, delivered)
        .await
        .unwrap();
    assert_eq!(
        s.try_get_master_pubkey_for_transport(&pk("node"))
            .await
            .unwrap(),
        Some(pk("a"))
    );
}

#[tokio::test]
async fn peer_announcement_keeps_device_list_unless_version_increases() {
    let s = test_storage().await;
    let v10 = make_identity(&pk("master_pk"), &["transport_1"], 10);
    assert_eq!(
        s.cache_peer_announcement(&v10.announcement, None)
            .await
            .unwrap(),
        AnnouncementOutcome::Stored
    );

    // Equal and lower versions do not change the NodeIds.
    for version in [10, 5] {
        let old = make_identity(&pk("master_pk"), &["old_device"], version);
        assert_eq!(
            s.cache_peer_announcement(&old.announcement, None)
                .await
                .unwrap(),
            AnnouncementOutcome::NotNewer
        );
    }
    assert_eq!(
        s.get_peer_transport_node_ids(&pk("master_pk"))
            .await
            .unwrap(),
        vec![pk("transport_1")]
    );

    let v11 = make_identity(&pk("master_pk"), &["transport_2"], 11);
    assert_eq!(
        s.cache_peer_announcement(&v11.announcement, None)
            .await
            .unwrap(),
        AnnouncementOutcome::Stored
    );
    assert_eq!(
        s.get_peer_transport_node_ids(&pk("master_pk"))
            .await
            .unwrap(),
        vec![pk("transport_2")]
    );
}

#[tokio::test]
async fn peer_announcement_ahead_of_the_clock_never_displaces_a_current_list() {
    let s = test_storage().await;
    let cache = |version: u64, node: &'static str| {
        let s = &s;
        async move {
            let identity = make_identity(&pk("master_pk"), &[node], version);
            s.cache_peer_announcement(&identity.announcement, None)
                .await
                .unwrap()
        }
    };
    let now = now_millis();
    // With nothing cached, a list from a device whose clock is far ahead is stored, so
    // its devices can be dialed.
    assert_eq!(
        cache(u64::MAX / 2, "fast").await,
        AnnouncementOutcome::Stored
    );
    assert_eq!(
        s.get_peer_transport_node_ids(&pk("master_pk"))
            .await
            .unwrap(),
        vec![pk("fast")]
    );
    // A current list replaces it although its version is lower.
    assert_eq!(cache(now, "current").await, AnnouncementOutcome::Stored);
    // Delivering a list ahead of the clock again, or a higher one, changes nothing.
    assert_eq!(
        cache(u64::MAX / 2, "fast").await,
        AnnouncementOutcome::NotNewer
    );
    assert_eq!(
        cache(u64::MAX / 2 + 1, "faster").await,
        AnnouncementOutcome::NotNewer
    );
    assert_eq!(
        s.get_peer_transport_node_ids(&pk("master_pk"))
            .await
            .unwrap(),
        vec![pk("current")]
    );
}

#[tokio::test]
async fn profile_is_replaced_only_by_equal_or_newer_version() {
    let s = test_storage().await;
    let mut newer = make_profile("newer");
    newer.updated_at = 20;
    assert!(s.save_profile(&pk("pk"), &newer).await.unwrap());

    let mut older = make_profile("older");
    older.updated_at = 10;
    assert!(!s.save_profile(&pk("pk"), &older).await.unwrap());
    assert_eq!(
        s.get_profile(&pk("pk"))
            .await
            .unwrap()
            .unwrap()
            .display_name,
        "newer"
    );

    let mut newest = make_profile("newest");
    newest.updated_at = 30;
    assert!(s.save_profile(&pk("pk"), &newest).await.unwrap());
    let stored = s.get_profile(&pk("pk")).await.unwrap().unwrap();
    assert_eq!(stored.display_name, "newest");
    assert_eq!(stored.updated_at, 30);
}

#[tokio::test]
async fn peer_identity_reverse_lookups() {
    let s = test_storage().await;
    let response = make_identity(&pk("master_pk"), &["transport_node_1"], 1);
    s.cache_peer_identity(&response).await.unwrap();

    // Transport NodeId -> master pubkey
    let master = s
        .get_master_pubkey_for_transport(&pk("transport_node_1"))
        .await
        .unwrap();
    assert_eq!(master, pk("master_pk"));

    // Non-existent lookup
    assert!(
        s.get_master_pubkey_for_transport(&pk("nonexistent"))
            .await
            .is_none()
    );
}

#[tokio::test]
async fn peer_identity_empty_returns() {
    let s = test_storage().await;
    assert!(
        s.get_peer_transport_node_ids(&pk("nope"))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn peer_transport_lookup_maps_only_the_delivering_device() {
    let s = test_storage().await;
    let lookup = |node: &'static str| {
        let s = &s;
        async move { s.get_master_pubkey_for_transport(&pk(node)).await }
    };
    // node_1 delivers a list of node_1 and node_2: only node_1 is mapped.
    let v1 = make_identity(&pk("master_a"), &["node_1", "node_2"], 1);
    s.cache_peer_identity(&v1).await.unwrap();
    assert_eq!(lookup("node_1").await, Some(pk("master_a")));
    assert!(lookup("node_2").await.is_none());

    // node_2 delivers the cached version: mapped.
    let mut from_node_2 = v1.clone();
    from_node_2.node_id = pk("node_2");
    s.cache_peer_identity(&from_node_2).await.unwrap();
    assert_eq!(lookup("node_2").await, Some(pk("master_a")));

    // A newer list without node_1 removes its mapping and keeps node_2.
    let mut v2 = make_identity(&pk("master_a"), &["node_2", "node_3"], 2);
    v2.node_id = pk("node_3");
    s.cache_peer_identity(&v2).await.unwrap();
    assert!(lookup("node_1").await.is_none());
    assert_eq!(lookup("node_2").await, Some(pk("master_a")));
    assert_eq!(lookup("node_3").await, Some(pk("master_a")));

    // node_1 delivers the older list again; the cached list does not contain it.
    s.cache_peer_identity(&v1).await.unwrap();
    assert!(lookup("node_1").await.is_none());
}

#[tokio::test]
async fn device_list_of_another_master_does_not_take_over_a_node() {
    let s = test_storage().await;
    let a = make_identity(&pk("master_a"), &["node_1"], 1);
    s.cache_peer_identity(&a).await.unwrap();

    // master_b names node_1 in a newer list, delivered by its own device or by gossip.
    let b = make_identity(&pk("master_b"), &["node_9", "node_1"], 5);
    s.cache_peer_identity(&b).await.unwrap();
    s.cache_peer_announcement(&b.announcement, None)
        .await
        .unwrap();
    assert_eq!(
        s.get_master_pubkey_for_transport(&pk("node_1")).await,
        Some(pk("master_a"))
    );
    assert_eq!(
        s.get_master_pubkey_for_transport(&pk("node_9")).await,
        Some(pk("master_b"))
    );
    // The forward list of master_b still names both NodeIds.
    assert_eq!(
        s.get_peer_transport_node_ids(&pk("master_b"))
            .await
            .unwrap(),
        vec![pk("node_9"), pk("node_1")]
    );

    // node_1 delivers the list of master_b itself: the device moved to master_b.
    let mut from_node_1 = b;
    from_node_1.node_id = pk("node_1");
    s.cache_peer_identity(&from_node_1).await.unwrap();
    assert_eq!(
        s.get_master_pubkey_for_transport(&pk("node_1")).await,
        Some(pk("master_b"))
    );
}

// ── Follow Requests ──────────────────────────────────────────────────────────

#[tokio::test]
async fn follow_request_insert_and_list() {
    let s = test_storage().await;
    let outcome = s
        .record_follow_request(&pk("requester_a"), 1000, 1001, 9999)
        .await
        .unwrap();
    assert_eq!(outcome, FollowRequestOutcome::NewPending);

    let requests = s.get_follow_requests(1001).await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].pubkey, pk("requester_a"));
    assert_eq!(requests[0].status, "pending");
    assert_eq!(pending_follow_request_count(&s, 1001).await, 1);

    // A repeated request leaves the row unchanged.
    let outcome = s
        .record_follow_request(&pk("requester_a"), 2000, 2001, 19999)
        .await
        .unwrap();
    assert_eq!(outcome, FollowRequestOutcome::StillPending);
    let requests = s.get_follow_requests(2001).await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].timestamp, 1000);
    assert_eq!(requests[0].expires_at, 9999);
}

#[tokio::test]
async fn follow_request_approve() {
    let s = test_storage().await;
    s.record_follow_request(&pk("r1"), 1000, 1001, 9999)
        .await
        .unwrap();
    assert!(!s.is_approved_follower(&pk("r1")).await.unwrap());
    assert!(!s.is_follower(&pk("me"), &pk("r1")).await.unwrap());

    assert!(
        s.approve_follow_request(&pk("me"), &pk("r1"), 1002)
            .await
            .unwrap()
    );
    assert!(s.is_approved_follower(&pk("r1")).await.unwrap());
    // The follower row is written in the same transaction.
    assert!(s.is_follower(&pk("me"), &pk("r1")).await.unwrap());
    assert_eq!(pending_follow_request_count(&s, 1002).await, 0);

    // Approving again reports that no pending request exists.
    assert!(
        !s.approve_follow_request(&pk("me"), &pk("r1"), 1003)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn follow_request_deny() {
    let s = test_storage().await;
    s.record_follow_request(&pk("r1"), 1000, 1001, 9999)
        .await
        .unwrap();

    assert!(s.deny_follow_request(&pk("r1"), 1002).await.unwrap());
    assert!(!s.is_approved_follower(&pk("r1")).await.unwrap());
    assert_eq!(pending_follow_request_count(&s, 1002).await, 0);
}

#[tokio::test]
async fn follow_request_denied_stays_denied_until_expiry() {
    let s = test_storage().await;
    s.record_follow_request(&pk("r1"), 1000, 1001, 9999)
        .await
        .unwrap();
    assert!(s.deny_follow_request(&pk("r1"), 1002).await.unwrap());

    // A repeated request does not return the row to pending.
    let outcome = s
        .record_follow_request(&pk("r1"), 2000, 2001, 19999)
        .await
        .unwrap();
    assert_eq!(outcome, FollowRequestOutcome::Denied);
    assert_eq!(pending_follow_request_count(&s, 2001).await, 0);
    assert!(
        !s.approve_follow_request(&pk("me"), &pk("r1"), 2002)
            .await
            .unwrap()
    );
    assert_eq!(
        s.approve_follower_directly(&pk("me"), &pk("r1"), 2000, 2003, 19999)
            .await
            .unwrap(),
        DirectApproval::Denied
    );
    assert!(!s.is_approved_follower(&pk("r1")).await.unwrap());

    // After the denial expired the row is deleted and a new request is pending.
    let outcome = s
        .record_follow_request(&pk("r1"), 10_000, 10_000, 20_000)
        .await
        .unwrap();
    assert_eq!(outcome, FollowRequestOutcome::NewPending);
}

/// The ids of the posts a search for `words` finds, newest first.
async fn found(s: &Storage, words: &[&str], author: Option<&Pubkey>) -> Vec<Id> {
    let words: Vec<String> = words.iter().map(|word| word.to_string()).collect();
    let scope = match author {
        Some(author) => crate::types::PostScope::Author(author.clone()),
        None => crate::types::PostScope::All,
    };
    let posts = s.search_posts(&words, &scope, 50, None).await.unwrap();
    posts.into_iter().map(|p| p.id).collect()
}

#[tokio::test]
async fn search_finds_the_stored_posts_that_contain_every_word() {
    let s = test_storage().await;
    let (ann, bea) = (pk("ann"), pk("bea"));
    let texts = [
        ("p1", &ann, "Rehearsal at the Old Theatre"),
        ("p2", &bea, "the theatre is closed"),
        ("p3", &ann, "ÜBER den Wolken"),
        ("p4", &bea, "100% of the cast"),
        ("p5", &ann, "a cast of 1000"),
    ];
    for (ix, (name, author, text)) in texts.iter().enumerate() {
        let mut post = make_post(&id(name), author, 1_000 + ix as u64);
        post.content = text.to_string();
        s.insert_post(&post).await.unwrap();
    }
    // A repost has no text.
    let mut repost = make_post(&id("p6"), &bea, 2_000);
    repost.content = String::new();
    repost.quote_of = Some(id("p1"));
    s.insert_post(&repost).await.unwrap();

    // Every word has to be there, in any case and order, newest first.
    assert_eq!(found(&s, &["theatre"], None).await, [id("p2"), id("p1")]);
    assert_eq!(found(&s, &["theatre", "old"], None).await, [id("p1")]);
    assert_eq!(found(&s, &["old", "theatre"], None).await, [id("p1")]);
    assert!(found(&s, &["theatre", "cast"], None).await.is_empty());
    // Letters outside ASCII too.
    assert_eq!(found(&s, &["über"], None).await, [id("p3")]);
    assert_eq!(found(&s, &["über", "wolken"], None).await, [id("p3")]);
    // The characters with a meaning in LIKE stand for themselves.
    assert_eq!(found(&s, &["100%"], None).await, [id("p4")]);
    assert!(found(&s, &["1_0"], None).await.is_empty());
    assert!(found(&s, &["\\"], None).await.is_empty());
    // One author's posts.
    assert_eq!(found(&s, &["cast"], None).await, [id("p5"), id("p4")]);
    assert_eq!(found(&s, &["cast"], Some(&ann)).await, [id("p5")]);
    // No word finds nothing.
    assert!(found(&s, &[], None).await.is_empty());

    // The bookmarked posts: all of them without a word, a repost too.
    s.toggle_bookmark(&id("p2")).await.unwrap();
    s.toggle_bookmark(&id("p6")).await.unwrap();
    s.toggle_bookmark(&id("p1")).await.unwrap();
    s.toggle_bookmark(&id("p1")).await.unwrap();
    let bookmarked = |words: &[&str]| {
        let words: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        let s = &s;
        async move {
            let posts = s
                .search_posts(&words, &crate::types::PostScope::Bookmarked, 50, None)
                .await
                .unwrap();
            posts.into_iter().map(|p| p.id).collect::<Vec<Id>>()
        }
    };
    assert_eq!(bookmarked(&[]).await, [id("p6"), id("p2")]);
    assert_eq!(bookmarked(&["closed"]).await, [id("p2")]);
    assert!(bookmarked(&["old"]).await.is_empty());

    // A blocked or muted author's posts are left out.
    s.mute_user(&bea).await.unwrap();
    assert_eq!(found(&s, &["theatre"], None).await, [id("p1")]);
}

/// A search reads more rows than one batch and returns pages that follow each other.
#[tokio::test]
async fn search_reads_past_a_batch_and_continues_after_a_page() {
    let s = test_storage().await;
    let ann = pk("ann");
    // Every 100th of 1,200 posts mentions the word; the newest has the highest number.
    for n in 0..1_200u64 {
        let mut post = make_post(&id(&format!("n{n:04}")), &ann, 10_000 + n);
        post.content = if n % 100 == 0 {
            format!("Curtain call {n}")
        } else {
            format!("nothing {n}")
        };
        s.insert_post(&post).await.unwrap();
    }
    let words = ["curtain".to_string()];
    let first = s
        .search_posts(&words, &crate::types::PostScope::All, 5, None)
        .await
        .unwrap();
    let numbers =
        |posts: &[Post]| -> Vec<u64> { posts.iter().map(|p| p.timestamp - 10_000).collect() };
    assert_eq!(numbers(&first), [1100, 1000, 900, 800, 700]);
    let last = first.last().unwrap();
    let second = s
        .search_posts(
            &words,
            &crate::types::PostScope::All,
            5,
            Some((last.timestamp, Some(&last.id))),
        )
        .await
        .unwrap();
    assert_eq!(numbers(&second), [600, 500, 400, 300, 200]);
    let last = second.last().unwrap();
    let third = s
        .search_posts(
            &words,
            &crate::types::PostScope::All,
            5,
            Some((last.timestamp, Some(&last.id))),
        )
        .await
        .unwrap();
    assert_eq!(numbers(&third), [100, 0]);

    // A word outside ASCII is compared here only, over every batch.
    let mut post = make_post(&id("old"), &ann, 5);
    post.content = "Żółw".to_string();
    s.insert_post(&post).await.unwrap();
    assert_eq!(found(&s, &["żółw"], None).await, [id("old")]);
}

#[tokio::test]
async fn drafts_are_kept_by_key_and_old_ones_are_deleted() {
    let s = test_storage().await;
    assert_eq!(s.get_draft("post").await.unwrap(), None);
    s.set_draft("post", "first", 1_000).await.unwrap();
    s.set_draft("post", "second", 2_000).await.unwrap();
    s.set_draft("reply:a", "an answer", 2_000).await.unwrap();
    s.set_draft("quote:b", "a comment", 5_000).await.unwrap();
    assert_eq!(
        s.get_draft("post").await.unwrap().as_deref(),
        Some("second")
    );
    assert_eq!(
        s.get_draft("reply:a").await.unwrap().as_deref(),
        Some("an answer")
    );

    // Old drafts go, except the one named.
    assert_eq!(s.delete_drafts_before(3_000, "post").await.unwrap(), 1);
    assert_eq!(s.get_draft("reply:a").await.unwrap(), None);
    assert!(s.get_draft("post").await.unwrap().is_some());
    assert!(s.get_draft("quote:b").await.unwrap().is_some());

    s.delete_draft("post").await.unwrap();
    assert_eq!(s.get_draft("post").await.unwrap(), None);
}

#[tokio::test]
async fn the_access_state_of_a_followed_user_is_stored() {
    let dir = std::env::temp_dir().join(format!("proscenium-test-{}", Id::random()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("social.db");
    let s = Storage::open(&path).await.unwrap();
    let (me, a, b) = (pk("me"), pk("a"), pk("b"));
    let entry = |pubkey: &Pubkey| SocialGraphEntry {
        pubkey: pubkey.clone(),
        followed_at: 1000,
        first_seen: 0,
        last_seen: 0,
        is_online: false,
    };
    s.follow(&me, &entry(&a)).await.unwrap();
    s.follow(&me, &entry(&b)).await.unwrap();

    // A write reports whether the stored state changed.
    assert_eq!(s.get_follow_access(&me, &a).await.unwrap(), None);
    assert!(!s.set_follow_access(&a, None).await.unwrap());
    assert!(s.set_follow_access(&a, Some("pending")).await.unwrap());
    assert!(!s.set_follow_access(&a, Some("pending")).await.unwrap());
    assert!(s.set_follow_access(&a, Some("denied")).await.unwrap());
    assert!(s.set_follow_access(&b, Some("refused")).await.unwrap());
    assert!(s.set_follow_access(&b, None).await.unwrap());
    assert_eq!(s.get_follow_access(&me, &b).await.unwrap(), None);

    // It is there after the database was closed and opened again.
    s.pool.close().await;
    let s = Storage::open(&path).await.unwrap();
    assert_eq!(
        s.get_follow_access(&me, &a).await.unwrap().as_deref(),
        Some("denied")
    );

    // The state of a user who is no longer followed is not read, and is removed at the
    // next start of the node.
    s.unfollow(&me, &a).await.unwrap();
    assert_eq!(s.get_follow_access(&me, &a).await.unwrap(), None);
    s.set_follow_access(&b, Some("refused")).await.unwrap();
    s.delete_follow_access_of_unfollowed(&me).await.unwrap();
    let stored: Vec<String> = sqlx::query_scalar("SELECT pubkey FROM follow_access")
        .fetch_all(&s.pool)
        .await
        .unwrap();
    assert_eq!(stored, [b.to_string()]);
    s.pool.close().await;
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn an_unblock_ends_the_denial_that_the_block_made() {
    let s = test_storage().await;
    let (me, r1) = (pk("me"), pk("r1"));
    let now = protocol::now_millis();
    let later = now + 30 * 24 * 60 * 60 * 1000;
    assert_eq!(
        s.approve_follower_directly(&me, &r1, now, now, later)
            .await
            .unwrap(),
        DirectApproval::New
    );

    // A block withdraws the approval; the user stays denied while blocked.
    s.block_user(&r1).await.unwrap();
    assert!(s.revoke_follower(&me, &r1, now, later).await.unwrap());
    assert_eq!(
        s.approve_follower_directly(&me, &r1, now, now, later)
            .await
            .unwrap(),
        DirectApproval::Denied
    );
    assert_eq!(
        s.record_follow_request(&r1, now, now, later).await.unwrap(),
        FollowRequestOutcome::Denied
    );

    // The unblock deletes the denial: the next request is a new one.
    s.unblock_user(&r1).await.unwrap();
    assert!(s.get_follow_requests(now).await.unwrap().is_empty());
    assert_eq!(
        s.record_follow_request(&r1, now, now, later).await.unwrap(),
        FollowRequestOutcome::NewPending
    );

    // A denial that another device still holds returns with device sync and is deleted
    // again, because it was decided before the unblock.
    let denial = FollowRequestEntry {
        pubkey: r1.clone(),
        timestamp: now,
        status: "denied".into(),
        created_at: now,
        expires_at: later,
        decided_at: now,
    };
    s.merge_follow_requests(&me, std::slice::from_ref(&denial))
        .await
        .unwrap();
    assert_eq!(
        s.approve_follower_directly(&me, &r1, now, now, later)
            .await
            .unwrap(),
        DirectApproval::New
    );

    // A denial made after the unblock holds, and so does the denial of a user who was
    // never blocked.
    let after = protocol::now_millis() + 1000;
    assert!(s.revoke_follower(&me, &r1, after, later).await.unwrap());
    let r2 = pk("r2");
    s.record_follow_request(&r2, now, now, later).await.unwrap();
    assert!(s.deny_follow_request(&r2, now).await.unwrap());
    for requester in [&r1, &r2] {
        assert_eq!(
            s.record_follow_request(requester, now, now, later)
                .await
                .unwrap(),
            FollowRequestOutcome::Denied
        );
    }
}

#[tokio::test]
async fn follow_request_skip_if_approved() {
    let s = test_storage().await;
    s.record_follow_request(&pk("r1"), 1000, 1001, 9999)
        .await
        .unwrap();
    s.approve_follow_request(&pk("me"), &pk("r1"), 1002)
        .await
        .unwrap();

    let outcome = s
        .record_follow_request(&pk("r1"), 2000, 2001, 9999)
        .await
        .unwrap();
    assert_eq!(outcome, FollowRequestOutcome::Approved);

    // An approved row does not expire.
    let outcome = s
        .record_follow_request(&pk("r1"), 50_000, 50_000, 60_000)
        .await
        .unwrap();
    assert_eq!(outcome, FollowRequestOutcome::Approved);
    assert!(s.is_approved_follower(&pk("r1")).await.unwrap());
    assert_eq!(s.get_follow_requests(50_000).await.unwrap().len(), 1);
}

#[tokio::test]
async fn follow_request_expired_pending_is_not_listed_or_approvable() {
    let s = test_storage().await;
    s.record_follow_request(&pk("r1"), 1000, 1001, 5000)
        .await
        .unwrap();

    assert_eq!(pending_follow_request_count(&s, 5000).await, 0);
    assert!(s.get_follow_requests(5000).await.unwrap().is_empty());
    assert!(
        !s.approve_follow_request(&pk("me"), &pk("r1"), 5000)
            .await
            .unwrap()
    );
    assert!(!s.deny_follow_request(&pk("r1"), 5000).await.unwrap());
    assert!(!s.is_approved_follower(&pk("r1")).await.unwrap());

    // The next request from anyone deletes the expired row.
    s.record_follow_request(&pk("r2"), 6000, 6000, 9000)
        .await
        .unwrap();
    let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM follow_requests")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    assert_eq!(stored, 1);
}

#[tokio::test]
async fn follow_request_pending_rows_are_capped_by_removing_the_oldest() {
    let s = test_storage().await;
    let max = crate::constants::MAX_PENDING_FOLLOW_REQUESTS;
    for i in 0..max {
        let outcome = s
            .record_follow_request(&pk(&format!("requester_{i}")), 1, 1000 + i, 90_000)
            .await
            .unwrap();
        assert_eq!(outcome, FollowRequestOutcome::NewPending);
    }
    let outcome = s
        .record_follow_request(&pk("one_more"), 1, 1000 + max, 90_000)
        .await
        .unwrap();
    assert_eq!(outcome, FollowRequestOutcome::NewPending);
    assert_eq!(
        pending_follow_request_count(&s, 1000 + max).await,
        max as i64
    );
    // The oldest request was removed; the others are answered from their rows.
    let outcome = s
        .record_follow_request(&pk("requester_1"), 1, 1000 + max, 90_000)
        .await
        .unwrap();
    assert_eq!(outcome, FollowRequestOutcome::StillPending);
    let requests = s.get_follow_requests(1000 + max).await.unwrap();
    assert!(!requests.iter().any(|r| r.pubkey == pk("requester_0")));
}

#[tokio::test]
async fn pending_requests_of_followed_users_are_approved() {
    let s = test_storage().await;
    // Requests stored on this device; follows merged from another one.
    for name in ["ann", "bob", "cat"] {
        s.record_follow_request(&pk(name), 1, 1000, 90_000)
            .await
            .unwrap();
    }
    for name in ["ann", "cat"] {
        s.follow(
            &pk("me"),
            &SocialGraphEntry {
                pubkey: pk(name),
                followed_at: 1,
                first_seen: 0,
                last_seen: 0,
                is_online: false,
            },
        )
        .await
        .unwrap();
    }
    s.unfollow(&pk("me"), &pk("cat")).await.unwrap();

    let approved = s
        .approve_pending_requests_of_followed(&pk("me"), 2000)
        .await
        .unwrap();
    assert_eq!(approved, vec![pk("ann")]);
    assert!(s.is_approved_follower(&pk("ann")).await.unwrap());
    assert!(s.is_follower(&pk("me"), &pk("ann")).await.unwrap());
    assert!(
        !s.is_approved_follower(&pk("bob")).await.unwrap(),
        "not followed"
    );
    assert!(
        !s.is_approved_follower(&pk("cat")).await.unwrap(),
        "unfollowed"
    );
    // An expired request is not approved.
    s.record_follow_request(&pk("dan"), 1, 1000, 1500)
        .await
        .unwrap();
    s.follow(
        &pk("me"),
        &SocialGraphEntry {
            pubkey: pk("dan"),
            followed_at: 1,
            first_seen: 0,
            last_seen: 0,
            is_online: false,
        },
    )
    .await
    .unwrap();
    assert!(
        s.approve_pending_requests_of_followed(&pk("me"), 2000)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn follow_request_direct_approval_writes_request_and_follower() {
    let s = test_storage().await;
    assert_eq!(
        s.approve_follower_directly(&pk("me"), &pk("r1"), 1000, 1001, 9999)
            .await
            .unwrap(),
        DirectApproval::New
    );
    assert!(s.is_approved_follower(&pk("r1")).await.unwrap());
    assert!(s.is_follower(&pk("me"), &pk("r1")).await.unwrap());
    // A second request of the same follower.
    assert_eq!(
        s.approve_follower_directly(&pk("me"), &pk("r1"), 2000, 2001, 9999)
            .await
            .unwrap(),
        DirectApproval::Repeated
    );

    // A pending row is approved by the same call.
    s.record_follow_request(&pk("r2"), 1000, 1001, 9999)
        .await
        .unwrap();
    assert_eq!(
        s.approve_follower_directly(&pk("me"), &pk("r2"), 1000, 1002, 9999)
            .await
            .unwrap(),
        DirectApproval::New
    );
    assert!(s.is_approved_follower(&pk("r2")).await.unwrap());
}

#[tokio::test]
async fn follow_request_deny_nonexistent() {
    let s = test_storage().await;
    assert!(!s.deny_follow_request(&pk("nobody"), 1000).await.unwrap());
}

// ── Servers ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn server_add_get_and_remove() {
    let s = test_storage().await;
    assert!(s.get_server("https://a.test").await.unwrap().is_none());

    s.add_server("https://a.test", "A", "first", &pk("node_a"))
        .await
        .unwrap();
    s.add_server("https://b.test", "B", "second", &pk(""))
        .await
        .unwrap();

    let a = s.get_server("https://a.test").await.unwrap().unwrap();
    assert_eq!(a.name, "A");
    assert_eq!(a.description, "first");
    assert_eq!(a.node_id, pk("node_a"));
    assert_eq!(a.registered_at, None);
    assert_eq!(a.visibility, "public");
    assert_eq!(s.get_servers().await.unwrap().len(), 2);

    assert!(s.remove_server("https://a.test").await.unwrap());
    assert!(!s.remove_server("https://a.test").await.unwrap());
    assert_eq!(s.get_servers().await.unwrap().len(), 1);
}

#[tokio::test]
async fn servers_receive_the_profile_until_they_accept_it_and_after_the_refresh_interval() {
    let s = test_storage().await;
    for url in ["https://a.test", "https://b.test", "https://c.test"] {
        s.add_server(url, "", "", &pk("")).await.unwrap();
    }
    s.mark_server_registered("https://a.test", "public")
        .await
        .unwrap();
    s.mark_server_registered("https://b.test", "public")
        .await
        .unwrap();
    // c.test is not registered and is never listed.
    assert_eq!(
        s.get_servers_to_send_profile(10, 0).await.unwrap(),
        vec!["https://a.test", "https://b.test"]
    );
    s.mark_server_profile_synced("https://a.test", 10, 1_000)
        .await
        .unwrap();
    assert_eq!(
        s.get_servers_to_send_profile(10, 1_000).await.unwrap(),
        vec!["https://b.test"]
    );
    // An older accepted version does not lower the stored one; a newer profile lists
    // the server again.
    s.mark_server_profile_synced("https://a.test", 5, 1_000)
        .await
        .unwrap();
    assert_eq!(
        s.get_servers_to_send_profile(10, 1_000).await.unwrap(),
        vec!["https://b.test"]
    );
    assert_eq!(
        s.get_servers_to_send_profile(11, 1_000).await.unwrap(),
        vec!["https://a.test", "https://b.test"]
    );
    // A server that accepted the current profile before `sent_before` is listed again.
    assert_eq!(
        s.get_servers_to_send_profile(10, 1_001).await.unwrap(),
        vec!["https://a.test", "https://b.test"]
    );
}

#[tokio::test]
async fn server_registration_state() {
    let s = test_storage().await;
    s.add_server("https://a.test", "A", "", &pk(""))
        .await
        .unwrap();
    let server = || async { s.get_server("https://a.test").await.unwrap().unwrap() };
    assert!(server().await.registered_at.is_none());

    s.mark_server_registered("https://a.test", "listed")
        .await
        .unwrap();
    let registered = server().await;
    assert_eq!(registered.visibility, "listed");
    assert!(registered.registered_at.is_some());

    // Adding the same URL again replaces the description and keeps the registration.
    s.add_server("https://a.test", "A2", "new", &pk("node"))
        .await
        .unwrap();
    let a = s.get_server("https://a.test").await.unwrap().unwrap();
    assert_eq!(a.name, "A2");
    assert!(a.registered_at.is_some());
    assert_eq!(a.visibility, "listed");

    s.mark_server_unregistered("https://a.test").await.unwrap();
    assert!(server().await.registered_at.is_none());
}

#[tokio::test]
async fn server_updates_fail_for_unknown_url() {
    let s = test_storage().await;
    s.add_server("https://a.test", "A", "", &pk(""))
        .await
        .unwrap();

    // A URL that differs from the stored one (here by a trailing slash) matches no row.
    assert!(
        s.mark_server_registered("https://a.test/", "public")
            .await
            .is_err()
    );
    assert!(s.mark_server_unregistered("https://b.test").await.is_err());
    assert!(
        s.update_server_info("https://b.test", "B", "", &pk(""))
            .await
            .is_err()
    );
    let a = s.get_server("https://a.test").await.unwrap().unwrap();
    assert!(a.registered_at.is_none());
}

// ── Preferences ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn preference_set_get_and_overwrite() {
    let s = test_storage().await;
    assert_eq!(s.get_preference("accent_color").await.unwrap(), None);

    s.set_preference("accent_color", "teal").await.unwrap();
    s.set_preference("accent_color", "amber").await.unwrap();
    assert_eq!(
        s.get_preference("accent_color").await.unwrap().as_deref(),
        Some("amber")
    );
}

#[tokio::test]
async fn preference_bool_and_share_defaults() {
    let s = test_storage().await;
    // An absent boolean preference reads as false.
    assert!(!s.get_bool_preference("mdns_discovery").await.unwrap());
    s.set_bool_preference("mdns_discovery", true).await.unwrap();
    assert!(s.get_bool_preference("mdns_discovery").await.unwrap());
    s.set_bool_preference("mdns_discovery", false)
        .await
        .unwrap();
    assert!(!s.get_bool_preference("mdns_discovery").await.unwrap());

    // The list-sharing preferences read as true until they are set to false.
    assert!(crate::preferences::get_share_follows(&s).await);
    s.set_bool_preference(crate::preferences::SHARE_FOLLOWS, false)
        .await
        .unwrap();
    assert!(!crate::preferences::get_share_follows(&s).await);
    assert!(crate::preferences::get_share_followers(&s).await);
}

// ── Database file, schema, wipe ──────────────────────────────────────────────

#[tokio::test]
async fn storage_open_uses_the_path_literally() {
    // `?` and `#` are URL delimiters; the file must be created under this exact name.
    let dir = std::env::temp_dir().join(format!("proscenium-test-{}", Id::random()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("so?cial#1.db");

    let s = Storage::open(&path).await.unwrap();
    s.set_preference("k", "v").await.unwrap();
    s.pool.close().await;
    assert!(path.is_file());

    let reopened = Storage::open(&path).await.unwrap();
    assert_eq!(
        reopened.get_preference("k").await.unwrap().as_deref(),
        Some("v")
    );
    let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&reopened.pool)
        .await
        .unwrap();
    assert_eq!(journal_mode, "wal");
    let foreign_keys: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
        .fetch_one(&reopened.pool)
        .await
        .unwrap();
    assert_eq!(foreign_keys, 1);
    reopened.pool.close().await;
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn schema_has_content_indexes_and_no_unused_objects() {
    let s = test_storage().await;
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM sqlite_schema")
        .fetch_all(&s.pool)
        .await
        .unwrap();
    for index in [
        "idx_posts_id",
        "idx_notifications_post_id",
        "idx_notifications_target_post_id",
    ] {
        assert!(names.iter().any(|n| n == index), "missing {index}");
    }

    // Every migration is recorded once, with a millisecond timestamp.
    let applied: Vec<i64> = sqlx::query_scalar("SELECT applied_at FROM schema_migrations")
        .fetch_all(&s.pool)
        .await
        .unwrap();
    assert_eq!(applied.len(), Storage::MIGRATIONS.len());
    assert!(applied.iter().all(|t| *t > 1_600_000_000_000));
}

#[tokio::test]
async fn a_database_of_an_earlier_schema_history_is_refused() {
    use std::str::FromStr;
    let opts = SqliteConnectOptions::from_str("sqlite::memory:").unwrap();
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    sqlx::raw_sql(
        "CREATE TABLE schema_migrations (name TEXT PRIMARY KEY, applied_at INTEGER NOT NULL);
         INSERT INTO schema_migrations (name, applied_at) VALUES ('001_profiles', 1);",
    )
    .execute(&pool)
    .await
    .unwrap();
    let err = Storage::run_migrations(&pool).await.unwrap_err();
    assert!(matches!(err, AppError::OutdatedDatabase), "{err}");
}

#[tokio::test]
async fn newest_dm_ids_query_uses_an_index() {
    let s = test_storage().await;
    let rows: Vec<(i64, i64, i64, String)> = sqlx::query_as(
        "EXPLAIN QUERY PLAN SELECT id FROM dm_messages ORDER BY timestamp DESC, id DESC LIMIT 10",
    )
    .fetch_all(&s.pool)
    .await
    .unwrap();
    let details: Vec<&str> = rows.iter().map(|r| r.3.as_str()).collect();
    assert!(
        details.iter().any(|d| d.contains("idx_dm_messages_time")),
        "{details:?}"
    );
    assert!(
        !details.iter().any(|d| d.contains("TEMP B-TREE")),
        "{details:?}"
    );
}

#[tokio::test]
async fn wipe_all_data_leaves_no_message_text_in_the_database_files() {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).unwrap();
    let dir = std::env::temp_dir().join(format!("proscenium-wipe-{}", hex::encode(random)));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("social.db");
    let marker = "wipe-marker-5f0c1d9e";
    {
        let s = Storage::open(&db).await.unwrap();
        let conv_id = Storage::conversation_id(&pk("me"), &pk("bob"));
        for i in 0..50 {
            let id = id(&format!("m{i}"));
            s.insert_outgoing_dm(
                &make_stored_message(&id, &conv_id, &pk("me"), &pk("bob"), marker, 1000 + i),
                marker,
                "{}",
                0,
            )
            .await
            .unwrap();
        }
        s.wipe_all_data().await.unwrap();
        s.pool.close().await;
    }
    for name in ["social.db", "social.db-wal"] {
        let bytes = std::fs::read(dir.join(name)).unwrap_or_default();
        assert!(
            !bytes.windows(marker.len()).any(|w| w == marker.as_bytes()),
            "{name} still holds the message text"
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn wipe_all_data_empties_every_table_in_one_transaction() {
    let s = test_storage().await;
    s.save_profile(&pk("me"), &make_profile("Me"))
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p1"), &pk("me"), 1000))
        .await
        .unwrap();
    s.save_interaction(&make_interaction(
        &id("i1"),
        &pk("me"),
        &id("p1"),
        &pk("me"),
        1000,
    ))
    .await
    .unwrap();
    s.insert_notification("like", &pk("a"), Some(&id("p1")), None, 1000)
        .await
        .unwrap();
    s.toggle_bookmark(&id("p1")).await.unwrap();
    s.mute_user(&pk("someone")).await.unwrap();
    s.add_server("https://a.test", "A", "", &pk(""))
        .await
        .unwrap();
    s.set_preference("k", "v").await.unwrap();
    follow(&s, &pk("me"), &pk("friend")).await;
    // `dm_messages` has a foreign key to `dm_conversations`; this also fills `dm_outbox`.
    let conv_id = Storage::conversation_id(&pk("me"), &pk("bob"));
    s.insert_outgoing_dm(
        &make_stored_message(&id("m1"), &conv_id, &pk("me"), &pk("bob"), "hello", 1000),
        "hello",
        "{}",
        0,
    )
    .await
    .unwrap();

    s.wipe_all_data().await.unwrap();

    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'",
    )
    .fetch_all(&s.pool)
    .await
    .unwrap();
    assert!(tables.len() > 10);
    for table in tables {
        let count: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(&s.pool)
                .await
                .unwrap();
        if table == "schema_migrations" {
            assert_eq!(count as usize, Storage::MIGRATIONS.len());
        } else {
            assert_eq!(count, 0, "{table} is not empty");
        }
    }
}

#[tokio::test]
async fn wipe_data_keep_devices_keeps_devices_own_profile_and_sharing_settings() {
    let s = test_storage().await;
    s.upsert_linked_device(&pk("self"), "Linux", true, 1)
        .await
        .unwrap();
    s.upsert_linked_device(&pk("phone"), "Android", false, 2)
        .await
        .unwrap();
    s.upsert_linked_device(&pk("old"), "Linux", false, 3)
        .await
        .unwrap();
    assert!(s.remove_linked_device(&pk("old"), 4).await.unwrap());
    s.record_pending_link(&pk("tablet"), 5).await.unwrap();
    s.record_own_announcement_version(1_000).await.unwrap();
    s.save_profile(&pk("me"), &make_profile("Me"))
        .await
        .unwrap();
    s.save_profile(&pk("friend"), &make_profile("Friend"))
        .await
        .unwrap();
    s.set_bool_preference(crate::preferences::SHARE_FOLLOWS, false)
        .await
        .unwrap();
    s.set_bool_preference(crate::preferences::SHARE_FOLLOWERS, false)
        .await
        .unwrap();
    s.set_preference(crate::preferences::ACCENT_COLOR, "red")
        .await
        .unwrap();
    s.insert_post(&make_post(&id("p1"), &pk("me"), 1000))
        .await
        .unwrap();
    follow(&s, &pk("me"), &pk("friend")).await;

    s.wipe_data_keep_devices(&pk("me")).await.unwrap();

    let node_ids: Vec<Pubkey> = s
        .get_linked_devices()
        .await
        .unwrap()
        .into_iter()
        .map(|d| d.node_id)
        .collect();
    assert_eq!(node_ids.len(), 2);
    assert!(node_ids.contains(&pk("phone")));
    assert!(s.is_removed_device(&pk("old")).await.unwrap());
    assert!(s.take_pending_link(&pk("tablet"), 6).await.unwrap());
    assert_eq!(s.get_own_announcement_version().await.unwrap(), 1_000);
    assert_eq!(
        s.get_profile(&pk("me"))
            .await
            .unwrap()
            .unwrap()
            .display_name,
        "Me"
    );
    assert!(s.get_profile(&pk("friend")).await.unwrap().is_none());
    assert!(!crate::preferences::get_share_follows(&s).await);
    assert!(!crate::preferences::get_share_followers(&s).await);
    assert!(
        s.get_preference(crate::preferences::ACCENT_COLOR)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(s.count_posts_by_author(&pk("me")).await.unwrap(), 0);
    assert!(s.get_follows(&pk("me")).await.unwrap().is_empty());
}

#[tokio::test]
async fn count_followers_matches_get_followers() {
    let s = test_storage().await;
    assert_eq!(s.count_followers(&pk("me")).await.unwrap(), 0);
    s.upsert_follower(&pk("me"), &pk("f1"), 1000).await.unwrap();
    s.upsert_follower(&pk("me"), &pk("f2"), 2000).await.unwrap();
    s.upsert_follower(&pk("other"), &pk("f3"), 3000)
        .await
        .unwrap();
    // A follow by the local user is not a follower row.
    follow(&s, &pk("me"), &pk("f4")).await;

    assert_eq!(
        s.count_followers(&pk("me")).await.unwrap() as usize,
        s.get_followers(&pk("me")).await.unwrap().len()
    );
    assert_eq!(s.count_followers(&pk("me")).await.unwrap(), 2);
}

// -- Linked devices, device sync, link bundle --

fn follow_entry(pubkey: &Pubkey, state: &str, last_changed_at: u64) -> FollowEntry {
    FollowEntry {
        pubkey: pubkey.clone(),
        followed_at: 1,
        state: state.to_string(),
        last_changed_at,
    }
}

fn moderation_entry(
    pubkey: &Pubkey,
    kind: &str,
    state: &str,
    last_changed_at: u64,
) -> ModerationEntry {
    ModerationEntry {
        pubkey: pubkey.clone(),
        kind: kind.to_string(),
        created_at: 1,
        state: state.to_string(),
        last_changed_at,
    }
}

fn bookmark_entry(post_id: &Id, state: &str, last_changed_at: u64) -> BookmarkEntry {
    BookmarkEntry {
        post_id: post_id.clone(),
        created_at: 1,
        state: state.to_string(),
        last_changed_at,
    }
}

fn device_entry(node_id: &Pubkey, name: &str) -> DeviceEntry {
    DeviceEntry {
        node_id: node_id.clone(),
        device_name: name.to_string(),
        added_at: 1,
    }
}

/// A device announcement of the identity with master seed `master_seed`, signed so that
/// `verify_linked_devices_announcement` accepts it.
fn signed_announcement(master_seed: u8, node_seed: u8, version: u64) -> LinkedDevicesAnnouncement {
    let master = iroh::SecretKey::from_bytes(&[master_seed; 32]);
    let mut announcement = LinkedDevicesAnnouncement {
        master_pubkey: Pubkey::from(master.public()),
        devices: vec![device_entry(&seeded_pk(node_seed), "device")],
        removed: vec![],
        version,
        signature: Signature::default(),
    };
    sign_linked_devices_announcement(&mut announcement, &master);
    announcement
}

#[tokio::test]
async fn linked_devices_insert_missing_keeps_existing_rows() {
    let s = test_storage().await;
    let (own, other, third) = (seeded_pk(1), seeded_pk(2), seeded_pk(3));
    s.upsert_linked_device(&own, "Linux", true, 10)
        .await
        .unwrap();

    let inserted = s
        .insert_missing_linked_devices(
            &[
                device_entry(&own, "renamed"),
                device_entry(&other, "Android"),
            ],
            0,
        )
        .await
        .unwrap();
    assert_eq!(inserted, 1);
    // A second call with one known and one new NodeId inserts only the new one.
    let inserted = s
        .insert_missing_linked_devices(
            &[
                device_entry(&other, "Android"),
                device_entry(&third, &"n".repeat(200)),
            ],
            0,
        )
        .await
        .unwrap();
    assert_eq!(inserted, 1);

    let devices = s.get_linked_devices().await.unwrap();
    assert_eq!(devices.len(), 3);
    let own_row = devices.iter().find(|d| d.node_id == own).unwrap();
    assert_eq!(own_row.device_name, "Linux");
    // A device name is stored with at most MAX_DEVICE_NAME_LEN bytes.
    let third_row = devices.iter().find(|d| d.node_id == third).unwrap();
    assert!(third_row.device_name.len() <= MAX_DEVICE_NAME_LEN);

    // Only rows of other devices are returned for device sync.
    let mut others = s.get_other_device_node_ids().await.unwrap();
    others.sort();
    let mut expected = vec![other.clone(), third];
    expected.sort();
    assert_eq!(others, expected);
    for (node_id, is_other) in [(&own, false), (&other, true), (&seeded_pk(4), false)] {
        assert_eq!(s.is_other_device(node_id).await.unwrap(), is_other);
    }
}

#[tokio::test]
async fn removed_device_is_not_stored_again() {
    let s = test_storage().await;
    let (own, other) = (seeded_pk(1), seeded_pk(2));
    s.upsert_linked_device(&own, "Linux", true, 1)
        .await
        .unwrap();
    s.insert_missing_linked_devices(&[device_entry(&other, "Android")], 0)
        .await
        .unwrap();

    // Only another stored device can be removed.
    assert!(!s.remove_linked_device(&own, 5).await.unwrap());
    assert!(!s.remove_linked_device(&seeded_pk(3), 5).await.unwrap());
    assert!(s.get_removed_device_ids().await.unwrap().is_empty());

    assert!(s.remove_linked_device(&other, 5).await.unwrap());
    assert!(!s.is_other_device(&other).await.unwrap());
    assert!(s.is_removed_device(&other).await.unwrap());
    assert_eq!(
        s.get_removed_device_ids().await.unwrap(),
        vec![other.clone()]
    );

    // A device list that still lists the removed device does not store it again.
    let inserted = s
        .insert_missing_linked_devices(&[device_entry(&other, "Android")], 0)
        .await
        .unwrap();
    assert_eq!(inserted, 0);
    assert_eq!(s.get_linked_devices().await.unwrap().len(), 1);
}

#[tokio::test]
async fn merged_removals_delete_rows_and_detect_the_local_device() {
    let s = test_storage().await;
    let (own, other, third) = (seeded_pk(1), seeded_pk(2), seeded_pk(3));
    s.upsert_linked_device(&own, "Linux", true, 1)
        .await
        .unwrap();
    s.insert_missing_linked_devices(&[device_entry(&other, "Android")], 0)
        .await
        .unwrap();

    let merged = s
        .merge_removed_devices(&[other.clone(), third.clone()], &own)
        .await
        .unwrap();
    assert_eq!(merged.devices_removed, 1);
    assert!(!merged.local_removed);
    assert!(s.is_removed_device(&third).await.unwrap());
    assert!(!s.is_other_device(&other).await.unwrap());

    // A list that removes the local device stores nothing.
    let fourth = seeded_pk(4);
    let merged = s
        .merge_removed_devices(&[fourth.clone(), own.clone()], &own)
        .await
        .unwrap();
    assert!(merged.local_removed);
    assert!(!s.is_removed_device(&fourth).await.unwrap());
    assert!(!s.is_removed_device(&own).await.unwrap());
}

#[tokio::test]
async fn removed_devices_keep_the_newest_records() {
    let s = test_storage().await;
    let own = seeded_pk(1);
    s.upsert_linked_device(&own, "Linux", true, 1)
        .await
        .unwrap();
    // More removals than the device list carries: all stay recorded.
    let count = MAX_REMOVED_DEVICES as u8 + 3;
    for i in 0..count {
        let node_id = seeded_pk(10 + i);
        s.insert_missing_linked_devices(&[device_entry(&node_id, "d")], 0)
            .await
            .unwrap();
        assert!(
            s.remove_linked_device(&node_id, 100 + u64::from(i))
                .await
                .unwrap()
        );
    }
    let ids = s.get_removed_device_ids().await.unwrap();
    let expected: Vec<Pubkey> = (0..count)
        .rev()
        .take(MAX_REMOVED_DEVICES)
        .map(|i| seeded_pk(10 + i))
        .collect();
    assert_eq!(ids, expected);
    assert!(s.is_removed_device(&seeded_pk(10)).await.unwrap());
    let inserted = s
        .insert_missing_linked_devices(&[device_entry(&seeded_pk(10), "d")], 0)
        .await
        .unwrap();
    assert_eq!(inserted, 0);
}

#[tokio::test]
async fn has_identity_data_detects_own_device_row_or_profile() {
    let s = test_storage().await;
    assert!(!s.has_identity_data().await.unwrap());

    // A row of another device alone does not count.
    s.upsert_linked_device(&seeded_pk(2), "Android", false, 1)
        .await
        .unwrap();
    assert!(!s.has_identity_data().await.unwrap());
    s.upsert_linked_device(&seeded_pk(1), "Linux", true, 1)
        .await
        .unwrap();
    assert!(s.has_identity_data().await.unwrap());

    let s = test_storage().await;
    s.save_profile(&seeded_pk(1), &make_profile("me"))
        .await
        .unwrap();
    assert!(s.has_identity_data().await.unwrap());
}

#[tokio::test]
async fn bookmark_removal_is_kept_as_a_row() {
    let s = test_storage().await;
    let post_id = Id::from([0xab; 16]);
    assert!(s.toggle_bookmark(&post_id).await.unwrap());
    assert!(!s.toggle_bookmark(&post_id).await.unwrap());
    assert!(!s.is_bookmarked(&post_id).await.unwrap());

    let lww = s.load_lww_state(&seeded_pk(1)).await.unwrap();
    assert_eq!(lww.bookmarks.len(), 1);
    assert_eq!(lww.bookmarks[0].state, "removed");
    assert!(lww.bookmarks[0].last_changed_at > 0);

    // Toggling again reuses the row.
    assert!(s.toggle_bookmark(&post_id).await.unwrap());
    assert!(s.is_bookmarked(&post_id).await.unwrap());
    let lww = s.load_lww_state(&seeded_pk(1)).await.unwrap();
    assert_eq!(lww.bookmarks.len(), 1);
    assert_eq!(lww.bookmarks[0].state, "active");
}

#[tokio::test]
async fn device_sync_does_not_undo_a_bookmark_removal() {
    let a = test_storage().await;
    let b = test_storage().await;
    let me = seeded_pk(1);
    let post_id = Id::from([0xcd; 16]);

    // Both devices hold the bookmark; device A then removes it.
    assert_eq!(
        b.merge_bookmarks_lww(&[bookmark_entry(&post_id, "active", 100)])
            .await
            .unwrap(),
        1
    );
    a.merge_bookmarks_lww(&[bookmark_entry(&post_id, "active", 100)])
        .await
        .unwrap();
    assert!(!a.toggle_bookmark(&post_id).await.unwrap());

    // B's older active row does not replace A's removal.
    let from_b = b.load_lww_state(&me).await.unwrap().bookmarks;
    assert_eq!(a.merge_bookmarks_lww(&from_b).await.unwrap(), 0);
    assert!(!a.is_bookmarked(&post_id).await.unwrap());

    // A's removal replaces B's active row.
    let from_a = a.load_lww_state(&me).await.unwrap().bookmarks;
    assert_eq!(b.merge_bookmarks_lww(&from_a).await.unwrap(), 1);
    assert!(!b.is_bookmarked(&post_id).await.unwrap());

    // Both devices now hold equal rows.
    assert_eq!(
        a.load_lww_state(&me).await.unwrap().digest(),
        b.load_lww_state(&me).await.unwrap().digest()
    );
}

fn request_entry(pubkey: &Pubkey, status: &str, decided_at: u64) -> FollowRequestEntry {
    FollowRequestEntry {
        pubkey: pubkey.clone(),
        timestamp: 1,
        status: status.to_string(),
        created_at: 1,
        expires_at: u64::MAX,
        decided_at,
    }
}

async fn request_status(s: &Storage, requester: &Pubkey) -> Option<String> {
    s.get_follow_requests(now_millis())
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.pubkey == requester)
        .map(|r| r.status)
}

#[tokio::test]
async fn merged_pending_requests_keep_the_pending_limit() {
    let s = test_storage().await;
    let me = seeded_pk(1);
    let limit = crate::constants::MAX_PENDING_FOLLOW_REQUESTS as usize;
    // More pending rows than the limit, as a sibling device holding evicted rows sends.
    let entries: Vec<FollowRequestEntry> = (0..limit + 20)
        .map(|i| {
            let key = iroh::SecretKey::from_bytes(&{
                let mut seed = [7u8; 32];
                seed[..8].copy_from_slice(&(i as u64).to_le_bytes());
                seed
            });
            let mut entry = request_entry(&Pubkey::from(key.public()), "pending", 0);
            entry.created_at = 1_000 + i as u64;
            entry
        })
        .collect();
    s.merge_follow_requests(&me, &entries).await.unwrap();
    s.merge_follow_requests(&me, &entries).await.unwrap();
    let pending = s.get_follow_requests(now_millis()).await.unwrap();
    assert_eq!(pending.len(), limit);
    // The oldest rows were evicted.
    assert!(pending.iter().all(|r| r.created_at >= 1_020));
}

#[tokio::test]
async fn merged_follow_request_keeps_the_later_decision() {
    let s = test_storage().await;
    let (me, requester) = (seeded_pk(1), seeded_pk(2));

    // A pending request is copied; an approval replaces it and records the follower.
    let merged = s
        .merge_follow_requests(&me, &[request_entry(&requester, "pending", 0)])
        .await
        .unwrap();
    assert_eq!(merged, 1);
    assert_eq!(
        request_status(&s, &requester).await,
        Some("pending".to_string())
    );
    s.merge_follow_requests(&me, &[request_entry(&requester, "approved", 100)])
        .await
        .unwrap();
    assert!(s.is_approved_follower(&requester).await.unwrap());
    assert!(s.is_follower(&me, &requester).await.unwrap());

    // An earlier decision and a pending copy do not replace it; a later one does.
    for entry in [
        request_entry(&requester, "denied", 50),
        request_entry(&requester, "pending", 0),
    ] {
        assert_eq!(s.merge_follow_requests(&me, &[entry]).await.unwrap(), 0);
    }
    assert_eq!(
        request_status(&s, &requester).await,
        Some("approved".to_string())
    );
    s.merge_follow_requests(&me, &[request_entry(&requester, "denied", 200)])
        .await
        .unwrap();
    assert_eq!(
        request_status(&s, &requester).await,
        Some("denied".to_string())
    );
    // The merged denial removed the follower record.
    assert!(!s.is_follower(&me, &requester).await.unwrap());

    // Own, unknown and expired entries are skipped.
    let mut expired = request_entry(&seeded_pk(3), "pending", 0);
    expired.expires_at = 1;
    let skipped = [
        request_entry(&me, "approved", 1),
        request_entry(&seeded_pk(4), "unknown", 1),
        expired,
    ];
    assert_eq!(s.merge_follow_requests(&me, &skipped).await.unwrap(), 0);
}

#[tokio::test]
async fn merge_follows_lww_newer_row_wins() {
    let s = test_storage().await;
    let (me, followee) = (seeded_pk(1), seeded_pk(2));

    assert_eq!(
        s.merge_follows_lww(&me, &[follow_entry(&followee, "active", 100)])
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(s.is_following(&me, &followee).await.unwrap());

    // An older timestamp does not replace the row, nor an equal one with the same state.
    for (state, changed) in [("removed", 50), ("active", 100)] {
        assert_eq!(
            s.merge_follows_lww(&me, &[follow_entry(&followee, state, changed)])
                .await
                .unwrap()
                .len(),
            0
        );
    }
    assert!(s.is_following(&me, &followee).await.unwrap());

    assert_eq!(
        s.merge_follows_lww(&me, &[follow_entry(&followee, "removed", 200)])
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(!s.is_following(&me, &followee).await.unwrap());
    let lww = s.load_lww_state(&me).await.unwrap();
    assert_eq!(lww.follows.len(), 1);
    assert_eq!(lww.follows[0].state, "removed");
    assert_eq!(lww.follows[0].last_changed_at, 200);
}

/// Two devices that stamped different changes of a row with the same time keep the same
/// row after one exchange, whichever order the rows are merged in, so their digests agree.
#[tokio::test]
async fn lww_rows_with_equal_times_converge() {
    let (a, b) = (test_storage().await, test_storage().await);
    let (me, peer) = (seeded_pk(1), seeded_pk(2));
    let post_id = Id::from([0xef; 16]);
    for (s, active) in [(&a, true), (&b, false)] {
        let (state, status) = if active {
            ("active", "approved")
        } else {
            ("removed", "denied")
        };
        s.merge_follows_lww(&me, &[follow_entry(&peer, state, 100)])
            .await
            .unwrap();
        s.merge_moderation_lww(&[moderation_entry(&peer, "mute", state, 100)])
            .await
            .unwrap();
        s.merge_bookmarks_lww(&[bookmark_entry(&post_id, state, 100)])
            .await
            .unwrap();
        s.merge_follow_requests(&me, &[request_entry(&peer, status, 100)])
            .await
            .unwrap();
    }
    assert!(a.is_follower(&me, &peer).await.unwrap());
    let (from_a, from_b) = (
        a.load_lww_state(&me).await.unwrap(),
        b.load_lww_state(&me).await.unwrap(),
    );
    assert_ne!(from_a.digest(), from_b.digest());

    // The exchange: each device merges the rows the other one had.
    for (s, other) in [(&a, &from_b), (&b, &from_a)] {
        s.merge_follows_lww(&me, &other.follows).await.unwrap();
        s.merge_moderation_lww(&other.moderation).await.unwrap();
        s.merge_bookmarks_lww(&other.bookmarks).await.unwrap();
        s.merge_follow_requests(&me, &other.follow_requests)
            .await
            .unwrap();
    }
    let (after_a, after_b) = (
        a.load_lww_state(&me).await.unwrap(),
        b.load_lww_state(&me).await.unwrap(),
    );
    assert_eq!(after_a.digest(), after_b.digest());
    // The removal and the denial win the tie on both devices.
    assert_eq!(after_a.follows[0].state, "removed");
    assert_eq!(after_a.moderation[0].state, "removed");
    assert_eq!(after_a.bookmarks[0].state, "removed");
    assert_eq!(after_a.follow_requests[0].status, "denied");
    assert!(!a.is_follower(&me, &peer).await.unwrap());

    // Another exchange writes nothing.
    assert!(
        a.merge_follows_lww(&me, &after_b.follows)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        a.merge_moderation_lww(&after_b.moderation).await.unwrap(),
        0
    );
    assert_eq!(a.merge_bookmarks_lww(&after_b.bookmarks).await.unwrap(), 0);
    assert_eq!(
        a.merge_follow_requests(&me, &after_b.follow_requests)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn merge_follows_lww_skips_invalid_entries_and_limits_timestamps() {
    let s = test_storage().await;
    let (me, followee) = (seeded_pk(1), seeded_pk(2));

    let merged = s
        .merge_follows_lww(
            &me,
            &[
                follow_entry(&me, "active", 100),
                follow_entry(&seeded_pk(3), "pending", 100),
            ],
        )
        .await
        .unwrap();
    assert!(merged.is_empty());
    assert!(s.load_lww_state(&me).await.unwrap().follows.is_empty());

    // A timestamp further ahead of the local clock than `MAX_TIMESTAMP_DRIFT_MS` is
    // stored as that limit, and a local change made afterwards is stamped above it.
    s.merge_follows_lww(&me, &[follow_entry(&followee, "active", u64::MAX)])
        .await
        .unwrap();
    let stored = s.load_lww_state(&me).await.unwrap().follows[0].last_changed_at;
    assert!(stored <= now_millis() + protocol::MAX_TIMESTAMP_DRIFT_MS);
    s.unfollow(&me, &followee).await.unwrap();
    let lww = s.load_lww_state(&me).await.unwrap();
    assert_eq!(lww.follows[0].state, "removed");
    assert!(lww.follows[0].last_changed_at > stored);
}

#[tokio::test]
async fn a_device_with_a_fast_clock_does_not_undo_a_later_change() {
    let (a, b) = (test_storage().await, test_storage().await);
    let (me, followee, requester) = (seeded_pk(1), seeded_pk(2), seeded_pk(3));
    let post_id = Id::from([0xcd; 16]);
    // Device B's clock is three minutes ahead: its changes carry stamps in A's future.
    let ahead = now_millis() + 3 * 60 * 1000;
    b.merge_follows_lww(&me, &[follow_entry(&followee, "active", ahead)])
        .await
        .unwrap();
    b.merge_moderation_lww(&[moderation_entry(&followee, "mute", "active", ahead)])
        .await
        .unwrap();
    b.merge_bookmarks_lww(&[bookmark_entry(&post_id, "active", ahead)])
        .await
        .unwrap();
    b.merge_follow_requests(&me, &[request_entry(&requester, "approved", ahead)])
        .await
        .unwrap();

    // A stores B's rows with their stamps, then reverses each of them.
    let from_b = b.load_lww_state(&me).await.unwrap();
    a.merge_follows_lww(&me, &from_b.follows).await.unwrap();
    a.merge_moderation_lww(&from_b.moderation).await.unwrap();
    a.merge_bookmarks_lww(&from_b.bookmarks).await.unwrap();
    a.merge_follow_requests(&me, &from_b.follow_requests)
        .await
        .unwrap();
    assert_eq!(
        a.load_lww_state(&me).await.unwrap().follows[0].last_changed_at,
        ahead
    );
    assert!(a.unfollow(&me, &followee).await.unwrap());
    a.unmute_user(&followee).await.unwrap();
    assert!(!a.toggle_bookmark(&post_id).await.unwrap());
    assert!(
        a.revoke_follower(&me, &requester, now_millis(), u64::MAX)
            .await
            .unwrap()
    );

    // B takes every change of A, and B's rows sent back do not undo them on A.
    let from_a = a.load_lww_state(&me).await.unwrap();
    assert_eq!(
        b.merge_follows_lww(&me, &from_a.follows)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(b.merge_moderation_lww(&from_a.moderation).await.unwrap(), 1);
    assert_eq!(b.merge_bookmarks_lww(&from_a.bookmarks).await.unwrap(), 1);
    assert_eq!(
        b.merge_follow_requests(&me, &from_a.follow_requests)
            .await
            .unwrap(),
        1
    );
    let from_b = b.load_lww_state(&me).await.unwrap();
    assert!(
        a.merge_follows_lww(&me, &from_b.follows)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(a.merge_moderation_lww(&from_b.moderation).await.unwrap(), 0);
    for storage in [&a, &b] {
        assert!(!storage.is_following(&me, &followee).await.unwrap());
        assert!(!storage.is_muted(&followee).await.unwrap());
        assert!(!storage.is_bookmarked(&post_id).await.unwrap());
        assert_eq!(
            request_status(storage, &requester).await,
            Some("denied".to_string())
        );
    }
    assert_eq!(
        from_b.digest(),
        a.load_lww_state(&me).await.unwrap().digest()
    );
}

#[tokio::test]
async fn merge_moderation_lww_newer_row_wins() {
    let s = test_storage().await;
    let target = seeded_pk(2);

    let merged = s
        .merge_moderation_lww(&[
            moderation_entry(&target, "mute", "active", 100),
            moderation_entry(&target, "block", "active", 100),
            moderation_entry(&target, "ban", "active", 100),
        ])
        .await
        .unwrap();
    assert_eq!(merged, 2);
    assert!(s.is_muted(&target).await.unwrap());
    assert!(s.is_blocked(&target).await.unwrap());

    // An older removal is ignored, a newer one is applied; the block row is unchanged.
    s.merge_moderation_lww(&[moderation_entry(&target, "mute", "removed", 50)])
        .await
        .unwrap();
    assert!(s.is_muted(&target).await.unwrap());
    s.merge_moderation_lww(&[moderation_entry(&target, "mute", "removed", 150)])
        .await
        .unwrap();
    assert!(!s.is_muted(&target).await.unwrap());
    assert!(s.is_blocked(&target).await.unwrap());
}

#[tokio::test]
async fn stale_device_lists_of_unrelated_users_are_pruned() {
    let s = test_storage().await;
    let me = seeded_pk(1);
    let followed = signed_announcement(20, 21, 5);
    let messaged = signed_announcement(30, 31, 5);
    let stranger = signed_announcement(40, 41, 5);
    for announcement in [&followed, &messaged, &stranger] {
        s.cache_peer_announcement(announcement, Some(&announcement.devices[0].node_id))
            .await
            .unwrap();
    }
    s.merge_follows_lww(&me, &[follow_entry(&followed.master_pubkey, "active", 100)])
        .await
        .unwrap();
    let conv_id = Storage::conversation_id(&me, &messaged.master_pubkey);
    s.insert_outgoing_dm(
        &make_stored_message(
            &id("m1"),
            &conv_id,
            &me,
            &messaged.master_pubkey,
            "hi",
            1000,
        ),
        "hi",
        "{}",
        0,
    )
    .await
    .unwrap();

    // Lists cached after the cutoff are kept.
    assert_eq!(s.prune_peer_announcements(&me, 0).await.unwrap(), 0);
    assert_eq!(s.prune_peer_announcements(&me, u64::MAX).await.unwrap(), 1);
    assert!(
        s.get_peer_transport_node_ids(&stranger.master_pubkey)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        s.get_master_pubkey_for_transport(&seeded_pk(41))
            .await
            .is_none()
    );
    for kept in [&followed, &messaged] {
        assert_eq!(
            s.get_peer_transport_node_ids(&kept.master_pubkey)
                .await
                .unwrap()
                .len(),
            1
        );
    }
}

#[tokio::test]
async fn followed_peer_announcements_are_exported_for_active_follows() {
    let s = test_storage().await;
    let me = seeded_pk(1);
    let followed = signed_announcement(20, 21, 5);
    let unfollowed = signed_announcement(30, 31, 5);
    let stranger = signed_announcement(40, 41, 5);
    for announcement in [&followed, &unfollowed, &stranger] {
        s.cache_peer_announcement(announcement, None).await.unwrap();
    }
    s.merge_follows_lww(
        &me,
        &[
            follow_entry(&followed.master_pubkey, "active", 100),
            follow_entry(&unfollowed.master_pubkey, "removed", 100),
        ],
    )
    .await
    .unwrap();

    let exported = s.get_followed_peer_announcements(&me).await.unwrap();
    assert_eq!(exported.len(), 1);
    assert_eq!(exported[0].master_pubkey, followed.master_pubkey);
    verify_linked_devices_announcement(&exported[0]).unwrap();
}

#[tokio::test]
async fn link_bundle_import_stores_rows_under_the_bundle_identity() {
    let s = test_storage().await;
    let me = seeded_pk(1);
    let (existing_node, own_node) = (seeded_pk(10), seeded_pk(11));
    let followed = signed_announcement(20, 21, 5);
    let not_followed = signed_announcement(30, 31, 5);
    let mut forged = signed_announcement(40, 41, 5);
    forged.devices[0].node_id = seeded_pk(42);
    let bookmarked = Id::from([0xab; 16]);
    let unbookmarked = Id::from([0xcd; 16]);

    // A Private profile last changed on a device whose clock is far ahead.
    let mut profile = make_profile("me");
    profile.visibility = Visibility::Private;
    profile.updated_at = now_millis() + 24 * 60 * 60 * 1000;
    let bundle = LinkBundleData {
        master_secret_key: String::new(),
        announcement: signed_announcement(1, 10, 5),
        profile: Some(profile),
        follows: vec![
            follow_entry(&followed.master_pubkey, "active", 100),
            follow_entry(&forged.master_pubkey, "active", 100),
            follow_entry(&seeded_pk(50), "removed", 100),
        ],
        moderation: vec![
            moderation_entry(&seeded_pk(60), "block", "active", 100),
            moderation_entry(&seeded_pk(61), "mute", "active", 100),
            moderation_entry(&seeded_pk(62), "mute", "removed", 100),
        ],
        bookmarks: vec![
            bookmark_entry(&bookmarked, "active", 100),
            bookmark_entry(&unbookmarked, "removed", 100),
        ],
        follow_requests: vec![],
        peer_announcements: vec![followed.clone(), not_followed.clone(), forged.clone()],
    };
    let own_device = device_entry(&own_node, "Android");

    // Importing twice gives the same rows: bookmarks are inserted, not toggled.
    for _ in 0..2 {
        s.import_link_bundle(&me, &own_device, &bundle)
            .await
            .unwrap();
    }

    // The profile is stored although its time is ahead of the clock, so the new
    // device does not read the user as Public.
    assert_eq!(
        s.get_profile(&me).await.unwrap().unwrap().display_name,
        "me"
    );
    assert_eq!(s.get_visibility(&me).await.unwrap(), Visibility::Private);

    let devices = s.get_linked_devices().await.unwrap();
    assert_eq!(devices.len(), 2);
    assert_eq!(
        s.get_other_device_node_ids().await.unwrap(),
        vec![existing_node]
    );
    assert!(s.has_identity_data().await.unwrap());

    let follows: Vec<Pubkey> = s
        .get_follows(&me)
        .await
        .unwrap()
        .into_iter()
        .map(|f| f.pubkey)
        .collect();
    assert_eq!(follows.len(), 2);
    assert!(follows.contains(&followed.master_pubkey));
    assert!(!follows.contains(&seeded_pk(50)));

    assert!(s.is_blocked(&seeded_pk(60)).await.unwrap());
    assert!(s.is_muted(&seeded_pk(61)).await.unwrap());
    assert!(!s.is_muted(&seeded_pk(62)).await.unwrap());

    assert!(s.is_bookmarked(&bookmarked).await.unwrap());
    assert!(!s.is_bookmarked(&unbookmarked).await.unwrap());

    // The transport NodeIds of a followed user come from its verified announcement.
    assert_eq!(
        s.get_peer_transport_node_ids(&followed.master_pubkey)
            .await
            .unwrap(),
        vec![seeded_pk(21)]
    );
    // Not followed: not stored. Followed but the signature does not verify: not stored.
    for master in [&not_followed.master_pubkey, &forged.master_pubkey] {
        assert!(
            s.get_peer_transport_node_ids(master)
                .await
                .unwrap()
                .is_empty()
        );
    }

    // The imported rows keep the change times of the bundle.
    let lww = s.load_lww_state(&me).await.unwrap();
    assert!(lww.follows.iter().all(|f| f.last_changed_at == 100));
    assert!(lww.bookmarks.iter().all(|b| b.last_changed_at == 100));
}

#[tokio::test]
async fn viewed_author_content_is_bounded() {
    use super::viewed_authors::{MAX_VIEWED_AUTHOR_ITEMS, MAX_VIEWED_AUTHORS};
    let s = test_storage().await;
    let me = seeded_pk(1);

    // Posts of one viewed author beyond the per-author limit: the oldest are deleted.
    let author = seeded_pk(2);
    let total = MAX_VIEWED_AUTHOR_ITEMS as u64 + 5;
    for i in 0..total {
        s.insert_post(&make_post(
            &Id::from(u128::from(i).to_be_bytes()),
            &author,
            1_000 + i,
        ))
        .await
        .unwrap();
    }
    assert_eq!(s.trim_author_content(&author).await.unwrap(), 5);
    assert_eq!(
        s.count_posts_by_author(&author).await.unwrap(),
        MAX_VIEWED_AUTHOR_ITEMS as u64
    );

    // Recording more viewed authors than the limit drops the one synced longest ago.
    let mut dropped = Vec::new();
    for i in 0..=MAX_VIEWED_AUTHORS as u64 {
        dropped.extend(
            s.record_viewed_author(&pk(&format!("author{i:03}")), 100 + i)
                .await
                .unwrap(),
        );
    }
    assert_eq!(dropped, vec![pk("author000")]);
    let old = s.take_viewed_authors_before(102).await.unwrap();
    assert_eq!(old, vec![pk("author001")]);

    // Content of a followed author is kept.
    s.follow(
        &me,
        &SocialGraphEntry {
            pubkey: author.clone(),
            followed_at: 1,
            is_online: false,
            last_seen: 0,
            first_seen: 0,
        },
    )
    .await
    .unwrap();
    assert_eq!(s.delete_content_unless_kept(&me, &author).await.unwrap(), 0);
    s.unfollow(&me, &author).await.unwrap();
    assert_eq!(
        s.delete_content_unless_kept(&me, &author).await.unwrap(),
        MAX_VIEWED_AUTHOR_ITEMS as u64
    );
}

/// Trimming the content of a viewed author marks the media of the deleted posts that
/// nothing else names, and the floor of the next sync follows what was kept.
#[tokio::test]
async fn trimming_a_viewed_author_marks_media_and_sets_the_sync_floor() {
    use super::viewed_authors::MAX_VIEWED_AUTHOR_ITEMS;
    let s = test_storage().await;
    let author = seeded_pk(2);
    let blob = |byte: u8| BlobHash::from([byte; 32]);
    let post_id = |i: u64| Id::from(u128::from(i).to_be_bytes());
    let total = MAX_VIEWED_AUTHOR_ITEMS as u64 + 2;
    assert_eq!(s.viewed_author_since(&author).await.unwrap(), 0);
    for i in 0..total {
        let mut post = make_post(&post_id(i), &author, 1_000 + i);
        // The two oldest carry media; the second's blob is also in a kept post.
        match i {
            0 => post.media = vec![attachment(1, Some(2))],
            1 => post.media = vec![attachment(3, None)],
            5 => post.media = vec![attachment(3, None)],
            _ => {}
        }
        s.insert_post(&post).await.unwrap();
    }
    // Below the limit no floor is set: older content may not have arrived yet.
    s.insert_post(&make_post(&id("other"), &seeded_pk(3), 1))
        .await
        .unwrap();
    assert_eq!(s.viewed_author_since(&seeded_pk(3)).await.unwrap(), 0);

    assert_eq!(s.trim_author_content(&author).await.unwrap(), 2);
    let mut marked = s.media_removal_marks().await.unwrap();
    marked.sort();
    assert_eq!(marked, [blob(1), blob(2)]);
    // The oldest kept post sets the floor.
    assert_eq!(s.viewed_author_since(&author).await.unwrap(), 1_002);

    // Interactions at their limit with a later oldest one raise it.
    for i in 0..MAX_VIEWED_AUTHOR_ITEMS as u64 {
        s.save_interaction(&make_interaction(
            &post_id(i),
            &author,
            &post_id(100_000 + i),
            &seeded_pk(3),
            5_000 + i,
        ))
        .await
        .unwrap();
    }
    assert_eq!(s.viewed_author_since(&author).await.unwrap(), 5_000);
}

/// Deleting the content of an author as an unfollow does deletes their interactions and
/// the deletions of both, and keeps what others did with their posts.
#[tokio::test]
async fn deleting_an_authors_content_deletes_their_interactions() {
    let s = test_storage().await;
    let author = pk("a");
    s.insert_post(&make_post(&id("p1"), &author, 1_000))
        .await
        .unwrap();
    s.save_interaction(&make_interaction(&id("l1"), &author, &id("x"), &pk("b"), 1))
        .await
        .unwrap();
    s.save_interaction(&make_interaction(
        &id("l2"),
        &pk("me"),
        &id("p1"),
        &author,
        1,
    ))
    .await
    .unwrap();
    for sql in [
        "INSERT INTO post_tombstones (author, id, signature, deleted_at) VALUES (?1, 'gone', '', 1)",
        "INSERT INTO interaction_tombstones (author, id, deleted_at) VALUES (?1, 'gone', 1)",
    ] {
        sqlx::query(sql)
            .bind(&author)
            .execute(s.pool())
            .await
            .unwrap();
    }
    assert_eq!(s.delete_author_content(&author).await.unwrap(), 1);
    assert_eq!(s.count_interactions_by_author(&author).await.unwrap(), 0);
    assert_eq!(s.count_interactions_by_author(&pk("me")).await.unwrap(), 1);
    assert_eq!(s.count_post_tombstones(&author).await.unwrap(), 0);
    assert!(
        s.get_interaction_tombstone_ids(&author, 10)
            .await
            .unwrap()
            .is_empty()
    );
}

/// Content of an author that is neither the local user, followed nor viewed is deleted
/// after a sync and at start; the others keep theirs.
#[tokio::test]
async fn content_of_authors_no_longer_followed_or_viewed_is_pruned() {
    let s = test_storage().await;
    let me = pk("me");
    for user in ["me", "followed", "viewed", "unfollowed", "liker"] {
        let author = pk(user);
        if user != "liker" {
            s.insert_post(&make_post(&id(&format!("{user}-post")), &author, 1_000))
                .await
                .unwrap();
        }
        s.save_interaction(&make_interaction(
            &id(&format!("{user}-like")),
            &author,
            &id("target"),
            &me,
            1_000,
        ))
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO interaction_tombstones (author, id, deleted_at) VALUES (?1, 'gone', 1)",
    )
    .bind(pk("gone"))
    .execute(s.pool())
    .await
    .unwrap();
    let entry = |name: &str| SocialGraphEntry {
        pubkey: pk(name),
        followed_at: 1,
        first_seen: 0,
        last_seen: 0,
        is_online: false,
    };
    s.follow(&me, &entry("followed")).await.unwrap();
    s.follow(&me, &entry("unfollowed")).await.unwrap();
    s.unfollow(&me, &pk("unfollowed")).await.unwrap();
    s.record_viewed_author(&pk("viewed"), 1).await.unwrap();

    // After a sync of the followed and the viewed author nothing is deleted.
    for user in ["me", "followed", "viewed"] {
        assert_eq!(
            s.delete_content_unless_kept(&me, &pk(user)).await.unwrap(),
            0
        );
    }
    assert_eq!(s.prune_unkept_content(&me).await.unwrap(), 3);
    for user in ["me", "followed", "viewed"] {
        assert_eq!(
            s.count_interactions_by_author(&pk(user)).await.unwrap(),
            1,
            "{user}"
        );
    }
    for user in ["unfollowed", "liker"] {
        assert_eq!(
            s.count_interactions_by_author(&pk(user)).await.unwrap(),
            0,
            "{user}"
        );
    }
    assert_eq!(s.count_posts_by_author(&pk("unfollowed")).await.unwrap(), 0);
    assert!(
        s.get_interaction_tombstone_ids(&pk("gone"), 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(s.prune_unkept_content(&me).await.unwrap(), 0);
}

/// A block keeps what is stored of the user, also after a sync that ran meanwhile and at
/// the next start, and nothing more of them is stored until the unblock.
#[tokio::test]
async fn a_block_keeps_the_stored_content_and_refuses_more() {
    let s = test_storage().await;
    let (me, author) = (pk("me"), pk("blocked"));
    let like = |name: &str| make_interaction(&id(name), &author, &id(name), &me, 1_000);
    assert!(
        s.insert_post(&make_post(&id("p1"), &author, 1_000))
            .await
            .unwrap()
    );
    assert!(s.save_interaction(&like("l1")).await.unwrap());
    s.block_user(&author).await.unwrap();

    assert_eq!(s.delete_content_unless_kept(&me, &author).await.unwrap(), 0);
    assert_eq!(s.prune_unkept_content(&me).await.unwrap(), 0);
    let late = make_post(&id("p2"), &author, 2_000);
    assert!(!s.insert_post(&late).await.unwrap());
    assert!(!s.save_interaction(&like("l2")).await.unwrap());
    assert_eq!(s.count_posts_by_author(&author).await.unwrap(), 1);
    assert_eq!(s.count_interactions_by_author(&author).await.unwrap(), 1);

    s.unblock_user(&author).await.unwrap();
    assert!(s.insert_post(&late).await.unwrap());
    assert_eq!(s.prune_unkept_content(&me).await.unwrap(), 1);
    assert_eq!(s.count_posts_by_author(&author).await.unwrap(), 0);
}

/// Two reposts of one post started at the same time store one.
#[tokio::test]
async fn a_post_is_reposted_once() {
    let s = test_storage().await;
    let repost = |name: &str, ts: u64| Post {
        content: String::new(),
        quote_of: Some(id("target")),
        quote_of_author: Some(pk("b")),
        ..make_post(&id(name), &pk("me"), ts)
    };
    let (first, second) = (repost("r1", 1), repost("r2", 2));
    let (a, b) = tokio::join!(s.insert_repost(&first), s.insert_repost(&second));
    assert!(a.unwrap() ^ b.unwrap());
    assert!(!s.insert_repost(&repost("r3", 3)).await.unwrap());
    // A quote is no repost.
    let mut quote = repost("q", 4);
    quote.content = "look".to_string();
    assert!(s.insert_repost(&quote).await.is_err());
    s.insert_post(&quote).await.unwrap();
    assert_eq!(s.count_posts_by_author(&pk("me")).await.unwrap(), 2);
}

#[tokio::test]
async fn evicted_requester_leaves_no_cached_identity() {
    let s = test_storage().await;
    let limit = crate::constants::MAX_PENDING_FOLLOW_REQUESTS;
    let first = signed_announcement(200, 201, 5);
    let requester = first.master_pubkey.clone();
    s.cache_peer_announcement(&first, Some(&first.devices[0].node_id))
        .await
        .unwrap();
    s.save_profile(&requester, &make_profile("first"))
        .await
        .unwrap();
    s.record_follow_request(&requester, 1, 1, u64::MAX)
        .await
        .unwrap();
    // A followed requester keeps its cached rows when its request is evicted.
    let followed = signed_announcement(210, 211, 5);
    s.cache_peer_announcement(&followed, None).await.unwrap();
    s.merge_follows_lww(
        &seeded_pk(1),
        &[follow_entry(&followed.master_pubkey, "active", 100)],
    )
    .await
    .unwrap();
    s.record_follow_request(&followed.master_pubkey, 1, 2, u64::MAX)
        .await
        .unwrap();

    for i in 0..limit {
        let key = iroh::SecretKey::from_bytes(&{
            let mut seed = [9u8; 32];
            seed[..8].copy_from_slice(&i.to_le_bytes());
            seed
        });
        s.record_follow_request(&Pubkey::from(key.public()), 1, 10 + i, u64::MAX)
            .await
            .unwrap();
    }
    assert!(s.get_profile(&requester).await.unwrap().is_none());
    assert!(
        s.get_peer_transport_node_ids(&requester)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        s.get_master_pubkey_for_transport(&first.devices[0].node_id)
            .await
            .is_none()
    );
    assert!(
        !s.get_peer_transport_node_ids(&followed.master_pubkey)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn messages_from_strangers_are_bounded() {
    use super::messaging::{MAX_STRANGER_CONVERSATIONS, MAX_STRANGER_MESSAGES};
    let s = test_storage().await;
    let id = |n: u64| Id::from(u128::from(n).to_be_bytes());

    // A stranger's messages beyond the limit are refused.
    for n in 0..MAX_STRANGER_MESSAGES as u64 {
        assert!(receive_message(&s, &id(n), &pk("bob"), "hi", 1_000 + n).await);
    }
    let conv_id = Storage::conversation_id(&pk("me"), &pk("bob"));
    let extra = make_stored_message(&id(999), &conv_id, &pk("bob"), &pk("me"), "hi", 2_000);
    assert_eq!(
        s.receive_dm_message(&pk("bob"), &extra, "hi")
            .await
            .unwrap(),
        ReceivedDm::Refused
    );
    assert!(s.is_stranger(&pk("me"), &pk("bob")).await.unwrap());
    // After a reply of the local user, the peer is no stranger.
    send_message(&s, &id(1_000), &pk("bob"), "hello", 3_000, 0).await;
    assert!(!s.is_stranger(&pk("me"), &pk("bob")).await.unwrap());
    assert!(receive_message(&s, &id(1_001), &pk("bob"), "hi", 4_000).await);

    // A followed peer is no stranger either.
    s.follow(
        &pk("me"),
        &SocialGraphEntry {
            pubkey: pk("dave"),
            followed_at: 1,
            first_seen: 0,
            last_seen: 0,
            is_online: false,
        },
    )
    .await
    .unwrap();
    assert!(!s.is_stranger(&pk("me"), &pk("dave")).await.unwrap());
    assert!(receive_message(&s, &id(2_000), &pk("dave"), "hi", 1).await);

    // An approved follower is no stranger; a pending request is no approval.
    s.record_follow_request(&pk("erin"), 1, 1, 1_000_000)
        .await
        .unwrap();
    assert!(s.is_stranger(&pk("me"), &pk("erin")).await.unwrap());
    assert!(
        s.approve_follow_request(&pk("me"), &pk("erin"), 2)
            .await
            .unwrap()
    );
    assert!(!s.is_stranger(&pk("me"), &pk("erin")).await.unwrap());
    assert!(receive_message(&s, &id(3_000), &pk("erin"), "hi", 2).await);

    // Stranger conversations beyond the limit evict the one with the oldest message. The
    // conversation of the approved follower is older than all of them and stays.
    for n in 0..=MAX_STRANGER_CONVERSATIONS as u64 {
        let peer = pk(&format!("stranger{n:03}"));
        assert!(receive_message(&s, &id(10_000 + n), &peer, "hi", 10_000 + n).await);
    }
    let peers: Vec<Pubkey> = s
        .get_conversations()
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.peer_pubkey)
        .collect();
    assert!(!peers.contains(&pk("stranger000")));
    assert!(peers.contains(&pk("stranger001")));
    assert!(peers.contains(&pk("bob")));
    assert!(peers.contains(&pk("dave")));
    assert!(peers.contains(&pk("erin")));
    assert_eq!(peers.len(), MAX_STRANGER_CONVERSATIONS as usize + 3);
}

/// Evicting a stranger conversation marks the media of its messages for removal, except
/// what something else stored names.
#[tokio::test]
async fn evicting_a_stranger_conversation_marks_its_media() {
    use super::messaging::MAX_STRANGER_CONVERSATIONS;
    let s = test_storage().await;
    let id = |n: u64| Id::from(u128::from(n).to_be_bytes());
    let blob = |byte: u8| BlobHash::from([byte; 32]);
    // A post names blob 3, which the evicted message names too.
    let mut post = make_post(&id(500), &pk("a"), 1);
    post.media = vec![attachment(3, None)];
    s.insert_post(&post).await.unwrap();
    let first = pk("stranger000");
    let conv_id = Storage::conversation_id(&pk("me"), &first);
    let mut message = make_stored_message(&id(1), &conv_id, &first, &pk("me"), "", 1_000);
    message.media = vec![attachment(1, Some(2)), attachment(3, None)];
    assert_eq!(
        s.receive_dm_message(&first, &message, "").await.unwrap(),
        ReceivedDm::Stored
    );
    for n in 1..=MAX_STRANGER_CONVERSATIONS as u64 {
        let peer = pk(&format!("stranger{n:03}"));
        assert!(receive_message(&s, &id(10 + n), &peer, "hi", 2_000 + n).await);
    }
    assert!(s.get_dm_messages_by_ids(&[id(1)]).await.unwrap().is_empty());
    let mut marked = s.media_removal_marks().await.unwrap();
    marked.sort();
    assert_eq!(marked, [blob(1), blob(2)]);
}

#[tokio::test]
async fn devices_learned_by_device_sync_sort_after_stored_devices() {
    let s = test_storage().await;
    s.upsert_linked_device(&pk("self"), "Linux", true, 100)
        .await
        .unwrap();
    s.upsert_linked_device(&pk("phone"), "Android", false, 200)
        .await
        .unwrap();
    // Another own device names a device with an early `added_at`.
    let early = protocol::DeviceEntry {
        node_id: pk("late"),
        device_name: "x".to_string(),
        added_at: 0,
    };
    s.insert_missing_linked_devices(&[early], 1_000)
        .await
        .unwrap();
    let order: Vec<Pubkey> = s
        .get_linked_devices()
        .await
        .unwrap()
        .into_iter()
        .map(|d| d.node_id)
        .collect();
    assert_eq!(order, ["self", "phone", "late"].map(pk));
}

#[tokio::test]
async fn pending_link_is_taken_once() {
    let s = test_storage().await;
    s.record_pending_link(&pk("new"), 1_000).await.unwrap();
    assert!(!s.take_pending_link(&pk("other"), 2_000).await.unwrap());
    assert!(s.take_pending_link(&pk("new"), 2_000).await.unwrap());
    assert!(!s.take_pending_link(&pk("new"), 2_000).await.unwrap());
}

/// A cleanup forgets the removal marks it read before it planned, not one made since.
#[tokio::test]
async fn only_the_removal_marks_a_cleanup_read_are_forgotten() {
    let s = test_storage().await;
    let blob = |byte: u8| BlobHash::from([byte; 32]);
    s.mark_media_for_removal(&[blob(1)]).await.unwrap();
    let read = s.media_removal_marks().await.unwrap();
    assert_eq!(read, [blob(1)]);
    // Marked while the cleanup ran.
    s.mark_media_for_removal(&[blob(2)]).await.unwrap();
    assert_eq!(s.forget_media_removals(&read).await.unwrap(), 1);
    assert_eq!(s.media_removal_marks().await.unwrap(), [blob(2)]);
}

/// Forgetting the expired downloads leaves the removal marks, which are older than any
/// time, for the cleanup that reads them.
#[tokio::test]
async fn forgetting_expired_downloads_keeps_the_removal_marks() {
    let s = test_storage().await;
    let blob = |byte: u8| BlobHash::from([byte; 32]);
    s.record_media_download(&blob(1), 1_000).await.unwrap();
    s.record_media_download(&blob(2), 5_000).await.unwrap();
    s.mark_media_for_removal(&[blob(3)]).await.unwrap();
    assert_eq!(s.forget_media_downloads_before(2_000).await.unwrap(), 1);
    assert_eq!(s.media_removal_marks().await.unwrap(), [blob(3)]);
    assert_eq!(s.media_downloaded_since(None).await.unwrap(), [blob(2)]);
}

/// The periodic device sync leaves out a device synced, or linked, since a time.
#[tokio::test]
async fn devices_synced_recently_are_not_due() {
    let s = test_storage().await;
    s.upsert_linked_device(&pk("self"), "Linux", true, 1)
        .await
        .unwrap();
    let entry = |name: &str| DeviceEntry {
        node_id: pk(name),
        device_name: name.to_string(),
        added_at: 2,
    };
    s.insert_missing_linked_devices(&[entry("phone"), entry("tablet")], 2)
        .await
        .unwrap();
    assert_eq!(
        s.get_other_device_node_ids_unsynced_since(1_000)
            .await
            .unwrap(),
        [pk("phone"), pk("tablet")]
    );
    s.record_device_synced(&pk("phone"), 1_500).await.unwrap();
    // The own device is never listed or changed.
    s.record_device_synced(&pk("self"), 1_500).await.unwrap();
    assert_eq!(
        s.get_other_device_node_ids_unsynced_since(1_000)
            .await
            .unwrap(),
        [pk("tablet")]
    );
    assert_eq!(
        s.get_other_device_node_ids_unsynced_since(2_000)
            .await
            .unwrap(),
        [pk("phone"), pk("tablet")]
    );
}
