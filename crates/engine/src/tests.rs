use crate::provider::catalog;
use crate::{
    domain::{Receipt, Transport, digest, id, now},
    store, *,
};
use rusqlite::{Connection, params};
use serde_json::json;
use std::path::PathBuf;

struct Lab {
    engine: Engine,
    dir: PathBuf,
    _parent: tempfile::TempDir,
}

impl Lab {
    fn new() -> Self {
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("lab");
        Engine::init(&dir).unwrap();
        Self {
            engine: Engine::open(&dir).unwrap(),
            dir,
            _parent: parent,
        }
    }
    fn manager(&self) -> Connection {
        store::connection(&self.dir.join("manager.sqlite3"), false).unwrap()
    }
    fn runner(&self) -> Connection {
        store::connection(&self.dir.join("mock-runner.sqlite3"), false).unwrap()
    }
    fn ready(&self) -> Job {
        let plan = self.engine.create_plan(30).unwrap();
        self.engine
            .approve(&plan.plan.id, &plan.digest, "reviewer")
            .unwrap();
        let job = self.engine.run(&plan.plan.id).unwrap();
        self.engine
            .confirm(
                &job.id,
                Gate::MaintenanceReady,
                1,
                "operator",
                "administrator display",
            )
            .unwrap()
    }
    fn receipts(&self) -> i64 {
        self.runner()
            .query_one("SELECT count(*) FROM receipts", [], |r| r.get(0))
            .unwrap()
    }
    fn save_fixture(&self, job: &Job) {
        let mut conn = self.manager();
        let tx = conn.transaction().unwrap();
        store::save(&tx, job, "test_checkpoint", json!({})).unwrap();
        tx.commit().unwrap();
    }
}

#[test]
fn runner_deduplicates_and_rejects_conflicting_content_and_parallel_actions() {
    let lab = Lab::new();
    let job = lab.ready();
    let req = lab.engine.step(&job.id).unwrap().intent.unwrap();
    let target = MockTarget::at(&lab.dir);
    assert_eq!(target.submit(&req).unwrap(), Receipt::Running);
    let mut changed = req.clone();
    changed.valid_until -= 1;
    assert!(target.submit(&changed).is_err()); // Same action, different digest.
    changed.action_id = id();
    assert!(target.submit(&changed).is_err()); // Different action, target busy.
    target.change(MockChange::Finish).unwrap();
    assert_eq!(target.submit(&req).unwrap(), Receipt::Succeeded);
    assert_eq!(lab.receipts(), 1);
}

#[test]
fn validate_request_before_acceptance_even_when_manager_sends_stale_data() {
    let lab = Lab::new();
    let job = lab.ready();
    let req = lab.engine.step(&job.id).unwrap().intent.unwrap();
    // Simulate receipt storage lost before any local result, then validate new requests at the runner itself.
    let target = MockTarget::at(&lab.dir);
    target.change(MockChange::ForgetReceipts).unwrap();
    let mut invalid = req.clone();
    invalid.protocol_version = 2;
    assert!(target.submit(&invalid).is_err());
    let mut invalid = req.clone();
    invalid.device = id();
    assert!(target.submit(&invalid).is_err());
    let mut invalid = req.clone();
    invalid.plan_digest = "different".into();
    assert!(target.submit(&invalid).is_err());
    let mut invalid = req.clone();
    invalid.valid_until = now().unwrap();
    assert!(target.submit(&invalid).is_err());
    target.change(MockChange::UserPresent).unwrap();
    assert!(target.submit(&req).is_err());
    assert_eq!(lab.receipts(), 0);
}

#[test]
fn intent_and_event_roll_back_together_before_any_send() {
    let lab = Lab::new();
    let job = lab.ready();
    lab.manager()
        .execute_batch(
            "CREATE TRIGGER fail_event BEFORE INSERT ON events WHEN NEW.kind='send_intent'
        BEGIN SELECT RAISE(ABORT,'injected audit failure'); END;",
        )
        .unwrap();
    assert!(lab.engine.step(&job.id).is_err());
    assert!(lab.engine.job(&job.id).unwrap().intent.is_none());
    assert_eq!(lab.receipts(), 0);
}

