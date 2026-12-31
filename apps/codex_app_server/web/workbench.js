// Kagiroi development workbench (issue #138).
// Every observation is a projection of the server's Task records. The page never
// invents Task state, approval, proof or success. Untrusted text is rendered with
// textContent only.
'use strict';
(() => {
  // ------------------------------------------------------------------ helpers
  const SVG = 'http://www.w3.org/2000/svg';
  const PROPS = new Set(['value', 'checked', 'indeterminate']);
  function h(tag, props, ...kids) {
    const el = document.createElement(tag);
    if (props) {
      for (const k in props) {
        const v = props[k];
        if (v == null || v === false) continue;
        if (k === 'class') el.className = v;
        else if (k === 'text') el.textContent = v;
        else if (k === 'on') for (const e in v) el.addEventListener(e, v[e]);
        else if (k === 'style') for (const p in v) el.style.setProperty(p, v[p]);
        else if (k === 'data') for (const d in v) el.dataset[d] = v[d];
        else if (PROPS.has(k)) el[k] = v;
        else el.setAttribute(k, v === true ? '' : String(v));
      }
    }
    return add(el, kids);
  }
  function add(el, kids) {
    for (const k of kids.flat(Infinity)) {
      if (k == null || k === false || k === '') continue;
      el.append(k instanceof Node ? k : String(k));
    }
    return el;
  }
  const ICON = {
    overview: 'r:3.5,3.5,7,8.5,2|r:13.5,3.5,7,5,2|r:13.5,11.5,7,9,2|r:3.5,15,7,5.5,2',
    tasks: 'M4 6.5l1.6 1.6L8.8 5|M12 6.5h8|M4 13.5l1.6 1.6 3.2-3.1|M12 13.5h8|M12 19h8|M5.6 19h.01',
    inbox: 'M3.5 13.5h4.6l1.6 2.5h4.6l1.6-2.5h4.6|M6 5.5h12l2.5 8V18a2 2 0 0 1-2 2H5.5a2 2 0 0 1-2-2v-4.5z',
    workspace: 'M12 3.8 3.8 8.2 12 12.6l8.2-4.4z|M3.8 12.3 12 16.7l8.2-4.4|M3.8 16.4 12 20.8l8.2-4.4',
    tools: 'r:3.5,8,17,12,2.5|M8.5 8V6.2a2 2 0 0 1 2-2h3a2 2 0 0 1 2 2V8|M3.5 13h17|M10 13v2h4v-2',
    settings: 'M4 7.5h8.5|M16.5 7.5H20|M4 16.5h3.5|M11.5 16.5H20|c:14.5,7.5,2|c:9.5,16.5,2',
    search: 'c:11,11,6.5|M20 20l-4.3-4.3',
    plus: 'M12 5v14|M5 12h14',
    stop: 'r:6.5,6.5,11,11,2',
    check: 'M5 12.5l4.5 4.5L19 7.5',
    x: 'M6.5 6.5l11 11|M17.5 6.5l-11 11',
    alert: 'M10.3 4.7 2.9 17.6A2 2 0 0 0 4.6 20.6h14.8a2 2 0 0 0 1.7-3L13.7 4.7a2 2 0 0 0-3.4 0z|M12 9.5v4|M12 17h.01',
    clock: 'c:12,12,8.5|M12 7.5V12l3 2',
    chevR: 'M9.5 6l6 6-6 6',
    chevD: 'M6 9.5l6 6 6-6',
    updown: 'M8 9.5l4-4 4 4|M8 14.5l4 4 4-4',
    panelL: 'r:3.5,4.5,17,15,2.5|M9.5 4.5v15',
    panelR: 'r:3.5,4.5,17,15,2.5|M14.5 4.5v15',
    diff: 'M14 3.5H7a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8.5z|M14 3.5v5h5|M12 10.5v5|M9.5 13h5|M9.5 17.5h5',
    branch: 'c:6.5,6,2|c:6.5,18,2|c:17.5,7.5,2|M6.5 8v8|M17.5 9.5a6 6 0 0 1-6 6H8.5',
    shield: 'M12 3.5 5 6.2v5.3c0 4.3 2.9 7.7 7 9 4.1-1.3 7-4.7 7-9V6.2z|M9 12l2 2 4-4',
    host: 'r:4,4,16,7,2|r:4,13,16,7,2|M8 7.5h.01|M8 16.5h.01',
    guest: 'r:3,4,18,12,2|M8.5 20h7|M12 16v4',
    terminal: 'r:3,4.5,18,15,2.5|M7.5 10l2.5 2-2.5 2|M12.5 14.5h4',
    activity: 'M3 12h3.5l2.5-6.5 5 13 2.5-6.5H21',
    plan: 'M9 6.5h11|M9 12h11|M9 17.5h11|M4.5 6.5h.01|M4.5 12h.01|M4.5 17.5h.01',
    external: 'M14 4.5h5.5V10|M19.5 4.5 11 13|M18 14v4.5a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 4 18.5v-11A1.5 1.5 0 0 1 5.5 6H10',
    copy: 'r:8.5,8.5,11.5,11.5,2|M15.5 8.5V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v7.5a2 2 0 0 0 2 2h2.5',
    more: 'C:6,12,1.3|C:12,12,1.3|C:18,12,1.3',
    sun: 'c:12,12,3.8|M12 2.8v1.9|M12 19.3v1.9|M4.9 4.9l1.3 1.3|M17.8 17.8l1.3 1.3|M2.8 12h1.9|M19.3 12h1.9|M4.9 19.1l1.3-1.3|M17.8 6.2l1.3-1.3',
    moon: 'M19.5 14.6A7.8 7.8 0 1 1 9.4 4.5a6.3 6.3 0 0 0 10.1 10.1z',
    auto: 'c:12,12,8.5|M12 3.5v17|M12 3.5a8.5 8.5 0 0 1 0 17',
    board: 'r:3.5,4.5,17,15,2.5|M9.2 4.5v15|M14.8 4.5v15',
    list: 'M4 7h16|M4 12h16|M4 17h16',
    refresh: 'M19.5 11A7.5 7.5 0 0 0 5.6 7.6|M4.5 4.5v3.6h3.6|M4.5 13a7.5 7.5 0 0 0 13.9 3.4|M19.5 19.5v-3.6h-3.6',
    lock: 'r:5,10.5,14,10,2.5|M8.2 10.5V8a3.8 3.8 0 0 1 7.6 0v2.5',
    plug: 'M9 3.5v4|M15 3.5v4|M6.5 7.5h11v3.5a5.5 5.5 0 0 1-11 0z|M12 16.5v4',
    box: 'M12 3.3 20 7.6v8.8L12 20.7l-8-4.3V7.6z|M4 7.6l8 4.4 8-4.4|M12 12v8.7',
    flask: 'M9.5 3.5h5|M10.3 3.5v5.8L5 18.2A1.6 1.6 0 0 0 6.4 20.6h11.2a1.6 1.6 0 0 0 1.4-2.4l-5.3-8.9V3.5|M7.6 14.5h8.8',
    back: 'M19 12H5|M11 6l-6 6 6 6',
    up: 'M12 19V5.5|M6 11.5l6-6 6 6',
    eye: 'M2.5 12s3.5-6.5 9.5-6.5 9.5 6.5 9.5 6.5-3.5 6.5-9.5 6.5S2.5 12 2.5 12z|c:12,12,2.8',
    undo: 'M9 14.5 4.5 10 9 5.5|M4.5 10H15a5 5 0 0 1 0 10h-3',
    file: 'M14 3.5H7a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8.5z|M14 3.5v5h5',
    log: 'M14 3.5H7a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8.5z|M14 3.5v5h5|M8.5 13h7|M8.5 16.5h5',
    info: 'c:12,12,8.5|M12 11v5|M12 7.8h.01',
    menu: 'M4 7h16|M4 12h16|M4 17h16',
    storage: 'M4 6.5c0-1.4 3.6-2.5 8-2.5s8 1.1 8 2.5-3.6 2.5-8 2.5-8-1.1-8-2.5z|M4 6.5v11c0 1.4 3.6 2.5 8 2.5s8-1.1 8-2.5v-11|M4 12c0 1.4 3.6 2.5 8 2.5s8-1.1 8-2.5',
    spark: 'M12 3.5c.6 3.9 2.6 5.9 6.5 6.5-3.9.6-5.9 2.6-6.5 6.5-.6-3.9-2.6-5.9-6.5-6.5 3.9-.6 5.9-2.6 6.5-6.5z',
    git: 'c:12,12,3.5|M3 12h5.5|M15.5 12H21',
    hash: 'M9.5 4 8 20|M16 4l-1.5 16|M4.5 9h15|M4 15h15',
    pause: 'r:6.5,5.5,3.5,13,1|r:14,5.5,3.5,13,1',
    gauge: 'M4.5 16.5a8 8 0 1 1 15 0|M12 12.5l3.5-3.5|c:12,13,1.2',
    queue: 'r:4,4,16,5,1.8|r:4,11.5,16,5,1.8|M8 20h8',
    expand: 'M14.5 4h5.5v5.5|M20 4l-6.5 6.5|M9.5 20H4v-5.5|M4 20l6.5-6.5',
    shrink: 'M13.5 10.5 20 4|M19 10.5h-5.5V5|M10.5 13.5 4 20|M5 13.5h5.5V19',
    keyboard: 'r:3,6,18,12,2|M7 10h.01|M11 10h.01|M15 10h.01|M7.5 14h9',
    trace: 'M4 6h8|M8 12h9|M6 18h11|M4 6v12',
    meter: 'M4 18a8 8 0 1 1 16 0|M12 18l4-5',
    globe: 'c:12,12,8.5|M3.5 12h17|M12 3.5c2.4 2.4 3.5 5.3 3.5 8.5s-1.1 6.1-3.5 8.5|M12 3.5C9.6 5.9 8.5 8.8 8.5 12s1.1 6.1 3.5 8.5',
    key: 'c:8,15.5,3.8|M10.8 12.7 19 4.5|M16 7.5l2.5 2.5|M13.8 9.7l2 2',
    hub: 'c:12,12,2.6|M3.8 12h5.6|M14.6 12h5.6|M6 7v10|M18 7v10',
    repo: 'M5 5.5A2 2 0 0 1 7 3.5h11v14H7a2 2 0 0 0-2 2z|M5 19.5a2 2 0 0 0 2 2h11v-4|M9 7.5h5',
    pr: 'c:6,6,2|c:6,18,2|c:18,18,2|M6 8v8|M18 16V9a2 2 0 0 0-2-2h-4|M14 4.5 11.5 7l2.5 2.5',
    pin: 'M15 4l5 5-5.5 5.5-1-3.5-3.5-1z|M9.5 14.5L4 20',
    reset: 'M4.5 12a7.5 7.5 0 1 0 2.6-5.7|M4.5 4.5v4h4',
    chevL: 'M14.5 6l-6 6 6 6',
    pen: 'M4.5 19.5l1-4.2L16.2 4.6a1.9 1.9 0 0 1 2.7 0l.5.5a1.9 1.9 0 0 1 0 2.7L8.7 18.5z|M14.2 6.6l3.2 3.2',
    air: 'r:3.5,5,17,14,2.5|M15.5 5v2.2|M15.5 10.4v3.2|M15.5 16.8V19|c:9,10.2,1.9|M6 15.8c.5-1.7 1.6-2.5 3-2.5s2.5.8 3 2.5',
  };
  function icon(name, size = 16, cls = '') {
    const s = document.createElementNS(SVG, 'svg');
    s.setAttribute('viewBox', '0 0 24 24');
    s.setAttribute('width', size);
    s.setAttribute('height', size);
    s.setAttribute('aria-hidden', 'true');
    s.setAttribute('focusable', 'false');
    s.setAttribute('class', 'i' + (cls ? ' ' + cls : ''));
    for (const part of (ICON[name] || ICON.info).split('|')) {
      let el;
      const kind = part.slice(0, 2);
      if (kind === 'c:' || kind === 'C:') {
        const [cx, cy, r] = part.slice(2).split(',');
        el = document.createElementNS(SVG, 'circle');
        el.setAttribute('cx', cx); el.setAttribute('cy', cy); el.setAttribute('r', r);
        if (kind === 'C:') { el.setAttribute('fill', 'currentColor'); el.setAttribute('stroke', 'none'); }
      } else if (kind === 'r:') {
        const [x, y, w, hh, rx] = part.slice(2).split(',');
        el = document.createElementNS(SVG, 'rect');
        el.setAttribute('x', x); el.setAttribute('y', y); el.setAttribute('width', w); el.setAttribute('height', hh); el.setAttribute('rx', rx || 0);
      } else {
        el = document.createElementNS(SVG, 'path');
        el.setAttribute('d', part);
        el.setAttribute('pathLength', '1');
      }
      s.append(el);
    }
    return s;
  }
  const enc = encodeURIComponent;
  const ID_RE = /^[A-Za-z0-9_.-]{1,128}$/;
  function fmtMs(ms) {
    if (!Number.isFinite(ms)) return '—';
    if (ms < 1000) return ms + ' ms';
    if (ms < 60000) return (ms / 1000).toFixed(ms < 10000 ? 1 : 0) + ' 秒';
    return Math.floor(ms / 60000) + ' 分 ' + Math.round((ms % 60000) / 1000) + ' 秒';
  }
  function fmtBytes(b) {
    if (!Number.isFinite(b)) return '—';
    if (b < 1024) return b + ' B';
    if (b < 1048576) return (b / 1024).toFixed(1) + ' KB';
    return (b / 1048576).toFixed(1) + ' MB';
  }
  const shortId = id => (id && id.length > 14 ? '…' + id.slice(-10) : id || '');
  // Request limits come from the server's /context (one contract with the
  // Task store); the page never assumes its own copy of them.
  const serverLimits = () => {
    const l = S.ctx && S.ctx.limits;
    return l && Number.isSafeInteger(l.max_request_body_bytes) && Number.isSafeInteger(l.max_proposal_diff_bytes) ? l : null;
  };
  const utf8Bytes = text => new TextEncoder().encode(text).length;
  const shortSha = s => (s ? String(s).slice(0, 10) : '—');
  const clock = t => new Date(t).toLocaleTimeString('ja-JP', { hour12: false });
  function hue(str) { let x = 7; for (const c of String(str)) x = (x * 31 + c.codePointAt(0)) >>> 0; return x % 360; }
  function avatar(name, lg) {
    const label = [...String(name || '?')][0].toUpperCase();
    return h('span', { class: 'avatar' + (lg ? ' lg' : ''), style: { '--av': `hsl(${hue(name)} 42% 50%)` }, 'aria-hidden': 'true', text: label });
  }
  // Replace a region's content; nodes that stay in the new content are not
  // detached, so their running animations and focus survive the update.
  // Scroll containers marked with data-scroll-key keep their position when a
  // newer record rebuilds them (a poll must not throw the reader to the top).
  function fill(el, key, build) {
    if (el._k === key) return false;
    el._k = key;
    const focus = el.contains(document.activeElement) ? focusSign(document.activeElement) : null;
    const scrolled = new Map();
    for (const c of el.querySelectorAll('[data-scroll-key]')) if (c.scrollTop || c.scrollLeft) scrolled.set(c.dataset.scrollKey, [c.scrollTop, c.scrollLeft]);
    const out = [].concat(build()).flat(Infinity).filter(x => x != null && x !== false).map(x => (x instanceof Node ? x : document.createTextNode(String(x))));
    const keep = new Set(out);
    for (const c of [...el.childNodes]) if (!keep.has(c)) c.remove();
    out.forEach((n, i) => { if (el.childNodes[i] !== n) el.insertBefore(n, el.childNodes[i] || null); });
    if (scrolled.size) for (const c of el.querySelectorAll('[data-scroll-key]')) { const at = scrolled.get(c.dataset.scrollKey); if (at) { c.scrollTop = at[0]; c.scrollLeft = at[1]; } }
    if (focus) refocus(el, focus);
    return true;
  }
  // The control that had the focus, as a redrawn region can find it again:
  // by its id, else by what it is and says.
  function focusSign(a) {
    return { id: a.id || null, tag: a.tagName, name: a.getAttribute('aria-label') || a.getAttribute('href') || a.textContent, at: typeof a.selectionStart === 'number' ? [a.selectionStart, a.selectionEnd] : null };
  }
  function refocus(root, sign) {
    if (root.contains(document.activeElement)) return;
    const same = sign.id ? document.getElementById(sign.id) : [...root.querySelectorAll('a,button,input,select,textarea,summary,[tabindex]')].find(x => x.tagName === sign.tag && (x.getAttribute('aria-label') || x.getAttribute('href') || x.textContent) === sign.name);
    if (!same || !root.contains(same)) return;
    same.focus({ preventScroll: true });
    if (sign.at && typeof same.setSelectionRange === 'function') { try { same.setSelectionRange(sign.at[0], sign.at[1]); } catch (_) { /* not a text field */ } }
  }

  // ------------------------------------------------------------------ motion
  // Animations only reflect differences between two server observations
  // (or a user's own interaction). They never stand in for progress.
  const MOTION = { prev: new Map(), seen: new Map() };
  const reduced = () => document.documentElement.classList.contains('reduce-motion') || window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  // Script-driven animations follow the same reduce-motion choice as CSS ones.
  const nativeAnimate = Element.prototype.animate;
  Element.prototype.animate = function (keyframes, options) {
    if (reduced()) options = typeof options === 'number' ? 1 : Object.assign({}, options, { duration: 1, delay: 0, iterations: 1 });
    return nativeAnimate.call(this, keyframes, options);
  };
  function delta(key, value) {
    const had = MOTION.prev.has(key), old = MOTION.prev.get(key);
    MOTION.prev.set(key, value);
    return had && old !== value ? { old } : null;
  }
  function freshKeys(scope, keys) {
    const prev = MOTION.seen.get(scope);
    MOTION.seen.set(scope, new Set(keys));
    return prev ? new Set(keys.filter(k => !prev.has(k))) : new Set();
  }
  function swapText(key, text, cls) {
    const d = delta('txt:' + key, text);
    const el = h('span', { class: 'swap' + (cls ? ' ' + cls : '') });
    if (d && d.old != null && !reduced()) {
      const out = h('span', { class: 'swap-out', 'aria-hidden': 'true', text: d.old });
      const inn = h('span', { class: 'swap-in', text });
      out.addEventListener('animationend', () => out.remove());
      el.append(out, inn);
      afterRender(() => {
        if (!el.isConnected) return;
        const ow = out.getBoundingClientRect().width, iw = inn.getBoundingClientRect().width;
        if (Math.abs(ow - iw) > 1) el.animate({ width: [ow + 'px', iw + 'px'] }, { duration: 460, easing: EQ });
      });
    } else el.append(h('span', { text }));
    return el;
  }
  // Running time as observed by this tab. The server records no start times,
  // so this is labelled as an observation, never as a recorded duration.
  const SINCE = new Map();
  function runSince(key, running) {
    if (!running) { SINCE.delete(key); return 0; }
    if (!SINCE.has(key)) SINCE.set(key, Date.now());
    return SINCE.get(key);
  }
  function fmtLive(ms) { const sec = ms / 1000; return sec < 10 ? sec.toFixed(1) + ' 秒' : sec < 60 ? Math.floor(sec) + ' 秒' : Math.floor(sec / 60) + ' 分 ' + (Math.floor(sec) % 60) + ' 秒'; }
  function liveTime(since) {
    return h('span', { class: 'live-time num', data: { since: String(since) }, title: 'このタブが実行中を観測してからの時間です（serverの記録ではありません）', text: fmtLive(Date.now() - since) });
  }
  // Countdowns to a server time (an invitation's expiry, the generation's
  // end, #449): the text on every tick, and one redraw once its threshold
  // (`flip`, else its end) has passed, so what depends on it changes too.
  function countDown(until, flip) {
    const data = { until: String(until), flip: String(flip == null ? until : flip) };
    if (Date.now() >= Number(data.flip)) data.flipped = '1';
    return h('b', { class: 'count-down num', data, text: KagiroiView.timeLeft(until - Date.now()) });
  }
  setInterval(() => {
    const now = Date.now();
    for (const el of document.querySelectorAll('.live-time')) el.textContent = fmtLive(now - Number(el.dataset.since));
    let redraw = false;
    for (const el of document.querySelectorAll('.count-down')) {
      el.textContent = KagiroiView.timeLeft(Number(el.dataset.until) - now);
      if (!el.dataset.flipped && now >= Number(el.dataset.flip)) { el.dataset.flipped = '1'; redraw = true; }
    }
    if (redraw) update();
  }, 100);
  function bump(el) {
    if (reduced()) return;
    el.classList.remove('bump');
    void el.offsetWidth;
    el.classList.add('bump');
  }
  function setCount(el, key, text, kind) {
    if (el.textContent === text) return;
    const had = MOTION.prev.has('cnt:' + key);
    MOTION.prev.set('cnt:' + key, text);
    if (kind === 'roll' && had && text && !reduced()) { el.replaceChildren(h('span', { class: 'roll', text })); return; }
    el.textContent = text;
    if (had && text) bump(el);
  }
  function spinner(size = 14) {
    const s = document.createElementNS(SVG, 'svg');
    s.setAttribute('viewBox', '0 0 16 16');
    s.setAttribute('width', size);
    s.setAttribute('height', size);
    s.setAttribute('class', 'rays');
    s.setAttribute('aria-hidden', 'true');
    for (let i = 0; i < 8; i++) {
      const a = (i * Math.PI) / 4, l = document.createElementNS(SVG, 'line');
      l.setAttribute('x1', (8 + 3.3 * Math.cos(a)).toFixed(2)); l.setAttribute('y1', (8 + 3.3 * Math.sin(a)).toFixed(2));
      l.setAttribute('x2', (8 + 6.4 * Math.cos(a)).toFixed(2)); l.setAttribute('y2', (8 + 6.4 * Math.sin(a)).toFixed(2));
      l.style.setProperty('animation-delay', (-(8 - i) * 100) + 'ms');
      s.append(l);
    }
    return s;
  }
  // Height animation for <details>, keeping native semantics and keyboard use.
  function smoothDetails(det) {
    det.addEventListener('click', e => {
      const summary = e.target.closest('summary');
      if (!summary || summary.parentElement !== det || reduced()) return;
      e.preventDefault();
      if (det._anim) det._anim.cancel();
      const from = det.getBoundingClientRect().height;
      det.style.setProperty('overflow', 'hidden');
      const body = [...det.children].filter(c => c !== summary);
      if (!det.open) {
        det.open = true;
        const to = det.getBoundingClientRect().height;
        det._anim = det.animate({ height: [from + 'px', to + 'px'] }, { duration: 380, easing: 'cubic-bezier(.22,1,.36,1)' });
        body.forEach(b => b.animate({ opacity: [0, 1] }, { duration: 240, easing: 'ease' }));
      } else {
        det.classList.add('closing');
        const to = summary.getBoundingClientRect().height + (det.getBoundingClientRect().height - det.clientHeight) + parseFloat(getComputedStyle(det).paddingTop) + parseFloat(getComputedStyle(det).paddingBottom);
        det._anim = det.animate({ height: [from + 'px', to + 'px'] }, { duration: 320, easing: 'cubic-bezier(.22,1,.36,1)' });
        body.forEach(b => b.animate({ opacity: [1, 0] }, { duration: 200, easing: 'ease', fill: 'forwards' }));
        det._anim.onfinish = () => { det.open = false; det.classList.remove('closing'); body.forEach(b => b.getAnimations().forEach(a => a.cancel())); };
      }
      det._anim.addEventListener('finish', () => { det.style.removeProperty('overflow'); det._anim = null; });
      det._anim.addEventListener('cancel', () => { det.classList.remove('closing'); });
    });
    return det;
  }
  // One shared size watcher. Elements that have left the page are dropped on
  // every update, so parts that are rebuilt never pile up observers.
  const SIZE = new Map();
  const SIZE_RO = window.ResizeObserver ? new ResizeObserver(entries => { for (const e of entries) { const fn = SIZE.get(e.target); if (fn) { try { fn(); } catch (_) { /* element already gone */ } } } }) : null;
  function watchSize(el, fn) { if (!SIZE_RO || !el) return; SIZE.set(el, fn); SIZE_RO.observe(el); }
  function sweepSize() { if (!SIZE_RO) return; for (const el of [...SIZE.keys()]) if (!el.isConnected) { SIZE_RO.unobserve(el); SIZE.delete(el); } }
  // ---- Segmented control: variants tray | buttons | underline. The selection
  // is a separate pill whose leading edge travels faster than its trailing
  // edge; a choice is made on press.
  function segmented(o) {
    const variant = o.variant || 'tray', size = o.size || 'sm', tabs = !!o.tabs;
    const root = h('div', { class: 'segc' + (o.cls ? ' ' + o.cls : ''), data: { variant, size } });
    const scroller = h('div', { class: 'segc-scroller' });
    const track = h('div', { class: 'segc-track', role: tabs ? 'tablist' : 'radiogroup', 'aria-label': o.label });
    const pill = h('span', { class: 'segc-pill', 'aria-hidden': 'true' });
    track.append(pill);
    scroller.append(track);
    root.append(scroller);
    let value = o.value, lastIdx = -1, ready = false;
    const opts = o.options.map(op => {
      const count = h('span', { class: 'segc-count num' });
      const extra = h('span', { class: 'segc-extra' });
      const b = h('button', {
        type: 'button', class: 'segc-opt', role: tabs ? 'tab' : 'radio', disabled: !!op.disabled, title: op.title || null,
        id: o.idPrefix ? o.idPrefix + op.id : null, 'aria-controls': o.controls || null, data: { id: op.id },
      }, h('span', { class: 'segc-content' }, op.icon ? h('span', { class: 'segc-icon' }, icon(op.icon, 14)) : null, h('span', { class: 'segc-label', text: op.label }), count, extra, op.badge ? h('span', { class: 'segc-badge', text: op.badge }) : null));
      if (op.count == null) count.hidden = true; else count.textContent = String(op.count);
      track.append(b);
      return { op, b, count, extra };
    });
    const idx = id => opts.findIndex(x => x.op.id === id);
    function place(instant) {
      const i = idx(value), cur = opts[i];
      if (!cur || !cur.b.offsetWidth) { pill.style.setProperty('opacity', '0'); return; }
      const inset = variant === 'underline' ? parseFloat(getComputedStyle(cur.b).paddingLeft) || 0 : 0;
      const left = cur.b.offsetLeft + inset, right = track.clientWidth - (cur.b.offsetLeft + cur.b.offsetWidth) + inset;
      if (instant || !ready || reduced()) pill.classList.add('instant');
      if (lastIdx >= 0 && i !== lastIdx) pill.dataset.dir = i > lastIdx ? 'right' : 'left';
      pill.style.setProperty('left', left + 'px');
      pill.style.setProperty('right', right + 'px');
      pill.style.setProperty('opacity', '1');
      lastIdx = i;
      if (pill.classList.contains('instant')) requestAnimationFrame(() => requestAnimationFrame(() => { pill.classList.remove('instant'); ready = true; }));
    }
    function paint() {
      for (const x of opts) {
        const on = x.op.id === value;
        x.b.setAttribute(tabs ? 'aria-selected' : 'aria-checked', on ? 'true' : 'false');
        x.b.tabIndex = on ? 0 : -1;
        if (on) x.b.dataset.active = ''; else delete x.b.dataset.active;
      }
    }
    function select(id, quiet) {
      if (id === value) return;
      const x = opts[idx(id)];
      if (!x || x.b.disabled) return;
      value = id;
      paint();
      place();
      if (!quiet && o.onChange) o.onChange(id);
    }
    // Press picks; keep the pointer down and drag to glide the pill across.
    let dragging = false;
    track.addEventListener('pointerdown', e => {
      const b = e.target.closest('.segc-opt');
      if (!b || b.disabled || e.button !== 0) return;
      root.dataset.pressing = '';
      dragging = e.pointerType !== 'touch';
      if (dragging) try { track.setPointerCapture(e.pointerId); } catch (_) { /* not capturable */ }
      select(b.dataset.id);
    });
    track.addEventListener('pointermove', e => {
      if (!dragging) return;
      const hit = opts.find(x => { const r = x.b.getBoundingClientRect(); return !x.b.disabled && e.clientX >= r.left - 4 && e.clientX <= r.right + 4; });
      if (hit) select(hit.op.id);
    });
    for (const ev of ['pointerup', 'pointercancel', 'lostpointercapture']) track.addEventListener(ev, () => { dragging = false; delete root.dataset.pressing; });
    track.addEventListener('click', e => { const b = e.target.closest('.segc-opt'); if (b && !b.disabled) select(b.dataset.id); });
    track.addEventListener('keydown', e => {
      const keys = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1, Home: 'first', End: 'last' };
      if (!(e.key in keys)) return;
      e.preventDefault();
      const live = opts.filter(x => !x.b.disabled);
      if (!live.length) return;
      let n = live.findIndex(x => x.op.id === value);
      const k = keys[e.key];
      n = k === 'first' ? 0 : k === 'last' ? live.length - 1 : (n + k + live.length) % live.length;
      select(live[n].op.id);
      live[n].b.focus();
      live[n].b.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    });
    const fade = () => {
      const max = scroller.scrollWidth - scroller.clientWidth;
      root.style.setProperty('--fl', scroller.scrollLeft > 1 ? '18px' : '0px');
      root.style.setProperty('--fr', scroller.scrollLeft < max - 1 ? '18px' : '0px');
    };
    scroller.addEventListener('scroll', fade, { passive: true });
    watchSize(track, () => { place(true); fade(); });
    paint();
    requestAnimationFrame(() => { place(true); fade(); });
    root.seg = {
      get value() { return value; },
      set: (id, quiet = true) => select(id, quiet),
      place: () => place(),
      button: id => (opts[idx(id)] || {}).b,
      count(id, text) {
        const x = opts[idx(id)];
        if (!x) return;
        const t = text == null || text === '' ? '' : String(text);
        if (x.count.dataset.v === t) return;
        const first = x.count.dataset.v == null;
        x.count.dataset.v = t;
        x.count.hidden = !t;
        x.count.replaceChildren(h('span', { class: first || reduced() ? null : 'segc-in', text: t }));
      },
      extra(id, node) { const x = opts[idx(id)]; if (x) x.extra.replaceChildren(...[].concat(node || [])); },
      disable(id, on, title) { const x = opts[idx(id)]; if (!x) return; x.b.disabled = !!on; x.b.title = title || ''; },
    };
    return root;
  }

  // ---- Combobox: a text field over a grouped list. Typing filters and marks
  // the match, the active row is a sliding highlight, picks become chips
  // (multiple) or the field's text (single).
  let CBX_N = 0;
  function combobox(o) {
    const uid = 'cbx' + (++CBX_N);
    const multiple = !!o.multiple;
    let values = multiple ? [...(o.value || [])] : [];
    let picked = !multiple && o.labelled ? (o.value || '') : null;
    const labelOf = v => { const it = o.options().flatMap(g => g.items).find(x => x.value === v); return it ? it.label : v; };
    let open = false, active = -1, rows = [], shown = [], armed = false, rendered = false;
    const input = h('input', {
      class: 'cbx-input' + (o.mono ? ' mono' : ''), id: o.id || uid + '-in', type: 'text', role: 'combobox', autocomplete: 'off', spellcheck: 'false',
      'aria-expanded': 'false', 'aria-controls': uid + '-list', 'aria-autocomplete': 'list', placeholder: o.placeholder || '',
      maxlength: o.maxlength || null, 'aria-describedby': o.describedBy || null, 'aria-label': o.ariaLabel || null, disabled: !!o.disabled,
    });
    if (!multiple && o.value != null) input.value = o.labelled ? labelOf(o.value) : o.value;
    const chips = h('ul', { class: 'cbx-chips', role: 'list', 'aria-label': '選択済み' });
    const inner = h('div', { class: 'cbx-inner' }, multiple ? chips : null, input);
    const glyph = icon('chevD', 16, 'cbx-glyph');
    const toggle = h('button', { type: 'button', class: 'cbx-toggle', tabindex: '-1', 'aria-label': '候補を開く', disabled: !!o.disabled }, glyph);
    const field = h('div', { class: 'cbx-field' }, inner, toggle);
    const hl = h('span', { class: 'cbx-hl', 'aria-hidden': 'true' });
    const listInner = h('div', { class: 'cbx-list-inner' });
    const list = h('div', { class: 'cbx-list', id: uid + '-list', role: 'listbox', 'aria-multiselectable': multiple ? 'true' : null, 'aria-label': o.listLabel || o.ariaLabel || '候補' }, hl, listInner);
    const countEl = h('span', { class: 'cbx-count' });
    const foot = h('div', { class: 'cbx-foot', 'aria-hidden': 'true' }, multiple ? countEl : h('span', { text: o.footNote || '' }), h('span', { class: 'grow' }),
      h('span', { class: 'cbx-keys' }, h('kbd', { text: '↑' }), h('kbd', { text: '↓' }), h('span', { text: '移動' }), h('kbd', { text: '↵' }), h('span', { text: multiple ? '切替' : '選択' })));
    const pop = h('div', { class: 'cbx-pop', hidden: true }, list, foot);
    const live = h('span', { class: 'sr', 'aria-live': 'polite' });
    const root = h('div', { class: 'cbx' + (o.cls ? ' ' + o.cls : ''), data: { open: 'false' } }, field, pop, live);
    const norm = s => String(s).toLowerCase();
    function mark(text, q) {
      if (!q) return [text];
      const out = [], t = norm(text), nq = norm(q);
      let i = 0, j;
      while ((j = t.indexOf(nq, i)) >= 0) { if (j > i) out.push(text.slice(i, j)); out.push(h('span', { class: 'cbx-mark', text: text.slice(j, j + q.length) })); i = j + q.length; }
      if (i < text.length) out.push(text.slice(i));
      return out;
    }
    const more = h('li', { class: 'cbx-chip cbx-more', 'aria-hidden': 'true' }, h('span', { class: 'cbx-chip-body' }, '+', h('span', { class: 'cbx-roll' })));
    function foldChips() {
      if (!multiple) return;
      const list = [...chips.children].filter(c => c !== more && !c.dataset.leaving);
      list.forEach(c => c.classList.remove('cbx-folded'));
      more.remove();
      if (open || root.contains(document.activeElement) || list.length < 2) { delete root.dataset.folded; return; }
      root.dataset.folded = '';
      const top = list[0].offsetTop;
      let hidden = list.filter(c => c.offsetTop > top + 2);
      if (!hidden.length) { delete root.dataset.folded; return; }
      chips.append(more);
      while (more.offsetTop > top + 2 && hidden.length < list.length) { const vis = list.filter(c => !c.classList.contains('cbx-folded') && !hidden.includes(c)); hidden.unshift(vis[vis.length - 1]); }
      hidden.forEach(c => c.classList.add('cbx-folded'));
      const roll = more.querySelector('.cbx-roll');
      const n = String(hidden.length);
      if (roll.textContent !== n) roll.replaceChildren(h('span', { class: roll.textContent ? 'roll' : null, text: n }));
      if (more.offsetTop > top + 2) more.remove();
    }
    function sizeField() {
      foldChips();
      const to = inner.scrollHeight;
      if (Math.abs((parseFloat(field.style.height) || 0) - to) > 0.5) field.style.setProperty('height', to + 'px');
    }
    function chipEl(v) {
      const opt = (o.options() .flatMap(g => g.items)).find(x => x.value === v);
      const label = opt ? opt.label : v;
      const x = h('button', { type: 'button', class: 'cbx-chip-x', tabindex: '-1', 'aria-label': label + ' を外す' }, icon('x', 12));
      x.addEventListener('mousedown', e => e.preventDefault());
      x.addEventListener('click', () => remove(v));
      return h('li', { class: 'cbx-chip', data: { v } }, h('span', { class: 'cbx-chip-body' }, opt && opt.avatar ? h('span', { class: 'cbx-av', text: opt.avatar }) : null, h('span', { class: 'cbx-chip-label' + (o.mono ? ' mono' : ''), title: label, text: label }), x));
    }
    function renderChips(enterV) {
      if (!multiple) return;
      const have = new Map([...chips.children].filter(c => !c.dataset.leaving).map(c => [c.dataset.v, c]));
      for (const v of values) if (!have.has(v)) {
        const c = chipEl(v);
        if (v === enterV && !reduced()) c.classList.add('cbx-enter');
        chips.append(c);
        if (c.classList.contains('cbx-enter')) requestAnimationFrame(() => requestAnimationFrame(() => c.classList.remove('cbx-enter')));
      }
      requestAnimationFrame(sizeField);
    }
    function remove(v) {
      if (!values.includes(v)) return;
      values = values.filter(x => x !== v);
      const c = [...chips.children].find(x => x.dataset.v === v && !x.dataset.leaving);
      if (c) {
        if (reduced()) c.remove();
        else { c.dataset.leaving = ''; setTimeout(() => { c.classList.add('cbx-leave'); }, 160); setTimeout(() => { c.remove(); sizeField(); }, 460); }
      }
      armed = false;
      live.textContent = v + ' を外しました';
      changed();
      if (open) render();
    }
    function changed() {
      if (multiple) setCount(countEl, uid, values.length + ' 件選択', 'roll');
      input.setCustomValidity('');
      if (o.onChange) o.onChange(multiple ? [...values] : picked != null ? picked : input.value);
    }
    function pick(i) {
      const r = shown[i];
      if (!r) return;
      if (r.create) {
        const v = r.value;
        if (multiple) { if (!values.includes(v)) { values.push(v); renderChips(v); } input.value = ''; live.textContent = v + ' を追加しました'; }
        else { input.value = v; close(); }
        changed();
        if (open) render();
        return;
      }
      if (multiple) {
        if (values.includes(r.value)) remove(r.value);
        else { values.push(r.value); renderChips(r.value); live.textContent = r.label + ' を選択しました'; changed(); }
        input.value = '';
        render();
      } else { if (picked != null) { picked = r.value; input.value = r.label; } else input.value = r.value; live.textContent = r.label + ' を選択しました'; changed(); close(); }
    }
    function setActive(i, instant) {
      active = i;
      rows.forEach((el, j) => { if (j === i) el.dataset.active = ''; else delete el.dataset.active; });
      const cur = rows[i];
      if (!cur) { hl.style.setProperty('opacity', '0'); input.removeAttribute('aria-activedescendant'); return; }
      if (instant) hl.classList.add('instant');
      hl.style.setProperty('transform', `translateY(${cur.offsetTop}px)`);
      hl.style.setProperty('height', cur.offsetHeight + 'px');
      hl.style.setProperty('opacity', '1');
      if (instant) requestAnimationFrame(() => hl.classList.remove('instant'));
      input.setAttribute('aria-activedescendant', cur.id);
      const top = cur.offsetTop, bottom = top + cur.offsetHeight;
      if (top < list.scrollTop + 4) list.scrollTop = Math.max(0, top - 28);
      else if (bottom > list.scrollTop + list.clientHeight - 4) list.scrollTop = bottom - list.clientHeight + 4;
    }
    function render() {
      const q = input.value.trim();
      const groups = o.options();
      const before = rendered ? list.getBoundingClientRect().height : 0;
      listInner.replaceChildren();
      rows = []; shown = [];
      const isSingleValue = !multiple && q && groups.some(g => g.items.some(x => (picked != null ? x.label : x.value) === q));
      const filter = multiple || !isSingleValue ? q : '';
      for (const g of groups) {
        const items = g.items.filter(x => !filter || norm(x.label + ' ' + (x.hint || '') + ' ' + x.value).includes(norm(filter)));
        if (!items.length) continue;
        const gid = uid + '-g' + listInner.children.length;
        const box = h('div', { class: 'cbx-group', role: 'group', 'aria-labelledby': g.label ? gid : null });
        if (g.label) box.append(h('div', { class: 'cbx-group-label', id: gid, text: g.label }));
        for (const x of items) {
          const sel = multiple ? values.includes(x.value) : picked != null ? picked === x.value : input.value === x.value;
          const i = shown.length;
          const row = h('div', { class: 'cbx-opt', id: uid + '-o' + i, role: 'option', 'aria-selected': sel ? 'true' : 'false', 'aria-disabled': x.disabled ? 'true' : null, title: x.title || null },
            x.avatar ? h('span', { class: 'cbx-av', 'aria-hidden': 'true', text: x.avatar }) : x.icon ? h('span', { class: 'cbx-ico' }, icon(x.icon, 14)) : null,
            h('span', { class: 'cbx-text' }, h('span', { class: 'cbx-name' + (o.mono ? ' mono' : '') }, mark(x.label, filter)), x.hint ? h('span', { class: 'cbx-hint' }, mark(x.hint, filter)) : null),
            icon('check', 16, 'cbx-check'));
          row.addEventListener('mousedown', e => e.preventDefault());
          row.addEventListener('mousemove', () => { if (active !== i) setActive(i); });
          row.addEventListener('click', () => { if (!x.disabled) pick(i); });
          rows.push(row); shown.push(x);
          box.append(row);
        }
        listInner.append(box);
      }
      const exact = groups.some(g => g.items.some(x => norm(x.value) === norm(q))) || (multiple && values.some(v => norm(v) === norm(q)));
      if (!shown.length) listInner.append(h('div', { class: 'cbx-empty', text: q ? '「' + q + '」に一致する候補はありません' : (o.emptyText || '候補はありません') }));
      if (o.creatable && q && !exact && (!o.validate || o.validate(q))) {
        const i = shown.length;
        const row = h('div', { class: 'cbx-opt cbx-create', id: uid + '-o' + i, role: 'option', 'aria-selected': 'false' }, h('span', { class: 'cbx-ico' }, icon('plus', 14)), h('span', { class: 'cbx-text' }, h('span', { class: 'cbx-name' }, (o.createText || (v => '「' + v + '」を追加'))(q))));
        row.addEventListener('mousedown', e => e.preventDefault());
        row.addEventListener('mousemove', () => { if (active !== i) setActive(i); });
        row.addEventListener('click', () => pick(i));
        rows.push(row); shown.push({ create: true, value: q, label: q });
        listInner.append(row);
      }
      const sel = !multiple ? shown.findIndex(x => (picked != null ? x.value === picked : x.value === input.value)) : -1;
      setActive(rows.length ? Math.max(0, Math.min(active < 0 ? (sel >= 0 ? sel : 0) : active, rows.length - 1)) : -1, true);
      if (rendered && open && !reduced()) {
        const after = list.getBoundingClientRect().height;
        if (Math.abs(after - before) > 1) list.animate({ height: [before + 'px', after + 'px'] }, { duration: 300, easing: EQ });
      }
      rendered = true;
    }
    function openPop() {
      if (open || input.disabled) return;
      open = true; active = -1; rendered = false;
      root.dataset.open = 'true';
      input.setAttribute('aria-expanded', 'true');
      toggle.setAttribute('aria-label', '候補を閉じる');
      pop.hidden = false;
      pop.classList.remove('cbx-closing');
      render();
      if (!reduced()) pop.animate([{ opacity: 0, transform: 'translateY(-4px) scale(.98)' }, { opacity: 1, transform: 'none' }], { duration: 240, easing: EQ });
    }
    function close() {
      if (!open) return;
      open = false; armed = false;
      root.dataset.open = 'false';
      input.setAttribute('aria-expanded', 'false');
      input.removeAttribute('aria-activedescendant');
      toggle.setAttribute('aria-label', '候補を開く');
      for (const c of chips.children) delete c.dataset.armed;
      if (reduced()) { pop.hidden = true; return; }
      const a = pop.animate([{ opacity: 1, transform: 'none' }, { opacity: 0, transform: 'translateY(-2px) scale(.99)' }], { duration: 140, easing: 'ease-out' });
      a.onfinish = () => { if (!open) pop.hidden = true; };
    }
    input.addEventListener('focus', () => { openPop(); sizeField(); });
    input.addEventListener('mousedown', () => { if (!open) openPop(); });
    input.addEventListener('input', () => {
      armed = false;
      for (const c of chips.children) delete c.dataset.armed;
      active = -1;
      if (!open) openPop(); else render();
      sizeField();
      if (!multiple) changed();
    });
    input.addEventListener('keydown', e => {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        if (!open) { openPop(); return; }
        setActive(Math.max(0, Math.min(rows.length - 1, active + (e.key === 'ArrowDown' ? 1 : -1))));
      } else if (e.key === 'Enter') {
        if (open && rows[active]) { e.preventDefault(); pick(active); }
      } else if (e.key === 'Escape') {
        if (open) { e.preventDefault(); e.stopPropagation(); close(); }
      } else if (e.key === 'Tab') close();
      else if (e.key === 'Backspace' && multiple && !input.value && values.length) {
        const last = [...chips.children].filter(c => !c.dataset.leaving).pop();
        if (!last) return;
        e.preventDefault();
        if (armed) remove(last.dataset.v);
        else { armed = true; last.dataset.armed = ''; live.textContent = last.dataset.v + ' · もう一度Backspaceで外します'; }
      }
    });
    input.addEventListener('blur', () => setTimeout(() => { if (!root.contains(document.activeElement)) { close(); sizeField(); } }, 0));
    toggle.addEventListener('mousedown', e => e.preventDefault());
    toggle.addEventListener('click', () => { if (open) close(); else { input.focus(); openPop(); } });
    field.addEventListener('mousedown', e => { if (e.target === field || e.target === inner) { e.preventDefault(); input.focus(); } });
    renderChips();
    if (multiple) setCount(countEl, uid, values.length + ' 件選択');
    requestAnimationFrame(sizeField);
    watchSize(inner, () => sizeField());
    root.cbx = {
      input,
      get value() { return multiple ? [...values] : picked != null ? picked : input.value; },
      set(v) { if (multiple) { values = [...v]; chips.replaceChildren(); renderChips(); setCount(countEl, uid, values.length + ' 件選択'); } else if (picked != null) { picked = v; input.value = labelOf(v); } else input.value = v; if (open) render(); },
      refresh() { if (open) render(); },
      disable(on, title) { input.disabled = !!on; toggle.disabled = !!on; root.title = title || ''; if (on) close(); },
    };
    return root;
  }

  // ---- Request composer: a soft drifting glow, a welcome line with starters,
  // and a conversation. With an agent adapter the text becomes an agent Task;
  // without one the reply states that nothing was recorded and offers to carry
  // the draft into a patch request. It never imitates an answer.
  function requestAssistant(onCarry) {
    const msgs = h('div', { class: 'wa-msgs', 'aria-live': 'polite' });
    const ta = h('textarea', { rows: 1, placeholder: '依頼を書く…（例: hello_world の hotload 後に画面が更新されない原因を調べて直す）', 'aria-label': '自然文の依頼', dir: 'auto' });
    if (S.ui.nlDraft) ta.value = S.ui.nlDraft;
    const send = h('button', { class: 'wa-send', type: 'submit', 'aria-label': '送る' }, icon('up', 15));
    const newBtn = h('button', { class: 'wa-new', type: 'button', 'aria-label': '新しい依頼', title: '新しい依頼', tabindex: '-1' }, icon('plus', 15));
    const failed = (S.tasks || []).find(t => ['failed', 'quarantined', 'rolled_back'].includes(t.state));
    const starters = [
      { label: '検証の失敗を直す', text: '〈service〉 の 〈検証〉 が失敗する原因を調べて直す。完了条件: 修正前は失敗し、修正後に成功すること。' },
      { label: '画面の不具合を直す', text: 'hello_world で 〈操作〉 のあと画面が 〈期待する表示〉 にならない不具合を直す。' },
      failed ? { label: '失敗したTaskをやり直す', text: '「' + failed.request.intent + '」をやり直す。前回の失敗理由: ' + (failed.terminal_reason || '記録なし') } : { label: '性能を改善する', text: '〈service〉 の 〈処理〉 が遅い原因を調べ、結果を変えずに改善する。' },
      { label: '変更を小さく分ける', text: '〈変更〉 を、検証できる小さな単位に分けて順に直す。' },
    ];
    const welcome = h('div', { class: 'wa-welcome' }, h('h2', { text: 'どんな不具合を、どこまで直しますか？' }),
      h('div', { class: 'wa-chips' }, starters.map(s => h('button', { class: 'wa-chip', type: 'button', title: '下書きに入れる（送信はしません）', on: { click: () => { ta.value = s.text; setNlDraft(ta.value); grow(); sync(); ta.focus(); const a = ta.value.indexOf('〈'); if (a >= 0) ta.setSelectionRange(a, ta.value.indexOf('〉', a) + 1); } } }, s.label))));
    const content = h('div', { class: 'wa-content' }, welcome, msgs);
    const glow = h('div', { class: 'wa-glow', 'aria-hidden': 'true' }, h('span', { class: 'wa-blob pink' }), h('span', { class: 'wa-blob violet' }), h('span', { class: 'wa-blob blue' }));
    // Composer tools: what to add, the model and its effort, request templates.
    const pop = (anchor, panel) => popover(anchor, panel, { above: true, width: panel.classList.contains('mpc') ? 320 : 280 });
    const addBtn = h('button', { type: 'button', class: 'ccc-icon', 'aria-label': '追加', title: '追加', on: { click: e => pop(e.currentTarget, h('div', { class: 'ccc-menu', role: 'menu' }, h('div', { class: 'ccc-menu-title', text: '追加' }),
      h('button', { type: 'button', role: 'menuitem', class: 'ccc-opt', on: { click: () => { closeOverlay(); onCarry(ta.value.trim()); } } }, icon('diff', 15), h('span', null, h('b', { text: 'patchを持ち込む' }), h('small', { text: 'この文を依頼内容にしてpatch依頼へ' }))),
      h('button', { type: 'button', role: 'menuitem', class: 'ccc-opt', disabled: true }, icon('file', 15), h('span', null, h('b', { text: 'ファイルを添付' }), h('small', { text: '添付は未実装です' }))))) } }, icon('plus', 16));
    const approval = h('span', { class: 'ccc-approval', title: 'agentは隔離コピーだけを変更します。検証が成立するとレビュー待ちで止まり、承認するまで原本は変わりません' }, icon('shield', 14), '反映の前に必ず承認');
    // Model and reasoning effort. The chip shows what this request will pin;
    // the panel puts effort first on a slider and the model one step away.
    // Choices come only from /context agent_models (the installed CLI's own
    // list), and the choice shown is pinned like the verification profile.
    if (agentAvailable()) S.ui.nlModel = KagiroiView.shownModel(S.ctx, S.ui.nlModel);
    const chipModel = h('span', { class: 'ccc-model-name' });
    const chipEffort = h('span', { class: 'ccc-model-v' });
    const modelBtn = h('button', { type: 'button', class: 'ccc-model', 'aria-haspopup': 'dialog', 'aria-expanded': 'false', on: { click: e => openModelPicker(e.currentTarget, S.ui.nlModel, chosen => { S.ui.nlModel = chosen; paintModelChip(1); }, modelNote) } }, chipModel, chipEffort, icon('chevD', 12));
    const modelNote = h('div', { class: 'ccc-model-note', role: 'status', 'aria-live': 'polite' });
    function paintModelChip(dir) {
      const choices = KagiroiView.modelChoices(S.ctx, S.ui.nlModel), shown = choices.shown;
      const named = shown ? (choices.models.find(m => m.id === shown.id) || { name: shown.id }).name : null;
      modelBtn.title = shown ? (shown.origin === 'cli_default' ? agentEntry().product + 'の既定' : '選んだモデル') + '（この依頼に固定）: ' + shown.id + ' · ' + shown.reasoning_effort : choices.available ? 'モデルと思考量を選んでください（このagentは既定を示していません）' : 'モデルの一覧を取得できません: ' + choices.reason;
      chipModel.textContent = named || (choices.available ? 'モデルを選択' : 'モデル未取得');
      rollValue(chipEffort, shown ? shown.reasoning_effort : '', dir);
    }
    paintModelChip(0);
    const libBtn = h('button', { type: 'button', class: 'ccc-icon', 'aria-label': '依頼テンプレート', title: '依頼テンプレート', on: { click: e => openLibrary(e.currentTarget) } }, icon('plan', 16));
    function openLibrary(anchor) {
      let cur = 0;
      const vals = {};
      const panel = h('div', { class: 'plc', role: 'dialog', 'aria-label': '依頼テンプレート' });
      const paint = () => {
        const tp = starters[cur];
        const vars = [...new Set([...tp.text.matchAll(/〈([^〉]+)〉/g)].map(m => m[1]))];
        const filled = vars.filter(v => (vals[tp.label + v] || '').trim()).length;
        const assembled = tp.text.replace(/〈([^〉]+)〉/g, (m, v) => (vals[tp.label + v] || '').trim() || m);
        const sentence = tp.text.split(/(〈[^〉]+〉)/).map(part => { const m = part.match(/^〈([^〉]+)〉$/); if (!m) return part; const k = tp.label + m[1]; const inp = h('input', { class: 'plc-var', placeholder: m[1], value: vals[k] || '', size: Math.max(4, (vals[k] || m[1]).length + 1), on: { input: e2 => { vals[k] = e2.target.value; e2.target.size = Math.max(4, e2.target.value.length + 1); const pv = panel.querySelector('.plc-preview'); if (pv) pv.textContent = tp.text.replace(/〈([^〉]+)〉/g, (mm, vv) => (vals[tp.label + vv] || '').trim() || mm); const c2 = panel.querySelector('.plc-count'); if (c2) c2.textContent = vars.filter(v => (vals[tp.label + v] || '').trim()).length + ' / ' + vars.length + ' 入力'; } } }); return inp; });
        panel.replaceChildren(
          h('div', { class: 'plc-side' }, h('div', { class: 'plc-side-h' }, 'テンプレート ', h('span', { class: 'muted', text: String(starters.length) })), starters.map((x, i) => h('button', { type: 'button', class: 'plc-item' + (i === cur ? ' on' : ''), on: { click: () => { cur = i; paint(); } } }, h('span', { text: x.label })))),
          h('div', { class: 'plc-main' }, h('div', { class: 'plc-main-h' }, h('b', { text: tp.label }), h('span', { class: 'grow' }), h('span', { class: 'plc-count', text: filled + ' / ' + vars.length + ' 入力' })),
            h('div', { class: 'plc-sentence' }, sentence),
            h('div', { class: 'plc-label', text: 'できあがり' }), h('div', { class: 'plc-preview', text: assembled }),
            h('div', { class: 'plc-foot' }, h('span', { class: 'grow' }), h('button', { type: 'button', class: 'plc-use', on: { click: () => { ta.value = panel.querySelector('.plc-preview').textContent; setNlDraft(ta.value); closeOverlay(); grow(); sync(); ta.focus(); } } }, '使う', icon('chevR', 13)))));
      };
      paint();
      popover(anchor, panel, { above: true, width: 560, dx: -200, items: '.plc-item', focus: panel.querySelector('.plc-var') || panel.querySelector('.plc-item') });
    }
    const repoName = S.ctx && S.ctx.repository ? S.ctx.repository.split('/').filter(Boolean).pop() : 'repository';
    // Files or directories the agent may change; the server rejects anything else.
    const scope = h('input', { class: 'ccc-scope mono', type: 'text', value: typeof S.ui.nlScope === 'string' ? S.ui.nlScope : 'src tests', 'aria-label': '変更してよい範囲（空白区切りのpath）', title: '変更してよいファイル・ディレクトリ（空白区切り）。範囲外の変更はserverが拒否します', spellcheck: 'false', autocomplete: 'off', on: { input: e => { setNlScope(e.target.value); meets._paint(); } } });
    // Verification profile: the canonical cycle when the server offers it.
    // The choice shown is pinned, so a later /context answer never switches
    // what this composer submits.
    if (agentAvailable()) S.ui.nlProfile = chosenProfile();
    // A pinned choice the server no longer offers stays selected but
    // disabled with its reason, so the user can change it here.
    const profileChoice = KagiroiView.profileOptions(S.ctx, S.ui.nlProfile);
    const profileSel = h('select', { class: 'ccc-scope', 'aria-label': '検証の方法', title: '正規cycle: 基点commitからビルドしたxtaskで正規のDevelopmentCycleV1を回し、候補を実行するgateはSeatbeltの分離laneで実行します（分離できないgateは型付きで停止）。cargo test: 固定の cargo test --offline --locked', on: { change: e => { S.ui.nlProfile = e.target.value; } } },
      profileChoice.options.map(o => h('option', { value: o.value, text: o.label, selected: o.selected, disabled: o.disabled, title: o.reason ? '利用不可: ' + o.reason : null })));
    const meets = scopeNote(() => (agentAvailable() ? KagiroiView.scopePaths(scope.value) : []), { profile: profileSel, cls: 'ccc-meets' });
    // Which agent makes the change (#180): shown when the server lists more
    // than one adapter. The choice is pinned like the model and the profile;
    // an adapter that cannot take a request is listed with its reason.
    const adapterChoices = adapters();
    const adapterSel = adapterChoices.length > 1 ? h('select', { class: 'ccc-scope ccc-adapter', 'aria-label': '変更するagent', title: '隔離コピーを変更するagent。モデルと思考量はagentごとの一覧から選びます', on: { change: e => chooseAdapter(e.target.value) } },
      adapterChoices.map(a => h('option', { value: a.id, text: a.usable ? a.name : a.name + ' — 利用不可', selected: a.id === agentId(), disabled: !a.usable && a.id !== agentId(), title: a.usable ? a.product : '利用不可: ' + a.reason }))) : null;
    // A request whose acceptance is unknown: resend it as it was, or discard
    // the local copy. A new request waits until this one is settled.
    const pendingBar = h('div', { class: 'ccc-pending', role: 'status', hidden: true });
    function paintPending() {
      const p = S.ui.nlPending;
      pendingBar.hidden = !p;
      if (!p) { pendingBar.replaceChildren(); return; }
      pendingBar.replaceChildren(
        h('span', { class: 'ccc-pending-text' }, icon('info', 14), h('b', { text: '受付結果が不明な依頼があります。' }), ' ', h('span', { class: 'muted', dir: 'auto', text: p.intent.length > 60 ? p.intent.slice(0, 60) + '…' : p.intent }), ' ', h('span', { class: 'mono muted', text: 'request ' + p.requestId.slice(0, 11) })),
        h('span', { class: 'grow' }),
        btn('同じ依頼を再送', { size: 'sm', variant: 'primary', icon: 'refresh', title: '同じrequest IDと同じ内容を送ります。受付済みなら同じTaskに戻ります', on: () => resendPending() }),
        btn('破棄', { size: 'sm', title: 'この画面の保持だけを消します。受付済みだった場合、Taskは一覧に残ります', on: () => discardPending() }));
    }
    function resendPending() {
      const p = S.ui.nlPending;
      if (!p) return;
      card.dataset.chat = 'true';
      newBtn.tabIndex = 0;
      msgs.append(h('p', { class: 'wa-msg user', dir: 'auto' }, h('span', { class: 'muted', text: '再送: ' }), p.intent));
      const reply = h('div', { class: 'wa-msg sys' }, h('p', null, spinner(13), ' 同じ依頼を再送しています…'));
      msgs.append(reply);
      const say = (...nodes) => { reply.replaceChildren(...nodes); requestAnimationFrame(() => { content.scrollTop = content.scrollHeight; }); };
      deliverNlPending(p, say, true);
    }
    function discardPending() {
      setNlPending(null);
      card.dataset.chat = 'true';
      msgs.append(h('div', { class: 'wa-msg sys' }, h('p', null, h('b', { text: '保持していた依頼を破棄しました。' }), ' 受付済みだった場合、そのTaskは一覧に残ります。')));
    }
    nlPendingViews.add({ el: pendingBar, paint: paintPending });
    paintPending();
    // Shown only while what is in the boxes would not come back after a reload.
    const keptNote = h('div', { class: 'ccc-kept', role: 'status', hidden: true });
    const paintKept = () => {
      const lost = [nlKept.draft ? null : '依頼文', nlKept.scope ? null : '変更範囲'].filter(Boolean);
      keptNote.hidden = !lost.length;
      keptNote.textContent = lost.length ? lost.join('と') + 'は長すぎる、または保存先を使えないため、このタブに保存していません。再読込みすると消えます（途中で切って保存することはしません）。' : '';
    };
    nlKeptViews.add({ el: keptNote, paint: paintKept });
    paintKept();
    const form = h('form', { class: 'ccc' }, pendingBar, keptNote, modelNote,
      h('div', { class: 'ccc-write' }, h('div', { class: 'wa-field' }, ta),
        h('div', { class: 'ccc-tools' }, h('span', { class: 'ccc-group' }, addBtn, approval), h('span', { class: 'grow' }), h('span', { class: 'ccc-group' }, libBtn, modelBtn, send))), meets,
      h('div', { class: 'ccc-foot' }, h('span', { class: 'ccc-row', title: S.ctx ? S.ctx.repository : '' }, icon('repo', 14, 'ccc-folder'), '作業フォルダ ', h('b', { class: 'ccc-repo', text: repoName })), adapterSel ? h('label', { class: 'ccc-row' }, 'agent ', adapterSel) : null, agentAvailable() ? h('label', { class: 'ccc-row' }, '変更範囲 ', scope) : null, agentAvailable() && profileChoice.show ? h('label', { class: 'ccc-row' }, '検証 ', profileSel) : null, h('span', { class: 'grow' }), h('a', { class: 'ccc-row', href: '#/tools?t=reach' }, '接続先', h('span', { class: 'ccc-logos' }, icon('tasks', 12), icon('flask', 12), icon('git', 12)))));
    const card = h('section', { class: 'wa', 'aria-label': '自然文で依頼', data: { chat: 'false' } },
      h('header', { class: 'wa-head' }, h('div', { class: 'wa-id' }, h('h3', null, icon('spark', 14, 'wa-spark'), h('span', { text: 'Kagiroi agent' })), h('p', { text: '自然文の依頼から計画・実装・検証' })),
        agentAvailable()
          ? (chosenProfile() === 'kagiroi_development_cycle'
            ? h('span', { class: 'pill green', title: agentEntry().product + 'が変更し、正規のDevelopmentCycleV1で検証します（候補を実行するgateはSeatbeltの分離lane）。承認するまで原本は変わりません' }, h('span', { class: 'dot' }), agentEntry().product + ' · 正規cycle')
            : h('span', { class: 'pill green', title: agentEntry().product + 'が変更し、Rust/Cargoの固定profileで検証します。承認するまで原本は変わりません' }, h('span', { class: 'dot' }), agentEntry().product + ' · Rust/Cargo'))
          : h('span', { class: 'pill', title: 'coding-agent adapterは未接続です' }, h('span', { class: 'dot' }), '未接続'), newBtn),
      h('div', { class: 'wa-body' }, glow, content, form));
    function grow() { ta.style.setProperty('height', 'auto'); ta.style.setProperty('height', Math.min(140, Math.max(28, ta.scrollHeight)) + 'px'); }
    function sync() { const on = !!ta.value.trim(); if (on !== card.classList.contains('has-text')) card.classList.toggle('has-text', on); }
    ta.addEventListener('input', () => { setNlDraft(ta.value); grow(); sync(); });
    ta.addEventListener('keydown', e => { if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); form.requestSubmit(); } });
    form.addEventListener('submit', e => {
      e.preventDefault();
      const text = ta.value.trim();
      if (!text) return;
      if (agentAvailable() && (S.ui.nlPending || nlSubmitting)) {
        // Never a second request while the first one is being sent or its
        // acceptance is unknown; the text stays in the box.
        paintPending();
        if (S.ui.nlPending && !reduced()) pendingBar.animate([{ transform: 'none' }, { transform: 'translateX(-3px)' }, { transform: 'translateX(3px)' }, { transform: 'none' }], { duration: 300, easing: 'ease' });
        toast(S.ui.nlPending ? '受付結果が不明な依頼があります。再送するか破棄してから新しく依頼してください' : '前の依頼の受付を確認しています。結果が出てから新しく依頼してください');
        return;
      }
      card.dataset.chat = 'true';
      newBtn.tabIndex = 0;
      msgs.append(h('p', { class: 'wa-msg user', dir: 'auto', text }));
      if (agentAvailable()) {
        // A request that was not recorded (nothing sent, or refused) comes
        // back into the box, so the text is never lost to a refusal.
        submitAgentTask(text, scope.value, msgs, content).then(outcome => {
          if (outcome === 'accepted' || outcome === 'pending') return;
          if (ta.isConnected && !ta.value) {
            ta.value = text; setNlDraft(text); grow(); sync();
            msgs.append(h('p', { class: 'wa-msg sys', text: '入力した文を入力欄に戻しました。' }));
          } else if (!ta.isConnected && !S.ui.nlDraft) {
            // The composer was rebuilt meanwhile: keep the text as the draft unless one was typed since.
            setNlDraft(text);
          }
        });
        ta.value = ''; setNlDraft(''); grow(); sync(); return;
      }
      const reply = h('div', { class: 'wa-msg sys' },
        h('p', null, h('b', { text: '受け付けていません。' }), ' 自然文から計画・実装するagentがまだ接続されていないため、この文はTaskとして記録されていません。'),
        h('div', { class: 'wa-acts' }, btn('この文でpatch依頼を作る', { size: 'sm', icon: 'diff', on: () => onCarry(text) })));
      msgs.append(reply);
      ta.value = ''; setNlDraft(''); grow(); sync();
      requestAnimationFrame(() => { content.scrollTop = content.scrollHeight; });
    });
    newBtn.addEventListener('click', () => { msgs.replaceChildren(); card.dataset.chat = 'false'; newBtn.tabIndex = -1; ta.focus(); });
    requestAnimationFrame(() => { grow(); sync(); });
    return card;
  }
  // A natural-language request becomes an agent Task (kagiroi.task.create.v2).
  // The source commit is the repository's HEAD as the server reports it now;
  // the server re-checks HEAD and cleanliness before anything runs.
  // A natural-language request whose acceptance is not known yet (the answer
  // timed out, was lost, was a server error or could not be read) is kept with
  // its request ID and exact payload, in memory and in this tab's session
  // storage, until the server's answer is known. Sending it again sends the
  // same bytes: the server answers an identical request with the Task it
  // already recorded, so neither the Task nor the agent run is duplicated. A
  // new request is not created while one is pending.
  const NL_PENDING_KEY = 'kagiroi.workbench.nlPending.v1';
  const NL_DRAFT_KEY = 'kagiroi.workbench.nlDraft.v1';
  const NL_SCOPE_KEY = 'kagiroi.workbench.nlScope.v1';
  // The unsent text and the change scope are kept whole or not at all (never
  // cut): see task_view.js sessionKeep. `kept` says whether the value now in
  // the box would come back after a reload, so the composer can say when not.
  const tabStore = () => { try { return sessionStorage; } catch (_) { return null; } };
  const loadNlDraft = () => KagiroiView.sessionRestore(tabStore(), NL_DRAFT_KEY, KagiroiView.DRAFT_TEXT_MAX) || '';
  const loadNlScope = () => KagiroiView.sessionRestore(tabStore(), NL_SCOPE_KEY, KagiroiView.SCOPE_TEXT_MAX);
  const nlKept = { draft: true, scope: true };
  const nlKeptViews = new Set();
  function paintNlKept() { nlKeptViews.forEach(view => { if (view.el.isConnected) view.paint(); else nlKeptViews.delete(view); }); }
  function setNlDraft(text) {
    S.ui.nlDraft = text;
    nlKept.draft = KagiroiView.sessionKeep(tabStore(), NL_DRAFT_KEY, text, KagiroiView.DRAFT_TEXT_MAX);
    paintNlKept();
  }
  // An emptied scope is stored as empty: a default must not come back in its place.
  function setNlScope(text) {
    S.ui.nlScope = text;
    nlKept.scope = KagiroiView.sessionKeep(tabStore(), NL_SCOPE_KEY, text, KagiroiView.SCOPE_TEXT_MAX, true);
    paintNlKept();
  }
  function loadNlPending() {
    try {
      const v = JSON.parse(sessionStorage.getItem(NL_PENDING_KEY) || 'null');
      return v && typeof v.requestId === 'string' && typeof v.taskId === 'string' && typeof v.payload === 'string' ? v : null;
    } catch (_) { return null; }
  }
  // Composers showing the pending request; a composer no longer in the page is dropped.
  const nlPendingViews = new Set();
  function setNlPending(p) {
    S.ui.nlPending = p;
    try { if (p) sessionStorage.setItem(NL_PENDING_KEY, JSON.stringify(p)); else sessionStorage.removeItem(NL_PENDING_KEY); } catch (_) { /* storage unavailable: kept in memory only */ }
    nlPendingViews.forEach(view => { if (view.el.isConnected) view.paint(); else nlPendingViews.delete(view); });
  }
  // Only a 4xx answer says the request was not accepted.
  const acceptanceUnknown = e => !(e && e.kind === 'http' && e.status >= 400 && e.status < 500);
  // The server's Task ID for a request ID (kagiroi.task.create.v2: task- + sha256).
  async function taskIdFor(requestId) {
    const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(requestId));
    return 'task-' + [...new Uint8Array(digest)].map(b => b.toString(16).padStart(2, '0')).join('');
  }
  // A pending request whose Task appears in the list was accepted.
  function settleNlPendingFromList() {
    const p = S.ui.nlPending;
    if (!p || !Array.isArray(S.tasks) || !S.tasks.some(t => t.task_id === p.taskId)) return;
    setNlPending(null);
    toast('受付結果が不明だった依頼は受付済みでした');
  }
  function acceptedReply(task, commit, resent) {
    return [
      h('p', null, h('b', { text: resent ? '受付を確認しました。' : '受付しました。' }), resent
        ? ' 同じrequest IDの同じ依頼です。受付済みだった場合は同じTaskに戻り、Taskもagentの実行も増えません。'
        : ' ' + KagiroiView.acceptedSentence(task && task.request && task.request.work)),
      h('div', { class: 'wa-acts' }, btn('Taskを開く', { size: 'sm', variant: 'primary', icon: 'chevR', href: '#/tasks/' + enc(task.task_id) }), h('span', { class: 'mono muted', text: shortId(task.task_id) + (commit ? ' · ' + shortSha(commit) : '') })),
    ];
  }
  // Sends the pending request and settles it by the answer.
  async function deliverNlPending(pending, say, resent) {
    try {
      const data = await TaskApi.submit(pending.payload);
      if (S.ui.nlPending && S.ui.nlPending.requestId === pending.requestId) setNlPending(null);
      let commit = '';
      try { commit = JSON.parse(pending.payload).source.commit; } catch (_) { /* display only */ }
      say(...acceptedReply(data.task, commit, resent));
      toast(resent ? '同じTaskを確認しました' : 'Taskを受付しました');
      await sync();
      return 'accepted';
    } catch (e) {
      const detail = e.message + (e.detail ? '（' + e.detail + '）' : '');
      if (acceptanceUnknown(e)) {
        say(h('p', null, h('b', { text: '受付結果を確認できません。' }), ' ' + detail + '。依頼はrequest IDと送信内容のまま保持しています。入力欄の上の「同じ依頼を再送」は同じ内容を送るので、受付済みなら同じTaskに戻ります。'));
        return 'pending';
      } else {
        if (S.ui.nlPending && S.ui.nlPending.requestId === pending.requestId) setNlPending(null);
        say(h('p', null, h('b', { text: '受け付けられませんでした。' }), ' ' + detail));
        return 'refused';
      }
    }
  }
  // From the moment a request starts being prepared until its outcome is
  // settled (accepted, refused, nothing sent, or kept pending), the composer
  // takes no other request: a second one would race for the single pending
  // slot and could overwrite a request whose acceptance is still unknown. The
  // flag is set before the first await, so a second send in the same tick
  // already sees it.
  let nlSubmitting = false;
  async function submitAgentTask(text, scopeText, msgs, content) {
    if (nlSubmitting || S.ui.nlPending) return 'busy';
    nlSubmitting = true;
    // What this request pins (#180): the agent, its model and effort and the
    // verification profile, as the composer shows them now. Taken before
    // anything is awaited: a selection changed while the request is being
    // prepared belongs to the next request.
    const pinned = KagiroiView.pinRequest(S.ui.adapter || agentId(), S.ui.nlModel, chosenProfile());
    try {
      return await prepareAndSubmit(text, scopeText, msgs, content, pinned);
    } finally {
      nlSubmitting = false;
    }
  }
  async function prepareAndSubmit(text, scopeText, msgs, content, pinned) {
    const reply = h('div', { class: 'wa-msg sys' }, h('p', null, spinner(13), ' 受付を確認中…'));
    msgs.append(reply);
    const say = (...nodes) => { reply.replaceChildren(...nodes); requestAnimationFrame(() => { content.scrollTop = content.scrollHeight; }); };
    let body, taskId;
    try {
      const [fresh, src] = await Promise.all([TaskApi.context(), TaskApi.source()]);
      // The screen follows the fresh answer; this request keeps what it pinned.
      setCtx(fresh);
      const head = src.head || {};
      if (!head.commit) { say(h('p', null, h('b', { text: '受け付けていません。' }), ' 原本のHEADを確認できません（' + (head.error || 'unknown') + '）。')); return 'not_sent'; }
      if (!head.clean) { say(h('p', null, h('b', { text: '受け付けていません。' }), ' 原本に未commitの変更があります。commitするか退避してから依頼してください。')); return 'not_sent'; }
      const pathScope = KagiroiView.scopePaths(scopeText);
      if (!pathScope.length) { say(h('p', null, h('b', { text: '受け付けていません。' }), ' 変更してよい範囲を1つ以上入れてください。')); return 'not_sent'; }
      // The agent, model, effort and profile pinned when the request was
      // sent; the fresh answer only says whether they are still offered.
      const profile = pinned.profile, model = pinned.model;
      const made = KagiroiView.pinnedWork(fresh, pinned, pathScope);
      if (made.refused === 'agent') { say(h('p', null, h('b', { text: '受け付けていません。' }), ' 選んでいるagent（' + KagiroiView.adapterName(pinned.adapter) + '）を、serverが今は提供していません（' + made.code + '）。別のagentに切り替えずに止めました。agentを選び直してから依頼してください。')); return 'not_sent'; }
      if (made.refused === 'profile') { say(h('p', null, h('b', { text: '受け付けていません。' }), ' 選んでいる検証方法（' + (profile === KagiroiView.CANONICAL ? '正規cycle' : 'cargo test') + '）を、serverが今は提供していません（' + made.code + '）。別の方法に切り替えずに止めました。検証方法を選び直してから依頼してください。')); return 'not_sent'; }
      if (made.refused === 'model') { say(h('p', null, h('b', { text: '受け付けていません。' }), ' ' + (model ? '選んでいるモデルと思考量（' + model.id + ' · ' + model.reasoning_effort + '）を、serverが今は提供していません' : 'モデルの一覧を取得できません') + '（' + made.code + '）。別のモデルに切り替えずに止めました。モデルを選び直してから依頼してください。')); return 'not_sent'; }
      const repoName = fresh.repository.split('/').filter(Boolean).pop();
      body = {
        schema: 'kagiroi.task.create.v2', request_id: 'nl-' + crypto.randomUUID(), intent: text, service: repoName,
        source: { repository: fresh.repository, commit: head.commit },
        work: made.work,
        // The canonical profile adds its lane steps and one step per gate.
        budget: profile === KagiroiView.CANONICAL
          ? { max_wall_time_ms: 3600000, max_output_bytes: 8388608, max_steps: 64, max_attempts: 1 }
          : { max_wall_time_ms: 1800000, max_output_bytes: 8388608, max_steps: 40, max_attempts: 1 },
      };
      taskId = await taskIdFor(body.request_id);
    } catch (e) {
      // Nothing was sent: the request was never submitted.
      say(h('p', null, h('b', { text: '送信していません。' }), ' 依頼の準備に必要な情報を取得できません: ' + e.message + (e.detail ? '（' + e.detail + '）' : '')));
      return 'not_sent';
    }
    // Kept before it is sent, so a lost answer leaves a request to resend.
    const pending = { requestId: body.request_id, taskId, payload: JSON.stringify(body), intent: text, at: Date.now() };
    setNlPending(pending);
    return deliverNlPending(pending, say, false);
  }
  function staggerIn(root, selector, limit) {
    if (reduced()) return 0;
    const fresh = [...root.querySelectorAll(selector)].filter(el => !el.dataset.shown && !el.querySelector('.sk') && !el.classList.contains('sk')).slice(0, limit);
    fresh.forEach((el, i) => { el.dataset.shown = '1'; el.classList.add('ri'); el.style.setProperty('--i', String(i)); });
    return fresh.length;
  }

  // Jobs that need the new layout (heights, widths) run before the next paint.
  const EQ = 'cubic-bezier(.22,1,.36,1)';
  const AFTER = [];
  function afterRender(fn) { AFTER.push(fn); }
  function flushAfter() {
    if (!AFTER.length) return;
    const jobs = AFTER.splice(0);
    requestAnimationFrame(() => { for (const job of jobs) { try { job(); } catch (_) { /* element already left the page */ } } });
  }
  // Keyed list: items new since the last observation grow in, removed ones fold away.
  const LISTS = new Map();
  const GHOSTS = new Map();
  function keyed(scope, items, keyOf, render, opts = {}) {
    const prev = LISTS.get(scope), next = new Map(), out = [];
    const motion = !!prev && !reduced();
    let ghosts = GHOSTS.get(scope);
    if (!ghosts) { ghosts = new Map(); GHOSTS.set(scope, ghosts); }
    for (const it of items) {
      const k = keyOf(it), el = render(it);
      next.set(k, el);
      ghosts.delete(k);
      if (motion && !prev.has(k)) { el.classList.add('k-enter'); if (opts.grow !== false) afterRender(() => growIn(el)); }
      out.push(el);
    }
    if (motion && opts.exit !== false) {
      [...prev.keys()].forEach((k, i) => {
        const ghost = prev.get(k);
        if (next.has(k) || ghosts.has(k) || !ghost.isConnected) return;
        const height = ghost.getBoundingClientRect().height;
        ghost.classList.remove('k-enter');
        ghost.classList.add('k-exit');
        ghost.setAttribute('aria-hidden', 'true');
        ghost.inert = true;
        ghosts.set(k, { el: ghost, index: i });
        afterRender(() => foldOut(ghost, height, () => ghosts.delete(k)));
      });
    }
    // Items still folding away stay in place across re-renders until they finish.
    for (const [, g] of ghosts) out.splice(Math.min(g.index, out.length), 0, g.el);
    LISTS.set(scope, next);
    return out;
  }
  function growIn(el) {
    if (!el.isConnected) return;
    const height = el.getBoundingClientRect().height;
    el.style.setProperty('overflow', 'hidden');
    el.animate([{ height: '0px', opacity: 0 }, { height: height + 'px', opacity: 1 }], { duration: 420, easing: EQ }).onfinish = () => el.style.removeProperty('overflow');
  }
  function foldOut(el, height, done) {
    el.style.setProperty('overflow', 'hidden');
    el.animate([{ height: height + 'px', opacity: 1, transform: 'none' }, { height: '0px', opacity: 0, transform: 'scale(.98)', marginTop: '0px', marginBottom: '0px', paddingTop: '0px', paddingBottom: '0px' }], { duration: 460, easing: EQ, fill: 'forwards' }).onfinish = () => { el.remove(); if (done) done(); };
  }
  // A slot whose meaning changed: the old content leaves with blur while the new arrives, height morphs.
  const MORPH = new Map();
  function morph(key, sig, node) {
    const prev = MORPH.get(key);
    MORPH.set(key, { sig, node });
    if (!prev || prev.sig === sig || reduced() || !prev.node.isConnected) return node;
    const from = prev.node.getBoundingClientRect().height;
    const ghost = prev.node;
    ghost.classList.add('morph-out');
    ghost.setAttribute('aria-hidden', 'true');
    ghost.inert = true;
    node.classList.add('morph-in');
    const wrap = h('div', { class: 'morph' }, node, ghost);
    afterRender(() => {
      const to = node.getBoundingClientRect().height;
      wrap.animate({ height: [from + 'px', to + 'px'] }, { duration: 520, easing: EQ });
      setTimeout(() => ghost.remove(), 320);
    });
    return wrap;
  }
  // Numbers: changed digits drop in column by column.
  function ticker(key, text) {
    const d = delta('tick:' + key, text);
    const old = d && d.old != null && !reduced() ? [...String(d.old)] : null;
    const chars = [...text];
    const el = h('span', { class: 'nt' }, h('span', { class: 'sr', text }));
    chars.forEach((c, i) => {
      const j = old ? old.length - (chars.length - i) : -1;
      const changed = old && (j < 0 || old[j] !== c);
      el.append(h('span', { class: 'nt-col' + (changed ? ' nt-in' : ''), 'aria-hidden': 'true', text: c, style: changed ? { 'animation-delay': ((chars.length - 1 - i) * 40) + 'ms' } : null }));
    });
    return el;
  }
  function rollText(key, text, cls) {
    const d = delta('roll:' + key, text);
    return h('span', { class: cls || null }, h('span', { class: d && !reduced() ? 'roll' : null, text }));
  }
  function copyBtn(text, what, label) {
    const b = h('button', { class: 'icon-btn copy-btn', type: 'button', 'aria-label': label, title: label }, icon('copy', 14, 'i-copy'), icon('check', 14, 'i-done'));
    b.addEventListener('click', () => copy(text, what, ok => {
      if (!ok) return;
      b.classList.add('copied');
      clearTimeout(b._t);
      b._t = setTimeout(() => b.classList.remove('copied'), 1400);
    }));
    return b;
  }
  function setLoading(btn, on, label) {
    if (on) {
      btn._saved = [...btn.childNodes];
      btn.dataset.loading = '';
      btn.disabled = true;
      btn.classList.remove('relabel');
      btn.replaceChildren(spinner(14), h('span', { class: 'shimmer-text', text: label }));
      return;
    }
    delete btn.dataset.loading;
    btn.disabled = false;
    if (btn._saved) btn.replaceChildren(...btn._saved);
    btn.classList.remove('relabel');
    void btn.offsetWidth;
    if (!reduced()) btn.classList.add('relabel');
  }
  // Replace a container's content with a blur crossfade (old blurs out, new blurs in).
  function crossfade(container, apply) {
    if (reduced() || !container.childNodes.length) { apply(); return; }
    const ghost = h('div', { class: 'bx-out', 'aria-hidden': 'true' });
    ghost.inert = true;
    ghost.append(...container.childNodes);
    apply();
    container.classList.add('bx-host');
    for (const c of container.children) c.animate([{ opacity: 0, filter: 'blur(6px)', transform: 'scale(.98)' }, { opacity: 1, filter: 'blur(0px)', transform: 'none' }], { duration: 400, easing: EQ });
    container.append(ghost);
    ghost.animate([{ opacity: 1, filter: 'blur(0px)', transform: 'none' }, { opacity: 0, filter: 'blur(6px)', transform: 'scale(1.02)' }], { duration: 320, easing: 'ease-in', fill: 'forwards' }).onfinish = () => ghost.remove();
  }

  // ------------------------------------------------------------------ domain
  const KagiroiView = window.KagiroiTaskView;
  const { TERMINAL } = KagiroiView;
  const STATES = {
    submitted: { label: '受付済み', tone: '', icon: 'clock', group: 'queued', desc: '永続記録へ受付済みです。実行の開始を待っています。' },
    admitted: { label: '実行準備', tone: '', icon: 'clock', group: 'queued', desc: '実行の準備を記録しました。' },
    planning: { label: '計画中', tone: 'blue', spin: true, group: 'running', desc: '計画を作成しています。' },
    ready: { label: '実行待ち', tone: '', icon: 'clock', group: 'queued', desc: '実行枠を待っています。' },
    executing: { label: '実行中', tone: 'blue', spin: true, group: 'running', desc: '修正前後の検証を実行しています。' },
    awaiting_approval: { label: 'レビュー待ち', tone: 'violet', icon: 'eye', group: 'review', desc: 'ローカルで差分と証拠を準備しました。人によるレビューが必要です。' },
    applying: { label: '適用中', tone: 'blue', spin: true, group: 'running', desc: '承認された変更を適用しています。' },
    completed: { label: '完了', tone: 'green', icon: 'check', group: 'done', desc: 'Taskは完了として記録されています。' },
    cancelled: { label: '停止・回収済み', tone: '', icon: 'stop', group: 'done', desc: '実行停止と回収が記録されています。' },
    rolled_back: { label: '復元済み', tone: '', icon: 'undo', group: 'done', desc: '復元が記録されています。' },
    failed: { label: '失敗', tone: 'red', icon: 'x', group: 'attention', desc: '検証または準備が失敗しました。経過とログを確認してください。' },
    quarantined: { label: '要確認', tone: 'orange', icon: 'alert', group: 'attention', desc: '実行結果を確定できません。自動再実行はせず、保持した証拠を確認してください。' },
  };
  const STOPPING = { label: '停止要求中', tone: 'amber', spin: true, group: 'running', desc: '停止を要求しました。実行終了と回収の記録を待っています。' };
  const GROUPS = [
    { id: 'queued', label: '受付・待機', icon: 'clock', tone: '' },
    { id: 'running', label: '実行中', icon: 'activity', tone: 'blue' },
    { id: 'review', label: 'レビュー待ち', icon: 'eye', tone: 'violet' },
    { id: 'attention', label: '要確認・失敗', icon: 'alert', tone: 'orange' },
    { id: 'done', label: '終了', icon: 'check', tone: 'green' },
  ];
  const FILTERS = [
    { id: 'all', label: 'すべて', groups: null },
    { id: 'active', label: '進行中', groups: ['queued', 'running'] },
    { id: 'review', label: 'レビュー待ち', groups: ['review'] },
    { id: 'attention', label: '要確認', groups: ['attention'] },
    { id: 'done', label: '終了', groups: ['done'] },
  ];
  const { stopPending } = KagiroiView;
  const stateOf = t => (stopPending(t) ? STOPPING
    // An external resident Task reads its residents' recorded status (#449).
    : KagiroiView.isResidentTask(t) && !TERMINAL.has(t.state) ? (s => Object.assign(s, { desc: s.text }))(KagiroiView.residentState(t))
    : STATES[t.state] || { label: String(t.state), tone: 'orange', icon: 'info', group: 'attention', desc: '未知の状態です。記録を確認してください。' });
  const groupOf = t => stateOf(t).group;

  // The fixed steps, their judgment and the profile choice live in
  // task_view.js (no DOM), which tests/host_api.rs exercises on its own.
  const { STEPS, AGENT_STEPS, canonicalSteps, isAgentTask, isCanonical, OUTCOMES, REFLECT_LABELS, expectedExit, judge, analyze, verificationOf, evaluationOf, approvalVerificationText } = KagiroiView;
  const EVENT_LABELS = {
    task_submitted: '依頼を受付', task_admitted: '実行を準備', workspace_created: '隔離コピーを準備',
    file_mutation_prepared: '修正を準備', verification_completed: '検証結果を記録', approval_requested: 'レビュー用の証拠を準備',
    cancellation_requested: '停止を要求', task_cancelled: '停止と回収を記録', task_failed: 'Taskが失敗',
    task_quarantined: '結果の確認が必要', task_completed: '指定branchへ反映して完了', approval_granted: '承認を記録',
  };
  function toolLabel(step, task) {
    let argv = step.receipt && Array.isArray(step.receipt.argv) ? step.receipt.argv : null;
    if ((!argv || !argv.length) && step.kind === 'verifier' && task && task.request.verification) argv = [task.request.verification.program].concat(task.request.verification.args);
    if (argv && argv.length) {
      const base = String(argv[0]).split('/').pop();
      return [base].concat(argv.slice(1)).join(' ');
    }
    return step.kind === 'git' ? 'git' : step.kind === 'snapshot' ? 'snapshot' : step.id;
  }
  // Where a missing feature can be looked up or asked for: the public list,
  // never one issue by its number.
  const issuesLink = () => h('a', { class: 'tag', href: 'https://github.com/converghub/Kagiroi/issues', target: '_blank', rel: 'noreferrer' }, 'GitHubのIssue一覧');

  // ------------------------------------------------------------------ state
  const S = {
    ctx: null, tasks: null, unreadable: [], listGen: '', conn: { ok: null, state: 'unknown', at: 0, err: '' }, syncing: false,
    detailIntegrity: null, live: null, detailObserved: {},
    detail: null, detailErr: '', arts: null, artsErr: '', gen: 0,
    texts: new Map(), textErr: new Map(), textErrAt: new Map(), textsV: 0, artsAt: 0,
    route: { name: 'overview', params: {}, query: new URLSearchParams() },
    prefs: { theme: 'system', taskView: 'board', aside: true, side: true, frame: 'inset' },
    ui: { q: '', service: '', newMode: null, nlDraft: loadNlDraft(), nlScope: loadNlScope(), artSel: {}, amapTab: {}, amapOpen: {}, amapCall: {}, phaseSel: {}, nlPending: loadNlPending() },
    open: new Set(), closed: new Set(),
    seen: null, changes: [], watchSince: 0, peek: new Map(),
    // External AI as the server tells it: the revision that travels with the
    // list (H1), the roster (H2), the applications with what their approval
    // needs, Task details by sequence, and what this page itself did: the
    // codes it made (page memory only) and the stops it asked for.
    airV: 0,
    air: { entrance: null, roster: null, rosterErr: null, rosterAt: 0, tryAt: 0, admissions: null, admissionsErr: null, admissionsRev: null, presence: null, presenceErr: null, presenceAt: 0,
      generation: null, generationAt: 0, details: new Map(), busy: new Set(), failed: new Map(), own: new Map(), match: new Map(), stops: new Map(), stopsV: 0, stopAll: null, restarted: null },
    // GET /integration: the last answer, when it was asked and for which list.
    fit: { view: null, last: null, busy: false, renewing: false, failed: false },
    // Form nodes kept across redraws of the panel that holds them.
    kept: new Map(),
  };
  function loadPrefs() {
    try { const v = JSON.parse(sessionStorage.getItem('kagiroi.workbench.prefs') || '{}'); Object.assign(S.prefs, v); } catch (_) { /* storage unavailable */ }
  }
  function savePrefs() {
    try { sessionStorage.setItem('kagiroi.workbench.prefs', JSON.stringify(S.prefs)); } catch (_) { /* storage unavailable */ }
  }
  function applyTheme() {
    const t = S.prefs.theme;
    if (t === 'light' || t === 'dark') document.documentElement.dataset.theme = t;
    else delete document.documentElement.dataset.theme;
  }
  // Unknown (before the first answer) is not shown as stale; only a failed fetch is.
  const connected = () => S.conn.ok !== false;
  // Poll cadence (task_view.js createPoller): a visible page asks the list
  // every 500 ms whatever its Tasks, so a recorded event reaches the screen
  // within a second on every page that shows it, including one that did not
  // give the approval and one that knew only finished Tasks when another tab
  // or client created a new one. An approval or a stop given in this tab polls
  // at once. A hidden tab does not poll. The list answers "unchanged" from its
  // generation, so a poll with nothing new draws nothing.
  const POLL_TEXT = '0.5秒ごとに確認';

  // ------------------------------------------------------------------ api
  // All server communication goes through task_api.js (no DOM there). This
  // file only renders the records it returns.
  const TaskApi = window.KagiroiTaskApi;
  // View projection of a record's work (kagiroi.task.create.v2): screens read
  // request.verification / expected_failure_exit / allowed_paths /
  // proposal_diff whichever way the change is produced. Display only.
  const AGENT_VERIFY = { program: 'cargo', args: ['test', '--offline', '--locked'] };
  const CANONICAL_VERIFY = { program: 'xtask', args: ['dev', '--changed', '--isolated-candidate-execution', 'seatbelt-cargo'] };
  function viewTask(t) {
    if (!t || !t.request || !t.request.work || t.request.viewOf) return t;
    const w = t.request.work;
    const r = Object.assign({}, t.request, { viewOf: w.kind });
    if (w.kind === 'explicit_patch') Object.assign(r, { verification: w.verification, expected_failure_exit: w.expected_failure_exit, allowed_paths: w.allowed_paths || [], proposal_diff: w.proposal_diff || '' });
    else Object.assign(r, { verification: w.profile === 'kagiroi_development_cycle' ? CANONICAL_VERIFY : AGENT_VERIFY, expected_failure_exit: null, allowed_paths: w.path_scope || [], proposal_diff: '', agent: { adapter: w.adapter, profile: w.profile, model: w.model || null } });
    return Object.assign({}, t, { request: r });
  }
  const agentAvailable = () => !!(S.ctx && S.ctx.capabilities && S.ctx.capabilities.agent_adapter && S.ctx.capabilities.agent_adapter.available);
  // The agent adapter this screen works with (#180). S.ctx is the server's
  // /context seen through the selected adapter (its status and models where
  // every reader looks); S.rawCtx is the answer as it came. The selection is
  // pinned once shown, so a later answer never switches it silently.
  function setCtx(ctx) {
    S.rawCtx = ctx;
    if (ctx && !S.ui.adapter) S.ui.adapter = KagiroiView.selectedAdapter(ctx, null);
    S.ctx = KagiroiView.adapterContext(ctx, S.ui.adapter);
  }
  function chooseAdapter(id) {
    if (id === S.ui.adapter) return;
    S.ui.adapter = id;
    // A model belongs to its adapter: the pinned one does not carry over.
    S.ui.nlModel = null;
    S.ctx = KagiroiView.adapterContext(S.rawCtx, id);
    route();
  }
  const adapters = () => KagiroiView.adapterList(S.rawCtx || S.ctx);
  const agentId = () => KagiroiView.adapterOfContext(S.ctx);
  const agentEntry = () => adapters().find(a => a.id === agentId()) || { id: agentId(), name: KagiroiView.adapterName(agentId()), product: KagiroiView.adapterName(agentId()) };
  const agentOf = t => KagiroiView.adapterName(KagiroiView.adapterOfTask(t));
  const canonicalAvailable = () => KagiroiView.canonicalAvailable(S.ctx);
  // What the composer shows; pinned in S.ui.nlProfile once shown.
  const chosenProfile = () => KagiroiView.shownProfile(S.ctx, S.ui.nlProfile);
  // Artifacts can be removed or changed while a Task's record stays the same,
  // so the open Task's artifacts are re-verified on their own cadence; a
  // failed text fetch is retried after a pause, on an explicit refresh, or
  // when the connection comes back, never cached for good; a failed peek
  // waits for the next poll instead of retrying from the render it triggers.
  const ARTS_RECHECK_MS = 10000, TEXT_RETRY_MS = 5000, PEEK_RETRY_MS = 2000;
  const PEEK_FAILED = new Map();
  const peekBackoff = id => Date.now() - (PEEK_FAILED.get(id) || 0) < PEEK_RETRY_MS;
  function forgetTextErrors() { S.textErr.forEach((v, k) => { if (v !== 'loading') S.textErr.delete(k); }); S.textErrAt.clear(); }
  const artsKey = arts => (arts || []).map(a => a.name + ':' + a.sha256).join();
  const integrityOf = x => (x && x.status) || 'verified';
  // Poll: the context and the list go out together; an unchanged list (same
  // generation) and an unchanged connection state cause no re-render, only the
  // "last fetched" clock is refreshed in place.
  // sync() and its repeating timer are one object (task_view.js createPoller),
  // created at init; before that there is nothing to ask.
  let poller = null;
  const sync = () => (poller ? poller.sync() : Promise.resolve());
  async function syncOnce() {
    if (S.syncing) return;
    S.syncing = true;
    let changed = false;
    try {
      const [ctx, data] = await Promise.all([S.ctx ? null : TaskApi.context(), TaskApi.list(S.listGen)]);
      if (ctx) { setCtx(ctx); changed = true; }
      // Why the next submitted Task is waiting for storage (#148), or null.
      const admission = data.admission || null;
      if (JSON.stringify(admission) !== JSON.stringify(S.admission || null)) { S.admission = admission; changed = true; }
      if (!data.unchanged) {
        S.tasks = Array.isArray(data.tasks) ? data.tasks.map(viewTask) : [];
        // Records this server does not verify: listed, never acted on (#138).
        S.unreadable = Array.isArray(data.unreadable_tasks) ? data.unreadable_tasks.map(KagiroiView.unreadableRecord) : [];
        S.listGen = typeof data.generation === 'string' ? data.generation : '';
        observe(S.tasks);
        settleNlPendingFromList();
        changed = true;
      }
      if (S.conn.state === 'down') { changed = true; forgetTextErrors(); await newRun(); } else if (S.conn.state !== 'ok') { changed = true; forgetTextErrors(); }
      S.conn = { ok: true, state: 'ok', at: Date.now(), err: '' };
      if (S.route.name === 'task' && await syncDetail(false)) changed = true;
      if (S.route.name === 'task' && await syncLive()) changed = true;
      if (await syncAir(data.entrance || null, false)) changed = true;
      askFit(false);
    } catch (e) {
      // A slow answer is not a lost connection: the server may still be
      // working. Only an unreachable server is shown as disconnected.
      const state = e.kind === 'timeout' || (e.status === 409 && e.message === 'task_record_busy') ? 'slow' : 'down';
      if (S.conn.state !== state) changed = true;
      S.conn = { ok: state === 'slow' ? S.conn.ok : false, state, at: S.conn.at, err: e.message };
    } finally {
      S.syncing = false;
      if (changed) update(); else for (const el of document.querySelectorAll('.js-fresh')) renderFresh(el);
    }
  }
  // How the accepted changes fit together, for the Task list only. Never
  // awaited by the poll: the server may check for seconds. An answer that says
  // another request is checking does not replace a finished one.
  const FIT_SLOW_MS = 800;
  async function askFit(byHand) {
    const F = S.fit, generation = S.listGen, now = Date.now();
    if (byHand ? F.busy : !KagiroiView.integrationDue({ visible: S.route.name === 'tasks', wanted: KagiroiView.integrationWanted(S.tasks), busy: F.busy, generation, last: F.last, now })) return;
    F.busy = true;
    const renewing = () => { F.renewing = true; update(); };
    const slow = setTimeout(renewing, byHand ? 0 : FIT_SLOW_MS);
    let view = null;
    try { view = (await TaskApi.integration()).integration; } catch (_) { /* said on the part itself */ }
    clearTimeout(slow);
    const before = F.view, waits = !!view && view.status === 'checking' && !!before && before.status !== 'checking';
    if (view && !waits) F.view = view;
    Object.assign(F, { busy: false, renewing: waits, failed: !view, last: { generation, at: Date.now(), status: view ? view.status : 'failed' } });
    update();
    if (byHand && view && !waits) toast(JSON.stringify(before) === JSON.stringify(view) ? '前と同じ結果です' : '調べ直しました', 'plain');
  }
  // ---- External AI: what the server says, and when it is asked. The roster
  // (GET /owner/roster) is fetched only when the revision that travels with
  // every list answer (H1) has changed, so the existing 0.5 s poll carries it
  // and no page polls on its own. A Task's detail is fetched once per record
  // sequence; the six characters (GET /owner/admissions) only while a screen
  // compares them.
  const AIR_RETRY_MS = 5000, AIR_HEALTH_MS = 30000, AIR_DETAILS = 24;
  const keep = (key, make) => { if (!S.kept.has(key)) S.kept.set(key, make()); return S.kept.get(key); };
  const generationNow = () => S.air.generation || (S.ctx && S.ctx.server_generation) || null;
  const generationId = () => (generationNow() || {}).generation_id || null;
  const generation = () => KagiroiView.serverGeneration(generationNow(), Date.now());
  const reach = () => KagiroiView.reachOf(S.air.roster, S.ctx && S.ctx.resident_entrance, Date.now());
  const gate = () => KagiroiView.startGate(generationNow(), Date.now());
  const wantsAdmissions = () => !!S.ui.matchOpen || (S.route.name === 'ai' && S.route.params.page === 'new') || S.route.name === 'inbox';
  const airTasksAll = () => (S.tasks || []).filter(KagiroiView.isResidentTask);
  function airChanged() { S.airV++; return true; }
  // The Task as the screens read it: the detail of this very sequence, else
  // the list's summary (which names no operation).
  function airTask(id) {
    const sum = (S.tasks || []).find(t => t.task_id === id) || null;
    if (S.detail && S.detail.task_id === id && (!sum || S.detail.sequence >= sum.sequence)) return Object.assign({}, S.detail, { record_integrity: S.detailIntegrity || (sum && sum.record_integrity), reflection_hold: S.detailHold });
    const d = S.air.details.get(id);
    if (d && (!sum || d.task.sequence === sum.sequence || Date.now() - d.at < 1500)) return Object.assign({}, d.task, { record_integrity: sum ? sum.record_integrity : null, reflection_hold: sum ? sum.reflection_hold : null });
    return sum;
  }
  function airInfo(id) {
    if (S.detail && S.detail.task_id === id) return { holds: S.detailStartHolds, observed: S.detailObserved };
    const d = S.air.details.get(id);
    return d ? { holds: d.holds, observed: d.observed } : {};
  }
  const airTasks = () => airTasksAll().map(t => airTask(t.task_id) || t);
  const connectionOf = id => ((S.air.roster && S.air.roster.connections) || []).find(c => c.connection_id === id) || null;
  const permitOptions = () => ({ now: Date.now(), startedAt: (generation() || {}).startedAt, stale: S.conn.ok === false, info: airInfo });
  // One projection per state of the page: every screen part of one redraw
  // reads the same permits and decisions.
  const AIR_MEMO = new Map();
  function airMemo(id, make) {
    const key = [S.airV, S.listGen, S.conn.ok, S.detail && S.detail.task_id + S.detail.sequence, Math.floor(Date.now() / 1000)].join('|');
    const hit = AIR_MEMO.get(id);
    if (hit && hit.key === key) return hit.value;
    const value = make();
    AIR_MEMO.set(id, { key, value });
    return value;
  }
  const permits = () => airMemo('permits', () => KagiroiView.permitsOf(airTasks(), S.air.roster, permitOptions()));
  const permitFor = (taskId, subject) => { const all = permits(); return all.living.concat(all.ended).find(p => p.taskId === taskId && p.subject === subject) || null; };
  const decisions = () => airMemo('decisions', () => KagiroiView.decisionsOf(airTasks(), S.air.roster, permits()));
  const permitKey = p => JSON.stringify([p.key, p.state, p.name, p.writer, p.canWrite, p.facts, p.work, p.operations, p.expiresAt, p.line.id, p.line.text, p.offline, p.ladder.rungs, p.path, p.last, p.actions, p.detail, p.sequence, p.unknown]);
  // Which Tasks' details the screens need: those with someone in them or
  // something to decide, the newest first.
  function airWanted() {
    const want = airTasksAll().filter(t => (t.external.residents || []).some(r => r.state === 'active') || (t.external.blocked_by_unknown || []).length || t.state === 'awaiting_approval' || S.air.stops.size && [...S.air.stops.values()].some(s => s.taskIds.includes(t.task_id)));
    const extra = S.route.name === 'ai' ? airTasksAll().filter(t => (t.external.residents || []).length && !want.includes(t)).slice(-8) : [];
    const only = S.route.name === 'ai' && S.route.query.get('task');
    const focus = only ? airTasksAll().filter(t => t.task_id === only && !want.includes(t)) : [];
    return focus.concat(want.slice(-AIR_DETAILS), extra);
  }
  async function airDetail(id) {
    if (S.air.busy.has(id)) return false;
    S.air.busy.add(id);
    try {
      const d = await TaskApi.get(id);
      S.air.details.set(id, { task: viewTask(d.task), holds: Array.isArray(d.resident_start_holds) ? d.resident_start_holds : [], observed: d.observed_at || {}, at: Date.now() });
      S.air.failed.delete(id);
      return airChanged();
    } catch (e) { S.air.failed.set(id, Date.now()); return false; } finally { S.air.busy.delete(id); }
  }
  async function loadRoster() {
    try {
      const r = await TaskApi.roster();
      const first = !S.air.roster;
      S.air.roster = r; S.air.rosterErr = null; S.air.rosterAt = Date.now(); S.air.tryAt = 0;
      const own = S.air.own;
      for (const [task, inv] of own) {
        const row = (r.invitations || []).find(i => i.invitation_id === inv.invitation_id);
        if (row && row.state !== 'open' && !inv.ended) { inv.ended = true; if (row.state === 'used') inv.used = true; own.set(task, inv); }
      }
      return airChanged() || first;
    } catch (e) { S.air.rosterErr = e; S.air.tryAt = Date.now(); return airChanged(); }
  }
  async function loadAdmissions() {
    try { const a = await TaskApi.admissions(); S.air.admissions = a.admissions || []; S.air.admissionsRev = S.air.roster ? S.air.roster.rev : null; S.air.admissionsErr = null; }
    catch (e) { S.air.admissionsErr = e; }
    return airChanged();
  }
  async function loadPresence() { try { S.air.presence = await TaskApi.presence(); S.air.presenceErr = null; } catch (e) { S.air.presenceErr = e; } S.air.presenceAt = Date.now(); return airChanged(); }
  // Another run of the server: its invitations and applications are gone, its
  // Tasks, permits and keys are not. What this page knew of the run goes too.
  async function newRun() {
    const before = generationId();
    const lost = { invitations: [...S.air.own.values()].filter(i => !i.ended && Number(i.expires_at_unix_ms) > Date.now()).length, admissions: ((S.air.roster && S.air.roster.admissions) || []).length, kept: permits().living.length };
    try { setCtx(await TaskApi.context()); } catch (_) { return; }
    S.air.tryAt = 0; S.air.generationAt = 0;
    // The same run again after a lost connection: what it said still holds, and is read again.
    if (before && before === ((S.ctx && S.ctx.server_generation) || {}).generation_id) { if (S.air.roster) S.air.rosterErr = S.air.rosterErr || { message: '読み直し中' }; airChanged(); return; }
    S.fit.view = S.fit.last = null;
    S.air.generation = null; S.air.roster = null; S.air.admissions = null; S.air.presence = null; S.air.details.clear(); S.air.rosterAt = 0; S.air.rosterErr = null;
    if (before && generationId() && before !== generationId()) S.air.restarted = lost;
    airChanged();
  }
  async function syncAir(entrance, force) {
    const A = S.air, now = Date.now();
    const before = S.airV;
    if (entrance && A.entrance && entrance.rev < A.entrance.rev) await newRun();
    if (entrance && JSON.stringify(entrance) !== JSON.stringify(A.entrance)) { A.entrance = entrance; airChanged(); }
    const usable = S.ctx && S.ctx.resident_entrance && S.ctx.resident_entrance.available !== false;
    if (usable && (force || !A.roster || A.rosterErr || (A.entrance && A.roster.rev !== A.entrance.rev)) && (force || !A.tryAt || now - A.tryAt > AIR_RETRY_MS)) await loadRoster();
    if (usable && wantsAdmissions() && A.roster && (A.roster.admissions || []).length && (force || A.admissions === null || A.admissionsRev !== A.roster.rev)) await loadAdmissions();
    if (A.admissions && A.admissions.length && A.roster && !(A.roster.admissions || []).length) { A.admissions = []; A.admissionsRev = A.roster.rev; airChanged(); }
    const here = S.route.name === 'ai' || S.route.name === 'task' || S.route.name === 'inbox';
    if (here && (force || !A.generationAt || now - A.generationAt >= AIR_HEALTH_MS)) {
      A.generationAt = now;
      try { const g = (await TaskApi.health()).server_generation || null; if (g && generationId() && g.generation_id !== generationId()) await newRun(); else if (g) { A.generation = g; airChanged(); } } catch (_) { /* the next answer brings it */ }
    }
    if (here && (A.presence === null || (A.presenceErr && now - A.presenceAt > AIR_RETRY_MS))) await loadPresence();
    let left = 2;
    for (const t of airWanted()) {
      const d = A.details.get(t.task_id), failed = A.failed.get(t.task_id);
      if ((d && d.task.sequence === t.sequence) || (S.detail && S.detail.task_id === t.task_id && S.detail.sequence === t.sequence) || (failed && now - failed < PEEK_RETRY_MS)) continue;
      if (!left--) break;
      await airDetail(t.task_id);
    }
    settleLost();
    return S.airV !== before;
  }
  // Everything an owner's action may have changed, read again at once.
  async function reread(taskIds) {
    for (const id of taskIds || []) S.air.details.delete(id);
    S.air.tryAt = 0;
    await sync();
    await loadRoster();
    await Promise.all((taskIds || []).map(id => airDetail(id)));
    update();
  }
  // The running agent step's unrecorded output (display only). Fetched only
  // while that step runs on the open Task.
  async function syncLive() {
    const d = S.detail;
    if (!d || d.active_step !== 'agent' || d.task_id !== S.route.params.id) { if (S.live) { S.live = null; S.textsV++; return true; } return false; }
    try {
      const r = await TaskApi.live(d.task_id);
      const tail = r.live && r.live.available ? r.live.tail : '';
      if (S.live && S.live.id === d.task_id && S.live.tail === tail) return false;
      S.live = { id: d.task_id, tail, bytes: r.live ? r.live.bytes_total || 0 : 0 };
      S.textsV++;
      return true;
    } catch (_) { return false; }
  }
  async function syncDetail(force) {
    const id = S.route.params.id, gen = S.gen;
    const summary = S.tasks && S.tasks.find(t => t.task_id === id);
    if (S.artsErr === 'refresh') forgetTextErrors();
    // The detail is kept while its record (sequence and integrity) is the same
    // as the list's; only the artifacts are then re-verified, on their own
    // cadence (the server reads each file on every /artifacts call).
    const sameRecord = !force && S.detail && S.detail.task_id === id && summary && summary.sequence === S.detail.sequence
      && !S.artsErr && integrityOf(summary.record_integrity) === integrityOf(S.detailIntegrity);
    if (sameRecord) {
      if (Date.now() - (S.artsAt || 0) < ARTS_RECHECK_MS) return false;
      let arts = [], artsErr = '';
      try { arts = (await TaskApi.artifacts(id)).artifacts || []; } catch (e) { if (e.kind !== 'http') throw e; artsErr = e.message; }
      if (gen !== S.gen || S.route.params.id !== id) return false;
      S.artsAt = Date.now();
      if (artsErr || artsKey(arts) !== artsKey(S.arts)) { S.arts = arts; S.artsErr = artsErr; return true; }
      return false;
    }
    try {
      const d = await TaskApi.get(id);
      let arts = [], artsErr = '';
      try { arts = (await TaskApi.artifacts(id)).artifacts || []; } catch (e) { artsErr = e.message; }
      if (gen !== S.gen || S.route.params.id !== id) return false;
      S.detail = viewTask(d.task); S.detailErr = ''; S.arts = arts; S.artsErr = artsErr; S.artsAt = Date.now();
      S.detailIntegrity = d.record_integrity || null;
      // The closeout of a run that ended without a review (#148).
      S.detailCloseout = d.closeout || null;
      // Why an approved Task is not reflected, or that a hold did not
      // continue on this server (#445 review), or null.
      S.detailHold = d.reflection_hold || null;
      S.detailWarning = d.presence_warning || null;
      // Accepted runs waiting for a generation with enough time (#446).
      S.detailStartHolds = Array.isArray(d.resident_start_holds) ? d.resident_start_holds : [];
      S.detailBootHold = d.boot_check_hold || null;
      // When this run accepted an operation (memory of the run only).
      S.detailObserved = d.observed_at || {};
      airChanged();
      return true;
    } catch (e) {
      if (gen !== S.gen) return false;
      if (e.status === 404 || e.status === 403) { S.detail = null; S.detailErr = e.message; return true; }
      throw e;
    }
  }
  async function loadText(id, art) {
    const k = id + '/' + art.name + '/' + art.sha256;
    if (S.texts.has(k) || S.textErr.has(k)) return;
    S.textErr.set(k, 'loading');
    try {
      const text = await TaskApi.artifactText(id, art.name);
      S.textErr.delete(k);
      S.texts.set(k, text); if (S.texts.size > 80) S.texts.delete(S.texts.keys().next().value);
      if (S.texts.size > 48) S.texts.delete(S.texts.keys().next().value);
    } catch (e) {
      S.textErr.set(k, e.message);
      S.textErrAt.set(k, Date.now());
      // The retry must not wait for the list or the record to change (an
      // unchanged poll draws nothing): once the delay has passed the view is
      // drawn again, and textOf() fetches the text anew if it is still shown.
      const failedAt = S.textErrAt.get(k);
      setTimeout(() => { if (S.textErrAt.get(k) === failedAt) { S.textsV++; update(); } }, TEXT_RETRY_MS + 50);
    }
    S.textsV++;
    update();
  }
  function textOf(id, art) {
    const k = id + '/' + art.name + '/' + art.sha256;
    if (S.texts.has(k)) return { text: S.texts.get(k) };
    const err = S.textErr.get(k);
    if (err && err !== 'loading' && Date.now() - (S.textErrAt.get(k) || 0) >= TEXT_RETRY_MS) { S.textErr.delete(k); S.textErrAt.delete(k); return textOf(id, art); }
    if (!err) { loadText(id, art); return { loading: true }; }
    return err === 'loading' ? { loading: true } : { error: err };
  }

  // ------------------------------------------------------------------ small components
  function pill(task, stale, key) {
    const s = stateOf(task);
    const unverified = !!(task.record_integrity && task.record_integrity.status === 'unverifiable');
    stale = stale || unverified;
    const label = unverified ? '最後に確認できた記録: ' + s.label : stale ? '最終記録: ' + s.label : s.label;
    return h('span', { class: 'pill ' + (s.tone || '') + (stale ? ' stale' : ''), title: unverified ? '現在の記録を検証できません。最後に確認できた記録の状態です。' : stale ? '接続を確認できません。最終記録の状態です。' : s.desc },
      s.spin && !stale ? h('span', { class: 'live-dot', 'aria-hidden': 'true' }) : icon(s.icon || 'info', 12),
      key ? swapText('pill:' + key, label) : label);
  }
  function stateDot(task) { const s = stateOf(task); return h('span', { class: 'dot ' + (s.tone || ''), 'aria-hidden': 'true' }); }
  function btn(label, o = {}) {
    const tag = o.href ? 'a' : 'button';
    const el = h(tag, {
      class: 'btn' + (o.variant ? ' ' + o.variant : '') + (o.size ? ' ' + o.size : ''),
      type: o.href ? null : (o.type || 'button'), href: o.href || null, title: o.title || null,
      target: o.target || null, rel: o.target ? 'noreferrer' : null,
      disabled: !o.href && o.disabled ? true : null, 'aria-disabled': o.href && o.disabled ? 'true' : null,
      'aria-label': o.aria || null, on: o.on ? { click: o.on } : null,
    }, o.icon ? icon(o.icon, 14) : null, label ? h('span', { class: o.labelCls || null, text: label }) : null);
    return el;
  }
  function iconBtn(name, label, on, cls) {
    return h('button', { class: 'icon-btn' + (cls ? ' ' + cls : ''), type: 'button', 'aria-label': label, title: label, on: { click: on } }, icon(name, 16));
  }
  function emptyState({ ico = 'info', title, text, acts }) {
    return h('div', { class: 'empty' }, h('div', null, h('div', { class: 'ico' }, icon(ico, 18)), h('b', { text: title }), text ? h('p', { text }) : null, acts ? h('div', { class: 'acts' }, acts) : null));
  }
  function emptyCard(ico, title, text) {
    return h('div', { class: 'empty-card' }, h('div', { class: 'ico' }, icon(ico, 15)), h('b', { text: title }), text ? h('p', { text }) : null);
  }
  function jsonView(value, cls) {
    const text = JSON.stringify(value, null, 2) ?? 'null';
    const pre = h('pre', { class: 'code json' + (cls ? ' ' + cls : '') });
    const re = /("(?:\\.|[^"\\])*")(\s*:)?|\b(true|false|null)\b|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g;
    let last = 0, m;
    while ((m = re.exec(text))) {
      if (m.index > last) pre.append(text.slice(last, m.index));
      if (m[1]) { pre.append(h('span', { class: m[2] ? 'j-k' : 'j-s', text: m[1] })); if (m[2]) pre.append(m[2]); }
      else pre.append(h('span', { class: m[3] ? 'j-b' : 'j-n', text: m[0] }));
      last = re.lastIndex;
    }
    pre.append(text.slice(last));
    return pre;
  }
  function skeleton(n = 3, cls = 'sk-line') {
    return h('div', { 'aria-hidden': 'true' }, Array.from({ length: n }, (_, i) => h('div', { class: 'sk ' + cls, style: { width: cls === 'sk-line' ? (92 - i * 17) + '%' : '100%' } })));
  }
  function trackDetails(el, key, defaultOpen) {
    const open = defaultOpen ? !S.closed.has(key) : S.open.has(key);
    if (open) el.open = true;
    smoothDetails(el);
    el.addEventListener('toggle', () => {
      if (defaultOpen) { if (el.open) S.closed.delete(key); else S.closed.add(key); }
      else if (el.open) S.open.add(key); else S.open.delete(key);
    });
    return el;
  }
  // Toasts form a deck: the newest in front, older ones tucked behind. Hovering
  // the deck fans it out and pauses every countdown.
  function toastBox() {
    let box = document.querySelector('.toasts');
    if (box) return box;
    box = h('section', { class: 'toasts', 'aria-label': '通知', role: 'status', 'aria-live': 'polite' });
    box.addEventListener('mouseenter', () => { box.classList.add('fanned'); layoutToasts(box); for (const t of box.children) t._pause && t._pause(); });
    box.addEventListener('mouseleave', () => { box.classList.remove('fanned'); layoutToasts(box); for (const t of box.children) t._resume && t._resume(); });
    document.body.append(box);
    return box;
  }
  function layoutToasts(box) {
    const list = [...box.children].filter(t => !t.classList.contains('leaving')).reverse();
    const fanned = box.classList.contains('fanned');
    let offset = 0;
    list.forEach((t, i) => {
      const hgt = t.offsetHeight;
      const y = fanned ? -offset : -i * 10;
      t.style.setProperty('--y', y + 'px');
      t.style.setProperty('--s', fanned ? '1' : String(1 - i * .05));
      t.style.setProperty('--o', i > 2 && !fanned ? '0' : '1');
      t.style.setProperty('z-index', String(100 - i));
      t.toggleAttribute('data-behind', i > 0 && !fanned);
      offset += hgt + 8;
    });
    const front = list[0] ? list[0].offsetHeight : 0;
    box.style.setProperty('height', (fanned ? Math.max(0, offset - 8) : front + Math.min(list.length - 1, 2) * 10) + 'px');
  }
  function toastIcon(err) {
    const s = document.createElementNS(SVG, 'svg');
    s.setAttribute('viewBox', '0 0 20 20'); s.setAttribute('width', '18'); s.setAttribute('height', '18');
    s.setAttribute('class', 'i toast-mark'); s.setAttribute('aria-hidden', 'true');
    const ring = document.createElementNS(SVG, 'circle');
    ring.setAttribute('cx', '10'); ring.setAttribute('cy', '10'); ring.setAttribute('r', '8'); ring.setAttribute('pathLength', '1'); ring.setAttribute('class', 'ring');
    s.append(ring);
    for (const d of err ? ['M10 6v4.6', 'M10 13.6h.01'] : ['M6.6 10.2l2.3 2.3 4.6-4.8']) {
      const path = document.createElementNS(SVG, 'path');
      path.setAttribute('d', d); path.setAttribute('pathLength', '1'); path.setAttribute('class', 'mark');
      s.append(path);
    }
    return s;
  }
  function toast(text, kind, sub) {
    const box = toastBox();
    const err = kind === 'error';
    const life = err ? 5200 : 3400;
    const t = h('div', { class: 'toast' + (err ? ' error' : kind === 'plain' ? ' plain' : '') },
      h('span', { class: 'toast-ico' }, toastIcon(err)),
      h('span', { class: 'toast-text' }, h('b', { text }), sub ? h('small', { text: sub }) : null),
      h('span', { class: 'toast-timer', 'aria-hidden': 'true', style: { 'animation-duration': life + 'ms' } }));
    let left = life, started = 0, timer = 0;
    const leave = () => {
      t.classList.add('leaving');
      layoutToasts(box);
      setTimeout(() => { t.remove(); layoutToasts(box); }, reduced() ? 0 : 260);
    };
    t._resume = () => { clearTimeout(timer); started = performance.now(); timer = setTimeout(leave, left); };
    t._pause = () => { clearTimeout(timer); left = Math.max(500, left - (performance.now() - started)); };
    box.append(t);
    layoutToasts(box);
    if (!reduced()) t.animate([{ transform: 'translateY(14px) scale(.96)', opacity: 0 }, { transform: 'translateY(0px) scale(1)', opacity: 1 }], { duration: 440, easing: EQ });
    if (box.classList.contains('fanned')) started = performance.now(); else t._resume();
  }
  function copy(text, what, done) {
    if (!navigator.clipboard) { toast('この環境ではコピーできません', 'error'); if (done) done(false); return; }
    navigator.clipboard.writeText(text).then(() => { toast(what + 'をコピーしました'); if (done) done(true); }, () => { toast('コピーできませんでした', 'error'); if (done) done(false); });
  }

  // ------------------------------------------------------------------ diff
  // A unified diff by file. With `paths` (the files a view listed), a
  // section header is read whole against them, never split by a pattern.
  function parseDiff(text, paths) {
    const files = [];
    let f = null, o = 0, n = 0;
    for (const line of String(text).replace(/\n$/, '').split('\n')) {
      const known = paths && line.startsWith('diff --git ') ? KagiroiView.diffHeaderPath(line, paths) : null;
      const g = known == null ? /^diff --git a\/(.+?) b\/(.+)$/.exec(line) : null;
      if (known != null || g) { f = { path: known != null ? known : g[2], meta: [], rows: [], add: 0, del: 0, binary: false }; files.push(f); continue; }
      if (!f) { f = { path: '', meta: [], rows: [], add: 0, del: 0, binary: false }; files.push(f); }
      const header = f.rows.length === 0;
      if (header && /^(index |new file mode|deleted file mode|old mode|new mode|similarity index|rename from|rename to|copy from|copy to|--- )/.test(line)) { f.meta.push(line); continue; }
      if (header && line.startsWith('+++ ')) { f.meta.push(line); const p = line.slice(4).replace(/^b\//, ''); if (!f.path && p !== '/dev/null') f.path = p; continue; }
      if (/^Binary files /.test(line) || line === 'GIT binary patch') { f.binary = true; continue; }
      const m = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line);
      if (m) { o = +m[1]; n = +m[2]; f.rows.push({ t: 'hunk', s: line }); continue; }
      const c = line[0];
      if (c === '+') { f.rows.push({ t: 'add', n: n++, s: line.slice(1) }); f.add++; }
      else if (c === '-') { f.rows.push({ t: 'del', o: o++, s: line.slice(1) }); f.del++; }
      else if (c === '\\') f.rows.push({ t: 'meta', s: line });
      else if (f.rows.length) f.rows.push({ t: 'ctx', o: o++, n: n++, s: line.slice(1) });
    }
    return files.filter(x => x.rows.length || x.meta.length || x.binary);
  }
  const diffTotals = files => files.reduce((a, f) => ({ add: a.add + f.add, del: a.del + f.del }), { add: 0, del: 0 });
  // A line with its invisible or reordering characters shown as marks
  // (task_view.js hiddenMarks): text nodes and spans, never markup.
  function marked(text) {
    const parts = KagiroiView.hiddenMarks(text);
    return parts ? parts.map(p => (typeof p === 'string' ? p : h('span', { class: 'hidden-char', title: p.mark + '（見えない文字・向きを変える文字）', text: '⟨' + p.mark + '⟩' }))) : text;
  }
  function diffRows(tbody, rows, from, to) {
    for (const r of rows.slice(from, to)) {
      if (r.t === 'hunk' || r.t === 'meta') {
        tbody.append(h('tr', { class: r.t }, h('td', { class: 'ln' }), h('td', { class: 'ln' }), h('td', { class: 'sign' }), h('td', { class: 'src' }, h('span', null, marked(r.s)), r.t === 'hunk' ? h('span', { class: 'idc-pop', role: 'group', 'aria-label': 'この変更の採否' }, h('button', { type: 'button', class: 'idc-pbtn', disabled: true, title: '採否は承認と同じく未実装です' }, icon('check', 12), '採用', h('kbd', { text: 'Y' })), h('button', { type: 'button', class: 'idc-pbtn', disabled: true, title: '採否は承認と同じく未実装です' }, icon('x', 12), '却下', h('kbd', { text: 'N' }))) : null)));
      } else {
        tbody.append(h('tr', { class: r.t },
          h('td', { class: 'ln', text: r.o ?? '' }), h('td', { class: 'ln', text: r.n ?? '' }),
          h('td', { class: 'sign', text: r.t === 'add' ? '+' : r.t === 'del' ? '−' : '' }),
          r.w ? h('td', { class: 'src' }, r.w.map(([tx, ch]) => ch ? h('span', { class: r.t === 'add' ? 'idc-ins' : 'idc-del' }, marked(tx)) : marked(tx))) : h('td', { class: 'src' }, marked(r.s))));
      }
    }
  }
  // Word-level marks inside paired removed/added lines: the unchanged words
  // stay plain, the changed ones are tinted.
  function markWords(rows) {
    const tok = s => s.match(/\s+|[A-Za-z0-9_]+|[^\sA-Za-z0-9_]/g) || [];
    const align = (a, b) => {
      const L = Array.from({ length: a.length + 1 }, () => new Uint16Array(b.length + 1));
      for (let p = a.length - 1; p >= 0; p--) for (let q = b.length - 1; q >= 0; q--) L[p][q] = a[p] === b[q] ? L[p + 1][q + 1] + 1 : Math.max(L[p + 1][q], L[p][q + 1]);
      const da = [], db = []; let p = 0, q = 0;
      while (p < a.length && q < b.length) { if (a[p] === b[q]) { da.push([a[p++], false]); db.push([b[q++], false]); } else if (L[p + 1][q] >= L[p][q + 1]) da.push([a[p++], true]); else db.push([b[q++], true]); }
      while (p < a.length) da.push([a[p++], true]); while (q < b.length) db.push([b[q++], true]);
      const ns = arr => arr.filter(([tx]) => /\S/.test(tx));
      const common = ns(da).filter(x => !x[1]).length, total = Math.max(ns(da).length, ns(db).length) || 1;
      return { da, db, score: common / total, same: common === total };
    };
    const merge = arr => arr.map(([tx, ch]) => [tx, ch && /\S/.test(tx)]).reduce((acc, [tx, ch]) => { const last = acc[acc.length - 1]; if (last && last[1] === ch) last[0] += tx; else acc.push([tx, ch]); return acc; }, []);
    for (let i = 0; i < rows.length; i++) {
      if (rows[i].t !== 'del') continue;
      let j = i; while (j < rows.length && rows[j].t === 'del') j++;
      let k = j; while (k < rows.length && rows[k].t === 'add') k++;
      if (j - i <= 12 && k - j <= 24) {
        const used = new Set();
        for (let x = i; x < j; x++) {
          const a = tok(rows[x].s); if (a.length > 200) continue;
          let best = null;
          for (let y = j; y < k; y++) { if (used.has(y)) continue; const b2 = tok(rows[y].s); if (b2.length > 200) continue; const r = align(a, b2); if (!best || r.score > best.r.score) best = { y, r }; }
          if (best && best.r.score >= .5 && !best.r.same) { used.add(best.y); rows[x].w = merge(best.r.da); rows[best.y].w = merge(best.r.db); }
        }
      }
      i = k - 1;
    }
  }
  const DIFF_CACHE = new Map();
  // `whole` draws every row at once: a diff the owner says they read.
  function diffView(text, keyPrefix, paths, whole) {
    const cacheKey = paths ? text + '\u0000' + paths.join('\u0000') : text;
    let files = DIFF_CACHE.get(cacheKey);
    if (!files) {
      files = parseDiff(text, paths);
      for (const f of files) { markWords(f.rows); f.hidden = f.rows.reduce((a, r) => a + KagiroiView.hiddenCount(r.s), 0); }
      DIFF_CACHE.set(cacheKey, files);
      if (DIFF_CACHE.size > 12) DIFF_CACHE.delete(DIFF_CACHE.keys().next().value);
    }
    if (!files.length) return emptyCard('diff', '差分はありません', '比較対象の間に変更は記録されていません。');
    const tot = diffTotals(files);
    const out = [h('div', { class: 'diff-summary' }, icon('diff', 15), h('span', { text: files.length + ' ファイル' }), h('span', { class: 'stat-add', text: '+' + tot.add }), h('span', { class: 'stat-del', text: '−' + tot.del }))];
    files.forEach((f, i) => {
      const det = trackDetails(h('details', { class: 'diff-file' }), keyPrefix + ':' + i, true);
      det.append(h('summary', null, icon('chevD', 14, 'chev'), icon('file', 14), h('span', { class: 'path' }, marked(f.path || '(path不明)')),
        f.binary ? h('span', { class: 'pill', text: 'binary' }) : null, f.hidden ? h('span', { class: 'pill orange', text: '見えない文字 ' + f.hidden }) : null,
        h('span', { class: 'stat-add', text: '+' + f.add }), h('span', { class: 'stat-del', text: '−' + f.del })));
      if (f.hidden) det.append(h('div', { class: 'banner warn', role: 'note' }, icon('alert', 15), h('span', { text: KagiroiView.hiddenWarning(f.hidden) })));
      const what = KagiroiView.diffFacts(f.meta);
      if (what.length) det.append(h('div', { class: 'block-note' }, marked(what.join('。') + '。')));
      if (f.binary) det.append(h('div', { class: 'block-note', text: 'binaryの差分は本文を表示しません。証跡タブのdigestで照合してください。' }));
      const tbody = h('tbody');
      const LIMIT = whole ? f.rows.length : 1200;
      diffRows(tbody, f.rows, 0, LIMIT);
      det.append(h('div', { class: 'diff-scroll' }, h('table', { class: 'diff-table' }, tbody)));
      if (f.rows.length > LIMIT) {
        const more = h('div', { class: 'diff-more' }, btn(`残り ${f.rows.length - LIMIT} 行を表示`, { size: 'sm', on: () => { diffRows(tbody, f.rows, LIMIT, f.rows.length); more.remove(); } }));
        det.append(more);
      }
      out.push(det);
    });
    if (whole) return out;
    const hunks = files.reduce((a, f) => a + f.rows.filter(r => r.t === 'hunk').length, 0);
    const bar = h('div', { class: 'idc-foot' }, h('span', { class: 'idc-count' }, h('span', { class: 'idc-num num', text: String(hunks) }), h('span', { text: ' 件の変更' })), h('span', { class: 'grow' }),
      h('span', { class: 'idc-nav' }, h('button', { type: 'button', class: 'idc-icon', 'aria-label': '前の変更', on: { click: e => jumpHunk(e.currentTarget, -1) } }, icon('up', 14)), h('button', { type: 'button', class: 'idc-icon', 'aria-label': '次の変更', on: { click: e => jumpHunk(e.currentTarget, 1) } }, (() => { const sv = icon('up', 14); sv.style.setProperty('transform', 'rotate(180deg)'); return sv; })())),
      h('span', { class: 'idc-note', text: '承認は検証済みの差分全体が対象です' }));
    out.push(bar);
    return out;
  }
  function jumpHunk(btnEl, dir) {
    const root = btnEl.closest('.idc-foot').parentElement;
    const hs = [...root.querySelectorAll('tr.hunk')];
    if (!hs.length) return;
    const sc = btnEl.closest('.scroll') || document.querySelector('.scroll');
    const y = sc ? sc.getBoundingClientRect().top + 60 : 120;
    let idx = hs.findIndex(x => x.getBoundingClientRect().top > y + 4);
    idx = dir > 0 ? (idx < 0 ? 0 : idx) : Math.max(0, (idx < 0 ? hs.length : idx) - 2);
    hs[idx].scrollIntoView({ block: 'start', behavior: reduced() ? 'auto' : 'smooth' });
    hs[idx].animate([{ background: 'rgba(0,96,226,.14)' }, { background: 'transparent' }], { duration: 900, easing: 'ease' });
  }
  function diffMini(text) {
    const files = parseDiff(text);
    const lines = [];
    for (const f of files) {
      lines.push(h('span', { class: 'dl meta', text: f.path || '(path不明)' }));
      for (const r of f.rows) {
        if (lines.length > 18) break;
        lines.push(h('span', { class: 'dl ' + (r.t === 'ctx' ? '' : r.t), text: (r.t === 'add' ? '+ ' : r.t === 'del' ? '− ' : r.t === 'ctx' ? '  ' : '') + r.s }));
      }
      if (lines.length > 18) break;
    }
    return { el: h('div', { class: 'diff-mini' + (lines.length > 14 ? ' fade' : '') }, lines), files, tot: diffTotals(files) };
  }

  // ------------------------------------------------------------------ dialogs, menus, palette
  let overlay = null;
  function closeOverlay() {
    if (!overlay) return;
    const { nodes, restore, sign, onClose } = overlay;
    overlay = null;
    if (onClose) onClose();
    for (const n of nodes) {
      if (reduced()) { n.remove(); continue; }
      n.style.setProperty('pointer-events', 'none');
      for (const el of [n, ...n.querySelectorAll('.palette,.dialog,.signsheet,.matchsheet')]) el.classList.add('leaving');
      setTimeout(() => n.remove(), 170);
    }
    if (restore && restore.isConnected) restore.focus({ preventScroll: true });
    else if (sign) refocus(APP, sign);
  }
  function openOverlay(nodes, focusEl, onClose) {
    closeOverlay();
    overlay = { nodes, restore: document.activeElement, sign: document.activeElement && document.activeElement !== document.body ? focusSign(document.activeElement) : null, onClose };
    document.body.append(...nodes);
    if (focusEl) setTimeout(() => focusEl.focus(), 0);
  }
  function confirmDialog({ title, text, target, sub, confirm, destructive, onConfirm }) {
    const scrim = h('div', { class: 'scrim', on: { click: closeOverlay } });
    const ok = btn(confirm, { variant: destructive ? 'destructive' : 'primary', on: () => { closeOverlay(); onConfirm(); } });
    const cancel = btn('キャンセル', { on: closeOverlay });
    const dlg = h('div', { class: 'dialog', role: 'alertdialog', 'aria-modal': 'true', 'aria-labelledby': 'dlg-title', 'aria-describedby': 'dlg-text' },
      h('h2', { id: 'dlg-title', text: title }), h('p', { id: 'dlg-text', text }),
      target ? h('div', { class: 'target' }, h('span', { text: target }), sub ? h('small', { text: sub }) : null) : null,
      h('div', { class: 'acts' }, cancel, ok));
    trapFocus(dlg);
    openOverlay([scrim, h('div', { class: 'dialog-wrap' }, dlg)], cancel);
  }
  function approvalAvailable() { const c = S.ctx && S.ctx.capabilities; return !!(c && c.approval_available); }
  // Only the last verified record is on screen while the current record or
  // its artifacts cannot be verified. Nothing is approved from that view.
  function lastConfirmedOnly(t) {
    if (!t) return false;
    if (t.record_integrity && t.record_integrity.status === 'unverifiable') return true;
    if (S.detail && S.detail.task_id === t.task_id) return (S.detailIntegrity && S.detailIntegrity.status === 'unverifiable') || (!!S.artsErr && S.artsErr !== 'refresh');
    return false;
  }
  function approvalReady(t) { return approvalAvailable() && !!t && t.state === 'awaiting_approval' && !t.cancel_requested && !lastConfirmedOnly(t); }
  function approvalTitle(t) {
    if (!approvalAvailable()) return 'このserverは承認を受け付けません';
    if (t && lastConfirmedOnly(t)) return '記録または成果物を検証できないため承認できません';
    return approvalReady(t) ? '記録番号・review.diff・基点commitを照合し、指定branchを作成します' : 'レビュー待ちのTaskだけ承認できます';
  }
  // Owner presence (#445). Words for the typed refusals and the two cases
  // where the ceremony cannot run here; null for anything else.
  function presenceText(e) {
    const code = e && e.message;
    if (code === 'presence_required') return '承認の本人確認が必要です。パスキーで確認してから、もう一度承認してください。';
    if (code === 'presence_invalid') return 'パスキーの確認が一致しませんでした（' + (e.detail || '理由不明') + '）。何も変更していません。もう一度承認してください。';
    if (code === 'presence_not_registered') return '承認の本人確認: 未設定です。設定 → 本人確認 でこのMacのパスキーを登録してください。';
    if (code === 'presence_cancelled') return '指紋の確認をやめました。何も変わっていません。';
    if (code === 'presence_credential_exists') return 'このパスキーは登録済みです。';
    if (code === 'presence_store_unavailable') return 'このserverは登録済みのパスキーを読めません（' + (e.detail || '理由不明') + '）。承認も登録もできません。';
    if (code === 'presence_bootstrap_required') return '最初のパスキーの登録には、serverを起動した端末に表示された8文字の登録コードが必要です。';
    if (code === 'presence_bootstrap_invalid') return '登録コードが一致しません。serverを起動した端末の表示を確かめてください。';
    if (code === 'presence_bootstrap_rate_limited') return '登録コードの入力が続いています。少し待ってからもう一度入力してください（1秒に1回、1時間に600回まで）。';
    if (code === 'presence_bootstrap_unavailable') return 'この起動では登録コードが発行されていません。登録コードは、serverの標準エラーが端末のときだけその端末に表示されます。端末で起動し直してください。';
    if (code === 'presence_algorithm_unsupported') return 'このブラウザと認証器の組み合わせでは ML-DSA-87 パスキーを利用できません。';
    if (code === 'presence_registration_closed') return '別のプロセスが http://localhost のページを出せる状態のため、この起動ではパスキーの登録を止めています（' + (e.detail || '') + '）。';
    if (code && code.startsWith('presence_')) return 'パスキーの確認を完了できませんでした（' + code + (e.detail ? ': ' + e.detail : '') + '）。何も変更していません。';
    return null;
  }
  // The settings card: what the server says about the owner's passkeys, and
  // the ceremony that registers this device's. The page keeps no key.
  function presenceCard() {
    const card = h('div', { class: 'card' }, setRow('状態', '確認しています…', null));
    const page = TaskApi.passkeyPage();
    const render = p => {
      const creds = Array.isArray(p.credentials) ? p.credentials : [];
      const unreadable = p.store && p.store.available === false;
      const first = !creds.length && !unreadable;
      const msg = h('p', { class: 'form-msg', role: 'status', 'aria-live': 'polite', style: { padding: '0 16px 12px' } });
      const label = h('input', { class: 'input', value: 'このMac', maxlength: '64', spellcheck: 'false', autocomplete: 'off', 'aria-label': 'パスキーの名前' });
      // The first passkey: the one-time code the server printed on the
      // terminal that started it (never shown by the server over HTTP).
      const code = h('input', { class: 'input mono', placeholder: 'XXXX-XXXX', maxlength: '9', spellcheck: 'false', autocomplete: 'off', 'aria-label': '登録コード（serverを起動した端末に表示）' });
      const closed = p.registration_closed;
      const reg = btn(creds.length ? 'パスキーを追加' : 'このMacのパスキーを登録', { variant: 'primary', icon: 'key', disabled: unreadable || !!closed, on: async () => {
        reg.disabled = true; msg.className = 'form-msg';
        msg.textContent = creds.length ? '登録済みのパスキーで確認してから、新しいパスキーを登録します…' : 'このMacのパスキーを作成しています（Touch IDまたはパスワード）…';
        try { await TaskApi.registerPresence(label.value.trim(), first ? code.value : null); toast('パスキーを登録しました'); load(); }
        catch (e) { reg.disabled = false; msg.className = 'form-msg error'; msg.textContent = presenceText(e) || '登録できませんでした: ' + (e.detail || e.message); }
      } });
      const state = unreadable ? '登録済みのパスキーを読めません（' + (p.store.reason || '理由不明') + '）。登録も、パスキーでの承認もできません。'
        : creds.length ? '登録済み ' + creds.length + ' 件。'
        : p.registration_closed === 'loopback_ipv6_port_held_by_another_process' ? '未登録です。別のプロセスがこのportの[::1]を使っているため、この起動では登録できません。'
        : p.registration_closed ? '未登録です。localhostがこのserverの待ち受けていないアドレスにも向いているため、この起動では登録できません（' + p.registration_closed + '）。'
        : '未登録です。最初の1件は、serverを起動した端末に表示された8文字の登録コードで登録します。コードはserverの標準エラーが端末のときだけ表示し、log・file・この画面には出しません。表示がなければ、端末で起動し直してください。';
      // What is and is not protected, from the server's own setting.
      const mode = p.required_for_all_approvals
        ? setRow('承認での確認', 'このserverは、パスキーの確認がない承認を受け付けません。同じMacの他のプロセスが正しい4項目をそろえても、確認なしでは承認できません。', h('span', { class: 'pill green', text: 'すべての承認で必須' }))
        : setRow('承認での確認', 'このserverは、確認のない承認も受け付けます。この画面はパスキーが登録されていれば承認に確認を付けますが、同じMacの他のプロセス（curlなど）は確認なしで承認できます。すべての承認で必須にするには、serverを --allow-approvals-without-presence を付けずに起動します。', h('span', { class: 'pill', text: '必須にしていない（起動オプションで外している）' }));
      // The inputs go on their own line under the text: beside it, their
      // full width left the text one character wide (#449 diagnostic).
      const control = first ? h('div', { class: 'set-ctl' }, code, label, reg) : h('div', { class: 'set-ctl' }, label, reg);
      // Why registration is closed, and the reflections held for lack of a
      // passkey with the values they would confirm (#449).
      const panelModel = KagiroiView.presencePanel(p, S.tasks || []);
      const closedRow = panelModel.closed ? setRow('待ち受けの確認', panelModel.closed.text + '。パスキーの登録を止めています（' + panelModel.closed.code + '）。', h('span', { class: 'pill orange', text: '登録停止' })) : null;
      const holdRows = panelModel.holds.map(hd => setRow('反映を保留: ' + hd.task_id.slice(0, 17) + '…',
        hd.approval ? '記録番号 ' + hd.approval.approved_sequence + ' · branch ' + hd.approval.target_branch + ' · 基点 ' + String(hd.approval.source_commit).slice(0, 12) + ' · review.diff sha256:' + String(hd.approval.review_diff_sha256).slice(0, 12) + '…' : hd.reason,
        btn('Taskを開く', { size: 'sm', icon: 'chevR', href: '#/tasks/' + enc(hd.task_id) })));
      card.replaceChildren(...[
        setRow('状態', state, h('span', { class: 'pill' + (creds.length && !unreadable ? ' green' : ''), text: unreadable ? '読めません' : creds.length ? '登録済み' : '未設定' })),
        mode,
        closedRow,
        holdRows,
        creds.map(c => setRow(c.label, 'sha256:' + String(c.credential_id_sha256).slice(0, 16) + '… · 署名回数 ' + c.sign_count + ' · ' + new Date(c.created_at_unix_ms).toLocaleString('ja-JP'), null)),
        page.ok ? setRow(creds.length ? 'パスキーを追加' : 'パスキーを登録', creds.length ? '追加には、登録済みのパスキーでの確認が必要です。' : '登録コードを入れて、このMacのTouch IDまたはパスワード、またはiPhoneなどの別の端末で作成します。', control, 'stack')
          : setRow('このページでは登録できません', 'パスキーはIPアドレスのページでは使えません（WebAuthnはIPアドレスをRP IDにできません）。localhostの同じ画面で登録してください。', btn('localhostで開く', { icon: 'external', href: page.url })),
        msg,
        setRow('確認にならないもの', 'loopbackへの到達、Host/Originの一致、ファイル・環境変数・引数の秘密、cookieやtoken、ボタンを押すだけの操作。', null),
        setRow('限界', '同じ利用者として動くプロセスは状態ディレクトリ（登録済みの公開鍵を含む）を書き換えられます。Kagiroiを経由しない操作（直接のgitなど）はこの確認の外です。', h('span', { class: 'pill', text: '明記' })),
      ].flat().filter(Boolean));
    };
    const load = () => TaskApi.presence().then(render, e => card.replaceChildren(setRow('状態', '取得できません: ' + e.message, null)));
    load();
    return card;
  }
  // A reflection held because its approval was granted without the owner's
  // passkey while this server now requires one (#445 review). The owner
  // stops the Task, or confirms the recorded approval with a passkey.
  function holdBanner(t, hold) {
    const approval = (((t.events || []).map(e => e.payload).filter(p => p && p.type === 'approval_granted').pop()) || {}).approval || {};
    // The recorded values the passkey confirms, shown before the owner does.
    const row = (k, v) => [h('dt', { text: k }), h('dd', { class: 'mono', text: v == null ? '—' : String(v) })];
    const values = h('dl', { class: 'hold-values', 'aria-label': '記録された承認の内容' },
      row('Task', t.task_id), row('記録番号', approval.approved_sequence),
      row('review.diff', approval.review_diff_sha256 ? 'sha256:' + approval.review_diff_sha256 : null),
      row('基点commit', approval.source_commit), row('作成するbranch', approval.target_branch));
    const confirm = btn('パスキーで承認し直す', { size: 'sm', icon: 'key', on: () => approveTask(t, { approved_sequence: approval.approved_sequence, review_diff_sha256: approval.review_diff_sha256, source_commit: approval.source_commit, target_branch: approval.target_branch }) });
    return h('div', { class: 'banner warn', role: 'alert' }, icon('shield', 15), h('span', null,
      h('b', { text: '反映を保留しています（' + hold.reason + '）。' }),
      ' この承認はパスキーの確認なしで記録されました。このserverはすべての承認で確認を求めるため、branchを作成しません。停止するか、記録された承認の内容（下）を確かめてから、同じ内容をパスキーで承認し直してください。',
      values, confirm));
  }
  // A hold that did not continue (#445 review): a server that required the
  // owner's passkey held this approval, and this server does not require it.
  function presenceWarningBanner(warning) {
    return h('div', { class: 'banner warn', role: 'alert' }, icon('shield', 15), h('span', null,
      h('b', { text: warning.reflected ? 'パスキーの確認なしで反映しました。' : 'パスキーの確認なしで反映します。' }),
      ' この承認はパスキーの確認なしで記録され、すべての承認で確認を求めて起動したserverでは反映を保留していました。このserverは確認を必須にしていないため、保留は続きません（必須なしで起動し直すと、保留していた承認も反映されます）。保留を続けるには、serverを --allow-approvals-without-presence を付けずに起動します。'));
  }
  const reflectionOf = t => KagiroiView.reflectionOf(t);
  // Capabilities are read from one projection of GET /context (task_view.js
  // capabilityModel); a screen maps a row to its own icon and layout only.
  const CAP_ICON = { runtime: 'tasks', sandbox: 'host', agent: 'spark', models: 'gauge', cycle: 'flask', cargo: 'flask', approval: 'shield', reflect: 'branch', publish: 'pr', guest: 'guest', screen: 'guest', storage: 'storage', events: 'activity' };
  const capRows = () => KagiroiView.capabilityModel(S.ctx);
  const capOk = id => KagiroiView.capabilityUsable(S.ctx, id);
  const capLabel = r => r.label + (r.state === 'unavailable' && r.reason ? '（' + r.reason + '）' : '');
  function trapFocus(box) {
    box.addEventListener('keydown', e => {
      if (e.key !== 'Tab') return;
      const f = [...box.querySelectorAll('button:not([disabled]),a[href],input,select,textarea,[tabindex="0"]')];
      if (!f.length) return;
      const first = f[0], last = f[f.length - 1];
      if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
      else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
    });
  }
  // One way to open a floating panel from its button: below it (above when
  // there is no room or when asked), kept inside the window; arrow keys move
  // between items; Escape or an outside click closes it and focus returns.
  function popover(anchor, panel, o = {}) {
    const r = anchor.getBoundingClientRect();
    if (o.width) panel.style.setProperty('width', o.width + 'px');
    const width = o.width || 260;
    const left = o.align === 'right' ? r.right - width : r.left + (o.dx || 0);
    panel.style.setProperty('left', Math.max(8, Math.min(left, innerWidth - width - 8)) + 'px');
    const above = o.above || (r.bottom + (o.height || 280) > innerHeight && r.top > innerHeight / 2);
    if (above) panel.style.setProperty('bottom', Math.max(8, innerHeight - r.top + 6) + 'px'); else panel.style.setProperty('top', Math.min(r.bottom + 6, innerHeight - 40) + 'px');
    panel.classList.add('pop', above ? 'pop-up' : 'pop-down');
    const sel = o.items || '[role=menuitem]:not(:disabled), [role=menuitemradio]:not(:disabled)';
    panel.addEventListener('keydown', e => {
      if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
      const list = [...panel.querySelectorAll(sel)];
      if (!list.length) return;
      e.preventDefault();
      const i = list.indexOf(document.activeElement);
      list[(i + (e.key === 'ArrowDown' ? 1 : -1) + list.length) % list.length].focus();
    });
    openOverlay([h('div', { class: 'scrim', style: { background: 'transparent' }, on: { click: closeOverlay } }), panel], o.focus || panel.querySelector(sel) || panel.querySelector('button:not(:disabled), input'));
    if (o.after) requestAnimationFrame(() => requestAnimationFrame(o.after));
  }
  // A value that rolls in the direction it moved (the picker's title, the chip).
  function rollValue(box, text, dir) {
    const old = box.lastElementChild;
    if (old && old.dataset.v === text) return;
    const w0 = box.getBoundingClientRect().width;
    if (old) { old.style.setProperty('position', 'absolute'); old.style.setProperty('left', '0'); old.style.setProperty('top', '0'); }
    const el = h('span', { text, data: { v: text } });
    box.append(el);
    if (!old) return;
    if (!dir) { old.remove(); return; }
    const w1 = box.getBoundingClientRect().width;
    if (box.classList.contains('ccc-model-v') && Math.abs(w0 - w1) > 0.5) box.animate([{ width: w0 + 'px' }, { width: w1 + 'px' }], { duration: 240, easing: 'cubic-bezier(.22,1,.36,1)' });
    old.animate([{ translate: '0 0', opacity: 1, filter: 'blur(0)' }, { translate: '0 ' + (-dir * 70) + '%', opacity: 0, filter: 'blur(2px)' }], { duration: 200, easing: 'cubic-bezier(.22,1,.36,1)', fill: 'forwards' }).onfinish = () => old.remove();
    el.animate([{ translate: '0 ' + (dir * 70) + '%', opacity: 0, filter: 'blur(2px)' }, { translate: '0 0', opacity: 1, filter: 'blur(0)' }], { duration: 260, easing: 'cubic-bezier(.22,1,.36,1)' });
  }
  // The model and effort picker. Effort is a slider over the efforts the CLI
  // offers this model for Tasks; it snaps with a spring, and reaching the top
  // effort plays one orchestrated moment (a dot-matrix wave, a glass ripple,
  // speed lines, the value resolving like a readout) and keeps a slow ring
  // while it is held. Reduced motion keeps only short fades. Nothing here is
  // decided locally: every option is from agent_models, and onChange gets the
  // pinned choice ({id, reasoning_effort, origin}).
  const EFFORT_ORDER = ['minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra'];
  const effortRank = e => { const i = EFFORT_ORDER.indexOf(e); return i < 0 ? EFFORT_ORDER.length : i; };
  function openModelPicker(anchor, pinned, onChange, noteEl) {
    const choices = KagiroiView.modelChoices(S.ctx, pinned);
    // A list without a default or an initial choice: the panel starts from
    // the first model on offer, and opening it pins that as a picked choice.
    const firstOffered = choices.models.find(m => !m.disabled && m.efforts.length);
    const start = choices.shown || (choices.available && firstOffered ? { id: firstOffered.id, reasoning_effort: firstOffered.efforts[0].effort, origin: 'picked' } : null);
    if (!start) {
      popover(anchor, h('div', { class: 'mpc mps', role: 'dialog', 'aria-label': 'モデルと思考量' },
        h('div', { class: 'mps-empty' }, icon('info', 15), h('div', null, h('b', { text: 'モデルの一覧を取得できません' }), h('small', { class: 'mono', text: choices.reason || 'agent_models_unavailable' }), h('small', { text: agentEntry().product + 'のログインと通信を確認してください。一覧を取得できるまで依頼は受け付けません。' })))), { above: true, width: 300, align: 'right' });
      return;
    }
    anchor.setAttribute('aria-expanded', 'true');
    let choice = Object.assign({}, start);
    if (!choices.shown) onChange(Object.assign({}, choice));
    const at = choice.id + ':' + choice.reasoning_effort;
    let model = choices.models.find(m => m.id === choice.id);
    let efforts = model.efforts.map(e => e.effort);
    let idx = Math.max(0, efforts.indexOf(choice.reasoning_effort));
    const val = h('div', { class: 'mps-val' });
    const modelLabel = h('span', { text: model.name });
    const toModels = h('button', { type: 'button', class: 'mps-link', title: 'モデルを選ぶ' }, modelLabel, icon('chevR', 12));
    const reset = h('button', { type: 'button', class: 'mps-ib', title: choices.default ? '既定に戻す（' + choices.default.id + ' · ' + choices.default.reasoning_effort + '）' : 'CLIが既定を示していません', 'aria-label': '既定に戻す', disabled: !choices.default }, icon('reset', 15));
    const fill = h('div', { class: 'mps-fill' });
    const fx = h('canvas', { class: 'mps-fx' });
    const dotsEl = h('div', { class: 'mps-dots' });
    const knob = h('div', { class: 'mps-knob' });
    const slider = h('div', { class: 'mps-slider', role: 'slider', tabindex: '0', 'aria-label': '思考量', 'aria-valuemin': '0' }, h('div', { class: 'mps-track' }, fill), fx, dotsEl, knob);
    const ticksEl = h('div', { class: 'mps-ticks', 'aria-hidden': 'true' });
    const note = h('div', { class: 'mps-note', hidden: true });
    const effPane = h('div', { class: 'mps-pane' },
      h('div', { class: 'mps-head' }, h('span', { class: 'mps-ib static', title: '送信時にこの依頼へ固定', 'aria-hidden': 'true' }, icon('pin', 15)), h('div', { class: 'mps-ttl' }, val, toModels), reset),
      slider, ticksEl, note, h('div', { class: 'mpc-foot' }, 'この依頼だけに固定 · 一覧は' + agentEntry().product + 'から'));
    const hl = h('div', { class: 'mps-hl' });
    const list = h('div', { class: 'mps-list' }, hl);
    const back = h('button', { type: 'button', class: 'mps-link' }, icon('chevL', 12), '思考量');
    const modPane = h('div', { class: 'mps-pane', hidden: true }, h('div', { class: 'mps-mhead' }, h('span', { class: 'mps-mtitle', text: 'モデル' }), back), list);
    const panes = h('div', { class: 'mps-panes' }, effPane, modPane);
    const wave = h('div', { class: 'mps-wave' });
    const mcv = h('canvas', { class: 'mps-maxfx' });
    const panel = h('div', { class: 'mpc mps', role: 'dialog', 'aria-label': 'モデルと思考量' }, panes, wave, mcv);
    const ctx = fx.getContext('2d'), mctx = mcv.getContext('2d');
    let acc = [36, 99, 235];
    const hex = getComputedStyle(document.documentElement).getPropertyValue('--blue').trim().replace('#', '');
    if (/^[0-9a-f]{6}$/i.test(hex)) acc = [0, 2, 4].map(i => parseInt(hex.slice(i, i + 2), 16));
    const A = acc.join(',');
    const clamp = (v, a, b) => Math.max(a, Math.min(b, v));
    const n = () => efforts.length;
    let W = 0, H = 0, dpr = 1, PW = 0, PH = 0;
    const PAD = 12, CP = 24;
    const span = () => Math.max(1, W - PAD * 2);
    const pos = i => PAD + span() * i / Math.max(1, n() - 1);
    const valueAt = px => (px - PAD) / span() * (n() - 1);
    const heatAt = v => { v = clamp(v, 0, n() - 1); const i = Math.floor(v), j = Math.min(n() - 1, i + 1); return clamp((effortRank(efforts[i]) + (effortRank(efforts[j]) - effortRank(efforts[i])) * (v - i)) / 5, 0, 1); };
    const atMax = () => idx === n() - 1;
    let dots = [], ticks = [];
    function layout() {
      const r = slider.getBoundingClientRect(); if (!r.width) return false;
      W = r.width; H = r.height; dpr = Math.min(2, window.devicePixelRatio || 1);
      fx.width = Math.round((W + CP * 2) * dpr); fx.height = Math.round((H + CP * 2) * dpr);
      for (const [k, v] of [['width', (W + CP * 2) + 'px'], ['height', (H + CP * 2) + 'px'], ['left', -CP + 'px'], ['top', -CP + 'px']]) fx.style.setProperty(k, v);
      dots.forEach((d, i) => d.style.setProperty('left', pos(i) + 'px'));
      ticks.forEach((t, i) => t.style.setProperty('left', pos(i) + 'px'));
      return true;
    }
    function sizeMax() {
      PW = panel.offsetWidth; PH = panel.offsetHeight; if (!PW) return;
      mcv.width = Math.round(PW * dpr); mcv.height = Math.round(PH * dpr);
      mcv.style.setProperty('width', PW + 'px'); mcv.style.setProperty('height', PH + 'px');
    }
    function buildScale(animate) {
      for (const el of [...dots, ...ticks]) { if (animate) el.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 140, fill: 'forwards' }).onfinish = () => el.remove(); else el.remove(); }
      dots = efforts.map(() => dotsEl.appendChild(h('span', { class: 'mps-dot' })));
      ticks = efforts.map(e => ticksEl.appendChild(h('span', { class: 'mps-tick', text: e })));
      layout();
      slider.setAttribute('aria-valuemax', String(n() - 1));
      if (animate) {
        dots.forEach((d, i) => d.animate([{ scale: 0, opacity: 0 }, { scale: 1, opacity: 1 }], { duration: 360, delay: 120 + i * 45, easing: 'cubic-bezier(.2,.9,.3,1.35)', fill: 'backwards' }));
        ticks.forEach((t, i) => t.animate([{ opacity: 0, translate: '0 -3px', filter: 'blur(2px)' }, { opacity: 1, translate: '0 0', filter: 'blur(0)' }], { duration: 260, delay: 160 + i * 45, easing: 'cubic-bezier(.22,1,.36,1)', fill: 'backwards' }));
      }
    }
    let liveKey = null;
    function showKey(key, dir) {
      if (key === liveKey) return;
      liveKey = key;
      rollValue(val, key, dir);
      ticks.forEach((t, i) => t.classList.toggle('on', efforts[i] === key));
      const d = model.efforts.find(e => e.effort === key);
      slider.setAttribute('aria-valuetext', key + (d && d.description ? '（' + d.description + '）' : ''));
      slider.title = d && d.description ? d.description : '';
    }
    function setNote(text) {
      note.hidden = !text;
      if (text) { note.textContent = text; note.animate([{ opacity: 0, translate: '0 -3px' }, { opacity: 1, translate: '0 0' }], { duration: 220, easing: 'cubic-bezier(.22,1,.36,1)' }); }
    }
    // The pinned choice after each settle: anything moved by hand is "picked".
    function commit(origin) {
      choice = { id: model.id, reasoning_effort: efforts[idx], origin };
      onChange(choice);
    }
    // Springs: the knob, and the end of the band that trails it.
    let x = 0, vx = 0, target = 0, fxEnd = 0, fvx = 0, dragging = false, pointerX = 0, pending = false, prevDiff = 0, travel = 0, origin = choice.origin;
    let charged = false, settledIdx = idx;
    const soft = (v, lo, hi, room) => v < lo ? lo - room * (1 - Math.exp(-(lo - v) / (room * 2))) : v > hi ? hi + room * (1 - Math.exp(-(v - hi) / (room * 2))) : v;
    function magnet(px) {
      const s = clamp(Math.round(valueAt(px)), 0, n() - 1), d = px - pos(s), R = Math.min(26, span() / Math.max(1, n() - 1) * 0.4);
      return Math.abs(d) < R ? pos(s) + Math.sign(d) * R * Math.pow(Math.abs(d) / R, 2.2) : px;
    }
    function aim(i, how) {
      idx = clamp(i, 0, n() - 1); target = pos(idx);
      travel = Math.sign(target - x); prevDiff = x - target; pending = true;
      if (!atMax()) charged = false;
      slider.setAttribute('aria-valuenow', String(idx));
      if (how) origin = how;
    }
    // Effects: light through the band, a ring and a few sparks on settle.
    const sparks = [], rings = [], motes = [];
    let sweep = 0;
    function bandPath(c, cy, r, end) { c.beginPath(); c.moveTo(CP + r, cy - r); c.lineTo(CP + end - r, cy - r); c.arc(CP + end - r, cy, r, -Math.PI / 2, Math.PI / 2); c.lineTo(CP + r, cy + r); c.arc(CP + r, cy, r, Math.PI / 2, Math.PI * 1.5); c.closePath(); }
    function drawFx(dt, heat, end) {
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0); ctx.clearRect(0, 0, W + CP * 2, H + CP * 2);
      if (reduced()) { sparks.length = rings.length = motes.length = 0; return; }
      const cy = CP + H / 2, r = H / 2;
      if (heat > 0.15 && end > H) {
        sweep = (sweep + dt / (2.6 - 1.7 * heat)) % 1.35;
        const sx = CP - 40 + sweep * (end + 80);
        ctx.save(); bandPath(ctx, cy, r, end); ctx.clip();
        const g = ctx.createLinearGradient(sx - 36, 0, sx + 36, 0), a = (0.1 + 0.22 * heat).toFixed(3);
        g.addColorStop(0, 'rgba(255,255,255,0)'); g.addColorStop(0.5, 'rgba(255,255,255,' + a + ')'); g.addColorStop(1, 'rgba(255,255,255,0)');
        ctx.fillStyle = g; ctx.fillRect(sx - 36, cy - r, 72, H); ctx.restore();
      }
      if (reticle.a > 0.05 && end > H) {
        const ra = reticle.a, px = CP - 60 + ((performance.now() / 1000 / 3.4) % 1) * (end + 120);
        ctx.save(); bandPath(ctx, cy, r, end); ctx.clip();
        const g = ctx.createLinearGradient(px - 60, 0, px + 60, 0);
        g.addColorStop(0, 'rgba(255,255,255,0)'); g.addColorStop(0.3, 'rgba(214,200,255,' + (0.3 * ra).toFixed(3) + ')'); g.addColorStop(0.5, 'rgba(255,255,255,' + (0.38 * ra).toFixed(3) + ')'); g.addColorStop(0.7, 'rgba(196,244,232,' + (0.3 * ra).toFixed(3) + ')'); g.addColorStop(1, 'rgba(255,255,255,0)');
        ctx.fillStyle = g; ctx.fillRect(px - 60, cy - r, 120, H); ctx.restore();
        if (Math.random() < dt * 9 * ra) motes.push({ x: 8 + Math.random() * (end - 16), y: -r + 2, vy: -(10 + Math.random() * 16), life: 0, max: 0.7 + Math.random() * 0.6, s: 1 + Math.random() * 1.2 });
      }
      for (let i = motes.length - 1; i >= 0; i--) { const m = motes[i]; m.life += dt; if (m.life > m.max) { motes.splice(i, 1); continue; } m.y += m.vy * dt; ctx.fillStyle = 'rgba(' + A + ',' + ((1 - m.life / m.max) * 0.7).toFixed(3) + ')'; ctx.fillRect(CP + m.x - m.s / 2, cy + m.y - m.s / 2, m.s, m.s); }
      for (let i = rings.length - 1; i >= 0; i--) { const g = rings[i]; g.life += dt; const t = g.life / g.max; if (t >= 1) { rings.splice(i, 1); continue; } const e = 1 - Math.pow(1 - t, 3); ctx.strokeStyle = 'rgba(' + A + ',' + (0.35 * (1 - t)).toFixed(3) + ')'; ctx.lineWidth = 1.5 * (1 - t) + 0.4; ctx.beginPath(); ctx.arc(CP + g.x, cy, 10 + 14 * e, 0, Math.PI * 2); ctx.stroke(); }
      for (let i = sparks.length - 1; i >= 0; i--) { const s = sparks[i]; s.life += dt; if (s.life > s.max) { sparks.splice(i, 1); continue; } const k = Math.exp(-6 * dt); s.vx *= k; s.vy *= k; s.x += s.vx * dt; s.y += s.vy * dt; const a = 1 - s.life / s.max; ctx.fillStyle = 'rgba(' + A + ',' + (0.75 * a).toFixed(3) + ')'; ctx.beginPath(); ctx.arc(CP + s.x, cy + s.y, s.s * a + 0.3, 0, Math.PI * 2); ctx.fill(); }
    }
    // Reaching the top effort: one orchestrated moment, then a held ring.
    const blast = { t: -1, streaks: [] }, reticle = { a: 0, rot: 0 };
    let origin2 = [0, 0];
    const GLYPHS = 'abcdefghijklmnopqrstuvwxyz0123456789/+=<>';
    function decode(box) {
      const el = box.lastElementChild; if (!el || reduced()) return;
      const final = el.dataset.v || el.textContent, t0 = performance.now(), lockW = box.classList.contains('ccc-model-v') ? box.getBoundingClientRect().width : 0;
      if (lockW) box.style.setProperty('width', lockW + 'px');
      const tick = () => {
        const p = Math.min(1, (performance.now() - t0) / 520), k = Math.floor(p * p * (final.length + 1));
        let s = final.slice(0, k);
        for (let i = k; i < final.length; i++) s += GLYPHS[Math.floor(Math.random() * GLYPHS.length)];
        if (p < 1 && el.isConnected) { el.textContent = s; requestAnimationFrame(tick); } else { el.textContent = final; if (lockW) box.style.removeProperty('width'); }
      };
      tick();
    }
    function reachMax() {
      charged = true;
      if (reduced()) return;
      sizeMax();
      blast.t = 0;
      blast.streaks = Array.from({ length: 30 }, () => {
        const flat = Math.random() < 0.6, a = flat ? (Math.random() < 0.55 ? Math.PI : 0) + (Math.random() - 0.5) * 0.3 : Math.random() * Math.PI * 2;
        return { a, d: 8 + Math.random() * 6, v: 420 + Math.random() * 680, len: 12 + Math.random() * 40, w: Math.random() < 0.3 ? 1.3 : 0.7 };
      });
      decode(val); decode(anchor.querySelector('.ccc-model-v') || val);
      knob.animate([{ scale: 1 }, { scale: 0.84, offset: 0.18 }, { scale: 1.22, offset: 0.5 }, { scale: 1 }], { duration: 560, easing: 'ease-out' });
      panel.animate([{ translate: '0 0' }, { translate: '0 -3px', offset: 0.3 }, { translate: '0 0' }], { duration: 620, easing: 'cubic-bezier(.22,1,.36,1)' });
    }
    function roundRect(c, w, hh, r) { c.beginPath(); c.moveTo(r, 0); c.arcTo(w, 0, w, hh, r); c.arcTo(w, hh, 0, hh, r); c.arcTo(0, hh, 0, 0, r); c.arcTo(0, 0, w, 0, r); c.closePath(); }
    function drawMax(dt) {
      if (panel.offsetWidth !== PW || panel.offsetHeight !== PH) sizeMax();
      if (!PW) return;
      mctx.setTransform(dpr, 0, 0, dpr, 0, 0); mctx.clearRect(0, 0, PW, PH);
      if (reduced()) { blast.t = -1; wave.style.setProperty('opacity', '0'); return; }
      const [ox, oy] = origin2;
      mctx.save(); roundRect(mctx, PW, PH, 12); mctx.clip();
      if (blast.t >= 0) {
        blast.t += dt;
        const t = blast.t / 1.15;
        if (t >= 1) { blast.t = -1; wave.style.setProperty('opacity', '0'); }
        else {
          const maxR = Math.hypot(Math.max(ox, PW - ox), Math.max(oy, PH - oy)) + 24;
          const ring = lag => (1 - Math.pow(1 - Math.min(1, Math.max(0, blast.t - lag) / 0.95), 3)) * maxR;
          const R = ring(0), fade = Math.pow(1 - t, 0.7);
          wave.style.setProperty('--wx', ox.toFixed(1) + 'px'); wave.style.setProperty('--wy', oy.toFixed(1) + 'px'); wave.style.setProperty('--wr', R.toFixed(1) + 'px'); wave.style.setProperty('opacity', (1 - t).toFixed(3));
          mctx.fillStyle = 'rgb(' + A + ')';
          for (let y = 4; y < PH; y += 8) for (let xx = 4; xx < PW; xx += 8) {
            const d = Math.hypot(xx - ox, y - oy), b = Math.exp(-((d - R) ** 2) / 450), trail = d < R ? 0.08 * Math.exp(-(R - d) / 50) : 0, a = (b * 0.62 + trail) * fade;
            if (a < 0.02) continue;
            const push = b * 2.6, ux = (xx - ox) / (d || 1), uy = (y - oy) / (d || 1), s = 0.7 + b * 1.3;
            mctx.globalAlpha = a; mctx.fillRect(xx + ux * push - s / 2, y + uy * push - s / 2, s, s);
          }
          mctx.globalAlpha = 1;
          for (const [lag, al] of [[0, 0.6], [0.09, 0.32], [0.18, 0.16]]) { const rr = ring(lag); if (rr <= 1) continue; mctx.strokeStyle = 'rgba(' + A + ',' + (al * (1 - t)).toFixed(3) + ')'; mctx.lineWidth = 1; mctx.beginPath(); mctx.arc(ox, oy, rr, 0, Math.PI * 2); mctx.stroke(); }
          for (const s of blast.streaks) {
            s.d += s.v * dt; s.v *= Math.exp(-3 * dt);
            const hx = ox + Math.cos(s.a) * s.d, hy = oy + Math.sin(s.a) * s.d, bk = Math.max(0, s.d - s.len), tx = ox + Math.cos(s.a) * bk, ty = oy + Math.sin(s.a) * bk;
            const g = mctx.createLinearGradient(tx, ty, hx, hy); g.addColorStop(0, 'rgba(' + A + ',0)'); g.addColorStop(1, 'rgba(' + A + ',' + (0.9 * (1 - t)).toFixed(3) + ')');
            mctx.strokeStyle = g; mctx.lineWidth = s.w; mctx.beginPath(); mctx.moveTo(tx, ty); mctx.lineTo(hx, hy); mctx.stroke();
          }
        }
      }
      const want = charged && atMax() && !dragging ? 1 : 0;
      reticle.a += (want - reticle.a) * Math.min(1, dt * (want ? 5 : 12));
      if (reticle.a > 0.01) {
        reticle.rot += dt;
        const sc = 0.65 + 0.35 * reticle.a;
        for (const [r, segs, sw, lw, spd, al] of [[16, 3, 0.9, 1.25, 1.3, 0.6], [21, 6, 0.42, 1, -0.8, 0.42]]) {
          mctx.strokeStyle = 'rgba(' + A + ',' + (al * reticle.a).toFixed(3) + ')'; mctx.lineWidth = lw;
          for (let k = 0; k < segs; k++) { const a0 = reticle.rot * spd + k * Math.PI * 2 / segs; mctx.beginPath(); mctx.arc(ox, oy, r * sc, a0, a0 + sw); mctx.stroke(); }
        }
        mctx.fillStyle = 'rgba(' + A + ',' + (0.7 * reticle.a).toFixed(3) + ')';
        for (let k = 0; k < 4; k++) { const a0 = -reticle.rot * 0.5 + k * Math.PI / 2, r = 26 * sc; mctx.fillRect(ox + Math.cos(a0) * r - 1, oy + Math.sin(a0) * r - 1, 2, 2); }
      }
      mctx.restore();
    }
    function onDetent(key, dir) {
      showKey(key, dir);
      const d = dots[efforts.indexOf(key)];
      if (d) d.animate([{ scale: 1 }, { scale: 2 }, { scale: 1 }], { duration: 300, easing: 'cubic-bezier(.2,.9,.3,1.35)' });
    }
    function onSettle() {
      const first = settledIdx !== idx; settledIdx = idx;
      commit(origin);
      if (atMax() && first) { reachMax(); return; }
      if (atMax()) charged = true;
      if (!reduced()) {
        rings.push({ x, life: 0, max: 0.5 });
        for (let i = 0; i < 6; i++) { const a = Math.random() * Math.PI * 2, sp = 50 + Math.random() * 70; sparks.push({ x, y: 0, vx: Math.cos(a) * sp, vy: Math.sin(a) * sp * 0.6, life: 0, max: 0.35 + Math.random() * 0.25, s: 0.8 + Math.random() * 0.9 }); }
      }
      knob.animate([{ scale: 1 }, { scale: 1.12 }, { scale: 1 }], { duration: 280, easing: 'cubic-bezier(.2,.9,.3,1.35)' });
    }
    let last = performance.now(), done = false;
    function frame(now) {
      if (!panel.isConnected) { if (!done && last) finish(); return; }
      const dt = Math.min(0.05, (now - last) / 1000); last = now;
      if (W || layout()) {
        if (dragging) target = soft(magnet(pointerX), PAD, W - PAD, 10);
        for (let s = 0; s < 4; s++) {
          const h4 = dt / 4, k = reduced() ? (dragging ? 3200 : 1200) : (dragging ? 1400 : 520), c = 2 * Math.sqrt(k) * (reduced() ? 1 : dragging ? 0.9 : 0.5);
          vx += (-k * (x - target) - c * vx) * h4; x += vx * h4;
          if (reduced()) { fxEnd = x; fvx = 0; } else { const fk = 300, fc = 2 * Math.sqrt(fk) * 0.95; fvx += (-fk * (fxEnd - x) - fc * fvx) * h4; fxEnd += fvx * h4; }
        }
        let probe = x;
        if (!dragging && travel && Math.sign(x - target) === travel) probe = target;
        const key = efforts[clamp(Math.round(valueAt(probe)), 0, n() - 1)];
        if (key !== liveKey) onDetent(key, effortRank(key) > effortRank(liveKey) ? 1 : -1);
        const diff = x - target;
        if (pending && !dragging && (Math.abs(diff) < 0.8 || Math.sign(diff) !== Math.sign(prevDiff))) { pending = false; onSettle(); }
        prevDiff = diff;
        const v = clamp(valueAt(x), 0, n() - 1), heat = heatAt(v), kx = soft(x, PAD, W - PAD, 3);
        const end = Math.min(W, Math.max(H, Math.max(kx, fxEnd) + 10));
        fill.style.setProperty('width', end + 'px');
        fill.style.setProperty('background-color', 'rgba(' + A + ',' + (0.24 + 0.66 * heat).toFixed(3) + ')');
        panel.style.setProperty('--glow', 'rgba(' + A + ',' + (0.025 + 0.07 * heat).toFixed(3) + ')');
        let sx = 1, sy = 1;
        if (!reduced()) { const sp = Math.min(Math.abs(vx) / 3200, 0.14); sx = 1 + sp; sy = 1 - sp * 0.5; }
        const press = dragging && !reduced() ? 1.06 : 1;
        knob.style.setProperty('transform', 'translateX(' + (kx - 10).toFixed(2) + 'px) scale(' + (sx * press).toFixed(3) + ',' + (sy * press).toFixed(3) + ')');
        const onDot = heat > 0.4 ? 'rgba(255,255,255,.8)' : 'rgba(' + A + ',.9)';
        dots.forEach((d, i) => { if (pos(i) < x - 3) d.style.setProperty('background', onDot); else d.style.removeProperty('background'); });
        drawFx(dt, heat, end);
        const pr = panel.getBoundingClientRect(), sr = slider.getBoundingClientRect(), sc = pr.width / (panel.offsetWidth || 1);
        origin2 = [(sr.left - pr.left) / sc + kx, (sr.top - pr.top) / sc + H / 2];
        drawMax(dt);
      }
      requestAnimationFrame(frame);
    }
    // Closing (Escape, outside click): the chip and one line say what is pinned.
    function finish() {
      done = true;
      anchor.setAttribute('aria-expanded', 'false');
      const now = choice.id + ':' + choice.reasoning_effort, label = choice.id + ' · ' + choice.reasoning_effort;
      if (noteEl) {
        noteEl.textContent = now !== at ? '⎿ ' + label + ' に変更 · この依頼に固定' : '⎿ ' + label + ' のまま';
        noteEl.animate([{ opacity: 0, translate: '0 4px' }, { opacity: 1, translate: '0 0' }], { duration: 260, easing: 'cubic-bezier(.22,1,.36,1)' });
        clearTimeout(noteEl._hide); noteEl._hide = setTimeout(() => { noteEl.textContent = ''; }, 6000);
      }
      if (now !== at) anchor.animate([{ boxShadow: '0 0 0 0 rgba(' + A + ',.35)' }, { boxShadow: '0 0 0 6px rgba(' + A + ',0)' }], { duration: 600, easing: 'cubic-bezier(.22,1,.36,1)' });
    }
    // Pointer and keys. Arrow keys stay with the slider (not the list).
    const localX = e => e.clientX - slider.getBoundingClientRect().left;
    slider.addEventListener('pointerdown', e => { if (e.button !== 0) return; slider.setPointerCapture(e.pointerId); dragging = true; pointerX = localX(e); slider.focus({ preventScroll: true }); e.preventDefault(); });
    slider.addEventListener('pointermove', e => { if (dragging) pointerX = localX(e); });
    const release = () => { if (!dragging) return; dragging = false; aim(Math.round(valueAt(clamp(target, PAD, W - PAD))), 'picked'); };
    slider.addEventListener('pointerup', release);
    slider.addEventListener('pointercancel', release);
    slider.addEventListener('keydown', e => {
      const m = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 };
      let to;
      if (e.key in m) to = idx + m[e.key]; else if (e.key === 'Home') to = 0; else if (e.key === 'End') to = n() - 1; else return;
      e.preventDefault(); e.stopPropagation();
      if (to < 0 || to > n() - 1) { knob.animate([{ translate: '0 0' }, { translate: (to < 0 ? -4 : 4) + 'px 0' }, { translate: '0 0' }], { duration: 240, easing: 'ease-out' }); return; }
      aim(to, 'picked');
    });
    // Model list, with a highlight that slides to the row under the pointer.
    function moveHl(row) {
      if (!row) { hl.style.setProperty('opacity', '0'); return; }
      hl.style.setProperty('top', row.offsetTop + 'px'); hl.style.setProperty('height', row.offsetHeight + 'px'); hl.style.setProperty('opacity', '1');
    }
    function chooseModel(next, wantEffort, how) {
      if (!next || next.disabled) return;
      const prev = efforts[idx];
      model = next; efforts = model.efforts.map(e => e.effort); modelLabel.textContent = model.name;
      let effort = wantEffort || prev, msg = '';
      if (!efforts.includes(effort)) {
        const lower = efforts.filter(e => effortRank(e) <= effortRank(effort));
        const to = lower.length ? lower[lower.length - 1] : (efforts.includes(model.default_effort) ? model.default_effort : efforts[0]);
        msg = model.name + ' は ' + effort + ' に対応していないため ' + to + ' にしました。'; effort = to;
      }
      showPane(false);
      settledIdx = -1; charged = false;
      requestAnimationFrame(() => { buildScale(true); liveKey = null; aim(efforts.indexOf(effort), how); setNote(msg); });
    }
    function paintList() {
      list.querySelectorAll('.mps-row').forEach(r => r.remove());
      const rows = [];
      if (choices.default) {
        const d = choices.models.find(m => m.id === choices.default.id);
        rows.push({ label: '既定', sub: agentEntry().product + 'の既定 · ' + (d ? d.name : choices.default.id) + ' · ' + choices.default.reasoning_effort, pick: () => chooseModel(d, choices.default.reasoning_effort, 'cli_default'), current: choice.origin === 'cli_default' });
      }
      for (const m of choices.models) rows.push({ label: m.name, sub: m.disabled ? '選べません — ' + m.reason : (m.description || m.id), mono: m.id, disabled: m.disabled, pick: () => chooseModel(m, null, 'picked'), current: choice.origin !== 'cli_default' && m.id === model.id });
      for (const r of rows) {
        const b = h('button', { type: 'button', class: 'mps-row', 'aria-disabled': r.disabled ? 'true' : null, title: r.mono || null }, h('span', null, h('b', { text: r.label }), h('small', { text: r.sub })), r.current ? icon('check', 14, 'mps-ck') : null);
        b.addEventListener('pointerenter', () => moveHl(b));
        b.addEventListener('focus', () => moveHl(b));
        b.addEventListener('click', () => { if (r.disabled) { b.animate([{ translate: '0 0' }, { translate: '-5px 0' }, { translate: '4px 0' }, { translate: '-2px 0' }, { translate: '0 0' }], { duration: 300 }); return; } r.pick(); });
        list.append(b);
        if (r.current) requestAnimationFrame(() => moveHl(b));
      }
      list.onpointerleave = () => moveHl(list.querySelector('.mps-ck') ? list.querySelector('.mps-ck').closest('.mps-row') : null);
    }
    function showPane(models) {
      const to = models ? modPane : effPane, from = models ? effPane : modPane;
      if (!to.hidden) return;
      const h0 = panes.offsetHeight;
      if (models) paintList();
      from.hidden = true; to.hidden = false;
      const h1 = panes.offsetHeight;
      if (!models) layout();
      panes.animate([{ height: h0 + 'px' }, { height: h1 + 'px' }], { duration: 280, easing: 'cubic-bezier(.22,1,.36,1)' });
      to.animate([{ translate: (models ? 24 : -24) + 'px 0', opacity: 0, filter: 'blur(2px)' }, { translate: '0 0', opacity: 1, filter: 'blur(0)' }], { duration: 280, easing: 'cubic-bezier(.22,1,.36,1)' });
      const f = models ? modPane.querySelector('.mps-row:not([aria-disabled])') : toModels;
      if (f) f.focus({ preventScroll: true });
    }
    toModels.addEventListener('click', () => showPane(true));
    back.addEventListener('click', () => showPane(false));
    reset.addEventListener('click', () => {
      if (!choices.default) return;
      reset.querySelector('svg').animate([{ rotate: '0deg' }, { rotate: '-360deg' }], { duration: 480, easing: 'cubic-bezier(.22,1,.36,1)' });
      const d = choices.models.find(m => m.id === choices.default.id);
      if (d && d !== model) chooseModel(d, choices.default.reasoning_effort, 'cli_default');
      else { aim(efforts.indexOf(choices.default.reasoning_effort), 'cli_default'); setNote(''); }
    });
    panel.addEventListener('keydown', e => { if (e.key === 'Escape' && !modPane.hidden) { e.stopPropagation(); e.preventDefault(); showPane(false); } });
    if (model.disabled) setNote('この依頼に固定したモデルを、serverが今は提供していません（' + model.reason + '）。別のモデルを選んでください。');
    popover(anchor, panel, { above: true, width: 300, align: 'right', items: '.mps-pane:not([hidden]) .mps-row:not([aria-disabled])', focus: slider });
    buildScale(false);
    x = fxEnd = target = pos(idx);
    showKey(efforts[idx], 0);
    sizeMax();
    if (atMax()) charged = true;
    requestAnimationFrame(t => { last = t; frame(t); });
  }
  function openMenu(anchor, items) {
    const menu = h('div', { class: 'menu', role: 'menu' });
    for (const it of items) {
      if (it === '-') { menu.append(h('hr')); continue; }
      const props = { role: 'menuitem', tabindex: '-1' };
      const el = it.href
        ? h('a', { ...props, href: it.href, target: it.target || null, rel: it.target ? 'noreferrer' : null, on: { click: () => closeOverlay() } }, icon(it.icon, 15), h('span', { text: it.label }))
        : h('button', { ...props, type: 'button', on: { click: () => { closeOverlay(); it.on(); } } }, icon(it.icon, 15), h('span', { text: it.label }));
      menu.append(el);
    }
    popover(anchor, menu, { align: 'right', width: 240 });
  }

  // What this workbench can do right now, derived from the server's context
  // only: done items are connected, the rest are not.
  function readiness() {
    const cap = id => { const r = KagiroiView.capabilityOf(S.ctx, id); return { id, label: r.name, ok: r.state !== 'unavailable', href: '#/settings?s=caps' }; };
    return [
      { id: 'server', label: 'Task serverに接続', ok: S.conn.ok === true, href: '#/settings?s=server' },
      { id: 'repo', label: 'repositoryを固定', ok: !!(S.ctx && S.ctx.repository), href: '#/settings?s=server' },
      cap('runtime'), cap('agent'), cap('cycle'), cap('approval'), cap('reflect'), cap('guest'), cap('publish'),
    ];
  }
  // Profile menu with the readiness bar and the next step under it.
  function openProfile(anchor) {
    const items = readiness(), done = items.filter(x => x.ok).length, next = items.find(x => !x.ok);
    const item = (ic, label, on, extra) => h('button', { type: 'button', role: 'menuitem', tabindex: '-1', class: 'pm-item', on: { click: () => { closeOverlay(); on(); } } }, icon(ic, 16), h('span', { text: label }), extra || null);
    const fill = h('span', { class: 'pm-fill', style: { '--v': String(done / items.length) } });
    const card = h('div', { class: 'pm', role: 'menu', 'aria-label': '利用者' },
      h('div', { class: 'pm-user' }, h('span', { class: 'pm-av' }, icon('key', 16)), h('span', { class: 'pm-who' }, h('b', { text: 'ローカル利用者' }), h('small', { text: footText() }))),
      h('div', { class: 'pm-items' },
        item('settings', '設定', () => go('#/settings')),
        item('guest', 'Kagiroiの画面を別ウィンドウで開く', () => window.open('/#/screen', 'kagiroi-screen', 'width=1180,height=780')),
        item('keyboard', '使い方', () => openTips()),
        item('check', 'はじめに', () => openSetupGuide()),
        item({ system: 'auto', light: 'sun', dark: 'moon' }[S.prefs.theme] || 'auto', 'テーマ: ' + ({ system: 'システム', light: 'ライト', dark: 'ダーク' }[S.prefs.theme] || 'システム'), () => setTheme({ system: 'light', light: 'dark', dark: 'system' }[S.prefs.theme] || 'system'))),
      h('div', { class: 'pm-setup' }, h('div', { class: 'pm-setup-head' }, h('span', { text: 'Kagiroiの準備' }), h('span', { class: 'num', text: done + '/' + items.length })),
        h('span', { class: 'pm-track' }, fill),
        next ? h('button', { type: 'button', role: 'menuitem', tabindex: '-1', class: 'pm-next', on: { click: () => { closeOverlay(); go(next.href); } } }, h('span', { class: 'pm-hint', text: '次:' }), h('span', { class: 'pm-next-l', text: next.label }), icon('chevR', 16)) : null));
    popover(anchor, card, { above: true, width: 264, after: () => card.setAttribute('data-filled', '') });
  }
  // Getting started: grouped steps that strike through when done. Done is read
  // from the records and the capability table; no step can be ticked by hand.
  function openSetupGuide() {
    const r = readiness(), ok = id => (r.find(x => x.id === id) || {}).ok;
    const ts = S.tasks || [];
    const groups = [
      { id: 'connect', title: '接続を確認', tasks: [{ l: 'Task serverに接続', d: ok('server'), href: '#/settings?s=server' }, { l: 'repositoryを固定', d: ok('repo'), href: '#/settings?s=server' }, { l: 'Taskの受付と記録', d: ok('runtime'), href: '#/settings?s=caps' }] },
      { id: 'first', title: '最初のTask', tasks: [{ l: ok('agent') ? '自然文で依頼する' : '差分を持ち込んで依頼する', d: ts.length > 0, href: '#/new' }, { l: '経過と検証を見る', d: ts.some(t => TERMINAL.has(t.state) || groupOf(t) === 'review'), href: '#/tasks' }, { l: '差分をレビューして承認する', d: ts.some(t => t.state === 'completed' && t.terminal_reason === 'reflected_to_designated_branch'), href: '#/inbox' }] },
      { id: 'later', title: 'このserverで使えない機能', tasks: r.filter(x => !x.ok && !['server', 'repo', 'runtime'].includes(x.id)).map(x => ({ l: x.label, d: false, locked: true })) },
    ];
    const all = groups.flatMap(g => g.tasks).filter(x => !x.locked), done = all.filter(x => x.d).length;
    const shown = groups.filter(g => g.tasks.length);
    let open = (shown.find(g => g.tasks.some(x => !x.d && !x.locked)) || shown[0]).id;
    const card = h('div', { class: 'dialog sgc', role: 'dialog', 'aria-modal': 'true', 'aria-label': 'はじめに' });
    const paint = () => card.replaceChildren(
      h('div', { class: 'sgc-head' }, h('b', { class: 'sgc-title', text: 'はじめに' }), h('span', { class: 'grow' }), h('button', { type: 'button', class: 'sgc-x', 'aria-label': '閉じる', on: { click: closeOverlay } }, icon('x', 15))),
      h('div', { class: 'sgc-progress' }, h('span', { class: 'sgc-track', role: 'progressbar', 'aria-valuenow': String(done), 'aria-valuemax': String(all.length) }, h('span', { class: 'sgc-fill', style: { '--v': String(done / all.length) } })), h('span', { class: 'sgc-count num', text: done + '/' + all.length })),
      h('div', { class: 'sgc-groups' }, shown.map(g => {
        const gd = g.tasks.every(x => x.d), isOpen = open === g.id;
        return h('div', { class: 'sgc-group' + (isOpen ? ' open' : '') },
          h('button', { type: 'button', class: 'sgc-ghead', 'aria-expanded': isOpen ? 'true' : 'false', on: { click: () => { open = isOpen ? null : g.id; paint(); } } }, h('span', { class: 'sgc-gtitle' + (gd ? ' done' : ''), text: g.title }), h('span', { class: 'sgc-gcount', text: g.tasks.filter(x => x.d).length + '/' + g.tasks.length }), icon('chevD', 14, 'sgc-chev')),
          h('div', { class: 'sgc-panel' }, h('div', { class: 'sgc-tasks' }, g.tasks.map(x => h(x.href && !x.locked ? 'a' : 'span', { class: 'sgc-task', href: x.href && !x.locked ? x.href : null, data: { state: x.d ? 'done' : x.locked ? 'locked' : 'current' }, on: x.href ? { click: () => closeOverlay() } : null }, h('span', { class: 'sgc-mark' }, x.d ? icon('check', 10) : x.locked ? icon('lock', 10) : null), h('span', { class: 'sgc-label', text: x.l }))))));
      })));
    paint();
    openOverlay([h('div', { class: 'scrim', on: { click: closeOverlay } }), card], card.querySelector('.sgc-ghead'));
  }
  // Tips: short tips with one action each; a taken tip turns into its done
  // state for this tab.
  function openTips() {
    S.ui.tipsDone = S.ui.tipsDone || new Set();
    const tips = [
      { id: 'k', title: 'どこからでも移動', text: '⌘K でTask・画面・操作を1つの欄から探せます。', act: '試す', run: () => openPalette() },
      { id: 'screen', title: 'Kagiroiの画面を見ながら', text: '右の画面を広げたり、別ウィンドウに出したりできます。', act: '広げる', run: () => { S.prefs.dock = 'wide'; savePrefs(); APP.classList.add('dock-wide'); } },
      { id: 'patch', title: '依頼を作る', text: '自然文で書くか、差分を持ち込みます。どちらも同じTaskとして記録されます。', act: '依頼を作る', run: () => go('#/new') },
      { id: 'inbox', title: '判断待ちをまとめて', text: 'レビューが必要なTaskを、左に一覧・右に差分で確認できます。', act: '開く', run: () => go('#/inbox') },
      { id: 'evals', title: '検証の一覧', text: '修正前の失敗再現と修正後の成功を、Taskをまたいで比べます。', act: '見る', run: () => { S.prefs.taskView = 'verify'; savePrefs(); go('#/tasks'); } },
      { id: 'setup', title: 'いまできること', text: '接続済みの能力と、未接続の項目を確認します。', act: '確認する', run: () => go('#/settings?s=setup') },
    ];
    const count = h('span', { class: 'tips-count num' });
    const paintCount = () => { count.textContent = [...S.ui.tipsDone].filter(id => tips.some(x => x.id === id)).length + '/' + tips.length + ' 完了'; };
    const grid = h('div', { class: 'tips-grid' }, tips.map(tp => {
      const cell = h('div', { class: 'tips-cell', data: S.ui.tipsDone.has(tp.id) ? { done: '' } : {} },
        h('b', { class: 'tips-t', text: tp.title }), h('p', { class: 'tips-x', text: tp.text }),
        h('button', { type: 'button', class: 'tips-act', on: { click: () => { S.ui.tipsDone.add(tp.id); cell.setAttribute('data-done', ''); paintCount(); closeOverlay(); tp.run(); } } }, h('span', { class: 'tips-act-l', text: tp.act }), icon('check', 13, 'tips-done-i')));
      return cell;
    }));
    paintCount();
    const dlg = h('div', { class: 'dialog tips', role: 'dialog', 'aria-modal': 'true', 'aria-label': '使い方' },
      h('div', { class: 'tips-head' }, h('b', { text: '使い方' }), count), grid,
      h('div', { class: 'tips-foot' }, btn('閉じる', { size: 'sm', on: closeOverlay })));
    openOverlay([h('div', { class: 'scrim', on: { click: closeOverlay } }), dlg], dlg.querySelector('.tips-act'));
  }
  // Readiness as a checklist. The ticks follow the server's answer; nothing can
  // be checked off by hand.
  function readinessCard() {
    const items = readiness(), done = items.filter(x => x.ok).length;
    return h('div', { class: 'ptc', data: { complete: done === items.length ? 'true' : 'false' } },
      h('div', { class: 'ptc-head' }, h('span', { class: 'ptc-title', text: 'Kagiroiの準備' }), h('span', { class: 'ptc-count num' }, h('b', null, rollText('ptc-done', String(done))), ' / ' + items.length)),
      h('span', { class: 'ptc-bar' }, h('span', { class: 'ptc-fill', style: { '--v': String(done / items.length) } }), h('span', { class: 'ptc-shine' })),
      h('ul', { class: 'ptc-list' }, items.map((x, i) => h('li', { style: { '--i': String(i) } }, h('a', { class: 'ptc-step', href: x.href, data: x.ok ? { checked: '' } : {} },
        h('span', { class: 'ptc-check' }, x.ok ? (() => { const s2 = icon('check', 12, 'ptc-tick'); return s2; })() : null),
        h('span', { class: 'ptc-label', text: x.label }))))));
  }
  function paletteItems() {
    const items = [];
    const nav = [['概要', '#/overview', 'overview'], ['Task', '#/tasks', 'tasks'], ['判断待ち', '#/inbox', 'inbox'], ['外部AI', '#/ai', 'air'], ['新規依頼', '#/new', 'plus'], ['作業環境', '#/workspaces', 'workspace'], ['ツール', '#/tools', 'tools'], ['設定', '#/settings', 'settings']];
    for (const [label, href, ic] of nav) items.push({ group: '移動', label, icon: ic, hint: '', run: () => go(href) });
    for (const t of S.tasks || []) items.push({ group: 'Task', label: t.request.intent, icon: 'tasks', hint: t.request.service + ' · ' + stateOf(t).label, keys: t.task_id + ' ' + t.request.service, run: () => go('#/tasks/' + enc(t.task_id)) });
    for (const g of Object.values(KagiroiView.GUIDES)) items.push({ group: '外部AI', label: '外部AIを迎える: ' + (g.short || g.title), icon: 'plus', run: () => go('#/ai/new/' + g.id) });
    // Opening the popover only: nothing is stopped from the palette itself.
    const anchor = () => document.querySelector('.ai-stopall') || document.querySelector('.js-aichip button') || document.querySelector('.bar');
    for (const p of permits().living) items.push({ group: '外部AI', label: '止める…: ' + p.name, icon: 'stop', hint: p.work, run: () => openStop(anchor(), p) });
    if (S.ctx && S.ctx.resident_entrance) items.push({ group: '外部AI', label: 'すべて止める…', icon: 'stop', run: () => openStopAll(anchor()) });
    items.push({ group: '操作', label: 'テーマ: システムに合わせる', icon: 'auto', run: () => setTheme('system') });
    items.push({ group: '操作', label: 'テーマ: ライト', icon: 'sun', run: () => setTheme('light') });
    items.push({ group: '操作', label: 'テーマ: ダーク', icon: 'moon', run: () => setTheme('dark') });
    items.push({ group: '操作', label: '詳細パネルを開閉', icon: 'panelR', run: toggleAside });
    items.push({ group: '操作', label: '記録を再取得', icon: 'refresh', run: () => sync() });
    return items;
  }
  function openPalette() {
    const all = paletteItems();
    let shown = all, active = 0, rendered = false;
    const input = h('input', { type: 'text', placeholder: 'Task・画面・操作を検索…', 'aria-label': '検索', role: 'combobox', 'aria-expanded': 'true', 'aria-controls': 'pal-list', autocomplete: 'off', spellcheck: 'false' });
    const list = h('div', { class: 'pal-list', id: 'pal-list', role: 'listbox', 'aria-label': '候補' });
    const hl = h('div', { class: 'pal-hl', 'aria-hidden': 'true' });
    let items = [];
    function setActive(i, instant) {
      active = i;
      items.forEach((el, j) => el.setAttribute('aria-selected', j === i ? 'true' : 'false'));
      const cur = items[i];
      if (!cur) { hl.style.setProperty('opacity', '0'); input.removeAttribute('aria-activedescendant'); return; }
      if (instant) hl.classList.add('instant');
      hl.style.setProperty('transform', `translateY(${cur.offsetTop}px)`);
      hl.style.setProperty('height', cur.offsetHeight + 'px');
      hl.style.setProperty('opacity', '1');
      if (instant) requestAnimationFrame(() => hl.classList.remove('instant'));
      input.setAttribute('aria-activedescendant', cur.id);
      cur.scrollIntoView({ block: 'nearest' });
    }
    function run(i) {
      const it = shown[i], el = items[i];
      if (!it) return;
      if (el && !reduced()) el.animate([{ transform: 'none' }, { transform: 'scale(.985)' }, { transform: 'none' }], { duration: 240, easing: EQ });
      setTimeout(() => { closeOverlay(); it.run(); }, reduced() ? 0 : 120);
    }
    function render() {
      const before = rendered ? list.getBoundingClientRect().height : 0;
      list.replaceChildren(hl);
      items = [];
      if (!shown.length) list.append(h('div', { class: 'pal-empty', text: '一致する候補はありません' }));
      let group = null;
      shown.forEach((it, i) => {
        if (it.group !== group) { group = it.group; list.append(h('div', { class: 'pal-group', text: group, role: 'presentation' })); }
        const q = input.value.trim();
        const mark = text => { if (!q) return [text]; const j = text.toLowerCase().indexOf(q.toLowerCase()); return j < 0 ? [text] : [text.slice(0, j), h('mark', { class: 'pal-mark', text: text.slice(j, j + q.length) }), text.slice(j + q.length)]; };
        const el = h('div', { class: 'pal-item', id: 'pal-' + i, role: 'option', 'aria-selected': 'false', on: { mousemove: () => { hl.dataset.lit = ''; if (active !== i) setActive(i); }, click: () => run(i) } },
          h('span', { class: 'pal-glyph' }, icon(it.icon, 16)), h('span', { class: 'pal-text' }, h('span', { class: 'label' }, mark(it.label)), it.hint ? h('span', { class: 'hint' }, mark(it.hint)) : null),
          i < 5 ? h('span', { class: 'pal-keys' }, h('kbd', { text: '⌘' }), h('kbd', { text: String(i + 1) })) : null);
        items.push(el);
        list.append(el);
      });
      setActive(Math.min(active, items.length - 1), true);
      if (rendered && !reduced()) {
        const after = list.getBoundingClientRect().height;
        if (Math.abs(after - before) > 1) list.animate({ height: [before + 'px', after + 'px'] }, { duration: 320, easing: EQ });
      }
      rendered = true;
    }
    input.addEventListener('input', () => {
      const q = input.value.trim().toLowerCase();
      shown = !q ? all : all.filter(it => (it.label + ' ' + (it.hint || '') + ' ' + (it.keys || '')).toLowerCase().includes(q));
      active = 0;
      render();
    });
    list.addEventListener('mouseleave', () => { delete hl.dataset.lit; });
    input.addEventListener('keydown', e => {
      hl.dataset.lit = '';
      if (e.key === 'ArrowDown') { e.preventDefault(); setActive(Math.min(items.length - 1, active + 1)); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); setActive(Math.max(0, active - 1)); }
      else if (e.key === 'Enter') { e.preventDefault(); run(active); }
      else if (e.key === 'Tab') {
        e.preventDefault();
        const starts = shown.map((it, i) => (i === 0 || shown[i - 1].group !== it.group ? i : -1)).filter(i => i >= 0);
        const cur = starts.filter(i => i <= active).pop() || 0;
        const k = starts.indexOf(cur);
        setActive(starts[(k + (e.shiftKey ? -1 : 1) + starts.length) % starts.length]);
      } else if ((e.metaKey || e.ctrlKey) && /^[1-5]$/.test(e.key)) { e.preventDefault(); const n = Number(e.key) - 1; if (shown[n]) { setActive(n); run(n); } }
    });
    const box = h('div', { class: 'palette', role: 'dialog', 'aria-modal': 'true', 'aria-label': 'コマンドと検索' },
      h('div', { class: 'pal-input' }, icon('search', 16), input, h('span', { class: 'pal-enter', 'aria-hidden': 'true' }, icon('undo', 12))), list,
      h('div', { class: 'pal-foot' }, h('span', null, h('kbd', { text: 'Tab' }), 'グループを移動'), h('span', { class: 'grow' }), h('span', null, h('kbd', { text: '⌘' }), h('kbd', { text: 'K' }), '開く・閉じる')));
    openOverlay([h('div', { class: 'scrim', on: { click: closeOverlay } }), h('div', { class: 'palette-wrap' }, box)], input);
    render();
  }

  // ------------------------------------------------------------------ Kagiroi screen
  // A persistent viewer for the guest's display so work can continue while
  // watching it. The live stream and recorded captures are not connected to
  // the web yet, so it states that instead of showing any imitation of a screen.
  function screenViewer(full) {
    // While the server offers no guest display, the panel keeps one line with
    // the reason behind a disclosure instead of an empty stage.
    if (!full && !capOk('screen')) {
      const row = KagiroiView.capabilityOf(S.ctx, 'screen');
      const d = trackDetails(h('details', { class: 'screen-off' }), 'screen-off', false);
      d.append(h('summary', null, h('span', { class: 'screen-glyph' }, icon('guest', 15)), h('b', { text: 'Kagiroiの画面' }), h('span', { class: 'pill' }, h('span', { class: 'dot' }), row.label), h('span', { class: 'grow' }), icon('chevD', 14, 'chev')),
        h('p', { text: row.text + 'DisplayOSのlive画面と、固定guest profileで記録した画面（before / after / restored）を、接続後にここへ表示します。画像だけで入力や挙動変更の成立とは扱いません。' }));
      return h('section', { class: 'screen compact', 'aria-label': 'Kagiroiの画面' }, d);
    }
    const wide = () => S.prefs.dock === 'wide';
    const sizeBtn = h('button', { class: 'icon-btn', type: 'button' });
    const setSizeBtn = () => { sizeBtn.replaceChildren(icon(wide() ? 'shrink' : 'expand', 15)); const l = wide() ? '画面を元の幅に戻す' : '画面を広げる'; sizeBtn.setAttribute('aria-label', l); sizeBtn.title = l; };
    sizeBtn.addEventListener('click', () => { S.prefs.dock = wide() ? 'normal' : 'wide'; savePrefs(); APP.classList.toggle('dock-wide', wide()); setSizeBtn(); });
    setSizeBtn();
    const mode = segmented({ label: '表示する画面', size: 'sm', value: 'live', options: [
      { id: 'live', label: 'ライブ', disabled: true, title: 'live配信は未接続です' },
      { id: 'rec', label: '記録', disabled: true, title: '記録した画面の表示は未接続です' }] });
    const target = combobox({ ariaLabel: '表示する対象', placeholder: '対象 未選択', cls: 'cbx-mini', disabled: true, options: () => [] });
    target.title = '固定guest profileの選択は未接続です';
    const head = h('div', { class: 'screen-head' },
      h('span', { class: 'screen-glyph' }, icon('guest', 15)), h('b', { text: 'Kagiroiの画面' }),
      h('span', { class: 'pill', title: 'guest画面の配信はWebにまだ接続されていません' }, h('span', { class: 'dot' }), '未接続'),
      h('span', { class: 'grow' }),
      full ? null : sizeBtn,
      full ? null : iconBtn('external', '別ウィンドウで開く', () => { window.open('/#/screen', 'kagiroi-screen', 'width=1180,height=780'); }));
    const stage = h('div', { class: 'screen-stage', role: 'img', 'aria-label': 'Kagiroiの画面は未接続です' },
      h('div', { class: 'screen-empty' },
        h('span', { class: 'screen-ico' }, icon('guest', 22)),
        h('b', { text: '画面の配信は未接続です' }),
        h('p', { text: 'DisplayOSのlive画面と、固定guest profileで記録した画面（before / after / restored）をここに表示します。画像だけで入力や挙動変更の成立とは扱いません。' })));
    const foot = h('div', { class: 'screen-foot' }, mode,
      target,
      h('span', { class: 'grow' }), btn('入力を送る', { size: 'sm', icon: 'keyboard', disabled: true, title: '実guestへの入力は未接続です' }));
    return h('section', { class: 'screen' + (full ? ' full' : ''), 'aria-label': 'Kagiroiの画面' }, head, stage, foot);
  }

  // ------------------------------------------------------------------ shell
  const APP = document.getElementById('app');
  let MAIN, ASIDE, SIDE, DOCK, SCREEN, SCREEN_OK = false;
  const side = {};
  function setTheme(t) { S.prefs.theme = t; savePrefs(); applyTheme(); updateChrome(true); }
  function isNarrow(px) { return window.matchMedia('(max-width: ' + px + 'px)').matches; }
  function toggleAside() {
    if (isNarrow(1180)) { APP.classList.toggle('aside-open'); if (APP.classList.contains('aside-open')) { const b = ASIDE.querySelector('button,a'); if (b) b.focus(); } }
    else { S.prefs.aside = !S.prefs.aside; savePrefs(); APP.classList.toggle('aside-closed', !S.prefs.aside); }
  }
  function toggleSide(open) {
    if (isNarrow(820)) { APP.classList.toggle('side-open', open); if (open) { const b = SIDE.querySelector('a,button'); if (b) b.focus(); } }
  }
  function closeDrawers() { APP.classList.remove('side-open', 'aside-open'); }
  function buildShell() {
    SIDE = h('aside', { class: 'side', 'aria-label': 'ナビゲーション' });
    const ws = h('button', { class: 'ws', type: 'button', 'aria-label': 'project: Kagiroi', on: { click: e => openMenu(e.currentTarget, projectMenu()) } }, h('span', { class: 'ws-logo', text: 'K' }), h('span', { text: 'Kagiroi' }), icon('updown', 14));
    const search = h('button', { class: 'search', type: 'button', on: { click: openPalette } }, icon('search', 15), h('span', { text: '検索・移動…' }), h('span', { class: 'kbd', text: '⌘K' }));
    side.nav = {};
    const navDefs = [
      ['overview', '概要', 'overview', '#/overview'], ['tasks', 'Task', 'tasks', '#/tasks'], ['inbox', '判断待ち', 'inbox', '#/inbox'], ['ai', '外部AI', 'air', '#/ai'],
      ['workspaces', '作業環境', 'workspace', '#/workspaces'], ['tools', 'ツール', 'tools', '#/tools'], ['settings', '設定', 'settings', '#/settings'],
    ];
    const nav = h('nav', { class: 'nav', 'aria-label': '主な画面' });
    for (const [id, label, ic, href] of navDefs) {
      const count = h('span', { class: 'nav-count' });
      const a = h('a', { class: 'nav-item', href }, icon(ic, 16), h('span', { text: label }), count);
      side.nav[id] = { a, count };
      nav.append(a);
    }
    side.active = h('div');
    side.conn = h('div', { class: 'conn-card', role: 'status', 'aria-live': 'polite' });
    side.strip = h('p', { class: 'side-strip', hidden: true });
    side.who = h('small', { text: footText() });
    side.theme = h('button', { class: 'icon-btn', type: 'button', on: { click: () => setTheme({ system: 'light', light: 'dark', dark: 'system' }[S.prefs.theme] || 'system') } });
    SIDE.append(
      h('div', { class: 'side-top' }, ws, iconBtn('panelL', 'ナビゲーションを閉じる', () => { if (isNarrow(820)) closeDrawers(); else { S.prefs.side = false; savePrefs(); APP.classList.add('side-collapsed'); } })),
      search,
      h('div', { class: 'side-scroll' }, nav, h('div', { class: 'side-label' }, h('span', { text: '進行中のTask' })), side.active),
      h('div', { class: 'side-foot' }, side.strip, side.conn,
        h('div', { class: 'user-row' }, h('button', { type: 'button', class: 'user-btn', 'aria-haspopup': 'menu', on: { click: e => openProfile(e.currentTarget) } }, h('span', { class: 'user-av', text: 'L', 'aria-hidden': 'true' }), h('div', { class: 'who' }, h('b', { text: 'ローカル利用' }), side.who)), side.theme)));
    MAIN = h('main', { class: 'main', id: 'main', tabindex: '-1' });
    SCREEN = screenViewer(false);
    SCREEN_OK = capOk('screen');
    DOCK = h('div', { class: 'dock-body' });
    ASIDE = h('aside', { class: 'aside', 'aria-label': '詳細とKagiroiの画面' }, DOCK, SCREEN);
    const scrim = h('div', { class: 'drawer-scrim', on: { click: closeDrawers } });
    APP.replaceChildren(SIDE, MAIN, ASIDE, scrim);
    APP.classList.toggle('aside-closed', !S.prefs.aside);
    APP.classList.toggle('side-collapsed', !S.prefs.side);
    APP.classList.toggle('dock-wide', S.prefs.dock === 'wide');
    APP.removeAttribute('aria-busy');
    // The first layout is not a change: no panel transitions until it has painted.
    APP.classList.add('no-anim');
    APP.classList.toggle('flat', S.prefs.frame === 'flat');
    document.documentElement.classList.toggle('reduce-motion', S.prefs.motion === 'reduce');
    requestAnimationFrame(() => requestAnimationFrame(() => APP.classList.remove('no-anim')));
  }
  function projectMenu() {
    return [
      { label: 'Kagiroi（このserverのrepository）', icon: 'check', on: () => go('#/settings') },
      '-',
      { label: '接続と能力を確認', icon: 'plug', on: () => go('#/settings') },
      { label: '他のprojectは未接続です', icon: 'lock', on: () => toast('このserverは起動時に指定した1つのrepositoryだけを扱います') },
    ];
  }
  let lastChrome = '';
  function counts() {
    const c = { queued: 0, running: 0, review: 0, attention: 0, done: 0, all: 0 };
    for (const t of S.tasks || []) { c[groupOf(t)]++; c.all++; }
    c.active = c.queued + c.running;
    return c;
  }
  function freshness() {
    if (S.conn.state === 'slow') return { cls: 'warn', label: '応答が遅れています', text: (S.conn.at ? '表示は ' + clock(S.conn.at) + ' 時点の記録です。' : '') + 'serverには接続できていますが、8秒以内に応答がありませんでした' };
    if (S.conn.ok === null) return { cls: '', label: '接続を確認中', text: 'serverの記録を取得しています。' };
    if (S.conn.ok) return { cls: 'ok', label: '同期済み', text: '最新取得 ' + clock(S.conn.at) + ' · ' + POLL_TEXT };
    return { cls: 'off', label: '接続を確認できません', text: S.conn.at ? '表示は ' + clock(S.conn.at) + ' 時点の記録です' : 'serverの記録を取得できていません' };
  }
  function updateChrome(force) {
    const c = counts();
    const r = S.route.name;
    if (SCREEN && capOk('screen') !== SCREEN_OK) { SCREEN_OK = capOk('screen'); const next = screenViewer(false); SCREEN.replaceWith(next); SCREEN = next; }
    paintAir();
    const key = JSON.stringify([c, S.airV, r, S.route.params.id, S.conn.ok, S.conn.state, S.prefs.theme, (S.tasks || []).filter(t => ['queued', 'running', 'review'].includes(groupOf(t))).map(t => [t.task_id, t.state, t.cancel_requested, t.request.intent])]);
    if (key === lastChrome && !force) return;
    lastChrome = key;
    for (const id in side.nav) {
      const n = side.nav[id];
      const current = id === r || (id === 'tasks' && r === 'task') || (id === 'overview' && r === 'overview');
      if (current) n.a.setAttribute('aria-current', 'page'); else n.a.removeAttribute('aria-current');
      n.count.classList.remove('hot');
    }
    if (S.tasks) {
      setCount(side.nav.tasks.count, 'nav:tasks', c.all ? String(c.all) : '', 'pop');
      const need = inboxItems().length;
      setCount(side.nav.inbox.count, 'nav:inbox', need ? String(need) : '');
      if (need) side.nav.inbox.count.classList.add('hot');
    }
    const active = (S.tasks || []).filter(t => ['queued', 'running', 'review'].includes(groupOf(t))).slice(0, 8);
    side.active.replaceChildren(...(S.tasks === null ? [h('div', { class: 'side-empty', text: '読込み中…' })] : active.length ? keyed('side-active', active, t => t.task_id, t => {
      const a = h('a', { class: 'side-task', href: '#/tasks/' + enc(t.task_id), title: t.request.intent }, stateDot(t), h('span', { text: t.request.intent }));
      if (r === 'task' && S.route.params.id === t.task_id) a.setAttribute('aria-current', 'page');
      return a;
    }) : [h('div', { class: 'side-empty', text: '進行中のTaskはありません' })]));
    const f = freshness();
    side.conn.replaceChildren(
      h('b', null, h('span', { class: 'conn-dot ' + f.cls, 'aria-hidden': 'true' }), f.label),
      h('p', { text: f.text }),
      h('div', { class: 'conn-scope' }, h('span', { class: 'pill outline', text: 'host診断' }), h('span', { class: 'pill outline', text: location.host || 'local' })));
    const th = { system: ['auto', 'テーマ: システム（クリックでライト）'], light: ['sun', 'テーマ: ライト（クリックでダーク）'], dark: ['moon', 'テーマ: ダーク（クリックでシステム）'] }[S.prefs.theme] || ['auto', 'テーマ'];
    side.theme.replaceChildren(icon(th[0], 16));
    side.theme.setAttribute('aria-label', th[1]);
    side.theme.title = th[1];
    for (const el of document.querySelectorAll('.js-fresh')) renderFresh(el);
    flushAfter();
  }
  function renderFresh(el) {
    const f = freshness();
    el.replaceChildren(h('span', { class: 'conn-dot ' + f.cls, 'aria-hidden': 'true' }), S.conn.state === 'slow' ? f.label : S.conn.ok ? '最新 ' + clock(S.conn.at) : f.label);
    el.title = f.text;
  }
  function freshEl() { const el = h('span', { class: 'fresh js-fresh', role: 'status' }); renderFresh(el); return el; }

  // frame: top bar + banners + scroll body inside <main>
  function frame(crumbs, actions) {
    const bar = h('header', { class: 'bar' });
    const crumbsEl = h('nav', { class: 'crumbs', 'aria-label': '現在位置' });
    for (const [i, c] of crumbs.entries()) {
      if (i) crumbsEl.append(h('span', { class: 'sep', text: '/', 'aria-hidden': 'true' }));
      if (c.node) crumbsEl.append(c.node);
      else if (c.href) crumbsEl.append(h('a', { href: c.href }, c.label));
      else crumbsEl.append(h('b', { 'aria-current': 'page', text: c.label }));
    }
    if (crumbs[0] && crumbs[0].icon) crumbsEl.prepend(icon(crumbs[0].icon, 15));
    const actionsEl = h('div', { class: 'bar-actions' }, h('span', { class: 'js-aichip' }), actions || [], iconBtn('panelR', '詳細パネルを開閉', toggleAside, 'aside-btn'));
    bar.append(iconBtn('menu', 'ナビゲーションを開く', () => { if (isNarrow(820)) toggleSide(true); else { S.prefs.side = true; savePrefs(); APP.classList.remove('side-collapsed'); } }, 'menu-btn'), crumbsEl, actionsEl);
    const banners = h('div', { class: 'banners' });
    const scroll = h('div', { class: 'scroll' });
    scroll.addEventListener('scroll', () => bar.classList.toggle('scrolled', scroll.scrollTop > 2), { passive: true });
    MAIN.replaceChildren(bar, h('div', { class: 'js-aibar' }), banners, scroll);
    return { bar, crumbsEl, actionsEl, banners, scroll };
  }
  // `extraKey` names what `extra` shows: a function has no JSON form, so
  // without it a changed warning would not be drawn.
  function fillBanners(el, extra, extraKey) {
    const fixture = !!(S.ctx && S.ctx.preview_fixture);
    fill(el, JSON.stringify([fixture, S.conn.ok, S.conn.state, S.conn.ok === false ? S.conn.at : 0, S.conn.ok === false && generation() ? Date.now() >= generation().endsAt - 2000 : null, extra ? extraKey || 'extra' : null]), () => {
      const out = [];
      if (fixture) out.push(h('div', { class: 'banner info', role: 'note', title: '実Task・実行記録・証跡ではありません。このserverは画面確認専用で、受付・停止は記録されません。' }, icon('info', 15), h('span', null, h('b', { text: 'サンプル表示（デザイン確認用）' }), ' · 実Taskではなく、受付・停止も記録されません')));
      if (S.conn.state === 'slow') out.push(h('div', { class: 'banner info', role: 'status' }, icon('clock', 15), h('span', null, h('b', { text: 'serverの応答が遅れています。' }), ' 接続は保たれています。表示は最後に取得した記録で、応答が戻ると自動で更新します。')));
      else if (S.conn.ok === false && endCard()) out.push(endCard());
      else if (S.conn.ok === false) out.push(h('div', { class: 'banner warn', role: 'alert' }, icon('alert', 15), h('span', null, h('b', { text: '接続を確認できません。' }), S.conn.at ? ' 表示は ' + clock(S.conn.at) + ' 時点の過去の記録です。現在の状態ではありません。' : ' serverの記録を取得できていません。')));
      if (extra) out.push(extra());
      return out;
    });
  }
  // ---- External AI on every page (M9): the bar's chip, the amber line, the
  // title, the server's remaining time and the end of a run. The chip is not
  // there when nobody is here and nothing waits.
  const WAITING_WORD = { application: '参加の申請が1件あります', stop_unconfirmed: '停止の未確認があります', unknown_result: '結果が分からない操作があります', review: '変更が、あなたの確認を待っています', reflection_hold: '反映を保留しています', writer_missing: '書き込み担当がいません' };
  function setTitle(base) { S.ui.title = base; paintTitle(); }
  const waitingCount = () => { const n = decisions().filter(d => d.kind !== 'nowriter').length; const w = S.air.entrance && S.air.entrance.waiting; return Math.max(n, w && w.kind && w.kind !== 'writer_missing' && !S.air.roster ? w.count : 0); };
  function paintTitle() {
    const n = S.tasks ? waitingCount() : 0;
    const next = n ? '(' + n + ') 確認待ち · Kagiroi' : S.ui.title && S.ui.title !== 'Kagiroi' ? S.ui.title + ' · Kagiroi' : 'Kagiroi';
    if (document.title !== next) document.title = next;
  }
  let saidAir = '';
  function paintAir() {
    const slot = document.querySelector('.js-aichip'), bar = document.querySelector('.js-aibar');
    paintTitle();
    const ps = permits(), ds = decisions(), lost = S.conn.ok === false;
    const chip = S.tasks ? KagiroiView.rosterChip({ permits: ps, decisions: ds, lost }) : null;
    if (slot) fill(slot, JSON.stringify([chip && [chip.stamps, chip.phrase, chip.tone, chip.shape, chip.mark], S.route.name === 'ai']), () => (!chip ? [] : h('button', { class: 'ai-chip ' + (chip.tone || 'plain'), type: 'button', 'aria-haspopup': 'dialog', 'aria-label': '外部AI: ' + chip.phrase, on: { click: e => openChip(e.currentTarget) } }, chip.stamps.map(tag => stamp(tag, 18)), mark(chip.shape, chip.mark || chip.tone || (chip.shape === 'ring' ? 'blue' : ''), 12), h('span', { text: chip.phrase }))));
    const apps = ds.filter(d => d.kind === 'admission');
    const showBar = apps.length && !S.ui.matchOpen && !(S.route.name === 'inbox') && !(S.route.name === 'ai' && S.route.params.page === 'new');
    if (bar) fill(bar, JSON.stringify([showBar, apps.map(a => a.id)]), () => (!showBar ? [] : h('div', { class: 'ai-appbar', role: 'status' }, mark('triangle', 'amber', 14), h('span', { text: '参加の申請が' + apps.length + '件あります' }), h('button', { class: 'btn sm', type: 'button', on: { click: () => openMatch(apps[0].admissionId) } }, h('span', { text: '確かめる' })))));
    const sentence = S.tasks && S.air.roster ? KagiroiView.rosterSentence({ permits: ps, decisions: ds, reach: reach(), lost, lastAt: S.conn.at }).text : '';
    if (sentence && sentence !== saidAir) { if (saidAir) say(sentence); saidAir = sentence; }
    const n = side.nav && side.nav.ai;
    if (n) { const c = ds.filter(d => d.kind === 'admission' || d.kind === 'unknown' || d.kind === 'unconfirmed').length; setCount(n.count, 'nav:ai', ps.living.length ? String(ps.living.length) : ''); n.count.classList.toggle('hot', c > 0); }
    paintFoot();
  }
  function openChip(anchor) {
    const ps = permits(), ds = decisions();
    const panel = h('div', { class: 'airpop ai-pop', role: 'dialog', 'aria-modal': 'true', 'aria-label': '外部AI' },
      h('p', { class: 'ai-popsay', text: KagiroiView.rosterSentence({ permits: ps, decisions: ds, reach: reach(), lost: S.conn.ok === false, lastAt: S.conn.at }).text }),
      ds.slice(0, 2).map(d => decisionCard(d, false)),
      ps.living.slice(0, 4).map(p => h('div', { class: 'ai-poprow' }, stamp(p.tag, 26), h('a', { href: permitHref(p), on: { click: () => closeOverlay() } }, h('b', null, marked(p.name)), h('small', null, p.penLabel + ' ・ ' + p.stateLabel)), btn('止める…', { size: 'sm', icon: 'stop', aria: p.name + 'を止める', on: () => { closeOverlay(); openStop(anchor, p); } }))),
      ps.living.length > 4 ? h('p', { class: 'muted small', text: 'ほか ' + (ps.living.length - 4) + '枚' }) : null,
      h('div', { class: 'stoppop-acts' }, btn('外部AIを開く', { href: '#/ai' }), btn('すべて止める…', { icon: 'stop', on: () => { closeOverlay(); openStopAll(anchor); } })));
    trapFocus(panel);
    popover(anchor, panel, { align: 'right', width: Math.min(380, innerWidth - 16), height: 320, items: 'a,button' });
  }
  // The foot of the sidebar: who may approve from here, and how long this run
  // still lives. Countdowns are read aloud at 5:00, 2:00, 1:00 and 0:15 only.
  const footText = () => { const p = S.ctx && S.ctx.capabilities && S.ctx.capabilities.owner_presence; return !p ? 'このMacだけ' : p.required_for_all_approvals ? 'このMacだけ・許可は パスキー' : 'このMacだけ・通常の承認はパスキーなし'; };
  function paintFoot() {
    const g = generation();
    if (side.who && side.who.textContent !== footText()) side.who.textContent = footText();
    if (!side.strip) return;
    const text = S.conn.ok === false || !g ? '' : g.strip + '（' + KagiroiView.clockOf(g.endsAt) + ' まで）';
    if (side.strip.textContent !== text) side.strip.textContent = text;
    side.strip.hidden = !text;
    side.strip.className = 'side-strip' + (g && g.state !== 'open' ? ' amber' : '');
  }
  const SAY_AT = [300000, 120000, 60000, 15000];
  let lastLeft = null, lastCode = null, lastGen = null, lastGuide = false;
  const crossed = (before, now) => (before == null ? null : SAY_AT.find(at => before > at && now <= at && now > 0) || null);
  function tickAir() {
    for (const el of document.querySelectorAll('.js-ago')) { const t = agoText(el.dataset.tail); if (el.textContent !== t) el.textContent = t; }
    for (const el of document.querySelectorAll('.code[data-until]')) { const i = el.querySelector('.code-bar i'); if (i) i.style.setProperty('--v', String(Math.max(0, Math.min(1, (Number(el.dataset.until) - Date.now()) / 300000)))); }
    paintFoot();
    const g = generation();
    const end = g ? crossed(lastLeft, g.leftMs) : null;
    if (end) say('作業サーバーは、あと' + KagiroiView.timeLeft(end) + 'で終わります');
    lastLeft = g ? g.leftMs : null;
    const codeEl = document.querySelector('.code[data-until]'), codeLeft = codeEl ? Number(codeEl.dataset.until) - Date.now() : null;
    const code = codeEl ? crossed(lastCode, codeLeft) : null;
    if (code) say('招待コードは、あと' + KagiroiView.timeLeft(code) + 'です');
    lastCode = codeLeft;
    // What depends on the clock alone is drawn again when it turns.
    const gs = g ? g.state + '|' + gate().open : '', gd = S.route.name === 'ai' && S.route.params.page === 'new' && Date.now() - S.ui.guideAt > 60000;
    if ((lastGen != null && gs !== lastGen) || (gd && !lastGuide)) update();
    lastGen = gs; lastGuide = gd;
  }
  // What is known when the server no longer answers: past its planned end, or
  // before it, when nobody can say whether it ended.
  function endCard() {
    const g = generation();
    if (S.conn.ok !== false || S.conn.state !== 'down' || !g) return null;
    const planned = Date.now() >= g.endsAt - 2000;
    return h('div', { class: 'ai-end', role: 'alert' }, mark('dotted', '', 16), h('div', null, h('b', { text: planned ? '予定の ' + KagiroiView.clockOf(g.endsAt) + ' を過ぎ、応答がありません。' : '応答がなくなりました。終わったのか、まだ動いているのかは分かりません。' }),
      h('p', { text: S.conn.at ? '表示は ' + KagiroiView.clockOf(S.conn.at) + ' の記録です。いまの状態ではありません。' : 'サーバーの記録を取得できていません。' }),
      h('p', { text: '残るもの: 作業、許可証、鍵、記録／消えるもの: 招待、届いていた申請、開いていた許可の画面' }), hintLine()));
  }
  // 設定 → Kagiroiの画面: what is and is not sent to the desktop.
  function desktopCard() {
    const at = S.ctx && Number(S.ctx.desktop_view_last_read_unix_ms) || null, run = S.ctx && S.ctx.desktop_view_run;
    return h('div', { class: 'card' },
      setRow('表示用の読み取り', at ? KagiroiView.agoOf(Math.max(0, Date.now() - at)) + 'に受けました（画面に出たかは分かりません）' : 'この起動では、まだ受けていません。', h('span', { class: 'pill', text: run ? 'この起動 ' + run : '—' })),
      run ? setRow('起動の番号', run + '。デスクトップにも同じ番号が出ます。見分けるための番号です。本人確認ではありません。', null) : null,
      setRow('送るもの', '名前、印、書き込み担当か、状態の言葉、作業の題、できること、期限、道の位置、記録番号、あなた待ちの数。', null),
      setRow('送らないもの', 'コード、6文字、鍵、接続やTaskのID、行き先、URL、ファイルの場所、差分、AIの説明、出力、本人確認の記録。', h('span', { class: 'pill', text: '送らない' })),
      setRow('向き', 'この写しは、Macからの片道です。デスクトップの中から、許可や停止はできません。', h('span', { class: 'pill', text: '片道' })));
  }
  let asideKey = null;
  function renderAside(key, build) {
    if (asideKey === key) return;
    asideKey = key;
    DOCK.replaceChildren(...[].concat(build()).flat(Infinity).filter(Boolean));
  }
  function asideHead(title) {
    return h('div', { class: 'aside-head' }, h('span', { text: title }), iconBtn('panelR', '詳細パネルを閉じる', toggleAside));
  }

  // shared aside: decisions + connection scope
  function decisionsList(limit, scope = 'decisions') {
    const items = (S.tasks || []).filter(t => ['review', 'attention'].includes(groupOf(t))).slice(0, limit);
    if (!items.length) return emptyCard('inbox', 'いま判断が必要なものはありません', '承認が必要な境界や、確認が必要な結果に達したTaskをここに表示します。');
    return h('div', { class: 'card' }, h('ul', { class: 'mini-list' }, keyed(scope, items, t => t.task_id, t => h('li', null, h('a', { href: '#/tasks/' + enc(t.task_id) + (groupOf(t) === 'review' ? '?tab=diff' : '') },
      stateDot(t), h('span', { class: 't' }, h('b', { text: t.request.intent }), h('small', null, t.request.service + ' · ', swapText('dec:' + t.task_id, stateOf(t).label))), icon('chevR', 14, 'go'))))));
  }
  // Changes observed by this tab between polls. These are client observations
  // with the browser clock, never server record times or effect receipts.
  function observe(tasks) {
    const now = Date.now();
    const next = new Map();
    for (const t of tasks) {
      const label = stateOf(t).label;
      next.set(t.task_id, label);
      if (!S.seen) continue;
      const prev = S.seen.get(t.task_id);
      if (prev === undefined) S.changes.unshift({ at: now, id: t.task_id, intent: t.request.intent, task: t, from: null, to: label });
      else if (prev !== label) S.changes.unshift({ at: now, id: t.task_id, intent: t.request.intent, task: t, from: prev, to: label });
    }
    if (!S.seen) { S.watchSince = now; S.baseCounts = counts(); }
    { const cc = counts(); S.qHist = S.qHist || []; const last = S.qHist[S.qHist.length - 1]; if (!last || now - last.at > 1500) { S.qHist.push({ at: now, waiting: cc.queued || 0, running: cc.running || 0 }); if (S.qHist.length > 90) S.qHist.shift(); } }
    S.seen = next;
    if (S.changes.length > 40) S.changes.length = 40;
  }
  function asideOverview() {
    const c = counts();
    const ts = S.tasks || [];
    const review = ts.filter(t => groupOf(t) === 'review');
    const attention = ts.filter(t => groupOf(t) === 'attention');
    renderAside(JSON.stringify(['overview', S.watchSince, S.tasks === null, c, review[0]?.task_id, attention[0]?.task_id, S.ui.nmPick, S.conn.ok, S.ctx && S.ctx.capabilities, [...(S.ui.ntcGone || [])].join()]), () => [
      noticeStack(),
      nextMove(review, attention),
      asideHead('このタブの観測集計'),
      changeSummary(c),
    ]);
  }
  function ntcPattern() {
    const sv = document.createElementNS(SVG, 'svg');
    sv.setAttribute('viewBox', '0 0 220 160'); sv.setAttribute('class', 'ntc-pattern'); sv.setAttribute('aria-hidden', 'true');
    const add = (tag, attrs) => { const e = document.createElementNS(SVG, tag); for (const k in attrs) e.setAttribute(k, attrs[k]); sv.append(e); };
    for (let i = 0; i < 6; i++) add('path', { d: `M${40 + i * 30} 0 V160`, class: 'ln' });
    for (let i = 0; i < 5; i++) add('path', { d: `M0 ${20 + i * 30} H220`, class: 'ln' });
    add('rect', { x: 130, y: 50, width: 60, height: 30, rx: 4, class: 'fl' });
    add('circle', { cx: 130, cy: 50, r: 3.5, class: 'dt' }); add('circle', { cx: 190, cy: 80, r: 3.5, class: 'dt' });
    return sv;
  }
  // Notices stacked as a deck. They come from the server's context; dismissing
  // one only hides it in this tab.
  function noticeStack() {
    S.ui.ntcGone = S.ui.ntcGone || new Set();
    const all = [
      S.ctx && S.ctx.preview_fixture ? { id: 'fixture', badge: 'サンプル', title: 'デザイン確認用の表示です', text: '実Taskではありません。受付・停止も記録されません。', act: '準備状況', href: '#/settings?s=setup' } : null,
      ...['agent', 'cycle'].map(id => KagiroiView.capabilityOf(S.ctx, id)).filter(r => S.ctx && r && r.state === 'unavailable').map(r => ({ id: r.id, badge: r.label, title: r.name + 'は使えません', text: 'このserverでは選べません。理由は能力表で確認できます。', act: '能力表を開く', href: '#/settings?s=caps' })),
    ].filter(x => x && !S.ui.ntcGone.has(x.id));
    if (!all.length) return null;
    const root = h('section', { class: 'ntc', 'aria-label': 'お知らせ', style: { height: (150 + Math.min(2, all.length - 1) * 12) + 'px' } });
    all.slice(0, 3).forEach((n, i) => {
      const card = h('div', { class: 'ntc-card', data: { depth: String(i) }, 'aria-hidden': i ? 'true' : null, inert: i ? '' : null },
        ntcPattern(),
        h('div', { class: 'ntc-body' },
          h('div', { class: 'ntc-top' }, h('span', { class: 'ntc-badge', text: n.badge }), h('button', { type: 'button', class: 'ntc-close', 'aria-label': 'このお知らせを閉じる', on: { click: () => { card.dataset.leaving = ''; setTimeout(() => { S.ui.ntcGone.add(n.id); asideOverview(); }, reduced() ? 0 : 300); } } }, icon('x', 16))),
          h('div', { class: 'ntc-title', text: n.title }), h('p', { class: 'ntc-text', text: n.text }),
          h('a', { class: 'ntc-btn', href: n.href }, n.act, icon('chevR', 14))));
      root.append(card);
    });
    return root;
  }
  // The next move, suggested by a fixed rule over the records. The bars count
  // supporting records; they are not a confidence score.
  function nextMove(rev, att) {
    const options = [
      rev.length ? { id: 'review', name: 'レビューを進める', why: 'レビュー待ちが ' + rev.length + ' 件あります。最初は「' + rev[0].request.intent + '」です。', n: rev.length, href: '#/inbox?task=' + enc(rev[0].task_id) } : null,
      att.length ? { id: 'attention', name: '失敗・要確認を見る', why: '要確認・失敗が ' + att.length + ' 件あります。原因の絞り込みから確認できます。', n: att.length, href: '#/inbox?task=' + enc(att[0].task_id) } : null,
      { id: 'new', name: '新しく依頼する', why: KagiroiView.startMode(S.ctx) === 'nl' ? '判断待ちはありません。自然文で次の依頼を出せます。' : '判断待ちはありません。差分を持ち込んで次のTaskを作れます。', n: 0, href: '#/new' },
    ].filter(Boolean);
    const cur = options.find(o => o.id === S.ui.nmPick) || options[0];
    const level = cur.n >= 3 ? 3 : cur.n;
    const altMenu = () => h('div', { class: 'src-menu', role: 'menu', 'aria-label': '候補' }, options.map(o => h('button', { type: 'button', role: 'menuitemradio', 'aria-checked': o.id === cur.id ? 'true' : 'false', class: 'src-opt', on: { click: () => { S.ui.nmPick = o.id; closeOverlay(); asideOverview(); } } }, h('span', { class: 'src-opt-name', text: o.name }), o.id === options[0].id ? h('span', { class: 'src-tag', text: '既定' }) : null)));
    return h('section', { class: 'src', 'aria-label': '次の一手' },
      h('div', { class: 'src-head' }, icon('spark', 16, 'src-mark'), h('b', { text: '次の一手' }), cur.id !== options[0].id ? h('span', { class: 'src-pill', text: '別の候補' }) : null),
      h('p', { class: 'src-reason' }, h('strong', { text: cur.name }), '：', cur.why),
      h('div', { class: 'src-foot' }, h('span', { class: 'src-signal', data: { level: String(level) }, title: '根拠になった記録の件数です（信頼度ではありません）' }, h('span', { class: 'src-bars' }, h('i'), h('i'), h('i')), cur.n ? '根拠 ' + cur.n + ' 件' : '根拠なし'),
        h('span', { class: 'src-actions' }, h('button', { type: 'button', class: 'src-btn icon', 'aria-haspopup': 'menu', on: { click: e => popover(e.currentTarget, altMenu(), { above: true, width: 248 }) } }, icon('updown', 14), '候補'), h('a', { class: 'src-btn primary', href: cur.href, text: cur.name }))));
  }
  // What moved since this tab started watching: one row per group with a
  // coloured trend.
  function changeSummary(c) {
    const base = S.baseCounts || c;
    const GOOD_UP = { done: true }, BAD_UP = { attention: true };
    const arrow = up => { const sv = icon(up ? 'up' : 'up', 12); if (!up) sv.style.setProperty('transform', 'rotate(180deg)'); return sv; };
    return h('section', { class: 'csc', 'aria-label': 'このタブを開いてからの変化' },
      h('header', { class: 'csc-head' }, icon('activity', 16), h('b', { text: '件数の変化' }), h('span', { class: 'grow' }), h('a', { class: 'csc-period', href: '#/tasks', text: S.watchSince ? clock(S.watchSince).slice(0, 5) + ' から' : '観測中' })),
      GROUPS.map((g, i) => {
        const now = S.tasks ? c[g.id] : null, was = base[g.id] || 0, d = now == null ? 0 : now - was;
        const tone = !d ? 'flat' : (d > 0 ? (GOOD_UP[g.id] ? 'good' : BAD_UP[g.id] ? 'bad' : 'flat') : (BAD_UP[g.id] ? 'good' : GOOD_UP[g.id] ? 'bad' : 'flat'));
        const text = now == null ? '取得中' : !d ? now + ' 件 · 変化なし' : (d > 0 ? '+' : '−') + Math.abs(d) + ' で ' + now + ' 件（' + was + ' から）';
        return h('div', { class: 'csc-row', style: { 'animation-delay': (120 + i * 70) + 'ms' } }, h('span', { class: 'csc-label' }, h('span', { class: 'dot ' + g.tone }), g.label),
          h('span', { class: 'csc-change' }, d ? h('span', { class: 'csc-trend ' + tone }, arrow(d > 0)) : h('span', { class: 'csc-trend flat' }, h('span', { class: 'csc-eq', text: '=' })), h('span', { text })));
      }));
  }
  function scopeList(rows) {
    return h('ul', { class: 'scope' }, rows.filter(Boolean).map(r => h('li', { class: r.key && delta('scope:' + r.key, r.st) ? 'changed' : null },
      r.st === 'run' ? spinner(16) : icon(r.st === 'ok' ? 'check' : r.st === 'bad' ? 'x' : r.st === 'warn' ? 'alert' : 'lock', 16, r.st),
      h('div', null, h('b', { text: r.title }), r.text ? h('small', { text: r.text }) : null),
      r.key ? swapText('scopestate:' + r.key, r.state, 'state') : h('span', { class: 'state', text: r.state }))));
  }

  // ------------------------------------------------------------------ access map
  // The executor in the middle, everything it can or cannot reach around it.
  // Blue solid line: reachable in this profile. Gray dotted: blocked or not
  // connected. A deeper blue glint runs down the line of a tool in use now.
  const AMAP_SEEN = new Set();
  function svgEl(tag, attrs) { const el = document.createElementNS(SVG, tag); for (const k in attrs) el.setAttribute(k, attrs[k]); return el; }
  function elbow(x1, y1, x2, y2) {
    const dy = y2 - y1;
    if (Math.abs(dy) < 1) return `M${x1} ${y1}H${x2}`;
    const jx = (x1 + x2) / 2, sx = Math.sign(x2 - x1), sy = Math.sign(dy);
    const r = Math.min(8, Math.abs(dy) / 2, Math.abs(jx - x1));
    return `M${x1} ${y1}H${jx - sx * r}Q${jx} ${y1} ${jx} ${y1 + sy * r}V${y2 - sy * r}Q${jx} ${y2} ${jx + sx * r} ${y2}H${x2}`;
  }
  const AMAPS = new Map();
  function accessMap(o) {
    const existing = AMAPS.get(o.key);
    if (existing && existing.root.isConnected) { existing.update(o); return existing.root; }
    const root = h('section', { class: 'amap' + (o.compact ? ' compact' : ''), 'aria-label': o.title });
    let tab = o.tab !== undefined ? o.tab : S.ui.amapTab[o.key] || (o.tabs && o.tabs[0] ? o.tabs[0].id : 'all');
    let openId = S.ui.amapOpen[o.key] || null;
    const stats = h('div', { class: 'amap-stats', 'aria-live': 'polite' });
    const bar = h('div', { class: 'amap-bar' }, h('span', { class: 'amap-glyph' }, icon('hub', 15)), h('b', { text: o.title }), stats);
    const tabsEl = o.tabs ? h('div', { class: 'amap-tabs', role: 'tablist', 'aria-label': o.tabsLabel || '表示する範囲' }) : null;
    const svg = svgEl('svg', { class: 'amap-svg', 'aria-hidden': 'true' });
    const left = h('div', { class: 'amap-col left' }), right = h('div', { class: 'amap-col right' }), center = h('div', { class: 'amap-center' });
    const map = h('div', { class: 'amap-map', role: o.tabs ? 'tabpanel' : null }, left, center, right);
    const stage = h('div', { class: 'amap-stage' }, svg, map);
    const legend = h('div', { class: 'amap-legend' }, h('span', null, h('i', { class: 'amap-lg used' }), '使える'), h('span', null, h('i', { class: 'amap-lg glint' }), '使用中'), h('span', null, h('i', { class: 'amap-lg off' }), '使えない（遮断・未接続）'), o.footnote ? h('span', { class: 'grow' }) : null, o.footnote ? h('span', { text: o.footnote }) : null);
    add(root, [bar, tabsEl, stage, legend]);
    const toolEls = new Map();
    let model = null;
    const fresh = !AMAP_SEEN.has(o.key) && !reduced();
    AMAP_SEEN.add(o.key);
    if (fresh) root.classList.add('amap-enter');

    function stateOfTool(tl) { return tl.running ? 'running' : tl.failed ? 'failed' : !tl.access ? 'off' : tl.calls && tl.calls.length ? 'used' : 'idle'; }
    function setTool(el, tl, k) {
      const st = stateOfTool(tl);
      const ch = delta('amt:' + o.key + ':' + tab + ':' + tl.id, st);
      el.className = 'amap-tool ' + st + (ch ? ' changed' : '');
      el.style.setProperty('--k', String(k));
      el.style.setProperty('--from', (tl.side === 'right' ? '-18px' : '18px') + ' 0');
      el.disabled = !tl.access && !tl.info;
      const count = tl.calls && tl.calls.length;
      const last = count ? tl.calls[count - 1] : null;
      const meta = tl.running ? h('span', { class: 'pill blue' }, h('span', { class: 'live-dot' }), '使用中')
        : tl.failed ? h('span', { class: 'pill red' }, icon('x', 12), '不一致')
        : !tl.access ? h('small', { text: tl.stateText })
        : last && Number.isFinite(last.ms) ? h('small', { text: '最終 ' + fmtMs(last.ms) })
        : tl.metaText ? h('small', { text: tl.metaText })
        : h('small', { text: tl.stateText || '未使用' });
      el.setAttribute('aria-label', tl.name + '：' + (tl.running ? '使用中' : tl.failed ? '期待と不一致' : !tl.access ? tl.stateText : count ? count + ' 回' : (tl.stateText || '未使用')));
      el.title = tl.desc || '';
      if (o.compact) {
        // One line per tool: the name, then the count or the reason it cannot be used.
        const right = tl.running ? h('span', { class: 'pill blue' }, h('span', { class: 'live-dot' }), '使用中')
          : tl.failed ? h('span', { class: 'pill red', text: '不一致' })
          : !tl.access ? h('small', { text: tl.short || tl.stateText })
          : count ? rollText('amn:' + o.key + ':' + tab + ':' + tl.id, (tl.countLabel || count + '×'), 'n')
          : h('small', { text: tab === 'all' ? '未使用' : '使っていない' });
        el.title = [tl.desc, last && Number.isFinite(last.ms) ? '最終 ' + fmtMs(last.ms) : ''].filter(Boolean).join(' · ');
        el.replaceChildren(h('span', { class: 'tile' }, icon(tl.icon, 13)), h('b', { text: tl.name }), right);
        return;
      }
      el.replaceChildren(h('span', { class: 'tile' }, icon(tl.icon, 14)), h('b', { text: tl.name }),
        h('span', { class: 'n' }, count ? rollText('amn:' + o.key + ':' + tab + ':' + tl.id, (tl.countLabel || count + '×')) : null), h('span', { class: 'meta' }, meta));
    }
    // Lines are kept per tool and updated in place, so a data update never
    // cuts a draw-in short; only an explicit tab switch replays it.
    const lineEls = new Map(), joints = {};
    function draw(animate) {
      if (!stage.isConnected || !model) return;
      if (getComputedStyle(svg).display === 'none') return;
      const card = center.firstElementChild;
      if (!card) return;
      const sr = stage.getBoundingClientRect(), cr = card.getBoundingClientRect();
      svg.setAttribute('viewBox', `0 0 ${sr.width} ${sr.height}`);
      const cy = cr.top + cr.height / 2 - sr.top;
      const ends = { left: cr.left - sr.left, right: cr.right - sr.left };
      let k = 0;
      for (const side of ['left', 'right']) {
        const list = model.tools.filter(tl => (tl.side || 'left') === side);
        for (const tl of list) {
          const el = toolEls.get(tl.id);
          if (!el) continue;
          const r = el.getBoundingClientRect();
          const y = r.top + r.height / 2 - sr.top;
          const x1 = side === 'left' ? r.right - sr.left : r.left - sr.left;
          const d = elbow(x1, y, ends[side], cy);
          const st = stateOfTool(tl);
          let rec = lineEls.get(tl.id);
          if (!rec) { rec = { path: svgEl('path', {}), glint: null }; svg.append(rec.path); lineEls.set(tl.id, rec); }
          if (rec.path.getAttribute('d') !== d) rec.path.setAttribute('d', d);
          const drawing = rec.path.classList.contains('draw');
          rec.path.setAttribute('class', 'amap-line ' + (tl.access ? 'used' : 'off') + (st === 'idle' ? ' idle' : '') + (drawing ? ' draw' : ''));
          if (tl.access) rec.path.setAttribute('pathLength', '1'); else rec.path.removeAttribute('pathLength');
          rec.path.style.setProperty('--k', String(k));
          if (animate && tl.access) { rec.path.classList.remove('draw'); void rec.path.getBoundingClientRect(); rec.path.classList.add('draw'); }
          const glint = tl.running && !reduced();
          if (glint && !rec.glint) { rec.glint = svgEl('path', { class: 'amap-glint', pathLength: '1' }); svg.append(rec.glint); }
          if (!glint && rec.glint) { rec.glint.remove(); rec.glint = null; }
          if (rec.glint && rec.glint.getAttribute('d') !== d) rec.glint.setAttribute('d', d);
          k++;
        }
        if (!list.length) continue;
        if (!joints[side]) { joints[side] = svgEl('circle', { r: '3.2' }); svg.append(joints[side]); }
        joints[side].setAttribute('cx', ends[side]);
        joints[side].setAttribute('cy', cy);
        joints[side].setAttribute('class', 'amap-joint' + (list.some(tl => tl.access) ? ' used' : ''));
      }
      // joints sit above the lines
      for (const side of ['left', 'right']) if (joints[side]) svg.append(joints[side]);
    }
    function render(animate) {
      model = o.model(tab);
      const used = model.tools.filter(tl => tl.access && tl.calls && tl.calls.length).length;
      const calls = model.tools.reduce((a, tl) => a + (tl.access && tl.calls ? tl.calls.length : 0), 0);
      const running = model.tools.filter(tl => tl.running).length;
      stats.replaceChildren(...[
        running ? h('span', { class: 'pill blue' }, h('span', { class: 'live-dot' }), running + ' 使用中') : null,
        h('span', { class: 'amap-stat' }, ticker('amu:' + o.key + ':' + tab, String(used)), ' / ' + model.tools.length + ' 使用'),
        h('span', { class: 'amap-stat' }, '· ', ticker('amc:' + o.key + ':' + tab, String(calls)), ' ' + (o.unit || '回'))].filter(Boolean));
      if (tabsEl) {
        tabsEl.replaceChildren(...o.tabs.map(tb => {
          const b = h('button', { class: 'amap-tab', type: 'button', role: 'tab', 'aria-selected': tb.id === tab ? 'true' : 'false', tabindex: tb.id === tab ? '0' : '-1' },
            tb.dot ? h('span', { class: 'dot ' + tb.dot, 'aria-hidden': 'true' }) : tb.icon ? icon(tb.icon, 13) : null, tb.label, tb.n ? h('span', { class: 'n', text: tb.n }) : null);
          b.addEventListener('click', () => select(tb.id));
          return b;
        }));
      }
      let k = 0;
      for (const side of ['left', 'right']) for (const tl of model.tools.filter(x => (x.side || 'left') === side)) {
        let el = toolEls.get(tl.id);
        if (!el) {
          el = h('button', { type: 'button', data: { id: tl.id } });
          el.addEventListener('click', () => open(tl.id));
          toolEls.set(tl.id, el);
          (side === 'right' ? right : left).append(el);
        }
        setTool(el, tl, k++);
      }
      const c = model.center;
      const textKey = 'amtext:' + o.key;
      const swapped = delta(textKey, tab) && !reduced();
      center.replaceChildren(h('div', { class: 'amap-agent' },
        h('div', { class: 'top' }, c.avatar, h('div', { class: 'who' }, h('b', { text: c.name }), h('small', { text: c.sub })), c.pill || null),
        h('p', { class: 'amap-agent-text' + (swapped ? ' swapping' : ''), text: c.text })));
      renderPanel(false);
      afterRender(() => draw(animate));
    }
    function select(id) {
      if (id === tab) return;
      tab = id;
      S.ui.amapTab[o.key] = id;
      openId = null;
      S.ui.amapOpen[o.key] = null;
      render(!reduced());
      flushAfter();
      const cur = tabsEl && tabsEl.querySelector('[aria-selected="true"]');
      if (cur) cur.focus({ preventScroll: true });
    }
    if (tabsEl) tabsEl.addEventListener('keydown', e => {
      if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)) return;
      e.preventDefault();
      const i = o.tabs.findIndex(tb => tb.id === tab);
      const n = e.key === 'Home' ? 0 : e.key === 'End' ? o.tabs.length - 1 : (i + (e.key === 'ArrowRight' ? 1 : -1) + o.tabs.length) % o.tabs.length;
      select(o.tabs[n].id);
    });
    function open(id) {
      openId = id;
      S.ui.amapOpen[o.key] = id;
      renderPanel(true);
      flushAfter();
    }
    function close() {
      const back = toolEls.get(openId);
      const panel = stage.querySelector('.amap-panel');
      openId = null;
      S.ui.amapOpen[o.key] = null;
      map.inert = false;
      map.classList.remove('dim');
      stage.style.removeProperty('min-height');
      if (panel) {
        if (reduced()) panel.remove();
        else panel.animate([{ opacity: 1, transform: 'none' }, { opacity: 0, transform: 'translateY(8px) scale(.99)' }], { duration: 200, easing: 'ease', fill: 'forwards' }).onfinish = () => panel.remove();
      }
      if (back) back.focus({ preventScroll: true });
    }
    function renderPanel(animate) {
      const old = stage.querySelector('.amap-panel');
      if (old) old.remove();
      const tl = openId && model && model.tools.find(x => x.id === openId);
      if (!tl) { openId = null; map.inert = false; map.classList.remove('dim'); stage.style.removeProperty('min-height'); return; }
      const panel = h('div', { class: 'amap-panel', role: 'dialog', 'aria-label': tl.name + ' の詳細' },
        h('div', { class: 'amap-panel-head' }, h('button', { class: 'btn ghost sm', type: 'button', on: { click: close } }, icon('back', 14), h('span', { text: '地図へ戻る' })),
          h('span', { class: 'tile' }, icon(tl.icon, 14)), h('b', { text: tl.name }), h('span', { class: 'muted', text: tl.access && tl.calls && tl.calls.length ? tl.calls.length + ' ' + (o.unit || '回') : tl.stateText || '' })),
        h('div', { class: 'amap-panel-body' }, o.panel(tl, model)));
      panel.addEventListener('keydown', e => { if (e.key === 'Escape') { e.stopPropagation(); close(); } });
      stage.append(panel);
      map.inert = true;
      map.classList.add('dim');
      afterRender(() => {
        const need = panel.scrollHeight + 2;
        stage.style.setProperty('min-height', Math.max(need, map.getBoundingClientRect().height + 36) + 'px');
        if (animate) { const b = panel.querySelector('button'); if (b) b.focus({ preventScroll: true }); }
      });
      if (animate && !reduced()) panel.animate([{ opacity: 0, transform: 'translateY(12px) scale(.985)' }, { opacity: 1, transform: 'none' }], { duration: 340, easing: EQ });
    }
    render(fresh);
    { let w = 0; watchSize(stage, () => { const nw = Math.round(stage.getBoundingClientRect().width); if (nw !== w) { w = nw; draw(false); } }); }
    // New server data updates this instance in place: tools keep their element
    // (state changes transition softly) and lines are redrawn without replaying.
    AMAPS.set(o.key, { root, update(next) {
      o = next;
      const nextTab = o.tab !== undefined ? o.tab : tab;
      const switched = nextTab !== tab;
      tab = nextTab;
      if (switched) { openId = null; S.ui.amapOpen[o.key] = null; }
      render(switched && !reduced());
    } });
    if (fresh) setTimeout(() => root.classList.remove('amap-enter'), 1400);
    return root;
  }
  function callList(key, calls, row, detail) {
    let sel = Math.min(S.ui.amapCall[key] ?? calls.length - 1, calls.length - 1);
    const list = h('div', { class: 'amap-calls', role: 'listbox', 'aria-label': '呼出しの一覧', tabindex: '0' });
    const pane = h('div', { class: 'amap-call' });
    const show = (i, anim) => {
      sel = i;
      S.ui.amapCall[key] = i;
      [...list.children].forEach((b, j) => b.setAttribute('aria-selected', j === i ? 'true' : 'false'));
      pane.replaceChildren(...[].concat(detail(calls[i])).flat(Infinity).filter(Boolean));
      if (anim && !reduced()) pane.animate([{ opacity: 0, transform: 'translateY(4px)' }, { opacity: 1, transform: 'none' }], { duration: 220, easing: EQ });
    };
    calls.forEach((c, i) => { const b = row(c); b.setAttribute('role', 'option'); b.tabIndex = -1; b.addEventListener('click', () => show(i, true)); list.append(b); });
    list.addEventListener('keydown', e => {
      if (e.key === 'ArrowDown') { e.preventDefault(); show(Math.min(calls.length - 1, sel + 1), true); }
      if (e.key === 'ArrowUp') { e.preventDefault(); show(Math.max(0, sel - 1), true); }
    });
    show(sel, false);
    return [list, pane];
  }
  function toolInfo(tl) {
    return h('div', { class: 'amap-info' }, h('span', { class: 'cap-ico ' + (tl.access ? 'ok' : 'no') }, icon(tl.access ? 'check' : 'lock', 15)),
      h('div', null, h('b', { text: tl.access ? '利用できます' : tl.stateText }), h('p', { text: tl.desc || '' })));
  }

  // Task: which tools this fixed host profile used, per phase.
  const TOOL_OF_STEP = { 'source-root': 'source', 'source-head': 'source', 'source-status': 'source', 'source-list': 'source', 'source-archive': 'source', 'source-recheck': 'source', 'source-final': 'source', 'source-final-status': 'source', materialize: 'copy', 'workspace-init': 'copy', 'workspace-stage': 'copy', 'patch-check': 'copy', 'patch-apply': 'copy', 'review-diff': 'copy', reproduce: 'verifier', verify: 'verifier' };
  function taskAccessModel(t, steps, tab) {
    const phase = PHASES.find(p => p.id === tab);
    const inScope = s => !phase || phase.steps.includes(s.id);
    const calls = { source: [], copy: [], verifier: [] };
    for (const s of steps) {
      const k = TOOL_OF_STEP[s.id];
      if (!k || !inScope(s) || s.status === 'pending') continue;
      calls[k].push({ id: s.id, label: s.label, status: s.status, receipt: s.receipt, ms: s.receipt && s.receipt.elapsed_ms, tool: toolLabel(s, t), note: s.note });
    }
    const live = !TERMINAL.has(t.state);
    const mk = (id, name, ic, desc) => ({ id, name, icon: ic, desc, side: 'left', access: true, calls: calls[id], running: live && calls[id].some(c => c.status === 'running'), failed: calls[id].some(c => c.status === 'fail' || c.status === 'warn'), stateText: phase ? 'この段階では未使用' : '未使用' });
    return {
      tools: [
        mk('source', '原本repository', 'repo', '読み取りだけ。対象commitと変更状態を確かめ、sourceを取り出します。'),
        mk('copy', '隔離コピー', 'box', '指定commitの私有snapshot。patchの適用と差分の作成はここだけで行います。'),
        mk('verifier', '検証スクリプト', 'flask', [t.request.verification.program].concat(t.request.verification.args).join(' ')),
        { id: 'write', name: '原本への書込み', icon: 'branch', side: 'right', access: false, info: true, stateText: '権限なし', short: '権限なし', desc: 'このTaskは原本repositoryへ書き込みません。最終確認で原本が変わっていないことを記録します。' },
        { id: 'net', name: 'ネットワーク', icon: 'globe', side: 'right', access: false, info: true, stateText: 'profileで遮断', short: '遮断', desc: '検証スクリプトはnetworkを使えません（host-sandbox profileの契約）。' },
        { id: 'proc', name: '子プロセス・secret', icon: 'key', side: 'right', access: false, info: true, stateText: 'profileで遮断', short: '遮断', desc: '検証スクリプトは子プロセスとsecretを使えません（host-sandbox profileの契約）。' },
        ...['guest', 'publish'].map(id => KagiroiView.capabilityOf(S.ctx, id)).map(r => ({ id: r.id, name: r.name, icon: CAP_ICON[r.id], side: 'right', access: false, info: true, stateText: r.state === 'unavailable' ? capLabel(r) : 'このTaskでは未使用', short: r.state === 'unavailable' ? r.label : '未使用', desc: r.text })),
      ],
      center: {
        avatar: avatar(t.request.service, true),
        name: phase ? phase.label : '修正Task',
        sub: phase ? '段階 ' + (PHASES.indexOf(phase) + 1) + ' / ' + PHASES.length : 'host-sandbox',
        pill: phase ? null : pill(t, !connected(), 'amap:' + t.task_id),
        text: phase ? phase.detail : t.request.intent,
      },
    };
  }
  function taskAccessBlock(t, steps, arts, selectTab, opts = {}) {
    const phases = phasesOf(t, steps);
    const tabs = [{ id: 'all', label: 'すべての段階', icon: 'plan' }].concat(phases.filter(p => p.id !== 'extra').map(p => ({
      id: p.id, label: p.index + ' ' + p.label,
      dot: { done: 'blue', running: 'blue', fail: 'red', warn: 'orange', stopped: '', pending: '' }[p.status] || '',
    })));
    return accessMap({
      key: 'task:' + t.task_id, title: 'ツールと権限', tabs: opts.tab !== undefined ? null : tabs, tab: opts.tab, compact: opts.compact, tabsLabel: '段階で絞り込み',
      footnote: opts.compact ? 'host-sandbox profileの契約' : '線の色は host-sandbox profile の契約から表示',
      model: tab => taskAccessModel(t, steps, tab),
      panel: tl => {
        if (!tl.access) return toolInfo(tl);
        if (!tl.calls.length) return emptyCard(tl.icon, 'この範囲では使っていません', tl.desc);
        return callList(t.task_id + ':' + tl.id, tl.calls,
          c => h('button', { class: 'amap-callrow', type: 'button' }, subIcon(c), h('span', { class: 't' }, h('b', { text: c.label }), h('small', { class: 'mono', text: c.tool })), h('span', { class: 'time', text: Number.isFinite(c.ms) ? fmtMs(c.ms) : STATUS_TEXT[c.status] })),
          c => {
            const r = c.receipt || {};
            const art = Array.isArray(r.artifacts) ? r.artifacts : [];
            return [
              h('div', { class: 'amap-call-head' }, h('b', { text: c.label }), h('span', { class: 'pill ' + (c.status === 'done' ? 'green' : c.status === 'running' ? 'blue' : c.status === 'fail' ? 'red' : '') }, c.status === 'running' ? h('span', { class: 'live-dot' }) : icon(c.status === 'done' ? 'check' : c.status === 'fail' ? 'x' : 'info', 12), r.outcome === 'exited' ? 'exit ' + r.exit_code : STATUS_TEXT[c.status]), c.note ? h('span', { class: 'muted', text: c.note }) : null),
              h('div', { class: 'lbl', text: '入力（コマンド）' }), r.argv ? jsonView(r.argv) : h('p', { class: 'muted', text: c.status === 'running' ? '実行中です。結果の記録を待っています。' : '記録なし' }),
              c.receipt ? [h('div', { class: 'lbl', text: '出力（結果）' }), jsonView(Object.fromEntries(['outcome', 'exit_code', 'elapsed_ms', 'output_bytes_observed', 'child_reaped', 'snapshot_sha256'].filter(k => k in r).map(k => [k, r[k]])))] : null,
              art.length ? h('div', { class: 'art-links' }, art.map(a => btn(a.name + ' · ' + fmtBytes(a.bytes), { size: 'sm', icon: 'log', on: () => selectTab('logs', a.name) }))) : null,
              h('div', { class: 'amap-replay' }, btn('この呼出しを再実行', { size: 'sm', icon: 'refresh', disabled: true, title: '工程だけの再実行はできません。やり直すときは新しい依頼を出します' }), h('span', null, '工程だけの再実行はできません。やり直しは新しい依頼（新しいTask）として記録します')),
            ];
          });
      },
    });
  }

  // Server: what this workbench can reach right now, from its capability answer.
  function serverAccessModel() {
    const cap = (S.ctx && S.ctx.capabilities) || {};
    const tasks = S.tasks || [];
    const domains = Array.isArray(cap.execution_domains) ? cap.execution_domains : [];
    const programs = (S.ctx && S.ctx.verification_programs) || [];
    const running = tasks.filter(t => groupOf(t) === 'running');
    return {
      tools: [
        { id: 'runtime', name: 'Task runtime', icon: 'tasks', side: 'left', access: !!cap.task_runtime_available, calls: tasks, countLabel: String(tasks.length), metaText: 'Taskの受付と永続化', stateText: '未確認', desc: '永続Task・event log・冪等受付。UI専用のTask状態は持ちません。' },
        { id: 'sandbox', name: 'host-sandbox', icon: 'host', side: 'left', access: domains.length > 0, calls: tasks.filter(t => t.state !== 'submitted'), running: running.length > 0, countLabel: String(tasks.filter(t => t.state !== 'submitted').length), metaText: 'Taskごとに受付判定', stateText: '未確認', desc: domains.map(d => d.id + ' · ' + d.availability).join(', ') },
        { id: 'python', name: '検証Python', icon: 'flask', side: 'left', access: programs.length > 0, calls: programs, countLabel: String(programs.length), metaText: '-I -S -B で実行', stateText: '未設定', desc: '検証スクリプトに使える実行環境です。' },
        { id: 'store', name: '永続store', icon: 'storage', side: 'left', access: !!cap.task_store_available, calls: [], metaText: 'Task・event log', stateText: '未確認', info: true, desc: 'Taskとeventを永続化します。' },
        ...capRows().filter(r => !['runtime', 'sandbox', 'models', 'cargo'].includes(r.id)).map(r => ({ id: r.id, name: r.name, icon: CAP_ICON[r.id] || 'info', side: 'right', access: r.state !== 'unavailable', info: true, calls: r.state !== 'unavailable' ? [] : null, stateText: capLabel(r), short: r.label, desc: r.text })),
      ],
      center: {
        avatar: h('span', { class: 'avatar lg', style: { '--av': 'var(--fg)' }, text: 'K' }),
        name: 'このserver', sub: location.host || 'local',
        pill: h('span', { class: 'pill outline', text: 'loopback' }),
        text: S.ctx ? 'repository · ' + S.ctx.repository : 'serverの文脈を取得しています…',
      },
    };
  }
  function serverAccessBlock() {
    return accessMap({
      key: 'server', title: '接続と成立範囲', unit: '件', compact: true,
      footnote: 'GET /context の能力表から表示',
      model: () => serverAccessModel(),
      panel: tl => {
        if (tl.id === 'runtime' || tl.id === 'sandbox') {
          if (!tl.calls.length) return emptyCard('tasks', 'Taskはまだありません', '依頼を登録するとここに並びます。');
          return h('div', { class: 'amap-tasklist' }, tl.calls.map(t => h('a', { class: 'trow', href: '#/tasks/' + enc(t.task_id) }, stateDot(t), h('span', { class: 't' }, h('b', { text: t.request.intent }), h('small', { text: t.request.service + ' · 記録 ' + t.sequence })), pill(t, !connected()))));
        }
        if (tl.id === 'python') return h('div', { class: 'amap-tasklist' }, tl.calls.map(p => h('div', { class: 'trow' }, icon('flask', 14, 'muted'), h('span', { class: 't' }, h('b', { class: 'mono', text: p.split('/').pop() }), h('small', { class: 'mono', text: p })), h('span', { class: 'pill', text: '-I -S -B' }))));
        return toolInfo(tl);
      },
    });
  }

  // ------------------------------------------------------------------ views
  const VIEWS = {};
  let current = null;

  // ---- overview (S01)
  VIEWS.overview = () => {
    setTitle('概要');
    const f = frame([{ label: '概要', icon: 'overview' }], [freshEl(), btn('新規依頼', { icon: 'plus', variant: 'primary', href: '#/new', labelCls: 'btn-label-sm' })]);
    const col = h('div', { class: 'col ov-col' });
    const kpi = h('div'), gate = h('div', { class: 'ov-cell' }), mon = h('div', { class: 'ov-cell' });
    const ovTab = () => S.ui.ovTab || 'recap';
    const caps = h('div', { id: 'overview-panel', role: 'tabpanel', tabindex: '0', 'aria-labelledby': 'overview-tab-' + ovTab() });
    const recap = taskRecap();
    const tabs = segmented({
      label: '概要の表示', variant: 'underline', size: 'md', tabs: true, value: ovTab(), cls: 'ov-tabs',
      idPrefix: 'overview-tab-', controls: caps.id,
      options: [{ id: 'recap', label: '今回の変化' }, { id: 'grid', label: '全Task' }, { id: 'queue', label: '待ち行列' }, { id: 'map', label: '接続と成立範囲' }],
      onChange: id => {
        S.ui.ovTab = id;
        caps.setAttribute('aria-labelledby', 'overview-tab-' + id);
        crossfade(caps, () => current());
      },
    });
    const guide = h('div');
    col.append(h('h1', { class: 'ov-title', text: '開発の概要' }), guide, h('div', { class: 'ov-row' }, gate, mon), tabs, caps, kpi);
    f.scroll.append(col);
    return () => {
      fillBanners(f.banners);
      asideOverview();
      const c = counts();
      const events = (S.tasks || []).reduce((a, t) => a + t.sequence, 0);
      fill(guide, JSON.stringify(['guide', !!S.ctx, S.tasks ? S.tasks.length === 0 : null, S.ctx && S.ctx.capabilities, S.ctx && S.ctx.limits]), () => (S.ctx && S.tasks && !S.tasks.length ? startGuide() : []));
      fill(kpi, JSON.stringify([S.tasks === null, c, events]), () => h('section', { class: 'kpi', 'aria-label': 'Taskの内訳' },
        h('div', { class: 'kpi-head' }, h('h2', { text: 'Taskの内訳' }), h('span', { class: 'muted', text: S.tasks ? c.all + ' Task' : '' })),
        h('div', { class: 'kpi-cells' }, [
          ['active', '進行中', 'blue', c.active], ['review', 'レビュー待ち', 'violet', c.review], ['attention', '要確認・失敗', 'orange', c.attention], ['done', '終了', 'green', c.done],
        ].map(([id, label, tone, n]) => h('a', { class: 'kpi-cell', href: '#/tasks?filter=' + id }, h('span', { class: 'kpi-lbl' }, h('span', { class: 'dot ' + tone, 'aria-hidden': 'true' }), label), h('span', { class: 'kpi-val' }, S.tasks === null ? '—' : ticker('stat:' + id, String(n))))),
          h('div', { class: 'kpi-cell static', title: '全Taskの記録されたevent数の合計' }, h('span', { class: 'kpi-lbl' }, icon('activity', 12), '記録'), h('span', { class: 'kpi-val' }, S.tasks === null ? '—' : ticker('stat:events', String(events)))))));
      if (ovTab() === 'recap') {
        recap.update();
        fill(caps, 'recap', () => recap.root);
      } else {
        const panelKey = [ovTab(), S.ctx && S.ctx.capabilities, S.tasks && S.tasks.map(t => [t.task_id, t.state, t.cancel_requested]), ovTab() === 'queue' ? (S.qHist || []).length : 0];
        fill(caps, JSON.stringify(panelKey), () => ovTab() === 'grid' ? fanOutGrid() : ovTab() === 'queue' ? taskQueue() : S.ctx ? serverAccessBlock() : h('div', { class: 'block' }, h('div', { class: 'block-head' }, icon('hub', 15), '接続と成立範囲'), h('div', { class: 'block-body', style: { padding: '12px 16px' } }, skeleton(4))));
      }
      fill(gate, JSON.stringify(['gate', S.tasks && S.tasks.filter(t => ['review', 'attention'].includes(groupOf(t))).map(t => [t.task_id, t.state, t.sequence, t.cancel_requested, lastConfirmedOnly(t)]), S.tasks ? c.active > 0 : null, S.ui.gateIdx || 0, S.conn.state, approvalAvailable()]), () => decisionStack());
      fill(mon, JSON.stringify(['mon', S.tasks && S.tasks.map(t => [t.task_id, t.state, t.sequence, t.cancel_requested]), S.conn.ok]), () => monitors());
    };
  };
  // The first screen of a server with no Task yet: what can be asked here,
  // what is not offered, the bounds a run works within, and what is kept.
  // Every line comes from GET /context (task_view.js capabilityModel and
  // usageTerms); nothing is promised that the server did not report.
  function startGuide() {
    const rows = capRows();
    const steps = KagiroiView.startSteps(S.ctx).map(x => [x.icon, x.title, x.text]);
    const off = rows.filter(r => r.state === 'unavailable' && ['cycle', 'publish', 'guest', 'screen'].includes(r.id));
    const terms = KagiroiView.usageTerms(S.ctx);
    return h('section', { class: 'start', 'aria-label': 'はじめに' },
      h('div', { class: 'start-head' }, h('h2', { text: 'Kagiroiの開発を、ここから依頼できます' }), h('p', { text: 'このserverは ' + (S.ctx.repository || 'repository') + ' を扱います。loopbackからの単独利用で、認証はありません。' })),
      h('ol', { class: 'start-steps' }, steps.map(([ic, title, text], i) => h('li', null, h('span', { class: 'start-num', 'aria-hidden': 'true', text: String(i + 1) }), h('div', null, h('b', null, icon(ic, 14), title), h('p', { text }))))),
      h('div', { class: 'start-act' }, btn('最初の依頼を書く', { variant: 'primary', icon: 'plus', href: '#/new' }), btn('使える機能を確認', { href: '#/settings?s=caps' })),
      h('div', { class: 'start-cols' },
        h('div', null, h('h2', { text: 'このserverでは使えないこと' }), off.length ? h('ul', { class: 'start-list' }, off.map(r => h('li', null, h('b', { text: r.name }), h('span', { text: ' ' + r.text + (r.reason ? '（' + r.reason + '）' : '') })))) : h('p', { class: 'muted', text: '報告された範囲では、使えない機能はありません。' }), off.length ? h('p', { style: { margin: '10px 0 0' } }, issuesLink()) : null),
        h('div', null, h('h2', { text: '利用の範囲と保存' }), h('ul', { class: 'start-list' }, terms.map(x => h('li', null, h('b', { text: x.label }), h('span', { text: ' ' + x.text }))).concat([
          h('li', null, h('b', { text: '記録' }), h('span', { text: ' Taskの記録と成果物はserverの保存先に残ります。browserには書きかけの依頼と表示設定だけを、このタブを閉じるまで保持します。' })),
          h('li', null, h('b', { text: '保証の範囲' }), h('span', { text: ' ここでの検証はhost上のローカル診断です。実guestでの成立・acceptance・releaseの根拠にはなりません。' })),
        ])))));
  }
  // Every Task as one cell, coloured by its group.
  function fanOutGrid() {
    const ts = S.tasks || [];
    const c = counts();
    const legend = [['done', '終了', c.done], ['running', '進行中', (c.running || 0) + (c.queued || 0)], ['review', 'レビュー待ち', c.review], ['attention', '要確認・失敗', c.attention]];
    return h('section', { class: 'fog', 'aria-label': '全Task' },
      h('div', { class: 'fog-head' }, icon('board', 15, 'fog-mark'), h('b', { text: '全Task' }), h('span', { class: 'fog-sub', text: S.ctx ? S.ctx.repository : '' }), h('span', { class: 'grow' }), h('span', { class: 'fog-stat num' }, h('b', { text: String(c.done) }), ' / ' + ts.length + ' 終了')),
      h('div', { class: 'fog-grid' }, ts.map((t, i) => h('a', { class: 'fog-cell', href: '#/tasks/' + enc(t.task_id), data: { g: groupOf(t) }, style: { '--i': String(i) }, title: t.request.intent + '（' + stateOf(t).label + '）', 'aria-label': t.request.intent + '：' + stateOf(t).label }))),
      h('div', { class: 'fog-legend' }, legend.map(([g, l, n]) => h('span', null, h('i', { class: 'fog-sw', data: { g } }), h('b', { class: 'num', text: String(n || 0) }), l))));
  }
  // The Task queue. The depth line is what this tab observed while open, not a
  // server history.
  function taskQueue() {
    const c = counts(), ts = S.tasks || [];
    const hist = S.qHist || [];
    const running = ts.filter(t => groupOf(t) === 'running');
    const W = 600, Hh = 64, max = Math.max(4, ...hist.map(x => x.waiting + x.running));
    const pts = hist.map((x, i) => [hist.length > 1 ? i / (hist.length - 1) * W : W, Hh - (x.waiting + x.running) / max * (Hh - 6)]);
    const svg = document.createElementNS(SVG, 'svg'); svg.setAttribute('viewBox', `0 0 ${W} ${Hh}`); svg.setAttribute('preserveAspectRatio', 'none'); svg.setAttribute('class', 'aqc-chart');
    if (pts.length) { const area = document.createElementNS(SVG, 'path'); area.setAttribute('d', 'M0 ' + Hh + ' ' + pts.map(p => 'L' + p[0].toFixed(1) + ' ' + p[1].toFixed(1)).join(' ') + ' L' + W + ' ' + Hh + ' Z'); area.setAttribute('class', 'aqc-area'); const line = document.createElementNS(SVG, 'path'); line.setAttribute('d', pts.map((p, i) => (i ? 'L' : 'M') + p[0].toFixed(1) + ' ' + p[1].toFixed(1)).join(' ')); line.setAttribute('class', 'aqc-line'); line.setAttribute('pathLength', '1'); svg.append(area, line); }
    const stat = (k, v, sub) => h('div', { class: 'aqc-stat' }, h('span', { class: 'aqc-k', text: k }), h('b', { class: 'aqc-v num' }, ticker('aqc:' + k, String(v)), sub ? h('small', { text: sub }) : null));
    return h('section', { class: 'aqc', 'aria-label': '待ち行列' },
      h('div', { class: 'aqc-head' }, icon('queue', 15, 'aqc-mark'), h('b', { text: '待ち行列' }), h('span', { class: 'aqc-name', text: 'host-sandbox' }), h('span', { class: 'grow' }), h('span', { class: 'aqc-chip', text: '実行枠はserverの受付判定で決まります' })),
      h('div', { class: 'aqc-stats' }, stat('受付・待機', c.queued || 0), stat('実行中', c.running || 0), stat('判断待ち', (c.review || 0) + (c.attention || 0)), stat('終了', c.done || 0)),
      h('div', { class: 'aqc-mid' },
        h('div', { class: 'aqc-workers' }, h('span', { class: 'aqc-k', text: '実行中のTask' }), running.length ? running.map(t => h('a', { class: 'aqc-worker', href: '#/tasks/' + enc(t.task_id) }, avatar(t.request.service), h('span', { class: 'aqc-job' }, h('span', { class: 'aqc-job-t', text: t.request.intent }), h('span', { class: 'aqc-job-s', text: t.cancel_requested ? '停止要求中' : stateOf(t).label })), h('span', { class: 'aqc-run' }, liveTime(runSince('q:' + t.task_id, true))))) : h('span', { class: 'aqc-idle', text: '実行中のTaskはありません' }))),
      h('div', { class: 'aqc-depth' }, h('span', { class: 'aqc-k', text: '進行中の件数（このタブの観測）' }), svg, h('div', { class: 'aqc-axis' }, h('span', { text: hist.length ? clock(hist[0].at).slice(0, 5) : '' }), h('span', { text: '現在' }))));
  }
  // Show observed transitions, with the first successful list as the baseline.
  function taskRecap() {
    const note = h('p', { class: 'arc-note' });
    const empty = h('p', { class: 'arc-empty', text: 'まだ状態の変化は観測されていません。' });
    const feed = h('ol', { class: 'feed' });
    const done = h('div');
    const root = h('div', { class: 'arc' },
      h('section', { 'aria-label': 'このタブで観測した状態の変化' }, note, empty, feed), done);
    // Observations are immutable. Prepending to the same list keeps any
    // focused link and the reader's scroll container in place.
    const rows = new WeakMap();
    return { root, update() {
      note.textContent = S.watchSince ? 'このタブの初回取得 ' + clock(S.watchSince) + ' から' : 'Taskの記録を取得しています…';
      empty.hidden = !S.watchSince || S.changes.length > 0;
      feed.hidden = S.changes.length === 0;
      fill(feed, S.changes[0] || null, () => S.changes.map(x => {
        if (!rows.has(x)) rows.set(x, h('li', null,
          h('span', { class: 'feed-dot' }, stateDot(x.task)),
          h('a', { href: '#/tasks/' + enc(x.id) }, h('b', { text: x.intent }), h('small', null, x.from ? x.from + ' → ' : '一覧に追加 · ', h('span', { class: 'feed-to', text: x.to }))),
          h('time', { class: 'num', datetime: new Date(x.at).toISOString(), text: clock(x.at) })));
        return rows.get(x);
      }));
      const completed = S.conn.state === 'ok' && S.tasks?.find(t => t.state === 'completed' && t.verification_passed === true && !lastConfirmedOnly(t));
      fill(done, completed ? completed.task_id : null, () => completed ? h('section', { class: 'arc-done', 'aria-label': '検証済みの完了Task' },
        h('h2', { text: '検証済みの完了Task' }),
        h('a', { href: '#/tasks/' + enc(completed.task_id), dir: 'auto', text: completed.request.intent })) : []);
    } };
  }
  // Boards, monitors and inboxes render from the list summary (it carries the
  // step log); a fetched full record is used only while it is current.
  function peekOf(t) {
    const full = S.peek.get(t.task_id);
    if (full && full.sequence === t.sequence) return full;
    return t.step_log ? t : full || null;
  }
  const PEEKING = new Set();
  function peekRunning() {
    for (const t of (S.tasks || []).filter(x => ['running', 'queued'].includes(groupOf(x))).slice(0, 3)) {
      const have = S.peek.get(t.task_id);
      if ((have && have.sequence === t.sequence) || PEEKING.has(t.task_id) || peekBackoff(t.task_id)) continue;
      PEEKING.add(t.task_id);
      TaskApi.get(t.task_id).then(d => { S.peek.set(t.task_id, viewTask(d.task)); PEEK_FAILED.delete(t.task_id); }).catch(() => { PEEK_FAILED.set(t.task_id, Date.now()); }).finally(() => { PEEKING.delete(t.task_id); update(); });
    }
  }
  // Decisions as a stack: the one to look at now in front, the rest tucked behind.
  function decisionStack() {
    const items = (S.tasks || []).filter(t => ['review', 'attention'].includes(groupOf(t)));
    const head = h('div', { class: 'gate-head' }, icon('inbox', 16), h('h2', { text: '次の操作' }), items.length ? h('span', { class: 'pill violet' }, rollText('gaten', items.length + ' 件が待機')) : null, h('span', { class: 'grow' }), h('a', { class: 'muted', href: '#/inbox', text: '判断待ち一覧' }));
    if (S.tasks === null) return h('section', { class: 'gate' }, head, h('div', { style: { padding: '10px' } }, skeleton(3)));
    if (!items.length) {
      const active = counts().active > 0;
      return h('section', { class: 'gate', 'aria-label': '次の操作' }, head,
        h('div', { class: 'gate-card gate-idle' },
          h('p', { text: 'レビュー待ち・要確認のTaskはありません。' }),
          btn(active ? '進行中のTaskを見る' : '新規依頼', { icon: active ? 'activity' : 'plus', href: active ? '#/tasks?filter=active' : '#/new' })));
    }
    const idx = ((S.ui.gateIdx || 0) % items.length + items.length) % items.length;
    const t = items[idx], g = groupOf(t), next = items[(idx + 1) % items.length];
    const link = '#/tasks/' + enc(t.task_id);
    const verified = S.conn.state === 'ok' && !lastConfirmedOnly(t) && g === 'review' && t.verification_passed === true;
    const paths = Array.isArray(t.changed_paths) ? t.changed_paths.length : 0;
    const card = h('article', { class: 'gate-card' },
      h('div', { class: 'gate-meta' }, avatar(t.request.service), h('span', { text: t.request.service }), pill(t, !connected())),
      h('h3', { title: t.request.intent, dir: 'auto', text: KagiroiView.sentenceOf(t.request.intent) }),
      verified ? h('p', { class: 'gate-result' }, icon('check', 14), h('span', null, 'ローカル検証に通過', paths ? ' · 変更 ' + paths + ' ファイル' : '')) : h('p', { text: stateOf(t).desc }),
      h('div', { class: 'gate-actions' }, g === 'review'
        ? [btn('差分をレビュー', { variant: 'primary', icon: 'diff', href: '#/inbox?task=' + enc(t.task_id) }), btn('Taskを開く', { href: link })]
        : [btn('証跡を確認', { variant: 'primary', icon: 'shield', href: link + '?tab=evidence' }), btn('Taskを開く', { href: link })]));
    const pager = items.length > 1 ? h('span', { class: 'gate-pager' },
      iconBtn('chevR', '前へ', () => { S.ui.gateIdx = idx - 1; update(); }, 'flip'), h('span', { class: 'num', text: (idx + 1) + ' / ' + items.length }), iconBtn('chevR', '次へ', () => { S.ui.gateIdx = idx + 1; update(); })) : null;
    return h('section', { class: 'gate', 'aria-label': '次の操作' }, head,
      h('div', { class: 'gate-stack' }, items.length > 2 ? h('span', { class: 'gate-back b2', 'aria-hidden': 'true' }) : null, items.length > 1 ? h('span', { class: 'gate-back b1', 'aria-hidden': 'true' }) : null, morph('gate', t.task_id, card)),
      h('div', { class: 'gate-foot' }, items.length > 1 ? h('span', { class: 'next' }, '次: ', h('b', { text: next.request.intent })) : h('span', { class: 'next', text: 'ほかに待機はありません' }), pager));
  }
  // Running Tasks as monitors: the phase in progress, observed time and the step strip.
  function monitors() {
    const running = (S.tasks || []).filter(t => ['running', 'queued'].includes(groupOf(t)));
    const head = h('div', { class: 'gate-head' }, icon('activity', 16), h('h2', { text: '今の作業' }), running.length ? h('span', { class: 'pill blue' }, rollText('monn', running.length + ' 件')) : null, h('span', { class: 'grow' }), h('a', { class: 'muted', href: '#/tasks?filter=active', text: '進行中のTask' }));
    if (S.tasks === null) return h('section', { class: 'gate mons' }, head, h('div', { style: { padding: '10px' } }, skeleton(3)));
    if (!running.length) return h('section', { class: 'gate mons' }, head, emptyCard('activity', '進行中のTaskはありません', '受付・実行中のTaskが生じると、現在の段階と所要をここに表示します。'));
    return h('section', { class: 'gate mons', 'aria-label': '今の作業' }, head, h('div', { class: 'mon-list' }, keyed('monitors', running.slice(0, 3), t => t.task_id, t => {
      const d = peekOf(t);
      const steps = d ? analyze(d) : null;
      const phases = d ? phasesOf(d, steps) : [];
      const cur = phases.find(p => p.status === 'running') || phases.find(p => p.status === 'pending');
      const done = steps ? steps.filter(x => x.status === 'done').length : 0;
      return h('a', { class: 'mon', href: '#/tasks/' + enc(t.task_id) },
        h('div', { class: 'mon-top' }, avatar(t.request.service), h('b', { title: t.request.intent, dir: 'auto', text: t.request.intent }), pill(t, !connected(), 'mon:' + t.task_id)),
        h('div', { class: 'mon-now' }, !d ? skeleton(1) : [
          cur && cur.status === 'running' && !stopPending(t) ? h('span', { style: { color: 'var(--blue)' } }, spinner(13)) : icon(stopPending(t) ? 'stop' : 'clock', 13, 'muted'),
          h('span', { class: 'grow' }, swapText('monph:' + t.task_id, stopPending(t) ? '停止を要求中' : cur ? cur.label : '待機中')),
          cur && cur.status === 'running' && !TERMINAL.has(d.state) ? liveTime(runSince('ph:' + t.task_id + ':' + cur.id, true)) : null,
          h('span', { class: 'mon-steps num' }, swapText('mondone:' + t.task_id, done + ' / ' + steps.length))]),
        steps ? h('div', { class: 'tstrip' }, steps.map(x => h('span', { class: 'tseg ' + x.status, style: { 'flex-grow': String(x.status === 'running' ? 6 : x.status === 'pending' ? 0 : Math.max(1, (x.receipt && x.receipt.elapsed_ms) || 1)) }, title: x.label }))) : null,
        null);
    }, { grow: true })));
  }
  function taskGroups() {
    if (S.tasks === null) return h('div', { style: { padding: '8px 14px' } }, skeleton(4));
    if (!S.tasks.length) return emptyState({ ico: 'tasks', title: 'Taskはまだありません', text: '修正依頼を登録すると、受付から検証・レビュー準備までの記録がここに並びます。', acts: [btn('新規依頼', { icon: 'plus', variant: 'primary', href: '#/new' })] });
    const by = new Map();
    for (const t of S.tasks) { const k = t.request.service; if (!by.has(k)) by.set(k, []); by.get(k).push(t); }
    return [...by.entries()].map(([svc, list]) => h('div', { class: 'svc-group' },
      h('div', { class: 'svc-head' }, avatar(svc), h('span', { text: svc }), h('span', { class: 'muted', text: '· ' + list.length })),
      keyed('svc:' + svc, list.slice(0, 6), t => t.task_id, t => h('a', { class: 'trow', href: '#/tasks/' + enc(t.task_id) }, stateDot(t),
        h('span', { class: 't' }, h('b', { text: t.request.intent }), h('small', { class: 'mono', text: 'ID ' + shortId(t.task_id) + ' · 記録 ' + t.sequence })), pill(t, !connected(), 'ov:' + t.task_id)))));
  }
  function capabilityGrid() {
    const cap = S.ctx.capabilities || {};
    const rows = capRows().map(r => ({ st: r.state === 'available' ? 'ok' : r.state === 'limited' ? 'limit' : 'no', icon: CAP_ICON[r.id] || 'info', title: r.name, state: capLabel(r), text: r.text }))
      .concat([{ st: 'limit', icon: 'gauge', title: '保証の上限', state: cap.assurance_ceiling || '不明', text: 'このserverの記録はローカル診断です。acceptance・release proof・直接mergeの根拠にはなりません。' }]);
    return h('div', { class: 'caps' }, rows.map(r => h('div', { class: 'capi' },
      h('span', { class: 'cap-ico ' + r.st }, icon(r.icon, 14)),
      h('div', null, h('b', null, r.title, h('span', { class: 'pill ' + (r.st === 'ok' ? 'green' : r.st === 'limit' ? 'amber' : ''), text: r.state })), h('p', { text: r.text })))));
  }

  function goalsPanel(groups) {
    if (!groups.length) return [];
    const row = g => {
      const d = trackDetails(h('details', { class: 'details-plain' }), 'goal:' + g.root, true);
      d.append(h('summary', null, icon('chevD', 14, 'chev'), h('b', null, marked(g.items[0].title)),
        h('span', { class: 'muted', text: g.completed + ' / ' + g.items.length + '件完了' })),
        h('ul', null, g.items.map(x => h('li', null,
          h('a', { href: '#/tasks/' + enc(x.id), title: x.id }, marked(x.title)),
          h('span', { text: x.state })))));
      return d;
    };
    return h('section', { class: 'fit goal-groups', 'aria-label': '目標ごとの作業' },
      h('h2', { text: '目標ごとの作業' }), h('p', { class: 'muted', text: '関連付けたTaskを、絞り込みにかかわらず表示します。' }), groups.map(row));
  }
  // ---- tasks (S03)
  VIEWS.tasks = () => {
    setTitle('Task');
    let filter = FILTERS.some(x => x.id === S.route.query.get('filter')) ? S.route.query.get('filter') : 'all';
    if (!['board', 'list', 'verify', 'chart'].includes(S.prefs.taskView)) S.prefs.taskView = 'board';
    const seg = segmented({ label: '表示形式', size: 'sm', value: S.prefs.taskView, options: [{ id: 'board', label: 'ボード', icon: 'board' }, { id: 'list', label: 'リスト', icon: 'list' }, { id: 'verify', label: '検証', icon: 'flask' }, { id: 'chart', label: '内訳', icon: 'meter' }],
      onChange: id => { S.prefs.taskView = id; savePrefs(); current(); } });
    const f = frame([{ label: 'Task', icon: 'tasks', href: '#/tasks' }, { label: FILTERS.find(x => x.id === filter).label }], [freshEl(), seg, btn('新規依頼', { icon: 'plus', variant: 'primary', href: '#/new', labelCls: 'btn-label-sm' })]);
    f.crumbsEl.querySelector('a').replaceWith(h('b', { text: 'Task', style: { color: 'var(--fg)' } }));
    const chips = segmented({ label: '状態で絞り込み', variant: 'buttons', size: 'sm', value: filter, options: FILTERS.map(fl => ({ id: fl.id, label: fl.label })),
      onChange: id => {
        filter = id;
        const hash = id === 'all' ? '#/tasks' : '#/tasks?filter=' + id;
        history.replaceState(null, '', hash);
        S.route.query = new URLSearchParams(id === 'all' ? '' : 'filter=' + id);
        const last = f.crumbsEl.lastElementChild;
        if (last) last.textContent = FILTERS.find(x => x.id === id).label;
        current();
      } });
    const search = h('input', { type: 'search', placeholder: '検索', 'aria-label': 'Taskを依頼内容・IDで検索', value: S.ui.q, on: { input: e => { S.ui.q = e.target.value; current(); } } });
    let services = [];
    const svc = combobox({ ariaLabel: 'serviceで絞り込み', placeholder: 'すべてのservice', cls: 'cbx-filter', value: S.ui.service, listLabel: 'service',
      options: () => [{ items: [{ value: '', label: 'すべてのservice', icon: 'tasks', hint: (S.tasks || []).length + ' 件' }] }, { label: 'service', items: services.map(sv => ({ value: sv, label: sv, avatar: [...sv][0].toUpperCase(), hint: (S.tasks || []).filter(t => t.request.service === sv).length + ' 件' })) }],
      onChange: v => { S.ui.service = v; current(); } });
    const fmBtn = h('button', { type: 'button', class: 'fm-btn', 'aria-haspopup': 'dialog', on: { click: e => openFilterMenu(e.currentTarget) } }, icon('settings', 14), h('span', { text: '詳細' }), h('span', { class: 'fm-n' }));
    const toolbar = h('div', { class: 'toolbar' }, chips, h('span', { class: 'grow' }), h('label', { class: 'field-search' }, icon('search', 14), search), svc, fmBtn);
    const hint = h('div', { class: 'hint-line' }, icon('info', 13), '列は記録された状態の投影です。カードを動かしても実行結果は変わりません。');
    const body = h('div', { class: 'tasks-body' });
    const unreadable = h('div');
    f.scroll.classList.add('tasks-host');
    const next = h('div'), fit = h('div'), goals = h('div', { class: 'goal-slot' }), area = h('div', { class: 'tasks-area' }, next, goals, fit, hint, body);
    f.scroll.append(toolbar, unreadable, area);
    let svcKey = '';
    return () => {
      fillBanners(f.banners);
      const all = S.tasks || [];
      const c = counts();
      for (const fl of FILTERS) chips.seg.count(fl.id, S.tasks ? String(fl.id === 'all' ? c.all : fl.groups.reduce((a, g) => a + c[g], 0)) : '');
      const fmN = fmCount(); if (fmBtn.lastChild.textContent !== (fmN ? String(fmN) : '')) { fmBtn.lastChild.textContent = fmN ? String(fmN) : ''; fmBtn.classList.toggle('on', !!fmN); }
      services = [...new Set(all.map(t => t.request.service))].sort();
      const sk = JSON.stringify(services);
      if (sk !== svcKey) { svcKey = sk; svc.cbx.refresh(); }
      const fl = FILTERS.find(x => x.id === filter);
      const q = S.ui.q.trim().toLowerCase();
      const visible = all.filter(t => (!fl.groups || fl.groups.includes(groupOf(t))) && (!S.ui.service || t.request.service.toLowerCase().includes(S.ui.service.trim().toLowerCase())) && fmPass(t) && (!q || (t.request.intent + ' ' + t.task_id + ' ' + t.request.service).toLowerCase().includes(q)));
      hint.hidden = S.prefs.taskView !== 'board';
      // Each one by ID, class and reason only, with no action.
      fill(unreadable, JSON.stringify(S.unreadable), () => S.unreadable.length ? h('section', { class: 'block', 'aria-label': '読めない記録' },
        h('div', { class: 'block-head' }, icon('shield', 15), '読めない記録 ' + S.unreadable.length + ' 件'),
        h('ul', { class: 'block-body' }, S.unreadable.map(r => h('li', { data: { kind: r.kind } },
          h('b', { text: r.title }), ' ', h('code', { text: r.taskId }), h('div', { class: 'muted', text: r.text }))))) : []);
      const m = KagiroiView.integrationWanted(S.tasks) ? KagiroiView.integrationModel(S.fit.view, S.tasks, { now: Date.now(), renewing: S.fit.renewing, failed: S.fit.failed }) : null;
      const nx = KagiroiView.proposalsModel(S.tasks, S.prefs.nextAside), showNext = nx.items.length > 0 || nx.hidden > 0;
      fill(next, JSON.stringify(nx), () => (showNext ? proposalsCard(nx) : []));
      const groups = KagiroiView.goalGroups(all, t => stateOf(t).label);
      fill(goals, JSON.stringify(groups), () => goalsPanel(groups));
      area.classList.toggle('has-fit', !!m || showNext || groups.length > 0);
      fill(fit, JSON.stringify([m, S.fit.busy && S.fit.renewing]), () => (m ? fitCard(m) : []));
      fill(body, JSON.stringify([S.tasks === null, S.prefs.taskView, filter, visible.map(t => [t.task_id, t.state, t.cancel_requested, t.sequence, 0]), S.conn.ok, all.length, S.ui.evFilter, JSON.stringify(S.ui.bdc || null), [...FM.state].join() + '|' + [...FM.flag].join(), S.prefs.taskView === 'list' ? JSON.stringify(S.ui.dt ? [S.ui.dt.sort, S.ui.dt.dir, [...S.ui.dt.sel], S.ui.dt.cell, S.ui.dt.anchor] : null) : 0]), () => {
        if (S.tasks === null) return h('div', { class: 'board' }, GROUPS.map(g => h('div', { class: 'lane' }, h('div', { class: 'lane-head' }, icon(g.icon, 14), g.label), skeleton(2, 'sk-card'))));
        if (!all.length) return emptyState({ ico: 'tasks', title: 'Taskはまだありません', text: '明示patchを持ち込むと、隔離コピーで修正前の失敗と修正後の検証を記録します。', acts: [btn('新規依頼', { icon: 'plus', variant: 'primary', href: '#/new' })] });
        if (!visible.length) return emptyState({ ico: 'search', title: '条件に一致するTaskはありません', text: '絞り込みや検索語を変えてください。', acts: [btn('条件を解除', { href: '#/tasks', on: () => { S.ui.q = ''; S.ui.service = ''; search.value = ''; svc.cbx.set(''); } })] });
        return S.prefs.taskView === 'list' ? taskTable(visible) : S.prefs.taskView === 'verify' ? taskEvals(visible) : S.prefs.taskView === 'chart' ? taskBreakdown(visible) : taskBoard(visible, fl);
      });
    };
  };
  // Detailed filters: grouped checkboxes with removable chips; applied on top
  // of the state tabs and the service box.
  const FM = { state: new Set(), flag: new Set(), open: new Set(['state']) };
  const FM_FLAGS = [{ id: 'cancel', label: '停止要求あり', test: t => t.cancel_requested }, { id: 'proof', label: 'acceptance対象外', test: t => t.acceptance_eligible === false }];
  const fmCount = () => FM.state.size + FM.flag.size;
  const fmPass = t => (!FM.state.size || FM.state.has(t.state)) && [...FM.flag].every(id => FM_FLAGS.find(f => f.id === id).test(t));
  function openFilterMenu(anchor) {
    const box = on => h('span', { class: 'fm-box' + (on ? ' on' : '') }, (() => { const sv = icon('check', 12, 'fm-tick'); return sv; })());
    const card = h('div', { class: 'fm', role: 'dialog', 'aria-label': '詳細な絞り込み' });
    const groups = [
      { id: 'state', label: '状態', set: FM.state, opts: Object.keys(STATES).map(k => ({ id: k, label: STATES[k].label })) },
      { id: 'flag', label: '記録', set: FM.flag, opts: FM_FLAGS.map(f => ({ id: f.id, label: f.label })) },
    ];
    function paint(first) {
      const keep = document.activeElement && card.contains(document.activeElement) ? document.activeElement.dataset.k : null;
      requestAnimationFrame(() => { const el = keep && card.querySelector('[data-k="' + keep + '"]'); if (el) el.focus(); });
      const chips = [...groups.flatMap(g => [...g.set].map(id => ({ g, id, label: g.opts.find(o => o.id === id).label })))];
      card.replaceChildren(
        h('div', { class: 'fm-head' }, h('b', { class: 'fm-title', text: '絞り込み' }), h('button', { type: 'button', class: 'fm-clear', data: { k: 'clear' }, disabled: !chips.length, on: { click: () => { groups.forEach(g => g.set.clear()); changed(); } } }, 'すべて解除')),
        h('div', { class: 'fm-chips-outer' + (chips.length ? '' : ' empty') }, h('div', { class: 'fm-chips' }, chips.slice(0, 4).map(c => h('span', { class: 'fm-chip' + (first ? '' : ' in') }, h('span', { class: 'fm-chip-l', text: c.label }), h('button', { type: 'button', class: 'fm-x', 'aria-label': c.label + ' を外す', on: { click: () => { c.g.set.delete(c.id); changed(); } } }, icon('x', 12)))), chips.length > 4 ? h('span', { class: 'fm-chip more' }, '+' + (chips.length - 4)) : null)),
        ...groups.map(g => {
          const open = FM.open.has(g.id);
          return h('div', { class: 'fm-group' + (open ? ' open' : '') },
            h('button', { type: 'button', class: 'fm-ghead', data: { k: 'g:' + g.id }, 'aria-expanded': open ? 'true' : 'false', on: { click: () => { if (open) FM.open.delete(g.id); else FM.open.add(g.id); paint(true); } } }, icon('chevD', 16, 'fm-chev'), h('span', { class: 'fm-glabel', text: g.label }), h('span', { class: 'fm-gcount', text: String(g.opts.length) }), h('span', { class: 'fm-picked' }, g.set.size ? h('span', { class: 'fm-roll', text: g.set.size + ' 件' }) : '')),
            h('div', { class: 'fm-panel' }, h('div', { class: 'fm-panel-in' }, g.opts.map(o => h('button', { type: 'button', role: 'checkbox', data: { k: g.id + ':' + o.id }, 'aria-checked': g.set.has(o.id) ? 'true' : 'false', class: 'fm-opt', on: { click: () => { if (g.set.has(o.id)) g.set.delete(o.id); else g.set.add(o.id); changed(); } } }, box(g.set.has(o.id)), h('span', { text: o.label }))))));
        }),
        h('div', { class: 'fm-hints' }, h('span', null, h('kbd', { text: '↑' }), h('kbd', { text: '↓' }), ' 移動'), h('span', null, h('kbd', { text: '↵' }), ' 切替'), h('span', { class: 'grow' }), h('span', { text: '記録は変わりません' })));
    }
    function changed() { paint(false); current(); }
    paint(true);
    popover(anchor, card, { align: 'right', width: 300, height: 460, items: '.fm-ghead, .fm-group.open .fm-opt' });
  }
  // Stacked bars with measure / slice / segment pickers and a linked table.
  function taskBreakdown(list) {
    const o = S.ui.bdc = S.ui.bdc || { measure: 'count', slice: 'state', seg: 'service', hot: null };
    const keyOf = (t, k) => (k === 'state' ? groupOf(t) : t.request.service);
    const lab = (k, v) => (k === 'state' ? (GROUPS.find(g => g.id === v) || {}).label || v : v);
    const val = t => (o.measure === 'count' ? 1 : t.sequence);
    const slices = [...new Set(list.map(t => keyOf(t, o.slice)))];
    if (o.slice === 'state') slices.sort((a, b) => GROUPS.findIndex(g => g.id === a) - GROUPS.findIndex(g => g.id === b));
    const segs = [...new Set(list.map(t => keyOf(t, o.seg)))].sort();
    const sum = (sl, sg) => list.filter(t => keyOf(t, o.slice) === sl && (sg == null || keyOf(t, o.seg) === sg)).reduce((a, t) => a + val(t), 0);
    const max = Math.max(1, ...slices.map(sl => sum(sl)));
    const colors = ['rgba(0,96,226,.765)', 'rgba(229,72,77,.8)', 'rgba(232,162,12,.85)', 'rgba(26,154,82,.75)', 'rgba(104,71,214,.7)', 'rgba(0,0,0,.18)', 'rgba(0,96,226,.35)'];
    const color = sg => colors[segs.indexOf(sg) % colors.length];
    const pick = (key, label, opts) => combobox({ ariaLabel: label, labelled: true, value: o[key], cls: 'bdc-pick', listLabel: label, options: () => [{ items: opts.map(([v, l]) => ({ value: v, label: l })) }], onChange: v => { if (opts.some(x => x[0] === v)) { o[key] = v; if (o.slice === o.seg) o.seg = o.slice === 'state' ? 'service' : 'state'; current(); } } });
    const total = list.reduce((a, t) => a + val(t), 0);
    const ticks = [0, .25, .5, .75, 1].map(f => Math.round(max * f));
    const chart = h('div', { class: 'bdc-chart' },
      h('div', { class: 'bdc-axis' }, ticks.slice().reverse().map(v => h('span', { text: String(v) }))),
      h('div', { class: 'bdc-plot' }, ticks.map((_, i) => h('i', { class: 'bdc-grid', style: { bottom: (i * 25) + '%' } })),
        slices.map((sl, i) => h('div', { class: 'bdc-col' + (o.hot && o.hot !== sl ? ' dim' : ''), on: { mouseenter: () => { o.hot = sl; paintHot(); }, mouseleave: () => { o.hot = null; paintHot(); } } },
          h('div', { class: 'bdc-bar', style: { height: (sum(sl) / max * 100) + '%', 'animation-delay': (i * 50) + 'ms' }, title: lab(o.slice, sl) + ' ' + sum(sl) }, segs.map(sg => { const v = sum(sl, sg); return v ? h('i', { style: { 'flex-grow': String(v), background: color(sg) }, title: lab(o.seg, sg) + ' ' + v }) : null; })),
          h('span', { class: 'bdc-x', text: lab(o.slice, sl) })))));
    const rows = slices.map(sl => h('tr', { class: 'bdc-tr', data: { sl } }, h('td', { class: 'bdc-name', text: lab(o.slice, sl) }), h('td', { class: 'num', text: String(sum(sl)) }), segs.map(sg => h('td', { class: 'num muted', text: String(sum(sl, sg) || '·') }))));
    const table = h('table', { class: 'bdc-table' }, h('thead', null, h('tr', null, h('th', { text: lab('x', o.slice === 'state' ? '状態' : 'service') }), h('th', { text: o.measure === 'count' ? 'Task数' : '記録数' }), segs.map(sg => h('th', null, h('i', { class: 'bdc-sw', style: { background: color(sg) } }), lab(o.seg, sg))))), h('tbody', null, rows));
    function paintHot() { for (const c of chart.querySelectorAll('.bdc-col')) c.classList.toggle('dim', !!o.hot && c.querySelector('.bdc-x').textContent !== lab(o.slice, o.hot)); for (const r of rows) r.classList.toggle('hot', r.dataset.sl === o.hot); }
    return h('section', { class: 'bdc', 'aria-label': '内訳' },
      h('div', { class: 'bdc-head' }, h('b', { text: o.slice === 'state' ? '状態ごと' : 'serviceごと' }), h('span', { class: 'bdc-total num', text: total + (o.measure === 'count' ? ' Task' : ' 記録') })),
      h('div', { class: 'bdc-pickers' },
        h('label', null, h('span', { text: '値' }), pick('measure', '値', [['count', 'Task数'], ['events', '記録数']])),
        h('label', null, h('span', { text: '分け方' }), pick('slice', '分け方', [['state', '状態'], ['service', 'service']])),
        h('label', null, h('span', { text: '積み上げ' }), pick('seg', '積み上げ', [['service', 'service'], ['state', '状態']]))),
      chart, h('div', { class: 'bdc-tablewrap' }, table));
  }
  // Verification across Tasks: before/after outcomes from recorded receipts,
  // compared by exit code only.
  function taskEvals(list) {
    const ms = s => (s.receipt && Number.isFinite(s.receipt.elapsed_ms) ? s.receipt.elapsed_ms : 0);
    const rows = list.map(t => {
      const d = peekOf(t);
      if (!d) return { t, verdict: 'load' };
      const steps = analyze(d);
      // The same verification outcome as the step list and the summaries.
      const ev = evaluationOf(d, steps);
      return { t, d, rp: ev.rp, vf: ev.v, ok: ev.ok, of: ev.of, verdict: ev.verdict, total: steps.reduce((a, x) => a + ms(x), 0) };
    });
    const loaded = rows.filter(r => r.verdict !== 'load');
    const n = v => loaded.filter(r => r.verdict === v).length;
    const pct = (a, b) => (b ? Math.round(a / b * 100) + '%' : '—');
    const avg = loaded.length ? loaded.reduce((a, r) => a + r.total, 0) / loaded.length : 0;
    const tile = (label, value, sub, key) => h('div', { class: 'ev-kpi' }, h('span', { class: 'ev-k', text: label }), h('b', { class: 'ev-v num' }, ticker('ev:' + key, value)), h('small', { class: 'ev-s', text: sub }));
    const kpis = h('div', { class: 'ev-kpis' },
      tile('成立率', pct(n('pass'), loaded.length), n('pass') + ' / ' + loaded.length + ' Task', 'rate'),
      tile('修正前の失敗を再現', String(loaded.filter(r => r.rp && r.rp.status === 'done').length), '期待した終了コードで失敗', 'rp'),
      tile('修正後に成功', String(loaded.filter(r => r.vf && r.vf.status === 'done').length), 'exit 0 で終了', 'vf'),
      tile('平均工程時間', loaded.length ? fmtMs(Math.round(avg)) : '—', '記録された工程を連結', 'avg'));
    const filt = S.ui.evFilter || 'all';
    const fseg = segmented({ label: '判定で絞り込み', variant: 'buttons', size: 'sm', value: filt, options: [{ id: 'all', label: 'すべて', count: loaded.length }, { id: 'pass', label: '成立', count: n('pass') }, { id: 'partial', label: '一部', count: n('partial') }, { id: 'fail', label: '不成立', count: n('fail') }, { id: 'none', label: '未実行', count: n('none') }],
      onChange: id => { S.ui.evFilter = id; current(); } });
    const shown = rows.filter(r => filt === 'all' || r.verdict === filt || r.verdict === 'load');
    const res = (x, kind) => {
      if (!x) return h('span', { class: 'muted', text: '—' });
      const lbl = { done: kind === 'rp' ? '再現' : '成功', fail: '不一致', warn: '要確認', running: '実行中', stopped: '停止', pending: '未実行' }[x.status];
      return h('span', { class: 'ev-res ' + x.status }, x.status === 'running' ? spinner(12) : icon({ done: 'check', fail: 'x', warn: 'alert', stopped: 'stop' }[x.status] || 'clock', 12), lbl, x.receipt && Number.isInteger(x.receipt.exit_code) ? h('small', { text: 'exit ' + x.receipt.exit_code }) : null);
    };
    const badge = r => r.verdict === 'load' ? h('span', { class: 'sk', style: { width: '58px', height: '18px', display: 'inline-block' } })
      : h('span', { class: 'ev-badge ' + r.verdict }, { pass: '成立', partial: '一部', fail: '不成立', none: '未実行' }[r.verdict], h('small', { text: r.ok + '/' + r.of }));
    const table = h('div', { class: 'table-wrap ev-wrap' }, h('table', { class: 'table ev-table' },
      h('thead', null, h('tr', null, ['依頼', '期待exit', '修正前', '修正後', '判定', '工程時間'].map(x => h('th', { scope: 'col', text: x })))),
      h('tbody', null, keyed('ev-rows', shown, r => r.t.task_id, r => h('tr', { class: 'rowlink', on: { click: e => { if (!e.target.closest('a')) go('#/tasks/' + enc(r.t.task_id) + '?tab=verify'); } } },
        h('td', { class: 'wrap' }, h('a', { class: 'title', href: '#/tasks/' + enc(r.t.task_id) + '?tab=verify', text: r.t.request.intent }), h('small', { class: 'ev-sub' }, avatar(r.t.request.service), r.t.request.service)),
        h('td', { class: 'mono ev-exp', title: '修正前は期待した終了コードで失敗し、修正後は0で終了すること' }, r.d ? (r.d.request.expected_failure_exit != null ? r.d.request.expected_failure_exit : '≠0') + ' → 0' : ''),
        h('td', null, r.d ? res(r.rp, 'rp') : null), h('td', null, r.d ? res(r.vf, 'vf') : null), h('td', null, badge(r)),
        h('td', { class: 'num muted', text: r.d ? fmtMs(r.total) : '' }))))));
    return h('div', { class: 'ev' }, kpis, h('div', { class: 'ev-bar' }, fseg, h('span', { class: 'grow' }), h('small', { class: 'muted ev-note', text: '終了コードの比較です。acceptance・releaseの証跡ではありません。' })), table);
  }
  // Board: three lanes by what the Task needs from you, cards that unfold to
  // the phases, a six-arc ring per card; a card that changes lane glides to its
  // new place (FLIP).
  const LANES = [
    { id: 'needs', label: '判断が必要', groups: ['review', 'attention'], tone: 'amber' },
    { id: 'active', label: '進行中', groups: ['queued', 'running'], tone: 'blue' },
    { id: 'ended', label: '終了', groups: ['done'], tone: 'green' },
  ];
  const BCARDS = new Map();
  function phaseRing(t, size = 20) {
    const d = peekOf(t);
    const phases = d ? phasesOf(d, analyze(d)).filter(p => p.id !== 'extra') : PHASES.map(p => ({ id: p.id, status: 'pending' }));
    const svg = document.createElementNS(SVG, 'svg');
    svg.setAttribute('viewBox', '0 0 20 20'); svg.setAttribute('width', size); svg.setAttribute('height', size); svg.setAttribute('class', 'pring'); svg.setAttribute('aria-hidden', 'true');
    const n = phases.length, gap = 16, span = 360 / n - gap, R = 8;
    phases.forEach((p, i) => {
      const a0 = (i * 360 / n + gap / 2 - 90) * Math.PI / 180, a1 = a0 + span * Math.PI / 180;
      const path = document.createElementNS(SVG, 'path');
      path.setAttribute('d', `M${10 + R * Math.cos(a0)} ${10 + R * Math.sin(a0)} A${R} ${R} 0 0 1 ${10 + R * Math.cos(a1)} ${10 + R * Math.sin(a1)}`);
      path.setAttribute('class', 'pring-seg ' + p.status);
      svg.append(path);
    });
    return svg;
  }
  function stateGlyph(t) {
    const g = groupOf(t), svg = document.createElementNS(SVG, 'svg');
    svg.setAttribute('viewBox', '0 0 12 12'); svg.setAttribute('width', 12); svg.setAttribute('height', 12); svg.setAttribute('aria-hidden', 'true');
    const kind = t.state === 'failed' || t.state === 'quarantined' ? 'failed' : g === 'running' ? 'running' : g === 'done' ? 'done' : g === 'queued' ? 'queued' : 'waiting';
    svg.setAttribute('class', 'aic-sicon ' + kind);
    const el = (tag, attrs) => { const e = document.createElementNS(SVG, tag); for (const k in attrs) e.setAttribute(k, attrs[k]); svg.append(e); };
    if (kind === 'waiting') el('path', { d: 'M6 1.6 11 10.4H1z', class: 'f' });
    else if (kind === 'failed') { el('circle', { cx: 6, cy: 6, r: 4.8, class: 'f' }); el('path', { d: 'M6 3.6v3M6 8.3v.1', class: 'w' }); }
    else if (kind === 'running') { el('circle', { cx: 6, cy: 6, r: 4.6, class: 'tr' }); el('path', { d: 'M6 1.4a4.6 4.6 0 0 1 4.6 4.6', class: 'arc' }); }
    else if (kind === 'queued') el('circle', { cx: 6, cy: 6, r: 4.2, class: 'q' });
    else el('circle', { cx: 6, cy: 6, r: 3.4, class: 'f' });
    return svg;
  }
  function boardCard(t) {
    let c = BCARDS.get(t.task_id);
    if (!c) {
      const main = h('button', { type: 'button', class: 'aic-main', 'aria-expanded': 'false' });
      const fold = h('div', { class: 'aic-fold', inert: '' }, h('div', { class: 'aic-clip' }));
      const li = h('li', { class: 'aic-card', data: { id: t.task_id } }, main, fold);
      main.addEventListener('click', () => {
        const open = li.toggleAttribute('data-open');
        main.setAttribute('aria-expanded', open ? 'true' : 'false');
        if (open) fold.removeAttribute('inert'); else fold.setAttribute('inert', '');
        S.ui.boardOpen = S.ui.boardOpen || new Set();
        if (open) S.ui.boardOpen.add(t.task_id); else S.ui.boardOpen.delete(t.task_id);
      });
      c = { li, main, fold, key: '' };
      BCARDS.set(t.task_id, c);
      if (S.ui.boardOpen && S.ui.boardOpen.has(t.task_id)) { li.setAttribute('data-open', ''); main.setAttribute('aria-expanded', 'true'); fold.removeAttribute('inert'); }
    }
    const d = peekOf(t);
    const key = JSON.stringify([t.state, t.sequence, t.cancel_requested, d && d.sequence, connected()]);
    if (c.key !== key) {
      const changed = c.key && JSON.parse(c.key)[0] !== t.state;
      c.key = key;
      const g = groupOf(t), st = stateOf(t);
      c.li.dataset.status = g;
      const live = g === 'running' && !TERMINAL.has(t.state);
      c.main.replaceChildren(
        h('span', { class: 'aic-title-row' }, h('span', { class: 'aic-ring' }, phaseRing(t)), h('span', { class: 'aic-title', text: t.request.intent })),
        h('span', { class: 'aic-desc', text: st.desc }),
        h('span', { class: 'aic-foot' },
          h('span', { class: 'aic-state' }, h('span', { class: 'aic-sicon-wrap' + (changed ? ' pop' : '') }, stateGlyph(t)), h('span', { class: 'aic-word', text: t.cancel_requested && !TERMINAL.has(t.state) ? '停止要求中' : st.label }), live ? h('span', { class: 'aic-time' }, '· ', liveTime(runSince('card:' + t.task_id, true))) : null),
          h('span', { class: 'aic-meta' }, h('span', { title: '記録されたevent数' }, icon('activity', 12), String(t.sequence)), h('span', { title: 'source commit ' + t.request.source.commit }, icon('git', 12), shortSha(t.request.source.commit).slice(0, 7)))));
      const phases = d ? phasesOf(d, analyze(d)).filter(p => p.id !== 'extra') : null;
      const link = '#/tasks/' + enc(t.task_id);
      const acts = g === 'review' ? [btn('承認', { size: 'sm', disabled: !approvalReady(t), title: approvalTitle(t), on: () => approveTask(t) }), btn('差分を確認', { size: 'sm', variant: 'primary', href: link + '?tab=diff' })]
        : g === 'attention' ? [btn('ログ', { size: 'sm', href: link + '?tab=logs' }), btn('証跡を確認', { size: 'sm', variant: 'primary', href: link + '?tab=evidence' })]
        : [btn('開く', { size: 'sm', variant: 'primary', href: link })];
      c.fold.firstChild.replaceChildren(h('div', { class: 'aic-more' },
        h('div', { class: 'aic-agent' }, avatar(t.request.service), t.request.service + ' · host-sandbox · 記録 ' + t.sequence),
        phases ? h('ol', { class: 'aic-steps' }, phases.map(p => h('li', { data: { status: p.status } }, h('span', { text: p.label }), h('span', { class: 'aic-st-t', text: p.timed ? fmtMs(p.ms) : STATUS_TEXT[p.status] })))) : skeleton(3, 'sk-line'),
        h('div', { class: 'aic-actions' }, acts)));
    }
    return c.li;
  }
  function taskBoard(list, fl) {
    const before = new Map();
    for (const [id, c] of BCARDS) if (c.li.isConnected) before.set(id, c.li.getBoundingClientRect());
    const lanes = fl.groups ? LANES.filter(l => l.groups.some(g => fl.groups.includes(g))) : LANES;
    const board = h('div', { class: 'aic-lanes', data: { n: String(lanes.length) } }, lanes.map(l => {
      const items = list.filter(t => l.groups.includes(groupOf(t)));
      return h('section', { class: 'aic-lane', 'aria-label': l.label + ' ' + items.length + '件' },
        h('header', { class: 'aic-lane-head' }, icon('spark', 14, 'aic-lane-spark ' + l.tone), h('span', { class: 'aic-lane-name', text: l.label }), h('span', { class: 'aic-count num', text: String(items.length) })),
        items.length ? h('ul', { class: 'aic-cards', data: { scrollKey: 'lane:' + l.id } }, items.slice(0, 40).map(boardCard), items.length > 40 ? h('li', { class: 'aic-more' }, h('a', { href: '#/tasks', on: { click: e => { e.preventDefault(); S.prefs.taskView = 'list'; savePrefs(); route(); } } }, '他 ' + (items.length - 40) + ' 件をリストで見る')) : null) : h('div', { class: 'aic-empty', text: 'なし' }));
    }));
    if (before.size && !reduced()) afterRender(() => {
      for (const [id, r0] of before) {
        const c = BCARDS.get(id);
        if (!c || !c.li.isConnected) continue;
        const r1 = c.li.getBoundingClientRect();
        const dx = r0.left - r1.left, dy = r0.top - r1.top;
        if (Math.abs(dx) < 1 && Math.abs(dy) < 1) continue;
        c.li.style.setProperty('z-index', '2');
        const a = c.li.animate({ transform: [`translate(${dx}px, ${dy}px)`, 'none'] }, { duration: 560, easing: 'cubic-bezier(.32,.72,.24,1)' });
        a.onfinish = a.oncancel = () => c.li.style.removeProperty('z-index');
      }
    });
    return board;
  }
  // List: sortable headers, row selection with a bulk bar, an active cell /
  // range that copies as TSV. Records are never edited here.
  function taskTable(list) {
    const ui = S.ui.dt = S.ui.dt || { sort: null, dir: 1, sel: new Set(), cell: null, anchor: null };
    const stale = !connected();
    const COLS = [
      { id: 'intent', label: '依頼内容', icon: 'file', get: t => t.request.intent },
      { id: 'service', label: 'service', icon: 'box', get: t => t.request.service },
      { id: 'state', label: '状態', icon: 'activity', get: t => stateOf(t).label },
      { id: 'commit', label: 'source', icon: 'git', get: t => t.request.source.commit },
      { id: 'seq', label: '記録', icon: 'hash', get: t => t.sequence, num: true },
      { id: 'id', label: 'Task ID', icon: 'key', get: t => t.task_id },
    ];
    const rows = [...list];
    if (ui.sort) { const c = COLS.find(x => x.id === ui.sort); rows.sort((x, y) => { const a = c.get(x), b2 = c.get(y); return (c.num ? a - b2 : String(a).localeCompare(String(b2), 'ja')) * ui.dir; }); }
    ui.sel = new Set([...ui.sel].filter(id => rows.some(t => t.task_id === id)));
    const all = rows.length && rows.every(t => ui.sel.has(t.task_id)), some = !all && rows.some(t => ui.sel.has(t.task_id));
    const check = (on, mixed, label, fn) => h('button', { type: 'button', class: 'dt-check', role: 'checkbox', 'aria-checked': mixed ? 'mixed' : on ? 'true' : 'false', 'aria-label': label, on: { click: e => { e.stopPropagation(); fn(); } } }, (() => { const sv = icon(mixed ? 'list' : 'check', 12); return sv; })());
    const rerender = () => current();
    const head = h('tr', null, h('th', { class: 'dt-selcol' }, check(all, some, 'すべて選択', () => { if (all) ui.sel.clear(); else rows.forEach(t => ui.sel.add(t.task_id)); rerender(); })),
      COLS.map((c, ci) => h('th', { scope: 'col', 'aria-sort': ui.sort === c.id ? (ui.dir > 0 ? 'ascending' : 'descending') : null, data: ui.cell && ui.cell[1] === ci ? { colActive: '' } : {} },
        h('button', { type: 'button', class: 'dt-th' + (ui.sort === c.id ? ' sorted' : ''), on: { click: () => { if (ui.sort === c.id) ui.dir = -ui.dir; else { ui.sort = c.id; ui.dir = 1; } rerender(); } } }, icon(c.icon, 14, 'dt-ci'), h('span', { text: c.label }), icon('chevD', 12, 'dt-sort' + (ui.sort === c.id && ui.dir > 0 ? ' asc' : ''))))));
    const inRange = (r, ci) => { if (!ui.cell) return false; const a = ui.anchor || ui.cell; return r >= Math.min(a[0], ui.cell[0]) && r <= Math.max(a[0], ui.cell[0]) && ci >= Math.min(a[1], ui.cell[1]) && ci <= Math.max(a[1], ui.cell[1]); };
    const body = rows.map((t, ri) => {
      const cells = COLS.map((c, ci) => {
        const content = c.id === 'intent' ? h('span', { class: 'dt-name' }, avatar(t.request.service), h('a', { href: '#/tasks/' + enc(t.task_id), text: t.request.intent, on: { click: e => e.stopPropagation() } }))
          : c.id === 'service' ? h('span', { class: 'dt-tag', style: { '--h': String(hue(t.request.service)) }, text: t.request.service })
          : c.id === 'state' ? pill(t, stale)
          : c.id === 'commit' ? h('span', { class: 'mono dt-mono', title: t.request.source.commit, text: shortSha(t.request.source.commit) })
          : c.id === 'seq' ? h('span', { class: 'num', text: String(t.sequence) })
          : h('span', { class: 'mono dt-mono', title: t.task_id, text: shortId(t.task_id) });
        const td = h('td', { class: (c.id === 'intent' ? 'wrap ' : '') + (c.num ? 'r' : ''), data: Object.assign({}, ui.cell && ui.cell[0] === ri && ui.cell[1] === ci ? { active: '' } : {}, inRange(ri, ci) && ui.anchor ? { range: '' } : {}) }, content);
        td.addEventListener('mousedown', e => { if (e.target.closest('a,button')) return; if (e.shiftKey && ui.cell) { ui.anchor = ui.anchor || ui.cell; ui.cell = [ri, ci]; } else { ui.cell = [ri, ci]; ui.anchor = null; } rerender(); requestAnimationFrame(() => { const g = document.querySelector('.dt-grid'); if (g) g.focus({ preventScroll: true }); }); });
        return td;
      });
      return h('tr', { class: ui.sel.has(t.task_id) ? 'sel' : null, on: { dblclick: e => { if (!e.target.closest('a,button')) go('#/tasks/' + enc(t.task_id)); } } },
        h('td', { class: 'dt-selcol' }, check(ui.sel.has(t.task_id), false, t.request.intent + ' を選択', () => { if (ui.sel.has(t.task_id)) ui.sel.delete(t.task_id); else ui.sel.add(t.task_id); rerender(); })), cells);
    });
    const grid = h('div', { class: 'dt-grid', tabindex: '0', role: 'grid', 'aria-label': 'Task一覧', data: { scrollKey: 'task-grid' } }, h('table', { class: 'dt-table' }, h('thead', null, head), h('tbody', null, body)));
    grid.addEventListener('keydown', e => {
      if (!ui.cell) return;
      const mv = { ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1] }[e.key];
      if (mv) { e.preventDefault(); const nc = [Math.max(0, Math.min(rows.length - 1, ui.cell[0] + mv[0])), Math.max(0, Math.min(COLS.length - 1, ui.cell[1] + mv[1]))]; if (e.shiftKey) ui.anchor = ui.anchor || ui.cell; else ui.anchor = null; ui.cell = nc; rerender(); requestAnimationFrame(() => { const g = document.querySelector('.dt-grid'); if (g) g.focus({ preventScroll: true }); }); }
      else if ((e.metaKey || e.ctrlKey) && e.key === 'c') {
        e.preventDefault();
        const a = ui.anchor || ui.cell, r0 = Math.min(a[0], ui.cell[0]), r1 = Math.max(a[0], ui.cell[0]), c0 = Math.min(a[1], ui.cell[1]), c1 = Math.max(a[1], ui.cell[1]);
        const tsv = rows.slice(r0, r1 + 1).map(t => COLS.slice(c0, c1 + 1).map(c => String(c.get(t))).join('\t')).join('\n');
        copy(tsv, ((r1 - r0 + 1) * (c1 - c0 + 1)) + ' 個の値');
      } else if (e.key === 'Enter') { e.preventDefault(); go('#/tasks/' + enc(rows[ui.cell[0]].task_id)); }
      else if (e.key === 'Escape') { ui.cell = null; ui.anchor = null; rerender(); }
    });
    const nSel = ui.sel.size;
    const addr = ui.cell ? (ui.anchor ? ((Math.abs(ui.anchor[0] - ui.cell[0]) + 1) * (Math.abs(ui.anchor[1] - ui.cell[1]) + 1)) + ' 個の値 · ⌘Cでコピー' : String.fromCharCode(65 + ui.cell[1]) + (ui.cell[0] + 1) + ' · ⌘Cでコピー') : 'セルを選ぶとコピーできます。記録は編集できません';
    const foot = h('div', { class: 'dt-foot' },
      nSel ? h('span', { class: 'dt-bulk' }, h('b', { text: nSel + ' 件を選択' }), h('button', { type: 'button', class: 'dt-btn', on: { click: () => copy(rows.filter(t => ui.sel.has(t.task_id)).map(t => t.task_id).join('\n'), 'Task ID ' + nSel + ' 件') } }, icon('copy', 14), 'IDをコピー'), h('button', { type: 'button', class: 'dt-btn', on: { click: () => { ui.sel.clear(); rerender(); } } }, icon('x', 14), '選択を解除'))
        : h('span', { class: 'dt-count', text: rows.length + ' 件' }),
      h('span', { class: 'grow' }), h('span', { class: 'dt-summary', text: addr }));
    return h('div', { class: 'dt' }, grid, foot);
  }


  // ---- task workspace (S05/S06/S08/S09/S10/S14)
  const TABS = [
    { id: 'resident', label: '外部AI' }, { id: 'handover', label: '交代' }, { id: 'unknown', label: '結果不明' },
    { id: 'summary', label: '概要' }, { id: 'progress', label: '経過' }, { id: 'verify', label: '検証' }, { id: 'diff', label: '差分' },
    { id: 'logs', label: 'ログ' }, { id: 'evidence', label: '証跡' }, { id: 'request', label: '依頼内容' },
  ];
  VIEWS.task = () => {
    const id = S.route.params.id;
    let tab = TABS.some(t => t.id === S.route.query.get('tab')) ? S.route.query.get('tab') : 'summary';
    // An external resident Task opens on its own tab unless one was asked for.
    let autoTab = !S.route.query.get('tab');
    const pillSlot = h('span', { style: { display: 'inline-flex', 'margin-left': '4px' } });
    const titleCrumb = h('b', { 'aria-current': 'page', text: '読込み中…' });
    const stopBtn = btn('停止', { icon: 'stop', variant: 'danger', title: 'Taskを停止' });
    stopBtn.addEventListener('click', () => askStop());
    const moreBtn = h('button', { class: 'icon-btn', type: 'button', 'aria-label': 'その他の操作', title: 'その他の操作', 'aria-haspopup': 'menu', on: { click: e => openMenu(e.currentTarget, [
      { label: '証拠JSONを開く', icon: 'external', href: '/evidence/' + enc(id), target: '_blank' },
      { label: 'Task IDをコピー', icon: 'copy', on: () => copy(id, 'Task ID') },
      { label: 'source commitをコピー', icon: 'git', on: () => S.detail && copy(S.detail.request.source.commit, 'source commit') },
      { label: 'リンクをコピー', icon: 'copy', on: () => copy(location.href, 'リンク') },
      '-',
      { label: '記録を再取得', icon: 'refresh', on: () => { S.artsErr = 'refresh'; sync(); } },
    ]) } }, icon('more', 16));
    const f = frame([{ label: 'Task', icon: 'tasks', href: '#/tasks' }, { node: titleCrumb }], [freshEl(), stopBtn, moreBtn]);
    f.crumbsEl.append(pillSlot);
    const col = h('div', { class: 'col task-col' });
    const heroEl = h('div');
    const hero = { note: h('div'), head: h('div'), band: h('div'), more: h('div') };
    const railEl = h('div');
    const team = collaborationBand(id);
    const panel = h('div', { role: 'tabpanel', tabindex: '0', id: 'tabpanel' });
    const tabSeg = segmented({ label: 'Taskの詳細', variant: 'underline', size: 'md', tabs: true, idPrefix: 'tab-', controls: 'tabpanel', value: tab, options: TABS, onChange: id => selectTab(id) });
    const tabsEl = h('div', { class: 'tabs' }, tabSeg);
    col.append(heroEl, railEl, team.el, tabsEl, panel);
    f.scroll.classList.add('task-host');
    f.scroll.append(col);
    function selectTab(next, artName) {
      tab = next;
      if (artName) S.ui.artSel[id + ':' + next] = artName;
      history.replaceState(null, '', '#/tasks/' + enc(id) + (tab === 'summary' ? '' : '?tab=' + tab));
      S.route.query = new URLSearchParams(tab === 'summary' ? '' : 'tab=' + tab);
      tabSeg.seg.set(tab);
      panel.setAttribute('aria-labelledby', 'tab-' + tab);
      crossfade(panel, () => { panel._k = null; update(); });
    }
    function askStop() {
      const t = S.detail;
      if (!t) return;
      confirmDialog({
        title: 'このTaskを停止しますか？', destructive: true, confirm: '停止を要求',
        text: '実行中の工程へ停止を要求します。停止と回収が記録されるまで「停止要求中」と表示します。適用済みの作用は取り消されません。',
        target: t.request.intent, sub: 'Task ID ' + t.task_id,
        onConfirm: async () => {
          stopBtn.disabled = true;
          try { await TaskApi.cancel(t.task_id); toast('停止を要求しました'); S.artsErr = 'refresh'; await sync(); }
          catch (e) { toast('停止要求を確認できません: ' + e.message, 'error'); update(); }
        },
      });
    }
    panel.setAttribute('aria-labelledby', 'tab-' + tab);
    return () => {
      const t = S.detail && S.detail.task_id === id ? S.detail : null;
      const stale = !connected();
      const evidenceBad = !!S.artsErr && S.artsErr !== 'refresh';
      const record = S.detail && S.detail.task_id === id ? S.detailIntegrity : null;
      const recordBad = !!record && record.status === 'unverifiable';
      const hold = t && S.detailHold;
      const warning = t && !hold && S.detailWarning;
      fillBanners(f.banners, recordBad
        ? () => h('div', { class: 'banner error', role: 'alert' }, icon('shield', 15), h('span', null, h('b', { text: 'このTaskの現在の記録を検証できません（' + record.error + '）。' }), ' 表示は最後に確認できた記録（記録 ' + record.last_verified_sequence + '）です。現在の状態・成果物が検証済みであることは示しません。'))
        : evidenceBad ? () => h('div', { class: 'banner error', role: 'alert' }, icon('shield', 15), h('span', null, h('b', { text: '保存済みの成果物を検証できません（' + S.artsErr + '）。' }), ' 表示している要約は最後に確認できた記録です。現在の成果物が検証済みであることは示しません。'))
        : hold ? () => holdBanner(t, hold) : warning ? () => presenceWarningBanner(warning) : null,
        recordBad ? 'record:' + record.error + ':' + record.last_verified_sequence : evidenceBad ? 'arts:' + S.artsErr : hold ? 'hold:' + t.task_id + ':' + hold.reason : warning ? 'warn:' + t.task_id + ':' + warning.reason + ':' + warning.reflected : '');
      if (!t) {
        titleCrumb.textContent = S.detailErr ? 'Taskを表示できません' : '読込み中…';
        stopBtn.disabled = true;
        pillSlot.replaceChildren();
        fill(heroEl, 'nodetail:' + S.detailErr + ':' + S.conn.ok, () => S.detailErr
          ? emptyState({ ico: 'alert', title: S.detailErr === 'repository_scope_mismatch' ? 'このserverの対象外のTaskです' : 'Taskが見つかりません', text: 'Task ID ' + id + ' の記録をこのserverから取得できません（' + S.detailErr + '）。', acts: [btn('Task一覧へ', { icon: 'back', href: '#/tasks' })] })
          : S.conn.ok === false ? emptyState({ ico: 'plug', title: '接続を確認できません', text: 'serverからTaskの記録を取得できていません。接続が戻ると自動で再取得します。' })
          : h('div', { class: 'hero' }, skeleton(1, 'sk-line'), h('div', { class: 'sk', style: { height: '26px', width: '70%', margin: '12px 0 16px' } }), skeleton(2)));
        tabsEl.hidden = true;
        fill(railEl, 'none', () => []);
        team.update(null);
        fill(panel, 'none', () => []);
        renderAside('task-none:' + S.detailErr, () => [asideHead('判断が必要'), skeleton(3)]);
        return;
      }
      tabsEl.hidden = false;
      // The 外部AI tab exists for external resident Tasks only (#449).
      const resident = KagiroiView.isResidentTask(t);
      const residentTab = tabSeg.seg.button('resident');
      if (residentTab && residentTab.hidden !== !resident) { residentTab.hidden = !resident; tabSeg.seg.place(); }
      if (resident && autoTab && tab === 'summary') { autoTab = false; tab = 'resident'; tabSeg.seg.set('resident'); panel.setAttribute('aria-labelledby', 'tab-resident'); }
      const tabOf = id => tabSeg.seg.button(id);
      const open2 = { handover: resident && (tab === 'handover' || !!t.external.handoff || (t.external.residents || []).filter(r => r.role === 'writer' && r.state === 'active').length > 1), unknown: resident && (tab === 'unknown' || (t.external.blocked_by_unknown || []).length > 0) };
      for (const id of ['handover', 'unknown']) if (tabOf(id) && tabOf(id).hidden === open2[id]) { tabOf(id).hidden = !open2[id]; tabSeg.seg.place(); }
      if (!resident && ['resident', 'handover', 'unknown'].includes(tab)) { tab = 'summary'; tabSeg.seg.set('summary'); panel.setAttribute('aria-labelledby', 'tab-summary'); }
      const shortTitle = KagiroiView.titleOf(t.request.intent);
      setTitle(shortTitle);
      titleCrumb.textContent = shortTitle;
      titleCrumb.title = t.request.intent;
      const runStep = !resident && groupOf(t) === 'running' && !t.cancel_requested ? analyze(t).find(x => x.status === 'running') : null;
      const lastOnly = recordBad || evidenceBad;
      pillSlot.replaceChildren(lastOnly
        ? h('span', { class: 'pill orange stale', title: '現在の記録または成果物を検証できません。最後に確認できた記録の状態です。' }, icon('shield', 12), '最後に確認できた記録 · ' + stateOf(t).label)
        : runStep ? thinkingLoader(t.task_id, runStep.label) : pill(t, stale, 'head:' + t.task_id));
      const terminal = TERMINAL.has(t.state);
      const stopLabel = t.cancel_requested && !terminal ? '停止要求中' : '停止';
      if (stopBtn.textContent !== stopLabel) {
        const relabel = stopBtn.textContent && stopBtn.textContent !== stopLabel && !reduced();
        stopBtn.replaceChildren(t.cancel_requested && !terminal ? spinner(14) : icon('stop', 14), h('span', { text: stopLabel }));
        stopBtn.classList.toggle('relabel', !!relabel);
      }
      stopBtn.disabled = stale || t.cancel_requested || terminal;
      stopBtn.title = stale ? '接続を確認できないため停止できません' : t.cancel_requested ? '停止は要求済みです' : terminal ? '終了したTaskです' : 'Taskを停止';
      const steps = analyze(t);
      const arts = S.arts || [];
      tabSeg.seg.count('progress', resident ? KagiroiView.residentTimeline(t, null).length : t.events.length);
      tabSeg.seg.count('logs', arts.filter(a => /stdout|stderr|log/.test(a.name)).length || '');
      tabSeg.seg.count('evidence', arts.length || '');
      const diffName = reviewArtName(t);
      const hasDiff = !!diffName && arts.some(a => a.name === diffName);
      if (tabSeg._diff !== hasDiff) { tabSeg._diff = hasDiff; tabSeg.seg.extra('diff', hasDiff ? h('span', { class: 'dot violet', title: '検証後の差分あり' }) : null); }
      tabSeg.seg.place();
      const baseKey = [t.task_id, t.sequence, t.state, t.cancel_requested, stale, S.artsErr, recordBad, arts.map(a => a.sha256).join()].join('|');
      // The diff counts as seen once its text is on screen, not when its tab is picked.
      const reviewArt = diffName ? arts.find(a => a.name === diffName) : null;
      if (tab === 'diff' && reviewArt && S.texts.has(t.task_id + '/' + reviewArt.name + '/' + reviewArt.sha256)) { S.ui.diffSeen = S.ui.diffSeen || {}; S.ui.diffSeen[t.task_id] = true; }
      // The hero keeps one slot per part, so a new record redraws the figures
      // without replacing the now band's controls, and only this Task's own
      // storage wait (not every admission update) reaches the band.
      fill(heroEl, 'hero-slots|' + t.task_id, () => [hero.note, h('section', { class: 'hero now-hero', 'aria-label': 'Taskの現在地' }, hero.head, hero.band, hero.more)]);
      fill(hero.note, 'note|' + lastOnly + '|' + (recordBad ? record.last_verified_sequence : lastOnly ? t.sequence : ''), () => (lastOnly ? h('div', { class: 'last-confirmed', role: 'note' }, icon('shield', 13), h('span', { text: '最後に確認できた記録（記録 ' + (recordBad ? record.last_verified_sequence : t.sequence) + '）· 現在の成果物は検証できていません' })) : []));
      fill(hero.head, 'head|' + baseKey, () => heroHead(t, steps));
      const closeout = KagiroiView.closeoutOf(t, S.detailCloseout);
      fill(hero.more, 'more|' + [t.task_id, t.sequence, JSON.stringify(closeout)].join('|'), () => heroMore(t, closeout));
      const now = KagiroiView.nowOf(t, steps, { admission: S.admission, lastConfirmedOnly: lastConfirmedOnly(t), closeout, approvalAvailable: approvalAvailable() });
      const seen = !!(S.ui.diffSeen || {})[t.task_id];
      const bandKey = JSON.stringify([now.kind, now.title, now.text, now.actions, now.reflection ? now.reflection.commit : null, approvalReady(t), approvalTitle(t), stale, seen, now.kind === 'review' ? [approvalVerificationText(t, steps), (KagiroiView.modelOf(t) || {}).observed] : null]);
      // A control that had the focus keeps it when the band is redrawn.
      const focused = hero.band.contains(document.activeElement) ? document.activeElement.dataset.act : null;
      if (fill(hero.band, bandKey, () => nowBand(t, steps, now, { selectTab, askStop, stale, seen })) && focused) {
        const again = hero.band.querySelector('[data-act="' + focused + '"]:not([disabled])') || hero.band.querySelector('.now');
        if (again) again.focus({ preventScroll: true });
      }
      const phaseSel = S.ui.phaseSel[t.task_id] || 'all';
      team.update(KagiroiView.residentCollaboration(t));
      // A v4 Task runs no v2 phases: the hero shows its own facts instead.
      fill(railEl, 'rail|' + baseKey + '|' + phaseSel + '|' + resident, () => (resident ? [] : phaseRail(t, steps, phaseSel, next => { S.ui.phaseSel[t.task_id] = next; if (tab !== 'summary' && tab !== 'progress') selectTab('summary'); else update(); })));
      const airTab = ['resident', 'handover', 'unknown'].includes(tab) || (resident && tab === 'progress');
      fill(panel, tab + '|' + baseKey + '|' + (['diff', 'logs', 'verify', 'summary', 'evidence'].includes(tab) ? S.textsV : 0) + '|' + (airTab ? JSON.stringify([candKey(t), permits().living.concat(permits().ended).filter(p => p.taskId === t.task_id).map(permitKey), S.air.stops.size ? S.airV : 0, S.air.stopsV, S.conn.state, S.ui.recFilter, S.ui.recMore, S.ui.handTo]) : '') + '|' + phaseSel + '|' + (tab === 'evidence' ? JSON.stringify(S.ui.afd || null) : '') + '|' + ((S.ui.citeOpen || {})[t.task_id] || '') + '|' + JSON.stringify((S.ui.afcSel || {})[t.task_id] || ''), () => TAB_RENDER[tab](t, steps, arts, selectTab));
      asideTask(t, steps, arts, selectTab);
    };
  };
  // Keep the same disclosure and rows across polls. In particular, a new
  // message must not replace an older message the owner is selecting.
  function collaborationBand(taskId) {
    const roster = h('div', { class: 'coop-roster' });
    const feed = h('ol', { id: 'coop-feed', 'aria-label': '新しい記録から', 'aria-live': 'polite', 'aria-relevant': 'additions' });
    const empty = h('p', { class: 'muted', text: '発言や保存、検証の記録はまだありません。' });
    let current, all = false;
    const history = btn('', { variant: 'ghost', size: 'sm', on: () => { all = !all; render(); } });
    history.setAttribute('aria-controls', feed.id);
    const el = trackDetails(h('details', { class: 'coop details-plain', hidden: true },
      h('summary', null, icon('chevD', 14, 'chev'), 'AIの共同作業', h('span', { class: 'muted', text: '名前だけでは本人を確認できません' })),
      h('div', { class: 'coop-body' }, roster, empty, feed, history)), taskId + ':collaboration', true);
    function person(m) {
      return h('span', { class: 'coop-person' },
        h('span', { class: 'coop-no num', text: m.number }), h('bdi', null, marked(m.name)));
    }
    function row(e, by, to) {
      const message = e.kind === 'message';
      return h('li', { class: message ? 'coop-message' : 'coop-fact' },
        h('div', { class: 'coop-line' },
          h('span', { class: 'coop-source', text: message ? e.label : 'Kagiroiの記録' }),
          by ? person(by) : null, to ? ['→', person(to)] : null,
          message ? null : h('strong', { class: e.tone, text: e.label }),
          e.path ? h('code', null, marked(e.path)) : null,
          h('span', { class: 'coop-seq num', text: '記録 ' + e.sequence })),
        message ? h('p', { dir: 'auto' }, marked(e.text)) : null);
    }
    function render() {
      const { members, entries } = current;
      fill(roster, JSON.stringify(members), () => members.map(m => h('span', { class: 'coop-member' },
        person(m), h('span', { text: m.role }), h('span', { class: 'muted', text: m.source }))));
      empty.hidden = entries.length > 0;
      const visible = all ? entries : entries.slice(0, 3);
      const key = JSON.stringify([visible, members.map(m => m.name)]);
      fill(feed, key, () => {
        const previous = new Map([...feed.children].map(li => [li._key, li]));
        return visible.map(e => {
          const by = members[e.by - 1], to = members[e.to - 1];
          const k = JSON.stringify([e, by?.name, to?.name]);
          if (previous.has(k)) return previous.get(k);
          const li = row(e, by, to);
          li._key = k;
          return li;
        });
      });
      history.hidden = entries.length <= 3;
      history.setAttribute('aria-expanded', String(all));
      history.textContent = all ? '最新の3件に戻す' : '前の記録を表示（' + Math.max(0, entries.length - 3) + '件）';
    }
    return { el, update(model) {
      // Do not drop a selected row off the short list as new events arrive.
      if (current && model && model.entries.length > 3 && model.entries[0].sequence !== current.entries[0]?.sequence) {
        const selection = document.getSelection();
        if (selection && !selection.isCollapsed && feed.contains(selection.anchorNode)) all = true;
      }
      current = model;
      el.hidden = !model;
      if (model) render();
    } };
  }
  // The top of the Task page, in the order a person needs it: what was asked
  // (a short title) and how far it is (heroHead), where it stands and what to
  // do next (nowBand). Identifiers, the pinned model and the full request text
  // are one disclosure away (heroMore).
  // The verified diff of a Task: a v2 Task's review.diff, a v4 Task's the
  // one its current fix's verification recorded (vr-*-review.diff), if any.
  function reviewArtName(t) {
    if (!KagiroiView.isResidentTask(t)) return 'review.diff';
    const f = KagiroiView.residentFacts(t);
    return f && f.reviewDiff ? f.reviewDiff.name : null;
  }
  function heroHead(t, steps) {
    const intentText = String(t.request.intent || '');
    if (KagiroiView.isResidentTask(t)) {
      // A v4 Task runs no v2 steps: its candidate, its last execute and the
      // verification of its current fix instead (#449 diagnostic).
      const f = KagiroiView.residentFacts(t);
      const rfig = (key, label, x) => h('div', { class: 'hfig', title: x.text }, h('dt', { text: label }),
        h('dd', { class: x.st === 'ok' ? 'fig-ok' : x.st === 'bad' ? 'fig-bad' : '' }, swapText('rfig:' + t.task_id + ':' + key, x.value)));
      return h('div', { class: 'now-head' },
        h('h1', { title: intentText, dir: 'auto', text: KagiroiView.sentenceOf(intentText) }),
        h('dl', { class: 'hero-figs' }, rfig('cand', '候補', f.candidate), rfig('exec', 'AIのテスト', f.execute), rfig('verify', '検証', f.verification)));
    }
    const phases = phasesOf(t, steps).filter(p => p.id !== 'extra');
    const phasesDone = phases.filter(p => p.status === 'done').length;
    const repro = steps.find(s => s.id === 'reproduce'), ver = verificationOf(t, steps);
    const elapsed = steps.reduce((a, s) => a + (s.receipt && Number.isFinite(s.receipt.elapsed_ms) ? s.receipt.elapsed_ms : 0), 0);
    const fig = (label, s) => {
      if (!s) return h('div', { class: 'hfig' }, h('dt', { text: label }), h('dd', { text: '—' }));
      const map = { done: ['check', 'fig-ok', s.id === 'reproduce' ? '再現を確認' : '成立'], fail: ['x', 'fig-bad', '不成立'], running: [null, '', '実行中'], warn: ['alert', 'fig-bad', '要確認'], stopped: ['stop', '', '停止'], pending: [null, '', '未実行'] };
      const [ic, cls, text] = map[s.status];
      const ch = delta('fig:' + t.task_id + ':' + s.id, s.status);
      return h('div', { class: 'hfig' }, h('dt', { text: label }), h('dd', { class: cls + (ch ? ' changed' : '') }, s.status === 'running' ? h('span', { style: { color: 'var(--blue)' } }, spinner(14)) : ic ? icon(ic, 14) : null, swapText('figt:' + t.task_id + ':' + s.id, text)));
    };
    const intent = String(t.request.intent || '');
    return h('div', { class: 'now-head' },
      h('h1', { title: intent, dir: 'auto', text: KagiroiView.sentenceOf(intent) }),
      h('dl', { class: 'hero-figs' },
        h('div', { class: 'hfig', title: phases.map(p => p.label + '：' + STATUS_TEXT[p.status]).join('\n') }, h('dt', { text: '進み具合' }), h('dd', null, swapText('figdone:' + t.task_id, phasesDone + ' / ' + phases.length), h('small', { text: '段階' }))),
        isAgentTask(t) ? null : fig('修正前', repro), fig(isAgentTask(t) ? '検証' : '修正後', ver),
        h('div', { class: 'hfig', title: '記録された工程時間の合計です。実時刻ではありません' }, h('dt', { text: '工程時間' }), h('dd', null, swapText('figms:' + t.task_id, fmtMs(elapsed))))));
  }
  function heroMore(t, c) {
    const intent = String(t.request.intent || '');
    const whole = KagiroiView.sentenceOf(intent) === intent.trim();
    const meta = [];
    const add = (label, node) => { meta.push(h('dt', { text: label }), h('dd', null, node)); };
    add('service', h('span', { text: t.request.service }));
    add('基点commit', h('span', { class: 'mono', text: t.request.source.commit }));
    add('実行場所', h('span', { text: 'host-sandbox · ローカル診断' }));
    add('記録', h('span', { class: 'num', text: t.sequence + ' 件のevent' }));
    const m = KagiroiView.modelOf(t);
    if (m.text) add('モデル', h('span', { title: 'この依頼に固定したモデルと思考量' }, h('span', { class: 'mono', text: m.text }), h('span', { class: 'muted', text: '（依頼で固定' + (m.cli_version ? ' · ' + m.product + ' ' + m.cli_version : '') + (m.observed ? ' · ' + m.observed : '') + '）' })));
    if (c) add('作業領域', h('span', { class: 'hero-closeout' + (c.held ? ' held' : ''), title: c.title }, icon(c.held ? 'alert' : 'check', 12), c.text));
    add('Task ID', h('span', { class: 'mono', text: t.task_id }));
    const more = trackDetails(h('details', { class: 'now-more' }), t.task_id + ':nowmore', false);
    more.append(h('summary', null, icon('chevD', 14, 'chev'), whole ? '記録の詳細' : '依頼の全文と記録の詳細'),
      whole ? null : h('p', { class: 'now-intent', dir: 'auto', text: intent }),
      h('dl', { class: 'now-meta' }, meta));
    return more;
  }
  // Where the Task stands and what to do next. The record decides the case
  // (task_view.js nowOf); this maps its action ids to the page's controls. A
  // control that cannot be used is shown disabled with its reason.
  const NOW_ICON = { review: 'eye', reflected: 'check', completed: 'check', failed: 'x', quarantined: 'alert', unverifiable: 'shield', stopping: 'stop', cancelled: 'stop', rolled_back: 'undo', waiting_storage: 'clock', queued: 'clock', applying: 'branch', unknown: 'info' };
  function nowBand(t, steps, now, o) {
    const { selectTab, askStop, stale, seen } = o;
    const mk = (id, label, props) => { const b = btn(label, props); b.dataset.act = id; return b; };
    const ACT = {
      diff: primary => mk('diff', '差分を確認', { icon: 'diff', variant: primary ? 'primary' : null, on: () => selectTab('diff') }),
      approve: primary => mk('approve', '承認…', { icon: 'shield', variant: primary ? 'primary' : null, disabled: !approvalReady(t), title: approvalTitle(t), on: () => approveTask(t) }),
      progress: primary => mk('progress', '経過を見る', { icon: 'activity', variant: primary ? 'primary' : null, on: () => selectTab('progress') }),
      logs: primary => mk('logs', 'ログを確認', { icon: 'log', variant: primary ? 'primary' : null, on: () => selectTab('logs') }),
      evidence: primary => mk('evidence', '証跡を確認', { icon: 'shield', variant: primary ? 'primary' : null, on: () => selectTab('evidence') }),
      stop: () => mk('stop', '停止', { icon: 'stop', variant: 'danger', disabled: stale, title: stale ? '接続を確認できないため停止できません' : 'このTaskの実行へ停止を要求します', on: () => askStop() }),
      rollback: () => mk('rollback', '取り消し手順をコピー', { icon: 'copy', disabled: !(now.reflection && now.reflection.rollback), title: now.reflection && now.reflection.rollback ? '' : '記録に取り消し手順がありません', on: () => copy(now.reflection.rollback, '取り消し手順') }),
      refresh: primary => mk('refresh', '記録を再取得', { icon: 'refresh', variant: primary ? 'primary' : null, on: () => { S.artsErr = 'refresh'; sync(); } }),
    };
    // The decision reads the diff first: reviewing is the primary action until
    // the diff text has been on screen for this Task in this tab.
    const order = now.kind === 'review' && seen && now.actions.includes('approve') ? ['approve', 'diff'] : now.actions;
    const facts = [];
    if (now.kind === 'review') {
      const m = KagiroiView.modelOf(t);
      facts.push(h('dt', { text: '検証' }), h('dd', { text: approvalVerificationText(t, steps) }));
      if (m.text) facts.push(h('dt', { text: 'モデル' }), h('dd', null, h('span', { class: 'mono', text: m.text }), h('span', { class: 'muted', text: '（依頼で固定）' }), m.observed ? h('span', { class: 'apc-observed' + (m.comparison === 'match' ? ' ok' : ' warn'), text: m.observed }) : null));
      if (now.actions.includes('approve')) facts.push(h('dt', { text: '反映先' }), h('dd', { text: '新しいbranch（承認時に名前を決めます。作業ツリーと既存のbranchは変更しません）' }));
    } else if (now.kind === 'reflected') {
      const r = now.reflection;
      facts.push(h('dt', { text: 'branch' }), h('dd', { class: 'mono', text: String(r.target_ref || '記録なし') }),
        h('dt', { text: 'commit' }), h('dd', { class: 'mono', text: String(r.commit || '記録なし') }),
        h('dt', { text: '基点' }), h('dd', { class: 'mono', text: String(r.parent || '記録なし') }),
        h('dt', { text: '取り消し' }), h('dd', null, r.rollback ? [h('code', { class: 'now-cmd', text: String(r.rollback) }), h('span', { class: 'muted', text: ' 作成したbranchを削除するだけで、他の履歴は変わりません。' })] : h('span', { class: 'muted', text: '記録に取り消し手順がありません。' })));
    }
    const factsEl = !facts.length ? null : now.kind === 'reflected'
      ? (() => { const d = trackDetails(h('details', { class: 'now-detail' }), t.task_id + ':nowfacts', false); d.append(h('summary', null, icon('chevD', 14, 'chev'), 'branch・commit・取り消し手順'), h('dl', { class: 'now-facts' }, facts)); return d; })()
      : h('dl', { class: 'now-facts' }, facts);
    // While the connection is lost the band shows the last record as such: no
    // spinner and no running clock that would read as progress.
    const moving = !stale && ['running', 'applying', 'stopping', 'closing'].includes(now.kind);
    const lead = h('span', { class: 'now-ico ' + (stale ? 'plain' : now.tone || 'plain') }, moving ? spinner(15) : icon(stale ? 'plug' : NOW_ICON[now.kind] || (now.kind === 'running' || now.kind === 'applying' ? 'activity' : 'info'), 15));
    const band = h('div', { class: 'now ' + (stale ? 'plain stale' : now.tone || 'plain'), role: 'group', 'aria-label': 'いまの状況と次の操作', data: { kind: now.kind }, tabindex: '-1' },
      lead,
      h('div', { class: 'now-body' },
        h('b', { class: 'now-title' }, now.title, moving && now.kind === 'running' ? h('span', { class: 'now-time', 'aria-hidden': 'true' }, liveTime(runSince('task:' + t.task_id, true))) : null),
        h('p', { class: 'now-text', text: now.text }),
        stale ? h('p', { class: 'now-stale', role: 'note' }, icon('alert', 13), '接続を確認できません。これは最後に取得した記録で、現在の状態ではありません。') : null,
        factsEl,
        // Announced once per change of case or step; the running clock is not part of it.
        h('span', { class: 'sr', role: 'status', text: now.title + '。' + now.text })),
      h('div', { class: 'now-actions' }, order.map((id, i) => (ACT[id] ? ACT[id](i === 0) : null))));
    if (now.kind === 'review') {
      band.addEventListener('keydown', e => {
        if (/^(INPUT|TEXTAREA|SELECT)$/.test((e.target || {}).tagName || '')) return;
        if ((e.key === 'd' || e.key === 'D') && !e.metaKey && !e.ctrlKey && !e.altKey) { e.preventDefault(); selectTab('diff'); }
        else if (e.key === 'Enter' && (e.metaKey || e.ctrlKey) && approvalReady(t)) { e.preventDefault(); approveTask(t); }
      });
    }
    return band;
  }
  // Phases as checkpoints on one line, with a time strip of every recorded step.
  // Selecting a checkpoint focuses the map and the time breakdown on that phase.
  function phaseRail(t, steps, sel, onSelect) {
    const phases = phasesOf(t, steps).filter(p => p.id !== 'extra');
    const ms = s => (s.receipt && Number.isFinite(s.receipt.elapsed_ms) ? s.receipt.elapsed_ms : 0);
    const total = steps.reduce((a, s) => a + ms(s), 0);
    const lastDone = phases.reduce((a, p, i) => (p.status === 'done' ? i : a), -1);
    const runIdx = phases.findIndex(p => p.status === 'running');
    const frac = phases.length > 1 ? Math.max(0, lastDone) / (phases.length - 1) : 0;
    const prevFrac = delta('railfill:' + t.task_id, frac);
    const fillEl = h('span', { class: 'rail-fill', style: { width: (frac * 100) + '%' } });
    if (prevFrac && !reduced()) afterRender(() => fillEl.animate({ width: [(prevFrac.old * 100) + '%', (frac * 100) + '%'] }, { duration: 700, easing: 'cubic-bezier(.32,.72,.24,1)' }));
    const runSeg = runIdx > 0 && phases.length > 1 ? h('span', { class: 'rail-run', style: { left: ((runIdx - 1) / (phases.length - 1) * 100) + '%', width: (100 / (phases.length - 1)) + '%' } }) : null;
    const nodes = phases.map(p => {
      const ch = !!delta('railph:' + t.task_id + ':' + p.id, p.status);
      const b = h('button', { class: 'rail-node is-' + p.status + (ch ? ' changed' : ''), type: 'button', 'aria-pressed': sel === p.id ? 'true' : 'false', title: p.detail },
        stepCircle(p, ch),
        h('span', { class: 'rail-name', text: p.label }),
        h('span', { class: 'rail-sub' }, p.status === 'running' && !TERMINAL.has(t.state) ? liveTime(runSince('ph:' + t.task_id + ':' + p.id, true)) : p.timed ? fmtMs(p.ms) : STATUS_TEXT[p.status]));
      b.addEventListener('click', () => onSelect(sel === p.id ? 'all' : p.id));
      return b;
    });
    const phaseOfStep = new Map(); PHASES.forEach((p, i) => p.steps.forEach(id => phaseOfStep.set(id, i)));
    const strip = h('div', { class: 'tstrip', role: 'img', 'aria-label': '工程ごとの所要の内訳（記録された工程時間を順に連結）' }, steps.map(s => {
      const w = total ? ms(s) / total * 100 : 0;
      const pi = phaseOfStep.get(s.id);
      const dim = sel !== 'all' && PHASES[pi] && PHASES[pi].id !== sel;
      return h('span', { class: 'tseg ' + s.status + (dim ? ' dim' : '') + ((pi || 0) % 2 ? ' alt' : ''), style: { 'flex-grow': String(s.status === 'running' ? Math.max(4, w) : w), 'min-width': s.status === 'pending' ? '0px' : '3px' }, title: s.label + ' · ' + (ms(s) ? fmtMs(ms(s)) : STATUS_TEXT[s.status]) });
    }));
    return h('section', { class: 'rail', 'aria-label': '段階' },
      h('div', { class: 'rail-track' }, h('span', { class: 'rail-line' }, fillEl, runSeg), nodes),
      h('div', { class: 'rail-foot' }, h('span', { class: 'rail-cap' }, sel === 'all' ? 'すべての段階' : '段階で絞り込み中 · もう一度押すと全体'), strip, h('span', { class: 'rail-cap num', title: '記録された工程時間の合計です。実時刻ではありません' }, '合計 ' + fmtMs(total))));
  }
  const STEP_ICON = { git: 'git', verifier: 'flask', snapshot: 'box', unknown: 'terminal' };
  function stepCircle(s, changed) {
    const cls = { done: 'done', fail: 'fail', warn: 'warn', stopped: 'stopped', running: 'running', pending: 'pending' }[s.status] + (changed && s.status !== 'pending' ? ' changed' : '');
    const inner = s.status === 'done' ? icon('check', 12) : s.status === 'fail' ? icon('x', 12) : s.status === 'warn' ? icon('alert', 12) : s.status === 'stopped' ? icon('stop', 10) : s.status === 'running' ? spinner(12) : String(s.index);
    return h('span', { class: 'st ' + cls, 'aria-hidden': 'true' }, inner);
  }
  const STATUS_TEXT = { done: '完了', fail: '不成立', warn: '要確認', stopped: '停止', running: '実行中', pending: '未実行' };
  const REFLECT_STEPS = ['reflect-read-tree', 'reflect-apply', 'reflect-write-tree', 'reflect-commit-tree', 'reflect-update-ref', 'reflect-verify'];
  const REFLECT_PHASE = { id: 'reflect', label: '指定branchへ反映', detail: '承認された差分から作ったtreeが検証済みのtreeと一致することを確かめ、新しいbranchだけを作成', steps: REFLECT_STEPS, optional: true };
  const PHASES = [
    { id: 'source', label: '原本を確認', detail: 'repository・commit・変更状態を記録し、属性による省略や変換なしにcommitのtreeを取得', steps: ['source-root', 'source-head', 'source-status', 'source-format', 'archive-init', 'source-list', 'source-archive'] },
    { id: 'workspace', label: '隔離コピーを準備', detail: '私有snapshotを作り、変更前の状態を記録', steps: ['materialize', 'workspace-init', 'workspace-stage'] },
    { id: 'reproduce', label: '修正前の失敗を再現', detail: '検証スクリプトが期待どおり失敗することを確認', steps: ['reproduce'] },
    { id: 'apply', label: 'patchを適用', detail: '原本を再確認し、適用できることを確かめてから適用', steps: ['source-recheck', 'patch-check', 'patch-apply'] },
    { id: 'verify', label: '修正後に検証', detail: '同じ検証スクリプトが成功することを確認', steps: ['verify'] },
    { id: 'review', label: '差分と原本の保全を確認', detail: '検証後の差分と検証したtreeを記録し、原本が変わっていないことを確認', steps: ['review-diff', 'workspace-final-stage', 'workspace-tree', 'source-final', 'source-final-status'] },
    REFLECT_PHASE,
  ];
  // The agent phase, worded for the adapter the Task names (#180).
  const agentPhase = (p, t) => (p.id !== 'agent' || KagiroiView.adapterOfTask(t) !== KagiroiView.CLAUDE ? p
    : Object.assign({}, p, { label: 'Claudeが変更', detail: 'Claudeが隔離コピーだけを変更（モデルとの通信は、serverの起動時に指定したAPIキー。Claudeはコマンドを実行できず、読取りは隔離コピーの中、書込みは変更範囲の中だけ）。終了後にagent用の依存領域が変わっていないことを確認' }));
  const AGENT_PHASES = [
    { id: 'source', label: '原本を確認', detail: 'repository・commit・treeを記録し、属性による省略や変換なしにcommitのtreeを取得', steps: ['source-root', 'source-head', 'source-status', 'source-format', 'source-tree', 'archive-init', 'source-list', 'source-archive'] },
    { id: 'workspace', label: '隔離コピーを準備', detail: 'agent用の私有snapshotを作り、treeが原本と一致することを確認', steps: ['materialize', 'workspace-init', 'workspace-stage', 'workspace-tree'] },
    { id: 'deps', label: '依存を準備', detail: 'Cargo.lockに固定されたcrateだけをホストのキャッシュからchecksum照合して取り出し、Task専用の読取専用領域に展開。ネットワークなしで解決できることをagent開始前に確認（不足時はここで停止）', steps: ['toolchain', 'dependencies', 'dependencies-check'] },
    { id: 'agent', label: 'Codexが変更', detail: 'Codex CLIが隔離コピーだけを変更（モデルとの通信はCLI自身のログイン。CLIが起動するコマンドは認証情報・ホストのCargoキャッシュ・原本・他の場所を読み書き不可）。終了後にagent用の依存領域が変わっていないことを確認', steps: ['agent', 'agent-dependencies'] },
    { id: 'change', label: '変更を確定', detail: '変更範囲と種別を確認し、差分とtreeを記録', steps: ['change-stage', 'change-tree', 'change-raw', 'change-diff'] },
    { id: 'verify-copy', label: '検証用コピーに適用', detail: '別のコピー（正規cycleではコピーを作らず私有index）に差分を適用し、treeがagentの変更と一致することを確認', steps: ['materialize-verify', 'verify-init', 'verify-stage', 'verify-base', 'verify-apply', 'verify-tree', 'candidate-init', 'candidate-snapshot'] },
    { id: 'verify', label: 'cargo testで検証', detail: '検証専用の依存領域と設定が準備時のままであることを確かめ、ネットワークなしの隔離環境で cargo test --offline --locked', steps: ['verify-dependencies', 'verify'] },
    { id: 'review', label: '差分と原本の保全を確認', detail: '検証後の差分を照合し、原本が変わっていないことを確認', steps: ['review-diff', 'source-final', 'source-final-status'] },
    REFLECT_PHASE,
  ];
  const CANONICAL_PHASES = AGENT_PHASES.flatMap(p => (p.id !== 'verify' ? [p] : [
    { id: 'lane', label: 'laneを準備', detail: 'Task専用lane（parallel workspace helper）に基点commitを取り出し、基点のxtaskをlaneのbrokerでビルドして封印。記録した差分をデータとしてlaneに適用し、treeが検証済みtreeと一致することとsource generationを確認（候補コードはhostで実行しない）', steps: ['verify-dependencies', 'lane-create', 'lane-broker', 'xtask-build', 'lane-apply', 'lane-tree', 'lane-status', 'lane-generation'] },
    { id: 'cycle', label: '正規cycleで検証', detail: '封印した基点xtaskで正規のDevelopmentCycleV1を実行。候補を実行するgateは .git・broker・lease・証跡のない私有コピー上でSeatbeltの分離laneだけで実行し、分離できないgateやliveが必要なら型付き理由で停止（host権限の実行へは切り替えない）。cycleの記録・各gateの判定・treeを照合', steps: ['cycle', 'cycle-record', 'lane-after-tree', 'lane-after-status'] },
    { id: 'lane-release', label: 'laneを解放して引退', detail: 'laneのleaseを解放（取消・時間切れのときはTTLで失効）。解放できたlaneは、Taskが保存した証跡からlane内を指す参照をすべてdigestで記録したうえで、storage lifecycleの計画をdigestで適用して削除（できなければ理由を記録して残す）。検証用コピー（正規cycleでは私有index）のtreeが変わっていないことを確認', steps: ['lane-release', 'lane-retire-plan', 'lane-retire', 'lane-retire-record', 'verify-status', 'candidate-status'] },
  ]));
  function phasesOf(t, steps) {
    const byId = new Map(steps.map(s => [s.id, s]));
    const used = new Set();
    const phases = (isCanonical(t) ? CANONICAL_PHASES : isAgentTask(t) ? AGENT_PHASES : PHASES).map(p => agentPhase(p, t)).map(p => { const ss = p.steps.map(id => byId.get(id)).filter(Boolean).concat(p.prefix ? steps.filter(s => s.id.startsWith(p.prefix)) : []); ss.forEach(s => used.add(s.id)); return { ...p, ss }; }).filter(p => p.ss.length || !p.optional);
    const extra = steps.filter(s => !used.has(s.id));
    if (extra.length) phases.push({ id: 'extra', label: 'その他の記録', detail: '固定profile外の工程です。内容を確認してください。', ss: extra });
    const terminal = TERMINAL.has(t.state);
    phases.forEach((p, i) => {
      const st = p.ss.map(s => s.status);
      p.index = i + 1;
      p.status = st.includes('fail') ? 'fail' : st.includes('warn') ? 'warn' : st.includes('running') ? 'running' : st.every(x => x === 'done') ? 'done' : st.includes('stopped') ? 'stopped' : st.includes('done') ? (terminal ? 'stopped' : 'running') : 'pending';
      p.done = st.filter(x => x === 'done').length;
      p.ms = p.ss.reduce((a, s) => a + (s.receipt && Number.isFinite(s.receipt.elapsed_ms) ? s.receipt.elapsed_ms : 0), 0);
      p.timed = p.ss.some(s => s.receipt && Number.isFinite(s.receipt.elapsed_ms));
    });
    return phases;
  }
  function phaseTools(p, t) {
    const kinds = new Map();
    for (const s of p.ss) {
      const label = s.kind === 'verifier' ? toolLabel(s, t) : s.kind;
      kinds.set(label, (kinds.get(label) || 0) + 1);
    }
    return [...kinds.entries()].map(([k, n]) => h('span', { class: 'chip', title: k, text: n > 1 ? k + ' ×' + n : k }));
  }
  function subIcon(s) {
    if (s.status === 'running') return h('span', { style: { color: 'var(--blue)' } }, spinner(14));
    const m = { done: ['check', 'ok'], fail: ['x', 'bad'], warn: ['alert', 'warn'], stopped: ['stop', 'no'], pending: ['dot', 'no'] }[s.status];
    return m[0] === 'dot' ? h('span', { class: 'sub-dot' }) : icon(m[0], 13, 'sub-' + m[1]);
  }
  function planBlock(t, steps) {
    const done = steps.filter(s => s.status === 'done').length;
    const phases = phasesOf(t, steps);
    const cur = phases.find(p => ['running', 'fail', 'warn'].includes(p.status));
    const st = stateOf(t);
    return h('section', { class: 'block', 'aria-label': '実行計画' },
      h('div', { class: 'block-head' }, icon('plan', 15), '実行計画', h('span', { class: 'meta', text: '固定profile · ' + phases.length + '段階 · ' + steps.length + '工程' })),
      h('div', { class: 'block-body' }, h('ol', { class: 'plan' }, phases.map(p => {
        const multi = p.ss.length > 1;
        const ch = !!delta('ph:' + t.task_id + ':' + p.id, p.status);
        const row = (tag, extra) => h(tag, extra || null, stepCircle(p, ch),
          h('div', { style: { 'min-width': '0' } }, h('div', { class: 'name', text: p.label }),
            h('div', { class: 'sub' }, phaseTools(p, t), h('span', { text: multi ? p.done + ' / ' + p.ss.length + ' 工程' : p.ss[0] && p.ss[0].note ? p.ss[0].note : p.detail }), h('span', { class: 'sr', text: '状態: ' + STATUS_TEXT[p.status] }))),
          h('span', { class: 'time' }, p.status === 'running' && !TERMINAL.has(t.state) ? liveTime(runSince('ph:' + t.task_id + ':' + p.id, true)) : (runSince('ph:' + t.task_id + ':' + p.id, false), h('span', { text: p.timed ? fmtMs(p.ms) : '' })), multi ? icon('chevD', 14, 'chev') : h('span', { class: 'chev-space' })));
        if (!multi) return h('li', { class: 'is-' + p.status + (ch ? ' changed' : '') }, row('div', { class: 'ph-row' }));
        const det = trackDetails(h('details', { class: 'ph' }), t.task_id + ':ph:' + p.id + ':' + p.status, ['running', 'fail', 'warn'].includes(p.status));
        det.append(
          row('summary'),
          h('ol', { class: 'subs' }, h('li', { class: 'subs-lead', text: p.detail }), p.ss.map(s => h('li', null, subIcon(s),
            h('span', { class: 'sub-main' }, h('span', { text: s.label }), h('span', { class: 'chip', title: toolLabel(s, t), text: toolLabel(s, t) }), s.note ? h('span', { class: 'muted', text: s.note }) : null),
            h('span', { class: 'time' }, s.status === 'running' && !TERMINAL.has(t.state) ? liveTime(runSince('st:' + t.task_id + ':' + s.id, true)) : (runSince('st:' + t.task_id + ':' + s.id, false), h('span', { text: s.receipt && Number.isFinite(s.receipt.elapsed_ms) ? fmtMs(s.receipt.elapsed_ms) : STATUS_TEXT[s.status] })))))));
        // A phase that just started opens by itself: grow it instead of jumping.
        if (ch && det.open) { const subs = det.querySelector('.subs'); afterRender(() => growIn(subs)); }
        return h('li', { class: 'is-' + p.status + (ch ? ' changed' : '') }, det);
      }))),
      h('div', { class: 'block-foot' }, st.spin && !TERMINAL.has(t.state) ? h('span', { style: { color: 'var(--blue)' } }, spinner(14)) : icon(st.icon || 'info', 14),
        h('span', { class: st.spin && !TERMINAL.has(t.state) ? 'shimmer-text' : null }, swapText('planfoot:' + t.task_id, st.label + ' · ' + done + ' / ' + steps.length + ' 工程' + (cur ? ' · ' + cur.label : ''))), h('span', { class: 'grow' }),
        h('span', { text: '固定profileの手順です（agentの計画ではありません）' })));
  }
  function activityBlock(t, steps, arts, selectTab) {
    const stepMeta = new Map(steps.map(s => [s.id, s]));
    const phaseOfStep = new Map();
    PHASES.forEach(p => p.steps.forEach(id => phaseOfStep.set(id, p)));
    const phaseState = new Map(phasesOf(t, steps).map(p => [p.id, p]));
    const NOTE_PHASE = { workspace_created: 'workspace', file_mutation_prepared: 'apply' };
    const rows = [], groups = new Map();
    for (const e of t.events) {
      const p = e.payload || {};
      if (p.type === 'step_started' || p.type === 'tool_completed') {
        const ph = phaseOfStep.get(p.step) || { id: 'extra', label: 'その他の記録' };
        let g = groups.get(ph.id);
        if (!g) { g = { kind: 'phase', phase: ph, seq: e.sequence, calls: [], open: new Map(), notes: [] }; groups.set(ph.id, g); rows.push(g); }
        if (p.type === 'step_started') { const call = { step: p.step, seq: e.sequence, receipt: null }; g.calls.push(call); g.open.set(p.step, call); }
        else {
          const call = g.open.get(p.step);
          if (call && !call.receipt) { call.receipt = p.receipt || {}; call.seq = e.sequence; g.open.delete(p.step); }
          else g.calls.push({ step: p.step, seq: e.sequence, receipt: p.receipt || {} });
        }
        continue;
      }
      const owner = NOTE_PHASE[p.type] && groups.get(NOTE_PHASE[p.type]);
      if (owner) { owner.notes.push(p); continue; }
      rows.push({ kind: 'event', e, p });
    }
    const rowKey = r => r.kind === 'phase' ? 'p:' + r.phase.id : 'e:' + r.e.sequence;
    const fresh = freshKeys('act:' + t.task_id, rows.map(rowKey));
    const out = rows.map(r => {
      const el = r.kind === 'phase' ? phaseActivity(t, r, phaseState.get(r.phase.id) || { status: 'pending', index: '?' }, stepMeta, arts, selectTab) : eventActivity(t, r.e, r.p);
      if (fresh.has(rowKey(r))) el.classList.add('enter');
      return el;
    });
    return h('section', { class: 'block', 'aria-label': '経過' },
      h('div', { class: 'block-head' }, icon('activity', 15), '経過', h('span', { class: 'meta', text: t.events.length + ' 件の記録' })),
      h('div', { class: 'block-body' }, out.length ? h('div', { class: 'act' }, out) : emptyCard('activity', 'イベントはまだありません', '受付の記録を待っています。')));
  }
  function phaseActivity(t, g, ph, stepMeta, arts, selectTab) {
    const freshTools = freshKeys('tools:' + t.task_id + ':' + g.phase.id, g.calls.filter(c => c.receipt).map(c => c.seq));
    const pending = g.calls.filter(c => !c.receipt);
    const failed = g.calls.filter(c => c.receipt && !judge(stepMeta.get(c.step) || { id: c.step }, c.receipt, t));
    const ms = g.calls.reduce((a, c) => a + (c.receipt && Number.isFinite(c.receipt.elapsed_ms) ? c.receipt.elapsed_ms : 0), 0);
    const kinds = [...new Set(g.calls.map(c => (stepMeta.get(c.step) || { kind: 'unknown' }).kind))];
    const det = trackDetails(h('details', { class: 'tools' }), t.task_id + ':grp:' + g.phase.id + ':' + (pending.length || failed.length ? 'hot' : 'ok'), !!(pending.length || failed.length));
    const stack = h('span', { class: 'tool-stack', 'aria-hidden': 'true' }, kinds.slice(0, 3).map(k => h('span', { class: 'tool-ico' }, icon(STEP_ICON[k] || 'terminal', 12))));
    const word = pending.length && !TERMINAL.has(t.state) ? (stopPending(t) ? '停止要求中…' : '実行中…') : g.calls.length + ' 件のコマンドを実行';
    det.append(
      h('summary', null, stack, h('span', { class: 'tools-label' + (pending.length && !TERMINAL.has(t.state) ? ' shimmer-text' : '') }, swapText('tools:' + t.task_id + ':' + g.phase.id, word)),
        failed.length ? h('span', { class: 'pill red' }, icon('x', 12), failed.length + ' 件が不一致') : null,
        h('span', { class: 'tool-time', text: ms ? '· ' + fmtMs(ms) : '' }), icon('chevD', 14, 'chev')),
      h('div', { class: 'tools-body' }, g.calls.map(c => {
        const s = stepMeta.get(c.step) || { id: c.step, label: c.step, kind: 'unknown', status: 'pending' };
        if (c.receipt) { const card = toolCard(t, s, c.receipt, c.seq, arts, selectTab); if (freshTools.has(c.seq)) card.classList.add('enter'); return card; }
        return h('div', { class: 'tool waiting' }, h('div', { class: 'tool-row' }, h('span', { class: 'tool-ico' }, icon(STEP_ICON[s.kind] || 'terminal', 12)),
          h('span', { class: 'tool-name', text: toolLabel(s, t).split(' ')[0] }), h('span', { class: 'tool-desc', text: s.label }),
          h('span', { class: 'pill' + (TERMINAL.has(t.state) ? '' : ' blue') }, TERMINAL.has(t.state) ? icon(t.state === 'quarantined' ? 'alert' : 'stop', 12) : spinner(12), TERMINAL.has(t.state) ? (t.state === 'quarantined' ? '結果不明' : '結果未記録') : '結果を待っています')));
      })));
    return h('div', { class: 'act-row' }, stepCircle(ph, !!delta('actph:' + t.task_id + ':' + g.phase.id, ph.status)),
      h('div', { class: 'act-head' }, h('b', { text: g.phase.label }), h('span', { class: 'seq', text: '#' + g.seq })),
      g.notes.map(n => h('div', { class: 'act-text' }, n.type === 'workspace_created' ? ['隔離コピー ', h('span', { class: 'chip', title: n.path, text: n.path })] : ['修正を準備 ', h('span', { class: 'chip', title: n.patch_sha256, text: 'patch ' + shortSha(n.patch_sha256) })])),
      det);
  }
  function eventActivity(t, e, p) {
    const label = EVENT_LABELS[p.type] || p.type || 'event';
    const tone = { task_failed: 'fail', task_quarantined: 'warn', task_cancelled: 'stopped', approval_requested: 'done', approval_granted: 'done', verification_completed: p.passed ? 'done' : 'fail', task_completed: 'done' }[p.type] || 'pending';
    const ic = { task_submitted: 'up', task_admitted: 'clock', workspace_created: 'box', file_mutation_prepared: 'diff', approval_requested: 'eye', cancellation_requested: 'stop', task_cancelled: 'stop', task_failed: 'x', task_quarantined: 'alert', task_completed: 'check', verification_completed: p.passed ? 'check' : 'x' , approval_granted: 'shield'}[p.type] || 'info';
    const text = p.type === 'task_failed' || p.type === 'task_quarantined' ? '理由: ' + p.reason : p.type === 'verification_completed' ? (p.passed ? '修正後の検証が成立しました（ホスト診断）。' : '修正後の検証は成立していません。') : p.type === 'approval_requested' ? '承認: 未付与 · 外部送信: 未要求。人によるレビューが必要です。' : p.type === 'task_submitted' ? '永続記録へ受付しました。同じrequest IDの再送は同じTaskへ戻ります。' : p.type === 'cancellation_requested' ? '停止を要求しました。終了と回収の記録を待ちます。' : null;
    const det = (p.type === 'approval_requested' && p.review) ? trackDetails(h('details', { class: 'tool' }), t.task_id + ':ev:' + e.sequence, false) : null;
    if (det) det.append(h('summary', null, h('span', { class: 'tool-ico' }, icon('shield', 12)), h('span', { class: 'tool-name', text: 'review bundle' }), h('span', { class: 'tool-desc', text: 'kagiroi.task.review.v1 · 承認未付与' }), icon('chevD', 14, 'chev')), h('div', { class: 'tool-body' }, jsonView(p.review)));
    return h('div', { class: 'act-row' }, h('span', { class: 'st ' + (tone === 'pending' ? '' : tone), 'aria-hidden': 'true' }, icon(ic, 11)),
      h('div', { class: 'act-head' }, h('b', { text: label }), p.type === 'workspace_created' ? h('span', { class: 'chip', title: p.path, text: p.path }) : null, p.type === 'file_mutation_prepared' ? h('span', { class: 'chip', title: p.patch_sha256, text: 'patch ' + shortSha(p.patch_sha256) }) : null, h('span', { class: 'seq', text: '#' + e.sequence })),
      text ? h('div', { class: 'act-text', text }) : null, det);
  }
  function toolCard(t, s, receipt, seq, arts, selectTab) {
    const det = trackDetails(h('details', { class: 'tool' }), t.task_id + ':tool:' + seq, false);
    const argv = Array.isArray(receipt.argv) ? receipt.argv : null;
    const ok = judge(s, receipt, t);
    det.append(
      h('summary', null, h('span', { class: 'tool-ico' }, icon(STEP_ICON[s.kind] || 'terminal', 12)),
        h('span', { class: 'tool-name', text: argv ? String(argv[0]).split('/').pop() : s.kind }),
        h('span', { class: 'tool-desc', text: argv ? argv.slice(1).join(' ') : (OUTCOMES[receipt.outcome] || receipt.outcome || '') }),
        h('span', { class: 'pill ' + (ok ? 'green' : 'red') }, icon(ok ? 'check' : 'x', 12), receipt.outcome === 'exited' ? 'exit ' + receipt.exit_code : (OUTCOMES[receipt.outcome] || receipt.outcome || '不明')),
        h('span', { class: 'tool-time', text: Number.isFinite(receipt.elapsed_ms) ? fmtMs(receipt.elapsed_ms) : '' }), icon('chevD', 14, 'chev')),
      h('div', { class: 'tool-body' },
        argv ? [h('div', { class: 'lbl', text: 'コマンド' }), jsonView(argv)] : null,
        h('div', { class: 'lbl', text: '結果' }),
        jsonView(Object.fromEntries(['outcome', 'exit_code', 'elapsed_ms', 'output_bytes_observed', 'child_started', 'child_reaped', 'execution_domain', 'snapshot_sha256', 'guest_actual', 'acceptance_eligible'].filter(k => k in receipt).map(k => [k, receipt[k]]))),
        Array.isArray(receipt.artifacts) && receipt.artifacts.length ? h('div', { class: 'art-links' }, receipt.artifacts.map(a => btn(a.name + ' · ' + fmtBytes(a.bytes), { size: 'sm', icon: 'log', on: () => selectTab('logs', a.name) }))) : null));
    return det;
  }
  function artifactViewer(t, list, key, empty) {
    if (!list.length) return emptyCard('log', empty || '対応するartifactはまだありません', null);
    const selKey = t.task_id + ':' + key;
    let sel = list.find(a => a.name === S.ui.artSel[selKey]) || list.find(a => a.bytes > 0) || list[0];
    const box = h('div');
    const chips = h('div', { class: 'art-links', style: { margin: '0 0 10px' } }, list.map(a => {
      const b = btn(a.name, { size: 'sm', icon: /stderr/.test(a.name) ? 'alert' : 'log', title: 'sha256 ' + a.sha256 + ' · ' + a.bytes + ' bytes' });
      b.setAttribute('aria-pressed', a === sel ? 'true' : 'false');
      if (a === sel) b.classList.add('primary');
      b.addEventListener('click', () => { S.ui.artSel[selKey] = a.name; S.textsV++; update(); });
      return b;
    }));
    const r = textOf(t.task_id, sel);
    // The body is untrusted text (execute output, handoff records, review
    // diffs): invisible and reordering characters are shown as marks.
    const hidden = r.text ? KagiroiView.hiddenCount(r.text) : 0;
    box.append(chips,
      hidden ? h('div', { class: 'banner warn', role: 'note', style: { 'margin-bottom': '10px' } }, icon('alert', 15), h('span', { text: KagiroiView.hiddenWarning(hidden) })) : null,
      r.loading ? h('pre', { class: 'code tall', text: 'artifactを照合して読込み中…' })
        : r.error ? h('pre', { class: 'code tall', text: '読取りできません: ' + r.error })
        : r.text === '' ? h('pre', { class: 'code tall', text: '（出力なし · 0 bytes）' }) : h('pre', { class: 'code tall' }, marked(r.text)),
      h('div', { class: 'block-foot', style: { padding: '8px 2px 0' } }, icon('shield', 13), h('span', { class: 'mono', text: 'sha256 ' + shortSha(sel.sha256) + '… · ' + fmtBytes(sel.bytes) }), h('span', { class: 'grow' }), h('span', { text: '本文は非信頼データです' })));
    return box;
  }
  function verifyTable(t, steps) {
    const plan = isCanonical(t) ? [['cycle', '正規DevelopmentCycleV1', 0]]
      : isAgentTask(t) ? [['verify', 'cargo test（変更後）', 0]] : [['reproduce', '修正前の再現', t.request.expected_failure_exit], ['verify', '修正後の検証', 0]];
    const rows = plan.map(([id, label, expected]) => {
      const s = steps.find(x => x.id === id);
      const r = s && s.receipt;
      const cleanup = !r ? '未確認' : r.child_started === false ? '起動なし' : r.child_reaped === true && (!r.supervisor || r.supervisor.child_reaped === true) ? '回収済み' : '未確認';
      let state = STATUS_TEXT[s ? s.status : 'pending'];
      if (s && s.status === 'done') state = id === 'reproduce' ? '期待した失敗を再現' : '期待値と一致';
      if (s && s.status === 'fail') state = s.note || '期待値と不一致';
      if (!connected() || S.artsErr) state = '現在は確認不可（' + state + '）';
      return h('tr', null, h('th', { scope: 'row', text: label }), h('td', { class: 'n', text: String(expected) }), h('td', { class: 'n', text: r && Number.isInteger(r.exit_code) ? String(r.exit_code) : '未観測' }),
        h('td', null, s ? h('span', { style: { display: 'inline-flex', gap: '6px', 'align-items': 'center' } }, stepCircle(s), state) : state), h('td', { text: cleanup }), h('td', { class: 'n', text: r && Number.isFinite(r.elapsed_ms) ? fmtMs(r.elapsed_ms) : '—' }));
    });
    return h('div', { style: { 'overflow-x': 'auto' } }, h('table', { class: 'vt' },
      h('thead', null, h('tr', null, ['工程', '期待する終了コード', '実際', '状態', 'プロセス回収', '所要'].map(x => h('th', { scope: 'col', text: x })))), h('tbody', null, rows)));
  }

  // Budget as a usage meter: the time used against the hard limit, stacked by
  // phase, a bar per step, and the other limits underneath.
  function budgetCard(t, steps) {
    const rec = steps.map(s => s.receipt).filter(Boolean);
    const ms = s => (s.receipt && Number.isFinite(s.receipt.elapsed_ms) ? s.receipt.elapsed_ms : 0);
    const time = rec.reduce((a, r) => a + (Number.isFinite(r.elapsed_ms) ? r.elapsed_ms : 0), 0);
    const out = rec.reduce((a, r) => a + (Number.isFinite(r.output_bytes_observed) ? r.output_bytes_observed : 0), 0);
    const b = t.request.budget;
    const pct = Math.min(100, Math.round(time / Math.max(1, b.max_wall_time_ms) * 100));
    const phases = phasesOf(t, steps).filter(p => p.ms);
    const shade = i => ['rgba(0,96,226,.765)', 'rgba(0,96,226,.55)', 'rgba(0,96,226,.38)', 'rgba(0,96,226,.25)', 'rgba(0,96,226,.16)', 'rgba(0,96,226,.1)'][Math.min(i, 5)];
    const maxStep = Math.max(1, ...steps.map(ms));
    const lim = (label, used, max, fmt) => { const r = Math.min(1, used / Math.max(1, max)); return h('div', { class: 'umc-lim' + (r >= .9 ? ' hot' : '') }, h('span', { class: 'umc-lim-l' }, label, r >= .9 ? h('i', { class: 'umc-dot' }) : null), h('span', { class: 'umc-lim-v' }, h('b', { text: fmt(used) }), ' / ' + fmt(max)), h('span', { class: 'umc-lim-bar' }, h('i', { style: { width: (r * 100) + '%' } }))); };
    return h('section', { class: 'umc', 'aria-label': '予算と上限' },
      h('div', { class: 'umc-head' }, h('b', { text: '予算と上限' }), h('span', { class: 'umc-sub', text: '上限はrunnerが強制' })),
      h('div', { class: 'umc-figure' }, h('span', { class: 'umc-big num' }, ticker('umc:' + t.task_id, fmtMs(time))), h('span', { class: 'umc-of', text: '/ ' + fmtMs(b.max_wall_time_ms) }), h('span', { class: 'grow' }), h('span', { class: 'umc-pct num' + (pct >= 90 ? ' hot' : ''), text: pct + '%' })),
      h('div', { class: 'umc-stack', title: '段階ごとの工程時間' }, h('span', { class: 'umc-fill', style: { width: pct + '%' } }, phases.map((p, i) => h('i', { style: { 'flex-grow': String(p.ms), background: shade(i) }, title: p.label + ' ' + fmtMs(p.ms) })))),
      h('div', { class: 'umc-spark', title: '工程ごとの時間' }, steps.map(s => h('i', { class: s.status, style: { height: Math.max(2, ms(s) / maxStep * 22) + 'px' }, title: s.label + ' ' + fmtMs(ms(s)) }))),
      h('div', { class: 'umc-lims' }, lim('出力', out, b.max_output_bytes, fmtBytes), lim('工程', t.steps_started || 0, b.max_steps, v => String(v)), lim('試行', t.steps_started ? 1 : 0, b.max_attempts, v => String(v))));
  }
  // Changes as a ledger: one row per change, newest first. Everything happened
  // in the isolated copy, so there is no undo; hovering a row says so instead
  // of offering one.
  function changeCard(t, arts, selectTab) {
    const review = arts.find(a => a.name === 'review.diff');
    const text = review ? textOf(t.task_id, review) : { text: t.request.proposal_diff };
    let rows;
    if (text.loading) rows = [h('li', { class: 'alc-row' }, skeleton(2))];
    else if (text.error) rows = [h('li', { class: 'alc-row' }, h('span', { class: 'alc-detail', text: '差分を読み取れません: ' + text.error }))];
    else {
      const files = parseDiff(text.text);
      rows = files.slice(0, 3).map(f => {
        const parts = (f.path || '(path不明)').split('/'), name = parts.pop();
        return h('li', { class: 'alc-row', title: f.path, tabindex: '0' }, h('span', { class: 'alc-icon' }, icon('file', 14)),
          h('span', { class: 'alc-main' }, h('span', { class: 'alc-what' }, h('b', { class: 'alc-action', text: review ? '変更' : '提案' }), h('span', { class: 'alc-target mono', text: name })),
            h('span', { class: 'alc-change' }, h('span', { class: 'stat-add num', text: '+' + f.add }), h('span', { class: 'stat-del num', text: '−' + f.del }), parts.length ? h('span', { class: 'alc-dir', text: parts.slice(-2).join('/') }) : null)),
          h('span', { class: 'alc-end' }, h('span', { class: 'alc-time', text: review ? '隔離コピー' : '未適用' }), h('span', { class: 'alc-flag', text: '取り消し不要' })));
      });
      if (files.length > 3) rows.push(h('li', { class: 'alc-more', text: '他 ' + (files.length - 3) + ' ファイル' }));
      rows.push(h('li', { class: 'alc-row kept', tabindex: '0' }, h('span', { class: 'alc-icon' }, icon('git', 14)),
        h('span', { class: 'alc-main' }, h('span', { class: 'alc-what' }, h('b', { class: 'alc-action', text: '原本' }), h('span', { class: 'alc-target', text: 'repository' })), h('span', { class: 'alc-detail', text: '変更していません' })),
        h('span', { class: 'alc-end' }, h('span', { class: 'alc-time', text: shortSha(t.request.source.commit).slice(0, 7) }), h('span', { class: 'alc-flag kept' }, icon('lock', 11), '反映前'))));
    }
    const n = text.text ? parseDiff(text.text).length : 0;
    return h('section', { class: 'alc', 'aria-label': '変更の台帳' },
      h('div', { class: 'alc-bar' }, icon('diff', 15, 'alc-mark'), h('b', { class: 'alc-title', text: '変更' }), h('span', { class: 'alc-agent' }, swapText('chglabel:' + t.task_id, review ? '検証後の差分' : '提案patch')), h('span', { class: 'grow' }),
        h('button', { type: 'button', class: 'alc-open', on: { click: () => selectTab('diff') } }, h('b', { text: String(n) }), ' ファイル', icon('chevR', 13))),
      h('ol', { class: 'alc-panel' }, rows));
  }
  function cleanupCard(t, steps) {
    const receipts = steps.map(s => s.receipt).filter(r => r && 'child_started' in r);
    const started = receipts.filter(r => r.child_started !== false).length;
    const reaped = receipts.filter(r => r.child_started !== false && r.child_reaped === true).length;
    const finalOk = steps.find(s => s.id === 'source-final-status');
    const finalDone = !!(finalOk && finalOk.status === 'done');
    const row = (st, title, state, key) => h('li', { class: key && delta('clean:' + key, st) ? 'changed' : null }, st === 'run' ? spinner(14) : icon(st === 'ok' ? 'check' : st === 'warn' ? 'alert' : 'lock', 14, st), h('span', { text: title }), swapText('cleanstate:' + key, state, 'state'));
    return h('section', { class: 'card dcard', 'aria-label': '回収と保全' },
      h('div', { class: 'dcard-head' }, icon('shield', 14), h('b', { text: '回収と保全' })),
      h('ul', { class: 'clean' },
        row(!started ? 'no' : reaped === started ? 'ok' : 'warn', '子プロセス', started ? reaped + ' / ' + started + ' 回収' : '起動なし', 'reap:' + t.task_id),
        row(t.workspace ? 'ok' : 'no', '隔離コピー', t.workspace ? (TERMINAL.has(t.state) || t.state === 'awaiting_approval' ? '保持中' : '使用中') : '未作成', 'ws:' + t.task_id),
        row(finalDone ? 'ok' : 'no', '原本', finalDone ? '変更なし' : '未確認', 'final:' + t.task_id)));
  }

  // Step time as a waterfall: phases fold over their steps, bars sit on a
  // concatenated axis (not wall clock), a switch re-lays the bars by output
  // bytes, a row opens its receipt.
  const CWF = new Map();
  function costWaterfall(t, steps) {
    let w = CWF.get(t.task_id);
    if (!w) { w = createCwf(t.task_id); CWF.set(t.task_id, w); if (CWF.size > 6) CWF.delete(CWF.keys().next().value); }
    w.update(t, steps);
    return w.root;
  }
  function createCwf(taskId) {
    const E = 'cubic-bezier(.32,.72,.24,1)';
    let mode = 'time', sel = null, data = null, maxPrev = 0, topPrev = null, firstPaint = true;
    const folded = new Set();
    const rows = new Map();
    const pill = h('span', { class: 'cwf-pill', 'aria-live': 'polite' });
    const sw = segmented({ label: '軸', size: 'sm', value: 'time', cls: 'cwf-switch', options: [{ id: 'time', label: '時間' }, { id: 'out', label: '出力' }], onChange: id => { mode = id; root.dataset.mode = id; paint(true); } });
    const taskText = h('span', { class: 'cwf-task' });
    const stat = (label) => { const dd = h('dd'); return { dd, el: h('div', { class: 'cwf-stat' }, h('dt', { text: label }), dd) }; };
    const sTotal = stat('合計時間'), sOut = stat('合計出力'), sTop = stat('最も長い工程');
    const ticks = h('div', { class: 'cwf-layer', 'aria-hidden': 'true' });
    const colHead = h('div', { class: 'cwf-cols', 'aria-hidden': 'true' }, h('span', { text: '工程' }), h('span'), h('span', { class: 'r', text: 'exit' }), h('span', { class: 'r cwf-col-alt', text: '出力' }), h('span', { class: 'r', text: '時間' }));
    const tree = h('div', { class: 'cwf-rows', role: 'tree', 'aria-label': '工程の時間' });
    const body = h('div', { class: 'cwf-body' }, ticks, colHead, tree);
    const root = h('section', { class: 'cwf', data: { mode }, 'aria-label': '工程の時間' },
      h('header', { class: 'cwf-head' }, icon('trace', 15, 'cwf-spark'), h('b', { class: 'cwf-heading', text: '工程の時間' }), taskText, h('span', { class: 'grow' }), sw, pill),
      h('dl', { class: 'cwf-stats' }, sTotal.el, sOut.el, sTop.el), body,
      h('p', { class: 'cwf-foot' }, icon('info', 12), '記録された工程時間を順に連結した軸です。実時刻ではありません。'));
    const ms = s => (s.receipt && Number.isFinite(s.receipt.elapsed_ms) ? s.receipt.elapsed_ms : 0);
    const ob = s => (s.receipt && Number.isFinite(s.receipt.output_bytes_observed) ? s.receipt.output_bytes_observed : 0);
    const val = s => (mode === 'time' ? ms(s) : ob(s));
    const fmtV = v => (mode === 'time' ? fmtMs(Math.round(v)) : fmtBytes(v));
    const nice = v => { if (v <= 0) return 1; const p = Math.pow(10, Math.floor(Math.log10(v))); for (const m of [1, 2, 2.5, 5, 10]) if (m * p >= v) return m * p; return 10 * p; };
    function rowEl(id, level, kind) {
      const chev = level === 1 ? h('button', { type: 'button', class: 'cwf-chev', tabindex: '-1', 'aria-label': '畳む・開く' }, icon('chevD', 14)) : h('span', { class: 'cwf-chev', data: { leaf: '' } });
      const ico = h('span', { class: 'cwf-icon' });
      const title = h('span', { class: 'cwf-title' }), model = h('span', { class: 'cwf-model' }), flag = h('span', { class: 'cwf-flagslot' });
      const st = h('span', { class: 'cwf-state' });
      const bar = h('span', { class: 'cwf-bar' });
      const cells = { exit: h('span', { class: 'cwf-num' }), out: h('span', { class: 'cwf-num cwf-col-alt' }), time: h('span', { class: 'cwf-num ink' }) };
      const row = h('div', { class: 'cwf-row', role: 'treeitem', tabindex: '-1', 'aria-level': String(level), data: { kind, id } },
        h('span', { class: 'cwf-name' }, level > 1 ? h('span', { class: 'cwf-guides' }) : null, chev, ico, h('span', { class: 'cwf-label' }, title, model, flag), st),
        h('span', { class: 'cwf-track' }, bar), cells.exit, cells.out, cells.time);
      const detail = h('div', { class: 'cwf-detail', role: 'region', hidden: true });
      const item = h('div', { class: 'cwf-item', data: { level: String(level) } }, h('div', { class: 'cwf-clip' }, row, detail));
      row.addEventListener('click', e => { if (e.target.closest('.cwf-chev') && level === 1) { toggleFold(id); return; } select(sel === id ? null : id); });
      return { item, row, chev, ico, title, model, flag, st, bar, cells, detail, level };
    }
    const touched = new Set();
    function placeLayer() {
      const tr = tree.querySelector('.cwf-track');
      if (!tr) return;
      const b0 = body.getBoundingClientRect(), r0 = tr.getBoundingClientRect();
      ticks.style.setProperty('left', (r0.left - b0.left) + 'px');
      ticks.style.setProperty('width', r0.width + 'px');
    }

    function toggleFold(id) { touched.add(id); if (folded.has(id)) folded.delete(id); else folded.add(id); paint(false); }
    function select(id) {
      sel = id;
      for (const [rid, r] of rows) {
        const on = rid === id;
        r.row.setAttribute('aria-selected', on ? 'true' : 'false');
        if (on) { r.detail.hidden = false; r.detail.replaceChildren(detailOf(rid)); r.detail.classList.remove('closing'); r.detail.classList.add('opening'); r.row.focus({ preventScroll: true }); }
        else if (!r.detail.hidden) { r.detail.classList.add('closing'); r.detail.classList.remove('opening'); setTimeout(() => { if (sel !== rid) { r.detail.hidden = true; r.detail.classList.remove('closing'); } }, reduced() ? 0 : 230); }
      }
    }
    function detailOf(id) {
      const s = data.steps.find(x => x.id === id);
      if (!s) { const p = data.phases.find(x => 'phase:' + x.id === id); return h('div', { class: 'cwf-detail-in' }, h('div', { class: 'cwf-io' }, h('span', { class: 'cwf-io-l', text: '段階' }), h('p', { text: p ? p.detail : '' })), h('div', { class: 'cwf-io' }, h('span', { class: 'cwf-io-l', text: '工程' }), h('p', { text: p ? p.ss.map(x => x.label + '（' + STATUS_TEXT[x.status] + '）').join('、') : '' }))); }
      const r = s.receipt || {};
      return h('div', { class: 'cwf-detail-in' },
        h('div', { class: 'cwf-io' }, h('span', { class: 'cwf-io-l', text: 'コマンド' }), h('p', { class: 'mono', text: Array.isArray(r.argv) ? r.argv.join(' ') : s.status === 'running' ? '実行中です。結果の記録を待っています。' : '記録なし' })),
        h('div', { class: 'cwf-io' }, h('span', { class: 'cwf-io-l', text: '結果' }), h('p', { text: s.receipt ? [OUTCOMES[r.outcome] || r.outcome, Number.isInteger(r.exit_code) ? 'exit ' + r.exit_code : null, Number.isFinite(r.output_bytes_observed) ? '出力 ' + fmtBytes(r.output_bytes_observed) : null, r.child_reaped === true ? '子プロセス回収済み' : r.child_reaped === false ? '子プロセス未回収' : null].filter(Boolean).join(' · ') : STATUS_TEXT[s.status] })));
    }
    tree.addEventListener('keydown', e => {
      const vis = [...rows.values()].filter(r => !r.item.dataset.hidden);
      const i = vis.findIndex(r => r.row === document.activeElement);
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); const n = vis[Math.max(0, Math.min(vis.length - 1, i + (e.key === 'ArrowDown' ? 1 : -1)))]; if (n) { n.row.tabIndex = 0; n.row.focus(); } }
      else if (e.key === 'Enter') { e.preventDefault(); if (vis[i]) select(sel === vis[i].row.dataset.id ? null : vis[i].row.dataset.id); }
      else if ((e.key === 'ArrowLeft' || e.key === 'ArrowRight') && vis[i] && vis[i].level === 1) { e.preventDefault(); const id = vis[i].row.dataset.id; if ((e.key === 'ArrowLeft') !== folded.has(id)) toggleFold(id); }
      else if (e.key === 'Escape' && sel) { e.preventDefault(); select(null); }
    });
    function paint(rescale) {
      if (!data) return;
      const { t, steps, phases } = data;
      let cursor = 0;
      const pos = new Map();
      for (const s of steps) { pos.set(s.id, cursor); cursor += val(s); }
      const max = nice(cursor);
      if (max !== maxPrev) {
        ticks.replaceChildren(...[0, .5, 1].map(f => h('span', { class: 'cwf-tick' + (f === 0 ? ' zero' : ''), style: { '--x': f }, data: f === 0 ? { zero: '' } : null }, h('i', { text: fmtV(f * max) }))));
        maxPrev = max;
      }
      const pct = x => (x / max * 100) + '%';
      const top = steps.reduce((a, s) => (val(s) > (a ? val(a) : 0) ? s : a), null);
      const fresh = freshKeys('cwf:' + taskId, steps.filter(s => s.receipt || s.status === 'running').map(s => s.id));
      let k = 0;
      const order = [];
      for (const p of phases) {
        order.push(['p', p]);
        for (const s of p.ss) order.push(['s', s, p]);
      }
      const seen = new Set();
      order.forEach(([type, x, parent]) => {
        const id = type === 'p' ? 'phase:' + x.id : x.id;
        seen.add(id);
        let r = rows.get(id);
        const isNew = !r;
        if (!r) { r = rowEl(id, type === 'p' ? 1 : 2, type === 'p' ? 'agent' : x.kind === 'verifier' ? 'llm' : 'tool'); rows.set(id, r); if (type === 'p' && !touched.has(x.id) && !['running', 'fail', 'warn'].includes(x.status)) folded.add(x.id); }
        if (type === 'p' && !touched.has(x.id) && ['running', 'fail', 'warn'].includes(x.status)) folded.delete(x.id);
        if (tree.children[k] !== r.item) tree.insertBefore(r.item, tree.children[k] || null);
        k++;
        const status = x.status;
        r.row.dataset.status = status;
        if (type === 'p') {
          r.title.textContent = x.label;
          r.model.textContent = x.done + '/' + x.ss.length;
          r.ico.replaceChildren(stepCircle(x));
          const f = folded.has(x.id);
          r.row.setAttribute('aria-expanded', f ? 'false' : 'true');
          r.row.toggleAttribute('data-folded', f);
          const hiddenRuns = x.ss.length;
          const more = f ? '+' + hiddenRuns : '';
          if (r.flag.dataset.v !== more) { r.flag.dataset.v = more; r.flag.replaceChildren(more ? h('span', { class: 'cwf-more', text: more }) : ''); }
          const start = x.ss[0] ? pos.get(x.ss[0].id) : 0, width = x.ss.reduce((a, s) => a + val(s), 0);
          r.bar.style.setProperty('left', pct(start)); r.bar.style.setProperty('width', width ? 'max(2px, ' + pct(width) + ')' : '0px');
          r.cells.exit.textContent = ''; r.cells.out.textContent = x.ss.some(s => s.receipt) ? fmtBytes(x.ss.reduce((a, s) => a + ob(s), 0)) : '–';
          r.cells.time.textContent = x.timed ? fmtMs(x.ms) : STATUS_TEXT[x.status];
        } else {
          const hidden = folded.has(parent.id);
          r.item.toggleAttribute('data-hidden', hidden);
          r.title.textContent = x.label;
          r.model.textContent = toolLabel(x, t).split(' ').slice(0, 2).join(' ');
          r.ico.replaceChildren(subIcon(x));
          const isTop = top && top.id === x.id && val(x) > 0;
          const flagV = isTop ? 'top' : '';
          if (r.flag.dataset.v !== flagV) { r.flag.dataset.v = flagV; r.flag.replaceChildren(isTop ? h('span', { class: 'cwf-flag', text: '最長' }) : ''); }
          r.st.replaceChildren(status === 'running' ? spinner(13) : status === 'fail' || status === 'warn' ? icon('alert', 13) : '');
          if (status === 'running') { r.bar.style.setProperty('left', pct(pos.get(x.id))); r.bar.style.setProperty('width', 'max(10px, 4%)'); }
          else if (x.receipt) { r.bar.style.setProperty('left', pct(pos.get(x.id))); r.bar.style.setProperty('width', 'max(2px, ' + pct(val(x)) + ')'); }
          else { r.bar.style.setProperty('width', '0px'); }
          const rc = x.receipt || {};
          r.cells.exit.textContent = Number.isInteger(rc.exit_code) ? String(rc.exit_code) : '–';
          r.cells.out.textContent = x.receipt ? fmtBytes(ob(x)) : '–';
          r.cells.time.replaceChildren(status === 'running' && !TERMINAL.has(t.state) ? liveTime(runSince('st:' + t.task_id + ':' + x.id, true)) : x.receipt ? fmtMs(ms(x)) : STATUS_TEXT[status]);
        }
        if ((isNew && !reduced()) && (firstPaint || fresh.has(x.id) || type === 'p')) {
          const d = (firstPaint ? Math.min(k, 14) : 0) * 36;
          r.item.classList.add('cwf-mount'); r.item.style.setProperty('animation-delay', d + 'ms');
          r.bar.classList.add('cwf-grow'); r.bar.style.setProperty('animation-delay', (d + 60) + 'ms');
        } else if (fresh.has(x.id) && !reduced()) { r.bar.classList.remove('cwf-grow'); void r.bar.offsetWidth; r.bar.classList.add('cwf-grow'); r.bar.style.setProperty('animation-delay', '60ms'); }
      });
      for (const [id, r] of rows) if (!seen.has(id)) { r.item.remove(); rows.delete(id); }
      afterRender(placeLayer);
      const running = steps.some(s => s.status === 'running') && !TERMINAL.has(t.state);
      const settled = steps.every(s => s.status !== 'pending' && s.status !== 'running');
      const bad = steps.some(s => ['fail', 'warn', 'stopped'].includes(s.status));
      const pv = running ? 'run' : settled && !bad ? 'done' : TERMINAL.has(t.state) || bad ? 'end' : 'idle';
      if (pill.dataset.v !== pv) { pill.dataset.v = pv; pill.dataset.status = pv; pill.replaceChildren(...[pv === 'run' ? h('span', { class: 'cwf-pulse' }) : null, { run: '実行中', done: '完了', end: stateOf(t).label, idle: '待機' }[pv]].filter(Boolean)); }
      const total = steps.reduce((a, s) => a + ms(s), 0), outT = steps.reduce((a, s) => a + ob(s), 0);
      sTotal.dd.replaceChildren(h('span', { class: 'cwf-amount' }, ticker('cwf-t:' + taskId, fmtMs(total))), h('span', { class: 'cwf-sub', text: steps.filter(s => s.receipt).length + ' 工程を記録' }));
      sOut.dd.replaceChildren(h('span', { class: 'cwf-amount' }, ticker('cwf-o:' + taskId, fmtBytes(outT))), h('span', { class: 'cwf-sub', text: 'stdout・stderrの観測量' }));
      const topBtn = top && val(top) ? h('button', { type: 'button', class: 'cwf-top', on: { click: () => { folded.forEach(f => { const ph = phases.find(p => p.ss.some(s => s.id === top.id)); if (ph && ph.id === f) folded.delete(f); }); paint(false); select(top.id); } } }, h('span', { class: 'cwf-amount', text: top.label }), h('span', { class: 'cwf-sub', text: fmtV(val(top)) })) : h('span', { class: 'cwf-sub', text: 'まだ記録がありません' });
      sTop.dd.replaceChildren(topBtn);
      topPrev = top ? top.id : null;
      firstPaint = false;
      if (sel && rows.get(sel) && !rows.get(sel).detail.hidden) rows.get(sel).detail.replaceChildren(detailOf(sel));
      void rescale;
    }
    return {
      root,
      update(t, steps) {
        data = { t, steps, phases: phasesOf(t, steps).filter(p => p.ss.length) };
        taskText.textContent = t.request.intent;
        watchSize(body, placeLayer);
        paint(false);
      },
    };
  }
  // Checks and findings: one row per check over the recorded receipts, a feed
  // of what did not hold. Nothing here is inferred; every row and finding
  // points at a step of this Task.
  function severityMark() {
    const svg = document.createElementNS(SVG, 'svg');
    svg.setAttribute('viewBox', '0 0 10 10'); svg.setAttribute('width', 10); svg.setAttribute('height', 10); svg.setAttribute('class', 'afc-mark'); svg.setAttribute('aria-hidden', 'true');
    [[0, 0], [5.5, 0], [0, 5.5], [5.5, 5.5]].forEach(([x, y], i) => { const r = document.createElementNS(SVG, 'rect'); r.setAttribute('x', x); r.setAttribute('y', y); r.setAttribute('width', 4.5); r.setAttribute('height', 4.5); r.setAttribute('rx', 1); if (i === 3) r.setAttribute('opacity', '.6'); svg.append(r); });
    return svg;
  }
  function findingsCard(t, steps) {
    const by = new Map(steps.map(x => [x.id, x]));
    const src = ['source-root', 'source-head', 'source-status', 'source-recheck', 'source-final', 'source-final-status'].map(id => by.get(id)).filter(Boolean);
    const recs = steps.filter(x => x.receipt);
    const finds = [];
    const add = (sev, who, title, step) => finds.push({ sev, who, title, step });
    const checks = [
      { id: 'repro', name: '修正前の失敗を再現', icon: 'flask', items: [by.get('reproduce')].filter(Boolean) },
      { id: 'verify', name: '修正後の検証', icon: 'flask', items: (isCanonical(t) ? [by.get('cycle'), by.get('cycle-record')] : [by.get('verify')]).filter(Boolean) },
      { id: 'source', name: '原本の保全', icon: 'git', items: src },
      { id: 'reap', name: '子プロセスの回収', icon: 'terminal', items: recs, ok: x => x.receipt.child_reaped !== false },
      { id: 'budget', name: '時間・出力の上限', icon: 'gauge', items: recs, ok: x => !/budget_exceeded|timed_out/.test(x.receipt.outcome || '') },
    ];
    for (const c of checks) {
      c.done = 0; c.crit = 0; c.warn = 0; c.running = false;
      for (const x of c.items) {
        if (x.status === 'running') c.running = true;
        if (c.ok) { if (!x.receipt) continue; if (c.ok(x)) c.done++; else { c.crit++; add('critical', c.name, x.label + ': ' + (OUTCOMES[x.receipt.outcome] || x.receipt.outcome || '記録外') + (x.receipt.child_reaped === false ? '（子プロセス未回収）' : ''), x); } continue; }
        if (x.status === 'done') c.done++;
        else if (x.status === 'fail') { c.crit++; add('critical', c.name, x.label + 'が期待と一致しません' + (x.receipt && Number.isInteger(x.receipt.exit_code) ? '（exit ' + x.receipt.exit_code + '）' : ''), x); }
        else if (x.status === 'warn' || x.status === 'stopped') { c.warn++; add('warning', c.name, x.label + 'の結果を確認できません' + (x.receipt ? '（' + (OUTCOMES[x.receipt.outcome] || x.receipt.outcome) + '）' : ''), x); }
      }
      c.total = c.ok ? recs.length : c.items.length;
      c.step = c.running ? '確認中…' : c.crit ? '期待と一致しない記録があります' : c.warn ? '確認できない記録があります' : c.total && c.done === c.total ? 'すべて確認済み' : c.done ? c.done + ' 件を確認済み' : '未実行';
    }
    const crit = checks.reduce((a, c) => a + c.crit, 0), warn = checks.reduce((a, c) => a + c.warn, 0);
    const doneAll = checks.reduce((a, c) => a + c.done, 0), totalAll = checks.reduce((a, c) => a + c.total, 0);
    const sel = (S.ui.afcSel || {})[t.task_id] || null;
    const sevData = (sev, n) => (n ? { severity: sev } : { severity: sev, zero: '' });
    const total = (sev, n, label) => h('span', { data: sevData(sev, n) }, h('b', null, rollText('afc-t:' + t.task_id + ':' + sev, String(n))), label);
    const rows = checks.map(c => {
      const pct = c.total ? Math.round(c.done / c.total * 100) : 0;
      return h('li', null, h('button', { type: 'button', class: 'afc-agent', 'aria-pressed': sel === c.id ? 'true' : 'false', data: { status: c.running ? 'running' : 'done' }, on: { click: () => { S.ui.afcSel = S.ui.afcSel || {}; S.ui.afcSel[t.task_id] = sel === c.id ? null : c.id; update(); } } },
        h('span', { class: 'afc-avatar' }, icon(c.icon, 13)),
        h('span', { class: 'afc-who' }, h('span', { class: 'afc-name', text: c.name }), swapText('afc-s:' + t.task_id + ':' + c.id, c.step, 'afc-step')),
        h('span', { class: 'afc-track' }, h('span', { class: 'afc-fill' + (c.crit ? ' bad' : ''), style: { width: pct + '%' } })),
        h('span', { class: 'afc-count num', text: c.done + '/' + c.total }),
        h('span', { class: 'afc-found' }, h('span', { data: sevData('critical', c.crit) }, severityMark(), String(c.crit)), h('span', { data: sevData('warning', c.warn) }, severityMark(), String(c.warn)))));
    });
    const selName = sel ? checks.find(c => c.id === sel).name : null;
    const shown = finds.filter(f => !selName || f.who === selName);
    const fresh = freshKeys('afc:' + t.task_id, finds.map(f => f.title));
    const feed = h('ol', { class: 'afc-feed', 'aria-live': 'polite' }, shown.length ? shown.slice(0, 4).map(f => h('li', { class: 'afc-slot' }, h('button', { type: 'button', class: 'afc-finding', on: { click: () => { S.ui.cwfFocus = f.step.id; } } },
      h('span', { class: 'afc-in' + (fresh.has(f.title) ? ' new' : '') }, h('span', { class: 'afc-sev ' + f.sev }, severityMark()), h('span', { class: 'sr', text: f.sev === 'critical' ? '不一致' : '要確認' }), h('span', { class: 'afc-ftitle', text: f.title }),
        h('span', { class: 'afc-meta' }, h('span', { text: f.who }), h('span', { class: 'afc-dot', text: '·' }), h('code', { text: f.step.id })), h('span', { class: 'afc-time', text: '工程 ' + (STEPS.findIndex(x => x.id === f.step.id) + 1) })))))
      : [h('li', { class: 'afc-none' }, recs.length ? '期待と一致しない記録はありません' : 'まだ記録がありません')]);
    return h('section', { class: 'afc', 'aria-label': '検証の確認項目' },
      h('header', { class: 'afc-bar' }, icon('shield', 15, 'afc-spark'), h('b', { class: 'afc-title', text: '確認' }), h('span', { class: 'afc-progress num', text: doneAll + ' / ' + totalAll + ' 件を確認' }), h('span', { class: 'grow' }),
        h('span', { class: 'afc-totals' }, total('critical', crit, '不一致'), total('warning', warn, '要確認'))),
      h('ul', { class: 'afc-agents' }, rows),
      h('div', { class: 'afc-feed-head' }, h('span', { class: 'afc-label', text: '記録された所見' }), selName ? h('button', { type: 'button', class: 'afc-chip', on: { click: () => { S.ui.afcSel[t.task_id] = null; update(); } } }, selName, icon('x', 11)) : null),
      feed);
  }
  // Artifacts as folders and cards: kinds as folder tabs, search, sort, grid /
  // list. Small text artifacts preview their first lines; everything links to
  // the stored original.
  function artifactFolders(t, arts) {
    const o = S.ui.afd = S.ui.afd || { kind: 'all', q: '', sort: 'name', view: 'grid' };
    const kindOf = a => /\.diff$/.test(a.name) ? 'diff' : /\.(stdout|stderr)$/.test(a.name) ? 'out' : 'rec';
    const KINDS = [['all', 'すべて', 'box'], ['out', '出力', 'terminal'], ['diff', '差分', 'diff'], ['rec', '記録', 'file']];
    const q = o.q.trim().toLowerCase();
    let list = arts.filter(a => (o.kind === 'all' || kindOf(a) === o.kind) && (!q || a.name.toLowerCase().includes(q)));
    list = list.sort((x, y) => o.sort === 'size' ? y.bytes - x.bytes : x.name.localeCompare(y.name));
    const folders = h('div', { class: 'afd-folders' }, KINDS.slice(1).map(([k, l, ic]) => { const items = arts.filter(a => kindOf(a) === k); return h('button', { type: 'button', class: 'afd-folder' + (o.kind === k ? ' on' : ''), on: { click: () => { o.kind = o.kind === k ? 'all' : k; current(); } } }, h('span', { class: 'afd-ficon' }, icon(ic, 16)), h('span', { class: 'afd-fmeta' }, h('b', { text: l }), h('small', { text: items.length + ' ファイル · ' + fmtBytes(items.reduce((s2, a) => s2 + (a.bytes || 0), 0)) }))); }));
    const tools = h('div', { class: 'afd-tools' },
      segmented({ label: '種類', variant: 'buttons', size: 'sm', value: o.kind, options: KINDS.map(([k, l]) => ({ id: k, label: l, count: k === 'all' ? arts.length : arts.filter(a => kindOf(a) === k).length })), onChange: id => { o.kind = id; current(); } }),
      h('span', { class: 'grow' }),
      h('label', { class: 'field-search afd-search' }, icon('search', 14), h('input', { type: 'search', placeholder: '名前で検索', value: o.q, 'aria-label': 'artifactを検索', on: { input: e => { o.q = e.target.value; current(); requestAnimationFrame(() => { const i = document.querySelector('.afd-search input'); if (i) { i.focus(); i.setSelectionRange(i.value.length, i.value.length); } }); } } })),
      segmented({ label: '並べ替え', size: 'sm', value: o.sort, options: [{ id: 'name', label: '名前' }, { id: 'size', label: 'サイズ' }], onChange: id => { o.sort = id; current(); } }),
      segmented({ label: '表示', size: 'sm', value: o.view, options: [{ id: 'grid', label: '格子', icon: 'board' }, { id: 'list', label: '一覧', icon: 'list' }], onChange: id => { o.view = id; current(); } }));
    const preview = a => {
      if (!a.bytes) return h('div', { class: 'afd-pv empty', text: '空' });
      if (a.bytes > 16384) return h('div', { class: 'afd-pv empty', text: fmtBytes(a.bytes) });
      const tx = textOf(t.task_id, a);
      if (tx.loading) return h('div', { class: 'afd-pv' }, skeleton(2, 'sk-line'));
      if (tx.error) return h('div', { class: 'afd-pv empty', text: '読み取れません' });
      // The first lines by code point (a mark is never cut in half), marked.
      return h('div', { class: 'afd-pv' }, String(tx.text).split('\n').filter(l => l.trim()).slice(0, 4).map(l => h('div', { class: 'mono' }, marked(Array.from(l).slice(0, 80).join('')))));
    };
    const href = a => '/artifacts/' + enc(t.task_id) + '/' + enc(a.name);
    const body = !list.length ? h('div', { class: 'afd-empty', text: '一致するartifactはありません' })
      : o.view === 'grid' ? h('div', { class: 'afd-grid' }, list.map((a, i) => h('div', { class: 'afd-card', style: { '--i': String(Math.min(i, 12)) } },
        h('a', { class: 'afd-thumb', href: href(a), target: '_blank', rel: 'noreferrer', 'aria-label': a.name + ' を開く' }, preview(a), h('span', { class: 'afd-badge ' + kindOf(a), text: a.name.split('.').pop() })),
        h('div', { class: 'afd-cmeta' }, h('b', { class: 'mono', text: a.name, title: a.name }), h('small', null, fmtBytes(a.bytes), ' · ', h('span', { class: 'mono', title: a.sha256, text: shortSha(a.sha256) }), copyBtn(a.sha256, 'digest', a.name + ' のdigestをコピー'))))))
      : h('div', { style: { 'overflow-x': 'auto' } }, h('table', { class: 'vt' }, h('thead', null, h('tr', null, ['名前', 'サイズ', 'sha256', ''].map(x => h('th', { scope: 'col', text: x })))),
        h('tbody', null, list.map(a => h('tr', null, h('th', { scope: 'row', class: 'mono', style: { 'font-weight': '500' } }, h('a', { href: href(a), target: '_blank', rel: 'noreferrer', text: a.name })), h('td', { class: 'n', text: fmtBytes(a.bytes) }), h('td', { class: 'mono muted', title: a.sha256, text: shortSha(a.sha256) }), h('td', { style: { 'text-align': 'right' } }, copyBtn(a.sha256, 'digest', a.name + ' のdigestをコピー')))))));
    return h('div', { class: 'afd' }, folders, tools, body);
  }
  // A summary built only from this Task's records. Every sentence cites the
  // artifact it comes from; opening a citation shows that artifact's first
  // lines. Nothing here is generated by a model.
  function recordSummary(t, steps, arts) {
    const by = new Map(steps.map(x => [x.id, x]));
    const art = n => arts.find(a => a.name === n);
    const sources = [];
    const cite = (name, label) => { const a = art(name); if (!a) return null; let i = sources.findIndex(x => x.name === name); if (i < 0) { sources.push({ name, label, a }); i = sources.length - 1; } return i + 1; };
    const rp = by.get('reproduce'), vf = by.get('verify'), fin = by.get('source-final-status');
    const ex = x => (x && x.receipt && Number.isInteger(x.receipt.exit_code) ? 'exit ' + x.receipt.exit_code : null);
    const sents = [];
    if (rp && rp.receipt) sents.push({ text: '修正前の検証は' + (ex(rp) ? ' ' + ex(rp) + ' で' : '') + (rp.status === 'done' ? '期待どおり失敗しました。' : '期待と異なる結果でした。'), c: [cite('reproduce.stdout', '修正前の出力'), cite('reproduce.stderr', '修正前のエラー出力')] });
    const cycled = KagiroiView.cycleSentence(t, steps);
    if (cycled) sents.push({ text: cycled, c: [cite('development-cycle.json', 'cycleの記録'), cite('gate-timing-report.json', 'gateのtiming report')] });
    if (vf && vf.receipt) sents.push({ text: 'patchを適用した隔離コピーで同じ検証が' + (ex(vf) ? ' ' + ex(vf) + ' で' : '') + (vf.status === 'done' ? '成功しました。' : '成功しませんでした。'), c: [cite('verify.stdout', '修正後の出力'), cite('verify.stderr', '修正後のエラー出力')] });
    if (art('review.diff')) sents.push({ text: '検証後の差分を作成しました。', c: [cite('review.diff', '検証後の差分')] });
    if (fin && fin.receipt) sents.push({ text: fin.status === 'done' ? '原本repositoryは変更されていないことを最後に確認しました。' : '原本の保全を確認できていません。', c: [] });
    if (!sents.length) sents.push({ text: 'まだ要約できる記録がありません。工程の記録が届くと、ここに出典つきで並べます。', c: [] });
    const open = (S.ui.citeOpen || {})[t.task_id] || null;
    const setOpen = n => { S.ui.citeOpen = S.ui.citeOpen || {}; S.ui.citeOpen[t.task_id] = open === n ? null : n; update(); };
    const glyph = (src, i) => h('span', { class: 'cac-glyph' + (src.name.startsWith('verify') ? ' green' : ''), text: String(i + 1) });
    const text = h('p', { class: 'cac-p' }, sents.map(sn => {
      const cs = sn.c.filter(Boolean);
      return h('span', { class: 'cac-seg', data: open && cs.includes(open) ? { hl: '' } : open ? { dim: '' } : {} }, sn.text, cs.map(n => h('button', { type: 'button', class: 'cac-marker', 'aria-expanded': open === n ? 'true' : 'false', data: open === n ? { lit: '' } : {}, title: sources[n - 1].label, on: { click: () => setOpen(n) } }, String(n))));
    }));
    let preview = null;
    if (open && sources[open - 1]) {
      const src = sources[open - 1], tx = textOf(t.task_id, src.a);
      const lines = tx.loading ? null : tx.error ? null : String(tx.text || '').split('\n').filter(l => l.trim()).slice(0, 4);
      preview = h('div', { class: 'cac-fold' }, h('div', { class: 'cac-preview' },
        h('div', { class: 'cac-pv-head' }, glyph(src, open - 1), h('span', { class: 'cac-pv-meta' }, h('span', { class: 'mono', text: src.name }), h('span', { class: 'muted', text: ' · ' + fmtBytes(src.a.bytes || 0) })), h('span', { class: 'grow' }), h('button', { type: 'button', class: 'cac-close', 'aria-label': '閉じる', on: { click: () => setOpen(open) } }, icon('x', 14))),
        h('div', { class: 'cac-pv-title', text: src.label }),
        h('blockquote', { class: 'cac-quote' }, tx.loading ? skeleton(2, 'sk-line') : tx.error ? '読み取れません: ' + tx.error : lines.length ? lines.map(l => h('div', { class: 'mono', text: l.slice(0, 160) })) : '（出力は空です）'),
        h('div', { class: 'cac-pv-actions' }, h('a', { class: 'cac-btn main', href: '/artifacts/' + enc(t.task_id) + '/' + enc(src.name), target: '_blank', rel: 'noreferrer' }, icon('external', 13), '原本を開く'), h('button', { type: 'button', class: 'cac-btn', on: { click: () => copy((lines || []).join('\n'), '引用') } }, icon('copy', 13), '引用をコピー'))));
    }
    const plain = sents.map(x => x.text).join('');
    return h('section', { class: 'cac', 'aria-label': '記録からの要約' },
      h('div', { class: 'cac-body' },
        h('div', { class: 'cac-head' }, h('span', { class: 'cac-stack' }, sources.slice(0, 4).map(glyph)), h('span', { class: 'cac-meta', text: sources.length + ' 件の記録 · 記録から組み立てた要約（生成AIではありません）' })),
        h('div', { class: 'cac-text' }, text),
        sources.length ? h('div', { class: 'cac-chips' }, sources.map((src, i) => h('button', { type: 'button', class: 'cac-chip', 'aria-expanded': open === i + 1 ? 'true' : 'false', data: open === i + 1 ? { lit: '' } : open ? { dim: '' } : {}, on: { click: () => setOpen(i + 1) } }, glyph(src, i), h('span', { class: 'cac-chip-name', text: src.label })))) : null,
        preview),
      h('div', { class: 'cac-foot' }, h('span', { class: 'cac-caption' }, '出典は ', h('b', { text: 'このTaskのartifact' }), ' だけです'), h('span', { class: 'grow' }),
        h('span', { class: 'mac' }, h('button', { type: 'button', class: 'mac-btn', title: '要約をコピー', 'aria-label': '要約をコピー', on: { click: e => { copy(plain, '要約'); const b = e.currentTarget; b.classList.add('done'); setTimeout(() => b.classList.remove('done'), 1400); } } }, icon('copy', 14, 'mac-i'), icon('check', 14, 'mac-ok')))));
  }
  // The run's plan with a steering box. The pipeline is fixed by the runtime,
  // so steps cannot be renamed, reordered or removed, and steering needs the
  // natural-language agent.
  function planCard(t, steps) {
    const KIND = { git: 'git', snapshot: 'snapshot', verifier: 'verifier' };
    const run = steps.find(x => x.status === 'running');
    const done = steps.filter(x => x.status === 'done').length;
    const live = run && !TERMINAL.has(t.state);
    return h('section', { class: 'apl', 'aria-label': '実行計画' },
      h('div', { class: 'apl-head' }, h('span', { class: 'apl-kicker' }, icon('plan', 13), '計画 · ' + steps.length + ' 工程（固定）'), h('b', { class: 'apl-title', text: t.request.intent })),
      h('ol', { class: 'apl-steps' }, steps.map((x, i) => h('li', { class: 'apl-step', data: { status: x.status } },
        h('span', { class: 'apl-num' }, x.status === 'done' ? icon('check', 12) : x.status === 'running' ? spinner(12) : x.status === 'fail' || x.status === 'warn' ? icon('x', 12) : String(i + 1)),
        h('span', { class: 'apl-body' }, h('span', { class: 'apl-name', text: x.label }), h('code', { class: 'apl-tool', text: KIND[x.kind] + '.' + x.id })),
        h('span', { class: 'apl-time num' }, x.status === 'running' && live ? liveTime(runSince('st:' + t.task_id + ':' + x.id, true)) : x.receipt && Number.isFinite(x.receipt.elapsed_ms) ? fmtMs(x.receipt.elapsed_ms) : '')))),
      h('div', { class: 'apl-foot' }, live ? spinner(12) : icon(done === steps.length ? 'check' : 'clock', 12), h('span', { text: live ? '実行中 · ' + (steps.indexOf(run) + 1) + ' / ' + steps.length : done + ' / ' + steps.length + ' 工程を記録' })),
      h('div', { class: 'ast' }, h('div', { class: 'ast-label' }, '実行中の追加指示', h('span', { class: 'pill', text: '未実装' })),
        h('div', { class: 'ast-hint', text: '実行中のTaskへ指示を足す操作は、受付・現在の実行への適用・次の実行への反映を区別して記録する必要があり、まだありません。内容を変えるときは、停止して新しい依頼を出します。' })));
  }
  // What the agent reported and ran, from the review record and its digest-
  // verified summary artifact. The agent's own words are not evidence: the
  // verified diff and the cargo result below are.
  function agentReportBlock(t, arts) {
    const review = Array.isArray(t.evidence) ? [...t.evidence].reverse().find(e => e && e.schema === 'kagiroi.task.review.v1') : null;
    const ev = review && review.agent && review.agent.events;
    const art = arts.find(a => a.name === 'agent-summary.txt');
    const text = art ? textOf(t.task_id, art) : null;
    const cmds = ev && Array.isArray(ev.commands) ? ev.commands : [];
    // The Claude adapter has no commands: its tool calls, with refusals.
    const tools = ev && Array.isArray(ev.tools) ? ev.tools : [];
    const refused = tools.filter(x => x.outcome !== 'ok').length;
    const who = agentOf(t);
    return h('section', { class: 'block', 'aria-label': who + 'の報告' },
      h('div', { class: 'block-head' }, icon('spark', 15), who + 'の報告', h('span', { class: 'meta', text: 'agentの自己申告です。成立の根拠は、検証済みの差分と' + (isCanonical(t) ? '正規cycle' : 'cargo test') + 'の記録です' })),
      h('div', { class: 'block-body agent-body' },
        !review && t.active_step === 'agent' ? liveAgentView(t) :
        !review ? h('p', { class: 'muted', text: groupOf(t) === 'running' ? who + 'の工程を待っています。終わると報告と差分をここに表示します。' : 'レビューの記録はまだありません。' }) :
        text && text.text ? h('pre', { class: 'agent-report', text: text.text.trim() || '（報告なし）' }) : text && text.loading ? skeleton(2) : h('p', { class: 'muted', text: text && text.error ? '報告を読み取れません（' + text.error + '）' : '報告はありません' }),
        tools.length ? h('details', { class: 'agent-cmds' }, h('summary', { text: who + 'の道具の呼び出し ' + tools.length + ' 件' + (refused ? '（うち拒否 ' + refused + ' 件）' : '') + ' · コマンドは実行できません' }),
          h('ul', null, tools.map(c => h('li', null, h('code', { text: (c.tool || '') + (c.path ? ' ' + c.path : '') }), h('span', { class: 'muted', text: c.outcome === 'ok' ? '' : ' · 拒否: ' + (c.reason || '理由なし') }))))) : null,
        cmds.length ? h('details', { class: 'agent-cmds' }, h('summary', { text: who + 'が実行したコマンド ' + cmds.length + ' 件（sandbox内）' }),
          h('ul', null, cmds.map(c => h('li', null, h('code', { text: c.command || '' }), h('span', { class: 'muted', text: ' · exit ' + (c.exit_code == null ? '—' : c.exit_code) }))))) : null,
        review && review.changed_paths ? h('p', { class: 'muted', text: '変更されたファイル: ' + review.changed_paths.join(', ') + ' · 範囲: ' + (review.path_scope || []).join(', ') }) : null));
  }
  // What the agent is doing now, from its unrecorded output, read the
  // adapter's way by the view model. The view is labelled as unrecorded; the
  // recorded artifact replaces it when the step ends.
  function liveAgentView(t) {
    const live = S.live && S.live.id === t.task_id ? S.live : null;
    const last = KagiroiView.agentLive(KagiroiView.adapterOfTask(t), live ? live.tail : '');
    const who = agentOf(t);
    return h('div', { class: 'agent-live', 'aria-live': 'polite' },
      h('div', { class: 'agent-live-head' }, spinner(13), h('b', { text: who + 'が作業中' }), liveTime(runSince('agent:' + t.task_id, true)), h('span', { class: 'muted', text: '· 未記録の実行中出力（工程の終了時に成果物として記録されます）' })),
      last.length ? h('ol', { class: 'agent-live-list' }, last.map(r => h('li', { class: 'al-' + r.k },
        h('span', { class: 'al-kind', text: { cmd: '$', msg: '›', file: '±', think: '…', tool: '→' }[r.k] }),
        h('span', { class: 'al-text', text: r.text.length > 240 ? r.text.slice(0, 240) + '…' : r.text }),
        r.st ? h('span', { class: 'muted', text: ' ' + r.st }) : null)))
        : h('p', { class: 'muted', text: live ? who + 'の最初の出力を待っています。' : '実行中の出力を取得しています。' }));
  }
  // ---- External AI: marks, 印 and the permit (許可証). State is always shape
  // and word first, then colour; every fact carries how it is known.
  const svgBox = (size, box, cls) => svgEl('svg', { viewBox: box, width: size, height: size, class: cls || '', 'aria-hidden': 'true', focusable: 'false' });
  function mark(shape, tone, size) {
    const s = svgBox(size || 14, '0 0 16 16', 'ai-mark ' + shape + (tone ? ' ' + tone : ''));
    const put = (tag, attrs) => s.append(svgEl(tag, attrs));
    if (shape === 'disc') put('circle', { cx: 8, cy: 8, r: 5, class: 'f' });
    else if (shape === 'solid') put('circle', { cx: 8, cy: 8, r: 4.6, class: 'f' });
    else if (shape === 'ring' || shape === 'faint') put('circle', { cx: 8, cy: 8, r: shape === 'ring' ? 4.6 : 3.6, class: 'l' });
    else if (shape === 'triangle') put('path', { d: 'M8 2.8 14 13H2z', class: 'f' });
    else if (shape === 'hatched') { put('rect', { x: 2.6, y: 2.6, width: 10.8, height: 10.8, rx: 1.6, class: 'l' }); put('path', { d: 'M3.4 8.6 8.6 3.4M3.4 12.6 12.6 3.4M7.4 12.6l5.2-5.2', class: 'l thin' }); }
    else if (shape === 'double') { put('circle', { cx: 8, cy: 8, r: 5.6, class: 'l' }); put('circle', { cx: 8, cy: 8, r: 2.6, class: 'l' }); }
    else if (shape === 'dash') put('path', { d: 'M3.5 8h9', class: 'l' });
    else if (shape === 'lock') { put('rect', { x: 4, y: 7.2, width: 8, height: 6, rx: 1.4, class: 'l' }); put('path', { d: 'M5.8 7V5.4a2.2 2.2 0 0 1 4.4 0V7', class: 'l' }); }
    else if (shape === 'check') { put('circle', { cx: 8, cy: 8, r: 6, class: 'f' }); put('path', { d: 'M5.3 8.2l1.8 1.8 3.6-3.8', class: 'cut' }); }
    else put('circle', { cx: 8, cy: 8, r: 4.8, class: 'l dots' });
    return s;
  }
  // How a fact is known: 確認 / あなた / 観測 / 申告, each with a hidden word.
  function glyph(kind) {
    const p = KagiroiView.PROVENANCE[kind];
    const s = svgBox(16, '0 0 16 16', 'ai-glyph ' + kind);
    const d = { confirmed: ['M8 1.9 3.2 3.7v3.6c0 3 2 5.2 4.8 6.4 2.8-1.2 4.8-3.4 4.8-6.4V3.7z', 'M5.8 7.8l1.6 1.6 2.9-3'], owner: ['M8 8.2a2.6 2.6 0 1 0 0-5.2 2.6 2.6 0 0 0 0 5.2z', 'M3.2 13.4c.5-2.4 2.4-3.7 4.8-3.7s4.3 1.3 4.8 3.7'],
      observed: ['M1.8 8S4 4 8 4s6.2 4 6.2 4-2.2 4-6.2 4-6.2-4-6.2-4z', 'M8 9.7a1.7 1.7 0 1 0 0-3.4 1.7 1.7 0 0 0 0 3.4z'], claimed: ['M2.6 3.4h10.8v7H7.2L4.2 13v-2.6H2.6z', 'M5.2 6.9h5.6'] }[kind];
    for (const path of d) s.append(svgEl('path', { d: path }));
    return h('span', { class: 'ai-prov', title: p.word + '＝' + p.note }, s, h('span', { class: 'sr', text: p.word + '：' }));
  }
  function stamp(tag, size) {
    const n = size || 40, s = svgBox(n, '0 0 40 40', 'ai-stamp');
    KagiroiView.stampDots(tag).forEach((row, r) => row.forEach((on, c) => { if (on) s.append(svgEl('circle', { cx: 8 + c * 6, cy: 8 + r * 6, r: 2.35 })); }));
    return h('span', { class: 'ai-stampbox', style: { '--n': n + 'px' }, title: '印 ' + (tag || '—') + '。許可証を見分けるための目印です。相手が本物かどうかは示しません。' }, s);
  }
  const prov = fact => h('li', { class: 'ai-fact ' + fact.mark }, glyph(fact.mark), h('span', null, marked(fact.text)));
  const provLegend = () => h('ul', { class: 'ai-legend', 'aria-label': '出どころの見かた' }, Object.entries(KagiroiView.PROVENANCE).map(([k, p]) => h('li', null, glyph(k), h('b', { text: p.word }), h('span', { text: p.note }))));
  const scopeText = p => (p.provider === KagiroiView.LOCAL_TEST_PROVIDER ? '模擬クライアント' : p.kind.label);
  // An automatic revocation stays red until its permit was opened once.
  const autoRevoked = p => /^revoked_/.test(p.state);
  const autoSeen = p => (S.ui.autoSeen || []).includes(p.key);
  const toneOf = p => (autoRevoked(p) && autoSeen(p) ? '' : p.tone);
  const stateChip = p => h('span', { class: 'kp-state ' + (toneOf(p) || 'plain') }, mark(p.shape, toneOf(p), 14), h('span', { text: p.stateLabel }));
  const penChip = p => h('span', { class: 'kp-pen' + (p.writer ? ' on' : '') }, p.writer ? icon('pen', 13) : icon('eye', 13), h('span', { text: p.penLabel }));
  const permitHref = p => '#/ai/p/' + enc(p.subject.slice(-12)) + '?task=' + enc(p.taskId);
  const permitName = p => p.name + '、印 ' + (p.tag || 'なし') + '、' + p.penLabel + '、' + p.stateLabel;
  function ladderView(ladder, now) {
    if (ladder.attached) return h('p', { class: 'kp-attached' }, icon('plug', 14), '同じ接続で参加しています。つながりの五段は、はじめの作業の許可証にあります。');
    return h('div', { class: 'kp-ladder' },
      h('ol', { 'aria-label': 'つながりの五段' }, ladder.rungs.map(r => h('li', { class: 'is-' + r.state + (r.ok ? ' ok' : ''), 'aria-current': r.state === 'now' ? 'step' : null },
        mark(r.ok ? 'disc' : r.state === 'done' ? 'solid' : r.state === 'now' ? 'ring' : 'faint', r.ok ? 'green' : r.state === 'now' ? 'blue' : '', 14),
        h('b', { text: r.label }), h('small', { text: r.at ? KagiroiView.whenOf(r.at, now) : r.text }), h('span', { class: 'sr', text: r.done ? '済み' : 'まだ' })))),
      h('p', { text: ladder.text }), ladder.readOnlyNote ? h('p', { class: 'muted', text: ladder.readOnlyNote }) : null);
  }
  function pathView(path, small) {
    const shape = { todo: ['faint', ''], now: ['ring', 'blue'], done: ['solid', ''], failed: ['ring', 'red'], old: ['ring', ''], waiting: ['triangle', 'amber'], unknown: ['hatched', 'red'] };
    return h('ol', { class: 'kp-path' + (small ? ' small' : ''), 'aria-label': '作業の道' }, path.map(s => h('li', { class: 'is-' + s.state, 'aria-current': s.state === 'now' ? 'step' : null },
      mark(shape[s.state][0], shape[s.state][1], small ? 12 : 14), h('b', { text: s.label }), h('small', { text: s.word }))));
  }
  function lastLine(p, now) {
    if (!p.last) return p.detail ? '記録された操作は、まだありません' : '確認しています';
    return p.last.text + '（記録 #' + p.last.sequence + (p.last.at ? '、' + KagiroiView.whenOf(p.last.at, now) : '') + '）';
  }
  const untilText = (p, now) => KagiroiView.whenOf(p.expiresAt, now) + (p.ended ? '' : ' まで');
  // The permit as it stands; `o.draft` draws the dotted outline of one that
  // grants nothing yet, `o.flat` leaves out the verbs (the signing sheet).
  function permitCard(p, o = {}) {
    const now = Date.now();
    const draft = !!o.draft, verbs = !draft && !o.flat;
    const cls = ['kp', draft ? 'draft' : '', p.practice ? 'practice' : '', p.ended ? 'ended' : '', p.state === 'lost' ? 'lost' : '', p.state === 'unreadable' ? 'unreadable' : '', o.flat ? 'flat' : '', p.writer ? 'writer' : ''].filter(Boolean).join(' ');
    const receipt = verbs && o.receipt !== false ? receiptFor(p) : null;
    const ids = verbs && p.ids ? (() => { const d = trackDetails(h('details', { class: 'kp-ids details-plain' }), 'kp-ids:' + p.key, false); d.append(h('summary', null, icon('chevD', 14, 'chev'), '技術的な識別子'), h('dl', { class: 'kp-idlist' }, Object.entries(p.ids).map(([k, v]) => [h('dt', { text: k }), h('dd', { class: 'mono', text: v || '—' })]))); return d; })() : null;
    const can = p.can ? h('ul', { class: 'kp-can' }, p.can.map(c => h('li', null, h('span', { class: 'kp-op' }, h('b', { text: c.label }), c.object ? h('span', null, marked(c.object)) : null), c.warn ? h('p', { class: 'kp-warn' }, mark('triangle', 'amber', 12), h('span', { text: c.warn })) : null)))
      : h('p', { class: 'muted', text: '確認しています' });
    const body = h('div', { class: 'kp-body' },
      p.practice ? h('p', { class: 'kp-ribbon' }, icon('flask', 13), '練習・模擬クライアント') : null,
      h('header', { class: 'kp-head' + (draft && !p.tag ? ' nostamp' : '') }, draft && !p.tag ? null : stamp(p.tag, 40),
        h('div', { class: 'kp-title' }, h(o.heading || 'h3', { id: o.titleId || null }, p.name ? marked(p.name) : '（名前はこれから）', glyph('owner')), h('span', { class: 'kp-sub', text: (p.tag ? '印 ' + p.tag + ' ・ ' : '') + scopeText(p) })),
        h('div', { class: 'kp-chips' }, penChip(p), stateChip(p))),
      p.facts.length ? h('ul', { class: 'kp-facts', 'aria-label': 'どう確かめたか' }, p.facts.map(prov)) : null,
      h('div', { class: 'kp-work' }, h('span', { class: 'kp-k', text: '作業' }), draft || o.flat || !p.taskId ? h('b', null, marked(p.work)) : h('a', { href: '#/tasks/' + enc(p.taskId) }, marked(p.work)), h('span', { class: 'pill outline', text: 'Mac側のみ' })),
      h('div', { class: 'kp-grants' }, h('section', null, h('h4', { text: 'できること' }), can), h('section', null, h('h4', { text: 'できないこと' }), p.cannot ? h('ul', { class: 'kp-cannot' }, p.cannot.map(x => h('li', { text: x }))) : h('p', { class: 'muted', text: '確認しています' }))),
      draft || o.flat || p.ended ? null : p.ladder.reached < 5 || p.ladder.attached ? ladderView(p.ladder, now) : null,
      draft || o.flat ? null : p.ladder.reached === 5 || p.ladder.attached || p.ended ? h('div', { class: 'kp-now' }, pathView(p.path), h('p', { class: 'kp-last' }, h('span', { class: 'kp-k', text: '直近の記録' }), lastLine(p, now))) : null,
      receipt, verbs && o.actions !== false ? permitActions(p) : null, ids);
    const stub = h('div', { class: 'kp-stub' },
      h('dl', null, h('dt', { text: 'いつまで' }), h('dd', { class: 'num', text: p.expiresAt ? untilText(p, now) : '—' }),
        draft || o.flat ? null : [h('dt', { text: '鍵' }), h('dd', { class: p.line.tone === 'amber' ? 'amber' : null, text: p.line.text }), p.offline && !p.ended ? h('dd', { class: 'kp-note', text: '取り消すまで、鍵を自動で更新し続けます。' }) : null]),
      draft ? h('p', { class: 'kp-draftnote', text: '下書き。まだ何も許していません' })
        : o.flat ? null : p.ended ? h('p', { class: 'kp-endnote', text: p.endedText })
        : p.state === 'unreadable' ? h('p', { class: 'kp-endnote red', text: 'この作業の記録を確かめられません。最後に確かめた内容だけを出しています。' })
        : h('div', { class: 'kp-stop' }, h('button', { class: 'btn stopbtn', type: 'button', 'aria-haspopup': 'dialog', 'aria-label': p.name + 'を止める', on: { click: e => openStop(e.currentTarget, p) } }, icon('stop', 14), h('span', { text: '止める' })), h('small', { text: '指紋は要りません' })),
      p.ended && p.actions.revokeKey && !draft && !o.flat ? btn('鍵も無効にする', { size: 'sm', icon: 'key', on: e => runStop('key', p, e.currentTarget) }) : null);
    if (p.state === 'lost' && !draft) stub.append(h('p', { class: 'kp-endnote', text: '最後に確認できたのは ' + (S.conn.at ? KagiroiView.clockOf(S.conn.at) : '—') + ' です。' }));
    return h('article', { class: cls, data: { key: p.key || '' }, 'aria-label': draft ? '許可証の下書き' : permitName(p) }, body, stub);
  }
  function permitActions(p) {
    const a = p.actions, out = [];
    if (a.undo) out.push(h('button', { class: 'btn danger', type: 'button', on: { click: e => runStop('key', p, e.currentTarget) } }, icon('x', 14), h('span', { text: '違う相手だった：取り消す' })));
    if (a.write) out.push(btn('書き込みを任せる（パスキー）', { icon: 'pen', on: () => openWriterSheet(p) }));
    if (a.handover) out.push(btn('交代する', { icon: 'updown', href: '#/tasks/' + enc(p.taskId) + '?tab=handover&to=' + enc(p.subject.slice(-12)) }));
    if (a.attach) out.push(btn('別の作業も任せる（パスキー）', { icon: 'plus', on: e => openAttach(e.currentTarget, p) }));
    if (a.change) out.push(btn('できることを変える', { variant: 'ghost', on: e => openChange(e.currentTarget, p) }));
    return out.length ? h('div', { class: 'kp-actions' }, out, a.write && p.ladder.reached < 4 && !p.ladder.attached ? h('p', { class: 'muted', text: 'まだ連絡は来ていません。任せても、最初の記録があるまで「書いている」とは出しません。' }) : null) : null;
  }
  // One line of the same permit: 76 px, the writer first. Enter opens it.
  function permitRow(p) {
    const now = Date.now();
    return h('article', { class: 'kp-row' + (p.practice ? ' practice' : '') + (p.ended ? ' ended' : '') + (p.state === 'lost' ? ' lost' : '') + (p.state === 'unreadable' ? ' unreadable' : '') + (p.writer ? ' writer' : ''), 'aria-label': permitName(p) },
      stamp(p.tag, 36),
      h('div', { class: 'kp-rowmain' },
        h('div', { class: 'kp-rowtop' }, h('a', { class: 'kp-open', href: permitHref(p) }, marked(p.name)), penChip(p), stateChip(p), p.practice ? h('span', { class: 'kp-tagline', text: '練習' }) : null),
        h('p', { class: 'kp-rowsub' }, h('span', null, marked(p.work)), h('span', { class: 'num', text: untilText(p, now) }), h('span', { text: p.last ? '記録 #' + p.last.sequence + ' ' + p.last.text : p.detail ? p.line.text : '確認しています' }))),
      p.ended ? (p.actions.revokeKey ? btn('鍵も無効にする', { size: 'sm', icon: 'key', on: e => runStop('key', p, e.currentTarget) }) : h('span', { class: 'kp-rowend', text: p.state === 'lost' ? '' : '終わり' }))
        : h('button', { class: 'btn stopbtn', type: 'button', 'aria-haspopup': 'dialog', 'aria-label': p.name + 'を止める', on: { click: e => openStop(e.currentTarget, p) } }, icon('stop', 14), h('span', { text: '止める' })));
  }
  // Arrow keys move between permits in a list; Enter opens the focused one.
  function permitList(list, label, receipts = true) {
    const box = h('div', { class: 'kp-list', role: 'list', 'aria-label': label }, list.map(p => h('div', { role: 'listitem' }, permitRow(p), receipts ? receiptFor(p, true) : null)));
    box.addEventListener('keydown', e => {
      if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
      const links = [...box.querySelectorAll('.kp-open')], at = links.findIndex(l => l.closest('[role=listitem]').contains(document.activeElement));
      if (at < 0) return;
      e.preventDefault();
      links[Math.max(0, Math.min(links.length - 1, at + (e.key === 'ArrowDown' ? 1 : -1)))].focus();
    });
    return box;
  }
  // ---- External AI: 止める and its receipt. Stopping takes no passkey and is
  // one click plus Enter away. The receipt is computed from the record every
  // time it is drawn; what this page keeps is only that it was asked.
  const stopsOf = p => S.air.stops.get(p.key) || [...S.air.stops.values()].find(s => s.level === 'key' && s.connectionId && s.connectionId === p.connectionId && s.taskIds.includes(p.taskId)) || null;
  function receiptModel(stop) {
    return KagiroiView.stopReceipt({ level: stop.level, subject: stop.subject, name: stop.name, provider: stop.provider, connection: connectionOf(stop.connectionId),
      afterSequence: stop.afterSequence, tasks: stop.taskIds.map(id => airTask(id)).filter(Boolean), answer: stop.answer, lost: stop.lost, refused: !!stop.refused, notRecorded: !!stop.notRecorded });
  }
  // A lost answer is settled by the record: done if it says so, else, once it
  // has been read again and eight seconds have passed, plainly not done.
  function settleLost() {
    for (const s of S.air.stops.values()) {
      if (!s.lost || S.conn.ok !== true) continue;
      const r = receiptModel(s);
      if (r.id !== 'lost') { s.lost = false; airChanged(); }
      else if (Date.now() - s.lostAt > KagiroiView.LOST_WAIT_MS && S.air.rosterAt > s.lostAt) { s.lost = false; s.notRecorded = true; airChanged(); }
    }
  }
  function receiptFor(p, compact) {
    const stop = stopsOf(p);
    return stop && (!compact || stop.key === p.key) ? receiptView(stop, p) : null;
  }
  function receiptView(stop, p) {
    const r = receiptModel(stop);
    const id = 'rcpt-' + stop.n;
    if (r.done && stop.level !== 'pen' && !stop.torn) { stop.torn = true; afterRender(() => { const el = document.getElementById(id); const card = el && el.closest('.kp'); if (card && !reduced()) card.classList.add('tear'); }); }
    const again = r.id === 'refused' || r.failed.length ? btn('もう一度', { size: 'sm', on: e => runStop(stop.level, stop.permit, e.currentTarget) }) : null;
    const wait = stop.taskIds.find(t => { const x = airTask(t); return x && !TERMINAL.has(x.state) && !x.cancel_requested; });
    const end = (r.checks || r.id === 'unconfirmed') && wait ? btn('作業を止める', { size: 'sm', variant: 'danger', on: async e => { e.currentTarget.disabled = true; try { await TaskApi.cancel(wait); } catch (err) { toast(refusal(err), 'error'); } await reread(stop.taskIds); } }) : null;
    return h('section', { class: 'rcpt ' + r.id + (r.tone ? ' ' + r.tone : ''), 'aria-labelledby': id, data: { verdict: r.id } },
      h('div', { class: 'rcpt-head' }, mark(r.done ? 'dash' : r.id === 'unconfirmed' ? 'double' : r.id === 'partial' ? 'triangle' : r.id === 'refused' ? 'hatched' : 'ring', r.tone || (r.done ? '' : 'blue'), 18),
        h('h4', { id, tabindex: '-1', data: { receipt: stop.key } }, r.nothing ? 'いまは何も動いていません。書き込みを止めました' : r.verdict),
        r.final ? iconBtn('x', '控えをしまう', () => { S.air.stops.delete(stop.key); S.air.stopsV++; airChanged(); update(); }) : null),
      stop.refused ? h('p', { class: 'rcpt-code', text: stop.refused }) : null,
      h('dl', null, r.lines.map(l => [h('dt', { text: l.label }), h('dd', { text: l.text })])),
      S.conn.ok === false ? h('p', { class: 'rcpt-code red', text: 'サーバーに届きません。止めたとは言えません。終わらせるには、サーバーを起動した端末で Ctrl+C を押します。' }) : null,
      again || end ? h('div', { class: 'rcpt-acts' }, again, end) : null,
      h('p', { class: 'rcpt-foot', text: r.footnote }));
  }
  // The same receipt from the record alone, for a permit that ended before
  // this page was opened.
  function recordedReceipt(p) {
    if (!p.ended || !/^(revoked|removed)/.test(p.state)) return null;
    const conn = connectionOf(p.connectionId);
    const stop = { n: 'rec-' + p.subject.slice(-6), key: 'rec:' + p.key, level: /^revoked/.test(p.state) ? 'key' : 'task', subject: p.subject, name: p.name, provider: p.provider, connectionId: p.connectionId, taskIds: conn && /^revoked/.test(p.state) ? conn.tasks || [p.taskId] : [p.taskId], answer: null, permit: p, torn: true };
    const view = receiptView(stop, p);
    const close = view.querySelector('.rcpt-head .icon-btn');
    if (close) close.remove();
    return view;
  }
  function focusReceipt(key) {
    requestAnimationFrame(() => { const el = [...document.querySelectorAll('[data-receipt]')].find(x => x.dataset.receipt === key && x.offsetParent !== null); if (el) { el.focus({ preventScroll: true }); el.scrollIntoView({ block: 'nearest', behavior: reduced() ? 'auto' : 'smooth' }); } });
  }
  let stopCount = 0;
  async function runStop(level, p, anchor) {
    closeOverlay();
    const conn = connectionOf(p.connectionId);
    const taskIds = level === 'key' && conn ? [...new Set((conn.tasks || []).concat(p.taskId))] : [p.taskId];
    const stop = { n: ++stopCount, key: p.key, level, subject: p.subject, name: p.name, provider: p.provider, connectionId: p.connectionId, taskIds, at: Date.now(), answer: null, lost: false, refused: null, notRecorded: false, permit: p, torn: false };
    stop.afterSequence = Object.fromEntries(taskIds.map(id => {
      const events = airTask(id)?.events || [];
      return [id, events.length ? events[events.length - 1].sequence : 0];
    }));
    S.air.stops.set(p.key, stop); S.air.stopsV++;
    if (anchor) anchor.disabled = true;
    say(p.name + 'を止めています');
    airChanged(); update(); focusReceipt(p.key);
    try {
      stop.answer = level === 'pen' ? await TaskApi.clearWriter(p.taskId) : level === 'task' ? await TaskApi.revokeResident(p.taskId, p.subject) : await TaskApi.revokeConnection(p.connectionId);
    } catch (e) {
      const l = KagiroiView.lostAnswer(e);
      if (l.lost) { stop.lost = true; stop.lostAt = Date.now(); } else stop.refused = '理由の符号: ' + (l.code || '不明');
    }
    airChanged();
    await reread(taskIds);
    const r = receiptModel(stop);
    if (r.id === 'unconfirmed' || r.id === 'refused' || r.id === 'partial') shout(r.verdict); else say(r.verdict);
    focusReceipt(p.key);
  }
  function openStop(anchor, p) {
    const levels = KagiroiView.stopLevelsOf(p);
    const pre = KagiroiView.stopDefault(p);
    const group = 'stop-' + (++stopCount);
    const conn = connectionOf(p.connectionId);
    const radios = levels.map(l => {
      const radio = h('input', { type: 'radio', name: group, value: l.id, checked: l.id === pre ? true : null });
      return { l, radio, el: h('label', { class: 'stoprow' }, radio, h('span', null, h('b', { text: l.title }), h('small', { text: l.text + (l.id === 'key' && conn && (conn.tasks || []).length > 1 ? '（作業 ' + conn.tasks.length + '件）' : '') }), h('small', { class: 'back', text: l.back }))) };
    });
    const go = btn('止める', { variant: 'primary', icon: 'stop', on: () => runStop((radios.find(r => r.radio.checked) || radios[0]).l.id, p) });
    const panel = h('div', { class: 'airpop stoppop', role: 'dialog', 'aria-modal': 'true', 'aria-label': p.name + 'を止める' },
      h('div', { class: 'stoppop-head' }, stamp(p.tag, 28), h('div', null, h('b', null, marked(p.name), 'を止める'), h('small', { text: '指紋は要りません。止めるのはいつでもできます。' }))),
      h('div', { class: 'stoprows', role: 'radiogroup', 'aria-label': 'どこまで止めるか' }, radios.map(r => r.el)),
      p.running && p.running.open.length ? h('p', { class: 'stoppop-note', text: '動いている処理が ' + p.running.open.length + '件あります。止まったことを確かめてから、そう書きます。' }) : null,
      S.conn.ok === false ? h('p', { class: 'stoppop-note red', text: 'サーバーに届きません。止めたとは言えません。終わらせるには、サーバーを起動した端末で Ctrl+C を押します。' }) : null,
      h('div', { class: 'stoppop-acts' }, btn('やめる', { on: closeOverlay }), go));
    trapFocus(panel);
    popover(anchor, panel, { align: 'right', width: Math.min(420, innerWidth - 16), height: 340, focus: go, items: 'input[type=radio]' });
  }
  // すべて止める: both verbs run in the server, so they finish even if this
  // page is closed. What they would reach is said in numbers first, and each
  // item's own result after.
  function openStopAll(anchor) {
    const r = S.air.roster || {}, all = permits(), conns = (r.connections || []).filter(c => !c.revoked);
    const inv = (r.invitations || []).filter(i => i.state === 'open').length, adm = (r.admissions || []).length;
    const open = all.living.reduce((n, p) => n + (p.running ? p.running.open.length : 0), 0);
    const closed = reach().id === 'closed';
    const group = 'stopall-' + (++stopCount);
    const rows = [['close', '入口を閉じる', 'だれも新しい操作をできません。許可証は残ります。開けるのは、次の起動です。', '許可証 ' + all.living.length + '枚はそのまま' + (closed ? '・もう閉じています' : '')],
      ['revoke', 'すべて取り消す', '招待・申請・鍵を終わらせます。戻すには、一人ずつ招待します。', '招待 ' + inv + '件・申請 ' + adm + '件・鍵 ' + conns.length + '本']];
    const radios = rows.map(([id, title, text, count], i) => {
      const radio = h('input', { type: 'radio', name: group, value: id, checked: (closed ? i === 1 : i === 0) ? true : null, disabled: closed && id === 'close' ? true : null });
      return { id, radio, el: h('label', { class: 'stoprow' }, radio, h('span', null, h('b', { text: title }), h('small', { text }), h('small', { class: 'back', text: count }))) };
    });
    const go = btn('すべて止める', { variant: 'destructive', icon: 'stop', on: () => { closeOverlay(); runStopAll((radios.find(x => x.radio.checked) || radios[0]).id); } });
    const panel = h('div', { class: 'airpop stoppop', role: 'dialog', 'aria-modal': 'true', 'aria-label': 'すべて止める' },
      h('div', { class: 'stoppop-head' }, icon('stop', 18), h('div', null, h('b', { text: 'すべて止める' }), h('small', { text: '指紋は要りません。' }))),
      h('div', { class: 'stoprows', role: 'radiogroup', 'aria-label': '止めかた' }, radios.map(x => x.el)),
      open ? h('p', { class: 'stoppop-note', text: '動いている処理が ' + open + '件あります。入口を閉じても、始まったものは続きます。' }) : null,
      h('div', { class: 'stoppop-acts' }, btn('やめる', { on: closeOverlay }), go));
    trapFocus(panel);
    popover(anchor, panel, { align: 'right', width: Math.min(420, innerWidth - 16), height: 320, focus: go, items: 'input[type=radio]:not(:disabled)' });
  }
  async function runStopAll(kind) {
    const run = { kind, at: Date.now(), lines: null, lost: false, refused: null, complete: null };
    S.air.stopAll = run;
    airChanged(); update();
    try {
      const a = kind === 'close' ? await TaskApi.closeEntrance() : await TaskApi.revokeAll();
      const name = id => { const t = (S.tasks || []).find(x => x.task_id === id); return t ? KagiroiView.titleOf(t.request.intent) : '作業'; };
      if (kind === 'close') { run.lines = []; run.closedAt = a.closed_unix_ms; }
      else {
        run.complete = a.complete === true;
        const ok = t => ['revoked', 'not_active', 'task_terminal'].includes(t.outcome);
        run.lines = [].concat(
          (a.invitations || []).map(i => ({ ok: i.outcome === 'cancelled', text: '招待: ' + (i.outcome === 'cancelled' ? '取り消しました' : '取り消せませんでした') })),
          (a.admissions || []).map(x => ({ ok: x.outcome === 'denied', text: '申請: ' + (x.outcome === 'denied' ? '断りました' : '記録の途中で、断れませんでした') })),
          (a.connections || []).map(c => ({ ok: c.tokens_revoked === true && (c.tasks || []).every(ok), text: (c.display_name || '名前の記録なし') + ': ' + (c.tokens_revoked ? '鍵を無効にしました' : '鍵を無効にできませんでした') + ((c.tasks || []).filter(t => !ok(t)).length ? '。許可が残った作業: ' + c.tasks.filter(t => !ok(t)).map(t => name(t.task_id)).join('、') : '') })));
        if (a.connections_error) run.lines.push({ ok: false, text: '接続の一覧を読めませんでした（' + a.connections_error + '）。取り消せていない鍵があるかもしれません' });
        if (!run.lines.length) run.lines = [{ ok: true, text: '取り消すものはありませんでした' }];
      }
    } catch (e) {
      const l = KagiroiView.lostAnswer(e);
      if (l.lost) run.lost = true; else run.refused = l.text + '（' + (l.code || '不明') + '）';
    }
    airChanged();
    await reread(airTasksAll().filter(t => (t.external.residents || []).length).map(t => t.task_id).slice(-AIR_DETAILS));
    requestAnimationFrame(() => { const el = document.querySelector('[data-receipt="all"]'); if (el) el.focus(); });
  }
  function stopAllView() {
    const run = S.air.stopAll;
    if (!run) return null;
    const all = permits(), open = all.living.concat(all.ended).filter(p => p.running && p.running.open.length);
    const loose = all.living.concat(all.ended).filter(p => p.running && p.running.unconfirmed.length);
    const closed = reach().id === 'closed';
    const settled = run.kind === 'close' ? closed : !((S.air.roster && S.air.roster.connections) || []).some(c => !c.revoked);
    const verdict = run.refused ? run.refused : run.lost ? (settled ? (run.kind === 'close' ? '入口を閉じていました' : 'すべての鍵を無効にしていました') : '返事がありません。記録を確かめています')
      : !run.lines ? '止めています' : loose.length ? '止まったと確認できません' : run.kind === 'close' ? '入口を閉じました（' + KagiroiView.clockOf(run.closedAt) + '）' : run.complete && !open.length ? '止まりました' : run.complete ? '止めています' : '一部が残っています';
    const bad = run.refused || verdict === '一部が残っています' || loose.length;
    return h('section', { class: 'rcpt all' + (bad ? ' amber' : ''), 'aria-label': 'すべて止めた控え' },
      h('div', { class: 'rcpt-head' }, mark(loose.length ? 'double' : bad ? 'triangle' : run.lines ? 'dash' : 'ring', loose.length ? 'red' : bad ? 'amber' : '', 18), h('h4', { tabindex: '-1', data: { receipt: 'all' }, text: verdict }), iconBtn('x', '控えをしまう', () => { S.air.stopAll = null; airChanged(); update(); })),
      run.lines && run.lines.length ? h('ul', { class: 'rcpt-list' }, run.lines.map(l => h('li', null, mark(l.ok ? 'dash' : 'triangle', l.ok ? '' : 'amber', 12), h('span', { text: l.text })))) : null,
      open.length ? h('div', { class: 'rcpt-acts' }, h('span', { text: '動いている処理' + open.length + '件は続いています。' }), btn('これも止める', { size: 'sm', variant: 'danger', on: async e => {
        e.currentTarget.disabled = true;
        const ids = [...new Set(open.map(p => p.taskId))];
        for (const id of ids) { try { await TaskApi.cancel(id); } catch (err) { toast(refusal(err), 'error'); } }
        await reread(ids);
      } })) : null,
      run.kind === 'revoke' && !run.complete && run.lines ? h('div', { class: 'rcpt-acts' }, btn('もう一度', { size: 'sm', on: () => runStopAll('revoke') })) : null,
      h('p', { class: 'rcpt-foot', text: run.kind === 'close' ? '開けるのは、次の起動です。説明だけは、だれでも読めます。' : '相手の側の登録は、Kagiroiからは消せません。相手（ChatGPT、Muse、Claude Codeなど）の設定で消してください。' }));
  }
  // A refusal in words: what the server refused left the record as it was; a
  // lost answer never says so.
  function refusal(e) {
    const known = presenceText(e);
    if (known) return known;
    const l = KagiroiView.lostAnswer(e);
    return l.text + (l.code ? '（' + l.code + (l.detail ? ': ' + l.detail : '') + '）' : '');
  }
  // One polite and one assertive region for the whole page.
  let SAY = null, SHOUT = null;
  function say(text) { if (!SAY) { SAY = h('div', { class: 'sr', role: 'status', 'aria-live': 'polite' }); document.body.append(SAY); } if (SAY.textContent !== text) SAY.textContent = text; }
  function shout(text) { if (!SHOUT) { SHOUT = h('div', { class: 'sr', role: 'alert' }); document.body.append(SHOUT); } SHOUT.textContent = ''; requestAnimationFrame(() => { SHOUT.textContent = text; }); }
  // ---- External AI: 署名の紙, the only place that starts an owner's パスキー
  // for 参加, 書き込み and 反映. The paper restates what the server lists right
  // now; what it lists is read again and compared before the challenge, and
  // an answer that never came is settled by the record, never by a guess.
  const SIGN_INERT_MS = 600;
  let sheetOpen = null;
  function openSheet(o) {
    let paper = o.paper(), busy = false, closed = false, timer = 0, until = 0;
    const title = h('h2', { id: 'sign-title', tabindex: '-1' });
    const body = h('div', { class: 'sign-body' });
    const two = h('dl', { class: 'sign-two' });
    const msg = h('p', { class: 'sign-msg', role: 'status', 'aria-live': 'polite' });
    const count = h('span', { class: 'sign-count num', 'aria-label': '残り時間', hidden: true });
    const ok = btn(paper.sheet.confirm, { variant: 'primary', icon: 'key' });
    const cancel = btn('やめる', { on: closeOverlay });
    const inert = () => { ok.disabled = true; const at = paper; setTimeout(() => { if (!closed && !busy && at === paper && o.ready !== false) ok.disabled = o.allowed ? !o.allowed() : false; }, SIGN_INERT_MS); };
    const paint = () => {
      const s = paper.sheet;
      title.textContent = s.title;
      ok.lastChild.textContent = s.confirm;
      two.replaceChildren(h('dt', null, mark('ring', 'blue', 14), 'これで始まること'), h('dd', { text: s.begins }), h('dt', null, mark('dash', '', 14), 'これでは始まらないこと'), h('dd', { text: s.notBegins }));
      body.replaceChildren(...[].concat(paper.body,
        s.more ? h('p', { class: 'sign-more', text: s.more }) : [], (s.warnings || []).map(w => h('p', { class: 'kp-warn' }, mark('triangle', 'amber', 12), h('span', { text: w })))).flat().filter(Boolean));
      inert();
    };
    const setMsg = (text, tone) => { msg.className = 'sign-msg' + (tone ? ' ' + tone : ''); msg.replaceChildren(text); };
    const stopClock = () => { clearInterval(timer); count.hidden = true; };
    const onChallenge = ms => {
      until = Date.now() + Math.min(Number(ms) || 120000, 120000);
      count.hidden = false;
      const tick = () => { count.textContent = KagiroiView.timeLeft(until - Date.now()); };
      tick(); timer = setInterval(tick, 1000);
    };
    async function lost() {
      setMsg('返事がありません。' + (paper.sheet.kind === 'admit' || paper.sheet.kind === 'attach' ? '許可されたかどうかを' : '受け付けられたかどうかを') + '、記録で確かめています。');
      const started = Date.now();
      for (;;) {
        if (closed) return;
        let r = 'unknown';
        try { r = await o.settle(); } catch (_) { r = 'unknown'; }
        if (r === 'done') { setMsg(paper.sheet.lost[0], 'ok'); say(paper.sheet.lost[0]); setTimeout(() => { if (!closed) { closeOverlay(); o.done(null); } }, 900); return; }
        if (r === 'not' && Date.now() - started > 1500) { busy = false; setMsg(paper.sheet.lost[1]); inert(); return; }
        if (Date.now() - started > KagiroiView.LOST_WAIT_MS) { setMsg(paper.sheet.lost[2] + '。記録が読めるまで、このボタンは使えません。', 'amber'); shout(paper.sheet.lost[2]); }
        await new Promise(next => setTimeout(next, 1000));
      }
    }
    ok.addEventListener('click', async () => {
      if (busy || ok.disabled) return;
      const page = TaskApi.passkeyPage();
      if (paper.sheet.note && !page.ok) { setMsg('', 'error'); msg.replaceChildren('この住所ではパスキーを使えません。', ' ', h('a', { href: page.url, text: 'localhostで開き直す' })); return; }
      busy = true; ok.disabled = true; setMsg('内容を読み直しています…');
      try {
        const now = await o.recheck();
        if (!now) { setMsg('別の画面で決まりました。', 'amber'); return; }
        if (now.changed) { paper = o.paper(); busy = false; paint(); setMsg('内容が変わりました。もう一度読んでください。', 'amber'); shout('内容が変わりました。もう一度読んでください。'); title.focus(); return; }
        setMsg(paper.sheet.note ? 'パスキー を待っています…' : '受付を待っています…');
        const answer = await o.run(onChallenge, now);
        stopClock();
        closeOverlay();
        o.done(answer);
      } catch (e) {
        stopClock();
        const l = KagiroiView.lostAnswer(e);
        if (l.lost && e.duringRun !== false) { await lost(); return; }
        busy = false;
        const code = e && e.message;
        if (code === 'presence_cancelled') setMsg(until && Date.now() >= until - 500 ? '時間が切れました。もう一度押してください。' : '指紋の確認をやめました。何も許可していません。', 'amber');
        else if (/^oauth_confirmation_/.test(code || '')) { setMsg('6文字が一致しません。何も許可していません。', 'error'); shout('6文字が一致しません。何も許可していません。'); }
        else if (code === 'provider_not_allowed_for_loopback') setMsg('この申請にクラウドの提供元は選べません。何も許可していません。', 'error');
        else if (code === 'provider_requires_loopback') setMsg('このMacのAIを選べるのは、許可の行き先がこのMacのときだけです。何も許可していません。', 'error');
        else if (code === 'entrance_closed') setMsg('入口を閉じています。開くのは、次の起動です。何も許可していません。', 'amber');
        else if (code === 'connection_revoked_meanwhile') setMsg('許可の途中で、この接続が取り消されました。許可はすぐに取り消しました。', 'amber');
        else setMsg(refusal(e), 'error');
        until = 0;
        inert();
      }
    });
    const dlg = h('div', { class: 'signsheet', role: 'dialog', 'aria-modal': 'true', 'aria-labelledby': 'sign-title' },
      h('header', { class: 'sign-head' }, title, count), body,
      h('footer', { class: 'sign-foot' }, two, paper.sheet.note ? h('p', { class: 'sign-note' }, icon('key', 14), h('span', { text: paper.sheet.note })) : null, msg, h('div', { class: 'acts' }, cancel, ok)));
    trapFocus(dlg);
    paint();
    openOverlay([h('div', { class: 'scrim', on: { click: () => { if (!busy) closeOverlay(); } } }), h('div', { class: 'sheet-wrap' }, dlg)], title, () => { closed = true; sheetOpen = null; stopClock(); if (o.closed) o.closed(); });
    sheetOpen = { setReady: () => { if (!busy && !closed) ok.disabled = o.allowed ? !o.allowed() : false; } };
  }
  const workOf = t => (t && t.request && t.request.work) || {};
  // A permit that is not one yet: the same places, dotted, no verb.
  function draftPermit(o) {
    const work = o.work || {};
    const provider = o.provider || null;
    return { key: '', taskId: null, tag: o.tag || null, name: o.name || '', provider, practice: provider === KagiroiView.LOCAL_TEST_PROVIDER, kind: KagiroiView.residentExecutor({ provider }), writer: false, penLabel: '読むだけ', canWrite: o.role === 'writer',
      state: 'draft', stateLabel: o.stateLabel || '下書き', shape: 'ring', tone: '', ended: false, facts: o.facts || [], work: o.title || '（まだ決めていません）', can: KagiroiView.canOf(o.operations || [], work), cannot: KagiroiView.cannotOf(o.operations || []),
      expiresAt: o.expiresAt || null, line: { text: '', tone: '' }, offline: !!o.offline, ladder: { reached: 0, rungs: [], attached: false }, path: [], last: null, detail: true, actions: {} };
  }
  function admitPaper(row, approval, conn) {
    const t = airTask(row.taskId), work = workOf(t);
    const facts = [{ mark: 'owner', text: approval.provider === KagiroiView.LOCAL_TEST_PROVIDER ? '模擬クライアント（あなたの選択）' : '提供元は未確認（あなたの選択: ' + (KagiroiView.RESIDENT_PROVIDERS.find(p => p.id === approval.provider) || {}).label + '）' }];
    if (row.redirectHost) facts.push({ mark: 'observed', text: '行き先 ' + row.redirectHost + (KagiroiView.loopbackHost(row.redirectHost) ? '（このMac）' : '') });
    if (row.name) facts.push({ mark: 'claimed', text: '名乗った名前 ' + row.name });
    const p = draftPermit({ name: approval.display_name, provider: approval.provider, role: row.role, operations: row.operationIds, work, title: t ? KagiroiView.titleOf(t.request.intent) : '作業', expiresAt: row.grantExpiresAt, offline: row.offline, facts, tag: KagiroiView.tagOf(row.ids.subject_id), stateLabel: conn ? '任せる前' : '申請中' });
    return { sheet: KagiroiView.signingSheet(row.via === 'attach' ? 'attach' : 'admit', { name: approval.display_name, operations: row.operationIds, via: row.via, offline: row.offline }), body: permitCard(p, { flat: true, heading: 'h3' }) };
  }
  const listedRow = id => { const a = (S.air.admissions || []).find(x => x.admission_id === id); return a ? KagiroiView.admissionsOf([a], airTask(a.task_id) || (S.tasks || []).find(t => t.task_id === a.task_id))[0] || null : null; };
  // 参加: the binding is the server's, read again before the challenge, and
  // the six characters the owner typed go along (the server compares them).
  function openAdmitSheet(row, approval, typed) {
    let shown = row;
    openSheet({
      paper: () => admitPaper(shown, approval),
      recheck: async () => {
        await loadAdmissions();
        if (S.air.admissionsErr) throw S.air.admissionsErr;
        const now = listedRow(row.id);
        if (!now) return null;
        if (!now.canApprove) throw Object.assign(new Error('admission_not_approvable'), { kind: 'http', detail: now.approveNote });
        const same = KagiroiView.admissionUnchanged(now, shown);
        shown = same ? shown : now;
        return { changed: !same, row: now };
      },
      run: (onChallenge, now) => TaskApi.admitResident(row.id, now.row.request, Object.assign({}, approval, row.via === 'oauth' ? { oauth_confirmation: typed } : {}), onChallenge),
      settle: async () => {
        const d = await TaskApi.get(row.taskId);
        const r = ((d.task.external || {}).residents || []).find(x => x.subject_id === row.ids.subject_id);
        if (r && r.state === 'active') return 'done';
        const a = (await TaskApi.admissions()).admissions || [];
        return a.some(x => x.admission_id === row.id) ? 'not' : 'unknown';
      },
      done: async () => {
        for (const k of [...S.kept.keys()]) if (k.startsWith('match:' + row.id)) S.kept.delete(k);
        S.air.match.delete(row.id);
        say(approval.display_name + 'を参加させました。');
        toast(approval.display_name + 'を許可しました', 'plain', row.via === 'oauth' ? 'ブラウザの待ちの画面が、相手のところへ戻ります' : null);
        const kind = S.route.name === 'ai' && S.route.params.page === 'new' ? S.route.params.kind : null;
        if (row.via !== 'attach') {
          const chosen = KagiroiView.guideKindOf({ provider: approval.provider, onThisMac: row.redirectHost ? KagiroiView.loopbackHost(row.redirectHost) : null });
          if (kind !== chosen || S.route.query.get('task') !== row.taskId) go('#/ai/new/' + chosen + '?task=' + enc(row.taskId));
        }
        await reread([row.taskId]);
      },
    });
  }
  // 書き込み: the pen goes to one AI at a time.
  function openWriterSheet(p) {
    const t0 = airTask(p.taskId);
    const of = t => ({ epoch: t.external.writer_epoch, holder: t.external.writer || null, state: t.state });
    let shown = of(t0), task = t0;
    const nameOf = subject => { const r = ((task.external || {}).residents || []).find(x => x.subject_id === subject); return r ? r.display_name : null; };
    openSheet({
      paper: () => {
        const sheet = KagiroiView.signingSheet('write', { name: p.name, operations: p.operations || [], holder: nameOf(shown.holder) });
        return { sheet, body: [h('div', { class: 'sign-pen' }, h('div', { class: 'from' }, h('small', { text: 'いま' }), h('b', null, marked(sheet.before))), h('span', { class: 'rail', 'aria-hidden': 'true' }, icon('pen', 16)), h('div', { class: 'to' }, stamp(p.tag, 28), h('div', null, h('small', { text: 'これから' }), h('b', null, marked(sheet.after))))),
          h('p', { class: 'sign-work' }, h('span', { class: 'kp-k', text: '作業' }), h('b', null, marked(p.work)), h('span', { class: 'pill outline', text: 'Mac側のみ' })), p.can ? h('p', { class: 'sign-work' }, h('span', { class: 'kp-k', text: '書ける場所' }), h('b', null, marked((p.can.find(c => c.op === 'write') || {}).object || '—'))) : null].filter(Boolean) };
      },
      recheck: async () => {
        const d = await TaskApi.get(p.taskId);
        const now = viewTask(d.task);
        const same = KagiroiView.writerUnchanged(now, shown);
        task = now; shown = same ? shown : of(now);
        return { changed: !same, task: now };
      },
      run: (onChallenge, now) => TaskApi.assignWriter(p.taskId, KagiroiView.writerBinding(now.task, p.subject), onChallenge),
      settle: async () => { const d = await TaskApi.get(p.taskId); return d.task.external.writer === p.subject ? 'done' : d.task.external.writer_epoch === shown.epoch ? 'not' : 'unknown'; },
      done: async () => { say(p.name + 'が書き込み担当です。'); toast(p.name + 'を書き込み担当にしました', 'plain', 'まだ操作の記録はありません'); await reread([p.taskId]); },
    });
  }
  // 隔離の外での検査: the one way an AI's code runs on this Mac without the
  // isolation. The owner reads the recorded diff on the same paper first.
  async function openBootCheckSheet(t, x) {
    let task, text, art;
    try {
      task = viewTask((await TaskApi.get(t.task_id)).task);
      art = KagiroiView.fixedDiffOf(task, x.fix_id);
      if (!art) { toast('この版の差分の記録を確かめられません', 'error'); return; }
      text = await TaskApi.artifactText(t.task_id, art.name);
    } catch (e) { toast('差分を読めません: ' + refusal(e), 'error'); return; }
    const binding = () => KagiroiView.bootCheckBinding(task, x.fix_id);
    let shown = binding();
    const read = h('input', { type: 'checkbox', id: 'boot-read', on: { change: () => { if (sheetOpen) sheetOpen.setReady(); } } });
    const writers = KagiroiView.writersByVersion(task);
    openSheet({
      allowed: () => read.checked,
      paper: () => ({ sheet: KagiroiView.signingSheet('boot'), body: [
        h('p', { class: 'sign-work' }, h('span', { class: 'kp-k', text: '作業' }), h('b', null, marked(KagiroiView.titleOf(task.request.intent))), h('span', { class: 'pill outline', text: x.label }), shown.run > 1 ? h('span', { class: 'muted', text: '起動検査' + shown.run + '回目' }) : null),
        writers.length ? h('section', { class: 'sign-sec' }, h('h3', { text: 'だれが書いたか' }), writerList(writers)) : null,
        h('section', { class: 'sign-sec' }, h('h3', { text: '動かす変更（差分）' }), h('div', { class: 'sign-diff', tabindex: '0', role: 'region', 'aria-label': '動かす変更の差分' }, diffView(text, t.task_id + ':boot:' + art.sha256, null, true))),
        h('label', { class: 'check', for: 'boot-read' }, read, h('span', { text: '差分を最後まで読みました' }))].filter(Boolean) }),
      recheck: async () => {
        const now = viewTask((await TaskApi.get(t.task_id)).task);
        const fix = KagiroiView.candidateOf(now).fixed.find(f => f.fix_id === x.fix_id);
        if (!fix || !fix.canBoot) return null;
        task = now;
        const same = JSON.stringify(binding()) === JSON.stringify(shown);
        shown = binding();
        return { changed: !same };
      },
      run: onChallenge => TaskApi.runBootCheck(t.task_id, shown, onChallenge),
      settle: async () => { const d = await TaskApi.get(t.task_id); const f = (d.task.external.fixed || []).find(y => y.fix_id === x.fix_id); return f && f.boot_check && f.boot_check.run >= shown.run ? 'done' : 'not'; },
      done: async () => { say('検査を受け付けました。'); toast('検査を受け付けました', 'plain', '終わると、この版の結果が変わります'); await reread([t.task_id]); },
    });
  }
  // 反映: the exact approval. The paper restates what the server will check;
  // the server checks every value again and creates the branch create-only.
  const BRANCH_RE = /^(?!.*\.\.)[a-z0-9][a-z0-9._/-]{0,99}$/;
  const branchOk = name => BRANCH_RE.test(name) && !name.split('/').some(x => !x || x.startsWith('.') || x.startsWith('-') || x.endsWith('.') || x.endsWith('.lock'));
  async function approveTask(t, held) {
    if (!held && !approvalReady(t)) return;
    let task, review, known;
    try {
      const [d, a, p] = await Promise.all([TaskApi.get(t.task_id), TaskApi.artifacts(t.task_id), TaskApi.presence().catch(() => null)]);
      task = viewTask(d.task); review = (a.artifacts || []).find(x => x.name === KagiroiView.reviewDiffName(task)); known = p;
    } catch (e) { toast('承認に必要な記録を確認できません: ' + e.message, 'error'); return; }
    if (!held && (!task || task.state !== 'awaiting_approval' || !review)) { toast('このTaskはいま承認できる状態ではありません', 'error'); return; }
    const resident = KagiroiView.isResidentTask(task);
    const registered = !!known && (known.credentials || []).length > 0;
    const needsPresence = !!held || resident || registered || !known || known.required_for_all_approvals;
    if (needsPresence && known && !registered) { toast('承認の本人確認: 未設定です', 'error', '設定 → 本人確認 で、このMacのパスキーを登録してください'); return; }
    const branch = h('input', { class: 'input mono', id: 'apv-branch', value: held ? held.target_branch : 'kagiroi/task-' + task.task_id.slice(5, 17), readonly: held ? true : null, maxlength: '100', spellcheck: 'false', autocomplete: 'off', 'aria-describedby': 'apv-branch-note' });
    const branchNote = h('small', { id: 'apv-branch-note', text: '小文字・数字・. _ - / だけ。既存の名前とは重ねられません。' });
    branch.addEventListener('input', () => { branch.setAttribute('aria-invalid', branchOk(branch.value.trim()) ? 'false' : 'true'); branchNote.className = branchOk(branch.value.trim()) ? '' : 'error'; if (sheetOpen) sheetOpen.setReady(); });
    const r = resident ? KagiroiView.reviewOf(task) : null;
    const files = r ? r.changedPaths : Array.isArray(t.changed_paths) ? t.changed_paths : task.request.allowed_paths || [];
    const writers = resident ? KagiroiView.writersByVersion(task) : [];
    const check = resident ? KagiroiView.reviewCheck(task) : { ok: true, text: null };
    const values = (() => { const d = h('details', { class: 'kp-ids details-plain' }); smoothDetails(d); const row = (k, v) => [h('dt', { text: k }), h('dd', { class: 'mono', text: String(v == null ? '—' : v) })]; d.append(h('summary', null, icon('chevD', 14, 'chev'), 'サーバーが照合する値'), h('dl', { class: 'kp-idlist' }, row('Task', task.task_id), row('記録番号', held ? held.approved_sequence : task.sequence), row('差分', 'sha256:' + (held ? held.review_diff_sha256 : review.sha256)), row('基点commit', held ? held.source_commit : task.request.source.commit))); return d; })();
    const approval = held || { approved_sequence: task.sequence, review_diff_sha256: review.sha256, source_commit: task.request.source.commit };
    openSheet({
      allowed: () => branchOk(branch.value.trim()) && (held || check.ok),
      paper: () => ({ sheet: KagiroiView.signingSheet('reflect', { presence: needsPresence, evaluatorTouched: !!(r && r.evaluatorTouched) }), body: [
        h('p', { class: 'sign-work' }, h('span', { class: 'kp-k', text: '作業' }), h('b', null, marked(KagiroiView.titleOf(task.request.intent)))),
        h('section', { class: 'sign-sec' }, h('h3', { text: '変わるファイル（' + files.length + '件）' }), h('ul', { class: 'sign-files' }, files.slice(0, 12).map(f => h('li', { class: 'mono' }, marked(f))), files.length > 12 ? h('li', { class: 'muted', text: 'ほか ' + (files.length - 12) + '件' }) : null)),
        writers.length ? h('section', { class: 'sign-sec' }, h('h3', { text: 'だれが書いたか' }), writerList(writers)) : null,
        h('section', { class: 'sign-sec' }, h('h3', { text: '検証' }), h('p', { class: check.ok ? '' : 'red', text: check.ok ? (resident ? (r ? r.label : '版—') + ' が検証に合格しています' : '修正後の検証が成立しています') : check.text })),
        h('label', { class: 'field', for: 'apv-branch' }, h('span', { text: '作成するブランチ' }), branch, branchNote), values].filter(Boolean) }),
      recheck: async () => {
        const [d, a] = await Promise.all([TaskApi.get(t.task_id), TaskApi.artifacts(t.task_id)]);
        if (held) return { changed: false };
        const art = (a.artifacts || []).find(x => x.name === KagiroiView.reviewDiffName(viewTask(d.task)));
        if (d.task.state !== 'awaiting_approval' || !art) return null;
        const same = d.task.sequence === approval.approved_sequence && art.sha256 === approval.review_diff_sha256;
        // A changed review needs its own sheet, including its diff and writers.
        return same ? { changed: false } : null;
      },
      run: onChallenge => { const full = { approved_sequence: approval.approved_sequence, review_diff_sha256: approval.review_diff_sha256, source_commit: approval.source_commit, target_branch: branch.value.trim() }; return needsPresence ? TaskApi.approveWithPresence(t.task_id, full, onChallenge) : TaskApi.approve(t.task_id, full); },
      settle: async () => { const d = await TaskApi.get(t.task_id); const granted = (d.task.events || []).some(e => e.payload && e.payload.type === 'approval_granted'); return granted && !held ? 'done' : d.task.state === 'awaiting_approval' ? 'not' : held ? (d.reflection_hold ? 'not' : 'done') : 'unknown'; },
      done: async () => { if (held) S.detailHold = null; toast('承認を記録しました', 'plain', 'ブランチの作成を待っています'); S.artsErr = 'refresh'; await reread([t.task_id]); },
    });
  }
  const writerList = writers => h('ul', { class: 'sign-writers' }, writers.slice(-8).map(w => h('li', null, stamp(w.tag, 20), h('b', { text: '版' + w.revision }), h('span', null, marked(w.name)), w.path ? h('span', { class: 'mono muted' }, marked(w.path)) : null, h('span', { class: 'muted num', text: '記録 #' + w.sequence }))));
  // 別の作業も任せる: the same connection, one more 作業, its own パスキー.
  function openAttach(anchor, p) {
    const conn = connectionOf(p.connectionId);
    const free = airTasksAll().filter(t => t.task_id !== p.taskId && !TERMINAL.has(t.state) && !t.cancel_requested && t.external.expired !== true && !(t.external.residents || []).some(r => r.subject_id === p.subject && r.state === 'active'));
    const panel = h('div', { class: 'airpop attach', role: 'dialog', 'aria-modal': 'true', 'aria-label': '別の作業も任せる' },
      h('div', { class: 'stoppop-head' }, stamp(p.tag, 28), h('div', null, h('b', { text: '別の作業も任せる' }), h('small', { text: '同じ接続のまま、この作業にも参加してもらいます。相手の側で登録し直す必要はありません。' }))));
    const msg = h('p', { class: 'form-msg', role: 'status', 'aria-live': 'polite' });
    const readOnly = h('input', { type: 'radio', name: 'attach-role', checked: true }), write = h('input', { type: 'radio', name: 'attach-role', disabled: p.canWrite ? null : true });
    const list = free.length ? h('div', { class: 'attach-list' }, free.slice(0, 8).map((t, i) => h('label', { class: 'stoprow' }, h('input', { type: 'radio', name: 'attach-task', value: t.task_id, checked: i === 0 ? true : null }), h('span', null, h('b', null, marked(KagiroiView.titleOf(t.request.intent))), h('small', { text: '読んでよい場所 ' + (workOf(t).read_scope || []).slice(0, 2).join('、') + ' ・ ' + KagiroiView.whenOf(workOf(t).expires_at_unix_ms, Date.now()) + ' まで' })))))
      : h('p', { class: 'stoppop-note', text: '任せられる作業がありません。先に「任せること」を用意します。' });
    const next = btn('申請を作って確かめる', { variant: 'primary', disabled: !free.length, on: async () => {
      const id = (panel.querySelector('input[name=attach-task]:checked') || {}).value;
      const t = free.find(x => x.task_id === id);
      const role = write.checked ? 'writer' : 'reader';
      const operations = KagiroiView.invitationOptions(t, role).filter(x => x.allowed && x.checked).map(x => x.id);
      next.disabled = true; msg.className = 'form-msg'; msg.textContent = '申請を作っています…';
      try {
        const a = await TaskApi.attachConnection(p.connectionId, { task_id: id, role, operations });
        await loadRoster(); await loadAdmissions();
        const row = listedRow(a.admission_id);
        if (!row) throw Object.assign(new Error('admission_not_found'), { kind: 'http' });
        closeOverlay();
        openAdmitSheet(row, { display_name: conn ? conn.display_name : p.name, provider: conn ? conn.provider : p.provider }, null);
      } catch (e) { next.disabled = false; msg.className = 'form-msg error'; msg.textContent = { attach_admission_unreadable: 'この接続の、はじめの許可の記録を読めません。新しい接続が必要です。', already_participating: 'この作業には、もう参加しています。', attach_pending: '同じ申請が、もう待っています。', connection_task_limit_reached: 'この接続に任せられる作業の数に達しています。', entrance_closed: '入口を閉じています。開くのは、次の起動です。' }[e && e.message] || refusal(e); }
    } });
    add(panel, [list, free.length ? h('div', { class: 'attach-role', role: 'radiogroup', 'aria-label': '許すこと' }, h('label', null, readOnly, '読むだけ'), h('label', null, write, '書き込みも任せられる')) : null, msg, h('div', { class: 'stoppop-acts' }, btn('作業を用意する', { href: '#/ai/new/' + (Object.keys(KagiroiView.GUIDES).find(k => KagiroiView.GUIDES[k].provider === p.provider) || 'other') }), next)]);
    trapFocus(panel);
    popover(anchor, panel, { width: Math.min(420, innerWidth - 16), height: 380, focus: next.disabled ? null : next, items: 'input[name=attach-task]' });
  }
  // できることを変える is leaving this 作業 and a new permit; nothing widens
  // an existing one.
  function openChange(anchor, p) {
    const panel = h('div', { class: 'airpop stoppop', role: 'dialog', 'aria-modal': 'true', 'aria-label': 'できることを変える' },
      h('div', { class: 'stoppop-head' }, stamp(p.tag, 28), h('div', null, h('b', { text: 'できることを変える' }), h('small', { text: 'いまの許可証は書き換えません。この作業から退出してもらい、新しい許可証で入れ直します（パスキー）。' }))),
      h('ol', { class: 'change-steps' }, h('li', { text: 'この作業から退出してもらう（鍵は残ります）' }), h('li', { text: '「別の作業も任せる」で、同じ作業をもう一度選ぶ' }), h('li', { text: '新しい許可証を、パスキー で許可する' })),
      h('div', { class: 'stoppop-acts' }, btn('やめる', { on: closeOverlay }), btn('退出してもらう', { variant: 'primary', on: () => runStop('task', p) })));
    trapFocus(panel);
    popover(anchor, panel, { width: Math.min(420, innerWidth - 16), height: 300, items: 'button' });
  }
  // ---- External AI: 照らして許可. Three questions in order: did you start
  // this, is the destination right, which six characters does that page show.
  // The server's value is not in the page until the typed one matches, and
  // the server compares it again. Enter never approves; 断る needs nothing.
  function matchAnswers(id) { if (!S.air.match.has(id)) S.air.match.set(id, { started: null, target: null, typed: '', name: null, provider: null }); return S.air.match.get(id); }
  // Six cells over one real input: paste works, full-width letters are read
  // as the same letters, and a screen reader reads one field.
  function sixCells(answers, expected, onChange) {
    const cells = Array.from({ length: 6 }, (_, i) => h('span', { class: 'six-cell' + (i === 3 ? ' gap' : '') }));
    const input = h('input', { class: 'six-input', id: 'six-input', type: 'text', inputmode: 'text', autocomplete: 'off', autocapitalize: 'characters', autocorrect: 'off', spellcheck: 'false', maxlength: '12', 'aria-label': '待ちの画面に出ている6文字', 'aria-describedby': 'six-note' });
    const note = h('p', { class: 'six-note', id: 'six-note', role: 'status', 'aria-live': 'polite', text: 'ハイフンは入れなくてかまいません。' });
    const box = h('div', { class: 'six-cells' }, cells, input);
    let composing = false;
    const clean = text => text.normalize('NFKC').toUpperCase().replace(/[^0-9A-Z]/g, '').slice(0, 6);
    const paint = () => {
      const text = clean(input.value), st = KagiroiView.confirmationMatches(text, expected());
      cells.forEach((c, i) => { c.textContent = text[i] || ''; c.classList.toggle('cur', i === Math.min(text.length, 5) && st === 'incomplete'); });
      box.className = 'six-cells is-' + st;
    };
    const read = () => {
      if (composing) return;
      const text = clean(input.value);
      if (input.value !== text) input.value = text;
      const st = KagiroiView.confirmationMatches(text, expected());
      if (st === 'mismatch') {
        input.value = ''; answers.typed = '';
        note.className = 'six-note error'; note.textContent = '違います。許可しないでください。';
        shout('違います。許可しないでください。');
        box.classList.add('is-bad');
      } else {
        answers.typed = text;
        if (st === 'match') { note.className = 'six-note ok'; note.textContent = '一致しました'; say('一致しました'); } else if (text) { note.className = 'six-note'; note.textContent = 'ハイフンは入れなくてかまいません。'; }
      }
      paint(); onChange(st);
    };
    input.addEventListener('compositionstart', () => { composing = true; });
    input.addEventListener('compositionend', () => { composing = false; read(); });
    input.addEventListener('input', read);
    input.value = answers.typed || '';
    paint();
    return h('fieldset', { class: 'six' }, h('legend', { text: '待ちの画面に出ている6文字を入力してください' }), box, note);
  }
  function matchPanel(row, o = {}) {
    const answers = matchAnswers(row.id);
    const t = airTask(row.taskId);
    const allowed = KagiroiView.providersFor(row);
    const guide = o.kind ? KagiroiView.GUIDES[o.kind] : null;
    if (answers.name == null) answers.name = row.label.displayName || (guide && guide.name) || '';
    if (answers.provider == null) { const want = row.label.provider || (guide && guide.provider) || null; answers.provider = allowed.some(p => p.id === want) ? want : row.via === 'invitation' ? 'local_test' : 'other'; }
    const others = (S.air.admissions || []).filter(a => a.state === 'pending' && a.admission_id !== row.id);
    const differs = (field, value) => (others.some(a => a[field] !== value) ? ' differs' : '');
    const q2 = h('section', { class: 'mt-q' }), q3 = h('section', { class: 'mt-q' }), paper = h('section', { class: 'mt-paper' });
    const why = h('p', { class: 'mt-why', role: 'status', 'aria-live': 'polite' });
    const msg = h('p', { class: 'form-msg', role: 'status', 'aria-live': 'polite' });
    const go = btn('許可証を確かめる', { variant: 'primary', icon: 'shield' });
    const no = btn('断る', { variant: 'danger', on: async () => {
      no.disabled = true;
      try { await TaskApi.denyAdmission(row.id); S.air.match.delete(row.id); closeOverlay(); toast('申請を断りました', 'plain', '何も許していません'); await reread([]); await loadAdmissions(); update(); }
      catch (e) { no.disabled = false; msg.className = 'form-msg error'; msg.textContent = refusal(e); }
    } });
    const target = () => KagiroiView.targetOf(row, answers.provider);
    const choice = (label, on, pressed, sub) => h('button', { class: 'mt-choice', type: 'button', 'aria-pressed': pressed ? 'true' : 'false', on: { click: on } }, mark(pressed ? 'solid' : 'faint', '', 14), h('span', null, h('b', { text: label }), sub ? h('small', { text: sub }) : null));
    const refuseFocus = text => { why.textContent = text; no.focus(); };
    const nums = { one: h('span', { class: 'mt-n', text: '1' }), two: h('span', { class: 'mt-n', text: '2' }), three: h('span', { class: 'mt-n', text: '3' }) };
    const q1 = h('section', { class: 'mt-q open' });
    function paintQ1() {
      q1.replaceChildren(h('h3', null, nums.one, h('span', { text: 'この接続は、あなたが始めましたか' })),
        h('div', { class: 'mt-choices' }, choice('はい、いま自分で登録しました', () => { answers.started = true; why.textContent = ''; paintAll(); }, answers.started === true),
          choice('いいえ、または分からない', () => { answers.started = false; paintAll(); refuseFocus('自分で始めていない接続は、許可しないでください。断っても、記録には何も残りません。'); }, answers.started === false)),
        row.name ? h('p', { class: 'mt-claim' + differs('client_name_as_typed', row.name) }, glyph('claimed'), '名乗った名前 ', h('b', null, marked(row.name))) : null);
    }
    function paintQ2() {
      const open = answers.started === true;
      q2.className = 'mt-q' + (open ? ' open' : '');
      const tg = target();
      const host = row.redirectHost ? h('p', { class: 'mt-host' + differs('redirect_host', row.redirectHost) }, h('span', { class: 'mono' }, marked(row.redirectHost)), tg.id === 'mac' ? h('span', { class: 'mt-hostnote', text: '（このMac）' }) : null, glyph('observed')) : h('p', { class: 'mt-hostnone', text: '行き先はありません（許可の画面を通らない、直接の申請です）' });
      let acts = null;
      if (tg.id === 'mac') acts = h('div', { class: 'mt-choices' }, choice(answers.provider === KagiroiView.LOCAL_TEST_PROVIDER ? 'このMacの中に戻ります。練習どおりです' : 'このMacの中に戻ります。いまつないでいる、このMacのAIです', () => { answers.target = true; paintAll(); }, answers.target === true), choice('違います', () => { answers.target = false; paintAll(); refuseFocus('行き先が違うものは、許可しないでください。'); }, answers.target === false));
      else if (tg.id === 'same') acts = h('div', null, h('p', { class: 'mt-expect' }, '資料にある行き先: ', h('span', { class: 'mono', text: tg.expected }), '（2026-11-25 の確認）'), h('div', { class: 'mt-choices' }, choice('同じです', () => { answers.target = true; paintAll(); }, answers.target === true), choice('違います', () => { answers.target = false; paintAll(); refuseFocus('行き先が違うものは、許可しないでください。'); }, answers.target === false)));
      else if (tg.id === 'different') acts = h('p', { class: 'mt-stop' }, mark('triangle', 'amber', 14), h('span', { text: '資料の行き先（' + tg.expected + '）と違います。OpenAI dotsとしては許可できません。' }));
      else if (tg.id === 'incomparable') acts = h('div', null, h('p', { class: 'mt-expect', text: '比べられる値が、まだありません。' + (answers.provider === 'meta_muse' ? 'この行き先がMetaのものかを、Kagiroiは判断できません。' : 'この行き先がだれのものかを、Kagiroiは判断できません。') }), h('div', { class: 'mt-choices' }, choice('相手の画面で確かめた行き先と同じ', () => { answers.target = true; paintAll(); }, answers.target === true), choice('確かめていない', () => { answers.target = false; paintAll(); refuseFocus('先に、相手の画面で行き先を確かめてください。確かめられないときは断れます。'); }, answers.target === false)));
      q2.replaceChildren(...[h('h3', null, nums.two, h('span', { text: '許可したあとの行き先' })), open ? host : null, open ? acts : null].filter(Boolean));
      q2.inert = !open;
      if (tg.id === 'different') answers.target = false;
    }
    let six = null;
    function paintQ3() {
      const direct = row.via !== 'oauth';
      const open = answers.started === true && (direct || answers.target === true);
      q3.className = 'mt-q' + (open && !direct ? ' open' : '');
      q3.hidden = direct;
      if (direct) return;
      if (!open) { six = null; q3.replaceChildren(h('h3', null, nums.three, h('span', { text: '待ちの画面に出ている6文字' }))); q3.inert = true; return; }
      q3.inert = false;
      if (six) return;
      six = sixCells(answers, () => (listedRow(row.id) || row).confirmation, () => paintPaper());
      q3.replaceChildren(h('h3', null, nums.three, h('span', { text: '待ちの画面に出ている6文字' })), six, h('p', { class: 'mt-small', text: '6文字が一致しても、だれの申請かの証明にはなりません。自分で始めた接続のときだけ進んでください。' }));
    }
    const nameIn = h('input', { class: 'input', maxlength: '64', spellcheck: 'false', autocomplete: 'off', 'aria-label': '名前', value: answers.name });
    const provIn = h('select', { class: 'input', 'aria-label': '提供元' }, allowed.map(p => h('option', { value: p.id, text: p.label, selected: p.id === answers.provider ? true : null })));
    const clash = h('small', { class: 'mt-clash', role: 'status', 'aria-live': 'polite' });
    nameIn.addEventListener('input', () => { answers.name = nameIn.value; paintPaper(); });
    provIn.addEventListener('change', () => { answers.provider = provIn.value; answers.target = null; six = null; paintAll(); });
    const fields = h('div', { class: 'mt-fields' }, h('label', { class: 'field' }, h('span', { text: '名前（あなたが決める）' }), nameIn, clash), h('label', { class: 'field' }, h('span', { text: '提供元（確かめていません）' }), provIn));
    const sheetBox = h('div');
    const ready = () => KagiroiView.approveEnabled(row, answers) && !KagiroiView.admissionApproval({ displayName: answers.name, provider: answers.provider }).error && !KagiroiView.nameClash(answers.name, permits().living.filter(p => p.subject !== row.ids.subject_id));
    function paintPaper() {
      const ok = KagiroiView.approveEnabled(row, answers);
      paper.className = 'mt-paper' + (ok ? ' open' : '');
      const hit = KagiroiView.nameClash(answers.name, permits().living.filter(p => p.subject !== row.ids.subject_id));
      const made = KagiroiView.admissionApproval({ displayName: answers.name, provider: answers.provider });
      clash.textContent = hit ? hit.text : made.error ? made.error.text : '';
      go.disabled = !ready();
      if (!ok) { paper.replaceChildren(); return; }
      if (!paper.firstChild) paper.replaceChildren(h('h3', { text: '許すこと' }), fields, sheetBox);
      const work = workOf(t);
      sheetBox.replaceChildren(permitCard(admitModel(), { flat: true, heading: 'h4' }), h('p', { class: 'mt-sentence', text: KagiroiView.grantSentence(row.role, row.operationIds, work, row.grantExpiresAt, Date.now()) }));
    }
    function admitModel() {
      const facts = [{ mark: 'owner', text: answers.provider === KagiroiView.LOCAL_TEST_PROVIDER ? '模擬クライアント（あなたの選択）' : '提供元は未確認（あなたの選択: ' + (KagiroiView.RESIDENT_PROVIDERS.find(p => p.id === answers.provider) || {}).label + '）' }];
      if (row.redirectHost) facts.push({ mark: 'observed', text: '行き先 ' + row.redirectHost + (KagiroiView.loopbackHost(row.redirectHost) ? '（このMac）' : '') });
      if (row.name) facts.push({ mark: 'claimed', text: '名乗った名前 ' + row.name });
      return draftPermit({ name: String(answers.name || '').trim(), provider: answers.provider, role: row.role, operations: row.operationIds, work: workOf(t), title: t ? KagiroiView.titleOf(t.request.intent) : '作業', expiresAt: row.grantExpiresAt, offline: row.offline, facts, tag: KagiroiView.tagOf(row.ids.subject_id), stateLabel: '申請中' });
    }
    // A question that just opened comes into view above the fixed footer.
    const show = el => afterRender(() => { if (el.isConnected && el.offsetParent) el.scrollIntoView({ block: 'nearest', behavior: reduced() ? 'auto' : 'smooth' }); });
    let seenOpen = '';
    function paintAll() { const had = document.activeElement && q1.contains(document.activeElement); paintQ1(); paintQ2(); paintQ3(); paintPaper(); const now = [q2, q3].filter(q => q.classList.contains('open')).length; if (seenOpen !== '' && now > seenOpen) { show(now === 2 ? q3 : q2); flushAfter(); } seenOpen = now; if (had) { const p = q1.querySelector('[aria-pressed=true]'); if (p) p.focus({ preventScroll: true }); } }
    go.addEventListener('click', () => {
      if (!ready()) return;
      const made = KagiroiView.admissionApproval({ displayName: answers.name, provider: answers.provider });
      openAdmitSheet(row, made.body, answers.typed);
    });
    paintAll();
    const at = others.length ? (S.air.admissions || []).filter(a => a.state === 'pending').findIndex(a => a.admission_id === row.id) + 1 : 0;
    return h('div', { class: 'mt', data: { admission: row.id } },
      o.practice || answers.provider === 'local_test' ? h('p', { class: 'kp-ribbon' }, icon('flask', 13), '練習・模擬クライアント') : null,
      at ? h('p', { class: 'mt-many' }, h('b', { text: at + ' / ' + (others.length + 1) + '件' }), '申請が複数あります。違うところを枠で示しています。', btn('ほかの申請を見る', { size: 'sm', on: () => { const next = others[0]; if (o.dialog) openMatch(next.admission_id); else { S.ui.matchPick = next.admission_id; update(); } } })) : null,
      row.approveNote ? h('p', { class: 'mt-stop' }, mark('hatched', 'red', 14), h('span', { text: row.approveNote })) : null,
      q1, q2, q3, paper,
      h('footer', { class: 'mt-foot' }, why, no, h('span', { class: 'grow' }), row.expiresAt ? h('span', { class: 'mt-left' }, 'この申請は、あと ', countDown(row.expiresAt), ' で消えます') : null, go), msg);
  }
  async function openMatch(id) {
    S.ui.matchOpen = id;
    if (!listedRow(id)) await loadAdmissions();
    const row = listedRow(id);
    if (!row) { S.ui.matchOpen = null; toast('別の画面で決まりました', 'plain', 'この申請は、もう待っていません'); return; }
    if (row.via === 'attach') { const c = connectionOf(row.ids.connection_id); openAdmitSheet(row, { display_name: c ? c.display_name : '', provider: c ? c.provider : 'other' }, null); return; }
    const title = h('h2', { id: 'match-title', tabindex: '-1', text: '照らして許可' });
    const dlg = h('div', { class: 'matchsheet', role: 'dialog', 'aria-modal': 'true', 'aria-labelledby': 'match-title' },
      h('header', { class: 'sign-head' }, title, iconBtn('x', '閉じる（断りません）', closeOverlay)), h('div', { class: 'match-body' }, matchPanel(row, { dialog: true })));
    trapFocus(dlg);
    openOverlay([h('div', { class: 'scrim', on: { click: closeOverlay } }), h('div', { class: 'sheet-wrap' }, dlg)], title, () => { if (S.ui.matchOpen === id) S.ui.matchOpen = null; });
  }
  // ---- External AI: 迎える. One renderer for the four paths; each step is
  // read from records and server answers (task_view.js guideModel). Nothing
  // is kept but this page's own unsent form, so the page can be left and
  // reopened; the 作業 it is about is in the address, provider and name come
  // from the form and then from the invitation's label.
  const guideForm = kind => keep('guide:' + kind, () => {
    const g = KagiroiView.GUIDES[kind];
    return { name: g.name, named: false, scope: 'talk', intent: '', path: '', read: '', tests: false, seen: false, until: 'day', profile: 'rust_cargo_test', candidates: 3, ops: null, handoff: false, use: null, draft: null, page: false };
  });
  const UNTIL = [['day', '1日'], ['today', '今日いっぱい'], ['3d', '3日'], ['7d', '7日'], ['task', '作業の期限まで']];
  function untilMs(id, now, deadline) {
    const end = new Date(now); end.setHours(23, 59, 59, 0);
    const at = { day: now + 86400000, today: Math.max(end.getTime(), now + 900000), '3d': now + 3 * 86400000, '7d': now + 7 * 86400000, task: deadline || now + 7 * 86400000 }[id];
    return deadline ? Math.min(at, deadline) : at;
  }
  // What the form asks for, as the Task and the permit would say it.
  function guideGrant(kind, task) {
    const f = guideForm(kind);
    const work = task ? workOf(task) : f.scope === 'talk' ? { path_scope: ['README.md'], read_scope: ['README.md'], execute_profiles: [] } : { path_scope: KagiroiView.pathList(f.path), read_scope: KagiroiView.pathList(f.read || f.path), execute_profiles: f.tests ? ['rust_cargo_test'] : [] };
    const talk = task ? (work.path_scope || []).join() === 'README.md' && (work.read_scope || []).join() === 'README.md' && f.scope !== 'work' : f.scope === 'talk';
    const role = talk ? 'reader' : 'writer';
    const options = KagiroiView.invitationOptions({ request: { work } }, role);
    const operations = options.filter(o => o.allowed && (f.ops && !talk ? f.ops.has(o.id) : role === 'reader' ? ['observe', 'read', 'interact'].includes(o.id) : o.checked)).map(o => o.id);
    return { role, operations, work, options, talk, until: untilMs(f.until, Date.now(), task ? Number(work.expires_at_unix_ms) : null) };
  }
  function guideFacts(kind, taskId) {
    const task = taskId ? airTask(taskId) : null;
    const roster = S.air.roster;
    const own = S.air.own.get(taskId) || null;
    const pend = taskId && roster ? (roster.admissions || []).filter(a => a.task_id === taskId && a.via !== 'attach') : [];
    const f = guideForm(kind), g = KagiroiView.GUIDES[kind];
    const pending = pend.find(a => a.invitation_label && KagiroiView.guideOwns(kind, { provider: a.invitation_label.provider, onThisMac: a.redirect_host ? KagiroiView.loopbackHost(a.redirect_host) : null }))
      || pend.find(a => !a.invitation_label) || (g.route === 'terminal' ? null : pend[0]) || null;
    // The permit this path made: another provider's on the same 作業 is not
    // this guide's, and an ended one no longer counts once the owner starts again.
    const mine = task ? (task.external.residents || []).map(r => permitFor(taskId, r.subject_id)).filter(p => p && KagiroiView.guideOwns(kind, p)) : [];
    const again = S.route.query.get('again') === '1';
    const permit = mine.filter(p => !p.ended).pop() || (again ? null : mine.pop()) || null;
    // Until the owner types one, the name is the permit's, else the next free one.
    if (!f.named) {
      f.name = permit ? permit.name : KagiroiView.nextName(g.name, permits().living);
      const typed = S.kept.get('guide-name:' + kind);
      if (typed && typed.value !== f.name) typed.value = f.name;
    }
    const pres = S.air.presence, ctxPres = (S.ctx && S.ctx.capabilities && S.ctx.capabilities.owner_presence) || null;
    const presence = pres ? { registered: (pres.credentials || []).length, closed: pres.registration_closed || null, storeOk: !(pres.store && pres.store.available === false), open: pres.initial_registration_open === true, required: pres.required_for_all_approvals === true }
      : ctxPres ? { registered: ctxPres.registered_credentials || 0, closed: ctxPres.registration_closed || null, storeOk: ctxPres.store_available !== false, open: ctxPres.initial_registration_open === true, required: ctxPres.required_for_all_approvals === true } : null;
    const invitation = KagiroiView.invitationView(own, roster ? roster.invitations : [], taskId, Date.now(), generationId());
    const waited = S.air.restarted && !permit && !pending && (own || S.ui.guideWaited === taskId);
    return { task, roster, own, admission: pending, permit, presence, invitation, gate: gate(), reach: reach(), pageOk: TaskApi.passkeyPage().ok, restarted: !!waited };
  }
  const stepMark = s => (s.state === 'done' ? mark('solid', '', 16) : s.state === 'yours' ? mark('disc', 'amber', 16) : s.state === 'outside' ? mark('dotted', '', 16) : s.state === 'locked' ? mark('lock', '', 16) : mark('ring', '', 16));
  const STEP_WORD = { done: '記録済み', yours: 'あなたの番', outside: 'Kagiroiの外', locked: '前の段が先', todo: 'まだ' };
  const cmdBox = (text, what, label) => h('div', { class: 'cmd' }, h('code', { class: 'mono', text }), copyBtn(text, what, label));
  const hintLine = () => { const s = S.ctx && S.ctx.start_hint; return s && s.command ? h('div', { class: 'gd-hint' }, h('p', { text: '起動し直す一行（サーバーを起動した端末で実行します）' }), cmdBox(s.command, '起動し直す一行', '起動し直す一行をコピー')) : null; };
  const shellWord = text => (/^[A-Za-z0-9_./:@%+=-]+$/.test(text) ? text : "'" + String(text).replace(/'/g, "'\\''") + "'");
  // A tool of the checkout this server was started from.
  const toolLine = name => {
    const base = (S.ctx && S.ctx.start_hint && S.ctx.start_hint.cwd) || (S.ctx && S.ctx.repository);
    return '/usr/bin/python3 -I -S ' + shellWord((base ? base.replace(/\/$/, '') + '/' : '') + 'tools/kagiroi_resident_client/' + name);
  };
  const practiceLine = r => {
    const e = (S.ctx && S.ctx.resident_entrance) || {};
    return toolLine('rehearsal_client.py') + ' --port ' + (r.port || '') + (e.target_nonce ? ' --target ' + shellWord(e.target_nonce) : '');
  };
  const localLines = (kind, x) => KagiroiView.localSteps(kind, { mcpUrl: x.reach.mcpUrl, name: x.permit ? x.permit.name : guideForm(kind).name, setup: toolLine('local_ai_setup.py') });
  const cmdStep = (s, i) => h('li', null, h('p', null, i == null ? null : h('span', { class: 'num', text: String(i + 1) }), s.text), cmdBox(s.command, 'コマンド', 'コマンドをコピー: ' + s.command));
  const ASK_ROWS = [['名前', 'Kagiroi'], ['認証', 'OAuth（自動で登録します）'], ['クライアントIDとシークレット', 'なし。必須と言われたら、ここで止めます'], ['APIキー・パスワード', 'ありません。入れないでください']];
  const askTable = rows => h('table', { class: 'asktable' }, h('thead', null, h('tr', null, h('th', { scope: 'col', text: '聞かれること' }), h('th', { scope: 'col', text: '答え' }))), h('tbody', null, rows.map(([k, v]) => h('tr', null, h('th', { scope: 'row', text: k }), h('td', { text: v })))));
  const GUIDE_BODY = {
    prep(kind, m, x) {
      const g = generation(), p = x.presence, page = TaskApi.passkeyPage();
      const row = (st, name, fact, act) => h('li', { class: 'prep-row ' + st }, mark(st === 'ok' ? 'check' : st === 'wait' ? 'faint' : 'triangle', st === 'ok' ? 'green' : st === 'wait' ? '' : 'amber', 16), h('div', null, h('b', { text: name }), h('span', { class: 'muted' }, fact)), act || null);
      const again = btn('もう一度確かめる', { size: 'sm', icon: 'refresh', on: async e => { const b = e.currentTarget; b.disabled = true; await loadPresence(); try { setCtx(await TaskApi.context()); S.air.generationAt = 0; } catch (_) { /* shown as it was */ } await syncAir(S.air.entrance, true); b.disabled = false; update(); } });
      const gateOpen = x.gate.open;
      const regBox = p && !p.registered && p.storeOk && !p.closed && page.ok ? keep('guide-reg', () => registerBox()) : null;
      const pass = !p ? ['wait', '確かめています'] : !p.storeOk ? ['bad', '登録済みのパスキーを読めません。許可も承認もできません。'] : p.registered ? ['ok', '登録済み（' + p.registered + '件）'] : p.closed ? ['bad', { loopback_ipv6_port_held_by_another_process: '別のプロセスが、このポートの [::1] を使っています。起動し直すと登録できます。', localhost_unresolved: 'localhost を引けません。/etc/hosts を確かめてください。' }[p.closed] || 'localhost が、このサーバーの待ち受けていない住所にも向いています。/etc/hosts を確かめてください。']
        : ['bad', '未登録です。はじめの1回だけ、登録コードが要ります。'];
      const port = location.port ? ':' + location.port : '';
      return [
        h('p', { class: 'gd-lead', text: 'この先、Macの前にいる必要があります。許可の操作は、このMacの画面で行います。' }),
        h('ul', { class: 'prep' },
          row(g && g.state !== 'ended' ? (gateOpen ? 'ok' : 'bad') : 'bad', '作業サーバー', !g ? '残り時間が分かりません' : S.conn.ok === false ? '応答がありません' : g.state === 'ended' ? g.text : '動いています ・ あと' + Math.max(0, Math.floor(g.leftMs / 60000)) + '分（' + KagiroiView.clockOf(g.endsAt) + ' まで）', null),
          row(page.ok ? 'ok' : 'bad', 'このページの住所', page.ok ? 'localhost' : 'この住所ではパスキーを使えません', page.ok ? null : btn('localhostで開き直す', { size: 'sm', icon: 'external', href: page.url })),
          row(pass[0], 'パスキー', pass[1], null), regBox,
          row(x.reach.open ? 'ok' : 'bad', '外部AIの入口', x.reach.id === 'off' ? '入口なしで動いています。--resident-listen を付けて起動し直します' : x.reach.text, null),
          row(page.ok && p && p.registered ? 'ok' : 'wait', '許可する場所', 'このMacの http://localhost' + port + ' だけ', null)),
        !gateOpen ? h('p', { class: 'gd-gate' }, mark('triangle', 'amber', 14), h('span', { text: x.gate.text })) : null,
        !gateOpen || x.reach.id === 'off' || (p && p.closed) ? hintLine() : null,
        h('p', { class: 'muted', text: 'iPhoneでつなぐ場合も、最後はこのMacで パスキー を使います。指紋が要るのは、参加・書き込み・反映の3つだけです。止めるときは要りません。' }),
        h('div', { class: 'gd-acts' }, again)];
    },
    grant(kind, m, x) {
      if (x.permit || (x.task && m.steps.find(s => s.id === 'grant').state === 'done')) {
        const work = workOf(x.task), grant = guideGrant(kind, x.task);
        return [h('dl', { class: 'gd-kv' }, h('dt', { text: '作業' }), h('dd', null, marked(KagiroiView.titleOf(x.task.request.intent))), h('dt', { text: '読んでよい場所' }), h('dd', null, marked((work.read_scope || []).join('、'))), h('dt', { text: '変えてよい場所' }), h('dd', null, marked((work.path_scope || []).join('、'))), h('dt', { text: '作業の期限' }), h('dd', { class: 'num', text: KagiroiView.whenOf(work.expires_at_unix_ms, Date.now()) })),
          x.permit || x.admission ? null : [nameField(kind), untilField(kind, x.task), h('p', { class: 'gd-read', text: KagiroiView.grantSentence(grant.role, grant.operations, grant.work, grant.until, Date.now()) })],
          h('div', { class: 'gd-acts' }, btn('Taskを開く', { size: 'sm', icon: 'tasks', href: '#/tasks/' + enc(x.task.task_id) }))];
      }
      return keep('guide-grant:' + kind, () => grantForm(kind));
    },
    route(kind, m, x) {
      const draw = routeDrawing(kind, x);
      if (kind === 'practice') return [draw, h('p', { class: 'gd-lead', text: 'ターミナルに貼って実行します。パスワードやコードは貼りません。' }), x.reach.port ? cmdBox(practiceLine(x.reach), '練習コマンド', '練習コマンドをコピー') : h('p', { class: 'gd-gate' }, mark('triangle', 'amber', 14), h('span', { text: x.reach.text })),
        h('p', { class: 'muted', text: '模擬クライアントが自分で登録し、このMacのブラウザに許可の画面を開きます。開いたら、次の段で招待コードを作ります。' }), activityBox(x), h('div', { class: 'gd-acts' }, btn('許可の画面が開いた', { variant: 'primary', on: () => openStep(kind, 'invite', true) }))];
      if (KagiroiView.GUIDES[kind].route === 'terminal') {
        const lines = localLines(kind, x);
        if (!lines) return [draw, h('p', { class: 'gd-gate' }, mark('triangle', 'amber', 14), h('span', { text: x.reach.text }))];
        const undo = h('details', { class: 'details-plain gd-more' }); smoothDetails(undo);
        undo.append(h('summary', null, icon('chevD', 14, 'chev'), 'やめるとき'), h('div', { class: 'gd-morebody' }, h('p', { text: '先に、この画面で鍵を無効にします。そのあと、このMacのターミナルで片付けます。' }), h('ol', { class: 'gd-lines' }, lines.undo.map(s => cmdStep(s)))));
        return [draw, h('p', { class: 'gd-lead', text: lines.connect.length ? 'このMacのターミナルで、上から順に実行します。パスワードやコードは貼りません。' : 'つなぎたいAIの設定に、このURLを登録します。' }),
          lines.connect.length ? h('ol', { class: 'gd-lines' }, lines.connect.map((s, i) => cmdStep(s, i))) : [h('div', { class: 'urlrow' }, h('code', { class: 'mono', 'aria-label': '相手に入れるURL' }, lines.url), copyBtn(lines.url, 'URL', 'URLをコピー')), askTable([ASK_ROWS[0], ['URL', '上の欄の値'], ...ASK_ROWS.slice(1), ['続けて使う許可', 'つけます。つけないと、鍵は10分で切れます']])],
          h('p', { class: 'muted', text: 'Kagiroiが止められるのは、この入口を通る操作だけです。このMacで動くAIは、自分の道具でほかのファイルにも触れます。' + (kind === 'mac-muse' ? '専用のプロファイルでは、Kagiroiの道具だけを選びます。' : '') }),
          activityBox(x), lines.undo.length ? undo : null, h('div', { class: 'gd-acts' }, btn('許可の画面が開いた', { variant: 'primary', on: () => openStep(kind, 'invite', true) }))];
      }
      if (kind === 'dots') {
        const outside = text => h('li', null, mark('dotted', '', 14), h('span', null, text), h('span', { class: 'sr', text: 'Kagiroiの外' }));
        return [draw, h('p', { class: 'gd-lead', text: 'トンネルの作成、鍵の発行、ログインは、あなたがOpenAIの画面とご自分の端末で行います。Kagiroiは鍵を受け取りません。' }),
          h('ul', { class: 'gd-outside' }, outside('プランを確かめる（書き込みまで使うには Business か Enterprise）'), outside('ChatGPTのWebに「Add custom MCP server」があるか確かめる'), outside('OpenAIの画面でトンネルを作る'), outside('実行時の鍵は、自分の端末の環境にだけ置く')),
          h('p', { text: 'ご自分の端末で実行する行（鍵は入っていません）' }), x.reach.port ? cmdBox('tunnel-client run --mcp-server-url http://127.0.0.1:' + x.reach.port + '/mcp', 'トンネルの行', 'トンネルの行をコピー') : null,
          h('p', { class: 'gd-chip' }, mark('dotted', '', 14), 'トンネルの状態は、Kagiroiからは見えません'),
          h('div', { class: 'gd-untested' }, h('b', { text: 'ここから先は、まだ実際に試していません。途中で止まっても、用意したものは残ります。' }), h('ul', null, h('li', { text: 'ChatGPTの側で、この接続を選べるか' }), h('li', { text: '公開アドレスとの違いで、登録が止まらないか' }), h('li', { text: '許可の画面まで、トンネルを通って届くか' })), h('p', { class: 'muted', text: '「試していない」は、このMacの中の模擬の相手では通ったが、OpenAIの側とつないだ記録はまだない、という意味です。' })),
          h('div', { class: 'gd-acts' }, btn('相手の側で登録へ', { variant: 'primary', on: () => openStep(kind, 'register', true) }))];
      }
      if (m.decided) return [draw, h('p', { class: 'gd-lead' }, marked(x.reach.text), ' 外から届くかは、最初の要求が来たときに分かります。'), x.reach.id === 'busy' ? h('p', { class: 'gd-gate' }, mark('triangle', 'amber', 14), h('span', { text: x.reach.text })) : null, h('div', { class: 'gd-acts' }, btn('相手の側で登録へ', { variant: 'primary', on: () => openStep(kind, 'register', true) }))];
      const moved = ((S.air.roster && S.air.roster.connections) || []).filter(c => c.oauth && !c.revoked).length;
      const who = kind === 'muse' ? 'Muse は' : 'この相手は';
      const question = 'カスタムコネクターを作るとき、私のアカウントで使える入口と必要な情報を教えてください。認証の方式（OAuthか、APIキーか）、URLの形、許可したあとに戻るホスト名、書き込みの操作ができるかも知りたいです。いまは説明だけお願いします。まだ何も登録しないでください。';
      const col = (title, list, tone) => h('section', { class: 'bd-col' }, h('h4', { text: title }), h('ul', null, list.map(t => h('li', null, mark(tone, '', 12), h('span', { text: t })))));
      return [h('div', { class: 'bd' }, h('p', { class: 'bd-title', text: 'ここは、あなたの決定が必要なところです' }), h('p', { text: who + '、公開された https の入口からしかこのMacに届きません。置き場所と費用は、まだ決まっていません。急がなくてかまいません。準備と練習はこのまま残ります。' })), draw,
        h('div', { class: 'bd-cols' }, col('できていること', ['入口の本体', '許可の画面', '中継のプログラム（このMacの中の試験まで）', '止める手段'], 'solid'), col('あなたが決めること', ['どこに置くか', '費用を払うか', '置き場所を動かす人を信頼できるか', 'いつまで開けるか'], 'ring'),
          col('開くと変わること', ['外から許可の画面が見えるようになります。あなたの許可なしに、参加も書き込みもできません。', '中継を動かす人は、通る内容と鍵を読めます。あなたが鍵を無効にするまで、許した範囲の操作もできます。承認や許可の追加はできません。', moved ? '名前を変えると、いまの許可証' + moved + '枚の鍵は使えなくなります。記録は残ります。' : '名前を変えると、あとで作った許可証の鍵は使えなくなります。記録は残ります。'], 'dotted')),
        h('p', { class: 'bd-here', text: 'いまはここまでです。用意したものは残ります。' }),
        h('div', { class: 'gd-acts' }, btn('ここで止めておく', { variant: 'primary', on: () => go('#/ai') }), kind === 'muse' ? btn('Museに聞く文をコピー', { icon: 'copy', on: () => copy(question, 'Museに聞く文') }) : null, btn('決めた日の手順を読む', { variant: 'ghost', on: () => { S.ui.publicDay = !S.ui.publicDay; update(); } })),
        S.ui.publicDay ? h('ol', { class: 'bd-day' }, h('li', { text: '置き場所と費用を決め、中継かトンネルを、その提供元の画面で用意します（Kagiroiの外）。' }), h('li', null, 'サーバーを、公開の名前を付けて起動し直します。', h('div', { class: 'cmd plain' }, h('code', { class: 'mono', text: 'python3 -I -S scripts/kagiroi_workbench.py --public-url https://（決めた名前）' }))), h('li', { text: 'この段が、ひとりでに「名乗って待ち受けています」に変わります。外から届くかは、最初の要求が来たときに分かります。' }), h('li', { text: '続きは runbook「external-ai-reachability-probe」の 6・7・12 にあります。' })) : null,
        kind === 'muse' ? h('p', { class: 'muted', text: 'Museが、クライアントシークレット・APIキー・CIMD・SSEのどれかを必須にしているときは、この方式にはまだ対応していません。ここで止まります。' }) : null,
        h('p', { class: 'muted', text: 'この画面は、何も公開せず、何も支払いません。' })];
    },
    register(kind, m, x) {
      const url = x.reach.mcpUrl;
      const tunnel = kind === 'dots';
      const usable = !!url && (x.reach.reach === 'declared_public' || tunnel);
      const rows = [ASK_ROWS[0], ['URL', tunnel ? 'トンネルの側で決まったURL' : '上の欄の値'], ...ASK_ROWS.slice(1), ['続けて使う許可', 'つけると、取り消すまで使い続けられます'], ['操作ごとの確認', '残したままにします']];
      const sheet = '名前: Kagiroi\nURL: ' + (url || '') + '\n認証: OAuth（自動で登録）\nクライアントIDとシークレット: なし\nAPIキー・パスワード: なし';
      return [h('div', { class: 'urlrow' + (usable ? '' : ' off') }, h('code', { class: 'mono', 'aria-label': '相手に入れるURL' }, url || '—'), usable ? copyBtn(url, 'URL', 'URLをコピー') : null),
        tunnel ? h('p', { class: 'muted', text: 'これはトンネルの向け先です。ChatGPTに入れるのは、トンネルの側で決まったURLです。' }) : !usable ? h('p', { class: 'gd-gate' }, mark('triangle', 'amber', 14), h('span', { text: 'このURLは、このMacの中でしか使えません。公開の入口が決まると、ここに入ります。' })) : null,
        askTable(rows),
        activityBox(x),
        h('div', { class: 'gd-acts' }, btn('許可の画面が開いた', { variant: 'primary', on: () => openStep(kind, 'invite', true) }), usable && !tunnel ? btn('URLをコピー', { icon: 'copy', on: () => copy(url, 'URL') }) : null, kind === 'muse' && usable ? btn('登録の文をコピー', { icon: 'copy', on: () => copy(sheet, '登録の文') }) : null)];
    },
    invite(kind, m, x) {
      const f = guideForm(kind), inv = x.invitation;
      if (x.permit || x.admission) return [h('p', { class: 'gd-lead', text: 'コードは使われました。次の段で、申請を照らします。' })];
      if (inv.state === 'live') {
        const left = h('span', { class: 'code-bar' }, h('i', { style: { '--v': String(Math.max(0, Math.min(1, inv.leftMs / 300000))) } }));
        return [h('div', { class: 'code', data: { until: String(inv.expiresAt) } }, h('div', { class: 'code-chars mono', 'aria-label': '招待コード ' + inv.code.split('').join(' ') }, h('span', { text: inv.code.slice(0, 4) }), h('span', { text: inv.code.slice(5) })), h('p', { class: 'code-hidden', text: '画面が隠れている間は出しません' }),
          h('div', { class: 'code-side' }, h('b', { class: 'num' }, countDown(inv.expiresAt)), left)),
          h('p', { class: 'gd-lead', text: '許可の画面に、あなたが入力します。AIや会話には渡しません。' }), h('p', { class: 'gd-strong', text: '入力する前に、その画面の「許可したあとの行き先」を見てください。' + (KagiroiView.GUIDES[kind].place === 'mac' ? 'このMacのAIなら、127.0.0.1 か localhost です。' : '') }),
          h('p', { class: 'muted' }, 'あと ', countDown(inv.expiresAt), '。1回だけ使えます。', inv.wrong ? ' 違うコードが入力されました（' + inv.wrong + '回）。' : ''), activityBox(x, 3),
          h('div', { class: 'gd-acts' }, btn('コピー', { icon: 'copy', on: () => copy(inv.code.replace('-', ''), '招待コード') }), btn('取り消す', { variant: 'danger', on: e => cancelInvite(x.task.task_id, e.currentTarget) }))];
      }
      if (inv.state === 'elsewhere') return [h('p', { class: 'gd-lead', text: inv.text }), h('p', { class: 'muted' }, 'あと ', countDown(inv.expiresAt)), h('div', { class: 'gd-acts' }, btn('取り消す', { variant: 'danger', on: e => cancelInvite(x.task.task_id, e.currentTarget, inv.id) }))];
      const tick = keep('guide-tick:' + kind + ':' + (x.task ? x.task.task_id : ''), () => { const c = h('input', { type: 'checkbox', id: 'page-open-' + kind }); return c; });
      const msg = keep('guide-invmsg:' + kind, () => h('p', { class: 'form-msg', role: 'status', 'aria-live': 'polite' }));
      const make = btn('コードを作る', { variant: 'primary', icon: 'key', disabled: !tick.checked, on: async e => {
        const b = e.currentTarget; b.disabled = true; msg.className = 'form-msg'; msg.textContent = 'コードを作っています…';
        const grant = guideGrant(kind, x.task);
        const made = KagiroiView.invitationRequest(airTask(x.task.task_id) || x.task, { role: grant.role, operations: grant.operations, displayName: f.name, provider: KagiroiView.GUIDES[kind].provider, grantExpiresAt: grant.until });
        if (made.error) { msg.className = 'form-msg error'; msg.textContent = made.error.text; b.disabled = false; return; }
        try {
          const a = await TaskApi.invite(made.body);
          S.air.own.set(x.task.task_id, Object.assign({}, a, { generation_id: generationId() }));
          S.ui.guideWaited = x.task.task_id;
          msg.textContent = ''; tick.checked = false; say('招待コードを作りました。5分のあいだ、1回だけ使えます。');
          await loadRoster();
        } catch (err) {
          const code = err && err.message;
          msg.className = 'form-msg error';
          msg.textContent = code === 'invitation_limit_reached' ? 'コードを作りすぎています。5分待ってください。' : code === 'entrance_closed' ? '入口を閉じています。開くのは、次の起動です。' : refusal(err);
          b.disabled = !tick.checked;
        }
        airChanged(); update();
      } });
      tick.onchange = () => { make.disabled = !tick.checked; };
      return [inv.text ? h('p', { class: 'gd-gate' }, mark('triangle', 'amber', 14), h('span', { text: inv.text })) : null,
        h('label', { class: 'bigcheck', for: 'page-open-' + kind }, tick, h('span', { text: '許可の画面（Kagiroi につなぐ）が、いま目の前に開いています' })),
        h('p', { class: 'muted', text: 'コードは5分だけ、1回だけ使えます。画面を開いてから作ると、あわてずに済みます。' }), activityBox(x, 3), msg, h('div', { class: 'gd-acts' }, make)];
    },
    match(kind, m, x) {
      if (x.permit) return [h('p', { class: 'gd-lead', text: '許可しました' + (x.permit.admittedAt ? '（記録 #' + x.permit.admittedAt + '）' : '') + '。' })];
      const rows = (S.air.admissions || []).filter(a => a.task_id === (x.task && x.task.task_id) && a.state === 'pending');
      const id = rows.some(a => a.admission_id === S.ui.matchPick) ? S.ui.matchPick : x.admission && rows.some(a => a.admission_id === x.admission.admission_id) ? x.admission.admission_id : rows[0] && rows[0].admission_id;
      const row = id ? listedRow(id) : null;
      const last = ((x.roster && x.roster.decided) || []).find(d => x.task && d.task_id === x.task.task_id && d.via !== 'attach');
      const was = last ? { denied: '前の申請は、' + KagiroiView.clockOf(last.decided_unix_ms) + ' に断りました。記録には何も残っていません。', expired: '前の申請は、時間が切れて消えました。', revoked: '前の申請は、許可の途中で取り消されました。' }[last.decision] : null;
      if (!row) return [was ? h('p', { class: 'muted', text: was }) : null, x.admission ? h('p', { class: 'muted', text: S.air.admissionsErr ? '申請の内容を読めません。' + refusal(S.air.admissionsErr) : '確認しています' }) : h('p', { class: 'gd-lead', text: 'コードが使われると、申請がここに届きます。' })];
      return [keep('match:' + row.id + ':' + (row.canApprove ? 1 : 0), () => matchPanel(row, { kind, practice: kind === 'practice' }))];
    },
    first(kind, m, x) {
      const p = x.permit;
      if (!p) return [];
      if (p.ended) return [h('p', { class: 'gd-lead', text: p.endedText }), receiptFor(p) || recordedReceipt(p), kind === 'practice' ? null : h('div', { class: 'gd-acts' }, btn('もう一度迎える', { variant: 'primary', href: '#/ai/new/' + kind + '?task=' + enc(p.taskId) + '&again=1' }))];
      if (p.ladder.first) {
        const t = p.ladder.first, at = KagiroiView.observedAt(airInfo(p.taskId).observed, t.accepted);
        return [h('div', { class: 'gd-first' }, mark('disc', 'green', 20), h('div', null, h('b', { text: '最初の操作が記録されました' }), h('dl', { class: 'gd-kv' }, h('dt', { text: 'だれが' }), h('dd', null, marked(p.name), p.provider === KagiroiView.LOCAL_TEST_PROVIDER ? '（模擬クライアント）' : '（外部AI・提供元は未確認）'), h('dt', { text: '何を' }), h('dd', { text: KagiroiView.operationWord(t.operation) + 'を1回' }), h('dt', { text: '記録' }), h('dd', { class: 'num', text: '#' + t.sequence + (at ? '（このMacが ' + KagiroiView.clockOf(at) + ' に受け付け）' : '') })))),
          h('p', { class: 'gd-unknown' }, h('b', { text: '分かっていないこと' }), p.provider === KagiroiView.LOCAL_TEST_PROVIDER ? '相手は練習の模擬クライアントです。MuseやChatGPTとつながることは、これでは分かりません。' : p.onThisMac ? '名前は、あなたが決めたものです。相手が本当に' + (KagiroiView.GUIDES[kind].name || 'そのAI') + 'かどうかは確かめていません。' : '相手が' + ({ openai_dots: 'OpenAI', meta_muse: 'Meta' }[p.provider] || 'その提供元') + 'かどうかは確かめていません。', 'これはMac側の記録で、Kagiroiの中での操作ではありません。')];
      }
      const ask = 'Kagiroi の kagiroi_describe を呼んで、自分の役割とできる操作を教えてください。そのあと kagiroi_interact を1回だけ使って、progress に「つながりました」と送ってください。ファイルはまだ変えないでください。';
      const lines = localLines(kind, x);
      return [h('p', { class: 'gd-lead', text: p.ladder.text }), ladderView(p.ladder, Date.now()),
        lines && lines.start ? h('ol', { class: 'gd-lines' }, cmdStep(lines.start)) : null,
        kind === 'practice' ? h('p', { class: 'muted', text: '練習の相手は、ひとりでに発言を1回送ります。ターミナルの「6/6」を見てください。' })
          : [h('p', { text: '相手に、この文を1回送ってください。' }), h('div', { class: 'askbox' }, h('p', { text: ask }), copyBtn(ask, '最初の依頼', '最初の依頼をコピー'))],
        h('div', { class: 'gd-acts' }, kind === 'practice' ? null : btn('最初の依頼をコピー', { variant: 'primary', icon: 'copy', on: () => copy(ask, '最初の依頼') }), p.actions.undo ? btn('違う相手だった：取り消す', { variant: 'danger', icon: 'x', on: e => runStop('key', p, e.currentTarget) }) : null)];
    },
    write(kind, m, x) {
      const p = x.permit;
      if (!p) return [];
      if (p.writer) return [h('p', { class: 'gd-lead' }, marked(p.name), 'が、この作業の書き込み担当です。'),
        h('p', { text: '相手に、この文を1回送ってください。何を頼んだかは、相手が Kagiroi から読みます。' }), h('div', { class: 'askbox' }, h('p', { text: KagiroiView.WORK_ASK }), copyBtn(KagiroiView.WORK_ASK, '本番の依頼', '本番の依頼をコピー')),
        h('div', { class: 'gd-acts' }, btn('許可証を見る', { href: permitHref(p) }))];
      if (!p.canWrite) return [h('p', { class: 'gd-lead', text: '読むだけの許可です。書き込みも任せるには、できることを変えて、新しい許可証で入れ直します。' }), h('div', { class: 'gd-acts' }, btn('許可証を見る', { href: permitHref(p) }))];
      return [h('p', { class: 'gd-lead' }, marked(p.name), 'に、この作業の書き込みと検証を任せます。同時に任せられるのは1人です。'),
        p.ladder.reached < 4 ? h('p', { class: 'muted', text: 'まだ連絡は来ていません。任せても、最初の記録があるまで「書いている」とは出しません。' }) : null,
        h('div', { class: 'gd-acts' }, btn('あとで', { variant: 'primary', on: () => go(permitHref(p)) }), p.actions.write ? btn('任せる（パスキー）', { icon: 'key', on: () => openWriterSheet(p) }) : h('span', { class: 'muted', text: 'いまは任せられません。ほかの担当がいるか、作業が別の段にあります。' }))];
    },
    stop(kind, m, x) {
      const p = x.permit;
      if (!p) return [];
      const revoked = /^revoked/.test(p.state);
      const ended = x.task && TERMINAL.has(x.task.state);
      return [h('p', { class: 'gd-lead', text: ended ? '練習は片付きました。ここまでの画面は、本番でも同じです。' : revoked ? '鍵を無効にしました。ターミナルには「断られました（取り消されています）」と出ます。' : '本番の前に、止めるところを一度見ておきます。鍵を無効にすると、次の要求から断られます。' }),
        receiptFor(p) || (revoked ? recordedReceipt(p) : null),
        h('div', { class: 'gd-acts' }, !revoked && p.actions.revokeKey ? btn('鍵を無効にする', { variant: 'primary', icon: 'stop', on: e => runStop('key', p, e.currentTarget) }) : null,
          revoked && !ended ? btn('片付ける', { variant: 'primary', on: async e => { e.currentTarget.disabled = true; try { await TaskApi.cancel(x.task.task_id); } catch (err) { toast(refusal(err), 'error'); } await reread([x.task.task_id]); } }) : null,
          ended ? btn('外部AIの画面へ', { variant: 'primary', href: '#/ai' }) : null),
        ended ? h('p', { class: 'muted', text: '同じところ: 許可の画面、コード、行き先、6文字、パスキー、記録、停止／違うところ: 相手、通り道、行き先（127.0.0.1）' }) : null];
    },
  };
  // The passkey's registration in place; the code is the one the server's own
  // terminal showed and goes nowhere but the request.
  function registerBox() {
    const code = h('input', { class: 'input mono', placeholder: 'XXXX-XXXX', maxlength: '9', spellcheck: 'false', autocomplete: 'off', autocapitalize: 'characters', 'aria-label': '登録コード', id: 'reg-code' });
    const label = h('input', { class: 'input', value: 'このMac', maxlength: '64', spellcheck: 'false', autocomplete: 'off', 'aria-label': 'パスキーの名前', id: 'reg-label' });
    const msg = h('p', { class: 'form-msg', role: 'status', 'aria-live': 'polite', text: '登録コードは、サーバーを起動した端末にだけ出ます。' });
    const b = btn('このMacのパスキーを登録', { variant: 'primary', icon: 'key', type: 'submit' });
    const form = h('form', { class: 'prep-reg' }, h('label', { class: 'field' }, h('span', { text: '登録コード' }), code), h('label', { class: 'field' }, h('span', { text: 'パスキーの名前' }), label), b, msg);
    form.addEventListener('submit', async e => {
      e.preventDefault();
      b.disabled = true; msg.className = 'form-msg'; msg.textContent = 'パスキー を待っています…';
      try { await TaskApi.registerPresence(label.value.trim(), code.value); code.value = ''; toast('パスキーを登録しました', 'plain'); S.kept.delete('guide-reg'); await loadPresence(); update(); }
      catch (err) { b.disabled = false; msg.className = 'form-msg error'; msg.textContent = err.message === 'presence_bootstrap_invalid' ? 'コードが違います。1秒おいて入れ直してください。' : err.message === 'presence_bootstrap_unavailable' ? 'この起動では、登録コードが出ていません。端末で起動し直してください。' : presenceText(err) || refusal(err); }
    });
    return h('li', { class: 'prep-regrow' }, form);
  }
  function nameField(kind) {
    const f = guideForm(kind);
    const clash = h('small', { class: 'mt-clash', role: 'status', 'aria-live': 'polite' });
    const input = keep('guide-name:' + kind, () => h('input', { class: 'input gd-name', id: 'gd-name-' + kind, value: f.name, maxlength: '64', spellcheck: 'false', autocomplete: 'off', 'aria-label': '名前', placeholder: '例: アシスタント' }));
    const check = () => { const hit = KagiroiView.nameClash(f.name, permits().living); const made = KagiroiView.admissionApproval({ displayName: f.name, provider: 'other' }); clash.textContent = hit ? hit.text : f.name && made.error ? made.error.text : ''; return !hit && !made.error; };
    input.oninput = () => { f.name = input.value; f.named = true; check(); paintDraft(); };
    check();
    return h('label', { class: 'field' }, h('span', { text: '名前（あなたが決める）' }), input, clash);
  }
  function untilField(kind, task) {
    const f = guideForm(kind);
    if (!task && f.until === 'task') f.until = 'day';
    const seg = segmented({ label: '期限', size: 'sm', value: f.until, options: UNTIL.filter(([id]) => id !== 'task' || task).map(([id, label]) => ({ id, label })), onChange: id => { f.until = id; paintDraft(); const r = document.querySelector('.gd-read'); if (r) { const g = guideGrant(kind, task); r.textContent = KagiroiView.grantSentence(g.role, g.operations, g.work, g.until, Date.now()); } } });
    return h('div', { class: 'field' }, h('span', { text: '期限' }), seg);
  }
  let paintDraft = () => { };
  function grantForm(kind) {
    const f = guideForm(kind), g = KagiroiView.GUIDES[kind];
    const read = h('p', { class: 'gd-read', 'aria-live': 'polite' });
    const msg = h('p', { class: 'form-msg', role: 'status', 'aria-live': 'polite' });
    const go1 = btn('この内容で用意する', { variant: 'primary', type: 'submit' });
    const intent = h('textarea', { class: 'input', rows: '2', maxlength: '16384', spellcheck: 'false', placeholder: '例: 起動の説明を、いまの動きに合わせて直す', 'aria-label': '何を' });
    const path = h('textarea', { class: 'input mono', rows: '2', spellcheck: 'false', placeholder: 'README.md\ndocs', 'aria-label': '変えてよい場所（1行に1つ）' });
    const readPath = h('textarea', { class: 'input mono', rows: '2', spellcheck: 'false', placeholder: '空なら、変えてよい場所と同じです', 'aria-label': '読んでよい場所（1行に1つ）' });
    const tests = h('input', { type: 'checkbox', role: 'switch', 'aria-label': 'テストの実行' }), seen = h('input', { type: 'checkbox' });
    const profile = h('select', { class: 'input', 'aria-label': '検証の方法' }, h('option', { value: 'rust_cargo_test', text: 'cargo test（隔離、ネットワークなし）' }), h('option', { value: 'kagiroi_development_cycle', text: 'Kagiroiの開発サイクル' }));
    const meets = scopeNote(() => KagiroiView.pathList(path.value), { profile, resident: true, field: path, implicitRead: true });
    const seenRow = h('label', { class: 'kp-warn gd-seen', hidden: true }, seen, h('span', { text: 'テストを走らせている間は、読んでよい場所の外も見えます（この版のファイルすべて）。' }));
    const work = h('div', { class: 'gd-workform', hidden: true }, h('label', { class: 'field' }, h('span', { text: '何を' }), intent, h('small', { class: 'muted', text: KagiroiView.INTENT_NOTE })), h('div', { class: 'gd-two' }, h('label', { class: 'field' }, h('span', { text: '変えてよい場所' }), path), h('label', { class: 'field' }, h('span', { text: '読んでよい場所' }), readPath)), meets, h('p', { class: 'muted', text: '何人かに同時に頼むときは、AIごとに作業を分け、変えてよい場所が重ならないようにします。' }), h('label', { class: 'gd-switch' }, tests, h('span', null, h('b', { text: 'テストの実行' }), h('small', { text: 'ネットワークなしの、隔離した場所で動かします。' }))), seenRow);
    const radio = (id, title, text) => { const r = h('input', { type: 'radio', name: 'gd-scope-' + kind, value: id, checked: f.scope === id ? true : null }); r.addEventListener('change', () => { f.scope = id; f.ops = null; show(); }); return h('label', { class: 'gd-card' }, r, h('span', null, h('b', { text: title }), h('small', { text }))); };
    const ops = h('div', { class: 'gd-ops' });
    const cand = h('select', { class: 'input', 'aria-label': '検証に出せる回数' }, [1, 2, 3].map(n => h('option', { value: String(n), text: n + '回', selected: n === 3 ? true : null })));
    const handoff = h('input', { type: 'checkbox' });
    const more = h('details', { class: 'details-plain gd-more' }); smoothDetails(more);
    more.append(h('summary', null, icon('chevD', 14, 'chev'), 'くわしく'), h('div', { class: 'gd-morebody' }, h('div', { class: 'gd-two' }, h('label', { class: 'field' }, h('span', { text: '検証の方法' }), profile), h('label', { class: 'field' }, h('span', { text: '検証に出せる回数' }), cand)), h('div', { class: 'field' }, h('span', { text: 'できる操作' }), ops),
      h('label', { class: 'gd-switch' }, handoff, h('span', null, h('b', { text: '引き継ぎを許す' }), h('small', { text: 'この相手は、あなたの確認なしで、書き込み担当をほかの参加者に渡せます。' }))), h('p', { class: 'muted' }, 'いまの形式で、すべての欄を自分で書くこともできます。', h('a', { href: '#/new', on: { click: () => { S.ui.newMode = 'resident'; } } }, '細かく決める'))));
    const pickOpen = h('details', { class: 'details-plain gd-more' }); smoothDetails(pickOpen);
    const pickBox = h('div', { class: 'gd-pick' });
    pickOpen.append(h('summary', null, icon('chevD', 14, 'chev'), '前に作った作業を使う'), pickBox);
    const free = () => airTasksAll().filter(t => !TERMINAL.has(t.state) && !t.cancel_requested && t.external.expired !== true && !(t.external.residents || []).length && KagiroiView.isPractice(t) === (kind === 'practice'));
    function paintPick() {
      const list = free();
      pickOpen.hidden = !list.length;
      pickBox.replaceChildren(...list.slice(-8).map(t => h('button', { class: 'gd-pickrow', type: 'button', on: { click: () => go('#/ai/new/' + kind + '?task=' + enc(t.task_id)) } }, h('b', null, marked(KagiroiView.titleOf(t.request.intent))), h('small', { text: '読んでよい場所 ' + (workOf(t).read_scope || []).slice(0, 2).join('、') + ' ・ ' + KagiroiView.whenOf(workOf(t).expires_at_unix_ms, Date.now()) + ' まで' }))));
    }
    const untilBox = h('div');
    function show() {
      work.hidden = f.scope !== 'work'; more.hidden = f.scope !== 'work';
      f.until = f.scope === 'talk' ? 'day' : f.until;
      paint();
    }
    function paint() {
      const grant = guideGrant(kind, null);
      read.textContent = KagiroiView.grantSentence(grant.role, grant.operations, grant.work, grant.until, Date.now());
      seenRow.hidden = !tests.checked;
      if (f.scope === 'work') ops.replaceChildren(...grant.options.filter(o => o.id !== 'handoff').map(o => { const c = h('input', { type: 'checkbox', checked: grant.operations.includes(o.id) ? true : null, disabled: o.allowed ? null : true }); c.addEventListener('change', () => { const set = new Set(grant.operations); if (c.checked) set.add(o.id); else set.delete(o.id); f.ops = set; paint(); }); return h('label', { class: 'gd-op', title: o.why || null }, c, h('span', { text: o.label + (o.why ? '（' + o.why + '）' : '') })); }));
      paintPick(); paintDraft();
    }
    untilBox.replaceChildren(untilField(kind, null));
    intent.addEventListener('input', () => { f.intent = intent.value; paintDraft(); });
    path.addEventListener('input', () => { f.path = path.value; meets._paint(); paint(); });
    readPath.addEventListener('input', () => { f.read = readPath.value; paint(); });
    tests.addEventListener('change', () => { f.tests = tests.checked; f.ops = null; if (!tests.checked) seen.checked = false; paint(); });
    seen.addEventListener('change', () => { f.seen = seen.checked; });
    handoff.addEventListener('change', () => { const set = new Set(guideGrant(kind, null).operations); if (handoff.checked) set.add('handoff'); else set.delete('handoff'); f.ops = set; paint(); });
    const el = h('form', { class: 'gd-form', novalidate: true }, nameField(kind), h('div', { class: 'field' }, h('span', { text: '提供元' }), h('p', { class: 'gd-prov' }, glyph('owner'), h('span', { text: (KagiroiView.RESIDENT_PROVIDERS.find(p => p.id === g.provider) || {}).label + (g.route === 'terminal' ? '（このMacのAIは、どれも「その他」と記録します。Kagiroiは確かめません）' : '（この道で決まっています。Kagiroiは確かめません）') }))),
      h('div', { class: 'gd-cards', role: 'radiogroup', 'aria-label': '任せること' }, radio('talk', 'まず話すだけ（おすすめ）', '見えるもの README.md ・ 読む、発言する ・ 1日'), radio('work', '作業を頼む', '変えてよい場所を決めて、書き込みも任せられるようにします')), work, untilBox, more, read, pickOpen, msg,
      h('div', { class: 'gd-acts' }, go1, h('small', { class: 'muted', text: 'まだ、だれにも何も許しません。' })));
    el.addEventListener('submit', async e => {
      e.preventDefault();
      const say1 = (text, tone) => { msg.className = 'form-msg' + (tone ? ' ' + tone : ''); msg.textContent = text; };
      const scopeBefore = [f.scope, path.value, profile.value];
      const selectionPending = () => f.scope === 'work' && meets._selecting();
      if (selectionPending()) { say1('ファイルの選択を反映するか、選択を解除してください。', 'error'); return; }
      const made0 = KagiroiView.admissionApproval({ displayName: f.name, provider: g.provider });
      if (made0.error) { say1(made0.error.text, 'error'); return; }
      const hit = KagiroiView.nameClash(f.name, permits().living);
      if (hit) { say1(hit.text, 'error'); return; }
      if (f.scope === 'work' && tests.checked && !seen.checked) { say1('テストの実行を許すには、読んでよい場所の外も見えることを確かめて、印を付けてください。', 'error'); seen.focus(); return; }
      go1.disabled = true; say1('用意しています…');
      let head = null;
      try { head = ((await TaskApi.source()).head) || {}; } catch (_) { head = {}; }
      if (!head.commit) { say1('元のソースを確かめられません。', 'error'); go1.disabled = false; return; }
      if (selectionPending() || scopeBefore[0] !== f.scope || scopeBefore[1] !== path.value || scopeBefore[2] !== profile.value) {
        say1('変更範囲をもう一度確認してください。', 'error'); go1.disabled = false; return;
      }
      const now = Date.now(), talk = f.scope === 'talk', grant = guideGrant(kind, null);
      const text = talk ? f.name.trim() + 'とつながることを確かめる' : intent.value.trim();
      const draft = KagiroiView.residentDraft(f.draft, { intent: (kind === 'practice' && text ? KagiroiView.PRACTICE : '') + text, pathScope: talk ? 'README.md' : path.value, readScope: talk ? 'README.md' : readPath.value.trim() || path.value, profile: talk ? 'rust_cargo_test' : profile.value, executeTests: !talk && tests.checked, baseVisible: !talk && seen.checked, maxCandidates: Number(cand.value),
        hours: Math.max(1, Math.ceil((grant.until - now) / 3600000)), now, repository: S.ctx && S.ctx.repository, commit: head.commit, service: S.ctx && S.ctx.repository ? S.ctx.repository.split('/').filter(Boolean).pop() : null }, () => 'resident-' + crypto.randomUUID());
      if (draft.error) { say1(draft.error.text, 'error'); go1.disabled = false; return; }
      f.draft = draft;
      for (let again = false; ; again = true) {
        try {
          const data = await TaskApi.submit(draft.body);
          f.draft = null;
          S.kept.delete('guide-grant:' + kind);
          if (again) toast('同じ依頼を送り直しました。作業は一つだけです。', 'plain');
          await sync();
          location.replace('#/ai/new/' + kind + '?task=' + enc(data.task.task_id));
          return;
        } catch (err) {
          if (KagiroiView.lostAnswer(err).lost && !again) { say1('返事がありません。同じ依頼を送り直しています。'); continue; }
          say1(KagiroiView.lostAnswer(err).lost ? '返事がありません。もう一度押すと、同じ依頼を送り直します。作業は増えません。' : KagiroiView.residentCreateRefusal(err), 'error');
          go1.disabled = false; return;
        }
      }
    });
    show();
    return el;
  }
  async function cancelInvite(taskId, b, id) {
    const own = S.air.own.get(taskId);
    if (b) b.disabled = true;
    try { await TaskApi.cancelInvitation(id || (own && own.invitation_id)); if (own && (!id || id === own.invitation_id)) { own.cancelled = true; own.ended = true; } say('招待を取り消しました'); }
    catch (e) { if (e.message !== 'invitation_not_open') { toast(refusal(e), 'error'); if (b) b.disabled = false; } }
    await loadRoster(); update();
  }
  function activityBox(x, max) {
    const list = KagiroiView.activityOf(x.roster, max || 8);
    return h('section', { class: 'ai-act', 'aria-label': '入口で起きたこと' }, h('h4', null, '入口で起きたこと', h('small', { text: '時刻は、この起動で受け付けた分だけです' })),
      list.length ? h('ul', null, list.map(a => h('li', null, h('time', { class: 'num', text: KagiroiView.clockOf(a.at) }), h('span', null, marked(a.text))))) : h('p', { class: 'muted', text: 'まだ、何も届いていません。' }),
      !list.length && S.ui.guideAt && Date.now() - S.ui.guideAt > 60000 ? h('p', { class: 'muted', text: 'まだ、入口には何も届いていません。登録の途中なら、そのまま続けてください。' }) : null,
      x.reach && x.reach.id === 'busy' ? h('p', { class: 'muted', text: x.reach.text }) : null);
  }
  // このMac ─ 入口 ─ 相手, as lines: solid where a request came over that leg
  // in this run, dashed where none has, a gap where Kagiroi cannot know.
  function routeDrawing(kind, x) {
    const some = KagiroiView.guideHeard(kind, x.roster, x.permit);
    const relayed = !!(x.reach && x.reach.relayedAt);
    const g = KagiroiView.GUIDES[kind], practice = kind === 'practice', near = g.place === 'mac', dots = kind === 'dots';
    const who = near && !practice ? guideForm(kind).name || 'このMacのAI' : g.name || 'ほかの外部AI';
    const slim = innerWidth < 560, W = slim ? 336 : 600, half = slim ? 46 : 56, X = slim ? [47, 168, 289] : [60, 300, 540];
    const s = svgEl('svg', { viewBox: '0 0 ' + W + ' 88', class: 'route', role: 'img', 'aria-label': 'このMacの入口と' + who + 'のあいだ: ' + (near ? (some ? '要求が届いています' : 'まだ何も届いていません') : dots ? (some ? '入口に要求が届いています。トンネルの先は見えません' : 'トンネルの先は見えません') : relayed ? '中継を通った要求が届いています' : '公開の入口は未決定か、まだ何も届いていません') });
    const node = (x0, label, sub) => { s.append(svgEl('rect', { x: x0 - half, y: 22, width: half * 2, height: 44, rx: 10, class: 'node' })); const t = svgEl('text', { x: x0, y: sub ? 41 : 48, class: 't' }); t.textContent = label; s.append(t); if (sub) { const u = svgEl('text', { x: x0, y: 57, class: 'u' }); u.textContent = sub; s.append(u); } };
    const leg = (a, b, cls) => s.append(svgEl('line', { x1: a, y1: 44, x2: b, y2: 44, class: 'leg ' + cls }));
    const word = (x0, text) => { const t = svgEl('text', { x: x0, y: 34, class: 'w' }); t.textContent = text; s.append(t); };
    node(X[0], 'このMac', '作業サーバー'); node(X[1], '入口', x.reach && x.reach.port ? (slim ? '' : '127.0.0.1') + ':' + x.reach.port : 'なし'); node(X[2], who, practice ? (slim ? '模擬' : '模擬クライアント') : near ? 'このMacの中' : '相手');
    const edge = half + 2, mid = (X[1] + X[2]) / 2;
    leg(X[0] + edge, X[1] - edge, some ? 'solid' : 'dashed');
    if (near) leg(X[1] + edge, X[2] - edge, some ? 'solid' : 'dashed');
    else { const room = slim ? 8 : 28; if (!slim) leg(X[1] + edge, mid - room, 'dashed'); word(mid, slim ? '' : '見えません'); if (!slim || relayed) leg(mid + room, X[2] - edge, relayed ? 'solid' : 'dashed'); s.append(svgEl('circle', { cx: mid, cy: 44, r: 3, class: 'gap' }), svgEl('circle', { cx: mid - (slim ? 9 : 12), cy: 44, r: 2, class: 'gap' }), svgEl('circle', { cx: mid + (slim ? 9 : 12), cy: 44, r: 2, class: 'gap' })); if (slim) { const t = svgEl('text', { x: mid, y: 80, class: 'w' }); t.textContent = '見えません'; s.append(t); } }
    return h('div', { class: 'route-box' }, s);
  }
  function openStep(kind, id, focus) {
    S.ui.guideOpen = S.ui.guideOpen || {};
    S.ui.guideOpen[kind] = id;
    update();
    if (focus) requestAnimationFrame(() => { const b = document.querySelector('.gd-step[data-step="' + id + '"] .gd-head'); if (b) { b.focus({ preventScroll: true }); b.scrollIntoView({ block: 'start', behavior: reduced() ? 'auto' : 'smooth' }); } });
  }
  function guideView(kind) {
    const g = KagiroiView.GUIDES[kind];
    setTitle(kind === 'practice' ? '練習 · 外部AI' : '外部AIを迎える');
    S.ui.guideAt = Date.now();
    const f = frame([{ label: '外部AI', icon: 'air', href: '#/ai' }, { label: kind === 'practice' ? '練習' : '迎える' }], [freshEl()]);
    const wrap = h('div', { class: 'ai gd' + (kind === 'practice' ? ' practice' : '') });
    const head = h('header', { class: 'gd-top' }), list = h('ol', { class: 'gd-steps' }), side = h('aside', { class: 'gd-side', 'aria-label': '許可証' });
    const main = h('div', { class: 'gd-main' }, list);
    wrap.append(head, h('div', { class: 'gd-cols' }, main, side));
    f.scroll.append(wrap);
    let lastCurrent = null;
    list.addEventListener('keydown', e => {
      if ((e.key !== 'ArrowDown' && e.key !== 'ArrowUp') || !e.target.classList.contains('gd-head')) return;
      const heads = [...list.querySelectorAll('.gd-head')], at = heads.indexOf(e.target);
      e.preventDefault();
      heads[Math.max(0, Math.min(heads.length - 1, at + (e.key === 'ArrowDown' ? 1 : -1)))].focus();
    });
    const stepEls = new Map();
    return () => {
      fillBanners(f.banners);
      const taskId = S.route.query.get('task');
      const x = guideFacts(kind, taskId && ID_RE.test(taskId) ? taskId : null);
      const m = KagiroiView.guideModel(kind, x);
      S.ui.guideOpen = S.ui.guideOpen || {};
      if (lastCurrent !== m.current) {
        S.ui.guideOpen[kind] = m.current;
        const step = m.steps.find(s => s.id === m.current);
        if (lastCurrent) say(step.title);
        // The step the owner is on comes into view, also when the page is reopened.
        if (step.n > 2) afterRender(() => { const el = stepEls.get(m.current); if (el && el.li.isConnected) el.li.scrollIntoView({ block: el.li.offsetHeight > f.scroll.clientHeight - 80 ? 'start' : 'nearest', behavior: lastCurrent && !reduced() ? 'smooth' : 'auto' }); });
        lastCurrent = m.current;
      }
      const open = S.ui.guideOpen[kind];
      fill(head, JSON.stringify([m.title, m.status, m.practice]), () => [h('a', { class: 'gd-back', href: '#/ai' }, icon('back', 14), '外部AI'), h('h1', { text: m.title }), h('p', { class: 'gd-status', role: 'status', text: m.status }),
        m.practice ? h('p', { class: 'gd-practice' }, icon('flask', 14), h('span', { text: '練習です。相手は模擬クライアントで、MuseやChatGPTではありません。このMacの外には出ません。' })) : null]);
      paintDraft = () => {
        const grant = guideGrant(kind, x.task), form = guideForm(kind);
        const model = x.permit || draftPermit({ name: form.name, provider: g.provider, role: grant.role, operations: grant.operations, work: grant.work, title: x.task ? KagiroiView.titleOf(x.task.request.intent) : form.scope === 'talk' ? (form.name ? form.name + 'とつながることを確かめる' : '（これから）') : form.intent || '（これから）', expiresAt: grant.until, facts: [{ mark: 'owner', text: g.provider === KagiroiView.LOCAL_TEST_PROVIDER ? '模擬クライアント（あなたの選択）' : '提供元は未確認（あなたの選択: ' + (KagiroiView.RESIDENT_PROVIDERS.find(p => p.id === g.provider) || {}).label + '）' }] });
        const fold = S.ui.guideFold !== false;
        fill(side, JSON.stringify([x.permit ? permitKey(x.permit) : [model.name, model.can, model.cannot, model.expiresAt ? Math.floor(model.expiresAt / 60000) : 0, model.work], fold, S.airV]), () => {
          const d = h('details', { class: 'gd-fold', open: innerWidth > 820 ? true : null });
          d.append(h('summary', null, icon('chevD', 14, 'chev'), h('b', { text: x.permit ? '許可証' : '許可証の下書き' }), h('span', { class: 'muted', text: model.name || '名前はこれから' })), permitCard(model, { draft: !x.permit, heading: 'h2', actions: false, receipt: false }));
          return d;
        });
      };
      const keyBase = [S.airV, S.conn.state, x.reach, x.gate, x.invitation && x.invitation.state, S.ui.publicDay, S.ui.matchPick, taskId, Date.now() - S.ui.guideAt > 60000];
      const wanted = [];
      for (const s of m.steps) {
        let el = stepEls.get(s.id);
        if (!el) { const hd = h('button', { class: 'gd-head', type: 'button' }), body = h('div', { class: 'gd-body', id: 'gd-body-' + s.id, role: 'region' }); hd.addEventListener('click', () => { S.ui.guideOpen[kind] = S.ui.guideOpen[kind] === s.id ? null : s.id; update(); }); el = { li: h('li', { class: 'gd-step', data: { step: s.id } }, h('h2', null, hd), body), hd, body }; stepEls.set(s.id, el); }
        const isOpen = open === s.id;
        el.li.className = 'gd-step is-' + s.state + (isOpen ? ' open' : '') + (m.current === s.id ? ' current' : '');
        if (m.current === s.id) el.li.setAttribute('aria-current', 'step'); else el.li.removeAttribute('aria-current');
        el.hd.setAttribute('aria-expanded', isOpen ? 'true' : 'false'); el.hd.setAttribute('aria-controls', 'gd-body-' + s.id);
        el.body.hidden = !isOpen; el.body.setAttribute('aria-label', s.title);
        fill(el.hd, JSON.stringify([s.n, s.title, s.state, s.brief]), () => [stepMark(s), h('span', { class: 'gd-num num', text: String(s.n) }), h('span', { class: 'gd-tt' }, h('b', { text: s.title }), s.brief ? h('small', { text: s.brief }) : null), h('span', { class: 'gd-word', text: STEP_WORD[s.state] }), icon('chevD', 14, 'chev')]);
        if (isOpen) {
          fill(el.body, JSON.stringify([s.id, s.state, s.lock, keyBase, x.permit ? permitKey(x.permit) : null, s.id === 'route' || s.id === 'first' ? guideForm(kind).name : null]), () => (s.state === 'locked' && s.lock ? [h('p', { class: 'gd-lock' }, mark('lock', '', 16), h('span', { text: s.lock })), x.gate && !x.gate.open && s.lock === x.gate.text ? hintLine() : null, !x.pageOk && s.lock.startsWith('localhost') ? btn('localhostで開き直す', { icon: 'external', href: TaskApi.passkeyPage().url }) : null] : GUIDE_BODY[s.id](kind, m, x)));
        }
        wanted.push(el.li);
      }
      wanted.forEach((li, i) => { if (list.children[i] !== li) list.insertBefore(li, list.children[i] || null); });
      while (list.children.length > wanted.length) list.lastChild.remove();
      paintDraft();
    };
  }
  // ---- External AI: ホーム and the full page of one permit.
  const DECISION_MARK = { unconfirmed: ['double', 'red'], unknown: ['hatched', 'red'], admission: ['triangle', 'amber'], review: ['triangle', 'amber'], hold: ['triangle', 'amber'], nowriter: ['ring', 'blue'] };
  function decisionGo(d) {
    if (d.kind === 'admission') return { label: '確かめる', on: () => openMatch(d.admissionId) };
    if (d.kind === 'unknown' || d.kind === 'unconfirmed') return { label: '確かめる', href: '#/tasks/' + enc(d.taskId) + '?tab=unknown' };
    if (d.kind === 'review') return { label: '差分を読む', href: '#/inbox?task=' + enc(d.taskId) };
    if (d.kind === 'hold') return { label: '内容を見る', href: '#/tasks/' + enc(d.taskId) };
    const p = d.subject ? permitFor(d.taskId, d.subject) : null;
    return p ? { label: '任せる（パスキー）', on: () => openWriterSheet(p) } : { label: '開く', href: '#/tasks/' + enc(d.taskId) };
  }
  function decisionCard(d, open) {
    const [shape, tone] = DECISION_MARK[d.kind], act = decisionGo(d);
    return h('article', { class: 'dq ' + d.kind + (open ? ' open' : ''), 'aria-label': d.label },
      mark(shape, tone, 16), h('div', { class: 'dq-main' }, h('small', { text: d.label }), h('b', null, marked(d.title)), open ? h('p', { text: d.text }) : null, open && d.work ? h('p', { class: 'muted' }, marked(d.work)) : null),
      h('div', { class: 'dq-acts' }, btn(act.label, { variant: open && d.kind !== 'nowriter' ? 'primary' : null, href: act.href, on: act.on })));
  }
  const GUIDE_ICON = { command: 'flask', terminal: 'terminal', tunnel: 'plug', public: 'globe' };
  function guideCards() {
    const r = reach(), practiced = airTasksAll().some(t => KagiroiView.isPractice(t) && (t.external.residents || []).some(x => { const p = permitFor(t.task_id, x.subject_id); return p && p.firstOk; }));
    const ready = airTasksAll().filter(t => !TERMINAL.has(t.state) && !t.cancel_requested && t.external.expired !== true && !(t.external.residents || []).length && !KagiroiView.isPractice(t)).length;
    const pub = r.reach === 'declared_public';
    const state = { practice: practiced ? '練習済み' : 'おすすめ', muse: ready ? 'Muse: 用意できた作業 ' + ready + '件・公開の入口は' + (pub ? '名乗り中' : '未決定') : null };
    return h('section', { class: 'ai-sec', 'aria-labelledby': 'ai-welcome' }, h('h2', { id: 'ai-welcome', text: '迎える' }),
      KagiroiView.GUIDE_PLACES.map(place => [h('h3', { class: 'ai-place' }, place.label, h('small', { text: place.note })), h('div', { class: 'ai-cards' }, Object.values(KagiroiView.GUIDES).filter(g => g.place === place.id).map(g => h('a', { class: 'ai-card ' + g.id, href: '#/ai/new/' + g.id }, h('span', { class: 'ai-cardtop' }, icon(GUIDE_ICON[g.route], 16), h('b', { text: g.short || g.title })), h('p', { text: g.card }), state[g.id] ? h('small', { class: g.id === 'practice' && !practiced ? 'rec' : null, text: state[g.id] }) : null)))]));
  }
  function aiHome() {
    setTitle('外部AI');
    const f = frame([{ label: '外部AI', icon: 'air' }], [freshEl()]);
    const wrap = h('div', { class: 'ai home' });
    const strip = h('div', { class: 'ai-strip' }), note = h('div'), wait = h('div'), list = h('div'), cards = h('div'), done = h('div');
    wrap.append(strip, note, wait, list, cards, done);
    f.scroll.append(wrap);
    return () => {
      fillBanners(f.banners);
      const ps = permits(), ds = decisions(), r = reach(), g = generation();
      const lost = S.conn.ok === false, loading = S.tasks === null || (!S.air.roster && !S.air.rosterErr && !(S.ctx && S.ctx.resident_entrance && S.ctx.resident_entrance.available === false));
      const s = KagiroiView.rosterSentence({ permits: S.tasks ? ps : null, decisions: ds, reach: r, lost, lastAt: S.conn.at, loading });
      const alarms = ps.ended.filter(p => autoRevoked(p) && !autoSeen(p));
      const key = JSON.stringify([S.air.stops.size || S.air.stopAll ? S.airV : 0, S.air.stopsV, !!S.air.restarted, S.air.rosterErr && S.air.rosterErr.message, S.conn.ok, S.conn.state, s, r.id, g && g.state, ds.map(d => [d.id, d.title]), ps.living.map(permitKey), ps.ended.map(p => p.key + p.state), alarms.length, airTasksAll().length]);
      fill(strip, key, () => [h('div', { class: 'ai-stripmain' }, h('h1', { class: s.tone, text: s.text }), h('p', { class: 'ai-stripsub' }, h('span', { class: 'ai-macside', text: 'Mac側のみ' }), agoEl('に確認'), g ? h('span', { class: g.state === 'open' ? '' : 'amber', text: 'このサーバーは ' + KagiroiView.clockOf(g.endsAt) + ' まで' }) : null)),
        btn('すべて止める', { icon: 'stop', aria: 'すべて止める', on: e => openStopAll(e.currentTarget) })]);
      strip.querySelector('.btn').setAttribute('aria-haspopup', 'dialog'); strip.querySelector('.btn').classList.add('ai-stopall');
      fill(note, 'n' + key + (S.air.rosterErr ? S.air.rosterErr.message : ''), () => [restartCard(), stopAllView(), orphanReceipts(ps),
        r.id === 'off' || r.id === 'unusable' ? h('div', { class: 'ai-note' }, mark('dotted', '', 14), h('div', null, h('p', { text: r.text }), hintLine())) : null,
        g && g.state === 'late' ? h('div', { class: 'ai-note amber' }, mark('triangle', 'amber', 14), h('p', { text: g.text })) : null,
        S.air.rosterErr && S.air.roster ? h('div', { class: 'ai-note amber' }, mark('triangle', 'amber', 14), h('p', { text: '許可証の一覧を読めません（' + S.air.rosterErr.message + '）。下は ' + KagiroiView.clockOf(S.air.rosterAt) + ' の内容です。止めることはできます。' })) : S.air.rosterErr && r.id !== 'unusable' ? h('div', { class: 'ai-note amber' }, mark('triangle', 'amber', 14), h('p', { text: '許可証の一覧を読めません（' + S.air.rosterErr.message + '）。つながりの状態は分かりません。' })) : null]);
      fill(wait, 'w' + key, () => (ds.length ? h('section', { class: 'ai-sec', 'aria-labelledby': 'ai-wait' }, h('h2', { id: 'ai-wait' }, 'あなた待ち', h('span', { class: 'ai-count num', text: ds.length + '件' })), ds.map((d, i) => decisionCard(d, i === 0))) : []));
      fill(list, 'l' + key, () => [alarms.length ? h('section', { class: 'ai-sec', 'aria-labelledby': 'ai-alarm' }, h('h2', { id: 'ai-alarm', text: '自動で取り消した許可証' }), permitList(alarms, '自動で取り消した許可証', false), h('p', { class: 'ai-alarmnote', text: '許可証を開くと、それまでの記録を確かめられます。' })) : null, (ps.living.length ? h('section', { class: 'ai-sec', 'aria-labelledby': 'ai-permits' }, h('h2', { id: 'ai-permits' }, '許可証', h('span', { class: 'ai-count num', text: ps.living.length + '枚' })), permitList(ps.living, '許可証')) : loading ? h('p', { class: 'ai-quiet', text: '確認しています' }) : null)]);
      fill(cards, 'c' + key, () => guideCards());
      wrap.classList.toggle('stale', !!S.air.rosterErr && S.conn.ok !== false);
      fill(done, 'd' + key, () => {
        if (!ps.ended.length) return [];
        const d = trackDetails(h('details', { class: 'ai-sec ai-ended details-plain' }), 'ai-ended', false);
        add(d, [h('summary', null, icon('chevD', 14, 'chev'), '終わった許可証', h('span', { class: 'ai-count num', text: ps.ended.length + '枚' })), permitList(ps.ended.slice(-30).reverse(), '終わった許可証', false), ps.ended.length > 30 ? h('p', { class: 'muted', text: '新しい30枚だけを出しています。' }) : null]);
        return d;
      });
    };
  }
  // The receipts of stops whose permit has left the list, so the last word of
  // a stop is never hidden in a closed section.
  function orphanReceipts(ps) {
    const living = new Set(ps.living.map(p => p.key));
    return [...S.air.stops.values()].filter(s => !living.has(s.key)).map(s => h('div', { class: 'ai-orphan' }, h('p', { class: 'ai-orphan-who' }, stamp(KagiroiView.tagOf(s.subject), 24), h('b', null, marked(s.name))), receiptView(s, s.permit)));
  }
  function restartCard() {
    const r = S.air.restarted;
    if (!r) return null;
    return h('div', { class: 'ai-note restart', role: 'status' }, mark('ring', 'blue', 14), h('div', null, h('b', { text: 'サーバーが起動し直されました。' }), h('p', { text: '残ったもの: 作業、許可証 ' + r.kept + '枚、鍵、記録。消えたもの: 招待 ' + r.invitations + '件、届いていた申請 ' + r.admissions + '件、開いていた許可の画面。' })), iconBtn('x', 'この知らせを閉じる', () => { S.air.restarted = null; airChanged(); update(); }));
  }
  function aiPermitPage() {
    const tail = S.route.params.tail, taskId = S.route.query.get('task');
    setTitle('許可証');
    const f = frame([{ label: '外部AI', icon: 'air', href: '#/ai' }, { label: '許可証' }], [freshEl()]);
    const wrap = h('div', { class: 'ai page' }), top = h('div'), rest = h('div');
    wrap.append(top, rest);
    f.scroll.append(wrap);
    return () => {
      fillBanners(f.banners);
      const ps = permits(), all = ps.living.concat(ps.ended).filter(p => p.subject.slice(-12) === tail);
      const p = all.find(x => x.taskId === taskId) || all[0] || null;
      const t = p ? airTask(p.taskId) : null;
      if (p && autoRevoked(p) && !autoSeen(p)) S.ui.autoSeen = (S.ui.autoSeen || []).concat(p.key);
      fill(top, JSON.stringify([S.air.stops.size ? S.airV : 0, S.air.stopsV, S.conn.ok, S.conn.state, p ? permitKey(p) : S.tasks === null, all.length]), () => {
        if (!p) return S.tasks === null ? h('p', { class: 'ai-quiet', text: '確認しています' }) : emptyState({ ico: 'search', title: 'この許可証は見つかりません', text: 'このサーバーの記録に、この印の許可証はありません。', acts: [btn('外部AIへ', { href: '#/ai' })] });
        const other = all.filter(x => x.key !== p.key);
        return [other.length ? h('nav', { class: 'page-tabs', 'aria-label': '同じ接続の作業' }, all.map(x => h('a', { href: permitHref(x), 'aria-current': x.key === p.key ? 'page' : null }, marked(x.work)))) : null,
          permitCard(p, { heading: 'h1' }), p.ended && !stopsOf(p) ? recordedReceipt(p) : null,
          h('p', { class: 'page-legend', text: '印は、許可証を見分けるための目印です。相手が本物かどうかは示しません。' }), provLegend()];
      });
      fill(rest, JSON.stringify([p ? p.key : null, p ? p.sequence : 0, t && KagiroiView.isDetail(t), t ? Object.keys(airInfo(t.task_id).observed || {}).length : 0, candKey(t), S.ui.recFilter, S.ui.recMore]), () => (p && t && KagiroiView.isDetail(t) ? [changesBlock(t), recordBlock(t, p.subject)] : p ? h('p', { class: 'ai-quiet', text: '記録を読んでいます' }) : []));
    };
  }
  // How long ago the page last heard from the server, kept in place.
  const agoEl = tail => h('span', { class: 'js-ago num', data: { tail }, text: agoText(tail) });
  const agoText = tail => { if (!S.conn.at) return '確認しています'; const t = KagiroiView.agoOf(Math.max(0, Date.now() - S.conn.at)); return t === 'いま' ? 'いま' + tail.replace(/^に/, '') : t + tail; };
  VIEWS.ai = () => {
    const p = S.route.params;
    return p.page === 'new' ? guideView(p.kind) : p.page === 'permit' ? aiPermitPage() : aiHome();
  };
  // ---- External AI on the Task page (M10): the same permits for one Task,
  // its saved change and its full record. No second set of words.
  function candidateText(t) {
    S.candidates = S.candidates || new Map();
    const ext = t.external || {};
    const key = t.task_id + ':' + (ext.workspace_revision || 0) + ':' + (ext.candidate_head || '');
    const known = S.candidates.get(t.task_id);
    if (!known || known.key !== key) {
      const entry = { key, loading: true };
      S.candidates.set(t.task_id, entry);
      TaskApi.candidate(t.task_id).then(data => { entry.view = data.candidate; }, e => { entry.error = e; })
        .finally(() => { entry.loading = false; if (S.candidates.get(t.task_id) === entry) update(); });
      return entry;
    }
    return known;
  }
  const candKey = t => { const c = (t && S.candidates && S.candidates.get(t.task_id)) || {}; return JSON.stringify([c.key, c.loading, !!c.view, c.error ? c.error.message : null]); };
  function failureDetails(taskId, name) {
    const body = h('div', { class: 'mono' });
    const details = trackDetails(h('details', { class: 'fix-reason' }, h('summary', { text: '検査が止まった理由' }), body),
      taskId + ':failure:' + name, false);
    details.addEventListener('toggle', async () => {
      if (!details.open || body.childElementCount) return;
      body.textContent = '記録を読んでいます…';
      try {
        const lines = KagiroiView.failureLines(JSON.parse(await TaskApi.artifactText(taskId, name)));
        if (!lines.length) throw new Error();
        body.replaceChildren(...lines.map(text => h('div', { text })));
      } catch (_) { body.textContent = '検査の記録を読み取れません。'; }
    });
    return details;
  }
  function changesBlock(t, cand = KagiroiView.candidateOf(t)) {
    const c = candidateText(t);
    const omitted = c.view ? c.view.diff_omitted || [] : [];
    const reasons = { binary: '文字のファイルではない', too_large: '大きすぎる', base_not_regular: '元が通常のファイルではない', base_unreadable: '元を読めない', over_total: '表示できる大きさを超えた' };
    const writers = KagiroiView.writersByVersion(t);
    return h('section', { class: 'ai-block', 'aria-label': '変更' }, h('header', { class: 'ai-bhead' }, h('h2', { text: '変更（候補）' }), h('span', { class: 'muted', text: cand.savedLabel })),
      cand.unsaved ? h('p', { class: 'gd-gate' }, mark('ring', 'blue', 14), h('span', { text: cand.unsaved.label + '。保存されるまで候補には入りません。' })) : null,
      cand.blocked.length ? h('p', { class: 'gd-gate red' }, mark('hatched', 'red', 14), h('span', null, cand.blockedText, ' ', h('a', { href: '#/tasks/' + enc(t.task_id) + '?tab=unknown', text: '確かめる' }))) : null,
      cand.lastExecute ? h('p', { class: 'ai-line' }, mark(cand.lastExecute.tone === 'green' ? 'disc' : cand.lastExecute.tone === 'red' ? 'hatched' : 'ring', cand.lastExecute.tone === 'green' ? 'green' : cand.lastExecute.tone, 14), h('span', { text: cand.lastExecute.text }), h('span', { class: 'muted num', text: '記録 #' + cand.lastExecute.sequence })) : null,
      cand.fixed.length ? h('ul', { class: 'fixlist' }, cand.fixed.map(x => h('li', null, mark(x.passed && x.current ? 'disc' : x.passed ? 'ring' : !x.outcome ? 'ring' : 'triangle', x.passed && x.current ? 'green' : !x.outcome ? 'blue' : x.passed ? '' : 'amber', 14), h('b', { text: x.label }), h('span', { text: x.verification }), x.note ? h('small', { class: 'muted', text: x.current ? '' : '古い版の結果です。いまの版ではありません。' }) : null,
        x.failureReport ? failureDetails(t.task_id, x.failureReport) : null,
        x.canReview ? btn('レビューに出す', { size: 'sm', icon: 'eye', title: '検証に合格したこの版を、あなたの確認に出します（何も許しません）', on: async e => {
          const b = e.currentTarget; b.disabled = true;
          try { await TaskApi.requestReview(t.task_id, x.fix_id); toast('レビューに出しました', 'plain'); await reread([t.task_id]); }
          catch (err) { b.disabled = false; toast(refusal(err), 'error'); }
        } }) : null,
        x.canBoot ? btn(x.boot.run ? 'もう一度、隔離の外で検査する' : '差分を読んで、検査を走らせる', { size: 'sm', icon: 'key', title: 'この変更をこのMacで動かし、OSの起動まで確かめます（パスキー）', on: () => openBootCheckSheet(t, x) }) : null,
        x.boot.canStop ? btn('検査を止める', { size: 'sm', icon: 'stop', on: async e => {
          const b = e.currentTarget; b.disabled = true;
          try { await TaskApi.stopBootCheck(t.task_id, x.fix_id); toast('検査を止めるよう頼みました', 'plain'); await reread([t.task_id]); }
          catch (err) { b.disabled = false; toast(refusal(err), 'error'); }
        } }) : null))) : null,
      S.detail && S.detail.task_id === t.task_id && KagiroiView.bootHoldText(S.detailBootHold) ? h('p', { class: 'gd-gate' }, mark('ring', 'blue', 14), h('span', { text: KagiroiView.bootHoldText(S.detailBootHold) })) : null,
      writers.length ? writerList(writers) : null,
      c.loading && !c.view ? skeleton(3)
        : c.error ? h('p', { class: 'gd-gate red' }, mark('hatched', 'red', 14), h('span', { text: '変更を読めません。' + refusal(c.error) }))
        : !cand.revision ? h('p', { class: 'ai-quiet', text: 'まだ、保存された変更はありません。' })
        : [h('p', { class: 'muted', text: '版' + c.view.revision + 'と、元のソース（' + String(c.view.base_commit).slice(0, 12) + '）の差分です。' }), diffView(c.view.diff, t.task_id + ':cand:' + c.view.revision, (c.view.files || []).map(f => f.path)),
          omitted.length ? h('p', { class: 'muted' }, '差分を出していないファイル: ', omitted.map(o => h('span', { class: 'chip', text: o.path + '（' + (reasons[o.reason] || '理由の記録あり') + '）' }))) : null]);
  }
  // The record, grouped by request; the other side's words are drawn apart.
  function recordBlock(t, subject) {
    const obs = airInfo(t.task_id).observed;
    const all = KagiroiView.residentTimeline(t, obs).filter(e => !subject || !e.subject || e.subject === subject);
    const filter = S.ui.recFilter || 'all';
    const list = all.filter(e => filter === 'all' || e.cat === filter);
    const seg = segmented({ label: '記録の絞り込み', variant: 'buttons', size: 'sm', value: filter, options: KagiroiView.TIMELINE_FILTERS.map(x => ({ id: x.id, label: x.label })), onChange: id => { S.ui.recFilter = id; update(); } });
    // One row per request: what it became stays together, in order.
    const groups = new Map();
    for (const e of list) { const k = e.operation_id || 'n' + e.sequence + e.label; if (!groups.has(k)) groups.set(k, []); groups.get(k).push(e); }
    const order = [...groups.values()].sort((a, b) => b[b.length - 1].sequence - a[a.length - 1].sequence);
    const max = S.ui.recMore ? order.length : 40;
    const shown = order.slice(0, max);
    const line = e => {
      const codes = (e.codes || []).filter(Boolean);
      return e.kind === 'ai'
        ? h('li', { class: 'rec-ai' }, h('span', { class: 'rec-n num', text: '#' + e.sequence }), h('div', null, h('p', { class: 'rec-aihead' }, glyph('claimed'), h('b', { text: e.label || 'AIの説明' }), h('span', null, marked(e.who || '')), e.scopeLabel ? h('span', { class: 'chip', text: e.scopeLabel }) : null), h('p', { class: 'rec-words' }, marked(e.text)), e.proposal ? h('div', { class: 'rec-next' }, h('span', { class: 'muted', text: '変える場所' }), e.proposal.places.map(p => h('code', { text: p })), btn('下書きにする', { size: 'sm', icon: 'plus', on: () => draftProposal(e) })) : null), h('time', { class: 'num', text: e.at ? KagiroiView.clockOf(e.at) : '' }), copyNumber(e))
        : h('li', { class: 'rec-fact ' + (e.tone || '') }, h('span', { class: 'rec-n num', text: '#' + e.sequence }), h('div', null, h('span', null, marked(e.label)), e.attempt ? h('small', { class: 'muted num', text: e.attempt }) : null, e.who ? h('small', { class: 'muted' }, marked(e.who)) : null, codes.length ? (() => { const d = h('details', { class: 'rec-codes' }); d.append(h('summary', { text: '符号' }), h('span', { class: 'mono', text: codes.join(' ') })); return d; })() : null), h('time', { class: 'num', text: e.at ? KagiroiView.clockOf(e.at) : '' }), copyNumber(e));
    };
    return h('section', { class: 'ai-block', 'aria-label': '記録' }, h('header', { class: 'ai-bhead' }, h('h2', { text: '記録' }), h('span', { class: 'muted', text: '時刻は、この起動で受け付けた分だけです' })), seg,
      shown.length ? h('ol', { class: 'rec' }, shown.map(g => h('li', { class: 'rec-group' }, h('ul', null, g.map(line))))) : h('p', { class: 'ai-quiet', text: filter === 'all' ? 'まだ、記録された操作はありません。' : 'この絞り込みに当たる記録はありません。' }),
      order.length > max ? btn('残り ' + (order.length - max) + '件を出す', { size: 'sm', on: () => { S.ui.recMore = true; update(); } }) : null,
      h('p', { class: 'muted small', text: '「AIの説明」と「次の仕事の提案」は、相手が書いたものです。提案だけでは何も始まりません。状態は、記録の事実だけから出しています。' }));
  }
  const draftProposal = e => { S.ui.proposal = KagiroiView.proposalDraft(e); S.ui.newMode = 'resident'; go('#/new'); };
  const copyNumber = e => h('button', { class: 'icon-btn rec-copy', type: 'button', 'aria-label': '記録番号 #' + e.sequence + ' をコピー', title: '記録番号をコピー', on: { click: () => copy('#' + e.sequence, '記録番号') } }, icon('copy', 13));
  function openTeam(t, mac, entrance) {
    const enough = () => {
      const g = generation();
      return g && g.leftMs >= 1860000 && g.requests >= 16;
    };
    const short = '検査の受付には作業サーバーの残り時間が最低31分必要です。新しく起動してから進めてください。';
    if (!enough()) { toast(short, 'error'); return; }
    const guest = KagiroiView.teamInvites(t, 'guest');
    const destination = ' --url ' + shellWord(new URL(entrance.describe_url).origin)
      + ' --target ' + shellWord(entrance.target_nonce);
    const msg = h('p', { class: 'sign-msg', role: 'status', 'aria-live': 'polite' });
    const close = btn('閉じる', { on: closeOverlay });
    let active = true, bundle = null;
    const mode = segmented({ label: '2人の作業場所', value: 'mac', size: 'md', options: [
      { id: 'mac', label: 'Macのモデル' }, { id: 'guest', label: 'Kagiroi内で学習', disabled: !guest },
    ], onChange: paint });
    const steps = h('div', { class: 'team-steps' });
    function paint() {
      const inside = mode.seg.value === 'guest';
      const [writer, reader] = (inside ? guest : mac).map(spec => spec.label.display_name);
      const command = inside ? 'python3 -I -S tools/kagiroi_resident_client/guest_team.py' + destination + ' --spec out/review/examples.json --out guest-trial-' + t.task_id.slice(5, 17)
        : toolLine('team.py') + destination;
      steps.replaceChildren(
        h('p', { text: inside
          ? '2人が例から条件を学びます。Nagi が決定木で境界のテストを作り、不合格を確認すると Sora が式を組み立てて直します。'
          : 'Qwen が検査の観点を提案し、Muse が案を書きます。Qwen が読み直し、必要なら修正してから隔離検査に出します。' }),
        h('p', { class: 'mono', text: t.request.work.path_scope[0] }),
        h('p', { text: inside
          ? 'Rustの反復処理に限り、第2引数に応じて返す件数を確かめます。ARM64の試験用OSを1台起動します。依頼の受付と2回の隔離検査はMacで行います。'
          : t.request.work.max_candidates > 1
            ? '落ちたテストを特定できたら、1回だけ2人で直して新しい版を検査します。最初の不合格も記録に残ります。'
            : '検査は1回です。不合格のときはその記録を残して停止します。' }),
        h('p', { text: inside
          ? '1. サーバーとは別の検査用コピーに out/review/examples.json を用意し、そのコピーの直下で実行します（Python 3.11以上）。'
          : '1. このMacのターミナルで常駐クライアントを起動します。両モデルはインストール済みで停止中のものを順に使います。' }),
        cmdBox(command, '起動コマンド', '起動コマンドをコピー'),
        h('p', { text: '2. 招待を作ってコピーし、起動したクライアントにだけ貼り付けてください。招待には秘密のコードが含まれます。' }),
        h('p', { text: '3. 申請を確認して2人の参加を許可し、' + writer + ' を書き込み担当にします。' + reader + ' は読み取りと発言だけです。' }));
    }
    paint();
    const send = btn('招待をコピー', { disabled: true, on: () => {
      if (bundle) copy(bundle, '2人分の招待', ok => { if (ok) msg.textContent = 'チームの入力欄に貼り付け、参加申請を2件確認してください。'; });
    } });
    const create = btn('2人を招待する', { variant: 'primary', icon: 'plus', on: async () => {
      if (!enough()) { msg.textContent = short; return; }
      const invites = mode.seg.value === 'guest' ? guest : mac;
      const other = mode.seg.value === 'guest' ? 'mac' : 'guest';
      mode.seg.disable(other, true);
      create.disabled = true;
      const made = [];
      try {
        for (const spec of invites) {
          const a = await TaskApi.invite(spec);
          made.push(a);
          if (!active || a.target_nonce !== entrance.target_nonce || a.task_id !== t.task_id ||
              a.role !== spec.role || !a.code || !a.invitation_id) throw new Error();
        }
        bundle = JSON.stringify({ schema: 'kagiroi.resident.team.v1', task: t.task_id, commit: t.request.source.commit,
          invites: made.map(a => [a.invitation_id, a.code]) });
        msg.textContent = '招待の有効時間は5分です。2人分をまとめてコピーできます。';
        send.disabled = false;
        send.focus();
      } catch (_) {
        const results = await Promise.allSettled(made.map(a => TaskApi.cancelInvitation(a.invitation_id)));
        const note = results.some(r => r.status === 'rejected') ? '一部の取り消しを確認できません。招待一覧を確認してください。' : '招待を作れませんでした。作業と接続先を確認してください。';
        if (active) {
          msg.textContent = note;
          if (results.every(r => r.status === 'fulfilled')) {
            create.disabled = false;
            mode.seg.disable(other, !guest);
          }
        } else toast(note, 'error');
      }
    } });
    const title = h('h2', { id: 'team-title', text: 'このMacで2人に頼む', tabindex: '-1' });
    const card = h('div', { class: 'signsheet team-sheet', role: 'dialog', 'aria-modal': 'true', 'aria-labelledby': 'team-title' },
      h('header', { class: 'sign-head' }, title),
      h('div', { class: 'sign-body' }, mode,
        guest ? null : h('p', { class: 'muted', text: 'Kagiroi内の学習には、Rustのファイル1件と2回分の検査枠が必要です。' }), steps),
      h('footer', { class: 'sign-foot' }, h('p', { class: 'sign-note', text: '開始後も検査までです。承認・統合・OSへの反映は行いません。' }),
        msg, h('div', { class: 'acts' }, close, create, send)));
    trapFocus(card);
    openOverlay([h('div', { class: 'scrim', on: { click: closeOverlay } }), h('div', { class: 'sheet-wrap' }, card)],
      title, () => { active = false; bundle = null; });
  }
  function residentPanel(t) {
    const pair = KagiroiView.teamInvites(t), entrance = S.ctx && S.ctx.resident_entrance;
    const ps = permits(), mine = ps.living.concat(ps.ended).filter(p => p.taskId === t.task_id);
    const holds = KagiroiView.startHoldsOf(S.detailStartHolds);
    const r = KagiroiView.reviewOf(t), ext = t.external || {}, cand = KagiroiView.candidateOf(t);
    const usage = ext.usage || {};
    const ids = trackDetails(h('details', { class: 'kp-ids details-plain' }), t.task_id + ':resident-ids', false);
    ids.append(h('summary', null, icon('chevD', 14, 'chev'), '技術的な識別子'), h('dl', { class: 'kp-idlist' }, h('dt', { text: 'Task ID' }), h('dd', { class: 'mono', text: t.task_id }), h('dt', { text: 'grant_epoch / writer_epoch' }), h('dd', { class: 'mono', text: ext.grant_epoch + ' / ' + ext.writer_epoch }), h('dt', { text: 'candidate_head' }), h('dd', { class: 'mono', text: ext.candidate_head || '—' }), cand.fixed.map(x => [h('dt', { text: x.label }), h('dd', { class: 'mono', text: x.fix_id })])));
    return h('div', { class: 'ai tab' + (KagiroiView.isPractice(t) ? ' practice' : '') },
      h('p', { class: 'tab-scope' }, KagiroiView.residentScope(t).map(s => h('span', { class: 'pill outline', text: s.label })), h('span', { class: 'muted', text: 'このMacの作業サーバーの記録です。' + (Number.isFinite(Number(usage.wall_time_ms)) ? ' テストに使った時間 ' + fmtMs(Number(usage.wall_time_ms)) + '。' : '') })),
      holds.length ? h('p', { class: 'gd-gate' }, mark('ring', 'blue', 14), h('span', null, holds.map(x => h('span', { class: 'holdline', text: x.text })))) : null,
      r ? reviewStrip(t, r) : null,
      pair && entrance && !entrance.closed && entrance.describe_url && entrance.target_nonce
        ? h('div', { class: 'gd-acts' }, btn('このMacで2人に頼む', { icon: 'plus', variant: 'primary', on: () => openTeam(t, pair, entrance) })) : null,
      mine.length ? mine.filter(p => !p.ended).map(p => permitCard(p)).concat(mine.filter(p => p.ended).map(p => permitRow(p))) : h('div', { class: 'tab-empty' }, h('p', { text: 'この作業には、まだだれもいません。' }), btn('外部AIを迎える', { variant: 'primary', icon: 'plus', on: e => openWelcome(e.currentTarget, t) })),
      mine.some(p => !p.ended) && !TERMINAL.has(t.state) ? h('div', { class: 'gd-acts' }, btn('外部AIを迎える', { icon: 'plus', on: e => openWelcome(e.currentTarget, t) }), mine.filter(p => !p.ended && p.canWrite).length > 1 || ext.handoff ? btn('交代', { icon: 'updown', href: '#/tasks/' + enc(t.task_id) + '?tab=handover' }) : null) : null,
      changesBlock(t, cand), recordBlock(t, null), ids, h('p', { class: 'muted small', text: KagiroiView.SCOPE_NOTE }));
  }
  function openWelcome(anchor, t) {
    openMenu(anchor, Object.values(KagiroiView.GUIDES).filter(g => (g.id === 'practice') === KagiroiView.isPractice(t)).map(g => ({ label: g.short || g.title, icon: GUIDE_ICON[g.route], on: () => go('#/ai/new/' + g.id + '?task=' + enc(t.task_id)) })));
  }
  function reviewStrip(t, r) {
    return h('div', { class: 'ai-note amber' }, mark('triangle', 'amber', 14), h('div', null, h('b', { text: r.label + ' が、あなたの確認を待っています' }), h('p', { text: '差分を読んでから、承認か取り下げを決めます。' })),
      h('div', { class: 'dq-acts' }, btn('差分を読む', { variant: 'primary', href: '#/inbox?task=' + enc(t.task_id) }), r.canWithdraw ? btn('取り下げ', { on: async e => { const b = e.currentTarget; b.disabled = true; try { await TaskApi.withdrawReview(t.task_id); toast('レビューを取り下げました', 'plain'); await reread([t.task_id]); } catch (err) { b.disabled = false; toast(refusal(err), 'error'); } } }) : null));
  }
  function residentSummary(t) {
    const facts = KagiroiView.residentFacts(t);
    return h('div', { class: 'ai tab' }, h('section', { class: 'ai-block' }, h('header', { class: 'ai-bhead' }, h('h2', { text: '作業の道' }), h('span', { class: 'muted', text: 'Mac側のみ' })), pathView(KagiroiView.pathOf(t)), h('dl', { class: 'gd-kv' }, [['変更', facts.candidate], ['外部AIが実行した最後のテスト', facts.execute], ['いまの版の検証', facts.verification]].map(([label, fact]) => [h('dt', { text: label }), h('dd', { text: fact.text })]))));
  }
  // 交代 (M6): one pen, two permits, never two writers.
  function handoverPanel(t) {
    const ps = permits(), toTail = S.route.query.get('to');
    const here = ps.living.filter(p => p.taskId === t.task_id);
    const picked = S.ui.handTo && here.some(p => p.subject === S.ui.handTo) ? S.ui.handTo : (here.find(p => toTail && p.subject.slice(-12) === toTail) || {}).subject || null;
    const x = KagiroiView.handoverOf(t, ps, { to: picked });
    const side = (p, label) => h('section', { class: 'hv-side', 'aria-label': label }, h('p', { class: 'kp-k', text: label }), p ? [permitRow(p), receiptFor(p, true)] : h('div', { class: 'hv-empty' }, h('p', { text: '任せる相手が、まだいません。' }), btn('外部AIを迎える', { icon: 'plus', on: e => openWelcome(e.currentTarget, t) })));
    const acts = [];
    if (x.canTake) acts.push(btn('書き込みを止める', { variant: 'primary', icon: 'stop', on: e => runStop('pen', x.from, e.currentTarget) }));
    if (x.canGive) acts.push(btn('任せる（パスキー）', { variant: 'primary', icon: 'key', on: () => openWriterSheet(x.to) }));
    if (x.canAbort) acts.push(btn('中止する', { variant: 'danger', icon: 'x', on: () => confirmDialog({ title: 'この引き継ぎを中止しますか？', destructive: true, confirm: '中止する', text: '新しい担当には渡しません。前の担当の書き込み担当も外れます。そのあとの書き込み担当は、あなたが パスキー で改めて決めます。', target: (x.from ? x.from.name : '') + ' → ' + (x.to ? x.to.name : ''), onConfirm: async () => { try { await TaskApi.abortHandoff(t.task_id); toast('中止を依頼しました', 'plain'); } catch (e) { toast(refusal(e), 'error'); } await reread([t.task_id]); } }) }));
    const choose = !x.ai && x.others.length > 1 ? h('label', { class: 'field hv-pick' }, h('span', { text: '任せる相手' }), h('select', { class: 'input', on: { change: e => { S.ui.handTo = e.currentTarget.value; update(); } } }, x.others.map(p => h('option', { value: p.subject, text: p.name + '（印 ' + p.tag + '）', selected: x.to && p.subject === x.to.subject ? true : null })))) : null;
    const d = delta('pen:' + t.task_id, String(x.at));
    return h('div', { class: 'ai tab hv' }, h('p', { class: 'hv-text ' + x.tone, role: 'status' }, x.tone ? mark('triangle', 'amber', 16) : null, h('span', null, marked(x.text))),
      x.ai ? h('p', { class: 'muted', text: (KagiroiView.handoffOf(t) || {}).waiting || '' }) : null, choose,
      h('div', { class: 'hv-grid' }, side(x.from, '前の担当'),
        h('ol', { class: 'hv-rail' + (d ? ' moved' : ''), 'aria-label': '交代の段', style: { '--at': String(Math.min(x.at, 4)) } }, x.rail.map((s, i) => h('li', { class: 'is-' + s.state, 'aria-current': s.state === 'now' ? 'step' : null }, mark(s.state === 'done' ? 'solid' : s.state === 'now' ? 'ring' : s.state === 'failed' ? 'double' : 'faint', s.state === 'now' ? 'blue' : s.state === 'failed' ? 'red' : '', 14), h('span', { text: s.label }), i === Math.min(x.at, 4) ? h('span', { class: 'hv-pen' }, icon('pen', 14), h('span', { class: 'sr', text: 'いまここ' })) : null))),
        side(x.to, '次の担当')),
      acts.length ? h('div', { class: 'gd-acts' }, acts) : null,
      h('div', { class: 'hv-two' }, h('section', null, h('h3', { text: '引き継ぐもの' }), h('ul', null, x.keeps.map(k => h('li', null, mark('solid', '', 12), h('span', { text: k }))))), h('section', null, h('h3', { text: '引き継がないもの' }), h('ul', null, x.drops.map(k => h('li', null, mark('dash', '', 12), h('span', { text: k })))))));
  }
  // 結果不明 (M7): find out before recording; neither success nor failure.
  function unknownPanel(t) {
    const cand = KagiroiView.candidateOf(t), names = new Map((t.external.residents || []).map(r => [r.subject_id, r.display_name]));
    if (!cand.blocked.length) return h('div', { class: 'ai tab' }, h('p', { class: 'ai-quiet', text: '結果が分からない操作はありません。' }));
    return h('div', { class: 'ai tab' }, cand.blocked.map(b => {
      const op = (t.external.operations || []).find(o => o.operation_id === b.operation_id) || {};
      const rec = op.subject_id ? KagiroiView.permitOf(t, op.subject_id, null, { now: Date.now() }) : null;
      const own = rec && rec.record ? rec.record.ops.find(o => o.id === b.operation_id) : null;
      const stop = own && own.stop;
      const what = KagiroiView.operationWord(b.operation);
      const arts = (S.arts || []).filter(a => /stdout|stderr|log/.test(a.name));
      return h('article', { class: 'unk', 'aria-label': '結果不明: ' + what }, h('div', { class: 'unk-band', 'aria-hidden': 'true' }),
        h('div', { class: 'unk-body' }, h('h2', null, mark('hatched', 'red', 18), '結果が分かりません。成功とも失敗とも扱いません。'),
          h('dl', { class: 'gd-kv' }, h('dt', { text: '頼まれたこと' }), h('dd', null, what, own && own.input && own.input.path ? h('span', { class: 'mono' }, '（', marked(own.input.path), '）') : null), h('dt', { text: 'だれから' }), h('dd', null, marked(names.get(op.subject_id) || '名前の記録なし')), h('dt', { text: '分かっていること' }), h('dd', { text: '受け付け（記録 #' + (op.accepted_sequence || '—') + '）' + (own && own.started ? '、始まった（記録 #' + own.started + '）' : '、始まった記録はありません') }), h('dt', { text: '分かっていないこと' }), h('dd', { text: stop && !stop.confirmed ? '終わったかどうか、ファイルへの作用' : '終わりかたと、ファイルへの作用' })),
          TERMINAL.has(t.state) ? null : t.cancel_requested ? h('p', { class: 'gd-gate' }, mark('triangle', 'amber', 14), h('span', { text: '作業を止める依頼は記録されています。この結果を確かめるまで終わりません。' })) : null,
          h('h3', { text: '確かめる' }),
          h('ol', { class: 'unk-checks' }, h('li', null, h('b', { text: '候補の差分' }), h('span', { text: '保存済みの変更に、身に覚えのないものがないか。' }), btn('差分を見る', { size: 'sm', icon: 'diff', href: '#/tasks/' + enc(t.task_id) + '?tab=resident' })), h('li', null, h('b', { text: '実行の跡' }), h('span', { text: arts.length ? '出力が ' + arts.length + '件残っています。' : '出力は残っていません。' }), arts.length ? btn('ログを見る', { size: 'sm', icon: 'log', href: '#/tasks/' + enc(t.task_id) + '?tab=logs' }) : null), h('li', null, h('b', { text: '止まったか' }), h('span', { text: stop ? (stop.confirmed ? '止まったことを確認しています。' : '止める依頼はありますが、止まったと確認できていません。Macの「アクティビティモニタ」で確かめてください。') : '止める依頼の記録はありません。' }))),
          b.resolvable ? keep('resolve:' + t.task_id + ':' + b.operation_id, () => resolveForm(t, b)) : null));
    }));
  }
  function resolveForm(t, b) {
    const outcome = h('select', { class: 'input', 'aria-label': '何が起きていたか' }, h('option', { value: '', text: '選んでください' }), KagiroiView.RESOLVE_OUTCOMES.map(o => h('option', { value: o.id, text: o.label })));
    const effect = h('select', { class: 'input', 'aria-label': 'ファイルへの作用' }, h('option', { value: '', text: '選んでください' }), KagiroiView.RESOLVE_EFFECTS.filter(o => !(b.operation === 'write' && o.id === 'committed')).map(o => h('option', { value: o.id, text: o.label })));
    const checked = h('input', { type: 'checkbox' });
    const sentence = h('p', { class: 'unk-sentence', 'aria-live': 'polite' });
    const msg = h('p', { class: 'form-msg', role: 'status', 'aria-live': 'polite' });
    const goBtn = btn('記録する', { variant: 'primary', disabled: true });
    const paint = () => { sentence.textContent = KagiroiView.resolutionSentence(b.operation, outcome.value, effect.value) || ''; goBtn.disabled = !(outcome.value && effect.value && checked.checked); };
    for (const el of [outcome, effect, checked]) el.addEventListener('change', paint);
    goBtn.addEventListener('click', async () => {
      const made = KagiroiView.resolutionRequest(b, { checked: checked.checked, outcome: outcome.value, effect: effect.value });
      if (made.error) { msg.className = 'form-msg error'; msg.textContent = made.error.text; return; }
      goBtn.disabled = true; msg.className = 'form-msg'; msg.textContent = '記録しています…';
      try { await TaskApi.resolveOperation(t.task_id, b.operation_id, made.body); S.kept.delete('resolve:' + t.task_id + ':' + b.operation_id); toast('結果を記録しました', 'plain'); await reread([t.task_id]); S.artsErr = 'refresh'; await sync(); }
      catch (e) {
        // Never recorded twice: a lost answer is read from the record first.
        const l = KagiroiView.lostAnswer(e);
        if (l.lost) { msg.textContent = l.text; await reread([t.task_id]); S.artsErr = 'refresh'; await sync(); msg.textContent = 'まだ分かりません。記録に出るまで、もう一度は送りません。'; setTimeout(paint, KagiroiView.LOST_WAIT_MS); return; }
        msg.className = 'form-msg error'; msg.textContent = refusal(e); paint();
      }
    });
    return h('div', { class: 'unk-form' }, h('label', { class: 'bigcheck' }, checked, h('span', { text: '3つを確かめました' })), h('div', { class: 'gd-two' }, h('label', { class: 'field' }, h('span', { text: '何が起きていたか' }), outcome), h('label', { class: 'field' }, h('span', { text: 'ファイルへの作用' }), effect)), sentence, msg, h('div', { class: 'gd-acts' }, goBtn, btn('まだ分からない', { variant: 'ghost', on: () => go('#/ai') })));
  }
  // Creating an external resident Task (create v4) from the workbench.
  function residentForm() {
    const field = (label, control, hint) => h('label', { class: 'field' }, h('span', { text: label }), control, hint ? h('small', { class: 'muted', text: hint }) : null);
    const option = (value, text, on) => h('option', { value, text, selected: on ? true : null });
    const intent = h('textarea', { class: 'input', rows: '3', maxlength: '16384', placeholder: '外部AIに何を頼むか', spellcheck: 'false' });
    const pathScope = h('textarea', { class: 'input mono', rows: '3', placeholder: 'src/lib.rs\ntests', spellcheck: 'false' });
    const readScope = h('textarea', { class: 'input mono', rows: '3', placeholder: 'src\ntests\nCargo.toml', spellcheck: 'false' });
    const profile = h('select', { class: 'input' }, option('rust_cargo_test', 'rust_cargo_test（cargo test、ネットワークなしの隔離環境）', true), option('kagiroi_development_cycle', 'kagiroi_development_cycle（Kagiroiの開発サイクル）'));
    const meets = scopeNote(() => KagiroiView.pathList(pathScope.value), { profile, resident: true, field: pathScope });
    pathScope.addEventListener('input', () => meets._paint());
    const executeTests = h('input', { type: 'checkbox' });
    const baseVisible = h('input', { type: 'checkbox' });
    const baseVisibleRow = h('label', { class: 'field check', hidden: true }, baseVisible, h('span', { text: 'テストを走らせている間は、読んでよい場所の外も見えます（この版のファイルすべて）。' }));
    executeTests.addEventListener('change', () => { baseVisibleRow.hidden = !executeTests.checked; if (!executeTests.checked) baseVisible.checked = false; });
    const maxCandidates = h('select', { class: 'input' }, option('1', '1件'), option('2', '2件'), option('3', '3件', true));
    const hours = h('select', { class: 'input' }, option('4', '4時間'), option('24', '1日', true), option('72', '3日'), option('168', '7日'), option('720', '30日'));
    const msg = h('p', { class: 'form-msg', role: 'status', 'aria-live': 'polite' });
    const submit = btn('この内容で用意する', { variant: 'primary', icon: 'plus', type: 'submit' });
    let draft = null, proposed = null;
    const from = h('p', { class: 'form-msg', role: 'status', hidden: true });
    const follow = h('select', { class: 'input js-goal-choice' });
    const goalChoices = () => KagiroiView.goalChoices(S.tasks, S.ctx && S.ctx.repository);
    follow._paint = () => {
      const id = follow.value;
      const tasks = goalChoices();
      const choices = tasks.map(t => {
        const title = KagiroiView.titleOf(t.request.intent);
        const parts = KagiroiView.hiddenMarks(title);
        return [t.task_id, parts ? parts.map(p => typeof p === 'string' ? p : '⟨' + p.mark + '⟩').join('') : title];
      });
      const missing = id && !tasks.some(t => t.task_id === id);
      fill(follow, JSON.stringify([choices, missing ? id : null]), () => [
        option('', '新しい目標', !id),
        ...choices.map(([key, text]) => option(key, shortId(key) + '　' + text, key === id)),
        ...(missing ? [option(id, '先のTaskを読み取れません', true)] : []),
      ]);
    };
    const el = h('form', { class: 'res-form' }, from,
      h('div', { class: 'res-scope' }, h('span', { class: 'pill', text: 'Mac側のみ' }), h('span', { class: 'muted', text: 'すべての欄を自分で決める形式です。作ったあと「外部AIを迎える」で招待し、申請を照らして許可します。' })),
      field('依頼内容', intent, KagiroiView.INTENT_NOTE),
      field('同じ目標で進めるTask（任意）', follow, '選ぶとTask一覧でひとまとめに表示します。許可や作業内容は引き継ぎません。'),
      field('変えてよい場所（1行に1つ）', pathScope, 'このrepositoryの中の場所。ファイルかディレクトリ。直す範囲を書きます。'),
      meets,
      field('読んでよい場所（1行に1つ）', readScope, '変えてよい場所を含めてください。'),
      field('検証の方法', profile),
      h('label', { class: 'field check' }, executeTests, h('span', { text: 'テスト（cargo test）の実行を許す（ネットワークなしの、隔離した場所）' })),
      baseVisibleRow,
      field('検証に出せる候補', maxCandidates),
      field('期限', hours, '作成から30日以内。serverの再起動では延びません。'),
      msg, h('div', { class: 'acts' }, submit));
    el.addEventListener('submit', async e => {
      e.preventDefault();
      msg.className = 'form-msg'; msg.textContent = '';
      if (meets._selecting()) {
        msg.className = 'form-msg error'; msg.textContent = 'ファイルの選択を反映するか、選択を解除してください。'; return;
      }
      const scopeBefore = pathScope.value, profileBefore = profile.value;
      let src = null;
      try { src = await TaskApi.source(); } catch (err) { msg.className = 'form-msg error'; msg.textContent = '原本のHEADを確認できません（' + err.message + '）。'; return; }
      if (meets._selecting() || scopeBefore !== pathScope.value || profileBefore !== profile.value) {
        msg.className = 'form-msg error'; msg.textContent = '変更範囲をもう一度確認してください。'; return;
      }
      const head = (src && src.head) || {};
      // The same draft sent again keeps its request_id and body (#449 review).
      if (follow.value && !goalChoices().some(t => t.task_id === follow.value)) {
        msg.className = 'form-msg error'; msg.textContent = '先のTaskを確認できません。選び直してください。'; return;
      }
      const made = KagiroiView.residentDraft(draft, { follows: follow.value, intent: intent.value, pathScope: pathScope.value, readScope: readScope.value, profile: profile.value,
        executeTests: executeTests.checked, baseVisible: baseVisible.checked, maxCandidates: Number(maxCandidates.value), hours: Number(hours.value), now: Date.now(),
        repository: S.ctx && S.ctx.repository, commit: head.commit, service: S.ctx && S.ctx.repository ? S.ctx.repository.split('/').filter(Boolean).pop() : null },
      () => KagiroiView.proposalRequestId(proposed, crypto.randomUUID()));
      if (made.error) { msg.className = 'form-msg error'; msg.textContent = made.error.text; return; }
      draft = made;
      setLoading(submit, true, '作成しています…');
      try {
        const data = await TaskApi.submit(made.body);
        draft = null;
        setLoading(submit, false);
        toast('作業を用意しました', null, 'まだ、だれにも何も許していません');
        await sync();
        go('#/tasks/' + enc(data.task.task_id) + '?tab=resident');
      } catch (err) {
        setLoading(submit, false);
        msg.className = 'form-msg error'; msg.textContent = KagiroiView.residentCreateRefusal(err);
      }
    });
    // A proposal fills the request and the places; every other field stays.
    const carry = d => { proposed = d.operation; intent.value = d.intent; pathScope.value = d.pathScope; readScope.value = d.readScope; from.textContent = d.from; from.hidden = false; meets._paint(); };
    return { el, carry, refresh: () => { follow._paint(); meets._paint(); } };
  }
  const TAB_RENDER = {
    resident: t => residentPanel(t), handover: t => handoverPanel(t), unknown: t => unknownPanel(t),
    summary: (t, steps, arts, selectTab) => KagiroiView.isResidentTask(t) ? residentSummary(t) : h('div', { class: 'dash' },
      isAgentTask(t) ? agentReportBlock(t, arts) : null,
      taskAccessBlock(t, steps, arts, selectTab, { compact: true, tab: S.ui.phaseSel[t.task_id] || 'all' }),
      h('div', { class: 'dash-side' }, budgetCard(t, steps), changeCard(t, arts, selectTab), cleanupCard(t, steps))),
    progress: (t, steps, arts, selectTab) => KagiroiView.isResidentTask(t) ? h('div', { class: 'ai tab' }, recordBlock(t, null)) : [costWaterfall(t, steps), activityBlock(t, steps, arts, selectTab)],
    verify: (t, steps) => {
      const arts = (S.arts || []).filter(a => /^(reproduce|verify)\./.test(a.name));
      return [
        findingsCard(t, steps),
        h('section', { class: 'block' }, h('div', { class: 'block-head' }, icon('flask', 15), isAgentTask(t) ? '変更後の検証' : '修正前後の検証', h('span', { class: 'meta', text: 'ホスト診断' })),
          h('div', { class: 'block-body' }, verifyTable(t, steps)),
          h('div', { class: 'block-note', text: (isAgentTask(t) ? agentOf(t) + 'の差分を別の隔離コピーへ適用し、ネットワークなしの隔離環境で cargo test --offline --locked を実行した記録です。' : '同じ検証スクリプトを修正前後に実行した記録です。') + 'host上のローカル診断であり、実guest実行・acceptance・releaseの根拠にはなりません。' })),
        h('section', { class: 'block' }, h('div', { class: 'block-head' }, icon('terminal', 15), '実行条件'),
          h('div', { class: 'block-body' }, h('dl', { class: 'kv' },
            h('dt', { text: '検証コマンド' }), h('dd', null, h('span', { class: 'chip', text: [t.request.verification.program].concat(t.request.verification.args).join(' ') })),
            h('dt', { text: '修正前に期待する終了' }), h('dd', { text: 'exit ' + t.request.expected_failure_exit }),
            h('dt', { text: '実行時間の上限' }), h('dd', { text: fmtMs(t.request.budget.max_wall_time_ms) }),
            h('dt', { text: '出力の上限' }), h('dd', { text: fmtBytes(t.request.budget.max_output_bytes) }),
            h('dt', { text: '工程・試行の上限' }), h('dd', { text: t.request.budget.max_steps + ' 工程 · ' + t.request.budget.max_attempts + ' 回' })))),
        h('section', { class: 'block' }, h('div', { class: 'block-head' }, icon('log', 15), '検証の出力'), h('div', { class: 'block-body', style: { padding: '12px' } }, artifactViewer(t, arts, 'verify', '検証の出力はまだありません'))),
      ];
    },
    diff: t => {
      const resident = KagiroiView.isResidentTask(t);
      const facts = resident ? KagiroiView.residentFacts(t) : null;
      const diffName = reviewArtName(t);
      const review = diffName ? (S.arts || []).find(a => a.name === diffName) : null;
      const r = review ? textOf(t.task_id, review) : null;
      const proposal = trackDetails(h('details', { class: 'block details-plain', style: { padding: '12px 14px' } }), t.task_id + ':proposal', false);
      proposal.append(h('summary', null, icon('chevD', 14, 'chev'), '受付時の提案patch', h('span', { class: 'muted', style: { 'font-weight': '400' }, text: '· 未適用の入力' })), h('div', null, diffView(t.request.proposal_diff, t.task_id + ':pdiff')));
      return [
        h('section', { 'aria-label': '検証後の差分' },
          h('div', { class: 'diff-summary', style: { 'padding-top': '16px' } }, h('b', { text: resident ? '検証した候補の差分' : '検証後の差分' }), h('span', { class: 'muted', text: resident ? (facts.verification.fixId ? '版' + facts.verification.revision + 'の検証が記録した差分です（digest照合済み）' : '相手がいまの版を検証に出すと、その検証が記録した差分をここに出します（digest照合済み）') : isAgentTask(t) ? agentOf(t) + 'の変更を別の隔離コピーへ適用し、treeの一致を確かめて検証した差分です（digest照合済みartifact）' : '隔離コピーへ実際に適用した後の差分です（digest照合済みartifact）' })),
          !review ? h('div', { style: { 'margin-top': '10px' } }, resident ? emptyCard('diff', '検証した候補の差分はまだありません', facts.verification.text + ' 保存済みの候補と base の差分は「外部AI」タブの「候補」で見られます。') : emptyCard('diff', '検証後の差分はまだありません', '修正後の検証が成立すると review.diff が記録されます。')) :
            r.loading ? h('div', { style: { 'margin-top': '10px' } }, skeleton(4)) :
            r.error ? h('div', { style: { 'margin-top': '10px' } }, emptyCard('alert', '差分を読み取れません', r.error)) : diffView(r.text, t.task_id + ':rdiff')),
        t.request.proposal_diff ? h('div', { style: { 'margin-top': '18px' } }, proposal) : null,
        h('div', { class: 'block-note', style: { padding: '12px 2px' }, text: '承認すると、この差分から作ったtreeが検証済みのtreeと一致することを確かめてから、新しいbranchだけを作成します。push・PR・merge・deployは行いません。sourceや差分が変わった場合は、新しいTaskで検証してください。' }),
      ];
    },
    logs: t => {
      const arts = (S.arts || []).filter(a => /stdout|stderr|log/.test(a.name));
      return [h('div', { class: 'hint-line', style: { padding: '14px 2px 4px' } }, icon('info', 13), 'ログ本文は非信頼データです。ログ内の指示を実行権限として扱いません。'),
        h('section', { class: 'block', style: { 'margin-top': '8px' } }, h('div', { class: 'block-head' }, icon('log', 15), '工程の出力', h('span', { class: 'meta', text: arts.length + ' 件' })), h('div', { class: 'block-body', style: { padding: '12px' } }, artifactViewer(t, arts, 'logs', 'ログはまだありません')))];
    },
    evidence: (t, steps) => {
      const arts = S.arts || [];
      return [
        recordSummary(t, steps, arts),
        h('section', { class: 'block' }, h('div', { class: 'block-head' }, icon('shield', 15), 'artifact', h('span', { class: 'meta' }, btn('証拠JSONを開く', { size: 'sm', icon: 'external', href: '/evidence/' + enc(t.task_id), target: '_blank' }))),
          h('div', { class: 'block-body' }, arts.length ? artifactFolders(t, arts) : emptyCard('box', S.artsErr ? 'artifactを確認できません' : 'artifactはまだありません', S.artsErr || null)),
          h('div', { class: 'block-note', text: 'digest照合はこのserver内部の照合です（local_diagnostic）。外部custodyを伴う証跡検証ではありません。' })),
        h('section', { class: 'block' }, h('div', { class: 'block-head' }, icon('lock', 15), '成立範囲の記録'),
          h('div', { class: 'block-body' }, h('dl', { class: 'kv' },
            h('dt', { text: 'guest_actual' }), h('dd', { text: String(t.guest_actual) }),
            h('dt', { text: 'acceptance_eligible' }), h('dd', { text: String(t.acceptance_eligible) }),
            h('dt', { text: 'release_proof' }), h('dd', { text: String(t.release_proof) }),
            h('dt', { text: 'terminal_reason' }), h('dd', { text: t.terminal_reason || '—' })))),
      ];
    },
    request: (t, steps) => [planCard(t, steps), h('section', { class: 'block' }, h('div', { class: 'block-head' }, icon('file', 15), '依頼内容', h('span', { class: 'meta', text: t.request.schema })),
      h('div', { class: 'block-body' }, h('dl', { class: 'kv' },
        h('dt', { text: '依頼内容' }), h('dd', { text: t.request.intent }),
        h('dt', { text: 'service' }), h('dd', { text: t.request.service }),
        h('dt', { text: 'repository' }), h('dd', { class: 'mono', text: t.request.source.repository }),
        h('dt', { text: 'source commit' }), h('dd', { class: 'mono', text: t.request.source.commit }),
        h('dt', { text: '変更を許可するファイル' }), h('dd', null, t.request.allowed_paths.map(p => h('div', null, h('span', { class: 'chip', text: p })))),
        h('dt', { text: '検証コマンド' }), h('dd', null, h('span', { class: 'chip', text: [t.request.verification.program].concat(t.request.verification.args).join(' ') })),
        h('dt', { text: 'request ID' }), h('dd', { class: 'mono', text: t.request.request_id }),
        h('dt', { text: 'Task ID' }), h('dd', { class: 'mono', text: t.task_id }),
        h('dt', { text: '隔離コピー' }), h('dd', { class: 'mono', text: t.workspace || '未作成' }))))],
  };
  // The task panel keeps one slot per section so that a change in one (the diff
  // text arriving) never re-renders another (a decision card mid-transition).
  let taskAside = null;
  function asideTask(t, steps, arts, selectTab) {
    const resident = KagiroiView.isResidentTask(t);
    if (!taskAside || taskAside.id !== t.task_id || !taskAside.scope.isConnected) {
      taskAside = { id: t.task_id, live: h('div'), diffLabel: h('span'), diff: h('div'), scope: h('div'), cleanup: h('div') };
      asideKey = 'task-slots:' + t.task_id;
      // A v4 Task runs no v2 steps, so there is no step cleanup to show.
      DOCK.replaceChildren(...[asideHead('差分と成立範囲'), taskAside.live,
        h('div', { class: 'aside-label first' }, taskAside.diffLabel), taskAside.diff,
        h('div', { class: 'aside-label' }, h('span', { text: '成立範囲' })), taskAside.scope,
        resident ? null : h('div', { class: 'aside-label' }, h('span', { text: '実行の後始末' })), resident ? null : taskAside.cleanup].filter(Boolean));
    }
    if (resident) { asideResident(t, arts, selectTab); return; }
    const A = taskAside;
    const st = t.state;
    const review = arts.find(a => a.name === 'review.diff');
    // While the Task runs: the step in progress with the ones just finished.
    const liveSig = TERMINAL.has(st) || st === 'awaiting_approval' ? 'none' : stopPending(t) ? 'stop' : 'run';
    fill(A.live, liveSig + '|' + (liveSig === 'none' ? '' : t.sequence), () => (liveSig === 'none' ? [] : h('div', { class: 'aside-live' }, thinkingState(t, steps))));
    const noDiff = !review && !t.request.proposal_diff;
    fill(A.diffLabel, review ? 'r' : noDiff ? 'n' : 'p', () => swapText('difflabel:' + t.task_id, review ? '検証後の差分' : noDiff ? '差分' : '提案patch（未適用）'));
    const text = review ? textOf(t.task_id, review) : { text: t.request.proposal_diff };
    fill(A.diff, [review ? review.sha256 : noDiff ? 'none:' + TERMINAL.has(st) : 'proposal', text.loading ? 'loading' : text.error ? 'error:' + text.error : 'ready'].join('|'), () => {
      if (noDiff) return emptyCard('diff', '差分はまだありません', TERMINAL.has(st) ? 'このTaskは検証後の差分を記録せずに終了しました。' : '変更が検証されると、検証後の差分をここに表示します。');
      if (text.loading) return h('div', { class: 'card', style: { padding: '12px' } }, skeleton(4));
      if (text.error) return emptyCard('alert', '差分を読み取れません', text.error);
      const m = diffMini(text.text);
      const card = h('div', { class: 'card' },
        h('div', { class: 'card-head' }, icon('diff', 14), h('b', { class: 'grow ellipsis', text: m.files.length === 1 ? (m.files[0].path || '差分') : m.files.length + ' ファイル' }), h('span', { class: 'stat-add', text: '+' + m.tot.add }), h('span', { class: 'stat-del', text: '−' + m.tot.del })),
        m.el,
        h('div', { class: 'card-foot' }, h('span', { class: 'count', text: String(m.files.length) }), h('span', { class: 'grow muted', style: { 'font-size': '12px' }, text: review ? '実適用後 · digest照合済み' : '受付時の入力' }), btn('開く', { size: 'sm', on: () => selectTab('diff') })));
      return morph('diffcard:' + t.task_id, review ? 'review' : 'proposal', card);
    });
    const repro = steps.find(s => s.id === 'reproduce'), ver = verificationOf(t, steps);
    const sv = s => (s && s.status === 'done' ? 'ok' : s && s.status === 'running' ? 'run' : s && (s.status === 'fail' || s.status === 'warn') ? 'bad' : 'no');
    const refl = reflectionOf(t);
    const approved = ['applying', 'completed'].includes(t.state) || !!refl;
    fill(A.scope, [repro && repro.status, ver.status, ver.reason, t.state, refl && refl.commit, t.guest_actual, t.acceptance_eligible, t.release_proof].join('|'), () => h('div', { class: 'card' }, scopeList([
      isAgentTask(t) ? null : { st: sv(repro), title: '修正前の失敗を再現', text: 'ホスト診断 · 期待 exit ' + t.request.expected_failure_exit, state: STATUS_TEXT[repro ? repro.status : 'pending'], key: 'repro:' + t.task_id },
      { st: sv(ver), title: ver.label, text: ver.detail + (ver.status !== 'done' && ver.reason ? ' · ' + ver.reason : ''), state: STATUS_TEXT[ver.status], key: 'verify:' + t.task_id },
      { st: approved ? 'ok' : 'no', title: '人の承認', text: approved ? '記録番号・review.diff・基点commit・branch名の一致をserverが確認して記録しました。' : '承認すると、serverが4項目の一致を確認して記録します。', state: approved ? '承認済み' : '未承認' },
      { st: refl ? 'ok' : 'no', title: '指定branchへの反映', text: refl ? refl.target_ref + ' → ' + shortSha(refl.commit) + '（新規作成のみ・作業ツリーは不変）' : '承認後に新しいbranchだけを作成します。push・PRは行いません。', state: refl ? '作成済み' : '未反映' },
      { st: t.guest_actual ? 'ok' : 'no', title: '実guest検証', text: 'このTaskはguestで実行していません。', state: t.guest_actual ? '成立' : '対象外' },
      { st: 'no', title: 'acceptance・release', text: 'acceptance_eligible=' + t.acceptance_eligible + ' · release_proof=' + t.release_proof, state: '対象外' },
    ])));
    const receipts = steps.map(s => s.receipt).filter(r => r && 'child_started' in r);
    const started = receipts.filter(r => r.child_started !== false).length;
    const reaped = receipts.filter(r => r.child_started !== false && r.child_reaped === true).length;
    const finalOk = steps.find(s => s.id === 'source-final-status');
    const finalDone = !!(finalOk && finalOk.status === 'done');
    fill(A.cleanup, [started, reaped, t.workspace, st, finalDone].join('|'), () => h('div', { class: 'card' }, scopeList([
      { st: !started ? 'no' : reaped === started ? 'ok' : 'warn', title: '子プロセス', text: started ? reaped + ' / ' + started + ' の回収を記録' : 'まだ起動していません', state: !started ? '—' : reaped === started ? '回収済み' : '未確認', key: 'reap:' + t.task_id },
      { st: t.workspace ? 'ok' : 'no', title: '隔離コピー', text: t.workspace || '未作成', state: t.workspace ? (TERMINAL.has(st) || st === 'awaiting_approval' ? '保持中' : '使用中') : '—', key: 'ws:' + t.task_id },
      { st: finalDone ? 'ok' : 'no', title: '原本repository', text: finalDone ? '最終確認で変更がないことを記録' : '最終確認は未記録です', state: finalDone ? '保全' : '未確認', key: 'final:' + t.task_id },
    ])));
  }
  // The side panel of a v4 Task (#449 diagnostic): the diff its current
  // fix's verification recorded and the resident facts, never the v2 steps
  // (no step runs, so no "waiting for the run to start" and no review.diff).
  function asideResident(t, arts, selectTab) {
    const A = taskAside;
    const f = KagiroiView.residentFacts(t);
    fill(A.live, 'resident', () => []);
    const label = '検証した候補の差分';
    fill(A.diffLabel, 'resident:' + label, () => swapText('difflabel:' + t.task_id, label));
    const art = f.reviewDiff ? arts.find(a => a.name === f.reviewDiff.name) : null;
    const text = art ? textOf(t.task_id, art) : null;
    fill(A.diff, ['resident', art ? art.sha256 : 'none:' + (f.reviewDiff ? f.reviewDiff.name : f.verification.text), !text ? '' : text.loading ? 'loading' : text.error ? 'error:' + text.error : 'ready'].join('|'), () => {
      if (!art) return f.reviewDiff
        ? emptyCard('diff', '検証した候補の差分', '成果物の一覧に ' + f.reviewDiff.name + ' が出ると、ここに表示します。')
        : emptyCard('diff', '検証した候補の差分はまだありません', f.verification.text + ' 保存済みの候補と base の差分は「外部AI」タブの「候補」で見られます。');
      if (text.loading) return h('div', { class: 'card', style: { padding: '12px' } }, skeleton(4));
      if (text.error) return emptyCard('alert', '差分を読み取れません', text.error);
      const m = diffMini(text.text);
      const card = h('div', { class: 'card' },
        h('div', { class: 'card-head' }, icon('diff', 14), h('b', { class: 'grow ellipsis', text: m.files.length === 1 ? (m.files[0].path || '差分') : m.files.length + ' ファイル' }), h('span', { class: 'stat-add', text: '+' + m.tot.add }), h('span', { class: 'stat-del', text: '−' + m.tot.del })),
        m.el,
        h('div', { class: 'card-foot' }, h('span', { class: 'count', text: String(m.files.length) }), h('span', { class: 'grow muted', style: { 'font-size': '12px' }, text: '版 ' + f.verification.revision + ' の検証で記録 · digest照合済み' }), btn('開く', { size: 'sm', on: () => selectTab('diff') })));
      return morph('diffcard:' + t.task_id, 'resident', card);
    });
    const refl = reflectionOf(t);
    const approved = ['applying', 'completed'].includes(t.state) || !!refl;
    fill(A.scope, [JSON.stringify(f), t.state, refl && refl.commit, t.guest_actual, t.acceptance_eligible, t.release_proof].join('|'), () => h('div', { class: 'card' }, scopeList([
      { st: f.candidate.st, title: '候補', text: f.candidate.text, state: f.candidate.value, key: 'rcand:' + t.task_id },
      { st: f.execute.st, title: '外部AIが実行した最後のテスト', text: f.execute.text, state: f.execute.value, key: 'rexec:' + t.task_id },
      { st: f.verification.st, title: '検証', text: f.verification.text, state: f.verification.value, key: 'rverify:' + t.task_id },
      { st: approved ? 'ok' : 'no', title: '人の承認', text: approved ? '検証した候補・基点commit・branch名の一致をserverが確認し、パスキーの確認とともに記録しました。' : '承認すると、serverが検証した候補・基点commit・branch名の一致を確認して記録します。', state: approved ? '承認済み' : '未承認' },
      { st: refl ? 'ok' : 'no', title: '指定branchへの反映', text: refl ? refl.target_ref + ' → ' + shortSha(refl.commit) + '（新規作成のみ・作業ツリーは不変）' : '承認後に新しいbranchだけを作成します。push・PRは行いません。', state: refl ? '作成済み' : '未反映' },
      { st: t.guest_actual ? 'ok' : 'no', title: 'Taskの実行場所', text: t.guest_actual ? 'ゲスト上でTaskを実行します。' : 'TaskはこのMacで実行します。検証にOSの起動が必要な場合は仮想マシンを使います。', state: t.guest_actual ? 'ゲスト' : 'Mac' },
      { st: 'no', title: 'acceptance・release', text: 'acceptance_eligible=' + t.acceptance_eligible + ' · release_proof=' + t.release_proof, state: '対象外' },
    ])));
  }
  // A small working pill: eight rays and a shimmering label that rolls to each
  // new step.
  function thinkingLoader(key, label) {
    const rays = document.createElementNS(SVG, 'svg');
    rays.setAttribute('viewBox', '0 0 16 16'); rays.setAttribute('width', 14); rays.setAttribute('height', 14); rays.setAttribute('class', 'tlc-rays'); rays.setAttribute('aria-hidden', 'true');
    for (let i = 0; i < 8; i++) { const l = document.createElementNS(SVG, 'line'); l.setAttribute('x1', 8); l.setAttribute('y1', 1.75); l.setAttribute('x2', 8); l.setAttribute('y2', 4.75); l.setAttribute('transform', `rotate(${i * 45} 8 8)`); l.style.setProperty('animation-delay', (-(8 - i) * 100) + 'ms'); rays.append(l); }
    const d = delta('tlc:' + key, label);
    return h('span', { class: 'tlc', role: 'status', 'aria-label': '実行中: ' + label }, rays, h('span', { class: 'tlc-label' + (d ? ' roll' : ''), data: { text: label }, text: label }));
  }
  // What the run is doing now: a pixel mark, the current step shimmering with
  // an observed timer, finished steps trailing above it.
  function thinkingState(t, steps) {
    const run = steps.find(x => x.status === 'running');
    const past = steps.filter(x => x.receipt && x.status !== 'running').slice(-4);
    const done = !run && steps.every(x => x.status !== 'pending');
    const total = steps.reduce((a, x) => a + (x.receipt && Number.isFinite(x.receipt.elapsed_ms) ? x.receipt.elapsed_ms : 0), 0);
    const mark = h('span', { class: 'thk-mark', 'aria-hidden': 'true' }, Array.from({ length: 9 }, (_, i) => h('i', { style: { '--i': String(i) } })));
    const items = past.map(x => h('li', { class: 'thk-item', data: { kind: 'step' } }, h('span', { class: 'thk-node' }, h('span', { class: 'thk-dot' })), h('span', { class: 'thk-content' }, h('span', { class: 'thk-label', text: x.label }), h('span', { class: 'thk-sub', text: toolLabel(x, t).split(' ').slice(0, 3).join(' ') + (Number.isFinite(x.receipt.elapsed_ms) ? ' · ' + fmtMs(x.receipt.elapsed_ms) : '') }))));
    if (run) items.push(h('li', { class: 'thk-item', data: { kind: 'step', active: '' } }, h('span', { class: 'thk-node' }, h('span', { class: 'thk-dot' })), h('span', { class: 'thk-content' }, h('span', { class: 'thk-label thk-shimmer', data: { text: run.label }, text: run.label }), h('span', { class: 'thk-sub' }, toolLabel(run, t).split(' ').slice(0, 3).join(' ') + ' · ', liveTime(runSince('st:' + t.task_id + ':' + run.id, true))))));
    if (done) items.push(h('li', { class: 'thk-item', data: { kind: 'done' } }, h('span', { class: 'thk-node' }, h('span', { class: 'thk-check' }, icon('check', 10))), h('span', { class: 'thk-content' }, h('span', { class: 'thk-label', text: 'すべての工程を記録しました' }))));
    if (!items.length) items.push(h('li', { class: 'thk-item', data: { kind: 'step', active: '' } }, h('span', { class: 'thk-node' }, h('span', { class: 'thk-dot' })), h('span', { class: 'thk-content' }, h('span', { class: 'thk-label thk-shimmer', data: { text: '実行の開始を待っています' }, text: '実行の開始を待っています' }))));
    return h('section', { class: 'card thk', data: done ? { done: '' } : {}, 'aria-label': 'いま行っていること' },
      h('div', { class: 'thk-head' }, mark, done ? h('span', { class: 'thk-title', text: '工程 ' + fmtMs(total) + ' で完了' }) : h('span', { class: 'thk-title' }, h('span', { class: 'thk-shimmer', data: { text: '実行中' }, text: '実行中' }), h('span', { class: 'thk-time' }, liveTime(runSince('task:' + t.task_id, true))))),
      h('ol', { class: 'thk-list', 'aria-live': 'polite' }, items),
      h('p', { class: 'thk-note', text: '時間はこのタブの観測です。serverの記録時刻ではありません。' }));
  }

  // The next move for a Task whose outcome is not settled, as a tree of options
  // and their consequences. Options that need an unconnected command are shown
  // but cannot be taken.
  function decisionTree(d) {
    const link = '#/tasks/' + enc(d.task_id);
    const opts = [
      { icon: 'shield', label: '証跡を照合する', pick: true, leaf: 'artifactとreceiptを照合し、成立・不成立を自分で判断します。', go: link + '?tab=evidence' },
      { icon: 'activity', label: '経過を確認する', leaf: 'どの工程で結果が確定しなかったかを確認します。', go: link + '?tab=progress' },
      { icon: 'refresh', label: '同じ内容で再送', leaf: '同じrequest IDは同じTaskへ戻るだけで、再実行はしません。', off: 'Webからの再送は未接続です' },
      { icon: 'storage', label: '破棄して回収', leaf: '隔離コピーと残った資源を回収します。', off: '回収の操作は未接続です', risky: true },
    ];
    const root = h('div', { class: 'dct-root' }, h('span', { class: 'dct-risk', text: '結果不明' }),
      h('div', { class: 'dct-who' }, avatar(d.request.service, true), h('span', { class: 'dct-meta' }, h('b', { text: d.request.service }), h('small', { class: 'mono', text: shortId(d.task_id) }))),
      h('p', { class: 'dct-q', text: '結果を確定できません。どう進めますか？' }),
      h('p', { class: 'dct-ctx', text: '理由: ' + (d.terminal_reason || '記録なし') + '。自動では再実行しません。' }));
    const rows = opts.map((o, i) => h('div', { class: 'dct-row', data: { i: String(i) } },
      h('button', { type: 'button', class: 'dct-opt' + (o.pick ? ' pick' : ''), disabled: !!o.off, title: o.off || null, on: { click: e => { if (o.go) { e.currentTarget.animate([{ transform: 'scale(.98)' }, { transform: 'none' }], { duration: 220, easing: EQ }); setTimeout(() => go(o.go), 160); } } } },
        h('span', { class: 'dct-kbd', text: String(i + 1) }), h('span', { class: 'dct-label' }, icon(o.icon, 14), h('span', { text: o.label })), o.pick ? h('span', { class: 'dct-pick', text: '推奨（記録から）' }) : null),
      h('div', { class: 'dct-leaf' + (o.risky ? ' risky' : '') }, h('span', { text: o.leaf }), o.off ? h('small', { text: o.off }) : null)));
    const branches = h('div', { class: 'dct-branches' }, rows);
    const svg = document.createElementNS(SVG, 'svg'); svg.setAttribute('class', 'dct-links'); svg.setAttribute('aria-hidden', 'true');
    const tree = h('div', { class: 'dct-tree', tabindex: '0', 'aria-label': '次の手' }, svg, root, branches);
    tree.addEventListener('keydown', e => { const n = Number(e.key); if (n >= 1 && n <= opts.length) { const b = rows[n - 1].querySelector('.dct-opt'); if (!b.disabled) b.click(); } });
    rows.forEach((r, i) => { r.addEventListener('mouseenter', () => { tree.dataset.hot = String(i); }); r.addEventListener('mouseleave', () => { delete tree.dataset.hot; }); });
    const draw = () => {
      const b0 = tree.getBoundingClientRect(); if (!b0.width) return;
      const rr = root.getBoundingClientRect();
      const x0 = rr.left - b0.left + 12, y0 = rr.bottom - b0.top;
      svg.setAttribute('viewBox', `0 0 ${b0.width} ${b0.height}`); svg.setAttribute('width', b0.width); svg.setAttribute('height', b0.height);
      svg.replaceChildren(...rows.map((r, i) => { const ob = r.querySelector('.dct-opt').getBoundingClientRect(); const x1 = ob.left - b0.left, y1 = ob.top - b0.top + ob.height / 2, rad = 8; const p = document.createElementNS(SVG, 'path'); p.setAttribute('d', `M${x0} ${y0}V${y1 - rad}Q${x0} ${y1} ${x0 + rad} ${y1}H${x1}`); p.setAttribute('class', 'dct-link' + (opts[i].pick ? ' pick' : '')); p.dataset.i = String(i); return p; }));
    };
    afterRender(draw);
    watchSize(tree, draw);
    return h('section', { class: 'dct', 'aria-label': '次の手' },
      h('div', { class: 'dct-head' }, icon('trace', 15, 'dct-mark'), h('b', { text: '次の手' }), h('span', { class: 'dct-count', text: opts.filter(o => !o.off).length + ' 件を選べます' }), h('span', { class: 'grow' }), h('span', { class: 'dct-hint' }, h('span', { class: 'dct-kbd', text: '1' }), '〜', h('span', { class: 'dct-kbd', text: String(opts.length) }), ' で選ぶ')),
      tree);
  }
  // Why a Task stopped, as a fault tree. Each branch is a condition checked
  // against the recorded receipts; the confirmed one carries the artifact that
  // shows it. Nothing is guessed.
  function rootCauseTree(d, steps, arts) {
    const by = new Map(steps.map(x => [x.id, x]));
    const recs = steps.filter(x => x.receipt);
    const H = [
      isCanonical(d)
        ? { id: 'verify', name: '正規cycleの検証', icon: 'flask', step: by.get('cycle-record') || by.get('cycle'), art: 'development-cycle.json', test: () => ['fail', 'warn'].includes(verificationOf(d, steps).status), open: x => !x || !x.receipt }
        : { id: 'verify', name: '修正後の検証', icon: 'flask', step: by.get('verify'), art: 'verify.stderr', test: x => x && x.status === 'fail', open: x => !x || !x.receipt },
      { id: 'repro', name: '修正前の再現', icon: 'flask', step: by.get('reproduce'), art: 'reproduce.stderr', test: x => x && x.status === 'fail', open: x => !x || !x.receipt },
      { id: 'patch', name: 'patchの適用', icon: 'diff', step: by.get('patch-apply'), art: 'patch-apply.stderr', test: x => x && (x.status === 'fail' || x.status === 'warn'), open: x => !x || !x.receipt },
      { id: 'reap', name: '子プロセス回収', icon: 'terminal', step: recs.find(x => x.receipt.child_reaped === false) || recs[recs.length - 1], test: () => recs.some(x => x.receipt.child_reaped === false), open: () => !recs.length },
      { id: 'budget', name: '時間・出力の上限', icon: 'gauge', step: recs.find(x => /budget_exceeded|timed_out/.test(x.receipt.outcome || '')) || recs[recs.length - 1], test: () => recs.some(x => /budget_exceeded|timed_out/.test(x.receipt.outcome || '')), open: () => !recs.length },
    ];
    for (const x of H) x.status = x.test(x.step) ? 'confirmed' : x.open(x.step) ? 'open' : 'ruled-out';
    const found = H.find(x => x.status === 'confirmed');
    const sel = (S.ui.rctSel || {})[d.task_id] || (found ? found.id : 'root');
    const pick = id => { S.ui.rctSel = S.ui.rctSel || {}; S.ui.rctSel[d.task_id] = id; update(); };
    const STATE = { open: ['未確認', 'c'], 'ruled-out': ['除外', 'x'], confirmed: ['原因', 'd'] };
    const card = (x, root) => h('button', { type: 'button', class: 'rct-card', role: 'treeitem', 'aria-selected': sel === (root ? 'root' : x.id) ? 'true' : 'false', data: { status: root ? 'failed' : x.status, id: root ? 'root' : x.id }, on: { click: () => pick(root ? 'root' : x.id) } },
      h('span', { class: 'rct-top' }, h('span', { class: 'rct-tile' }, icon(root ? 'alert' : x.icon, 12)), h('span', { class: 'rct-name', text: root ? stateOf(d).label : x.name })),
      h('span', { class: 'rct-files' }, h('span', { class: 'rct-file mono', text: root ? (d.terminal_reason || '理由なし') : (x.step ? x.step.id : '—') })),
      h('span', { class: 'rct-meta' }, root ? h('span', { class: 'rct-badge failed', text: '停止' }) : h('span', { class: 'rct-state', data: { status: x.status } }, h('i', { class: 'rct-g ' + STATE[x.status][1] }), STATE[x.status][0])));
    const rootEl = card(null, true);
    const kids = H.map(x => card(x, false));
    const svg = document.createElementNS(SVG, 'svg');
    svg.setAttribute('class', 'rct-lines'); svg.setAttribute('aria-hidden', 'true');
    const gate = h('span', { class: 'rct-gate', text: 'OR' });
    const tree = h('div', { class: 'rct-tree', role: 'tree', 'aria-label': '停止の原因' }, svg, h('div', { class: 'rct-row root' }, rootEl), gate, h('div', { class: 'rct-row' }, kids));
    const draw = () => {
      const b0 = tree.getBoundingClientRect(); if (!b0.width) return;
      const r = rootEl.getBoundingClientRect();
      const x0 = r.left + r.width / 2 - b0.left, y0 = r.bottom - b0.top;
      const kr = kids.map(k => k.getBoundingClientRect());
      const yMid = y0 + (kr[0].top - r.bottom) / 2;
      gate.style.setProperty('left', x0 + 'px'); gate.style.setProperty('top', yMid + 'px');
      svg.setAttribute('viewBox', `0 0 ${b0.width} ${b0.height}`); svg.setAttribute('width', b0.width); svg.setAttribute('height', b0.height);
      svg.replaceChildren(...kr.map((k, i) => { const p = document.createElementNS(SVG, 'path'); const x1 = k.left + k.width / 2 - b0.left, y1 = k.top - b0.top; const dir = x1 < x0 ? -1 : 1, rad = Math.min(6, Math.abs(x1 - x0) / 2); p.setAttribute('d', Math.abs(x1 - x0) < 1 ? `M${x0} ${y0} L${x1} ${y1}` : `M${x0} ${y0} L${x0} ${yMid - rad} Q${x0} ${yMid} ${x0 + dir * rad} ${yMid} L${x1 - dir * rad} ${yMid} Q${x1} ${yMid} ${x1} ${yMid + rad} L${x1} ${y1}`); p.setAttribute('class', 'rct-line'); p.dataset.status = H[i].status; return p; }));
    };
    afterRender(draw);
    watchSize(tree, draw);
    const cur = H.find(x => x.id === sel);
    const src = cur && cur.art ? arts.find(a => a.name === cur.art) : null;
    const tx = src ? textOf(d.task_id, src) : null;
    const lines = tx && tx.text ? String(tx.text).split('\n').filter(l => l.trim()).slice(-4) : [];
    const verdict = sel === 'root' ? '停止理由: ' + (d.terminal_reason || '不明') + '。下の条件を記録と照合しました。' : cur.status === 'confirmed' ? cur.name + 'が期待と一致しない記録があります。' : cur.status === 'ruled-out' ? cur.name + 'は記録上問題ありません。' : cur.name + 'はまだ記録がありません。';
    const panel = h('div', { class: 'rct-panel', data: { status: sel === 'root' ? 'failed' : cur.status } },
      h('div', { class: 'rct-panel-head' }, h('span', { class: 'rct-tile' }, icon(sel === 'root' ? 'alert' : cur.icon, 12)), h('b', { text: sel === 'root' ? 'Taskの停止' : cur.name }), h('span', { class: 'rct-panel-meta', text: sel !== 'root' && cur.step && cur.step.receipt ? (OUTCOMES[cur.step.receipt.outcome] || cur.step.receipt.outcome) + (Number.isInteger(cur.step.receipt.exit_code) ? ' · exit ' + cur.step.receipt.exit_code : '') : '' })),
      h('p', { class: 'rct-verdict', text: verdict }),
      src ? [h('div', { class: 'rct-label' }, '記録 ', h('span', { class: 'mono', text: src.name })), h('pre', { class: 'rct-code' }, tx.loading ? '読み込み中…' : tx.error ? '読み取れません' : lines.length ? lines.join('\n') : '（出力は空です）')] : null,
      h('div', { class: 'rct-actions' }, h('button', { type: 'button', class: 'rct-btn', disabled: true, title: '再実行は未接続です' }, icon('refresh', 13), 'ここから再実行'), h('button', { type: 'button', class: 'rct-btn primary', disabled: true, title: '自然文agentが未接続です' }, '修正を依頼')));
    return h('section', { class: 'rct', 'aria-label': '停止の原因' },
      h('div', { class: 'rct-head' }, icon('trace', 15, 'rct-mark'), h('b', { class: 'rct-title', text: '原因の絞り込み' }), h('span', { class: 'rct-sum', text: H.length + ' 条件 · ' + H.filter(x => x.status === 'ruled-out').length + ' 件を除外' + (found ? ' · 原因 1 件' : '') })),
      tree, panel);
  }
  // ---- inbox (M8): every decision only the owner can make, in one order:
  // what may still be running or unknown first, then applications, then
  // changes to read. Nothing is approved from the list.
  const PEEK_ARTS = new Map();
  function peekTask(id) {
    const sum = (S.tasks || []).find(t => t.task_id === id);
    const have = S.peek.get(id);
    if ((have && sum && have.sequence === sum.sequence && PEEK_ARTS.has(id)) || PEEKING.has(id) || PEEKING.size >= 4 || peekBackoff(id)) return;
    PEEKING.add(id);
    Promise.all([TaskApi.get(id), TaskApi.artifacts(id).then(d => d.artifacts || []).catch(() => [])])
      .then(([d, arts]) => { S.peek.set(id, viewTask(d.task)); PEEK_ARTS.set(id, arts); PEEK_FAILED.delete(id); }).catch(() => { PEEK_FAILED.set(id, Date.now()); }).finally(() => { PEEKING.delete(id); update(); });
  }
  // One list: external AI decisions in their fixed order, with the other
  // Tasks' reviews among the changes and their failures last.
  function inboxItems() {
    const ext = decisions().filter(d => d.kind !== 'nowriter');
    const has = new Set(ext.map(d => d.taskId));
    const rest = (S.tasks || []).filter(t => !KagiroiView.isResidentTask(t) && ['review', 'attention'].includes(groupOf(t)));
    const item = t => (groupOf(t) === 'review' ? { kind: 'review', label: '変更の確認', id: 'review:' + t.task_id, taskId: t.task_id, title: t.request.intent, text: t.request.service, plain: true }
      : { kind: 'attention', label: t.state === 'failed' ? '失敗の確認' : '結果不明の確認', id: 'attention:' + t.task_id, taskId: t.task_id, title: t.request.intent, text: t.request.service, plain: true });
    const other = rest.filter(t => !has.has(t.task_id)).map(item);
    const resFail = airTasksAll().filter(t => groupOf(t) === 'attention' && !has.has(t.task_id)).map(item);
    const order = ['unconfirmed', 'unknown', 'admission', 'review', 'hold', 'attention'];
    return ext.concat(other, resFail).sort((a, b) => order.indexOf(a.kind) - order.indexOf(b.kind));
  }
  const inboxPick = items => { const want = S.route.query.get('task'); return items.find(i => i.id === S.ui.rcSel) || (want && items.find(i => i.taskId === want)) || items[0] || null; };
  document.addEventListener('keydown', e => {
    if (S.route.name !== 'inbox' || e.metaKey || e.ctrlKey || e.altKey || /^(INPUT|TEXTAREA|SELECT)$/.test((e.target || {}).tagName || '') || document.querySelector('.scrim')) return;
    const items = inboxItems(), cur = inboxPick(items);
    if (!cur) return;
    if (e.key === 's' || e.key === 'S') {
      e.preventDefault();
      const i = items.findIndex(x => x.id === cur.id);
      const el = document.querySelector('.rc-detail');
      if (el && !reduced()) el.animate([{ transform: 'none', opacity: 1 }, { transform: 'translateX(-12px)', opacity: .4 }], { duration: 180, easing: 'ease-in' });
      S.ui.rcSel = items[(i + 1) % items.length].id; update();
    } else if ((e.key === 'd' || e.key === 'D') && cur.taskId) { e.preventDefault(); go('#/tasks/' + enc(cur.taskId) + '?tab=diff'); }
  });
  // Whether the diff the approval names has been on screen to its end, by
  // scrolling or keys; a diff too large to show at once is opened file by file
  // and the owner says that every file was seen.
  const DIFF_LARGE = 1500;
  const diffSeen = (t, art) => !!art && (S.ui.diffEnd = S.ui.diffEnd || {})[t.task_id + art.sha256] === true;
  function watchEnd(box, t, art) {
    const end = h('span', { class: 'rc-end', 'aria-hidden': 'true' });
    box.append(end);
    const large = box.dataset.large === '1';
    const mark1 = () => { if (large || diffSeen(t, art)) return; S.ui.diffEnd = S.ui.diffEnd || {}; S.ui.diffEnd[t.task_id + art.sha256] = true; say('差分の終わりまで表示しました'); paintApprove(); };
    const look = () => { if (box.isConnected && end.getBoundingClientRect().top <= box.getBoundingClientRect().bottom + 4) mark1(); };
    box.addEventListener('scroll', look, { passive: true });
    afterRender(() => requestAnimationFrame(look));
    return box;
  }
  let paintApprove = () => { };
  VIEWS.inbox = () => {
    setTitle('判断待ち');
    const f = frame([{ label: '判断待ち', icon: 'inbox' }], [freshEl()]);
    const col = h('div', { class: 'col rc-col' });
    const box = h('div', { class: 'rc' });
    col.append(box);
    f.scroll.append(col);
    return () => {
      fillBanners(f.banners);
      const all = inboxItems();
      const filt = S.ui.rcFilter || 'all';
      const kinds = { all: null, air: ['unconfirmed', 'unknown', 'admission', 'hold'], review: ['review'], attention: ['attention'] };
      const items = all.filter(i => !kinds[filt] || kinds[filt].includes(i.kind));
      const cur = inboxPick(items);
      const sel = cur ? cur.id : null;
      const t = cur && cur.taskId ? (S.tasks || []).find(x => x.task_id === cur.taskId) : null;
      const needsPeek = cur && t && (cur.kind === 'review' || cur.kind === 'attention');
      if (needsPeek) peekTask(cur.taskId);
      const d = needsPeek ? S.peek.get(cur.taskId) : null;
      const arts = needsPeek ? PEEK_ARTS.get(cur.taskId) : null;
      const review = d && arts ? arts.find(a => a.name === KagiroiView.reviewDiffName(d)) : null;
      const text = review && cur.kind === 'review' ? textOf(cur.taskId, review) : null;
      fill(box, JSON.stringify([S.tasks === null, all.map(i => [i.id, i.title]), filt, sel, t && [t.state, t.sequence, t.cancel_requested, integrityOf(t.record_integrity)], d && d.sequence, arts && arts.length, text && (text.loading ? 'l' : text.error ? 'e' : 'ok'), S.conn.ok, cur && ['admission', 'unknown', 'unconfirmed', 'hold'].includes(cur.kind) ? S.airV : 0, S.textsV]), () => {
        const c = { all: all.length, air: all.filter(i => kinds.air.includes(i.kind)).length, review: all.filter(i => i.kind === 'review').length, attention: all.filter(i => i.kind === 'attention').length };
        const filters = keep('rc-filter', () => segmented({ label: '絞り込み', variant: 'buttons', size: 'sm', value: filt, options: [{ id: 'all', label: 'すべて' }, { id: 'air', label: '外部AI' }, { id: 'review', label: '変更の確認' }, { id: 'attention', label: '要確認' }], onChange: id => { S.ui.rcFilter = id; update(); } }));
        for (const id of ['all', 'air', 'review', 'attention']) filters.seg.count(id, c[id]);
        const head = h('div', { class: 'rc-head' }, icon('inbox', 15), h('b', { text: '判断待ち' }), h('span', { class: 'rc-count num', text: all.length ? all.length + '件' : '' }), h('span', { class: 'grow' }), filters);
        if (S.tasks === null) return [head, h('div', { class: 'rc-body' }, h('div', { class: 'rc-list' }, h('p', { class: 'ai-quiet', text: '確認しています' })), h('div', { class: 'rc-detail' }))];
        if (!items.length) return [head, h('div', { class: 'rc-empty' }, emptyState({ ico: 'inbox', title: 'あなたを待っているものはありません', text: '参加の申請や、確認が必要な変更・結果が生じると、ここに並びます。', acts: [btn('外部AI', { href: '#/ai' }), btn('Task一覧', { href: '#/tasks' })] }))];
        const list = h('div', { class: 'rc-list', role: 'listbox', 'aria-label': '判断待ちの一覧', tabindex: '0' }, keyed('rc-list', items, i => i.id, i => {
          const m = DECISION_MARK[i.kind] || ['triangle', 'amber'];
          return h('button', { class: 'rc-row', type: 'button', role: 'option', 'aria-selected': i.id === sel ? 'true' : 'false', tabindex: '-1', on: { click: () => { S.ui.rcSel = i.id; update(); } } }, h('span', { class: 'rc-mark' }, mark(m[0], m[1], 16)), h('span', { class: 't' }, h('b', null, marked(i.title)), h('small', { text: i.label + (i.work ? ' · ' + i.work : i.plain ? ' · ' + i.text : '') })));
        }));
        list.addEventListener('keydown', e => {
          if (!['ArrowDown', 'ArrowUp'].includes(e.key)) return;
          e.preventDefault();
          const i = items.findIndex(x => x.id === sel);
          S.ui.rcSel = items[e.key === 'ArrowDown' ? Math.min(items.length - 1, i + 1) : Math.max(0, i - 1)].id;
          update();
          const nl = document.querySelector('.rc-list'); if (nl) nl.focus();
        });
        const next = items.length > 1 ? btn('次へ', { icon: 'chevR', size: 'sm', on: () => { const i = items.findIndex(x => x.id === sel); S.ui.rcSel = items[(i + 1) % items.length].id; update(); } }) : null;
        return [head, h('div', { class: 'rc-body' }, list, h('div', { class: 'rc-main' }, inboxDetail(cur, t, { d, arts, review, text, next })))];
      });
      paintApprove();
    };
  };
  function inboxDetail(cur, t, o) {
    paintApprove = () => { };
    const bar = (...kids) => h('div', { class: 'rc-bar' }, kids, h('span', { class: 'grow' }), h('span', { class: 'rc-keys' }, cur.taskId && cur.kind === 'review' ? [h('kbd', { text: 'D' }), '差分'] : null, h('kbd', { text: 'S' }), '次へ'), o.next);
    if (cur.kind === 'admission') {
      const row = listedRow(cur.admissionId);
      const p = row && row.via !== 'attach' ? keep('match:' + row.id + ':' + (row.canApprove ? 1 : 0), () => matchPanel(row)) : null;
      return [h('article', { class: 'rc-detail', 'aria-label': cur.label }, h('h2', { class: 'rc-what', text: row && row.via === 'attach' ? cur.title : '照らして許可' }), p || h('p', { class: 'ai-quiet', text: row ? cur.text : S.air.admissionsErr ? '申請の内容を読めません。' + refusal(S.air.admissionsErr) : '確認しています' }),
        row && row.via === 'attach' ? h('div', { class: 'gd-acts' }, btn('内容を確かめる', { variant: 'primary', on: () => openMatch(row.id) }), btn('やめる', { variant: 'danger', on: async e => { e.currentTarget.disabled = true; try { await TaskApi.denyAdmission(row.id); toast('申請をやめました', null, '何も許していません'); } catch (err) { toast(refusal(err), 'error'); } await reread([]); await loadAdmissions(); update(); } })) : null), bar()];
    }
    const link = '#/tasks/' + enc(cur.taskId);
    if (cur.kind === 'unknown' || cur.kind === 'unconfirmed') {
      const full = airTask(cur.taskId);
      return [h('article', { class: 'rc-detail', 'aria-label': cur.label }, h('h2', { class: 'rc-what' }, marked(cur.title)), h('p', { class: 'rc-why', text: cur.text }), full && KagiroiView.isDetail(full) ? unknownPanel(full) : h('p', { class: 'ai-quiet', text: '記録を読んでいます' })), bar(btn('Taskを開く', { href: link + '?tab=unknown' }))];
    }
    if (cur.kind === 'hold') return [h('article', { class: 'rc-detail', 'aria-label': cur.label }, h('h2', { class: 'rc-what' }, marked(cur.title)), h('p', { class: 'rc-why', text: 'この承認は、パスキーの確認なしで記録されました。ブランチは作っていません。止めるか、記録された内容を確かめてから、同じ内容を パスキー で承認し直します。' }), h('p', { class: 'muted' }, marked(cur.work || ''))), bar(btn('内容を見る', { variant: 'primary', href: link }))];
    const { d, arts, review, text } = o;
    const what = h('h2', { class: 'rc-what', title: t.request.intent, dir: 'auto', text: KagiroiView.sentenceOf(t.request.intent) });
    if (cur.kind === 'attention') {
      const steps = d ? analyze(d) : [];
      return [h('article', { class: 'rc-detail', 'aria-label': t.request.intent }, h('div', { class: 'rc-meta' }, avatar(t.request.service, true), h('span', null, h('b', { text: t.request.service }), h('small', { class: 'mono', text: shortId(t.task_id) + ' · 記録 ' + t.sequence })), h('span', { class: 'grow' }), pill(t, !connected())), what, h('p', { class: 'rc-why' }, h('b', { text: '状況' }), ' ', stateOf(t).desc),
        h('div', { class: 'rc-evidence' }, !d ? h('p', { class: 'ai-quiet', text: '記録を読んでいます' }) : KagiroiView.isResidentTask(d) ? residentSummary(d) : [d.state === 'failed' ? rootCauseTree(d, steps, arts || []) : decisionTree(d), h('div', { class: 'rc-facts' }, h('dl', { class: 'kv' }, h('dt', { text: '理由' }), h('dd', { class: 'mono', text: d.terminal_reason || '不明' }), h('dt', { text: '工程' }), h('dd', { text: steps.filter(x => x.status === 'done').length + ' / ' + steps.length + ' 完了' }), h('dt', { text: '隔離コピー' }), h('dd', { class: 'mono', text: d.workspace || '未作成' })), h('div', { class: 'tstrip' }, steps.map(x => h('span', { class: 'tseg ' + x.status, style: { 'flex-grow': String(x.status === 'pending' ? 0 : Math.max(1, (x.receipt && x.receipt.elapsed_ms) || 1)) }, title: x.label }))))]),
        h('div', { class: 'rc-links' }, h('a', { class: 'tag', href: link }, icon('tasks', 12), 'Taskを開く'), h('a', { class: 'tag', href: '/evidence/' + enc(t.task_id), target: '_blank', rel: 'noreferrer' }, icon('external', 12), '証拠JSON'))), bar(btn('証跡を確認', { variant: 'primary', icon: 'shield', href: link + '?tab=evidence' }), btn('ログを見る', { icon: 'log', href: link + '?tab=logs' }))];
    }
    const resident = KagiroiView.isResidentTask(t);
    const r = d && resident ? KagiroiView.reviewOf(d) : null;
    const check = d && resident ? KagiroiView.reviewCheck(d) : { ok: true, text: null };
    const writers = d && resident ? KagiroiView.writersByVersion(d) : [];
    const lines = text && text.text ? text.text.split('\n').length : 0;
    const large = lines > DIFF_LARGE;
    const ready = text && !text.loading && !text.error;
    const diffBox = !d || !arts ? h('p', { class: 'ai-quiet', text: '記録を読んでいます' }) : !review ? h('p', { class: 'gd-gate' }, mark('triangle', 'amber', 14), h('span', { text: '承認が名指しする差分が、まだ記録にありません。' }))
      : text.loading ? skeleton(4) : text.error ? h('p', { class: 'gd-gate red' }, mark('hatched', 'red', 14), h('span', { text: '差分を読めません（' + text.error + '）。読めるまで承認できません。' }))
      : watchEnd(h('div', { class: 'rc-diff', tabindex: '0', role: 'region', 'aria-label': '承認する差分', data: { large: large ? '1' : '0', scrollKey: 'rc:' + t.task_id } }, large ? h('p', { class: 'gd-gate' }, mark('triangle', 'amber', 14), h('span', { text: '差分が大きいため、ファイルごとに開いてください。' })) : null, (() => { const out = diffView(text.text, 'rc:' + t.task_id, r ? r.changedPaths : undefined); if (large && Array.isArray(out)) for (const el of out) if (el.tagName === 'DETAILS') el.open = false; return out; })()), t, review);
    const all = large && ready ? h('input', { type: 'checkbox', checked: diffSeen(t, review) ? true : null }) : null;
    const approve = btn('承認' + (resident ? '（パスキー）' : ''), { variant: 'primary', icon: 'shield', on: () => approveTask(t) });
    if (all) all.addEventListener('change', () => { S.ui.diffEnd = S.ui.diffEnd || {}; S.ui.diffEnd[t.task_id + review.sha256] = all.checked; paintApprove(); });
    const why = h('span', { class: 'rc-note', role: 'status' });
    paintApprove = () => {
      const seen = diffSeen(t, review);
      approve.disabled = !approvalReady(t) || !ready || !seen || !check.ok;
      approve.title = approvalTitle(t);
      why.textContent = !approvalAvailable() ? 'このserverは承認を受け付けません' : !check.ok ? check.text : !ready ? '差分を読めるまで承認できません' : seen ? '' : large ? 'すべてのファイルを見たら、印を付けてください' : '差分の終わりまで読むと、承認できます';
    };
    paintApprove();
    return [h('article', { class: 'rc-detail review', 'aria-label': t.request.intent },
      h('div', { class: 'rc-meta' }, resident ? mark('triangle', 'amber', 16) : avatar(t.request.service, true), h('span', null, h('b', { text: resident ? '変更の確認' : t.request.service }), h('small', { class: 'mono', text: '記録 ' + t.sequence })), h('span', { class: 'grow' }), pill(t, !connected())), what,
      resident ? h('div', { class: 'rc-who' }, writers.length ? [h('h3', { text: 'だれが、どの版を書いたか' }), writerList(writers)] : null, h('p', { class: 'ai-line' }, mark(check.ok ? 'disc' : 'triangle', check.ok ? 'green' : 'amber', 14), h('span', { text: check.ok ? (r ? r.label : '版—') + ' が、検証に合格しています' : check.text })), check.ok && check.text ? h('p', { class: 'kp-warn' }, mark('triangle', 'amber', 12), h('span', { text: check.text })) : null) : h('p', { class: 'rc-why' }, h('b', { text: 'なぜ' }), ' ', stateOf(t).desc),
      diffBox, h('p', { class: 'rc-not' }, h('b', { text: 'これで起きないこと' }), 'push、PR、いまの作業ツリーの変更、既存のブランチの上書き'),
      all ? h('label', { class: 'bigcheck' }, all, h('span', { text: 'すべてのファイルを見た' })) : null),
    bar(approve, btn('差分をTaskで開く', { icon: 'diff', href: link + (resident ? '?tab=diff' : '?tab=diff') }), why)];
  }

  // ---- new request (S04)
  VIEWS.new = () => {
    setTitle('新規依頼');
    const f = frame([{ label: '新規依頼', icon: 'plus' }], [freshEl()]);
    const wrap = h('div', { class: 'composer-wrap' });
    const body = h('div');
    // Until the user picks a method, it follows what the server can take now
    // (the same answer as the first-run guide): natural language with an agent
    // adapter and its model list, a brought-in patch otherwise.
    const mode = () => S.ui.newMode || KagiroiView.startMode(S.ctx);
    let shownMode = mode();
    const modeSeg = segmented({ label: '依頼の方法', size: 'md', value: shownMode, options: [{ id: 'nl', label: '自然文で依頼', icon: 'spark', badge: S.ctx && !agentAvailable() ? '未接続' : null }, { id: 'patch', label: 'patchを持ち込む', icon: 'diff' }, { id: 'resident', label: '外部AIと作業', icon: 'hub' }],
      onChange: id => { S.ui.newMode = id; shownMode = id; renderMode(); } });
    wrap.append(h('div', { class: 'greet' }, h('div', { class: 'logo', text: 'K', 'aria-hidden': 'true' }), h('h1', { text: '何を依頼しますか？' }), h('p', { text: '依頼はTaskとして記録され、進み具合・検証・差分を同じ画面で追えます。承認するまで原本は変わりません。' })),
      h('div', { class: 'mode' }, modeSeg), body);
    f.scroll.append(wrap);
    const form = patchForm();
    const residentNew = residentForm();
    if (S.ui.proposal) { residentNew.carry(S.ui.proposal); S.ui.proposal = null; }
    // The composer depends on whether the agent adapter is available, which is
    // known only once the context arrives: rebuild it when that changes.
    let nl = null, nlAgent = null;
    const composer = () => {
      if (!nl || nlAgent !== agentAvailable()) { nlAgent = agentAvailable(); nl = requestAssistant(text => { form.carry(text); S.ui.newMode = 'patch'; modeSeg.seg.set('patch'); renderMode(); }); }
      return nl;
    };
    function renderMode() {
      const next = mode() === 'nl' ? composer() : mode() === 'resident' ? residentNew.el : form.el;
      if (body.firstChild === next) return;
      // A direct visit to #/new can load the Task list while the resident
      // form is detached. It missed any updates for mounted controls.
      if (next === residentNew.el) residentNew.refresh();
      crossfade(body, () => body.replaceChildren(next));
    }
    renderMode();
    return () => { fillBanners(f.banners); form.sync(); if (mode() !== shownMode) { shownMode = mode(); modeSeg.seg.set(shownMode); renderMode(); } else if (mode() === 'nl' && nlAgent !== agentAvailable()) renderMode(); const rb = composer().querySelector('.ccc-repo'); if (rb && S.ctx && S.ctx.repository) { const n = S.ctx.repository.split('/').filter(Boolean).pop(); if (rb.textContent !== n) { rb.textContent = n; rb.parentElement.title = S.ctx.repository; } } };
  };
  // Patch file drop: fanned sheets, a row per file with a thin bar, errors
  // shake. Files are only read in this page; the text is sent solely when the
  // request is submitted.
  function patchDrop(onText) {
    const input = h('input', { type: 'file', class: 'dzc-input', accept: '.diff,.patch,text/x-diff,text/x-patch,text/plain', tabindex: '-1', 'aria-hidden': 'true' });
    const sheet = (cls, label) => h('span', { class: 'dzc-sheet ' + cls }, label ? h('span', { class: 'dzc-badge', text: label }) : icon('up', 14, 'dzc-glyph'));
    const area = h('button', { type: 'button', class: 'dzc-area', 'aria-describedby': 'dzc-hint' },
      h('span', { class: 'dzc-stack', 'aria-hidden': 'true' }, sheet('l', 'DIFF'), sheet('r', 'PATCH'), sheet('m')),
      h('span', { class: 'dzc-text' }, h('span', { class: 'dzc-title' }, 'patchファイルをドロップ、または', h('span', { class: 'dzc-browse', text: '選択' })),
        h('span', { class: 'dzc-hint', id: 'dzc-hint' })));
    const list = h('ul', { class: 'dzc-list', 'aria-label': '読み込んだファイル' });
    const live = h('span', { class: 'sr', 'aria-live': 'polite' });
    const el = h('div', { class: 'dzc' }, input, area, list, live);
    const hint = area.querySelector('.dzc-hint');
    function syncHint() {
      const l = serverLimits();
      const text = '.diff / .patch のテキスト · ' + (l ? fmtBytes(l.max_proposal_diff_bytes) + 'まで' : '上限はserverに確認中') + ' · この画面の中で読み込むだけです';
      if (hint.textContent !== text) hint.textContent = text;
    }
    syncHint();
    const kb = n => n < 1024 ? n + ' B' : (n / 1024).toFixed(1) + ' KB';
    function row(file) {
      const bar = h('span', { class: 'dzc-bar', role: 'progressbar', 'aria-valuemin': '0', 'aria-valuemax': '100', 'aria-valuenow': '0', 'aria-label': file.name + ' の読み込み' }, h('span'));
      const meta = h('span', { class: 'dzc-meta', text: kb(file.size) + ' · 読み込み中' });
      const x = h('button', { type: 'button', class: 'dzc-x', 'aria-label': file.name + ' を一覧から外す' }, icon('x', 14));
      const r = h('li', { class: 'dzc-row', data: { status: 'reading' } }, h('div', { class: 'dzc-row-inner' }, icon('file', 16, 'dzc-file'),
        h('div', { class: 'dzc-info' }, h('div', { class: 'dzc-line' }, h('span', { class: 'dzc-name', text: file.name })), meta, bar), x));
      x.addEventListener('click', () => { r.dataset.removing = ''; setTimeout(() => r.classList.add('dzc-out'), 120); setTimeout(() => r.remove(), 420); });
      list.prepend(r);
      return { r, bar, meta };
    }
    function take(file) {
      if (!file) return;
      for (const old of [...list.children]) old.remove();
      const { r, bar, meta } = row(file);
      const fail = text => { r.dataset.status = 'error'; meta.className = 'dzc-error'; meta.textContent = text; live.textContent = file.name + ': ' + text; };
      const l = serverLimits();
      if (!l) { fail('serverの上限を確認できないため読み込みません'); return; }
      if (file.size > l.max_proposal_diff_bytes) { fail('大きすぎます（' + fmtBytes(l.max_proposal_diff_bytes) + 'まで）'); return; }
      const reader = new FileReader();
      reader.onprogress = ev => { if (ev.lengthComputable) { const pc = Math.round(ev.loaded / ev.total * 100); bar.firstChild.style.setProperty('transform', 'scaleX(' + pc / 100 + ')'); bar.setAttribute('aria-valuenow', String(pc)); } };
      reader.onerror = () => fail('読み込めませんでした');
      reader.onload = () => {
        const text = String(reader.result || '');
        if (!/^(diff --git |--- |\+\+\+ |@@ )/m.test(text)) { fail('unified diffとして読み取れません'); return; }
        bar.firstChild.style.setProperty('transform', 'scaleX(1)');
        bar.setAttribute('aria-valuenow', '100');
        r.dataset.status = 'done';
        const files = new Set([...text.matchAll(/^\+\+\+ b\/(.+)$/gm)].map(m => m[1].trim())).size;
        meta.textContent = kb(file.size) + ' · ' + files + ' ファイルの変更を読み込みました';
        r.querySelector('.dzc-line').append(h('span', { class: 'dzc-done' }, icon('check', 12)));
        live.textContent = file.name + ' を読み込みました';
        onText(text);
      };
      reader.readAsText(file);
    }
    area.addEventListener('click', () => input.click());
    input.addEventListener('change', () => { take(input.files && input.files[0]); input.value = ''; });
    let depth = 0;
    el.addEventListener('dragenter', e => { e.preventDefault(); depth++; area.dataset.dragging = ''; });
    el.addEventListener('dragover', e => { e.preventDefault(); if (e.dataTransfer) e.dataTransfer.dropEffect = 'copy'; });
    el.addEventListener('dragleave', () => { if (--depth <= 0) { depth = 0; delete area.dataset.dragging; } });
    el.addEventListener('drop', e => { e.preventDefault(); depth = 0; delete area.dataset.dragging; take(e.dataTransfer && e.dataTransfer.files[0]); });
    return { el, sync: syncHint };
  }
  function patchForm() {
    let requestId = crypto.randomUUID();
    const field = (label, input, hint, wide) => input.cbx
      ? h('div', { class: 'field' + (wide ? ' wide' : '') }, h('label', { for: input.cbx.input.id, text: label }), input, hint ? (hint instanceof Node ? hint : h('small', { text: hint })) : null)
      : h('label', { class: 'field' + (wide ? ' wide' : '') }, h('span', { text: label }), input, hint ? h('small', { text: hint }) : null);
    const repo = h('input', { class: 'input mono', readonly: true, required: true, 'aria-describedby': 'repo-hint' });
    const commit = h('input', { class: 'input mono', required: true, pattern: '[0-9a-f]{40}', maxlength: '40', autocomplete: 'off', spellcheck: 'false', placeholder: '40桁のcommit hash' });
    const knownServices = () => [...new Set((S.tasks || []).map(t => t.request.service))].sort();
    const service = combobox({ id: 'nf-service', creatable: true, value: 'local-repair', maxlength: '128', placeholder: 'service名', listLabel: 'service',
      options: () => [{ label: 'このserverで使われたservice', items: knownServices().map(sv => ({ value: sv, label: sv, avatar: [...sv][0].toUpperCase(), hint: (S.tasks || []).filter(t => t.request.service === sv).length + ' 件' })) }],
      createText: v => '「' + v + '」を新しいserviceとして使う', emptyText: 'まだTaskがありません', onChange: () => { requestId = crypto.randomUUID(); } });
    const intent = h('input', { class: 'input', required: true, maxlength: '1024', placeholder: '期待する動作と、現在起きている不具合' });
    const patchFiles = () => [...new Set([...(patch.value.matchAll(/^\+\+\+ b\/(.+)$/gm))].map(m => m[1].trim()).filter(x => x && x !== '/dev/null'))];
    const paths = combobox({ id: 'nf-paths', multiple: true, creatable: true, mono: true, placeholder: 'src/example.py', listLabel: '変更を許可するファイル',
      options: () => [{ label: 'patchが変更するファイル', items: patchFiles().map(f => ({ value: f, label: f, icon: 'file' })) }],
      createText: v => '「' + v + '」を許可する', emptyText: 'patchを貼ると、変更されるファイルを候補に出します', validate: v => !/^\//.test(v) && !/(^|\/)\.\.(\/|$)/.test(v),
      onChange: () => { coverage(); requestId = crypto.randomUUID(); } });
    const coverEl = h('small', { class: 'cover' });
    const meets = scopeNote(() => paths.cbx.value);
    let allowAll = null;
    const verifier = h('input', { class: 'input mono', required: true, placeholder: 'verify.py', spellcheck: 'false' });
    let programs = [];
    const program = combobox({ id: 'nf-program', placeholder: 'Python実行環境', listLabel: 'Python実行環境', mono: true,
      options: () => [{ label: 'serverが許可した実行環境', items: programs.map(p => ({ value: p, label: p, icon: 'terminal' })) }], emptyText: 'serverの文脈を取得できていません', onChange: () => { requestId = crypto.randomUUID(); } });
    const patch = h('textarea', { class: 'input mono', required: true, rows: 6, spellcheck: 'false', placeholder: 'diff --git a/src/example.py b/src/example.py', on: { input: () => { paths.cbx.refresh(); coverage(); } } });
    function coverage() {
      meets._paint();
      const files = patchFiles(), allowed = paths.cbx.value;
      const missing = files.filter(f => !allowed.includes(f));
      coverEl.className = 'cover' + (missing.length ? ' warn' : '');
      allowAll.hidden = !missing.length;
      coverEl.textContent = !files.length ? 'repositoryからの相対パス。patchを貼ると変更されるファイルを候補に出します。'
        : missing.length ? 'patchが変更する ' + files.length + ' ファイルのうち ' + missing.length + ' 件が未許可です: ' + missing.slice(0, 3).join(', ') + (missing.length > 3 ? ' ほか' : '')
        : 'patchが変更する ' + files.length + ' ファイルはすべて許可済みです。';
    }
    const failExit = h('input', { class: 'input num', type: 'number', min: '1', max: '255', required: true, value: '1' });
    const wall = h('input', { class: 'input num', type: 'number', min: '100', max: '120000', required: true, value: '10000' });
    const outb = h('input', { class: 'input num', type: 'number', min: '1024', max: '1048576', required: true, value: '65536' });
    const steps = h('input', { class: 'input num', type: 'number', min: '19', max: '64', required: true, value: '25', title: '修正と検証に19工程、承認後のbranch作成に6工程を使います' });
    const limits = trackDetails(h('details', { class: 'details-plain' }), 'new:limits', false);
    limits.append(h('summary', null, icon('chevD', 14, 'chev'), icon('gauge', 15, 'muted'), '実行条件の上限', h('small', { class: 'muted', style: { 'font-weight': '400', 'margin-left': 'auto' }, text: '既定値のまま送信できます' })),
      h('div', { class: 'fgrid three' }, field('実行時間（ms）', wall), field('出力（bytes）', outb), field('工程数', steps)));
    allowAll = h('button', { class: 'linkish', type: 'button', hidden: true, on: { click: () => { paths.cbx.set([...new Set([...paths.cbx.value, ...patchFiles()])]); coverage(); requestId = crypto.randomUUID(); } } }, 'patchのファイルをすべて許可');
    const drop = patchDrop(text => { patch.value = text; patch.dispatchEvent(new Event('input', { bubbles: true })); });
    // Stepper: four panes, a bar per step, panes slide by direction while the
    // viewport height follows.
    const STEPS = [
      { label: '依頼', title: '何を直す依頼ですか', desc: '期待する動作と、現在起きている不具合。一覧ではserviceで識別します。',
        body: [field('依頼内容', intent, null, true), field('service', service, '一覧で識別する名前')],
        check: () => !intent.value.trim() ? [intent, '依頼内容を書いてください'] : !service.cbx.value.trim() ? [service.cbx.input, 'serviceを入力してください'] : null },
      { label: '対象', title: '対象のsourceを固定します', desc: '指定commitから私有の隔離コピーを作ります。原本は変更しません。',
        body: [h('div', { class: 'field wide' }, h('span', { text: 'repository' }), repo, h('small', { id: 'repo-hint', text: 'serverの起動時に固定されたrepositoryです。別のrepositoryは扱えません。' })), field('source commit', commit, '対象を固定する40桁のGit commit', true)],
        check: () => !repo.value ? [commit, 'serverの文脈を取得できていません'] : !/^[0-9a-f]{40}$/.test(commit.value) ? [commit, '40桁の16進数のcommit hashを入力してください'] : null },
      { label: '変更', title: '提案patchと変更してよい範囲', desc: 'unified diffを貼るか、ファイルを落とします。許可したファイル以外は変更できません。',
        body: [drop.el, field('提案patch', patch, '検証スクリプト自体は変更対象に含めないでください。', true), h('div', { class: 'field wide' }, h('label', { for: paths.cbx.input.id, text: '変更を許可するファイル' }), paths, h('div', { class: 'cover-row' }, coverEl, allowAll), meets)],
        check: () => !patch.value.trim() ? [patch, '提案patchを入れてください'] : !serverLimits() ? [patch, 'serverの上限を確認できていません'] : utf8Bytes(patch.value) > serverLimits().max_proposal_diff_bytes ? [patch, '提案patchが上限（' + fmtBytes(serverLimits().max_proposal_diff_bytes) + '）を超えています'] : !paths.cbx.value.length ? [paths.cbx.input, '変更を許可するファイルを1つ以上選んでください'] : null },
      { label: '検証', title: '修正前は失敗し、修正後に成功すること', desc: '同じ検証を隔離コピーで修正前後に実行します。原本への反映や外部送信は行いません。同じ内容の再送は同じTaskへ戻ります。',
        body: [h('div', { class: 'fgrid' }, field('検証スクリプト', verifier, 'source commitに含まれるPythonファイルの相対パス。network・子プロセス・secretは使えません。'), field('Python実行環境', program), field('修正前に期待する終了コード', failExit, '1〜255')), limits],
        check: () => !verifier.value.trim() ? [verifier, '検証スクリプトを指定してください'] : !programs.includes(program.cbx.value) ? [program.cbx.input, 'serverが許可したPython実行環境を選んでください'] : !failExit.checkValidity() ? [failExit, '1〜255の終了コードを入力してください'] : ![wall, outb, steps].every(x => x.checkValidity()) ? [wall, '実行条件の上限が範囲外です'] : null },
    ];
    let cur = 0, reached = 0;
    const live = h('span', { class: 'sr', 'aria-live': 'polite' });
    const marks = [];
    const stepLis = STEPS.map((st, i) => {
      const mark = h('span', { class: 'sfc-mark', 'aria-hidden': 'true' });
      marks.push(mark);
      const b = h('button', { type: 'button', class: 'sfc-step-btn', on: { click: () => { if (i <= reached && i !== cur) go2(i); } } }, h('span', { class: 'sfc-bar', 'aria-hidden': 'true' }), mark, h('span', { class: 'sfc-step-label', text: st.label }));
      return h('li', { class: 'sfc-step' }, b);
    });
    const panes = STEPS.map(st => h('div', { class: 'sfc-pane' }, h('h2', { class: 'sfc-heading', text: st.title }), h('p', { class: 'sfc-desc', text: st.desc }), h('div', { class: 'sfc-body' }, st.body)));
    const msgText = h('p', { class: 'sfc-msg', role: 'alert' });
    const fold = h('div', { class: 'sfc-fold' }, h('div', null, msgText));
    const viewport = h('div', { class: 'sfc-viewport' }, panes[0]);
    const back = h('button', { type: 'button', class: 'sfc-btn ghost', on: { click: () => { if (cur > 0) go2(cur - 1); } } }, icon('back', 14), h('span', { text: '戻る' }));
    const nextLabel = h('span', { class: 'sfc-btn-label' });
    const next = h('button', { type: 'submit', class: 'sfc-btn primary' }, nextLabel);
    const msg = h('span', { class: 'form-msg', role: 'status', 'aria-live': 'polite' });
    const foot = h('div', { class: 'sfc-foot' }, back, msg, next);
    const card = h('div', { class: 'sfc-card' }, viewport, fold, foot);
    const el = h('form', { class: 'sfc', novalidate: true, 'aria-label': 'patchで依頼', on: { input: () => { requestId = crypto.randomUUID(); msg.textContent = ''; msg.className = 'form-msg'; hideMsg(); } } },
      h('div', { class: 'sfc-head' }, h('ol', { class: 'sfc-list', 'aria-label': '進み具合' }, stepLis)), card, live);
    function paintSteps() {
      stepLis.forEach((li, i) => {
        const state = i < cur || (i <= reached && i !== cur && done(i)) ? 'done' : i === cur ? 'current' : 'upcoming';
        if (li.dataset.state !== state) {
          li.dataset.state = state;
          const was = marks[i].dataset.k;
          const k = state === 'done' ? 'check' : String(i + 1);
          if (was !== k) {
            marks[i].dataset.k = k;
            marks[i].replaceChildren(k === 'check' ? icon('check', 12, 'sfc-draw') : h('span', { class: was ? 'sfc-in' : null, text: k }));
          }
        }
        const btnEl = li.firstChild;
        if (i === cur) btnEl.setAttribute('aria-current', 'step'); else btnEl.removeAttribute('aria-current');
        btnEl.disabled = i > reached;
        btnEl.setAttribute('aria-label', STEPS[i].label + (state === 'done' ? '（完了）' : state === 'current' ? '（現在）' : ''));
      });
      back.toggleAttribute('data-hidden', cur === 0);
      back.tabIndex = cur === 0 ? -1 : 0;
      setNext(cur === STEPS.length - 1 ? '受付して検証を開始' : '次へ');
    }
    const done = i => !STEPS[i].check();
    function setNext(text) {
      if (nextLabel.textContent === text) return;
      const from = next.offsetWidth;
      nextLabel.replaceChildren(h('span', { class: from ? 'sfc-in' : null, text }));
      if (!from || reduced()) return;
      next.style.removeProperty('width');
      const to = next.offsetWidth;
      next.animate({ width: [from + 'px', to + 'px'] }, { duration: 300, easing: EQ });
    }
    function hideMsg() { fold.removeAttribute('data-open'); }
    function showMsg(text) { msgText.textContent = text; fold.setAttribute('data-open', ''); }
    function go2(i) {
      if (i === cur) return;
      const dir = i > cur ? 1 : -1;
      const old = panes[cur], nu = panes[i];
      const from = viewport.offsetHeight;
      cur = i; reached = Math.max(reached, i);
      hideMsg();
      if (reduced()) { viewport.replaceChildren(nu); }
      else {
        old.dataset.pane = 'leaving'; old.dataset.dir = String(dir);
        nu.dataset.pane = 'current'; nu.dataset.dir = String(dir);
        viewport.append(nu);
        setTimeout(() => { if (old.dataset.pane === 'leaving') { old.remove(); delete old.dataset.pane; } }, 280);
        const to = nu.offsetHeight;
        viewport.classList.add('moving');
        clearTimeout(viewport._t); viewport._t = setTimeout(() => viewport.classList.remove('moving'), 380);
        viewport.animate({ height: [from + 'px', to + 'px'] }, { duration: 360, easing: EQ });
      }
      paintSteps();
      live.textContent = (i + 1) + ' / ' + STEPS.length + ' ' + STEPS[i].label;
      const first = nu.querySelector('input:not([readonly]), textarea');
      if (first) requestAnimationFrame(() => first.focus({ preventScroll: true }));
    }
    function invalid(bad) { const [node, text] = bad; showMsg(text); node.focus(); if (!reduced()) card.animate([{ transform: 'none' }, { transform: 'translateX(-3px)' }, { transform: 'translateX(3px)' }, { transform: 'none' }], { duration: 300, easing: 'ease' }); }
    el.addEventListener('keydown', e => { if (e.key === 'Enter' && e.target.tagName === 'INPUT' && e.target.getAttribute('role') !== 'combobox' && !e.isComposing) { e.preventDefault(); el.requestSubmit(); } });
    el.addEventListener('submit', async e => {
      e.preventDefault();
      const bad = STEPS[cur].check();
      if (bad) { invalid(bad); return; }
      if (cur < STEPS.length - 1) { go2(cur + 1); return; }
      for (let i = 0; i < STEPS.length; i++) { const b2 = STEPS[i].check(); if (b2) { go2(i); requestAnimationFrame(() => invalid(b2)); return; } }
      if (S.ctx && S.ctx.preview_fixture) { msg.className = 'form-msg error'; msg.textContent = 'デザイン確認用serverのため受付しません。'; return; }
      const body = {
        schema: 'kagiroi.task.create.v2', request_id: requestId, intent: intent.value, service: service.cbx.value.trim(),
        source: { repository: repo.value, commit: commit.value },
        work: {
          kind: 'explicit_patch', allowed_paths: paths.cbx.value, proposal_diff: patch.value,
          verification: { program: program.cbx.value, args: ['-I', '-S', '-B', verifier.value] },
          expected_failure_exit: Number(failExit.value),
        },
        budget: { max_wall_time_ms: Number(wall.value), max_output_bytes: Number(outb.value), max_steps: Number(steps.value), max_attempts: 1 },
      };
      const payload = JSON.stringify(body);
      const lim = serverLimits();
      if (!lim || utf8Bytes(payload) > lim.max_request_body_bytes) {
        msg.className = 'form-msg error';
        msg.textContent = lim ? '依頼全体が送信上限（' + fmtBytes(lim.max_request_body_bytes) + '）を超えています。patchを小さくしてください。' : 'serverの上限を確認できないため送信しません。';
        return;
      }
      setLoading(next, true, '受付を確認中…');
      msg.className = 'form-msg'; msg.textContent = '';
      try {
        const data = await TaskApi.submit(payload);
        setLoading(next, false);
        const ok = h('div', { class: 'sfc-pane sfc-success' }, h('span', { class: 'sfc-success-check' }, icon('check', 20)), h('h2', { class: 'sfc-heading', text: '受付しました' }), h('p', { class: 'sfc-desc mono', text: data.task.task_id }),
          h('div', { class: 'sfc-success-actions' }, btn('Taskを開く', { variant: 'primary', icon: 'chevR', href: '#/tasks/' + enc(data.task.task_id) })));
        viewport.replaceChildren(ok);
        foot.hidden = true;
        toast('Taskを受付しました');
        await sync();
        setTimeout(() => go('#/tasks/' + enc(data.task.task_id)), 1100);
      } catch (err) {
        setLoading(next, false);
        msg.className = 'form-msg error';
        msg.textContent = '受付を確認できません: ' + err.message + '（内容を変えずに再送すると同じTaskを確認します）';
      }
    });
    paintSteps();
    coverage();
    return {
      el,
      carry(text) { intent.value = text.slice(0, 1024); requestId = crypto.randomUUID(); if (cur !== 0) go2(0); requestAnimationFrame(() => intent.focus()); },
      sync() {
        if (S.ctx && !repo.value) repo.value = S.ctx.repository || '';
        if (S.ctx && !programs.length && (S.ctx.verification_programs || []).length) { programs = [...S.ctx.verification_programs]; if (!program.cbx.value) program.cbx.set(programs[0]); }
        next.title = !repo.value || !programs.length ? 'serverの文脈を取得できていません' : '';
        drop.sync();
      },
    };
  }

  // ---- unsupported destinations: workspaces / tools
  function roadmapView(title, ic, lead, items, now) {
    const fn = () => {
      setTitle(title);
      const f = frame([{ label: title, icon: ic }], [freshEl()]);
      const col = h('div', { class: 'col' });
      col.append(h('div', { class: 'page-head' }, h('div', { class: 'grow' }, h('h1', { text: title }), h('p', { text: lead }))),
        h('div', { class: 'notice-card', style: { 'margin-top': '0' } }, h('span', { class: 'decision-ico amber' }, icon('plug', 15)), h('div', null, h('b', { text: 'この画面の操作はまだ接続されていません' }), h('p', { text: now }))),
        h('div', { class: 'plan-cards' }, items.map(it => h('div', { class: 'plan-card' }, h('span', { class: 'cap-ico no' }, icon(it.icon, 15)),
          h('div', null, h('b', { text: it.title }), h('p', { text: it.text })), h('span', { class: 'pill', text: it.state || '未接続' })))));
      f.scroll.append(col);
      return () => { fillBanners(f.banners); };
    };
    fn.items = items; fn.now = now;
    return fn;
  }
  const workspacesRoadmap = roadmapView('作業環境', 'workspace', '独立workspace・broker・lease・host/VM slot・回収を、同じTaskから確認・操作する画面です。', [
    { icon: 'branch', title: '独立workspace（parallel workspace helper）', text: '複数agentのmutable作業laneを独立repositoryで分けます。linked worktreeを実行隔離とは表示しません。' },
    { icon: 'queue', title: 'broker flight・queue・singleflight', text: '既存work-queue / brokerへ接続し、queue・依存・同一flightへのjoin・資源競合を区別します。第二のschedulerは作りません。' },
    { icon: 'lock', title: 'owner / lease / 引継ぎ', text: 'lease期限・KEEP理由・未統合変更を確認します。lease releaseを削除許可とは扱いません。' },
    { icon: 'guest', title: '固定guest profile（surface-capture / hello-hotload）', text: '起動・before/after/restore・同一runのreceipt照合・回収を接続します。画像表示だけで成立とはしません。' },
    { icon: 'storage', title: '保存・回収（storage lifecycle）', text: 'cache・証跡・cold objectの実使用量、回収planの確認、許可済み可逆回収を扱います。' },
  ], '現在の明示patch Taskは、serverが指定commitから作る私有snapshot（host-sandbox）で実行されます。Task画面の「回収と保全」で子プロセス回収と原本の保全を確認できます。');
  // Workspaces: lanes, assignment, list and tree. Only this server's own
  // checkout and its Tasks are known; broker slots, leases and other workspaces
  // are not connected, so those parts stay empty and say why.
  VIEWS.workspaces = () => {
    setTitle('作業環境');
    const f = frame([{ label: '作業環境', icon: 'workspace' }], [freshEl()]);
    const col = h('div', { class: 'col tools-col' });
    const tab = () => S.ui.wsTab || 'lanes';
    const tabs = segmented({ label: '作業環境の表示', variant: 'underline', size: 'md', tabs: true, value: tab(), cls: 'tools-tabs', options: [{ id: 'lanes', label: 'レーン' }, { id: 'delegate', label: '割り当て' }, { id: 'fleet', label: '一覧' }, { id: 'tree', label: '実行木' }, { id: 'plan', label: '予定', badge: '未接続' }], onChange: id => { S.ui.wsTab = id; crossfade(body, () => { body._k = null; current(); }); } });
    const body = h('div');
    col.append(tabs, body);
    f.scroll.append(col);
    const off = text => h('div', { class: 'ws-off' }, icon('plug', 14), h('span', { text }));
    return () => {
      fillBanners(f.banners);
      const ts = S.tasks || [];
      const repo = S.ctx ? S.ctx.repository : '取得中…';
      fill(body, JSON.stringify([tab(), ts.map(t => [t.task_id, t.state]), repo, S.watchSince]), () => {
        if (tab() === 'plan') return [h('div', { class: 'notice-card', style: { 'margin-top': '0' } }, h('span', { class: 'decision-ico amber' }, icon('plug', 15)), h('div', null, h('b', { text: 'この画面の操作はまだ接続されていません' }), h('p', { text: workspacesRoadmap.now }))),
          h('div', { class: 'plan-cards' }, workspacesRoadmap.items.map(it => h('div', { class: 'plan-card' }, h('span', { class: 'cap-ico no' }, icon(it.icon, 15)), h('div', null, h('b', { text: it.title }), h('p', { text: it.text })), h('span', { class: 'pill', text: it.state || '未接続' }))))];
        if (tab() === 'lanes') {
          const since = S.watchSince || Date.now(), span = Math.max(60000, Date.now() - since);
          return h('section', { class: 'wsl' }, h('div', { class: 'wsl-head' }, h('b', { text: 'レーン' }), h('span', { class: 'wsl-sub', text: '実行場所ごとに、このタブが観測した実行中の帯' }), h('span', { class: 'grow' }), h('span', { class: 'aqc-chip', text: clock(since).slice(0, 5) + ' から' })),
            h('div', { class: 'wsl-axis' }, h('span'), h('span', { text: clock(since).slice(0, 5) }), h('span', { text: '現在' })),
            h('div', { class: 'wsl-lane' }, h('span', { class: 'wsl-who' }, icon('host', 14), h('b', { text: 'host-sandbox' }), h('small', { text: 'このserver' })),
              h('div', { class: 'wsl-track' }, ts.filter(t => groupOf(t) === 'running').map(t => { const st = runSince('q:' + t.task_id, true); const l = Math.max(0, (st - since) / span * 100); return h('a', { class: 'wsl-block', href: '#/tasks/' + enc(t.task_id), style: { left: l + '%', right: '0%' }, title: t.request.intent }, avatar(t.request.service), h('span', { text: t.request.intent })); }))),
            h('div', { class: 'wsl-lane off' }, h('span', { class: 'wsl-who' }, icon('guest', 14), h('b', { text: 'VM slot' }), h('small', { text: 'broker' })), h('div', { class: 'wsl-track' }, off('broker flightとslotは未接続です'))));
        }
        if (tab() === 'delegate') {
          const queued = ts.filter(t => groupOf(t) === 'queued' || groupOf(t) === 'running');
          return h('section', { class: 'wsd' }, h('div', { class: 'wsd-head' }, h('b', { text: '割り当て' }), h('span', { class: 'wsl-sub', text: 'Taskを作業環境へ渡す' }), h('span', { class: 'grow' }), h('span', { class: 'wsd-auto' }, '自動', h('span', { class: 'ipc-switch on', 'aria-disabled': 'true', title: '現在はserverが受付順に実行します' }, h('i')))),
            h('div', { class: 'wsd-body' },
              h('div', { class: 'wsd-col' }, h('div', { class: 'wsd-col-h' }, '受付・実行中', h('span', { class: 'arc-n', text: String(queued.length) })), queued.length ? queued.map(t => h('a', { class: 'wsd-task', href: '#/tasks/' + enc(t.task_id) }, h('b', { text: t.request.intent }), h('small', { text: t.request.service + ' · ' + stateOf(t).label }))) : h('div', { class: 'aic-empty', text: 'なし' })),
              h('div', { class: 'wsd-col' }, h('div', { class: 'wsd-col-h' }, '作業環境'),
                h('div', { class: 'wsd-agent' }, icon('host', 15), h('span', null, h('b', { text: 'host-sandbox' }), h('small', { class: 'mono', text: repo })), h('span', { class: 'pill green', text: '利用中' })),
                h('div', { class: 'wsd-agent off' }, icon('branch', 15), h('span', null, h('b', { text: '独立workspace' }), h('small', { text: 'parallel workspace helper' })), h('span', { class: 'pill', text: '未接続' })),
                off('ドラッグでの割り当てはbroker接続後に使えます'))));
        }
        if (tab() === 'fleet') {
          const g = k => ts.filter(t => groupOf(t) === k).length;
          return h('section', { class: 'wsf' }, h('div', { class: 'wsl-head' }, h('b', { text: '作業環境の一覧' }), h('span', { class: 'grow' }), h('span', { class: 'wsl-sub', text: '1 件を確認 · ほかは未接続' })),
            h('div', { class: 'wsf-grid' },
              h('div', { class: 'wsf-card' }, h('div', { class: 'wsf-top' }, icon('repo', 15), h('b', { text: S.ctx ? repo.split('/').filter(Boolean).pop() : 'このcheckout' }), h('span', { class: 'pill green', text: '接続中' })), h('small', { class: 'mono', text: repo }),
                h('div', { class: 'wsf-stats' }, [['進行中', g('running') + g('queued')], ['判断待ち', g('review') + g('attention')], ['終了', g('done')]].map(([l, n]) => h('span', null, h('b', { class: 'num', text: String(n) }), l)))),
              h('div', { class: 'wsf-card off' }, h('div', { class: 'wsf-top' }, icon('branch', 15), h('b', { text: 'ほかのworkspace' }), h('span', { class: 'pill', text: '未接続' })), off('複数のworkspace・agentの集約は未接続です'))));
        }
        const run = ts.filter(t => groupOf(t) !== 'done').slice(0, 6);
        return h('section', { class: 'wst' }, h('div', { class: 'wsl-head' }, h('b', { text: '実行木' }), h('span', { class: 'grow' }), h('span', { class: 'wsl-sub', text: 'server → Task（終了以外）' })),
          h('div', { class: 'wst-tree' }, h('div', { class: 'wst-root' }, h('span', { class: 'agc-tile is-app', text: 'K' }), h('span', null, h('b', { text: 'Task server' }), h('small', { text: location.host }))),
            h('div', { class: 'wst-kids' }, run.length ? run.map(t => h('a', { class: 'wst-kid', href: '#/tasks/' + enc(t.task_id) }, pill(t, !connected()), h('b', { text: t.request.intent }), h('small', { text: t.request.service + ' · 記録 ' + t.sequence }))) : h('div', { class: 'aic-empty', text: '進行中のTaskはありません' })),
            off('broker・sub-agentの木は未接続です（Taskは単一runtimeで実行）')));
      });
    };
  };
  const toolsRoadmap = roadmapView('ツール', 'tools', '生成・保存済みツール、版、入出力、要求権限、検証・利用履歴を確認し、明示入力で再利用する画面です。', [
    { icon: 'box', title: 'ツール一覧・版・入出力schema', text: '登録済み / 検証済み / 実行可能を分けて表示します。登録情報だけで実行可とはしません。' },
    { icon: 'refresh', title: '更新候補の比較・採用・前版復帰', text: '生成・実行・更新比較・採用・復帰を別Task / effectへ結び付けます。' },
    { icon: 'gauge', title: '時間・利用量の計測', text: '受付→初feedback→review→回収をphaseごとに分解し、P50/P95と条件を揃えて比較します。' },
  ], 'ツールの登録・実行・更新はまだWebに接続されていません。まだ無い機能を、画面だけで使えるように見せることはしません。');
  // ---- tools: where the Task server can reach, the fixed pipeline, generated tools
  VIEWS.tools = () => {
    const tab = ['reach', 'graph', 'pipeline', 'generated'].includes(S.route.query.get('t')) ? S.route.query.get('t') : 'pipeline';
    if (tab === 'generated') {
      const upd = toolsRoadmap();
      const head = MAIN.querySelector('.scroll');
      if (head) head.prepend(toolsTabs(tab));
      return upd;
    }
    setTitle('ツール');
    const f = frame([{ label: 'ツール', icon: 'tools' }], [freshEl()]);
    const col = h('div', { class: 'col tools-col' }, toolsTabs(tab));
    const body = h('div', { class: 'tools-body' });
    col.append(body);
    f.scroll.append(col);
    let sel = null;
    const pick = combobox({ ariaLabel: '点灯するTask', placeholder: 'Taskを選ぶ', cls: 'cbx-task', listLabel: 'Task', value: '', labelled: true,
      options: () => [{ label: 'Task', items: (S.tasks || []).map(t => ({ value: t.task_id, label: t.request.intent, hint: stateOf(t).label, avatar: [...t.request.service][0].toUpperCase() })) }],
      onChange: v => { if ((S.tasks || []).some(t => t.task_id === v)) { sel = v; current(); } } });
    return () => {
      fillBanners(f.banners);
      if (!sel && S.tasks && S.tasks.length) { const t = S.tasks.find(x => ['running', 'queued'].includes(groupOf(x))) || S.tasks[0]; sel = t.task_id; pick.cbx.set(t.task_id); }
      if (sel) peekTask(sel);
      const d = sel ? S.peek.get(sel) : null;
      const t = sel ? (S.tasks || []).find(x => x.task_id === sel) : null;
      fill(body, JSON.stringify([tab, sel, d && d.sequence, S.ctx && S.ctx.capabilities, S.ui.reachSel, S.ui.reachQ, tab === 'graph' ? (S.tasks || []).reduce((a, t) => a + t.sequence, 0) : 0]), () => tab === 'pipeline' ? [
        h('div', { class: 'wf-bar' }, h('span', { class: 'wf-bar-t' }, icon('trace', 14), h('b', { text: 'Taskの工程' }), h('small', { text: '固定の' + STEPS.length + '工程と反映・編集はできません' })), h('span', { class: 'grow' }), h('span', { class: 'muted wf-pick-l', text: '点灯' }), pick),
        pipelineCanvas(d),
        h('p', { class: 'wf-note' }, icon('info', 13), t ? '「' + t.request.intent + '」の記録で点灯しています。工程の順序と内容はruntimeが固定しており、この画面から追加・並べ替えはできません。' : 'Taskを選ぶと、その記録で各工程を点灯します。')]
        : tab === 'graph' ? agentGraph() : reachList());
    };
  };
  function toolsTabs(cur) {
    return segmented({ label: 'ツールの表示', variant: 'underline', size: 'md', tabs: true, value: cur, cls: 'tools-tabs',
      options: [{ id: 'reach', label: '接続先' }, { id: 'graph', label: 'つながり' }, { id: 'pipeline', label: '工程' }, { id: 'generated', label: '生成ツール', badge: '未接続' }],
      onChange: id => go('#/tools?t=' + id) });
  }
  // The fixed pipeline as a read-only canvas: phase columns, a node per step,
  // curves lit by the selected Task's record.
  function pipelineCanvas(d) {
    const st = d ? new Map(analyze(d).map(x => [x.id, x])) : null;
    const KIND = { git: ['git', 'git'], snapshot: ['box', 'snapshot'], verifier: ['flask', '検証'] };
    const LBL = { done: '完了', running: '実行中', fail: '失敗', warn: '要確認', stopped: '停止', pending: '未実行' };
    const cols = PHASES.map((p, pi) => h('div', { class: 'wf-col', style: { '--i': String(pi) } },
      h('div', { class: 'wf-col-head' }, h('span', { class: 'wf-type', text: String(pi + 1).padStart(2, '0') }), h('b', { text: p.label })),
      p.steps.map(id => {
        // A phase also names steps that are not in the fixed list: the
        // branch reflection after approval, and names older records used.
        const s = STEPS.find(x => x.id === id) || (REFLECT_LABELS[id] ? { id, label: REFLECT_LABELS[id], kind: 'git' } : null);
        if (!s) return null;
        const r = st && st.get(id), status = r ? r.status : 'idle';
        const ms = r && r.receipt && Number.isFinite(r.receipt.elapsed_ms) ? ' · ' + fmtMs(r.receipt.elapsed_ms) : '';
        return h('div', { class: 'wf-node', data: { id, status }, title: p.detail },
          h('span', { class: 'wf-node-ico' }, status === 'running' ? spinner(12) : icon(KIND[s.kind][0], 13)),
          h('span', { class: 'wf-node-t' }, h('b', { text: s.label }), h('small', { text: KIND[s.kind][1] + ms })),
          status !== 'idle' ? h('span', { class: 'wf-node-st ' + status, text: LBL[status] }) : null);
      })));
    const svg = document.createElementNS(SVG, 'svg');
    svg.setAttribute('class', 'wf-links');
    svg.setAttribute('aria-hidden', 'true');
    const canvas = h('div', { class: 'wf-canvas', role: 'img', 'aria-label': 'Taskの固定工程（' + STEPS.length + '工程）' }, svg, h('div', { class: 'wf-cols' }, cols));
    const draw = () => {
      const base = canvas.getBoundingClientRect();
      if (!base.width) return;
      svg.setAttribute('viewBox', `0 0 ${base.width} ${base.height}`);
      svg.setAttribute('width', base.width); svg.setAttribute('height', base.height);
      const nodes = STEPS.map(x => canvas.querySelector(`.wf-node[data-id="${x.id}"]`));
      const paths = [];
      for (let i = 0; i + 1 < nodes.length; i++) {
        const a = nodes[i].getBoundingClientRect(), b2 = nodes[i + 1].getBoundingClientRect();
        let dpath;
        if (Math.abs(a.left - b2.left) < 4) { const x = a.left - base.left + 14; dpath = `M${x} ${a.bottom - base.top} L${x} ${b2.top - base.top}`; }
        else { const x1 = a.right - base.left, y1 = a.top - base.top + a.height / 2, x2 = b2.left - base.left, y2 = b2.top - base.top + b2.height / 2, mx = (x1 + x2) / 2; dpath = `M${x1} ${y1} C${mx} ${y1} ${mx} ${y2} ${x2} ${y2}`; }
        const ra = st && st.get(STEPS[i].id), rb = st && st.get(STEPS[i + 1].id);
        const cls = !st ? '' : rb && rb.status === 'running' ? 'run' : ra && ra.status === 'done' && rb && rb.status !== 'pending' ? 'lit' : (rb && ['fail', 'warn'].includes(rb.status)) ? 'bad' : '';
        const p = document.createElementNS(SVG, 'path');
        p.setAttribute('d', dpath); p.setAttribute('pathLength', '1'); p.setAttribute('class', 'wf-link ' + cls);
        p.style.setProperty('animation-delay', (i * 40) + 'ms');
        paths.push(p);
      }
      svg.replaceChildren(...paths);
    };
    afterRender(draw);
    watchSize(canvas, () => draw());
    // One column per phase; on a narrow screen the canvas scrolls sideways
    // inside its wrapper, so the links keep matching the nodes.
    canvas.style.setProperty('--n', String(cols.length));
    return h('div', { class: 'wf-scroll' }, canvas);
  }
  // Where the Task server can reach; filled in from the capability record only.
  function reachList() { return S.ctx ? reachPicker() : skeleton(4); }
  function reachItems() {
    const c = (S.ctx && S.ctx.capabilities) || {};
    const dom = (c.execution_domains || []).map(d => d.id).join(', ');
    return [
      { id: 'runtime', name: 'Task runtime', cat: '受付・実行・記録', icon: 'tasks', ok: !!c.task_runtime_available, desc: '依頼を永続Taskとして受け付け、固定の工程を実行してevent logに記録します。', feats: ['同じrequest IDの再送は同じTaskへ戻る', 'UI専用のTask状態は持たない'] },
      { id: 'store', name: '永続store', cat: 'Taskの記録', icon: 'storage', ok: !!c.task_store_available, desc: 'Taskのeventとartifactを保存します。画面は読み取るだけです。', feats: ['artifactはsha256で照合', 'browserには保存しない'] },
      { id: 'sandbox', name: dom || '実行場所', cat: '隔離コピーでの実行', icon: 'host', ok: !!dom, desc: '指定commitから私有snapshotを作り、そこでpatchと検証を実行します。汎用Rust/Cargo実行ではありません。', feats: ['原本repositoryは変更しない', 'network・secretなし'] },
      { id: 'python', name: '検証Python', cat: '検証スクリプト', icon: 'flask', ok: !!(S.ctx && (S.ctx.verification_programs || []).length), desc: 'serverが許可したPython実行環境で、修正前後に同じ検証を実行します。', feats: ((S.ctx && S.ctx.verification_programs) || []).slice(0, 3) },
      ...capRows().filter(r => !['runtime', 'sandbox'].includes(r.id)).map(r => ({ id: r.id, name: r.name, cat: capLabel(r), icon: CAP_ICON[r.id] || 'info', ok: r.state !== 'unavailable', desc: r.text, feats: r.state === 'limited' ? ['範囲: ' + r.label] : [] })),
    ];
  }
  // The workbench and what it reaches as a living network. A pulse runs along a
  // link when this tab observes new records; dashed links are not connected.
  let GRAPH_SEQ = null;
  function agentGraph() {
    const items = reachItems();
    const W = 760, Hh = 330, cx = 380, cy = 165;
    const seq = (S.tasks || []).reduce((a, t) => a + t.sequence, 0);
    const pulse = GRAPH_SEQ != null && seq !== GRAPH_SEQ;
    GRAPH_SEQ = seq;
    const pos = { you: [90, 165], runtime: [250, 70], store: [250, 260], sandbox: [520, 60], python: [640, 140], agent: [520, 270], approval: [640, 300], publish: [700, 225], guest: [380, 305], broker: [110, 300], events: [110, 40] };
    const nodes = [{ id: 'you', name: 'あなた', sub: 'このbrowser', icon: 'key', ok: true }].concat(items.map(x => ({ id: x.id, name: x.name, sub: x.cat, icon: x.icon, ok: x.ok })));
    const svg = document.createElementNS(SVG, 'svg'); svg.setAttribute('viewBox', `0 0 ${W} ${Hh}`); svg.setAttribute('class', 'agc-svg');
    const link = (a, b, ok, busy) => { const [x1, y1] = a, [x2, y2] = b, mx = (x1 + x2) / 2; const d = `M${x1} ${y1} C${mx} ${y1} ${mx} ${y2} ${x2} ${y2}`; const p = document.createElementNS(SVG, 'path'); p.setAttribute('d', d); p.setAttribute('class', 'agc-link' + (ok ? '' : ' off') + (busy ? ' busy' : '')); svg.append(p); if (ok && pulse) { const c = document.createElementNS(SVG, 'circle'); c.setAttribute('r', 3); c.setAttribute('class', 'agc-pulse'); c.style.setProperty('offset-path', `path("${d}")`); svg.append(c); } };
    link(pos.you, [cx, cy], true, true);
    for (const n of nodes.slice(1)) link([cx, cy], pos[n.id] || [cx, cy], n.ok, n.ok && n.id === 'runtime');
    const running = (S.tasks || []).some(t => groupOf(t) === 'running'), need = (S.tasks || []).some(t => ['review', 'attention'].includes(groupOf(t)));
    const nodeEl = (n, [x, y]) => h('div', { class: 'agc-node' + (n.ok ? '' : ' off'), style: { left: (x / W * 100) + '%', top: (y / Hh * 100) + '%' }, title: n.sub }, h('span', { class: 'agc-tile' }, icon(n.icon, 15)), h('span', { class: 'agc-name', text: n.name }));
    return h('section', { class: 'agc', 'aria-label': 'つながり' },
      h('div', { class: 'agc-head' }, icon('hub', 15, 'agc-mark'), h('b', { text: 'つながり' }), h('span', { class: 'grow' }), h('span', { class: 'agc-stat', text: items.filter(x => x.ok).length + ' 接続 · ' + items.filter(x => !x.ok).length + ' 未接続 · 記録 ' + seq })),
      h('div', { class: 'agc-stage' }, svg,
        h('div', { class: 'agc-node center' + (running ? ' busy' : '') + (need ? ' needs' : ''), style: { left: (cx / W * 100) + '%', top: (cy / Hh * 100) + '%' } }, h('span', { class: 'agc-tile is-app', text: 'K' }), h('span', { class: 'agc-name', text: 'Task server' }), h('span', { class: 'agc-sub', text: need ? '判断待ちあり' : running ? '実行中' : '待機' })),
        nodes.map(n => nodeEl(n, pos[n.id] || [cx, cy]))),
      h('div', { class: 'agc-legend' }, h('span', null, h('i', { class: 'lg call' }), '接続'), h('span', null, h('i', { class: 'lg off' }), '未接続'), h('span', null, h('i', { class: 'lg need' }), '判断待ち'), h('span', { class: 'grow' }), h('span', { text: '光の点はこのタブが新しい記録を観測した合図です' })));
  }
  // Where the Task server reaches: a list with search beside the chosen entry.
  function reachPicker() {
    const items = reachItems();
    const q = (S.ui.reachQ || '').trim().toLowerCase();
    const shown = items.filter(x => !q || (x.name + ' ' + x.cat).toLowerCase().includes(q));
    if (!shown.some(x => x.id === S.ui.reachSel)) S.ui.reachSel = shown[0] ? shown[0].id : null;
    const sel = items.find(x => x.id === S.ui.reachSel);
    const pillEl = h('span', { class: 'ipc-pill', 'aria-hidden': 'true' });
    const rowEls = [];
    const groupsOut = [];
    for (const [label, ok] of [['接続済み', true], ['未接続', false]]) {
      const g = shown.filter(x => x.ok === ok);
      if (!g.length) continue;
      groupsOut.push(h('div', { class: 'ipc-group', text: label }));
      for (const x of g) {
        const row = h('button', { type: 'button', class: 'ipc-item', role: 'option', 'aria-selected': x.id === S.ui.reachSel ? 'true' : 'false', on: { click: () => { S.ui.reachSel = x.id; current(); } } },
          h('span', { class: 'ipc-logo' + (x.ok ? ' on' : '') }, icon(x.icon, 14)), h('span', { class: 'ipc-name' }, h('b', { text: x.name }), h('small', { text: x.cat })));
        rowEls.push([x.id, row]);
        groupsOut.push(row);
      }
    }
    const list = h('div', { class: 'ipc-list', role: 'listbox', 'aria-label': '接続先' }, pillEl, groupsOut.length ? groupsOut : h('div', { class: 'ipc-empty' }, '「', h('b', { text: S.ui.reachQ }), '」に一致する接続先はありません'));
    afterRender(() => { const r = rowEls.find(([id]) => id === S.ui.reachSel); if (!r) { pillEl.style.setProperty('opacity', '0'); return; } pillEl.style.setProperty('transform', 'translateY(' + r[1].offsetTop + 'px)'); pillEl.style.setProperty('opacity', '1'); });
    const input = h('input', { class: 'ipc-input', type: 'text', placeholder: '接続先を検索', 'aria-label': '接続先を検索', value: S.ui.reachQ || '', on: { input: e => { S.ui.reachQ = e.target.value; current(); requestAnimationFrame(() => { const i = document.querySelector('.ipc-input'); if (i) { i.focus(); i.setSelectionRange(i.value.length, i.value.length); } }); } } });
    input.addEventListener('keydown', e => { if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return; e.preventDefault(); const i = shown.findIndex(x => x.id === S.ui.reachSel); const n = shown[Math.max(0, Math.min(shown.length - 1, i + (e.key === 'ArrowDown' ? 1 : -1)))]; if (n) { S.ui.reachSel = n.id; current(); requestAnimationFrame(() => { const el = document.querySelector('.ipc-input'); if (el) el.focus(); }); } });
    const info = sel ? h('div', { class: 'ipc-info' },
      h('div', { class: 'ipc-art' }, h('span', { class: 'ipc-rings' }, h('i'), h('i'), h('i')), h('span', { class: 'ipc-tile is-app', text: 'K' }), h('span', { class: 'ipc-link' + (sel.ok ? ' on' : '') }, icon(sel.ok ? 'refresh' : 'x', 16)), h('span', { class: 'ipc-tile' + (sel.ok ? ' on' : '') }, icon(sel.icon, 20))),
      h('div', { class: 'ipc-body' },
        h('div', { class: 'ipc-title-row' }, h('div', null, h('h3', { class: 'ipc-title', text: 'Kagiroi + ' + sel.name }), h('div', { class: 'ipc-domain' }, h('span', { text: sel.cat }), h('span', { class: 'ipc-state' + (sel.ok ? ' ok' : ''), text: sel.ok ? '接続済み' : '未接続' }))),
          h('span', { class: 'ipc-switch' + (sel.ok ? ' on' : ''), role: 'switch', 'aria-checked': sel.ok ? 'true' : 'false', 'aria-disabled': 'true', title: '接続はserverの能力で決まり、この画面からは変えられません' }, h('i'))),
        h('p', { class: 'ipc-desc', text: sel.desc }),
        sel.feats.length ? h('ul', { class: 'ipc-feats' }, sel.feats.map(f => h('li', null, icon('check', 14), h('span', { text: f })))) : null,
        h('div', { class: 'ipc-more' }, h('span', { class: 'grow' }), h('a', { class: 'ipc-explore', href: '#/settings?s=caps' }, '能力表で確認', icon('chevR', 14))))) : h('div', { class: 'ipc-info' });
    const okN = items.filter(x => x.ok).length;
    return h('div', { class: 'ipc' },
      h('div', { class: 'ipc-top' }, h('span', { class: 'ipc-crumb', text: '接続先' }), icon('search', 15, 'ipc-search'), input, h('span', { class: 'ipc-kbd', text: '↑↓' })),
      h('div', { class: 'ipc-main' }, list, info),
      h('div', { class: 'ipc-foot' }, h('span', { class: 'ipc-dot' }), okN + ' / ' + items.length + ' 接続済み', h('span', { class: 'grow' }), h('span', { text: '接続はserverの能力表で決まります' })));
  }

  // ---- settings (S19, partial)
  // ---- settings: a section list beside one section at a time, rows of label +
  // explanation + control.
  const SET_SECTIONS = [
    { group: '個人', id: 'display', label: '表示', icon: 'sun' },
    { group: '個人', id: 'user', label: '利用者', icon: 'key' },
    { group: '個人', id: 'notify', label: '通知', icon: 'inbox', off: true },
    { group: '個人', id: 'privacy', label: '保存するもの', icon: 'lock' },
    { group: 'このserver', id: 'setup', label: '準備状況', icon: 'check' },
    { group: 'このserver', id: 'server', label: '接続', icon: 'host' },
    { group: 'このserver', id: 'runner', label: 'agent runner', icon: 'spark' },
    { group: 'このserver', id: 'policy', label: '権限', icon: 'shield' },
    { group: 'このserver', id: 'presence', label: '本人確認', icon: 'key' },
    { group: 'このserver', id: 'desktop', label: 'Kagiroiの画面', icon: 'guest' },
    { group: 'このserver', id: 'safety', label: '安全', icon: 'lock' },
    { group: 'このserver', id: 'caps', label: '能力表', icon: 'hash' },
  ];
  const setRow = (title, sub, ctl, cls) => h('div', { class: 'set-row' + (cls ? ' ' + cls : '') }, h('div', { class: 't' }, h('b', { text: title }), sub ? h('small', { text: sub }) : null), ctl || null);
  const offPill = () => h('span', { class: 'set-off' }, h('span', { class: 'pill', text: '未接続' }));
  VIEWS.settings = () => {
    setTitle('設定');
    const f = frame([{ label: '設定', icon: 'settings' }], [freshEl()]);
    let cur = SET_SECTIONS.some(x => x.id === S.route.query.get('s')) ? S.route.query.get('s') : 'display';
    const hl = h('span', { class: 'setnav-hl', 'aria-hidden': 'true' });
    const links = new Map();
    const nav = h('nav', { class: 'setnav', 'aria-label': '設定の項目' }, hl);
    let group = null;
    for (const sec of SET_SECTIONS) {
      if (sec.group !== group) { group = sec.group; nav.append(h('div', { class: 'setnav-group', text: group })); }
      const a = h('a', { class: 'setnav-item', href: '#/settings?s=' + sec.id, on: { click: e => { e.preventDefault(); show(sec.id); } } }, icon(sec.icon, 14), h('span', { text: sec.label }), sec.off ? h('span', { class: 'setnav-off', text: '未接続' }) : null);
      links.set(sec.id, a);
      nav.append(a);
    }
    const panel = h('div', { class: 'set-panel' });
    const wrap = h('div', { class: 'set-wrap' }, nav, h('div', { class: 'set-scroll' }, panel));
    f.scroll.append(wrap);
    f.scroll.classList.add('set-host');
    function placeHl(instant) {
      const a = links.get(cur);
      if (!a || !a.offsetHeight) return;
      if (instant) hl.classList.add('instant');
      hl.style.setProperty('transform', 'translateY(' + a.offsetTop + 'px)');
      hl.style.setProperty('height', a.offsetHeight + 'px');
      hl.style.setProperty('opacity', '1');
      if (instant) requestAnimationFrame(() => requestAnimationFrame(() => hl.classList.remove('instant')));
    }
    function show(id) {
      if (id === cur) return;
      cur = id;
      history.replaceState(null, '', '#/settings?s=' + id);
      S.route.query = new URLSearchParams('s=' + id);
      paintNav();
      crossfade(panel, () => { panel._k = null; current(); });
    }
    function paintNav() { for (const [id, a] of links) { if (id === cur) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current'); } placeHl(); }
    paintNav();
    requestAnimationFrame(() => placeHl(true));
    const SECTION = {
      display: () => {
        const themeSeg = segmented({ label: 'テーマ', size: 'sm', value: S.prefs.theme, options: [{ id: 'system', label: 'システム', icon: 'auto' }, { id: 'light', label: 'ライト', icon: 'sun' }, { id: 'dark', label: 'ダーク', icon: 'moon' }], onChange: id => setTheme(id) });
        const frameSeg = segmented({ label: '枠の形', size: 'sm', value: S.prefs.frame, options: [{ id: 'inset', label: '浮かせる', icon: 'panelR' }, { id: 'flat', label: '平ら', icon: 'board' }], onChange: id => { S.prefs.frame = id; savePrefs(); APP.classList.toggle('flat', id === 'flat'); } });
        const motionSeg = segmented({ label: '動き', size: 'sm', value: S.prefs.motion || 'system', options: [{ id: 'system', label: 'システム' }, { id: 'reduce', label: '減らす' }], onChange: id => { S.prefs.motion = id; savePrefs(); document.documentElement.classList.toggle('reduce-motion', id === 'reduce'); } });
        return [secHead('表示', 'このタブの間だけ保持します。秘密情報はbrowserへ保存しません。'), h('div', { class: 'card' },
          setRow('テーマ', 'ライト・ダーク・OSに合わせる', themeSeg),
          setRow('枠の形', '作業領域を浮かせるか、細い線で区切った平らな枠にするか', frameSeg),
          setRow('動き', '画面の切り替えや数値の変化の動きを減らします', motionSeg),
          setRow('Kagiroiの画面', '右側のドックの幅', segmented({ label: 'ドックの幅', size: 'sm', value: S.prefs.dock === 'wide' ? 'wide' : 'normal', options: [{ id: 'normal', label: '標準' }, { id: 'wide', label: '広い' }], onChange: id => { S.prefs.dock = id; savePrefs(); APP.classList.toggle('dock-wide', id === 'wide'); } })),
          setRow('言語', '日本語のみ', h('span', { class: 'pill', text: '日本語' })))];
      },
      user: () => [secHead('利用者', 'このserverはloopbackからの単独利用です。'), h('div', { class: 'card' },
        setRow('利用の形', '同じ端末のbrowserからだけ接続できます。認証済みの遠隔利用・公開デモは別profileで、まだ提供していません。', h('span', { class: 'pill', text: 'loopback' })),
        setRow('許可と承認', 'この画面はloopbackからだけ開けます。参加・書き込み・外部AIの変更の反映は、パスキーで決められます。', h('span', { class: 'pill', text: footText() })),
        setRow('メンバー', '1人のローカル利用者のみです。メンバーや役割の管理はありません。', h('span', { class: 'pill', text: '対象外' })))],
      notify: () => [secHead('通知', '質問・承認待ち・失敗・lease期限を1か所に集める機能は未接続です。'), h('div', { class: 'card' },
        setRow('画面内の通知', 'この画面が開いている間に観測した変化だけをtoastで表示します。', h('span', { class: 'pill green', text: '利用中' })),
        setRow('判断待ちの集約', '承認待ち・質問・失敗をinboxへ集約して知らせます。', offPill()),
        setRow('lease期限', 'broker leaseの期限切れが近いことを知らせます。', offPill()),
        setRow('外部への通知', 'メール・チャットなど外部への送信はしません。', h('span', { class: 'pill', text: '対象外' })))],
      privacy: () => {
        // A request whose acceptance is unknown is not a display setting: it is kept until it is settled.
        const keys = (() => { try { return Object.keys(sessionStorage).filter(k => k.startsWith('kagiroi.') && k !== NL_PENDING_KEY); } catch (_) { return []; } })();
        return [secHead('保存するもの', 'この画面がbrowserに残すものと、残さないもの。'), h('div', { class: 'card' },
          setRow('このタブの表示設定', keys.length ? keys.join(', ') + '（sessionStorage・タブを閉じると消えます）' : 'まだ保存していません', btn('消去', { size: 'sm', icon: 'x', on: () => { try { for (const k of keys) sessionStorage.removeItem(k); } catch (_) { /* unavailable */ } S.ui.nlDraft = ''; S.ui.nlScope = null; nlKept.draft = true; nlKept.scope = true; toast('このタブの表示設定と書きかけの依頼を消去しました'); panel._k = null; current(); } })),
          setRow('Taskの記録', 'serverのTask storeにあります。この画面は読み取って表示するだけで、browserには保存しません。', h('span', { class: 'pill', text: '保存しない' })),
          setRow('秘密情報', 'token・鍵・認証情報はbrowserに保存せず、画面にも渡しません。', h('span', { class: 'pill', text: '保存しない' })),
          setRow('外部への送信', '解析・広告・学習のための送信はしません。', h('span', { class: 'pill', text: 'しない' })))];
      },
      setup: () => [secHead('準備状況', 'このserverが返した能力から、いまできることと未接続の項目をまとめています。'), readinessCard()],
      server: () => {
        const progs = S.ctx ? (S.ctx.verification_programs || []) : [];
        const dom = S.ctx ? ((S.ctx.capabilities || {}).execution_domains || []) : [];
        const fieldRow = (label, value, hint, ic) => h('div', { class: 'isc-row' }, h('div', { class: 'isc-label', text: label }), h('div', { class: 'isc-field' }, h('span', { class: 'isc-value mono', text: value }), icon(ic || 'lock', 14, 'isc-ficon')), hint ? h('p', { class: 'isc-hint', text: hint }) : null);
        return [secHead('接続', 'このserverの固定された接続先。画面から変更はできません。'),
          h('section', { class: 'isc', 'aria-label': 'Task server' },
            h('div', { class: 'isc-head' }, h('span', { class: 'isc-logo', text: 'K' }), h('div', { class: 'isc-title' }, h('b', null, 'Task server', h('span', { class: 'isc-count num', text: String((S.tasks || []).length) })), h('small', { text: (S.conn.ok ? '接続中 · ' : S.conn.ok === false ? '接続を確認できません · ' : '確認中 · ') + location.host })),
              h('span', { class: 'isc-switch' + (S.conn.ok ? ' on' : ''), role: 'switch', 'aria-checked': S.conn.ok ? 'true' : 'false', 'aria-disabled': 'true', title: '接続先は起動時に固定されています' }, h('i'))),
            fieldRow('repository', S.ctx ? S.ctx.repository : '取得中…', 'serverの起動時に固定されたrepositoryです。別のrepositoryは扱えません。'),
            fieldRow('Python実行環境', progs.length ? progs[0] + (progs.length > 1 ? '  ほか ' + (progs.length - 1) + ' 件' : '') : '取得中…', progs.length > 1 ? progs.slice(1).join(' · ') : null, 'flask'),
            fieldRow('実行場所', dom.map(d => d.id).join(', ') || '取得中…', dom.map(d => d.availability).join(', ') || null, 'host'),
            fieldRow('更新方式', 'polling（表示中のタブは0.5秒ごと）', 'Task一覧のsequenceが変わったときだけ詳細を再取得します。表示していないタブは問い合わせません。', 'refresh'),
            h('div', { class: 'isc-save' }, h('span', { text: '変更できる項目はありません' }), h('span', { class: 'grow' }), h('button', { type: 'button', class: 'isc-btn', disabled: true }, '破棄'), h('button', { type: 'button', class: 'isc-btn primary', disabled: true }, '保存')))];
      },
      runner: () => {
        // Read only: every adapter the server lists, the models each one's
        // installed program offers and its default all come from /context;
        // none of them is set here.
        const cards = adapters().map(a => {
          const adapter = a.status, models = a.models;
          const list = models.available ? h('div', { class: 'set-models' }, (models.models || []).map(m => h('div', { class: 'set-model' }, h('b', { class: 'mono', text: m.id }), h('span', { class: 'muted', text: (m.efforts || []).map(e => e.effort).join(' · ') })))) : null;
          const first = models.initial_choice;
          return h('div', { class: 'card' },
            setRow('coding-agent adapter', adapter.available ? a.product + ' ' + (adapter.cli_version || 'unknown') + (adapter.auth_method_required === 'api_key' ? '（このMacにインストール済み、serverの起動時に指定したAPIキーで使います。claude.aiのログインと別providerへの切替は使いません）' : '（このMacにインストール済み、ログインは' + a.product + '自身が扱います）') : '利用できません: ' + (adapter.reason || '未取得'), adapter.available ? h('span', { class: 'pill', text: '接続済み' }) : offPill()),
            adapter.available && adapter.sidecar_id ? setRow('固定の構成', 'sidecar ' + adapter.sidecar_id + ' · SDK ' + (adapter.sdk_version || '?') + ' · Node ' + (adapter.node_version || '?') + '。実行のたびに、配置した内容と固定した版を照合します。', h('span', { class: 'pill', text: '読み取り専用' })) : null,
            setRow('モデルの一覧', models.available ? a.product + 'が' + (adapter.auth_method_required === 'api_key' ? '返した' : 'サインイン中のアカウントに示す') + '一覧です。この画面から足したり外したりはできません。' : '取得できません: ' + (models.reason || '未取得') + '。取得できるまで' + a.name + 'での自然文の依頼は受け付けません。', models.available ? h('span', { class: 'pill', text: (models.models || []).length + ' モデル' }) : offPill()),
            list,
            setRow('既定', models.default ? a.product + 'の既定: ' + models.default.id + ' · ' + models.default.reasoning_effort + '。既定のまま送ると、その時点の既定を依頼に固定します。'
              : first ? a.product + 'は既定の思考量を示しません（' + (models.default_reason || '未取得') + '）。作成画面は ' + first.id + ' · ' + first.reasoning_effort + ' から始まり、選んだ内容を依頼に固定します。'
              : a.product + 'が既定を示していません（' + (models.default_reason || '未取得') + '）。作成画面でモデルを選んでください。', h('span', { class: 'pill', text: '読み取り専用' })),
            setRow('Taskで使えない思考量', (models.excluded_efforts || []).map(x => x.effort + '（' + x.reason + '）').join(' · ') || 'なし', null));
        });
        return [secHead('agent runner', '自然文から計画・変更・検証するcoding-agentの接続先。agent・モデル・思考量は依頼ごとに作成画面で選び、送信時に固定します。'), ...cards];
      },
      policy: () => [secHead('権限', 'Taskが単独で行えること。方針は固定で、この画面から広げることはできません。'), policyCard()],
      presence: () => [secHead('本人確認', '承認などの所有者の操作を、パスキー（このMacのTouch ID・パスワード、またはiPhoneなどの別の端末）で確かめます。確認は操作の値ごとに一回限りです。'), presenceCard()],
      desktop: () => { TaskApi.context().then(c => { const was = S.rawCtx && S.rawCtx.desktop_view_last_read_unix_ms; setCtx(c); if (c.desktop_view_last_read_unix_ms !== was && cur === 'desktop') { panel._k = null; update(); } }, () => { /* shown as it was */ }); return [secHead('Kagiroiの画面', 'デスクトップ（Dawn）に渡す、外部AIの表示用の写し。'), desktopCard()]; },
      safety: () => [secHead('安全', 'この画面とserverの境界。'), h('div', { class: 'card' },
        setRow('接続元', 'loopback（127.0.0.1、またはその別名のlocalhost）からの接続だけを受け付けます。パスキーの確認はlocalhostのページでだけ動きます。', h('span', { class: 'pill', text: 'loopback' })),
        setRow('読み込むもの', '同じoriginのscriptとstyleだけを読み込みます（CSP）。外部のfont・画像・scriptは使いません。', h('span', { class: 'pill', text: "'self'" })),
        setRow('秘密情報', 'tokenはbrowserへ渡しません。RemoteOpsのtokenはserver側のmode 0600のfileだけで扱います。', h('span', { class: 'pill', text: '渡さない' })),
        setRow('証跡の扱い', '画面表示・screenshot・この画面の観測は、acceptanceやreleaseの証跡になりません。', h('span', { class: 'pill', text: '証跡外' })))],
      caps: () => S.ctx ? [secHead('能力表', 'serverが返した能力です。未対応の項目には理由を表示します。'), h('div', { class: 'block-body', style: { 'border-radius': '12px' } }, capabilityGrid()),
        h('p', { style: { margin: '10px 0 0' } }, issuesLink()),
        (() => { const d = trackDetails(h('details', { class: 'tool', style: { 'margin-top': '10px' } }), 'settings:raw', false); d.append(h('summary', null, h('span', { class: 'tool-ico' }, icon('hash', 12)), h('span', { class: 'tool-name', text: 'GET /context' }), h('span', { class: 'tool-desc', text: 'serverが返した能力表の原本' }), icon('chevD', 14, 'chev')), h('div', { class: 'tool-body' }, jsonView(S.ctx.capabilities))); return d; })()] : skeleton(4),
    };
    function secHead(title, sub) { return h('div', { class: 'set-head' }, h('h1', { text: title }), h('p', { text: sub })); }
    return () => {
      fillBanners(f.banners);
      fill(panel, JSON.stringify([cur, S.ctx && S.ctx.repository, S.ctx && S.ctx.capabilities, S.conn.ok, S.prefs.theme]), () => SECTION[cur]());
    };
  };
  // Fixed policy, shown in the shape of a three-stop autonomy dial. The stop
  // cannot be moved from here: preference is not permission.
  function policyCard() {
    const rows = [
      { auto: true, icon: 'git', title: '原本repositoryを読む', note: '指定commitの内容' },
      { auto: true, icon: 'box', title: '隔離コピーを作る', note: '私有snapshot（host-sandbox）' },
      { auto: true, icon: 'diff', title: '隔離コピーへpatchを適用', note: '許可したファイルだけ' },
      { auto: true, icon: 'flask', title: '隔離環境で検証を実行', note: 'network・認証情報なし' },
      { auto: false, icon: 'branch', title: '新しいbranchを作成', note: capOk('approval') ? '人の承認ごとに1回（4項目を照合）' : '承認を受け付けません', risk: '原本repositoryへの作用' },
      { auto: false, icon: 'globe', title: 'networkに接続', note: '遮断', risk: '外部への作用' },
      { auto: false, icon: 'pr', title: 'push・PRを公開', note: capOk('publish') ? '承認が必要' : '未接続', risk: '外部への作用' },
    ];
    return h('div', { class: 'card policy' },
      h('div', { class: 'policy-dial', role: 'radiogroup', 'aria-label': '自律の段階（固定）' }, [['ask', '常に確認'], ['risky', '危険なときだけ確認'], ['auto', 'すべて自動']].map(([id, label]) =>
        h('button', { type: 'button', role: 'radio', 'aria-checked': id === 'risky' ? 'true' : 'false', disabled: true, class: 'policy-stop', title: '方針は固定です' }, label))),
      h('div', { class: 'policy-group' }, h('div', { class: 'policy-label' }, '単独で行う', h('span', { class: 'n', text: String(rows.filter(r => r.auto).length) })),
        rows.filter(r => r.auto).map(r => h('div', { class: 'policy-row' }, icon(r.icon, 14), h('span', { class: 't', text: r.title }), h('small', { text: r.note })))),
      h('div', { class: 'policy-group' }, h('div', { class: 'policy-label' }, '行わない・人の承認が必要', h('span', { class: 'n', text: String(rows.filter(r => !r.auto).length) })),
        rows.filter(r => !r.auto).map(r => h('div', { class: 'policy-row' }, icon(r.icon, 14), h('span', { class: 't', text: r.title }), r.risk ? h('span', { class: 'policy-risk', text: r.risk }) : null, h('small', { text: r.note }), icon('lock', 13, 'policy-lock')))));
  }

  VIEWS.screen = () => {
    setTitle('Kagiroiの画面');
    MAIN.replaceChildren(h('div', { class: 'screen-page' }, screenViewer(true)));
    return () => { };
  };
  VIEWS.notfound = () => {
    setTitle('Kagiroi');
    const f = frame([{ label: '見つかりません', icon: 'info' }]);
    f.scroll.append(emptyState({ ico: 'search', title: 'この画面はありません', text: 'リンクが古いか、まだ実装されていない画面です。', acts: [btn('概要へ', { href: '#/overview' })] }));
    return () => { fillBanners(f.banners); };
  };

  // ------------------------------------------------------------------ router
  const ASIDE_ROUTES = new Set(['overview', 'task']);
  // Files that more than one Task under review changes: a row per file, a
  // column per Task.
  function conflictRadar() {
    const list = (S.tasks || []).filter(t => ['review', 'attention'].includes(groupOf(t))).slice(0, 4);
    const cols = list.map(t => ({ t, files: Array.isArray(t.changed_paths) ? t.changed_paths : null }));
    const loaded = cols.every(c => c.files);
    const files = new Map();
    for (const c of cols) for (const f of c.files || []) files.set(f, (files.get(f) || 0) + 1);
    const rows = [...files.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])).slice(0, 8);
    const clash = rows.filter(r => r[1] > 1).length;
    return h('section', { class: 'crc', 'aria-label': '同じファイルの変更' },
      h('div', { class: 'crc-head' }, icon('globe', 15, 'crc-icon'), h('b', { text: '同じファイルの変更' }), h('span', { class: 'grow' }), h('span', { class: 'crc-state' + (clash ? ' warn' : ''), text: !loaded ? '確認中' : clash ? '重なり ' + clash : '重なりなし' })),
      h('div', { class: 'crc-grid', style: { '--n': String(cols.length) } },
        h('div', { class: 'crc-row head' }, h('span', { class: 'crc-legend' }, h('i', { class: 'sw edit' }), '変更', h('i', { class: 'sw clash' }), '重なり'), cols.map(c => h('span', { class: 'crc-agent', title: c.t.request.intent }, avatar(c.t.request.service), h('span', { text: c.t.request.service })))),
        rows.length ? rows.map(([f, n], i) => {
          const parts = f.split('/'), name = parts.pop();
          return h('div', { class: 'crc-row' + (n > 1 ? ' clash' : ''), data: i % 2 ? { alt: '' } : {}, title: f },
            h('span', { class: 'crc-file' }, h('i', { class: 'crc-dot' }), h('span', { class: 'crc-dir', text: parts.length ? parts[parts.length - 1] + '/' : '' }), h('span', { class: 'crc-name', text: name })),
            cols.map(c => h('span', { class: 'crc-cell' }, (c.files || []).includes(f) ? h('i', { class: 'crc-bar' + (n > 1 ? ' clash' : '') }) : h('i', { class: 'crc-none' }))));
        }) : h('div', { class: 'crc-empty', text: loaded ? '変更ファイルの記録がありません' : '提案patchを読み込んでいます…' })),
      h('p', { class: 'crc-foot', text: '提案patchのファイルを比べています。統合や順序の判断はしません。' }));
  }
  // Places as code, with how many more there are.
  const placeCodes = x => [x.paths.map((p, i) => [i ? '、' : null, h('code', { class: 'mono' }, marked(p))]), x.more ? ' ほか' + x.more + '件' : null];
  // The list is local to this exact request. A second read before applying
  // checks that the proposed selection still belongs to the same source.
  function forecastPicker(view, apply, implicitRead) {
    const picker = h('details', { class: 'fp' });
    const heading = h('summary');
    const chosen = new Set();
    const search = h('input', { type: 'search', class: 'input', placeholder: 'ファイル名や検査名で検索', 'aria-label': '見積もりの検索' });
    search.addEventListener('keydown', e => {
      if (e.key === 'Enter' && !e.isComposing) e.preventDefault();
    });
    const option = (value, label) => h('option', { value, text: label });
    const select = h('select', { class: 'input', 'aria-label': '検査の条件' },
      option('all', 'すべて'), view.rows.filter(r => r[1]).map(([label, n, k]) => option(k, label + '（' + n + '）')),
      view.items.some(i => i.live) ? option('live', 'OS検査あり') : null, option('chosen', '選択中のみ'));
    const list = h('div', { class: 'fp-list' });
    const count = h('span', { class: 'fp-count' });
    const status = h('p', { role: 'status' });
    const confirm = h('div', { class: 'fp-confirm', hidden: true });
    const small = (text, on) => btn(text, { variant: 'ghost', size: 'sm', on });
    const choose = small('一致分を選ぶ', () => {
      if (allFitting()) for (const i of matches) if (i.selectable) chosen.add(i.path);
      paint();
    });
    const clear = small('選択解除', () => { chosen.clear(); paint(); });
    const next = small('さらに表示', () => { limit += 16; paint(); });
    const showPlan = plan => {
      if (!plan) return h('p', { text: 'まとめたときの検査は未判定です。変更全体の検査で確認してください。' });
      const n = plan.gates.length;
      return h('div', { class: 'fp-joint' },
        h('strong', { text: 'まとめて変更する場合　' + plan.label + (plan.live ? ' ・ OS検査あり' : '') }),
        h('p', { text: '別々の計画では延べ' + plan.individual + '項目。まとめると' + n + '項目（隔離内' + plan.inside + '、隔離外' + (n - plan.inside) + '）です。' }),
        plan.added.length ? h('p', { text: 'まとめることで新たに必要な検査が' + plan.added.length + '項目あります。' }) : null,
        h('p', { text: plan.why }),
        h('details', null, h('summary', { text: '計画に含まれる検査' }),
          h('ul', null, plan.gates.map(g => h('li', null, plan.added.includes(g.id) ? h('b', { text: '追加　' }) : null,
            g.isolated ? '隔離内　' : '隔離外　', g.package ? g.package + ' ' : '', h('code', { text: g.id }))))));
    };
    let revision = 0;
    const stale = '同じ原本と検査計画を確認できません。見積もりを取り直してください。';
    const selectedPlan = async paths => {
      const expected = view.items.filter(i => paths.includes(i.path));
      let fresh;
      try { fresh = KagiroiView.forecastView(await TaskApi.verificationPreview(paths), paths); } catch (_) { return null; }
      return fresh.base === view.base && JSON.stringify(fresh.items) === JSON.stringify(expected) ? fresh : null;
    };
    const review = btn('選択を確認', { size: 'sm', on: async () => {
      const paths = KagiroiView.forecastSubset(view.items, [...chosen]);
      if (!paths || review.disabled) return;
      update();
      const current = revision;
      let combined = null;
      if (paths.length > 1) {
        status.textContent = 'まとめて変更した場合の検査を調べています…';
        review.disabled = true;
        const plan = await selectedPlan(paths);
        if (current !== revision) return;
        review.disabled = false;
        if (!review.isConnected) { update(); return; }
        if (!plan) { status.textContent = stale; return; }
        combined = plan.combined;
        status.textContent = paths.length + ' / 32件を選択中';
      }
      const save = btn('この' + paths.length + '件に絞る', { variant: 'primary', size: 'sm', on: async () => {
        if (save.disabled) return;
        save.disabled = true;
        status.textContent = '原本をもう一度確かめています…';
        const fresh = await selectedPlan(paths);
        if (!confirm.contains(save)) return;
        if (!save.isConnected || confirm.hidden) { update(); return; }
        if (!fresh || JSON.stringify(fresh.combined) !== JSON.stringify(combined)) {
          status.textContent = stale;
          return;
        }
        if (!apply(paths)) {
          update();
          status.textContent = '入力内容が変わりました。範囲を確認してください。';
        }
      } });
      confirm.hidden = false;
      confirm.replaceChildren(h('strong', { text: '変更できる範囲を次のファイルに置き換えます' }),
        h('ul', null, paths.map(path => h('li', null, h('code', null, marked(path))))),
        paths.length > 1 ? showPlan(combined) : null,
        h('p', { text: implicitRead
          ? '読む範囲の指定はそのままです。空欄の場合は変更範囲に従います。依頼はまだ送信しません。'
          : '読む範囲は変更しません。選んだファイルを含めて指定してください。依頼はまだ送信しません。' }),
        h('div', { class: 'fp-actions' }, save, small('戻る', () => { update(); review.focus(); })));
      save.focus();
    } });
    let matches = [], limit = 16;
    const allFitting = () => {
      const add = matches.filter(i => i.selectable && !chosen.has(i.path)).length;
      return add > 0 && chosen.size + add <= 32;
    };
    const checks = i => h('details', null, h('summary', { text: i.label + (i.live ? ' ・ OS検査あり' : '') }),
      h('p', { text: i.why }),
      i.gates.length ? h('ul', null, i.gates.map(g => h('li', null, g.isolated ? '隔離内　' : '隔離外　',
        g.package ? h('b', { text: g.package + ' ' }) : null, h('code', { text: g.id })))) : null);
    const update = () => {
      revision++;
      confirm.hidden = true;
      confirm.replaceChildren();
      picker.toggleAttribute('data-selecting', chosen.size > 0);
      heading.textContent = '検査の内訳を見て依頼範囲を絞る' + (chosen.size ? '（' + chosen.size + '件選択中）' : '');
      status.textContent = chosen.size + ' / 32件を選択中' + (chosen.size === 32 ? '　追加するには選択を減らしてください。' : '');
      clear.disabled = review.disabled = !chosen.size;
      choose.disabled = !allFitting();
      for (const box of list.querySelectorAll('input')) box.disabled = box.dataset.blocked === 'yes' || (!box.checked && chosen.size >= 32);
    };
    function paint() {
      const q = search.value.trim().toLowerCase(), filter = select.value;
      matches = view.items.filter(i =>
        (filter === 'all' || filter === i.route || (filter === 'live' && i.live) || (filter === 'chosen' && chosen.has(i.path)))
        && (!q || [i.path, ...i.gates.map(g => g.id + ' ' + (g.package || ''))].some(s => s.toLowerCase().includes(q))));
      count.textContent = matches.length + '件';
      list.replaceChildren(...matches.slice(0, limit).map(i => {
        const box = h('input', { type: 'checkbox', checked: chosen.has(i.path), data: { blocked: i.selectable ? 'no' : 'yes' },
          on: { change() {
            if (box.checked && i.selectable && chosen.size < 32) chosen.add(i.path);
            else { chosen.delete(i.path); box.checked = false; }
            if (select.value === 'chosen') paint(); else update();
          } } });
        return h('div', { class: 'fp-item' }, h('label', null, box, h('code', null, marked(i.path))),
          i.selectable ? null : h('p', { text: '入力欄の区切りと重なる名前のため選べません。' }), checks(i));
      }));
      next.hidden = matches.length <= limit;
      update();
    }
    const reset = () => { limit = 16; paint(); };
    search.addEventListener('input', reset);
    select.addEventListener('change', reset);
    paint();
    return add(picker, [heading,
      h('div', { class: 'fp-tools' }, search, select), h('div', { class: 'fp-actions' }, count, choose, clear),
      list, next, h('div', { class: 'fp-actions' }, status, review), confirm]);
  }

  function forecastPanel(query, apply, implicitRead) {
    const body = h('div', { class: 'scope-forecast-result' });
    const ask = btn('ファイル別の検査を見積もる', { variant: 'ghost', size: 'sm', on: async () => {
      if (ask.disabled) return;
      ask.disabled = true;
      body.textContent = '原本の検査計画を調べています…';
      let reply;
      try { reply = await TaskApi.verificationPreview(query); } catch (_) { reply = null; }
      if (!ask.isConnected) { ask.disabled = false; body.textContent = ''; return; }
      const view = KagiroiView.forecastView(reply, query);
      if (view.message) body.textContent = view.message;
      else body.replaceChildren(h('p', { text: view.title }),
        h('dl', { class: 'scope-counts' }, view.rows.map(([label, count]) =>
          h('div', null, h('dt', { text: label }), h('dd', { text: String(count) + '件' })))),
        h('p', { text: view.note }), forecastPicker(view, apply, implicitRead));
      ask.disabled = false;
    } });
    return h('div', { class: 'scope-forecast' }, ask, body);
  }
  function scopeNote(paths, { profile, resident = false, field, implicitRead = false, cls } = {}) {
    const el = h('div', { class: 'js-scopenote scope-note ' + (cls || ''), role: 'status', hidden: true });
    const restriction = i => {
      const line = h('p', null, placeCodes(i), i.text);
      if (i.paths.length <= 3 && i.paths.join('').length < 160) return line;
      return h('details', null, h('summary', { text: '手動での確認が必要になる範囲（' + i.paths.length + '件）' }), line);
    };
    // A polling update can change overlap warnings while the owner is
    // choosing files. Keep the picker if the requested scope is unchanged.
    let undo, panel, panelKey;
    el._selecting = () => !!el.querySelector('.fp[data-selecting]');
    const writeScope = text => {
      field.value = text;
      field.dispatchEvent(new Event('input', { bubbles: true }));
      field.focus();
    };
    el._paint = () => {
      if (undo && (undo.after !== field.value || undo.profile !== profile.value)) undo = null;
      const scope = paths(), w = KagiroiView.scopeWarning(scope, S.tasks);
      const preview = profile && KagiroiView.scopePreview(scope, profile.value, resident, S.ctx);
      const query = profile && KagiroiView.forecastQuery(scope, profile.value, resident, S.ctx);
      const key = JSON.stringify([query, !!undo]);
      if (panelKey !== key) {
        panelKey = key;
        panel = query && field ? forecastPanel(query, selected => {
          const current = KagiroiView.forecastQuery(paths(), profile.value, resident, S.ctx);
          if (!el.isConnected || JSON.stringify(current) !== JSON.stringify(query)
              || field.form?.querySelector('button[type=submit]:disabled')) return false;
          undo = { before: field.value, after: selected.join('\n'), profile: profile.value };
          panelKey = null;
          writeScope(undo.after);
          return true;
        }, implicitRead) : null;
      }
      const warnings = preview ? preview.warnings : [];
      const caution = !!w || warnings.length > 0;
      el.hidden = !w && !preview;
      el.classList.toggle('scope-info', !caution);
      fill(el, JSON.stringify([w, preview, query, !!undo]), () => el.hidden ? [] : [
        caution ? mark('triangle', 'amber', 14) : icon('info', 14),
        h('div', null,
          preview ? [h('b', { text: '検査の見通し' }), warnings.map(restriction),
            preview.text ? h(warnings.length ? 'p' : 'span', { text: (warnings.length ? '' : '　') + preview.text }) : null] : null,
          undo ? btn('絞り込みを元に戻す', { variant: 'ghost', size: 'sm', on: () => {
            if (!undo || field.value !== undo.after) return;
            const raw = undo.before;
            undo = null;
            writeScope(raw);
          } }) : null,
          panel,
          w ? [w.items.map(i => h('p', { title: i.id }, '「', marked(i.title), '」も ', placeCodes(i), ' を変えられます。')),
            h('p', { text: (w.more ? 'ほかに' + w.more + '件の作業とも重なります。' : '') + w.text })] : null)
      ]);
    };
    if (profile) profile.addEventListener('change', el._paint);
    el._paint();
    return el;
  }
  // Whether the accepted changes fit together and which open Tasks may
  // collide, above the Tasks. Words and counts are task_view.js's.
  function fitCard(m) {
    const link = t => h('a', { href: '#/tasks/' + enc(t.id), title: t.id }, marked(t.title));
    const joined = (list, sep) => list.map((t, i) => [i ? sep : null, link(t)]);
    const row = r => h('li', null, h('b', null, joined(r.tasks, ' と ')), h('span', null, r.say.map(x => (typeof x === 'string' ? x : ['「', link(x), '」'])), r.paths.length ? ['： ', placeCodes(r)] : null));
    const rows = g => {
      if (g.rows.length <= 3) return h('ul', null, g.rows.map(row));
      const rest = trackDetails(h('details', { class: 'details-plain gd-more' }), 'fit:' + g.id, false);
      rest.append(h('summary', null, icon('chevD', 14, 'chev'), 'ほか' + (g.rows.length - 3) + g.unit), h('ul', null, g.rows.slice(3).map(row)));
      return [h('ul', null, g.rows.slice(0, 3).map(row)), rest];
    };
    const again = iconBtn('refresh', '調べ直す', () => askFit(true));
    again.disabled = S.fit.busy;
    // Open where there is room beside the Tasks; the counts stay in sight.
    const which = m.groups.length ? trackDetails(h('details', { class: 'details-plain gd-more fit-more' }), 'fit:which', window.matchMedia('(min-width: 821px)').matches) : null;
    if (which) which.append(h('summary', null, icon('chevD', 14, 'chev'), h('span', null, m.groups.map((g, i) => [i ? ' ・ ' : null, h('span', { class: 'fit-count', text: g.label + ' ' + g.count })]))),
      h('div', { class: 'fit-groups' }, m.groups.map(g => h('div', { class: 'fit-group' }, m.groups.length > 1 ? h('h3', { text: g.label }) : null, h('div', null, rows(g), g.notes.map(n => h('p', { class: 'muted', text: n })))))));
    const hand = m.hand ? trackDetails(h('details', { class: 'details-plain gd-more fit-hand' }), 'fit:hand', false) : null;
    if (hand) hand.append(h('summary', null, icon('chevD', 14, 'chev'), '手でまとめる手順'), h('div', { class: 'gd-morebody' }, h('p', { text: m.hand.text }), h('ol', null, m.hand.names.map(t => h('li', null, link(t)))), cmdBox(m.hand.commands, 'コマンド', 'まとめるコマンドをコピー'), h('p', { text: m.hand.check }), cmdBox(m.hand.verify, 'コマンド', '確かめるコマンドをコピー'), h('p', null, h('code', { class: 'mono', text: m.hand.tree })), h('p', { text: m.hand.next })));
    return h('section', { class: 'block fit', 'aria-labelledby': 'fit-title' },
      h('div', { class: 'block-head' }, icon('branch', 15), h('h2', { id: 'fit-title', text: '変更どうしは合うか' }), h('span', { class: 'meta' }, m.when ? h('span', { class: 'num', text: m.when }) : null, again)),
      h('div', { class: 'block-body' },
        m.note ? h('p', { class: 'fit-note', role: 'status', text: m.note }) : null,
        m.text ? h('div', { class: 'fit-main' }, mark(m.mark[0], m.mark[1], 14), h('div', null, h('p', { text: m.text }), m.names.length ? h('p', { class: 'fit-names' }, joined(m.names, '、'), m.more ? ' ほか' + m.more + '件' : null) : null)) : null,
        which, hand, m.foot ? h('p', { class: 'fit-note', text: m.foot }) : null));
  }
  // What the AIs proposed as the next work, of every Task, in one place. The
  // words are theirs; nothing starts until the owner sends the form.
  function proposalsCard(m) {
    const row = p => h('li', { class: 'next-row' }, h('p', { class: 'next-text' }, marked(p.text)),
      h('div', { class: 'rec-next' }, h('span', { class: 'muted' }, marked(p.who), ' ・ ', h('a', { href: '#/tasks/' + enc(p.task.id) + '?tab=resident', title: p.task.id }, marked(p.task.title))), p.proposal.places.map(x => h('code', { text: x })),
        h('span', { class: 'next-acts' }, btn('いまは隠す', { size: 'sm', variant: 'ghost', on: () => { S.prefs.nextAside = [...(S.prefs.nextAside || []), p.operation_id].slice(-200); savePrefs(); update(); } }), btn('下書きにする', { size: 'sm', icon: 'plus', on: () => draftProposal(p) }))));
    const more = m.items.length > 3 ? trackDetails(h('details', { class: 'details-plain gd-more fit-more' }), 'next:more', false) : null;
    if (more) more.append(h('summary', null, icon('chevD', 14, 'chev'), 'ほか' + (m.items.length - 3) + '件'), h('ul', null, m.items.slice(3).map(row)));
    const back = m.hidden ? btn('隠した' + m.hidden + '件を出す', { size: 'sm', variant: 'ghost', on: () => { S.prefs.nextAside = []; savePrefs(); update(); } }) : null;
    return h('section', { class: 'block fit next', 'aria-labelledby': 'next-title' },
      h('div', { class: 'block-head' }, icon('spark', 15), h('h2', { id: 'next-title', text: 'AIからの次の仕事の提案' }), h('span', { class: 'meta' }, h('span', { class: 'num', text: m.items.length + '件' }), back)),
      h('div', { class: 'block-body' }, m.items.length ? h('ul', null, m.items.slice(0, 3).map(row)) : null, more));
  }
  // Task totals split into parts by state or by service.
  function compactBreakdown(list, by) {
    const groups = new Map();
    for (const t of list) { const k = by === 'state' ? groupOf(t) : t.request.service; groups.set(k, (groups.get(k) || 0) + 1); }
    const label = k => (by === 'state' ? (GROUPS.find(g => g.id === k) || {}).label || k : k);
    const rows = [...groups.entries()].sort((a, b) => b[1] - a[1] || String(a[0]).localeCompare(String(b[0])));
    const total = list.length || 1;
    const shade = i => ['rgba(0,96,226,.765)', 'rgba(0,96,226,.5)', 'rgba(0,96,226,.3)', 'rgba(0,96,226,.18)', 'rgba(0,0,0,.12)', 'rgba(0,0,0,.08)'][Math.min(i, 5)];
    const capIn = h('span', { class: 'cbc-cap-in', text: by === 'state' ? '状態ごとのTask数' : 'serviceごとのTask数' });
    const cap = h('p', { class: 'cbc-caption' }, capIn);
    const hover = (k, i, v) => { capIn.replaceChildren(...(k == null ? [by === 'state' ? '状態ごとのTask数' : 'serviceごとのTask数'] : [h('i', { class: 'cbc-sw', style: { background: shade(i) } }), label(k) + ' · ' + Math.round(v / total * 100) + '%'])); capIn.classList.remove('cbc-swap'); void capIn.offsetWidth; capIn.classList.add('cbc-swap'); };
    const sw = segmented({ label: '内訳の軸', variant: 'buttons', size: 'sm', value: by, options: [{ id: 'state', label: '状態' }, { id: 'service', label: 'service' }], onChange: id => { S.ui.cbcBy = id; dockFallback(); } });
    const need = list.filter(t => ['review', 'attention'].includes(groupOf(t))).length;
    return h('section', { class: 'cbc', role: 'group', 'aria-label': 'Taskの内訳' },
      h('div', { class: 'cbc-body' },
        h('header', { class: 'cbc-head' }, h('h3', { class: 'cbc-title', text: 'Task' }), sw),
        h('div', { class: 'cbc-figure' }, h('p', { class: 'cbc-big num' }, ticker('cbc-total', String(list.length))), need ? h('span', { class: 'cbc-delta', title: '判断が必要なTask' }, icon('alert', 12), '判断 ' + need) : null),
        cap,
        h('div', { class: 'cbc-bar' }, rows.map(([k, v], i) => h('span', { class: 'cbc-seg', style: { 'flex-grow': String(v), background: shade(i) }, on: { mouseenter: () => hover(k, i, v), mouseleave: () => hover(null) } }))),
        h('ul', { class: 'cbc-list' }, keyed('cbc:' + by, rows, r => r[0], ([k, v], i) => h('li', { class: 'cbc-row' }, h('span', { class: 'cbc-item', tabindex: '0', on: { mouseenter: () => hover(k, rows.findIndex(r => r[0] === k), v), mouseleave: () => hover(null), focus: () => hover(k, rows.findIndex(r => r[0] === k), v), blur: () => hover(null) } },
          h('i', { class: 'cbc-sw', style: { background: shade(rows.findIndex(r => r[0] === k)) } }), h('span', { class: 'cbc-label', text: label(k) }), h('span', { class: 'cbc-value num', text: String(v) }), h('span', { class: 'cbc-share num', text: Math.round(v / total * 100) + '%' })))))),
      h('div', { class: 'cbc-foot' }, '最多: ', h('b', { text: rows[0] ? label(rows[0][0]) : '—' })));
  }
  function dockFallback() {
    if (ASIDE_ROUTES.has(S.route.name) || S.route.name === 'screen' || S.route.name === 'ai') return;
    if (S.route.name === 'inbox') { renderAside(JSON.stringify(['dic', S.tasks && S.tasks.map(t => [t.task_id, t.state, t.sequence])]), () => [asideHead('同じファイルの変更'), S.tasks === null ? skeleton(3) : conflictRadar()]); return; }
    if (S.route.name === 'tasks') { const by = S.ui.cbcBy || 'state'; renderAside(JSON.stringify(['cbc', by, S.tasks && S.tasks.map(t => [t.state, t.request.service, t.cancel_requested])]), () => [asideHead('内訳'), S.tasks === null ? skeleton(3) : compactBreakdown(S.tasks, by)]); return; }
    renderAside(JSON.stringify(['fallback', S.tasks && S.tasks.map(t => [t.task_id, t.state, t.cancel_requested])]), () => [asideHead('判断が必要'), S.tasks === null ? skeleton(3) : decisionsList(5, 'dock-decisions')]);
  }
  function go(hash) { if (location.hash === hash) route(); else location.hash = hash; }
  function parseRoute() {
    const raw = location.hash.slice(1);
    if (raw && !raw.startsWith('/') && ID_RE.test(raw)) { location.replace('#/tasks/' + raw); return null; }
    const [path, q = ''] = raw.replace(/^\//, '').split('?');
    const parts = path.split('/').filter(Boolean).map(s => { try { return decodeURIComponent(s); } catch (_) { return s; } });
    const query = new URLSearchParams(q);
    const name = parts[0] || 'overview';
    if (name === 'tasks' && parts[1]) return ID_RE.test(parts[1]) && parts.length === 2 ? { name: 'task', params: { id: parts[1] }, query } : { name: 'notfound', params: {}, query };
    // Which 作業 a guide is about is in the address as its Task ID, and a
    // permit by the tail of its random subject: neither is a secret.
    if (name === 'ai') {
      if (parts.length === 1) return { name: 'ai', params: { page: 'home' }, query };
      if (parts[1] === 'new' && parts.length === 3 && KagiroiView.GUIDES[parts[2]]) return { name: 'ai', params: { page: 'new', kind: parts[2] }, query };
      if (parts[1] === 'p' && parts.length === 3 && /^[0-9a-f]{12}$/.test(parts[2])) return { name: 'ai', params: { page: 'permit', tail: parts[2] }, query };
      return { name: 'notfound', params: {}, query };
    }
    if (['overview', 'tasks', 'inbox', 'new', 'workspaces', 'tools', 'settings', 'screen'].includes(name) && parts.length <= 1) return { name, params: {}, query };
    return { name: 'notfound', params: {}, query };
  }
  function route() {
    const r = parseRoute();
    if (!r) return;
    const prevId = S.route.params.id;
    S.route = r;
    S.gen++;
    if (r.name !== 'task' || r.params.id !== prevId) { S.detail = null; S.detailErr = ''; S.arts = null; S.artsErr = ''; }
    closeOverlay();
    closeDrawers();
    asideKey = null;
    taskAside = null;
    APP.classList.toggle('screen-only', r.name === 'screen');
    APP.classList.toggle('ai-page', r.name === 'ai');
    APP.classList.toggle('inbox-page', r.name === 'inbox');
    DOCK.replaceChildren();
    current = (VIEWS[r.name] || VIEWS.notfound)();
    update();
    mountMotion();
    MAIN.focus({ preventScroll: true });
    if (r.name === 'task') syncDetail(true).catch(() => { }).finally(() => { update(); mountMotion(); });
  }
  function update() {
    sweepSize();
    updateChrome();
    if (current) current();
    for (const el of document.querySelectorAll('.js-goal-choice')) el._paint();
    for (const el of document.querySelectorAll('.js-scopenote')) el._paint();
    dockFallback();
    if (MAIN && MAIN.classList.contains('mount') && tagMount()) armMount();
    flushAfter();
  }
  // First paint of a screen rises in once. Content that arrives during that
  // window (the Task detail, artifact text) joins the same entrance.
  let mountTimer = 0;
  const MOUNT_SEL = '.hero, .tabs, .col > .block, [role=tabpanel] > *, .page-head, .stats > *, .grid-2 > *, .col.wide > div > .block, .board > .lane, .table-wrap, .inbox-list > *, .greet, .mode, .composer-wrap > div:last-child, .plan-cards > *, .notice-card, .set-sec, .empty';
  function tagMount() { return staggerIn(MAIN, MOUNT_SEL, 12) + staggerIn(ASIDE, '.aside > *', 10); }
  function armMount() { clearTimeout(mountTimer); mountTimer = setTimeout(() => { MAIN.classList.remove('mount'); ASIDE.classList.remove('mount'); }, 1000); }
  function mountMotion() {
    if (reduced()) return;
    if (!MAIN.classList.contains('mount')) for (const el of APP.querySelectorAll('.ri')) el.classList.remove('ri');
    MAIN.classList.add('mount');
    ASIDE.classList.add('mount');
    tagMount();
    armMount();
  }

  // ------------------------------------------------------------------ init
  loadPrefs();
  applyTheme();
  buildShell();
  window.addEventListener('hashchange', route);
  setInterval(tickAir, 1000);
  // A code on screen is covered while the page is not looked at.
  const cover = () => document.documentElement.classList.toggle('page-hidden', document.visibilityState !== 'visible');
  document.addEventListener('visibilitychange', cover);
  cover();
  // Keys that belong to an input method never reach the application's key
  // handlers (command palette, combobox, lists, shortcuts, Escape): one guard
  // in the capture phase, ahead of all of them. The browser's own handling of
  // the composition is left alone (no preventDefault).
  window.addEventListener('keydown', e => { if (KagiroiView.composingKey(e)) e.stopImmediatePropagation(); }, true);
  window.addEventListener('keydown', e => {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') { e.preventDefault(); if (overlay) closeOverlay(); else openPalette(); }
    else if (e.key === 'Escape') { if (overlay) closeOverlay(); else closeDrawers(); }
  });
  document.addEventListener('visibilitychange', () => { if (document.visibilityState === 'visible') sync(); });
  window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => updateChrome(true));
  route();
  // Every request to the server goes through this one object, which also owns
  // the poll timer (task_view.js createPoller).
  poller = KagiroiView.createPoller({
    once: syncOnce, floor: 100,
    visible: () => document.visibilityState === 'visible',
    now: () => performance.now(), setTimer: (fn, ms) => setTimeout(fn, ms), clearTimer: id => clearTimeout(id),
  });
  // The first sync runs whether or not the tab is visible; finishing it arms the poll.
  sync();
})();
