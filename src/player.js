// VertexTV — player.
// Behaviour ported from AniStation v0.5.2's player (src/player.js,
// player.css — read line by line, copied, not redesigned):
//   - two bars: the app #topbar stays above the player (trimmed in
//     player mode), the in-player .p-top/.p-bottom are FULLY
//     transparent chrome with hardcoded-white 44x44 buttons
//   - left-click on the video NEVER pauses and NEVER fullscreens; it
//     toggles ALL chrome (top + bottom bars together); mouse move or
//     a click brings it back; 3 s idle hides it on its own
//   - Space / K = pause / resume (bottom button is the other control)
//   - F / maximise hides the app title bar in the player only; other
//     pages keep their title bar
//   - NO centre play/pause circle — paused shows just the video frame
//   - NO native title tooltips anywhere (solid black boxes in
//     WebKitGTK) — aria-labels only; no right-click clean mode
//   - settings sheet: top-right Liquid Glass panel + shared
//     #pSheetPop submenu boxes (Quality / Server / Aspect / Speed),
//     collapsible keyboard shortcuts, diagnostics footer
//   - VLC speed keys (+ / - 0.25x, [ / ] 0.1x, 0.25–4x, one shared
//     toast), T time overlay, S stop (back to the list), wheel volume
//     over the video (gated to discrete notches — touchpads ignored),
//     double-click left/right third seeks ±10 s on VOD (highlights)
//     only, centre double-click = fullscreen
//   - A-key aspect-ratio cycling (fullscreen only, 16:10 first),
//     video-element resizing per ratio (16:9 = contain, no scorebug
//     crop), mini player (clean floating box: play/pause, title, expand,
//     close only — no seekbar/chrome; draggable, position remembered)
//   - Deliberately NOT ported: subtitles/CC and skip intro/outro
//     (sports streams carry neither), resume and auto-next (no
//     episodes; live has no position), download, hold-to-2x (live
//     cannot fast-forward), speed reset to 1x per stream (VertexTV
//     persists speed by design).
//
// v0.3.1 PLAYER REBUILD (DIVERGENCE-v031.md, P-01–P-10): split the
// merged bar, transparent chrome, AniStation ICO set at stroke 1.75,
// seek row kept visible for live (LIVE label, non-seekable track),
// always-visible volume slider, instant player (the shell opens
// synchronously in the click handler — the latency race runs behind
// the spinner, never gating the shell).
//
// The player knows nothing about events or channels: app.js opens it with
// { title, sub, isLive, streams: [{ label, resolve }] } where resolve()
// returns { proxy_url, title, stream_type } from a Tauri command.
// Stream URLs are runtime data only — never logged, never written to disk.

