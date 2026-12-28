// Pure packaging-layout checks. Run with: node --test app/installer/package-layout.test.mjs
// Imports only package-layout.mjs; package.mjs builds and packages as a side effect.
import assert from 'node:assert/strict';
import test from 'node:test';
import {
  AGENT_PROBE,
  BINARIES,
  cargoBuildArgs,
  codesignSteps,
  executables,
  infoPlist,
  missingArchiveEntries,
  packageName,
  readme,
  requiredArchiveEntries,
} from './package-layout.mjs';

test('both binaries are built in one locked release build', () => {
  assert.deepEqual(BINARIES, ['kitlane', 'kitlane-agent']);
  assert.deepEqual(cargoBuildArgs(), ['build', '--release', '--locked', '--bin', 'kitlane', '--bin', 'kitlane-agent']);
});

test('package names are validated', () => {
  assert.equal(packageName('1.2.3', 'darwin', 'arm64'), 'Kitlane-1.2.3-macOS-arm64');
  assert.equal(packageName('1.2.3', 'linux', 'x64'), 'Kitlane-1.2.3-Linux-x64');
  assert.throws(() => packageName('1.2', 'linux', 'x64'));
  assert.throws(() => packageName('1.2.3-beta', 'linux', 'x64'));
  assert.throws(() => packageName('1.2.3', 'win32', 'x64'));
  assert.throws(() => packageName('1.2.3', 'linux', 'ia32'));
});

test('macOS bundle carries the agent beside the UI executable', () => {
  assert.deepEqual(executables('darwin'), [
    { binary: 'kitlane', path: 'Kitlane.app/Contents/MacOS/kitlane', mode: 0o755 },
    { binary: 'kitlane-agent', path: 'Kitlane.app/Contents/MacOS/kitlane-agent', mode: 0o755 },
  ]);
  // The UI remains the bundle's main executable.
  assert.match(infoPlist('1.2.3'), /<key>CFBundleExecutable<\/key><string>kitlane<\/string>/);
});

test('Linux archive carries the agent beside the UI executable', () => {
  const name = 'Kitlane-1.2.3-Linux-x64';
  assert.deepEqual(executables('linux', name).map(item => item.path), [`${name}/kitlane`, `${name}/kitlane-agent`]);
  assert.ok(executables('linux', name).every(item => item.mode === 0o755));
  assert.deepEqual(requiredArchiveEntries(name), [`${name}/kitlane`, `${name}/kitlane-agent`]);
  assert.throws(() => executables('linux'));
});

test('nested executables are signed before the bundle and verified after it', () => {
  const steps = codesignSteps();
  const agent = 'Kitlane.app/Contents/MacOS/kitlane-agent';
  const index = args => steps.findIndex(step => JSON.stringify(step) === JSON.stringify(args));
  const signAgent = index(['--force', '--sign', '-', agent]);
  const signBundle = index(['--force', '--sign', '-', 'Kitlane.app']);
  const verifyAgent = index(['--verify', '--strict', agent]);
  const verifyBundle = index(['--verify', '--deep', '--strict', 'Kitlane.app']);
  assert.ok(signAgent >= 0 && signBundle >= 0 && verifyAgent >= 0 && verifyBundle >= 0);
  assert.ok(signAgent < signBundle, 'agent must be signed before the bundle');
  assert.ok(signBundle < verifyAgent && signBundle < verifyBundle, 'verification follows all signing');
  assert.equal(steps.length, 4);
  // Ad-hoc only; no identity, entitlements or --deep signing.
  for (const step of steps.filter(step => step.includes('--sign'))) assert.deepEqual(step.slice(0, 3), ['--force', '--sign', '-']);
});

test('archive listings are checked for both executables', () => {
  const name = 'Kitlane-1.2.3-Linux-arm64';
  const full = `${name}/\n${name}/kitlane\n${name}/kitlane-agent\n${name}/README.txt\n`;
  assert.deepEqual(missingArchiveEntries(full, name), []);
  assert.deepEqual(missingArchiveEntries(full.replaceAll(`${name}/`, `./${name}/`), name), []);
  assert.deepEqual(missingArchiveEntries(`${name}/kitlane\r\n${name}/README.txt\r\n`, name), [`${name}/kitlane-agent`]);
  // A similarly named file elsewhere does not count.
  assert.deepEqual(missingArchiveEntries(`${name}/kitlane\nother/kitlane-agent\n`, name), [`${name}/kitlane-agent`]);
});

test('agent probe expects the documented rejection exit code', () => {
  assert.deepEqual(AGENT_PROBE, { args: ['--packaging-probe'], status: 2 });
  assert.ok(!AGENT_PROBE.args.includes('--background'), 'the probe must never start maintenance');
});

test('readme states the on-demand agent and unverified managers', () => {
  const mac = readme('1.2.3', 'https://example.test', 'darwin');
  const linux = readme('1.2.3', 'https://example.test', 'linux');
  for (const text of [mac, linux]) {
    assert.match(text, /kitlane-agent runs only when you confirm an install/);
    assert.match(text, /not registered to start at login/);
  }
  assert.match(mac, /Homebrew installs are not yet verified on a real Mac/);
  assert.match(linux, /Flatpak installs are not yet verified on a real Linux computer/);
});
