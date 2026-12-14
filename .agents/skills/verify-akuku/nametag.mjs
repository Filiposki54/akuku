// The name tag on a face that moves (verify.sh nametag). Akuku runs with a nick and the sign on, and
// a phone streams face-video.mjs's picture: a face on the left, then on the right, then none. Akuku
// logs where the sign goes; it must go over the face on the left, follow it to the right and say
// "no face" once the face is gone.
import { appendFileSync, readFileSync } from 'node:fs';
import { phoneTab } from './cdp.mjs';
import { Page } from './page.mjs';

const [port, run, pid, from] = process.argv.slice(2);
const ID = 'name-tag';
const result = (line) => { appendFileSync(`${run}/result.txt`, line + '\n'); console.log(line); };
const lines = () => readFileSync(`${run}/akuku.log`, 'utf8').split('\n').slice(Number(from))
  .filter((l) => l.startsWith('Name tag:'));
const across = (l) => Number(l.match(/over a face at (\d+)%/)?.[1]);

// Waits until `want` finds a line among the name tag lines after `after`; gives its index or -1.
async function until(want, after, ms) {
  const end = Date.now() + ms;
  for (;;) {
    const i = lines().findIndex((l, n) => n > after && want(l));
    if (i >= 0 || Date.now() > end) return i;
    await new Promise((r) => setTimeout(r, 200));
  }
}

try {
  const page = new Page(await phoneTab(port, { pid: Number(pid) }));
  const t = await page.until((s) => s.trust || s.live, 15_000);
  if (t.trust) await page.click('#trust');
  const s = await page.until((x) => x.live, 30_000);
  if (!s.live) throw new Error(`the face camera did not go live: "${s.status}"`);
  if ((await until((l) => l === 'Name tag: on', -1, 5_000)) < 0) {
    // The latest release runs this page too, and it has no name tag.
    result(`SKIP: [${ID}] this Akuku has no name tag`);
    process.exit(0);
  }
  // The video loops: left, right, gone. Each step waits for the next one in that order.
  const left = await until((l) => across(l) < 45, -1, 25_000);
  const right = left < 0 ? -1 : await until((l) => across(l) > 55, left, 25_000);
  const gone = right < 0 ? -1 : await until((l) => l === 'Name tag: no face', right, 25_000);
  const seen = lines();
  const ok = left >= 0 && right >= 0 && gone >= 0;
  result(`${ok ? 'PASS' : 'FAIL'}: [${ID}] ` + (ok
    ? `the sign went over the face at ${across(seen[left])}%, followed it to ${across(seen[right])}% `
      + `across the picture and left when the face did`
    : `left: ${left >= 0}, then right: ${right >= 0}, then no face: ${gone >= 0}; `
      + `log: ${seen.slice(-6).join(' / ') || 'nothing'}`));
  page.tab.detach();
  process.exit(ok ? 0 : 1);
} catch (e) {
  result(`FAIL: [${ID}] error: ${e.message}`);
  process.exit(1);
}
