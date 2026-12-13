#!/usr/bin/env python3
"""Generate the FxckStudio clean-room style library (48 styles).

Writes:
- styles/_engine/runtime.js   shared deterministic Canvas 2D engine
- styles/_engine/catalog.json recipe catalog for every style
- styles/<id>/kit.json, SKILL.md, template/{index.html, scene.js,
  engine.js, style.json, data/fp-edits.json, data/words.json}
  for the 44 generated styles (the 4 flagship styles are kept
  byte-identical except a `category` field added to kit.json).
- skills/<name>/SKILL.md      the 6 built-in MCP skills
- memory/rules.json + memory/script-styles.json defaults (if absent)

Idempotent: existing style directories are never overwritten.
Stdlib only. Run: python scripts/generate_style_library.py
"""

import json
import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
STYLES = ROOT / "styles"
ENGINE_DIR = STYLES / "_engine"

RUNTIME_JS = r"""(() => {
  const canvas = document.getElementById('stage');
  const ctx = canvas.getContext('2d');
  let recipe = null;
  let words = [];
  let edits = { colors: {}, layers: {} };
  let layerColors = {};
  let currentTime = 0;
  let playing = false;
  let lastRaf = performance.now();

  function loadJson(path) {
    return fetch(path, { cache: 'no-store' })
      .then(r => (r.ok ? r.json() : null))
      .catch(() => null);
  }
  function clamp(v, a, b) { return Math.max(a, Math.min(b, v)); }
  function ease(x, mode) {
    const t = clamp(Number(x) || 0, 0, 1);
    if (mode === 'linear') return t;
    if (mode === 'steps') return Math.floor(t * 6) / 6;
    if (mode === 'pulse') return 1 - Math.pow(1 - t, 3) + Math.sin(t * Math.PI) * 0.08;
    return 1 - Math.pow(1 - t, 3);
  }
  function hash01(n) {
    const s = Math.sin(n * 127.1 + 311.7) * 43758.5453;
    return s - Math.floor(s);
  }
  function rgba(hex, a) {
    let h = String(hex || '#000000').replace('#', '');
    if (h.length === 3) h = h.split('').map(c => c + c).join('');
    const r = parseInt(h.slice(0, 2), 16) || 0;
    const g = parseInt(h.slice(2, 4), 16) || 0;
    const b = parseInt(h.slice(4, 6), 16) || 0;
    return 'rgba(' + r + ',' + g + ',' + b + ',' + a + ')';
  }
  function pal() { return (recipe && recipe.palette) || {}; }
  function C(c) {
    if (layerColors && layerColors[c]) return layerColors[c];
    if (edits.colors && edits.colors[c]) return edits.colors[c];
    const p = pal();
    if (p[c]) return p[c];
    return c;
  }
  function dur() { return (recipe && recipe.duration_s) || 10; }
  function fpsOf() { return (recipe && recipe.fps) || 30; }
  function fontStack() {
    const t = (recipe && recipe.typography) || {};
    return t.font || '"Segoe UI", Inter, sans-serif';
  }
  function headWeight() {
    const t = (recipe && recipe.typography) || {};
    return t.headline_weight || 900;
  }
  function withLayer(id, ox, oy, drawFn) {
    const l = (edits.layers && edits.layers[id]) || {};
    if (l.hide) return;
    const prev = layerColors;
    layerColors = l.colors || {};
    ctx.save();
    ctx.globalAlpha *= (typeof l.opacity === 'number' ? l.opacity : 1.0);
    ctx.translate(ox + (l.dx || 0), oy + (l.dy || 0));
    const s = typeof l.scale === 'number' ? l.scale : 1.0;
    ctx.scale(s, s);
    ctx.translate(-ox, -oy);
    drawFn();
    ctx.restore();
    layerColors = prev;
  }
  function rr(x, y, w, h, r) {
    ctx.beginPath();
    ctx.moveTo(x + r, y);
    ctx.arcTo(x + w, y, x + w, y + h, r);
    ctx.arcTo(x + w, y + h, x, y + h, r);
    ctx.arcTo(x, y + h, x, y, r);
    ctx.arcTo(x, y, x + w, y, r);
    ctx.closePath();
  }
  function setFont(weight, size, family) {
    ctx.font = weight + ' ' + Math.round(size) + 'px ' + (family || fontStack());
  }
  function fitSize(text, maxW, base, weight, family) {
    let size = base;
    setFont(weight, size, family);
    while (size > 12 && ctx.measureText(text).width > maxW) {
      size -= 4;
      setFont(weight, size, family);
    }
    return size;
  }
  function wrapLines(text, maxW) {
    const out = [];
    const parts = String(text || '').split(' ');
    let line = '';
    for (const w of parts) {
      const test = line ? line + ' ' + w : w;
      if (ctx.measureText(test).width > maxW && line) { out.push(line); line = w; }
      else line = test;
    }
    if (line) out.push(line);
    return out;
  }
  function drawWrapped(text, x, y, maxW, lineH, align) {
    ctx.textAlign = align || 'center';
    const lines = wrapLines(text, maxW);
    lines.forEach((ln, i) => ctx.fillText(ln, x, y + i * lineH));
    return lines.length;
  }
  function shots() {
    if (recipe && recipe.shots && recipe.shots.length) return recipe.shots;
    return [{
      id: 'main', start: 0, end: dur(),
      kicker: 'FXCKSTUDIO', headline: ['YOUR VIDEO', 'GOES HERE'],
      sub: 'Direct this style recipe in style.json.',
      metric: '48', metric_label: 'CLEAN-ROOM STYLES'
    }];
  }
  function activeShot(t) {
    const list = shots();
    return list.find(s => t >= s.start && t < s.end) || list[list.length - 1];
  }
  function slideInfo(t) {
    if (!recipe || !recipe.slides || !recipe.slides.length) return null;
    const n = recipe.slides.length;
    const sd = dur() / n;
    const idx = Math.min(n - 1, Math.floor(t / sd));
    return { slide: recipe.slides[idx], idx, count: n, local: t - idx * sd, per: sd };
  }
  function drawBackground(t) {
    const W = canvas.width, H = canvas.height;
    ctx.textAlign = 'left';
    ctx.fillStyle = C('bg');
    ctx.fillRect(0, 0, W, H);
    const gx = W * (0.5 + 0.28 * Math.sin(t * 0.7));
    const gy = H * 0.3;
    const g = ctx.createRadialGradient(gx, gy, 60, gx, gy, H * 0.72);
    g.addColorStop(0, rgba(C('accent'), 0.26));
    g.addColorStop(1, rgba(C('accent'), 0));
    ctx.fillStyle = g;
    ctx.fillRect(0, 0, W, H);
    const tex = (recipe && recipe.texture) || 'none';
    if (tex === 'grid' || tex === 'blueprint') {
      const spacing = tex === 'blueprint' ? 52 : 92;
      const off = (t * 36) % spacing;
      ctx.strokeStyle = rgba(C('text'), tex === 'blueprint' ? 0.16 : 0.07);
      ctx.lineWidth = 2;
      ctx.beginPath();
      for (let x = -spacing; x < W + spacing; x += spacing) { ctx.moveTo(x + off * 0.4, 0); ctx.lineTo(x + off * 0.4, H); }
      for (let y = -spacing; y < H + spacing; y += spacing) { ctx.moveTo(0, y + off); ctx.lineTo(W, y + off); }
      ctx.stroke();
    }
    if (tex === 'halftone') {
      const step = 34;
      const bucket = Math.floor(t * 2);
      ctx.fillStyle = rgba(C('accent'), 0.5);
      let row = 0;
      for (let y = step / 2; y < H; y += step, row++) {
        let colI = 0;
        for (let x = step / 2; x < W; x += step, colI++) {
          const r = 1.5 + hash01(colI * 7.3 + row * 13.7 + bucket * 3.1) * 5;
          ctx.globalAlpha = 0.10 + hash01(colI + row * 31 + bucket) * 0.16;
          ctx.beginPath(); ctx.arc(x, y, r, 0, Math.PI * 2); ctx.fill();
        }
      }
      ctx.globalAlpha = 1;
    }
    if (tex === 'grain' || tex === 'paper') {
      const bucket = Math.floor(t * 3);
      for (let i = 0; i < 520; i++) {
        const x = hash01(i * 3.7 + bucket * 17.1) * W;
        const y = hash01(i * 5.3 + bucket * 29.7) * H;
        ctx.fillStyle = i % 2 ? 'rgba(255,255,255,0.055)' : 'rgba(0,0,0,0.09)';
        ctx.fillRect(x, y, 2.4, 2.4);
      }
      if (tex === 'paper') {
        ctx.strokeStyle = 'rgba(60,44,20,0.10)';
        ctx.lineWidth = 2;
        ctx.beginPath();
        for (let i = 0; i < 110; i++) {
          const x = hash01(i * 9.1) * W, y = hash01(i * 4.7 + 3) * H;
          const a = hash01(i * 2.9) * Math.PI;
          ctx.moveTo(x, y);
          ctx.lineTo(x + Math.cos(a) * 34, y + Math.sin(a) * 34);
        }
        ctx.stroke();
        ctx.strokeStyle = rgba(C('text'), 0.35);
        ctx.lineWidth = 3;
        ctx.strokeRect(26, 26, W - 52, H - 52);
      }
    }
    if (tex === 'terminal' || tex === 'crt') {
      ctx.fillStyle = 'rgba(0,0,0,0.10)';
      for (let y = 0; y < H; y += 6) ctx.fillRect(0, y, W, 1.4);
      if (tex === 'crt') {
        const by = ((t * 150) % (H + 240)) - 120;
        ctx.fillStyle = 'rgba(255,255,255,0.045)';
        ctx.fillRect(0, by, W, 110);
      }
    }
    if (tex === 'vignette' || tex === 'cinematic') {
      const vg = ctx.createRadialGradient(W / 2, H / 2, H * 0.28, W / 2, H / 2, H * 0.75);
      vg.addColorStop(0, 'rgba(0,0,0,0)');
      vg.addColorStop(1, 'rgba(0,0,0,0.5)');
      ctx.fillStyle = vg;
      ctx.fillRect(0, 0, W, H);
    }
  }
  function drawKicker(cx, y, text, align) {
    if (!text) return;
    const size = canvas.height * 0.017;
    setFont(700, size, fontStack());
    const tw = ctx.measureText(String(text).toUpperCase()).width;
    if (align === 'left') {
      ctx.textAlign = 'left';
      ctx.fillStyle = C('accent');
      ctx.fillRect(cx, y - size * 0.85, 10, size * 1.5);
      ctx.fillStyle = C('accent');
      ctx.fillText(String(text).toUpperCase(), cx + 24, y + size * 0.2);
      return;
    }
    const pw = tw + size * 2.2;
    ctx.fillStyle = rgba(C('bg'), 0.55);
    ctx.strokeStyle = C('accent');
    ctx.lineWidth = 3;
    rr(cx - pw / 2, y - size * 1.05, pw, size * 2.1, size * 1.05);
    ctx.fill(); ctx.stroke();
    ctx.textAlign = 'center';
    ctx.fillStyle = C('accent');
    ctx.fillText(String(text).toUpperCase(), cx, y + size * 0.25);
  }
  function drawHeadlineLines(lines, x, y, maxW, align, enter, localT) {
    const H = canvas.height;
    const base = Math.min(H * 0.066, 128);
    ctx.textAlign = align || 'center';
    let cy = y;
    (lines || []).forEach((line, i) => {
      const size = fitSize(line, maxW, base, headWeight());
      const e = ease((localT - i * 0.1) / 0.42, recipe.motion);
      ctx.globalAlpha = e;
      ctx.fillStyle = i === (lines.length - 1) && lines.length > 1 ? C('accent') : C('text');
      ctx.shadowColor = 'rgba(0,0,0,0.45)';
      ctx.shadowBlur = 18;
      ctx.fillText(line, x, cy + (1 - e) * 44);
      ctx.shadowBlur = 0;
      cy += size * 1.14;
    });
    ctx.globalAlpha = 1;
    return cy;
  }
  function drawMetric(cx, y, w, h, shot, localT) {
    const e = ease((localT - 0.14) / 0.45, recipe.motion);
    ctx.globalAlpha = e;
    ctx.fillStyle = rgba(C('bg2'), 0.82);
    ctx.strokeStyle = rgba(C('text'), 0.22);
    ctx.lineWidth = 3;
    rr(cx - w / 2, y, w, h, 32); ctx.fill(); ctx.stroke();
    ctx.textAlign = 'center';
    const mSize = fitSize(shot.metric || '', w - 80, h * 0.52, 900);
    ctx.fillStyle = C('accent');
    ctx.fillText(shot.metric || '', cx, y + h * 0.58);
    setFont(700, Math.max(22, h * 0.13), fontStack());
    ctx.fillStyle = C('muted');
    ctx.fillText(String(shot.metric_label || '').toUpperCase(), cx, y + h * 0.82);
    ctx.globalAlpha = 1;
  }
  function drawVisual(t, shot, localT) {
    const W = canvas.width, H = canvas.height;
    const mx = W * 0.09;
    const layout = recipe.layout || 'masthead';
    const info = slideInfo(t);
    if (layout === 'slides' && info) {
      const slide = info.slide;
      ctx.textAlign = 'right';
      setFont(900, H * 0.5, fontStack());
      ctx.globalAlpha = 0.13;
      ctx.fillStyle = C('accent');
      ctx.fillText(String(info.idx + 1), W - mx * 0.4, H * 0.52);
      ctx.globalAlpha = 1;
      drawKicker(mx, H * 0.13, slide.kicker || recipe.name || 'CAROUSEL', 'left');
      const head = Array.isArray(slide.headline) ? slide.headline : [String(slide.headline || '')];
      const after = drawHeadlineLines(head, mx, H * 0.3, W - mx * 2, 'left', 1, info.local);
      ctx.fillStyle = C('text');
      setFont(500, H * 0.026, fontStack());
      drawWrapped(slide.body || '', mx, after + H * 0.05, W - mx * 2, H * 0.04, 'left');
      // progress dots
      const cy = H * 0.93;
      const totalW = info.count * 44;
      for (let i = 0; i < info.count; i++) {
        ctx.fillStyle = i === info.idx ? C('accent') : rgba(C('text'), 0.3);
        ctx.beginPath();
        ctx.arc(W / 2 - totalW / 2 + i * 44 + 12, cy, i === info.idx ? 11 : 7, 0, Math.PI * 2);
        ctx.fill();
      }
      ctx.textAlign = 'right';
      setFont(900, H * 0.035, fontStack());
      ctx.fillStyle = C('accent');
      ctx.fillText('›', W - mx, cy + H * 0.012);
      return;
    }
    if (layout === 'split') {
      ctx.fillStyle = rgba(C('accent'), 0.16);
      ctx.fillRect(0, 0, W * 0.42, H);
      ctx.fillStyle = C('accent');
      ctx.fillRect(W * 0.42, 0, 5, H);
      drawKicker(W * 0.21, H * 0.3, shot.kicker, 'center');
      ctx.textAlign = 'center';
      const ms = fitSize(shot.metric || '', W * 0.34, H * 0.11, 900);
      ctx.fillStyle = C('text');
      ctx.fillText(shot.metric || '', W * 0.21, H * 0.46);
      setFont(700, H * 0.018, fontStack());
      ctx.fillStyle = C('muted');
      ctx.fillText(String(shot.metric_label || '').toUpperCase(), W * 0.21, H * 0.5);
      drawKicker(mx + W * 0.44, H * 0.3, '', 'left');
      drawHeadlineLines(shot.headline, mx + W * 0.44 + 20, H * 0.36, W * 0.46, 'left', 1, localT);
      return;
    }
    if (layout === 'chart') {
      drawKicker(W / 2, H * 0.16, shot.kicker, 'center');
      drawHeadlineLines(shot.headline, W / 2, H * 0.26, W - mx * 2, 'center', 1, localT);
      const bars = shot.bars && shot.bars.length ? shot.bars : [0.45, 0.8, 0.35, 1.0, 0.62];
      const n = bars.length;
      const areaW = W - mx * 2;
      const bw = areaW / n;
      const baseY = H * 0.76, maxH = H * 0.3;
      ctx.strokeStyle = rgba(C('text'), 0.4);
      ctx.lineWidth = 3;
      ctx.beginPath(); ctx.moveTo(mx, baseY); ctx.lineTo(W - mx, baseY); ctx.stroke();
      bars.forEach((v, i) => {
        const e = ease((localT - i * 0.09) / 0.7, recipe.motion);
        const bh = Math.max(8, v * maxH * e);
        const x = mx + i * bw + bw * 0.18;
        ctx.fillStyle = i === n - 1 ? C('accent') : rgba(C('accent'), 0.55);
        rr(x, baseY - bh, bw * 0.64, bh, 10); ctx.fill();
        ctx.textAlign = 'center';
        setFont(700, H * 0.02, fontStack());
        ctx.fillStyle = C('text');
        ctx.fillText(Math.round(v * 100) + '', x + bw * 0.32, baseY - bh - 16);
        setFont(600, H * 0.016, fontStack());
        ctx.fillStyle = C('muted');
        ctx.fillText('Q' + (i + 1), x + bw * 0.32, baseY + H * 0.035);
      });
      return;
    }
    if (layout === 'timeline') {
      drawKicker(W / 2, H * 0.16, shot.kicker, 'center');
      drawHeadlineLines(shot.headline, W / 2, H * 0.27, W - mx * 2, 'center', 1, localT);
      const list = shots();
      const y = H * 0.62;
      ctx.strokeStyle = rgba(C('text'), 0.35);
      ctx.lineWidth = 4;
      ctx.beginPath(); ctx.moveTo(mx, y); ctx.lineTo(W - mx, y); ctx.stroke();
      const activeIdx = list.findIndex(s => s.id === shot.id);
      list.forEach((s, i) => {
        const x = mx + (W - mx * 2) * (list.length === 1 ? 0.5 : i / (list.length - 1));
        const active = i === activeIdx;
        ctx.fillStyle = active ? C('accent') : rgba(C('bg2'), 1);
        ctx.strokeStyle = C('accent');
        ctx.lineWidth = 4;
        ctx.beginPath(); ctx.arc(x, y, active ? 20 : 13, 0, Math.PI * 2); ctx.fill(); ctx.stroke();
        ctx.textAlign = 'center';
        setFont(700, H * 0.017, fontStack());
        ctx.fillStyle = active ? C('accent') : C('muted');
        ctx.fillText(String(s.id).toUpperCase(), x, y + H * 0.055);
      });
      return;
    }
    if (layout === 'terminal') {
      const px = mx, py = H * 0.13, pw = W - mx * 2, ph = H * 0.66;
      ctx.fillStyle = 'rgba(0,0,0,0.55)';
      ctx.strokeStyle = C('accent');
      ctx.lineWidth = 3;
      rr(px, py, pw, ph, 18); ctx.fill(); ctx.stroke();
      const mono = '"Consolas", "Courier New", monospace';
      ctx.textAlign = 'left';
      setFont(700, H * 0.021, mono);
      ctx.fillStyle = C('accent');
      ctx.fillText('$ fxckstudio render --style ' + (recipe.id || 'custom'), px + 36, py + H * 0.06);
      const lines = [
        '> ' + String(shot.kicker || '').toUpperCase(),
        ...(shot.headline || []),
        '> ' + (shot.sub || ''),
        '> metric: ' + (shot.metric || '') + ' ' + String(shot.metric_label || '').toUpperCase(),
      ];
      const joined = lines.join('\n');
      const total = joined.length;
      const shown = Math.floor(total * ease(localT / 1.4, 'linear'));
      const visible = joined.slice(0, shown).split('\n');
      setFont(600, H * 0.025, mono);
      visible.forEach((ln, i) => {
        ctx.fillStyle = i === 0 ? C('accent') : (i === visible.length - 1 ? C('text') : C('muted'));
        ctx.fillText(ln, px + 36, py + H * 0.13 + i * H * 0.05);
      });
      if (Math.floor(t * 2) % 2 === 0) {
        ctx.fillStyle = C('accent');
        const cy2 = py + H * 0.13 + visible.length * H * 0.05;
        ctx.fillRect(px + 36, cy2 - H * 0.028, H * 0.016, H * 0.034);
      }
      return;
    }
    if (layout === 'quote') {
      ctx.strokeStyle = rgba(C('accent'), 0.6);
      ctx.lineWidth = 3;
      ctx.strokeRect(mx * 0.6, H * 0.1, W - mx * 1.2, H * 0.68);
      ctx.fillStyle = C('accent');
      setFont(900, H * 0.22, 'Georgia, serif');
      ctx.textAlign = 'center';
      ctx.fillText('“', W / 2, H * 0.36);
      const qlines = (shot.headline || []).map(s => '"' + s + '"');
      drawHeadlineLines(qlines, W / 2, H * 0.44, W - mx * 2.4, 'center', 1, localT);
      drawKicker(W / 2, H * 0.68, shot.kicker, 'center');
      return;
    }
    if (layout === 'checklist') {
      drawKicker(mx, H * 0.16, shot.kicker, 'left');
      drawHeadlineLines(shot.headline, mx, H * 0.26, W - mx * 2, 'left', 1, localT);
      const items = shot.checklist && shot.checklist.length ? shot.checklist : ['Define the goal', 'Do the work', 'Show the result'];
      const done = Math.min(items.length, Math.floor(localT / 0.55));
      items.forEach((item, i) => {
        const y = H * 0.42 + i * H * 0.095;
        const s = H * 0.032;
        ctx.strokeStyle = C('accent');
        ctx.lineWidth = 4;
        rr(mx, y - s, s, s, 8); ctx.stroke();
        if (i < done) {
          ctx.strokeStyle = C('accent');
          ctx.lineWidth = 6;
          ctx.beginPath();
          ctx.moveTo(mx + s * 0.18, y - s * 0.42);
          ctx.lineTo(mx + s * 0.42, y - s * 0.12);
          ctx.lineTo(mx + s * 0.85, y - s * 0.82);
          ctx.stroke();
        }
        ctx.textAlign = 'left';
        setFont(700, H * 0.026, fontStack());
        ctx.fillStyle = i < done ? C('text') : C('muted');
        ctx.fillText(item, mx + s + 28, y - s * 0.12);
      });
      return;
    }
    if (layout === 'lower-third') {
      const bandY = H * 0.66, bandH = H * 0.2;
      ctx.fillStyle = rgba(C('bg'), 0.86);
      ctx.fillRect(0, bandY, W, bandH);
      ctx.fillStyle = C('accent');
      ctx.fillRect(0, bandY, W, 6);
      drawKicker(mx, bandY + H * 0.045, shot.kicker, 'left');
      drawHeadlineLines(shot.headline, mx, bandY + H * 0.105, W * 0.62, 'left', 1, localT);
      ctx.textAlign = 'right';
      const ms = fitSize(shot.metric || '', W * 0.2, H * 0.055, 900);
      ctx.fillStyle = C('accent');
      ctx.fillText(shot.metric || '', W - mx, bandY + H * 0.15);
      return;
    }
    if (layout === 'editorial') {
      drawKicker(mx, H * 0.17, shot.kicker, 'left');
      ctx.strokeStyle = C('accent');
      ctx.lineWidth = 4;
      ctx.beginPath(); ctx.moveTo(mx, H * 0.2); ctx.lineTo(W - mx, H * 0.2); ctx.stroke();
      drawHeadlineLines(shot.headline, mx, H * 0.3, W - mx * 2, 'left', 1, localT);
      ctx.fillStyle = rgba(C('text'), 0.75);
      setFont(500, H * 0.024, fontStack());
      drawWrapped(shot.sub || '', mx, H * 0.52, W - mx * 2, H * 0.036, 'left');
      ctx.textAlign = 'left';
      const ms = fitSize(shot.metric || '', W * 0.7, H * 0.09, headWeight());
      ctx.fillStyle = C('accent');
      ctx.fillText(shot.metric || '', mx, H * 0.8);
      setFont(700, H * 0.017, fontStack());
      ctx.fillStyle = C('muted');
      ctx.fillText(String(shot.metric_label || '').toUpperCase(), mx, H * 0.845);
      return;
    }
    // masthead (default)
    drawKicker(W / 2, H * 0.17, shot.kicker, 'center');
    drawHeadlineLines(shot.headline, W / 2, H * 0.29, W - mx * 2, 'center', 1, localT);
    drawMetric(W / 2, H * 0.5, W - mx * 2, H * 0.17, shot, localT);
  }
  function activeWords(t) {
    if (!words.length) return { list: [], active: -1 };
    const list = words.filter(w => w.end > t - 2.2 && w.start < t + 2.6);
    let active = -1;
    list.forEach((w, i) => { if (t >= w.start && t < w.end) active = i; });
    return { list, active };
  }
  function drawCaption(t, shot, localT) {
    const W = canvas.width, H = canvas.height;
    const mx = W * 0.09;
    const style = recipe.caption_style || 'bold-highlight';
    const info = slideInfo(t);
    let cy = H * 0.845;
    if (recipe.layout === 'slides') cy = H * 0.865;
    if (recipe.layout === 'lower-third') cy = H * 0.925;
    if (recipe.layout === 'editorial') cy = H * 0.9;
    const { list, active } = activeWords(t);
    const phrase = list.length ? list.map(w => w.word).join(' ') : (shot.sub || '');
    const base = H * 0.0215;
    ctx.textAlign = 'center';
    if (style === 'word-pop' && list.length) {
      setFont(800, base, fontStack());
      const widths = list.map(w => ctx.measureText(w.word + ' ').width);
      const totalW = widths.reduce((a, b) => a + b, 0);
      let x = W / 2 - totalW / 2;
      list.forEach((w, i) => {
        const on = i === active;
        setFont(800, base * (on ? 1.22 : 1), fontStack());
        ctx.fillStyle = on ? C('accent') : rgba(C('text'), 0.75);
        ctx.fillText(w.word, x + widths[i] / 2, cy);
        x += widths[i];
      });
      return;
    }
    if (style === 'karaoke-bar') {
      const bw = W - mx * 2, bh = H * 0.05;
      ctx.fillStyle = rgba(C('bg'), 0.72);
      rr(mx, cy - bh, bw, bh, bh / 2); ctx.fill();
      let prog = 0;
      if (active >= 0 && list[active]) {
        const w = list[active];
        const span = Math.max(0.01, w.end - w.start);
        prog = clamp((t - w.start) / span, 0, 1);
        const doneW = list.slice(0, active).reduce((a, ww) => a + (ww.word.length + 1), 0);
        const totalChars = Math.max(1, list.reduce((a, ww) => a + ww.word.length + 1, 0));
        prog = (doneW + prog * (w.word.length + 1)) / totalChars;
      }
      ctx.fillStyle = C('accent');
      if (prog > 0.01) { rr(mx + 4, cy - bh + 4, Math.max(12, (bw - 8) * prog), bh - 8, (bh - 8) / 2); ctx.fill(); }
      setFont(700, base * 0.92, fontStack());
      ctx.fillStyle = C('text');
      drawWrapped(phrase, W / 2, cy - bh / 2 + base * 0.34, bw - 60, base * 1.3);
      return;
    }
    if (style === 'serif-fade') {
      ctx.globalAlpha = ease(localT / 0.7, recipe.motion);
      setFont(600, base * 1.12, 'Georgia, "Times New Roman", serif');
      ctx.fillStyle = C('text');
      drawWrapped(phrase, W / 2, cy, W - mx * 2, base * 1.5);
      ctx.globalAlpha = 1;
      return;
    }
    if (style === 'boxed-news') {
      setFont(800, base * 0.95, fontStack());
      const txt = String(phrase).toUpperCase();
      const lines = wrapLines(txt, W - mx * 2 - 90);
      const bh = lines.length * base * 1.45 + 26;
      ctx.fillStyle = 'rgba(0,0,0,0.62)';
      rr(mx, cy - bh + base * 0.7, W - mx * 2, bh, 12); ctx.fill();
      ctx.fillStyle = C('accent');
      ctx.fillRect(mx, cy - bh + base * 0.7, 14, bh);
      ctx.textAlign = 'left';
      ctx.fillStyle = C('text');
      lines.forEach((ln, i) => ctx.fillText(ln, mx + 36, cy - bh + base * 1.35 + i * base * 1.45));
      return;
    }
    if (style === 'comic-callout') {
      setFont(800, base, '"Comic Sans MS", "Segoe UI", sans-serif');
      const lines = wrapLines(phrase, W - mx * 2 - 120);
      const bw2 = Math.min(W - mx * 1.2, Math.max(...lines.map(l => ctx.measureText(l).width)) + 72);
      const bh = lines.length * base * 1.4 + 36;
      const x0 = W / 2 - bw2 / 2, y0 = cy - bh;
      ctx.fillStyle = '#f5f5f7';
      rr(x0, y0, bw2, bh, 26); ctx.fill();
      ctx.beginPath();
      ctx.moveTo(W / 2 - 16, y0 + bh - 4);
      ctx.lineTo(W / 2 + 22, y0 + bh - 4);
      ctx.lineTo(W / 2 - 2, y0 + bh + 30);
      ctx.closePath(); ctx.fill();
      ctx.fillStyle = '#14161c';
      lines.forEach((ln, i) => ctx.fillText(ln, W / 2, y0 + base * 1.35 + i * base * 1.4));
      return;
    }
    if (style === 'minimal-sub') {
      setFont(600, base * 0.9, fontStack());
      ctx.shadowColor = 'rgba(0,0,0,0.85)';
      ctx.shadowBlur = 14;
      ctx.fillStyle = C('text');
      drawWrapped(phrase, W / 2, cy, W - mx * 2, base * 1.35);
      ctx.shadowBlur = 0;
      return;
    }
    // bold-highlight (default): accent box behind the active word.
    if (list.length) {
      setFont(800, base * 1.08, fontStack());
      const gap = base * 0.55;
      const widths = list.map(w => ctx.measureText(w.word).width);
      const totalW = widths.reduce((a, b) => a + b, 0) + gap * (list.length - 1);
      let x = W / 2 - totalW / 2;
      list.forEach((w, i) => {
        if (i === active) {
          ctx.fillStyle = C('accent');
          rr(x - 8, cy - base * 1.12, widths[i] + 16, base * 1.5, 8); ctx.fill();
          ctx.fillStyle = '#0c0c0e';
        } else {
          ctx.fillStyle = C('text');
        }
        ctx.fillText(w.word, x + widths[i] / 2, cy);
        x += widths[i] + gap;
      });
      return;
    }
    setFont(700, base * 1.05, fontStack());
    ctx.fillStyle = C('text');
    drawWrapped(phrase, W / 2, cy, W - mx * 2, base * 1.45);
    void info;
  }
  function drawProgress(t) {
    if (recipe.layout === 'slides') return;
    const W = canvas.width, H = canvas.height;
    const mx = W * 0.09;
    const y = H * 0.958;
    ctx.fillStyle = rgba(C('text'), 0.16);
    rr(mx, y, W - mx * 2, 10, 5); ctx.fill();
    ctx.fillStyle = C('accent');
    const p = clamp(t / dur(), 0, 1);
    if (p > 0.005) { rr(mx, y, Math.max(14, (W - mx * 2) * p), 10, 5); ctx.fill(); }
    setFont(600, H * 0.014, '"Consolas", monospace');
    ctx.fillStyle = C('muted');
    ctx.textAlign = 'left';
    ctx.fillText(t.toFixed(2) + 's / ' + dur().toFixed(2) + 's', mx, y + H * 0.028);
  }
  function renderFrame(t) {
    if (!recipe) return;
    const clamped = clamp(Number(t) || 0, 0, dur());
    const shot = activeShot(clamped);
    const localT = clamped - (shot.start || 0);
    withLayer('background', 0, 0, () => drawBackground(clamped));
    withLayer('visual', canvas.width / 2, canvas.height / 2, () => drawVisual(clamped, shot, localT));
    withLayer('caption', canvas.width / 2, canvas.height * 0.85, () => drawCaption(clamped, shot, localT));
    if (recipe.letterbox) {
      const bh = canvas.height * 0.09;
      ctx.fillStyle = '#000000';
      ctx.fillRect(0, 0, canvas.width, bh);
      ctx.fillRect(0, canvas.height - bh, canvas.width, bh);
    }
    withLayer('progress', canvas.width / 2, canvas.height * 0.95, () => drawProgress(clamped));
  }
  function sfxCues(t) {
    const every = (recipe && recipe.sfx_cue_s) || 2;
    const out = [];
    for (let x = 0; x <= t; x += every) out.push(Math.round(x * 100) / 100);
    return out;
  }
  window.__fpSeek = (t) => {
    playing = false;
    currentTime = clamp(Number(t) || 0, 0, recipe ? dur() : 0);
    renderFrame(currentTime);
  };
  window.__fpInspect = (t) => {
    const ts = typeof t === 'number' ? t : currentTime;
    const shot = recipe ? activeShot(ts) : null;
    const info = recipe ? slideInfo(ts) : null;
    return {
      time_s: ts,
      duration_s: recipe ? dur() : 0,
      fps: recipe ? fpsOf() : 30,
      width: canvas.width,
      height: canvas.height,
      active_shot: shot,
      active_slide: info ? info.idx : null,
      slide_count: info ? info.count : null,
      shots: recipe ? shots().map(s => ({ id: s.id, start: s.start, end: s.end })) : [],
      layers: ['background', 'visual', 'caption', 'progress'],
      sfx_cues: recipe ? sfxCues(ts) : [],
      style_id: recipe ? (recipe.id || null) : null
    };
  };
  function tick(now) {
    const dt = (now - lastRaf) / 1000;
    lastRaf = now;
    if (playing && recipe) {
      currentTime += dt;
      if (currentTime >= dur()) currentTime = 0;
      renderFrame(currentTime);
      if (window.parent) {
        window.parent.postMessage({
          source: 'hf-preview', type: 'state', time: currentTime,
          duration: dur(), fps: fpsOf(), playing
        }, '*');
      }
    }
    requestAnimationFrame(tick);
  }
  window.addEventListener('message', (ev) => {
    const d = ev.data;
    if (!d || typeof d !== 'object') return;
    if (d.source === 'hf-parent' && d.type === 'control') {
      if (d.action === 'play') { playing = true; lastRaf = performance.now(); }
      if (d.action === 'pause') { playing = false; }
      if (d.action === 'seek') {
        currentTime = clamp(Number(d.time) || 0, 0, recipe ? dur() : 0);
        renderFrame(currentTime);
      }
    }
    if (d.source === 'fp-parent' && d.type === 'shots') {
      if (window.parent) {
        window.parent.postMessage({
          source: 'fp-live', type: 'shots',
          shots: recipe ? shots().map(s => ({ id: s.id, start: s.start, end: s.end })) : []
        }, '*');
      }
    }
    if (d.source === 'fp-parent' && d.type === 'inspect') {
      if (window.parent) {
        window.parent.postMessage({
          source: 'fp-live', type: 'inspect',
          info: window.__fpInspect ? window.__fpInspect() : {}
        }, '*');
      }
    }
  });
  function fallbackRecipe() {
    return {
      id: 'fallback', name: 'FxckStudio', layout: 'masthead', texture: 'vignette',
      caption_style: 'bold-highlight', motion: 'ease-out',
      width: 1080, height: 1920, fps: 30, duration_s: 10,
      palette: { bg: '#14161c', bg2: '#1c1f27', text: '#f5f5f7', accent: '#f5f5f7', muted: '#8e8e98' },
      typography: { font: '"Segoe UI", Inter, sans-serif', headline_weight: 900 },
      shots: [{
        id: 'main', start: 0, end: 10, kicker: 'FXCKSTUDIO',
        headline: ['YOUR VIDEO', 'GOES HERE'], sub: 'Direct this style recipe in style.json.',
        metric: '48', metric_label: 'CLEAN-ROOM STYLES'
      }]
    };
  }
  function boot() {
    Promise.all([
      loadJson('./style.json'),
      loadJson('./data/words.json'),
      loadJson('./data/fp-edits.json')
    ]).then(([r, w, e]) => {
      recipe = r || fallbackRecipe();
      words = Array.isArray(w) ? w : ((w && w.words) || []);
      if (e) edits = e;
      canvas.width = recipe.width || 1080;
      canvas.height = recipe.height || 1920;
      renderFrame(currentTime);
      requestAnimationFrame(tick);
      if (window.parent) {
        window.parent.postMessage({
          source: 'hf-preview', type: 'ready', time: currentTime,
          duration: dur(), fps: fpsOf(), playing: false
        }, '*');
      }
    });
  }
  window.FxEngine = { boot };
})();
"""

