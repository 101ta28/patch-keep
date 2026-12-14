//! Trusted definitions are pinned independently on the manager and the target.
use crate::{policy::identifier, windows::guid};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Installer {
    pub schema_version: u32,
    pub id: String,
    pub provider: String,
    pub installer_type: String,
    pub version: String,
    pub detect: Detection,
    pub artifact: Artifact,
    pub install: Install,
    pub verify: Verify,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Detection {
    method: String,
    product_code: Option<String>,
    uninstall_key: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    url: String,
    sha256: String,
    require_valid_authenticode: bool,
    expected_publisher: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    arguments: Vec<String>,
    success_codes: Vec<i32>,
    reboot_codes: Vec<i32>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verify {
    method: String,
}

impl Installer {
    fn validate(&self) -> Result<()> {
        let a = &self.artifact;
        let i = &self.install;
        ensure!(
            self.schema_version == 1
                && self.provider == "installer"
                && identifier(&self.id)
                && self.verify.method == "installed_version"
                && (2..=4).contains(&self.version.split('.').count())
                && self.version.split('.').all(|s| !s.is_empty()
                    && s.bytes().all(|b| b.is_ascii_digit())
                    && s.parse::<i32>().is_ok()),
            "invalid installer ID, version or verification"
        );
        let host = a
            .url
            .strip_prefix("https://")
            .and_then(|s| s.split_once('/'))
            .map(|(host, _)| host)
            .unwrap_or_default()
            .to_ascii_lowercase();
        ensure!(
            host.contains('.')
                && ![
                    "example",
                    "invalid",
                    "localhost",
                    "test",
                    "example.com",
                    "example.org",
                    "example.net"
                ]
                .iter()
                .any(|v| host == *v || host.ends_with(&format!(".{v}")))
                && host
                    .split('.')
                    .all(|s| !s.is_empty()
                        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                && a.url.len() <= 2048
                && a.url
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b":/.-_+".contains(&b))
                && !a.url.contains("/../")
                && a.url
                    .to_ascii_lowercase()
                    .ends_with(&format!(".{}", self.installer_type))
                && a.sha256.len() == 64
                && a.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                && !a.sha256.bytes().all(|b| b == a.sha256.as_bytes()[0])
                && a.require_valid_authenticode
                && a.expected_publisher.starts_with("CN=")
                && a.expected_publisher.len() > 3
                && !a.expected_publisher.contains("REPLACE-WITH")
                && !a.expected_publisher.chars().any(char::is_control),
            "untrusted artifact definition"
        );
        ensure!(
            !i.success_codes.is_empty()
                && i.success_codes.len() <= 16
                && i.reboot_codes.len() <= 16,
            "invalid installer exit codes"
        );
        let d = &self.detect;
        match self.installer_type.as_str() {
            "msi" => ensure!(
                d.method == "msi_product_code"
                    && d.uninstall_key.is_none()
                    && d.product_code
                        .as_deref()
                        .and_then(|s| s.strip_prefix('{')?.strip_suffix('}'))
                        .is_some_and(guid)
                    && i.arguments == ["/qn", "/norestart"]
                    && i.success_codes.contains(&0)
                    && i.success_codes.iter().all(|v| matches!(v, 0 | 3010))
                    && i.reboot_codes.contains(&3010)
                    && i.reboot_codes.iter().all(|v| matches!(v, 3010 | 1641)),
                "invalid MSI detection, flags or exit codes"
            ),
            "exe" => ensure!(
                d.method == "uninstall_key"
                    && d.product_code.is_none()
                    && d.uninstall_key
                        .as_deref()
                        .is_some_and(|k| !k.trim().is_empty()
                            && k.len() <= 200
                            && k.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"{} -_.".contains(&b))
                            && !matches!(k.trim(), "." | ".."))
                    && i.arguments.len() == 2
                    && matches!(
                        i.arguments[0].as_str(),
                        "/quiet" | "/silent" | "/verysilent" | "/S" | "-silent"
                    )
                    && matches!(i.arguments[1].as_str(), "/norestart" | "-norestart")
                    && i.reboot_codes.iter().all(|n| i.success_codes.contains(n)),
                "unsupported EXE detection, flags or exit codes"
            ),
            _ => anyhow::bail!("unsupported installer type"),
        }
        Ok(())
    }
}
pub(crate) fn validate(defs: &[Installer]) -> Result<()> {
    ensure!(defs.len() <= 32, "too many installers");
    for (index, d) in defs.iter().enumerate() {
        d.validate()?;
        ensure!(
            !defs[..index]
                .iter()
                .any(|p| p.id.eq_ignore_ascii_case(&d.id) || p.detect == d.detect),
            "duplicate installer"
        );
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::{Policy, Target};
    fn policy() -> String {
        format!(
            "{}\n{}",
            include_str!("../../../policies/fleet.toml"),
            include_str!("../../../packages/installer.example.toml")
        )
    }
    pub(crate) fn reviewed() -> String {
        policy()
            .replace(
                "REPLACE-WITH-PRODUCT-GUID",
                "69896a46-2e7b-40ee-bb37-3e045c9ae7bd",
            )
            .replace("vendor.example", "downloads.vendor.tld")
            .replace("REPLACE-WITH-SHA256", &"ab".repeat(32))
            .replace("REPLACE-WITH-FULL-SUBJECT", "CN=Vendor")
    }
    #[test]
    fn exact_artifact_pins_and_rejection_of_unreviewed_definitions() {
        assert!(Policy::parse(&policy()).is_err());
        let input = reviewed();
        let p = Policy::parse(&input).unwrap();
        let mut definition = Box::new(p.installers[0].clone());
        let target = Target::Installer {
            definition: definition.clone(),
        };
        assert!(p.permits(&target));
        assert_eq!(
            serde_json::from_value::<Target>(serde_json::to_value(&target).unwrap()).unwrap(),
            target
        );
        definition.artifact.sha256 = "ef".repeat(32);
        assert!(!p.permits(&Target::Installer { definition }));
        for (before, after) in [
            ("https:", "http:"),
            ("downloads.", "user@downloads."),
            ("product.msi", "../product.msi"),
            ("product.msi", "product.msi?secret=x"),
            ("= true", "= false"),
            ("/qn", "/i evil"),
            ("max_parallel_devices = 3", "max_parallel_devices = 0"),
            ("CN=Vendor", ""),
            ("installer_type = \"msi\"", "installer_type = \"cmd\""),
        ] {
            assert!(
                Policy::parse(&input.replace(before, after)).is_err(),
                "{after}"
            );
        }
    }
    #[test]
    fn exe_requires_explicit_silent_and_reboot_suppression_switches() {
        let exe = reviewed()
            .replace("\"msi\"", "\"exe\"")
            .replace("product.msi", "product.exe")
            .replace("msi_product_code", "uninstall_key")
            .replace("product_code =", "uninstall_key =")
            .replace("/qn", "/quiet")
            .replace("3010, 1641", "3010");
        Policy::parse(&exe).unwrap();
        assert!(Policy::parse(&exe.replace("/norestart", "/restart")).is_err());
        assert!(Policy::parse(&exe.replace("/quiet", "/quiet & cmd")).is_err());
    }
}
