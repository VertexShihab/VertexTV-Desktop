// VertexTV — renderer.
// All data comes from the Rust backend via Tauri commands; nothing is
// hardcoded and no feed/stream URL, key or repo path appears in this file.
// Stream URLs are runtime data only — they are never written to disk by
// this file and never logged.
//
// When the Tauri bridge is absent (static-server smoke test), a small
// in-file mock answers the same commands so the UI can be exercised. The
// shipped app always calls the real commands when the bridge exists.

const tauriInvoke = window.__TAURI__?.core?.invoke || null;
const MOCK = !tauriInvoke;

// --- Mock data (smoke-test only; no real URLs) ---------------------------
// resolve_* in mock mode plays the stream passed as ?mockStream=<m3u8> in
// the page URL, if any; otherwise it rejects so the error overlay can be
// exercised. Nothing here is a real stream address.
let mockProxySettings = { enabled: false, kind: 'http', host: '', port: 8080, username: '', hasPassword: false };
const mockHlCached = new Set();
// Mock health fixture: one mixed channel (1 of 2 online), one
// fully offline, one healthy; IPTV ch-1's host is offline. The
// shapes match the real channel_latency / iptv_ping results.
const MOCK_CHANNEL_HEALTH = {
  c1: [
    { index: 0, ms: 82, health: 'online', checked: true },
    { index: 1, ms: null, health: 'offline', checked: true },
  ],
  c2: [{ index: 0, ms: null, health: 'offline', checked: true }],
  c3: [{ index: 0, ms: 140, health: 'online', checked: true }],
};
const MOCK_IPTV_HEALTH = {
  'ch-0': { ms: 64, health: 'online' },
  'ch-1': { ms: null, health: 'offline' },
  'ch-2': { ms: 210, health: 'online' },
};
function mockChannelLatency(ids) {
  return (ids || []).map((id) => {
    const streams = MOCK_CHANNEL_HEALTH[String(id)]
      || [{ index: 0, ms: 120, health: 'online', checked: true }];
    const agg = aggregateHealth(streams);
    return { id: String(id), ms: agg.ms, health: agg.health, streams };
  });
}
function mockIptvPing(ids) {
  return (ids || []).map((id) => {
    const hit = MOCK_IPTV_HEALTH[String(id)] || { ms: 120, health: 'online' };
    return { id: String(id), ms: hit.ms, health: hit.health, streams: [] };
  });
}
function mockInvoke(cmd, args) {
  const now = Math.floor(Date.now() / 1000);
  const ev = (id, status, mins, t1, t2, tourn, sport, streams) => ({
    id, status,
    start_time_utc: new Date((now + mins * 60) * 1000).toISOString(),
    start_timestamp: now + mins * 60,
    tournament: { id: 't-' + tourn, name: tourn, logo: '' },
    sport: { id: 's-' + sport, name: sport },
    team1: { id: 'tm-' + t1, name: t1, logo: '' },
    team2: { id: 'tm-' + t2, name: t2, logo: '' },
    match_type: { id: 'league', name: 'League' },
    streams: (streams || []).map((t, i) => ({ id: 'st-' + id + '-' + i, title: t, stream_type: 'hls', position: i, has_token: true, token_source: 'primary' })),
  });
  switch (cmd) {
    case 'get_live_events':
      return Promise.resolve({
        status: 'ok', server_time_utc: new Date(now * 1000).toISOString(),
        live: [
          ev('m1', 'live', -42, 'Real Madrid', 'Barcelona', 'LaLiga', 'Football', ['WILLOW FHD', 'SKY SPORTS FHD']),
          ev('m2', 'live', -15, 'India', 'Australia', 'ICC World Cup', 'Cricket', ['STAR SPORTS 1 HD']),
        ],
        upcoming: [
          ev('m3', 'upcoming', 95, 'Liverpool', 'Arsenal', 'Premier League', 'Football', ['SKY SPORTS FHD', 'FANCODE FHD']),
          ev('m4', 'upcoming', 190, 'PSG', 'Marseille', 'Ligue 1', 'Football', []),
        ],
        ended: [
          // Every server tokenless: the feed-known offline row.
          (() => {
            const e = ev('m5', 'ended', -180, 'Man City', 'Chelsea', 'Premier League', 'Football', ['SKY SPORTS FHD']);
            e.streams.forEach((st) => { st.has_token = false; st.token_source = 'none'; });
            return e;
          })(),
        ],
      });
    case 'get_channels':
      return Promise.resolve({
        status: 'ok',
        data: {
          categories: ['Sports', 'Football', 'Cricket'],
          playlists: [
            {
              name: 'Sports', channels: [
                { id: 'c1', name: 'Star Sports 1 HD', logo: '', category: 'Cricket', streams: [{ title: 'HD', has_token: true }, { title: 'SD', has_token: true }] },
                { id: 'c2', name: 'Sky Sports Football', logo: '', category: 'Football', streams: [{ title: 'HD', has_token: true }] },
                { id: 'c3', name: 'Willow TV', logo: '', category: 'Cricket', streams: [{ title: 'FHD', has_token: true }] },
              ],
            },
          ],
        },
      });
    case 'get_highlights':
      return Promise.resolve([
        { id: 'hl1', title: 'Real Madrid 3–1 Barcelona — Highlights', team1: { name: 'Real Madrid' }, team2: { name: 'Barcelona' }, tournament: { name: 'LaLiga' }, date: '2026-12-02' },
        { id: 'hl2', title: 'India vs Australia — 2nd Innings Highlights', team1: { name: 'India' }, team2: { name: 'Australia' }, tournament: { name: 'ICC World Cup' }, date: '2026-12-01' },
      ]);
    case 'get_scores': {
      const sport = (args && args.sport) || 'football';
      if (sport === 'cricket') {
        return Promise.resolve([
          { team1: { name: 'India' }, team2: { name: 'Australia' }, score1: '287/6 (48.2 ov)', score2: 'Yet to bat', status: 'Live', tournament: { name: 'ICC World Cup' } },
        ]);
      }
      if (sport === 'other') return Promise.resolve([]);
      return Promise.resolve([
        { team1: { name: 'Real Madrid' }, team2: { name: 'Barcelona' }, score1: '3', score2: '1', status: 'FT', tournament: { name: 'LaLiga' } },
        { team1: { name: 'Liverpool' }, team2: { name: 'Arsenal' }, score1: '2', score2: '2', status: "78'", tournament: { name: 'Premier League' } },
      ]);
    }
    case 'get_config':
      return Promise.resolve({ app_name: 'VertexTV', dynamic_keys_required: false, dynamic_keys_available: true });
    case 'app_version':
      return Promise.resolve('0.4.14');
    case 'resolve_stream':
    case 'resolve_channel': {
      // Fixture: c1's SD server is the known-dead one (403), so
      // the race/picker offline treatment can be exercised.
      if (cmd === 'resolve_channel' && args && args.channelId === 'c1'
          && args.streamIndex === 1) {
        return Promise.reject(new Error('blocked (403)'));
      }
      const u = new URLSearchParams(location.search).get('mockStream');
      if (u) return Promise.resolve({ proxy_url: u, title: 'Mock stream', stream_type: 'hls' });
      return Promise.reject(new Error('mock: no ?mockStream= given'));
    }
    case 'refresh_feeds':
      return Promise.resolve({ status: 'ok' });
    case 'iptv_list_playlists':
      return Promise.resolve([{
        id: 'mock-pl', kind: 'm3u', title: 'Sample IPTV', url: 'https://example.invalid/sample.m3u',
        username: '', enabled: true, use_default_ua: true, user_agent: '', update_interval: 'daily',
        enable_channels: true, enable_movies: false, enable_series: false, stream_type: 'm3u8',
        archive_duration: 'auto', load_epg: true, use_all_guides: true, count: 3, movie_count: 0,
        series_count: 0, updated_at: now, created_at: now, expires_at: null, status: null,
        epg_urls: [], server_timezone: null, allowed_formats: ['m3u8'],
      }]);
    case 'iptv_browse':
      return Promise.resolve({
        playlist: {
          id: 'mock-pl', kind: 'm3u', title: 'Sample IPTV', url: 'https://example.invalid/sample.m3u',
          username: '', enabled: true, use_default_ua: true, user_agent: '', update_interval: 'daily',
          enable_channels: true, enable_movies: false, enable_series: false, stream_type: 'm3u8',
          archive_duration: 'auto', load_epg: true, use_all_guides: true, count: 3, movie_count: 0,
          series_count: 0, updated_at: now, created_at: now, expires_at: null, status: null,
          epg_urls: [], server_timezone: null, allowed_formats: ['m3u8'],
        },
        groups: [['News', 2], ['Sports', 1]],
        channels: [
          { id: 'ch-0', name: 'Sample News 1', logo: '', group: 'News', epg_id: '', kind: 'live' },
          { id: 'ch-1', name: 'Sample News 2', logo: '', group: 'News', epg_id: '', kind: 'live' },
          { id: 'ch-2', name: 'Sample Sports 1', logo: '', group: 'Sports', epg_id: '', kind: 'live', hasArchive: true, archiveDays: 7 },
        ],
        movies: [], series: [], total: 3,
      });
    case 'iptv_add_m3u':
    case 'iptv_add_m3u_text':
      return Promise.resolve({
        id: 'mock-pl', kind: 'm3u', title: (args && args.title) || 'Sample IPTV',
        url: (args && args.url) || '', username: '', enabled: !args || args.enabled !== false, use_default_ua: true,
        user_agent: '', update_interval: 'daily', enable_channels: true, enable_movies: false,
        enable_series: false, stream_type: 'm3u8', archive_duration: 'auto', load_epg: true,
        use_all_guides: true, count: 3, movie_count: 0, series_count: 0, updated_at: now,
        created_at: now, expires_at: null, status: null, epg_urls: [],
        server_timezone: null, allowed_formats: ['m3u8'],
      });
    case 'iptv_add_xtream':
      return Promise.resolve({
        id: 'mock-xt', kind: 'xtream', title: (args && args.form && args.form.title) || 'Xtream',
        url: (args && args.form && args.form.server) || '', username: (args && args.form && args.form.username) || '',
        enabled: true, use_default_ua: true, user_agent: '', update_interval: 'daily',
        enable_channels: true, enable_movies: true, enable_series: true, stream_type: 'ts',
        archive_duration: 'auto', load_epg: true, use_all_guides: true, count: 2, movie_count: 1,
        series_count: 1, updated_at: now, created_at: now, expires_at: now + 86400 * 30,
        status: 'active', epg_urls: [], server_timezone: null, allowed_formats: ['m3u8', 'ts'],
      });
    case 'iptv_update_m3u':
      return Promise.resolve({
        id: (args && args.id) || 'mock-pl', kind: 'm3u', title: (args && args.title) || 'Sample IPTV',
        url: (args && args.url) || '', username: '', enabled: !args || args.enabled !== false, use_default_ua: !(args && args.userAgent),
        user_agent: (args && args.userAgent) || '', update_interval: 'daily', enable_channels: true,
        enable_movies: false, enable_series: false, stream_type: 'm3u8', archive_duration: 'auto',
        load_epg: true, use_all_guides: true, count: 3, movie_count: 0, series_count: 0,
        updated_at: now, created_at: now, expires_at: null, status: null, epg_urls: [],
        server_timezone: null, allowed_formats: ['m3u8'],
      });
    case 'iptv_update_xtream': {
      const f = (args && args.form) || {};
      return Promise.resolve({
        id: (args && args.id) || 'mock-xt', kind: 'xtream', title: f.title || 'Xtream',
        url: f.server || '', username: f.username || '',
        enabled: f.enabled !== false, use_default_ua: f.use_default_ua !== false, user_agent: '',
        update_interval: f.update_interval || 'daily',
        enable_channels: f.enable_channels !== false, enable_movies: f.enable_movies !== false,
        enable_series: f.enable_series !== false, stream_type: f.stream_type || 'ts',
        archive_duration: f.archive_duration || 'auto', load_epg: f.load_epg !== false,
        use_all_guides: f.use_all_guides !== false, count: 2, movie_count: 1,
        series_count: 1, updated_at: now, created_at: now, expires_at: now + 86400 * 30,
        status: 'active', epg_urls: [], server_timezone: null, allowed_formats: ['m3u8', 'ts'],
      });
    }
    case 'iptv_missing_presets':
      // Mock list has no preset, so all three restore rows show.
      return Promise.resolve([
        { key: 'free-iptv', title: 'Free IPTV', description: 'The free public sports playlist that came with VertexTV is not in your playlists. Restore it to browse its channels again.' },
        { key: 'streamline-sports', title: 'Streamline Sports', description: 'A free public sports playlist that came with VertexTV is not in your playlists. Restore it to browse its channels again.' },
        { key: 'freesports', title: 'FreeSports', description: 'A free public sports playlist that came with VertexTV is not in your playlists. Restore it to browse its channels again.' },
      ]);
    case 'iptv_restore_preset': {
      const titles = { 'free-iptv': 'Free IPTV', 'streamline-sports': 'Streamline Sports', freesports: 'FreeSports' };
      const key = (args && args.key) || 'free-iptv';
      return Promise.resolve({
        id: 'mock-' + key, kind: 'm3u', title: titles[key] || 'Preset',
        url: 'https://example.invalid/' + key + '.m3u', username: '', enabled: true,
        use_default_ua: true, user_agent: '', update_interval: 'daily',
        enable_channels: true, enable_movies: false, enable_series: false,
        stream_type: 'm3u8', archive_duration: 'auto', load_epg: true,
        use_all_guides: true, count: 3, movie_count: 0, series_count: 0,
        updated_at: now, created_at: now, expires_at: null, status: null,
        epg_urls: [], server_timezone: null, allowed_formats: ['m3u8'],
        preset_key: key,
      });
    }
    case 'iptv_delete_playlist':
      return Promise.resolve(null);
    case 'iptv_set_playlist_enabled':
      return Promise.resolve({ id: args.id, enabled: args.enabled });
    case 'iptv_refresh_playlist':
      return Promise.resolve({ id: args.id, updated_at: now });
    case 'iptv_epg':
      return Promise.resolve([]);
    case 'iptv_series_episodes':
      return Promise.resolve([]);
    case 'iptv_resolve_channel': {
      const u = new URLSearchParams(location.search).get('mockStream');
      if (u) return Promise.resolve({ proxy_url: u, title: 'Mock IPTV stream', stream_type: 'hls' });
      return Promise.reject(new Error('mock: no ?mockStream= given'));
    }
    case 'get_proxy_settings':
      return Promise.resolve({ ...mockProxySettings });
    case 'set_proxy_settings': {
      const s = (args && args.settings) || {};
      mockProxySettings = {
        enabled: !!s.enabled, kind: s.kind || 'http', host: s.host || '',
        port: s.port || 8080, username: s.username || '',
        hasPassword: !!(s.password || mockProxySettings.hasPassword),
      };
      return Promise.resolve(null);
    }
    case 'channel_latency':
      return Promise.resolve(mockChannelLatency(args && args.channelIds));
    case 'iptv_ping':
      return Promise.resolve(mockIptvPing(args && args.itemIds));
    case 'search_iptv': {
      const q = String((args && args.query) || '').toLowerCase();
      const hits = [
        { playlistId: 'mock-pl', playlistName: 'Sample IPTV', itemId: 'ch-0', kind: 'live', name: 'Sample News 1', group: 'News' },
        { playlistId: 'mock-pl', playlistName: 'Sample IPTV', itemId: 'ch-1', kind: 'live', name: 'Sample News 2', group: 'News' },
        { playlistId: 'mock-pl', playlistName: 'Sample IPTV', itemId: 'ch-2', kind: 'live', name: 'Sample Sports 1', group: 'Sports' },
      ];
      return Promise.resolve(hits.filter((h) => !q || h.name.toLowerCase().includes(q)));
    }
    case 'highlight_cache_info':
      return Promise.resolve({ bytes: 0, count: 0, capBytes: 2 * 1024 * 1024 * 1024 });
    case 'clear_highlight_cache':
      return Promise.resolve(null);
    case 'highlight_cached':
      return Promise.resolve(mockHlCached.has(String(args && args.highlightId)));
    case 'download_highlight':
      return new Promise((resolve) => setTimeout(() => {
        mockHlCached.add(String(args && args.highlightId));
        resolve(null);
      }, 50));
    case 'iptv_catchup_programs':
      return Promise.resolve([
        { title: 'Sample Match Replay', startUtc: now - 2 * 3600, endUtc: now - 3600, description: 'Mock catch-up programme.' },
        { title: 'Sample Pre-Match Show', startUtc: now - 3 * 3600, endUtc: now - 2 * 3600, description: '' },
        { title: 'Future Programme', startUtc: now + 3600, endUtc: now + 7200, description: '' },
      ]);
    case 'iptv_resolve_catchup': {
      const u = new URLSearchParams(location.search).get('mockStream');
      if (u) return Promise.resolve({ proxy_url: u, title: 'Mock catch-up', stream_type: 'catchup' });
      return Promise.reject(new Error('mock: no ?mockStream= given'));
    }
    case 'check_update':
      return Promise.resolve({ current: '0.4.14', latest: null, available: false, url: null, asset: null, os: 'windows' });
    case 'download_update':
      return Promise.resolve({ version: (args && args.version) || '', name: (args && args.asset && args.asset.name) || '', size: (args && args.asset && args.asset.size) || 0 });
    case 'cancel_update_download':
    case 'install_update':
      return Promise.resolve(null);
    case 'get_soccer_streams': {
      // Demo list (no desktop shell): same shape as the Rust
      // command. The embed reference is a local placeholder page,
      // never a real embed address.
      const embed = 'data:text/html;charset=utf-8,' + encodeURIComponent(
        '<!DOCTYPE html><html><body style="margin:0;background:#000;color:#F5F5F7;'
        + 'font-family:Segoe UI,system-ui,sans-serif;display:grid;place-items:center;height:100vh">'
        + '<div style="text-align:center"><div style="font-size:17px;font-weight:700">Embed player</div>'
        + '<div style="color:#9A9AA0;font-size:13px;margin-top:6px">Demo data — the real embed loads in the player window in the desktop app.</div></div>'
        + '</body></html>');
      const m = (id, mins, name, status) => ({
        id, name, status, embed_url: embed,
        kickoff_utc: now + mins * 60,
        live_until_utc: now + (mins + 150) * 60,
      });
      return Promise.resolve({
        fetched_at: now,
        matches: [
          m('demo-1', -38, 'Real Madrid vs Barcelona', 'live'),
          m('demo-2', -12, 'Torino vs Genoa', 'live'),
          m('demo-3', 75, 'Liverpool vs Arsenal', 'upcoming'),
          m('demo-4', 190, 'PSG vs Marseille', 'upcoming'),
          m('demo-5', 320, 'Inter vs Juventus', 'upcoming'),
          m('demo-6', 1500, 'Bayern Munich vs Borussia Dortmund', 'upcoming'),
        ],
      });
    }
    case 'resolve_soccer_stream': {
      // ?mockCapture=1 holds the finding-stream panel open so
      // the capture state is screenshot-able headlessly.
      if (new URLSearchParams(location.search).get('mockCapture') === '1') {
        return new Promise(() => {});
      }
      const u = new URLSearchParams(location.search).get('mockStream');
      if (u) return Promise.resolve({ proxy_url: u, title: (args && args.title) || 'Match', stream_type: 'soccer', kind: 'hls' });
      return Promise.reject(new Error('mock: no direct stream in demo'));
    }
    case 'open_soccer_player':
    case 'open_soccer_in_browser':
    case 'close_soccer_player':
    case 'soccer_site_show':
    case 'soccer_site_hide':
    case 'soccer_site_set_bounds':
    case 'soccer_site_action':
    case 'soccer_site_open_in_browser':
    case 'soccer_site_close':
    case 'soccer_capture_set_bounds':
      return Promise.resolve(null);
    case 'focus_soccer_player':
      return Promise.resolve(true);
    case 'send_notification':
    case 'open_external':
      return Promise.resolve(null);
    default:
      return Promise.reject(new Error('mock: unknown command ' + cmd));
  }
}

async function invoke(cmd, args) {
  if (tauriInvoke) return tauriInvoke(cmd, args || {});
  return mockInvoke(cmd, args || {});
}

// --- helpers ---------------------------------------------------------------

const $ = (id) => document.getElementById(id);
const els = {
  sideTabs: document.querySelectorAll('#sidebar .side-item[data-tab]'),
  channelSearch: $('channelSearch'),
  channelSearchClear: $('channelSearchClear'),
  iptvSearch: $('iptvSearch'),
  iptvSearchClear: $('iptvSearchClear'),
  btnTheme: $('btnTheme'),
  btnSidebarToggle: $('btnSidebarToggle'),
  favFilter: $('btnFavFilter'),
  refresh: $('btnRefresh'),
  sideMatches: $('sideMatches'),
  countLive: $('countLive'),
  countUpcoming: $('countUpcoming'),
  countEnded: $('countEnded'),
  sideVersion: $('sideVersion'),
  topbar: $('topbar'),
  tbWinControls: $('tbWinControls'),
  tbWinMin: $('tb-win-min'),
  tbWinMax: $('tb-win-max'),
  tbWinClose: $('tb-win-close'),
  btnBack: $('btnBack'),
  btnForward: $('btnForward'),
  globalSearchInput: $('globalSearchInput'),
  globalSearchResults: $('globalSearchResults'),
  mainScroll: document.querySelector('.app-main'),
  homeFilterRow: document.querySelector('#view-home .filter-row'),
  viewHighlights: $('view-highlights'),
  aboutVersion: $('aboutVersion'),
  // home
  sportChips: $('sportChips'),
  homeStatus: $('homeStatus'),
  homeLoading: $('homeLoading'),
  homeError: $('homeError'),
  eventList: $('eventList'),
  homeEmpty: $('homeEmpty'),
  // channels
  channelChips: $('channelChips'),
  channelStatus: $('channelStatus'),
  channelLoading: $('channelLoading'),
  channelError: $('channelError'),
  channelGrid: $('channelGrid'),
  channelEmpty: $('channelEmpty'),
  // highlights
  hlStatus: $('hlStatus'),
  hlLoading: $('hlLoading'),
  hlError: $('hlError'),
  hlGrid: $('hlGrid'),
  hlEmpty: $('hlEmpty'),
  // scores
  scoreSeg: $('scoreSeg'),
  scoreStatus: $('scoreStatus'),
  scoreLoading: $('scoreLoading'),
  scoreError: $('scoreError'),
  scoreList: $('scoreList'),
  scoreEmpty: $('scoreEmpty'),
  // settings
  qualityPref: $('qualityPref'),
  forceLow: $('forceLow'),
  bufferPref: $('bufferPref'),
  proxyEnabled: $('proxyEnabled'),
  proxyKind: $('proxyKind'),
  proxyHost: $('proxyHost'),
  proxyPort: $('proxyPort'),
  proxyUsername: $('proxyUsername'),
  proxyPassword: $('proxyPassword'),
  proxySave: $('proxySave'),
  proxyStatus: $('proxyStatus'),
  highlightCacheInfo: $('highlightCacheInfo'),
  highlightCacheClear: $('highlightCacheClear'),
  updateCheckBtn: $('updateCheckBtn'),
  updateStatus: $('updateStatus'),
  toast: $('toast'),
  // feed health banner (degraded feed only — v0.3.1 removed the
  // dynamic-keys note; the limitation is no longer announced)
  feedBanner: $('feedBanner'),
  // iptv (v0.3.3)
  iptvStatus: $('iptvStatus'),
  iptvError: $('iptvError'),
  iptvListBody: $('iptvListBody'),
  iptvRestore: $('iptvRestore'),
  iptvEmpty: $('iptvEmpty'),
  iptvList: $('iptvList'),
  iptvFormM3u: $('iptvFormM3u'),
  iptvFormXtream: $('iptvFormXtream'),
  iptvBrowse: $('iptvBrowse'),
  iptvBrowseTitle: $('iptvBrowseTitle'),
  iptvBrowseStatus: $('iptvBrowseStatus'),
  iptvBrowseError: $('iptvBrowseError'),
  iptvBrowseBody: $('iptvBrowseBody'),
  iptvSeg: $('iptvSeg'),
  // custom playlists (league lists)
  customListBody: $('customListBody'),
  customEmpty: $('customEmpty'),
  iptvCustomForm: $('iptvCustomForm'),
  iptvCustomBrowse: $('iptvCustomBrowse'),
  customBrowseTitle: $('customBrowseTitle'),
  customBrowseStatus: $('customBrowseStatus'),
  customBrowseBody: $('customBrowseBody'),
  customBrowseEmpty: $('customBrowseEmpty'),
  m3uName: $('m3uName'),
  m3uUrl: $('m3uUrl'),
  m3uFile: $('m3uFile'),
  m3uUa: $('m3uUa'),
  m3uEnabled: $('m3uEnabled'),
  m3uError: $('m3uError'),
  xtName: $('xtName'),
  xtUser: $('xtUser'),
  xtPass: $('xtPass'),
  xtServer: $('xtServer'),
  xtDefaultUa: $('xtDefaultUa'),
  xtEnabled: $('xtEnabled'),
  xtInterval: $('xtInterval'),
  xtEnableChannels: $('xtEnableChannels'),
  xtEnableMovies: $('xtEnableMovies'),
  xtEnableSeries: $('xtEnableSeries'),
  xtStreamType: $('xtStreamType'),
  xtArchive: $('xtArchive'),
  xtLoadEpg: $('xtLoadEpg'),
  xtAllGuides: $('xtAllGuides'),
  xtError: $('xtError'),
  // soccer streams
  soccerList: $('soccerList'),
  soccerStatus: $('soccerStatus'),
  soccerSeg: $('soccerSeg'),
  soccerSearch: $('soccerSearch'),
  soccerSearchClear: $('soccerSearchClear'),
  soccerLoading: $('soccerLoading'),
  soccerError: $('soccerError'),
  soccerMatches: $('soccerMatches'),
  soccerEmpty: $('soccerEmpty'),
  btnSoccerRefresh: $('btnSoccerRefresh'),
  soccerPlayerBar: $('soccerPlayerBar'),
  soccerPlayerTitle: $('soccerPlayerTitle'),
  soccerPlayerSub: $('soccerPlayerSub'),
  soccerPlayerLive: $('soccerPlayerLive'),
  soccerPlayerDiag: $('soccerPlayerDiag'),
  btnSoccerBrowser: $('btnSoccerBrowser'),
  btnSoccerFocus: $('btnSoccerFocus'),
  btnSoccerReload: $('btnSoccerReload'),
  btnSoccerClose: $('btnSoccerClose'),
  soccerPlayerError: $('soccerPlayerError'),
  soccerCapturePanel: $('soccerCapturePanel'),
  soccerCaptureHost: $('soccerCaptureHost'),
  soccerCaptureStatus: $('soccerCaptureStatus'),
  btnSoccerCaptureCancel: $('btnSoccerCaptureCancel'),
  soccerView: $('view-soccer'),
  soccerSiteHost: $('soccerSiteHost'),
  soccerSiteStatus: $('soccerSiteStatus'),
  soccerSiteFallbackText: $('soccerSiteFallbackText'),
  soccerModeSeg: $('soccerModeSeg'),
  btnSoccerSiteBack: $('btnSoccerSiteBack'),
  btnSoccerSiteRefresh: $('btnSoccerSiteRefresh'),
  btnSoccerSiteHome: $('btnSoccerSiteHome'),
  btnSoccerSiteBrowser: $('btnSoccerSiteBrowser'),
  btnSoccerSiteFallbackBrowser: $('btnSoccerSiteFallbackBrowser'),
  btnSoccerSiteFallbackList: $('btnSoccerSiteFallbackList'),
};

const VIEWS = { home: 'view-home', channels: 'view-channels', highlights: 'view-highlights', scores: 'view-scores', iptv: 'view-iptv', soccer: 'view-soccer', settings: 'view-settings' };

/* One-time localStorage key migration (v0.4.0 rename): copy each legacy
   krira.* value to its vertex.* key when the new key is absent. This
   only helps when the webview profile survived the rename (dev/mock
   runs in a browser); with the new app identifier the shipped app gets
   a fresh webview profile, so favourites/theme/quality start empty
   there. IPTV playlists migrate on the Rust side instead (main.rs). */
function migrateLegacyKeys(keys) {
  for (const key of keys) {
    try {
      if (localStorage.getItem('vertex.' + key) === null) {
        const legacy = localStorage.getItem('krira.' + key);
        if (legacy !== null) localStorage.setItem('vertex.' + key, legacy);
      }
    } catch { /* private mode */ }
  }
}
migrateLegacyKeys(['favs', 'quality', 'forceLow', 'theme']);

const state = {
  tab: 'home',
  events: { live: [], upcoming: [], ended: [] },
  serverTime: null,
  mirrorServerTime: null,
  eventsFetchedAt: 0,
  statusFilter: 'live',
  sportFilter: 'all',
  homeQuery: '',
  hlQuery: '',
  hlShown: 400,
  channelQuery: '',
  favOnly: false,
  favourites: new Set(JSON.parse(localStorage.getItem('vertex.favs') || '[]')),
  channels: [],
  channelCategories: [],
  channelCategory: 'all',
  highlights: [],
  scoresCache: {},
  heroScores: {}, // sport -> get_scores list, feeding the row scores
  rowScoreIndex: {}, // sport -> Map("normA|normB" -> score record), for row scores
  scoreSport: 'football',
  version: '0.4.14',
  expandedGroups: new Set(), // league names expanded past the 5-row cap
  loaded: { home: false, channels: false, highlights: false, scores: false, iptv: false, soccer: false },
  // Soccer Streams: parsed matches (Rust), the All/Live/Upcoming
  // filter + search, and the match open in the embed player.
  soccer: {
    matches: [], fetchedAt: 0, filter: 'all', query: '',
    watching: null, // match object while playing (either path)
    watchingMode: null, // 'resolving' | 'direct' (own player) | 'window' (embed window)
    diag: [], // player-window diagnostics trail (hosts only)
    mode: 'list', // 'list' (native list, default) | 'site' (website in-app)
    siteDiag: [], // site-webview diagnostics trail (hosts only)
  },
  // Bumped on every successful feed load / favourite toggle; the
  // page-return render-skip keys below read these, so returning to
  // a tab whose inputs have not changed keeps its existing DOM.
  dataVersion: { home: 0, channels: 0, highlights: 0, scores: 0 },
  favVersion: 0,
  // IPTV (v0.3.3): saved playlists, the open browser playlist, the
  // Channels/Movies/Series tab, the expanded category row, and the
  // now/next EPG fetched per channel (Xtream only).
  iptv: {
    sub: 'list', // list | m3u | xtream | browse | customForm | customBrowse
    limits: {}, // render caps per browse section key (show-more grows by 400)
    playlists: [],
    browse: null, // { playlist, groups, channels, movies, series, total }
    kind: 'live',
    openGroup: null, // group title, or '__all__'
    query: '', // playlist-browser search (name filter, all categories)
    openSeries: null, // series id with its episodes expanded
    episodes: {}, // series id -> [episodes]
    epg: {}, // channel id -> [programmes]
    editing: null, // playlist id open in an edit form, null when adding
    customId: null, // custom playlist open in the custom browser
    customEditing: null, // custom playlist id in the rename form, null when creating
  },
  qualityPref: localStorage.getItem('vertex.quality') || 'auto',
  forceLow: localStorage.getItem('vertex.forceLow') === '1',
  bufferPref: localStorage.getItem('vertex.bufferPref') || 'balanced',
};

function toast(msg) {
  els.toast.textContent = msg;
  els.toast.classList.remove('hidden');
  clearTimeout(toast._t);
  toast._t = setTimeout(() => els.toast.classList.add('hidden'), 3000);
}

/* --- theme switch (v0.2.0 restructure) ------------------------------------
   The boot script in <head> already applied the saved theme before
   first paint; this only wires the title-bar toggle. The button shows
   the theme you switch TO (sun in dark mode, moon in light mode).
   Persisted as vertex.theme in localStorage. */
const THEME_KEY = 'vertex.theme';
const THEME_SVG = {
  sun: '<svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"><circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/></svg>',
  moon: '<svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8Z"/></svg>',
};
function currentTheme() { return document.documentElement.dataset.theme === 'light' ? 'light' : 'dark'; }
function syncThemeBtn() {
  if (!els.btnTheme) return;
  const light = currentTheme() === 'light';
  els.btnTheme.innerHTML = light ? THEME_SVG.moon : THEME_SVG.sun;
  const label = light ? 'Switch to dark theme' : 'Switch to light theme';
  els.btnTheme.title = label;
  els.btnTheme.setAttribute('aria-label', label);
}
function applyTheme(t) {
  document.documentElement.dataset.theme = t;
  try { localStorage.setItem(THEME_KEY, t); } catch { /* private mode */ }
  syncThemeBtn();
}
if (els.btnTheme) {
  syncThemeBtn();
  els.btnTheme.addEventListener('click', () => applyTheme(currentTheme() === 'light' ? 'dark' : 'light'));
}

/* --- sidebar collapse (AniStation hamburger) ------------------------------
   The titlebar hamburger collapses the 248px sidebar to the 76px
   icon rail (body.sidebar-collapsed); the choice persists as
   vertex.sidebarCollapsed and the boot script in index.html applies
   it before first paint. */
function syncSidebarToggle() {
  if (!els.btnSidebarToggle) return;
  els.btnSidebarToggle.setAttribute('aria-expanded',
    String(!document.body.classList.contains('sidebar-collapsed')));
}
if (els.btnSidebarToggle) {
  syncSidebarToggle();
  els.btnSidebarToggle.addEventListener('click', () => {
    const collapsed = document.body.classList.toggle('sidebar-collapsed');
    try { localStorage.setItem('vertex.sidebarCollapsed', collapsed ? '1' : '0'); } catch { /* private mode */ }
    syncSidebarToggle();
  });
}

/* --- page search boxes -----------------------------------------------------
   Per-page search lives right of the chips / toolbar row: Home,
   Channels, Highlights and the IPTV playlist browser. Live filter as
   he types (120 ms debounce); the clear button and Escape both empty
   the box and restore the unfiltered list. The titlebar pill is the
   separate universal search (wireGlobalSearch below). */
function debounce(fn, ms) {
  let t = null;
  const wrapped = (...a) => { clearTimeout(t); t = setTimeout(() => fn(...a), ms); };
  wrapped.cancel = () => clearTimeout(t);
  return wrapped;
}
function wirePageSearch(input, clearBtn, onChange) {
  if (!input) return;
  const sync = () => { if (clearBtn) clearBtn.classList.toggle('hidden', !input.value); };
  // 120 ms debounce: filtering a few hundred cards per keystroke is
  // wasted work; Escape / clear still apply immediately.
  const debounced = debounce((v) => onChange(v), 120);
  input.addEventListener('input', () => { sync(); debounced(input.value); });
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && input.value) {
      e.stopPropagation();
      debounced.cancel();
      input.value = '';
      sync();
      onChange('');
    }
  });
  if (clearBtn) clearBtn.addEventListener('click', () => {
    debounced.cancel();
    input.value = '';
    sync();
    onChange('');
    input.focus();
  });
  sync();
}
function clearPageSearch(input, clearBtn) {
  if (input) input.value = '';
  if (clearBtn) clearBtn.classList.add('hidden');
}
function setPageSearchValue(input, clearBtn, value) {
  if (input) input.value = value || '';
  if (clearBtn) clearBtn.classList.toggle('hidden', !value);
}
// Home / Highlights page searches are created here (index.html only
// ships the Channels / IPTV ones) with the exact same .page-search
// shell, right of the chips / toolbar row.
const SEARCH_ICO_SVG = '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" aria-hidden="true"><circle cx="11" cy="11" r="8"/><path d="m21 21-4.35-4.35"/></svg>';
const CLEAR_ICO_SVG = '<svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" aria-hidden="true"><path d="M18 6 6 18M6 6l12 12"/></svg>';
function makePageSearch(id, placeholder, label) {
  const wrap = document.createElement('div');
  wrap.className = 'page-search';
  wrap.setAttribute('role', 'search');
  wrap.innerHTML = `<span class="page-search-ico" aria-hidden="true">${SEARCH_ICO_SVG}</span>`
    + `<input id="${id}" type="text" placeholder="${esc(placeholder)}" autocomplete="off" aria-label="${esc(label)}">`
    + `<button id="${id}Clear" class="page-search-clear hidden" type="button" title="Clear search" aria-label="Clear search">${CLEAR_ICO_SVG}</button>`;
  return wrap;
}

/* --- frameless window controls (v0.2.0) ------------------------------------
   The window is frameless (tauri.conf decorations:false), so this topbar
   IS the title bar and carries the single min/max/close set (mockup 3).
   Real Tauri window APIs, same as the player's own controls and the
   AniStation reference: close closes, minimise minimises, maximise
   toggles maximise/restore and the glyph flips on the live maximised
   state (re-read, never trusted from the last click — the OS can also
   maximise the window). Hidden entirely when the Tauri bridge is
   absent (static-server smoke test). Drag is JS-only (AniStation
   lesson): the native data-tauri-drag-region raced the window buttons
   and the double-click toggle. Drag starts on pointer MOVE >4px, never
   on pointerdown, so clicks keep working; interactive children are
   excluded. Double-click on the bar toggles maximise/restore. */
const TB_WIN_SVG = {
  min: '<svg viewBox="0 0 12 12" width="10" height="10" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"><path d="M2 6h8"/></svg>',
  max: '<svg viewBox="0 0 12 12" width="9" height="9" fill="none" stroke="currentColor" stroke-width="1.4"><rect x="1.5" y="1.5" width="9" height="9" rx="1"/></svg>',
  restore: '<svg viewBox="0 0 12 12" width="9" height="9" fill="none" stroke="currentColor" stroke-width="1.4"><rect x="1.5" y="4.5" width="6" height="6" rx="1"/><path d="M4 4.5v-3h6v6h-2.5"/></svg>',
  close: '<svg viewBox="0 0 24 24" width="10" height="10" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M5 5l14 14M19 5 5 19"/></svg>',
};
function tbWindow() {
  try { return window.__TAURI__?.window?.getCurrentWindow?.() || null; } catch { return null; }
}
async function syncTbWinMax() {
  const w = tbWindow();
  if (!w || !els.tbWinMax) return;
  try {
    const m = await w.isMaximized();
    els.tbWinMax.innerHTML = m ? TB_WIN_SVG.restore : TB_WIN_SVG.max;
    els.tbWinMax.classList.toggle('maximized', !!m);
    els.tbWinMax.title = m ? 'Restore' : 'Maximise';
    els.tbWinMax.setAttribute('aria-label', m ? 'Restore' : 'Maximise');
  } catch { /* no window api */ }
}
/* The glyph was reading stale state: toggleMaximize() resolves before
   the window manager applies the new state, so an immediate re-read
   returns the old value. Re-sync twice — once on the resize the
   geometry change always fires (debounced, like the player), and once
   on a short delay after every toggle, so the glyph follows the live
   state even if the resize event never arrives. */
let tbMaxTimer = null;
function syncTbWinMaxSoon() {
  clearTimeout(tbMaxTimer);
  tbMaxTimer = setTimeout(syncTbWinMax, 150);
}
window.addEventListener('resize', syncTbWinMaxSoon);
if (els.tbWinMin && els.tbWinMax && els.tbWinClose) {
  els.tbWinMin.innerHTML = TB_WIN_SVG.min;
  els.tbWinMax.innerHTML = TB_WIN_SVG.max;
  els.tbWinClose.innerHTML = TB_WIN_SVG.close;
  if (!tbWindow()) {
    els.tbWinControls.style.display = 'none';
  } else {
    els.tbWinMin.onclick = async () => { try { await tbWindow()?.minimize(); } catch { /* no window api */ } };
    els.tbWinMax.onclick = async () => {
      const w = tbWindow();
      if (!w) return;
      // Maximise in player mode routes to fullscreen (AniStation app.js
      // pattern): in the player the maximise button is a fullscreen
      // entry, like F and the title-bar double-click. Outside the
      // player the plain toggleMaximize still applies.
      if (window.VertexPlayer && window.VertexPlayer.isPlayerOpen && window.VertexPlayer.isPlayerOpen()) {
        window.VertexPlayer.toggleFullscreen();
        return;
      }
      try { await w.toggleMaximize(); await syncTbWinMax(); syncTbWinMaxSoon(); } catch { /* no window api */ }
    };
    // close(), not destroy(): the Rust main-window CloseRequested
    // handler intercepts this, force-closes the Soccer player
    // window too, and exits the app — destroy() would bypass that
    // and could leave the player window (and process) behind.
    els.tbWinClose.onclick = async () => { try { await tbWindow()?.close(); } catch { window.close(); } };
    try {
      const w = tbWindow();
      if (w && typeof w.onResized === 'function') w.onResized(() => { syncTbWinMax(); });
    } catch { /* no window api */ }
    syncTbWinMax();
  }
  let tbPress = null, tbDragging = false;
  els.topbar.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    if (e.target.closest('button, input, textarea, a, select, [data-tauri-drag-region="false"]')) return;
    tbPress = { x: e.clientX, y: e.clientY };
    tbDragging = false;
  });
  window.addEventListener('pointermove', async (e) => {
    if (!tbPress || tbDragging) return;
    if (Math.hypot(e.clientX - tbPress.x, e.clientY - tbPress.y) < 4) return;
    tbDragging = true;
    tbPress = null;
    try { await tbWindow()?.startDragging(); } catch { /* no window api */ }
    tbDragging = false;
  });
  const clearTbPress = () => { tbPress = null; };
  window.addEventListener('pointerup', clearTbPress);
  window.addEventListener('pointercancel', clearTbPress);
  els.topbar.addEventListener('dblclick', async (e) => {
    if (e.target.closest('button, input, textarea, a, select, [data-tauri-drag-region="false"]')) return;
    // Title-bar double-click in the player = fullscreen (AniStation),
    // not maximise — same entry as F and the maximise button.
    if (window.VertexPlayer && window.VertexPlayer.isPlayerOpen && window.VertexPlayer.isPlayerOpen()) {
      window.VertexPlayer.toggleFullscreen();
      return;
    }
    const w = tbWindow();
    if (!w) return;
    try { await w.toggleMaximize(); await syncTbWinMax(); syncTbWinMaxSoon(); } catch { /* no window api */ }
  });
}

function saveFavs() {
  localStorage.setItem('vertex.favs', JSON.stringify([...state.favourites]));
}

function esc(s) {
  return String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
}

function asArray(v) {
  if (Array.isArray(v)) return v;
  if (v && typeof v === 'object') {
    for (const k of ['data', 'items', 'matches', 'events', 'highlights', 'channels', 'scores']) {
      if (Array.isArray(v[k])) return v[k];
    }
  }
  return [];
}

function fmtLatency(ms) {
  if (ms == null || !isFinite(ms)) return '';
  return ms < 1000 ? Math.round(ms) + 'ms' : (ms / 1000).toFixed(1) + 's';
}

// Short, honest reason for a failed resolve — never a URL, key or token
// (the Rust side never puts those in errors, and this strips any
// scheme-like text anyway). Shown next to "Unavailable" in the picker
// so the marking reflects the real cause, not a guess.
function shortFailReason(e) {
  let m = (e && e.message ? e.message : String(e || 'resolve failed'));
  m = m.replace(/https?:\/\/\S+/g, '').replace(/\s+/g, ' ').trim();
  if (/no stream url/i.test(m) || /no token/i.test(m) || /no stream with id/i.test(m)) return 'no stream URL in feed';
  if (/widevine/i.test(m)) return 'needs Widevine DRM';
  if (/clearkey/i.test(m)) return 'protected, no keys';
  if (/timed? ?out/i.test(m)) return 'timed out';
  if (/403|forbidden/i.test(m)) return 'blocked (403)';
  if (/404|not found/i.test(m)) return 'not found (404)';
  return (m || 'resolve failed').slice(0, 60);
}

function normName(n) {
  return String(n || '').toLowerCase().replace(/[^a-z0-9]/g, '');
}

function fmtTime(ev) {
  const ts = ev.start_timestamp ? ev.start_timestamp * 1000
    : ev.start_time_utc ? Date.parse(ev.start_time_utc) : NaN;
  if (!isFinite(ts)) return '—';
  return new Date(ts).toLocaleString([], { weekday: 'short', day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });
}

// Favourite star (AniStation ICO.star / starFill paths): outline when
// off, filled amber when on — SVG, never a text glyph.
function starSvg(fav, size) {
  const d = 'M12 2l3.09 6.26L22 9.27l-5 4.87 1.18 6.88L12 17.77l-6.18 3.25L7 14.14 2 9.27l6.91-1.01L12 2z';
  const s = size || 19;
  return fav
    ? `<svg viewBox="0 0 24 24" width="${s}" height="${s}" fill="currentColor" aria-hidden="true"><path d="${d}"/></svg>`
    : `<svg viewBox="0 0 24 24" width="${s}" height="${s}" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round" aria-hidden="true"><path d="${d}"/></svg>`;
}
// Design B favourite marker: a small filled amber star next to the
// channel name, rendered only while favourited (the empty slot stays
// in the DOM so toggling paints in place, no list re-render).
function favMarkHtml(on, attr, key) {
  return `<span class="fav-mark${on ? ' on' : ''}" ${attr}="${esc(key)}"${on ? '' : ' hidden'}>`
    + (on ? starSvg(true, 13) : '') + '</span>';
}
function paintFavMark(el, on) {
  el.classList.toggle('on', on);
  el.hidden = !on;
  el.innerHTML = on ? starSvg(true, 13) : '';
}

// Play triangle for card hints — drawn SVG, never the U+25B6 glyph
// (it can present as an emoji; no-emoji rule).
const PLAY_SVG = '<svg viewBox="0 0 24 24" width="11" height="11" fill="currentColor" aria-hidden="true" style="vertical-align:-1px"><path d="M8 5.14v13.72c0 .8.87 1.3 1.56.88l10.5-6.86a1.04 1.04 0 0 0 0-1.76L9.56 4.26A1.04 1.04 0 0 0 8 5.14z"/></svg>';

function teamLogo(team, cls) {
  const name = (team && team.name) || '?';
  const letter = esc(name.trim().charAt(0).toUpperCase() || '?');
  const logo = team && team.logo;
  if (logo) {
    return `<img class="${cls}" src="${esc(logo)}" alt="" loading="lazy" decoding="async" onerror="this.outerHTML='<span class=&quot;${cls} logo-fallback&quot;>${letter}</span>'">`;
  }
  return `<span class="${cls} logo-fallback">${letter}</span>`;
}

// Favourite star toggle in place: flip every rendered star for the
// key, no full list re-render (which lost scroll + rebuilt hundreds
// of cards). Only a favourites-only filter needs the re-render, so
// the un-starred row actually leaves the list.
function toggleFavourite(key) {
  const on = !state.favourites.has(key);
  if (on) state.favourites.add(key);
  else state.favourites.delete(key);
  saveFavs();
  state.favVersion++;
  document.querySelectorAll('[data-star]').forEach((s) => {
    if (s.dataset.star === key) {
      s.classList.toggle('fav', on);
      s.innerHTML = starSvg(on);
    }
  });
  document.querySelectorAll('[data-fav-mark]').forEach((s) => {
    if (s.dataset.favMark === key) paintFavMark(s, on);
  });
  scheduleNavReplace();
  if (state.tab === 'home' && state.favOnly) renderEvents();
  else if (state.tab === 'channels' && (state.favOnly || state.channelCategory === '__fav__')) renderChannels();
}

// --- W7 features: IPTV favourites, team follow, match reminders,
// catch-up, channel zapping, highlight downloads ---------------------
// All state is localStorage (survives restart; reminders only fire
// while the app runs — there is no background service). Backend
// contracts (W4/W5): iptv_catchup_programs / iptv_resolve_catchup
// (startUtc/endUtc are unix SECONDS; the normaliser also accepts ms
// and ISO strings defensively), download_highlight /
// highlight_cached + the "highlight:progress" event {id,done,total},
// send_notification {title,body}. Archive facts on browse items are
// hasArchive / archiveDays (snake_case accepted too).

const IPTV_FAV_KEY = 'vertex.iptvFavs';
const FOLLOW_KEY = 'vertex.followedTeams';
const REMIND_KEY = 'vertex.reminders';

function loadJsonStore(key, fallback) {
  try {
    const v = JSON.parse(localStorage.getItem(key) || 'null');
    return v == null ? fallback : v;
  } catch { return fallback; }
}
function saveJsonStore(key, value) {
  try { localStorage.setItem(key, JSON.stringify(value)); } catch { /* private mode */ }
}
function errText(e) {
  const m = (e && e.message ? e.message : String(e || 'failed'))
    .replace(/https?:\/\/\S+/g, '').replace(/\s+/g, ' ').trim();
  return m || 'failed';
}
// Nested interactive span inside a card/row <button> (same pattern as
// the star and the multi-view button): click + Enter/Space, never
// triggering the card's own play handler.
function nestedButton(el, onActivate) {
  el.setAttribute('role', 'button');
  el.tabIndex = 0;
  const go = (e) => { e.stopPropagation(); e.preventDefault(); onActivate(); };
  el.addEventListener('click', go);
  el.addEventListener('keydown', (e) => { if (e.key === 'Enter' || e.key === ' ') go(e); });
  return el;
}
const SVG_STROKE = 'fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"';
const PLUS_SVG = `<svg viewBox="0 0 24 24" ${SVG_STROKE}><path d="M12 5v14M5 12h14"/></svg>`;
const CHECK_SVG = `<svg viewBox="0 0 24 24" ${SVG_STROKE}><path d="m4.5 12.5 5 5L19.5 7"/></svg>`;
const BELL_SVG = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9"/><path d="M10.3 21a1.94 1.94 0 0 0 3.4 0"/></svg>`;
const HISTORY_SVG = `<svg viewBox="0 0 24 24" width="17" height="17" ${SVG_STROKE}><path d="M3 12a9 9 0 1 0 2.6-6.4L3 8"/><path d="M3 3v5h5"/><path d="M12 7v5l3 2"/></svg>`;
const DOWNLOAD_SVG = `<svg viewBox="0 0 24 24" ${SVG_STROKE}><path d="M12 3v11m0 0 4.5-4.5M12 14 7.5 9.5"/><path d="M4 17v2a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-2"/></svg>`;

// --- team follow (33) -------------------------------------------------
// Followed team names persist as-is (display form); matching is by
// normalised name so feed spelling variants still pin. Followed
// matches pin first on Home: a stable partition of the filtered list
// before tournament grouping, so followed matches (and their groups)
// come first and everything else keeps feed order.
let followedTeams = loadJsonStore(FOLLOW_KEY, []);
if (!Array.isArray(followedTeams)) followedTeams = [];
followedTeams = followedTeams.filter((t) => typeof t === 'string' && t.trim());

function isFollowedTeam(name) {
  const n = normName(name);
  return !!n && followedTeams.some((t) => normName(t) === n);
}
function eventTeamNames(ev) {
  return [(ev.team1 && ev.team1.name) || '', (ev.team2 && ev.team2.name) || ''].filter(Boolean);
}
function eventFollowed(ev) {
  return eventTeamNames(ev).some((t) => isFollowedTeam(t));
}
function pinFollowedEvents(list) {
  if (!followedTeams.length) return list;
  const pinned = [];
  const rest = [];
  list.forEach((ev) => (eventFollowed(ev) ? pinned : rest).push(ev));
  return pinned.concat(rest);
}
function toggleFollowTeam(name) {
  const team = String(name || '').trim();
  if (!team) return false;
  const on = !isFollowedTeam(team);
  followedTeams = on
    ? followedTeams.concat(team)
    : followedTeams.filter((t) => normName(t) !== normName(team));
  saveJsonStore(FOLLOW_KEY, followedTeams);
  // Followed teams' upcoming matches get reminders automatically;
  // unfollowing drops the auto ones (manual reminders stay).
  syncAutoReminders();
  toast(on ? `Following ${team} — their matches pin first and remind you before kickoff.`
    : `Unfollowed ${team}.`);
  // Pinning changes row order, so Home re-renders (scroll position
  // is kept by the scroll container; expanded groups are state).
  if (state.tab === 'home' && state.loaded.home) renderEvents();
  return on;
}
function followChip(name) {
  const on = isFollowedTeam(name);
  const chip = document.createElement('span');
  chip.className = 'follow-chip' + (on ? ' on' : '');
  chip.dataset.follow = name;
  // No inline truncation: .follow-chip sizes to content and wraps
  // (styles.css) so long team names stay readable on Upcoming cards.
  chip.title = on ? `Unfollow ${name}` : `Follow ${name}`;
  chip.setAttribute('aria-pressed', String(on));
  chip.setAttribute('aria-label', (on ? 'Unfollow ' : 'Follow ') + name);
  chip.innerHTML = (on ? CHECK_SVG : PLUS_SVG) + esc(name);
  return nestedButton(chip, () => toggleFollowTeam(name));
}

// --- match reminders (9) ----------------------------------------------
// Records: { eventId, title, kickoffUtc (ms), source: manual|follow,
// muted, firedEarly, firedKickoff }. The 30 s loop fires 5 minutes
// before kickoff; if that moment was missed (app closed) it fires
// at kickoff instead, as long as kickoff was within the last
// 10 minutes. After that the record is pruned silently. A bell
// toggled off on a followed team's match mutes the auto-reminder
// instead of deleting it, so the sync does not resurrect it.
let reminders = loadJsonStore(REMIND_KEY, []);
if (!Array.isArray(reminders)) reminders = [];
reminders = reminders.filter((r) => r && r.eventId != null && isFinite(r.kickoffUtc));
let lastReminderFired = null;

function eventKickoffMs(ev) {
  if (!ev) return NaN;
  if (ev.start_timestamp) return ev.start_timestamp * 1000;
  if (ev.start_time_utc) return Date.parse(ev.start_time_utc);
  return NaN;
}
function findReminder(eventId) {
  return reminders.find((r) => String(r.eventId) === String(eventId)) || null;
}
function reminderOn(eventId) {
  const r = findReminder(eventId);
  return !!(r && !r.muted);
}
function saveReminders() { saveJsonStore(REMIND_KEY, reminders); }

function syncAutoReminders() {
  const now = Date.now();
  let changed = false;
  const byId = new Map();
  ['live', 'upcoming', 'ended'].forEach((s) => {
    (state.events[s] || []).forEach((ev) => byId.set(String(ev.id), ev));
  });
  // Refresh known records from the feed (rescheduled kickoff moves
  // the reminder and re-arms it; a manual reminder is never dropped
  // just because its team was unfollowed).
  reminders = reminders.filter((r) => {
    const ev = byId.get(String(r.eventId));
    if (!ev) return true;
    const kickoff = eventKickoffMs(ev);
    if (isFinite(kickoff) && Math.abs(kickoff - r.kickoffUtc) > 60000) {
      r.kickoffUtc = kickoff;
      r.firedEarly = false;
      r.firedKickoff = false;
      changed = true;
    }
    const title = eventTitleSub(ev).title;
    if (title && title !== r.title) { r.title = title; changed = true; }
    if (r.source === 'follow' && !r.muted && !eventFollowed(ev)) {
      changed = true;
      return false;
    }
    return true;
  });
  (state.events.upcoming || []).forEach((ev) => {
    if (!eventFollowed(ev)) return;
    const kickoff = eventKickoffMs(ev);
    if (!isFinite(kickoff) || kickoff < now - 10 * 60000) return;
    if (findReminder(ev.id)) return; // manual, auto or muted: respect it
    reminders.push({
      eventId: String(ev.id), title: eventTitleSub(ev).title,
      kickoffUtc: kickoff, source: 'follow',
      muted: false, firedEarly: false, firedKickoff: false,
    });
    changed = true;
  });
  if (changed) saveReminders();
  return changed;
}

function reminderAction(rec, nowMs) {
  if (!rec || !isFinite(rec.kickoffUtc)) return 'prune';
  if (nowMs > rec.kickoffUtc + 10 * 60000) return 'prune';
  if (rec.muted) return null;
  if (!rec.firedEarly && nowMs >= rec.kickoffUtc - 5 * 60000 && nowMs < rec.kickoffUtc) return 'early';
  if (!rec.firedEarly && !rec.firedKickoff
      && nowMs >= rec.kickoffUtc && nowMs <= rec.kickoffUtc + 10 * 60000) return 'kickoff';
  return null;
}

function checkReminders(nowMs) {
  const now = nowMs == null ? Date.now() : nowMs;
  let changed = false;
  const fired = [];
  reminders = reminders.filter((r) => {
    const action = reminderAction(r, now);
    if (action === 'prune') { changed = true; return false; }
    if (action === 'early' || action === 'kickoff') {
      if (action === 'early') r.firedEarly = true;
      else r.firedKickoff = true;
      changed = true;
      const mins = Math.max(1, Math.round((r.kickoffUtc - now) / 60000));
      const body = action === 'early'
        ? `${r.title} starts in ${mins} minute${mins === 1 ? '' : 's'}.`
        : `${r.title} is starting now.`;
      lastReminderFired = { eventId: r.eventId, title: r.title, body, action, at: now };
      fired.push(lastReminderFired);
      toast(body);
      // Native notification is best-effort: the in-app toast above
      // is the guarantee while the app runs.
      invoke('send_notification', { title: 'Match reminder', body }).catch(() => {});
    }
    return true;
  });
  if (changed) saveReminders();
  return fired;
}

function paintReminderButtons(eventId, on) {
  document.querySelectorAll('[data-remind]').forEach((b) => {
    if (b.dataset.remind === String(eventId)) {
      b.classList.toggle('on', on);
      b.title = on ? 'Reminder on — tap to turn off' : 'Remind me before kickoff';
      b.setAttribute('aria-pressed', String(on));
    }
  });
}

function toggleReminder(ev) {
  const kickoff = eventKickoffMs(ev);
  if (!isFinite(kickoff)) { toast('This match has no kickoff time to remind about.'); return false; }
  const existing = findReminder(ev.id);
  let on;
  if (existing && !existing.muted) {
    if (existing.source === 'follow' && eventFollowed(ev)) {
      existing.muted = true; // bell off wins over the auto-reminder
    } else {
      reminders = reminders.filter((r) => r !== existing);
    }
    on = false;
  } else if (existing) {
    existing.muted = false;
    existing.source = 'manual';
    existing.kickoffUtc = kickoff;
    existing.title = eventTitleSub(ev).title;
    on = true;
  } else {
    reminders.push({
      eventId: String(ev.id), title: eventTitleSub(ev).title,
      kickoffUtc: kickoff, source: 'manual',
      muted: false, firedEarly: false, firedKickoff: false,
    });
    on = true;
  }
  saveReminders();
  paintReminderButtons(ev.id, on);
  toast(on ? 'Reminder set — 5 minutes before kickoff, while VertexTV is running.'
    : 'Reminder off.');
  if (on) checkReminders(); // kickoff already inside the window: fire now
  return on;
}

function bellButton(ev) {
  const on = reminderOn(ev.id);
  const b = document.createElement('span');
  b.className = 'remind-btn' + (on ? ' on' : '');
  b.dataset.remind = String(ev.id);
  b.title = on ? 'Reminder on — tap to turn off' : 'Remind me before kickoff';
  b.setAttribute('aria-label', 'Match reminder for ' + eventTitleSub(ev).title);
  b.setAttribute('aria-pressed', String(on));
  b.innerHTML = BELL_SVG;
  return nestedButton(b, () => toggleReminder(ev));
}

// The loop + one immediate pass (restart inside the fire window
// still reminds). Honest limit: only while the app runs.
setInterval(() => checkReminders(), 30000);
checkReminders();

// --- IPTV channel favourites (6) --------------------------------------
// Keyed playlistId + itemId with a name/group/logo/archive snapshot,
// so a favourite survives a catalog refresh (and even the channel
// leaving the catalog: the snapshot still plays by itemId). The
// browse surface is a "Favourites" pseudo-group at the top of the
// live list; global search lists them too. Star toggles paint in
// place — a re-render happens only when the pseudo-group itself
// appears/disappears or the open group is Favourites.
let iptvFavs = loadJsonStore(IPTV_FAV_KEY, {});
if (!iptvFavs || typeof iptvFavs !== 'object' || Array.isArray(iptvFavs)) iptvFavs = {};

function iptvFavKey(playlistId, itemId) {
  return String(playlistId) + '' + String(itemId);
}
function isIptvFav(playlistId, itemId) {
  return !!iptvFavs[iptvFavKey(playlistId, itemId)];
}
function iptvFavList(playlistId) {
  return Object.values(iptvFavs)
    .filter((f) => f && (playlistId == null || String(f.playlistId) === String(playlistId)))
    .sort((a, b) => (a.addedAt || 0) - (b.addedAt || 0));
}
function hasArchive(item) {
  return !!(item && (item.hasArchive === true || item.has_archive === true
    || Number(item.archiveDays || item.archive_days || 0) > 0));
}
function archiveDaysOf(item) {
  return Number((item && (item.archiveDays != null ? item.archiveDays : item.archive_days)) || 0) || 0;
}
function iptvFavSnapshot(item, playlistId, playlistTitle, addedAt) {
  return {
    playlistId: String(playlistId),
    itemId: String(item.id),
    name: item.name || 'Channel',
    group: item.group || '',
    logo: item.logo || '',
    hasArchive: hasArchive(item),
    archiveDays: archiveDaysOf(item),
    playlistTitle: playlistTitle || '',
    addedAt: addedAt || Date.now(),
  };
}
// A favourite as a playable browse item (snapshot form).
function iptvFavItem(fav) {
  return {
    id: fav.itemId, name: fav.name, group: fav.group, logo: fav.logo,
    kind: 'live', hasArchive: !!fav.hasArchive, archiveDays: fav.archiveDays || 0,
  };
}
// Keep the snapshot current when the catalog still carries the
// channel (renamed/regrouped channels update their favourite).
function refreshIptvFavSnapshot(item, playlistId, playlistTitle) {
  const key = iptvFavKey(playlistId, item.id);
  const fav = iptvFavs[key];
  if (!fav) return;
  const next = iptvFavSnapshot(item, playlistId, playlistTitle || fav.playlistTitle, fav.addedAt);
  if (JSON.stringify(next) !== JSON.stringify(fav)) {
    iptvFavs[key] = next;
    saveJsonStore(IPTV_FAV_KEY, iptvFavs);
  }
}
function paintIptvStars(playlistId, itemId, on) {
  const key = iptvFavKey(playlistId, itemId);
  document.querySelectorAll('[data-iptv-star]').forEach((s) => {
    if (s.dataset.iptvStar === key) {
      s.classList.toggle('fav', on);
      s.innerHTML = starSvg(on);
      s.title = on ? 'Remove from favourites' : 'Add to favourites';
      s.setAttribute('aria-pressed', String(on));
    }
  });
  document.querySelectorAll('[data-iptv-fav-mark]').forEach((s) => {
    if (s.dataset.iptvFavMark === key) paintFavMark(s, on);
  });
}
function toggleIptvFav(item, playlistId, playlistTitle) {
  const key = iptvFavKey(playlistId, item.id);
  const before = iptvFavList(playlistId).length;
  const on = !iptvFavs[key];
  if (on) iptvFavs[key] = iptvFavSnapshot(item, playlistId, playlistTitle);
  else delete iptvFavs[key];
  saveJsonStore(IPTV_FAV_KEY, iptvFavs);
  paintIptvStars(playlistId, item.id, on);
  const after = iptvFavList(playlistId).length;
  // Structural changes only: the Favourites pseudo-group appearing
  // (0 -> 1) or disappearing (1 -> 0), or a row leaving the open
  // Favourites group. Scroll is preserved across that one render.
  const browse = state.iptv.browse;
  if (state.tab === 'iptv' && browse && String(browse.playlist.id) === String(playlistId)
      && state.iptv.kind === 'live'
      && (state.iptv.openGroup === '__fav__' || (before === 0) !== (after === 0))) {
    const scroll = els.mainScroll ? els.mainScroll.scrollTop : 0;
    renderIptvBrowse();
    if (els.mainScroll) els.mainScroll.scrollTop = scroll;
  }
  return on;
}

// --- custom playlists (league lists) -----------------------------------
// The user's own named playlists (La Liga, UCL, Premier League…)
// built from individual channels picked anywhere channels appear:
// Krira Channels cards, IPTV live rows, Favourites and global
// search. Same persistence pattern as IPTV favourites: localStorage
// snapshots (vertex.customPlaylists), so a list survives restarts,
// catalog refreshes and the channel leaving its source list. Only
// identity + display fields are stored — never a stream URL or key:
// Krira entries re-resolve by channel id at play time (live feed
// object when loaded, so multi-server failover still applies), IPTV
// entries keep their source playlist id + item id and resolve
// through iptv_resolve_channel exactly like a favourite. If the
// source playlist was deleted the entry is marked unavailable
// honestly instead of pretending the snapshot can play. The same
// channel may sit in several custom playlists; duplicates inside
// one are refused with a toast. Order is the user's (up/down
// reorder), and zapping walks the list in that order.

const CUSTOM_PL_KEY = 'vertex.customPlaylists';
const CUSTOM_NAME_MAX = 60;
const LIST_SVG = `<svg viewBox="0 0 24 24" ${SVG_STROKE}><path d="M8 6h13M8 12h13M8 18h13"/><path d="M3.5 6h.01M3.5 12h.01M3.5 18h.01"/></svg>`;
const LIST_PLUS_SVG = `<svg viewBox="0 0 24 24" ${SVG_STROKE}><path d="M11 6h10M11 12h10M11 18h6"/><path d="M3.5 6h.01M3.5 12h.01"/><path d="M5 15.5v5M2.5 18h5"/></svg>`;
const CHEV_UP_SVG = `<svg viewBox="0 0 24 24" ${SVG_STROKE}><path d="m6 15 6-6 6 6"/></svg>`;
const CHEV_DOWN_SVG = `<svg viewBox="0 0 24 24" ${SVG_STROKE}><path d="m6 9 6 6 6-6"/></svg>`;
const TRASH_SVG = `<svg viewBox="0 0 24 24" ${SVG_STROKE}><path d="M4 7h16M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2m3 0-1 13a1 1 0 0 1-1 1H8a1 1 0 0 1-1-1L6 7"/></svg>`;
const PENCIL_SVG = '<svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z"/></svg>';

function cleanCustomStr(v, max) {
  return typeof v === 'string' ? v.slice(0, max || 300) : '';
}
// Whitelist rebuild: anything else on the raw object (a stream URL,
// a streams array, a token) is dropped, never persisted.
function normalizeCustomEntry(raw) {
  if (!raw || typeof raw !== 'object') return null;
  const addedAt = Number(raw.addedAt) > 0 ? Number(raw.addedAt) : 0;
  if (raw.source === 'krira') {
    const channelId = raw.channelId != null ? String(raw.channelId) : '';
    if (!channelId) return null;
    return {
      key: 'krira:' + channelId, source: 'krira', channelId,
      name: cleanCustomStr(raw.name, 200) || 'Channel',
      category: cleanCustomStr(raw.category, 120),
      logo: cleanCustomStr(raw.logo, 2000),
      addedAt,
    };
  }
  if (raw.source === 'iptv') {
    const playlistId = raw.playlistId != null ? String(raw.playlistId) : '';
    const itemId = raw.itemId != null ? String(raw.itemId) : '';
    if (!playlistId || !itemId) return null;
    return {
      key: 'iptv:' + playlistId + '\u0001' + itemId, source: 'iptv',
      playlistId, itemId,
      playlistTitle: cleanCustomStr(raw.playlistTitle, 200),
      name: cleanCustomStr(raw.name, 200) || 'Channel',
      group: cleanCustomStr(raw.group, 120),
      logo: cleanCustomStr(raw.logo, 2000),
      hasArchive: raw.hasArchive === true,
      archiveDays: Number(raw.archiveDays) > 0 ? Number(raw.archiveDays) : 0,
      addedAt,
    };
  }
  return null;
}
function normalizeCustomPlaylists(raw) {
  const list = Array.isArray(raw) ? raw
    : (raw && Array.isArray(raw.playlists) ? raw.playlists : []);
  const seenIds = new Set();
  const playlists = [];
  list.forEach((pl) => {
    if (!pl || typeof pl !== 'object') return;
    const id = pl.id != null ? String(pl.id) : '';
    if (!id || seenIds.has(id)) return;
    seenIds.add(id);
    const seenKeys = new Set();
    const items = [];
    (Array.isArray(pl.items) ? pl.items : []).forEach((rawEntry) => {
      const entry = normalizeCustomEntry(rawEntry);
      if (!entry || seenKeys.has(entry.key)) return;
      seenKeys.add(entry.key);
      items.push(entry);
    });
    playlists.push({
      id,
      name: cleanCustomStr(pl.name, CUSTOM_NAME_MAX).trim() || 'Custom playlist',
      createdAt: Number(pl.createdAt) > 0 ? Number(pl.createdAt) : 0,
      updatedAt: Number(pl.updatedAt) > 0 ? Number(pl.updatedAt) : 0,
      items,
    });
  });
  return { version: 1, playlists };
}
let customStore = normalizeCustomPlaylists(loadJsonStore(CUSTOM_PL_KEY, null));
function customPlaylists() { return customStore.playlists; }
function saveCustomPlaylists() { saveJsonStore(CUSTOM_PL_KEY, customStore); }
function findCustomPlaylist(id) {
  return customStore.playlists.find((pl) => String(pl.id) === String(id)) || null;
}
function customNameError(name, exceptId) {
  const trimmed = String(name || '').trim();
  if (!trimmed) return 'Enter a playlist name.';
  if (trimmed.length > CUSTOM_NAME_MAX) {
    return `Playlist names can be up to ${CUSTOM_NAME_MAX} characters.`;
  }
  const dupe = customStore.playlists.some((pl) =>
    String(pl.id) !== String(exceptId || '')
    && pl.name.trim().toLowerCase() === trimmed.toLowerCase());
  return dupe ? `A custom playlist named “${trimmed}” already exists.` : null;
}
function createCustomPlaylist(name, opts) {
  const error = customNameError(name, null);
  if (error) return { ok: false, error };
  const now = Date.now();
  const playlist = {
    id: (opts && opts.id) || ('cp-' + now.toString(36) + '-'
      + Math.random().toString(36).slice(2, 8)),
    name: String(name).trim(),
    createdAt: now, updatedAt: now, items: [],
  };
  customStore.playlists.push(playlist);
  saveCustomPlaylists();
  return { ok: true, playlist };
}
function renameCustomPlaylist(id, name) {
  const playlist = findCustomPlaylist(id);
  if (!playlist) return { ok: false, error: 'That playlist no longer exists.' };
  const error = customNameError(name, id);
  if (error) return { ok: false, error };
  playlist.name = String(name).trim();
  playlist.updatedAt = Date.now();
  saveCustomPlaylists();
  return { ok: true, playlist };
}
function deleteCustomPlaylist(id) {
  const before = customStore.playlists.length;
  customStore.playlists = customStore.playlists
    .filter((pl) => String(pl.id) !== String(id));
  if (customStore.playlists.length === before) return false;
  saveCustomPlaylists();
  return true;
}
function customEntryForKrira(ch) {
  if (!ch) return null;
  return normalizeCustomEntry({
    source: 'krira',
    channelId: ch.id != null ? ch.id : ch.name,
    name: ch.name, category: ch.category, logo: ch.logo,
  });
}
function customEntryForIptv(item, playlistId, playlistTitle) {
  if (!item) return null;
  return normalizeCustomEntry({
    source: 'iptv', playlistId, itemId: item.id,
    playlistTitle: playlistTitle || '',
    name: item.name, group: item.group, logo: item.logo,
    hasArchive: hasArchive(item), archiveDays: archiveDaysOf(item),
  });
}
function customPlaylistContains(playlist, key) {
  return !!(playlist && playlist.items.some((e) => e.key === key));
}
function customPlaylistsContaining(key) {
  return customStore.playlists.filter((pl) => customPlaylistContains(pl, key));
}
function addChannelToCustomPlaylist(id, rawEntry) {
  const playlist = findCustomPlaylist(id);
  if (!playlist) return { ok: false, error: 'That playlist no longer exists.' };
  const entry = normalizeCustomEntry(rawEntry);
  if (!entry) return { ok: false, error: 'This channel cannot be added to a playlist.' };
  if (customPlaylistContains(playlist, entry.key)) {
    return {
      ok: false, duplicate: true,
      error: `${entry.name} is already in ${playlist.name}.`,
    };
  }
  entry.addedAt = Date.now();
  playlist.items.push(entry);
  playlist.updatedAt = Date.now();
  saveCustomPlaylists();
  return { ok: true, playlist, entry };
}
function removeChannelFromCustomPlaylist(id, key) {
  const playlist = findCustomPlaylist(id);
  if (!playlist) return false;
  const before = playlist.items.length;
  playlist.items = playlist.items.filter((e) => e.key !== key);
  if (playlist.items.length === before) return false;
  playlist.updatedAt = Date.now();
  saveCustomPlaylists();
  return true;
}
// Reorder by one step (dir -1/+1) — the reliable control on a
// desktop list; returns the new index, or -1 when nothing moved.
function moveCustomChannel(id, key, dir) {
  const playlist = findCustomPlaylist(id);
  if (!playlist) return -1;
  const at = playlist.items.findIndex((e) => e.key === key);
  const to = at + (dir < 0 ? -1 : 1);
  if (at < 0 || to < 0 || to >= playlist.items.length) return -1;
  const [entry] = playlist.items.splice(at, 1);
  playlist.items.splice(to, 0, entry);
  playlist.updatedAt = Date.now();
  saveCustomPlaylists();
  return to;
}
function reorderCustomChannel(id, key, toIndex) {
  const playlist = findCustomPlaylist(id);
  if (!playlist) return -1;
  const at = playlist.items.findIndex((e) => e.key === key);
  if (at < 0) return -1;
  const to = Math.max(0, Math.min(playlist.items.length - 1, Math.floor(toIndex)));
  if (to === at) return at;
  const [entry] = playlist.items.splice(at, 1);
  playlist.items.splice(to, 0, entry);
  playlist.updatedAt = Date.now();
  saveCustomPlaylists();
  return to;
}
// Keep snapshots current when a source list still carries the
// channel (renamed/regrouped channels update their league lists,
// same as IPTV favourites). Display fields only — identity and
// position never move.
function refreshCustomSnapshot(rawEntry) {
  const fresh = normalizeCustomEntry(rawEntry);
  if (!fresh) return;
  let changed = false;
  customStore.playlists.forEach((pl) => {
    pl.items.forEach((entry) => {
      if (entry.key !== fresh.key) return;
      const next = { ...fresh, addedAt: entry.addedAt };
      if (JSON.stringify(next) !== JSON.stringify(entry)) {
        Object.assign(entry, next);
        changed = true;
      }
    });
  });
  if (changed) saveCustomPlaylists();
}
function refreshCustomFromKrira(ch) {
  const entry = customEntryForKrira(ch);
  if (entry && customPlaylistsContaining(entry.key).length) {
    refreshCustomSnapshot(entry);
  }
}
function refreshCustomFromIptv(item, playlistId, playlistTitle) {
  const entry = customEntryForIptv(item, playlistId, playlistTitle);
  if (entry && customPlaylistsContaining(entry.key).length) {
    refreshCustomSnapshot(entry);
  }
}
function liveKriraChannel(entry) {
  return state.channels.find((ch) =>
    String(ch.id != null ? ch.id : ch.name) === String(entry.channelId)) || null;
}
// Known-missing source: the IPTV playlist list has loaded and the
// entry's source is not in it (deleted). Unknown (not loaded yet)
// is not missing — resolve gets its honest chance.
function customSourceMissing(entry) {
  return entry.source === 'iptv' && state.loaded.iptv
    && !state.iptv.playlists.some((pl) => String(pl.id) === String(entry.playlistId));
}
function customEntryUnavailableReason(entry) {
  if (customSourceMissing(entry)) {
    return `${entry.name} cannot play — its source playlist`
      + `${entry.playlistTitle ? ` (${entry.playlistTitle})` : ''} was removed.`
      + ' Remove it here, or re-add the source playlist and add the channel again.';
  }
  if (entry.source === 'krira' && state.loaded.channels && !liveKriraChannel(entry)) {
    return `${entry.name} cannot play — it is no longer listed in Channels.`;
  }
  return null;
}
function customEntrySourceLine(entry) {
  if (entry.source === 'krira') {
    return ['Channels', entry.category].filter(Boolean).join(' · ');
  }
  return [entry.playlistTitle || 'IPTV', entry.group].filter(Boolean).join(' · ');
}
// A custom entry as a player build ({descriptor, afterOpen}), or
// null when honestly unplayable right now. Krira re-resolves by
// channel id: the live feed object when loaded (full server list +
// failover), otherwise a resolve that loads the feed first and
// falls back to resolve_channel by id. IPTV resolves by source
// playlist id + item id, like a favourite snapshot.
function customPlayBuilt(entry, playlistName) {
  if (customEntryUnavailableReason(entry)) return null;
  if (entry.source === 'krira') {
    const live = liveKriraChannel(entry);
    if (live) {
      const built = channelPlayDescriptor(live);
      if (!built) return null;
      built.descriptor.sub = [playlistName, live.category || entry.category]
        .filter(Boolean).join(' · ');
      return built;
    }
    return {
      descriptor: {
        title: entry.name,
        sub: [playlistName, entry.category].filter(Boolean).join(' · '),
        isLive: true,
        streams: [{
          label: entry.name, available: true, health: 'unknown', latencyMs: null,
          resolve: async () => {
            try { await loadChannels(false); } catch { /* direct resolve below */ }
            const nowLive = liveKriraChannel(entry);
            if (nowLive) {
              const built = channelPlayDescriptor(nowLive);
              const opt = built && built.descriptor.streams[built.descriptor.index || 0];
              if (opt) return opt.resolve();
            }
            if (state.loaded.channels) {
              throw new Error('channel no longer listed in Channels');
            }
            return invoke('resolve_channel', {
              channelId: entry.channelId, streamIndex: 0,
            });
          },
        }],
        index: 0, reconnect: true, key: 'ch:' + entry.channelId,
      },
      afterOpen: null,
    };
  }
  const descriptor = iptvPlayDescriptor(
    iptvFavItem(entry), 'live', entry.playlistTitle || 'IPTV', entry.playlistId);
  descriptor.sub = [playlistName, entry.group || entry.playlistTitle]
    .filter(Boolean).join(' · ');
  return { descriptor, afterOpen: null };
}
// A custom entry as a multi-view queue item: same resolve the play
// path uses (live Krira object / source playlist), never a stored URL.
function customMultiViewItem(entry) {
  return {
    title: entry.name || 'Channel',
    sub: customEntrySourceLine(entry),
    resolve: async () => {
      const built = customPlayBuilt(entry, null);
      const opt = built && built.descriptor.streams[built.descriptor.index || 0];
      if (!opt) throw new Error('This channel cannot play right now.');
      return opt.resolve();
    },
  };
}
function customZapContext(playlist, index) {
  return {
    index,
    items: playlist.items.map((entry) => {
      let built = null;
      return {
        title: entry.name,
        makePlay: () => {
          built = customPlayBuilt(entry, playlist.name);
          return built ? built.descriptor : null;
        },
        afterOpen: () => { if (built && built.afterOpen) built.afterOpen(); },
      };
    }),
  };
}
function playCustomEntry(playlist, entry, index) {
  const reason = customEntryUnavailableReason(entry);
  if (reason) { toast(reason); return false; }
  const built = customPlayBuilt(entry, playlist.name);
  if (!built) {
    toast(`${entry.name} has no playable stream right now.`);
    return false;
  }
  playDescriptor(built.descriptor, {
    zap: customZapContext(playlist, index),
    afterOpen: built.afterOpen,
  });
  return true;
}
// After any custom mutation: refresh the IPTV list section + status
// line behind whatever surface made the change (cheap, local only —
// never the preset-restore invoke renderIptvList would fire).
function afterCustomMutation() {
  renderCustomList();
  if (els.iptvStatus) els.iptvStatus.textContent = iptvStatusLine();
}

// --- add-to-playlist picker ---------------------------------------------
// One modal for every surface: the custom playlists (count, Added
// state), plus an inline New playlist row that creates and adds in
// one step. Same floating-card pattern as catch-up.
let plPickerEl = null;
let plPickerBodyEl = null;
let plPickerSubEl = null;
let plPickerEntry = null;
function isCustomPickerOpen() {
  return !!(plPickerEl && !plPickerEl.classList.contains('hidden'));
}
function closeCustomPicker() {
  if (plPickerEl) plPickerEl.classList.add('hidden');
  plPickerEntry = null;
}
function ensureCustomPicker() {
  if (plPickerEl) return plPickerEl;
  const backdrop = document.createElement('div');
  backdrop.className = 'pl-picker-backdrop hidden';
  backdrop.setAttribute('role', 'dialog');
  backdrop.setAttribute('aria-modal', 'true');
  backdrop.setAttribute('aria-label', 'Add to playlist');
  const panel = document.createElement('div');
  panel.className = 'pl-picker';
  const head = document.createElement('div');
  head.className = 'pl-picker-head';
  const title = document.createElement('div');
  title.className = 'pl-picker-title';
  title.textContent = 'Add to playlist';
  const closeBtn = document.createElement('button');
  closeBtn.type = 'button';
  closeBtn.className = 'remind-btn';
  closeBtn.title = 'Close';
  closeBtn.setAttribute('aria-label', 'Close add to playlist');
  closeBtn.innerHTML = CLEAR_ICO_SVG;
  closeBtn.addEventListener('click', closeCustomPicker);
  head.appendChild(title);
  head.appendChild(closeBtn);
  plPickerSubEl = document.createElement('p');
  plPickerSubEl.className = 'pl-picker-sub';
  plPickerBodyEl = document.createElement('div');
  panel.appendChild(head);
  panel.appendChild(plPickerSubEl);
  panel.appendChild(plPickerBodyEl);
  backdrop.appendChild(panel);
  backdrop.addEventListener('click', (e) => {
    if (e.target === backdrop) closeCustomPicker();
  });
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && isCustomPickerOpen()) {
      e.stopPropagation();
      e.preventDefault();
      closeCustomPicker();
    }
  }, true);
  document.body.appendChild(backdrop);
  plPickerEl = backdrop;
  return backdrop;
}
function renderCustomPicker() {
  const entry = plPickerEntry;
  if (!entry || !plPickerBodyEl) return;
  plPickerSubEl.textContent = `${entry.name} · ${customEntrySourceLine(entry)}`;
  plPickerBodyEl.innerHTML = '';
  const frag = document.createDocumentFragment();
  const list = customPlaylists();
  if (!list.length) {
    const note = document.createElement('p');
    note.className = 'pl-picker-sub';
    note.textContent = 'No custom playlists yet. Create your first league list below — '
      + 'for example La Liga, UCL or Premier League.';
    frag.appendChild(note);
  }
  list.forEach((pl) => {
    const added = customPlaylistContains(pl, entry.key);
    const row = document.createElement('button');
    row.type = 'button';
    row.className = 'pl-picker-row';
    row.setAttribute('aria-label', added
      ? `${entry.name} is already in ${pl.name}`
      : `Add ${entry.name} to ${pl.name}`);
    row.innerHTML = `<span class="custom-row-ico" aria-hidden="true">${LIST_SVG}</span>`
      + `<span class="pl-picker-name">${esc(pl.name)}</span>`
      + `<span class="pl-picker-count">${pl.items.length} channel${pl.items.length === 1 ? '' : 's'}</span>`
      + (added
        ? `<span class="pl-picker-added">${CHECK_SVG}Added</span>`
        : `<span class="pl-picker-added">${PLUS_SVG}Add</span>`);
    row.addEventListener('click', () => {
      const res = addChannelToCustomPlaylist(pl.id, entry);
      if (!res.ok) {
        // Duplicate: honest feedback, picker stays open so another
        // league can still be picked.
        toast(res.error);
        return;
      }
      toast(`Added ${entry.name} to ${pl.name}.`);
      closeCustomPicker();
      afterCustomMutation();
    });
    frag.appendChild(row);
  });
  const newRow = document.createElement('div');
  newRow.className = 'pl-picker-new';
  const input = document.createElement('input');
  input.className = 'iptv-input';
  input.type = 'text';
  input.placeholder = 'New playlist, e.g. La Liga';
  input.maxLength = CUSTOM_NAME_MAX;
  input.setAttribute('aria-label', 'New custom playlist name');
  const createBtn = document.createElement('button');
  createBtn.type = 'button';
  createBtn.className = 'btn primary';
  createBtn.textContent = 'Create & add';
  const error = document.createElement('p');
  error.className = 'pl-picker-error hidden';
  const create = () => {
    const made = createCustomPlaylist(input.value);
    if (!made.ok) {
      error.textContent = made.error;
      error.classList.remove('hidden');
      input.focus();
      return;
    }
    const res = addChannelToCustomPlaylist(made.playlist.id, entry);
    toast(res.ok
      ? `Created ${made.playlist.name} and added ${entry.name}.`
      : res.error);
    closeCustomPicker();
    afterCustomMutation();
  };
  createBtn.addEventListener('click', create);
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') { e.preventDefault(); create(); }
  });
  newRow.appendChild(input);
  newRow.appendChild(createBtn);
  frag.appendChild(newRow);
  frag.appendChild(error);
  plPickerBodyEl.appendChild(frag);
}
function openAddToPlaylistPicker(rawEntry) {
  const entry = normalizeCustomEntry(rawEntry);
  if (!entry) { toast('This channel cannot be added to a playlist.'); return; }
  const modal = ensureCustomPicker();
  plPickerEntry = entry;
  renderCustomPicker();
  modal.classList.remove('hidden');
  const first = plPickerBodyEl.querySelector('.pl-picker-row, .pl-picker-new input');
  if (first && first.focus) first.focus();
}

// --- custom playlists on the IPTV page ----------------------------------
function renderCustomList() {
  if (!els.customListBody) return;
  const list = customPlaylists();
  if (els.customEmpty) els.customEmpty.classList.toggle('hidden', list.length > 0);
  // The source-playlist empty state only shows when there is
  // nothing at all — a custom-only user is not told "No playlists".
  if (els.iptvEmpty) {
    els.iptvEmpty.classList.toggle('hidden',
      state.iptv.playlists.length > 0 || list.length > 0);
  }
  els.customListBody.innerHTML = '';
  const frag = document.createDocumentFragment();
  list.forEach((pl) => {
    const row = document.createElement('div');
    row.className = 'iptv-row custom-row';
    row.setAttribute('role', 'button');
    row.tabIndex = 0;
    row.setAttribute('aria-label', `Open custom playlist ${pl.name}`);
    const preview = pl.items.slice(0, 4).map((e) => e.name).join(', ');
    row.innerHTML = `
      <span class="custom-row-ico" aria-hidden="true">${LIST_SVG}</span>
      <span class="iptv-row-main">
        <span class="iptv-row-name">${esc(pl.name)}
          <span class="badge custom-badge">Custom</span>
        </span>
        <span class="iptv-row-sub">${pl.items.length} channel${pl.items.length === 1 ? '' : 's'} · Custom playlist${preview ? ' · ' + esc(preview) : ''}</span>
      </span>
      <button class="btn iptv-row-btn iptv-edit-btn" type="button" data-custom-rename="${esc(pl.id)}">${PENCIL_SVG}Rename</button>
      <button class="btn iptv-row-btn" type="button" data-custom-delete="${esc(pl.id)}">Delete</button>`;
    row.addEventListener('click', (e) => {
      if (e.target.closest('[data-custom-rename], [data-custom-delete]')) return;
      openCustomBrowse(pl.id);
    });
    row.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && !e.target.closest('button, input, label')) {
        openCustomBrowse(pl.id);
      }
    });
    row.querySelector('[data-custom-rename]').addEventListener('click', (e) => {
      e.stopPropagation();
      openCustomForm(pl.id, 'list');
    });
    const delBtn = row.querySelector('[data-custom-delete]');
    delBtn.addEventListener('click', (e) => {
      e.stopPropagation();
      // Two-step delete, same as source playlists.
      if (!delBtn.dataset.armed) {
        delBtn.dataset.armed = '1';
        delBtn.textContent = 'Confirm delete?';
        setTimeout(() => {
          delete delBtn.dataset.armed;
          delBtn.textContent = 'Delete';
        }, 4000);
        return;
      }
      deleteCustomPlaylist(pl.id);
      afterCustomMutation();
      toast(`Deleted custom playlist ${pl.name}.`);
    });
    frag.appendChild(row);
  });
  els.customListBody.appendChild(frag);
}
function openCustomBrowse(id) {
  state.iptv.customId = id;
  const entry = viewEntry('iptv', 'customBrowse');
  entry.ui.customId = id;
  pushNav(entry);
}
// The custom view needs two background facts to judge entries
// honestly: the source playlist list (deleted-source marking) and
// the Krira feed (live objects + no-longer-listed marking). Both
// load behind the snapshot list and re-render it when they land.
function ensureCustomBrowseFacts() {
  const stillHere = () => state.tab === 'iptv' && state.iptv.sub === 'customBrowse';
  if (!state.loaded.iptv) {
    loadIptvPlaylists().then(() => { if (stillHere()) renderCustomBrowse(); });
  }
  if (!state.loaded.channels) {
    loadChannels(false).then(() => { if (stillHere()) renderCustomBrowse(); });
  }
}
function customControlButton(svg, label, disabled, onActivate) {
  const b = document.createElement('span');
  b.className = 'remind-btn' + (disabled ? ' is-disabled' : '');
  b.title = label;
  b.setAttribute('aria-label', label);
  if (disabled) b.setAttribute('aria-disabled', 'true');
  b.innerHTML = svg;
  return nestedButton(b, () => { if (!disabled) onActivate(); });
}
function renderCustomBrowse() {
  if (!els.customBrowseBody) return;
  const pl = findCustomPlaylist(state.iptv.customId);
  const renameBtn = $('btnCustomRename');
  const deleteBtn = $('btnCustomDelete');
  els.customBrowseBody.innerHTML = '';
  if (!pl) {
    els.customBrowseTitle.textContent = 'Custom playlist';
    els.customBrowseStatus.textContent = '';
    if (els.customBrowseEmpty) els.customBrowseEmpty.classList.add('hidden');
    if (renameBtn) renameBtn.classList.add('hidden');
    if (deleteBtn) deleteBtn.classList.add('hidden');
    const note = document.createElement('p');
    note.className = 'muted empty';
    note.textContent = 'This custom playlist was deleted.';
    els.customBrowseBody.appendChild(note);
    return;
  }
  if (renameBtn) renameBtn.classList.remove('hidden');
  if (deleteBtn) {
    deleteBtn.classList.remove('hidden');
    if (!deleteBtn.dataset.armed) deleteBtn.textContent = 'Delete';
  }
  els.customBrowseTitle.textContent = pl.name;
  els.customBrowseStatus.textContent =
    `${pl.items.length} channel${pl.items.length === 1 ? '' : 's'} · Custom playlist`;
  if (els.customBrowseEmpty) {
    els.customBrowseEmpty.classList.toggle('hidden', pl.items.length > 0);
  }
  if (!pl.items.length) return;
  const list = document.createElement('div');
  list.className = 'custom-ch-list';
  const frag = document.createDocumentFragment();
  pl.items.forEach((entry, idx) => {
    const reason = customEntryUnavailableReason(entry);
    const live = entry.source === 'krira' ? liveKriraChannel(entry) : null;
    const feedStreams = live && Array.isArray(live.streams) ? live.streams : null;
    const offline = !!reason || (entry.source === 'krira'
      ? cardOfflineFor('krira', '', entry.channelId, feedStreams)
      : cardOfflineFor('iptv', entry.playlistId, entry.itemId));
    const row = document.createElement('button');
    row.type = 'button';
    row.className = 'custom-ch-row' + (offline ? ' is-offline' : '');
    const letter = esc((entry.name || '?').trim().charAt(0).toUpperCase());
    const logo = entry.logo
      ? `<img class="custom-ch-logo" src="${esc(entry.logo)}" alt="" loading="lazy" decoding="async" onerror="this.outerHTML='<span class=&quot;custom-ch-logo logo-fallback&quot;>${letter}</span>'">`
      : `<span class="custom-ch-logo logo-fallback">${letter}</span>`;
    const badge = reason
      ? '<span class="lat-badge inline offline" title="Source unavailable">Unavailable</span>'
      : (entry.source === 'krira'
        ? latBadgeHtml('krira', '', entry.channelId, { inline: true, feedStreams })
        : latBadgeHtml('iptv', entry.playlistId, entry.itemId, { inline: true }));
    const sub = reason
      ? (customSourceMissing(entry) ? 'Source playlist removed' : 'No longer in Channels')
        + ' · ' + customEntrySourceLine(entry)
      : customEntrySourceLine(entry);
    row.innerHTML = `
      <span class="custom-ch-pos">${idx + 1}</span>
      ${logo}
      <span class="custom-ch-main">
        <span class="custom-ch-name">${esc(entry.name)}</span>
        <span class="custom-ch-sub">${esc(sub)}</span>
      </span>
      ${badge}
      <span class="custom-ch-controls"></span>`;
    const controls = row.querySelector('.custom-ch-controls');
    const rerender = () => {
      const scroll = els.mainScroll ? els.mainScroll.scrollTop : 0;
      renderCustomBrowse();
      afterCustomMutation();
      if (els.mainScroll) els.mainScroll.scrollTop = scroll;
    };
    controls.appendChild(customControlButton(CHEV_UP_SVG,
      `Move ${entry.name} up`, idx === 0, () => {
        if (moveCustomChannel(pl.id, entry.key, -1) >= 0) rerender();
      }));
    controls.appendChild(customControlButton(CHEV_DOWN_SVG,
      `Move ${entry.name} down`, idx === pl.items.length - 1, () => {
        if (moveCustomChannel(pl.id, entry.key, 1) >= 0) rerender();
      }));
    // Design B: playlist / multi-view / favourite / remove live in
    // the row kebab; only reorder (the row's own job) stays visible.
    controls.appendChild(kebabButton(entry.name, () => {
      const favOn = entry.source === 'krira'
        ? state.favourites.has('ch:' + entry.channelId)
        : isIptvFav(entry.playlistId, entry.itemId);
      return [
        { label: 'Add to playlist', icon: LIST_PLUS_SVG,
          onSelect: () => openAddToPlaylistPicker(entry) },
        { label: 'Add to multi-view', icon: MV_SVG,
          onSelect: () => addToMultiView(customMultiViewItem(entry)) },
        { label: favOn ? 'Unfavourite' : 'Favourite', icon: starSvg(favOn, 17),
          onSelect: () => {
            if (entry.source === 'krira') toggleFavourite('ch:' + entry.channelId);
            else toggleIptvFav({
              id: entry.itemId, name: entry.name, group: entry.group,
              logo: entry.logo, hasArchive: entry.hasArchive,
              archiveDays: entry.archiveDays,
            }, entry.playlistId, entry.playlistTitle);
          } },
        { label: `Remove from ${pl.name}`, icon: TRASH_SVG, danger: true,
          onSelect: () => {
            if (removeChannelFromCustomPlaylist(pl.id, entry.key)) {
              toast(`Removed ${entry.name} from ${pl.name}.`);
              rerender();
            }
          } },
      ];
    }));
    row.addEventListener('click', () => playCustomEntry(pl, entry, idx));
    frag.appendChild(row);
  });
  list.appendChild(frag);
  els.customBrowseBody.appendChild(list);
  scheduleLatencyMeasure();
}
// Create / rename form (centred card). returnTo remembers where
// the form was opened from so Save lands back there — creating
// opens the new (empty) playlist, ready for channels to be added.
let customFormReturn = 'list';
let customFormFor = undefined; // id the form DOM was prepared for
function prepareCustomForm(id) {
  customFormFor = id || null;
  state.iptv.customEditing = id || null;
  const pl = id ? findCustomPlaylist(id) : null;
  $('customFormTitle').textContent = pl ? 'Rename custom playlist' : 'New custom playlist';
  $('btnCustomSave').textContent = pl ? 'Save name' : 'Create playlist';
  $('btnCustomCancel').textContent = 'Back';
  $('customName').value = pl ? pl.name : '';
  $('customError').classList.add('hidden');
}
function openCustomForm(id, returnTo) {
  customFormReturn = returnTo || 'list';
  prepareCustomForm(id || null);
  // Push BEFORE showing the form: pushNav captures the place being
  // left (sub-view included), and showing first would overwrite
  // the list entry's sub with customForm, breaking Back.
  const entry = viewEntry('iptv', 'customForm');
  entry.ui.customEditing = id || null;
  pushNav(entry);
  const input = $('customName');
  if (input && input.focus) input.focus();
}
// Replace the current nav place (the form, or a deleted playlist's
// view) with the destination place, so Back never lands on a stale
// form or a deleted playlist. Mirrors iptvFinishForm.
function customReplacePlace(sub, customId) {
  const entry = viewEntry('iptv', sub);
  if (customId != null) {
    state.iptv.customId = customId;
    entry.ui.customId = customId;
  }
  const prev = navStack[navIdx - 1];
  const cur = navStack[navIdx];
  if (prev && prev.kind === 'view' && prev.tab === 'iptv'
      && cur && cur.kind === 'view' && cur.tab === 'iptv'
      && samePlace(prev, entry)) {
    navStack.splice(navIdx, 1);
    navIdx--;
    applyNav(navStack[navIdx], 'back');
  } else if (cur && cur.kind === 'view' && cur.tab === 'iptv') {
    navStack[navIdx] = entry;
    applyNav(entry, 'push');
  } else {
    pushNav(entry);
  }
}
function saveCustomForm() {
  const name = $('customName').value;
  const errorEl = $('customError');
  const editingId = state.iptv.customEditing;
  const res = editingId
    ? renameCustomPlaylist(editingId, name)
    : createCustomPlaylist(name);
  if (!res.ok) {
    errorEl.textContent = res.error;
    errorEl.classList.remove('hidden');
    $('customName').focus();
    return;
  }
  errorEl.classList.add('hidden');
  customFormFor = undefined;
  afterCustomMutation();
  if (editingId) {
    toast(`Renamed to ${res.playlist.name}.`);
    if (customFormReturn === 'customBrowse') {
      customReplacePlace('customBrowse', editingId);
    } else {
      customReplacePlace('list');
    }
  } else {
    toast(`Created custom playlist ${res.playlist.name}.`);
    customReplacePlace('customBrowse', res.playlist.id);
  }
}


// --- channel zapping (8) ----------------------------------------------
// While a Krira Channels list or an IPTV live list is playing, the
// app provides window.__zap = { next(), prev(), goto(n), label() }
// (the player half: ArrowUp = next, ArrowDown = prev, digits =
// channel number). The zap list is the visible rendered list in
// order, so numbering matches what the user saw. Zapping replaces
// the current player entry's descriptor in place — no new history
// entry per zap — and preserves mini mode. Matches, highlights,
// movies, series and catch-up clear __zap (playStreams without a
// zap context), as does closing the player. No wrap-around: at the
// ends next/prev return null and the player says so.
let currentZapCtx = null;
window.__zap = null;

function createZapProvider(ctx, onPlay) {
  const move = (dir) => {
    let i = ctx.index + dir;
    while (i >= 0 && i < ctx.items.length) {
      // Unplayable entries (a Krira channel with no streams) are
      // skipped, never a dead end the user cannot zap past.
      if (onPlay(ctx.items[i], i, ctx)) {
        ctx.index = i;
        return ctx.items[i].title;
      }
      i += dir;
    }
    return null;
  };
  return {
    next: () => move(1),
    prev: () => move(-1),
    goto: (n) => {
      const i = Math.floor(Number(n)) - 1;
      if (!isFinite(i) || i < 0 || i >= ctx.items.length) return null;
      if (i === ctx.index) return ctx.items[i].title; // already there: no reload
      if (!onPlay(ctx.items[i], i, ctx)) return null;
      ctx.index = i;
      return ctx.items[i].title;
    },
    label: () => {
      const item = ctx.items[ctx.index];
      return item ? `${ctx.index + 1} — ${item.title}` : null;
    },
  };
}

function setZapContext(ctx) {
  currentZapCtx = ctx || null;
  window.__zap = ctx ? createZapProvider(ctx, zapPlayItem) : null;
}

function zapPlayItem(item, index, ctx) {
  const descriptor = item.makePlay();
  if (!descriptor) return false;
  descriptor.zap = ctx;
  const wasMini = isMiniOpen();
  const entry = navStack.find((e) => e.kind === 'player');
  if (entry) {
    entry.plays[entry.activeSlot || 0] = descriptor;
    entry.mode = wasMini ? 'mini' : 'full';
  }
  openPlayerEntry(descriptor);
  if (wasMini) enterMiniPlayer(); // P.open exits mini; zap must not
  if (item.afterOpen) item.afterOpen();
  return true;
}

function channelZapContext(channels, index) {
  return {
    index,
    items: channels.map((ch) => {
      let built = null;
      return {
        title: ch.name || 'Channel',
        makePlay: () => {
          built = channelPlayDescriptor(ch);
          return built ? built.descriptor : null;
        },
        afterOpen: () => { if (built && built.afterOpen) built.afterOpen(); },
      };
    }),
  };
}

function iptvZapContext(items, playlistTitle, playlistId, index) {
  return {
    index,
    items: items.map((item) => ({
      title: item.name || 'Channel',
      makePlay: () => iptvPlayDescriptor(item, 'live', playlistTitle, playlistId),
      afterOpen: null,
    })),
  };
}

// --- catch-up (10) ------------------------------------------------------
// Archive channels (hasArchive / archiveDays from the browse view)
// get a history button opening a programme panel: past programmes
// with local times, click plays from the programme start via
// iptv_resolve_catchup, isLive=false (it is a recording, not live).
// The panel is built dynamically (index.html is not W7's to edit)
// with AniStation tokens via the existing CSS variables.
function catchupToMs(v) {
  if (v == null) return NaN;
  if (typeof v === 'number') {
    if (!isFinite(v) || v <= 0) return NaN;
    return v > 1e12 ? v : v * 1000; // ms vs unix seconds (W4 sends seconds)
  }
  const n = Number(v);
  if (isFinite(n) && n > 0) return n > 1e12 ? n : n * 1000;
  return Date.parse(v);
}
function normalizeCatchupPrograms(list, nowMs) {
  const now = nowMs == null ? Date.now() : nowMs;
  return (Array.isArray(list) ? list : [])
    .map((p) => {
      const startMs = catchupToMs(p.startUtc != null ? p.startUtc
        : p.start_utc != null ? p.start_utc
        : p.start_timestamp != null ? p.start_timestamp : p.start);
      const endMs = catchupToMs(p.endUtc != null ? p.endUtc
        : p.end_utc != null ? p.end_utc
        : p.end_timestamp != null ? p.end_timestamp : p.end);
      const durationMins = isFinite(endMs) && endMs > startMs
        ? Math.max(1, Math.round((endMs - startMs) / 60000)) : 60;
      return {
        title: p.title || 'Programme',
        description: p.description || '',
        startMs,
        endMs: isFinite(endMs) && endMs > startMs ? endMs : startMs + durationMins * 60000,
        durationMins,
      };
    })
    .filter((p) => isFinite(p.startMs) && p.startMs <= now)
    .sort((a, b) => b.startMs - a.startMs)
    .slice(0, 200);
}

function playCatchupProgram(item, playlistId, prog) {
  const when = new Date(prog.startMs).toLocaleString([], {
    weekday: 'short', day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit',
  });
  playStreams(item.name || 'Channel', `Catch-up · ${prog.title} · ${when}`, false,
    [{
      label: 'Catch-up',
      resolve: () => invoke('iptv_resolve_catchup', {
        playlistId,
        streamId: String(item.id),
        startUtc: Math.floor(prog.startMs / 1000),
        durationMins: prog.durationMins,
      }),
    }], 0,
    { key: `catchup:${playlistId}:${item.id}:${Math.floor(prog.startMs / 1000)}` });
}

let catchupEl = null;
let catchupBodyEl = null;
let catchupTitleEl = null;
let catchupSeq = 0;
function isCatchupOpen() {
  return !!(catchupEl && !catchupEl.classList.contains('hidden'));
}
function closeCatchup() {
  catchupSeq++;
  if (catchupEl) catchupEl.classList.add('hidden');
}
function ensureCatchupModal() {
  if (catchupEl) return catchupEl;
  const backdrop = document.createElement('div');
  backdrop.className = 'hidden';
  backdrop.setAttribute('role', 'dialog');
  backdrop.setAttribute('aria-modal', 'true');
  backdrop.setAttribute('aria-label', 'Catch-up programmes');
  backdrop.style.cssText = 'position:fixed;inset:0;z-index:120;background:rgba(0,0,0,.55);'
    + 'display:flex;align-items:center;justify-content:center;padding:20px;';
  const panel = document.createElement('div');
  panel.style.cssText = 'width:min(92vw,560px);max-height:82vh;overflow:auto;'
    + 'background:var(--card);color:var(--text);border:1px solid var(--line);'
    + 'border-radius:16px;padding:18px;box-shadow:0 18px 50px var(--shadow);';
  const head = document.createElement('div');
  head.style.cssText = 'display:flex;align-items:flex-start;justify-content:space-between;gap:12px;margin-bottom:12px;';
  catchupTitleEl = document.createElement('div');
  catchupTitleEl.style.cssText = 'font-size:17px;font-weight:800;line-height:1.3;';
  const closeBtn = document.createElement('button');
  closeBtn.type = 'button';
  closeBtn.className = 'remind-btn';
  closeBtn.title = 'Close catch-up';
  closeBtn.setAttribute('aria-label', 'Close catch-up');
  closeBtn.innerHTML = CLEAR_ICO_SVG;
  closeBtn.addEventListener('click', closeCatchup);
  head.appendChild(catchupTitleEl);
  head.appendChild(closeBtn);
  catchupBodyEl = document.createElement('div');
  panel.appendChild(head);
  panel.appendChild(catchupBodyEl);
  backdrop.appendChild(panel);
  backdrop.addEventListener('click', (e) => { if (e.target === backdrop) closeCatchup(); });
  // Escape closes the panel first (capture, so a mini player behind
  // it does not also close).
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && isCatchupOpen()) {
      e.stopPropagation();
      e.preventDefault();
      closeCatchup();
    }
  }, true);
  document.body.appendChild(backdrop);
  catchupEl = backdrop;
  return backdrop;
}

async function openCatchup(item, playlistId, playlistTitle) {
  const modal = ensureCatchupModal();
  const seq = ++catchupSeq;
  const days = archiveDaysOf(item);
  catchupTitleEl.textContent = `${item.name || 'Channel'} — Catch-up${days ? ` (${days} day${days === 1 ? '' : 's'})` : ''}`;
  modal.classList.remove('hidden');
  const note = (text) => {
    catchupBodyEl.innerHTML = '';
    const p = document.createElement('p');
    p.className = 'muted';
    p.style.cssText = 'margin:8px 2px;font-size:14px;';
    p.textContent = text;
    catchupBodyEl.appendChild(p);
    return p;
  };
  note('Loading programmes…');
  try {
    const res = await invoke('iptv_catchup_programs', {
      playlistId, streamId: String(item.id),
    });
    if (seq !== catchupSeq) return; // closed / reopened meanwhile
    const progs = normalizeCatchupPrograms(res);
    if (!progs.length) {
      note('No catch-up programmes available for this channel.');
      return;
    }
    catchupBodyEl.innerHTML = '';
    const frag = document.createDocumentFragment();
    progs.forEach((prog) => {
      const row = document.createElement('button');
      row.type = 'button';
      row.style.cssText = 'display:block;width:100%;text-align:left;background:var(--card2);'
        + 'color:var(--text);border:1px solid var(--line);border-radius:12px;'
        + 'padding:11px 14px;margin-bottom:8px;cursor:pointer;font-family:inherit;';
      const start = new Date(prog.startMs);
      const end = new Date(prog.endMs);
      const day = start.toLocaleDateString([], { weekday: 'short', day: 'numeric', month: 'short' });
      const span = `${start.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })} – ${end.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}`;
      row.innerHTML = `<span style="display:block;font-weight:700;font-size:14.5px;">${esc(prog.title)}</span>`
        + `<span style="display:block;color:var(--muted);font-size:12.5px;margin-top:2px;">${esc(day)} · ${esc(span)}</span>`
        + (prog.description
          ? `<span style="display:block;color:var(--muted);font-size:12.5px;margin-top:4px;">${esc(prog.description)}</span>` : '');
      row.addEventListener('click', () => {
        closeCatchup();
        playCatchupProgram(item, playlistId, prog);
      });
      frag.appendChild(row);
    });
    catchupBodyEl.appendChild(frag);
  } catch (e) {
    if (seq !== catchupSeq) return;
    note('Could not load catch-up programmes: ' + errText(e));
    const retry = document.createElement('button');
    retry.type = 'button';
    retry.className = 'btn primary';
    retry.textContent = 'Retry';
    retry.addEventListener('click', () => openCatchup(item, playlistId, playlistTitle));
    catchupBodyEl.appendChild(retry);
  }
}


// --- highlight downloads (4) -------------------------------------------
// Cards show Download / Downloading N% / Cached. Cached state is
// checked per visible highlight in a small concurrent batch and
// remembered in JS, so rendering never blocks on it; progress comes
// from the "highlight:progress" Tauri event when the bridge offers
// it. Playback needs no change here: resolve_highlight prefers the
// cached file on the Rust side.
const hlCacheState = new Map(); // id -> 'cached' | 'downloading' | 'none'
const hlProgress = new Map(); // id -> percent | null (indeterminate)
const hlCheckQueue = [];
let hlCheckRunning = 0;

function hlProgressPct(done, total) {
  const d = Number(done);
  const t = Number(total);
  if (!isFinite(d) || !isFinite(t) || t <= 0) return null;
  return Math.max(0, Math.min(100, Math.round((d / t) * 100)));
}
function hlDlPaint(el, id) {
  const st = hlCacheState.get(id) || 'none';
  const pct = hlProgress.get(id);
  el.classList.toggle('on', st === 'cached');
  el.setAttribute('aria-pressed', String(st === 'cached'));
  if (st === 'cached') {
    el.innerHTML = CHECK_SVG + 'Cached';
    el.title = 'Downloaded — playback uses the cached copy';
  } else if (st === 'downloading') {
    el.innerHTML = DOWNLOAD_SVG + (pct == null ? 'Downloading…' : `Downloading ${pct}%`);
    el.title = 'Downloading highlight';
  } else {
    el.innerHTML = DOWNLOAD_SVG + 'Download';
    el.title = 'Download for offline playback';
  }
}
function paintHlButtons(id) {
  document.querySelectorAll('[data-hl-dl]').forEach((el) => {
    if (el.dataset.hlDl === String(id)) hlDlPaint(el, String(id));
  });
}
function hlDownloadButton(h) {
  const id = String(h.id);
  const b = document.createElement('span');
  b.className = 'follow-chip';
  b.dataset.hlDl = id;
  b.setAttribute('aria-label', 'Download highlight');
  hlDlPaint(b, id);
  return nestedButton(b, () => { downloadHighlight(h); });
}
function pumpHlChecks() {
  while (hlCheckRunning < 6 && hlCheckQueue.length) {
    const id = hlCheckQueue.shift();
    if (hlCacheState.has(id)) continue;
    hlCheckRunning++;
    invoke('highlight_cached', { highlightId: id })
      .then((cached) => {
        if (!hlCacheState.has(id)) hlCacheState.set(id, cached ? 'cached' : 'none');
      })
      .catch(() => {
        // Unknown (old backend / transient): show Download; the
        // download attempt itself surfaces any real error.
        if (!hlCacheState.has(id)) hlCacheState.set(id, 'none');
      })
      .finally(() => {
        hlCheckRunning--;
        paintHlButtons(id);
        pumpHlChecks();
      });
  }
}
function scheduleHlCacheChecks(ids) {
  (ids || []).forEach((id) => {
    const key = String(id);
    if (key && !hlCacheState.has(key) && !hlCheckQueue.includes(key)) hlCheckQueue.push(key);
  });
  pumpHlChecks();
}
async function downloadHighlight(h) {
  const id = h && h.id != null ? String(h.id) : '';
  if (!id) { toast('This highlight has no downloadable video.'); return false; }
  const st = hlCacheState.get(id);
  if (st === 'cached' || st === 'downloading') return st === 'cached';
  hlCacheState.set(id, 'downloading');
  hlProgress.set(id, null);
  paintHlButtons(id);
  try {
    await invoke('download_highlight', { highlightId: id });
    hlCacheState.set(id, 'cached');
    hlProgress.set(id, 100);
    paintHlButtons(id);
    toast('Highlight downloaded — playback will use the cached copy.');
    return true;
  } catch (e) {
    hlCacheState.set(id, 'none');
    hlProgress.delete(id);
    paintHlButtons(id);
    toast('Download failed: ' + errText(e));
    return false;
  }
}
// Progress events (defensive: the bridge/event API may be absent in
// mock mode, and the payload may arrive wrapped or bare).
try {
  const listen = window.__TAURI__ && window.__TAURI__.event && window.__TAURI__.event.listen;
  if (typeof listen === 'function') {
    const p = listen('highlight:progress', (e) => {
      const payload = (e && e.payload) || e || {};
      if (payload.id == null) return;
      const id = String(payload.id);
      if (hlCacheState.get(id) !== 'cached') hlCacheState.set(id, 'downloading');
      hlProgress.set(id, hlProgressPct(payload.done, payload.total));
      paintHlButtons(id);
    });
    if (p && typeof p.catch === 'function') p.catch(() => {});
  }
} catch { /* no event bridge — download still completes via invoke */ }

// Multi-view queue button (SVG grid, never emoji): event rows,
// channel cards and IPTV rows hand MultiView.add the same resolve
// closure play would use, with { queue: true } — queueing must NOT
// open the overlay on the first tap (that covered the list and made
// multi-tile unreachable). The floating "Multi-view (N)" pill opens
// the queued set; inside multi-view, "Add more" returns here with
// the tiles kept. A false return means the 4-stream cap, which
// multiview.js already toasted — do not toast over it.
const MV_SVG = '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="3" y="13.5" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="13.5" width="7.5" height="7.5" rx="1.5"/></svg>';
function addToMultiView(item) {
  if (!window.MultiView || typeof window.MultiView.add !== 'function') {
    toast('Multi-view is not available yet.');
    return;
  }
  try {
    const r = window.MultiView.add(item, { queue: true });
    if (r !== false) {
      const n = typeof window.MultiView.pendingCount === 'function'
        ? window.MultiView.pendingCount() : null;
      toast(n
        ? `Queued for multi-view (${n}) — tap the Multi-view pill to open it.`
        : 'Queued for multi-view — tap the Multi-view pill to open it.');
    }
  } catch (e) {
    toast('Could not add to multi-view: ' + (e && e.message ? e.message : e));
  }
}
function mvButton(title, makeItem) {
  const b = document.createElement('span');
  b.className = 'mv-add remind-btn';
  b.setAttribute('role', 'button');
  b.tabIndex = 0;
  b.title = 'Add to multi-view queue';
  b.setAttribute('aria-label', 'Add to multi-view queue: ' + (title || 'stream'));
  b.innerHTML = MV_SVG;
  const go = (e) => { e.stopPropagation(); e.preventDefault(); addToMultiView(makeItem()); };
  b.addEventListener('click', go);
  b.addEventListener('keydown', (e) => { if (e.key === 'Enter' || e.key === ' ') go(e); });
  return b;
}

// --- Design B kebab menu -------------------------------------------------
// One shared popover for every channel card / row: the card face
// carries only logo, name, sub-line, Play pill and the latency badge;
// playlist / multi-view / favourite / catch-up live in this menu
// (AniStation-style floating card on the theme tokens, SVG icons).
// Closes on outside pointer-down, Escape, any scroll, and resize.
// Keyboard: Enter/Space/ArrowDown on the kebab opens and focuses the
// first item; ArrowUp/Down, Home/End and Tab move inside the menu;
// Enter/Space activates; Escape closes and refocuses the kebab.
const KEBAB_SVG = '<svg viewBox="0 0 24 24" width="18" height="18" fill="currentColor" aria-hidden="true">'
  + '<circle cx="12" cy="5" r="1.9"/><circle cx="12" cy="12" r="1.9"/><circle cx="12" cy="19" r="1.9"/></svg>';
let cardMenuEl = null;
let cardMenuAnchor = null;
let cardMenuItemEls = [];
function isCardMenuOpen() {
  return !!(cardMenuEl && !cardMenuEl.classList.contains('hidden'));
}
function closeCardMenu(returnFocus) {
  if (!isCardMenuOpen()) return;
  const anchor = cardMenuAnchor;
  cardMenuEl.classList.add('hidden');
  cardMenuAnchor = null;
  cardMenuItemEls = [];
  if (anchor) {
    anchor.setAttribute('aria-expanded', 'false');
    if (returnFocus && anchor.focus) anchor.focus();
  }
}
function ensureCardMenu() {
  if (cardMenuEl) return cardMenuEl;
  const menu = document.createElement('div');
  menu.className = 'card-menu hidden';
  menu.setAttribute('role', 'menu');
  menu.addEventListener('keydown', (e) => {
    const items = cardMenuItemEls;
    if (!items.length) return;
    const at = items.indexOf(document.activeElement);
    const focusAt = (i) => { e.preventDefault(); items[(i + items.length) % items.length].focus(); };
    if (e.key === 'ArrowDown') focusAt(at + 1);
    else if (e.key === 'ArrowUp') focusAt(at - 1);
    else if (e.key === 'Home') focusAt(0);
    else if (e.key === 'End') focusAt(items.length - 1);
    else if (e.key === 'Tab') focusAt(at + (e.shiftKey ? -1 : 1));
  });
  document.body.appendChild(menu);
  cardMenuEl = menu;
  document.addEventListener('pointerdown', (e) => {
    if (!isCardMenuOpen()) return;
    const t = e.target;
    if (t && t.closest && (t.closest('.card-menu') || t === cardMenuAnchor
        || (cardMenuAnchor && cardMenuAnchor.contains && cardMenuAnchor.contains(t)))) return;
    closeCardMenu(false);
  }, true);
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && isCardMenuOpen()) {
      e.stopPropagation();
      e.preventDefault();
      closeCardMenu(true);
    }
  }, true);
  // Scrolling the list (or any scroller) dismisses the menu — it is
  // anchored to a card that is moving away. Passive: never blocks.
  document.addEventListener('scroll', () => closeCardMenu(false),
    { capture: true, passive: true });
  window.addEventListener('resize', () => closeCardMenu(false));
  return menu;
}
function openCardMenu(anchor, label, items) {
  const menu = ensureCardMenu();
  if (cardMenuAnchor && cardMenuAnchor !== anchor) {
    cardMenuAnchor.setAttribute('aria-expanded', 'false');
  }
  cardMenuAnchor = anchor;
  anchor.setAttribute('aria-expanded', 'true');
  menu.setAttribute('aria-label', 'Actions for ' + (label || 'channel'));
  menu.innerHTML = '';
  cardMenuItemEls = items.map((item) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'card-menu-item' + (item.danger ? ' danger' : '');
    b.setAttribute('role', 'menuitem');
    b.tabIndex = -1;
    b.innerHTML = `<span class="card-menu-ico" aria-hidden="true">${item.icon || ''}</span>`
      + `<span class="card-menu-label">${esc(item.label)}</span>`;
    b.addEventListener('click', (e) => {
      e.stopPropagation();
      closeCardMenu(false);
      item.onSelect();
    });
    menu.appendChild(b);
    return b;
  });
  // Measure off-screen, then place: right-aligned under the kebab,
  // flipping above near the viewport bottom, clamped to the edges.
  menu.classList.remove('hidden');
  menu.style.visibility = 'hidden';
  const r = anchor.getBoundingClientRect();
  const mw = menu.offsetWidth || 232;
  const mh = menu.offsetHeight || items.length * 42 + 12;
  const vw = window.innerWidth || 1280;
  const vh = window.innerHeight || 800;
  let left = Math.min(r.right - mw, vw - mw - 8);
  left = Math.max(8, left);
  let top = r.bottom + 6;
  if (top + mh > vh - 8 && r.top - mh - 6 >= 8) top = r.top - mh - 6;
  menu.style.left = left + 'px';
  menu.style.top = Math.max(8, top) + 'px';
  menu.style.visibility = '';
  if (cardMenuItemEls.length) cardMenuItemEls[0].focus();
}
// The kebab control itself (nested-button pattern inside card/row
// <button>s). itemsFn is called at open time so stateful labels
// (Favourite/Unfavourite) are always current.
function kebabButton(label, itemsFn) {
  const b = document.createElement('span');
  b.className = 'card-kebab';
  b.title = 'More actions';
  b.setAttribute('aria-label', 'More actions for ' + (label || 'channel'));
  b.setAttribute('aria-haspopup', 'menu');
  b.setAttribute('aria-expanded', 'false');
  b.innerHTML = KEBAB_SVG;
  const toggle = () => {
    if (isCardMenuOpen() && cardMenuAnchor === b) closeCardMenu(true);
    else openCardMenu(b, label, itemsFn());
  };
  b.addEventListener('click', (e) => {
    e.stopPropagation();
    e.preventDefault();
    toggle();
  });
  b.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' || e.key === ' ' || e.key === 'ArrowDown') {
      e.stopPropagation();
      e.preventDefault();
      if (!(isCardMenuOpen() && cardMenuAnchor === b)) openCardMenu(b, label, itemsFn());
    }
  });
  b.tabIndex = 0;
  b.setAttribute('role', 'button');
  return b;
}

function showSkeletons(el, n, cls) {
  el.innerHTML = Array.from({ length: n }, () => `<div class="skel ${cls || ''}"></div>`).join('');
  el.classList.remove('hidden');
}

// --- cached page return -------------------------------------------------
// A tab that already has content never shows a skeleton again: the
// cached DOM stays on screen and the refetch happens behind it,
// swapping content in place (no enter animation, scroll kept).
// Skeletons are for the first-ever load only, when there is nothing
// cached to show. Render-skip keys capture every input a list
// renders from; switchTab re-renders only when the key moved.
const renderedKey = { home: null, channels: null, highlights: null, scores: null };
const visitedTabs = new Set(['home']);
const tabScroll = {}; // last scroll offset per tab (plain tab clicks)
const loadInFlight = {};

function homeRenderKey() {
  return [state.dataVersion.home, state.statusFilter, state.sportFilter,
    state.homeQuery, state.favOnly, state.favVersion,
    [...state.expandedGroups].join(','), followedTeams.join(','),
    Object.keys(state.heroScores).map((k) => k + ':' + state.heroScores[k].length).join(','),
  ].join('|');
}
function channelsRenderKey() {
  return [state.dataVersion.channels, state.channelQuery,
    state.channelCategory, state.favOnly, state.favVersion].join('|');
}
function highlightsRenderKey() {
  return [state.dataVersion.highlights, state.hlQuery, state.hlShown].join('|');
}
function scoresRenderKey() {
  return [state.dataVersion.scores, state.scoreSport].join('|');
}
// Re-render without the staggered group/card enter effect, keeping
// the scroll offset the user is looking at.
let quietRendering = false;
function renderQuiet(container, render) {
  const scroll = els.mainScroll ? els.mainScroll.scrollTop : 0;
  container.classList.add('no-anim');
  quietRendering = true;
  try { render(); } finally { quietRendering = false; }
  if (els.mainScroll && els.mainScroll.scrollTop !== scroll) {
    els.mainScroll.scrollTop = scroll;
  }
  // no-anim stays on: removing it would re-apply (and replay) the
  // group enter animation on the swapped-in nodes. The next normal
  // render removes it before building fresh nodes (see below).
}
// Normal renders animate; quiet (background-refresh) renders don't.
function clearNoAnim(container) {
  if (!quietRendering) container.classList.remove('no-anim');
}

// --- tabs + view history: back / forward -----------------------------------
// Entries are places, not just tabs:
//   { kind:'view', tab, sub, scroll, ui }   sub = IPTV sub-view
//                                           (list/m3u/xtream/browse)
//   { kind:'player', plays:[descriptor], activeSlot, mode }
//                                           descriptor = playStreams args
//                                           + key (stream identity);
//                                           mode = full | mini | closed
// Leaving a place captures its scroll + filter/search snapshot into
// its entry (captureCurrent), so Back/Forward restore exactly where
// the user was — IPTV sub-view, playlist, kind, query, open group,
// page search, chips and scroll included. Filters/search replace the
// current entry (debounced), they never push. Only places push: a
// tab, an IPTV sub-view, the player. Consecutive identical places
// collapse; the stack caps at 50.
//
// Player semantics keep the simple flows intact: the player's own
// back / titlebar Back / mouse-back from the full player CLOSE it
// (Forward re-opens at the captured server index). Navigating
// Forward from the player to a view browsed in mini mode re-enters
// mini instead of killing the stream, Back to the player entry
// exits mini with no reload, and restoring the mini player moves
// the pointer onto the player entry without truncating Forward.

function playerApi() { return window.VertexPlayer || null; }
function isFullOpen() {
  const P = playerApi();
  return !!(P && P.isPlayerOpen && P.isPlayerOpen());
}
function isMiniOpen() {
  const P = playerApi();
  if (!P) return false;
  if (typeof P.isMini === 'function') return !!P.isMini();
  return !!P.mini;
}
function enterMiniPlayer() {
  const P = playerApi();
  if (!P) return;
  if (typeof P.enterMini === 'function') P.enterMini();
  else if (typeof P._enterMini === 'function') P._enterMini();
}
function exitMiniPlayer() {
  const P = playerApi();
  if (!P) return;
  blurActiveForPlayer(); // mini-restore button focus would eat Space
  if (typeof P.exitMini === 'function') P.exitMini();
  else if (typeof P._exitMini === 'function') P._exitMini();
}
function playerKeyNow() {
  const P = playerApi();
  if (!P || (!isFullOpen() && !isMiniOpen())) return null;
  return (P.ctx && P.ctx.key) || null;
}

function iptvSubNow() { return state.iptv.sub || 'list'; }

function snapshotUi(tab) {
  switch (tab) {
    case 'home':
      return {
        statusFilter: state.statusFilter, sportFilter: state.sportFilter,
        favOnly: state.favOnly, query: state.homeQuery,
        expandedGroups: [...state.expandedGroups],
      };
    case 'channels':
      return { category: state.channelCategory, query: state.channelQuery, favOnly: state.favOnly };
    case 'highlights':
      return { query: state.hlQuery };
    case 'scores':
      return { sport: state.scoreSport };
    case 'soccer':
      return { filter: state.soccer.filter, query: state.soccer.query };
    case 'iptv':
      return {
        kind: state.iptv.kind, query: state.iptv.query,
        openGroup: state.iptv.openGroup, openSeries: state.iptv.openSeries,
        editing: state.iptv.editing,
        customId: state.iptv.customId,
        customEditing: state.iptv.customEditing,
        playlistId: state.iptv.browse ? state.iptv.browse.playlist.id : null,
      };
    default:
      return {};
  }
}

function syncFavBtn() {
  els.favFilter.classList.toggle('active', state.favOnly);
  els.favFilter.setAttribute('aria-pressed', String(state.favOnly));
}

function restoreUi(tab, ui) {
  if (!ui) return;
  if (tab === 'home') {
    if (ui.statusFilter) {
      state.statusFilter = ui.statusFilter;
      document.querySelectorAll('.side-match').forEach((x) =>
        x.classList.toggle('active', x.dataset.status === ui.statusFilter));
    }
    if (ui.sportFilter) state.sportFilter = ui.sportFilter;
    state.favOnly = !!ui.favOnly;
    syncFavBtn();
    state.homeQuery = ui.query || '';
    setPageSearchValue(els.homeSearch, els.homeSearchClear, state.homeQuery);
    state.expandedGroups = new Set(ui.expandedGroups || []);
    buildSportChips();
  } else if (tab === 'channels') {
    if (ui.category) state.channelCategory = ui.category;
    state.channelQuery = ui.query || '';
    setPageSearchValue(els.channelSearch, els.channelSearchClear, state.channelQuery);
    state.favOnly = !!ui.favOnly;
    syncFavBtn();
    buildChannelChips();
  } else if (tab === 'highlights') {
    state.hlQuery = ui.query || '';
    state.hlShown = 400;
    setPageSearchValue(els.hlSearch, els.hlSearchClear, state.hlQuery);
  } else if (tab === 'scores') {
    if (ui.sport) {
      state.scoreSport = ui.sport;
      els.scoreSeg.querySelectorAll('.seg-btn').forEach((x) =>
        x.classList.toggle('active', x.dataset.sport === ui.sport));
    }
  } else if (tab === 'soccer') {
    if (ui.filter) state.soccer.filter = ui.filter;
    state.soccer.query = ui.query || '';
    setPageSearchValue(els.soccerSearch, els.soccerSearchClear, state.soccer.query);
    syncSoccerSeg();
  } else if (tab === 'iptv') {
    if (ui.kind) state.iptv.kind = ui.kind;
    state.iptv.query = ui.query || '';
    setPageSearchValue(els.iptvSearch, els.iptvSearchClear, state.iptv.query);
    state.iptv.openGroup = ui.openGroup || null;
    state.iptv.openSeries = ui.openSeries || null;
    state.iptv.editing = ui.editing || null;
    state.iptv.customId = ui.customId || null;
    state.iptv.customEditing = ui.customEditing || null;
  }
}

function viewEntry(tab, sub) {
  return {
    kind: 'view', tab,
    sub: tab === 'iptv' ? (sub || iptvSubNow()) : null,
    scroll: 0, ui: snapshotUi(tab),
  };
}
function playerEntry(play) {
  return { kind: 'player', plays: [play], activeSlot: 0, mode: 'full' };
}
function activePlay(entry) {
  return entry && entry.plays ? entry.plays[entry.activeSlot || 0] : null;
}

const navStack = [{ kind: 'view', tab: 'home', sub: null, scroll: 0, ui: null }];
let navIdx = 0;
let navSeq = 0;
let suppressOnClose = false;

function syncNavButtons() {
  if (els.btnBack) els.btnBack.disabled = navIdx <= 0;
  if (els.btnForward) els.btnForward.disabled = navIdx >= navStack.length - 1;
}

// Capture-on-leave: scroll + ui into the entry being left. The
// player entry captures the live server index + mode, so Forward
// re-opens the server the user actually ended on, not the first.
function captureEntry(entry) {
  if (!entry) return;
  if (entry.kind === 'view') {
    if (entry.tab !== state.tab) return;
    entry.scroll = els.mainScroll ? els.mainScroll.scrollTop || 0 : 0;
    entry.ui = snapshotUi(entry.tab);
    if (entry.tab === 'iptv') entry.sub = iptvSubNow();
  } else if (entry.kind === 'player') {
    const play = activePlay(entry);
    const P = playerApi();
    // ctx survives close, so the final server index is capturable
    // from onPlayerClosed too, not only while still open.
    if (play && P && P.ctx && P.ctx.key === play.key) {
      if (P.ctx.streamIndex != null) play.index = P.ctx.streamIndex;
      if (isMiniOpen()) entry.mode = 'mini';
      else if (isFullOpen()) entry.mode = 'full';
    }
  }
}
function captureCurrent() {
  captureEntry(navStack[navIdx]);
  // Sidebar filters can change while the full player is current; the
  // view underneath should still capture them for the step back.
  const cur = navStack[navIdx];
  if (cur && cur.kind === 'player') {
    const below = navStack[navIdx - 1];
    if (below && below.kind === 'view' && below.tab === state.tab) {
      below.ui = snapshotUi(below.tab);
      if (below.tab === 'iptv') below.sub = iptvSubNow();
    }
  }
}
// Filters/search replace the current entry (debounced), never push.
const scheduleNavReplace = debounce(() => captureCurrent(), 250);

function restoreScroll(entry, seq) {
  const apply = () => {
    if (seq !== navSeq) return;
    if (els.mainScroll) els.mainScroll.scrollTop = entry.scroll || 0;
  };
  if (typeof requestAnimationFrame === 'function') requestAnimationFrame(apply);
  else setTimeout(apply, 0);
  // Async list loads (events/browse) can land after the first frame
  // and grow the page under the restored offset; one late retry
  // while this navigation is still current.
  setTimeout(apply, 350);
}

function switchTab(tab, navEntry, seq) {
  if (state.tab !== tab && els.mainScroll) {
    tabScroll[state.tab] = els.mainScroll.scrollTop || 0;
  }
  state.tab = tab;
  els.sideTabs.forEach((b) => b.classList.toggle('active', b.dataset.tab === tab));
  // The sidebar MATCHES section filters home events only, so it hides
  // on the other tabs; the Favourites item stays everywhere.
  const homeOnly = tab === 'home';
  if (els.sideMatches) els.sideMatches.classList.toggle('hidden', !homeOnly);
  Object.entries(VIEWS).forEach(([key, id]) => {
    const sec = $(id);
    sec.classList.toggle('hidden', key !== tab);
    if (key === tab) {
      // Enter animation on a tab's first visit only — replaying it
      // on every cached return made page switches feel slow.
      sec.classList.remove('view-enter');
      if (!visitedTabs.has(tab)) {
        visitedTabs.add(tab);
        void sec.offsetWidth; // restart the enter animation
        sec.classList.add('view-enter');
      }
    }
  });
  if (navEntry && navEntry.ui) restoreUi(tab, navEntry.ui);
  if (tab === 'channels' && !state.loaded.channels) loadChannels(false);
  if (tab === 'highlights' && !state.loaded.highlights) loadHighlights(false);
  if (tab === 'scores') loadScores(false);
  // Soccer: the native match list is the default surface;
  // Website mode (secondary toggle) shows the in-app site webview
  // (leaving hides + suspends it, no ghost audio); the separate
  // player window, when used, keeps playing across tabs.
  if (tab === 'soccer') {
    showSoccerSite();
    // Cached rows paint instantly; a list older than a minute
    // refetches behind them (Rust TTL cache absorbs tab-hopping).
    if (state.loaded.soccer) renderSoccer();
    if (!state.loaded.soccer || Date.now() - state.soccer.fetchedAt * 1000 > 60000) {
      loadSoccer(false);
    }
    startSoccerTimers();
  } else {
    stopSoccerTimers();
    hideSoccerSite();
    // Leaving the tab cancels a finding-stream capture: its
    // visible panel webview must not paint over another tab,
    // and a hidden helper is what failed in v0.4.13.
    if (state.soccer.watchingMode === 'resolving') closeSoccerWatch();
  }
  if (tab === 'iptv') {
    // No longer forced to the playlist list: the entry (or the last
    // sub-view, for a plain tab click) decides where IPTV opens.
    const sub = navEntry ? (navEntry.sub || 'list') : iptvSubNow();
    state.iptv.sub = sub;
    showIptvSub(sub);
    if (sub === 'list') {
      // Custom playlists are local: paint them instantly, the
      // source list fills in behind them.
      renderCustomList();
      if (!state.loaded.iptv) loadIptvPlaylists();
      else renderIptvList();
    } else if (sub === 'browse') {
      ensureIptvBrowse(navEntry, seq);
    } else if (sub === 'customBrowse') {
      renderCustomBrowse();
      ensureCustomBrowseFacts();
    } else if (sub === 'customForm') {
      // Back/forward into the form: re-prepare only when it now
      // edits a different playlist than the DOM was built for, so
      // a typed name survives the round trip.
      if (customFormFor !== (state.iptv.customEditing || null)) {
        prepareCustomForm(state.iptv.customEditing || null);
      }
    }
    // Source forms: the DOM was prepared when the form was opened
    // and persists across back/forward; nothing to reload.
  }
  // Live list: refetch on entering the Live tab when the last fetch is
  // over a minute old, so newly live matches and newly added servers
  // appear without waiting out the 1-hour disk cache.
  if (tab === 'home') {
    // Cached rows are already in the DOM: show them instantly and
    // refresh behind them when stale. Only a changed render key
    // (filter/search/favourites moved while away) re-renders.
    if (renderedKey.home !== homeRenderKey()) renderEvents();
    if (!state.loaded.home || Date.now() - state.eventsFetchedAt > 60000) loadEvents(true);
  }
  if (tab === 'channels' && state.loaded.channels
      && renderedKey.channels !== channelsRenderKey()) renderChannels();
  if (tab === 'highlights' && state.loaded.highlights
      && renderedKey.highlights !== highlightsRenderKey()) renderHighlights();
  if (tab === 'settings') {
    loadProxySettings();
    loadHighlightCacheInfo();
  }
  // Cached DOM is already laid out, so the remembered offset can
  // apply in this same frame (restoreScroll's rAF retry still
  // covers async first loads that grow the page afterwards).
  if (navEntry && els.mainScroll) els.mainScroll.scrollTop = navEntry.scroll || 0;
  scheduleLatencyMeasure();
}

// The card/row button that opened the player keeps keyboard focus,
// and the player's Space handler deliberately leaves Space to a
// focused button — so Space after opening re-triggered the card
// instead of pausing. Blur whatever has focus when the full player
// takes over (never a text field the user is typing in — those are
// not how the player opens, but guard anyway); Space then toggles
// pause as expected.
function blurActiveForPlayer() {
  const ae = document.activeElement;
  if (!ae || ae === document.body || typeof ae.blur !== 'function') return;
  const tag = (ae.tagName || '').toUpperCase();
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || ae.isContentEditable) return;
  ae.blur();
}

function openPlayerEntry(play) {
  const P = playerApi();
  if (!P) { toast('Player is not available.'); return; }
  blurActiveForPlayer();
  // Zap provider follows the descriptor: set BEFORE P.open so the
  // player's media-key registration sees next/previous track.
  setZapContext(play.zap || null);
  if (P.setQualityPref) P.setQualityPref(state.qualityPref, state.forceLow);
  applyBufferPref();
  P.open({
    title: play.title, sub: play.sub, isLive: play.isLive,
    streams: play.streams, streamIndex: play.index || 0,
    reconnect: !!play.reconnect, key: play.key,
  });
}

// Drop the (single) player entry wherever it sits — opening a new
// stream supersedes the old one, so Back never re-opens it. (A player
// close is different: onPlayerClosed steps back but keeps the entry
// for Forward — see below.)
function removePlayerEntry() {
  const at = navStack.findIndex((e) => e.kind === 'player');
  if (at < 0) return;
  navStack.splice(at, 1);
  if (at <= navIdx) navIdx--;
  if (navIdx < 0) navIdx = 0;
  syncNavButtons();
}

function samePlace(a, b) {
  if (!a || !b || a.kind !== b.kind) return false;
  if (a.kind === 'player') {
    const pa = activePlay(a);
    const pb = activePlay(b);
    return !!(pa && pb && pa.key === pb.key);
  }
  if (a.tab !== b.tab) return false;
  if (a.tab !== 'iptv') return true;
  if ((a.sub || 'list') !== (b.sub || 'list')) return false;
  const ua = a.ui || {};
  const ub = b.ui || {};
  if (a.sub === 'browse') return ua.playlistId === ub.playlistId;
  if (a.sub === 'customBrowse') return (ua.customId || null) === (ub.customId || null);
  if (a.sub === 'customForm') return (ua.customEditing || null) === (ub.customEditing || null);
  if (a.sub === 'm3u' || a.sub === 'xtream') return (ua.editing || null) === (ub.editing || null);
  return true;
}

function applyNav(entry, via) {
  if (!entry) return;
  const seq = ++navSeq;
  if (entry.kind === 'player') {
    const play = activePlay(entry);
    entry.mode = 'full';
    if (play && playerKeyNow() === play.key && (isFullOpen() || isMiniOpen())) {
      // Same stream already playing: mini restore is just exiting
      // mini — never a reload.
      if (isMiniOpen()) exitMiniPlayer();
    } else if (play) {
      openPlayerEntry(play);
    }
    syncNavButtons();
    return;
  }
  if (isFullOpen()) {
    const pe = navStack.find((e) => e.kind === 'player');
    if (via === 'forward') {
      // Forward from the player into a mini-browsed view: keep the
      // stream playing in the corner.
      enterMiniPlayer();
      if (pe) pe.mode = 'mini';
    } else {
      // Back / tab click from the full player closes it (existing
      // flow); suppression stops onClose stepping a second time.
      suppressOnClose = true;
      try { playerApi().close(); } finally { suppressOnClose = false; }
      if (pe) pe.mode = 'closed';
    }
  }
  switchTab(entry.tab, entry, seq);
  syncNavButtons();
  restoreScroll(entry, seq);
}

function pushNav(entry) {
  captureCurrent();
  const cur = navStack[navIdx];
  if (cur && samePlace(cur, entry)) {
    // Collapse consecutive identical places. Re-playing the stream
    // that is already mini restores it (pointer moves, Forward kept).
    if (entry.kind === 'player') { restorePlayerEntry(); return cur; }
    cur.ui = entry.ui;
    cur.sub = entry.sub;
    applyNav(cur, 'push');
    return cur;
  }
  if (entry.kind === 'player') removePlayerEntry();
  navStack.length = navIdx + 1;
  entry._fresh = true;
  navStack.push(entry);
  navIdx = navStack.length - 1;
  while (navStack.length > 50) { navStack.shift(); navIdx--; }
  applyNav(entry, 'push');
  return entry;
}

function goTab(tab) {
  const cur = navStack[navIdx];
  if (cur && cur.kind === 'view' && cur.tab === tab) {
    // Clicking IPTV while inside a sub-view goes to the playlist
    // list (a place); clicking the active tab otherwise re-renders
    // in place — no duplicate history entry, scroll kept.
    if (tab === 'iptv' && cur.sub && cur.sub !== 'list') {
      pushNav(viewEntry('iptv', 'list'));
      return;
    }
    captureCurrent();
    switchTab(tab);
    syncNavButtons();
    return;
  }
  const entry = viewEntry(tab, tab === 'iptv' ? iptvSubNow() : null);
  entry.scroll = tabScroll[tab] || 0;
  pushNav(entry);
}

function goBack() {
  if (navIdx <= 0) {
    if (isFullOpen()) playerApi().close();
    return;
  }
  captureCurrent();
  navIdx--;
  applyNav(navStack[navIdx], 'back');
}

function goForward() {
  if (navIdx >= navStack.length - 1) return;
  captureCurrent();
  navIdx++;
  applyNav(navStack[navIdx], 'forward');
}

// Mini restore (the mini bar button, or re-playing the same stream):
// move the pointer onto the player entry WITHOUT truncating the
// forward entries browsed in mini mode.
function restorePlayerEntry() {
  const at = navStack.findIndex((e) => e.kind === 'player');
  if (at < 0) return false;
  if (at !== navIdx) {
    captureCurrent();
    navIdx = at;
  }
  navStack[at].mode = 'full';
  if (isMiniOpen()) exitMiniPlayer();
  syncNavButtons();
  return true;
}

// The player's own close paths (its back button, mini close, stop
// key) are a Back step. If the player entry is CURRENT, step back
// AND apply the view below (sub/scroll/ui restore — the pointer-only
// step was the desync), keeping the entry for Forward. If it is NOT
// current (mini closed while browsing), the entry is stale: remove
// it so Back never re-opens a dead player.
// (applyNav's own close is suppressed — see suppressOnClose.)
function onPlayerClosed() {
  setZapContext(null); // no player, no channel list to zap
  // Direct Soccer playback closed from the player itself: the
  // now-playing bar must not claim it is still playing. (The
  // fallback path sets mode 'window' before closing, so it is
  // untouched here.)
  if (state.soccer.watchingMode === 'direct' && soccerDirectKey
      && playerKeyNow() === soccerDirectKey) {
    state.soccer.watching = null;
    state.soccer.watchingMode = null;
    soccerDirectKey = null;
    syncSoccerPlayerBar();
    if (state.loaded.soccer) renderSoccer();
  }
  if (suppressOnClose) return;
  const at = navStack.findIndex((e) => e.kind === 'player');
  if (at < 0) return;
  captureEntry(navStack[at]); // final server index, for Forward
  navStack[at].mode = 'closed';
  if (at === navIdx) {
    if (navIdx > 0) {
      navIdx--;
      applyNav(navStack[navIdx], 'close');
    } else {
      navStack.splice(at, 1);
      const home = viewEntry('home');
      navStack.push(home);
      navIdx = navStack.length - 1;
      applyNav(home, 'close');
    }
  } else {
    navStack.splice(at, 1);
    if (at < navIdx) navIdx--;
    syncNavButtons();
  }
}
if (window.VertexPlayer) window.VertexPlayer.onClose = onPlayerClosed;

// Transient layers eat the first Back: search dropdown, player
// settings sheet, multi-view. Only then does history move.
function closeTransientLayer() {
  if (isCardMenuOpen()) {
    closeCardMenu(false);
    return true;
  }
  if (isCustomPickerOpen()) {
    closeCustomPicker();
    return true;
  }
  if (isCatchupOpen()) {
    closeCatchup();
    return true;
  }
  if (els.globalSearchResults && !els.globalSearchResults.classList.contains('hidden')) {
    gsClose();
    return true;
  }
  const P = playerApi();
  if (P && P.menuOpen && typeof P.closeMenu === 'function') {
    P.closeMenu();
    return true;
  }
  if (window.MultiView && typeof window.MultiView.isOpen === 'function' && window.MultiView.isOpen()) {
    window.MultiView.close();
    return true;
  }
  return false;
}
function navBackAction() { if (!closeTransientLayer()) goBack(); }
function navForwardAction() { if (!closeTransientLayer()) goForward(); }

// Test / integrator hook: the live stack + drivers (tests/nav.test.js).
window.VertexNav = {
  stack: () => navStack,
  index: () => navIdx,
  goTab, goBack, goForward, pushNav, applyNav, onPlayerClosed,
  restorePlayerEntry, captureCurrent, state,
};

// Test / integrator hook for the W7 features (tests/app.features.test.js).
window.VertexFeatures = {
  iptvFavs: () => iptvFavs,
  followedTeams: () => followedTeams,
  reminders: () => reminders,
  lastReminderFired: () => lastReminderFired,
  zapContext: () => currentZapCtx,
  hlCacheState,
  isFollowedTeam, eventFollowed, pinFollowedEvents, toggleFollowTeam,
  eventKickoffMs, reminderOn, syncAutoReminders, reminderAction,
  checkReminders, toggleReminder,
  iptvFavKey, isIptvFav, iptvFavList, toggleIptvFav, iptvFavItem,
  customPlaylists, findCustomPlaylist, createCustomPlaylist,
  renameCustomPlaylist, deleteCustomPlaylist, customNameError,
  normalizeCustomEntry, normalizeCustomPlaylists,
  customEntryForKrira, customEntryForIptv, customPlaylistContains,
  customPlaylistsContaining, addChannelToCustomPlaylist,
  removeChannelFromCustomPlaylist, moveCustomChannel,
  reorderCustomChannel, refreshCustomSnapshot, customSourceMissing,
  customEntryUnavailableReason, customPlayBuilt, customZapContext,
  playCustomEntry, openAddToPlaylistPicker, closeCustomPicker,
  isCustomPickerOpen, renderCustomList, renderCustomBrowse,
  openCustomBrowse, openCustomForm, saveCustomForm, iptvStatusLine,
  hasArchive, archiveDaysOf, normalizeCatchupPrograms,
  openCatchup, closeCatchup, isCatchupOpen, playCatchupProgram,
  createZapProvider, setZapContext, channelZapContext, iptvZapContext,
  channelPlayDescriptor, iptvPlayDescriptor, openChannelStreams, playIptvItem,
  hlProgressPct, scheduleHlCacheChecks, downloadHighlight,
  filteredEvents, gsLocalGroups,
  addToMultiView, renderChannels, filteredChannels, channelStatusText,
  renderIptvBrowse, iptvChannelCard, kebabButton, openCardMenu,
  closeCardMenu, isCardMenuOpen, toggleFavourite,
  blurActiveForPlayer,
  normalizeHealth, aggregateHealth, healthChipState, cardOfflineFor,
  healthEntryFor, latEntryStale, noteStreamHealth, ingestLatResult,
  measureLatency, latencyProbeOrder, latBadgeHtml, sortOptionsByLatency, pickPlayableIndex,
  channelOptions, buildEventOptions, raceStreams,
};

// --- home: live events ------------------------------------------------------

function buildSportChips() {
  const sports = [...new Set(
    [...state.events.live, ...state.events.upcoming, ...state.events.ended]
      .map((e) => (e.sport && e.sport.name) || 'Other'),
  )].sort();
  els.sportChips.innerHTML = '';
  const mk = (value, label) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'chip' + (state.sportFilter === value ? ' active' : '');
    b.textContent = label;
    b.onclick = () => { state.sportFilter = value; buildSportChips(); renderEvents(); scheduleNavReplace(); };
    return b;
  };
  els.sportChips.appendChild(mk('all', 'All sports'));
  sports.forEach((s) => els.sportChips.appendChild(mk(s, s)));
}

// Sidebar MATCHES rows are the Live / Upcoming / Ended filter (the
// v0.2.0 status pills moved here in v0.3.1). Same filter, same
// render — only the control moved.
function setStatusFilter(status) {
  state.statusFilter = status;
  document.querySelectorAll('.side-match').forEach((x) => x.classList.toggle('active', x.dataset.status === status));
  renderEvents();
  scheduleNavReplace();
}

// Sidebar count badges show the live feed totals, not the filtered
// view — the numbers in the crop (21 / 593 / 38) are feed counts.
function updateMatchCounts() {
  if (els.countLive) els.countLive.textContent = state.events.live.length;
  if (els.countUpcoming) els.countUpcoming.textContent = state.events.upcoming.length;
  if (els.countEnded) els.countEnded.textContent = state.events.ended.length;
}

function filteredEvents() {
  const list = state.events[state.statusFilter] || [];
  const q = state.homeQuery.trim().toLowerCase();
  // Followed teams' matches pin first (stable partition, within the
  // current status list) before tournament grouping in renderEvents.
  return pinFollowedEvents(list.filter((ev) => {
    if (state.favOnly && !state.favourites.has('ev:' + ev.id)) return false;
    if (state.sportFilter !== 'all' && ((ev.sport && ev.sport.name) || 'Other') !== state.sportFilter) return false;
    if (q) {
      const hay = [
        ev.team1 && ev.team1.name, ev.team2 && ev.team2.name,
        ev.tournament && ev.tournament.name, ev.sport && ev.sport.name,
      ].filter(Boolean).join(' ').toLowerCase();
      if (!hay.includes(q)) return false;
    }
    return true;
  }));
}

// --- row scores (v0.3.1 mini-cards) --------------------------------------
// The events feed carries no scores, so each row's big score comes
// from the Scores feed, joined on team names. Exact-name index per
// sport (O(1) per row, so a 600-row Upcoming list stays cheap); live
// rows fall back to the fuzzy join, since a live score is the one
// users watch.
function buildScoreIndex(list) {
  const idx = new Map();
  (list || []).forEach((m) => {
    const f = scoreFields(m);
    const a = normName(f.t1);
    const b = normName(f.t2);
    if (!a || !b) return;
    idx.set(a + '|' + b, m);
    idx.set(b + '|' + a, m);
  });
  return idx;
}

function rowScoreFor(ev) {
  const sport = heroScoreSport(ev);
  const list = state.heroScores[sport];
  if (!list) return null;
  const idx = state.rowScoreIndex[sport];
  let m = null;
  if (idx) {
    const a = normName(ev.team1 && ev.team1.name);
    const b = normName(ev.team2 && ev.team2.name);
    m = (a && b) ? (idx.get(a + '|' + b) || null) : null;
  }
  // Live rows get the fuzzy join too — the exact index misses when
  // the feeds spell a team differently ("Man City" vs
  // "Manchester City"). Upcoming/ended lists are big, so they stay
  // exact-only; their rows show kickoff / FT without a score.
  if (!m && (ev.status || '').toLowerCase() === 'live') m = findScoreMatch(ev, list);
  if (!m) return null;
  const f = scoreFields(m);
  const elapsed = m.status && typeof m.status === 'object' ? m.status.elapsed : null;
  const clockMatch = String(f.status || '').match(/(\d+)'/);
  const clock = elapsed != null ? elapsed + "'" : (clockMatch ? clockMatch[0] : '');
  return { s1: f.s1, s2: f.s2, scoreText: f.scoreText, clock };
}

// Prefetch the Scores feed for every sport once the events land, so
// row scores fill in without blocking the first render. Best-effort:
// a sport that fails just leaves its rows unscored.
async function ensureRowScores() {
  let fetched = false;
  await Promise.all(['football', 'cricket', 'other'].map(async (sport) => {
    if (state.heroScores[sport]) return;
    fetched = true;
    try {
      const list = asArray(await invoke('get_scores', { sport }));
      state.heroScores[sport] = list;
      state.rowScoreIndex[sport] = buildScoreIndex(list);
    } catch { state.heroScores[sport] = []; }
  }));
  // Quiet: scores landing seconds after first paint must swap in
  // place, not replay the group enter animation (first-open flicker).
  if (fetched && state.tab === 'home' && state.loaded.home) renderQuiet(els.eventList, renderEvents);
}

function fmtKickoffTime(ev) {
  const ts = ev.start_timestamp ? ev.start_timestamp * 1000
    : ev.start_time_utc ? Date.parse(ev.start_time_utc) : NaN;
  if (!isFinite(ts)) return '—';
  return new Date(ts).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
}

// --- stream availability ---------------------------------------------------
// The backend flags every stream with has_token / token_source; a
// missing flag (mock data only) counts as available so the demo still
// plays. A tokenless stream is listed, greyed out and never resolved.
function streamAvailable(s) {
  return !s || s.has_token !== false;
}

function streamAvailability(streams) {
  const list = Array.isArray(streams) ? streams : [];
  const available = list.filter(streamAvailable).length;
  return { total: list.length, available };
}

function streamsLabel(streams) {
  const { total, available } = streamAvailability(streams);
  if (!total) return 'No streams listed';
  if (available === total) return total + ' stream' + (total === 1 ? '' : 's');
  return `${total} stream${total === 1 ? '' : 's'} (${available} available)`;
}
// Compact card sub-line variant: the long "(0 available)" form
// squeezed the category out of the Design B sub-line entirely.
function cardStreamsLabel(streams) {
  const { total, available } = streamAvailability(streams);
  if (!total) return 'No streams';
  if (available === total) return total + ' stream' + (total === 1 ? '' : 's');
  return `${available}/${total} streams`;
}

// Degraded-feed banner: shown when the live list has streams but none
// of them carries a token anywhere the app can fetch — the feed is
// degraded upstream and no client-side retry will fix it. (v0.3.1: the
// dynamic-keys note is gone — that limitation is no longer announced,
// some servers just stay unplayable silently.)
function updateFeedBanner() {
  const liveStreams = state.events.live.flatMap((ev) => (Array.isArray(ev.streams) ? ev.streams : []));
  const { total, available } = streamAvailability(liveStreams);
  const notes = [];
  if (state.events.live.length > 0 && total > 0 && available === 0) {
    notes.push('Feed degraded: the live matches list ' + total + ' server' + (total === 1 ? '' : 's') + ' but none has a playable stream URL right now. This is an upstream feed problem — try again later.');
  }
  if (!notes.length) {
    els.feedBanner.classList.add('hidden');
    els.feedBanner.textContent = '';
    return;
  }
  els.feedBanner.textContent = notes.join(' ');
  els.feedBanner.classList.remove('hidden');
}

// The Scores-feed join (findScoreMatch + heroScoreSport) is shared
// by the row scores above — the rows are the only consumer now that
// the hero is gone (v0.3.1). A miss leaves the row unscored — never a
// guessed number.
function findScoreMatch(ev, list) {
  const a = normName(ev.team1 && ev.team1.name);
  const b = normName(ev.team2 && ev.team2.name);
  if (!a || !b) return null;
  const hit = (list || []).find((m) => {
    const f = scoreFields(m);
    const x = normName(f.t1);
    const y = normName(f.t2);
    if ((x === a && y === b) || (x === b && y === a)) return true;
    if (a.length >= 4 && b.length >= 4 && x.length >= 4 && y.length >= 4) {
      return ((x.includes(a) || a.includes(x)) && (y.includes(b) || b.includes(y)))
        || ((x.includes(b) || b.includes(x)) && (y.includes(a) || a.includes(y)));
    }
    return false;
  });
  return hit || null;
}

function heroScoreSport(ev) {
  const s = ((ev.sport && ev.sport.name) || '').toLowerCase();
  if (s.includes('cricket')) return 'cricket';
  if (s.includes('football') || s.includes('soccer')) return 'football';
  return 'other';
}

// Mini-card rows (v0.3.1, from the user's LIVE NOW rail; v0.3.1: a
// 2-per-row grid inside each league group): every match in every
// list — Live, Upcoming, Ended, every league group — is the same
// card: crest circles + two team names stacked on the left, a BIG
// score on the right, clock • streams underneath the score. Live
// shows the score (or dashes when the Scores feed has no join);
// upcoming shows the kickoff time instead of a score; ended shows
// the final score (or FT).
const GROUP_CAP = 5;

function renderEvents() {
  clearNoAnim(els.eventList);
  const list = filteredEvents();
  els.homeEmpty.classList.toggle('hidden', list.length > 0 || !state.loaded.home);
  els.homeEmpty.textContent = state.homeQuery.trim()
    ? `No matches match “${state.homeQuery.trim()}”.`
    : 'No matches here — try another status or sport.';
  els.eventList.innerHTML = '';
  updateMatchCounts();
  // v0.3.1: no hero — every match renders as a grid card below.
  const rows = list;
  // Group by tournament, keeping the feed's order inside each group.
  const groups = new Map();
  rows.forEach((ev) => {
    const name = (ev.tournament && ev.tournament.name) || 'Other';
    if (!groups.has(name)) groups.set(name, { logo: ev.tournament && ev.tournament.logo, items: [] });
    groups.get(name).items.push(ev);
  });
  const frag = document.createDocumentFragment();
  groups.forEach((g, name) => {
    const gh = document.createElement('div');
    gh.className = 'tournament-group';
    const logo = g.logo
      ? `<img class="t-logo" src="${esc(g.logo)}" alt="" loading="lazy" decoding="async" onerror="this.remove()">`
      : '';
    gh.innerHTML = `<div class="t-head">${logo}<span class="t-name">${esc(name)}</span><span class="t-count">${g.items.length} match${g.items.length === 1 ? '' : 'es'}</span></div>`;
    const rowsEl = document.createElement('div');
    rowsEl.className = 'event-rows';
    const expanded = state.expandedGroups.has(name);
    const shown = expanded ? g.items : g.items.slice(0, GROUP_CAP);
    shown.forEach((ev) => {
      const row = document.createElement('button');
      row.type = 'button';
      const streams = Array.isArray(ev.streams) ? ev.streams : [];
      // Every listed server tokenless: feed-known offline, muted
      // with an Offline chip (the player picker marks the servers
      // themselves the same way). A match with any token-bearing
      // server is never muted on probe evidence alone — servers
      // are only proven in the race/picker.
      const matchOffline = streams.length > 0 && !streams.some(streamAvailable);
      row.className = 'event-row' + (matchOffline ? ' is-offline' : '');
      const fav = state.favourites.has('ev:' + ev.id);
      const status = (ev.status || '').toLowerCase();
      const isLive = status === 'live' || state.statusFilter === 'live';
      const isEnded = status === 'ended' || status === 'finished' || status === 'ft';
      const rs = rowScoreFor(ev);
      // Meta is built from parts and joined, so a missing clock never
      // leaves a doubled separator ("LIVE • • 1 stream").
      const sep = '<span class="mc-sep">•</span>';
      let big = '';
      let meta = '';
      if (isLive) {
        big = (rs && /^-?\d+$/.test((rs.s1 || '').trim()) && /^-?\d+$/.test((rs.s2 || '').trim()))
          ? `${esc(rs.s1)} – ${esc(rs.s2)}`
          : (rs && rs.scoreText ? esc(rs.scoreText) : '– –');
        const parts = ['<span class="mc-live"><span class="live-dot"></span>LIVE</span>'];
        if (rs && rs.clock) parts.push(`<span>${esc(rs.clock)}</span>`);
        parts.push(`<span>${esc(streamsLabel(streams))}</span>`);
        if (matchOffline) parts.push('<span class="lat-badge inline offline">Offline</span>');
        meta = parts.join(sep);
      } else if (isEnded) {
        big = (rs && /^-?\d+$/.test((rs.s1 || '').trim()) && /^-?\d+$/.test((rs.s2 || '').trim()))
          ? `${esc(rs.s1)} – ${esc(rs.s2)}`
          : (rs && rs.scoreText ? esc(rs.scoreText) : 'FT');
        meta = ['<span>FT</span>', `<span>${esc(streamsLabel(streams))}</span>`,
          ...(matchOffline ? ['<span class="lat-badge inline offline">Offline</span>'] : [])].join(sep);
      } else {
        big = esc(fmtKickoffTime(ev));
        meta = [`<span>${esc(fmtTime(ev))}</span>`, `<span>${esc(streamsLabel(streams))}</span>`,
          ...(matchOffline ? ['<span class="lat-badge inline offline">Offline</span>'] : [])].join(sep);
      }
      // Nameless events (snooker, darts) show tournament + sport
      // instead of two blank team names — the feed has nothing else.
      const t1name = (ev.team1 && ev.team1.name) || '';
      const t2name = (ev.team2 && ev.team2.name) || '';
      const nameless = !t1name && !t2name;
      const line1 = nameless ? ((ev.tournament && ev.tournament.name) || 'Live event') : t1name;
      const line2 = nameless ? ((ev.sport && ev.sport.name) || '') : t2name;
      row.innerHTML = `
        <span class="mc-crests">${teamLogo(ev.team1, 'mc-crest')}${teamLogo(ev.team2, 'mc-crest')}</span>
        <span class="mc-teams">
          <span class="mc-team" data-team-slot="1"></span>
          ${line2 ? '<span class="mc-team" data-team-slot="2"></span>' : ''}
        </span>
        <span class="mc-right">
          <span class="mc-score">${big}</span>
          <span class="mc-meta">${meta}<span class="mc-remind"></span><span class="mc-mv"></span></span>
        </span>
        <span class="star ${fav ? 'fav' : ''}" data-star="ev:${esc(ev.id)}" title="Favourite">${starSvg(fav)}</span>`;
      // Team names are follow chips (tap to follow/unfollow; the
      // filled pill is the followed indicator). Nameless events
      // (tournament + sport lines) stay plain text.
      const slot1 = row.querySelector('[data-team-slot="1"]');
      if (slot1) {
        if (nameless) slot1.innerHTML = `<span class="team-name">${esc(line1)}</span>`;
        else slot1.appendChild(followChip(line1));
      }
      const slot2 = row.querySelector('[data-team-slot="2"]');
      if (slot2 && line2) {
        if (nameless) slot2.innerHTML = `<span class="team-name">${esc(line2)}</span>`;
        else slot2.appendChild(followChip(line2));
      }
      // Reminder bell on upcoming rows with a future kickoff.
      const remindSlot = row.querySelector('.mc-remind');
      const kickoffMs = eventKickoffMs(ev);
      if (remindSlot && !isLive && !isEnded && isFinite(kickoffMs) && kickoffMs > Date.now()) {
        remindSlot.appendChild(bellButton(ev));
      }
      row.querySelector('[data-star]').addEventListener('click', (e) => {
        e.stopPropagation();
        toggleFavourite('ev:' + ev.id);
      });
      const mvSlot = row.querySelector('.mc-mv');
      if (mvSlot) mvSlot.appendChild(mvButton(line1, () => eventMultiViewItem(ev)));
      row.addEventListener('click', () => playEventFastest(ev));
      row.addEventListener('pointerenter', () => prefetchEvent(ev));
      rowsEl.appendChild(row);
    });
    gh.appendChild(rowsEl);
    // A2 "View all": groups longer than the cap show the rest on
    // demand instead of rendering hundreds of rows up front.
    if (g.items.length > GROUP_CAP) {
      const va = document.createElement('button');
      va.type = 'button';
      va.className = 't-viewall';
      va.textContent = expanded ? 'Show less' : `View all (${g.items.length}) ›`;
      va.addEventListener('click', () => {
        if (state.expandedGroups.has(name)) state.expandedGroups.delete(name);
        else state.expandedGroups.add(name);
        renderEvents();
        scheduleNavReplace();
      });
      gh.appendChild(va);
    }
    frag.appendChild(gh);
  });
  els.eventList.appendChild(frag);
  renderedKey.home = homeRenderKey();
}

async function loadEvents(force) {
  if (loadInFlight.home) return loadInFlight.home;
  // Cached content on screen: refresh behind it — no skeleton, no
  // status flash. Skeleton only when there is nothing to show yet.
  const cached = state.events.live.length + state.events.upcoming.length
    + state.events.ended.length > 0;
  if (!cached) {
    showSkeletons(els.homeLoading, 6, 'skel-row');
    els.homeStatus.textContent = 'Loading live events…';
  }
  els.homeError.classList.add('hidden');
  const run = (async () => {
  try {
    const res = await invoke('get_live_events', { force: !!force });
    state.events = {
      live: asArray(res.live),
      upcoming: asArray(res.upcoming),
      ended: asArray(res.ended),
    };
    state.serverTime = res.server_time_utc || null;
    state.mirrorServerTime = res.mirror_server_time_utc || null;
    state.eventsFetchedAt = Date.now();
    state.loaded.home = true;
    state.dataVersion.home++;
    els.homeLoading.classList.add('hidden');
    buildSportChips();
    syncAutoReminders(); // followed teams' upcoming matches + refresh
    // Always quiet: the first-open render must not replay the
    // staggered group enter animation on top of the skeleton swap
    // (that two-step was the first-open flicker). Filter/search
    // re-renders after load still animate via renderEvents().
    renderQuiet(els.eventList, renderEvents);
    checkReminders();
    updateFeedBanner();
    const n = state.events.live.length + state.events.upcoming.length + state.events.ended.length;
    els.homeStatus.textContent =
      `${state.events.live.length} live · ${state.events.upcoming.length} upcoming · ${state.events.ended.length} ended` +
      (state.mirrorServerTime ? ` · token feed ${state.mirrorServerTime}` : ' · token feed unavailable') +
      (MOCK ? ' · demo data (no desktop shell)' : '');
    // Row scores fill in once the Scores feed answers; the first
    // render already happened above, this re-renders with scores.
    ensureRowScores();
  } catch (e) {
    els.homeLoading.classList.add('hidden');
    if (cached) {
      // Keep the cached list; a failed background refresh is a
      // toast, not an error page replacing good content.
      toast('Could not refresh live events — showing the last loaded list.');
      return;
    }
    els.homeError.innerHTML = `Could not load live events: ${esc(e && e.message ? e.message : e)}<br><button class="btn primary" id="btnRetryEvents" type="button">Retry</button>`;
    els.homeError.classList.remove('hidden');
    $('btnRetryEvents').onclick = () => loadEvents(true);
    els.homeStatus.textContent = 'Live events failed to load — check your connection and retry.';
  }
  })();
  loadInFlight.home = run;
  try { await run; } finally { if (loadInFlight.home === run) loadInFlight.home = null; }
}

// --- stream picker + playback -----------------------------------------------

// --- fastest-play race -----------------------------------------------------
// Rank is measured LATENCY (resolve + manifest first-byte), never feed
// order. The race runs the first 3 available servers concurrently with
// a 5 s cap: the first to yield a manifest wins and plays immediately,
// the rest keep running in the background so their latencies still land
// for the picker and for failover order. A server with no measurement
// yet shows no latency value — never a fake number.
const RACE_CAP_MS = 5000;
const RACE_SERVERS = 3;

function buildEventOptions(ev) {
  const streams = Array.isArray(ev.streams) ? ev.streams : [];
  return streams.map((s, i) => ({
    label: s.title || ('Stream ' + (i + 1)),
    sub: s.stream_type || '',
    available: streamAvailable(s),
    // Tokenless is feed-known offline; anything else starts
    // unknown until the race (or the player) proves it either way.
    health: streamAvailable(s) ? 'unknown' : 'offline',
    latencyMs: null,
    fastest: false,
    failReason: null,
    _resolved: null,
    resolve: () => invoke('resolve_stream', { eventId: ev.id, streamId: s.id }),
  }));
}

// Measured first (fastest first), then available-but-unmeasured,
// then known-offline, then tokenless/unavailable last. Feed order
// only breaks ties between unmeasured servers. Offline servers
// stay listed and selectable (a probe can be stale) — they just
// never outrank a server that might work.
function optionHealthRank(o) {
  if (!o || o.available === false) return 3;
  if (o.health === 'offline') return 2;
  return o.latencyMs != null ? 0 : 1;
}
function sortOptionsByLatency(options) {
  options.sort((a, b) => {
    const ra = optionHealthRank(a);
    const rb = optionHealthRank(b);
    if (ra !== rb) return ra - rb;
    if (a.latencyMs == null || b.latencyMs == null) return 0;
    return a.latencyMs - b.latencyMs;
  });
  return options;
}

function markFastest(options) {
  let best = null;
  options.forEach((o) => {
    o.fastest = false;
    if (o.available !== false && o.health !== 'offline' && o.latencyMs != null
        && (!best || o.latencyMs < best.latencyMs)) best = o;
  });
  if (best) best.fastest = true;
}

// First server worth auto-playing: available and not known
// offline; failing that, any available server (an offline verdict
// can be stale — trying beats giving up); failing that, the first
// listed server (least-bad, the player handles the failure).
// -1 only when nothing is listed at all.
function pickPlayableIndex(options) {
  if (!options.length) return -1;
  let i = options.findIndex((o) => o.available !== false && o.health !== 'offline');
  if (i >= 0) return i;
  i = options.findIndex((o) => o.available !== false);
  return i >= 0 ? i : 0;
}

async function raceStreams(options) {
  // Race the first available servers, known-offline ones only when
  // nothing better is listed (they may have recovered, so an
  // all-offline list still races rather than giving up).
  const pool = options.filter((o) => o.available !== false);
  const racers = pool.filter((o) => o.health !== 'offline')
    .concat(pool.filter((o) => o.health === 'offline'))
    .slice(0, RACE_SERVERS);
  let winner = null;
  let settleWinner = null;
  const winnerP = new Promise((r) => { settleWinner = r; });
  const attempts = racers.map(async (opt) => {
    const start = performance.now();
    try {
      const resolved = await opt.resolve();
      const url = resolved && (resolved.proxy_url || resolved.url);
      if (!url) throw new Error('no stream URL');
      // Manifest first-byte through the loopback proxy (CORS *):
      // headers arriving proves the manifest, the body is cancelled
      // so nothing is downloaded twice.
      const ctrl = new AbortController();
      const timer = setTimeout(() => ctrl.abort(), RACE_CAP_MS);
      try {
        const resp = await fetch(url, { signal: ctrl.signal });
        if (resp.body && resp.body.cancel) { try { resp.body.cancel(); } catch (_) { /* ignore */ } }
        if (!resp.ok) throw new Error('manifest HTTP ' + resp.status);
      } finally { clearTimeout(timer); }
      opt._resolved = resolved;
      opt.health = 'online';
      if (opt._healthKey) {
        noteStreamHealth(opt._healthKey.channelId, opt._healthKey.index,
          opt._healthKey.total, 'online', null);
      }
      opt.latencyMs = Math.round(performance.now() - start);
      if (!winner) { winner = opt; settleWinner(opt); }
      return opt;
    } catch (e) {
      opt.failReason = shortFailReason(e);
      // A hard block (403/404 on the manifest) means this server is
      // known-dead for this match: it sorts last and is never picked
      // as the best while an alternative exists. It is NOT deleted —
      // when it is the only server, playOptions still tries it in the
      // player (the probe is a plain fetch, not the player's own
      // resolve). A timeout or other transient failure keeps the
      // server listed, sorted last — it may still play when tried
      // directly.
      if (/blocked \(403\)|not found \(404\)/.test(opt.failReason)) {
        opt.available = false;
        opt.health = 'offline';
        if (opt._healthKey) {
          noteStreamHealth(opt._healthKey.channelId, opt._healthKey.index,
            opt._healthKey.total, 'offline', null);
        }
      }
      // An inconclusive race failure (timeout, resolve hiccup)
      // keeps the prior health verdict — it proves nothing either
      // way.
      opt.latencyMs = null;
      return null;
    }
  });
  const done = Promise.allSettled(attempts).then(() => {
    sortOptionsByLatency(options);
    markFastest(options);
    return options;
  });
  const won = await Promise.race([
    winnerP,
    new Promise((r) => setTimeout(() => r(null), RACE_CAP_MS)),
  ]);
  return { winner: won, done };
}

// Background pre-resolve: hovering (or focusing) a match row starts the
// race early so a click usually only needs init + first segment. Cached
// per event for 60 s; a stale entry re-races on the next hover.
const prefetchCache = {};
function prefetchEvent(ev) {
  if (!ev || !ev.id) return null;
  const hit = prefetchCache[ev.id];
  if (hit && Date.now() - hit.at < 60000) return hit.promise;
  const options = buildEventOptions(ev);
  const p = raceStreams(options).catch(() => null);
  prefetchCache[ev.id] = { at: Date.now(), promise: p, options };
  return p;
}

// --- direct play (v0.3.1) + instant player (v0.3.1) ----------------------
// Match click plays directly with the best server — there is no stream
// picker any more. INSTANT PLAYER: the shell opens SYNCHRONOUSLY in
// the click handler (playStreams → VertexPlayer.open unhides the root
// before its first await) — the latency race NEVER gates the shell.
// The race keeps running behind the spinner: when it settles, the
// player's list is re-sorted by measured latency (resortStreams) so
// failover tries the fastest remaining server next. The 5 s cap only
// bounds the race, never the shell. Servers known failed/blocked
// (403/404 in the race) are already marked unavailable and are
// skipped both here and by the player's failover.
async function playOptions(options, playCtx, racePromise) {
  sortOptionsByLatency(options);
  markFastest(options);
  // Prefer a server that is not known offline/blocked; when every
  // server is, still try the least-bad one in the player instead
  // of giving up here: a probe verdict can be stale, and if it
  // truly fails the player's failover / error overlay handles it.
  const first = pickPlayableIndex(options);
  if (first < 0) {
    toast('No playable streams listed right now.');
    return;
  }
  // Open NOW — before the race settles. The player starts resolving
  // `first` immediately; the race fills in latencies behind it.
  playStreams(playCtx.title, playCtx.sub, playCtx.isLive, options, first, { key: playCtx.key });
  if (racePromise) {
    racePromise.catch(() => null).then((race) => {
      if (race && race.done) {
        race.done.then(() => { if (window.VertexPlayer) window.VertexPlayer.resortStreams(); });
      }
    });
  }
}

function eventTitleSub(ev) {
  const t1name = (ev.team1 && ev.team1.name) || '';
  const t2name = (ev.team2 && ev.team2.name) || '';
  return {
    title: (t1name && t2name) ? `${t1name} vs ${t2name}`
      : ((ev.tournament && ev.tournament.name) || 'Live event'),
    sub: `${(ev.tournament && ev.tournament.name) || ''} · ${fmtTime(ev)}`,
  };
}
function eventMultiViewItem(ev) {
  const { title, sub } = eventTitleSub(ev);
  const options = buildEventOptions(ev);
  return {
    title, sub,
    resolve: async () => {
      const race = await raceStreams(options);
      const pick = race.winner || options[pickPlayableIndex(options)];
      if (!pick) throw new Error('No streams listed for this match yet.');
      return pick._resolved || pick.resolve();
    },
  };
}

async function playEventFastest(ev) {
  const streams = Array.isArray(ev.streams) ? ev.streams : [];
  if (!streams.length) {
    toast('No streams listed for this match yet.');
    return;
  }
  const { title, sub } = eventTitleSub(ev);
  const playCtx = {
    title, sub,
    isLive: (ev.status || '').toLowerCase() === 'live',
    key: 'ev:' + ev.id,
  };
  if (!streams.some(streamAvailable)) {
    toast('No playable streams listed for this match yet.');
    return;
  }
  const hit = prefetchCache[ev.id];
  const fresh = hit && Date.now() - hit.at < 60000;
  const options = fresh ? hit.options : buildEventOptions(ev);
  const raceP = fresh ? hit.promise : raceStreams(options);
  await playOptions(options, playCtx, raceP);
}

function channelOptions(ch) {
  const streams = Array.isArray(ch.streams) ? ch.streams : [];
  const chId = ch.id != null ? String(ch.id) : ch.name;
  const ordered = streams
    .map((s, i) => ({ s, i }))
    .sort((a, b) => (streamAvailable(b.s) - streamAvailable(a.s)) || (a.i - b.i));
  const cached = healthEntryFor('krira', '', chId);
  return ordered.map(({ s, i }) => {
    const probed = cached && Array.isArray(cached.streams)
      ? cached.streams.find((st) => st.index === i) : null;
    return {
      label: (s && s.title) || ('Stream ' + (i + 1)),
      sub: (s && s.stream_type) || '',
      available: streamAvailable(s),
      // Probe verdict when known; tokenless is feed-known
      // offline; otherwise unknown until probed/raced.
      health: !streamAvailable(s) ? 'offline'
        : probed ? normalizeHealth(probed.health) : 'unknown',
      latencyMs: probed && probed.health === 'online' ? probed.ms : null,
      fastest: false,
      failReason: null,
      _resolved: null,
      _healthKey: { channelId: chId, index: i, total: streams.length },
      resolve: () => invoke('resolve_channel', { channelId: chId, streamIndex: i }),
    };
  });
}
function channelMultiViewItem(ch) {
  const options = channelOptions(ch);
  return {
    title: ch.name || 'Channel', sub: ch.category || '',
    resolve: async () => {
      const race = await raceStreams(options);
      const pick = race.winner || options[pickPlayableIndex(options)];
      if (!pick) throw new Error('No streams listed for this channel yet.');
      return pick._resolved || pick.resolve();
    },
  };
}

// A channel as a player descriptor (shared by click-to-play and
// zapping). Null when there is nothing playable — the click path
// toasts the reason, zap skips the channel. Multi-stream channels
// race their servers behind the already-open player shell (the race
// never gates the shell), then re-sort for failover.
function channelPlayDescriptor(ch) {
  const streams = Array.isArray(ch.streams) ? ch.streams : [];
  if (!streams.length) return null;
  const chId = ch.id != null ? String(ch.id) : ch.name;
  const opts = channelOptions(ch);
  if (opts.length === 1 && !opts[0].available) return null;
  sortOptionsByLatency(opts);
  markFastest(opts);
  // All offline/blocked: least-bad still tries in-player (a probe
  // verdict can be stale; the picker marks it Offline meanwhile).
  const first = pickPlayableIndex(opts);
  let raceStarted = false;
  return {
    descriptor: {
      title: ch.name || 'Channel',
      sub: opts.length === 1 ? '' : (ch.category || ''),
      isLive: true, streams: opts, index: first,
      reconnect: false, key: 'ch:' + chId,
    },
    afterOpen: opts.length > 1 ? () => {
      if (raceStarted) return;
      raceStarted = true;
      raceStreams(opts).then((race) => {
        if (race && race.done) {
          race.done.then(() => { if (window.VertexPlayer) window.VertexPlayer.resortStreams(); });
        }
      }).catch(() => {});
    } : null,
  };
}

function openChannelStreams(ch, zapCtx) {
  const streams = Array.isArray(ch.streams) ? ch.streams : [];
  if (!streams.length) {
    toast('No streams listed for this channel yet.');
    return;
  }
  const built = channelPlayDescriptor(ch);
  if (!built) {
    toast('This channel has no playable stream URL in the feed right now.');
    return;
  }
  playDescriptor(built.descriptor, { zap: zapCtx || null, afterOpen: built.afterOpen });
}

// The resolved server list is handed to the player whole (sorted by
// measured latency, winner first): server switching stays available
// inside the player settings, and its failover walks the same list.
// Opening the player is a history step: the descriptor (with its
// stream-identity key) is stored on the stack so Forward re-opens
// this same stream at the captured server index.
function playStreams(title, sub, isLive, streams, index, opts) {
  pushNav(playerEntry({
    title, sub, isLive, streams,
    index: index || 0,
    reconnect: !!(opts && opts.reconnect),
    key: (opts && opts.key) || (title + '|' + sub),
    // Zap context only for channel/IPTV live lists; anything else
    // (matches, highlights, movies, series, catch-up) clears __zap
    // in openPlayerEntry. The descriptor carries it so Forward
    // re-opening restores zapping at the same position.
    zap: (opts && opts.zap) || null,
  }));
  if (opts && opts.afterOpen) {
    try { opts.afterOpen(); } catch { /* race is best-effort */ }
  }
}

function playDescriptor(descriptor, opts) {
  playStreams(descriptor.title, descriptor.sub, descriptor.isLive,
    descriptor.streams, descriptor.index, {
      key: descriptor.key,
      reconnect: descriptor.reconnect,
      zap: (opts && opts.zap) || null,
      afterOpen: opts && opts.afterOpen,
    });
}

// --- channels -----------------------------------------------------------------

function parseChannels(res) {
  const data = (res && res.data) || res || {};
  const categories = asArray(data.categories);
  const playlists = asArray(data.playlists);
  const channels = [];
  // Real feed: the categories carry the channels (each with streams);
  // the playlists are M3U lists, not channels.
  categories.forEach((cat) => {
    const catName = (cat && cat.name) || cat || '';
    asArray(cat && cat.channels).forEach((ch) => channels.push({ ...ch, category: ch.category || catName }));
  });
  // Mock / legacy shape: playlists carry the channels.
  if (!channels.length) {
    playlists.forEach((pl) => {
      if (pl && Array.isArray(pl.channels)) {
        pl.channels.forEach((ch) => channels.push({ ...ch, category: ch.category || pl.name || '' }));
      } else if (pl && pl.name) {
        channels.push(pl);
      }
    });
  }
  if (!channels.length) asArray(data.channels).forEach((ch) => channels.push(ch));
  if (!channels.length && Array.isArray(res)) res.forEach((ch) => channels.push(ch));
  const catNames = categories.map((c) => (c && c.name) || c).filter(Boolean);
  return { channels, categories: catNames.length ? [...new Set(catNames)] : [...new Set(channels.map((c) => c.category).filter(Boolean))].sort() };
}

function buildChannelChips() {
  els.channelChips.innerHTML = '';
  const mk = (value, label) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'chip' + (state.channelCategory === value ? ' active' : '');
    b.textContent = label;
    b.onclick = () => { state.channelCategory = value; buildChannelChips(); renderChannels(); scheduleNavReplace(); };
    return b;
  };
  els.channelChips.appendChild(mk('all', 'All'));
  els.channelChips.appendChild(mk('__fav__', 'Favourites'));
  state.channelCategories.forEach((c) => els.channelChips.appendChild(mk(c, c)));
}

function filteredChannels() {
  const q = state.channelQuery.trim().toLowerCase();
  return state.channels.filter((ch) => {
    if (state.channelCategory === '__fav__' && !state.favourites.has('ch:' + (ch.id != null ? ch.id : ch.name))) return false;
    if (state.channelCategory !== 'all' && state.channelCategory !== '__fav__' && (ch.category || '') !== state.channelCategory) return false;
    if (state.favOnly && !state.favourites.has('ch:' + (ch.id != null ? ch.id : ch.name))) return false;
    if (q && !(ch.name || '').toLowerCase().includes(q)) return false;
    return true;
  });
}

// Header count follows the active category/search/favourites
// filter ("12 of 142 channels"), not just the feed total.
function channelStatusText(shown) {
  const total = state.channels.length;
  const base = shown === total
    ? `${total} channel${total === 1 ? '' : 's'}`
    : `${shown} of ${total} channels`;
  return base + (MOCK ? ' · demo data (no desktop shell)' : '');
}

function renderChannels() {
  clearNoAnim(els.channelGrid);
  const list = filteredChannels();
  if (state.loaded.channels) els.channelStatus.textContent = channelStatusText(list.length);
  els.channelEmpty.classList.toggle('hidden', list.length > 0 || !state.loaded.channels);
  els.channelGrid.innerHTML = '';
  const frag = document.createDocumentFragment();
  const shownChannels = list.slice(0, 400);
  shownChannels.forEach((ch, idx) => {
    const key = 'ch:' + (ch.id != null ? ch.id : ch.name);
    const fav = state.favourites.has(key);
    const streams = Array.isArray(ch.streams) ? ch.streams : [];
    const card = document.createElement('button');
    card.type = 'button';
    const chId = ch.id != null ? ch.id : ch.name;
    card.className = 'card card-b'
      + (cardOfflineFor('krira', '', chId, streams) ? ' is-offline' : '');
    const letter = esc((ch.name || '?').trim().charAt(0).toUpperCase());
    const logo = ch.logo
      ? `<img class="logo" src="${esc(ch.logo)}" alt="" width="46" height="46" loading="lazy" decoding="async" onerror="this.outerHTML='<span class=&quot;logo logo-fallback&quot;>${letter}</span>'">`
      : `<span class="logo logo-fallback">${letter}</span>`;
    // Design B: logo left, name (+ favourite marker) and sub-line,
    // kebab top-right; bottom row Play pill left, latency badge in
    // its fixed slot right — same position on every card. The
    // stream count is pinned in the sub-line so it never truncates.
    card.innerHTML = `
      <span class="card-top">${logo}<span class="card-main">
        <span class="card-name-row"><span class="name">${esc(ch.name)}</span>${favMarkHtml(fav, 'data-fav-mark', key)}</span>
        <span class="card-sub"><span class="card-sub-main">${esc(ch.category || 'Channel')}</span><span class="card-sub-side">${esc(cardStreamsLabel(streams))}</span></span>
      </span><span class="card-kebab-slot"></span></span>
      <span class="card-foot"><span class="play-pill">${PLAY_SVG} Play</span><span class="badge-slot">${latBadgeHtml('krira', '', chId, { inline: true, feedStreams: streams })}</span></span>`;
    refreshCustomFromKrira(ch);
    const kebabSlot = card.querySelector('.card-kebab-slot');
    if (kebabSlot) {
      kebabSlot.appendChild(kebabButton(ch.name, () => {
        const on = state.favourites.has(key);
        return [
          { label: 'Add to playlist', icon: LIST_PLUS_SVG,
            onSelect: () => openAddToPlaylistPicker(customEntryForKrira(ch)) },
          { label: 'Add to multi-view', icon: MV_SVG,
            onSelect: () => addToMultiView(channelMultiViewItem(ch)) },
          { label: on ? 'Unfavourite' : 'Favourite', icon: starSvg(on, 17),
            onSelect: () => toggleFavourite(key) },
        ];
      }));
    }
    // Zap list = the visible rendered channels, in order.
    card.addEventListener('click', () => openChannelStreams(ch, channelZapContext(shownChannels, idx)));
    frag.appendChild(card);
  });
  if (list.length > 400) {
    const more = document.createElement('p');
    more.className = 'muted';
    more.textContent = `Showing 400 of ${list.length} — narrow the search or pick a category to see the rest.`;
    frag.appendChild(more);
  }
  els.channelGrid.appendChild(frag);
  renderedKey.channels = channelsRenderKey();
  scheduleLatencyMeasure();
}

async function loadChannels(force) {
  if (loadInFlight.channels) return loadInFlight.channels;
  const cached = state.channels.length > 0;
  if (!cached) {
    showSkeletons(els.channelLoading, 12, 'skel-card');
    els.channelStatus.textContent = 'Loading channels…';
  }
  els.channelError.classList.add('hidden');
  const run = (async () => {
  try {
    const res = await invoke('get_channels');
    const parsed = parseChannels(res);
    state.channels = parsed.channels;
    state.channelCategories = parsed.categories;
    state.loaded.channels = true;
    state.dataVersion.channels++;
    els.channelLoading.classList.add('hidden');
    buildChannelChips();
    if (cached) renderQuiet(els.channelGrid, renderChannels);
    else renderChannels(); // sets the (filtered) header count
  } catch (e) {
    els.channelLoading.classList.add('hidden');
    if (cached) {
      toast('Could not refresh channels — showing the last loaded list.');
      return;
    }
    els.channelError.innerHTML = `Could not load channels: ${esc(e && e.message ? e.message : e)}<br><button class="btn primary" id="btnRetryChannels" type="button">Retry</button>`;
    els.channelError.classList.remove('hidden');
    $('btnRetryChannels').onclick = () => loadChannels(true);
    els.channelStatus.textContent = 'Channels failed to load — check your connection and retry.';
  }
  })();
  loadInFlight.channels = run;
  try { await run; } finally { if (loadInFlight.channels === run) loadInFlight.channels = null; }
}

// --- highlights --------------------------------------------------------------

function hlFields(h) {
  const t1 = (h.team1 && h.team1.name) || h.team1 || h.home || '';
  const t2 = (h.team2 && h.team2.name) || h.team2 || h.away || '';
  const title = h.title || h.name || (t1 && t2 ? `${t1} vs ${t2}` : 'Highlight');
  const tourn = (h.tournament && h.tournament.name) || h.tournament || h.league || '';
  const date = h.date || h.start_time_utc || h.created_at || '';
  const thumb = h.thumbnail || h.poster || h.image || (h.team1 && h.team1.logo) || '';
  return { t1, t2, title, tourn, date, thumb };
}

function playHighlight(h) {
  const f = hlFields(h);
  const hid = h.id != null ? String(h.id) : '';
  if (!hid) { toast('This highlight has no playable video.'); return; }
  playStreams(f.title, f.tourn || '', false,
    [{ label: 'Highlight', resolve: () => invoke('resolve_highlight', { highlightId: hid }) }], 0,
    { key: 'hl:' + hid });
}

function renderHighlights() {
  clearNoAnim(els.hlGrid);
  const q = state.hlQuery.trim().toLowerCase();
  const list = state.highlights.filter((h) => {
    if (!q) return true;
    const f = hlFields(h);
    return [f.title, f.t1, f.t2, f.tourn].join(' ').toLowerCase().includes(q);
  });
  els.hlEmpty.classList.toggle('hidden', list.length > 0 || !state.loaded.highlights);
  els.hlEmpty.textContent = q
    ? `No highlights match “${state.hlQuery.trim()}”.`
    : 'No highlights available right now.';
  els.hlGrid.innerHTML = '';
  const frag = document.createDocumentFragment();
  const shown = list.slice(0, state.hlShown);
  shown.forEach((h) => {
    const f = hlFields(h);
    const card = document.createElement('button');
    card.type = 'button';
    card.className = 'card hl-card';
    const letter = esc((f.title || '?').trim().charAt(0).toUpperCase());
    const thumb = f.thumb
      ? `<img class="hl-thumb" src="${esc(f.thumb)}" alt="" loading="lazy" decoding="async" onerror="this.outerHTML='<span class=&quot;hl-thumb logo-fallback&quot;>${letter}</span>'">`
      : `<span class="hl-thumb logo-fallback">${letter}</span>`;
    card.innerHTML = `
      ${thumb}
      <span class="name">${esc(f.title)}</span>
      <span class="meta">${f.tourn ? `<span class="badge">${esc(f.tourn)}</span>` : ''}${f.date ? `<span>${esc(String(f.date).slice(0, 10))}</span>` : ''}</span>
      ${f.t1 && f.t2 ? `<span class="meta">${esc(f.t1)} vs ${esc(f.t2)}</span>` : ''}
      ${h.id != null ? '<span class="meta hl-dl-row"></span>' : ''}`;
    const dlSlot = card.querySelector('.hl-dl-row');
    if (dlSlot && h.id != null) dlSlot.appendChild(hlDownloadButton(h));
    // Tap a highlight to play it (resolve_highlight -> MP4 via the
    // player). Highlights without an id have nothing to resolve.
    card.addEventListener('click', () => playHighlight(h));
    frag.appendChild(card);
  });
  els.hlGrid.appendChild(frag);
  // Cached-state checks run after render, batched, never blocking it.
  scheduleHlCacheChecks(shown.filter((h) => h.id != null).map((h) => h.id));
  renderedKey.highlights = highlightsRenderKey();
  appendShowMore(els.hlGrid, shown.length, list.length, () => {
    state.hlShown += 400;
    renderHighlights();
  });
}

async function loadHighlights(force) {
  if (loadInFlight.highlights) return loadInFlight.highlights;
  const cached = state.highlights.length > 0;
  if (!cached) {
    showSkeletons(els.hlLoading, 8, 'skel-card');
    els.hlStatus.textContent = 'Loading highlights…';
  }
  els.hlError.classList.add('hidden');
  const run = (async () => {
  try {
    const res = await invoke('get_highlights');
    state.highlights = asArray(res);
    state.loaded.highlights = true;
    state.dataVersion.highlights++;
    els.hlLoading.classList.add('hidden');
    if (cached) renderQuiet(els.hlGrid, renderHighlights);
    else renderHighlights();
    els.hlStatus.textContent = `${state.highlights.length} highlights${MOCK ? ' · demo data (no desktop shell)' : ''}`;
  } catch (e) {
    els.hlLoading.classList.add('hidden');
    if (cached) {
      toast('Could not refresh highlights — showing the last loaded list.');
      return;
    }
    els.hlError.innerHTML = `Could not load highlights: ${esc(e && e.message ? e.message : e)}<br><button class="btn primary" id="btnRetryHl" type="button">Retry</button>`;
    els.hlError.classList.remove('hidden');
    $('btnRetryHl').onclick = () => loadHighlights(true);
    els.hlStatus.textContent = 'Highlights failed to load — check your connection and retry.';
  }
  })();
  loadInFlight.highlights = run;
  try { await run; } finally { if (loadInFlight.highlights === run) loadInFlight.highlights = null; }
}

// --- scores -------------------------------------------------------------------

function scoreFields(m) {
  // Real feed (API-Sports shape): teams {home, away} with .name, goals
  // {home, away}, league {name, round}, status {long, short, elapsed}.
  // The legacy shape (team1/team2, score1/score2, status string,
  // tournament string) is accepted too.
  const home = (m.teams && m.teams.home) || m.team1 || m.home_team || m.home || '';
  const away = (m.teams && m.teams.away) || m.team2 || m.away_team || m.away || '';
  const t1 = (home && home.name) || home || '';
  const t2 = (away && away.name) || away || '';
  const goals = m.goals || {};
  const s1 = m.score1 != null ? String(m.score1)
    : (goals.home != null ? String(goals.home)
    : (m.home_score != null ? String(m.home_score)
    : (m.score && m.score.home != null ? String(m.score.home) : '')));
  const s2 = m.score2 != null ? String(m.score2)
    : (goals.away != null ? String(goals.away)
    : (m.away_score != null ? String(m.away_score)
    : (m.score && m.score.away != null ? String(m.score.away) : '')));
  const scoreText = m.score_text || (typeof m.score === 'string' ? m.score : '');
  let status = '';
  if (typeof m.status === 'string') status = m.status;
  else if (m.status && typeof m.status === 'object') {
    status = m.status.long || m.status.short || '';
    if (m.status.elapsed != null && status) status += ' · ' + m.status.elapsed + "'";
  } else status = m.state || '';
  const league = m.league || m.tournament || '';
  const tournName = (league && league.name) || league || '';
  const round = (m.league && m.league.round) || '';
  return { t1, t2, s1, s2, scoreText, status, tourn: tournName + (round ? ' · ' + round : '') };
}

function renderScores() {
  clearNoAnim(els.scoreList);
  const list = state.scoresCache[state.scoreSport] || [];
  els.scoreEmpty.classList.toggle('hidden', list.length > 0);
  els.scoreList.innerHTML = '';
  const frag = document.createDocumentFragment();
  list.forEach((m) => {
    const f = scoreFields(m);
    const row = document.createElement('div');
    row.className = 'score-row';
    const score = f.scoreText && typeof f.scoreText === 'string'
      ? `<span class="score-text">${esc(f.scoreText)}</span>`
      : `<span class="score-num"><b>${esc(f.s1 || '–')}</b><span class="score-sep">–</span><b>${esc(f.s2 || '–')}</b></span>`;
    row.innerHTML = `
      <span class="score-teams"><span class="team-name">${esc(f.t1)}</span><span class="ev-vs">vs</span><span class="team-name">${esc(f.t2)}</span></span>
      ${score}
      <span class="score-meta">${f.tourn ? `<span class="badge">${esc(f.tourn)}</span>` : ''}${f.status ? `<span class="score-status">${esc(f.status)}</span>` : ''}</span>`;
    frag.appendChild(row);
  });
  els.scoreList.appendChild(frag);
  renderedKey.scores = scoresRenderKey();
}

async function loadScores(force) {
  const sport = state.scoreSport;
  if (!force && state.scoresCache[sport]) {
    // Instant cached return; skip the rebuild when nothing moved.
    if (renderedKey.scores !== scoresRenderKey()) renderScores();
    return;
  }
  const flightKey = 'scores:' + sport;
  if (loadInFlight[flightKey]) return loadInFlight[flightKey];
  const cached = !!(state.scoresCache[sport] && state.scoresCache[sport].length);
  if (!cached) {
    showSkeletons(els.scoreLoading, 6, 'skel-row');
    els.scoreStatus.textContent = 'Loading scores…';
  }
  els.scoreError.classList.add('hidden');
  const run = (async () => {
  try {
    const res = await invoke('get_scores', { sport });
    let list = asArray(res);
    if (!list.length && res && typeof res === 'object' && !Array.isArray(res)) {
      list = asArray(res[sport]) || asArray(res.matches) || [];
    }
    state.scoresCache[sport] = list;
    state.dataVersion.scores++;
    els.scoreLoading.classList.add('hidden');
    if (cached) renderQuiet(els.scoreList, renderScores);
    else renderScores();
    els.scoreStatus.textContent = `${list.length} ${sport} score${list.length === 1 ? '' : 's'}${MOCK ? ' · demo data (no desktop shell)' : ''}`;
  } catch (e) {
    els.scoreLoading.classList.add('hidden');
    if (cached) {
      toast('Could not refresh scores — showing the last loaded list.');
      return;
    }
    els.scoreError.innerHTML = `Could not load scores: ${esc(e && e.message ? e.message : e)}<br><button class="btn primary" id="btnRetryScores" type="button">Retry</button>`;
    els.scoreError.classList.remove('hidden');
    $('btnRetryScores').onclick = () => loadScores(true);
    els.scoreStatus.textContent = 'Scores failed to load — check your connection and retry.';
  }
  })();
  loadInFlight[flightKey] = run;
  try { await run; } finally { if (loadInFlight[flightKey] === run) loadInFlight[flightKey] = null; }
}

// --- IPTV (v0.3.3) ------------------------------------------------------------
// The user's own M3U / Xtream Codes playlists. Playlists persist in
// the Rust app-data file (vertex_iptv.json) and survive restarts;
// channels are fetched fresh on open/refresh and live only in Rust
// memory. Playback reuses the existing player (playStreams) —
// resolve goes through iptv_resolve_channel, which registers a
// loopback proxy session exactly like resolve_channel. Passwords are
// never logged here: the form value is passed straight to the invoke
// and never stored in state or localStorage.

function fmtDateTime(ts) {
  if (!ts) return '';
  const d = new Date(ts * 1000);
  if (isNaN(d.getTime())) return '';
  return d.toLocaleString([], { day: 'numeric', month: 'short', year: 'numeric', hour: '2-digit', minute: '2-digit' });
}

function showIptvSub(which) {
  state.iptv.sub = which;
  els.iptvList.classList.toggle('hidden', which !== 'list');
  els.iptvFormM3u.classList.toggle('hidden', which !== 'm3u');
  els.iptvFormXtream.classList.toggle('hidden', which !== 'xtream');
  els.iptvBrowse.classList.toggle('hidden', which !== 'browse');
  if (els.iptvCustomForm) els.iptvCustomForm.classList.toggle('hidden', which !== 'customForm');
  if (els.iptvCustomBrowse) els.iptvCustomBrowse.classList.toggle('hidden', which !== 'customBrowse');
}

function iptvExpiryLine(pl) {
  const updated = pl.updated_at ? fmtDateTime(pl.updated_at) : '';
  const parts = [];
  if (updated) parts.push('Updated: ' + updated);
  if (pl.expires_at) parts.push('expires: ' + fmtDateTime(pl.expires_at));
  else if (pl.kind === 'xtream') parts.push('no expiry reported');
  return parts.join(', ');
}

function iptvStatusLine() {
  const n = state.iptv.playlists.length;
  const c = customPlaylists().length;
  const parts = [];
  if (n) parts.push(`${n} playlist${n === 1 ? '' : 's'}`);
  if (c) parts.push(`${c} custom playlist${c === 1 ? '' : 's'}`);
  return parts.length
    ? parts.join(' · ') + (MOCK ? ' · demo data (no desktop shell)' : '')
    : 'No playlists yet.';
}

async function loadIptvPlaylists() {
  els.iptvError.classList.add('hidden');
  els.iptvStatus.textContent = 'Loading playlists…';
  try {
    const list = await invoke('iptv_list_playlists');
    state.iptv.playlists = Array.isArray(list) ? list : [];
    state.loaded.iptv = true;
    renderIptvList();
    els.iptvStatus.textContent = iptvStatusLine();
  } catch (e) {
    els.iptvError.textContent = 'Could not load playlists: ' + esc(e && e.message ? e.message : e);
    els.iptvError.classList.remove('hidden');
    els.iptvStatus.textContent = 'Playlists failed to load.';
    renderCustomList(); // custom playlists are local; they still work
  }
}

// Restore rows for missing sports presets. Rust owns the preset
// list (iptv_missing_presets, matched by normalised URL), so this
// only renders what Rust reports missing — one row per preset, same
// card surface as a playlist row. Deleting a preset is never
// auto-undone; these rows are the manual way back. The token guards
// against a stale async render overwriting a newer list.
let presetRestoreToken = 0;
async function renderPresetRestore() {
  const token = ++presetRestoreToken;
  let missing = [];
  try {
    missing = await invoke('iptv_missing_presets');
  } catch (_) {
    missing = [];
  }
  if (token !== presetRestoreToken) return;
  els.iptvRestore.innerHTML = '';
  (Array.isArray(missing) ? missing : []).forEach((preset) => {
    const row = document.createElement('div');
    row.className = 'iptv-restore';
    row.innerHTML = `
      <span class="iptv-restore-ico" aria-hidden="true"><svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 12a9 9 0 1 0 2.64-6.36L3 8"/><path d="M3 3v5h5"/></svg></span>
      <span class="iptv-row-main">
        <span class="iptv-row-name">${esc(preset.title)}</span>
        <span class="iptv-row-sub">${esc(preset.description)}</span>
      </span>
      <button class="btn primary iptv-row-btn" type="button">Restore ${esc(preset.title)}</button>`;
    const btn = row.querySelector('button');
    btn.addEventListener('click', async () => {
      btn.disabled = true;
      btn.textContent = 'Restoring…';
      try {
        // Rust re-adds the preset (daily, on) and refreshes it
        // before returning, so the channel count is already filled.
        // Idempotent — an existing copy is returned, not duplicated.
        const restored = await invoke('iptv_restore_preset', { key: preset.key });
        if (!state.iptv.playlists.some((pl) => pl.id === restored.id)) {
          state.iptv.playlists.unshift(restored);
        }
        renderIptvList();
        els.iptvStatus.textContent = iptvStatusLine();
        toast(restored.count
          ? `${preset.title} restored — ${restored.count} channels.`
          : `${preset.title} restored. Its channels load on the next refresh.`);
      } catch (e) {
        btn.disabled = false;
        btn.textContent = 'Restore ' + preset.title;
        toast(`Could not restore ${preset.title}: ` + (e && e.message ? e.message : e));
      }
    });
    els.iptvRestore.appendChild(row);
  });
}

function renderIptvList() {
  const list = state.iptv.playlists;
  renderCustomList();
  // Restore rows for missing sports presets (rendered from Rust's
  // preset list; matched by normalised URL there, so a renamed copy
  // counts as present and is never duplicated).
  renderPresetRestore();
  els.iptvListBody.innerHTML = '';
  const frag = document.createDocumentFragment();
  list.forEach((pl) => {
    const row = document.createElement('div');
    row.className = 'iptv-row';
    row.setAttribute('role', 'button');
    row.tabIndex = 0;
    const expired = pl.status === 'expired';
    const inactive = pl.status === 'inactive';
    row.innerHTML = `
      <span class="iptv-row-main">
        <span class="iptv-row-name">${esc(pl.title)}
          ${pl.kind === 'xtream' ? '<span class="badge">Xtream</span>' : '<span class="badge">M3U</span>'}
          ${expired ? '<span class="iptv-badge-exp">Expired</span>' : ''}
          ${inactive ? '<span class="iptv-badge-exp">Inactive</span>' : ''}
          ${pl.enabled ? '' : '<span class="iptv-badge-off">Off</span>'}
        </span>
        <span class="iptv-row-sub">${esc(pl.url || 'File import')}</span>
        <span class="iptv-row-sub">${esc(iptvExpiryLine(pl))}${pl.count ? ` · ${pl.count} channel${pl.count === 1 ? '' : 's'}` : ''}${pl.movie_count ? ` · ${pl.movie_count} movies` : ''}${pl.series_count ? ` · ${pl.series_count} series` : ''}</span>
      </span>
      <button class="btn iptv-row-btn iptv-edit-btn" type="button" data-iptv-edit="${esc(pl.id)}"><svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z"/></svg>Edit</button>
      <button class="btn iptv-row-btn" type="button" data-iptv-refresh="${esc(pl.id)}">Refresh</button>
      <button class="btn iptv-row-btn" type="button" data-iptv-delete="${esc(pl.id)}">Delete</button>`;
    row.addEventListener('click', (e) => {
      if (e.target.closest('[data-iptv-edit], [data-iptv-refresh], [data-iptv-delete]')) return;
      openIptvBrowse(pl.id);
    });
    row.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && !e.target.closest('button, input, label')) openIptvBrowse(pl.id);
    });
    row.querySelector('[data-iptv-edit]').addEventListener('click', (e) => {
      e.stopPropagation();
      openIptvEdit(pl);
    });
    row.querySelector('[data-iptv-refresh]').addEventListener('click', async (e) => {
      e.stopPropagation();
      const btn = e.currentTarget;
      btn.disabled = true;
      btn.textContent = 'Refreshing…';
      try {
        const updated = await invoke('iptv_refresh_playlist', { id: pl.id });
        Object.assign(pl, updated);
        renderIptvList();
        toast(`Refreshed — ${pl.count} channels.`);
      } catch (err) {
        btn.disabled = false;
        btn.textContent = 'Refresh';
        toast('Refresh failed: ' + (err && err.message ? err.message : err));
      }
    });
    const delBtn = row.querySelector('[data-iptv-delete]');
    delBtn.addEventListener('click', async (e) => {
      e.stopPropagation();
      // Two-step delete: first click arms, second confirms.
      if (!delBtn.dataset.armed) {
        delBtn.dataset.armed = '1';
        delBtn.textContent = 'Confirm delete?';
        setTimeout(() => { delete delBtn.dataset.armed; delBtn.textContent = 'Delete'; }, 4000);
        return;
      }
      try {
        await invoke('iptv_delete_playlist', { id: pl.id });
        state.iptv.playlists = state.iptv.playlists.filter((p) => p.id !== pl.id);
        renderIptvList();
        els.iptvStatus.textContent = iptvStatusLine();
        toast('Playlist deleted.');
      } catch (err) {
        toast('Delete failed: ' + (err && err.message ? err.message : err));
      }
    });
    frag.appendChild(row);
  });
  els.iptvListBody.appendChild(frag);
}

// Opening a playlist is a place: push a browse entry carrying the
// playlist id + fresh browse ui. Back/Forward restore through
// ensureIptvBrowse, which reuses the cached browse data when the
// playlist still matches (exact scroll/ui) and only fetches when it
// does not — guarded by the nav sequence token against races.
function openIptvBrowse(id) {
  const entry = viewEntry('iptv', 'browse');
  entry.ui = {
    kind: 'live', query: '', openGroup: null, openSeries: null,
    editing: null, playlistId: id,
  };
  pushNav(entry);
}

function ensureIptvBrowse(entry, seq) {
  const ui = (entry && entry.ui) || snapshotUi('iptv');
  const playlistId = ui.playlistId
    || (state.iptv.browse && state.iptv.browse.playlist.id);
  if (!playlistId) {
    showIptvSub('list');
    if (!state.loaded.iptv) loadIptvPlaylists();
    else renderIptvList();
    return;
  }
  const fresh = !!(entry && entry._fresh);
  if (entry) entry._fresh = false;
  if (!fresh && state.iptv.browse && state.iptv.browse.playlist.id === playlistId) {
    renderIptvBrowse();
    return;
  }
  loadIptvBrowseData(playlistId, ui, seq, entry, fresh);
}

async function loadIptvBrowseData(id, ui, seq, entry, fresh) {
  els.iptvBrowseError.classList.add('hidden');
  els.iptvBrowseStatus.textContent = 'Loading channels…';
  if (!state.iptv.browse || state.iptv.browse.playlist.id !== id) {
    els.iptvBrowseBody.innerHTML = '';
  }
  showIptvSub('browse');
  try {
    const data = await invoke('iptv_browse', { id });
    state.iptv.browse = data;
    if (seq != null && seq !== navSeq) return; // navigated away mid-load
    state.iptv.kind = ui.kind || 'live';
    state.iptv.query = ui.query || '';
    setPageSearchValue(els.iptvSearch, els.iptvSearchClear, state.iptv.query);
    state.iptv.openGroup = ui.openGroup || null;
    state.iptv.openSeries = ui.openSeries || null;
    if (fresh) {
      state.iptv.episodes = {};
      state.iptv.epg = {};
    }
    state.iptv.limits = {};
    renderIptvBrowse();
    if (entry) restoreScroll(entry, seq);
  } catch (e) {
    if (seq != null && seq !== navSeq) return;
    els.iptvBrowseError.textContent = 'Could not open playlist: ' + (e && e.message ? e.message : e);
    els.iptvBrowseError.classList.remove('hidden');
    els.iptvBrowseStatus.textContent = '';
  }
}

// In-page IPTV back/cancel: route through history when the previous
// place is the playlist list, so Back/Forward stay coherent;
// otherwise push the list as a new place.
function iptvGoList() {
  const prev = navStack[navIdx - 1];
  if (prev && prev.kind === 'view' && prev.tab === 'iptv' && (prev.sub || 'list') === 'list') {
    goBack();
    return;
  }
  pushNav(viewEntry('iptv', 'list'));
}
// After a form save the form place is done: drop it from history
// instead of leaving Back pointing at a stale edit form.
function iptvFinishForm() {
  const prev = navStack[navIdx - 1];
  const cur = navStack[navIdx];
  if (prev && prev.kind === 'view' && prev.tab === 'iptv' && (prev.sub || 'list') === 'list'
      && cur && cur.kind === 'view' && cur.tab === 'iptv') {
    navStack.splice(navIdx, 1);
    navIdx--;
    applyNav(navStack[navIdx], 'back');
  } else if (cur && cur.kind === 'view' && cur.tab === 'iptv') {
    const list = viewEntry('iptv', 'list');
    navStack[navIdx] = list;
    applyNav(list, 'push');
  } else {
    pushNav(viewEntry('iptv', 'list'));
  }
  loadIptvPlaylists();
}

function iptvNowNext(progs) {
  if (!Array.isArray(progs) || !progs.length) return '';
  const now = Math.floor(Date.now() / 1000);
  const cur = progs.find((p) => p.start_timestamp <= now && now < p.end_timestamp);
  const next = progs.find((p) => p.start_timestamp > now);
  const parts = [];
  if (cur) parts.push('Now: ' + cur.title);
  if (next) parts.push('Next: ' + next.title);
  return parts.join(' · ');
}

function iptvChannelCard(ch, kind, playlistTitle, playlistId, zapCtx) {
  const card = document.createElement('button');
  card.type = 'button';
  const live = kind === 'live';
  card.className = 'card card-b' + (live ? ' has-epg' : '')
    + (live && cardOfflineFor('iptv', playlistId, ch.id) ? ' is-offline' : '');
  const letter = esc((ch.name || '?').trim().charAt(0).toUpperCase());
  const logo = ch.logo
    ? `<img class="logo" src="${esc(ch.logo)}" alt="" width="46" height="46" loading="lazy" decoding="async" onerror="this.outerHTML='<span class=&quot;logo logo-fallback&quot;>${letter}</span>'">`
    : `<span class="logo logo-fallback">${letter}</span>`;
  const sub = ch.group || (live ? 'Live channel' : kind === 'movie' ? 'Movie' : 'Series');
  const fav = live && isIptvFav(playlistId, ch.id);
  // Design B, same geometry as Krira channel cards: kebab top-right,
  // Play pill bottom-left, latency badge in its fixed slot
  // bottom-right (live only; movies/series keep the empty slot so
  // every card foot aligns). EPG now/next keeps its reserved line.
  card.innerHTML = `
    <span class="card-top">${logo}<span class="card-main">
      <span class="card-name-row"><span class="name">${esc(ch.name)}</span>${live ? favMarkHtml(fav, 'data-iptv-fav-mark', iptvFavKey(playlistId, ch.id)) : ''}</span>
      <span class="card-sub"><span class="card-sub-main">${esc(sub)}</span></span>
      ${live ? `<span class="iptv-epg" id="epg-${esc(ch.id)}"></span>` : ''}
    </span><span class="card-kebab-slot"></span></span>
    <span class="card-foot"><span class="play-pill">${PLAY_SVG} Play</span><span class="badge-slot">${live ? latBadgeHtml('iptv', playlistId, ch.id, { inline: true }) : ''}</span></span>`;
  if (live) {
    // Favourite / custom snapshots stay current.
    refreshIptvFavSnapshot(ch, playlistId, playlistTitle);
    refreshCustomFromIptv(ch, playlistId, playlistTitle);
  }
  const kebabSlot = card.querySelector('.card-kebab-slot');
  if (kebabSlot) {
    kebabSlot.appendChild(kebabButton(ch.name, () => {
      const items = [];
      if (live) {
        items.push({ label: 'Add to playlist', icon: LIST_PLUS_SVG,
          onSelect: () => openAddToPlaylistPicker(
            customEntryForIptv(ch, playlistId, playlistTitle)) });
      }
      items.push({ label: 'Add to multi-view', icon: MV_SVG,
        onSelect: () => addToMultiView({
          title: ch.name || 'Channel',
          sub: playlistTitle + (ch.group ? ' · ' + ch.group : ''),
          resolve: () => invoke('iptv_resolve_channel', { playlistId, itemId: ch.id, kind }),
        }) });
      if (live) {
        const on = isIptvFav(playlistId, ch.id);
        items.push({ label: on ? 'Unfavourite' : 'Favourite', icon: starSvg(on, 17),
          onSelect: () => toggleIptvFav(ch, playlistId, playlistTitle) });
        if (hasArchive(ch)) {
          const days = archiveDaysOf(ch);
          items.push({
            label: days ? `Catch-up (${days} day${days === 1 ? '' : 's'})` : 'Catch-up',
            icon: HISTORY_SVG,
            onSelect: () => openCatchup(ch, playlistId, playlistTitle),
          });
        }
      }
      return items;
    }));
  }
  card.addEventListener('click', () => playIptvItem(ch, kind, playlistTitle, playlistId, zapCtx));
  return card;
}

function iptvPlayDescriptor(item, kind, playlistTitle, playlistId) {
  const isLive = kind === 'live';
  const sub = playlistTitle + (item.group ? ' · ' + item.group : '');
  // playlistId is captured by value: Forward re-opening this entry
  // after browsing another playlist must resolve against THIS
  // playlist, not whatever browse state holds at call time.
  const pid = playlistId || (state.iptv.browse && state.iptv.browse.playlist.id);
  const hostHealth = kind === 'live' ? healthEntryFor('iptv', pid, item.id) : null;
  return {
    title: item.name || 'Channel', sub, isLive,
    streams: [{
      label: item.name || 'Stream',
      available: true,
      health: hostHealth ? normalizeHealth(hostHealth.health) : 'unknown',
      latencyMs: hostHealth && hostHealth.health === 'online' ? hostHealth.ms : null,
      resolve: () => invoke('iptv_resolve_channel', { playlistId: pid, itemId: item.id, kind }),
    }],
    index: 0,
    // Custom IPTV is single-stream: no failover target exists, so
    // the player gets `reconnect` — a dropped stream re-resolves in
    // place with backoff (fresh proxy session) instead of dropping
    // to the error page until the user backs out and reopens it.
    reconnect: true,
    key: 'iptv:' + pid + ':' + kind + ':' + item.id,
  };
}

function playIptvItem(item, kind, playlistTitle, playlistId, zapCtx) {
  playDescriptor(iptvPlayDescriptor(item, kind, playlistTitle, playlistId),
    { zap: kind === 'live' ? (zapCtx || null) : null });
}

// Fetch now/next EPG for the channels of one expanded group (Xtream
// only, load-EPG on): up to 8 channels, best-effort — a channel with
// no guide data simply shows no line. The spans are filled in place
// so the list does not re-render (and lose its scroll position).
async function fetchIptvEpgForGroup(groupChannels) {
  const browse = state.iptv.browse;
  if (!browse || browse.playlist.kind !== 'xtream' || !browse.playlist.load_epg) return;
  const playlistId = browse.playlist.id;
  // Parallel, not serial: 8 guide fetches used to queue behind each
  // other; they are independent best-effort reads.
  await Promise.all(groupChannels.slice(0, 8).map(async (ch) => {
    if (state.iptv.epg[ch.id]) return;
    try {
      const progs = await invoke('iptv_epg', { playlistId, channelId: ch.id });
      state.iptv.epg[ch.id] = Array.isArray(progs) ? progs : [];
      const span = document.getElementById('epg-' + ch.id);
      if (span) span.textContent = iptvNowNext(state.iptv.epg[ch.id]);
    } catch { /* no guide for this channel — leave the line empty */ }
  }));
}

// Render cap with show-more: no browse section ever builds more
// than 400 cards/rows in one render (a big Xtream panel can carry
// tens of thousands); each show-more click grows that section by
// another 400. Limits key on kind/group/query, so changing the
// filter starts back at 400.
function appendShowMore(container, shown, total, onMore) {
  if (shown >= total) return;
  const b = document.createElement('button');
  b.type = 'button';
  b.className = 't-viewall';
  b.style.gridColumn = '1 / -1';
  b.textContent = `Show more (${shown} of ${total})`;
  b.addEventListener('click', onMore);
  container.appendChild(b);
}
function iptvLimit(key) { return state.iptv.limits[key] || 400; }
function bumpIptvLimit(key) {
  state.iptv.limits[key] = iptvLimit(key) + 400;
  renderIptvBrowse();
}

function renderIptvBrowse() {
  const browse = state.iptv.browse;
  if (!browse) return;
  const pl = browse.playlist;
  els.iptvBrowseTitle.textContent = pl.title;
  els.iptvSeg.querySelectorAll('.seg-btn').forEach((b) => b.classList.toggle('active', b.dataset.kind === state.iptv.kind));
  const q = state.iptv.query.trim().toLowerCase();
  const matchQ = (ch) => !q || (ch.name || '').toLowerCase().includes(q);
  els.iptvBrowseBody.innerHTML = '';
  const body = document.createDocumentFragment();
  const cardGrid = (items, kind) => {
    const grid = document.createElement('div');
    grid.className = 'grid';
    const frag = document.createDocumentFragment();
    // Live grids zap over exactly the visible items, in order;
    // movies/series never zap.
    items.forEach((ch, idx) => frag.appendChild(iptvChannelCard(
      ch, kind, pl.title, pl.id,
      kind === 'live' ? iptvZapContext(items, pl.title, pl.id, idx) : null)));
    grid.appendChild(frag);
    return grid;
  };
  const emptyNote = (text) => {
    const p = document.createElement('p');
    p.className = 'muted empty';
    p.textContent = text;
    body.appendChild(p);
  };
  if (state.iptv.kind === 'live') {
    els.iptvBrowseStatus.textContent = `${browse.total} channels · ${pl.kind === 'xtream' ? 'Xtream Codes' : 'M3U'}${pl.expires_at ? ' · expires ' + fmtDateTime(pl.expires_at) : ''}`;
    if (q) {
      const hits = browse.channels.filter(matchQ);
      // Favourites whose channel left the catalog still surface in
      // search (snapshot), ahead of catalog hits.
      const hitIds = new Set(hits.map((ch) => String(ch.id)));
      const favHits = iptvFavList(pl.id)
        .filter((f) => !hitIds.has(String(f.itemId))
          && ((f.name || '') + ' ' + (f.group || '')).toLowerCase().includes(q))
        .map(iptvFavItem);
      const allHits = favHits.concat(hits);
      if (!allHits.length) {
        emptyNote(`No channels match “${state.iptv.query.trim()}”.`);
      } else {
        const key = 'live|search|' + q;
        const shown = allHits.slice(0, iptvLimit(key));
        body.appendChild(cardGrid(shown, 'live'));
        fetchIptvEpgForGroup(shown);
        appendShowMore(body, shown.length, allHits.length, () => bumpIptvLimit(key));
      }
    } else {
      // Favourites pseudo-group, first, while any exist for this
      // playlist. Catalog items win over the snapshot when present.
      const favs = iptvFavList(pl.id);
      if (favs.length) {
        const favRow = document.createElement('button');
        favRow.type = 'button';
        favRow.className = 'iptv-cat' + (state.iptv.openGroup === '__fav__' ? ' open' : '');
        favRow.innerHTML = `<span class="iptv-cat-name">Favourites</span><span class="iptv-cat-count">${favs.length}</span><span class="iptv-cat-chev">›</span>`;
        favRow.addEventListener('click', () => {
          state.iptv.openGroup = state.iptv.openGroup === '__fav__' ? null : '__fav__';
          renderIptvBrowse();
          scheduleNavReplace();
        });
        body.appendChild(favRow);
        if (state.iptv.openGroup === '__fav__') {
          const byId = new Map(browse.channels.map((ch) => [String(ch.id), ch]));
          const favItems = favs.map((f) => byId.get(String(f.itemId)) || iptvFavItem(f));
          const key = 'live|__fav__';
          const chans = favItems.slice(0, iptvLimit(key));
          const grid = cardGrid(chans, 'live');
          grid.style.marginBottom = '12px';
          body.appendChild(grid);
          fetchIptvEpgForGroup(chans);
          appendShowMore(body, chans.length, favItems.length, () => bumpIptvLimit(key));
        }
      }
      const allRow = document.createElement('button');
      allRow.type = 'button';
      allRow.className = 'iptv-cat' + (state.iptv.openGroup === '__all__' ? ' open' : '');
      allRow.innerHTML = `<span class="iptv-cat-name">All channels</span><span class="iptv-cat-count">${browse.total}</span><span class="iptv-cat-chev">›</span>`;
      allRow.addEventListener('click', () => {
        state.iptv.openGroup = state.iptv.openGroup === '__all__' ? null : '__all__';
        renderIptvBrowse();
        scheduleNavReplace();
      });
      body.appendChild(allRow);
      if (state.iptv.openGroup === '__all__') {
        const key = 'live|__all__';
        const all = browse.channels.filter(matchQ);
        const chans = all.slice(0, iptvLimit(key));
        const grid = cardGrid(chans, 'live');
        grid.style.marginBottom = '12px';
        body.appendChild(grid);
        fetchIptvEpgForGroup(chans);
        appendShowMore(body, chans.length, all.length, () => bumpIptvLimit(key));
      }
      browse.groups.forEach(([group, count]) => {
        const row = document.createElement('button');
        row.type = 'button';
        row.className = 'iptv-cat' + (state.iptv.openGroup === group ? ' open' : '');
        row.innerHTML = `<span class="iptv-cat-name">${esc(group)}</span><span class="iptv-cat-count">${count}</span><span class="iptv-cat-chev">›</span>`;
        row.addEventListener('click', () => {
          state.iptv.openGroup = state.iptv.openGroup === group ? null : group;
          renderIptvBrowse();
          scheduleNavReplace();
        });
        body.appendChild(row);
        if (state.iptv.openGroup === group) {
          const key = 'live|group|' + group;
          const all = browse.channels.filter((ch) => ch.group === group && matchQ(ch));
          const chans = all.slice(0, iptvLimit(key));
          const grid = cardGrid(chans, 'live');
          grid.style.marginBottom = '12px';
          body.appendChild(grid);
          fetchIptvEpgForGroup(chans);
          appendShowMore(body, chans.length, all.length, () => bumpIptvLimit(key));
        }
      });
      if (!browse.channels.length) emptyNote('No channels in this playlist.');
    }
  } else if (state.iptv.kind === 'movie') {
    els.iptvBrowseStatus.textContent = `${browse.movies.length} movies`;
    if (!browse.movies.length) {
      emptyNote(pl.kind === 'xtream'
        ? 'No movies — the panel returned none, or movies are disabled for this playlist.'
        : 'M3U playlists have no movies section.');
    } else {
      const hits = browse.movies.filter(matchQ);
      if (!hits.length) {
        emptyNote(`No movies match “${state.iptv.query.trim()}”.`);
      } else {
        const key = 'movie|' + q;
        const shown = hits.slice(0, iptvLimit(key));
        body.appendChild(cardGrid(shown, 'movie'));
        appendShowMore(body, shown.length, hits.length, () => bumpIptvLimit(key));
      }
    }
  } else {
    els.iptvBrowseStatus.textContent = `${browse.series.length} series`;
    if (!browse.series.length) {
      emptyNote(pl.kind === 'xtream'
        ? 'No series — the panel returned none, or series are disabled for this playlist.'
        : 'M3U playlists have no series section.');
    } else if (q && !browse.series.some(matchQ)) {
      emptyNote(`No series match “${state.iptv.query.trim()}”.`);
    } else {
      const key = 'series|' + q;
      const all = browse.series.filter(matchQ);
      const shown = all.slice(0, iptvLimit(key));
      shown.forEach((s) => {
        const row = document.createElement('button');
        row.type = 'button';
        row.className = 'iptv-cat' + (state.iptv.openSeries === s.id ? ' open' : '');
        row.innerHTML = `<span class="iptv-cat-name">${esc(s.name)}</span>${s.group ? `<span class="iptv-cat-count">${esc(s.group)}</span>` : ''}<span class="iptv-cat-chev">›</span>`;
        row.addEventListener('click', async () => {
          if (state.iptv.openSeries === s.id) {
            state.iptv.openSeries = null;
            renderIptvBrowse();
            scheduleNavReplace();
            return;
          }
          state.iptv.openSeries = s.id;
          renderIptvBrowse();
          scheduleNavReplace();
          try {
            const eps = await invoke('iptv_series_episodes', { playlistId: pl.id, seriesId: s.id });
            state.iptv.episodes[s.id] = Array.isArray(eps) ? eps : [];
          } catch {
            state.iptv.episodes[s.id] = [];
          }
          if (state.iptv.openSeries === s.id) renderIptvBrowse();
        });
        body.appendChild(row);
        if (state.iptv.openSeries === s.id) {
          const eps = state.iptv.episodes[s.id];
          const wrap = document.createElement('div');
          wrap.className = 'iptv-ep-list';
          if (!eps) {
            wrap.innerHTML = '<p class="muted">Loading episodes…</p>';
          } else if (!eps.length) {
            wrap.innerHTML = '<p class="muted">No episodes returned for this series.</p>';
          } else {
            const epFrag = document.createDocumentFragment();
            eps.slice(0, 400).forEach((ep) => {
              const item = { id: ep.id, name: `${s.name} — ${ep.title}`, group: `Season ${ep.season}` };
              const b = document.createElement('button');
              b.type = 'button';
              b.className = 'iptv-ep-row';
              b.innerHTML = `<span class="iptv-cat-name">S${ep.season} E${ep.episode} — ${esc(ep.title)}</span><span class="ep-mv"></span><span class="iptv-cat-chev"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" style="vertical-align:-3px"><path d="m9 6 6 6-6 6"/></svg></span>`;
              const mvSlot = b.querySelector('.ep-mv');
              if (mvSlot) {
                mvSlot.appendChild(mvButton(item.name, () => ({
                  title: item.name,
                  sub: pl.title + ' · ' + item.group,
                  resolve: () => invoke('iptv_resolve_channel', { playlistId: pl.id, itemId: ep.id, kind: 'series' }),
                })));
              }
              b.addEventListener('click', () => playIptvItem(item, 'series', pl.title, pl.id));
              epFrag.appendChild(b);
            });
            wrap.appendChild(epFrag);
            if (eps.length > 400) {
              const more = document.createElement('p');
              more.className = 'muted';
              more.textContent = `Showing 400 of ${eps.length} episodes.`;
              wrap.appendChild(more);
            }
          }
          body.appendChild(wrap);
        }
      });
      appendShowMore(body, shown.length, all.length, () => bumpIptvLimit(key));
    }
  }
  els.iptvBrowseBody.appendChild(body);
  // Restore already-fetched EPG lines after a re-render.
  Object.entries(state.iptv.epg).forEach(([id, progs]) => {
    const span = document.getElementById('epg-' + id);
    if (span) span.textContent = iptvNowNext(progs);
  });
  scheduleLatencyMeasure();
}

// --- latency + health badges ------------------------------------------------
// Every Krira channel card + IPTV live row carries a corner chip
// that morphs by health: "123ms" when online (fast <150 ms, slow
// >600 ms), "2/3 online" when a multi-stream channel is mixed,
// "Offline" when every stream (Krira) or the host (IPTV) is known
// offline — with the whole card muted grey — "Unknown" when a
// probe completed inconclusively (resolve/transport failure), and
// "—" only while no verdict has landed yet. The dash must never
// be the final state: an inconclusive probe is a verdict, and a
// watchdog paints "Unknown" if a batch hangs past its bound.
// Online/unknown stay unobtrusive; only offline shouts, and only
// in monochrome (no red/orange).
//
// Measurement discipline: probing starts the instant a badge page
// or playlist renders (no debounce/idle wait), visible chips first
// then the rest of the rendered grid as background prefetch, one
// pass in flight per source, 5-minute JS cache (unknown results
// cached for 60 s so recovery shows quickly without hammering; a
// partial or partially-unchecked result retries after 15 s),
// re-measure on page enter (stale only — fresh cache paints
// instantly), on scroll, when the tab becomes visible again, and
// every 5 minutes while a badge page (or global search) is
// visible. Results stream back per card (latency:result events)
// and chips/card muting update in place the moment each lands —
// never a re-render, never a batch wait. The backend mirrors the
// cache/TTL and does the actual probing (per-stream manifest
// checks for Krira, host-level TCP for IPTV — never a stream
// fetch, never an Xtream slot).
const LAT_TTL_MS = 5 * 60 * 1000;
const LAT_RETRY_MS = 15 * 1000;
const LAT_UNKNOWN_RETRY_MS = 60 * 1000;
// A visible chip still showing the probing dash this long after a
// measure pass starts is painted "Unknown" locally: the backend
// bounds queue + probe time well inside this, so reaching the
// watchdog means the batch itself hung or errored.
const LAT_WATCHDOG_MS = 20 * 1000;
const latCache = new Map(); // kind:playlistId:id -> { ms, health, streams, at, complete }
const latInFlight = { krira: false, iptv: false };
let latPending = false;

function normalizeHealth(h) {
  return h === 'online' || h === 'offline' ? h : 'unknown';
}

// Aggregate per-stream health ({health, ms} entries) into the
// channel verdict + counts. Offline only when every stream is
// offline; online when at least one stream is online; unknown
// otherwise (offline + unknown is not offline — the unknown
// stream may still play). ms is the fastest online stream's.
function aggregateHealth(streams) {
  const list = Array.isArray(streams) ? streams : [];
  let online = 0;
  let offline = 0;
  let unknown = 0;
  let ms = null;
  list.forEach((st) => {
    const h = normalizeHealth(st && st.health);
    if (h === 'online') {
      online++;
      if (st.ms != null && isFinite(st.ms) && (ms == null || st.ms < ms)) ms = st.ms;
    } else if (h === 'offline') offline++;
    else unknown++;
  });
  const health = list.length && offline === list.length ? 'offline'
    : online > 0 ? 'online' : 'unknown';
  return { health, online, offline, unknown, total: list.length, ms };
}

// The chip for one card/row. `entry` is the cached probe result
// (or null); `feedStreams` is the channel's raw feed streams when
// the caller has them, so a tokenless stream counts as
// feed-known offline even before any probe lands. Returns the
// chip text/class/title plus whether the card itself mutes.
function healthChipState(entry, feedStreams) {
  let streams = entry && Array.isArray(entry.streams) && entry.streams.length
    ? entry.streams : null;
  if (!streams && Array.isArray(feedStreams) && feedStreams.length) {
    streams = feedStreams.map((s) => ({
      health: streamAvailable(s) ? 'unknown' : 'offline', ms: null,
      // Tokenless is a feed-known verdict; a token-bearing stream
      // is unchecked until a probe lands (dash, not "Unknown").
      checked: !streamAvailable(s),
    }));
  }
  if (streams) {
    const agg = aggregateHealth(streams);
    if (agg.health === 'offline') {
      return {
        text: 'Offline', cls: 'offline', cardOffline: true,
        title: agg.total > 1 ? 'All ' + agg.total + ' streams offline' : 'Stream offline',
      };
    }
    if (agg.online > 0 && agg.offline > 0) {
      return {
        text: agg.online + '/' + (agg.online + agg.offline) + ' online',
        cls: 'mixed', cardOffline: false,
        title: agg.online + ' of ' + agg.total + ' streams online, '
          + agg.offline + ' offline'
          + (agg.unknown ? ', ' + agg.unknown + ' unknown' : ''),
      };
    }
    if (agg.online > 0) {
      if (agg.ms != null) {
        return {
          text: Math.round(agg.ms) + 'ms',
          cls: agg.ms < 150 ? 'fast' : agg.ms > 600 ? 'slow' : '',
          cardOffline: false, title: 'Stream online — channel latency',
        };
      }
      return { text: 'Online', cls: 'online', cardOffline: false, title: 'Stream online' };
    }
    if (agg.offline > 0) {
      // Some streams known offline, the rest unproven: say so
      // without muting the card (it may still play).
      return {
        text: agg.offline + ' offline', cls: 'mixed', cardOffline: false,
        title: agg.offline + ' of ' + agg.total + ' streams offline, '
          + agg.unknown + ' unknown',
      };
    }
    // Every stream probed, none proven online or offline: an
    // explicit "Unknown" verdict (resolve/transport failure),
    // never the probing dash. Still-unchecked streams keep the
    // dash — their verdict has not landed yet.
    if (streams.every((st) => st.checked !== false)) {
      return {
        text: 'Unknown', cls: 'unknown', cardOffline: false,
        title: 'Channel health unknown — stream could not be checked',
      };
    }
    return { text: '—', cls: '', cardOffline: false, title: 'Checking channel health' };
  }
  // Host-level result (IPTV) or nothing yet.
  const health = normalizeHealth(entry && entry.health);
  if (health === 'offline') {
    return { text: 'Offline', cls: 'offline', cardOffline: true, title: 'Host offline' };
  }
  if (health === 'online') {
    if (entry.ms != null && isFinite(entry.ms)) {
      return {
        text: Math.round(entry.ms) + 'ms',
        cls: entry.ms < 150 ? 'fast' : entry.ms > 600 ? 'slow' : '',
        cardOffline: false, title: 'Host online — channel latency',
      };
    }
    return { text: 'Online', cls: 'online', cardOffline: false, title: 'Host online' };
  }
  if (entry && entry.complete) {
    return {
      text: 'Unknown', cls: 'unknown', cardOffline: false,
      title: 'Channel health unknown — stream could not be checked',
    };
  }
  return { text: '—', cls: '', cardOffline: false, title: 'Checking channel health' };
}

function latKey(kind, playlistId, id) {
  return kind + ':' + (playlistId || '') + ':' + id;
}
function healthEntryFor(kind, playlistId, id) {
  return latCache.get(latKey(kind, playlistId, id)) || null;
}
// Whether the card/row for this badge should render muted now
// (cached verdict or feed-known tokenless), before any probe.
function cardOfflineFor(kind, playlistId, id, feedStreams) {
  return healthChipState(healthEntryFor(kind, playlistId, id), feedStreams).cardOffline;
}
// A cached entry is stale when forced, past the TTL, or — for a
// partially unchecked result — past the short retry window, so
// streams the backend cap skipped get probed on the next pass
// instead of waiting out the TTL. A complete-but-unknown verdict
// retries after 60 s: it usually means a transient resolve
// failure, and recovery should not wait out the full TTL.
function latEntryStale(entry, now, force) {
  if (!entry || force) return true;
  const ttl = !entry.complete ? LAT_RETRY_MS
    : entry.health === 'unknown' ? LAT_UNKNOWN_RETRY_MS : LAT_TTL_MS;
  return now - entry.at >= ttl;
}
function latBadgeHtml(kind, playlistId, id, opts) {
  const o = opts || {};
  const chip = healthChipState(healthEntryFor(kind, playlistId, id), o.feedStreams);
  // The feed-known seed (tokenless = offline) rides on the element
  // so in-place repaints keep it without a re-render.
  const feed = Array.isArray(o.feedStreams) && o.feedStreams.length
    ? o.feedStreams.map((s) => (streamAvailable(s) ? 'u' : 'f')).join('') : '';
  const cls = 'lat-badge' + (o.inline ? ' inline' : '') + (chip.cls ? ' ' + chip.cls : '');
  return `<span class="${cls}" data-lat-badge data-lat-kind="${esc(kind)}" data-lat-playlist="${esc(playlistId || '')}" data-lat-id="${esc(id)}" data-lat-feed="${feed}" title="${esc(chip.title)}">${esc(chip.text)}</span>`;
}
function paintLatBadge(el, entry) {
  const feed = el.dataset.latFeed
    ? [...el.dataset.latFeed].map((c) => ({ has_token: c !== 'f' })) : null;
  const chip = healthChipState(entry, feed);
  // Write only on change: streamed results repaint constantly, and
  // a same-value textContent write still dirties layout for the
  // next scroll frame. The badge slot is fixed-width, so a real
  // change never shifts neighbouring content either.
  if (el.textContent !== chip.text) el.textContent = chip.text;
  if (el.title !== chip.title) el.title = chip.title;
  el.classList.toggle('fast', chip.cls === 'fast');
  el.classList.toggle('slow', chip.cls === 'slow');
  el.classList.toggle('offline', chip.cls === 'offline');
  el.classList.toggle('mixed', chip.cls === 'mixed');
  el.classList.toggle('online', chip.cls === 'online');
  el.classList.toggle('unknown', chip.cls === 'unknown');
  const card = el.closest ? el.closest('.card, .gs-row, .event-row, .custom-ch-row') : null;
  if (card && card.classList
      && card.classList.contains('is-offline') !== chip.cardOffline) {
    card.classList.toggle('is-offline', chip.cardOffline);
  }
}
// Badge element index, rebuilt by each measure pass: a streamed
// result repaints only its own card(s) instead of scanning every
// badge in the DOM (400 badges x 400 results was quadratic work
// landing in the middle of scrolling).
let latBadgeIndex = new Map(); // latKey -> [el]
function rebuildLatBadgeIndex(badges) {
  latBadgeIndex = new Map();
  badges.forEach((el) => {
    const key = latKey(el.dataset.latKind, el.dataset.latPlaylist || '', el.dataset.latId);
    if (!latBadgeIndex.has(key)) latBadgeIndex.set(key, []);
    latBadgeIndex.get(key).push(el);
  });
}
function updateLatBadges(kind, playlistId, id) {
  const entry = healthEntryFor(kind, playlistId, id);
  const els = latBadgeIndex.get(latKey(kind, playlistId || '', id));
  if (els && els.length) {
    // Prune badges a re-render detached since the index was built.
    const live = els.filter((el) => el.isConnected !== false);
    if (live.length !== els.length) {
      latBadgeIndex.set(latKey(kind, playlistId || '', id), live);
    }
    if (live.length) {
      live.forEach((el) => paintLatBadge(el, entry));
      return;
    }
  }
  // No index yet (result before the first measure pass): scan once.
  document.querySelectorAll('[data-lat-badge]').forEach((el) => {
    if (el.dataset.latKind === kind
        && el.dataset.latId === String(id)
        && (el.dataset.latPlaylist || '') === String(playlistId || '')) {
      paintLatBadge(el, entry);
    }
  });
}
// Ingest one backend result into the cache + repaint its badges.
// Results stream in per card (latency:result events) as each probe
// lands; a `partial` snapshot still has streams in flight, so it
// merges over the previous entry instead of replacing it — a
// checked stream verdict is never downgraded back to unchecked,
// and a late partial never overwrites a fresh final result (event
// vs invoke-return ordering is not guaranteed).
function ingestLatResult(kind, playlistId, r) {
  if (!r || r.id == null) return;
  const key = latKey(kind, playlistId, r.id);
  const prev = latCache.get(key);
  const partial = r.partial === true;
  if (partial && prev && prev.complete && Date.now() - prev.at < LAT_RETRY_MS) return;
  let streams = Array.isArray(r.streams) ? r.streams : [];
  if (partial && prev && Array.isArray(prev.streams) && prev.streams.length) {
    streams = streams.map((st, i) => {
      const old = prev.streams[i];
      return st && st.checked === false && old && old.checked !== false ? old : st;
    });
    if (prev.streams.length > streams.length) {
      streams = streams.concat(prev.streams.slice(streams.length));
    }
  }
  const agg = streams.length ? aggregateHealth(streams) : null;
  const entry = {
    ms: agg ? agg.ms : (r.ms != null && isFinite(r.ms) ? r.ms : null),
    health: agg ? agg.health : normalizeHealth(r.health),
    streams,
    at: Date.now(),
    partial,
    // IPTV host results are always complete; a Krira result is
    // complete only when every stream was actually checked and
    // the snapshot is not partial.
    complete: !partial && (kind === 'iptv'
      || (streams.length > 0 && streams.every((st) => st.checked !== false))),
  };
  latCache.set(key, entry);
  updateLatBadges(kind, playlistId, r.id);
}
// A race/player verdict for one Krira stream updates the card
// cache immediately (the card the user returns to reflects what
// playback just proved). ms null keeps the probed connect time —
// race latency is resolve+manifest, a different measure.
function noteStreamHealth(channelId, index, total, health, ms) {
  const key = latKey('krira', '', channelId);
  let entry = latCache.get(key);
  if (!entry) {
    entry = { ms: null, health: 'unknown', streams: [], at: Date.now(), complete: false };
    latCache.set(key, entry);
  }
  const count = Math.max(total || 0, index + 1, entry.streams.length);
  // Seed slots the probe cache has not covered yet from the feed:
  // a tokenless stream is feed-known offline, so noting one
  // stream's race verdict never loses another's offline state.
  const feedCh = state.channels.find(
    (ch) => String(ch.id != null ? ch.id : ch.name) === String(channelId));
  const feedStreams = feedCh && Array.isArray(feedCh.streams) ? feedCh.streams : null;
  while (entry.streams.length < count) {
    const i = entry.streams.length;
    const tokenless = feedStreams && feedStreams[i]
      && !streamAvailable(feedStreams[i]);
    entry.streams.push({
      index: i, ms: null,
      health: tokenless ? 'offline' : 'unknown',
      checked: !!tokenless,
    });
  }
  const prev = entry.streams[index] || {};
  entry.streams[index] = {
    index,
    ms: ms != null ? ms : (prev.ms != null ? prev.ms : null),
    health: normalizeHealth(health),
    checked: true,
  };
  const agg = aggregateHealth(entry.streams);
  entry.health = agg.health;
  entry.ms = agg.ms;
  entry.complete = entry.streams.every((st) => st.checked !== false);
  updateLatBadges('krira', '', channelId);
}
function chunks(list, n) {
  const out = [];
  for (let i = 0; i < list.length; i += n) out.push(list.slice(i, i + n));
  return out;
}

// Probe order for one measure pass: visible ids first (DOM order),
// then the rest of the rendered grid as background prefetch, deduped
// and capped. The backend queues probes FIFO on one shared budget,
// so this order is the priority order — visible chips fill first,
// scrolling then usually finds values already cached.
function latencyProbeOrder(visibleIds, prefetchIds, cap) {
  const seen = new Set();
  const out = [];
  for (const id of [...visibleIds, ...prefetchIds]) {
    if (seen.has(id)) continue;
    seen.add(id);
    out.push(id);
    if (out.length >= cap) break;
  }
  return out;
}

// Paint "Unknown" on badges still showing the probing dash.
// Local paint only — no cache entry is written, so the next
// measure pass still probes for a real verdict.
function paintLatUnknown(kind, ids) {
  const paint = (el) => {
    if (el.textContent === '—') {
      el.textContent = 'Unknown';
      el.title = 'Channel health unknown — stream could not be checked';
      if (el.classList) el.classList.add('unknown');
    }
  };
  let indexed = false;
  ids.forEach((id) => {
    // Krira badges key on playlist ''; IPTV watchdog does not use
    // this path, so the index lookup is exact where it matters.
    const els = latBadgeIndex.get(latKey(kind, '', id));
    if (els && els.length) { indexed = true; els.forEach(paint); }
  });
  if (indexed) return;
  const wanted = new Set(ids.map(String));
  document.querySelectorAll('[data-lat-badge]').forEach((el) => {
    if (el.dataset.latKind === kind && wanted.has(el.dataset.latId)) paint(el);
  });
}

async function measureLatency(force) {
  if (document.hidden || isFullOpen()) return;
  const now = Date.now();
  const kriraVisible = [];
  const kriraPrefetch = [];
  const iptvByPlaylist = new Map(); // pid -> { visible: [], prefetch: [] }
  // Read phase first, write phase after: interleaving badge paints
  // (writes) with getBoundingClientRect (reads) forced a fresh
  // layout per badge — hundreds of reflows inside one scroll pass.
  const badges = [...document.querySelectorAll('[data-lat-badge]')];
  rebuildLatBadgeIndex(badges);
  const vh = window.innerHeight || 800;
  const scanned = [];
  badges.forEach((el) => {
    if (el.closest && el.closest('.hidden')) return;
    const r = el.getBoundingClientRect ? el.getBoundingClientRect() : null;
    scanned.push({
      el,
      visible: !r || (r.bottom >= -200 && r.top <= vh + 200),
      kind: el.dataset.latKind,
      pid: el.dataset.latPlaylist || '',
      id: el.dataset.latId,
    });
  });
  scanned.forEach(({ el, visible, kind, pid, id }) => {
    const hit = healthEntryFor(kind, pid, id);
    if (hit && !latEntryStale(hit, now, force)) {
      // Fresh cache paints instantly (page revisit) — no probe.
      paintLatBadge(el, hit);
      return;
    }
    if (kind === 'krira') (visible ? kriraVisible : kriraPrefetch).push(id);
    else {
      if (!iptvByPlaylist.has(pid)) iptvByPlaylist.set(pid, { visible: [], prefetch: [] });
      iptvByPlaylist.get(pid)[visible ? 'visible' : 'prefetch'].push(id);
    }
  });
  const jobs = [];
  // Krira: visible + up to ~2 more screenfuls of prefetch per pass
  // (the whole 142-channel grid fills over a couple of passes /
  // scrolls, all cached for 5 minutes). Chunks go out SEQUENTIALLY
  // in priority order: concurrent chunks let prefetch channels
  // compete with visible ones for the backend's shared probe and
  // resolve budgets, which is how visible chips waited behind the
  // whole grid. Results still stream back per card via
  // latency:result events, so no chip waits for a batch to finish.
  const kriraIds = latencyProbeOrder(kriraVisible, kriraPrefetch, 160);
  if (kriraIds.length) {
    if (latInFlight.krira) latPending = true;
    else {
      latInFlight.krira = true;
      const visibleIds = [...new Set(kriraVisible)];
      setTimeout(() => paintLatUnknown('krira', visibleIds), LAT_WATCHDOG_MS);
      jobs.push((async () => {
        try {
          for (const chunk of chunks(kriraIds, 64)) {
            try {
              const res = await invoke('channel_latency', { channelIds: chunk });
              (Array.isArray(res) ? res : []).forEach((r) => ingestLatResult('krira', '', r));
            } catch {
              // Batch failed (feed load): verdict is "Unknown",
              // not an eternal dash; later chunks would fail the
              // same way, so stop and let the retry pass re-probe.
              paintLatUnknown('krira', chunk);
              break;
            }
          }
        } finally {
          latInFlight.krira = false;
          if (latPending) { latPending = false; scheduleLatencyMeasure(); }
        }
      })());
    }
  }
  const iptvWork = [...iptvByPlaylist.entries()]
    .map(([pid, g]) => [pid, latencyProbeOrder(g.visible, g.prefetch, 400)])
    .filter(([, ids]) => ids.length);
  if (iptvWork.length) {
    if (latInFlight.iptv) latPending = true;
    else {
      latInFlight.iptv = true;
      jobs.push((async () => {
        try {
          await Promise.all(iptvWork.flatMap(([pid, ids]) =>
            chunks(ids, 200).map(async (chunk) => {
              const res = await invoke('iptv_ping', { playlistId: pid, itemIds: chunk });
              (Array.isArray(res) ? res : []).forEach((r) => ingestLatResult('iptv', pid, r));
            })));
        } catch { /* chips keep their last verdict */ } finally {
          latInFlight.iptv = false;
          if (latPending) { latPending = false; scheduleLatencyMeasure(); }
        }
      })());
    }
  }
  await Promise.all(jobs);
}
// Probing starts the instant a badge page renders: same-tick calls
// coalesce into one microtask, no debounce delay. (Scroll keeps a
// short debounce below so a fast fling does not re-scan per frame.)
let latScheduleQueued = false;
function scheduleLatencyMeasure() {
  if (latScheduleQueued) return;
  latScheduleQueued = true;
  const run = () => {
    latScheduleQueued = false;
    measureLatency(false);
  };
  if (typeof queueMicrotask === 'function') queueMicrotask(run);
  else Promise.resolve().then(run);
}
// Streamed per-card results: each chip repaints the moment its
// probe lands, long before the batch invoke returns.
try {
  const listen = window.__TAURI__ && window.__TAURI__.event && window.__TAURI__.event.listen;
  if (typeof listen === 'function') {
    const p = listen('latency:result', (e) => {
      const payload = (e && e.payload) || e || {};
      if (!payload.result) return;
      ingestLatResult(payload.kind || 'krira', payload.playlistId || '', payload.result);
    });
    if (p && typeof p.catch === 'function') p.catch(() => {});
  }
} catch { /* no event bridge — batch return still ingests */ }
// Periodic refresh: every TTL while a badge surface is visible,
// force re-probing the viewport (the backend cache expires on
// the same TTL, so this is one probe per stream per 5 minutes).
setInterval(() => {
  if (document.hidden) return;
  const searchOpen = els.globalSearchResults
    && !els.globalSearchResults.classList.contains('hidden');
  if (state.tab === 'channels' || state.tab === 'iptv' || searchOpen) {
    measureLatency(true);
  }
}, LAT_TTL_MS);
if (els.mainScroll) {
  els.mainScroll.addEventListener('scroll', debounce(() => scheduleLatencyMeasure(), 120), { passive: true });
}
// Coming back to the window re-checks stale chips (fresh ones
// stay cached — no probe storm on every alt-tab).
document.addEventListener('visibilitychange', () => {
  if (!document.hidden) scheduleLatencyMeasure();
});

// --- universal search (titlebar) ----------------------------------------------
// Grouped dropdown: Matches / Channels / IPTV / Highlights. Local
// groups come from in-memory state (channels + highlights lazy-load
// on first open); IPTV hits come from search_iptv across every
// playlist and merge in when they land (sequence-guarded). Keyboard
// up/down/enter/esc, Ctrl+K focuses. Page searches stay as they are.
let gsSeq = 0;
let gsItems = [];
let gsActive = -1;
let gsLazyDone = false;

function gsClose() {
  if (els.globalSearchResults) els.globalSearchResults.classList.add('hidden');
  if (els.globalSearchInput) els.globalSearchInput.setAttribute('aria-expanded', 'false');
  gsActive = -1;
}
function gsEnsureLoaded() {
  if (gsLazyDone) return;
  gsLazyDone = true;
  if (!state.loaded.channels) loadChannels(false);
  if (!state.loaded.highlights) loadHighlights(false);
}
function gsLocalGroups(q) {
  const groups = [];
  const matches = [];
  ['live', 'upcoming', 'ended'].forEach((status) => {
    (state.events[status] || []).forEach((ev) => {
      const hay = [
        ev.team1 && ev.team1.name, ev.team2 && ev.team2.name,
        ev.tournament && ev.tournament.name, ev.sport && ev.sport.name,
      ].filter(Boolean).join(' ').toLowerCase();
      if (hay.includes(q)) {
        const { title } = eventTitleSub(ev);
        const evStreams = Array.isArray(ev.streams) ? ev.streams : [];
        matches.push({
          name: title,
          sub: `${status === 'live' ? 'Live' : status === 'upcoming' ? 'Upcoming' : 'Ended'} · ${(ev.tournament && ev.tournament.name) || ''} · ${fmtTime(ev)}`,
          offline: evStreams.length > 0 && !evStreams.some(streamAvailable),
          action: () => playEventFastest(ev),
        });
      }
    });
  });
  if (matches.length) groups.push({ title: 'Matches', items: matches.slice(0, 8) });
  // Custom playlist channels (league lists): local snapshots, so
  // they search even before the feeds load, and by playlist name
  // too ("la liga" finds its channels). A channel in several
  // custom playlists lists once, naming them all; the Channels /
  // Favourites / IPTV groups then skip it — one row per channel,
  // in its most specific home, playing with league zapping.
  const customItems = [];
  const customKeys = new Set();
  customPlaylists().forEach((pl) => {
    pl.items.forEach((entry, idx) => {
      if (customItems.length >= 8 || customKeys.has(entry.key)) return;
      const hay = [entry.name, entry.category, entry.group,
        entry.playlistTitle, pl.name].filter(Boolean).join(' ').toLowerCase();
      if (!hay.includes(q)) return;
      customKeys.add(entry.key);
      const reason = customEntryUnavailableReason(entry);
      const live = entry.source === 'krira' ? liveKriraChannel(entry) : null;
      customItems.push({
        name: entry.name,
        sub: [customPlaylistsContaining(entry.key).map((p) => p.name).join(', '),
          'Custom playlist', customEntrySourceLine(entry),
          reason ? 'Unavailable' : ''].filter(Boolean).join(' · '),
        offline: !!reason,
        healthKey: reason ? null : (entry.source === 'krira'
          ? {
            kind: 'krira', playlistId: '', id: entry.channelId,
            feedStreams: live && Array.isArray(live.streams) ? live.streams : null,
          }
          : { kind: 'iptv', playlistId: entry.playlistId, id: entry.itemId }),
        addEntry: entry,
        action: () => playCustomEntry(pl, entry, idx),
      });
    });
  });
  const channels = state.channels
    .filter((ch) => ((ch.name || '') + ' ' + (ch.category || '')).toLowerCase().includes(q)
      && !customKeys.has('krira:' + (ch.id != null ? ch.id : ch.name)))
    .slice(0, 8)
    .map((ch) => ({
      name: ch.name || 'Channel',
      sub: ch.category || '',
      healthKey: {
        kind: 'krira', playlistId: '',
        id: ch.id != null ? ch.id : ch.name,
        feedStreams: Array.isArray(ch.streams) ? ch.streams : null,
      },
      addEntry: customEntryForKrira(ch),
      action: () => openChannelStreams(ch),
    }));
  if (channels.length) groups.push({ title: 'Channels', items: channels });
  if (customItems.length) groups.push({ title: 'Custom playlists', items: customItems });
  const favItems = iptvFavList(null)
    .filter((f) => ((f.name || '') + ' ' + (f.group || '')).toLowerCase().includes(q)
      && !customKeys.has('iptv:' + f.playlistId + '\u0001' + f.itemId))
    .slice(0, 8)
    .map((f) => {
      const siblings = iptvFavList(f.playlistId).map(iptvFavItem);
      const at = siblings.findIndex((it) => String(it.id) === String(f.itemId));
      return {
        name: f.name || 'Channel',
        sub: [f.playlistTitle || 'IPTV', f.group, 'Favourite'].filter(Boolean).join(' · '),
        healthKey: { kind: 'iptv', playlistId: f.playlistId, id: f.itemId },
        addEntry: customEntryForIptv(iptvFavItem(f), f.playlistId, f.playlistTitle),
        action: () => playIptvItem(iptvFavItem(f), 'live', f.playlistTitle || 'IPTV', f.playlistId,
          iptvZapContext(siblings, f.playlistTitle || 'IPTV', f.playlistId, Math.max(0, at))),
      };
    });
  if (favItems.length) groups.push({ title: 'Favourites', items: favItems });
  const highlights = state.highlights
    .filter((h) => {
      const f = hlFields(h);
      return [f.title, f.t1, f.t2, f.tourn].join(' ').toLowerCase().includes(q);
    })
    .slice(0, 8)
    .map((h) => {
      const f = hlFields(h);
      return {
        name: f.title,
        sub: [f.tourn, f.date ? String(f.date).slice(0, 10) : ''].filter(Boolean).join(' · '),
        action: () => playHighlight(h),
      };
    });
  if (highlights.length) groups.push({ title: 'Highlights', items: highlights });
  return groups;
}
function gsRender(groups, query, iptvPending) {
  const box = els.globalSearchResults;
  if (!box) return;
  gsItems = [];
  box.innerHTML = '';
  const frag = document.createDocumentFragment();
  groups.forEach((g) => {
    if (!g.items.length) return;
    const group = document.createElement('div');
    group.className = 'gs-group';
    const title = document.createElement('div');
    title.className = 'gs-group-title';
    title.textContent = g.title;
    group.appendChild(title);
    g.items.forEach((item) => {
      const idx = gsItems.length;
      gsItems.push(item);
      const row = document.createElement('button');
      row.type = 'button';
      const hk = item.healthKey || null;
      const rowOffline = item.offline
        || (hk && cardOfflineFor(hk.kind, hk.playlistId, hk.id, hk.feedStreams));
      row.className = 'gs-row' + (idx === gsActive ? ' active' : '')
        + (rowOffline ? ' is-offline' : '');
      row.setAttribute('role', 'option');
      row.setAttribute('aria-selected', String(idx === gsActive));
      row.innerHTML = `<span class="gs-row-main"><span class="gs-row-name" style="display:block">${esc(item.name)}</span>`
        + (item.sub ? `<span class="gs-row-sub" style="display:block">${esc(item.sub)}</span>` : '')
        + '</span>'
        + (hk
          ? latBadgeHtml(hk.kind, hk.playlistId, hk.id,
            { inline: true, feedStreams: hk.feedStreams })
          : item.offline
            ? '<span class="lat-badge inline offline">Offline</span>' : '')
        + (item.addEntry ? '<span class="gs-pl"></span>' : '');
      if (item.addEntry) {
        // Design B consistency: same kebab as the cards, holding
        // Add to playlist (the row's only secondary action).
        const slot = row.querySelector('.gs-pl');
        if (slot) {
          slot.appendChild(kebabButton(item.name, () => [{
            label: 'Add to playlist', icon: LIST_PLUS_SVG,
            onSelect: () => { gsClose(); openAddToPlaylistPicker(item.addEntry); },
          }]));
        }
      }
      row.addEventListener('mouseenter', () => gsSetActive(idx));
      row.addEventListener('click', () => gsActivate(idx));
      group.appendChild(row);
    });
    frag.appendChild(group);
  });
  if (!gsItems.length) {
    const empty = document.createElement('div');
    empty.className = 'gs-empty';
    empty.textContent = iptvPending
      ? 'Searching…'
      : `No results for “${query.trim()}”.`;
    frag.appendChild(empty);
  }
  box.appendChild(frag);
  box.classList.remove('hidden');
  if (els.globalSearchInput) els.globalSearchInput.setAttribute('aria-expanded', 'true');
  // Search rows carry health chips too: measure the visible ones
  // under the same viewport/cache discipline as the cards.
  scheduleLatencyMeasure();
}
function gsSetActive(idx) {
  gsActive = idx;
  if (!els.globalSearchResults) return;
  els.globalSearchResults.querySelectorAll('.gs-row').forEach((row, i) => {
    row.classList.toggle('active', i === idx);
    row.setAttribute('aria-selected', String(i === idx));
    if (i === idx && row.scrollIntoView) row.scrollIntoView({ block: 'nearest' });
  });
}
function gsActivate(idx) {
  const item = gsItems[idx];
  if (!item) return;
  gsClose();
  if (els.globalSearchInput) els.globalSearchInput.blur();
  item.action();
}
async function gsRun(rawQuery) {
  const seq = ++gsSeq;
  const q = rawQuery.trim().toLowerCase();
  if (!q) { gsClose(); return; }
  gsEnsureLoaded();
  gsActive = -1;
  let groups = gsLocalGroups(q);
  gsRender(groups, rawQuery, true);
  try {
    const hits = await invoke('search_iptv', { query: rawQuery.trim() });
    if (seq !== gsSeq) return;
    const iptvItems = (Array.isArray(hits) ? hits : [])
      // Favourites and custom-playlist channels already listed
      // from the local stores: no duplicates.
      .filter((hit) => !isIptvFav(hit.playlistId, hit.itemId)
        && !customPlaylistsContaining(
          'iptv:' + hit.playlistId + '\u0001' + hit.itemId).length)
      .slice(0, 8).map((hit) => ({
      name: hit.name || 'Channel',
      sub: [hit.playlistName, hit.group].filter(Boolean).join(' · '),
      healthKey: (hit.kind || 'live') === 'live'
        ? { kind: 'iptv', playlistId: hit.playlistId, id: hit.itemId } : null,
      addEntry: (hit.kind || 'live') === 'live'
        ? customEntryForIptv(
          { id: hit.itemId, name: hit.name, group: hit.group },
          hit.playlistId, hit.playlistName)
        : null,
      action: () => playIptvItem(
        { id: hit.itemId, name: hit.name, group: hit.group },
        hit.kind || 'live', hit.playlistName || 'IPTV', hit.playlistId),
    }));
    if (iptvItems.length) {
      // IPTV sits between Channels and Highlights.
      const at = groups.findIndex((g) => g.title === 'Highlights');
      const group = { title: 'IPTV', items: iptvItems };
      if (at < 0) groups.push(group);
      else groups.splice(at, 0, group);
    }
    gsRender(groups, rawQuery, false);
  } catch {
    if (seq === gsSeq) gsRender(groups, rawQuery, false);
  }
}
function wireGlobalSearch() {
  const input = els.globalSearchInput;
  if (!input) return;
  const debounced = debounce((v) => gsRun(v), 150);
  input.addEventListener('input', () => debounced(input.value));
  input.addEventListener('focus', () => {
    gsEnsureLoaded();
    if (input.value.trim()) gsRun(input.value);
  });
  input.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (!gsItems.length) return;
      const next = e.key === 'ArrowDown'
        ? Math.min(gsActive + 1, gsItems.length - 1)
        : Math.max(gsActive - 1, 0);
      gsSetActive(next);
    } else if (e.key === 'Enter') {
      e.preventDefault();
      gsActivate(gsActive >= 0 ? gsActive : 0);
    } else if (e.key === 'Escape') {
      e.stopPropagation();
      if (els.globalSearchResults && !els.globalSearchResults.classList.contains('hidden')) {
        gsClose();
      } else if (input.value) {
        debounced.cancel();
        input.value = '';
        gsClose();
      }
    }
  });
  document.addEventListener('pointerdown', (e) => {
    if (!els.globalSearchResults || els.globalSearchResults.classList.contains('hidden')) return;
    if (e.target && e.target.closest
        && (e.target.closest('.tb-search') || e.target.closest('.card-menu'))) return;
    gsClose();
  });
}

// --- settings: buffer / proxy / highlight cache / updates ---------------------
function applyBufferPref() {
  const P = playerApi();
  if (P && typeof P.setBufferPref === 'function') {
    try { P.setBufferPref(state.bufferPref); } catch { /* player stub */ }
  }
}

let proxyDirty = false;
function setProxyStatus(msg) {
  if (els.proxyStatus) els.proxyStatus.textContent = msg;
}
async function loadProxySettings() {
  if (!els.proxyEnabled || proxyDirty) return;
  try {
    const s = await invoke('get_proxy_settings');
    els.proxyEnabled.checked = !!s.enabled;
    els.proxyKind.value = s.kind === 'socks5' ? 'socks5' : 'http';
    els.proxyHost.value = s.host || '';
    els.proxyPort.value = s.port || 8080;
    els.proxyUsername.value = s.username || '';
    els.proxyPassword.value = '';
    els.proxyPassword.placeholder = s.hasPassword
      ? 'Leave blank to keep current password' : 'Optional';
    setProxyStatus('');
  } catch (e) {
    setProxyStatus('Could not load proxy settings: ' + (e && e.message ? e.message : e));
  }
}
async function saveProxySettings() {
  const port = parseInt(els.proxyPort.value, 10);
  const host = els.proxyHost.value.trim();
  if (els.proxyEnabled.checked && !host) {
    setProxyStatus('Enter a proxy host, or turn the proxy off.');
    return;
  }
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    setProxyStatus('Port must be between 1 and 65535.');
    return;
  }
  if (els.proxySave) els.proxySave.disabled = true;
  setProxyStatus('Saving…');
  try {
    await invoke('set_proxy_settings', {
      settings: {
        enabled: els.proxyEnabled.checked,
        kind: els.proxyKind.value,
        host,
        port,
        username: els.proxyUsername.value.trim(),
        // Blank keeps the stored password (it is never sent here).
        password: els.proxyPassword.value ? els.proxyPassword.value : null,
      },
    });
    proxyDirty = false;
    els.proxyPassword.value = '';
    setProxyStatus('Proxy settings saved.');
  } catch (e) {
    setProxyStatus('Could not save proxy settings: ' + (e && e.message ? e.message : e));
  } finally {
    if (els.proxySave) els.proxySave.disabled = false;
  }
}

function fmtBytes(n) {
  const v = Number(n) || 0;
  if (v < 1024) return v + ' B';
  if (v < 1024 * 1024) return (v / 1024).toFixed(1) + ' KB';
  if (v < 1024 * 1024 * 1024) return (v / (1024 * 1024)).toFixed(1) + ' MB';
  return (v / (1024 * 1024 * 1024)).toFixed(2) + ' GB';
}
async function loadHighlightCacheInfo() {
  if (!els.highlightCacheInfo) return;
  try {
    const info = await invoke('highlight_cache_info');
    const count = info.count || 0;
    els.highlightCacheInfo.textContent = count
      ? `${count} highlight${count === 1 ? '' : 's'} · ${fmtBytes(info.bytes)} of ${fmtBytes(info.capBytes)}`
      : 'No highlights downloaded.';
  } catch (e) {
    els.highlightCacheInfo.textContent = 'Cache info unavailable: ' + (e && e.message ? e.message : e);
  }
}

// --- Soccer Streams -----------------------------------------------------------
// Match list mode (default): native list parsed in Rust from the
// streamking.cx soccer category (get_soccer_streams: fresh fetch,
// short memory cache, embed references pinned to the embed host).
// The raw website stays behind a secondary Website toggle (child
// webview, see the site section below) — it is not the default
// surface. A match click plays in the app's own player: Rust
// resolve_soccer_stream first tries the direct resolver (embed
// page -> validated manifest -> loopback proxy), then runtime
// capture (hidden offscreen helper loads the embed and reports
// the manifest its player requests; stream URL never reaches the
// frontend). On resolve or playback failure it falls back to
// the embed page top-level in a dedicated player window (Rust
// open_soccer_player) — it cannot be framed here: the embed host
// sends X-Frame-Options: SAMEORIGIN, so an iframe is refused.
// Popup defence is in Rust: the
// player window denies new windows and non-HTTPS navigation,
// and the main window keeps its own onNewWindow deny. The list
// stays usable while a match plays; clicking another match
// reuses the player window, closing it stops playback. Kickoff
// epochs are UTC from the source; everything displayed is local.

const SOCCER_REFRESH_MS = 5 * 60 * 1000; // auto-refresh while open
const SOCCER_TICK_MS = 60 * 1000; // relative times / Live flips
const SOCCER_BALL_SVG = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M12 7.5 15.2 9.8 14 13.5H10L8.8 9.8Z"/><path d="M12 3v4.5M20.6 9.3l-5.4.5M17.3 19.2 14 13.5M6.7 19.2 10 13.5M3.4 9.3l5.4.5"/></svg>';
let soccerRefreshTimer = null;
let soccerTickTimer = null;
let soccerOpenToken = 0; // latest click wins on rapid re-clicks
let soccerFailedMatch = null; // for the player-error retry

// Status from the clock, not just the fetched badge: a list left
// open flips Upcoming -> Live at kickoff and drops ended matches
// without waiting for the next fetch. The source badge still wins
// for a match it calls live before its listed kickoff.
function soccerStatusOf(m, nowMs) {
  const now = (nowMs == null ? Date.now() : nowMs) / 1000;
  if (m.live_until_utc && now >= m.live_until_utc) return 'ended';
  if (m.status === 'ended') return 'ended';
  if (m.status === 'live') return 'live';
  if (now >= m.kickoff_utc) return 'live';
  return 'upcoming';
}

function soccerDayLabel(tsMs) {
  const d = new Date(tsMs);
  const today = new Date(); today.setHours(0, 0, 0, 0);
  const day = new Date(d); day.setHours(0, 0, 0, 0);
  const diff = Math.round((day - today) / 86400000);
  if (diff === 0) return 'Today';
  if (diff === 1) return 'Tomorrow';
  return d.toLocaleDateString([], { weekday: 'short', day: 'numeric', month: 'short' });
}
function soccerKickoffLabel(m) {
  const ts = m.kickoff_utc * 1000;
  const time = new Date(ts).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
  return `${soccerDayLabel(ts)} · ${time}`;
}
function soccerRelativeLabel(m, status) {
  const mins = Math.round((m.kickoff_utc * 1000 - Date.now()) / 60000);
  if (status === 'live') {
    if (mins >= 0) return 'Starting now';
    const ago = -mins;
    return ago < 60 ? `Started ${ago}m ago` : `Started ${Math.floor(ago / 60)}h ${ago % 60}m ago`;
  }
  if (mins < 1) return 'Starting now';
  if (mins < 60) return `in ${mins}m`;
  const h = Math.floor(mins / 60);
  const r = mins % 60;
  if (h < 24) return r ? `in ${h}h ${r}m` : `in ${h}h`;
  const d = Math.floor(h / 24);
  return `in ${d}d ${h % 24}h`;
}

function soccerVisible() {
  const q = state.soccer.query.trim().toLowerCase();
  const now = Date.now();
  return state.soccer.matches
    .map((m) => ({ m, status: soccerStatusOf(m, now) }))
    .filter(({ m, status }) => status !== 'ended'
      && (state.soccer.filter === 'all' || state.soccer.filter === status)
      && (!q || m.name.toLowerCase().includes(q)))
    .sort((a, b) => (a.status === b.status
      ? a.m.kickoff_utc - b.m.kickoff_utc
      : a.status === 'live' ? -1 : 1));
}

function soccerReminderEvent(m) {
  const parts = String(m.name || '').split(/\s+vs\s+/i);
  return {
    id: 'soccer:' + m.id,
    start_timestamp: m.kickoff_utc,
    team1: { name: parts[0] || m.name },
    team2: { name: parts[1] || '' },
    tournament: { name: 'Soccer Streams' },
  };
}

function soccerRow(m, status) {
  const row = document.createElement('button');
  row.type = 'button';
  const playing = !!(state.soccer.watching && state.soccer.watching.id === m.id);
  row.className = 'soccer-row' + (status === 'live' ? ' is-live' : '')
    + (playing ? ' is-playing' : '');
  row.setAttribute('aria-label', `Watch ${m.name}`);
  const ico = document.createElement('span');
  ico.className = 'soccer-ico';
  ico.innerHTML = SOCCER_BALL_SVG;
  const main = document.createElement('span');
  main.className = 'soccer-main';
  const name = document.createElement('span');
  name.className = 'soccer-name';
  name.textContent = m.name;
  const sub = document.createElement('span');
  sub.className = 'soccer-sub';
  sub.innerHTML = (status === 'live'
    ? '<span class="mc-live"><span class="live-dot"></span>LIVE</span><span class="mc-sep">·</span>'
    : '')
    + `<span>${esc(soccerKickoffLabel(m))}</span><span class="mc-sep">·</span>`
    + `<span>${esc(soccerRelativeLabel(m, status))}</span>`;
  main.appendChild(name);
  main.appendChild(sub);
  const right = document.createElement('span');
  right.className = 'soccer-right';
  if (status !== 'live') right.appendChild(bellButton(soccerReminderEvent(m)));
  const pill = document.createElement('span');
  pill.className = 'play-pill';
  pill.innerHTML = PLAY_SVG + `<span>${playing ? 'Playing' : 'Watch'}</span>`;
  right.appendChild(pill);
  row.appendChild(ico);
  row.appendChild(main);
  row.appendChild(right);
  row.addEventListener('click', () => openSoccerWatch(m));
  return row;
}

function renderSoccer() {
  if (!els.soccerMatches) return;
  clearNoAnim(els.soccerMatches);
  const visible = soccerVisible();
  const liveCount = state.soccer.matches
    .filter((m) => soccerStatusOf(m) === 'live').length;
  const upcomingCount = state.soccer.matches
    .filter((m) => soccerStatusOf(m) === 'upcoming').length;
  const updated = state.soccer.fetchedAt
    ? ' · updated ' + new Date(state.soccer.fetchedAt * 1000)
      .toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })
    : '';
  els.soccerStatus.textContent = state.loaded.soccer
    ? `${liveCount} live · ${upcomingCount} upcoming${updated}`
      + (MOCK ? ' · demo data (no desktop shell)' : '')
    : 'Loading matches…';
  els.soccerMatches.innerHTML = '';
  // Live first as one group, then upcoming grouped by local day —
  // the same group chrome as Home's tournament sections.
  const groups = [];
  const live = visible.filter((v) => v.status === 'live');
  if (live.length) groups.push({ title: 'Live now', items: live });
  visible.filter((v) => v.status !== 'live').forEach((v) => {
    const title = soccerDayLabel(v.m.kickoff_utc * 1000);
    const last = groups[groups.length - 1];
    if (last && last.title === title) last.items.push(v);
    else groups.push({ title, items: [v] });
  });
  groups.forEach((g) => {
    const sec = document.createElement('div');
    sec.className = 'tournament-group';
    const head = document.createElement('div');
    head.className = 't-head';
    head.innerHTML = `<span>${esc(g.title)}</span><span class="t-count">${g.items.length}</span>`;
    const rows = document.createElement('div');
    rows.className = 'event-rows';
    g.items.forEach(({ m, status }) => rows.appendChild(soccerRow(m, status)));
    sec.appendChild(head);
    sec.appendChild(rows);
    els.soccerMatches.appendChild(sec);
  });
  els.soccerEmpty.classList.toggle('hidden', visible.length > 0 || !state.loaded.soccer);
  if (!visible.length && state.loaded.soccer) {
    els.soccerEmpty.textContent = state.soccer.query
      ? 'No matches match your search.'
      : state.soccer.filter === 'live'
        ? 'No live matches right now — check Upcoming.'
        : 'No matches here right now.';
  }
}

function showSoccerError(message) {
  els.soccerError.innerHTML = '<div class="err-icon" aria-hidden="true">'
    + '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 7.5 15.2 9.8 14 13.5H10L8.8 9.8Z"/><path d="M12 3v4.5M20.6 9.3l-5.4.5M17.3 19.2 14 13.5M6.7 19.2 10 13.5M3.4 9.3l5.4.5"/></svg></div>'
    + '<p class="soccer-error-title">Soccer matches could not be loaded</p>'
    + `<p class="soccer-error-body">${esc(message)} Check your connection and try again.</p>`
    + '<div class="err-actions"><button class="btn primary" id="btnSoccerRetry" type="button">Try again</button></div>';
  els.soccerError.classList.remove('hidden');
  const retry = $('btnSoccerRetry');
  if (retry) retry.onclick = () => loadSoccer(true);
}

async function loadSoccer(force) {
  if (loadInFlight.soccer) return loadInFlight.soccer;
  const cached = state.loaded.soccer && state.soccer.matches.length > 0;
  if (!cached) {
    showSkeletons(els.soccerLoading, 6, 'skel-row');
    els.soccerStatus.textContent = 'Loading matches…';
  }
  els.soccerError.classList.add('hidden');
  if (els.btnSoccerRefresh) els.btnSoccerRefresh.disabled = true;
  const run = (async () => {
    try {
      const res = await invoke('get_soccer_streams', { force: !!force });
      state.soccer.matches = asArray(res && res.matches);
      state.soccer.fetchedAt = (res && res.fetched_at) || Math.floor(Date.now() / 1000);
      state.loaded.soccer = true;
      els.soccerLoading.classList.add('hidden');
      if (cached) renderQuiet(els.soccerMatches, renderSoccer);
      else renderSoccer();
      syncSoccerPlayerBar();
    } catch (e) {
      els.soccerLoading.classList.add('hidden');
      if (cached) {
        // Keep the list on screen; a failed background refresh is
        // a toast, not an error page replacing good content.
        toast('Could not refresh soccer matches — showing the last loaded list.');
        renderSoccer();
        return;
      }
      showSoccerError(errText(e) === 'failed'
        ? 'The match source did not answer.'
        : `The match source did not answer (${errText(e)}).`);
      els.soccerStatus.textContent = 'Matches failed to load.';
      els.soccerEmpty.classList.add('hidden');
    } finally {
      if (els.btnSoccerRefresh) els.btnSoccerRefresh.disabled = false;
    }
  })();
  loadInFlight.soccer = run;
  try { await run; } finally { if (loadInFlight.soccer === run) loadInFlight.soccer = null; }
}

function startSoccerTimers() {
  stopSoccerTimers();
  // Auto-refresh every 5 minutes while the page is open (the
  // player window itself is never touched by a refresh).
  soccerRefreshTimer = setInterval(() => {
    if (state.tab === 'soccer') loadSoccer(true);
  }, SOCCER_REFRESH_MS);
  soccerTickTimer = setInterval(() => {
    if (state.tab !== 'soccer') return;
    if (state.soccer.watching) syncSoccerPlayerBar();
    if (state.loaded.soccer) renderQuiet(els.soccerMatches, renderSoccer);
  }, SOCCER_TICK_MS);
}
function stopSoccerTimers() {
  if (soccerRefreshTimer) clearInterval(soccerRefreshTimer);
  if (soccerTickTimer) clearInterval(soccerTickTimer);
  soccerRefreshTimer = null;
  soccerTickTimer = null;
}

// Embed references were already pinned to the embed host in Rust;
// check again here (and again in Rust before the window opens) so
// the player window can never be pointed elsewhere by a malformed
// payload. Demo mode uses a local placeholder.
function soccerEmbedAllowed(url) {
  if (MOCK && typeof url === 'string' && url.startsWith('data:text/html')) return true;
  try {
    const u = new URL(url);
    return u.protocol === 'https:'
      && (u.hostname === 'beststreameast.xyz' || u.hostname.endsWith('.beststreameast.xyz'));
  } catch { return false; }
}

function syncSoccerPlayerBar() {
  const m = state.soccer.watching;
  if (!els.soccerPlayerBar) return;
  els.soccerPlayerBar.classList.toggle('hidden', !m);
  if (!m) return;
  const status = soccerStatusOf(m);
  els.soccerPlayerTitle.textContent = m.name;
  const where = state.soccer.watchingMode === 'direct'
    ? 'Playing in the VertexTV player'
    : state.soccer.watchingMode === 'resolving'
      ? 'Finding the stream for the VertexTV player'
      : 'Playing in the Soccer player window';
  els.soccerPlayerSub.textContent =
    `${where} · Kickoff ${soccerKickoffLabel(m)} · ${soccerRelativeLabel(m, status)}`;
  syncSoccerDiag();
  if (els.btnSoccerFocus) {
    els.btnSoccerFocus.classList.toggle('hidden', state.soccer.watchingMode !== 'window');
  }
  els.soccerPlayerLive.classList.toggle('hidden', status !== 'live');
}

// Player-window diagnostics (Rust `soccer-player:diag` events:
// navigation / page-load / popup / page-title / video state,
// hosts only, never URLs). The bar shows the latest state plus
// the host trail, so a play that stops shows exactly where:
// still loading, loaded but no video, a blocked popup, or a
// Cloudflare interstitial title.
function soccerDiagLabel(d) {
  const host = d.host ? ` ${d.host}` : '';
  switch (d.kind) {
    case 'opening':
      if (d.detail === 'restoring page') return 'Restoring page…';
      return host ? `Loading${host}…` : 'Loading…';
    case 'nav': return `Navigating to${host}…`;
    case 'nav-blocked': return `Navigation blocked${host ? ' to' + host : ''}`;
    case 'loading': return `Loading${host}…`;
    case 'loaded': return `Page loaded${host} — waiting for video…`;
    case 'title': return `Player page: ${d.detail}`;
    case 'player': return `Player state: ${d.detail}`;
    case 'popup': return `Popup handled${host} (${d.detail})`;
    case 'popup-blocked': return `Popup blocked${host}`;
    case 'capture': return d.host ? `${d.detail} (${d.host})` : d.detail;
    default: return d.detail || d.kind;
  }
}
function syncSoccerDiag() {
  if (!els.soccerPlayerDiag) return;
  const trail = state.soccer.diag;
  const show = !!state.soccer.watching
    && (state.soccer.watchingMode === 'window'
      || state.soccer.watchingMode === 'resolving') && trail.length > 0;
  els.soccerPlayerDiag.classList.toggle('hidden', !show);
  if (!show) { els.soccerPlayerDiag.textContent = ''; return; }
  const latest = trail[trail.length - 1];
  const hosts = [];
  for (const d of trail) {
    if (d.host && hosts[hosts.length - 1] !== d.host) hosts.push(d.host);
  }
  let text = soccerDiagLabel(latest);
  const noVideo = trail.some((d) => d.kind === 'player' && /no-video|video-no-source/.test(d.detail || ''));
  const playing = trail.some((d) => d.kind === 'player' && /playing/.test(d.detail || ''));
  if (noVideo && !playing) {
    text += ' — if no video appears, use Open in browser.';
  }
  if (hosts.length > 1) text += ` (via ${hosts.slice(-4).join(' → ')})`;
  els.soccerPlayerDiag.textContent = text;
}
function onSoccerDiag(payload) {
  if (!payload || typeof payload.kind !== 'string') return;
  const clean = (v, n) => String(v || '').replace(/[\u0000-\u001f\u007f]/g, ' ').slice(0, n);
  state.soccer.diag.push({
    kind: clean(payload.kind, 24),
    host: clean(payload.host, 120),
    detail: clean(payload.detail, 200),
  });
  if (state.soccer.diag.length > 12) {
    state.soccer.diag.splice(0, state.soccer.diag.length - 12);
  }
  state.soccer.siteDiag.push(state.soccer.diag[state.soccer.diag.length - 1]);
  if (state.soccer.siteDiag.length > 12) {
    state.soccer.siteDiag.splice(0, state.soccer.siteDiag.length - 12);
  }
  syncSoccerDiag();
  syncSoccerCaptureStatus();
  syncSoccerSiteStatus();
}

// Finding-stream panel: shown while resolve_soccer_stream runs
// (direct check, then visible-helper capture up to 45 s). The
// frontend measures the host and passes bounds to Rust, which
// positions the child webview exactly over it (same pattern as
// the soccer site webview); ResizeObserver keeps it glued on
// window resize / sidebar collapse. The page inside is muted
// and clickable — if a play button shows, the user can tap it.
let soccerCaptureVisible = false;
function soccerCaptureBounds() {
  if (!els.soccerCaptureHost) return null;
  const r = els.soccerCaptureHost.getBoundingClientRect();
  if (!r || !(r.width >= 50) || !(r.height >= 50)
      || !Number.isFinite(r.left) || !Number.isFinite(r.top)) return null;
  return { x: r.left, y: r.top, width: r.width, height: r.height };
}
// Bounds for a resolve call: the panel host normally; centred
// over the app player during recovery re-resolve (the panel
// itself is behind the player then, but the helper webview
// paints above it and must stay visible/clickable).
function soccerCaptureResolveBounds() {
  const root = $('player-root');
  if (root && !root.hidden && window.innerWidth >= 200 && window.innerHeight >= 200) {
    const width = Math.min(854, window.innerWidth - 48);
    const height = Math.min(480, Math.round(width * 9 / 16), window.innerHeight - 96);
    if (width >= 50 && height >= 50) {
      return {
        x: Math.round((window.innerWidth - width) / 2),
        y: Math.round((window.innerHeight - height) / 2),
        width, height,
      };
    }
  }
  return soccerCaptureBounds();
}
function showSoccerCapturePanel() {
  soccerCaptureVisible = true;
  if (els.soccerCapturePanel) {
    els.soccerCapturePanel.classList.remove('hidden');
    // Keep the panel (and its measured bounds) on screen even
    // when Watch was clicked on a row far down the list.
    if (els.soccerCapturePanel.scrollIntoView) {
      els.soccerCapturePanel.scrollIntoView({ block: 'nearest' });
    }
  }
  if (els.soccerCaptureStatus) {
    els.soccerCaptureStatus.textContent = 'Checking direct stream…';
  }
}
function hideSoccerCapturePanel() {
  soccerCaptureVisible = false;
  if (els.soccerCapturePanel) els.soccerCapturePanel.classList.add('hidden');
}
function syncSoccerCaptureStatus() {
  if (!soccerCaptureVisible || !els.soccerCaptureStatus) return;
  const trail = state.soccer.diag;
  if (!trail.length) return;
  els.soccerCaptureStatus.textContent = soccerDiagLabel(trail[trail.length - 1]);
}

// Last-resort playback: the embed page in the system browser
// (Rust re-pins the embed host before opening). The match stays
// watchable even if both in-app paths fail on this PC.
async function openSoccerInBrowser(m) {
  const match = m || state.soccer.watching || soccerFailedMatch;
  if (!match || !soccerEmbedAllowed(match.embed_url)) {
    toast('This match has no playable embed right now.');
    return false;
  }
  try {
    await invoke('open_soccer_in_browser', { embedUrl: match.embed_url });
    toast(MOCK
      ? 'Demo data — in the desktop app the match opens in your browser.'
      : 'Match opened in your browser.');
    return true;
  } catch (e) {
    toast('Could not open the match in your browser.');
    return false;
  }
}

// Clean monochrome error card (same Apple-style treatment as the
// list error — no red/orange) when the player window cannot be
// opened. There is no iframe fallback: the embed host refuses
// framing, so a fallback frame would only show the same refusal.
function showSoccerPlayerError(m, message) {
  soccerFailedMatch = m || null;
  if (!els.soccerPlayerError) return;
  els.soccerPlayerError.innerHTML = '<div class="err-icon" aria-hidden="true">'
    + '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 7.5 15.2 9.8 14 13.5H10L8.8 9.8Z"/><path d="M12 3v4.5M20.6 9.3l-5.4.5M17.3 19.2 14 13.5M6.7 19.2 10 13.5M3.4 9.3l5.4.5"/></svg></div>'
    + '<p class="soccer-error-title">The player window could not be opened</p>'
    + `<p class="soccer-error-body">${esc(message)} The match list is still here — try again, or pick another match.</p>`
    + '<div class="err-actions"><button class="btn primary" id="btnSoccerPlayerRetry" type="button">Try again</button>'
    + '<button class="btn" id="btnSoccerPlayerBrowser" type="button">Open in browser</button>'
    + '<button class="btn" id="btnSoccerPlayerDismiss" type="button">Dismiss</button></div>';
  els.soccerPlayerError.classList.remove('hidden');
  const retry = $('btnSoccerPlayerRetry');
  if (retry) retry.onclick = () => { if (soccerFailedMatch) openSoccerWatch(soccerFailedMatch); };
  const browser = $('btnSoccerPlayerBrowser');
  if (browser) browser.onclick = () => { if (soccerFailedMatch) openSoccerInBrowser(soccerFailedMatch); };
  const dismiss = $('btnSoccerPlayerDismiss');
  if (dismiss) dismiss.onclick = hideSoccerPlayerError;
}
function hideSoccerPlayerError() {
  soccerFailedMatch = null;
  if (els.soccerPlayerError) els.soccerPlayerError.classList.add('hidden');
}

// Direct-first watch: pre-resolve through Rust (embed -> validated
// manifest -> loopback proxy session). Success opens the app's own
// player; the stream option re-resolves fresh whenever the player
// asks again (recovery / retry), never reusing a stale session.
// Any resolve failure — or the player later reporting total
// playback failure via onError — falls back to the dedicated
// embed window with a toast, so a match always opens somehow.
let soccerDirectKey = null; // player key of the direct session
async function openSoccerWatch(m) {
  if (!m || !soccerEmbedAllowed(m.embed_url)) {
    toast('This match has no playable embed right now.');
    return false;
  }
  blurActiveForPlayer();
  state.soccer.diag = [];
  const token = ++soccerOpenToken;
  // Show the now-playing bar in its resolving state right away:
  // direct check, then capture (up to ~25 s) report stage lines
  // into it, and Close player cancels the capture in Rust.
  state.soccer.watching = m;
  state.soccer.watchingMode = 'resolving';
  soccerDirectKey = null;
  syncSoccerPlayerBar();
  showSoccerCapturePanel();
  renderSoccer();
  // Measure after layout settles so Rust can place the visible
  // capture panel exactly over the host.
  await new Promise((r) => requestAnimationFrame(r));
  if (token !== soccerOpenToken) { hideSoccerCapturePanel(); return false; }
  let resolved = null;
  try {
    resolved = await invoke('resolve_soccer_stream', {
      embedUrl: m.embed_url, title: m.name, ...(soccerCaptureResolveBounds() || {}),
    });
  } catch { resolved = null; }
  hideSoccerCapturePanel();
  if (token !== soccerOpenToken) return false;
  if (resolved && (resolved.proxy_url || resolved.url)) {
    hideSoccerPlayerError();
    invoke('close_soccer_player').catch(() => {});
    state.soccer.watching = m;
    state.soccer.watchingMode = 'direct';
    soccerDirectKey = 'soccer:' + m.id;
    syncSoccerPlayerBar();
    renderSoccer();
    let first = resolved;
    playStreams(m.name, 'Soccer Streams', soccerStatusOf(m) === 'live',
      [{
        label: 'Soccer Streams',
        resolve: async () => {
          if (first) { const r = first; first = null; return r; }
          // Player recovery re-resolve: show the panel again so
          // the capture helper is visible/clickable, not hidden
          // behind the player.
          showSoccerCapturePanel();
          try {
            return await invoke('resolve_soccer_stream', {
              embedUrl: m.embed_url, title: m.name, ...(soccerCaptureResolveBounds() || {}),
            });
          } finally { hideSoccerCapturePanel(); }
        },
      }], 0, { key: soccerDirectKey, reconnect: true });
    return true;
  }
  toast('Own-player playback did not work for this match — opening the player window.');
  return openSoccerWindow(m, token);
}

async function openSoccerWindow(m, token) {
  const P = playerApi();
  if (P && P.ctx && String(P.ctx.key || '').startsWith('soccer:')
      && state.soccer.watchingMode === 'direct'
      && (!state.soccer.watching || state.soccer.watching.id !== m.id)) {
    try { P.close(); } catch { /* already closed */ }
  }
  try {
    await invoke('open_soccer_player', { embedUrl: m.embed_url, title: m.name });
  } catch (e) {
    if (token !== soccerOpenToken) return false;
    const msg = errText(e);
    showSoccerPlayerError(m, msg === 'failed'
      ? 'The soccer player window did not open.'
      : `The soccer player window did not open (${msg}).`);
    return false;
  }
  if (token !== soccerOpenToken) return false;
  hideSoccerPlayerError();
  state.soccer.watching = m;
  state.soccer.watchingMode = 'window';
  soccerDirectKey = null;
  syncSoccerPlayerBar();
  renderSoccer();
  if (MOCK) toast('Demo data — in the desktop app the match opens in the Soccer player window.');
  return true;
}

// The own player exhausted its recovery ladder on a direct soccer
// stream (player.js onError): close it and fall back to the embed
// window for the same match, once.
function onSoccerDirectFailed() {
  const m = state.soccer.watching;
  if (!m || state.soccer.watchingMode !== 'direct') return;
  const P = playerApi();
  if (!P || !P.ctx || P.ctx.key !== soccerDirectKey) return;
  state.soccer.watchingMode = 'window'; // guard against re-entry
  toast('Direct playback failed — opening the player window.');
  const token = ++soccerOpenToken;
  try { P.close(); } catch { /* already closed */ }
  openSoccerWindow(m, token);
}
if (window.VertexPlayer) window.VertexPlayer.onError = onSoccerDirectFailed;

async function closeSoccerWatch() {
  soccerOpenToken++;
  hideSoccerCapturePanel();
  const wasWatching = !!state.soccer.watching;
  const wasDirect = state.soccer.watchingMode === 'direct';
  state.soccer.watching = null;
  state.soccer.watchingMode = null;
  state.soccer.diag = [];
  soccerDirectKey = null;
  syncSoccerPlayerBar();
  if (wasWatching) renderSoccer();
  if (wasDirect) {
    const P = playerApi();
    if (P && P.ctx && String(P.ctx.key || '').startsWith('soccer:')) {
      try { P.close(); } catch { /* already closed */ }
    }
  }
  try { await invoke('close_soccer_player'); } catch { /* already closed */ }
}

// The player window was closed from its own title bar: Rust
// emits soccer-player:closed and the list clears now-playing.
// (Direct playback has no window; its close is the player's own.)
function onSoccerPlayerClosed() {
  if (!state.soccer.watching || state.soccer.watchingMode !== 'window') return;
  state.soccer.watching = null;
  state.soccer.watchingMode = null;
  state.soccer.diag = [];
  syncSoccerPlayerBar();
  renderSoccer();
}
(() => {
  const listen = window.__TAURI__ && window.__TAURI__.event && window.__TAURI__.event.listen;
  if (typeof listen === 'function') {
    const p = listen('soccer-player:closed', () => onSoccerPlayerClosed());
    if (p && typeof p.catch === 'function') p.catch(() => {});
    const d = listen('soccer-player:diag', (ev) => onSoccerDiag(ev && ev.payload));
    if (d && typeof d.catch === 'function') d.catch(() => {});
  }
})();

// --- Soccer website in-app (child webview) ------------------------------
// Website mode is the secondary toggle: Rust positions a top-level child
// webview exactly over #soccerSiteHost (measured here, logical px
// = CSS px relative to the window client area). ResizeObserver on
// the host covers window resize, sidebar collapse/expand and
// toolbar wrap; a window resize listener is the fallback. Leaving
// the tab / switching to Match list / opening the app player
// hides + suspends it in Rust (about:blank, so no ghost audio);
// returning restores the page it was on. Match list mode keeps
// the whole native-list path above as fallback.

let soccerSiteVisible = false;
let soccerSiteToken = 0; // latest show/hide wins on rapid tab hops
let soccerSiteBoundsQueued = false;

function soccerSiteBounds() {
  if (!els.soccerSiteHost) return null;
  const r = els.soccerSiteHost.getBoundingClientRect();
  if (!r || r.width < 50 || r.height < 50) return null;
  return { x: r.left, y: r.top, width: r.width, height: r.height };
}

function syncSoccerSiteStatus() {
  if (!els.soccerSiteStatus) return;
  const trail = state.soccer.siteDiag;
  if (!trail.length) {
    els.soccerSiteStatus.textContent = 'Loading soccer site…';
    return;
  }
  const latest = trail[trail.length - 1];
  const hosts = [];
  for (const d of trail) {
    if (d.host && hosts[hosts.length - 1] !== d.host) hosts.push(d.host);
  }
  let text = soccerDiagLabel(latest);
  // No-video is normal on the category list; only hint at the
  // browser fallback once an embed page has actually loaded.
  const onEmbed = trail.some((d) => d.host === 'beststreameast.xyz'
    || (d.host && d.host.endsWith('.beststreameast.xyz')));
  const noVideo = trail.some((d) => d.kind === 'player' && /no-video|video-no-source/.test(d.detail || ''));
  const playing = trail.some((d) => d.kind === 'player' && /playing/.test(d.detail || ''));
  if (onEmbed && noVideo && !playing) {
    text += ' — if no video appears, use Open in browser.';
  }
  if (hosts.length > 1) text += ` (via ${hosts.slice(-4).join(' → ')})`;
  else if (hosts.length === 1 && !latest.host) text += ` · ${hosts[0]}`;
  els.soccerSiteStatus.textContent = text;
}

function soccerSiteWanted() {
  if (state.tab !== 'soccer' || state.soccer.mode !== 'site') return false;
  const root = $('player-root');
  if (root && !root.hidden) return false; // app player covers content
  return true;
}

async function showSoccerSite() {
  if (!soccerSiteWanted()) return false;
  const token = ++soccerSiteToken;
  // Measure after layout settles (tab switch just unhid the view).
  await new Promise((r) => requestAnimationFrame(r));
  if (token !== soccerSiteToken || !soccerSiteWanted()) return false;
  const bounds = soccerSiteBounds();
  if (!bounds) return false;
  try {
    await invoke('soccer_site_show', bounds);
  } catch (e) {
    if (token !== soccerSiteToken) return false;
    soccerSiteVisible = false;
    if (els.soccerSiteStatus) {
      els.soccerSiteStatus.textContent = 'The soccer site could not be opened inside the app — use Open in browser, or the Match list.';
    }
    if (els.soccerSiteFallbackText) {
      els.soccerSiteFallbackText.textContent = 'The soccer site could not be opened inside VertexTV on this PC. Open it in your browser, or use the match list.';
    }
    return false;
  }
  if (token !== soccerSiteToken || !soccerSiteWanted()) {
    // A hide landed while creation was in flight; Rust serialized
    // the two, but command order is not guaranteed — hide again
    // so a suspended page never keeps playing off-tab.
    soccerSiteVisible = false;
    invoke('soccer_site_hide').catch(() => {});
    return false;
  }
  soccerSiteVisible = true;
  if (MOCK && els.soccerSiteStatus) {
    els.soccerSiteStatus.textContent = 'Demo data — in the desktop app the soccer site loads here.';
  }
  // The view-enter animation (first visit) shifts the host for
  // ~260 ms; re-sync once it settles so the webview lands exact.
  setTimeout(syncSoccerSiteBounds, 350);
  return true;
}

function hideSoccerSite() {
  soccerSiteToken++;
  if (!soccerSiteVisible) return;
  soccerSiteVisible = false;
  invoke('soccer_site_hide').catch(() => {});
}

function syncSoccerSiteBounds() {
  if (!soccerSiteVisible || !soccerSiteWanted()) return;
  const bounds = soccerSiteBounds();
  if (bounds) invoke('soccer_site_set_bounds', bounds).catch(() => {});
}

function queueSoccerSiteBounds() {
  if (soccerSiteBoundsQueued) return;
  soccerSiteBoundsQueued = true;
  requestAnimationFrame(() => {
    soccerSiteBoundsQueued = false;
    syncSoccerSiteBounds();
  });
}

function setSoccerMode(mode) {
  state.soccer.mode = mode === 'site' ? 'site' : 'list';
  if (els.soccerView) {
    els.soccerView.classList.toggle('soccer-site-mode', state.soccer.mode === 'site');
  }
  if (els.soccerModeSeg) {
    els.soccerModeSeg.querySelectorAll('.seg-btn').forEach((b) => {
      b.classList.toggle('active', b.dataset.soccerMode === state.soccer.mode);
    });
  }
  if (state.soccer.mode === 'site') {
    showSoccerSite();
  } else {
    hideSoccerSite();
    if (state.loaded.soccer) renderSoccer();
    if (!state.loaded.soccer || Date.now() - state.soccer.fetchedAt * 1000 > 60000) {
      loadSoccer(false);
    }
  }
}

async function soccerSiteAction(action) {
  try {
    await invoke('soccer_site_action', { action });
  } catch { /* status line already shows where it stopped */ }
}

async function openSoccerSiteInBrowser() {
  try {
    await invoke('soccer_site_open_in_browser');
    toast(MOCK
      ? 'Demo data — in the desktop app the soccer site opens in your browser.'
      : 'Soccer site opened in your browser.');
  } catch {
    toast('Could not open the soccer site in your browser.');
  }
}

if (els.soccerModeSeg) {
  els.soccerModeSeg.querySelectorAll('.seg-btn').forEach((b) => {
    b.addEventListener('click', () => setSoccerMode(b.dataset.soccerMode));
  });
}
if (els.btnSoccerSiteBack) els.btnSoccerSiteBack.addEventListener('click', () => soccerSiteAction('back'));
if (els.btnSoccerSiteRefresh) els.btnSoccerSiteRefresh.addEventListener('click', () => soccerSiteAction('refresh'));
if (els.btnSoccerSiteHome) els.btnSoccerSiteHome.addEventListener('click', () => soccerSiteAction('home'));
if (els.btnSoccerSiteBrowser) els.btnSoccerSiteBrowser.addEventListener('click', () => openSoccerSiteInBrowser());
if (els.btnSoccerSiteFallbackBrowser) els.btnSoccerSiteFallbackBrowser.addEventListener('click', () => openSoccerSiteInBrowser());
if (els.btnSoccerSiteFallbackList) els.btnSoccerSiteFallbackList.addEventListener('click', () => setSoccerMode('list'));
// Host geometry changes (window resize, sidebar collapse/expand,
// toolbar wrap) reposition the native webview over the host.
if (typeof ResizeObserver === 'function' && els.soccerSiteHost) {
  new ResizeObserver(queueSoccerSiteBounds).observe(els.soccerSiteHost);
}
window.addEventListener('resize', queueSoccerSiteBounds);
// The app player (full or mini) floats over the content area; the
// native child webview would cover it, so suspend the site while
// the player is open and restore it when the player closes.
if (typeof MutationObserver === 'function') {
  const playerRoot = $('player-root');
  if (playerRoot) {
    new MutationObserver(() => {
      if (!playerRoot.hidden) hideSoccerSite();
      else showSoccerSite();
    }).observe(playerRoot, { attributes: true, attributeFilter: ['hidden'] });
  }
}

function syncSoccerSeg() {
  if (!els.soccerSeg) return;
  els.soccerSeg.querySelectorAll('.seg-btn').forEach((b) => {
    b.classList.toggle('active', b.dataset.soccerFilter === state.soccer.filter);
  });
}
if (els.soccerSeg) {
  els.soccerSeg.querySelectorAll('.seg-btn').forEach((b) => {
    b.addEventListener('click', () => {
      state.soccer.filter = b.dataset.soccerFilter || 'all';
      syncSoccerSeg();
      renderSoccer();
      scheduleNavReplace();
    });
  });
}
wirePageSearch(els.soccerSearch, els.soccerSearchClear, (value) => {
  state.soccer.query = value;
  renderSoccer();
  scheduleNavReplace();
});
if (els.btnSoccerRefresh) {
  els.btnSoccerRefresh.addEventListener('click', () => loadSoccer(true));
}
if (els.btnSoccerFocus) {
  els.btnSoccerFocus.addEventListener('click', async () => {
    let focused = false;
    try { focused = await invoke('focus_soccer_player'); } catch { focused = false; }
    if (!focused && state.soccer.watching && state.soccer.watchingMode === 'window') openSoccerWatch(state.soccer.watching);
  });
}
if (els.btnSoccerReload) {
  els.btnSoccerReload.addEventListener('click', () => {
    if (state.soccer.watching) openSoccerWatch(state.soccer.watching);
  });
}
if (els.btnSoccerClose) {
  els.btnSoccerClose.addEventListener('click', () => closeSoccerWatch());
}
if (els.btnSoccerBrowser) {
  els.btnSoccerBrowser.addEventListener('click', () => openSoccerInBrowser());
}
if (els.btnSoccerCaptureCancel) {
  els.btnSoccerCaptureCancel.addEventListener('click', () => closeSoccerWatch());
}
if (typeof ResizeObserver === 'function' && els.soccerCaptureHost) {
  new ResizeObserver(() => {
    if (!soccerCaptureVisible) return;
    const bounds = soccerCaptureBounds();
    if (bounds) invoke('soccer_capture_set_bounds', bounds).catch(() => {});
  }).observe(els.soccerCaptureHost);
}

// Test / integrator hook (tests/soccer.test.js).
window.VertexSoccer = {
  loadSoccer, renderSoccer, openSoccerWatch, closeSoccerWatch,
  onSoccerPlayerClosed, showSoccerPlayerError, onSoccerDiag,
  openSoccerInBrowser, soccerDiagLabel,
  showSoccerSite, hideSoccerSite, setSoccerMode, soccerSiteAction,
  openSoccerSiteInBrowser, syncSoccerSiteStatus,
  soccerStatusOf, soccerVisible, soccerEmbedAllowed, onSoccerDirectFailed,
  soccerCaptureBounds, showSoccerCapturePanel, hideSoccerCapturePanel,
  SOCCER_REFRESH_MS, state,
};

// --- refresh / settings --------------------------------------------------------

async function refreshAll() {
  els.refresh.disabled = true;
  els.refresh.classList.add('spinning');
  try {
    await invoke('refresh_feeds').catch(() => {});
    state.loaded = { home: false, channels: false, highlights: false, scores: false, iptv: state.loaded.iptv, soccer: state.loaded.soccer };
    await loadEvents(true);
    if (state.tab === 'channels') await loadChannels(true);
    if (state.tab === 'highlights') await loadHighlights(true);
    if (state.tab === 'scores') await loadScores(true);
    if (state.tab === 'soccer') await loadSoccer(true);
    toast('Feeds refreshed.');
  } finally {
    els.refresh.disabled = false;
    els.refresh.classList.remove('spinning');
  }
}

function applySettingsToPlayer() {
  const P = playerApi();
  if (P && P.setQualityPref) P.setQualityPref(state.qualityPref, state.forceLow);
  applyBufferPref();
}

// --- wiring -------------------------------------------------------------------

els.sideTabs.forEach((b) => b.addEventListener('click', () => goTab(b.dataset.tab)));
document.querySelectorAll('.side-match').forEach((b) => b.addEventListener('click', () => setStatusFilter(b.dataset.status)));
els.scoreSeg.querySelectorAll('.seg-btn').forEach((b) => b.addEventListener('click', () => {
  state.scoreSport = b.dataset.sport;
  els.scoreSeg.querySelectorAll('.seg-btn').forEach((x) => x.classList.toggle('active', x === b));
  loadScores(false);
  scheduleNavReplace();
}));
// Home / Highlights page searches (created here — index.html ships
// only Channels / IPTV): same shell, right of the chips/toolbar row.
if (els.homeFilterRow && !$('homeSearch')) {
  els.homeFilterRow.appendChild(makePageSearch('homeSearch', 'Search matches…', 'Search matches'));
}
els.homeSearch = $('homeSearch');
els.homeSearchClear = $('homeSearchClear');
if (els.viewHighlights && !$('hlSearch')) {
  const row = document.createElement('div');
  row.className = 'filter-row';
  row.appendChild(makePageSearch('hlSearch', 'Search highlights…', 'Search highlights'));
  els.viewHighlights.insertBefore(row, els.viewHighlights.firstChild);
}
els.hlSearch = $('hlSearch');
els.hlSearchClear = $('hlSearchClear');
wirePageSearch(els.homeSearch, els.homeSearchClear, (value) => {
  state.homeQuery = value;
  renderEvents();
  scheduleNavReplace();
});
wirePageSearch(els.hlSearch, els.hlSearchClear, (value) => {
  state.hlQuery = value;
  state.hlShown = 400;
  renderHighlights();
  scheduleNavReplace();
});
wirePageSearch(els.channelSearch, els.channelSearchClear, (value) => {
  state.channelQuery = value;
  renderChannels();
  scheduleNavReplace();
});
wirePageSearch(els.iptvSearch, els.iptvSearchClear, (value) => {
  state.iptv.query = value;
  if (state.iptv.browse) renderIptvBrowse();
  scheduleNavReplace();
});
wireGlobalSearch();
els.favFilter.addEventListener('click', () => {
  // Favourites lives in the sidebar on every tab. From another tab it
  // jumps home and turns the filter on; on Home it toggles.
  const toHome = state.tab !== 'home';
  if (toHome) goTab('home');
  state.favOnly = toHome ? true : !state.favOnly;
  syncFavBtn();
  if (state.tab === 'home') renderEvents();
  else if (state.tab === 'channels') renderChannels();
  scheduleNavReplace();
});
els.refresh.addEventListener('click', refreshAll);
// Titlebar Back/Forward take the same transient-layer-first path
// as Alt+arrows / mouse side buttons, so Back from the Soccer
// embed (or a menu/sheet) closes that layer before history moves.
if (els.btnBack) els.btnBack.addEventListener('click', navBackAction);
if (els.btnForward) els.btnForward.addEventListener('click', navForwardAction);
// Mini restore moves the nav pointer onto the player entry (the
// player's own handler exits mini; registration order makes this
// run after it — either order lands in the same place).
const miniRestoreBtn = $('p-mini-restore');
if (miniRestoreBtn) miniRestoreBtn.addEventListener('click', () => restorePlayerEntry());
const miniBtn = $('p-mini');
if (miniBtn) {
  miniBtn.addEventListener('click', () => {
    if (!isMiniOpen() && navStack[navIdx] && navStack[navIdx].kind !== 'player') {
      restorePlayerEntry();
    }
  });
}
// Global back/forward: Alt+arrows, BrowserBack/Forward keys, mouse
// side buttons 3/4. Transient layers first (navBackAction). The
// player's own BrowserBack handler preventDefaults, so a full-player
// BrowserBack closes once, never twice. Ctrl+K focuses search.
window.addEventListener('keydown', (e) => {
  if ((e.ctrlKey || e.metaKey) && !e.altKey && (e.key === 'k' || e.key === 'K')) {
    if (isFullOpen()) return; // titlebar search is hidden in the full player
    e.preventDefault();
    if (els.globalSearchInput) {
      els.globalSearchInput.focus();
      if (els.globalSearchInput.select) els.globalSearchInput.select();
    }
    return;
  }
  if (e.defaultPrevented) return;
  const back = (e.altKey && e.key === 'ArrowLeft') || e.key === 'BrowserBack';
  const fwd = (e.altKey && e.key === 'ArrowRight') || e.key === 'BrowserForward';
  if (!back && !fwd) return;
  e.preventDefault();
  if (back) navBackAction();
  else navForwardAction();
});
window.addEventListener('mousedown', (e) => {
  if (e.button === 3 || e.button === 4) {
    e.preventDefault();
    if (e.button === 3) navBackAction();
    else navForwardAction();
  }
});
window.addEventListener('auxclick', (e) => {
  if (e.button === 3 || e.button === 4) e.preventDefault();
});
els.qualityPref.value = state.qualityPref;
els.forceLow.checked = state.forceLow;
els.qualityPref.addEventListener('change', () => {
  state.qualityPref = els.qualityPref.value;
  localStorage.setItem('vertex.quality', state.qualityPref);
  applySettingsToPlayer();
  toast('Preferred quality: ' + (state.qualityPref === 'auto' ? 'Auto' : state.qualityPref + 'p'));
});
els.forceLow.addEventListener('change', () => {
  state.forceLow = els.forceLow.checked;
  localStorage.setItem('vertex.forceLow', state.forceLow ? '1' : '0');
  applySettingsToPlayer();
  toast(state.forceLow ? 'Force low quality on' : 'Force low quality off');
});
if (els.bufferPref) {
  els.bufferPref.value = ['low', 'balanced', 'high'].includes(state.bufferPref)
    ? state.bufferPref : 'balanced';
  state.bufferPref = els.bufferPref.value;
  els.bufferPref.addEventListener('change', () => {
    state.bufferPref = els.bufferPref.value;
    try { localStorage.setItem('vertex.bufferPref', state.bufferPref); } catch { /* private mode */ }
    applyBufferPref();
    toast('Buffer size: ' + state.bufferPref);
  });
}
[els.proxyEnabled, els.proxyKind, els.proxyHost, els.proxyPort, els.proxyUsername, els.proxyPassword]
  .forEach((el) => {
    if (el) el.addEventListener('input', () => { proxyDirty = true; });
    if (el) el.addEventListener('change', () => { proxyDirty = true; });
  });
if (els.proxySave) els.proxySave.addEventListener('click', saveProxySettings);
if (els.highlightCacheClear) {
  els.highlightCacheClear.addEventListener('click', async () => {
    els.highlightCacheClear.disabled = true;
    try {
      await invoke('clear_highlight_cache');
      hlCacheState.clear();
      hlProgress.clear();
      if (state.loaded.highlights) renderHighlights();
      await loadHighlightCacheInfo();
      toast('Highlight cache cleared.');
    } catch (e) {
      toast('Could not clear highlight cache: ' + (e && e.message ? e.message : e));
    } finally {
      els.highlightCacheClear.disabled = false;
    }
  });
}
if (els.updateCheckBtn) {
  els.updateCheckBtn.addEventListener('click', async () => {
    // Updater.init() wires this button itself when the real updater
    // is present; this handler is the fallback for the stub, so a
    // click never checks twice.
    if (els.updateCheckBtn.dataset.updaterWired) return;
    if (els.updateStatus) els.updateStatus.textContent = 'Checking for updates…';
    try {
      const info = window.Updater && typeof window.Updater.check === 'function'
        ? await window.Updater.check(true) : null;
      // The updater owns #updateStatus when it writes there; only
      // fill the line when it left our placeholder untouched (stub).
      if (els.updateStatus && els.updateStatus.textContent === 'Checking for updates…') {
        els.updateStatus.textContent = info && info.available
          ? 'Update available' + (info.latest ? ': ' + info.latest : '') + '.'
          : 'You are up to date.';
      }
    } catch (e) {
      if (els.updateStatus) {
        els.updateStatus.textContent = 'Update check failed: ' + (e && e.message ? e.message : e);
      }
    }
  });
}

// --- IPTV wiring (v0.3.3) -----------------------------------------------------
// The two "add" buttons open the matching form; the empty-state
// buttons do the same. Each playlist row's Edit button opens the SAME
// form prefilled (openIptvEdit) with editing wording — state.iptv
// .editing holds the playlist id, null when adding. Forms validate in
// Rust (M3U fetch + parse, Xtream get_account_info) and report the
// error inline — nothing is stored until the server answers, so a
// failed edit leaves the stored playlist untouched, and Cancel never
// invokes anything. The Xtream password is never sent to this
// frontend: the edit form starts it blank, blank keeps the stored
// password, a typed one replaces it. The typed value is passed
// straight to the invoke; it is never kept in state or localStorage.

function iptvSetSelect(el, value, fallback) {
  el.value = [...el.options].some((o) => o.value === value) ? value : fallback;
}

// Reset both forms to their "New" state: blank fields, default
// options, add wording. Runs before an add form opens (so a cancelled
// edit never leaks its prefill into a new playlist) and after a save.
function iptvResetForms() {
  state.iptv.editing = null;
  els.m3uName.value = '';
  els.m3uUrl.value = '';
  els.m3uUa.value = '';
  els.m3uEnabled.checked = true;
  els.m3uFile.value = '';
  $('m3uFileRow').classList.remove('hidden');
  $('m3uFormTitle').textContent = 'New M3U playlist';
  $('btnM3uSave').textContent = 'Add playlist';
  $('btnM3uCancel').textContent = 'Back';
  els.xtName.value = '';
  els.xtUser.value = '';
  els.xtPass.value = '';
  els.xtPass.placeholder = '';
  $('xtPassDesc').textContent = 'Stored on this computer only, never shown or logged.';
  els.xtServer.value = '';
  els.xtDefaultUa.checked = true;
  els.xtEnabled.checked = true;
  els.xtInterval.value = 'daily';
  els.xtEnableChannels.checked = true;
  els.xtEnableMovies.checked = true;
  els.xtEnableSeries.checked = true;
  els.xtStreamType.value = 'ts';
  els.xtArchive.value = 'auto';
  els.xtLoadEpg.checked = true;
  els.xtAllGuides.checked = true;
  $('xtFormTitle').textContent = 'New Xtream Codes playlist';
  $('btnXtreamSave').textContent = 'Check account & add playlist';
  $('btnXtreamCancel').textContent = 'Back';
}

function iptvShowForm(which) {
  iptvResetForms();
  els.m3uError.classList.add('hidden');
  els.xtError.classList.add('hidden');
  showIptvSub(which);
  // The form is a nav place: Back returns to the list, Forward
  // re-opens the form (its DOM persists).
  const entry = viewEntry('iptv', which);
  entry.ui.editing = null;
  pushNav(entry);
}

// Edit: the same form as New, prefilled from the playlist's public
// view (which never carries a password). Presets edit like any
// other M3U playlist; if a preset's URL is edited away from the
// preset one, its restore row may reappear — by design.
function openIptvEdit(pl) {
  iptvResetForms();
  state.iptv.editing = pl.id;
  els.m3uError.classList.add('hidden');
  els.xtError.classList.add('hidden');
  if (pl.kind === 'xtream') {
    els.xtName.value = pl.title || '';
    els.xtUser.value = pl.username || '';
    // Always blank: blank keeps the stored password on save.
    els.xtPass.value = '';
    els.xtPass.placeholder = 'Leave blank to keep current password';
    $('xtPassDesc').textContent = 'Leave blank to keep the current password. Stored on this computer only, never shown or logged.';
    els.xtServer.value = pl.url || '';
    els.xtDefaultUa.checked = pl.use_default_ua !== false;
    els.xtEnabled.checked = pl.enabled !== false;
    iptvSetSelect(els.xtInterval, pl.update_interval, 'daily');
    els.xtEnableChannels.checked = pl.enable_channels !== false;
    els.xtEnableMovies.checked = pl.enable_movies !== false;
    els.xtEnableSeries.checked = pl.enable_series !== false;
    iptvSetSelect(els.xtStreamType, pl.stream_type, 'ts');
    iptvSetSelect(els.xtArchive, pl.archive_duration, 'auto');
    els.xtLoadEpg.checked = pl.load_epg !== false;
    els.xtAllGuides.checked = pl.use_all_guides !== false;
    $('xtFormTitle').textContent = 'Edit Xtream Codes playlist';
    $('btnXtreamSave').textContent = 'Save changes';
    $('btnXtreamCancel').textContent = 'Cancel';
    showIptvSub('xtream');
    pushNav(viewEntry('iptv', 'xtream'));
  } else {
    els.m3uName.value = pl.title || '';
    els.m3uUrl.value = pl.url || '';
    els.m3uUa.value = pl.user_agent || '';
    els.m3uEnabled.checked = pl.enabled !== false;
    // Editing re-fetches the URL; the file picker is add-only.
    $('m3uFileRow').classList.add('hidden');
    $('m3uFormTitle').textContent = 'Edit M3U playlist';
    $('btnM3uSave').textContent = 'Save changes';
    $('btnM3uCancel').textContent = 'Cancel';
    showIptvSub('m3u');
    pushNav(viewEntry('iptv', 'm3u'));
  }
}

// Custom playlists wiring: create/rename form, league-list view.
$('btnCustomNew').addEventListener('click', () => openCustomForm(null, 'list'));
$('btnCustomEmptyNew').addEventListener('click', () => openCustomForm(null, 'list'));
$('btnCustomCancel').addEventListener('click', () => {
  customFormFor = undefined;
  if (customFormReturn === 'customBrowse' && state.iptv.customId) {
    customReplacePlace('customBrowse', state.iptv.customId);
  } else {
    customReplacePlace('list');
  }
});
$('btnCustomSave').addEventListener('click', saveCustomForm);
$('customName').addEventListener('keydown', (e) => {
  if (e.key === 'Enter') { e.preventDefault(); saveCustomForm(); }
});
$('btnCustomBack').addEventListener('click', () => {
  iptvGoList();
  if (!state.loaded.iptv) loadIptvPlaylists();
  else renderIptvList();
});
$('btnCustomRename').addEventListener('click', () => {
  if (state.iptv.customId) openCustomForm(state.iptv.customId, 'customBrowse');
});
$('btnCustomDelete').addEventListener('click', (e) => {
  const pl = findCustomPlaylist(state.iptv.customId);
  if (!pl) return;
  const btn = e.currentTarget;
  // Two-step delete, same as the playlist rows.
  if (!btn.dataset.armed) {
    btn.dataset.armed = '1';
    btn.textContent = 'Confirm delete?';
    setTimeout(() => {
      delete btn.dataset.armed;
      btn.textContent = 'Delete';
    }, 4000);
    return;
  }
  delete btn.dataset.armed;
  btn.textContent = 'Delete';
  deleteCustomPlaylist(pl.id);
  state.iptv.customId = null;
  afterCustomMutation();
  toast(`Deleted custom playlist ${pl.name}.`);
  customReplacePlace('list');
});
$('btnCustomEmptyChannels').addEventListener('click', () => goTab('channels'));
$('btnCustomEmptyPlaylists').addEventListener('click', () => {
  iptvGoList();
  if (!state.loaded.iptv) loadIptvPlaylists();
  else renderIptvList();
});
$('btnIptvAddM3u').addEventListener('click', () => iptvShowForm('m3u'));
$('btnIptvEmptyM3u').addEventListener('click', () => iptvShowForm('m3u'));
$('btnIptvAddXtream').addEventListener('click', () => iptvShowForm('xtream'));
$('btnIptvEmptyXtream').addEventListener('click', () => iptvShowForm('xtream'));
// Cancel/Back: no invoke, nothing stored — the playlist is untouched.
$('btnM3uCancel').addEventListener('click', () => { iptvResetForms(); iptvGoList(); loadIptvPlaylists(); });
$('btnXtreamCancel').addEventListener('click', () => { iptvResetForms(); iptvGoList(); loadIptvPlaylists(); });
$('btnIptvBack').addEventListener('click', () => { iptvGoList(); loadIptvPlaylists(); });
els.iptvSeg.querySelectorAll('.seg-btn').forEach((b) => b.addEventListener('click', () => {
  state.iptv.kind = b.dataset.kind;
  state.iptv.openGroup = null;
  state.iptv.openSeries = null;
  renderIptvBrowse();
  scheduleNavReplace();
}));

$('btnM3uSave').addEventListener('click', async () => {
  const btn = $('btnM3uSave');
  const editingId = state.iptv.editing;
  const name = els.m3uName.value.trim();
  const url = els.m3uUrl.value.trim();
  const ua = els.m3uUa.value.trim();
  els.m3uError.classList.add('hidden');
  btn.disabled = true;
  btn.textContent = editingId ? 'Saving…' : 'Adding…';
  try {
    let saved;
    const file = !editingId && els.m3uFile.files && els.m3uFile.files[0];
    if (editingId) {
      saved = await invoke('iptv_update_m3u', { id: editingId, title: name, url, userAgent: ua || null, enabled: els.m3uEnabled.checked });
    } else if (file) {
      const text = await file.text();
      saved = await invoke('iptv_add_m3u_text', { title: name, text, userAgent: ua || null, enabled: els.m3uEnabled.checked });
    } else {
      saved = await invoke('iptv_add_m3u', { title: name, url, userAgent: ua || null, enabled: els.m3uEnabled.checked });
    }
    toast(editingId ? `Playlist updated — ${saved.count} channels.` : `Playlist added — ${saved.count} channels.`);
    iptvResetForms();
    iptvFinishForm();
  } catch (e) {
    // Validation failed in Rust: the stored playlist is untouched and
    // the form (with its prefill) stays open for correction.
    els.m3uError.textContent = e && e.message ? e.message : String(e);
    els.m3uError.classList.remove('hidden');
  } finally {
    btn.disabled = false;
    btn.textContent = state.iptv.editing ? 'Save changes' : 'Add playlist';
  }
});

$('btnXtreamSave').addEventListener('click', async () => {
  const btn = $('btnXtreamSave');
  const editingId = state.iptv.editing;
  els.xtError.classList.add('hidden');
  btn.disabled = true;
  btn.textContent = 'Checking account…';
  try {
    const form = {
      title: els.xtName.value.trim(),
      username: els.xtUser.value.trim(),
      // Editing: blank keeps the stored password (Rust-side), a typed
      // password replaces it. Adding: required, checked in Rust.
      password: els.xtPass.value,
      server: els.xtServer.value.trim(),
      use_default_ua: els.xtDefaultUa.checked,
      enabled: els.xtEnabled.checked,
      update_interval: els.xtInterval.value,
      enable_channels: els.xtEnableChannels.checked,
      enable_movies: els.xtEnableMovies.checked,
      enable_series: els.xtEnableSeries.checked,
      stream_type: els.xtStreamType.value,
      archive_duration: els.xtArchive.value,
      load_epg: els.xtLoadEpg.checked,
      use_all_guides: els.xtAllGuides.checked,
    };
    const saved = editingId
      ? await invoke('iptv_update_xtream', { id: editingId, form })
      : await invoke('iptv_add_xtream', { form });
    const exp = saved.expires_at ? ' · expires ' + fmtDateTime(saved.expires_at) : ' · no expiry reported';
    toast(editingId ? `Playlist updated — ${saved.count} channels${exp}.` : `Playlist added — ${saved.count} channels${exp}.`);
    iptvResetForms();
    iptvFinishForm();
  } catch (e) {
    // Validation failed in Rust: the stored playlist is untouched and
    // the form (with its prefill) stays open for correction.
    els.xtError.textContent = e && e.message ? e.message : String(e);
    els.xtError.classList.remove('hidden');
  } finally {
    btn.disabled = false;
    btn.textContent = state.iptv.editing ? 'Save changes' : 'Check account & add playlist';
  }
});

// --- start --------------------------------------------------------------------

(() => {
  syncNavButtons();
  // app_version must not gate the first events load: fire both,
  // paint the version labels whenever the answer lands.
  invoke('app_version').then((v) => {
    if (v) state.version = v;
    els.aboutVersion.textContent = state.version;
    if (els.sideVersion) els.sideVersion.textContent = state.version;
  }).catch(() => { /* keep the default */ });
  loadEvents(false);
  // Smoke-test deep link (mock mode only, like ?mockStream=):
  // ?mockTab=soccer&mockTheme=light&mockWatch=1 opens straight
  // into a section so headless screenshots need no clicking.
  if (MOCK) {
    const q = new URLSearchParams(location.search);
    if (q.get('mockTheme') === 'light' || q.get('mockTheme') === 'dark') {
      applyTheme(q.get('mockTheme'));
    }
    const mockTab = q.get('mockTab');
    if (mockTab && VIEWS[mockTab]) {
      goTab(mockTab);
      if (mockTab === 'soccer' && q.get('mockWatch') === '1') {
        loadSoccer(false).then(async () => {
          const first = soccerVisible()[0];
          if (!first) return;
          if (q.get('mockCapture') === '1') {
            openSoccerWatch(first.m);
            await new Promise((r) => setTimeout(r, 60));
            onSoccerDiag({ kind: 'capture', host: 'beststreameast.xyz', detail: 'match page loaded, waiting for stream (tap play if it shows)' });
            onSoccerDiag({ kind: 'capture', host: '', detail: 'player state: video-paused videos=1 frames=1 candidates=0 visibility=visible' });
            onSoccerDiag({ kind: 'capture', host: 'beststreameast.xyz', detail: 'finding stream: waiting for player (0 candidates, 0 rejected, 38s left; tap play if it shows)' });
            return;
          }
          await openSoccerWatch(first.m);
          // ?mockDiag=1 feeds sample player-window diagnostics
          // so the bar state is screenshot-able headlessly.
          if (q.get('mockDiag') === '1') {
            onSoccerDiag({ kind: 'opening', host: 'beststreameast.xyz', detail: 'loading player window' });
            onSoccerDiag({ kind: 'loaded', host: 'beststreameast.xyz', detail: 'page loaded' });
            onSoccerDiag({ kind: 'player', host: '', detail: 'no-video videos=0 frames=1' });
          }
          if (q.get('mockError') === '1') {
            showSoccerPlayerError(first.m, 'The soccer player window did not open.');
          }
        });
      }
    }
  }
  applyBufferPref();
  loadProxySettings();
  loadHighlightCacheInfo();
  // Quiet startup update check (manual check is the Settings button).
  try {
    if (window.Updater && typeof window.Updater.init === 'function') window.Updater.init();
  } catch { /* updater stub */ }
})();
