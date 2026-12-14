mod ipc;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use patchkeep_engine::{Authentication, Endpoint, Engine, Fleet, Gate, MockChange, Policy, State};
use serde_json::{Value, json};

#[derive(Parser)]
#[command(name = "patchkeep", version, about = "PatchKeep 端末の更新管理")]
struct Cli {
    /// Mock 用ディレクトリ。init では新規のパスを指定
    #[arg(long, conflicts_with = "state", required_unless_present = "state")]
    lab: Option<PathBuf>,
    /// Windows 管理 PC の永続ディレクトリ
    #[arg(long)]
    state: Option<PathBuf>,
    /// JSON 出力を明示する（既定）
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    /// 管理 DB を初期化。--lab では模擬端末も作成
    Init,
    #[command(subcommand)]
    Device(Device),
    #[command(subcommand)]
    Group(Group),
    #[command(subcommand)]
    Wave(Wave),
    #[command(subcommand)]
    Report(Report),
    /// 管理DBの一貫したスナップショットを保存
    Backup,
    /// バックアップ後、終了済みJobの古い進捗ログを整理
    ArchiveProgress {
        #[arg(long, default_value_t = 90)]
        keep_days: u32,
        #[arg(long)]
        actor: Option<String>,
    },
    /// 登録済み端末の接続・起動・ヘルスを調査
    Doctor {
        #[arg(long)]
        device: Option<String>,
    },
    /// Job の目標を再観測して監査履歴に追記
    Verify {
        job: String,
    },
    /// 現在の起動とインベントリを取得
    Inventory {
        #[arg(long)]
        device: Option<String>,
    },
    /// カタログから更新候補を調査
    Scan {
        #[arg(long)]
        device: Option<String>,
    },
    #[command(subcommand)]
    Plan(Plan),
    /// 承認した Plan の Job を予約
    Run {
        plan: String,
    },
    /// 端末を予約中の Job ID 一覧
    Status,
    /// 管理DBから端末、グループ、計画とJobをまとめて取得
    Overview {
        #[arg(long, default_value_t = 0)]
        offset: u32,
    },
    /// 保存された Job の状態を取得
    Show {
        job: String,
    },
    /// Plan と Job の監査記録を取得
    Logs {
        job: String,
        #[arg(long)]
        after: Option<u64>,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=100))]
        limit: Option<u32>,
        /// 新しいイベントを JSON Lines で継続取得
        #[arg(long)]
        follow: bool,
    },
    /// 端末と照合し、安全に進められる次の段階へ進む
    Step {
        job: String,
    },
    /// 指定した起動で手動ゲートを確認
    Confirm {
        job: String,
        gate: Confirmation,
        #[arg(long)]
        boot: u64,
        #[arg(long)]
        actor: Option<String>,
        #[arg(long)]
        note: String,
    },
    /// 調査理由と現在の起動を記録し、受付と実状態を再照合
    Resolve {
        job: String,
        #[arg(long)]
        close: bool,
        #[arg(long)]
        boot: u64,
        #[arg(long)]
        actor: Option<String>,
        #[arg(long)]
        note: String,
    },
    Pause {
        job: String,
    },
    Resume {
        job: String,
    },
    /// 実行中の操作を照合してから Job を取り消す
    Cancel {
        job: String,
        #[arg(long)]
        actor: Option<String>,
    },
    /// 模擬端末の外部操作・障害を再現
    Mock {
        change: Fault,
        #[arg(long)]
        device: Option<String>,
    },
    #[command(subcommand)]
    Daemon(Daemon),
}

#[derive(Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Plan {
    Create {
        #[arg(long, conflicts_with = "group")]
        device: Option<String>,
        #[arg(long, requires = "policy", conflicts_with = "after_job")]
        group: Option<String>,
        #[arg(long)]
        window_minutes: Option<u32>,
        #[arg(long, conflicts_with = "window_minutes")]
        #[serde(skip)]
        policy: Option<PathBuf>,
        #[arg(skip)]
        snapshot: Option<Box<Policy>>,
        /// 調査・終了済みの先行 Job
        #[arg(long, requires = "policy")]
        after_job: Option<String>,
    },
    Show {
        plan: String,
    },
    Revoke {
        plan: String,
        #[arg(long)]
        actor: Option<String>,
    },
    Approve {
        plan: String,
        #[arg(long)]
        digest: String,
        #[arg(long)]
        actor: Option<String>,
    },
}

