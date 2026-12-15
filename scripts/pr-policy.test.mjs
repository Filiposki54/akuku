import assert from 'node:assert/strict';
import test from 'node:test';
import { checkPolicy } from './pr-policy.mjs';

const HEAD = '1234567890abcdef1234567890abcdef12345678';
const VALID_BODY = `## Verification\n- Final tested SHA: \`1234567\`\n`;

test('sensitive path requires needs-maintainer label and blocks auto-merge', () => {
  const noLabel = checkPolicy({
    changedFiles: ['src/crypto.rs'],
    diffText: '',
    readFile: () => '',
    labels: [],
    autoMerge: false,
    prBody: VALID_BODY,
    headSha: HEAD,
  });
  assert.equal(noLabel.length, 1);
  assert.match(noLabel[0], /needs-maintainer/);

  const withAuto = checkPolicy({
    changedFiles: ['.github/workflows/build.yml'],
    diffText: '',
    readFile: () => '',
    labels: ['needs-maintainer'],
    autoMerge: true,
    prBody: VALID_BODY,
    headSha: HEAD,
  });
  assert.equal(withAuto.length, 1);
  assert.match(withAuto[0], /auto-merge/);

  const ok = checkPolicy({
    changedFiles: ['packaging/linux.sh'],
    diffText: '',
    readFile: () => '',
    labels: ['needs-maintainer'],
    autoMerge: false,
    prBody: VALID_BODY,
    headSha: HEAD,
  });
  assert.deepEqual(ok, []);
});

test('Cargo.toml version bump is treated as sensitive, dependency update is not', () => {
  const cargoToml = '[package]\nname = "akuku"\nversion = "0.8.1"\n\n[dependencies]\nserde = "1.0"\n';
  const versionDiff = [
    '+++ b/Cargo.toml',
    '@@ -3,1 +3,1 @@',
    '+version = "0.8.1"',
  ].join('\n');
  const depDiff = [
    '+++ b/Cargo.toml',
    '@@ -6,1 +6,1 @@',
    '+serde = "1.0"',
  ].join('\n');

  const bumpErr = checkPolicy({
    changedFiles: ['Cargo.toml'],
    diffText: versionDiff,
    readFile: () => cargoToml,
    labels: [],
    autoMerge: false,
    prBody: VALID_BODY,
    headSha: HEAD,
  });
  assert.equal(bumpErr.length, 1);
  assert.match(bumpErr[0], /Cargo\.toml \(version bump\)/);

  const depOk = checkPolicy({
    changedFiles: ['Cargo.toml'],
    diffText: depDiff,
    readFile: () => cargoToml,
    labels: [],
    autoMerge: true,
    prBody: VALID_BODY,
    headSha: HEAD,
  });
  assert.deepEqual(depOk, []);
});

