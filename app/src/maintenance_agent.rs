//! Independent per-user update coordinator. No redb connection or UI lifetime dependency.
use crate::self_update::{self, CheckResult, StagedUpdate};
use kitlane_core::{
    installs::{self, InstallOutcome, RunningInstall},
    maintenance::{
        self, InstallJob, JobKind, JobStatus, MaintenanceAction, MaintenanceJob, MaintenanceState,
        MaintenanceStore, ProgramPolicy,
    },
    model::DeviceInfo,
    program_updates::{self, ProgramUpdateOutcome, ProgramUpdateRequest, RunningProgramUpdate},
};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::Duration,
};

pub fn state_dir() -> Result<PathBuf, String> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME")
        .map(|path| PathBuf::from(path).join("Library/Application Support"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/state")));
    let base = base.ok_or("Local application data directory is unavailable")?;
    if !base.is_absolute() {
        return Err("Local application data directory must be absolute".into());
    }
    Ok(base.join("Kitlane"))
}
pub fn load() -> Result<MaintenanceState, String> {
    MaintenanceStore::new(state_dir()?).load()
}
pub fn mutate<T>(f: impl FnOnce(&mut MaintenanceState) -> Result<T, String>) -> Result<T, String> {
    MaintenanceStore::new(state_dir()?).mutate(f)
}
pub fn enqueue(action: MaintenanceAction) -> Result<String, String> {
    let id = mutate(|s| s.enqueue(action))?;
    ensure_running()?;
    Ok(id)
}
fn lock_file(dir: &Path, name: &str) -> Result<File, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(name))
        .map_err(|e| e.to_string())
}
/// Retain this shared lock for the entire UI lifetime, including multiple UI windows.
pub fn hold_ui_lock() -> Result<File, String> {
    let file = lock_file(&state_dir()?, "kitlane-ui.lock")?;
    file.lock_shared()
        .map_err(|e| format!("Cannot lock Kitlane UI lifetime: {e}"))?;
    Ok(file)
}
fn sibling_agent() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    kitlane_core::agent::sibling(&exe)
}
/// Login start and scheduled policies exist only on Windows; tests use this, not `cfg!`, so a
/// local run with it set to `false` exercises the macOS/Linux behaviour.
const AUTOMATIC_POLICIES: bool = cfg!(windows);
/// Login start and automatic policies are Windows-only. On macOS and Linux the agent runs
/// only on demand for explicit requests and exits once they finish.
fn automatic(s: &MaintenanceState) -> bool {
    AUTOMATIC_POLICIES && s.enabled()
}
fn explicit_work(s: &MaintenanceState) -> bool {
    !s.requests.is_empty() || s.jobs.iter().any(|j| j.status.active())
}
/// Runs inside `MaintenanceStore::mutate`, so the idle decision and the release of the agent
/// lock happen under the state lock. A request queued concurrently is either seen here, or is
/// followed by an `ensure_running` launch that finds the agent lock free. Without this, a
/// request could land between the idle check and process exit and stay queued until some
/// later, unexpected start.
fn stop_if_idle(s: &mut MaintenanceState, agent_lock: &File) -> Result<bool, String> {
    if automatic(s) || explicit_work(s) {
        return Ok(false);
    }
    agent_lock
        .unlock()
        .map_err(|e| format!("Cannot release agent lock: {e}"))?;
    s.agent_status = if AUTOMATIC_POLICIES {
        "Disabled; background agent stopped"
    } else {
        "Requested work finished; background agent stopped"
    }
    .into();
    Ok(true)
}
#[cfg(windows)]
fn configure_startup(enabled: bool, agent: Option<&Path>) -> Result<(), String> {
    use winreg::{
        RegKey,
        enums::{HKEY_CURRENT_USER, KEY_SET_VALUE},
    };
    let root = RegKey::predef(HKEY_CURRENT_USER);
    if !enabled {
        let key = match root.open_subkey_with_flags(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
            KEY_SET_VALUE,
        ) {
            Ok(k) => k,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        return match key.delete_value("KitlaneMaintenance") {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        };
    }
    let path = agent
        .ok_or("Background agent path is unavailable")?
        .to_str()
        .ok_or("Background agent path is not valid Unicode")?;
    if path.contains(['"', '\r', '\n']) {
        return Err("Invalid background agent path".into());
    }
    let (key, _) = root
        .create_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Run")
        .map_err(|e| e.to_string())?;
    key.set_value("KitlaneMaintenance", &format!("\"{path}\" --background"))
        .map_err(|e| e.to_string())
}
#[cfg(not(windows))]
fn configure_startup(enabled: bool, _: Option<&Path>) -> Result<(), String> {
    if enabled {
        Err("Automatic startup is unsupported on this platform".into())
    } else {
        Ok(())
    }
}
pub fn ensure_running() -> Result<(), String> {
    let state = load()?;
    let agent = sibling_agent();
    if let Err(e) = configure_startup(automatic(&state), agent.as_deref().ok()) {
        mutate(|s| {
            s.agent_status = format!("Startup registration unavailable: {e}");
            Ok(())
        })?;
        return Err(e);
    }
    if !automatic(&state) && !explicit_work(&state) {
        return Ok(());
    }
    kitlane_core::agent::spawn(&agent?)
}
/// What the background agent is doing now, rather than what it last wrote down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AgentHealth {
    pub running: bool,
    /// The user turned off Kitlane's entry in Windows startup settings.
    pub startup_disabled: bool,
}
pub fn health() -> AgentHealth {
    AgentHealth {
        running: state_dir().is_ok_and(|dir| agent_running(&dir)),
        startup_disabled: startup_disabled(),
    }
}
#[cfg(windows)]
fn startup_disabled() -> bool {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run")
        .and_then(|key| key.get_raw_value("KitlaneMaintenance"))
        .is_ok_and(|value| startup_entry_disabled(&value.bytes))
}
#[cfg(not(windows))]
fn startup_disabled() -> bool {
    false
}
fn agent_running(dir: &Path) -> bool {
    lock_file(dir, "kitlane-agent.lock")
        .is_ok_and(|file| matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}
fn acquire_agent_lock(dir: &Path) -> Result<Option<File>, String> {
    let daemon = lock_file(dir, "kitlane-agent.lock")?;
    // The UI probes this lock briefly to show status; only a lasting holder is another agent.
    for _ in 0..10 {
        match daemon.try_lock() {
            Ok(()) => return Ok(Some(daemon)),
            Err(std::fs::TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("Cannot acquire agent lock: {e}")),
        }
    }
    Ok(None)
}
/// Windows stores an odd first byte when the user disables a startup entry.
fn startup_entry_disabled(value: &[u8]) -> bool {
    value.first().is_some_and(|flag| flag & 1 == 1)
}
/// Opening a release build restarts automatic updates; debug builds never do.
fn starts_on_launch(s: &MaintenanceState, release: bool) -> bool {
    release && automatic(s)
}
pub fn start_on_launch() -> Result<(), String> {
    if starts_on_launch(&load()?, !cfg!(debug_assertions)) {
        ensure_running()?;
    }
    Ok(())
}
pub fn describe(s: &MaintenanceState, health: AgentHealth) -> String {
    status_text(automatic(s), &s.agent_status, health)
}
fn status_text(automatic: bool, last_status: &str, health: AgentHealth) -> String {
    const STARTUP: &str = "Kitlane is turned off in Windows startup settings, so updates only run after you open Kitlane. Turn it on in Windows Settings, Apps, Startup.";
    if !automatic && !health.running {
        return "Off".into();
    }
    let mut text = if health.running {
        "Running".to_owned()
    } else if ["Agent stopped:", "Startup"]
        .iter()
        .any(|problem| last_status.starts_with(problem))
    {
        format!("Not running. {last_status}")
    } else {
        "Not running. Reopen Kitlane to start it.".into()
    };
    if automatic && health.startup_disabled {
        text = format!("{}. {STARTUP}", text.trim_end_matches('.'));
    }
    text
}
fn clean(value: impl AsRef<str>, max: usize) -> String {
    let result: String = value
        .as_ref()
        .chars()
        .filter(|c| !c.is_control())
        .take(max / 4)
        .collect();
    if result.trim().is_empty() {
        "No details supplied".into()
    } else {
        result
    }
}
fn make_job(kind: JobKind, policy: Option<&ProgramPolicy>, automatic: bool) -> MaintenanceJob {
    MaintenanceJob {
        id: kitlane_core::new_device_id(),
        kind,
        status: JobStatus::Queued,
        app_id: policy.map(|p| p.app_id.clone()),
        winget_id: policy.map(|p| p.winget_id.clone()),
        display_name: policy.map_or_else(|| "Kitlane".into(), |p| p.display_name.clone()),
        old_version: None,
        new_version: None,
        provenance: match kind {
            JobKind::ProgramCheck | JobKind::ProgramUpdate => {
                "Exact WinGet ID; validated official winget source"
            }
            _ => "Signed Kitlane release manifest; pinned release trust root",
        }
        .into(),
        outcome: "Queued".into(),
        created_at: maintenance::now(),
        updated_at: maintenance::now(),
        pid: None,
        automatic,
        install: None,
    }
}
/// Install jobs come only from an explicit local confirmation; never automatic.
fn make_install_job(display_name: &str, install: InstallJob) -> MaintenanceJob {
    MaintenanceJob {
        id: kitlane_core::new_device_id(),
        kind: JobKind::ProgramInstall,
        status: JobStatus::Queued,
        app_id: None,
        winget_id: None,
        display_name: clean(display_name, 512),
        old_version: None,
        new_version: Some(install.version.clone()),
        provenance: format!(
            "Explicit install confirmed on this computer; exact {} package {} from the catalog{}{}",
            install.manager.label(),
            install.package_id,
            if install.accepts_agreements() {
                "; package agreements accepted by the user"
            } else {
                ""
            },
            if install.approves_administrator() {
                "; machine-wide install for all users, administrator approval allowed by the user"
            } else {
                ""
            }
        ),
        outcome: "Queued".into(),
        created_at: maintenance::now(),
        updated_at: maintenance::now(),
        pid: None,
        automatic: false,
        install: Some(install),
    }
}
fn same_target(a: &MaintenanceJob, b: &MaintenanceJob) -> bool {
    a.kind == b.kind
        && a.app_id == b.app_id
        && a.winget_id == b.winget_id
        && a.install_product() == b.install_product()
}
fn permitted(s: &MaintenanceState, j: &MaintenanceJob) -> bool {
    match j.kind {
        JobKind::ProgramInstall => !j.automatic && j.install.is_some(),
        JobKind::ProgramUpdate => s.programs.iter().any(|p| {
            p.enabled
                && j.app_id.as_deref() == Some(p.app_id.as_str())
                && j.winget_id.as_deref() == Some(p.winget_id.as_str())
                && j.display_name == p.display_name
        }),
        JobKind::KitlaneUpdate => s.kitlane_auto_update,
        _ => {
            !j.automatic
                || match j.kind {
                    JobKind::ProgramCheck => s.programs.iter().any(|p| {
                        p.enabled
                            && j.app_id.as_deref() == Some(p.app_id.as_str())
                            && j.winget_id.as_deref() == Some(p.winget_id.as_str())
                    }),
                    _ => s.kitlane_auto_update,
                }
        }
    }
}
fn add_unique(s: &mut MaintenanceState, job: MaintenanceJob) -> Result<(), String> {
    if !s
        .jobs
        .iter()
        .any(|j| j.status.active() && same_target(j, &job))
    {
        s.add_job(job)?;
    }
    Ok(())
}
fn uncertain(s: &MaintenanceState, j: &MaintenanceJob) -> bool {
    s.jobs
        .iter()
        .any(|prior| prior.status == JobStatus::Indeterminate && same_target(prior, j))
}
fn schedule(s: &mut MaintenanceState) -> Result<(), String> {
    while let Some(request) = s.requests.first().cloned() {
        match request.action {
            MaintenanceAction::CheckPrograms => {
                for p in s.programs.clone() {
                    add_unique(s, make_job(JobKind::ProgramCheck, Some(&p), false))?;
                }
            }
            MaintenanceAction::UpdateProgram { app_id, winget_id } => {
                // Read-only discovery saves exact old/target versions before any installer intent.
                if let Some(p) = s
                    .programs
                    .iter()
                    .find(|p| p.enabled && p.app_id == app_id && p.winget_id == winget_id)
                    .cloned()
                {
                    add_unique(s, make_job(JobKind::ProgramCheck, Some(&p), false))?;
                } else {
                    s.agent_status =
                        "Requested program update requires an exact enabled program policy".into();
                }
            }
            MaintenanceAction::CheckKitlane => {
                add_unique(s, make_job(JobKind::KitlaneCheck, None, false))?
            }
            MaintenanceAction::InstallProgram {
                display_name,
                install,
            } => add_unique(s, make_install_job(&display_name, install))?,
        }
        s.requests.remove(0);
    }
    let now = maintenance::now();
    if automatic(s) && now >= s.next_check_at {
        for p in s.programs.clone().into_iter().filter(|p| p.enabled) {
            add_unique(s, make_job(JobKind::ProgramCheck, Some(&p), true))?;
        }
        if s.kitlane_auto_update {
            add_unique(s, make_job(JobKind::KitlaneCheck, None, true))?;
        }
        let jitter = std::process::id() as u64 % 901;
        s.next_check_at = now.saturating_add(6 * 60 * 60 + jitter);
    }
    Ok(())
}
fn set_job(
    store: &MaintenanceStore,
    id: &str,
    status: JobStatus,
    outcome: impl AsRef<str>,
) -> Result<(), String> {
    store.mutate(|s| {
        let j = s
            .jobs
            .iter_mut()
            .find(|j| j.id == id)
            .ok_or("Maintenance job disappeared")?;
        j.status = status;
        j.outcome = clean(outcome, 2048);
        j.updated_at = maintenance::now();
        Ok(())
    })
}
fn request(j: &MaintenanceJob) -> Result<ProgramUpdateRequest, String> {
    Ok(ProgramUpdateRequest {
        app_id: j.app_id.clone().ok_or("Missing program app ID")?,
        winget_id: j.winget_id.clone().ok_or("Missing program package ID")?,
    })
}
fn program_finished(
    store: &MaintenanceStore,
    id: &str,
    result: ProgramUpdateOutcome,
) -> Result<(), String> {
    store.mutate(|s| {
        let index = s
            .jobs
            .iter()
            .position(|j| j.id == id)
            .ok_or("Maintenance job disappeared")?;
        let j = &mut s.jobs[index];
        let mut updated_identity = None;
        match result {
            ProgramUpdateOutcome::Available {
                old_version,
                new_version,
            } => {
                j.status = JobStatus::Available;
                j.old_version = Some(clean(old_version, 256));
                j.new_version = Some(clean(new_version, 256));
                j.outcome = "Exact package update available".into();
            }
            ProgramUpdateOutcome::Updated {
                old_version,
                new_version,
                app_id,
                display_name,
            } => {
                updated_identity = Some((app_id, display_name));
                j.status = JobStatus::Succeeded;
                j.old_version = Some(clean(old_version, 256));
                j.new_version = Some(clean(new_version, 256));
                j.outcome = "Upgrade finished and inventory verified".into();
            }
            ProgramUpdateOutcome::NoUpdate { version } => {
                j.status = JobStatus::Current;
                j.old_version = Some(clean(version, 256));
                j.outcome = "No verified update available".into();
            }
            ProgramUpdateOutcome::NeedsUserAction { reason, detail } => {
                j.status = if j.kind == JobKind::ProgramUpdate && j.pid.is_some() {
                    JobStatus::Indeterminate
                } else {
                    JobStatus::Failed
                };
                j.outcome = clean(format!("{reason:?}: {detail}"), 2048);
            }
            ProgramUpdateOutcome::Unsupported => {
                j.status = JobStatus::Unsupported;
                j.outcome = "Program updates are unsupported on this platform".into();
            }
        }
        j.updated_at = maintenance::now();
        let completed = j.clone();
        if let Some((app_id, display_name)) = updated_identity {
            for policy in &mut s.programs {
                if completed.app_id.as_deref() == Some(policy.app_id.as_str())
                    && completed.winget_id.as_deref() == Some(policy.winget_id.as_str())
                {
                    policy.app_id = app_id.clone();
                    policy.display_name = display_name.clone();
                }
            }
        }
        if completed.kind == JobKind::ProgramCheck
            && completed.status == JobStatus::Available
            && let Some(p) = s
                .programs
                .iter()
                .find(|p| {
                    p.enabled
                        && completed.app_id.as_deref() == Some(p.app_id.as_str())
                        && completed.winget_id.as_deref() == Some(p.winget_id.as_str())
                        && completed.display_name == p.display_name
                })
                .cloned()
        {
            let mut update = make_job(JobKind::ProgramUpdate, Some(&p), true);
            update.old_version = completed.old_version;
            update.new_version = completed.new_version;
            if !uncertain(s, &update) {
                add_unique(s, update)?;
            }
        }
        Ok(())
    })
}
fn install_finished(
    store: &MaintenanceStore,
    id: &str,
    result: InstallOutcome,
) -> Result<(), String> {
    store.mutate(|s| {
        let j = s
            .jobs
            .iter_mut()
            .find(|j| j.id == id)
            .ok_or("Maintenance job disappeared")?;
        match result {
            InstallOutcome::Installed {
                display_name,
                version,
                ..
            } => {
                j.status = JobStatus::Succeeded;
                if let Some(version) = version {
                    j.new_version = Some(clean(version, 256));
                }
                j.outcome = clean(
                    format!("Installed and verified: {display_name} now appears in inventory as the same catalog product"),
                    2048,
                );
            }
            InstallOutcome::AlreadyInstalled { display_name } => {
                j.status = JobStatus::Current;
                j.outcome = clean(
                    format!("Already installed as {display_name}; no installer ran"),
                    2048,
                );
            }
            InstallOutcome::NeedsUserAction { reason, detail } => {
                // Once an installer process existed, completion is uncertain: review first.
                j.status = if j.pid.is_some() {
                    JobStatus::Indeterminate
                } else {
                    JobStatus::Failed
                };
                j.outcome = clean(format!("{reason:?}: {detail}"), 2048);
            }
            // Distinct terminal outcome: a fresh scan already showed nothing installed,
            // so it neither blocks a later explicit attempt nor is ever retried.
            InstallOutcome::AdministratorDeclined { detail } => {
                j.status = JobStatus::Cancelled;
                j.outcome = clean(format!("Administrator approval declined: {detail}"), 2048);
            }
            InstallOutcome::Unsupported => {
                j.status = JobStatus::Unsupported;
                j.outcome = "Installs are unsupported on this platform".into();
            }
        }
        j.updated_at = maintenance::now();
        Ok(())
    })
}
enum Installer {
    Update(Box<RunningProgramUpdate>),
    Install(RunningInstall),
}
enum WorkerResult {
    ProgramChecked(ProgramUpdateOutcome),
    ProgramStarted(Result<RunningProgramUpdate, ProgramUpdateOutcome>),
    ProgramPolled(RunningProgramUpdate, Option<ProgramUpdateOutcome>),
    KitlaneChecked(Result<CheckResult, String>),
    KitlaneStaged(Result<StagedUpdate, String>),
    InstallStarted(Result<RunningInstall, InstallOutcome>),
    InstallPolled(RunningInstall, Option<InstallOutcome>),
}
struct Worker {
    id: String,
    receiver: Receiver<WorkerResult>,
}
fn launch_worker(dir: PathBuf, job: MaintenanceJob, device: Option<DeviceInfo>) -> Worker {
    let (sender, receiver) = mpsc::channel();
    let id = job.id.clone();
    thread::spawn(move || {
        let result = match job.kind {
            JobKind::ProgramCheck | JobKind::ProgramUpdate => {
                let failure = |detail: String| ProgramUpdateOutcome::NeedsUserAction {
                    reason: program_updates::ProgramUpdateReason::InvalidRequest,
                    detail,
                };
                match device.zip(request(&job).ok()) {
                    Some((device, request)) => {
                        if job.kind == JobKind::ProgramCheck {
                            WorkerResult::ProgramChecked(program_updates::check_program_update(
                                device, &request,
                            ))
                        } else {
                            WorkerResult::ProgramStarted(match job.old_version.as_deref().zip(job.new_version.as_deref()) {
                            Some((old,new))=>program_updates::start_program_update_exact(device,&request,old,new),
                            None=>Err(failure("Exact old and target versions must be durably recorded before installation".into())),
                        })
                        }
                    }
                    None => WorkerResult::ProgramChecked(failure(
                        "Validated device identity is required".into(),
                    )),
                }
            }
            JobKind::ProgramInstall => {
                WorkerResult::InstallStarted(match device.zip(job.install.as_ref()) {
                    Some((device, install)) => installs::start_install(device, install),
                    None => Err(InstallOutcome::NeedsUserAction {
                        reason: program_updates::ProgramUpdateReason::InvalidRequest,
                        detail: "Validated device identity and reviewed package are required"
                            .into(),
                    }),
                })
            }
            JobKind::KitlaneCheck => WorkerResult::KitlaneChecked(self_update::check(&dir)),
            JobKind::KitlaneUpdate => WorkerResult::KitlaneStaged(match self_update::check(&dir) {
                Ok(CheckResult::Available(update)) => self_update::stage(&update, &dir),
                Ok(_) => Err("Kitlane update is no longer available or configured".into()),
                Err(e) => Err(e),
            }),
        };
        let _ = sender.send(result);
    });
    Worker { id, receiver }
}
/// Interrupted installers are never replayed. Inventory observations aid manual review only.
fn reconcile(store: &MaintenanceStore) -> Result<(), String> {
    let state = store.load()?;
    let interrupted: Vec<_> = state
        .jobs
        .iter()
        .filter(|j| j.status == JobStatus::Running)
        .cloned()
        .collect();
    let observed = if interrupted
        .iter()
        .any(|j| matches!(j.kind, JobKind::ProgramUpdate | JobKind::ProgramInstall))
    {
        state
            .device
            .clone()
            .and_then(|d| kitlane_core::inventory::scan(d).ok())
    } else {
        None
    };
    store.mutate(|s|{
        for old in interrupted {
            let Some(j)=s.jobs.iter_mut().find(|j|j.id==old.id)else{continue};
            if matches!(j.kind,JobKind::ProgramCheck|JobKind::KitlaneCheck) {j.status=JobStatus::Queued;j.outcome="Restarted interrupted read-only check".into();}
            else if j.kind==JobKind::KitlaneUpdate && j.new_version.as_deref()==Some(env!("CARGO_PKG_VERSION")) {j.status=JobStatus::Succeeded;j.outcome="Installed Kitlane version matches the signed update target after restart".into();}
            else if j.kind==JobKind::ProgramInstall {j.status=JobStatus::Indeterminate;j.outcome=clean(install_interruption(observed.as_ref(),j),2048);}
            else {j.status=JobStatus::Indeterminate;j.outcome=clean(if let Some(app)=observed.as_ref().and_then(|snapshot|snapshot.apps.iter().find(|a|Some(&a.id)==j.app_id.as_ref())) {format!("Interrupted update; observed version {}. Review installer state before requesting another update.",app.version.as_deref().unwrap_or("unknown"))} else {"Interrupted update; completion is unknown. Review installer state before requesting another update.".into()},2048);}
            j.updated_at=maintenance::now();
        }
        Ok(())
    })
}
/// Observation aids manual review only; an interrupted install is never replayed.
fn install_interruption(
    observed: Option<&kitlane_core::model::InventorySnapshot>,
    j: &MaintenanceJob,
) -> String {
    let product = j.install.as_ref().map(|i| i.product_id.as_str());
    let seen = observed.zip(product).and_then(|(snapshot, product)| {
        let catalog = kitlane_core::catalog::Catalog::bundled().ok()?;
        snapshot.apps.iter().find(|app| {
            matches!(catalog.match_app(app), kitlane_core::catalog::MatchOutcome::Matched(p) if p.id == product)
        })
    });
    match seen {
        Some(app) => format!(
            "Interrupted install; {} now appears in inventory but completion was not verified. Review it before installing again.",
            app.name
        ),
        None => "Interrupted install; completion is unknown. Check for a running installer before installing again.".into(),
    }
}
pub fn run() -> Result<(), String> {
    let dir = state_dir()?;
    let Some(daemon) = acquire_agent_lock(&dir)? else {
        return Ok(());
    };
    let store = MaintenanceStore::new(dir.clone());
    reconcile(&store)?;
    let mut worker: Option<Worker> = None;
    let mut installer: Option<(String, Installer)> = None;
    let mut staged: Option<(String, StagedUpdate)> = None;
    let mut previous_enabled = None;
    loop {
        let state = store.load()?;
        if previous_enabled != Some(automatic(&state)) {
            let startup = configure_startup(automatic(&state), sibling_agent().ok().as_deref());
            store.mutate(|s| {
                s.agent_status = match startup {
                    Ok(()) => "Background agent ready".into(),
                    Err(e) => clean(format!("Startup unavailable: {e}"), 1024),
                };
                Ok(())
            })?;
            previous_enabled = Some(automatic(&state));
        }
        if let Some(active) = worker.as_ref() {
            match active.receiver.try_recv() {
                Ok(result) => {
                    let id = active.id.clone();
                    worker = None;
                    match result {
                        WorkerResult::ProgramChecked(outcome) => {
                            program_finished(&store, &id, outcome)?
                        }
                        WorkerResult::ProgramStarted(Ok(running)) => {
                            store.mutate(|s| {
                                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == id) {
                                    j.pid = Some(running.pid());
                                    j.outcome =
                                        "Installer running; policy changes apply to future jobs"
                                            .into();
                                }
                                Ok(())
                            })?;
                            installer = Some((id, Installer::Update(Box::new(running))));
                        }
                        WorkerResult::ProgramStarted(Err(outcome)) => {
                            program_finished(&store, &id, outcome)?
                        }
                        WorkerResult::ProgramPolled(_running, Some(outcome)) => {
                            program_finished(&store, &id, outcome)?;
                        }
                        WorkerResult::ProgramPolled(running, None) => {
                            installer = Some((id, Installer::Update(Box::new(running))));
                        }
                        WorkerResult::InstallStarted(Ok(running)) => {
                            store.mutate(|s| {
                                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == id) {
                                    j.pid = Some(running.pid());
                                    j.outcome = "Installer running; Kitlane never stops it".into();
                                }
                                Ok(())
                            })?;
                            installer = Some((id, Installer::Install(running)));
                        }
                        WorkerResult::InstallStarted(Err(outcome))
                        | WorkerResult::InstallPolled(_, Some(outcome)) => {
                            install_finished(&store, &id, outcome)?
                        }
                        WorkerResult::InstallPolled(running, None) => {
                            installer = Some((id, Installer::Install(running)));
                        }
                        WorkerResult::KitlaneChecked(result) => store.mutate(|s| {
                            let j = s
                                .jobs
                                .iter_mut()
                                .find(|j| j.id == id)
                                .ok_or("Maintenance job disappeared")?;
                            j.old_version = Some(env!("CARGO_PKG_VERSION").into());
                            j.updated_at = maintenance::now();
                            match result {
                                Ok(CheckResult::Available(update)) => {
                                    j.status = JobStatus::Available;
                                    j.new_version = Some(update.version().into());
                                    j.outcome = "Signed release update available".into();
                                }
                                Ok(CheckResult::Current) => {
                                    j.status = JobStatus::Current;
                                    j.outcome = "Kitlane is current".into();
                                }
                                Ok(CheckResult::NotConfigured(reason))
                                | Ok(CheckResult::Unsupported(reason)) => {
                                    j.status = JobStatus::Unsupported;
                                    j.outcome = clean(reason, 2048);
                                }
                                Err(e) => {
                                    j.status = JobStatus::Failed;
                                    j.outcome = clean(e, 2048);
                                }
                            }
                            let completed = j.clone();
                            if completed.status == JobStatus::Available && s.kitlane_auto_update {
                                let mut update = make_job(JobKind::KitlaneUpdate, None, true);
                                update.old_version = completed.old_version;
                                update.new_version = completed.new_version;
                                if !uncertain(s, &update) {
                                    add_unique(s, update)?;
                                }
                            }
                            Ok(())
                        })?,
                        WorkerResult::KitlaneStaged(Ok(update)) => {
                            store.mutate(|s|{let j=s.jobs.iter_mut().find(|j|j.id==id).ok_or("Maintenance job disappeared")?;j.new_version=Some(update.version().into());j.status=JobStatus::Deferred;j.updated_at=maintenance::now();j.outcome="Verified installer staged; waiting for Kitlane windows to close".into();Ok(())})?;
                            staged = Some((id, update));
                        }
                        WorkerResult::KitlaneStaged(Err(e)) => {
                            set_job(&store, &id, JobStatus::Failed, e)?
                        }
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    let id = active.id.clone();
                    worker = None;
                    set_job(
                        &store,
                        &id,
                        JobStatus::Indeterminate,
                        "Maintenance worker ended unexpectedly; review before retry",
                    )?;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if worker.is_none()
            && let Some((id, running)) = installer.take()
        {
            // Exit verification can scan inventory; keep it off the coordinator loop too.
            let (sender, receiver) = mpsc::channel();
            thread::spawn(move || {
                let result = match running {
                    Installer::Update(mut running) => {
                        let outcome = running.poll();
                        WorkerResult::ProgramPolled(*running, outcome)
                    }
                    Installer::Install(mut running) => {
                        let outcome = running.poll();
                        WorkerResult::InstallPolled(running, outcome)
                    }
                };
                let _ = sender.send(result);
            });
            worker = Some(Worker { id, receiver });
        }
        if let Some((id, update)) = staged.as_ref() {
            let current = store.load()?;
            if !current.kitlane_auto_update {
                let id = id.clone();
                staged = None;
                set_job(
                    &store,
                    &id,
                    JobStatus::Cancelled,
                    "Kitlane automatic updates disabled before installation",
                )?;
            } else {
                let ui = lock_file(&dir, "kitlane-ui.lock")?;
                match ui.try_lock() {
                    Ok(()) => {
                        let id = id.clone();
                        // Persist intent before invoking the installer. Exit releases our executable.
                        let permitted = store.mutate(|s| {
                            if !s.kitlane_auto_update {
                                return Ok(false);
                            }
                            let j = s
                                .jobs
                                .iter_mut()
                                .find(|j| j.id == id)
                                .ok_or("Maintenance job disappeared")?;
                            j.status = JobStatus::Running;
                            j.outcome = "Launching verified Kitlane installer".into();
                            j.updated_at = maintenance::now();
                            Ok(true)
                        })?;
                        if permitted {
                            match self_update::install(update) {
                                Ok(pid) => {
                                    store.mutate(|s| {
                                        if let Some(j) = s.jobs.iter_mut().find(|j| j.id == id) {
                                            j.pid = Some(pid);
                                            j.outcome =
                                                "Installer launched; agent exiting for replacement"
                                                    .into();
                                        }
                                        Ok(())
                                    })?;
                                    return Ok(());
                                }
                                Err(e) => {
                                    staged = None;
                                    set_job(&store, &id, JobStatus::Failed, e)?;
                                }
                            }
                        }
                    }
                    Err(std::fs::TryLockError::WouldBlock) => {}
                    Err(e) => return Err(format!("Cannot determine UI lifetime: {e}")),
                }
            }
        }
        if worker.is_none() && installer.is_none() && staged.is_none() {
            let next=store.mutate(|s|{
                schedule(s)?;
                let Some(index)=s.jobs.iter().position(|j|matches!(j.status,JobStatus::Queued|JobStatus::Deferred))else{return Ok(None)};
                if !permitted(s,&s.jobs[index]) || (matches!(s.jobs[index].kind,JobKind::ProgramUpdate|JobKind::KitlaneUpdate|JobKind::ProgramInstall) && uncertain(s,&s.jobs[index])) {let j=&mut s.jobs[index];j.status=JobStatus::Cancelled;j.updated_at=maintenance::now();j.outcome="Policy disabled, identity changed, or interrupted installer requires manual review".into();return Ok(None);}
                let j=&mut s.jobs[index];j.status=JobStatus::Running;j.updated_at=maintenance::now();j.outcome="Worker started; intent saved before external operation".into();
                Ok(Some((j.clone(),s.device.clone())))
            })?;
            if let Some((job, device)) = next {
                worker = Some(launch_worker(dir.clone(), job, device));
            } else if store.mutate(|s| stop_if_idle(s, &daemon))? {
                return Ok(());
            }
        }
        thread::sleep(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn policy() -> ProgramPolicy {
        ProgramPolicy {
            app_id: "observed-app".into(),
            winget_id: "Publisher.App".into(),
            display_name: "App".into(),
            enabled: true,
        }
    }
    #[test]
    fn opt_in_requires_all_three_identity_fields() {
        let p = policy();
        let mut s = MaintenanceState::default();
        let mut j = make_job(JobKind::ProgramUpdate, Some(&p), true);
        assert!(!permitted(&s, &j));
        s.programs.push(p);
        assert!(permitted(&s, &j));
        j.display_name = "Other".into();
        assert!(!permitted(&s, &j));
        j.display_name = "App".into();
        s.programs[0].winget_id = "Publisher.Other".into();
        assert!(!permitted(&s, &j));
        assert!(!permitted(
            &s,
            &make_job(JobKind::KitlaneUpdate, None, true)
        ));
    }
    #[test]
    fn interrupted_updates_block_future_installers() {
        let mut s = MaintenanceState::default();
        let mut old = make_job(JobKind::ProgramUpdate, Some(&policy()), true);
        old.status = JobStatus::Indeterminate;
        s.jobs.push(old);
        assert!(uncertain(
            &s,
            &make_job(JobKind::ProgramUpdate, Some(&policy()), true)
        ));
        assert!(!uncertain(
            &s,
            &make_job(JobKind::ProgramCheck, Some(&policy()), true)
        ));
    }
    #[test]
    fn successful_registration_change_preserves_opt_in_and_job_history() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!(
                "maintenance-rebind-{}",
                kitlane_core::new_device_id()
            ));
        let store = MaintenanceStore::new(directory.clone());
        let policy = policy();
        let mut job = make_job(JobKind::ProgramUpdate, Some(&policy), true);
        job.status = JobStatus::Running;
        let id = job.id.clone();
        store
            .mutate(|state| {
                state.programs.push(policy.clone());
                state.jobs.push(job);
                Ok(())
            })
            .unwrap();
        program_finished(
            &store,
            &id,
            ProgramUpdateOutcome::Updated {
                old_version: "1.0".into(),
                new_version: "1.1".into(),
                app_id: "new-registration".into(),
                display_name: "App 1.1".into(),
            },
        )
        .unwrap();
        let state = store.load().unwrap();
        assert!(state.programs[0].enabled);
        assert_eq!(state.programs[0].app_id, "new-registration");
        assert_eq!(state.programs[0].display_name, "App 1.1");
        assert_eq!(
            state.jobs[0].app_id.as_deref(),
            Some(policy.app_id.as_str())
        );
        assert_eq!(state.jobs[0].status, JobStatus::Succeeded);
        // Unique test directory, always confined to this workspace's ignored target.
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn installer_failure_requires_review_before_another_attempt() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!(
                "maintenance-failed-{}",
                kitlane_core::new_device_id()
            ));
        let store = MaintenanceStore::new(directory.clone());
        let policy = policy();
        let mut job = make_job(JobKind::ProgramUpdate, Some(&policy), true);
        job.status = JobStatus::Running;
        job.pid = Some(123); // Fixture only: no process is started.
        let id = job.id.clone();
        store
            .mutate(|state| {
                state.programs.push(policy.clone());
                state.jobs.push(job);
                Ok(())
            })
            .unwrap();
        program_finished(
            &store,
            &id,
            ProgramUpdateOutcome::NeedsUserAction {
                reason: program_updates::ProgramUpdateReason::VerificationFailed,
                detail: "Fixture lost installer state".into(),
            },
        )
        .unwrap();
        let state = store.load().unwrap();
        assert_eq!(state.jobs[0].status, JobStatus::Indeterminate);
        assert!(uncertain(
            &state,
            &make_job(JobKind::ProgramUpdate, Some(&policy), true)
        ));
        let expected = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .canonicalize()
            .unwrap();
        assert!(directory.canonicalize().unwrap().starts_with(expected));
        std::fs::remove_dir_all(directory).unwrap();
    }

    fn install(product: &str) -> InstallJob {
        InstallJob {
            product_id: product.into(),
            manager: kitlane_core::catalog::PackageManager::Winget,
            package_id: "VideoLAN.VLC".into(),
            version: "3.0.24".into(),
            terms: "0123456789abcdef".into(),
            source_url: "https://winget.run/pkg/VideoLAN/VLC".into(),
            agreements_accepted: None,
            scope: kitlane_core::maintenance::PackageScope::User,
            administrator_approved: None,
        }
    }

    fn machine_install(product: &str) -> InstallJob {
        InstallJob {
            scope: kitlane_core::maintenance::PackageScope::Machine,
            administrator_approved: Some(kitlane_core::maintenance::AgreementAcceptance {
                package_id: "VideoLAN.VLC".into(),
                version: "3.0.24".into(),
                accepted_at: 1_700_000_000,
            }),
            ..install(product)
        }
    }

    #[test]
    fn installs_are_created_only_from_explicit_requests_and_never_automatic() {
        let mut s = MaintenanceState::default();
        s.programs.push(policy());
        s.kitlane_auto_update = true;
        schedule(&mut s).unwrap();
        assert!(!s.jobs.iter().any(|j| j.kind == JobKind::ProgramInstall));
        for _ in 0..2 {
            s.enqueue(MaintenanceAction::InstallProgram {
                display_name: "VLC media player".into(),
                install: install("vlc"),
            })
            .unwrap();
            schedule(&mut s).unwrap();
        }
        let installs: Vec<_> = s
            .jobs
            .iter()
            .filter(|j| j.kind == JobKind::ProgramInstall)
            .collect();
        assert_eq!(installs.len(), 1, "active install requests de-duplicate");
        assert!(!installs[0].automatic);
        assert!(permitted(&s, installs[0]));
        s.validate().unwrap();
        let mut automatic = installs[0].clone();
        automatic.automatic = true;
        assert!(!permitted(&s, &automatic));
    }

    #[test]
    fn interrupted_install_blocks_only_the_same_product_until_reviewed() {
        let mut s = MaintenanceState::default();
        let mut old = make_install_job("VLC", install("vlc"));
        old.status = JobStatus::Indeterminate;
        s.jobs.push(old);
        assert!(uncertain(&s, &make_install_job("VLC", install("vlc"))));
        assert!(!uncertain(&s, &make_install_job("Other", install("other"))));
        assert!(!uncertain(
            &s,
            &make_job(JobKind::ProgramUpdate, Some(&policy()), true)
        ));
    }

    #[test]
    fn install_outcomes_follow_indeterminate_rules() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!(
                "maintenance-install-{}",
                kitlane_core::new_device_id()
            ));
        let store = MaintenanceStore::new(directory.clone());
        let mut launched = make_install_job("VLC", install("vlc"));
        launched.status = JobStatus::Running;
        launched.pid = Some(321); // Fixture only: no process is started.
        let mut preflight = make_install_job("Other", install("other"));
        preflight.status = JobStatus::Running;
        let mut verified = make_install_job("Third", install("third"));
        verified.status = JobStatus::Running;
        verified.pid = Some(322);
        let mut declined = make_install_job("Fourth", machine_install("fourth"));
        declined.status = JobStatus::Running;
        declined.pid = Some(323);
        assert!(
            declined
                .provenance
                .contains("administrator approval allowed")
        );
        let ids = [
            launched.id.clone(),
            preflight.id.clone(),
            verified.id.clone(),
            declined.id.clone(),
        ];
        store
            .mutate(|s| {
                s.jobs.extend([launched, preflight, verified, declined]);
                Ok(())
            })
            .unwrap();
        let failed = || InstallOutcome::NeedsUserAction {
            reason: program_updates::ProgramUpdateReason::VerificationFailed,
            detail: "Fixture: exit 0 without inventory evidence".into(),
        };
        install_finished(&store, &ids[0], failed()).unwrap();
        install_finished(&store, &ids[1], failed()).unwrap();
        install_finished(
            &store,
            &ids[2],
            InstallOutcome::Installed {
                app_id: "new".into(),
                display_name: "Third".into(),
                version: Some("1.0".into()),
            },
        )
        .unwrap();
        install_finished(
            &store,
            &ids[3],
            InstallOutcome::AdministratorDeclined {
                detail: "Fixture: WinGet returned 0x8A15010C".into(),
            },
        )
        .unwrap();
        let state = store.load().unwrap();
        assert_eq!(state.jobs[0].status, JobStatus::Indeterminate);
        assert_eq!(state.jobs[1].status, JobStatus::Failed);
        assert_eq!(state.jobs[2].status, JobStatus::Succeeded);
        assert_eq!(state.jobs[2].new_version.as_deref(), Some("1.0"));
        assert!(uncertain(&state, &make_install_job("VLC", install("vlc"))));
        // A declined administrator prompt is distinct: not indeterminate, not blocking.
        assert_eq!(state.jobs[3].status, JobStatus::Cancelled);
        assert!(
            state.jobs[3]
                .outcome
                .starts_with("Administrator approval declined")
        );
        assert!(!uncertain(
            &state,
            &make_install_job("Fourth", machine_install("fourth"))
        ));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn full_supported_program_policy_fits_the_durable_queue() {
        let mut state = MaintenanceState::default();
        for index in 0..512 {
            state.programs.push(ProgramPolicy {
                app_id: format!("app-{index}"),
                winget_id: format!("Publisher.App{index}"),
                display_name: format!("App {index}"),
                enabled: true,
            });
        }
        state.kitlane_auto_update = true;
        schedule(&mut state).unwrap();
        // Automatic policies are Windows-only; elsewhere nothing is scheduled.
        assert_eq!(state.jobs.len(), if AUTOMATIC_POLICIES { 513 } else { 0 });
    }

    #[test]
    fn scheduled_work_is_bounded_opted_in_and_deduplicated() {
        let mut s = MaintenanceState::default();
        schedule(&mut s).unwrap();
        assert!(s.jobs.is_empty());
        s.programs.push(policy());
        s.kitlane_auto_update = true;
        schedule(&mut s).unwrap();
        if !AUTOMATIC_POLICIES {
            assert!(s.jobs.is_empty());
            assert_eq!(s.next_check_at, 0);
            return;
        }
        assert_eq!(s.jobs.len(), 2);
        s.next_check_at = 0;
        schedule(&mut s).unwrap();
        assert_eq!(s.jobs.len(), 2);
        assert!(s.next_check_at > maintenance::now() + 6 * 60 * 60 - 1);
    }

    #[test]
    fn explicit_requests_run_everywhere_but_automatic_policies_only_on_windows() {
        let mut s = MaintenanceState::default();
        s.programs.push(policy());
        s.kitlane_auto_update = true;
        assert_eq!(automatic(&s), AUTOMATIC_POLICIES);
        assert!(!explicit_work(&s));
        s.enqueue(MaintenanceAction::InstallProgram {
            display_name: "VLC media player".into(),
            install: install("vlc"),
        })
        .unwrap();
        assert!(explicit_work(&s));
        schedule(&mut s).unwrap();
        assert!(s.requests.is_empty());
        assert!(
            explicit_work(&s),
            "the queued install keeps the agent alive"
        );
        assert!(
            s.jobs
                .iter()
                .any(|j| j.kind == JobKind::ProgramInstall && !j.automatic)
        );
        assert_eq!(
            s.jobs.iter().any(|j| j.automatic),
            AUTOMATIC_POLICIES,
            "no automatic jobs outside Windows"
        );
    }

    /// `File::try_lock`/`lock_shared` map to `flock` on Unix and `LockFileEx` on Windows,
    /// so these run unchanged on every CI platform.
    #[test]
    fn agent_and_ui_locks_exclude_as_the_coordinator_expects() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!(
                "maintenance-locks-{}",
                kitlane_core::new_device_id()
            ));
        let agent = lock_file(&dir, "kitlane-agent.lock").unwrap();
        agent.try_lock().unwrap();
        let duplicate = lock_file(&dir, "kitlane-agent.lock").unwrap();
        assert!(matches!(
            duplicate.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        agent.unlock().unwrap();
        duplicate.try_lock().unwrap();
        duplicate.unlock().unwrap();

        let first = lock_file(&dir, "kitlane-ui.lock").unwrap();
        first.lock_shared().unwrap();
        let second = lock_file(&dir, "kitlane-ui.lock").unwrap();
        second.lock_shared().unwrap();
        let updater = lock_file(&dir, "kitlane-ui.lock").unwrap();
        assert!(matches!(
            updater.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(first);
        assert!(matches!(
            updater.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(second);
        updater.try_lock().unwrap();
        drop((agent, duplicate, updater));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn idle_agent_releases_its_lock_only_when_no_explicit_work_remains() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!(
                "maintenance-idle-{}",
                kitlane_core::new_device_id()
            ));
        let agent = lock_file(&dir, "kitlane-agent.lock").unwrap();
        agent.try_lock().unwrap();
        let next = lock_file(&dir, "kitlane-agent.lock").unwrap();

        let mut s = MaintenanceState::default();
        s.enqueue(MaintenanceAction::InstallProgram {
            display_name: "VLC media player".into(),
            install: install("vlc"),
        })
        .unwrap();
        assert!(!stop_if_idle(&mut s, &agent).unwrap());
        assert!(matches!(
            next.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));

        s.requests.clear();
        s.jobs.clear();
        assert!(stop_if_idle(&mut s, &agent).unwrap());
        assert!(s.agent_status.contains("stopped"));
        // A launch triggered by a request queued after this point acquires the lock.
        next.try_lock().unwrap();
        drop((agent, next));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("kitlane-{name}-{}", kitlane_core::new_device_id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }
    #[test]
    fn agent_counts_as_running_only_while_it_holds_its_lock() {
        let dir = scratch("health");
        assert!(!agent_running(&dir));
        let held = acquire_agent_lock(&dir).unwrap().unwrap();
        assert!(agent_running(&dir));
        drop(held);
        assert!(!agent_running(&dir));
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_status_check_never_makes_a_starting_agent_exit() {
        let dir = scratch("probe");
        let probe = lock_file(&dir, "kitlane-agent.lock").unwrap();
        probe.lock().unwrap();
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            drop(probe);
        });
        assert!(acquire_agent_lock(&dir).unwrap().is_some());
        release.join().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn opening_kitlane_restarts_automatic_updates_only_for_release_builds() {
        let mut state = MaintenanceState::default();
        assert!(!starts_on_launch(&state, true), "updates are opt-in");
        state.kitlane_auto_update = true;
        assert_eq!(starts_on_launch(&state, true), cfg!(windows));
        assert!(!starts_on_launch(&state, false));
    }
    #[test]
    fn windows_startup_switch_is_recognised() {
        assert!(startup_entry_disabled(&[3, 0, 0, 0, 1, 2]));
        for enabled in [&[2, 0, 0, 0][..], &[6, 0, 0, 0], &[]] {
            assert!(!startup_entry_disabled(enabled));
        }
    }
    #[test]
    fn status_reports_what_the_agent_is_really_doing() {
        let health = |running, startup_disabled| AgentHealth {
            running,
            startup_disabled,
        };
        let text = |running, disabled| {
            status_text(true, "Background agent ready", health(running, disabled))
        };
        assert_eq!(
            status_text(false, "Background agent ready", health(false, false)),
            "Off"
        );
        assert_eq!(text(true, false), "Running");
        let blocked = text(true, true);
        assert!(blocked.starts_with("Running") && blocked.contains("Windows startup"));
        let stopped = text(false, true);
        assert!(stopped.starts_with("Not running") && stopped.contains("Windows startup"));
        assert!(!text(false, false).contains("ready"));
        assert!(
            status_text(true, "Agent stopped: disk full", health(false, false))
                .contains("disk full")
        );
    }
}
