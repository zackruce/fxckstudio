(() => {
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
