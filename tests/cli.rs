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

#[test]
fn cancellation_waits_for_a_confirmed_local_result() {
    let lab = Lab::new();
    lab.confirm("administrator-ready", "1");
    lab.step("installing");
    let pending = lab.ok(&["cancel", &lab.job, "--actor", "operator"]);
    assert_eq!(pending["cancel_requested"], true);
    lab.step("installing");
    lab.fault("finish");
    lab.step("cancelled");
    assert_eq!(lab.ok(&["status"])["active_jobs"], serde_json::json!([]));
}

#[test]
fn failed_action_can_be_closed_after_inspection_but_a_missing_receipt_cannot() {
    for (fault, can_close) in [("fail", true), ("forget-receipts", false)] {
        let lab = Lab::new();
        lab.confirm("administrator-ready", "1");
        lab.step("installing");
        lab.fault(fault);
        lab.step("needs_attention");
        let cmd = [
            "resolve",
            &lab.job,
            "--close",
            "--boot",
            "1",
            "--actor",
            "operator",
            "--note",
            "local attempt inspected",
        ];
        if can_close {
            assert_eq!(lab.ok(&cmd)["state"], "cancelled");
        } else {
            lab.refused(&cmd);
        }
    }
}

#[test]
fn policy_plan_revocation_and_maintenance_save_gate() {
    let lab = Lab::new();
    lab.ok(&["cancel", &lab.job, "--actor", "operator"]);
    let path = lab.path.join("policy.toml");
    let text = include_str!("../policies/single-device.toml")
        .replace("# start_at =", "start_at =")
        .replace("# end_at =", "end_at =")
        .replace("2026-12-09T18:00:00+09:00", "2020-01-01T00:00:00Z")
        .replace("2026-12-09T20:00:00+09:00", "2099-01-01T00:00:00Z")
        .replace(
            "allow_maintenance_mode_updates = false",
            "allow_maintenance_mode_updates = true",
        );
    std::fs::write(&path, text).unwrap();
    let plan = lab.ok(&["plan", "create", "--policy", path.to_str().unwrap()]);
    let plan_id = plan["plan"]["id"].as_str().unwrap();
    let digest = plan["digest"].as_str().unwrap();
    let approve = [
        "plan", "approve", plan_id, "--digest", digest, "--actor", "operator",
    ];
    lab.ok(&approve);
    lab.ok(&["plan", "revoke", plan_id, "--actor", "operator"]);
    lab.refused(&["run", plan_id]);
    lab.ok(&approve);
    let job = lab.ok(&["run", plan_id])["id"].as_str().unwrap().to_owned();
    let confirm = |gate: &str| {
        lab.call(&[
            "confirm",
            &job,
            gate,
            "--boot",
            "1",
            "--actor",
            "op",
            "--note",
            "operator observation",
        ])
        .status
        .success()
    };
    assert!(confirm("maintenance-ready"));
    assert_eq!(
        lab.ok(&["step", &job])["state"],
        "awaiting_protection_restore"
    );
    assert!(!confirm("commit-and-restore"));
    assert!(confirm("saved-and-restore"));
    lab.fault("boot");
    lab.ok(&[
        "confirm",
        &job,
        "protection-restored",
        "--boot",
        "2",
        "--actor",
        "op",
        "--note",
        "display checked",
    ]);
    assert_eq!(lab.ok(&["step", &job])["state"], "completed");
    assert_eq!(lab.ok(&["verify", &job])["target_result"], "pass");
    assert_eq!(lab.ok(&["show", &job])["state"], "completed");
}

#[test]
fn cancellation_while_offline_survives_daemon_restart_without_dispatch() {
    let lab = Lab::new();
    lab.confirm("administrator-ready", "1");
    lab.fault("disconnect");
    let pending = lab.ok(&["cancel", &lab.job, "--actor", "op"]);
    assert_eq!(pending["state"], "cancelling");
    assert_eq!(pending["cancel_requested"], true);
    lab.refused(&["resume", &lab.job]);
    lab.ok(&["daemon", "run", "--once"]);
    assert_eq!(lab.ok(&["status"])["active_jobs"][0], lab.job);
    lab.fault("reconnect");
    lab.ok(&["daemon", "run", "--once"]);
    assert_eq!(lab.ok(&["show", &lab.job])["state"], "cancelled");
    assert!(lab.logs().iter().all(|e| e["kind"] != "send_intent"));
    assert_eq!(lab.ok(&["status"])["active_jobs"], serde_json::json!([]));
}

