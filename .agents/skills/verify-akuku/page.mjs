// What a scenario reads from and does to the phone page, over the Chrome DevTools Protocol.
import { readFileSync } from 'node:fs';

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// Every script here gets the run directory as its second argument.
export const windowed = !readFileSync(`${process.argv[3]}/args`, 'utf8').includes('--no-window');

const STATE = `(() => {
  const q = (s) => document.querySelector(s);
  const shown = (s) => !!q(s) && !q(s).hidden;
  const status = q('#status')?.dataset.key ?? q('#status')?.textContent ?? '';
  const stats = q('#stats')?.dataset.key ?? q('#stats')?.textContent ?? '';
  const fps = +(stats.match(/computer: (\\d+) fps/)?.[1] ?? 0);
  return {
    status, stats, fps, sub: q('#sub')?.dataset.key ?? q('#sub')?.textContent ?? '', kind: document.body?.dataset.state ?? '',
    trust: shown('#trust'), takeover: shown('#takeover'), start: shown('#start'),
    lens: q('#lensName')?.dataset.key ?? q('#lensName')?.textContent ?? '', track: typeof stream !== 'undefined' ? stream?.getVideoTracks()[0]?.id ?? '' : '',
    marked: typeof reloadMarker !== 'undefined',
    clean: location.hash === '' && !history.state?.sheet,
    // The button and not the pill, which says so for a picture that stands still as well.
    paused: document.querySelector('#pause')?.getAttribute('aria-pressed') === 'true',
    live: status === 'Live on your computer' && fps > 0,
    covered: status === 'Others see the cover' && fps > 0,
    text: (document.body?.innerText ?? '').replace(/\\s*\\n\\s*/g, ' | '),
  };
})()`;

// Every visible element must fit the viewport width. html and body clip with overflow:hidden, so
// scrollWidth alone misses a child that sticks out; the element rectangles catch it.
const LAYOUT = `(() => {
  const W = innerWidth, bad = [];
  const scrollWidth = Math.max(document.documentElement.scrollWidth, document.body.scrollWidth);
  for (const el of document.querySelectorAll('body *')) {
    if (el.closest('[hidden]') || el.closest('svg') !== null && el.tagName.toLowerCase() !== 'svg') continue;
    if (el.tagName === 'VIDEO' || el.tagName === 'SCRIPT' || el.tagName === 'STYLE') continue;
    const cs = getComputedStyle(el);
    if (cs.display === 'none' || cs.visibility === 'hidden' || +cs.opacity === 0) continue;
    const r = el.getBoundingClientRect();
    if (!r.width || !r.height) continue;
    // Words for a screen reader only, and the two shapes that fill the screen and are cut at its edge.
    if (el.closest('.vh, #notice') && getComputedStyle(el.closest('.vh, #notice')).clipPath !== 'none' || el.matches('#pic, #low')) continue;
    if (r.left < -1 || r.right > W + 1) {
      const name = el.id ? '#' + el.id : el.tagName.toLowerCase() + (el.className && typeof el.className === 'string' ? '.' + el.className.split(' ')[0] : '');
      bad.push(name + ' sticks out at ' + Math.round(r.left) + '..' + Math.round(r.right));
    }
  }
  // Chips over the picture must not cover each other (the stats once hid the アクク and LIVE pills).
  const chips = ['#brandPill', '#livePill', '#lensChip', ...document.querySelector('#info') ? ['#pill', '#info', '#sheet', '#bar'] : ['#stats']].map((s) => [s, document.querySelector(s)])
    .filter(([, el]) => el && !el.closest('[hidden]') && getComputedStyle(el).display !== 'none' && el.getBoundingClientRect().width > 0)
    .map(([s, el]) => [s, el.getBoundingClientRect()]);
  for (let i = 0; i < chips.length; i++) for (let j = i + 1; j < chips.length; j++) {
    const [a, r] = chips[i], [b, q] = chips[j];
    if (r.left < q.right - 1 && q.left < r.right - 1 && r.top < q.bottom - 1 && q.top < r.bottom - 1) bad.push(a + ' covers ' + b);
  }
  return {W, scrollWidth, bad: bad.slice(0, 6)};
})()`;

// Text a browser would translate: every visible text node whose element is not translate="no".
const TRANSLATABLE = `(() => {
  const out = [];
  const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  for (let n = walk.nextNode(); n; n = walk.nextNode()) {
    const text = n.textContent.trim();
    if (!text || !n.parentElement || n.parentElement.closest('script,style')) continue;
    if (n.parentElement.translate !== false) out.push(text.slice(0, 40));
  }
  return {html: document.documentElement.translate, count: out.length, sample: [...new Set(out)].slice(0, 6)};
})()`;

