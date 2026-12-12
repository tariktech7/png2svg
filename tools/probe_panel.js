// Breaks a single panel body down into its children's heights.
//
//   node tools/probe_panel.js <port> <panelKey> [width] [height]
'use strict';

const puppeteer = require('puppeteer');

const port = process.argv[2] || '8802';
const key = process.argv[3] || 'smoothing';
const width = parseInt(process.argv[4] || '1080', 10);
const height = parseInt(process.argv[5] || '620', 10);

(async () => {
  const browser = await puppeteer.launch({
    headless: 'new',
    args: ['--no-proxy-server', '--no-sandbox', '--disable-gpu']
  });
  const page = await browser.newPage();
  const cdp = await page.target().createCDPSession();
  await cdp.send('Network.setCacheDisabled', { cacheDisabled: true });
  await page.setViewport({ width, height });
  await page.goto(`http://127.0.0.1:${port}/`, { waitUntil: 'networkidle0' });
  await new Promise((r) => setTimeout(r, 1600));

  const out = await page.evaluate((panelKey) => {
    const px = (v) => Math.round(v * 10) / 10;
    const card = document.querySelector(`[data-panel="${panelKey}"]`);
    const body = card.querySelector('.panel-body');
    const kids = [];
    Array.prototype.forEach.call(body.children, (c) => {
      const cs = getComputedStyle(c);
      kids.push({
        tag: c.className || c.tagName.toLowerCase(),
        h: px(c.getBoundingClientRect().height),
        margin: cs.marginTop + '/' + cs.marginBottom
      });
    });
    const cs = getComputedStyle(body);
    return {
      panel: px(card.getBoundingClientRect().height),
      body: px(body.getBoundingClientRect().height),
      padding: cs.paddingTop + ' ' + cs.paddingBottom,
      gap: cs.rowGap,
      children: kids
    };
  }, key);

  console.log(JSON.stringify(out, null, 2));
  await browser.close();
})().catch((e) => { console.error(e); process.exit(1); });
