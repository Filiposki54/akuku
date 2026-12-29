// The phone page scenarios. They run after `verify.sh phone`, on a live pairing, and drive the page the
// way a user and the computer do. Each check writes one "PASS: [id] …" or "FAIL: [id] …" line to
// result.txt; features.json maps every user-visible feature to these ids.
import { pathToFileURL } from 'node:url';
import { appendFileSync, readFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { openTab, phoneTab } from './cdp.mjs';
import { Page, windowed } from './page.mjs';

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
    // l.W === w: a viewport that did not resize would measure the wrong phone and pass anyway.
    result(l.W === w && l.scrollWidth <= l.W && l.bad.length === 0, `layout/${name}-${w}`,
      `scrollWidth ${l.scrollWidth}, innerWidth ${l.W}${l.bad.length ? ', ' + l.bad.join(', ') : ''}`);
  }
}

// A second phone pairs like the first: trust screen, then live. Throws when it does not.
async function trustAndGoLive(page) {
  const t = await page.until((s) => s.trust, 15_000);
  if (!t.trust) throw new Error(`second phone: no trust screen: "${t.status}"`);
  await page.click('#trust');
  const s = await page.goLive(25_000);
  if (!s.live) throw new Error(`second phone not live: "${s.status}" ${s.stats}`);
}

const check = async (id, fn) => {
  if (!wanted(id)) return;
  try {
    const [ok, text] = await fn();
    result(ok, id, text);
  } catch (e) {
    // "error:" marks a crash or timeout of the check itself, which a mutation may not count as its red.
    result(false, id, `error: ${e.message}`);
  }
};

const main = new Page(await phoneTab(port));
await main.redact();

await check('install-demo', async () => {
  const site = await openTab(port, pathToFileURL(process.env.AKUKU_VERIFY_SITE || root + '/site/index.html').href);
  try {
    await site.viewport(360, 780);
    const problem = await site.eval(`(() => {
      const shown = selector => !!document.querySelector(selector)?.getClientRects().length;
      const fits = () => innerWidth === 360 && document.body.scrollWidth <= innerWidth;
      const [win, linux] = document.querySelectorAll('nav button');
      win.click();
      if (!shown('.download') || shown('#cmd') || !fits()) return 'Windows';
      linux.click();
      if (!shown('#cmd') || shown('.download') || !fits()) return 'Linux';
      const demo = document.querySelector('figure button');
      demo.click();
      if (shown('figure img') || !shown('figure svg') || !fits()) return 'preview';
      demo.click();
      return shown('figure img') && !shown('figure svg') && fits() ? '' : 'setup';
    })()`);
    await site.shot(run + '/shots/install.png');
    return [!problem, problem || 'switch installers and return from preview to setup'];
  } finally {
    await site.close();
    // The other tab was over the phone page, which with the window covers the picture for good.
    if (windowed) await main.until((x) => x.paused, 2_000);
    await main.resume(8_000);
  }
});

// --- translation: a Polish phone must not rewrite the page (the brand turned into "Koko", the lens into "Strona główna")
await check('notranslate', async () => {
  const t = await main.translatable();
  return [t.count === 0, t.count === 0 ? 'no text is open to browser translation'
    : `${t.count} text nodes can be translated, e.g. ${t.sample.map((x) => JSON.stringify(x)).join(', ')}`];
});

