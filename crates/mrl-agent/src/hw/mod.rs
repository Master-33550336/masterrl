//! Hardware discovery.
//!
//! GPUs come from [`HwBackend`]s listed in [`registry`] (`nvml`, `mps`; `fake` in tests).
//! CPU, memory, disks and network cards come from [`cpu`], Apple details from [`apple`], and
//! WSL2 details from [`wsl`]. [`collect_inventory`] puts it all together and never fails: a
//! backend that errors is reported as such, and the rest of the inventory is still filled.

pub mod apple;
pub mod cpu;
pub mod fake;
pub mod mps;
pub mod nvml;
pub mod registry;
pub mod wsl;
// <mrl:hw-mods P48> P48 `pub mod` lines go right below this line.
pub mod rocm;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::Result;

/// A source of GPU devices, like NVML. Register new ones in [`registry`].
pub trait HwBackend: Send + Sync {
    /// Short name, like `nvml`.
    fn name(&self) -> &'static str;
    /// The devices and versions this backend sees, or `None` when its kind of hardware (or
    /// driver) is not on this computer.
    fn inventory(&self) -> Result<Option<BackendInventory>>;
    /// Live readings for each device, in the same order as [`Self::inventory`].
    fn sample(&self) -> Result<Vec<GpuSample>>;
    /// Hardware events (XID errors, out-of-memory, device loss) since the last call.
    fn drain_events(&self) -> Vec<HwEvent>;
    /// True when the GPU shares the system's memory (Apple): its "used" reading is the whole
    /// computer's, so it says nothing about what an attempt left behind.
    fn unified_memory(&self) -> bool {
        false
    }
}

/// What one backend found.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BackendInventory {
    /// Driver version, like `550.54.15`.
    pub driver_version: Option<String>,
    /// Compute runtime version the driver supports, like CUDA `12.4`.
    pub runtime_version: Option<String>,
    /// True for backends that are not fully supported yet.
    pub experimental: bool,
    /// The devices, with backend-local indexes.
    pub devices: Vec<GpuDevice>,
}

/// GPU maker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuVendor {
    /// NVIDIA.
    Nvidia,
    /// AMD.
    Amd,
    /// Apple silicon.
    Apple,
}

impl GpuVendor {
    /// The lowercase name used in protos and JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nvidia => "nvidia",
            Self::Amd => "amd",
            Self::Apple => "apple",
        }
    }
}

/// One GPU (or one Apple GPU).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuDevice {
    /// Index across all backends in the inventory (backend-local inside a backend).
    pub index: u32,
    /// The backend that found it.
    pub backend: String,
    /// Maker.
    pub vendor: GpuVendor,
    /// Stable id, like `GPU-5b0e...`.
    pub uuid: String,
    /// Model name.
    pub model: String,
    /// CUDA compute capability, like `8.0`.
    pub compute_capability: Option<String>,
    /// Total memory in bytes (unified memory on Apple).
    pub memory_total_bytes: u64,
    /// Free memory in bytes when inventoried.
    pub memory_free_bytes: u64,
    /// Driver version.
    pub driver_version: Option<String>,
    /// CUDA version the driver supports.
    pub cuda_version: Option<String>,
    /// Whether ECC memory is on (`None` when the GPU has no ECC).
    pub ecc_enabled: Option<bool>,
    /// PCI bus id, like `00000000:07:00.0`.
    pub pci_bus_id: Option<String>,
    /// NVLink peers: uuids of local GPUs, or the PCI bus id of a switch.
    pub nvlink_peers: Vec<String>,
    /// MIG partitioning, when the GPU supports it.
    pub mig: Option<MigInfo>,
    /// True for devices from an experimental backend.
    pub experimental: bool,
}

/// MIG (Multi-Instance GPU) state of one GPU.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigInfo {
    /// MIG mode is on now.
    pub enabled: bool,
    /// MIG mode will be on after the next GPU reset.
    pub pending: bool,
    /// The MIG instances.
    pub instances: Vec<MigInstance>,
}

/// One MIG instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigInstance {
    /// Instance uuid, like `MIG-...`.
    pub uuid: String,
    /// Instance memory in bytes.
    pub memory_total_bytes: u64,
}

