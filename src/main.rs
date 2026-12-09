use std::{fs::File, path::PathBuf, thread, time::Duration};

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use patchkeep_engine::{Engine, Gate, MockChange, MockTarget};
use serde_json::{Value, json};

#[derive(Parser)]
#[command(
    name = "patchkeep",
    version,
    about = "PatchKeep 単一端末のローカル Mock 検証"
)]
struct Cli {
    /// Mock 用ディレクトリ。init では新規のパスを指定
    #[arg(long)]
    lab: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 管理 DB と独立した模擬端末を作成
    Init,
    /// 模擬端末から現在の起動とインベントリを取得
    Inventory,
    /// 固定の模擬カタログを取得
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
        actor: String,
        #[arg(long)]
        note: String,
    },
    Pause {
        job: String,
    },
    Resume {
        job: String,
    },
    /// 初回メンテナンス確認前の予約を取り消す
    Cancel {
        job: String,
        #[arg(long)]
        actor: String,
    },
    /// 模擬端末の外部操作・障害を再現
    Mock {
        change: Fault,
    },
    #[command(subcommand)]
    Daemon(Daemon),
}

#[derive(Subcommand)]
enum Plan {
    Create {
        #[arg(long)]
        window_minutes: u32,
    },
    Show {
        plan: String,
    },
    Approve {
        plan: String,
        #[arg(long)]
        digest: String,
        #[arg(long)]
        actor: String,
    },
}

#[derive(Subcommand)]
enum Daemon {
    /// 管理プロセスをフォアグラウンドで実行。--once は現在の Job を各 1 回照合
    Run {
        #[arg(long)]
        once: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Confirmation {
    AdministratorReady,
    CommitAndRestore,
    ProtectionRestored,
}

#[derive(Clone, Copy, ValueEnum)]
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

fn execute(cli: Cli) -> Result<Value> {
    let dir = &cli.lab;
    match cli.command {
        Command::Init => return Ok(json!({"backend":"mock","device":Engine::init(dir)?})),
        Command::Mock { change } => {
            MockTarget::at(dir).change(change.into())?;
            return Ok(json!({"backend":"mock","applied":true}));
        }
        Command::Daemon(Daemon::Run { once }) => {
            let lock = File::options()
                .read(true)
                .write(true)
                .open(dir.join("daemon.lock"))?;
            lock.try_lock().context("another daemon is active")?;
            loop {
                {
                    let engine = Engine::open(dir)?;
                    for id in engine.active_jobs()? {
                        engine.step(&id)?;
                    }
                }
                if once {
                    return Ok(json!({"backend":"mock","poll_complete":true}));
                }
                thread::sleep(Duration::from_secs(1));
            }
        }
        _ => {}
    }
    let engine = Engine::open(dir)?;
    Ok(match cli.command {
        Command::Inventory => json!(engine.inventory()?),
        Command::Scan => json!(engine.scan()?),
        Command::Plan(Plan::Create { window_minutes }) => {
            json!(engine.create_plan(window_minutes)?)
        }
        Command::Plan(Plan::Show { plan }) => json!(engine.plan(&plan)?),
        Command::Plan(Plan::Approve {
            plan,
            digest,
            actor,
        }) => {
            engine.approve(&plan, &digest, &actor)?;
            json!({"approved":plan})
        }
        Command::Run { plan } => json!(engine.run(&plan)?),
        Command::Status => json!({"active_jobs":engine.active_jobs()?}),
        Command::Show { job } => json!(engine.job(&job)?),
        Command::Logs { job } => json!(engine.logs(&job)?),
        Command::Step { job } => json!(engine.step(&job)?),
        Command::Pause { job } => json!(engine.pause(&job, true)?),
        Command::Resume { job } => json!(engine.pause(&job, false)?),
        Command::Cancel { job, actor } => json!(engine.cancel(&job, &actor)?),
        Command::Confirm {
            job,
            gate,
            boot,
            actor,
            note,
        } => {
            ensure!(boot > 0, "supply the observed boot value");
            let gate = match gate {
                Confirmation::AdministratorReady => Gate::MaintenanceReady,
                Confirmation::CommitAndRestore => Gate::CommitAndRestore,
                Confirmation::ProtectionRestored => Gate::ProtectionRestored,
            };
            json!(engine.confirm(&job, gate, boot, &actor, &note)?)
        }
        Command::Mock { .. } | Command::Daemon(_) | Command::Init => unreachable!(),
    })
}

fn main() -> Result<()> {
    let value = execute(Cli::parse())?;
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}
