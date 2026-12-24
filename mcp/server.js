#!/usr/bin/env node
/* png2svg MCP server.
 *
 * Speaks the Model Context Protocol over stdio (newline-delimited JSON-RPC
 * 2.0) and turns "make me an SVG of this image" into one good result without
 * the agent having to understand palettes, splines or staircase artefacts.
 *
 * Design rules, in order of importance:
 *
 *  1. Never return the SVG. A 600 KB path string costs six figures of tokens
 *     and tells the agent nothing it can act on. Every tool returns a handful
 *     of numbers and a file path; the caller reads the file if it wants to.
 *  2. One call should be enough. The converter's own `--auto` looks at the
 *     picture and picks the settings; this server adds the user's wishes on top,
 *     checks the result and retries itself if the geometry came out defective.
 *     The answer carries a small picture, original next to result, so the agent
 *     can judge with its eyes instead of guessing from numbers.
 *  3. Every automatic choice is a number the caller can override, and the
 *     returned summary echoes what was used, so a follow-up is one field.
 *  4. The result must look hand-made. A usable SVG has a few dozen large
 *     areas, never thousands of microscopic ones: the slivers that appear
 *     between two areas or along a curve are absorbed into their neighbours
 *     before tracing, and `minArea` drops what is left. `INSTRUCTIONS` below
 *     states this for the agent, so it is not just a hidden default.
 *
 * Zero npm dependencies: this is a plain Node script that shells out to the
 * Rust binary, so it stays as portable as the binary itself.
 */

'use strict';

const { spawn } = require('child_process');
const fs = require('fs');
const path = require('path');
const os = require('os');
const zlib = require('zlib');

const { AsyncLocalStorage } = require('async_hooks');

const VERSION = '3.0.0';
/** Newest first. A client that asks for one of these gets it back. */
const PROTOCOLS = ['2025-06-18', '2025-03-26', '2024-11-05'];
/** The first converter that writes other formats and makes stickers. */
const NEEDS = [3, 0, 0];

/**
 * The manual that every MCP client shows to its model on `initialize`.
 *
 * The rules matter more than the tools: an agent that knows why tiny areas are
 * wrong will leave the settings alone and take the first good answer, instead
 * of asking for "more detail" until the picture is full of specks.
 */
const INSTRUCTIONS = [
  'png2svg turns a picture (PNG, JPEG, WebP, HEIC, AVIF, GIF, TIFF, BMP, ICO) into a vector file you can use as-is.',
  '',
  'START WITH vectorize, with the path only',
  'It looks at the picture, picks palette and cleanup, converts, and answers with',
  'a short summary and one small image: the original on the left, the result on',
  'the right. LOOK AT THAT IMAGE. If it is right, hand over the path and stop.',
  '',
  'IF SOMETHING IS OFF: refine, with only the field that should change',
  '`refine` remembers every setting of the last call for that picture.',
  '* a colour is missing or wrong: `colours` a little higher, or `palette` with the',
  '  exact hex values read off the picture',
  '* specks or crumbs: `clean: "strong"`, or fewer `colours`',
  '* ragged borders in a photo: `denoise` up by 1 (never above 4)',
  '* too flat: `detail: "high"`',
  '* the user said it in words: pass the sentence as `notes`',
  'Two calls are enough for one picture. Do not loop on "more quality".',
  '',
  'A CREST, SHIELD OR SOFT-EDGED LOGO ON A PLAIN FIELD: `badge: true`',
  'Add `palette` with the 2-5 real colours. It removes every area that touches',
  'the image edge (the white inside the logo stays) and swallows the specks along',
  'the lettering. Do not add `clean` or more `denoise` on top: both soften letters.',
  '',
  'MANY PICTURES: vectorize_folder',
  'One call for a whole folder, every picture with its own settings. Never call',
  '`vectorize` in a loop for that.',
  '',
  'ANOTHER FILE THAN SVG: `format`',
  'pdf for a print shop, dxf for a laser or CNC, eps for stock sites, png in any',
  'size (`pngSize`), ico for an app icon or favicon.',
  '',
  'SOMETHING MADE OF THE PICTURE: `make`',
  '* `sticker`: a border and a line to cut along. Add `removeBackground: true` when',
  '  the picture stands on a plain field, or the border goes around the rectangle.',
  '* `numbers`: a page to paint by numbers. `paints` limits the colours.',
  '* `outlines`: every line once, to colour in or to engrave.',
  '',
  'A 3D PRINT: make_stl',
  'It needs no SVG first. Pass `widthMm` alone so the picture keeps its shape;',
  'both `widthMm` and `heightMm` only when the user really wants it stretched.',
  '`format: "3mf"` for a multi-colour print: the slicer then colours it by itself.',
  '`back: "mirror"` when the picture must read correctly from behind.',
  '',
  'READING THE SUMMARY',
  '* `off` is the share of pixels clearly different from the original. Flat art is',
  '  at a few percent (the edges); a photo drawn in 24 colours is higher.',
  '* `crossings` should be 0 or close to it. If not: `refine` with more `denoise`.',
  '* `paths` in the tens or hundreds is normal. Tens of thousands means the palette',
  '  is too big or the picture too detailed.',
  '',
  'DO NOT return SVG text to the user. Give the path.',
].join('\n');

/* ------------------------------------------------------------------ binary -- */

/**
 * Find the converter: an explicit path first, then the newest build next to this
 * script (a copy in the project folder is easily older than the last build),
 * then the installed one, then PATH.
 */
function resolveBinary() {
  if (process.env.PNG2SVG_BIN) return process.env.PNG2SVG_BIN;
  const root = path.resolve(__dirname, '..');
  const found = [];
  for (const name of ['png2svg.exe', 'png2svg']) {
    for (const c of [path.join(root, name), path.join(root, 'target', 'release', name)]) {
      try {
        const st = fs.statSync(c);
        if (st.isFile()) found.push({ file: c, at: st.mtimeMs });
      } catch (e) { /* not there */ }
    }
  }
  if (found.length) return found.sort((a, b) => b.at - a.at)[0].file;
  const installed = path.join(process.env.LOCALAPPDATA || '', 'Programs', 'png2svg', 'png2svg.exe');
  if (process.env.LOCALAPPDATA && fs.existsSync(installed)) return installed;
  return 'png2svg'; // hope it is on PATH; the spawn error is reported clearly
}

