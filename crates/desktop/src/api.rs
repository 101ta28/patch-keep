//! The packaged CLI is the IPC client. Never open a manager DB from the view.
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

#[derive(Clone)]
pub struct Api {
    pub path: PathBuf,
    pub lab: bool,
    pub actor: String,
}

impl Api {
    pub fn call(&self, args: &[String]) -> Result<Value> {
        let cli = std::env::current_exe()?
            .with_file_name(format!("patchkeep{}", std::env::consts::EXE_SUFFIX));
        let mut cmd = Command::new(&cli);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        cmd.stdin(Stdio::null())
            .arg(if self.lab { "--lab" } else { "--state" })
            .arg(&self.path)
            .args(args);
        let needs_actor = match args.first().map(String::as_str) {
            Some("confirm" | "resolve" | "cancel" | "wave") => true,
            Some("plan" | "group") => matches!(
                args.get(1).map(String::as_str),
                Some("approve" | "revoke" | "pause" | "resume")
            ),
            _ => false,
        };
        if self.lab && needs_actor {
            cmd.arg("--actor").arg(&self.actor);
        }
        let output = cmd
            .output()
            .with_context(|| format!("{} を起動できません", cli.display()))?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(serde_json::from_slice(&output.stdout)?)
    }
    pub fn overview(&self, offset: usize) -> Result<Value> {
        let v = self.call(&args(&["overview", "--offset", &offset.to_string()]))?;
        ensure!(
            v["version"] == 1 && v["devices"].is_array() && v["records"].is_array(),
            "管理 CLI の版を確認してください"
        );
        Ok(v)
    }
    pub fn logs(&self, job: &str, after: &str) -> Result<Value> {
        // Large inventory events can exceed the IPC limit if fetched as a page.
        let read = |limit| self.call(&args(&["logs", job, "--after", after, "--limit", limit]));
        read("40").or_else(|_| read("1"))
    }
    pub fn review(&self, id: &str) -> Result<Value> {
        let mut v = self.call(&args(&["plan", "show", id]))?;
        if let Some(members) = v["members"].as_array() {
            let mut plans = vec![];
            for m in members {
                let r = self.call(&args(&[
                    "plan",
                    "show",
                    m["plan"].as_str().context("missing plan")?,
                ]))?;
                ensure!(r["digest"] == m["digest"], "計画が変更されました");
                plans.push(r["plan"].clone());
            }
            v["plans"] = Value::Array(plans);
        } else {
            v["plans"] = Value::Array(vec![v["plan"].clone()]);
        }
        Ok(v)
    }
}
pub fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| s.to_string()).collect()
}
pub fn val<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
pub fn array<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map(|v| v.as_slice()).unwrap_or_default()
}
pub fn stamp(t: &Value) -> String {
    let Some(t) = t
        .as_i64()
        .and_then(|n| time::OffsetDateTime::from_unix_timestamp(n).ok())
    else {
        return "—".into();
    };
    let offset = time::UtcOffset::local_offset_at(t)
        .unwrap_or_else(|_| time::UtcOffset::from_hms(9, 0, 0).unwrap());
    let d = t.to_offset(offset);
    format!(
        "{:04}/{:02}/{:02}  {:02}:{:02}:{:02}",
        d.year(),
        d.month() as u8,
        d.day(),
        d.hour(),
        d.minute(),
        d.second()
    )
}
