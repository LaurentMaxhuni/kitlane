//! Locates and launches the bundled background agent `kitlane-agent`.
//!
//! The agent is resolved only from the directory of the running Kitlane executable;
//! there is no PATH lookup. On macOS and Linux the location must not be a symbolic
//! link and no component may be world-writable (the same rule as the Homebrew
//! executable check in [`crate::installs`]).
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// File name of the agent beside the UI executable.
pub const AGENT_FILE: &str = if cfg!(windows) {
    "kitlane-agent.exe"
} else {
    "kitlane-agent"
};

/// Credentials no child process may inherit: the agent, package managers or installers.
pub const CREDENTIAL_ENV: [&str; 4] = [
    "TYPESAFE_API_KEY",
    "KITLANE_TYPESAFE_API_KEY",
    "ANTHROPIC_API_KEY",
    "KITLANE_UPDATE_SIGNING_KEY",
];

/// Keeps every known credential out of a child process.
pub fn remove_credentials(command: &mut Command) {
    for name in CREDENTIAL_ENV {
        command.env_remove(name);
    }
}

/// Shown when the agent is absent, e.g. a development `cargo run` that did not build it.
pub const MISSING: &str = "Background agent kitlane-agent is missing beside this Kitlane executable. Reinstall Kitlane, or for a development build run `cargo build --bin kitlane-agent`.";

/// Mode bits of the agent file itself: a regular executable, not a link, not world-writable.
pub fn trusted_entry(is_symlink: bool, is_file: bool, mode: u32) -> Result<(), &'static str> {
    if is_symlink {
        return Err("Background agent must not be a symbolic link");
    }
    if !is_file {
        return Err("Background agent is not a regular file");
    }
    if mode & 0o111 == 0 {
        return Err("Background agent is not executable");
    }
    if mode & 0o002 != 0 {
        return Err("Background agent is world-writable");
    }
    Ok(())
}

/// Mode bits of each directory containing the agent. Group-writable directories such as
/// `/Applications` (`root:admin 0775`) are allowed; world-writable ones are refused.
pub fn trusted_directory(mode: u32) -> Result<(), &'static str> {
    if mode & 0o002 != 0 {
        Err("Background agent directory is world-writable")
    } else {
        Ok(())
    }
}

/// Resolves `kitlane-agent` beside `exe` (normally [`std::env::current_exe`]).
#[cfg(windows)]
pub fn sibling(exe: &Path) -> Result<PathBuf, String> {
    let dir = exe
        .parent()
        .ok_or("Executable has no installation directory")?;
    let agent = dir.join(AGENT_FILE);
    if !agent.is_file() {
        return Err(MISSING.into());
    }
    Ok(agent)
}

/// Resolves `kitlane-agent` beside `exe` (normally [`std::env::current_exe`]).
#[cfg(unix)]
pub fn sibling(exe: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::MetadataExt;
    // Canonical first: macOS paths such as /var are links to /private/var.
    let exe = std::fs::canonicalize(exe)
        .map_err(|e| format!("Cannot resolve the Kitlane executable: {e}"))?;
    let owner = std::fs::metadata(&exe)
        .map_err(|e| format!("Cannot inspect the Kitlane executable: {e}"))?
        .uid();
    let dir = exe
        .parent()
        .ok_or("Executable has no installation directory")?;
    let agent = dir.join(AGENT_FILE);
    let metadata = match std::fs::symlink_metadata(&agent) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(MISSING.into()),
        Err(e) => return Err(format!("Cannot inspect the background agent: {e}")),
    };
    trusted_entry(
        metadata.file_type().is_symlink(),
        metadata.is_file(),
        metadata.mode(),
    )?;
    if metadata.uid() != owner && metadata.uid() != 0 {
        return Err("Background agent is owned by a different user than Kitlane".into());
    }
    for ancestor in dir.ancestors() {
        let metadata = std::fs::metadata(ancestor)
            .map_err(|e| format!("Cannot inspect the background agent directory: {e}"))?;
        trusted_directory(metadata.mode())?;
    }
    Ok(agent)
}

/// The detached `--background` launch used for explicit requests on every platform.
pub fn background_command(agent: &Path) -> Command {
    let mut command = Command::new(agent);
    remove_credentials(&mut command);
    command
        .arg("--background")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW
        command.creation_flags(0x08000000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own process group: Ctrl+C or closing the launching terminal must not stop
        // a running installer together with the UI.
        command.process_group(0);
    }
    command
}

