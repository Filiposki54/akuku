import { writeFileSync } from 'node:fs';
import { phoneTab } from './cdp.mjs';

const [port, run, pidArg] = process.argv.slice(2);
const pid = pidArg ? Number(pidArg) : undefined;
const log = (line) => writeFileSync(`${run}/phone.txt`, line + '\n', { flag: 'a' });
const tab = await phoneTab(port, { pid }).catch((e) => { log(e.message); process.exit(1); });

let page = '';
let fps = 0;
for (let i = 0; i < 60; i++) {
  page = (await tab.eval("document.body?.innerText ?? ''")) ?? '';
  fps = +(page.match(/computer: (\d+) fps/)?.[1] ?? 0);
  if (page.includes('Live on your computer') && fps > 0) break;
  await new Promise((r) => setTimeout(r, 500));
}
await tab.shot(`${run}/phone.png`);
log(`page: ${page.replace(/\s*\n\s*/g, ' | ')}`);
const ok = page.includes('Live on your computer') && fps > 0;
log(ok ? `live, computer: ${fps} fps` : `not live within 30 s (computer fps ${fps})`);
tab.close();
process.exit(ok ? 0 : 1);
