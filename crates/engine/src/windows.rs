//! Versioned messages and the fixed WinRM endpoint used by the Windows manager.
use crate::{domain::*, policy::identifier, store};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub(crate) const LIMIT: usize = 4 * 1024 * 1024;
pub(crate) const VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Authentication {
    Kerberos,
    HttpsNegotiate,
    HttpsLocal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub name: String,
    pub host: String,
    pub computer_name: String,
    pub smbios_uuid: String,
    pub authentication: Authentication,
    pub runner_sha256: String,
    #[serde(default)]
    pub certificate_sha256: Option<String>,
}

pub(crate) fn guid(s: &str) -> bool {
    uuid::Uuid::try_parse(s).is_ok_and(|v| {
        !v.is_nil()
            && v.as_u128() != u128::MAX
            && v.hyphenated().to_string().eq_ignore_ascii_case(s)
    })
}

impl Endpoint {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            identifier(&self.name)
                && dns_name(&self.host)
                && dns_name(&self.computer_name)
                && !self.computer_name.contains('.'),
            "invalid registered host/name"
        );
        ensure!(
            match self.authentication {
                Authentication::Kerberos => self.certificate_sha256.is_none(),
                Authentication::HttpsNegotiate | Authentication::HttpsLocal => self
                    .certificate_sha256
                    .as_deref()
                    .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
            },
            "HTTPS requires a registered listener certificate SHA-256; use no certificate pin with Kerberos"
        );
        ensure!(guid(&self.smbios_uuid), "invalid SMBIOS UUID");
        ensure!(
            self.runner_sha256.len() == 64
                && self.runner_sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid runner SHA-256"
        );
        Ok(())
    }
}

