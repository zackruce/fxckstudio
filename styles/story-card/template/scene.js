(() => {
  const canvas = document.getElementById('stage');
  const ctx = canvas.getContext('2d');
  const W = 1080;
  const H = 1920;
  const FPS = 30;
  const DURATION = 12.0;

  // Four 3-second story beats. One headline idea per shot.
  const SHOTS = [
    {
      id: 'opening',
      start: 0.0,
      end: 3.0,
      kicker: 'THE IDEA',
      headline: ['EVERY STORY', 'STARTS BOLD'],
      body: 'One sentence on paper can stop a thumb mid-scroll.',
      accent: '#e4572e'
    },
    {
      id: 'ink',
      start: 3.0,
      end: 6.0,
      kicker: 'INK ON PAPER',
      headline: ['REFUSES', 'TO WHISPER'],
      body: 'Heavy ink, hard rules, no apology in the type.',
      accent: '#1d4ed8'
    },
    {
      id: 'push',
      start: 6.0,
      end: 9.0,
      kicker: 'THE PUSH-IN',
      headline: ['CAMERA LEANS', 'IN CLOSER'],
      body: 'A slow push turns a card into a place you stand in.',
      accent: '#b91c1c'
    },
    {
      id: 'close',
      start: 9.0,
      end: 12.0,
      kicker: 'WORTH KEEPING',
      headline: ['A CARD BECOMES', 'A STORY'],
      body: 'Keep the sentence. Pin the card. Tell it again.',
      accent: '#a16207'
    }
  ];

  const PAPER = '#f2ead8';
  const INK = '#171512';

  // Deterministic clock & hf-parent / fp-parent protocol state.
  let currentTime = 0;
  let playing = false;
  let lastRaf = performance.now();

  let edits = { colors: {}, layers: {} };
  fetch('./data/fp-edits.json', { cache: 'no-store' })
    .then(r => r.ok ? r.json() : null)
    .then(d => { if (d) { edits = d; renderFrame(currentTime); } })
    .catch(() => {});

  // Word-level caption timing lives in data/words.json:
  // [{ "word": "...", "start": 0.0, "end": 0.42 }, ...] covering 0..12s.
  let WORDS = [];
  fetch('./data/words.json', { cache: 'no-store' })
    .then(r => r.ok ? r.json() : null)
    .then(d => {
      const list = Array.isArray(d) ? d : (d && d.words);
      if (Array.isArray(list)) { WORDS = list; renderFrame(currentTime); }
    })
    .catch(() => {});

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

  // Smooth deterministic camera push-in for one shot:
  // zoom 1.00 -> 1.12 (ease-in-out) with a gentle pan drift.
  function cameraFor(shot, t) {
    const shotDur = Math.max(0.1, shot.end - shot.start);
    const p = Math.max(0, Math.min(1, (t - shot.start) / shotDur));
    const push = easeInOutCubic(p);
    return {
      push,
      zoom: 1 + 0.12 * push,
      panX: (push - 0.5) * 52,
      panY: (push - 0.5) * -28
    };
  }

  function renderFrame(t) {
    const clamped = Math.max(0, Math.min(DURATION, t));
    const shot = activeShot(clamped);
    const localT = clamped - shot.start;
    const shotDur = Math.max(0.1, shot.end - shot.start);
    const enter = easeOutCubic(localT / 0.45);
    const cam = cameraFor(shot, clamped);

    // 1. Dark editorial page (outside the camera move) + halftone dots.
    const grad = ctx.createLinearGradient(0, 0, 0, H);
    grad.addColorStop(0, '#171410');
    grad.addColorStop(0.55, '#0b0a08');
    grad.addColorStop(1, '#060505');
    ctx.fillStyle = grad;
    ctx.fillRect(0, 0, W, H);
    ctx.fillStyle = 'rgba(242,234,216,0.05)';
    for (let y = 36; y < H; y += 54) {
      for (let x = 36; x < W; x += 54) {
        ctx.beginPath();
        ctx.arc(x, y, 2.2, 0, Math.PI * 2);
        ctx.fill();
      }
    }

    // Camera push-in wraps the whole card world for this shot.
    ctx.save();
    ctx.translate(W / 2 + cam.panX, H / 2 + cam.panY);
    ctx.scale(cam.zoom, cam.zoom);
    ctx.translate(-W / 2, -H / 2);

    // 2. Paper-grain card, slightly rotated like a pinned clipping.
    withLayer('paper_card', W / 2, 825, (col) => {
      ctx.save();
      ctx.translate(W / 2, 825 + (1 - enter) * 26);
      ctx.rotate(-0.015);
      ctx.translate(-W / 2, -825);
      ctx.fillStyle = col(PAPER);
      ctx.strokeStyle = col(INK);
      ctx.lineWidth = 4;
      roundRect(ctx, 70, 250, 940, 1150, 10);
      ctx.fill();
      ctx.stroke();
      // Deterministic grain specks (seeded arithmetic, never random at
      // render time, so scrubbing is frame-exact).
      for (let i = 0; i < 260; i++) {
        const gx = 92 + ((i * 173) % 896);
        const gy = 272 + ((i * 311) % 1106);
        ctx.fillStyle = i % 3 ? 'rgba(23,21,18,0.07)' : 'rgba(255,255,255,0.35)';
        ctx.beginPath();
        ctx.arc(gx, gy, 1 + (i % 3), 0, Math.PI * 2);
        ctx.fill();
      }
      // Double ink rule near the card foot.
      ctx.strokeStyle = col(INK);
      ctx.lineWidth = 3;
      ctx.beginPath();
      ctx.moveTo(110, 1308);
      ctx.lineTo(970, 1308);
      ctx.stroke();
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      ctx.moveTo(110, 1322);
      ctx.lineTo(970, 1322);
      ctx.stroke();
      ctx.restore();
    });

    // 3. Kicker eyebrow on the paper.
    withLayer('kicker', W / 2, 400, (col) => {
      ctx.textAlign = 'center';
      ctx.font = '700 34px "Segoe UI", Inter, sans-serif';
      ctx.fillStyle = col(INK);
      ctx.fillText(shot.kicker.split('').join('  '), W / 2, 400 + (1 - enter) * 18);
    });

    // 4. Bold colored headline callout block, tilted like pasted ink.
    withLayer('headline', W / 2, 640, (col) => {
      ctx.save();
      ctx.translate(W / 2, 590 + (1 - enter) * 30);
      ctx.rotate(-0.03);
      ctx.fillStyle = col(shot.accent);
      roundRect(ctx, -390, -110, 780, 220, 8);
      ctx.fill();
      ctx.strokeStyle = col(INK);
      ctx.lineWidth = 4;
      ctx.stroke();
      ctx.textAlign = 'center';
      ctx.font = '900 84px "Segoe UI", Impact, sans-serif';
      ctx.fillStyle = '#fff7e8';
      shot.headline.forEach((line, i) => {
        ctx.fillText(line, 0, -6 + i * 92);
      });
      ctx.restore();
    });

    // 5. Serif body copy on the paper, below the callout.
    withLayer('body', W / 2, 900, (col) => {
      const bodyEnter = easeOutCubic((localT - 0.18) / 0.45);
      ctx.globalAlpha *= bodyEnter;
      ctx.textAlign = 'center';
      ctx.font = 'italic 46px Georgia, "Times New Roman", serif';
      ctx.fillStyle = col(INK);
      wrapText(ctx, shot.body, W / 2, 880 + (1 - bodyEnter) * 24, W - 300, 62);
      // Drop-cap style shot number, inked in the accent.
      ctx.font = '900 150px Georgia, serif';
      ctx.fillStyle = col(shot.accent);
      ctx.globalAlpha *= Math.max(0.25, bodyEnter);
      ctx.fillText(String(SHOTS.indexOf(shot) + 1), W / 2, 1245);
    });

    // 6. Word-synced captions from data/words.json (active shot's words).
    withLayer('caption', W / 2, 1560, (col) => {
      const shotWords = wordsForShot(shot);
      if (!shotWords.length) return;
      ctx.font = '600 46px "Segoe UI", Inter, sans-serif';
      ctx.textAlign = 'left';
      ctx.textBaseline = 'alphabetic';
      // Pack the shot's words into centered lines deterministically.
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
            // Accent highlight pill + ink underline under the live word.
            ctx.fillStyle = col(shot.accent);
            roundRect(ctx, x - 8, y - 44, item.width + 16, 60, 10);
            ctx.fill();
            ctx.fillStyle = '#fff7e8';
          } else {
            ctx.fillStyle = isSpoken ? col(PAPER) : 'rgba(242,234,216,0.42)';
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
      ctx.fillStyle = 'rgba(242,234,216,0.18)';
      roundRect(ctx, x0, y0, barW, 12, 6);
      ctx.fill();
      ctx.fillStyle = col(shot.accent);
      roundRect(ctx, x0, y0, barW * (clamped / DURATION), 12, 6);
      ctx.fill();
      ctx.textAlign = 'left';
      ctx.font = '600 28px Consolas, monospace';
      ctx.fillStyle = 'rgba(242,234,216,0.75)';
      ctx.fillText(`SHOT: ${shot.id.toUpperCase()} (${(localT / shotDur * 100).toFixed(0)}%)`, x0, y0 + 48);
      ctx.textAlign = 'right';
      ctx.fillText(`${clamped.toFixed(2)}s / ${DURATION.toFixed(2)}s`, x0 + barW, y0 + 48);
    });

    ctx.restore(); // camera push-in
  }

  function roundRect(c, x, y, w, h, r) {
    c.beginPath();
    c.moveTo(x + r, y);
    c.arcTo(x + w, y, x + w, y + h, r);
    c.arcTo(x + w, y + h, x, y + h, r);
    c.arcTo(x + w, y + h, x, y, r);
    c.arcTo(x, y, x + w, y, r);
    c.closePath();
  }

  function wrapText(c, text, x, y, maxW, lineH) {
    const words = text.split(' ');
    let line = '';
    let curY = y;
    for (const w of words) {
      const test = line ? line + ' ' + w : w;
      if (c.measureText(test).width > maxW && line) {
        c.fillText(line, x, curY);
        line = w;
        curY += lineH;
      } else {
        line = test;
      }
    }
    if (line) c.fillText(line, x, curY);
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
      layers: ['paper_card', 'kicker', 'headline', 'body', 'caption', 'progress_bar'],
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

