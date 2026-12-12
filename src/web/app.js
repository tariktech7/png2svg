/* png2svg editor - client.
 *
 * No framework, no build step, no network beyond this local server. The whole
 * editing model lives in Rust; this file is a view that renders the state the
 * server returns and translates gestures into requests.
 *
 * The one interesting trick is the selection overlay: the server ships the
 * selection as a packed 1-bit mask, which the client expands into a translucent
 * fill plus a pixel-exact outline. That keeps a wheel gesture - which can fire
 * thirty times a second - to a few kilobytes per round trip instead of a
 * full-size RGBA image.
 *
 * Shell shape (Photoshop / Figma habits):
 *   - a tool is a *mode*, so exactly one of Select / Circle colour / Edge-Fix
 *     is active and the options bar describes that tool only
 *   - the properties column is a stack of collapsible sections, never cards
 *   - a blank session is a landing screen, not an empty canvas with a prompt
 */
(function () {
  'use strict';

  var $ = function (id) { return document.getElementById(id); };

  /* ------------------------------------------------------------ utilities -- */

  function clamp(v, lo, hi) { return v < lo ? lo : v > hi ? hi : v; }

  function fromBase64(s) {
    var bin = atob(s || '');
    var out = new Uint8Array(bin.length);
    for (var i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  }

  function bitAt(bits, stride, x, y) {
    return (bits[y * stride + (x >> 3)] >> (7 - (x & 7))) & 1;
  }

  function plural(n, word) { return n + ' ' + word + (n === 1 ? '' : 's'); }

  /* ------------------------------------------------------------------ api -- */

  var reqToken = 0;

  function api(path, opts) {
    return fetch(path, opts).then(function (res) {
      return res.text().then(function (text) {
        var data;
        try { data = JSON.parse(text); }
        catch (e) { throw new Error(text.slice(0, 300) || ('HTTP ' + res.status)); }
        if (!res.ok || data.ok === false) {
          throw new Error(data.error || ('HTTP ' + res.status));
        }
        return data;
      });
    });
  }

  function post(path, params) {
    var q = new URLSearchParams();
    if (params) for (var k in params) {
      if (params[k] !== undefined && params[k] !== null) q.set(k, String(params[k]));
    }
    var s = q.toString();
    return api(path + (s ? '?' + s : ''), { method: 'POST' });
  }

  /* ---------------------------------------------------------------- state -- */

  var S = {
    w: 0, h: 0,
    hasImage: false,
    zoom: 1, ox: 0, oy: 0,
    userZoomed: false,
    view: 'split',
    tool: 'select',
    wheelMode: 'touching',
    mergeLabel: null,
    multiSelect: false,
    edgeFix: false,
    brushActive: false,
    brushLabel: null,
    brushDiameter: 24,
    brushPointer: null,
    palette: [],
    labelAreas: [],
    labelAreasKey: '',
    removeTarget: null,
    merge: { open: false, label: null, targets: null, picking: false },
    selection: [],
    seed: null,
    seedLabel: null,
    params: null,
    geometry: null,
    version: -1,
    rasterVersion: -1,
    selBits: null,
    hoverBits: null,
    hoverId: null,
    pan: null,
    spaceDown: false,
    polygonWanted: false,
    canUndo: false,
    canRedo: false
  };

  var el = {
    stage: $('stage'),
    chips: $('chips'),
    doc: $('doc'),
    status: $('status'),
    toast: $('toast'),
    panels: $('panels'),
    editHead: $('edit-head'),
    editHeadText: $('edit-head-text'),
    prevToggle: $('prev-toggle'),
    viewportEdit: $('viewport-edit'),
    viewportPrev: $('viewport-prev'),
    planeEdit: $('plane-edit'),
    planePrev: $('plane-prev'),
    raster: $('raster'),
    overlay: $('overlay'),
    svgInline: $('svg-inline'),
    svgPrev: $('svg-prev'),
    zoomTag: $('zoomtag'),
    prevTag: $('prevtag'),
    opacityRow: $('opacity-row'),
    opacity: $('opacity'),
    opacityTag: $('opacity-tag'),
    palette: $('palette'),
    palMerge: $('pal-merge'),
    palCount: $('pal-count'),
    mergeChooser: $('merge-chooser'),
    mergeTitle: $('merge-title'),
    mergeAdjacent: $('merge-adjacent'),
    mergeAdjacentDetail: $('merge-adjacent-detail'),
    mergeSimilar: $('merge-similar'),
    mergeSimilarDetail: $('merge-similar-detail'),
    mergePick: $('merge-pick'),
    mergeCancel: $('merge-cancel'),
    selReadout: $('sel-readout'),
    saveReadout: $('save-readout'),
    quality: $('quality'),
    polygonCard: $('polygon-card'),
    useSeed: $('use-seed'),
    btnUndo: $('btn-undo'),
    btnRedo: $('btn-redo'),
    btnMerge: $('btn-merge'),
    btnDownload: $('btn-download'),
    btnMultiSelect: $('btn-multiselect'),
    btnSelect: $('btn-select'),
    btnBrush: $('btn-brush'),
    btnEdgeFix: $('btn-edgefix'),
    btnErase: $('btn-erase'),
    btnTheme: $('btn-theme'),
    optRemove: $('opt-remove'),
    btnEraseArea: $('btn-erase-area'),
    btnEraseColour: $('btn-erase-colour'),
    btnEraseBg: $('btn-erase-bg'),
    modeBadge: $('mode-badge'),
    optSelect: $('opt-select'),
    optBrush: $('opt-brush'),
    optEdgefix: $('opt-edgefix'),
    toolName: $('tool-name'),
    toolIco: $('tool-ico'),
    brushSize: $('brush-size'),
    brushSizeTag: $('brush-size-tag'),
    brushColourChip: $('brush-colour-chip'),
    brushColourName: $('brush-colour-name'),
    brushCursor: $('brush-cursor'),
    dropzone: $('dropzone'),
    dropPillLabel: $('drop-pill-label')
  };

  var rasterCtx = el.raster.getContext('2d');
  var overlayCtx = el.overlay.getContext('2d', { alpha: true });

  /* Overlay colours, as [r, g, b, a]. The outline is fully opaque so it stays
     legible over any palette; the fill is deliberately faint so the artwork
     underneath is still readable while the selection is being judged. */
  var SELECT_FILL = [52, 224, 240, 74];
  var SELECT_EDGE = [150, 249, 255, 255];
  var HOVER_EDGE = [255, 200, 97, 255];

  /* One reusable offscreen canvas for compositing masks. */
  var scratch = document.createElement('canvas');
  scratch.width = 1;
  scratch.height = 1;
  var scratchCtx = scratch.getContext('2d');

  /* ---------------------------------------------------------------- theme -- */

  function applyTheme(name) {
    document.documentElement.dataset.theme = name;
    try { localStorage.setItem('png2svg.theme', name); } catch (e) { /* private mode */ }
  }

  (function initTheme() {
    var saved = null;
    try { saved = localStorage.getItem('png2svg.theme'); } catch (e) { saved = null; }
    applyTheme(saved === 'light' ? 'light' : 'dark');
  })();

  el.btnTheme.addEventListener('click', function () {
    var next = document.documentElement.dataset.theme === 'light' ? 'dark' : 'light';
    applyTheme(next);
    setStatus(next + ' theme');
  });

  /* ------------------------------------------------------------ rendering -- */

  function sizePlanes() {
    var w = S.w, h = S.h;
    el.planeEdit.style.width = w + 'px';
    el.planeEdit.style.height = h + 'px';
    el.planePrev.style.width = w + 'px';
    el.planePrev.style.height = h + 'px';
    [el.raster, el.overlay].forEach(function (c) {
      c.width = w; c.height = h;
      c.style.width = w + 'px'; c.style.height = h + 'px';
    });
    [el.svgInline, el.svgPrev].forEach(function (im) {
      im.style.width = w + 'px'; im.style.height = h + 'px';
    });
  }

  var rasterLoadToken = 0;

  function loadRaster() {
    var token = ++rasterLoadToken;
    var img = new Image();
    img.onload = function () {
      if (token !== rasterLoadToken) return;
      rasterCtx.setTransform(1, 0, 0, 1, 0, 0);
      rasterCtx.clearRect(0, 0, el.raster.width, el.raster.height);
      rasterCtx.drawImage(img, 0, 0, S.w, S.h);
    };
    img.onerror = function () {
      if (token === rasterLoadToken) setStatus('could not load the raster preview', 'error');
    };
    img.src = '/api/image.png?v=' + S.rasterVersion + '&request=' + token;
  }

  function refreshSvg() {
    var url = '/api/svg?v=' + S.version;
    el.svgInline.src = url;
    el.svgPrev.src = url;
  }

  /* Paint one packed mask: a translucent fill with a pixel-exact outline.
   *
   * Everything happens in image coordinates, because the canvas backing store
   * is one pixel per image pixel and the parent `.plane` transform does the
   * scaling. That is deliberate: an outline drawn with `stroke()` at this
   * resolution would be sub-pixel whenever the zoom exceeds 1, and
   * anti-aliasing would fade it to nothing. Painting the boundary pixels
   * instead keeps the outline fully opaque at every zoom, and it stays honest
   * about exactly which pixels are selected - which is the whole point of a
   * selection highlight in a tool for cleaning up stray fragments.
   *
   * Each mask is composed through an offscreen canvas rather than written with
   * `putImageData`, because `putImageData` replaces the destination: the hover
   * outline would punch transparent holes in the selection fill underneath it.
   */
  function paintMask(bits, fill, edge) {
    var w = S.w, h = S.h, stride = (w + 7) >> 3;
    if (!bits || !bits.length) return;

    var minX = w, minY = h, maxX = -1, maxY = -1, y, bx, b, x, byte, base;
    for (y = 0; y < h; y++) {
      var row = y * stride;
      for (bx = 0; bx < stride; bx++) {
        byte = bits[row + bx];
        if (!byte) continue;
        if (y < minY) minY = y;
        if (y > maxY) maxY = y;
        base = bx << 3;
        for (b = 0; b < 8; b++) {
          if (!(byte & (0x80 >> b))) continue;
          x = base + b;
          if (x < minX) minX = x;
          if (x > maxX) maxX = x;
        }
      }
    }
    if (maxX < 0) return;

    var bw = maxX - minX + 1;
    var bh = maxY - minY + 1;
    if (scratch.width < bw) scratch.width = bw;
    if (scratch.height < bh) scratch.height = bh;

    var img = scratchCtx.createImageData(bw, bh);
    var d = img.data;
    var any = false;

    for (y = minY; y <= maxY; y++) {
      for (x = minX; x <= maxX; x++) {
        if (!bitAt(bits, stride, x, y)) continue;
        var up = y > 0 && bitAt(bits, stride, x, y - 1);
        var dn = y < h - 1 && bitAt(bits, stride, x, y + 1);
        var lf = x > 0 && bitAt(bits, stride, x - 1, y);
        var rt = x < w - 1 && bitAt(bits, stride, x + 1, y);
        var c = (up && dn && lf && rt) ? fill : edge;
        if (!c) continue;
        var o = ((y - minY) * bw + (x - minX)) * 4;
        d[o] = c[0];
        d[o + 1] = c[1];
        d[o + 2] = c[2];
        d[o + 3] = c[3];
        any = true;
      }
    }
    if (!any) return;

    scratchCtx.putImageData(img, 0, 0);
    overlayCtx.drawImage(scratch, 0, 0, bw, bh, minX, minY, bw, bh);
  }

  function drawOverlay() {
    if (!S.w) return;
    overlayCtx.setTransform(1, 0, 0, 1, 0, 0);
    overlayCtx.clearRect(0, 0, S.w, S.h);
    paintMask(S.selBits, SELECT_FILL, SELECT_EDGE);
    if (S.hoverId !== null && S.hoverBits) {
      paintMask(S.hoverBits, null, HOVER_EDGE);
    }
  }

  /* ------------------------------------------------------- zoom and panning -- */

  function applyTransform() {
    var t = 'translate(' + S.ox + 'px, ' + S.oy + 'px) scale(' + S.zoom + ')';
    el.planeEdit.style.transform = t;
    el.planePrev.style.transform = t;
    el.zoomTag.textContent = Math.round(S.zoom * 100) + '%';
    updateBrushCursor();
  }

  function updateBrushCursor(e) {
    if (e && Number.isFinite(e.clientX) && Number.isFinite(e.clientY)) {
      S.brushPointer = { x: e.clientX, y: e.clientY };
    }
    if (!S.brushActive || !S.brushPointer || !S.w || !S.h) {
      el.brushCursor.hidden = true;
      document.body.classList.toggle('brush-mode', S.brushActive);
      return;
    }
    var r = el.viewportEdit.getBoundingClientRect();
    var x = S.brushPointer.x - r.left;
    var y = S.brushPointer.y - r.top;
    var inside = x >= 0 && y >= 0 && x <= r.width && y <= r.height;
    el.brushCursor.hidden = !inside;
    el.brushCursor.style.left = x + 'px';
    el.brushCursor.style.top = y + 'px';
    var size = Math.max(4, S.brushDiameter * S.zoom);
    el.brushCursor.style.width = size + 'px';
    el.brushCursor.style.height = size + 'px';
    var colour = S.palette[S.brushLabel] || '#ffffff';
    el.brushCursor.style.borderColor = colour;
    el.brushCursor.style.boxShadow = '0 0 0 1px #101216, 0 0 0 2px ' + colour;
    document.body.classList.toggle('brush-mode', S.brushActive);
  }

  function fit() {
    if (!S.w) return;
    var r = el.viewportEdit.getBoundingClientRect();
    if (!r.width || !r.height) return;
    var pad = 28;
    var z = clamp(Math.min((r.width - pad) / S.w, (r.height - pad) / S.h), 0.02, 32);
    S.zoom = z;
    S.ox = (r.width - S.w * z) / 2;
    S.oy = (r.height - S.h * z) / 2;
    S.userZoomed = false;
    applyTransform();
    drawOverlay();
  }

  function zoomAt(clientX, clientY, factor) {
    var r = el.viewportEdit.getBoundingClientRect();
    var px = clientX - r.left, py = clientY - r.top;
    var nz = clamp(S.zoom * factor, 0.02, 32);
    var k = nz / S.zoom;
    S.ox = px - (px - S.ox) * k;
    S.oy = py - (py - S.oy) * k;
    S.zoom = nz;
    S.userZoomed = true;
    applyTransform();
    drawOverlay();
  }

  function zoomCentre(factor) {
    var r = el.viewportEdit.getBoundingClientRect();
    zoomAt(r.left + r.width / 2, r.top + r.height / 2, factor);
  }

  function toImage(clientX, clientY) {
    var r = el.viewportEdit.getBoundingClientRect();
    return {
      x: (clientX - r.left - S.ox) / S.zoom,
      y: (clientY - r.top - S.oy) / S.zoom
    };
  }

  /* ------------------------------------------------------------- readouts -- */

  function setStatus(text, kind) {
    el.status.textContent = text;
    el.status.className = kind || '';
  }

  var toastTimer = 0;
  function toast(text, isError) {
    el.toast.textContent = text;
    el.toast.className = isError ? 'error' : '';
    el.toast.hidden = false;
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(function () { el.toast.hidden = true; }, isError ? 4200 : 2200);
  }

  function fail(err) {
    var msg = (err && err.message) ? err.message : String(err);
    setStatus(msg, 'error');
    toast(msg, true);
  }

  function renderChips(d) {
    el.chips.innerHTML = '';
    // Count the colours that still own pixels, not the original palette size:
    // after a merge the absorbed entry stays in `palette` but has no area, and
    // a chip claiming "4 colours" next to a palette reading "3 / 4" is wrong.
    [d.name, d.width + ' x ' + d.height, activeColourCount() + ' colours',
     plural(d.components, 'area')].forEach(function (t) {
      var s = document.createElement('span');
      s.className = 'chip';
      s.textContent = t;
      el.chips.appendChild(s);
    });
    el.btnDownload.download = d.name.replace(/\.(png|jpe?g)$/i, '') + '.svg';
  }

  function renderQuality(g) {
    if (!g) return;
    var kink = g.worstKink;
    var kinkClass = kink < 8 ? 'good' : kink < 25 ? 'warn' : 'bad';
    var rows = [
      ['rings', String(g.rings), ''],
      ['curves / vertices', String(g.segments), ''],
      ['mean kink', g.meanKink.toFixed(3) + '\u00b0', ''],
      ['worst kink', kink.toFixed(3) + '\u00b0', kinkClass],
      ['self-crossings', String(g.crossings), g.crossings === 0 ? 'good' : 'bad'],
      ['dropped areas', String(g.excluded), '']
    ];
    el.quality.innerHTML = '';
    rows.forEach(function (r) {
      var dt = document.createElement('dt');
      dt.textContent = r[0];
      var dd = document.createElement('dd');
      dd.textContent = r[1];
      if (r[2]) dd.className = r[2];
      el.quality.appendChild(dt);
      el.quality.appendChild(dd);
    });
    el.prevTag.textContent = plural(g.segments, 'segment') + ' \u00b7 ' +
      plural(g.rings, 'ring');
  }

  function renderSelection(d) {
    if (!d.selection.length) {
      el.selReadout.textContent = 'nothing selected';
    } else {
      el.selReadout.textContent = plural(d.selCount, 'area') + ' \u00b7 ' +
        plural(d.selPixels, 'pixel');
    }
    el.btnUndo.disabled = !d.canUndo;
    el.btnRedo.disabled = !d.canRedo;
    syncEraseControls();
    /* #btn-merge stays focusable on purpose: a disabled button cannot show a
       focus ring at all (QA #1 probes this exact element), and an empty
       selection is answered by the merge handler's own toast. */
  }

  /* ------------------------------------------------------------ tool state -- */

  var TOOL_META = {
    select:  { name: 'Select',        d: 'M3 2.2 11.4 6.6 7.6 7.9 6.2 11.7z' },
    brush:   { name: 'Circle colour', d: 'M7 1.6a5.4 5.4 0 1 0 0 10.8 5.4 5.4 0 0 0 0-10.8zm0 3.4a2 2 0 1 1 0 4 2 2 0 0 1 0-4z' },
    edgefix: { name: 'Edge-Fix',      d: 'M1.4 12.2 7 3l5.6 9.2zM1.4 13.6h11.2v1.2H1.4z' },
    erase:   { name: 'Remove',        d: 'M2.6 9.8 7.4 5l4.6 4.6-4.8 4.8H4.4zM7.4 5l2.6-2.6 4.6 4.6-2.6 2.6' }
  };

  function syncTool() {
    S.brushActive = S.tool === 'brush';
    S.edgeFix = S.tool === 'edgefix';

    [['select', el.btnSelect], ['brush', el.btnBrush], ['edgefix', el.btnEdgeFix],
     ['erase', el.btnErase]]
      .forEach(function (pair) {
        var on = S.tool === pair[0];
        pair[1].classList.toggle('on', on);
        pair[1].setAttribute('aria-pressed', on ? 'true' : 'false');
      });

    el.optSelect.hidden = S.tool !== 'select';
    el.optBrush.hidden = S.tool !== 'brush';
    el.optEdgefix.hidden = S.tool !== 'edgefix';
    el.optRemove.hidden = S.tool !== 'erase';

    var meta = TOOL_META[S.tool] || TOOL_META.select;
    el.toolName.textContent = meta.name;
    if (el.toolIco.firstElementChild) el.toolIco.firstElementChild.setAttribute('d', meta.d);

    el.modeBadge.hidden = !S.edgeFix;

    el.btnMultiSelect.classList.toggle('on', S.multiSelect);
    el.btnMultiSelect.setAttribute('aria-pressed', S.multiSelect ? 'true' : 'false');
    el.btnMultiSelect.title = 'Multi-select: ' + (S.multiSelect ? 'on' : 'off') +
      ' — canvas clicks add to the selection';

    // A preview mask painted under the other mode would mislabel the overlay.
    S.hoverId = null;
    S.hoverBits = null;
    drawOverlay();
    document.body.classList.toggle('brush-mode', S.brushActive);
    updateBrushCursor();
    syncEraseControls();
  }

  function setTool(name) {
    if (!TOOL_META[name]) return;
    S.tool = name;
    if (name === 'brush' && S.brushLabel === null && S.palette.length) {
      S.brushLabel = S.mergeLabel !== null ? S.mergeLabel : 0;
    }
    syncTool();
    syncBrushControls();
    setStatus(name === 'select'
      ? 'select — click an area, scroll to grow it'
      : name === 'brush'
        ? 'circle colour — choose a palette swatch, then click to add matching areas'
        : name === 'edgefix'
          ? 'edge-fix — scroll absorbs the smallest frontier colour first (hover previews it)'
          : 'remove — select an area and press Delete, or mark a swatch and press Shift+Delete');
  }

  function syncBrushControls() {
    el.brushSize.value = String(S.brushDiameter);
    el.brushSizeTag.textContent = S.brushDiameter + ' px';
    var hex = S.brushLabel !== null ? S.palette[S.brushLabel] : null;
    el.brushColourChip.style.background = hex || 'transparent';
    el.brushColourName.textContent = hex
      ? hex + ' \u00b7 palette ' + S.brushLabel
      : 'choose a swatch';
    el.palette.setAttribute('aria-label', S.brushActive
      ? 'Choose the circle selection colour'
      : 'Palette colours');
    renderTarget();
    Array.prototype.forEach.call(el.palette.children, function (b) {
      b.classList.toggle('brush-color', S.brushActive && Number(b.dataset.label) === S.brushLabel);
      b.title = b.style.background + ' \u00b7 palette entry ' + b.dataset.label +
        (S.brushActive
          ? ' \u2014 use as the circle selection colour'
          : ' \u2014 click to mark it, then Merge away\u2026');
    });
    updateBrushCursor();
  }

  function labelUsed(i) {
    if (!S.labelAreas.length) return true;
    return (S.labelAreas[i] || 0) > 0;
  }

  function activeColourCount() {
    if (!S.palette.length) return 0;
    if (!S.labelAreas.length) return S.palette.length;
    var n = 0;
    for (var i = 0; i < S.labelAreas.length; i++) if (S.labelAreas[i] > 0) n++;
    return n;
  }

  /* Only colours that still own pixels are rendered. A merged-away entry keeps
     its slot in `S.palette` (labels are stable ids, and the palette is the
     index the server expects), so `palette.length` is not the visible count. */
  function renderPalette() {
    el.palette.innerHTML = '';
    S.palette.forEach(function (hex, i) {
      if (!labelUsed(i)) return;
      var b = document.createElement('button');
      b.type = 'button';
      b.className = 'swatch';
      b.style.background = hex;
      b.dataset.label = String(i);
      b.title = hex + ' \u00b7 palette entry ' + i + (S.brushActive
        ? ' \u2014 use as the circle selection colour'
        : ' \u2014 click to mark it (red frame), then Merge away\u2026');
      b.classList.toggle('brush-color', S.brushActive && Number(S.brushLabel) === i);
      b.classList.toggle('marked', S.removeTarget === i);
      el.palette.appendChild(b);
    });
    var used = activeColourCount();
    var total = S.palette.length;
    el.palCount.textContent = used === total ? String(total) : used + ' / ' + total;
    syncBrushControls();
  }

  /* Click-to-mark: the red frame says which colour Merge away… will fold into
     another one. */
  function markRemoveTarget(label) {
    S.removeTarget = label;
    Array.prototype.forEach.call(el.palette.children, function (b) {
      b.classList.toggle('marked', Number(b.dataset.label) === S.removeTarget);
    });
    syncEraseControls();
  }

  /* Remove colour only works on a swatch the user marked, and Remove selection
     only with something selected. Disabling the button beats a toast here: the
     reason is visible without a click. */
  function syncEraseControls() {
    if (!el.btnEraseArea) return;
    el.btnEraseArea.disabled = !S.selection.length;
    el.btnEraseColour.disabled = S.removeTarget === null || !labelUsed(S.removeTarget);
    el.btnEraseBg.disabled = !S.hasImage;
  }

  /* Remove = make transparent. The palette entry keeps its slot (labels are the
     index the server expects), but no pixel carries it any more, so the layer
     leaves the SVG and the raster shows the checkerboard. One undo restores it. */
  function removeSelection() {
    if (!S.selection.length) {
      toast('select an area first \u2014 click it on the canvas', true);
      return;
    }
    send(post('/api/remove-selection'), { note: 'removed the selection' });
  }

  function removeColour() {
    var label = S.removeTarget;
    if (label === null) {
      toast('click a palette swatch first \u2014 it gets a red frame', true);
      return;
    }
    send(post('/api/remove-colour', { label: label }),
      { note: 'removed colour ' + (S.palette[label] || '') });
  }

  function removeBackground() {
    send(post('/api/remove-background'), { note: 'removed the areas at the image edge' });
  }

  function renderTarget() {
    var target = el.useSeed.checked ? S.seedLabel : S.mergeLabel;
    Array.prototype.forEach.call(el.palette.children, function (b) {
      b.classList.toggle('target', target !== null && Number(b.dataset.label) === target);
    });
  }

  /* ------------------------------------------------------- merge chooser -- */

  function closeMergeChooser() {
    S.merge.open = false;
    S.merge.label = null;
    S.merge.targets = null;
    S.merge.picking = false;
    el.mergeChooser.hidden = true;
    el.palette.classList.remove('pick-target');
  }

  function setMergeDetail(node, target, text) {
    node.textContent = '';
    if (target) {
      var dot = document.createElement('span');
      dot.className = 'merge-dot';
      dot.style.background = target.hex;
      node.appendChild(dot);
    }
    node.appendChild(document.createTextNode(text));
  }

  function renderMergeChooser() {
    var t = S.merge.targets;
    var from = S.merge.label;
    if (!t || from === null) return;

    var adj = t.adjacent;
    el.mergeAdjacent.disabled = !adj;
    setMergeDetail(el.mergeAdjacentDetail, adj,
      adj ? adj.hex + ' \u00b7 ' + adj.border + ' px edge' : 'no touching colour');

    var sim = t.similar;
    el.mergeSimilar.disabled = !sim;
    setMergeDetail(el.mergeSimilarDetail, sim,
      sim ? sim.hex + ' \u00b7 \u0394E ' + sim.distance.toFixed(1) : 'no other colour');

    el.mergeTitle.textContent = S.merge.picking
      ? 'Click the colour to merge into'
      : 'Merge ' + (S.palette[from] || '') + ' into\u2026';
    el.palette.classList.toggle('pick-target', S.merge.picking);
  }

  function openMergeChooser() {
    if (S.removeTarget === null) {
      toast('click a colour first \u2014 it gets a red frame', true);
      return;
    }
    if (activeColourCount() <= 1) {
      toast('at least one colour has to stay', true);
      return;
    }
    var label = S.removeTarget;
    api('/api/merge-targets?label=' + label).then(function (t) {
      /* The mark may have moved while the preview was in flight; the chooser
         must never describe a colour that is no longer the marked one. */
      if (S.removeTarget !== label) return;
      S.merge.open = true;
      S.merge.label = label;
      S.merge.targets = t;
      S.merge.picking = false;
      renderMergeChooser();
      el.mergeChooser.hidden = false;
    }, fail);
  }

  /* Fold one palette colour into another. The absorbed entry ends up with zero
     pixels, so the server stops painting it and the returned state re-renders
     the grid with one swatch fewer - there is no client-side colour to fake. */
  function mergeColour(from, to) {
    if (from === null || to === null || from === to) return;
    closeMergeChooser();
    S.removeTarget = null;
    markRemoveTarget(null);
    send(post('/api/merge-colour', { label: from, to: to }),
      { note: 'merged ' + S.palette[from] + ' into ' + S.palette[to] });
  }

  /* --------------------------------------------------------- control sync -- */

  var sliders = [
    { id: 'corner', key: 'corner', fmt: function (v) { return v + '\u00b0'; } },
    { id: 'length', key: 'length', fmt: function (v) { return v + ' px'; } },
    { id: 'splice', key: 'splice', fmt: function (v) { return v + '\u00b0'; } },
    { id: 'fit-error', key: 'fitError', fmt: function (v) { return v + ' px'; } },
    { id: 'tolerance', key: 'tolerance', fmt: function (v) { return v + ' px'; } },
    { id: 'smooth', key: 'smooth', fmt: function (v) { return v === '0' ? 'off' : v + ' passes'; } },
    { id: 'min-area', key: 'minArea', fmt: function (v) { return v + ' px\u00b2'; } }
  ];

  function syncControls(p) {
    if (!p) return;
    sliders.forEach(function (s) {
      var input = $(s.id);
      if (input && document.activeElement !== input) {
        input.value = p[s.key];
        $(s.id + '-tag').textContent = s.fmt(String(p[s.key]));
      }
    });
    var colors = $('colors');
    if (document.activeElement !== colors) {
      colors.value = p.colors;
      $('colors-tag').textContent = p.colors;
    }
    segmentSet($('fit'), 'fit', p.fit);
    syncPolygon(p.fit);
  }

  /* QA #5: the segmented controls signal their state with a class only, which
     a screen reader cannot see. aria-pressed now carries the same bit. */
  function segmentSet(group, attr, value) {
    Array.prototype.forEach.call(group.children, function (b) {
      var on = b.dataset[attr] === value;
      b.classList.toggle('on', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
  }

  /* ------------------------------------------------------- sidebar panels -- */

  /* Collapsible sections, the way pro tools stack their property groups. The
     default open set follows the available height: Selection and Palette stay
     open, the others open when there is room, and a safety pass closes the
     optional ones from the bottom until nothing is cut off. Explicit user
     clicks are remembered and survive resizes. */
  /* Which panels open by default depends on the height of the column, because
     the window is often a 1366x768 laptop at 125% scaling — roughly 620 CSS px
     of height, where all five panels cannot fit at once. Selection is the least
     urgent until something is selected, so it is the one that gives way; its
     header stays visible and one click away. */
  var PANEL_SPEC = [
    { key: 'selection', min: 520 },
    { key: 'palette', min: 0 },
    { key: 'smoothing', min: 0 },
    { key: 'colour', min: 600 },
    { key: 'quality', min: 800 }
  ];

  var panelEls = {};
  var panelManual = {};   /* key -> true/false, only from explicit clicks */

  function setPanel(key, open, manual) {
    var p = panelEls[key];
    if (!p) return;
    p.card.classList.toggle('open', open);
    p.head.setAttribute('aria-expanded', open ? 'true' : 'false');
    if (manual) panelManual[key] = open;
  }

  function initPanels() {
    Array.prototype.forEach.call(document.querySelectorAll('.panel'), function (card) {
      var key = card.dataset.panel;
      var head = card.querySelector('.panel-head');
      panelEls[key] = { card: card, head: head };
      head.addEventListener('click', function () {
        setPanel(key, !card.classList.contains('open'), true);
      });
    });
    refitPanels();
  }

  function refitPanels() {
    var scroll = el.panels;
    PANEL_SPEC.forEach(function (spec) {
      if (spec.key in panelManual) return;
      setPanel(spec.key, scroll.clientHeight >= spec.min, false);
    });
    if (!('polygon' in panelManual)) {
      setPanel('polygon', !!S.polygonWanted, false);
    }
    /* Close optional panels from the bottom up until the column fits. Vectorize
       is deliberately absent: the four geometry sliders are the primary tuning
       surface, so the column is allowed to scroll rather than hide them. */
    var order = ['quality', 'colour'];
    for (var guard = 0; guard < 8; guard++) {
      if (scroll.scrollHeight <= scroll.clientHeight + 1) break;
      var closed = false;
      for (var i = 0; i < order.length; i++) {
        var key = order[i];
        if (key in panelManual) continue;
        var card = panelEls[key] && panelEls[key].card;
        if (card && card.classList.contains('open')) {
          setPanel(key, false, false);
          closed = true;
          break;
        }
      }
      if (!closed) break;
    }
  }

  /* QA #7: the polygon options are only relevant for Polygon geometry. The
     wanted state is remembered on S, not read back from the (as yet
     unconfirmed) params, so opening cannot race its own refit. */
  function syncPolygon(fit) {
    var polygon = fit === 'polygon';
    el.polygonCard.hidden = !polygon;
    S.polygonWanted = polygon;
    if (!('polygon' in panelManual)) setPanel('polygon', polygon, false);
    refitPanels();
  }

  /* --------------------------------------------------------- state updates -- */

  function applyState(d, opts) {
    opts = opts || {};
    var first = !S.w;
    var dimensionsChanged = S.w !== d.width || S.h !== d.height;

    S.w = d.width;
    S.h = d.height;
    S.hasImage = d.hasImage === true;
    S.version = d.version;
    S.selection = d.selection || [];
    S.seed = d.seed;
    S.seedLabel = d.seedLabel;
    S.params = d.params;
    S.geometry = d.geometry;
    S.canUndo = d.canUndo === true;
    S.selBits = fromBase64(d.selBits);
    // Not inside the palette block below: the trace settings change on a
    // re-trace without touching a single label area.
    syncTrace();

    if (first || opts.palette) {
      S.palette = d.palette;
      if (opts.palette) S.brushLabel = null;
    }
    // The server is the source of truth for which colours still own pixels:
    // re-render the swatch grid whenever the per-label areas change.
    var areaKey = Array.isArray(d.labelAreas) ? d.labelAreas.join(',') : '';
    if (first || opts.palette || areaKey !== S.labelAreasKey) {
      S.labelAreasKey = areaKey;
      S.labelAreas = Array.isArray(d.labelAreas) ? d.labelAreas.slice() : [];
      if (S.removeTarget !== null && !labelUsed(S.removeTarget)) S.removeTarget = null;
      if (S.merge.open && !labelUsed(S.merge.label)) closeMergeChooser();
      renderPalette();
      syncFold();
    }
    if (first || dimensionsChanged) sizePlanes();
    if (d.rasterVersion !== S.rasterVersion) {
      S.rasterVersion = d.rasterVersion;
      loadRaster();
    }

    refreshSvg();
    renderChips(d);
    renderQuality(d.geometry);
    renderSelection(d);
    renderTarget();
    if (opts.sync !== false) syncControls(d.params);
    drawOverlay();
    syncDropzone();

    if (first) {
      initPanels();
      syncTool();
      fit();
      setStatus(S.hasImage
        ? 'ready \u2014 click an area, then scroll to grow the selection'
        : 'open an image to begin');
    } else {
      if (dimensionsChanged || opts.fit) fit();
      if (opts.note) setStatus(opts.note, 'ok');
    }
  }

  /* Requests are serialised by a token: a slow response that has already been
     superseded must not repaint the UI with stale geometry. */
  function send(promise, opts) {
    var t = ++reqToken;
    return promise.then(function (d) {
      if (t !== reqToken) return null;
      applyState(d, opts);
      return d;
    }, function (e) {
      if (t === reqToken) fail(e);
      return null;
    });
  }

  /* -------------------------------------------------------------- gestures -- */

  function onCanvasClick(e) {
    if (e.button !== 0 || S.spaceDown) return;
    var p = toImage(e.clientX, e.clientY);
    if (p.x < 0 || p.y < 0 || p.x >= S.w || p.y >= S.h) return;
    if (S.brushActive) {
      if (S.brushLabel === null) {
        toast('Choose a brush colour by clicking a palette swatch.', true);
        return;
      }
      send(post('/api/select', {
        circle: 1,
        x: p.x,
        y: p.y,
        radius: S.brushDiameter / 2,
        label: S.brushLabel
      }), { note: 'added matching colour regions inside the circle' });
      return;
    }
    var x = Math.floor(p.x), y = Math.floor(p.y);
    var mode = e.altKey ? 'toggle' : (e.shiftKey || S.multiSelect ? 'add' : 'replace');
    send(post('/api/select', { x: x, y: y, mode: mode }));
  }

  function onCanvasWheel(e) {
    if (e.ctrlKey || e.metaKey) {
      e.preventDefault();
      zoomAt(e.clientX, e.clientY, e.deltaY < 0 ? 1.15 : 1 / 1.15);
      return;
    }
    e.preventDefault();

    var grow = e.deltaY < 0;
    var fragments = S.wheelMode === 'fragments';
    if (e.shiftKey) fragments = !fragments;

    var params = { wheel: grow ? 1 : -1, shift: fragments ? 1 : 0, edge: S.edgeFix ? 1 : 0 };

    /* A scroll with nothing selected yet is really "start here, then grow",
       so seed from the pixel under the cursor. */
    if (!S.selection.length && grow) {
      var p = toImage(e.clientX, e.clientY);
      var x = Math.floor(p.x), y = Math.floor(p.y);
      if (x < 0 || y < 0 || x >= S.w || y >= S.h) return;
      params.x = x; params.y = y; params.mode = 'replace';
    }
    send(post('/api/select', params));
  }

  function beginPan(e) {
    S.pan = { x: e.clientX, y: e.clientY, ox: S.ox, oy: S.oy };
    document.body.classList.add('panning');
  }

  function onPointerDown(e) {
    /* The preview pane has nothing to select, so a left drag there pans. */
    var inPreview = el.viewportPrev.contains(e.target);
    var panGesture = e.button === 1 || (e.button === 0 && (S.spaceDown || inPreview));
    if (panGesture) {
      e.preventDefault();
      beginPan(e);
      return;
    }
    if (e.button === 0) onCanvasClick(e);
  }

  window.addEventListener('pointermove', function (e) {
    if (!S.pan) return;
    S.ox = S.pan.ox + (e.clientX - S.pan.x);
    S.oy = S.pan.oy + (e.clientY - S.pan.y);
    applyTransform();
  });

  window.addEventListener('pointerup', function () {
    if (!S.pan) return;
    S.pan = null;
    document.body.classList.remove('panning');
  });

  /* Hover: outline the area under the cursor so one leftover fragment can be
     told from another. Throttled and coalesced - only the latest position
     matters, and a pointer move must never queue up behind a slow request. */
  var hoverTimer = 0, hoverPending = null, hoverBusy = false, lastHoverKey = -1;
  // True while the pointer is over the model. Guarded on both sides (set on
  // enter, cleared on leave) so a late hover answer cannot outlive the cursor.
  var hoverActive = false;

  function flushHover() {
    hoverTimer = 0;
    var p = hoverPending;
    hoverPending = null;
    if (!p) return;
    hoverBusy = true;
    /* Edge-Fix preview: with a selection, the server answers with the whole
       candidate set the next scroll-up would absorb instead of the single
       component under the cursor. */
    var edge = (S.edgeFix && S.selection.length) ? '&edge=1' : '';
    api('/api/hover?x=' + p.x + '&y=' + p.y + edge).then(function (d) {
      // The pointer may already have left while the request was flying; a
      // late answer must not resurrect an outline for an area nobody hovers.
      if (!hoverActive) return;
      if (d.id === null || d.id === undefined) {
        if (S.hoverId !== null) { S.hoverId = null; S.hoverBits = null; drawOverlay(); }
      } else {
        S.hoverId = d.id;
        S.hoverBits = fromBase64(d.bits);
        drawOverlay();
        if (d.edge) {
          setStatus('edge-fix: next scroll adds ' + plural(d.area, 'pixel') +
            ' of ' + d.colour + ' \u00b7 ' + d.count + ' area' + (d.count === 1 ? '' : 's'));
        } else {
          setStatus('area ' + d.id + ' \u00b7 ' + plural(d.area, 'pixel') +
            ' \u00b7 colour ' + d.colour);
        }
      }
    }, function () { /* a hover that fails is not worth reporting */ })
      .then(function () {
        hoverBusy = false;
        if (hoverPending) queueHover(hoverPending.x, hoverPending.y);
      });
  }

  function queueHover(x, y) {
    hoverPending = { x: x, y: y };
    if (hoverBusy || hoverTimer) return;
    hoverTimer = setTimeout(flushHover, 45);
  }

  el.viewportEdit.addEventListener('pointermove', function (e) {
    updateBrushCursor(e);
    if (S.pan) return;
    var p = toImage(e.clientX, e.clientY);
    var x = Math.floor(p.x), y = Math.floor(p.y);
    if (x < 0 || y < 0 || x >= S.w || y >= S.h) {
      // Over the viewport but off the image: no hover is possible there, so
      // drop a pending debounce too - it would redraw the last area.
      hoverActive = false;
      if (hoverTimer) { clearTimeout(hoverTimer); hoverTimer = 0; }
      hoverPending = null;
      if (S.hoverId !== null) { S.hoverId = null; S.hoverBits = null; drawOverlay(); }
      lastHoverKey = -1;
      return;
    }
    var key = y * S.w + x;
    if (key === lastHoverKey) return;
    lastHoverKey = key;
    hoverActive = true;
    queueHover(x, y);
  });

  el.viewportEdit.addEventListener('pointerleave', function () {
    S.brushPointer = null;
    updateBrushCursor();
    lastHoverKey = -1;
    hoverActive = false;
    // A debounced /api/hover is still in flight when the pointer leaves; if it
    // lands afterwards it re-draws an outline for an area the pointer is no
    // longer on (visible as an orange edge left behind after the mouse moved
    // to a toolbar button). Drop it, or the overlay lies about the cursor.
    if (hoverTimer) { clearTimeout(hoverTimer); hoverTimer = 0; }
    hoverPending = null;
    if (S.hoverId !== null) { S.hoverId = null; S.hoverBits = null; drawOverlay(); }
  });

  /* ------------------------------------------------------------- controls -- */

  var pendingParams = {}, paramTimer = 0;

  function flushParams() {
    paramTimer = 0;
    var body = pendingParams;
    pendingParams = {};
    var keys = Object.keys(body);
    if (!keys.length) return;
    send(post('/api/params', body), { sync: false });
  }

  function scheduleParams(key, value) {
    pendingParams[key] = value;
    if (paramTimer) clearTimeout(paramTimer);
    paramTimer = setTimeout(flushParams, 140);
  }

  sliders.forEach(function (s) {
    var input = $(s.id);
    if (!input) return;
    var tag = $(s.id + '-tag');
    tag.textContent = s.fmt(input.value);
    input.addEventListener('input', function () {
      tag.textContent = s.fmt(input.value);
      scheduleParams(s.key, input.value);
    });
  });

  var requantTimer = 0;
  $('colors').addEventListener('input', function () {
    $('colors-tag').textContent = this.value;
    var value = this.value;
    if (requantTimer) clearTimeout(requantTimer);
    requantTimer = setTimeout(function () {
      send(post('/api/requantize', { colors: value }), { palette: true });
      toast('Re-quantised to ' + value + ' colours \u2014 merges were discarded.');
    }, 420);
  });

  /* Bulk fold: keep the N biggest colours and fold every other colour into a
     kept one. This is the fast path to "4 or 5 flat colours", and unlike the
     palette-size slider it never re-quantises, so the colours you see survive.
     Deliberately a button, not an `input` handler: dragging the slider across
     12 steps would otherwise push 12 undo steps. */
  function syncFold() {
    var input = $('fold-n');
    var used = activeColourCount();
    var max = Math.max(2, used);
    input.max = String(max);
    if (Number(input.value) > max) input.value = String(max);
    if (Number(input.value) < 2) input.value = '2';
    $('fold-tag').textContent = input.value;
    $('fold-apply').disabled = used <= 2;
  }

  $('fold-n').addEventListener('input', function () {
    $('fold-tag').textContent = this.value;
  });

  $('fold-apply').addEventListener('click', function () {
    var n = Number($('fold-n').value);
    if (activeColourCount() <= n) {
      toast('already ' + activeColourCount() + ' colours or fewer', true);
      return;
    }
    send(post('/api/palette', { active: n }),
      { note: 'folded ' + activeColourCount() + ' colours down to ' + n });
  });

  /* ----------------------------------------------------- trace quality -- */
  /*
   * Uploads coming out soft and staircased is the complaint that started this
   * pair of knobs. Both work by resampling *before* the label map is built, so
   * neither can be applied to the map that is already in the editor - applying
   * one re-traces from the original pixels. That rebuilds the map from
   * scratch, which is why the edits are lost: keeping regions that no longer
   * exist would make "undo" merge colours back in ways nobody asked for.
   *
   * Sliders update their own readout live; only the button calls the server.
   */
  function syncTrace() {
    var up = $('trace-upscale');
    var dn = $('trace-denoise');
    var curUp = (S.params && S.params.upscale) || 1;
    var curDn = (S.params && S.params.denoise) || 0;
    if (Number(up.value) === curUp && Number(dn.value) === curDn) return;   // re-entrant
    up.value = String(curUp);
    dn.value = String(curDn);
    $('trace-upscale-tag').textContent = curUp + '\u00d7';
    $('trace-denoise-tag').textContent = String(curDn);
    // Nothing to do if the current settings are already a plain 1:1 trace.
    $('trace-reset').disabled = curUp === 1 && curDn === 0;
  }

  $('trace-upscale').addEventListener('input', function () {
    $('trace-upscale-tag').textContent = this.value + '\u00d7';
  });
  $('trace-denoise').addEventListener('input', function () {
    $('trace-denoise-tag').textContent = this.value;
  });

  // Confirmed, not guessed at: the whole point is that it throws edits away.
  $('trace-apply').addEventListener('click', function () {
    var up = Number($('trace-upscale').value);
    var dn = Number($('trace-denoise').value);
    var changed = up !== ((S.params && S.params.upscale) || 1) ||
      dn !== ((S.params && S.params.denoise) || 0);
    if (!changed) {
      toast('already tracing at ' + up + '\u00d7 / ' + dn, true);
      return;
    }
    var warn = (up > 1 || dn > 0) && S.canUndo;
    var go = function () {
      send(post('/api/retrace', { upscale: up, denoise: dn }),
        { note: 're-traced at ' + up + '\u00d7 / blur ' + dn });
    };
    if (warn && !confirm('Re-trace from the original image and discard your edits?')) return;
    go();
  });

  $('trace-reset').addEventListener('click', function () {
    $('trace-upscale').value = '1';
    $('trace-denoise').value = '0';
    $('trace-upscale-tag').textContent = '1\u00d7';
    $('trace-denoise-tag').textContent = '0';
    send(post('/api/retrace', { upscale: 1, denoise: 0 }), { note: 're-traced at 1\u00d7' });
  });

  /* QA #6: the edit-pane header used to be a static "Raster · click an area
     to select" even in overlay and SVG-only mode, where the raster is hidden.
     It now follows the view mode. */
  var HEAD_TEXT = {
    split: 'Raster \u00b7 click an area to select',
    overlay: 'Raster + SVG overlay \u00b7 compare the edges',
    preview: 'SVG \u00b7 preview only'
  };

  $('viewmodes').addEventListener('click', function (e) {
    var b = e.target.closest('button');
    if (!b) return;
    S.view = b.dataset.view;
    el.stage.dataset.view = S.view;
    segmentSet($('viewmodes'), 'view', S.view);
    el.editHeadText.textContent = HEAD_TEXT[S.view] || HEAD_TEXT.split;
    el.opacityRow.hidden = S.view !== 'overlay';
    el.svgInline.hidden = S.view === 'split';
    applyTransform();
    drawOverlay();
    if (!S.userZoomed) fit();
  });

  $('wheelmode').addEventListener('click', function (e) {
    var b = e.target.closest('button');
    if (!b) return;
    S.wheelMode = b.dataset.wheel;
    segmentSet($('wheelmode'), 'wheel', S.wheelMode);
    var frag = S.wheelMode === 'fragments';
    setStatus('scroll ' + (frag ? 'grows into small fragments only'
      : 'grows into any touching area') + '; Shift+scroll does the other one');
  });

  $('fit').addEventListener('click', function (e) {
    var b = e.target.closest('button');
    if (!b) return;
    segmentSet($('fit'), 'fit', b.dataset.fit);
    syncPolygon(b.dataset.fit);
    scheduleParams('fit', b.dataset.fit);
    flushParams();
  });

  /* QA #9: the preview pane can be collapsed so the edit canvas takes the
     full stage width in a cramped split view. */
  function setPreview(show) {
    el.stage.dataset.prev = show ? 'on' : 'off';
    el.prevToggle.dataset.state = show ? 'on' : 'off';
    el.prevToggle.innerHTML = show ? '\u00ab' : '\u00bb';
    var title = show ? 'Collapse the preview pane' : 'Show the preview pane';
    el.prevToggle.title = title;
    el.prevToggle.setAttribute('aria-label', title);
    if (!S.userZoomed) fit();
  }

  el.prevToggle.addEventListener('click', function () {
    setPreview(el.stage.dataset.prev !== 'on');
  });

  el.palette.addEventListener('click', function (e) {
    var b = e.target.closest('.swatch');
    if (!b) return;
    var label = Number(b.dataset.label);

    /* While the chooser is picking, the next swatch click IS the target. */
    if (S.merge.picking) {
      if (label === S.merge.label) {
        toast('pick a colour other than the one being merged away', true);
        return;
      }
      mergeColour(S.merge.label, label);
      return;
    }

    /* A new mark makes an open chooser describe a stale colour. */
    if (S.merge.open) closeMergeChooser();
    markRemoveTarget(label);
    if (S.brushActive) {
      S.brushLabel = label;
      syncBrushControls();
      setStatus('circle selection colour set to ' + S.palette[label]);
      return;
    }
    S.mergeLabel = label;
    el.useSeed.checked = false;
    renderTarget();
    setStatus(S.palette[label] + ' marked \u2014 choose where to fold it');
  });

  el.palMerge.addEventListener('click', openMergeChooser);

  el.mergeAdjacent.addEventListener('click', function () {
    if (S.merge.picking) return;
    var t = S.merge.targets;
    if (!t || !t.adjacent) return;
    mergeColour(S.merge.label, t.adjacent.label);
  });

  el.mergeSimilar.addEventListener('click', function () {
    if (S.merge.picking) return;
    var t = S.merge.targets;
    if (!t || !t.similar) return;
    mergeColour(S.merge.label, t.similar.label);
  });

  el.mergePick.addEventListener('click', function () {
    if (!S.merge.open) return;
    S.merge.picking = true;
    renderMergeChooser();
  });

  el.mergeCancel.addEventListener('click', closeMergeChooser);

  /* ── tool rail ───────────────────────────────────────────────────────── */

  el.btnSelect.addEventListener('click', function () { setTool('select'); });

  el.btnBrush.addEventListener('click', function () {
    setTool(S.tool === 'brush' ? 'select' : 'brush');
  });

  el.btnEdgeFix.addEventListener('click', function () {
    setTool(S.tool === 'edgefix' ? 'select' : 'edgefix');
  });

  el.btnErase.addEventListener('click', function () {
    setTool(S.tool === 'erase' ? 'select' : 'erase');
  });

  el.btnEraseArea.addEventListener('click', removeSelection);
  el.btnEraseColour.addEventListener('click', removeColour);
  el.btnEraseBg.addEventListener('click', removeBackground);

  el.btnMultiSelect.addEventListener('click', function () {
    S.multiSelect = !S.multiSelect;
    syncTool();
    setStatus(S.multiSelect
      ? 'multi-select on — canvas clicks add areas; use Clear to start over'
      : 'multi-select off — Shift+click still adds areas');
  });

  el.brushSize.addEventListener('input', function () {
    S.brushDiameter = Number(this.value);
    syncBrushControls();
  });

  el.useSeed.addEventListener('change', renderTarget);

  el.opacity.addEventListener('input', function () {
    var v = Number(this.value);
    el.svgInline.style.opacity = String(v / 100);
    el.opacityTag.textContent = v + '%';
  });
  el.svgInline.style.opacity = '0.55';

  $('zoom-in').addEventListener('click', function () { zoomCentre(1.25); });
  $('zoom-out').addEventListener('click', function () { zoomCentre(1 / 1.25); });
  $('zoom-fit').addEventListener('click', fit);

  $('btn-clear').addEventListener('click', function () {
    send(post('/api/select', { clear: 1 }), { note: 'selection cleared' });
  });

  $('btn-touching').addEventListener('click', function () {
    if (!S.selection.length) { toast('Select an area first.', true); return; }
    send(post('/api/select', { touching: 1 }),
      { note: 'pulled in everything touching the selection' });
  });

  $('btn-fragments').addEventListener('click', function () {
    if (!S.selection.length) { toast('Select an area first.', true); return; }
    send(post('/api/select', { wheel: 64, shift: 1 }),
      { note: 'absorbed the small fragments around the selection' });
  });

  $('btn-undo').addEventListener('click', function () {
    send(post('/api/undo'), { note: 'undone' });
  });

  $('btn-redo').addEventListener('click', function () {
    send(post('/api/redo'), { note: 'redone' });
  });

  function merge() {
    if (!S.selection.length) { toast('Select an area first.', true); return; }
    var params = {};
    if (!el.useSeed.checked) {
      if (S.mergeLabel === null) { toast('Pick a target colour first.', true); return; }
      params.label = S.mergeLabel;
    }
    /* A merge clears the selection server-side, so remember the size now if we
       want to report it. */
    var count = S.selection.length;
    lastHoverKey = -1;
    send(post('/api/merge', params), { note: 'merged' }).then(function (d) {
      if (d) toast('Merged ' + plural(count, 'area') + '.');
    });
  }

  el.btnMerge.addEventListener('click', merge);

  function saveSvg() {
    post('/api/save').then(function (d) {
      el.saveReadout.textContent = d.path;
      el.saveReadout.title = d.path;
      setStatus('wrote ' + d.path, 'ok');
      toast('Saved ' + d.bytes + ' bytes to ' + d.path);
    }, fail);
  }

  $('btn-save').addEventListener('click', saveSvg);

  /* ---------------------------------------------------------- shortcuts -- */

  /* The shortcut reference is a modal, opened from the footer or with `?`.
     `<dialog>` is used rather than a hand-rolled overlay because it brings the
     focus trap, the Escape handler and the top-layer stacking for free. */
  var dlg = $('shortcuts');
  function showShortcuts() {
    if (typeof dlg.showModal === 'function') dlg.showModal();
    else dlg.setAttribute('open', '');
  }
  $('btn-shortcuts').addEventListener('click', showShortcuts);

  /* ------------------------------------------------------------ keyboard -- */

  window.addEventListener('keydown', function (e) {
    var t = e.target;
    if (t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.isContentEditable)) return;
    var mod = e.ctrlKey || e.metaKey;

    if (e.code === 'Space') {
      S.spaceDown = true;
      document.body.classList.add('pan-ready');
      e.preventDefault();
      return;
    }
    if (mod && e.key.toLowerCase() === 'z') {
      e.preventDefault();
      send(post(e.shiftKey ? '/api/redo' : '/api/undo'));
      return;
    }
    if (mod && e.key.toLowerCase() === 'y') {
      e.preventDefault();
      send(post('/api/redo'));
      return;
    }
    if (mod && e.key.toLowerCase() === 'o') {
      e.preventDefault();
      openFilePicker();
      return;
    }
    if (mod && e.key.toLowerCase() === 's') {
      e.preventDefault();
      if (S.hasImage) saveSvg();
      return;
    }
    if (mod) return;

    /* Delete removes the selected areas, Shift+Delete the marked colour. Both
       are single undo steps, so a wrong press costs one Ctrl+Z. */
    if (e.key === 'Delete') {
      e.preventDefault();
      if (e.shiftKey) removeColour();
      else removeSelection();
      return;
    }

    if (e.key === '+' || e.key === '=') { zoomCentre(1.25); e.preventDefault(); }
    else if (e.key === '-' || e.key === '_') { zoomCentre(1 / 1.25); e.preventDefault(); }
    else if (e.key === '0') { fit(); e.preventDefault(); }
    else if (e.key === 'm') { merge(); e.preventDefault(); }
    else if (e.key === 'v') { setTool('select'); e.preventDefault(); }
    else if (e.key === 'b') { setTool(S.tool === 'brush' ? 'select' : 'brush'); e.preventDefault(); }
    else if (e.key === 'e') { setTool(S.tool === 'edgefix' ? 'select' : 'edgefix'); e.preventDefault(); }
    else if (e.key === 'd') { setTool(S.tool === 'erase' ? 'select' : 'erase'); e.preventDefault(); }
    else if (e.key === '?' || (e.key === '/' && e.shiftKey)) {
      showShortcuts(); e.preventDefault();
    }
    else if (e.key === 'n') {
      e.preventDefault();
      send(post('/api/new'));
      return;
    }
    else if (e.key === 'Escape') {
      /* The chooser is a transient overlay: Escape dismisses it before it
         reaches the selection underneath. */
      if (S.merge.open) closeMergeChooser();
      else send(post('/api/select', { clear: 1 }), { note: 'selection cleared' });
      e.preventDefault();
    }
  });

  window.addEventListener('keyup', function (e) {
    if (e.code === 'Space') {
      S.spaceDown = false;
      document.body.classList.remove('pan-ready');
    }
  });

  /* Middle-click otherwise starts the browser's autoscroll. */
  el.viewportEdit.addEventListener('auxclick', function (e) { e.preventDefault(); });
  el.viewportEdit.addEventListener('contextmenu', function (e) { e.preventDefault(); });

  window.addEventListener('resize', function () {
    if (!S.userZoomed) fit();
    refitPanels();
  });

  /* ---------------------------------------------------------------- boot -- */

  el.viewportEdit.addEventListener('pointerdown', onPointerDown);
  el.viewportEdit.addEventListener('wheel', onCanvasWheel, { passive: false });

  /* The preview pane has nothing to select, so its wheel is free for zooming. */
  el.viewportPrev.addEventListener('wheel', function (e) {
    e.preventDefault();
    zoomAt(e.clientX, e.clientY, e.deltaY < 0 ? 1.15 : 1 / 1.15);
  }, { passive: false });
  el.viewportPrev.addEventListener('pointerdown', onPointerDown);

  /* ----------------------------------------------------------- drag-drop -- */

  var elNew = $('btn-new');
  var elRemove = $('btn-remove');
  var elOpen = $('btn-open');
  var elDropzoneOpen = $('dropzone-open');
  var filePicker = document.createElement('input');
  filePicker.type = 'file';
  filePicker.accept = 'image/png,image/jpeg,.png,.jpg,.jpeg';
  filePicker.hidden = true;
  document.body.appendChild(filePicker);

  function openFilePicker() {
    filePicker.value = '';
    filePicker.click();
  }

  function handleFiles(files) {
    if (!files || !files.length) return;
    var file = files[0];
    // The server sniffs magic bytes, so this check is only about giving a clear
    // message before spending a round trip. Accept the non-standard image/jpg
    // that some browsers still report, and fall back to the extension when the
    // browser supplies no MIME type at all.
    var name = file.name || '';
    var type = file.type || '';
    var supported = type === 'image/png' || type === 'image/jpeg' || type === 'image/jpg'
      || /\.png$/i.test(name) || /\.jpe?g$/i.test(name);
    if (!supported) {
      toast('Please choose a PNG or JPEG image.', true);
      return;
    }
    setStatus('reading ' + file.name + '\u2026');
    var reader = new FileReader();
    reader.onerror = function () { fail(new Error('Could not read the selected file.')); };
    reader.onload = function (e) {
      uploadImage(new Uint8Array(e.target.result), file.name);
    };
    reader.readAsArrayBuffer(file);
  }

  function uploadImage(bytes, fileName) {
    setStatus('uploading image\u2026');
    var token = ++reqToken;
    fetch('/api/upload?name=' + encodeURIComponent(fileName || 'upload.png'), {
      method: 'POST',
      headers: { 'Content-Type': 'application/octet-stream' },
      body: bytes
    }).then(function (res) {
      return res.text().then(function (text) {
        var data;
        try { data = JSON.parse(text); }
        catch (e) { throw new Error(text.slice(0, 300) || ('HTTP ' + res.status)); }
        if (!res.ok || data.ok === false) {
          throw new Error(data.error || ('HTTP ' + res.status));
        }
        return data;
      });
    }).then(function (d) {
      if (token !== reqToken) return;
      applyState(d, { palette: true, fit: true, note: 'image uploaded' });
    }, function (e) {
      if (token === reqToken) fail(e);
    });
  }

  var dragCounter = 0;
  var dragActive = false;

  /* One function decides which of the three states the drop surface is in:
     welcome (no image), replace (dragging over an open document), or hidden. */
  function syncDropzone() {
    var welcome = !S.hasImage;
    var replace = S.hasImage && dragActive;
    var visible = welcome || replace;

    el.dropzone.hidden = !visible;
    el.dropzone.dataset.mode = welcome ? 'welcome' : 'replace';
    el.dropzone.classList.toggle('active', visible);
    document.body.dataset.blank = welcome ? '1' : '0';

    if (replace) el.dropPillLabel.textContent = 'Drop to replace the current image';
  }

  function showDropzone(show) {
    dragActive = show;
    syncDropzone();
  }

  // Drag-and-drop on the document level so the user can drop anywhere
  window.addEventListener('dragenter', function (e) {
    e.preventDefault();
    e.stopPropagation();
    if (e.dataTransfer && e.dataTransfer.types && e.dataTransfer.types.indexOf('Files') !== -1) {
      dragCounter++;
      showDropzone(true);
    }
  });
  window.addEventListener('dragover', function (e) {
    e.preventDefault();
    e.stopPropagation();
    if (e.dataTransfer && e.dataTransfer.types && e.dataTransfer.types.indexOf('Files') !== -1) {
      e.dataTransfer.dropEffect = 'copy';
    }
  });
  window.addEventListener('dragleave', function (e) {
    e.preventDefault();
    e.stopPropagation();
    if (dragCounter > 0) dragCounter--;
    if (dragCounter === 0) showDropzone(false);
  });
  window.addEventListener('drop', function (e) {
    e.preventDefault();
    e.stopPropagation();
    dragCounter = 0;
    showDropzone(false);
    handleFiles(e.dataTransfer.files);
  });

  filePicker.addEventListener('change', function (e) {
    handleFiles(e.target.files);
  });

  // Explicit open action remains available after an image has been loaded.
  elOpen.addEventListener('click', openFilePicker);

  // The landing's primary action is the only thing that opens the picker: a
  // stray click on the empty canvas must never summon a file dialog.
  elDropzoneOpen.addEventListener('click', openFilePicker);

  // "New" button: reset to a blank session
  elNew.addEventListener('click', function () {
    send(post('/api/new'), { note: 'new image' });
  });

  // "Remove" button: reset to a blank session (remove current image)
  elRemove.addEventListener('click', function () {
    send(post('/api/new'), { note: 'removed current image' });
  });

  /* ------------------------------------------------------ landing demo -- */

  /* The landing claims "raster in, vector out". Rather than describe it, the
     same artwork is drawn twice: once at 48px and blown back up with pixelated
     sampling, once as the real SVG. No image files, no network. */
  function initLandingDemo() {
    var art = $('demo-art');
    var canvas = $('demo-raster');
    if (!art || !canvas || !canvas.getContext) return;
    try {
      var src = new XMLSerializer().serializeToString(art);
      if (src.indexOf('xmlns=') === -1) {
        src = src.replace('<svg', '<svg xmlns="http://www.w3.org/2000/svg"');
      }
      var img = new Image();
      img.onload = function () {
        var ctx = canvas.getContext('2d');
        ctx.imageSmoothingEnabled = false;
        ctx.clearRect(0, 0, canvas.width, canvas.height);
        ctx.drawImage(img, 0, 0, canvas.width, canvas.height);
      };
      img.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(src);
    } catch (e) {
      /* Purely decorative: the landing is complete without it. */
    }
  }

  initLandingDemo();
  syncTool();
  syncBrushControls();
  syncDropzone();

  setStatus('connecting\u2026');
  api('/api/state').then(function (d) {
    applyState(d);
  }, fail);
})();
