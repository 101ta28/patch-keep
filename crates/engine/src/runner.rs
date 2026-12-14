//! Target-local journal. A new worker may claim queued work, never a previously claimed install.
use crate::{
    domain::*,
    policy::identifier,
    store,
    windows::{self, Envelope, Method, Reply, Response, VERSION, guid},
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunnerConfig {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub installers: Vec<crate::Installer>,
    pub device: String,
    pub computer_name: String,
    pub smbios_uuid: String,
    #[serde(default)]
    pub enable_changes: bool,
    #[serde(default)]
    pub inventory_drivers: bool,
    #[serde(default)]
    pub game_clients: Vec<String>,
    pub wua_source: Option<String>,
    pub winget_module_version: Option<String>,
    #[serde(default)]
    pub applications: Vec<MachinePackage>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachinePackage {
    pub id: String,
    pub source: String,
    pub uninstall_key: String,
    pub source_url: String,
}

fn valid_registration(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 200
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"{} -_.".contains(&b))
}

impl RunnerConfig {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == 1
                && guid(&self.device)
                && guid(&self.smbios_uuid)
                && identifier(&self.computer_name),
            "invalid local device registration"
        );
        crate::installer::validate(&self.installers)?;
        ensure!(self.game_clients.len() <= 32, "too many game clients");
        for (index, key) in self.game_clients.iter().enumerate() {
            ensure!(
                valid_registration(key)
                    && !matches!(key.as_str(), "." | "..")
                    && key.trim() == key
                    && !self.game_clients[..index]
                        .iter()
                        .any(|k| k.eq_ignore_ascii_case(key)),
                "invalid or duplicate game client registration"
            );
        }
        if let Some(source) = &self.wua_source {
            ensure!(guid(source), "expected WUA default service UUID");
        }
        if let Some(version) = &self.winget_module_version {
            ensure!(
                (2..=4).contains(&version.split('.').count())
                    && version.split('.').all(|s| s.parse::<u16>().is_ok()),
                "invalid WinGet module version"
            );
        }
        ensure!(
            self.applications.len() <= 64
                && (self.applications.is_empty() || self.winget_module_version.is_some()),
            "missing module pin or too many packages"
        );
        for (i, p) in self.applications.iter().enumerate() {
            ensure!(
                identifier(&p.id)
                    && identifier(&p.source)
                    && valid_registration(&p.uninstall_key)
                    && p.source_url.starts_with("https://")
                    && !p.source_url.contains(['@', '?', '#'])
                    && !self.applications[..i]
                        .iter()
                        .any(|v| v.id.eq_ignore_ascii_case(&p.id)),
                "invalid machine package definition"
            );
        }
        Ok(())
    }
    fn permits(&self, target: &Target) -> bool {
        match target {
            Target::Installer { definition } => self.installers.contains(definition),
            Target::Wua {
                update_id,
                revision,
                source,
                bundles,
            } => {
                bundles.len() <= 4096
                    && bundles.iter().all(|s| {
                        s.split_once(':').is_some_and(|(id, rev)| {
                            guid(id) && rev.parse::<u32>().is_ok_and(|n| n > 0)
                        })
                    })
                    && guid(update_id)
                    && *revision > 0
                    && self
                        .wua_source
                        .as_ref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(source))
            }
            Target::WinGet {
                package_id,
                source,
                scope,
                version,
            } => {
                scope == "machine"
                    && identifier(version)
                    && self
                        .applications
                        .iter()
                        .any(|p| p.id == *package_id && p.source == *source)
            }
            _ => false,
        }
    }
}

const SCHEMA:&str="
CREATE TABLE identity(device TEXT PRIMARY KEY);
CREATE TABLE closed_jobs(job_id TEXT PRIMARY KEY,plan_id TEXT NOT NULL);
CREATE TABLE grant_record(singleton INTEGER PRIMARY KEY CHECK(singleton=1),body TEXT NOT NULL);
CREATE TABLE actions(id TEXT PRIMARY KEY, digest TEXT NOT NULL, request TEXT NOT NULL, state TEXT NOT NULL,
    result TEXT, received INTEGER NOT NULL);
CREATE UNIQUE INDEX active_action ON actions((1)) WHERE state IN ('queued','running','restarting','unknown');
CREATE TABLE probes(id TEXT PRIMARY KEY,requested INTEGER NOT NULL, fast INTEGER NOT NULL,state TEXT NOT NULL,result TEXT);
PRAGMA user_version=1;";

#[derive(Serialize, Deserialize)]
struct Grant {
    job_id: String,
    record: PlanRecord,
    gate: Attestation,
}

