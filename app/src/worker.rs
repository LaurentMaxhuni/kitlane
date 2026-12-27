use kitlane_account_client::{Account, Error, PairCode};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use kitlane_core::{
    inventory,
    model::{AppSettings, DeviceInfo, InventorySnapshot, Platform},
    store::Store,
};

pub enum Command {
    Scan,
    SaveSettings(AppSettings),
    SaveSetup { name: String, settings: AppSettings },
    SignIn,
    SignOut,
    GenerateCode,
    PairCode { code: zeroize::Zeroizing<String> },
    RefreshDevices,
    RemoveDevice { id: String },
    Sync { snapshot: Box<InventorySnapshot> },
}

pub enum Event {
    Ready {
        device: DeviceInfo,
        settings: AppSettings,
        cached: Option<InventorySnapshot>,
    },
    Scanned(InventorySnapshot),
    IconsLoaded(crate::shell::native_icons::Icons),
    ScanFailed(String),
    StorageFailed(String),
    SetupSaved {
        device: DeviceInfo,
        settings: AppSettings,
    },
    SetupFailed(String),
    AccountReady(Account),
    SignedOut(Option<String>),
    /// The account service answers again after a failed connection.
    Reconnected,
    CodeGenerated(PairCode),
    Devices(Vec<DeviceInfo>),
    Synced(Vec<InventorySnapshot>),
    SyncFailed(String),
}

pub struct Worker {
    commands: Option<mpsc::SyncSender<Command>>,
    pub events: mpsc::Receiver<Event>,
    handle: Option<thread::JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
}

#[cfg(test)]
pub(crate) fn test_worker() -> (Worker, mpsc::Receiver<Command>, mpsc::Sender<Event>) {
    let (commands, receiver) = mpsc::sync_channel(4);
    let (sender, events) = mpsc::channel();
    (
        Worker {
            commands: Some(commands),
            events,
            handle: None,
            cancel: Arc::new(AtomicBool::new(false)),
        },
        receiver,
        sender,
    )
}

impl Worker {
    pub fn cancel_sign_in(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn try_send(&self, command: Command) -> Result<(), mpsc::TrySendError<Command>> {
        if matches!(&command, Command::SignIn) {
            self.cancel.store(false, Ordering::Relaxed);
        }
        match &self.commands {
            Some(sender) => sender.try_send(command),
            None => Err(mpsc::TrySendError::Disconnected(command)),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel_sign_in();
        self.commands.take();
        if let Some(handle) = self.handle.take() {
            // Drain queued settings writes before process exit.
            let _ = handle.join();
        }
    }
}

fn state_path() -> Result<PathBuf, String> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|v| PathBuf::from(v).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|v| PathBuf::from(v).join(".local/state")))
    }
    .ok_or("Cannot locate local application storage")?;
    if !base.is_absolute() {
        return Err("Application storage path must be absolute".into());
    }
    let directory = base.join("Kitlane");
    std::fs::create_dir_all(&directory).map_err(|e| format!("Cannot create local storage: {e}"))?;
    Ok(directory.join("state.redb"))
}

fn initialize() -> Result<(Store, DeviceInfo, AppSettings, Option<InventorySnapshot>), String> {
    let store =
        Store::open(state_path()?).map_err(|e| format!("Cannot open local database: {e}"))?;
    let device = match store.load_device().map_err(|e| e.to_string())? {
        Some(device) => device,
        None => {
            let platform = Platform::current().ok_or("Unsupported operating system")?;
            let device = DeviceInfo {
                id: kitlane_core::new_device_id(),
                name: format!("This {} device", platform.label()),
                platform,
                architecture: std::env::consts::ARCH.into(),
            };
            store.save_device(&device).map_err(|e| e.to_string())?;
            device
        }
    };
    let settings = store.load_settings().map_err(|e| e.to_string())?;
    let cached = store.load_snapshot().map_err(|e| e.to_string())?;
    Ok((store, device, settings, cached))
}

/// Account service used when a build does not set `KITLANE_ACCOUNT_API`.
const DEFAULT_ACCOUNT_API: &str =
    "https://br-damp-cell-batye88a-kitlane.compute.c-8.eu-central-1.aws.neon.tech";

fn account_api(configured: Option<&'static str>) -> &'static str {
    configured
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_ACCOUNT_API)
}

/// Pause between automatic reconnection attempts, so an outage never stalls other work.
const RETRY_DELAY: Duration = Duration::from_secs(30);

/// Sign-in state. Only a rejected login ends it; connection problems are retried.
#[derive(Default)]
struct Session {
    signed_in: bool,
    offline: bool,
    retry_at: Option<Instant>,
}

