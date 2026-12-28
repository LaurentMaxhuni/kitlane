//! Small, separately locked maintenance policy and write-ahead job ledger.
use crate::{
    catalog::{InstallTarget, PackageManager},
    model::DeviceInfo,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{Read, Write},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_BYTES: u64 = 8 * 1024 * 1024;
// Room for the supported 512 policies, checks, update intents and retained interruptions.
pub const MAX_JOBS: usize = 2048;

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |t| t.as_secs())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramPolicy {
    pub app_id: String,
    pub winget_id: String,
    pub display_name: String,
    pub enabled: bool,
}

// A few short-lived queued requests; boxing would only add churn to the ledger code.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MaintenanceAction {
    CheckPrograms,
    UpdateProgram {
        app_id: String,
        winget_id: String,
    },
    CheckKitlane,
    /// Written only by the local UI after an explicit Install confirmation.
    InstallProgram {
        display_name: String,
        install: InstallJob,
    },
}

/// Exact package the user reviewed in the local confirmation dialog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallJob {
    /// Canonical catalog product that verification must observe afterwards.
    pub product_id: String,
    pub manager: PackageManager,
    pub package_id: String,
    /// Version shown in the confirmation dialog; installs refuse a different one.
    pub version: String,
    /// Fingerprint of the reviewed version, publisher, license, agreements and installer type.
    pub terms: String,
    /// Catalog source link shown in the confirmation dialog.
    pub source_url: String,
    /// Present only when the user ticked the per-package agreement checkbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agreements_accepted: Option<AgreementAcceptance>,
    /// WinGet installer scope shown in the dialog. Omitted for user scope, so user
    /// install jobs written before machine scope existed load and rewrite unchanged.
    #[serde(default, skip_serializing_if = "PackageScope::is_user")]
    pub scope: PackageScope,
    /// Present only when the user ticked "Allow administrator install" for a
    /// machine-scope package. Required for, and only allowed with, machine scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub administrator_approved: Option<AgreementAcceptance>,
}

/// Installer scope requested from the package manager. Only WinGet uses machine scope,
/// and only when no acceptable user-scope installer exists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageScope {
    #[default]
    User,
    Machine,
}

impl PackageScope {
    pub fn is_user(&self) -> bool {
        *self == Self::User
    }

    pub fn arg(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Machine => "machine",
        }
    }
}

/// Recorded explicit consent for one exact package version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgreementAcceptance {
    pub package_id: String,
    pub version: String,
    pub accepted_at: u64,
}

/// Versions become discrete arguments (`--version`); reject option-like text.
pub fn valid_package_version(version: &str) -> bool {
    (1..=128).contains(&version.len())
        && !version.starts_with(['-', '.'])
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+,~:".contains(&b))
}

impl InstallJob {
    pub fn validate(&self) -> Result<(), String> {
        let valid = text(&self.product_id, 256)
            && InstallTarget::valid_id(&self.package_id)
            && valid_package_version(&self.version)
            && self.terms.len() == 16
            && self.terms.bytes().all(|b| b.is_ascii_hexdigit())
            && text(&self.source_url, 2048)
            && self.source_url.starts_with("https://")
            && self
                .agreements_accepted
                .as_ref()
                .is_none_or(|accepted| self.consent_matches(accepted))
            // Machine scope exists only for WinGet and always carries its own consent;
            // user scope never carries an administrator approval.
            && match self.scope {
                PackageScope::User => self.administrator_approved.is_none(),
                PackageScope::Machine => {
                    self.manager == PackageManager::Winget
                        && self
                            .administrator_approved
                            .as_ref()
                            .is_some_and(|approved| self.consent_matches(approved))
                }
            };
        if valid {
            Ok(())
        } else {
            Err("Invalid install request".into())
        }
    }

    fn consent_matches(&self, consent: &AgreementAcceptance) -> bool {
        consent.package_id == self.package_id
            && consent.version == self.version
            && consent.accepted_at > 0
    }

    pub fn accepts_agreements(&self) -> bool {
        self.agreements_accepted.as_ref().is_some_and(|accepted| {
            accepted.package_id == self.package_id && accepted.version == self.version
        })
    }

