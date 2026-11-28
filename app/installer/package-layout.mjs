// Pure package layout shared by package.mjs and package-layout.test.mjs.
// Paths are POSIX and relative to the staging directory; nothing here touches the filesystem.
import path from 'node:path';

const posix = path.posix;

/** Every executable shipped on macOS and Linux. The UI resolves the agent only beside `kitlane`. */
export const BINARIES = Object.freeze(['kitlane', 'kitlane-agent']);

/** The agent exits 2 for any argument other than --background, without touching state. */
export const AGENT_PROBE = Object.freeze({ args: Object.freeze(['--packaging-probe']), status: 2 });

export function cargoBuildArgs() {
  return ['build', '--release', '--locked', ...BINARIES.flatMap(binary => ['--bin', binary])];
}

export function packageName(version, platform, arch) {
  if (!/^[0-9]+\.[0-9]+\.[0-9]+$/.test(version)) throw new Error('Expected a numeric release version.');
  const os = { darwin: 'macOS', linux: 'Linux' }[platform];
  if (!os) throw new Error('Run on macOS or Linux; Windows uses build.ps1.');
  if (!['x64', 'arm64'].includes(arch)) throw new Error('Supported architectures: x64 and arm64.');
  return `Kitlane-${version}-${os}-${arch}`;
}

/** Executables to copy, as { binary, path } with path relative to the staging directory. */
export function executables(platform, name) {
  const folder = platform === 'darwin' ? 'Kitlane.app/Contents/MacOS' : name;
  if (platform !== 'darwin' && !name) throw new Error('Linux packages need a folder name.');
  return BINARIES.map(binary => ({ binary, path: posix.join(folder, binary), mode: 0o755 }));
}

/**
 * Ad-hoc codesign invocations in order. Nested executables are signed before the bundle,
 * because signing the bundle seals Contents/MacOS and an unsigned helper fails --strict.
 */
export function codesignSteps() {
  const bundle = 'Kitlane.app';
  const nested = executables('darwin')
    .filter(({ binary }) => binary !== 'kitlane')
    .map(({ path: file }) => file);
  return [
    ...nested.map(file => ['--force', '--sign', '-', file]),
    ['--force', '--sign', '-', bundle],
    ...nested.map(file => ['--verify', '--strict', file]),
    ['--verify', '--deep', '--strict', bundle],
  ];
}

/** Archive entries that must be present in the Linux .tar.gz. */
export function requiredArchiveEntries(name) {
  return executables('linux', name).map(({ path: file }) => file);
}

/** Returns the required entries missing from `tar -tzf` output. */
export function missingArchiveEntries(listing, name) {
  const entries = new Set(listing.split(/\r?\n/).map(line => line.trim().replace(/^\.\//, '')));
  return requiredArchiveEntries(name).filter(entry => !entries.has(entry));
}

export function infoPlist(version) {
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>kitlane</string>
<key>CFBundleIdentifier</key><string>app.kitlane.desktop</string>
<key>CFBundleName</key><string>Kitlane</string>
<key>CFBundleDisplayName</key><string>Kitlane</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>${version}</string>
<key>CFBundleVersion</key><string>${version}</string>
<key>CFBundleIconFile</key><string>kitlane.icns</string>
<key>LSMinimumSystemVersion</key><string>12.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>\n`;
}

export function readme(version, origin, platform) {
  const manager = platform === 'darwin' ? 'Homebrew' : 'Flatpak';
  const computer = platform === 'darwin' ? 'Mac' : 'Linux computer';
  return `Kitlane ${version} preview\n\nGoogle sign-in and an internet connection are required.\nAccount service: ${origin}\nThis preview uses the development account service and shared development Google OAuth.\nInventory stays local unless you explicitly consent and sync.\nPhysical two-computer and foreign-account browser checks remain pending.\nAutomatic updates are not included on this platform.\nThe bundled kitlane-agent runs only when you confirm an install; it is not registered to start at login.\n${manager} installs are not yet verified on a real ${computer}.\n\nThis package is unsigned and has not been notarized by Apple.\nDownload only from https://github.com/LaurentMaxhuni/kitlane/releases\nNative packaging and automated tests run in CI; interactive macOS/Linux checks remain pending.\n\n`;
}
