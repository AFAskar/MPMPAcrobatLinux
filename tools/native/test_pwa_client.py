import re
import shutil
import subprocess
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
APP_JS = ROOT / "src/serve/pwa/app.js"
SW_JS = ROOT / "src/serve/pwa/sw.js"
STYLE_CSS = ROOT / "src/serve/pwa/style.css"

PWA_HARNESS = textwrap.dedent(
    r"""
    const assert = require('node:assert/strict');
    const fs = require('node:fs');
    const vm = require('node:vm');

    const source = fs.readFileSync(process.argv[process.argv.length - 1], 'utf8').replace(
      '  // Boot\n  updateConnDot();\n  connectWs();\n  refreshAll();',
      '  globalThis.harness = { appState, applySessionState, openFieldEditorByName, enqueueStep, currentSessionRef, editField, activateField, openSheet, openNewCharModal, closeNewCharModal, createCharacterFromTemplate, handlePdfUpload, doGitPull, refreshSession, connectWs, openAcrobatInteraction, closeAcrobatModal, submitInteraction, handleActionResponse, renderSheets, loadPdfPage, showBanner, renderTopbar, renderGit, switchTab };'
    );

    const elements = new Map();
    function markDisconnected(node) {
      if (!node || typeof node !== 'object') return;
      node.isConnected = false;
      if (Array.isArray(node.children)) {
        node.children.forEach(markDisconnected);
      }
    }
    function collectButtons(node, out) {
      if (!node || typeof node !== 'object') return;
      if (node.tagName === 'BUTTON') out.push(node);
      if (Array.isArray(node.children)) {
        node.children.forEach((c) => collectButtons(c, out));
      }
    }
    function element(id, tagName = 'DIV') {
      if (!elements.has(id)) {
        const classes = new Set();
        let htmlVal = '';
        const el = {
          id,
          tagName: String(tagName || 'DIV').toUpperCase(),
          isConnected: true,
          children: [],
          listeners: {},
          dataset: {},
          style: {},
          value: '',
          textContent: '',
          get innerHTML() { return htmlVal; },
          set innerHTML(v) {
            htmlVal = String(v);
            el.children.forEach(markDisconnected);
            el.children = [];
          },
          focus() { context.document.activeElement = el; },
          classList: {
            toggle(c, force) {
              if (force === undefined) {
                if (classes.has(c)) classes.delete(c);
                else classes.add(c);
              } else if (force) classes.add(c);
              else classes.delete(c);
            },
            add(c) { classes.add(c); },
            remove(c) { classes.delete(c); },
            contains(c) { return classes.has(c); },
          },
          addEventListener(type, fn) { this.listeners[type] = fn; },
          getAttribute() {},
          setAttribute() {},
          appendChild(child) {
            if (child && typeof child === 'object') {
              child.isConnected = el.isConnected;
              el.children.push(child);
            }
          },
          contains(target) {
            if (target === el) return true;
            return el.children.some((c) => c === target || (c && typeof c.contains === 'function' && c.contains(target)));
          },
          querySelectorAll(sel) {
            if (sel === 'button') {
              const out = [];
              el.children.forEach((c) => collectButtons(c, out));
              return out;
            }
            return [];
          },
        };
        elements.set(id, el);
      }
      return elements.get(id);
    }

    const sockets = [];
    ['field-modal', 'acrobat-modal', 'new-char-modal', 'auth-modal'].forEach((id) => {
      element(id).classList.add('hidden');
    });
    class MockWebSocket {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSED = 3;
      constructor(url) {
        this.url = url;
        this.readyState = MockWebSocket.CONNECTING;
        sockets.push(this);
      }
      close() {
        this.readyState = MockWebSocket.CLOSED;
      }
    }

    let fetchHandler = null;
    let confirmHandler = () => true;
    let nextTimerId = 1;
    const scheduledTimers = new Map();
    const storageMap = new Map();
    let throwOnStorage = false;
    const playSubButtons = ['actions', 'abilities', 'skills', 'spells'].map((sub) => {
      const b = element(`play-tab-${sub}`, 'BUTTON');
      b.dataset.playSub = sub;
      return b;
    });
    const skillFilterButtons = ['all', 'prof'].map((flt) => {
      const b = element(`skill-flt-${flt}`, 'BUTTON');
      b.dataset.skillFilter = flt;
      return b;
    });
    const context = {
      navigator: { onLine: true },
      localStorage: {
        getItem(k) {
          if (throwOnStorage) throw new Error('storage blocked');
          return storageMap.has(k) ? storageMap.get(k) : '';
        },
        setItem(k, v) {
          if (throwOnStorage) throw new Error('storage quota');
          storageMap.set(k, String(v));
        },
      },
      window: { addEventListener() {}, open() {}, innerWidth: 1000, devicePixelRatio: 1 },
      document: {
        activeElement: null,
        getElementById: element,
        documentElement: element('root'),
        querySelector() { return null; },
        querySelectorAll(sel) {
          if (sel === '[data-open-library]') return [element('sheet-shortcut'), element('tools-shortcut')];
          if (sel === '[data-play-sub]') return playSubButtons;
          if (sel === '[data-skill-filter]') return skillFilterButtons;
          if (sel === '.tab-panel') {
            return [element('tab-play'), element('tab-sheet'), element('tab-tools'), element('tab-library')];
          }
          return [];
        },
        createElement(tag) { return element(Symbol(), tag); },
        createTextNode(t) { return { textContent: t }; },
      },
      URLSearchParams,
      WebSocket: MockWebSocket,
      location: { search: '', protocol: 'http:', host: '127.0.0.1:8080', pathname: '/' },
      history: { replaceState() {} },
      confirm(msg) { return confirmHandler(msg); },
      setTimeout(fn, ms) {
        const id = nextTimerId++;
        scheduledTimers.set(id, { id, fn, ms });
        return id;
      },
      clearTimeout(id) {
        scheduledTimers.delete(id);
      },
      fetch(path, options) {
        return fetchHandler(path, options);
      },
    };
    vm.createContext(context);
    vm.runInContext(source, context);
    const {
      appState,
      applySessionState,
      openFieldEditorByName,
      enqueueStep,
      currentSessionRef,
      editField,
      activateField,
      openSheet,
      openNewCharModal,
      closeNewCharModal,
      createCharacterFromTemplate,
      handlePdfUpload,
      doGitPull,
      refreshSession,
      connectWs,
      openAcrobatInteraction,
      closeAcrobatModal,
      submitInteraction,
      handleActionResponse,
      renderSheets,
      loadPdfPage,
      showBanner,
    } = context.harness;

    function jsonResp(payload, status = 200) {
      return {
        status,
        ok: status >= 200 && status < 300,
        statusText: String(status),
        headers: { get: () => 'application/json' },
        json: async () => payload,
      };
    }

    (async () => {
      const { renderTopbar, renderGit, switchTab } = context.harness;
      renderTopbar();
      assert.ok(element('main-scroll').classList.contains('no-character'));
      assert.ok(element('btn-top-sync').classList.contains('hidden'));
      element('main-scroll').scrollTop = 250;
      switchTab('play');
      assert.equal(element('main-scroll').scrollTop, 0);
      const initialGit = appState.git;
      for (const enabled of [false, true, false]) {
        appState.git = { enabled };
        renderGit();
        for (const id of ['git-commit-msg', 'btn-git-sync', 'btn-git-pull']) {
          assert.equal(element(id).classList.contains('hidden'), !enabled);
        }
      }
      appState.git = initialGit;
      // Mobile sheet gesture controls: pinch-to-zoom, tap zoom-label to fit width, swipe to turn pages.
      appState.sheet = { open: true, pageCount: 4, path: 'Gesture.pdf', revision: 1 };
      const vp = element('pdf-viewport');
      vp.listeners.touchstart({ touches: [{ clientX: 100, clientY: 200 }, { clientX: 200, clientY: 200 }] });
      vp.listeners.touchmove({ touches: [{ clientX: 50, clientY: 200 }, { clientX: 250, clientY: 200 }], preventDefault() {} });
      vp.listeners.touchend({ touches: [] });
      assert.equal(element('pdf-stage').style.width, '200%');
      assert.match(element('zoom-label').ariaLabel, /200%$/);
      assert.equal(element('zoom-label').classList.contains('is-zoomed'), true);
      vp.scrollLeft = 80;
      element('zoom-label').listeners.click();
      assert.equal(element('pdf-stage').style.width, '100%');
      assert.match(element('zoom-label').ariaLabel, /100%$/);
      assert.equal(element('zoom-label').classList.contains('is-zoomed'), false);
      assert.equal(vp.scrollLeft, 0);
      // Horizontal swipe right turns to previous page and resets scrollTop.
      vp.scrollTop = 210;
      appState.page = 2;
      vp.listeners.touchstart({ touches: [{ clientX: 60, clientY: 300 }] });
      vp.listeners.touchmove({ touches: [{ clientX: 160, clientY: 305 }], preventDefault() {} });
      vp.listeners.touchend({ touches: [] });
      assert.equal(appState.page, 1);
      assert.equal(vp.scrollTop, 0);
      // Page-select jump works too.
      element('page-select').value = '3';
      element('page-select').listeners.change();
      assert.equal(appState.page, 3);
      appState.page = 0;
      appState.sheet = null;
      const alpha1 = {
        open: true,
        path: 'Alpha.pdf',
        serverInstanceId: 'srv-1',
        sessionId: 'srv-1-s1',
        stateSeq: 1,
        revision: 1,
        vitals: { hpCurrent: '10', hpMax: '20' },
      };
      const beta1 = {
        open: true,
        path: 'Beta.pdf',
        serverInstanceId: 'srv-1',
        sessionId: 'srv-1-s2',
        stateSeq: 2,
        revision: 1,
        vitals: { hpCurrent: '20', hpMax: '20' },
      };
      const edits = [];
      const fieldCalls = [];
      fetchHandler = async (path, options) => {
        if (path.startsWith('/api/session/field?')) {
          fieldCalls.push(path);
          return jsonResp({ name: 'HP Current', value: '10', type: 'text' });
        }
        if (path === '/api/session/edit') {
          edits.push(JSON.parse(options.body));
          return jsonResp({});
        }
        throw new Error('Unexpected fetch ' + path);
      };

      // 1. Editor opened on Alpha must not submit edit for Beta after live sheet switch.
      applySessionState(alpha1);
      assert.match(element('btn-hp-edit').ariaLabel, /10$/);
      await openFieldEditorByName('HP Current');
      assert.ok(fieldCalls[0].includes('sheet=Alpha.pdf'));
      assert.ok(fieldCalls[0].includes('session=srv-1-s1'));
      element('fm-input').value = '7';
      applySessionState(beta1);
      assert.match(element('btn-hp-edit').ariaLabel, /20$/);
      assert.equal(appState.selectedField, null);
      await element('fm-save').listeners.click();
      assert.deepEqual(edits, []);

      // 2. Same-path reopen (new sessionId) closes modal and rejects stale editor submit.
      applySessionState({ ...alpha1, sessionId: 'srv-1-s3', stateSeq: 3 });
      await openFieldEditorByName('HP Current');
      element('fm-input').value = '5';
      applySessionState({ ...alpha1, sessionId: 'srv-1-s4', stateSeq: 4 });
      assert.equal(appState.selectedField, null);
      await element('fm-save').listeners.click();
      assert.deepEqual(edits, []);

      // 3. Delayed lower stateSeq from Alpha must not overwrite newer Beta across paths.
      applySessionState({ ...beta1, stateSeq: 5 });
      assert.equal(applySessionState({ ...alpha1, stateSeq: 1 }), false);
      assert.equal(appState.sheet.path, 'Beta.pdf');
      assert.equal(appState.lastStateSeq, 5);

      // 4. Server restart (new serverInstanceId, reset stateSeq=1) is accepted,
      //    AND delayed snapshots from the retired serverInstanceId are rejected!
      const beta2 = {
        open: true,
        path: 'Beta.pdf',
        serverInstanceId: 'srv-2',
        sessionId: 'srv-2-s1',
        stateSeq: 1,
        revision: 0,
        vitals: { hpCurrent: '20', hpMax: '20' },
      };
      assert.equal(applySessionState(beta2), true);
      assert.equal(appState.lastServerInstanceId, 'srv-2');
      assert.equal(appState.lastStateSeq, 1);
      assert.equal(applySessionState({ ...alpha1, serverInstanceId: 'srv-1', stateSeq: 99 }), false);
      assert.equal(appState.sheet.path, 'Beta.pdf');
      assert.equal(appState.lastServerInstanceId, 'srv-2');
      assert.equal(appState.lastStateSeq, 1);

      // 5. Overlap between pending HTTP refreshSession/openSheet and WebSocket reconnect
      //    to a new server generation (srv-3), plus superseded WebSocket handlers!
      connectWs();
      const wsOld = sockets[sockets.length - 1];
      wsOld.readyState = MockWebSocket.OPEN;
      wsOld.onopen();

      let resolveOldRefresh;
      let resolveOldOpen;
      const srv3Gamma = {
        open: true,
        path: 'Gamma.pdf',
        serverInstanceId: 'srv-3',
        sessionId: 'srv-3-s1',
        stateSeq: 1,
        revision: 1,
        vitals: { hpCurrent: '30', hpMax: '30' },
      };
      let stateCallCount = 0;
      fetchHandler = (path) => {
        if (path === '/api/session/state') {
          stateCallCount += 1;
          if (stateCallCount === 1) {
            return new Promise((r) => { resolveOldRefresh = r; });
          }
          return Promise.resolve(jsonResp(srv3Gamma));
        }
        if (path === '/api/session/open') {
          return new Promise((r) => { resolveOldOpen = r; });
        }
        throw new Error('Unexpected overlap fetch ' + path);
      };

      const pendingRefresh = refreshSession();
      const pendingOpen = openSheet('Alpha.pdf');

      // Reconnect establishes a new WebSocket (wsNew) and fetches srv-3 Gamma first.
      wsOld.readyState = MockWebSocket.CLOSED;
      appState.ws = null;
      connectWs();
      const wsNew = sockets[sockets.length - 1];
      wsNew.readyState = MockWebSocket.OPEN;
      wsNew.onopen();
      await new Promise((r) => setImmediate(r));
      assert.equal(appState.sheet.path, 'Gamma.pdf', 'banner=' + element('banner').textContent);
      assert.equal(appState.lastServerInstanceId, 'srv-3');

      // Now delayed HTTP responses from retired srv-2 arrive AND superseded wsOld fires events!
      resolveOldRefresh(jsonResp({ ...beta2, stateSeq: 40 }));
      resolveOldOpen(jsonResp({ status: 'ok', state: { ...beta2, path: 'Alpha.pdf', stateSeq: 41 } }));
      await pendingRefresh;
      await pendingOpen;
      wsOld.onmessage({ data: JSON.stringify({ type: 'state_updated', state: { ...beta2, stateSeq: 42 } }) });
      wsOld.onmessage({ data: JSON.stringify({ type: 'interaction_requested', interaction: { id: 'old-int', kind: 'alert', request: { cMsg: 'stale' } } }) });
      wsOld.onclose();

      assert.equal(appState.sheet.path, 'Gamma.pdf');
      assert.equal(appState.lastServerInstanceId, 'srv-3');
      assert.equal(appState.activeInteraction, null);
      assert.equal(appState.wsConnected, true);

      // 6. Queued step captured on srv-3-s1 is dropped if sheet switches before execution.
      const targetGamma = currentSessionRef();
      let releaseBlocker;
      const blocker = new Promise((r) => { releaseBlocker = r; });
      enqueueStep(targetGamma, () => blocker);
      const queued = enqueueStep(targetGamma, (ref) => editField('HP Current', '9', 'user', ref));
      applySessionState({ ...srv3Gamma, path: 'Delta.pdf', sessionId: 'srv-3-s2', stateSeq: 2 });
      releaseBlocker();
      await queued;
      assert.deepEqual(edits, []);

      // 7. openSheet and doGitPull carry structured discardTarget through confirmation
      //    and never re-confirm blindly if the server returns discard_target_stale.
      const openBodies = [];
      const pullBodies = [];
      const discardTarget = { sheet: 'Delta.pdf', sessionId: 'srv-3-s2', revision: 7 };
      let openAttempt = 0;
      let pullAttempt = 0;
      let confirms = 0;
      confirmHandler = () => { confirms += 1; return true; };
      fetchHandler = async (path, options) => {
        if (path === '/api/session/open') {
          const body = JSON.parse(options.body);
          openBodies.push(body);
          openAttempt += 1;
          if (openAttempt === 1) {
            return jsonResp({ status: 'conflict', code: 'unsaved_edits', error: 'unsaved', discardTarget }, 409);
          }
          return jsonResp({ status: 'conflict', code: 'discard_target_stale', error: 'stale', discardTarget: { sheet: 'Other.pdf', sessionId: 'srv-3-s9', revision: 2 } }, 409);
        }
        if (path === '/api/git/pull') {
          const body = JSON.parse(options.body);
          pullBodies.push(body);
          pullAttempt += 1;
          if (pullAttempt === 1) {
            return jsonResp({ status: 'conflict', code: 'unsaved_edits', error: 'unsaved', discardTarget }, 409);
          }
          return jsonResp({ status: 'ok', pull: { message: 'ok' }, state: { ...srv3Gamma, stateSeq: 3 } }, 200);
        }
        if (path === '/api/session/state') {
          return jsonResp({ ...srv3Gamma, stateSeq: 3 });
        }
        if (path === '/api/sheets') {
          return jsonResp({ sheets: [], git: { enabled: false } });
        }
        throw new Error('Unexpected discard test fetch ' + path);
      };

      await openSheet('Alpha.pdf');
      assert.equal(confirms, 1, 'stale retry must not loop confirm');
      assert.deepEqual(openBodies, [
        { path: 'Alpha.pdf', force: false },
        { path: 'Alpha.pdf', force: true, discard: discardTarget },
      ]);

      await doGitPull();
      assert.equal(confirms, 2);
      assert.deepEqual(pullBodies, [
        { force: false },
        { force: true, discard: discardTarget },
      ]);

      // 8. Late HTTP 202 must NOT resurrect a dialog already cleared over WebSocket,
      //    duplicate deliveries must preserve in-progress modal input, stale clears must
      //    not close newer dialogs, and a new server generation can reuse int-N IDs.
      let resolveDelayedActivate;
      fetchHandler = (path) => {
        if (path === '/api/session/activate') {
          return new Promise((r) => { resolveDelayedActivate = r; });
        }
        throw new Error('Unexpected interaction test fetch ' + path);
      };
      const alert77 = {
        id: 'int-77',
        serverInstanceId: 'srv-3',
        kind: 'alert',
        request: { cTitle: 'Alert', cMsg: 'Done', nType: 0 },
      };
      const pendingActivate = activateField('TimerButton', 0);
      wsNew.onmessage({ data: JSON.stringify({ type: 'interaction_requested', interaction: alert77 }) });
      assert.equal(appState.activeInteraction.id, 'int-77');
      assert.equal(element('acrobat-modal').classList.contains('hidden'), false);

      // WebSocket clears int-77 before the original HTTP 202 response arrives.
      wsNew.onmessage({ data: JSON.stringify({ type: 'interaction_cleared', id: 'int-77', serverInstanceId: 'srv-3' }) });
      assert.equal(appState.activeInteraction, null);
      assert.equal(element('acrobat-modal').classList.contains('hidden'), true);

      // Delayed HTTP 202 arrives for int-77 -> MUST NOT resurrect the cleared alert!
      resolveDelayedActivate(jsonResp({ status: 'interaction_required', interaction: alert77 }, 202));
      await pendingActivate;
      assert.equal(appState.activeInteraction, null, 'late HTTP 202 must not resurrect cleared alert');
      assert.equal(element('acrobat-modal').classList.contains('hidden'), true);

      // Duplicate delivery for an open dialog must preserve user's in-progress modalValues!
      const dialog78 = {
        id: 'int-78',
        serverInstanceId: 'srv-3',
        kind: 'dialog',
        request: {
          description: { name: 'Edit Hero', elements: [{ type: 'edit_text', item_id: 'hero' }, { type: 'ok_cancel' }] },
          values: { hero: 'Initial' },
        },
      };
      assert.equal(openAcrobatInteraction(dialog78), true);
      appState.modalValues.hero = 'User Typed Draft';
      assert.equal(openAcrobatInteraction(dialog78), true);
      assert.equal(appState.modalValues.hero, 'User Typed Draft', 'duplicate interaction must not reset user input');

      // Opening int-79 retires int-78; a late interaction_cleared for int-78 must NOT close int-79!
      const dialog79 = { ...alert77, id: 'int-79' };
      assert.equal(openAcrobatInteraction(dialog79), true);
      wsNew.onmessage({ data: JSON.stringify({ type: 'interaction_cleared', id: 'int-78', serverInstanceId: 'srv-3' }) });
      assert.equal(appState.activeInteraction.id, 'int-79', 'stale clear for int-78 must not close int-79');
      closeAcrobatModal('int-79', 'srv-3');
      assert.equal(appState.activeInteraction, null);

      // Boolean popup options preserve boolean types on selection, and zero-width / italic display
      // normalization only changes rendered option text without mutating submitted raw keys.
      const rawNewKey = '\u200B\u{1D40D}\u{1D404}\u{1D416} \u210Eonor';
      const dialogPopup = {
        id: 'int-78-popup',
        serverInstanceId: 'srv-3',
        kind: 'dialog',
        request: {
          description: {
            name: 'Ability Scores',
            elements: [
              { type: 'popup', item_id: 'ab7' },
              { type: 'ok_cancel' },
            ],
          },
          values: {
            ab7: {
              '*7th ability*': true,
              Honor: false,
              [rawNewKey]: false,
            },
          },
        },
      };
      const submittedPopupPayloads = [];
      fetchHandler = async (path, opts) => {
        if (path === '/api/session/interaction/int-78-popup') {
          submittedPopupPayloads.push(JSON.parse(opts.body));
          return jsonResp({ status: 'interaction_required', interaction: dialogPopup }, 202);
        }
        throw new Error('Unexpected popup test fetch ' + path);
      };
      assert.equal(openAcrobatInteraction(dialogPopup), true);
      const findSelect = (node) => {
        if (!node || typeof node !== 'object') return null;
        if (node.tagName === 'SELECT') return node;
        for (const c of node.children || []) {
          const hit = findSelect(c);
          if (hit) return hit;
        }
        return null;
      };
      const popupSel = findSelect(element('am-body'));
      assert.ok(popupSel, 'expected <select> for popup element');
      const optSeventh = popupSel.children.find((o) => o.textContent === '*7th ability*');
      const optHonor = popupSel.children.find((o) => o.textContent === 'Honor');
      const optNormalized = popupSel.children.find((o) => o.textContent === 'NEW honor');
      assert.ok(optSeventh, 'expected *7th ability* option');
      assert.strictEqual(optSeventh.selected, true, '*7th ability* should be initially selected');
      assert.ok(optHonor, 'expected Honor option');
      assert.ok(optNormalized, 'expected zero-width and italic Unicode to normalize for display');

      // Selecting Honor clears *7th ability*, preserves boolean values, and submits them cleanly.
      popupSel.value = optHonor.value;
      popupSel.listeners.change();
      await new Promise((r) => setImmediate(r));
      assert.equal(submittedPopupPayloads.length, 1);
      assert.strictEqual(submittedPopupPayloads[0].values.ab7['*7th ability*'], false);
      assert.strictEqual(submittedPopupPayloads[0].values.ab7.Honor, true);
      assert.strictEqual(submittedPopupPayloads[0].values.ab7[rawNewKey], false);
      assert.strictEqual(appState.inFlightInteractionKey, null);

      // Selecting the normalized option submits the exact raw key (with zero-width marker) as true.
      popupSel.value = optNormalized.value;
      popupSel.listeners.change();
      await new Promise((r) => setImmediate(r));
      assert.equal(submittedPopupPayloads.length, 2);
      assert.strictEqual(submittedPopupPayloads[1].values.ab7.Honor, false);
      assert.strictEqual(submittedPopupPayloads[1].values.ab7[rawNewKey], true);
      assert.equal(Object.prototype.hasOwnProperty.call(submittedPopupPayloads[1].values.ab7, 'NEW honor'), false);
      closeAcrobatModal('int-78-popup', 'srv-3');
      assert.equal(appState.activeInteraction, null);

      // Mobile-native Source Selection dual-listbox dialog:
      // 1) 1-tap Exclude advances interaction IDs (IncL -> BTL1) with raw key intact,
      // 2) WS interaction_cleared mid-flight preserves dialogUi (sourceTab, search, scrollTop),
      // 3) Step 1 failure aborts Step 2, and
      // 4) Spell List Generation dialog preserves BTNU/BTND reorder buttons and extra checkboxes.
      const rawSrcKey = '\u200BPrimary Sources';
      const makeSrcDialog = (id) => ({
        id,
        serverInstanceId: 'srv-3',
        operationId: 'op-src',
        kind: 'dialog',
        request: {
          description: {
            name: 'SOURCE SELECTION DIALOG',
            elements: [
              { type: 'hier_list_box', item_id: 'IncL' },
              { type: 'hier_list_box', item_id: 'ExcL' },
              { type: 'button', item_id: 'BTL1', name: '< Exclude' },
              { type: 'button', item_id: 'BTR1', name: 'Include >' },
              { type: 'button', item_id: 'bMor', name: 'Get more' },
              { type: 'ok_cancel', ok_name: 'Apply' },
            ],
          },
          values: {
            IncL: { [rawSrcKey]: { "Player's Handbook (PHB'24)": -1 } },
            ExcL: {},
          },
        },
      });
      const sourceEvents = [];
      let failStep1 = false;
      let srcStep = 1;
      fetchHandler = async (path, opts) => {
        if (path.startsWith('/api/session/interaction/int-78-src-')) {
          sourceEvents.push({ path, body: JSON.parse(opts.body) });
          if (failStep1) {
            throw Object.assign(new Error('gateway error'), { status: 502 });
          }
          // Simulate server broadcasting WS interaction_cleared before HTTP 202 arrives.
          const curId = path.split('/').pop();
          wsNew.onmessage({ data: JSON.stringify({ type: 'interaction_cleared', id: curId, serverInstanceId: 'srv-3' }) });
          srcStep += 1;
          return jsonResp({ status: 'interaction_required', interaction: makeSrcDialog(`int-78-src-${srcStep}`) }, 202);
        }
        throw new Error('Unexpected dual-list test fetch ' + path);
      };
      assert.equal(openAcrobatInteraction(makeSrcDialog('int-78-src-1')), true);
      appState.dialogUi.search = 'PHB';
      element('am-body').scrollTop = 140;
      const findByClass = (node, cls) => {
        if (!node || typeof node !== 'object') return null;
        if (String(node.className || '').split(/\s+/).includes(cls)) return node;
        for (const c of node.children || []) {
          const hit = findByClass(c, cls);
          if (hit) return hit;
        }
        return null;
      };
      const exclPill = findByClass(element('am-body'), 'ac-dual-pill');
      assert.ok(exclPill, 'expected 1-tap Exclude pill button in mobile dual-list dialog');
      exclPill.listeners.click({ stopPropagation() {} });
      await new Promise((r) => setImmediate(r));
      await new Promise((r) => setImmediate(r));
      assert.equal(sourceEvents.length, 2);
      assert.equal(sourceEvents[0].body.event, 'IncL');
      assert.strictEqual(sourceEvents[0].body.values.IncL[rawSrcKey]["Player's Handbook (PHB'24)"], 1);
      assert.equal(sourceEvents[1].body.event, 'BTL1');
      assert.equal(appState.dialogUi.search, 'PHB', 'WS interaction_cleared mid-flight must preserve search');
      assert.equal(element('am-body').scrollTop, 140, 'WS interaction_cleared mid-flight must preserve scrollTop');

      // Step 1 error must abort Step 2.
      failStep1 = true;
      const exclPill2 = findByClass(element('am-body'), 'ac-dual-pill');
      exclPill2.listeners.click({ stopPropagation() {} });
      await new Promise((r) => setImmediate(r));
      await new Promise((r) => setImmediate(r));
      assert.equal(sourceEvents.length, 3, 'Step 1 failure must not trigger Step 2 BTL1');
      closeAcrobatModal('int-78-src-3', 'srv-3');
      assert.equal(appState.activeInteraction, null);

      // Spell List Generation dialog (ExcL + IncL + BTNU/BTND + checkboxes) must keep reorder buttons and options.
      const dialogSpells = {
        id: 'int-78-spells',
        serverInstanceId: 'srv-3',
        kind: 'dialog',
        request: {
          description: {
            name: 'SPELL LIST GENERATION DIALOG',
            elements: [
              { type: 'list_box', item_id: 'IncL' },
              { type: 'list_box', item_id: 'ExcL' },
              { type: 'button', item_id: 'BTL1', name: '<' },
              { type: 'button', item_id: 'BTR1', name: '>' },
              { type: 'button', item_id: 'BTNU', name: 'Up' },
              { type: 'button', item_id: 'BTND', name: 'Down' },
              { type: 'check_box', item_id: 'Amnd', name: 'Amend existing spell sheets' },
              { type: 'ok_cancel', ok_name: 'Generate' },
            ],
          },
          values: {
            IncL: { Wizard: -1 },
            ExcL: {},
            Amnd: true,
          },
        },
      };
      assert.equal(openAcrobatInteraction(dialogSpells), true);
      assert.ok(findByClass(element('am-body'), 'ac-dual-icon-btn'), 'expected BTNU/BTND reorder buttons');
      assert.ok(findByClass(element('am-body'), 'ac-switch'), 'expected Spell Sheet checkbox rendered as switch');
      closeAcrobatModal('int-78-spells', 'srv-3');
      assert.equal(appState.activeInteraction, null);

      // D&D Play UX: tap-to-roll Initiative/Skill/Attack + Adv/Dis reroll, Passive Senses,
      // exact HP Damage/Heal, and Heroic Inspiration toggle.
      const playAdjusts = [];
      const playActivates = [];
      fetchHandler = async (path, opts) => {
        if (path === '/api/session/adjust') {
          playAdjusts.push(JSON.parse(opts.body));
          return jsonResp({ status: 'ok' });
        }
        if (path === '/api/session/activate') {
          playActivates.push(JSON.parse(opts.body));
          return jsonResp({ status: 'ok' });
        }
        throw new Error('Unexpected play UX fetch ' + path);
      };
      const prevPlaySheet = appState.sheet;
      applySessionState({
        open: true,
        path: 'Hero.pdf',
        serverInstanceId: 'srv-3',
        sessionId: 'srv-3-hero',
        stateSeq: appState.lastStateSeq + 1,
        revision: 1,
        vitals: { ac: '17', init: '+3', speed: '30 ft', proficiency: '+3', hpCurrent: '42', hpMax: '50', inspiration: true, passivePerception: '20' },
        spellcasting: { dc1: '15', mod1: 'Int Mod' },
        abilities: [{ label: 'STR', modifier: '+4', score: '18', scoreField: 'Str', saveProf: true, saveMod: '+7' }],
        skills: [
          { label: 'Perception', mod: '+5', proficient: true, expertise: false },
          { label: 'Stealth', mod: '+2', proficient: false, expertise: false },
        ],
        attacks: [
          { name: 'Flame Tongue', toHit: '+7', damage: '1d8 + 1d6 / 1d10 + 1d6', damageType: 'slashing' },
          { name: 'Sacred Flame', toHit: 'DC 15 DEX', damage: '2d8', damageType: 'radiant' },
          { name: 'Blessed Longsword', toHit: '+5 + 1d4', damage: '1d8 + 4 / 1d10 + 4', damageType: 'slashing' },
          { name: 'Eldritch Blast', toHit: '+7', damage: '2×1d10+4', damageType: 'force' },
          { name: 'Inline Versatile', toHit: '+6', damage: '1d8/1d10 + 3', damageType: 'slashing' },
          { name: 'Half Damage', toHit: 'DC 13 CON', damage: '1d8/2', damageType: 'necrotic' },
          { name: 'Zero Multi', toHit: 'DC 12 DEX', damage: '0×1d10+4', damageType: 'force' },
        ],
        currency: { pp: '1', gp: '45', ep: '0', sp: '12', cp: '8' },
        resources: [],
        spellSlots: [],
        notes: [],
      });
      assert.equal(element('btn-inspiration').classList.contains('active'), true);
      assert.equal(element('play-spell-dc').textContent, 'Spell DC 15 (INT)');
      assert.ok(element('passives-grid').children[0].innerHTML.includes('20'), 'Sheet Passive Perception (20) should override 10 + 5');

      // Play sub-tabs and skill search/filter work cleanly.
      element('play-tab-skills').listeners.click();
      assert.equal(element('play-sub-skills').classList.contains('hidden'), false);
      assert.equal(element('play-sub-actions').classList.contains('hidden'), true);
      assert.equal(element('skills-list').children.length, 2);
      element('skill-flt-prof').listeners.click();
      assert.equal(element('skills-list').children.length, 1);
      element('skill-search').value = 'steal';
      element('skill-search').listeners.input();
      assert.equal(element('skills-list').children[0].textContent, 'No matching proficient skills.');
      element('skill-flt-all').listeners.click();
      assert.equal(element('skills-list').children.length, 1);
      element('play-tab-actions').listeners.click();

      // Conditions toggle persists and still works in memory when localStorage throws.
      throwOnStorage = true;
      const concBtn = element('conditions-grid').children.find((b) => b.textContent === 'Concentrating');
      assert.ok(concBtn, 'expected Concentrating condition button');
      concBtn.listeners.click();
      assert.equal(element('conditions-active').children.length, 1);
      assert.equal(element('conditions-active').children[0].textContent, 'Concentrating ×');
      throwOnStorage = false;

      // Tap Initiative rolls 1d20 + 3 and opens the floating roll toast.
      element('btn-roll-init').listeners.click();
      assert.equal(element('roll-toast').classList.contains('hidden'), false);
      assert.equal(element('roll-toast-title').textContent, 'Initiative');
      const initTotal = Number(element('roll-toast-total').textContent);
      assert.ok(initTotal >= 4 && initTotal <= 23, 'Initiative 1d20+3 must be in [4, 23]');
      element('roll-toast-adv').listeners.click();
      assert.ok(element('roll-toast-detail').textContent.startsWith('Adv('), 'Adv reroll should roll 2d20');

      // Multi-dice versatile pair (1d8 + 1d6 / 1d10 + 1d6) rolls primary branch only without merging across "/".
      element('attacks-list').children[0].listeners.click();
      assert.equal(element('roll-toast-title').textContent, 'Flame Tongue Attack');
      const flameDetail = element('roll-toast-detail').textContent;
      assert.ok(flameDetail.includes('d8[') && flameDetail.includes('d6[') && !flameDetail.includes('d10['), 'Multi-dice versatile pair must roll primary d8 + d6 only');
      assert.equal((flameDetail.match(/d6\[/g) || []).length, 1, 'Secondary branch d6 must not leak into primary branch');

      // Save-DC attack rolls damage only without d20 attack or Adv/Dis buttons.
      element('attacks-list').children[1].listeners.click();
      assert.equal(element('roll-toast-title').textContent, 'Sacred Flame');
      assert.equal(element('roll-toast-adv').classList.contains('hidden'), true);
      assert.ok(element('roll-toast-detail').textContent.includes('DC 15 DEX · Dmg '), 'Save DC attack must show DC and damage');

      // Rollable to-hit formula (+5 + 1d4) keeps attack roll + Adv/Dis reroll and picks primary versatile damage (1d8 + 4).
      element('attacks-list').children[2].listeners.click();
      assert.equal(element('roll-toast-title').textContent, 'Blessed Longsword Attack');
      assert.equal(element('roll-toast-adv').classList.contains('hidden'), false);
      const blessedDetail = element('roll-toast-detail').textContent;
      assert.ok(blessedDetail.includes('1d4['), 'To-hit formula must roll 1d4 bonus');
      assert.ok(blessedDetail.includes('d8[') && !blessedDetail.includes('d10['), 'Versatile damage must roll primary 1d8 + 4 only');
      element('roll-toast-adv').listeners.click();
      const blessedAdv = element('roll-toast-detail').textContent;
      assert.ok(blessedAdv.startsWith('Adv(') && blessedAdv.includes('1d4[') && blessedAdv.includes('d8['), 'Adv reroll must preserve formula bonus and primary versatile damage');

      // Multi-hit damage (2×1d10+4) rolls each hit explicitly instead of turning 2 into a flat bonus.
      element('attacks-list').children[3].listeners.click();
      assert.equal(element('roll-toast-title').textContent, 'Eldritch Blast Attack');
      assert.ok(element('roll-toast-detail').textContent.includes('2×['), 'Multi-hit damage must report explicit 2x per-hit rolls');

      // Inline die-only versatile ("1d8/1d10 + 3") keeps primary die and trailing bonus.
      element('attacks-list').children[4].listeners.click();
      const inlineDetail = element('roll-toast-detail').textContent;
      assert.ok(inlineDetail.includes('d8[') && inlineDetail.includes('+ 3') && !inlineDetail.includes('d10['), 'Inline versatile must keep primary d8 + 3');

      // Invalid slash/multi-hit formulas ("1d8/2", "0×1d10+4") are rejected cleanly rather than partially rolled.
      element('attacks-list').children[5].listeners.click();
      assert.equal(element('roll-toast-total').textContent, 'DC 13 CON', '1d8/2 must not silently roll full 1d8');
      element('attacks-list').children[6].listeners.click();
      assert.equal(element('roll-toast-total').textContent, 'DC 12 DEX', '0×1d10+4 must not silently coerce 0 hits to 1');

      // Exact HP Damage/Heal validates integer bounds [1..999], ignores badInput, defaults blank to 1, and submits exact deltas.
      element('hp-custom-amount').value = '12.5';
      element('btn-hp-dmg').listeners.click();
      element('hp-custom-amount').value = '1000';
      element('btn-hp-dmg').listeners.click();
      element('hp-custom-amount').value = '';
      element('hp-custom-amount').validity = { badInput: true };
      element('btn-hp-dmg').listeners.click();
      element('hp-custom-amount').validity = { badInput: false };
      await appState.stepChain;
      assert.equal(playAdjusts.length, 0, 'invalid and badInput custom HP inputs must be ignored');
      element('hp-custom-amount').value = '';
      element('btn-hp-dmg').listeners.click();
      await appState.stepChain;
      assert.equal(playAdjusts[0].delta, -1, 'blank amount should default to 1 HP damage');
      element('hp-custom-amount').value = '';
      element('btn-hp-heal').listeners.click();
      await appState.stepChain;
      assert.equal(playAdjusts[1].delta, 1, 'blank amount should default to 1 HP heal');
      element('hp-custom-amount').value = '17';
      element('btn-hp-dmg').listeners.click();
      await appState.stepChain;
      assert.equal(element('hp-custom-amount').value, '');
      assert.equal(playAdjusts[2].field, 'HP Current');
      assert.equal(playAdjusts[2].delta, -17);
      element('hp-custom-amount').value = '12';
      element('btn-hp-heal').listeners.click();
      await appState.stepChain;
      assert.equal(playAdjusts[3].delta, 12);

      // Inspiration pill queues live Inspiration activation via stepChain.
      element('btn-inspiration').listeners.click();
      await appState.stepChain;
      assert.equal(playActivates[0].field, 'Inspiration');

      // Switching sheets dismisses roll toast and clears transient inputs.
      element('hp-custom-amount').value = '9';
      applySessionState({
        open: true,
        path: 'Other.pdf',
        serverInstanceId: 'srv-3',
        sessionId: 'srv-3-other',
        stateSeq: appState.lastStateSeq + 1,
        revision: 1,
      });
      assert.equal(element('roll-toast').classList.contains('hidden'), true);
      assert.equal(appState.lastRollSpec, null);
      assert.equal(element('hp-custom-amount').value, '');
      assert.equal(element('skill-search').value, '');
      appState.sheet = prevPlaySheet;

      // New server generation (srv-4) can cleanly reuse id 'int-77' without false collision,
      // AND a delayed 409 error from srv-3:int-77 must NOT close srv-4:int-77!
      assert.equal(openAcrobatInteraction({ ...alert77, serverInstanceId: 'srv-4' }), true);
      assert.equal(appState.activeInteraction.id, 'int-77');
      assert.equal(appState.activeInteraction.serverInstanceId, 'srv-4');
      closeAcrobatModal('int-77', 'srv-3');
      assert.equal(
        appState.activeInteraction.serverInstanceId,
        'srv-4',
        'closeAcrobatModal must compare full (serverInstanceId, id) identity'
      );

      // In-flight error from srv-4:int-77 after srv-5:int-77 opened must not close srv-5:int-77.
      let rejectSrv4Reply;
      fetchHandler = (path) => {
        if (path.startsWith('/api/session/interaction/')) {
          return new Promise((_, rej) => { rejectSrv4Reply = rej; });
        }
        throw new Error('Unexpected submit test fetch ' + path);
      };
      const pendingReply = submitInteraction({ button: 1, checked: false });
      assert.equal(appState.inFlightInteractionKey, 'srv-4:int-77');
      assert.equal(openAcrobatInteraction({ ...alert77, serverInstanceId: 'srv-5' }), true);
      rejectSrv4Reply(Object.assign(new Error('stale'), { status: 409 }));
      await pendingReply;
      assert.equal(appState.activeInteraction.serverInstanceId, 'srv-5');
      closeAcrobatModal('int-77', 'srv-5');

      // 9. openSheet receiving 409 interaction_required surfaces the active dialog without discard confirm.
      let openInteractionConfirms = 0;
      confirmHandler = () => { openInteractionConfirms += 1; return true; };
      const blockingModal = { ...alert77, id: 'srv-5-int-2', serverInstanceId: 'srv-5' };
      fetchHandler = async (path) => {
        if (path === '/api/session/open') {
          return jsonResp({ status: 'interaction_required', error: 'active dialog', interaction: blockingModal }, 409);
        }
        throw new Error('Unexpected open interaction fetch ' + path);
      };
      await openSheet('Beta.pdf');
      assert.equal(openInteractionConfirms, 0);
      assert.equal(appState.activeInteraction.id, 'srv-5-int-2');
      closeAcrobatModal('srv-5-int-2', 'srv-5');

      // 10. New Character from Template prefers explicit 2024 before v24 fallback,
      //     restores focus on cancel, carries discardTarget on 409, and reaches success state.
      appState.templates = [
        { path: 'templates/MPMB-2014-v24.2.0-Blank.pdf', name: 'MPMB-2014-v24.2.0-Blank.pdf', is_template: true, size_bytes: 100 },
        { path: 'templates/MPMB-2024-Blank.pdf', name: 'MPMB-2024-Blank.pdf', is_template: true, size_bytes: 100 },
      ];
      const openerBtn = element('btn-new-char');
      openerBtn.focus();
      openNewCharModal();
      assert.equal(element('nc-template').value, 'templates/MPMB-2024-Blank.pdf');
      assert.equal(element('new-char-modal').classList.contains('hidden'), false);
      assert.equal(context.document.activeElement, element('nc-name'));
      closeNewCharModal(true);
      assert.equal(element('new-char-modal').classList.contains('hidden'), true);
      assert.equal(context.document.activeElement, openerBtn);

      openNewCharModal();
      const newCalls = [];
      let newConfirms = 0;
      confirmHandler = () => { newConfirms += 1; return true; };
      fetchHandler = async (path, opts) => {
        if (path === '/api/sheets/new') {
          const body = JSON.parse(opts.body);
          newCalls.push(body);
          if (!body.force) {
            return jsonResp({
              status: 'conflict',
              reason: 'unsaved_edits',
              error: 'unsaved edits',
              discardTarget: { sheet: 'Alpha.pdf', sessionId: 'srv-5-s1', revision: 4 },
            }, 409);
          }
          return jsonResp({
            status: 'ok',
            sheet: { path: 'Aelar.pdf', name: 'Aelar.pdf', is_template: false, size_bytes: 100 },
            state: { open: true, serverInstanceId: 'srv-5', sessionId: 'srv-5-s2', stateSeq: 20, path: 'Aelar.pdf', revision: 1, fields: [] },
          });
        }
        if (path === '/api/sheets') {
          return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [], git: null });
        }
        throw new Error('Unexpected template create fetch ' + path);
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'Aelar');
      assert.equal(newConfirms, 1);
      assert.equal(newCalls.length, 2);
      assert.equal(newCalls[0].force, false);
      assert.equal(newCalls[1].force, true);
      assert.deepEqual(newCalls[1].discard, { sheet: 'Alpha.pdf', sessionId: 'srv-5-s1', revision: 4 });
      assert.equal(element('new-char-modal').classList.contains('hidden'), true);
      assert.equal(element('banner').textContent, 'Created and opened Aelar.pdf');
      assert.equal(element('banner').className, 'banner ok');
      assert.equal(element('tab-play').classList.contains('active'), true);
      assert.equal(context.document.activeElement, element('btn-classes'));

      // 11. When creating a new character while another sheet is already open triggers a startup dialog,
      //     completing the dialog switches from Library to Play for the new session.
      element('tab-play').classList.remove('active');
      element('tab-library').classList.add('active');
      const startupInter = { ...alert77, id: 'srv-5-int-99', serverInstanceId: 'srv-5' };
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({ status: 'interaction_required', interaction: startupInter }, 202);
        }
        if (path === '/api/session/interaction/srv-5-int-99') {
          return jsonResp({
            status: 'ok',
            state: { open: true, serverInstanceId: 'srv-5', sessionId: 'srv-5-s3', stateSeq: 21, path: 'Bryn.pdf', revision: 1, fields: [] },
          });
        }
        if (path === '/api/sheets') {
          return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [], git: null });
        }
        throw new Error('Unexpected startup-dialog create fetch ' + path);
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'Bryn');
      assert.equal(appState.activeInteraction.id, 'srv-5-int-99');
      await submitInteraction({ button: 1, checked: false });
      assert.equal(element('tab-play').classList.contains('active'), true);
      assert.equal(element('banner').textContent, 'Loaded Bryn.pdf');

      // 12. Obsolete New Character submission must NOT close a newer modal draft,
      //     switch tabs behind it, or steal focus away from the newer form.
      element('tab-play').classList.remove('active');
      element('tab-library').classList.add('active');
      openNewCharModal();
      element('nc-name').value = 'FirstDraft';
      let resolveFirstCreate = null;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return new Promise((resolve) => {
            resolveFirstCreate = () => resolve(jsonResp({
              status: 'ok',
              sheet: { path: 'FirstDraft.pdf', name: 'FirstDraft.pdf', is_template: false, size_bytes: 100 },
              state: { open: true, serverInstanceId: 'srv-5', sessionId: 'srv-5-s4', stateSeq: 22, path: 'FirstDraft.pdf', revision: 1, fields: [] },
            }));
          });
        }
        if (path === '/api/sheets') {
          return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [], git: null });
        }
        throw new Error('Unexpected obsolete-form create fetch ' + path);
      };
      const firstCreatePromise = createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'FirstDraft');
      assert.ok(resolveFirstCreate, 'first create POST should be in flight');
      // User closes the first modal and opens a fresh one to type a second character draft.
      closeNewCharModal(true);
      openNewCharModal();
      element('nc-name').value = 'SecondDraft';
      assert.equal(context.document.activeElement, element('nc-name'));
      resolveFirstCreate();
      await firstCreatePromise;
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        false,
        'obsolete create response must not close the newly opened modal',
      );
      assert.equal(element('nc-name').value, 'SecondDraft');
      assert.equal(
        context.document.activeElement,
        element('nc-name'),
        'obsolete create response must not steal focus from the newer creation form',
      );
      assert.equal(
        element('tab-library').classList.contains('active'),
        true,
        'obsolete create response must not switch tabs behind the newer form',
      );
      assert.equal(element('tab-play').classList.contains('active'), false);
      closeNewCharModal(false);

      // 13. If another sheet/session becomes active while refreshLibrary() is pending
      //     after createCharacterFromTemplate, stale completion must NOT reset appState.page,
      //     overwrite the banner, switch tabs, or steal focus.
      element('tab-play').classList.remove('active');
      element('tab-sheet').classList.add('active');
      const keepFocusBtn = element('btn-new-char');
      keepFocusBtn.focus();
      let resolveStaleLib = null;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'ok',
            sheet: { path: 'StaleHero.pdf', name: 'StaleHero.pdf', is_template: false, size_bytes: 100 },
            state: { open: true, serverInstanceId: 'srv-5', sessionId: 'srv-5-s5', stateSeq: 23, path: 'StaleHero.pdf', revision: 1, fields: [] },
          });
        }
        if (path === '/api/sheets') {
          return new Promise((resolve) => {
            resolveStaleLib = () => resolve(jsonResp({
              sheets: appState.templates,
              templates: appState.templates,
              characters: [],
              git: null,
            }));
          });
        }
        throw new Error('Unexpected stale-refresh create fetch ' + path);
      };
      openNewCharModal();
      const staleCreatePromise = createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'StaleHero');
      // Wait a microtask tick for /api/sheets/new -> handleActionResponse -> /api/sheets to start.
      await new Promise((r) => setTimeout(r, 0));
      assert.ok(resolveStaleLib, 'refreshLibrary fetch should be pending');
      // While refreshLibrary is pending, another session becomes active on page 3.
      applySessionState({
        open: true,
        serverInstanceId: 'srv-5',
        sessionId: 'srv-5-s6',
        stateSeq: 24,
        path: 'NewerHero.pdf',
        revision: 2,
        pageCount: 6,
        fields: [],
      });
      appState.page = 3;
      element('banner').textContent = 'Loaded NewerHero.pdf';
      element('banner').className = 'banner ok';
      element('tab-play').classList.remove('active');
      element('tab-sheet').classList.add('active');
      keepFocusBtn.focus();
      resolveStaleLib();
      await staleCreatePromise;
      assert.equal(appState.sheet.path, 'NewerHero.pdf');
      assert.equal(appState.sheet.sessionId, 'srv-5-s6');
      assert.equal(appState.page, 3, 'stale create completion must not reset active page');
      assert.equal(element('banner').textContent, 'Loaded NewerHero.pdf');
      assert.equal(element('tab-sheet').classList.contains('active'), true);
      assert.equal(element('tab-play').classList.contains('active'), false);
      assert.equal(context.document.activeElement, keepFocusBtn);

      // 14. Obsolete New Character submission receiving 409 discardTarget after its form
      //     was dismissed / replaced by a newer draft must NOT prompt to discard edits or retry.
      openNewCharModal();
      element('nc-name').value = 'DismissedHero';
      let resolveDismissed409 = null;
      let dismissedCalls = 0;
      let dismissedConfirms = 0;
      confirmHandler = () => { dismissedConfirms += 1; return true; };
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          dismissedCalls += 1;
          return new Promise((resolve) => {
            resolveDismissed409 = () => resolve(jsonResp({
              status: 'conflict',
              code: 'unsaved_edits',
              error: 'unsaved edits on NewerHero.pdf',
              discardTarget: { sheet: 'NewerHero.pdf', sessionId: 'srv-5-s6', revision: 2 },
            }, 409));
          });
        }
        throw new Error('Unexpected dismissed-409 fetch ' + path);
      };
      const dismissedPromise = createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'DismissedHero');
      assert.ok(resolveDismissed409, 'dismissed create POST should be in flight');
      closeNewCharModal(true);
      openNewCharModal();
      element('nc-name').value = 'ActiveReplacementDraft';
      resolveDismissed409();
      await dismissedPromise;
      assert.equal(dismissedConfirms, 0, 'obsolete 409 must not open discard confirm prompt');
      assert.equal(dismissedCalls, 1, 'obsolete 409 must not issue a forced retry');
      assert.equal(element('new-char-modal').classList.contains('hidden'), false);
      assert.equal(element('nc-name').value, 'ActiveReplacementDraft');
      assert.equal(context.document.activeElement, element('nc-name'));
      assert.ok(
        element('banner').textContent.includes('out of date'),
        'obsolete 409 should report that the request is out of date',
      );
      closeNewCharModal(false);

      // 15. When submitInteraction() completes a startup dialog into a new session
      //     while a newer New Character form is open, preserve the new form's tab and focus.
      element('tab-play').classList.remove('active');
      element('tab-library').classList.add('active');
      const startupInter2 = { ...alert77, id: 'srv-5-int-150', serverInstanceId: 'srv-5', stateSeq: 25 };
      let resolveInterReply = null;
      fetchHandler = async (path) => {
        if (path === '/api/session/interaction/srv-5-int-150') {
          return new Promise((resolve) => {
            resolveInterReply = () => resolve(jsonResp({
              status: 'ok',
              state: { open: true, serverInstanceId: 'srv-5', sessionId: 'srv-5-s7', stateSeq: 26, path: 'StartupLater.pdf', revision: 1, fields: [] },
            }));
          });
        }
        if (path === '/api/sheets') {
          return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [], git: null });
        }
        throw new Error('Unexpected startup-focus fetch ' + path);
      };
      openAcrobatInteraction(startupInter2);
      const interSubmitPromise = submitInteraction({ button: 1, checked: false });
      assert.ok(resolveInterReply, 'interaction reply POST should be in flight');
      // User opens a new creation form while the server is finishing the startup reply.
      openNewCharModal();
      element('nc-name').value = 'FreshModalDraft';
      assert.equal(context.document.activeElement, element('nc-name'));
      resolveInterReply();
      await interSubmitPromise;
      assert.equal(appState.sheet.path, 'StartupLater.pdf');
      assert.equal(element('new-char-modal').classList.contains('hidden'), false);
      assert.equal(
        context.document.activeElement,
        element('nc-name'),
        'startup reply must not steal focus from a newer New Character form',
      );
      assert.equal(element('tab-library').classList.contains('active'), true);
      assert.equal(element('tab-play').classList.contains('active'), false);
      closeNewCharModal(false);

      // 16. handlePdfUpload offers overwrite ONLY on already_exists 409, NOT on absent-PDF
      //     sidecar_conflict 409.
      const fakePdf = { arrayBuffer: async () => new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d]) };
      let uploadCalls = [];
      let uploadConfirms = 0;
      confirmHandler = () => { uploadConfirms += 1; return true; };
      fetchHandler = async (path) => {
        uploadCalls.push(path);
        if (path.startsWith('/api/sheets/upload?name=RevDouble.pdf&overwrite=false')) {
          return jsonResp({
            error: 'conflict: destination sidecar RevDouble.pdf.state.json belongs to another existing sheet',
            code: 'sidecar_conflict',
          }, 409);
        }
        if (path.startsWith('/api/sheets/upload?name=Existing.pdf&overwrite=false')) {
          return jsonResp({
            error: 'sheet already exists: Existing.pdf (pass overwrite=true to replace)',
            code: 'already_exists',
          }, 409);
        }
        if (path.startsWith('/api/sheets/upload?name=Existing.pdf&overwrite=true')) {
          return jsonResp({ sheet: { path: 'Existing.pdf' } }, 201);
        }
        if (path === '/api/sheets') {
          return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [], git: null });
        }
        throw new Error('Unexpected upload fetch ' + path);
      };
      await handlePdfUpload(fakePdf, 'RevDouble.pdf', 'RevDouble.pdf');
      assert.equal(uploadConfirms, 0, 'sidecar_conflict 409 must not offer overwrite prompt');
      assert.equal(uploadCalls.length, 1, 'sidecar_conflict 409 must not retry overwrite=true');
      assert.ok(element('banner').textContent.includes('belongs to another existing sheet'));

      uploadCalls = [];
      await handlePdfUpload(fakePdf, 'Existing.pdf', 'Existing.pdf');
      assert.equal(uploadConfirms, 1, 'already_exists 409 must offer overwrite prompt');
      assert.ok(uploadCalls.some((p) => p.includes('overwrite=true')));

      // 17. A late creation/state reply arriving after a newer Acrobat prompt was opened
      //     must NOT dismiss or retire that prompt (both for duplicate stateSeq and when
      //     the late reply has stateSeq < activeInteraction.stateSeq).
      applySessionState({
        open: true,
        serverInstanceId: 'srv-5',
        sessionId: 'srv-5-s8',
        stateSeq: 30,
        path: 'CreatedA.pdf',
        revision: 1,
        fields: [],
      });
      const newerPrompt = { ...alert77, id: 'srv-5-int-200', serverInstanceId: 'srv-5', stateSeq: 31 };
      openAcrobatInteraction(newerPrompt);
      assert.equal(appState.activeInteraction.id, 'srv-5-int-200');
      // 17a: Duplicate HTTP replay of stateSeq 30 with activeInteraction=null must NOT close srv-5-int-200.
      applySessionState({
        open: true,
        serverInstanceId: 'srv-5',
        sessionId: 'srv-5-s8',
        stateSeq: 30,
        path: 'CreatedA.pdf',
        revision: 1,
        fields: [],
      });
      assert.equal(
        appState.activeInteraction && appState.activeInteraction.id,
        'srv-5-int-200',
        'duplicate stateSeq reply must not dismiss newer Acrobat prompt',
      );
      // 17b: Even if stateSeq 30 arrives when lastStateSeq was behind (e.g. missed WS state_updated),
      //      stateSeq 30 < activeInteraction.stateSeq (31) must NOT dismiss srv-5-int-200.
      appState.lastStateSeq = 29;
      applySessionState({
        open: true,
        serverInstanceId: 'srv-5',
        sessionId: 'srv-5-s8',
        stateSeq: 30,
        path: 'CreatedA.pdf',
        revision: 1,
        fields: [],
      });
      assert.equal(
        appState.activeInteraction && appState.activeInteraction.id,
        'srv-5-int-200',
        'earlier-sequenced state reply must not dismiss newer Acrobat prompt',
      );
      // 17c: A genuinely newer state snapshot (stateSeq 32 > 31) with no activeInteraction DOES close it.
      applySessionState({
        open: true,
        serverInstanceId: 'srv-5',
        sessionId: 'srv-5-s8',
        stateSeq: 32,
        path: 'CreatedA.pdf',
        revision: 2,
        fields: [],
      });
      assert.equal(appState.activeInteraction, null);

      // 18: Server restart / instance switch clears old-server prompts even when the new
      // server starts at a lower stateSeq (e.g. srv-5 prompt at 50 -> srv-6 state at 1),
      // while still protecting newer same-server prompts against delayed snapshots.
      openAcrobatInteraction({
        id: 'srv-5-int-50',
        serverInstanceId: 'srv-5',
        stateSeq: 50,
        kind: 'alert',
        request: { cTitle: 'Old Server Prompt', cMsg: 'Before restart' },
      });
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-5-int-50');
      assert.equal(
        applySessionState({
          open: true,
          serverInstanceId: 'srv-6',
          sessionId: 'srv-6-s1',
          stateSeq: 1,
          path: 'CreatedA.pdf',
          revision: 1,
          fields: [],
        }),
        true,
      );
      assert.equal(
        appState.activeInteraction,
        null,
        'prompt from retired server instance must be cleared on instance switch',
      );
      assert.equal(
        appState.retiredServerInstanceIds.has('srv-5'),
        true,
        'previous server instance must be marked retired',
      );
      // Delayed busy snapshot from retired server srv-5 must be rejected.
      assert.equal(
        applySessionState({
          open: true,
          busy: true,
          serverInstanceId: 'srv-5',
          stateSeq: 51,
          activeInteraction: {
            id: 'srv-5-int-51',
            serverInstanceId: 'srv-5',
            stateSeq: 51,
            kind: 'alert',
            request: { cTitle: 'Zombie Prompt', cMsg: 'Retired server' },
          },
        }),
        false,
      );
      assert.equal(appState.activeInteraction, null);

      // 19: Delayed busy snapshot on the SAME server instance must never replace or retire
      // a newer displayed Acrobat prompt, while duplicate delivery of the same prompt still works.
      openAcrobatInteraction({
        id: 'srv-6-int-20',
        serverInstanceId: 'srv-6',
        stateSeq: 20,
        kind: 'alert',
        request: { cTitle: 'Prompt B', cMsg: 'Newer active prompt' },
      });
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-6-int-20');
      assert.equal(
        applySessionState({
          open: true,
          busy: true,
          serverInstanceId: 'srv-6',
          stateSeq: 10,
          activeInteraction: {
            id: 'srv-6-int-10',
            serverInstanceId: 'srv-6',
            stateSeq: 10,
            kind: 'alert',
            request: { cTitle: 'Prompt A', cMsg: 'Stale busy prompt' },
          },
        }),
        false,
        'delayed busy snapshot older than active prompt must be ignored',
      );
      assert.equal(
        appState.activeInteraction && appState.activeInteraction.id,
        'srv-6-int-20',
        'newer prompt B must remain displayed',
      );
      assert.equal(
        appState.retiredInteractionKeys.has('srv-6:srv-6-int-20'),
        false,
        'newer prompt B must NOT be retired by delayed older busy snapshot',
      );
      // Direct openAcrobatInteraction with older same-server prompt also refuses to replace B.
      assert.equal(
        openAcrobatInteraction({
          id: 'srv-6-int-10',
          serverInstanceId: 'srv-6',
          stateSeq: 10,
          kind: 'alert',
          request: { cTitle: 'Prompt A', cMsg: 'Stale direct prompt' },
        }),
        false,
      );
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-6-int-20');
      // Redelivery of prompt B itself (same key) is still accepted cleanly.
      assert.equal(
        applySessionState({
          open: true,
          busy: true,
          serverInstanceId: 'srv-6',
          stateSeq: 20,
          activeInteraction: {
            id: 'srv-6-int-20',
            serverInstanceId: 'srv-6',
            stateSeq: 20,
            kind: 'alert',
            request: { cTitle: 'Prompt B', cMsg: 'Newer active prompt' },
          },
        }),
        true,
      );
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-6-int-20');
      // Same-server delayed open snapshot (stateSeq 19 < 20) still keeps prompt B open.
      applySessionState({
        open: true,
        serverInstanceId: 'srv-6',
        sessionId: 'srv-6-s1',
        stateSeq: 19,
        path: 'CreatedA.pdf',
        revision: 2,
        fields: [],
      });
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-6-int-20');
      // Same-server genuinely newer open snapshot (stateSeq 21 > 20) closes prompt B.
      applySessionState({
        open: true,
        serverInstanceId: 'srv-6',
        sessionId: 'srv-6-s1',
        stateSeq: 21,
        path: 'CreatedA.pdf',
        revision: 3,
        fields: [],
      });
      assert.equal(appState.activeInteraction, null);

      // 20: Restart ordering — client has lastServerInstanceId = srv-6 and no active modal,
      // receives an authoritative interaction from new server srv-7 BEFORE srv-7's first state
      // snapshot, then a delayed state snapshot from old server srv-6 arrives.
      // Adopting srv-7 on interaction delivery must retire srv-6 so delayed state from srv-6
      // is rejected and NEVER retires srv-7 or dismisses srv-7's prompt; subsequent srv-7
      // state and answering srv-7's prompt must succeed cleanly.
      assert.equal(appState.lastServerInstanceId, 'srv-6');
      assert.equal(appState.activeInteraction, null);
      assert.equal(
        openAcrobatInteraction(
          {
            id: 'srv-7-int-2',
            serverInstanceId: 'srv-7',
            stateSeq: 2,
            kind: 'alert',
            request: { cTitle: 'Server B Prompt', cMsg: 'Arrived over WS before B state' },
          },
          { allowAdoptNewInstance: true },
        ),
        true,
      );
      assert.equal(appState.lastServerInstanceId, 'srv-7');
      assert.equal(appState.retiredServerInstanceIds.has('srv-6'), true);
      assert.equal(appState.retiredServerInstanceIds.has('srv-7'), false);
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-7-int-2');

      // Delayed GET /api/session/state from old server srv-6 must be rejected without retiring srv-7.
      assert.equal(
        applySessionState({
          open: true,
          serverInstanceId: 'srv-6',
          sessionId: 'srv-6-s1',
          stateSeq: 22,
          path: 'CreatedA.pdf',
          revision: 4,
          fields: [],
        }),
        false,
        'delayed state from retired server srv-6 must be ignored',
      );
      assert.equal(
        appState.retiredServerInstanceIds.has('srv-7'),
        false,
        'delayed srv-6 state must NEVER retire new server srv-7',
      );
      assert.equal(
        appState.activeInteraction && appState.activeInteraction.id,
        'srv-7-int-2',
        'delayed srv-6 state must NOT close srv-7 prompt',
      );

      // Subsequent legitimate state snapshot from srv-7 (stateSeq 1 < prompt 2) applies and keeps prompt open.
      assert.equal(
        applySessionState({
          open: true,
          serverInstanceId: 'srv-7',
          sessionId: 'srv-7-s1',
          stateSeq: 1,
          path: 'ServerB.pdf',
          revision: 1,
          fields: [],
        }),
        true,
      );
      assert.equal(appState.sheet && appState.sheet.path, 'ServerB.pdf');
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-7-int-2');

      // Answering srv-7's prompt succeeds and applies srv-7's post-prompt state (stateSeq 3).
      let answeredSrv7 = false;
      fetchHandler = async (path, opts) => {
        if (path === '/api/session/interaction/srv-7-int-2') {
          const body = JSON.parse(opts.body);
          assert.equal(body.button, 1);
          answeredSrv7 = true;
          return jsonResp({
            status: 'ok',
            state: {
              open: true,
              serverInstanceId: 'srv-7',
              sessionId: 'srv-7-s1',
              stateSeq: 3,
              path: 'ServerB.pdf',
              revision: 2,
              fields: [],
            },
          });
        }
        if (path === '/api/sheets') {
          return jsonResp({ sheets: [], templates: [], characters: [], git: null });
        }
        return jsonResp({ status: 'ok' });
      };
      await submitInteraction({ button: 1 });
      assert.equal(answeredSrv7, true, 'srv-7 prompt answer must be submitted');
      assert.equal(appState.activeInteraction, null);
      assert.equal(appState.sheet && appState.sheet.sessionId, 'srv-7-s1');
      assert.equal(appState.lastStateSeq, 3);

      // 21: Direct HTTP `handleActionResponse` interaction ordering and instance protection:
      // 21a: Stale same-instance HTTP interaction (stateSeq 2 < lastStateSeq 3) must be rejected.
      assert.equal(
        await handleActionResponse({
          status: 'interaction_required',
          interaction: {
            id: 'srv-7-int-stale',
            serverInstanceId: 'srv-7',
            stateSeq: 2,
            kind: 'alert',
            request: { cTitle: 'Stale HTTP', cMsg: 'Below watermark' },
          },
        }),
        false,
        'stale direct HTTP interaction below same-instance lastStateSeq must be rejected',
      );
      assert.equal(appState.activeInteraction, null);

      // 21b: Equal same-instance stateSeq (3 === 3) is still accepted.
      assert.equal(
        await handleActionResponse({
          status: 'interaction_required',
          interaction: {
            id: 'srv-7-int-eq',
            serverInstanceId: 'srv-7',
            stateSeq: 3,
            kind: 'alert',
            request: { cTitle: 'Current HTTP', cMsg: 'Equal to watermark' },
          },
        }),
        true,
      );
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-7-int-eq');

      // 21c: Delayed HTTP interaction from an unobserved old server instance (`srv-unseen-old`)
      // must NOT retire the current authoritative server (`srv-7`) or close its prompt.
      // It triggers a fresh recovery session read which sees live `srv-7`.
      fetchHandler = async (path) => {
        if (path === '/api/session/state') {
          return jsonResp({
            open: true,
            busy: true,
            serverInstanceId: 'srv-7',
            stateSeq: 3,
            activeInteraction: {
              id: 'srv-7-int-eq',
              serverInstanceId: 'srv-7',
              stateSeq: 3,
              kind: 'alert',
              request: { cTitle: 'Current HTTP', cMsg: 'Equal to watermark' },
            },
          });
        }
        return jsonResp({ status: 'ok' });
      };
      assert.equal(
        await handleActionResponse({
          status: 'interaction_required',
          interaction: {
            id: 'unseen-int-1',
            serverInstanceId: 'srv-unseen-old',
            stateSeq: 99,
            kind: 'alert',
            request: { cTitle: 'Stopped Server', cMsg: 'Delayed HTTP from unobserved instance' },
          },
        }),
        false,
        'HTTP interaction from unobserved instance must not retire current instance',
      );
      await Promise.resolve();
      await Promise.resolve();
      assert.equal(appState.lastServerInstanceId, 'srv-7');
      assert.equal(appState.retiredServerInstanceIds.has('srv-7'), false);
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-7-int-eq');
      closeAcrobatModal();

      // 22: Cancelling New Character modal after `renderSheets()` detaches the template-row
      // opener button restores focus to the replacement row's `+ New` button (or `#btn-new-char`
      // if that template is no longer listed).
      appState.templates = [
        { path: 'templates/MPMB-2024-Blank.pdf', name: 'MPMB-2024-Blank.pdf', size_bytes: 1024, is_template: true },
      ];
      appState.characters = [];
      renderSheets();
      const firstRowBtns = element('templates-list').querySelectorAll('button');
      assert.equal(firstRowBtns.length, 1);
      const origRowBtn = firstRowBtns[0];
      assert.equal(origRowBtn.dataset.templatePath, 'templates/MPMB-2024-Blank.pdf');
      origRowBtn.focus();
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      // Refreshing Library replaces the row DOM, detaching `origRowBtn`.
      renderSheets();
      assert.equal(origRowBtn.isConnected, false);
      const replacementRowBtn = element('templates-list').querySelectorAll('button')[0];
      assert.notEqual(replacementRowBtn, origRowBtn);
      assert.equal(replacementRowBtn.isConnected, true);
      closeNewCharModal(true);
      assert.equal(
        context.document.activeElement,
        replacementRowBtn,
        'cancelling after Library refresh must focus the replacement template row + New button',
      );
      // If the template itself is removed before cancelling, fall back to `#btn-new-char`.
      replacementRowBtn.focus();
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      appState.templates = [];
      renderSheets();
      assert.equal(replacementRowBtn.isConnected, false);
      closeNewCharModal(true);
      assert.equal(
        context.document.activeElement,
        element('btn-new-char'),
        'cancelling when template row no longer exists must fall back to #btn-new-char',
      );

      // 23: Delayed HTTP `refreshSession()` from an UNOBSERVED server instance (`srv-8-unseen`)
      // must NOT retire a newer authoritative WebSocket server instance (`srv-9-live`).
      connectWs();
      const wsLive = sockets[sockets.length - 1];
      wsLive.readyState = MockWebSocket.OPEN;
      wsLive.onopen();
      let resolveDelayedUnseenRead;
      fetchHandler = (path) => {
        if (path === '/api/session/state') {
          return new Promise((resolve) => { resolveDelayedUnseenRead = resolve; });
        }
        return Promise.resolve(jsonResp({ status: 'ok' }));
      };
      const pendingUnseenRefresh = refreshSession();
      // While the HTTP fetch to unobserved `srv-8-unseen` is still in flight, WS
      // establishes `srv-9-live` as authoritative (retiring `srv-7`, NOT `srv-8-unseen`).
      wsLive.onmessage({
        data: JSON.stringify({
          type: 'state_updated',
          state: {
            open: true,
            serverInstanceId: 'srv-9-live',
            sessionId: 'srv-9-s1',
            stateSeq: 1,
            path: 'LiveC.pdf',
            revision: 1,
            fields: [],
          },
        }),
      });
      assert.equal(appState.lastServerInstanceId, 'srv-9-live');
      assert.equal(appState.retiredServerInstanceIds.has('srv-8-unseen'), false);
      // Now delayed HTTP response from unobserved `srv-8-unseen` resolves: must be ignored!
      resolveDelayedUnseenRead(jsonResp({
        open: true,
        serverInstanceId: 'srv-8-unseen',
        sessionId: 'srv-8-s1',
        stateSeq: 5,
        path: 'StaleB.pdf',
        revision: 1,
        fields: [],
      }));
      await pendingUnseenRefresh;
      assert.equal(
        appState.lastServerInstanceId,
        'srv-9-live',
        'delayed HTTP session response from unobserved server must not displace authoritative WS instance',
      );
      assert.equal(
        appState.retiredServerInstanceIds.has('srv-9-live'),
        false,
        'authoritative WS server instance must NEVER be retired by delayed HTTP response',
      );
      assert.equal(appState.sheet && appState.sheet.path, 'LiveC.pdf');
      // Subsequent WS updates from `srv-9-live` continue applying cleanly.
      wsLive.onmessage({
        data: JSON.stringify({
          type: 'state_updated',
          state: {
            open: true,
            serverInstanceId: 'srv-9-live',
            sessionId: 'srv-9-s1',
            stateSeq: 2,
            path: 'LiveC.pdf',
            revision: 2,
            fields: [],
          },
        }),
      });
      assert.equal(appState.lastStateSeq, 2);

      // 24: Prompt recovery when WS is unavailable and server restarts (srv-9-live -> srv-10-no-ws):
      // 24a: Mismatched HTTP 202 triggers fresh session read which discovers and opens srv-10's prompt.
      wsLive.close();
      wsLive.onclose();
      assert.equal(wsLive.readyState, MockWebSocket.CLOSED);
      assert.equal(appState.wsConnected, false);
      let recoveryStateReads = 0;
      fetchHandler = async (path) => {
        if (path === '/api/session/state') {
          recoveryStateReads += 1;
          return jsonResp({
            open: true,
            busy: true,
            serverInstanceId: 'srv-10-no-ws',
            stateSeq: 1,
            activeInteraction: {
              id: 'srv-10-int-1',
              serverInstanceId: 'srv-10-no-ws',
              stateSeq: 1,
              kind: 'alert',
              request: { cTitle: 'Recovered Prompt', cMsg: 'Recovered via fresh session read' },
            },
          });
        }
        return jsonResp({ status: 'ok' });
      };
      const directHandled = await handleActionResponse({
        status: 'interaction_required',
        interaction: {
          id: 'srv-10-int-1',
          serverInstanceId: 'srv-10-no-ws',
          stateSeq: 1,
          kind: 'alert',
          request: { cTitle: 'Recovered Prompt', cMsg: 'Direct HTTP 202' },
        },
      });
      async function flushMicrotasks() {
        for (let i = 0; i < 10; i += 1) {
          await Promise.resolve();
        }
      }
      assert.equal(directHandled, false, 'mismatched direct HTTP action response must still return false');
      await flushMicrotasks();
      assert.equal(recoveryStateReads, 1, 'mismatched HTTP interaction must start fresh session read');
      assert.equal(appState.lastServerInstanceId, 'srv-10-no-ws');
      assert.equal(appState.retiredServerInstanceIds.has('srv-9-live'), true);
      assert.equal(
        appState.activeInteraction && appState.activeInteraction.id,
        'srv-10-int-1',
        'fresh session read must recover and display the live prompt when WS is unavailable',
      );
      closeAcrobatModal();

      // 24b: If a newer authoritative WS event from `srv-11-ws` supersedes the recovery read
      // while it is in flight, the stale recovery read from `srv-10b-stale` must be ignored.
      let resolveSupersededRecovery;
      fetchHandler = (path) => {
        if (path === '/api/session/state') {
          return new Promise((resolve) => { resolveSupersededRecovery = resolve; });
        }
        return Promise.resolve(jsonResp({ status: 'ok' }));
      };
      assert.equal(
        await handleActionResponse({
          status: 'interaction_required',
          interaction: {
            id: 'srv-10b-int-1',
            serverInstanceId: 'srv-10b-stale',
            stateSeq: 1,
            kind: 'alert',
            request: { cTitle: 'Stale Recovery', cMsg: 'Should be superseded by WS' },
          },
        }),
        false,
      );
      // WS reconnects on a NEW replacement socket and delivers authoritative state from
      // `srv-11-ws` before the recovery read returns.
      connectWs();
      const wsRecovered = sockets[sockets.length - 1];
      assert.notEqual(wsRecovered, wsLive, 'reconnect must create a replacement WebSocket');
      assert.equal(appState.ws, wsRecovered, 'replacement socket must become active appState.ws');
      wsRecovered.readyState = MockWebSocket.OPEN;
      // Stale events on the retired socket must be ignored once replaced.
      wsLive.onmessage({
        data: JSON.stringify({
          type: 'state_updated',
          state: {
            open: true,
            path: 'StaleSocket.pdf',
            serverInstanceId: 'srv-99-stale-sock',
            sessionId: 'srv-99-s1',
            stateSeq: 1,
            revision: 1,
            fields: [],
          },
        }),
      });
      assert.notEqual(appState.lastServerInstanceId, 'srv-99-stale-sock');
      wsRecovered.onmessage({
        data: JSON.stringify({
          type: 'state_updated',
          state: {
            open: true,
            serverInstanceId: 'srv-11-ws',
            sessionId: 'srv-11-s1',
            stateSeq: 1,
            path: 'WsAuthoritative.pdf',
            revision: 1,
            fields: [],
          },
        }),
      });
      assert.equal(appState.lastServerInstanceId, 'srv-11-ws');
      resolveSupersededRecovery(jsonResp({
        open: true,
        busy: true,
        serverInstanceId: 'srv-10b-stale',
        stateSeq: 1,
        activeInteraction: {
          id: 'srv-10b-int-1',
          serverInstanceId: 'srv-10b-stale',
          stateSeq: 1,
          kind: 'alert',
          request: { cTitle: 'Stale Recovery', cMsg: 'Must be ignored' },
        },
      }));
      await flushMicrotasks();
      assert.equal(appState.lastServerInstanceId, 'srv-11-ws');
      assert.equal(appState.retiredServerInstanceIds.has('srv-11-ws'), false);
      assert.equal(appState.activeInteraction, null);

      // 25: Rejected create 409 carrying an obsolete/already-cleared prompt must keep the
      // New Character form open with the user's draft intact and invite a retry.
      appState.templates = [
        { path: 'templates/MPMB-2024-Blank.pdf', name: 'MPMB-2024-Blank.pdf', size_bytes: 1024, is_template: true },
      ];
      // Retire `srv-11-int-old` via WS clear before the 409 arrives.
      wsRecovered.onmessage({
        data: JSON.stringify({
          type: 'interaction_requested',
          interaction: {
            id: 'srv-11-int-old',
            serverInstanceId: 'srv-11-ws',
            stateSeq: 2,
            kind: 'alert',
            request: { cTitle: 'Blocking', cMsg: 'Soon cleared' },
          },
        }),
      });
      wsRecovered.onmessage({
        data: JSON.stringify({
          type: 'interaction_cleared',
          id: 'srv-11-int-old',
          serverInstanceId: 'srv-11-ws',
        }),
      });
      assert.equal(appState.activeInteraction, null);
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'Thalia Draft';
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp(
            {
              error: 'active interaction',
              status: 'interaction_required',
              interaction: {
                id: 'srv-11-int-old',
                serverInstanceId: 'srv-11-ws',
                stateSeq: 2,
                kind: 'alert',
                request: { cTitle: 'Blocking', cMsg: 'Already cleared' },
              },
            },
            409,
          );
        }
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'Thalia Draft');
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        false,
        'obsolete 409 prompt must keep New Character modal open',
      );
      assert.equal(
        element('nc-name').value,
        'Thalia Draft',
        'obsolete 409 prompt must preserve user draft name',
      );
      assert.match(
        element('banner').textContent,
        /retry/i,
        'banner must inform the user they can retry',
      );
      closeNewCharModal(false);

      // 26a: Adopting a new server via a busy snapshot must immediately invalidate the
      // retired server's displayed sheet AND PDF image/overlay/pending page load, while
      // same-server dialogs preserve them; clearing the startup prompt refreshes full state
      // with a real full-state server response.
      assert.equal(appState.sheet && appState.sheet.path, 'WsAuthoritative.pdf');
      fetchHandler = async (path) => {
        if (path.includes('/widgets')) {
          return jsonResp({
            pageSize: [612, 792],
            widgets: [{ name: 'OldWidget', type: 'text', rect: [10, 10, 100, 30] }],
          });
        }
        return jsonResp({ status: 'ok' });
      };
      await loadPdfPage();
      assert.match(element('pdf-img').src, /WsAuthoritative\.pdf/);
      assert.equal(appState.pageWidgets.length, 1);
      assert.equal(element('pdf-overlay').children.length, 1);

      // Same-server dialog keeps both the displayed sheet AND the PDF view intact.
      wsRecovered.onmessage({
        data: JSON.stringify({
          type: 'interaction_requested',
          interaction: {
            id: 'srv-11-int-same',
            serverInstanceId: 'srv-11-ws',
            stateSeq: 5,
            kind: 'alert',
            request: { cTitle: 'Same Server', cMsg: 'Keep sheet and PDF' },
          },
        }),
      });
      assert.equal(appState.sheet && appState.sheet.path, 'WsAuthoritative.pdf');
      assert.match(element('pdf-img').src, /WsAuthoritative\.pdf/);
      assert.equal(element('pdf-overlay').children.length, 1);
      wsRecovered.onmessage({
        data: JSON.stringify({
          type: 'interaction_cleared',
          id: 'srv-11-int-same',
          serverInstanceId: 'srv-11-ws',
        }),
      });
      assert.equal(appState.sheet && appState.sheet.path, 'WsAuthoritative.pdf');
      assert.match(element('pdf-img').src, /WsAuthoritative\.pdf/);
      assert.equal(element('pdf-overlay').children.length, 1);

      // Start an in-flight PDF widgets request for srv-11-ws that will resolve LATE
      // after srv-11-ws has been retired by srv-12-busy.
      let resolveLateWidgets;
      fetchHandler = async (path) => {
        if (path.includes('/widgets')) {
          return new Promise((resolve) => { resolveLateWidgets = resolve; });
        }
        return jsonResp({ status: 'ok' });
      };
      const latePdfLoadPromise = loadPdfPage();
      assert.match(element('pdf-img').src, /WsAuthoritative\.pdf/);

      // Server restarts from `srv-11-ws` to `srv-12-busy` waiting on a startup dialog.
      wsRecovered.close();
      wsRecovered.onclose();
      assert.equal(wsRecovered.readyState, MockWebSocket.CLOSED);
      let postClearRefreshes = 0;
      fetchHandler = async (path) => {
        if (path === '/api/session/state') {
          postClearRefreshes += 1;
          if (postClearRefreshes === 1) {
            return jsonResp({
              open: true,
              busy: true,
              serverInstanceId: 'srv-12-busy',
              stateSeq: 1,
              activeInteraction: {
                id: 'srv-12-int-1',
                serverInstanceId: 'srv-12-busy',
                stateSeq: 1,
                kind: 'alert',
                request: { cTitle: 'Startup Prompt', cMsg: 'Busy on restart' },
              },
            });
          }
          // Real post-clear full-state response emitted by server once prompt clears.
          return jsonResp({
            open: true,
            serverInstanceId: 'srv-12-busy',
            sessionId: 'srv-12-s1',
            stateSeq: 2,
            path: 'RecoveredAfterClear.pdf',
            revision: 1,
            fields: [],
          });
        }
        return jsonResp({ status: 'ok' });
      };
      await refreshSession();
      assert.equal(appState.lastServerInstanceId, 'srv-12-busy');
      assert.equal(
        appState.sheet,
        null,
        'retiring srv-11-ws via busy snapshot must invalidate retired sheet immediately',
      );
      assert.equal(
        element('pdf-img').src,
        '',
        'retiring srv-11-ws must clear the retired PDF image immediately',
      );
      assert.equal(appState.pageWidgets.length, 0);
      assert.equal(element('pdf-overlay').children.length, 0);
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-12-int-1');

      // Late widget payload from retired srv-11-ws resolves now and MUST be ignored.
      resolveLateWidgets(
        jsonResp({
          pageSize: [612, 792],
          widgets: [{ name: 'StaleRetiredWidget', type: 'text', rect: [20, 20, 120, 40] }],
        }),
      );
      await latePdfLoadPromise;
      assert.equal(
        appState.pageWidgets.length,
        0,
        'late widget payload from retired server must not repopulate pageWidgets',
      );
      assert.equal(
        element('pdf-overlay').children.length,
        0,
        'late widget payload from retired server must not repopulate pdf-overlay',
      );

      // Another client answers the startup prompt: server broadcasts interaction_cleared.
      connectWs();
      const wsBusy = sockets[sockets.length - 1];
      assert.notEqual(wsBusy, wsRecovered);
      assert.equal(appState.ws, wsBusy);
      wsBusy.readyState = MockWebSocket.OPEN;
      wsBusy.onmessage({
        data: JSON.stringify({
          type: 'interaction_cleared',
          id: 'srv-12-int-1',
          serverInstanceId: 'srv-12-busy',
        }),
      });
      await flushMicrotasks();
      assert.equal(
        postClearRefreshes,
        2,
        'clearing a startup prompt after busy-snapshot instance adoption must refresh full session',
      );
      assert.equal(
        appState.sheet && appState.sheet.path,
        'RecoveredAfterClear.pdf',
        'post-clear full-state refresh must populate the live server session',
      );
      assert.equal(appState.pendingSessionRefreshInstanceId, null);

      // 26b: If the first post-clear GET fails (e.g. HTTP 500), the pending recovery marker
      // must remain armed so a subsequent startup `error` (without `state_updated`) retries,
      // while concurrent error triggers deduplicate in-flight reads.
      wsBusy.close();
      wsBusy.onclose();
      let failedRecoveryCalls = 0;
      let resolveSecondRecovery;
      fetchHandler = async (path) => {
        if (path === '/api/session/state') {
          failedRecoveryCalls += 1;
          if (failedRecoveryCalls === 1) {
            return jsonResp({
              open: true,
              busy: true,
              serverInstanceId: 'srv-12b-busy',
              stateSeq: 1,
              activeInteraction: {
                id: 'srv-12b-int-1',
                serverInstanceId: 'srv-12b-busy',
                stateSeq: 1,
                kind: 'alert',
                request: { cTitle: 'Startup Fail Prompt', cMsg: 'Will fail after clear' },
              },
            });
          }
          if (failedRecoveryCalls === 2) {
            return jsonResp({ error: 'transient state read failure' }, 500);
          }
          return new Promise((resolve) => { resolveSecondRecovery = resolve; });
        }
        return jsonResp({ status: 'ok' });
      };
      await refreshSession();
      assert.equal(appState.lastServerInstanceId, 'srv-12b-busy');
      assert.equal(appState.sheet, null);
      assert.equal(appState.pendingSessionRefreshInstanceId, 'srv-12b-busy');

      connectWs();
      const wsBusyB = sockets[sockets.length - 1];
      assert.notEqual(wsBusyB, wsBusy);
      wsBusyB.readyState = MockWebSocket.OPEN;
      wsBusyB.onmessage({
        data: JSON.stringify({
          type: 'interaction_cleared',
          id: 'srv-12b-int-1',
          serverInstanceId: 'srv-12b-busy',
        }),
      });
      await flushMicrotasks();
      assert.equal(failedRecoveryCalls, 2);
      assert.equal(
        appState.pendingSessionRefreshInstanceId,
        'srv-12b-busy',
        'failed post-clear GET must keep pendingSessionRefreshInstanceId armed',
      );
      // Startup error arrives without state_updated: starts recovery GET #3; a second
      // simultaneous error while GET #3 is in flight must deduplicate (not spawn GET #4).
      wsBusyB.onmessage({
        data: JSON.stringify({
          type: 'error',
          message: 'startup script failed',
        }),
      });
      wsBusyB.onmessage({
        data: JSON.stringify({
          type: 'error',
          message: 'startup script failed again',
        }),
      });
      await flushMicrotasks();
      assert.equal(
        failedRecoveryCalls,
        3,
        'simultaneous startup errors must deduplicate the in-flight recovery GET',
      );
      resolveSecondRecovery(
        jsonResp({
          open: true,
          serverInstanceId: 'srv-12b-busy',
          sessionId: 'srv-12b-s1',
          stateSeq: 2,
          path: 'RecoveredAfterError.pdf',
          revision: 1,
          fields: [],
        }),
      );
      await flushMicrotasks();
      assert.equal(
        failedRecoveryCalls,
        3,
        'once final state is accepted, queued retry flag must not fire an extra GET',
      );
      assert.equal(appState.sheet && appState.sheet.path, 'RecoveredAfterError.pdf');
      assert.equal(appState.pendingSessionRefreshInstanceId, null);

      // 27a: A 409 interaction_required carrying an unverified restarted server's prompt
      // must keep the New Character draft open and show a neutral checking message (NOT claim
      // the blocking dialog already closed) when recovery finds NO prompt, without retiring WS.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'Vex Draft';
      let unverifiedRecoveryCalls = 0;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new' || path === '/api/session/open') {
          return jsonResp(
            {
              error: 'active interaction',
              status: 'interaction_required',
              interaction: {
                id: 'srv-13-int-1',
                serverInstanceId: 'srv-13-unverified',
                stateSeq: 1,
                kind: 'alert',
                request: { cTitle: 'Live Prompt', cMsg: 'Unverified new server' },
              },
            },
            409,
          );
        }
        if (path === '/api/session/state') {
          unverifiedRecoveryCalls += 1;
          return jsonResp({
            open: true,
            serverInstanceId: 'srv-12b-busy',
            sessionId: 'srv-12b-s1',
            stateSeq: 2,
            path: 'RecoveredAfterError.pdf',
            revision: 1,
            fields: [],
          });
        }
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'Vex Draft');
      await flushMicrotasks();
      assert.equal(element('new-char-modal').classList.contains('hidden'), false);
      assert.equal(element('nc-name').value, 'Vex Draft');
      assert.equal(unverifiedRecoveryCalls, 1);
      assert.equal(appState.lastServerInstanceId, 'srv-12b-busy');
      assert.equal(appState.retiredServerInstanceIds.has('srv-12b-busy'), false);
      assert.doesNotMatch(
        element('banner').textContent,
        /already closed/i,
        'unverified restarted-server 409 on create must NOT falsely claim the blocking dialog already closed',
      );
      assert.match(element('banner').textContent, /checking server session/i);

      // 27b: When WS is down and recovery GET confirms a LIVE prompt on the restarted server,
      // the Acrobat modal must open unobstructed (New Character modal temporarily hidden while
      // preserving draft values), then restore the New Character draft and focus once cleared.
      wsBusyB.close();
      wsBusyB.onclose();
      let livePromptRecoveryCalls = 0;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp(
            {
              error: 'active interaction',
              status: 'interaction_required',
              interaction: {
                id: 'srv-13-live-int-1',
                serverInstanceId: 'srv-13-live',
                stateSeq: 1,
                kind: 'alert',
                request: { cTitle: 'Live Restart Prompt', cMsg: 'Must be clickable above draft' },
              },
            },
            409,
          );
        }
        if (path === '/api/session/state') {
          livePromptRecoveryCalls += 1;
          if (livePromptRecoveryCalls === 1) {
            return jsonResp({
              open: true,
              busy: true,
              serverInstanceId: 'srv-13-live',
              stateSeq: 1,
              activeInteraction: {
                id: 'srv-13-live-int-1',
                serverInstanceId: 'srv-13-live',
                stateSeq: 1,
                kind: 'alert',
                request: { cTitle: 'Live Restart Prompt', cMsg: 'Must be clickable above draft' },
              },
            });
          }
          return jsonResp({
            open: true,
            serverInstanceId: 'srv-13-live',
            sessionId: 'srv-13-s1',
            stateSeq: 2,
            path: 'PostPrompt.pdf',
            revision: 1,
            fields: [],
          });
        }
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'Vex Draft');
      await flushMicrotasks();
      assert.equal(appState.lastServerInstanceId, 'srv-13-live');
      assert.equal(
        element('acrobat-modal').classList.contains('hidden'),
        false,
        'confirmed live prompt must be visible',
      );
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        true,
        'New Character modal must be temporarily hidden so it does not cover the Acrobat prompt',
      );
      assert.equal(element('nc-name').value, 'Vex Draft', 'draft values must stay preserved while suspended');
      // Clearing the Acrobat prompt restores the suspended New Character draft and focus.
      closeAcrobatModal('srv-13-live-int-1', 'srv-13-live');
      await flushMicrotasks();
      assert.equal(element('acrobat-modal').classList.contains('hidden'), true);
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        false,
        'suspended New Character draft must be restored after Acrobat prompt clears',
      );
      assert.equal(element('nc-name').value, 'Vex Draft');
      assert.equal(
        context.document.activeElement,
        element('nc-name'),
        'focus must return to the restored New Character name input',
      );
      closeNewCharModal(false);

      // 27c: Unverified restarted-server 409 on openSheet shows neutral checking banner.
      connectWs();
      const wsLive13 = sockets[sockets.length - 1];
      wsLive13.readyState = MockWebSocket.OPEN;
      wsLive13.onmessage({
        data: JSON.stringify({
          type: 'state_updated',
          state: {
            open: true,
            serverInstanceId: 'srv-13-live',
            sessionId: 'srv-13-s1',
            stateSeq: 3,
            path: 'PostPrompt.pdf',
            revision: 1,
            fields: [],
          },
        }),
      });
      let openUnverifiedCalls = 0;
      fetchHandler = async (path) => {
        if (path === '/api/session/open') {
          return jsonResp(
            {
              error: 'active interaction',
              status: 'interaction_required',
              interaction: {
                id: 'srv-13b-int-1',
                serverInstanceId: 'srv-13b-unverified',
                stateSeq: 1,
                kind: 'alert',
                request: { cTitle: 'Live Prompt', cMsg: 'Unverified new server' },
              },
            },
            409,
          );
        }
        if (path === '/api/session/state') {
          openUnverifiedCalls += 1;
          return jsonResp({
            open: true,
            serverInstanceId: 'srv-13-live',
            sessionId: 'srv-13-s1',
            stateSeq: 3,
            path: 'PostPrompt.pdf',
            revision: 1,
            fields: [],
          });
        }
        return jsonResp({ status: 'ok' });
      };
      await openSheet('PostPrompt.pdf');
      await flushMicrotasks();
      assert.equal(openUnverifiedCalls, 1);
      assert.equal(appState.lastServerInstanceId, 'srv-13-live');
      assert.equal(appState.retiredServerInstanceIds.has('srv-13-live'), false);
      assert.doesNotMatch(
        element('banner').textContent,
        /already closed/i,
        'unverified restarted-server 409 on open must NOT falsely claim the blocking dialog already closed',
      );
      assert.match(element('banner').textContent, /checking server session/i);

      // 28: Open & template-create actions complete their success UI once independent
      // recovery confirms the exact (instance, path, session), and clear obsolete busy
      // banners without navigating or disturbing an authoritative WS session when not confirmed.
      // 28a: Restart without WS + openSheet confirmed by recovery GET.
      wsLive13.close();
      wsLive13.onclose();
      element('tab-library').classList.add('active');
      element('tab-play').classList.remove('active');
      appState.page = 2;
      fetchHandler = async (path) => {
        if (path === '/api/session/open') {
          return jsonResp({
            status: 'ok',
            state: {
              open: true,
              serverInstanceId: 'srv-14-open',
              sessionId: 'srv-14-s1',
              stateSeq: 1,
              path: 'ConfirmedHero.pdf',
              revision: 1,
              fields: [],
            },
          });
        }
        if (path === '/api/session/state') {
          return jsonResp({
            open: true,
            serverInstanceId: 'srv-14-open',
            sessionId: 'srv-14-s1',
            stateSeq: 1,
            path: 'ConfirmedHero.pdf',
            revision: 1,
            fields: [],
          });
        }
        return jsonResp({ status: 'ok' });
      };
      await openSheet('ConfirmedHero.pdf');
      assert.equal(appState.lastServerInstanceId, 'srv-14-open');
      assert.equal(appState.sheet && appState.sheet.path, 'ConfirmedHero.pdf');
      assert.equal(appState.page, 0);
      assert.equal(element('banner').textContent, 'Loaded ConfirmedHero.pdf');
      assert.equal(element('tab-play').classList.contains('active'), true);

      // 28b: Restart without WS + createCharacterFromTemplate confirmed by recovery GET.
      element('tab-library').classList.add('active');
      element('tab-play').classList.remove('active');
      appState.page = 3;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'ok',
            sheet: { path: 'ConfirmedVex.pdf', name: 'ConfirmedVex.pdf', is_template: false, size_bytes: 100 },
            state: {
              open: true,
              serverInstanceId: 'srv-15-create',
              sessionId: 'srv-15-s1',
              stateSeq: 1,
              path: 'ConfirmedVex.pdf',
              revision: 1,
              fields: [],
            },
          });
        }
        if (path === '/api/session/state') {
          return jsonResp({
            open: true,
            serverInstanceId: 'srv-15-create',
            sessionId: 'srv-15-s1',
            stateSeq: 1,
            path: 'ConfirmedVex.pdf',
            revision: 1,
            fields: [],
          });
        }
        if (path === '/api/sheets') {
          return jsonResp({
            sheets: [
              { path: 'ConfirmedVex.pdf', name: 'ConfirmedVex.pdf', is_template: false, size_bytes: 100 },
              { path: 'templates/MPMB-2024-Blank.pdf', name: 'MPMB-2024-Blank.pdf', is_template: true, size_bytes: 100 },
            ],
            templates: [{ path: 'templates/MPMB-2024-Blank.pdf', name: 'MPMB-2024-Blank.pdf', is_template: true, size_bytes: 100 }],
            characters: [{ path: 'ConfirmedVex.pdf', name: 'ConfirmedVex.pdf', is_template: false, size_bytes: 100 }],
          });
        }
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'ConfirmedVex');
      assert.equal(appState.lastServerInstanceId, 'srv-15-create');
      assert.equal(appState.sheet && appState.sheet.path, 'ConfirmedVex.pdf');
      assert.equal(appState.page, 0);
      assert.equal(element('banner').textContent, 'Created and opened ConfirmedVex.pdf');
      assert.equal(element('tab-play').classList.contains('active'), true);

      // 28c: Obsolete open/create when recovery confirms a DIFFERENT session (or authoritative WS
      // holds another instance with an active prompt) must end the busy banner cleanly without
      // navigating, retiring WS, or dismissing WS's prompt.
      connectWs();
      const wsAuth15 = sockets[sockets.length - 1];
      wsAuth15.readyState = MockWebSocket.OPEN;
      wsAuth15.onmessage({
        data: JSON.stringify({
          type: 'interaction_requested',
          interaction: {
            id: 'srv-15-auth-int',
            serverInstanceId: 'srv-15-create',
            stateSeq: 2,
            kind: 'alert',
            request: { cTitle: 'Authoritative Prompt', cMsg: 'Must stay open' },
          },
        }),
      });
      element('tab-library').classList.add('active');
      element('tab-play').classList.remove('active');
      fetchHandler = async (path) => {
        if (path === '/api/session/open') {
          return jsonResp({
            status: 'ok',
            state: {
              open: true,
              serverInstanceId: 'srv-16-stale-http',
              sessionId: 'srv-16-s1',
              stateSeq: 1,
              path: 'ObsoleteHero.pdf',
              revision: 1,
              fields: [],
            },
          });
        }
        if (path === '/api/session/state') {
          return jsonResp({
            open: true,
            serverInstanceId: 'srv-16-stale-http',
            sessionId: 'srv-16-s1',
            stateSeq: 1,
            path: 'ObsoleteHero.pdf',
            revision: 1,
            fields: [],
          });
        }
        return jsonResp({ status: 'ok' });
      };
      await openSheet('ObsoleteHero.pdf');
      assert.equal(appState.lastServerInstanceId, 'srv-15-create');
      assert.equal(appState.retiredServerInstanceIds.has('srv-15-create'), false);
      assert.equal(
        appState.activeInteraction && appState.activeInteraction.id,
        'srv-15-auth-int',
        'delayed HTTP open must not dismiss authoritative WS prompt',
      );
      assert.equal(
        element('tab-play').classList.contains('active'),
        false,
        'unconfirmed open must not switch tabs to Play',
      );
      assert.equal(
        element('banner').textContent,
        '',
        'obsolete Loading busy banner must be cleared when recovery does not confirm the target',
      );
      closeAcrobatModal('srv-15-auth-int', 'srv-15-create');

      // 29: Bounded delayed recovery retry when a single post-close GET fails on a quiet
      // socket (no WS events), plus auth-failure non-retry, retry exhaustion, and WS cancellation.
      // 29a: First post-clear GET fails (HTTP 500) -> delayed retry timer fires -> succeeds.
      wsAuth15.close();
      wsAuth15.onclose();
      let retry29aCalls = 0;
      fetchHandler = async (path) => {
        if (path === '/api/session/state') {
          retry29aCalls += 1;
          if (retry29aCalls === 1) {
            return jsonResp({
              open: true,
              busy: true,
              serverInstanceId: 'srv-17-retry',
              stateSeq: 1,
              activeInteraction: {
                id: 'srv-17-int-1',
                serverInstanceId: 'srv-17-retry',
                stateSeq: 1,
                kind: 'alert',
                request: { cTitle: 'Retry Prompt', cMsg: 'Single close failure' },
              },
            });
          }
          if (retry29aCalls === 2) {
            return jsonResp({ error: 'transient 500' }, 500);
          }
          return jsonResp({
            open: true,
            serverInstanceId: 'srv-17-retry',
            sessionId: 'srv-17-s1',
            stateSeq: 2,
            path: 'RecoveredByTimer.pdf',
            revision: 1,
            fields: [],
          });
        }
        return jsonResp({ status: 'ok' });
      };
      await refreshSession();
      assert.equal(appState.lastServerInstanceId, 'srv-17-retry');
      assert.equal(appState.pendingSessionRefreshInstanceId, 'srv-17-retry');
      // Single prompt close with NO subsequent WS events: GET #2 fails and arms timer.
      closeAcrobatModal('srv-17-int-1', 'srv-17-retry');
      await flushMicrotasks();
      assert.equal(retry29aCalls, 2);
      assert.equal(appState.pendingSessionRefreshInstanceId, 'srv-17-retry');
      const retryTimer29a = appState.pendingSessionRefreshTimer;
      assert.ok(retryTimer29a !== null && scheduledTimers.has(retryTimer29a), 'failed post-close GET must schedule a bounded retry timer');
      const timerEntry29a = scheduledTimers.get(retryTimer29a);
      scheduledTimers.delete(retryTimer29a);
      timerEntry29a.fn();
      await flushMicrotasks();
      assert.equal(retry29aCalls, 3);
      assert.equal(appState.sheet && appState.sheet.path, 'RecoveredByTimer.pdf');
      assert.equal(appState.pendingSessionRefreshInstanceId, null);
      assert.equal(appState.pendingSessionRefreshTimer, null);

      // 29b: Auth failure (401) must NOT schedule a retry loop.
      let authCalls = 0;
      fetchHandler = async (path) => {
        if (path === '/api/session/state') {
          authCalls += 1;
          if (authCalls === 1) {
            return jsonResp({
              open: true,
              busy: true,
              serverInstanceId: 'srv-17b-auth',
              stateSeq: 1,
              activeInteraction: {
                id: 'srv-17b-int-1',
                serverInstanceId: 'srv-17b-auth',
                stateSeq: 1,
                kind: 'alert',
                request: { cTitle: 'Auth Prompt', cMsg: 'Will 401 after clear' },
              },
            });
          }
          return jsonResp({ error: 'unauthorized' }, 401);
        }
        return jsonResp({ status: 'ok' });
      };
      await refreshSession();
      assert.equal(appState.lastServerInstanceId, 'srv-17b-auth');
      closeAcrobatModal('srv-17b-int-1', 'srv-17b-auth');
      await flushMicrotasks();
      assert.equal(authCalls, 2);
      assert.equal(
        appState.pendingSessionRefreshTimer,
        null,
        '401 auth failure must NOT schedule a background retry timer',
      );
      element('auth-modal').classList.add('hidden');

      // 29c: Repeated 500s exhaust bounded retries (3 retries max) and stop scheduling timers.
      let exhaustCalls = 0;
      fetchHandler = async (path) => {
        if (path === '/api/session/state') {
          exhaustCalls += 1;
          if (exhaustCalls === 1) {
            return jsonResp({
              open: true,
              busy: true,
              serverInstanceId: 'srv-17c-exhaust',
              stateSeq: 1,
              activeInteraction: {
                id: 'srv-17c-int-1',
                serverInstanceId: 'srv-17c-exhaust',
                stateSeq: 1,
                kind: 'alert',
                request: { cTitle: 'Exhaust Prompt', cMsg: 'Always 500' },
              },
            });
          }
          return jsonResp({ error: 'persistent failure' }, 500);
        }
        return jsonResp({ status: 'ok' });
      };
      await refreshSession();
      closeAcrobatModal('srv-17c-int-1', 'srv-17c-exhaust');
      await flushMicrotasks();
      assert.equal(exhaustCalls, 2);
      for (let retry = 1; retry <= 3; retry += 1) {
        const tid = appState.pendingSessionRefreshTimer;
        assert.ok(tid !== null && scheduledTimers.has(tid), `retry #${retry} timer must be scheduled`);
        const entry = scheduledTimers.get(tid);
        scheduledTimers.delete(tid);
        entry.fn();
        await flushMicrotasks();
      }
      assert.equal(exhaustCalls, 5, 'initial GET + 3 bounded retries = 4 failure GETs after busy snapshot');
      assert.equal(
        appState.pendingSessionRefreshTimer,
        null,
        'bounded retries must stop scheduling timers after exhaustion',
      );

      // 29d: Arrival of full state via WS cancels any pending retry timer immediately.
      let cancelCalls = 0;
      fetchHandler = async (path) => {
        if (path === '/api/session/state') {
          cancelCalls += 1;
          if (cancelCalls === 1) {
            return jsonResp({
              open: true,
              busy: true,
              serverInstanceId: 'srv-17d-cancel',
              stateSeq: 1,
              activeInteraction: {
                id: 'srv-17d-int-1',
                serverInstanceId: 'srv-17d-cancel',
                stateSeq: 1,
                kind: 'alert',
                request: { cTitle: 'Cancel Prompt', cMsg: 'WS arrives before timer' },
              },
            });
          }
          return jsonResp({ error: 'transient failure' }, 500);
        }
        return jsonResp({ status: 'ok' });
      };
      await refreshSession();
      closeAcrobatModal('srv-17d-int-1', 'srv-17d-cancel');
      await flushMicrotasks();
      const pendingTid = appState.pendingSessionRefreshTimer;
      assert.ok(pendingTid !== null && scheduledTimers.has(pendingTid));
      connectWs();
      const ws17d = sockets[sockets.length - 1];
      ws17d.readyState = MockWebSocket.OPEN;
      ws17d.onmessage({
        data: JSON.stringify({
          type: 'state_updated',
          state: {
            open: true,
            serverInstanceId: 'srv-17d-cancel',
            sessionId: 'srv-17d-s1',
            stateSeq: 2,
            path: 'CancelledRetry.pdf',
            revision: 1,
            fields: [],
          },
        }),
      });
      assert.equal(appState.pendingSessionRefreshTimer, null);
      assert.equal(
        scheduledTimers.has(pendingTid),
        false,
        'full state arrival must cancel the pending retry timer via clearTimeout',
      );
      assert.equal(appState.pendingSessionRefreshInstanceId, null);

      // 30: If a same-session WS Acrobat prompt arrives while refreshLibrary() is pending
      // during createCharacterFromTemplate, keep the session/library updates but do NOT
      // switch tabs or move focus to btn-classes behind the live prompt.
      element('tab-library').classList.add('active');
      element('tab-play').classList.remove('active');
      const prevFocusEl = element('btn-new-char');
      prevFocusEl.focus();
      let resolveLibDuringPrompt;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'ok',
            sheet: { path: 'PromptDuringLib.pdf', name: 'PromptDuringLib.pdf', is_template: false, size_bytes: 100 },
            state: {
              open: true,
              serverInstanceId: 'srv-17d-cancel',
              sessionId: 'srv-17d-s2',
              stateSeq: 3,
              path: 'PromptDuringLib.pdf',
              revision: 1,
              fields: [],
            },
          });
        }
        if (path === '/api/sheets') {
          return new Promise((resolve) => { resolveLibDuringPrompt = resolve; });
        }
        return jsonResp({ status: 'ok' });
      };
      const createDuringPromptPromise = createCharacterFromTemplate(
        'templates/MPMB-2024-Blank.pdf',
        'PromptDuringLib',
      );
      await flushMicrotasks();
      assert.equal(appState.sheet && appState.sheet.path, 'PromptDuringLib.pdf');
      // Same-session WS Acrobat prompt arrives before refreshLibrary() completes.
      ws17d.onmessage({
        data: JSON.stringify({
          type: 'interaction_requested',
          interaction: {
            id: 'srv-17d-live-prompt',
            serverInstanceId: 'srv-17d-cancel',
            stateSeq: 4,
            kind: 'alert',
            request: { cTitle: 'Live Sheet Prompt', cMsg: 'Do not steal focus behind me' },
          },
        }),
      });
      resolveLibDuringPrompt(
        jsonResp({
          sheets: [
            { path: 'PromptDuringLib.pdf', name: 'PromptDuringLib.pdf', is_template: false, size_bytes: 100 },
            { path: 'templates/MPMB-2024-Blank.pdf', name: 'MPMB-2024-Blank.pdf', is_template: true, size_bytes: 100 },
          ],
          templates: [{ path: 'templates/MPMB-2024-Blank.pdf', name: 'MPMB-2024-Blank.pdf', is_template: true, size_bytes: 100 }],
          characters: [{ path: 'PromptDuringLib.pdf', name: 'PromptDuringLib.pdf', is_template: false, size_bytes: 100 }],
        }),
      );
      await createDuringPromptPromise;
      assert.equal(appState.sheet && appState.sheet.path, 'PromptDuringLib.pdf');
      assert.equal(
        element('tab-play').classList.contains('active'),
        false,
        'must not switch to Play tab behind an active Acrobat prompt',
      );
      assert.notEqual(
        context.document.activeElement,
        element('btn-classes'),
        'must not focus btn-classes behind an active Acrobat prompt',
      );
      closeAcrobatModal('srv-17d-live-prompt', 'srv-17d-cancel');

      // 31: Same-instance 409 interaction_required on create leaves the rejected New Character
      // draft suspended (hidden while prompt is open) and restores draft + focus once cleared,
      // while an accepted create still closes the originating form.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'SameInstDraft';
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp(
            {
              error: 'active interaction',
              status: 'interaction_required',
              interaction: {
                id: 'srv-17d-block-create',
                serverInstanceId: 'srv-17d-cancel',
                stateSeq: 5,
                kind: 'alert',
                request: { cTitle: 'Blocking Dialog', cMsg: 'Answer before creating' },
              },
            },
            409,
          );
        }
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'SameInstDraft');
      assert.equal(element('acrobat-modal').classList.contains('hidden'), false);
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        true,
        'rejected form must be temporarily suspended behind the blocking prompt',
      );
      assert.equal(element('nc-name').value, 'SameInstDraft');
      // Clearing the blocking prompt restores the rejected draft and focus.
      closeAcrobatModal('srv-17d-block-create', 'srv-17d-cancel');
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        false,
        'clearing same-instance blocking prompt must restore the rejected draft modal',
      );
      assert.equal(element('nc-name').value, 'SameInstDraft');
      assert.equal(context.document.activeElement, element('nc-name'));
      // Now server accepts the create request -> originating form MUST close.
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'ok',
            sheet: { path: 'SameInstDraft.pdf', name: 'SameInstDraft.pdf', is_template: false, size_bytes: 100 },
            state: {
              open: true,
              serverInstanceId: 'srv-17d-cancel',
              sessionId: 'srv-17d-s3',
              stateSeq: 6,
              path: 'SameInstDraft.pdf',
              revision: 1,
              fields: [],
            },
          });
        }
        if (path === '/api/sheets') {
          return jsonResp({
            sheets: [
              { path: 'SameInstDraft.pdf', name: 'SameInstDraft.pdf', is_template: false, size_bytes: 100 },
              { path: 'templates/MPMB-2024-Blank.pdf', name: 'MPMB-2024-Blank.pdf', is_template: true, size_bytes: 100 },
            ],
            templates: [{ path: 'templates/MPMB-2024-Blank.pdf', name: 'MPMB-2024-Blank.pdf', is_template: true, size_bytes: 100 }],
            characters: [{ path: 'SameInstDraft.pdf', name: 'SameInstDraft.pdf', is_template: false, size_bytes: 100 }],
          });
        }
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'SameInstDraft');
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        true,
        'accepted create must close its originating form',
      );

      // 32: Per-banner generation ownership for overlapping open/create requests with
      // identical text AND showBanner auto-clear timer ownership.
      // 32a: Two overlapping openSheet('OverlapHero.pdf') calls -> stale first response must
      // NOT clear the second request's identical 'Loading OverlapHero.pdf…' banner.
      let resolveOpen1;
      let resolveOpen2;
      let openReqCount = 0;
      fetchHandler = async (path) => {
        if (path === '/api/session/open') {
          openReqCount += 1;
          if (openReqCount === 1) return new Promise((r) => { resolveOpen1 = r; });
          return new Promise((r) => { resolveOpen2 = r; });
        }
        return jsonResp({ status: 'ok' });
      };
      const open1Promise = openSheet('OverlapHero.pdf');
      const open2Promise = openSheet('OverlapHero.pdf');
      assert.equal(element('banner').textContent, 'Loading OverlapHero.pdf…');
      // First open returns a stale stateSeq (< 6) -> applied = false, must NOT clear open2's banner!
      resolveOpen1(
        jsonResp({
          status: 'ok',
          state: {
            open: true,
            serverInstanceId: 'srv-17d-cancel',
            sessionId: 'srv-17d-stale',
            stateSeq: 1,
            path: 'OverlapHero.pdf',
            revision: 1,
            fields: [],
          },
        }),
      );
      await open1Promise;
      assert.equal(
        element('banner').textContent,
        'Loading OverlapHero.pdf…',
        'stale first open must NOT clear the second overlapping open banner with identical text',
      );
      // Second open also resolves stale while still owning the banner -> MUST clear its own banner.
      resolveOpen2(
        jsonResp({
          status: 'ok',
          state: {
            open: true,
            serverInstanceId: 'srv-17d-cancel',
            sessionId: 'srv-17d-stale2',
            stateSeq: 2,
            path: 'OverlapHero.pdf',
            revision: 1,
            fields: [],
          },
        }),
      );
      await open2Promise;
      assert.equal(
        element('banner').textContent,
        '',
        'obsolete request that still owns the banner must clear it on completion',
      );

      // 32b: Two overlapping createCharacterFromTemplate calls with identical character name.
      let resolveCreate1;
      let resolveCreate2;
      let createReqCount = 0;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          createReqCount += 1;
          if (createReqCount === 1) return new Promise((r) => { resolveCreate1 = r; });
          return new Promise((r) => { resolveCreate2 = r; });
        }
        if (path === '/api/sheets') {
          return jsonResp({
            sheets: [{ path: 'templates/MPMB-2024-Blank.pdf', name: 'MPMB-2024-Blank.pdf', is_template: true, size_bytes: 100 }],
            templates: [{ path: 'templates/MPMB-2024-Blank.pdf', name: 'MPMB-2024-Blank.pdf', is_template: true, size_bytes: 100 }],
            characters: [],
          });
        }
        return jsonResp({ status: 'ok' });
      };
      const create1Promise = createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'SameName');
      const create2Promise = createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'SameName');
      assert.equal(element('banner').textContent, 'Creating SameName…');
      resolveCreate1(
        jsonResp({
          status: 'ok',
          sheet: { path: 'SameName.pdf', name: 'SameName.pdf', is_template: false, size_bytes: 100 },
          state: {
            open: true,
            serverInstanceId: 'srv-17d-cancel',
            sessionId: 'srv-17d-stale-c1',
            stateSeq: 1,
            path: 'SameName.pdf',
            revision: 1,
            fields: [],
          },
        }),
      );
      await create1Promise;
      assert.equal(
        element('banner').textContent,
        'Creating SameName…',
        'stale first create must NOT clear the second overlapping create banner with identical text',
      );
      resolveCreate2(
        jsonResp({
          status: 'ok',
          sheet: { path: 'SameName.pdf', name: 'SameName.pdf', is_template: false, size_bytes: 100 },
          state: {
            open: true,
            serverInstanceId: 'srv-17d-cancel',
            sessionId: 'srv-17d-stale-c2',
            stateSeq: 2,
            path: 'SameName.pdf',
            revision: 1,
            fields: [],
          },
        }),
      );
      await create2Promise;
      assert.equal(element('banner').textContent, '');

      // 32c: showBanner auto-clear timer checks banner generation token rather than text equality.
      showBanner('Duplicate Toast', 'ok', 2500);
      const firstBannerTid = showBanner._t;
      const firstBannerCb = scheduledTimers.get(firstBannerTid).fn;
      showBanner('Duplicate Toast', 'ok', 2500);
      assert.equal(
        scheduledTimers.has(firstBannerTid),
        false,
        'newer banner must cancel the earlier auto-clear timer',
      );
      // Even if the superseded callback runs directly, token mismatch prevents hiding newer banner.
      firstBannerCb();
      assert.equal(element('banner').textContent, 'Duplicate Toast');
      assert.equal(element('banner').className, 'banner ok');

      // 33: POST /api/sheets/new 202 keeps the originating draft suspended across chained
      // startup prompts, early WS clear before final HTTP result, and terminal 409 (restoring
      // draft + focus); direct successful startup reply closes it without matching unrelated sheets.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'RaceHero';
      let resolveRaceFinal;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-17d-r1', serverInstanceId: 'srv-17d-cancel', stateSeq: 10, kind: 'alert', request: { cTitle: 'Step 1', cMsg: '1' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-17d-r1') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-17d-r2', serverInstanceId: 'srv-17d-cancel', stateSeq: 11, kind: 'alert', request: { cTitle: 'Step 2', cMsg: '2' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-17d-r2') {
          return new Promise((r) => { resolveRaceFinal = r; });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'RaceHero');
      assert.equal(element('new-char-modal').classList.contains('hidden'), true);
      await submitInteraction({ button: 1, checked: false });
      assert.equal(appState.activeInteraction.id, 'srv-17d-r2');
      assert.equal(element('new-char-modal').classList.contains('hidden'), true);
      const race409Promise = submitInteraction({ button: 1, checked: false });
      ws17d.onmessage({ data: JSON.stringify({ type: 'interaction_cleared', id: 'srv-17d-r2', serverInstanceId: 'srv-17d-cancel' }) });
      assert.equal(element('new-char-modal').classList.contains('hidden'), true);
      resolveRaceFinal(jsonResp({ error: 'RaceHero.pdf already exists', code: 'already_exists' }, 409));
      await race409Promise;
      assert.equal(element('new-char-modal').classList.contains('hidden'), false);
      assert.equal(element('nc-name').value, 'RaceHero');
      assert.equal(context.document.activeElement, element('nc-name'));

      // Direct successful startup reply (even after early WS clear) closes the originating form.
      let resolveRaceOk;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-17d-r3', serverInstanceId: 'srv-17d-cancel', stateSeq: 12, kind: 'alert', request: { cTitle: 'Retry', cMsg: 'ok' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-17d-r3') return new Promise((r) => { resolveRaceOk = r; });
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'RaceHero');
      const raceOkPromise = submitInteraction({ button: 1, checked: false });
      ws17d.onmessage({ data: JSON.stringify({ type: 'interaction_cleared', id: 'srv-17d-r3', serverInstanceId: 'srv-17d-cancel' }) });
      resolveRaceOk(jsonResp({
        status: 'ok',
        sheet: { path: 'RaceHero.pdf', is_template: false, has_state_sidecar: false, character_name: null, level: null },
        state: { open: true, serverInstanceId: 'srv-17d-cancel', sessionId: 'srv-17d-race-s1', stateSeq: 13, path: 'RaceHero.pdf', revision: 1, fields: [] },
      }));
      await raceOkPromise;
      assert.equal(element('new-char-modal').classList.contains('hidden'), true);
      assert.equal(element('tab-play').classList.contains('active'), true);

      // Stale 202 rejected while an unrelated newer prompt is active must NOT assign draft
      // ownership to the unrelated prompt (completing it must restore, not close, the draft).
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'PreserveDraft';
      openAcrobatInteraction({
        id: 'srv-17d-unrelated',
        serverInstanceId: 'srv-17d-cancel',
        stateSeq: 15,
        kind: 'alert',
        request: { cTitle: 'Unrelated Prompt', cMsg: 'Not owned by stale 202' },
      });
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-17d-stale-202', serverInstanceId: 'srv-17d-cancel', stateSeq: 14, kind: 'alert', request: { cTitle: 'Stale', cMsg: 'Old' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-17d-unrelated') {
          return jsonResp({
            status: 'ok',
            state: { open: true, serverInstanceId: 'srv-17d-cancel', sessionId: 'srv-17d-unrel-s1', stateSeq: 16, path: 'Unrelated.pdf', revision: 1, fields: [] },
          });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'PreserveDraft');
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-17d-unrelated');
      await submitInteraction({ button: 1, checked: false });
      assert.equal(element('new-char-modal').classList.contains('hidden'), false);
      assert.equal(element('nc-name').value, 'PreserveDraft');
      closeNewCharModal(false);

      // WS wins the race and answers/completes the startup prompt before the create POST's 202
      // arrives: the real successful state is applied, the delayed 202 is ignored, and the draft
      // conservatively stays editable because ownership was never confirmed by the 202.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'WsWonHero';
      let resolveDelayed202;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') return new Promise((r) => { resolveDelayed202 = r; });
        if (path === '/api/session/interaction/srv-17d-ws-won') {
          return jsonResp({
            status: 'ok',
            state: { open: true, serverInstanceId: 'srv-17d-cancel', sessionId: 'srv-17d-ws-s1', stateSeq: 18, path: 'WsWonHero.pdf', revision: 1, fields: [] },
          });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      const delayed202Promise = createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'WsWonHero');
      ws17d.onmessage({
        data: JSON.stringify({
          type: 'interaction_requested',
          interaction: { id: 'srv-17d-ws-won', serverInstanceId: 'srv-17d-cancel', stateSeq: 17, kind: 'alert', request: { cTitle: 'WS First', cMsg: 'Answered before 202' } },
        }),
      });
      await submitInteraction({ button: 1, checked: false });
      resolveDelayed202(jsonResp({
        status: 'interaction_required',
        interaction: { id: 'srv-17d-ws-won', serverInstanceId: 'srv-17d-cancel', stateSeq: 17, kind: 'alert', request: { cTitle: 'WS First', cMsg: 'Answered before 202' } },
      }, 202));
      await delayed202Promise;
      assert.equal(appState.sheet && appState.sheet.path, 'WsWonHero.pdf');
      assert.equal(appState.activeInteraction, null);
      assert.equal(element('new-char-modal').classList.contains('hidden'), false);
      assert.equal(element('nc-name').value, 'WsWonHero');
      closeNewCharModal(false);

      // 34: Preserve Sheet tab page & controls when skipping Play transition behind an Acrobat prompt.
      element('tab-play').classList.remove('active');
      element('tab-sheet').classList.add('active');
      appState.page = 2;
      let resolveSheetLib;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'ok',
            sheet: { path: 'MultiPage.pdf', name: 'MultiPage.pdf', is_template: false, size_bytes: 100 },
            state: { open: true, serverInstanceId: 'srv-17d-cancel', sessionId: 'srv-17d-mp', stateSeq: 20, path: 'MultiPage.pdf', revision: 1, pageCount: 5, fields: [] },
          });
        }
        if (path.includes('/widgets')) return jsonResp({ pageSize: [612, 792], widgets: [] });
        if (path === '/api/sheets') return new Promise((r) => { resolveSheetLib = r; });
        return jsonResp({ status: 'ok' });
      };
      const mpCreate = createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'MultiPage');
      await flushMicrotasks();
      assert.equal(element('page-label').textContent, '3 / 5');
      assert.equal(element('page-select').value, '2');
      ws17d.onmessage({
        data: JSON.stringify({
          type: 'interaction_requested',
          interaction: { id: 'srv-17d-mp-p', serverInstanceId: 'srv-17d-cancel', stateSeq: 21, kind: 'alert', request: { cTitle: 'Prompt', cMsg: 'Stay on page 3' } },
        }),
      });
      resolveSheetLib(jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] }));
      await mpCreate;
      assert.equal(element('tab-sheet').classList.contains('active'), true);
      assert.equal(appState.page, 2);
      assert.equal(element('page-label').textContent, '3 / 5');
      assert.equal(element('page-select').value, '2');
      closeAcrobatModal('srv-17d-mp-p', 'srv-17d-cancel');

      // 35: Tab / Shift+Tab stays trapped inside New Character modal and preserves opener focus restoration.
      const libBtn = element('btn-new-char');
      libBtn.focus();
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-create').focus();
      let wrappedFwd = false;
      element('new-char-modal').listeners.keydown({ key: 'Tab', shiftKey: false, preventDefault() { wrappedFwd = true; } });
      assert.equal(wrappedFwd, true);
      assert.equal(context.document.activeElement, element('nc-close'));
      let wrappedBack = false;
      element('new-char-modal').listeners.keydown({ key: 'Tab', shiftKey: true, preventDefault() { wrappedBack = true; } });
      assert.equal(wrappedBack, true);
      assert.equal(context.document.activeElement, element('nc-create'));
      closeNewCharModal(true);
      assert.equal(context.document.activeElement, libBtn);

      // 36: Late openSheet() completion keeps Library active while New Character is open, still applying state.
      element('tab-play').classList.remove('active');
      element('tab-sheet').classList.remove('active');
      element('tab-library').classList.add('active');
      appState.page = 2;
      let resolveLateOpen;
      fetchHandler = async (path) => {
        if (path === '/api/session/open') return new Promise((r) => { resolveLateOpen = r; });
        return jsonResp({ status: 'ok' });
      };
      const lateOpen = openSheet('LateOpen.pdf');
      libBtn.focus();
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      resolveLateOpen(jsonResp({
        status: 'ok',
        state: { open: true, serverInstanceId: 'srv-17d-cancel', sessionId: 'srv-17d-lo', stateSeq: 22, path: 'LateOpen.pdf', revision: 1, fields: [] },
      }));
      await lateOpen;
      assert.equal(appState.sheet && appState.sheet.path, 'LateOpen.pdf');
      assert.equal(element('tab-library').classList.contains('active'), true);
      assert.equal(element('tab-play').classList.contains('active'), false);
      assert.equal(appState.page, 2);
      closeNewCharModal(true);
      assert.equal(context.document.activeElement, libBtn);

      // 37: Ambiguous transport failure in submitInteraction() keeps prompt open & retryable.
      openAcrobatInteraction({
        id: 'srv-17d-net',
        serverInstanceId: 'srv-17d-cancel',
        stateSeq: 23,
        kind: 'alert',
        request: { cTitle: 'Retryable', cMsg: 'Network failure before delivery' },
      });
      let netTries = 0;
      fetchHandler = async (path) => {
        if (path === '/api/session/interaction/srv-17d-net') {
          netTries += 1;
          if (netTries === 1) throw new TypeError('Failed to fetch');
          return jsonResp({
            status: 'ok',
            state: { open: true, serverInstanceId: 'srv-17d-cancel', sessionId: 'srv-17d-lo', stateSeq: 24, path: 'LateOpen.pdf', revision: 2, fields: [] },
          });
        }
        return jsonResp({ status: 'ok' });
      };
      await submitInteraction({ button: 1, checked: false });
      assert.equal(appState.inFlightInteractionKey, null);
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-17d-net');
      assert.equal(element('acrobat-modal').classList.contains('hidden'), false);
      assert.equal(appState.retiredInteractionKeys.has('srv-17d-cancel:srv-17d-net'), false);
      await submitInteraction({ button: 1, checked: false });
      assert.equal(netTries, 2);
      assert.equal(appState.activeInteraction, null);
      assert.equal(appState.sheet && appState.sheet.revision, 2);

      // 38: Create reply uses `res.sheet` as proof of creation: refreshes Library even when
      // state snapshot (seq 26) is superseded by a newer server state (seq 27) before the
      // reply arrives (without navigating), while an ordinary Open reply without `sheet` does
      // NOT close an owned draft.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'StaleSnapHero';
      element('tab-play').classList.remove('active');
      element('tab-library').classList.add('active');
      let libRefreshesOnStaleCreate = 0;
      let resolveStaleSnapSubmit;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-17d-stale-snap-p', serverInstanceId: 'srv-17d-cancel', stateSeq: 25, kind: 'alert', request: { cTitle: 'Create', cMsg: 'stale snap' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-17d-stale-snap-p') {
          return new Promise((r) => { resolveStaleSnapSubmit = r; });
        }
        if (path === '/api/sheets') {
          libRefreshesOnStaleCreate += 1;
          return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        }
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'StaleSnapHero');
      const beforeLibCount = libRefreshesOnStaleCreate;
      const staleSubmitPromise = submitInteraction({ button: 1, checked: false });
      // A newer server state (seq 27) arrives via WS before the seq 26 create reply resolves.
      applySessionState(
        {
          open: true,
          serverInstanceId: 'srv-17d-cancel',
          sessionId: 'srv-17d-newer27',
          stateSeq: 27,
          path: 'LateOpen.pdf',
          revision: 2,
          fields: [],
        },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      resolveStaleSnapSubmit(
        jsonResp({
          status: 'ok',
          sheet: { path: 'StaleSnapHero.pdf', is_template: false, has_state_sidecar: false, character_name: null, level: null },
          state: { open: true, serverInstanceId: 'srv-17d-cancel', sessionId: 'srv-17d-created26', stateSeq: 26, path: 'StaleSnapHero.pdf', revision: 1, fields: [] },
        }),
      );
      await staleSubmitPromise;
      await flushMicrotasks();
      assert.equal(element('new-char-modal').classList.contains('hidden'), true, 'create reply with sheet must close owned draft');
      assert.equal(libRefreshesOnStaleCreate, beforeLibCount + 1, 'successful create reply must refresh Library even when state snapshot is stale');
      assert.equal(appState.sheet && appState.sheet.path, 'LateOpen.pdf', 'stale create state snapshot must still be rejected');
      assert.equal(element('tab-play').classList.contains('active'), false, 'stale create state snapshot must not navigate to Play');

      // Reply without `sheet` (ordinary Open shape) must NOT close an owned draft.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'NoSheetDraft';
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-17d-nosheet-p', serverInstanceId: 'srv-17d-cancel', stateSeq: 28, kind: 'alert', request: { cTitle: 'Open', cMsg: 'no sheet' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-17d-nosheet-p') {
          return jsonResp({
            status: 'ok',
            state: { open: true, serverInstanceId: 'srv-17d-cancel', sessionId: 'srv-17d-open2', stateSeq: 29, path: 'OpenedElsewhere.pdf', revision: 1, fields: [] },
          });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'NoSheetDraft');
      await submitInteraction({ button: 1, checked: false });
      assert.equal(element('new-char-modal').classList.contains('hidden'), false, 'reply without sheet must preserve owned draft');
      assert.equal(element('nc-name').value, 'NoSheetDraft');
      closeNewCharModal(false);

      // 39: With an existing open sheet and no WS, a 409 on retrying prompt A refreshes
      // session state to recover chained prompt B, while preserving prompt-key guards if B
      // was already delivered by WS.
      ws17d.close();
      ws17d.onclose();
      openAcrobatInteraction({
        id: 'srv-17d-chain-a',
        serverInstanceId: 'srv-17d-cancel',
        stateSeq: 30,
        kind: 'alert',
        request: { cTitle: 'Prompt A', cMsg: 'Retry hits 409' },
      });
      let chain409Refreshes = 0;
      fetchHandler = async (path) => {
        if (path === '/api/session/interaction/srv-17d-chain-a') {
          return jsonResp({ error: 'interaction already resolved' }, 409);
        }
        if (path === '/api/session/state') {
          chain409Refreshes += 1;
          return jsonResp({
            open: true,
            busy: true,
            serverInstanceId: 'srv-17d-cancel',
            stateSeq: 31,
            activeInteraction: {
              id: 'srv-17d-chain-b',
              serverInstanceId: 'srv-17d-cancel',
              stateSeq: 31,
              kind: 'alert',
              request: { cTitle: 'Prompt B', cMsg: 'Recovered chained prompt' },
            },
          });
        }
        return jsonResp({ status: 'ok' });
      };
      await submitInteraction({ button: 1, checked: false });
      await flushMicrotasks();
      assert.equal(chain409Refreshes, 1, 'bare 409 with no active replacement prompt must call refreshSession');
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-17d-chain-b');
      closeAcrobatModal('srv-17d-chain-b', 'srv-17d-cancel');

      // 40: Editing the New Character form after submit preserves the edited draft when
      // the in-flight create succeeds (without closing or stealing focus).
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'AelarEdited';
      element('tab-play').classList.remove('active');
      element('tab-library').classList.add('active');
      let resolveEditedCreate;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') return new Promise((r) => { resolveEditedCreate = r; });
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      const editedCreatePromise = createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'AelarEdited');
      // User edits the name while POST is in flight.
      element('nc-name').value = 'BrynUpdated';
      element('nc-name').listeners.input();
      resolveEditedCreate(jsonResp({
        status: 'ok',
        sheet: { path: 'AelarEdited.pdf', name: 'AelarEdited.pdf', is_template: false, size_bytes: 100 },
        state: { open: true, serverInstanceId: 'srv-17d-cancel', sessionId: 'srv-17d-aelar', stateSeq: 32, path: 'AelarEdited.pdf', revision: 1, fields: [] },
      }));
      await editedCreatePromise;
      assert.equal(element('new-char-modal').classList.contains('hidden'), false, 'edited draft must stay open when prior create finishes');
      assert.equal(element('nc-name').value, 'BrynUpdated');
      assert.equal(element('tab-play').classList.contains('active'), false, 'must not switch to Play behind edited draft');

      // A stale unsaved-edits 409 after editing the same form must not prompt or retry.
      let edited409Calls = 0;
      let edited409Confirms = 0;
      let resolveEdited409;
      confirmHandler = () => { edited409Confirms += 1; return true; };
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          edited409Calls += 1;
          return new Promise((r) => { resolveEdited409 = r; });
        }
        return jsonResp({ status: 'ok' });
      };
      const edited409Promise = createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'BrynUpdated');
      element('nc-name').value = 'CalebDraft';
      element('nc-name').listeners.input();
      resolveEdited409(jsonResp({
        error: 'unsaved edits on current sheet',
        discardTarget: { sheet: 'AelarEdited.pdf', sessionId: 'srv-17d-aelar', revision: 1 },
      }, 409));
      await edited409Promise;
      assert.equal(edited409Confirms, 0, 'stale 409 after editing draft must not open discard confirm');
      assert.equal(edited409Calls, 1, 'stale 409 after editing draft must not retry creation');
      assert.equal(element('new-char-modal').classList.contains('hidden'), false);
      assert.equal(element('nc-name').value, 'CalebDraft');
      closeNewCharModal(false);

      // 41: Delayed HTTP 409 or busy snapshot cannot resurrect an older Acrobat prompt A
      // after a newer prompt B on the same server instance was seen and cleared without a
      // full state_updated broadcast; a subsequent even-newer prompt C still opens.
      applySessionState({
        open: true,
        serverInstanceId: 'srv-41-seq',
        sessionId: 'srv-41-s1',
        stateSeq: 1,
        path: 'SeqBase.pdf',
        revision: 1,
        fields: [],
      });
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'SeqDraft';
      let resolveDelayed409;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return new Promise((r) => { resolveDelayed409 = r; });
        }
        return jsonResp({ status: 'ok' });
      };
      const delayed409Promise = createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'SeqDraft');
      // WS delivers newer prompt B (stateSeq=3) and then clears it without any full state broadcast.
      assert.equal(
        openAcrobatInteraction(
          {
            id: 'srv-41-prompt-b',
            serverInstanceId: 'srv-41-seq',
            stateSeq: 3,
            kind: 'alert',
            request: { cTitle: 'Prompt B', cMsg: 'Newer prompt' },
          },
          { allowAdoptNewInstance: true, fromWs: true },
        ),
        true,
      );
      closeAcrobatModal('srv-41-prompt-b', 'srv-41-seq', { suppressSessionRefresh: true });
      assert.equal(appState.activeInteraction, null);
      assert.equal(appState.lastStateSeq, 1);
      // Now the delayed HTTP 409 arrives carrying obsolete prompt A (stateSeq=2 < lastInteractionSeq 3).
      resolveDelayed409(
        jsonResp(
          {
            error: 'active interaction',
            status: 'interaction_required',
            interaction: {
              id: 'srv-41-prompt-a',
              serverInstanceId: 'srv-41-seq',
              stateSeq: 2,
              kind: 'alert',
              request: { cTitle: 'Prompt A', cMsg: 'Stale delayed prompt' },
            },
          },
          409,
        ),
      );
      await delayed409Promise;
      assert.equal(
        appState.activeInteraction,
        null,
        'delayed 409 with older interaction stateSeq must not resurrect obsolete prompt A',
      );
      assert.equal(element('acrobat-modal').classList.contains('hidden'), true);
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        false,
        'New Character draft must stay open when obsolete delayed 409 is rejected',
      );
      assert.equal(element('nc-name').value, 'SeqDraft');
      // A delayed busy snapshot carrying older prompt A (stateSeq=2) is also rejected.
      assert.equal(
        applySessionState({
          open: true,
          busy: true,
          serverInstanceId: 'srv-41-seq',
          stateSeq: 2,
          activeInteraction: {
            id: 'srv-41-prompt-a',
            serverInstanceId: 'srv-41-seq',
            stateSeq: 2,
            kind: 'alert',
            request: { cTitle: 'Prompt A', cMsg: 'Stale busy snapshot' },
          },
        }),
        false,
        'stale busy snapshot below lastInteractionSeq must be rejected',
      );
      assert.equal(appState.activeInteraction, null);
      // A genuinely newer prompt C (stateSeq=4) still opens normally.
      assert.equal(
        openAcrobatInteraction(
          {
            id: 'srv-41-prompt-c',
            serverInstanceId: 'srv-41-seq',
            stateSeq: 4,
            kind: 'alert',
            request: { cTitle: 'Prompt C', cMsg: 'Fresh prompt' },
          },
          { allowAdoptNewInstance: true, fromWs: true },
        ),
        true,
      );
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-41-prompt-c');
      closeAcrobatModal('srv-41-prompt-c', 'srv-41-seq', { suppressSessionRefresh: true });
      closeNewCharModal(false);

      // 42: 401 Sign In modal focuses #auth-token-input, traps Tab/Shift+Tab inside #auth-modal,
      // prevents #new-char-modal from intercepting keys while Sign In is visible, and restores
      // focus to #new-char-modal upon unlock while preserving the draft.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'AuthDraft';
      element('nc-create').focus();
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({ error: 'unauthorized' }, 401);
        }
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'AuthDraft');
      assert.equal(element('auth-modal').classList.contains('hidden'), false);
      assert.equal(
        context.document.activeElement,
        element('auth-token-input'),
        '401 Sign In modal must move focus to #auth-token-input',
      );
      // Underlying #new-char-modal keydown handler must ignore Tab and Escape while Sign In is open.
      let ncTabPrevented = false;
      element('new-char-modal').listeners.keydown({
        key: 'Tab',
        shiftKey: false,
        preventDefault() { ncTabPrevented = true; },
      });
      assert.equal(ncTabPrevented, false, '#new-char-modal must not trap Tab while #auth-modal is open');
      assert.equal(context.document.activeElement, element('auth-token-input'));
      let ncEscPrevented = false;
      element('new-char-modal').listeners.keydown({
        key: 'Escape',
        preventDefault() { ncEscPrevented = true; },
      });
      assert.equal(ncEscPrevented, false, '#new-char-modal must not close on Escape while #auth-modal is open');
      assert.equal(element('new-char-modal').classList.contains('hidden'), false);
      // #auth-modal wraps Shift+Tab from input -> Unlock button, and Tab from Unlock -> input.
      let authShiftPrevented = false;
      element('auth-modal').listeners.keydown({
        key: 'Tab',
        shiftKey: true,
        preventDefault() { authShiftPrevented = true; },
      });
      assert.equal(authShiftPrevented, true);
      assert.equal(context.document.activeElement, element('auth-token-save'));
      let authTabPrevented = false;
      element('auth-modal').listeners.keydown({
        key: 'Tab',
        shiftKey: false,
        preventDefault() { authTabPrevented = true; },
      });
      assert.equal(authTabPrevented, true);
      assert.equal(context.document.activeElement, element('auth-token-input'));
      // Unlocking hides #auth-modal and restores focus into the still-open #new-char-modal draft.
      element('auth-token-input').value = 'valid-secret';
      fetchHandler = async (path) => {
        if (path === '/api/session/state') {
          return jsonResp({
            open: true,
            serverInstanceId: 'srv-41-seq',
            sessionId: 'srv-41-s1',
            stateSeq: 5,
            path: 'SeqBase.pdf',
            revision: 1,
            fields: [],
          });
        }
        if (path === '/api/sheets') {
          return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        }
        if (path === '/api/git/status') return jsonResp({ enabled: false });
        return jsonResp({ status: 'ok' });
      };
      element('auth-token-save').listeners.click();
      await flushMicrotasks();
      assert.equal(element('auth-modal').classList.contains('hidden'), true);
      assert.equal(element('new-char-modal').classList.contains('hidden'), false);
      assert.equal(element('nc-name').value, 'AuthDraft');
      assert.equal(
        context.document.activeElement,
        element('nc-create'),
        'unlocking Sign In must restore focus to the New Character modal control',
      );
      closeNewCharModal(false);

      // 43: Reauthentication clears retired WebSocket authority so refreshAll() adopts a
      // restarted server instance B immediately without waiting for a new WS broadcast.
      connectWs();
      const ws43Old = sockets[sockets.length - 1];
      ws43Old.readyState = MockWebSocket.OPEN;
      ws43Old.onopen();
      ws43Old.onmessage({
        data: JSON.stringify({
          type: 'state_updated',
          state: {
            open: true,
            serverInstanceId: 'srv-43-a',
            sessionId: 'srv-43-a-s1',
            stateSeq: 1,
            path: 'OldAuthSheet.pdf',
            revision: 1,
            fields: [],
          },
        }),
      });
      assert.equal(appState.wsAuthoritativeInstanceId, 'srv-43-a');
      fetchHandler = async (path) => {
        if (path === '/api/session/state') return jsonResp({ error: 'unauthorized' }, 401);
        return jsonResp({ status: 'ok' });
      };
      await refreshSession();
      assert.equal(element('auth-modal').classList.contains('hidden'), false);
      // Now server restarted as srv-43-b; user unlocks with new token.
      element('auth-token-input').value = 'new-token';
      fetchHandler = async (path) => {
        if (path === '/api/session/state') {
          return jsonResp({
            open: true,
            serverInstanceId: 'srv-43-b',
            sessionId: 'srv-43-b-s1',
            stateSeq: 1,
            path: 'RestartedAfterAuth.pdf',
            revision: 1,
            fields: [],
          });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        if (path === '/api/git/status') return jsonResp({ enabled: false });
        return jsonResp({ status: 'ok' });
      };
      element('auth-token-save').listeners.click();
      await flushMicrotasks();
      assert.equal(
        appState.lastServerInstanceId,
        'srv-43-b',
        'reauthentication must clear old WS authority so refreshAll adopts restarted server B',
      );
      assert.equal(appState.sheet && appState.sheet.path, 'RestartedAfterAuth.pdf');

      // 44: Delayed 50ms field-editor focus callback must NOT steal focus from Sign In modal
      // when a 401 opens #auth-modal before the timer fires.
      const beforeFieldTimers = new Set(scheduledTimers.keys());
      fetchHandler = async (path) => {
        if (path.startsWith('/api/session/field?')) {
          return jsonResp({ name: 'HP Current', value: '12', type: 'text' });
        }
        if (path === '/api/session/state') {
          return jsonResp({ error: 'unauthorized' }, 401);
        }
        return jsonResp({ status: 'ok' });
      };
      await openFieldEditorByName('HP Current');
      const fieldFocusTimerIds = [...scheduledTimers.keys()].filter((id) => !beforeFieldTimers.has(id));
      assert.equal(fieldFocusTimerIds.length, 1, 'openFieldEditorByName schedules one focus timer');
      const fmInput = element('fm-body').children[0];
      assert.ok(fmInput && fmInput.id === 'fm-input');
      // 401 opens #auth-modal and focuses #auth-token-input before the 50ms timer fires.
      await refreshSession();
      assert.equal(element('auth-modal').classList.contains('hidden'), false);
      assert.equal(context.document.activeElement, element('auth-token-input'));
      // Fire the delayed field-editor focus timer -> must NOT move focus away from #auth-token-input.
      scheduledTimers.get(fieldFocusTimerIds[0]).fn();
      assert.equal(
        context.document.activeElement,
        element('auth-token-input'),
        'delayed field-editor focus callback must not steal focus from Sign In modal',
      );
      element('auth-modal').classList.add('hidden');
      element('field-modal').classList.add('hidden');

      // 45: If Sign In opens from New Character and an Acrobat prompt suspends New Character
      // before Unlock, Unlocking focuses #am-close inside the visible Acrobat modal rather than
      // a hidden control in the suspended New Character form.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'AuthAcrobatDraft';
      element('nc-create').focus();
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') return jsonResp({ error: 'unauthorized' }, 401);
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'AuthAcrobatDraft');
      assert.equal(element('auth-modal').classList.contains('hidden'), false);
      // Acrobat prompt arrives while Sign In is open, suspending #new-char-modal.
      openAcrobatInteraction({
        id: 'srv-43-b-p-auth',
        serverInstanceId: 'srv-43-b',
        stateSeq: 5,
        kind: 'alert',
        request: { cTitle: 'Prompt Under Auth', cMsg: 'Focus am-close on unlock' },
      });
      assert.equal(element('new-char-modal').classList.contains('hidden'), true);
      assert.equal(element('acrobat-modal').classList.contains('hidden'), false);
      element('auth-token-input').value = 'ok-token';
      fetchHandler = async (path) => {
        if (path === '/api/session/state') {
          return jsonResp({
            open: true,
            busy: true,
            serverInstanceId: 'srv-43-b',
            stateSeq: 5,
            activeInteraction: {
              id: 'srv-43-b-p-auth',
              serverInstanceId: 'srv-43-b',
              stateSeq: 5,
              kind: 'alert',
              request: { cTitle: 'Prompt Under Auth', cMsg: 'Focus am-close on unlock' },
            },
          });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        if (path === '/api/git/status') return jsonResp({ enabled: false });
        return jsonResp({ status: 'ok' });
      };
      element('auth-token-save').listeners.click();
      await flushMicrotasks();
      assert.equal(
        context.document.activeElement,
        element('am-close'),
        'unlocking Sign In while Acrobat modal is visible must focus #am-close instead of hidden #nc-create',
      );
      closeAcrobatModal('srv-43-b-p-auth', 'srv-43-b', { suppressSessionRefresh: true });
      closeNewCharModal(false);

      // 46: A delayed create reply from draft A (server-reachable monotonic seq 11) must
      // NOT close a newer draft C or clear C's pending startup ownership — both when C's
      // prompt (seq 14) is still visible AND after WS has already cleared C's prompt and
      // applied seq 15 before C's HTTP reply arrives.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'DraftA';
      let resolveDraftAReply;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-43-b-draft-a', serverInstanceId: 'srv-43-b', stateSeq: 10, kind: 'alert', request: { cTitle: 'Draft A', cMsg: 'A' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-43-b-draft-a') {
          return new Promise((r) => { resolveDraftAReply = r; });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'DraftA');
      const draftASubmitPromise = submitInteraction({ button: 1, checked: false });
      // WS clears Draft A prompt before HTTP reply arrives; user opens a fresh draft C via
      // the New Character action and starts C's startup prompt (seq 14).
      closeAcrobatModal('srv-43-b-draft-a', 'srv-43-b', { suppressSessionRefresh: true });
      element('btn-new-char').listeners.click();
      element('nc-name').value = 'DraftC';
      element('nc-name').listeners.input();
      let resolveDraftCReply;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-43-b-draft-c', serverInstanceId: 'srv-43-b', stateSeq: 14, kind: 'alert', request: { cTitle: 'Draft C', cMsg: 'C' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-43-b-draft-c') {
          return new Promise((r) => { resolveDraftCReply = r; });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'DraftC');
      const draftCSubmitPromise = submitInteraction({ button: 1, checked: false });
      // WS clears C's prompt and delivers C's state_updated at seq 15 BEFORE C's HTTP reply arrives.
      closeAcrobatModal('srv-43-b-draft-c', 'srv-43-b', { suppressSessionRefresh: true });
      applySessionState(
        {
          open: true,
          serverInstanceId: 'srv-43-b',
          sessionId: 'srv-43-b-c',
          stateSeq: 15,
          path: 'DraftC.pdf',
          revision: 1,
          fields: [],
        },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      assert.equal(element('new-char-modal').classList.contains('hidden'), true);
      // Now Draft A's delayed HTTP create reply (seq 11 < 15) arrives while C is waiting on HTTP.
      // It must NOT prematurely restore C's form or clear C's startup ownership!
      resolveDraftAReply(
        jsonResp({
          status: 'ok',
          sheet: { path: 'DraftA.pdf', name: 'DraftA.pdf', is_template: false, size_bytes: 100 },
          state: { open: true, serverInstanceId: 'srv-43-b', sessionId: 'srv-43-b-a', stateSeq: 11, path: 'DraftA.pdf', revision: 1, fields: [] },
        }),
      );
      await draftASubmitPromise;
      await flushMicrotasks();
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        true,
        'delayed A reply must NOT prematurely restore C after C WS clear',
      );
      // Now C's own HTTP create reply (seq 15) arrives -> MUST close C's form cleanly!
      resolveDraftCReply(
        jsonResp({
          status: 'ok',
          sheet: { path: 'DraftC.pdf', name: 'DraftC.pdf', is_template: false, size_bytes: 100 },
          state: { open: true, serverInstanceId: 'srv-43-b', sessionId: 'srv-43-b-c', stateSeq: 15, path: 'DraftC.pdf', revision: 1, fields: [] },
        }),
      );
      await draftCSubmitPromise;
      await flushMicrotasks();
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        true,
        'C HTTP reply must still close C form cleanly after delayed A reply',
      );
      // And verify the visible-prompt case too: delayed A reply while C prompt is still visible.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'DraftA2';
      let resolveDraftA2Reply;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-43-b-draft-a2', serverInstanceId: 'srv-43-b', stateSeq: 16, kind: 'alert', request: { cTitle: 'Draft A2', cMsg: 'A2' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-43-b-draft-a2') {
          return new Promise((r) => { resolveDraftA2Reply = r; });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'DraftA2');
      const draftA2SubmitPromise = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-43-b-draft-a2', 'srv-43-b', { suppressSessionRefresh: true });
      element('btn-new-char').listeners.click();
      element('nc-name').value = 'DraftC2';
      element('nc-name').listeners.input();
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-43-b-draft-c2', serverInstanceId: 'srv-43-b', stateSeq: 18, kind: 'alert', request: { cTitle: 'Draft C2', cMsg: 'C2' } },
          }, 202);
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'DraftC2');
      resolveDraftA2Reply(
        jsonResp({
          status: 'ok',
          sheet: { path: 'DraftA2.pdf', name: 'DraftA2.pdf', is_template: false, size_bytes: 100 },
          state: { open: true, serverInstanceId: 'srv-43-b', sessionId: 'srv-43-b-a2', stateSeq: 17, path: 'DraftA2.pdf', revision: 1, fields: [] },
        }),
      );
      await draftA2SubmitPromise;
      await flushMicrotasks();
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-43-b-draft-c2');
      closeAcrobatModal('srv-43-b-draft-c2', 'srv-43-b', { suppressSessionRefresh: true });
      assert.equal(element('new-char-modal').classList.contains('hidden'), false);
      assert.equal(element('nc-name').value, 'DraftC2');
      closeNewCharModal(false);

      // 47: An unrelated successful creation B answered by this client while Draft A's
      // HTTP reply is delayed must NOT close Draft A or swallow Draft A's delayed 400 error.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'FailedDraftA';
      let resolveFailDraftA;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-43-b-fail-a', serverInstanceId: 'srv-43-b', stateSeq: 20, kind: 'alert', request: { cTitle: 'Draft A', cMsg: 'A' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-43-b-fail-a') {
          return new Promise((r) => { resolveFailDraftA = r; });
        }
        if (path === '/api/session/interaction/srv-43-b-other-b') {
          return jsonResp({
            status: 'ok',
            sheet: { path: 'Other.pdf', name: 'Other.pdf', is_template: false, size_bytes: 100 },
            state: { open: true, serverInstanceId: 'srv-43-b', sessionId: 'srv-43-b-other', stateSeq: 22, path: 'Other.pdf', revision: 1, fields: [] },
          });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'FailedDraftA');
      const failDraftAPromise = submitInteraction({ button: 1, checked: false });
      // WS clears A's prompt before A's HTTP 400 arrives.
      closeAcrobatModal('srv-43-b-fail-a', 'srv-43-b', { suppressSessionRefresh: true });
      // Another client starts creation B; this client answers B and gets a successful `res.sheet`.
      openAcrobatInteraction(
        { id: 'srv-43-b-other-b', serverInstanceId: 'srv-43-b', stateSeq: 21, kind: 'alert', request: { cTitle: 'Other Client Create', cMsg: 'B' } },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      await submitInteraction({ button: 1, checked: false });
      await flushMicrotasks();
      assert.equal(appState.sheet && appState.sheet.path, 'Other.pdf');
      // B must NOT have closed or discarded Draft A; A's delayed HTTP 400 restores Draft A + shows error.
      resolveFailDraftA(jsonResp({ error: 'Invalid character name for A' }, 400));
      await failDraftAPromise;
      await flushMicrotasks();
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        false,
        'unrelated creation B must not discard Draft A before A delayed 400 restores it',
      );
      assert.equal(element('nc-name').value, 'FailedDraftA');
      assert.equal(element('banner').textContent, 'Invalid character name for A');
      closeNewCharModal(false);

      // 48: Chained startup prompts where WS clears A and delivers B before A's HTTP 202
      // arrives, and user answers B before A's 202 advances ownership to B:
      // 48a: B fails with 400 -> draft is restored with error;
      // 48b: B succeeds with res.sheet -> draft closes cleanly instead of reopening;
      // 48c: A's delayed 202 references already-retired B with no in-flight B -> draft restores.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'ChainRaceFail';
      let resolveChainA1;
      let resolveChainB1;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-43-b-ch1-a', serverInstanceId: 'srv-43-b', stateSeq: 25, kind: 'alert', request: { cTitle: 'Step A', cMsg: 'A' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-43-b-ch1-a') {
          return new Promise((r) => { resolveChainA1 = r; });
        }
        if (path === '/api/session/interaction/srv-43-b-ch1-b') {
          return new Promise((r) => { resolveChainB1 = r; });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'ChainRaceFail');
      const ch1APromise = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-43-b-ch1-a', 'srv-43-b', { suppressSessionRefresh: true });
      openAcrobatInteraction(
        { id: 'srv-43-b-ch1-b', serverInstanceId: 'srv-43-b', stateSeq: 26, kind: 'alert', request: { cTitle: 'Step B', cMsg: 'B' } },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      const ch1BPromise = submitInteraction({ button: 1, checked: false });
      // A's HTTP 202 arrives AFTER user submitted B -> advances ownership to B.
      resolveChainA1(
        jsonResp({
          status: 'interaction_required',
          interaction: { id: 'srv-43-b-ch1-b', serverInstanceId: 'srv-43-b', stateSeq: 26, kind: 'alert', request: { cTitle: 'Step B', cMsg: 'B' } },
        }, 202),
      );
      await ch1APromise;
      closeAcrobatModal('srv-43-b-ch1-b', 'srv-43-b', { suppressSessionRefresh: true });
      resolveChainB1(jsonResp({ error: 'Chained B failed' }, 400));
      await ch1BPromise;
      await flushMicrotasks();
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        false,
        'chained B HTTP 400 after WS-first B delivery must restore draft',
      );
      assert.equal(element('nc-name').value, 'ChainRaceFail');
      assert.equal(element('banner').textContent, 'Chained B failed');
      closeNewCharModal(false);

      // 48b: Same WS-first B ordering when B succeeds -> draft must close cleanly.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'ChainRaceOk';
      let resolveChainA2;
      let resolveChainB2;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-43-b-ch2-a', serverInstanceId: 'srv-43-b', stateSeq: 27, kind: 'alert', request: { cTitle: 'Step A', cMsg: 'A' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-43-b-ch2-a') {
          return new Promise((r) => { resolveChainA2 = r; });
        }
        if (path === '/api/session/interaction/srv-43-b-ch2-b') {
          return new Promise((r) => { resolveChainB2 = r; });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'ChainRaceOk');
      const ch2APromise = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-43-b-ch2-a', 'srv-43-b', { suppressSessionRefresh: true });
      openAcrobatInteraction(
        { id: 'srv-43-b-ch2-b', serverInstanceId: 'srv-43-b', stateSeq: 28, kind: 'alert', request: { cTitle: 'Step B', cMsg: 'B' } },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      const ch2BPromise = submitInteraction({ button: 1, checked: false });
      resolveChainA2(
        jsonResp({
          status: 'interaction_required',
          interaction: { id: 'srv-43-b-ch2-b', serverInstanceId: 'srv-43-b', stateSeq: 28, kind: 'alert', request: { cTitle: 'Step B', cMsg: 'B' } },
        }, 202),
      );
      await ch2APromise;
      closeAcrobatModal('srv-43-b-ch2-b', 'srv-43-b', { suppressSessionRefresh: true });
      resolveChainB2(
        jsonResp({
          status: 'ok',
          sheet: { path: 'ChainRaceOk.pdf', name: 'ChainRaceOk.pdf', is_template: false, size_bytes: 100 },
          state: { open: true, serverInstanceId: 'srv-43-b', sessionId: 'srv-43-b-ch2', stateSeq: 29, path: 'ChainRaceOk.pdf', revision: 1, fields: [] },
        }),
      );
      await ch2BPromise;
      await flushMicrotasks();
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        true,
        'chained B HTTP 200 after WS-first B delivery must close draft instead of reopening',
      );

      // 48c: Delayed A HTTP 202 referencing already-retired B with no local B in flight restores draft.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'ChainRetiredB';
      let resolveChainA3;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-43-b-ch3-a', serverInstanceId: 'srv-43-b', stateSeq: 30, kind: 'alert', request: { cTitle: 'Step A', cMsg: 'A' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-43-b-ch3-a') {
          return new Promise((r) => { resolveChainA3 = r; });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'ChainRetiredB');
      const ch3APromise = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-43-b-ch3-a', 'srv-43-b', { suppressSessionRefresh: true });
      // Another client answered B and cleared B before A's delayed 202 arrives.
      openAcrobatInteraction(
        { id: 'srv-43-b-ch3-b', serverInstanceId: 'srv-43-b', stateSeq: 31, kind: 'alert', request: { cTitle: 'Step B', cMsg: 'B' } },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      closeAcrobatModal('srv-43-b-ch3-b', 'srv-43-b', { suppressSessionRefresh: true });
      resolveChainA3(
        jsonResp({
          status: 'interaction_required',
          interaction: { id: 'srv-43-b-ch3-b', serverInstanceId: 'srv-43-b', stateSeq: 31, kind: 'alert', request: { cTitle: 'Step B', cMsg: 'B' } },
        }, 202),
      );
      await ch3APromise;
      await flushMicrotasks();
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        false,
        'delayed 202 referencing already-retired successor with no in-flight submit must restore draft',
      );
      assert.equal(element('nc-name').value, 'ChainRetiredB');
      closeNewCharModal(false);

      // 49: Missed WS clear on reconnect: busy snapshot replacing owned prompt A with B
      // (when this client never submitted A) retires obsolete ownership so clearing B restores draft.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'ReconnectReplacedDraft';
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-43-b-rec-a', serverInstanceId: 'srv-43-b', stateSeq: 32, kind: 'alert', request: { cTitle: 'Owned A', cMsg: 'A' } },
          }, 202);
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'ReconnectReplacedDraft');
      // Reconnect busy snapshot delivers unrelated prompt B (seq 33) replacing A directly.
      applySessionState({
        open: true,
        busy: true,
        serverInstanceId: 'srv-43-b',
        stateSeq: 33,
        activeInteraction: {
          id: 'srv-43-b-rec-b',
          serverInstanceId: 'srv-43-b',
          stateSeq: 33,
          kind: 'alert',
          request: { cTitle: 'Replaced B', cMsg: 'B' },
        },
      });
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-43-b-rec-b');
      // When B clears, the suspended draft MUST be restored (not stranded behind obsolete A).
      closeAcrobatModal('srv-43-b-rec-b', 'srv-43-b', { suppressSessionRefresh: true });
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        false,
        'clearing replacement prompt B after reconnect must restore suspended draft',
      );
      assert.equal(element('nc-name').value, 'ReconnectReplacedDraft');
      closeNewCharModal(false);

      // 48d & 48e: Reversed HTTP completion order where chained B completes (400 or 200)
      // BEFORE A's delayed HTTP 202 arrives.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'ChainRevFail';
      let resolveRevFailA;
      let resolveRevFailB;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-43-b-revf-a', serverInstanceId: 'srv-43-b', stateSeq: 34, kind: 'alert', request: { cTitle: 'A', cMsg: 'A' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-43-b-revf-a') return new Promise((r) => { resolveRevFailA = r; });
        if (path === '/api/session/interaction/srv-43-b-revf-b') return new Promise((r) => { resolveRevFailB = r; });
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'ChainRevFail');
      const revFailAPromise = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-43-b-revf-a', 'srv-43-b', { suppressSessionRefresh: true });
      openAcrobatInteraction(
        { id: 'srv-43-b-revf-b', serverInstanceId: 'srv-43-b', stateSeq: 35, kind: 'alert', request: { cTitle: 'B', cMsg: 'B' } },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      const revFailBPromise = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-43-b-revf-b', 'srv-43-b', { suppressSessionRefresh: true });
      // B returns 400 BEFORE A's delayed 202 arrives.
      resolveRevFailB(jsonResp({ error: 'Reversed B failed' }, 400));
      await revFailBPromise;
      resolveRevFailA(
        jsonResp({
          status: 'interaction_required',
          interaction: { id: 'srv-43-b-revf-b', serverInstanceId: 'srv-43-b', stateSeq: 35, kind: 'alert', request: { cTitle: 'B', cMsg: 'B' } },
        }, 202),
      );
      await revFailAPromise;
      await flushMicrotasks();
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        false,
        'reversed B 400 before A 202 must restore draft',
      );
      assert.equal(element('nc-name').value, 'ChainRevFail');
      assert.equal(element('banner').textContent, 'Reversed B failed');
      closeNewCharModal(false);

      // 48e: Reversed B 200 res.sheet BEFORE A's delayed 202 arrives must close draft AND
      // perform guarded Play navigation + focus when starting in Library.
      element('tab-play').classList.remove('active');
      element('tab-library').classList.add('active');
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'ChainRevOk';
      let resolveRevOkA;
      let resolveRevOkB;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-43-b-revo-a', serverInstanceId: 'srv-43-b', stateSeq: 36, kind: 'alert', request: { cTitle: 'A', cMsg: 'A' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-43-b-revo-a') return new Promise((r) => { resolveRevOkA = r; });
        if (path === '/api/session/interaction/srv-43-b-revo-b') return new Promise((r) => { resolveRevOkB = r; });
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'ChainRevOk');
      const revOkAPromise = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-43-b-revo-a', 'srv-43-b', { suppressSessionRefresh: true });
      openAcrobatInteraction(
        { id: 'srv-43-b-revo-b', serverInstanceId: 'srv-43-b', stateSeq: 37, kind: 'alert', request: { cTitle: 'B', cMsg: 'B' } },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      const revOkBPromise = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-43-b-revo-b', 'srv-43-b', { suppressSessionRefresh: true });
      resolveRevOkB(
        jsonResp({
          status: 'ok',
          sheet: { path: 'ChainRevOk.pdf', name: 'ChainRevOk.pdf', is_template: false, size_bytes: 100 },
          state: { open: true, serverInstanceId: 'srv-43-b', sessionId: 'srv-43-b-revo', stateSeq: 38, path: 'ChainRevOk.pdf', revision: 1, fields: [] },
        }),
      );
      await revOkBPromise;
      resolveRevOkA(
        jsonResp({
          status: 'interaction_required',
          interaction: { id: 'srv-43-b-revo-b', serverInstanceId: 'srv-43-b', stateSeq: 37, kind: 'alert', request: { cTitle: 'B', cMsg: 'B' } },
        }, 202),
      );
      await revOkAPromise;
      await flushMicrotasks();
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        true,
        'reversed B 200 before A 202 must close completed draft instead of reopening it',
      );
      assert.equal(
        element('tab-play').classList.contains('active'),
        true,
        'reversed B 200 completion must switch from Library to Play once ownership resolves',
      );
      assert.equal(context.document.activeElement, element('btn-classes'));

      // 48f: If the user opens the field editor in Tools after B succeeds and before A's
      // delayed 202 arrives, A's 202 must close the draft WITHOUT stealing focus, switching
      // away from Tools, or resetting the page.
      element('tab-play').classList.remove('active');
      element('tab-tools').classList.add('active');
      appState.page = 2;
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'ChainRevFieldModal';
      let resolveRevFmA;
      let resolveRevFmB;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-43-b-revfm-a', serverInstanceId: 'srv-43-b', stateSeq: 39, kind: 'alert', request: { cTitle: 'A', cMsg: 'A' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-43-b-revfm-a') return new Promise((r) => { resolveRevFmA = r; });
        if (path === '/api/session/interaction/srv-43-b-revfm-b') return new Promise((r) => { resolveRevFmB = r; });
        if (path.startsWith('/api/session/field?')) return jsonResp({ name: 'HP Current', value: '15', type: 'text' });
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'ChainRevFieldModal');
      const revFmAPromise = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-43-b-revfm-a', 'srv-43-b', { suppressSessionRefresh: true });
      openAcrobatInteraction(
        { id: 'srv-43-b-revfm-b', serverInstanceId: 'srv-43-b', stateSeq: 40, kind: 'alert', request: { cTitle: 'B', cMsg: 'B' } },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      const revFmBPromise = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-43-b-revfm-b', 'srv-43-b', { suppressSessionRefresh: true });
      resolveRevFmB(
        jsonResp({
          status: 'ok',
          sheet: { path: 'ChainRevFieldModal.pdf', name: 'ChainRevFieldModal.pdf', is_template: false, size_bytes: 100 },
          state: { open: true, serverInstanceId: 'srv-43-b', sessionId: 'srv-43-b-revfm', stateSeq: 41, path: 'ChainRevFieldModal.pdf', revision: 1, fields: [] },
        }),
      );
      await revFmBPromise;
      // User opens the field editor in Tools before A's delayed 202 arrives.
      await openFieldEditorByName('HP Current');
      const revFmInput = element('fm-body').children[0];
      revFmInput.focus();
      resolveRevFmA(
        jsonResp({
          status: 'interaction_required',
          interaction: { id: 'srv-43-b-revfm-b', serverInstanceId: 'srv-43-b', stateSeq: 40, kind: 'alert', request: { cTitle: 'B', cMsg: 'B' } },
        }, 202),
      );
      await revFmAPromise;
      await flushMicrotasks();
      assert.equal(element('new-char-modal').classList.contains('hidden'), true);
      assert.equal(element('field-modal').classList.contains('hidden'), false);
      assert.equal(element('tab-tools').classList.contains('active'), true, 'must not switch away from Tools while field editor is open');
      assert.equal(appState.page, 2, 'must not reset page while field editor is open');
      assert.equal(context.document.activeElement, revFmInput, 'must not steal focus from open field editor');
      // Closing the field editor through its real handler and running an unobstructed Open
      // proves the completed draft instance was actually retired rather than merely hidden.
      element('fm-close').listeners.click();
      assert.equal(element('field-modal').classList.contains('hidden'), true);
      fetchHandler = async (path) => {
        if (path === '/api/session/open') {
          return jsonResp({
            status: 'ok',
            state: { open: true, serverInstanceId: 'srv-43-b', sessionId: 'srv-43-b-revfm-open', stateSeq: 42, path: 'PostRevFmOpen.pdf', revision: 1, fields: [] },
          });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await openSheet('PostRevFmOpen.pdf');
      assert.equal(
        element('tab-play').classList.contains('active'),
        true,
        'unobstructed Open after closing field editor must switch to Play (proving draft instance was cleared)',
      );
      element('tab-play').classList.remove('active');

      // 50: Ambiguous transport failure (HTTP 502) for A while replacement prompt B is visible
      // retires obsolete ownership of A so clearing B restores the draft instead of stranding it.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'Transport502Draft';
      let resolve502A;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-43-b-502-a', serverInstanceId: 'srv-43-b', stateSeq: 43, kind: 'alert', request: { cTitle: 'A', cMsg: 'A' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-43-b-502-a') return new Promise((r) => { resolve502A = r; });
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'Transport502Draft');
      const p502A = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-43-b-502-a', 'srv-43-b', { suppressSessionRefresh: true });
      openAcrobatInteraction(
        { id: 'srv-43-b-502-b', serverInstanceId: 'srv-43-b', stateSeq: 44, kind: 'alert', request: { cTitle: 'B', cMsg: 'B' } },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      resolve502A(jsonResp({ error: 'Bad Gateway' }, 502));
      await p502A;
      await flushMicrotasks();
      // B is still active; once B clears, the suspended draft must be restored.
      assert.equal(appState.activeInteraction && appState.activeInteraction.id, 'srv-43-b-502-b');
      closeAcrobatModal('srv-43-b-502-b', 'srv-43-b', { suppressSessionRefresh: true });
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        false,
        'clearing B after A received 502 must restore suspended draft',
      );
      assert.equal(element('nc-name').value, 'Transport502Draft');
      closeNewCharModal(false);

      // 51: Server restart adopting a new instance without a prompt after WS cleared A
      // restores the suspended draft instead of stranding it hidden when A later returns 502.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'RestartDraft';
      let resolveRestartA;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-43-b-rst-a', serverInstanceId: 'srv-43-b', stateSeq: 45, kind: 'alert', request: { cTitle: 'A', cMsg: 'A' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-43-b-rst-a') return new Promise((r) => { resolveRestartA = r; });
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'RestartDraft');
      const pRstA = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-43-b-rst-a', 'srv-43-b', { suppressSessionRefresh: true });
      // Server restarts to srv-51-new with no active prompt; A later returns 502.
      applySessionState(
        { open: false, serverInstanceId: 'srv-51-new', stateSeq: 1 },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      resolveRestartA(jsonResp({ error: 'Bad Gateway' }, 502));
      await pRstA;
      await flushMicrotasks();
      assert.equal(
        element('new-char-modal').classList.contains('hidden'),
        false,
        'server restart without prompt must restore suspended draft instead of stranding it',
      );
      assert.equal(element('nc-name').value, 'RestartDraft');
      closeNewCharModal(false);

      // 52: Stale interaction_rejected 409 on B (answered by another client) must NOT replay
      // over a subsequent same-operation creation success on C or reopen the completed draft;
      // genuine destination-collision 409 on B must still restore the draft and show the error.
      element('tab-play').classList.remove('active');
      element('tab-library').classList.add('active');
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'StaleConflictHero';
      let resolve52A;
      let resolve52B;
      let resolve52C;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-51-new-52-a', serverInstanceId: 'srv-51-new', operationId: 'srv-51-new-job-52', stateSeq: 2, kind: 'alert', request: { cTitle: 'A', cMsg: 'A' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-51-new-52-a') return new Promise((r) => { resolve52A = r; });
        if (path === '/api/session/interaction/srv-51-new-52-b') return new Promise((r) => { resolve52B = r; });
        if (path === '/api/session/interaction/srv-51-new-52-c') return new Promise((r) => { resolve52C = r; });
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'StaleConflictHero');
      const p52A = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-51-new-52-a', 'srv-51-new', { suppressSessionRefresh: true });
      openAcrobatInteraction(
        { id: 'srv-51-new-52-b', serverInstanceId: 'srv-51-new', operationId: 'srv-51-new-job-52', stateSeq: 3, kind: 'alert', request: { cTitle: 'B', cMsg: 'B' } },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      const p52B = submitInteraction({ button: 1, checked: false });
      // Another client answers B first -> WS clears B and opens C (same operationId).
      closeAcrobatModal('srv-51-new-52-b', 'srv-51-new', { suppressSessionRefresh: true });
      openAcrobatInteraction(
        { id: 'srv-51-new-52-c', serverInstanceId: 'srv-51-new', operationId: 'srv-51-new-job-52', stateSeq: 4, kind: 'alert', request: { cTitle: 'C', cMsg: 'C' } },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      // This client's stale reply to B gets 409 interaction_rejected.
      resolve52B(jsonResp({ error: 'interaction id mismatch (dialog already changed)', code: 'interaction_rejected' }, 409));
      await p52B;
      // Now this client answers C and completes creation.
      const p52C = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-51-new-52-c', 'srv-51-new', { suppressSessionRefresh: true });
      resolve52C(
        jsonResp({
          status: 'ok',
          sheet: { path: 'StaleConflictHero.pdf', name: 'StaleConflictHero.pdf', is_template: false, size_bytes: 100 },
          state: { open: true, serverInstanceId: 'srv-51-new', sessionId: 'srv-51-new-52-c', stateSeq: 5, path: 'StaleConflictHero.pdf', revision: 1, fields: [] },
        }),
      );
      await p52C;
      // Finally A's delayed 202 naming B arrives.
      resolve52A(
        jsonResp({
          status: 'interaction_required',
          interaction: { id: 'srv-51-new-52-b', serverInstanceId: 'srv-51-new', operationId: 'srv-51-new-job-52', stateSeq: 3, kind: 'alert', request: { cTitle: 'B', cMsg: 'B' } },
        }, 202),
      );
      await p52A;
      await flushMicrotasks();
      assert.equal(appState.sheet && appState.sheet.path, 'StaleConflictHero.pdf');
      assert.equal(element('banner').textContent, 'Loaded StaleConflictHero.pdf', 'stale interaction_rejected 409 must not overwrite success banner');
      assert.equal(element('new-char-modal').classList.contains('hidden'), true, 'completed draft must stay closed after delayed A 202');
      assert.equal(element('tab-play').classList.contains('active'), true, 'same-operation C completion must navigate to Play');
      // Genuine destination-collision 409 on B must still restore the draft and report the error.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'CollisionHero';
      let resolve52ColA;
      let resolve52ColB;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-51-new-52col-a', serverInstanceId: 'srv-51-new', operationId: 'srv-51-new-job-52col', stateSeq: 6, kind: 'alert', request: { cTitle: 'A', cMsg: 'A' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-51-new-52col-a') return new Promise((r) => { resolve52ColA = r; });
        if (path === '/api/session/interaction/srv-51-new-52col-b') return new Promise((r) => { resolve52ColB = r; });
        if (path === '/api/session/state') {
          return jsonResp({ open: true, serverInstanceId: 'srv-51-new', sessionId: 'srv-51-new-52-c', stateSeq: 5, path: 'StaleConflictHero.pdf', revision: 1, fields: [] });
        }
        if (path === '/api/sheets') return jsonResp({ sheets: appState.templates, templates: appState.templates, characters: [] });
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'CollisionHero');
      const p52ColA = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-51-new-52col-a', 'srv-51-new', { suppressSessionRefresh: true });
      openAcrobatInteraction(
        { id: 'srv-51-new-52col-b', serverInstanceId: 'srv-51-new', operationId: 'srv-51-new-job-52col', stateSeq: 7, kind: 'alert', request: { cTitle: 'B', cMsg: 'B' } },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      const p52ColB = submitInteraction({ button: 1, checked: false });
      closeAcrobatModal('srv-51-new-52col-b', 'srv-51-new', { suppressSessionRefresh: true });
      resolve52ColB(jsonResp({ error: 'CollisionHero.pdf already exists', code: 'already_exists' }, 409));
      await p52ColB;
      resolve52ColA(
        jsonResp({
          status: 'interaction_required',
          interaction: { id: 'srv-51-new-52col-b', serverInstanceId: 'srv-51-new', operationId: 'srv-51-new-job-52col', stateSeq: 7, kind: 'alert', request: { cTitle: 'B', cMsg: 'B' } },
        }, 202),
      );
      await p52ColA;
      await flushMicrotasks();
      assert.equal(element('new-char-modal').classList.contains('hidden'), false, 'genuine destination-collision 409 must restore draft');
      assert.equal(element('nc-name').value, 'CollisionHero');
      assert.equal(element('banner').textContent, 'CollisionHero.pdf already exists');
      closeNewCharModal(false);

      // 53: When the server publishes a created character over WS after clearing the prompt
      // but the final HTTP interaction reply loses its response (502), reconcile by refreshing
      // the Library while keeping the draft editable.
      openNewCharModal('templates/MPMB-2024-Blank.pdf');
      element('nc-name').value = 'LostReplyHero';
      let resolve53A;
      let published53 = false;
      let libraryFetches53 = 0;
      fetchHandler = async (path) => {
        if (path === '/api/sheets/new') {
          return jsonResp({
            status: 'interaction_required',
            interaction: { id: 'srv-51-new-53-a', serverInstanceId: 'srv-51-new', operationId: 'srv-51-new-job-53', stateSeq: 8, kind: 'alert', request: { cTitle: 'A', cMsg: 'A' } },
          }, 202);
        }
        if (path === '/api/session/interaction/srv-51-new-53-a') return new Promise((r) => { resolve53A = r; });
        if (path === '/api/sheets') {
          libraryFetches53 += 1;
          const chars = published53
            ? [{ path: 'LostReplyHero.pdf', name: 'LostReplyHero.pdf', is_template: false, size_bytes: 100 }]
            : [];
          return jsonResp({ sheets: [...appState.templates, ...chars], templates: appState.templates, characters: chars });
        }
        return jsonResp({ status: 'ok' });
      };
      await createCharacterFromTemplate('templates/MPMB-2024-Blank.pdf', 'LostReplyHero');
      assert.equal(libraryFetches53, 1);
      assert.equal(appState.characters.length, 0);
      const p53A = submitInteraction({ button: 1, checked: false });
      // Server finishes publication, clears prompt, and broadcasts new session over WS.
      published53 = true;
      closeAcrobatModal('srv-51-new-53-a', 'srv-51-new', { suppressSessionRefresh: true });
      applySessionState(
        { open: true, serverInstanceId: 'srv-51-new', sessionId: 'srv-51-new-53-s', stateSeq: 9, path: 'LostReplyHero.pdf', revision: 1, fields: [] },
        { allowAdoptNewInstance: true, fromWs: true },
      );
      // Final HTTP reply gets lost with 502.
      resolve53A(jsonResp({ error: 'Bad Gateway' }, 502));
      await p53A;
      await flushMicrotasks();
      assert.equal(libraryFetches53, 2, 'ambiguous 502 after cleared create prompt must refresh Library');
      assert.equal(
        appState.characters.some((c) => c.path === 'LostReplyHero.pdf'),
        true,
        'refreshed Library must include the published character',
      );
      assert.equal(appState.sheet && appState.sheet.path, 'LostReplyHero.pdf');
      assert.equal(element('new-char-modal').classList.contains('hidden'), false, 'draft must stay editable after ambiguous 502');
      assert.equal(element('nc-name').value, 'LostReplyHero');
      closeNewCharModal(false);

      fetchHandler = async () => jsonResp({ sheets: [] });
      appState.sheet = null;
      for (const tab of ['sheet', 'tools']) {
        switchTab(tab);
        const shortcut = element(tab + '-shortcut');
        shortcut.focus();
        shortcut.listeners.click();
        await flushMicrotasks();
        assert.ok(element('tab-library').classList.contains('active'));
        assert.equal(context.document.activeElement, element('btn-new-char'));
      }
      switchTab('play');
      element('btn-empty-new-char').listeners.click();
      assert.ok(element('tab-library').classList.contains('active'));
      assert.equal(context.document.activeElement, element('template-upload'));
      console.log('PWA_CLIENT_REGRESSIONS_OK');
    })().catch((err) => {
      console.error(err);
      process.exit(1);
    });
    """
)


class PwaClientRegressionTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("node"), "node is not installed")
    def test_offline_shell_ignores_unrelated_cache(self):
        script = r"""
        const assert = require('node:assert/strict');
        const handlers = {};
        const context = {
          URL,
          self: { addEventListener(type, handler) { handlers[type] = handler; } },
          fetch: async () => { throw new Error('offline'); },
          caches: {
            match: async () => 'unrelated app',
            open: async name => ({ match: async req => [name, req.url] }),
          },
        };
        const source = require('node:fs').readFileSync(process.argv[2], 'utf8');
        const shell = require('node:vm').runInNewContext(source + '\nCACHE_SHELL', context);
        const request = { method: 'GET', url: 'https://example.test/app.js' };
        let response;
        handlers.fetch({ request, respondWith(p) { response = p; } });
        Promise.resolve(response).then(result => assert.deepEqual(result, [shell, request.url]));
        """
        subprocess.run(["node", "--unhandled-rejections=strict", "-", str(SW_JS)],
                       input=script, text=True, check=True)

    def test_pwa_js_syntax_and_state_machine_regressions(self):
        node = shutil.which("node")
        if not node:
            self.skipTest("node is not installed")
        for script in (APP_JS, SW_JS):
            check = subprocess.run(
                [node, "--check", str(script)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(
                check.returncode,
                0,
                f"node --check failed for {script}: {check.stderr}",
            )
        run = subprocess.run(
            [node, "-", str(APP_JS)],
            input=PWA_HARNESS,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(
            run.returncode,
            0,
            f"PWA regression harness failed:\nstdout={run.stdout}\nstderr={run.stderr}",
        )
        self.assertIn("PWA_CLIENT_REGRESSIONS_OK", run.stdout)

        # Verify modal CSS layering keeps #auth-modal above #acrobat-modal above generic .modal-backdrop overlays.
        css = STYLE_CSS.read_text(encoding="utf-8")
        backdrop_match = re.search(r"\.modal-backdrop\s*\{[^}]*z-index\s*:\s*(\d+)", css)
        acrobat_match = re.search(r"#acrobat-modal\s*\{[^}]*z-index\s*:\s*(\d+)", css)
        auth_match = re.search(r"#auth-modal\s*\{[^}]*z-index\s*:\s*(\d+)", css)
        self.assertIsNotNone(backdrop_match, ".modal-backdrop must declare a z-index")
        self.assertIsNotNone(acrobat_match, "#acrobat-modal must declare a z-index")
        self.assertIsNotNone(auth_match, "#auth-modal must declare a z-index")
        self.assertGreater(
            int(acrobat_match.group(1)),
            int(backdrop_match.group(1)),
            "#acrobat-modal z-index must exceed .modal-backdrop z-index",
        )
        self.assertGreater(
            int(auth_match.group(1)),
            int(acrobat_match.group(1)),
            "#auth-modal z-index must exceed #acrobat-modal z-index",
        )


if __name__ == "__main__":
    unittest.main()