#[derive(Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Group {
    Set {
        name: String,
        #[arg(required = true)]
        devices: Vec<String>,
    },
    Show {
        name: String,
    },
    Pause {
        plan: String,
        #[arg(long)]
        actor: Option<String>,
    },
    Resume {
        plan: String,
        #[arg(long)]
        actor: Option<String>,
    },
}
#[derive(Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Wave {
    Approve {
        plan: String,
        #[arg(long)]
        wave: u32,
        #[arg(long)]
        actor: Option<String>,
    },
}
#[derive(Clone, Copy, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Format {
    Json,
    Csv,
}
#[derive(Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Report {
    Export {
        plan: String,
        #[arg(long, value_enum, default_value = "json")]
        format: Format,
    },
}
#[derive(Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Device {
    AddMock {
        name: String,
    },
    Add {
        name: String,
        #[arg(long)]
        host: String,
        #[arg(long)]
        computer_name: String,
        #[arg(long)]
        smbios_uuid: String,
        #[arg(long)]
        authentication: Auth,
        #[arg(long)]
        runner_sha256: String,
        #[arg(long)]
        certificate_sha256: Option<String>,
    },
    List,
}
#[derive(Clone, Copy, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Auth {
    Kerberos,
    HttpsNegotiate,
    HttpsLocal,
}

#[derive(Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Daemon {
    /// 管理プロセスをフォアグラウンドで実行。--once は現在の Job を各 1 回照合
    Run {
        #[arg(long)]
        once: bool,
    },
}

#[derive(Clone, Copy, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Confirmation {
    AdministratorReady,
    MaintenanceReady,
    CommitAndRestore,
    SavedAndRestore,
    ProtectionRestored,
}

#[derive(Clone, Copy, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Fault {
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

impl From<Fault> for MockChange {
    fn from(f: Fault) -> Self {
        match f {
            Fault::Disconnect => Self::Disconnect,
            Fault::Reconnect => Self::Reconnect,
            Fault::LoseNextReply => Self::LoseNextReply,
            Fault::Finish => Self::Finish,
            Fault::Fail => Self::Fail,
            Fault::Boot => Self::Boot,
            Fault::RestoreWithLoss => Self::RestoreWithLoss,
            Fault::ForgetReceipts => Self::ForgetReceipts,
            Fault::UserPresent => Self::UserPresent,
            Fault::UserAbsent => Self::UserAbsent,
            Fault::InventoryUnavailable => Self::InventoryUnavailable,
        }
    }
}

fn actor(claim: Option<String>, sid: Option<&str>) -> Result<String> {
    match sid {
        Some(actual) => {
            ensure!(
                claim.is_none(),
                "managed mode records the authenticated Windows SID; omit --actor"
            );
            Ok(actual.to_owned())
        }
        None => claim.context("supply --actor for the mock operator"),
    }
}

