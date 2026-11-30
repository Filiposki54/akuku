import { writeFileSync } from 'node:fs';

export async function phoneTab(port) {
  for (let i = 0; i < 40; i++) {
    const list = await fetch(`http://127.0.0.1:${port}/json`).then((r) => r.json()).catch(() => []);
    const tab = list.find((t) => t.type === 'page' && t.url.includes('/cam/index.html'));
    if (tab) return connect(tab.webSocketDebuggerUrl);
    await new Promise((r) => setTimeout(r, 250));
  }
  throw new Error('no phone page tab in chromium');
}

async function connect(url) {
  const ws = new WebSocket(url);
  await new Promise((r) => ws.addEventListener('open', r));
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
