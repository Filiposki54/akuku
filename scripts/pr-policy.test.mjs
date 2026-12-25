import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { changedFilesBetween, checkPolicy, isSensitivePath, onlyCleanMainMerges } from './pr-policy.mjs';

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

test('in packaging/ only an edit of the camera test page needs no maintainer', () => {
  const errorsFor = (...changedFiles) =>
    checkPolicy({ changedFiles, diffText: '', readFile: () => '', labels: [], autoMerge: true, prBody: VALID_BODY, headSha: HEAD });

  assert.deepEqual(errorsFor('packaging/test-camera.html'), []);
  for (const file of [
    'packaging/test-linux-camera.sh',
    'packaging/test-windows-apps.py',
    'packaging/test-install.sh',
    'packaging/test-install-usb.sh',
    'packaging/test-windows.sh',
    'packaging/test-windows.ps1',
    'packaging/test-windows-cameras.ps1',
    'packaging/test-new.sh',
    'packaging/test-camera.html.sh',
    'packaging/READ-ME-FIRST.txt',
    'src/crypto.rs',
  ]) {
    assert.equal(errorsFor(file).length, 2, file);
    assert.equal(errorsFor('packaging/test-camera.html', file).length, 2, `${file} with the camera page`);
  }
});

test('turning the camera test page into a symlink needs the maintainer', (t) => {
  const repo = new Repo(t);
  repo.commit('page', { 'packaging/test-camera.html': 'x\n' });
  rmSync(join(repo.dir, 'packaging/test-camera.html'));
  symlinkSync('/etc/hostname', join(repo.dir, 'packaging/test-camera.html'));
  repo.commit('symlink', {});
  const errors = checkPolicy({
    changedFiles: changedFilesBetween('HEAD^', 'HEAD', repo.dir),
    diffText: repo.git('diff', '-U0', 'HEAD^...HEAD'),
    readFile: () => '',
    labels: [],
  });
  assert.match(errors.join(), /sensitive paths changed \(packaging\/test-camera\.html\)/);
});

test('a path with special characters stays sensitive', (t) => {
  const repo = new Repo(t);
  repo.commit('odd name', { 'packaging/t\u00e9st.txt': 'x\n' });
  const files = changedFilesBetween('HEAD^', 'HEAD', repo.dir);
  assert.deepEqual(files.filter(isSensitivePath), ['packaging/t\u00e9st.txt']);
});

// A repository with a tested commit on `pr`, while main has moved on without touching the same lines.
class Repo {
  constructor(t) {
    this.dir = mkdtempSync(join(tmpdir(), 'pr-policy-'));
    t.after(() => rmSync(this.dir, { recursive: true, force: true }));
    this.git('init', '-q', '-b', 'main');
    this.commit('base', { 'src/draw.rs': 'one\ntwo\nthree\nfour\nfive\n' });
    this.git('switch', '-q', '-c', 'pr');
    this.tested = this.commit('work', { 'src/draw.rs': 'ONE\ntwo\nthree\nfour\nfive\n' });
    this.onMain('main 1', { 'src/draw.rs': 'one\ntwo\nthree\nfour\nFIVE\n' });
  }

  git(...args) {
    const config = ['user.name=t', 'user.email=t@example.com', 'commit.gpgsign=false', 'core.hooksPath=/dev/null'];
    return execFileSync('git', [...config.flatMap((c) => ['-c', c]), ...args], {
      cwd: this.dir,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    }).trim();
  }

  commit(message, files) {
    for (const [path, text] of Object.entries(files)) {
      mkdirSync(dirname(join(this.dir, path)), { recursive: true });
      writeFileSync(join(this.dir, path), text);
    }
    this.git('add', '-A');
    this.git('commit', '-q', '-m', message);
    return this.git('rev-parse', 'HEAD');
  }

  onMain(message, files) {
    this.git('switch', '-q', 'main');
    this.commit(message, files);
    this.git('update-ref', 'refs/remotes/origin/main', 'main');
    this.git('switch', '-q', 'pr');
  }

  merge(...args) {
    this.git('merge', '-q', '--no-edit', ...args);
  }

  errors({ tested = this.tested, changedFiles = ['src/draw.rs'], labels = [] } = {}) {
    return checkPolicy({
      changedFiles,
      diffText: '',
      readFile: () => '',
      labels,
      prBody: `- Final tested SHA: \`${tested}\``,
      headSha: this.git('rev-parse', 'HEAD'),
      cleanMainMerges: (sha, head) => onlyCleanMainMerges(sha, head, this.dir),
    });
  }
}

test('clean merges of main may follow the tested commit', (t) => {
  const repo = new Repo(t);
  repo.merge('main');
  assert.deepEqual(repo.errors(), []);

  repo.onMain('main 2', { 'src/other.rs': 'x\n' });
  repo.merge('main');
  assert.deepEqual(repo.errors(), []);
  assert.deepEqual(repo.errors({ tested: repo.tested.slice(0, 7) }), []);
});

