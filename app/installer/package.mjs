import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  AGENT_PROBE,
  BINARIES,
  cargoBuildArgs,
  codesignSteps,
  executables,
  infoPlist,
  missingArchiveEntries,
  packageName,
  readme as packageReadme,
} from './package-layout.mjs';

const repo = fileURLToPath(new URL('../../', import.meta.url));
const app = path.join(repo, 'app');
const run = (command, args, cwd = app) => execFileSync(command, args, { cwd, stdio: 'inherit' });
assert(['darwin', 'linux'].includes(process.platform), 'Run on macOS or Linux; Windows uses build.ps1.');
assert(['x64', 'arm64'].includes(process.arch), 'Supported architectures: x64 and arm64.');
const api = new URL(process.env.KITLANE_ACCOUNT_API);
assert(api.protocol === 'https:' && api.href === `${api.origin}/` && !api.username && !api.password,
  'KITLANE_ACCOUNT_API must be an exact HTTPS origin.');
const { packages } = JSON.parse(execFileSync('cargo', ['metadata', '--no-deps', '--format-version', '1', '--locked'], { cwd: app }));
const version = packages.find(item => item.name === 'kitlane').version;
const name = packageName(version, process.platform, process.arch);
if (process.env.GITHUB_REF_TYPE === 'tag') assert.equal(process.env.GITHUB_REF_NAME, `v${version}`, 'Tag must match Cargo version.');
// Rebuild here so the archive cannot accidentally contain an unconfigured executable.
// Both the UI and the background agent are built in one invocation with the same configuration.
run('cargo', cargoBuildArgs());
const built = Object.fromEntries(BINARIES.map(binary => [binary, path.join(app, 'target/release', binary)]));
for (const [binary, file] of Object.entries(built)) assert(existsSync(file), `Release executable ${binary} missing.`);
const staging = mkdtempSync(path.join(tmpdir(), 'kitlane-package-'));
const output = path.join(repo, 'dist');
mkdirSync(output, { recursive: true });
const readme = packageReadme(version, api.origin, process.platform);
function licenses(destination) {
  mkdirSync(destination, { recursive: true });
  for (const [source, filename] of [
    ['design-system/assets/fonts/Inter-OFL.txt', 'Inter-OFL.txt'],
    ['design-system/assets/fonts/Sora-OFL.txt', 'Sora-OFL.txt'],
    ['design-system/assets/ui-icons/LICENSE', 'Lucide-ISC.txt'],
    ['app/assets/programs/NOTICE.md', 'Program-Logos.md'],
    ['app/installer/licenses/Pelite-MIT.txt', 'Pelite-MIT.txt'],
    ['app/core/catalog/winget-LICENSE.txt', 'WinGet-MIT.txt'],
    ['app/core/catalog/homebrew-LICENSE.txt', 'Homebrew-BSD-2-Clause.txt'],
    ['app/core/catalog/provider-NOTICE.md', 'Package-Catalogs.md'],
  ]) copyFileSync(path.join(repo, source), path.join(destination, filename));
}
/** Copies both executables into the staging layout and smoke-tests the staged agent. */
function stageExecutables(folder) {
  mkdirSync(path.join(staging, folder), { recursive: true });
  for (const { binary, path: file, mode } of executables(process.platform, name)) {
    const target = path.join(staging, file);
    copyFileSync(built[binary], target);
    chmodSync(target, mode);
  }
  // Only the agent is executed, never the UI. Any argument other than --background makes it
  // exit 2 before it reads or writes maintenance state.
  const agent = executables(process.platform, name).find(item => item.binary === 'kitlane-agent');
  const probe = spawnSync(path.join(staging, agent.path), AGENT_PROBE.args, { stdio: 'ignore' });
  assert.equal(probe.error, undefined, `Staged kitlane-agent did not start: ${probe.error}`);
  assert.equal(probe.status, AGENT_PROBE.status, 'Staged kitlane-agent rejected the packaging probe unexpectedly.');
}

if (process.platform === 'darwin') {
  const bundle = path.join(staging, 'Kitlane.app/Contents');
  stageExecutables('Kitlane.app/Contents/MacOS');
  mkdirSync(path.join(bundle, 'Resources'), { recursive: true });
  copyFileSync(path.join(repo, 'design-system/assets/icons/app-icon.icns'), path.join(bundle, 'Resources/kitlane.icns'));
  licenses(path.join(bundle, 'Resources/licenses'));
  writeFileSync(path.join(bundle, 'Info.plist'), infoPlist(version));
  writeFileSync(path.join(staging, 'README.txt'), readme + 'Requires macOS 12 or newer and OpenGL support.\nOpen the disk image, then drag Kitlane.app into Applications.\nmacOS may block this unsigned preview; see Apple guidance linked on the download page.\n');
  run('plutil', ['-lint', path.join(bundle, 'Info.plist')]);
  // Ad-hoc signatures: nested kitlane-agent first, then the bundle, then strict verification.
  for (const args of codesignSteps()) run('codesign', args, staging);
  run('ln', ['-s', '/Applications', path.join(staging, 'Applications')]);
  const disk = path.join(output, `${name}.dmg`);
  run('hdiutil', ['create', '-volname', 'Kitlane', '-srcfolder', staging, '-ov', '-format', 'UDZO', disk]);
  run('hdiutil', ['verify', disk]);
} else {
  const folder = path.join(staging, name);
  stageExecutables(name);
  copyFileSync(path.join(repo, 'design-system/assets/icons/app-icon-256.png'), path.join(folder, 'kitlane.png'));
  licenses(path.join(folder, 'licenses'));
  writeFileSync(path.join(folder, 'README.txt'), readme + 'Built on Ubuntu 22.04 (x64) or Ubuntu 24.04 (arm64).\nRequires glibc 2.35+ (x64) or 2.39+ (arm64), a graphical X11/Wayland session, OpenGL, D-Bus, and an unlocked Secret Service keyring (e.g. GNOME Keyring).\nExtract the archive, then run ./kitlane from its folder. Keep kitlane-agent beside it. No root access required.\nDo not extract into a world-writable folder such as /tmp: Kitlane refuses to start the agent there.\nDebian/Ubuntu runtime packages: libdbus-1-3 libxkbcommon0 libwayland-client0 libegl1 libgl1 gnome-keyring xdg-utils\nLinux inventory currently covers Flatpak applications only.\n');
  const archive = path.join(output, `${name}.tar.gz`);
  run('tar', ['-czf', archive, '-C', staging, name]);
  const listing = execFileSync('tar', ['-tzf', archive], { encoding: 'utf8' });
  const missing = missingArchiveEntries(listing, name);
  assert.deepEqual(missing, [], `Archive is missing ${missing.join(', ')}`);
}
console.log(`Packaged ${name} (${BINARIES.join(', ')}) with account service ${api.origin}`);