fn dns_name(s: &str) -> bool {
    s.len() <= 253
        && s.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
        && s.parse::<std::net::IpAddr>().is_err()
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Method {
    Observe {
        request: Option<Request>,
    },
    Authorize {
        job_id: String,
        record: Box<PlanRecord>,
        gate: Attestation,
    },
    Release {
        job_id: String,
        plan_id: String,
    },
    Submit {
        request: Request,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Envelope {
    pub version: u32,
    pub request_id: String,
    pub device: String,
    pub method: Method,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Reply {
    Observation { report: Box<RunnerReport> },
    Authorized,
    Released,
    Rejected { reason: String },
    Accepted { receipt: Receipt },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Response {
    pub version: u32,
    pub request_id: String,
    pub device: String,
    pub reply: Reply,
}

pub(crate) fn read_json<T: DeserializeOwned>(reader: impl Read) -> Result<T> {
    let mut data = Vec::new();
    reader.take(LIMIT as u64 + 1).read_to_end(&mut data)?;
    ensure!(data.len() <= LIMIT, "message exceeds size limit");
    Ok(serde_json::from_slice(&data)?)
}

fn system_program(relative: &str) -> Result<PathBuf> {
    ensure!(cfg!(windows), "Windows x64 is required for this operation");
    let root = std::env::var_os("SystemRoot").context("SystemRoot missing")?;
    Ok(Path::new(&root).join("System32").join(relative))
}

fn powershell<T: DeserializeOwned>(script: &'static str, input: &impl Serialize) -> Result<T> {
    run_ps("-Command", std::ffi::OsStr::new(script), input)
}

fn fixed_script<T: DeserializeOwned>(
    name: &str,
    expected: &str,
    input: &impl Serialize,
) -> Result<T> {
    let exe = std::env::current_exe()?;
    let path = exe
        .parent()
        .context("missing executable directory")?
        .join(name);
    let source =
        fs::read_to_string(&path).with_context(|| format!("missing bundled script {name}"))?;
    ensure!(
        source.replace("\r\n", "\n") == expected.replace("\r\n", "\n"),
        "bundled script content mismatch: {name}"
    );
    run_ps("-File", path.as_os_str(), input)
}

fn run_ps<T: DeserializeOwned>(
    flag: &str,
    argument: &std::ffi::OsStr,
    input: &impl Serialize,
) -> Result<T> {
    let bytes = serde_json::to_vec(input)?;
    ensure!(bytes.len() <= LIMIT, "request too large");
    let mut child = Command::new(system_program(r"WindowsPowerShell\v1.0\powershell.exe")?)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", flag])
        .arg(argument)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let result = (|| {
        let mut stdin = child.stdin.take().context("missing PowerShell input")?;
        stdin.write_all(&bytes)?;
        drop(stdin);
        read_json(child.stdout.take().context("missing PowerShell output")?)
    })();
    // Closing stdout on an oversized response also prevents a blocked writer.
    let status = child.wait()?;
    ensure!(
        status.success(),
        "fixed PowerShell operation failed ({status}); inspect local Windows logs"
    );
    result
}

pub(crate) fn operator_sid() -> Result<String> {
    let sid: String = powershell(
        r#"$ErrorActionPreference='Stop'
$id=[Security.Principal.WindowsIdentity]::GetCurrent()
if (-not ([Security.Principal.WindowsPrincipal]::new($id)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {exit 5}
$id.User.Value | ConvertTo-Json -Compress"#,
        &(),
    )?;
    Ok(sid)
}

pub(crate) fn validate_directory(dir: &Path, create: bool) -> Result<()> {
    let path = std::path::absolute(dir)?;
    let ok: bool = fixed_script(
        "State.ps1",
        include_str!("../../../windows/State.ps1"),
        &json!({"path":path,"operation":if create {"create"}else{"validate"}}),
    )?;
    ensure!(ok, "management directory ACL validation failed");
    Ok(())
}

pub(crate) fn init_manager(dir: &Path) -> Result<String> {
    validate_directory(dir, true)?;
    let lock = fs::File::create_new(dir.join("manager.lock"))?;
    lock.lock()?;
    fs::File::create_new(dir.join("daemon.lock"))?;
    let device = id();
    fs::write(dir.join("channel.id"), id())?;
    store::init(&dir.join("manager.sqlite3"), &device)?;
    let db = store::connection(&dir.join("manager.sqlite3"), false)?;
    db.execute_batch("CREATE TABLE endpoint(singleton INTEGER PRIMARY KEY CHECK(singleton=1),body TEXT NOT NULL)")?;
    Ok(device)
}

pub(crate) struct WinRm {
    pub device: String,
    pub endpoint: Endpoint,
}

impl WinRm {
    fn exchange(&self, method: Method) -> Result<Option<Reply>> {
        let req = Envelope {
            version: VERSION,
            request_id: id(),
            device: self.device.clone(),
            method,
        };
        #[derive(Deserialize)]
        #[serde(tag = "status", rename_all = "snake_case")]
        enum Exchange {
            Online { response: String },
            Offline,
            Rejected { reason: String },
        }
        let result: Exchange = fixed_script(
            "WinRM.ps1",
            include_str!("../../../windows/WinRM.ps1"),
            &json!({"endpoint":self.endpoint,"message":serde_json::to_string(&req)?}),
        )?;
        match result {
            Exchange::Offline => Ok(None),
            Exchange::Rejected { reason } => {
                bail!("WinRM/Runner refused {}: {}", self.endpoint.name, reason)
            }
            Exchange::Online { response } => {
                let response: Response = serde_json::from_str(&response)?;
                ensure!(
                    response.version == VERSION
                        && response.device == req.device
                        && response.request_id == req.request_id,
                    "invalid runner response binding"
                );
                match response.reply {
                    Reply::Rejected { reason } => bail!("runner refused request: {reason}"),
                    reply => Ok(Some(reply)),
                }
            }
        }
    }
}

impl Transport for WinRm {
    fn release(&self, job: &Job) -> Result<Option<()>> {
        match self.exchange(Method::Release {
            job_id: job.id.clone(),
            plan_id: job.plan_id.clone(),
        })? {
            None => Ok(None),
            Some(Reply::Released) => Ok(Some(())),
            _ => bail!("unexpected release response"),
        }
    }

    fn observe(&self, req: Option<&Request>) -> Result<Option<RunnerReport>> {
        match self.exchange(Method::Observe {
            request: req.cloned(),
        })? {
            None => Ok(None),
            Some(Reply::Observation { report }) => {
                let w = report
                    .snapshot
                    .windows
                    .as_ref()
                    .context("Windows inventory missing")?;
                ensure!(
                    self.endpoint
                        .computer_name
                        .eq_ignore_ascii_case(&w.computer_name)
                        && self
                            .endpoint
                            .smbios_uuid
                            .eq_ignore_ascii_case(&w.smbios_uuid)
                        && report.snapshot.device == self.device,
                    "registered device changed"
                );
                Ok(Some(*report))
            }
            _ => bail!("unexpected observation response"),
        }
    }
    fn authorize(&self, job: &Job, record: PlanRecord, gate: &Attestation) -> Result<()> {
        ensure!(
            matches!(
                self.exchange(Method::Authorize {
                    job_id: job.id.clone(),
                    record: Box::new(record),
                    gate: gate.clone()
                })?,
                Some(Reply::Authorized)
            ),
            "runner did not confirm the maintenance authorization"
        );
        Ok(())
    }
    fn submit(&self, request: &Request) -> Result<Receipt> {
        match self.exchange(Method::Submit {
            request: request.clone(),
        })? {
            Some(Reply::Accepted { receipt }) => Ok(receipt),
            _ => bail!("runner acceptance unconfirmed"),
        }
    }
}

pub(crate) fn start_task(name: &str) -> Result<()> {
    let status = Command::new(system_program("schtasks.exe")?)
        .args(["/Run", "/TN", name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    ensure!(status.success(), "registered task {name} failed to start");
    Ok(())
}

pub(crate) fn host_probe(config: &crate::runner::RunnerConfig, fast: bool) -> Result<Snapshot> {
    fixed_script(
        "Provider.ps1",
        include_str!("../../../windows/Provider.ps1"),
        &json!({"command":if fast {"host"}else{"observe"},"config":config}),
    )
}

pub(crate) fn apply(
    config: &crate::runner::RunnerConfig,
    request: &Request,
    min_free: u64,
    max_download_attempts: u32,
    previous_reboot: bool,
) -> Result<Value> {
    fixed_script(
        "Provider.ps1",
        include_str!("../../../windows/Provider.ps1"),
        &json!({"command":"apply","config":config,
        "request":request,"max_download_attempts":max_download_attempts,"minimum_free_bytes":min_free,"previous_reboot":previous_reboot}),
    )
}
