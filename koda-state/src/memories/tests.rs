use super::*;
use crate::db::Database;
use crate::session_store::{Role, SessionOrigin, SessionStore as _, source};
use tempfile::TempDir;

/// Codex's lease and retry delay, an hour each.
const HOUR: i64 = 3_600;

async fn setup() -> (Database, TempDir) {
    let tmp = TempDir::new().unwrap();
    let db = Database::open(&tmp.path().join("test.db")).await.unwrap();
    (db, tmp)
}

fn from(source: &str) -> SessionOrigin {
    SessionOrigin {
        source: Some(source.to_string()),
        ..Default::default()
    }
}

/// A session from `origin` that someone spoke in, last updated `ago`
/// before now (SQLite's modifier, such as `-7 hours`).
async fn session(db: &Database, tmp: &TempDir, origin: &SessionOrigin, ago: &str) -> String {
    let id = db
        .create_session_from("default", tmp.path(), origin)
        .await
        .unwrap();
    db.insert_message(&id, &Role::User, Some("fix the test"), None, None, None)
        .await
        .unwrap();
    touch(db, &id, ago).await;
    id
}

/// Set session `id`'s updated time to `ago` before now.
async fn touch(db: &Database, id: &str, ago: &str) {
    sqlx::query("UPDATE sessions SET last_accessed_at = datetime('now', ?) WHERE id = ?")
        .bind(ago)
        .bind(id)
        .execute(db.pool())
        .await
        .unwrap();
}

async fn updated(db: &Database, id: &str) -> i64 {
    db.get_session(id).await.unwrap().unwrap().updated_unix
}

/// Codex's defaults: two a pass, ten days back, six hours idle.
fn defaults() -> Stage1ClaimParams<'static> {
    Stage1ClaimParams {
        scan_limit: 5_000,
        max_claimed: 2,
        max_running: 2,
        max_age_days: 10,
        min_idle_hours: 6,
        allowed_sources: &[source::CLI, source::APP_SERVER],
        lease_seconds: HOUR,
    }
}

async fn claimed_ids(
    db: &Database,
    current: Option<&str>,
    params: Stage1ClaimParams<'_>,
) -> Vec<String> {
    let claims = db
        .memories()
        .claim_stage1_jobs(current, "worker", params)
        .await;
    claims
        .unwrap()
        .into_iter()
        .map(|claim| claim.session_id)
        .collect()
}

/// One column of session `id`'s job row, or `None` without a row.
async fn job<T>(db: &Database, id: &str, column: &str) -> Option<T>
where
    T: for<'r> sqlx::Decode<'r, sqlx::Sqlite> + sqlx::Type<sqlx::Sqlite> + Send + Unpin,
{
    let pool = db.memories().existing().await.unwrap()?;
    let sql = format!("SELECT {column} FROM jobs WHERE kind = ? AND job_key = ?");
    let row: Option<(T,)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(JOB_KIND_STAGE1)
        .bind(id)
        .fetch_optional(pool)
        .await
        .unwrap();
    row.map(|(value,)| value)
}

/// Change session `id`'s job row with `set`, an SQL assignment.
async fn set_job(db: &Database, id: &str, set: &str) {
    let sql = format!("UPDATE jobs SET {set} WHERE kind = ? AND job_key = ?");
    let changed = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(JOB_KIND_STAGE1)
        .bind(id)
        .execute(db.memories().open().await.unwrap())
        .await
        .unwrap();
    assert_eq!(changed.rows_affected(), 1, "{id} has a job");
}

async fn claim(db: &Database, id: &str, at: i64) -> Stage1JobClaimOutcome {
    db.memories()
        .try_claim_stage1_job(id, "worker", at, HOUR, 64)
        .await
        .unwrap()
}

async fn claim_token(db: &Database, id: &str, at: i64) -> String {
    match claim(db, id, at).await {
        Stage1JobClaimOutcome::Claimed { ownership_token } => ownership_token,
        other => panic!("{id} should be claimed: {other:?}"),
    }
}

