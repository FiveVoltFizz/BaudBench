// The instrument on the front page: a recording made by BaudBench, drawn as the app draws it.
(() => {
  const root = document.getElementById("scope"), canvas = root.querySelector("canvas"), g = canvas.getContext("2d");
  const note = document.getElementById("scope-note"), buttons = [...root.querySelectorAll("button")];
  const { rails, lines, console: text } = window.TRACE;
  const C = { mask: "#100d15", panel: "#19151f", grid: "#231d2c", line: "#352d41", text: "#efebf4", muted: "#a79eb6", gold: "#f2c66d", logic: "#62d0f5", error: "#ff6470", warning: "#ffa94d", critical: "#ff4b93" };
  const LANES = [
    { name: "VBUS_5V", rail: rails.VBUS_5V, color: "#ff7f6b", max: 5.3, h: 1 },
    { name: "VDD_3V3", rail: rails.VDD_3V3, color: "#ffb45c", max: 3.5, h: 1.75 },
    { name: "WIFI_EN", line: lines.WIFI_EN, color: C.logic, h: .8 },
    { name: "nRST", line: lines.nRST, color: C.logic, h: .8 },
    { name: "console", text, color: C.text, h: .8 },
  ];
  const VIEWS = [
    { t: [-.05, 6.02], note: "The log says the board keeps rebooting. It doesn’t say why." },
    { t: [1.4815, 1.5535], note: "One reboot up close. VDD_3V3 dips, reset follows, and the log only hears about it 53.5 ms later." },
    { t: [1.4895, 1.4915], note: "Wi-Fi switches on, the rail sags to 2.51 V, and the chip resets 212 µs into the sag. Look at the supply, not the firmware." },
  ];
  // Where the app found each fault: sag, reset, message.
  const SAG = 1.490202, RESET = 1.490414, SAID = 1.54391;
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  let w = 0, h = 0, label = 0, right = 0, view = [...VIEWS[0].t], at = 0, chain = 0, hover = null, frame = 0, timer = 0;

  const x = t => label + (t - view[0]) / (view[1] - view[0]) * (w - label - right);
  const tAt = px => view[0] + (px - label) / (w - label - right) * (view[1] - view[0]);
  const ease = p => p < .5 ? 4 * p ** 3 : 1 - (-2 * p + 2) ** 3 / 2;
  // Index of the last entry at or before t.
  const find = (a, t) => { let lo = 0, hi = a.length; while (lo < hi) { const m = lo + hi >> 1; a[m][0] <= t ? lo = m + 1 : hi = m; } return lo - 1; };
  const span = s => { const a = Math.abs(s); return a >= 1 ? `${s.toFixed(3)} s` : a >= 1e-3 ? `${(s * 1e3).toFixed(a < .01 ? 2 : 1)} ms` : `${(s * 1e6).toFixed(0)} µs`; };

  function lanes() {
    const top = 34, unit = (h - top) / LANES.reduce((s, l) => s + l.h, 0);
    let y = top;
    return LANES.map(l => { const r = { ...l, y, h: l.h * unit }; y += r.h; return r; });
  }

  function draw() {
    frame = 0;
    const mono = s => `500 ${s}px PlexMono, monospace`, small = w < 700, L = lanes();
    g.setTransform(devicePixelRatio, 0, 0, devicePixelRatio, 0, 0);
    g.fillStyle = C.mask; g.fillRect(0, 0, w, h);
    // Time grid
    const raw = (view[1] - view[0]) / (small ? 4 : 7), p = 10 ** Math.floor(Math.log10(raw));
    const step = [1, 2, 5, 10].map(m => m * p).find(s => s >= raw), digits = Math.max(0, -Math.floor(Math.log10(step) + 1e-9));
    g.font = mono(small ? 12 : 13); g.textAlign = "center"; g.textBaseline = "middle"; g.lineWidth = 1;
    for (let t = Math.ceil(view[0] / step) * step; t < view[1]; t += step) {
      const X = Math.round(x(t)) + .5;
      if (X < label) continue;
      g.strokeStyle = C.grid; g.beginPath(); g.moveTo(X, 30); g.lineTo(X, h); g.stroke();
      if (X > label + 34 && X < w - 40) { g.fillStyle = C.muted; g.fillText(`${Math.abs(t).toFixed(digits)} s`, X, 17); }
    }
    const probe = hover === null ? null : tAt(hover);
    for (const l of L) {
      g.strokeStyle = C.line; g.lineWidth = 1; g.beginPath(); g.moveTo(0, Math.round(l.y) + .5); g.lineTo(w, Math.round(l.y) + .5); g.stroke();
      g.save(); g.beginPath(); g.rect(label, l.y, w - label, l.h); g.clip();
      if (l.rail) rail(l); else if (l.line) logic(l); else words(l, small);
      g.restore();
      // Name and reading
      const left = small ? 14 : Math.max(20, Math.min(80, w * .05)), mid = l.y + l.h / 2;
      g.textAlign = "left"; g.fillStyle = l.color; g.font = `600 ${small ? 13 : 16}px Plex, sans-serif`;
      const now = probe ?? Math.min(view[1], 5.99);
      const i = l.text ? -1 : find(l.rail || l.line, now);
      const value = i < 0 ? "" : l.rail ? `${l.rail[i][1].toFixed(2)} V` : String(l.line[i][1]);
      g.fillText(l.name, left, value && l.h > 46 ? mid - 11 : mid);
      g.fillStyle = C.text; g.font = mono(small ? 13 : 16);
      if (value) l.h > 46 ? g.fillText(value, left, mid + 12) : (g.textAlign = "right", g.fillText(value, label - 14, mid));
    }
    g.fillStyle = C.line; g.fillRect(label - 1, 0, 1, h);
    link(L, small);
    if (hover !== null) cursor(small);
  }

  function rail(l) {
    const Y = v => l.y + l.h - 10 - v / l.max * (l.h - 22), a = l.rail;
    const from = Math.max(0, find(a, view[0])), to = Math.min(a.length - 1, find(a, view[1]) + 1);
    g.beginPath();
    for (let i = from; i <= to; i++) g.lineTo(x(a[i][0]), Y(a[i][1]));
    g.lineJoin = "round"; g.strokeStyle = l.color;
    g.globalAlpha = .14; g.lineWidth = 9; g.stroke();
    g.globalAlpha = 1; g.lineWidth = 2; g.stroke();
  }
  function logic(l) {
    const hi = l.y + l.h * .26, lo = l.y + l.h * .76, a = l.line, end = Math.min(x(5.99), w);
    let i = Math.max(0, find(a, view[0])), X = Math.max(label, x(a[i][0]));
    const path = new Path2D(); path.moveTo(X, a[i][1] ? hi : lo);
    g.fillStyle = "rgba(98,208,245,.11)";
    for (; i < a.length && X < w; i++) {
      const next = i + 1 < a.length ? Math.min(x(a[i + 1][0]), end) : end, y = a[i][1] ? hi : lo;
      path.lineTo(X, y); path.lineTo(next, y);
      if (a[i][1]) g.fillRect(X, hi, next - X, lo - hi);
      X = next;
    }
    g.lineWidth = 2; g.lineJoin = "miter"; g.strokeStyle = l.color; g.stroke(path);
  }
  function words(l, small) {
    const y = l.y + l.h * .2, H = l.h * .6;
    g.font = `400 ${small ? 12 : 14}px PlexMono, monospace`; g.textAlign = "left";
    l.text.forEach(([t, d, s], i) => {
      const X = x(t), W = Math.max(3, x(t + d) - X), bad = s.startsWith("rst:0xf");
      if (X > w || X + W < label) return;
      g.fillStyle = bad ? "rgba(255,75,147,.55)" : C.line; g.fillRect(X, y, W - 1, H);
      const next = i + 1 < l.text.length ? x(l.text[i + 1][0]) : w, room = Math.min(next, w) - X - 8;
      if (room < 60) return;
      g.save(); g.beginPath(); g.rect(X, y, room, H); g.clip();
      g.fillStyle = bad ? "#ffd3e4" : C.text; g.fillText(s.split("\r\n")[0], X + 7, y + H / 2 + 1); g.restore();
    });
  }

  const diamond = (X, Y, c) => { g.save(); g.translate(X, Y); g.rotate(Math.PI / 4); g.fillStyle = C.mask; g.fillRect(-7.5, -7.5, 15, 15); g.fillStyle = c; g.fillRect(-5.5, -5.5, 11, 11); g.restore(); };
  // The gold wire from cause to effect.
  function link(L, small) {
    const v33 = L[1], rst = L[3], con = L[4];
    const p = [[x(SAG), v33.y + v33.h - 10 - 2.85 / v33.max * (v33.h - 22)], [x(RESET), rst.y + rst.h * .5], [x(SAID), con.y + con.h * .5]];
    g.save(); g.beginPath(); g.rect(label, 0, w - label, h); g.clip();
    if (chain > 0) {
      g.strokeStyle = C.gold; g.lineWidth = 2;
      for (const k of [0, 1]) {
        const [a, b] = [p[k], p[k + 1]], part = Math.min(1, Math.max(0, chain * 2 - k)), dy = (b[1] - a[1]) * .6;
        if (!part) continue;
        g.beginPath();
        for (let i = 0; i <= 40; i++) {
          const u = i / 40 * part, q = 1 - u, c = (s, m, n, e) => q ** 3 * s + 3 * q * q * u * m + 3 * q * u * u * n + u ** 3 * e;
          g.lineTo(c(a[0], a[0], b[0], b[0]), c(a[1], a[1] + dy, b[1] - dy, b[1]));
        }
        g.stroke();
        const X = (a[0] + b[0]) / 2;
        if (part === 1 && X > label && X < w - 30) chip(k ? "+53.5 ms" : "+212 µs", at === 1 && !k ? X + 52 : X, (a[1] + b[1]) / 2, small);
      }
      diamond(...p[0], C.error);
      if (chain >= .5) diamond(...p[1], C.warning);
      if (chain >= 1) diamond(...p[2], C.critical);
    }
    g.restore();
  }
  function chip(s, X, Y, small) {
    g.font = `500 ${small ? 13 : 15}px PlexMono, monospace`; g.textAlign = "center";
    const W = g.measureText(s).width + 20;
    g.fillStyle = C.panel; g.strokeStyle = C.gold; g.lineWidth = 1;
    g.beginPath(); g.roundRect(X - W / 2, Y - 14, W, 28, 6); g.fill(); g.stroke();
    g.fillStyle = C.gold; g.fillText(s, X, Y + 1);
  }
  function cursor(small) {
    let X = hover, t = tAt(X), snapped = false;
    // Edges attract the cursor, as in the app.
    for (const l of LANES) if (l.line) for (const [e] of l.line) if (Math.abs(x(e) - hover) < 9 && (!snapped || Math.abs(x(e) - hover) < Math.abs(X - hover))) { X = x(e); t = e; snapped = true; }
    g.strokeStyle = C.gold; g.lineWidth = 1; g.setLineDash(snapped ? [] : [4, 4]);
    g.beginPath(); g.moveTo(X, 32); g.lineTo(X, h); g.stroke(); g.setLineDash([]);
    const s = at === 0 ? `${t.toFixed(3)} s` : `${t < SAG ? "−" : "+"}${span(Math.abs(t - SAG))} from the sag`;
    g.font = `500 ${small ? 12 : 13}px PlexMono, monospace`;
    const W = g.measureText(s).width + 16, M = Math.min(w - W / 2 - 6, Math.max(label + W / 2 + 6, X));
    g.fillStyle = C.gold; g.beginPath(); g.roundRect(M - W / 2, 5, W, 24, 5); g.fill();
    g.fillStyle = "#1a1408"; g.textAlign = "center"; g.fillText(s, M, 18);
  }

  const redraw = () => { frame ||= requestAnimationFrame(draw); };
  let run = 0;
  function go(n, then) {
    const mine = ++run, a = [...view], b = VIEWS[n].t, start = performance.now(), from = chain;
    at = n; note.textContent = VIEWS[n].note;
    buttons.forEach((e, i) => e.setAttribute("aria-pressed", i === n));
    if (still.matches) { view = [...b]; chain = n ? 1 : 0; return redraw(); }
    // Zoom by equal factors in equal times, around the moment that stays on screen.
    const wa = a[1] - a[0], wb = b[1] - b[0], fixed = Math.abs(wa - wb) > 1e-9 ? (a[0] * wb - b[0] * wa) / (wb - wa) : 0;
    (function tick(now) {
      if (mine !== run) return;
      const p = Math.min(1, Math.max(0, (now - start) / 1500)), e = ease(p), W = wa * (wb / wa) ** e;
      if (Math.abs(wa - wb) > 1e-9) view = [fixed + (a[0] - fixed) * W / wa, fixed + (a[0] - fixed) * W / wa + W];
      const q = Math.min(1, Math.max(0, (now - start - (from ? 0 : 1300)) / (from ? 300 : 1100)));
      chain = n ? from + (1 - from) * q : from * (1 - p);
      draw();
      if (p < 1 || (n && q < 1)) requestAnimationFrame(tick); else then?.();
    })(start);
  }
  const later = (ms, f) => { timer = setTimeout(f, ms); };
  buttons.forEach((e, i) => e.addEventListener("click", () => { clearTimeout(timer); go(i); }));
  canvas.addEventListener("pointermove", e => { const px = e.clientX - canvas.getBoundingClientRect().left; hover = px > label && px < w - right ? px : null; redraw(); });
  for (const e of ["pointerleave", "pointercancel"]) canvas.addEventListener(e, () => { hover = null; redraw(); });
  new ResizeObserver(() => {
    w = canvas.clientWidth; h = canvas.clientHeight; canvas.width = w * devicePixelRatio; canvas.height = h * devicePixelRatio;
    label = w < 700 ? 88 : Math.max(20, Math.min(80, w * .05)) + 120; right = w < 700 ? 8 : 24; draw();
  }).observe(canvas);
  document.fonts?.ready.then(redraw);
  // Play it once, when it is in sight.
  if (!still.matches) new IntersectionObserver((seen, o) => {
    if (!seen[0].isIntersecting) return;
    o.disconnect(); later(1600, () => go(1, () => later(3800, () => go(2))));
  }, { threshold: .4 }).observe(canvas);
})();