(function () {
  'use strict';

  const $ = (id) => document.getElementById(id);

  // ONE shared icon set, copied from AniStation's icons.js (P-08):
  // 24x24 viewBox, stroke 1.75, round caps/joins, currentColor,
  // fill="none" — the player buttons are 44x44 transparent, so the
  // glyphs carry their own drop-shadow (CSS .p-btn svg). No text
  // glyphs, no filled play/pause, no second icon system.
  const _svgStroke = (inner) =>
    '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' + inner + '</svg>';
  const SVG = {
    play: _svgStroke('<polygon points="7 4.5 20 12 7 19.5 7 4.5"/>'),
    pause: _svgStroke('<line x1="9" y1="5" x2="9" y2="19"/><line x1="15" y1="5" x2="15" y2="19"/>'),
    volume: _svgStroke('<polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14M15.54 8.46a5 5 0 0 1 0 7.07"/>'),
    volumeOff: _svgStroke('<polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><line x1="23" y1="9" x2="17" y2="15"/><line x1="17" y1="9" x2="23" y2="15"/>'),
    fullscreen: _svgStroke('<path d="M8 3H5a2 2 0 0 0-2 2v3"/><path d="M21 8V5a2 2 0 0 0-2-2h-3"/><path d="M3 16v3a2 2 0 0 0 2 2h3"/><path d="M16 21h3a2 2 0 0 0 2-2v-3"/>'),
    exitFullscreen: _svgStroke('<path d="M8 3v3a2 2 0 0 1-2 2H3"/><path d="M21 8h-3a2 2 0 0 1-2-2V3"/><path d="M3 16h3a2 2 0 0 1 2 2v3"/><path d="M16 21v-3a2 2 0 0 1 2-2h3"/>'),
    gear: _svgStroke('<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/>'),
    gauge: _svgStroke('<path d="M4 14a8 8 0 1 1 16 0"/><line x1="12" y1="14" x2="15.5" y2="9.5"/>'),
    server: _svgStroke('<rect x="2" y="2" width="20" height="8" rx="2" ry="2"/><rect x="2" y="14" width="20" height="8" rx="2" ry="2"/><line x1="6" y1="6" x2="6.01" y2="6"/><line x1="6" y1="18" x2="6.01" y2="18"/>'),
    clock: _svgStroke('<circle cx="12" cy="12" r="10"/><polyline points="12 6 12 12 16 14"/>'),
    chevronLeft: _svgStroke('<polyline points="15 18 9 12 15 6"/>'),
    chevronRight: _svgStroke('<polyline points="9 18 15 12 9 6"/>'),
    chevronDown: _svgStroke('<polyline points="6 9 12 15 18 9"/>'),
    // Mini player uses the picture-in-picture glyph (user order
    // 2026-12-10): PiP itself is removed, mini is the one button.
    mini: _svgStroke('<rect x="2" y="4" width="20" height="16" rx="2"/><rect x="12" y="12" width="8" height="5" rx="1" fill="currentColor" stroke="none"/>'),
    // Multi-view grid — same glyph app.js uses for card/row adds.
    multiview: _svgStroke('<rect x="3" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="3" y="13.5" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="13.5" width="7.5" height="7.5" rx="1.5"/>'),
    close: _svgStroke('<line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/>'),
    check: _svgStroke('<polyline points="20 6 9 17 4 12"/>'),
  };

  // 16 raw bytes, hex-encoded, as unpadded base64url — the JWK form
  // dash.js wants for ClearKey kid -> key pairs.
  function hexToB64url(hex) {
    const bytes = new Uint8Array(hex.length / 2);
    for (let i = 0; i < bytes.length; i++) bytes[i] = parseInt(hex.substr(i * 2, 2), 16);
    let bin = '';
    bytes.forEach((b) => { bin += String.fromCharCode(b); });
    return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  }

  // In-place recovery budget (custom-IPTV drop fix): a fatal engine
  // error first retries in place with backoff (HLS startLoad /
  // recoverMediaError), then escalates to a full re-resolve (fresh
  // proxy session — the same thing Back + reopen does, which is what
  // users were doing by hand) before the error overlay. Attempts are
  // capped AND windowed, so a dead stream still surfaces the overlay
  // instead of reconnecting forever. 60 s of clean playback resets
  // the budget (see _watchdogTick), so a drop an hour in gets a fresh
  // one. Re-resolve escalation only runs for contexts flagged
  // `reconnect` (custom IPTV, single-stream — app.js playIptvItem);
  // multi-server contexts fail over to the next server instead, and
  // the v0.3.2 watchdog ladder is unchanged.
  // Two in-place attempts: a fatal already arrives ~8 s into hls.js's
  // own segment retries (measured, local 403/404/drop fixtures), and
  // each startLoad cycle takes ~13 s to fail again — three attempts
  // pushed the re-resolve past 50 s on the fixture. Two keeps the
  // whole recovery inside ~30 s for the common failure shapes.
  const RECOVER_INPLACE_BACKOFF_MS = [1000, 3000]; // network fatal
  const RECOVER_MEDIA_MAX = 2; // recoverMediaError attempts before escalating
  const RECOVER_RERESOLVE_BACKOFF_MS = [1000, 3000, 8000];
  const RECOVER_WINDOW_MS = 75000; // whole budget must fit in this window
  // Clean-playback budget reset (reconnect-overlay bug, 2026-12-04):
  // the old rule reset the budget only after 60 s since the last
  // recovery NOTE, so a panel dropping the stream every ~25-40 s —
  // each drop recovered, each recovery played fine — accumulated
  // attempts until the error card appeared over live playback
  // (measured: error on the 4th drop at 25 s spacing, 25 s of buffer
  // still ahead). 15 s of CONTINUOUS progress after a recovery is
  // proof it worked and earns a fresh budget; drops closer together
  // than that still accumulate and surface the card.
  const RECOVER_CLEAN_MS = 15000;
  // A re-resolve / failover / error decision made while the buffer is
  // still playing is DEFERRED until the buffer runs low (or data
  // starts flowing again, which cancels it): switching immediately
  // discarded up to 30 s of healthy buffer and painted
  // "Reconnecting…" over advancing frames. The cap bounds how long a
  // pre-resolved session may sit unused.
  const RECOVER_DEFER_MAX_MS = 20000;
  const RECOVER_DEFER_BUFFER_S = 2.5; // execute when buffer ahead <= this
  const ERR_TITLE_DEFAULT = 'This stream could not be played';
  const ERR_BODY_DEFAULT = 'The stream may be offline right now. Try another stream, or pick a different match or channel.';
  const IDLE_MS = 3000; // AniStation: 3 s of no mouse movement auto-hides chrome
  const PREFS_KEY = 'vertex.player.prefs';
  // One-time key migration (v0.4.0 rename), same profile only — see the
  // migrateLegacyKeys note in app.js. The shipped app's fresh webview
  // profile has no legacy keys, so player prefs simply start empty.
  for (const key of ['player.prefs', 'player.keysOpen']) {
    try {
      if (localStorage.getItem('vertex.' + key) === null) {
        const legacy = localStorage.getItem('krira.' + key);
        if (legacy !== null) localStorage.setItem('vertex.' + key, legacy);
      }
    } catch { /* private mode */ }
  }
  // RVX aspect modes (user order 2026-12-10): Fit Screen default
  // (whole video, no cut), Stretch, Crop (the ONLY mode that cuts),
  // then ratio presets — each preset is a box inside the screen and
  // the video fits whole inside it (contain, no cut/zoom).
  const ASPECTS = ['Fit Screen', 'Stretch', 'Crop', '4:3', '16:9', '16:10', '21:9', '32:9', '1:1', '2.35:1', '2.39:1'];
  const normAspect = (v) => ASPECTS.includes(v) ? v : 'Fit Screen'; // migrates old Fit/5:4 prefs
  // Speed chips: the VLC key steps (0.25x / 0.1x) reach 2.5x, 3x, 4x, so
  // the sheet lists them too — the chips and the keys stay in step.
  const SPEEDS = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 1.75, 2, 2.5, 3, 4];
  const SPEED_MIN = 0.25, SPEED_MAX = 4, SPEED_STEP = 0.25, SPEED_FINE = 0.1;

  // Buffer-size preference (Settings > Buffer size, localStorage
  // 'vertex.bufferPref': low | balanced | high). BALANCED is the
  // Sportzfy v32 class mapping (inferred constants from analysis,
  // not exact): ~50 s-class buffer, live offset in the low teens,
  // no low-latency chase. HLS: maxBufferLength 60 capped by
  // maxMaxBufferLength 120 and maxBufferSize 90 MB, backBufferLength
  // 300 so the 5-minute DVR window stays buffered behind the
  // playhead, liveSyncDuration 16 s, startLevel -1 (auto),
  // capLevelToPlayerSize, ABR bandwidth factors 0.9 / 0.75,
  // fragLoadingMaxRetry 6, lowLatencyMode off (regular HLS, no
  // part-chasing). DASH: liveDelay 16, bufferTimeAtTopQuality 50.
  // Low trades cushion for a closer live edge; High trades start
  // latency for a deeper cushion. The DVR/ABR keys are common to
  // every preset — buffer preference must not silently kill the
  // seekbar window. Read at attach time (P._bufferPref), so a
  // settings change applies to the next stream; P.setBufferPref
  // also nudges a running DASH/HLS buffer.
  const BUFFER_PREF_KEY = 'vertex.bufferPref';
  const HLS_COMMON = {
    backBufferLength: 300, // DVR window retention behind playhead
    startLevel: -1, // auto start level
    capLevelToPlayerSize: true,
    abrBandWidthFactor: 0.9,
    abrBandWidthUpFactor: 0.75,
    fragLoadingMaxRetry: 6,
    lowLatencyMode: false, // no low-latency chase
    maxLiveSyncPlaybackRate: 1, // 1x lock: never speed up to chase live edge
  };
  const BUFFER_PRESETS = {
    low: {
      hls: { ...HLS_COMMON, maxBufferLength: 15, maxMaxBufferLength: 30,
        maxBufferSize: 30 * 1000 * 1000, liveSyncDuration: 10 },
      dash: { liveDelay: 8, bufferTimeAtTopQuality: 15, bufferTimeDefault: 10 },
      mpegts: { enableStashBuffer: true, stashInitialSize: 128 * 1024 },
    },
    balanced: {
      hls: { ...HLS_COMMON, maxBufferLength: 60, maxMaxBufferLength: 120,
        maxBufferSize: 90 * 1000 * 1000, liveSyncDuration: 16 },
      dash: { liveDelay: 16, bufferTimeAtTopQuality: 50, bufferTimeDefault: 30 },
      mpegts: null, // no config argument: the v0.4.2 createPlayer call
    },
    high: {
      hls: { ...HLS_COMMON, maxBufferLength: 90, maxMaxBufferLength: 180,
        maxBufferSize: 120 * 1000 * 1000, liveSyncDuration: 24 },
      dash: { liveDelay: 20, bufferTimeAtTopQuality: 60, bufferTimeDefault: 40 },
      mpegts: { enableStashBuffer: true, stashInitialSize: 1024 * 1024 },
    },
  };
  // Timeshift: resuming this close to the live position is not
  // "behind live" in any way the user can see — just play on.
  const BEHIND_LIVE_MIN_S = 4;
  // Sportzfy-style DVR seekbar: the live track shows at most the
  // last 5 minutes of the stream's DVR/timeshift window (HLS
  // playlist window / DASH timeShiftBufferDepth, via _dvrWindow).
  // A server whose window holds less shows that smaller window
  // honestly; under DVR_MIN_S there is nothing useful to seek in,
  // so the track stays pinned at the live edge, disabled.
  const DVR_WINDOW_S = 300;
  const DVR_MIN_S = 10;
  const ZAP_DIGIT_WINDOW_MS = 1500; // digit-entry window for channel numbers

  const fmt = (s) => {
    if (!isFinite(s) || s < 0) s = 0;
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    const sec = Math.floor(s % 60);
    return (h ? h + ':' + String(m).padStart(2, '0') : m) + ':' + String(sec).padStart(2, '0');
  };

  // Zero-padded mm:ss for the DVR seekbar labels ("-02:30 / 05:00":
  // behind-live offset over the displayed window length).
  const fmtClock = (s) => {
    if (!isFinite(s) || s < 0) s = 0;
    const m = Math.floor(s / 60);
    const sec = Math.floor(s % 60);
    return String(m).padStart(2, '0') + ':' + String(sec).padStart(2, '0');
  };

  function prefs() {
    try { return JSON.parse(localStorage.getItem(PREFS_KEY)) || {}; } catch { return {}; }
  }
  function savePrefs(patch) {
    try { localStorage.setItem(PREFS_KEY, JSON.stringify({ ...prefs(), ...patch })); } catch { /* quota: not worth interrupting playback */ }
  }

  // Tauri window controls (decorated window). Guarded: if the window API
  // is unavailable the buttons are hidden and maximise falls back to
  // fullscreen. Never throws.
  function tauriWindow() {
    try { return window.__TAURI__?.window?.getCurrentWindow?.() || null; } catch { return null; }
  }

  const els = {
    root: $('player-root'), shell: null, video: $('video'),
    title: $('p-title'), liveBadge: $('p-live'),
    spinner: $('p-spinner'), stage: $('p-stage'), toastEl: $('p-toast'),
    miniBar: $('p-mini-bar'), miniTitle: $('p-mini-title'),
    miniPlay: $('p-mini-play'),
    miniRestore: $('p-mini-restore'), miniClose: $('p-mini-close'),
    flashL: $('p-flash-l'), flashR: $('p-flash-r'),
    error: $('playerError'), errTitle: $('errTitle'), errBody: $('errBody'), btnRetry: $('btnRetry'), btnSwitchServer: $('btnSwitchServer'), btnBackToList: $('btnBackToList'),
    back: $('p-back'), playBtn: $('p-play'),
    muteBtn: $('p-mute'), vol: $('p-vol'),
    settingsBtn: $('p-settings-top'), fullBtn: $('p-full'),
    aspectBtn: $('p-aspect'),
    miniBtn: $('p-mini'), mvBtn: $('p-multiview'),
    seekRow: $('seekRow'), track: $('p-track'), fill: $('p-fill'), buffer: $('p-buffer'),
    thumb: $('p-thumb'), tip: $('p-tip'),
    time: $('p-time'),
    sheet: $('pSheet'), sheetBody: $('sheetBody'), sheetBackdrop: $('pSheetBackdrop'),
    sheetPop: $('pSheetPop'), sheetClose: $('sheetClose'),
  };
  els.shell = els.root.querySelector('.player-shell');

  // Multi-view adoption (Sportzfy-style, 2026-12-09): the actual
  // #video element moves into a multi-view tile, engines attached,
  // so entering multi-view never re-resolves or rebuffers. While
  // adopted the player root is hidden but the stream is still
  // "open" for recovery/watchdog purposes — _pHidden() is the
  // guard those paths use instead of els.root.hidden. Chrome,
  // keyboard and idle stay root-hidden-gated, so they cannot
  // fight multi-view. See handoffToMultiView/restoreFromMultiView.
  function _pHidden() { return els.root.hidden && !P._mvAdopted; }

  const P = {
    hls: null,
    dash: null,           // dash.js MediaPlayer instance (DASH streams)
    mpegts: null,         // mpegts.js player instance (raw .ts streams, v0.3.3)
    ctx: null,            // { title, sub, isLive, streams, streamIndex }
    levels: null,
    qualityPick: null,    // null = auto, else level index
    qualityPref: 'auto',  // app setting: auto | 1080 | 720 | 480
    forceLow: false,      // app setting
    speed: prefs().speed || 1,
    aspectRatio: normAspect(prefs().aspectRatio),
    menuOpen: false, // settings SHEET open (AniStation sheetOpen)
    _popKind: null, // which submenu box (#pSheetPop) is open, if any
    _fsOn: false, // our own fullscreen flag (AniStation fsOn) — see _toggleFullscreen
    _winMax: false, // live maximised state, re-read by _syncMaximized
    _wheelAcc: 0, // accumulated wheel delta for the volume gate (§5)
    _downAt: 0, // pointerdown time on the video (hold guard for clicks)
    mini: false,          // mini player: floating corner box over the list
    _mvAdopted: false,    // #video currently lives in a multi-view tile
    _mvHome: null,        // { parent, next } slot #video returns to
    _mvSavedMuted: false, // mute pref to restore after multi-view
    _mvSuspended: false,  // multi-view minimized ("Add more"): tile paused on purpose
    _diag: null,          // { tOpen, tManifest, tFirstFrame } per open()
    scrubbing: false,
    pendingSeek: null,
    _gen: 0,
    _failoverTried: null, // Set of stream indexes already tried this open
    _idle: null,
    _stallTimer: null,
    _watchdog: null,       // 2 s interval while a stream is open
    _watchLastTime: 0,     // last currentTime that advanced
    _watchLastBuf: 0,      // last buffered.end that advanced
    _watchLastAdvance: 0,  // performance.now() of the last advance
    _watchTrips: 0,        // stall trips this stream (1 = drop level, 2 = resync, 3 = failover)
    _watchLowRsSince: 0,  // performance.now() when readyState first dropped < 2 mid-play (0 = n/a)
    _autoCapAt: 0,        // performance.now() when an Auto ABR cap was set (0 = none)
    _autoCapLevel: -1,    // level the Auto ABR is capped at while the cap is active
    _tpSamples: [],        // last 3 measured throughputs, bits/s
    _overChrome: false,
    _clickHiddenAt: null, // { x, y } where a click hid the chrome (jitter latch)
    _leavingFullscreen: false,
    _maxTimer: null,
    _toastTimer: null,
    _seekGuard: null,
    _recoverInplace: 0,    // in-place retries used this budget
    _recoverReresolve: 0,  // full re-resolve retries used this budget
    _recoverTimer: null,   // pending backoff timer (one at a time)
    _recoverSince: 0,      // performance.now() the budget window opened
    _recoverLastAt: 0,     // performance.now() of the last recovery action
    _recoveringLoad: false, // next _loadStream is a recovery re-resolve
    _recoverActive: false,  // a recovery is in progress (overlay may paint when stalled)
    _recoverPhase: null,    // 'scheduled' | 'pending' | 'acted' | 'loading' | null
    _recoverBufAt: 0,       // buffered.end when the recovery was noted (data-flow proof)
    _recoverActionAt: 0,    // performance.now() the recovery action ran / load started
    _pendingRecovery: null, // deferred { kind, next, title, body, bufEndAt, deadline, gen }
    _preResolving: false,   // a re-resolve resolve() is in flight (old stream untouched)
    _recoverToken: 0,       // bumped on reset: stale async recovery continuations abort
    _cleanSince: 0,         // performance.now() continuous clean progress began (0 = none)
    _recoverCleanMs: RECOVER_CLEAN_MS, // field so tests can shrink it
    _lastProgressAt: 0,     // performance.now() of the last observed playhead advance
    _lastProgressTime: 0,   // currentTime at that observation
    _watchPrevTime: null,   // previous watchdog tick's currentTime sample
    _watchPrevAt: 0,        // performance.now() of that sample
    _loadInFlight: false,   // _loadStream resolving/attaching, no progress yet
    _loadStartedAt: 0,
    _errorVisible: false,   // own flag (DOM class is not readable in every stub/engine)
    _userPaused: false,     // pause came from the user, not the engine/EOF
    _selfPausedSince: 0,    // performance.now() the element paused itself mid-live
    // Backoff/window values (constants above; a field so tests can
    // shrink them instead of waiting out real seconds).
    _recoverBackoffMs: { inplace: RECOVER_INPLACE_BACKOFF_MS, reresolve: RECOVER_RERESOLVE_BACKOFF_MS },
    _recoverWindowMs: RECOVER_WINDOW_MS,
    _stopping: false,      // intentional teardown: ignore <video> errors
    bufferPref: 'balanced', // Settings buffer size (see BUFFER_PRESETS)
    _attachSeq: 0,         // bumped per attach + teardown: stale vendor-load continuations abort
    _mediaPosAt: 0,        // Date.now() of the last mediaSession position sync (1 s throttle)
    _mediaPosKey: null,    // last position state sent (dedupe identical states)
    _zapDigits: '',        // channel number being typed ('' = none)
    _zapTimer: null,       // digit-entry window timer
    _pausePoint: null,     // { t } live position where the user paused (timeshift)
    _behindLive: false,    // playing behind the live position on purpose (timeshift)
    _dvrSupported: null,   // last DVR seekbar state painted (null = repaint on next paint)
    _behindPaintedS: -1,   // last behind-live second painted (avoid per-frame text writes)
    _badgeDims: '',        // last videoWidth x videoHeight the quality badge painted
    _paintQueued: false,   // a rAF-coalesced _paintTime is already scheduled
    _miniPos: null,        // last clamped mini { x, y } (resize clamp without a rect read)
    _miniSize: null,       // last measured mini { w, h } (drag/resize clamp cache)
    _miniSaveTimer: null,  // debounced mini-position localStorage save (window resize)
    _liveDelayS: 0,        // DASH liveDelay the current stream attached with (live-position maths)
  };

  /* ------------------------------ chrome / idle ------------------------------ */

  // A paused frame keeps its chrome: the controls are the only way back to
  // playback with a mouse, and a hidden cursor over a still picture is a
  // dead end. Playing again hands the picture back to the idle timer.
  P._wake = function (hold) {
    P._clickHiddenAt = null;
    // Already awake (the common pointermove case): the chrome and
    // top bars are already in their shown state, so only the idle
    // timer needs work — no class writes, no top-bar re-sync.
    const wasIdle = els.root.classList.contains('idle');
    if (wasIdle) els.root.classList.remove('idle');
    clearTimeout(P._idle);
    if (wasIdle) P._syncTopBars(); // bars return with the chrome (wake = mouse move)
    if (hold || P._overChrome || P.menuOpen) return; // sheet open: chrome stays up
    P._idle = setTimeout(() => {
      if (!els.video.paused && !P.menuOpen && !P._overChrome) els.root.classList.add('idle');
      P._syncTopBars(); // the same timer hides the top bar too
    }, IDLE_MS);
  };

  P._hideChrome = function (clickPos) {
    clearTimeout(P._idle);
    // A click-hide latches at the click point: the natural mouse
    // jitter right after clicking must not instantly wake the
    // chrome it just hid (that read as "click does not hide").
    // A deliberate move (>10px) still brings everything back.
    P._clickHiddenAt = clickPos || null;
    els.root.classList.add('idle');
    P._syncTopBars();
  };

  // Fullscreen title-bar rule (AniStation syncTopBars, player.js:171-183,
  // re-pointed at the app bar in P-01): hide the APP #topbar iff the
  // player is open AND (true fullscreen OR (window maximised AND idle)).
  // True fullscreen hides IMMEDIATELY on entry — not after the idle
  // timer. A windowed, non-maximised player never hides the bar, and
  // mini mode restores the full bar (the player is a corner box then).
  // The hide is a class on <body>, never on #player-root.
  P._syncTopBars = function () {
    const hide = !els.root.hidden && !P.mini
      && (P._fsOn || (P._winMax && els.root.classList.contains('idle')));
    document.body.classList.toggle('player-top-hidden', hide);
  };

  // Minimal main titlebar in player mode (AniStation syncPlayerTitlebar):
  // while the player is open the app bar stays visible but trimmed
  // (back / forward / refresh, search + theme hidden by CSS,
  // body.player-mode); mini restores the full bar. Called after every
  // open / close / mini transition.
  P._syncPlayerTitlebar = function () {
    document.body.classList.toggle('player-mode', !els.root.hidden && !P.mini);
    P._syncTopBars();
  };

  // Whether the player is open as a full player (not mini) — app.js
  // routes the app-bar maximise button + title-bar double-click to
  // fullscreen only in this state (AniStation app.js pattern).
  P.isPlayerOpen = function () {
    return !els.root.hidden && !P.mini && !P._mvAdopted;
  };

  // Aspect: fullscreen only (windowed always Fit Screen). Button
  // click / A-key cycles modes one by one WITHOUT opening settings;
  // toast names the mode. Settings row list stays as the picker.
  P._applyAspect = function () {
    const r = P._fsOn ? normAspect(P.aspectRatio) : 'Fit Screen';
    els.root.dataset.aspect = r;
    els.root.classList.toggle('fs', P._fsOn);
    if (els.aspectBtn) {
      els.aspectBtn.textContent = r;
      els.aspectBtn.classList.toggle('hidden', !P._fsOn);
    }
    // Multi-view entry: top row beside settings, visible windowed
    // AND fullscreen (user order 2026-12-10); hidden only in mini.
    if (els.mvBtn) els.mvBtn.classList.toggle('hidden', !!P.mini);
  };

  P._cycleAspect = function () {
    if (!P._fsOn) return; // windowed: A does nothing
    const cur = normAspect(P.aspectRatio);
    const next = ASPECTS[(ASPECTS.indexOf(cur) + 1) % ASPECTS.length];
    P.aspectRatio = next;
    savePrefs({ aspectRatio: next });
    P._applyAspect();
    P._toast(next);
    if (P.menuOpen) P._renderMenu();
  };

  P._toast = function (msg, ms) {
    els.toastEl.textContent = msg;
    els.toastEl.classList.remove('speed');
    els.toastEl.classList.add('on');
    clearTimeout(P._toastTimer);
    P._toastTimer = setTimeout(() => els.toastEl.classList.remove('on'), ms || 3200);
  };

  // Speed toast (AniStation speedToast): the SAME toast element as
  // _toast, with the .speed class — big text, 1.4 s. There is no
  // second toast element any more (P-09).
  P._speedToast = function (rate, limit) {
    const t = els.toastEl;
    t.textContent = limit ? rate + '× (' + limit + ')' : rate + '×';
    t.classList.add('speed');
    t.classList.add('on');
    clearTimeout(P._toastTimer);
    P._toastTimer = setTimeout(() => { t.classList.remove('on'); t.classList.remove('speed'); }, 1400);
  };

  P._flash = function (side, text) {
    const node = side === 'right' ? els.flashR : els.flashL;
    node.textContent = text;
    node.classList.remove('go');
    void node.offsetWidth;
    node.classList.add('go');
  };

  P._setStage = function (text) {
    if (!els.stage) return;
    if (text) { els.stage.textContent = text; els.stage.hidden = false; }
    else els.stage.hidden = true;
  };

  /* ------------------------------ open / close ------------------------------ */

  P.open = async function (ctx) {
    // A new single stream supersedes an adopted multi-view tile:
    // multi-view drops the adopted tile (other tiles keep their
    // session), the element comes home, then the open proceeds.
    if (P._mvAdopted) {
      const mv = window.MultiView;
      if (mv && typeof mv._adoptedTakenOver === 'function') {
        try { mv._adoptedTakenOver(); } catch (_) { /* restore below still runs */ }
      }
      P._restoreVideoHome();
      P._mvAdopted = false;
      P._mvSuspended = false;
    }
    P._gen++;
    const gen = P._gen;
    P.ctx = { ...ctx, streamIndex: ctx.streamIndex || 0 };
    P._manualPick = false;
    P._failoverTried = new Set();
    P.qualityPick = null;
    P._tpSamples = [];
    P._watchTrips = 0;
    P._watchLowRsSince = 0;
    P._autoCapAt = 0;
    P._autoCapLevel = -1;
    P._resetRecovery();
    P._userPaused = false;
    P._stopping = false;
    P._resetTimeshift();
    P._zapCancel();
    els.root.hidden = false;
    els.root.classList.remove('idle');
    P.mini = false;
    els.root.classList.remove('mini');
    els.root.classList.remove('dragging');
    P._clearMiniPosInline();
    els.miniBar.hidden = true;
    P._diag = { tOpen: performance.now(), tManifest: 0, tFirstFrame: 0 };
    P._syncMaximized();
    P._applyAspect();
    P._syncPlayerTitlebar(); // trimmed app bar above the player (P-01)
    els.title.textContent = ctx.title || '';
    els.liveBadge.textContent = 'LIVE';
    els.liveBadge.hidden = !ctx.isLive;
    P._hideQualityBadge(); // until the new stream reports its size
    // OS media keys (SMTC / mediaSession): register for this open and
    // name what is playing; close() hands the keys back.
    P._mediaRegister();
    P._mediaUpdate();
    // Live streams have no meaningful seek, but the seek row STAYS
    // visible (P-03): the time label reads LIVE and the track is
    // display-only — hiding the whole row hid the clock too (D-09).
    P._hideError();
    P._lastProgressAt = 0;
    P._lastProgressTime = 0;
    els.spinner.classList.add('on');
    P._setStage('Resolving…');
    els.video.playbackRate = ctx.isLive ? 1 : P.speed; // live always 1x
    P._paintPlay();
    P._paintMute();
    P._paintFullscreen();
    P._startWatchdog();
    // Fastest-server auto-pick (app.js race): the shell is already
    // visible with its spinner; only the attach waits, bounded at
    // 900 ms, for the race winner. A manual server switch during
    // the wait wins over the race; no winner in time (upstream
    // down / all servers failing) attaches the initial pick and
    // failover/error handling proceeds honestly.
    if (ctx.autoPick && P.ctx.streams && P.ctx.streams.length > 1) {
      try {
        const pickP = typeof ctx.autoPick === 'function' ? ctx.autoPick() : ctx.autoPick;
        const winner = await Promise.race([
          Promise.resolve(pickP).catch(() => null),
          new Promise((r) => setTimeout(() => r(null), 900)),
        ]);
        if (gen === P._gen && !P._manualPick && winner) {
          const wi = P.ctx.streams.indexOf(winner);
          if (wi >= 0 && winner.available !== false) P.ctx.streamIndex = wi;
        }
      } catch (_) { /* race is best-effort; initial pick stands */ }
      if (gen !== P._gen) return; // closed while racing
    }
    await P._loadStream(gen);
    if (gen !== P._gen) return; // closed while loading
    P._wake();
  };

  P.close = function () {
    // Closing while adopted (media Stop key, app nav): bring the
    // element home and unhide synchronously so the normal close
    // path below runs; multi-view drops the tile via the hook.
    // (Multi-view's own teardown calls restoreFromMultiView
    // ('close'), which lands here with adoption already cleared.)
    if (P._mvAdopted) {
      const mv = window.MultiView;
      P._restoreVideoHome();
      P._mvAdopted = false;
      P._mvSuspended = false;
      els.root.hidden = false;
      if (mv && typeof mv._adoptedTakenOver === 'function') {
        try { mv._adoptedTakenOver(); } catch (_) { /* close proceeds */ }
      }
    }
    // Already closed (e.g. pointerdown + click both fired): nothing to do.
    if (els.root.hidden && !document.fullscreenElement) return;
    P._gen++;
    // Closing while the player is the fullscreen element hides every node
    // the browser is still presenting, which leaves the whole app black and
    // dead until fullscreen is given back. Hand the screen over first.
    if (document.fullscreenElement === els.root) {
      P._leavingFullscreen = true;
      if (document.exitFullscreen) document.exitFullscreen().catch(() => {});
    }
    P._stopPlayback();
    P._resetRecovery();
    P._zapCancel();
    P._mediaClear(); // hand the OS media keys back to the system
    P._loadInFlight = false;
    P._hideError();
    P.closeMenu();
    els.root.hidden = true;
    clearTimeout(P._idle);
    els.root.classList.remove('idle');
    P.mini = false;
    els.root.classList.remove('mini');
    els.root.classList.remove('dragging');
    P._clearMiniPosInline();
    els.miniBar.hidden = true;
    P._syncPlayerTitlebar(); // full app bar returns
    if (P.onClose) P.onClose();
  };

  P._stopPlayback = function () {
    P._stopping = true;
    // Invalidate any attach still waiting on its vendor script: a
    // close / server switch during the load must not let the stale
    // continuation construct an engine over the new stream.
    P._attachSeq++;
    P._resetTimeshift();
    P._hideQualityBadge();
    if (P._recoverTimer) { clearTimeout(P._recoverTimer); P._recoverTimer = null; }
    P._pendingRecovery = null;
    clearTimeout(P._stallTimer);
    P._stopWatchdog();
    P._setStage(null);
    els.video.pause();
    if (P.hls) { try { P.hls.destroy(); } catch { /* ignore */ } P.hls = null; }
    if (P.dash) { try { P.dash.reset(); } catch { /* ignore */ } P.dash = null; }
    if (P.mpegts) { try { P.mpegts.destroy(); } catch { /* ignore */ } P.mpegts = null; }
    els.video.removeAttribute('src');
    els.video.load();
  };

  /* ------------------------------ loading ------------------------------ */

  P._showError = function () {
    P._showErrorWith(ERR_TITLE_DEFAULT, ERR_BODY_DEFAULT);
  };

  // --- playback-progress truth (reconnect-overlay bug) ---
  // The "Reconnecting…" stage and the error card used to be painted
  // the moment a recovery was DECIDED and cleared only by the
  // <video> `playing` event. With up to 30 s of buffer ahead, a fatal
  // error / live EOF lands while frames are still advancing, the
  // in-place retry succeeds without playback ever stalling, `playing`
  // never refires, and the overlay sat over healthy video
  // indefinitely (measured: 35/35 watchdog ticks over 70 s of healthy
  // progress). Progress is therefore tracked explicitly and gates
  // every overlay: nothing paints while the playhead is advancing,
  // and any observed advance clears spinner, stage and error card.
  P._bufEnd = function () {
    const v = els.video;
    try { return v.buffered.length ? v.buffered.end(v.buffered.length - 1) : 0; }
    catch (_) { return 0; }
  };

  P._bufferAhead = function () {
    return Math.max(0, P._bufEnd() - (els.video.currentTime || 0));
  };

  // True only on observed playhead advance (watchdog / timeupdate /
  // playing), never on readyState alone: a frozen frame at
  // readyState 4 is not progress, and a playing stream whose
  // buffered ranges report empty still is.
  P._isProgressing = function (now) {
    const v = els.video;
    return !_pHidden() && !!P.ctx && !v.paused && !v.ended
      && v.readyState >= 2 && !!P._lastProgressAt
      && (now || performance.now()) - P._lastProgressAt <= 3500;
  };

  P._hideError = function () {
    P._errorVisible = false;
    els.error.classList.add('hidden');
    P._mvNotify('playing');
  };

  // While adopted, the player spinner/stage/error card live in the
  // hidden root — mirror the state onto the multi-view tile
  // instead (loading / playing / error / server-changed).
  P._mvNotify = function (kind, msg) {
    if (!P._mvAdopted) return;
    const mv = window.MultiView;
    if (mv && typeof mv._adoptedStatus === 'function') {
      try { mv._adoptedStatus(kind, msg); } catch (_) { /* tile paint is best-effort */ }
    }
  };

  // One observed playhead advance: clears every loading/error
  // overlay immediately (first frame/progress after a reconnect,
  // not the next stall-resume cycle), completes an acted/loading
  // recovery, and runs the clean-playback budget reset.
  P._noteProgress = function (now) {
    now = now || performance.now();
    P._lastProgressAt = now;
    P._lastProgressTime = els.video.currentTime || 0;
    P._loadInFlight = false;
    els.spinner.classList.remove('on');
    P._setStage(null);
    P._hideError(); // also clears the adopted tile status
    if (P._recoverPhase === 'acted' || P._recoverPhase === 'loading') {
      P._recoverPhase = null;
      P._recoverActive = false;
      if ((P._recoverInplace || P._recoverReresolve) && !P._cleanSince) P._cleanSince = now;
    } else if (!P._recoverActive && (P._recoverInplace || P._recoverReresolve) && !P._cleanSince) {
      P._cleanSince = now;
    }
    // Sustained clean progress after a recovery earns a fresh
    // budget (see RECOVER_CLEAN_MS); a deferred error decision is
    // cancelled by the same proof — the stream recovered on its own.
    if (P._cleanSince && now - P._cleanSince >= P._recoverCleanMs
      && (P._recoverInplace || P._recoverReresolve
        || (P._pendingRecovery && P._pendingRecovery.kind === 'error'))) {
      P._resetRecovery();
    }
  };

  // The stream recovered without (or before) our action: data is
  // flowing again, so cancel the pending/scheduled recovery instead
  // of killing a healthy stream to "fix" it.
  P._recoverySucceeded = function (now) {
    P._pendingRecovery = null;
    P._recoverPhase = null;
    P._recoverActive = false;
    // Fresh clean clock (or none): a stale cleanSince from an
    // earlier cancelled decision must not cancel the next one.
    P._cleanSince = (P._recoverInplace || P._recoverReresolve)
      ? (now || performance.now()) : 0;
    els.spinner.classList.remove('on');
    P._setStage(null);
  };

  // Defer a re-resolve / failover / error decision made while the
  // buffer is still playing. Executed by _checkPendingRecovery when
  // the buffer runs low or progress stops; cancelled when new data
  // flows (buffered.end advances past the defer point).
  P._deferRecovery = function (kind, opts) {
    if (P._pendingRecovery) return; // an earlier decision is still in flight
    const now = performance.now();
    P._pendingRecovery = {
      kind,
      next: opts && opts.next != null ? opts.next : -1,
      title: opts && opts.title, body: opts && opts.body,
      bufEndAt: P._bufEnd(),
      deadline: now + RECOVER_DEFER_MAX_MS,
      gen: P._gen,
    };
    P._recoverActive = true;
    P._recoverPhase = 'pending';
    P._cleanSince = kind === 'error' ? now : 0;
    P._armStallTimer(20000); // backstop if progress checks stop firing
  };

  P._checkPendingRecovery = function (now, force) {
    const p = P._pendingRecovery;
    if (!p) return;
    now = now || performance.now();
    if (_pHidden() || !P.ctx || p.gen !== P._gen) { P._pendingRecovery = null; return; }
    // User pause: decide on resume, not over a still frame. An
    // engine/EOF pause (mpegts.js pauses the element when the live
    // connection ends and the buffer drains) is NOT a user pause —
    // deferring for it froze the player silently forever: no
    // spinner, no error card, no reconnect (measured on the TS
    // drop-every-25 s fixture, 4th connection).
    if (els.video.paused && P._userPaused) return;
    // New data flowing + frames advancing: the stream recovered on
    // its own — never kill it to complete a stale decision.
    if (P._bufEnd() > p.bufEndAt + 2 && P._isProgressing(now)) {
      P._recoverySucceeded(now);
      return;
    }
    let execute = !!force || !P._isProgressing(now);
    if (p.kind !== 'error') {
      // Switch before the buffer empties so the attach gap lands at
      // the freeze point, not on top of discarded healthy buffer.
      // An error card, by contrast, waits for progress to actually
      // stop — it must never cover advancing frames.
      execute = execute || P._bufferAhead() <= RECOVER_DEFER_BUFFER_S || now >= p.deadline;
    }
    if (!execute) return;
    P._pendingRecovery = null;
    P._recoverActive = false;
    P._recoverPhase = null;
    if (p.kind === 'reresolve') P._recoverReResolve(true);
    else if (p.kind === 'failover') P._doFailover(p.next);
    else P._showErrorWith(p.title, p.body, true);
  };

  // Error overlay with a specific title/body (DRM states, EME
  // missing). The generic _showError restores the default text, so a
  // stale specific message never survives a later generic failure.
  // While playback is progressing the card is DEFERRED, not shown:
  // budget exhaustion decided over a playing buffer (the reported
  // bug) must not cover live frames, and if data keeps flowing the
  // decision is cancelled outright. It surfaces only once progress
  // has genuinely stopped — the full failure ladder, completed.
  P._showErrorWith = function (title, body, force) {
    if (_pHidden()) return; // closed already — nothing to report on
    if (!force && P._isProgressing()) {
      P._deferRecovery('error', { title, body });
      return;
    }
    P._pendingRecovery = null;
    P._recoverActive = false;
    P._recoverPhase = null;
    P._cleanSince = 0;
    P._loadInFlight = false;
    if (P._recoverTimer) { clearTimeout(P._recoverTimer); P._recoverTimer = null; }
    P._recoverToken++; // abort any in-flight pre-resolve continuation
    P._preResolving = false;
    els.spinner.classList.remove('on');
    P._setStage(null);
    if (els.errTitle) els.errTitle.textContent = title;
    if (els.errBody) els.errBody.textContent = body;
    P._errorVisible = true;
    els.error.classList.remove('hidden');
    P._mvNotify('error', title);
  };

  /* ------------------------------ recovery ------------------------------
     Capped in-place recovery (see the RECOVER_* constants): fatal
     engine errors retry in place with backoff, then escalate — next
     server when one exists (multi-server ladder unchanged), else a
     full re-resolve for `reconnect` contexts (custom IPTV: fresh
     proxy session, exactly what Back + reopen does), else the error
     overlay. One pending backoff timer at a time: duplicate fatal
     events while a retry is already scheduled are ignored, and the
     stall timer re-arms instead of firing mid-recovery.
     Overlay rule (reconnect-overlay bug): a recovery decision made
     while frames are advancing paints NOTHING. The spinner/stage
     appear only when playback actually stalls (`waiting`, or a
     recovery note while not progressing), clear on the first
     observed progress, and a deferred switch/error is cancelled if
     data starts flowing again on its own. */

  P._resetRecovery = function () {
    if (P._recoverTimer) { clearTimeout(P._recoverTimer); P._recoverTimer = null; }
    P._recoverToken++;
    P._recoverInplace = 0;
    P._recoverReresolve = 0;
    P._recoverSince = 0;
    P._recoverLastAt = 0;
    P._recoveringLoad = false;
    P._recoverActive = false;
    P._recoverPhase = null;
    P._recoverBufAt = 0;
    P._recoverActionAt = 0;
    P._pendingRecovery = null;
    P._preResolving = false;
    P._cleanSince = 0;
  };

  // True while the budget window still has room for another attempt.
  P._recoverWindowOpen = function () {
    return !P._recoverSince
      || performance.now() - P._recoverSince <= P._recoverWindowMs;
  };

  // A recovery is already scheduled / deferred / pre-resolving:
  // duplicate triggers from the old engine are ignored. (A fatal
  // from a NEW load after a re-resolve switch is not busy — phase
  // 'loading' with no timer — and still counts against the budget.)
  P._recoverBusy = function () {
    return !!P._recoverTimer || P._preResolving || !!P._pendingRecovery;
  };

  P._recoverNote = function () {
    const now = performance.now();
    if (!P._recoverSince) P._recoverSince = now;
    P._recoverLastAt = now;
    P._recoverActive = true;
    P._cleanSince = 0;
    P._recoverBufAt = P._bufEnd();
    // Paint only over a stalled picture. Over advancing frames the
    // recovery runs silently; `waiting` paints it if the buffer
    // actually drains, and progress clears it if it ever showed.
    if (!P._isProgressing(now)) {
      els.spinner.classList.add('on');
      P._setStage('Reconnecting…');
      P._mvNotify('loading', 'Reconnecting…');
    }
  };

  // In-place retry with backoff (HLS startLoad / recoverMediaError).
  // `action` runs after the backoff if this stream is still current.
  P._recoverInPlace = function (kind, gen, action) {
    if (!P.ctx || _pHidden()) return;
    if (P._recoverBusy()) return; // a retry is already scheduled/deferred
    const cap = kind === 'media' ? RECOVER_MEDIA_MAX : P._recoverBackoffMs.inplace.length;
    if (P._recoverInplace >= cap || !P._recoverWindowOpen()) {
      P._escalateRecovery();
      return;
    }
    const delay = P._recoverBackoffMs.inplace[Math.min(P._recoverInplace, P._recoverBackoffMs.inplace.length - 1)];
    P._recoverInplace++;
    P._recoverNote();
    P._recoverPhase = 'scheduled';
    P._recoverTimer = setTimeout(() => {
      P._recoverTimer = null;
      if (gen !== P._gen || _pHidden() || !P.ctx) return;
      // Data flowing again on its own: startLoad() would abort the
      // in-flight fragment of a stream that already recovered.
      if (P._bufEnd() > P._recoverBufAt + 2 && P._isProgressing()) {
        P._recoverySucceeded();
        return;
      }
      try { action(); } catch (_) { /* engine gone: stall timer is the backstop */ }
      P._recoverPhase = 'acted';
      P._recoverActionAt = performance.now();
      P._armStallTimer(20000);
    }, delay);
  };

  // Fail over to stream `next` (already chosen, current already
  // marked tried). Shared by escalation and deferred execution.
  P._doFailover = function (next) {
    if (!P.ctx || _pHidden() || next < 0 || !P.ctx.streams[next]) return;
    const cur = P.ctx.streams[P.ctx.streamIndex];
    P._toast('“' + ((cur && cur.label) || 'Server') + '” is not responding — trying ' + ((P.ctx.streams[next] || {}).label || 'next server') + '…');
    P.ctx.streamIndex = next;
    P._watchTrips = 0;
    P._tpSamples = [];
    P._renderMenu();
    // Invalidate the abandoned load: its resolve may still return
    // later, and without a new generation it would attach the old
    // server over the new one (the post-resolve `gen !== P._gen`
    // guard is the only thing standing between the two loads).
    P._gen++;
    P._loadStream(P._gen);
  };

  // Escalation once in-place retries are spent (or the engine has no
  // in-place retry, e.g. mpegts.js / native <video>): fail over when
  // another server exists, re-resolve for reconnect contexts, else
  // the error overlay.
  P._escalateRecovery = function () {
    if (!P.ctx || _pHidden()) return;
    if (P._recoverBusy()) return;
    if (P._failoverTried) P._failoverTried.add(P.ctx.streamIndex);
    const next = P._nextAvailableStream(P.ctx.streamIndex);
    if (next >= 0) {
      // Buffer still playing: defer the switch until it runs low
      // (or data flows again and cancels it) instead of discarding
      // healthy buffer under a "Reconnecting…" overlay.
      if (P._isProgressing() && P._bufferAhead() > RECOVER_DEFER_BUFFER_S) {
        P._deferRecovery('failover', { next });
        return;
      }
      P._doFailover(next);
      return;
    }
    if (P.ctx.reconnect) { P._recoverReResolve(); return; }
    P._showError();
  };

  // Full re-resolve retry: drop the cached resolve (stale proxy
  // session / expired token) and load the same stream again after a
  // backoff. Budget exhausted -> error overlay (no server is left:
  // _escalateRecovery already checked, or this is single-stream).
  // The fresh resolve runs BEFORE the old stream is touched: the
  // old code stopped playback first and resolved second, so a failed
  // re-resolve killed a stream that was still playing from buffer
  // (measured: engine destroyed before the resolve result was known).
  P._recoverReResolve = function (forceExecute) {
    if (!P.ctx || _pHidden()) return;
    if (!forceExecute && P._recoverBusy()) return; // already reconnecting
    // The window caps repeat attempts, but never blocks the FIRST
    // re-resolve: slow failure shapes (segment stall: 15 s fragment
    // timeout per cycle) can burn the window on in-place retries,
    // and the fresh session is exactly what fixes those.
    if (P._recoverReresolve >= P._recoverBackoffMs.reresolve.length
      || (P._recoverReresolve > 0 && !P._recoverWindowOpen())) {
      P._showError(); // deferred by _showErrorWith while progressing
      return;
    }
    // Buffer still playing (live EOF / fatal over up to 30 s of
    // buffer): defer the switch until the buffer runs low. No
    // attempt is counted yet, nothing paints over the frames, and
    // if data starts flowing again the decision is cancelled.
    if (!forceExecute && P._isProgressing() && P._bufferAhead() > RECOVER_DEFER_BUFFER_S) {
      P._deferRecovery('reresolve');
      return;
    }
    const delay = P._recoverBackoffMs.reresolve[P._recoverReresolve];
    P._recoverReresolve++;
    P._recoverNote();
    P._recoverPhase = 'scheduled';
    if (P._recoverReresolve === 1) P._toast('Connection lost — reconnecting…');
    P._armStallTimer(20000); // recovery gets a fair window, not the old one
    const token = P._recoverToken;
    P._recoverTimer = setTimeout(async () => {
      P._recoverTimer = null;
      if (_pHidden() || !P.ctx || token !== P._recoverToken) return;
      const stream = P.ctx.streams[P.ctx.streamIndex];
      if (!stream) { P._showError(); return; }
      // Pre-resolve with the old stream untouched. Only a proven
      // fresh session replaces it; a failed resolve leaves whatever
      // is still playing exactly as it was.
      stream._resolved = null;
      stream.failReason = null;
      P._preResolving = true;
      let resolved = null;
      let resolveErr = null;
      try { resolved = await stream.resolve(); } catch (e) { resolveErr = e; }
      P._preResolving = false;
      if (_pHidden() || !P.ctx || token !== P._recoverToken) return;
      if (resolveErr || !resolved || !(resolved.proxy_url || resolved.url)) {
        if (resolveErr) {
          const raw = (resolveErr && resolveErr.message ? resolveErr.message : String(resolveErr || 'resolve failed'))
            .replace(/https?:\/\/\S+/g, '').replace(/\s+/g, ' ').trim();
          stream.failReason = raw.slice(0, 60) || 'resolve failed';
      // A hard block proves this server offline right now; other
      // failures keep the prior verdict (inconclusive).
      if (/\b403\b|\b404\b|\b451\b|forbidden|not found/i.test(raw)) stream.health = 'offline';
        }
        if (P._isProgressing()) {
          // Old stream still playing: a failed re-resolve must not
          // kill it. Data flowing again = recovered, cancel; buffer
          // draining = retry the resolve when it runs low.
          if (P._bufEnd() > P._recoverBufAt + 2) { P._recoverySucceeded(); return; }
          P._deferRecovery('reresolve');
          return;
        }
        P._recoverReResolve(true); // next attempt, or the error card
        return;
      }
      stream._resolved = resolved;
      // Recovered on its own while we resolved: keep the healthy
      // stream, drop the fresh session unused.
      if (P._isProgressing() && P._bufEnd() > P._recoverBufAt + 2) {
        P._recoverySucceeded();
        return;
      }
      P._watchTrips = 0;
      P._tpSamples = [];
      P._recoveringLoad = true; // _loadStream must not reset the budget
      P._recoverPhase = 'loading';
      P._recoverActionAt = performance.now();
      P._gen++; // old engine callbacks are stale from here on
      P._loadStream(P._gen);
    }, delay);
  };

  // Pre-play stall timer: fires only while nothing is playable yet
  // (readyState < 2). The first load gets 30 s (resolve + cold manifest
  // + first segments); every `playing` event re-arms it at 20 s, so a
  // stall that drops the video back below readyState 2 mid-stream is
  // still surfaced instead of spinning forever. The mid-stream watchdog
  // below is the primary stall detector once frames are flowing.
  // On firing, a stalling server FAILS OVER to the next available
  // server (same rule as the watchdog's second trip and the resolve /
  // DRM failovers): only when every server has been tried does the
  // generic error overlay appear.
  P._armStallTimer = function (ms) {
    clearTimeout(P._stallTimer);
    P._stallTimer = setTimeout(() => {
      if (_pHidden() || P._mvSuspended || !P.ctx) return;
      if (P._errorVisible) return;
      if (P._pendingRecovery) {
        P._checkPendingRecovery();
        if (P._pendingRecovery) P._armStallTimer(20000); // still playing: recheck later
        return;
      }
      if (els.video.readyState >= 2) return;
      if (P._isProgressing()) { P._armStallTimer(5000); return; } // readyState flicker, frames advancing
      if (P._recoverTimer || P._preResolving) { P._armStallTimer(20000); return; } // mid-recovery
      if (P._failoverTried) P._failoverTried.add(P.ctx.streamIndex);
      const next = P._nextAvailableStream(P.ctx.streamIndex);
      if (next >= 0) { P._doFailover(next); return; }
      if (P.ctx.reconnect) { P._recoverReResolve(); return; }
      P._showError();
    }, ms || (P._recoverSince ? 20000 : 30000));
  };

  /* ------------------------------ stall watchdog ------------------------------
     2 s tick while a stream is open. While playing with readyState >= 2,
     if neither currentTime nor buffered.end advanced for >10 s the stream
     is starved. The recovery is a ladder, one rung per trip — measured
     on a throttled single-variant HLS fixture (see BUFFERING-DIAGNOSIS.md
     addendum): jumping straight to a live-edge re-sync discards the
     in-flight fragment, drops readyState below 2 (which blinds this
     watchdog), and the pre-play stall timer — armed from the last
     `playing` event — then fires ~3 s later and fails over, discarding
     the re-sync's load too. That cascade turned one slow fragment into
     a 31 s stall. So: trip 1 drops one level and re-arms the stall
     timer (the in-flight retry gets a fair chance); trip 2 re-syncs
     to the live edge (again with a fresh timer window); trip 3
     auto-failovers to the next available server, and when every
     server has been tried the error overlay appears. Any advance resets
     the clock, and a fresh stream resets the trip count.
     Trip 1 deliberately does NOT restart the loader: hls.startLoad()
     aborts the in-flight fragment (verified in the vendored bundle —
     streamController.startLoad calls stopLoad, which aborts fragCurrent
     and drops it from the fragment tracker), so kicking mid-stall
     discards a nearly-complete segment and restarts it from zero. The
     in-flight retry is left alone; only the level and the timer move.
     Two more blindnesses measured on the same fixture: hls.js nudges a
     stalled playhead forward to an unbuffered position, and a bare
     "currentTime advanced" check counts that jump as progress — so
     progress requires the playhead to stay inside buffered data; and
     readyState < 2 mid-play (after the first frame) trips the ladder
     after 20 s, because the one-shot stall timer has already fired by
     then and nothing else watches that state. */

  P._startWatchdog = function () {
    P._stopWatchdog();
    const v = els.video;
    P._watchLastTime = v.currentTime || 0;
    P._watchLastBuf = v.buffered.length ? v.buffered.end(v.buffered.length - 1) : 0;
    P._watchLastAdvance = performance.now();
    P._watchLowRsSince = 0;
    P._watchPrevTime = v.currentTime || 0;
    P._watchPrevAt = performance.now();
    P._watchdog = setInterval(() => P._watchdogTick(), 2000);
  };

  P._stopWatchdog = function () {
    if (P._watchdog) { clearInterval(P._watchdog); P._watchdog = null; }
  };

  // Rolling throughput sample (bits/s): hls.js's ABR estimate, or
  // dash.js's measured average. Kept to the last 3 samples — the
  // top-quality lock guard only trusts a settled picture.
  P._sampleThroughput = function () {
    let t = NaN;
    try {
      if (P.hls && typeof P.hls.bandwidthEstimate === 'number') t = P.hls.bandwidthEstimate;
      else if (P.dash && typeof P.dash.getAverageThroughput === 'function') t = P.dash.getAverageThroughput('video');
    } catch (_) { /* estimate is best-effort */ }
    if (isFinite(t) && t > 0) {
      P._tpSamples.push(t);
      if (P._tpSamples.length > 3) P._tpSamples.shift();
    }
  };

  P._avgThroughput = function () {
    if (!P._tpSamples.length) return null;
    return P._tpSamples.reduce((a, b) => a + b, 0) / P._tpSamples.length;
  };

  P._watchdogTick = function () {
    const v = els.video;
    if (_pHidden() || P._mvSuspended) return;
    // Behind-live indicator keeps counting while paused behind live
    // (timeupdate stops when paused; this 2 s tick does not). The
    // live seekbar repaints here too: the DVR window slides (and
    // can grow past the seekable minimum) while paused.
    if (P._behindLive) P._paintBehindLive();
    if (P.ctx && P.ctx.isLive && !P.scrubbing) P._paintTime();
    // `ended` on a live stream is the same dead-stream state as the
    // EOF self-pause (mpegts.js sets both as the buffer drains) —
    // it must reach the backstop below, not early-return past it.
    if (v.paused || v.ended) {
      // A deferred recovery must still execute when the element
      // paused itself at EOF; only a user pause holds it.
      if (P._pendingRecovery && !P._userPaused) P._checkPendingRecovery();
      // Self-pause backstop: the EOF event can be consumed by an
      // earlier recovery decision that then cancels itself (buffer
      // end still growing from the mpegts stash while the playhead
      // catches up looks like data flowing), leaving a paused
      // element at the end of a dead live stream with no event
      // left to trigger anything — silent freeze, no overlay, no
      // reconnect (measured on the TS drop fixture). A live stream
      // that paused itself after playing is dead: escalate through
      // the normal ladder (failover / re-resolve / error card).
      if (!P._userPaused && P.ctx && P.ctx.isLive && !P._errorVisible
        && !P._loadInFlight && !P._recoverActive && !P._pendingRecovery
        && P._diag && P._diag.tFirstFrame) {
        const nowP = performance.now();
        if (!P._selfPausedSince) P._selfPausedSince = nowP;
        else if (nowP - P._selfPausedSince > 4000) {
          P._selfPausedSince = 0;
          P._escalateRecovery();
        }
      } else {
        P._selfPausedSince = 0;
      }
      return;
    }
    P._selfPausedSince = 0;
    P._sampleThroughput();
    const now = performance.now();
    const t = v.currentTime || 0;
    // Deferred recovery decisions are re-evaluated every tick,
    // whatever the readyState: execute at low buffer / stopped
    // progress, cancel when data flows again.
    if (P._pendingRecovery) P._checkPendingRecovery(now);
    if (v.readyState < 2) {
      P._watchPrevTime = t;
      P._watchPrevAt = now;
      // Mid-play (a first frame has already rendered) with readyState
      // < 2 for > 20 s is a stall too — the pre-play stall timer is a
      // one-shot armed on `playing`, so once it has fired-and-returned
      // nothing watches this state. Measured: after hls.js nudges the
      // playhead to an unbuffered position the element sits at
      // readyState 1 for 12+ s while the watchdog returns here on every
      // tick. Startup (no first frame yet) stays the timer's job.
      // Trips are suppressed while a recovery/load is already in
      // flight or the error card is up — the stall timer owns those
      // states, and a trip behind them only discards their work.
      if (P._diag && P._diag.tFirstFrame
        && !P._recoverActive && !P._loadInFlight && !P._errorVisible) {
        if (!P._watchLowRsSince) P._watchLowRsSince = now;
        else if (now - P._watchLowRsSince > 20000) {
          P._watchLowRsSince = now;
          P._watchdogTrip(now);
        }
      } else {
        P._watchLowRsSince = 0;
      }
      return;
    }
    P._watchLowRsSince = 0;
    const bufLen = v.buffered.length;
    const buf = bufLen ? v.buffered.end(bufLen - 1) : 0;
    // Timeline reset (live TS discontinuity / mpegts remux restart /
    // HLS discontinuity): currentTime and buffered.end jump BACK to
    // a new timeline while playback continues normally. The old
    // "advanced past the last value" check then saw no progress for
    // minutes and tripped the ladder over a healthy picture
    // (measured: trips to re-resolve within 40 s of normal advance
    // after a 3600 -> 10 reset). Re-baseline instead; the next tick
    // measures advance on the new timeline.
    if (P._watchPrevTime != null && t < P._watchPrevTime - 1) {
      P._watchLastTime = t;
      P._watchLastBuf = buf;
      P._watchLastAdvance = now;
      P._watchPrevTime = t;
      P._watchPrevAt = now;
      return;
    }
    // Progress = playhead advancing at a normal rate, or more data
    // buffered. hls.js nudges a stalled playhead forward to an
    // unbuffered position (liveSyncOnStallIncrease /
    // bufferNudgeOnStall) — that JUMP is not playback, and a bare
    // "currentTime advanced" check let each nudge reset the 10 s
    // clock while the picture stayed frozen (measured: nudges
    // 108 → 124 → 136 s with no frame rendered for 20 s). A nudge is
    // a large delta in one tick with no new data; real playback
    // advances by roughly elapsed x playbackRate. The rate check
    // also keeps progress truthful when buffered ranges report
    // empty mid-play (MSE eviction / mpegts live), where the old
    // inside-buffer requirement tripped over advancing frames.
    const prevDt = P._watchPrevTime == null ? 0 : t - P._watchPrevTime;
    const prevElapsedS = P._watchPrevAt ? (now - P._watchPrevAt) / 1000 : 0;
    const rate = Math.max(0.25, v.playbackRate || 1);
    const normalAdvance = prevDt > 0.05
      && prevDt <= prevElapsedS * rate + 1.5
      && (t <= buf + 0.05 || !bufLen || buf > P._watchLastBuf + 0.05);
    const bufAdvance = buf > P._watchLastBuf + 0.05;
    P._watchPrevTime = t;
    P._watchPrevAt = now;
    if (normalAdvance || bufAdvance) {
      P._watchLastTime = t;
      P._watchLastBuf = buf;
      P._watchLastAdvance = now;
      if (normalAdvance) P._noteProgress(now);
      // An Auto ABR cap set by a watchdog trip lifts once the stream has
      // been healthy (forward buffer > 10 s) for 90 s after the cap: a
      // transient dip must not pin the rest of the match at a low level.
      // The cap is per-Hls-instance anyway — a new stream starts uncapped.
      if (P._autoCapAt && buf - t > 10 && now - P._autoCapAt > 90000) P._liftAutoCap();
      // Clean-playback budget reset lives in _noteProgress (15 s of
      // continuous progress after a recovery), replacing the old
      // 60 s-since-note rule that let successful recoveries
      // accumulate into an error card over live playback.
      return;
    }
    if (now - P._watchLastAdvance <= 10000) return;
    // No progress for > 10 s. While a recovery/load is in flight the
    // stall timer owns escalation — except as a backstop: an acted
    // recovery or a load that produced no progress for 25 s at
    // readyState >= 2 (frozen frame, stall timer returns on
    // readyState) escalates here instead of spinning forever.
    if (P._errorVisible) return;
    if (P._recoverPhase === 'acted' || P._recoverPhase === 'loading' || P._loadInFlight) {
      const since = P._recoverActionAt || P._loadStartedAt || 0;
      if (since && now - since > 25000) {
        P._recoverActive = false;
        P._recoverPhase = null;
        P._loadInFlight = false;
        P._escalateRecovery();
      }
      return;
    }
    P._watchdogTrip(now);
  };

  // One rung of the stall ladder (see _watchdogTick): trip 1 drops a
  // level, trip 2 re-syncs to the live edge, trip 3 fails over. Shared
  // by the no-advance path and the readyState < 2 path.
  P._watchdogTrip = function (now) {
    P._watchTrips++;
    P._watchLastAdvance = now; // give the recovery below its own 10 s
    // Every trip re-arms the pre-play stall timer with a fresh 20 s
    // window: the timer is armed from the last `playing` event, so
    // without this it can fire seconds after a trip and fail over
    // while the trip's own recovery is still loading (measured).
    if (P._watchTrips === 1) {
      // Drop one level first — a lower level the connection can
      // actually sustain beats a re-sync at a level that starves again
      // in seconds — and leave the in-flight fragment alone (see the
      // header: restarting the loader aborts it). The retry gets its
      // chance instead of being discarded by a seek.
      const dropped = P._dropOneLevel() || P._capAutoOneLevel();
      if (!dropped) P._toast('Buffering…');
      P._armStallTimer(20000);
    } else if (P._watchTrips === 2) {
      // Re-sync only when the playhead has genuinely drifted behind
      // the live edge (> 30 s; a healthy live playhead trails by the
      // ~18 s live-sync target). Measured: hls.js already nudges a
      // stalled playhead toward the edge on its own, so an unconditional
      // re-sync here usually just seeks to an unbuffered position and
      // discards a buffer that was about to recover. When already near
      // the edge the trip still counts (trip 3 failover stays on
      // schedule) and the timer is re-armed.
      const v = els.video;
      let drift = 0;
      try {
        if (v.seekable && v.seekable.length) drift = v.seekable.end(v.seekable.length - 1) - (v.currentTime || 0);
      } catch (_) { /* seekable is best-effort */ }
      // Timeshifted behind live on purpose: the drift is the user's
      // chosen position, not a stall symptom — never re-sync it away.
      // (Playing behind live advances normally, so this trip only
      // fires on a REAL stall; trip 1 / trip 3 still apply.)
      if (drift > 30 && !P._behindLive) P._resyncLive();
      P._toast('Buffering…');
      P._armStallTimer(20000);
    } else {
      // Third trip in the same stream: this server is not recovering.
      if (P._failoverTried) P._failoverTried.add(P.ctx.streamIndex);
      const next = P._nextAvailableStream(P.ctx.streamIndex);
      if (next >= 0) {
        P._toast('“' + ((P.ctx.streams[P.ctx.streamIndex] || {}).label || 'Server') + '” stalled — trying ' + ((P.ctx.streams[next] || {}).label || 'next server') + '…');
        P.ctx.streamIndex = next;
        P._watchTrips = 0;
        P._tpSamples = [];
        P._autoCapAt = 0;
        P._autoCapLevel = -1;
        P._renderMenu();
        P._loadStream(P._gen);
      } else if (P.ctx.reconnect) {
        // Single-stream custom IPTV: no failover target exists, so
        // re-resolve the same stream (fresh proxy session) with
        // backoff instead of dropping straight to the error page.
        P._watchTrips = 0;
        P._recoverReResolve();
      } else {
        P._showError();
      }
    }
  };

  // Auto mode (qualityPick == null) has no locked level for
  // _dropOneLevel to move, so cap hls.js's ABR one rung below the level
  // that is starving: `autoLevelCapping` (hls.js 1.6.x, verified in the
  // vendored bundle — the same mechanism its FPS-drop guard uses) keeps
  // ABR automatic below the cap and never locks a level, unlike
  // setting nextLevel/currentLevel (both set manualLevel = a lock).
  // Single-variant streams have nothing to cap to: returns false.
  // Returns true when a cap was actually set.
  P._capAutoOneLevel = function () {
    if (P.qualityPick != null || !P.hls || !P.levels || P.levels.length < 2) return false;
    const cur = (typeof P.hls.currentLevel === 'number') ? P.hls.currentLevel : -1;
    if (cur <= 0) return false;
    const cap = cur - 1;
    try { P.hls.autoLevelCapping = cap; } catch (_) { return false; }
    P._autoCapAt = performance.now();
    P._autoCapLevel = cap;
    P._toast('Dropped to ' + (P.levels[cap].height ? P.levels[cap].height + 'p' : 'a lower level') + ' — connection is slow');
    P._renderMenu();
    return true;
  };

  // Lift an Auto ABR cap set by _capAutoOneLevel (health check in
  // _watchdogTick decides when). Restores full Auto.
  P._liftAutoCap = function () {
    P._autoCapAt = 0;
    P._autoCapLevel = -1;
    if (P.hls) { try { P.hls.autoLevelCapping = -1; } catch (_) { /* ignore */ } }
  };

  // Live edge via the element's own seekable range — engine-agnostic
  // (dash.js 5.x has no getCurrentLiveTime). VOD has no edge: just kick
  // the loader instead of seeking anywhere.
  P._resyncLive = function () {
    const v = els.video;
    if (!P.ctx || !P.ctx.isLive) {
      if (P.hls) { try { P.hls.startLoad(); } catch (_) { /* ignore */ } }
      else if (v.currentTime != null) { try { v.currentTime = v.currentTime + 0.01; } catch (_) { /* ignore */ } }
      return;
    }
    if (P.hls) { try { P.hls.startLoad(); } catch (_) { /* ignore */ } }
    try {
      if (v.seekable && v.seekable.length) {
        const edge = v.seekable.end(v.seekable.length - 1);
        if (isFinite(edge) && edge > 0) v.currentTime = Math.max(0, edge - 2);
      }
    } catch (_) { /* a failed resync is the watchdog's next trip */ }
  };

  // One rung down from the currently locked level (Auto is untouched).
  // Returns true when a level was actually dropped.
  P._dropOneLevel = function () {
    if (P.qualityPick == null || !P.levels || P.levels.length < 2) return false;
    const cur = P.levels[P.qualityPick];
    if (!cur) return false;
    let lower = -1;
    P.levels.forEach((l, i) => {
      if (l.height < cur.height && (lower < 0 || l.height > P.levels[lower].height)) lower = i;
    });
    if (lower < 0) return false;
    P._setQualityLevel(lower);
    P._toast('Dropped to ' + (P.levels[lower].height ? P.levels[lower].height + 'p' : 'a lower level') + ' — connection is slow');
    P._renderMenu();
    return true;
  };

  // Never lock the top level when the first 3 segments' measured
  // throughput is under 1.5x the top bitrate — the top rung would
  // rebuffer on every jitter spike (see BUFFERING-DIAGNOSIS.md).
  // Returns the index that may be locked (the requested one, or one
  // rung down). Auto (null) and non-top picks pass through untouched.
  P._guardTopLock = function (i) {
    if (i == null || !P.levels || P.levels.length < 2) return i;
    const avg = P._avgThroughput();
    if (avg == null || P._tpSamples.length < 3) return i;
    let top = 0;
    P.levels.forEach((l, j) => { if (l.height > P.levels[top].height) top = j; });
    if (i !== top) return i;
    const topRate = P.levels[top].bitrate || 0;
    if (!topRate || avg >= topRate * 1.5) return i;
    let lower = -1;
    P.levels.forEach((l, j) => {
      if (l.height < P.levels[top].height && (lower < 0 || l.height > P.levels[lower].height)) lower = j;
    });
    if (lower < 0) return i;
    P._toast('Top quality needs a faster connection — using ' + (P.levels[lower].height ? P.levels[lower].height + 'p' : 'a lower level') + ' instead');
    return lower;
  };

  // Next stream worth trying after a resolve failure: the next
  // AVAILABLE server in picker order, wrapping once, skipping servers
  // already tried this open. Known-offline servers are tried only
  // when no other available server is left (a probe verdict can be
  // stale, so they are deprioritised, never removed). -1 when none
  // is left.
  P._nextAvailableStream = function (fromIndex) {
    const streams = P.ctx ? P.ctx.streams : [];
    if (!streams.length) return -1;
    const tried = P._failoverTried || new Set();
    for (const skipOffline of [true, false]) {
      for (let step = 1; step <= streams.length; step++) {
        const i = (fromIndex + step) % streams.length;
        if (tried.has(i)) continue;
        if (streams[i] && streams[i].available === false) continue;
        if (skipOffline && streams[i] && streams[i].health === 'offline') continue;
        return i;
      }
    }
    return -1;
  };

  // Re-sort the open player's server list by measured latency
  // (fastest first) once the race stragglers have settled, keeping the
  // currently playing stream selected. Called from app.js.
  P.resortStreams = function () {
    if (!P.ctx || !P.ctx.streams) return;
    const cur = P.ctx.streams[P.ctx.streamIndex];
    // Failover-tried is index-based: remember the OBJECTS so the
    // re-sort cannot resurrect a tried server or skip an untried
    // one. Current (possibly manual) selection is preserved.
    const triedObjs = new Set([...(P._failoverTried || [])]
      .map((i) => P.ctx.streams[i]).filter(Boolean));
    const rank = (o) => (o.available === false ? 3
      : o.health === 'offline' ? 2 : o.latencyMs != null ? 0 : 1);
    // Same quality-adjusted score as the app.js race, so failover
    // order matches the order the winner was picked in.
    const score = (o) => {
      if (o.latencyMs == null) return Infinity;
      const t = (o.label || '') + ' ' + (o.sub || '');
      const m = t.match(/\b(2160|1440|1080|720|480|360)\s*p?\b/i);
      const h = m ? Number(m[1]) : /\b(fhd|full\s*hd)\b/i.test(t) ? 1080
        : /\bhd\b/i.test(t) ? 720 : /\bsd\b/i.test(t) ? 480 : 0;
      let f = 0.97;
      if (P.forceLow) f = h && h <= 480 ? 0.8 : h >= 1080 ? 1.3 : h === 720 ? 1.1 : 1;
      else if (P.qualityPref && P.qualityPref !== 'auto') {
        const want = parseInt(P.qualityPref, 10);
        f = h === want ? 0.78 : h && h < want ? 0.94 : h > want ? 1.08 : 0.97;
      } else if (h >= 1080) f = 0.88;
      else if (h === 720) f = 0.94;
      else if (h && h <= 480) f = 1;
      return o.latencyMs * f;
    };
    P.ctx.streams.sort((a, b) => {
      const ra = rank(a);
      const rb = rank(b);
      if (ra !== rb) return ra - rb;
      const sa = score(a);
      const sb = score(b);
      if (sa !== sb) return sa - sb;
      if (a.latencyMs == null || b.latencyMs == null) return 0;
      return a.latencyMs - b.latencyMs;
    });
    P.ctx.streamIndex = Math.max(0, P.ctx.streams.indexOf(cur));
    P._failoverTried = new Set([...triedObjs]
      .map((o) => P.ctx.streams.indexOf(o)).filter((i) => i >= 0));
    P._renderMenu();
    P._mvNotify('servers');
  };

  P._loadStream = async function (gen) {
    if (P.ctx && P.ctx.isLive) els.video.playbackRate = 1; // server switch/failover keeps 1x
    const stream = P.ctx.streams[P.ctx.streamIndex];
    if (!stream) { P._showError(); return; }
    const recovering = P._recoveringLoad;
    if (recovering) P._recoveringLoad = false;
    else P._resetRecovery();
    P._stopPlayback();
    if (recovering) {
      // Budget/phase survive the switch; progress completes it.
      P._recoverActive = true;
      P._recoverPhase = 'loading';
      if (!P._recoverActionAt) P._recoverActionAt = performance.now();
    }
    P._loadInFlight = true;
    P._mvNotify('loading');
    P._loadStartedAt = performance.now();
    P._lastProgressAt = 0; // stale progress must not gate the new load's UI
    P._lastProgressTime = 0;
    P._startWatchdog();
    P._hideError();
    els.spinner.classList.add('on');
    P._setStage('Resolving…');
    // Arm the stall timer BEFORE the resolve: a resolve that hangs
    // (no timeout on the invoke) would otherwise sit on "Resolving…"
    // forever — the timer used to arm only in the attach step, after
    // the resolve had already returned. The attach step re-arms it,
    // so the manifest phase keeps its own window.
    P._armStallTimer();
    let resolved;
    try {
      // A race winner (or a hover prefetch) already holds its resolve
      // result — reuse it instead of resolving the same server twice.
      resolved = stream._resolved || await stream.resolve();
      stream._resolved = resolved;
    } catch (e) {
      // Record the real failure cause on the stream itself so the
      // settings server list can show it ("Unavailable — …") instead
      // of a generic mark. The message is sanitised: no URLs, keys
      // or tokens ever reach the UI (the Rust side never puts them
      // in errors, and this strips any scheme-like text anyway).
      const raw = (e && e.message ? e.message : String(e || 'resolve failed'))
        .replace(/https?:\/\/\S+/g, '').replace(/\s+/g, ' ').trim();
      stream.failReason = raw.slice(0, 60) || 'resolve failed';
      // A hard block proves this server offline right now; other
      // failures keep the prior verdict (inconclusive).
      if (/\b403\b|\b404\b|\b451\b|forbidden|not found/i.test(raw)) stream.health = 'offline';
      if (gen !== P._gen || _pHidden()) return; // closed/switched while resolving
      P._loadInFlight = false;
      // Fail over to the next AVAILABLE server in picker order before
      // giving up: one dead server must not look like "nothing plays"
      // while a working server is listed beside it. Only when no
      // available server is left does the error overlay appear.
      if (P._failoverTried) P._failoverTried.add(P.ctx.streamIndex);
      const next = P._nextAvailableStream(P.ctx.streamIndex);
      if (next >= 0) {
        P._toast('“' + (stream.label || 'Server') + '” failed — trying ' + (P.ctx.streams[next].label || 'next server') + '…');
        P.ctx.streamIndex = next;
        P._renderMenu();
        P._loadStream(gen);
        return;
      }
      if (P.ctx.reconnect) { P._recoverReResolve(); return; }
      P._showError();
      return;
    }
    if (gen !== P._gen) return; // closed while resolving
    const url = resolved && (resolved.proxy_url || resolved.url);
    if (!url) {
      P._loadInFlight = false;
      if (P.ctx.reconnect) { P._recoverReResolve(); return; }
      P._showError();
      return;
    }
    P._setStage('Manifest…');
    // The backend sniffs the resolved URL's kind: live events are
    // DASH, channels HLS, highlights MP4. Each gets its own engine.
    // `resolved.drm` (when present) is the ClearKey material parsed
    // out of the stream URL — per-stream, memory only, never logged.
    const kind = (resolved.kind || '').toLowerCase();
    // Awaited: the attach step lazy-loads its vendor engine first
    // (window.__loadVendor), and _loadStream must not report "loaded"
    // before the engine exists — recovery handlers and tests alike
    // read P.hls / P.dash / P.mpegts right after this resolves.
    if (kind === 'dash') await P._attachDash(url, gen, resolved.drm);
    else if (kind === 'mp4') P._attachMp4(url, gen);
    else if (kind === 'ts') await P._attachMpegTs(url, gen);
    else await P._attachHls(url, gen);
  };

  // A stream this build cannot decrypt (no CDM / no EME / no keys) is a
  // dead end for THIS server, not for the match: fail over to the next
  // available server exactly like a resolve failure does, and only show
  // the error when no server is left. The ClearKey path itself is
  // untouched — on an EME-capable machine the stream plays and this
  // never triggers.
  P._drmFailover = function (gen, title, body) {
    const stream = P.ctx ? P.ctx.streams[P.ctx.streamIndex] : null;
    if (stream) stream.failReason = title;
    if (P._failoverTried) P._failoverTried.add(P.ctx.streamIndex);
    const next = P._nextAvailableStream(P.ctx.streamIndex);
    if (next >= 0) {
      if (P._isProgressing() && P._bufferAhead() > RECOVER_DEFER_BUFFER_S) {
        P._deferRecovery('failover', { next });
        return;
      }
      P._toast('“' + ((stream && stream.label) || 'Server') + '” cannot play here — trying ' + ((P.ctx.streams[next] || {}).label || 'next server') + '…');
      P.ctx.streamIndex = next;
      P._renderMenu();
      P._loadStream(gen);
      return;
    }
    P._showErrorWith(title, body);
  };

  // ABR seed from the server race, when the race measured real
  // throughput for the winning server (bits/s on the stream
  // object). Today's race measures manifest latency only and
  // cancels the body, so no throughput exists to seed from —
  // latency is NOT converted into an invented bandwidth; the
  // engine default estimate stands until a race throughput lands
  // on the stream (throughputBps / bandwidthEstimate).
  P._raceAbrEstimate = function () {
    const stream = P.ctx && P.ctx.streams ? P.ctx.streams[P.ctx.streamIndex] : null;
    if (!stream) return null;
    const bps = stream.throughputBps || stream.bandwidthEstimate || stream._throughputBps;
    if (!isFinite(bps) || bps <= 0) return null;
    return Math.max(200000, Math.min(50000000, Math.round(bps)));
  };

  // DASH starting rung: the race seed when measured (kbps, the
  // unit dash.js initialBitrate wants), else the long-standing
  // 1000 kbps start.
  P._dashInitialVideoKbps = function () {
    const seed = P._raceAbrEstimate();
    if (!seed) return 1000;
    return Math.max(200, Math.min(20000, Math.round(seed / 1000)));
  };

  P._attachHls = async function (url, gen) {
    // Vendor lazy-load: the engine script may not be in the page yet.
    // Generation + attach-sequence guard the await — a close or a
    // server switch while the script loads aborts this attach instead
    // of constructing an engine over whatever replaced it.
    const seq = ++P._attachSeq;
    await P._loadVendor('hls');
    if (gen !== P._gen || seq !== P._attachSeq) return;
    P._stopping = false;
    const v = els.video;
    P.levels = null;
    P._renderMenu();
    if (window.Hls && Hls.isSupported()) {
      // fragLoadingTimeOut is a real hls.js 1.6.x key (default 20 s):
      // a hung fragment fails fast at ~15 s so hls.js retries / drops
      // a level instead of hanging the loader. Other timeouts stay at
      // their defaults (manifest/level 10 s). Buffer/ABR keys come
      // from the Settings preset (balanced = Sportzfy class, see
      // BUFFER_PRESETS); a measured race throughput, when present,
      // seeds the ABR estimate (_raceAbrEstimate).
      const hlsConfig = { ...BUFFER_PRESETS[P._bufferPref()].hls, fragLoadingTimeOut: 15000 };
      const abrSeed = P._raceAbrEstimate();
      if (abrSeed) hlsConfig.abrEwmaDefaultEstimate = abrSeed;
      const hls = new Hls(hlsConfig);
      P.hls = hls;
      hls.loadSource(url);
      hls.attachMedia(v);
      hls.on(Hls.Events.MANIFEST_PARSED, () => {
        if (gen !== P._gen) return; // closed before the manifest arrived
        if (P._diag && !P._diag.tManifest) P._diag.tManifest = performance.now();
        P.levels = hls.levels;
        P._applyQualityPref();
        P._renderMenu();
        els.spinner.classList.remove('on');
        P._setStage('First frame…');
        v.play().catch(() => P._autoplayBlocked());
      });
      hls.on(Hls.Events.FRAG_LOADED, () => P._sampleThroughput());
      hls.on(Hls.Events.LEVEL_SWITCHED, () => P._paintQuality());
      hls.on(Hls.Events.ERROR, (_e, data) => {
        if (!data.fatal || gen !== P._gen || P.hls !== hls) return;
        // Fatal network/media errors retry in place with backoff
        // (segment 403/404/drop/stall all land here as NETWORK_ERROR
        // after hls.js's own retries, ~8 s in — measured on local
        // fixtures); the budget then escalates to failover or a full
        // re-resolve instead of startLoad() in a tight loop forever
        // or an instant error page.
        if (data.type === Hls.ErrorTypes.NETWORK_ERROR) {
          P._recoverInPlace('network', gen, () => { if (P.hls === hls) hls.startLoad(); });
        } else if (data.type === Hls.ErrorTypes.MEDIA_ERROR) {
          P._recoverInPlace('media', gen, () => { if (P.hls === hls) hls.recoverMediaError(); });
        } else {
          P._escalateRecovery();
        }
      });
    } else if (v.canPlayType('application/vnd.apple.mpegurl')) {
      v.src = url;
      v.play().catch(() => P._autoplayBlocked());
    } else {
      P._showError();
      return;
    }
    P._armStallTimer();
  };

  // DASH via dash.js (vendored src/vendor/dash.all.min.js). Live events
  // resolve to DASH MPDs; the proxy rewrites the manifest so every
  // segment goes through the loopback token URLs, exactly like HLS.
  // DRM: `drm` is the resolve result's key material. For clearkey the
  // kid:key pairs are handed to dash.js as protection data
  // (org.w3.clearkey, hex -> base64url) so EME acquires the license
  // locally with no network license request; the proxy also injects a
  // ClearKey ContentProtection element into the MPD, or dash.js would
  // never offer ClearKey as a candidate (the streams advertise
  // Widevine + PlayReady only). Any other scheme has no CDM in this
  // build and is reported as such — no license flow is attempted.
  P._attachDash = async function (url, gen, drm) {
    const seq = ++P._attachSeq;
    await P._loadVendor('dash');
    if (gen !== P._gen || seq !== P._attachSeq) return;
    P._stopping = false;
    const v = els.video;
    P.levels = null;
    P._renderMenu();
    if (!window.dashjs || !dashjs.supportsMediaSource || !dashjs.supportsMediaSource()) {
      P._showError();
      return;
    }
    const drmScheme = drm && drm.scheme ? String(drm.scheme).toLowerCase() : '';
    let clearkeys = null;
    if (drmScheme && drmScheme !== 'clearkey') {
      const name = drmScheme === 'widevine' ? 'Widevine' : drmScheme;
      P._drmFailover(gen,
        'This stream needs ' + name + ' DRM',
        'This build has no ' + name + ' CDM, so the protected stream cannot be played here. Try another stream.'
      );
      return;
    }
    if (drmScheme === 'clearkey') {
      clearkeys = {};
      let haveKeys = false;
      (drm.keys || []).forEach((pair) => {
        if (pair && /^[0-9a-fA-F]{32}$/.test(pair.kid || '') && /^[0-9a-fA-F]{32}$/.test(pair.key || '')) {
          clearkeys[hexToB64url(pair.kid)] = hexToB64url(pair.key);
          haveKeys = true;
        }
      });
      if (!haveKeys) {
        P._drmFailover(gen,
          'Protected stream, no keys',
          'The stream is ClearKey-protected but no usable key arrived with it. Try another stream.'
        );
        return;
      }
      // EME is the gate: without requestMediaKeySystemAccess there is
      // no key session at all (WebKitGTK builds without EME hit this).
      if (typeof navigator.requestMediaKeySystemAccess !== 'function') {
        P._drmFailover(gen,
          'Protected playback is unavailable here',
          'This browser has no Encrypted Media Extensions (EME) support, so the ClearKey-protected stream cannot be decrypted.'
        );
        return;
      }
    }
    const player = dashjs.MediaPlayer().create();
    P.dash = player;
    if (clearkeys) {
      // priority 0 puts ClearKey first in dash.js's key-system order:
      // without it the player would try Widevine (no CDM, no license
      // server) before ever reaching the local keys.
      player.setProtectionData({ 'org.w3.clearkey': { clearkeys: clearkeys, priority: 0 } });
    }
    // Buffer/ABR tuning (BUFFERING-DIAGNOSIS.md §2). updateSettings MUST
    // run before initialize — every name below was verified against the
    // vendored dash.js 5.x bundle. Balanced liveDelay 16 s is the
    // Sportzfy-class low-teens offset; live catch-up is OFF (1x lock): the
    // player never speeds up to chase the edge. There is NO
    // `stableBufferTime` in dash.js 5.x — do not add it, it is a dead
    // setting here.
    if (typeof player.updateSettings === 'function') {
      // Buffer keys from the Settings preset; balanced is the
      // Sportzfy class (liveDelay 16, top buffer 50). liveCatchup
      // stays OFF always (1x lock) so playback never speeds up.
      const preset = BUFFER_PRESETS[P._bufferPref()].dash;
      P._liveDelayS = preset.liveDelay;
      try {
        player.updateSettings({
          streaming: {
            delay: { liveDelay: preset.liveDelay },
            buffer: { bufferTimeAtTopQuality: preset.bufferTimeAtTopQuality, bufferTimeDefault: preset.bufferTimeDefault },
            liveCatchup: { enabled: false }, // 1x lock: no catch-up speed-up
            abr: { initialBitrate: { video: P._dashInitialVideoKbps(), audio: 128 } },
          },
        });
      } catch (_) { /* defaults stand if a setting name ever drifts */ }
    }
    player.initialize(v, url, false);
    player.on(dashjs.MediaPlayer.events.STREAM_INITIALIZED, () => {
      if (gen !== P._gen) return;
      // dash.js 5.x has NO getBitrateInfoListFor (that was the 4.x name):
      // the old call threw here, so v.play() below never ran and a DASH
      // stream sat paused forever. _dashLevels falls back to [] and
      // play() always runs.
      if (P._diag && !P._diag.tManifest) P._diag.tManifest = performance.now();
      P.levels = P._dashLevels(player);
      P._applyQualityPref();
      P._renderMenu();
      els.spinner.classList.remove('on');
      P._setStage('First frame…');
      v.play().catch(() => P._autoplayBlocked());
    });
    player.on(dashjs.MediaPlayer.events.QUALITY_CHANGE_RENDERED, () => P._paintQuality());
    if (dashjs.MediaPlayer.events.KEY_SYSTEM_SELECTED) {
      player.on(dashjs.MediaPlayer.events.KEY_SYSTEM_SELECTED, (e) => {
        if (e && e.error) {
          if (gen !== P._gen) return; // moved on already
          const detail = (e.error && (e.error.message || e.error.code)) || e.error;
          P._drmFailover(gen,
            'Protected playback failed',
            'The browser refused the key system' + (detail ? ': ' + detail : '') + '. Try another stream.'
          );
        }
      });
    }
    player.on(dashjs.MediaPlayer.events.ERROR, (e) => {
      // dash.js recovers from most errors itself; the 20 s stall timer
      // is the backstop that surfaces a dead stream.
      if (window.console && console.warn) console.warn('[vertex] dash error', e && e.error);
    });
    P._armStallTimer();
  };

  // Plain MP4 (highlights): the <video> element plays it natively.
  P._attachMp4 = function (url, gen) {
    P._attachSeq++; // invalidate any vendor attach still loading
    P._stopping = false;
    const v = els.video;
    P.levels = null;
    P._renderMenu();
    v.src = url;
    P._setStage('First frame…');
    v.play().catch(() => P._autoplayBlocked());
    P._armStallTimer();
  };

  // Raw MPEG-TS (v0.3.3, IPTV Xtream/M3U `.ts` streams): no browser
  // plays video/mp2t natively, so the vendored mpegts.js 1.8.2
  // transmuxes it in JS (demux + remux to fMP4 over MSE) — the same
  // engine iptvnator routes `.ts` to. The video element's generic
  // `playing` / `canplay` listeners clear the spinner and stamp the
  // first frame, exactly as for HLS/DASH/MP4. A dropped connection
  // reconnects via a fresh re-resolve (see onMpegTsDead); the stall
  // timer + watchdog stay the backstop, and _stopPlayback destroys
  // the player. Without MSE support the stream is reported
  // as unplayable instead of spinning forever.
  P._attachMpegTs = async function (url, gen) {
    const seq = ++P._attachSeq;
    await P._loadVendor('mpegts');
    if (gen !== P._gen || seq !== P._attachSeq) return;
    P._stopping = false;
    const v = els.video;
    P.levels = null;
    P._renderMenu();
    if (!window.mpegts || !mpegts.isSupported()) {
      P._showErrorWith(
        'Raw MPEG-TS is not playable here',
        'This browser has no Media Source support for the MPEG-TS player. Pick the HLS (.m3u8) stream type for this playlist instead.'
      );
      return;
    }
    // Buffer preset as the mpegts.js config argument. Balanced
    // passes NO config (null preset) — the exact v0.4.2 call. Low /
    // High only resize the IO stash (enableStashBuffer stays on:
    // disabling it is a known mpegts.js stutter source, and the
    // stash size is the conservative knob that still attaches).
    const tsPreset = BUFFER_PRESETS[P._bufferPref()].mpegts;
    const player = tsPreset
      ? mpegts.createPlayer({ type: 'mpegts', isLive: !!P.ctx.isLive, url }, { ...tsPreset })
      : mpegts.createPlayer({ type: 'mpegts', isLive: !!P.ctx.isLive, url });
    P.mpegts = player;
    player.attachMediaElement(v);
    player.load();
    // A dropped live TS connection (upstream close/reset, proxy
    // session gone) surfaces here as ERROR, or as LOADING_COMPLETE
    // when the upstream simply ends. mpegts.js has no useful
    // in-place reconnect for a dead proxy session, so reconnect
    // contexts go straight to a fresh re-resolve with backoff —
    // the old behaviour only logged this and let the buffer drain
    // into the stall timer and the error page. Non-reconnect
    // contexts keep the log-only behaviour (stall timer backstop).
    const onMpegTsDead = (what) => {
      if (gen !== P._gen || P.mpegts !== player) return;
      if (window.console && console.warn) console.warn('[vertex] mpegts ' + what);
      if (P.ctx && P.ctx.reconnect) P._recoverReResolve();
    };
    if (mpegts.Events && mpegts.Events.ERROR) {
      player.on(mpegts.Events.ERROR, (_type, _detail) => onMpegTsDead('error ' + _type));
    }
    if (mpegts.Events && mpegts.Events.LOADING_COMPLETE && P.ctx.isLive) {
      player.on(mpegts.Events.LOADING_COMPLETE, () => onMpegTsDead('loading complete (live EOF)'));
    }
    P._setStage('First frame…');
    v.play().catch(() => P._autoplayBlocked());
    P._armStallTimer();
  };

  P._autoplayBlocked = function () {
    els.video.muted = true;
    P._paintMute();
    els.video.play().catch(() => {});
    P._toast('Started muted — press M to unmute', 4200);
  };

  /* ------------------------------ quality / audio ------------------------------ */

  // Settings page preference (auto / 1080 / 720 / 480) and Force Low
  // Quality: applied once the level list exists.
  P.setQualityPref = function (pref, forceLow) {
    P.qualityPref = pref || 'auto';
    P.forceLow = !!forceLow;
    P._applyQualityPref();
  };

  // dash.js quality API, version-tolerant: the vendored bundle is
  // dash.js 5.x, which has NO getBitrateInfoListFor / setQualityFor /
  // setAutoSwitchQualityFor (those were the 4.x names). 5.x reads levels
  // via getRepresentationsByType, picks one via
  // setRepresentationForTypeByIndex, and toggles ABR via updateSettings.
  // Every helper degrades gracefully (old names first, then 5.x) and
  // never throws — quality selection must never break playback.
  P._dashLevels = function (player) {
    try {
      if (typeof player.getBitrateInfoListFor === 'function') {
        return (player.getBitrateInfoListFor('video') || [])
          .map((b) => ({ height: b.height || 0, bitrate: b.bitrate || 0 }));
      }
      if (typeof player.getRepresentationsByType === 'function') {
        return (player.getRepresentationsByType('video') || [])
          .map((r) => ({ height: r.height || 0, bitrate: r.bandwidth || r.bitrate || 0 }));
      }
    } catch (_) { /* fall through to [] */ }
    return [];
  };

  P._dashSetAuto = function (on) {
    const d = P.dash;
    if (!d) return;
    try {
      if (typeof d.setAutoSwitchQualityFor === 'function') { d.setAutoSwitchQualityFor('video', on); return; }
      if (typeof d.updateSettings === 'function') {
        d.updateSettings({ streaming: { abr: { autoSwitchBitrate: { video: !!on } } } });
      }
    } catch (_) { /* quality toggle is best-effort */ }
  };

  P._dashSetLevel = function (i) {
    const d = P.dash;
    if (!d) return;
    try {
      if (typeof d.setQualityFor === 'function') { d.setQualityFor('video', i); return; }
      if (typeof d.setRepresentationForTypeByIndex === 'function') {
        d.setRepresentationForTypeByIndex('video', i);
      }
    } catch (_) { /* quality pick is best-effort */ }
  };

  P._applyQualityPref = function () {
    if (P.dash) {
      const infos = P.levels;
      if (!infos || !infos.length) return;
      if (P.forceLow) {
        let lowest = 0;
        infos.forEach((l, i) => { if (l.height < infos[lowest].height) lowest = i; });
        P._dashSetAuto(false);
        P._dashSetLevel(lowest);
        P.qualityPick = lowest;
        return;
      }
      if (P.qualityPick != null) {
        P._dashSetAuto(false);
        P._dashSetLevel(P.qualityPick);
        return;
      }
      if (P.qualityPref === 'auto') { P._dashSetAuto(true); return; }
      const want = parseInt(P.qualityPref, 10);
      let best = -1;
      infos.forEach((l, i) => {
        if (l.height <= want && (best < 0 || l.height > infos[best].height)) best = i;
      });
      best = best < 0 ? 0 : best;
      best = P._guardTopLock(best);
      P._dashSetAuto(false);
      P._dashSetLevel(best);
      P.qualityPick = best;
      return;
    }
    const hls = P.hls;
    if (!hls || !P.levels || !P.levels.length) return;
    if (P.forceLow) {
      let lowest = 0;
      P.levels.forEach((l, i) => { if (l.height < P.levels[lowest].height) lowest = i; });
      hls.currentLevel = lowest;
      P.qualityPick = lowest;
      return;
    }
    if (P.qualityPick != null) { hls.currentLevel = P.qualityPick; return; }
    if (P.qualityPref === 'auto') { hls.currentLevel = -1; return; }
    const want = parseInt(P.qualityPref, 10);
    let best = -1;
    P.levels.forEach((l, i) => {
      if (l.height <= want && (best < 0 || l.height > P.levels[best].height)) best = i;
    });
    best = P._guardTopLock(best < 0 ? 0 : best);
    hls.currentLevel = best;
    P.qualityPick = best;
  };

  P._paintQuality = function () {
    // Level switch (HLS LEVEL_SWITCHED / DASH QUALITY_CHANGE_RENDERED):
    // the resolution badge follows the rendered size, and the sheet
    // re-renders if it happens to be open.
    P._paintQualityBadge();
    if (!P.menuOpen) return;
    P._renderMenu();
  };

  // Quality / audio selection, engine-agnostic: hls.js levels and
  // dash.js bitrate-info lists are both indexed the same way.
  P._setQualityAuto = function () {
    if (P.dash) P._dashSetAuto(true);
    else if (P.hls) P.hls.currentLevel = -1;
    P.qualityPick = null;
  };

  P._setQualityLevel = function (i) {
    i = P._guardTopLock(i);
    if (P.dash) {
      P._dashSetAuto(false);
      P._dashSetLevel(i);
    } else if (P.hls) P.hls.currentLevel = i;
    P.qualityPick = i;
  };

  /* ------------------------------ controls paint ------------------------------ */

  P._toggle = function () {
    // OS media keys reach here while adopted; only the focused
    // (audible) tile answers them, other tiles keep playing.
    if (P._mvAdopted && window.MultiView
        && typeof window.MultiView._adoptedFocused === 'function'
        && !window.MultiView._adoptedFocused()) return;
    const v = els.video;
    if (v.paused) {
      const wasUserPaused = P._userPaused;
      P._userPaused = false;
      // Timeshift: a user pause on live HLS/DASH resumes where it
      // paused (behind live) when the seekable window still holds
      // the pause point; otherwise it jumps to live. No-op for VOD
      // and for raw TS (see _timeshiftPause).
      if (wasUserPaused) {
        P._timeshiftResume();
        // A user pause is not a stall: re-baseline the watchdog so
        // the paused span cannot trip the ladder on the first tick
        // after resume (behind-live included — the playhead then
        // advances normally and the watchdog stays quiet).
        P._rebaselineWatchdog();
      }
      v.play().catch(() => P._autoplayBlocked());
    } else {
      P._userPaused = true;
      P._timeshiftPause();
      v.pause();
    }
  };

  P._paintPlay = function () {
    // No centre play/pause circle: the paused frame is just the picture,
    // and the bottom play button is the control.
    const glyph = els.video.paused ? SVG.play : SVG.pause;
    els.playBtn.innerHTML = glyph;
    if (els.miniPlay) els.miniPlay.innerHTML = glyph;
  };

  P._paintMute = function () {
    const v = els.video;
    els.muteBtn.innerHTML = (v.muted || v.volume === 0) ? SVG.volumeOff : SVG.volume;
    els.vol.value = v.muted ? 0 : Math.round(v.volume * 100);
  };

  P._paintFullscreen = function () {
    els.fullBtn.innerHTML = P._fsOn ? SVG.exitFullscreen : SVG.fullscreen;
  };

  // DVR seekbar state on the existing track: enabled (class dvr)
  // only when the current server's window supports seeking; a
  // live server without one is honestly disabled (class no-dvr,
  // aria-disabled) with the thumb
  // pinned at the live edge. VOD is always seekable. Painted only
  // on a state flip — _paintTime runs per timeupdate.
  P._paintSeekState = function (dvr, live) {
    const supported = live ? !!dvr : true;
    if (P._dvrSupported === supported) return;
    P._dvrSupported = supported;
    if (!els.track || !els.track.classList) return;
    els.track.classList.toggle('dvr', supported && live);
    els.track.classList.toggle('no-dvr', !supported);
    if (typeof els.track.setAttribute === 'function') {
      els.track.setAttribute('aria-disabled', supported ? 'false' : 'true');
      els.track.setAttribute('aria-label', live
        ? (supported ? 'Seek within the live DVR window' : 'Live, seeking unavailable on this server')
        : 'Seek');
    }
  };

  // Write-on-change DOM writes: _paintTime/_paintBuffer run on
  // timeupdate/progress, and at the live edge (or a stalled buffer)
  // the label and widths are identical paint after paint. Comparing
  // against the live DOM value (not a cached copy) keeps this safe
  // when the scrub painter wrote the same elements in between.
  const setText = (el, txt) => { if (el.textContent !== txt) el.textContent = txt; };
  const setStyle = (el, prop, val) => { if (el.style[prop] !== val) el.style[prop] = val; };

  P._paintTime = function () {
    const v = els.video;
    if (P.pendingSeek != null) {
      if (Math.abs(v.currentTime - P.pendingSeek) >= 1.5) return;
      clearTimeout(P._seekGuard);
      P.pendingSeek = null;
    }
    if (P.scrubbing) return;
    // One label, AniStation paintTime: `current / duration`. Live
    // reads empty at the edge (the top LIVE pill is the only LIVE
    // label — user order 2026-12-10) and the offset while timeshifted
    // behind it; the track is the DVR window (up to 5 minutes,
    // _dvrWindow) with the live position pinned at the far right,
    // so at live the thumb sits at 100% exactly as the old
    // non-seekable track did. A server with no usable window keeps
    // that pinned, disabled state — no fake seek. ctx.isLive
    // decides, not duration: some engines report a finite duration
    // for live (EVENT playlists, rolling MSE windows).
    const live = !!(P.ctx && P.ctx.isLive) || !isFinite(v.duration);
    if (live) {
      const dvr = (P.ctx && P.ctx.isLive) ? P._dvrWindow() : null;
      P._paintSeekState(dvr, true);
      let ratio = 1; // at the live edge: pinned far right
      if (P._behindLive) {
        setText(els.time, '-' + fmtClock(P._behindSeconds())
          + (dvr ? ' / ' + fmtClock(dvr.span) : '') + ' behind live');
        if (dvr) {
          ratio = Math.max(0, Math.min(1, (v.currentTime - dvr.start) / dvr.span));
        } else {
          // Behind live but the window shrank under the minimum
          // (or expired): keep the raw-window position if one
          // still exists rather than snapping to an edge.
          const win = P._liveWindow();
          const span = win ? P._livePosition(win) - win.start : 0;
          ratio = span > 0 ? Math.max(0, Math.min(1, (v.currentTime - win.start) / span)) : 0;
        }
      } else {
        setText(els.time, '');
      }
      setStyle(els.fill, 'width', (ratio * 100) + '%');
      setStyle(els.thumb, 'left', (ratio * 100) + '%');
      return;
    }
    P._paintSeekState(null, false);
    setText(els.time, fmt(v.currentTime) + ' / ' + fmt(v.duration));
    const ratio = v.duration ? v.currentTime / v.duration : 0;
    setStyle(els.fill, 'width', (ratio * 100) + '%');
    setStyle(els.thumb, 'left', (ratio * 100) + '%');
  };

  // timeupdate fires ~4x/s and _paintTime writes text + two style
  // widths; coalesce those paints onto animation frames so a burst
  // of timeupdates paints once, in step with the compositor. Direct
  // _paintTime calls (seek, metadata, scrub) stay synchronous.
  P._schedulePaintTime = function () {
    if (typeof requestAnimationFrame !== 'function') { P._paintTime(); return; }
    if (P._paintQueued) return;
    P._paintQueued = true;
    requestAnimationFrame(() => { P._paintQueued = false; P._paintTime(); });
  };

  P._paintBuffer = function () {
    const v = els.video;
    if ((P.ctx && P.ctx.isLive) || !isFinite(v.duration)) {
      // Live: buffered end inside the DVR window scale. At the
      // live edge the buffer reaches past the live position, so
      // this clamps to the full track; without a DVR window the
      // bar spans the whole track too (buffered.end / Infinity
      // would paint 0%).
      const dvr = (P.ctx && P.ctx.isLive) ? P._dvrWindow() : null;
      if (!dvr) { setStyle(els.buffer, 'width', '100%'); return; }
      const ratio = Math.max(0, Math.min(1, (P._bufEnd() - dvr.start) / dvr.span));
      setStyle(els.buffer, 'width', (ratio * 100) + '%');
      return;
    }
    if (!v.duration || !v.buffered.length) return;
    const end = v.buffered.end(v.buffered.length - 1) / v.duration;
    setStyle(els.buffer, 'width', Math.min(100, end * 100) + '%');
  };

  // Seek position (0..1) from a pointer event on the track
  // (AniStation seekRatio): the track's own box, clamped.
  // `rect` lets hover/scrub pass the track box measured once for
  // the whole gesture instead of forcing layout per pointermove.
  P._seekRatio = function (e, rect) {
    const r = rect || els.track.getBoundingClientRect();
    return Math.max(0, Math.min(1, (e.clientX - r.left) / r.width));
  };

  P._beginScrub = function () {
    P.scrubbing = true;
    P.pendingSeek = null;
    clearTimeout(P._seekGuard);
    els.track.classList.add('drag');
  };

  P.nudge = function (delta) {
    const v = els.video;
    if (P.ctx && P.ctx.isLive) {
      // Live DVR: Left/Right and the media seek keys move inside
      // the DVR window, from the live edge too (seeking back
      // enters timeshift). Clamped to the window start and the
      // live position — never past it into unbuffered future.
      // Catching up to the live position ends timeshift. No
      // window (raw TS, non-DVR server): no fake seek. Already
      // behind live with a shrunken window, forward nudges still
      // walk back to live on the raw window.
      if (P.mpegts) return;
      const dvr = P._dvrWindow();
      if (!dvr && !P._behindLive) return;
      const win = dvr || P._liveWindow();
      if (!win) return;
      const livePos = dvr ? dvr.end : P._livePosition(win);
      const cur = v.currentTime || 0;
      // Behind beyond the displayed window (long pause): the
      // floor is the playhead itself, so Left never jumps
      // FORWARD to the window start.
      const floor = Math.min(dvr ? dvr.start : win.start, cur);
      const target = Math.max(floor, Math.min(livePos, cur + delta));
      if (target === cur) return; // at live / at the floor: nothing moved
      v.currentTime = target;
      if (v.paused) P._pausePoint = { t: target };
      P._flash(delta > 0 ? 'right' : 'left', delta > 0 ? '+' + delta + 's' : delta + 's');
      const behind = livePos - target >= BEHIND_LIVE_MIN_S;
      if (behind !== P._behindLive) P._setBehindLive(behind);
      else { P._paintBehindLive(); P._paintTime(); }
      P._rebaselineWatchdog(); // a deliberate seek is not a stall jump
      return;
    }
    if (!isFinite(v.duration)) return;
    v.currentTime = Math.max(0, Math.min(v.duration, v.currentTime + delta));
    P._flash(delta > 0 ? 'right' : 'left', delta > 0 ? '+' + delta + 's' : delta + 's');
  };

  P._volumeBy = function (delta) {
    const v = els.video;
    v.volume = Math.max(0, Math.min(1, v.volume + delta));
    v.muted = v.volume === 0;
    P._paintMute();
    savePrefs({ volume: v.volume, muted: v.muted });
    P._toast(Math.round(v.volume * 100) + '%');
  };

  // VLC-style speed (AniStation v0.4.5): + / = steps 0.25x, - steps down
  // 0.25x, [ / ] fine-step 0.1x, all clamped to 0.25x–4x. Every change
  // shows a big speed toast on the ONE shared toast element ("1.5x",
  // "(fastest)"/"(slowest)" at the limits). Unlike AniStation the rate
  // PERSISTS across streams here — VertexTV's speed is a user setting
  // (savePrefs), not a per-episode one.
  P._setSpeed = function (s) {
    if (P.ctx && P.ctx.isLive) { els.video.playbackRate = 1; return; } // live 1x lock
    const want = Math.round(s * 100) / 100;
    const next = Math.max(SPEED_MIN, Math.min(SPEED_MAX, want));
    els.video.playbackRate = next;
    P.speed = next;
    savePrefs({ speed: next });
    if (P.menuOpen) P._renderMenu();
    P._speedToast(next, next !== want ? (next >= SPEED_MAX ? 'fastest' : 'slowest') : null);
  };

  P._changeSpeed = function (d) { P._setSpeed(P.speed + d); };

  // T (VLC time, AniStation): position / duration · speed, as a toast.
  // Live has no duration — it shows LIVE instead of a meaningless
  // live-edge number.
  P._showTimeOverlay = function () {
    const v = els.video;
    const live = !isFinite(v.duration);
    P._toast(live ? 'LIVE · ' + P.speed + '×' : fmt(v.currentTime) + ' / ' + fmt(v.duration) + ' · ' + P.speed + '×');
  };

  // Fullscreen toggle (AniStation v0.5.2, player.js:784-827). Branches
  // on our own fsOn flag, NEVER on document.fullscreenElement — the
  // VM's WebKitGTK consumes the F key in fullscreen (the page never
  // sees its keydown/keyup), so the browser exits fullscreen on F by
  // itself and document.fullscreenElement can read null while
  // fullscreen is active. The fullscreenchange event keeps fsOn in
  // sync. A failed requestFullscreen MUST reset fsOn (v0.4.2 bug fix).
  // The fullscreen element is #player-root (VertexTV), not the document.
  P._toggleFullscreen = function () {
    if (P._mvAdopted) return; // tile fullscreen belongs to multi-view
    if (P._fsOn) {
      P._fsOn = false;
      if (document.exitFullscreen) document.exitFullscreen().catch(() => {});
    } else {
      P._fsOn = true;
      const p = els.root.requestFullscreen ? els.root.requestFullscreen() : null;
      if (p && typeof p.catch === 'function') {
        p.catch(() => { P._fsOn = false; P._paintFullscreen(); P._applyAspect(); P._syncTopBars(); });
      }
      // Entering fullscreen hides the chrome at once (AniStation
      // v0.4.7) — the title bar is gone immediately, not after idle.
      P._hideChrome();
    }
    P._applyAspect(); // re-size the video for the new state
    P._paintFullscreen();
    P._syncTopBars(); // optimistic fsOn; fullscreenchange re-syncs for real
  };

  /* ------------------------------ mini player ------------------------------ */

  // Mini player: the player shrinks to a floating box over the list
  // while the stream keeps playing. Clean mini (user order
  // 2026-12-09): NO full-player chrome in mini — no seekbar, volume,
  // aspect, gear, multi-view or LIVE badge (CSS hides .p-chrome).
  // Only the mini bar shows: play/pause, title, expand, close. The
  // box drags anywhere in the window (wire() pointer handlers) and
  // the spot is remembered; default is the bottom-right corner.
  // Single click on the picture = play/pause, double-click =
  // expand back to the full player. Entering fullscreen exits mini
  // mode; closing the player clears it. Mini restores the full app
  // title bar (player-mode off) so the list is browsable.
  const MINI_POS_KEY = 'vertex.miniPlayerPos';
  // `size` ({ w, h }) lets drag/resize clamp against the box
  // measured once instead of a getBoundingClientRect per move;
  // a fresh measure refreshes the cache for those paths.
  P._clampMiniPos = function (x, y, size) {
    let w = size && size.w;
    let h = size && size.h;
    if (!w || !h) {
      const r = els.root.getBoundingClientRect
        ? els.root.getBoundingClientRect() : null;
      w = (r && r.width) || 360;
      h = (r && r.height) || 236;
      P._miniSize = { w, h };
    }
    const vw = window.innerWidth
      || (document.documentElement && document.documentElement.clientWidth) || w;
    const vh = window.innerHeight
      || (document.documentElement && document.documentElement.clientHeight) || h;
    return {
      x: Math.max(0, Math.min(x, Math.max(0, vw - w))),
      y: Math.max(0, Math.min(y, Math.max(0, vh - h))),
    };
  };
  P._setMiniPos = function (x, y, save, size) {
    const pos = P._clampMiniPos(x, y, size);
    P._miniPos = pos;
    els.root.style.transform = ''; // left/top are authoritative again (drag end)
    els.root.style.left = pos.x + 'px';
    els.root.style.top = pos.y + 'px';
    els.root.style.right = 'auto';
    els.root.style.bottom = 'auto';
    if (save) {
      // An immediate save (drag end) supersedes any debounced
      // resize save still holding an older spot.
      clearTimeout(P._miniSaveTimer);
      P._miniSaveTimer = null;
      try { localStorage.setItem(MINI_POS_KEY, JSON.stringify(pos)); } catch { /* private mode */ }
    }
    return pos;
  };
  // Window-resize clamp paints at once but persists debounced:
  // a drag-resize fires resize continuously, and a localStorage
  // write per event is pure churn — only the settled spot matters.
  P._saveMiniPosSoon = function (pos) {
    clearTimeout(P._miniSaveTimer);
    P._miniSaveTimer = setTimeout(() => {
      P._miniSaveTimer = null;
      try { localStorage.setItem(MINI_POS_KEY, JSON.stringify(pos)); } catch { /* private mode */ }
    }, 250);
  };
  P._clearMiniPosInline = function () {
    P._miniPos = null;
    if (!els.root.style) return;
    els.root.style.transform = '';
    els.root.style.left = '';
    els.root.style.top = '';
    els.root.style.right = '';
    els.root.style.bottom = '';
  };
  P._applySavedMiniPos = function () {
    let pos = null;
    try { pos = JSON.parse(localStorage.getItem(MINI_POS_KEY)); } catch { pos = null; }
    if (pos && isFinite(pos.x) && isFinite(pos.y)) P._setMiniPos(pos.x, pos.y, false);
    else P._clearMiniPosInline(); // CSS default: bottom-right corner
  };
  P._enterMini = function () {
    if (P._mvAdopted) { P.restoreFromMultiView('mini'); return; }
    if (document.fullscreenElement) P._toggleFullscreen();
    P.mini = true;
    P._applyAspect(); // multi-view entry hidden in mini, always
    els.root.classList.add('mini');
    P._applySavedMiniPos();
    els.miniTitle.textContent = (P.ctx && P.ctx.title) || '';
    els.miniBar.hidden = false;
    P._paintPlay();
    P._badgeDims = ''; P._paintQualityBadge(); // hidden in mini
    P._paintBehindLive();
    P.closeMenu();
    P._syncPlayerTitlebar();
    P._wake(true);
  };

  P._exitMini = function () {
    if (P._mvAdopted) { P.restoreFromMultiView('full'); return; }
    P.mini = false;
    P._applyAspect(); // windowed again: multi-view stays hidden
    els.root.classList.remove('mini');
    els.root.classList.remove('dragging');
    P._clearMiniPosInline();
    els.miniBar.hidden = true;
    P._badgeDims = ''; P._paintQualityBadge();
    P._paintBehindLive();
    P._syncPlayerTitlebar();
    P._wake();
  };

  /* ------------------------------ multi-view handoff ------------------------------
     Sportzfy-style entry (user order 2026-12-09): the multi-view
     button moves the ACTUAL #video element into a tile. The
     engine (hls.js / dash.js / mpegts.js / native) stays attached
     to the element, so playback continues with no re-resolve and
     no rebuffer. The player root hides; ctx, recovery and the
     watchdog keep running against the tile (guards use
     _pHidden()). Every exit path returns the element to its
     recorded slot in .player-shell before the surface changes:
       restoreFromMultiView('full')  expand adopted tile
       restoreFromMultiView('mini')  exit-dialog Minimize (focused)
       restoreFromMultiView('close') close all / tile X / replaced
     Server chips on the adopted tile switch through
     switchServerForMultiView, i.e. the same ctx.streamIndex +
     _loadStream path as the settings server list, so player
     state and tile highlight never desync. */

  P._restoreVideoHome = function () {
    const home = P._mvHome;
    P._mvHome = null;
    const parent = (home && home.parent) || els.shell;
    if (!parent || els.video.parentNode === parent) return;
    const next = home && home.next && home.next.parentNode === parent
      ? home.next : (parent.children && parent.children[0]) || null;
    if (next && typeof parent.insertBefore === 'function') parent.insertBefore(els.video, next);
    else parent.appendChild(els.video);
  };

  // Returns { video, item } for multiview.js to build the adopted
  // tile from, or null when there is nothing to hand off. The
  // item's servers array IS ctx.streams (live objects): chip
  // labels/health and the selected index stay in sync through
  // failover and latency re-sorts.
  P.handoffToMultiView = function () {
    const ctx = P.ctx;
    if (!ctx || els.root.hidden || P._mvAdopted) return null;
    const stream = ctx.streams ? ctx.streams[ctx.streamIndex] : null;
    if (!stream || typeof stream.resolve !== 'function') return null;
    if (document.fullscreenElement === els.root && document.exitFullscreen) {
      P._leavingFullscreen = true;
      document.exitFullscreen().catch(() => {});
    }
    P.closeMenu();
    clearTimeout(P._idle);
    els.root.classList.remove('idle');
    P._mvHome = { parent: els.video.parentNode || els.shell, next: els.video.nextSibling || null };
    P._mvSavedMuted = !!els.video.muted;
    P._mvAdopted = true;
    P._mvSuspended = false;
    P.mini = false;
    els.root.classList.remove('mini');
    els.root.classList.remove('dragging');
    P._clearMiniPosInline();
    els.miniBar.hidden = true;
    els.root.hidden = true;
    P._syncPlayerTitlebar(); // full app bar; multi-view sits under it
    return {
      video: els.video,
      item: {
        title: ctx.title || 'Stream', sub: ctx.sub || '',
        key: ctx.key || null, isLive: ctx.isLive !== false,
        adopted: true,
        // Error card up at handoff: the tile shows it (with Retry)
        // instead of a loading spinner over a dead stream.
        error: P._errorVisible ? ((els.errTitle && els.errTitle.textContent) || 'Stream unavailable') : null,
        servers: ctx.streams,
        serverIndex: ctx.streamIndex || 0,
        resolve: () => {
          const cur = P.ctx && P.ctx.streams ? P.ctx.streams[P.ctx.streamIndex] : null;
          if (!cur) return Promise.reject(new Error('No stream to resolve'));
          return cur._resolved || cur.resolve();
        },
      },
    };
  };

  P.restoreFromMultiView = function (mode) {
    if (!P._mvAdopted) return false;
    P._restoreVideoHome();
    P._mvAdopted = false;
    P._mvSuspended = false;
    els.video.muted = P._mvSavedMuted;
    els.root.hidden = false;
    if (mode === 'close') { P.close(); return true; }
    P._paintMute();
    P._paintPlay();
    P._mediaSyncState();
    if (mode === 'mini') P._enterMini();
    else {
      P.mini = false;
      els.root.classList.remove('mini');
      els.miniBar.hidden = true;
      P._syncPlayerTitlebar();
      P._wake();
    }
    return true;
  };

  // Adopted-tile server chip: same switch as the settings list.
  // Returns false for an unavailable server (multi-view toasts;
  // the player toast lives in the hidden root).
  P.switchServerForMultiView = function (i) {
    if (!P._mvAdopted || !P.ctx || !P.ctx.streams[i]) return false;
    const s = P.ctx.streams[i];
    if (s.available === false) return false;
    if (i === P.ctx.streamIndex) return true;
    P.ctx.streamIndex = i;
    P._manualPick = true; // manual switch beats any late race
    P._failoverTried = new Set();
    P._loadStream(P._gen);
    return true;
  };

  // Adopted-tile Retry button: the error card's Retry, verbatim
  // semantics (fresh resolve for the current server).
  P.retryFromMultiView = function () {
    if (!P.ctx) return false;
    P._hideError();
    els.spinner.classList.add('on');
    P._failoverTried = new Set();
    const cur = P.ctx.streams[P.ctx.streamIndex];
    if (cur) { cur._resolved = null; cur.failReason = null; }
    P._loadStream(P._gen);
    return true;
  };

  // Multi-view "Add more" hides the session and pauses tiles on
  // purpose; the watchdog/stall timer must not read that pause
  // as a dead live stream and escalate behind the list.
  P.setMultiViewSuspended = function (on) {
    P._mvSuspended = !!on;
    if (!on && P._mvAdopted) P._rebaselineWatchdog();
  };

  /* ------------------------------ maximised state ------------------------------ */

  // The window can be maximised outside the player's own button, so the
  // title-bar rule is re-read from the window whenever the state may have
  // changed — on open, on fullscreen changes, and on window resizes.
  // The maximise glyph itself lives on the app bar and is app.js's
  // syncTbWinMax; this only feeds syncTopBars (maximised + idle hides
  // the title bar).
  P._syncMaximized = function () {
    const w = tauriWindow();
    if (!w || !w.isMaximized) { P._winMax = false; P._syncTopBars(); return; }
    w.isMaximized()
      .then((m) => {
        P._winMax = !!m;
        P._syncTopBars();
      })
      .catch(() => { P._winMax = false; P._syncTopBars(); });
  };

  P._onFullscreenChange = function () {
    // The fullscreenchange event is the source of truth for fsOn
    // (WebKitGTK F-key quirk — see _toggleFullscreen).
    const fs = document.fullscreenElement === els.root;
    P._fsOn = fs;
    P._applyAspect();
    P._paintFullscreen();
    P._syncTopBars();
    if (fs) {
      // Entering fullscreen by any path hides the chrome at once. Mini
      // mode ends here — a fullscreen mini box is just the player.
      if (P.mini) P._exitMini();
      P._hideChrome();
      return;
    }
    if (els.root.hidden || P._leavingFullscreen) {
      P._leavingFullscreen = false;
      return;
    }
    // Left fullscreen without the fullscreen button (Esc or the system).
    // No "Press Esc again" hint here (AniStation deliberately removed
    // it): the exit event cannot tell an F-exit from an Esc-exit in
    // this WebKitGTK, so the hint fired wrongly after every F-exit.
  };

  /* ------------------------------ settings sheet ------------------------------
     AniStation v0.5.2 sheet (player.js:1071-1292): top-right Liquid Glass
     panel (#pSheet) + transparent backdrop + ONE shared submenu overlay
     (#pSheetPop) anchored to the clicked row. Rows, top to bottom:
     Quality, Server, Aspect ratio (fullscreen only), Playback speed,
     Keyboard shortcuts (collapsible), diagnostics footer. No CC /
     subtitles, audio track, download, auto-skip or auto-next — sports
     streams carry none of those. Picker rows open the shared box;
     the panel itself never grows. */

  const fmtSpeed = (s) => (Math.round(s * 100) / 100) + '×';

  function escHtml(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, (c) => ({
      '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
    }[c]));
  }

  P.openMenu = function (focus) {
    P.menuOpen = true; // sheet open (AniStation sheetOpen)
    els.sheetBackdrop.classList.remove('hidden');
    els.sheet.classList.remove('hidden');
    P._renderMenu();
    if (focus === 'stream') {
      const a = els.sheetBody.querySelector('[data-pop="server"]');
      if (a) P._openPop('server', a);
    } else if (focus === 'quality') {
      const a = els.sheetBody.querySelector('[data-pop="quality"]');
      if (a) P._openPop('quality', a);
    }
    P._wake(true); // sheet open: the idle timer never hides chrome
  };

  P.toggleMenu = function (focus) {
    if (P.menuOpen) P.closeMenu();
    else P.openMenu(focus);
  };

  P.closeMenu = function () {
    P.menuOpen = false;
    P._closePop();
    els.sheet.classList.add('hidden');
    els.sheetBackdrop.classList.add('hidden');
    els.sheetBody.replaceChildren();
    P._wake(); // re-arm the idle auto-hide timer
  };

  P._closePop = function () {
    P._popKind = null;
    els.sheetPop.classList.add('hidden');
  };

  // One submenu option: name + optional description line, optional
  // Fastest badge, white-pill + check when active (AniStation .p-pop-opt).
  P._popOpt = function (name, desc, active, attrs, badge, cls) {
    return '<button type="button" class="p-pop-opt' + (active ? ' active' : '')
      + (cls ? ' ' + cls : '') + '" ' + (attrs || '') + '>'
      + '<span class="opt-txt"><span class="opt-name">' + escHtml(name) + '</span>'
      + (desc ? '<span class="opt-desc">' + escHtml(desc) + '</span>' : '') + '</span>'
      + (badge ? '<span class="pm-fastest">' + escHtml(badge) + '</span>' : '')
      + (active ? '<span class="opt-check">' + SVG.check + '</span>' : '') + '</button>';
  };

  // Inline picker box: one small box anchored to the clicked row, the
  // same width as the panel, floating over the rows below it (never
  // pushing the panel taller). Positioned against .player-shell so it
  // works windowed and in fullscreen alike; flipped above the row if
  // it would overflow the bottom.
  P._openPop = function (kind, anchor) {
    const pop = els.sheetPop;
    let html = '';
    if (kind === 'quality') {
      const order = (P.levels || []).map((l, i) => ({ l, i })).sort((a, b) => (b.l.height || 0) - (a.l.height || 0));
      const sub = (h) => (h >= 1080 ? 'Full HD' : h >= 720 ? 'HD' : h >= 480 ? 'SD' : h > 0 ? 'Low' : '');
      html = P._popOpt('Auto', 'Best available', P.qualityPick == null, 'data-q="-1"');
      order.forEach(({ l, i }, pos) => {
        const label = l.height ? l.height + 'p'
          : l.bitrate > 0 ? Math.round(l.bitrate / 1000) + 'k'
          : 'Level ' + (pos + 1);
        html += P._popOpt(label, sub(l.height), P.qualityPick === i, 'data-q="' + i + '"');
      });
    } else if (kind === 'server') {
      // VertexTV's server list (app.js play flow): name + measured latency
      // beside it, Fastest badge on the fastest. A server with no
      // measurement yet shows no latency value — never a fake number.
      // Unavailable servers carry their real failure reason.
      const streams = P.ctx ? P.ctx.streams : [];
      html = streams.map((s, i) => {
        const lat = P._latencyText(s);
        // Known-offline servers (probe verdict, race 403/404, or
        // tokenless in the feed) are labelled Offline and muted
        // monochrome. They stay SELECTABLE while they carry a
        // stream URL — a probe can be stale, and trying is the
        // only way to prove recovery; only tokenless servers
        // refuse the tap (there is nothing to resolve).
        const offline = s.available === false || s.health === 'offline';
        const desc = s.available === false
          ? 'Offline — ' + (s.failReason || 'no stream URL in the feed')
          : offline
            ? 'Offline' + (s.failReason ? ' — ' + s.failReason : '')
            : (lat || (s.failReason ? 'Failed: ' + s.failReason : ''));
        const attrs = 'data-s="' + i + '"'
          + (offline && s.available !== false
            ? ' title="Offline — select to try anyway"' : '');
        return P._popOpt(s.label || ('Stream ' + (i + 1)), desc,
          P.ctx.streamIndex === i, attrs,
          offline ? 'Offline' : s.fastest ? 'Fastest' : '',
          offline ? 'is-offline' : '');
      }).join('');
    } else if (kind === 'speed') {
      html = SPEEDS.map((s) => P._popOpt(fmtSpeed(s), '',
        P.speed === s, 'data-sp="' + s + '"')).join('');
    } else if (kind === 'aspect') {
      html = ASPECTS.map((r) => P._popOpt(r, '',
        normAspect(P.aspectRatio) === r, 'data-ar="' + r + '"')).join('');
    }
    pop.innerHTML = html;
    pop.querySelectorAll('[data-q]').forEach((b) => b.onclick = () => {
      const q = Number(b.dataset.q);
      if (q === -1) P._setQualityAuto();
      else P._setQualityLevel(q);
      P._closePop();
      P._renderMenu();
    });
    pop.querySelectorAll('[data-s]').forEach((b) => b.onclick = () => {
      const i = Number(b.dataset.s);
      const s = P.ctx.streams[i];
      if (!s) return;
      if (s.available === false) {
        P._toast('“' + (s.label || 'Server') + '” ' + (s.failReason ? s.failReason : 'has no stream URL in the feed right now.'));
        return;
      }
      if (i === P.ctx.streamIndex) { P._closePop(); return; }
      P.ctx.streamIndex = i;
      P._failoverTried = new Set();
      P.closeMenu();
      P._loadStream(P._gen);
    });
    pop.querySelectorAll('[data-sp]').forEach((b) => b.onclick = () => {
      P._closePop();
      P._setSpeed(Number(b.dataset.sp)); // toasts + re-renders the sheet
    });
    pop.querySelectorAll('[data-ar]').forEach((b) => b.onclick = () => {
      P.aspectRatio = b.dataset.ar;
      savePrefs({ aspectRatio: P.aspectRatio });
      P._applyAspect();
      P._closePop();
      P._renderMenu();
    });
    P._popKind = kind;
    pop.classList.remove('hidden');
    pop.style.visibility = 'hidden';
    const wr = els.shell.getBoundingClientRect();
    const sr = els.sheet.getBoundingClientRect();
    const ar = anchor.getBoundingClientRect();
    const ph = pop.offsetHeight;
    let top = ar.bottom - wr.top + 4;
    if (top + ph > wr.height - 8) top = Math.max(8, ar.top - wr.top - ph - 4);
    pop.style.left = (sr.left - wr.left) + 'px';
    pop.style.top = top + 'px';
    pop.style.width = sr.width + 'px';
    pop.style.visibility = '';
    els.sheetBody.querySelectorAll('[data-pop]').forEach((b) => b.setAttribute('aria-expanded', b.dataset.pop === kind ? 'true' : 'false'));
  };

  P._setRow = function (icon, label, value, kind) {
    return '<button type="button" class="p-set-row" data-pop="' + kind + '" aria-haspopup="true" aria-expanded="false">'
      + '<span class="row-ico">' + icon + '</span><span class="lbl">' + escHtml(label) + '</span>'
      + '<span class="row-val">' + escHtml(value) + '</span><span class="row-chev">' + SVG.chevronRight + '</span></button>';
  };

  // Every entry maps to a real handler in the keydown listener (or a
  // real mouse gesture); nothing here is fake. AniStation B / C / V /
  // N / P rows are dropped — no sub/dub, subtitles or episodes here.
  const KEYS_HELP = [
    ['Space / K', 'Play / pause'],
    ['Left / Right', 'Seek 10 seconds'],
    // Up / Down is volume, EXCEPT on channel / IPTV lists where the
    // app provides window.__zap — there it zaps channels (TV-style)
    // and volume stays on the slider / mouse wheel.
    ['Up / Down', 'Volume (zap channel on channel lists)'],
    ['0-9', 'Go to channel number (channel lists)'],
    ['Media keys', 'Play / pause / stop / seek / zap'],
    ['Click video', 'Toggle chrome (never pauses)'],
    ['Double-click sides', 'Seek 10 seconds'],
    ['Double-click centre', 'Fullscreen'],
    ['M', 'Mute / unmute'],
    ['A', 'Cycle aspect ratio (fullscreen only)'],
    ['F', 'Fullscreen'],
    ['+ / =', 'Faster, 0.25x steps (max 4x)'],
    ['−', 'Slower, 0.25x steps (min 0.25x)'],
    ['[ / ]', 'Fine speed, 0.1x steps'],
    ['S', 'Stop playback'],
    ['T', 'Show time / speed'],
    ['Esc', 'Close settings, then player'],
  ];
  // Shortcut rows are static: build their HTML once, not on every
  // sheet re-render (quality/server/speed/aspect picks re-render).
  const KEYS_HTML = KEYS_HELP.map(([k, a]) => '<div class="p-sheet-row"><div class="row-head"><div><div class="lbl">' + escHtml(k) + '</div></div></div><div class="val">' + escHtml(a) + '</div></div>').join('');

  P._renderMenu = function (preservePop) {
    if (!P.menuOpen) return;
    // Background re-renders (manifest parsed, level switched, first
    // frame) must NOT close an open picker box — keep the same box
    // open, re-anchored to its (rebuilt) row, with fresh values.
    const wasPop = preservePop ? P._popKind : null;
    if (!wasPop) P._closePop();
    const hasStream = !!(P.hls || P.dash || els.video.src);
    let html = '';
    const qVal = P.levels && P.levels.length
      ? (P.qualityPick == null ? 'Auto'
        : ((P.levels[P.qualityPick] && P.levels[P.qualityPick].height ? P.levels[P.qualityPick].height + 'p' : 'Auto')))
      : 'Auto';
    html += P._setRow(SVG.gauge, 'Quality', qVal, 'quality');
    const cur = P.ctx && P.ctx.streams ? P.ctx.streams[P.ctx.streamIndex] : null;
    const curOffline = cur && (cur.available === false || cur.health === 'offline');
    html += P._setRow(SVG.server, 'Server',
      ((cur && cur.label) || 'Auto') + (curOffline ? ' (Offline)' : ''), 'server');
    // Aspect ratio — fullscreen ONLY (AniStation v0.4.2): windowed A
    // does nothing and the row is hidden, like the button.
    if (P._fsOn) html += P._setRow(SVG.fullscreen, 'Aspect ratio', normAspect(P.aspectRatio), 'aspect');
    html += P._setRow(SVG.clock, 'Playback speed', fmtSpeed(P.speed), 'speed');
    // Keyboard shortcuts — collapsed by default; the header toggles
    // the list in place, state persists in localStorage so a re-render
    // never resets the user's choice.
    const keysOpen = (() => { try { return localStorage.getItem('vertex.player.keysOpen') === '1'; } catch { return false; } })();
    html += '<button type="button" class="p-keys-head" id="keysToggle" aria-expanded="' + keysOpen + '" aria-controls="keysList"><span>Keyboard shortcuts</span><span class="row-chev">' + SVG.chevronDown + '</span></button>';
    html += '<div class="p-keys-list' + (keysOpen ? ' open' : '') + '" id="keysList">'
      + KEYS_HTML + '</div>';
    // Diagnostics footer (AniStation): one muted line — how long the
    // stream took to reach its first frame. "—" until it has.
    const ttf = P._diag && P._diag.tFirstFrame
      ? ((P._diag.tFirstFrame - P._diag.tOpen) / 1000).toFixed(1) + 's' : '—';
    html += '<div class="p-sheet-foot">Stream started in ' + ttf + '</div>';
    els.sheetBody.innerHTML = html;
    const keysToggle = els.sheetBody.querySelector('#keysToggle');
    if (keysToggle) keysToggle.onclick = () => {
      const open = keysToggle.getAttribute('aria-expanded') !== 'true';
      keysToggle.setAttribute('aria-expanded', String(open));
      els.sheetBody.querySelector('#keysList').classList.toggle('open', open);
      try { localStorage.setItem('vertex.player.keysOpen', open ? '1' : '0'); } catch { /* ignore */ }
    };
    els.sheetBody.querySelectorAll('[data-pop]').forEach((b) => b.onclick = (e) => {
      e.stopPropagation();
      const kind = b.dataset.pop;
      if (P._popKind === kind) { P._closePop(); return; }
      P._openPop(kind, b);
    });
    if (!hasStream) {
      // Quality / speed need a manifest; the server list stays live —
      // it is the way out of an error state (see btnSwitchServer).
      els.sheetBody.querySelectorAll('[data-pop="quality"], [data-pop="speed"], [data-pop="aspect"]').forEach((b) => { b.disabled = true; });
    }
    if (wasPop) {
      const anchor = els.sheetBody.querySelector('[data-pop="' + wasPop + '"]');
      if (anchor && !anchor.disabled) P._openPop(wasPop, anchor);
    }
  };

  P._latencyText = function (s) {
    if (!s || s.latencyMs == null || !isFinite(s.latencyMs)) return '';
    return s.latencyMs < 1000 ? Math.round(s.latencyMs) + 'ms' : (s.latencyMs / 1000).toFixed(1) + 's';
  };

  P.getDiagnostics = function () {
    return {
      provider: (P.ctx && P.ctx.streams && P.ctx.streams[P.ctx.streamIndex] && P.ctx.streams[P.ctx.streamIndex].label) || null,
      secondsToManifest: P._diag && P._diag.tManifest ? +((P._diag.tManifest - P._diag.tOpen) / 1000).toFixed(2) : null,
      secondsToFirstFrame: P._diag && P._diag.tFirstFrame ? +((P._diag.tFirstFrame - P._diag.tOpen) / 1000).toFixed(2) : null,
    };
  };

  /* ------------------------------ buffer preference / vendor ------------------------------ */

  // Read at attach time: the Settings page owns localStorage
  // 'vertex.bufferPref', this only validates + caches it. Unknown /
  // missing values are Balanced (the v0.4.2 behaviour).
  P._bufferPref = function () {
    let pref = null;
    try { pref = localStorage.getItem(BUFFER_PREF_KEY); } catch (_) { /* private mode */ }
    if (!BUFFER_PRESETS[pref]) pref = 'balanced';
    P.bufferPref = pref;
    return pref;
  };

  // Settings wiring entry point. Persists the choice and applies it
  // to the NEXT attach for every engine; a running DASH/HLS buffer is
  // also nudged live (buffer sizes only — liveDelay /
  // liveSyncDuration position targets move on next attach, so
  // changing the setting never seeks the picture). Returns the
  // normalised preference actually stored.
  P.setBufferPref = function (pref) {
    if (!BUFFER_PRESETS[pref]) pref = 'balanced';
    P.bufferPref = pref;
    try { localStorage.setItem(BUFFER_PREF_KEY, pref); } catch (_) { /* quota */ }
    const preset = BUFFER_PRESETS[pref];
    if (P.dash && typeof P.dash.updateSettings === 'function') {
      try {
        P.dash.updateSettings({
          streaming: { buffer: { bufferTimeAtTopQuality: preset.dash.bufferTimeAtTopQuality, bufferTimeDefault: preset.dash.bufferTimeDefault } },
        });
      } catch (_) { /* next attach still applies it */ }
    }
    if (P.hls && P.hls.config) {
      try {
        P.hls.config.maxBufferLength = preset.hls.maxBufferLength;
        if (preset.hls.maxMaxBufferLength) P.hls.config.maxMaxBufferLength = preset.hls.maxMaxBufferLength;
        if (preset.hls.maxBufferSize) P.hls.config.maxBufferSize = preset.hls.maxBufferSize;
        if (preset.hls.backBufferLength) P.hls.config.backBufferLength = preset.hls.backBufferLength;
      } catch (_) { /* next attach still applies it */ }
    }
    return pref;
  };

  // Vendor lazy-load (Phase-0 window.__loadVendor in index.html):
  // resolves the engine global, loading its script on demand when
  // the head tags are gone. A failed load resolves null and the
  // attach step's existing unsupported-engine path reports it; a
  // hung load is bounded by the stall timer _loadStream already
  // armed before resolving. Callers generation-guard the await.
  P._loadVendor = async function (kind) {
    const GLOBAL = { hls: 'Hls', dash: 'dashjs', mpegts: 'mpegts' };
    try {
      if (typeof window.__loadVendor === 'function') await window.__loadVendor(kind);
    } catch (_) { /* fall through: global check / unsupported path decides */ }
    return window[GLOBAL[kind]] || null;
  };

  /* ------------------------------ media keys ------------------------------
     AniFam's proven mediakeys.js pattern, folded into the player:
     navigator.mediaSession (OS media overlay / SMTC on Windows
     WebView2) registered on open and cleared on close so the keys go
     back to whatever else is playing, plus a Media* keydown fallback
     for engines without mediaSession (WebKitGTK). Play/pause route
     through _toggle so timeshift resume and _userPaused stay
     truthful; stop is the S-key behaviour (close, back to the list);
     next/previous track zap channels and are only registered while
     the app provides window.__zap. */

  P._mediaSession = function () {
    try {
      const s = typeof navigator !== 'undefined' ? navigator.mediaSession : null;
      return s && typeof s.setActionHandler === 'function' ? s : null;
    } catch (_) { return null; }
  };

  P._mediaRegister = function () {
    const session = P._mediaSession();
    if (!session) return;
    const zap = P._zap();
    const handlers = {
      play: () => { if (els.video.paused) P._toggle(); },
      pause: () => { if (!els.video.paused) P._toggle(); },
      stop: () => P.close(),
      // No channel list, no next/previous handlers: the OS overlay
      // must not offer track buttons that do nothing.
      nexttrack: zap ? () => P._zapStep(1) : null,
      previoustrack: zap ? () => P._zapStep(-1) : null,
      seekbackward: (d) => P.nudge(-((d && d.seekOffset) || 10)),
      seekforward: (d) => P.nudge((d && d.seekOffset) || 10),
      seekto: (d) => { if (d && typeof d.seekTime === 'number') P._seekTo(d.seekTime); },
    };
    for (const action of Object.keys(handlers)) {
      try { session.setActionHandler(action, handlers[action]); }
      catch (_) { /* an engine that knows mediaSession but not this action */ }
    }
  };

  // Name what is playing now (open, and after a zap). Re-registers
  // first so next/previous track appear/disappear with __zap.
  P._mediaUpdate = function (titleOverride) {
    const session = P._mediaSession();
    if (!session) return;
    P._mediaRegister();
    P._mediaPosKey = null; // new stream: the OS position starts over
    const ctx = P.ctx || {};
    const poster = typeof ctx.poster === 'string' ? ctx.poster : '';
    try {
      if (typeof MediaMetadata === 'function') {
        session.metadata = new MediaMetadata({
          title: titleOverride || ctx.title || 'VertexTV',
          artist: ctx.sub || '',
          album: 'VertexTV',
          // Artwork must be fetchable by the OS shell; only https
          // posters qualify (a loopback proxy URL would just fail).
          artwork: poster.startsWith('https://') ? [{ src: poster }] : [],
        });
      }
    } catch (_) { /* metadata is decoration; never break playback for it */ }
    P._mediaSyncState();
  };

  P._mediaSyncState = function () {
    const session = P._mediaSession();
    if (!session) return;
    try {
      session.playbackState = _pHidden() ? 'none' : (els.video.paused ? 'paused' : 'playing');
    } catch (_) { /* read-only in some engines */ }
    P._mediaSyncPosition(true);
  };

  // Position for the OS scrubber, throttled to 1 s and deduped
  // (AniFam). VOD reports the element timeline; live reports the
  // position inside the seekable DVR window with the live position
  // as the end, so the scrubber sits at the right edge at live and
  // behind it while timeshifted. seekto times are in this same
  // window-relative scale (see _seekTo).
  P._mediaSyncPosition = function (force) {
    const session = P._mediaSession();
    if (!session || typeof session.setPositionState !== 'function') return;
    if (_pHidden() || !P.ctx) return;
    const v = els.video;
    let duration, position;
    if (P.ctx.isLive) {
      // Live: the DVR window scale (capped at 5 minutes, same as
      // the seekbar and _seekTo). No usable window: report the
      // raw window if one exists, else nothing — the OS scrubber
      // must not offer a seek the stream cannot honour.
      const dvr = P._dvrWindow();
      if (dvr) {
        duration = dvr.span;
        position = (v.currentTime || 0) - dvr.start;
      } else {
        const win = P._liveWindow();
        if (!win) return;
        duration = P._livePosition(win) - win.start;
        position = (v.currentTime || 0) - win.start;
        if (!(duration > 0)) return;
      }
    } else if (isFinite(v.duration) && v.duration > 0) {
      duration = v.duration;
      position = v.currentTime || 0;
    } else return;
    const now = Date.now();
    if (!force && now - P._mediaPosAt < 1000) return;
    P._mediaPosAt = now;
    const state = {
      duration,
      position: Math.max(0, Math.min(duration, position)),
      playbackRate: v.playbackRate || 1,
    };
    const key = state.duration + '|' + state.position + '|' + state.playbackRate;
    if (key === P._mediaPosKey) return;
    P._mediaPosKey = key;
    try { session.setPositionState(state); } catch (_) { /* decoration too */ }
  };

  // Player closed: hand the keys back to the rest of the system.
  P._mediaClear = function () {
    const session = P._mediaSession();
    P._mediaPosKey = null;
    if (!session) return;
    for (const action of ['play', 'pause', 'stop', 'nexttrack', 'previoustrack', 'seekbackward', 'seekforward', 'seekto']) {
      try { session.setActionHandler(action, null); } catch (_) { /* already gone */ }
    }
    try { session.metadata = null; session.playbackState = 'none'; }
    catch (_) { /* nothing left to clear */ }
  };

  /* ------------------------------ channel zapping (player half) ------------------------------
     The app owns the channel list: while a channel / IPTV list is
     playing it sets window.__zap = { next(), prev(), goto(n),
     label() }, each returning the new channel title or null when
     there is nowhere to go, and clears it for matches/highlights.
     ArrowUp = next channel, ArrowDown = previous (TV CH+/-); they
     only zap while __zap is present — otherwise Up/Down stays
     volume, exactly as before. On a channel list volume is the
     slider / mouse wheel / M. Digit keys accumulate a channel
     number for 1.5 s, then goto() it. */

  P._zap = function () {
    const z = typeof window !== 'undefined' ? window.__zap : null;
    return z && typeof z.next === 'function' && typeof z.prev === 'function'
      && typeof z.goto === 'function' ? z : null;
  };

  P._zapOverlay = function (text) {
    P._wake();
    P._toast(text, 2600); // brief channel-name overlay on the shared toast
  };

  // Returns true when the key was consumed by zapping.
  P._zapStep = function (dir) {
    const zap = P._zap();
    if (!zap) return false;
    P._zapCancel();
    if (P.menuOpen) P.closeMenu(); // zapping dismisses the sheet
    let title = null;
    try { title = dir > 0 ? zap.next() : zap.prev(); }
    catch (_) { return true; } // app-side failure must not fall through to volume
    if (title) {
      let label = null;
      try { label = typeof zap.label === 'function' ? zap.label() : null; } catch (_) { label = null; }
      // label() is the app's "number + title" form when it has one.
      P._zapOverlay(label && label !== title ? label : title);
      P._mediaUpdate(title);
    } else {
      P._zapOverlay('No more channels');
    }
    return true;
  };

  P._zapDigit = function (digit) {
    if (!P._zap()) return false;
    if (P._zapDigits.length < 4) P._zapDigits += digit;
    P._zapOverlay('Channel ' + P._zapDigits);
    clearTimeout(P._zapTimer);
    P._zapTimer = setTimeout(() => P._zapCommit(), ZAP_DIGIT_WINDOW_MS);
    return true;
  };

  P._zapCommit = function () {
    const digits = P._zapDigits;
    P._zapCancel();
    const zap = P._zap();
    if (!zap || !digits) return;
    if (P.menuOpen) P.closeMenu();
    const n = parseInt(digits, 10);
    let title = null;
    try { title = zap.goto(n); } catch (_) { title = null; }
    if (title) {
      P._zapOverlay(String(title).startsWith(digits) ? title : digits + ' — ' + title);
      P._mediaUpdate(title);
    } else {
      P._zapOverlay('Channel ' + n + ' not found');
    }
  };

  // Returns true when a pending digit entry was cancelled.
  P._zapCancel = function () {
    const had = !!P._zapDigits;
    P._zapDigits = '';
    if (P._zapTimer) { clearTimeout(P._zapTimer); P._zapTimer = null; }
    return had;
  };

  /* ------------------------------ quality badge ------------------------------
     Actual rendered resolution (videoWidth/videoHeight — what the
     ABR really picked, not the menu's promise) on the Phase-0
     .quality-badge chip, lifted above the bottom chrome and tagged
     .p-chrome so idle hides it with the rest. Hidden while the size
     is unknown and in mini mode (the 360px box has no room). */

  P._qualityLabel = function (w, h) {
    if (!(w > 0) && !(h > 0)) return '';
    if (h >= 2160 || w >= 3840) return '4K';
    if (h >= 1080 || w >= 1920) return 'FHD';
    if (h >= 720 || w >= 1280) return 'HD';
    return 'SD';
  };

  P._paintQualityBadge = function () {
    const el = els.qualityBadge;
    if (!el) return;
    const v = els.video;
    const w = v.videoWidth || 0, h = v.videoHeight || 0;
    const dims = w + 'x' + h;
    if (dims === P._badgeDims && !els.root.hidden && !P.mini) return;
    P._badgeDims = dims;
    const label = P._qualityLabel(w, h);
    el.textContent = label ? label + (h ? ' ' + h + 'p' : '') : '';
    el.hidden = !label || els.root.hidden || P.mini;
  };

  P._hideQualityBadge = function () {
    P._badgeDims = '';
    if (els.qualityBadge) els.qualityBadge.hidden = true;
  };

  /* ------------------------------ timeshift (pause live) ------------------------------
     HLS/DASH only: pausing live records the pause point; resuming
     plays on from there, behind the live position, with a
     "Behind live" indicator + Go Live button, for as long as the
     seekable (DVR) window still holds the point. If the point fell
     out of the window, resume jumps to live (the old behaviour).
     DASH liveCatchup is disabled while behind so dash.js cannot
     drag the playhead back to the edge; hls.js has no equivalent
     pull except its stall nudge toward liveSyncPosition, which only
     fires on a real stall. The watchdog needs no special case for
     playing behind live — the playhead advances normally — beyond
     the resume re-baseline in _toggle and the trip-2 resync guard.
     Raw TS limit: mpegts.js transmuxes to MSE with no seekable DVR
     window, so there is nothing to timeshift in; pause keeps
     filling the stash/MSE buffer exactly as before and resume
     plays from the buffered position. No indicator, no breakage. */

  // HLS playlist window from hls.js level details (the parsed
  // manifest): first fragment start to last fragment end, in the
  // element timeline (the same timeline liveSyncPosition uses).
  // Null for missing/degenerate details. This is the server's real
  // DVR depth — the element seekable range under MSE only reports
  // the buffered tail, which would hide most of the window.
  P._hlsManifestWindow = function (details) {
    try {
      const frags = details && details.fragments;
      if (!frags || !frags.length) return null;
      const first = frags[0];
      const last = frags[frags.length - 1];
      if (!isFinite(first.start) || !isFinite(last.start)
          || !isFinite(last.duration) || last.duration <= 0) return null;
      const start = first.start;
      const end = last.start + last.duration;
      if (end <= start) return null;
      return { start, end };
    } catch (_) { return null; }
  };

  // The stream's raw DVR/timeshift window, or null when there is
  // no usable window (TS, pre-manifest, degenerate ranges).
  // HLS reads the manifest window from the current level's
  // details; DASH and native HLS expose theirs through the
  // element seekable range (dash.js maps the MPD
  // timeShiftBufferDepth onto it; dash.js 5.x has no DVR API).
  P._liveWindow = function () {
    const v = els.video;
    if (P.hls && P.hls.levels && P.hls.levels.length) {
      const cur = P.hls.levels[P.hls.currentLevel];
      let win = cur ? P._hlsManifestWindow(cur.details) : null;
      if (!win) {
        for (const level of P.hls.levels) {
          win = level && P._hlsManifestWindow(level.details);
          if (win) break;
        }
      }
      // Timeline sanity: liveSyncPosition must sit in/near the
      // manifest window. A details timeline that disagrees with
      // the element (discontinuity rebase) is discarded in favour
      // of the seekable range rather than painting a wrong window.
      if (win && (!isFinite(P.hls.liveSyncPosition)
          || (P.hls.liveSyncPosition >= win.start - 120
            && P.hls.liveSyncPosition <= win.end + 120))) {
        return { start: win.start, end: win.end, source: 'hls-manifest' };
      }
    }
    try {
      if (!v.seekable || !v.seekable.length) return null;
      const start = v.seekable.start(0);
      const end = v.seekable.end(v.seekable.length - 1);
      if (!isFinite(start) || !isFinite(end) || end <= start) return null;
      return { start, end, source: 'seekable' };
    } catch (_) { return null; }
  };

  // The seekbar's DVR window for the CURRENT server: the raw
  // window capped to the last DVR_WINDOW_S (5 minutes) behind the
  // live position, recalculated on every read so a server switch
  // (or a sliding playlist) is reflected immediately. Null when
  // seeking is not honestly supported: VOD, raw TS, no window
  // yet, or a window holding less than DVR_MIN_S behind live.
  // { start, end: live position, span, rawStart, rawEnd, source,
  //   capped } — end is the live position, the track's right edge.
  P._dvrWindow = function () {
    if (!P.ctx || !P.ctx.isLive || P.mpegts) return null;
    const win = P._liveWindow();
    if (!win) return null;
    const livePos = P._livePosition(win);
    const start = Math.max(win.start, livePos - DVR_WINDOW_S);
    const span = livePos - start;
    if (span < DVR_MIN_S) return null;
    return {
      start, end: livePos, span,
      rawStart: win.start, rawEnd: win.end, source: win.source,
      capped: start > win.start,
    };
  };

  // Scrub the DVR track: ratio 0..1 across the window, clamped;
  // landing within BEHIND_LIVE_MIN_S of the live position snaps
  // to live (the right edge IS the return-to-live control).
  // Returns the seek target, or false when unsupported.
  P._dvrSeekToRatio = function (ratio) {
    const dvr = P._dvrWindow();
    if (!dvr || !isFinite(ratio)) return false;
    const r = Math.max(0, Math.min(1, ratio));
    let target = dvr.start + r * dvr.span;
    const behind = dvr.end - target >= BEHIND_LIVE_MIN_S;
    if (!behind) target = dvr.end;
    const v = els.video;
    P.pendingSeek = target;
    clearTimeout(P._seekGuard);
    P._seekGuard = setTimeout(() => { P.pendingSeek = null; P._paintTime(); }, 5000);
    v.currentTime = target;
    if (v.paused) P._pausePoint = { t: target };
    P._setBehindLive(behind);
    P._rebaselineWatchdog(); // a deliberate seek is not a stall jump
    return target;
  };

  // Where "live" playback sits inside the window: hls.js knows its
  // sync target; DASH trails the edge by the attached liveDelay;
  // anything else sits at the edge. (The raw seekable end is the
  // playlist edge, ~a sync-duration AHEAD of normal playback, so
  // measuring "behind" from it would call even live playback
  // behind.)
  P._livePosition = function (win) {
    let pos = win.end;
    if (P.hls && isFinite(P.hls.liveSyncPosition)) pos = P.hls.liveSyncPosition;
    else if (P.dash) pos = win.end - (P._liveDelayS || 12);
    return Math.max(win.start, Math.min(win.end, pos));
  };

  P._behindSeconds = function () {
    const win = P._liveWindow();
    if (!win) return 0;
    return Math.max(0, P._livePosition(win) - (els.video.currentTime || 0));
  };

  P._setBehindLive = function (on) {
    P._behindLive = !!on;
    P._behindPaintedS = -1;
    if (P.dash && typeof P.dash.updateSettings === 'function') {
      try { P.dash.updateSettings({ streaming: { liveCatchup: { enabled: false } } }); } // 1x lock always
      catch (_) { /* catchup toggle is best-effort */ }
    }
    if (els.liveBadge && P.ctx && P.ctx.isLive) {
      els.liveBadge.textContent = on ? 'BEHIND LIVE' : 'LIVE';
      els.liveBadge.hidden = false;
    }
    P._paintBehindLive();
    P._paintTime();
  };

  // Teardown/open reset: flags + indicator only, no engine calls
  // (the engine is being destroyed, or the new attach re-enables
  // DASH liveCatchup itself).
  P._resetTimeshift = function () {
    P._behindLive = false;
    P._pausePoint = null;
    P._behindPaintedS = -1;
    P._liveDelayS = 0;
    P._dvrSupported = null; // force the seekbar state to repaint
    if (els.liveBadge) els.liveBadge.textContent = 'LIVE';
    P._paintBehindLive();
    if (P.ctx && P.ctx.isLive) {
      // Open / server switch: the previous server's DVR window
      // must not stay painted over the new one. Pin at the live
      // edge, disabled, until the new stream's own window is
      // measured on its first paints (timeupdate / watchdog).
      els.time.textContent = ''; // top pill is the only LIVE label
      els.fill.style.width = '100%';
      els.thumb.style.left = '100%';
        P._paintSeekState(null, true);
    } else {
      P._paintTime(); // clear any '-x behind live' seek-row label
    }
  };

  P._timeshiftPause = function () {
    // No !isFinite(duration) gate: MSE duration is finite on some
    // engines / rolling-window manifests (WebKitGTK, EVENT-style
    // HLS) even for a live channel, which silently disabled
    // timeshift there. ctx.isLive + a real seekable window below
    // is the actual condition; VOD highlights have isLive false.
    const live = !!(P.ctx && P.ctx.isLive);
    // HLS/DASH (incl. native HLS, which has a real seekable window);
    // raw TS is excluded — see the limit note above.
    if (live && !P.mpegts && (P.hls || P.dash || P._liveWindow())) {
      P._pausePoint = { t: els.video.currentTime || 0 };
    } else {
      P._pausePoint = null;
    }
  };

  // Returns true when the resume was handled as timeshift/live-jump.
  P._timeshiftResume = function () {
    const point = P._pausePoint;
    P._pausePoint = null;
    if (!point || !P.ctx || !P.ctx.isLive || P.mpegts) return false;
    const win = P._liveWindow();
    if (!win) { if (P._behindLive) P._setBehindLive(false); return false; }
    const livePos = P._livePosition(win);
    const behind = livePos - point.t;
    if (point.t < win.start + 1) {
      // The pause point slid out of the DVR window while paused:
      // jump to live instead of seeking into evicted data.
      els.video.currentTime = livePos;
      P._setBehindLive(false);
      P._toast('Jumped to live');
      return true;
    }
    if (behind < BEHIND_LIVE_MIN_S && !P._behindLive) return false; // barely paused: just play on
    if (Math.abs((els.video.currentTime || 0) - point.t) > 0.5) {
      els.video.currentTime = point.t;
    }
    P._setBehindLive(true);
    P._toast('Behind live by ' + fmt(behind));
    return true;
  };

  // Go Live button: seek to the live position and play. Works from
  // the paused-behind state too (the pause point is discarded).
  P._goLive = function () {
    const win = P._liveWindow();
    P._pausePoint = null;
    if (win) els.video.currentTime = P._livePosition(win);
    P._setBehindLive(false);
    P._rebaselineWatchdog();
    P._userPaused = false;
    if (els.video.paused) els.video.play().catch(() => P._autoplayBlocked());
    P._toast('Live');
    P._wake();
  };

  P._paintBehindLive = function () {
    const bar = els.behindBar;
    if (!bar) return;
    if (!P._behindLive || els.root.hidden || P.mini) { bar.style.display = 'none'; return; }
    const behind = P._behindSeconds();
    // Caught up (speed > 1, or the window slid past us): timeshift
    // is over, hand DASH liveCatchup back.
    if (behind < 2 && !els.video.paused) { P._setBehindLive(false); return; }
    bar.style.display = 'flex';
    const whole = Math.floor(behind);
    if (whole !== P._behindPaintedS && els.behindText) {
      P._behindPaintedS = whole;
      els.behindText.textContent = 'Behind live ' + fmt(behind);
    }
  };

  // Absolute seek for the mediaSession seekto action. Live:
  // seconds into the DVR window (the scale _mediaSyncPosition
  // reports), clamped to the window; scrubbing back enters
  // timeshift, scrubbing to the end returns to live. Raw TS /
  // no window: ignored. VOD: element timeline. ctx.isLive
  // decides first — a finite duration on live is the playlist
  // length, not a VOD timeline.
  P._seekTo = function (t) {
    const v = els.video;
    if (P.ctx && P.ctx.isLive) {
      if (P.mpegts || !isFinite(t)) return;
      const dvr = P._dvrWindow();
      if (dvr) { P._dvrSeekToRatio(t / dvr.span); return; }
      if (!P._behindLive) return; // no window: no fake seek
      const win = P._liveWindow();
      if (!win) return;
      const livePos = P._livePosition(win);
      const target = Math.max(win.start, Math.min(livePos, win.start + t));
      v.currentTime = target;
      if (v.paused) P._pausePoint = { t: target };
      P._setBehindLive(livePos - target >= BEHIND_LIVE_MIN_S);
      P._rebaselineWatchdog();
      return;
    }
    if (isFinite(v.duration) && v.duration > 0) {
      v.currentTime = Math.max(0, Math.min(v.duration, t));
    }
  };

  // Deliberate position changes (user resume, timeshift seek, Go
  // Live) are not stalls: restart the watchdog's advance clock from
  // here so the paused/seek span cannot trip the ladder.
  P._rebaselineWatchdog = function () {
    const now = performance.now();
    P._watchLastAdvance = now;
    P._watchLastTime = els.video.currentTime || 0;
    P._watchLastBuf = P._bufEnd();
    P._watchPrevTime = els.video.currentTime || 0;
    P._watchPrevAt = now;
    P._watchLowRsSince = 0;
    P._selfPausedSince = 0;
  };

  // Feature chrome the Phase-0 CSS already styles (.quality-badge)
  // or that needs no stylesheet rule (behind-live pill, inline glass
  // matching the toast/badge tokens). Built here because index.html
  // / styles.css are other workers' files this round; both elements
  // carry .p-chrome so idle hides them with the bars. No emoji.
  P._buildFeatureChrome = function () {
    if (typeof document.createElement !== 'function' || !els.shell
      || typeof els.shell.appendChild !== 'function') return;
    const badge = document.createElement('div');
    badge.className = 'quality-badge p-chrome';
    badge.style.cssText = 'bottom:104px;right:22px;z-index:6;';
    badge.hidden = true;
    els.shell.appendChild(badge);
    els.qualityBadge = badge;

    const bar = document.createElement('div');
    bar.className = 'p-chrome';
    bar.style.cssText = 'position:absolute;left:22px;bottom:104px;z-index:6;display:none;'
      + 'align-items:center;gap:10px;padding:6px 6px 6px 14px;border-radius:999px;'
      + 'background:rgba(0,0,0,.62);border:1px solid rgba(255,255,255,.16);'
      + 'color:#F5F5F7;font-size:12px;font-weight:600;white-space:nowrap;';
    const text = document.createElement('span');
    text.textContent = 'Behind live';
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.textContent = 'Go Live';
    btn.setAttribute('aria-label', 'Go to live');
    btn.style.cssText = 'border:none;cursor:pointer;padding:5px 12px;border-radius:999px;'
      + 'background:#F5F5F7;color:#000;font-size:12px;font-weight:700;';
    btn.onclick = () => P._goLive();
    if (typeof bar.appendChild === 'function') { bar.appendChild(text); bar.appendChild(btn); }
    els.shell.appendChild(bar);
    els.behindBar = bar;
    els.behindText = text;
    els.goLiveBtn = btn;
  };

  /* ------------------------------ wiring ------------------------------ */

  function wire() {
    const v = els.video;
    P._buildFeatureChrome(); // quality badge + behind-live pill
    els.back.innerHTML = SVG.chevronLeft;
    els.playBtn.innerHTML = SVG.play;
    els.muteBtn.innerHTML = SVG.volume;
    els.settingsBtn.innerHTML = SVG.gear;
    els.fullBtn.innerHTML = SVG.fullscreen;
    els.aspectBtn.textContent = normAspect(P.aspectRatio);
    els.sheetClose.innerHTML = SVG.close;
    els.miniBtn.innerHTML = SVG.mini;
    if (els.mvBtn) els.mvBtn.innerHTML = SVG.multiview;
    if (els.miniPlay) els.miniPlay.innerHTML = SVG.pause;
    els.miniRestore.innerHTML = SVG.fullscreen;
    els.miniClose.innerHTML = SVG.close;

    // Window controls live on the app #topbar above the player now
    // (P-01) — app.js owns them, including the maximise → fullscreen
    // routing while the player is open. The in-player top bar holds
    // no window controls and is not a drag handle (the app bar is).

    // The way out must answer on the FIRST press, not the first click.
    // A click can be swallowed while the chrome is waking or the stream is
    // still loading — pointerdown fires before any of that, so Back closes
    // on press; the click stays as a fallback for keyboards / assistive
    // tech that synthesize clicks without pointerdown.
    els.back.addEventListener('pointerdown', (e) => { e.stopPropagation(); P.close(); });
    els.back.onclick = () => P.close();

    els.playBtn.onclick = () => P._toggle();
    els.fullBtn.onclick = () => P._toggleFullscreen();
    els.aspectBtn.onclick = () => P._cycleAspect();
    els.miniBtn.onclick = () => (P.mini ? P._exitMini() : P._enterMini());
    // Multi-view (top cluster, Sportzfy-style user order
    // 2026-12-09): ENTER multi-view directly — the current stream
    // continues in its tile without restarting (the #video
    // element itself moves; see handoffToMultiView), beside an
    // empty + tile for adding live matches.
    if (els.mvBtn) els.mvBtn.onclick = () => {
      // Windowed and fullscreen both enter (user order
      // 2026-12-10); mini never does.
      if (P.mini) return;
      if (!window.MultiView || typeof window.MultiView.enterFromPlayer !== 'function') {
        P._toast('Multi-view is not available yet.');
        return;
      }
      try {
        if (window.MultiView.enterFromPlayer() === false) {
          P._toast('Nothing to add to multi-view yet.');
        }
      } catch (err) {
        P._toast('Could not open multi-view: ' + (err && err.message ? err.message : err));
      }
    };
    if (els.miniPlay) els.miniPlay.onclick = () => P._toggle();
    els.miniRestore.onclick = () => P._exitMini();
    els.miniClose.onclick = () => P.close();
    els.muteBtn.onclick = () => {
      v.muted = !v.muted;
      P._paintMute();
      savePrefs({ muted: v.muted });
    };
    els.vol.oninput = () => {
      v.volume = els.vol.value / 100;
      v.muted = v.volume === 0;
      P._paintMute();
      savePrefs({ volume: v.volume, muted: v.muted });
    };
    const saved = prefs();
    if (typeof saved.volume === 'number') { v.volume = saved.volume; }
    v.muted = !!saved.muted;
    P._paintMute();

    els.settingsBtn.onclick = () => P.toggleMenu('speed');
    els.sheetClose.onclick = () => P.closeMenu();
    els.sheetBackdrop.onclick = () => P.closeMenu();

    v.addEventListener('play', () => { P._userPaused = false; P._paintPlay(); P._wake(); });
    v.addEventListener('pause', () => { P._paintPlay(); P._wake(true); });
    v.addEventListener('waiting', () => {
      // Playback actually stalled: NOW the reconnect overlay may
      // paint. While frames were advancing it stayed hidden even
      // though a recovery was already running behind the buffer.
      els.spinner.classList.add('on');
      if (P._recoverActive) P._setStage('Reconnecting…');
      P._mvNotify('loading', P._recoverActive ? 'Reconnecting…' : 'Buffering…');
      P._cleanSince = 0; // a stall breaks clean-playback continuity
    });
    v.addEventListener('playing', () => {
      P._noteProgress(); // clears spinner/stage/error, completes recovery
      // First frame (AniStation diagnostics): stamp it once per open so
      // the settings sheet can say "Stream started in Xs".
      if (P._diag && P._diag.tOpen && !P._diag.tFirstFrame) {
        P._diag.tFirstFrame = performance.now();
        // Playback is the strongest health evidence there is.
        const cur = P.ctx && P.ctx.streams ? P.ctx.streams[P.ctx.streamIndex] : null;
        if (cur) cur.health = 'online';
        if (P.menuOpen) P._renderMenu();
      }
      // Re-arm the pre-play timer on every `playing`: a stall that
      // drops the video back below readyState 2 mid-stream is still
      // surfaced within 20 s instead of spinning forever.
      P._armStallTimer(20000);
    });
    v.addEventListener('canplay', () => {
      els.spinner.classList.remove('on');
      P._setStage(null);
      P._hideError();
    });
    v.addEventListener('loadedmetadata', () => { P._paintTime(); P._paintQualityBadge(); });
    // Rendered-size changes (ABR level switch, first frame): the
    // quality badge follows the actual picture.
    v.addEventListener('resize', () => P._paintQualityBadge());
    // Media keys: playback state follows the element itself, so every
    // route into playback (button, Space, click, autoplay, media
    // key) stays in sync with the OS overlay.
    v.addEventListener('play', () => P._mediaSyncState());
    v.addEventListener('pause', () => P._mediaSyncState());
    v.addEventListener('ended', () => P._mediaSyncState());
    v.addEventListener('seeked', () => P._mediaSyncPosition(true));
    v.addEventListener('ratechange', () => P._mediaSyncPosition(true));
    v.addEventListener('timeupdate', () => {
      P._schedulePaintTime(); // rAF-coalesced (see _schedulePaintTime)
      P._mediaSyncPosition(false); // 1 s throttle + dedupe inside
      if (P._behindLive) P._paintBehindLive();
      P._paintQualityBadge(); // no-op unless the rendered size changed
      // Progress truth at ~4 Hz: a recovery that succeeds without
      // playback ever stalling never refires `playing`, so this (and
      // the watchdog) is what clears its overlay immediately.
      const t = v.currentTime || 0;
      const dt = t - P._lastProgressTime;
      if (!v.paused && v.readyState >= 2 && dt > 0.05 && dt < 5
        && !P.scrubbing && P.pendingSeek == null) {
        P._noteProgress();
        if (P._pendingRecovery) P._checkPendingRecovery();
      } else if (dt < 0 || dt >= 5 || v.readyState < 2) {
        P._lastProgressTime = t; // seek / timeline jump: re-baseline, not progress
      }
    });
    v.addEventListener('progress', () => P._paintBuffer());
    v.addEventListener('error', () => {
      if (P._stopping || _pHidden() || !P.ctx) return;
      if (!els.error.classList.contains('hidden')) return; // overlay already up
      if (P.hls || P.dash || P.mpegts) return; // engine fatal path handles it
      P._escalateRecovery();
    });
    v.addEventListener('ended', () => { /* live streams rarely end; VOD highlights do */ });

    // While the settings sheet is up, the first click anywhere else only
    // dismisses it — otherwise picking a quality would also toggle the
    // chrome. The transparent backdrop catches most of these; this is
    // the backstop for clicks that land on chrome above the backdrop.
    els.root.addEventListener('click', (e) => {
      if (!P.menuOpen) return;
      if (els.sheet.contains(e.target) || els.sheetPop.contains(e.target)) return;
      if (e.target.closest && e.target.closest('#p-settings-top, #p-multiview')) return;
      e.stopPropagation();
      e.preventDefault();
      P.closeMenu();
    }, true);

    // Click-toggle rule (v0.3.0, user must-have): a mouse LEFT-CLICK on
    // the video NEVER pauses and NEVER fullscreens. It toggles ALL
    // player chrome: chrome visible → hide everything (idle class);
    // chrome hidden → show everything (wake). Mouse move also shows
    // it (see the pointermove handler below), and the 3 s idle timer
    // hides it again on its own. Single vs double click is separated
    // by a 220 ms timer; a press held > 400 ms is a hold, not a click,
    // and fires no toggle on release. Handlers live on the <video>
    // element only, so clicks on controls never reach them.
    let clickTimer = null;
    // Toggle targets: the video, the shell letterbox beside it
    // (fullscreen aspect ratios narrower than the window leave
    // shell showing), and the empty areas of the transparent
    // top/bottom bars. Real controls — buttons, the volume
    // slider, the seek track, the sheet — never toggle.
    const isToggleTarget = (t) => {
      if (!t) return false;
      if (t === v || t === els.shell || t === els.root) return true;
      if (t.closest && t.closest('button, input, select, a, #p-track, #pSheet, #pSheetPop, #playerError, .p-mini-bar')) return false;
      return !!(t.closest && t.closest('.p-top, .p-bottom, .player-shell'));
    };
    const handleVideoClick = (pos) => {
      // Clean mini: a click on the picture is play/pause (there is
      // no chrome to toggle); double-click expands (dblclick below).
      if (P.mini) { P._toggle(); return; }
      if (els.root.classList.contains('idle')) P._wake();
      else P._hideChrome(pos);
    };
    // Touchpad tap (user report 2026-12-09: mouse click hid the
    // chrome, laptop touchpad tap/click did not): do not rely on
    // the compatibility click alone — a tap is detected on
    // pointerdown/pointerup directly (short press, small drift),
    // which covers touchpad tap-to-click, physical pad click,
    // mouse and pen alike. The click that follows a handled tap
    // is suppressed so it cannot toggle twice. A second pointer
    // (two-finger gesture) or pointercancel kills the tap, and
    // two-finger scroll stays a wheel event — untouched here.
    let tapDown = null; // { id, x, y, t, target }
    let miniDrag = null; // { id, startX, startY, origLeft, origTop, size, pos, moved }
    const activePointers = new Set();
    let suppressClickUntil = 0;
    els.root.addEventListener('pointerdown', (e) => {
      if (e.button != null && e.button !== 0) return; // left / tap only
      const id = e.pointerId != null ? e.pointerId : 'mouse';
      activePointers.add(id);
      P._downAt = Date.now();
      if (activePointers.size > 1) { // two-finger gesture, not a tap
        tapDown = null;
        suppressClickUntil = Date.now() + 600;
        return;
      }
      tapDown = { id, x: e.clientX || 0, y: e.clientY || 0, t: Date.now(), target: e.target };
      // Mini drag: press anywhere on the box except its buttons.
      // Movement past 4px becomes a drag (the click that follows is
      // suppressed); a still press stays a click (play/pause).
      if (P.mini && !(e.target.closest
          && e.target.closest('button, input, select, a'))) {
        // Measure once for the whole drag: size + origin are
        // cached, moves paint by transform only (below).
        const r = els.root.getBoundingClientRect();
        miniDrag = {
          id, startX: e.clientX || 0, startY: e.clientY || 0,
          origLeft: r.left || 0, origTop: r.top || 0,
          size: { w: r.width || 360, h: r.height || 236 },
          pos: null, moved: false,
        };
        try { els.root.setPointerCapture(e.pointerId); } catch { /* stub/old engine */ }
      }
    });
    // ONE pointermove handler for the root: mini drag + chrome
    // wake. (This used to be three listeners — mini pointermove,
    // root mousemove and root pointermove — so every mouse move
    // ran the wake path twice; pointermove covers mouse, touchpad
    // and pen alike.) The pointer resting on the chrome itself
    // keeps it up — hiding the bar out from under the button being
    // aimed at is the one case where going quiet is worse than
    // clutter; the closest() verdict is cached per target element.
    let overChromeTarget = null;
    els.root.addEventListener('pointermove', (e) => {
      if (e.target !== overChromeTarget) {
        overChromeTarget = e.target;
        P._overChrome = !!(e.target.closest && e.target.closest('.p-top, .p-bottom, #pSheet, #pSheetPop'));
      }
      const id = e.pointerId != null ? e.pointerId : 'mouse';
      if (miniDrag && miniDrag.id === id) {
        const dx = (e.clientX || 0) - miniDrag.startX;
        const dy = (e.clientY || 0) - miniDrag.startY;
        if (!miniDrag.moved && Math.hypot(dx, dy) <= 4) return;
        if (!miniDrag.moved) {
          miniDrag.moved = true;
          els.root.classList.add('dragging');
        }
        // Transform only during the drag: no rect read, no
        // left/top layout writes per move. The clamped target is
        // remembered and committed to left/top on release.
        const pos = P._clampMiniPos(miniDrag.origLeft + dx, miniDrag.origTop + dy, miniDrag.size);
        miniDrag.pos = pos;
        els.root.style.transform = 'translate(' + (pos.x - miniDrag.origLeft) + 'px, '
          + (pos.y - miniDrag.origTop) + 'px)';
        if (e.preventDefault) e.preventDefault();
        return;
      }
      // Finger/button still down (tap drift, drag): not a free
      // move — waking here would undo the tap toggle that follows.
      if (e.buttons || tapDown) return;
      // Click-hidden chrome ignores jitter around the click point;
      // a deliberate move brings back title, LIVE, controls and
      // seekbar together. Idle-hidden chrome wakes on any move.
      if (P._clickHiddenAt && els.root.classList.contains('idle')
          && Math.hypot((e.clientX || 0) - P._clickHiddenAt.x,
                        (e.clientY || 0) - P._clickHiddenAt.y) <= 10) return;
      P._wake();
    });
    els.root.addEventListener('pointerup', (e) => {
      const id = e.pointerId != null ? e.pointerId : 'mouse';
      activePointers.delete(id);
      if (miniDrag && miniDrag.id === id) {
        const drag = miniDrag;
        miniDrag = null;
        els.root.classList.remove('dragging');
        if (drag.moved) {
          // Commit the transform drag to left/top and remember the
          // spot; the compatibility click must not play/pause
          // after a drag. No rect read: the clamped target was
          // tracked per move.
          const pos = drag.pos || { x: drag.origLeft, y: drag.origTop };
          P._setMiniPos(pos.x, pos.y, true, drag.size);
          suppressClickUntil = Date.now() + 600;
          tapDown = null;
          return;
        }
      }
      if (!tapDown || tapDown.id !== id) return;
      const d = tapDown;
      tapDown = null;
      // A press on the picture owns its compatibility click even
      // when rejected below (drag/hold) — the click must not
      // toggle what the tap logic just refused.
      if (isToggleTarget(d.target)) suppressClickUntil = Date.now() + 600;
      if (Date.now() - d.t > 400) return; // hold, not a tap
      // Touchpad taps drift a few px between down and up — 16px
      // still separates a tap from a drag/scroll gesture.
      if (Math.hypot((e.clientX || 0) - d.x, (e.clientY || 0) - d.y) > 16) return;
      // In mini the bar (title area) is part of the box: a tap
      // there is a picture tap, not a control tap. Buttons are
      // excluded by isToggleTarget as usual.
      const miniBarTap = P.mini && d.target.closest
        && d.target.closest('.p-mini-bar')
        && !(d.target.closest && d.target.closest('button'));
      if (!isToggleTarget(d.target) && !miniBarTap) return; // control tap: click wakes
      suppressClickUntil = Date.now() + 600;
      // Double-tap: a pending single toggle is cancelled and the
      // dblclick handler (fullscreen / seek) owns the gesture.
      if (clickTimer) { clearTimeout(clickTimer); clickTimer = null; return; }
      const pos = { x: e.clientX || d.x, y: e.clientY || d.y };
      clickTimer = setTimeout(() => { clickTimer = null; handleVideoClick(pos); }, 220);
    });
    els.root.addEventListener('pointercancel', (e) => {
      const id = e.pointerId != null ? e.pointerId : 'mouse';
      activePointers.delete(id);
      if (tapDown && tapDown.id === id) tapDown = null;
      if (miniDrag && miniDrag.id === id) {
        const drag = miniDrag;
        miniDrag = null;
        els.root.classList.remove('dragging');
        // Cancel keeps the dragged spot on screen (unsaved), as
        // the old left/top drag did — just commit the transform.
        if (drag.moved && drag.pos) P._setMiniPos(drag.pos.x, drag.pos.y, false, drag.size);
        else els.root.style.transform = '';
      }
    });
    els.root.addEventListener('click', (e) => {
      tapDown = null; // press ended either way (synthetic clicks too)
      if (Date.now() < suppressClickUntil) return; // tap already handled
      if (e.button != null && e.button !== 0) return; // left-click only
      const miniBarClick = P.mini && e.target.closest
        && e.target.closest('.p-mini-bar')
        && !(e.target.closest && e.target.closest('button'));
      if (!isToggleTarget(e.target) && !miniBarClick) { P._wake(); return; } // control click keeps chrome up
      // Hold guard measured AT the click: press duration only.
      // (It used to be checked inside the 220 ms timer, so any
      // press longer than ~180 ms — a normal click — counted as
      // a hold and the chrome never hid.) A click with no recent
      // pointerdown (synthetic/keyboard) is not a hold.
      const pressMs = P._downAt && Date.now() - P._downAt < 2000
        ? Date.now() - P._downAt : 0;
      if (pressMs > 400) return; // held: not a click
      const pos = { x: e.clientX || 0, y: e.clientY || 0 };
      clearTimeout(clickTimer);
      clickTimer = setTimeout(() => handleVideoClick(pos), 220);
    });
    els.root.addEventListener('dblclick', (e) => {
      if (P.mini) {
        if (e.target.closest && e.target.closest('button')) return;
        clearTimeout(clickTimer);
        clickTimer = null;
        P._exitMini(); // double-click expands to the full player
        return;
      }
      if (!isToggleTarget(e.target)) return;
      clearTimeout(clickTimer);
      // AniStation double-click: the left/right third seeks -/+10 s —
      // VOD only (highlights). Live has nothing to seek in, so every
      // third still means fullscreen there. The CENTRE third calls
      // toggleFullscreen() directly now — single click no longer
      // fullscreens, so the centre double-click must do it itself.
      const r = els.root.getBoundingClientRect();
      const x = (e.clientX - r.left) / r.width;
      if (P.ctx && !P.ctx.isLive && isFinite(v.duration)) {
        if (x < 0.33) { P.nudge(-10); return; }
        if (x > 0.66) { P.nudge(10); return; }
      }
      P._toggleFullscreen();
    });

    // Wheel over the video changes the volume (AniStation): up louder,
    // down quieter, 5% a notch. GATED for touchpads (§5): a real mouse
    // wheel sends discrete notches (deltaY ≈ ±100–120, deltaMode 0);
    // a two-finger trackpad scroll sends a stream of small smooth
    // deltas (a few px each, often fractional). Deltas under 50 px are
    // ignored, so resting two fingers on the pad and scrolling the
    // page does not change the volume; a deliberate fast trackpad
    // flick can still pass the threshold — accepted, documented.
    // Pinch (ctrlKey) never touches volume. The seekbar and the sheet
    // are separate elements, so a wheel there never reaches the video.
    v.addEventListener('wheel', (e) => {
      if (P.mini || P._mvAdopted) return; // clean mini / multi-view tile: no hidden volume control
      if (e.ctrlKey) return;
      const dy = e.deltaMode === 1 ? e.deltaY * 40 : e.deltaY;
      if (Math.abs(dy) < 50) return;
      e.preventDefault();
      P._volumeBy(dy < 0 ? 0.05 : -0.05);
    }, { passive: false });

    // (No right-click clean mode any more — AniStation has none, and
    // it contradicted "mouse move → show all". Right-click does
    // nothing in the player now; the browser menu stays suppressed
    // only where the video handlers need it — nowhere.)

    // Hover tip: VOD shows the target time; live DVR shows the
    // behind-live offset at that point (LIVE at the right edge);
    // live without a DVR window shows nothing — no fake seek.
    const dvrTip = (dvr, ratio) => {
      const behind = (1 - ratio) * dvr.span;
      return behind < BEHIND_LIVE_MIN_S ? 'LIVE' : '-' + fmtClock(behind);
    };
    // The track box is measured once per hover (invalidated on
    // leave / window resize / fullscreen change) and tip paints
    // are rAF-coalesced: a pointermove burst paints once, with the
    // latest position, and never forces layout per move.
    let hoverRect = null;
    let hoverX = null;
    let hoverQueued = false;
    const paintHoverTip = () => {
      hoverQueued = false;
      if (hoverX == null || P.scrubbing) return;
      const ratio = P._seekRatio({ clientX: hoverX }, hoverRect);
      if (P.ctx && P.ctx.isLive) {
        const dvr = P._dvrWindow();
        if (!dvr) { els.tip.classList.remove('on'); return; }
        setText(els.tip, dvrTip(dvr, ratio));
      } else {
        if (!isFinite(v.duration)) return;
        setText(els.tip, fmt(ratio * (v.duration || 0)));
      }
      setStyle(els.tip, 'left', (ratio * 100) + '%');
      if (!els.tip.classList.contains('on')) els.tip.classList.add('on');
    };
    els.track.addEventListener('pointermove', (e) => {
      if (P.scrubbing) return;
      if (!hoverRect) hoverRect = els.track.getBoundingClientRect();
      hoverX = e.clientX || 0;
      if (hoverQueued) return;
      if (typeof requestAnimationFrame !== 'function') { paintHoverTip(); return; }
      hoverQueued = true;
      requestAnimationFrame(paintHoverTip);
    });
    els.track.addEventListener('pointerleave', () => {
      hoverRect = null;
      hoverX = null;
      if (!P.scrubbing) els.tip.classList.remove('on');
    });
    // Seek (AniStation track-pointer pattern): pointerdown on the
    // track -> document pointermove / pointerup, pendingSeek + 5 s
    // seekGuard. Live scrubs inside the DVR window when the
    // current server supports one (right edge = return to live);
    // without a window the track is display-only and pointerdown
    // does nothing.
    els.track.addEventListener('pointerdown', (e) => {
      const live = !!(P.ctx && P.ctx.isLive);
      const dvr = live ? P._dvrWindow() : null;
      if (live && !dvr) return;
      if (!live && !isFinite(v.duration)) return;
      P._beginScrub();
      // Track box measured once for the whole scrub gesture.
      const trackRect = els.track.getBoundingClientRect();
      hoverRect = trackRect; // hover after release reuses it until leave/resize
      const paintScrub = (ratio) => {
        setStyle(els.fill, 'width', (ratio * 100) + '%');
        setStyle(els.thumb, 'left', (ratio * 100) + '%');
        const tip = live ? dvrTip(dvr, ratio) : fmt(ratio * (v.duration || 0));
        setText(els.tip, tip);
        setStyle(els.tip, 'left', (ratio * 100) + '%');
        setText(els.time, live
          ? (tip === 'LIVE' ? '' : tip + ' / ' + fmtClock(dvr.span) + ' behind live')
          : fmt(ratio * (v.duration || 0)) + ' / ' + fmt(v.duration));
      };
      paintScrub(P._seekRatio(e, trackRect));
      const move = (ev) => paintScrub(P._seekRatio(ev, trackRect));
      const up = (ev) => {
        document.removeEventListener('pointermove', move);
        document.removeEventListener('pointerup', up);
        P.scrubbing = false;
        els.track.classList.remove('drag');
        els.tip.classList.remove('on');
        if (live) {
          // Window recalculated at release: the playlist slid
          // during the drag, the ratio is what the user picked.
          if (P._dvrSeekToRatio(P._seekRatio(ev, trackRect)) === false) P._paintTime();
          return;
        }
        if (!v.duration) return;
        const t = P._seekRatio(ev, trackRect) * v.duration;
        P.pendingSeek = t;
        v.currentTime = Math.max(0, Math.min(v.duration, t));
        clearTimeout(P._seekGuard);
        P._seekGuard = setTimeout(() => { P.pendingSeek = null; P._paintTime(); }, 5000);
      };
      document.addEventListener('pointermove', move);
      document.addEventListener('pointerup', up);
    });
    v.addEventListener('seeked', () => {
      if (P.pendingSeek != null) { clearTimeout(P._seekGuard); P.pendingSeek = null; P._paintTime(); }
    });

    // (Idle cursor / control hiding lives in the single root
    // pointermove handler above, next to the mini drag.)

    // Capture phase, so the player's Escape is answered before any other
    // keydown handler on the page can swallow it.
    document.addEventListener('keydown', (e) => {
      if (els.root.hidden) return;
      if (e.code === 'Escape' && !e.ctrlKey && !e.metaKey && !e.altKey) {
        // A half-typed channel number cancels first; Escape only
        // closes the sheet/player when no digit entry is pending.
        if (P._zapCancel()) return;
        if (P.menuOpen) P.closeMenu();
        // In fullscreen Chromium eats the first Escape to exit fullscreen
        // and the page never sees it, so this branch only runs windowed.
        else if (!P._fsOn) P.close();
        return;
      }
      const tag = e.target && e.target.tagName;
      if (tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA') return;
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      // Channel-number entry (only while the app provides __zap;
      // otherwise digits keep doing nothing, as before). Held-key
      // repeats are ignored so one press is one digit.
      if (/^(Digit|Numpad)[0-9]$/.test(e.code)) {
        if (!e.repeat && P._zapDigit(e.code.slice(-1))) e.preventDefault();
        return;
      }
      if ((e.code === 'Enter' || e.code === 'NumpadEnter') && P._zapDigits && tag !== 'BUTTON') {
        e.preventDefault();
        P._zapCommit(); // commit now instead of waiting out the window
        return;
      }
      switch (e.code) {
        // Media-key fallback for engines without mediaSession. The
        // codes are distinct from every player shortcut, so this
        // never fights the bindings below. Next/previous zap only
        // when a channel list is present.
        case 'MediaPlayPause':
          e.preventDefault(); P._toggle(); break;
        case 'MediaPlay':
          e.preventDefault(); if (v.paused) P._toggle(); break;
        case 'MediaPause':
          e.preventDefault(); if (!v.paused) P._toggle(); break;
        case 'MediaStop':
          e.preventDefault(); P.close(); break;
        case 'MediaTrackNext':
          if (P._zap()) { e.preventDefault(); if (!e.repeat) P._zapStep(1); }
          break;
        case 'MediaTrackPrevious':
          if (P._zap()) { e.preventDefault(); if (!e.repeat) P._zapStep(-1); }
          break;
        case 'MediaFastForward':
          e.preventDefault(); P.nudge(10); break;
        case 'MediaRewind':
          e.preventDefault(); P.nudge(-10); break;
        case 'Space':
        case 'KeyK':
          if (tag === 'BUTTON') return; // the focused button already toggles
          e.preventDefault();
          P._toggle();
          break;
        case 'ArrowRight':
        case 'KeyL':
          e.preventDefault(); P.nudge(10); break;
        case 'ArrowLeft':
        case 'KeyJ':
          e.preventDefault(); P.nudge(-10); break;
        case 'ArrowUp':
          // Channel list present: Up zaps to the next channel
          // (TV CH+). Otherwise Up is volume, as always. Left/Right
          // seek is untouched either way.
          e.preventDefault();
          if (P._zap()) { if (!e.repeat) P._zapStep(1); }
          else P._volumeBy(0.05);
          break;
        case 'ArrowDown':
          e.preventDefault();
          if (P._zap()) { if (!e.repeat) P._zapStep(-1); }
          else P._volumeBy(-0.05);
          break;
        case 'KeyM':
          v.muted = !v.muted; P._paintMute(); savePrefs({ muted: v.muted }); break;
        case 'KeyF':
          P._toggleFullscreen(); break;
        case 'KeyA':
          P._cycleAspect(); break; // fullscreen only; windowed: no-op
        // VLC-style speed (AniStation v0.4.5): Equal is the physical
        // + / = key (Shift makes no difference to e.code); Minus is -.
        case 'Equal': case 'NumpadAdd':
          e.preventDefault(); P._changeSpeed(SPEED_STEP); break;
        case 'Minus': case 'NumpadSubtract':
          e.preventDefault(); P._changeSpeed(-SPEED_STEP); break;
        case 'BracketLeft':
          e.preventDefault(); P._changeSpeed(-SPEED_FINE); break;
        case 'BracketRight':
          e.preventDefault(); P._changeSpeed(SPEED_FINE); break;
        case 'KeyS':
          P.close(); break; // VLC stop: ends playback, back to the list
        case 'KeyT':
          P._showTimeOverlay(); break; // VLC time: position / duration · speed
        case 'BrowserBack':
          e.preventDefault(); P.close(); break;
      }
    }, true);

    document.addEventListener('fullscreenchange', () => {
      hoverRect = null; // track moved with the surface: re-measure on next hover
      P._onFullscreenChange();
      // Leaving fullscreen can land on a maximised window — re-read the
      // state so the title-bar rule stays right.
      P._syncMaximized();
    });

    // A window resize is the only signal that the OS maximised or restored
    // the window behind the player's back — re-read the state, debounced,
    // while the player is open.
    window.addEventListener('resize', () => {
      hoverRect = null; // track moved with the window: re-measure on next hover
      if (P.mini && !els.root.hidden) {
        // Stay in window: clamp+paint now, persist debounced
        // (resize fires continuously during a window drag). With
        // a known spot+size this needs no rect read at all; the
        // CSS corner default (no inline spot yet) still measures.
        let pos;
        if (P._miniPos && P._miniSize) {
          pos = P._setMiniPos(P._miniPos.x, P._miniPos.y, false, P._miniSize);
        } else {
          const r = els.root.getBoundingClientRect();
          pos = P._setMiniPos(r.left || 0, r.top || 0, false);
        }
        P._saveMiniPosSoon(pos);
      }
      if (els.root.hidden) return;
      clearTimeout(P._maxTimer);
      P._maxTimer = setTimeout(() => P._syncMaximized(), 150);
    });

    els.btnRetry.onclick = () => {
      if (!P.ctx) return;
      P._hideError();
      els.spinner.classList.add('on');
      // Retry re-tries the CURRENT server from scratch: the failover
      // history is cleared so a previously failed-over server is
      // tried again instead of skipped, and the cached resolve is
      // dropped so Retry gets a fresh proxy session instead of
      // reusing the stale token that just failed.
      P._failoverTried = new Set();
      const cur = P.ctx.streams[P.ctx.streamIndex];
      if (cur) { cur._resolved = null; cur.failReason = null; }
      P._loadStream(P._gen);
    };
    // The error overlay covers the bottom bar, so the gear is not
    // reachable from an error state — this button is the way to the
    // server list (with each server's measured latency and failure
    // reason) instead. Picking a server there loads it and hides
    // the error via _loadStream.
    els.btnSwitchServer.onclick = () => P.openMenu('stream');
    els.btnBackToList.onclick = () => P.close();
  }

  wire();
  // Public API (AniStation parity for the ported bits).
  P.cycleAspect = P._cycleAspect;
  P.toggleFullscreen = P._toggleFullscreen;
  P.isFullscreen = function () { return P._fsOn; };
  window.VertexPlayer = P;
})();
