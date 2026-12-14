//! Update policy. Unknown or unsupported options fail closed.
use crate::{Snapshot, Target};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub installers: Vec<crate::Installer>,
    pub name: String,
    pub maintenance_window: Window,
    pub execution: Limits,
    pub windows_update: WindowsUpdate,
    #[serde(default)]
    pub applications: Applications,
    #[serde(default)]
    pub recovery: Recovery,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub start_at: Option<String>,
    pub end_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_parallel_devices: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_parallel_downloads: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_parallel_reboots: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pilot_devices: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave_size: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_threshold: Option<u32>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_download_attempts: Option<u32>,
    pub max_reboots_per_job: u32,
    pub max_update_rounds: u32,
    pub reconnect_timeout_seconds: u32,
    pub minimum_free_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowsUpdate {
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recovery {
    #[serde(default)]
    pub allow_maintenance_mode_updates: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Applications {
    #[serde(default)]
    pub packages: Vec<Package>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub id: String,
    pub source: String,
    pub target: String,
}

pub(crate) fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
}

impl Policy {
    pub fn parse(input: &str) -> Result<Self> {
        ensure!(input.len() <= 65536, "policy exceeds 64 KiB");
        let p: Self = toml::from_str(input).context("invalid policy")?;
        p.validate()?;
        Ok(p)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == 1 && identifier(&self.name),
            "unknown policy version or invalid name"
        );
        crate::installer::validate(&self.installers)?;
        ensure!(
            !self.installers.iter().any(|d| self
                .applications
                .packages
                .iter()
                .any(|p| p.id.eq_ignore_ascii_case(&d.id))),
            "multiple providers for one application"
        );
        let limits = &self.execution;
        ensure!(
            [
                limits.max_parallel_devices,
                limits.max_parallel_downloads,
                limits.max_parallel_reboots,
                limits.pilot_devices,
                limits.wave_size,
                limits.failure_threshold
            ]
            .into_iter()
            .flatten()
            .all(|n| (1..=256).contains(&n))
                && (1..=5).contains(&limits.max_download_attempts.unwrap_or(1))
                && limits.max_reboots_per_job <= 20
                && (1..=100).contains(&limits.max_update_rounds)
                && (1..=86400).contains(&limits.reconnect_timeout_seconds)
                && limits.minimum_free_bytes > 0,
            "invalid execution limits"
        );
        ensure!(self.applications.packages.len() <= 64, "too many packages");
        for (n, p) in self.applications.packages.iter().enumerate() {
            ensure!(
                identifier(&p.id)
                    && identifier(&p.source)
                    && (p.target == "latest-at-plan" || identifier(&p.target)),
                "invalid package rule"
            );
            ensure!(
                !self.applications.packages[..n]
                    .iter()
                    .any(|other| other.id.eq_ignore_ascii_case(&p.id)),
                "duplicate package ID"
            );
        }
        if self.maintenance_window.start_at.is_some() || self.maintenance_window.end_at.is_some() {
            self.window()?;
        }
        Ok(())
    }

    pub fn window(&self) -> Result<(i64, i64)> {
        let parse = |s: &Option<String>| -> Result<i64> {
            Ok(OffsetDateTime::parse(
                s.as_ref()
                    .context("set both maintenance window timestamps")?,
                &Rfc3339,
            )?
            .unix_timestamp())
        };
        let start = parse(&self.maintenance_window.start_at)?;
        let end = parse(&self.maintenance_window.end_at)?;
        ensure!(start < end, "maintenance window must end after it starts");
        Ok((start, end))
    }

    pub(crate) fn permits(&self, t: &Target) -> bool {
        match t {
            Target::Installer { definition } => self.installers.contains(definition),
            Target::Wua { .. } | Target::MockWua { .. } => self.windows_update.enabled,
            Target::WinGet {
                package_id,
                source,
                version,
                scope,
            }
            | Target::MockWinGet {
                package_id,
                source,
                version,
                scope,
            } => {
                scope == "machine"
                    && self.applications.packages.iter().any(|p| {
                        p.id == *package_id
                            && p.source == *source
                            && (p.target == "latest-at-plan" || p.target == *version)
                    })
            }
        }
    }

    pub(crate) fn offered(&self, candidates: &[Target]) -> Vec<Target> {
        let mut targets = Vec::new();
        let mut packages = std::collections::HashSet::new();
        for target in candidates.iter().filter(|t| self.permits(t)) {
            // WinGet returns versions in catalog order, newest first. Exact pins were filtered above.
            if let Target::WinGet { package_id, .. } | Target::MockWinGet { package_id, .. } =
                target
                && !packages.insert(package_id)
            {
                continue;
            }
            if !targets.contains(target) {
                targets.push(target.clone());
            }
        }
        targets
    }

    pub(crate) fn resolve(&self, obs: &Snapshot, candidates: &[Target]) -> Result<Vec<Target>> {
        let mut targets = self.offered(candidates);
        let installed = obs.installed.as_ref().context("inventory unavailable")?;
        for definition in &self.installers {
            let target = Target::Installer {
                definition: Box::new(definition.clone()),
            };
            if !targets.contains(&target) {
                ensure!(
                    installed.contains(&target),
                    "installer not offered or definition mismatch: {}",
                    definition.id
                );
                targets.push(target);
            }
        }
        for app in &self.applications.packages {
            let matches = |t: &&Target| match t {
                Target::WinGet { package_id, .. } | Target::MockWinGet { package_id, .. } => {
                    *package_id == app.id && self.permits(t)
                }
                _ => false,
            };
            let mut found = targets.iter().filter(matches);
            if found.next().is_some() {
                ensure!(
                    found.next().is_none(),
                    "ambiguous target version for {}",
                    app.id
                );
            } else {
                // Only an explicit version can be inferred from inventory alone.
                let t = installed
                    .iter()
                    .find(matches)
                    .filter(|_| app.target != "latest-at-plan")
                    .with_context(|| {
                        format!(
                            "{}: exact source/scope/version could not be resolved",
                            app.id
                        )
                    })?;
                targets.push(t.clone());
            }
        }
        Ok(targets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Policy {
        Policy::parse(include_str!("../../../policies/single-device.toml")).unwrap()
    }
    fn app(v: &str) -> Target {
        Target::WinGet {
            package_id: "Example.App".into(),
            scope: "machine".into(),
            version: v.into(),
            source: "test".into(),
        }
    }
    #[test]
    fn strict_schema_closed_window_and_unambiguous_scope() {
        let text = include_str!("../../../policies/single-device.toml");
        assert!(sample().window().is_err());
        assert!(
            Policy::parse(&text.replace("enabled = false", "enabled = false\nupgrade_all=true"))
                .is_err()
        );
        let mut policy = sample();
        policy.maintenance_window.start_at = Some("2026-01-01T09:00:00+09:00".into());
        assert!(policy.validate().is_err());
        policy.maintenance_window.end_at = Some("2026-01-01T00:20:00Z".into());
        let (a, b) = policy.window().unwrap();
        assert_eq!(b - a, 1200);
        policy.execution.max_update_rounds = 0;
        assert!(policy.validate().is_err());
    }
    #[test]
    fn select_exact_source_and_pin_latest_using_catalog_order() {
        let mut policy = sample();
        policy.applications.packages = vec![Package {
            id: "Example.App".into(),
            source: "test".into(),
            target: "latest-at-plan".into(),
        }];
        let candidates = vec![app("10.0"), app("2.0")];
        assert_eq!(policy.offered(&candidates), vec![app("10.0")]);
        policy.applications.packages[0].target = "2.0".into();
        assert_eq!(policy.offered(&candidates), vec![app("2.0")]);
        policy.applications.packages[0].source = "other".into();
        assert!(policy.offered(&candidates).is_empty());
    }
}