const BIN = resolveBinary();

/** Ask the converter for its version once. An old one lacks the options used here. */
let binaryCheck = null;
function checkBinary() {
  if (!binaryCheck) {
    binaryCheck = run(['--version'], 15000).then((r) => {
      const m = /(\d+)\.(\d+)\.(\d+)/.exec(r.stdout + r.stderr);
      if (r.code !== 0 || !m) {
        throw new Error('cannot start the converter (' + BIN + '): ' + ((r.stderr || '').trim() || 'no answer') +
          '. Set PNG2SVG_BIN to the full path of png2svg.exe.');
      }
      const have = m.slice(1).map(Number);
      const older = have.map((v, i) => v - NEEDS[i]).find((d) => d !== 0) < 0;
      if (older) {
        throw new Error('png2svg ' + have.join('.') + ' at ' + BIN + ' is too old; this server needs ' +
          NEEDS.join('.') + ' or newer');
      }
    });
    binaryCheck.catch(() => { binaryCheck = null; }); // ask again next time
  }
  return binaryCheck;
}

/* --------------------------------------------------------------- utilities -- */

/** The request being worked on, so a cancel finds the process to stop. */
const current = new AsyncLocalStorage();
const children = new Set();

class Cancelled extends Error {}

function run(args, timeoutMs) {
  const limit = timeoutMs || 180000;
  const job = current.getStore();
  return new Promise((resolve, reject) => {
    if (job && job.cancelled) { reject(new Cancelled()); return; }
    const started = Date.now();
    const out = [];
    const err = [];
    let late = false;
    const child = spawn(BIN, args, { windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
    children.add(child);
    if (job) job.child = child;
    const timer = setTimeout(() => { late = true; child.kill(); }, limit);
    const finish = (code, message) => {
      clearTimeout(timer);
      children.delete(child);
      if (job) job.child = null;
      if (job && job.cancelled) { reject(new Cancelled()); return; }
      resolve({
        code,
        // Joined as bytes: a path with an umlaut may be cut between two chunks.
        stdout: Buffer.concat(out).toString('utf8'),
        stderr: message || (late
          ? 'stopped after ' + Math.round(limit / 1000) + ' s; try a smaller `upscale` or fewer `colours`'
          : Buffer.concat(err).toString('utf8')),
        ms: Date.now() - started,
      });
    };
    child.stdout.on('data', (d) => out.push(d));
    child.stderr.on('data', (d) => err.push(d));
    child.on('error', (e) => finish(-1, String(e && e.message)));
    child.on('close', (code) => finish(code));
  });
}

/**
 * Last JSON value printed on stdout. `--json` prints a one-line ARRAY of
 * per-file reports; callers that convert one file want that object.
 */
function parseJson(text, list) {
  const lines = text.trim().split(/\r?\n/).filter(Boolean);
  for (let i = lines.length - 1; i >= 0; i--) {
    let value;
    try { value = JSON.parse(lines[i]); } catch (e) { continue; }
    if (Array.isArray(value) && !list) return value.length ? value[value.length - 1] : null;
    return value;
  }
  return null;
}

function clamp(v, lo, hi) {
  return Math.max(lo, Math.min(hi, v));
}

function kb(bytes) {
  return Math.round(bytes / 1024) + ' KB';
}

/* ------------------------------------------------------------- free text -- */

/**
 * Turn a sentence from the user into setting hints.
 *
 * The agent is not expected to translate "make the colours flatter but keep
 * the face detailed" into flags; it can pass the sentence straight through and
 * this maps the words it recognises. Unrecognised words change nothing, so a
 * vague note can never make the result worse.
 */
function hintsFromNotes(notes) {
  const h = { colourScale: 1, denoiseBias: 0, detailBias: 0, minAreaBias: 1, cleanBias: 1, reasons: [] };
  if (!notes) return h;
  const s = String(notes).toLowerCase();
  const has = (...words) => words.some((w) => s.includes(w));

  if (has('flat', 'poster', 'simple', 'fewer colour', 'fewer color', 'less colour', 'less color', 'cartoon')) {
    h.colourScale *= 0.6; h.reasons.push('flat colours');
  }
  if (has('more colour', 'more color', 'detailed', 'detail', 'fidelity', 'accurate', 'faithful', '1:1', 'photo')) {
    h.colourScale *= 1.5; h.reasons.push('more detail');
  }
  if (has('smooth', 'clean', 'no stair', 'staircase', 'jagged', 'soft')) {
    h.denoiseBias += 0.8; h.reasons.push('smoother edges');
  }
  if (has('sharp', 'crisp', 'line art', 'lineart', 'outline', 'ink')) {
    h.denoiseBias -= 0.8; h.detailBias += 1; h.reasons.push('sharp edges');
  }
  if (has('speck', 'fragment', 'noise', 'dirt', 'tiny', 'mini')) {
    h.minAreaBias = 4; h.reasons.push('drop small fragments');
  }
  if (has('tiny file', 'small file', 'minify', 'optimise', 'optimize', 'compress')) {
    h.colourScale *= 0.7; h.minAreaBias = Math.max(h.minAreaBias, 3); h.reasons.push('smaller file');
  }
  if (has('professional', 'clean', 'tidy', 'usable', 'real life', 'real-life', 'print', 'plotter', 'cricut', 'laser', 'logo')) {
    h.cleanBias = 2; h.minAreaBias = Math.max(h.minAreaBias, 1.5);
    h.reasons.push('no microscopic areas');
  }
  if (has('dirty', 'messy', 'cluttered', 'mush', 'sliver', 'speck')) {
    h.cleanBias = Math.max(h.cleanBias, 3); h.minAreaBias = Math.max(h.minAreaBias, 2);
    h.reasons.push('stronger cleanup');
  }
  return h;
}

/* -------------------------------------------------------------- autopilot -- */

async function stats(input) {
  const r = await run(['--stats', input], 60000);
  if (r.code !== 0) throw new Error(cleanError(r, input));
  const s = parseJson(r.stdout);
  if (!s) throw new Error('could not read image stats for ' + input);
  return s;
}

function cleanError(r, input) {
  const text = (r.stderr || '').trim();
  if (/not a valid image|unsupported image format/i.test(text)) {
    return 'unsupported image: ' + input + ' (PNG, JPEG, WebP, HEIC, AVIF, GIF, TIFF, BMP or ICO)';
  }
  if (/cannot read file|No such file/i.test(text)) return 'cannot read ' + input;
  if (text) return text.split(/\r?\n/).filter((l) => !/^png2svg \d/.test(l)).slice(0, 3).join(' ');
  return 'png2svg exited with code ' + r.code;
}

/**
 * The options for one run.
 *
 * Three starting points, never mixed: the converter's own `--auto` (default), a
 * named preset, or the badge recipe. Whatever the caller set by hand comes on
 * top and always wins; the converter reports what it really used.
 */
async function plan(input, opts) {
  const hints = hintsFromNotes(opts.notes);
  const set = {
    colours: opts.colours, denoise: opts.denoise, upscale: opts.upscale, minArea: opts.minArea,
    despeckle: opts.despeckle, fit: opts.fit, corner: opts.corner,
    fitError: opts.fitError, palette: opts.palette,
    removeBackground: opts.removeBackground,
  };
  const base = (values) => {
    for (const key of Object.keys(values)) if (set[key] == null) set[key] = values[key];
  };

  if (opts.badge) {
    // A crest or logo on a plain field: the automatic settings already find
    // its exact colours and corners, and read the borders from the soft edge
    // pixels. The recipe adds what a badge wants on top: the field removed and
    // the specks along the lettering swallowed.
    base({ minArea: 30, despeckle: 20, removeBackground: true });
  } else if (!opts.preset) {
    const scale = hints.colourScale * (opts.detailScale || 1);
    const clean = (opts.clean === 'strong' ? 2 : 1) * hints.cleanBias;
    // Only a wish that shifts an automatic value has to know that value.
    if (scale !== 1 || clean !== 1 || hints.denoiseBias || hints.minAreaBias !== 1) {
      const st = await stats(input);
      const wish = {};
      if (scale !== 1) wish.colours = Math.round(clamp(st.autoColours * scale, 2, 96));
      if (hints.denoiseBias) wish.denoise = clamp(st.autoDenoise + hints.denoiseBias, 0, 4);
      if (hints.minAreaBias !== 1) wish.minArea = clamp(st.autoMinArea * hints.minAreaBias, 0, 120);
      if (clean !== 1) wish.despeckle = Math.round(clamp(st.autoDespeckle * clean, 4, 160));
      base(wish);
    }
  } else if (opts.clean === 'strong') {
    base({ despeckle: 12 });
  }
  return { set, hints };
}

/**
 * Convert one image, then judge and repair the result.
 *
 * The repair pass is deliberately narrow. Self-crossing rings are an objective
 * defect (a slicer refuses them, a renderer fills them wrongly) and a little
 * more denoise is the cheapest cure, but not a reliable one: on a 2736x1539
 * photo the second pass once took crossings from 84 up to 116. So it runs only
 * when the defect is dense, goes to a file of its own, and replaces the first
 * result only when it is better.
 */
async function convert(input, opts) {
  await checkBinary();
  const { set, hints } = await plan(input, opts);
  const output = path.resolve(opts.output || defaultOutput(input, '.' + (opts.format || 'svg')));
  if (samePath(output, input)) throw new Error('`output` is the input picture itself');
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'png2svg-mcp-'));
  try {
    const picture = opts.preview === false ? null : path.join(temp, 'compare.png');
    let report = await onePass(input, output, set, opts, picture);
    const attempts = [report.crossings];
    const ratio = report.crossings / Math.max(1, report.paths);
    if (!opts.badge && opts.denoise == null && ratio > 0.04 && report.settings.denoise < 3.2) {
      const again = path.join(temp, 'again' + path.extname(output));
      const again_picture = picture && path.join(temp, 'again.png');
      const second = await onePass(input, again,
        { ...set, denoise: report.settings.denoise + 0.8 }, opts, again_picture);
      attempts.push(second.crossings);
      if (second.crossings < report.crossings) {
        fs.copyFileSync(again, output);
        if (picture) fs.copyFileSync(again_picture, picture);
        report = second;
      }
    }
    return {
      report, attempts, output, hints, settings: report.settings,
      image: picture && readPicture(picture),
    };
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
}

function samePath(a, b) {
  const norm = (f) => (process.platform === 'win32' ? path.resolve(f).toLowerCase() : path.resolve(f));
  return norm(a) === norm(b);
}

/** The comparison as base64, unless it is too big to be worth sending. */
function readPicture(file) {
  try {
    const bytes = fs.readFileSync(file);
    return bytes.length <= 3 * 1024 * 1024 ? bytes.toString('base64') : null;
  } catch (e) {
    return null;
  }
}

/** The command line for a set of values; an empty value is left to the converter. */
function flags(set, opts) {
  const args = [];
  if (opts.preset) args.push('--preset', opts.preset);
  else if (!opts.badge) args.push('--auto');
  for (const [key, flag] of [
    ['colours', '--colors'], ['denoise', '--denoise'], ['upscale', '--upscale'],
    ['minArea', '--min-area'], ['despeckle', '--despeckle'], ['fit', '--fit'],
    ['corner', '--corner'], ['fitError', '--fit-error'],
  ]) {
    if (set[key] != null) args.push(flag, String(set[key]));
  }
  if (set.palette && set.palette.length) args.push('--palette', set.palette.join(','), '--kmeans', '0');
  if (set.removeBackground) args.push('--remove-background');
  for (const [key, flag] of [
    ['format', '--format'], ['pngSize', '--png-size'], ['make', '--make'], ['border', '--border'],
    ['borderColour', '--border-color'], ['paints', '--paints'],
  ]) {
    if (opts[key] != null) args.push(flag, String(opts[key]));
  }
  if (opts.cutLine === false) args.push('--no-cut-line');
  return args;
}

/** One png2svg run at a known output path. */
async function onePass(input, output, set, opts, picture) {
  const args = ['convert', input, '-o', output, '--json', ...flags(set, opts)];
  if (picture) args.push('--compare', picture);
  if (opts.extra) args.push(...opts.extra);
  const r = await run(args, opts.timeoutMs || 240000);
  if (r.code !== 0) {
    const report = parseJson(r.stdout);
    throw new Error((report && report.error) ? report.error + ' (' + input + ')' : cleanError(r, input));
  }
  const report = parseJson(r.stdout);
  if (!report) throw new Error('png2svg produced no report');
  return report;
}

function defaultOutput(input, ext) {
  const dir = path.dirname(input);
  const base = path.basename(input).replace(/\.[^.]+$/, '');
  const made = path.join(dir, base + (ext || '.svg'));
  // A PNG of a PNG must not take its place.
  return samePath(made, input) ? path.join(dir, base + '-new' + ext) : made;
}

/* ---------------------------------------------------------------- folder -- */

/** A whole folder in one run; every picture gets its own automatic settings. */
async function convertFolder(folder, opts) {
  await checkBinary();
  const { set } = await plan(null, { ...opts, badge: opts.badge });
  const what = opts.pattern ? path.join(folder, opts.pattern) : folder;
  if (opts.pattern && /[\\/]/.test(opts.pattern)) throw new Error('`pattern` is a file name like "*.png", without folders');
  const args = ['convert', what, '--json', ...flags(set, opts)];
  if (opts.recursive) args.push('--recursive');
  if (opts.outputDir) args.push('--out-dir', path.resolve(opts.outputDir));
  if (!opts.overwrite) args.push('--skip-existing');
  const r = await run(args, opts.timeoutMs || 1800000);
  const list = parseJson(r.stdout, true);
  if (!Array.isArray(list)) throw new Error(cleanError(r, folder));
  const failed = list.filter((x) => x.error);
  const skipped = list.filter((x) => x.skipped);
  const done = list.filter((x) => !x.error && !x.skipped);
  return { folder, done, skipped, failed };
}

function folderSummary(r, opts) {
  const bytes = r.done.reduce((sum, x) => sum + x.outputBytes, 0);
  const lines = ['ok ' + r.done.length + ' converted · ' + r.skipped.length + ' skipped (the file is there already) · ' +
    r.failed.length + ' failed · ' + kb(bytes),
    'written to ' + (opts.outputDir ? path.resolve(opts.outputDir) : 'the folder of each picture')];
  for (const x of r.failed.slice(0, 5)) lines.push('failed: ' + path.basename(x.input) + ' - ' + x.error);
  if (r.failed.length > 5) lines.push('... and ' + (r.failed.length - 5) + ' more failures');
  // The ones worth a look, not all of them.
  const worst = r.done.filter((x) => x.offShare > 0.1).sort((a, b) => b.offShare - a.offShare).slice(0, 5);
  if (worst.length) {
    lines.push('furthest from the original: ' +
      worst.map((x) => path.basename(x.input) + ' ' + percent(x.offShare)).join(', '));
  }
  return lines.join('\n');
}

function percent(share) {
  return (share * 100).toFixed(share < 0.1 ? 1 : 0) + '%';
}

/* ------------------------------------------------------------------- stl -- */

/**
 * Facts about a binary STL, read from the file itself.
 *
 * The header carries the triangle count, and the vertex block carries the real
 * size, so nothing has to be guessed from the stderr summary. 50 bytes per
 * triangle: normal (12), three vertices (36), attribute (2).
 */
function readStl(file) {
  const stat = fs.statSync(file);
  if (stat.size < 84) throw new Error('the STL is empty: ' + file);
  const head = Buffer.alloc(84);
  const fd = fs.openSync(file, 'r');
  try {
    fs.readSync(fd, head, 0, 84, 0);
    const count = head.readUInt32LE(80);
    if (count === 0) throw new Error('the STL has no triangles: ' + file);
    const lo = [Infinity, Infinity, Infinity];
    const hi = [-Infinity, -Infinity, -Infinity];
    // Read in blocks: a print of a photo can carry millions of triangles, and
    // one buffer for all of them would cost hundreds of megabytes.
    const perBlock = 8192;
    const body = Buffer.alloc(perBlock * 50);
    let done = 0;
    while (done < count) {
      const take = Math.min(perBlock, count - done);
      fs.readSync(fd, body, 0, take * 50, 84 + done * 50);
      for (let i = 0; i < take; i++) {
        let o = i * 50 + 12; // skip the normal of this triangle
        for (let v = 0; v < 3; v++) {
          for (let a = 0; a < 3; a++) {
            const value = body.readFloatLE(o);
            o += 4;
            if (value < lo[a]) lo[a] = value;
            if (value > hi[a]) hi[a] = value;
          }
        }
      }
      done += take;
    }
    return {
      triangles: count,
      bytes: stat.size,
      sizeMm: [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]],
    };
  } finally {
    fs.closeSync(fd);
  }
}

