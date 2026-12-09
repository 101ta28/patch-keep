use crate::{domain::*, mock::MockTarget, store};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::Path,
};

const RECONNECT_SECONDS: i64 = 1800;
const ATTESTATION_SECONDS: i64 = 1800;

/// One short management command at a time, including the gap between intent commit and send.
pub struct Engine {
    manager: Connection,
    target: MockTarget,
    _lock: File,
}

impl Engine {
    pub fn init(dir: &Path) -> Result<String> {
        fs::create_dir(dir).context("init requires a new lab directory with an existing parent")?;
        let lock = File::create_new(dir.join("manager.lock"))?;
        lock.lock()?;
        File::create_new(dir.join("daemon.lock"))?;
        let device = id();
        MockTarget::at(dir).init(device.clone())?;
        store::init(&dir.join("manager.sqlite3"), &device)?;
        Ok(device)
    }

    pub fn open(dir: &Path) -> Result<Self> {
        let lock = File::options()
            .read(true)
            .write(true)
            .open(dir.join("manager.lock"))
            .context("open the directory created by init")?;
        lock.lock()?;
        Ok(Self {
            manager: store::connection(&dir.join("manager.sqlite3"), false)?,
            target: MockTarget::at(dir),
            _lock: lock,
        })
    }

    pub fn inventory(&self) -> Result<Snapshot> {
        let obs = self
            .target
            .observe(None)?
            .context("mock connection offline")?
            .snapshot;
        let device: String =
            self.manager
                .query_one("SELECT device FROM registration", [], |r| r.get(0))?;
        ensure!(obs.device == device, "registered device mismatch");
        Ok(obs)
    }

    pub fn scan(&self) -> Result<crate::Scan> {
        crate::provider::scan(self.inventory()?)
    }