fn dispatch(dir: &Path, cmd: Command, sid: Option<&str>) -> Result<Value> {
    let fleet = Fleet::open(dir, sid.is_some())?;
    if let Command::Device(device) = cmd {
        return match device {
            Device::List => Ok(json!(fleet.devices()?)),
            Device::AddMock { name } => Ok(json!({"device":fleet.register(&name,None)?})),
            Device::Add {
                name,
                host,
                computer_name,
                smbios_uuid,
                authentication,
                runner_sha256,
                certificate_sha256,
            } => {
                let authentication = match authentication {
                    Auth::Kerberos => Authentication::Kerberos,
                    Auth::HttpsNegotiate => Authentication::HttpsNegotiate,
                    Auth::HttpsLocal => Authentication::HttpsLocal,
                };
                let ep = Endpoint {
                    name,
                    host,
                    computer_name,
                    smbios_uuid,
                    authentication,
                    runner_sha256,
                    certificate_sha256,
                };
                Ok(json!({"device":fleet.register(&ep.name,Some(&ep))?,"endpoint":ep}))
            }
        };
    }
    if let Command::Mock { change, device } = cmd {
        ensure!(sid.is_none(), "mock controls require --lab");
        fleet.mock(device.as_deref())?.change(change.into())?;
        return Ok(json!({"backend":"mock","applied":true}));
    }
    ensure!(
        !matches!(cmd, Command::Init | Command::Daemon(_)),
        "invalid IPC command"
    );
    match &cmd {
        Command::Overview { offset } => return fleet.overview(*offset),
        Command::Backup => return fleet.backup(),
        Command::ArchiveProgress {
            keep_days,
            actor: claim,
        } => return fleet.archive_progress(*keep_days, &actor(claim.clone(), sid)?),
        Command::Group(Group::Set { name, devices }) => {
            return Ok(json!(fleet.set_group(name, devices)?));
        }
        Command::Group(Group::Show { name }) => return Ok(json!(fleet.group(name)?)),
        Command::Group(
            Group::Pause { plan, actor: claim } | Group::Resume { plan, actor: claim },
        ) => {
            return fleet.control(
                plan,
                None,
                matches!(cmd, Command::Group(Group::Pause { .. })),
                &actor(claim.clone(), sid)?,
            );
        }
        Command::Wave(Wave::Approve {
            plan,
            wave,
            actor: claim,
        }) => return fleet.control(plan, Some(*wave), false, &actor(claim.clone(), sid)?),
        Command::Report(Report::Export { plan, .. }) => return fleet.report(plan),
        Command::Plan(Plan::Create {
            group: Some(group),
            snapshot,
            ..
        }) => return fleet.create(group, *snapshot.clone().context("group requires policy")?),
        Command::Plan(Plan::Show { plan }) if fleet.is_rollout(plan)? => return fleet.show(plan),
        Command::Plan(Plan::Approve {
            plan,
            digest,
            actor: claim,
        }) if fleet.is_rollout(plan)? => {
            return fleet.approval(plan, Some(digest), &actor(claim.clone(), sid)?);
        }
        Command::Plan(Plan::Revoke { plan, actor: claim }) if fleet.is_rollout(plan)? => {
            return fleet.approval(plan, None, &actor(claim.clone(), sid)?);
        }
        Command::Run { plan } if fleet.is_rollout(plan)? => {
            return fleet.run(plan, sid.unwrap_or("mock"));
        }
        Command::Status => return Ok(json!({"active_jobs":fleet.active_jobs()?})),
        _ => {}
    }
    if sid.is_some() {
        use patchkeep_engine::History;
        match &cmd {
            Command::Show { job } => return Ok(json!(History::open_managed(dir)?.job(job)?)),
            Command::Plan(Plan::Show { plan }) => {
                return Ok(json!(History::open_managed(dir)?.plan(plan)?));
            }
            Command::Logs {
                job, after, limit, ..
            } => {
                return Ok(json!(History::open_managed(dir)?.logs(
                    job,
                    after.unwrap_or(0),
                    limit.unwrap_or(20)
                )?));
            }
            _ => {}
        }
    }
    let engine = match &cmd {
        Command::Doctor { device }
        | Command::Inventory { device }
        | Command::Scan { device }
        | Command::Plan(Plan::Create { device, .. }) => fleet.engine(device.as_deref())?,
        Command::Plan(
            Plan::Show { plan } | Plan::Approve { plan, .. } | Plan::Revoke { plan, .. },
        )
        | Command::Run { plan } => fleet.for_plan(plan)?,
        Command::Step { job }
        | Command::Confirm { job, .. }
        | Command::Pause { job }
        | Command::Resume { job }
        | Command::Cancel { job, .. }
        | Command::Resolve { job, .. }
        | Command::Verify { job }
        | Command::Show { job }
        | Command::Logs { job, .. } => fleet.for_job(job)?,
        _ => anyhow::bail!("invalid command"),
    };
    Ok(match cmd {
        Command::Doctor { .. } => {
            let obs = engine.inventory()?;
            json!({"device":obs.device,"boot":obs.boot,"healthy":obs.healthy,
            "pending_reboot":obs.pending_reboot,"interactive_users":obs.interactive_users,"windows":obs.windows})
        }
        Command::Inventory { .. } => json!(engine.inventory()?),
        Command::Scan { .. } => json!(engine.scan()?),
        Command::Plan(Plan::Create {
            snapshot,
            window_minutes,
            after_job,
            ..
        }) => match (snapshot, window_minutes) {
            (Some(p), None) => json!(engine.plan_after(*p, after_job)?),
            (None, Some(minutes)) if sid.is_none() => json!(engine.create_plan(minutes)?),
            _ => anyhow::bail!("supply --policy FILE (or --window-minutes for the mock fixture)"),
        },
        Command::Plan(Plan::Show { plan }) => json!(engine.plan(&plan)?),
        Command::Plan(Plan::Approve {
            plan,
            digest,
            actor: claim,
        }) => {
            engine.approve(&plan, &digest, &actor(claim, sid)?)?;
            json!({"approved":plan})
        }
        Command::Plan(Plan::Revoke { plan, actor: claim }) => {
            engine.revoke(&plan, &actor(claim, sid)?)?;
            json!({"revoked":plan})
        }
        Command::Run { plan } => json!(engine.run_as(&plan, sid.unwrap_or("mock"))?),
        Command::Status => json!({"active_jobs":engine.active_jobs()?}),
        Command::Show { job } => json!(engine.job(&job)?),
        Command::Logs {
            job, after, limit, ..
        } => {
            let logs = engine.logs(&job)?;
            json!(
                logs.into_iter()
                    .filter(|e| after.is_none_or(|n| e["seq"].as_u64().is_some_and(|v| v > n)))
                    .take(limit.map_or(usize::MAX, |n| n as usize))
                    .collect::<Vec<_>>()
            )
        }
        Command::Step { job } => json!(engine.step(&job)?),
        Command::Verify { job } => engine.verify(&job)?,
        Command::Resolve {
            job,
            close,
            boot,
            actor: claim,
            note,
        } => json!(engine.resolve(&job, close, boot, &actor(claim, sid)?, &note)?),
        Command::Pause { job } => json!(engine.pause_as(&job, true, sid.unwrap_or("mock"))?),
        Command::Resume { job } => json!(engine.pause_as(&job, false, sid.unwrap_or("mock"))?),
        Command::Cancel { job, actor: claim } => json!(engine.cancel(&job, &actor(claim, sid)?)?),
        Command::Confirm {
            job,
            gate,
            boot,
            actor: claim,
            note,
        } => {
            ensure!(boot > 0, "supply observed boot");
            let gate = match gate {
                Confirmation::AdministratorReady => Gate::MaintenanceReady,
                Confirmation::MaintenanceReady => Gate::MaintenanceModeReady,
                Confirmation::CommitAndRestore => Gate::CommitAndRestore,
                Confirmation::SavedAndRestore => Gate::SavedAndRestore,
                Confirmation::ProtectionRestored => Gate::ProtectionRestored,
            };
            json!(engine.confirm(&job, gate, boot, &actor(claim, sid)?, &note)?)
        }
        Command::Overview { .. }
        | Command::Backup
        | Command::ArchiveProgress { .. }
        | Command::Wave(_)
        | Command::Group(_)
        | Command::Report(_)
        | Command::Init
        | Command::Mock { .. }
        | Command::Device(_)
        | Command::Daemon(_) => {
            unreachable!()
        }
    })
}

