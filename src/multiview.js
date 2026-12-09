/* VertexTV multi-view — up to 4 simultaneous streams in #multiview.
 *
 * Public contract (fixed in Phase 0, do not change shape):
 *   window.MultiView.open(items)  items: [{ title, sub, resolve }]
 *                                 resolve: () => Promise<ResolveResult>
 *                                 ResolveResult (snake_case wire shape):
 *                                 { proxy_url, title, stream_type,
 *                                   kind: 'hls'|'dash'|'ts'|'mp4', drm? }
 *   window.MultiView.add(item)    add a tile (opens first if closed)
 *   window.MultiView.close()      destroy every tile, back to the list
 *   window.MultiView.isOpen()     -> boolean (overlay visible)
 * Queue flow (features-round fix — card icons must not open the
 * overlay on the first tap, or multi-tile is unreachable):
 *   add(item, { queue: true })    queue without opening; a floating
 *                                 "Multi-view (N)" pill (bottom-right)
 *                                 shows tiles + queued; tapping it
 *                                 opens with everything queued. The
 *                                 queue clears on open. Queueing while
 *                                 the overlay is already visible adds
 *                                 the tile directly (you are looking
 *                                 at multi-view already).
 *   minimize()                    "Add more": hide the overlay back
 *                                 to the list WITHOUT destroying
 *                                 tiles; the pill reopens them.
 *   show()                        pill tap: open queued items, or
 *                                 restore minimized tiles + queued.
 *   queueCount() / pendingCount() queued only / tiles + queued.
 *   clearQueue()                  drop queued items, keep tiles.
 * Test hooks (not contract): _state() snapshot, _backoffMs retry delays.
 *
 * Design choices (documented for the integrator):
 * - 5th tile: replaces the OLDEST non-focused tile in its slot and
 *   toasts; the focused tile (audio) is never evicted, and the new
 *   tile does not steal focus. open() with >4 items keeps the first 4.
 * - Layouts: '2x2' equal grid, '1p1' one big tile (always tiles[0],
 *   matching the CSS :first-child rule) + small column. With 2 tiles
 *   2x2 is side-by-side full height; 1p1 is big + small side by side.
 *   The Phase-0 CSS only expresses 1p1 for 3 tiles (2 rows), so the
 *   grid template is also set inline from here for the counts CSS
 *   cannot express (1/2/4 tiles, 3-tile 2x2 span). Classes are still
 *   toggled as the contract says; the inline template just refines
 *   them. Integrator may later move this into styles.css.
 * - Audio: exactly one focused tile is unmuted (unless the user muted
 *   it). Click focuses + unmutes; the mute button on a non-focused
 *   tile focuses it unmuted, on the focused tile toggles its mute.
 * - Double-click: in 1p1 swaps the tile into the big slot (and
 *   focuses it); double-clicking the big tile, or any tile in 2x2,
 *   fullscreens that tile (Esc leaves fullscreen only, it does not
 *   also close multi-view).
 * - Quality cap (4 decoders): HLS capLevelToPlayerSize + startLevel 0
 *   + autoLevelCapping at <=720p / <=2.5 Mbps once levels are known;
 *   DASH abr.maxBitrate.video = 2500 kbps, initial 800 kbps; mpegts
 *   and MP4 play as-is (no rendition choice exists).
 * - Recovery-lite per tile: a fatal engine error, resolve failure or
 *   stall re-resolves up to 3x with backoff, then the tile (only the
 *   tile) shows an error with a Retry button. A fatal error arriving
 *   while frames are still advancing is deferred and dropped if
 *   progress continues (same lesson as the main player's overlay bug).
 *   DRM dead ends (non-ClearKey scheme, no keys, no EME) and missing
 *   engine support are non-retryable: re-resolving cannot fix them.
 * - Main player: app.js is expected to close it before add(), but
 *   defensively open()/add() also call VertexPlayer.close() when
 *   VertexPlayer.isPlayerOpen() (or .mini) says it is up, so the two
 *   surfaces never fight over audio/decoders. close() is idempotent
 *   in player.js, so the double-close is harmless.
 * - Queue cap: tiles + queued never exceeds 4. Queueing a 5th
 *   stream toasts and returns false (no silent eviction — eviction
 *   is only the direct add() behaviour while the overlay is up).
 *   The pill's small x clears the queue first; pressed again with
 *   minimized tiles and an empty queue it closes multi-view.
 * - Minimized ("Add more"): tiles PAUSE and mute while hidden, and
 *   the stall watchdog stops — browsing the list to pick more
 *   streams should not burn bandwidth/decoders on 4 hidden live
 *   streams, and a single-stream play started from the list can
 *   never fight multi-view audio. Showing again resumes every
 *   tile (focused tile's audio per its mute state) and closes the
 *   main player first. Trade-off: a paused live tile resumes
 *   behind the live edge / rebuffers briefly; recovery-lite
 *   re-resolves if the resume actually fails. The hidden overlay
 *   is [hidden] (display:none), so it never blocks list clicks;
 *   only the pill itself intercepts taps, in its own corner box.
 * - Keyboard while open (never while typing in a field):
 *   1-4 focus tile, M mute focused, L layout toggle, Esc layered
 *   (fullscreen > picker > exit dialog > request exit).
 *
 * Sportzfy-style redesign (user order 2026-12-09):
 * - enterFromPlayer(): the player's multi-view button enters
 *   directly. The current stream is ADOPTED — the actual #video
 *   element moves into the tile (player.js handoffToMultiView),
 *   engines attached, no re-resolve/rebuffer. Player recovery
 *   keeps owning that tile; multi-view recovery/watchdog skip it.
 *   Every exit restores the element to .player-shell first.
 * - An empty + tile sits beside the tiles whenever tiles < 4
 *   (layout slots = tiles + empty). + opens the "Add stream"
 *   picker: live matches from window.__mvLiveItems (app.js),
 *   "N of 4 added", already-added marked, select adds a tile.
 * - Per-tile server chips (item.servers, selected highlighted);
 *   adopted chips switch through the player ctx/_loadStream.
 * - Per-tile expand-to-single: adopted restores with no restart;
 *   another tile opens the single player (window.__mvPlaySingle
 *   hook from app.js for nav correctness, direct VertexPlayer
 *   fallback) with its servers + selected index.
 * - Exit (toolbar X / Esc / app Back via requestExit) asks:
 *   Close all / Minimize (focused tile to mini player) / Cancel.
 *   close() stays the force-close API (pill x, superseding open).
 * - Items may carry { key, servers: [{label, resolve, ...}],
 *   serverIndex, isLive } alongside the original resolve.
 * - No emoji anywhere — inline SVG icons only, like the rest of the app.
 *   Titles/subs/errors go through textContent, never innerHTML.
 */