/**
 * Convert one picture straight into a printable STL.
 *
 * The geometry comes from the same autopilot as `vectorize`, so a photo gets a
 * palette and a trace resolution that suit it; only the output changes. The
 * sides stay in proportion unless the caller gives both, which is the one way
 * to stretch the model on purpose.
 */
async function makeStl(input, opts, args) {
  const back = String(args.back || 'flat').toLowerCase();
  if (!['flat', 'mirror', 'through'].includes(back)) {
    throw new Error('back must be flat, mirror or through');
  }
  const numbers = { thicknessMm: 3, widthMm: null, heightMm: null };
  for (const key of Object.keys(numbers)) {
    const value = args[key];
    if (value == null) continue;
    const n = Number(value);
    if (!isFinite(n) || n <= 0) {
      throw new Error(key + ' must be a positive number of millimetres');
    }
    numbers[key] = n;
  }

  const format = String(args.format || 'stl').toLowerCase();
  if (!['stl', '3mf'].includes(format)) {
    throw new Error('format must be stl or 3mf');
  }
  const output = opts.output || defaultOutput(input, format === '3mf' ? '.3mf' : '.stl');
  const extra = [
    '--thickness-mm', String(numbers.thicknessMm),
    '--back', back,
  ];
  if (numbers.widthMm != null) extra.push('--width-mm', String(numbers.widthMm));
  if (numbers.heightMm != null) extra.push('--height-mm', String(numbers.heightMm));

  const r = await convert(input, { ...opts, format, output, extra });
  // A 3MF is a zip of XML: count what the slicer will show instead of reading
  // a binary STL that is not there.
  const stl = format === '3mf' ? read3mf(output) : readStl(output);
  return { ...r, stl, back, format, thickness: numbers.thicknessMm };
}

