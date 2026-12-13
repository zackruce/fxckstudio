(() => {
  const canvas = document.getElementById('stage');
  const ctx = canvas.getContext('2d');
  const W = 1080;
  const H = 1920;
  const FPS = 30;
  const DURATION = 12.0;

  // Documentary B-Roll: real imported plates from data/manifest.json,
  // each moved with a deterministic Ken Burns zoom/pan inside a crisp
  // comic-ink viewport frame. Until a plate is imported the shot draws
  // a rich editorial placeholder plate — fresh projects never go black.
  const DEFAULT_SHOTS = [
    {
      id: 'hook', start: 0.0, end: 3.0, kicker: 'THE EVIDENCE',
      headline: ['ONE HONEST', 'PLATE FIRST'], image: 'assets/plate1.png',
      panX: 44, panY: -22, zoomStart: 1.04, zoomEnd: 1.16, accent: '#38bdf8'
    },
    {
      id: 'detail', start: 3.0, end: 6.0, kicker: 'CLOSE-UP MATH',
      headline: ['THE DETAIL', 'BECOMES TRUTH'], image: 'assets/plate2.png',
      panX: -38, panY: 18, zoomStart: 1.1, zoomEnd: 1.24, accent: '#f59e0b'
    },
    {
      id: 'pan', start: 6.0, end: 9.0, kicker: 'SLOW PAN',
      headline: ['EVIDENCE INTO', 'PURE MOMENTUM'], image: 'assets/plate3.png',
      panX: 60, panY: 10, zoomStart: 1.02, zoomEnd: 1.12, accent: '#34d399'
    },
    {
      id: 'close', start: 9.0, end: 12.0, kicker: 'HOLD THE FRAME',
      headline: ['HOLD IT.', 'LET IT LAND.'], image: 'assets/plate4.png',
      panX: -24, panY: -30, zoomStart: 1.12, zoomEnd: 1.2, accent: '#fb7185'
    }
  ];
  let SHOTS = DEFAULT_SHOTS.slice();

  // Viewport frame geometry (safe Shorts zone).
  const FRAME_X = 60;
  const FRAME_Y = 250;
  const FRAME_W = 960;
  const FRAME_H = 1080;
  const INK = '#0b1220';

  // Deterministic clock & hf-parent / fp-parent protocol state.
  let currentTime = 0;
  let playing = false;
  let lastRaf = performance.now();

  let edits = { colors: {}, layers: {} };
  fetch('./data/fp-edits.json', { cache: 'no-store' })
    .then(r => r.ok ? r.json() : null)
    .then(d => { if (d) { edits = d; renderFrame(currentTime); } })
    .catch(() => {});

  // Word-level caption timing lives in data/words.json.
  let WORDS = [];
  fetch('./data/words.json', { cache: 'no-store' })
    .then(r => r.ok ? r.json() : null)
    .then(d => {
      const list = Array.isArray(d) ? d : (d && d.words);
      if (Array.isArray(list)) { WORDS = list; renderFrame(currentTime); }
    })
    .catch(() => {});

  // Visual plates live in data/manifest.json. Preload every plate;
  // each load/error re-renders so preview and renders stay exact.
  const plateImages = new Map();
  const loadedPlates = new Set();
  function plateSrc(image) {
    const s = String(image || '');
    if (!s) return '';
    if (s.startsWith('./') || s.startsWith('/') || s.startsWith('http')) return s;
    return './' + s;
  }
  function preloadPlates() {
    for (const shot of SHOTS) {
      const src = plateSrc(shot.image);
      if (!src || plateImages.has(src)) continue;
      const img = new Image();
      img.onload = () => { loadedPlates.add(src); renderFrame(currentTime); };
      img.onerror = () => { renderFrame(currentTime); };
      img.src = src;
      plateImages.set(src, img);
    }
  }
  fetch('./data/manifest.json', { cache: 'no-store' })
    .then(r => r.ok ? r.json() : null)
    .then(d => {
      const list = Array.isArray(d) ? d : (d && d.shots);
      if (Array.isArray(list) && list.length) {
        SHOTS = list.map(s => ({
          id: s.id || 'shot',
          start: Number(s.start) || 0,
          end: Number(s.end) || DURATION,
          kicker: s.kicker || '',
          headline: s.headline,
          image: s.image || '',
          panX: Number(s.panX) || 0,
          panY: Number(s.panY) || 0,
          zoomStart: Number(s.zoomStart) || 1.05,
          zoomEnd: Number(s.zoomEnd) || 1.15,
          accent: s.accent || '#38bdf8'
        }));
        preloadPlates();
      }
      renderFrame(currentTime);
    })
    .catch(() => {});
  preloadPlates();

  function mapColor(c) {
    return (edits.colors && edits.colors[c]) || c;
  }

  function withLayer(id, ox, oy, drawFn) {
    const l = (edits.layers && edits.layers[id]) || {};
    if (l.hide) return;
    ctx.save();
    ctx.globalAlpha *= (typeof l.opacity === 'number' ? l.opacity : 1.0);
    ctx.translate(ox + (l.dx || 0), oy + (l.dy || 0));
    const s = typeof l.scale === 'number' ? l.scale : 1.0;
    ctx.scale(s, s);
    ctx.translate(-ox, -oy);
    drawFn(c => (l.colors && l.colors[c]) || mapColor(c));
    ctx.restore();
  }

  function easeOutCubic(x) {
    const c = Math.max(0, Math.min(1, x));
    return 1 - Math.pow(1 - c, 3);
  }

  function easeInOutCubic(x) {
    const c = Math.max(0, Math.min(1, x));
    return c < 0.5 ? 4 * c * c * c : 1 - Math.pow(-2 * c + 2, 3) / 2;
  }

  function activeShot(t) {
    return SHOTS.find(s => t >= s.start && t < s.end) || SHOTS[SHOTS.length - 1];
  }

  function wordsForShot(shot) {
    return WORDS.filter(w => w.start >= shot.start && w.start < shot.end);
  }

  function activeWord(t) {
    return WORDS.find(w => t >= w.start && t < w.end) || null;
  }

  // Smooth deterministic Ken Burns move for one shot: zoom lerps
  // zoomStart -> zoomEnd while the focal point drifts across
  // (panX, panY), both driven by easeInOutCubic shot progress.
  function cameraFor(shot, t) {
    const shotDur = Math.max(0.1, shot.end - shot.start);
    const p = Math.max(0, Math.min(1, (t - shot.start) / shotDur));
    const eased = easeInOutCubic(p);
    const zoomStart = typeof shot.zoomStart === 'number' ? shot.zoomStart : 1.05;
    const zoomEnd = typeof shot.zoomEnd === 'number' ? shot.zoomEnd : 1.15;
    return {
      progress: p,
      eased,
      zoom: zoomStart + (zoomEnd - zoomStart) * eased,
      panX: (eased - 0.5) * 2 * (Number(shot.panX) || 0),
      panY: (eased - 0.5) * 2 * (Number(shot.panY) || 0)
    };
  }

  function headlineLines(shot) {
    if (Array.isArray(shot.headline)) return shot.headline.length ? shot.headline : [''];
    if (typeof shot.headline === 'string' && shot.headline) return [shot.headline];
    return [''];
  }

  // Rich deterministic editorial placeholder: blueprint grid, hatch
  // field, geometric motion-graphic shapes, and a shot-index badge
  // naming the expected import path. Drawn (Ken Burns-transformed)
  // whenever the real plate has not been imported yet.
  function drawPlaceholderPlate(shot, shotIndex, col, zoom, panX, panY) {
    const cx = FRAME_X + FRAME_W / 2;
    const cy = FRAME_Y + FRAME_H / 2;
    ctx.save();
    ctx.beginPath();
    ctx.rect(FRAME_X, FRAME_Y, FRAME_W, FRAME_H);
    ctx.clip();
    ctx.translate(cx + panX, cy + panY);
    ctx.scale(zoom, zoom);
    ctx.translate(-cx, -cy);

    const grad = ctx.createLinearGradient(FRAME_X, FRAME_Y, FRAME_X, FRAME_Y + FRAME_H);
    grad.addColorStop(0, '#16233f');
    grad.addColorStop(0.55, '#0e1830');
    grad.addColorStop(1, '#0a101f');
    ctx.fillStyle = grad;
    ctx.fillRect(FRAME_X, FRAME_Y, FRAME_W, FRAME_H);

    // Blueprint grid.
    ctx.strokeStyle = 'rgba(125,211,252,0.14)';
    ctx.lineWidth = 2;
    for (let x = FRAME_X; x <= FRAME_X + FRAME_W; x += 80) {
      ctx.beginPath();
      ctx.moveTo(x, FRAME_Y);
      ctx.lineTo(x, FRAME_Y + FRAME_H);
      ctx.stroke();
    }
    for (let y = FRAME_Y; y <= FRAME_Y + FRAME_H; y += 80) {
      ctx.beginPath();
      ctx.moveTo(FRAME_X, y);
      ctx.lineTo(FRAME_X + FRAME_W, y);
      ctx.stroke();
    }

    // Diagonal hatch band across the middle.
    ctx.save();
    ctx.beginPath();
    ctx.rect(FRAME_X, FRAME_Y + 380, FRAME_W, 320);
    ctx.clip();
    ctx.strokeStyle = 'rgba(255,255,255,0.07)';
    ctx.lineWidth = 7;
    for (let i = -FRAME_H; i < FRAME_W + FRAME_H; i += 46) {
      ctx.beginPath();
      ctx.moveTo(FRAME_X + i, FRAME_Y + 380);
      ctx.lineTo(FRAME_X + i + 320, FRAME_Y + 700);
      ctx.stroke();
    }
    ctx.restore();

    // Geometric motion-graphic shapes (seeded by shot index).
    const accent = col(shot.accent);
    ctx.strokeStyle = accent;
    ctx.lineWidth = 5;
    ctx.beginPath();
    ctx.arc(cx - 150 + shotIndex * 30, FRAME_Y + 460, 150, 0, Math.PI * 2);
    ctx.stroke();
    ctx.fillStyle = accent;
    ctx.beginPath();
    ctx.arc(cx - 150 + shotIndex * 30, FRAME_Y + 460, 16, 0, Math.PI * 2);
    ctx.fill();
    ctx.strokeRect(cx + 90 - shotIndex * 18, FRAME_Y + 560, 220, 220);
    ctx.fillRect(cx + 90 - shotIndex * 18, FRAME_Y + 560, 220, 26);
    // Rising bars like an evidence chart.
    for (let i = 0; i < 5; i++) {
      const bh = 90 + ((shotIndex * 5 + i) % 4) * 55;
      ctx.fillStyle = i % 2 ? accent : 'rgba(255,255,255,0.55)';
      ctx.fillRect(FRAME_X + 130 + i * 170, FRAME_Y + FRAME_H - 170 - bh, 84, bh);
    }

    // Shot-index badge + expected-path readout.
    ctx.fillStyle = accent;
    roundRect(ctx, FRAME_X + 36, FRAME_Y + 36, 250, 64, 12);
    ctx.fill();
    ctx.fillStyle = '#08111f';
    ctx.font = '900 36px "Segoe UI", sans-serif';
    ctx.textAlign = 'left';
    ctx.textBaseline = 'middle';
    ctx.fillText('PLATE ' + String(shotIndex + 1).padStart(2, '0') + ' / ' + String(SHOTS.length).padStart(2, '0'), FRAME_X + 58, FRAME_Y + 70);
    ctx.fillStyle = 'rgba(226,232,240,0.92)';
    ctx.font = '600 34px Consolas, monospace';
    ctx.textAlign = 'center';
    ctx.fillText('IMPORT ' + (shot.image || 'assets/plate.png'), cx, FRAME_Y + FRAME_H - 96);
    ctx.fillStyle = 'rgba(148,163,184,0.9)';
    ctx.font = '600 28px "Segoe UI", sans-serif';
    ctx.fillText('visual plate pending — Ken Burns move previewing', cx, FRAME_Y + FRAME_H - 52);
    ctx.restore();
  }

  // Cover-fit the loaded plate into the viewport frame under the
  // Ken Burns transform; falls back to the placeholder plate.
  function drawMediaPlate(shot, shotIndex, col, cam) {
    const src = plateSrc(shot.image);
    const img = src ? plateImages.get(src) : null;
    ctx.save();
    ctx.beginPath();
    ctx.rect(FRAME_X, FRAME_Y, FRAME_W, FRAME_H);
    ctx.clip();
    ctx.fillStyle = '#0a101f';
    ctx.fillRect(FRAME_X, FRAME_Y, FRAME_W, FRAME_H);
    if (img && img.complete && img.naturalWidth > 0) {
      const cx = FRAME_X + FRAME_W / 2 + cam.panX;
      const cy = FRAME_Y + FRAME_H / 2 + cam.panY;
      const scale = Math.max(FRAME_W / img.naturalWidth, FRAME_H / img.naturalHeight) * cam.zoom;
      const dw = img.naturalWidth * scale;
      const dh = img.naturalHeight * scale;
      ctx.drawImage(img, cx - dw / 2, cy - dh / 2, dw, dh);
      ctx.restore();
      return;
    }
    ctx.restore();
    drawPlaceholderPlate(shot, shotIndex, col, cam.zoom, cam.panX, cam.panY);
  }

  function renderFrame(t) {
    const clamped = Math.max(0, Math.min(DURATION, t));
    const shot = activeShot(clamped);
    const shotIndex = Math.max(0, SHOTS.indexOf(shot));
    const localT = clamped - shot.start;
    const shotDur = Math.max(0.1, shot.end - shot.start);
    const enter = easeOutCubic(localT / 0.45);
    const cam = cameraFor(shot, clamped);

    // 1. Dark documentary page background.
    const grad = ctx.createLinearGradient(0, 0, 0, H);
    grad.addColorStop(0, '#101828');
    grad.addColorStop(0.55, '#0a0f1c');
    grad.addColorStop(1, '#060a14');
    ctx.fillStyle = grad;
    ctx.fillRect(0, 0, W, H);

    // 2. Media plate (real image or editorial placeholder), Ken Burns.
    withLayer('media_plate', FRAME_X + FRAME_W / 2, FRAME_Y + FRAME_H / 2, (col) => {
      drawMediaPlate(shot, shotIndex, col, cam);
    });

    // 3. Film grain + lower-third vignette + crisp viewport frame.
    withLayer('vignette', FRAME_X + FRAME_W / 2, FRAME_Y + FRAME_H / 2, (col) => {
      ctx.save();
      ctx.beginPath();
      ctx.rect(FRAME_X, FRAME_Y, FRAME_W, FRAME_H);
      ctx.clip();
      // Deterministic grain specks (seeded arithmetic, never random).
      for (let i = 0; i < 420; i++) {
        const gx = FRAME_X + ((i * 173 + shotIndex * 911) % FRAME_W);
        const gy = FRAME_Y + ((i * 311 + 40) % FRAME_H);
        ctx.fillStyle = i % 3 ? 'rgba(255,255,255,0.05)' : 'rgba(0,0,0,0.16)';
        ctx.fillRect(gx, gy, 2, 2);
      }
      // Lower-third vignette gradient.
      const vg = ctx.createLinearGradient(0, FRAME_Y + FRAME_H - 340, 0, FRAME_Y + FRAME_H);
      vg.addColorStop(0, 'rgba(0,0,0,0)');
      vg.addColorStop(1, 'rgba(4,8,16,0.62)');
      ctx.fillStyle = vg;
      ctx.fillRect(FRAME_X, FRAME_Y + FRAME_H - 340, FRAME_W, 340);
      // Edge vignette.
      const eg = ctx.createRadialGradient(
        FRAME_X + FRAME_W / 2, FRAME_Y + FRAME_H / 2, FRAME_H * 0.32,
        FRAME_X + FRAME_W / 2, FRAME_Y + FRAME_H / 2, FRAME_H * 0.72
      );
      eg.addColorStop(0, 'rgba(0,0,0,0)');
      eg.addColorStop(1, 'rgba(4,8,16,0.34)');
      ctx.fillStyle = eg;
      ctx.fillRect(FRAME_X, FRAME_Y, FRAME_W, FRAME_H);
      ctx.restore();
      // Crisp comic-ink frame + accent corner ticks.
      ctx.strokeStyle = col(INK);
      ctx.lineWidth = 5;
      ctx.strokeRect(FRAME_X, FRAME_Y, FRAME_W, FRAME_H);
      ctx.strokeStyle = col(shot.accent);
      ctx.lineWidth = 9;
      const tick = 64;
      const corners = [
        [FRAME_X, FRAME_Y, 1, 1],
        [FRAME_X + FRAME_W, FRAME_Y, -1, 1],
        [FRAME_X, FRAME_Y + FRAME_H, 1, -1],
        [FRAME_X + FRAME_W, FRAME_Y + FRAME_H, -1, -1]
      ];
      for (const [x, y, sx, sy] of corners) {
        ctx.beginPath();
        ctx.moveTo(x + sx * tick, y);
        ctx.lineTo(x, y);
        ctx.lineTo(x, y + sy * tick);
        ctx.stroke();
      }
    });

    // 4. Kicker eyebrow above the frame.
    withLayer('kicker', W / 2, 200, (col) => {
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.font = '700 34px "Segoe UI", Inter, sans-serif';
      ctx.fillStyle = col(shot.accent);
      ctx.fillText(shot.kicker.split('').join('  '), W / 2, 196 + (1 - enter) * 16);
      ctx.fillRect(W / 2 - 120, 224, 240, 4);
    });

    // 5. Bold split-hook headline bar overlapping the frame foot.
    withLayer('headline', W / 2, FRAME_Y + FRAME_H - 10, (col) => {
      const lines = headlineLines(shot);
      const barY = FRAME_Y + FRAME_H - 118 + (1 - enter) * 26;
      ctx.fillStyle = col(shot.accent);
      ctx.strokeStyle = col(INK);
      ctx.lineWidth = 5;
      roundRect(ctx, 76, barY, W - 152, 236, 14);
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = '#0b1220';
      roundRect(ctx, 76, barY, W - 152, 16, 8);
      ctx.fill();
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.font = '900 76px "Segoe UI", Impact, sans-serif';
      ctx.fillStyle = '#ffffff';
      lines.slice(0, 2).forEach((line, i) => {
        ctx.fillText(line, W / 2, barY + 86 + i * 92);
      });
    });

    // 6. Word-synced captions from data/words.json (active shot).
    withLayer('caption', W / 2, 1560, (col) => {
      const shotWords = wordsForShot(shot);
      if (!shotWords.length) return;
      ctx.font = '600 46px "Segoe UI", Inter, sans-serif';
      ctx.textAlign = 'left';
      ctx.textBaseline = 'alphabetic';
      const gap = 18;
      const lines = [];
      let line = [];
      let lineW = 0;
      for (const w of shotWords) {
        const ww = ctx.measureText(w.word).width;
        if (line.length && lineW + gap + ww > 900) {
          lines.push({ items: line, width: lineW });
          line = [];
          lineW = 0;
        }
        if (line.length) lineW += gap;
        line.push({ word: w, width: ww });
        lineW += ww;
      }
      if (line.length) lines.push({ items: line, width: lineW });
      const lineH = 64;
      const topY = 1508;
      lines.forEach((ln, li) => {
        let x = W / 2 - ln.width / 2;
        const y = topY + li * lineH;
        for (const item of ln.items) {
          const w = item.word;
          const isActive = clamped >= w.start && clamped < w.end;
          const isSpoken = clamped >= w.end;
          if (isActive) {
            ctx.fillStyle = col(shot.accent);
            roundRect(ctx, x - 8, y - 44, item.width + 16, 60, 10);
            ctx.fill();
            ctx.fillStyle = '#ffffff';
          } else {
            ctx.fillStyle = isSpoken ? '#f8fafc' : 'rgba(226,232,240,0.42)';
          }
          ctx.fillText(w.word, x, y);
          if (isActive) {
            ctx.fillRect(x, y + 10, item.width, 5);
          }
          x += item.width + gap;
        }
      });
    });

    // 7. Bottom progress bar + shot/time readout.
    withLayer('progress_bar', W / 2, 1740, (col) => {
      const barW = W - 180;
      const x0 = 90;
      const y0 = 1740;
      ctx.fillStyle = 'rgba(255,255,255,0.18)';
      roundRect(ctx, x0, y0, barW, 12, 6);
      ctx.fill();
      ctx.fillStyle = col(shot.accent);
      roundRect(ctx, x0, y0, barW * (clamped / DURATION), 12, 6);
      ctx.fill();
      ctx.textAlign = 'left';
      ctx.font = '600 28px Consolas, monospace';
      ctx.fillStyle = 'rgba(226,232,240,0.78)';
      ctx.fillText(`SHOT: ${shot.id.toUpperCase()} (${(localT / shotDur * 100).toFixed(0)}%)`, x0, y0 + 48);
      ctx.textAlign = 'right';
      ctx.fillText(`${clamped.toFixed(2)}s / ${DURATION.toFixed(2)}s`, x0 + barW, y0 + 48);
    });
  }

  function roundRect(c, x, y, w, h, r) {
    c.beginPath();
    c.moveTo(x + r, y);
    c.arcTo(x + w, y, x + w, y + h, r);
    c.arcTo(x + w, y + h, x, y + h, r);
    c.arcTo(x, y + h, x, y, r);
    c.arcTo(x, y, x + w, y, r);
    c.closePath();
  }

  function tick(now) {
    const dt = (now - lastRaf) / 1000;
    lastRaf = now;
    if (playing) {
      currentTime += dt;
      if (currentTime >= DURATION) currentTime = 0;
      renderFrame(currentTime);
      window.parent?.postMessage({
        source: 'hf-preview',
        type: 'state',
        time: currentTime,
        duration: DURATION,
        fps: FPS,
        playing
      }, '*');
    }
    requestAnimationFrame(tick);
  }

  window.__fpSeek = (t) => {
    playing = false;
    currentTime = Math.max(0, Math.min(DURATION, Number(t) || 0));
    renderFrame(currentTime);
  };

  window.__fpInspect = (t) => {
    const ts = typeof t === 'number' ? t : currentTime;
    const shot = activeShot(ts);
    const aw = activeWord(ts);
    return {
      time_s: ts,
      duration_s: DURATION,
      fps: FPS,
      width: W,
      height: H,
      active_shot: shot,
      shots: SHOTS.map(s => ({ id: s.id, start: s.start, end: s.end })),
      layers: ['media_plate', 'vignette', 'kicker', 'headline', 'caption', 'progress_bar'],
      loaded_plates: SHOTS.filter(s => loadedPlates.has(plateSrc(s.image))).map(s => s.image),
      words_count: WORDS.length,
      active_word: aw ? aw.word : null,
      camera: cameraFor(shot, ts)
    };
  };

  window.addEventListener('message', (ev) => {
    const d = ev.data;
    if (!d || typeof d !== 'object') return;
    if (d.source === 'hf-parent' && d.type === 'control') {
      if (d.action === 'play') { playing = true; lastRaf = performance.now(); }
      if (d.action === 'pause') { playing = false; }
      if (d.action === 'seek') {
        currentTime = Math.max(0, Math.min(DURATION, Number(d.time) || 0));
        renderFrame(currentTime);
      }
    }
    if (d.source === 'fp-parent' && d.type === 'shots') {
      window.parent?.postMessage({
        source: 'fp-live',
        type: 'shots',
        shots: SHOTS.map(s => ({ id: s.id, start: s.start, end: s.end }))
      }, '*');
    }
    if (d.source === 'fp-parent' && d.type === 'inspect') {
      window.parent?.postMessage({
        source: 'fp-live',
        type: 'inspect',
        info: window.__fpInspect ? window.__fpInspect() : {}
      }, '*');
    }
  });

  renderFrame(0);
  requestAnimationFrame(tick);
  window.parent?.postMessage({
    source: 'hf-preview',
    type: 'ready',
    time: 0,
    duration: DURATION,
    fps: FPS,
    playing: false
  }, '*');
})();
