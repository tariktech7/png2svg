/* Screenshot the editor UI for design review.
 *
 *   NODE_PATH=... node tools/screenshot_ui.js <port> <out.png> [--select] [--merged] [--dialog] [--theme light]
 *
 * The server must already be running on <port>. `--select` clicks an area on
 * the canvas and marks a palette colour, so the screenshot shows the
 * selection overlay, the palette states and the tool controls, not just the
 * empty shell. `--merged` additionally folds the biggest colour into its
 * adjacent neighbour, so the shot proves the chip, the palette count and the
 * swatch list all agree on the reduced palette. `--dialog` opens the keyboard
 * shortcut sheet.
 */
const puppeteer = require('puppeteer');

const [, , portArg, outArg, ...flags] = process.argv;
const port = Number(portArg || 8899);
const out = outArg || 'ui.png';
const withSelection = flags.includes('--select');
const withMerge = flags.includes('--merged');
const withDialog = flags.includes('--dialog');
const themeIdx = flags.indexOf('--theme');
const theme = themeIdx >= 0 ? flags[themeIdx + 1] : 'dark';

/* `--size 1080x620` reproduces the cramped case: a 1366x768 laptop at 125%
   scaling leaves roughly that much CSS space, and the properties column has to
   cope. Default stays roomy so normal review shots are unchanged. */
const sizeIdx = flags.indexOf('--size');
const size = sizeIdx >= 0 ? String(flags[sizeIdx + 1] || '').split('x') : [];
const vpW = Number(size[0]) || 1680;
const vpH = Number(size[1]) || 1000;

/* `--view overlay|svg` switches the stage before the shot. */
const viewIdx = flags.indexOf('--view');
const view = viewIdx >= 0 ? String(flags[viewIdx + 1] || 'split') : 'split';

/* `--collect N` performs N Shift+wheel gestures over the canvas after the first
   click. That is the real "gather the fragments" gesture, so a documentation
   shot can show a genuine multi-area selection instead of a single click. */
const collectIdx = flags.indexOf('--collect');
const collect = collectIdx >= 0 ? Number(flags[collectIdx + 1] || 0) : 0;

async function main() {
  const browser = await puppeteer.launch({
    headless: 'new',
    args: ['--no-proxy-server', '--force-device-scale-factor=1'],
  });
  const page = await browser.newPage();
  await page.setViewport({ width: vpW, height: vpH, deviceScaleFactor: 1 });
  const client = await page.target().createCDPSession();
  await client.send('Network.setCacheDisabled', { cacheDisabled: true });
  await page.evaluateOnNewDocument((t) => {
    try { localStorage.setItem('png2svg.theme', t); } catch (e) { /* ignore */ }
  }, theme);
  await page.goto(`http://127.0.0.1:${port}/`, { waitUntil: 'networkidle0' });

  // Wait until the editor has state (chips filled) and the raster painted.
  await page.waitForFunction(() => {
    const c = document.querySelector('#chips');
    const r = document.getElementById('raster');
    return c && c.children.length > 0 && r && r.width > 1;
  }, { timeout: 15000 });

  if (withSelection) {
    const probe = await page.evaluate(() => window.__probe || null);
    const box = await page.evaluate(() => {
      const v = document.getElementById('viewport-edit').getBoundingClientRect();
      return { x: v.x, y: v.y, w: v.width, h: v.height };
    });
    // Click slightly off-centre so a real area gets picked, then mark a
    // palette swatch so the red removal frame shows up in the shot.
    const cx = box.x + box.w * 0.5;
    const cy = box.y + box.h * 0.5;
    await page.mouse.click(cx, cy);
    await new Promise((r) => setTimeout(r, 400));
    await page.evaluate(() => {
      const sw = document.querySelector('#palette .swatch');
      if (sw) sw.click();
    });
    await new Promise((r) => setTimeout(r, 400));
    if (probe) { /* probe is only for tests */ }

    /* Grow the selection the way a user would: Shift+wheel over the canvas. */
    for (let i = 0; i < collect; i++) {
      await page.evaluate((pt) => {
        const v = document.getElementById('viewport-edit');
        v.dispatchEvent(new WheelEvent('wheel', {
          deltaY: -100,
          shiftKey: true,
          clientX: pt.x,
          clientY: pt.y,
          bubbles: true,
          cancelable: true
        }));
      }, { x: cx, y: cy });
      await new Promise((r) => setTimeout(r, 180));
    }
  }

  if (withMerge) {
    // Fold the largest colour into its best neighbour through the real UI, not
    // through the API, so the shot reflects what a user would end up seeing.
    const victim = await page.evaluate(async () => {
      const st = await (await fetch('/api/state?probe=' + Date.now())).json();
      let best = -1;
      st.labelAreas.forEach((a, i) => { if (a > 0 && (best < 0 || a > st.labelAreas[best])) best = i; });
      return best >= 0 ? String(best) : null;
    });
    if (victim === null) throw new Error('no colour with pixels to merge');
    await page.click(`#palette .swatch[data-label="${victim}"]`);
    await page.click('#pal-merge');
    await page.waitForFunction(() => !document.getElementById('merge-chooser').hidden,
      { timeout: 8000 });
    const useAdjacent = await page.$eval('#merge-adjacent', (b) => !b.disabled);
    await page.click(useAdjacent ? '#merge-adjacent' : '#merge-similar');
    await new Promise((r) => setTimeout(r, 700));
  }

  if (withDialog) {
    await page.click('#btn-shortcuts');
    await new Promise((r) => setTimeout(r, 450));
  }

  /* `--view overlay|svg|split` switches the stage through the real segmented
     control, so documentation shots can show the overlay check that the README
     describes. */
  if (view !== 'split') {
    const target = view === 'svg' ? 'preview' : view;
    const clicked = await page.evaluate((v) => {
      const btn = document.querySelector(`#viewmodes [data-view="${v}"]`);
      if (!btn) return false;
      btn.click();
      return true;
    }, target);
    if (!clicked) console.error(`warning: no view button for "${target}"`);
    await new Promise((r) => setTimeout(r, 700));
  }

  await new Promise((r) => setTimeout(r, 500));
  const readout = await page.evaluate(() => ({
    areas: (document.getElementById('sel-readout') || {}).textContent || '',
    colours: (document.getElementById('pal-count') || {}).textContent || ''
  }));
  await page.screenshot({ path: out });
  await browser.close();
  console.log(`screenshot written: ${out}`);
  if (readout.areas || readout.colours) {
    console.log(`  selection: ${readout.areas.trim()} | colours: ${readout.colours.trim()}`);
  }
}

main().catch((e) => { console.error(e); process.exit(1); });