/** One file out of a zip, found through the directory at its end. */
function zipText(bytes, name) {
  const end = bytes.lastIndexOf(Buffer.from('PK\x05\x06', 'latin1'));
  let at = end < 0 ? bytes.length : bytes.readUInt32LE(end + 16);
  while (at + 46 <= bytes.length && bytes.readUInt32LE(at) === 0x02014b50) {
    const length = bytes.readUInt16LE(at + 28);
    if (bytes.toString('utf8', at + 46, at + 46 + length) === name) {
      const local = bytes.readUInt32LE(at + 42);
      const start = local + 30 + bytes.readUInt16LE(local + 26) + bytes.readUInt16LE(local + 28);
      const data = bytes.subarray(start, start + bytes.readUInt32LE(at + 20));
      return (bytes.readUInt16LE(at + 10) === 8 ? zlib.inflateRawSync(data) : data).toString('utf8');
    }
    at += 46 + length + bytes.readUInt16LE(at + 30) + bytes.readUInt16LE(at + 32);
  }
  throw new Error('the package holds no ' + name);
}

/** The numbers a 3MF carries: size, triangles and one part per colour. */
function read3mf(file) {
  const bytes = fs.readFileSync(file);
  if (bytes.length < 22 || bytes.toString('latin1', 0, 2) !== 'PK') {
    throw new Error('not a 3MF package: ' + file);
  }
  const xml = zipText(bytes, '3D/3dmodel.model');
  const triangles = (xml.match(/<triangle /g) || []).length;
  const parts = (xml.match(/<component objectid=/g) || []).length;
  const colours = (xml.match(/<base name=/g) || []).length;
  let lo = [Infinity, Infinity, Infinity];
  let hi = [-Infinity, -Infinity, -Infinity];
  const vertex = /<vertex x="([-0-9.eE]+)" y="([-0-9.eE]+)" z="([-0-9.eE]+)"\/>/g;
  let m;
  while ((m = vertex.exec(xml))) {
    for (let i = 0; i < 3; i += 1) {
      const v = Number(m[i + 1]);
      if (v < lo[i]) lo[i] = v;
      if (v > hi[i]) hi[i] = v;
    }
  }
  return {
    triangles,
    parts,
    colours,
    bytes: bytes.length,
    sizeMm: [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]],
  };
}

