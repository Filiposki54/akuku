// Auto-framing on a face that moves (verify.sh framing). Akuku runs with the switch on and a phone
// streams face-video.mjs's picture: a face on the left, then on the right, then none. Akuku logs
// each new aim of the crop; the crop must follow the face to the right and go back to the whole
// picture once the face is gone. The name tag is on too, and AKUKU_TAG_TIMING=pos logs each frame
// it is drawn on: it must be drawn while the crop follows the face. Background blur is on as well: it
// must find the person, and blur the whole picture once nobody is there.
import { appendFileSync, readFileSync } from 'node:fs';
import { phoneTab } from './cdp.mjs';
import { Page } from './page.mjs';

const [port, run, pid, from] = process.argv.slice(2);
const ID = 'auto-framing';
const TAG = 'auto-framing-name-tag';
const BLUR = 'background-blur';
const result = (line) => { appendFileSync(`${run}/result.txt`, line + '\n'); console.log(line); };
const lines = () => readFileSync(`${run}/akuku.log`, 'utf8').split('\n').slice(Number(from));
const framing = (l) => l.startsWith('Auto-framing:');
const centre = (l) => Number(l.match(/centre at (\d+)%/)?.[1]);

// Waits until `want` finds a line of Akuku's log after `after`; gives its index or -1.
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
  if ((await until((l) => l === 'Auto-framing: on', -1, 5_000)) < 0) {
    // The latest release runs this page too, and it has no auto-framing.
    result(`SKIP: [${ID}] this Akuku has no auto-framing`);
    result(`SKIP: [${TAG}] this Akuku has no auto-framing`);
    result(`SKIP: [${BLUR}] this Akuku has no background blur`);
    process.exit(0);
  }
  // The video loops: left, right, gone. Each step waits for the next one in that order. The face
  // fills a third of the picture's height, so the crop zooms little and its centre cannot reach far
  // past the middle: it only has to move from one side of the middle to the other.
  const left = await until((l) => centre(l) < 45, -1, 25_000);
  const right = left < 0 ? -1 : await until((l) => centre(l) > 55, left, 25_000);
  const whole = right < 0 ? -1 : await until((l) => l.includes('back to the whole picture'), right, 25_000);
  const seen = lines();
  const ok = left >= 0 && right >= 0 && whole >= 0;
  result(`${ok ? 'PASS' : 'FAIL'}: [${ID}] ` + (ok
    ? `the crop followed the face from ${centre(seen[left])}% to ${centre(seen[right])}% across the picture `
      + `and went back to the whole picture when it left`
    : `left: ${left >= 0}, then right: ${right >= 0}, then the whole picture: ${whole >= 0}; `
      + `log: ${seen.filter(framing).slice(-6).join(' / ') || 'nothing'}`));
  // The tag must be drawn while the crop is on the left and again once it moved right (it fades out
  // with the face, before the crop goes back to the whole picture).
  const tagged = (from, to) => seen.slice(from, to).some((l) => l.startsWith('tag-pos '));
  const drawn = ok && tagged(left, right) && tagged(right, whole);
  result(ok
    ? `${drawn ? 'PASS' : 'FAIL'}: [${TAG}] the name tag was ${drawn ? '' : 'not '}drawn while the crop followed the face `
      + `(on the left: ${tagged(left, right)}, on the right: ${tagged(right, whole)})`
    : `FAIL: [${TAG}] error: the crop did not follow the face`);
  // The release before 0.9.0 has auto-framing without the blur.
  const blurs = lines().includes('Background blur: on');
  const person = await until((l) => l.startsWith('Background blur: a person fills'), -1, blurs ? 5_000 : 0);
  const nobody = person < 0 ? -1 : await until((l) => l.startsWith('Background blur: no person'), person, 25_000);
  const blurred = person >= 0 && nobody >= 0;
  result(!blurs
    ? `SKIP: [${BLUR}] this Akuku has no background blur`
    : `${blurred ? 'PASS' : 'FAIL'}: [${BLUR}] ` + (blurred
      ? 'the blur kept the person and took the whole picture once they left'
      : `found a person: ${person >= 0}, then blurred the whole picture: ${nobody >= 0}`));
  page.tab.detach();
  process.exit(ok && drawn && (blurred || !blurs) ? 0 : 1);
} catch (e) {
  result(`FAIL: [${ID}] error: ${e.message}`);
  result(`FAIL: [${TAG}] error: ${e.message}`);
  result(`FAIL: [${BLUR}] error: ${e.message}`);
  process.exit(1);
}
