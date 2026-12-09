//! The two fixture targets have deterministic provider results and no OS side effects.
use crate::domain::{Snapshot, Target};
use anyhow::{Context, Result, ensure};
use serde::Serialize;

pub(crate) fn catalog() -> Vec<Target> {
    vec![
        Target::MockWua {
            update_id: "00000000-0000-4000-8000-000000000001".into(),
            revision: 1,
            source: "mock-wsus".into(),
        },
        Target::MockWinGet {
            package_id: "PatchKeep.Example".into(),
            version: "2.0".into(),
            source: "mock-catalog".into(),
            scope: "machine".into(),
        },
    ]
}

#[derive(Debug, Serialize)]
pub struct Scan {
    pub device: String,
    pub candidates: Vec<Target>,
}

pub(crate) fn scan(obs: Snapshot) -> Result<Scan> {
    if let Some(windows) = obs.windows {
        return Ok(Scan {
            device: obs.device,
            candidates: windows.candidates,
        });
    }
    let installed = obs.installed.context("mock inventory unavailable")?;
    Ok(Scan {
        device: obs.device,
        candidates: catalog()
            .into_iter()
            .filter(|target| !installed.contains(target))
            .collect(),
    })
}

pub(crate) fn finish_install(obs: &mut Snapshot, target: Target) -> Result<()> {
    ensure!(catalog().contains(&target), "unsupported mock target");
    let installed = obs
        .installed
        .as_mut()
        .context("mock inventory unavailable")?;
    obs.pending_reboot = Some(matches!(target, Target::MockWua { .. }));
    installed.push(target);
    Ok(())
}
