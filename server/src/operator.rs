//! The operator's commands (`Command`): reading reports and removing users and posts.

use crate::Command;
use crate::media::{MediaFiles, remove_unreferenced};
use crate::storage::{Storage, StoredReport};
use std::fmt::Write;
use std::path::Path;

/// Run `command` on `storage` and return what it prints. The media files of what a
/// command removes are deleted from `data_dir` before it returns.
pub async fn run(storage: &Storage, data_dir: &Path, command: Command) -> anyhow::Result<String> {
    let mut out = String::new();
    let removes = matches!(command, Command::Ban { .. } | Command::RemovePost { .. });
    match command {
        Command::Reports { all } => {
            let reports = storage.list_reports(all).await?;
            if reports.is_empty() {
                out.push_str("no reports\n");
            }
            for report in &reports {
                write_report(&mut out, report);
            }
        }
        Command::Resolve { ids } => {
            let resolved = storage.resolve_reports(&ids).await?;
            writeln!(
                out,
                "{resolved} of {} reports marked as resolved",
                ids.len()
            )?;
        }
        Command::Ban { pubkey, reason } => {
            if storage.ban_user(&pubkey, &reason).await? {
                writeln!(out, "{pubkey} removed: registration and content deleted")?;
            } else {
                writeln!(
                    out,
                    "{pubkey} had no active registration; a registration is refused from now on"
                )?;
            }
            out.push_str("a running server stops following the user at its next periodic sync\n");
        }
        Command::Unban { pubkey } => {
            if storage.unban_user(&pubkey).await? {
                writeln!(out, "{pubkey} may register again")?;
            } else {
                writeln!(out, "{pubkey} was not removed")?;
            }
        }
        Command::Banned => {
            let banned = storage.list_banned().await?;
            if banned.is_empty() {
                out.push_str("no removed users\n");
            }
            for (pubkey, banned_at, reason) in banned {
                writeln!(out, "{pubkey}  {}  {reason:?}", utc(banned_at))?;
            }
        }
        Command::RemovePost { author, id } => {
            let removal = storage.remove_post(&author, &id).await?;
            let refused = if removal.newly_removed {
                "it is refused from now on"
            } else {
                "it was removed before and stays refused"
            };
            if removal.deleted {
                writeln!(out, "post {id} of {author} deleted; {refused}")?;
            } else {
                writeln!(out, "post {id} of {author} was not stored; {refused}")?;
            }
        }
    }
    // The pages stop serving the media with the removal; this deletes the files. Without
    // a media directory there is no file to delete, and none is created.
    if removes && let Some(files) = MediaFiles::existing(data_dir) {
        let deleted = remove_unreferenced(storage, &files).await?;
        if deleted > 0 {
            writeln!(out, "media files deleted: {deleted}")?;
        }
    }
    Ok(out)
}

/// One report as lines of text.
fn write_report(out: &mut String, report: &StoredReport) {
    let state = match report.resolved_at {
        Some(at) => format!("resolved {}", utc(at)),
        None => "open".to_string(),
    };
    let _ = writeln!(
        out,
        "#{}  {}  {}  via {}  {state}",
        report.id,
        utc(report.created_at),
        report.reason,
        report.source
    );
    let _ = writeln!(out, "    user     {}", report.target_pubkey);
    if let Some(post) = &report.target_post_id {
        let _ = writeln!(out, "    post     {post}");
        let _ = writeln!(out, "    page     /post/{}/{post}", report.target_pubkey);
    }
}

