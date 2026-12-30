// Static checks on the phone page, cheap enough for every PR:
// - the script parses (a syntax error ships to every phone the moment Pages publishes it),
// - every element the script looks up by id exists (a removed control would fail silently),
// - the page asks for nothing from other servers (the README promises a page with no third parties),
// - browser translation is off for the whole page (Chrome Translate turned アクク into "Koko"),
// - the page stays under its size budget (it loads on every scan, often over mobile data).
import { readFileSync } from 'node:fs';
import { Script } from 'node:vm';

// The text and code (with inline pl/es/ja) take 100 KiB, and the three fonts of the desktop window 26 KiB as
// base64: the page is one file, so they cannot be loaded beside it. About 53 KB travel compressed.
const BUDGET = 128 * 1024;
const file = process.argv[2] ?? 'src/phone.html';
const html = readFileSync(file, 'utf8');
const errors = [];

const scripts = [...html.matchAll(/<script>([\s\S]*?)<\/script>/g)].map((m) => m[1]);
if (scripts.length === 0) errors.push('no inline <script>');
for (const code of scripts) {
  try {
    new Script(code, { filename: file });
  } catch (e) {
    errors.push(`script does not parse: ${e.message}`);
  }
}

const ids = new Set([...html.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1]));
const used = new Set();
for (const code of scripts) {
  for (const m of code.matchAll(/\$\('#([A-Za-z][\w-]*)'\)|getElementById\('([^']+)'\)/g)) used.add(m[1] ?? m[2]);
}
for (const id of used) if (!ids.has(id)) errors.push(`the script uses #${id}, which the page does not have`);

const external = html.match(/(?:src|href)\s*=\s*["']?(?:https?:)?\/\/[^"'\s>]+|url\(\s*["']?(?:https?:)?\/\/[^)]+\)|@import/g);
if (external) errors.push(`asks other servers for: ${[...new Set(external)].slice(0, 3).join(', ')}`);

if (!/<html[^>]*\btranslate="no"/.test(html)) errors.push('<html> is not translate="no", so Chrome Translate rewrites the page');

const size = Buffer.byteLength(html);
if (size > BUDGET) errors.push(`${size} bytes, over the ${BUDGET} byte budget`);

if (errors.length) {
  for (const e of errors) console.log(`FAIL: [lint-phone] ${e}`);
  process.exit(1);
}
console.log(`PASS: [lint-phone] script parses, ${used.size} ids found, no third-party requests, no translation, ${size} of ${BUDGET} bytes`);
