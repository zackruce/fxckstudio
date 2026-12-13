(() => {
  const canvas = document.getElementById('stage');
  const ctx = canvas.getContext('2d');
  const W = 1080;
  const H = 1920;
  const FPS = 30;
  const DURATION = 12.0;
  const FOV = 1.0; // vertical field of view, radians
  const INK = '#111827';

  // Four 3-second beats. One diorama idea per shot: orbit, rise,
  // tilted screens, finale pull-back. Camera yaw/distance/elevation
  // chains end-to-start across shots so the move never jumps.
  const SHOTS = [
    {
      id: 'orbit',
      start: 0.0,
      end: 3.0,
      kicker: '3D DIORAMA',
      headline: ['A TINY WORLD', 'YOU CAN ORBIT'],
      subline: 'One miniature stage, built from pure math.',
      accent: '#f59e0b',
      bgTop: '#1d2a4a',
      bgMid: '#131c33',
      bgBot: '#0a0f1e',
      ground: '#22304f',
      pillarColors: ['#38bdf8', '#f59e0b', '#a78bfa'],
      pillarHeights: [2.0, 2.8, 2.4],
      monolith: '#334155',
      cardA: '#0ea5e9',
      cardB: '#f8fafc',
      yawStart: -0.62,
      yawEnd: -0.38,
      distStart: 17.5,
      distEnd: 15.5,
      elevStart: 0.62,
      elevEnd: 0.52
    },
    {
      id: 'rise',
      start: 3.0,
      end: 6.0,
      kicker: 'PILLARS RISE',
      headline: ['COMPARE IN', 'REAL HEIGHTS'],
      subline: 'Three pillars grow to tell the story.',
      accent: '#38bdf8',
      bgTop: '#0f3350',
      bgMid: '#0a1f33',
      bgBot: '#060d18',
      ground: '#16324a',
      pillarColors: ['#f472b6', '#38bdf8', '#facc15'],
      pillarHeights: [2.6, 3.6, 2.9],
      monolith: '#3b2f4a',
      cardA: '#ec4899',
      cardB: '#f8fafc',
      yawStart: -0.38,
      yawEnd: 0.12,
      distStart: 15.5,
      distEnd: 14.0,
      elevStart: 0.52,
      elevEnd: 0.58
    },
    {
      id: 'screens',
      start: 6.0,
      end: 9.0,
      kicker: 'FLOATING SCREENS',
      headline: ['SCREENS TILT', 'IN MID-AIR'],
      subline: 'Angled cards hover over the plinth.',
      accent: '#a78bfa',
      bgTop: '#2a1d4d',
      bgMid: '#1a1233',
      bgBot: '#0c0819',
      ground: '#2c2150',
      pillarColors: ['#a78bfa', '#f472b6', '#34d399'],
      pillarHeights: [3.0, 2.7, 3.8],
      monolith: '#2f3a5c',
      cardA: '#8b5cf6',
      cardB: '#fbbf24',
      yawStart: 0.12,
      yawEnd: 0.48,
      distStart: 14.0,
      distEnd: 12.8,
      elevStart: 0.58,
      elevEnd: 0.46
    },
    {
      id: 'finale',
      start: 9.0,
      end: 12.0,
      kicker: 'FULL DIORAMA',
      headline: ['THE WHOLE', 'WORLD IN SYNC'],
      subline: 'Pull back, crane up, hold the tiny world.',
      accent: '#34d399',
      bgTop: '#0d3b34',
      bgMid: '#08241f',
      bgBot: '#04100d',
      ground: '#123c33',
      pillarColors: ['#34d399', '#f59e0b', '#38bdf8'],
      pillarHeights: [3.3, 3.9, 3.1],
      monolith: '#28405c',
      cardA: '#10b981',
      cardB: '#f8fafc',
      yawStart: 0.48,
      yawEnd: 0.66,
      distStart: 12.8,
      distEnd: 14.8,
      elevStart: 0.46,
      elevEnd: 0.66
    }
  ];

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

  function clamp01(x) {
    return Math.max(0, Math.min(1, x));
  }

  function lerp(a, b, f) {
    return a + (b - a) * f;
  }

  function easeOutCubic(x) {
    const c = clamp01(x);
    return 1 - Math.pow(1 - c, 3);
  }

  function easeInOutCubic(x) {
    const c = clamp01(x);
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

  // ---- Minimal 3D vector math (world space, Y up) ----
  function vSub(a, b) { return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]; }
  function vDot(a, b) { return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]; }
  function vCross(a, b) {
    return [
      a[1] * b[2] - a[2] * b[1],
      a[2] * b[0] - a[0] * b[2],
      a[0] * b[1] - a[1] * b[0]
    ];
  }
  function vNorm(a) {
    const len = Math.hypot(a[0], a[1], a[2]) || 1;
    return [a[0] / len, a[1] / len, a[2] / len];
  }

  // Real perspective camera: eye orbits `target` at (yaw, elev, dist),
  // looks at the target, and projects through a vertical `fov`.
  function makeCamera(yaw, elev, dist) {
    const target = [0, 1.5, 0];
    const eye = [
      target[0] + dist * Math.cos(elev) * Math.sin(yaw),
      target[1] + dist * Math.sin(elev),
      target[2] + dist * Math.cos(elev) * Math.cos(yaw)
    ];
    const forward = vNorm(vSub(target, eye));
    const right = vNorm(vCross(forward, [0, 1, 0]));
    const up = vCross(right, forward);
    const focal = (H / 2) / Math.tan(FOV / 2);
    function project(p) {
      const d = vSub(p, eye);
      const cx = vDot(d, right);
      const cy = vDot(d, up);
      let cz = vDot(d, forward);
      if (cz < 0.1) cz = 0.1;
      return {
        x: W / 2 + (cx / cz) * focal,
        y: H / 2 - (cy / cz) * focal,
        z: cz,
        scale: focal / cz
      };
    }
    return { eye, target, forward, right, up, focal, project, yaw, pitch: elev, dist };
  }

  // Smooth deterministic orbit + push-in per shot (ease-in-out), chained
  // across shots through the per-shot yaw/dist/elev start/end values.
  function cameraParamsFor(shot, t) {
    const shotDur = Math.max(0.1, shot.end - shot.start);
    const p = clamp01((t - shot.start) / shotDur);
    const e = easeInOutCubic(p);
    return {
      push: e,
      yaw: lerp(shot.yawStart, shot.yawEnd, e),
      pitch: lerp(shot.elevStart, shot.elevEnd, e),
      dist: lerp(shot.distStart, shot.distEnd, e)
    };
  }

  function cameraFor(shot, t) {
    const params = cameraParamsFor(shot, t);
    const cam = makeCamera(params.yaw, params.pitch, params.dist);
    return {
      push: params.push,
      yaw: params.yaw,
      pitch: params.pitch,
      dist: params.dist,
      zoom: 14 / params.dist,
      eye: cam.eye,
      target: cam.target,
      fov: FOV
    };
  }

  // Pillar heights ease from the previous shot's heights into this
  // shot's over the first 1.6s, so growth is continuous at the cut
  // (no pop) while every shot still visibly animates.
  function pillarHeightsFor(shot, t) {
    const idx = SHOTS.indexOf(shot);
    const prev = idx > 0 ? SHOTS[idx - 1].pillarHeights : shot.pillarHeights;
    const grow = easeInOutCubic((t - shot.start) / 1.6);
    return shot.pillarHeights.map((h, i) => lerp(prev[i], h, grow));
  }

  function shade(hex, factor) {
    const r = Math.max(0, Math.min(255, Math.round(parseInt(hex.slice(1, 3), 16) * factor)));
    const g = Math.max(0, Math.min(255, Math.round(parseInt(hex.slice(3, 5), 16) * factor)));
    const b = Math.max(0, Math.min(255, Math.round(parseInt(hex.slice(5, 7), 16) * factor)));
    return `rgb(${r},${g},${b})`;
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

  // ---- 3D stage: plinth tiers, pillars, monolith, floating cards ----
  // Faces are collected in world space, projected through the camera,
  // then drawn back-to-front (painter's algorithm) by average depth.
  function drawStage3D(shot, t, cam, col) {
    const faces = [];
    const cards = [];
    const localT = t - shot.start;

    function addFace(pts3d, color, light, opts) {
      const o = opts || {};
      const pts2 = pts3d.map(p => cam.project(p));
      const avgZ = pts2.reduce((sum, p) => sum + p.z, 0) / pts2.length;
      faces.push({
        pts2, avgZ, color, light,
        stroke: o.stroke !== false,
        alpha: typeof o.alpha === 'number' ? o.alpha : 1.0
      });
    }

    function addBox(cx, cy, cz, sx, sy, sz, color) {
      const x0 = cx - sx / 2, x1 = cx + sx / 2;
      const y0 = cy - sy / 2, y1 = cy + sy / 2;
      const z0 = cz - sz / 2, z1 = cz + sz / 2;
      // Directional key-light shading: top brightest, front mid, sides dark.
      addFace([[x0, y1, z0], [x1, y1, z0], [x1, y1, z1], [x0, y1, z1]], color, 1.18); // top
      addFace([[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]], color, 0.95); // front (+z)
      addFace([[x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]], color, 0.62); // back (-z)
      addFace([[x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1]], color, 0.72); // right (+x)
      addFace([[x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]], color, 0.84); // left (-x)
      addFace([[x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]], color, 0.5);  // bottom
    }

    function addShadow(cx, y, cz, rx, rz) {
      const pts = [];
      for (let i = 0; i < 8; i++) {
        const a = (i / 8) * Math.PI * 2;
        pts.push([cx + Math.cos(a) * rx, y, cz + Math.sin(a) * rz]);
      }
      addFace(pts, '#000000', 1.0, { stroke: false, alpha: 0.3 });
    }

    function addCard(center, w, h, yaw, tilt, color, lines, textColor) {
      const n = vNorm([
        Math.sin(yaw) * Math.cos(tilt),
        Math.sin(tilt),
        Math.cos(yaw) * Math.cos(tilt)
      ]);
      const xAxis = vNorm(vCross([0, 1, 0], n));
      const yAxis = vCross(n, xAxis);
      function corner(a, b) {
        return [
          center[0] + xAxis[0] * a + yAxis[0] * b,
          center[1] + xAxis[1] * a + yAxis[1] * b,
          center[2] + xAxis[2] * a + yAxis[2] * b
        ];
      }
      // TL, TR, BR, BL in card space.
      const pts3d = [
        corner(-w / 2, h / 2),
        corner(w / 2, h / 2),
        corner(w / 2, -h / 2),
        corner(-w / 2, -h / 2)
      ];
      addFace(pts3d, color, 1.06);
      cards.push({ pts2: pts3d.map(p => cam.project(p)), lines, textColor });
    }

    // Ground plane first (everything solid sits on it, so it never
    // needs to compete in the painter sort).
    const ground2d = [[-11, 0, -8], [11, 0, -8], [11, 0, 8], [-11, 0, 8]]
      .map(p => cam.project(p));
    ctx.beginPath();
    ground2d.forEach((p, i) => {
      if (i === 0) ctx.moveTo(p.x, p.y); else ctx.lineTo(p.x, p.y);
    });
    ctx.closePath();
    ctx.fillStyle = shade(col(shot.ground), 1.0);
    ctx.fill();

    // Multi-tier floating studio plinth (gentle deterministic bob).
    const bob = Math.sin(t * 1.3) * 0.06;
    addBox(0, 0.25 + bob, 0, 6.2, 0.5, 4.2, col('#334155'));
    addBox(0, 0.75 + bob, 0, 5.0, 0.5, 3.4, col('#475569'));
    addBox(0, 1.22 + bob, 0, 3.9, 0.46, 2.7, col('#64748b'));
    const topY = 1.45 + bob;

    // Back monolith slab with an accent cap strip.
    const monoH = 2.8 + 0.4 * easeInOutCubic(localT / 1.8);
    addShadow(0, topY + 0.02, -1.0, 1.9, 0.45);
    addBox(0, topY + monoH / 2, -1.0, 3.4, monoH, 0.34, col(shot.monolith));
    addBox(0, topY + monoH + 0.09, -1.0, 3.4, 0.18, 0.4, col(shot.accent));

    // Animated rising comparison pillars with floating cap cubes.
    const heights = pillarHeightsFor(shot, t);
    const pillarX = [-1.45, 0, 1.45];
    const pillarZ = [0.3, -0.2, 0.35];
    heights.forEach((h, i) => {
      const x = pillarX[i];
      const z = pillarZ[i];
      addShadow(x, topY + 0.02, z, 0.55, 0.55);
      addBox(x, topY + h / 2, z, 0.72, h, 0.72, col(shot.pillarColors[i]));
      const capY = topY + h + 0.3 + Math.sin(t * 1.8 + i * 1.7) * 0.07;
      addBox(x, capY, z, 0.44, 0.44, 0.44, col(shot.pillarColors[(i + 1) % 3]));
    });

    // Floating angled screen/card planes hovering over the plinth.
    const sway = Math.sin(t * 0.9) * 0.08;
    addCard(
      [-2.4, 3.55 + bob + Math.sin(t * 1.1) * 0.08, -0.7],
      1.95, 1.4, -0.5 + sway, 0.3,
      col(shot.cardA), shot.headline, '#ffffff'
    );
    addCard(
      [2.45, 2.95 + bob + Math.cos(t * 1.0) * 0.08, -0.2],
      1.7, 1.2, 0.55 - sway, 0.38,
      col(shot.cardB), [shot.kicker, shot.id.toUpperCase()], INK
    );

    // Small cubes orbiting the plinth on deterministic paths.
    const cubeSizes = [0.36, 0.28, 0.44];
    for (let i = 0; i < 3; i++) {
      const a = t * 0.55 + i * 2.09;
      const x = Math.cos(a) * 3.6;
      const z = Math.sin(a) * 2.7;
      const y = 2.1 + Math.sin(t * 1.4 + i * 2.1) * 0.3;
      addBox(x, y, z, cubeSizes[i], cubeSizes[i], cubeSizes[i], col(shot.pillarColors[i]));
    }

    // Painter's algorithm: far faces first, near faces last.
    faces.sort((a, b) => b.avgZ - a.avgZ);
    for (const face of faces) {
      ctx.save();
      ctx.globalAlpha *= face.alpha;
      ctx.beginPath();
      face.pts2.forEach((p, i) => {
        if (i === 0) ctx.moveTo(p.x, p.y); else ctx.lineTo(p.x, p.y);
      });
      ctx.closePath();
      ctx.fillStyle = shade(face.color, face.light);
      ctx.fill();
      if (face.stroke) {
        ctx.strokeStyle = INK;
        ctx.lineWidth = 2.5;
        ctx.lineJoin = 'round';
        ctx.stroke();
      }
      ctx.restore();
    }

    // Card text, drawn on each card's projected plane (angle + shrink
    // to fit), after the faces so it always sits on its screen.
    for (const card of cards) {
      const [tl, tr, br, bl] = card.pts2;
      const cxp = (tl.x + tr.x + br.x + bl.x) / 4;
      const cyp = (tl.y + tr.y + br.y + bl.y) / 4;
      const angle = Math.atan2(tr.y - tl.y, tr.x - tl.x);
      const cardW = Math.hypot(tr.x - tl.x, tr.y - tl.y);
      const cardH = Math.hypot(bl.x - tl.x, bl.y - tl.y);
      let fontPx = Math.max(18, cardH * 0.22);
      ctx.save();
      ctx.translate(cxp, cyp);
      ctx.rotate(angle);
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.font = `800 ${fontPx}px "Segoe UI", Impact, sans-serif`;
      const widest = Math.max(...card.lines.map(line => ctx.measureText(line).width));
      if (widest > cardW * 0.86 && widest > 0) {
        fontPx *= (cardW * 0.86) / widest;
        ctx.font = `800 ${fontPx}px "Segoe UI", Impact, sans-serif`;
      }
      ctx.fillStyle = card.textColor;
      card.lines.forEach((line, i) => {
        ctx.fillText(line, 0, (i - (card.lines.length - 1) / 2) * fontPx * 1.25);
      });
      ctx.restore();
    }

    // Animated holo ring circling the pillar tops (dash offset is a
    // pure function of t, so scrubbing stays frame-exact).
    const ringY = 4.25 + bob;
    ctx.save();
    ctx.beginPath();
    for (let i = 0; i <= 40; i++) {
      const a = (i / 40) * Math.PI * 2;
      const p = cam.project([Math.cos(a) * 2.5, ringY, Math.sin(a) * 2.5 - 0.2]);
      if (i === 0) ctx.moveTo(p.x, p.y); else ctx.lineTo(p.x, p.y);
    }
    ctx.closePath();
    ctx.strokeStyle = col(shot.accent);
    ctx.lineWidth = 3;
    ctx.setLineDash([18, 14]);
    ctx.lineDashOffset = -t * 36;
    ctx.stroke();
    ctx.setLineDash([]);
    ctx.restore();
  }

  function renderFrame(t) {
    const clamped = Math.max(0, Math.min(DURATION, t));
    const shot = activeShot(clamped);
    const localT = clamped - shot.start;
    const shotDur = Math.max(0.1, shot.end - shot.start);
    const enter = easeOutCubic(localT / 0.45);
    const params = cameraParamsFor(shot, clamped);
    const cam = makeCamera(params.yaw, params.pitch, params.dist);

    // 1. Vibrant sky gradient (per-shot palette) + subtle dot grid.
    const grad = ctx.createLinearGradient(0, 0, 0, H);
    grad.addColorStop(0, mapColor(shot.bgTop));
    grad.addColorStop(0.55, mapColor(shot.bgMid));
    grad.addColorStop(1, mapColor(shot.bgBot));
    ctx.fillStyle = grad;
    ctx.fillRect(0, 0, W, H);
    ctx.fillStyle = 'rgba(255,255,255,0.05)';
    for (let y = 36; y < H; y += 54) {
      for (let x = 36; x < W; x += 54) {
        ctx.beginPath();
        ctx.arc(x, y, 2.2, 0, Math.PI * 2);
        ctx.fill();
      }
    }

    // 2. The 3D diorama stage (plinth, pillars, screens, holo ring).
    withLayer('stage_3d', W / 2, 960, (col) => {
      drawStage3D(shot, clamped, cam, col);
    });

    // 3. Top kicker badge (accent pill, ink outline).
    withLayer('kicker', W / 2, 150, (col) => {
      const label = shot.kicker.split('').join(' ');
      ctx.font = '700 32px "Segoe UI", Inter, sans-serif';
      const tw = ctx.measureText(label).width;
      const pillW = tw + 72;
      const pillH = 58;
      const x0 = W / 2 - pillW / 2;
      const y0 = 118 + (1 - enter) * -20;
      ctx.fillStyle = col(shot.accent);
      roundRect(ctx, x0, y0, pillW, pillH, 18);
      ctx.fill();
      ctx.strokeStyle = col(INK);
      ctx.lineWidth = 3;
      ctx.stroke();
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillStyle = '#ffffff';
      ctx.fillText(label, W / 2, y0 + pillH / 2 + 2);
    });

    // 4. Bold headline with comic-ink outline + accent drop shadow.
    withLayer('headline', W / 2, 320, (col) => {
      ctx.textAlign = 'center';
      ctx.textBaseline = 'alphabetic';
      ctx.font = '900 88px "Segoe UI", Impact, sans-serif';
      ctx.lineJoin = 'round';
      const baseY = 286 + (1 - enter) * 26;
      shot.headline.forEach((line, i) => {
        const y = baseY + i * 98;
        ctx.fillStyle = col(shot.accent);
        ctx.fillText(line, W / 2 + 7, y + 7);
        ctx.strokeStyle = col(INK);
        ctx.lineWidth = 10;
        ctx.strokeText(line, W / 2, y);
        ctx.fillStyle = '#ffffff';
        ctx.fillText(line, W / 2, y);
      });
      const subEnter = easeOutCubic((localT - 0.2) / 0.4);
      ctx.save();
      ctx.globalAlpha *= subEnter;
      ctx.font = '600 37px "Segoe UI", Inter, sans-serif';
      ctx.fillStyle = 'rgba(255,255,255,0.88)';
      ctx.fillText(shot.subline, W / 2, baseY + shot.headline.length * 98 + 18);
      ctx.restore();
    });

    // 5. Word-synced captions from data/words.json (active shot's words).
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
            ctx.fillStyle = isSpoken ? '#ffffff' : 'rgba(255,255,255,0.42)';
          }
          ctx.fillText(w.word, x, y);
          if (isActive) {
            ctx.fillRect(x, y + 10, item.width, 5);
          }
          x += item.width + gap;
        }
      });
    });

    // 6. Bottom progress bar + shot/time readout.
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
      ctx.fillStyle = 'rgba(255,255,255,0.78)';
      ctx.fillText(`SHOT: ${shot.id.toUpperCase()} (${(localT / shotDur * 100).toFixed(0)}%)`, x0, y0 + 48);
      ctx.textAlign = 'right';
      ctx.fillText(`${clamped.toFixed(2)}s / ${DURATION.toFixed(2)}s`, x0 + barW, y0 + 48);
    });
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
      layers: ['stage_3d', 'kicker', 'headline', 'caption', 'progress_bar'],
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