/// Only a person's own, kept, idle, recent session is claimed: each way a
/// session falls outside that leaves it alone, and so does being the
/// session that started the pass.
#[tokio::test]
async fn only_a_persons_idle_recent_session_is_claimed() {
    let (db, tmp) = setup().await;
    let cli = from(source::CLI);
    let due = session(&db, &tmp, &cli, "-7 hours").await;
    let app = session(&db, &tmp, &from(source::APP_SERVER), "-8 hours").await;
    let current = session(&db, &tmp, &cli, "-9 hours").await;

    let mut left = Vec::new();
    for (why, origin, ago) in [
        ("a koda exec run", from(source::EXEC), "-7 hours"),
        (
            "a sub-agent's by source",
            from(source::SUB_AGENT),
            "-7 hours",
        ),
        ("no source recorded", SessionOrigin::default(), "-7 hours"),
        (
            "ephemeral",
            SessionOrigin {
                ephemeral: true,
                ..cli.clone()
            },
            "-7 hours",
        ),
        (
            "a sub-agent's by parent",
            SessionOrigin {
                parent_session_id: Some(due.clone()),
                ..cli.clone()
            },
            "-7 hours",
        ),
        ("used an hour ago", cli.clone(), "-1 hours"),
        ("used just under six hours ago", cli.clone(), "-359 minutes"),
        ("eleven days old", cli.clone(), "-11 days"),
    ] {
        left.push((why, session(&db, &tmp, &origin, ago).await));
    }
    let archived = session(&db, &tmp, &cli, "-7 hours").await;
    db.archive_session(&archived).await.unwrap();
    left.push(("archived", archived));
    let confidential = session(&db, &tmp, &cli, "-7 hours").await;
    db.set_session_confidential(&confidential, true)
        .await
        .unwrap();
    left.push(("confidential", confidential));
    // Nobody spoke in it: no preview.
    let silent = db
        .create_session_from("default", tmp.path(), &cli)
        .await
        .unwrap();
    touch(&db, &silent, "-7 hours").await;
    left.push(("no preview", silent));

    let params = Stage1ClaimParams {
        max_claimed: 64,
        max_running: 64,
        ..defaults()
    };
    let claimed = claimed_ids(&db, Some(&current), params).await;
    assert_eq!(claimed, [due.clone(), app.clone()], "newest first");
    for (why, id) in &left {
        assert_eq!(job::<String>(&db, id, "status").await, None, "{why}");
    }
    assert_eq!(job::<String>(&db, &current, "status").await, None);
    assert_eq!(
        job::<String>(&db, &due, "worker_id").await.as_deref(),
        Some("worker")
    );

    // With no session to leave out, the one that started the last pass
    // is due like any other.
    assert_eq!(claimed_ids(&db, None, params).await, [current]);
}

/// A pass claims the newest sessions up to its number, and no more jobs
/// run at once than that, whoever claims; the next pass takes the rest
/// once those are done.
#[tokio::test]
async fn a_pass_claims_its_number_newest_first() {
    let (db, tmp) = setup().await;
    let cli = from(source::CLI);
    let oldest = session(&db, &tmp, &cli, "-3 days").await;
    let newest = session(&db, &tmp, &cli, "-7 hours").await;
    let middle = session(&db, &tmp, &cli, "-1 days").await;

    let first = db
        .memories()
        .claim_stage1_jobs(None, "a", defaults())
        .await
        .unwrap();
    let ids: Vec<&str> = first.iter().map(|c| c.session_id.as_str()).collect();
    assert_eq!(ids, [newest.as_str(), middle.as_str()]);
    // Another Koda's pass finds two running: it may start none.
    assert!(claimed_ids(&db, None, defaults()).await.is_empty());
    assert_eq!(job::<String>(&db, &oldest, "status").await, None);

    for claim in &first {
        let stored = db
            .memories()
            .mark_stage1_job_succeeded(
                &claim.session_id,
                &claim.ownership_token,
                claim.source_updated_at,
                "summary",
                Some("slug"),
            )
            .await
            .unwrap();
        assert!(stored);
    }
    assert_eq!(claimed_ids(&db, None, defaults()).await, [oldest]);
}

