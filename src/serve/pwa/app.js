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
  };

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
    if (pageLabel) pageLabel.textContent = 'Page 1 / 1';
    const prevBtn = $('btn-prev-page');
    if (prevBtn) prevBtn.disabled = true;
    const nextBtn = $('btn-next-page');
    if (nextBtn) nextBtn.disabled = true;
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

    const v = s.vitals || {};
    $('v-ac').textContent = v.ac || '—';
    $('v-init').textContent = v.init || '—';
    $('v-speed').textContent = v.speed || '—';
    $('v-prof').textContent = v.proficiency || '—';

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

    // Abilities
    const abGrid = $('abilities-grid');
    abGrid.innerHTML = '';
    (s.abilities || []).forEach((ab) => {
      const div = document.createElement('button');
      div.type = 'button';
      div.className = 'ability-card';
      div.innerHTML = `
        <div class="vital-label">${esc(ab.label)}</div>
        <div class="ability-mod">${esc(ab.modifier || '—')}</div>
        <div class="ability-score">${esc(ab.score || '—')}</div>
        <div class="ability-save">Save ${ab.saveProf ? '● ' : ''}${esc(ab.saveMod || '—')}</div>
      `;
      div.addEventListener('click', () => openFieldEditorByName(ab.scoreField));
      abGrid.appendChild(div);
    });

    // Attacks
    const atkList = $('attacks-list');
    atkList.innerHTML = '';
    const attacks = s.attacks || [];
    $('attacks-card').classList.toggle('hidden', attacks.length === 0);
    attacks.forEach((a) => {
      const row = document.createElement('div');
      row.className = 'row-card';
      row.innerHTML = `
        <div class="row-main">
          <div class="row-title">${esc(a.name)}</div>
          <div class="row-sub">${esc([a.damage, a.damageType, a.range, a.description].filter(Boolean).join(' • '))}</div>
        </div>
        <span class="status-badge ok">${esc(a.toHit || '—')}</span>
      `;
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
    resources.forEach((r) => {
      const row = document.createElement('div');
      row.className = 'row-card';
      const usedNum = parseInt(r.used || '0', 10) || 0;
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

    // Skills
    const skList = $('skills-list');
    skList.innerHTML = '';
    (s.skills || []).forEach((sk) => {
      const item = document.createElement('div');
      item.className = 'skill-row';
      const mark = sk.expertise ? '◆ ' : sk.proficient ? '● ' : '';
      item.innerHTML = `<span>${mark}${esc(sk.label)}</span><span class="skill-mod">${esc(sk.mod || '—')}</span>`;
      skList.appendChild(item);
    });

    // Notes
    const notesList = $('notes-list');
    notesList.innerHTML = '';
    (s.notes || []).forEach((n) => {
      if (!n.value) return;
      const block = document.createElement('div');
      block.className = 'note-item';
      block.innerHTML = `<div class="vital-label">${esc(n.label)}</div><pre>${esc(n.value)}</pre>`;
      notesList.appendChild(block);
    });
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

  // HP Quick Steppers & Quick Actions
  document.querySelectorAll('[data-hp-delta]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const delta = parseInt(btn.dataset.hpDelta, 10);
      const target = currentSessionRef();
      if (!target) return;
      enqueueStep(target, (ref) => adjustField({
        field: 'HP Current',
        delta,
        min: 0,
        maxField: 'HP Max',
        blankDefaultFromField: 'HP Max',
      }, ref));
    });
  });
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

  // --- PDF SHEET VIEW ---
  $('btn-prev-page').addEventListener('click', () => {
    if (appState.page > 0) {
      setPdfPage(appState.page - 1);
      loadPdfPage();
    }
  });
  $('btn-next-page').addEventListener('click', () => {
    const maxPages = appState.sheet?.pageCount || 1;
    if (appState.page + 1 < maxPages) {
      setPdfPage(appState.page + 1);
      loadPdfPage();
    }
  });
  $('btn-zoom-out').addEventListener('click', () => {
    appState.zoom = Math.max(0.75, +(appState.zoom - 0.25).toFixed(2));
    applyPdfZoom();
  });
  $('btn-zoom-in').addEventListener('click', () => {
    appState.zoom = Math.min(2.5, +(appState.zoom + 0.25).toFixed(2));
    applyPdfZoom();
  });

  $('zoom-label').addEventListener('click', () => {
    appState.zoom = 1;
    applyPdfZoom();
    $('pdf-viewport').scrollLeft = 0;
  });

  function applyPdfZoom() {
    $('btn-zoom-out').disabled = appState.zoom <= 0.75;
    $('btn-zoom-in').disabled = appState.zoom >= 2.5;
    $('zoom-label').textContent = `${Math.round(appState.zoom * 100)}%`;
    $('zoom-label').ariaLabel = `Fit page width, current zoom ${$('zoom-label').textContent}`;
    $('pdf-stage').style.width = $('zoom-label').textContent;
  }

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
    $('btn-prev-page').disabled = page <= 0;
    $('btn-next-page').disabled = page + 1 >= maxPages;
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

    function hasNestedCluster(node) {
      if (!node || typeof node !== 'object') return false;
      if (node.type === 'cluster') return true;
      return Array.isArray(node.elements) && node.elements.some(hasNestedCluster);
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
        hoistedActions.push({ el, disabled });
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
          const box = document.createElement('div');
          box.className = 'ac-cluster';
          const titleText = normalizeDisplayText(el.name || '', true).trim();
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
        lbl.className = `ac-check${alignClass}`;
        const inp = document.createElement('input');
        inp.type = 'checkbox';
        inp.checked = !!rawVal;
        inp.disabled = disabled;
        inp.addEventListener('change', () => {
          appState.modalValues[id] = inp.checked;
          submitInteraction({ event: id, values: appState.modalValues });
        });
        lbl.appendChild(inp);
        const span = document.createElement('span');
        span.className = labelTextClass;
        span.textContent = normalizeDisplayText(el.name || id, true);
        lbl.appendChild(span);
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
          const box = document.createElement('div');
          box.className = 'ac-listbox';
          leaves.forEach((l) => {
            const item = document.createElement('button');
            item.type = 'button';
            item.className = `ac-list-opt${l.value > 0 ? ' selected' : ''}`;
            item.disabled = disabled;
            item.textContent = normalizeDisplayText(l.path.join(' › '));
            item.addEventListener('click', (ev) => {
              const copy = JSON.parse(JSON.stringify(appState.modalValues[id]));
              selectOption(copy, l.path, ev.ctrlKey || ev.metaKey);
              appState.modalValues[id] = copy;
              submitInteraction({ event: id, values: appState.modalValues });
            });
            box.appendChild(item);
          });
          return box;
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
        const isSpin = !!el.SpinEdit && !el.PopupEdit && !el.readonly;
        const wrap = document.createElement('div');
        wrap.className = isSpin ? 'ac-spin' : 'ac-col';
        const inp = document.createElement(isMulti ? 'textarea' : 'input');
        if (!isMulti) inp.type = el.password ? 'password' : 'text';
        if (!isMulti && !isSpin && typeof el.char_width === 'number' && el.char_width <= 4) {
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

    const rendered = renderNode(desc);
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
    if (!inter) return;
    const interId = inter.id;
    const interServerId = inter.serverInstanceId || appState.lastServerInstanceId || '';
    const interKey = interactionKey({ id: interId, serverInstanceId: interServerId });
    const interOpId =
      typeof inter.operationId === 'string' && inter.operationId ? inter.operationId : null;
    appState.suppressNextBlurSubmit = false;
    if (appState.inFlightInteractionKey === interKey || inFlightSubmitKeys.has(interKey)) return;
    appState.inFlightInteractionKey = interKey;
    inFlightSubmitKeys.set(interKey, interOpId);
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
        return;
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
        return;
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