/// Live readings for one GPU.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuSample {
    /// Index as in the inventory.
    pub index: u32,
    /// Device uuid.
    pub uuid: String,
    /// Memory in use, bytes.
    pub memory_used_bytes: u64,
    /// Memory free, bytes.
    pub memory_free_bytes: u64,
    /// GPU busy percentage.
    pub utilization_percent: Option<u32>,
    /// Temperature in °C.
    pub temperature_c: Option<u32>,
    /// Power draw in watts.
    pub power_watts: Option<f64>,
    /// Uncorrected ECC errors since the driver loaded.
    pub ecc_uncorrected: Option<u64>,
    /// Corrected ECC errors since the driver loaded.
    pub ecc_corrected: Option<u64>,
    /// The GPU is slowing down because of heat.
    pub thermal_throttling: bool,
}

/// What happened in a [`HwEvent`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HwEventKind {
    /// NVIDIA XID error with its code.
    Xid {
        /// The XID number, like 79 (fell off the bus).
        code: u64,
    },
    /// The device ran out of memory.
    OutOfMemory,
    /// The device stopped answering.
    DeviceLost,
    /// Memory still in use on the device after an attempt on it ended and its processes were
    /// stopped (Doc 07 §4.6). The core quarantines the GPU.
    MemoryNotFreed {
        /// Bytes still in use.
        used_bytes: u64,
        /// Bytes in use before the attempt started.
        baseline_bytes: u64,
    },
}

/// A hardware event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HwEvent {
    /// Device uuid.
    pub uuid: String,
    /// What happened.
    #[serde(flatten)]
    pub kind: HwEventKind,
    /// When, in Unix milliseconds.
    pub at_unix_ms: i64,
}

impl HwEvent {
    /// An event that happened now.
    pub fn now(uuid: impl Into<String>, kind: HwEventKind) -> Self {
        Self {
            uuid: uuid.into(),
            kind,
            at_unix_ms: unix_ms(),
        }
    }
}

/// What `CUDA_VISIBLE_DEVICES` gets for these inventory indexes: NVIDIA GPUs by uuid (Doc 07
/// §4.3: never indexes); other vendors' runtimes take the index. An index the inventory no
/// longer has stays an index (the launch then fails on the missing GPU, as before).
pub fn visible_devices(inventory: &Inventory, indexes: &[u32]) -> Vec<String> {
    indexes
        .iter()
        .map(|i| {
            inventory
                .gpus
                .iter()
                .find(|g| g.index == *i && g.vendor == GpuVendor::Nvidia)
                .map_or_else(|| i.to_string(), |g| g.uuid.clone())
        })
        .collect()
}

/// Most events [`GpuEvents`] keeps for the core; older ones go first.
const MAX_PENDING_EVENTS: usize = 256;

/// The agent's GPU events: queued for the core (sent with the next telemetry reading) and
/// passed live to the attempts ([`GpuEvents::subscribe`]).
#[derive(Debug)]
pub struct GpuEvents {
    pending: std::sync::Mutex<std::collections::VecDeque<HwEvent>>,
    live: tokio::sync::broadcast::Sender<HwEvent>,
}

impl Default for GpuEvents {
    fn default() -> Self {
        Self {
            pending: std::sync::Mutex::default(),
            live: tokio::sync::broadcast::channel(MAX_PENDING_EVENTS).0,
        }
    }
}

impl GpuEvents {
    /// Reads every backend's new events: queued for the core and sent to the subscribers.
    /// Whoever calls it first (the attempts service or the telemetry reader) gets them to both.
    pub fn pump(&self, backends: &[Arc<dyn HwBackend>]) {
        for e in backends.iter().flat_map(|b| b.drain_events()) {
            let _ = self.live.send(e.clone());
            self.queue(e);
        }
    }

    /// Queues an event for the core only (like a GPU that kept its memory after cleanup).
    pub fn queue(&self, e: HwEvent) {
        let mut q = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if q.len() == MAX_PENDING_EVENTS {
            q.pop_front();
        }
        q.push_back(e);
    }

    /// Takes the events queued for the core.
    pub fn take(&self) -> Vec<HwEvent> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain(..)
            .collect()
    }

    /// New events as they are pumped.
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<HwEvent> {
        self.live.subscribe()
    }
}

