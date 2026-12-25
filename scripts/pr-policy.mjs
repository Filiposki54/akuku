#!/usr/bin/env node
// Deterministic PR policy checks moved up from AGENTS.md / review-checklist.md:
// 1. Sensitive paths (security, pairing, TLS, WebRTC, packaging, releases, CI) require
//    the `needs-maintainer` label and forbid GitHub auto-merge.
// 2. Added lines in tests must not introduce blind sleep / Start-Sleep polling unless
//    explicitly justified with `sleep-ok: <reason>`.
// 3. Scripts must not introduce blanket `pkill`/`killall` against `akuku` or `adb`.
// 4. PRs touching code/packaging/CI must declare a `Final tested SHA:` matching HEAD. On a PR that
//    needs no maintainer, clean merges of main may follow the tested commit.
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const SENSITIVE_EXACT = new Set([
  'src/crypto.rs',
  'src/rtc.rs',
  'src/server.rs',
  'src/setup.rs',
  'src/update.rs',
  'src/iphone.rs',
  'src/network.rs',
  'src/adb.rs',
  'src/fast.rs',
  'src/tools.rs',
  'site/install.sh',
  'scripts/public-check.sh',
  'scripts/pr-policy.mjs',
]);

const SENSITIVE_PREFIXES = ['packaging/', '.github/', '.claude/hooks/'];

// Tests that no package contains; CI runs them on finished packages. List exact files only, so a new
// file in packaging/ stays sensitive. test-camera.html is also the camera page of the release test in
// the maintainer's VM: a wrong edit can spoil that verdict, but not a package.
// These stay sensitive on purpose:
// - test-install.sh and test-install-usb.sh run in the job that then uploads the Linux package;
// - test-windows.sh and test-windows.ps1 give the release verdict on the maintainer's machine;
// - test-windows-cameras.ps1 checks that the elevated installer refuses untrusted files.
const ROUTINE_TESTS = new Set([
  'packaging/test-camera.html',
  'packaging/test-linux-camera.sh',
  'packaging/test-windows-apps.py',
]);

const MAIN_REF = 'refs/remotes/origin/main';
const EMPTY_TREE = '4b825dc642cb6eb9a060e54bf8d69288fbee4904';

const CODE_PREFIXES = [
  'src/',
  'camera/',
  'packaging/',
  '.github/',
  'scripts/',
  '.agents/skills/verify-akuku/',
];
const CODE_EXACT = new Set(['Cargo.toml', 'Cargo.lock']);

export function isSensitivePath(path) {
  if (ROUTINE_TESTS.has(path)) return false;
  return SENSITIVE_EXACT.has(path) || SENSITIVE_PREFIXES.some((p) => path.startsWith(p));
}

export function isCodePath(path) {
  return CODE_EXACT.has(path) || CODE_PREFIXES.some((p) => path.startsWith(p));
}

export function isTestFile(path) {
  return (
    path.startsWith('packaging/test-') ||
    (path.startsWith('.agents/skills/verify-akuku/') && /\.(mjs|sh)$/.test(path))
  );
}

export function isScriptFile(path) {
  if (path === 'scripts/pr-policy.mjs' || path === 'scripts/pr-policy.test.mjs') return false;
  return (
    path === 'site/install.sh' ||
    path.startsWith('packaging/') ||
    path.startsWith('scripts/') ||
    path.startsWith('.agents/')
  );
}

// Parses unified diff (`git diff -U0`) into added lines with their new-file line numbers.
export function parseAddedLines(diffText) {
  const out = [];
  let file = null;
  let lineNo = 0;
  for (const raw of diffText.split('\n')) {
    if (raw.startsWith('+++ b/')) {
      file = raw.slice(6);
      continue;
    }
    if (raw.startsWith('+++ /dev/null')) {
      file = null;
      continue;
    }
    const hunk = raw.match(/^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@/);
    if (hunk) {
      lineNo = Number(hunk[1]);
      continue;
    }
    if (!file) continue;
    if (raw.startsWith('+') && !raw.startsWith('+++')) {
      out.push({ file, lineNo, text: raw.slice(1) });
      lineNo += 1;
    } else if (!raw.startsWith('-') && !raw.startsWith('\\')) {
      lineNo += 1;
    }
  }
  return out;
}

