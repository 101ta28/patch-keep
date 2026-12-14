//! Fleet membership, immutable rollout manifests and durable dispatch gates.
use crate::{
    Endpoint, Engine, MockTarget, Policy,
    domain::*,
    store,
    windows::{WinRm, guid},
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{fs::File, path::Path};

const SCHEMA:&str="
CREATE TABLE fleet_nodes(device TEXT PRIMARY KEY REFERENCES registration(device), name TEXT NOT NULL UNIQUE COLLATE NOCASE, endpoint TEXT, original INTEGER NOT NULL);
CREATE TABLE groups(name TEXT NOT NULL, position INTEGER NOT NULL, device TEXT NOT NULL REFERENCES fleet_nodes(device), PRIMARY KEY(name,position), UNIQUE(name,device));
CREATE TABLE rollouts(id TEXT PRIMARY KEY, name TEXT NOT NULL, digest TEXT NOT NULL, wave INTEGER NOT NULL DEFAULT 0, stopped TEXT);
CREATE TABLE members(rollout TEXT NOT NULL REFERENCES rollouts(id), position INTEGER NOT NULL, wave INTEGER NOT NULL, plan TEXT NOT NULL UNIQUE REFERENCES plans(id), PRIMARY KEY(rollout,position));
PRAGMA user_version=2;";

pub(crate) fn write(db: &Connection) -> Result<Transaction<'_>> {
    Ok(Transaction::new_unchecked(
        db,
        TransactionBehavior::Immediate,
    )?)
}

pub struct Fleet<'a> {
    dir: &'a Path,
    db: Connection,
    managed: bool,
}
impl<'a> Fleet<'a> {
    pub fn open(dir: &'a Path, managed: bool) -> Result<Self> {
        let db = store::connection(&dir.join("manager.sqlite3"), false)?;
        ensure!(
            managed == db.table_exists(None, "endpoint")?,
            "wrong management backend"
        );
        if !db.table_exists(None, "fleet_nodes")? {
            let lock = File::options()
                .read(true)
                .write(true)
                .open(dir.join("manager.lock"))?;
            lock.lock()?;
            if !db.table_exists(None, "fleet_nodes")? {
                let tx = write(&db)?;
                tx.execute_batch(SCHEMA)?;
                if managed {
                    if let Some(body) = tx
                        .query_row("SELECT body FROM endpoint", [], |r| r.get::<_, String>(0))
                        .optional()?
                    {
                        let ep: Endpoint = serde_json::from_str(&body)?;
                        tx.execute(
                            "INSERT INTO fleet_nodes SELECT device,?,?,1 FROM registration",
                            params![ep.name, body],
                        )?;
                    }
                } else {
                    tx.execute(
                        "INSERT INTO fleet_nodes SELECT device,'mock',NULL,1 FROM registration",
                        [],
                    )?;
                }
                tx.commit()?;
            }
        }
        Ok(Self { dir, db, managed })
    }

    pub fn register(&self, name: &str, endpoint: Option<&Endpoint>) -> Result<String> {
        ensure!(
            self.managed == endpoint.is_some() && crate::policy::identifier(name) && !guid(name),
            "invalid device registration"
        );
        let tx = write(&self.db)?;
        if let Some(ep) = endpoint {
            ep.validate()?;
            ensure!(ep.name == name, "name mismatch");
            for node in self.devices()? {
                let old: Endpoint = serde_json::from_value(node["endpoint"].clone())?;
                ensure!(
                    !old.host.eq_ignore_ascii_case(&ep.host)
                        && !old.smbios_uuid.eq_ignore_ascii_case(&ep.smbios_uuid)
                        && !old.computer_name.eq_ignore_ascii_case(&ep.computer_name),
                    "duplicate Windows endpoint"
                );
            }
        }
        let first: bool =
            tx.query_one("SELECT NOT EXISTS(SELECT 1 FROM fleet_nodes)", [], |r| {
                r.get(0)
            })?;
        let device: String = if first {
            tx.query_one("SELECT device FROM registration", [], |r| r.get(0))?
        } else {
            let key = id();
            tx.execute("INSERT INTO registration VALUES(?)", [&key])?;
            key
        };
        tx.execute(
            "INSERT INTO fleet_nodes VALUES(?,?,?,?)",
            params![
                device,
                name,
                endpoint.map(serde_json::to_string).transpose()?,
                first
            ],
        )?;
        if !self.managed {
            MockTarget::named(self.dir, &device).init(device.clone())?;
        }
        tx.commit()?;
        Ok(device)
    }

