/* Browser test for the png2svg editor UI.
 *
 * The Python smoke test covers the HTTP API; this covers the half that only
 * exists in the browser: that the embedded page loads with no script errors,
 * that the canvases actually paint, that a click selects the area under the
 * cursor, and that wheel / Shift+wheel / merge do what the gestures promise.
 *
 * Usage (the server must already be running):
 *
 *   png2svg serve testdata/editor/fragments.png --port 8791 --no-open
 *   NODE_PATH=<puppeteer dir> node tools/editor_ui_test.js 8791
 *
 * Exits non-zero if any check fails.
 */
'use strict';

const fs = require('fs');
const puppeteer = require('puppeteer');

const PORT = Number(process.argv[2] || 8791);
const URL = `http://127.0.0.1:${PORT}/`;

const failures = [];
let checks = 0;

function check(label, ok, detail) {
  checks++;
  if (ok) {
    console.log(`  ok    ${label}`);
  } else {
    console.log(`  FAIL  ${label}${detail ? ' - ' + detail : ''}`);
    failures.push(label);
  }
  return ok;
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitFor(fn, timeout = 8000, interval = 60) {
  const deadline = Date.now() + timeout;
  for (;;) {
    let v;
    try { v = await fn(); } catch (e) { v = null; }
    if (v) return v;
    if (Date.now() > deadline) return null;
    await sleep(interval);
  }
}

const readStatus = (page) => page.$eval('#status', (e) => e.textContent);
const readSel = (page) => page.$eval('#sel-readout', (e) => e.textContent);
const readChips = (page) => page.$$eval('.chip', (n) => n.map((e) => e.textContent));

async function findPixelForColor(page, hex) {
  return page.evaluate(async (colour) => {
    const response = await fetch('/api/image.png?pixel-probe=' + Date.now());
    const bitmap = await createImageBitmap(await response.blob());
    const canvas = document.createElement('canvas');
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
    const ctx = canvas.getContext('2d', { willReadFrequently: true });
    ctx.drawImage(bitmap, 0, 0);
    const data = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
    const match = /^#([0-9a-f]{6})$/i.exec(colour);
    if (!match) return null;
    const value = parseInt(match[1], 16);
    const r = (value >> 16) & 255, g = (value >> 8) & 255, b = value & 255;
    for (let i = 0; i < data.length; i += 4) {
      if (data[i] === r && data[i + 1] === g && data[i + 2] === b && data[i + 3] > 0) {
        const pixel = i / 4;
        return { x: pixel % canvas.width, y: Math.floor(pixel / canvas.width) };
      }
    }
    return null;
  }, hex);
}

/* The client keeps its zoom in the DOM and its pan at zero until the user
   drags, so the image -> screen mapping can be reconstructed from the page. */
async function imageToClient(page, ix, iy) {
  const g = await page.evaluate(() => {
    const vp = document.getElementById('viewport-edit');
    const r = vp.getBoundingClientRect();
    const zoom = parseFloat(document.getElementById('zoomtag').textContent) / 100;
    const st = window.__probe;
    return { left: r.left, top: r.top, width: r.width, height: r.height, zoom, st };
  });
  const w = g.st.w;
  const h = g.st.h;
  const ox = (g.width - w * g.zoom) / 2;
  const oy = (g.height - h * g.zoom) / 2;
  return {
    x: g.left + ox + (ix + 0.5) * g.zoom,
    y: g.top + oy + (iy + 0.5) * g.zoom,
    zoom: g.zoom
  };
}

async function overlayStats(page) {
  return page.evaluate(() => {
    const c = document.getElementById('overlay');
    const ctx = c.getContext('2d');
    const d = ctx.getImageData(0, 0, c.width, c.height).data;
    let filled = 0;
    let edged = 0;
    for (let i = 0; i < d.length; i += 4) {
      if (d[i + 3] === 0) continue;
      // The fill is translucent cyan, the outline is near-opaque.
      if (d[i + 3] > 200) edged++; else filled++;
    }
    return { filled, edged };
  });
}

async function rasterIsPainted(page) {
  return page.evaluate(() => {
    const c = document.getElementById('raster');
    const ctx = c.getContext('2d');
    const d = ctx.getImageData(0, 0, c.width, c.height).data;
    let opaque = 0;
    let coloured = 0;
    for (let i = 0; i < d.length; i += 4) {
      if (d[i + 3] === 0) continue;
      opaque++;
      if (d[i] !== d[i + 1] || d[i + 1] !== d[i + 2]) coloured++;
    }
    return { opaque, coloured };
  });
}

async function main() {
  const browser = await puppeteer.launch({
    headless: true,
    args: ['--no-proxy-server', '--disable-dev-shm-usage', '--no-sandbox']
  });

  const page = await browser.newPage();
  await page.setViewport({ width: 1400, height: 900 });

  const consoleErrors = [];
  const pageErrors = [];
  page.on('console', (m) => {
    if (m.type() === 'error') consoleErrors.push(m.text());
  });
  page.on('pageerror', (e) => pageErrors.push(String(e && e.message ? e.message : e)));
  page.on('requestfailed', (r) => {
    consoleErrors.push('requestfailed ' + r.url() + ' ' + (r.failure() || {}).errorText);
  });

  // Cache disabled so a stale app.js cannot hide a regression.
  const cdp = await page.target().createCDPSession();
  await cdp.send('Network.setCacheDisabled', { cacheDisabled: true });

  console.log('page load');
  const res = await page.goto(URL, { waitUntil: 'domcontentloaded', timeout: 20000 });
  check('page responds 200', res && res.status() === 200, res && String(res.status()));

  const ready = await waitFor(async () => {
    const s = await readStatus(page);
    return s.startsWith('ready') ? s : null;
  });
  check('client reached the ready state', !!ready, await readStatus(page));
  check('no uncaught page errors', pageErrors.length === 0, pageErrors.join(' | '));
  check('no console errors', consoleErrors.length === 0, consoleErrors.slice(0, 3).join(' | '));

  // The client is an IIFE, so read the state through a probe the test installs.
  await page.evaluate(async () => {
    const d = await (await fetch('/api/state')).json();
    window.__probe = { w: d.width, h: d.height, components: d.components };
  });

  console.log('chrome and canvases');
  const chips = await readChips(page);
  check('header shows four chips', chips.length === 4, chips.join(' / '));
  check('header reports the image size', chips.some((c) => /^\d+ x \d+$/.test(c)), chips.join(' / '));
  check('header reports the area count', chips.some((c) => /areas?$/.test(c)), chips.join(' / '));

  const raster = await rasterIsPainted(page);
  check('raster canvas is painted', raster.opaque > 1000, JSON.stringify(raster));
  check('raster canvas shows colour', raster.coloured > 100, JSON.stringify(raster));

  const swatches = await page.$$eval('.swatch', (n) => n.length);
  check('palette swatches rendered', swatches >= 2, String(swatches));
  check('quality readout filled in',
    (await page.$$eval('#quality dt', (n) => n.length)) === 6);
  check('SVG preview image loaded',
    await page.evaluate(() => {
      const im = document.getElementById('svg-prev');
      return im.complete && im.naturalWidth > 0;
    }));

  const before = await overlayStats(page);
  check('overlay starts empty', before.filled === 0 && before.edged === 0, JSON.stringify(before));

  console.log('hover outlines the area under the cursor');
  const probe = await page.evaluate(() => window.__probe);
  const centre = await imageToClient(page, Math.floor(probe.w / 2), Math.floor(probe.h / 2));
  await page.mouse.move(centre.x, centre.y);
  const hoverStatus = await waitFor(async () => {
    const s = await readStatus(page);
    return /^area \d+/.test(s) ? s : null;
  });
  check('hovering reports an area in the status bar', !!hoverStatus, await readStatus(page));
  const hovered = await overlayStats(page);
  check('hover painted an outline', hovered.edged > 0, JSON.stringify(hovered));

  console.log('click selects the area under the cursor');
  await page.mouse.click(centre.x, centre.y);
  const sel1 = await waitFor(async () => {
    const s = await readSel(page);
    return s.startsWith('1 area') ? s : null;
  });
  check('clicking selected exactly one area', !!sel1, await readSel(page));
  const selOverlay = await overlayStats(page);
  check('selection painted a translucent fill', selOverlay.filled > 100, JSON.stringify(selOverlay));
  check('selection painted an outline', selOverlay.edged > 0, JSON.stringify(selOverlay));

  console.log('wheel grows, Shift+wheel pulls in fragments');
  await page.mouse.wheel({ deltaY: -120 });
  const grown = await waitFor(async () => {
    const s = await readSel(page);
    const m = /^(\d+) areas?/.exec(s);
    return m && Number(m[1]) > 1 ? s : null;
  });
  check('wheel up grew the selection', !!grown, await readSel(page));
  const grownCount = Number(/^(\d+)/.exec(await readSel(page))[1]);

  await page.mouse.wheel({ deltaY: 120 });
  const shrunk = await waitFor(async () => {
    const s = await readSel(page);
    const m = /^(\d+) areas?/.exec(s);
    return m && Number(m[1]) < grownCount ? s : null;
  });
  check('wheel down retraced the growth', !!shrunk, await readSel(page));

  await page.mouse.click(centre.x, centre.y);
  await waitFor(async () => (await readSel(page)).startsWith('1 area'));
  await page.keyboard.down('Shift');
  await page.mouse.wheel({ deltaY: -120 });
  await page.keyboard.up('Shift');
  const frags = await waitFor(async () => {
    const s = await readSel(page);
    const m = /^(\d+) areas?/.exec(s);
    return m && Number(m[1]) > 1 ? s : null;
  });
  check('Shift+wheel absorbed the fragments', !!frags, await readSel(page));
  const fragCount = Number(/^(\d+)/.exec(await readSel(page))[1]);
  check('the fragment gesture stopped short of everything',
    fragCount < probe.components, `${fragCount} of ${probe.components}`);

  console.log('merge');
  const chipsBefore = await readChips(page);
  const qualityBefore = await page.$eval('#quality', (e) => e.textContent);
  const mergeDisabled = await page.$eval('#btn-merge', (b) => b.disabled);
  check('merge button is enabled with a selection', mergeDisabled === false);

  await page.click('#btn-merge');
  const merged = await waitFor(async () => {
    const c = await readChips(page);
    const m = /(\d+) areas?/.exec(c[c.length - 1] || '');
    return m && Number(m[1]) < probe.components ? c : null;
  });
  check('merge reduced the area count', !!merged,
    (await readChips(page)).join(' / '));
  check('merge changed the quality readout',
    (await page.$eval('#quality', (e) => e.textContent)) !== qualityBefore);
  check('merge cleared the selection', (await readSel(page)).startsWith('nothing'));
  check('merge enabled undo', (await page.$eval('#btn-undo', (b) => b.disabled)) === false);
  check('raster repainted after the merge',
    (await rasterIsPainted(page)).opaque > 1000);

  console.log('undo');
  await page.click('#btn-undo');
  const undone = await waitFor(async () => {
    const c = await readChips(page);
    return c[c.length - 1] === chipsBefore[chipsBefore.length - 1] ? c : null;
  });
  check('undo restored the area count', !!undone, (await readChips(page)).join(' / '));
  check('redo became available', (await page.$eval('#btn-redo', (b) => b.disabled)) === false);

  console.log('smoothing slider');
  const svgBefore = await page.$eval('#svg-prev', (im) => im.src);
  const kinkBefore = await page.$eval('#quality', (e) => e.textContent);
  await page.$eval('#corner', (el) => {
    el.value = '170';
    el.dispatchEvent(new Event('input', { bubbles: true }));
  });
  const kinkChanged = await waitFor(async () => {
    const t = await page.$eval('#quality', (e) => e.textContent);
    return t !== kinkBefore ? t : null;
  });
  check('moving a slider re-rendered the preview', !!kinkChanged);
  const svgAfter = await page.$eval('#svg-prev', (im) => im.src);
  check('the preview URL was refreshed', svgAfter !== svgBefore, `${svgBefore} -> ${svgAfter}`);
  check('the slider value was echoed into the label',
    (await page.$eval('#corner-tag', (e) => e.textContent)) === '170\u00b0');
  await page.$eval('#corner', (el) => {
    el.value = '60';
    el.dispatchEvent(new Event('input', { bubbles: true }));
  });

  console.log('view modes and zoom');
  // Check the *rendered* state, not just the attribute: an author `display`
  // rule beats the UA's `[hidden] { display: none }`, so a toggled element can
  // be `hidden` and still on screen.
  const visible = (sel) => page.$eval(sel, (e) => !e.hidden && e.offsetParent !== null);
  check('split mode hides the opacity control', (await visible('#opacity-row')) === false);

  await page.click('#viewmodes button[data-view="overlay"]');
  check('overlay mode reveals the inline SVG',
    (await page.$eval('#svg-inline', (im) => im.hidden)) === false);
  check('overlay mode shows the opacity control', (await visible('#opacity-row')) === true);
  check('overlay mode hides the second pane',
    (await page.$eval('#pane-prev', (e) => e.offsetParent === null)) === true);

  await page.click('#viewmodes button[data-view="preview"]');
  check('SVG-only mode shows the inline SVG', (await page.$eval('#svg-inline', (im) => im.hidden)) === false);
  check('SVG-only mode hides the opacity control', (await visible('#opacity-row')) === false);

  await page.click('#viewmodes button[data-view="split"]');
  check('split mode hides the inline SVG again',
    (await page.$eval('#svg-inline', (im) => im.hidden)) === true);
  check('split mode brings the second pane back',
    (await page.$eval('#pane-prev', (e) => e.offsetParent !== null)) === true);

  const zoomBefore = await page.$eval('#zoomtag', (e) => e.textContent);
  await page.click('#zoom-in');
  const zoomAfter = await page.$eval('#zoomtag', (e) => e.textContent);
  check('zoom in changed the zoom tag', zoomAfter !== zoomBefore, `${zoomBefore} -> ${zoomAfter}`);
  await page.click('#zoom-fit');
  check('fit restored a sensible zoom',
    parseFloat(await page.$eval('#zoomtag', (e) => e.textContent)) > 50,
    await page.$eval('#zoomtag', (e) => e.textContent));

  console.log('save');
  await page.click('#btn-save');
  const saved = await waitFor(async () => {
    const t = await page.$eval('#save-readout', (e) => e.textContent.trim());
    return t.endsWith('.svg') ? t : null;
  });
  check('save reported a path in the panel', !!saved, await page.$eval('#save-readout', (e) => e.textContent));

  console.log('blank canvas and PNG upload');
  await page.click('#btn-new');
  const blankReady = await waitFor(async () => {
    const c = await readChips(page);
    return c.some((value) => value === '1 x 1') ? c : null;
  });
  check('New image returns to the blank canvas', !!blankReady, (await readChips(page)).join(' / '));
  check('blank canvas shows its upload prompt',
    await page.$eval('#dropzone', (e) => !e.hidden && e.offsetParent !== null));
  check('blank-canvas prompt does not cover the toolbar',
    await page.$eval('#btn-open', (e) => e.offsetParent !== null));
  check('blank-canvas prompt exposes an explicit choose button',
    await page.$eval('#dropzone-open', (e) => e.offsetParent !== null));
  check('Open PNG is visible without an image',
    await page.$eval('#btn-open', (e) => e.offsetParent !== null));

  let unexpectedFileChooserCount = 0;
  const cancelUnexpectedChooser = (chooser) => {
    unexpectedFileChooserCount++;
    chooser.cancel().catch(() => {});
  };
  page.on('filechooser', cancelUnexpectedChooser);
  const blankStage = await page.$eval('#stage', (e) => {
    const r = e.getBoundingClientRect();
    return { x: r.x, y: r.y, width: r.width, height: r.height };
  });
  await page.mouse.click(blankStage.x + blankStage.width - 20, blankStage.y + blankStage.height - 20);
  await sleep(180);
  check('clicking empty canvas does not open Explorer', unexpectedFileChooserCount === 0,
    String(unexpectedFileChooserCount));
  page.off('filechooser', cancelUnexpectedChooser);

  const [fileChooser] = await Promise.all([
    page.waitForFileChooser(),
    page.click('#dropzone-open')
  ]);
  await fileChooser.accept(['testdata/editor/fragments.png']);
  const uploaded = await waitFor(async () => {
    const c = await readChips(page);
    return c.some((value) => value === 'fragments.png') && c.some((value) => /^\d+ x \d+$/.test(value))
      ? c : null;
  });
  check('upload reports the selected PNG name and dimensions', !!uploaded,
    (await readChips(page)).join(' / '));
  check('upload prompt hides after successful upload',
    await page.$eval('#dropzone', (e) => e.hidden && e.offsetParent === null));
  check('uploaded PNG is painted in the raster view',
    (await waitFor(async () => {
      const stats = await rasterIsPainted(page);
      return stats.opaque > 1000 && stats.coloured > 100 ? stats : null;
    })) !== null);
  check('uploaded image has a loaded live SVG preview',
    await waitFor(() => page.evaluate(() => {
      const im = document.getElementById('svg-prev');
      return im.complete && im.naturalWidth > 0 && im.naturalHeight > 0;
    })) !== null);

  const uploadedProbe = await page.evaluate(async () => {
    const d = await (await fetch('/api/state')).json();
    window.__probe = { w: d.width, h: d.height, components: d.components };
    return window.__probe;
  });
  const uploadedCentre = await imageToClient(page,
    Math.floor(uploadedProbe.w / 2), Math.floor(uploadedProbe.h / 2));
  await page.mouse.click(uploadedCentre.x, uploadedCentre.y);
  check('canvas remains interactive after uploading',
    await waitFor(async () => (await readSel(page)).startsWith('1 area')) !== null,
    await readSel(page));

  await page.click('#btn-remove');
  check('Remove image restores the upload prompt',
    await waitFor(() => page.$eval('#dropzone', (e) => !e.hidden && e.offsetParent !== null)) !== null);

  const pngBytes = Array.from(fs.readFileSync('testdata/editor/fragments.png'));
  await page.evaluate((bytes) => {
    const transfer = new DataTransfer();
    transfer.items.add(new File([new Uint8Array(bytes)], 'dragged.png', { type: 'image/png' }));
    const enter = new DragEvent('dragenter', {
      bubbles: true,
      cancelable: true,
      dataTransfer: transfer
    });
    const over = new DragEvent('dragover', {
      bubbles: true,
      cancelable: true,
      dataTransfer: transfer
    });
    document.dispatchEvent(enter);
    document.dispatchEvent(over);
    const target = document.getElementById('stage');
    target.dispatchEvent(new DragEvent('drop', {
      bubbles: true,
      cancelable: true,
      dataTransfer: transfer
    }));
  }, pngBytes);
  check('drag-and-drop uploads a PNG',
    await waitFor(async () => (await readChips(page)).includes('dragged.png')) !== null,
    (await readChips(page)).join(' / '));
  check('drag-and-drop updates the live SVG',
    await waitFor(() => page.evaluate(() => {
      const im = document.getElementById('svg-prev');
      return im.complete && im.naturalWidth > 0;
    })) !== null);
  check('drag-and-drop hides the upload prompt again',
    await page.$eval('#dropzone', (e) => e.hidden && e.offsetParent === null));

  console.log('multi-colour and circular selection tools');
  await page.click('#btn-clear');
  const brushState = await page.evaluate(async () => {
    const d = await (await fetch('/api/state')).json();
    window.__probe = { w: d.width, h: d.height, components: d.components };
    return d;
  });
  const samples = [];
  for (let label = 0; label < brushState.palette.length && samples.length < 2; label++) {
    const pixel = await findPixelForColor(page, brushState.palette[label]);
    if (pixel) samples.push({ label, pixel });
  }
  check('test image has at least two selectable palette colours', samples.length === 2,
    JSON.stringify(samples));

  if (samples.length === 2) {
    await page.click('#btn-multiselect');
    const multiOn = await page.$eval('#btn-multiselect', (b) => b.getAttribute('aria-pressed') === 'true');
    check('multi-select mode toggles on', multiOn);
    for (const sample of samples) {
      await page.click(`#palette .swatch[data-label="${sample.label}"]`);
      const point = await imageToClient(page, sample.pixel.x, sample.pixel.y);
      await page.mouse.click(point.x, point.y);
    }
    check('ordinary clicks retain selections across two colours',
      await waitFor(async () => (await readSel(page)).startsWith('2 areas')) !== null,
      await readSel(page));

    await page.click('#btn-clear');
    await page.click('#btn-multiselect');
    await page.click('#btn-brush');
    await page.$eval('#brush-size', (input) => {
      input.value = '4';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    const [first, second] = samples;
    await page.click(`#palette .swatch[data-label="${first.label}"]`);
    const firstPoint = await imageToClient(page, first.pixel.x, first.pixel.y);
    await page.mouse.move(firstPoint.x, firstPoint.y);
    check('circular brush cursor appears and scales with image zoom',
      await page.$eval('#brush-cursor', (e) => !e.hidden && e.getBoundingClientRect().width >= 4));
    await page.mouse.click(firstPoint.x, firstPoint.y);
    const firstSelected = await waitFor(async () => {
      const m = /^(\d+) areas?/.exec(await readSel(page));
      return m && Number(m[1]) > 0 ? Number(m[1]) : null;
    });
    check('circle selects a region of its chosen colour', firstSelected !== null, await readSel(page));

    await page.click(`#palette .swatch[data-label="${second.label}"]`);
    const secondPoint = await imageToClient(page, second.pixel.x, second.pixel.y);
    await page.mouse.click(secondPoint.x, secondPoint.y);
    const multipleSelected = await waitFor(async () => {
      const m = /^(\d+) areas?/.exec(await readSel(page));
      return m && Number(m[1]) > (firstSelected || 0) ? Number(m[1]) : null;
    });
    check('a second colour adds to the existing circle selection', multipleSelected !== null,
      await readSel(page));
    await page.click('#btn-brush');
    await page.click(`#palette .swatch[data-label="0"]`);
    await page.click('#btn-merge');
    check('combined multi-colour selection merges together',
      await waitFor(async () => (await readSel(page)).startsWith('nothing selected')) !== null);
  }

  console.log('palette merge folds the marked colour into another');

  const swatchLabels = () => page.$$eval('#palette .swatch', (n) => n.map((b) => b.dataset.label));
  const palCount = () => page.$eval('#pal-count', (e) => e.textContent);
  const readAreas = () => page.evaluate(async () => {
    const d = await (await fetch('/api/state?probe=' + Date.now())).json();
    return d.labelAreas;
  });
  const readSvg = () => page.evaluate(async () =>
    (await fetch('/api/svg?probe=' + Date.now())).text());
  const chooserVisible = async () => {
    const shown = await page.$eval('#merge-chooser', (e) => !e.hidden && e.offsetParent !== null);
    return shown ? true : null;
  };

  if (samples.length >= 1) {
    const victim = String(samples[0].label);
    const victimHex = brushState.palette[samples[0].label];
    const before = await swatchLabels();
    const countBefore = await palCount();

    check('the palette lists the colour we are about to merge',
      before.includes(victim), before.join(','));

    // Clicking a swatch marks exactly it with the red frame.
    await page.click(`#palette .swatch[data-label="${victim}"]`);
    const markedInfo = await page.evaluate((lbl) => {
      const marked = [...document.querySelectorAll('.swatch.marked')].map((b) => b.dataset.label);
      const victimEl = document.querySelector(`#palette .swatch[data-label="${lbl}"]`);
      return {
        marked,
        hasRed: victimEl ? getComputedStyle(victimEl).boxShadow.includes('255, 123, 114') : false
      };
    }, victim);
    check('clicked swatch is the only marked one',
      markedInfo.marked.length === 1 && markedInfo.marked[0] === victim,
      JSON.stringify(markedInfo));
    check('marked swatch carries the red frame', markedInfo.hasRed);

    // "Merge away…" asks the server for the plausible targets and shows them.
    await page.click('#pal-merge');
    check('Merge away opens the chooser', (await waitFor(chooserVisible)) === true);

    const chooser = await page.evaluate(() => ({
      title: document.getElementById('merge-title').textContent,
      adjacent: document.getElementById('merge-adjacent-detail').textContent,
      similar: document.getElementById('merge-similar-detail').textContent,
      adjacentOff: document.getElementById('merge-adjacent').disabled,
      similarOff: document.getElementById('merge-similar').disabled
    }));
    check('the chooser names the colour being merged away',
      chooser.title.includes(victimHex), JSON.stringify(chooser));
    const offered = chooser.adjacentOff ? chooser.similar : chooser.adjacent;
    check('the chooser names a concrete target with a hex',
      offered.trim().length > 0 && /#[0-9a-f]{6}/i.test(offered), JSON.stringify(chooser));

    // Cancel leaves the palette exactly as it was.
    await page.click('#merge-cancel');
    const closed = await waitFor(async () => {
      const hidden = await page.$eval('#merge-chooser', (e) => e.hidden && e.offsetParent === null);
      return hidden ? true : null;
    });
    check('Cancel hides the chooser', closed === true);
    check('Cancel left the palette untouched',
      (await swatchLabels()).length === before.length && (await palCount()) === countBefore,
      await palCount());

    const targets = await page.evaluate(async (lbl) =>
      (await fetch('/api/merge-targets?label=' + lbl)).json(), victim);
    check('the server offers at least one merge target',
      !!(targets.adjacent || targets.similar), JSON.stringify(targets));

    // Apply the adjacent target when there is one (that is the whole point of
    // the feature: the shared edge stops being a colour boundary).
    const useAdjacent = !!targets.adjacent && !chooser.adjacentOff;
    const target = useAdjacent ? targets.adjacent : targets.similar;
    const areasBefore = await readAreas();

    await page.click('#pal-merge');
    await waitFor(chooserVisible);
    await page.click(useAdjacent ? '#merge-adjacent' : '#merge-similar');

    const afterLabels = await waitFor(async () => {
      const labels = await swatchLabels();
      return labels.length === before.length - 1 && !labels.includes(victim) ? labels : null;
    });
    check('merging removed exactly one swatch', afterLabels !== null,
      (await swatchLabels()).join(','));
    check('the absorbed colour is gone from the palette',
      afterLabels !== null && !afterLabels.includes(victim));

    const areasAfter = await readAreas();
    check('the absorbed pixels moved into the target colour',
      areasAfter[target.label] === areasBefore[target.label] + areasBefore[Number(victim)] &&
        areasAfter[Number(victim)] === 0,
      JSON.stringify({ before: areasBefore, after: areasAfter, target: target.label }));

    check('the count reports the reduced palette',
      (await palCount()) === (before.length - 1) + ' / ' + brushState.palette.length,
      await palCount());

    // The topbar chip must agree with the palette. It used to read the raw
    // `palette.length`, which keeps the absorbed entry, so it claimed one
    // colour more than the palette showed.
    const chipColours = await page.$$eval('#chips .chip', (n) =>
      n.map((e) => e.textContent).find((t) => /colours?$/.test(t)) || '');
    check('the colour chip agrees with the palette after a merge',
      chipColours === (before.length - 1) + ' colours', chipColours);

    const svgMerged = await readSvg();
    check('the merged-away colour is no longer painted',
      !svgMerged.toLowerCase().includes(victimHex.toLowerCase()), victimHex);

    // The merge is one undo step, and undo is a real restore.
    await page.keyboard.down('Control');
    await page.keyboard.press('z');
    await page.keyboard.up('Control');
    const restored = await waitFor(async () => {
      const labels = await swatchLabels();
      return labels.length === before.length && labels.includes(victim) ? labels : null;
    });
    check('Ctrl+Z restored the swatch', restored !== null, (await swatchLabels()).join(','));
    check('Ctrl+Z brought the fill back',
      (await readSvg()).toLowerCase().includes(victimHex.toLowerCase()), victimHex);
    const chipRestored = await page.$$eval('#chips .chip', (n) =>
      n.map((e) => e.textContent).find((t) => /colours?$/.test(t)) || '');
    check('the colour chip follows the undo back up',
      chipRestored === before.length + ' colours', chipRestored);

    // "Choose a colour…" turns the next swatch click into the merge target.
    await page.click(`#palette .swatch[data-label="${victim}"]`);
    await page.click('#pal-merge');
    await waitFor(chooserVisible);
    await page.click('#merge-pick');
    check('Choose a colour… arms the palette',
      await page.$eval('#palette', (e) => e.classList.contains('pick-target')));
    check('the chooser asks for a click',
      (await page.$eval('#merge-title', (e) => e.textContent)) === 'Click the colour to merge into');

    const other = (await swatchLabels()).find((l) => l !== victim);
    const areasPrePick = await readAreas();
    await page.click(`#palette .swatch[data-label="${other}"]`);
    const picked = await waitFor(async () => {
      const labels = await swatchLabels();
      return !labels.includes(victim) && labels.includes(other) ? labels : null;
    });
    check('choosing a swatch merges into that colour', picked !== null,
      (await swatchLabels()).join(','));
    const areasPostPick = await readAreas();
    check('the chosen colour received the pixels',
      areasPostPick[Number(other)] === areasPrePick[Number(other)] + areasPrePick[Number(victim)] &&
        areasPostPick[Number(victim)] === 0,
      JSON.stringify({ before: areasPrePick, after: areasPostPick, into: other }));
    check('the chooser closed after the pick',
      await page.$eval('#merge-chooser', (e) => e.hidden));
    check('the pick affordance was cleared',
      !(await page.$eval('#palette', (e) => e.classList.contains('pick-target'))));

    // With nothing marked the button explains instead of guessing.
    await page.click('#pal-merge');
    await sleep(250);
    check('Merge away without a marked colour opens nothing',
      await page.$eval('#merge-chooser', (e) => e.hidden));
  }

  console.log('fold down to N colours touches the preview and the SVG');

  // The preview raster is a PNG the client reloads on every `rasterVersion`
  // bump. The complaint that started this feature was "the PNG preview still
  // shows the old colour", so the bytes are compared, not just the state.
  const readPreview = () => page.evaluate(async () => {
    const buf = await (await fetch('/api/image.png?probe=' + Date.now())).arrayBuffer();
    const bytes = new Uint8Array(buf);
    let h = 0;
    for (let i = 0; i < bytes.length; i++) h = (h * 31 + bytes[i]) >>> 0;
    return { len: bytes.length, hash: h };
  });

  // Start from a clean image: the sections above have already merged the
  // palette down to two colours, and folding to the count we already have is a
  // no-op that would make every assertion below vacuously pass.
  const foldBytes = Array.from(fs.readFileSync('testdata/editor/fragments.png'));
  await page.evaluate((bytes) => {
    const transfer = new DataTransfer();
    transfer.items.add(new File([new Uint8Array(bytes)], 'fold.png', { type: 'image/png' }));
    document.dispatchEvent(new DragEvent('dragenter', {
      bubbles: true, cancelable: true, dataTransfer: transfer
    }));
    document.dispatchEvent(new DragEvent('dragover', {
      bubbles: true, cancelable: true, dataTransfer: transfer
    }));
    document.getElementById('stage').dispatchEvent(new DragEvent('drop', {
      bubbles: true, cancelable: true, dataTransfer: transfer
    }));
  }, foldBytes);
  await waitFor(async () => (await readChips(page)).includes('fold.png'));

  {
    const beforeFold = (await swatchLabels()).length;
    check('the fresh test image has enough colours to fold', beforeFold >= 3,
      String(beforeFold));
    const previewBefore = await readPreview();
    const svgBefore = await readSvg();

    check('the fold control sits next to the palette',
      await page.$eval('#fold-n', (e) => e.offsetParent !== null));
    check('the fold slider is capped at the current colour count',
      (await page.$eval('#fold-n', (e) => Number(e.max))) === beforeFold,
      String(beforeFold));

    // Fold down to two colours.
    await page.$eval('#fold-n', (e) => { e.value = '2'; e.dispatchEvent(new Event('input')); });
    check('the fold tag follows the slider',
      (await page.$eval('#fold-tag', (e) => e.textContent)) === '2');
    await page.click('#fold-apply');

    const folded = await waitFor(async () => {
      const labels = await swatchLabels();
      return labels.length === 2 ? labels : null;
    });
    check('folding leaves exactly two colours', folded !== null,
      (await swatchLabels()).join(','));
    check('the palette count agrees after folding',
      (await palCount()) === '2 / ' + brushState.palette.length, await palCount());

    const previewAfter = await readPreview();
    check('the PNG preview was actually re-rendered',
      previewAfter.hash !== previewBefore.hash, JSON.stringify({ previewBefore, previewAfter }));

    const svgAfter = await readSvg();
    check('the SVG was actually re-rendered', svgAfter !== svgBefore);

    const usedFills = [...new Set((svgAfter.match(/fill="#[0-9a-f]{6}"/gi) || [])
      .map((s) => s.slice(6, 13).toLowerCase()))];
    check('the SVG paints at most two colours', usedFills.length <= 2,
      usedFills.join(','));

    check('Fold is disabled once only two colours are left',
      (await page.$eval('#fold-apply', (e) => e.disabled)) === true);

    // The whole fold is one undo step, and undo is a real restore.
    await page.keyboard.down('Control');
    await page.keyboard.press('z');
    await page.keyboard.up('Control');
    const restored = await waitFor(async () => {
      const labels = await swatchLabels();
      return labels.length === beforeFold ? labels : null;
    });
    check('Ctrl+Z undoes the whole fold at once', restored !== null,
      (await swatchLabels()).join(','));
    const previewRestored = await readPreview();
    check('Ctrl+Z restores the PNG preview too',
      previewRestored.hash === previewBefore.hash, JSON.stringify({ previewBefore, previewRestored }));
    check('Ctrl+Z restores the SVG', (await readSvg()) === svgBefore);
    check('Fold is enabled again after the undo',
      (await page.$eval('#fold-apply', (e) => e.disabled)) === false);
  }

  console.log('no errors during the whole session');
  check('still no uncaught page errors', pageErrors.length === 0, pageErrors.join(' | '));
  check('still no console errors', consoleErrors.length === 0, consoleErrors.slice(0, 5).join(' | '));

  await browser.close();

  console.log('');
  if (failures.length) {
    console.log(`${failures.length} of ${checks} checks FAILED:`);
    for (const f of failures) console.log('  - ' + f);
    process.exit(1);
  }
  console.log(`all ${checks} checks passed`);
}

main().catch((e) => {
  console.error('test harness crashed:', e);
  process.exit(2);
});
