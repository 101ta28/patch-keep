use crate::Fleet;
use crate::windows::{self, Endpoint};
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
    pub(crate) device: String,
    pub(crate) manager: Connection,
    pub(crate) target: Box<dyn Transport>,
    pub(crate) _lock: File,
}

impl Engine {
    #[cfg(test)]
    pub(crate) fn use_test_transport(&mut self, target: Box<dyn Transport>) {
        self.target = target;
    }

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
        Fleet::open(dir, false)?.engine(None)
    }

    pub fn init_managed(dir: &Path) -> Result<String> {
        windows::init_manager(dir)
    }
    pub fn register(dir: &Path, endpoint: &Endpoint) -> Result<String> {
        Fleet::open(dir, true)?.register(&endpoint.name, Some(endpoint))
    }
    pub fn devices(dir: &Path) -> Result<Vec<Value>> {
        Fleet::open(dir, true)?.devices()
    }
    pub fn open_managed(dir: &Path) -> Result<Self> {
        Fleet::open(dir, true)?.engine(None)
    }
    pub fn validate_directory(dir: &Path) -> Result<()> {
        windows::validate_directory(dir, false)
    }
    pub fn operator_sid() -> Result<String> {
        windows::operator_sid()
    }
    pub fn inventory(&self) -> Result<Snapshot> {
        let obs = self
            .target
            .observe(None)?
            .context("registered device offline")?
            .snapshot;
        ensure!(obs.device == self.device, "registered device mismatch");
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
        ensure!(
            obs.windows.is_none(),
            "Windows plans require an explicit policy"
        );
        let start = now()?;
        let plan = Plan {
            id: id(),
            device: obs.device.clone(),
            targets: crate::provider::catalog(),
            max_reboots: 1,
            policy: None,
            scan_evidence: None,
            previous_job: None,
            window_start: start,
            window_end: start + i64::from(window_minutes) * 60,
        };
        self.persist_plan(plan, obs)
    }

    pub fn plan_from_policy(&self, policy: crate::Policy) -> Result<PlanRecord> {
        self.plan_after(policy, None)
    }

    pub fn plan_after(
        &self,
        policy: crate::Policy,
        previous_job: Option<String>,
    ) -> Result<PlanRecord> {
        let (plan, obs) = self.prepare_plan(policy, previous_job)?;
        self.persist_plan(plan, obs)
    }
    pub(crate) fn prepare_plan(
        &self,
        policy: crate::Policy,
        previous_job: Option<String>,
    ) -> Result<(Plan, Snapshot)> {
        policy.validate()?;
        let (window_start, window_end) = policy.window()?;
        ensure!(now()? < window_end, "maintenance window expired");
        let obs = self.inventory()?;
        if let Some(previous) = &previous_job {
            let prior = self.job(previous)?;
            ensure!(
                prior.device == obs.device && prior.finished(),
                "resolve the preceding job before replanning"
            );
        }
        if let Some(w) = &obs.windows {
            ensure!(
                !policy.windows_update.enabled || w.evidence["wua_source"].as_str().is_some(),
                "WUA source was not surveyed"
            );
            ensure!(
                policy.windows_update.enabled
                    || !policy.applications.packages.is_empty()
                    || !policy.installers.is_empty(),
                "enable at least one provider before planning"
            );
        }
        let scan = crate::provider::scan(obs.clone())?;
        let targets = policy.resolve(&obs, &scan.candidates)?;
        let plan = Plan {
            id: id(),
            device: obs.device.clone(),
            targets,
            window_start,
            window_end,
            max_reboots: policy.execution.max_reboots_per_job,
            policy: Some(policy),
            previous_job,
            scan_evidence: obs.windows.as_ref().map(|w| {
                // Phase 2 serialized JSON evidence with lexicographically sorted keys.
                let mut evidence = w.evidence.clone();
                evidence.sort_all_objects();
                evidence
            }),
        };
        Ok((plan, obs))
    }

    fn persist_plan(&self, plan: Plan, obs: Snapshot) -> Result<PlanRecord> {
        let tx = crate::fleet::write(&self.manager)?;
        let record = Self::insert_plan(&tx, plan, obs)?;
        tx.commit()?;
        Ok(record)
    }
    pub(crate) fn insert_plan(tx: &Connection, plan: Plan, obs: Snapshot) -> Result<PlanRecord> {
        let hash = digest(&plan)?;
        tx.execute(
            "INSERT INTO plans(id,body,digest) VALUES(?,?,?)",
            params![plan.id, serde_json::to_string(&plan)?, hash],
        )?;
        store::event(
            tx,
            &plan.id,
            None,
            "planned",
            json!({"inventory":obs,"digest":hash}),
        )?;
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
        crate::fleet::standalone(&self.manager, id)?;
        let tx = crate::fleet::write(&self.manager)?;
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

    pub fn revoke(&self, id: &str, actor: &str) -> Result<()> {
        check_actor(actor)?;
        crate::fleet::standalone(&self.manager, id)?;
        let tx = crate::fleet::write(&self.manager)?;
        let used: bool = tx.query_one(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE plan_id=?)",
            [id],
            |r| r.get(0),
        )?;
        ensure!(!used, "use pause or cancel for a plan with an existing job");
        ensure!(tx.execute("UPDATE plans SET approved_by=NULL, approved_digest=NULL WHERE id=? AND approved_by IS NOT NULL",[id])?==1,
            "no current approval");
        store::event(&tx, id, None, "approval_revoked", json!({"actor":actor}))?;
        tx.commit()?;
        Ok(())
    }

    pub fn verify(&self, id: &str) -> Result<Value> {
        let job = self.job(id)?;
        let plan = self.plan(&job.plan_id)?;
        let obs = self.inventory()?;
        let t = now()?;
        let protection_current = job
            .protection
            .as_ref()
            .is_some_and(|g| g.current(obs.boot, t));
        let verdict = verification_result(&plan.plan, &job, &obs);
        let result = json!({"target_result":verdict,"protection_attestation_current":protection_current,"observed":obs,"expected":plan.plan.targets});
        store::event(
            &self.manager,
            &job.plan_id,
            Some(id),
            "reverified",
            result.clone(),
        )?;
        Ok(result)
    }

    pub fn run(&self, plan_id: &str) -> Result<Job> {
        self.run_as(plan_id, "mock")
    }
    pub fn run_as(&self, plan_id: &str, actor: &str) -> Result<Job> {
        check_actor(actor)?;
        crate::fleet::standalone(&self.manager, plan_id)?;
        let record = self.plan(plan_id)?;
        let preflight = self.preflight(&record)?;
        let tx = crate::fleet::write(&self.manager)?;
        let job = Self::reserve(&tx, record, preflight, actor)?;
        tx.commit()?;
        Ok(job)
    }
    pub(crate) fn preflight(&self, record: &PlanRecord) -> Result<Option<Snapshot>> {
        ensure!(self.device == record.plan.device, "wrong device");
        ensure!(
            record.approved_by.is_some() && now()? < record.plan.window_end,
            "plan needs a current approval"
        );
        let preflight = if record.plan.scan_evidence.is_some() {
            let obs = self.inventory()?;
            ensure!(
                obs.healthy == Some(true)
                    && obs.pending_reboot == Some(false)
                    && obs.interactive_users == Some(false)
                    && obs.installed.is_some()
                    && sources_match(&record.plan, &obs)
                    && obs
                        .windows
                        .as_ref()
                        .zip(record.plan.policy.as_ref())
                        .is_some_and(|(w, p)| w.free_bytes >= p.execution.minimum_free_bytes),
                "preflight refused: inspect inventory, sessions, free space, sources and pending reboot"
            );
            Some(obs)
        } else {
            None
        };
        Ok(preflight)
    }
    pub(crate) fn reserve(
        tx: &Connection,
        record: PlanRecord,
        preflight: Option<Snapshot>,
        actor: &str,
    ) -> Result<Job> {
        ensure!(now()? < record.plan.window_end, "expired plan");
        let plan_id = &record.plan.id;
        let job = Job {
            id: id(),
            device: record.plan.device,
            plan_id: plan_id.clone(),
            state: State::AwaitingMaintenance,
            maintenance: None,
            protection: None,
            intent: None,
            reconciled: vec![],
            verified_boot: None,
            verified_build: None,
            reboot_required_boot: None,
            last_observed_at: preflight.as_ref().map(|_| now()).transpose()?,
            reboots: 0,
            install_rounds: 0,
            cancel_requested: false,
            suspended_state: None,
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
            tx,
            plan_id,
            Some(&job.id),
            "reserved",
            json!({"device":job.device,"state":job.state,"actor":actor,"preflight":preflight}),
        )?;
        Ok(job)
    }

    pub fn job(&self, id: &str) -> Result<Job> {
        let job = store::job(&self.manager, id)?;
        ensure!(self.device == job.device, "wrong device");
        Ok(job)
    }

    pub fn active_jobs(&self) -> Result<Vec<String>> {
        store::active_jobs(&self.manager)
    }

    pub fn logs(&self, id: &str) -> Result<Vec<Value>> {
        store::logs(&self.manager, &self.job(id)?)
    }

    fn save(&self, job: &Job, kind: &str, evidence: Value) -> Result<()> {
        let tx = crate::fleet::write(&self.manager)?;
        store::save(&tx, job, kind, evidence)?;
        tx.commit()?;
        Ok(())
    }

    fn attention(&self, job: &mut Job, reason: &str, detail: Value) -> Result<()> {
        job.suspended_state = Some(job.state);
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
        if matches!(gate, Gate::MaintenanceReady | Gate::MaintenanceModeReady) {
            ensure!(
                crate::fleet::eligible(&self.manager, &job)?,
                "wave not released or group stopped"
            );
        }
        let obs = match self.inventory() {
            Ok(obs) => obs,
            Err(err) => {
                self.save(
                    &job,
                    "confirmation_unavailable",
                    json!({"actor":actor,"reason":err.to_string()}),
                )?;
                return Err(err);
            }
        };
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
            maintenance_mode: matches!(gate, Gate::MaintenanceModeReady),
        };
        let (kind, mode) = match (gate, job.state) {
            (Gate::MaintenanceReady | Gate::MaintenanceModeReady, State::AwaitingMaintenance) => {
                ensure!(
                    crate::fleet::eligible(&self.manager, &job)?,
                    "wave not released or group stopped"
                );
                let record = self.plan(&job.plan_id)?;
                ensure!(
                    !attestation.maintenance_mode
                        || record
                            .plan
                            .policy
                            .as_ref()
                            .is_some_and(|p| p.recovery.allow_maintenance_mode_updates),
                    "maintenance mode not permitted by approved policy"
                );
                let mode = if attestation.maintenance_mode {
                    "maintenance"
                } else {
                    "administrator"
                };
                self.save(
                    &job,
                    "maintenance_authorization_requested",
                    json!({"boot":obs.boot,"actor":actor,"mode":mode,"note":note}),
                )?;
                if let Err(err) = self.target.authorize(&job, record, &attestation) {
                    self.save(
                        &job,
                        "authorization_failed",
                        json!({"actor":actor,"reason":err.to_string()}),
                    )?;
                    return Err(err);
                }
                job.maintenance = Some(attestation);
                job.state = State::Reconciling;
                ("maintenance_ready", mode)
            }
            (Gate::CommitAndRestore | Gate::SavedAndRestore, State::AwaitingProtectionRestore) => {
                ensure!(
                    !job.maintenance.as_ref().is_some_and(|g| g.maintenance_mode)
                        || matches!(gate, Gate::SavedAndRestore),
                    "maintenance mode requires explicit save confirmation"
                );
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
                    verification_result(&plan.plan, &job, &obs) == "pass"
                        && job.verified_boot == Some(obs.boot),
                    "post-update evidence changed; inspect before starting protection restore"
                );
                job.maintenance = None;
                job.state = State::ReleasingForRestore;
                (
                    "commit_and_restore",
                    if matches!(gate, Gate::SavedAndRestore) {
                        "saved_and_restore"
                    } else {
                        "procedure_attested"
                    },
                )
            }
            (Gate::ProtectionRestored, State::AwaitingRestoredBoot) => {
                ensure!(
                    job.verified_boot.is_some_and(|b| b < obs.boot),
                    "a new boot after verification is required"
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
        if job.state == State::ReleasingForRestore {
            self.release_reservation(&mut job)?;
        }
        Ok(job)
    }

    /// Both transitions revoke a grant idempotently. The manager already committed the
    /// operator's decision, so losing an acknowledgement cannot dispatch another update.
    fn release_reservation(&self, job: &mut Job) -> Result<()> {
        let (next, event) = match job.state {
            State::Cancelling => (State::Cancelled, "cancelled_at_checkpoint"),
            State::ReleasingForRestore => (
                State::AwaitingRestoredBoot,
                "restore_authorization_released",
            ),
            _ => bail!("no pending release"),
        };
        match self.target.release(job) {
            Ok(Some(())) => {
                job.offline_since = None;
                job.state = next;
                self.save(job,event,json!({"verified_boot":job.verified_boot,"resolved":job.reconciled,"protection":"inspect_device"}))
            }
            Ok(None) => {
                let t = now()?;
                let seconds = reconnect_seconds(&self.plan(&job.plan_id)?.plan);
                if let Some(start) = job.offline_since {
                    if t >= start.saturating_add(seconds) {
                        self.attention(
                            job,
                            "runner release unconfirmed before deadline",
                            json!({"since":start}),
                        )?;
                    }
                } else {
                    job.offline_since = Some(t);
                    self.save(
                        job,
                        "release_pending_offline",
                        json!({"deadline":t+seconds}),
                    )?;
                }
                Ok(())
            }
            Err(e) => self.attention(
                job,
                "runner release unconfirmed",
                json!({"reason":e.to_string()}),
            ),
        }
    }

    fn begin_cancellation(&self, job: &mut Job, kind: &str, evidence: Value) -> Result<()> {
        // Old databases may have only the acknowledged gate event.
        let authorized:bool=self.manager.query_one(
            "SELECT EXISTS(SELECT 1 FROM events WHERE job_id=? AND kind IN ('maintenance_authorization_requested','maintenance_ready'))",
            [&job.id],|r|r.get(0))?;
        job.cancel_requested = true;
        job.paused = true;
        job.state = if authorized {
            State::Cancelling
        } else {
            State::Cancelled
        };
        self.save(job, kind, evidence)?;
        if authorized {
            self.release_reservation(job)?;
        }
        Ok(())
    }

    pub fn pause(&self, id: &str, paused: bool) -> Result<Job> {
        self.pause_as(id, paused, "mock")
    }
    pub fn pause_as(&self, id: &str, paused: bool, actor: &str) -> Result<Job> {
        check_actor(actor)?;
        let mut job = self.job(id)?;
        ensure!(
            !job.finished() && job.state != State::NeedsAttention,
            "job is closed or needs investigation"
        );
        ensure!(!job.cancel_requested, "cancellation already requested");
        job.paused = paused;
        self.save(
            &job,
            if paused {
                "pause_requested"
            } else {
                "resume_requested"
            },
            json!({"actor":actor}),
        )?;
        Ok(job)
    }

    /// Reopen an investigation only from a fresh observation of this job and device.
    pub fn resolve(
        &self,
        id: &str,
        close: bool,
        boot: u64,
        actor: &str,
        note: &str,
    ) -> Result<Job> {
        check_actor(actor)?;
        ensure!(
            !note.trim().is_empty() && note.len() <= 512 && !note.chars().any(char::is_control),
            "supply a short investigation result"
        );
        let mut job = self.job(id)?;
        ensure!(
            matches!(job.state, State::NeedsAttention | State::AwaitingReplan),
            "job does not require exception resolution"
        );
        let report = self
            .target
            .observe(job.intent.as_ref())?
            .context("reconnect and identify the device first")?;
        ensure!(
            report.snapshot.device == job.device && report.snapshot.boot == boot,
            "device or boot changed"
        );
        if let Some(request) = &job.intent {
            if close {
                ensure!(
                    report.receipt == Some(Receipt::Failed),
                    "only a confirmed failed action can be closed here"
                );
                job.state = State::Cancelled;
            } else {
                ensure!(
                    matches!(report.receipt, Some(Receipt::Running | Receipt::Succeeded)),
                    "execution is unresolved; preserve reservation and inspect the runner"
                );
                job.state = match request.operation {
                    Operation::Install { .. } => State::Installing,
                    Operation::Reboot => State::Rebooting,
                };
            }
        } else if close {
            job.state = State::Cancelled;
        } else if job.state == State::AwaitingReplan {
            bail!("changed catalog requires a new plan and approval");
        } else {
            job.state = match job.suspended_state {
                Some(State::ReleasingForRestore) => State::ReleasingForRestore,
                Some(State::Cancelling) => State::Cancelling,
                Some(State::PersistenceCheck | State::AwaitingRestoredBoot) => {
                    State::AwaitingRestoredBoot
                }
                _ => State::AwaitingMaintenance,
            };
        }
        job.suspended_state = None;
        job.protection = None;
        job.maintenance = None;
        let evidence = json!({"actor":actor,"reason":note,"close":close,"observed":report.snapshot,"receipt":report.receipt,
            "intent":job.intent,"remaining_targets":self.plan(&job.plan_id)?.plan.targets});
        if close {
            job.intent = None;
            self.begin_cancellation(&mut job, "exception_resolution", evidence)?;
        } else {
            self.save(&job, "exception_resolution", evidence)?;
        }
        Ok(job)
    }

    pub fn cancel(&self, id: &str, actor: &str) -> Result<Job> {
        check_actor(actor)?;
        let mut job = self.job(id)?;
        if job.state == State::Cancelling || job.state == State::Cancelled {
            return Ok(job);
        }
        ensure!(
            !job.finished() && job.state != State::NeedsAttention,
            "closed job or investigation required"
        );
        let evidence = json!({"actor":actor,"in_flight":job.intent,"resolved":job.reconciled,"protection":"inspect_device"});
        if job.intent.is_some() {
            ensure!(
                matches!(job.state, State::Installing | State::Rebooting),
                "unresolved action requires investigation"
            );
            if !job.cancel_requested {
                job.cancel_requested = true;
                job.paused = true;
                self.save(&job, "cancel_requested", evidence)?;
            }
        } else {
            self.begin_cancellation(&mut job, "cancel_requested", evidence)?;
        }
        Ok(job)
    }

    /// Advance one durable checkpoint. Reopening the manager never resends a saved intent.
    pub fn step(&self, id: &str) -> Result<Job> {
        let mut job = self.job(id)?;
        if job.finished() || matches!(job.state, State::NeedsAttention | State::AwaitingReplan) {
            return Ok(job);
        }
        if job.state == State::Cancelling
            || (job.state == State::ReleasingForRestore && !job.paused)
        {
            self.release_reservation(&mut job)?;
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
                    if time
                        >= job
                            .reboot_deadline
                            .unwrap_or(start + reconnect_seconds(&record.plan))
                    {
                        self.attention(
                            &mut job,
                            "reconnect deadline exceeded",
                            json!({"since":start}),
                        )?;
                    }
                } else {
                    job.offline_since = Some(time);
                    self.save(
                        &job,
                        "offline",
                        json!({"deadline":time+reconnect_seconds(&record.plan)}),
                    )?;
                }
                return Ok(job);
            }
        };
        let time = now()?;
        let obs = report.snapshot;
        let previous_observation = job.last_observed_at;
        job.last_observed_at = Some(time);
        if report.receipt == Some(Receipt::Running)
            && previous_observation.is_none_or(|t| time.saturating_sub(t) >= 30)
        {
            self.save(&job,"runner_progress",json!({"action":job.intent.as_ref().map(|r|&r.action_id),"progress":"indeterminate","boot":obs.boot}))?;
        }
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
                State::AwaitingRestoredBoot => self.save(
                    &job,
                    "awaiting_protection_confirmation",
                    json!({"boot":obs.boot}),
                )?,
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
            || (obs.pending_reboot == Some(false)
                && !job.reconciled.iter().all(|t| installed.contains(t)))
        {
            return self.attention(
                job,
                "health, reboot status or previous target unresolved",
                json!(obs),
            );
        }
        if let Some(policy) = &record.plan.policy
            && let Some(w) = &obs.windows
        {
            if !sources_match(&record.plan, obs) {
                return self.attention(job, "provider identity changed", json!(obs));
            }
            if w.free_bytes < policy.execution.minimum_free_bytes {
                return self.attention(job, "insufficient free space", json!(w.free_bytes));
            }
            if policy
                .offered(&w.candidates)
                .iter()
                .any(|t| !record.plan.targets.contains(t))
                || record.plan.targets.iter().any(|t| {
                    !installed.contains(t)
                        && !w.candidates.contains(t)
                        && !(obs.pending_reboot == Some(true) && job.reconciled.contains(t))
                })
            {
                job.state = State::AwaitingReplan;
                return self.save(
                    job,
                    "catalog_changed",
                    json!({"expected":record.plan.targets,"observed":obs}),
                );
            }
        }
        let operation = if obs.pending_reboot == Some(true) {
            if job.reboots >= record.plan.max_reboots || job.reboot_required_boot != Some(obs.boot)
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
            job.verified_build = obs.windows.as_ref().map(|w| (w.build, w.ubr));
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
            Operation::Install { .. } => {
                if record
                    .plan
                    .policy
                    .as_ref()
                    .is_some_and(|p| job.install_rounds >= p.execution.max_update_rounds)
                {
                    return self.attention(job, "update round limit reached", json!(obs));
                }
                job.install_rounds += 1;
                State::Installing
            }
            Operation::Reboot => {
                job.reboots += 1;
                job.reboot_deadline = Some(time + reconnect_seconds(&record.plan));
                State::Rebooting
            }
        };
        job.intent = Some(request.clone());
        // Reserve capacity and persist the intent in one transaction across all workers.
        let tx = crate::fleet::write(&self.manager)?;
        if !crate::fleet::capacity(&tx, job, record)? {
            *job = store::job(&tx, &job.id)?;
            return Ok(());
        }
        request.validate_start(obs, now()?)?;
        store::save(
            &tx,
            job,
            "send_intent",
            json!({"request":request,"observed":obs,"time":time,"reconnect_deadline":job.reboot_deadline}),
        )?;
        tx.commit()?;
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
                if matches!(target, Target::Installer { .. }) && obs.boot != request.boot {
                    return self.attention(job, "unexpected installer reboot", json!(obs));
                }
                if obs.pending_reboot != Some(true)
                    && !obs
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
                let attributable = obs
                    .windows
                    .as_ref()
                    .is_none_or(|w| w.evidence["action_result"]["reboot_required"] == true);
                if obs.pending_reboot == Some(true) && attributable && obs.boot == request.boot {
                    job.reboot_required_boot = Some(obs.boot);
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
            Operation::Reboot => {
                job.reboot_required_boot = None;
            }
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
        let evidence = json!({"request":request,"receipt":receipt,"observed":obs});
        if job.cancel_requested {
            self.begin_cancellation(job, "action_reconciled", evidence)
        } else {
            self.save(job, "action_reconciled", evidence)
        }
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
        let result = verification_result(&record.plan, job, obs);
        if result != "pass" {
            job.suspended_state = Some(State::PersistenceCheck);
        }
        job.state = if result == "pass" {
            State::Completed
        } else {
            State::NeedsAttention
        };
        self.save(
            job,
            "persistence_verification",
            json!({"result":result,"expected":record.plan.targets,"observed":obs,
            "verified_build":job.verified_build,"mode_evidence":"operator_attested","target_evidence":if obs.windows.is_some() {"windows_inventory"} else {"mock_inventory"}}),
        )
    }
}

