// The first scan, as a user does it: the page opens from a web origin, asks to trust the
// computer, and goes live after "Trust and connect".
import { appendFileSync, writeFileSync } from 'node:fs';
import { phoneTab } from './cdp.mjs';
import { Page } from './page.mjs';

const [port, run, pidArg] = process.argv.slice(2);
const pid = pidArg ? Number(pidArg) : undefined;
const log = (line) => writeFileSync(`${run}/phone.txt`, line + '\n', { flag: 'a' });
const result = (line) => appendFileSync(`${run}/result.txt`, line + '\n');
const tab = await phoneTab(port, { pid }).catch((e) => { log(e.message); process.exit(1); });
const page = new Page(tab);

// AKUKU_VERIFY_NO_TRUST=1 replays pages older than the trust screen (#27).
const fileOrigin = (await tab.eval('location.protocol')).startsWith('file');
if (process.env.AKUKU_VERIFY_NO_TRUST || fileOrigin) {
  result(`SKIP: [trust-screen] ${fileOrigin ? 'the page was opened from file://' : 'AKUKU_VERIFY_NO_TRUST is set'}`);
} else {
  const trust = await page.until((s) => s.trust, 15_000);
  if (!trust.trust) {
    log(`no trust screen within 15 s: ${trust.status}`);
    result(`FAIL: [trust-screen] no trust screen within 15 s: "${trust.status}"`);
    process.exit(1);
  }
  await page.redact();
  await tab.shot(`${run}/trust.png`);
  result(`PASS: [trust-screen] a new origin asks to trust the computer: "${trust.status}"`);
  await page.click('#trust');
}

const state = await page.goLive(30_000);
if (state.covered) result(`${state.live ? 'PASS' : 'FAIL'}: [covered-start] the page says others see the cover until Resume`);
await tab.shot(`${run}/phone.png`);
log(`page: ${state.text}`);
log(state.live ? `live, computer: ${state.fps} fps` : `not live within 30 s (computer fps ${state.fps})`);
result(state.live ? `PASS: [live] the page shows "${state.status}" and the computer decodes ${state.fps} fps`
  : `FAIL: [live] not live within 30 s: "${state.status}", computer ${state.fps} fps`);
tab.detach();
process.exit(state.live ? 0 : 1);
