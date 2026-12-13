(() => {
  const canvas = document.getElementById('stage');
  const ctx = canvas.getContext('2d');
  const W = 1080;
  const H = 1920;
  const FPS = 30;
  const DURATION = 10.0;

  const SHOTS = [
    {
      id: 'hook',
      start: 0.0,
      end: 3.2,
      kicker: 'RUST + MCP ENGINE',
      headline: ['100X LIGHTER', 'VIDEO STUDIO'],
      sub: 'Zero Electron. Real-time scrubbing. Live AI eyes.',
      accent: '#38bdf8',
      metric: '15 MB',
      metricLabel: 'SINGLE NATIVE BINARY'
    },
    {
      id: 'eyes',
      start: 3.2,
      end: 6.6,
      kicker: 'VISUAL FEEDBACK LOOP',
      headline: ['AI SCRUBS', 'EVERY FRAME'],
      sub: 'MCP pulls live PNG frames & 3x3 contact sheets before render.',
      accent: '#a855f7',
      metric: '< 40ms',
      metricLabel: 'WARM CDP FRAME GRAB'
    },
    {
      id: 'nvenc',
      start: 6.6,
      end: 10.0,
      kicker: 'DIRECT GPU PIPE',
      headline: ['ZERO TEMP', 'DISK FRAMES'],
      sub: 'Streams straight to FFmpeg h264_nvenc + parallel Rust QA.',
      accent: '#34d399',
      metric: 'PASS',
      metricLabel: 'AUTOMATED QA GATE'
    }
  ];

  let edits = { colors: {}, layers: {} };
  fetch('./data/fp-edits.json', { cache: 'no-store' })
    .then(r => r.ok ? r.json() : null)
    .then(d => { if (d) { edits = d; renderFrame(currentTime); } })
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

  function activeShot(t) {
    return SHOTS.find(s => t >= s.start && t < s.end) || SHOTS[SHOTS.length - 1];
  }

  function renderFrame(t) {
    const clamped = Math.max(0, Math.min(DURATION, t));
    const shot = activeShot(clamped);
    const localT = clamped - shot.start;
    const shotDur = Math.max(0.1, shot.end - shot.start);
    const enter = easeOutCubic(localT / 0.45);

    // 1. Background gradient + subtle animated grid
    const grad = ctx.createRadialGradient(
      W * (0.3 + 0.25 * Math.sin(clamped * 0.9)),
      H * 0.26,
      80,
      W * 0.5,
      H * 0.5,
      H * 0.78
    );
    grad.addColorStop(0, '#141d34');
    grad.addColorStop(0.55, '#090c14');
    grad.addColorStop(1, '#040509');
    ctx.fillStyle = grad;
    ctx.fillRect(0, 0, W, H);

    // Subtle moving grid lines
    ctx.save();
    ctx.strokeStyle = 'rgba(255,255,255,0.045)';
    ctx.lineWidth = 2;
    const offset = (clamped * 42) % 90;
    for (let x = -90; x < W + 90; x += 90) {
      ctx.beginPath();
      ctx.moveTo(x + offset * 0.4, 0);
      ctx.lineTo(x + offset * 0.4, H);
      ctx.stroke();
    }
    for (let y = -90; y < H + 90; y += 90) {
      ctx.beginPath();
      ctx.moveTo(0, y + offset);
      ctx.lineTo(W, y + offset);
      ctx.stroke();
    }
    ctx.restore();

    // Glowing orb accent
    withLayer('accent_orb', W / 2, 560, (col) => {
      const orbGrad = ctx.createRadialGradient(W / 2, 560, 20, W / 2, 560, 420);
      orbGrad.addColorStop(0, col(shot.accent) + '55');
      orbGrad.addColorStop(1, 'rgba(0,0,0,0)');
      ctx.fillStyle = orbGrad;
      ctx.fillRect(0, 120, W, 900);
    });

    // Kicker pill
    withLayer('kicker', W / 2, 340, (col) => {
      const y = 340 + (1 - enter) * 35;
      ctx.font = '700 32px "Segoe UI", Inter, sans-serif';
      const tw = ctx.measureText(shot.kicker).width;
      const pw = tw + 68;
      ctx.fillStyle = 'rgba(255,255,255,0.08)';
      ctx.strokeStyle = col(shot.accent);
      ctx.lineWidth = 3;
      roundRect(ctx, (W - pw) / 2, y - 34, pw, 64, 32);
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = col(shot.accent);
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(shot.kicker, W / 2, y);
    });

    // Main Headline
    withLayer('headline', W / 2, 610, (col) => {
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.font = '900 118px "Segoe UI", Impact, sans-serif';
      shot.headline.forEach((line, i) => {
        const lineEnter = easeOutCubic((localT - i * 0.1) / 0.42);
        const y = 550 + i * 134 + (1 - lineEnter) * 55;
        ctx.globalAlpha = lineEnter;
        ctx.fillStyle = i === 1 ? col(shot.accent) : col('#f8fafc');
        ctx.shadowColor = 'rgba(0,0,0,0.6)';
        ctx.shadowBlur = 24;
        ctx.fillText(line, W / 2, y);
      });
      ctx.shadowBlur = 0;
    });

    // Glass metric card
    withLayer('metric_card', W / 2, 1080, (col) => {
      const cardEnter = easeOutCubic((localT - 0.16) / 0.45);
      const y = 940 + (1 - cardEnter) * 70;
      ctx.globalAlpha = cardEnter;
      ctx.fillStyle = 'rgba(22, 28, 44, 0.78)';
      ctx.strokeStyle = 'rgba(255,255,255,0.16)';
      ctx.lineWidth = 3;
      roundRect(ctx, 110, y, W - 220, 310, 36);
      ctx.fill();
      ctx.stroke();

      ctx.textAlign = 'center';
      ctx.font = '900 132px "Segoe UI", sans-serif';
      ctx.fillStyle = col(shot.accent);
      ctx.fillText(shot.metric, W / 2, y + 148);

      ctx.font = '700 34px "Segoe UI", sans-serif';
      ctx.fillStyle = '#cbd5e1';
      ctx.fillText(shot.metricLabel, W / 2, y + 236);
    });

    // Subtitle caption inside safe Shorts zone
    withLayer('subtitle', W / 2, 1410, (col) => {
      ctx.textAlign = 'center';
      ctx.font = '600 44px "Segoe UI", sans-serif';
      ctx.fillStyle = col('#e2e8f0');
      wrapText(ctx, shot.sub, W / 2, 1390, W - 180, 58);
    });

    // Bottom timeline progress bar
    withLayer('progress_bar', W / 2, 1690, (col) => {
      const barW = W - 180;
      const x0 = 90;
      const y0 = 1680;
      ctx.fillStyle = 'rgba(255,255,255,0.12)';
      roundRect(ctx, x0, y0, barW, 14, 7);
      ctx.fill();
      ctx.fillStyle = col(shot.accent);
      roundRect(ctx, x0, y0, barW * (clamped / DURATION), 14, 7);
      ctx.fill();

      ctx.textAlign = 'left';
      ctx.font = '600 28px Consolas, monospace';
      ctx.fillStyle = '#94a3b8';
      ctx.fillText(`SHOT: ${shot.id.toUpperCase()} (${(localT / shotDur * 100).toFixed(0)}%)`, x0, y0 + 52);
      ctx.textAlign = 'right';
      ctx.fillText(`${clamped.toFixed(2)}s / ${DURATION.toFixed(2)}s`, x0 + barW, y0 + 52);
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

  // Deterministic clock & hf-parent / fp-parent protocol
  let currentTime = 0;
  let playing = false;
  let lastRaf = performance.now();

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
    return {
      time_s: ts,
      duration_s: DURATION,
      fps: FPS,
      width: W,
      height: H,
      active_shot: shot,
      shots: SHOTS.map(s => ({ id: s.id, start: s.start, end: s.end })),
      layers: ['accent_orb', 'kicker', 'headline', 'metric_card', 'subtitle', 'progress_bar']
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
