//! Integration tests with real PostgreSQL programs (`just test-integration`).
//!
//! Programs come from `MRL_TEST_PG_BIN`, else [`PgBinaries::locate`]. Outside CI the tests
//! skip with a message when none are found; in CI (`CI` set) they fail instead.
//! The upgrade test needs `MRL_TEST_PG_OLD_BIN` and `MRL_TEST_PG_NEW_BIN` (two majors);
//! in CI it fails without them.

use super::*;
use crate::config::DatabaseConfig;
use crate::db::{self, Db};
use sqlx::migrate::{Migration, MigrationType, Migrator};
use sqlx::{Connection, SqlSafeStr};
use std::borrow::Cow;

async fn binaries() -> Option<PgBinaries> {
    let configured = std::env::var_os("MRL_TEST_PG_BIN").map(PathBuf::from);
    match PgBinaries::locate(configured.as_deref()).await {
        Ok(b) => Some(b),
        Err(e) if std::env::var_os("CI").is_some() => panic!("CI needs PostgreSQL programs: {e}"),
        Err(e) => {
            eprintln!("skipped: {e}");
            None
        }
    }
}

#[tokio::test]
async fn a_lock_released_a_moment_later_is_taken_not_refused() {
    let dir = tempfile::tempdir().unwrap();
    let held = lock_data_dir(dir.path()).await.unwrap();
    let release = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(held);
    });
    lock_data_dir(dir.path()).await.unwrap();
    release.await.unwrap();
}

#[tokio::test]
async fn a_lock_held_for_good_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let _held = lock_data_dir(dir.path()).await.unwrap();
    let Err(err) = lock_data_dir(dir.path()).await else {
        panic!("a held folder must be refused")
    };
    assert_eq!(err.code(), codes::DATA_DIR_LOCKED, "{err}");
}

fn options(dir: &Path, bins: PgBinaries, keep: usize) -> BundleOptions {
    BundleOptions {
        data_dir: dir.join("data"),
        binaries: bins,
        previous: None,
        backups_keep: keep,
        secrets: Arc::new(FileSecretStore::new(dir.join("secrets"))),
    }
}

fn db(b: &PgBundle) -> Db {
    Db::connect_lazy(&DatabaseConfig::default(), b.connect_options()).with_backups(b.backups())
}

async fn count(db: &Db, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db.pool()).await.unwrap()
}