impl HwEvent {
    /// The `mrl.agent.v1.GpuEvent` message.
    pub fn to_proto(&self) -> mrl_proto::agent::v1::GpuEvent {
        use mrl_proto::agent::v1 as pb;
        let (kind, xid, used, baseline) = match self.kind {
            HwEventKind::Xid { code } => (pb::GpuEventKind::Xid, code, 0, 0),
            HwEventKind::OutOfMemory => (pb::GpuEventKind::OutOfMemory, 0, 0, 0),
            HwEventKind::DeviceLost => (pb::GpuEventKind::Lost, 0, 0, 0),
            HwEventKind::MemoryNotFreed {
                used_bytes,
                baseline_bytes,
            } => (
                pb::GpuEventKind::MemoryNotFreed,
                0,
                used_bytes,
                baseline_bytes,
            ),
        };
        pb::GpuEvent {
            uuid: self.uuid.clone(),
            kind: kind as i32,
            xid,
            memory_used_bytes: used,
            memory_baseline_bytes: baseline,
            time: Some(prost_types::Timestamp {
                seconds: self.at_unix_ms.div_euclid(1000),
                nanos: (self.at_unix_ms.rem_euclid(1000) * 1_000_000) as i32,
            }),
        }
    }
}

pub(crate) fn unix_ms() -> i64 {
    (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

/// Backend health in the inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendStatus {
    /// Working.
    Ok,
    /// Its hardware or driver is not on this computer.
    Absent,
    /// Present but failing; see the message.
    Error,
}

/// One backend's line in the inventory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackendReport {
    /// Backend name.
    pub name: String,
    /// Health.
    pub status: BackendStatus,
    /// The error, with its code, when `status` is `error`.
    pub message: Option<String>,
    /// Driver version.
    pub driver_version: Option<String>,
    /// Runtime version.
    pub runtime_version: Option<String>,
    /// Experimental backend.
    pub experimental: bool,
    /// Number of devices found.
    pub devices: usize,
}

/// The OS the agent runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    /// Linux.
    Linux,
    /// macOS.
    Macos,
    /// Windows.
    Windows,
    /// Linux inside WSL2 on Windows.
    Wsl2,
}

/// A full inventory of this computer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Inventory {
    /// Host name.
    pub hostname: String,
    /// OS family.
    pub platform: Platform,
    /// OS details.
    pub os: cpu::OsInfo,
    /// Processor.
    pub cpu: cpu::CpuInfo,
    /// Main memory.
    pub memory: cpu::MemoryInfo,
    /// Mounted disks.
    pub disks: Vec<cpu::DiskInfo>,
    /// Network cards.
    pub nics: Vec<cpu::NicInfo>,
    /// GPUs from every backend, indexed in order.
    pub gpus: Vec<GpuDevice>,
    /// One line per backend.
    pub backends: Vec<BackendReport>,
    /// Apple silicon details (macOS on Apple chips).
    pub apple: Option<apple::AppleInfo>,
    /// WSL2 details.
    pub wsl: Option<wsl::WslInfo>,
}

/// Builds the inventory from the host and the given backends.
pub fn collect_inventory(backends: &[Arc<dyn HwBackend>]) -> Inventory {
    let host = cpu::host();
    let wsl = wsl::detect();
    let platform = if wsl.is_some() {
        Platform::Wsl2
    } else if cfg!(target_os = "macos") {
        Platform::Macos
    } else if cfg!(windows) {
        Platform::Windows
    } else {
        Platform::Linux
    };
    let mut gpus = Vec::new();
    let mut reports = Vec::new();
    for b in backends {
        let mut report = BackendReport {
            name: b.name().to_owned(),
            status: BackendStatus::Absent,
            message: None,
            driver_version: None,
            runtime_version: None,
            experimental: false,
            devices: 0,
        };
        match b.inventory() {
            Ok(None) => {}
            Ok(Some(inv)) => {
                report.status = BackendStatus::Ok;
                report.driver_version = inv.driver_version;
                report.runtime_version = inv.runtime_version;
                report.experimental = inv.experimental;
                report.devices = inv.devices.len();
                for mut d in inv.devices {
                    d.index = gpus.len() as u32;
                    gpus.push(d);
                }
            }
            Err(e) => {
                report.status = BackendStatus::Error;
                report.message = Some(e.explain());
            }
        }
        reports.push(report);
    }
    Inventory {
        hostname: host.hostname,
        platform,
        os: host.os,
        cpu: host.cpu,
        memory: host.memory,
        disks: host.disks,
        nics: host.nics,
        gpus,
        backends: reports,
        apple: apple::detect(),
        wsl,
    }
}

