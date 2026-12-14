use crate::domain::{Job, PlanRecord, digest, now};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

const SCHEMA: &str = "
CREATE TABLE registration(device TEXT PRIMARY KEY);
CREATE TABLE plans(id TEXT PRIMARY KEY, body TEXT NOT NULL, digest TEXT NOT NULL, approved_by TEXT, approved_digest TEXT,
    CHECK ((approved_by IS NULL AND approved_digest IS NULL) OR (approved_by IS NOT NULL AND approved_digest IS NOT NULL)));
CREATE TABLE jobs(id TEXT PRIMARY KEY, device TEXT NOT NULL REFERENCES registration(device),
    plan_id TEXT NOT NULL UNIQUE REFERENCES plans(id), active INTEGER NOT NULL, body TEXT NOT NULL);
CREATE UNIQUE INDEX one_active_job ON jobs(device) WHERE active=1;
CREATE TABLE events(seq INTEGER PRIMARY KEY, utc INTEGER NOT NULL, plan_id TEXT NOT NULL REFERENCES plans(id),
    job_id TEXT REFERENCES jobs(id), kind TEXT NOT NULL, detail TEXT NOT NULL);
PRAGMA user_version=1;";

pub(crate) fn connection(path: &Path, create: bool) -> Result<Connection> {
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE;
    if create {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(Duration::from_secs(3))?;
    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
    if !create {
        let version: u32 = conn.query_one("PRAGMA user_version", [], |row| row.get(0))?;
        ensure!(
            version == 1 || (version == 2 && conn.table_exists(None, "fleet_nodes")?),
            "unsupported database schema {version}"
        );
    }
    Ok(conn)
}

pub(crate) fn init(path: &Path, device: &str) -> Result<()> {
    let mut conn = connection(path, true)?;
    let tx = conn.transaction()?;
    tx.execute_batch(SCHEMA)?;
    tx.execute("INSERT INTO registration VALUES (?)", [device])?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn plan(conn: &Connection, id: &str) -> Result<PlanRecord> {
    let (body, stored, approved_by, approval): (String, String, Option<String>, Option<String>) =
        conn.query_one(
            "SELECT body,digest,approved_by,approved_digest FROM plans WHERE id=?",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
    ensure!(
        approval.as_ref().is_none_or(|d| d == &stored),
        "approved plan digest mismatch"
    );
    let item = serde_json::from_str(&body)?;
    ensure!(digest(&item)? == stored, "plan digest mismatch");
    let record = PlanRecord {
        plan: item,
        digest: stored,
        approved_by,
    };
    ensure!(record.plan.id == id, "plan ID mismatch");
    Ok(record)
}

pub(crate) fn job(conn: &Connection, id: &str) -> Result<Job> {
    let body: String =
        conn.query_one("SELECT body FROM jobs WHERE id=?", [id], |row| row.get(0))?;
    Ok(serde_json::from_str(&body)?)
}

pub(crate) fn event(
    conn: &Connection,
    plan: &str,
    job: Option<&str>,
    kind: &str,
    detail: Value,
) -> Result<()> {
    conn.execute(
        "INSERT INTO events(utc,plan_id,job_id,kind,detail) VALUES(?,?,?,?,?)",
        params![now()?, plan, job, kind, detail.to_string()],
    )?;
    Ok(())
}

pub(crate) fn save(conn: &Connection, job: &Job, kind: &str, detail: Value) -> Result<()> {
    let previous = self::job(conn, &job.id)?.state;
    let changed = conn.execute(
        "UPDATE jobs SET active=?,body=? WHERE id=?",
        params![!job.finished(), serde_json::to_string(job)?, job.id],
    )?;
    ensure!(changed == 1, "missing job");
    crate::fleet::on_save(conn, job, kind, &detail)?;
    event(
        conn,
        &job.plan_id,
        Some(&job.id),
        kind,
        json!({"from":previous,"to":job.state,"evidence":detail}),
    )
}

fn logs_page(conn: &Connection, job: &Job, after: u64, limit: i64) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare(
        "SELECT seq,utc,kind,detail FROM events WHERE plan_id=? AND seq>? ORDER BY seq LIMIT ?",
    )?;
    let mut rows = stmt.query(params![job.plan_id, i64::try_from(after)?, limit])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let detail: String = row.get(3)?;
        result.push(
            json!({"seq":row.get::<_,i64>(0)?,"utc":row.get::<_,i64>(1)?,
            "kind":row.get::<_,String>(2)?,"detail":serde_json::from_str::<Value>(&detail)?}),
        );
    }
    Ok(result)
}

pub(crate) fn logs(conn: &Connection, job: &Job) -> Result<Vec<Value>> {
    logs_page(conn, job, 0, -1)
}

pub(crate) fn active_jobs(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT id FROM jobs WHERE active=1 ORDER BY rowid")?;
    Ok(stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// A local status query never takes the manager's dispatch lock or opens a transport.
pub struct History(Connection);
impl History {
    pub fn open_managed(dir: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(
            dir.join("manager.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        conn.busy_timeout(Duration::from_secs(3))?;
        let version: u32 = conn.query_one("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(
            matches!(version, 1 | 2) && conn.table_exists(None, "endpoint")?,
            "invalid managed database"
        );
        Ok(Self(conn))
    }
    pub fn active_jobs(&self) -> Result<Vec<String>> {
        active_jobs(&self.0)
    }
    pub fn job(&self, id: &str) -> Result<Job> {
        job(&self.0, id)
    }
    pub fn plan(&self, id: &str) -> Result<PlanRecord> {
        plan(&self.0, id)
    }
    pub fn logs(&self, id: &str, after: u64, limit: u32) -> Result<Vec<Value>> {
        ensure!(
            (1..=100).contains(&limit),
            "choose 1..100 events per request"
        );
        logs_page(&self.0, &self.job(id)?, after, limit.into())
    }
}