ORIGINAL_IDS = ["kinetic-short", "story-card", "diorama-3d", "docu-broll"]

STANDARD_STEPS = [
    {"id": "plan", "label": "Write hook & script"},
    {"id": "voice", "label": "Voice & word timing (data/words.json)"},
    {"id": "cues", "label": "Set shot timestamps & pacing"},
    {"id": "build", "label": "Build scenes (style.json recipe)"},
    {"id": "check", "label": "Inspect contact sheet over MCP"},
    {"id": "sound", "label": "Mix stems (audio_mix) & loudness"},
    {"id": "render", "label": "Render MP4 (png or jpeg draft)"},
    {"id": "qa", "label": "Pass studio_qa_audit gate"},
]

CAROUSEL_STEPS = [
    {"id": "plan", "label": "Outline slide-by-slide story"},
    {"id": "build", "label": "Write slides[] in style.json"},
    {"id": "check", "label": "Inspect every slide (preview_seek t=0..n)"},
    {"id": "export", "label": "Export slide PNGs (POST /api/carousel/export)"},
    {"id": "render", "label": "Render swipe video (optional)"},
    {"id": "qa", "label": "Pass studio_qa_audit gate"},
]


def pal(bg, bg2, text, accent, muted):
    return {"bg": bg, "bg2": bg2, "text": text, "accent": accent, "muted": muted}