#[test]
fn no_receipt_after_durable_intent_is_not_retried() {
    let lab = Lab::new();
    let job = lab.ready();
    lab.runner()
        .execute_batch(
            "CREATE TRIGGER before_receipt BEFORE INSERT ON receipts
        BEGIN SELECT RAISE(ABORT,'injected fault before acceptance'); END;",
        )
        .unwrap();
    let waiting = lab.engine.step(&job.id).unwrap();
    assert!(waiting.intent.is_some());
    lab.runner()
        .execute_batch("DROP TRIGGER before_receipt")
        .unwrap();
    assert_eq!(
        lab.engine.step(&job.id).unwrap().state,
        State::NeedsAttention
    );
    assert_eq!(lab.receipts(), 0);
}

#[test]
fn failed_manager_write_after_acceptance_recovers_existing_receipt() {
    let lab = Lab::new();
    let job = lab.ready();
    lab.manager()
        .execute_batch(
            "CREATE TRIGGER after_accept BEFORE INSERT ON events WHEN NEW.kind='runner_accepted'
        BEGIN SELECT RAISE(ABORT,'injected manager fault after acceptance'); END;",
        )
        .unwrap();
    assert!(lab.engine.step(&job.id).is_err());
    MockTarget::at(&lab.dir).change(MockChange::Finish).unwrap();
    assert_eq!(lab.engine.step(&job.id).unwrap().state, State::Reconciling);
    assert_eq!(lab.receipts(), 1);
}

#[test]
fn modified_plan_with_recomputed_hash_still_needs_its_original_approval() {
    let lab = Lab::new();
    let job = lab.ready();
    let mut plan = lab.engine.plan(&job.plan_id).unwrap().plan;
    plan.window_end += 86400;
    lab.manager()
        .execute(
            "UPDATE plans SET body=?,digest=? WHERE id=?",
            params![
                serde_json::to_string(&plan).unwrap(),
                digest(&plan).unwrap(),
                plan.id
            ],
        )
        .unwrap();
    assert!(lab.engine.step(&job.id).is_err());
    assert_eq!(lab.receipts(), 0);
}

#[test]
fn new_boot_and_expired_attestation_require_reconfirmation() {
    let lab = Lab::new();
    let mut job = lab.ready();
    job.maintenance.as_mut().unwrap().valid_until = now().unwrap();
    lab.save_fixture(&job);
    assert_eq!(
        lab.engine.step(&job.id).unwrap().state,
        State::AwaitingMaintenance
    );
    let target = MockTarget::at(&lab.dir);
    target.change(MockChange::Boot).unwrap();
    assert!(
        lab.engine
            .confirm(&job.id, Gate::MaintenanceReady, 1, "op", "stale")
            .is_err()
    );
    assert_eq!(lab.receipts(), 0);
}

#[test]
fn offline_timeout_preserves_unresolved_intent_and_device_reservation() {
    let lab = Lab::new();
    let job = lab.ready();
    let mut waiting = lab.engine.step(&job.id).unwrap();
    MockTarget::at(&lab.dir)
        .change(MockChange::Disconnect)
        .unwrap();
    waiting.offline_since = Some(now().unwrap() - 1801);
    lab.save_fixture(&waiting);
    let blocked = lab.engine.step(&job.id).unwrap();
    assert_eq!(blocked.state, State::NeedsAttention);
    assert!(blocked.intent.is_some());
    assert_eq!(lab.engine.active_jobs().unwrap(), vec![job.id]);
}

#[test]
fn wrong_or_missing_runner_preserves_manager_evidence() {
    let lab = Lab::new();
    let job = lab.ready();
    let other = Lab::new();
    std::fs::copy(
        other.dir.join("mock-runner.sqlite3"),
        lab.dir.join("mock-runner.sqlite3"),
    )
    .unwrap();
    assert!(lab.engine.inventory().is_err());
    assert_eq!(
        lab.engine.step(&job.id).unwrap().state,
        State::NeedsAttention
    );
    assert_eq!(lab.receipts(), 0);

    let lab = Lab::new();
    let job = lab.ready();
    std::fs::remove_file(lab.dir.join("mock-runner.sqlite3")).unwrap();
    assert_eq!(
        lab.engine.step(&job.id).unwrap().state,
        State::NeedsAttention
    );
    assert!(!lab.dir.join("mock-runner.sqlite3").exists());
    assert!(lab.engine.logs(&job.id).unwrap().len() >= 4);
}