/// A claim holds for its lease: a second claimant is turned away while
/// it runs and takes the job over once the lease has run out, and then
/// the first can no longer finish it.
#[tokio::test]
async fn a_second_claimant_waits_for_the_lease_to_run_out() {
    let (db, tmp) = setup().await;
    let id = session(&db, &tmp, &from(source::CLI), "-7 hours").await;
    let at = updated(&db, &id).await;

    let first = claim_token(&db, &id, at).await;
    let lease: i64 = job(&db, &id, "lease_until").await.unwrap();
    let started: i64 = job(&db, &id, "started_at").await.unwrap();
    assert_eq!(lease - started, HOUR);
    assert_eq!(
        claim(&db, &id, at).await,
        Stage1JobClaimOutcome::SkippedRunning
    );

    set_job(&db, &id, "lease_until = started_at - 1").await;
    let second = claim_token(&db, &id, at).await;
    assert_ne!(first, second);

    let stored = db
        .memories()
        .mark_stage1_job_succeeded(&id, &first, at, "stale", None);
    assert!(!stored.await.unwrap(), "the first claim lost the job");
    assert_eq!(db.memories().stage1_output(&id).await.unwrap(), None);
    let failed = db
        .memories()
        .mark_stage1_job_failed(&id, &first, "late", HOUR);
    assert!(!failed.await.unwrap());
    assert!(!db.memories().release_stage1_job(&id, &first).await.unwrap());

    let stored =
        db.memories()
            .mark_stage1_job_succeeded(&id, &second, at, "kept", Some("fix-test"));
    assert!(stored.await.unwrap());
    let output = db.memories().stage1_output(&id).await.unwrap().unwrap();
    assert_eq!(
        (
            output.session_summary.as_str(),
            output.session_slug.as_deref(),
            output.source_updated_at,
            output.usage_count,
            output.last_usage,
        ),
        ("kept", Some("fix-test"), at, None, None)
    );
}

/// Two claims made at the same moment: one wins.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn of_two_claims_at_once_one_wins() {
    let (db, tmp) = setup().await;
    let id = session(&db, &tmp, &from(source::CLI), "-7 hours").await;
    let at = updated(&db, &id).await;
    // A second connection pool on the same file, as another process has.
    let other = Database::open(&tmp.path().join("test.db")).await.unwrap();
    let (a, b) = tokio::join!(claim(&db, &id, at), claim(&other, &id, at));
    let won = [&a, &b]
        .iter()
        .filter(|outcome| matches!(outcome, Stage1JobClaimOutcome::Claimed { .. }))
        .count();
    assert_eq!(won, 1, "{a:?} {b:?}");
    assert!(
        [&a, &b].contains(&&Stage1JobClaimOutcome::SkippedRunning),
        "{a:?} {b:?}"
    );
}

/// A failure waits out its retry delay and uses up one of three tries;
/// after the third the session is left alone until it changes, and then
/// its tries start again.
#[tokio::test]
async fn a_failed_job_is_retried_three_times_then_waits_for_a_change() {
    let (db, tmp) = setup().await;
    let id = session(&db, &tmp, &from(source::CLI), "-7 hours").await;
    let at = updated(&db, &id).await;

    for tries_left in [2, 1, 0] {
        let token = claim_token(&db, &id, at).await;
        let failed = db
            .memories()
            .mark_stage1_job_failed(&id, &token, "no answer", HOUR);
        assert!(failed.await.unwrap());
        assert_eq!(
            job::<i64>(&db, &id, "retry_remaining").await,
            Some(tries_left)
        );
        assert_eq!(
            job::<String>(&db, &id, "last_error").await.as_deref(),
            Some("no answer")
        );
        let retry_at: i64 = job(&db, &id, "retry_at").await.unwrap();
        let finished: i64 = job(&db, &id, "finished_at").await.unwrap();
        assert_eq!(retry_at - finished, HOUR);
        if tries_left > 0 {
            assert_eq!(
                claim(&db, &id, at).await,
                Stage1JobClaimOutcome::SkippedRetryBackoff
            );
            // An hour later.
            set_job(&db, &id, "retry_at = finished_at - 1").await;
        }
    }
    assert_eq!(
        claim(&db, &id, at).await,
        Stage1JobClaimOutcome::SkippedRetryExhausted
    );
    set_job(&db, &id, "retry_at = finished_at - 1").await;
    assert_eq!(
        claim(&db, &id, at).await,
        Stage1JobClaimOutcome::SkippedRetryExhausted,
        "the delay passing gives no fourth try"
    );
    assert!(claimed_ids(&db, None, defaults()).await.is_empty());

    // The session is used again: a new input, and three tries with it,
    // without waiting for the retry time.
    let token = claim_token(&db, &id, at + 60).await;
    assert_eq!(job::<i64>(&db, &id, "retry_remaining").await, Some(3));
    assert_eq!(job::<Option<i64>>(&db, &id, "retry_at").await, Some(None));
    let failed = db
        .memories()
        .mark_stage1_job_failed(&id, &token, "no answer", HOUR);
    assert!(failed.await.unwrap());
    assert_eq!(
        claim(&db, &id, at + 120).await,
        Stage1JobClaimOutcome::Claimed {
            ownership_token: job(&db, &id, "ownership_token").await.unwrap()
        },
        "a newer input doesn't wait out the delay"
    );
}