impl Grant {
    fn check(&self, req: &Request, cfg: &RunnerConfig, t: i64) -> Result<()> {
        let plan = &self.record.plan;
        ensure!(
            cfg.enable_changes
                && req.protocol_version == VERSION
                && guid(&req.action_id)
                && req.device == cfg.device
                && req.device == plan.device
                && req.job_id == self.job_id
                && req.plan_id == plan.id
                && self.record.approved_by.is_some()
                && req.plan_digest == self.record.digest
                && digest(plan)? == req.plan_digest,
            "unapproved action"
        );
        ensure!(
            self.gate.current(req.boot, t)
                && req.valid_from >= self.gate.observed_at.max(plan.window_start)
                && req.valid_until <= self.gate.valid_until.min(plan.window_end)
                && (req.valid_from..req.valid_until).contains(&t),
            "authorization expired or boot mismatch"
        );
        if let Operation::Install { target } = &req.operation {
            ensure!(
                plan.targets.contains(target) && cfg.permits(target),
                "unauthorized target"
            );
        }
        Ok(())
    }
}

pub struct LocalRunner {
    dir: PathBuf,
    config: RunnerConfig,
}

impl LocalRunner {
    pub fn from_installation(dir: &Path) -> Result<Self> {
        let config: RunnerConfig = toml::from_str(&fs::read_to_string(dir.join("runner.toml"))?)?;
        config.validate()?;
        Ok(Self {
            dir: dir.to_owned(),
            config,
        })
    }

    pub fn init(&self) -> Result<()> {
        let path = self.dir.join("runner.sqlite3");
        File::create_new(&path).context("runner journal already exists")?;
        let mut db = store::connection(&path, true)?;
        let tx = db.transaction()?;
        tx.execute_batch(SCHEMA)?;
        tx.execute("INSERT INTO identity VALUES(?)", [&self.config.device])?;
        File::create_new(self.dir.join("worker.lock"))?;
        tx.commit()?;
        Ok(())
    }
    fn db(&self) -> Result<Connection> {
        let db = store::connection(&self.dir.join("runner.sqlite3"), false)?;
        let device: String = db.query_one("SELECT device FROM identity", [], |r| r.get(0))?;
        ensure!(
            device == self.config.device,
            "journal registration mismatch"
        );
        Ok(db)
    }
    fn grant(db: &Connection) -> Result<Grant> {
        let body: String =
            db.query_one("SELECT body FROM grant_record WHERE singleton=1", [], |r| {
                r.get(0)
            })?;
        Ok(serde_json::from_str(&body)?)
    }

