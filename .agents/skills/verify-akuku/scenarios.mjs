// The phone page scenarios. They run after `verify.sh phone`, on a live pairing, and drive the page the
// way a user and the computer do. Each check writes one "PASS: [id] …" or "FAIL: [id] …" line to
// result.txt; features.json maps every user-visible feature to these ids.
import { appendFileSync, readFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { openTab, phoneTab } from './cdp.mjs';
import { Page } from './page.mjs';

const [port, run, verify, bin, root] = process.argv.slice(2);
const web = process.env.AKUKU_VERIFY_WEB;
const ports = process.env.AKUKU_VERIFY_WEB_PORTS.split(' ');
const fragment = readFileSync(`${run}/fragment`, 'utf8').trim();
const url = (i, frag = fragment) => `${web}:${ports[i]}/cam/index.html${frag}`;
const WIDTHS = [[360, 780], [412, 915]];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// AKUKU_VERIFY_ONLY=<regex> runs only the matching check ids, e.g. to replay one check on an old page.
const only = process.env.AKUKU_VERIFY_ONLY ? new RegExp(process.env.AKUKU_VERIFY_ONLY) : null;
const wanted = (id) => !only || only.test(id);
let failed = 0;

function result(ok, id, text) {
  const line = `${ok ? 'PASS' : 'FAIL'}: [${id}] ${text}`;
  appendFileSync(`${run}/result.txt`, line + '\n');
  console.log(line);
  if (!ok) failed++;
  return ok;
}

function akuku(cmd) {
  const r = spawnSync(verify, [cmd], { encoding: 'utf8' });
  if (r.status !== 0) throw new Error(`verify.sh ${cmd}: ${r.stderr.trim()}`);
}

// Screenshots the current state at each phone width and checks that nothing sticks out sideways
// and no chip over the picture covers another.
async function snap(page, name) {
  if (!wanted(`layout/${name}`)) return;
  for (const [w, h] of WIDTHS) {
    await page.tab.viewport(w, h);
    await sleep(350);
    const l = await page.layout();
    await page.tab.shot(`${run}/shots/${name}-${w}.png`);
    result(l.scrollWidth <= l.W && l.bad.length === 0, `layout/${name}-${w}`,
      `scrollWidth ${l.scrollWidth}, innerWidth ${l.W}${l.bad.length ? ', ' + l.bad.join(', ') : ''}`);
  }
}

async function trustAndGoLive(page, what) {
  const t = await page.until((s) => s.trust, 15_000);
  if (!t.trust) return result(false, what, `no trust screen: "${t.status}"`);
  await page.click('#trust');
  const s = await page.until((x) => x.live, 25_000);
  return result(s.live, what, s.live ? `live, computer ${s.fps} fps` : `not live: "${s.status}" ${s.stats}`);
}

const check = async (id, fn) => {
  if (!wanted(id)) return;
  try {
    const [ok, text] = await fn();
    result(ok, id, text);
  } catch (e) {
    result(false, id, e.message);
  }
};

// --- the program itself
await check('cli/help-version', async () => {
  const help = spawnSync(bin, ['--help'], { encoding: 'utf8' });
  const version = spawnSync(bin, ['--version'], { encoding: 'utf8' });
  const want = process.env.AKUKU_VERIFY_BIN ? null
    : readFileSync(`${root}/Cargo.toml`, 'utf8').match(/^version = "(.+)"/m)[1];
  const got = version.stdout.trim();
  const ok = help.status === 0 && /--no-usb/.test(help.stdout) && version.status === 0
    && /^akuku \d+\.\d+\.\d+$/.test(got) && (!want || got === `akuku ${want}`);
  return [ok, `--help exits ${help.status}, --version exits ${version.status} with "${got}"${want ? `, Cargo.toml has ${want}` : ''}`];
});

const main = new Page(await phoneTab(port));
await main.redact();

// --- translation: a Polish phone must not rewrite the page (the brand turned into "Koko", the lens into "Strona główna")
await check('notranslate', async () => {
  const t = await main.translatable();
  return [t.count === 0, t.count === 0 ? 'no text is open to browser translation'
    : `${t.count} text nodes can be translated, e.g. ${t.sample.map((x) => JSON.stringify(x)).join(', ')}`];
});

// --- the live screen and its sheets, at 360 and 412 px
if (wanted('layout/')) {
  await snap(main, 'live');
  await main.click('#settingsBtn');
  await snap(main, 'settings');
  await main.click('#done');
  await main.click('#lensBtn');
  await snap(main, 'lens');
  await main.click('#done');
}
await check('dim', async () => {
  await main.click('#dimBtn');
  await snap(main, 'dim');
  const on = await main.shown('#dim');
  await main.click('#dim');
  const off = !(await main.shown('#dim'));
  return [on && off, `Dim covers the screen: ${on}, a tap brings the preview back: ${off}`];
});

// --- controls that go through the computer
await check('quality', async () => {
  await main.click('#r1080');
  const s = await main.until((x) => /1080p/.test(x.sub), 8_000);
  await main.click('#r720');
  const back = await main.until((x) => /720p/.test(x.sub) && x.live, 15_000);
  return [/1080p/.test(s.sub) && back.live, `1080p: "${s.sub}", back to 720p: "${back.sub}"`];
});
await check('lens-switch', async () => {
  await main.tab.eval(`document.querySelector('#lens [data-id=front]').click()`);
  const s = await main.until((x) => x.live && /Front/.test(x.text), 15_000);
  // #1: switching back to the main camera used to fail.
  await main.tab.eval(`document.querySelector('#lens [data-id=main]').click()`);
  const back = await main.until((x) => x.live && / Main /.test(` ${x.text} `.replace(/\|/g, ' ')), 15_000);
  return [s.live && back.live, `front: ${s.live ? 'live' : s.status}, back to main: ${back.live ? 'live' : back.status}`];
});
await check('mic', async () => {
  await main.click('#mic');
  await sleep(2_000);
  const s = await main.state();
  const label = await main.tab.eval(`document.querySelector('#micLabel').textContent`);
  await main.click('#mic');
  // #3: a microphone note must not replace "Live on your computer".
  return [label === 'Mic on' && s.status === 'Live on your computer', `label "${label}", status "${s.status}", note "${s.sub}"`];
});

// --- a second phone takes over, and the first one takes it back
await check('takeover', async () => {
  const other = new Page(await openTab(port, url(1)));
  try {
    await other.redact();
    await snap(other, 'trust');
    if (!(await trustAndGoLive(other, 'trust-second-origin'))) throw new Error('second phone did not go live');
    const s = await main.until((x) => x.takeover, 8_000);
    if (s.takeover) await snap(main, 'takeover');
    await main.click('#takeover');
    const back = await main.until((x) => x.live, 25_000);
    const lost = await other.until((x) => x.takeover, 8_000);
    return [s.takeover && back.live && lost.takeover,
      `first phone: "${s.status}", took back: ${back.live ? 'live' : back.status}, second phone: "${lost.status}"`];
  } finally {
    await other.tab.close();
  }
});

// --- broken and missing links (#4)
await check('broken-link', async () => {
  const p = new Page(await openTab(port, url(0, '#t=abc&d=broken&f=broken')));
  try {
    const s = await p.until((x) => /link is broken/.test(x.status), 5_000);
    await snap(p, 'broken-link');
    return [/link is broken/.test(s.status), `"${s.status}"`];
  } finally {
    await p.tab.close();
  }
});
await check('no-token', async () => {
  const p = new Page(await openTab(port, url(0, '#')));
  try {
    const s = await p.until((x) => /No pairing code/.test(x.status), 5_000);
    await snap(p, 'no-token');
    return [/No pairing code/.test(s.status), `"${s.status}"`];
  } finally {
    await p.tab.close();
  }
});

// --- the computer goes away and comes back
await check('stale-live', async () => {
  akuku('stop');
  const t0 = Date.now();
  // Filip's phone kept "Live on your computer" and "computer: N fps" for 5-10 s after Akuku died.
  const s = await main.until((x) => x.status && x.status !== 'Live on your computer' && !/computer:/.test(x.stats), 10_000, 100);
  const ms = Date.now() - t0;
  await snap(main, 'lost');
  return [ms <= 4_500 && s.status !== 'Live on your computer', `left the live state after ${ms} ms (limit 4500): "${s.status}" ${s.stats}`];
});
await check('reconnect', async () => {
  akuku('start');
  const s = await main.until((x) => x.live, 25_000);
  return [s.live, s.live ? `the same page is live again, computer ${s.fps} fps` : `not live: "${s.status}"`];
});

// The page opens while Akuku is not running: it says so, and connects once Akuku starts.
let last = main;
await check('recover', async () => {
  akuku('stop');
  await main.tab.navigate('about:blank');
  const p = new Page(await openTab(port, url(3)));
  await p.redact();
  await p.until((x) => x.trust, 15_000);
  await p.click('#trust');
  const down = await p.until((x) => /reach the computer/.test(x.status), 15_000);
  await snap(p, 'unreachable');
  akuku('start');
  const s = await p.until((x) => x.live, 30_000);
  last = p;
  return [/reach the computer/.test(down.status) && s.live, `while down: "${down.status}", after start: ${s.live ? 'live' : s.status}`];
});

// --- the page's answers to what the computer says, through its real message handler
const page = last;
const prop = (sel, p) => page.tab.eval(`document.querySelector(${JSON.stringify(sel)}).${p}`);
await check('contract/usb-60fps-waits-for-lenses', async () => {
  // #2: 60 fps lit up on usb:1 before the phone's lens list arrived.
  await page.computerSays('lenses:');
  await page.computerSays('usb:1');
  const early = await prop('#m60', 'disabled');
  await page.computerSays('lenses:main|m|1|Main|0');
  const ready = !(await prop('#m60', 'disabled'));
  await page.computerSays('usb:0');
  await page.computerSays('lenses:');
  return [early && ready, `60 fps disabled before the lens list: ${early}, enabled with a 60 fps lens: ${ready}`];
});
await check('contract/cable-unlocks-4k-60', async () => {
  await page.computerSays('cable:1');
  const on = !(await prop('#r2160', 'disabled')) && !(await prop('#m60', 'disabled'));
  await page.computerSays('cable:0');
  const off = (await prop('#r2160', 'disabled')) && (await prop('#m60', 'disabled'));
  return [on && off, `iPhone cable offers 4K and 60 fps: ${on}, Wi-Fi does not: ${off}`];
});
await check('contract/sizebusy-keeps-newer-status', async () => {
  // #3: the "turn the camera off first" warning came 1.5 s late and overwrote a newer status.
  await page.computerSays('sizebusy');
  await page.tab.eval(`status('Switching back to 30 fps…')`);
  await sleep(2_000);
  const kept = (await page.state()).status;
  await page.tab.eval(`status('Live on your computer', 'ok')`);
  await page.computerSays('sizebusy');
  await sleep(2_000);
  const shown = (await page.state()).status;
  await page.tab.eval(`status('Live on your computer', 'ok')`);
  return [kept === 'Switching back to 30 fps…' && /Turn the camera off/.test(shown), `newer status kept: "${kept}", warning alone: "${shown}"`];
});
await check('contract/mic-warning-keeps-live', async () => {
  await page.tab.eval(`Status.aside('Allow this page to use the microphone.')`);
  const s = await page.state();
  return [s.status === 'Live on your computer' && /microphone/.test(s.sub), `status "${s.status}", note "${s.sub}"`];
});
await check('contract/h264-after-restart', async () => {
  // #4: after one encoder failure the page stayed on JPEG until a reload.
  const again = await page.tab.eval(`(async () => { jpegOnly = true; await startCamera(); return jpegOnly; })()`);
  return [again === false, `JPEG fallback after a camera restart: ${again}`];
});
await check('contract/still-live', async () => {
  const s = await page.until((x) => x.live, 20_000);
  return [s.live, s.live ? `live after the contract checks, computer ${s.fps} fps` : `"${s.status}"`];
});

page.tab.detach();
main.tab.detach();
process.exit(failed ? 1 : 0);
