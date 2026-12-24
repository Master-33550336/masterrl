//! A worker can only join a network provisioned for this exact set of peer IPs.
//! Names and paths never come from the job. Linux namespaces are pinned by the
//! operator under /run, with the user namespace owned by the agent's UID.
use super::Rendezvous;
use crate::attempts::record::{docker_output, DOCKER_TIMEOUT};
use crate::attempts::AttemptError;
use crate::exec::ExecSpec;

/// Name prefix of a private trainer network.
pub const PREFIX: &str = "mrl-trainers-";

fn unavailable(name: &str) -> AttemptError {
    AttemptError::Spec(format!(
        "This machine has no private trainer network {name} for these machines. An admin \
         must set it up once; the app does not run admin steps (MRL-LINK-932)."
    ))
}

/// The trainer network name for `local` and its `peers`: `mrl-trainers-` and the SHA-256 of
/// the local IP, then the peer IPs in numeric order, comma-separated. The core computes the
/// same name for Link Doctor's MRL-LINK-932.
pub fn network_name(
    local: &std::net::IpAddr,
    peers: &std::collections::BTreeSet<std::net::IpAddr>,
) -> String {
    let ips = std::iter::once(local)
        .chain(peers)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",");
    format!("{PREFIX}{}", mrl_storage::sha256_hex(ips.as_bytes()))
}

/// Linux: true when `/run/<name>` pins a user and a network namespace other than the agent's.
#[cfg(target_os = "linux")]
fn pinned(name: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    ["user", "net"].iter().all(|kind| {
        let (Ok(pin), Ok(host)) = (
            std::fs::metadata(format!("/run/{name}/{kind}")),
            std::fs::metadata(format!("/proc/self/ns/{kind}")),
        ) else {
            return false;
        };
        pin.dev() == host.dev() && pin.ino() != host.ino()
    })
}

/// The private trainer networks an admin set up on this machine (for the inventory).
pub fn provisioned() -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        let Ok(dir) = std::fs::read_dir("/run") else {
            return Vec::new();
        };
        let mut names: Vec<String> = dir
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| {
                n.strip_prefix(PREFIX)
                    .is_some_and(crate::attempts::spec::is_sha256)
                    && pinned(n)
            })
            .collect();
        names.sort();
        names
    }
    #[cfg(not(target_os = "linux"))]
    Vec::new()
}

impl Rendezvous {
    fn network_name(&self) -> String {
        network_name(&self.local, &self.peers)
    }

    /// Only the provisioner can create a peer-restricted network with this name.
    /// Resolve its immutable ID before launch. Never use Docker's default bridge.
    pub(crate) async fn docker_network(&self) -> Result<String, AttemptError> {
        let out = docker_output(
            &[
                "network",
                "inspect",
                "--format",
                "{{.Id}}",
                &self.network_name(),
            ],
            DOCKER_TIMEOUT,
        )
        .await
        .ok_or_else(|| unavailable(&self.network_name()))?;
        let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !out.status.success() || !crate::attempts::spec::is_sha256(&id) {
            return Err(unavailable(&self.network_name()));
        }
        Ok(id)
    }

    /// Enter the provisioned network before starting the normal worker sandbox.
    /// The agent itself keeps its connection to the server. No privilege elevation.
    pub(crate) fn confine(&self, spec: ExecSpec) -> Result<ExecSpec, AttemptError> {
        #[cfg(target_os = "linux")]
        {
            let name = self.network_name();
            if !pinned(&name) {
                return Err(unavailable(&name));
            }
            let dir = format!("/run/{name}");
            let mut args = vec![
                format!("--user={dir}/user"),
                format!("--net={dir}/net"),
                "--preserve-credentials".into(),
                "--".into(),
                spec.program,
            ];
            args.extend(spec.args);
            Ok(ExecSpec {
                program: "/usr/bin/nsenter".into(),
                args,
                ..spec
            })
        }
        #[cfg(target_os = "macos")]
        if self.local.is_loopback() {
            // Local Gloo uses ephemeral TCP ports and the existing Unix worker socket.
            let policy = r#"(version 1)(allow default)(deny network*)
                (allow network* (local unix-socket) (remote unix-socket)
                    (local ip "localhost:*") (remote ip "localhost:*"))"#;
            let mut args = vec!["-p".into(), policy.into(), spec.program];
            args.extend(spec.args);
            return Ok(ExecSpec {
                program: "/usr/bin/sandbox-exec".into(),
                args,
                ..spec
            });
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = spec;
            Err(unavailable(&self.network_name()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_name_matches_the_documented_digest() {
        let local: std::net::IpAddr = "192.168.1.20".parse().unwrap();
        let peers = [
            "192.168.1.9".parse().unwrap(),
            "192.168.1.21".parse().unwrap(),
        ]
        .into();
        // Numeric peer order (.9 before .21), as the core computes it for MRL-LINK-932.
        assert_eq!(
            network_name(&local, &peers),
            format!(
                "mrl-trainers-{}",
                mrl_storage::sha256_hex(b"192.168.1.20,192.168.1.9,192.168.1.21")
            )
        );
        // The same literal is in the core's Link Doctor test (doctor/link.rs).
        assert_eq!(
            network_name(
                &"10.0.0.1".parse().unwrap(),
                &["10.0.0.2".parse().unwrap()].into()
            ),
            "mrl-trainers-186e4ccebfa49a0fcb33ef6b180cba0b87793e6315fad20a431b59d6f14ad8f9"
        );
        assert!(!provisioned()
            .iter()
            .any(|n| n == &network_name(&local, &peers)));
    }
}