def shots3(k1, h1, s1, m1, l1, k2, h2, s2, m2, l2, k3, h3, s3, m3, l3, extra=None):
    out = [
        {"id": "hook", "start": 0.0, "end": 3.4, "kicker": k1, "headline": h1, "sub": s1, "metric": m1, "metric_label": l1},
        {"id": "body", "start": 3.4, "end": 7.0, "kicker": k2, "headline": h2, "sub": s2, "metric": m2, "metric_label": l2},
        {"id": "close", "start": 7.0, "end": 10.0, "kicker": k3, "headline": h3, "sub": s3, "metric": m3, "metric_label": l3},
    ]
    if extra:
        for shot in out:
            if shot["id"] in extra:
                shot.update(extra[shot["id"]])
    return out


# Faceless generated styles (26) + the 4 originals = 30.
# id, name, layout, texture, caption, motion, palette, font, weight, blurb,
# shots(kicker,headline,sub,metric,label x3), extra recipe keys
FACELESS = [
    ("noir-comic", "Noir Comic", "masthead", "halftone", "comic-callout", "steps",
     pal("#101014", "#1b1b22", "#f2ede4", "#e8b93e", "#8e8e98"), '"Comic Sans MS", "Segoe UI", sans-serif', 900,
     "Hard-boiled noir comic: halftone dots, ink-yellow accents, speech-bubble captions.",
     shots3("CASE FILE 07", ["THE CITY", "NEVER SLEEPS"], "Rain, neon, and one loose thread.", "07", "CASE NO.",
            "THE SUSPECT", ["LIES IN", "PLAIN SIGHT"], "Every panel hides the next clue.", "0.32", "SCENE CUT",
            "THE VERDICT", ["TRUTH IN", "THE SHADOWS"], "Case closed when the frame proves it.", "PROOF", "EVIDENCE")),
    ("blueprint-tech", "Blueprint Tech", "terminal", "blueprint", "karaoke-bar", "ease-out",
     pal("#0b2a4a", "#103a63", "#dceeff", "#5ac8fa", "#7fb2d9"), '"Consolas", "Courier New", monospace', 700,
     "Engineering blueprint: drafted grids, cyan terminal type, measured callouts.",
     shots3("FIG. 01 — SCHEMATIC", ["DRAW IT", "LIKE AN ENGINEER"], "Tolerance first, decoration last.", "±0.1", "TOLERANCE",
            "FIG. 02 — LOAD PATH", ["EVERY LINE", "CARRIES WEIGHT"], "Structure is the story here.", "42 kN", "LOAD",
            "FIG. 03 — SIGN-OFF", ["BUILT TO", "SPECIFICATION"], "Stamped, measured, shipped.", "PASS", "INSPECTION")),
    ("vhs-mystery", "VHS Mystery", "masthead", "crt", "minimal-sub", "pulse",
     pal("#17131f", "#241a33", "#efe9ff", "#c77dff", "#9d8fb8"), '"Courier New", monospace', 700,
     "Found-tape VHS mystery: CRT scanlines, tracking glow, timestamp captions.",
     shots3("PLAY ▶ SP 0:00:00", ["DO NOT", "REWIND"], "Some tapes were never meant to be watched twice.", "1987", "TAPE DATE",
            "TRACKING...", ["THE FIGURE", "STAYS STILL"], "Freeze-frame the moment it moves.", "00:13", "TIMECODE",
            "EJECT", ["SOMEONE ELSE", "WATCHED THIS"], "The label is in your handwriting.", "END", "OF TAPE")),
    ("chalkboard-explainer", "Chalkboard Explainer", "editorial", "grain", "serif-fade", "ease-out",
     pal("#22301f", "#2d4029", "#f4f1e6", "#f2c14e", "#a9b39a"), 'Georgia, serif', 700,
     "Chalkboard lesson: green-board grain, chalk-yellow underlines, calm serif explanations.",
     shots3("LESSON 4 — TODAY", ["WHY THINGS", "FALL DOWN"], "Gravity is just a suggestion with good PR.", "9.8", "M/S²",
            "STEP TWO", ["FRICTION", "IS A TAX"], "Every system pays it. Plan for it.", "×0.9", "EFFICIENCY",
            "HOMEWORK", ["WRITE IT", "ONCE, CLEARLY"], "If you cannot explain it, you do not own it.", "A+", "GRADE")),
    ("brutalist-news", "Brutalist News", "masthead", "grid", "boxed-news", "steps",
     pal("#ece9e2", "#dbd7cc", "#141414", "#e03a2f", "#6b6b66"), '"Arial Black", Arial, sans-serif', 900,
     "Brutalist front page: off-white paper, black ink blocks, red breaking-news bars.",
     shots3("BREAKING", ["THE PRESS", "IS PRINTED"], "Extra! Extra! The facts are finally in.", "5¢", "COVER PRICE",
            "MARKETS", ["NUMBERS GO", "UP AND DOWN"], "Panic sells papers. Patience builds wealth.", "+2.4%", "INDEX",
            "WEATHER", ["CLEAR SKIES", "AHEAD"], "No spin. Just the forecast.", "72°", "TODAY")),
    ("financial-terminal", "Financial Terminal", "chart", "terminal", "karaoke-bar", "ease-out",
     pal("#0a0f0d", "#12201a", "#d8f3dc", "#2ee06f", "#6f8f7d"), '"Consolas", monospace', 700,
     "Trading-floor terminal: phosphor green on black, live-chart bars, ticker discipline.",
     shots3("AAPL · 1D", ["BUY THE", "DIP, STAT"], "Discipline beats drama every session.", "182.4", "LAST",
            "PORTFOLIO", ["RISK IS", "A NUMBER"], "Size the position, then hold your nerve.", "β 1.12", "EXPOSURE",
            "CLOSE", ["UP 2.4%", "ON THE DAY"], "Green closes forgive a lot of red mornings.", "+2.4%", "TODAY")),
    ("warm-parchment", "Warm Parchment", "editorial", "paper", "serif-fade", "ease-out",
     pal("#f3e9d2", "#e8d9b8", "#3d2c17", "#a15c2d", "#8a7355"), 'Georgia, "Times New Roman", serif', 600,
     "Handwritten parchment: warm paper grain, sepia ink, slow editorial fades.",
     shots3("CHAPTER ONE", ["IT BEGAN", "WITH A LETTER"], "Ink dried faster than the rumor spread.", "1849", "THE YEAR",
            "THE JOURNEY", ["SEVEN SEAS", "ONE MAP"], "Every harbor told a different story.", "7", "SEAS",
            "THE RETURN", ["HOME IS", "A HANDWRITING"], "Recognize it anywhere. Belong to it anyway.", " fin ", "FINIS")),
    ("crime-dossier", "Crime Dossier", "timeline", "grain", "boxed-news", "steps",
     pal("#191512", "#2a231c", "#f0e6d2", "#c8402a", "#9a8b74"), '"Courier New", monospace', 700,
     "Evidence dossier: case-photo grain, red string timeline, stamped verdicts.",
     shots3("EXHIBIT A", ["THE TRAIL", "GOES COLD"], "Paper remembers what people forget.", "A-17", "EXHIBIT",
            "TIMELINE", ["HOURS DO NOT", "LIE"], "Pin the hours. The story connects itself.", "03:12", "GAP",
            "CLOSING", ["CASE REMAINS", "OPEN"], "Some files close. This one waits.", "OPEN", "STATUS")),
    ("manga-halftone", "Manga Halftone", "masthead", "halftone", "word-pop", "pulse",
     pal("#fdf7ee", "#f3e6cf", "#161616", "#e63946", "#7a7264"), '"Arial Black", Arial, sans-serif', 900,
     "Manga page: screentone halftone, ink-black speed lines energy, red impact captions.",
     shots3("CHAPTER 12", ["POWER LEVEL", "OVERFLOWING"], "The panel cannot contain him anymore.", "9000+", "POWER",
            "NEXT PANEL", ["HE DODGES", "THE BLAST"], "Speed lines do the talking now.", "0.4s", "REACTION",
            "FINALE", ["ONE STRIKE", "ENOUGH"], "End the chapter. Start the legend.", "K.O.", "RESULT")),
    ("polaroid-memory", "Polaroid Memory", "quote", "grain", "serif-fade", "ease-out",
     pal("#efe7da", "#e2d5bf", "#4a3b2a", "#c97b4a", "#97836c"), 'Georgia, serif', 600,
     "Polaroid memory: faded warm instant-film tones, handwritten quote framing.",
     shots3("SUMMER '09", ["WE DIDN'T KNOW", "IT WAS GOLDEN"], "Shake the frame and it develops slower.", "36 EXP", "FILM",
            "THE DRIVE", ["ONE TANK", "THREE FRIENDS"], "Every song on the radio was ours.", "412 mi", "ROAD TRIP",
            "DEVELOPED", ["IT CAME OUT", "PERFECT"], "Faded edges make it truer, not less.", "KEEP", "THIS ONE")),
    ("dark-academia", "Dark Academia", "quote", "vignette", "serif-fade", "ease-out",
     pal("#16130f", "#241d15", "#e9dfc9", "#b08d57", "#8a7c63"), 'Georgia, "Times New Roman", serif', 600,
     "Dark academia: candlelit browns, brass rules, Latin-quiet serif declarations.",
     shots3("LECTURE IX", ["KNOWLEDGE IS", "A QUIET POWER"], "Read slowly. Argue softly. Win completely.", "IX", "LECTURE",
            "THE LIBRARY", ["SHELVES OF", "UNFINISHED THOUGHTS"], "Every margin note is a conversation.", "1200", "VOLUMES",
            "THE THESIS", ["DEFEND IT", "IN LATIN, IF NEEDED"], "Quod erat demonstrandum. Class dismissed.", "Q.E.D.", "CONCLUSION")),
    ("split-debate", "Split Debate", "split", "grid", "bold-highlight", "ease-out",
     pal("#101116", "#1b1c24", "#f5f5f7", "#5ac8fa", "#8e8e98"), '"Segoe UI", Impact, sans-serif', 900,
     "Split-screen debate: thesis versus antithesis, big stat panel against the argument.",
     shots3("ROUND ONE", ["THE CLAIM", "IS SIMPLE"], "State it plainly. Then defend every word.", "78%", "AGREE",
            "REBUTTAL", ["THE NUMBERS", "DISAGREE"], "Feelings lose to denominators every time.", "22%", "REMAIN",
            "VERDICT", ["SPLIT", "DECISION"], "The audience picks a side at the end.", "TIE", "AT CLOSE")),
    ("data-bar-race", "Data Bar Race", "chart", "grid", "bold-highlight", "ease-out",
     pal("#0d1117", "#161b24", "#e6edf3", "#58a6ff", "#7d8590"), '"Segoe UI", sans-serif', 800,
     "Animated bar race: quarters surge up the chart while the narration calls the laps.",
     shots3("SEASON TOTALS", ["WHO TAKES", "THE LEAD?"], "Five contenders, one chasing pack.", "Q4", "FINAL",
            "THE SURGE", ["LATE POINTS", "CHANGE EVERYTHING"], "Momentum is a statistic too.", "+18", "RUN",
            "PHOTO FINISH", ["DECIDED BY", "0.04 SECONDS"], "The chart remembers what fans argue about.", "0.04s", "MARGIN"),
     {"hook": {"bars": [0.4, 0.7, 0.55, 0.9, 0.62]}, "body": {"bars": [0.75, 0.5, 0.95, 0.6, 0.85]}, "close": {"bars": [0.92, 0.88, 0.7, 1.0, 0.9]}}),
    ("timeline-chronicle", "Timeline Chronicle", "timeline", "paper", "bold-highlight", "ease-out",
     pal("#f0ead9", "#e3dac2", "#2e2a1e", "#b4552d", "#8a7f63"), 'Georgia, serif', 700,
     "Chronicle timeline: archival paper, era markers marching across the frame.",
     shots3("YEAR 1200", ["THE CHRONICLE", "BEGINS"], "Monks wrote it down so we would not forget.", "1200", "YEAR",
            "YEAR 1450", ["PRINT CHANGES", "EVERYTHING"], "Ideas learned to travel faster than armies.", "1450", "YEAR",
            "TODAY", ["YOU ARE", "READING HISTORY"], "Every scroll adds a line. Yours is next.", "NOW", "YEAR")),
    ("space-telemetry", "Space Telemetry", "terminal", "grid", "karaoke-bar", "linear",
     pal("#05070d", "#0b1220", "#cfe6ff", "#ffb454", "#5f7ba6"), '"Consolas", monospace', 700,
     "Mission telemetry: orbital grid, amber downlink type, countdown discipline.",
     shots3("T-MINUS 00:10", ["ALL SYSTEMS", "GO FOR LAUNCH"], "Telemetry is green across the board.", "T-10s", "COUNTDOWN",
            "MECO", ["MAIN ENGINE", "CUTOFF CONFIRMED"], "The numbers never blink first.", "2.1 MN", "THRUST",
            "ORBIT", ["INSERTION", "NOMINAL"], "Silence, then cheering in mission control.", "LEO", "ORBIT")),
    ("retro-arcade", "Retro Arcade", "masthead", "crt", "word-pop", "steps",
     pal("#12002e", "#22034d", "#ffe9ff", "#ff2e88", "#8e5bb5"), '"Segoe UI", Impact, sans-serif', 900,
     "Retro arcade cabinet: CRT glow, hot-pink pixel energy, insert-coin urgency.",
     shots3("INSERT COIN", ["HIGH SCORE", "OR GO HOME"], "One credit. No continues. Full send.", "1UP", "PLAYER",
            "LEVEL 2", ["SPEED IS", "THE DIFFICULTY"], "The ghosts learned your pattern.", "LV.2", "SPEED UP",
            "GAME OVER", ["NEW RECORD", "ENTER NAME"], "Three letters. Make them count.", "AAA", "INITIALS")),
    ("luxury-editorial", "Luxury Editorial", "editorial", "vignette", "serif-fade", "ease-out",
     pal("#111111", "#1e1c18", "#f3ead8", "#c9a86a", "#8f8672"), 'Georgia, "Times New Roman", serif', 600,
     "Luxury editorial: near-black pages, brass accents, couture serif restraint.",
     shots3("AUTUMN EDIT", ["ELEGANCE IS", "REFUSAL"], "Of noise. Of hurry. Of enough.", "N°5", "ISSUE",
            "THE COLLECTION", ["CRAFT YOU", "CAN FEEL"], "Seams, drape, and patience in every stitch.", "48h", "HANDWORK",
            "RUNWAY", ["LESS, BUT", "BETTER"], "The season ends. The standard stays.", "FIN", "SHOW")),
    ("glitch-signal", "Glitch Signal", "masthead", "crt", "word-pop", "pulse",
     pal("#0a0a0c", "#16161c", "#f5f5f7", "#3ddc97", "#6e6e7a"), '"Consolas", monospace', 800,
     "Glitch broadcast: broken-signal CRT texture, electric-green word pops.",
     shots3("SIGNAL LOST", ["PLEASE STAND", "BY"], "Interference is telling its own story tonight.", "404", "ERROR",
            "SIGNAL FOUND", ["THE PICTURE", "RETURNS"], "Half a frame is still a frame.", "60%", "SYNC",
            "BROADCAST", ["YOU ARE", "BACK LIVE"], "Stay tuned. It gets louder from here.", "LIVE", "ON AIR")),
    ("clean-whiteboard", "Clean Whiteboard", "editorial", "grid", "minimal-sub", "ease-out",
     pal("#f7f8f7", "#eef1ee", "#1d2521", "#1f7a5c", "#748078"), '"Segoe UI", sans-serif', 700,
     "Clean whiteboard: bright planning grid, marker-green notes, zero clutter.",
     shots3("TODAY'S PLAN", ["ONE GOAL", "THREE STEPS"], "Write it down or it did not happen.", "3", "STEPS",
            "STEP ONE", ["START BEFORE", "YOU FEEL READY"], "Momentum beats preparation theater.", "10m", "TODAY",
            "REVIEW", ["CROSS IT OFF", "IN GREEN"], "Checked boxes compound into confidence.", "DONE", "BY 6PM")),
    ("clay-cards", "Clay Cards", "masthead", "grain", "word-pop", "pulse",
     pal("#f6e8da", "#ecd9c3", "#4a3220", "#e07a5f", "#a08064"), '"Segoe UI", sans-serif', 800,
     "Soft clay cards: warm matte tones, chunky rounded type energy, friendly pops.",
     shots3("MAKE SOMETHING", ["SOFT", "AND HONEST"], "Clay remembers every thumbprint.", "100%", "HANDMADE",
            "SHAPE IT", ["ROUND EDGES", "KIND HANDS"], "No sharp corners in this workshop.", "RND", "FINISH",
            "BAKE DAY", ["GENTLE HEAT", "REAL PATIENCE"], "Warm, matte, and ready to hold.", "180°", "OVEN")),
    ("magazine-cover", "Magazine Cover", "masthead", "halftone", "boxed-news", "steps",
     pal("#f4f1ea", "#e6e0d2", "#16130e", "#d90429", "#7d7663"), '"Arial Black", Arial, sans-serif', 900,
     "Newsstand cover: cover-lines energy, masthead confidence, barcode modernity.",
     shots3("ISSUE 128", ["THE IDEA", "ISSUE"], "One hundred pages of people who shipped.", "128", "PAGES",
            "COVER STORY", ["BUILT, NOT", "BORN"], "Talent is a practice with a deadline.", "EXCL.", "STORY",
            "OUT NOW", ["GET YOUR", "COPY"], "Read it before everyone quotes it.", "NOW", "ON SALE")),
    ("cinematic-letterbox", "Cinematic Letterbox", "masthead", "cinematic", "minimal-sub", "ease-out",
     pal("#0b0b0d", "#151518", "#f5f0e6", "#d8c49a", "#8e8e98"), 'Georgia, serif', 600,
     "Cinematic letterbox: black bars, filmic contrast, quiet subtitles, patient pacing.",
     shots3("SCENE 01", ["SOME STORIES", "WHISPER"], "The loudest moment is the held breath.", "2.39:1", "ASPECT",
            "SCENE 07", ["LIGHT FINDS", "THE FACE"], "Everything else falls out of frame.", "f/1.8", "LENS",
            "SCENE 12", ["ROLL", "CREDITS"], "Hold the shot. Let it land.", "CUT", "PRINT")),
    ("minimal-keynote", "Minimal Keynote", "editorial", "none", "minimal-sub", "ease-out",
     pal("#101012", "#1a1a1e", "#f5f5f7", "#f5f5f7", "#8e8e98"), '"Segoe UI", Light, sans-serif', 300,
     "Minimal keynote: vast negative space, one idea per frame, white-on-charcoal calm.",
     shots3("HELLO", ["SIMPLE", "BY DESIGN"], "Remove everything until it breaks. Then add back one thing.", "1", "IDEA",
            "FOCUS", ["FEWER WORDS", "MORE MEANING"], "Silence is a design material too.", "0", "CLUTTER",
            "THANKS", ["GO BUILD", "YOUR THING"], "The deck ends. The work begins.", "↑", "NEXT")),
    ("pastel-pop", "Pastel Pop", "masthead", "halftone", "comic-callout", "pulse",
     pal("#fff3f8", "#ffe0ee", "#5b2a4a", "#ff5d8f", "#b58aa5"), '"Segoe UI", sans-serif', 900,
     "Pastel pop: candy halftone, bubblegum type, unapologetic joy.",
     shots3("POP!", ["SPRINKLES", "EVERYWHERE"], "Serious is a flavor. This is not that flavor.", "★", "MOOD",
            "SO SWEET", ["SUGAR HIGH", "GUARANTEED"], "Warning: may cause smiling.", "100%", "SWEET",
            "ENCORE", ["ONE MORE", "SCOOP"], "Save room. There is always room.", "YUM", "VERDICT")),
    ("courtroom-sketch", "Courtroom Sketch", "timeline", "paper", "boxed-news", "steps",
     pal("#efe9dc", "#e0d5bd", "#2b2620", "#8c2f22", "#8a7c63"), 'Georgia, serif', 700,
     "Courtroom sketch: pencil-paper tones, testimony timeline, sketched verdicts.",
     shots3("THE COURT CALLS", ["ORDER IN", "THE COURT"], "All rise for the evidence.", "CASE 41", "DOCKET",
            "TESTIMONY", ["UNDER OATH", "THE WHOLE TRUTH"], "The sketch artist heard every word.", "SWORN", "IN",
            "VERDICT", ["THE JURY", "HAS DECIDED"], "Pencils down. History is written.", "GUILTY", "VERDICT")),
    ("lamplit-ink", "Lamplit Ink", "quote", "vignette", "serif-fade", "ease-out",
     pal("#171208", "#241a0d", "#f3e6c8", "#e0a83e", "#9a855e"), 'Georgia, serif', 600,
     "Lamplit ink: amber-dark study tones, fountain-pen serifs, midnight chapters.",
     shots3("MIDNIGHT OIL", ["WRITE UNTIL", "THE LAMP COOLS"], "Good sentences are shy. Wait for them.", "23:47", "TIME",
            "INK & PAPER", ["OLD TOOLS", "TRUE LINES"], "The nib knows things the keyboard forgot.", "FINE", "NIB",
            "LAST PAGE", ["FINISH THE", "CHAPTER TONIGHT"], "Sleep is also an editor. Respect it.", "FIN", "PAGE")),
]