// --- the live screen and its sheets, at 360 and 412 px
await snap(main, 'live');
await main.click('#settingsBtn');
await snap(main, 'settings');
await main.click('#done');
await main.click('#lensBtn');
await snap(main, 'lens');
await main.click('#done');
await check('desktop-controls', async () => {
  await main.computerSays('controls?');
  const state = () => main.tab.eval('lastControls');
  const initial = await state();
  await main.computerSays('adjust:rotate:+');
  await main.computerSays('orient:0');
  const rotated = await state();
  await main.computerSays('adjust:rotate:-');
  const restored = await state();
  return [initial.includes('rotate=0°') && rotated.includes('rotate=90°') && restored.includes('rotate=0°'),
    'phone reports rotation before and after desktop adjustments'];
});
await check('desktop-sliders', async () => {
  await main.computerSays('controls?');
  // Chromium's fake camera lacks some ranges. Supply only the track boundary,
  // then drive the page's message handler, constraint queue and readback.
  const problem = await main.tab.eval(`(async () => {
    const settings = {zoom:2, exposureCompensation:0.5, brightness:12, focusMode:'continuous'};
    const caps = {zoom:{min:1,max:5,step:0.25}, exposureCompensation:{min:-2,max:2,step:0.5},
      brightness:{min:-20,max:20,step:1}, focusMode:['continuous','manual']};
    const track = {getCapabilities:() => caps, getSettings:() => ({...settings}),
      applyConstraints:async c => Object.assign(settings, c.advanced[0])};
    const adjust = async (key, dir) => {
      await ws.onmessage({data:'adjust:' + key + ':' + dir});
      await Promise.resolve();
    };
    try {
      cameraTools(track);
      desktopControls();
      if (new TextEncoder().encode(lastControls).length > 512) return 'controls too long';
      for (const [key, pos, value] of [['zoom',2500,4], ['exposureCompensation',6250,1], ['brightness',8000,10]]) {
        const start = settings[key];
        if (!lastControls.includes('@' + key + '=' + pos)) return key + ' position';
        await adjust(key, '7400');
        if (settings[key] !== value) return key + ' step';
        await adjust(key, 'reset');
        if (settings[key] !== start || !lastControls.includes('@' + key + '=' + pos)) return key + ' reset';
      }
      await adjust('zoom', '10001');
      await adjust('focusMode', '5000');
      if (settings.zoom !== 2 || settings.focusMode !== 'continuous') return 'invalid adjustment';
      await adjust('zoom', '+');
      if (settings.zoom !== 2.25) return 'legacy step';
      caps.zoom.max = caps.zoom.min;
      cameraTools(track);
      desktopControls();
      return lastControls.includes('zoom=') ? 'fixed range' : '';
    } finally {
      cameraTools(stream.getVideoTracks()[0]);
      desktopControls();
    }
  })()`);
  return [!problem, problem || 'three stepped ranges, initial values restored and legacy buttons work'];
});
await check('framing', async () => {
  await main.click('#settingsBtn');
  await main.click('#thirds');
  await main.click('#done');
  const fit = await main.tab.eval(`(() => {
    const grid = document.querySelector('#grid'), v = document.querySelector('video');
    const scale = Math.min(v.clientWidth / v.videoWidth, v.clientHeight / v.videoHeight);
    return grid.clientWidth > 0 && Math.abs(grid.clientWidth - scale * v.videoWidth) < 1
      && Math.abs(grid.clientHeight - scale * v.videoHeight) < 1;
  })()`);
  await main.click('#settingsBtn');
  await main.click('#thirds');
  await main.click('#done');
  return [fit && !(await main.shown('#grid')), 'grid fits the video and can be removed'];
});
await check('profiles', async () => {
  await main.click('#settingsBtn');
  await main.click('#tabStream');
  const visible = await main.tab.eval(`document.querySelector('#auto').getClientRects().length > 0`);
  await main.click('#auto');
  const high = await main.until(x => x.live && /1080p/.test(x.sub), 10000);
  await main.click('#r720');
  const low = await main.until(x => x.live && /720p/.test(x.sub), 10000);
  await main.click('#done');
  return [visible && high.live && /1080p/.test(high.sub) && low.live && /720p/.test(low.sub), 'Auto starts at 1080p, Smooth returns to 720p'];
});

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
// --- rotation and mirror/flip go to the computer like the other settings
await check('orient', async () => {
  // Record what the page sends; the computer echoes the stored orientation back through onOrient.
  await main.tab.eval(`(() => { window.__sent = []; window.__send = ws.send.bind(ws);
    window.__wrap = ws.send = (d) => { if (typeof d === 'string') window.__sent.push(d); return window.__send(d); }; return true; })()`);
  const sent = () => main.tab.eval('window.__sent.filter(d => d.startsWith("orient:")).join(",")');
  const orientState = () => main.tab.eval('[rot, flip].join("")');
  const untilSent = async (needle, ms) => {
    const end = Date.now() + ms;
    let s = '';
    while (Date.now() < end && !(s = await sent()).includes(needle)) await sleep(200);
    return s;
  };
  const untilOrient = async (want, ms) => {
    const end = Date.now() + ms;
    let s = '';
    while (Date.now() < end && (s = await orientState()) !== want) await sleep(200);
    return s;
  };
  await main.click('#o90');
  await main.click('#fm');
  const midSent = await untilSent('orient:90m', 5_000);
  const mid = await untilOrient('90m', 5_000);
  await main.click('#o0');
  await main.click('#fn');
  const endSent = await untilSent('orient:0', 5_000);
  const end = await untilOrient('0n', 5_000);
  await main.tab.eval('if (ws.send === window.__wrap) ws.send = window.__send');
  return [midSent.includes('orient:90') && midSent.includes('orient:90m') && mid === '90m'
    && endSent.includes('orient:0') && end === '0n',
    `sent "${midSent}" then "${endSent}"; page orientation ${mid} -> ${end}`];
});
await check('lens-switch', async () => {
  // The lens chip must name the new lens and the camera must restart with a new track; the word
  // "Front" alone is always on the page, in the lens sheet.
  const before = await main.state();
  await main.tab.eval(`document.querySelector('#lens [data-id=front]').click()`);
  const s = await main.until((x) => x.live && x.lens === 'Front' && x.track && x.track !== before.track, 15_000);
  // #1: switching back to the main camera used to fail.
  await main.tab.eval(`document.querySelector('#lens [data-id=main]').click()`);
  const back = await main.until((x) => x.live && x.lens === 'Main' && x.track && x.track !== s.track, 15_000);
  const ok = s.live && s.lens === 'Front' && s.track !== before.track && back.live && back.lens === 'Main' && back.track !== s.track;
  return [ok, `front: ${s.lens || '?'} ${s.live ? 'live' : s.status}, new camera track: ${s.track !== before.track}; `
    + `back: ${back.lens || '?'} ${back.live ? 'live' : back.status}, new camera track: ${back.track !== s.track}`];
});
await check('mic', async () => {
  await main.click('#mic');
  await sleep(2_000);
  const s = await main.state();
  const pressed = await main.tab.eval(`document.querySelector('#mic').getAttribute('aria-pressed') === 'true'`);
  const label = await main.tab.eval(`document.querySelector('#micLabel').textContent`);
  await main.click('#mic');
  // #3: a microphone note must not replace "Live on your computer".
  return [pressed && s.status === 'Live on your computer', `pressed ${pressed}, label "${label}", status "${s.status}", note "${s.sub}"`];
});

// --- Pause hides the picture while the phone stays live. The wire decides what to expect: an Akuku
// older than this page ignores `pause:`, so CI's second run (this page, the latest release) cannot
// pause at all and the page must still be live and unchanged rather than pretend.
const wireText = (log, way, want) => log[way].some(want);

async function untilWire(page, way, want, ms) {
  const end = Date.now() + ms;
  let log = await page.wireLog();
  while (!wireText(log, way, want) && Date.now() < end) {
    await sleep(200);
    log = await page.wireLog();
  }
  return log;
}

await check('pause', async () => {
  await main.wire();
  await main.click('#pause');
  let log = await untilWire(main, 'sent', (t) => t === 'pause:1', 4_000);
  if (!wireText(log, 'sent', (t) => t === 'pause:1')) {
    return [false, `the button sent nothing: ${JSON.stringify(log.sent.slice(-3))}`];
  }
  log = await untilWire(main, 'got', (t) => t.startsWith('paused:'), 4_000);
  const label = () => main.tab.eval(`document.querySelector('#pauseLabel').textContent`);
  const pill = () => main.tab.eval(`(document.querySelector('#pill') ?? document.querySelector('#livePill')).textContent`);
  const pausePressed = () => main.tab.eval(`document.querySelector('#pause').getAttribute('aria-pressed') === 'true'`);
  const still = await main.state();
  if (!wireText(log, 'got', (t) => t === 'paused:1')) {
    // No answer, so this computer predates the feature. The paused look is a property of the page,
    // so the layout of it is still measured, from the page's own handler.
    await main.computerSays('paused:1');
    await snap(main, 'paused');
    await main.computerSays('paused:0');
    return [still.live && !still.paused && !(await pausePressed()),
      `this computer predates pause: still live ${still.live} ${still.fps} fps, button "${await label()}", pill "${await pill()}", `
      + `no echo after ${JSON.stringify(log.sent.slice(-1))}`];
  }
  // The page must not call itself live while others see the cover.
  const covered = await main.until((x) => x.covered, 4_000);
  await snap(main, 'paused');
  const onLabel = await label();
  const onPill = await pill();
  const onPressed = await pausePressed();
  await main.click('#pause');
  const off = await main.until((x) => !x.paused && x.live, 8_000);
  const back = await label();
  const offPressed = await pausePressed();
  return [covered.paused && onPressed && covered.covered && off.live && !offPressed,
    `paused: ${covered.paused}, button "${onLabel}", pill "${onPill}", status "${covered.status}", still decoding ${covered.fps} fps; `
    + `resumed: ${off.live}, button "${back}"`];
});

