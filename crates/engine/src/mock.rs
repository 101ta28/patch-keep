//! A local simulated target with its own database and transaction boundary.
use crate::{domain::*, store::connection};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const SCHEMA: &str = "
CREATE TABLE host(singleton INTEGER PRIMARY KEY CHECK(singleton=1), body TEXT NOT NULL);
CREATE TABLE receipts(action_id TEXT PRIMARY KEY, digest TEXT NOT NULL, request TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('running','succeeded','failed','unknown')));
CREATE UNIQUE INDEX single_runner ON receipts(state) WHERE state='running';
PRAGMA user_version=1;";

#[derive(Serialize, Deserialize)]
struct Host {
    snapshot: Snapshot,
    online: bool,
    lose_reply: bool,
    authorization: Option<Authorization>,
}

#[derive(Serialize, Deserialize)]
struct Authorization {
    job_id: String,
    plan: Plan,
    digest: String,
    gate: Attestation,
}

impl Authorization {
    fn check(&self, req: &Request) -> Result<()> {
        ensure!(
            req.job_id == self.job_id
                && req.plan_id == self.plan.id
                && req.plan_digest == self.digest
                && req.device == self.plan.device,
            "request outside approved job"
        );
        ensure!(
            req.boot == self.gate.boot
                && req.valid_from >= self.gate.observed_at.max(self.plan.window_start)
                && req.valid_until <= self.gate.valid_until.min(self.plan.window_end),
            "request outside attestation"
        );
        if let Operation::Install { target } = &req.operation {
            ensure!(
                crate::provider::catalog().contains(target),
                "unsupported mock target"
            );
            ensure!(
                self.plan.targets.contains(target),
                "target outside approved plan"
            );
        }
        Ok(())
    }
}

fn host(conn: &Connection) -> Result<Host> {
    let body: String =
        conn.query_one("SELECT body FROM host WHERE singleton=1", [], |r| r.get(0))?;
    Ok(serde_json::from_str(&body)?)
}