#[test]
fn unauthorized_reboot_user_unknown_and_expired_window_block_new_actions() {
    let lab = Lab::new();
    let job = lab.ready();
    let req = lab.engine.step(&job.id).unwrap().intent.unwrap();
    let mut obs = lab.engine.inventory().unwrap();
    assert!(req.validate_start(&obs, req.valid_until).is_err());
    assert!(req.validate_start(&obs, req.valid_from - 1).is_err());
    obs.interactive_users = None;
    assert!(req.validate_start(&obs, req.valid_from).is_err());
    obs.interactive_users = Some(false);
    obs.pending_reboot = None;
    assert!(req.validate_start(&obs, req.valid_from).is_err());

    let lab = Lab::new();
    let job = lab.ready();
    lab.runner()
        .execute_batch(
            "UPDATE host SET body=json_set(body,'$.snapshot.pending_reboot',json('true'))",
        )
        .unwrap();
    assert_eq!(
        lab.engine.step(&job.id).unwrap().state,
        State::NeedsAttention
    );
    assert_eq!(lab.receipts(), 0);
}

#[test]
fn already_installed_targets_are_verified_without_dispatch() {
    let lab = Lab::new();
    let job = lab.ready();
    lab.runner()
        .execute(
            "UPDATE host SET body=json_set(body,'$.snapshot.installed',json(?))",
            [serde_json::to_string(&catalog()).unwrap()],
        )
        .unwrap();
    assert_eq!(
        lab.engine.step(&job.id).unwrap().state,
        State::AwaitingProtectionRestore
    );
    assert_eq!(lab.receipts(), 0);
}

#[test]
fn init_and_schema_checks_do_not_replace_existing_data() {
    let lab = Lab::new();
    assert!(Engine::init(&lab.dir).is_err());
    let job = lab.ready();
    assert_eq!(lab.engine.job(&job.id).unwrap().state, State::Reconciling);
    lab.runner()
        .execute_batch("PRAGMA user_version=99")
        .unwrap();
    assert!(lab.engine.inventory().is_err());
}

#[test]
fn planned_reboot_deadline_is_enforced_while_target_stays_online() {
    let lab = Lab::new();
    let job = lab.ready();
    lab.engine.step(&job.id).unwrap();
    MockTarget::at(&lab.dir).change(MockChange::Finish).unwrap();
    lab.engine.step(&job.id).unwrap();
    let mut reboot = lab.engine.step(&job.id).unwrap();
    assert_eq!(reboot.state, State::Rebooting);
    reboot.reboot_deadline = Some(now().unwrap() - 1);
    lab.save_fixture(&reboot);
    assert_eq!(
        lab.engine.step(&job.id).unwrap().state,
        State::NeedsAttention
    );
    assert_eq!(lab.receipts(), 2);
}

#[test]
fn status_reader_sees_committed_records_while_manager_holds_dispatch_lock() {
    let lab = Lab::new();
    let job = lab.ready();
    lab.manager()
        .execute("CREATE TABLE endpoint(body TEXT)", [])
        .unwrap();
    let history = crate::History::open_managed(&lab.dir).unwrap();
    assert_eq!(
        history.active_jobs().unwrap(),
        std::slice::from_ref(&job.id)
    );
    assert_eq!(history.job(&job.id).unwrap().state, State::Reconciling);
    let first = history.logs(&job.id, 0, 1).unwrap();
    let seq = first[0]["seq"].as_u64().unwrap();
    assert!(
        history.logs(&job.id, seq, 1).unwrap()[0]["seq"]
            .as_u64()
            .unwrap()
            > seq
    );
    assert!(history.logs(&job.id, 0, 0).is_err());
}

