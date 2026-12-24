//! Running the PostgreSQL programs: `initdb`, the server process, `pg_ctl start|stop|status`.

use super::{BundleError, PgBinaries, DATABASE, SUPERUSER};
use crate::seams::Secret;
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, PgConnection};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

/// How long a starting server may take to accept connections.
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// How often a server started by `pg_ctl` is checked for having ended.
const STATUS_POLL: Duration = Duration::from_secs(2);

/// Libpq settings from the environment that would point tools elsewhere.
const CLEARED_ENV: [&str; 9] = [
    "PGHOST",
    "PGHOSTADDR",
    "PGPORT",
    "PGUSER",
    "PGDATABASE",
    "PGPASSFILE",
    "PGSERVICE",
    "PGSERVICEFILE",
    "PGOPTIONS",
];

/// Where and how to reach the running server.
#[derive(Debug, Clone)]
pub struct Target {
    /// Unix socket folder (macOS, Linux) or `127.0.0.1` (Windows).
    pub host: String,
    /// Port; on Unix it only names the socket file.
    pub port: u16,
    /// The superuser password.
    pub password: Secret,
    /// The superuser.
    pub user: String,
    /// The app database.
    pub database: String,
}

impl Target {
    /// sqlx options for `database`.
    pub fn options(&self, database: &str) -> PgConnectOptions {
        let o = PgConnectOptions::new()
            .port(self.port)
            .username(&self.user)
            .password(self.password.expose())
            .database(database);
        if Path::new(&self.host).is_absolute() {
            o.socket(&self.host)
        } else {
            o.host(&self.host)
        }
    }

    /// A client tool (`pg_dump`, `pg_restore`) pointed at this server, password in its env.
    pub fn client(&self, program: PathBuf) -> Command {
        let mut cmd = tool(program);
        cmd.arg("-h")
            .arg(&self.host)
            .arg("-p")
            .arg(self.port.to_string())
            .arg("-U")
            .arg(&self.user)
            .env("PGPASSWORD", self.password.expose())
            // A server that never answers fails the tool instead of hanging it.
            .env("PGCONNECT_TIMEOUT", "30");
        cmd
    }

    /// A database to run `CREATE`/`ALTER DATABASE` from: never the app database itself.
    pub fn admin_database(&self) -> &'static str {
        if self.database == "postgres" {
            "template1"
        } else {
            "postgres"
        }
    }
}

/// A command with libpq variables cleared, the C locale and no stdin.
pub fn tool(program: PathBuf) -> Command {
    let mut cmd = Command::new(program);
    for v in CLEARED_ENV {
        cmd.env_remove(v);
    }
    // Without a valid locale, macOS's postmaster fails with "became multithreaded during
    // startup". The cluster is made with `--no-locale`, so C fits.
    cmd.env("LC_ALL", "C");
    cmd.stdin(Stdio::null()).kill_on_drop(true);
    cmd
}