fn poll(dir: &Path, managed: bool) -> Result<()> {
    let ids = Fleet::open(dir, managed)?.active_jobs()?;
    let mut failed = false;
    for chunk in ids.chunks(16) {
        thread::scope(|scope| {
            let handles = chunk
                .iter()
                .map(|id| scope.spawn(move || poll_job(dir, managed, id)))
                .collect::<Vec<_>>();
            for handle in handles {
                if let Err(e) = handle
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("worker panic")))
                {
                    eprintln!("poll: {e:#}");
                    failed = true;
                }
            }
        });
    }
    ensure!(!failed, "one or more job checks failed");
    Ok(())
}

fn poll_job(dir: &Path, managed: bool, id: &str) -> Result<()> {
    let engine = Fleet::open(dir, managed)?.for_job(id)?;
    let job = engine.job(id)?;
    if managed && job.intent.is_none() && job.state != State::Cancelling {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs() as i64;
        let due = match job.state {
            State::Reconciling | State::ReleasingForRestore | State::PersistenceCheck => true,
            State::AwaitingRestoredBoot => job
                .last_observed_at
                .is_none_or(|t| now.saturating_sub(t) >= 60),
            State::AwaitingProtectionRestore => job
                .maintenance
                .as_ref()
                .is_none_or(|g| now >= g.valid_until),
            _ => false,
        };
        if job.paused || !due {
            return Ok(());
        }
    }
    engine.step(id)?;
    Ok(())
}

