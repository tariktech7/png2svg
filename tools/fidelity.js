#!/usr/bin/env node
/*
 * How faithful is the SVG, really?
 *
 * Every other check in this repo measures the *geometry* (kinks, crossings,
 * path count). None of them answers the only question the user cares about:
 * does the SVG still look like the picture? A trace can have a beautiful mean
 * kink and still have lost the shading, and it can have 6000 paths and still
 * be a faithful copy. So this rasterises the SVG and the source at the same
 * size and compares them pixel by pixel.
 *
 * Usage:
 *   node tools/fidelity.js <source.png|jpg> <out.svg> [--json]
 *
 * Reports:
 *   meanErr   mean absolute RGB error, 0..255   (lower = more faithful)
 *   bad%      share of pixels off by more than 32 in some channel
 *   dE        mean CIE76 delta-E                 (perceptual, ~2.3 = noticeable)
 *   tiles%    share of 8x8 tiles whose mean dE is over 8
 *
 * `tiles%` is the one that matters for "did it lose a detail?". A broken 1-px
 * eyebrow or a halo along an edge damages a few hundred pixels out of a
 * million, which leaves `dE` untouched, but it ruins a whole 8x8 tile. Whole-
 * image averages are how a trace with shattered thin lines scores better than
 * a clean one; the tile count does not let that happen.
 *
 * Both files are passed into the page as data: URLs on purpose - a file://
 * image taints the canvas and getImageData throws, and a local http server
 * would make this depend on a free port.
 */
'use strict';

const fs = require('fs');
const path = require('path');

function need(name) {
  try {
    return require(name);
  } catch (e) {
    console.error('missing dependency: ' + name + '\n' +
      'run with NODE_PATH pointing at a puppeteer install, e.g.\n' +
      '  NODE_PATH=/c/Users/<you>/.workbuddy-ai/binaries/node/workspace/node_modules node tools/fidelity.js ...');
    process.exit(2);
  }
}

const puppeteer = need('puppeteer');

const MIME = {
  '.png': 'image/png', '.jpg': 'image/jpeg', '.jpeg': 'image/jpeg',
  '.svg': 'image/svg+xml',
};

function dataUrl(file) {
  const mime = MIME[path.extname(file).toLowerCase()];
  if (!mime) throw new Error('unsupported file type: ' + file);
  return 'data:' + mime + ';base64,' + fs.readFileSync(file).toString('base64');
}

async function main() {
  const args = process.argv.slice(2);
  const json = args.includes('--json');
  const files = args.filter((a) => !a.startsWith('--'));
  if (files.length !== 2) {
    console.error('usage: node tools/fidelity.js <source image> <svg> [--json]');
    process.exit(2);
  }

  const src = dataUrl(files[0]);
  const svg = dataUrl(files[1]);

  const browser = await puppeteer.launch({
    headless: 'new',
    args: ['--no-proxy-server', '--disable-gpu', '--hide-scrollbars'],
  });
  try {
    const page = await browser.newPage();
    await page.setViewport({ width: 1200, height: 900 });
    await page.goto('about:blank');

    const result = await page.evaluate(async (srcUrl, svgUrl) => {
      function load(url) {
        return new Promise((resolve, reject) => {
          const img = new Image();
          img.onload = () => resolve(img);
          img.onerror = () => reject(new Error('could not decode ' + url.slice(0, 40)));
          img.src = url;
        });
      }
      const [a, b] = await Promise.all([load(srcUrl), load(svgUrl)]);
      const w = a.naturalWidth || a.width;
      const h = a.naturalHeight || a.height;

      function pixels(img) {
        const c = document.createElement('canvas');
        c.width = w;
        c.height = h;
        const g = c.getContext('2d', { willReadFrequently: true });
        // Composite on white so a transparent PNG and a transparent SVG are
        // judged the same way instead of both reading as "0,0,0,0 = match".
        g.fillStyle = '#ffffff';
        g.fillRect(0, 0, w, h);
        g.drawImage(img, 0, 0, w, h);
        return g.getImageData(0, 0, w, h).data;
      }
      const pa = pixels(a);
      const pb = pixels(b);

      // sRGB -> linear -> XYZ (D65) -> Lab, for a perceptual number.
      function lab(r, g, bl) {
        const f = (v) => {
          v /= 255;
          return v <= 0.04045 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4);
        };
        const R = f(r), G = f(g), B = f(bl);
        let x = (R * 0.4124564 + G * 0.3575761 + B * 0.1804375) / 0.95047;
        let y = R * 0.2126729 + G * 0.7151522 + B * 0.0721750;
        let z = (R * 0.0193339 + G * 0.1191920 + B * 0.9503041) / 1.08883;
        const t = (v) => (v > 0.008856 ? Math.cbrt(v) : 7.787 * v + 16 / 116);
        x = t(x); y = t(y); z = t(z);
        return [116 * y - 16, 500 * (x - y), 200 * (y - z)];
      }

      let sumErr = 0;
      let sumDE = 0;
      let bad = 0;
      let n = 0;

      const T = 8;
      const tilesX = Math.ceil(w / T);
      const tilesY = Math.ceil(h / T);
      const tileSum = new Float64Array(tilesX * tilesY);
      const tileN = new Uint32Array(tilesX * tilesY);

      for (let i = 0; i < pa.length; i += 4) {
        const dr = pa[i] - pb[i];
        const dg = pa[i + 1] - pb[i + 1];
        const db = pa[i + 2] - pb[i + 2];
        const err = (Math.abs(dr) + Math.abs(dg) + Math.abs(db)) / 3;
        sumErr += err;
        if (Math.abs(dr) > 32 || Math.abs(dg) > 32 || Math.abs(db) > 32) bad++;
        let d = 0;
        if (err > 1) {
          const la = lab(pa[i], pa[i + 1], pa[i + 2]);
          const lb = lab(pb[i], pb[i + 1], pb[i + 2]);
          d = Math.hypot(la[0] - lb[0], la[1] - lb[1], la[2] - lb[2]);
          sumDE += d;
        }
        const px = (i / 4) % w;
        const py = Math.floor(i / 4 / w);
        const t = Math.floor(py / T) * tilesX + Math.floor(px / T);
        tileSum[t] += d;
        tileN[t]++;
        n++;
      }

      let badTiles = 0;
      let tiles = 0;
      for (let t = 0; t < tileSum.length; t++) {
        if (!tileN[t]) continue;
        tiles++;
        if (tileSum[t] / tileN[t] > 8) badTiles++;
      }

      return {
        width: w, height: h, pixels: n,
        meanErr: sumErr / n,
        dE: sumDE / n,
        badPct: (bad / n) * 100,
        tilesPct: (badTiles / Math.max(1, tiles)) * 100,
      };
    }, src, svg);

    if (json) {
      console.log(JSON.stringify(result));
    } else {
      console.log(files[0] + ' vs ' + files[1]);
      console.log('  ' + result.width + 'x' + result.height + ' (' + result.pixels + ' px)');
      console.log('  meanErr ' + result.meanErr.toFixed(2) + ' / 255' +
        '   dE ' + result.dE.toFixed(2) +
        '   bad ' + result.badPct.toFixed(2) + '%' +
        '   damaged tiles ' + result.tilesPct.toFixed(2) + '%');
    }
    process.exit(result.tilesPct > 10 ? 1 : 0);
  } finally {
    await browser.close();
  }
}

main().catch((e) => {
  console.error(String((e && e.message) || e));
  process.exit(2);
});