    /// True only for a machine-scope WinGet job with recorded administrator consent.
    pub fn approves_administrator(&self) -> bool {
        self.scope == PackageScope::Machine
            && self.manager == PackageManager::Winget
            && self
                .administrator_approved
                .as_ref()
                .is_some_and(|approved| self.consent_matches(approved))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaintenanceRequest {
    pub id: String,
    pub action: MaintenanceAction,
    pub created_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    ProgramCheck,
    ProgramUpdate,
    KitlaneCheck,
    KitlaneUpdate,
    /// Explicit local install of one reviewed catalog package. Never automatic.
    ProgramInstall,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Current,
    Available,
    Succeeded,
    Deferred,
    Failed,
    Unsupported,
    Indeterminate,
    Cancelled,
}

impl JobStatus {
    pub fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Deferred)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaintenanceJob {
    pub id: String,
    pub kind: JobKind,
    pub status: JobStatus,
    pub app_id: Option<String>,
    pub winget_id: Option<String>,
    pub display_name: String,
    pub old_version: Option<String>,
    pub new_version: Option<String>,
    pub provenance: String,
    pub outcome: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub pid: Option<u32>,
    pub automatic: bool,
    /// Only for `ProgramInstall`. Omitted when absent so older files stay byte-identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<InstallJob>,
}

impl MaintenanceJob {
    /// Product identity used for de-duplication and the indeterminate-review guard.
    pub fn install_product(&self) -> Option<(&str, &str)> {
        self.install
            .as_ref()
            .map(|install| (install.product_id.as_str(), install.package_id.as_str()))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaintenanceState {
    pub schema: u32,
    pub device: Option<DeviceInfo>,
    pub programs: Vec<ProgramPolicy>,
    pub kitlane_auto_update: bool,
    pub requests: Vec<MaintenanceRequest>,
    pub jobs: Vec<MaintenanceJob>,
    pub next_check_at: u64,
    pub agent_status: String,
    #[serde(default)]
    pub accepted_alternatives: BTreeMap<String, String>,
}

impl Default for MaintenanceState {
    fn default() -> Self {
        Self {
            schema: 1,
            device: None,
            programs: vec![],
            kitlane_auto_update: false,
            requests: vec![],
            jobs: vec![],
            next_check_at: 0,
            agent_status: "Disabled".into(),
            accepted_alternatives: BTreeMap::new(),
        }
    }
}

fn text(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max && !s.chars().any(char::is_control)
}
fn uuid(s: &str) -> bool {
    uuid::Uuid::parse_str(s).is_ok_and(|id| !id.is_nil() && id.to_string() == s)
}
fn identity(app: &str, winget: &str) -> bool {
    text(app, 256)
        && !winget.starts_with(['-', '.'])
        && winget.len() <= 256
        && winget.contains('.')
        && winget
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
}

impl MaintenanceState {
    pub fn enabled(&self) -> bool {
        self.kitlane_auto_update || self.programs.iter().any(|p| p.enabled)
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != 1
            || self.programs.len() > 512
            || self.requests.len() > 64
            || self.jobs.len() > MAX_JOBS
            || self.accepted_alternatives.len() > 256
            || !text(&self.agent_status, 1024)
        {
            return Err("Invalid maintenance schema or record limits".into());
        }
        if let Some(device) = &self.device {
            device.validate().map_err(str::to_owned)?;
        }
        let mut keys = HashSet::new();
        for p in &self.programs {
            if !identity(&p.app_id, &p.winget_id)
                || !text(&p.display_name, 512)
                || !keys.insert(&p.app_id)
            {
                return Err("Invalid or duplicate program policy".into());
            }
        }
        let mut ids = HashSet::new();
        for r in &self.requests {
            if !uuid(&r.id) || !ids.insert(&r.id) {
                return Err("Invalid request ID".into());
            }
            match &r.action {
                MaintenanceAction::UpdateProgram { app_id, winget_id }
                    if !identity(app_id, winget_id) =>
                {
                    return Err("Invalid requested program identity".into());
                }
                MaintenanceAction::InstallProgram {
                    display_name,
                    install,
                } => {
                    if !text(display_name, 512) {
                        return Err("Invalid requested install name".into());
                    }
                    install.validate()?;
                }
                _ => {}
            }
        }
        ids.clear();
        for j in &self.jobs {
            if !uuid(&j.id)
                || !ids.insert(&j.id)
                || !text(&j.display_name, 512)
                || !text(&j.provenance, 1024)
                || !text(&j.outcome, 2048)
                || j.old_version.as_deref().is_some_and(|s| !text(s, 256))
                || j.new_version.as_deref().is_some_and(|s| !text(s, 256))
            {
                return Err("Invalid job metadata".into());
            }
            match j.kind {
                JobKind::ProgramCheck | JobKind::ProgramUpdate => {
                    if j.install.is_some()
                        || !j
                            .app_id
                            .as_deref()
                            .zip(j.winget_id.as_deref())
                            .is_some_and(|(a, w)| identity(a, w))
                    {
                        return Err("Invalid job identity".into());
                    }
                }
                JobKind::KitlaneCheck | JobKind::KitlaneUpdate => {
                    if j.app_id.is_some() || j.winget_id.is_some() || j.install.is_some() {
                        return Err("Invalid Kitlane job identity".into());
                    }
                }
                JobKind::ProgramInstall => {
                    // Installs are explicit only: never automatic, always a reviewed payload.
                    let Some(install) = &j.install else {
                        return Err("Install job is missing its reviewed package".into());
                    };
                    if j.automatic || j.app_id.is_some() || j.winget_id.is_some() {
                        return Err("Invalid install job identity".into());
                    }
                    install.validate()?;
                }
            }
        }
        if self
            .accepted_alternatives
            .iter()
            .any(|(k, v)| !text(k, 256) || !text(v, 256))
        {
            return Err("Invalid accepted alternative".into());
        }
        Ok(())
    }
    pub fn enqueue(&mut self, action: MaintenanceAction) -> Result<String, String> {
        if let Some(r) = self.requests.iter().find(|r| r.action == action) {
            return Ok(r.id.clone());
        }
        if self.requests.len() >= 64 {
            return Err("Maintenance request queue is full".into());
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.requests.push(MaintenanceRequest {
            id: id.clone(),
            action,
            created_at: now(),
        });
        Ok(id)
    }
    /// Newest-first activity rows: every job awaiting review plus the latest `limit`
    /// others, so interrupted work stays reviewable however much later work exists.
    pub fn activity_jobs(&self, limit: usize) -> Vec<MaintenanceJob> {
        let mut others = 0;
        self.jobs
            .iter()
            .rev()
            .filter(|job| {
                job.status == JobStatus::Indeterminate || {
                    others += 1;
                    others <= limit
                }
            })
            .cloned()
            .collect()
    }

    pub fn add_job(&mut self, job: MaintenanceJob) -> Result<(), String> {
        while self.jobs.len() >= MAX_JOBS {
            let Some(index) = self
                .jobs
                .iter()
                .position(|j| !j.status.active() && j.status != JobStatus::Indeterminate)
            else {
                return Err("Maintenance job queue is full; review interrupted jobs".into());
            };
            self.jobs.remove(index);
        }
        self.jobs.push(job);
        Ok(())
    }
}

pub struct MaintenanceStore {
    directory: PathBuf,
}
impl MaintenanceStore {
    pub fn new(directory: PathBuf) -> Self {
        Self { directory }
    }
    fn lock(&self) -> Result<File, String> {
        fs::create_dir_all(&self.directory)
            .map_err(|e| format!("Cannot create maintenance directory: {e}"))?;
        let f = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.directory.join("maintenance.lock"))
            .map_err(|e| format!("Cannot open maintenance lock: {e}"))?;
        // Std File locks are available since Rust 1.89. Dropping File releases the lock.
        f.lock()
            .map_err(|e| format!("Cannot lock maintenance state: {e}"))?;
        Ok(f)
    }
    fn read(&self) -> Result<MaintenanceState, String> {
        let file = match File::open(self.directory.join("maintenance.json")) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(MaintenanceState::default());
            }
            Err(e) => return Err(format!("Cannot read maintenance state: {e}")),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Cannot read maintenance state: {e}"))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("Maintenance state exceeds size limit; preserving file".into());
        }
        let state: MaintenanceState = serde_json::from_slice(&bytes)
            .map_err(|_| "Maintenance state is corrupt; preserving file".to_owned())?;
        state.validate()?;
        Ok(state)
    }
    pub fn load(&self) -> Result<MaintenanceState, String> {
        let _lock = self.lock()?;
        self.read()
    }
    pub fn mutate<T>(
        &self,
        mutation: impl FnOnce(&mut MaintenanceState) -> Result<T, String>,
    ) -> Result<T, String> {
        let _lock = self.lock()?;
        let mut state = self.read()?;
        let before = serde_json::to_vec(&state).map_err(|e| e.to_string())?;
        let result = mutation(&mut state)?;
        state.validate()?;
        let bytes = serde_json::to_vec(&state).map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("Maintenance state exceeds size limit".into());
        }
        if bytes == before {
            return Ok(result);
        }
        let temporary = self
            .directory
            .join(format!("maintenance-{}.tmp", uuid::Uuid::new_v4()));
        let write = (|| -> std::io::Result<()> {
            let mut f = File::create_new(&temporary)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            drop(f);
            fs::rename(&temporary, self.directory.join("maintenance.json"))?;
            #[cfg(unix)]
            File::open(&self.directory)?.sync_all()?;
            Ok(())
        })();
        if let Err(e) = write {
            let _ = fs::remove_file(&temporary);
            return Err(format!("Cannot save maintenance state: {e}"));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture(PathBuf);
    #[test]
    fn unchanged_maintenance_does_not_create_or_rewrite_state() {
        let fixture = Fixture::new();
        fixture.store().mutate(|_| Ok(())).unwrap();
        assert!(!fixture.0.join("maintenance.json").exists());
    }
    impl Fixture {
        fn new() -> Self {
            Self(
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../target")
                    .join(format!("kitlane-maintenance-test-{}", uuid::Uuid::new_v4())),
            )
        }
        fn store(&self) -> MaintenanceStore {
            MaintenanceStore::new(self.0.clone())
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn disabled_by_default_and_round_trip() {
        let f = Fixture::new();
        let s = f.store();
        assert!(!s.load().unwrap().enabled());
        s.mutate(|s| {
            s.kitlane_auto_update = true;
            s.enqueue(MaintenanceAction::CheckKitlane)?;
            Ok(())
        })
        .unwrap();
        let loaded = s.load().unwrap();
        assert!(loaded.enabled());
        assert_eq!(loaded.requests.len(), 1);
        s.mutate(|s| {
            s.enqueue(MaintenanceAction::CheckKitlane)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(s.load().unwrap().requests.len(), 1);
    }
    #[test]
    fn invalid_mutation_preserves_prior_bytes() {
        let f = Fixture::new();
        let s = f.store();
        s.mutate(|state| {
            state.agent_status = "Ready".into();
            Ok(())
        })
        .unwrap();
        let path = f.0.join("maintenance.json");
        let old = fs::read(&path).unwrap();
        assert!(
            s.mutate(|s| {
                s.schema = 2;
                Ok(())
            })
            .is_err()
        );
        assert_eq!(old, fs::read(path).unwrap());
    }
    #[test]
    fn corrupt_unknown_and_oversized_files_never_overwritten() {
        let f = Fixture::new();
        let s = f.store();
        s.mutate(|_| Ok(())).unwrap();
        let path = f.0.join("maintenance.json");
        for data in [
            b"{broken".to_vec(),
            b"{\"schema\":99}".to_vec(),
            vec![b' '; MAX_BYTES as usize + 1],
        ] {
            fs::write(&path, &data).unwrap();
            assert!(s.load().is_err());
            assert!(s.mutate(|_| Ok(())).is_err());
            assert_eq!(fs::read(&path).unwrap(), data);
        }
    }
    #[test]
    fn queue_and_identity_validation() {
        let mut s = MaintenanceState::default();
        s.enqueue(MaintenanceAction::UpdateProgram {
            app_id: "a".into(),
            winget_id: "--all".into(),
        })
        .unwrap();
        assert!(s.validate().is_err());
        s.requests.clear();
        for _ in 0..65 {
            s.requests.push(MaintenanceRequest {
                id: uuid::Uuid::new_v4().to_string(),
                action: MaintenanceAction::CheckKitlane,
                created_at: now(),
            });
        }
        assert!(s.validate().is_err());
        s.requests.clear();
        s.device = Some(DeviceInfo {
            id: "bad".into(),
            name: "name".into(),
            platform: crate::model::Platform::Windows,
            architecture: "x86_64".into(),
        });
        assert!(s.validate().is_err());
    }
    fn install_job() -> InstallJob {
        InstallJob {
            product_id: "vlc".into(),
            manager: PackageManager::Winget,
            package_id: "VideoLAN.VLC".into(),
            version: "3.0.24".into(),
            terms: "0123456789abcdef".into(),
            source_url: "https://winget.run/pkg/VideoLAN/VLC".into(),
            agreements_accepted: None,
            scope: PackageScope::User,
            administrator_approved: None,
        }
    }

    fn machine_install_job() -> InstallJob {
        InstallJob {
            scope: PackageScope::Machine,
            administrator_approved: Some(AgreementAcceptance {
                package_id: "VideoLAN.VLC".into(),
                version: "3.0.24".into(),
                accepted_at: 1_700_000_000,
            }),
            ..install_job()
        }
    }

    fn job(kind: JobKind) -> MaintenanceJob {
        MaintenanceJob {
            id: uuid::Uuid::new_v4().to_string(),
            kind,
            status: JobStatus::Queued,
            app_id: None,
            winget_id: None,
            display_name: "VLC media player".into(),
            old_version: None,
            new_version: None,
            provenance: "Explicit local install".into(),
            outcome: "Queued".into(),
            created_at: 1,
            updated_at: 1,
            pid: None,
            automatic: false,
            install: Some(install_job()),
        }
    }

    #[test]
    fn pre_install_ledger_files_load_and_rewrite_without_new_fields() {
        // Literal 0.2.0 maintenance.json shape: no install payloads anywhere.
        let old = r#"{"schema":1,"device":null,"programs":[{"app_id":"code","winget_id":"Microsoft.VisualStudioCode","display_name":"Code","enabled":true}],"kitlane_auto_update":false,"requests":[{"id":"6f9d4b8e-7c1a-4b2e-9a51-3f0c2d7e8a14","action":{"update_program":{"app_id":"code","winget_id":"Microsoft.VisualStudioCode"}},"created_at":5}],"jobs":[{"id":"0b7f8e2a-3c4d-4e5f-8a9b-1c2d3e4f5a6b","kind":"program_update","status":"indeterminate","app_id":"code","winget_id":"Microsoft.VisualStudioCode","display_name":"Code","old_version":"1.0","new_version":"1.1","provenance":"Exact WinGet ID","outcome":"Interrupted","created_at":1,"updated_at":2,"pid":7,"automatic":true}],"next_check_at":0,"agent_status":"Ready","accepted_alternatives":{}}"#;
        let state: MaintenanceState = serde_json::from_str(old).unwrap();
        state.validate().unwrap();
        assert!(state.jobs[0].install.is_none());
        assert_eq!(serde_json::to_string(&state).unwrap(), old);
        let f = Fixture::new();
        fs::create_dir_all(&f.0).unwrap();
        fs::write(f.0.join("maintenance.json"), old).unwrap();
        f.store().mutate(|_| Ok(())).unwrap();
        assert_eq!(
            fs::read_to_string(f.0.join("maintenance.json")).unwrap(),
            old
        );
    }

    #[test]
    fn user_scope_install_ledgers_from_before_machine_scope_rewrite_unchanged() {
        // Literal shape written by 1d5a176: a user-scope install job and request, no scope field.
        let old = r#"{"schema":1,"device":null,"programs":[],"kitlane_auto_update":false,"requests":[{"id":"6f9d4b8e-7c1a-4b2e-9a51-3f0c2d7e8a14","action":{"install_program":{"display_name":"VLC media player","install":{"product_id":"vlc","manager":"winget","package_id":"VideoLAN.VLC","version":"3.0.24","terms":"0123456789abcdef","source_url":"https://winget.run/pkg/VideoLAN/VLC","agreements_accepted":{"package_id":"VideoLAN.VLC","version":"3.0.24","accepted_at":1700000000}}}},"created_at":5}],"jobs":[{"id":"0b7f8e2a-3c4d-4e5f-8a9b-1c2d3e4f5a6b","kind":"program_install","status":"failed","app_id":null,"winget_id":null,"display_name":"VLC media player","old_version":null,"new_version":"3.0.24","provenance":"Explicit install","outcome":"Elevation: needs administrator","created_at":1,"updated_at":2,"pid":null,"automatic":false,"install":{"product_id":"vlc","manager":"winget","package_id":"VideoLAN.VLC","version":"3.0.24","terms":"0123456789abcdef","source_url":"https://winget.run/pkg/VideoLAN/VLC"}}],"next_check_at":0,"agent_status":"Ready","accepted_alternatives":{}}"#;
        let state: MaintenanceState = serde_json::from_str(old).unwrap();
        state.validate().unwrap();
        let install = state.jobs[0].install.as_ref().unwrap();
        assert_eq!(install.scope, PackageScope::User);
        assert!(install.administrator_approved.is_none());
        assert!(!install.approves_administrator());
        assert_eq!(serde_json::to_string(&state).unwrap(), old);
        let f = Fixture::new();
        fs::create_dir_all(&f.0).unwrap();
        fs::write(f.0.join("maintenance.json"), old).unwrap();
        f.store().mutate(|_| Ok(())).unwrap();
        assert_eq!(
            fs::read_to_string(f.0.join("maintenance.json")).unwrap(),
            old
        );
    }

    #[test]
    fn machine_scope_install_jobs_record_administrator_consent() {
        let f = Fixture::new();
        let install = machine_install_job();
        assert!(install.approves_administrator());
        let mut record = job(JobKind::ProgramInstall);
        record.install = Some(install.clone());
        f.store().mutate(|s| s.add_job(record.clone())).unwrap();
        let bytes = fs::read_to_string(f.0.join("maintenance.json")).unwrap();
        assert!(bytes.contains(r#""scope":"machine""#));
        assert!(bytes.contains(r#""administrator_approved":{"package_id":"VideoLAN.VLC""#));
        let loaded = f.store().load().unwrap();
        assert_eq!(loaded.jobs[0].install.as_ref(), Some(&install));
        // Unknown scopes and unknown consent fields are rejected.
        for tampered in [
            bytes.replacen(r#""scope":"machine""#, r#""scope":"system""#, 1),
            bytes.replacen(
                r#""accepted_at":1700000000}"#,
                r#""accepted_at":1700000000,"x":1}"#,
                1,
            ),
        ] {
            fs::write(f.0.join("maintenance.json"), tampered).unwrap();
            assert!(f.store().load().is_err());
        }
    }

    #[test]
    fn install_jobs_round_trip_with_recorded_consent() {
        let f = Fixture::new();
        let mut install = install_job();
        install.agreements_accepted = Some(AgreementAcceptance {
            package_id: install.package_id.clone(),
            version: install.version.clone(),
            accepted_at: 1_700_000_000,
        });
        assert!(install.accepts_agreements());
        let mut record = job(JobKind::ProgramInstall);
        record.install = Some(install.clone());
        f.store()
            .mutate(|s| {
                s.enqueue(MaintenanceAction::InstallProgram {
                    display_name: "VLC media player".into(),
                    install: install.clone(),
                })?;
                s.add_job(record.clone())
            })
            .unwrap();
        let loaded = f.store().load().unwrap();
        assert_eq!(loaded.jobs[0].install.as_ref(), Some(&install));
        assert_eq!(
            loaded.jobs[0].install_product(),
            Some(("vlc", "VideoLAN.VLC"))
        );
        assert!(matches!(
            &loaded.requests[0].action,
            MaintenanceAction::InstallProgram { install: requested, .. } if *requested == install
        ));
        // Unknown fields in the new payload are still rejected.
        let bytes = fs::read_to_string(f.0.join("maintenance.json")).unwrap();
        fs::write(
            f.0.join("maintenance.json"),
            bytes.replacen("\"terms\"", "\"extra\":1,\"terms\"", 1),
        )
        .unwrap();
        assert!(f.store().load().is_err());
    }

    #[test]
    fn interrupted_jobs_stay_in_activity_however_much_later_work_exists() {
        let mut s = MaintenanceState::default();
        let mut interrupted = job(JobKind::ProgramInstall);
        interrupted.status = JobStatus::Indeterminate;
        s.jobs.push(interrupted.clone());
        for _ in 0..20 {
            let mut check = job(JobKind::KitlaneCheck);
            check.install = None;
            check.status = JobStatus::Current;
            s.jobs.push(check);
        }
        let rows = s.activity_jobs(12);
        assert_eq!(rows.len(), 13);
        assert_eq!(rows.last().map(|j| &j.id), Some(&interrupted.id));
        assert_eq!(rows[0].id, s.jobs[20].id, "newest first");
        assert_eq!(MaintenanceState::default().activity_jobs(12).len(), 0);
    }

    #[test]
    fn install_job_validation_is_strict() {
        let valid = || {
            let mut s = MaintenanceState::default();
            s.jobs.push(job(JobKind::ProgramInstall));
            s
        };
        valid().validate().unwrap();
        let cases: [fn(&mut MaintenanceJob); 15] = [
            // Machine scope without, or with mismatched, administrator consent.
            |j| j.install.as_mut().unwrap().scope = PackageScope::Machine,
            |j| {
                *j.install.as_mut().unwrap() = InstallJob {
                    version: "3.0.25".into(),
                    ..machine_install_job()
                }
            },
            |j| {
                let mut install = machine_install_job();
                install.administrator_approved.as_mut().unwrap().package_id = "Other.App".into();
                *j.install.as_mut().unwrap() = install;
            },
            |j| {
                let mut install = machine_install_job();
                install.administrator_approved.as_mut().unwrap().accepted_at = 0;
                *j.install.as_mut().unwrap() = install;
            },
            // User scope never carries an administrator approval.
            |j| {
                *j.install.as_mut().unwrap() = InstallJob {
                    scope: PackageScope::User,
                    ..machine_install_job()
                }
            },
            // Machine scope is WinGet-only.
            |j| {
                *j.install.as_mut().unwrap() = InstallJob {
                    manager: PackageManager::Homebrew,
                    package_id: "vlc".into(),
                    administrator_approved: Some(AgreementAcceptance {
                        package_id: "vlc".into(),
                        version: "3.0.24".into(),
                        accepted_at: 1,
                    }),
                    ..machine_install_job()
                }
            },
            |j| j.automatic = true,
            |j| j.install = None,
            |j| j.winget_id = Some("VideoLAN.VLC".into()),
            |j| j.install.as_mut().unwrap().package_id = "--force".into(),
            |j| j.install.as_mut().unwrap().version = "-1".into(),
            |j| j.install.as_mut().unwrap().terms = "xyz".into(),
            |j| j.install.as_mut().unwrap().source_url = "http://insecure.test".into(),
            |j| {
                j.install.as_mut().unwrap().agreements_accepted = Some(AgreementAcceptance {
                    package_id: "Other.Package".into(),
                    version: "3.0.24".into(),
                    accepted_at: 1,
                })
            },
            |j| {
                j.install.as_mut().unwrap().agreements_accepted = Some(AgreementAcceptance {
                    package_id: "VideoLAN.VLC".into(),
                    version: "3.0.24".into(),
                    accepted_at: 0,
                })
            },
        ];
        for (index, case) in cases.into_iter().enumerate() {
            let mut s = valid();
            case(&mut s.jobs[0]);
            assert!(s.validate().is_err(), "case {index}");
        }
        let mut s = valid();
        s.jobs[0].install = Some(machine_install_job());
        s.validate().unwrap();
        // Other kinds never carry an install payload.
        let mut s = MaintenanceState::default();
        let mut check = job(JobKind::KitlaneCheck);
        s.jobs.push(check.clone());
        assert!(s.validate().is_err());
        check.install = None;
        s.jobs[0] = check;
        s.validate().unwrap();
        // Requests are validated too.
        let mut s = MaintenanceState::default();
        let mut install = install_job();
        install.package_id = "a b".into();
        s.enqueue(MaintenanceAction::InstallProgram {
            display_name: "VLC".into(),
            install,
        })
        .unwrap();
        assert!(s.validate().is_err());
        // Homebrew tokens without a dot are valid install identities.
        let mut s = valid();
        let payload = s.jobs[0].install.as_mut().unwrap();
        payload.manager = PackageManager::Homebrew;
        payload.package_id = "vlc".into();
        s.validate().unwrap();
    }

    #[test]
    fn concurrent_mutations_do_not_lose_writes() {
        let f = Fixture::new();
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let path = f.0.clone();
                std::thread::spawn(move || {
                    for _ in 0..10 {
                        MaintenanceStore::new(path.clone())
                            .mutate(|s| {
                                s.next_check_at += 1;
                                Ok(())
                            })
                            .unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(f.store().load().unwrap().next_check_at, 80);
    }
}