#[tokio::test]
#[ignore = "needs PostgreSQL programs"]
async fn init_start_stop_and_start_again_keeps_data() {
    let Some(bins) = binaries().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let b = PgBundle::start(options(dir.path(), bins.clone(), 7))
        .await
        .unwrap();
    let d = db(&b);
    sqlx::raw_sql("CREATE TABLE kept (v int); INSERT INTO kept VALUES (42);")
        .execute(d.pool())
        .await
        .unwrap();
    d.pool().close().await;
    b.stop().await.unwrap();
    let secret = FileSecretStore::new(dir.path().join("secrets"));
    assert!(secret.get(PASSWORD_SECRET).await.unwrap().is_some());

    let b = PgBundle::start(options(dir.path(), bins, 7)).await.unwrap();
    let d = db(&b);
    assert_eq!(count(&d, "SELECT v::bigint FROM kept").await, 42);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join("data"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    d.pool().close().await;
    b.stop().await.unwrap();
}

#[tokio::test]
#[ignore = "needs PostgreSQL programs"]
async fn a_second_server_cannot_use_the_same_folder() {
    let Some(bins) = binaries().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let first = PgBundle::start(options(dir.path(), bins.clone(), 7))
        .await
        .unwrap();
    let Err(err) = PgBundle::start(options(dir.path(), bins.clone(), 7)).await else {
        panic!("second start must fail")
    };
    assert_eq!(err.code(), codes::DATA_DIR_LOCKED, "{err}");
    first.stop().await.unwrap();
    let again = PgBundle::start(options(dir.path(), bins, 7)).await.unwrap();
    again.stop().await.unwrap();
}

#[tokio::test]
#[ignore = "needs PostgreSQL programs"]
async fn backups_restore_and_keep_the_newest() {
    let Some(bins) = binaries().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let b = PgBundle::start(options(dir.path(), bins, 2)).await.unwrap();
    let backups = b.backups();
    // The supervisor makes the first daily backup right after start.
    let started = Instant::now();
    while backups.list().unwrap().is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "no daily backup"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let d = db(&b);
    sqlx::raw_sql("CREATE TABLE notes (v text); INSERT INTO notes VALUES ('a'), ('b');")
        .execute(d.pool())
        .await
        .unwrap();
    let file = backups.create("test").await.unwrap();
    sqlx::raw_sql("DELETE FROM notes")
        .execute(d.pool())
        .await
        .unwrap();
    backups.restore(&file).await.unwrap();
    assert_eq!(count(&d, "SELECT count(*) FROM notes").await, 2);
    backups.create("test").await.unwrap();
    backups.create("test").await.unwrap();
    let list = backups.list().unwrap();
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(!list.contains(&file), "oldest went first");
    d.pool().close().await;
    b.stop().await.unwrap();
}

async fn admin_sql(b: &PgBundle, sql: &str) {
    let mut c = sqlx::PgConnection::connect_with(&b.target.options("postgres"))
        .await
        .unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&mut c)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs PostgreSQL programs"]
async fn a_restore_cut_off_by_a_crash_is_finished_or_undone_on_the_next_start() {
    let Some(bins) = binaries().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let b = PgBundle::start(options(dir.path(), bins.clone(), 7))
        .await
        .unwrap();
    let d = db(&b);
    sqlx::raw_sql("CREATE TABLE notes (v text); INSERT INTO notes VALUES ('old');")
        .execute(d.pool())
        .await
        .unwrap();
    d.pool().close().await;
    // Crash between the two renames: the restored data is complete, the app name is gone.
    admin_sql(&b, "CREATE DATABASE masterrl_restoring TEMPLATE masterrl").await;
    let mut r = sqlx::PgConnection::connect_with(&b.target.options("masterrl_restoring"))
        .await
        .unwrap();
    sqlx::raw_sql("UPDATE notes SET v = 'restored'")
        .execute(&mut r)
        .await
        .unwrap();
    r.close().await.unwrap();
    admin_sql(&b, "ALTER DATABASE masterrl WITH ALLOW_CONNECTIONS false").await;
    admin_sql(&b, "ALTER DATABASE masterrl RENAME TO masterrl_replaced").await;
    b.stop().await.unwrap();
    let b = PgBundle::start(options(dir.path(), bins.clone(), 7))
        .await
        .unwrap();
    let d = db(&b);
    let v: String = sqlx::query_scalar("SELECT v FROM notes")
        .fetch_one(d.pool())
        .await
        .unwrap();
    assert_eq!(v, "restored");
    let left = count(
        &d,
        "SELECT count(*) FROM pg_database WHERE datname LIKE 'masterrl_%'",
    )
    .await;
    assert_eq!(left, 0);
    d.pool().close().await;
    // Crash before the first rename: the app database is fenced and the restore incomplete.
    admin_sql(&b, "CREATE DATABASE masterrl_restoring").await;
    admin_sql(&b, "ALTER DATABASE masterrl WITH ALLOW_CONNECTIONS false").await;
    b.stop().await.unwrap();
    let b = PgBundle::start(options(dir.path(), bins, 7)).await.unwrap();
    let d = db(&b);
    let v: String = sqlx::query_scalar("SELECT v FROM notes")
        .fetch_one(d.pool())
        .await
        .unwrap();
    assert_eq!(
        v, "restored",
        "the app database is open again and unchanged"
    );
    let left = count(
        &d,
        "SELECT count(*) FROM pg_database WHERE datname LIKE 'masterrl_%'",
    )
    .await;
    assert_eq!(left, 0);
    d.pool().close().await;
    b.stop().await.unwrap();
}

#[tokio::test]
#[ignore = "needs PostgreSQL programs"]
async fn a_start_cancelled_while_the_server_starts_leaves_none_running() {
    let Some(bins) = binaries().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let started = PgBundle::start_until(options(dir.path(), bins.clone(), 7), &cancel).await;
    assert!(started.is_err(), "a cancelled start fails");
    let pid = dir
        .path()
        .join("data")
        .join("pgdata")
        .join("postmaster.pid");
    assert!(!pid.exists(), "the server was stopped again");
    let again = PgBundle::start(options(dir.path(), bins, 7)).await.unwrap();
    again.stop().await.unwrap();
}

#[tokio::test]
#[ignore = "needs PostgreSQL programs"]
async fn a_failed_migration_restores_the_backup() {
    let Some(bins) = binaries().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let b = PgBundle::start(options(dir.path(), bins, 7)).await.unwrap();
    let d = db(&b);
    assert!(!db::migrate::apply(&d).await.unwrap().is_empty());
    sqlx::raw_sql("CREATE TABLE marker (v int); INSERT INTO marker VALUES (1);")
        .execute(d.pool())
        .await
        .unwrap();
    let extra = |v: i64, sql: &'static str| {
        Migration::new(
            v,
            Cow::Borrowed("test"),
            MigrationType::Simple,
            sql.into_sql_str(),
            false,
        )
    };
    let mut all: Vec<Migration> = db::migrator().iter().cloned().collect();
    all.push(extra(99_001, "CREATE TABLE half_done (v int)"));
    all.push(extra(99_002, "SELECT 1 / 0"));
    let bad = Migrator::with_migrations(all);
    let before = backups_len(&b);
    let err = db::migrate::apply_with(&d, &bad).await.unwrap_err();
    assert_eq!(err.code(), codes::MIGRATION_FAILED, "{err}");
    assert!(
        matches!(
            err,
            crate::db::DbError::MigrationFailed {
                restored: Some(_),
                ..
            }
        ),
        "{err}"
    );
    assert_eq!(backups_len(&b), before + 1, "backed up first");
    assert_eq!(count(&d, "SELECT count(*) FROM marker").await, 1);
    let half: bool = sqlx::query_scalar("SELECT to_regclass('half_done') IS NOT NULL")
        .fetch_one(d.pool())
        .await
        .unwrap();
    assert!(!half, "the restore undid the first new migration");
    assert!(db::migrate::pending(&d, &db::migrator())
        .await
        .unwrap()
        .is_empty());
    d.pool().close().await;
    b.stop().await.unwrap();
}

