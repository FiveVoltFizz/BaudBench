// The instrument on the front page: a recording made by BaudBench, drawn as the app draws it.
(() => {
  const root = document.getElementById("scope"), canvas = root.querySelector("canvas"), g = canvas.getContext("2d");
  const buttons = [...root.querySelectorAll("button")], captions = [...root.querySelectorAll(".caption")];
  const spanText = document.getElementById("span"), zoomText = document.getElementById("zoom");
  const { rails, lines, console: text } = window.TRACE;
  const C = { mask: "#070707", panel: "#0e0e0e", grid: "#1a1a1a", line: "#2f2f2f", text: "#f4f4f4", muted: "#aaaaaa", gold: "#f2c66d", logic: "#62d0f5", error: "#ff6470", warning: "#ffa94d", critical: "#ff4b93" };
  const LANES = [
    { name: "VBUS_5V", rail: rails.VBUS_5V, color: "#ff7f6b", max: 5.3, h: 1 },
    { name: "VDD_3V3", rail: rails.VDD_3V3, color: "#ffb45c", max: 3.5, h: 2.3 },
    { name: "WIFI_EN", line: lines.WIFI_EN, color: C.logic, h: .8 },
    { name: "nRST", line: lines.nRST, color: C.logic, h: .8 },
    { name: "console", text, color: C.text, h: .8 },
  ];
  // Five boots, one of the reboots, and what caused it.
  const VIEWS = [[-.05, 6.02], [1.4815, 1.5535], [1.4895, 1.4915]];
  // Where along the scroll each view is reached and left, and when the gold line is drawn.
  const LEAVE = [.06, .56], REACH = [.4, .92], LINK = [.4, .54], STOPS = [0, .55, 1];
  // Where the app found each fault: sag, reset, message.
  const SAG = 1.490202, RESET = 1.490414, SAID = 1.54391;
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  let w = 0, h = 0, edge = 0, label = 0, right = 0, view = [...VIEWS[0]], at = 0, chain = 0, hover = null, frame = 0, shown = still.matches ? 1 : 0;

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
    g.clearRect(0, 0, w, h);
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
      g.save(); g.beginPath(); g.rect(label, l.y, (w - label) * shown, l.h); g.clip();
      if (l.rail) rail(l); else if (l.line) logic(l); else words(l, small);
      g.restore();
      // Name and reading
      const left = edge, mid = l.y + l.h / 2;
      g.textAlign = "left"; g.fillStyle = l.color; g.font = `600 ${small ? 13 : 16}px Plex, sans-serif`;
      const now = probe ?? Math.min(view[1], 5.99);
      const i = l.text ? -1 : find(l.rail || l.line, now);
      const value = i < 0 ? "" : l.rail ? `${l.rail[i][1].toFixed(2)} V` : String(l.line[i][1]);
      g.fillText(l.name, left, value && l.h > 46 ? mid - 11 : mid);
      g.fillStyle = C.text; g.font = mono(small ? 13 : 16);
      if (value && (l.h > 46 || (l.line && !small))) l.h > 46 ? g.fillText(value, left, mid + 12) : (g.textAlign = "right", g.fillText(value, label - 14, mid));
    }
    link(L, small);
    if (hover !== null) cursor(small);
  }

  function rail(l) {
    const Y = v => l.y + l.h - 10 - v / l.max * (l.h - 22), a = l.rail;
    const from = Math.max(0, find(a, view[0])), to = Math.min(a.length - 1, find(a, view[1]) + 1);
    g.beginPath();
    for (let i = from; i <= to; i++) g.lineTo(x(a[i][0]), Y(a[i][1]));
    // Light falls from the trace to the bottom of its lane.
    const under = new Path2D(), glow = g.createLinearGradient(0, l.y, 0, l.y + l.h);
    for (let i = from; i <= to; i++) under.lineTo(x(a[i][0]), Y(a[i][1]));
    under.lineTo(x(a[to][0]), l.y + l.h); under.lineTo(x(a[from][0]), l.y + l.h);
    glow.addColorStop(0, l.color + "38"); glow.addColorStop(1, l.color + "00");
    g.fillStyle = glow; g.fill(under);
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
  const part = (p, a, b) => Math.min(1, Math.max(0, (p - a) / (b - a)));
  // Everything on the stage follows from one number: how far the reader has scrolled through it.
  let place = 0, goal = 0, moving = 0;
  function pose() {
    const p = place, n = p < LEAVE[1] ? 0 : 1, a = VIEWS[n], b = VIEWS[n + 1], e = ease(part(p, LEAVE[n], REACH[n]));
    // Zoom by equal factors in equal scrolls, around the moment that stays on screen.
    const wa = a[1] - a[0], wb = b[1] - b[0], fixed = (a[0] * wb - b[0] * wa) / (wb - wa), W = wa * (wb / wa) ** e;
    const t0 = fixed + (a[0] - fixed) * W / wa;
    view = [t0, t0 + W];
    chain = part(p, ...LINK);
    at = p < (LEAVE[0] + REACH[0]) / 2 ? 0 : p < (LEAVE[1] + REACH[1]) / 2 ? 1 : 2;
    buttons.forEach((b, i) => b.setAttribute("aria-pressed", i === at));
    const seen = [1 - part(p, .08, .18), part(p, .24, .34) * (1 - part(p, .6, .68)), part(p, .74, .84)];
    captions.forEach((c, i) => {
      c.style.opacity = seen[i]; c.style.visibility = seen[i] ? "visible" : "hidden";
      c.style.transform = still.matches ? "" : `translateY(${(1 - seen[i]) * (i > at || (i === at && p < STOPS[i]) ? 24 : -24)}px)`;
    });
    spanText.textContent = W >= 1 ? `${W.toFixed(2)} s` : `${(W * 1e3).toFixed(W < .01 ? 2 : W < .1 ? 1 : 0)} ms`;
    zoomText.textContent = `${Math.round((VIEWS[0][1] - VIEWS[0][0]) / W).toLocaleString("en-US")}×`;
    draw();
  }
  let last = 0;
  function follow(now) {
    // The same glide at any frame rate
    place += (goal - place) * (1 - Math.exp(-Math.min(200, Math.max(0, now - last)) / 95)); last = now;
    if (Math.abs(goal - place) < 2e-4) place = goal;
    pose();
    moving = place === goal ? 0 : requestAnimationFrame(follow);
  }
  // Without the room or the wish for motion, the buttons switch between the views.
  const pinned = () => root.classList.contains("pinned");
  const pin = () => { root.classList.toggle("pinned", !still.matches && innerHeight >= 640); scrolled(); };
  function scrolled() {
    if (!pinned()) return;
    goal = Math.min(1, Math.max(0, -root.getBoundingClientRect().top / (root.offsetHeight - innerHeight)));
    if (!moving) { last = performance.now(); moving = requestAnimationFrame(follow); }
  }
  buttons.forEach((e, i) => e.addEventListener("click", () => {
    if (pinned()) return scrollTo({ top: root.offsetTop + STOPS[i] * (root.offsetHeight - innerHeight), behavior: "smooth" });
    place = goal = STOPS[i]; pose();
  }));
  addEventListener("scroll", scrolled, { passive: true });
  addEventListener("resize", pin);
  still.addEventListener("change", pin);
  canvas.addEventListener("pointermove", e => { const px = e.clientX - canvas.getBoundingClientRect().left; hover = px > label && px < w - right ? px : null; redraw(); });
  for (const e of ["pointerleave", "pointercancel"]) canvas.addEventListener(e, () => { hover = null; redraw(); });
  new ResizeObserver(() => {
    w = canvas.clientWidth; h = canvas.clientHeight; canvas.width = w * devicePixelRatio; canvas.height = h * devicePixelRatio;
    edge = parseFloat(getComputedStyle(root.querySelector(".captions")).paddingLeft); label = edge + (w < 700 ? 72 : 120); draw();
  }).observe(canvas);
  document.fonts?.ready.then(redraw);
  pin(); pose();
  // The recording arrives from the left, once.
  if (!still.matches) {
    const start = performance.now();
    requestAnimationFrame(function arrive(now) {
      shown = ease(Math.min(1, (now - start) / 1800)); draw();
      if (shown < 1) requestAnimationFrame(arrive);
    });
  }
})();
