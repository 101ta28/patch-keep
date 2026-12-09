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
use patchkeep_engine::{
    Authentication, Endpoint, Engine, Gate, MockChange, MockTarget, Policy, State,
};
use serde_json::{Value, json};

#[derive(Parser)]
#[command(name = "patchkeep", version, about = "PatchKeep 単一端末の更新管理")]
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
    /// 登録済み端末の接続・起動・ヘルスを調査
    Doctor,
    /// Job の目標を再観測して監査履歴に追記
    Verify {
        job: String,
    },
    /// 現在の起動とインベントリを取得
    Inventory,
    /// カタログから更新候補を調査
    Scan,
    #[command(subcommand)]
    Plan(Plan),
    /// 承認した Plan の Job を予約
    Run {
        plan: String,
    },
    /// 端末を予約中の Job ID 一覧
    Status,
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
    },
    #[command(subcommand)]
    Daemon(Daemon),
}

#[derive(Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Plan {
    Create {
        #[arg(long)]
        window_minutes: Option<u32>,
        #[arg(long, conflicts_with = "window_minutes")]
        #[serde(skip)]
        policy: Option<PathBuf>,
        #[arg(skip)]
        snapshot: Option<Policy>,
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
enum Device {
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
    if let Command::Device(device) = cmd {
        ensure!(sid.is_some(), "device registration requires --state");
        return match device {
            Device::List => Ok(json!(Engine::devices(dir)?)),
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
                Ok(json!({"device":Engine::register(dir,&ep)?,"endpoint":ep}))
            }
        };
    }
    if let Command::Mock { change } = cmd {
        ensure!(sid.is_none(), "mock controls require --lab");
        MockTarget::at(dir).change(change.into())?;
        return Ok(json!({"backend":"mock","applied":true}));
    }
    ensure!(
        !matches!(cmd, Command::Init | Command::Daemon(_)),
        "invalid IPC command"
    );
    if sid.is_some() {
        use patchkeep_engine::History;
        match &cmd {
            Command::Status => {
                return Ok(json!({"active_jobs":History::open_managed(dir)?.active_jobs()?}));
            }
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
    let engine = if sid.is_some() {
        Engine::open_managed(dir)?
    } else {
        Engine::open(dir)?
    };
    Ok(match cmd {
        Command::Doctor => {
            let obs = engine.inventory()?;
            json!({"device":obs.device,"boot":obs.boot,"healthy":obs.healthy,
            "pending_reboot":obs.pending_reboot,"interactive_users":obs.interactive_users,"windows":obs.windows})
        }
        Command::Inventory => json!(engine.inventory()?),
        Command::Scan => json!(engine.scan()?),
        Command::Plan(Plan::Create {
            snapshot,
            window_minutes,
            after_job,
            ..
        }) => match (snapshot, window_minutes) {
            (Some(p), None) => json!(engine.plan_after(p, after_job)?),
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
        Command::Init | Command::Mock { .. } | Command::Device(_) | Command::Daemon(_) => {
            unreachable!()
        }
    })
}

fn poll(dir: &Path, managed: bool) -> Result<()> {
    if managed && Engine::devices(dir)?.is_empty() {
        return Ok(());
    }
    let engine = if managed {
        Engine::open_managed(dir)?
    } else {
        Engine::open(dir)?
    };
    for id in engine.active_jobs()? {
        let job = engine.job(&id)?;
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
                continue;
            }
        }
        engine.step(&id)?;
    }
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
        *snapshot = Some(Policy::parse(&fs::read_to_string(path)?)?);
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

fn main() -> Result<()> {
    let value = execute(Cli::parse())?;
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}
