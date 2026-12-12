/* Screenshot the blank-session landing screen.
 *
 *   NODE_PATH=... node tools/screenshot_landing.js <port> <out.png> [--theme light]
 *
 * The server must already be running on <port>.
 */
const puppeteer = require('puppeteer');

const [, , portArg, outArg, ...flags] = process.argv;
const port = Number(portArg || 8791);
const out = outArg || 'landing.png';
const themeIdx = flags.indexOf('--theme');
const theme = themeIdx >= 0 ? flags[themeIdx + 1] : 'dark';

async function main() {
  const browser = await puppeteer.launch({
    headless: 'new',
    args: ['--no-proxy-server', '--force-device-scale-factor=1'],
  });
  const page = await browser.newPage();
  await page.setViewport({
    width: Number((flags[flags.indexOf('--size') + 1] || '').split('x')[0]) || 1600,
    height: Number((flags[flags.indexOf('--size') + 1] || '').split('x')[1]) || 980,
    deviceScaleFactor: 1
  });
  const client = await page.target().createCDPSession();
  await client.send('Network.setCacheDisabled', { cacheDisabled: true });

  await page.evaluateOnNewDocument((t) => {
    try { localStorage.setItem('png2svg.theme', t); } catch (e) { /* ignore */ }
  }, theme);

  await page.goto(`http://127.0.0.1:${port}/`, { waitUntil: 'networkidle0' });
  await page.waitForFunction(() => document.getElementById('dropzone') &&
    !document.getElementById('dropzone').hidden, { timeout: 15000 });

  await new Promise((r) => setTimeout(r, 900));
  await page.screenshot({ path: out });
  await browser.close();
  console.log(`screenshot written: ${out}`);
}

main().catch((e) => { console.error(e); process.exit(1); });