test('clean merges of main do not excuse a PR that needs the maintainer', (t) => {
  const repo = new Repo(t);
  repo.merge('main');
  const stale = /does not match PR head/;
  assert.match(repo.errors({ changedFiles: ['src/crypto.rs'], labels: ['needs-maintainer'] }).join(), stale);
  assert.match(repo.errors({ changedFiles: ['src/crypto.rs'] }).join(), stale);
  assert.match(repo.errors({ labels: ['needs-maintainer'] }).join(), stale);
  assert.match(repo.errors({ labels: null }).join(), stale);
});

test('any other commit after the tested one needs a new test', (t) => {
  const cases = {
    'a commit titled like a merge': (repo) => {
      repo.commit("Merge branch 'main' into pr", { 'src/new.rs': 'x\n' });
    },
    'an edit inside the merge commit': (repo) => {
      repo.merge('--no-commit', 'main');
      repo.commit("Merge branch 'main' into pr", { 'src/new.rs': 'x\n' });
    },
    'a merge that drops the changes of main': (repo) => repo.merge('-s', 'ours', 'main'),
    'a conflict resolved by hand': (repo) => {
      repo.onMain('conflict', { 'src/draw.rs': 'uno\ntwo\nthree\nfour\nFIVE\n' });
      assert.throws(() => repo.merge('main'));
      repo.commit("Merge branch 'main' into pr", { 'src/draw.rs': 'ONE\ntwo\nthree\nfour\nFIVE\n' });
    },
    'a conflict committed with its markers': (repo) => {
      repo.onMain('conflict', { 'src/draw.rs': 'uno\ntwo\nthree\nfour\nFIVE\n' });
      const parents = [repo.git('rev-parse', 'pr'), repo.git('rev-parse', 'main')];
      let tree;
      assert.throws(
        () => repo.git('merge-tree', '--write-tree', ...parents),
        ({ status, stdout }) => {
          tree = stdout.split('\n')[0];
          return status === 1;
        },
      );
      const flags = parents.flatMap((p) => ['-p', p]);
      repo.git('reset', '-q', '--hard', repo.git('commit-tree', tree, ...flags, '-m', 'merge'));
    },
    'a conflict hidden by merge=union': (repo) => {
      repo.tested = repo.commit('attributes', { '.gitattributes': '* merge=union\n' });
      repo.onMain('conflict', { 'src/draw.rs': 'uno\ntwo\nthree\nfour\nFIVE\n' });
      repo.merge('main');
    },
    'a conflict caused by -merge and resolved by hand': (repo) => {
      repo.tested = repo.commit('attributes', { '.gitattributes': 'src/draw.rs -merge\n' });
      assert.throws(() => repo.merge('main'));
      repo.commit("Merge branch 'main' into pr", { 'src/draw.rs': 'ONE\ntwo\nthree\nfour\nFIVE\n' });
    },
    'a merge of a branch that is not main': (repo) => {
      repo.git('switch', '-q', '-c', 'side', 'main');
      repo.commit('side', { 'src/side.rs': 'x\n' });
      repo.git('switch', '-q', 'pr');
      repo.merge('side');
    },
    'a branch that main merged and reverted': (repo) => {
      repo.git('switch', '-q', '-c', 'side', 'main');
      repo.commit('side', { 'src/side.rs': 'x\n' });
      repo.git('switch', '-q', 'main');
      repo.merge('--no-ff', 'side');
      repo.git('revert', '--no-edit', '-m', '1', 'HEAD');
      repo.git('update-ref', 'refs/remotes/origin/main', 'main');
      repo.git('switch', '-q', 'pr');
      repo.merge('side');
    },
    'a third parent': (repo) => {
      repo.merge('main');
      const other = repo.git('commit-tree', 'HEAD^{tree}', '-m', 'other');
      const parents = ['HEAD^1', 'HEAD^2', other].flatMap((p) => ['-p', p]);
      repo.git('reset', '-q', '--hard', repo.git('commit-tree', 'HEAD^{tree}', ...parents, '-m', 'merge'));
    },
    'a commit between two clean merges': (repo) => {
      repo.merge('main');
      repo.commit('more work', { 'src/new.rs': 'x\n' });
      repo.onMain('main 2', { 'src/other.rs': 'x\n' });
      repo.merge('main');
    },
    'a tested commit from elsewhere': (repo) => {
      repo.merge('main');
      repo.tested = repo.git('rev-parse', 'main');
    },
  };
  for (const [name, change] of Object.entries(cases)) {
    const repo = new Repo(t);
    change(repo);
    assert.match(repo.errors().join(), /does not match PR head/, name);
  }
});