(function () {
  'use strict';

  var MAX_TILES = 4;
  var MAX_RETRIES = 3;
  var HLS_CAP_BITRATE = 2500000;
  var HLS_CAP_HEIGHT = 720;
  var DASH_CAP_KBPS = 2500;
  var STALL_MS = 12000;      // no playhead progress -> re-resolve
  var LOAD_STALL_MS = 25000; // resolve/attach never produced a frame

  var ICON = {
    volume: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M11 5 6 9H3v6h3l5 4z" fill="currentColor" stroke="none"/><path d="M15.5 8.5a5 5 0 0 1 0 7"/><path d="M18.4 5.6a9 9 0 0 1 0 12.8"/></svg>',
    muted: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M11 5 6 9H3v6h3l5 4z" fill="currentColor" stroke="none"/><path d="m16 9 5 6M21 9l-5 6"/></svg>',
    close: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" aria-hidden="true"><path d="M18 6 6 18M6 6l12 12"/></svg>',
    expand: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 3H3v5M16 3h5v5M8 21H3v-5M16 21h5v-5"/></svg>',
    retry: '<svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 12a9 9 0 1 1-2.64-6.36"/><path d="M21 3v6h-6"/></svg>',
    spinner: '<svg viewBox="0 0 24 24" width="30" height="30" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="12" r="9" opacity="0.25"/><path d="M21 12a9 9 0 0 0-9-9"><animateTransform attributeName="transform" type="rotate" from="0 12 12" to="360 12 12" dur="0.9s" repeatCount="indefinite"/></path></svg>',
    grid: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="3" y="13.5" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="13.5" width="7.5" height="7.5" rx="1.5"/></svg>',
    plus: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 5v14M5 12h14"/></svg>',
    expandSingle: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 3h6v6M9 21H3v-6M21 3l-7 7M3 21l7-7"/></svg>',
    check: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 6 9 17l-5-5"/></svg>',
  };

  var els = null;          // { root, grid, layoutBtn, closeBtn, addMoreBtn, pill, pillMain, pillLabel, pillClear }
  var wired = false;
  var openState = false;   // a tile session exists (visible or minimized)
  var minimized = false;   // session hidden back to the list ("Add more")
  var queue = [];          // items queued from cards, not yet tiles
  var layout = '2x2';      // '2x2' | '1p1'
  var tiles = [];          // tile objects, DOM order == array order
  var focusedId = null;
  var seq = 0;             // tile age counter (oldest = smallest)
  var watchdog = null;
  var toastTimer = null;
  var pickerOpen = false;
  var exitDialogOpen = false;

  function $(id) { return document.getElementById(id); }

  // Timers that must not hold a headless test process open (no-op in
  // the browser, where setTimeout returns a number).
  function later(fn, ms) {
    var t = setTimeout(fn, ms);
    if (t && typeof t.unref === 'function') t.unref();
    return t;
  }

  function isVisible() {
    return openState && !minimized && !!(els && els.root && !els.root.hidden);
  }

  // The floating pill + toolbar "Add more" button are injected from
  // here (index.html ships only the Phase-0 toolbar shell). Both
  // injections retry on every ensureDom() until their parent exists,
  // so a call before <body> is parsed still lands them later.
  function ensureChrome() {
    if (!els.addMoreBtn) {
      var addMore = document.createElement('button');
      addMore.type = 'button';
      addMore.className = 'btn mv-tool-btn mv-add-more';
      addMore.innerHTML = ICON.plus + '<span>Add more</span>';
      addMore.setAttribute('aria-label', 'Add more streams to multi-view');
      addMore.addEventListener('click', function () { minimize(); });
      els.addMoreBtn = addMore;
    }
    if (!els.addMoreBtn.parentNode && els.layoutBtn && els.layoutBtn.parentNode
        && els.layoutBtn.parentNode.insertBefore) {
      els.layoutBtn.parentNode.insertBefore(els.addMoreBtn, els.layoutBtn);
    }
    if (!els.pill) {
      var pill = document.createElement('div');
      pill.className = 'mv-pill hidden';
      pill.classList.add('hidden');
      pill.id = 'multiviewPill';
      var main = document.createElement('button');
      main.type = 'button';
      main.className = 'mv-pill-main';
      main.innerHTML = ICON.grid;
      var label = document.createElement('span');
      label.className = 'mv-pill-label';
      label.textContent = 'Multi-view (0)';
      main.appendChild(label);
      main.addEventListener('click', function () { show(); });
      var clear = document.createElement('button');
      clear.type = 'button';
      clear.className = 'mv-pill-clear';
      clear.innerHTML = ICON.close;
      clear.addEventListener('click', function () { onPillClear(); });
      pill.appendChild(main);
      pill.appendChild(clear);
      els.pill = pill;
      els.pillMain = main;
      els.pillLabel = label;
      els.pillClear = clear;
    }
    if (!els.pill.parentNode && document.body && document.body.appendChild) {
      document.body.appendChild(els.pill);
    }
    if (!els.emptyTile) {
      var empty = document.createElement('button');
      empty.type = 'button';
      empty.className = 'mv-tile mv-empty-tile';
      empty.setAttribute('aria-label', 'Add a stream to multi-view');
      var plus = document.createElement('span');
      plus.className = 'mv-empty-plus';
      plus.innerHTML = ICON.plus;
      var emptyLabel = document.createElement('span');
      emptyLabel.className = 'mv-empty-label';
      emptyLabel.textContent = 'Add stream';
      empty.appendChild(plus);
      empty.appendChild(emptyLabel);
      empty.addEventListener('click', function () { openPicker(); });
      els.emptyTile = empty;
    }
    if (!els.picker && els.root && els.root.appendChild) {
      var picker = document.createElement('div');
      picker.className = 'mv-picker hidden';
      picker.classList.add('hidden');
      picker.setAttribute('role', 'dialog');
      picker.setAttribute('aria-modal', 'true');
      picker.setAttribute('aria-label', 'Add stream');
      var card = document.createElement('div');
      card.className = 'mv-picker-card';
      var head = document.createElement('div');
      head.className = 'mv-picker-head';
      var headText = document.createElement('div');
      headText.className = 'mv-picker-head-text';
      var pickerTitle = document.createElement('div');
      pickerTitle.className = 'mv-picker-title';
      pickerTitle.textContent = 'Add stream';
      var pickerCount = document.createElement('div');
      pickerCount.className = 'mv-picker-count';
      headText.appendChild(pickerTitle);
      headText.appendChild(pickerCount);
      var pickerClose = document.createElement('button');
      pickerClose.type = 'button';
      pickerClose.className = 'mv-picker-close';
      pickerClose.innerHTML = ICON.close;
      pickerClose.setAttribute('aria-label', 'Close add-stream picker');
      pickerClose.addEventListener('click', function () { closePicker(); });
      head.appendChild(headText);
      head.appendChild(pickerClose);
      var list = document.createElement('div');
      list.className = 'mv-picker-list';
      card.appendChild(head);
      card.appendChild(list);
      picker.appendChild(card);
      picker.addEventListener('click', function (e) {
        if (e.target === picker) closePicker();
      });
      els.root.appendChild(picker);
      els.picker = picker;
      els.pickerList = list;
      els.pickerCount = pickerCount;
    }
    if (!els.exitDialog && els.root && els.root.appendChild) {
      var dialog = document.createElement('div');
      dialog.className = 'mv-exit hidden';
      dialog.classList.add('hidden');
      dialog.setAttribute('role', 'alertdialog');
      dialog.setAttribute('aria-modal', 'true');
      dialog.setAttribute('aria-label', 'Leave multi-view');
      var dCard = document.createElement('div');
      dCard.className = 'mv-exit-card';
      var dTitle = document.createElement('div');
      dTitle.className = 'mv-exit-title';
      dTitle.textContent = 'Leave multi-view?';
      var dBody = document.createElement('div');
      dBody.className = 'mv-exit-body';
      dBody.textContent = 'Close every stream, or keep the focused stream playing in the mini player.';
      var dActions = document.createElement('div');
      dActions.className = 'mv-exit-actions';
      var mkBtn = function (cls, label, fn) {
        var b = document.createElement('button');
        b.type = 'button';
        b.className = 'btn ' + cls;
        b.textContent = label;
        b.addEventListener('click', fn);
        dActions.appendChild(b);
        return b;
      };
      mkBtn('mv-exit-closeall', 'Close all', function () { exitCloseAll(); });
      mkBtn('mv-exit-minimize', 'Minimize', function () { exitMinimize(); });
      mkBtn('mv-exit-cancel', 'Cancel', function () { closeExitDialog(); });
      dCard.appendChild(dTitle);
      dCard.appendChild(dBody);
      dCard.appendChild(dActions);
      dialog.appendChild(dCard);
      dialog.addEventListener('click', function (e) {
        if (e.target === dialog) closeExitDialog();
      });
      els.root.appendChild(dialog);
      els.exitDialog = dialog;
    }
  }

  function pendingCount() { return tiles.length + queue.length; }

  function updatePill() {
    if (!els || !els.pill) return;
    var n = pendingCount();
    els.pillLabel.textContent = 'Multi-view (' + n + ')';
    els.pillMain.setAttribute('aria-label',
      'Open multi-view with ' + n + (n === 1 ? ' stream' : ' streams'));
    els.pillMain.title = 'Open multi-view';
    var clearLabel = queue.length ? 'Clear multi-view queue' : 'Close multi-view';
    els.pillClear.setAttribute('aria-label', clearLabel);
    els.pillClear.title = clearLabel;
    els.pill.classList.toggle('hidden', !(n > 0 && !isVisible()));
  }

  function onPillClear() {
    // First x drops only the queued additions; with nothing queued
    // it dismisses the minimized session entirely.
    if (queue.length) {
      clearQueue();
      toast('Multi-view queue cleared.');
    } else {
      close();
    }
  }

  function ensureDom() {
    if (!els) {
      els = {
        root: $('multiview'),
        grid: $('multiviewGrid'),
        layoutBtn: $('multiviewLayoutBtn'),
        closeBtn: $('multiviewClose'),
        addMoreBtn: null, pill: null, pillMain: null, pillLabel: null, pillClear: null,
        emptyTile: null, picker: null, pickerList: null, pickerCount: null, exitDialog: null,
      };
    }
    if (els.root && !wired) {
      wired = true;
      if (els.closeBtn) els.closeBtn.addEventListener('click', function () { requestExit(); });
      if (els.layoutBtn) els.layoutBtn.addEventListener('click', function () { toggleLayout(); });
      document.addEventListener('keydown', onKeydown);
    }
    if (els.root && els.grid) {
      ensureChrome();
      updatePill();
    }
    return els.root && els.grid ? els : null;
  }

  function toast(msg) {
    var el = $('toast');
    if (!el) return;
    el.textContent = msg;
    el.classList.remove('hidden');
    clearTimeout(toastTimer);
    toastTimer = later(function () { el.classList.add('hidden'); }, 3200);
  }

  function cleanMsg(e) {
    var raw = (e && e.message ? e.message : String(e || 'Stream failed'))
      .replace(/https?:\/\/\S+/g, '').replace(/\s+/g, ' ').trim();
    return (raw.slice(0, 120) || 'Stream failed');
  }

  // Copied from player.js: ClearKey kid/key hex -> base64url for
  // dash.js protection data (org.w3.clearkey). Keys are memory-only,
  // never logged, never put in the DOM.
  function hexToB64url(hex) {
    var bytes = new Uint8Array(hex.length / 2);
    for (var i = 0; i < bytes.length; i++) bytes[i] = parseInt(hex.substr(i * 2, 2), 16);
    var bin = '';
    bytes.forEach(function (b) { bin += String.fromCharCode(b); });
    return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  }

  function loadVendor(kind) {
    if (typeof window.__loadVendor === 'function') return window.__loadVendor(kind);
    var global = { hls: 'Hls', dash: 'dashjs', mpegts: 'mpegts' }[kind];
    return window[global]
      ? Promise.resolve(window[global])
      : Promise.reject(new Error('Playback engine unavailable'));
  }

  function closeMainPlayer() {
    var p = window.VertexPlayer;
    if (p && p._mvAdopted) return; // adopted tile owns the element
    if (p && typeof p.close === 'function'
        && ((typeof p.isPlayerOpen === 'function' && p.isPlayerOpen()) || p.mini)) {
      try { p.close(); } catch (_) { /* multi-view still opens */ }
    }
  }

  /* ------------------------------ tiles ------------------------------ */

  function focusedTile() {
    for (var i = 0; i < tiles.length; i++) if (tiles[i].id === focusedId) return tiles[i];
    return tiles[0] || null;
  }

  function makeTile(item) {
    var tile = {
      id: ++seq, seq: seq, item: item,
      title: item.title || 'Stream', sub: item.sub || '',
      el: null, video: null, statusEl: null, statusText: null,
      spinnerEl: null, retryBtn: null, muteBtn: null, titleEl: null,
      engine: null, kind: null, gen: 0, retries: 0,
      adopted: !!item.adopted, key: item.key || null,
      chipsEl: null, pausedByUser: false,
      status: 'loading', userMuted: false, hasPlayed: false,
      lastTime: 0, lastProgressAt: 0, loadStartedAt: 0,
      retryTimer: null, deferTimer: null,
    };

    var el = document.createElement('div');
    el.className = 'mv-tile';
    el.dataset.tileId = String(tile.id);
    tile.el = el;

    // Adopted tile: the player's actual #video element moves in
    // (engines attached, playback uninterrupted). Other tiles get
    // a fresh element. appendChild performs the move.
    var video = (tile.adopted && item.video) ? item.video : document.createElement('video');
    video.setAttribute('playsinline', '');
    if (tile.adopted) {
      tile.pausedByUser = !!video.paused;
      tile.hasPlayed = (video.readyState || 0) >= 2;
    } else {
      video.muted = true; // every tile starts muted; applyAudio unmutes one
    }
    tile.video = video;
    el.appendChild(video);

    var status = document.createElement('div');
    status.className = 'mv-tile-empty';
    status.style.zIndex = '2';
    status.style.background = 'rgba(0,0,0,.45)';
    status.style.flexDirection = 'column';
    status.style.gap = '10px';
    status.style.color = '#fff';
    var spinner = document.createElement('span');
    spinner.innerHTML = ICON.spinner;
    spinner.style.display = 'inline-flex';
    var text = document.createElement('span');
    var retry = document.createElement('button');
    retry.type = 'button';
    retry.innerHTML = ICON.retry + '<span>Retry</span>';
    retry.setAttribute('aria-label', 'Retry stream');
    retry.style.display = 'none';
    retry.style.alignItems = 'center';
    retry.style.gap = '7px';
    retry.style.padding = '8px 16px';
    retry.style.border = '1px solid rgba(255,255,255,.4)';
    retry.style.borderRadius = '999px';
    retry.style.background = 'rgba(255,255,255,.14)';
    retry.style.color = '#fff';
    retry.style.fontSize = '13px';
    retry.style.fontWeight = '700';
    retry.style.cursor = 'pointer';
    retry.addEventListener('click', function (e) {
      e.stopPropagation();
      tile.retries = 0;
      if (tile.adopted) {
        // Player owns adopted recovery; Retry is its error-card
        // Retry (fresh resolve for the current server).
        setStatus(tile, 'loading', 'Reconnecting…');
        var vp = window.VertexPlayer;
        if (vp && typeof vp.retryFromMultiView === 'function') vp.retryFromMultiView();
        return;
      }
      loadTile(tile);
    });
    status.appendChild(spinner);
    status.appendChild(text);
    status.appendChild(retry);
    el.appendChild(status);
    tile.statusEl = status;
    tile.spinnerEl = spinner;
    tile.statusText = text;
    tile.retryBtn = retry;

    var bar = document.createElement('div');
    bar.className = 'mv-tile-bar';
    var titleEl = document.createElement('span');
    titleEl.className = 'mv-tile-title';
    paintTitle(tile, titleEl);
    tile.titleEl = titleEl;
    bar.appendChild(titleEl);

    tile.muteBtn = tileButton(ICON.muted, 'Mute or unmute tile', function () { toggleMute(tile); });
    bar.appendChild(tile.muteBtn);
    bar.appendChild(tileButton(ICON.expandSingle, 'Expand to single player', function () { expandTile(tile); }));
    bar.appendChild(tileButton(ICON.expand, 'Fullscreen tile', function () { fullscreenTile(tile); }));
    bar.appendChild(tileButton(ICON.close, 'Close tile', function () { removeTile(tile); }));
    el.appendChild(bar);

    var chips = document.createElement('div');
    chips.className = 'mv-chips';
    tile.chipsEl = chips;
    el.appendChild(chips);
    paintChips(tile);
    if (tile.adopted) {
      if (item.error) setStatus(tile, 'error', item.error);
      else setStatus(tile, tile.hasPlayed ? 'playing' : 'loading',
        tile.hasPlayed ? null : 'Loading…');
    }

    el.addEventListener('click', function () {
      tile.pausedByUser = false; // a deliberate tap resumes an adopted pause
      focusTile(tile);
    });
    el.addEventListener('dblclick', function () { onTileDblClick(tile); });

    video.addEventListener('playing', function () {
      tile.hasPlayed = true;
      tile.retries = 0;
      tile.lastProgressAt = Date.now();
      tile.lastTime = video.currentTime || 0;
      setStatus(tile, 'playing');
    });
    video.addEventListener('timeupdate', function () {
      var t = video.currentTime || 0;
      if (t > tile.lastTime + 0.25) {
        tile.lastTime = t;
        tile.lastProgressAt = Date.now();
        if (tile.status === 'playing') tile.retries = 0;
      }
    });
    video.addEventListener('waiting', function () {
      if (!tile.hasPlayed && tile.status === 'playing') setStatus(tile, 'loading', 'Buffering…');
    });
    video.addEventListener('error', function () {
      if (tile.adopted) return; // player recovery owns the adopted element
      // MSE engines report through their own events; the native
      // element error is the fatal signal for mp4 / native HLS.
      if (tile.kind === 'mp4' || tile.kind === 'native') onFatal(tile, 'Stream failed to load');
    });

    return tile;
  }

  function paintTitle(tile, titleEl) {
    titleEl.textContent = tile.sub ? tile.title + '  ·  ' + tile.sub : tile.title;
  }

  function serverIndexOf(tile) {
    if (tile.adopted) {
      var vp = window.VertexPlayer;
      if (vp && vp.ctx && vp.ctx.streamIndex != null) return vp.ctx.streamIndex;
    }
    return tile.item.serverIndex || 0;
  }

  // Server chips: every server for the match/channel, selected
  // highlighted. Rebuilt on paint (few chips; labels/health move
  // with failover and latency re-sorts on the adopted tile).
  function paintChips(tile) {
    if (!tile.chipsEl) return;
    var servers = Array.isArray(tile.item.servers) ? tile.item.servers : [];
    tile.chipsEl.style.display = servers.length ? '' : 'none';
    while (tile.chipsEl.children && tile.chipsEl.children.length) {
      tile.chipsEl.removeChild(tile.chipsEl.children[0]);
    }
    if (tile.chipsEl.replaceChildren) tile.chipsEl.replaceChildren();
    var selected = serverIndexOf(tile);
    servers.forEach(function (srv, i) {
      var chip = document.createElement('button');
      chip.type = 'button';
      chip.className = 'mv-chip' + (i === selected ? ' active' : '')
        + (srv && srv.available === false ? ' is-offline' : '');
      if (i === selected) chip.classList.add('active');
      chip.textContent = (srv && srv.label) || ('Server ' + (i + 1));
      chip.setAttribute('aria-label', 'Switch to ' + chip.textContent);
      chip.setAttribute('aria-pressed', i === selected ? 'true' : 'false');
      chip.addEventListener('click', function (e) {
        e.stopPropagation();
        switchServer(tile, i);
      });
      chip.addEventListener('dblclick', function (e) { e.stopPropagation(); });
      tile.chipsEl.appendChild(chip);
    });
  }

  function switchServer(tile, i) {
    var servers = Array.isArray(tile.item.servers) ? tile.item.servers : [];
    var srv = servers[i];
    if (!srv) return false;
    if (i === serverIndexOf(tile)) return true;
    if (srv.available === false) {
      toast('“' + (srv.label || 'Server') + '” has no stream URL in the feed right now.');
      return false;
    }
    tile.pausedByUser = false;
    if (tile.adopted) {
      // Through the player ctx/_loadStream so its state (and the
      // chip highlight, read back from ctx) stays in sync.
      var vp = window.VertexPlayer;
      var ok = vp && typeof vp.switchServerForMultiView === 'function'
        && vp.switchServerForMultiView(i);
      if (!ok) toast('Could not switch server right now.');
      paintChips(tile);
      return !!ok;
    }
    tile.item.serverIndex = i;
    tile._directServer = true;
    tile.retries = 0;
    paintChips(tile);
    loadTile(tile);
    return true;
  }

  function tileButton(icon, label, onClick) {
    var btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'mv-tile-btn';
    btn.innerHTML = icon;
    btn.setAttribute('aria-label', label);
    btn.addEventListener('click', function (e) { e.stopPropagation(); onClick(); });
    btn.addEventListener('dblclick', function (e) { e.stopPropagation(); });
    return btn;
  }

  function setStatus(tile, status, msg) {
    tile.status = status;
    if (status === 'playing') {
      tile.statusEl.style.display = 'none';
      return;
    }
    tile.statusEl.style.display = 'grid';
    tile.spinnerEl.style.display = status === 'error' ? 'none' : 'inline-flex';
    tile.retryBtn.style.display = status === 'error' ? 'inline-flex' : 'none';
    tile.statusText.textContent = msg || (status === 'error' ? 'Stream unavailable' : 'Loading…');
  }

  /* ------------------------------ audio / focus ------------------------------ */

  function safePlay(tile) {
    if (minimized) return; // hidden tiles stay paused until show()
    if (tile.pausedByUser) return; // adopted stream the user had paused
    var v = tile.video;
    if (!tile.adopted && !tile.engine && !v.src) return;
    var p;
    try { p = v.play(); } catch (_) { return; }
    if (p && typeof p.catch === 'function') {
      p.catch(function () {
        // Autoplay policy refused sound: fall back to muted playback
        // and say so in the mute icon instead of a frozen tile.
        if (!v.muted) {
          v.muted = true;
          tile.userMuted = true;
          paintMute(tile);
          var again;
          try { again = v.play(); } catch (_) { return; }
          if (again && typeof again.catch === 'function') again.catch(function () {});
        }
      });
    }
  }

  function paintMute(tile) {
    var audible = tile === focusedTile() && !tile.userMuted && !tile.video.muted;
    tile.muteBtn.innerHTML = audible ? ICON.volume : ICON.muted;
    tile.muteBtn.setAttribute('aria-label', audible ? 'Mute tile' : 'Unmute tile');
  }

  function applyAudio() {
    var focus = focusedTile();
    tiles.forEach(function (tile) {
      // Minimized: everything muted (pause happens in minimize());
      // the focused tile's audio returns on show().
      tile.video.muted = minimized || !(tile === focus && !tile.userMuted);
      paintMute(tile);
      if (tile === focus) safePlay(tile);
    });
  }

  function focusTile(tile) {
    if (tiles.indexOf(tile) === -1) return;
    focusedId = tile.id;
    tiles.forEach(function (t) { t.el.classList.toggle('focused', t === tile); });
    applyAudio();
  }

  function toggleMute(tile) {
    if (tile !== focusedTile()) {
      tile.userMuted = false;
      focusTile(tile);
      return;
    }
    tile.userMuted = !tile.userMuted;
    applyAudio();
  }

  /* ------------------------------ layout ------------------------------ */

  function applyLayout() {
    if (!els) return;
    // Slots = tiles + the empty + tile (shown whenever tiles < 4
    // and a session is visible).
    var showEmpty = openState && !minimized && tiles.length < MAX_TILES && !!els.emptyTile;
    if (showEmpty) els.grid.appendChild(els.emptyTile); // always last
    else if (els.emptyTile && els.emptyTile.parentNode) {
      els.emptyTile.parentNode.removeChild(els.emptyTile);
    }
    var n = tiles.length + (showEmpty ? 1 : 0);
    els.grid.classList.toggle('mv-layout-2x2', layout === '2x2');
    els.grid.classList.toggle('mv-layout-1p1', layout === '1p1');
    if (els.layoutBtn) els.layoutBtn.textContent = layout === '2x2' ? '1+1' : '2x2';
    tiles.forEach(function (tile) {
      tile.el.style.gridRow = '';
      tile.el.style.gridColumn = '';
    });
    if (layout === '1p1' && n > 1 && tiles.length) {
      els.grid.style.gridTemplateColumns = '2fr 1fr';
      els.grid.style.gridTemplateRows = n === 2 ? '1fr' : n === 3 ? '1fr 1fr' : '1fr 1fr 1fr';
      tiles[0].el.style.gridRow = '1 / span ' + (n - 1);
    } else {
      els.grid.style.gridTemplateColumns = n <= 1 ? '1fr' : '1fr 1fr';
      els.grid.style.gridTemplateRows = n <= 2 ? '1fr' : '1fr 1fr';
      // 3 slots: two on top, third bottom-left (the empty + tile
      // or third stream) — no full-width span.
    }
  }

  function toggleLayout() {
    layout = layout === '2x2' ? '1p1' : '2x2';
    applyLayout();
  }

  function onTileDblClick(tile) {
    if (layout === '1p1' && tiles[0] !== tile) {
      // Swap into the big slot: tiles[0] is the big tile by CSS rule.
      tiles.splice(tiles.indexOf(tile), 1);
      tiles.unshift(tile);
      tiles.forEach(function (t) { els.grid.appendChild(t.el); }); // re-order DOM
      applyLayout();
      focusTile(tile);
      return;
    }
    fullscreenTile(tile);
  }

  function fullscreenTile(tile) {
    focusTile(tile);
    try {
      if (document.fullscreenElement) {
        if (document.exitFullscreen) document.exitFullscreen().catch(function () {});
        return;
      }
      var target = tile.el.requestFullscreen ? tile.el : els.root;
      if (target && target.requestFullscreen) {
        var p = target.requestFullscreen();
        if (p && typeof p.catch === 'function') p.catch(function () {});
      }
    } catch (_) { /* fullscreen is best-effort (WebKitGTK quirks) */ }
  }

  /* ------------------------------ engines ------------------------------ */

  function destroyEngine(tile) {
    if (tile.adopted) return; // player engine/element: never torn down here
    var eng = tile.engine;
    tile.engine = null;
    tile.kind = null;
    if (eng) {
      try {
        if (eng.kind === 'hls') eng.inst.destroy();
        else if (eng.kind === 'dash') eng.inst.reset();
        else if (eng.kind === 'mpegts') eng.inst.destroy();
      } catch (_) { /* already gone */ }
    }
    try { tile.video.pause(); } catch (_) {}
    tile.video.removeAttribute('src');
    try { tile.video.load(); } catch (_) {}
  }

  function attachHls(tile, Hls, url, gen) {
    var v = tile.video;
    if (!Hls || typeof Hls.isSupported !== 'function' || !Hls.isSupported()) {
      if (v.canPlayType && v.canPlayType('application/vnd.apple.mpegurl')) {
        attachNative(tile, url);
        return;
      }
      fail(tile, 'HLS playback is not supported here', gen, true);
      return;
    }
    var hls = new Hls({
      // Main-player Sportzfy-class mapping, halved for 4 tiles:
      // 30 s buffer / 45 MB cap, 16 s live offset, auto start
      // level (720p cap applied on manifest), ABR factors and
      // fragment retries as the main player, no LL chase.
      maxBufferLength: 30,
      maxMaxBufferLength: 60,
      maxBufferSize: 45 * 1000 * 1000,
      backBufferLength: 60,
      liveSyncDuration: 16,
      fragLoadingTimeOut: 15000,
      fragLoadingMaxRetry: 6,
      capLevelToPlayerSize: true,
      startLevel: -1,
      abrBandWidthFactor: 0.9,
      abrBandWidthUpFactor: 0.75,
      lowLatencyMode: false,
      maxLiveSyncPlaybackRate: 1, // 1x lock
    });
    tile.engine = { kind: 'hls', inst: hls };
    tile.kind = 'hls';
    hls.loadSource(url);
    hls.attachMedia(v);
    hls.on(Hls.Events.MANIFEST_PARSED, function () {
      if (gen !== tile.gen) return;
      // Cap ABR at 720p / 2.5 Mbps so 4 tiles stay decodable; pick
      // the highest level under the cap (levels may be any order).
      var cap = -1;
      (hls.levels || []).forEach(function (level, i) {
        var bitrate = level.bitrate || 0;
        var height = level.height || 0;
        if (bitrate <= HLS_CAP_BITRATE && height <= HLS_CAP_HEIGHT
            && (cap === -1 || bitrate > (hls.levels[cap].bitrate || 0))) cap = i;
      });
      if (cap >= 0) {
        hls.autoLevelCapping = cap;
        if (hls.currentLevel > cap || (hls.levels[hls.currentLevel]
            && (hls.levels[hls.currentLevel].bitrate || 0) > HLS_CAP_BITRATE)) {
          hls.nextLevel = cap;
        }
      }
      safePlay(tile);
    });
    hls.on(Hls.Events.ERROR, function (_e, data) {
      if (data && data.fatal && gen === tile.gen) onFatal(tile, 'Stream connection lost');
    });
  }

  function attachDash(tile, dashjs, url, gen, drm) {
    var v = tile.video;
    if (!dashjs || !dashjs.supportsMediaSource || !dashjs.supportsMediaSource()) {
      fail(tile, 'DASH playback is not supported here', gen, true);
      return;
    }
    // ClearKey construction copied from player.js _attachDash: the
    // proxy injects the ClearKey ContentProtection element into the
    // MPD, and priority 0 makes dash.js try the local keys before
    // Widevine (no CDM / license server in this build).
    var scheme = drm && drm.scheme ? String(drm.scheme).toLowerCase() : '';
    var clearkeys = null;
    if (scheme && scheme !== 'clearkey') {
      fail(tile, 'This stream needs ' + (scheme === 'widevine' ? 'Widevine' : scheme)
        + ' DRM, which this build cannot play', gen, true);
      return;
    }
    if (scheme === 'clearkey') {
      clearkeys = {};
      var haveKeys = false;
      (drm.keys || []).forEach(function (pair) {
        if (pair && /^[0-9a-fA-F]{32}$/.test(pair.kid || '') && /^[0-9a-fA-F]{32}$/.test(pair.key || '')) {
          clearkeys[hexToB64url(pair.kid)] = hexToB64url(pair.key);
          haveKeys = true;
        }
      });
      if (!haveKeys) {
        fail(tile, 'Protected stream, but no usable key arrived with it', gen, true);
        return;
      }
      if (typeof navigator.requestMediaKeySystemAccess !== 'function') {
        fail(tile, 'Protected playback is unavailable here (no EME support)', gen, true);
        return;
      }
    }
    var player = dashjs.MediaPlayer().create();
    tile.engine = { kind: 'dash', inst: player };
    tile.kind = 'dash';
    if (clearkeys) {
      player.setProtectionData({ 'org.w3.clearkey': { clearkeys: clearkeys, priority: 0 } });
    }
    if (typeof player.updateSettings === 'function') {
      try {
        player.updateSettings({
          streaming: {
            delay: { liveDelay: 16 },
            buffer: { bufferTimeAtTopQuality: 30, bufferTimeDefault: 20 },
            liveCatchup: { enabled: false }, // 1x lock
            abr: {
              initialBitrate: { video: 800, audio: 128 },
              maxBitrate: { video: DASH_CAP_KBPS },
            },
          },
        });
      } catch (_) { /* defaults stand if a setting name ever drifts */ }
    }
    player.initialize(v, url, false);
    player.on(dashjs.MediaPlayer.events.STREAM_INITIALIZED, function () {
      if (gen === tile.gen) safePlay(tile);
    });
    if (dashjs.MediaPlayer.events.KEY_SYSTEM_SELECTED) {
      player.on(dashjs.MediaPlayer.events.KEY_SYSTEM_SELECTED, function (e) {
        if (e && e.error && gen === tile.gen) {
          fail(tile, 'Protected playback failed in this browser', gen, true);
        }
      });
    }
    player.on(dashjs.MediaPlayer.events.ERROR, function () {
      if (gen === tile.gen) onFatal(tile, 'Stream connection lost');
    });
  }

  function attachMpegTs(tile, mpegts, url, gen) {
    if (!mpegts || !mpegts.isSupported()) {
      fail(tile, 'Raw MPEG-TS is not playable here (no Media Source support)', gen, true);
      return;
    }
    var player = mpegts.createPlayer({
      type: 'mpegts',
      isLive: tile.item.isLive !== false, // sports tiles are live unless told otherwise
      url: url,
    });
    tile.engine = { kind: 'mpegts', inst: player };
    tile.kind = 'ts';
    player.attachMediaElement(tile.video);
    player.load();
    if (mpegts.Events && mpegts.Events.ERROR) {
      player.on(mpegts.Events.ERROR, function () {
        if (gen === tile.gen) onFatal(tile, 'Stream connection lost');
      });
    }
    if (mpegts.Events && mpegts.Events.LOADING_COMPLETE && tile.item.isLive !== false) {
      player.on(mpegts.Events.LOADING_COMPLETE, function () {
        if (gen === tile.gen) onFatal(tile, 'Stream ended');
      });
    }
    safePlay(tile);
  }

  function attachNative(tile, url) {
    tile.engine = null;
    tile.kind = tile.kind === 'mp4' ? 'mp4' : 'native';
    tile.video.src = url;
    safePlay(tile);
  }

  /* ------------------------------ load / recovery-lite ------------------------------ */

  function loadTile(tile) {
    if (tile.adopted) return; // adopted stream never re-resolves here
    var gen = ++tile.gen;
    clearTimeout(tile.retryTimer);
    tile.retryTimer = null;
    clearTimeout(tile.deferTimer);
    tile.deferTimer = null;
    destroyEngine(tile);
    tile.hasPlayed = false;
    tile.lastTime = 0;
    tile.lastProgressAt = 0;
    tile.loadStartedAt = Date.now();
    setStatus(tile, 'loading', tile.retries ? 'Reconnecting…' : 'Loading…');
    applyAudio();

    var resolvedPromise;
    try {
      // After a chip switch (or a recovery retry of a chosen
      // server) resolve THAT server directly; the item resolve
      // (latency race) only picks the initial server.
      var servers = Array.isArray(tile.item.servers) ? tile.item.servers : null;
      var srv = tile._directServer && servers ? servers[tile.item.serverIndex || 0] : null;
      if (srv && typeof srv.resolve === 'function') {
        resolvedPromise = srv._resolved ? Promise.resolve(srv._resolved) : srv.resolve();
      } else {
        resolvedPromise = tile.item.resolve();
      }
    } catch (e) {
      fail(tile, cleanMsg(e), gen, false);
      return;
    }
    Promise.resolve(resolvedPromise).then(function (resolved) {
      if (gen !== tile.gen || tiles.indexOf(tile) === -1) return;
      var url = resolved && (resolved.proxy_url || resolved.url);
      if (!url) {
        fail(tile, 'No playable stream URL arrived', gen, false);
        return;
      }
      if (!tile.item.title && resolved.title) {
        tile.title = resolved.title;
        paintTitle(tile, tile.titleEl);
      }
      // The race may have picked the server: highlight follows.
      var svrs = Array.isArray(tile.item.servers) ? tile.item.servers : null;
      if (svrs && svrs[tile.item.serverIndex || 0]) {
        svrs[tile.item.serverIndex || 0]._resolved = resolved;
      }
      paintChips(tile);
      if (tile.video) tile.video.playbackRate = 1; // live tiles always 1x
      var kind = String(resolved.kind || 'hls').toLowerCase();
      tile.kind = kind;
      if (kind === 'mp4') { attachNative(tile, url); return; }
      var vendor = kind === 'dash' ? 'dash' : kind === 'ts' ? 'mpegts' : 'hls';
      return loadVendor(vendor).then(function (engine) {
        if (gen !== tile.gen || tiles.indexOf(tile) === -1) return;
        if (kind === 'dash') attachDash(tile, engine, url, gen, resolved.drm);
        else if (kind === 'ts') attachMpegTs(tile, engine, url, gen);
        else attachHls(tile, engine, url, gen);
      });
    }).catch(function (e) {
      if (gen === tile.gen) fail(tile, cleanMsg(e), gen, false);
    });
  }

  // Fatal engine error: if frames are still advancing the buffer is
  // covering the failure — defer, and drop it if progress continues.
  function onFatal(tile, msg) {
    if (tile.adopted) return; // player recovery owns it
    if (tiles.indexOf(tile) === -1 || tile.retryTimer) return;
    if (tile.hasPlayed && Date.now() - tile.lastProgressAt < 4000) {
      if (tile.deferTimer) return;
      tile.deferTimer = later(function () {
        tile.deferTimer = null;
        if (tiles.indexOf(tile) !== -1 && Date.now() - tile.lastProgressAt >= 4000) {
          fail(tile, msg, tile.gen, false);
        }
      }, 6000);
      return;
    }
    fail(tile, msg, tile.gen, false);
  }

  function fail(tile, msg, gen, nonRetryable) {
    if (tile.adopted) return;
    if (gen !== tile.gen || tiles.indexOf(tile) === -1) return;
    // A failed chosen server re-resolves fresh on retry, not from
    // the stale cached session that just died.
    var svrs = Array.isArray(tile.item.servers) ? tile.item.servers : null;
    if (svrs && svrs[tile.item.serverIndex || 0]) {
      svrs[tile.item.serverIndex || 0]._resolved = null;
    }
    clearTimeout(tile.deferTimer);
    tile.deferTimer = null;
    destroyEngine(tile);
    if (!nonRetryable && tile.retries < MAX_RETRIES) {
      tile.retries += 1;
      setStatus(tile, 'loading',
        'Reconnecting… (attempt ' + tile.retries + ' of ' + MAX_RETRIES + ')');
      var delays = MultiView._backoffMs;
      var delay = delays[Math.min(tile.retries - 1, delays.length - 1)];
      tile.retryTimer = later(function () {
        tile.retryTimer = null;
        if (tiles.indexOf(tile) !== -1) loadTile(tile);
      }, delay);
      return;
    }
    setStatus(tile, 'error', msg || 'Stream unavailable');
  }

  function startWatchdog() {
    stopWatchdog();
    watchdog = setInterval(function () {
      var now = Date.now();
      tiles.slice().forEach(function (tile) {
        if (tile.adopted) return; // player watchdog owns the adopted tile
        if (tile.retryTimer || tile.status === 'error') return;
        if (tile.hasPlayed && !tile.video.paused && !tile.video.ended
            && tile.lastProgressAt && now - tile.lastProgressAt > STALL_MS) {
          onFatal(tile, 'Stream stalled');
        } else if (!tile.hasPlayed && tile.loadStartedAt
            && now - tile.loadStartedAt > LOAD_STALL_MS) {
          tile.gen++; // abandon the hung resolve/attach
          fail(tile, 'Stream took too long to start', tile.gen, false);
        }
      });
    }, 4000);
    if (watchdog && typeof watchdog.unref === 'function') watchdog.unref();
  }

  function stopWatchdog() {
    if (watchdog) { clearInterval(watchdog); watchdog = null; }
  }

  /* ------------------------------ tile lifecycle ------------------------------ */

  // adoptedMode: 'close' (default) closes the player stream,
  // 'full'/'mini' restore it as the single/mini player, 'detach'
  // leaves the element to the player (takeover paths).
  function teardownTile(tile, adoptedMode) {
    tile.gen++;
    clearTimeout(tile.retryTimer);
    clearTimeout(tile.deferTimer);
    if (tile.adopted) {
      if (adoptedMode !== 'detach') {
        var vp = window.VertexPlayer;
        if (vp && typeof vp.restoreFromMultiView === 'function') {
          vp.restoreFromMultiView(adoptedMode || 'close');
        }
      }
    } else {
      destroyEngine(tile);
    }
    if (tile.el.parentNode) tile.el.parentNode.removeChild(tile.el);
    else if (typeof tile.el.remove === 'function') tile.el.remove();
  }

  function removeTile(tile, keepOpen) {
    var idx = tiles.indexOf(tile);
    if (idx === -1) return;
    var wasFocused = tile.id === focusedId;
    tiles.splice(idx, 1);
    teardownTile(tile);
    if (!tiles.length) {
      if (!keepOpen) close();
      return;
    }
    if (wasFocused) focusTile(tiles[0]);
    applyLayout();
    applyAudio();
    updatePill();
  }

  function insertTile(item, atIndex) {
    var tile = makeTile(item);
    if (atIndex == null || atIndex >= tiles.length) {
      tiles.push(tile);
      els.grid.appendChild(tile.el);
    } else {
      tiles.splice(atIndex, 0, tile);
      var ref = els.grid.children && els.grid.children[atIndex];
      if (ref && els.grid.insertBefore) els.grid.insertBefore(tile.el, ref);
      else els.grid.appendChild(tile.el);
    }
    return tile;
  }

  /* ------------------------------ picker / exit / expand ------------------------------ */

  function liveItems() {
    try {
      var src = window.__mvLiveItems;
      var list = typeof src === 'function' ? src() : src;
      return (Array.isArray(list) ? list : []).filter(validItem);
    } catch (_) { return []; }
  }

  function keyAdded(key) {
    if (!key) return false;
    return tiles.some(function (t) { return t.key === key; })
      || queue.some(function (item) { return item.key === key; });
  }

  function openPicker() {
    if (!isVisible()) return false;
    if (tiles.length >= MAX_TILES) {
      toast('Multi-view is full (' + MAX_TILES + ' streams).');
      return false;
    }
    ensureChrome();
    renderPicker(); // refreshed on every open
    pickerOpen = true;
    if (els.picker) els.picker.classList.remove('hidden');
    return true;
  }

  function closePicker() {
    pickerOpen = false;
    if (els && els.picker) els.picker.classList.add('hidden');
  }

  function renderPicker() {
    if (!els || !els.pickerList) return;
    if (els.pickerCount) {
      els.pickerCount.textContent = tiles.length + ' of ' + MAX_TILES + ' added';
    }
    var list = els.pickerList;
    while (list.children && list.children.length) list.removeChild(list.children[0]);
    if (list.replaceChildren) list.replaceChildren();
    var items = liveItems();
    if (!items.length) {
      var empty = document.createElement('div');
      empty.className = 'mv-picker-empty';
      empty.textContent = 'No live matches right now.';
      list.appendChild(empty);
      return;
    }
    items.forEach(function (item) {
      var added = keyAdded(item.key);
      var row = document.createElement('button');
      row.type = 'button';
      row.className = 'mv-picker-row' + (added ? ' is-added' : '');
      if (added) row.classList.add('is-added');
      row.disabled = added;
      var text = document.createElement('span');
      text.className = 'mv-picker-row-text';
      var title = document.createElement('span');
      title.className = 'mv-picker-row-title';
      title.textContent = item.title || 'Live match';
      var sub = document.createElement('span');
      sub.className = 'mv-picker-row-sub';
      sub.textContent = item.sub || '';
      text.appendChild(title);
      text.appendChild(sub);
      row.appendChild(text);
      if (added) {
        var badge = document.createElement('span');
        badge.className = 'mv-picker-added';
        badge.innerHTML = ICON.check + '<span>Added</span>';
        row.appendChild(badge);
      } else {
        var plus = document.createElement('span');
        plus.className = 'mv-picker-plus';
        plus.innerHTML = ICON.plus;
        row.appendChild(plus);
      }
      row.addEventListener('click', function () {
        if (added || tiles.length >= MAX_TILES) return;
        var tile = insertTile(item);
        applyLayout();
        applyAudio(); // focus/audio stays where it was
        loadTile(tile);
        updatePill();
        renderPicker(); // count + Added marks update in place
        if (tiles.length >= MAX_TILES) closePicker();
      });
      list.appendChild(row);
    });
  }

  function openExitDialog() {
    ensureChrome();
    exitDialogOpen = true;
    if (els.exitDialog) els.exitDialog.classList.remove('hidden');
  }

  function closeExitDialog() {
    exitDialogOpen = false;
    if (els && els.exitDialog) els.exitDialog.classList.add('hidden');
  }

  // Toolbar X / Esc / app Back: layered — picker first, then the
  // exit dialog (Back there cancels), then ask.
  function requestExit() {
    if (!isVisible()) return false;
    if (pickerOpen) { closePicker(); return true; }
    if (exitDialogOpen) { closeExitDialog(); return true; }
    openExitDialog();
    return true;
  }

  function exitCloseAll() {
    closeExitDialog();
    closePicker();
    close();
  }

  // End the session shell without tearing down `keep` (already
  // removed from tiles by the caller): hide overlay, drop the
  // empty tile, stop the watchdog, clear queue/pill.
  function endSessionShell() {
    openState = false;
    minimized = false;
    queue = [];
    focusedId = null;
    closePicker();
    closeExitDialog();
    stopWatchdog();
    if (els) {
      els.root.hidden = true;
      els.grid.style.gridTemplateColumns = '';
      els.grid.style.gridTemplateRows = '';
      if (els.emptyTile && els.emptyTile.parentNode) {
        els.emptyTile.parentNode.removeChild(els.emptyTile);
      }
    }
    try {
      if (document.fullscreenElement && document.exitFullscreen) {
        document.exitFullscreen().catch(function () {});
      }
    } catch (_) {}
    updatePill();
  }

  // Open a tile as the single player. app.js hook keeps nav
  // history correct; the direct fallback keeps multiview usable
  // standalone (tests / no app hook).
  function openSingle(item, mini) {
    if (typeof window.__mvPlaySingle === 'function') {
      window.__mvPlaySingle(item, { mini: !!mini });
      return true;
    }
    var vp = window.VertexPlayer;
    if (!vp || typeof vp.open !== 'function') return false;
    var servers = Array.isArray(item.servers) && item.servers.length
      ? item.servers
      : [{ label: 'Stream', resolve: item.resolve }];
    vp.open({
      title: item.title || 'Stream', sub: item.sub || '',
      isLive: item.isLive !== false,
      streams: servers, streamIndex: item.serverIndex || 0,
      key: item.key || null,
    });
    if (mini && typeof vp._enterMini === 'function') vp._enterMini();
    return true;
  }

  // Expand one tile to the single player; every other tile
  // closes (an adopted other-tile closes its player stream).
  function expandTile(tile) {
    if (tiles.indexOf(tile) === -1) return false;
    var item = tile.item;
    var adopted = tile.adopted;
    tiles.slice().forEach(function (t) {
      if (t !== tile) teardownTile(t);
    });
    tiles = [];
    endSessionShell();
    if (adopted) {
      // Element returns to .player-shell, playback uninterrupted.
      teardownTile(tile, 'full');
    } else {
      teardownTile(tile);
      openSingle(item, false);
    }
    return true;
  }

  // Exit-dialog Minimize: the focused tile continues as the mini
  // player (adopted: no restart; otherwise open single, then
  // enter mini), every other tile closes.
  function exitMinimize() {
    closeExitDialog();
    var focus = focusedTile();
    if (!focus) { close(); return; }
    var item = focus.item;
    var adopted = focus.adopted;
    tiles.slice().forEach(function (t) {
      if (t !== focus) teardownTile(t);
    });
    tiles = [];
    endSessionShell();
    if (adopted) teardownTile(focus, 'mini');
    else {
      teardownTile(focus);
      openSingle(item, true);
    }
  }

  // Player button: enter multi-view directly with the current
  // stream adopted (no restart) beside the empty + tile. Queued
  // items and a minimized session are honoured, not dropped.
  function enterFromPlayer() {
    if (!ensureDom()) return false;
    if (isVisible()) return true;
    var vp = window.VertexPlayer;
    if (!vp || typeof vp.handoffToMultiView !== 'function') return false;
    var ctxKey = vp.ctx && vp.ctx.key;
    if (ctxKey && tiles.some(function (t) { return t.key === ctxKey; })) {
      return show(); // this match is already a tile; just surface it
    }
    if (tiles.length >= MAX_TILES) {
      toast('Multi-view is full (' + MAX_TILES + ' streams) — close a tile first.');
      return true; // stay in the player
    }
    var handoff = vp.handoffToMultiView();
    if (!handoff) return false;
    var wasMinimized = openState && minimized;
    openState = true;
    minimized = false;
    els.root.hidden = false;
    if (!wasMinimized && !tiles.length) layout = '2x2';
    var adoptedTile = insertTile(Object.assign({}, handoff.item, { video: handoff.video }));
    var queued = queue;
    queue = [];
    var created = [];
    var dropped = 0;
    queued.forEach(function (item) {
      if (tiles.length < MAX_TILES) created.push(insertTile(item));
      else dropped++;
    });
    if (dropped) toast('Multi-view is full — ' + dropped + ' queued stream(s) dropped.');
    if (typeof vp.setMultiViewSuspended === 'function') vp.setMultiViewSuspended(false);
    focusedId = adoptedTile.id;
    tiles.forEach(function (t) { t.el.classList.toggle('focused', t === adoptedTile); });
    applyLayout();
    applyAudio();
    tiles.forEach(safePlay); // resume minimized tiles; adopted keeps playing
    startWatchdog();
    created.forEach(loadTile);
    paintChips(adoptedTile);
    updatePill();
    return true;
  }

  /* ------------------------------ public API ------------------------------ */

  function validItem(item) {
    return !!item && typeof item.resolve === 'function';
  }

  function open(items) {
    if (!ensureDom()) return false;
    var list = (Array.isArray(items) ? items : [items]).filter(validItem).slice(0, MAX_TILES);
    if (!list.length) return false;
    closePicker();
    closeExitDialog();
    tiles.slice().forEach(function (t) { teardownTile(t); });
    tiles = [];
    closeMainPlayer();
    queue = []; // an explicit open supersedes anything queued
    minimized = false;
    focusedId = null;
    layout = '2x2';
    openState = true;
    els.root.hidden = false;
    var created = list.map(function (item) { return insertTile(item); });
    focusTile(created[0]);
    applyLayout();
    startWatchdog();
    created.forEach(loadTile);
    updatePill();
    return true;
  }

  function queueItem(item) {
    if (pendingCount() >= MAX_TILES) {
      toast('Multi-view is full (' + MAX_TILES + ' streams) — open it and close a tile first.');
      return false;
    }
    queue.push(item);
    updatePill();
    return true;
  }

  function clearQueue() {
    if (!queue.length) return false;
    queue = [];
    updatePill();
    return true;
  }

  // "Add more": hide the overlay, keep the tiles. Paused + muted
  // while hidden (see header); the pill is the way back.
  function minimize() {
    if (!ensureDom() || !isVisible()) return false;
    minimized = true;
    closePicker();
    closeExitDialog();
    els.root.hidden = true;
    stopWatchdog();
    var vp = window.VertexPlayer;
    if (vp && typeof vp.setMultiViewSuspended === 'function'
        && tiles.some(function (t) { return t.adopted; })) {
      vp.setMultiViewSuspended(true);
    }
    tiles.forEach(function (tile) {
      tile.video.muted = true;
      try { tile.video.pause(); } catch (_) {}
      paintMute(tile);
    });
    try {
      if (document.fullscreenElement && document.exitFullscreen) {
        document.exitFullscreen().catch(function () {});
      }
    } catch (_) {}
    updatePill();
    return true;
  }

  // Pill tap / restore: queued items become tiles (queue clears),
  // minimized tiles resume. Also the queue-only entry point.
  function show() {
    if (!ensureDom()) return false;
    if (isVisible()) return true;
    if (!openState) {
      if (!queue.length) return false;
      var items = queue.slice();
      queue = [];
      return open(items); // open() closes the main player
    }
    closeMainPlayer();
    minimized = false;
    els.root.hidden = false;
    var vp = window.VertexPlayer;
    if (vp && typeof vp.setMultiViewSuspended === 'function') {
      vp.setMultiViewSuspended(false);
    }
    var queued = queue;
    queue = [];
    var created = queued.map(function (item) { return insertTile(item); });
    // Fresh stall windows: hidden time must not count as a stall.
    var now = Date.now();
    tiles.forEach(function (tile) {
      tile.lastProgressAt = now;
      if (!tile.hasPlayed) tile.loadStartedAt = now;
    });
    applyLayout();
    applyAudio();
    tiles.forEach(safePlay); // resume every tile, not just focused
    startWatchdog();
    created.forEach(loadTile);
    updatePill();
    return true;
  }

  function add(item, options) {
    if (!validItem(item)) return false;
    if (!ensureDom()) return false;
    // Card flow: queue without opening. While the overlay is up
    // there is nothing to queue for — add the tile directly.
    if (options && options.queue && !isVisible()) return queueItem(item);
    if (!openState) {
      // Direct add with a queue pending opens the queued set plus
      // this item, instead of silently dropping the queue.
      if (queue.length >= MAX_TILES) {
        toast('Multi-view is full (' + MAX_TILES + ' streams) — open it and close a tile first.');
        return false;
      }
      return open(queue.concat(item)); // open() closes the main player
    }
    if (minimized) show(); // restore + consume queue, then add below
    closeMainPlayer();
    if (tiles.length >= MAX_TILES) {
      // Replace the oldest non-focused tile in its slot; audio and
      // the big slot (unless it is the victim) stay put.
      var focus = focusedTile();
      var victim = null;
      tiles.forEach(function (tile) {
        if (tile !== focus && (!victim || tile.seq < victim.seq)) victim = tile;
      });
      var slot = tiles.indexOf(victim);
      toast('Multi-view is full — replaced “' + victim.title + '”');
      removeTile(victim, true);
      var replaced = insertTile(item, slot);
      applyLayout();
      applyAudio();
      loadTile(replaced);
      updatePill();
      return true;
    }
    var tile = insertTile(item);
    applyLayout();
    applyAudio();
    loadTile(tile);
    updatePill();
    return true;
  }

  function close() {
    if (!openState && !tiles.length && !queue.length) {
      if (els && els.root) els.root.hidden = true;
      updatePill();
      return false;
    }
    openState = false;
    minimized = false;
    queue = [];
    closePicker();
    closeExitDialog();
    stopWatchdog();
    tiles.slice().forEach(function (t) { teardownTile(t); });
    tiles = [];
    focusedId = null;
    if (els) {
      els.root.hidden = true;
      els.grid.style.gridTemplateColumns = '';
      els.grid.style.gridTemplateRows = '';
      if (els.emptyTile && els.emptyTile.parentNode) {
        els.emptyTile.parentNode.removeChild(els.emptyTile);
      }
    }
    try {
      if (document.fullscreenElement && document.exitFullscreen) {
        document.exitFullscreen().catch(function () {});
      }
    } catch (_) {}
    updatePill();
    return true;
  }

  // Overlay visible right now. A minimized session (tiles kept,
  // pill showing) is NOT open: Back keys etc. belong to the list.
  function isOpen() {
    return isVisible();
  }

  /* ------------------------------ keyboard ------------------------------ */

  function isTyping(e) {
    var t = e.target;
    if (!t) return false;
    var tag = (t.tagName || '').toUpperCase();
    return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || !!t.isContentEditable;
  }

  function onKeydown(e) {
    if (!isOpen() || isTyping(e) || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === 'Escape') {
      // Layered: fullscreen (browser owns Esc) > picker > exit
      // dialog (Esc cancels) > request exit (dialog asks).
      if (document.fullscreenElement) return;
      e.preventDefault();
      requestExit();
    } else if (pickerOpen || exitDialogOpen) {
      return; // tiles behind a layer do not take keys
    } else if (e.key >= '1' && e.key <= '4') {
      var tile = tiles[Number(e.key) - 1];
      if (tile) { e.preventDefault(); tile.pausedByUser = false; focusTile(tile); }
    } else if (e.key === 'm' || e.key === 'M') {
      var focus = focusedTile();
      if (focus) { e.preventDefault(); toggleMute(focus); }
    } else if (e.key === 'l' || e.key === 'L') {
      e.preventDefault();
      toggleLayout();
    }
  }

  var MultiView = {
    open: open,
    close: close,
    add: add,
    isOpen: isOpen,
    minimize: minimize,
    show: show,
    enterFromPlayer: enterFromPlayer,
    requestExit: requestExit,
    openPicker: openPicker,
    closePicker: closePicker,
    // Player hooks (adopted tile): status mirror, takeover when a
    // new single stream supersedes it, media-key focus check.
    _adoptedFocused: function () {
      var f = focusedTile();
      return !!(f && f.adopted);
    },
    _adoptedStatus: function (kind, msg) {
      var tile = null;
      tiles.forEach(function (t) { if (t.adopted) tile = t; });
      if (!tile) return;
      if (kind === 'servers') { paintChips(tile); return; }
      if (kind === 'error') {
        tile.hasPlayed = false;
        setStatus(tile, 'error', msg || 'Stream unavailable');
        paintChips(tile);
        return;
      }
      if (kind === 'loading') {
        if (tile.status !== 'error') setStatus(tile, 'loading', msg || 'Loading…');
        paintChips(tile);
        return;
      }
      if (kind === 'playing') {
        tile.hasPlayed = true;
        if (tile.status !== 'playing') setStatus(tile, 'playing');
        paintChips(tile);
      }
    },
    _adoptedTakenOver: function () {
      var tile = null;
      tiles.forEach(function (t) { if (t.adopted) tile = t; });
      if (!tile) return;
      var wasFocused = tile.id === focusedId;
      tiles.splice(tiles.indexOf(tile), 1);
      teardownTile(tile, 'detach'); // player reclaims the element
      if (!tiles.length) {
        if (openState) close();
        return;
      }
      if (wasFocused) focusTile(tiles[0]);
      applyLayout();
      applyAudio();
      updatePill();
    },
    clearQueue: clearQueue,
    queueCount: function () { return queue.length; },
    pendingCount: pendingCount,
    // Test hooks (player.js exposes the same kind of internals):
    _backoffMs: [1000, 2500, 5000],
    _state: function () {
      var focus = focusedTile();
      return {
        open: isOpen(),
        minimized: minimized,
        queue: queue.map(function (item) { return item.title || 'Stream'; }),
        queueCount: queue.length,
        pillCount: pendingCount(),
        pillVisible: !!(els && els.pill && !els.pill.classList.contains('hidden')),
        layout: layout,
        pickerOpen: pickerOpen,
        exitDialogOpen: exitDialogOpen,
        emptyTile: !!(els && els.emptyTile && els.emptyTile.parentNode === els.grid),
        tiles: tiles.map(function (tile) {
          return {
            title: tile.title, sub: tile.sub, kind: tile.kind,
            key: tile.key, adopted: tile.adopted,
            serverIndex: serverIndexOf(tile),
            servers: (Array.isArray(tile.item.servers) ? tile.item.servers : [])
              .map(function (srv) { return (srv && srv.label) || 'Server'; }),
            status: tile.status, retries: tile.retries,
            focused: tile === focus, muted: !!tile.video.muted,
            paused: !!tile.video.paused,
            userMuted: tile.userMuted,
          };
        }),
      };
    },
  };

  window.MultiView = MultiView;
})();