/** Two decimals of a millimetre size. */
function n2(v) {
  return String(Math.round(v * 100) / 100);
}

/** The whole answer for one print, kept to a few lines. */
function stlSummary(r) {
  const s = r.stl;
  const kind = r.format === '3mf'
    ? 'one object · ' + s.parts + ' parts, one per colour, each with its material - the slicer colours it by itself'
    : 'one object · every colour area raised 0.02 mm, so each one is its own surface';
  return [
    'ok ' + r.output,
    'size ' + n2(s.sizeMm[0]) + ' x ' + n2(s.sizeMm[1]) + ' x ' + n2(s.sizeMm[2]) +
      ' mm · ' + s.triangles + ' triangles · ' + kb(s.bytes),
    'print: ' + kind + ' · ' + r.back + ' back · body ' + n2(r.thickness) + ' mm',
    'settings: colours=' + r.settings.colours + ' denoise=' + n1(r.settings.denoise) +
      ' upscale=' + r.settings.upscale + ' minArea=' + n1(r.settings.minArea),
  ].join('\n');
}

/** One decimal place, and never `2.4000000000000004` in a token-priced answer. */
function n1(v) {
  return String(Math.round(v * 10) / 10);
}

/** The whole user-facing answer, kept to a few lines on purpose. */
function summaryLine(r) {
  const rep = r.report;
  const s = r.settings;
  const lines = [
    'ok ' + r.output,
    rep.width + 'x' + rep.height + ' · ' + rep.colors + ' colours · ' +
      rep.paths + ' paths · ' + kb(rep.outputBytes) + ' · ' + rep.millis + ' ms' +
      (rep.auto ? ' · auto: ' + rep.auto.split(':')[0] : ''),
    'quality: meanKink ' + n1(rep.meanKink) + '° · crossings ' + rep.crossings +
      ' · off ' + percent(rep.offShare),
    'settings: colours=' + s.colours + ' denoise=' + n1(s.denoise) +
      ' upscale=' + s.upscale + ' minArea=' + n1(s.minArea) + ' despeckle=' + s.despeckle +
      ' fit=' + s.fit,
  ];
  if (s.palette.length) lines.push('palette: fixed to ' + s.palette.slice(0, 8).join(' '));
  if (s.removeBackground) lines.push('background: removed; areas enclosed by the subject stay');
  if (r.attempts.length > 1) {
    lines.push('retried with more denoise (crossings ' + r.attempts.join(' -> ') +
      (r.attempts[1] < r.attempts[0] ? ')' : ', kept the first)'));
  }
  return lines.join('\n');
}

/* ------------------------------------------------------------------ tools -- */

const PICTURE = { type: 'string', description: 'Absolute path to the picture (PNG, JPEG, WebP, HEIC, AVIF, GIF, TIFF, BMP or ICO).' };