# Carousel styles (12): 1080x1350, 6 slides each.
# id, name, layout, texture, caption, palette, font, weight, blurb, hook, slide titles
CAROUSEL = [
    ("carousel-clean-swipe", "Carousel Clean Swipe", "slides", "none", "minimal-sub",
     pal("#f5f5f7", "#e9e9ee", "#14161c", "#14161c", "#8e8e98"), '"Segoe UI", sans-serif', 800,
     "Clean swipe deck: white slides, black ink type, one idea per card.",
     "SWIPE FOR THE GOOD STUFF",
     ["Stop scrolling. Start reading.", "One idea per slide. Always.", "Big type, zero decoration.", "Read time: 30 seconds.", "Save this for later.", "Follow for part two."]),
    ("carousel-editorial-thread", "Carousel Editorial Thread", "slides", "paper", "serif-fade",
     pal("#f3ecdd", "#e7dbc3", "#33291a", "#a15c2d", "#8a7355"), 'Georgia, serif', 700,
     "Editorial thread: newspaper column slides that read like a Sunday essay.",
     "A THREAD WORTH FINISHING",
     ["The short version is a lie.", "Here is the whole story.", "Chapter one: the setup.", "Chapter two: the turn.", "What nobody told you.", "The essay ends. Argue below."]),
    ("carousel-dark-data", "Carousel Dark Data", "slides", "grid", "karaoke-bar",
     pal("#0d1117", "#161b24", "#e6edf3", "#58a6ff", "#7d8590"), '"Segoe UI", sans-serif', 800,
     "Dark data deck: midnight slides, glowing numbers, chart-first storytelling.",
     "THE NUMBERS, HONESTLY",
     ["Revenue is not vanity. Profit is.", "Growth: plus 42 percent.", "Churn fell off a cliff. Good.", "Cohorts tell the truth.", "Unit economics, slide six.", "Screenshot this slide."]),
    ("carousel-bold-hooks", "Carousel Bold Hooks", "slides", "halftone", "word-pop",
     pal("#161616", "#232323", "#ffffff", "#ffd60a", "#9a9a9a"), '"Arial Black", Arial, sans-serif', 900,
     "Bold hooks: black pages, hazard-yellow type, stop-the-thumb headlines.",
     "YOU WILL NOT SCROLL PAST THIS",
     ["Hook hard or go home.", "Curiosity gap: opened.", "Payoff lands on slide three.", "No fluff survives editing.", "The save-worthy slide.", "Hook again tomorrow."]),
    ("carousel-paper-notes", "Carousel Paper Notes", "slides", "paper", "serif-fade",
     pal("#fbf6ea", "#f1e8d2", "#3d3320", "#7a5c2e", "#9a8a66"), '"Courier New", monospace', 700,
     "Paper notes: index-card slides, typewriter type, margins worth reading.",
     "NOTES FROM THE FIELD",
     ["Note one: begin ugly.", "Note two: cut twenty percent.", "Note three: read aloud.", "Note four: ship the draft.", "Note five: keep receipts.", "Note six: repeat weekly."]),
    ("carousel-blueprint-steps", "Carousel Blueprint Steps", "slides", "blueprint", "karaoke-bar",
     pal("#0b2a4a", "#103a63", "#dceeff", "#5ac8fa", "#7fb2d9"), '"Consolas", monospace', 700,
     "Blueprint steps: drafted slide plans, measured instructions, pass inspection.",
     "BUILD IT STEP BY STEP",
     ["Step 0: measure twice.", "Step 1: cut once.", "Step 2: assemble dry-fit.", "Step 3: torque to spec.", "Step 4: inspect every joint.", "Step 5: sign the drawing."]),
    ("carousel-compare-ab", "Carousel Compare A/B", "slides", "grain", "bold-highlight",
     pal("#14161c", "#1f222b", "#f5f5f7", "#ff5d5d", "#8e8e98"), '"Segoe UI", sans-serif', 800,
     "Compare A/B deck: version versus version, verdict on the final slide.",
     "A VERSUS B, SETTLED",
     ["Version A looks safer.", "Version B feels faster.", "But feel is not data.", "Test A on 500 users.", "B wins by eleven points.", "Ship B. Retire A gracefully."]),
    ("carousel-storybook", "Carousel Storybook", "slides", "grain", "serif-fade",
     pal("#f6e8da", "#ecd9c3", "#4a3220", "#e07a5f", "#a08064"), 'Georgia, serif', 700,
     "Storybook deck: warm clay pages, bedtime-arc slides, gentle morals.",
     "ONCE UPON A FEED",
     ["Once there was a tiny studio.", "It made one video a month.", "Then it learned to swipe.", "Each slide a small door.", "The algorithm knocked back.", "And they all posted happily."]),
    ("carousel-checklist", "Carousel Checklist", "slides", "grid", "bold-highlight",
     pal("#f7f8f7", "#eef1ee", "#1d2521", "#1f7a5c", "#748078"), '"Segoe UI", sans-serif', 700,
     "Checklist deck: tick-box slides, launch-day order, done means done.",
     "THE LAUNCH CHECKLIST",
     ["☐ Domain connected.", "☐ Landing page live.", "☐ Analytics verified.", "☐ Email sequence armed.", "☐ Support macro written.", "☑ Ship it."]),
    ("carousel-quote-mag", "Carousel Quote Mag", "slides", "vignette", "serif-fade",
     pal("#111111", "#1e1c18", "#f3ead8", "#c9a86a", "#8f8672"), 'Georgia, serif', 600,
     "Quote magazine: framed aphorisms, luxury restraint, shareable one-liners.",
     "LINES WORTH KEEPING",
     ["“Taste is a reporting skill.”", "“Ship small. Learn loud.”", "“Attention is rent. Pay it.”", "“Done is a design decision.”", "“Boring works. Repeat it.”", "“Now go prove one line.”"]),
    ("carousel-tech-deck", "Carousel Tech Deck", "slides", "terminal", "karaoke-bar",
     pal("#05070d", "#0b1220", "#cfe6ff", "#3ddc97", "#5f7ba6"), '"Consolas", monospace', 700,
     "Tech deck: terminal slides, deploy logs as narrative, green checks.",
     "DEPLOY NOTES, VERBATIM",
     ["$ git push — green.", "$ tests pass: 212 / 212.", "$ latency down 38 percent.", "$ cache hit ratio: 0.94.", "$ rollback plan: tested.", "$ ship it. Again."]),
    ("carousel-case-study", "Carousel Case Study", "slides", "paper", "boxed-news",
     pal("#ece9e2", "#dbd7cc", "#141414", "#b4552d", "#6b6b66"), 'Georgia, serif', 700,
     "Case study deck: problem, intervention, evidence — in swipe order.",
     "FROM PROBLEM TO PROOF",
     ["The problem, measured.", "Baseline: six weeks of data.", "The intervention, exactly.", "Week two: signal appears.", "Week six: verdict lands.", "Appendix: raw numbers."]),
]