/// Starts the agent. The agent's own process lock makes a duplicate launch exit at once.
pub fn spawn(agent: &Path) -> Result<(), String> {
    let mut child = background_command(agent)
        .spawn()
        .map_err(|e| format!("Cannot launch background agent: {e}"))?;
    // Reap the agent when it exits so finished agents do not linger as zombies on Unix.
    // On Windows this only waits on the process handle.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_rules_match_trusted_executable_checks() {
        assert!(trusted_entry(false, true, 0o100755).is_ok());
        assert!(trusted_entry(false, true, 0o100775).is_ok());
        assert!(trusted_entry(false, true, 0o100700).is_ok());
        assert!(trusted_entry(true, false, 0o120777).is_err());
        assert!(trusted_entry(false, false, 0o040755).is_err());
        assert!(trusted_entry(false, true, 0o100644).is_err());
        assert!(trusted_entry(false, true, 0o100757).is_err());
        assert!(trusted_entry(false, true, 0o100777).is_err());
    }

    #[test]
    fn directory_rules_allow_admin_group_but_not_world() {
        assert!(trusted_directory(0o040755).is_ok());
        // /Applications is root:admin 0775 on macOS.
        assert!(trusted_directory(0o040775).is_ok());
        assert!(trusted_directory(0o040777).is_err());
        // Sticky /tmp is still world-writable.
        assert!(trusted_directory(0o041777).is_err());
    }

    #[test]
    fn background_command_is_fixed_and_drops_credentials() {
        let command = background_command(Path::new("kitlane-agent"));
        assert_eq!(command.get_program(), "kitlane-agent");
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["--background"]);
        let removed: Vec<_> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        for name in CREDENTIAL_ENV {
            assert!(removed.iter().any(|r| r == name), "{name} must be removed");
        }
        assert!(command.get_envs().all(|(_, value)| value.is_none()));
    }

    #[test]
    fn missing_message_names_the_agent_and_dev_build() {
        assert!(MISSING.contains("kitlane-agent"));
        assert!(MISSING.contains("cargo build --bin kitlane-agent"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_resolves_only_beside_executable() {
        let dir = std::env::temp_dir().join(format!("kitlane-agent-{}", crate::new_device_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("kitlane.exe");
        std::fs::write(&exe, b"").unwrap();
        assert_eq!(sibling(&exe).unwrap_err(), MISSING);
        std::fs::write(dir.join(AGENT_FILE), b"").unwrap();
        assert_eq!(sibling(&exe).unwrap(), dir.join(AGENT_FILE));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Fixtures live beside the test binary in `target/`: the system temp directory is
    /// world-writable on Linux and would fail the directory rule for every case.
    #[cfg(unix)]
    #[test]
    fn unix_resolution_rejects_links_and_writable_locations() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let base = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("kitlane-agent-{}", crate::new_device_id()));
        let dir = base.join("install");
        std::fs::create_dir_all(&dir).unwrap();
        let mode = |path: &Path, bits| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).unwrap()
        };
        mode(&base, 0o755);
        mode(&dir, 0o755);
        let exe = dir.join("kitlane");
        std::fs::write(&exe, b"").unwrap();
        mode(&exe, 0o755);
        let agent = dir.join(AGENT_FILE);
        assert_eq!(sibling(&exe).unwrap_err(), MISSING);

        std::fs::write(&agent, b"").unwrap();
        mode(&agent, 0o755);
        let canonical = std::fs::canonicalize(&dir).unwrap().join(AGENT_FILE);
        assert_eq!(sibling(&exe).unwrap(), canonical);
        // A link to the UI executable resolves beside the real executable.
        let link = base.join("kitlane-link");
        symlink(&exe, &link).unwrap();
        assert_eq!(sibling(&link).unwrap(), canonical);

        mode(&agent, 0o644);
        assert!(sibling(&exe).unwrap_err().contains("not executable"));
        mode(&agent, 0o757);
        assert!(sibling(&exe).unwrap_err().contains("world-writable"));
        mode(&agent, 0o755);
        mode(&dir, 0o777);
        assert!(
            sibling(&exe)
                .unwrap_err()
                .contains("directory is world-writable")
        );
        mode(&dir, 0o755);

        std::fs::remove_file(&agent).unwrap();
        let real = base.join("real-agent");
        std::fs::write(&real, b"").unwrap();
        mode(&real, 0o755);
        symlink(&real, &agent).unwrap();
        assert!(sibling(&exe).unwrap_err().contains("symbolic link"));
        std::fs::remove_dir_all(base).unwrap();
    }
}