fn execute(mut cli: Cli) -> Result<Value> {
    let managed = cli.state.is_some();
    let dir = cli.state.or(cli.lab).context("choose --lab or --state")?;
    if let Command::Plan(Plan::Create {
        policy: Some(path),
        snapshot,
        ..
    }) = &mut cli.command
    {
        ensure!(fs::metadata(&path)?.len() <= 65536, "policy too large");
        *snapshot = Some(Box::new(Policy::parse(&fs::read_to_string(path)?)?));
    }
    if let Command::Logs {
        job,
        mut after,
        limit,
        follow: true,
    } = cli.command
    {
        loop {
            let cmd = Command::Logs {
                job: job.clone(),
                after,
                limit: Some(limit.unwrap_or(20)),
                follow: false,
            };
            let page = if managed {
                ipc::client(&dir, &cmd)?
            } else {
                dispatch(&dir, cmd, None)?
            };
            let rows = page.as_array().context("invalid event page")?;
            for row in rows {
                println!("{}", serde_json::to_string(row)?);
                after = Some(row["seq"].as_u64().context("invalid event cursor")?);
            }
            if rows.len() < limit.unwrap_or(20) as usize {
                thread::sleep(Duration::from_secs(1));
            }
        }
    }
    match cli.command {
        Command::Init => {
            let id = if managed {
                Engine::operator_sid()?;
                Engine::init_managed(&dir)?
            } else {
                Engine::init(&dir)?
            };
            Ok(json!({"backend":if managed{"winrm"}else{"mock"},"device":id}))
        }
        Command::Daemon(Daemon::Run { once }) => {
            if managed {
                Engine::operator_sid()?;
                Engine::validate_directory(&dir)?;
            }
            let lock = File::options()
                .read(true)
                .write(true)
                .open(dir.join("daemon.lock"))?;
            lock.try_lock().context("another daemon is active")?;
            if once {
                poll(&dir, managed)?;
                return Ok(json!({"poll_complete":true}));
            }
            if managed {
                let path = dir.clone();
                thread::spawn(move || {
                    loop {
                        if let Err(e) = poll(&path, true) {
                            eprintln!("poll: {e:#}");
                        }
                        thread::sleep(Duration::from_secs(5));
                    }
                });
                ipc::serve(&dir, |cmd, sid| dispatch(&dir, cmd, Some(sid)))?;
            } else {
                loop {
                    poll(&dir, false)?;
                    thread::sleep(Duration::from_secs(1));
                }
            }
            Ok(Value::Null)
        }
        cmd if managed => ipc::client(&dir, &cmd),
        cmd => dispatch(&dir, cmd, None),
    }
}

fn csv(value: &Value) -> Result<String> {
    let rows = value["jobs"].as_array().context("missing jobs")?;
    let columns = rows
        .first()
        .and_then(Value::as_object)
        .context("no jobs")?
        .keys()
        .collect::<Vec<_>>();
    let mut out = columns
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join(",");
    out.push_str("\r\n");
    for row in rows {
        let fields = columns
            .iter()
            .map(|k| {
                let v = &row[*k];
                let mut s = if v.is_null() {
                    String::new()
                } else if let Some(text) = v.as_str() {
                    text.to_owned()
                } else {
                    v.to_string()
                };
                if s.trim_start()
                    .starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])
                    || s.starts_with(['\t', '\r', '\n'])
                {
                    s.insert(0, '\'');
                }
                format!("\"{}\"", s.replace('"', "\"\""))
            })
            .collect::<Vec<_>>();
        out.push_str(&fields.join(","));
        out.push_str("\r\n");
    }
    Ok(out)
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let as_csv = matches!(
        cli.command,
        Command::Report(Report::Export {
            format: Format::Csv,
            ..
        })
    );
    let value = execute(cli)?;
    if as_csv {
        print!("{}", csv(&value)?);
    } else {
        println!("{}", serde_json::to_string_pretty(&value)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn csv_quotes_and_neutralizes_formulas() {
        let output =
            csv(&json!({"jobs":[{"device":"  =1+1","name":"a,\"b\"","state":"\t@cmd"}]})).unwrap();
        assert_eq!(
            output,
            "device,name,state\r\n\"'  =1+1\",\"a,\"\"b\"\"\",\"'\t@cmd\"\r\n"
        );
    }
}