    fn authorize(&self, grant: Grant) -> Result<()> {
        let record = &grant.record;
        let time = now()?;
        check_actor(&grant.gate.actor)?;
        ensure!(
            grant.gate.boot > 0
                && grant.gate.current(grant.gate.boot, time)
                && grant
                    .gate
                    .valid_until
                    .saturating_sub(grant.gate.observed_at)
                    <= 1800
                && time < record.plan.window_end,
            "invalid maintenance confirmation"
        );
        ensure!(
            self.config.enable_changes
                && guid(&grant.job_id)
                && guid(&record.plan.id)
                && record.plan.device == self.config.device
                && record.approved_by.is_some()
                && record.digest == digest(&record.plan)?
                && record.plan.targets.iter().all(|t| self.config.permits(t)),
            "invalid plan or changes disabled on target"
        );
        let policy = record
            .plan
            .policy
            .as_ref()
            .context("Windows plan requires a policy")?;
        policy.validate()?;
        ensure!(
            policy.window()? == (record.plan.window_start, record.plan.window_end)
                && record.plan.max_reboots == policy.execution.max_reboots_per_job
                && record.plan.targets.iter().all(|t| policy.permits(t))
                && (!grant.gate.maintenance_mode || policy.recovery.allow_maintenance_mode_updates),
            "plan/policy mismatch"
        );
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        ensure!(!tx.query_one("SELECT EXISTS(SELECT 1 FROM actions WHERE state IN ('queued','running','restarting','unknown'))",[],|r|r.get::<_,bool>(0))?,
            "previous action unresolved");
        let owner: Option<(String,String)> = tx
            .query_row(
                "SELECT json_extract(body,'$.job_id'),json_extract(body,'$.record.digest') FROM grant_record",
                [],
                |r| Ok((r.get(0)?,r.get(1)?)),
            )
            .optional()?;
        ensure!(
            owner.is_none_or(|(id, digest)| id == grant.job_id && digest == record.digest),
            "device reserved by another job"
        );
        ensure!(
            !tx.query_one(
                "SELECT EXISTS(SELECT 1 FROM closed_jobs WHERE job_id=?)",
                [&grant.job_id],
                |r| r.get::<_, bool>(0)
            )?,
            "closed job replay"
        );
        tx.execute(
            "INSERT OR REPLACE INTO grant_record VALUES(1,?)",
            [serde_json::to_string(&grant)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn release(&self, id: &str, plan: &str) -> Result<()> {
        ensure!(guid(id) && guid(plan), "invalid job or plan ID");
        let mut db = self.db()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let g: Option<String> = tx
            .query_row("SELECT body FROM grant_record", [], |r| r.get(0))
            .optional()?;
        ensure!(!tx.query_one("SELECT EXISTS(SELECT 1 FROM actions WHERE state IN ('queued','running','restarting','unknown'))",[],|r|r.get::<_,bool>(0))?,"target action unresolved");
        let closed_plan: Option<String> = tx
            .query_row(
                "SELECT plan_id FROM closed_jobs WHERE job_id=?",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        ensure!(
            closed_plan.as_deref().is_none_or(|p| p == plan),
            "closed job belongs to another plan"
        );
        if let Some(g) = g {
            let owner: Grant = serde_json::from_str(&g)?;
            ensure!(
                owner.job_id == id && owner.record.plan.id == plan,
                "different active job"
            );
            tx.execute("DELETE FROM grant_record", [])?;
        }
        tx.execute(
            "INSERT OR IGNORE INTO closed_jobs VALUES(?,?)",
            params![id, plan],
        )?;
        tx.commit()?;
        Ok(())
    }
    fn enqueue(&self, req: &Request) -> Result<(Receipt, bool)> {
        let mut db = self.db()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(receipt) = lookup(&tx, req)? {
            return Ok((receipt, false));
        }
        let grant = Self::grant(&tx)?;
        grant.check(req, &self.config, now()?)?;
        let (kind, limit) = match &req.operation {
            Operation::Install { .. } => (
                "install",
                grant
                    .record
                    .plan
                    .policy
                    .as_ref()
                    .context("missing policy")?
                    .execution
                    .max_update_rounds,
            ),
            Operation::Reboot => {
                ensure!(
                    Self::provider_reboot(&tx, req.boot, Some(&req.job_id))?,
                    "no update from this job requested a reboot in this boot"
                );
                ("reboot", grant.record.plan.max_reboots)
            }
        };
        let (count, duplicate): (u32,bool) = tx.query_one(
            "SELECT count(*),coalesce(max(json_extract(request,'$.operation')=json_extract(?,'$.operation') AND json_extract(request,'$.boot')=?),0)
             FROM actions WHERE json_extract(request,'$.job_id')=? AND json_extract(request,'$.operation.operation')=?",
            params![serde_json::to_string(req)?, i64::try_from(req.boot)?, req.job_id, kind], |r| Ok((r.get(0)?,r.get(1)?)))?;
        ensure!(
            count < limit && !duplicate,
            "action budget exhausted or operation already attempted in this boot"
        );
        tx.execute(
            "INSERT INTO actions(id,digest,request,state,received) VALUES(?,?,?,'queued',?)",
            params![
                req.action_id,
                digest(req)?,
                serde_json::to_string(req)?,
                now()?
            ],
        )?;
        tx.commit()?;
        Ok((Receipt::Running, true))
    }

    fn probe(&self, nonce: &str, fast: bool) -> Result<Snapshot> {
        let db = self.db()?;
        db.execute("DELETE FROM probes WHERE requested<?", [now()? - 3600])?;
        db.execute(
            "INSERT INTO probes VALUES(?,?,?,'queued',NULL)",
            params![nonce, now()?, fast],
        )?;
        windows::start_task(r"\PatchKeep-Probe")?;
        let deadline = Instant::now() + Duration::from_secs(240);
        while Instant::now() < deadline {
            let (state, body): (String, Option<String>) =
                db.query_one("SELECT state,result FROM probes WHERE id=?", [nonce], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            if state == "done" {
                db.execute("DELETE FROM probes WHERE id=?", [nonce])?;
                return Ok(serde_json::from_str(
                    &body.context("probe result missing")?,
                )?);
            }
            ensure!(
                state != "failed",
                "SYSTEM inventory failed; inspect runner and provider configuration"
            );
            std::thread::sleep(Duration::from_millis(250));
        }
        bail!("fresh SYSTEM inventory timed out")
    }

    /// Called only by the pre-registered read-only SYSTEM task.
    pub fn probe_worker(&self) -> Result<()> {
        let db = self.db()?;
        loop {
            let probe:Option<(String,bool)>=db.query_row("SELECT id,fast FROM probes WHERE state='queued' AND requested>=? ORDER BY requested LIMIT 1",[now()?-240],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
            let Some((probe, fast)) = probe else {
                return Ok(());
            };
            if db.execute(
                "UPDATE probes SET state='running' WHERE id=? AND state='queued'",
                [&probe],
            )? == 0
            {
                continue;
            }
            match windows::host_probe(&self.config, fast) {
                Ok(obs) => {
                    db.execute(
                        "UPDATE probes SET state='done',result=? WHERE id=?",
                        params![serde_json::to_string(&obs)?, probe],
                    )?;
                }
                Err(e) => {
                    db.execute("UPDATE probes SET state='failed' WHERE id=?", [probe])?;
                    return Err(e);
                }
            }
        }
    }

    fn provider_reboot(db: &Connection, boot: u64, job_id: Option<&str>) -> Result<bool> {
        Ok(db.query_one("SELECT EXISTS(SELECT 1 FROM actions WHERE state='succeeded' AND json_extract(request,'$.operation.operation')='install' AND json_extract(result,'$.reboot_required')=1
            AND json_extract(request,'$.boot')=? AND (? IS NULL OR json_extract(request,'$.job_id')=?))",params![i64::try_from(boot)?,job_id,job_id],|r|r.get(0))?)
    }

    fn observe(&self, req: Option<&Request>, nonce: &str) -> Result<RunnerReport> {
        let db = self.db()?;
        // Read the receipt first. A later terminal receipt must never be paired with earlier inventory.
        let mut receipt = req.map(|r| lookup(&db, r)).transpose()?.flatten();
        let mut snapshot = self.probe(nonce, receipt == Some(Receipt::Running))?;
        if snapshot.pending_reboot.is_some() && Self::provider_reboot(&db, snapshot.boot, None)? {
            snapshot.pending_reboot = Some(true);
        }
        if let Some(r) = req
            && receipt == Some(Receipt::Running)
        {
            let (state, received): (String, i64) = db.query_one(
                "SELECT state,received FROM actions WHERE id=?",
                [&r.action_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if state == "restarting"
                && snapshot.boot > r.boot
                && snapshot.pending_reboot == Some(false)
            {
                db.execute(
                    "UPDATE actions SET state='succeeded' WHERE id=? AND state='restarting'",
                    [&r.action_id],
                )?;
                receipt = lookup(&db, r)?;
            } else if state == "running"
                || (state == "queued" && now()? >= r.valid_until.min(received + 240))
            {
                let lock = self.worker_lock()?;
                if lock.try_lock().is_ok() {
                    db.execute(
                        "UPDATE actions SET state='unknown' WHERE id=? AND state=?",
                        params![r.action_id, state],
                    )?;
                    receipt = lookup(&db, r)?;
                }
            }
        }
        if let Some(r) = req
            && let Some(w) = snapshot.windows.as_mut()
        {
            let result: Option<String> = db
                .query_row(
                    "SELECT result FROM actions WHERE id=?",
                    [&r.action_id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            if let Some(result) = result {
                w.evidence["action_result"] = serde_json::from_str(&result)?;
            }
        }
        Ok(RunnerReport { snapshot, receipt })
    }

    fn worker_lock(&self) -> Result<File> {
        Ok(File::options()
            .read(true)
            .write(true)
            .open(self.dir.join("worker.lock"))?)
    }

    /// Persist the claim before calling any provider. Another worker cannot reclaim it after a crash.
    pub fn action_worker(&self) -> Result<()> {
        let lock = self.worker_lock()?;
        lock.try_lock()
            .context("another action worker is running")?;
        let mut db = self.db()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let body: Option<String> = tx
            .query_row(
                "SELECT request FROM actions WHERE state='queued'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(body) = body else { return Ok(()) };
        let req: Request = serde_json::from_str(&body)?;
        let grant = Self::grant(&tx)?;
        tx.execute(
            "UPDATE actions SET state='running' WHERE id=?",
            [&req.action_id],
        )?;
        tx.commit()?;
        let mut entered_provider = false;
        let result = (|| -> Result<Value> {
            grant.check(&req, &self.config, now()?)?;
            let mut obs = windows::host_probe(&self.config, false)?;
            let previous_reboot = Self::provider_reboot(&db, obs.boot, Some(&req.job_id))?;
            if previous_reboot && obs.pending_reboot.is_some() {
                obs.pending_reboot = Some(true);
            }
            req.validate_start(&obs, now()?)?;
            let policy = grant
                .record
                .plan
                .policy
                .as_ref()
                .context("missing policy")?;
            ensure!(
                crate::engine::sources_match(&grant.record.plan, &obs),
                "approved provider source changed"
            );
            let w = obs.windows.context("incomplete inventory")?;
            ensure!(
                w.free_bytes >= policy.execution.minimum_free_bytes,
                "insufficient disk space"
            );
            ensure!(
                !policy.offered(&w.candidates).iter().any(|t| !grant
                    .record
                    .plan
                    .targets
                    .contains(t)),
                "new unapproved candidate"
            );
            if let Operation::Install { target } = &req.operation {
                ensure!(w.candidates.contains(target), "target no longer offered");
            } else {
                db.execute(
                    "UPDATE actions SET state='restarting' WHERE id=?",
                    [&req.action_id],
                )?;
            }
            entered_provider = true;
            windows::apply(
                &self.config,
                &req,
                policy.execution.minimum_free_bytes,
                policy.execution.max_download_attempts.unwrap_or(1),
                previous_reboot,
            )
        })();
        match result {
            Ok(evidence) => {
                let state = match evidence.get("outcome").and_then(Value::as_str) {
                    Some("succeeded") if matches!(req.operation, Operation::Reboot) => "restarting",
                    Some("succeeded") => "succeeded",
                    Some("failed") => "failed",
                    _ => "unknown",
                };
                db.execute(
                    "UPDATE actions SET state=?,result=? WHERE id=?",
                    params![state, evidence.to_string(), req.action_id],
                )?;
                Ok(())
            }
            Err(e) => {
                let outcome = if entered_provider {
                    "unknown"
                } else {
                    "failed"
                };
                db.execute(
                    "UPDATE actions SET state=?,result=? WHERE id=? AND state='running'",
                    params![outcome,
                        json!({"outcome":outcome,"stage":if entered_provider {"provider"}else{"preflight"},"reason":e.to_string()}).to_string(),
                        req.action_id
                    ],
                )?;
                Err(e)
            }
        }
    }

    pub fn exchange(&self, reader: impl std::io::Read, writer: impl std::io::Write) -> Result<()> {
        let req: Envelope = windows::read_json(reader)?;
        ensure!(
            req.version == VERSION && req.device == self.config.device && guid(&req.request_id),
            "wrong protocol or device"
        );
        let reply = self
            .handle(req.method, &req.request_id)
            .unwrap_or_else(|e| Reply::Rejected {
                reason: e.to_string(),
            });
        serde_json::to_writer(
            writer,
            &Response {
                version: VERSION,
                device: req.device,
                request_id: req.request_id,
                reply,
            },
        )?;
        Ok(())
    }

    fn handle(&self, method: Method, nonce: &str) -> Result<Reply> {
        Ok(match method {
            Method::Observe { request } => Reply::Observation {
                report: Box::new(self.observe(request.as_ref(), nonce)?),
            },
            Method::Authorize {
                job_id,
                record,
                gate,
            } => {
                self.authorize(Grant {
                    job_id,
                    record: *record,
                    gate,
                })?;
                Reply::Authorized
            }
            Method::Release { job_id, plan_id } => {
                self.release(&job_id, &plan_id)?;
                Reply::Released
            }
            Method::Submit { request } => {
                let (receipt, new) = self.enqueue(&request)?;
                if new {
                    windows::start_task(r"\PatchKeep-Action")?;
                }
                Reply::Accepted { receipt }
            }
        })
    }
}
fn lookup(db: &Connection, req: &Request) -> Result<Option<Receipt>> {
    let row: Option<(String, String)> = db
        .query_row(
            "SELECT digest,state FROM actions WHERE id=?",
            [&req.action_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((hash, state)) = row else {
        return Ok(None);
    };
    ensure!(hash == digest(req)?, "conflicting action contents");
    Ok(Some(match state.as_str() {
        "queued" | "running" | "restarting" => Receipt::Running,
        "succeeded" => Receipt::Succeeded,
        "failed" => Receipt::Failed,
        "unknown" => Receipt::Unknown,
        _ => bail!("invalid action state"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        runner: LocalRunner,
        req: Request,
        grant: Grant,
    }
    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let cfg = RunnerConfig {
            schema_version: 1,
            device: id(),
            smbios_uuid: id(),
            computer_name: "LAB-PC".into(),
            enable_changes: true,
            inventory_drivers: false,
            game_clients: vec![],
            wua_source: Some(id()),
            winget_module_version: None,
            applications: vec![],
            installers: vec![],
        };
        let runner = LocalRunner {
            dir: dir.path().into(),
            config: cfg.clone(),
        };
        runner.init().unwrap();
        let target = Target::Wua {
            update_id: id(),
            revision: 1,
            source: cfg.wua_source.clone().unwrap(),
            bundles: vec![],
        };
        let mut p =
            crate::Policy::parse(include_str!("../../../policies/single-device.toml")).unwrap();
        p.maintenance_window.start_at = Some("2020-01-01T00:00:00Z".into());
        p.maintenance_window.end_at = Some("2099-01-01T00:00:00Z".into());
        p.windows_update.enabled = true;
        let (window_start, window_end) = p.window().unwrap();
        let plan = Plan {
            id: id(),
            device: cfg.device,
            targets: vec![target.clone()],
            window_start,
            window_end,
            max_reboots: p.execution.max_reboots_per_job,
            policy: Some(p),
            scan_evidence: None,
            previous_job: None,
        };
        let req = Request {
            protocol_version: 1,
            device: plan.device.clone(),
            job_id: id(),
            plan_id: plan.id.clone(),
            plan_digest: digest(&plan).unwrap(),
            action_id: id(),
            boot: 123,
            valid_from: now().unwrap() - 5,
            valid_until: now().unwrap() + 120,
            operation: Operation::Install { target },
        };
        let grant = Grant {
            job_id: req.job_id.clone(),
            record: PlanRecord {
                digest: req.plan_digest.clone(),
                plan,
                approved_by: Some("test-reviewer".into()),
            },
            gate: Attestation {
                boot: 123,
                actor: "test-operator".into(),
                observed_at: req.valid_from,
                valid_until: req.valid_until,
                maintenance_mode: false,
            },
        };
        Fixture {
            _dir: dir,
            runner,
            req,
            grant,
        }
    }

    #[test]
    fn manual_inventory_accepts_only_unique_machine_keys() {
        let mut cfg = fixture().runner.config;
        cfg.game_clients = vec!["Game Client".into()];
        cfg.validate().unwrap();
        for key in ["game client", "..", "x\\y", " bad", ""] {
            cfg.game_clients.push(key.into());
            assert!(cfg.validate().is_err());
            cfg.game_clients.pop();
        }
    }

    #[test]
    fn installer_must_match_local_definition_at_authorization_and_enqueue() {
        let mut f = fixture();
        let defs = crate::Policy::parse(&crate::installer::tests::reviewed())
            .unwrap()
            .installers;
        let target = Target::Installer {
            definition: Box::new(defs[0].clone()),
        };
        let record = &mut f.grant.record;
        record.plan.policy.as_mut().unwrap().installers = defs.clone();
        record.plan.targets = vec![target.clone()];
        record.digest = digest(&record.plan).unwrap();
        f.req.plan_digest = record.digest.clone();
        f.req.operation = Operation::Install { target };
        assert!(
            f.runner
                .authorize(serde_json::from_value(json!(f.grant)).unwrap())
                .is_err()
        );
        f.runner.config.installers = defs.clone();
        f.runner.config.validate().unwrap();
        f.runner.authorize(f.grant).unwrap();
        f.runner.config.installers[0].version = "2.1.0".to_owned();
        assert!(f.runner.enqueue(&f.req).is_err());
        f.runner.config.installers = defs;
        assert_eq!(f.runner.enqueue(&f.req).unwrap(), (Receipt::Running, true));
        assert_eq!(f.runner.enqueue(&f.req).unwrap(), (Receipt::Running, false));
    }

    #[test]
    fn windows_journal_refuses_unapproved_disabled_expired_or_changed_requests() {
        let mut f = fixture();
        assert!(f.runner.enqueue(&f.req).is_err());
        f.runner.config.enable_changes = false;
        assert!(
            f.runner
                .authorize(serde_json::from_value(json!(f.grant)).unwrap())
                .is_err()
        );
        f.runner.config.enable_changes = true;
        f.runner.authorize(f.grant).unwrap();
        let mut bad = f.req.clone();
        bad.boot += 1;
        assert!(f.runner.enqueue(&bad).is_err());
        let mut bad = f.req.clone();
        bad.valid_until = now().unwrap();
        assert!(f.runner.enqueue(&bad).is_err());
        let mut bad = f.req.clone();
        bad.plan_digest = id();
        assert!(f.runner.enqueue(&bad).is_err());
        let mut bad = f.req.clone();
        bad.protocol_version = 2;
        assert!(f.runner.enqueue(&bad).is_err());
        assert_eq!(f.runner.enqueue(&f.req).unwrap(), (Receipt::Running, true));
    }
    #[test]
    fn windows_journal_reopens_deduplicates_and_keeps_uncertain_claim() {
        let f = fixture();
        f.runner.authorize(f.grant).unwrap();
        assert_eq!(f.runner.enqueue(&f.req).unwrap(), (Receipt::Running, true));
        let runner = LocalRunner {
            dir: f.runner.dir.clone(),
            config: f.runner.config.clone(),
        };
        assert_eq!(runner.enqueue(&f.req).unwrap(), (Receipt::Running, false));
        let mut different = f.req.clone();
        different.valid_until -= 1;
        assert!(runner.enqueue(&different).is_err());
        different.action_id = id();
        assert!(runner.enqueue(&different).is_err());
        runner
            .db()
            .unwrap()
            .execute("UPDATE actions SET state='unknown'", [])
            .unwrap();
        assert_eq!(runner.enqueue(&f.req).unwrap(), (Receipt::Unknown, false));
        assert!(runner.release(&f.req.job_id, &f.req.plan_id).is_err());
        runner.action_worker().unwrap(); // No queued action; provider must not launch.
        assert_eq!(runner.enqueue(&f.req).unwrap(), (Receipt::Unknown, false));
    }
    #[test]
    fn missing_grant_does_not_allow_release_of_an_unresolved_action() {
        let f = fixture();
        f.runner.authorize(f.grant).unwrap();
        f.runner.enqueue(&f.req).unwrap();
        f.runner
            .db()
            .unwrap()
            .execute("DELETE FROM grant_record", [])
            .unwrap();
        assert!(f.runner.release(&f.req.job_id, &f.req.plan_id).is_err());
        let closed: i64 = f
            .runner
            .db()
            .unwrap()
            .query_one("SELECT count(*) FROM closed_jobs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(closed, 0);
    }

    #[test]
    fn released_grant_cannot_be_replayed_or_steal_another_job() {
        let f = fixture();
        let saved = json!(f.grant);
        f.runner.authorize(f.grant).unwrap();
        let mut next: Grant = serde_json::from_value(saved.clone()).unwrap();
        next.job_id = id();
        assert!(f.runner.authorize(next).is_err());
        assert!(f.runner.release(&id(), &f.req.plan_id).is_err());
        f.runner.release(&f.req.job_id, &f.req.plan_id).unwrap();
        assert!(f.runner.release(&f.req.job_id, &id()).is_err());
        f.runner.release(&f.req.job_id, &f.req.plan_id).unwrap();
        assert!(
            f.runner
                .authorize(serde_json::from_value(saved).unwrap())
                .is_err()
        );
        assert!(f.runner.enqueue(&f.req).is_err());
    }
    #[test]
    fn exchange_rejects_unbound_device_and_unsupported_protocol_before_any_probe() {
        let f = fixture();
        for (version, device) in [(2, f.req.device.clone()), (1, id())] {
            let wire = json!({"version":version,"request_id":id(),"device":device,"method":{"method":"observe","request":null}});
            assert!(
                f.runner
                    .exchange(wire.to_string().as_bytes(), Vec::new())
                    .is_err()
            );
        }
        let count: i64 = f
            .runner
            .db()
            .unwrap()
            .query_one("SELECT COUNT(*) FROM probes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }
    // Exercise the same manager and target SQLite journals with a controlled OS observation.
    // This adapter never starts a task or calls a Windows provider.
    struct SimulatedHost {
        runner: LocalRunner,
        snapshot: std::rc::Rc<std::cell::RefCell<Snapshot>>,
    }
    impl Transport for SimulatedHost {
        fn observe(&self, req: Option<&Request>) -> Result<Option<RunnerReport>> {
            let db = self.runner.db()?;
            let receipt = req.map(|r| lookup(&db, r)).transpose()?.flatten();
            Ok(Some(RunnerReport {
                snapshot: self.snapshot.borrow().clone(),
                receipt,
            }))
        }
        fn submit(&self, req: &Request) -> Result<Receipt> {
            self.runner.enqueue(req)?;
            bail!("simulated loss of acceptance response")
        }
        fn authorize(&self, job: &Job, record: PlanRecord, gate: &Attestation) -> Result<()> {
            self.runner.authorize(Grant {
                job_id: job.id.clone(),
                record,
                gate: gate.clone(),
            })
        }
        fn release(&self, job: &Job) -> Result<Option<()>> {
            self.runner.release(&job.id, &job.plan_id)?;
            Ok(Some(()))
        }
    }

    #[test]
    fn manager_and_windows_journal_recover_and_detect_rollback_after_restoration() {
        for scenario in [
            "persisted",
            "rolled_back",
            "new_candidate",
            "missing_source",
        ] {
            let f = fixture();
            let manager_dir = f._dir.path().join("manager");
            let device = crate::Engine::init(&manager_dir).unwrap();
            let mut engine = crate::Engine::open(&manager_dir).unwrap();
            let mut cfg = f.runner.config.clone();
            cfg.device = device.clone();
            let db = f.runner.db().unwrap();
            db.execute("UPDATE identity SET device=?", [&device])
                .unwrap();
            let target = f.grant.record.plan.targets[0].clone();
            let inventory = WindowsInventory {
                computer_name: cfg.computer_name.clone(),
                smbios_uuid: cfg.smbios_uuid.clone(),
                os: "Windows 11 test fixture".into(),
                edition: "test".into(),
                display_version: "test".into(),
                build: 26100,
                ubr: 100,
                architecture: "AMD64".into(),
                free_bytes: 1 << 36,
                candidates: vec![target.clone()],
                evidence: json!({"wua_source":cfg.wua_source}),
            };
            let snapshot = std::rc::Rc::new(std::cell::RefCell::new(Snapshot {
                device,
                boot: 1,
                installed: Some(vec![]),
                interactive_users: Some(false),
                healthy: Some(true),
                pending_reboot: Some(false),
                windows: Some(inventory),
            }));
            let transport = || {
                Box::new(SimulatedHost {
                    runner: LocalRunner {
                        dir: f.runner.dir.clone(),
                        config: cfg.clone(),
                    },
                    snapshot: snapshot.clone(),
                })
            };
            engine.use_test_transport(transport());
            let plan = engine
                .plan_from_policy(f.grant.record.plan.policy.unwrap())
                .unwrap();
            engine
                .approve(&plan.plan.id, &plan.digest, "reviewer")
                .unwrap();
            let job = engine.run(&plan.plan.id).unwrap().id;
            engine
                .confirm(
                    &job,
                    Gate::MaintenanceReady,
                    1,
                    "operator",
                    "administrator mode",
                )
                .unwrap();
            if scenario == "new_candidate" {
                snapshot
                    .borrow_mut()
                    .windows
                    .as_mut()
                    .unwrap()
                    .candidates
                    .push(Target::Wua {
                        update_id: id(),
                        revision: 2,
                        source: cfg.wua_source.clone().unwrap(),
                        bundles: vec![],
                    });
                assert_eq!(engine.step(&job).unwrap().state, State::AwaitingReplan);
                assert_eq!(
                    db.query_one("SELECT count(*) FROM actions", [], |r| r.get::<_, i64>(0))
                        .unwrap(),
                    0
                );
                continue;
            }
            let req = engine.step(&job).unwrap().intent.unwrap();
            drop(engine);
            let mut engine = crate::Engine::open(&manager_dir).unwrap();
            engine.use_test_transport(transport());
            assert_eq!(
                engine.step(&job).unwrap().intent.unwrap().action_id,
                req.action_id
            );
            assert_eq!(
                db.execute(
                    "UPDATE actions SET state='succeeded', result=? WHERE id=?",
                    params![r#"{"reboot_required":false}"#, req.action_id]
                )
                .unwrap(),
                1
            );
            snapshot.borrow_mut().installed = Some(vec![target]);
            snapshot
                .borrow_mut()
                .windows
                .as_mut()
                .unwrap()
                .candidates
                .clear();
            assert_eq!(engine.step(&job).unwrap().state, State::Reconciling);
            assert_eq!(
                engine.step(&job).unwrap().state,
                State::AwaitingProtectionRestore
            );
            engine
                .confirm(&job, Gate::CommitAndRestore, 1, "operator", "saving")
                .unwrap();
            snapshot.borrow_mut().boot = 2;
            if scenario == "rolled_back" {
                snapshot.borrow_mut().windows.as_mut().unwrap().ubr -= 1;
            }
            if scenario == "missing_source" {
                snapshot.borrow_mut().windows.as_mut().unwrap().evidence = json!({});
            }
            engine
                .confirm(
                    &job,
                    Gate::ProtectionRestored,
                    2,
                    "operator",
                    "restoration verified",
                )
                .unwrap();
            let result = engine.step(&job).unwrap();
            assert_eq!(
                result.state,
                if scenario == "persisted" {
                    State::Completed
                } else {
                    State::NeedsAttention
                }
            );
            let events = engine.logs(&job).unwrap();
            assert_eq!(
                events.last().unwrap()["detail"]["evidence"]["result"],
                match scenario {
                    "persisted" => "pass",
                    "rolled_back" => "fail",
                    _ => "inconclusive",
                }
            );
            assert_eq!(
                db.query_one("SELECT count(*) FROM actions", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                1
            );
        }
    }

    #[test]
    fn reboot_must_have_provider_evidence_for_this_job_and_boot() {
        let f = fixture();
        f.runner.authorize(f.grant).unwrap();
        let mut reboot = f.req.clone();
        reboot.action_id = id();
        reboot.operation = Operation::Reboot;
        assert!(f.runner.enqueue(&reboot).is_err());
        f.runner.enqueue(&f.req).unwrap();
        let db = f.runner.db().unwrap();
        db.execute("UPDATE actions SET state='succeeded', result='{}'", [])
            .unwrap();
        assert!(f.runner.enqueue(&reboot).is_err());
        db.execute(
            "UPDATE actions SET result=?",
            [r#"{"reboot_required":true}"#],
        )
        .unwrap();
        assert_eq!(f.runner.enqueue(&reboot).unwrap(), (Receipt::Running, true));
    }
}
