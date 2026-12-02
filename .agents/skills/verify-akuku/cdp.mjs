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
        if (tab) return connect(tab.webSocketDebuggerUrl);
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

async function connect(url) {
  const ws = new WebSocket(url);
  await new Promise((resolve, reject) => {
    ws.addEventListener('open', resolve, { once: true });
    ws.addEventListener('error', (e) => reject(new Error(e.message || 'cdp websocket error')), { once: true });
  });
  let id = 0;
  const pending = new Map();
  ws.addEventListener('message', (e) => {
    const m = JSON.parse(e.data);
    pending.get(m.id)?.(m.result);
  });
  const send = (method, params = {}) => new Promise((r) => {
    pending.set(++id, r);
    ws.send(JSON.stringify({ id, method, params }));
  });
  return {
    eval: async (expression) => (await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true })).result.value,
    shot: async (path) => writeFileSync(path, Buffer.from((await send('Page.captureScreenshot')).data, 'base64')),
    close: () => ws.close(),
  };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const [port, cmd, arg] = process.argv.slice(2);
  const tab = await phoneTab(port);
  if (cmd === 'shot') await tab.shot(arg);
  else console.log(JSON.stringify(await tab.eval(arg)));
  tab.close();
}