// --- The lid. A finger on the picture pulls it, and others lose the picture before the finger lets go
// but get it back only after. An Akuku older than the page does not know "only you see this": then the
// lid has two places and the page never shows the third.
const lidLook = () => main.tab.eval(`document.querySelector('#app').className + ': ' + document.querySelector('#pill').textContent`);
const lidLooks = async (want) => {
  for (const end = Date.now() + 4_000; !(await lidLook()).startsWith(want) && Date.now() < end;) await main.state();
  return lidLook();
};
await check('lid-gesture', async () => {
  await main.goLive(8_000);
  await main.tab.eval('window.reloadMarker = true');
  const known = await main.tab.eval('peekKnown');
  await main.finger([0.4, 0.55], { up: false });
  const covering = await main.until((x) => x.paused, 3_000);
  await main.finger([0.95], { down: false });
  const shutLook = await lidLooks('shut');
  const shut = await main.state();
  await main.finger([0.75, 0.05], { up: false });
  await main.tab.eval('new Promise((r) => setTimeout(r, 700))'); // sleep-ok: proves that nothing is uncovered under the finger
  const held = await main.state();
  const heldLook = await lidLook();
  await main.finger([0.05], { down: false });
  const live = await main.until((x) => x.live, 5_000);
  const liveLook = await lidLook();
  return [covering.paused && shut.covered && shutLook.startsWith('shut') && held.paused && live.live && liveLook.startsWith('open') && live.marked,
    `knows "only you": ${known}; covered with the finger down: ${covering.paused}, let go: "${shutLook}", pulled up and held: covered ${held.paused}, `
    + `"${heldLook}", let go: "${liveLook}", ${live.live ? 'live' : live.status}, page not reloaded: ${live.marked}`];
});
await check('lid-peek', async () => {
  await main.goLive(8_000);
  const known = await main.tab.eval('peekKnown');
  const looks = [];
  // The pill shuts an open lid and then goes one step up, for a keyboard and a screen reader too.
  for (const want of known ? ['shut', 'peek', 'open'] : ['shut', 'open']) {
    await main.click('#pill');
    const s = await main.until((x) => x.paused === (want !== 'open') && (want !== 'open' || x.live), 5_000);
    await lidLooks(want);
    if (want === 'peek') await snap(main, 'peek');
    looks.push({ want, look: await lidLook(), ok: want === 'open' ? s.live : s.covered });
  }
  if (!known && wanted('layout/peek')) {
    for (const [w] of WIDTHS) appendFileSync(`${run}/result.txt`, `SKIP: [layout/peek-${w}] this computer predates "only you"\n`);
  }
  return [looks.every((l) => l.ok && l.look.startsWith(l.want)), `computer knows "only you": ${known}; ${looks.map((l) => l.look).join(', ')}`];
});
await check('layout/small', async () => {
  // The smallest phone with the browser's bars, and a phone on its side.
  const bad = [];
  for (const [w, h] of [[360, 600], [667, 331], [780, 360]]) {
    await main.tab.viewport(w, h);
    for (const [name, open, close] of [['live', '', ''], ['settings', '#settingsBtn', '#done'], ['details', '#settingsBtn', '#done'], ['lens', '#lensBtn', '#done'], ['covered', '#pause', '#pause']]) {
      if (open) await main.click(open);
      if (name === 'details') await main.tab.eval(`selectTab('stream'); $('#more').click()`);
      if (name === 'covered') await main.until((x) => x.covered, 4_000);
      await main.tab.eval('new Promise((r) => { let still = 0; (function rest() { still = Lid.frame ? 0 : still + 1; still > 5 ? r() : requestAnimationFrame(rest); })(); })');
      const l = await main.layout();
      if (l.W !== w || l.bad.length || l.scrollWidth > w) bad.push(`${name} ${w}x${h}: ${l.bad.join(', ') || l.W}`);
      await main.tab.shot(`${run}/shots/small-${name}-${w}x${h}.png`);
      if (name === 'details') await main.click('#more');
      if (close) await main.click(close);
      if (name === 'covered') await main.until((x) => x.live, 6_000);
    }
  }
  await main.tab.viewport(...WIDTHS[1]);
  return [!bad.length, bad.join('; ') || '360x600, 667x331 and 780x360: live, settings, settings with the details, lens and covered fit'];
});
await check('contract/lid-hand-keeps-lock', async () => {
  // Somebody covered the picture at the computer, or locked the phone, while the finger held the lid.
  // Replayed: the page alone must not ask to uncover.
  await main.goLive(8_000);
  await main.tab.eval(`(() => { const send = ws.send.bind(ws); window.__asked = [];
    window.__end = () => { delete ws.send; };
    ws.send = (d) => { if (typeof d === 'string' && /^(peek|pause:)/.test(d)) { __asked.push(d); return; } return send(d); }; return true; })()`);
  const asked = () => main.tab.eval('window.__asked.splice(0).join()');
  try {
    await main.finger([0.5, 0.53], { up: false });
    await main.computerSays('paused:1');
    await main.finger([0.1], { down: false });
    const locked = await asked();
    // The picture was lost under "only you", which the computer says only as a stall.
    const known = await main.tab.eval('[peekKnown, peek]');
    await main.tab.eval('peekKnown = peek = true; onPaused(true); true');
    await main.finger([0.5, 0.53], { up: false });
    await main.computerSays('stalled:1');
    await main.computerSays('stalled:0');
    await main.finger([0.1], { down: false });
    const lost = await asked();
    await main.tab.eval(`peekKnown = ${known[0]}; peek = ${known[1]}; onPaused(false); true`);
    await main.finger([0.75, 0.1], { up: false });
    await main.tab.eval(`Object.defineProperty(document, 'hidden', {get: () => true, configurable: true}); document.dispatchEvent(new Event('visibilitychange')); delete document.hidden; true`);
    await main.finger([0.1], { down: false });
    const away = await asked();
    // The computer covers the picture, and a hand uncovers it there.
    await main.computerSays('paused:1');
    await main.computerSays('paused:0');
    // A computer that never spoke of "only you" is asked only for what it knows, and the page does not claim more.
    // Every try to raise the lid says what the page showed, also a second one before the answer.
    await main.tab.eval('peekKnown = true; Lid.ask(Lid.PEEK); peek = true; onPaused(true); Lid.step(); Lid.step(); peek = false; Lid.told(); Lid.step(); onPaused(false); true');
    const saw = await asked();
    await main.tab.eval('peekKnown = peek = false; true');
    await main.click('#pill');
    await main.computerSays('paused:1');
    const look = await lidLook();
    await main.click('#pill');
    const old = await asked();
    await main.computerSays('paused:0');
    await main.tab.eval(`peekKnown = ${known[0]}; true`);
    return [!locked && !lost && away === 'pause:1' && saw === 'peek:open,pause:0:peek,pause:0:peek,peek' && old === 'pause:1,pause:0' && look.startsWith('shut'),
      `covered under the finger, then let go open: asked "${locked}"; lost under the finger: "${lost}"; page out of sight under the finger: "${away}"; said what it showed: "${saw}"; computer without "only you": "${old}", "${look}"`];
  } finally {
    await main.tab.eval('window.__end(); true');
    await main.goLive(8_000);
  }
});