#[test]
fn cancelling_after_a_lost_maintenance_confirmation_revokes_the_runner_grant() {
    let lab = Lab::new();
    let rec = lab.engine.create_plan(30).unwrap();
    lab.engine
        .approve(&rec.plan.id, &rec.digest, "reviewer")
        .unwrap();
    let job = lab.engine.run(&rec.plan.id).unwrap();
    lab.manager().execute_batch("CREATE TRIGGER lose_confirm BEFORE INSERT ON events WHEN NEW.kind='maintenance_ready' BEGIN SELECT RAISE(ABORT,'simulated crash'); END").unwrap();
    assert!(
        lab.engine
            .confirm(
                &job.id,
                Gate::MaintenanceReady,
                1,
                "operator",
                "administrator"
            )
            .is_err()
    );
    let has_grant = || {
        lab.runner()
            .query_one(
                "SELECT json_type(body,'$.authorization')='object' FROM host",
                [],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
    };
    assert!(has_grant());
    lab.engine.cancel(&job.id, "operator").unwrap();
    assert!(!has_grant());
}

#[test]
fn a_lost_release_response_only_retries_revoking_the_grant() {
    let lab = Lab::new();
    let mut job = lab.ready();
    let targets = lab.engine.plan(&job.plan_id).unwrap().plan.targets;
    lab.runner()
        .execute(
            "UPDATE host SET body=json_set(body,'$.snapshot.installed',json(?))",
            [serde_json::to_string(&targets).unwrap()],
        )
        .unwrap();
    job.state = State::AwaitingProtectionRestore;
    job.verified_boot = Some(1);
    lab.save_fixture(&job);
    lab.manager().execute_batch("CREATE TRIGGER lose_release BEFORE INSERT ON events WHEN NEW.kind='restore_authorization_released' BEGIN SELECT RAISE(ABORT,'simulated crash'); END").unwrap();
    assert!(
        lab.engine
            .confirm(&job.id, Gate::CommitAndRestore, 1, "operator", "restoring")
            .is_err()
    );
    assert_eq!(
        lab.engine.job(&job.id).unwrap().state,
        State::ReleasingForRestore
    );
    lab.manager()
        .execute_batch("DROP TRIGGER lose_release")
        .unwrap();
    assert_eq!(
        lab.engine.step(&job.id).unwrap().state,
        State::AwaitingRestoredBoot
    );
    assert_eq!(lab.receipts(), 0);
}

#[test]
fn crash_after_target_revocation_preserves_the_cancellation_checkpoint() {
    let lab = Lab::new();
    let job = lab.ready();
    lab.manager().execute_batch("CREATE TRIGGER lost_cancel_ack BEFORE INSERT ON events WHEN NEW.kind='cancelled_at_checkpoint' BEGIN SELECT RAISE(ABORT,'simulated crash'); END").unwrap();
    assert!(lab.engine.cancel(&job.id, "op").is_err());
    assert_eq!(lab.engine.job(&job.id).unwrap().state, State::Cancelling);
    assert_eq!(lab.engine.active_jobs().unwrap().len(), 1);
    lab.manager()
        .execute_batch("DROP TRIGGER lost_cancel_ack")
        .unwrap();
    drop(lab.engine);
    let reopened = Engine::open(&lab.dir).unwrap();
    assert_eq!(reopened.step(&job.id).unwrap().state, State::Cancelled);
    assert!(reopened.active_jobs().unwrap().is_empty());
    assert!(
        reopened
            .logs(&job.id)
            .unwrap()
            .iter()
            .all(|e| e["kind"] != "send_intent")
    );
}

#[test]
fn offline_cancellation_timeout_resumes_only_the_pending_release() {
    let lab = Lab::new();
    let job = lab.ready();
    let target = MockTarget::at(&lab.dir);
    target.change(MockChange::Disconnect).unwrap();
    let mut job = lab.engine.cancel(&job.id, "op").unwrap();
    job.offline_since = Some(now().unwrap() - 1801);
    lab.save_fixture(&job);
    assert_eq!(
        lab.engine.step(&job.id).unwrap().state,
        State::NeedsAttention
    );
    target.change(MockChange::Reconnect).unwrap();
    assert_eq!(
        lab.engine
            .resolve(&job.id, false, 1, "op", "identity and execution inspected")
            .unwrap()
            .state,
        State::Cancelling
    );
    assert_eq!(lab.engine.step(&job.id).unwrap().state, State::Cancelled);
    assert_eq!(lab.receipts(), 0);
}

#[test]
fn local_winrm_requires_a_listener_digest_and_round_trips() {
    let mut ep = Endpoint {
        name: "pilot".into(),
        computer_name: "PC1".into(),
        host: "pc1.lab.test".into(),
        smbios_uuid: id(),
        runner_sha256: "aa".repeat(32),
        authentication: Authentication::HttpsLocal,
        certificate_sha256: None,
    };
    assert!(ep.validate().is_err());
    ep.certificate_sha256 = Some("bb".repeat(20));
    assert!(ep.validate().is_err());
    ep.certificate_sha256 = Some("bb".repeat(32));
    ep.validate().unwrap();
    let value = serde_json::to_value(&ep).unwrap();
    assert_eq!(value["authentication"], "https_local");
    serde_json::from_value::<Endpoint>(value)
        .unwrap()
        .validate()
        .unwrap();
}

#[test]
fn fleet_migrates_existing_registration_and_rejects_aliases() {
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("manager");
    let first = Engine::init(&dir).unwrap();
    let db = store::connection(&dir.join("manager.sqlite3"), false).unwrap();
    db.execute_batch("CREATE TABLE endpoint(singleton INTEGER PRIMARY KEY,body TEXT NOT NULL)")
        .unwrap();
    let mut ep = Endpoint {
        name: "pilot".into(),
        computer_name: "PC1".into(),
        host: "pc1.lab.test".into(),
        smbios_uuid: id(),
        runner_sha256: "aa".repeat(32),
        authentication: Authentication::Kerberos,
        certificate_sha256: None,
    };
    db.execute(
        "INSERT INTO endpoint VALUES(1,?)",
        [serde_json::to_string(&ep).unwrap()],
    )
    .unwrap();
    let f = Fleet::open(&dir, true).unwrap();
    assert_eq!(f.devices().unwrap()[0]["device"], first);
    ep.name = "next".into();
    ep.host = "pc2.lab.test".into();
    ep.computer_name = "PC2".into();
    assert!(f.register("next", Some(&ep)).is_err());
    ep.smbios_uuid = id();
    let second = f.register("next", Some(&ep)).unwrap();
    assert_ne!(first, second);
    assert!(Engine::open_managed(&dir).is_err());
    assert_eq!(f.engine(Some("next")).unwrap().device, second);
    assert!(Fleet::open(&dir, false).is_err());
}

#[test]
fn concurrent_sends_obey_device_and_download_slots_and_restore_from_backup() {
    for (max_devices, max_downloads) in [(2, 4), (4, 2)] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("lab");
        Engine::init(&dir).unwrap();
        let f = Fleet::open(&dir, false).unwrap();
        let mut devices = vec!["mock".to_owned()];
        for i in 1..8 {
            devices.push(f.register(&format!("node{i}"), None).unwrap());
        }
        f.set_group("all", &devices).unwrap();
        let mut p = Policy::parse(include_str!("../../../policies/fleet.toml")).unwrap();
        p.execution.pilot_devices = Some(8);
        p.execution.max_parallel_devices = Some(max_devices);
        p.execution.max_parallel_downloads = Some(max_downloads);
        p.maintenance_window.start_at = Some("2020-01-01T00:00:00Z".into());
        p.maintenance_window.end_at = Some("2099-01-01T00:00:00Z".into());
        p.windows_update.enabled = true;
        let plan = f.create("all", p).unwrap();
        let key = plan["id"].as_str().unwrap();
        f.approval(key, plan["digest"].as_str(), "op").unwrap();
        f.run(key, "op").unwrap();
        let ids = f.active_jobs().unwrap();
        for job in &ids {
            f.for_job(job)
                .unwrap()
                .confirm(job, Gate::MaintenanceReady, 1, "op", "checked")
                .unwrap();
        }
        std::thread::scope(|scope| {
            for job in &ids {
                scope.spawn(|| {
                    Fleet::open(&dir, false)
                        .unwrap()
                        .for_job(job)
                        .unwrap()
                        .step(job)
                        .unwrap()
                });
            }
        });
        let report = f.report(key).unwrap();
        let rows = report["jobs"].as_array().unwrap();
        assert_eq!(
            rows.iter().filter(|j| j["state"] == "installing").count(),
            2
        );
        let backup = f.backup().unwrap();
        let restored = tmp.path().join("recovered");
        std::fs::create_dir(&restored).unwrap();
        std::fs::copy(
            dir.join(backup["file"].as_str().unwrap()),
            restored.join("manager.sqlite3"),
        )
        .unwrap();
        assert_eq!(
            Fleet::open(&restored, false).unwrap().report(key).unwrap(),
            report
        );
        let job = rows.iter().find(|j| j["state"] == "installing").unwrap();
        f.mock(job["device"].as_str())
            .unwrap()
            .change(MockChange::Fail)
            .unwrap();
        let failed = job["job"].as_str().unwrap();
        f.for_job(failed).unwrap().step(failed).unwrap();
        assert!(f.show(key).unwrap()["stopped"].is_string());
        assert_eq!(
            f.for_job(failed).unwrap().job(failed).unwrap().state,
            State::NeedsAttention
        );
    }
}