# AI Editor styles (6): caption/framing overlays for generated or imported video.
EDITOR = [
    ("editor-clean-subs", "Editor Clean Subs", "lower-third", "vignette", "minimal-sub", "ease-out",
     pal("#101014", "#1b1b22", "#f5f5f7", "#f5f5f7", "#8e8e98"), '"Segoe UI", sans-serif', 700,
     "Clean subtitles: quiet lower-third captions that never fight the picture.",
     shots3("CAPTIONS ON", ["READABLE AT", "A GLANCE"], "Large enough for the back row of a phone.", "100%", "LEGIBLE",
            "SAFE ZONE", ["CLEAR OF", "PLATFORM UI"], "Under every overlay. Over every shrug.", "✓", "SAFE",
            "DONE", ["QUIET", "CONFIDENCE"], "The words serve the video. Always.", "ON", "SUBS")),
    ("editor-bold-pop", "Editor Bold Pop", "masthead", "grid", "word-pop", "pulse",
     pal("#0d0d10", "#17171c", "#f5f5f7", "#ffd60a", "#8e8e98"), '"Segoe UI", Impact, sans-serif', 900,
     "Bold pop captions: every spoken word lands big, yellow, and impossible to miss.",
     shots3("WORD BY WORD", ["SPEAK IT", "BIG"], "Every syllable gets its own entrance.", "POP!", "STYLE",
            "EMPHASIS", ["THE KEY WORD", "GOES YELLOW"], "Eyes track the voice, not the noise.", "100%", "SYNC",
            "HOOKED", ["TOO LOUD", "TO IGNORE"], "Captions doing the thumbnail's job.", "LOUD", "AND CLEAR")),
    ("editor-kinetic-hook", "Editor Kinetic Hook", "masthead", "cinematic", "bold-highlight", "ease-out",
     pal("#0b0b0d", "#151518", "#f5f5f7", "#ff5d5d", "#8e8e98"), '"Segoe UI", sans-serif', 900,
     "Kinetic hook editor: three-second cold opens with highlighted spoken hooks.",
     shots3("FIRST 3 SECONDS", ["STOP SCROLLING", "IN 3 SECONDS"], "The hook is a promise. Keep it fast.", "3s", "HOOK",
            "THE TURN", ["NOW THE", "STORY PAYS OFF"], "Middle clips prove the opening was honest.", "MID", "PAYOFF",
            "THE LOOP", ["ENDS WHERE", "IT BEGAN"], "Seamless loops rewatch themselves.", "↺", "LOOP")),
    ("editor-docu-lower-third", "Editor Docu Lower-Third", "lower-third", "cinematic", "boxed-news", "ease-out",
     pal("#12100d", "#1d1912", "#f0e6d2", "#c9a86a", "#9a8b74"), 'Georgia, serif', 600,
     "Documentary lower-thirds: name bars and boxed-news captions with gravitas.",
     shots3("DR. ARCHIVE SAYS", ["THE RECORDS", "ARE CLEAR"], "Documents over drama, every time.", "EST.90", "ARCHIVE",
            "EVIDENCE", ["DATED, SIGNED", "AND FILED"], "Provenance is the whole point.", "EXH.1", "PRIMARY",
            "CONCLUSION", ["THE FOOTAGE", "AGREES"], "B-roll plus receipts equals trust.", "✓", "SOURCED")),
    ("editor-minimal-serif", "Editor Minimal Serif", "editorial", "grain", "serif-fade", "ease-out",
     pal("#17130e", "#241c12", "#f3e6c8", "#d8b26a", "#9a855e"), 'Georgia, "Times New Roman", serif', 600,
     "Minimal serif editor: whisper-quiet captions for essays, interviews, and films.",
     shots3("A QUIET FILM", ["WORDS AT", "WHISPER VOLUME"], "Some videos ask to be read, not shouted.", "SOFT", "TONE",
            "THE INTERVIEW", ["HE PAUSED", "BEFORE ANSWERING"], "The pause is part of the transcript.", "…", "PAUSE",
            "CREDITS", ["FIN", "— E —"], "Let the last line breathe before fading.", "FIN", "END")),
    ("editor-split-headline", "Editor Split Headline", "split", "grid", "bold-highlight", "ease-out",
     pal("#101116", "#1b1c24", "#f5f5f7", "#5ac8fa", "#8e8e98"), '"Segoe UI", Impact, sans-serif', 900,
     "Split headline editor: stat panel versus spoken headline, side by side.",
     shots3("THE STAT", ["85% WATCH", "WITH SOUND OFF"], "Proof the captions are the product.", "85%", "MUTED",
            "THE HEADLINE", ["SAYS IT", "OUT LOUD"], "Motion makes mute viewers lean in.", "1ST", "RESULT",
            "THE FIX", ["CAPTIONS", "EVERYWHERE"], "No viewer left reading lips.", "100%", "COVERAGE")),
]