await check('contract/lock-covers-any-computer', async () => {
  // Akuku without its window, or older than the lid, does not cover the picture by itself. Replayed: the
  // page asks for it, also on the next connection, and leaves the USB camera alone, which needs no page.
  await main.goLive(8_000);
  const asked = await main.tab.eval(`(() => {
    const sent = [], send = ws.send, asks = () => sent.splice(0).join();
    ws.send = (d) => { if (/^pause:/.test(d)) sent.push(d); };
    const see = (seen) => { Object.defineProperty(document, 'hidden', {get: () => !seen, configurable: true});
      document.dispatchEvent(new Event('visibilitychange')); };
    const again = () => { fast = 'unknown'; told = false; ws.onmessage({data: 'fast:off'}); return asks(); };
    try {
      see(false); const locked = asks();
      see(true); const after = again();
      // Resume was tapped just before the lock, and the computer has not answered yet.
      // Nor for longer than the lid runs ahead of the answer.
      told = paused = true; Lid.ask(Lid.OPEN); Lid.wish = null; asks(); see(false); const raced = asks();
      see(true); Lid.ask(Lid.OPEN); asks(); const later = again();
      paused = false; told = true; fast = 'on'; see(false); const usb = asks();
      // The USB camera was still starting at the lock, and fails when the page is back.
      Away.cover = false; fast = 'starting'; see(false); see(true); fast = 'unknown'; asks();
      const failed = again();
      // The same, but it says "on" for a moment before it fails.
      Away.cover = false; fast = 'starting'; see(false); see(true); asks();
      ws.onmessage({data: 'fast:on'}); ws.onmessage({data: 'fast:err:gone'});
      const flicker = asks(); Away.cover = false; fast = 'off';
      // A new Akuku starts at "only you", and the cover that this page asked for comes a moment later.
      // A stall that is said in between is no answer to that.
      paused = peek = false; Away.cover = true; again();
      for (const data of ['stalled:1', 'peek:1', 'paused:1']) ws.onmessage({data});
      Lid.ask(Lid.OPEN); Lid.ask(Lid.OPEN); const own = asks();
      Away.cover = false; Away.asked = true; ws.onopen(); const kept = Away.asked;
      return [locked, after, raced, later, usb, own, String(kept), failed, flicker];
    } finally { delete document.hidden; ws.send = send; }
  })()`);
  await main.tab.eval('ws.close()');
  await main.goLive(20_000);
  return [asked.join('|') === 'pause:1|pause:1|pause:1|||pause:0,pause:0:peek|false|pause:1|pause:1', `locked: "${asked[0]}", next connection: "${asked[1]}", locked right after Resume: "${asked[2]}", connection after a hand uncovered: "${asked[3]}", USB camera: "${asked[4]}", Resume right after the page asked for the cover, twice: "${asked[5]}", remembered on the next connection: ${asked[6]}, USB camera failed after a lock: "${asked[7]}", after a moment: "${asked[8]}"`];
});

// --- A locked phone, or another app over the page: the page says so at once, because its camera may
// stop only for a moment. The picture then stays covered until somebody uncovers it, also with an Akuku
// without its window or older than the lid, which would show it again by itself.
await check('locked', async () => {
  await main.goLive(8_000);
  await main.tab.eval(`(() => { const send = sendText; window.__texts = [];
    sendText = (text) => { window.__texts.push(text); return send(text); };
    window.__see = (seen) => {
      for (const [key, value] of [['hidden', !seen], ['visibilityState', seen ? 'visible' : 'hidden']]) {
        Object.defineProperty(document, key, { get: () => value, configurable: true });
      }
      document.dispatchEvent(new Event('visibilitychange'));
    }; return true; })()`);
  const said = () => main.tab.eval(`window.__texts.filter((t) => t.startsWith('away:')).join()`);
  const says = async (want, ms) => {
    for (const end = Date.now() + ms; await said() !== want && Date.now() < end;) await sleep(100); // sleep-ok: polls what the page has sent, with a deadline
    return said();
  };
  try {
    await main.tab.eval('window.__see(false)');
    const locked = await says('away:1', 2_000);
    const lid = (await main.until((x) => x.covered, 4_000)).covered;
    await main.tab.eval('window.__see(true)');
    const unlocked = await says('away:1,away:0', 2_000);
    const lifted = lid && (await main.until((x) => !x.covered, 2_000));
    const back = await main.resume(15_000);
    // A connection that begins while the phone is locked.
    await main.tab.eval('window.__see(false); window.__texts = []; ws.close()');
    const again = await says('away:1', 15_000);
    await main.tab.eval('window.__see(true)');
    const live = await main.resume(15_000);
    // The connection ends while the phone is locked and comes back after.
    await main.tab.eval('window.__see(false); ws.close(); window.__see(true)');
    // An Akuku that forgets the cover hears of it before the camera starts.
    await main.until((x) => x.paused, 15_000);
    const after = await main.resume(15_000);
    return [locked === 'away:1' && unlocked === 'away:1,away:0' && lid && lifted.covered
      && back.live && again === 'away:1' && live.live && live.covered && after.live && after.covered,
      `locked: "${locked}", unlocked: "${unlocked}", covered: ${lid}, still covered: ${lifted.covered}, `
      + `live after Resume: ${back.live}; connected while locked: "${again}", covered until Resume: ${!!live.covered}, live: ${live.live}; `
      + `connected again after it: covered until Resume: ${!!after.covered}, live: ${after.live}`];
  } finally {
    await main.tab.eval('delete document.hidden; delete document.visibilityState; true');
  }
});

