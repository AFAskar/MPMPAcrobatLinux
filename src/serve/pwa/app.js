(() => {
  'use strict';

  const appState = {
    token: localStorage.getItem('mpmb_auth_token') || '',
    sheet: null,
    sheets: [],
    templates: [],
    characters: [],
    git: null,
    page: 0,
    zoom: 1.0,
    pageWidgets: [],
    pageSize: [612, 792],
    pageLoadSeq: 0,
    lastServerInstanceId: null,
    retiredServerInstanceIds: new Set(),
    authoritativeEpoch: 0,
    wsAuthoritativeInstanceId: null,
    pendingSessionRefreshInstanceId: null,
    pendingSessionRefreshInFlight: null,
    pendingSessionRefreshInFlightInst: null,
    pendingSessionRefreshRetryQueued: false,
    pendingSessionRefreshAttempts: 0,
    pendingSessionRefreshTimer: null,
    lastStateSeq: 0,
    lastInteractionSeq: 0,
    sessionFetchSeq: 0,
    appliedSessionFetchSeq: 0,
    libraryFetchSeq: 0,
    appliedLibraryFetchSeq: 0,
    selectedField: null,
    activeInteraction: null,
    retiredInteractionKeys: new Set(),
    inFlightInteractionKey: null,
    suppressNextBlurSubmit: false,
    stepChain: Promise.resolve(),
    ws: null,
    wsConnected: false,
    wsHasConnectedOnce: false,
    offline: !navigator.onLine,
    busy: false,
    modalValues: {},
    modalPopupOptions: {},
    pdfGestureSuppressUntil: 0,
    dualMoveInFlight: false,
    playSubTab: 'actions',
    skillFilter: 'all',
    skillSearch: '',
    lastRollSpec: null,
    rollToastTimer: null,
    conditionsByPath: new Map(),
    dialogUi: { key: '', operationId: null, openSections: new Set(), sourceTab: 'incl', search: '', scrollTop: 0 },
  };

  function resetDialogUi() {
    appState.dialogUi = { key: '', operationId: null, openSections: new Set(), sourceTab: 'incl', search: '', scrollTop: 0 };
  }

  // Capture optional ?token= query parameter once and strip from URL bar.
  const params = new URLSearchParams(location.search);
  if (params.has('token')) {
    appState.token = params.get('token') || '';
    localStorage.setItem('mpmb_auth_token', appState.token);
    params.delete('token');
    const clean = location.pathname + (params.toString() ? '?' + params.toString() : '');
    history.replaceState(null, '', clean);
  }

  const $ = (id) => document.getElementById(id);

  // Theme initialization (respect iOS system appearance until user toggles)
  const systemTheme =
    window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches
      ? 'light'
      : 'dark';
  const savedTheme = localStorage.getItem('mpmb_theme') || systemTheme;
  applyTheme(savedTheme, false);
  function applyTheme(mode, persist = true) {
    document.documentElement.setAttribute('data-theme', mode);
    if (persist) localStorage.setItem('mpmb_theme', mode);
    const meta = document.querySelector('meta[name="theme-color"]');
    if (meta) meta.content = mode === 'light' ? '#f2f2f7' : '#000000';
    const btn = $('btn-theme');
    if (btn) btn.textContent = mode === 'light' ? '☾' : '☀';
  }
  $('btn-theme').addEventListener('click', () => {
    const cur = document.documentElement.getAttribute('data-theme');
    applyTheme(cur === 'light' ? 'dark' : 'light', true);
  });

  // Service Worker registration for offline PWA shell + cached reads
  if ('serviceWorker' in navigator) {
    navigator.serviceWorker.register('/sw.js').catch(() => {});
  }

  let bannerSeq = 0;
  function showBanner(msg, kind = 'ok', autoClearMs = 4500) {
    const el = $('banner');
    clearTimeout(showBanner._t);
    showBanner._t = null;
    const token = ++bannerSeq;
    if (!msg) {
      el.className = 'banner hidden';
      el.textContent = '';
      return token;
    }
    el.className = `banner ${kind}`;
    el.textContent = msg;
    if (autoClearMs > 0) {
      showBanner._t = setTimeout(() => {
        if (bannerSeq === token) {
          el.className = 'banner hidden';
          el.textContent = '';
        }
      }, autoClearMs);
    }
    return token;
  }

  function clearBannerIfOwner(token, expectedMsg = null) {
    if (!token || bannerSeq !== token) return;
    if (expectedMsg !== null && $('banner').textContent !== expectedMsg) return;
    showBanner('');
  }

  function updateConnDot() {
    const dot = $('conn-dot');
    if (appState.offline) {
      dot.className = 'brand-dot err';
      dot.title = 'Offline (cached view)';
    } else if (appState.wsConnected) {
      dot.className = 'brand-dot ok';
      dot.title = 'Connected (live)';
    } else {
      dot.className = 'brand-dot warn';
      dot.title = 'Reconnecting…';
    }
  }

  window.addEventListener('online', () => {
    appState.offline = false;
    updateConnDot();
    showBanner('Back online — refreshing sheet', 'ok', 2500);
    connectWs();
    refreshAll();
  });
  window.addEventListener('offline', () => {
    appState.offline = true;
    appState.wsConnected = false;
    updateConnDot();
    showBanner('Offline — showing cached sheet data', 'warn', 0);
  });

  async function api(path, opts = {}) {
    const headers = Object.assign({}, opts.headers || {});
    if (appState.token) headers['Authorization'] = `Bearer ${appState.token}`;
    if (opts.json !== undefined) {
      headers['Content-Type'] = 'application/json';
      opts.body = JSON.stringify(opts.json);
      delete opts.json;
    }
    const res = await fetch(path, Object.assign({}, opts, { headers }));
    if (res.status === 401) {
      openAuthModal();
      throw new Error('Authentication required');
    }
    const ct = res.headers.get('content-type') || '';
    const data = ct.includes('application/json') ? await res.json() : await res.text();
    if (!res.ok) {
      const msg = typeof data === 'object' && data && data.error ? data.error : String(data || res.statusText);
      const err = new Error(msg);
      err.status = res.status;
      err.data = data;
      throw err;
    }
    return data;
  }

  let authModalReturnFocus = null;

  function isAuthModalOpen() {
    const modal = $('auth-modal');
    return Boolean(modal && !modal.classList.contains('hidden'));
  }

  function openAuthModal() {
    const modal = $('auth-modal');
    if (!modal) return;
    const wasHidden = modal.classList.contains('hidden');
    if (wasHidden) {
      authModalReturnFocus = document.activeElement || null;
      modal.classList.remove('hidden');
    }
    const input = $('auth-token-input');
    const saveBtn = $('auth-token-save');
    if (
      input &&
      typeof input.focus === 'function' &&
      (wasHidden || (document.activeElement !== input && document.activeElement !== saveBtn))
    ) {
      input.focus();
    }
  }

  function clearSwApiCache() {
    if ('serviceWorker' in navigator && navigator.serviceWorker.controller) {
      navigator.serviceWorker.controller.postMessage({ type: 'CLEAR_API_CACHE' });
    }
  }

  async function submitAuthToken() {
    appState.token = $('auth-token-input').value.trim();
    localStorage.setItem('mpmb_auth_token', appState.token);
    clearSwApiCache();
    const returnFocus = authModalReturnFocus;
    authModalReturnFocus = null;
    $('auth-modal').classList.add('hidden');
    const ncModal = $('new-char-modal');
    const acModal = $('acrobat-modal');
    if (ncModal && !ncModal.classList.contains('hidden')) {
      const ncIds = ['nc-close', 'nc-name', 'nc-template', 'nc-cancel', 'nc-create'];
      const target =
        returnFocus && ncIds.some((id) => $(id) === returnFocus) && !returnFocus.disabled
          ? returnFocus
          : $('nc-name');
      if (target && typeof target.focus === 'function') target.focus();
    } else if (acModal && !acModal.classList.contains('hidden')) {
      const insideAcrobat =
        returnFocus &&
        returnFocus.isConnected !== false &&
        !returnFocus.disabled &&
        typeof acModal.contains === 'function' &&
        acModal.contains(returnFocus);
      const target =
        insideAcrobat && typeof returnFocus.focus === 'function'
          ? returnFocus
          : $('am-close');
      if (target && typeof target.focus === 'function') target.focus();
    } else if (
      returnFocus &&
      returnFocus.isConnected !== false &&
      typeof returnFocus.focus === 'function'
    ) {
      returnFocus.focus();
    }
    if (appState.ws) {
      try { appState.ws.close(); } catch (_) {}
      appState.ws = null;
    }
    appState.wsConnected = false;
    appState.wsAuthoritativeInstanceId = null;
    updateConnDot();
    connectWs();
    await refreshAll();
  }

  $('auth-token-save').addEventListener('click', () => {
    submitAuthToken();
  });
  $('auth-token-input').addEventListener('keydown', (ev) => {
    if (ev.key === 'Enter') {
      ev.preventDefault();
      submitAuthToken();
    }
  });
  $('auth-modal').addEventListener('keydown', (ev) => {
    if (ev.key !== 'Tab') return;
    const focusables = ['auth-token-input', 'auth-token-save']
      .map((id) => $(id))
      .filter((el) => el && !el.disabled && typeof el.focus === 'function');
    if (!focusables.length) return;
    const idx = focusables.indexOf(document.activeElement);
    if (ev.shiftKey) {
      if (idx <= 0) {
        ev.preventDefault();
        focusables[focusables.length - 1].focus();
      }
    } else if (idx === -1 || idx === focusables.length - 1) {
      ev.preventDefault();
      focusables[0].focus();
    }
  });

  // WebSocket live updates
  function connectWs() {
    if (appState.ws && (appState.ws.readyState === WebSocket.OPEN || appState.ws.readyState === WebSocket.CONNECTING)) {
      return;
    }
    const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    const qs = appState.token ? `?token=${encodeURIComponent(appState.token)}` : '';
    const ws = new WebSocket(`${proto}//${location.host}/ws${qs}`);
    appState.ws = ws;
    ws.onopen = () => {
      if (appState.ws !== ws) return;
      const isReconnect = appState.wsHasConnectedOnce;
      appState.wsHasConnectedOnce = true;
      appState.wsConnected = true;
      appState.offline = false;
      updateConnDot();
      if (isReconnect) {
        refreshSession();
      }
    };
    ws.onclose = () => {
      if (appState.ws !== ws) return;
      appState.wsConnected = false;
      appState.wsAuthoritativeInstanceId = null;
      updateConnDot();
      setTimeout(connectWs, 2500);
    };
    ws.onerror = () => {
      if (appState.ws !== ws) return;
      appState.wsConnected = false;
      appState.wsAuthoritativeInstanceId = null;
      updateConnDot();
    };
    ws.onmessage = (ev) => {
      if (appState.ws !== ws) return;
      try {
        const msg = JSON.parse(ev.data);
        if (msg.type === 'state_updated' && msg.state) {
          applySessionState(msg.state, { allowAdoptNewInstance: true, fromWs: true });
        } else if (msg.type === 'resync_required') {
          refreshSession();
        } else if (msg.type === 'interaction_requested' && msg.interaction) {
          const inter = msg.serverInstanceId && !msg.interaction.serverInstanceId
            ? Object.assign({ serverInstanceId: msg.serverInstanceId }, msg.interaction)
            : msg.interaction;
          openAcrobatInteraction(inter, { allowAdoptNewInstance: true, fromWs: true });
        } else if (msg.type === 'interaction_cleared') {
          if (
            msg.serverInstanceId &&
            !adoptServerInstance(msg.serverInstanceId, { allowAdoptNewInstance: true, fromWs: true })
          ) {
            return;
          }
          closeAcrobatModal(msg.id || null, msg.serverInstanceId || null);
        } else if (msg.type === 'git_status' && msg.git) {
          appState.git = msg.git;
          renderGit();
        } else if (msg.type === 'launch_url' && msg.url) {
          showBanner(`MPMB link: ${msg.url}`, 'ok', 8000);
          window.open(msg.url, '_blank', 'noopener');
        } else if (msg.type === 'error' && msg.message) {
          showBanner(msg.message, 'err', 6000);
          triggerPendingSessionRefresh({ queueRetryIfInFlight: true });
        }
      } catch (_) {}
    };
  }

  // Tab Navigation
  document.querySelectorAll('.tab-btn').forEach((btn) => {
    btn.addEventListener('click', () => switchTab(btn.dataset.tab));
  });
  function openLibrary() {
    switchTab('library');
    $('btn-new-char').focus();
  }

  document.querySelectorAll('[data-open-library]').forEach((btn) => {
    btn.addEventListener('click', openLibrary);
  });
  $('btn-upload-character').addEventListener('click', () => $('file-upload').click());
  $('btn-go-library').addEventListener('click', openLibrary);
  $('btn-empty-new-char').addEventListener('click', () => openNewCharModal());
  $('btn-new-char').addEventListener('click', () => openNewCharModal());

  function switchTab(name) {
    if (!$('tab-' + name).classList.contains('active')) $('main-scroll').scrollTop = 0;
    document.querySelectorAll('.tab-btn').forEach((b) => {
      const active = b.dataset.tab === name;
      b.classList.toggle('active', active);
      b.setAttribute('aria-pressed', String(active));
    });
    document.querySelectorAll('.tab-panel').forEach((p) => p.classList.toggle('active', p.id === `tab-${name}`));
    if (name === 'combat') {
      try {
        window.CombatDashboard?.render(appState.sheet);
      } catch (err) {
        console.error('CombatDashboard render failed:', err);
      }
    }
    if (name === 'sheet' && appState.sheet) loadPdfPage();
    if (name === 'library') refreshLibrary();
    if (name === 'tools' && appState.sheet) renderFieldList();
  }

  function navigateToPlayIfUnobstructed({ focusClasses = true } = {}) {
    const fieldModal = $('field-modal');
    if (
      activeNewCharModalInstance !== null ||
      appState.activeInteraction ||
      (fieldModal && !fieldModal.classList.contains('hidden'))
    ) {
      return;
    }
    setPdfPage(0);
    switchTab('play');
    if (focusClasses && !isAuthModalOpen()) {
      const destFocus = $('btn-classes');
      if (destFocus && typeof destFocus.focus === 'function') destFocus.focus();
    }
  }

  async function refreshAll() {
    await Promise.all([refreshLibrary(), refreshSession()]);
  }

  async function refreshLibrary() {
    const fetchSeq = ++appState.libraryFetchSeq;
    try {
      const data = await api('/api/sheets');
      if (fetchSeq < appState.appliedLibraryFetchSeq) return;
      appState.appliedLibraryFetchSeq = fetchSeq;
      appState.sheets = data.sheets || [];
      appState.templates = Array.isArray(data.templates)
        ? data.templates
        : appState.sheets.filter((s) => isTemplateSheet(s));
      appState.characters = Array.isArray(data.characters)
        ? data.characters
        : appState.sheets.filter((s) => !isTemplateSheet(s));
      appState.git = data.git || null;
      renderSheets();
      renderGit();
      if (appState.git && appState.git.enabled) {
        const hist = await api('/api/git/history').catch(() => ({ commits: [] }));
        if (fetchSeq < appState.appliedLibraryFetchSeq) return;
        renderHistory(hist.commits || []);
      }
    } catch (err) {
      if (err.message !== 'Authentication required') showBanner(err.message, 'err');
    }
  }

  const MAX_PENDING_SESSION_REFRESH_RETRIES = 3;

  function clearPendingSessionRefreshRetryTimer() {
    if (appState.pendingSessionRefreshTimer !== null) {
      clearTimeout(appState.pendingSessionRefreshTimer);
      appState.pendingSessionRefreshTimer = null;
    }
  }

  async function refreshSession() {
    const fetchSeq = ++appState.sessionFetchSeq;
    const startAuthEpoch = appState.authoritativeEpoch;
    try {
      const state = await api('/api/session/state');
      if (!state || fetchSeq < appState.appliedSessionFetchSeq) {
        return { ok: true, retryable: false };
      }
      // Never allow an HTTP session read that raced with an authoritative WebSocket
      // event (or while WebSocket holds authority on another instance) to retire
      // the authoritative WebSocket server instance.
      const canAdoptNewInstance =
        startAuthEpoch === appState.authoritativeEpoch && !appState.wsAuthoritativeInstanceId;
      if (applySessionState(state, { allowAdoptNewInstance: canAdoptNewInstance })) {
        appState.appliedSessionFetchSeq = fetchSeq;
      }
      return { ok: true, retryable: false };
    } catch (err) {
      const isAuthError = err.message === 'Authentication required' || err.status === 401;
      if (!isAuthError) showBanner(err.message, 'err');
      return { ok: false, retryable: !isAuthError };
    }
  }

  function triggerPendingSessionRefresh({ queueRetryIfInFlight = false, fromRetryTimer = false } = {}) {
    const inst = appState.pendingSessionRefreshInstanceId;
    if (!inst || inst !== appState.lastServerInstanceId || appState.activeInteraction) {
      return null;
    }
    if (
      appState.pendingSessionRefreshInFlight &&
      appState.pendingSessionRefreshInFlightInst === inst
    ) {
      if (queueRetryIfInFlight) {
        appState.pendingSessionRefreshRetryQueued = true;
      }
      return appState.pendingSessionRefreshInFlight;
    }
    if (!fromRetryTimer) {
      clearPendingSessionRefreshRetryTimer();
      appState.pendingSessionRefreshAttempts = 0;
    }
    appState.pendingSessionRefreshRetryQueued = false;
    const p = refreshSession().then((res) => {
      if (appState.pendingSessionRefreshInFlight !== p) return;
      appState.pendingSessionRefreshInFlight = null;
      appState.pendingSessionRefreshInFlightInst = null;
      if (
        appState.pendingSessionRefreshInstanceId !== inst ||
        appState.lastServerInstanceId !== inst ||
        appState.activeInteraction
      ) {
        appState.pendingSessionRefreshRetryQueued = false;
        clearPendingSessionRefreshRetryTimer();
        return;
      }
      if (appState.pendingSessionRefreshRetryQueued) {
        appState.pendingSessionRefreshRetryQueued = false;
        triggerPendingSessionRefresh();
        return;
      }
      if (
        res &&
        !res.ok &&
        res.retryable &&
        appState.pendingSessionRefreshAttempts < MAX_PENDING_SESSION_REFRESH_RETRIES
      ) {
        const attempt = appState.pendingSessionRefreshAttempts;
        appState.pendingSessionRefreshAttempts += 1;
        const delayMs = 1000 * (2 ** attempt);
        clearPendingSessionRefreshRetryTimer();
        appState.pendingSessionRefreshTimer = setTimeout(() => {
          appState.pendingSessionRefreshTimer = null;
          if (
            appState.pendingSessionRefreshInstanceId === inst &&
            appState.lastServerInstanceId === inst &&
            !appState.activeInteraction
          ) {
            triggerPendingSessionRefresh({ fromRetryTimer: true });
          }
        }, delayMs);
      }
    });
    appState.pendingSessionRefreshInFlight = p;
    appState.pendingSessionRefreshInFlightInst = inst;
    return p;
  }

  function setPdfPage(page) {
    appState.page = page;
    const viewport = $('pdf-viewport');
    viewport.scrollTop = 0;
    viewport.scrollLeft = 0;
  }

  function clearPdfView() {
    appState.pageLoadSeq += 1;
    setPdfPage(0);
    appState.pageWidgets = [];
    const img = $('pdf-img');
    if (img) img.src = '';
    const pageLabel = $('page-label');
    if (pageLabel) pageLabel.textContent = '1 / 1';
    const pageSel = $('page-select');
    if (pageSel) pageSel.innerHTML = '';
    renderPdfOverlay();
  }

  function interactionServerInst(inter) {
    return inter && typeof inter.serverInstanceId === 'string' ? inter.serverInstanceId : '';
  }

  function interactionSeq(inter) {
    return inter && typeof inter.stateSeq === 'number' && inter.stateSeq > 0
      ? inter.stateSeq
      : null;
  }

  function adoptServerInstance(
    inst,
    { allowAdoptNewInstance = true, fromWs = false, openingInteraction = false } = {},
  ) {
    if (typeof inst !== 'string' || !inst) return true;
    if (appState.retiredServerInstanceIds.has(inst)) {
      return false;
    }
    const switchingInstance =
      !!appState.lastServerInstanceId && appState.lastServerInstanceId !== inst;
    if (switchingInstance && !allowAdoptNewInstance) {
      return false;
    }
    if (switchingInstance) {
      appState.retiredServerInstanceIds.add(appState.lastServerInstanceId);
      appState.lastStateSeq = 0;
      appState.lastInteractionSeq = 0;
      appState.pendingSessionRefreshInstanceId = null;
      appState.pendingSessionRefreshInFlight = null;
      appState.pendingSessionRefreshInFlightInst = null;
      appState.pendingSessionRefreshRetryQueued = false;
      appState.pendingSessionRefreshAttempts = 0;
      clearPendingSessionRefreshRetryTimer();
      clearPendingStartupCreate();
      // Invalidate any displayed sheet and PDF view belonging to the retired
      // server so neither stays on screen if the new server is initially busy
      // or reports no open sheet.
      clearPdfView();
      if (appState.sheet) {
        closeFieldModal();
        appState.sheet = null;
        renderTopbar();
        renderPlay();
      }
    }
    if (appState.activeInteraction) {
      const activeInst = interactionServerInst(appState.activeInteraction);
      if (activeInst && activeInst !== inst) {
        if (!allowAdoptNewInstance) {
          return false;
        }
        appState.retiredServerInstanceIds.add(activeInst);
        closeAcrobatModal(null, null, { suppressSessionRefresh: true });
      }
    }
    if (switchingInstance && !openingInteraction && !appState.activeInteraction) {
      restoreSuspendedNewCharModal();
    }
    appState.lastServerInstanceId = inst;
    if (fromWs) {
      appState.authoritativeEpoch += 1;
      appState.wsAuthoritativeInstanceId = inst;
    }
    return true;
  }

  function applyHttpSessionState(state) {
    if (!state) return false;
    const nextInst =
      typeof state.serverInstanceId === 'string' && state.serverInstanceId
        ? state.serverInstanceId
        : '';
    if (
      nextInst &&
      !appState.retiredServerInstanceIds.has(nextInst) &&
      appState.lastServerInstanceId &&
      nextInst !== appState.lastServerInstanceId
    ) {
      refreshSession();
      return false;
    }
    return applySessionState(state, { allowAdoptNewInstance: false });
  }

  function applySessionState(state, { allowAdoptNewInstance = true, fromWs = false } = {}) {
    if (!state) return false;
    const nextServerInst =
      typeof state.serverInstanceId === 'string' && state.serverInstanceId
        ? state.serverInstanceId
        : '';
    if (
      !adoptServerInstance(nextServerInst, {
        allowAdoptNewInstance,
        fromWs,
        openingInteraction: Boolean(state.activeInteraction),
      })
    ) {
      return false;
    }
    if (state.busy && !state.path) {
      const busySeq =
        typeof state.stateSeq === 'number' && state.stateSeq > 0
          ? state.stateSeq
          : interactionSeq(state.activeInteraction);
      if (busySeq !== null) {
        if (appState.activeInteraction) {
          const activeInst = interactionServerInst(appState.activeInteraction);
          const activeSeq = interactionSeq(appState.activeInteraction);
          const sameInst = !nextServerInst || !activeInst || activeInst === nextServerInst;
          if (sameInst && activeSeq !== null && busySeq < activeSeq) {
            return false;
          }
        }
        if (busySeq < appState.lastStateSeq || busySeq < appState.lastInteractionSeq) {
          return false;
        }
      }
      if (state.git) {
        appState.git = state.git;
        renderGit();
      }
      if (!appState.sheet && (appState.lastServerInstanceId || nextServerInst)) {
        appState.pendingSessionRefreshInstanceId = appState.lastServerInstanceId || nextServerInst;
      }
      if (state.activeInteraction) {
        openAcrobatInteraction(state.activeInteraction, {
          allowAdoptNewInstance,
          fromWs,
          fromStateSnapshot: true,
        });
      }
      return true;
    }
    if (!state.open) {
      const prevLastStateSeq = appState.lastStateSeq;
      const isDuplicateStateSeq =
        typeof state.stateSeq === 'number' && state.stateSeq === prevLastStateSeq;
      if (typeof state.stateSeq === 'number' && state.stateSeq < prevLastStateSeq) {
        return false;
      }
      if (typeof state.stateSeq === 'number') {
        appState.lastStateSeq = state.stateSeq;
      }
      appState.pendingSessionRefreshInstanceId = null;
      appState.pendingSessionRefreshRetryQueued = false;
      appState.pendingSessionRefreshAttempts = 0;
      clearPendingSessionRefreshRetryTimer();
      closeFieldModal();
      clearPlayTransientUi();
      appState.sheet = null;
      clearPdfView();
      if (state.git) appState.git = state.git;
      if (appState.activeInteraction) {
        const activeInst = interactionServerInst(appState.activeInteraction);
        const interSeq = interactionSeq(appState.activeInteraction);
        const activeFromDifferentOrRetiredInst =
          !!activeInst &&
          (appState.retiredServerInstanceIds.has(activeInst) ||
            (!!nextServerInst && activeInst !== nextServerInst));
        const stateNewerThanInteraction =
          activeFromDifferentOrRetiredInst ||
          (!isDuplicateStateSeq &&
            (interSeq === null ||
              (typeof state.stateSeq === 'number' && state.stateSeq > interSeq)));
        if (stateNewerThanInteraction) {
          closeAcrobatModal(null, null, { suppressSessionRefresh: true });
        }
      }
      renderTopbar();
      renderPlay();
      renderGit();
      return true;
    }
    const prevRev = appState.sheet ? appState.sheet.revision : -1;
    const prevPath = appState.sheet ? appState.sheet.path : null;
    const prevSessionId = appState.sheet ? (appState.sheet.sessionId || '') : '';
    const nextSessionId = state.sessionId || '';
    const prevLastStateSeq = appState.lastStateSeq;
    const isDuplicateStateSeq =
      typeof state.stateSeq === 'number' && state.stateSeq === prevLastStateSeq;
    if (typeof state.stateSeq === 'number' && state.stateSeq < prevLastStateSeq) {
      return false;
    }
    if (
      typeof state.stateSeq !== 'number' &&
      prevPath === state.path &&
      prevSessionId === nextSessionId &&
      typeof state.revision === 'number' &&
      typeof prevRev === 'number' &&
      state.revision < prevRev
    ) {
      return false;
    }
    if (typeof state.stateSeq === 'number') {
      appState.lastStateSeq = state.stateSeq;
    }
    appState.pendingSessionRefreshInstanceId = null;
    appState.pendingSessionRefreshRetryQueued = false;
    appState.pendingSessionRefreshAttempts = 0;
    clearPendingSessionRefreshRetryTimer();
    const sessionChanged = prevPath !== state.path || prevSessionId !== nextSessionId;
    if (sessionChanged) {
      closeFieldModal();
      clearPlayTransientUi();
    }
    appState.sheet = state;
    if (state.git) appState.git = state.git;
    if (state.pageCount && appState.page >= state.pageCount) {
      setPdfPage(Math.max(0, state.pageCount - 1));
    }
    renderTopbar();
    renderPlay();
    renderTools();
    renderGit();
    const forceBtn = $('btn-force-save');
    if (forceBtn) {
      forceBtn.classList.toggle('hidden', !state.saveConflict);
    }
    if (state.saveConflict) {
      showBanner('File changed externally on disk — pull latest or tap Force Save in the Library tab', 'warn', 0);
    }
    if (state.activeInteraction) {
      openAcrobatInteraction(state.activeInteraction, {
        allowAdoptNewInstance,
        fromWs,
        fromStateSnapshot: true,
      });
    } else if (appState.activeInteraction) {
      // Clear prompts from retired/different server instances unconditionally, and
      // compare state sequences only within the same server instance.
      const activeInst = interactionServerInst(appState.activeInteraction);
      const interSeq = interactionSeq(appState.activeInteraction);
      const activeFromDifferentOrRetiredInst =
        !!activeInst &&
        (appState.retiredServerInstanceIds.has(activeInst) ||
          (!!nextServerInst && activeInst !== nextServerInst));
      const stateNewerThanInteraction =
        activeFromDifferentOrRetiredInst ||
        (!isDuplicateStateSeq &&
          (interSeq === null ||
            (typeof state.stateSeq === 'number' && state.stateSeq > interSeq)));
      if (stateNewerThanInteraction) {
        closeAcrobatModal(null, null, { suppressSessionRefresh: true });
      }
    }
    const sheetTabActive = $('tab-sheet').classList.contains('active');
    if (sheetTabActive && (prevRev !== state.revision || sessionChanged)) {
      loadPdfPage();
    }
    return true;
  }

  function renderTopbar() {
    const s = appState.sheet;
    const syncBtn = $('btn-top-sync');
    $('main-scroll').classList.toggle('no-character', !s?.open);
    syncBtn.classList.toggle('hidden', !s?.open);
    if (!s || !s.open) {
      $('top-char-name').textContent = 'MPMB Sheet';
      $('top-char-sub').textContent = 'No sheet loaded';
      syncBtn.textContent = 'Sync';
      syncBtn.classList.remove('dirty');
      return;
    }
    const ch = s.character || {};
    $('top-char-name').textContent = ch.name || s.path;
    const subParts = [];
    if (ch.classAndLevels) subParts.push(ch.classAndLevels);
    else if (ch.level) subParts.push(`Level ${ch.level}`);
    if (!subParts.length) subParts.push(ch.name ? s.path : 'Character sheet');
    $('top-char-sub').textContent = subParts.join(' • ');

    const gitDirty = appState.git && appState.git.enabled && (appState.git.dirty || appState.git.ahead > 0);
    if (s.dirtySinceSave || gitDirty) {
      syncBtn.textContent = appState.git && appState.git.enabled ? 'Sync ●' : 'Save ●';
      syncBtn.classList.add('dirty');
    } else {
      syncBtn.textContent = appState.git && appState.git.enabled ? 'Synced ✓' : 'Saved ✓';
      syncBtn.classList.remove('dirty');
    }
  }

  // --- PLAY / TABLE VIEW ---
  const DND_CONDITIONS = [
    'Concentrating', 'Blinded', 'Charmed', 'Deafened', 'Exhaustion',
    'Frightened', 'Grappled', 'Incapacitated', 'Invisible', 'Paralyzed',
    'Petrified', 'Poisoned', 'Prone', 'Restrained', 'Stunned', 'Unconscious',
  ];

  function parseSignedInt(raw) {
    if (raw === undefined || raw === null) return null;
    const cleaned = String(raw).trim().replace(/\u2212/g, '-').replace(/\s+/g, '');
    return /^[+-]?\d+$/.test(cleaned) ? parseInt(cleaned, 10) : null;
  }

  function clearPlayTransientUi() {
    dismissRollToast();
    appState.lastRollSpec = null;
    const hpInp = $('hp-custom-amount');
    if (hpInp) hpInp.value = '';
    appState.skillSearch = '';
    const skInp = $('skill-search');
    if (skInp) skInp.value = '';
  }

  function rollDie(sides) {
    const s = Math.max(2, Math.floor(sides));
    if (typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
      const limit = Math.floor(0x100000000 / s) * s;
      const buf = new Uint32Array(1);
      let v = 0;
      do {
        crypto.getRandomValues(buf);
        v = buf[0];
      } while (v >= limit);
      return (v % s) + 1;
    }
    return Math.floor(Math.random() * s) + 1;
  }

  const STRICT_FORMULA_RE = /^\s*[+-]?\s*(?:\d*d\d+|\d+)(?:\s*[+-]\s*(?:\d*d\d+|\d+))*\s*$/i;
  const NORMALIZE_DASH_RE = /[\u2212\u2013\u2014]/g;

  function isValidSingleDamageFormula(s) {
    const t = String(s || '').trim().replace(NORMALIZE_DASH_RE, '-');
    if (!t) return false;
    const m = /^(\d+)\s*[×x]\s*(.+)$/i.exec(t);
    if (m) {
      const n = parseInt(m[1], 10);
      return Number.isFinite(n) && n >= 1 && STRICT_FORMULA_RE.test(m[2].trim());
    }
    return STRICT_FORMULA_RE.test(t);
  }

  function rollAdditiveFormula(rawExpr, isCrit = false, { clampMinZero = false } = {}) {
    const cleaned = String(rawExpr || '').trim().replace(NORMALIZE_DASH_RE, '-');
    if (!cleaned || !STRICT_FORMULA_RE.test(cleaned)) return null;
    const tokenRe = /([+-]?)\s*(?:(\d*)d(\d+)|(\d+))/gi;
    let total = 0;
    const parts = [];
    let m;
    while ((m = tokenRe.exec(cleaned)) !== null) {
      const sign = m[1] === '-' ? -1 : 1;
      if (m[3]) {
        const baseCount = m[2] ? parseInt(m[2], 10) : 1;
        const rawSides = parseInt(m[3], 10);
        if (!Number.isFinite(baseCount) || baseCount < 1 || !Number.isFinite(rawSides) || rawSides < 2) {
          return null;
        }
        const count = Math.min(20, baseCount) * (isCrit && sign > 0 ? 2 : 1);
        const sides = Math.min(100, rawSides);
        const rolls = [];
        let sum = 0;
        for (let i = 0; i < count; i++) {
          const r = rollDie(sides);
          rolls.push(r);
          sum += r;
        }
        total += sign * sum;
        const prefix = parts.length === 0 ? (sign < 0 ? '−' : '') : (sign < 0 ? ' − ' : ' + ');
        parts.push(`${prefix}${count}d${sides}[${rolls.join(',')}]`);
      } else if (m[4]) {
        const flat = parseInt(m[4], 10);
        total += sign * flat;
        const prefix = parts.length === 0 ? (sign < 0 ? '−' : '') : (sign < 0 ? ' − ' : ' + ');
        parts.push(`${prefix}${flat}`);
      }
    }
    const finalTotal = clampMinZero ? Math.max(0, total) : total;
    return { total: finalTotal, partsText: parts.join(''), text: `${finalTotal} (${parts.join('')})` };
  }

  function rollDamageExpr(expr, isCrit = false) {
    let cleaned = String(expr || '').trim().replace(NORMALIZE_DASH_RE, '-');
    if (!cleaned) return null;
    // Anchored inline die-only versatile notation ("1d8/1d10 + 4" or "2×1d8/1d10 + 4"):
    // only match at start (before any +/-) so full pairs like "1d8 + 1d6 / 1d10 + 1d6" stay intact.
    cleaned = cleaned.replace(/^((?:\d+\s*[×x]\s*)?)(\d*d\d+)\s*\/\s*\d*d\d+(?=\s*[+-]|\s*$)/i, '$1$2');
    // Full versatile pair ("1d8 + 4 / 1d10 + 4"): require exactly two valid formulas, pick primary.
    if (cleaned.includes('/')) {
      const branches = cleaned.split('/');
      if (branches.length !== 2) return null;
      const lhs = branches[0].trim();
      const rhs = branches[1].trim();
      if (
        !isValidSingleDamageFormula(lhs) ||
        !isValidSingleDamageFormula(rhs) ||
        !/\d*d\d+/i.test(lhs) ||
        !/\d*d\d+/i.test(rhs)
      ) {
        return null;
      }
      cleaned = lhs;
    }
    // Multi-hit notation ("2×1d10+4" or "3x1d4+1"): roll each hit explicitly.
    const multiMatch = /^(\d+)\s*[×x]\s*(.+)$/i.exec(cleaned);
    if (multiMatch) {
      const parsedHits = parseInt(multiMatch[1], 10);
      if (!Number.isFinite(parsedHits) || parsedHits < 1) return null;
      const hits = Math.min(10, parsedHits);
      const inner = multiMatch[2].trim();
      if (!STRICT_FORMULA_RE.test(inner)) return null;
      let sum = 0;
      const perHit = [];
      for (let i = 0; i < hits; i++) {
        const h = rollAdditiveFormula(inner, isCrit, { clampMinZero: true });
        if (!h) return null;
        sum += h.total;
        perHit.push(h.total);
      }
      return { total: sum, text: `${sum} (${hits}×[${perHit.join(', ')}])` };
    }
    return rollAdditiveFormula(cleaned, isCrit, { clampMinZero: true });
  }

  function dismissRollToast() {
    if (appState.rollToastTimer) {
      clearTimeout(appState.rollToastTimer);
      appState.rollToastTimer = null;
    }
    const toast = $('roll-toast');
    if (toast) toast.classList.add('hidden');
  }

  function presentRollToast({ title, detail, total, tagText = '', tagClass = 'hidden', isCrit = false, isFumble = false, canAdvDis = true }) {
    const toast = $('roll-toast');
    if (!toast) return;
    $('roll-toast-title').textContent = title;
    $('roll-toast-detail').textContent = detail;
    $('roll-toast-total').textContent = String(total);
    const tag = $('roll-toast-tag');
    if (tag) {
      tag.textContent = tagText;
      tag.className = tagText ? `roll-toast-tag ${tagClass}` : 'roll-toast-tag hidden';
    }
    const advBtn = $('roll-toast-adv');
    const disBtn = $('roll-toast-dis');
    if (advBtn) advBtn.classList.toggle('hidden', !canAdvDis);
    if (disBtn) disBtn.classList.toggle('hidden', !canAdvDis);
    toast.classList.remove('hidden', 'is-crit', 'is-fumble');
    if (isCrit) toast.classList.add('is-crit');
    if (isFumble) toast.classList.add('is-fumble');
    if (appState.rollToastTimer) clearTimeout(appState.rollToastTimer);
    appState.rollToastTimer = setTimeout(dismissRollToast, 7000);
  }

  function rollAttackEntry(a) {
    const hitRaw = String(a.toHit || '').trim().replace(NORMALIZE_DASH_RE, '-');
    if (hitRaw && STRICT_FORMULA_RE.test(hitRaw)) {
      return rollD20Check(`${a.name} Attack`, hitRaw, 'normal', { expr: a.damage, type: a.damageType });
    }
    appState.lastRollSpec = null;
    const dmg = rollDamageExpr(a.damage, false);
    const hitLabel = String(a.toHit || '').trim();
    const typeSuffix = a.damageType ? ` ${a.damageType}` : '';
    const detail = dmg
      ? `${hitLabel ? `${hitLabel} · ` : ''}Dmg ${dmg.text}${typeSuffix}`
      : hitLabel || 'No rollable formula';
    presentRollToast({
      title: a.name || 'Attack',
      detail,
      total: dmg ? dmg.total : (hitLabel || '—'),
      tagText: hitLabel && /^dc\b/i.test(hitLabel) ? 'SAVE' : '',
      tagClass: 'adv',
      canAdvDis: false,
    });
    return { total: dmg ? dmg.total : null, detail };
  }

  function rollD20Check(label, modStr, mode = 'normal', extraDamage = null) {
    const modRaw = String(modStr || '').trim().replace(NORMALIZE_DASH_RE, '-');
    const modInt = parseSignedInt(modRaw);
    const modFormula = modInt === null && modRaw && STRICT_FORMULA_RE.test(modRaw)
      ? rollAdditiveFormula(modRaw, false)
      : null;
    const modVal = modInt !== null ? modInt : (modFormula ? modFormula.total : 0);
    appState.lastRollSpec = { label, modStr, extraDamage };
    const d1 = rollDie(20);
    const d2 = mode === 'adv' || mode === 'dis' ? rollDie(20) : null;
    const chosen = d2 === null ? d1 : mode === 'adv' ? Math.max(d1, d2) : Math.min(d1, d2);
    const total = chosen + modVal;
    const isCrit = chosen === 20;
    const isFumble = chosen === 1;

    const d20Txt = d2 === null ? `d20(${d1})` : `${mode === 'adv' ? 'Adv' : 'Dis'}(${d1},${d2} → ${chosen})`;
    let modTxt = '';
    if (modInt !== null) {
      modTxt = ` ${modVal >= 0 ? '+' : '−'} ${Math.abs(modVal)}`;
    } else if (modFormula) {
      modTxt = ` + (${modFormula.partsText})`;
    }
    let detail = `${d20Txt}${modTxt}`;
    if (extraDamage && extraDamage.expr) {
      const dmg = rollDamageExpr(extraDamage.expr, isCrit);
      if (dmg) {
        const typeSuffix = extraDamage.type ? ` ${extraDamage.type}` : '';
        detail += ` · Dmg ${dmg.text}${typeSuffix}`;
      }
    }

    const tagText = isCrit ? 'NAT 20' : isFumble ? 'NAT 1' : mode === 'adv' ? 'ADV' : mode === 'dis' ? 'DIS' : '';
    const tagClass = isCrit ? 'crit' : isFumble ? 'fumble' : mode === 'adv' ? 'adv' : mode === 'dis' ? 'dis' : 'hidden';
    presentRollToast({ title: label, detail, total, tagText, tagClass, isCrit, isFumble, canAdvDis: true });
    return { total, chosen, detail };
  }

  function conditionsStorageKey() {
    const p = appState.sheet?.path || '';
    return p ? `mpmb_conditions:${p}` : '';
  }

  function loadActiveConditions() {
    const key = conditionsStorageKey();
    if (!key) return [];
    if (appState.conditionsByPath.has(key)) {
      return appState.conditionsByPath.get(key);
    }
    try {
      const raw = localStorage.getItem(key);
      const arr = raw ? JSON.parse(raw) : [];
      const deduped = Array.isArray(arr)
        ? Array.from(new Set(arr.filter((c) => DND_CONDITIONS.includes(c))))
        : [];
      appState.conditionsByPath.set(key, deduped);
      return deduped;
    } catch (_) {
      return [];
    }
  }

  function saveActiveConditions(list) {
    const key = conditionsStorageKey();
    if (!key) return;
    const deduped = Array.from(new Set(list.filter((c) => DND_CONDITIONS.includes(c))));
    appState.conditionsByPath.set(key, deduped);
    try {
      localStorage.setItem(key, JSON.stringify(deduped));
    } catch (_) {}
  }

  function renderConditions() {
    const activeWrap = $('conditions-active');
    const gridWrap = $('conditions-grid');
    if (!activeWrap || !gridWrap) return;
    const active = loadActiveConditions();
    const activeSet = new Set(active);
    activeWrap.innerHTML = '';
    active.forEach((cond) => {
      const pill = document.createElement('button');
      pill.type = 'button';
      pill.className = `cond-active-pill${cond === 'Concentrating' ? ' is-conc' : ''}`;
      pill.textContent = `${cond} ×`;
      pill.setAttribute('aria-label', `Remove ${cond}`);
      pill.title = `Remove ${cond}`;
      pill.addEventListener('click', () => {
        saveActiveConditions(active.filter((c) => c !== cond));
        renderConditions();
      });
      activeWrap.appendChild(pill);
    });

    gridWrap.innerHTML = '';
    DND_CONDITIONS.forEach((cond) => {
      const btn = document.createElement('button');
      btn.type = 'button';
      const isOn = activeSet.has(cond);
      btn.className = `cond-opt-btn${isOn ? ' active' : ''}${cond === 'Concentrating' ? ' is-conc' : ''}`;
      btn.setAttribute('aria-pressed', isOn ? 'true' : 'false');
      btn.textContent = cond;
      btn.addEventListener('click', () => {
        const next = isOn ? active.filter((c) => c !== cond) : active.concat([cond]);
        saveActiveConditions(next);
        renderConditions();
      });
      gridWrap.appendChild(btn);
    });
  }

  function switchPlaySubTab(sub) {
    const valid = ['actions', 'abilities', 'skills', 'spells'];
    appState.playSubTab = valid.includes(sub) ? sub : 'actions';
    valid.forEach((key) => {
      const panel = $(`play-sub-${key}`);
      if (panel) panel.classList.toggle('hidden', key !== appState.playSubTab);
    });
    document.querySelectorAll('[data-play-sub]').forEach((btn) => {
      const active = btn.dataset.playSub === appState.playSubTab;
      btn.classList.toggle('active', active);
      btn.setAttribute('aria-selected', active ? 'true' : 'false');
      btn.setAttribute('tabindex', active ? '0' : '-1');
    });
  }

  function renderSkillsList() {
    const skList = $('skills-list');
    if (!skList) return;
    skList.innerHTML = '';
    const skills = appState.sheet?.skills || [];
    const q = (appState.skillSearch || '').trim().toLowerCase();
    const profOnly = appState.skillFilter === 'prof';
    let shown = 0;
    skills.forEach((sk) => {
      if (profOnly && !sk.proficient && !sk.expertise) return;
      if (q && !String(sk.label || '').toLowerCase().includes(q)) return;
      shown += 1;
      const item = document.createElement('button');
      item.type = 'button';
      item.className = `skill-row${sk.expertise ? ' is-exp' : sk.proficient ? ' is-prof' : ''}`;
      const mark = sk.expertise ? '◆ ' : sk.proficient ? '● ' : '○ ';
      item.innerHTML = `<span class="skill-name"><span class="skill-dot" aria-hidden="true">${mark}</span>${esc(sk.label)}</span><span class="skill-mod">${esc(sk.mod || '—')}</span>`;
      item.addEventListener('click', () => rollD20Check(`${sk.label} Check`, sk.mod));
      skList.appendChild(item);
    });
    if (shown === 0) {
      const empty = document.createElement('div');
      empty.className = 'muted small-text skill-empty';
      empty.textContent = profOnly ? 'No matching proficient skills.' : 'No matching skills.';
      skList.appendChild(empty);
    }
  }

  function safeRenderCombat() {
    try {
      window.CombatDashboard?.render(appState.sheet);
    } catch (err) {
      console.error('CombatDashboard render failed:', err);
    }
  }

  function renderPlay() {
    const s = appState.sheet;
    if (!s || !s.open) {
      $('play-empty').classList.remove('hidden');
      $('play-content').classList.add('hidden');
      safeRenderCombat();
      return;
    }
    $('play-empty').classList.add('hidden');
    $('play-content').classList.remove('hidden');
    switchPlaySubTab(appState.playSubTab);

    const v = s.vitals || {};
    $('v-ac').textContent = v.ac || '—';
    $('v-init').textContent = v.init || '—';
    $('v-speed').textContent = v.speed || '—';
    $('v-prof').textContent = v.proficiency || '—';

    // Heroic Inspiration + Spellcasting DC/Atk pills
    const inspBtn = $('btn-inspiration');
    if (inspBtn) {
      const isInsp = Boolean(v.inspiration);
      inspBtn.classList.toggle('active', isInsp);
      inspBtn.setAttribute('aria-pressed', isInsp ? 'true' : 'false');
    }
    const sc = s.spellcasting || {};
    const dcPill = $('play-spell-dc');
    if (dcPill) {
      const dcVal = String(sc.dc1 || '').trim();
      const modRaw = String(sc.mod1 || '').trim();
      const abMatch = /^(Str|Dex|Con|Int|Wis|Cha)\b/i.exec(modRaw);
      const abSuffix = abMatch ? ` (${abMatch[1].toUpperCase()})` : '';
      if (dcVal) {
        dcPill.textContent = `Spell DC ${dcVal}${abSuffix}`;
        dcPill.classList.remove('hidden');
      } else {
        dcPill.classList.add('hidden');
      }
    }

    const cur = parseInt(v.hpCurrent, 10);
    const max = parseInt(v.hpMax, 10);
    $('v-hp-cur').textContent = v.hpCurrent || '—';
    $('btn-hp-edit').ariaLabel = `Edit current hit points, ${$('v-hp-cur').textContent}`;
    $('v-hp-max').textContent = v.hpMax || '—';
    const pct = (!isNaN(cur) && !isNaN(max) && max > 0) ? Math.max(0, Math.min(100, (cur / max) * 100)) : 0;
    const fill = $('hp-bar-fill');
    fill.style.width = `${pct}%`;
    fill.style.background = pct <= 25 ? 'var(--danger)' : pct <= 50 ? 'var(--warn)' : 'var(--success)';

    const tempVal = (v.hpTemp || '').trim();
    if (tempVal && tempVal !== '0') {
      $('v-hp-temp').textContent = tempVal;
      $('v-hp-temp-wrap').classList.remove('hidden');
    } else {
      $('v-hp-temp-wrap').classList.add('hidden');
    }

    renderConditions();

    // Abilities (tap mod = check roll, tap save = save roll, tap score = edit field)
    const abGrid = $('abilities-grid');
    abGrid.innerHTML = '';
    (s.abilities || []).forEach((ab) => {
      const card = document.createElement('div');
      card.className = 'ability-card';

      const checkBtn = document.createElement('button');
      checkBtn.type = 'button';
      checkBtn.className = 'ability-check-btn';
      checkBtn.innerHTML = `
        <div class="vital-label">${esc(ab.label)}</div>
        <div class="ability-mod">${esc(ab.modifier || '—')}</div>
      `;
      checkBtn.addEventListener('click', () => rollD20Check(`${ab.label} Check`, ab.modifier));
      card.appendChild(checkBtn);

      const foot = document.createElement('div');
      foot.className = 'ability-card-foot';

      const scoreBtn = document.createElement('button');
      scoreBtn.type = 'button';
      scoreBtn.className = 'ability-score-btn';
      scoreBtn.setAttribute('aria-label', `Edit ${ab.label} score (${ab.score || 'blank'})`);
      scoreBtn.title = `Edit ${ab.label} score`;
      scoreBtn.textContent = ab.score || '—';
      scoreBtn.addEventListener('click', () => openFieldEditorByName(ab.scoreField));
      foot.appendChild(scoreBtn);

      const saveBtn = document.createElement('button');
      saveBtn.type = 'button';
      saveBtn.className = `ability-save-btn${ab.saveProf ? ' is-prof' : ''}`;
      saveBtn.innerHTML = `Save ${ab.saveProf ? '<span aria-hidden="true">● </span>' : ''}${esc(ab.saveMod || '—')}`;
      saveBtn.addEventListener('click', () => rollD20Check(`${ab.label} Save`, ab.saveMod));
      foot.appendChild(saveBtn);

      card.appendChild(foot);
      abGrid.appendChild(card);
    });

    // Passive Senses (prefer sheet Passive Perception when present, else 10 + skill mod)
    const passGrid = $('passives-grid');
    if (passGrid) {
      passGrid.innerHTML = '';
      const skills = s.skills || [];
      const sheetPP = String(v.passivePerception || '').trim();
      [
        { label: 'Perception', re: /^perception/i, override: sheetPP },
        { label: 'Investigation', re: /^investigation/i, override: '' },
        { label: 'Insight', re: /^insight/i, override: '' },
      ].forEach(({ label, re, override }) => {
        const sk = skills.find((x) => re.test(String(x.label || '')));
        const mod = sk ? parseSignedInt(sk.mod) : null;
        const val = override || (mod !== null ? String(10 + mod) : '—');
        const box = document.createElement('div');
        box.className = 'passive-box';
        box.innerHTML = `<span class="vital-label">${esc(label)}</span><span class="passive-val">${esc(val)}</span>`;
        passGrid.appendChild(box);
      });
    }

    // Attacks (tap to roll Attack + Damage, or Damage-only for Save DC / Auto attacks)
    const atkList = $('attacks-list');
    atkList.innerHTML = '';
    const attacks = s.attacks || [];
    $('attacks-card').classList.toggle('hidden', attacks.length === 0);
    attacks.forEach((a) => {
      const row = document.createElement('button');
      row.type = 'button';
      row.className = 'row-card row-card-tap';
      row.innerHTML = `
        <div class="row-main">
          <div class="row-title">${esc(a.name)}</div>
          <div class="row-sub">${esc([a.damage, a.damageType, a.range, a.description].filter(Boolean).join(' • '))}</div>
        </div>
        <span class="status-badge ok">${esc(a.toHit || '—')}</span>
      `;
      row.addEventListener('click', () => rollAttackEntry(a));
      atkList.appendChild(row);
    });

    // Spell Slots
    const slots = s.spellSlots || [];
    const slotsCard = $('slots-card');
    const slotsList = $('slots-list');
    slotsList.innerHTML = '';
    slotsCard.classList.toggle('hidden', slots.length === 0);
    slots.forEach((sl) => {
      const row = document.createElement('div');
      row.className = 'row-card';
      const left = document.createElement('div');
      left.className = 'row-main';
      left.innerHTML = `<div class="row-title">${esc(sl.label)}</div><div class="row-sub">${sl.used} / ${sl.total} used</div>`;
      const pips = document.createElement('div');
      pips.className = 'slot-pips';
      (sl.boxes || []).forEach((box, idx) => {
        const pip = document.createElement('button');
        pip.type = 'button';
        pip.className = `slot-pip ${box.checked ? 'used' : ''}`;
        pip.textContent = String(idx + 1);
        pip.title = box.field;
        pip.addEventListener('click', () => activateField(box.field, box.widgetIndex ?? 0));
        pips.appendChild(pip);
      });
      row.appendChild(left);
      row.appendChild(pips);
      slotsList.appendChild(row);
    });

    // Limited Features / Resources
    const resources = s.resources || [];
    const resCard = $('resources-card');
    const resList = $('resources-list');
    resList.innerHTML = '';
    resCard.classList.toggle('hidden', resources.length === 0);
    const emptyHint = $('actions-empty-hint');
    if (emptyHint) emptyHint.classList.toggle('hidden', attacks.length > 0 || resources.length > 0);
    resources.forEach((r) => {
      const row = document.createElement('div');
      row.className = 'row-card';
      const maxLabel = r.max ? `/ ${r.max}` : '';
      row.innerHTML = `
        <div class="row-main">
          <div class="row-title">${esc(r.name)}</div>
          <div class="row-sub">${esc(r.recovery || 'Resource')} • Used: ${esc(r.used || '0')} ${esc(maxLabel)}</div>
        </div>
      `;
      const ctrls = document.createElement('div');
      ctrls.className = 'seg-group';
      const minus = document.createElement('button');
      minus.type = 'button';
      minus.className = 'btn small';
      minus.textContent = '−';
      minus.addEventListener('click', () => {
        const target = currentSessionRef();
        if (!target) return;
        enqueueStep(target, (ref) => adjustField({ field: r.usedField, delta: -1, min: 0 }, ref));
      });
      const plus = document.createElement('button');
      plus.type = 'button';
      plus.className = 'btn small accent';
      plus.textContent = '+';
      plus.addEventListener('click', () => {
        const target = currentSessionRef();
        if (!target) return;
        enqueueStep(target, (ref) => adjustField({
          field: r.usedField,
          delta: 1,
          min: 0,
          maxField: r.id ? `Limited Feature Max Usages ${r.id}` : undefined,
        }, ref));
      });
      ctrls.appendChild(minus);
      ctrls.appendChild(plus);
      row.appendChild(ctrls);
      resList.appendChild(row);
    });

    // Skills (searchable & filterable)
    renderSkillsList();

    // Currency strip
    const curGrid = $('currency-grid');
    if (curGrid) {
      curGrid.innerHTML = '';
      const cur = s.currency || {};
      [
        { key: 'pp', label: 'PP', field: 'Platinum Pieces' },
        { key: 'gp', label: 'GP', field: 'Gold Pieces' },
        { key: 'ep', label: 'EP', field: 'Electrum Pieces' },
        { key: 'sp', label: 'SP', field: 'Silver Pieces' },
        { key: 'cp', label: 'CP', field: 'Copper Pieces' },
      ].forEach(({ key, label, field }) => {
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.className = 'currency-pill';
        btn.setAttribute('aria-label', `Edit ${field} (${cur[key] || '0'})`);
        btn.innerHTML = `<span class="vital-label">${label}</span><span class="currency-val">${esc(cur[key] || '0')}</span>`;
        btn.addEventListener('click', () => openFieldEditorByName(field));
        curGrid.appendChild(btn);
      });
    }

    // Notes
    const notesList = $('notes-list');
    notesList.innerHTML = '';
    const notes = (s.notes || []).filter((n) => n && n.value);
    notes.forEach((n) => {
      const block = document.createElement('div');
      block.className = 'note-item';
      block.innerHTML = `<div class="vital-label">${esc(n.label)}</div><pre>${esc(n.value)}</pre>`;
      notesList.appendChild(block);
    });
    if (notes.length === 0) {
      notesList.innerHTML = '<div class="muted small-text">No notes recorded on this sheet yet.</div>';
    }
    safeRenderCombat();
  }

  function enqueueStep(target, fn) {
    if (!target) return appState.stepChain;
    appState.stepChain = appState.stepChain
      .then(() => {
        if (!isCurrentSession(target)) return;
        return fn(target);
      })
      .catch(() => {});
    return appState.stepChain;
  }

  // HP Quick Actions
  $('btn-hp-full').addEventListener('click', () => {
    const target = currentSessionRef();
    if (!target) return;
    enqueueStep(target, (ref) => adjustField({
      field: 'HP Current',
      copyFromField: 'HP Max',
    }, ref));
  });
  $('btn-hp-edit').addEventListener('click', () => openFieldEditorByName('HP Current'));
  $('btn-hp-temp').addEventListener('click', () => openFieldEditorByName('HP Temp'));
  function applyCustomHp(sign) {
    const inp = $('hp-custom-amount');
    if (inp && inp.validity && inp.validity.badInput) return;
    const txt = inp ? String(inp.value || '').trim() : '';
    let raw = 1;
    if (txt !== '') {
      if (!/^\d+$/.test(txt)) return;
      raw = parseInt(txt, 10);
      if (Number.isNaN(raw) || raw < 1 || raw > 999) return;
    }
    if (inp) inp.value = '';
    const target = currentSessionRef();
    if (!target) return;
    enqueueStep(target, (ref) => adjustField({
      field: 'HP Current',
      delta: sign * raw,
      min: 0,
      maxField: 'HP Max',
      blankDefaultFromField: 'HP Max',
    }, ref));
  }
  if ($('btn-hp-dmg')) $('btn-hp-dmg').addEventListener('click', () => applyCustomHp(-1));
  if ($('btn-hp-heal')) $('btn-hp-heal').addEventListener('click', () => applyCustomHp(1));
  if ($('btn-inspiration')) {
    $('btn-inspiration').addEventListener('click', () => {
      const target = currentSessionRef();
      if (!target) return;
      enqueueStep(target, (ref) => activateField('Inspiration', 0, false, false, ref));
    });
  }
  if ($('btn-roll-init')) {
    $('btn-roll-init').addEventListener('click', () => rollD20Check('Initiative', appState.sheet?.vitals?.init));
  }
  const playSubTabs = Array.from(document.querySelectorAll('[data-play-sub]'));
  playSubTabs.forEach((btn, idx) => {
    btn.addEventListener('click', () => switchPlaySubTab(btn.dataset.playSub));
    btn.addEventListener('keydown', (ev) => {
      if (ev.key !== 'ArrowRight' && ev.key !== 'ArrowLeft') return;
      ev.preventDefault();
      const next = playSubTabs[(idx + (ev.key === 'ArrowRight' ? 1 : -1) + playSubTabs.length) % playSubTabs.length];
      if (next) {
        switchPlaySubTab(next.dataset.playSub);
        next.focus();
      }
    });
  });
  document.querySelectorAll('[data-skill-filter]').forEach((btn) => {
    btn.addEventListener('click', () => {
      appState.skillFilter = btn.dataset.skillFilter === 'prof' ? 'prof' : 'all';
      document.querySelectorAll('[data-skill-filter]').forEach((b) => {
        const isActive = b.dataset.skillFilter === appState.skillFilter;
        b.classList.toggle('active', isActive);
        b.setAttribute('aria-pressed', isActive ? 'true' : 'false');
      });
      renderSkillsList();
    });
  });
  if ($('skill-search')) {
    $('skill-search').addEventListener('input', () => {
      appState.skillSearch = $('skill-search').value || '';
      renderSkillsList();
    });
  }
  if ($('roll-toast-adv')) {
    $('roll-toast-adv').addEventListener('click', () => {
      if (appState.lastRollSpec) {
        rollD20Check(appState.lastRollSpec.label, appState.lastRollSpec.modStr, 'adv', appState.lastRollSpec.extraDamage);
      }
    });
  }
  if ($('roll-toast-dis')) {
    $('roll-toast-dis').addEventListener('click', () => {
      if (appState.lastRollSpec) {
        rollD20Check(appState.lastRollSpec.label, appState.lastRollSpec.modStr, 'dis', appState.lastRollSpec.extraDamage);
      }
    });
  }
  if ($('roll-toast-close')) {
    $('roll-toast-close').addEventListener('click', dismissRollToast);
  }
  $('btn-classes').addEventListener('click', () => invokeMenu('ClassesButton'));
  $('btn-short-rest').addEventListener('click', () => runCommand('short_rest'));
  $('btn-long-rest').addEventListener('click', () => runCommand('long_rest'));
  $('btn-spell-sheet').addEventListener('click', () => runCommand('spell_sheet'));
  $('btn-top-sync').addEventListener('click', async () => {
    if (appState.git && appState.git.enabled) {
      await doGitSync('');
    } else {
      await doSaveNow();
    }
  });

  // --- PDF SHEET VIEW (GESTURE-FIRST MOBILE CANVAS) ---
  function stepPdfPage(delta) {
    const maxPages = appState.sheet?.pageCount || 1;
    const next = appState.page + delta;
    if (next >= 0 && next < maxPages) {
      setPdfPage(next);
      loadPdfPage();
      return true;
    }
    return false;
  }

  function syncPageSelect(page, maxPages) {
    const pageSel = $('page-select');
    if (!pageSel) return;
    if (pageSel.children.length !== maxPages) {
      pageSel.innerHTML = '';
      for (let i = 0; i < maxPages; i++) {
        const opt = document.createElement('option');
        opt.value = String(i);
        opt.textContent = `Page ${i + 1} of ${maxPages}`;
        pageSel.appendChild(opt);
      }
    }
    pageSel.value = String(page);
    pageSel.disabled = maxPages <= 1;
  }

  function applyPdfZoom() {
    appState.zoom = Math.min(3.5, Math.max(1, Number(appState.zoom) || 1));
    const pct = `${Math.round(appState.zoom * 100)}%`;
    const zLabel = $('zoom-label');
    if (zLabel) {
      zLabel.textContent = pct;
      zLabel.ariaLabel = `Fit page width, current zoom ${pct}`;
      zLabel.classList.toggle('is-zoomed', appState.zoom > 1.02);
    }
    const stage = $('pdf-stage');
    if (stage) stage.style.width = pct;
  }

  function setPdfZoomAround(nextZoom, clientX, clientY) {
    const viewport = $('pdf-viewport');
    const clamped = Math.min(3.5, Math.max(1, +nextZoom.toFixed(3)));
    const prevZoom = appState.zoom || 1;
    if (Math.abs(clamped - prevZoom) < 0.005) return;
    const rect = viewport && typeof viewport.getBoundingClientRect === 'function'
      ? viewport.getBoundingClientRect()
      : { left: 0, top: 0, width: 390, height: 600 };
    const localX = typeof clientX === 'number' ? clientX - rect.left : rect.width / 2;
    const localY = typeof clientY === 'number' ? clientY - rect.top : rect.height / 2;
    const contentX = ((viewport ? viewport.scrollLeft : 0) + localX) / prevZoom;
    const contentY = ((viewport ? viewport.scrollTop : 0) + localY) / prevZoom;
    appState.zoom = clamped;
    applyPdfZoom();
    if (viewport) {
      viewport.scrollTop = Math.max(0, Math.round(contentY * clamped - localY));
      if (clamped <= 1.01) {
        viewport.scrollLeft = 0;
      } else {
        viewport.scrollLeft = Math.max(0, Math.round(contentX * clamped - localX));
      }
    }
  }

  if ($('page-select')) {
    $('page-select').addEventListener('change', () => {
      const target = parseInt($('page-select').value, 10);
      if (!Number.isNaN(target) && target !== appState.page) {
        setPdfPage(target);
        loadPdfPage();
      }
    });
  }

  $('zoom-label').addEventListener('click', () => {
    appState.zoom = 1;
    applyPdfZoom();
    $('pdf-viewport').scrollLeft = 0;
  });

  // Mobile touch gestures: 2-finger pinch-to-zoom, double-tap zoom/reset, horizontal swipe page turn.
  (() => {
    const viewport = $('pdf-viewport');
    const stage = $('pdf-stage');
    if (!viewport || typeof viewport.addEventListener !== 'function') return;

    let pinch = null;
    let swipe = null;
    let lastTap = { time: 0, x: 0, y: 0 };

    function touchDist(t0, t1) {
      return Math.hypot(t1.clientX - t0.clientX, t1.clientY - t0.clientY);
    }

    function resetSwipeTransform() {
      if (stage && stage.style) {
        stage.style.transition = '';
        stage.style.transform = '';
      }
    }

    // Prevent iOS Safari native full-page pinch-zoom from fighting our canvas pinch handler.
    const preventSafariGesture = (ev) => {
      if (ev.cancelable && typeof ev.preventDefault === 'function') ev.preventDefault();
    };
    viewport.addEventListener('gesturestart', preventSafariGesture, { passive: false });
    viewport.addEventListener('gesturechange', preventSafariGesture, { passive: false });

    viewport.addEventListener('touchstart', (ev) => {
      const touches = ev.touches || [];
      if (touches.length === 2) {
        swipe = null;
        resetSwipeTransform();
        pinch = {
          startDist: Math.max(10, touchDist(touches[0], touches[1])),
          startZoom: appState.zoom || 1,
        };
      } else if (touches.length === 1) {
        pinch = null;
        const t = touches[0];
        swipe = {
          startX: t.clientX,
          startY: t.clientY,
          dx: 0,
          dy: 0,
          locked: null,
          canSwipePage: (appState.zoom || 1) <= 1.05 && (appState.sheet?.pageCount || 1) > 1,
        };
      }
    }, { passive: true });

    viewport.addEventListener('touchmove', (ev) => {
      const touches = ev.touches || [];
      if (pinch && touches.length === 2) {
        if (ev.cancelable && typeof ev.preventDefault === 'function') ev.preventDefault();
        const dist = Math.max(10, touchDist(touches[0], touches[1]));
        const midX = (touches[0].clientX + touches[1].clientX) / 2;
        const midY = (touches[0].clientY + touches[1].clientY) / 2;
        const nextZoom = pinch.startZoom * (dist / pinch.startDist);
        setPdfZoomAround(nextZoom, midX, midY);
        appState.pdfGestureSuppressUntil = Date.now() + 300;
        return;
      }
      if (swipe && touches.length === 1) {
        const t = touches[0];
        swipe.dx = t.clientX - swipe.startX;
        swipe.dy = t.clientY - swipe.startY;
        if (!swipe.locked && (Math.abs(swipe.dx) > 12 || Math.abs(swipe.dy) > 12)) {
          swipe.locked = swipe.canSwipePage && Math.abs(swipe.dx) > Math.abs(swipe.dy) * 1.35 ? 'x' : 'y';
        }
        if (swipe.locked === 'x') {
          if (ev.cancelable && typeof ev.preventDefault === 'function') ev.preventDefault();
          const damped = Math.max(-72, Math.min(72, swipe.dx * 0.45));
          if (stage && stage.style) {
            stage.style.transition = 'none';
            stage.style.transform = `translateX(${damped}px)`;
          }
          appState.pdfGestureSuppressUntil = Date.now() + 300;
        }
      }
    }, { passive: false });

    function finishTouch(ev) {
      const touches = ev.touches || [];
      if (pinch && touches.length < 2) {
        pinch = null;
        appState.pdfGestureSuppressUntil = Date.now() + 300;
        return;
      }
      if (swipe && touches.length === 0) {
        const s = swipe;
        swipe = null;
        resetSwipeTransform();
        if (s.locked === 'x' && Math.abs(s.dx) >= 56) {
          appState.pdfGestureSuppressUntil = Date.now() + 320;
          stepPdfPage(s.dx < 0 ? 1 : -1);
          return;
        }
        if (Math.abs(s.dx) < 12 && Math.abs(s.dy) < 12) {
          const hitWidget = Boolean(
            ev.target && typeof ev.target.closest === 'function' && ev.target.closest('.widget-box'),
          );
          if (hitWidget) {
            lastTap = { time: 0, x: 0, y: 0 };
            return;
          }
          const now = Date.now();
          if (now - lastTap.time < 280 && Math.hypot(s.startX - lastTap.x, s.startY - lastTap.y) < 32) {
            lastTap = { time: 0, x: 0, y: 0 };
            appState.pdfGestureSuppressUntil = now + 320;
            if ((appState.zoom || 1) > 1.05) {
              setPdfZoomAround(1, s.startX, s.startY);
            } else {
              setPdfZoomAround(2.0, s.startX, s.startY);
            }
          } else {
            lastTap = { time: now, x: s.startX, y: s.startY };
          }
        }
      }
    }

    viewport.addEventListener('touchend', finishTouch, { passive: true });
    viewport.addEventListener('touchcancel', () => {
      pinch = null;
      swipe = null;
      resetSwipeTransform();
    }, { passive: true });

    viewport.addEventListener('wheel', (ev) => {
      if (!ev.ctrlKey) return;
      if (typeof ev.preventDefault === 'function') ev.preventDefault();
      const factor = ev.deltaY < 0 ? 1.12 : 1 / 1.12;
      setPdfZoomAround((appState.zoom || 1) * factor, ev.clientX, ev.clientY);
    }, { passive: false });
  })();

  async function loadPdfPage() {
    if (!appState.sheet || !appState.sheet.open) return;
    const seq = ++appState.pageLoadSeq;
    appState.pageWidgets = [];
    renderPdfOverlay();
    const page = appState.page;
    const rev = appState.sheet.revision;
    const sheetPath = appState.sheet.path || '';
    const maxPages = appState.sheet.pageCount || 1;
    $('page-label').textContent = `${page + 1} / ${maxPages}`;
    syncPageSelect(page, maxPages);
    applyPdfZoom();

    const width = Math.min(1800, Math.max(900, Math.round(window.innerWidth * (window.devicePixelRatio || 2))));
    const tokenQs = appState.token ? `&token=${encodeURIComponent(appState.token)}` : '';
    const sessionId = appState.sheet.sessionId || '';
    const sessionQs = sessionId ? `&session=${encodeURIComponent(sessionId)}` : '';
    const sheetQs = `&sheet=${encodeURIComponent(sheetPath)}${sessionQs}&rev=${encodeURIComponent(String(rev))}`;
    const imgUrl = `/api/session/page/${page}/image?w=${width}${sheetQs}${tokenQs}`;
    $('pdf-img').src = imgUrl;

    try {
      const wdata = await api(`/api/session/page/${page}/widgets?sheet=${encodeURIComponent(sheetPath)}${sessionQs}&rev=${encodeURIComponent(String(rev))}`);
      if (seq !== appState.pageLoadSeq || !appState.sheet || !appState.sheet.open) return;
      appState.pageWidgets = wdata.widgets || [];
      appState.pageSize = wdata.pageSize || [612, 792];
      renderPdfOverlay();
    } catch (_) {}
  }

  function renderPdfOverlay() {
    const overlay = $('pdf-overlay');
    overlay.innerHTML = '';
    const [pw, ph] = appState.pageSize;
    if (!pw || !ph) return;
    appState.pageWidgets.forEach((w) => {
      if (w.type === 'button' && w.readonly) return;
      const r = w.rect;
      if (!Array.isArray(r) || r.length < 4) return;
      const left = (Math.min(r[0], r[2]) / pw) * 100;
      const right = (Math.max(r[0], r[2]) / pw) * 100;
      const top = ((ph - Math.max(r[1], r[3])) / ph) * 100;
      const bottom = ((ph - Math.min(r[1], r[3])) / ph) * 100;
      const box = document.createElement('div');
      box.className = 'widget-box';
      box.style.left = `${left}%`;
      box.style.top = `${top}%`;
      box.style.width = `${Math.max(0.5, right - left)}%`;
      box.style.height = `${Math.max(0.5, bottom - top)}%`;
      box.title = `${w.name} (${w.type})`;
      box.addEventListener('click', async (ev) => {
        if (Date.now() < appState.pdfGestureSuppressUntil) return;
        ev.stopPropagation();
        const shift = $('chk-shift').checked || ev.shiftKey;
        const modifier = ev.ctrlKey || ev.metaKey;
        if (w.type === 'button' || w.type === 'checkbox' || w.type === 'radiobutton') {
          await activateField(w.name, w.index || 0, shift, modifier);
        } else {
          openFieldEditorByName(w.name);
        }
      });
      overlay.appendChild(box);
    });
  }

  // --- TOOLS TAB ---
  document.querySelectorAll('[data-cmd]').forEach((btn) => {
    btn.addEventListener('click', () => runCommand(btn.dataset.cmd));
  });
  $('field-search').addEventListener('input', renderFieldList);
  $('field-filter').addEventListener('change', renderFieldList);

  function renderTools() {
    const s = appState.sheet;
    if (!s || !s.open) return;

    const menuBox = $('mpmb-menus');
    menuBox.innerHTML = '';
    (s.menus || []).forEach((m) => {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'btn small';
      btn.disabled = !m.enabled;
      btn.textContent = (m.marked ? '✓ ' : '') + (m.label || m.name);
      btn.title = m.tooltip || m.name;
      btn.addEventListener('click', () => invokeMenu(m.name));
      menuBox.appendChild(btn);
    });

    renderFieldList();

    const bmBox = $('bookmarks-tree');
    bmBox.innerHTML = '';
    function renderBm(node, path, depth) {
      if (!node || !Array.isArray(node.children)) return;
      node.children.forEach((child, idx) => {
        const childPath = `${path}.children[${idx}]`;
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.className = 'bm-item';
        btn.style.marginLeft = `${depth * 14}px`;
        btn.textContent = child.name || '(Bookmark)';
        btn.addEventListener('click', () => runBookmark(childPath));
        bmBox.appendChild(btn);
        if (child.children && child.children.length) {
          renderBm(child, childPath, depth + 1);
        }
      });
    }
    renderBm(s.bookmarks, 'bookmarkRoot', 0);

    $('diag-output').textContent = JSON.stringify(
      {
        revision: s.revision,
        pageCount: s.pageCount,
        diagnostics: s.diagnostics,
        console: s.console,
      },
      null,
      2
    );
  }

  function renderFieldList() {
    const list = $('field-list');
    list.innerHTML = '';
    const s = appState.sheet;
    if (!s || !s.open) return;
    const q = ($('field-search').value || '').trim().toLowerCase();
    const filter = $('field-filter').value;
    const pageNames = new Set((appState.pageWidgets || []).map((w) => w.name));
    let shown = 0;
    for (const f of s.fields || []) {
      if (filter === 'writable' && (f.readonly || f.type === 'button')) continue;
      if (filter === 'page' && !pageNames.has(f.name)) continue;
      if (q && !f.name.toLowerCase().includes(q)) continue;
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'field-item';
      btn.innerHTML = `<span>${esc(f.name)}</span><span class="ftype">${esc(f.type)}${f.readonly ? ' · RO' : ''}</span>`;
      btn.addEventListener('click', () => openFieldEditorByName(f.name));
      list.appendChild(btn);
      shown++;
      if (shown >= 120) break;
    }
    if (shown === 0) {
      list.innerHTML = '<div class="muted small-text">No matching fields.</div>';
    }
  }

  // --- QUICK FIELD EDITOR MODAL ---
  async function openFieldEditorByName(name) {
    const target = currentSessionRef();
    if (!name || !target) return;
    try {
      const qs = new URLSearchParams({ name, sheet: target.sheet });
      if (target.session) qs.set('session', target.session);
      const info = await api(`/api/session/field?${qs.toString()}`);
      if (!isCurrentSession(target)) return;
      info._target = target;
      appState.selectedField = info;
      $('fm-title').textContent = info.name;
      $('fm-meta').textContent = `${info.type}${info.readonly ? ' • read-only' : ''}`;
      const body = $('fm-body');
      body.innerHTML = '';
      if ((info.type === 'combobox' || info.type === 'listbox') && Array.isArray(info.items) && info.items.length > 0 && !info.editable) {
        const sel = document.createElement('select');
        sel.id = 'fm-input';
        info.items.forEach(([label, val]) => {
          const opt = document.createElement('option');
          opt.value = val;
          opt.textContent = label;
          if (val === info.value || label === info.value) opt.selected = true;
          sel.appendChild(opt);
        });
        sel.disabled = !!info.readonly;
        body.appendChild(sel);
      } else if (info.multiline) {
        const ta = document.createElement('textarea');
        ta.id = 'fm-input';
        ta.value = info.value || '';
        ta.readOnly = !!info.readonly;
        body.appendChild(ta);
      } else {
        const inp = document.createElement('input');
        inp.type = 'text';
        inp.id = 'fm-input';
        inp.value = info.value || '';
        inp.readOnly = !!info.readonly;
        body.appendChild(inp);
        if (Array.isArray(info.items) && info.items.length > 0) {
          const sel = document.createElement('select');
          sel.innerHTML = '<option value="">Choose preset…</option>';
          info.items.forEach(([label, val]) => {
            const opt = document.createElement('option');
            opt.value = val;
            opt.textContent = label;
            sel.appendChild(opt);
          });
          sel.addEventListener('change', () => {
            if (sel.value) inp.value = sel.value;
          });
          body.appendChild(sel);
        }
      }
      $('fm-save').disabled = !!info.readonly || info.type === 'button';
      $('field-modal').classList.remove('hidden');
      setTimeout(() => {
        if (!isAuthModalOpen() && !$('field-modal').classList.contains('hidden')) {
          $('fm-input')?.focus();
        }
      }, 50);
    } catch (err) {
      showBanner(err.message, 'err');
    }
  }

  function closeFieldModal() {
    $('field-modal').classList.add('hidden');
    appState.selectedField = null;
  }
  $('fm-close').addEventListener('click', closeFieldModal);
  $('fm-cancel').addEventListener('click', closeFieldModal);
  $('fm-save').addEventListener('click', async () => {
    const info = appState.selectedField;
    const inp = $('fm-input');
    if (!info || !inp) return;
    const target = info._target;
    if (!isCurrentSession(target)) {
      closeFieldModal();
      showBanner('Active sheet changed; edit was cancelled to avoid modifying the wrong character', 'warn', 5000);
      return;
    }
    const mode = (info.type === 'combobox' || info.type === 'listbox') && !info.editable ? 'choice' : 'user';
    closeFieldModal();
    await editField(info.name, inp.value, mode, target);
  });

  function matchesConfirmedSession(expectedState) {
    if (!expectedState || !expectedState.open) return false;
    const cur = appState.sheet;
    if (!cur || !cur.open) return false;
    const expectedInst =
      typeof expectedState.serverInstanceId === 'string' ? expectedState.serverInstanceId : '';
    const curInst =
      typeof cur.serverInstanceId === 'string' && cur.serverInstanceId
        ? cur.serverInstanceId
        : appState.lastServerInstanceId || '';
    if (expectedInst && curInst !== expectedInst) return false;
    return (
      (cur.path || '') === (expectedState.path || '') &&
      (cur.sessionId || '') === (expectedState.sessionId || '')
    );
  }

  // --- SESSION ACTIONS ---
  async function handleActionResponse(res) {
    if (!res) return false;
    if (res.status === 'interaction_required' && res.interaction) {
      return openAcrobatInteraction(res.interaction, { allowAdoptNewInstance: false });
    }
    let applied = true;
    if (res.state) {
      const nextInst =
        typeof res.state.serverInstanceId === 'string' && res.state.serverInstanceId
          ? res.state.serverInstanceId
          : '';
      if (
        nextInst &&
        !appState.retiredServerInstanceIds.has(nextInst) &&
        appState.lastServerInstanceId &&
        nextInst !== appState.lastServerInstanceId
      ) {
        // Keep rejecting direct adoption of the unverified HTTP snapshot, but
        // wait for an independent session read to confirm whether the server
        // now holds this exact instance, path, and session.
        await refreshSession();
        applied = matchesConfirmedSession(res.state);
      } else {
        applied = applySessionState(res.state, { allowAdoptNewInstance: false });
      }
    }
    if (applied && res.message) showBanner(res.message, 'ok', 3000);
    return applied;
  }

  function currentSessionRef() {
    if (!appState.sheet || !appState.sheet.open) return null;
    return {
      sheet: appState.sheet.path || '',
      session: appState.sheet.sessionId || '',
    };
  }

  function isCurrentSession(ref) {
    if (!ref) return false;
    const cur = currentSessionRef();
    if (!cur) return false;
    return cur.sheet === ref.sheet && cur.session === ref.session;
  }

  function targetPayload(target) {
    const ref = target || currentSessionRef();
    if (!ref) return {};
    const out = { sheet: ref.sheet };
    if (ref.session) out.session = ref.session;
    return out;
  }

  async function editField(field, value, mode = 'user', target = null) {
    try {
      const res = await api('/api/session/edit', {
        method: 'POST',
        json: Object.assign({ field, value, mode }, targetPayload(target)),
      });
      await handleActionResponse(res);
      return true;
    } catch (err) {
      showBanner(err.message, 'err');
      return false;
    }
  }

  async function adjustField(payload, target = null) {
    try {
      const res = await api('/api/session/adjust', {
        method: 'POST',
        json: Object.assign({}, payload, targetPayload(target)),
      });
      await handleActionResponse(res);
      return true;
    } catch (err) {
      showBanner(err.message, 'err');
      return false;
    }
  }

  async function activateField(field, index = 0, shift = false, modifier = false, target = null) {
    try {
      const res = await api('/api/session/activate', {
        method: 'POST',
        json: Object.assign({ field, index, shift, modifier }, targetPayload(target)),
      });
      await handleActionResponse(res);
    } catch (err) {
      showBanner(err.message, 'err');
    }
  }

  async function invokeMenu(name, target = null) {
    try {
      const res = await api('/api/session/menu', {
        method: 'POST',
        json: Object.assign({ name }, targetPayload(target)),
      });
      await handleActionResponse(res);
    } catch (err) {
      showBanner(err.message, 'err');
    }
  }

  async function runCommand(action, target = null) {
    try {
      const res = await api('/api/session/command', {
        method: 'POST',
        json: Object.assign({ action }, targetPayload(target)),
      });
      await handleActionResponse(res);
    } catch (err) {
      showBanner(err.message, 'err');
    }
  }

  async function runBookmark(path, target = null) {
    try {
      const res = await api('/api/session/bookmark', {
        method: 'POST',
        json: Object.assign({ path }, targetPayload(target)),
      });
      await handleActionResponse(res);
    } catch (err) {
      showBanner(err.message, 'err');
    }
  }

  // --- LIVE ACROBAT MODAL / POPUP MENU / ALERT RENDERER ---
  function optionMinOrder(val) {
    if (typeof val === 'number') return Math.abs(val);
    if (val && typeof val === 'object') {
      let best = Infinity;
      for (const v of Object.values(val)) best = Math.min(best, optionMinOrder(v));
      return best;
    }
    return Infinity;
  }

  function normalizeDisplayText(text, unescapeAmp = false) {
    if (typeof text !== 'string' || !text) return '';
    // Normalize Unicode Mathematical Alphanumeric Symbols (U+1D400..U+1D7FF) and
    // Planck italic h (U+210E) used by MPMB alerts/dialogs into clean SF Pro text,
    // strip zero-width sort markers, and normalize en/em/narrow spaces.
    let out = text
      .replace(/[\u200B-\u200D\uFEFF]/g, '')
      .replace(/[\u2000-\u200A\u202F\u205F]/g, ' ')
      .replace(/\u210E/g, 'h')
      .replace(/[\u{1D400}-\u{1D7FF}]/gu, (ch) => {
        const cp = ch.codePointAt(0);
        const ranges = [
          [0x1d400, 26, 65], [0x1d41a, 26, 97], // Bold A-Z, a-z
          [0x1d434, 26, 65], [0x1d44e, 26, 97], // Italic A-Z, a-z
          [0x1d468, 26, 65], [0x1d482, 26, 97], // Bold Italic A-Z, a-z
          [0x1d5a0, 26, 65], [0x1d5ba, 26, 97], // Sans A-Z, a-z
          [0x1d5d4, 26, 65], [0x1d5ee, 26, 97], // Sans Bold A-Z, a-z
          [0x1d608, 26, 65], [0x1d622, 26, 97], // Sans Italic A-Z, a-z
          [0x1d63c, 26, 65], [0x1d656, 26, 97], // Sans Bold Italic A-Z, a-z
          [0x1d670, 26, 65], [0x1d68a, 26, 97], // Monospace A-Z, a-z
          [0x1d7ce, 10, 48], [0x1d7d8, 10, 48], [0x1d7e2, 10, 48], [0x1d7ec, 10, 48], [0x1d7f6, 10, 48], // Digits
        ];
        for (const [start, len, base] of ranges) {
          if (cp >= start && cp < start + len) return String.fromCharCode(base + (cp - start));
        }
        return ch;
      });
    if (unescapeAmp && out.includes('&&')) out = out.replace(/&&/g, '&');
    return out;
  }

  function optionLeaves(obj, prefix = [], out = []) {
    if (!obj || typeof obj !== 'object') return out;
    const entries = Object.entries(obj).sort(([ka, va], [kb, vb]) => {
      const oa = optionMinOrder(va);
      const ob = optionMinOrder(vb);
      return oa !== ob ? (oa < ob ? -1 : 1) : ka.localeCompare(kb);
    });
    for (const [k, v] of entries) {
      const next = prefix.concat([k]);
      if (typeof v === 'number') out.push({ path: next, value: v });
      else if (typeof v === 'boolean') out.push({ path: next, value: v ? 1 : -1 });
      else if (v && typeof v === 'object') optionLeaves(v, next, out);
    }
    return out;
  }

  function selectOption(tree, targetPath, multiple) {
    function clear(node) {
      if (!node || typeof node !== 'object') return;
      for (const k of Object.keys(node)) {
        if (typeof node[k] === 'number') node[k] = -Math.max(1, Math.abs(node[k]));
        else if (typeof node[k] === 'boolean') node[k] = false;
        else clear(node[k]);
      }
    }
    if (!multiple) clear(tree);
    let cur = tree;
    for (let i = 0; i < targetPath.length - 1; i++) cur = cur[targetPath[i]];
    const leaf = targetPath[targetPath.length - 1];
    if (typeof cur[leaf] === 'boolean') {
      cur[leaf] = multiple ? !cur[leaf] : true;
    } else {
      const old = typeof cur[leaf] === 'number' ? cur[leaf] : -1;
      cur[leaf] = multiple && old > 0 ? -old : Math.max(1, Math.abs(old));
    }
  }

  function interactionKey(inter) {
    if (!inter || !inter.id) return '';
    const inst = inter.serverInstanceId || appState.lastServerInstanceId || '';
    return `${inst}:${inter.id}`;
  }

  function retireInteraction(id, serverInstanceId = null) {
    if (!id) return;
    const inst = serverInstanceId || appState.lastServerInstanceId || '';
    appState.retiredInteractionKeys.add(`${inst}:${id}`);
  }

  function isUnverifiedServerInstanceInteraction(interaction) {
    const nextInst = interactionServerInst(interaction);
    return Boolean(
      nextInst &&
      !appState.retiredServerInstanceIds.has(nextInst) &&
      appState.lastServerInstanceId &&
      nextInst !== appState.lastServerInstanceId,
    );
  }

  function openAcrobatInteraction(
    interaction,
    { allowAdoptNewInstance = true, fromWs = false, fromStateSnapshot = false } = {},
  ) {
    if (!interaction || !interaction.id) return false;
    const nextInst = interactionServerInst(interaction);
    if (nextInst && appState.retiredServerInstanceIds.has(nextInst)) {
      return false;
    }
    const key = interactionKey(interaction);
    if (appState.retiredInteractionKeys.has(key)) {
      return false;
    }
    // Preserve in-progress user input if a duplicate delivery arrives for the
    // exact same active interaction ID (e.g. HTTP 202 arriving after WS).
    if (appState.activeInteraction && interactionKey(appState.activeInteraction) === key) {
      adoptServerInstance(nextInst, { allowAdoptNewInstance, fromWs });
      suspendNewCharModalForAcrobat();
      $('acrobat-modal').classList.remove('hidden');
      return true;
    }
    const nextSeq = interactionSeq(interaction);
    const sameAsWatermarkInst =
      !nextInst || !appState.lastServerInstanceId || nextInst === appState.lastServerInstanceId;
    // Reject stale interaction replies below the same-instance stateSeq or
    // interaction-sequence watermark (a duplicate of the active prompt already
    // returned above, and closed prompts with the same id are retired above).
    if (
      sameAsWatermarkInst &&
      nextSeq !== null &&
      ((!fromStateSnapshot && nextSeq < appState.lastStateSeq) ||
        nextSeq < appState.lastInteractionSeq)
    ) {
      return false;
    }
    // Do not let a delayed HTTP interaction_required response from an unobserved
    // server instance retire the current authoritative server or dismiss its prompt.
    // Start a fresh session read so a live prompt on a restarted server is still
    // recovered when WebSocket delivery is unavailable (and ignored if superseded).
    if (
      !allowAdoptNewInstance &&
      nextInst &&
      appState.lastServerInstanceId &&
      nextInst !== appState.lastServerInstanceId
    ) {
      refreshSession();
      return false;
    }
    if (appState.activeInteraction) {
      const curInst = interactionServerInst(appState.activeInteraction);
      const sameInst = !curInst || !nextInst || curInst === nextInst;
      const curSeq = interactionSeq(appState.activeInteraction);
      // Never let a delayed older interaction from the same server instance replace
      // or retire a newer active prompt.
      if (sameInst && curSeq !== null && nextSeq !== null && nextSeq <= curSeq) {
        return false;
      }
    }
    // Adopt the interaction's server instance consistently so an authoritative WS
    // interaction from a new server retires the previous server before any delayed
    // state response from the old server can arrive and retire the new one.
    if (!adoptServerInstance(nextInst, { allowAdoptNewInstance, fromWs, openingInteraction: true })) {
      return false;
    }
    if (!appState.sheet && (appState.lastServerInstanceId || nextInst)) {
      appState.pendingSessionRefreshInstanceId = appState.lastServerInstanceId || nextInst;
    }
    clearPendingSessionRefreshRetryTimer();
    const samePendingOp = Boolean(
      pendingStartupCreate &&
      pendingStartupCreate.operationId &&
      typeof interaction.operationId === 'string' &&
      interaction.operationId === pendingStartupCreate.operationId
    );
    if (appState.activeInteraction) {
      const prevKey = interactionKey(appState.activeInteraction);
      retireInteraction(appState.activeInteraction.id, appState.activeInteraction.serverInstanceId);
      if (
        pendingStartupCreate &&
        pendingStartupCreate.interactionKey === prevKey &&
        !inFlightSubmitKeys.has(prevKey) &&
        !samePendingOp
      ) {
        clearPendingStartupCreate();
      }
    }
    appState.activeInteraction = interaction;
    if (
      samePendingOp &&
      pendingStartupCreate.modalInstance === activeNewCharModalInstance &&
      pendingStartupCreate.draftSeq === newCharDraftSeq
    ) {
      pendingStartupCreate.interactionKey = interactionKey(interaction);
    }
    if (nextSeq !== null && nextSeq > appState.lastInteractionSeq) {
      appState.lastInteractionSeq = nextSeq;
    }
    const body = $('am-body');
    const footer = $('am-footer');
    const prevBodyScrollTop =
      !$('acrobat-modal').classList.contains('hidden') && typeof body.scrollTop === 'number'
        ? body.scrollTop
        : null;
    body.innerHTML = '';
    footer.innerHTML = '';

    if (interaction.kind === 'alert') {
      const req = interaction.request || {};
      $('am-title').textContent = normalizeDisplayText(req.cTitle || 'MPMB Alert', true);
      const msg = document.createElement('div');
      msg.className = 'ac-static';
      msg.textContent = normalizeDisplayText(req.cMsg || '');
      body.appendChild(msg);

      let chkInput = null;
      if (req.oCheckbox) {
        const lbl = document.createElement('label');
        lbl.className = 'ac-check';
        chkInput = document.createElement('input');
        chkInput.type = 'checkbox';
        chkInput.checked = !!req.oCheckbox.bInitialValue;
        lbl.appendChild(chkInput);
        lbl.appendChild(
          document.createTextNode(normalizeDisplayText(req.oCheckbox.cMsg || 'Do not show again'))
        );
        body.appendChild(lbl);
      }

      const nType = Number(req.nType || 0);
      const buttons =
        nType === 1 ? [['Cancel', 2], ['OK', 1]] :
        nType === 2 ? [['No', 3], ['Yes', 4]] :
        nType === 3 ? [['Cancel', 2], ['No', 3], ['Yes', 4]] :
        [['OK', 1]];
      buttons.forEach(([label, code], idx) => {
        const b = document.createElement('button');
        b.type = 'button';
        b.className = idx === buttons.length - 1 ? 'btn primary' : 'btn';
        b.textContent = label;
        b.addEventListener('click', () => submitInteraction({ button: code, checked: !!(chkInput && chkInput.checked) }));
        footer.appendChild(b);
      });
      suspendNewCharModalForAcrobat();
      $('acrobat-modal').classList.remove('hidden');
      return true;
    }

    // Standard Acrobat execDialog / popUpMenuEx
    const req = interaction.request || {};
    const desc = req.description || {};
    $('am-title').textContent = normalizeDisplayText(desc.name || 'MPMB Dialog', true);
    appState.modalValues = JSON.parse(JSON.stringify(req.values || {}));
    appState.modalPopupOptions = {};
    for (const [k, v] of Object.entries(appState.modalValues)) {
      if (v && typeof v === 'object' && !Array.isArray(v) && v.argb === undefined) {
        appState.modalPopupOptions[k] = JSON.parse(JSON.stringify(v));
      }
    }
    const enabled = req.enabled || {};
    const visible = req.visible || {};
    const red = req.red || {};
    const hoistedActions = [];
    const dialogKey = normalizeDisplayText(desc.name || 'MPMB Dialog', true);
    const dialogOpId = typeof interaction.operationId === 'string' && interaction.operationId
      ? interaction.operationId
      : null;
    const isSameDialog =
      appState.dialogUi.key === dialogKey &&
      appState.dialogUi.operationId === dialogOpId;
    if (isSameDialog) {
      if (prevBodyScrollTop !== null) {
        appState.dialogUi.scrollTop = prevBodyScrollTop;
      }
    } else {
      appState.dialogUi = {
        key: dialogKey,
        operationId: dialogOpId,
        openSections: new Set(),
        sourceTab: 'incl',
        search: '',
        scrollTop: 0,
      };
    }

    const nodeMap = new Map();
    const orderedIds = [];
    function indexTree(node, parentDisabled = false, parentHidden = false) {
      if (!node || typeof node !== 'object') return;
      const nid = node.item_id || '';
      const nkind = node.type || 'view';
      const nodeHidden =
        parentHidden ||
        (nid && visible[nid] === false) ||
        (typeof node.height === 'number' && node.height < 0);
      const nodeDisabled = parentDisabled || (nid && enabled[nid] === false);
      if (nid) {
        nodeMap.set(nid, node);
        orderedIds.push(nid);
      }
      if (
        (nkind === 'ok' || nkind === 'ok_cancel' || nkind === 'ok_cancel_other') &&
        !nodeHidden &&
        node.alignment !== 'align_offscreen'
      ) {
        hoistedActions.push({ el: node, disabled: nodeDisabled });
      }
      if (Array.isArray(node.elements)) {
        node.elements.forEach((child) => indexTree(child, nodeDisabled, nodeHidden));
      }
    }
    indexTree(desc);

    function makeDisclosure(key, summaryText, contentBuilder, defaultOpen = false) {
      const det = document.createElement('details');
      det.className = 'ac-disclosure';
      const isOpen = appState.dialogUi.openSections.has(key) || (defaultOpen && !appState.dialogUi.openSections.has(`!${key}`));
      if (isOpen) det.open = true;
      const sum = document.createElement('summary');
      sum.textContent = summaryText;
      det.appendChild(sum);
      const inner = document.createElement('div');
      inner.className = 'ac-disclosure-body';
      contentBuilder(inner);
      det.appendChild(inner);
      det.addEventListener('toggle', () => {
        if (det.open) {
          appState.dialogUi.openSections.add(key);
          appState.dialogUi.openSections.delete(`!${key}`);
        } else {
          appState.dialogUi.openSections.delete(key);
          if (defaultOpen) appState.dialogUi.openSections.add(`!${key}`);
        }
      });
      return det;
    }

    function buildSpinInput(id, el, disabled) {
      const rawVal = Object.prototype.hasOwnProperty.call(appState.modalValues, id) ? appState.modalValues[id] : '';
      const isSpin = !!el.SpinEdit && !el.PopupEdit && !el.readonly;
      const wrap = document.createElement('div');
      wrap.className = isSpin ? 'ac-spin' : 'ac-col';
      const inp = document.createElement('input');
      inp.type = el.password ? 'password' : 'text';
      if (isSpin) inp.inputMode = 'numeric';
      if (!isSpin && typeof el.char_width === 'number' && el.char_width <= 4) {
        inp.className = 'ac-compact-input';
      }
      inp.value = rawVal === undefined || rawVal === null ? '' : String(rawVal);
      inp.disabled = disabled;
      inp.readOnly = !!el.readonly;
      inp.addEventListener('input', () => {
        appState.modalValues[id] = inp.value;
      });
      inp.addEventListener('change', () => {
        appState.modalValues[id] = inp.value;
        if (appState.suppressNextBlurSubmit) {
          appState.suppressNextBlurSubmit = false;
          return;
        }
        submitInteraction({ event: id, values: appState.modalValues });
      });
      if (isSpin) {
        const minus = document.createElement('button');
        minus.type = 'button';
        minus.className = 'ac-spin-btn';
        minus.setAttribute('aria-label', 'Decrease');
        minus.disabled = disabled;
        minus.textContent = '−';
        minus.addEventListener('click', () => {
          const n = parseInt(inp.value, 10) || 0;
          appState.modalValues[id] = String(n - 1);
          submitInteraction({ event: id, values: appState.modalValues });
        });
        const plus = document.createElement('button');
        plus.type = 'button';
        plus.className = 'ac-spin-btn';
        plus.setAttribute('aria-label', 'Increase');
        plus.disabled = disabled;
        plus.textContent = '+';
        plus.addEventListener('click', () => {
          const n = parseInt(inp.value, 10) || 0;
          appState.modalValues[id] = String(n + 1);
          submitInteraction({ event: id, values: appState.modalValues });
        });
        wrap.appendChild(minus);
        wrap.appendChild(inp);
        wrap.appendChild(plus);
      } else {
        wrap.appendChild(inp);
      }
      return wrap;
    }

    function renderAbilityScoresDialog() {
      const root = document.createElement('div');
      root.className = 'ac-mobile-ability';

      // Discover dynamic columns (00, 01, 02, ...) in dialog order.
      const colPrefixes = [];
      orderedIds.forEach((cid) => {
        const m = /^(\d\d)Nm$/.exec(cid);
        if (m && !colPrefixes.includes(m[1])) colPrefixes.push(m[1]);
      });
      const colName = (p) => {
        const raw = appState.modalValues[`${p}Nm`] || nodeMap.get(`${p}Nm`)?.name || `Col ${p}`;
        return normalizeDisplayText(String(raw), true).replace(/\s+/g, ' ').trim();
      };

      // Sticky summary bar: Point Buy total + Add/Remove Column
      const summary = document.createElement('div');
      summary.className = 'ac-ab-summary';
      const pbTotal = appState.modalValues.toPB ?? nodeMap.get('toPB')?.name ?? '0';
      const pbChip = document.createElement('div');
      pbChip.className = 'ac-ab-pb-total';
      pbChip.innerHTML = `<span class="ac-ab-pb-label">Point Buy</span><strong>${esc(String(pbTotal))}</strong>`;
      summary.appendChild(pbChip);

      const colActions = document.createElement('div');
      colActions.className = 'ac-ab-col-actions';
      ['cAdB', 'cReB'].forEach((btnId) => {
        const btnEl = nodeMap.get(btnId);
        if (!btnEl || visible[btnId] === false) return;
        const b = document.createElement('button');
        b.type = 'button';
        b.className = 'btn small';
        b.disabled = enabled[btnId] === false;
        b.textContent = normalizeDisplayText(appState.modalValues[btnId] || btnEl.name || btnId, true);
        b.addEventListener('click', () => submitInteraction({ event: btnId, values: appState.modalValues }));
        colActions.appendChild(b);
      });
      if (colActions.children.length > 0) summary.appendChild(colActions);
      root.appendChild(summary);

      // 6 core abilities + optional 7th ability
      const abilities = [
        { code: 'St', fallback: 'Strength' },
        { code: 'Dx', fallback: 'Dexterity' },
        { code: 'Cn', fallback: 'Constitution' },
        { code: 'In', fallback: 'Intelligence' },
        { code: 'Ws', fallback: 'Wisdom' },
        { code: 'Ch', fallback: 'Charisma' },
        { code: 'HS', fallback: '7th Ability', isSeventh: true },
      ];

      const list = document.createElement('div');
      list.className = 'ac-ab-cards';

      abilities.forEach(({ code, fallback, isSeventh }) => {
        const card = document.createElement('div');
        card.className = 'ac-ab-card';
        const rowVisible = !isSeventh || visible[`00${code}`] !== false;

        const hdr = document.createElement('div');
        hdr.className = 'ac-ab-card-hdr';

        const titleSide = document.createElement('div');
        titleSide.className = 'ac-ab-title-side';

        if (isSeventh && isPlainObj(appState.modalValues.nmHS)) {
          const sel = document.createElement('select');
          sel.className = 'ac-popup ac-ab-seventh-sel';
          sel.disabled = enabled.nmHS === false;
          const leaves = optionLeaves(appState.modalValues.nmHS);
          leaves.forEach((l, idx) => {
            const opt = document.createElement('option');
            opt.value = String(idx);
            opt.textContent = normalizeDisplayText(l.path.join(' › '));
            if (l.value > 0) opt.selected = true;
            sel.appendChild(opt);
          });
          sel.addEventListener('change', () => {
            const chosen = leaves[Number(sel.value)];
            if (!chosen) return;
            const copy = JSON.parse(JSON.stringify(appState.modalValues.nmHS));
            selectOption(copy, chosen.path, false);
            appState.modalValues.nmHS = copy;
            submitInteraction({ event: 'nmHS', values: appState.modalValues });
          });
          titleSide.appendChild(sel);
        } else {
          const nameEl = document.createElement('div');
          nameEl.className = 'ac-ab-name';
          nameEl.textContent = normalizeDisplayText(appState.modalValues[`nm${code}`] || nodeMap.get(`nm${code}`)?.name || fallback, true);
          titleSide.appendChild(nameEl);
        }

        if (rowVisible) {
          const meta = document.createElement('div');
          meta.className = 'ac-ab-meta';
          const curScore = appState.modalValues[`ol${code}`] ?? nodeMap.get(`ol${code}`)?.name ?? '—';
          const pbVal = appState.modalValues[`pb${code}`] ?? nodeMap.get(`pb${code}`)?.name ?? '0';
          meta.textContent = `Current ${curScore} · PB ${pbVal}`;
          titleSide.appendChild(meta);
        }
        hdr.appendChild(titleSide);

        if (rowVisible) {
          const totalRaw = appState.modalValues[`to${code}`] ?? nodeMap.get(`to${code}`)?.name ?? '0';
          const totalNum = parseInt(String(totalRaw), 10);
          const modStr = !Number.isNaN(totalNum)
            ? ` (${Math.floor((totalNum - 10) / 2) >= 0 ? '+' : ''}${Math.floor((totalNum - 10) / 2)})`
            : '';
          const badge = document.createElement('div');
          badge.className = 'ac-ab-total-badge';
          badge.innerHTML = `<span class="ac-ab-total-num">${esc(String(totalRaw))}</span><span class="ac-ab-total-mod">${esc(modStr)}</span>`;
          hdr.appendChild(badge);
        }
        card.appendChild(hdr);

        if (rowVisible) {
          // Base score row
          const baseId = `00${code}`;
          const baseEl = nodeMap.get(baseId);
          if (baseEl && visible[baseId] !== false) {
            const baseRow = document.createElement('div');
            baseRow.className = 'ac-ab-row';
            const lbl = document.createElement('span');
            lbl.className = 'ac-ab-row-lbl';
            lbl.textContent = colName('00');
            baseRow.appendChild(lbl);
            baseRow.appendChild(buildSpinInput(baseId, baseEl, enabled[baseId] === false));
            card.appendChild(baseRow);
          }

          // Bonus/override columns (01..NN)
          const extraCols = colPrefixes.filter((p) => p !== '00' && nodeMap.has(`${p}${code}`) && visible[`${p}${code}`] !== false);
          if (extraCols.length > 0) {
            const activeChips = [];
            extraCols.forEach((p) => {
              const id = `${p}${code}`;
              const label = colName(p);
              const val = String(appState.modalValues[id] ?? '').trim();
              const num = parseInt(val, 10);
              const isMaxCol = /max total/i.test(label);
              if (val && val !== '0' && !(isMaxCol && val === '20')) {
                const display = !Number.isNaN(num) && !isMaxCol && !/override/i.test(label) && num > 0 ? `+${num}` : val;
                activeChips.push(`${label}: ${display}`);
              }
            });

            if (activeChips.length > 0) {
              const chips = document.createElement('div');
              chips.className = 'ac-ab-chips';
              activeChips.forEach((txt) => {
                const chip = document.createElement('span');
                chip.className = 'ac-ab-chip';
                chip.textContent = txt;
                chips.appendChild(chip);
              });
              card.appendChild(chips);
            }

            const det = makeDisclosure(
              `ab-${code}`,
              activeChips.length > 0 ? `Bonuses & Overrides (${activeChips.length} active)` : 'Bonuses & Overrides',
              (inner) => {
                extraCols.forEach((p) => {
                  const id = `${p}${code}`;
                  const colEl = nodeMap.get(id);
                  const row = document.createElement('div');
                  row.className = 'ac-ab-row';
                  const lbl = document.createElement('span');
                  lbl.className = 'ac-ab-row-lbl';
                  lbl.textContent = colName(p);
                  row.appendChild(lbl);
                  row.appendChild(buildSpinInput(id, colEl, enabled[id] === false));
                  inner.appendChild(row);
                });
              },
              false
            );
            card.appendChild(det);
          }
        }
        list.appendChild(card);
      });
      root.appendChild(list);

      // Collapsible Class Notes & Remarks
      const infoItems = [];
      orderedIds.forEach((nid) => {
        if (/^cl[a-z]{2}$/.test(nid)) {
          const cl = nodeMap.get(nid);
          const tx = nodeMap.get(`tx${nid.slice(2)}`);
          if (cl && tx && visible[nid] !== false) {
            infoItems.push({
              title: normalizeDisplayText(cl.name || '', true),
              body: normalizeDisplayText(appState.modalValues[`tx${nid.slice(2)}`] || tx.name || '', true),
            });
          }
        }
      });
      ['exT0', 'exT1'].forEach((tid) => {
        const el = nodeMap.get(tid);
        if (el && visible[tid] !== false) {
          const txt = normalizeDisplayText(appState.modalValues[tid] || el.name || '', true).trim();
          if (txt) infoItems.push({ title: tid === 'exT0' ? 'Point Buy & Standard Array' : 'Footnotes', body: txt });
        }
      });
      if (infoItems.length > 0) {
        root.appendChild(makeDisclosure('ab-notes', 'Class Improvements & Remarks', (inner) => {
          infoItems.forEach(({ title, body: txt }) => {
            const blk = document.createElement('div');
            blk.className = 'ac-note-block';
            if (title) {
              const h = document.createElement('div');
              h.className = 'ac-note-title';
              h.textContent = title;
              blk.appendChild(h);
            }
            const p = document.createElement('div');
            p.className = 'ac-static';
            p.textContent = txt;
            blk.appendChild(p);
            inner.appendChild(blk);
          });
        }, false));
      }

      return root;
    }

    function renderDualListDialog() {
      const root = document.createElement('div');
      root.className = 'ac-mobile-dual';

      const inclLeaves = optionLeaves(appState.modalValues.IncL);
      const exclLeaves = optionLeaves(appState.modalValues.ExcL);
      const isGetMoreLeaf = (l) => /click this line to get more content/i.test(l.path.join(' '));
      const inclCount = inclLeaves.length;
      const exclCount = exclLeaves.filter((l) => !isGetMoreLeaf(l)).length;

      // Segmented control: Included | Excluded
      const seg = document.createElement('div');
      seg.className = 'ac-seg-control';
      seg.setAttribute('role', 'tablist');

      const tabIncl = document.createElement('button');
      tabIncl.type = 'button';
      tabIncl.setAttribute('role', 'tab');
      tabIncl.setAttribute('aria-selected', appState.dialogUi.sourceTab === 'incl' ? 'true' : 'false');
      tabIncl.className = `ac-seg-btn${appState.dialogUi.sourceTab === 'incl' ? ' active' : ''}`;
      tabIncl.textContent = `Included (${inclCount})`;

      const tabExcl = document.createElement('button');
      tabExcl.type = 'button';
      tabExcl.setAttribute('role', 'tab');
      tabExcl.setAttribute('aria-selected', appState.dialogUi.sourceTab === 'excl' ? 'true' : 'false');
      tabExcl.className = `ac-seg-btn${appState.dialogUi.sourceTab === 'excl' ? ' active' : ''}`;
      tabExcl.textContent = `Excluded (${exclCount})`;

      seg.appendChild(tabIncl);
      seg.appendChild(tabExcl);
      root.appendChild(seg);

      // Search bar
      const searchWrap = document.createElement('div');
      searchWrap.className = 'ac-search-wrap';
      const searchInput = document.createElement('input');
      searchInput.type = 'search';
      searchInput.className = 'ac-search-input';
      searchInput.placeholder = 'Filter items…';
      searchInput.setAttribute('aria-label', 'Filter items');
      searchInput.value = appState.dialogUi.search || '';
      searchWrap.appendChild(searchInput);
      root.appendChild(searchWrap);

      // Bulk actions bar
      const actionsRow = document.createElement('div');
      actionsRow.className = 'ac-dual-actions';
      root.appendChild(actionsRow);

      // List container
      const listWrap = document.createElement('div');
      listWrap.className = 'ac-dual-list';
      root.appendChild(listWrap);

      function treeHasEnabledItem(node, targetId, enabledMap) {
        if (!node || typeof node !== 'object') return false;
        if (node.item_id === targetId) return !enabledMap || enabledMap[targetId] !== false;
        return Array.isArray(node.elements) && node.elements.some((c) => treeHasEnabledItem(c, targetId, enabledMap));
      }

      async function moveLeaf(listId, moveBtnId, leaf) {
        if (appState.dualMoveInFlight) return;
        const startKey = interactionKey(appState.activeInteraction);
        appState.dualMoveInFlight = true;
        try {
          const copy = JSON.parse(JSON.stringify(appState.modalValues[listId]));
          selectOption(copy, leaf.path, false);
          appState.modalValues[listId] = copy;
          const step1 = await submitInteraction({ event: listId, values: appState.modalValues });
          if (
            moveBtnId &&
            step1 &&
            step1.ok &&
            step1.interaction &&
            step1.interaction.kind === 'dialog' &&
            interactionKey(step1.interaction) !== startKey &&
            appState.activeInteraction &&
            interactionKey(appState.activeInteraction) === interactionKey(step1.interaction) &&
            treeHasEnabledItem(
              step1.interaction.request?.description,
              moveBtnId,
              step1.interaction.request?.enabled,
            )
          ) {
            await submitInteraction({ event: moveBtnId, values: appState.modalValues });
          }
        } finally {
          appState.dualMoveInFlight = false;
        }
      }

      function renderActiveDualTab() {
        const isIncl = appState.dialogUi.sourceTab === 'incl';
        tabIncl.classList.toggle('active', isIncl);
        tabExcl.classList.toggle('active', !isIncl);
        tabIncl.setAttribute('aria-selected', isIncl ? 'true' : 'false');
        tabExcl.setAttribute('aria-selected', !isIncl ? 'true' : 'false');

        // Bulk action buttons for active tab
        actionsRow.innerHTML = '';
        const bulkId = isIncl ? 'BTLA' : 'BTRA';
        if (nodeMap.has(bulkId) && visible[bulkId] !== false) {
          const bulkBtn = document.createElement('button');
          bulkBtn.type = 'button';
          bulkBtn.className = 'btn small';
          bulkBtn.disabled = enabled[bulkId] === false || (isIncl ? inclCount === 0 : exclCount === 0);
          bulkBtn.textContent = isIncl ? 'Exclude All' : 'Include All';
          bulkBtn.addEventListener('click', () => submitInteraction({ event: bulkId, values: appState.modalValues }));
          actionsRow.appendChild(bulkBtn);
        }
        if (nodeMap.has('bMor') && visible.bMor !== false) {
          const morBtn = document.createElement('button');
          morBtn.type = 'button';
          morBtn.className = 'btn small accent';
          morBtn.disabled = enabled.bMor === false;
          morBtn.textContent = normalizeDisplayText(appState.modalValues.bMor || nodeMap.get('bMor').name || 'Get More', true);
          morBtn.addEventListener('click', () => submitInteraction({ event: 'bMor', values: appState.modalValues }));
          actionsRow.appendChild(morBtn);
        }
        if (nodeMap.has('bSrc') && visible.bSrc !== false) {
          const srcBtn = document.createElement('button');
          srcBtn.type = 'button';
          srcBtn.className = 'btn small';
          srcBtn.disabled = enabled.bSrc === false;
          srcBtn.textContent = 'Abbreviations';
          srcBtn.addEventListener('click', () => submitInteraction({ event: 'bSrc', values: appState.modalValues }));
          actionsRow.appendChild(srcBtn);
        }
        if (nodeMap.has('bWhy') && visible.bWhy !== false) {
          const whyBtn = document.createElement('button');
          whyBtn.type = 'button';
          whyBtn.className = 'btn small';
          whyBtn.textContent = normalizeDisplayText(nodeMap.get('bWhy').name || 'Why only SRD?', true);
          whyBtn.addEventListener('click', () => submitInteraction({ event: 'bWhy', values: appState.modalValues }));
          actionsRow.appendChild(whyBtn);
        }
        const bLinText = normalizeDisplayText(appState.modalValues.bLin || nodeMap.get('bLin')?.name || '', true).trim();
        if (nodeMap.has('bLin') && visible.bLin !== false && bLinText) {
          const linBtn = document.createElement('button');
          linBtn.type = 'button';
          linBtn.className = 'ac-link';
          linBtn.textContent = bLinText;
          linBtn.addEventListener('click', () => submitInteraction({ event: 'bLin', values: appState.modalValues }));
          actionsRow.appendChild(linBtn);
        }

        // Render grouped list items
        listWrap.innerHTML = '';
        const listId = isIncl ? 'IncL' : 'ExcL';
        const moveBtnId = isIncl ? 'BTL1' : 'BTR1';
        const rawLeaves = isIncl ? inclLeaves : exclLeaves;
        const q = (appState.dialogUi.search || '').trim().toLowerCase();

        const groups = new Map();
        rawLeaves.forEach((l) => {
          const fullLabel = normalizeDisplayText(l.path.join(' › '));
          if (q && !fullLabel.toLowerCase().includes(q)) return;
          if (isGetMoreLeaf(l)) {
            if (!groups.has('__more__')) groups.set('__more__', []);
            groups.get('__more__').push(l);
            return;
          }
          const grp = l.path.length > 1 ? normalizeDisplayText(l.path[0]) : '';
          if (!groups.has(grp)) groups.set(grp, []);
          groups.get(grp).push(l);
        });

        if (groups.size === 0) {
          const empty = document.createElement('div');
          empty.className = 'ac-empty-list muted';
          empty.textContent = q ? 'No matching items.' : (isIncl ? 'No included items.' : 'No excluded items.');
          listWrap.appendChild(empty);
          return;
        }

        for (const [grp, items] of groups.entries()) {
          if (grp === '__more__') {
            items.forEach((l) => {
              const moreBtn = document.createElement('button');
              moreBtn.type = 'button';
              moreBtn.className = 'btn small accent ac-more-btn';
              moreBtn.textContent = '+ Get More Content…';
              moreBtn.addEventListener('click', () => {
                if (nodeMap.has('bMor') && enabled.bMor !== false) {
                  submitInteraction({ event: 'bMor', values: appState.modalValues });
                } else {
                  moveLeaf('ExcL', null, l);
                }
              });
              listWrap.appendChild(moreBtn);
            });
            continue;
          }
          if (grp) {
            const gh = document.createElement('div');
            gh.className = 'ac-list-group-hdr';
            gh.textContent = grp;
            listWrap.appendChild(gh);
          }
          const card = document.createElement('div');
          card.className = 'ac-grouped-rows';
          items.forEach((l) => {
            const row = document.createElement('div');
            row.className = `ac-dual-row${l.value > 0 ? ' selected' : ''}`;

            const mainBtn = document.createElement('button');
            mainBtn.type = 'button';
            mainBtn.className = 'ac-dual-row-main';
            mainBtn.textContent = normalizeDisplayText(l.path.length > 1 ? l.path.slice(1).join(' › ') : l.path[0]);
            mainBtn.addEventListener('click', () => {
              const copy = JSON.parse(JSON.stringify(appState.modalValues[listId]));
              selectOption(copy, l.path, false);
              appState.modalValues[listId] = copy;
              submitInteraction({ event: listId, values: appState.modalValues });
            });
            row.appendChild(mainBtn);

            const rowCtrls = document.createElement('div');
            rowCtrls.className = 'ac-dual-row-actions';
            if (isIncl && nodeMap.has('BTNU') && visible.BTNU !== false) {
              const upBtn = document.createElement('button');
              upBtn.type = 'button';
              upBtn.className = 'ac-dual-icon-btn';
              upBtn.setAttribute('aria-label', 'Move up');
              upBtn.disabled = enabled.BTNU === false;
              upBtn.textContent = '↑';
              upBtn.addEventListener('click', (ev) => {
                ev.stopPropagation();
                moveLeaf('IncL', 'BTNU', l);
              });
              rowCtrls.appendChild(upBtn);
            }
            if (isIncl && nodeMap.has('BTND') && visible.BTND !== false) {
              const downBtn = document.createElement('button');
              downBtn.type = 'button';
              downBtn.className = 'ac-dual-icon-btn';
              downBtn.setAttribute('aria-label', 'Move down');
              downBtn.disabled = enabled.BTND === false;
              downBtn.textContent = '↓';
              downBtn.addEventListener('click', (ev) => {
                ev.stopPropagation();
                moveLeaf('IncL', 'BTND', l);
              });
              rowCtrls.appendChild(downBtn);
            }
            if (nodeMap.has(moveBtnId) && enabled[moveBtnId] !== false) {
              const actBtn = document.createElement('button');
              actBtn.type = 'button';
              actBtn.className = `ac-dual-pill${isIncl ? ' danger-pill' : ' accent-pill'}`;
              actBtn.textContent = isIncl ? 'Exclude' : 'Include';
              actBtn.addEventListener('click', (ev) => {
                ev.stopPropagation();
                moveLeaf(listId, moveBtnId, l);
              });
              rowCtrls.appendChild(actBtn);
            }
            if (rowCtrls.children.length > 0) row.appendChild(rowCtrls);
            card.appendChild(row);
          });
          listWrap.appendChild(card);
        }
      }

      tabIncl.addEventListener('click', () => {
        appState.dialogUi.sourceTab = 'incl';
        renderActiveDualTab();
      });
      tabExcl.addEventListener('click', () => {
        appState.dialogUi.sourceTab = 'excl';
        renderActiveDualTab();
      });
      searchInput.addEventListener('input', () => {
        appState.dialogUi.search = searchInput.value;
        renderActiveDualTab();
      });
      renderActiveDualTab();

      // Render any additional interactive controls not handled above (e.g., Spell Sheet options Amnd/SAdd/SDep/Dash/Glos).
      const handledDualIds = new Set([
        'IncL', 'ExcL', 'BTL1', 'BTR1', 'BTLA', 'BTRA', 'BTNU', 'BTND',
        'bMor', 'bSrc', 'bWhy', 'bLin', 'ExTx',
        'bCla', 'bRac', 'bBac', 'bBaF', 'bFea', 'bSpe', 'bAtk', 'bArm', 'bAmm', 'bMag', 'bCom', 'bCre',
      ]);
      const extraInteractive = [];
      orderedIds.forEach((eid) => {
        if (handledDualIds.has(eid) || visible[eid] === false) return;
        const el = nodeMap.get(eid);
        if (!el || Array.isArray(el.elements)) return;
        const k = el.type || '';
        if (k === 'check_box' || k === 'radio' || k === 'popup' || k === 'edit_text' || k === 'button' || k === 'link_text') {
          extraInteractive.push(el);
        }
      });
      if (extraInteractive.length > 0) {
        const optsCard = document.createElement('div');
        optsCard.className = 'ac-cluster ac-dual-options-card';
        const optsTitle = document.createElement('div');
        optsTitle.className = 'ac-cluster-title';
        optsTitle.textContent = 'Options';
        optsCard.appendChild(optsTitle);
        const optsInner = document.createElement('div');
        optsInner.className = 'ac-col';
        extraInteractive.forEach((el) => {
          const renderedEl = renderNode(el, false, null);
          if (renderedEl) optsInner.appendChild(renderedEl);
        });
        optsCard.appendChild(optsInner);
        root.appendChild(optsCard);
      }

      // Category exclusion buttons (Classes, Species, Spells, etc.)
      const catIds = ['bCla', 'bRac', 'bBac', 'bBaF', 'bFea', 'bSpe', 'bAtk', 'bArm', 'bAmm', 'bMag', 'bCom', 'bCre']
        .filter((cid) => nodeMap.has(cid) && visible[cid] !== false);
      if (catIds.length > 0) {
        root.appendChild(makeDisclosure('dual-cats', 'Exclude Specific Elements', (inner) => {
          const grid = document.createElement('div');
          grid.className = 'ac-cat-grid';
          catIds.forEach((cid) => {
            const cel = nodeMap.get(cid);
            const b = document.createElement('button');
            b.type = 'button';
            b.className = 'btn small';
            b.disabled = enabled[cid] === false;
            b.textContent = normalizeDisplayText(appState.modalValues[cid] || cel.name || cid, true);
            b.addEventListener('click', () => submitInteraction({ event: cid, values: appState.modalValues }));
            grid.appendChild(b);
          });
          inner.appendChild(grid);
        }, false));
      }

      // Auto-excluded elements disclosure
      if (nodeMap.has('ExTx') && visible.ExTx !== false) {
        const exVal = normalizeDisplayText(String(appState.modalValues.ExTx || ''), true).trim();
        if (exVal) {
          root.appendChild(makeDisclosure('dual-auto-excl', 'Automatically Excluded Elements', (inner) => {
            ['ExH0', 'ExH1'].forEach((hid) => {
              const hel = nodeMap.get(hid);
              if (!hel || visible[hid] === false) return;
              const htxt = normalizeDisplayText(appState.modalValues[hid] || hel.name || '', true).trim();
              if (htxt) {
                const p = document.createElement('div');
                p.className = 'ac-static';
                p.textContent = htxt;
                inner.appendChild(p);
              }
            });
            const pre = document.createElement('pre');
            pre.className = 'ac-auto-excl-pre';
            pre.textContent = exVal;
            inner.appendChild(pre);
          }, false));
        }
      }

      // Collapsible Instructions
      const noteTexts = ['tx00', 'txt0', 'txt1', 'tx02']
        .filter((tid) => nodeMap.has(tid) && visible[tid] !== false)
        .map((tid) => normalizeDisplayText(appState.modalValues[tid] || nodeMap.get(tid)?.name || '', true).trim())
        .filter(Boolean);
      if (noteTexts.length > 0) {
        root.appendChild(makeDisclosure('dual-notes', 'Notes & Instructions', (inner) => {
          noteTexts.forEach((t) => {
            const p = document.createElement('div');
            p.className = 'ac-static';
            p.textContent = t;
            inner.appendChild(p);
          });
        }, false));
      }

      return root;
    }

    function hasNestedCluster(node) {
      if (!node || typeof node !== 'object') return false;
      if (node.type === 'cluster') return true;
      return Array.isArray(node.elements) && node.elements.some(hasNestedCluster);
    }

    function isHelpOnlyCluster(node) {
      if (!node || node.type !== 'cluster' || !Array.isArray(node.elements)) return false;
      const title = normalizeDisplayText(node.name || '', true).trim();
      if (/^remarks$/i.test(title)) return true;
      let totalChars = 0;
      function onlyProse(el) {
        if (!el || typeof el !== 'object') return true;
        if (Array.isArray(el.elements)) return el.elements.every(onlyProse);
        if (el.type === 'static_text' || el.type === 'gap') {
          totalChars += String(el.name || '').length;
          return true;
        }
        return false;
      }
      return onlyProse(node) && totalChars > 180;
    }

    function renderNode(el, parentDisabled = false, parentAlign = null) {
      if (!el) return null;
      const id = el.item_id || '';
      const kind = el.type || 'view';
      if (visible[id] === false || (typeof el.height === 'number' && el.height < 0)) {
        const isSingleRowLeaf =
          !Array.isArray(el.elements) &&
          typeof el.height === 'number' &&
          el.height >= 18 &&
          el.height <= 80 &&
          (kind === 'static_text' ||
            kind === 'popup' ||
            kind === 'button' ||
            kind === 'check_box' ||
            kind === 'radio' ||
            (kind === 'edit_text' && !el.multiline && !(Number(el.char_height) > 1)));
        if (visible[id] === false && isSingleRowLeaf) {
          const slot = document.createElement('div');
          slot.className = 'ac-hidden-slot';
          return slot;
        }
        return null;
      }
      const disabled = parentDisabled || enabled[id] === false;

      if (kind === 'ok' || kind === 'ok_cancel' || kind === 'ok_cancel_other') {
        return null;
      }

      if (Array.isArray(el.elements)) {
        const isRow = el.align_children === 'align_row' || el.align_children === 'align_distribute';
        const childAlign =
          el.align_children === 'align_center' || el.align_children === 'align_right'
            ? el.align_children
            : null;
        const isMultiColumnTable =
          isRow &&
          el.elements.length >= 2 &&
          !el.elements.some(hasNestedCluster) &&
          el.elements.filter((c) => c && Array.isArray(c.elements)).length >= 2;
        const layoutClass = isMultiColumnTable ? 'ac-row-scroll' : isRow ? 'ac-row' : 'ac-col';

        if (kind === 'cluster') {
          const titleText = normalizeDisplayText(el.name || '', true).trim();
          if (titleText && isHelpOnlyCluster(el)) {
            return makeDisclosure(`cl-${id || titleText}`, titleText, (inner) => {
              const bodyWrap = document.createElement('div');
              bodyWrap.className = layoutClass;
              el.elements.forEach((c) => {
                const child = renderNode(c, disabled, isRow ? null : childAlign);
                if (child) bodyWrap.appendChild(child);
              });
              inner.appendChild(bodyWrap);
            }, false);
          }
          const box = document.createElement('div');
          box.className = 'ac-cluster';
          if (titleText) {
            const title = document.createElement('div');
            title.className = 'ac-cluster-title';
            title.textContent = titleText;
            box.appendChild(title);
          }
          const inner = document.createElement('div');
          inner.className = layoutClass;
          el.elements.forEach((c) => {
            const child = renderNode(c, disabled, isRow ? null : childAlign);
            if (child) inner.appendChild(child);
          });
          box.appendChild(inner);
          return box;
        }
        const wrap = document.createElement('div');
        wrap.className = layoutClass;
        el.elements.forEach((c) => {
          const child = renderNode(c, disabled, isRow ? null : childAlign);
          if (child) wrap.appendChild(child);
        });
        return wrap;
      }

      const rawVal = Object.prototype.hasOwnProperty.call(appState.modalValues, id) ? appState.modalValues[id] : undefined;
      const effAlign = el.alignment || parentAlign;
      const alignClass =
        effAlign === 'align_center'
          ? ' ac-align-center'
          : effAlign === 'align_right'
            ? ' ac-align-right'
            : '';
      const slotClass =
        kind === 'static_text' && typeof el.height === 'number' && el.height >= 18 && el.height <= 80
          ? el.wrap_name && el.height >= 28
            ? ' ac-hdr-slot'
            : ' ac-row-slot'
          : '';
      const headingClass = el.font === 'heading' ? ' ac-heading' : '';
      const labelTextClass = `ac-static${headingClass}${el.bold ? ' ac-bold' : ''}${red[id] ? ' ac-red' : ''}`;
      const textClass = `${labelTextClass}${alignClass}${slotClass}`;

      if (kind === 'static_text') {
        const div = document.createElement('div');
        div.className = textClass;
        const txt = (typeof rawVal === 'string' && rawVal.length > 0) ? rawVal : (el.name || '');
        div.textContent = normalizeDisplayText(txt, true);
        if (el.wrap_name) {
          if (typeof el.char_width === 'number' && el.char_width > 0) {
            div.style.maxWidth = `${Math.max(56, Math.round(el.char_width * 8.5))}px`;
          } else if (typeof el.width === 'number' && el.width > 0) {
            div.style.maxWidth = `${Math.max(120, Math.min(640, Math.round(el.width)))}px`;
          }
        }
        return div;
      }
      if (kind === 'link_text') {
        const b = document.createElement('button');
        b.type = 'button';
        b.className = `ac-link${el.bold ? ' ac-bold' : ''}${red[id] ? ' ac-red' : ''}`;
        b.disabled = disabled;
        const txt = (typeof rawVal === 'string' && rawVal.length > 0) ? rawVal : (el.name || '');
        b.textContent = normalizeDisplayText(txt, true);
        b.addEventListener('click', () => submitInteraction({ event: id, values: appState.modalValues }));
        return b;
      }
      if (kind === 'button') {
        const b = document.createElement('button');
        b.type = 'button';
        b.className = 'btn small';
        b.disabled = disabled;
        const txt = (typeof rawVal === 'string' && rawVal.length > 0) ? rawVal : (el.name || id);
        b.textContent = normalizeDisplayText(txt, true);
        b.addEventListener('click', () => submitInteraction({ event: id, values: appState.modalValues }));
        return b;
      }
      if (kind === 'check_box') {
        const lbl = document.createElement('label');
        lbl.className = `ac-check ac-switch-row${alignClass}`;
        const span = document.createElement('span');
        span.className = labelTextClass;
        span.textContent = normalizeDisplayText(el.name || id, true);
        const inp = document.createElement('input');
        inp.type = 'checkbox';
        inp.className = 'ac-switch';
        inp.checked = !!rawVal;
        inp.disabled = disabled;
        inp.addEventListener('change', () => {
          appState.modalValues[id] = inp.checked;
          submitInteraction({ event: id, values: appState.modalValues });
        });
        lbl.appendChild(span);
        lbl.appendChild(inp);
        return lbl;
      }
      if (kind === 'radio') {
        const lbl = document.createElement('label');
        lbl.className = `ac-check${alignClass}`;
        const inp = document.createElement('input');
        inp.type = 'radio';
        inp.name = el.group_id || 'radio';
        inp.checked = !!rawVal;
        inp.disabled = disabled;
        inp.addEventListener('change', () => {
          appState.modalValues[id] = true;
          submitInteraction({ event: id, values: appState.modalValues });
        });
        lbl.appendChild(inp);
        const span = document.createElement('span');
        span.className = labelTextClass;
        span.textContent = normalizeDisplayText(el.name || id, true);
        lbl.appendChild(span);
        return lbl;
      }
      if (kind === 'edit_text' && el.PopupEdit && (isPlainObj(rawVal) || appState.modalPopupOptions[id])) {
        const opts = appState.modalPopupOptions[id] || (isPlainObj(rawVal) ? rawVal : {});
        const leaves = optionLeaves(opts);
        const selectedLeaf = leaves.find((l) => l.value > 0);
        const wrap = document.createElement('div');
        wrap.className = 'ac-col';
        const inp = document.createElement('input');
        inp.type = 'text';
        inp.value = typeof rawVal === 'string' ? rawVal : (selectedLeaf ? selectedLeaf.path[selectedLeaf.path.length - 1] : '');
        inp.disabled = disabled || !!el.readonly;
        inp.addEventListener('change', () => {
          appState.modalValues[id] = inp.value;
          submitInteraction({ event: id, values: appState.modalValues });
        });
        wrap.appendChild(inp);
        if (leaves.length > 0) {
          const sel = document.createElement('select');
          sel.disabled = disabled;
          sel.innerHTML = '<option value="">Select preset…</option>';
          leaves.forEach((l, idx) => {
            const opt = document.createElement('option');
            opt.value = String(idx);
            opt.textContent = normalizeDisplayText(l.path.join(' › '));
            if (l.value > 0) opt.selected = true;
            sel.appendChild(opt);
          });
          sel.addEventListener('change', () => {
            const chosen = leaves[Number(sel.value)];
            if (!chosen) return;
            const copy = JSON.parse(JSON.stringify(opts));
            selectOption(copy, chosen.path, false);
            appState.modalPopupOptions[id] = copy;
            appState.modalValues[id] = copy;
            submitInteraction({ event: id, values: appState.modalValues });
          });
          wrap.appendChild(sel);
        }
        return wrap;
      }
      if ((kind === 'popup' || kind === 'list_box' || kind === 'hier_list_box' || kind === 'edit_text') && isPlainObj(rawVal)) {
        const leaves = optionLeaves(rawVal);
        if (kind === 'list_box' || kind === 'hier_list_box') {
          const outer = document.createElement('div');
          outer.className = 'ac-listbox-wrap';
          const box = document.createElement('div');
          box.className = 'ac-listbox';
          let query = '';
          function fillBox() {
            box.innerHTML = '';
            const q = query.trim().toLowerCase();
            let count = 0;
            leaves.forEach((l) => {
              const txt = normalizeDisplayText(l.path.join(' › '));
              if (q && !txt.toLowerCase().includes(q)) return;
              count += 1;
              const item = document.createElement('button');
              item.type = 'button';
              item.className = `ac-list-opt${l.value > 0 ? ' selected' : ''}`;
              item.disabled = disabled;
              item.textContent = txt;
              item.addEventListener('click', (ev) => {
                const copy = JSON.parse(JSON.stringify(appState.modalValues[id]));
                selectOption(copy, l.path, ev.ctrlKey || ev.metaKey);
                appState.modalValues[id] = copy;
                submitInteraction({ event: id, values: appState.modalValues });
              });
              box.appendChild(item);
            });
            if (count === 0) {
              const empty = document.createElement('div');
              empty.className = 'ac-empty-list muted';
              empty.textContent = 'No matching items.';
              box.appendChild(empty);
            }
          }
          if (leaves.length >= 10) {
            const filterInp = document.createElement('input');
            filterInp.type = 'search';
            filterInp.className = 'ac-search-input';
            filterInp.placeholder = `Filter (${leaves.length})…`;
            filterInp.setAttribute('aria-label', 'Filter options');
            filterInp.addEventListener('input', () => {
              query = filterInp.value;
              fillBox();
            });
            outer.appendChild(filterInp);
          }
          fillBox();
          outer.appendChild(box);
          return outer;
        }
        const sel = document.createElement('select');
        sel.className = 'ac-popup';
        sel.disabled = disabled;
        leaves.forEach((l, idx) => {
          const opt = document.createElement('option');
          opt.value = String(idx);
          opt.textContent = normalizeDisplayText(l.path.join(' › '));
          if (l.value > 0) opt.selected = true;
          sel.appendChild(opt);
        });
        sel.addEventListener('change', () => {
          const chosen = leaves[Number(sel.value)];
          if (!chosen) return;
          const copy = JSON.parse(JSON.stringify(appState.modalValues[id]));
          selectOption(copy, chosen.path, false);
          appState.modalValues[id] = copy;
          submitInteraction({ event: id, values: appState.modalValues });
        });
        return sel;
      }
      if (kind === 'edit_text') {
        const isMulti = !!el.multiline || (el.char_height && el.char_height > 1);
        if (!isMulti) return buildSpinInput(id, el, disabled);
        const wrap = document.createElement('div');
        wrap.className = 'ac-col';
        const inp = document.createElement('textarea');
        inp.value = rawVal === undefined || rawVal === null ? '' : String(rawVal);
        inp.disabled = disabled;
        inp.readOnly = !!el.readonly;
        inp.addEventListener('input', () => {
          appState.modalValues[id] = inp.value;
        });
        inp.addEventListener('change', () => {
          appState.modalValues[id] = inp.value;
          if (appState.suppressNextBlurSubmit) {
            appState.suppressNextBlurSubmit = false;
            return;
          }
          submitInteraction({ event: id, values: appState.modalValues });
        });
        wrap.appendChild(inp);
        return wrap;
      }
      if (kind === 'image' && rawVal && rawVal.argb && rawVal.width && rawVal.height) {
        const c = document.createElement('canvas');
        c.width = rawVal.width;
        c.height = rawVal.height;
        const ctx = c.getContext('2d');
        const img = ctx.createImageData(rawVal.width, rawVal.height);
        const hex = rawVal.argb;
        for (let i = 0, p = 0; i + 8 <= hex.length && p < img.data.length; i += 8, p += 4) {
          const v = parseInt(hex.slice(i, i + 8), 16);
          img.data[p] = (v >> 16) & 255;
          img.data[p + 1] = (v >> 8) & 255;
          img.data[p + 2] = v & 255;
          img.data[p + 3] = (v >>> 24) & 255;
        }
        ctx.putImageData(img, 0, 0);
        return c;
      }
      if (kind === 'gap') {
        const g = document.createElement('div');
        g.className = 'ac-gap';
        return g;
      }
      return null;
    }

    const isAbilityScores = nodeMap.has('olSt') && nodeMap.has('00St') && nodeMap.has('toSt');
    const isDualList =
      nodeMap.has('ExcL') &&
      nodeMap.has('IncL') &&
      isPlainObj(appState.modalValues.ExcL) &&
      isPlainObj(appState.modalValues.IncL);

    const rendered = isAbilityScores
      ? renderAbilityScoresDialog()
      : isDualList
        ? renderDualListDialog()
        : renderNode(desc);
    if (rendered) body.appendChild(rendered);

    // Pin hoisted Acrobat primary actions (Apply / OK / Cancel) to the sheet footer;
    // fall back to a single Close / Cancel action only when the dialog had none.
    if (hoistedActions.length > 0) {
      hoistedActions.forEach(({ el, disabled }) => {
        const kind = el.type || 'ok';
        if (kind !== 'ok') {
          const cancelBtn = document.createElement('button');
          cancelBtn.type = 'button';
          cancelBtn.className = 'btn';
          cancelBtn.textContent = normalizeDisplayText(el.cancel_name || 'Cancel', true);
          cancelBtn.addEventListener('pointerdown', () => { appState.suppressNextBlurSubmit = true; });
          cancelBtn.addEventListener('click', () => submitInteraction({ result: 'cancel', values: appState.modalValues }));
          footer.appendChild(cancelBtn);
        }
        if (kind === 'ok_cancel_other') {
          const otherBtn = document.createElement('button');
          otherBtn.type = 'button';
          otherBtn.className = 'btn';
          otherBtn.disabled = disabled;
          otherBtn.textContent = normalizeDisplayText(el.other_name || 'Other', true);
          otherBtn.addEventListener('pointerdown', () => { appState.suppressNextBlurSubmit = true; });
          otherBtn.addEventListener('click', () => submitInteraction({ result: 'other', values: appState.modalValues }));
          footer.appendChild(otherBtn);
        }
        const okBtn = document.createElement('button');
        okBtn.type = 'button';
        okBtn.className = 'btn primary';
        okBtn.disabled = disabled;
        okBtn.textContent = normalizeDisplayText(el.ok_name || 'OK', true);
        okBtn.addEventListener('pointerdown', () => { appState.suppressNextBlurSubmit = true; });
        okBtn.addEventListener('click', () => submitInteraction({ result: 'ok', values: appState.modalValues }));
        footer.appendChild(okBtn);
      });
    } else {
      const cancelBtn = document.createElement('button');
      cancelBtn.type = 'button';
      cancelBtn.className = 'btn';
      cancelBtn.textContent = 'Close / Cancel';
      cancelBtn.addEventListener('pointerdown', () => { appState.suppressNextBlurSubmit = true; });
      cancelBtn.addEventListener('click', () => submitInteraction({ result: 'cancel', values: appState.modalValues }));
      footer.appendChild(cancelBtn);
    }

    suspendNewCharModalForAcrobat();
    $('acrobat-modal').classList.remove('hidden');
    if (isSameDialog && typeof body.scrollTop === 'number') {
      body.scrollTop = appState.dialogUi.scrollTop || 0;
    }
    return true;
  }

  function closeAcrobatModal(
    clearedId = null,
    clearedServerInstanceId = null,
    { suppressSessionRefresh = false } = {}
  ) {
    let clearedKey = null;
    let hadMatchingInFlight = false;
    if (clearedId) {
      clearedKey = interactionKey({
        id: clearedId,
        serverInstanceId: clearedServerInstanceId,
      });
      retireInteraction(clearedId, clearedServerInstanceId);
      if (appState.activeInteraction && interactionKey(appState.activeInteraction) !== clearedKey) {
        return;
      }
      if (appState.inFlightInteractionKey === clearedKey) {
        appState.inFlightInteractionKey = null;
        hadMatchingInFlight = true;
      }
    } else if (appState.activeInteraction) {
      clearedKey = interactionKey(appState.activeInteraction);
      retireInteraction(
        appState.activeInteraction.id,
        appState.activeInteraction.serverInstanceId
      );
      if (appState.inFlightInteractionKey === clearedKey) {
        appState.inFlightInteractionKey = null;
        hadMatchingInFlight = true;
      }
    } else {
      appState.inFlightInteractionKey = null;
    }
    const preserveDialogUi = Boolean(
      hadMatchingInFlight || (clearedKey && inFlightSubmitKeys.has(clearedKey)),
    );
    if (preserveDialogUi) {
      const amBody = $('am-body');
      if (amBody && typeof amBody.scrollTop === 'number') {
        appState.dialogUi.scrollTop = amBody.scrollTop;
      }
    } else {
      resetDialogUi();
    }
    $('acrobat-modal').classList.add('hidden');
    appState.activeInteraction = null;
    appState.suppressNextBlurSubmit = false;
    if (pendingStartupCreate) {
      const matchesPending = !clearedKey || pendingStartupCreate.interactionKey === clearedKey;
      const pendingInFlight =
        hadMatchingInFlight ||
        hasInFlightSubmitFor(pendingStartupCreate) ||
        appState.inFlightInteractionKey === pendingStartupCreate.interactionKey;
      if (matchesPending && !pendingInFlight) {
        clearPendingStartupCreate();
        restoreSuspendedNewCharModal();
      }
    } else {
      restoreSuspendedNewCharModal();
    }
    if (!suppressSessionRefresh) {
      triggerPendingSessionRefresh();
    }
  }

  $('am-close').addEventListener('pointerdown', () => { appState.suppressNextBlurSubmit = true; });
  $('am-close').addEventListener('click', () => {
    const inter = appState.activeInteraction;
    if (!inter) return closeAcrobatModal();
    if (inter.kind === 'alert') {
      const nType = Number(inter.request?.nType || 0);
      const code = (nType === 1 || nType === 3) ? 2 : nType === 2 ? 4 : 1;
      submitInteraction({ button: code, checked: false });
    } else {
      submitInteraction({ result: 'cancel', values: appState.modalValues });
    }
  });

  async function submitInteraction(reply) {
    const inter = appState.activeInteraction;
    if (!inter) return { ok: false, interaction: null };
    const interId = inter.id;
    const interServerId = inter.serverInstanceId || appState.lastServerInstanceId || '';
    const interKey = interactionKey({ id: interId, serverInstanceId: interServerId });
    const interOpId =
      typeof inter.operationId === 'string' && inter.operationId ? inter.operationId : null;
    appState.suppressNextBlurSubmit = false;
    if (appState.inFlightInteractionKey === interKey || inFlightSubmitKeys.has(interKey)) {
      return { ok: false, interaction: null };
    }
    appState.inFlightInteractionKey = interKey;
    inFlightSubmitKeys.set(interKey, interOpId);
    let submitOutcome = { ok: false, interaction: null };
    let sawAmbiguousTransport = false;
    const wasUnopened = !appState.sheet || !appState.sheet.open;
    const prevSessionId = appState.sheet?.sessionId || null;
    const getOwnedStartupCreate = () =>
      pendingStartupCreate &&
      pendingStartupCreate.interactionKey === interKey &&
      pendingStartupCreate.modalInstance === activeNewCharModalInstance &&
      pendingStartupCreate.draftSeq === newCharDraftSeq
        ? pendingStartupCreate
        : null;
    try {
      const res = await api(`/api/session/interaction/${encodeURIComponent(interId)}`, {
        method: 'POST',
        json: reply,
      });
      if (appState.inFlightInteractionKey === interKey) {
        appState.inFlightInteractionKey = null;
      }
      const ownedStartupCreate = getOwnedStartupCreate();
      if (res.status === 'interaction_required' && res.interaction) {
        retireInteraction(interId, interServerId);
        const nextKey = interactionKey(res.interaction);
        openAcrobatInteraction(res.interaction, { allowAdoptNewInstance: false });
        inFlightSubmitKeys.delete(interKey);
        submitOutcome = { ok: true, interaction: res.interaction };
        if (ownedStartupCreate && pendingStartupCreate === ownedStartupCreate) {
          let curKey = nextKey;
          while (recentSubmitOutcomes.has(curKey)) {
            const settled = recentSubmitOutcomes.get(curKey);
            recentSubmitOutcomes.delete(curKey);
            if (settled.kind === 'chained') {
              curKey = settled.nextKey;
              continue;
            }
            clearPendingStartupCreate();
            if (settled.kind === 'create_ok') {
              closeNewCharModal(false, ownedStartupCreate.modalInstance);
              if (settled.state && matchesConfirmedSession(settled.state)) {
                navigateToPlayIfUnobstructed();
              }
            } else {
              if (settled.kind === 'error' && settled.message) {
                showBanner(settled.message, 'err');
              }
              if (!appState.activeInteraction) {
                restoreSuspendedNewCharModal();
              }
            }
            curKey = null;
            break;
          }
          if (curKey !== null) {
            const activeMatches =
              appState.activeInteraction &&
              interactionKey(appState.activeInteraction) === curKey;
            if (activeMatches || inFlightSubmitKeys.has(curKey)) {
              pendingStartupCreate.interactionKey = curKey;
            } else {
              clearPendingStartupCreate();
              if (!appState.activeInteraction) {
                restoreSuspendedNewCharModal();
              }
            }
          }
        } else if (pendingStartupCreate && pendingStartupCreate.interactionKey !== interKey) {
          recentSubmitOutcomes.set(interKey, { kind: 'chained', nextKey });
        }
      } else {
        inFlightSubmitKeys.delete(interKey);
        const isCreateResult = Boolean(res && res.sheet && typeof res.sheet.path === 'string');
        const switchedToNewSession = Boolean(
          res.state &&
          res.state.open &&
          (wasUnopened || (res.state.sessionId && res.state.sessionId !== prevSessionId))
        );
        const recordUnownedOutcome = Boolean(
          !(ownedStartupCreate && pendingStartupCreate === ownedStartupCreate) &&
          pendingStartupCreate &&
          pendingStartupCreate.interactionKey !== interKey
        );
        if (ownedStartupCreate && pendingStartupCreate === ownedStartupCreate) {
          clearPendingStartupCreate();
          if (isCreateResult) {
            closeNewCharModal(false, ownedStartupCreate.modalInstance);
          }
        }
        closeAcrobatModal(interId, interServerId, {
          suppressSessionRefresh: Boolean(res && res.state),
        });
        submitOutcome = { ok: true, interaction: null };
        const stateApplied = Boolean(res.state && applyHttpSessionState(res.state));
        if (recordUnownedOutcome && pendingStartupCreate && pendingStartupCreate.interactionKey !== interKey) {
          recentSubmitOutcomes.set(interKey, {
            kind: isCreateResult ? 'create_ok' : 'done',
            state: stateApplied && switchedToNewSession ? res.state : null,
          });
        }
        if (stateApplied && switchedToNewSession) {
          showBanner(`Loaded ${res.state.path}`, 'ok', 2500);
          navigateToPlayIfUnobstructed();
          refreshLibrary();
        } else if (isCreateResult) {
          // A create reply may have published a new sheet even if its state
          // snapshot was rejected as stale; refresh the Library without navigating.
          refreshLibrary();
        }
      }
    } catch (err) {
      inFlightSubmitKeys.delete(interKey);
      if (appState.inFlightInteractionKey === interKey) {
        appState.inFlightInteractionKey = null;
      }
      const ownedStartupCreate = getOwnedStartupCreate();
      const stillActive = Boolean(
        appState.activeInteraction && interactionKey(appState.activeInteraction) === interKey,
      );
      const isAmbiguousTransport =
        !err || !err.status || [401, 408, 502, 503, 504].includes(err.status);
      if (isAmbiguousTransport) {
        sawAmbiguousTransport = true;
        if (!stillActive && ownedStartupCreate && pendingStartupCreate === ownedStartupCreate) {
          clearPendingStartupCreate();
          if (!appState.activeInteraction) {
            restoreSuspendedNewCharModal();
          }
          // The server may have published the character before the HTTP reply was
          // lost; refresh the Library while keeping the draft editable.
          void refreshLibrary();
        } else if (!stillActive && pendingStartupCreate && pendingStartupCreate.interactionKey !== interKey) {
          recentSubmitOutcomes.set(interKey, { kind: 'done' });
        }
        if (err && err.message && err.message !== 'Authentication required' && err.status !== 401) {
          showBanner(err.message, 'err');
        }
        return { ok: false, interaction: null };
      }
      const isInteractionRejected = Boolean(
        err.status === 409 && err.data && err.data.code === 'interaction_rejected',
      );
      const hadPendingCreate = Boolean(
        ownedStartupCreate && pendingStartupCreate === ownedStartupCreate,
      );
      if (isInteractionRejected) {
        closeAcrobatModal(interId, interServerId, { suppressSessionRefresh: true });
        if (!appState.activeInteraction) {
          if (!triggerPendingSessionRefresh()) {
            refreshSession();
          }
        }
        if (stillActive) {
          showBanner(err.message, 'err');
        }
        return { ok: false, interaction: null };
      }
      if (hadPendingCreate) {
        clearPendingStartupCreate();
      } else if (pendingStartupCreate && pendingStartupCreate.interactionKey !== interKey) {
        recentSubmitOutcomes.set(interKey, {
          kind: 'error',
          message: err && err.message ? err.message : '',
        });
      }
      if (err.status === 409 || stillActive) {
        closeAcrobatModal(interId, interServerId, {
          suppressSessionRefresh: err.status === 409,
        });
        if (err.status === 409 && !appState.activeInteraction) {
          if (!triggerPendingSessionRefresh()) {
            refreshSession();
          }
        }
        showBanner(err.message, 'err');
      } else if (hadPendingCreate) {
        if (!appState.activeInteraction) {
          restoreSuspendedNewCharModal();
        }
        showBanner(err.message, 'err');
      }
    } finally {
      inFlightSubmitKeys.delete(interKey);
      if (
        interOpId &&
        pendingStartupCreate &&
        pendingStartupCreate.operationId === interOpId
      ) {
        const activeMatchesOp = Boolean(
          appState.activeInteraction &&
          appState.activeInteraction.operationId === pendingStartupCreate.operationId,
        );
        if (!activeMatchesOp && !hasInFlightSubmitFor(pendingStartupCreate)) {
          clearPendingStartupCreate();
          if (!appState.activeInteraction) {
            restoreSuspendedNewCharModal();
          }
          if (sawAmbiguousTransport) {
            void refreshLibrary();
          }
        }
      }
    }
    return submitOutcome;
  }

  // --- LIBRARY & GIT TAB ---
  function renderGit() {
    const g = appState.git;
    const badge = $('git-badge');
    const summary = $('git-summary');
    const conflictBox = $('git-conflict-box');
    const syncBtn = $('btn-git-sync');
    const pullBtn = $('btn-git-pull');
    const histCard = $('git-history-card');

    $('git-commit-msg').classList.toggle('hidden', !g?.enabled);
    syncBtn.classList.toggle('hidden', !g?.enabled);
    pullBtn.classList.toggle('hidden', !g?.enabled);
    if (!g || !g.enabled) {
      badge.textContent = 'Local Store';
      badge.className = 'status-badge';
      summary.textContent = 'Characters are saved on this server. Git sync is off.';
      syncBtn.disabled = true;
      pullBtn.disabled = true;
      conflictBox.classList.add('hidden');
      histCard.classList.add('hidden');
      return;
    }

    syncBtn.disabled = false;
    pullBtn.disabled = false;
    histCard.classList.remove('hidden');

    if (g.last_conflict_branch) {
      badge.textContent = 'Conflict Branch';
      badge.className = 'status-badge warn';
      conflictBox.textContent = `Diverged edits were preserved safely on remote branch "${g.last_conflict_branch}".`;
      conflictBox.classList.remove('hidden');
    } else if (g.dirty || g.ahead > 0) {
      badge.textContent = `${g.changed_files.length} Unsynced`;
      badge.className = 'status-badge warn';
      conflictBox.classList.add('hidden');
    } else {
      badge.textContent = 'Synced ✓';
      badge.className = 'status-badge ok';
      conflictBox.classList.add('hidden');
    }

    const parts = [
      `Branch: ${g.branch || 'main'}`,
      g.head_sha ? `HEAD: ${g.head_sha.slice(0, 7)}` : 'No commits yet',
      g.repo_url ? `Remote: ${g.repo_url}` : '',
      g.last_error ? `Note: ${g.last_error}` : '',
    ].filter(Boolean);
    summary.textContent = parts.join(' • ');
  }

  function isTemplateSheet(sh) {
    return Boolean(sh && (sh.is_template || String(sh.path || '').toLowerCase().startsWith('templates/')));
  }

  function preferredDefaultTemplate() {
    const tpls = appState.templates || [];
    if (!tpls.length) return null;
    return (
      tpls.find((t) => /2024/i.test(t.name || t.path)) ||
      tpls.find((t) => /v24/i.test(t.name || t.path)) ||
      tpls[0]
    );
  }

  function formatTemplateLabel(sh) {
    return String(sh.name || sh.path || '').replace(/\.pdf$/i, '');
  }

  let newCharModalOpener = null;
  let newCharModalOpenerTemplatePath = null;
  let newCharModalInstanceSeq = 0;
  let activeNewCharModalInstance = null;
  let suspendedNewCharModalInstance = null;
  // Single operation record binding a client-initiated startup-create flow to
  // its originating modal instance, draft revision, active interaction key, and
  // server-scoped operation identity.
  let pendingStartupCreate = null;
  const inFlightSubmitKeys = new Map();
  const recentSubmitOutcomes = new Map();
  function hasInFlightSubmitFor(pending) {
    if (!pending) return false;
    if (inFlightSubmitKeys.has(pending.interactionKey)) return true;
    if (pending.operationId) {
      for (const opId of inFlightSubmitKeys.values()) {
        if (opId === pending.operationId) return true;
      }
    }
    return false;
  }
  function clearPendingStartupCreate() {
    pendingStartupCreate = null;
    recentSubmitOutcomes.clear();
  }
  let newCharDraftSeq = 0;

  function suspendNewCharModalForAcrobat() {
    if (activeNewCharModalInstance === null) return;
    const modal = $('new-char-modal');
    if (!modal || modal.classList.contains('hidden')) return;
    suspendedNewCharModalInstance = activeNewCharModalInstance;
    modal.classList.add('hidden');
  }

  function restoreSuspendedNewCharModal() {
    if (suspendedNewCharModalInstance === null) return;
    if (appState.activeInteraction) return;
    if (suspendedNewCharModalInstance !== activeNewCharModalInstance) {
      suspendedNewCharModalInstance = null;
      return;
    }
    suspendedNewCharModalInstance = null;
    const modal = $('new-char-modal');
    if (modal) modal.classList.remove('hidden');
    if (!isAuthModalOpen()) {
      const nameInput = $('nc-name');
      if (nameInput && typeof nameInput.focus === 'function') nameInput.focus();
    }
  }

  function updateNewCharPreview() {
    const preview = $('nc-preview');
    const name = ($('nc-name').value || '').trim();
    const tplPath = $('nc-template').value || '';
    const tpl = (appState.templates || []).find((t) => t.path === tplPath);
    if (!tpl) {
      preview.textContent = 'Upload a blank MPMB PDF under Sheet Templates first.';
      return;
    }
    const dest = name
      ? (name.toLowerCase().endsWith('.pdf') ? name : `${name}.pdf`)
      : '<Character Name>.pdf';
    preview.textContent = `Creates ${dest} from ${tpl.name}`;
  }

  function openNewCharModal(preselectedTemplatePath = null) {
    const tpls = appState.templates || [];
    if (!tpls.length) {
      showBanner('No templates yet — upload a blank MPMB PDF under Sheet Templates first', 'warn', 5000);
      switchTab('library');
      $('template-upload').focus();
      return;
    }
    newCharModalInstanceSeq += 1;
    activeNewCharModalInstance = newCharModalInstanceSeq;
    suspendedNewCharModalInstance = null;
    clearPendingStartupCreate();
    newCharDraftSeq += 1;
    newCharModalOpener = document.activeElement || null;
    newCharModalOpenerTemplatePath =
      preselectedTemplatePath ||
      (newCharModalOpener && newCharModalOpener.dataset && newCharModalOpener.dataset.templatePath) ||
      null;
    const sel = $('nc-template');
    sel.innerHTML = '';
    tpls.forEach((tpl) => {
      const opt = document.createElement('option');
      opt.value = tpl.path;
      opt.textContent = formatTemplateLabel(tpl);
      sel.appendChild(opt);
    });
    const def = preselectedTemplatePath || preferredDefaultTemplate()?.path || tpls[0].path;
    sel.value = def;
    $('nc-name').value = '';
    updateNewCharPreview();
    $('new-char-modal').classList.remove('hidden');
    if (typeof $('nc-name').focus === 'function') $('nc-name').focus();
  }

  function closeNewCharModal(restoreFocus = false, expectedInstance = undefined) {
    if (expectedInstance !== undefined) {
      if (expectedInstance === null || activeNewCharModalInstance !== expectedInstance) {
        return;
      }
    }
    activeNewCharModalInstance = null;
    suspendedNewCharModalInstance = null;
    clearPendingStartupCreate();
    $('new-char-modal').classList.add('hidden');
    const opener = newCharModalOpener;
    const openerTemplatePath = newCharModalOpenerTemplatePath;
    newCharModalOpener = null;
    newCharModalOpenerTemplatePath = null;
    if (restoreFocus && !isAuthModalOpen()) {
      const openerConnected = opener && opener.isConnected !== false;
      if (openerConnected && typeof opener.focus === 'function') {
        opener.focus();
      } else {
        let fallback = null;
        if (openerTemplatePath) {
          const tplList = $('templates-list');
          const btns =
            tplList && typeof tplList.querySelectorAll === 'function'
              ? Array.from(tplList.querySelectorAll('button'))
              : [];
          fallback =
            btns.find((b) => b.dataset && b.dataset.templatePath === openerTemplatePath) || null;
        }
        if (!fallback) {
          fallback = $('btn-new-char') || $('btn-empty-new-char');
        }
        if (fallback && typeof fallback.focus === 'function') {
          fallback.focus();
        }
      }
    }
  }

  async function createCharacterFromTemplate(
    template,
    name,
    force = false,
    discard = null,
    modalInstance = activeNewCharModalInstance,
  ) {
    const trimmed = String(name || '').trim();
    if (!trimmed) {
      showBanner('Enter a character name first', 'warn', 3500);
      return;
    }
    if (!template) {
      showBanner('Select a sheet template first', 'warn', 3500);
      return;
    }
    const creatingMsg = `Creating ${trimmed}…`;
    const submittedDraftSeq = newCharDraftSeq;
    const submittedInputName = $('nc-name').value || '';
    const submittedInputTemplate = $('nc-template').value || '';
    const isSubmittedDraftUnchanged = () =>
      modalInstance !== null &&
      activeNewCharModalInstance === modalInstance &&
      newCharDraftSeq === submittedDraftSeq &&
      ($('nc-name').value || '') === submittedInputName &&
      ($('nc-template').value || '') === submittedInputTemplate;
    let bannerToken = 0;
    try {
      bannerToken = showBanner(creatingMsg, 'warn', 0);
      const body = { template, name: trimmed, open: true, force };
      if (discard) body.discard = discard;
      const res = await api('/api/sheets/new', { method: 'POST', json: body });
      const awaitingStartupPrompt = res && res.status === 'interaction_required';
      if (!awaitingStartupPrompt && isSubmittedDraftUnchanged()) {
        closeNewCharModal(false, modalInstance);
      }
      const applied = await handleActionResponse(res);
      if (
        awaitingStartupPrompt &&
        applied &&
        isSubmittedDraftUnchanged() &&
        res.interaction &&
        appState.activeInteraction &&
        interactionKey(appState.activeInteraction) === interactionKey(res.interaction)
      ) {
        clearPendingStartupCreate();
        pendingStartupCreate = {
          modalInstance,
          draftSeq: submittedDraftSeq,
          interactionKey: interactionKey(res.interaction),
          operationId:
            typeof res.interaction.operationId === 'string' && res.interaction.operationId
              ? res.interaction.operationId
              : null,
        };
      }
      const createdSessionRef = res && res.state && res.state.open
        ? {
            sheet: res.state.path || '',
            session: res.state.sessionId || '',
          }
        : null;
      await refreshLibrary();
      if (
        applied &&
        res.status !== 'interaction_required' &&
        createdSessionRef &&
        isCurrentSession(createdSessionRef) &&
        matchesConfirmedSession(res.state)
      ) {
        const createdPath = res.sheet?.path || trimmed;
        showBanner(`Created and opened ${createdPath}`, 'ok', 3000);
        // Do not switch tabs, reset the active PDF page, or steal focus behind an
        // edited/newer New Character form, field editor, or active Acrobat prompt.
        navigateToPlayIfUnobstructed();
      } else {
        clearBannerIfOwner(bannerToken, creatingMsg);
      }
    } catch (err) {
      if (err.status === 409 && err.data && err.data.status === 'interaction_required' && err.data.interaction) {
        const unverifiedInstance = isUnverifiedServerInstanceInteraction(err.data.interaction);
        const opened = openAcrobatInteraction(err.data.interaction, { allowAdoptNewInstance: false });
        if (opened) {
          // Leave the rejected New Character draft suspended (hidden by openAcrobatInteraction)
          // so closeAcrobatModal() restores the draft and focus once the blocking prompt clears.
          showBanner('Finish or cancel the active dialog before creating a new character', 'warn', 5000);
        } else if (unverifiedInstance) {
          showBanner('Checking server session for an active dialog…', 'warn', 5000);
        } else {
          showBanner('The blocking dialog has already closed — you can retry creating this character', 'warn', 5000);
        }
        return;
      }
      const target = err.data && err.data.discardTarget;
      if (err.status === 409 && !force && target) {
        const originatingDraftCurrent = () =>
          modalInstance === null
            ? activeNewCharModalInstance === null
            : isSubmittedDraftUnchanged();
        if (!originatingDraftCurrent()) {
          showBanner(`Creation request for ${trimmed} is out of date`, 'warn', 5000);
          return;
        }
        if (
          confirm(`${err.message}\n\nDiscard unsaved edits on ${target.sheet} (rev ${target.revision}) and create ${trimmed}?`)
        ) {
          if (!originatingDraftCurrent()) {
            showBanner(`Creation request for ${trimmed} is out of date`, 'warn', 5000);
            return;
          }
          return createCharacterFromTemplate(template, trimmed, true, target, modalInstance);
        }
      }
      if (err.status === 409 && force) {
        refreshSession();
      }
      showBanner(err.message, 'err', 6000);
    }
  }

  $('nc-close').addEventListener('click', () => closeNewCharModal(true));
  $('nc-cancel').addEventListener('click', () => closeNewCharModal(true));
  $('new-char-modal').addEventListener('keydown', (ev) => {
    if (isAuthModalOpen()) return;
    if (ev.key === 'Escape') {
      ev.preventDefault();
      closeNewCharModal(true);
      return;
    }
    if (ev.key === 'Tab') {
      const focusables = ['nc-close', 'nc-name', 'nc-template', 'nc-cancel', 'nc-create']
        .map((id) => $(id))
        .filter((el) => el && !el.disabled && typeof el.focus === 'function');
      if (!focusables.length) return;
      const idx = focusables.indexOf(document.activeElement);
      if (ev.shiftKey) {
        if (idx <= 0) {
          ev.preventDefault();
          focusables[focusables.length - 1].focus();
        }
      } else if (idx === -1 || idx === focusables.length - 1) {
        ev.preventDefault();
        focusables[0].focus();
      }
    }
  });
  $('nc-name').addEventListener('input', () => {
    newCharDraftSeq += 1;
    updateNewCharPreview();
  });
  $('nc-template').addEventListener('change', () => {
    newCharDraftSeq += 1;
    updateNewCharPreview();
  });
  $('nc-name').addEventListener('keydown', (ev) => {
    if (ev.key === 'Enter') {
      ev.preventDefault();
      createCharacterFromTemplate($('nc-template').value, $('nc-name').value);
    }
  });
  $('nc-create').addEventListener('click', () => {
    createCharacterFromTemplate($('nc-template').value, $('nc-name').value);
  });

  function buildCharacterRow(sh, activePath) {
    const row = document.createElement('div');
    row.className = 'row-card';
    const title = sh.character_name ? `${sh.character_name} (${sh.name})` : sh.name;
    const meta = [
      sh.class_and_levels || (sh.level ? `Lv ${sh.level}` : ''),
      `${(sh.size_bytes / (1024 * 1024)).toFixed(2)} MB`,
      sh.path !== sh.name ? sh.path : '',
    ].filter(Boolean).join(' • ');
    row.innerHTML = `
      <div class="row-main">
        <div class="row-title">${esc(title)}</div>
        <div class="row-sub">${esc(meta)}</div>
      </div>
    `;
    const actions = document.createElement('div');
    actions.className = 'seg-group';
    const dl = document.createElement('a');
    const tokenQs = appState.token ? `?token=${encodeURIComponent(appState.token)}` : '';
    dl.href = `/api/sheets/${encodeURIComponent(sh.path)}/download${tokenQs}`;
    dl.className = 'btn small';
    dl.textContent = '↓';
    dl.title = `Download ${sh.name}`;
    const openBtn = document.createElement('button');
    openBtn.type = 'button';
    openBtn.className = activePath === sh.path ? 'btn small accent' : 'btn small primary';
    openBtn.textContent = activePath === sh.path ? 'Open ✓' : 'Open';
    openBtn.addEventListener('click', () => openSheet(sh.path));
    actions.appendChild(dl);
    actions.appendChild(openBtn);
    row.appendChild(actions);
    return row;
  }

  function renderSheets() {
    const list = $('sheets-list');
    const tplList = $('templates-list');
    const emptyChars = $('empty-chars-list');
    list.innerHTML = '';
    tplList.innerHTML = '';
    emptyChars.innerHTML = '';

    const activePath = appState.sheet?.path;
    const chars = appState.characters || [];
    const tpls = appState.templates || [];

    if (!chars.length) {
      list.innerHTML = tpls.length
        ? '<div class="muted small-text">No characters yet. Tap "+ New Character" to start from a blank MPMB template.</div>'
        : '<div class="muted small-text">No characters yet. Upload a blank template below or upload a PDF.</div>';
      emptyChars.textContent = 'Your uploaded and created characters will appear here.';
    } else {
      chars.forEach((sh) => {
        list.appendChild(buildCharacterRow(sh, activePath));
        emptyChars.appendChild(buildCharacterRow(sh, activePath));
      });
      emptyChars.classList.remove('hidden');
    }

    if (!tpls.length) {
      tplList.innerHTML = '<div class="muted small-text">No sheet templates yet. Tap "Upload Template" to add a blank MPMB PDF.</div>';
    } else {
      tpls.forEach((tpl) => {
        const row = document.createElement('div');
        row.className = 'row-card';
        const meta = [
          `${(tpl.size_bytes / (1024 * 1024)).toFixed(2)} MB`,
          tpl.path,
        ].join(' • ');
        row.innerHTML = `
          <div class="row-main">
            <div class="row-title">${esc(formatTemplateLabel(tpl))}</div>
            <div class="row-sub">${esc(meta)}</div>
          </div>
        `;
        const actions = document.createElement('div');
        actions.className = 'seg-group';
        const dl = document.createElement('a');
        const tokenQs = appState.token ? `?token=${encodeURIComponent(appState.token)}` : '';
        dl.href = `/api/sheets/${encodeURIComponent(tpl.path)}/download${tokenQs}`;
        dl.className = 'btn small';
        dl.textContent = '↓';
        dl.title = `Download ${tpl.name}`;
        const useBtn = document.createElement('button');
        useBtn.type = 'button';
        useBtn.className = 'btn small primary';
        useBtn.textContent = '+ New';
        useBtn.dataset.templatePath = tpl.path;
        useBtn.addEventListener('click', () => openNewCharModal(tpl.path));
        actions.appendChild(dl);
        actions.appendChild(useBtn);
        row.appendChild(actions);
        tplList.appendChild(row);
      });
    }
  }

  function renderHistory(commits) {
    const box = $('git-history-list');
    box.innerHTML = '';
    if (!commits.length) {
      box.innerHTML = '<div class="muted small-text">No commits yet.</div>';
      return;
    }
    commits.forEach((c) => {
      const row = document.createElement('div');
      row.className = 'row-card';
      row.innerHTML = `
        <div class="row-main">
          <div class="row-title">${esc(c.subject)}</div>
          <div class="row-sub">${esc(c.short_sha)} • ${esc(c.author)} • ${esc(c.date)}</div>
        </div>
      `;
      box.appendChild(row);
    });
  }

  async function openSheet(path, force = false, discard = null) {
    const loadingMsg = `Loading ${path}…`;
    let bannerToken = 0;
    try {
      bannerToken = showBanner(loadingMsg, 'warn', 0);
      const body = { path, force };
      if (discard) body.discard = discard;
      const res = await api('/api/session/open', { method: 'POST', json: body });
      const applied = await handleActionResponse(res);
      if (applied && res.status !== 'interaction_required') {
        showBanner(`Loaded ${path}`, 'ok', 2500);
        navigateToPlayIfUnobstructed({ focusClasses: false });
      } else {
        clearBannerIfOwner(bannerToken, loadingMsg);
      }
    } catch (err) {
      if (err.status === 409 && err.data && err.data.status === 'interaction_required' && err.data.interaction) {
        const unverifiedInstance = isUnverifiedServerInstanceInteraction(err.data.interaction);
        const opened = openAcrobatInteraction(err.data.interaction, { allowAdoptNewInstance: false });
        showBanner(
          opened
            ? 'Finish or cancel the active dialog before switching sheets'
            : unverifiedInstance
              ? 'Checking server session for an active dialog…'
              : 'The blocking dialog has already closed — you can retry opening this sheet',
          'warn',
          5000,
        );
        return;
      }
      const target = err.data && err.data.discardTarget;
      if (
        err.status === 409 &&
        !force &&
        target &&
        confirm(`${err.message}\n\nDiscard unsaved edits on ${target.sheet} (rev ${target.revision}) and open ${path}?`)
      ) {
        return openSheet(path, true, target);
      }
      if (err.status === 409 && force) {
        refreshSession();
      }
      showBanner(err.message, 'err');
    }
  }

  async function doSaveNow(force = false) {
    if (force && !confirm('Overwrite the externally modified PDF on disk with your current in-memory session?')) {
      return;
    }
    try {
      const res = await api('/api/session/save', {
        method: 'POST',
        json: Object.assign({ force }, targetPayload(null)),
      });
      if (res.state) applyHttpSessionState(res.state);
      showBanner(res.message || 'Saved PDF to disk', 'ok', 3000);
      await refreshLibrary();
    } catch (err) {
      if (err.data && err.data.state) applyHttpSessionState(err.data.state);
      showBanner(err.message, 'err');
    }
  }

  async function doGitSync(message) {
    try {
      showBanner('Syncing with GitHub…', 'warn', 0);
      const res = await api('/api/git/sync', { method: 'POST', json: { message } });
      $('git-commit-msg').value = '';
      if (res.git) appState.git = res.git;
      if (res.state) applyHttpSessionState(res.state);
      const kind = res.sync?.status === 'conflict_branch' ? 'warn' : 'ok';
      showBanner(res.sync?.message || 'Synced', kind, 6000);
      await refreshLibrary();
    } catch (err) {
      showBanner(err.message, 'err', 7000);
    }
  }

  async function doGitPull(force = false, discard = null) {
    try {
      showBanner('Pulling latest from GitHub…', 'warn', 0);
      const body = { force };
      if (discard) body.discard = discard;
      const res = await api('/api/git/pull', { method: 'POST', json: body });
      if (res.state) applyHttpSessionState(res.state);
      showBanner(res.pull?.message || 'Pull complete', res.pull?.dirty ? 'warn' : 'ok', 5000);
      await refreshLibrary();
    } catch (err) {
      if (err.data && err.data.state) applyHttpSessionState(err.data.state);
      const target = err.data && err.data.discardTarget;
      if (
        err.status === 409 &&
        !force &&
        target &&
        confirm(`${err.message}\n\nDiscard unsaved edits on ${target.sheet} (rev ${target.revision}) and pull latest?`)
      ) {
        return doGitPull(true, target);
      }
      if (err.status === 409 && force) {
        refreshSession();
      }
      showBanner(err.message, 'err', 7000);
    }
  }

  $('btn-git-sync').addEventListener('click', () => doGitSync($('git-commit-msg').value.trim()));
  $('btn-git-pull').addEventListener('click', () => doGitPull(false));
  $('btn-save-now').addEventListener('click', () => doSaveNow(false));
  $('btn-force-save').addEventListener('click', () => doSaveNow(true));

  async function handlePdfUpload(file, targetName, label) {
    try {
      showBanner(`Uploading ${label}…`, 'warn', 0);
      const buf = await file.arrayBuffer();
      try {
        await api(`/api/sheets/upload?name=${encodeURIComponent(targetName)}&overwrite=false`, {
          method: 'POST',
          headers: { 'Content-Type': 'application/pdf' },
          body: buf,
        });
      } catch (err) {
        const isAlreadyExists =
          err.status === 409 &&
          (err.data?.code === 'already_exists' ||
            (!err.data?.code && /already exists/i.test(err.message || '')));
        if (isAlreadyExists && confirm(`"${targetName}" already exists. Overwrite it?`)) {
          await api(`/api/sheets/upload?name=${encodeURIComponent(targetName)}&overwrite=true`, {
            method: 'POST',
            headers: { 'Content-Type': 'application/pdf' },
            body: buf,
          });
        } else {
          throw err;
        }
      }
      showBanner(`Uploaded ${label}`, 'ok', 3000);
      await refreshLibrary();
    } catch (err) {
      showBanner(err.message, 'err');
    }
  }

  $('file-upload').addEventListener('change', async (ev) => {
    const file = ev.target.files?.[0];
    ev.target.value = '';
    if (!file) return;
    await handlePdfUpload(file, file.name, file.name);
  });

  $('template-upload').addEventListener('change', async (ev) => {
    const file = ev.target.files?.[0];
    ev.target.value = '';
    if (!file) return;
    await handlePdfUpload(file, `templates/${file.name}`, `template ${file.name}`);
  });

  function isPlainObj(v) {
    return v !== null && typeof v === 'object' && !Array.isArray(v) && v.argb === undefined;
  }

  function esc(s) {
    return String(s ?? '').replace(/[&<>"']/g, (c) => ({
      '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'
    }[c]));
  }

  window.CombatDashboard?.init({
    adjustField: (payload) => {
      const target = currentSessionRef();
      if (!target) return;
      enqueueStep(target, (ref) => adjustField(payload, ref));
    },
    activateField: (field, widgetIndex = 0) => {
      const target = currentSessionRef();
      if (!target) return;
      enqueueStep(target, (ref) => activateField(field, widgetIndex, false, false, ref));
    },
    runCommand: (action) => {
      const target = currentSessionRef();
      if (!target) return;
      enqueueStep(target, (ref) => runCommand(action, ref));
    },
    showBanner: (msg, kind) => showBanner(msg, kind),
    isActiveTab: () => $('tab-combat')?.classList.contains('active') === true,
    openLibrary,
  });

  // Boot
  updateConnDot();
  connectWs();
  refreshAll();
})();