/// A success is the job's watermark: the session isn't claimed again
/// until it has changed, and then its row is replaced. A job that found
/// nothing is done the same way, and takes an earlier row with it.
#[tokio::test]
async fn a_done_session_is_extracted_again_only_once_it_changes() {
    let (db, tmp) = setup().await;
    let id = session(&db, &tmp, &from(source::CLI), "-2 days").await;
    let first = updated(&db, &id).await;
    let params = Stage1ClaimParams {
        min_idle_hours: 0,
        ..defaults()
    };

    let token = claim_token(&db, &id, first).await;
    let stored = db
        .memories()
        .mark_stage1_job_succeeded(&id, &token, first, "first", Some("one"));
    assert!(stored.await.unwrap());
    assert_eq!(
        job::<i64>(&db, &id, "last_success_watermark").await,
        Some(first)
    );
    assert_eq!(
        job::<String>(&db, &id, "status").await.as_deref(),
        Some("done")
    );
    assert_eq!(
        claim(&db, &id, first).await,
        Stage1JobClaimOutcome::SkippedUpToDate
    );
    assert!(claimed_ids(&db, None, params).await.is_empty());

    // Resumed a day later.
    touch(&db, &id, "-1 days").await;
    let second = updated(&db, &id).await;
    let claims = db
        .memories()
        .claim_stage1_jobs(None, "worker", params)
        .await
        .unwrap();
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].source_updated_at, second);
    let stored = db.memories().mark_stage1_job_succeeded(
        &id,
        &claims[0].ownership_token,
        second,
        "second",
        None,
    );
    assert!(stored.await.unwrap());
    let output = db.memories().stage1_output(&id).await.unwrap().unwrap();
    assert_eq!(
        (
            output.session_summary.as_str(),
            output.session_slug,
            output.source_updated_at
        ),
        ("second", None, second)
    );

    // Used again, and this time nothing merits keeping.
    touch(&db, &id, "-1 hours").await;
    let third = updated(&db, &id).await;
    let token = claim_token(&db, &id, third).await;
    let done = db
        .memories()
        .mark_stage1_job_succeeded_no_output(&id, &token);
    assert!(done.await.unwrap());
    assert_eq!(db.memories().stage1_output(&id).await.unwrap(), None);
    assert_eq!(
        job::<i64>(&db, &id, "last_success_watermark").await,
        Some(third)
    );
    assert_eq!(
        claim(&db, &id, third).await,
        Stage1JobClaimOutcome::SkippedUpToDate
    );
    assert!(claimed_ids(&db, None, params).await.is_empty());

    // A row stored from a newer state of the session is as good as a
    // watermark: a job row lost with it changes nothing.
    touch(&db, &id, "-30 minutes").await;
    let fourth = updated(&db, &id).await;
    let token = claim_token(&db, &id, fourth).await;
    let stored = db
        .memories()
        .mark_stage1_job_succeeded(&id, &token, fourth, "fourth", None);
    assert!(stored.await.unwrap());
    sqlx::query("DELETE FROM jobs")
        .execute(db.memories().open().await.unwrap())
        .await
        .unwrap();
    assert_eq!(
        claim(&db, &id, fourth).await,
        Stage1JobClaimOutcome::SkippedUpToDate
    );
    assert!(claimed_ids(&db, None, params).await.is_empty());
}