// --- a second phone takes over, and the first one takes it back
await check('takeover', async () => {
  const other = new Page(await openTab(port, url(1)));
  try {
    await other.redact();
    await snap(other, 'trust');
    await trustAndGoLive(other);
    const s = await main.until((x) => x.takeover, 8_000);
    // The person holds the first phone again; a page out of sight is not laid out and would stay covered.
    await main.tab.send('Page.bringToFront');
    if (s.takeover) await snap(main, 'takeover');
    await main.click('#takeover');
    const back = await main.goLive(25_000, (x) => !x.takeover);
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
await check('same-host-ws-guard', async () => {
  const pageB64 = readFileSync(`${run}/cam/index.html`).toString('base64');
  const fileUrl = `${pathToFileURL(`${run}/cam/index.html`).href}#t=abc`;
  const cases = [
    ['https://filiposki54.github.io/akuku/cam/#t=abc', null],
    ['https://filiposki54.github.io/akuku/cam/#t=abc&d=', null],
    ['https://localhost.evil.example/cam/#t=abc', null],
    ['https://127.0.0.1.evil.example/cam/#t=abc', null],
    ['http://192.0.2.10:8443/#t=abc', null],
    [fileUrl, null],
    ['http://localhost:8765/#t=abc', 'ws://localhost:8765/ws?t=abc'],
    ['http://127.0.0.1:8765/#t=abc', 'ws://127.0.0.1:8765/ws?t=abc'],
    ['http://[::1]:8765/#t=abc', 'ws://[::1]:8765/ws?t=abc'],
    ['https://192.0.2.10:8443/#t=abc', 'wss://192.0.2.10:8443/ws?t=abc'],
  ];
  const spy = `window.__wsUrls = []; window.WebSocket = class {
    constructor(u) { window.__wsUrls.push(String(u)); this.readyState = 0; }
    close() { this.readyState = 3; }
    send() {}
  };`;
  const bad = [];
  for (const [targetUrl, wantWs] of cases) {
    const label = targetUrl.startsWith('file:') ? 'file:<phone.html>#t=abc' : targetUrl;
    const tab = await openTab(port, targetUrl, async (t) => {
      await t.send('Page.enable');
      await t.send('Page.addScriptToEvaluateOnNewDocument', { source: spy });
      if (!targetUrl.startsWith('file:')) {
        await t.send('Fetch.enable', { patterns: [{ urlPattern: 'http://*' }, { urlPattern: 'https://*' }] });
        t.on('Fetch.requestPaused', (req) => {
          const isDoc = req.resourceType === 'Document';
          t.send('Fetch.fulfillRequest', {
            requestId: req.requestId,
            responseCode: isDoc ? 200 : 404,
            responseHeaders: isDoc ? [{ name: 'content-type', value: 'text/html; charset=utf-8' }] : [],
            body: isDoc ? pageB64 : '',
          }).catch(() => {});
        });
      }
    });
    try {
      const res = await tab.eval(`({
        broken: DirectSocket.broken,
        wsNull: ws === null,
        streamNull: stream === null,
        status: document.querySelector('#status')?.dataset.key ?? '',
        urls: window.__wsUrls,
      })`);
      if (wantWs === null) {
        if (!res.broken || !res.wsNull || !res.streamNull || !/link is broken/.test(res.status) || res.urls.length !== 0) {
          bad.push(`${label}: broken=${res.broken}, wsNull=${res.wsNull}, urls=${JSON.stringify(res.urls)}, status="${res.status}"`);
        }
      } else if (res.broken || res.urls.length !== 1 || res.urls[0] !== wantWs) {
        bad.push(`${label}: expected ${wantWs}, got broken=${res.broken}, urls=${JSON.stringify(res.urls)}`);
      }
    } finally {
      await tab.close();
    }
  }
  const octets = await main.tab.eval(`typeof DirectSocket.allowsSameHostWs === 'function'
    && !DirectSocket.allowsSameHostWs('256.0.0.1', 'https:')
    && !DirectSocket.allowsSameHostWs('01.2.3.4', 'https:')`);
  if (!octets) bad.push('invalid IPv4 octets accepted');
  return [bad.length === 0, bad.length === 0 ? `${cases.length} origins checked (remote/file/http-ip blocked, USB/https-ip allowed)` : bad.join('; ')];
});

// --- the computer goes away and comes back
await check('stale-live', async () => {
  // Offline must not look connected: an offline mic tap used to store mic=1 and start the fake
  // microphone after reconnect, and a dim screen used to hide the connection message.
  await main.click('#settingsBtn');
  await main.click('#dimBtn');
  const dimmed = await main.shown('#dim');
  akuku('stop');
  const t0 = Date.now();
  const s = await main.until((x) => x.status && x.status !== 'Live on your computer' && !/computer:/.test(x.stats), 10_000, 100);
  const ms = Date.now() - t0;
  const off = await main.tab.eval(`({
    dim: !document.querySelector('#dim').hidden,
    stats: !!document.querySelector('#stats').getClientRects().length,
    chips: ['#lensChip', '#info'].some(s => document.querySelector(s)?.getClientRects().length),
    controls: ['mic','lensBtn','pause','dimBtn','r720','r1080','m30','m60','r2160']
      .filter(id => document.querySelector('#' + id)).every(id => document.querySelector('#' + id).disabled),
    settings: document.querySelector('#settingsBtn').disabled,
  })`);
  const before = await main.tab.eval(`({stored: localStorage.getItem('mic'),
    pressed: document.querySelector('#mic').getAttribute('aria-pressed')})`);
  await main.click('#mic');
  await main.click('#dimBtn');
  const tapped = await main.tab.eval(`({stored: localStorage.getItem('mic'),
    pressed: document.querySelector('#mic').getAttribute('aria-pressed'), dim: !document.querySelector('#dim').hidden})`);
  // The sheet was open when the session dropped: it stays usable for language, Forget and history,
  // but the camera choices in it must not look available.
  const hasLensTab = await main.tab.eval(`!!document.querySelector('#tabLens')`);
  if (hasLensTab) await main.click('#tabLens');
  const sheet = await main.tab.eval(`({open: !document.querySelector('#sheet').hidden,
    forget: document.querySelector('#forget')?.disabled ?? false,
    lang: document.querySelector('#langSeg button')?.disabled ?? false,
    lenses: [...(document.querySelector('#lens')?.children ?? [])].every(b => b.disabled)})`);
  await main.click('#done');
  await snap(main, 'lost');
  const ok = ms <= 4_500 && s.status !== 'Live on your computer' && !s.track && dimmed && !off.dim
    && !off.stats && !off.chips && off.controls && !off.settings && before.stored === tapped.stored
    && before.pressed === tapped.pressed && !tapped.dim && sheet.open && !sheet.forget && !sheet.lang && sheet.lenses;
  return [ok, `left live after ${ms} ms: "${s.status}", camera off: ${!s.track}, dim before: ${dimmed}, `
    + `dim/stats/chips hidden: ${!off.dim}/${!off.stats}/${!off.chips}, controls disabled: ${off.controls}, `
    + `settings/local options kept: ${!off.settings}/${!sheet.forget}/${!sheet.lang}, lens choices disabled: ${sheet.lenses}, `
    + `offline mic tap kept "${tapped.stored}" (was "${before.stored}"), dim reopened: ${tapped.dim}`];
});
await check('reconnect', async () => {
  akuku('start');
  const s = await main.goLive(25_000);
  const back = await main.tab.eval(`({
    controls: ['mic','lensBtn','pause','dimBtn','r720','r1080','m30'].every(id => !document.querySelector('#' + id).disabled),
    mic: document.querySelector('#mic').getAttribute('aria-pressed'),
    stored: localStorage.getItem('mic'),
  })`);
  // An offline tap must not have turned the microphone on: micWanted true used to open the fake mic.
  let capture = await main.tab.eval(`({wanted: micWanted, stream: !!micStream})`);
  const end = Date.now() + 6_000;
  while (capture.wanted && !capture.stream && Date.now() < end) {
    await sleep(200);
    capture = await main.tab.eval(`({wanted: micWanted, stream: !!micStream})`);
  }
  return [s.live && back.controls && back.mic === 'false' && back.stored !== '1' && !capture.stream,
    s.live ? `the same page is live again, computer ${s.fps} fps; controls restored: ${back.controls}, `
      + `mic stayed off (stored "${back.stored}"), microphone capturing: ${capture.stream}` : `not live: "${s.status}"`];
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
  const s = await p.goLive(30_000);
  last = p;
  return [/reach the computer/.test(down.status) && !down.track && s.live,
    `while down: "${down.status}", camera off: ${!down.track}, after start: ${s.live ? 'live' : s.status}`];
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
await check('contract/cover-never-reads-live', async () => {
  // After each connection the page waits for the computer: others may still see the cover.
  const said = [];
  const now = async () => said.push((await page.state()).status);
  await page.tab.eval(`told = false; liveText = ''; showLive('Live on your computer')`);
  await now();
  await page.computerSays('paused:1');
  await now();
  await page.tab.eval(`showLive('Live on your computer')`);
  await now();
  await page.computerSays('paused:0');
  await now();
  // The picture stands still: others see the cover, and the button still says Pause.
  await page.computerSays('stalled:1');
  await now();
  const pause = await page.tab.eval(`document.querySelector('#pause').getAttribute('aria-pressed') === 'false'`);
  await page.computerSays('stalled:0');
  await now();
  // The computer tells a new connection only what holds now, so what the last one heard is over.
  await page.computerSays('stalled:1');
  await page.tab.eval('ws.onopen()');
  await page.computerSays('paused:0');
  await now();
  return [said.join() === 'Connecting to the computer…,Others see the cover,Others see the cover,Live on your computer,'
    + 'Others see the cover,Live on your computer,Live on your computer' && pause,
    `not told yet: "${said[0]}", covered: "${said[1]}", camera restarted: "${said[2]}", uncovered: "${said[3]}", `
    + `stalled: "${said[4]}" and Pause still works: ${pause}, moves again: "${said[5]}", stalled before a new connection: "${said[6]}"`];
});
await check('contract/usb-error-stays-readable', async () => {
  // The reason a USB mode failed was gone within 60 ms: the phone's own camera went live over it.
  // What Akuku sends next (`direct:`, `usb:0`) and a microphone warning must not wipe it either, and
  // the warning gets its turn afterwards.
  const reason = 'USB camera unavailable: The phone was unplugged', mic = 'Allow this page to use the microphone.';
  await page.computerSays('fast:starting');
  await page.computerSays('fast:err:The phone was unplugged');
  await page.computerSays('direct:');
  const live = await page.until((x) => x.status === 'Live on your computer', 20_000);
  const from = Date.now();
  await page.tab.eval(`Status.aside(${JSON.stringify(mic)})`);
  await page.computerSays('usb:0');
  const shown = await page.shown('#sub');
  const after = await page.until((x) => x.sub !== reason, 15_000);
  const seconds = Math.round((Date.now() - from) / 1000);
  await page.computerSays('fast:err:The phone was unplugged');
  const again = await page.state();
  await page.computerSays('fast:starting');
  const retried = await page.state();
  await page.computerSays('fast:off');
  const back = (await page.until((x) => x.live, 20_000)).live;
  return [live.sub === reason && shown && seconds >= 8 && after.sub === mic
    && again.status === 'Live on your computer' && again.sub === reason && retried.sub !== reason && back,
    `status "${live.status}", note "${live.sub}" for ${seconds} s, then "${after.sub}"; while live: "${again.status}", note "${again.sub}"; a new try clears it: ${retried.sub !== reason}`];
});
await check('contract/usb-error-translated', async () => {
  const says = async (error) => {
    await page.computerSays('fast:starting');
    await page.computerSays('fast:err:' + error);
    await page.until((x) => x.live, 20_000);
    return await page.shown('#sub') && page.tab.eval(`document.querySelector('#sub').textContent`);
  };
  await page.tab.eval(`applyLang('pl')`);
  const raw = await says('[server] ERROR: Camera error: 4'), known = await says('This phone does not offer 4K'), other = await says('adb: no device');
  await page.tab.eval(`applyLang('auto')`);
  await page.computerSays('fast:off');
  const back = (await page.until((x) => x.live, 20_000)).live;
  const head = 'Kamera USB niedostępna: ';
  return [raw === head + 'Kamera w telefonie przestała działać' && known === head + 'Ten telefon nie obsługuje 4K' && other === head + 'adb: no device' && back,
    `"${raw}", "${known}", "${other}"`];
});
await check('contract/camera-comes-back', async () => {
  // Android lists no cameras while its camera service restarts. The page asked once and stayed off.
  await page.tab.eval(`(() => {
    const media = navigator.mediaDevices, open = media.getUserMedia.bind(media);
    const fake = window.noCamera = {asked: 0, hold: false};
    media.getUserMedia = () => new Promise((_, reject) => {
      fake.asked++;
      fake.refuse = () => reject(new DOMException('Requested device not found', 'NotFoundError'));
      if (!fake.hold) fake.refuse();
    });
    fake.end = () => { media.getUserMedia = open; };
  })()`);
  const asked = () => page.tab.eval('noCamera.asked');
  await page.computerSays('fast:starting');
  await page.computerSays('fast:err:The phone was unplugged');
  const off = await page.until((x) => /Requested device not found/.test(x.status), 5_000);
  const offered = await page.shown('#start');
  // The USB camera starting while a retry waits for its answer ends the retries and takes the button away.
  const before = await page.tab.eval('noCamera.hold = true, noCamera.asked');
  for (const end = Date.now() + 5_000; await asked() === before && Date.now() < end;) await page.state();
  const pending = await asked();
  await page.computerSays('fast:starting');
  const hidden = !await page.shown('#start');
  await page.tab.eval('noCamera.refuse()');
  await page.tab.eval('new Promise((r) => setTimeout(r, 1500))'); // sleep-ok: proves no retry comes, one would after 1000 ms
  const quiet = pending === before + 1 && await asked() === pending;
  await page.tab.eval('noCamera.hold = false');
  await page.computerSays('fast:err:The phone was unplugged');
  await page.until((x) => /Requested device not found/.test(x.status), 5_000);
  await page.tab.eval('noCamera.end()');
  const back = await page.resume(15_000);
  return [/not found/.test(off.status) && offered && hidden && quiet && back.live, `"${off.status}", button shown: ${offered}; USB starting: button gone ${hidden}, no more requests ${quiet}; then "${back.status}" without a tap`];
});
await check('contract/camera-after-hidden', async () => {
  // The USB camera streamed, Chrome's settings covered the page and Akuku connected again. Chrome on
  // Android refuses a page out of sight although the camera is allowed, so the page showed "allow
  // Camera" and stayed off after the person came back. Desktop Chromium does not refuse, so the
  // refusal is replayed here; the connection, the camera and the permission are real.
  await page.tab.eval(`(() => {
    const media = navigator.mediaDevices, open = media.getUserMedia.bind(media), ask = navigator.permissions.query;
    const fake = window.hiddenCamera = {asked: 0, denied: false};
    media.getUserMedia = async (c) => {
      fake.asked++;
      if (document.hidden || fake.denied) throw new DOMException('Permission denied', 'NotAllowedError');
      return open(c);
    };
    fake.see = (seen) => {
      for (const [key, value] of [['hidden', !seen], ['visibilityState', seen ? 'visible' : 'hidden']]) {
        Object.defineProperty(document, key, { get: () => value, configurable: true });
      }
      document.dispatchEvent(new Event('visibilitychange'));
    };
    fake.deny = (on) => {
      fake.denied = on;
      navigator.permissions.query = on ? async () => ({state: 'denied'}) : ask.bind(navigator.permissions);
    };
    fake.end = () => { media.getUserMedia = open; delete navigator.permissions.query; delete document.hidden; delete document.visibilityState; };
  })()`);
  const connected = () => page.tab.eval(`ws?.readyState === 1 && fast === 'off'`);
  const again = async () => {
    await page.computerSays('fast:on');
    await page.tab.eval(`hiddenCamera.see(false); fast = 'unknown'; ws.close()`);
    for (const end = Date.now() + 15_000; !await connected() && Date.now() < end;) await page.state();
    // Akuku repeats what it says to every new connection.
    await page.computerSays('fast:off');
  };
  try {
    await again();
    const away = await page.state();
    await page.tab.eval('hiddenCamera.see(true)');
    const back = await page.until((x) => x.track && (x.live || x.covered), 10_000);
    const covered = back.paused;
    const live = await page.resume(10_000);
    // Now the person really refuses the camera.
    await page.tab.eval('hiddenCamera.deny(true)');
    await again();
    const before = await page.tab.eval('hiddenCamera.asked');
    await page.tab.eval('hiddenCamera.see(true)');
    const denied = await page.until((x) => /allow Camera/.test(x.status), 5_000);
    await page.tab.eval('hiddenCamera.see(false); hiddenCamera.see(true); new Promise((r) => setTimeout(r, 1500))'); // sleep-ok: proves that no second request comes
    const asked = await page.tab.eval('hiddenCamera.asked') - before;
    const button = await page.shown('#start');
    // Allowed again in the browser's settings.
    await page.tab.eval('hiddenCamera.see(false); hiddenCamera.deny(false); hiddenCamera.see(true)');
    const allowed = await page.resume(10_000);
    // The page asks for every shape of the camera once at most, and NotAllowedError ends that at the first.
    return [!!back.track && (!windowed || covered) && live.live && /allow Camera/.test(denied.status) && asked === 1 && button && allowed.live,
      `out of sight: "${away.status}"; back: camera ${back.track ? 'on' : 'off'} without a tap, "${back.status}"${windowed ? `, still covered: ${covered}` : ''}; `
      + `refused: "${denied.status}" after ${asked} request, button ${button}; allowed in the settings: ${allowed.live ? 'live' : allowed.status}`];
  } finally {
    await page.tab.eval('hiddenCamera.end(); true');
  }
});
await check('contract/h264-after-restart', async () => {
  // #4: after one encoder failure the page stayed on JPEG until a reload.
  const again = await page.tab.eval(`(async () => { jpegOnly = true; await startCamera(); return jpegOnly; })()`);
  return [again === false, `JPEG fallback after a camera restart: ${again}`];
});
await check('contract/4k-in-60fps-says-30fps', async () => {
  // In the 60 fps mode the 4K button looked like any other choice, but 4K runs only at 30 fps.
  await page.computerSays('usb:1');
  await page.computerSays('lenses:main|m|1|Main|1');
  await page.computerSays('direct:main,1');
  await page.computerSays('fast:on');
  const sixty = await prop('#r2160 small', 'textContent');
  const enabled = !(await prop('#r2160', 'disabled'));
  // A phone without 4K keeps the disabled button's own tag.
  await page.computerSays('lenses:main|m|1|Main|0');
  const no4k = (await prop('#r2160', 'disabled')) && (await prop('#r2160 small', 'textContent')) === 'USB';
  await page.computerSays('fast:off');
  await page.computerSays('direct:');
  const thirty = await prop('#r2160 small', 'textContent');
  await page.computerSays('usb:0');
  await page.computerSays('lenses:');
  const back = (await page.resume(20_000)).live;
  return [sixty === '30 fps' && enabled && no4k && thirty === 'USB' && back,
    `4K in 60 fps mode: "${sixty}" (enabled: ${enabled}), phone without 4K keeps "USB": ${no4k}, at 30 fps: "${thirty}", live again: ${back}`];
});
await check('contract/4k-locks-30fps', async () => {
  // In 4K the 60 fps button silently dropped an Android phone to 1080p, and an iPhone cable tried 4K at 60 fps.
  const rate = async () => ({
    locked: await prop('#m60', 'disabled'), tag: await prop('#m60 small', 'textContent'),
    pressed: await page.tab.eval(`$('#m60').getAttribute('aria-pressed') === 'true'`),
    sub: await page.tab.eval(`$('#sub').dataset.key`), capture: await page.tab.eval('captureFps()'),
    desktop: await page.tab.eval(`lastControls.split(';').find((c) => c.startsWith('rate'))`)});
  const locked = (s) => s.locked && !s.pressed && s.tag === '1080p' && s.capture === 30
    && /4K · 30 fps/.test(s.sub) && s.desktop === 'rate~30 fps';
  await page.computerSays('controls?');
  await page.computerSays('usb:1');
  await page.computerSays('lenses:main|m|1|Main|1');
  // Akuku up to v0.8.0 says 1 in 4K too, for a lens with its own 60 fps.
  await page.computerSays('direct:main,1');
  await page.computerSays('fast:on');
  await page.computerSays('size:3840x2160');
  const android = await rate();
  await page.computerSays('size:1920x1080');
  const free = !(await prop('#m60', 'disabled')) && (await prop('#m60 small', 'textContent')) === 'USB';
  await page.computerSays('fast:off');
  await page.computerSays('direct:');
  await page.computerSays('usb:0');
  await page.computerSays('lenses:');
  await page.computerSays('cable:1');
  // In one step: the fake camera gives 30 fps, and once it opens the page gives up 60 fps by itself.
  const [before, says, after] = await page.tab.eval(`(() => {
    $('#m60').click();
    const before = captureFps(), says = $('#r2160 small').textContent;
    ws.onmessage({data: 'size:3840x2160'});
    return [before, says, captureFps()];
  })()`);
  const iphone = {...await rate(), capture: after};
  await page.computerSays('size:1280x720');
  await page.computerSays('cable:0');
  const back = (await page.resume(20_000)).live;
  return [locked(android) && free && before === 60 && says === '30 fps' && locked(iphone) && back,
    `Android 4K: ${JSON.stringify(android)}, 60 fps free again at 1080p: ${free}; `
    + `cable at ${before} fps, 4K button says "${says}", then 4K: ${JSON.stringify(iphone)}, live again: ${back}`];
});
// --- Forget this computer: the phone drops the code and the trust, and only a new scan pairs it again
await check('forget', async () => {
  const p = new Page(await openTab(port, url(2)));
  try {
    await p.redact();
    await trustAndGoLive(p);
    const print = await p.tab.eval(`DirectSocket.fingerprint(new URLSearchParams(location.hash.slice(1)).get('f'))`);
    const trusted = () => p.tab.eval(`(localStorage.getItem('trustedFingerprints') || '').includes(${JSON.stringify(print)})`);
    const beforeTrusted = await trusted();
    await p.tab.eval(`window.confirm = () => true`);
    await p.click('#settingsBtn');
    await p.click('#forget');
    const s = await p.until((x) => /No pairing code/.test(x.status), 5_000);
    const hash = () => p.tab.eval(`location.hash`);
    const afterTrusted = await trusted();
    const socket = await p.tab.eval(`ws === null && token === null && stream === null`);
    await p.until((x) => x.clean, 5_000);
    const walk = (direction) => p.tab.eval(`new Promise((r) => {
      const t = setTimeout(() => r('no popstate'), 3000);
      addEventListener('popstate', () => { clearTimeout(t); r(location.hash); }, {once: true});
      history.${direction}();
    })`);
    const left = await walk('forward');
    const back = await walk('back');
    await p.tab.eval(`window.reloadMarker = true; setTimeout(() => location.reload(), 0)`);
    const reloaded = await p.until((x) => x.marked === false && /No pairing code/.test(x.status), 10_000);
    const reloadedHash = await hash();
    await p.tab.navigate('about:blank');
    await p.tab.navigate(url(2));
    const again = await p.until((x) => x.trust, 15_000);
    const ok = beforeTrusted && !afterTrusted && socket && /No pairing code/.test(s.status) && left === '' && back === ''
      && /No pairing code/.test(reloaded.status) && reloadedHash === '' && again.trust;
    const address = (h) => (h === '' ? 'clean' : h.startsWith('#') ? 'code still in the address' : h);
    return [ok, `trusted before: ${beforeTrusted}, after: ${afterTrusted}; "${s.status}"; socket, code and camera dropped: ${socket}; `
      + `forward: ${address(left)}, back: ${address(back)}, reload: "${reloaded.status}", address ${address(reloadedHash)}; the link again: ${again.trust ? 'trust screen' : again.status}`];
  } finally {
    await p.tab.close();
    await page.click('#takeover').catch(() => {});
    await page.goLive(25_000, (x) => !x.takeover);
  }
});
await check('contract/pairing-reset', async () => {
  // The computer made a new pairing code: this phone must stop, say why and not reconnect on its own.
  await page.computerSays('unpaired');
  const s = await page.state();
  const stopped = await page.tab.eval(`stream === null`);
  const later = await page.until((x) => x.live || !/Pairing was reset/.test(x.status), 3_000);
  const idle = await page.tab.eval(`ws === null`);
  await snap(page, 'unpaired');
  return [/Pairing was reset/.test(s.status) && stopped && idle && later.status === s.status,
    `status "${s.status}", camera stopped: ${stopped}, no reconnect after 3 s: ${idle}, status then: "${later.status}"`];
});
page.tab.detach();
main.tab.detach();
process.exit(failed ? 1 : 0);
