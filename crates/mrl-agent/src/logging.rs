//! Structured logs for the agent service (Doc 21 §2): JSON lines in `<state>/logs/agent.log`
//! (with the attempt span's `job_id` and `attempt_id`) and readable lines on stderr, which the
//! service manager keeps. `MRL_AGENT_LOG` sets the filter (default `info`). Never log secrets,
//! tokens, dataset records or completions.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{fmt, EnvFilter, Registry};

/// A log over this size is moved to `agent.log.1` when the agent starts.
pub const ROTATE_BYTES: u64 = 20 << 20;

/// The log file under `state_dir`.
pub fn path(state_dir: &Path) -> PathBuf {
    state_dir.join("logs").join("agent.log")
}

/// The subscriber: JSON to `file`, plain text to stderr.
fn subscriber(file: std::fs::File) -> impl tracing::Subscriber + Send + Sync {
    let filter =
        EnvFilter::try_from_env("MRL_AGENT_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    Registry::default()
        .with(filter)
        .with(
            fmt::layer()
                .json()
                .with_current_span(true)
                .with_span_list(false)
                .with_writer(Mutex::new(file)),
        )
        .with(fmt::layer().with_writer(std::io::stderr).with_target(false))
}

fn open(state_dir: &Path) -> std::io::Result<std::fs::File> {
    let log = path(state_dir);
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // ponytail: rotated only at start (one old file kept); a size-capped writer if agents run
    // for months between restarts and the log grows past what the disk check tolerates.
    if std::fs::metadata(&log).is_ok_and(|m| m.len() > ROTATE_BYTES) {
        std::fs::rename(&log, log.with_extension("log.1"))?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
}

/// Logging for the one-shot commands: plain lines on stderr, so messages from shared code
/// (like enrollment's connection) still reach the user.
pub fn init_cli() {
    let filter =
        EnvFilter::try_from_env("MRL_AGENT_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .without_time()
        .try_init();
}

/// Starts logging for the agent service. A log file that can't be opened leaves stderr only.
pub fn init(state_dir: &Path) {
    match open(state_dir) {
        Ok(file) => {
            let _ = subscriber(file).try_init();
        }
        Err(e) => {
            let _ = tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .try_init();
            tracing::warn!(error = %e, "could not open the agent log file; logging to stderr only");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_json_with_the_attempt_fields() {
        let dir = tempfile::tempdir().unwrap();
        let file = open(dir.path()).unwrap();
        tracing::subscriber::with_default(subscriber(file), || {
            let span = tracing::info_span!("attempt", job_id = "job_1", attempt_id = "att_1");
            let _in = span.enter();
            tracing::info!("attempt started");
        });
        let text = std::fs::read_to_string(path(dir.path())).unwrap();
        let line: serde_json::Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        assert_eq!(line["fields"]["message"], "attempt started");
        assert_eq!(line["span"]["attempt_id"], "att_1");
        assert_eq!(line["span"]["job_id"], "job_1");
    }
}
