import { writeFileSync } from 'node:fs';

function isAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return true;
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    return e?.code === 'EPERM';
  }
}

export async function phoneTab(port, { timeoutMs = 30_000, pid } = {}) {
  const deadline = Date.now() + timeoutMs;
  let cdpReachable = false;
  let lastPages = [];
  while (Date.now() < deadline) {
    try {
      const res = await fetch(`http://127.0.0.1:${port}/json`, { signal: AbortSignal.timeout(2_000) });
      if (res.ok) {
        cdpReachable = true;
        const list = await res.json();
        lastPages = list.filter((t) => t.type === 'page').map((t) => (t.url ? t.url.split('#')[0] : '(empty)'));
        const tab = list.find((t) => t.type === 'page' && t.url.includes('/cam/index.html'));
        if (tab) return connect(port, tab);
      }
    } catch {
      // Chromium may still be binding the remote debugging port.
    }
    if (!isAlive(pid)) {
      throw new Error('chromium exited before opening phone page');
    }
    await new Promise((r) => setTimeout(r, 250));
  }
  const detail = cdpReachable
    ? `tabs: ${lastPages.length ? lastPages.join(', ') : 'none'}`
    : 'cdp port unreachable';
  throw new Error(`no phone page tab in chromium within ${Math.round(timeoutMs / 1000)}s (${detail})`);
}

// Opens a new tab and loads url in it. Page.navigate keeps the #fragment, which /json/new would drop.
export async function openTab(port, url, setup) {
  const res = await fetch(`http://127.0.0.1:${port}/json/new?about:blank`, { method: 'PUT' });
  const tab = await connect(port, await res.json());
  if (setup) await setup(tab);
  await tab.navigate(url);
  return tab;
}

async function connect(port, target) {
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    ws.addEventListener('open', resolve, { once: true });
    ws.addEventListener('error', (e) => reject(new Error(e.message || 'cdp websocket error')), { once: true });
  });
  let id = 0;
  const pending = new Map();
  const handlers = new Map();
  ws.addEventListener('message', (e) => {
    const m = JSON.parse(e.data);
    if (m.id === undefined) {
      handlers.get(m.method)?.(m.params);
      return;
    }
    const done = pending.get(m.id);
    pending.delete(m.id);
    done?.(m.error ? Promise.reject(new Error(`${m.error.message}`)) : m.result);
  });
  const send = (method, params = {}) => new Promise((r) => {
    pending.set(++id, r);
    ws.send(JSON.stringify({ id, method, params }));
  });
  const evaluate = async (expression) => {
    const out = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
    if (out.exceptionDetails) throw new Error(`page: ${out.exceptionDetails.exception?.description ?? out.exceptionDetails.text}`);
    return out.result.value;
  };
  return {
    send,
    on: (method, fn) => handlers.set(method, fn),
    eval: evaluate,
    shot: async (path) => writeFileSync(path, Buffer.from((await send('Page.captureScreenshot')).data, 'base64')),
    navigate: async (url) => {
      await send('Page.enable');
      await send('Page.navigate', { url });
      for (let i = 0; i < 100 && (await evaluate('document.readyState').catch(() => '')) !== 'complete'; i++) {
        await new Promise((r) => setTimeout(r, 100));
      }
    },
    // A phone-sized viewport: CSS width × height at 2× pixels, with touch and the mobile meta viewport.
    viewport: (width, height) => send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 2, mobile: true }),
    close: async () => {
      ws.close();
      await fetch(`http://127.0.0.1:${port}/json/close/${target.id}`).catch(() => {});
    },
    detach: () => ws.close(),
  };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const [port, cmd, arg] = process.argv.slice(2);
  const tab = await phoneTab(port);
  if (cmd === 'shot') await tab.shot(arg);
  else console.log(JSON.stringify(await tab.eval(arg)));
  tab.detach();
}
