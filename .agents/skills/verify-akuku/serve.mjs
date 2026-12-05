// Serves the phone page the way GitHub Pages does: over http from a real origin, not file://.
// Each port is its own origin, so each one starts without a trusted computer and shows the trust screen.
import { createServer } from 'node:http';
import { readFileSync } from 'node:fs';

const [file, host, ...ports] = process.argv.slice(2);
const page = readFileSync(file);
for (const port of ports) {
  createServer((req, res) => {
    const path = new URL(req.url, 'http://x').pathname;
    if (path !== '/cam/' && path !== '/cam/index.html') {
      res.writeHead(404).end();
      return;
    }
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' }).end(page);
  }).listen(Number(port), host);
}