fn save_host(conn: &Connection, h: &Host) -> Result<()> {
    conn.execute(
        "UPDATE host SET body=? WHERE singleton=1",
        [serde_json::to_string(h)?],
    )?;
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub enum MockChange {
    Disconnect,
    Reconnect,
    LoseNextReply,
    Finish,
    Fail,
    Boot,
    RestoreWithLoss,
    ForgetReceipts,
    UserPresent,
    UserAbsent,
    InventoryUnavailable,
}

pub struct MockTarget {
    path: PathBuf,
}

impl MockTarget {
    pub(crate) fn named(lab: &Path, device: &str) -> Self {
        Self {
            path: lab.join(format!("mock-{device}.sqlite3")),
        }
    }
    pub fn at(lab: &Path) -> Self {
        Self {
            path: lab.join("mock-runner.sqlite3"),
        }
    }
    pub(crate) fn init(&self, device: String) -> Result<()> {
        let mut conn = connection(&self.path, true)?;
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA)?;
        let initial = Host {
            snapshot: Snapshot {
                device,
                boot: 1,
                installed: Some(vec![]),
                interactive_users: Some(false),
                pending_reboot: Some(false),
                healthy: Some(true),
                windows: None,
            },
            online: true,
            lose_reply: false,
            authorization: None,
        };
        tx.execute(
            "INSERT INTO host VALUES(1,?)",
            [serde_json::to_string(&initial)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Represents work or a fault on the target. Works while the management link is down.
    pub fn change(&self, change: MockChange) -> Result<()> {
        let mut conn = connection(&self.path, false)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut h = host(&tx)?;
        match change {
            MockChange::Disconnect => h.online = false,
            MockChange::Reconnect => h.online = true,
            MockChange::LoseNextReply => h.lose_reply = true,
            MockChange::UserPresent => h.snapshot.interactive_users = Some(true),
            MockChange::UserAbsent => h.snapshot.interactive_users = Some(false),
            MockChange::InventoryUnavailable => h.snapshot.installed = None,
            MockChange::ForgetReceipts => {
                tx.execute("DELETE FROM receipts", [])?;
            }
            MockChange::Finish | MockChange::Fail => {
                let body: String = tx
                    .query_one(
                        "SELECT request FROM receipts WHERE state='running'",
                        [],
                        |row| row.get(0),
                    )
                    .context("no running mock action")?;
                let request: Request = serde_json::from_str(&body)?;
                let state = if matches!(change, MockChange::Fail) {
                    "failed"
                } else {
                    let Operation::Install { target } = request.operation else {
                        bail!("use mock boot for a reboot")
                    };
                    crate::provider::finish_install(&mut h.snapshot, target)?;
                    "succeeded"
                };
                tx.execute(
                    "UPDATE receipts SET state=? WHERE action_id=?",
                    params![state, request.action_id],
                )?;
            }
            MockChange::Boot | MockChange::RestoreWithLoss => {
                h.snapshot.boot += 1;
                h.snapshot.pending_reboot = Some(false);
                if matches!(change, MockChange::RestoreWithLoss) {
                    h.snapshot.installed = Some(vec![]);
                }
                let running: Option<String> = tx
                    .query_row(
                        "SELECT request FROM receipts WHERE state='running'",
                        [],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(body) = running {
                    let request: Request = serde_json::from_str(&body)?;
                    let state = match request.operation {
                        Operation::Reboot => "succeeded",
                        Operation::Install { .. } => "unknown",
                    };
                    tx.execute(
                        "UPDATE receipts SET state=? WHERE action_id=?",
                        params![state, request.action_id],
                    )?;
                }
            }
        }
        save_host(&tx, &h)?;
        tx.commit()?;
        Ok(())
    }
}

fn lookup(conn: &Connection, req: &Request) -> Result<Option<Receipt>> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT digest,state FROM receipts WHERE action_id=?",
            [&req.action_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((stored, state)) = row else {
        return Ok(None);
    };
    ensure!(
        stored == digest(req)?,
        "action ID reused with different request"
    );
    let receipt = match state.as_str() {
        "running" => Receipt::Running,
        "succeeded" => Receipt::Succeeded,
        "failed" => Receipt::Failed,
        "unknown" => Receipt::Unknown,
        _ => bail!("invalid receipt"),
    };
    Ok(Some(receipt))
}

impl Transport for MockTarget {
    fn release(&self, job: &Job) -> Result<Option<()>> {
        let mut db = connection(&self.path, false)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut h = host(&tx)?;
        if !h.online {
            return Ok(None);
        }
        ensure!(
            h.snapshot.device == job.device
                && h.authorization.as_ref().is_none_or(|a| a.job_id == job.id),
            "mock target reservation differs"
        );
        h.authorization = None;
        save_host(&tx, &h)?;
        tx.commit()?;
        Ok(Some(()))
    }

    fn authorize(&self, job: &Job, record: PlanRecord, gate: &Attestation) -> Result<()> {
        ensure!(
            record.approved_by.is_some()
                && record.plan.id == job.plan_id
                && record.plan.device == job.device,
            "missing approved mock plan"
        );
        let mut conn = connection(&self.path, false)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut h = host(&tx)?;
        ensure!(
            h.online && h.snapshot.device == job.device && h.snapshot.boot == gate.boot,
            "target changed"
        );
        h.authorization = Some(Authorization {
            job_id: job.id.clone(),
            plan: record.plan,
            digest: record.digest,
            gate: gate.clone(),
        });
        save_host(&tx, &h)?;
        tx.commit()?;
        Ok(())
    }

    fn observe(&self, request: Option<&Request>) -> Result<Option<RunnerReport>> {
        let mut conn = connection(&self.path, false)?;
        // Receipt and inventory must describe the same instant, even if mock finish races this read.
        let tx = conn.transaction()?;
        let h = host(&tx)?;
        if !h.online {
            return Ok(None);
        }
        let receipt = match request {
            Some(req) if req.device == h.snapshot.device => lookup(&tx, req)?,
            _ => None,
        };
        Ok(Some(RunnerReport {
            snapshot: h.snapshot,
            receipt,
        }))
    }

    fn submit(&self, req: &Request) -> Result<Receipt> {
        let mut conn = connection(&self.path, false)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut h = host(&tx)?;
        ensure!(
            h.online && h.snapshot.device == req.device && req.protocol_version == 1,
            "target unavailable or protocol/identity mismatch"
        );
        if let Some(receipt) = lookup(&tx, req)? {
            return Ok(receipt);
        }
        h.authorization
            .as_ref()
            .context("no approved mock job")?
            .check(req)?;
        req.validate_start(&h.snapshot, now()?)?;
        tx.execute(
            "INSERT INTO receipts VALUES(?,?,?,'running')",
            params![req.action_id, digest(req)?, serde_json::to_string(req)?],
        )?;
        let lost = h.lose_reply;
        if lost {
            h.lose_reply = false;
            h.online = false;
            save_host(&tx, &h)?;
        }
        tx.commit()?;
        ensure!(!lost, "mock connection lost after acceptance");
        Ok(Receipt::Running)
    }
}