export class Page {
  constructor(tab) {
    this.tab = tab;
  }

  state() {
    return this.tab.eval(STATE);
  }

  // Polls the page until want(state) holds or ms pass, and returns the last state either way.
  async until(want, ms, step = 200) {
    const end = Date.now() + ms;
    let s = await this.state().catch(() => ({}));
    while (!want(s) && Date.now() < end) {
      await sleep(step);
      s = await this.state().catch(() => ({}));
    }
    return s;
  }

  // Live after a break in the picture, which with the window may have covered it.
  async resume(ms, want = () => true) {
    // A break of the network covers it too, but that ends by itself, and Pause would cover it for good.
    const s = await this.until((x) => (x.live || x.paused) && want(x), ms);
    if (!s.paused) return s;
    await this.click('#pause');
    return { ...await this.until((x) => x.live && want(x), 8_000), covered: true };
  }

  // Live after a new connection, whatever it takes a user: with its window Akuku starts covered until
  // somebody uncovers the picture. Resume on the phone does. Without the window the page goes live by
  // itself, and with it that showed others a picture nobody uncovered.
  async goLive(ms, want) {
    const s = await this.resume(ms, want);
    return s.live && !s.covered && windowed ? { ...s, live: false, status: `${s.status} (nobody uncovered it)` } : s;
  }

  click(selector) {
    return this.tab.eval(`(() => { const el = document.querySelector(${JSON.stringify(selector)}); if (!el) throw new Error('no ${selector}'); el.click(); return true; })()`);
  }

  // A finger that presses in the middle of the picture and moves through ys, as shares of its height.
  // `up: false` keeps it on the glass.
  async finger(ys, { up = true, down = true } = {}) {
    const [x, h] = await this.tab.eval('[document.querySelector("#pill").getBoundingClientRect().x + 20, innerHeight]');
    const touch = (type, y) => this.tab.send('Input.dispatchTouchEvent', { type, touchPoints: type === 'touchEnd' ? [] : [{ x, y: y * h }] });
    let at = this.at ?? ys[0];
    if (down) await touch('touchStart', at = ys[0]);
    for (const y of ys) {
      for (const from = at, step = (y - at) / 8; Math.abs(y - at) > 0.001;) {
        at = Math.abs(y - at) < Math.abs(step) * 1.5 ? y : at + step;
        await touch('touchMove', at);
        await sleep(16); // sleep-ok: a finger moves once a frame
        if (from === y) break;
      }
    }
    this.at = at;
    if (up) {
      await sleep(120); // sleep-ok: a finger that rests before it leaves the glass is no flick
      await touch('touchEnd');
    }
  }

  shown(selector) {
    return this.tab.eval(`(() => { const el = document.querySelector(${JSON.stringify(selector)}); return !!el && !el.closest('[hidden]') && getComputedStyle(el).display !== 'none'; })()`);
  }

  layout() {
    return this.tab.eval(LAYOUT);
  }

  translatable() {
    return this.tab.eval(TRANSLATABLE);
  }

  // Blurs the trust text (computer address and fingerprint) so screenshots can go into a public PR.
  redact() {
    return this.tab.eval(`(() => {
      if (document.getElementById('verify-redact')) return true;
      const s = document.createElement('style');
      s.id = 'verify-redact';
      s.textContent = '#trustText{filter:blur(6px)}';
      document.head.append(s);
      return true;
    })()`);
  }

  // Records the text that crosses the data channel, so a check can tell a computer that answers a
  // message from one that predates it, without asking the page about its own feature.
  wire() {
    return this.tab.eval(`(() => {
      if (window.__verifyWire) return true;
      const log = { sent: [], got: [] };
      window.__verifyWire = log;
      const send = ws.send.bind(ws);
      ws.send = (data) => { if (typeof data === 'string') log.sent.push(data); return send(data); };
      const onmessage = ws.onmessage;
      ws.onmessage = (e) => { if (typeof e.data === 'string') log.got.push(e.data); return onmessage(e); };
      return true;
    })()`);
  }

  wireLog() {
    return this.tab.eval(`(() => {
      const w = window.__verifyWire || { sent: [], got: [] };
      return { sent: w.sent.slice(), got: w.got.slice() };
    })()`);
  }

  // Hands the page a message as if the computer had sent it, through the page's own handler.
  computerSays(text) {
    return this.tab.eval(`(() => { if (!ws) throw new Error('not connected'); ws.onmessage({data: ${JSON.stringify(text)}}); return true; })()`);
  }
}