#[test]
fn progress_retention_keeps_active_and_audit_events() {
    let lab = Lab::new();
    let job = lab.ready();
    let db = lab.manager();
    store::event(
        &db,
        &job.plan_id,
        Some(&job.id),
        "runner_progress",
        json!({}),
    )
    .unwrap();
    db.execute("UPDATE events SET utc=1", []).unwrap();
    let f = Fleet::open(&lab.dir, false).unwrap();
    assert_eq!(
        f.archive_progress(90, "op").unwrap()["archived_progress_events"],
        0
    );
    lab.engine.cancel(&job.id, "op").unwrap();
    let result = f.archive_progress(90, "op").unwrap();
    assert_eq!(result["archived_progress_events"], 1);
    let copy = store::connection(&lab.dir.join(result["file"].as_str().unwrap()), false).unwrap();
    assert!(
        store::logs(&copy, &job)
            .unwrap()
            .iter()
            .any(|v| v["kind"] == "runner_progress")
    );
    let logs = lab.engine.logs(&job.id).unwrap();
    assert!(logs.iter().any(|v| v["kind"] == "approved"));
    assert!(!logs.iter().any(|v| v["kind"] == "runner_progress"));
}

#[test]
fn normal_wave_stops_at_failure_threshold_and_holds_next_wave() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("lab");
    Engine::init(&dir).unwrap();
    let f = Fleet::open(&dir, false).unwrap();
    let mut devices = vec!["mock".to_owned()];
    for i in 1..5 {
        devices.push(f.register(&format!("node{i}"), None).unwrap());
    }
    f.set_group("all", &devices).unwrap();
    let mut p = Policy::parse(include_str!("../../../policies/fleet.toml")).unwrap();
    p.maintenance_window.start_at = Some("2020-01-01T00:00:00Z".into());
    p.maintenance_window.end_at = Some("2099-01-01T00:00:00Z".into());
    let plan = f.create("all", p).unwrap();
    let key = plan["id"].as_str().unwrap();
    f.approval(key, plan["digest"].as_str(), "op").unwrap();
    f.run(key, "op").unwrap();
    let ids = f.active_jobs().unwrap();
    let pilot = &ids[0];
    let engine = f.for_job(pilot).unwrap();
    engine
        .confirm(pilot, Gate::MaintenanceReady, 1, "op", "checked")
        .unwrap();
    engine.step(pilot).unwrap();
    engine
        .confirm(pilot, Gate::CommitAndRestore, 1, "op", "checked")
        .unwrap();
    f.mock(Some("mock"))
        .unwrap()
        .change(MockChange::Boot)
        .unwrap();
    engine
        .confirm(pilot, Gate::ProtectionRestored, 2, "op", "checked")
        .unwrap();
    engine.step(pilot).unwrap();
    f.control(key, Some(1), false, "op").unwrap();
    for (n, job) in ids.iter().enumerate().take(3).skip(1) {
        let other = f.for_job(job).unwrap();
        other
            .confirm(job, Gate::MaintenanceReady, 1, "op", "checked")
            .unwrap();
        f.mock(Some(&devices[n]))
            .unwrap()
            .change(MockChange::InventoryUnavailable)
            .unwrap();
        assert_eq!(other.step(job).unwrap().state, State::NeedsAttention);
        assert_eq!(f.show(key).unwrap()["stopped"].is_string(), n == 2);
    }
    assert!(f.control(key, None, false, "op").is_err());
    assert!(f.control(key, Some(2), false, "op").is_err());
    assert!(
        f.for_job(&ids[3])
            .unwrap()
            .confirm(&ids[3], Gate::MaintenanceReady, 1, "op", "checked")
            .is_err()
    );
    assert_eq!(f.report(key).unwrap()["jobs"][4]["wave"], 2);
}
