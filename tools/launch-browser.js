#!/usr/bin/env node
// Launch png2svg in the browser, serving the current UI from src/web.
//
// The Rust binary embeds its own copy of the front end, which means a CSS edit
// needs a Rust rebuild before the browser sees it. This launcher sidesteps
// that: it starts the binary as a headless backend and serves the UI from
// disk, so what opens is always what is in the source tree.
//
//   node tools/launch-browser.js [--port 8730] [--backend 8731] [--no-open]
'use strict';

const path = require('path');
const net = require('net');
const { spawn, exec } = require('child_process');
const { createServer } = require('../electron/static-server');
const { findBackend } = require('../electron/find-backend');

const ROOT = path.join(__dirname, '..');

const argv = process.argv.slice(2);
const arg = (name, fallback) => {
  const i = argv.indexOf('--' + name);
  return i >= 0 && argv[i + 1] ? argv[i + 1] : fallback;
};

const FRONT = Number(arg('port', 8730));
const BACK = Number(arg('backend', 8731));
const OPEN = !argv.includes('--no-open');

function binary() {
  const found = findBackend(ROOT, (m, p, why) => console.error(`${m} ${p} ${why}`));
  return found && found.path ? found.path : null;
}

function waitForPort(port, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  return new Promise((resolve, reject) => {
    const attempt = () => {
      const socket = net.connect(port, '127.0.0.1');
      socket.once('connect', () => { socket.destroy(); resolve(); });
      socket.once('error', () => {
        socket.destroy();
        if (Date.now() > deadline) reject(new Error('png2svg backend did not start'));
        else setTimeout(attempt, 150);
      });
    };
    attempt();
  });
}

let backend = null;

function stop() {
  if (backend) {
    try { backend.kill(); } catch (e) { /* already gone */ }
    backend = null;
  }
  process.exit(0);
}

async function main() {
  const exe = binary();
  if (!exe) {
    console.error(
      'No runnable png2svg.exe was found.\n' +
      'Build it with `cargo build --release`. If a build exists but Windows\n' +
      'refuses to start it, an application-control policy is blocking the\n' +
      'unsigned exe: allow it in Windows Security and try again.'
    );
    process.exit(1);
  }

  backend = spawn(exe, ['serve', '--blank', '--port', String(BACK), '--no-open'], {
    cwd: ROOT,
    stdio: 'ignore',
    windowsHide: true
  });
  backend.on('exit', () => { backend = null; });

  await waitForPort(BACK);

  const server = createServer({ root: path.join(ROOT, 'src', 'web'), backendPort: BACK });
  server.listen(FRONT, '127.0.0.1', () => {
    const url = `http://127.0.0.1:${FRONT}/`;
    console.log(`png2svg  ${url}`);
    if (OPEN) {
      exec(process.platform === 'win32' ? `start "" "${url}"` : `xdg-open "${url}"`);
    }
  });
}

process.on('SIGINT', stop);
process.on('SIGTERM', stop);
process.on('exit', stop);

main().catch((err) => {
  console.error(String(err && err.message ? err.message : err));
  stop();
});
