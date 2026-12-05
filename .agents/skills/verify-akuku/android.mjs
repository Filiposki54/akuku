// Exploratory: drives the phone page in Chrome on the Android emulator over the DevTools socket.
import { appendFileSync } from 'node:fs';
import { phoneTab } from './cdp.mjs';
import { Page } from './page.mjs';

const [port, out] = process.argv.slice(2);
let failed = 0;
const result = (ok, id, text) => {
  const line = `${ok === null ? 'INFO' : ok ? 'PASS' : 'FAIL'}: [android/${id}] ${text}`;
  appendFileSync(`${out}/result.txt`, line + '\n');
  console.log(line);
  if (ok === false) failed++;
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const t0 = Date.now();
const tab = await phoneTab(port, { timeoutMs: 90_000 }).catch((e) => { result(false, 'devtools', e.message); process.exit(1); });
const page = new Page(tab);
const env = await tab.eval(`({lang: navigator.language, ua: navigator.userAgent.replace(/\\(.*?\\)/, '').slice(0, 80), w: innerWidth, dpr: devicePixelRatio})`);
result(null, 'browser', `${env.ua} · language ${env.lang} · ${env.w} px wide at ${env.dpr}x`);
result(env.lang.startsWith('pl'), 'locale', `the browser runs in ${env.lang}`);

const trust = await page.until((s) => s.trust, 30_000);
result(trust.trust, 'trust-screen', `"${trust.status}"`);
await page.redact();
await tab.shot(`${out}/trust.png`);
const l = await page.layout();
result(l.scrollWidth <= l.W && l.bad.length === 0, 'layout/trust', `scrollWidth ${l.scrollWidth}, innerWidth ${l.W} ${l.bad.join(', ')}`);
await page.click('#trust');
const live = await page.until((s) => s.live, 60_000);
result(live.live, 'live', live.live ? `live after ${Math.round((Date.now() - t0) / 1000)} s, computer ${live.fps} fps` : `"${live.status}" ${live.stats}`);
await tab.shot(`${out}/live.png`);
const l2 = await page.layout();
result(l2.scrollWidth <= l2.W && l2.bad.length === 0, 'layout/live', `scrollWidth ${l2.scrollWidth}, innerWidth ${l2.W} ${l2.bad.join(', ')}`);

// Chrome offers translation for an English page on a Polish phone; a translated page gets a
// translated-ltr class on <html>. Give it time to act, then look.
await sleep(15_000);
const tr = await tab.eval(`({cls: document.documentElement.className, status: document.querySelector('#status').textContent})`);
result(!/translated/.test(tr.cls), 'not-translated', `html class "${tr.cls}", status "${tr.status}"`);
const t = await page.translatable();
result(t.count === 0, 'notranslate', `${t.count} text nodes open to translation`);
tab.detach();
process.exit(failed ? 1 : 0);