/// `timestamp_ms` as `YYYY-MM-DD HH:MM` in UTC.
fn utc(timestamp_ms: i64) -> String {
    let seconds = timestamp_ms.div_euclid(1000);
    let (days, second_of_day) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Days since 1970-01-01 to a date of the Gregorian calendar, with the year counted
    // from 1 March (Howard Hinnant, "chrono-Compatible Low-Level Date Algorithms").
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        second_of_day / 3600,
        second_of_day % 3600 / 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{
        ChangeError, RegistrationChange, RegistrationPolicy, Rejection, ReportOutcome,
    };
    use crate::test_util::{TestUser, attachment};
    use protocol::{Post, ReportReason, ReportRequest, Visibility, now_millis};

    const OPEN: RegistrationPolicy = RegistrationPolicy {
        registration_open: true,
        max_registered_users: 100,
    };

    /// Register `user` as public. Returns why the server refused, if it did.
    async fn register(storage: &Storage, user: &TestUser, timestamp: u64) -> Option<Rejection> {
        let request = user.registration("https://server.test", timestamp, Visibility::Public, None);
        match storage
            .apply_registration_change(&RegistrationChange::Register(&request), &OPEN)
            .await
        {
            Ok(_) => None,
            Err(ChangeError::Rejected(rejection)) => Some(rejection),
            Err(ChangeError::Storage(e)) => panic!("{e}"),
        }
    }

    /// Run `command` with a data directory of its own, without a media directory, which
    /// the command does not create.
    async fn run_in(storage: &Storage, command: Command) -> anyhow::Result<String> {
        let dir = crate::test_util::temp_dir("operator");
        let result = run(storage, &dir, command).await;
        assert!(!dir.join("media").exists());
        std::fs::remove_dir_all(&dir).unwrap();
        result
    }

    async fn insert(storage: &Storage, post: &Post) {
        storage
            .insert_posts(&post.author, std::slice::from_ref(post), 100)
            .await
            .unwrap();
    }

    #[test]
    fn timestamps_are_printed_in_utc() {
        assert_eq!(utc(0), "1970-01-01 00:00");
        assert_eq!(utc(951_782_399_000), "2000-02-28 23:59");
        assert_eq!(utc(951_782_400_000), "2000-02-29 00:00");
        assert_eq!(utc(1_797_163_530_000), "2026-12-13 12:05");
        assert_eq!(utc(-1000), "1969-12-31 23:59");
    }

    #[tokio::test]
    async fn the_operator_reads_resolves_and_acts_on_reports() {
        let storage = Storage::open_in_memory().await.unwrap();
        let user = TestUser::new(1);
        let now = now_millis();
        assert_eq!(register(&storage, &user, now).await, None);
        let post = user.post("hello", now);
        insert(&storage, &post).await;
        assert!(
            storage
                .get_post(&post.author, &post.id)
                .await
                .unwrap()
                .is_some()
        );

        let report = ReportRequest {
            target: user.master_pubkey.clone(),
            post: Some(post.id.clone()),
            reason: ReportReason::Spam,
        };
        let ReportOutcome::Stored(id) = storage.insert_report(&report, "web", 10).await.unwrap()
        else {
            panic!("the report was not stored");
        };

        let listed = run_in(&storage, Command::Reports { all: false })
            .await
            .unwrap();
        assert!(listed.contains(&format!("#{id}  ")), "{listed}");
        assert!(listed.contains("spam  via web  open"), "{listed}");
        assert!(listed.contains(&format!("/post/{}/{}", user.master_pubkey, post.id)));

        let removed = run_in(
            &storage,
            Command::RemovePost {
                author: user.master_pubkey.clone(),
                id: post.id.clone(),
            },
        )
        .await
        .unwrap();
        assert!(
            removed.ends_with("deleted; it is refused from now on\n"),
            "{removed}"
        );
        assert!(
            storage
                .get_post(&post.author, &post.id)
                .await
                .unwrap()
                .is_none()
        );
        // A removed post is not stored again.
        insert(&storage, &post).await;
        let again = run_in(
            &storage,
            Command::RemovePost {
                author: user.master_pubkey.clone(),
                id: post.id.clone(),
            },
        )
        .await
        .unwrap();
        assert!(
            again.ends_with("was not stored; it was removed before and stays refused\n"),
            "{again}"
        );
        assert!(
            storage
                .get_post(&post.author, &post.id)
                .await
                .unwrap()
                .is_none()
        );

        let resolved = run_in(&storage, Command::Resolve { ids: vec![id, 999] })
            .await
            .unwrap();
        assert_eq!(resolved, "1 of 2 reports marked as resolved\n");
        let open = run_in(&storage, Command::Reports { all: false })
            .await
            .unwrap();
        assert_eq!(open, "no reports\n");
        let all = run_in(&storage, Command::Reports { all: true })
            .await
            .unwrap();
        assert!(all.contains("resolved 20"), "{all}");
    }

    #[tokio::test]
    async fn reports_are_limited_within_an_hour_and_duplicates_are_not_stored() {
        let storage = Storage::open_in_memory().await.unwrap();
        for seed in 1..=5 {
            assert_eq!(
                register(&storage, &TestUser::new(seed), now_millis()).await,
                None
            );
        }
        let report = |seed: u8, reason: ReportReason| ReportRequest {
            target: TestUser::new(seed).master_pubkey,
            post: None,
            reason,
        };
        let insert = |report: ReportRequest, max: u32| {
            let storage = &storage;
            async move { storage.insert_report(&report, "api", max).await.unwrap() }
        };

        let ReportOutcome::Stored(first) = insert(report(1, ReportReason::Other), 2).await else {
            panic!("the first report was not stored");
        };
        // The same open report again is not stored and not counted.
        assert_eq!(
            insert(report(1, ReportReason::Other), 2).await,
            ReportOutcome::Duplicate(first)
        );
        // Another reason is another report.
        assert!(matches!(
            insert(report(1, ReportReason::Spam), 2).await,
            ReportOutcome::Stored(_)
        ));
        assert_eq!(
            insert(report(2, ReportReason::Other), 2).await,
            ReportOutcome::OverLimit
        );
        // Reports about the safety of children pass the hourly limit, and are not
        // counted against it; 0 closes reporting for them too.
        let ReportOutcome::Stored(child) = insert(report(3, ReportReason::ChildSafety), 2).await
        else {
            panic!("the child safety report was not stored");
        };
        assert_eq!(
            insert(report(3, ReportReason::ChildSafety), 2).await,
            ReportOutcome::Duplicate(child)
        );
        assert!(matches!(
            insert(report(4, ReportReason::ChildSafety), 2).await,
            ReportOutcome::Stored(_)
        ));
        assert_eq!(
            insert(report(5, ReportReason::ChildSafety), 0).await,
            ReportOutcome::OverLimit
        );
        assert_eq!(storage.list_reports(true).await.unwrap().len(), 4);

        // Once the first report is resolved, the same report is stored again.
        storage.resolve_reports(&[first]).await.unwrap();
        assert!(matches!(
            insert(report(1, ReportReason::Other), 3).await,
            ReportOutcome::Stored(id) if id != first
        ));
        // A report of a post of the user is not a duplicate of the report of the user,
        // and counts against the limit.
        let post = TestUser::new(1).post("hello", now_millis());
        storage
            .insert_posts(&post.author, std::slice::from_ref(&post), 100)
            .await
            .unwrap();
        let of_post = ReportRequest {
            post: Some(post.id),
            ..report(1, ReportReason::Other)
        };
        assert_eq!(insert(of_post, 3).await, ReportOutcome::OverLimit);
    }

    #[tokio::test]
    async fn reports_of_users_and_posts_the_server_does_not_know_are_not_stored() {
        let storage = Storage::open_in_memory().await.unwrap();
        let now = now_millis();
        let user = TestUser::new(1);
        let pk = &user.master_pubkey;
        let report = |target: &TestUser, post: Option<&Post>| ReportRequest {
            target: target.master_pubkey.clone(),
            post: post.map(|p| p.id.clone()),
            reason: ReportReason::Spam,
        };
        let outcome = |request: ReportRequest| {
            let storage = &storage;
            async move { storage.insert_report(&request, "api", 100).await.unwrap() }
        };
        let stored = |outcome: ReportOutcome| matches!(outcome, ReportOutcome::Stored(_));

        // Neither a user without a registration nor their post.
        let post = user.post("hello", now);
        assert_eq!(outcome(report(&user, None)).await, ReportOutcome::Unknown);
        assert_eq!(
            outcome(report(&user, Some(&post))).await,
            ReportOutcome::Unknown
        );

        // A registered user, their stored post, and a post they deleted.
        assert_eq!(register(&storage, &user, now).await, None);
        assert!(stored(outcome(report(&user, None)).await));
        assert_eq!(
            outcome(report(&user, Some(&post))).await,
            ReportOutcome::Unknown
        );
        insert(&storage, &post).await;
        assert!(stored(outcome(report(&user, Some(&post))).await));
        let deleted = user.post("deleted", now + 1);
        storage
            .apply_tombstones(pk, std::slice::from_ref(&deleted.id))
            .await
            .unwrap();
        assert!(stored(outcome(report(&user, Some(&deleted))).await));
        // The post of another user is not theirs.
        let other = TestUser::new(2);
        assert_eq!(register(&storage, &other, now).await, None);
        assert_eq!(
            outcome(report(&other, Some(&post))).await,
            ReportOutcome::Unknown
        );

        // A removed user and the posts the operator removed are known.
        storage.remove_post(pk, &post.id).await.unwrap();
        storage.ban_user(pk, "").await.unwrap();
        storage.resolve_reports(&[1, 2, 3]).await.unwrap();
        assert!(stored(outcome(report(&user, None)).await));
        assert!(stored(outcome(report(&user, Some(&post))).await));
        assert_eq!(
            outcome(report(&user, Some(&deleted))).await,
            ReportOutcome::Unknown
        );
        assert_eq!(storage.list_reports(true).await.unwrap().len(), 5);

        // Resolved reports are deleted once old enough; open ones are kept.
        assert_eq!(storage.prune_resolved_reports(0).await.unwrap(), 0);
        assert_eq!(storage.prune_resolved_reports(i64::MAX).await.unwrap(), 3);
        assert_eq!(storage.list_reports(true).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_removed_user_is_deleted_and_cannot_register_until_accepted_again() {
        let storage = Storage::open_in_memory().await.unwrap();
        let user = TestUser::new(1);
        let pubkey = user.master_pubkey.clone();
        let now = now_millis();
        assert_eq!(register(&storage, &user, now).await, None);
        insert(&storage, &user.post("hello", now)).await;
        assert_eq!(storage.get_feed(10, None, None).await.unwrap().len(), 1);

        let out = run_in(
            &storage,
            Command::Ban {
                pubkey: pubkey.clone(),
                reason: "spam".to_string(),
            },
        )
        .await
        .unwrap();
        assert!(out.contains("registration and content deleted"), "{out}");
        assert!(storage.get_user_info(&pubkey).await.unwrap().is_none());
        assert!(storage.get_feed(10, None, None).await.unwrap().is_empty());
        let banned = run_in(&storage, Command::Banned).await.unwrap();
        assert!(banned.contains(&pubkey.to_string()), "{banned}");
        assert!(banned.contains("\"spam\""), "{banned}");

        assert_eq!(
            register(&storage, &user, now + 1).await,
            Some(Rejection::Removed)
        );

        let unban = Command::Unban {
            pubkey: pubkey.clone(),
        };
        let out = run_in(&storage, unban).await.unwrap();
        assert!(out.contains("may register again"), "{out}");
        assert_eq!(register(&storage, &user, now + 2).await, None);
    }

    #[tokio::test]
    async fn removing_a_post_or_a_user_deletes_their_media_files() {
        let storage = Storage::open_in_memory().await.unwrap();
        let dir = crate::test_util::temp_dir("operator-media");
        let files = MediaFiles::open(&dir).unwrap();
        let user = TestUser::new(1);
        let now = now_millis();
        assert_eq!(register(&storage, &user, now).await, None);
        let first = user.post_with_media("one", now, vec![attachment(10, "a.jpg", false)]);
        let second = user.post_with_media("two", now + 1, vec![attachment(20, "b.jpg", false)]);
        insert(&storage, &first).await;
        insert(&storage, &second).await;
        storage.queue_named_media().await.unwrap();
        for post in [&first, &second] {
            let hash = &post.media[0].hash;
            files.write(hash, b"picture").await.unwrap();
            assert!(
                storage
                    .mark_media_stored(hash, "image/jpeg", 7)
                    .await
                    .unwrap()
            );
        }

        let remove = Command::RemovePost {
            author: user.master_pubkey.clone(),
            id: first.id.clone(),
        };
        let out = run(&storage, &dir, remove).await.unwrap();
        assert!(out.contains("media files deleted: 1"), "{out}");
        assert!(!files.path(&first.media[0].hash).exists());
        assert!(files.path(&second.media[0].hash).exists());

        let ban = Command::Ban {
            pubkey: user.master_pubkey.clone(),
            reason: String::new(),
        };
        let out = run(&storage, &dir, ban).await.unwrap();
        assert!(out.contains("media files deleted: 1"), "{out}");
        assert!(!files.path(&second.media[0].hash).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