SCENE_BOOTSTRAP = """(() => { const boot = () => { if (window.FxEngine) window.FxEngine.boot(); }; if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot); else boot(); })();
"""

SKILLS = {
    "viral-short-workflow": """# Viral Short Workflow (MCP Skill)

End-to-end FxckStudio workflow for any connecting AI.

## Steps
1. Call `memory_read` first — persistent user rules outrank your defaults.
2. Call `studio_start_short` with the idea (and category/aspect when known) WITHOUT a style. The studio opens its style picker; confirm the user's pick by calling again with `preferred_style`.
3. Read the returned `skill_md` + `memory_rules`, then `studio_get_step_guide`.
4. Write the script (see `script-writer` skill), generate voice with `voice_generate` (`update_duration: true` when the narration defines the length), mix with `audio_mix` at -15 LUFS.
5. Inspect before you render: `preview_contact_sheet`, then `preview_seek` on any suspicious frame. Check `preview_get_annotations` if the user circled something.
6. Render with `studio_render`, audit with `studio_qa_audit`, and only call it done when QA passes.
""",
    "style-director": """# Style Director (MCP Skill)

Choose and tune styles from the 48-style library.

## Rules
- Browse with `studio_list_styles` (30 faceless, 12 carousel, 6 ai-editor) or the Styles page.
- Faceless = narration-driven 9:16 graphics. Carousel = 1080x1350 multi-slide decks (export PNGs via the studio carousel export). AI Editor = caption/framing overlays for footage-led videos.
- Never blindly reuse `demo-short`: always start via `studio_start_short` so the user confirms the look.
- Tune per project: palette/texture/layout/caption_style live in the project's `style.json` recipe (generated styles) or `scene.js` (flagship styles). Honor `data/fp-edits.json` layer overrides.
- To clone a look you love, use `style_clone_from_video` (1-5 reference MP4s) instead of guessing hex codes.
""",
    "script-writer": """# Script Writer (MCP Skill)

Write hook-first scripts with FxckStudio archetypes.

## Archetypes (script_list_archetypes)
- Explainer: hook -> plain beats -> payoff. Best default for facts and how-tos.
- Story Arc: cold open -> rising tension -> twist -> emotional landing.
- Blunt Take: one strong opinion, no hedging, memorable closer.
- Tier List: ranked moments, worst to best, with reasons.
- Docu Mystery: evidence-board narration — clue, question, reveal.
- Long Format: chaptered deep dive for 3-10 minute videos.

## Rules
- First spoken line = the hook. No throat-clearing ("today we will...").
- 70-100 words for a 30-45s Short. Short sentences. One idea per breath.
- Check `memory/script-styles.json` custom styles — learned creator voices outrank built-ins.
- Write for the ear: mouthfeel first, then let captions do the typography.
""",
    "circle-note-fixer": """# Circle-Note Fixer (MCP Skill)

Fix exactly what the user circled — nothing more.

## Workflow
1. When the user says they circled something, call `preview_get_annotations` (includes timestamp, normalized position, note, layer hint).
2. `preview_seek` to the circled timestamp and LOOK at the frame before changing anything.
3. Make the smallest correct fix (prefer `preview_apply_edit` layer overrides or a surgical `project_patch`).
4. Verify with a fresh `preview_seek` capture and describe what changed.
5. Never clear annotations unless the user asks (`preview_get_annotations` with `clear: true`). Undo is one Ctrl+Z away in the studio (`btn-undo` / undo history).
""",
    "carousel-builder": """# Carousel Builder (MCP Skill)

Build 1080x1350 (4:5) multi-slide decks, one idea per slide.

## Workflow
1. `studio_start_short` with `category: "carousel"` (or a chosen carousel style id).
2. Outline: hook slide, one beat per slide, save-worthy closer. 5-7 slides is the sweet spot.
3. Write `slides[]` in the project's `style.json` (headline + body per slide); slide N renders at t = N-1 seconds.
4. Inspect every slide with `preview_seek` at t = 0, 1, 2, ... before export.
5. Export slide PNGs with the studio carousel export (`POST /api/carousel/export` in Pro/desktop), or render the swipe video with `studio_render`.
""",
    "style-cloner": """# Style Cloner (MCP Skill)

Reverse-engineer a reference video into a reusable style.

## Workflow
1. Collect 1-5 local MP4 paths (the user's own references or their exports).
2. Call `style_clone_from_video` with a display `name` and `video_paths`. FxckStudio measures geometry/fps with ffprobe, pacing with ffmpeg scene-cut detection (threshold 0.32), and palette/brightness from mid-frames.
3. The clone lands at `styles/custom-<slug>/` with a measured `style.json` recipe and immediately appears in `studio_list_styles` and the Styles page.
4. Direct the copy in `template/style.json` (shots, palette, texture, caption style), inspect with `preview_seek`, then render.
""",
}

