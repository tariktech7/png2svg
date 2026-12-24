#!/usr/bin/env node
/* End-to-end test for the png2svg MCP server.
 *
 *   node mcp/test.js [image ...]
 *
 * Spawns the real server, speaks JSON-RPC over its stdin/stdout exactly like an
 * agent would, and checks both the protocol and the thing we actually care
 * about: that one `vectorize` call produces a good SVG, and that the answer is
 * short enough to be worth spending tokens on.
 *
 * Zero dependencies; exits non-zero on the first failure.
 */

'use strict';

const { spawn } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');

const here = __dirname;
const serverPath = path.join(here, 'server.js');

let checks = 0;
let failures = 0;

function check(name, ok, detail) {
  checks++;
  if (ok) {
    console.log('  ok    ' + name);
  } else {
    failures++;
    console.log('  FAIL  ' + name + (detail ? ' — ' + detail : ''));
  }
}

function startServer() {
  const child = spawn(process.execPath, [serverPath], {
    stdio: ['pipe', 'pipe', 'pipe'],
    windowsHide: true,
  });
  const pending = new Map();
  const notes = [];
  let nextId = 1;
  let buffer = '';
  let stderr = '';

  child.stderr.on('data', (d) => { stderr += d.toString(); });
  child.stdout.on('data', (d) => {
    buffer += d.toString();
    let idx;
    while ((idx = buffer.indexOf('\n')) >= 0) {
      const line = buffer.slice(0, idx).trim();
      buffer = buffer.slice(idx + 1);
      if (!line) continue;
      let msg;
      try { msg = JSON.parse(line); } catch (e) { continue; }
      if (msg.method) notes.push(msg);
      if (msg.id != null && pending.has(msg.id)) {
        const resolve = pending.get(msg.id);
        pending.delete(msg.id);
        resolve(msg);
      }
    }
  });

  return {
    child,
    notes,
    /** Is the request still without an answer? */
    open(id) { return pending.has(id); },
    get lastId() { return nextId - 1; },
    get stderr() { return stderr; },
    request(method, params) {
      const id = nextId++;
      const msg = { jsonrpc: '2.0', id, method, params };
      child.stdin.write(JSON.stringify(msg) + '\n');
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          pending.delete(id);
          reject(new Error('timeout waiting for ' + method));
        }, 300000);
        pending.set(id, (m) => { clearTimeout(timer); resolve(m); });
      });
    },
    notify(method, params) {
      child.stdin.write(JSON.stringify({ jsonrpc: '2.0', method, params }) + '\n');
    },
    stop() { child.stdin.end(); child.kill(); },
  };
}

function textOf(response) {
  const c = response && response.result && response.result.content;
  if (!Array.isArray(c) || !c.length) return '';
  return c.map((p) => p.text || '').join('\n');
}