export function cargoVersionChanged(addedLines, readFile) {
  const cargoAdded = addedLines.filter((l) => l.file === 'Cargo.toml');
  if (cargoAdded.length === 0) return false;
  const content = readFile('Cargo.toml');
  if (!content) return false;
  let inPackage = false;
  const packageLines = new Set();
  for (const [idx, line] of content.split('\n').entries()) {
    const trimmed = line.trim();
    if (trimmed.startsWith('[')) {
      inPackage = trimmed === '[package]';
    } else if (inPackage) {
      packageLines.add(idx + 1);
    }
  }
  return cargoAdded.some(
    (l) => packageLines.has(l.lineNo) && /^\s*version\s*=\s*"/.test(l.text),
  );
}

export function phoneSecurityChanged(diffText) {
  let file = null;
  const pattern = /\b(?:RTCPeerConnection|DirectSocket|requiresConfirmation|isTrusted|trustedFingerprints|untrust)\b|ice-ufrag|ice-pwd/;
  for (const raw of diffText.split('\n')) {
    if (raw.startsWith('+++ b/')) {
      file = raw.slice(6);
      continue;
    }
    if (raw.startsWith('+++ /dev/null')) {
      file = null;
      continue;
    }
    if (file !== 'src/phone.html') continue;
    if ((raw.startsWith('+') && !raw.startsWith('+++')) || (raw.startsWith('-') && !raw.startsWith('---'))) {
      if (pattern.test(raw.slice(1))) return true;
    }
  }
  return false;
}

