// Input from the live browser picture (dock and focus view), 0.74.38.
// Runs once. While the person holds control of a visible `.dock-stage`, it
// reports pointer, wheel, key, paste and composition events in the shape of
// `/v1/browser/sessions/{id}/input`, plus copy requests and the room the page
// has. It also reports window focus and draws the bot's pointer.
(function () {
  window.__serabotDockOut = (m) => dioxus.send(m);
  const out = (m) => { if (window.__serabotDockOut) window.__serabotDockOut(m); };
  const reportFocus = () => out({ t: 'focus', v: document.hasFocus() && !document.hidden });
  if (window.__serabotDockInit) {
    reportFocus();
    return;
  }
  window.__serabotDockInit = true;
  window.addEventListener('focus', reportFocus);
  window.addEventListener('blur', reportFocus);
  document.addEventListener('visibilitychange', reportFocus);

  const NAMED_KEYS = ['Enter', 'Tab', 'Escape', 'Backspace', 'Delete', 'Insert',
    'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'End', 'PageUp', 'PageDown',
    'F1', 'F2', 'F3', 'F4', 'F5', 'F6', 'F7', 'F8', 'F9', 'F10', 'F11', 'F12'];
  const BUTTONS = ['left', 'middle', 'right'];
  const DRAG_PX = 4;

  const isVisible = (el) => {
    if (!el || !el.isConnected) return false;
    const style = window.getComputedStyle(el);
    if (style.display === 'none' || style.visibility === 'hidden') return false;
    const slot = el.closest('.dock-slot');
    if (slot && !slot.classList.contains('open')) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  };
  const visibleStages = () => ['focus-stage', 'dock-stage']
    .map((id) => document.getElementById(id))
    .filter(isVisible);
  const controls = (s) => !!s && s.dataset.control === 'user' && isVisible(s);
  const mine = () => visibleStages().find(controls) || null;
  const stageOf = (target) => {
    const s = target && target.closest ? target.closest('.dock-stage') : null;
    return controls(s) ? s : null;
  };

  // Where the picture is drawn inside its element (`object-fit: contain`).
  const contentRect = (img) => {
    const r = img.getBoundingClientRect();
    if (!r.width || !r.height || !img.naturalWidth || !img.naturalHeight) return null;
    const scale = Math.min(r.width / img.naturalWidth, r.height / img.naturalHeight);
    const width = img.naturalWidth * scale;
    const height = img.naturalHeight * scale;
    return { left: r.left + (r.width - width) / 2, top: r.top + (r.height - height) / 2, width, height };
  };
  // Viewport pixels under the pointer; outside the picture only while dragging.
  const point = (s, e, dragging) => {
    const img = s.querySelector('.dock-shot');
    const c = img && contentRect(img);
    if (!c) return null;
    let fx = (e.clientX - c.left) / c.width;
    let fy = (e.clientY - c.top) / c.height;
    if (!dragging && (fx < 0 || fy < 0 || fx > 1 || fy > 1)) return null;
    fx = Math.min(1, Math.max(0, fx));
    fy = Math.min(1, Math.max(0, fy));
    const vw = Number(img.dataset.vw) || img.naturalWidth;
    const vh = Number(img.dataset.vh) || img.naturalHeight;
    return { x: Math.round(fx * vw * 10) / 10, y: Math.round(fy * vh * 10) / 10 };
  };
  const mods = (e) => {
    const list = [];
    if (e.ctrlKey) list.push('ctrl');
    if (e.shiftKey) list.push('shift');
    if (e.altKey) list.push('alt');
    if (e.metaKey) list.push('meta');
    return list;
  };
  const input = (s, event) => out({ t: 'input', id: s.dataset.session, e: event });
  const sink = (s) => s.querySelector('.live-sink');
  const grabKeys = (s) => {
    const box = sink(s);
    if (box && document.activeElement !== box) box.focus({ preventScroll: true });
  };

  const ripple = (s, clientX, clientY) => {
    const sr = s.getBoundingClientRect();
    const ring = document.createElement('span');
    ring.className = 'dock-click-ripple';
    ring.style.left = (clientX - sr.left + s.scrollLeft) + 'px';
    ring.style.top = (clientY - sr.top + s.scrollTop) + 'px';
    s.appendChild(ring);
    setTimeout(() => ring.remove(), 460);
  };

  // Draw the bot's pointer over the picture: map viewport pixels onto the
  // image, and replay the click ripple when `data-seq` changes.
  const placePointer = () => {
    for (const s of visibleStages()) {
      const p = s.querySelector('.dock-pointer');
      const img = s.querySelector('.dock-shot');
      const c = p && img && contentRect(img);
      if (!c) continue;
      const sr = s.getBoundingClientRect();
      const vw = Number(p.dataset.vw) || img.naturalWidth;
      const vh = Number(p.dataset.vh) || img.naturalHeight;
      const x = c.left - sr.left + s.scrollLeft + (Number(p.dataset.x) / vw) * c.width;
      const y = c.top - sr.top + s.scrollTop + (Number(p.dataset.y) / vh) * c.height;
      p.style.transform = 'translate(' + x.toFixed(1) + 'px,' + y.toFixed(1) + 'px)';
      if (p.dataset.seq !== p.dataset.lastSeq) {
        p.dataset.lastSeq = p.dataset.seq || '';
        p.classList.remove('pulse');
        void p.offsetWidth;
        if (p.dataset.action === 'click') p.classList.add('pulse');
      }
    }
  };

  // ---- pointer ----------------------------------------------------------
  let press = null;
  let last = { at: 0, x: 0, y: 0, button: -1, count: 0 };
  let hovered = 0;
  const clickCount = (e) => {
    const near = Math.hypot(e.clientX - last.x, e.clientY - last.y) <= 5;
    const again = near && e.button === last.button && e.timeStamp - last.at < 500;
    const count = again ? (last.count % 3) + 1 : 1;
    last = { at: e.timeStamp, x: e.clientX, y: e.clientY, button: e.button, count };
    return count;
  };
  const held = (type, action, at) => ({ type, action, x: at.x, y: at.y, button: BUTTONS[press.button], modifiers: press.mods });
  const release = (e) => {
    if (!press) return;
    const s = press.stage;
    const at = (e && point(s, e, true)) || press.last;
    if (press.moved) input(s, held('mouse', 'up', at));
    press = null;
  };
  document.addEventListener('pointerdown', (e) => {
    const s = stageOf(e.target);
    if (!s || !e.target.classList.contains('dock-shot') || e.button > 2) return;
    e.preventDefault();
    grabKeys(s);
    const at = point(s, e, false);
    if (!at) return;
    release(null);
    press = { stage: s, pointer: e.pointerId, button: e.button, mods: mods(e), start: at, last: at,
      cx: e.clientX, cy: e.clientY, count: clickCount(e), moved: false };
    try { s.setPointerCapture(e.pointerId); } catch (_) {}
  }, true);
  document.addEventListener('pointermove', (e) => {
    if (press && e.pointerId === press.pointer) {
      const at = point(press.stage, e, true);
      if (!at) return;
      if (!press.moved) {
        if (Math.hypot(e.clientX - press.cx, e.clientY - press.cy) <= DRAG_PX) return;
        press.moved = true;
        input(press.stage, held('mouse', 'down', press.start));
      }
      press.last = at;
      if (e.timeStamp - hovered < 30) return;
      hovered = e.timeStamp;
      input(press.stage, held('mouse', 'move', at));
      return;
    }
    const s = stageOf(e.target);
    if (!s || !e.target.classList.contains('dock-shot') || e.timeStamp - hovered < 33) return;
    const at = point(s, e, false);
    if (!at) return;
    hovered = e.timeStamp;
    input(s, { type: 'mouse', action: 'move', x: at.x, y: at.y, modifiers: mods(e) });
  }, true);
  document.addEventListener('pointerup', (e) => {
    if (!press || e.pointerId !== press.pointer) return;
    if (!press.moved) {
      const s = press.stage;
      ripple(s, e.clientX, e.clientY);
      input(s, { type: 'click', x: press.start.x, y: press.start.y, button: BUTTONS[press.button],
        count: press.count, modifiers: press.mods });
    }
    release(e);
  }, true);
  document.addEventListener('pointercancel', () => release(null), true);
  window.addEventListener('blur', () => release(null));
  // The page gets the right and middle buttons, not this window.
  const keepNative = (e) => { if (stageOf(e.target) && e.target.classList.contains('dock-shot')) e.preventDefault(); };
  document.addEventListener('contextmenu', keepNative, true);
  document.addEventListener('mousedown', keepNative, true);

  let wheel = null;
  const flushWheel = () => {
    const w = wheel;
    wheel = null;
    const cap = (v) => Math.max(-5000, Math.min(5000, v));
    if (w && (w.dx || w.dy)) input(w.stage, { type: 'wheel', x: w.x, y: w.y, dx: cap(w.dx), dy: cap(w.dy) });
  };
  document.addEventListener('wheel', (e) => {
    const s = stageOf(e.target);
    if (!s || !e.target.classList.contains('dock-shot')) return;
    e.preventDefault();
    const at = point(s, e, false);
    if (!at) return;
    if (!wheel) {
      wheel = { stage: s, dx: 0, dy: 0 };
      setTimeout(flushWheel, 40);
    }
    const unit = e.deltaMode === 1 ? 16 : 1;
    wheel.x = at.x;
    wheel.y = at.y;
    wheel.dx += e.deltaX * unit;
    wheel.dy += e.deltaY * unit;
  }, { passive: false, capture: true });

  // ---- keyboard, paste and composition ----------------------------------
  const typingStage = (target) => (target && target.classList && target.classList.contains('live-sink')
    ? stageOf(target) : null);
  const sendText = (s, text) => {
    const chars = Array.from(text).slice(0, 20000);
    for (let i = 0; i < chars.length; i += 2000) {
      input(s, { type: 'text', text: chars.slice(i, i + 2000).join('') });
    }
  };
  const drain = (s, box) => {
    const text = box.value;
    box.value = '';
    if (text) sendText(s, text);
  };
  // Tabbing onto the picture puts the cursor in the hidden text box.
  document.addEventListener('focusin', (e) => {
    const s = stageOf(e.target);
    if (s && e.target === s) grabKeys(s);
  });
  window.addEventListener('keydown', (e) => {
    const s = typingStage(e.target);
    if (!s || e.isComposing || e.keyCode === 229) return;
    e.stopPropagation();
    const chord = (e.ctrlKey || e.metaKey || e.altKey) && !e.getModifierState('AltGraph');
    const printable = e.key.length === 1 && e.key >= ' ' && e.key <= '~';
    if (chord && printable) {
      const letter = e.key.toLowerCase();
      const command = (e.ctrlKey || e.metaKey) && !e.altKey;
      // Paste arrives as its own event, with this PC's clipboard.
      if (command && letter === 'v') return;
      e.preventDefault();
      if (command && (letter === 'c' || letter === 'x')) {
        out({ t: 'copy', id: s.dataset.session });
        if (letter === 'c') return;
      }
      input(s, { type: 'key', key: e.key, modifiers: mods(e) });
      return;
    }
    if (NAMED_KEYS.includes(e.key)) {
      e.preventDefault();
      drain(s, e.target);
      input(s, { type: 'key', key: e.key, modifiers: mods(e) });
    }
  }, true);
  document.addEventListener('input', (e) => {
    const s = typingStage(e.target);
    if (s && !e.isComposing) drain(s, e.target);
  });
  document.addEventListener('compositionend', (e) => {
    const s = typingStage(e.target);
    // The text box holds the composed text once this event has finished.
    if (s) setTimeout(() => drain(s, e.target), 0);
  });
  document.addEventListener('paste', (e) => {
    const s = typingStage(e.target);
    if (!s) return;
    e.preventDefault();
    const pasted = (e.clipboardData && e.clipboardData.getData('text')) || '';
    if (pasted) sendText(s, pasted);
  });

  // ---- size -------------------------------------------------------------
  let watched = null;
  let reported = '';
  const reportSize = () => {
    const s = mine();
    if (!s) { reported = ''; return; }
    const view = s.parentElement;
    const w = view.clientWidth;
    const h = view.clientHeight;
    if (!w || !h) return;
    const dpr = Math.min(2, Math.max(1, window.devicePixelRatio || 1));
    const key = [s.dataset.session, s.id, w, h, dpr].join(':');
    if (key === reported) return;
    reported = key;
    out({ t: 'viewport', id: s.dataset.session, w, h, dpr });
  };
  const observer = window.ResizeObserver ? new ResizeObserver(reportSize) : null;
  setInterval(() => {
    placePointer();
    const s = mine();
    const view = s ? s.parentElement : null;
    if (observer && view !== watched) {
      observer.disconnect();
      watched = view;
      if (view) observer.observe(view);
    }
    reportSize();
  }, 120);
  window.addEventListener('resize', () => { placePointer(); reportSize(); });
  reportFocus();
})();