/** What the file is, and what is made of the picture. */
const MADE = {
  format: { type: 'string', enum: ['svg', 'pdf', 'eps', 'dxf', 'png', 'ico'], description: 'svg (default); pdf for print shops, dxf for laser cutters and CNC, eps for stock sites, png in any size, ico for icons.' },
  pngSize: { type: 'integer', minimum: 1, maximum: 30000, description: 'Longer side of a PNG in pixels. Default: the size of the picture.' },
  make: { type: 'string', enum: ['picture', 'sticker', 'numbers', 'outlines'], description: 'picture (default); sticker = a border and a cut line around what is not transparent; numbers = a page to paint by numbers; outlines = only the lines, each once.' },
  border: { type: 'number', minimum: 0, maximum: 50, description: 'Sticker border in percent of the longer side. Default 3.' },
  borderColour: { type: 'string', description: 'Colour of the sticker border as hex. Default white.' },
  cutLine: { type: 'boolean', description: 'false leaves the cut line of a sticker out.' },
  paints: { type: 'integer', minimum: 2, maximum: 64, description: 'The most colours a page to paint asks for. Default 24.' },
};

/** The settings every converting tool takes. One list, so they cannot drift apart. */
const SETTINGS = {
  notes: { type: 'string', description: 'The user\'s own words ("flatter colours", "smoother edges", "clean enough for print"); keywords are mapped to settings.' },
  colours: { type: 'integer', minimum: 2, maximum: 128, description: 'Palette size. Omit to let it decide.' },
  palette: { type: 'array', items: { type: 'string' }, description: 'Exact colours to keep, as hex (["#1b181c","#ffffff","#e3001b"]). No other colour can appear. Read them off the picture; 2-5 entries.' },
  removeBackground: { type: 'boolean', description: 'Make every area that touches the image edge transparent. The white inside the subject stays.' },
  detail: { type: 'string', enum: ['low', 'balanced', 'high', 'max'], description: 'How much of the picture to keep; scales the automatic palette.' },
  clean: { type: 'string', enum: ['normal', 'strong'], description: '"strong" doubles the size of the colour islands that are swallowed: for print, cutters and noisy pictures.' },
  badge: { type: 'boolean', description: 'Recipe for a crest, shield or soft-edged logo with a few flat colours on a plain field: background removed, specks along the lettering swallowed. Add `palette`.' },
  preset: { type: 'string', enum: ['logo', 'icon', 'photo', 'scan', 'lineart'], description: 'A named bundle instead of the automatic settings. `scan` and `lineart` give one ink colour.' },
  denoise: { type: 'number', minimum: 0, maximum: 4, description: 'Blur radius before the colours are reduced. Smooths ragged borders, softens corners.' },
  upscale: { type: 'integer', minimum: 1, maximum: 4, description: 'Trace resolution multiplier. Slower; can help small soft-edged pictures.' },
  minArea: { type: 'number', minimum: 0, maximum: 120, description: 'Drop traced shapes below this many square pixels.' },
  despeckle: { type: 'integer', minimum: 0, maximum: 400, description: 'Swallow colour islands of up to this many pixels before tracing.' },
  fit: { type: 'string', enum: ['spline', 'polygon'], description: 'spline = curves (default), polygon = straight edges, smaller file.' },
  corner: { type: 'number', minimum: 5, maximum: 170, description: 'Turn in degrees that counts as a corner. Lower keeps more corners sharp.' },
  fitError: { type: 'number', minimum: 0.05, maximum: 5, description: 'How far a curve may stray from the measured edge, in pixels. 0.25 = faithful (artwork), 0.5 = photo, 1-2 = few, smooth curves.' },
  preview: { type: 'boolean', description: 'Return the small comparison image (default true). Turn off only when nobody looks at it.' },
};

const WRITES = { readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: false };

const TOOLS = [
  {
    name: 'vectorize',
    title: 'Picture to SVG',
    description:
      'Convert one picture into a clean SVG. The tool to use by default, with the path only: ' +
      'it looks at the picture, picks palette and cleanup itself, converts and checks the result. ' +
      'Returns a short summary, the output path and a small image with original (left) and result ' +
      '(right) to judge it by - never the SVG text. An existing file at `output` is replaced.',
    annotations: WRITES,
    inputSchema: {
      type: 'object',
      properties: {
        path: PICTURE,
        output: { type: 'string', description: 'Output path. Defaults to the input path with the ending of the format.' },
        ...MADE,
        ...SETTINGS,
      },
      required: ['path'],
    },
  },
  {
    name: 'refine',
    title: 'Change a conversion',
    description:
      'Convert the same picture again with a few settings changed. Everything of the last ' +
      'vectorize/refine call for this picture is kept, its output path included, so pass only what ' +
      'should change; `null` puts a field back to automatic.',
    annotations: WRITES,
    inputSchema: {
      type: 'object',
      properties: {
        path: { type: 'string', description: 'The same input picture as before.' },
        output: { type: 'string', description: 'Defaults to the output of the last call.' },
        ...MADE,
        ...SETTINGS,
      },
      required: ['path'],
    },
  },
  {
    name: 'vectorize_folder',
    title: 'Folder to SVGs',
    description:
      'Convert every picture of a folder in one run, each with its own automatic settings. ' +
      'Use this instead of calling `vectorize` in a loop. Pictures that already have an SVG are ' +
      'skipped unless `overwrite` is set. Returns counts, failures and the results worth a look.',
    annotations: { ...WRITES, destructiveHint: false },
    inputSchema: {
      type: 'object',
      properties: {
        path: { type: 'string', description: 'Absolute path to the folder.' },
        pattern: { type: 'string', description: 'Only files that match, e.g. "icon-*.png".' },
        recursive: { type: 'boolean', description: 'Subfolders too.' },
        outputDir: { type: 'string', description: 'Write the SVGs here, with the same subfolders. Default: next to each picture.' },
        overwrite: { type: 'boolean', description: 'Replace SVGs that exist already. Default false.' },
        ...MADE,
        colours: SETTINGS.colours,
        palette: SETTINGS.palette,
        removeBackground: SETTINGS.removeBackground,
        badge: SETTINGS.badge,
        preset: SETTINGS.preset,
      },
      required: ['path'],
    },
  },
  {
    name: 'inspect_image',
    title: 'Look at a picture',
    description:
      'Report what kind of picture this is and which settings `vectorize` would pick, without ' +
      'converting. Not needed before `vectorize`; useful to explain a choice to the user.',
    annotations: { readOnlyHint: true, openWorldHint: false },
    inputSchema: { type: 'object', properties: { path: PICTURE }, required: ['path'] },
  },
  {
    name: 'make_stl',
    title: 'Picture to 3D print',
    description:
      'Convert a picture straight into a printable STL or 3MF - one object, not a pile of parts. ' +
      'A flat body of `thicknessMm` carries the picture; every colour area is raised 0.02 mm more ' +
      'than the one before, so the slicer gives each its own surface and colour. ' +
      'Give `widthMm` alone to keep the picture in proportion. Palette and cleanup are chosen as in ' +
      '`vectorize`. Returns the path and a short summary - never the mesh.',
    annotations: WRITES,
    inputSchema: {
      type: 'object',
      properties: {
        path: PICTURE,
        output: { type: 'string', description: 'Output path. Defaults to the input path with .stl, or .3mf when format is 3mf.' },
        format: {
          type: 'string',
          enum: ['stl', '3mf'],
          description: 'stl (default) = one binary mesh. 3mf = the same solid with one part per colour and the colour written down, so the slicer colours the areas by itself.',
        },
        widthMm: { type: 'number', exclusiveMinimum: 0, description: 'Printed width in millimetres. Omit the height and it follows the picture.' },
        heightMm: { type: 'number', exclusiveMinimum: 0, description: 'Printed height in millimetres. Only together with widthMm, and only to stretch.' },
        thicknessMm: { type: 'number', exclusiveMinimum: 0, description: 'Body thickness under the areas, in millimetres. Default 3.' },
        back: {
          type: 'string',
          enum: ['flat', 'mirror', 'through'],
          description: 'flat = one colour on the back (default); mirror = the picture again, readable from behind; through = the picture straight through, reversed from behind.',
        },
        ...SETTINGS,
      },
      required: ['path'],
    },
  },
];

