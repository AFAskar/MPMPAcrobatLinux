(() => {
  'use strict';

  const DAMAGE_TYPES = [
    'slashing', 'piercing', 'bludgeoning', 'fire', 'cold', 'lightning',
    'thunder', 'acid', 'poison', 'necrotic', 'radiant', 'psychic', 'force', 'untyped',
  ];
  const FORMULA_PATTERN = /^[+-]?(?:\d*d\d+|\d+)(?:[+-](?:\d*d\d+|\d+))*$/;
  const TERM_PATTERN = /([+-]?)(\d*d\d+|\d+)/g;
  const MAX_HISTORY = 50;
  const STORAGE_PREFIX = 'mpmb_combat_overlay_v1:';

  let bridge = null;
  let currentSheet = null;
  let currentSheetKey = null;

  function defaultConditions() {
    return [
      { id: 'reckless', name: 'Reckless Attack', active: false, effect: 'advantage', toHit: '', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, note: 'Advantage on melee STR attacks; attacks against you have advantage.' },
      { id: 'raging', name: 'Raging', active: false, effect: 'none', toHit: '', damage: '2', damageType: 'primary', damageCrit: 'none', ac: 0, note: 'Bonus melee damage while raging.' },
      { id: 'bless', name: 'Bless', active: false, effect: 'none', toHit: '+1d4', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, note: 'Add 1d4 to attack rolls and saving throws.' },
      { id: 'blinded', name: 'Blinded', active: false, effect: 'disadvantage', toHit: '', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, note: 'Attack rolls have disadvantage.' },
      { id: 'frightened', name: 'Frightened', active: false, effect: 'disadvantage', toHit: '', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, note: 'Disadvantage while source of fear is in sight.' },
      { id: 'poisoned', name: 'Poisoned', active: false, effect: 'disadvantage', toHit: '', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, note: 'Disadvantage on attack rolls and ability checks.' },
      { id: 'prone', name: 'Prone', active: false, effect: 'disadvantage', toHit: '', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, note: 'Disadvantage on attack rolls.' },
      { id: 'restrained', name: 'Restrained', active: false, effect: 'disadvantage', toHit: '', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, note: 'Attack rolls have disadvantage; speed 0.' },
      { id: 'invisible', name: 'Invisible', active: false, effect: 'advantage', toHit: '', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, note: 'Advantage on attack rolls against targets that cannot see you.' },
    ];
  }

  let overlay = {
    prefs: {},
    extraSources: [],
    conditions: defaultConditions(),
    history: [],
  };
  const currentTurn = new Map();
  let historyOpen = false;
  let lastError = '';

  const $ = (id) => document.getElementById(id);
  const el = (tag, cls = '', text = null) => {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== null) n.textContent = text;
    return n;
  };
  const uid = () => globalThis.crypto?.randomUUID?.() || `${Date.now()}-${Math.random().toString(36).slice(2)}`;

  function normalizeMinus(s) {
    return String(s ?? '').replace(/[\u2212\u2013\u2014]/g, '-');
  }

  function parseSignedInt(raw) {
    const cleaned = normalizeMinus(raw).replace(/\s+/g, '');
    if (!/^[+-]?\d+$/.test(cleaned)) return null;
    const n = parseInt(cleaned, 10);
    return Number.isSafeInteger(n) ? n : null;
  }

  function signed(n) {
    return n < 0 ? `−${Math.abs(n)}` : `+${n}`;
  }

  function parseFormula(raw) {
    if (typeof raw !== 'string' || raw.length > 250) {
      throw Error('Use dice and integers separated by + or -, for example 2d6+3.');
    }
    const cleaned = normalizeMinus(raw).replace(/\s+/g, '').toLowerCase();
    if (!cleaned || !FORMULA_PATTERN.test(cleaned)) {
      throw Error('Use dice and integers separated by + or -, for example 2d6+3.');
    }
    const terms = [];
    for (const m of cleaned.matchAll(TERM_PATTERN)) {
      const sign = m[1] === '-' ? -1 : 1;
      const tok = m[2];
      if (tok.includes('d')) {
        const [a, b] = tok.split('d');
        const count = Number(a || 1);
        const sides = Number(b);
        if (!Number.isInteger(count) || count < 1 || count > 100 || !Number.isInteger(sides) || sides < 2 || sides > 10000) {
          throw Error('Dice must have 1–100 dice and 2–10000 sides.');
        }
        terms.push({ kind: 'dice', sign, count, sides });
      } else {
        const value = Number(tok);
        if (!Number.isSafeInteger(value) || value > 100000) {
          throw Error('Flat modifier too large.');
        }
        terms.push({ kind: 'flat', sign, value });
      }
      if (terms.length > 50) throw Error('Too many formula terms.');
    }
    return terms;
  }

  function extractSheetDamageFormula(raw) {
    const seg = String(raw ?? '').split('/')[0].trim();
    if (!seg) return null;
    try {
      parseFormula(seg);
      return seg;
    } catch (_) {}
    const norm = normalizeMinus(seg);
    const m = norm.match(/^[\ddD+\-\s]+/);
    if (!m) return null;
    const cand = m[0].trim().replace(/[+-]+$/, '').trim();
    if (!cand) return null;
    try {
      parseFormula(cand);
      return cand;
    } catch (_) {
      return null;
    }
  }

  function parseToHit(raw) {
    const trimmed = String(raw ?? '').trim();
    if (!trimmed) return { kind: 'direct' };
    const bonus = parseSignedInt(trimmed);
    if (bonus !== null) return { kind: 'attack', bonus };
    const upper = trimmed.toUpperCase();
    const abilities = ['STR', 'DEX', 'CON', 'INT', 'WIS', 'CHA'];
    const ability = abilities.find((ab) => upper.split(/\s+/).some((t) => t === ab || t.startsWith(`${ab}:`))) || null;
    if (upper.includes('DC') || ability) {
      const m = upper.match(/\d+/);
      if (m) {
        const dc = parseInt(m[0], 10);
        if (dc >= 1 && dc <= 60) return { kind: 'save', ability, dc };
      }
    }
    return { kind: 'direct' };
  }

  function randomDie(sides) {
    if (sides <= 1) return 1;
    if (globalThis.crypto?.getRandomValues) {
      const buf = new Uint32Array(1);
      const limit = 0xffffffff - (0xffffffff % sides);
      let v;
      do {
        globalThis.crypto.getRandomValues(buf);
        v = buf[0];
      } while (v >= limit);
      return (v % sides) + 1;
    }
    return Math.floor(Math.random() * sides) + 1;
  }

  // --- Persistence (localStorage overlay per sheet, never mutating PDF) ---

  function sheetOverlayKey(sheet) {
    if (!sheet || !sheet.open) return null;
    return STORAGE_PREFIX + (sheet.sheet || sheet.character?.name || 'default');
  }

  function loadOverlay(sheet) {
    const key = sheetOverlayKey(sheet);
    if (key === currentSheetKey) return;
    currentSheetKey = key;
    currentTurn.clear();
    lastError = '';
    overlay = {
      prefs: {},
      extraSources: [],
      conditions: defaultConditions(),
      history: [],
    };
    if (!key) return;
    try {
      const raw = localStorage.getItem(key);
      if (!raw) return;
      const parsed = JSON.parse(raw);
      if (parsed && typeof parsed === 'object') {
        if (parsed.prefs && typeof parsed.prefs === 'object') overlay.prefs = parsed.prefs;
        if (Array.isArray(parsed.extraSources)) overlay.extraSources = parsed.extraSources;
        if (Array.isArray(parsed.conditions) && parsed.conditions.length) overlay.conditions = parsed.conditions;
        if (Array.isArray(parsed.history)) overlay.history = parsed.history.slice(0, MAX_HISTORY);
      }
    } catch (_) {}
  }

  function saveOverlay() {
    if (!currentSheetKey) return;
    try {
      localStorage.setItem(currentSheetKey, JSON.stringify(overlay));
    } catch (_) {}
  }

  function prefsFor(key) {
    if (!overlay.prefs[key]) {
      overlay.prefs[key] = {
        repeatCount: 1,
        rollMode: 'normal',
        critThreshold: 20,
        critMode: 'dice',
        toHitAdjustment: '',
      };
    }
    return overlay.prefs[key];
  }

  // --- Sheet Attack Lookup ---

  function normalizedAttacks(sheet) {
    const actors = [];
    const pcName = (sheet.character?.name || '').trim() || 'Character';
    actors.push({
      id: 'pc',
      name: pcName,
      subtitle: (sheet.character?.classAndLevels || '').trim(),
      isCompanion: false,
      attacks: (sheet.attacks || []).map((a) => ({
        key: `pc:${a.index}`,
        name: a.name || `Attack ${a.index}`,
        toHit: a.toHit || '',
        damage: a.damage || '',
        damageType: (a.damageType || '').trim().toLowerCase() || 'untyped',
        range: a.range || '',
        description: a.description || '',
      })),
    });
    for (const comp of sheet.companions || []) {
      actors.push({
        id: comp.id,
        name: comp.name || 'Companion',
        subtitle: comp.ac ? `AC ${comp.ac}` : '',
        isCompanion: true,
        companion: comp,
        attacks: (comp.attacks || []).map((a) => ({
          key: a.key || `${comp.id}:${a.index}`,
          name: a.name || `Attack ${a.index}`,
          toHit: a.toHit || '',
          damage: a.damage || '',
          damageType: (a.damageType || '').trim().toLowerCase() || 'untyped',
          range: a.range || '',
          description: a.description || '',
        })),
      });
    }
    return actors;
  }

  function findAttack(sheet, key) {
    for (const actor of normalizedAttacks(sheet)) {
      const found = actor.attacks.find((a) => a.key === key);
      if (found) return { actor, attack: found };
    }
    return null;
  }

  // --- Roll Engine ---

  function resolveD20Pool(mode, conditions) {
    let advCount = mode === 'advantage' ? 1 : mode === 'super' ? 2 : 0;
    let hasDis = mode === 'disadvantage';
    let extra = 0;
    for (const c of conditions) {
      if (!c.active) continue;
      if (c.effect === 'advantage') advCount = Math.max(advCount, 1);
      else if (c.effect === 'extra') { advCount = Math.max(advCount, 1); extra += 1; }
      else if (c.effect === 'disadvantage') hasDis = true;
    }
    if (advCount > 0 && hasDis) return { count: 1, keepHigh: true };
    if (hasDis) return { count: 2, keepHigh: false };
    if (advCount > 0) {
      const base = mode === 'super' ? 3 : 2;
      return { count: Math.min(100, base + extra), keepHigh: true };
    }
    return { count: 1, keepHigh: true };
  }

  function rollTerms(terms, critMode, isCrit) {
    const rolled = [];
    let total = 0;
    for (const t of terms) {
      if (t.kind === 'dice') {
        const count = isCrit && critMode === 'dice' ? t.count * 2 : t.count;
        const rolls = [];
        let sum = 0;
        for (let i = 0; i < count; i++) {
          const r = randomDie(t.sides);
          rolls.push(r);
          sum += r;
        }
        const mult = isCrit && critMode === 'result' ? 2 : 1;
        const subtotal = t.sign * sum * mult;
        total += subtotal;
        rolled.push({ sign: t.sign, sides: t.sides, rolls, mult, subtotal });
      } else {
        const subtotal = t.sign * t.value;
        total += subtotal;
        rolled.push({ sign: t.sign, flat: t.value, subtotal });
      }
    }
    return { rolled, total };
  }

  function rollStrike(attack, label, prefs, extraSources, conditions) {
    const rollKind = parseToHit(attack.toHit);
    let d20Rolls = [];
    let keptIndex = 0;
    let keptD20 = 0;
    let baseBonus = 0;
    let adjRolled = [];
    let adjTotal = 0;
    let attackTotal = 0;
    let naturalOne = false;
    let critical = false;
    let hit = true;

    if (rollKind.kind === 'attack') {
      baseBonus = rollKind.bonus;
      const pool = resolveD20Pool(prefs.rollMode, conditions);
      for (let i = 0; i < pool.count; i++) d20Rolls.push(randomDie(20));
      for (let i = 1; i < d20Rolls.length; i++) {
        if ((pool.keepHigh && d20Rolls[i] > d20Rolls[keptIndex]) || (!pool.keepHigh && d20Rolls[i] < d20Rolls[keptIndex])) {
          keptIndex = i;
        }
      }
      keptD20 = d20Rolls[keptIndex];

      const adjTerms = [];
      if (prefs.toHitAdjustment && prefs.toHitAdjustment.trim()) {
        adjTerms.push(...parseFormula(prefs.toHitAdjustment));
      }
      for (const c of conditions) {
        if (c.active && c.toHit && c.toHit.trim()) {
          adjTerms.push(...parseFormula(c.toHit));
        }
      }
      const adj = rollTerms(adjTerms, 'none', false);
      adjRolled = adj.rolled;
      adjTotal = adj.total;
      attackTotal = keptD20 + baseBonus + adjTotal;
      naturalOne = keptD20 === 1;
      const thresh = Math.max(15, Math.min(20, Number(prefs.critThreshold) || 20));
      critical = !naturalOne && keptD20 >= thresh;
      hit = !naturalOne;
    }

    const damageRows = [];
    const excluded = [];
    const byType = {};
    const primaryType = attack.damageType || 'untyped';

    if (hit) {
      const dmgFormula = extractSheetDamageFormula(attack.damage);
      if (dmgFormula) {
        const terms = parseFormula(dmgFormula);
        const { rolled, total } = rollTerms(terms, prefs.critMode, critical);
        const clamped = Math.max(0, total);
        byType[primaryType] = (byType[primaryType] || 0) + clamped;
        damageRows.push({
          name: attack.name,
          damageType: primaryType,
          formula: dmgFormula,
          terms: rolled,
          total: clamped,
        });
      }

      const isAttackRoll = rollKind.kind === 'attack';

      for (const src of extraSources) {
        if (!src.enabled) continue;
        if (src.scope && src.scope !== attack.key) continue;
        let triggered = true;
        if (src.condition === 'crit') triggered = isAttackRoll && critical;
        else if (src.condition === 'noncrit') triggered = !critical;
        else if (src.condition === 'natural_gt') triggered = isAttackRoll && keptD20 > (Number(src.condValue) || 17);
        if (!triggered) {
          excluded.push(src.name);
          continue;
        }
        const terms = parseFormula(src.formula);
        const { rolled, total } = rollTerms(terms, src.critMode || 'dice', critical);
        const dtype = !src.damageType || src.damageType === 'primary' ? primaryType : src.damageType;
        byType[dtype] = (byType[dtype] || 0) + total;
        damageRows.push({
          name: src.name,
          damageType: dtype,
          formula: src.formula,
          terms: rolled,
          total,
        });
      }

      if (isAttackRoll) {
        for (const c of conditions) {
          if (!c.active || !c.damage || !c.damage.trim()) continue;
          const terms = parseFormula(c.damage);
          const { rolled, total } = rollTerms(terms, c.damageCrit || 'none', critical);
          const dtype = !c.damageType || c.damageType === 'primary' ? primaryType : c.damageType;
          byType[dtype] = (byType[dtype] || 0) + total;
          damageRows.push({
            name: c.name,
            damageType: dtype,
            formula: c.damage,
            terms: rolled,
            total,
          });
        }
      }
    }

    const totalDamage = Math.max(0, damageRows.reduce((s, r) => s + r.total, 0));
    return {
      label,
      rollKind,
      d20Rolls,
      keptIndex,
      keptD20,
      baseBonus,
      adjRolled,
      adjTotal,
      attackTotal,
      naturalOne,
      critical,
      hit,
      damageRows,
      excluded,
      totalDamage,
      byType,
    };
  }

  function formatStrikeLine(actorName, st) {
    let head = '';
    if (st.rollKind.kind === 'attack') {
      const tag = st.naturalOne ? ' [MISS / NAT 1]' : st.critical ? ' [CRIT]' : '';
      head = `${actorName} — ${st.label}: d20 [${st.d20Rolls.join(', ')}] → ${st.keptD20} ${signed(st.baseBonus + st.adjTotal)} = ${st.attackTotal}${tag}`;
    } else if (st.rollKind.kind === 'save') {
      head = `${actorName} — ${st.label} (${st.rollKind.ability || 'Save'} DC ${st.rollKind.dc})`;
    } else {
      head = `${actorName} — ${st.label}`;
    }
    if (!st.hit) return head;
    const parts = st.damageRows.map((r) => `${r.name}: ${r.total} ${r.damageType}`);
    return parts.length ? `${head} → ${st.totalDamage} dmg (${parts.join('; ')})` : head;
  }

  function pushHistory(label, headline, breakdown) {
    overlay.history.unshift({ id: uid(), time: Date.now(), label, headline, breakdown });
    if (overlay.history.length > MAX_HISTORY) overlay.history.length = MAX_HISTORY;
    saveOverlay();
  }

  function turnTotals() {
    let totalDamage = 0;
    const byType = {};
    const chips = [];
    for (const res of currentTurn.values()) {
      totalDamage += res.totalDamage;
      for (const [k, v] of Object.entries(res.byType)) {
        byType[k] = (byType[k] || 0) + v;
      }
      for (const st of res.strikes) {
        let summary = `${st.totalDamage} dmg`;
        if (st.rollKind.kind === 'attack') {
          summary = st.naturalOne
            ? `${st.attackTotal} (Nat 1)`
            : st.critical
              ? `${st.attackTotal} CRIT · ${st.totalDamage}`
              : `${st.attackTotal} · ${st.totalDamage}`;
        } else if (st.rollKind.kind === 'save') {
          summary = `${st.rollKind.ability || 'Save'} DC ${st.rollKind.dc} · ${st.totalDamage}`;
        }
        chips.push({ name: st.label, summary, critical: st.critical, miss: !st.hit });
      }
    }
    return { totalDamage, byType, chips };
  }

  function formatTurnBreakdown() {
    if (currentTurn.size === 0) return '';
    const t = turnTotals();
    const typeStr = Object.entries(t.byType).map(([k, v]) => `${v} ${k}`).join(', ');
    const lines = [
      typeStr
        ? `Combat Turn — Total damage: ${t.totalDamage} (${typeStr})`
        : `Combat Turn — Total damage: ${t.totalDamage}`,
    ];
    for (const res of currentTurn.values()) {
      for (const st of res.strikes) lines.push(formatStrikeLine(res.actorName, st));
    }
    return lines.join('\n');
  }

  function rollAction(key) {
    if (!currentSheet) return;
    try {
      const found = findAttack(currentSheet, key);
      if (!found) return;
      const { actor, attack } = found;
      const prefs = prefsFor(key);
      const count = Math.max(1, Math.min(6, Number(prefs.repeatCount) || 1));
      const strikes = [];
      let totalDamage = 0;
      const byType = {};
      for (let i = 0; i < count; i++) {
        const lbl = count > 1 ? `${attack.name} #${i + 1}` : attack.name;
        const st = rollStrike(attack, lbl, prefs, overlay.extraSources, overlay.conditions);
        strikes.push(st);
        totalDamage += st.totalDamage;
        for (const [k, v] of Object.entries(st.byType)) byType[k] = (byType[k] || 0) + v;
      }
      const res = { key, actorName: actor.name, actionName: attack.name, strikes, totalDamage, byType };
      currentTurn.set(key, res);
      pushHistory(
        `${actor.name} — ${attack.name}`,
        `${totalDamage} dmg`,
        strikes.map((s) => formatStrikeLine(actor.name, s)).join('\n')
      );
      lastError = '';
      render(currentSheet);
    } catch (e) {
      lastError = e.message || String(e);
      render(currentSheet);
    }
  }

  function rerollStrike(key, idx) {
    if (!currentSheet) return;
    try {
      const found = findAttack(currentSheet, key);
      const existing = currentTurn.get(key);
      if (!found || !existing || !existing.strikes[idx]) return;
      const { actor, attack } = found;
      const prefs = prefsFor(key);
      const st = rollStrike(attack, existing.strikes[idx].label, prefs, overlay.extraSources, overlay.conditions);
      existing.strikes[idx] = st;
      existing.totalDamage = existing.strikes.reduce((s, x) => s + x.totalDamage, 0);
      existing.byType = {};
      for (const s of existing.strikes) {
        for (const [k, v] of Object.entries(s.byType)) existing.byType[k] = (existing.byType[k] || 0) + v;
      }
      pushHistory(`Reroll: ${st.label}`, `${st.totalDamage} dmg`, formatStrikeLine(actor.name, st));
      lastError = '';
      render(currentSheet);
    } catch (e) {
      lastError = e.message || String(e);
      render(currentSheet);
    }
  }

  function rollAll() {
    if (!currentSheet) return;
    try {
      const actors = normalizedAttacks(currentSheet);
      const allKeys = actors.flatMap((a) => a.attacks.map((x) => x.key));
      if (!allKeys.length) {
        lastError = 'No attacks on this character sheet yet.';
        render(currentSheet);
        return;
      }
      currentTurn.clear();
      for (const actor of actors) {
        for (const attack of actor.attacks) {
          const prefs = prefsFor(attack.key);
          const count = Math.max(1, Math.min(6, Number(prefs.repeatCount) || 1));
          const strikes = [];
          let totalDamage = 0;
          const byType = {};
          for (let i = 0; i < count; i++) {
            const lbl = count > 1 ? `${attack.name} #${i + 1}` : attack.name;
            const st = rollStrike(attack, lbl, prefs, overlay.extraSources, overlay.conditions);
            strikes.push(st);
            totalDamage += st.totalDamage;
            for (const [k, v] of Object.entries(st.byType)) byType[k] = (byType[k] || 0) + v;
          }
          currentTurn.set(attack.key, {
            key: attack.key,
            actorName: actor.name,
            actionName: attack.name,
            strikes,
            totalDamage,
            byType,
          });
        }
      }
      const t = turnTotals();
      pushHistory('Roll All', `${t.totalDamage} total dmg`, formatTurnBreakdown());
      lastError = '';
      render(currentSheet);
    } catch (e) {
      lastError = e.message || String(e);
      render(currentSheet);
    }
  }

  function rollCheck(label, bonusRaw) {
    const bonus = parseSignedInt(bonusRaw) ?? 0;
    const d20 = randomDie(20);
    const total = d20 + bonus;
    const breakdown = `${label}: d20 [${d20}] ${signed(bonus)} = ${total}`;
    pushHistory(label, String(total), breakdown);
    bridge?.showBanner?.(`${label}: ${total} (d20: ${d20} ${signed(bonus)})`, 'ok');
    renderHistoryDrawer();
  }

  async function copyText(text) {
    if (!text) return;
    try {
      await navigator.clipboard.writeText(text);
      bridge?.showBanner?.('Copied combat breakdown', 'ok');
    } catch (_) {
      const ta = el('textarea');
      ta.value = text;
      document.body.append(ta);
      ta.select();
      document.execCommand('copy');
      ta.remove();
      bridge?.showBanner?.('Copied combat breakdown', 'ok');
    }
  }

  // --- Faceted SVG Polyhedral Dice (inspired by CombatDashboard) ---

  function svgNode(tag, attrs = {}) {
    const x = document.createElementNS('http://www.w3.org/2000/svg', tag);
    for (const [k, v] of Object.entries(attrs)) x.setAttribute(k, v);
    return x;
  }

  function dieIcon(n, sides, kept = false, isDamage = false) {
    const cls = `cb-die${kept ? ' kept' : ''}${isDamage ? ' damage-die' : ''}${![6, 20].includes(sides) ? ' generic' : ''}`;
    const wrap = el('span', cls);
    wrap.title = `d${sides}: ${n}${kept ? ' (kept)' : ''}`;
    wrap.setAttribute('role', 'img');
    wrap.setAttribute('aria-label', wrap.title);
    const svg = svgNode('svg', { viewBox: '0 0 64 68', 'aria-hidden': 'true' });
    const poly = (points, c) => svg.append(svgNode('polygon', { points, class: c }));
    if (sides === 20) {
      poly('32,2 59,18 59,49 32,66 5,49 5,18', 'outline');
      poly('32,2 12,20 52,20', 'facet');
      poly('32,2 5,18 12,20', 'facet');
      poly('32,2 52,20 59,18', 'facet');
      poly('5,18 5,49 12,20', 'facet');
      poly('59,18 52,20 59,49', 'facet');
      poly('5,49 12,20 32,54', 'facet');
      poly('59,49 52,20 32,54', 'facet');
      poly('5,49 32,54 32,66', 'facet');
      poly('59,49 32,54 32,66', 'facet');
      poly('12,20 52,20 32,54', 'outline');
    } else if (sides === 6) {
      poly('14,5 50,5 60,15 60,53 50,63 14,63 4,53 4,15', 'outline');
      poly('14,5 50,5 47,19 17,19', 'facet');
      poly('50,5 60,15 60,53 47,49 47,19', 'facet');
      poly('14,63 50,63 47,49 17,49', 'facet');
      poly('14,5 4,15 4,53 17,49 17,19', 'facet');
      poly('17,19 47,19 47,49 17,49', 'outline');
    } else {
      poly('32,3 59,18 59,50 32,65 5,50 5,18', 'outline');
    }
    const text = svgNode('text', { x: '32', y: sides === 6 ? '34' : sides === 20 ? '30' : '29' });
    text.textContent = String(n);
    svg.append(text);
    if (![6, 20].includes(sides)) {
      const lbl = svgNode('text', { x: '32', y: '48', class: 'sides-label' });
      lbl.textContent = `d${sides}`;
      svg.append(lbl);
    }
    wrap.append(svg);
    return wrap;
  }

  function renderDamageTerms(terms) {
    const wrap = el('div', 'cb-dmg-roll');
    terms.forEach((t, i) => {
      if (t.sign < 0 || i > 0) wrap.append(el('span', 'cb-sym', t.sign < 0 ? '−' : '+'));
      const grp = el('span', 'cb-dmg-term');
      if (t.rolls) {
        t.rolls.forEach((r) => grp.append(dieIcon(r, t.sides, false, true)));
        if (t.mult > 1) grp.append(el('span', 'cb-sym', `×${t.mult}`));
      } else {
        grp.append(el('span', 'cb-flat', String(t.flat)));
      }
      wrap.append(grp);
    });
    return wrap;
  }

  // --- UI Rendering ---

  function activeAcDelta() {
    return overlay.conditions.reduce((s, c) => s + (c.active ? Number(c.ac) || 0 : 0), 0);
  }

  function toggleHistory(open) {
    historyOpen = open;
    const panel = $('cb-history-panel');
    if (panel) panel.classList.toggle('hidden', !open);
    const btn = $('cb-btn-history');
    if (btn) btn.setAttribute('aria-expanded', String(open));
    if (open) renderHistoryDrawer();
  }

  function renderHistoryDrawer() {
    const list = $('cb-history-list');
    if (!list) return;
    list.replaceChildren();
    if (!overlay.history.length) {
      list.append(el('p', 'muted small-text', 'No rolls yet.'));
      return;
    }
    for (const h of overlay.history) {
      const item = el('div', 'cb-history-item');
      const head = el('div', 'cb-history-head');
      const title = el('div');
      title.append(el('strong', '', h.label), el('small', 'muted', ` · ${new Date(h.time).toLocaleTimeString()}`));
      const right = el('div', 'seg-group');
      right.append(el('span', 'status-badge ok', h.headline));
      const cp = el('button', 'btn small', 'Copy');
      cp.type = 'button';
      cp.onclick = () => copyText(h.breakdown);
      right.append(cp);
      head.append(title, right);
      const pre = el('pre', 'cb-history-pre', h.breakdown);
      item.append(head, pre);
      list.append(item);
    }
  }

  function renderTurnTotals() {
    const box = $('cb-turn-totals');
    if (!box) return;
    const copyBtn = $('cb-btn-copy');
    if (currentTurn.size === 0) {
      box.classList.add('hidden');
      if (copyBtn) copyBtn.disabled = true;
      return;
    }
    box.classList.remove('hidden');
    if (copyBtn) copyBtn.disabled = false;
    const t = turnTotals();
    box.replaceChildren();

    const top = el('div', 'cb-totals-top');
    const main = el('div', 'cb-totals-main');
    main.append(el('span', 'cb-totals-label', 'Turn Total'), el('strong', 'cb-totals-num', String(t.totalDamage)));
    const types = el('div', 'cb-totals-types');
    for (const [k, v] of Object.entries(t.byType)) {
      const pill = el('span', 'cb-type-pill');
      pill.append(document.createTextNode(`${k} `), el('b', '', String(v)));
      types.append(pill);
    }
    const clearBtn = el('button', 'btn small', 'Clear');
    clearBtn.type = 'button';
    clearBtn.onclick = () => { currentTurn.clear(); render(currentSheet); };
    top.append(main, types, clearBtn);
    box.append(top);

    if (t.chips.length) {
      const chipsRow = el('div', 'cb-totals-chips');
      for (const ch of t.chips) {
        const chip = el('span', `cb-attack-chip${ch.critical ? ' crit' : ''}${ch.miss ? ' miss' : ''}`);
        chip.append(document.createTextNode(`${ch.name}: `), el('b', '', ch.summary));
        chipsRow.append(chip);
      }
      box.append(chipsRow);
    }
  }

  function renderStrikeCard(attackKey, st, idx, showLabel) {
    const card = el('div', `cb-strike${st.critical ? ' crit' : ''}${st.naturalOne ? ' miss' : ''}`);
    const head = el('div', 'cb-strike-head');
    if (showLabel) head.append(el('strong', 'cb-strike-name', st.label));

    if (st.rollKind.kind === 'attack') {
      const eq = el('div', 'cb-strike-eq');
      eq.append(
        document.createTextNode(`${st.keptD20} ${signed(st.baseBonus + st.adjTotal)} = `),
        el('strong', '', String(st.attackTotal)),
        document.createTextNode(' to hit')
      );
      head.append(eq);
      if (st.critical) head.append(el('span', 'cb-status crit', 'CRITICAL'));
      else if (st.naturalOne) head.append(el('span', 'cb-status miss', 'MISS'));
    } else if (st.rollKind.kind === 'save') {
      head.append(el('span', 'cb-status save', `${st.rollKind.ability || 'Save'} DC ${st.rollKind.dc}`));
    }

    const reroll = el('button', 'btn small cb-reroll', '↻');
    reroll.type = 'button';
    reroll.title = `Reroll ${st.label}`;
    reroll.onclick = () => rerollStrike(attackKey, idx);
    head.append(reroll);
    card.append(head);

    if (st.rollKind.kind === 'attack') {
      const diceRow = el('div', 'cb-dice-row');
      st.d20Rolls.forEach((d, di) => diceRow.append(dieIcon(d, 20, di === st.keptIndex, false)));
      for (const adj of st.adjRolled) {
        diceRow.append(el('span', 'cb-sym', adj.sign < 0 ? '−' : '+'));
        if (adj.rolls) adj.rolls.forEach((r) => diceRow.append(dieIcon(r, adj.sides, false, true)));
        else diceRow.append(el('span', 'cb-flat', String(adj.flat)));
      }
      card.append(diceRow);
    }

    if (st.hit) {
      const dmgBox = el('div', 'cb-dmg-summary');
      dmgBox.append(el('strong', 'cb-dmg-num', String(st.totalDamage)));
      const types = el('div', 'cb-dmg-types');
      for (const [k, v] of Object.entries(st.byType)) {
        types.append(el('span', 'cb-type-pill', `${v} ${k}`));
      }
      dmgBox.append(types);
      card.append(dmgBox);

      if (st.damageRows.length || st.excluded.length) {
        const det = el('details', 'cb-roll-details');
        det.append(el('summary', '', 'Damage dice'));
        for (const r of st.damageRows) {
          const row = el('div', 'cb-dmg-row');
          const lbl = el('div', 'cb-dmg-row-name');
          lbl.append(el('span', '', r.name), el('span', 'cb-type-tag', r.damageType));
          row.append(lbl, renderDamageTerms(r.terms), el('strong', 'cb-dmg-row-tot', String(r.total)));
          det.append(row);
        }
        if (st.excluded.length) {
          det.append(el('div', 'muted small-text', `Not triggered: ${st.excluded.join(', ')}`));
        }
        card.append(det);
      }
    }
    return card;
  }

  function renderActorCards(sheet) {
    const root = $('cb-actor-cards');
    if (!root) return;
    root.replaceChildren();
    const actors = normalizedAttacks(sheet);

    for (const actor of actors) {
      const card = el('div', 'card cb-actor-card');
      const head = el('div', 'card-header-row');
      const left = el('div');
      left.append(el('div', 'card-title', actor.isCompanion ? `Companion — ${actor.name}` : actor.name));
      if (actor.subtitle) left.append(el('div', 'muted small-text', actor.subtitle));
      head.append(left);

      if (actor.isCompanion && actor.companion) {
        const comp = actor.companion;
        const hpWrap = el('div', 'seg-group');
        const hpCur = parseSignedInt(comp.hpCurrent) ?? 0;
        const hpMax = parseSignedInt(comp.hpMax) ?? 0;
        hpWrap.append(el('span', 'status-badge', `HP ${comp.hpCurrent || '—'}/${comp.hpMax || '—'}`));
        for (const delta of [-5, -1, 1, 5]) {
          const b = el('button', `btn small ${delta < 0 ? 'danger' : 'success'}`, delta > 0 ? `+${delta}` : String(delta));
          b.type = 'button';
          b.onclick = () => {
            const next = Math.max(0, hpCur + delta);
            const clamped = hpMax > 0 ? Math.min(hpMax, next) : next;
            bridge?.editField?.(comp.hpField, String(clamped));
          };
          hpWrap.append(b);
        }
        head.append(hpWrap);
      }
      card.append(head);

      if (!actor.attacks.length) {
        card.append(el('p', 'muted small-text', 'No attacks found on the sheet yet. Add weapons on the Sheet tab and they appear here automatically.'));
      } else {
        for (const atk of actor.attacks) {
          const block = el('div', 'cb-action-block');
          const top = el('div', 'cb-action-top');
          const info = el('div', 'cb-action-info');
          info.append(el('strong', 'cb-action-name', atk.name));
          const metaParts = [atk.toHit, atk.damage && `${atk.damage} ${atk.damageType}`.trim(), atk.range].filter(Boolean);
          info.append(el('div', 'muted small-text', metaParts.join(' • ')));
          if (atk.description) info.append(el('div', 'muted small-text', atk.description));

          const ctrls = el('div', 'cb-action-ctrls');
          const prefs = prefsFor(atk.key);
          const rk = parseToHit(atk.toHit);

          const cntSel = el('select', 'cb-mini-select');
          cntSel.setAttribute('aria-label', `${atk.name} attack count`);
          for (let n = 1; n <= 6; n++) {
            const o = el('option', '', `${n}×`);
            o.value = String(n);
            if (prefs.repeatCount === n) o.selected = true;
            cntSel.append(o);
          }
          cntSel.onchange = () => { prefs.repeatCount = Number(cntSel.value); saveOverlay(); };
          ctrls.append(cntSel);

          if (rk.kind === 'attack') {
            const modeSel = el('select', 'cb-mini-select');
            modeSel.setAttribute('aria-label', `${atk.name} roll mode`);
            [['normal', 'Normal'], ['advantage', 'Adv'], ['disadvantage', 'Dis'], ['super', '3d20']].forEach(([v, l]) => {
              const o = el('option', '', l);
              o.value = v;
              if (prefs.rollMode === v) o.selected = true;
              modeSel.append(o);
            });
            modeSel.onchange = () => { prefs.rollMode = modeSel.value; saveOverlay(); };
            ctrls.append(modeSel);

            const critSel = el('select', 'cb-mini-select');
            critSel.setAttribute('aria-label', `${atk.name} crit threshold`);
            [20, 19, 18].forEach((c) => {
              const o = el('option', '', `Crit ${c}+`);
              o.value = String(c);
              if (Number(prefs.critThreshold) === c) o.selected = true;
              critSel.append(o);
            });
            critSel.onchange = () => { prefs.critThreshold = Number(critSel.value); saveOverlay(); };
            ctrls.append(critSel);
          }

          const rollBtn = el('button', 'btn small accent', 'Roll');
          rollBtn.type = 'button';
          rollBtn.onclick = () => rollAction(atk.key);
          ctrls.append(rollBtn);

          top.append(info, ctrls);
          block.append(top);

          const res = currentTurn.get(atk.key);
          if (res) {
            const resWrap = el('div', 'cb-inline-res');
            if (res.strikes.length > 1) {
              const sumBar = el('div', 'cb-action-sum');
              sumBar.append(el('strong', '', `Total: ${res.totalDamage} dmg`));
              for (const [k, v] of Object.entries(res.byType)) sumBar.append(el('span', 'cb-type-pill', `${v} ${k}`));
              resWrap.append(sumBar);
            }
            const grid = el('div', 'cb-strikes-grid');
            res.strikes.forEach((st, idx) => grid.append(renderStrikeCard(atk.key, st, idx, res.strikes.length > 1)));
            resWrap.append(grid);
            block.append(resWrap);
          }

          card.append(block);
        }
      }
      root.append(card);
    }
  }

  function renderConditions() {
    const root = $('cb-conditions-list');
    if (!root) return;
    root.replaceChildren();
    const activeCount = overlay.conditions.filter((c) => c.active).length;
    const badge = $('cb-cond-count');
    if (badge) badge.textContent = activeCount ? `${activeCount} active` : 'None active';
    const clr = $('cb-cond-clear');
    if (clr) clr.classList.toggle('hidden', activeCount === 0);

    for (const c of overlay.conditions) {
      const chip = el('button', `cb-cond-chip${c.active ? ' active' : ''}`, c.name);
      chip.type = 'button';
      const meta = [
        c.effect !== 'none' ? c.effect : '',
        c.toHit ? `Hit ${c.toHit}` : '',
        c.damage ? `Dmg +${c.damage}` : '',
        c.ac ? `AC ${signed(Number(c.ac))}` : '',
      ].filter(Boolean).join(' · ');
      chip.title = [meta, c.note].filter(Boolean).join(' — ');
      chip.onclick = () => {
        c.active = !c.active;
        saveOverlay();
        render(currentSheet);
      };
      root.append(chip);
    }
  }

  function renderExtraSources() {
    const root = $('cb-sources-list');
    if (!root) return;
    root.replaceChildren();
    if (!overlay.extraSources.length) {
      root.append(el('p', 'muted small-text', 'Add situational damage (Hex, Hunter’s Mark, Sneak Attack, Smite, Brutal Critical) to auto-include on attack rolls.'));
      return;
    }
    overlay.extraSources.forEach((src, idx) => {
      const row = el('div', 'cb-src-row');
      const lbl = el('label', 'cb-src-toggle');
      const chk = el('input');
      chk.type = 'checkbox';
      chk.checked = !!src.enabled;
      chk.onchange = () => { src.enabled = chk.checked; saveOverlay(); };
      lbl.append(chk, el('strong', '', src.name));
      const meta = el('span', 'muted small-text', `${src.formula} ${src.damageType}${src.condition !== 'always' ? ` · ${src.condition}` : ''}`);
      const del = el('button', 'btn small danger', '✕');
      del.type = 'button';
      del.setAttribute('aria-label', `Remove ${src.name}`);
      del.onclick = () => { overlay.extraSources.splice(idx, 1); saveOverlay(); renderExtraSources(); };
      row.append(lbl, meta, del);
      root.append(row);
    });
  }

  function renderVitalsAndSheetControls(sheet) {
    const v = sheet.vitals || {};
    const acDelta = activeAcDelta();
    const baseAc = parseSignedInt(v.ac);
    const acEl = $('cb-ac');
    if (acEl) {
      acEl.textContent = acDelta !== 0 && baseAc !== null
        ? `${baseAc + acDelta} (${signed(acDelta)})`
        : (v.ac || '—');
    }
    const initBtn = $('cb-init-btn');
    if (initBtn) {
      initBtn.textContent = `Init ${v.init || '—'} 🎲`;
      initBtn.onclick = () => rollCheck('Initiative', v.init || '0');
    }
    if ($('cb-speed')) $('cb-speed').textContent = v.speed || '—';
    if ($('cb-prof')) $('cb-prof').textContent = v.proficiency || '—';
    const dcWrap = $('cb-dc-wrap');
    const dc1 = (sheet.spellcasting?.dc1 || '').trim();
    if (dcWrap) {
      dcWrap.classList.toggle('hidden', !dc1);
      if ($('cb-dc')) $('cb-dc').textContent = dc1 || '—';
    }
    const inspBtn = $('cb-insp-btn');
    if (inspBtn) {
      inspBtn.className = `btn small ${v.inspiration ? 'accent' : ''}`;
      inspBtn.textContent = v.inspiration ? '★ Inspired' : '☆ Inspiration';
      inspBtn.onclick = () => bridge?.activateField?.('Inspiration');
    }

    // HP
    const cur = parseSignedInt(v.hpCurrent);
    const max = parseSignedInt(v.hpMax);
    if ($('cb-hp-cur')) $('cb-hp-cur').textContent = v.hpCurrent || '—';
    if ($('cb-hp-max')) $('cb-hp-max').textContent = v.hpMax || '—';
    const pct = cur !== null && max !== null && max > 0 ? Math.max(0, Math.min(100, (cur / max) * 100)) : 0;
    const fill = $('cb-hp-bar');
    if (fill) {
      fill.style.width = `${pct}%`;
      fill.style.background = pct <= 25 ? 'var(--danger)' : pct <= 50 ? 'var(--warn)' : 'var(--success)';
    }
    const tempWrap = $('cb-hp-temp-wrap');
    const tempVal = (v.hpTemp || '').trim();
    if (tempWrap) {
      tempWrap.classList.toggle('hidden', !tempVal || tempVal === '0');
      if ($('cb-hp-temp')) $('cb-hp-temp').textContent = tempVal;
    }

    // Resources (sheet-backed)
    const resCard = $('cb-resources-card');
    const resList = $('cb-resources-list');
    const resources = sheet.resources || [];
    if (resCard && resList) {
      resCard.classList.toggle('hidden', !resources.length && !(sheet.spellSlots || []).length);
      resList.replaceChildren();
      for (const r of resources) {
        const row = el('div', 'row-card');
        const usedNum = parseSignedInt(r.used) ?? 0;
        const maxNum = parseSignedInt(r.max) ?? 0;
        const info = el('div', 'row-main');
        info.append(
          el('div', 'row-title', r.name),
          el('div', 'row-sub', `${r.recovery || 'Resource'} · Used ${usedNum}${r.max ? ` / ${r.max}` : ''}`)
        );
        const ctrls = el('div', 'seg-group');
        const minus = el('button', 'btn small', '−');
        minus.type = 'button';
        minus.onclick = () => bridge?.editField?.(r.usedField, String(Math.max(0, usedNum - 1)));
        const plus = el('button', 'btn small accent', '+ Use');
        plus.type = 'button';
        plus.disabled = maxNum > 0 && usedNum >= maxNum;
        plus.onclick = () => {
          const next = usedNum + 1;
          bridge?.editField?.(r.usedField, String(maxNum > 0 ? Math.min(maxNum, next) : next));
        };
        ctrls.append(minus, plus);
        row.append(info, ctrls);
        resList.append(row);
      }
      for (const sl of sheet.spellSlots || []) {
        const row = el('div', 'row-card');
        const info = el('div', 'row-main');
        info.append(el('div', 'row-title', sl.label), el('div', 'row-sub', `${sl.used} / ${sl.total} used`));
        const pips = el('div', 'slot-pips');
        (sl.boxes || []).forEach((b, i) => {
          const pip = el('button', `slot-pip${b.checked ? ' used' : ''}`, String(i + 1));
          pip.type = 'button';
          pip.title = b.field;
          pip.onclick = () => bridge?.activateField?.(b.field);
          pips.append(pip);
        });
        row.append(info, pips);
        resList.append(row);
      }
    }

    // Quick Abilities & Saves
    const abRoot = $('cb-abilities-strip');
    if (abRoot) {
      abRoot.replaceChildren();
      for (const ab of sheet.abilities || []) {
        const box = el('div', 'cb-ab-box');
        box.append(el('div', 'vital-label', `${ab.label} (${ab.score || '—'})`));
        const btns = el('div', 'cb-ab-btns');
        const chk = el('button', 'btn small', `Chk ${ab.modifier || '+0'}`);
        chk.type = 'button';
        chk.onclick = () => rollCheck(`${ab.label} Check`, ab.modifier || '0');
        const sav = el('button', 'btn small', `Save ${ab.saveProf ? '● ' : ''}${ab.saveMod || ab.modifier || '+0'}`);
        sav.type = 'button';
        sav.onclick = () => rollCheck(`${ab.label} Save`, ab.saveMod || ab.modifier || '0');
        btns.append(chk, sav);
        box.append(btns);
        abRoot.append(box);
      }
    }

    // Currency (sheet-backed)
    const currRoot = $('cb-currency-grid');
    const c = sheet.currency || {};
    if ($('cb-gp-summary')) $('cb-gp-summary').textContent = `${c.gp || '0'} GP`;
    if (currRoot) {
      currRoot.replaceChildren();
      [
        ['CP', 'Copper Pieces', c.cp],
        ['SP', 'Silver Pieces', c.sp],
        ['EP', 'Electrum Pieces', c.ep],
        ['GP', 'Gold Pieces', c.gp],
        ['PP', 'Platinum Pieces', c.pp],
      ].forEach(([lbl, field, val]) => {
        const curNum = parseSignedInt(val) ?? 0;
        const cell = el('div', 'cb-coin-cell');
        cell.append(el('span', 'vital-label', lbl));
        const ctrls = el('div', 'seg-group');
        const m = el('button', 'btn small', '−');
        m.type = 'button';
        m.onclick = () => bridge?.editField?.(field, String(Math.max(0, curNum - 1)));
        const n = el('strong', 'cb-coin-val', String(curNum));
        const p = el('button', 'btn small', '+');
        p.type = 'button';
        p.onclick = () => bridge?.editField?.(field, String(curNum + 1));
        ctrls.append(m, n, p);
        cell.append(ctrls);
        currRoot.append(cell);
      });
    }
  }

  function render(sheet) {
    currentSheet = sheet;
    const empty = $('combat-empty');
    const content = $('combat-content');
    if (!empty || !content) return;
    if (!sheet || !sheet.open) {
      empty.classList.remove('hidden');
      content.classList.add('hidden');
      return;
    }
    loadOverlay(sheet);
    empty.classList.add('hidden');
    content.classList.remove('hidden');

    const errEl = $('cb-error');
    if (errEl) {
      errEl.textContent = lastError;
      errEl.classList.toggle('hidden', !lastError);
    }

    renderVitalsAndSheetControls(sheet);
    renderTurnTotals();
    renderActorCards(sheet);
    renderConditions();
    renderExtraSources();
    if (historyOpen) renderHistoryDrawer();
  }

  function bindStaticControls() {
    $('cb-btn-go-library')?.addEventListener('click', () => bridge?.openLibrary?.());
    $('cb-btn-roll-all')?.addEventListener('click', rollAll);
    $('cb-btn-copy')?.addEventListener('click', () => copyText(formatTurnBreakdown()));
    $('cb-btn-history')?.addEventListener('click', () => toggleHistory(!historyOpen));
    $('cb-history-close')?.addEventListener('click', () => toggleHistory(false));
    $('cb-history-clear')?.addEventListener('click', () => {
      overlay.history = [];
      saveOverlay();
      renderHistoryDrawer();
    });
    $('cb-btn-short-rest')?.addEventListener('click', () => bridge?.invokeMenu?.('ShortRestButton'));
    $('cb-btn-long-rest')?.addEventListener('click', () => bridge?.invokeMenu?.('LongRestButton'));

    document.querySelectorAll('[data-cb-hp-delta]').forEach((btn) => {
      btn.addEventListener('click', () => {
        if (!currentSheet?.open) return;
        const delta = parseInt(btn.dataset.cbHpDelta, 10) || 0;
        const cur = parseSignedInt(currentSheet.vitals?.hpCurrent) ?? 0;
        const max = parseSignedInt(currentSheet.vitals?.hpMax) ?? 0;
        const next = Math.max(0, cur + delta);
        const clamped = max > 0 ? Math.min(max, next) : next;
        bridge?.editField?.('HP Current', String(clamped));
      });
    });
    $('cb-hp-full')?.addEventListener('click', () => {
      const max = (currentSheet?.vitals?.hpMax || '').trim();
      if (max) bridge?.editField?.('HP Current', max);
    });

    $('cb-cond-clear')?.addEventListener('click', () => {
      overlay.conditions.forEach((c) => { c.active = false; });
      saveOverlay();
      render(currentSheet);
    });

    $('cb-add-cond-form')?.addEventListener('submit', (e) => {
      e.preventDefault();
      const name = ($('cb-cond-name')?.value || '').trim();
      if (!name) return;
      const toHit = ($('cb-cond-tohit')?.value || '').trim();
      const damage = ($('cb-cond-dmg')?.value || '').trim();
      try {
        if (toHit) parseFormula(toHit);
        if (damage) parseFormula(damage);
      } catch (err) {
        lastError = err.message;
        render(currentSheet);
        return;
      }
      overlay.conditions.push({
        id: uid(),
        name,
        active: true,
        effect: $('cb-cond-effect')?.value || 'none',
        toHit,
        damage,
        damageType: 'primary',
        damageCrit: 'none',
        ac: parseSignedInt($('cb-cond-ac')?.value || '0') ?? 0,
        note: '',
      });
      $('cb-cond-name').value = '';
      $('cb-cond-tohit').value = '';
      $('cb-cond-dmg').value = '';
      $('cb-cond-ac').value = '0';
      lastError = '';
      saveOverlay();
      render(currentSheet);
    });

    $('cb-add-src-form')?.addEventListener('submit', (e) => {
      e.preventDefault();
      const name = ($('cb-src-name')?.value || '').trim();
      const formula = ($('cb-src-formula')?.value || '').trim();
      if (!name || !formula) return;
      try {
        parseFormula(formula);
      } catch (err) {
        lastError = err.message;
        render(currentSheet);
        return;
      }
      overlay.extraSources.push({
        id: uid(),
        name,
        enabled: true,
        formula,
        damageType: $('cb-src-type')?.value || 'slashing',
        critMode: $('cb-src-crit')?.value || 'dice',
        condition: $('cb-src-cond')?.value || 'always',
        scope: '',
      });
      $('cb-src-name').value = '';
      lastError = '';
      saveOverlay();
      render(currentSheet);
    });

    // Populate damage type dropdown
    const typeSel = $('cb-src-type');
    if (typeSel && !typeSel.options.length) {
      DAMAGE_TYPES.forEach((t) => {
        const o = el('option', '', t);
        o.value = t;
        typeSel.append(o);
      });
    }

    // Keyboard shortcuts (Space = Roll All, H = History, Esc = close history) only when Combat tab is active
    document.addEventListener('keydown', (e) => {
      if (!bridge?.isActiveTab?.()) return;
      if (e.key === 'Escape' && historyOpen) {
        e.preventDefault();
        toggleHistory(false);
        return;
      }
      if (e.ctrlKey || e.altKey || e.metaKey || e.shiftKey || e.isComposing) return;
      const t = e.target;
      if (t instanceof Element && t.closest('input,textarea,select,[contenteditable]')) return;
      if (e.code === 'Space' || e.key === ' ') {
        e.preventDefault();
        if (!e.repeat) rollAll();
      } else if (e.key.toLowerCase() === 'h') {
        e.preventDefault();
        if (!e.repeat) toggleHistory(!historyOpen);
      }
    });
  }

  window.CombatDashboard = {
    init(b) {
      bridge = b;
      bindStaticControls();
    },
    render,
    // Exposed for unit testing if needed
    _internal: { parseFormula, parseToHit, extractSheetDamageFormula, resolveD20Pool },
  };
})();