function firstCfgTestLine(content) {
  const lines = content.split('\n');
  for (let i = 0; i < lines.length; i += 1) {
    if (/^\s*#\[cfg\(test\)\]/.test(lines[i])) return i + 1;
  }
  return Infinity;
}

function hasBlindSleep(file, text) {
  if (/sleep-ok:\s*\S/.test(text)) return false;
  const trimmed = text.trim();
  if (trimmed.startsWith('//') || trimmed.startsWith('#')) return false;
  if (/\b(?:thread::sleep|tokio::time::sleep|time\.sleep|Start-Sleep)\b/.test(text)) {
    return true;
  }
  if (/\bawait\s+sleep\s*\(/.test(text)) {
    return true;
  }
  if (file.endsWith('.sh') && /(?:^\s*|[;&|]\s*)sleep\s+[0-9]/.test(text)) {
    return true;
  }
  return false;
}

function hasBlanketKill(text) {
  const trimmed = text.trim();
  if (trimmed.startsWith('#') || trimmed.startsWith('//')) return false;
  return /\b(?:pkill|killall)\b[^\n]*\b(?:akuku|adb)\b/.test(text);
}

// True when only clean merges of main follow `tested` on the way to `head`. Git repeats every merge:
// a conflict is an error, an extra edit gives another tree. The merged commit must have been the tip
// of main (first parents), not a commit of a branch merged there. The empty attribute source keeps a
// `merge=union` in .gitattributes from hiding a conflict. Any git error means false.
export function onlyCleanMainMerges(tested, head, cwd = process.cwd()) {
  const git = (...args) =>
    execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim();
  try {
    const mainTips = new Set(git('rev-list', '--first-parent', MAIN_REF).split('\n'));
    let commit = git('rev-parse', '--verify', `${head}^{commit}`);
    while (!commit.startsWith(tested.toLowerCase())) {
      const [, branch, main, ...others] = git('rev-list', '--parents', '-n', '1', commit).split(' ');
      if (!mainTips.has(main) || others.length > 0) return false;
      const cleanTree = git(`--attr-source=${EMPTY_TREE}`, 'merge-tree', '--write-tree', branch, main);
      if (cleanTree !== git('rev-parse', `${commit}^{tree}`)) return false;
      commit = branch;
    }
    return true;
  } catch {
    return false;
  }
}

export function checkPolicy({
  changedFiles,
  diffText,
  readFile,
  labels = null,
  autoMerge = false,
  prBody = null,
  headSha = null,
  cleanMainMerges = onlyCleanMainMerges,
}) {
  const errors = [];
  const added = parseAddedLines(diffText);

  // 1. Sensitive paths -> needs-maintainer label and no auto-merge.
  const sensitive = changedFiles.filter(isSensitivePath);
  if (cargoVersionChanged(added, readFile)) {
    sensitive.push('Cargo.toml (version bump)');
  }
  if (phoneSecurityChanged(diffText)) {
    sensitive.push('src/phone.html (WebRTC/pairing)');
  }
  if (sensitive.length > 0 && labels !== null) {
    if (!labels.includes('needs-maintainer')) {
      errors.push(
        `sensitive paths changed (${sensitive.join(', ')}): add the 'needs-maintainer' label and a one-line comment explaining why`,
      );
    }
    if (autoMerge) {
      errors.push(
        `sensitive paths changed (${sensitive.join(', ')}): auto-merge is not allowed; disable auto-merge and let the maintainer merge`,
      );
    }
  }

  // 2. No blind sleep / Start-Sleep in added test lines.
  const cfgTestCache = new Map();
  for (const { file, lineNo, text } of added) {
    let checkSleep = isTestFile(file);
    if (!checkSleep && (file.startsWith('src/') || file.startsWith('camera/')) && file.endsWith('.rs')) {
      if (!cfgTestCache.has(file)) {
        const content = readFile(file);
        cfgTestCache.set(file, content ? firstCfgTestLine(content) : Infinity);
      }
      checkSleep = lineNo >= cfgTestCache.get(file);
    }
    if (checkSleep && hasBlindSleep(file, text)) {
      errors.push(
        `${file}:${lineNo}: blind sleep in test (${text.trim()}); wait on state/event instead, or add 'sleep-ok: <reason>' if timing itself is under test`,
      );
    }
    if (isScriptFile(file) && hasBlanketKill(text)) {
      errors.push(
        `${file}:${lineNo}: blanket pkill/killall of akuku/adb is forbidden (never kill the maintainer's Akuku or a foreign adb)`,
      );
    }
  }

  // 3. Final tested SHA matches HEAD when PR touches code/packaging/CI. Clean merges of main may
  // follow it only when neither the paths nor the label say that the maintainer must merge.
  const routine = sensitive.length === 0 && labels !== null && !labels.includes('needs-maintainer');
  if (prBody !== null && headSha && changedFiles.some(isCodePath)) {
    const m = prBody.match(/Final tested SHA:\s*`?([0-9a-fA-F]{7,40})`?/);
    if (!m) {
      errors.push(
        `PR body must include 'Final tested SHA: <sha>' matching ${headSha.slice(0, 7)} (re-verify on the final pushed commit)`,
      );
    } else if (
      !headSha.toLowerCase().startsWith(m[1].toLowerCase()) &&
      !(routine && cleanMainMerges(m[1], headSha))
    ) {
      errors.push(
        `Final tested SHA (${m[1]}) does not match PR head (${headSha.slice(0, 7)}); re-verify and update the PR body` +
          (routine ? ' (only clean merges of main may follow the tested commit)' : ''),
      );
    }
  }

  return errors;
}

// `-z` keeps git from quoting a path with special characters, which would hide its folder.
export function changedFilesBetween(base, head, cwd = process.cwd()) {
  return execFileSync('git', ['diff', '-z', '--name-only', '--no-renames', `${base}...${head}`], {
    cwd,
    encoding: 'utf8',
  })
    .split('\0')
    .filter(Boolean);
}

function main() {
  const args = process.argv.slice(2);
  let base;
  let head;
  if (args[0] === '--range' && args[1] && args[2]) {
    [, base, head] = args;
  } else {
    console.error('usage: scripts/pr-policy.mjs --range <base-sha> <head-sha>');
    process.exit(2);
  }

  const changedFiles = changedFilesBetween(base, head);

  const diffText = execFileSync('git', ['diff', '-U0', `${base}...${head}`], {
    encoding: 'utf8',
    maxBuffer: 20 * 1024 * 1024,
  });

  const readFile = (path) => {
    try {
      return readFileSync(path, 'utf8');
    } catch {
      return null;
    }
  };

  let labels = null;
  if (process.env.PR_LABELS !== undefined) {
    const raw = process.env.PR_LABELS.trim();
    labels = raw.startsWith('[') ? JSON.parse(raw) : raw.split(/[,\n]/).map((s) => s.trim()).filter(Boolean);
  }
  const autoMerge = process.env.PR_AUTO_MERGE === 'true';
  const prBody = process.env.PR_BODY !== undefined ? process.env.PR_BODY : null;
  const headSha = process.env.PR_HEAD_SHA || head;

  const errors = checkPolicy({
    changedFiles,
    diffText,
    readFile,
    labels,
    autoMerge,
    prBody,
    headSha,
  });

  if (errors.length > 0) {
    for (const e of errors) console.error(`pr-policy: ${e}`);
    process.exit(1);
  }
  console.log(`pr-policy: ok (${changedFiles.length} file(s) checked)`);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  main();
}