    pub fn create_plan(&self, window_minutes: u32) -> Result<PlanRecord> {
        ensure!(
            (1..=1440).contains(&window_minutes),
            "choose a mock window of 1..1440 minutes"
        );
        let obs = self.inventory()?;
        let start = now()?;
        let plan = Plan {
            id: id(),
            device: obs.device.clone(),
            targets: crate::provider::catalog(),
            max_reboots: 1,
            window_start: start,
            window_end: start + i64::from(window_minutes) * 60,
        };
        let hash = digest(&plan)?;
        let tx = self.manager.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO plans(id,body,digest) VALUES(?,?,?)",
            params![plan.id, serde_json::to_string(&plan)?, hash],
        )?;
        store::event(
            &tx,
            &plan.id,
            None,
            "planned",
            json!({"inventory":obs,"digest":hash}),
        )?;
        tx.commit()?;
        Ok(PlanRecord {
            plan,
            digest: hash,
            approved_by: None,
        })
    }

    pub fn plan(&self, id: &str) -> Result<PlanRecord> {
        store::plan(&self.manager, id)
    }

    pub fn approve(&self, id: &str, hash: &str, actor: &str) -> Result<()> {
        check_actor(actor)?;
        let tx = self.manager.unchecked_transaction()?;
        let record = store::plan(&tx, id)?;
        ensure!(
            record.digest == hash && now()? < record.plan.window_end,
            "digest mismatch or plan expired"
        );
        ensure!(record.approved_by.is_none(), "plan already approved");
        tx.execute(
            "UPDATE plans SET approved_by=?,approved_digest=? WHERE id=?",
            params![actor, hash, id],
        )?;
        store::event(
            &tx,
            id,
            None,
            "approved",
            json!({"actor":actor,"digest":hash}),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn run(&self, plan_id: &str) -> Result<Job> {
        let tx = self.manager.unchecked_transaction()?;
        let record = store::plan(&tx, plan_id)?;
        ensure!(
            record.approved_by.is_some() && now()? < record.plan.window_end,
            "plan needs a current approval"
        );
        let job = Job {
            id: id(),
            device: record.plan.device,
            plan_id: plan_id.to_owned(),
            state: State::AwaitingMaintenance,
            maintenance: None,
            protection: None,
            intent: None,
            reconciled: vec![],
            verified_boot: None,
            reboots: 0,
            paused: false,
            offline_since: None,
            reboot_deadline: None,
        };
        tx.execute(
            "INSERT INTO jobs VALUES(?,?,?,1,?)",
            params![job.id, job.device, plan_id, serde_json::to_string(&job)?],
        )
        .context("cannot reserve device: check the existing job and plan")?;
        store::event(
            &tx,
            plan_id,
            Some(&job.id),
            "reserved",
            json!({"device":job.device,"state":job.state}),
        )?;
        tx.commit()?;
        Ok(job)
    }

    pub fn job(&self, id: &str) -> Result<Job> {
        store::job(&self.manager, id)
    }

    pub fn active_jobs(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .manager
            .prepare("SELECT id FROM jobs WHERE active=1 ORDER BY rowid")?;
        Ok(stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn logs(&self, id: &str) -> Result<Vec<Value>> {
        store::logs(&self.manager, &self.job(id)?)
    }

    fn save(&self, job: &Job, kind: &str, evidence: Value) -> Result<()> {
        let tx = self.manager.unchecked_transaction()?;
        store::save(&tx, job, kind, evidence)?;
        tx.commit()?;
        Ok(())
    }

    fn attention(&self, job: &mut Job, reason: &str, detail: Value) -> Result<()> {
        job.state = State::NeedsAttention;
        self.save(
            job,
            "needs_attention",
            json!({"reason":reason,"detail":detail}),
        )
    }

    pub fn confirm(
        &self,
        id: &str,
        gate: Gate,
        expected_boot: u64,
        actor: &str,
        note: &str,
    ) -> Result<Job> {
        check_actor(actor)?;
        ensure!(
            !note.trim().is_empty() && note.len() <= 512 && !note.chars().any(char::is_control),
            "supply a short observation"
        );
        let mut job = self.job(id)?;
        let obs = self.inventory()?;
        ensure!(
            obs.boot == expected_boot,
            "boot changed since operator observation"
        );
        ensure!(
            obs.device == job.device && !job.paused,
            "device mismatch or job paused"
        );
        let t = now()?;
        let attestation = Attestation {
            boot: obs.boot,
            actor: actor.to_owned(),
            observed_at: t,
            valid_until: t + ATTESTATION_SECONDS,
        };
        let (kind, mode) = match (gate, job.state) {
            (Gate::MaintenanceReady, State::AwaitingMaintenance) => {
                self.target
                    .authorize(&job, self.plan(&job.plan_id)?, &attestation)?;
                job.maintenance = Some(attestation);
                job.state = State::Reconciling;
                ("maintenance_ready", "administrator")
            }
            (Gate::CommitAndRestore, State::AwaitingProtectionRestore) => {
                let plan = self.plan(&job.plan_id)?;
                ensure!(
                    job.maintenance
                        .as_ref()
                        .is_some_and(|g| g.current(obs.boot, t))
                        && (plan.plan.window_start..plan.plan.window_end).contains(&t)
                        && obs.interactive_users == Some(false),
                    "confirm mode, users and window before restoration"
                );
                ensure!(
                    job.verified_boot == Some(obs.boot)
                        && obs.installed.as_ref().is_some_and(|s| plan
                            .plan
                            .targets
                            .iter()
                            .all(|t| s.contains(t)))
                        && obs.pending_reboot == Some(false)
                        && obs.healthy == Some(true),
                    "post-update evidence changed; inspect before starting protection restore"
                );
                job.maintenance = None;
                job.state = State::AwaitingRestoredBoot;
                ("commit_and_restore", "procedure_attested")
            }
            (Gate::ProtectionRestored, State::AwaitingRestoredBoot) => {
                ensure!(
                    job.verified_boot.is_some_and(|b| b < obs.boot),
                    "a new mock boot after verification is required"
                );
                job.protection = Some(attestation);
                job.state = State::PersistenceCheck;
                ("protection_restored", "restore")
            }
            _ => bail!("gate is unavailable in {:?}", job.state),
        };
        self.save(
            &job,
            kind,
            json!({"device":obs.device,"boot":obs.boot,"actor":actor,"note":note,
            "mode":mode,"evidence_kind":"operator_attested"}),
        )?;
        Ok(job)
    }

    pub fn pause(&self, id: &str, paused: bool) -> Result<Job> {
        let mut job = self.job(id)?;
        ensure!(
            !job.finished() && job.state != State::NeedsAttention,
            "job is closed or needs investigation"
        );
        job.paused = paused;
        self.save(
            &job,
            if paused {
                "pause_requested"
            } else {
                "resume_requested"
            },
            json!({}),
        )?;
        Ok(job)
    }

    pub fn cancel(&self, id: &str, actor: &str) -> Result<Job> {
        check_actor(actor)?;
        let mut job = self.job(id)?;
        let started: bool = self.manager.query_one(
            "SELECT EXISTS(SELECT 1 FROM events WHERE job_id=? AND kind='maintenance_ready')",
            [id],
            |r| r.get(0),
        )?;
        ensure!(
            job.state == State::AwaitingMaintenance && !started,
            "cancel is available before maintenance starts; pause and inspect active work"
        );
        job.state = State::Cancelled;
        self.save(
            &job,
            "cancelled_before_maintenance",
            json!({"actor":actor,"protection":"unconfirmed"}),
        )?;
        Ok(job)
    }

    /// Advance one durable checkpoint. Reopening the manager never resends a saved intent.
    pub fn step(&self, id: &str) -> Result<Job> {
        let mut job = self.job(id)?;
        if job.finished() || job.state == State::NeedsAttention {
            return Ok(job);
        }
        let record = self.plan(&job.plan_id)?;
        ensure!(
            record.approved_by.is_some() && record.plan.device == job.device,
            "invalid plan binding"
        );
        let time = now()?;
        let report = match self.target.observe(job.intent.as_ref()) {
            Ok(Some(report)) if report.snapshot.device == job.device => report,
            Ok(Some(report)) => {
                self.attention(
                    &mut job,
                    "device identity mismatch",
                    json!(report.snapshot.device),
                )?;
                return Ok(job);
            }
            Err(e) => {
                self.attention(
                    &mut job,
                    "runner observation unavailable",
                    json!(e.to_string()),
                )?;
                return Ok(job);
            }
            Ok(None) => {
                if let Some(start) = job.offline_since {
                    if time >= job.reboot_deadline.unwrap_or(start + RECONNECT_SECONDS) {
                        self.attention(
                            &mut job,
                            "reconnect deadline exceeded",
                            json!({"since":start}),
                        )?;
                    }
                } else {
                    job.offline_since = Some(time);
                    self.save(&job, "offline", json!({"deadline":time+RECONNECT_SECONDS}))?;
                }
                return Ok(job);
            }
        };
        let obs = report.snapshot;
        if job.offline_since.take().is_some() {
            self.save(&job, "reconnected", json!({"boot":obs.boot}))?;
        }
        if let Some(request) = job.intent.clone() {
            self.recover(&mut job, &request, report.receipt, &obs, time)?;
        } else if !job.paused {
            match job.state {
                State::Reconciling => self.reconcile(&mut job, &record, &obs, time)?,
                State::AwaitingProtectionRestore if job.verified_boot != Some(obs.boot) => self
                    .attention(
                        &mut job,
                        "boot changed before the commit and restore gate",
                        json!(obs),
                    )?,
                State::AwaitingProtectionRestore
                    if job
                        .maintenance
                        .as_ref()
                        .is_none_or(|g| !g.current(obs.boot, time)) =>
                {
                    job.verified_boot = None;
                    job.maintenance = None;
                    job.state = State::AwaitingMaintenance;
                    self.save(&job, "maintenance_confirmation_required", json!(obs))?;
                }
                State::PersistenceCheck => self.verify_restored(&mut job, &record, &obs, time)?,
                _ => {}
            }
        }
        Ok(job)
    }

    fn reconcile(
        &self,
        job: &mut Job,
        record: &PlanRecord,
        obs: &Snapshot,
        time: i64,
    ) -> Result<()> {
        let Some(gate) = job
            .maintenance
            .as_ref()
            .filter(|g| g.current(obs.boot, time))
        else {
            job.maintenance = None;
            job.state = State::AwaitingMaintenance;
            return self.save(job, "maintenance_confirmation_required", json!(obs));
        };
        let Some(installed) = &obs.installed else {
            return self.attention(job, "inventory unavailable", json!(obs));
        };
        if obs.healthy != Some(true)
            || obs.pending_reboot.is_none()
            || !job.reconciled.iter().all(|t| installed.contains(t))
        {
            return self.attention(
                job,
                "health, reboot status or previous target unresolved",
                json!(obs),
            );
        }
        let operation = if obs.pending_reboot == Some(true) {
            if job.reboots >= record.plan.max_reboots
                || !job
                    .reconciled
                    .iter()
                    .any(|t| matches!(t, Target::MockWua { .. }))
            {
                return self.attention(
                    job,
                    "reboot budget exhausted or requirement unrelated to this job",
                    json!(obs),
                );
            }
            Operation::Reboot
        } else if let Some(target) = record.plan.targets.iter().find(|t| !installed.contains(t)) {
            Operation::Install {
                target: target.clone(),
            }
        } else {
            job.verified_boot = Some(obs.boot);
            job.state = State::AwaitingProtectionRestore;
            return self.save(
                job,
                "verified",
                json!({"result":"pass","expected":record.plan.targets,"observed":obs}),
            );
        };
        let request = Request {
            protocol_version: 1,
            device: job.device.clone(),
            job_id: job.id.clone(),
            plan_id: job.plan_id.clone(),
            plan_digest: record.digest.clone(),
            action_id: id(),
            boot: obs.boot,
            valid_from: gate.observed_at.max(record.plan.window_start),
            valid_until: gate.valid_until.min(record.plan.window_end),
            operation,
        };
        if let Err(e) = request.validate_start(obs, time) {
            job.paused = true;
            return self.save(
                job,
                "start_blocked",
                json!({"reason":e.to_string(),"observed":obs}),
            );
        }
        job.state = match request.operation {
            Operation::Install { .. } => State::Installing,
            Operation::Reboot => {
                job.reboots += 1;
                job.reboot_deadline = Some(time + RECONNECT_SECONDS);
                State::Rebooting
            }
        };
        job.intent = Some(request.clone());
        self.save(job,"send_intent",json!({"request":request,"observed":obs,"time":time,"reconnect_deadline":job.reboot_deadline}))?;
        match self.target.submit(&request) {
            Ok(receipt) => self.save(
                job,
                "runner_accepted",
                json!({"action":request.action_id,"receipt":receipt}),
            ),
            Err(e) => self.save(
                job,
                "submit_unconfirmed",
                json!({"action":request.action_id,"reason":e.to_string()}),
            ),
        }
    }

    fn recover(
        &self,
        job: &mut Job,
        request: &Request,
        receipt: Option<Receipt>,
        obs: &Snapshot,
        time: i64,
    ) -> Result<()> {
        match receipt {
            Some(Receipt::Running) => {
                if matches!(request.operation, Operation::Reboot)
                    && job.reboot_deadline.is_none_or(|d| time >= d)
                {
                    self.attention(
                        job,
                        "new boot not confirmed before deadline",
                        json!(request),
                    )?;
                }
                return Ok(());
            }
            Some(Receipt::Succeeded) => {}
            _ => {
                return self.attention(
                    job,
                    "missing or unsuccessful runner receipt",
                    json!({"action":request.action_id,"receipt":receipt,"observed":obs}),
                );
            }
        }
        match &request.operation {
            Operation::Install { target } => {
                if !obs
                    .installed
                    .as_ref()
                    .is_some_and(|items| items.contains(target))
                {
                    return self.attention(
                        job,
                        "receipt succeeded but target unverified",
                        json!(obs),
                    );
                }
                job.reconciled.push(target.clone());
            }
            Operation::Reboot if obs.boot <= request.boot || obs.pending_reboot != Some(false) => {
                return self.attention(
                    job,
                    "new boot or cleared reboot requirement unverified",
                    json!(obs),
                );
            }
            Operation::Reboot => {}
        }
        job.intent = None;
        job.reboot_deadline = None;
        job.state = State::Reconciling;
        if job
            .maintenance
            .as_ref()
            .is_none_or(|g| !g.current(obs.boot, time))
        {
            job.maintenance = None;
            job.state = State::AwaitingMaintenance;
        }
        self.save(
            job,
            "action_reconciled",
            json!({"request":request,"receipt":receipt,"observed":obs}),
        )
    }

    fn verify_restored(
        &self,
        job: &mut Job,
        record: &PlanRecord,
        obs: &Snapshot,
        time: i64,
    ) -> Result<()> {
        if !job
            .protection
            .as_ref()
            .is_some_and(|g| g.current(obs.boot, time))
        {
            job.protection = None;
            job.state = State::AwaitingRestoredBoot;
            return self.save(job, "protection_confirmation_required", json!(obs));
        }
        let result = match (&obs.installed, obs.healthy, obs.pending_reboot) {
            (Some(items), Some(true), Some(false))
                if record.plan.targets.iter().all(|t| items.contains(t)) =>
            {
                "pass"
            }
            (None, _, _) | (_, None, _) | (_, _, None) => "inconclusive",
            _ => "fail",
        };
        job.state = if result == "pass" {
            State::Completed
        } else {
            State::NeedsAttention
        };
        self.save(
            job,
            "persistence_verification",
            json!({"result":result,"expected":record.plan.targets,"observed":obs,
            "mode_evidence":"operator_attested","target_evidence":"mock_inventory"}),
        )
    }
}