/// Live readings for the node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Telemetry {
    /// When, in Unix milliseconds.
    pub at_unix_ms: i64,
    /// Per-GPU readings, indexed as in the inventory.
    pub gpus: Vec<GpuSample>,
    /// Main memory in use.
    pub ram_used_bytes: u64,
    /// Swap in use.
    pub swap_used_bytes: u64,
    /// Free space on the state disk.
    pub disk_free_bytes: u64,
    /// Apple memory pressure, 0..1.
    pub memory_pressure: Option<f64>,
    /// GPU events for the core: the caller sets them from [`GpuEvents::take`].
    pub events: Vec<HwEvent>,
    /// Backends that failed to sample, with their error.
    pub errors: Vec<String>,
}

/// Reads live values from every backend. GPU indexes follow `inventory` (matched by uuid);
/// devices not in it get indexes after the last one.
pub fn collect_telemetry(
    backends: &[Arc<dyn HwBackend>],
    inventory: &Inventory,
    state_dir: &Path,
) -> Telemetry {
    let by_uuid: HashMap<&str, u32> = inventory
        .gpus
        .iter()
        .map(|g| (g.uuid.as_str(), g.index))
        .collect();
    let mut next = inventory.gpus.len() as u32;
    let mut gpus = Vec::new();
    let mut errors = Vec::new();
    for b in backends {
        match b.sample() {
            Ok(samples) => {
                for mut s in samples {
                    s.index = by_uuid.get(s.uuid.as_str()).copied().unwrap_or_else(|| {
                        next += 1;
                        next - 1
                    });
                    gpus.push(s);
                }
            }
            Err(e) => errors.push(e.explain()),
        }
    }
    let mem = cpu::memory();
    Telemetry {
        at_unix_ms: unix_ms(),
        gpus,
        ram_used_bytes: mem.total_bytes.saturating_sub(mem.available_bytes),
        swap_used_bytes: mem.swap_used_bytes,
        disk_free_bytes: cpu::volume_of(state_dir).map_or(0, |(_, free)| free),
        memory_pressure: apple::memory_pressure(),
        events: Vec::new(),
        errors,
    }
}

impl Inventory {
    /// UUIDs of the other GPUs here that `g` reaches over NVLink: a direct link, or the same
    /// NVSwitch (a peer entry that is not a GPU here is a switch's PCI bus id).
    fn nvlink_peers(&self, g: &GpuDevice) -> Vec<String> {
        let gpu = |id: &String| self.gpus.iter().any(|o| &o.uuid == id);
        self.gpus
            .iter()
            .filter(|o| o.uuid != g.uuid)
            .filter(|o| {
                g.nvlink_peers.contains(&o.uuid)
                    || g.nvlink_peers
                        .iter()
                        .any(|p| !gpu(p) && o.nvlink_peers.contains(p))
            })
            .map(|o| o.uuid.clone())
            .collect()
    }

