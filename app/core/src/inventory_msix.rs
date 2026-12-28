//! Read-only current-user MSIX (Microsoft Store and sideloaded) inventory.
//!
//! Windows enumerates registered packages through the documented
//! `Windows.Management.Deployment.PackageManager` query API. Nothing is
//! launched, installed, repaired, provisioned or registered. Package metadata
//! is observation, not verified product identity.
#[cfg(any(windows, test))]
use crate::model::{InstallScope, InstalledApp, InventorySource};

/// Upper bound on queried packages; typical user profiles register a few hundred.
#[cfg(windows)]
const MAX_PACKAGES: usize = 5_000;

/// Metadata read from one registered package. Pure data, so filters are
/// testable on every platform.
#[cfg(any(windows, test))]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Record {
    pub family: String,
    pub name: String,
    pub publisher: String,
    pub version: Option<String>,
    pub framework: bool,
    pub resource: bool,
    pub bundle: bool,
    pub stub: bool,
    /// `SignatureKind::System`: an operating-system component.
    pub system: bool,
    /// Start-menu/app-list entries. Zero means not user-facing.
    pub app_entries: u32,
}

#[cfg(any(windows, test))]
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Outcome {
    pub apps: Vec<InstalledApp>,
    /// Malformed metadata skipped (never silently dropped).
    pub malformed: usize,
}

#[cfg(any(windows, test))]
fn clean(value: &str, max: usize) -> Option<String> {
    let value = value.trim();
    // Unresolved resource references are not display metadata.
    (!value.is_empty()
        && value.len() <= max
        && !value.chars().any(char::is_control)
        && !value
            .get(..12)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("ms-resource:")))
    .then(|| value.to_owned())
}

/// Keep user-facing main packages only: frameworks, resource packages,
/// bundles, stubs, OS-signed components and packages without app-list
/// entries are skipped. One record per package family.
#[cfg(any(windows, test))]
pub(crate) fn applications(records: Vec<Record>) -> Outcome {
    let mut outcome = Outcome::default();
    let mut families = std::collections::HashSet::new();
    for record in records {
        if record.framework
            || record.resource
            || record.bundle
            || record.stub
            || record.system
            || record.app_entries == 0
        {
            continue;
        }
        let (Some(name), true) = (
            clean(&record.name, 512),
            crate::catalog::valid_package_family(&record.family),
        ) else {
            outcome.malformed += 1;
            continue;
        };
        let family_key = record.family.to_ascii_lowercase();
        if !families.insert(family_key.clone()) {
            continue;
        }
        let identity = format!("kitlane:windows-msix:{family_key}");
        outcome.apps.push(InstalledApp {
            id: uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, identity.as_bytes()).to_string(),
            name,
            publisher: clean(&record.publisher, 512),
            version: record.version.as_deref().and_then(|v| clean(v, 128)),
            // Packages are registered per user; staging location is not reported.
            scope: InstallScope::User,
            source: InventorySource::WindowsMsix,
            native_id: Some(record.family),
            origin: None,
        });
    }
    outcome
}