test('sleep lint catches added sleeps in tests, ignores production code and sleep-ok opt-out', () => {
  const rsFile = [
    'fn prod() {',
    '    std::thread::sleep(Duration::from_millis(10));',
    '}',
    '#[cfg(test)]',
    'mod tests {',
    '    fn t1() {',
    '        std::thread::sleep(Duration::from_secs(1));',
    '    }',
    '    fn t2() {',
    '        std::thread::sleep(Duration::from_secs(1)); // sleep-ok: tests timeout',
    '    }',
    '}',
  ].join('\n');

  const diffProdOnly = [
    '+++ b/src/window.rs',
    '@@ -2,0 +2,1 @@',
    '+    std::thread::sleep(Duration::from_millis(10));',
  ].join('\n');
  assert.deepEqual(
    checkPolicy({
      changedFiles: ['src/window.rs'],
      diffText: diffProdOnly,
      readFile: () => rsFile,
      labels: [],
      prBody: VALID_BODY,
      headSha: HEAD,
    }),
    [],
  );

  const diffTestSleep = [
    '+++ b/src/window.rs',
    '@@ -7,0 +7,1 @@',
    '+        std::thread::sleep(Duration::from_secs(1));',
    '@@ -10,0 +10,1 @@',
    '+        std::thread::sleep(Duration::from_secs(1)); // sleep-ok: tests timeout',
  ].join('\n');
  const errs = checkPolicy({
    changedFiles: ['src/window.rs'],
    diffText: diffTestSleep,
    readFile: () => rsFile,
    labels: [],
    prBody: VALID_BODY,
    headSha: HEAD,
  });
  assert.equal(errs.length, 1);
  assert.match(errs[0], /src\/window\.rs:7/);

  const psDiff = [
    '+++ b/packaging/test-windows.ps1',
    '@@ -10,0 +10,1 @@',
    '+Start-Sleep 5',
  ].join('\n');
  const psErrs = checkPolicy({
    changedFiles: ['packaging/test-windows.ps1'],
    diffText: psDiff,
    readFile: () => '',
    labels: ['needs-maintainer'],
    prBody: VALID_BODY,
    headSha: HEAD,
  });
  assert.equal(psErrs.length, 1);
  assert.match(psErrs[0], /Start-Sleep/);

  const shDiff = [
    '+++ b/packaging/test-windows.sh',
    '@@ -40,0 +40,1 @@',
    '+  sleep 5',
  ].join('\n');
  const shErrs = checkPolicy({
    changedFiles: ['packaging/test-windows.sh'],
    diffText: shDiff,
    readFile: () => '',
    labels: ['needs-maintainer'],
    prBody: VALID_BODY,
    headSha: HEAD,
  });
  assert.equal(shErrs.length, 1);
  assert.match(shErrs[0], /sleep 5/);
});

test('src/phone.html WebRTC/pairing edits are sensitive while plain UI edits are not', () => {
  const rtcDiff = [
    '+++ b/src/phone.html',
    '@@ -1198,1 +1198,1 @@',
    '+const pc = new RTCPeerConnection({});',
  ].join('\n');
  const rtcErrs = checkPolicy({
    changedFiles: ['src/phone.html'],
    diffText: rtcDiff,
    readFile: () => '',
    labels: [],
    autoMerge: true,
    prBody: VALID_BODY,
    headSha: HEAD,
  });
  assert.equal(rtcErrs.length, 2);
  assert.match(rtcErrs[0], /src\/phone\.html \(WebRTC\/pairing\)/);

  const cssDiff = [
    '+++ b/src/phone.html',
    '@@ -10,1 +10,1 @@',
    '+body { color: #fff; }',
  ].join('\n');
  assert.deepEqual(
    checkPolicy({
      changedFiles: ['src/phone.html'],
      diffText: cssDiff,
      readFile: () => '',
      labels: [],
      autoMerge: true,
      prBody: VALID_BODY,
      headSha: HEAD,
    }),
    [],
  );
});

test('blanket pkill/killall of akuku or adb in scripts and site/install.sh is rejected', () => {
  const diff = [
    '+++ b/site/install.sh',
    '@@ -2,0 +2,1 @@',
    '+pkill -f adb',
  ].join('\n');
  const errs = checkPolicy({
    changedFiles: ['site/install.sh'],
    diffText: diff,
    readFile: () => '',
    labels: ['needs-maintainer'],
    prBody: VALID_BODY,
    headSha: HEAD,
  });
  assert.equal(errs.length, 1);
  assert.match(errs[0], /pkill\/killall/);
});

test('Final tested SHA is enforced for code PRs and skipped for docs-only PRs', () => {
  const badSha = checkPolicy({
    changedFiles: ['src/draw.rs'],
    diffText: '',
    readFile: () => '',
    labels: [],
    prBody: '- Final tested SHA: `deadbee`',
    headSha: HEAD,
  });
  assert.equal(badSha.length, 1);
  assert.match(badSha[0], /does not match PR head/);

  const placeholder = checkPolicy({
    changedFiles: ['src/draw.rs'],
    diffText: '',
    readFile: () => '',
    labels: [],
    prBody: '- Final tested SHA: `<sha>`',
    headSha: HEAD,
  });
  assert.equal(placeholder.length, 1);

  const docsOnly = checkPolicy({
    changedFiles: ['docs/testing.md'],
    diffText: '',
    readFile: () => '',
    labels: [],
    prBody: 'Docs update',
    headSha: HEAD,
  });
  assert.deepEqual(docsOnly, []);
});
