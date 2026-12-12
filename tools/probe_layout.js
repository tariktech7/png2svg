// Measures the properties column at a given viewport size.
//
// The panel default-open logic is height-driven, so "which panels are visible"
// is a function of the window size. This prints the numbers instead of making
// you eyeball a screenshot.
//
//   node tools/probe_layout.js <port> [width] [height]
'use strict';

const puppeteer = require('puppeteer');

const port = process.argv[2] || '8802';
const width = parseInt(process.argv[3] || '1080', 10);
const height = parseInt(process.argv[4] || '620', 10);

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
  await new Promise((r) => setTimeout(r, 1800));

  const out = await page.evaluate(() => {
    const px = (v) => Math.round(v * 10) / 10;
    const panels = document.getElementById('panels');
    const side = document.getElementById('sidebar');
    const rows = [];
    document.querySelectorAll('.panel').forEach((card) => {
      const head = card.querySelector('.panel-head');
      rows.push({
        key: card.dataset.panel,
        open: card.classList.contains('open'),
        h: px(card.getBoundingClientRect().height),
        headH: px(head ? head.getBoundingClientRect().height : 0)
      });
    });
    return {
      viewport: [window.innerWidth, window.innerHeight],
      sidebar: px(side.getBoundingClientRect().width),
      panelsClient: panels.clientHeight,
      panelsScroll: panels.scrollHeight,
      overflow: panels.scrollHeight - panels.clientHeight,
      rows
    };
  });

  console.log(JSON.stringify(out, null, 2));
  await browser.close();
})().catch((e) => { console.error(e); process.exit(1); });