async function main() {
  const defaultImages = [
    path.resolve(here, '..', 'testdata', 'logo.png'),
    path.resolve(here, '..', 'testdata', 'jpeg', 'progressive-444.jpg'),
  ];
  const images = process.argv.slice(2).length ? process.argv.slice(2) : defaultImages;

  const srv = startServer();
  try {
    console.log('protocol');

    const init = await srv.request('initialize', {
      protocolVersion: '2024-11-05',
      capabilities: {},
      clientInfo: { name: 'test', version: '1' },
    });
    check('initialize returns a protocol version', !!init.result && !!init.result.protocolVersion,
      JSON.stringify(init).slice(0, 120));
    check('initialize advertises the tools capability',
      !!(init.result && init.result.capabilities && init.result.capabilities.tools));
    check('initialize names the server', !!(init.result && init.result.serverInfo && init.result.serverInfo.name === 'png2svg'));

    srv.notify('notifications/initialized');

    const ping = await srv.request('ping', {});
    check('ping answers with an empty result', !!ping.result && Object.keys(ping.result).length === 0);

    const list = await srv.request('tools/list', {});
    const tools = (list.result && list.result.tools) || [];
    check('tools/list returns five tools', tools.length === 5, String(tools.length));
    check('the tools are the documented ones',
      ['vectorize', 'inspect_image', 'refine', 'make_stl', 'vectorize_folder'].every((n) => tools.some((t) => t.name === n)),
      tools.map((t) => t.name).join(','));
    check('every tool has an object schema',
      tools.every((t) => t.inputSchema && t.inputSchema.type === 'object'));
    check('every tool requires a path',
      tools.every((t) => (t.inputSchema.required || []).includes('path')));

    check('every tool says whether it writes',
      tools.every((t) => t.annotations && typeof t.annotations.readOnlyHint === 'boolean'));
    check('a known protocol version is echoed', init.result.protocolVersion === '2024-11-05');
    const modern = await srv.request('initialize', { protocolVersion: '2099-01-01', capabilities: {} });
    check('an unknown protocol version gets the newest', modern.result.protocolVersion === '2025-06-18');

    const unknown = await srv.request('tools/call', { name: 'nope', arguments: {} });
    check('an unknown tool is a protocol error', !!unknown.error, JSON.stringify(unknown).slice(0, 100));

    const missing = await srv.request('tools/call', {
      name: 'vectorize',
      arguments: { path: path.join(here, 'does-not-exist.png') },
    });
    check('a missing file is an error result, not a crash',
      !!(missing.result && missing.result.isError), JSON.stringify(missing).slice(0, 120));

    for (const image of images) {
      if (!fs.existsSync(image)) {
        check('fixture exists: ' + path.basename(image), false, image);
        continue;
      }
      console.log('');
      console.log('vectorize ' + path.basename(image));

      const out = image.replace(/\.[^.]+$/, '') + '.mcp.svg';
      if (fs.existsSync(out)) fs.unlinkSync(out);

      const res = await srv.request('tools/call', {
        name: 'vectorize',
        arguments: { path: image, output: out },
      });
      const text = textOf(res);
      check('vectorize succeeds', !!(res.result && !res.result.isError), text.slice(0, 200));
      check('the SVG was written', fs.existsSync(out));
      check('the answer is a summary, not the SVG',
        text.length > 0 && text.length < 500, text.length + ' chars');
      check('the answer names the output path', text.includes(out));
      check('the answer reports quality', /quality: meanKink [\d.]+° · crossings \d+/.test(text), text);
      const picture = ((res.result && res.result.content) || []).find((c) => c.type === 'image');
      check('the answer shows original and result as a PNG',
        !!picture && Buffer.from(picture.data, 'base64').slice(1, 4).toString() === 'PNG');
      const data = (res.result && res.result.structuredContent) || {};
      check('the answer carries the facts as data',
        data.output === out && data.offShare >= 0 && data.settings.colours >= 2, JSON.stringify(data).slice(0, 200));
      check('the answer reports the settings used', /settings: colours=\d+ denoise=[\d.]+ upscale=\d+/.test(text), text);

      if (fs.existsSync(out)) {
        const svg = fs.readFileSync(out, 'utf8');
        check('the SVG is well formed at the root', /^<\?xml/.test(svg) && svg.includes('<svg '));
        check('the SVG has real geometry', (svg.match(/fill="#/g) || []).length > 0);
        check('the SVG is not empty', svg.length > 200, svg.length + ' bytes');
      }

      // inspect_image on the same file
      const ins = await srv.request('tools/call', { name: 'inspect_image', arguments: { path: image } });
      const insText = textOf(ins);
      check('inspect_image reports a suggestion', /suggests: colours=\d+ denoise=[\d.]+ upscale=\d+/.test(insText), insText);
      check('inspect_image is short', insText.length < 400, insText.length + ' chars');
    }

    console.log('');
    console.log('make_stl');

    const stlSource = images.find((i) => fs.existsSync(i));
    if (!stlSource) {
      check('make_stl has a picture to work on', false, 'no fixture image');
    } else {
      const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'png2svg-stl-'));
      try {
        const stlPath = path.join(dir, 'print.stl');
        const res = await srv.request('tools/call', {
          name: 'make_stl',
          arguments: { path: stlSource, output: stlPath, widthMm: 60, thicknessMm: 3, back: 'mirror' },
        });
        const text = textOf(res);
        check('make_stl succeeds', !!(res.result && !res.result.isError), text.slice(0, 200));
        check('make_stl writes the file', fs.existsSync(stlPath));
        check('make_stl names the output path', text.includes(stlPath), text.slice(0, 200));
        check('make_stl reports a size in mm and a triangle count',
          /size [\d.]+ x [\d.]+ x [\d.]+ mm · \d+ triangles/.test(text), text);
        check('make_stl says the print is one object', /one object/.test(text), text);

        if (fs.existsSync(stlPath)) {
          const buf = fs.readFileSync(stlPath);
          const count = buf.length >= 84 ? buf.readUInt32LE(80) : 0;
          const head = buf.slice(0, 5).toString('latin1');
          check('the file is a binary STL with triangles', count > 0, 'count=' + count);
          check('the file is not the SVG', head !== '<svg ', JSON.stringify(head));
          check('the file size matches its triangle count', buf.length === 84 + count * 50,
            buf.length + ' bytes for ' + count);
        }

        // The colour version: one part per colour, so the slicer colours it.
        const mfPath = path.join(dir, 'print.3mf');
        const mf = await srv.request('tools/call', {
          name: 'make_stl',
          arguments: { path: stlSource, output: mfPath, widthMm: 60, format: '3mf' },
        });
        const mfText = textOf(mf);
        check('make_stl writes a 3MF when asked', fs.existsSync(mfPath), mfText.slice(0, 200));
        check('the 3MF answer names its parts',
          /parts, one per colour/.test(mfText), mfText);
        if (fs.existsSync(mfPath)) {
          const buf = fs.readFileSync(mfPath);
          check('the 3MF is a zip package', buf.slice(0, 2).toString('latin1') === 'PK',
            JSON.stringify(buf.slice(0, 2).toString('latin1')));
          check('the 3MF holds the model part', buf.includes('3D/3dmodel.model'));
          const facts = mf.result.structuredContent || {};
          check('every part carries a material and has a size',
            facts.parts > 1 && facts.colours >= facts.parts && facts.triangles > 0 && facts.sizeMm[0] > 40 && facts.sizeMm[0] < 60.5,
            JSON.stringify(facts).slice(0, 200));
        }

        const bad = await srv.request('tools/call', {
          name: 'make_stl',
          arguments: { path: stlSource, output: path.join(dir, 'bad.stl'), back: 'sideways' },
        });
        check('a bad back value is an error result, not a crash',
          !!(bad.result && bad.result.isError), JSON.stringify(bad).slice(0, 140));
      } finally {
        fs.rmSync(dir, { recursive: true, force: true });
      }
    }

    console.log('');
    console.log('notes steer the settings');

    const target = images.find((i) => fs.existsSync(i));
    if (target) {
      const flat = await srv.request('tools/call', {
        name: 'refine',
        arguments: { path: target, notes: 'flatter colours please, and smoother edges', output: target.replace(/\.[^.]+$/, '') + '.flat.svg' },
      });
      const flatText = textOf(flat);
      check('a free-text note is acknowledged',
        /read from notes:/.test(flatText), flatText);
      check('the note mentions what it understood',
        /flat colours|smoother edges/.test(flatText), flatText);

      const sharp = await srv.request('tools/call', {
        name: 'refine',
        arguments: { path: target, notes: 'sharper, more detail', output: target.replace(/\.[^.]+$/, '') + '.sharp.svg' },
      });
      const sharpText = textOf(sharp);
      const flatColours = Number((flatText.match(/colours=(\d+)/) || [])[1]);
      const sharpColours = Number((sharpText.match(/colours=(\d+)/) || [])[1]);
      check('asking for detail raises the palette size',
        sharpColours > flatColours, 'flat=' + flatColours + ' sharp=' + sharpColours);
    }

    console.log('');
    console.log('wishes are kept');
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'png2svg-mcp-test-'));
    try {
      const call = (name, args) => srv.request('tools/call', { name, arguments: args });
      const logo = path.join(tmp, 'logo.png');
      fs.copyFileSync(path.resolve(here, '..', 'testdata', 'logo.png'), logo);
      const out = path.join(tmp, 'mine.svg');

      const badge = textOf(await call('vectorize', { path: logo, output: out, badge: true, colours: 3, preview: false }));
      check('badge keeps the colours the caller asked for', /colours=3 /.test(badge), badge);

      await call('vectorize', { path: logo, output: out, corner: 80, colours: 7 });
      const next = await call('refine', { path: logo, denoise: 0.5, preview: false });
      const kept = (next.result.structuredContent || {}).settings || {};
      check('refine keeps the earlier settings', kept.corner === 80 && kept.colours === 7 && kept.denoise === 0.5,
        JSON.stringify(kept));
      check('refine keeps the output path', textOf(next).includes(out), textOf(next));
      check('preview: false sends no picture', next.result.content.length === 1);
      const freed = await call('refine', { path: logo, colours: null, preview: false });
      check('null puts a field back to automatic', freed.result.structuredContent.settings.colours === 4,
        JSON.stringify(freed.result.structuredContent.settings));

      const ink = await call('vectorize', { path: logo, output: out, preset: 'scan', preview: false });
      check('a preset is not overruled', ink.result.structuredContent.settings.fit === 'polygon', textOf(ink));

      const pdf = await call('vectorize', { path: logo, format: 'pdf', make: 'sticker', removeBackground: true, borderColor: '#ffee00' });
      const pdfFile = path.join(tmp, 'logo.pdf');
      check('a sticker as PDF, next to the picture',
        fs.existsSync(pdfFile) && fs.readFileSync(pdfFile).includes('CutContour'), textOf(pdf));
      const png = await call('refine', { path: logo, format: 'png', pngSize: 300 });
      const pngFile = path.join(tmp, 'logo-new.png');
      check('another format gets a file of its own',
        fs.existsSync(pngFile) && fs.readFileSync(pngFile).readUInt32BE(16) <= 300, textOf(png));

      const typo = await call('vectorize', { path: logo, colurs: 4 });
      check('a misspelt argument is an error', typo.result.isError && /unknown argument `colurs`/.test(textOf(typo)), textOf(typo));
      const range = await call('vectorize', { path: logo, denoise: 9 });
      check('a value out of range is an error', range.result.isError && /0\.\.4/.test(textOf(range)), textOf(range));
      const self = await call('vectorize', { path: logo, output: logo });
      check('the picture itself is never overwritten',
        self.result.isError && fs.readFileSync(logo).slice(1, 4).toString() === 'PNG', textOf(self));

      console.log('');
      console.log('vectorize_folder');
      fs.mkdirSync(path.join(tmp, 'in', 'sub'), { recursive: true });
      fs.copyFileSync(logo, path.join(tmp, 'in', 'a.png'));
      fs.copyFileSync(logo, path.join(tmp, 'in', 'sub', 'b.png'));
      fs.writeFileSync(path.join(tmp, 'in', 'broken.png'), 'nothing');
      const folderArgs = { path: path.join(tmp, 'in'), recursive: true, outputDir: path.join(tmp, 'svg') };
      const all = await call('vectorize_folder', folderArgs);
      check('a folder is converted and a broken file reported', /ok 2 converted .* 1 failed/.test(textOf(all)), textOf(all));
      check('subfolders are kept', fs.existsSync(path.join(tmp, 'svg', 'sub', 'b.svg')));
      const twice = textOf(await call('vectorize_folder', folderArgs));
      check('a second run skips what is there', /ok 0 converted · 2 skipped/.test(twice), twice);
      const wrong = await call('vectorize', { path: path.join(tmp, 'in') });
      check('a folder given to vectorize names the right tool', /vectorize_folder/.test(textOf(wrong)), textOf(wrong));

      console.log('');
      console.log('progress and cancel');
      const big = path.resolve(here, '..', 'testdata', 'jpeg', 'progressive-444.jpg');
      srv.request('tools/call', {
        name: 'vectorize',
        arguments: { path: big, output: path.join(tmp, 'big.svg'), upscale: 2, colours: 96 },
        _meta: { progressToken: 'p1' },
      }).catch(() => {});
      const id = srv.lastId;
      await new Promise((r) => setTimeout(r, 2300));
      const running = srv.open(id);
      srv.notify('notifications/cancelled', { requestId: id });
      await new Promise((r) => setTimeout(r, 1500));
      check('a long run reports progress',
        srv.notes.some((n) => n.method === 'notifications/progress' && n.params.progressToken === 'p1'));
      check('a cancelled run stops without an answer', running && srv.open(id), 'was running: ' + running);
      const alive = await srv.request('ping', {});
      check('the server goes on after a cancel', !!alive.result);
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }

    console.log('');
    check('the server logged nothing to stderr', srv.stderr.trim() === '', srv.stderr.slice(0, 200));
  } finally {
    srv.stop();
  }

  console.log('');
  if (failures) {
    console.log(failures + ' of ' + checks + ' checks FAILED');
    process.exit(1);
  }
  console.log('all ' + checks + ' checks passed');
}

main().then(() => process.exit(0)).catch((e) => {
  console.error('test harness crashed:', e && e.message);
  process.exit(2);
});