fn backups_len(b: &PgBundle) -> usize {
    b.backups().list().unwrap().len()
}

/// Ends a process at once, as a crash would.
fn kill_hard(pid: u32) {
    let pid = pid.to_string();
    #[cfg(unix)]
    let killed = std::process::Command::new("kill")
        .args(["-9", &pid])
        .status();
    #[cfg(windows)]
    let killed = std::process::Command::new("taskkill")
        .args(["/F", "/PID", &pid])
        .status();
    assert!(killed.unwrap().success());
}

// On Windows this runs a server started through `pg_ctl` (CI runs it elevated).
#[tokio::test]
#[ignore = "needs PostgreSQL programs"]
async fn a_crashed_server_is_restarted() {
    let Some(bins) = binaries().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let b = PgBundle::start(options(dir.path(), bins, 7)).await.unwrap();
    let pid = b.server_pid().unwrap();
    kill_hard(pid);
    let d = db(&b);
    let started = Instant::now();
    loop {
        if b.server_pid().is_some_and(|p| p != pid) && d.ping().await.is_ok() {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(60), "not restarted");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(!b.failed().is_cancelled());
    d.pool().close().await;
    b.stop().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "needs PostgreSQL programs"]
async fn a_stop_while_restarting_is_a_clean_stop() {
    let Some(bins) = binaries().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let b = PgBundle::start(options(dir.path(), bins.clone(), 7))
        .await
        .unwrap();
    let pid = b.server_pid().unwrap();
    let killed = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    // The supervisor waits 1 s before restarting; stop inside that wait.
    tokio::time::sleep(Duration::from_millis(300)).await;
    b.stop().await.unwrap();
    // Nothing is left holding the folder: the next start works.
    let again = PgBundle::start(options(dir.path(), bins, 7)).await.unwrap();
    again.stop().await.unwrap();
}

#[tokio::test]
#[ignore = "needs PostgreSQL programs"]
async fn a_newer_data_folder_is_refused() {
    let Some(bins) = binaries().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let pgdata = dir.path().join("data").join("pgdata");
    std::fs::create_dir_all(&pgdata).unwrap();
    std::fs::write(pgdata.join("PG_VERSION"), "999\n").unwrap();
    FileSecretStore::new(dir.path().join("secrets"))
        .set(PASSWORD_SECRET, Secret::new("x"))
        .await
        .unwrap();
    let Err(err) = PgBundle::start(options(dir.path(), bins, 7)).await else {
        panic!("must refuse")
    };
    assert_eq!(err.code(), codes::DATA_DIR_NEWER, "{err}");
}

#[tokio::test]
#[ignore = "needs two PostgreSQL versions"]
async fn pg_upgrade_moves_the_data_to_the_new_major() {
    let (Some(old), Some(new)) = (
        std::env::var_os("MRL_TEST_PG_OLD_BIN"),
        std::env::var_os("MRL_TEST_PG_NEW_BIN"),
    ) else {
        let why = "set MRL_TEST_PG_OLD_BIN and MRL_TEST_PG_NEW_BIN to two PostgreSQL bin folders";
        assert!(
            std::env::var_os("CI").is_none(),
            "CI must run the upgrade test: {why}"
        );
        eprintln!("skipped: {why}");
        return;
    };
    let old = PgBinaries::in_dir(Path::new(&old)).await.unwrap();
    let new = PgBinaries::in_dir(Path::new(&new)).await.unwrap();
    assert!(
        old.major() < new.major(),
        "old {} new {}",
        old.major(),
        new.major()
    );
    let dir = tempfile::tempdir().unwrap();

    let b = PgBundle::start(options(dir.path(), old.clone(), 7))
        .await
        .unwrap();
    let d = db(&b);
    db::migrate::apply(&d).await.unwrap();
    sqlx::raw_sql("CREATE TABLE survives (v int); INSERT INTO survives VALUES (7);")
        .execute(d.pool())
        .await
        .unwrap();
    d.pool().close().await;
    b.stop().await.unwrap();

    let Err(err) = PgBundle::start(options(dir.path(), new.clone(), 7)).await else {
        panic!("needs the previous binaries")
    };
    assert_eq!(err.code(), codes::UPGRADE_FAILED, "{err}");

    let mut o = options(dir.path(), new.clone(), 7);
    o.previous = Some(old.clone());
    let b = PgBundle::start(o).await.unwrap();
    let d = db(&b);
    assert_eq!(count(&d, "SELECT v::bigint FROM survives").await, 7);
    assert!(db::migrate::pending(&d, &db::migrator())
        .await
        .unwrap()
        .is_empty());
    let version = std::fs::read_to_string(dir.path().join("data/pgdata/PG_VERSION")).unwrap();
    assert_eq!(version.trim(), new.major().to_string());
    assert!(dir
        .path()
        .join(format!("data/pgdata-{}.old", old.major()))
        .is_dir());
    d.pool().close().await;
    b.stop().await.unwrap();
}

/// Doc 23 §6: the team service's own PostgreSQL (trust auth on a private socket, app data in
/// `postgres`, see `modules/team/run.sh`) is backed up before migrations and restored.
#[cfg(unix)]
#[tokio::test]
#[ignore = "needs PostgreSQL programs"]
async fn a_team_core_backs_up_and_restores_its_own_database() {
    let Some(bins) = binaries().await else { return };
    // A short path: Unix socket paths are limited to about 100 bytes.
    let dir = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
    let (pgdata, socket) = (dir.path().join("pg"), dir.path().join("s"));
    std::fs::create_dir(&socket).unwrap();
    let mut init = cluster::tool(bins.tool("initdb"));
    init.arg("-D").arg(&pgdata).args([
        "-U",
        "masterrl",
        "--auth-local=trust",
        "--auth-host=reject",
        "-E",
        "UTF8",
        "--no-locale",
    ]);
    cluster::run(init, "initdb").await.unwrap();
    let mut start = cluster::tool(bins.tool("pg_ctl"));
    // `-l`: without a log file the server keeps pg_ctl's output pipes open and `run` waits
    // for them forever.
    start
        .arg("-D")
        .arg(&pgdata)
        .arg("-l")
        .arg(dir.path().join("log"))
        .args(["-w", "-t", "60", "start", "-o"])
        .arg(format!("-h '' -k '{}'", socket.display()));
    cluster::run(start, "pg_ctl start").await.unwrap();
    let _stop = StopOnDrop(bins.tool("pg_ctl"), pgdata.clone());
    tokio::time::timeout(
        std::time::Duration::from_secs(240),
        team_backup_round_trip(bins, &dir, &socket),
    )
    .await
    .expect("the backup round trip finished in time");
}

/// Stops a test server however the test ends, so no PostgreSQL is left running.
#[cfg(unix)]
struct StopOnDrop(PathBuf, PathBuf);

#[cfg(unix)]
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        let _ = std::process::Command::new(&self.0)
            .arg("-D")
            .arg(&self.1)
            .args(["-w", "-t", "30", "stop", "-m", "immediate"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[cfg(unix)]
async fn team_backup_round_trip(bins: PgBinaries, dir: &tempfile::TempDir, socket: &Path) {
    let url = format!(
        "postgres://masterrl@localhost/postgres?host={}",
        socket.display()
    );
    let backups = Backups::for_url(bins, &url, dir.path().join("backups"), 3).unwrap();
    backups.recover_interrupted().await.unwrap();
    assert!(backups.due(DAILY), "no backup yet");
    let d = Db::connect_lazy(&DatabaseConfig::default(), url.parse().unwrap())
        .with_backups(Arc::new(backups));
    sqlx::raw_sql("CREATE TABLE marker (v int); INSERT INTO marker VALUES (1);")
        .execute(d.pool())
        .await
        .unwrap();
    let bad = Migrator::with_migrations(vec![
        Migration::new(
            99_001,
            Cow::Borrowed("test"),
            MigrationType::Simple,
            "CREATE TABLE half_done (v int)".into_sql_str(),
            false,
        ),
        Migration::new(
            99_002,
            Cow::Borrowed("test"),
            MigrationType::Simple,
            "SELECT 1 / 0".into_sql_str(),
            false,
        ),
    ]);
    let err = db::migrate::apply_with(&d, &bad).await.unwrap_err();
    assert!(
        matches!(
            err,
            crate::db::DbError::MigrationFailed {
                restored: Some(_),
                ..
            }
        ),
        "{err}"
    );
    let b = d.backups().unwrap();
    assert_eq!(b.list().unwrap().len(), 1, "backed up first");
    assert!(!b.due(DAILY));
    assert_eq!(count(&d, "SELECT count(*) FROM marker").await, 1);
    let half: bool = sqlx::query_scalar("SELECT to_regclass('half_done') IS NOT NULL")
        .fetch_one(d.pool())
        .await
        .unwrap();
    assert!(!half, "the restore undid the first new migration");
    d.pool().close().await;
}

#[test]
fn team_backups_refuse_a_password_or_an_odd_database_name() {
    let bins = PgBinaries::for_tests(PathBuf::from("/nowhere"));
    for url in [
        "postgres://u:secret@localhost/postgres?host=/tmp/s",
        "postgres://u@localhost/Odd-Name?host=/tmp/s",
    ] {
        assert!(
            Backups::for_url(bins.clone(), url, "/tmp/b".into(), 7).is_err(),
            "{url}"
        );
    }
    assert!(Backups::for_url(
        bins,
        "postgres://masterrl@localhost/postgres?host=/tmp/s",
        "/tmp/b".into(),
        7
    )
    .is_ok());
}

/// The Windows start path (`pg_ctl start`, which drops administrator rights), run on any OS:
/// the server is reachable, a clean stop and a crash both end the watch.
#[tokio::test]
#[ignore = "needs PostgreSQL programs"]
async fn a_server_started_through_pg_ctl_is_watched() {
    let Some(bins) = binaries().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    create_private_dir(&data).unwrap();
    let pgdata = data.join("pgdata");
    let password = Secret::new("pg-ctl-start-test");
    cluster::initdb(&bins, &pgdata, &password).await.unwrap();
    let target = new_target(&data, password).unwrap();
    let log = data.join("postgres.log");
    let cancel = CancellationToken::new();
    let start = || cluster::launch_as(&bins, &pgdata, &target, &log, &cancel, true);
    let ended = |mut s: Server| {
        let (bins, pgdata) = (bins.clone(), pgdata.clone());
        async move {
            tokio::time::timeout(Duration::from_secs(30), s.ended(&bins, &pgdata))
                .await
                .expect("the watch did not see the server end")
        }
    };

    let server = start().await.unwrap();
    assert!(matches!(server, Server::PgCtl));
    let conn = sqlx::PgConnection::connect_with(&target.options(DATABASE))
        .await
        .unwrap();
    conn.close().await.unwrap();
    cluster::stop(&bins, &pgdata).await.unwrap();
    ended(server).await;

    let server = start().await.unwrap();
    let pid: u32 = std::fs::read_to_string(pgdata.join("postmaster.pid"))
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    kill_hard(pid);
    ended(server).await;

    // After a failed clean stop, kill still ends a server that pg_ctl started.
    let mut server = start().await.unwrap();
    server.kill(&bins, &pgdata).await;
    ended(server).await;
    cluster::stop_leftover(&bins, &pgdata).await;
}

#[test]
fn the_data_id_keeps_the_old_path_key_and_moves_with_the_folder() {
    use sha2::{Digest, Sha256};
    let root = tempfile::tempdir().unwrap();
    let old = root.path().join("old");
    // A folder from before ids existed: its id is the old path-based key, so its saved
    // password is still found.
    std::fs::create_dir_all(&old).unwrap();
    let legacy: String = Sha256::digest(old.to_string_lossy().as_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(data_id(&old).unwrap(), legacy);
    assert_eq!(
        std::fs::read_to_string(old.join("data-id")).unwrap(),
        legacy
    );
    assert_eq!(data_id(&old).unwrap(), legacy, "stable");
    // Moved (copied) elsewhere: the same id, not one from the new path.
    let moved = root.path().join("drive").join("MasterRL");
    std::fs::create_dir_all(&moved).unwrap();
    std::fs::copy(old.join("data-id"), moved.join("data-id")).unwrap();
    assert_eq!(data_id(&moved).unwrap(), legacy);
    // A damaged id never silently becomes a new one (that would lose the password).
    std::fs::write(moved.join("data-id"), "../x\n").unwrap();
    assert_eq!(
        data_id(&moved).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
}