/// A job given back unfinished can be claimed again at once, with the
/// tries it had.
#[tokio::test]
async fn a_released_job_is_claimed_again_at_once() {
    let (db, tmp) = setup().await;
    let id = session(&db, &tmp, &from(source::CLI), "-7 hours").await;
    let at = updated(&db, &id).await;
    let token = claim_token(&db, &id, at).await;
    assert!(
        db.memories()
            .mark_stage1_job_failed(&id, &token, "x", 0)
            .await
            .unwrap()
    );
    let token = claim_token(&db, &id, at).await;

    assert!(db.memories().release_stage1_job(&id, &token).await.unwrap());
    assert_eq!(
        job::<String>(&db, &id, "status").await.as_deref(),
        Some("pending")
    );
    assert_eq!(job::<i64>(&db, &id, "retry_remaining").await, Some(2));
    assert_eq!(
        job::<Option<i64>>(&db, &id, "lease_until").await,
        Some(None)
    );
    assert_eq!(claimed_ids(&db, None, defaults()).await, [id.as_str()]);
    assert_eq!(job::<i64>(&db, &id, "retry_remaining").await, Some(2));
}

/// Deleting a session takes what was extracted from it and its job.
/// Marking it confidential does too, so a claim still running on it
/// stores nothing, and it is never claimed while marked. Archiving keeps
/// what was extracted, and the session is not extracted from again.
#[tokio::test]
async fn deleting_or_marking_a_session_takes_its_memory_and_archiving_keeps_it() {
    let (db, tmp) = setup().await;
    let cli = from(source::CLI);
    let extracted = async |ago: &str| {
        let id = session(&db, &tmp, &cli, ago).await;
        let at = updated(&db, &id).await;
        let token = claim_token(&db, &id, at).await;
        let stored = db
            .memories()
            .mark_stage1_job_succeeded(&id, &token, at, "summary", None);
        assert!(stored.await.unwrap());
        id
    };
    let rows = async |id: &str| {
        let output = db.memories().stage1_output(id).await.unwrap().is_some();
        (output, job::<String>(&db, id, "status").await.is_some())
    };

    let deleted = extracted("-7 hours").await;
    let kept = extracted("-7 hours").await;
    assert!(db.delete_session(&deleted).await.unwrap());
    assert_eq!(rows(&deleted).await, (false, false));
    assert_eq!(rows(&kept).await, (true, true), "another session's stay");

    // Marked while a pass has it claimed again after a resume.
    let marked = extracted("-2 days").await;
    touch(&db, &marked, "-7 hours").await;
    let at = updated(&db, &marked).await;
    let running = claim_token(&db, &marked, at).await;
    db.set_session_confidential(&marked, true).await.unwrap();
    assert_eq!(rows(&marked).await, (false, false));
    let stored = db
        .memories()
        .mark_stage1_job_succeeded(&marked, &running, at, "leak", None);
    assert!(!stored.await.unwrap(), "the claim went with the mark");
    assert_eq!(rows(&marked).await, (false, false));
    assert_eq!(
        claim(&db, &marked, at).await,
        Stage1JobClaimOutcome::SkippedIneligible
    );
    // Unmarked, it is due again from the start.
    db.set_session_confidential(&marked, false).await.unwrap();
    assert_eq!(claimed_ids(&db, None, defaults()).await, [marked.as_str()]);

    // Marked as the user marks it, forks included.
    let source_session = extracted("-7 hours").await;
    let fork = db
        .fork_session(&source_session, "fork", tmp.path(), &cli)
        .await
        .unwrap();
    touch(&db, &fork, "-7 hours").await;
    let at = updated(&db, &fork).await;
    let token = claim_token(&db, &fork, at).await;
    let stored = db
        .memories()
        .mark_stage1_job_succeeded(&fork, &token, at, "summary", None);
    assert!(stored.await.unwrap());
    db.mark_confidential_with_forks(&source_session)
        .await
        .unwrap();
    assert_eq!(rows(&source_session).await, (false, false));
    assert_eq!(rows(&fork).await, (false, false));

    let archived = extracted("-2 days").await;
    db.archive_session(&archived).await.unwrap();
    assert_eq!(rows(&archived).await, (true, true));
    touch(&db, &archived, "-7 hours").await;
    assert_eq!(
        claim(&db, &archived, updated(&db, &archived).await).await,
        Stage1JobClaimOutcome::SkippedIneligible
    );
}