fn reconnect_seconds(plan: &Plan) -> i64 {
    plan.policy.as_ref().map_or(RECONNECT_SECONDS, |p| {
        i64::from(p.execution.reconnect_timeout_seconds)
    })
}

pub(crate) fn sources_match(plan: &Plan, obs: &Snapshot) -> bool {
    let Some(expected) = &plan.scan_evidence else {
        return obs.windows.is_none();
    };
    let Some(w) = &obs.windows else { return false };
    let Some(policy) = &plan.policy else {
        return false;
    };
    if policy.windows_update.enabled
        && (expected["wua_source"].as_str().is_none()
            || expected["wua_source"] != w.evidence["wua_source"]
            || expected["wua_policy"] != w.evidence["wua_policy"])
    {
        return false;
    }
    if !policy.applications.packages.is_empty()
        && (expected["winget_module_version"].as_str().is_none()
            || expected["winget_module_version"] != w.evidence["winget_module_version"])
    {
        return false;
    }
    policy.applications.packages.iter().all(|app| {
        let find = |e: &Value| {
            e["apps"]
                .as_array()?
                .iter()
                .find(|v| v["id"] == app.id)
                .cloned()
        };
        match (find(expected), find(&w.evidence)) {
            (Some(before), Some(after)) => ["source_url", "registry_key"]
                .iter()
                .all(|k| before[k].as_str().is_some() && before[k] == after[k]),
            _ => false,
        }
    })
}

fn verification_result(plan: &Plan, job: &Job, obs: &Snapshot) -> &'static str {
    let (Some(items), Some(healthy), Some(pending)) =
        (&obs.installed, obs.healthy, obs.pending_reboot)
    else {
        return "inconclusive";
    };
    if !sources_match(plan, obs) {
        return "inconclusive";
    }
    if let Some(w) = &obs.windows {
        let Some((build, ubr)) = job.verified_build else {
            return "inconclusive";
        };
        if w.build != build || w.ubr < ubr {
            return "fail";
        }
    }
    if healthy && !pending && plan.targets.iter().all(|t| items.contains(t)) {
        "pass"
    } else {
        "fail"
    }
}