impl Session {
    fn restored(
        &mut self,
        result: Result<Option<Account>, Error>,
        saved: Option<Account>,
    ) -> Event {
        match result {
            Ok(Some(account)) => self.accepted(account),
            Ok(None) => Event::SignedOut(None),
            Err(error) => match saved.filter(|_| error.is_temporary()) {
                Some(account) => {
                    let event = self.accepted(account);
                    self.offline = true;
                    self.retry_at = Some(Instant::now() + RETRY_DELAY);
                    event
                }
                None => self.end(error),
            },
        }
    }
    fn accepted(&mut self, account: Account) -> Event {
        *self = Self {
            signed_in: true,
            ..Self::default()
        };
        Event::AccountReady(account)
    }
    fn maintain(
        &mut self,
        now: Instant,
        check: impl FnOnce() -> Result<(), Error>,
    ) -> Option<Event> {
        if !self.signed_in || self.retry_at.is_some_and(|at| now < at) {
            return None;
        }
        self.retry_at = None;
        match check() {
            Ok(()) => std::mem::take(&mut self.offline).then_some(Event::Reconnected),
            Err(error) if error.is_temporary() => {
                self.offline = true;
                self.retry_at = Some(now + RETRY_DELAY);
                None
            }
            Err(error) => Some(self.end(error)),
        }
    }
    fn end(&mut self, error: Error) -> Event {
        *self = Self::default();
        Event::SignedOut(Some(error.to_string()))
    }
    fn failed(&mut self, error: Error, session_valid: bool) -> Event {
        if error == Error::Unauthorized || (!error.is_temporary() && !session_valid) {
            self.end(error)
        } else {
            Event::SyncFailed(error.to_string())
        }
    }
}