    /// The `mrl.agent.v1.Inventory` message. `state_dir` picks the disk whose free space is
    /// reported.
    pub fn to_proto(&self, state_dir: &Path) -> mrl_proto::agent::v1::Inventory {
        use mrl_proto::agent::v1 as pb;
        let platform = match self.platform {
            Platform::Linux => pb::Platform::Linux,
            Platform::Macos => pb::Platform::Macos,
            Platform::Windows => pb::Platform::Windows,
            Platform::Wsl2 => pb::Platform::Wsl2,
        };
        let cuda = self.gpus.iter().find_map(|g| g.cuda_version.clone());
        pb::Inventory {
            hostname: self.hostname.clone(),
            platform: platform as i32,
            os_version: self.os.version.clone(),
            arch: self.os.arch.clone(),
            cpu_model: self.cpu.model.clone(),
            // Logical, not physical: a 4-vCPU VM has 2 physical cores but runs 4 workers.
            cpu_cores: self.cpu.logical_cores as u32,
            ram_bytes: self.memory.total_bytes,
            disk_free_bytes: cpu::volume_of(state_dir).map_or(0, |(_, free)| free),
            gpus: self
                .gpus
                .iter()
                .map(|g| pb::Gpu {
                    index: g.index,
                    uuid: g.uuid.clone(),
                    vendor: g.vendor.as_str().to_owned(),
                    model: g.model.clone(),
                    memory_bytes: g.memory_total_bytes,
                    compute_capability: g.compute_capability.clone().unwrap_or_default(),
                    driver_version: g.driver_version.clone().unwrap_or_default(),
                    nvlink_peers: self.nvlink_peers(g),
                })
                .collect(),
            apple_silicon: self.apple.is_some(),
            unified_memory_bytes: self
                .apple
                .as_ref()
                .map_or(0, |a| a.unified_memory_total_bytes),
            cuda_runtime: cuda.unwrap_or_default(),
            wsl2_mirrored_networking: self.wsl.as_ref().is_some_and(wsl::WslInfo::mirrored),
            boot_time_unix_s: sysinfo::System::boot_time().unwrap_or(0),
            trainer_networks: crate::distributed::network::provisioned(),
            rollout_network_helper: crate::roles::network::helper_installed(),
            // From agent.toml, not the hardware: set by the session (`worker_mode`).
            container_mode: false,
        }
    }
}

