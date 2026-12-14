// Checks features.json against the code and against verify's result.txt files.
//   node features.mjs                      every feature has a check, and every cargo test and CI job it names exists
//   node features.mjs result.txt [...]     also: every e2e check passed (not failed, not skipped) in each result file,
//                                          and none is unlisted. A "desktop" feature's checks may skip in a file
//                                          (an older Akuku) when they pass in another.
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '../../..');
const { features } = JSON.parse(readFileSync(join(here, 'features.json'), 'utf8'));
const results = process.argv.slice(2).map((f) => ({ file: f, text: readFileSync(f, 'utf8') }));
const errors = [];
const e2e = new Set();
const seen = new Set();

class Check {
  static cargo(spec) {
    const [file, test] = spec.split('::');
    const path = join(root, file);
    if (!existsSync(path)) return `no file ${file}`;
    const lines = readFileSync(path, 'utf8').split('\n');
    const at = lines.findIndex((l) => new RegExp(`^\\s*fn ${test}\\(`).test(l));
    if (at < 0) return `no test fn ${test} in ${file}`;
    const attrs = lines.slice(Math.max(0, at - 3), at).join('\n');
    if (!attrs.includes('#[test]')) return `${file}::${test} is not a #[test]`;
    if (attrs.includes('#[ignore')) return `${file}::${test} is #[ignore]d, so CI never runs it`;
    return null;
  }

  static job(spec) {
    const [workflow, job] = spec.split('/');
    const path = join(root, '.github/workflows', `${workflow}.yml`);
    if (!existsSync(path)) return `no workflow ${workflow}.yml`;
    return new RegExp(`^  ${job}:`, 'm').test(readFileSync(path, 'utf8')) ? null : `no job ${job} in ${workflow}.yml`;
  }

  static e2e(id, desktop) {
    e2e.add(id);
    let passed = false;
    for (const r of results) {
      const esc = id.replace(/[.*+?^${}()|[\]\\/]/g, '\\$&');
      if (new RegExp(`^FAIL: \\[${esc}\\]`, 'm').test(r.text)) return `${id} failed in ${r.file}`;
      const skip = r.text.match(new RegExp(`^SKIP: \\[${esc}\\] (.*)$`, 'm'));
      if (skip && desktop) continue;
      if (skip) return `${id} was skipped in ${r.file} (${skip[1]}); a skipped check does not count as a pass`;
      if (!new RegExp(`^PASS: \\[${esc}\\]`, 'm').test(r.text)) return `${id} did not run in ${r.file}`;
      passed = true;
    }
    return passed || !results.length ? null : `${id} was skipped in every result file; a skipped check does not count as a pass`;
  }
}

for (const f of features) {
  if (seen.has(f.id)) errors.push(`${f.id}: listed twice`);
  seen.add(f.id);
  if (!f.what) errors.push(`${f.id}: says nothing about what it is`);
  if (!Array.isArray(f.checks) || f.checks.length === 0) {
    errors.push(`${f.id}: has no automated check`);
    continue;
  }
  for (const c of f.checks) {
    const [kind, ...rest] = c.split('/');
    const spec = rest.join('/');
    const err = kind === 'cargo' ? Check.cargo(spec) : kind === 'job' ? Check.job(spec) : kind === 'e2e' ? Check.e2e(spec, f.desktop === true)
      : `unknown check kind "${kind}"`;
    if (err) errors.push(`${f.id}: ${err}`);
  }
}

// A scenario nobody maps to a feature is either dead or a feature missing from the list.
for (const r of results) {
  for (const [, id] of r.text.matchAll(/^(?:PASS|FAIL|SKIP): \[([^\]]+)\]/gm)) {
    if (!e2e.has(id)) errors.push(`${id} in ${r.file} belongs to no feature in features.json`);
  }
}

const checks = features.reduce((n, f) => n + (f.checks?.length ?? 0), 0);
if (errors.length) {
  for (const e of errors) console.log(`FAIL: [features] ${e}`);
  process.exit(1);
}
console.log(`PASS: [features] ${features.length} features, ${checks} checks${results.length ? `, e2e checked in ${results.length} result file(s)` : ''}`);