pub fn start(ctx: eframe::egui::Context) -> Worker {
    let (command_sender, commands) = mpsc::sync_channel(4);
    let (events, event_receiver) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let handle = thread::spawn(move || {
        let emit = |event| {
            let delivered = events.send(event).is_ok();
            ctx.request_repaint();
            delivered
        };
        let (store, mut device, settings, cached) = match initialize() {
            Ok(state) => state,
            Err(error) => {
                emit(Event::StorageFailed(error));
                return;
            }
        };
        let icon_directory = state_path()
            .ok()
            .and_then(|path| path.parent().map(|parent| parent.join("icons")));
        let cached_icons = cached.as_ref().map(|snapshot| {
            crate::shell::native_icons::from_cache(snapshot, icon_directory.as_deref())
        });
        if !emit(Event::Ready {
            device: device.clone(),
            settings,
            cached,
        }) {
            return;
        }
        if let Some(icons) = cached_icons {
            emit(Event::IconsLoaded(icons));
        }
        let mut account_client = kitlane_account_client::Client::new(
            account_api(option_env!("KITLANE_ACCOUNT_API")),
            &device,
        );
        let mut session = Session::default();
        let restored = account_client
            .as_mut()
            .map_err(|e| *e)
            .and_then(|client| client.restore());
        let saved = account_client.as_ref().ok().and_then(|c| c.account());
        emit(session.restored(restored, saved));
        loop {
            let received = commands.recv_timeout(Duration::from_secs(1));
            if let Some(event) = session.maintain(Instant::now(), || {
                account_client
                    .as_mut()
                    .map_err(|e| *e)
                    .and_then(|client| client.maintain_session())
            }) {
                emit(event);
            }
            let command = match received {
                Ok(command) => command,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            match command {
                Command::Scan if session.signed_in => {
                    match inventory::scan_with_icons(device.clone()) {
                        Ok(local) => {
                            let snapshot = local.snapshot;
                            let mut icons = crate::shell::native_icons::from_cache(
                                &snapshot,
                                icon_directory.as_deref(),
                            );
                            icons.extend(crate::shell::native_icons::load(
                                &local.icons,
                                icon_directory.as_deref(),
                            ));
                            emit(Event::IconsLoaded(icons));
                            if let Err(error) = store.save_snapshot(&snapshot) {
                                emit(Event::StorageFailed(format!(
                                    "Inventory could not be saved: {error}"
                                )));
                            }
                            if !emit(Event::Scanned(snapshot)) {
                                return;
                            }
                        }
                        Err(error) => {
                            if !emit(Event::ScanFailed(error.to_string())) {
                                return;
                            }
                        }
                    }
                }
                Command::Scan => {
                    emit(Event::ScanFailed(
                        "Sign in with Google before scanning.".into(),
                    ));
                }
                Command::SaveSettings(settings) => {
                    if let Err(error) = store.save_settings(&settings)
                        && !emit(Event::StorageFailed(format!(
                            "Settings could not be saved: {error}"
                        )))
                    {
                        return;
                    }
                }
                Command::SaveSetup { name, settings } => {
                    let mut updated = device.clone();
                    updated.name = name.trim().to_owned();
                    match store.save_setup(&updated, &settings) {
                        Ok(()) => {
                            let renamed = updated != device;
                            device = updated;
                            if renamed
                                && let Ok(client) = &mut account_client
                                && let Err(error) = client.update_device(&device)
                            {
                                emit(match session.failed(error, client.session_valid()) {
                                    Event::SyncFailed(reason) => Event::SyncFailed(format!(
                                        "Name saved locally; cloud update failed. {reason}"
                                    )),
                                    event => event,
                                });
                            }
                            emit(Event::SetupSaved {
                                device: device.clone(),
                                settings,
                            });
                        }
                        Err(error) => {
                            emit(Event::SetupFailed(format!(
                                "Setup could not be saved: {error}"
                            )));
                        }
                    }
                }
                Command::SignIn => {
                    let result = account_client
                        .as_mut()
                        .map_err(|e| *e)
                        .and_then(|client| client.sign_in(&worker_cancel));
                    emit(match result {
                        Ok(account) => session.accepted(account),
                        Err(error) => session.end(error),
                    });
                }
                Command::SignOut => {
                    session = Session::default();
                    let result = account_client
                        .as_mut()
                        .map_err(|e| *e)
                        .and_then(|client| client.sign_out());
                    emit(Event::SignedOut(result.err().map(|e| e.to_string())));
                }
                command => {
                    let result = (|| {
                        if !session.signed_in {
                            return Err(kitlane_account_client::Error::Unauthorized);
                        }
                        let client = account_client.as_mut().map_err(|e| *e)?;
                        match command {
                            Command::GenerateCode => {
                                emit(Event::CodeGenerated(client.create_pairing_code()?));
                            }
                            Command::PairCode { code } => {
                                emit(Event::Devices(client.pair(&code)?));
                            }
                            Command::RemoveDevice { id } => {
                                emit(Event::Devices(client.remove_device(&id)?));
                            }
                            Command::RefreshDevices => {
                                emit(Event::Devices(client.devices()?));
                            }
                            Command::Sync { snapshot } => {
                                emit(Event::Synced(client.sync(&snapshot)?));
                            }
                            _ => unreachable!(),
                        }
                        Ok(())
                    })();
                    if let Err(error) = result {
                        let valid = account_client.as_ref().is_ok_and(|c| c.session_valid());
                        emit(session.failed(error, valid));
                    }
                }
            }
        }
    });
    Worker {
        commands: Some(command_sender),
        events: event_receiver,
        handle: Some(handle),
        cancel,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> Account {
        Account {
            account_id: kitlane_core::new_device_id(),
            email: "alex@example.com".into(),
            name: "Alex".into(),
        }
    }

    #[test]
    fn source_builds_use_the_default_account_service() {
        for missing in [None, Some(""), Some("  ")] {
            assert_eq!(account_api(missing), DEFAULT_ACCOUNT_API);
        }
        assert_eq!(
            account_api(Some("https://account.example")),
            "https://account.example"
        );
        let release = include_str!("../../.github/workflows/release.yml");
        assert!(
            release.contains(&format!("KITLANE_ACCOUNT_API: {DEFAULT_ACCOUNT_API}")),
            "source and release builds must share one service"
        );
    }

    #[test]
    fn starting_offline_opens_the_app_with_the_saved_account() {
        let mut session = Session::default();
        let event = session.restored(Err(Error::Network), Some(account()));
        assert!(matches!(event, Event::AccountReady(a) if a.email == "alex@example.com"));
        assert!(session.signed_in);
        // Nothing saved, or a login the service or vault refused, still needs sign-in.
        for (error, saved) in [
            (Error::Network, None),
            (Error::Vault, Some(account())),
            (Error::Configuration, None),
        ] {
            let mut session = Session::default();
            let event = session.restored(Err(error), saved);
            assert!(matches!(event, Event::SignedOut(Some(_))), "{error:?}");
            assert!(!session.signed_in);
        }
    }

    #[test]
    fn a_dropped_connection_retries_later_without_signing_out() {
        let mut session = Session::default();
        session.accepted(account());
        let start = Instant::now();
        assert!(session.maintain(start, || Err(Error::Network)).is_none());
        assert!(session.signed_in);
        let early = session.maintain(start + Duration::from_secs(1), || {
            panic!("an outage must not be retried every second")
        });
        assert!(early.is_none());
        let back = session.maintain(start + RETRY_DELAY, || Ok(()));
        assert!(matches!(back, Some(Event::Reconnected)));
        assert!(
            session.maintain(start + RETRY_DELAY, || Ok(())).is_none(),
            "reconnection is reported once"
        );
    }

    #[test]
    fn a_rejected_login_still_signs_out() {
        let mut session = Session::default();
        session.accepted(account());
        let event = session.maintain(Instant::now(), || Err(Error::Unauthorized));
        assert!(matches!(event, Some(Event::SignedOut(Some(_)))));
        assert!(!session.signed_in);
        assert!(
            session
                .maintain(Instant::now(), || panic!("signed out"))
                .is_none()
        );
    }

    #[test]
    fn failed_actions_report_the_problem_without_signing_out() {
        let mut session = Session::default();
        session.accepted(account());
        for (error, valid) in [(Error::Network, false), (Error::InvalidCode, true)] {
            assert!(matches!(session.failed(error, valid), Event::SyncFailed(_)));
            assert!(session.signed_in);
        }
        assert!(matches!(
            session.failed(Error::Unauthorized, true),
            Event::SignedOut(Some(_))
        ));
        assert!(!session.signed_in);
    }
}
