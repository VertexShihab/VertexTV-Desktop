// VertexTV Soccer Streams capture helper.
//
// Injected by Rust (initialization script, all frames) into a
// hidden offscreen helper webview that loads the match embed
// top-level on the user's own machine. It watches for the stream
// manifest (.m3u8 / .mpd) the embed player itself requests —
// fetch/XHR, media-element src, performance resource entries,
// DOM/script text — and reports each candidate to Rust through
// document.title ("VTXCAP:" + base64 JSON {u, p}), the same
// no-IPC channel the diagnostics script uses: this page gets no
// Tauri capability and can invoke nothing. Rust validates every
// candidate (HTTPS, public host, manifest sniff) before anything
// plays; the stream URL never reaches the app frontend or logs.
// It also nudges playback the way a viewer would (video.play(),
// one click on a play-like control) so players that wait for a
// gesture still start and request their manifest. Popup/ad
// policy stays in Rust.
(() => {
  if (window.__vtxCapture) return;
  window.__vtxCapture = true;
  const top = window.top === window;
  const seen = new Set();
  let sent = 0;
  const started = Date.now();

  const candidateOf = (raw) => {
    if (!raw || typeof raw !== 'string' || raw.length > 4096) return null;
    try {
      const u = new URL(raw, location.href);
      if (u.protocol !== 'https:') return null;
      const path = u.pathname.toLowerCase();
      const hay = (path + '?' + u.search.toLowerCase());
      if (path.endsWith('.m3u8') || path.endsWith('.mpd')
          || hay.includes('/m3u8') || hay.includes('m3u8=')
          || hay.includes('/mpd/') || hay.includes('.mpd?')) {
        return u.href;
      }
    } catch (e) { /* not a URL */ }
    return null;
  };

  const report = (raw) => {
    const u = candidateOf(raw);
    if (!u || seen.has(u) || sent >= 24) return;
    seen.add(u);
    sent += 1;
    let payload = '';
    try {
      payload = btoa(unescape(encodeURIComponent(
        JSON.stringify({ u, p: location.href }))));
    } catch (e) { return; }
    if (top) {
      try { document.title = 'VTXCAP:' + payload; } catch (e) { /* noop */ }
    } else {
      try { window.top.postMessage({ __vtxCap: payload }, '*'); } catch (e) { /* noop */ }
    }
  };

  if (top) {
    window.addEventListener('message', (ev) => {
      const d = ev && ev.data && ev.data.__vtxCap;
      if (typeof d === 'string' && d && d.length <= 8192) {
        try { document.title = 'VTXCAP:' + d; } catch (e) { /* noop */ }
      }
    });
  }

  const scanText = (text) => {
    if (!text || typeof text !== 'string') return;
    const body = text.length > 2000000 ? text.slice(0, 2000000) : text;
    if (!/m3u8|mpd/i.test(body)) return;
    const clean = body.replace(/\\\//g, '/').replace(/&amp;/g, '&');
    const abs = clean.match(/https:\/\/[^\s"'<>\\]+/g) || [];
    for (const m of abs) report(m.replace(/[)\]};,]+$/, ''));
    const rel = clean.match(/["']([^"']+\.(?:m3u8|mpd)(?:\?[^"']*)?)["']/gi) || [];
    for (const m of rel) report(m.slice(1, -1));
  };

  // fetch: report the request URL, scan small text/JSON replies
  // (player APIs often answer with the manifest URL in JSON).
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

  // XHR: same treatment.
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
              if (typeof this.responseText === 'string') scanText(this.responseText);
            } catch (e) { /* noop */ }
          });
        } catch (e) { /* noop */ }
        return origSend.apply(this, arguments);
      };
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
        report(el.currentSrc || el.src || el.getAttribute('src') || '');
      });
    } catch (e) { /* noop */ }
  };

  const scanPerformance = () => {
    try {
      const entries = performance.getEntriesByType('resource') || [];
      for (const e of entries) report(e && e.name);
    } catch (e) { /* noop */ }
  };

  // Playback nudge: autoplay is allowed by the helper's browser
  // args, but some players wait for a click on a play overlay.
  // One click per play-like control; ad popups it may trigger
  // are denied by the Rust popup policy.
  const nudge = () => {
    try {
      document.querySelectorAll('video').forEach((v) => {
        report(v.currentSrc || v.src || '');
        if (v.paused && (v.currentSrc || v.src)) {
          const p = v.play && v.play();
          if (p && p.catch) p.catch(() => {});
        }
      });
    } catch (e) { /* noop */ }
    if (Date.now() - started < 3000) return;
    try {
      const els = document.querySelectorAll(
        'button, [role="button"], [class*="play" i], [id*="play" i]');
      let clicked = 0;
      els.forEach((el) => {
        if (clicked >= 2 || el.__vtxClicked) return;
        const label = ((el.className || '') + ' ' + (el.id || '') + ' '
          + (el.getAttribute && (el.getAttribute('aria-label') || '')) + ' '
          + (el.textContent || '')).toLowerCase();
        if (!label.includes('play')) return;
        const r = el.getBoundingClientRect && el.getBoundingClientRect();
        if (r && (r.width < 8 || r.height < 8)) return;
        el.__vtxClicked = true;
        clicked += 1;
        try { el.click(); } catch (e) { /* noop */ }
      });
    } catch (e) { /* noop */ }
  };

  scanDom();
  scanPerformance();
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
    scanPerformance();
    scanDom();
    nudge();
    if (Date.now() - started > 40000) clearInterval(timer);
  }, 1200);
  setTimeout(() => { scanPerformance(); scanDom(); nudge(); }, 600);
})();
