use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use patchkeep_engine::LocalRunner;

#[derive(Parser)]
#[command(version, about = "PatchKeep Windows target runner")]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}
#[derive(Subcommand)]
enum Cmd {
    Init,
    Exchange,
    Probe,
    Action,
}
fn main() -> Result<()> {
    let args = Args::parse();
    ensure!(
        cfg!(all(windows, target_arch = "x86_64")),
        "requires Windows x64"
    );
    let exe = std::env::current_exe()?;
    let runner =
        LocalRunner::from_installation(exe.parent().context("missing installation directory")?)?;
    match args.cmd {
        Cmd::Init => runner.init(),
        Cmd::Exchange => runner.exchange(std::io::stdin().lock(), std::io::stdout().lock()),
        Cmd::Probe => runner.probe_worker(),
        Cmd::Action => runner.action_worker(),
    }
}