function detailScale(detail) {
  switch (detail) {
    case 'low': return 0.6;
    case 'high': return 1.4;
    case 'max': return 2.0;
    default: return 1.0;
  }
}

/**
 * Check the arguments against the tool's own schema.
 *
 * A misspelt field used to be ignored without a word, and the agent then
 * believed its wish had been granted. Numbers that arrive as text are accepted.
 */
function checkArguments(tool, given) {
  const props = tool.inputSchema.properties;
  const out = {};
  const problems = [];
  for (const [name, raw] of Object.entries(given || {})) {
    const key = props[name] ? name : name.replace(/([cC])olor/g, '$1olour');
    const rule = props[key];
    if (!rule) {
      problems.push('unknown argument `' + name + '` (known: ' + Object.keys(props).join(', ') + ')');
      continue;
    }
    if (raw === null) { out[key] = null; continue; }
    let value = raw;
    if (rule.type === 'number' || rule.type === 'integer') {
      if (typeof value === 'string' && value.trim() !== '') value = Number(value);
      if (typeof value !== 'number' || !isFinite(value) || (rule.type === 'integer' && !Number.isInteger(value))) {
        problems.push('`' + key + '` must be ' + (rule.type === 'integer' ? 'a whole number' : 'a number'));
        continue;
      }
      if (value < rule.minimum || value > rule.maximum) {
        problems.push('`' + key + '` must be ' + rule.minimum + '..' + rule.maximum);
      } else if (value <= rule.exclusiveMinimum) {
        problems.push('`' + key + '` must be above ' + rule.exclusiveMinimum);
      }
    } else if (rule.type === 'array') {
      if (typeof value === 'string') value = value.split(/[\s,;]+/).filter(Boolean);
      if (!Array.isArray(value) || !value.every((v) => /^#?([0-9a-f]{3}|[0-9a-f]{6})$/i.test(v))) {
        problems.push('`' + key + '` must be a list of hex colours like "#e3001b"');
        continue;
      }
    } else if (typeof value !== rule.type) {
      problems.push('`' + key + '` must be a ' + rule.type);
      continue;
    } else if (rule.enum && !rule.enum.includes(value)) {
      problems.push('`' + key + '` must be one of: ' + rule.enum.join(', '));
    }
    out[key] = value;
  }
  if (typeof out.path !== 'string' || !out.path.trim()) problems.unshift('`path` is required');
  if (problems.length) throw new Error(problems.join('; '));
  return out;
}

/** The arguments of the last conversion per picture: what `refine` builds on. */
const remembered = new Map();

function remember(input, args) {
  remembered.delete(input);
  remembered.set(input, args);
  if (remembered.size > 200) remembered.delete(remembered.keys().next().value);
}

/** Answer of a tool: text for the model, the same facts as data, maybe a picture. */
function answer(text, data, image) {
  const content = [{ type: 'text', text }];
  if (image) content.push({ type: 'image', data: image, mimeType: 'image/png' });
  return { content, structuredContent: data };
}

async function callTool(name, given) {
  const tool = TOOLS.find((t) => t.name === name);
  let args = checkArguments(tool, given);
  const input = path.resolve(args.path.trim().replace(/^"(.*)"$/, '$1'));
  if (!fs.existsSync(input)) throw new Error('no such file: ' + input);
  const folder = fs.statSync(input).isDirectory();
  if (folder !== (name === 'vectorize_folder')) {
    throw new Error(folder
      ? input + ' is a folder; use vectorize_folder'
      : input + ' is a file; use vectorize');
  }

  if (name === 'inspect_image') {
    await checkBinary();
    const s = await stats(input);
    return answer([
      s.width + 'x' + s.height + ' · ' + s.format + ' · ' + s.colours + ' colours · style ' + s.style +
        ' · treated as ' + s.autoKind,
      'transparent ' + (s.transparent * 100).toFixed(1) + '% · saturation ' + s.saturation.toFixed(2) +
        ' · edges ' + (s.edgeDensity * 100).toFixed(1) + '%',
      'suggests: colours=' + s.autoColours + ' denoise=' + s.autoDenoise + ' upscale=' + s.autoUpscale,
    ].join('\n'), s);
  }

  if (name === 'vectorize_folder') {
    const r = await convertFolder(input, args);
    return answer(folderSummary(r, args), {
      converted: r.done.length, skipped: r.skipped.length, failed: r.failed.length,
      files: r.done.slice(0, 200).map((x) => ({ input: x.input, output: x.output, offShare: x.offShare })),
      errors: r.failed.slice(0, 50).map((x) => ({ input: x.input, error: x.error })),
    });
  }

  if (name === 'refine') {
    const last = { ...(remembered.get(input) || {}) };
    // A new starting point drops the fine tuning of the old one.
    if (args.badge || args.preset) {
      for (const key of Object.keys(last)) if (!['output', 'palette'].includes(key)) delete last[key];
    }
    // "More detail" has to move a palette size that an earlier call nailed down.
    if ((args.detail || args.notes) && args.colours === undefined) delete last.colours;
    // Another format, another file name.
    if (args.format && args.format !== (last.format || 'svg')) delete last.output;
    args = { ...last, ...args };
  }
  const opts = { ...args, detailScale: detailScale(args.detail) };
  if (opts.badge && opts.preset) throw new Error('`badge` and `preset` both choose the settings; use one of them');

  if (name === 'make_stl') {
    const r = await makeStl(input, opts, args);
    return answer(stlSummary(r), { output: r.output, ...r.stl, settings: r.settings }, r.image);
  }

  const r = await convert(input, opts);
  remember(input, { ...args, output: r.output });
  const lines = [summaryLine(r)];
  if (r.hints.reasons.length) lines.push('read from notes: ' + r.hints.reasons.join(', '));
  // Only nag when the defect is dense enough to see; a stray crossing among
  // 800 rings is not worth another 2 s of the user's time.
  if (r.report.crossings / Math.max(1, r.report.paths) > 0.04 && r.settings.denoise < 4) {
    lines.push('note: many rings self-cross; refine with denoise=' +
      n1(Math.min(4, r.settings.denoise + 1)) + ' if that matters');
  }
  const rep = r.report;
  return answer(lines.join('\n'), {
    output: r.output, width: rep.width, height: rep.height, colours: rep.colors, paths: rep.paths,
    bytes: rep.outputBytes, meanKink: rep.meanKink, crossings: rep.crossings,
    meanError: rep.meanError, offShare: rep.offShare, auto: rep.auto, settings: r.settings,
  }, r.image);
}

/* ------------------------------------------------------------- json-rpc io -- */

function send(msg) {
  process.stdout.write(JSON.stringify(msg) + '\n');
}

function reply(id, result) {
  send({ jsonrpc: '2.0', id, result });
}

function replyError(id, code, message) {
  send({ jsonrpc: '2.0', id, error: { code, message } });
}

/** Requests being worked on, by id. */
const jobs = new Map();

function cancel(id) {
  const job = jobs.get(id);
  if (!job) return;
  job.cancelled = true;
  if (job.child) job.child.kill();
}

/** Run one tool call; tell a client that asked for it that the work goes on. */
async function runTool(id, params) {
  const job = { cancelled: false, child: null };
  jobs.set(id, job);
  const token = params._meta && params._meta.progressToken;
  const started = Date.now();
  let step = 0;
  const beat = token == null ? null : setInterval(() => {
    send({ jsonrpc: '2.0', method: 'notifications/progress', params: {
      progressToken: token, progress: ++step,
      message: 'tracing, ' + Math.round((Date.now() - started) / 1000) + ' s',
    } });
  }, 2000);
  try {
    const result = await current.run(job, () => callTool(params.name, params.arguments));
    if (!job.cancelled) reply(id, result);
  } catch (e) {
    // A cancelled request gets no answer; that is the protocol.
    if (e instanceof Cancelled || job.cancelled) return;
    reply(id, {
      content: [{ type: 'text', text: 'error: ' + (e && e.message ? e.message : String(e)) }],
      isError: true,
    });
  } finally {
    clearInterval(beat);
    jobs.delete(id);
  }
}

async function handle(msg) {
  if (!msg || typeof msg !== 'object') {
    replyError(null, -32600, 'invalid request');
    return;
  }
  const { id, method, params } = msg;
  if (method === undefined) return; // an answer to something never asked
  const isNotification = id === undefined || id === null;

  try {
    switch (method) {
      case 'initialize': {
        const asked = params && params.protocolVersion;
        reply(id, {
          protocolVersion: PROTOCOLS.includes(asked) ? asked : PROTOCOLS[0],
          capabilities: { tools: {} },
          serverInfo: { name: 'png2svg', title: 'png2svg', version: VERSION },
          instructions: INSTRUCTIONS,
        });
        return;
      }

      case 'notifications/cancelled':
        cancel(params && params.requestId);
        return;

      case 'ping':
        reply(id, {});
        return;

      case 'tools/list':
        reply(id, { tools: TOOLS });
        return;

      case 'tools/call':
        if (!TOOLS.some((t) => t.name === (params && params.name))) {
          replyError(id, -32602, 'unknown tool: ' + (params && params.name));
          return;
        }
        await runTool(id, params);
        return;

      default:
        if (!isNotification) replyError(id, -32601, 'method not found: ' + method);
    }
  } catch (e) {
    if (!isNotification) replyError(id, -32603, String(e && e.message ? e.message : e));
  }
}

function main() {
  let buffer = '';
  process.stdin.setEncoding('utf8');
  process.stdin.on('data', (chunk) => {
    buffer += chunk;
    let idx;
    while ((idx = buffer.indexOf('\n')) >= 0) {
      const line = buffer.slice(0, idx).trim();
      buffer = buffer.slice(idx + 1);
      if (!line) continue;
      let msg;
      try {
        msg = JSON.parse(line);
      } catch (e) {
        replyError(null, -32700, 'parse error');
        continue;
      }
      for (const one of Array.isArray(msg) ? msg : [msg]) handle(one);
    }
  });
  // The client is gone: no converter may keep running for nobody.
  process.stdin.on('end', () => {
    for (const child of children) child.kill();
    process.exit(0);
  });
}

if (require.main === module) main();

module.exports = { hintsFromNotes, detailScale, convert, stats, makeStl, readStl, checkArguments, TOOLS, resolveBinary };