    pub fn devices(&self) -> Result<Vec<Value>> {
        let mut stmt = self
            .db
            .prepare("SELECT device,name,endpoint FROM fleet_nodes ORDER BY rowid")?;
        let mut rows = stmt.query([])?;
        let mut out = vec![];
        while let Some(row) = rows.next()? {
            let ep = row
                .get::<_, Option<String>>(2)?
                .map(|s| serde_json::from_str::<Endpoint>(&s))
                .transpose()?;
            out.push(json!({"device":row.get::<_,String>(0)?,"name":row.get::<_,String>(1)?,"endpoint":ep}));
        }
        Ok(out)
    }

    fn lookup(&self, key: Option<&str>) -> Result<String> {
        let key = key.unwrap_or("");
        let device: String = self
            .db
            .query_one(
                "SELECT device FROM fleet_nodes WHERE ?1='' OR device=?1 OR name=?1",
                [key],
                |r| r.get(0),
            )
            .context("select one registered device with --device")?;
        ensure!(guid(&device), "invalid device ID");
        Ok(device)
    }
    pub fn mock(&self, key: Option<&str>) -> Result<MockTarget> {
        ensure!(!self.managed, "mock commands require --lab");
        let device = self.lookup(key)?;
        let first: bool = self.db.query_one(
            "SELECT original FROM fleet_nodes WHERE device=?",
            [&device],
            |r| r.get(0),
        )?;
        Ok(if first {
            MockTarget::at(self.dir)
        } else {
            MockTarget::named(self.dir, &device)
        })
    }
    pub fn engine(&self, key: Option<&str>) -> Result<Engine> {
        let device = self.lookup(key)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.dir.join(format!("device-{device}.lock")))?;
        lock.lock()?;
        let target: Box<dyn Transport> = if self.managed {
            let body: String = self.db.query_one(
                "SELECT endpoint FROM fleet_nodes WHERE device=?",
                [&device],
                |r| r.get(0),
            )?;
            let endpoint: Endpoint = serde_json::from_str(&body)?;
            endpoint.validate()?;
            Box::new(WinRm {
                device: device.clone(),
                endpoint,
            })
        } else {
            Box::new(self.mock(Some(&device))?)
        };
        Ok(Engine {
            device,
            manager: store::connection(&self.dir.join("manager.sqlite3"), false)?,
            target,
            _lock: lock,
        })
    }
    pub fn for_job(&self, key: &str) -> Result<Engine> {
        self.engine(Some(&store::job(&self.db, key)?.device))
    }
    pub fn for_plan(&self, key: &str) -> Result<Engine> {
        self.engine(Some(&store::plan(&self.db, key)?.plan.device))
    }
    pub fn active_jobs(&self) -> Result<Vec<String>> {
        store::active_jobs(&self.db)
    }
    pub fn set_group(&self, name: &str, keys: &[String]) -> Result<Vec<String>> {
        ensure!(
            crate::policy::identifier(name) && !keys.is_empty(),
            "invalid or empty group"
        );
        let tx = write(&self.db)?;
        tx.execute("DELETE FROM groups WHERE name=?", [name])?;
        for (pos, key) in keys.iter().enumerate() {
            ensure!(!key.is_empty(), "empty device");
            tx.execute(
                "INSERT INTO groups VALUES(?,?,?)",
                params![name, pos as i64, self.lookup(Some(key))?],
            )?;
        }
        tx.commit()?;
        self.group(name)
    }
    pub fn group(&self, name: &str) -> Result<Vec<String>> {
        let mut q = self
            .db
            .prepare("SELECT device FROM groups WHERE name=? ORDER BY position")?;
        let devices = q
            .query_map([name], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        ensure!(!devices.is_empty(), "unknown group");
        Ok(devices)
    }
    pub fn create(&self, name: &str, policy: Policy) -> Result<Value> {
        policy.validate()?;
        let devices = self.group(name)?;
        let mut drafts = vec![];
        for device in &devices {
            drafts.push(
                self.engine(Some(device))?
                    .prepare_plan(policy.clone(), None)
                    .with_context(|| format!("scan {device}"))?,
            );
        }
        let tx = write(&self.db)?;
        ensure!(self.group(name)? == devices, "group changed during scan");
        let key = id();
        tx.execute(
            "INSERT INTO rollouts(id,name,digest) VALUES(?,?,'')",
            params![key, name],
        )?;
        let limits = &policy.execution;
        let pilot = limits.pilot_devices.unwrap_or(1) as usize;
        for (pos, (plan, obs)) in drafts.into_iter().enumerate() {
            let wave = if pos < pilot {
                0
            } else {
                1 + (pos - pilot) / limits.wave_size.unwrap_or(3) as usize
            };
            let rec = Engine::insert_plan(&tx, plan, obs)?;
            tx.execute(
                "INSERT INTO members VALUES(?,?,?,?)",
                params![key, pos as i64, wave as i64, rec.plan.id],
            )?;
        }
        let hash = digest(&self.manifest(&key)?)?;
        tx.execute(
            "UPDATE rollouts SET digest=? WHERE id=?",
            params![hash, key],
        )?;
        tx.commit()?;
        self.show(&key)
    }

    pub fn is_rollout(&self, key: &str) -> Result<bool> {
        Ok(self.db.query_one(
            "SELECT EXISTS(SELECT 1 FROM rollouts WHERE id=?)",
            [key],
            |r| r.get(0),
        )?)
    }
    fn records(&self, key: &str) -> Result<Vec<(u32, PlanRecord)>> {
        let mut stmt = self
            .db
            .prepare("SELECT wave,plan FROM members WHERE rollout=? ORDER BY position")?;
        let mut rows = stmt.query([key])?;
        let mut records = vec![];
        while let Some(r) = rows.next()? {
            records.push((r.get(0)?, store::plan(&self.db, &r.get::<_, String>(1)?)?));
        }
        ensure!(!records.is_empty(), "unknown rollout");
        Ok(records)
    }
    fn manifest(&self, key: &str) -> Result<Value> {
        let group: String =
            self.db
                .query_one("SELECT name FROM rollouts WHERE id=?", [key], |r| r.get(0))?;
        let items=self.records(key)?.into_iter().map(|(wave,r)|json!({"wave":wave,"device":r.plan.device,"plan":r.plan.id,"digest":r.digest})).collect::<Vec<_>>();
        // Match the original Phase 2 digest even with serde_json/preserve_order
        // enabled by a workspace dependency.
        let mut manifest = json!({"id":key,"group":group,"members":items});
        manifest.sort_all_objects();
        Ok(manifest)
    }
    fn checked(&self, key: &str) -> Result<String> {
        let hash: String =
            self.db
                .query_one("SELECT digest FROM rollouts WHERE id=?", [key], |r| {
                    r.get(0)
                })?;
        ensure!(
            digest(&self.manifest(key)?)? == hash,
            "rollout digest mismatch"
        );
        Ok(hash)
    }
    pub fn show(&self, key: &str) -> Result<Value> {
        let mut v = self.manifest(key)?;
        v["digest"] = json!(self.checked(key)?);
        let (wave, stop): (u32, Option<String>) =
            self.db
                .query_one("SELECT wave,stopped FROM rollouts WHERE id=?", [key], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
        v["released_wave"] = json!(wave);
        v["stopped"] = json!(stop);
        v["approved_by"] = json!(self.records(key)?[0].1.approved_by);
        Ok(v)
    }
    pub fn approval(&self, key: &str, hash: Option<&str>, actor: &str) -> Result<Value> {
        check_actor(actor)?;
        let tx = write(&self.db)?;
        let actual = self.checked(key)?;
        for (_, rec) in self.records(key)? {
            let plan = &rec.plan.id;
            if let Some(h) = hash {
                ensure!(
                    actual == h && rec.approved_by.is_none() && now()? < rec.plan.window_end,
                    "approval invalid or expired"
                );
                tx.execute(
                    "UPDATE plans SET approved_by=?,approved_digest=digest WHERE id=?",
                    params![actor, plan],
                )?;
            } else {
                ensure!(tx.execute("UPDATE plans SET approved_by=NULL,approved_digest=NULL WHERE id=?1 AND approved_by IS NOT NULL AND NOT EXISTS(SELECT 1 FROM jobs WHERE plan_id=?1)",[plan])?==1,"no revocable approval");
            }
            store::event(
                &tx,
                plan,
                None,
                if hash.is_some() {
                    "approved"
                } else {
                    "approval_revoked"
                },
                json!({"actor":actor,"rollout":key,"digest":actual}),
            )?;
        }
        tx.commit()?;
        self.show(key)
    }
    pub fn run(&self, key: &str, actor: &str) -> Result<Value> {
        check_actor(actor)?;
        let expected = self.checked(key)?;
        let mut checks = vec![];
        for (_, rec) in self.records(key)? {
            checks.push(self.engine(Some(&rec.plan.device))?.preflight(&rec)?);
        }
        let tx = write(&self.db)?;
        ensure!(self.checked(key)? == expected, "rollout changed");
        let mut jobs = vec![];
        for ((wave, rec), obs) in self.records(key)?.into_iter().zip(checks) {
            ensure!(rec.approved_by.is_some(), "approval revoked");
            let job = Engine::reserve(&tx, rec, obs, actor)?;
            jobs.push(json!({"job":job.id,"device":job.device,"wave":wave}));
        }
        tx.commit()?;
        Ok(json!({"id":key,"jobs":jobs}))
    }
    pub fn control(&self, key: &str, wave: Option<u32>, pause: bool, actor: &str) -> Result<Value> {
        check_actor(actor)?;
        let tx = write(&self.db)?;
        let status = self.show(key)?;
        let current = status["released_wave"].as_u64().context("invalid wave")? as u32;
        let records = self.records(key)?;
        if let Some(next) = wave {
            ensure!(
                status["stopped"].is_null()
                    && next == current + 1
                    && records.iter().any(|(n, _)| *n == next),
                "wave unavailable"
            );
        }
        for (n, rec) in records {
            let job = self.job_by_plan(&rec.plan.id)?;
            if wave.is_some() && n <= current {
                ensure!(
                    job.state == State::Completed,
                    "previous wave has not passed persistence verification"
                );
            }
            if wave.is_some() {
                ensure!(now()? < rec.plan.window_end, "expired plan");
            }
            store::event(
                &tx,
                &rec.plan.id,
                Some(&job.id),
                if wave.is_some() {
                    "wave_approved"
                } else if pause {
                    "group_paused"
                } else {
                    "group_resumed"
                },
                json!({"actor":actor,"wave":wave,"previous_stop":status["stopped"]}),
            )?;
        }
        if let Some(n) = wave {
            tx.execute("UPDATE rollouts SET wave=? WHERE id=?", params![n, key])?;
        } else {
            if !pause {
                ensure!(status["stopped"].is_string(), "group is not stopped");
                let unresolved:bool=tx.query_one("SELECT EXISTS(SELECT 1 FROM members m JOIN jobs j ON j.plan_id=m.plan
                    WHERE m.rollout=? AND json_extract(j.body,'$.state') IN ('needs_attention','awaiting_replan'))",[key],|r|r.get(0))?;
                ensure!(!unresolved, "resolve outstanding investigations first");
            }
            tx.execute(
                "UPDATE rollouts SET stopped=? WHERE id=?",
                params![pause.then_some("operator"), key],
            )?;
        }
        tx.commit()?;
        self.show(key)
    }

    fn job_by_plan(&self, plan: &str) -> Result<Job> {
        let job: String = self
            .db
            .query_one("SELECT id FROM jobs WHERE plan_id=?", [plan], |r| r.get(0))
            .context("run the approved plan first")?;
        store::job(&self.db, &job)
    }

    pub fn report(&self, key: &str) -> Result<Value> {
        let tx = self.db.unchecked_transaction()?;
        let group = self.is_rollout(key)?;
        let mut result = if group {
            self.show(key)?
        } else {
            json!({"id":key})
        };
        let mut rows = vec![];
        let records = if group {
            self.records(key)?
        } else {
            vec![(0, store::plan(&tx, key)?)]
        };
        for (wave, rec) in records {
            let job = self.job_by_plan(&rec.plan.id)?;
            let name: String = tx.query_one(
                "SELECT name FROM fleet_nodes WHERE device=?",
                [&job.device],
                |r| r.get(0),
            )?;
            let (start,end,count):(i64,i64,i64)=tx.query_one(
                "SELECT min(utc),max(utc),count(CASE WHEN kind IN
                 ('maintenance_ready','commit_and_restore','protection_restored','exception_resolution','wave_approved','approved')
                 THEN 1 END) FROM events WHERE plan_id=?",
                 [&job.plan_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
            let last:Option<(String,String)>=tx.query_row("SELECT kind,detail FROM events WHERE job_id=? AND kind IN ('needs_attention','catalog_changed','start_blocked','offline','submit_unconfirmed','persistence_verification','confirmation_unavailable','authorization_failed','release_pending_offline','reconnected') ORDER BY seq DESC LIMIT 1",[&job.id],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
            let diagnostic = if let Some((kind, body)) = last {
                let detail: Value = serde_json::from_str(&body)?;
                let e = &detail["evidence"];
                let action = &e["detail"]["observed"]["windows"]["evidence"]["action_result"];
                let reason = e["reason"]
                    .as_str()
                    .or(e["result"].as_str())
                    .unwrap_or(&kind);
                let class = match (kind.as_str(), reason, action["error"].as_str()) {
                    ("persistence_verification", "pass", _) | ("reconnected", _, _) => "ok",
                    ("persistence_verification", _, _)
                    | (_, "receipt succeeded but target unverified", _) => "verification_failed",
                    ("catalog_changed", _, _) => "replan_required",
                    ("offline" | "release_pending_offline", _, _) => "transient",
                    ("start_blocked", _, _) => "policy_violation",
                    ("authorization_failed", _, _)
                    | (_, "device identity mismatch" | "provider identity changed", _)
                    | (
                        _,
                        _,
                        Some(
                            "invalid_chain" | "publisher_mismatch" | "invalid_signature"
                            | "hash_mismatch",
                        ),
                    ) => "security_violation",
                    (_, _, _) if e["detail"]["receipt"] == "failed" => "provider_failed",
                    _ => "unknown_outcome",
                };
                json!({"event":kind,"class":class,"reason":reason,"provider":action["error"],"stage":action["stage"],"exit_code":action["installer_code"],"hresult":action["hresult"]})
            } else {
                Value::Null
            };
            let released = eligible(&tx, &job)?;
            rows.push(json!({
                "name":name, "device":job.device, "plan":job.plan_id, "job":job.id,
                "wave":wave, "state":job.state, "paused":job.paused,
                "eligible":released && !job.paused && !job.finished()
                    && !matches!(job.state,State::NeedsAttention|State::AwaitingReplan),
                "rollout":key, "group_stop":result["stopped"], "offline_since":job.offline_since,
                "verified_boot":job.verified_boot, "restored_boot":job.protection.map(|a|a.boot),
                "reboots":job.reboots, "install_rounds":job.install_rounds,
                "targets":rec.plan.targets.len(), "started":start, "last_event":end,
                "elapsed_seconds":end-start, "operator_events":count, "diagnostic":diagnostic
            }));
        }
        result["jobs"] = json!(rows);
        tx.commit()?;
        Ok(result)
    }

    /// Archive only repetitive polling events. Keep approvals, evidence and state transitions.
    pub fn archive_progress(&self, days: u32, actor: &str) -> Result<Value> {
        check_actor(actor)?;
        ensure!((1..=36500).contains(&days), "invalid retention period");
        let cutoff = now()? - i64::from(days) * 86400;
        // Never remove a row that wasn't in the verified snapshot.
        let high: i64 = self
            .db
            .query_one("SELECT coalesce(max(seq),0) FROM events", [], |r| r.get(0))?;
        let mut result = self.backup()?;
        let tx = write(&self.db)?;
        let count = tx.execute(
            "DELETE FROM events WHERE seq<=? AND utc<? AND
            kind IN ('runner_progress','awaiting_protection_confirmation')
            AND job_id IN (SELECT id FROM jobs WHERE active=0)",
            params![high, cutoff],
        )?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS archives(utc INTEGER NOT NULL,actor TEXT NOT NULL,file TEXT NOT NULL,cutoff INTEGER NOT NULL,rows INTEGER NOT NULL)")?;
        tx.execute(
            "INSERT INTO archives VALUES(?,?,?,?,?)",
            params![now()?, actor, result["file"].as_str(), cutoff, count as i64],
        )?;
        tx.commit()?;
        result["archived_progress_events"] = json!(count);
        Ok(result)
    }

    pub fn backup(&self) -> Result<Value> {
        let file = format!("backup-{}.sqlite3", id());
        let path = self.dir.join(&file);
        self.db.execute(
            "VACUUM INTO ?",
            [path.to_str().context("invalid backup path")?],
        )?;
        let copy = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        ensure!(
            copy.query_one("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? == "ok"
                && !copy.prepare("PRAGMA foreign_key_check")?.exists([])?,
            "backup integrity check failed"
        );
        Ok(json!({"file":file,"schema":2}))
    }
}

pub(crate) fn standalone(db: &Connection, plan: &str) -> Result<()> {
    ensure!(
        !db.query_one(
            "SELECT EXISTS(SELECT 1 FROM members WHERE plan=?)",
            [plan],
            |r| r.get::<_, bool>(0)
        )?,
        "use the rollout ID for this plan"
    );
    Ok(())
}
pub(crate) fn eligible(db: &Connection, job: &Job) -> Result<bool> {
    Ok(db.query_one("SELECT NOT EXISTS(SELECT 1 FROM members m JOIN rollouts r ON m.rollout=r.id WHERE m.plan=? AND (m.wave>r.wave OR r.stopped IS NOT NULL))",[&job.plan_id],|r|r.get(0))?)
}

pub(crate) fn capacity(db: &Connection, job: &Job, rec: &PlanRecord) -> Result<bool> {
    if !eligible(db, job)? {
        return Ok(false);
    }
    let Some(policy) = &rec.plan.policy else {
        return Ok(true);
    };
    let l = &policy.execution;
    let (mut devices, mut downloads, mut reboots) = (0, 0, 0);
    let mut stmt = db.prepare(
        "SELECT json_extract(body,'$.intent.operation.operation') FROM jobs
        WHERE active=1 AND json_type(body,'$.intent')='object'",
    )?;
    for op in stmt.query_map([], |r| r.get::<_, String>(0))? {
        devices += 1;
        match op?.as_str() {
            "install" => downloads += 1,
            "reboot" => reboots += 1,
            _ => anyhow::bail!("invalid active operation"),
        }
    }
    // These providers download inside install. Hold both slots until reconciliation.
    Ok(devices < l.max_parallel_devices.unwrap_or(3)
        && match job.state {
            State::Installing => downloads < l.max_parallel_downloads.unwrap_or(2),
            State::Rebooting => reboots < l.max_parallel_reboots.unwrap_or(1),
            _ => false,
        })
}

pub(crate) fn on_save(db: &Connection, job: &Job, kind: &str, detail: &Value) -> Result<()> {
    if !matches!(
        job.state,
        State::NeedsAttention | State::AwaitingReplan | State::Cancelled
    ) && !matches!(
        kind,
        "submit_unconfirmed"
            | "start_blocked"
            | "confirmation_unavailable"
            | "authorization_failed"
    ) {
        return Ok(());
    }
    let Some((key, wave)) = db
        .query_row(
            "SELECT rollout,wave FROM members WHERE plan=?",
            [&job.plan_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?)),
        )
        .optional()?
    else {
        return Ok(());
    };
    let limit = store::plan(db, &job.plan_id)?
        .plan
        .policy
        .context("missing policy")?
        .execution
        .failure_threshold
        .unwrap_or(2);
    let failed:u32=db.query_one("SELECT count(*) FROM jobs j JOIN members m ON j.plan_id=m.plan WHERE rollout=? AND json_extract(j.body,'$.state') IN ('needs_attention','awaiting_replan','cancelled')",[&key],|r|r.get(0))?;
    let reason = if kind == "needs_attention" {
        detail["reason"].as_str().unwrap_or(kind)
    } else {
        kind
    };
    let critical = matches!(
        reason,
        "device identity mismatch"
            | "runner observation unavailable"
            | "provider identity changed"
            | "authorization_failed"
            | "confirmation_unavailable"
            | "runner release unconfirmed"
            | "unexpected installer reboot"
            | "missing or unsuccessful runner receipt"
            | "submit_unconfirmed"
            | "catalog_changed"
            | "persistence_verification"
    );
    if (wave == 0 || critical || failed >= limit)
        && db.execute(
            "UPDATE rollouts SET stopped=? WHERE id=? AND stopped IS NULL",
            params![reason, key],
        )? == 1
    {
        store::event(
            db,
            &job.plan_id,
            Some(&job.id),
            "group_stopped",
            json!({"reason":reason,"failed":failed,"wave":wave}),
        )?;
    }
    Ok(())
}

impl Fleet<'_> {
    /// A single read transaction for the desktop. No transport or per-device lock.
    pub fn overview(&self, offset: u32) -> Result<Value> {
        let tx = self.db.unchecked_transaction()?;
        let devices = self.devices()?;
        let groups = tx
            .prepare("SELECT DISTINCT name FROM groups ORDER BY name")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // Keep active jobs on every page. Return compact summaries, never the full scan evidence.
        let mut records = vec![];
        let mut more = false;
        {
            let mut stmt=tx.prepare(
                "WITH recent AS (
                    SELECT p.rowid AS n FROM plans p LEFT JOIN jobs j ON p.id=j.plan_id
                    WHERE coalesce(j.active,0)=0 ORDER BY p.rowid DESC LIMIT 101 OFFSET ?
                )
                SELECT p.body,p.approved_by,j.body,m.rollout,m.wave,r.name,r.wave,r.stopped,
                    (SELECT utc FROM events WHERE plan_id=p.id ORDER BY seq DESC LIMIT 1),
                    coalesce(j.active,0), (SELECT max(wave) FROM members WHERE rollout=r.id),
                    p.rowid IN (SELECT n FROM recent),
                    (SELECT json_extract(detail,'$.evidence.reason') FROM events WHERE job_id=j.id AND kind='needs_attention' ORDER BY seq DESC LIMIT 1),
                    EXISTS(SELECT 1 FROM members x JOIN jobs y ON y.plan_id=x.plan WHERE x.rollout=r.id AND y.active=1),
                    NOT EXISTS(SELECT 1 FROM members x JOIN jobs y ON y.plan_id=x.plan WHERE x.rollout=r.id AND json_extract(y.body,'$.state')!='completed')
                FROM plans p LEFT JOIN jobs j ON p.id=j.plan_id
                LEFT JOIN members m ON m.plan=p.id LEFT JOIN rollouts r ON m.rollout=r.id
                WHERE j.active=1 OR p.rowid IN (SELECT n FROM recent)
                   OR p.rowid IN (SELECT max(rowid) FROM plans GROUP BY json_extract(body,'$.device'))
                ORDER BY p.rowid DESC")?;
            let mut rows = stmt.query([offset])?;
            let mut inactive = 0;
            while let Some(row) = rows.next()? {
                let active: bool = row.get(9)?;
                let mut visible = active || row.get::<_, bool>(11)?;
                if !active && visible {
                    inactive += 1;
                    if inactive > 100 {
                        more = true;
                        visible = false;
                    }
                }
                let plan: Plan = serde_json::from_str(&row.get::<_, String>(0)?)?;
                let job = row
                    .get::<_, Option<String>>(2)?
                    .map(|s| serde_json::from_str::<Job>(&s))
                    .transpose()?;
                records.push(json!({
                    "visible":visible,"plan":plan.id,"device":plan.device,"targets":plan.targets.len(),
                    "maintenance_allowed":plan.policy.as_ref().is_some_and(|p|p.recovery.allow_maintenance_mode_updates),
                    "maintenance_mode":job.as_ref().and_then(|j|j.maintenance.as_ref()).is_some_and(|g|g.maintenance_mode),
                    "start":plan.window_start,"end":plan.window_end,"policy":plan.policy.map(|p|p.name),
                    "approved_by":row.get::<_,Option<String>>(1)?,
                    "job":job.as_ref().map(|j|&j.id),"state":job.as_ref().map(|j|j.state),
                    "paused":job.as_ref().is_some_and(|j|j.paused),"offline_since":job.as_ref().and_then(|j|j.offline_since),
                    "active":active,"rounds":job.as_ref().map(|j|j.install_rounds),
                    "reboots":job.as_ref().map(|j|j.reboots),"reconciled":job.as_ref().map(|j|j.reconciled.len()),
                    "rollout":row.get::<_,Option<String>>(3)?,"wave":row.get::<_,Option<u32>>(4)?,
                    "group":row.get::<_,Option<String>>(5)?,"released":row.get::<_,Option<u32>>(6)?,
                    "stop":row.get::<_,Option<String>>(7)?,"utc":row.get::<_,Option<i64>>(8)?,
                    "last_wave":row.get::<_,Option<u32>>(10)?,
                    "reason":row.get::<_,Option<String>>(12)?,
                    "group_active":row.get::<_,bool>(13)?,
                    "group_complete":row.get::<_,bool>(14)? && row.get::<_,Option<String>>(3)?.is_some() && job.is_some()
                }));
            }
        }
        tx.commit()?;
        Ok(json!({"version":1,"devices":devices,"groups":groups,"records":records,"more":more}))
    }
}
