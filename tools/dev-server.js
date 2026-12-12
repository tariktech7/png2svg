#!/usr/bin/env node
// Run the editor UI from src/web against a running png2svg backend.
//
//   png2svg serve testdata/editor/fragments.png --port 8792 --no-open
//   node tools/dev-server.js --port 8791 --backend 8792
//
// Then open http://127.0.0.1:8791. Editing src/web/style.css and reloading is
// enough - no Rust rebuild, no cache to bust.
'use strict';

const path = require('path');
const { createServer } = require('../electron/static-server');

const argv = process.argv.slice(2);
const arg = (name, fallback) => {
  const i = argv.indexOf('--' + name);
  return i >= 0 && argv[i + 1] ? argv[i + 1] : fallback;
};

const port = Number(arg('port', 8791));
const backendPort = Number(arg('backend', 8792));
const root = path.resolve(arg('root', path.join(__dirname, '..', 'src', 'web')));

const server = createServer({ root, backendPort });

server.listen(port, '127.0.0.1', () => {
  console.log(`editor UI   http://127.0.0.1:${port}`);
  console.log(`backend     http://127.0.0.1:${backendPort}`);
  console.log(`assets      ${root}`);
});