#[cfg(windows)]
pub(crate) fn scan() -> Result<Outcome, String> {
    use windows::{
        ApplicationModel::PackageSignatureKind,
        Management::Deployment::{PackageManager, PackageTypes},
        core::HSTRING,
    };
    let failed = |_| "Current-user MSIX packages could not be queried".to_owned();
    let manager = PackageManager::new().map_err(failed)?;
    // An empty security identifier selects the current user; no elevation.
    let packages = manager
        .FindPackagesByUserSecurityIdWithPackageTypes(&HSTRING::new(), PackageTypes::Main)
        .map_err(failed)?;
    let mut records = Vec::new();
    let mut malformed = 0;
    for package in packages {
        if records.len() + malformed >= MAX_PACKAGES {
            return Err("Current-user MSIX packages exceeded the scan limit".into());
        }
        let record = (|| -> windows::core::Result<Record> {
            let id = package.Id()?;
            let version = id.Version()?;
            Ok(Record {
                family: id.FamilyName()?.to_string_lossy(),
                name: package.DisplayName()?.to_string_lossy(),
                publisher: package
                    .PublisherDisplayName()
                    .map(|v| v.to_string_lossy())
                    .unwrap_or_default(),
                version: Some(format!(
                    "{}.{}.{}.{}",
                    version.Major, version.Minor, version.Build, version.Revision
                )),
                framework: package.IsFramework()?,
                resource: package.IsResourcePackage()?,
                bundle: package.IsBundle()?,
                stub: package.IsStub().unwrap_or(false),
                system: package.SignatureKind()? == PackageSignatureKind::System,
                app_entries: package.GetAppListEntries()?.Size()?,
            })
        })();
        match record {
            Ok(record) => records.push(record),
            Err(_) => malformed += 1,
        }
    }
    let mut outcome = applications(records);
    outcome.malformed += malformed;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(family: &str) -> Record {
        Record {
            family: family.into(),
            name: "Windows Terminal".into(),
            publisher: "Microsoft Corporation".into(),
            version: Some("1.23.1.0".into()),
            app_entries: 1,
            ..Record::default()
        }
    }

    #[test]
    fn keeps_user_facing_packages_with_family_names_as_native_ids() {
        let outcome = applications(vec![record("Microsoft.WindowsTerminal_8wekyb3d8bbwe")]);
        assert_eq!(outcome.malformed, 0);
        let app = &outcome.apps[0];
        assert_eq!(app.source, InventorySource::WindowsMsix);
        assert_eq!(
            app.native_id.as_deref(),
            Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe")
        );
        assert_eq!(app.publisher.as_deref(), Some("Microsoft Corporation"));
        assert_eq!(app.version.as_deref(), Some("1.23.1.0"));
        assert_eq!(app.scope, InstallScope::User);
        // IDs are opaque, stable across versions and case of the family name.
        let mut upgraded = record("microsoft.windowsterminal_8wekyb3d8bbwe");
        upgraded.version = Some("1.24.0.0".into());
        assert_eq!(applications(vec![upgraded]).apps[0].id, app.id);
        assert!(uuid::Uuid::parse_str(&app.id).is_ok());
    }

    #[test]
    fn skips_frameworks_resources_system_components_and_hidden_packages() {
        let family = "Vendor.Example_abcdefghjk123";
        for mutate in [
            |r: &mut Record| r.framework = true,
            |r: &mut Record| r.resource = true,
            |r: &mut Record| r.bundle = true,
            |r: &mut Record| r.stub = true,
            |r: &mut Record| r.system = true,
            |r: &mut Record| r.app_entries = 0,
        ] {
            let mut skipped = record(family);
            mutate(&mut skipped);
            assert_eq!(applications(vec![skipped]), Outcome::default());
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "read-only local MSIX query; run explicitly on Windows"]
    fn reads_current_user_packages_from_a_worker_thread() {
        // The GUI scans on a background worker without explicit COM setup.
        let outcome = std::thread::spawn(scan)
            .join()
            .unwrap()
            .expect("current-user MSIX query");
        assert!(
            outcome
                .apps
                .iter()
                .all(|app| app.source == InventorySource::WindowsMsix && app.native_id.is_some())
        );
        println!(
            "Read-only MSIX inventory: {} user-facing packages, {} skipped as malformed",
            outcome.apps.len(),
            outcome.malformed
        );
    }

    #[test]
    fn malformed_metadata_is_counted_and_duplicates_collapse() {
        let mut unresolved = record("Vendor.Example_abcdefghjk123");
        unresolved.name = "ms-resource:AppName".into();
        let mut control = record("Vendor.Other_abcdefghjk123");
        control.name = "Bad\nName".into();
        let bad_family = record("not a family");
        let outcome = applications(vec![unresolved, control, bad_family]);
        assert!(outcome.apps.is_empty());
        assert_eq!(outcome.malformed, 3);
        let mut no_publisher = record("Vendor.Example_abcdefghjk123");
        no_publisher.publisher = "ms-resource:Publisher".into();
        no_publisher.version = None;
        let outcome = applications(vec![no_publisher.clone(), no_publisher]);
        assert_eq!(outcome.apps.len(), 1);
        assert_eq!(outcome.apps[0].publisher, None);
        assert_eq!(outcome.apps[0].version, None);
    }
}
