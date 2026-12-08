// VertexTV Soccer Streams capture helper (v0.4.14 visible panel).
//
// Injected by Rust (initialization script, all frames) into a
// VISIBLE helper webview — a small panel inside the Soccer tab
// (or a small window when no panel bounds are available) — that
// loads the match embed top-level on the user's own machine.
// v0.4.13 ran this offscreen at (-10000,-10000) unfocused, and
// capture evidently never fired on the user's PC: an occluded /
// unfocused webview is exactly what many players refuse to start
// in (visibility + intersection checks, rAF throttling, no user
// activation), and the user could not click a play button either.
// Now the page is on screen, muted, and clickable; this script
// also auto-clicks play/overlay controls repeatedly the way a
// viewer would (first clicks are often eaten by an ad overlay).
//
// It watches for the stream manifest (.m3u8 / .mpd) the embed
// player itself requests — fetch/XHR (request + JSON replies +
// final redirect URL), media-element src, performance resource
// entries (poll + PerformanceObserver), DOM/script/storage text —
// and reports each candidate to Rust through document.title
// ("VTXCAP:" + base64 JSON), the same no-IPC channel the
// diagnostics script uses: this page gets no Tauri capability and
// can invoke nothing. Reports are ACKed by Rust (window.__vtxAck)
// and resent every second until ACKed, because title changes can
// be coalesced/overwritten by the page — v0.4.13 sent each
// candidate exactly once, so one lost title lost the stream.
// Nested player frames are reported too (t:'f') so Rust can
// resolve a cross-origin frame page directly when hooks cannot
// reach inside it, and the frame's own non-HttpOnly cookies for
// its origin (t:'k', host-matched in Rust, never logged or sent
// to the frontend) so the manifest sniff can present the same
// session the player had. Rust validates every candidate
// (HTTPS, public host, manifest sniff) before anything plays;
// the stream URL never reaches the app frontend or logs.
// Popup/ad policy stays in Rust.
(() => {
  if (window.__vtxCapture) return;
  window.__vtxCapture = true;
  const top = window.top === window;
  const seen = new Set();
  const seenFrames = new Set();
  const pending = new Map(); // id -> payload (until Rust ACKs)
  // Report ids are unique per frame (random tag + counter) so
  // Rust ACKs cannot collide across frames sharing the title.
  const idBase = (1 + Math.floor(Math.random() * 9000)) * 100000;
  let nextId = idBase + 1;
  let sent = 0;
  let lastCookie = null;
  let lastState = '';
  let tickCount = 0;
  let centerClicks = 0;
  const started = Date.now();

  const candidateOf = (raw) => {
    if (!raw || typeof raw !== 'string' || raw.length > 4096) return null;
    try {
      const u = new URL(raw, location.href);
      // http manifests are upgraded: Rust only ever fetches HTTPS,
      // and most CDNs serve the same manifest over TLS.
      if (u.protocol === 'http:') u.protocol = 'https:';
      if (u.protocol !== 'https:') return null;
      const path = u.pathname.toLowerCase();
      const hay = path + '?' + u.search.toLowerCase();
      if (path.endsWith('.m3u8') || path.endsWith('.mpd')
          || hay.includes('.m3u8') || hay.includes('.mpd')
          || hay.includes('/m3u8') || hay.includes('m3u8=')
          || hay.includes('/mpd') || hay.includes('mpd=')) {
        return u.href;
      }
    } catch (e) { /* not a URL */ }
    return null;
  };

  const sendPayload = (payload) => {
    if (top) {
      try { document.title = 'VTXCAP:' + payload; } catch (e) { /* noop */ }
    } else {
      try { window.top.postMessage({ __vtxCap: payload }, '*'); } catch (e) { /* noop */ }
    }
  };

  const reportObj = (obj, reliable) => {
    let payload = '';
    try {
      payload = btoa(unescape(encodeURIComponent(JSON.stringify(obj))));
    } catch (e) { return; }
    if (reliable && top) pending.set(obj.id, payload);
    sendPayload(payload);
  };

  // Rust ACKs each candidate/frame/cookie report by evaluating
  // __vtxAck(id) in the top frame; unacked reports resend on the
  // 1 s tick. Subframe reports are forwarded by the top frame,
  // which owns the pending map for them (see message listener).
  window.__vtxAck = (id) => { try { pending.delete(id); } catch (e) { /* noop */ } };

  const report = (raw) => {
    const u = candidateOf(raw);
    if (!u || seen.has(u) || sent >= 48) return;
    seen.add(u);
    sent += 1;
    reportObj({ t: 'c', id: nextId++, u, p: location.href }, true);
  };

  const reportFrame = (raw) => {
    if (!raw || typeof raw !== 'string' || raw.length > 4096) return;
    try {
      const u = new URL(raw, location.href);
      if (u.protocol !== 'https:' && u.protocol !== 'http:') return;
      if (seenFrames.has(u.href) || seenFrames.size >= 12) return;
      // The embed page itself is not a nested player frame.
      if (u.href === location.href) return;
      seenFrames.add(u.href);
      reportObj({ t: 'f', id: nextId++, u: u.href, p: location.href }, true);
    } catch (e) { /* not a URL */ }
  };

  const reportCookie = () => {
    try {
      const cookie = document.cookie || '';
      if (!cookie || cookie === lastCookie || cookie.length > 2048) return;
      lastCookie = cookie;
      reportObj({ t: 'k', id: nextId++, u: location.href, p: location.href, c: cookie }, true);
    } catch (e) { /* noop */ }
  };

  const reportState = (detail) => {
    if (detail === lastState) return;
    lastState = detail;
    reportObj({ t: 's', id: 0, u: location.href, p: location.href, d: detail }, false);
  };

  if (top) {
    window.addEventListener('message', (ev) => {
      const d = ev && ev.data && ev.data.__vtxCap;
      if (typeof d !== 'string' || !d || d.length > 8192) return;
      // Own the forwarded report for ACK/resend: decode its id.
      try {
        const obj = JSON.parse(decodeURIComponent(escape(atob(d))));
        if (obj && obj.id) pending.set(obj.id, d);
      } catch (e) { /* still forward it */ }
      sendPayload(d);
    });
  }

  const scanText = (text) => {
    if (!text || typeof text !== 'string') return;
    const body = text.length > 2000000 ? text.slice(0, 2000000) : text;
    if (!/m3u8|mpd/i.test(body)) return;
    const clean = body.replace(/\\\//g, '/').replace(/&amp;/g, '&');
    const abs = clean.match(/https?:\/\/[^\s"'<>\\]+/g) || [];
    for (const m of abs) report(m.replace(/[)\]};,]+$/, ''));
    const rel = clean.match(/["']([^"']+\.(?:m3u8|mpd)(?:\?[^"']*)?)["']/gi) || [];
    for (const m of rel) report(m.slice(1, -1));
    const protoRel = clean.match(/["'](\/\/[^"']+\.(?:m3u8|mpd)(?:\?[^"']*)?)["']/gi) || [];
    for (const m of protoRel) report(m.slice(1, -1));
  };

  // fetch: report the request URL, the final (redirected) URL,
  // and scan small text/JSON replies (player APIs often answer
  // with the manifest URL in JSON).
  try {
    const origFetch = window.fetch;
    if (typeof origFetch === 'function') {
      window.fetch = function (input, init) {
        try {
          report(typeof input === 'string' ? input
            : (input && input.url) || String(input || ''));
        } catch (e) { /* noop */ }
        const p = origFetch.apply(this, arguments);
        try {
          p.then((res) => {
            try {
              if (res && res.url) report(res.url);
              const ct = (res.headers && res.headers.get
                && res.headers.get('content-type')) || '';
              if (/json|text|javascript|mpegurl|dash/i.test(ct) && res.clone) {
                res.clone().text().then(scanText).catch(() => {});
              }
            } catch (e) { /* noop */ }
          }).catch(() => {});
        } catch (e) { /* noop */ }
        return p;
      };
    }
  } catch (e) { /* noop */ }

  // XHR: same treatment, including the final responseURL.
  try {
    const XHR = window.XMLHttpRequest;
    if (XHR && XHR.prototype) {
      const origOpen = XHR.prototype.open;
      const origSend = XHR.prototype.send;
      XHR.prototype.open = function (method, url) {
        try { report(String(url || '')); } catch (e) { /* noop */ }
        return origOpen.apply(this, arguments);
      };
      XHR.prototype.send = function () {
        try {
          this.addEventListener('load', () => {
            try {
              if (this.responseURL) report(this.responseURL);
              if (typeof this.responseText === 'string') scanText(this.responseText);
            } catch (e) { /* noop */ }
          });
        } catch (e) { /* noop */ }
        return origSend.apply(this, arguments);
      };
    }
  } catch (e) { /* noop */ }

  // Worker scripts (HLS.js runs its loader in a worker whose
  // fetches no main-thread hook can see): report the worker
  // script itself as a frame page for Rust to scan. The worker
  // is constructed exactly as the page asked — wrapping it
  // would risk breaking playback.
  try {
    const OrigWorker = window.Worker;
    if (typeof OrigWorker === 'function') {
      window.Worker = function (url, options) {
        try { reportFrame(String(url || '')); } catch (e) { /* noop */ }
        return new OrigWorker(url, options);
      };
      window.Worker.prototype = OrigWorker.prototype;
    }
  } catch (e) { /* noop */ }

  // Media element src assignments (video/source), both property
  // and setAttribute shapes.
  try {
    const proto = window.HTMLMediaElement && window.HTMLMediaElement.prototype;
    const desc = proto && Object.getOwnPropertyDescriptor(proto, 'src');
    if (desc && desc.set && desc.configurable) {
      Object.defineProperty(proto, 'src', {
        configurable: true,
        enumerable: desc.enumerable,
        get: desc.get,
        set(v) { try { report(String(v || '')); } catch (e) { /* noop */ } return desc.set.call(this, v); },
      });
    }
  } catch (e) { /* noop */ }
  try {
    const elProto = window.Element && window.Element.prototype;
    if (elProto && elProto.setAttribute) {
      const origSet = elProto.setAttribute;
      elProto.setAttribute = function (name, value) {
        try {
          if (String(name).toLowerCase() === 'src') report(String(value || ''));
        } catch (e) { /* noop */ }
        return origSet.apply(this, arguments);
      };
    }
  } catch (e) { /* noop */ }

  const scanDom = () => {
    try {
      const root = document.documentElement;
      if (root && root.outerHTML) scanText(root.outerHTML);
    } catch (e) { /* noop */ }
    try {
      document.querySelectorAll('video, audio, source').forEach((el) => {
        report(el.currentSrc || el.src || (el.getAttribute && el.getAttribute('src')) || '');
      });
    } catch (e) { /* noop */ }
    try {
      document.querySelectorAll('iframe, embed').forEach((el) => {
        reportFrame(el.src || (el.getAttribute && (el.getAttribute('src')
          || el.getAttribute('data-src'))) || '');
      });
    } catch (e) { /* noop */ }
    // Players sometimes stash the source in web storage.
    try {
      for (const store of [window.localStorage, window.sessionStorage]) {
        if (!store) continue;
        for (let i = 0; i < Math.min(store.length || 0, 32); i++) {
          const v = store.getItem(store.key(i));
          if (v && /m3u8|mpd/i.test(v)) scanText(v);
        }
      }
    } catch (e) { /* noop */ }
  };

  const scanPerformance = () => {
    try {
      const entries = performance.getEntriesByType('resource') || [];
      for (const e of entries) report(e && e.name);
    } catch (e) { /* noop */ }
  };
  try {
    if (typeof PerformanceObserver === 'function') {
      new PerformanceObserver((list) => {
        try { list.getEntries().forEach((e) => report(e && e.name)); } catch (e) { /* noop */ }
      }).observe({ type: 'resource', buffered: true });
    }
  } catch (e) { /* noop */ }

  const labelOf = (el) => {
    try {
      return ((typeof el.className === 'string' ? el.className : '') + ' '
        + (el.id || '') + ' '
        + ((el.getAttribute && (el.getAttribute('aria-label') || el.getAttribute('title'))) || '')
        + ' ' + (el.textContent || '')).toLowerCase();
    } catch (e) { return ''; }
  };
  const visibleBox = (el) => {
    try {
      const r = el.getBoundingClientRect && el.getBoundingClientRect();
      return r && r.width >= 8 && r.height >= 8 ? r : null;
    } catch (e) { return null; }
  };
  const clickEl = (el) => {
    try { el.click(); return true; } catch (e) { return false; }
  };

  // Playback nudge, repeated: mute first (muted autoplay is
  // allowed far more often than audible), play() every tick
  // while paused, click play-like controls and overlay
  // close/skip buttons up to 6 times each (ad overlays eat the
  // first clicks; a popup they trigger is denied by Rust), and
  // click the centre of the largest video / viewport — many
  // players only start from a centre click and expose no
  // labelled button. Anchors are never clicked (ad links).
  // Everything stops mattering once a video is playing: clicks
  // could pause it, so they are skipped then.
  const nudge = () => {
    let playing = false;
    let videos = [];
    try {
      videos = Array.from(document.querySelectorAll('video'));
      videos.forEach((v) => {
        report(v.currentSrc || v.src || '');
        try { v.muted = true; v.volume = 0; } catch (e) { /* noop */ }
        try { v.setAttribute && v.setAttribute('playsinline', ''); } catch (e) { /* noop */ }
        if (!v.paused && v.readyState >= 2) playing = true;
        if (v.paused && (v.currentSrc || v.src || v.readyState >= 1)) {
          const p = v.play && v.play();
          if (p && p.catch) p.catch(() => {});
        }
      });
    } catch (e) { /* noop */ }
    const frames = (() => {
      try { return document.querySelectorAll('iframe').length; } catch (e) { return 0; }
    })();
    reportState((playing ? 'playing' : videos.length ? 'video-paused' : 'no-video')
      + ' videos=' + videos.length + ' frames=' + frames
      + ' candidates=' + sent
      + ' visibility=' + (document.visibilityState || 'unknown'));
    if (playing) return;
    // Give the page a moment to settle before clicking anything.
    if (Date.now() - started < 1200) return;
    try {
      const els = document.querySelectorAll(
        'button, [role="button"], [class*="play" i], [id*="play" i],'
        + ' [class*="close" i], [class*="skip" i], [aria-label*="close" i],'
        + ' [aria-label*="play" i]');
      let clicked = 0;
      els.forEach((el) => {
        if (clicked >= 3) return;
        if (el.tagName === 'A') return;
        const label = labelOf(el);
        const isPlay = /play/.test(label);
        const isDismiss = /close|skip|dismiss/.test(label) || label.trim() === '×';
        if (!isPlay && !isDismiss) return;
        if (!visibleBox(el)) return;
        el.__vtxClicks = (el.__vtxClicks || 0) + 1;
        if (el.__vtxClicks > 6) return;
        if (clickEl(el)) clicked += 1;
      });
      if (clicked > 0) return;
    } catch (e) { /* noop */ }
    // Centre click fallback (every other tick, bounded).
    if (tickCount % 2 === 1 || centerClicks >= 12) return;
    try {
      let x = (window.innerWidth || 0) / 2;
      let y = (window.innerHeight || 0) / 2;
      let best = null;
      videos.forEach((v) => {
        const r = visibleBox(v);
        if (r && (!best || r.width * r.height > best.width * best.height)) best = r;
      });
      if (best) { x = best.left + best.width / 2; y = best.top + best.height / 2; }
      if (!x || !y || !document.elementFromPoint) return;
      const el = document.elementFromPoint(x, y);
      if (!el || el.tagName === 'A') return;
      centerClicks += 1;
      try {
        if (typeof PointerEvent === 'function') {
          el.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, clientX: x, clientY: y }));
          el.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, clientX: x, clientY: y }));
        }
        if (typeof MouseEvent === 'function') {
          el.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, clientX: x, clientY: y }));
          el.dispatchEvent(new MouseEvent('mouseup', { bubbles: true, clientX: x, clientY: y }));
        }
      } catch (e) { /* noop */ }
      clickEl(el);
    } catch (e) { /* noop */ }
  };

  scanDom();
  scanPerformance();
  reportCookie();
  try {
    if (typeof MutationObserver === 'function' && document.documentElement) {
      let queued = false;
      new MutationObserver(() => {
        if (queued) return;
        queued = true;
        setTimeout(() => { queued = false; scanDom(); }, 800);
      }).observe(document.documentElement, { childList: true, subtree: true });
    }
  } catch (e) { /* noop */ }
  const timer = setInterval(() => {
    tickCount += 1;
    // Resend anything Rust has not ACKed (lost/coalesced titles).
    if (top) pending.forEach((payload) => sendPayload(payload));
    scanPerformance();
    scanDom();
    reportCookie();
    nudge();
    if (Date.now() - started > 55000) clearInterval(timer);
  }, 1000);
  setTimeout(() => { scanPerformance(); scanDom(); nudge(); }, 600);
})();