#[test]
fn cancellation_after_planned_reboot_does_not_require_reauthorizing_updates() {
    let lab = Lab::new();
    lab.confirm("administrator-ready", "1");
    lab.step("installing");
    lab.fault("finish");
    lab.step("reconciling");
    lab.step("rebooting");
    lab.fault("boot");
    lab.step("awaiting_maintenance");
    assert_eq!(
        lab.ok(&["cancel", &lab.job, "--actor", "op"])["state"],
        "cancelled"
    );
    lab.ok(&["daemon", "run", "--once"]);
    assert_eq!(
        lab.logs()
            .iter()
            .filter(|e| e["kind"] == "send_intent")
            .count(),
        2
    );
}

fn rollout() -> (Lab, String, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let lab = Lab {
        path: dir.path().join("fleet"),
        _dir: dir,
        job: String::new(),
    };
    lab.ok(&["init"]);
    lab.ok(&["device", "add-mock", "second"]);
    lab.ok(&["device", "add-mock", "third"]);
    lab.refused(&["inventory"]);
    lab.refused(&["group", "set", "lab", "mock", "mock"]);
    lab.ok(&["group", "set", "lab", "mock", "second", "third"]);
    let path = lab.path.join("policy.toml");
    let text = include_str!("../policies/single-device.toml")
        .replace("# start_at = \"2026", "start_at = \"2020")
        .replace("# end_at = \"2026", "end_at = \"2099")
        .replace("enabled = false", "enabled = true");
    std::fs::write(&path, text).unwrap();
    let plan = lab.ok(&[
        "plan",
        "create",
        "--group",
        "lab",
        "--policy",
        path.to_str().unwrap(),
    ]);
    let id = plan["id"].as_str().unwrap();
    let child = plan["members"][1]["plan"].as_str().unwrap();
    lab.refused(&["run", id]);
    lab.refused(&[
        "plan", "approve", id, "--digest", "invalid", "--actor", "admin",
    ]);
    lab.ok(&[
        "plan",
        "approve",
        id,
        "--digest",
        plan["digest"].as_str().unwrap(),
        "--actor",
        "admin",
    ]);
    lab.refused(&["run", child]);
    lab.ok(&["group", "set", "lab", "third"]);
    let run = lab.ok(&["run", id]);
    lab.refused(&["run", id]);
    let jobs = run["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["job"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(jobs.len(), 3);
    (lab, id.to_owned(), jobs)
}

#[test]
fn wave_approval_requires_restored_boot_and_preserves_device_limits() {
    let (mut lab, id, jobs) = rollout();
    let approve = ["wave", "approve", &id, "--wave", "1", "--actor", "admin"];
    lab.refused(&approve);
    lab.refused(&[
        "confirm",
        &jobs[1],
        "administrator-ready",
        "--boot",
        "1",
        "--actor",
        "op",
        "--note",
        "blocked",
    ]);
    lab.job = jobs[0].clone();
    lab.confirm("administrator-ready", "1");
    lab.step("installing");
    lab.ok(&["mock", "finish", "--device", "mock"]);
    lab.step("reconciling");
    lab.step("rebooting");
    lab.ok(&["mock", "boot", "--device", "mock"]);
    lab.step("awaiting_maintenance");
    lab.confirm("administrator-ready", "2");
    lab.step("awaiting_protection_restore");
    lab.confirm("commit-and-restore", "2");
    lab.ok(&["mock", "boot", "--device", "mock"]);
    lab.confirm("protection-restored", "3");
    lab.refused(&approve);
    lab.step("completed");
    lab.ok(&approve);
    lab.refused(&approve);
    for key in &jobs[1..] {
        lab.job = key.clone();
        lab.confirm("administrator-ready", "1");
    }
    lab.ok(&["group", "pause", &id, "--actor", "admin"]);
    lab.ok(&["daemon", "run", "--once"]);
    lab.step("reconciling");
    lab.ok(&["group", "resume", &id, "--actor", "admin"]);
    lab.ok(&["daemon", "run", "--once"]);
    let report = || lab.ok(&["report", "export", &id, "--format", "json"]);
    let progress = report();
    assert_eq!(progress["jobs"][0]["state"], "completed");
    for row in &progress["jobs"].as_array().unwrap()[1..] {
        assert_eq!(row["state"], "installing");
    }
    let backup = lab.ok(&["backup"]);
    assert!(lab.path.join(backup["file"].as_str().unwrap()).is_file());
    lab.ok(&["mock", "disconnect", "--device", "second"]);
    for name in ["second", "third"] {
        lab.ok(&["mock", "finish", "--device", name]);
    }
    lab.ok(&["daemon", "run", "--once"]);
    assert!(report()["jobs"][1]["offline_since"].is_number());
    lab.ok(&["mock", "reconnect", "--device", "second"]);
    lab.ok(&["daemon", "run", "--once"]);
    lab.ok(&["daemon", "run", "--once"]);
    let after = report();
    let rows = after["jobs"].as_array().unwrap();
    assert_eq!(rows.iter().filter(|j| j["state"] == "rebooting").count(), 1);
    assert_eq!(
        rows.iter().filter(|j| j["state"] == "reconciling").count(),
        1
    );
    let csv = lab.call(&["report", "export", &id, "--format", "csv"]);
    assert!(csv.status.success());
    assert_eq!(String::from_utf8(csv.stdout).unwrap().lines().count(), 4);
}

#[test]
fn pilot_failure_persists_group_stop_across_restart() {
    let (mut lab, id, jobs) = rollout();
    lab.job = jobs[0].clone();
    lab.confirm("administrator-ready", "1");
    lab.step("installing");
    lab.ok(&["mock", "fail", "--device", "mock"]);
    lab.ok(&["daemon", "run", "--once"]);
    lab.refused(&["wave", "approve", &id, "--wave", "1", "--actor", "admin"]);
    let report = lab.ok(&["report", "export", &id]);
    assert!(report["stopped"].is_string());
    assert_eq!(report["jobs"][0]["state"], "needs_attention");
    for row in &report["jobs"].as_array().unwrap()[1..] {
        assert_eq!(row["eligible"], false);
        assert_eq!(row["install_rounds"], 0);
    }
}

#[test]
fn overview_preserves_rollout_identity_and_reports_failure_without_transport() {
    let (mut lab, id, ids) = rollout();
    let snapshot = lab.ok(&["overview"]);
    assert_eq!(snapshot["version"], 1);
    assert_eq!(snapshot["groups"][0], "lab");
    assert_eq!(snapshot["devices"].as_array().unwrap().len(), 3);
    let records = snapshot["records"].as_array().unwrap();
    assert_eq!(records.len(), 3);
    for r in records {
        assert_eq!(r["rollout"], id);
        assert_eq!(r["group_active"], true);
        assert_eq!(r["group_complete"], false);
        assert_eq!(r["last_wave"], 1);
        assert_eq!(r["released"], 0);
        assert_eq!(r["approved_by"], "admin");
        assert_eq!(r["maintenance_allowed"], false);
        assert_eq!(r["targets"], 1);
        assert!(r.get("scan_evidence").is_none());
    }
    lab.job = ids[0].clone();
    lab.confirm("administrator-ready", "1");
    lab.step("installing");
    lab.ok(&["mock", "fail", "--device", "mock"]);
    lab.step("needs_attention");
    lab.ok(&["mock", "disconnect", "--device", "mock"]);
    let after = lab.ok(&["overview", "--offset", "100"]);
    let all = after["records"].as_array().unwrap();
    assert_eq!(all.len(), 3);
    assert!(all.iter().all(|r| r["stop"].is_string()));
    let pilot = all.iter().find(|r| r["job"] == ids[0]).unwrap();
    assert_eq!(pilot["reason"], "missing or unsuccessful runner receipt");
    assert_eq!(pilot["state"], "needs_attention");
    assert_eq!(pilot["visible"], true);
}

#[test]
fn completed_job_stays_in_overview_after_cli_restart() {
    let lab = Lab::new();
    lab.through_restore_gate();
    lab.fault("boot");
    lab.confirm("protection-restored", "3");
    lab.step("completed");
    let overview = lab.ok(&["overview"]);
    let r = &overview["records"][0];
    assert_eq!(r["job"], lab.job);
    assert_eq!(r["state"], "completed");
    assert_eq!(r["active"], false);
    assert_eq!(r["reconciled"], 2);
    assert_eq!(r["reboots"], 1);
}
