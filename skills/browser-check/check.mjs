#!/usr/bin/env node
import { spawn } from 'node:child_process';
import { existsSync, mkdtempSync, readdirSync, rmSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { delimiter, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const USAGE = 'usage: check.mjs PAGE [--click TEXT] [--eval JS] [--wait MS]   PAGE is a file or an http(s) address';
const NAMES = ['chromium', 'chromium-browser', 'google-chrome', 'google-chrome-stable', 'chrome', 'microsoft-edge'];
const APPS = ['Google Chrome', 'Chromium', 'Microsoft Edge', 'Brave Browser'];

function stop(code, name, text) {
  process.stdout.write(`${JSON.stringify({ error: name, message: text })}\n`);
  process.exit(code);
}

function args(argv) {
  const out = { page: null, click: null, eval: null, wait: 800 };
  for (let i = 0; i < argv.length; i += 1) {
    const word = argv[i];
    if (word === '--click' || word === '--eval' || word === '--wait') {
      const value = argv[i + 1];
      if (value === undefined) stop(64, 'usage', USAGE);
      out[word.slice(2)] = word === '--wait' ? Number(value) : value;
      i += 1;
    } else if (out.page === null && !word.startsWith('--')) {
      out.page = word;
    } else {
      stop(64, 'usage', USAGE);
    }
  }
  if (out.page === null || !Number.isFinite(out.wait)) stop(64, 'usage', USAGE);
  return out;
}

function cached() {
  const roots = [join(homedir(), '.cache', 'ms-playwright'), join(homedir(), 'Library', 'Caches', 'ms-playwright')];
  const found = [];
  for (const root of roots) {
    if (!existsSync(root)) continue;
    for (const dir of readdirSync(root).filter((name) => name.startsWith('chromium')).sort().reverse()) {
      for (const tail of ['chrome-linux64/chrome', 'chrome-linux/chrome', 'chrome-linux/headless_shell',
        'chrome-headless-shell-linux64/chrome-headless-shell',
        'chrome-mac/Chromium.app/Contents/MacOS/Chromium',
        'chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing']) {
        found.push(join(root, dir, tail));
      }
    }
  }
  return found;
}

function browser() {
  const named = process.env.BROWSER_CHECK_BROWSER;
  if (named) return existsSync(named) ? named : stop(3, 'no_browser', `BROWSER_CHECK_BROWSER names ${named}, which is not there`);
  const tried = [];
  for (const dir of (process.env.PATH ?? '').split(delimiter)) {
    for (const name of NAMES) tried.push(join(dir, name));
  }
  for (const app of APPS) tried.push(`/Applications/${app}.app/Contents/MacOS/${app}`);
  tried.push(...cached());
  const hit = tried.find((path) => existsSync(path));
  return hit ?? stop(3, 'no_browser', `no Chromium-family browser found (looked for ${NAMES.join(', ')} on PATH, the apps in /Applications and the Playwright cache); set BROWSER_CHECK_BROWSER to one`);
}

function launch(program, profile) {
  const flags = ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run',
    '--no-default-browser-check', '--disable-extensions', '--disable-dev-shm-usage', '--window-size=1280,800',
    'about:blank'];
  if (process.getuid?.() === 0) flags.unshift('--no-sandbox');
  const child = spawn(program, flags, { stdio: ['ignore', 'ignore', 'pipe'] });
  return new Promise((done) => {
    let said = '';
    const timer = setTimeout(() => done({ child, said, why: 'it did not open its debugging port in 20 s' }), 20000);
    child.stderr.on('data', (chunk) => {
      said += chunk;
      const hit = /DevTools listening on (ws:\/\/\S+)/.exec(said);
      if (hit) { clearTimeout(timer); done({ child, address: hit[1] }); }
    });
    child.on('error', (error) => { clearTimeout(timer); done({ child, said, why: String(error) }); });
    child.on('exit', (code, signal) => { clearTimeout(timer); done({ child, said, why: `it ended at once (${signal ?? `exit ${code}`})` }); });
  });
}

function connect(address) {
  const socket = new WebSocket(address);
  const waiting = new Map();
  const heard = [];
  let next = 1;
  socket.addEventListener('message', (event) => {
    const message = JSON.parse(event.data);
    if (message.id !== undefined && waiting.has(message.id)) {
      const [yes, no] = waiting.get(message.id);
      waiting.delete(message.id);
      if (message.error) no(new Error(message.error.message)); else yes(message.result);
    } else if (message.method) {
      for (const listener of heard) listener(message);
    }
  });
  const send = (method, params = {}, sessionId = undefined) => new Promise((yes, no) => {
    const id = next; next += 1;
    waiting.set(id, [yes, no]);
    socket.send(JSON.stringify({ id, method, params, sessionId }));
  });
  return new Promise((yes, no) => {
    socket.addEventListener('open', () => yes({ send, on: (listener) => heard.push(listener), close: () => socket.close() }));
    socket.addEventListener('error', () => no(new Error('the debugging socket did not open')));
  });
}

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

const READ = `(() => {
  const text = (document.body?.innerText ?? '').replace(/\\s+/g, ' ').trim().slice(0, 400);
  const canvases = [...document.querySelectorAll('canvas')].map((canvas) => {
    const box = canvas.getBoundingClientRect();
    let painted = null;
    try {
      const context = canvas.getContext('2d', { willReadFrequently: true });
      if (context && canvas.width > 0 && canvas.height > 0) {
        const data = context.getImageData(0, 0, canvas.width, canvas.height).data;
        let set = 0;
        for (let i = 3; i < data.length; i += 4) if (data[i] !== 0) set += 1;
        painted = Math.round((1000 * set) / (data.length / 4)) / 10;
      }
    } catch { painted = null; }
    return { width: canvas.width, height: canvas.height, shown: [Math.round(box.width), Math.round(box.height)], painted_percent: painted };
  });
  return JSON.stringify({ title: document.title, text, canvases });
})()`;

const CLICK = (label) => `(() => {
  const wanted = ${JSON.stringify(label)}.trim().toLowerCase();
  const all = [...document.querySelectorAll('button, a, input[type=button], input[type=submit], [role=button], [onclick]')];
  const said = (element) => (element.innerText || element.value || element.getAttribute('aria-label') || '').trim().toLowerCase();
  const hit = all.find((element) => said(element) === wanted) ?? all.find((element) => said(element).includes(wanted));
  if (!hit) return JSON.stringify({ found: false, candidates: all.map(said).filter(Boolean).slice(0, 12) });
  hit.click();
  return JSON.stringify({ found: true });
})()`;

async function main() {
  const asked = args(process.argv.slice(2));
  const address = /^https?:\/\//.test(asked.page) ? asked.page : null;
  if (address === null && !existsSync(asked.page)) stop(2, 'no_page', `${asked.page} is not a file here`);
  const url = address ?? pathToFileURL(resolve(asked.page)).href;
  const program = browser();
  const profile = mkdtempSync(join(process.env.TMPDIR ?? tmpdir(), 'browser-check-'));
  const started = await launch(program, profile);
  const end = () => { started.child.kill('SIGKILL'); rmSync(profile, { recursive: true, force: true }); };
  if (!started.address) {
    end();
    const mac = process.platform === 'darwin' ? ' On macOS a browser cannot start inside the shell sandbox: this check needs a session run with the sandbox off, or a person to open the page.' : '';
    stop(3, 'browser_did_not_start', `${program}: ${started.why}.${mac} Its last words: ${started.said.trim().split('\n').slice(-2).join(' | ').slice(0, 300)}`);
  }
  const errors = [];
  const failed = [];
  const asked_for = new Map();
  try {
    const cdp = await connect(started.address);
    const { targetId } = await cdp.send('Target.createTarget', { url: 'about:blank' });
    const { sessionId } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
    const page = (method, params) => cdp.send(method, params, sessionId);
    let loaded = false;
    cdp.on((message) => {
      const p = message.params ?? {};
      if (message.method === 'Runtime.exceptionThrown') {
        const d = p.exceptionDetails ?? {};
        const where = d.url ? ` (${d.url.split('/').pop()}:${(d.lineNumber ?? 0) + 1})` : '';
        errors.push(`uncaught: ${(d.exception?.description ?? d.text ?? '').split('\n')[0]}${where}`);
      } else if (message.method === 'Runtime.consoleAPICalled' && p.type === 'error') {
        errors.push(`console.error: ${(p.args ?? []).map((a) => a.value ?? a.description ?? '').join(' ').slice(0, 300)}`);
      } else if (message.method === 'Log.entryAdded' && p.entry?.level === 'error') {
        errors.push(`${p.entry.source}: ${p.entry.text}${p.entry.url ? ` (${p.entry.url.split('/').pop()})` : ''}`);
      } else if (message.method === 'Network.requestWillBeSent') {
        asked_for.set(p.requestId, p.request.url);
      } else if (message.method === 'Network.loadingFailed' && !p.canceled) {
        failed.push(`${asked_for.get(p.requestId) ?? '?'}: ${p.errorText}`);
      } else if (message.method === 'Network.responseReceived' && p.response.status >= 400) {
        failed.push(`${p.response.url}: ${p.response.status}`);
      } else if (message.method === 'Page.loadEventFired') {
        loaded = true;
      }
    });
    for (const domain of ['Runtime', 'Log', 'Network', 'Page']) await page(`${domain}.enable`);
    await page('Page.navigate', { url });
    for (let waited = 0; !loaded && waited < 15000; waited += 50) await sleep(50);
    await sleep(asked.wait);
    const read = async () => JSON.parse((await page('Runtime.evaluate', { expression: READ, returnByValue: true })).result.value);
    const report = { page: asked.page, loaded, ...(await read()) };
    if (asked.click !== null) {
      const before = report.text;
      const clicked = JSON.parse((await page('Runtime.evaluate', { expression: CLICK(asked.click), returnByValue: true, userGesture: true })).result.value);
      await sleep(Math.max(300, asked.wait / 2));
      const after = (await read()).text;
      report.click = { ...clicked, text_before: before, text_after: after, changed: before !== after };
    }
    if (asked.eval !== null) {
      const got = await page('Runtime.evaluate', { expression: asked.eval, returnByValue: true, awaitPromise: true });
      report.eval = got.exceptionDetails ? { error: got.exceptionDetails.exception?.description ?? got.exceptionDetails.text } : { value: got.result.value ?? got.result.description ?? null };
    }
    report.errors = [...new Set(errors)];
    report.failed = [...new Set(failed)];
    cdp.close();
    end();
    process.stdout.write(`${JSON.stringify(report)}\n`);
    process.exit(report.errors.length + report.failed.length === 0 && loaded ? 0 : 1);
  } catch (error) {
    end();
    stop(4, 'check_failed', String(error?.message ?? error));
  }
}

await main();