impl Telemetry {
    /// The `mrl.agent.v1.NodeTelemetry` message.
    pub fn to_proto(&self) -> mrl_proto::agent::v1::NodeTelemetry {
        use mrl_proto::agent::v1 as pb;
        pb::NodeTelemetry {
            time: Some(prost_types::Timestamp {
                seconds: self.at_unix_ms.div_euclid(1000),
                nanos: (self.at_unix_ms.rem_euclid(1000) * 1_000_000) as i32,
            }),
            gpus: self
                .gpus
                .iter()
                .map(|s| pb::GpuSample {
                    index: s.index,
                    memory_used_bytes: s.memory_used_bytes,
                    utilization_percent: s.utilization_percent.unwrap_or(0),
                    temperature_c: s.temperature_c.unwrap_or(0),
                    thermal_throttling: s.thermal_throttling,
                })
                .collect(),
            ram_used_bytes: self.ram_used_bytes,
            swap_used_bytes: self.swap_used_bytes,
            disk_free_bytes: self.disk_free_bytes,
            memory_pressure: self.memory_pressure.unwrap_or(0.0),
            on_battery: false,
            battery_percent: 0,
            gpu_events: self.events.iter().map(HwEvent::to_proto).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::fake::{FakeHw, Fault};

    struct Broken;
    impl HwBackend for Broken {
        fn name(&self) -> &'static str {
            "broken"
        }
        fn inventory(&self) -> Result<Option<BackendInventory>> {
            Err(crate::AgentError::Hardware {
                backend: "broken",
                reason: "driver crashed".into(),
            })
        }
        fn sample(&self) -> Result<Vec<GpuSample>> {
            self.inventory().map(|_| Vec::new())
        }
        fn drain_events(&self) -> Vec<HwEvent> {
            Vec::new()
        }
    }

    #[test]
    fn inventory_merges_backends_and_reports_failures() {
        let a = Arc::new(FakeHw::with_gpus(2, "Fake A100", 80 << 30));
        let b = Arc::new(FakeHw::with_gpus(1, "Fake H100", 80 << 30));
        let backends: Vec<Arc<dyn HwBackend>> = vec![a.clone(), Arc::new(Broken), b];
        let inv = collect_inventory(&backends);
        assert_eq!(inv.gpus.len(), 3);
        assert_eq!(
            inv.gpus.iter().map(|g| g.index).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert_eq!(inv.gpus[2].model, "Fake H100");
        assert_eq!(inv.backends[1].status, BackendStatus::Error);
        assert!(inv.backends[1]
            .message
            .as_deref()
            .unwrap()
            .starts_with("MRL-NODE-124"));
        assert!(inv.cpu.logical_cores > 0 && inv.memory.total_bytes > 0);

        // A 4-vCPU VM: 2 physical cores, 4 threads to run on. The core gets 4.
        let mut vm = inv.clone();
        (vm.cpu.physical_cores, vm.cpu.logical_cores) = (Some(2), 4);
        assert_eq!(vm.to_proto(Path::new(".")).cpu_cores, 4);
        let pb = inv.to_proto(Path::new("."));
        assert_eq!(pb.gpus.len(), 3);
        assert_eq!(pb.gpus[0].vendor, "nvidia");
        assert_eq!(pb.ram_bytes, inv.memory.total_bytes);
        assert!(pb.gpus.iter().all(|g| g.nvlink_peers.is_empty()));

        // GB-10: direct links and a shared NVSwitch both count; the switch id is not sent.
        let mut linked = inv.clone();
        let (u0, u1, u2) = (
            inv.gpus[0].uuid.clone(),
            inv.gpus[1].uuid.clone(),
            inv.gpus[2].uuid.clone(),
        );
        linked.gpus[0].nvlink_peers = vec![u1.clone()];
        linked.gpus[1].nvlink_peers = vec![u0.clone(), "00000000:C1:00.0".into()];
        linked.gpus[2].nvlink_peers = vec!["00000000:C1:00.0".into()];
        let pb = linked.to_proto(Path::new("."));
        assert_eq!(pb.gpus[0].nvlink_peers, std::slice::from_ref(&u1));
        assert_eq!(pb.gpus[1].nvlink_peers, [u0, u2]);
        assert_eq!(pb.gpus[2].nvlink_peers, [u1]);

        // Device 1 of backend a is lost: telemetry keeps inventory indexes.
        a.inject(Fault::DeviceLost { index: 1 });
        let t = collect_telemetry(&backends, &inv, Path::new("."));
        assert_eq!(t.gpus.iter().map(|s| s.index).collect::<Vec<_>>(), [0, 2]);
        assert_eq!(t.errors.len(), 1);
        let pb = t.to_proto();
        assert_eq!(pb.gpus.len(), 2);
        assert!(pb.time.is_some());
    }

    #[test]
    fn gpu_events_reach_the_core_and_the_attempts_once() {
        let a = Arc::new(FakeHw::with_gpus(1, "Fake A100", 80 << 30));
        let backends: Vec<Arc<dyn HwBackend>> = vec![a.clone()];
        let events = GpuEvents::default();
        let mut live = events.subscribe();
        a.inject(Fault::DeviceLost { index: 0 });
        events.pump(&backends);
        events.pump(&backends);
        events.queue(HwEvent::now(
            "GPU-x",
            HwEventKind::MemoryNotFreed {
                used_bytes: 7,
                baseline_bytes: 1,
            },
        ));
        assert_eq!(live.try_recv().unwrap().kind, HwEventKind::DeviceLost);
        assert!(
            live.try_recv().is_err(),
            "cleanup events stay with the core"
        );
        let mut t = collect_telemetry(&backends, &collect_inventory(&backends), Path::new("."));
        t.events = events.take();
        let pb = t.to_proto();
        let kinds: Vec<_> = pb
            .gpu_events
            .iter()
            .map(|e| (e.kind(), e.memory_used_bytes))
            .collect();
        use mrl_proto::agent::v1::GpuEventKind;
        assert_eq!(
            kinds,
            [(GpuEventKind::Lost, 0), (GpuEventKind::MemoryNotFreed, 7)]
        );
        assert!(events.take().is_empty(), "taken once");
    }

    #[test]
    fn nvidia_gpus_are_bound_by_uuid() {
        let a: Arc<dyn HwBackend> = Arc::new(FakeHw::with_gpus(2, "Fake A100", 80 << 30));
        let mut inv = collect_inventory(&[a]);
        inv.gpus[0].vendor = GpuVendor::Amd;
        assert_eq!(
            visible_devices(&inv, &[1, 0, 9]),
            ["GPU-fake-Fake-A100-1", "0", "9"]
        );
    }

    #[test]
    fn event_json_is_flat() {
        let e = HwEvent {
            uuid: "GPU-1".into(),
            kind: HwEventKind::Xid { code: 79 },
            at_unix_ms: 5,
        };
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            serde_json::json!({"uuid": "GPU-1", "kind": "xid", "code": 79, "at_unix_ms": 5})
        );
    }
}
