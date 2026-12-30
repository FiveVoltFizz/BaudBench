// The decoder on the front page: edges recorded by BaudBench, and the bytes in them.
(() => {
  const canvas = document.getElementById("decode"), g = canvas.getContext("2d");
  const [busBar, baseBar, readout, about] = ["bus", "base", "readout", "about"].map(id => document.getElementById(id));
  const C = { mask: "#100d15", grid: "#231d2c", text: "#efebf4", muted: "#a79eb6", gold: "#f2c66d", logic: "#62d0f5" };
  const ABOUT = [
    ["A flash chip answers a read. Switch to ASCII to see what is stored in it.", "A flash chip answers a read. Someone signed their work."],
    "The board asks the sensor at address 0x48 for a reading, and gets two bytes back.",
    ["A debug pin nobody had connected to a terminal. Switch to ASCII to read it.", "A debug pin nobody had connected to a terminal, reporting a motor’s speed."],
    "The processor asks the Ethernet PHY for its status. Bit 2 is clear, so the link is down.",
  ];
  const BASES = ["Hex", "Dec", "Bin", "ASCII"];
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  let bus = 0, base = 0, t = 0, hover = null, w = 0, h = 0, label = 0, right = 0, run = 0, cells = [];

  const B = () => window.BUSES[bus], x = v => label + v / B().span * (w - label - right);
  const show = (v, bits, f) => f === 0 ? v.toString(16).toUpperCase().padStart(Math.ceil(bits / 4), "0") : f === 1 ? String(v)
    : f === 2 ? v.toString(2).padStart(bits, "0") : bits === 8 && v > 32 && v < 127 ? String.fromCharCode(v) : show(v, bits, 0);
  // What a mark says: address and register fields carry a word.
  const word = ([, , v, bits, what, read], f) => what === "read" ? "Read" : what === "address" ? `${read ? "Read" : "Write"} ${f % 3 ? "" : "0x"}${show(v, bits, f)}`
    : what === "PHY" ? `PHY ${v}` : what === "register" ? `Reg ${v}` : show(v, bits, f);

  function draw() {
    const small = w < 700, { lines, lanes, span } = B(), top = 30, count = lines.length + lanes.length, H = Math.min(84, (h - top) / count);
    const y0 = top + (h - top - H * count) / 2, mono = s => `500 ${s}px PlexMono, monospace`;
    g.setTransform(devicePixelRatio, 0, 0, devicePixelRatio, 0, 0);
    g.clearRect(0, 0, w, h);
    g.textBaseline = "middle"; g.lineJoin = "miter"; g.lineWidth = 1;
    const raw = span / (small ? 3 : 7), p = 10 ** Math.floor(Math.log10(raw)), step = [1, 2, 5, 10].map(m => m * p).find(s => s >= raw);
    g.textAlign = "center"; g.font = mono(small ? 12 : 13);
    for (let s = 0; s <= span; s += step) {
      const X = Math.round(x(s)) + .5;
      g.strokeStyle = C.grid; g.beginPath(); g.moveTo(X, 28); g.lineTo(X, h); g.stroke();
      g.fillStyle = C.muted; g.fillText(s >= 1000 ? `${s / 1000} ms` : `${s} µs`, X, 14);
    }
    const name = (n, y) => { g.textAlign = "left"; g.fillStyle = C.logic; g.font = `600 ${small ? 11.5 : 16}px Plex, sans-serif`; g.fillText(n, small ? 20 : label - 120, y); };
    lines.forEach(([n, e], i) => {
      const hi = y0 + H * i + H * .24, lo = y0 + H * i + H * .78, path = new Path2D(), fill = new Path2D();
      name(small ? n.replace("FLASH_", "") : n, (hi + lo) / 2);
      e.forEach(([s, v], k) => {
        const a = x(s), b = x(k + 1 < e.length ? e[k + 1][0] : span), y = v ? hi : lo;
        path.lineTo(a, y); path.lineTo(b, y);
        if (v) fill.rect(a, hi, b - a, lo - hi);
      });
      g.strokeStyle = C.logic; g.fillStyle = "rgba(98,208,245,.1)"; g.lineWidth = small ? 1.1 : 2;
      g.globalAlpha = .22; g.stroke(path); g.globalAlpha = 1;
      g.save(); g.beginPath(); g.rect(label, 0, x(t) - label, h); g.clip(); g.fill(fill); g.stroke(path); g.restore();
    });
    lanes.forEach(([n, marks], i) => {
      const y = y0 + H * (lines.length + i) + H * .14, T = H * .72;
      name(small ? n : lanes.length > 1 ? `SPI ${n}` : n, y + T / 2);
      marks.forEach((m, k) => {
        const a = x(m[0]) + 1, full = x(m[1]) - 1, b = Math.min(full, x(t)), at = hover && hover[0] === i && hover[1] === k, special = m[4] && m[4] !== "";
        if (b <= a) return;
        g.beginPath(); g.roundRect(a, y, b - a, T, Math.min(7, (b - a) / 2));
        const c = special ? C.gold : C.logic;
        g.fillStyle = at ? c : special ? "rgba(242,198,109,.16)" : "rgba(98,208,245,.16)"; g.fill();
        g.strokeStyle = c; g.lineWidth = 1.5; g.stroke();
        if (t < m[1]) return;
        g.textAlign = "center"; g.fillStyle = at ? C.mask : special ? C.gold : C.text;
        // Whatever fits: the whole label, or its initial.
        const sizes = small ? [14, 12, 10] : [20, 17, 14, 12], label = word(m, base);
        const fit = [label, ...special ? [label[0]] : []].flatMap(s => sizes.map(size => [s, size])).find(([s, size]) => { g.font = mono(size); return g.measureText(s).width < full - a - 6; });
        if (fit) g.fillText(fit[0], (a + full) / 2, y + T / 2 + 1);
      });
    });
    if (t > 0 && t < span) {
      const X = x(t), light = g.createLinearGradient(X - 90, 0, X, 0);
      light.addColorStop(0, "rgba(242,198,109,0)"); light.addColorStop(1, "rgba(242,198,109,.16)");
      g.fillStyle = light; g.fillRect(Math.max(label, X - 90), 28, Math.min(90, X - label), h);
      g.fillStyle = C.gold; g.fillRect(X - 1, 28, 2, h);
    }
    for (const [e, i, k] of cells) {
      e.classList.toggle("on", t >= lanes[i][1][k][1]);
      e.classList.toggle("at", !!hover && hover[0] === i && hover[1] === k);
    }
  }
  function write() {
    cells = [];
    const { lanes } = B();
    readout.replaceChildren(...lanes.map(([n, marks], i) => {
      const row = document.createElement("div"), name = document.createElement("span"), p = document.createElement("p");
      row.className = "row"; name.textContent = n; let chars = 0;
      marks.forEach((m, k) => {
        const e = document.createElement("i"), s = word(m, base), dim = base === 3 && !m[4] && show(m[2], m[3], 3) === show(m[2], m[3], 0) && !(m[2] > 32 && m[2] < 127);
        e.textContent = s; e.className = m[4] ? "what" : dim ? "raw" : "";
        chars += s.length * (dim ? .55 : 1) + .95;
        e.onpointerenter = () => { hover = [i, k]; explain(); draw(); };
        cells.push([e, i, k]); p.append(e);
      });
      const room = readout.clientWidth - (w < 700 ? 0 : 120);
      p.style.fontSize = `${Math.max(w < 700 ? 19 : 22, Math.min(lanes.length > 1 ? 76 : 104, room / chars / .59))}px`;
      p.onpointerleave = () => { hover = null; explain(); draw(); };
      row.append(name, p); return row;
    }));
    explain(); draw();
  }
  function explain() {
    if (!hover) { about.textContent = [ABOUT[bus]].flat().at(base === 3 ? -1 : 0); return; }
    const m = B().lanes[hover[0]][1][hover[1]], [, , v, bits] = m, c = bits === 8 && v > 31 && v < 127 ? ` · '${String.fromCharCode(v)}'` : "";
    about.textContent = `0x${show(v, bits, 0)} · ${v} · 0b${show(v, bits, 2)}${c}`;
  }
  function play() {
    const mine = ++run, { span } = B();
    if (still.matches) { t = span; return draw(); }
    let start = 0;
    requestAnimationFrame(function tick(now) {
      if (mine !== run) return;
      start ||= now; t = Math.min(1, (now - start) / 3600) * span; draw();
      if (t < span) requestAnimationFrame(tick);
    });
  }
  const bar = (root, names, pick) => names.map((n, i) => {
    const b = document.createElement("button"); b.type = "button"; b.textContent = n; b.setAttribute("aria-pressed", i === 0);
    b.onclick = () => { [...root.children].forEach(c => c.setAttribute("aria-pressed", c === b)); pick(i); };
    root.append(b); return b;
  });
  bar(busBar, window.BUSES.map(b => b.name), i => { bus = i; hover = null; t = 0; write(); play(); });
  bar(baseBar, BASES, i => { base = i; write(); });
  canvas.addEventListener("pointermove", e => {
    const r = canvas.getBoundingClientRect(), v = (e.clientX - r.left - label) / (w - label - right) * B().span, { lines, lanes } = B();
    const row = Math.floor((e.clientY - r.top - 30) / ((h - 30) / (lines.length + lanes.length))) - lines.length, lane = Math.min(lanes.length - 1, Math.max(0, row));
    const k = lanes[lane][1].findIndex(m => v >= m[0] && v <= m[1]), was = String(hover);
    hover = k < 0 || t < B().span ? null : [lane, k];
    if (String(hover) !== was) { explain(); draw(); }
  });
  canvas.addEventListener("pointerleave", () => { hover = null; explain(); draw(); });
  new ResizeObserver(() => {
    w = canvas.clientWidth; h = canvas.clientHeight; canvas.width = w * devicePixelRatio; canvas.height = h * devicePixelRatio;
    right = parseFloat(getComputedStyle(readout.parentElement).paddingLeft); label = right + (w < 700 ? 52 : 120); write();
  }).observe(canvas);
  document.fonts?.ready.then(write);
  new IntersectionObserver((seen, o) => { if (seen[0].isIntersecting) { o.disconnect(); play(); } }, { threshold: .5 }).observe(canvas);
})();