/// Rows not used for the given days go, the stalest first and no more
/// than asked; a row used since stays, and a pruned session isn't
/// extracted again.
#[tokio::test]
async fn unused_rows_are_pruned_and_not_extracted_again() {
    let (db, tmp) = setup().await;
    let cli = from(source::CLI);
    let mut ids = Vec::new();
    for ago in ["-50 days", "-40 days", "-35 days", "-5 days"] {
        let id = session(&db, &tmp, &cli, ago).await;
        let at = updated(&db, &id).await;
        let token = claim_token(&db, &id, at).await;
        let stored = db
            .memories()
            .mark_stage1_job_succeeded(&id, &token, at, "summary", None);
        assert!(stored.await.unwrap());
        ids.push(id);
    }
    // The second was used yesterday.
    sqlx::query(
        "UPDATE stage1_outputs
            SET usage_count = 1, last_usage = CAST(strftime('%s', 'now', '-1 days') AS INTEGER)
          WHERE session_id = ?",
    )
    .bind(&ids[1])
    .execute(db.memories().open().await.unwrap())
    .await
    .unwrap();

    let stored = async || {
        let mut stored = Vec::new();
        for (index, id) in ids.iter().enumerate() {
            if db.memories().stage1_output(id).await.unwrap().is_some() {
                stored.push(index);
            }
        }
        stored
    };
    assert_eq!(
        db.memories()
            .prune_stage1_outputs_for_retention(30, 1)
            .await
            .unwrap(),
        1
    );
    assert_eq!(stored().await, [1, 2, 3], "the stalest went first");
    assert_eq!(
        db.memories()
            .prune_stage1_outputs_for_retention(30, 200)
            .await
            .unwrap(),
        1
    );
    assert_eq!(stored().await, [1, 3]);
    assert_eq!(
        db.memories()
            .prune_stage1_outputs_for_retention(30, 200)
            .await
            .unwrap(),
        0
    );

    let params = Stage1ClaimParams {
        max_age_days: 90,
        ..defaults()
    };
    assert!(claimed_ids(&db, None, params).await.is_empty());
}

/// Session `id` marked confidential in the sessions' database alone, as
/// if Koda had stopped before the cleanup that follows the mark.
async fn mark_without_cleanup(db: &Database, id: &str) {
    sqlx::query("UPDATE sessions SET confidential = 1 WHERE id = ?")
        .bind(id)
        .execute(db.pool())
        .await
        .unwrap();
}

/// Session `id` deleted from the sessions' database alone, the same way.
async fn delete_without_cleanup(db: &Database, id: &str) {
    for sql in [
        "DELETE FROM messages WHERE session_id = ?",
        "DELETE FROM sessions WHERE id = ?",
    ] {
        sqlx::query(sql).bind(id).execute(db.pool()).await.unwrap();
    }
}