MEMORY_DEFAULT_RULES = [
    "Keep captions large, bold, and inside the safe zone.",
    "Show real progress in the studio UI; never fake a save or a render.",
]


def write_json(path, obj):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(obj, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def index_html(title, width, height):
    return (
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"UTF-8\" />\n"
        "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\" />\n"
        f"<title>{title}</title>\n"
        "<style>html,body{margin:0;padding:0;width:100%;height:100%;overflow:hidden;background:#0c0c0e}"
        "canvas{width:100%;height:100%;display:block;object-fit:contain}</style>\n"
        "</head>\n<body>\n"
        f"<canvas id=\"stage\" width=\"{width}\" height=\"{height}\"></canvas>\n"
        "<script src=\"./engine.js\"></script>\n"
        "<script src=\"./scene.js\"></script>\n"
        "</body>\n</html>\n"
    )


def skill_md(style_id, name, category, layout, texture, caption):
    return (
        f"# {name} — MCP Directing Guide\n\n"
        f"Style `{style_id}` ({category}). Layout `{layout}`, texture `{texture}`, "
        f"caption style `{caption}`. The look is driven by `template/style.json` "
        f"through the shared engine in `engine.js`.\n\n"
        "## Rules\n"
        "1. Every frame is deterministic from `time_s` (`window.__fpSeek(t)`). No `Date.now()`, no randomness.\n"
        "2. Keep text inside the safe zone so platform UI never clips it.\n"
        "3. Expose `window.__fpSeek(t)` / `window.__fpInspect(t)` (engine-provided) and honor "
        "`hf-parent` / `fp-parent` preview messages.\n"
        "4. Read `data/words.json` for word-synced captions and `data/fp-edits.json` for layer overrides "
        "(`background`, `visual`, `caption`, `progress`).\n"
        "5. Tune palette, texture, layout, motion, and shot copy in `style.json`; inspect with "
        "`preview_seek` over MCP before rendering.\n"
    )


def make_style(style_id, name, category, layout, texture, caption, motion, palette,
               font, weight, blurb, width, height, duration, steps, recipe_extra):
    style_dir = STYLES / style_id
    if style_dir.exists():
        print(f"skip existing {style_id}")
        return None
    template = style_dir / "template"
    template.mkdir(parents=True, exist_ok=True)
    (template / "data").mkdir(parents=True, exist_ok=True)

    recipe = {
        "id": style_id,
        "name": name,
        "layout": layout,
        "texture": texture,
        "caption_style": caption,
        "motion": motion,
        "width": width,
        "height": height,
        "fps": 30,
        "duration_s": duration,
        "palette": palette,
        "typography": {"font": font, "headline_weight": weight},
    }
    recipe.update(recipe_extra)

    kit = {
        "id": style_id,
        "name": name,
        "version": "1.0.0",
        "blurb": blurb,
        "formats": ["carousel"] if category == "carousel" else ["short"],
        "width": width,
        "height": height,
        "fps": 30,
        "duration_s": duration,
        "category": category,
        "steps": steps,
    }
    write_json(style_dir / "kit.json", kit)
    write_json(template / "style.json", recipe)
    (style_dir / "SKILL.md").write_text(
        skill_md(style_id, name, category, layout, texture, caption), encoding="utf-8")
    (template / "index.html").write_text(index_html(name, width, height), encoding="utf-8")
    (template / "scene.js").write_text(SCENE_BOOTSTRAP, encoding="utf-8")
    (template / "engine.js").write_text(RUNTIME_JS, encoding="utf-8")
    write_json(template / "data" / "fp-edits.json", {"colors": {}, "layers": {}})
    (template / "data" / "words.json").write_text("[]\n", encoding="utf-8")
    print(f"created {style_id} ({category})")
    return kit


def patch_originals():
    for style_id in ORIGINAL_IDS:
        kit_path = STYLES / style_id / "kit.json"
        if not kit_path.is_file():
            print(f"WARNING: flagship style missing: {style_id}")
            continue
        kit = json.loads(kit_path.read_text(encoding="utf-8"))
        kit["category"] = "faceless"
        write_json(kit_path, kit)
        print(f"patched category=faceless into {style_id}/kit.json")


def write_skills_and_memory():
    skills_dir = ROOT / "skills"
    for name, body in SKILLS.items():
        target = skills_dir / name / "SKILL.md"
        target.parent.mkdir(parents=True, exist_ok=True)
        if not target.exists():
            target.write_text(body, encoding="utf-8")
            print(f"created skills/{name}/SKILL.md")
    memory_dir = ROOT / "memory"
    memory_dir.mkdir(parents=True, exist_ok=True)
    rules_path = memory_dir / "rules.json"
    if not rules_path.exists():
        write_json(rules_path, {"rules": MEMORY_DEFAULT_RULES})
        print("created memory/rules.json defaults")
    styles_path = memory_dir / "script-styles.json"
    if not styles_path.exists():
        write_json(styles_path, {"styles": []})
        print("created memory/script-styles.json")


def main():
    ENGINE_DIR.mkdir(parents=True, exist_ok=True)
    (ENGINE_DIR / "runtime.js").write_text(RUNTIME_JS, encoding="utf-8")
    print(f"wrote styles/_engine/runtime.js ({len(RUNTIME_JS)} bytes)")

    created = []
    for entry in FACELESS:
        (sid, name, layout, texture, caption, motion, palette, font, weight, blurb, shots) = entry[:11]
        extra = {"shots": shots, "sfx_cue_s": 1.5}
        if len(entry) > 11:
            extra.update(entry[11])
        if sid == "cinematic-letterbox":
            extra["letterbox"] = True
        kit = make_style(sid, name, "faceless", layout, texture, caption, motion, palette,
                         font, weight, blurb, 1080, 1920, 10.0, STANDARD_STEPS, extra)
        if kit:
            created.append(kit)

    for (sid, name, layout, texture, caption, palette, font, weight, blurb, hook, titles) in CAROUSEL:
        slides = []
        for i, title in enumerate(titles):
            slides.append({
                "kicker": hook,
                "headline": title,
                "body": f"Slide {i + 1} of {len(titles)}. One idea, stated plainly. "
                        "Rewrite this body line in style.json for your deck.",
            })
        extra = {"slides": slides, "sfx_cue_s": 1.0}
        kit = make_style(sid, name, "carousel", layout, texture, caption, "ease-out", palette,
                         font, weight, blurb, 1080, 1350, float(len(titles)), CAROUSEL_STEPS, extra)
        if kit:
            created.append(kit)

    for (sid, name, layout, texture, caption, motion, palette, font, weight, blurb, shots) in EDITOR:
        extra = {"shots": shots, "sfx_cue_s": 2.0}
        kit = make_style(sid, name, "ai-editor", layout, texture, caption, motion, palette,
                         font, weight, blurb, 1080, 1920, 10.0, STANDARD_STEPS, extra)
        if kit:
            created.append(kit)

    patch_originals()
    write_skills_and_memory()

    # Catalog: every kit.json on disk (originals + generated), sorted.
    catalog = []
    for kit_path in sorted(STYLES.glob("*/kit.json")):
        try:
            catalog.append(json.loads(kit_path.read_text(encoding="utf-8")))
        except Exception as exc:  # noqa: BLE001 - report and continue
            print(f"WARNING: unreadable kit {kit_path}: {exc}")
    catalog.sort(key=lambda k: k.get("id", ""))
    write_json(ENGINE_DIR / "catalog.json", {
        "engine": "styles/_engine/runtime.js",
        "style_count": len(catalog),
        "styles": catalog,
    })
    counts = {}
    for kit in catalog:
        counts[kit.get("category", "faceless")] = counts.get(kit.get("category", "faceless"), 0) + 1
    print(f"catalog: {len(catalog)} styles {counts}")
    assert len(catalog) == 48, f"expected 48 styles, found {len(catalog)}: {[k.get('id') for k in catalog]}"
    assert counts.get("faceless") == 30, counts
    assert counts.get("carousel") == 12, counts
    assert counts.get("ai-editor") == 6, counts
    print("STYLE LIBRARY OK: 48 styles (30 faceless / 12 carousel / 6 ai-editor)")


if __name__ == "__main__":
    main()


