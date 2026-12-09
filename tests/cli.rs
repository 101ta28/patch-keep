// Each command opens a new process. The management and runner databases survive every exit.
use serde_json::Value;
use std::{
    path::PathBuf,
    process::{Command, Output},
};
use tempfile::TempDir;

struct Lab {
    _dir: TempDir,
    path: PathBuf,
    job: String,
}

impl Lab {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut lab = Self {
            path: dir.path().join("lab"),
            _dir: dir,
            job: String::new(),
        };
        lab.ok(&["init"]);
        let plan = lab.ok(&["plan", "create", "--window-minutes", "30"]);
        let id = plan["plan"]["id"].as_str().unwrap();
        lab.refused(&["run", id]);
        lab.ok(&[
            "plan",
            "approve",
            id,
            "--digest",
            plan["digest"].as_str().unwrap(),
            "--actor",
            "reviewer",
        ]);
        lab.job = lab.ok(&["run", id])["id"].as_str().unwrap().into();
        lab
    }

    fn command(&self) -> Command {
        let mut command = Command::new(
            std::env::var_os("CARGO_BIN_EXE_patchkeep")
                .unwrap_or_else(|| env!("CARGO_BIN_EXE_patchkeep").into()),
        );
        command.arg("--lab").arg(&self.path);
        command
    }

    fn call(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> Value {
        let out = self.call(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn refused(&self, args: &[&str]) {
        let out = self.call(args);
        assert!(!out.status.success(), "{args:?} unexpectedly accepted");
    }

    fn step(&self, state: &str) -> Value {
        let job = self.ok(&["step", &self.job]);
        assert_eq!(job["state"], state, "{job}");
        job
    }

    fn fault(&self, change: &str) {
        self.ok(&["mock", change]);
    }

    fn confirm(&self, gate: &str, boot: &str) {
        self.ok(&[
            "confirm",
            &self.job,
            gate,
            "--boot",
            boot,
            "--actor",
            "lab-operator",
            "--note",
            "fixture display checked",
        ]);
    }

    fn logs(&self) -> Vec<Value> {
        self.ok(&["logs", &self.job]).as_array().unwrap().clone()
    }

    fn through_restore_gate(&self) {
        self.confirm("administrator-ready", "1");
        self.fault("lose-next-reply");
        let action = self.step("installing")["intent"]["action_id"].clone();
        self.fault("finish"); // Local work completes with no management link.
        let offline = self.step("installing");
        assert_eq!(offline["intent"]["action_id"], action);
        assert!(offline["offline_since"].is_number());
        self.fault("reconnect");
        self.ok(&["daemon", "run", "--once"]); // Fresh orchestrator recovers receipt.
        let job = self.ok(&["show", &self.job]);
        assert_eq!(job["state"], "reconciling");
        assert_eq!(job["reconciled"].as_array().unwrap().len(), 1);
        self.step("rebooting");
        self.step("rebooting"); // Same boot and a responsive runner do not prove reboot.
        self.fault("boot");
        self.step("awaiting_maintenance");
        self.step("awaiting_maintenance");
        self.confirm("administrator-ready", "2");
        self.step("installing");
        self.fault("finish");
        self.step("reconciling");
        self.step("awaiting_protection_restore");
        self.refused(&[
            "confirm",
            &self.job,
            "protection-restored",
            "--boot",
            "2",
            "--actor",
            "op",
            "--note",
            "early",
        ]);
        self.confirm("commit-and-restore", "2");
        self.refused(&[
            "confirm",
            &self.job,
            "protection-restored",
            "--boot",
            "2",
            "--actor",
            "op",
            "--note",
            "same boot",
        ]);
    }
}

#[test]
fn lost_reply_reopens_manager_and_verifies_new_restored_boot() {
    let lab = Lab::new();
    lab.through_restore_gate();
    lab.fault("boot");
    lab.confirm("protection-restored", "3");
    lab.step("completed");
    let logs = lab.logs();
    assert_eq!(
        logs.iter().filter(|r| r["kind"] == "send_intent").count(),
        3
    ); // 2 installations + 1 reboot
    assert_eq!(
        logs.iter()
            .filter(|r| r["kind"] == "submit_unconfirmed")
            .count(),
        1
    );
    let post = logs.iter().find(|r| r["kind"] == "verified").unwrap();
    assert_eq!(post["detail"]["evidence"]["observed"]["boot"], 2);
    let restored = &logs.last().unwrap()["detail"]["evidence"];
    assert_eq!(restored["observed"]["boot"], 3);
    assert_eq!(restored["expected"], restored["observed"]["installed"]);
    assert_eq!(restored["mode_evidence"], "operator_attested");
    lab.step("completed");
    assert_eq!(lab.logs(), logs);
    assert_eq!(
        lab.ok(&["status"])["active_jobs"].as_array().unwrap().len(),
        0
    );
}

#[test]
fn updates_lost_after_restore_are_recorded_as_failure() {
    let lab = Lab::new();
    lab.through_restore_gate();
    lab.fault("restore-with-loss");
    lab.confirm("protection-restored", "3");
    lab.step("needs_attention");
    let logs = lab.logs();
    let result = &logs.last().unwrap()["detail"]["evidence"];
    assert_eq!(result["result"], "fail");
    assert_eq!(result["observed"]["installed"], serde_json::json!([]));
    assert_eq!(result["expected"].as_array().unwrap().len(), 2);
    assert_eq!(lab.ok(&["status"])["active_jobs"][0], lab.job);
}

#[test]
fn expired_mode_proof_on_another_boot_requires_another_operator_observation() {
    let lab = Lab::new();
    lab.through_restore_gate();
    lab.fault("boot");
    lab.confirm("protection-restored", "3");
    lab.fault("boot");
    lab.step("awaiting_restored_boot");
    lab.refused(&[
        "confirm",
        &lab.job,
        "protection-restored",
        "--boot",
        "3",
        "--actor",
        "op",
        "--note",
        "old observation",
    ]);
    lab.confirm("protection-restored", "4");
    lab.fault("inventory-unavailable");
    lab.step("needs_attention");
    assert_eq!(
        lab.logs().last().unwrap()["detail"]["evidence"]["result"],
        "inconclusive"
    );
}

#[test]
fn unknown_install_blocks_replay_and_another_job() {
    let lab = Lab::new();
    lab.confirm("administrator-ready", "1");
    let request = lab.step("installing")["intent"].clone();
    lab.fault("forget-receipts");
    assert_eq!(lab.step("needs_attention")["intent"], request);
    lab.refused(&["resume", &lab.job]);
    let plan = lab.ok(&["plan", "create", "--window-minutes", "5"]);
    let id = plan["plan"]["id"].as_str().unwrap();
    lab.ok(&[
        "plan",
        "approve",
        id,
        "--digest",
        plan["digest"].as_str().unwrap(),
        "--actor",
        "op",
    ]);
    lab.refused(&["run", id]);
    assert_eq!(
        lab.logs()
            .iter()
            .filter(|r| r["kind"] == "send_intent")
            .count(),
        1
    );
}

#[test]
fn pause_finishes_receipt_recovery_without_dispatching_reboot() {
    let lab = Lab::new();
    lab.confirm("administrator-ready", "1");
    lab.fault("user-present");
    assert_eq!(lab.step("reconciling")["paused"], true);
    lab.fault("user-absent");
    lab.ok(&["resume", &lab.job]);
    lab.step("installing");
    lab.ok(&["pause", &lab.job]);
    lab.fault("finish");
    assert_eq!(lab.step("reconciling")["paused"], true);
    lab.step("reconciling");
    lab.ok(&["resume", &lab.job]);
    lab.fault("user-present");
    assert_eq!(lab.step("reconciling")["paused"], true);
    assert_eq!(
        lab.logs()
            .iter()
            .filter(|r| r["kind"] == "send_intent")
            .count(),
        1
    );
}

#[test]
fn partial_application_never_reaches_restore_gate() {
    let lab = Lab::new();
    lab.confirm("administrator-ready", "1");
    lab.step("installing");
    lab.fault("finish");
    lab.step("reconciling");
    lab.step("rebooting");
    lab.fault("boot");
    lab.step("awaiting_maintenance");
    lab.confirm("administrator-ready", "2");
    lab.step("installing");
    lab.fault("fail");
    lab.step("needs_attention");
    lab.refused(&[
        "confirm",
        &lab.job,
        "commit-and-restore",
        "--boot",
        "2",
        "--actor",
        "op",
        "--note",
        "partial",
    ]);
}

#[test]
fn simultaneous_managers_dispatch_once() {
    let lab = Lab::new();
    lab.confirm("administrator-ready", "1");
    std::thread::scope(|s| {
        let one = s.spawn(|| lab.step("installing"));
        let two = s.spawn(|| lab.step("installing"));
        assert_eq!(one.join().unwrap()["intent"], two.join().unwrap()["intent"]);
    });
    assert_eq!(
        lab.logs()
            .iter()
            .filter(|r| r["kind"] == "send_intent")
            .count(),
        1
    );
}

#[test]
fn independent_daemon_recovers_after_process_termination() {
    struct Daemon(std::process::Child);
    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let lab = Lab::new();
    let daemon = Daemon(lab.command().args(["daemon", "run"]).spawn().unwrap());
    lab.confirm("administrator-ready", "1");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if lab.ok(&["show", &lab.job])["state"] == "installing" {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "daemon never dispatched"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    lab.refused(&["daemon", "run", "--once"]);
    drop(daemon);
    lab.fault("finish");
    lab.ok(&["daemon", "run", "--once"]);
    assert_eq!(lab.ok(&["show", &lab.job])["state"], "reconciling");
    assert_eq!(
        lab.logs()
            .iter()
            .filter(|r| r["kind"] == "send_intent")
            .count(),
        1
    );
}