/// The store's file is made when a pass first has a session to claim,
/// and not before: not by a pass with nothing to claim, by a read, by a
/// cleanup, or by deleting or marking a session. Once made it is the
/// owner's only, at its own schema version, and the sessions' database
/// has neither its tables nor a new version.
#[tokio::test]
async fn the_file_is_made_only_when_a_pass_has_a_session_to_claim() {
    let (db, tmp) = setup().await;
    let store = db.memories();
    let path = tmp.path().join("memories_1.db");
    assert_eq!(store.path(), path);
    let cli = from(source::CLI);

    assert!(claimed_ids(&db, None, defaults()).await.is_empty());
    let exec = session(&db, &tmp, &from(source::EXEC), "-7 hours").await;
    let fresh = session(&db, &tmp, &cli, "-1 hours").await;
    let doomed = session(&db, &tmp, &cli, "-1 hours").await;
    assert!(claimed_ids(&db, None, defaults()).await.is_empty());
    assert_eq!(store.stage1_output(&fresh).await.unwrap(), None);
    assert_eq!(store.stage1_job(&fresh).await.unwrap(), None);
    assert_eq!(
        store
            .prune_stage1_outputs_for_retention(30, 200)
            .await
            .unwrap(),
        0
    );
    assert_eq!(store.forget_stale_sessions().await.unwrap(), 0);
    store.forget_sessions(&[fresh.as_str()]).await.unwrap();
    db.set_session_confidential(&exec, true).await.unwrap();
    db.mark_confidential_with_forks(&fresh).await.unwrap();
    assert!(db.delete_session(&doomed).await.unwrap());
    assert!(!path.exists(), "nothing needed the file");

    let due = session(&db, &tmp, &cli, "-7 hours").await;
    assert_eq!(claimed_ids(&db, None, defaults()).await, [due.as_str()]);
    assert!(path.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let pool = store.open().await.unwrap();
    let (version,): (i64,) = sqlx::query_as("PRAGMA user_version")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let tables = async |pool: &SqlitePool| {
        let tables: Vec<(String,)> = sqlx::query_as(
            "SELECT name FROM sqlite_schema
              WHERE type = 'table' AND name IN ('jobs', 'stage1_outputs') ORDER BY name",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        tables.len()
    };
    assert_eq!(tables(pool).await, 2);
    assert_eq!(tables(db.pool()).await, 0, "not in the sessions' database");
    let (sessions_version,): (i64,) = sqlx::query_as("PRAGMA user_version")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(sessions_version, 5, "the sessions' schema is as it was");

    // Another Koda opening the same folder finds the file and its rows.
    let other = Database::open(&tmp.path().join("test.db")).await.unwrap();
    let job = other.memories().stage1_job(&due).await.unwrap().unwrap();
    assert_eq!((job.status.as_str(), job.retry_remaining), ("running", 3));
}

/// What a crash between a session's deletion or mark and its cleanup
/// leaves behind goes with the next sweep: the rows of a session that is
/// gone, and of one that is confidential, a job still running among them.
/// A kept session's rows stay, and so do an archived one's.
#[tokio::test]
async fn rows_left_by_a_crash_before_the_cleanup_are_swept() {
    let (db, tmp) = setup().await;
    let store = db.memories();
    let cli = from(source::CLI);
    let extracted = async || {
        let id = session(&db, &tmp, &cli, "-7 hours").await;
        let at = updated(&db, &id).await;
        let token = claim_token(&db, &id, at).await;
        let stored = store.mark_stage1_job_succeeded(&id, &token, at, "summary", None);
        assert!(stored.await.unwrap());
        id
    };
    let rows = async |id: &str| {
        let output = store.stage1_output(id).await.unwrap().is_some();
        (output, store.stage1_job(id).await.unwrap().is_some())
    };
    let deleted = extracted().await;
    let marked = extracted().await;
    let kept = extracted().await;
    let archived = extracted().await;
    db.archive_session(&archived).await.unwrap();
    let running = session(&db, &tmp, &cli, "-7 hours").await;
    claim_token(&db, &running, updated(&db, &running).await).await;

    delete_without_cleanup(&db, &deleted).await;
    mark_without_cleanup(&db, &marked).await;
    mark_without_cleanup(&db, &running).await;
    assert_eq!(rows(&deleted).await, (true, true), "left behind");
    assert_eq!(rows(&marked).await, (true, true), "left behind");
    assert_eq!(rows(&running).await, (false, true), "left behind");

    assert_eq!(store.forget_stale_sessions().await.unwrap(), 3);
    for id in [&deleted, &marked, &running] {
        assert_eq!(rows(id).await, (false, false));
    }
    assert_eq!(rows(&kept).await, (true, true));
    assert_eq!(rows(&archived).await, (true, true));
    assert_eq!(store.forget_stale_sessions().await.unwrap(), 0);
}

/// A result is stored only for a session that is still there and not
/// confidential, whatever became of its cleanup: the session's own row is
/// read as the result is stored, and the job goes with a dropped result.
/// A session marked or deleted is not claimed either, and a claim on one
/// leaves no job. Archiving meanwhile keeps the result.
#[tokio::test]
async fn a_result_for_a_session_gone_or_marked_meanwhile_is_dropped() {
    let (db, tmp) = setup().await;
    let store = db.memories();
    let cli = from(source::CLI);
    for (what, kept) in [("marked", false), ("deleted", false), ("archived", true)] {
        let id = session(&db, &tmp, &cli, "-7 hours").await;
        let at = updated(&db, &id).await;
        let token = claim_token(&db, &id, at).await;
        match what {
            "marked" => mark_without_cleanup(&db, &id).await,
            "deleted" => delete_without_cleanup(&db, &id).await,
            _ => {
                db.archive_session(&id).await.unwrap();
            }
        }
        let stored = store.mark_stage1_job_succeeded(&id, &token, at, "summary", None);
        assert_eq!(stored.await.unwrap(), kept, "{what}");
        assert_eq!(
            store.stage1_output(&id).await.unwrap().is_some(),
            kept,
            "{what}"
        );
        assert_eq!(
            store.stage1_job(&id).await.unwrap().is_some(),
            kept,
            "{what}"
        );
        if !kept {
            assert_eq!(
                claim(&db, &id, at + 60).await,
                Stage1JobClaimOutcome::SkippedIneligible,
                "{what}"
            );
            assert_eq!(store.stage1_job(&id).await.unwrap(), None, "{what}");
        }
    }
}

/// Rewinding a session takes turns out of it, so it counts as changed:
/// its updated time moves, the summary that described the removed turns
/// goes at once, and the session is due again once it has been idle.
#[tokio::test]
async fn a_rewound_session_loses_its_summary_and_is_extracted_again() {
    use crate::session_store::{REWIND_KIND, TurnRecord};
    let (db, tmp) = setup().await;
    let store = db.memories();
    let id = session(&db, &tmp, &from(source::CLI), "-2 days").await;
    // A second turn, with where the messages stood as it started.
    let boundary = db.message_boundary(&id).await.unwrap();
    let rewind = TurnRecord {
        turn_id: "t2".into(),
        kind: REWIND_KIND.into(),
        payload: serde_json::to_string(&boundary).unwrap(),
    };
    db.append_turn_records(&id, &[rewind]).await.unwrap();
    db.insert_message(
        &id,
        &Role::User,
        Some("and drop the table"),
        None,
        None,
        None,
    )
    .await
    .unwrap();
    touch(&db, &id, "-1 days").await;
    let before = updated(&db, &id).await;
    let token = claim_token(&db, &id, before).await;
    let stored = store.mark_stage1_job_succeeded(&id, &token, before, "dropped the table", None);
    assert!(stored.await.unwrap());
    assert_eq!(
        claim(&db, &id, before).await,
        Stage1JobClaimOutcome::SkippedUpToDate
    );

    db.rewind(&id, "t2", boundary).await.unwrap();
    assert_eq!(
        db.load_context(&id).await.unwrap().len(),
        1,
        "the turn is gone"
    );
    let after = updated(&db, &id).await;
    assert!(
        after > before,
        "the session counts as updated: {before} {after}"
    );
    assert_eq!(store.stage1_output(&id).await.unwrap(), None);
    assert_eq!(store.stage1_job(&id).await.unwrap(), None);
    // Just written, so not idle yet; once it is, it is due.
    assert!(claimed_ids(&db, None, defaults()).await.is_empty());
    touch(&db, &id, "-7 hours").await;
    assert_eq!(claimed_ids(&db, None, defaults()).await, [id.as_str()]);
}

/// A claim of one session at a time still counts against the number that
/// may run at once.
#[tokio::test]
async fn a_claim_of_one_counts_against_the_running_cap() {
    let (db, tmp) = setup().await;
    let cli = from(source::CLI);
    let mut ids = Vec::new();
    for ago in ["-7 hours", "-8 hours", "-9 hours"] {
        ids.push(session(&db, &tmp, &cli, ago).await);
    }
    let one = Stage1ClaimParams {
        max_claimed: 1,
        ..defaults()
    };
    assert_eq!(claimed_ids(&db, None, one).await, [ids[0].as_str()]);
    assert_eq!(claimed_ids(&db, None, one).await, [ids[1].as_str()]);
    assert!(
        claimed_ids(&db, None, one).await.is_empty(),
        "two are running"
    );
}
