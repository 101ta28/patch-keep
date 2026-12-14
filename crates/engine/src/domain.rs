use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?)
}

pub(crate) fn digest<T: Serialize>(value: &T) -> Result<String> {
    let hash = Sha256::digest(serde_json::to_vec(value)?);
    let mut encoded = String::with_capacity(hash.len() * 2);
    for byte in hash {
        write!(&mut encoded, "{byte:02x}")?;
    }
    Ok(encoded)
}

pub(crate) fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "snake_case", deny_unknown_fields)]
pub enum Target {
    Installer {
        definition: Box<crate::Installer>,
    },
    #[serde(rename = "wua")]
    Wua {
        update_id: String,
        revision: u32,
        source: String,
        bundles: Vec<String>,
    },
    #[serde(rename = "winget")]
    WinGet {
        package_id: String,
        version: String,
        source: String,
        scope: String,
    },
    MockWua {
        update_id: String,
        revision: u32,
        source: String,
    },
    MockWinGet {
        package_id: String,
        version: String,
        source: String,
        scope: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: String,
    pub device: String,
    pub targets: Vec<Target>,
    pub window_start: i64,
    pub window_end: i64,
    pub max_reboots: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<crate::Policy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_evidence: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_job: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanRecord {
    pub plan: Plan,
    pub digest: String,
    pub approved_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub device: String,
    pub boot: u64,
    pub installed: Option<Vec<Target>>,
    pub interactive_users: Option<bool>,
    pub pending_reboot: Option<bool>,
    pub healthy: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<WindowsInventory>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowsInventory {
    pub computer_name: String,
    pub smbios_uuid: String,
    pub os: String,
    pub edition: String,
    pub display_version: String,
    pub build: u32,
    pub ubr: u32,
    pub architecture: String,
    pub free_bytes: u64,
    pub candidates: Vec<Target>,
    pub evidence: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Install { target: Target },
    Reboot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub protocol_version: u32,
    pub device: String,
    pub job_id: String,
    pub plan_id: String,
    pub plan_digest: String,
    pub action_id: String,
    pub boot: u64,
    pub valid_from: i64,
    pub valid_until: i64,
    pub operation: Operation,
}

impl Request {
    pub(crate) fn validate_start(&self, obs: &Snapshot, time: i64) -> Result<()> {
        ensure!(self.protocol_version == 1, "unsupported protocol version");
        ensure!(
            self.device == obs.device && self.boot == obs.boot,
            "device or boot changed"
        );
        ensure!(
            (self.valid_from..self.valid_until).contains(&time),
            "outside approval window or attestation expired"
        );
        ensure!(
            obs.interactive_users == Some(false),
            "interactive users present or unknown"
        );
        ensure!(
            obs.healthy == Some(true),
            "health check failed or unavailable"
        );
        let installed = obs
            .installed
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("inventory unavailable"))?;
        match &self.operation {
            Operation::Install { target } => {
                ensure!(!installed.contains(target), "target already installed");
                ensure!(
                    obs.pending_reboot == Some(false),
                    "pending reboot or unknown"
                );
            }
            Operation::Reboot => ensure!(
                obs.pending_reboot == Some(true),
                "no observed reboot requirement"
            ),
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Receipt {
    Running,
    Succeeded,
    Failed,
    Unknown,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RunnerReport {
    pub snapshot: Snapshot,
    pub receipt: Option<Receipt>,
}

/// Transport calls may fail after the runner accepted a request.
pub(crate) trait Transport {
    fn observe(&self, request: Option<&Request>) -> Result<Option<RunnerReport>>;
    fn submit(&self, request: &Request) -> Result<Receipt>;
    /// None means offline. An authenticated refusal is an error.
    fn release(&self, job: &Job) -> Result<Option<()>>;
    fn authorize(&self, job: &Job, plan: PlanRecord, gate: &Attestation) -> Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    AwaitingMaintenance,
    Reconciling,
    Installing,
    Rebooting,
    AwaitingProtectionRestore,
    ReleasingForRestore,
    AwaitingRestoredBoot,
    PersistenceCheck,
    Completed,
    NeedsAttention,
    AwaitingReplan,
    Cancelling,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attestation {
    pub boot: u64,
    pub actor: String,
    pub observed_at: i64,
    pub valid_until: i64,
    #[serde(default)]
    pub maintenance_mode: bool,
}

impl Attestation {
    pub(crate) fn current(&self, boot: u64, time: i64) -> bool {
        self.boot == boot && (self.observed_at..self.valid_until).contains(&time)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub device: String,
    pub plan_id: String,
    pub state: State,
    pub maintenance: Option<Attestation>,
    pub protection: Option<Attestation>,
    pub intent: Option<Request>,
    pub reconciled: Vec<Target>,
    pub verified_boot: Option<u64>,
    #[serde(default)]
    pub verified_build: Option<(u32, u32)>,
    #[serde(default)]
    pub reboot_required_boot: Option<u64>,
    #[serde(default)]
    pub last_observed_at: Option<i64>,
    pub reboots: u32,
    #[serde(default)]
    pub install_rounds: u32,
    #[serde(default)]
    pub cancel_requested: bool,
    #[serde(default)]
    pub suspended_state: Option<State>,
    pub paused: bool,
    pub offline_since: Option<i64>,
    pub reboot_deadline: Option<i64>,
}

impl Job {
    pub(crate) fn finished(&self) -> bool {
        matches!(self.state, State::Completed | State::Cancelled)
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Gate {
    MaintenanceReady,
    MaintenanceModeReady,
    CommitAndRestore,
    SavedAndRestore,
    ProtectionRestored,
}

pub(crate) fn check_actor(actor: &str) -> Result<()> {
    ensure!(
        !actor.trim().is_empty() && actor.len() <= 80 && !actor.chars().any(char::is_control),
        "invalid operator ID"
    );
    Ok(())
}
