Native Kitlane 0.2.1 preview for Windows x64, macOS Apple Silicon/Intel, and Linux x64/ARM64.

This preview adds installing apps from your other devices after you confirm each one, more catalog matches, and optional Claude features. On macOS and Linux the bundled `kitlane-agent` starts only when you confirm an install and is never registered to start at login; Homebrew and Flatpak installs remain unverified on real computers. Enable **Keep Kitlane up to date** in Settings for a standard Windows x64 installation to apply future signed releases after the window closes.

Google sign-in and internet access required. This preview connects to the **development** account service, using shared development Google OAuth. AI alternatives use an explicitly configured TypeSafe key and per-request consent. Windows x64 supports individually opted-in background WinGet updates. macOS and Linux use manual Kitlane updates.

- **Windows:** run `Kitlane-0.2.1-Setup-x64.exe`. Per-user installation; Windows 10 1809 or newer, x64. Automatic update policies default off.
- **macOS:** open the matching `.dmg`, then drag Kitlane into Applications. macOS 12 or newer. `arm64` is for Apple Silicon; `x64` is for Intel. Packages have an ad-hoc signature, with no Apple Developer signing or notarization. macOS may block them; consult [Apple's guidance](https://support.apple.com/en-us/102445) and your device policy.
- **Linux:** extract the matching `.tar.gz` and run `./kitlane`, keeping `kitlane-agent` beside it. x64 builds require glibc 2.35+; ARM64 builds require glibc 2.39+. Requires a graphical session, OpenGL, D-Bus, and an unlocked Secret Service keyring. See bundled README for runtime packages. Inventory covers Flatpak apps.

Native tests, lint, and package structure checks run on each target in GitHub Actions. Interactive macOS/Linux launch, sign-in, and inventory checks remain pending, as do physical two-computer and real foreign-account browser checks. Windows install/uninstall and real Google sign-in were verified during development. Windows installers are unsigned.

Inventory stays local until you explicitly consent and sync. Uninstalling keeps local inventory and preferences. Downloads include third-party license notices. `SHA256SUMS.txt` records SHA-256 checksums for every download.