/// Runs a tool to completion; the error carries the end of its output.
pub async fn run(mut cmd: Command, what: &str) -> Result<(), String> {
    let out = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|e| format!("{what} could not start: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let mut text = String::from_utf8_lossy(&out.stderr).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stdout));
    Err(format!(
        "{what} failed ({}): {}",
        out.status,
        tail(&text, 15)
    ))
}

/// The last `n` non-empty lines.
pub fn tail(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join(" | ")
}

/// `initdb` with the superuser, its password, UTF-8 and no locale (portable across OSes).
pub async fn initdb(
    bins: &PgBinaries,
    pgdata: &Path,
    password: &Secret,
) -> Result<(), BundleError> {
    let parent = pgdata.parent().unwrap_or(Path::new("."));
    let pwfile = parent.join(".initdb-pw");
    super::write_private(&pwfile, password.expose().as_bytes())
        .map_err(|e| BundleError::Failed(format!("could not write a temporary file: {e}")))?;
    let mut cmd = tool(bins.tool("initdb"));
    cmd.arg("-D")
        .arg(pgdata)
        .arg("-U")
        .arg(SUPERUSER)
        .arg(pw_arg(&pwfile))
        .args(["--auth=scram-sha-256", "--encoding=UTF8", "--no-locale"]);
    let result = run(cmd, "initdb").await;
    let _ = std::fs::remove_file(&pwfile);
    result.map_err(BundleError::Failed)
}

fn pw_arg(pwfile: &Path) -> OsString {
    let mut a = OsString::from("--pwfile=");
    a.push(pwfile);
    a
}

/// A running database server.
///
/// On macOS and Linux it is our child, inside the core's process group, so the desktop's
/// group cleanup reaches it after a core crash. On Windows `pg_ctl` starts it: PostgreSQL
/// refuses to run with administrator rights, and `pg_ctl` drops them with a restricted
/// token, the supported way. That server is not our child, so `pg_ctl status` tells when it
/// ended, and a leftover after a core crash is stopped by the next start.
pub enum Server {
    /// Our `postgres` child process.
    Child(Box<Child>),
    /// Started by `pg_ctl start`.
    PgCtl,
}

impl Server {
    /// Waits until the server process has ended; the exit status when it was our child.
    pub async fn ended(&mut self, bins: &PgBinaries, pgdata: &Path) -> Option<ExitStatus> {
        match self {
            Server::Child(child) => child.wait().await.ok(),
            Server::PgCtl => {
                while running(bins, pgdata).await {
                    tokio::time::sleep(STATUS_POLL).await;
                }
                None
            }
        }
    }

    /// After a failed clean stop: kills and reaps a child server. A `pg_ctl` server gets
    /// `pg_ctl stop -m immediate`, then `pg_ctl kill KILL` on the pid in `postmaster.pid`,
    /// so it does not keep the data folder after the app quits.
    pub async fn kill(&mut self, bins: &PgBinaries, pgdata: &Path) {
        match self {
            Server::Child(child) => {
                let _ = child.kill().await;
            }
            Server::PgCtl => {
                let mut cmd = tool(bins.tool("pg_ctl"));
                cmd.arg("stop")
                    .arg("-D")
                    .arg(pgdata)
                    .args(["-m", "immediate", "-w", "-t", "30"]);
                let Err(e) = run(cmd, "pg_ctl stop -m immediate").await else {
                    return;
                };
                // Only a live server's pid: a dead one's may now belong to another process.
                if running(bins, pgdata).await {
                    tracing::warn!(error = %e, "killing the database server");
                    let pid = std::fs::read_to_string(pgdata.join("postmaster.pid"))
                        .ok()
                        .and_then(|t| t.lines().next().map(|l| l.trim().to_owned()));
                    if let Some(pid) = pid {
                        let mut cmd = tool(bins.tool("pg_ctl"));
                        cmd.args(["kill", "KILL", &pid]);
                        let _ = run(cmd, "pg_ctl kill").await;
                    }
                }
            }
        }
    }

    /// Reaps a child server that a clean stop ended.
    pub async fn reap(&mut self) {
        if let Server::Child(child) = self {
            let _ = child.wait().await;
        }
    }
}

/// `pg_ctl status`: whether a server runs on `pgdata`.
async fn running(bins: &PgBinaries, pgdata: &Path) -> bool {
    let mut status = tool(bins.tool("pg_ctl"));
    status.arg("status").arg("-D").arg(pgdata);
    run(status, "pg_ctl status").await.is_ok()
}

/// Stops a server still running on `pgdata` (left by a process that crashed). The data
/// folder lock guarantees no live server of ours owns it.
pub async fn stop_leftover(bins: &PgBinaries, pgdata: &Path) {
    if running(bins, pgdata).await {
        tracing::warn!("stopping a database server left running by an earlier run");
        if let Err(e) = stop(bins, pgdata).await {
            tracing::warn!(error = %e, "could not stop the leftover database server");
        }
    }
}

/// `pg_ctl stop -m fast`: ends sessions, checkpoints, exits.
pub async fn stop(bins: &PgBinaries, pgdata: &Path) -> Result<(), BundleError> {
    let mut cmd = tool(bins.tool("pg_ctl"));
    cmd.arg("stop")
        .arg("-D")
        .arg(pgdata)
        .args(["-m", "fast", "-w", "-t", "60"]);
    run(cmd, "pg_ctl stop").await.map_err(BundleError::Failed)
}

/// Starts the server, waits until it accepts connections and makes sure the app database
/// exists. Its log goes to `log` (the previous one is kept as `<log>.1`). Windows starts it
/// through `pg_ctl` (see [`Server`]).
pub async fn launch(
    bins: &PgBinaries,
    pgdata: &Path,
    target: &Target,
    log: &Path,
    cancel: &CancellationToken,
) -> Result<Server, BundleError> {
    launch_as(bins, pgdata, target, log, cancel, cfg!(windows)).await
}

/// [`launch`], directly or through `pg_ctl start`.
pub(super) async fn launch_as(
    bins: &PgBinaries,
    pgdata: &Path,
    target: &Target,
    log: &Path,
    cancel: &CancellationToken,
    via_pg_ctl: bool,
) -> Result<Server, BundleError> {
    let failed = |what: &str, e: std::io::Error| BundleError::Failed(format!("{what}: {e}"));
    if log.exists() {
        let mut old = log.as_os_str().to_owned();
        old.push(".1");
        std::fs::rename(log, PathBuf::from(old))
            .map_err(|e| failed("could not rotate the database log", e))?;
    }
    let mut child = if via_pg_ctl {
        // `-w` returns once the server accepts connections, or fails when it stopped.
        let mut cmd = tool(bins.tool("pg_ctl"));
        cmd.arg("start")
            .arg("-D")
            .arg(pgdata)
            .arg("-l")
            .arg(log)
            .args(["-w", "-t", &START_TIMEOUT.as_secs().to_string(), "-o"])
            .arg(server_options(target))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd.spawn()
            .map_err(|e| failed("could not start the database server", e))?
    } else {
        let file =
            std::fs::File::create(log).map_err(|e| failed("could not open the database log", e))?;
        let file2 = file
            .try_clone()
            .map_err(|e| failed("could not open the database log", e))?;
        let mut cmd = tool(bins.tool("postgres"));
        cmd.arg("-D")
            .arg(pgdata)
            .arg("-p")
            .arg(target.port.to_string());
        if Path::new(&target.host).is_absolute() {
            cmd.arg("-k")
                .arg(&target.host)
                .args(["-c", "listen_addresses="]);
        } else {
            cmd.args(["-c", &format!("listen_addresses={}", target.host)]);
        }
        // The supervisor stops it with `pg_ctl stop`; dropping the handle must not kill it.
        cmd.stdout(file).stderr(file2).kill_on_drop(false);
        cmd.spawn()
            .map_err(|e| failed("could not start the database server", e))?
    };
    let started = Instant::now();
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            // A `pg_ctl start -w` that succeeded has done its job; the server runs on.
            if !(via_pg_ctl && status.success()) {
                if via_pg_ctl {
                    stop_leftover(bins, pgdata).await;
                }
                let text = std::fs::read_to_string(log).unwrap_or_default();
                return Err(BundleError::Failed(format!(
                    "the database server stopped while starting ({status}): {}",
                    tail(&text, 10)
                )));
            }
        }
        // A stop while it starts (crash recovery can take a while) stops it cleanly.
        if cancel.is_cancelled() {
            if via_pg_ctl {
                // `pg_ctl start -w` ends once the server is ready or gone; then stop it.
                let _ = child.wait().await;
                stop_leftover(bins, pgdata).await;
            } else {
                stop_starting(bins, pgdata, &mut child).await;
            }
            return Err(BundleError::Failed(
                "the database start was cancelled because the core is stopping".into(),
            ));
        }
        if let Ok(mut conn) = PgConnection::connect_with(&target.options("postgres")).await {
            super::backup::recover(&mut conn, &target.database).await?;
            let exists: Option<i32> =
                sqlx::query_scalar("SELECT 1 FROM pg_database WHERE datname = $1")
                    .bind(DATABASE)
                    .fetch_optional(&mut conn)
                    .await
                    .map_err(|e| {
                        BundleError::Failed(format!("could not read the database list: {e}"))
                    })?;
            if exists.is_none() {
                sqlx::raw_sql(concat!("CREATE DATABASE ", "masterrl"))
                    .execute(&mut conn)
                    .await
                    .map_err(|e| {
                        BundleError::Failed(format!("could not create the app database: {e}"))
                    })?;
            }
            let _ = conn.close().await;
            return Ok(if via_pg_ctl {
                Server::PgCtl
            } else {
                Server::Child(Box::new(child))
            });
        }
        if started.elapsed() > START_TIMEOUT {
            let _ = stop(bins, pgdata).await;
            return Err(BundleError::Failed(format!(
                "the database server did not accept connections within {} s",
                START_TIMEOUT.as_secs()
            )));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The server options `pg_ctl start -o` passes on. Socket folders are quoted for the shell
/// `pg_ctl` runs `postgres` with; on Windows the host is `127.0.0.1`.
fn server_options(target: &Target) -> String {
    if Path::new(&target.host).is_absolute() {
        format!(
            "-p {} -k \"{}\" -c listen_addresses=",
            target.port, target.host
        )
    } else {
        format!("-p {} -c listen_addresses={}", target.port, target.host)
    }
}

/// Stops a server that was just started: `pg_ctl stop` needs its pid file, which it writes a
/// moment after it starts.
async fn stop_starting(bins: &PgBinaries, pgdata: &Path, child: &mut Child) {
    let pid_file = pgdata.join("postmaster.pid");
    for _ in 0..200 {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        if pid_file.exists() {
            if stop(bins, pgdata).await.is_ok() {
                let _ = child.wait().await;
                return;
            }
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = child.kill().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_keeps_the_last_lines() {
        assert_eq!(tail("a\n\nb\nc\n", 2), "b | c");
        assert_eq!(tail("", 3), "");
    }

    #[test]
    fn password_stays_out_of_debug() {
        let t = Target {
            host: "127.0.0.1".into(),
            port: 1,
            password: Secret::new("hunter2"),
            user: SUPERUSER.into(),
            database: DATABASE.into(),
        };
        assert!(!format!("{t:?}").contains("hunter2"));
    }
}
