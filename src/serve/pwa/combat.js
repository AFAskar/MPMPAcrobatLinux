(() => {
  'use strict';

  const DAMAGE_TYPES = [
    'slashing', 'piercing', 'bludgeoning', 'fire', 'cold', 'lightning',
    'thunder', 'acid', 'poison', 'necrotic', 'radiant', 'psychic', 'force', 'untyped',
  ];
  const FORMULA_PATTERN = /^[+-]?(?:\d*d\d+|\d+)(?:[+-](?:\d*d\d+|\d+))*$/;
  const TERM_PATTERN = /([+-]?)(\d*d\d+|\d+)/g;
  const MAX_HISTORY = 50;
  const STORAGE_PREFIX = 'mpmb_combat_overlay_v2:';

  let bridge = null;
  let currentSheet = null;
  let currentSessionKey = null;
  let currentStorageKey = null;

  function defaultConditions() {
    return [
      { id: 'reckless', name: 'Reckless Attack', active: false, effect: 'advantage', toHit: '', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, actorScope: 'pc', appliesToSaves: false, appliesToChecks: false, meleeOnly: true, note: 'Advantage on PC STR melee attacks.' },
      { id: 'raging', name: 'Raging', active: false, effect: 'none', toHit: '', damage: '2', damageType: 'primary', damageCrit: 'none', ac: 0, actorScope: 'pc', appliesToSaves: false, appliesToChecks: false, meleeOnly: true, note: 'Bonus melee STR damage (disable if MPMB sheet already adds Rage to the weapon damage field).' },
      { id: 'bless', name: 'Bless', active: false, effect: 'none', toHit: '+1d4', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, actorScope: 'pc', appliesToSaves: true, appliesToChecks: false, meleeOnly: false, note: 'Add 1d4 to PC attack rolls and saving throws.' },
      { id: 'blinded', name: 'Blinded', active: false, effect: 'disadvantage', toHit: '', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, actorScope: 'pc', appliesToSaves: false, appliesToChecks: false, meleeOnly: false, note: 'PC attack rolls have disadvantage.' },
      { id: 'frightened', name: 'Frightened', active: false, effect: 'disadvantage', toHit: '', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, actorScope: 'pc', appliesToSaves: false, appliesToChecks: true, meleeOnly: false, note: 'PC disadvantage on attack rolls and ability checks.' },
      { id: 'poisoned', name: 'Poisoned', active: false, effect: 'disadvantage', toHit: '', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, actorScope: 'pc', appliesToSaves: false, appliesToChecks: true, meleeOnly: false, note: 'PC disadvantage on attack rolls and ability checks.' },
      { id: 'prone', name: 'Prone', active: false, effect: 'disadvantage', toHit: '', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, actorScope: 'pc', appliesToSaves: false, appliesToChecks: false, meleeOnly: false, note: 'PC attack rolls have disadvantage.' },
      { id: 'restrained', name: 'Restrained', active: false, effect: 'disadvantage', toHit: '', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, actorScope: 'pc', appliesToSaves: false, appliesToChecks: false, meleeOnly: false, note: 'PC attack rolls have disadvantage; speed 0.' },
      { id: 'invisible', name: 'Invisible', active: false, effect: 'advantage', toHit: '', damage: '', damageType: 'primary', damageCrit: 'none', ac: 0, actorScope: 'pc', appliesToSaves: false, appliesToChecks: false, meleeOnly: false, note: 'PC advantage on attack rolls against targets that cannot see you.' },
    ];
  }

  function freshOverlay() {
    return {
      prefs: {},
      extraSources: [],
      conditions: defaultConditions(),
      history: [],
    };
  }

  let overlay = freshOverlay();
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

  function parseSingleDamageSegment(seg) {
    const trimmed = String(seg ?? '').trim();
    if (!trimmed) return null;
    try {
      parseFormula(trimmed);
      return trimmed;
    } catch (_) {}
    const norm = normalizeMinus(trimmed).trim();
    const parts = norm.split(/\s+/);
    if (parts.length >= 2) {
      const last = parts[parts.length - 1].toLowerCase();
      if (DAMAGE_TYPES.includes(last)) {
        const candidate = parts.slice(0, -1).join(' ').trim();
        if (candidate) {
          try {
            parseFormula(candidate);
            return candidate;
          } catch (_) {}
        }
      }
    }
    return null;
  }

  function extractSheetDamageFormula(raw) {
    const trimmed = String(raw ?? '').trim();
    if (!trimmed || trimmed === '—' || trimmed === '-' || trimmed.toLowerCase() === 'none') {
      return { ok: true, formula: null };
    }
    if (trimmed.includes('/')) {
      const parts = trimmed.split('/');
      if (parts.length === 2) {
        const primary = parseSingleDamageSegment(parts[0]);
        const secondary = parseSingleDamageSegment(parts[1]);
        if (primary && secondary) {
          return { ok: true, formula: primary };
        }
      }
      return {
        ok: false,
        formula: null,
        warning: `Unsupported damage formula '${trimmed}'; edit the sheet or roll manually.`,
      };
    }
    const single = parseSingleDamageSegment(trimmed);
    if (single) return { ok: true, formula: single };
    return {
      ok: false,
      formula: null,
      warning: `Unsupported damage formula '${trimmed}'; edit the sheet or roll manually.`,
    };
  }

  function parseToHit(raw) {
    const trimmed = String(raw ?? '').trim();
    if (!trimmed || trimmed === '—' || trimmed === '-' || /^(auto|direct)$/i.test(trimmed)) {
      return { kind: 'direct' };
    }
    const bonus = parseSignedInt(trimmed);
    if (bonus !== null) return { kind: 'attack', bonus, extraFormula: null };
    try {
      parseFormula(trimmed);
      return { kind: 'attack', bonus: 0, extraFormula: trimmed };
    } catch (_) {}

    const upper = trimmed.toUpperCase();
    const tokens = upper.split(/\s+/);
    const abilities = ['STR', 'DEX', 'CON', 'INT', 'WIS', 'CHA'];
    const parseDcNum = (tok) => {
      if (!/^\d+$/.test(tok)) return null;
      const n = parseInt(tok, 10);
      return n >= 1 && n <= 60 ? n : null;
    };
    if (tokens.length === 1 && tokens[0].startsWith('DC')) {
      const dc = parseDcNum(tokens[0].slice(2));
      if (dc !== null) return { kind: 'save', ability: null, dc };
    } else if (tokens.length === 2) {
      if (tokens[0] === 'DC') {
        const dc = parseDcNum(tokens[1]);
        if (dc !== null) return { kind: 'save', ability: null, dc };
      }
      const ab0 = tokens[0].replace(/:$/, '');
      if (abilities.includes(ab0)) {
        const dc = tokens[1].startsWith('DC') ? parseDcNum(tokens[1].slice(2)) : parseDcNum(tokens[1]);
        if (dc !== null) return { kind: 'save', ability: ab0, dc };
      }
    } else if (tokens.length === 3) {
      const ab0 = tokens[0].replace(/:$/, '');
      if (abilities.includes(ab0) && tokens[1] === 'DC') {
        const dc = parseDcNum(tokens[2]);
        if (dc !== null) return { kind: 'save', ability: ab0, dc };
      }
    }
    return { kind: 'unsupported', raw: trimmed };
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

  // --- Strict Sanitization & Sheet-Isolated Persistence ---

  function cleanCondition(c) {
    if (!c || typeof c !== 'object') return null;
    const name = String(c.name ?? '').trim().slice(0, 120);
    if (!name) return null;
    const effect = ['none', 'advantage', 'extra', 'disadvantage'].includes(c.effect) ? c.effect : 'none';
    const acRaw = parseSignedInt(String(c.ac ?? 0)) ?? 0;
    const ac = Math.max(-100, Math.min(100, acRaw));
    const toHit = typeof c.toHit === 'string' ? c.toHit.trim().slice(0, 120) : '';
    const damage = typeof c.damage === 'string' ? c.damage.trim().slice(0, 120) : '';
    try { if (toHit) parseFormula(toHit); } catch (_) { return null; }
    try { if (damage) parseFormula(damage); } catch (_) { return null; }
    const id = typeof c.id === 'string' && c.id ? c.id.slice(0, 120) : uid();
    const meleeOnly = typeof c.meleeOnly === 'boolean' ? c.meleeOnly : (id === 'reckless' || id === 'raging');
    return {
      id,
      name,
      active: c.active === true,
      effect,
      toHit,
      damage,
      damageType: c.damageType === 'primary' || DAMAGE_TYPES.includes(c.damageType) ? c.damageType : 'primary',
      damageCrit: ['dice', 'result', 'none'].includes(c.damageCrit) ? c.damageCrit : 'none',
      ac,
      actorScope: typeof c.actorScope === 'string' && c.actorScope ? c.actorScope.slice(0, 60) : 'pc',
      appliesToSaves: c.appliesToSaves === true,
      appliesToChecks: c.appliesToChecks === true,
      meleeOnly,
      note: typeof c.note === 'string' ? c.note.slice(0, 500) : '',
    };
  }

  function cleanSource(s) {
    if (!s || typeof s !== 'object') return null;
    const name = String(s.name ?? '').trim().slice(0, 120);
    const formula = String(s.formula ?? '').trim().slice(0, 250);
    if (!name || !formula) return null;
    try { parseFormula(formula); } catch (_) { return null; }
    return {
      id: typeof s.id === 'string' && s.id ? s.id.slice(0, 120) : uid(),
      name,
      enabled: s.enabled !== false,
      formula,
      damageType: DAMAGE_TYPES.includes(s.damageType) || s.damageType === 'primary' ? s.damageType : 'untyped',
      critMode: ['dice', 'result', 'none'].includes(s.critMode) ? s.critMode : 'dice',
      condition: ['always', 'crit', 'noncrit', 'natural_gt'].includes(s.condition) ? s.condition : 'always',
      scope: typeof s.scope === 'string' ? s.scope.slice(0, 60) : '',
    };
  }

  function cleanHistoryEntry(h) {
    if (!h || typeof h !== 'object') return null;
    const label = String(h.label ?? '').slice(0, 160);
    const headline = String(h.headline ?? '').slice(0, 120);
    const breakdown = String(h.breakdown ?? '').slice(0, 4000);
    if (!label && !breakdown) return null;
    const time = Number.isFinite(Number(h.time)) ? Number(h.time) : Date.now();
    return { id: typeof h.id === 'string' && h.id ? h.id : uid(), time, label, headline, breakdown };
  }

  function cleanPrefsMap(raw) {
    const out = {};
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return out;
    for (const [k, v] of Object.entries(raw)) {
      if (!v || typeof v !== 'object') continue;
      out[String(k).slice(0, 60)] = {
        repeatCount: Math.max(1, Math.min(6, Number(v.repeatCount) || 1)),
        rollMode: ['normal', 'advantage', 'disadvantage', 'super'].includes(v.rollMode) ? v.rollMode : 'normal',
        critThreshold: Math.max(15, Math.min(20, Number(v.critThreshold) || 20)),
        critMode: ['dice', 'result', 'none'].includes(v.critMode) ? v.critMode : 'dice',
        toHitAdjustment: typeof v.toHitAdjustment === 'string' ? v.toHitAdjustment.slice(0, 120) : '',
      };
    }
    return out;
  }

  function resetTransientState() {
    currentSessionKey = null;
    currentStorageKey = null;
    currentTurn.clear();
    lastError = '';
    overlay = freshOverlay();
    toggleHistory(false);
    renderHistoryDrawer();
  }

  function syncOverlayForSheet(sheet) {
    if (!sheet || !sheet.open) {
      resetTransientState();
      return;
    }
    const path = typeof sheet.path === 'string' && sheet.path.trim() ? sheet.path.trim() : null;
    const sessId = typeof sheet.sessionId === 'string' && sheet.sessionId.trim() ? sheet.sessionId.trim() : '';
    const sessionKey = `${path || 'ephemeral'}::${sessId}`;
    const storageKey = path ? STORAGE_PREFIX + encodeURIComponent(path) : null;

    if (sessionKey === currentSessionKey) return;
    currentSessionKey = sessionKey;
    currentStorageKey = storageKey;
    currentTurn.clear();
    lastError = '';
    overlay = freshOverlay();

    if (!storageKey) return;
    try {
      const raw = localStorage.getItem(storageKey);
      if (!raw) return;
      const parsed = JSON.parse(raw);
      if (!parsed || typeof parsed !== 'object') return;
      overlay.prefs = cleanPrefsMap(parsed.prefs);
      if (Array.isArray(parsed.extraSources)) {
        overlay.extraSources = parsed.extraSources.map(cleanSource).filter(Boolean).slice(0, 100);
      }
      if (Array.isArray(parsed.conditions)) {
        const cleaned = parsed.conditions.map(cleanCondition).filter(Boolean).slice(0, 50);
        if (cleaned.length) overlay.conditions = cleaned;
      }
      if (Array.isArray(parsed.history)) {
        overlay.history = parsed.history.map(cleanHistoryEntry).filter(Boolean).slice(0, MAX_HISTORY);
      }
    } catch (_) {
      overlay = freshOverlay();
    }
  }

  function saveOverlay() {
    if (!currentStorageKey) return;
    try {
      localStorage.setItem(currentStorageKey, JSON.stringify(overlay));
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

  function attackSignature(a) {
    return `${a.name}|${a.toHit}|${a.damage}|${a.damageType}|${a.range}|${a.ability || ''}`;
  }

  function pruneStaleTurnResults(sheet) {
    if (!sheet || !sheet.open) {
      currentTurn.clear();
      return;
    }
    for (const [key, res] of Array.from(currentTurn.entries())) {
      const found = findAttack(sheet, key);
      if (!found || attackSignature(found.attack) !== res.attackSignature) {
        currentTurn.delete(key);
      }
    }
  }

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
        actorId: 'pc',
        name: a.name || `Attack ${a.index}`,
        toHit: a.toHit || '',
        damage: a.damage || '',
        damageType: (a.damageType || '').trim().toLowerCase() || 'untyped',
        range: a.range || '',
        description: a.description || '',
        ability: a.ability || '',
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
          actorId: comp.id,
          name: a.name || `Attack ${a.index}`,
          toHit: a.toHit || '',
          damage: a.damage || '',
          damageType: (a.damageType || '').trim().toLowerCase() || 'untyped',
          range: a.range || '',
          description: a.description || '',
          ability: a.ability || '',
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

  function conditionMatchesActor(c, actorId) {
    return !c.actorScope || c.actorScope === 'all' || c.actorScope === actorId;
  }

  // --- Roll Engine ---

  function resolveD20Pool(mode, conditions) {
    let advCount = mode === 'advantage' ? 1 : mode === 'super' ? 2 : 0;
    let hasDis = mode === 'disadvantage';
    let extra = 0;
    for (const c of conditions) {
      if (!c || !c.active) continue;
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

  function isMeleeAttack(attack) {
    const r = String(attack?.range ?? '').trim().toLowerCase();
    if (!r || r.includes('ranged') || r.includes('touch') || r.includes('/')) return false;
    if (r.includes('melee') || r.includes('reach')) return true;
    const m = r.match(/\d+/);
    if (m) {
      const dist = parseInt(m[0], 10);
      return dist > 0 && dist <= 15;
    }
    return false;
  }

  function isStrMeleeAttack(attack) {
    if (!isMeleeAttack(attack)) return false;
    const ab = String(attack?.ability ?? '').trim().toLowerCase();
    return !ab || ab === '0' || ab === '1' || ab.startsWith('str') || ab === 'auto';
  }

  function rollStrike(attack, label, prefs, extraSources, conditions) {
    const rollKind = parseToHit(attack.toHit);
    const actorId = attack.actorId || 'pc';
    const strMelee = isStrMeleeAttack(attack);
    const scopedConditions = conditions.filter(
      (c) => c && c.active && conditionMatchesActor(c, actorId) && (!c.meleeOnly || strMelee)
    );
    const warnings = [];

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
      const pool = resolveD20Pool(prefs.rollMode, scopedConditions);
      for (let i = 0; i < pool.count; i++) d20Rolls.push(randomDie(20));
      for (let i = 1; i < d20Rolls.length; i++) {
        if ((pool.keepHigh && d20Rolls[i] > d20Rolls[keptIndex]) || (!pool.keepHigh && d20Rolls[i] < d20Rolls[keptIndex])) {
          keptIndex = i;
        }
      }
      keptD20 = d20Rolls[keptIndex];

      const adjTerms = [];
      if (rollKind.extraFormula) adjTerms.push(...parseFormula(rollKind.extraFormula));
      if (prefs.toHitAdjustment && prefs.toHitAdjustment.trim()) {
        adjTerms.push(...parseFormula(prefs.toHitAdjustment));
      }
      for (const c of scopedConditions) {
        if (c.toHit && c.toHit.trim()) {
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
    } else if (rollKind.kind === 'unsupported') {
      warnings.push(`Unsupported to-hit expression '${rollKind.raw}'; resolve attack roll manually.`);
    }

    const damageRows = [];
    const excluded = [];
    const byType = {};
    const primaryType = attack.damageType || 'untyped';

    if (hit) {
      const dmgRes = extractSheetDamageFormula(attack.damage);
      if (dmgRes.ok && dmgRes.formula) {
        const terms = parseFormula(dmgRes.formula);
        const { rolled, total } = rollTerms(terms, prefs.critMode, critical);
        const clamped = Math.max(0, total);
        byType[primaryType] = (byType[primaryType] || 0) + clamped;
        damageRows.push({
          name: attack.name,
          damageType: primaryType,
          formula: dmgRes.formula,
          terms: rolled,
          total: clamped,
        });
      } else if (!dmgRes.ok && dmgRes.warning) {
        warnings.push(dmgRes.warning);
      }

      const isAttackRoll = rollKind.kind === 'attack';

      for (const src of extraSources) {
        if (!src || !src.enabled) continue;
        if (src.scope ? src.scope !== attack.key : (actorId !== 'pc' || !isAttackRoll)) continue;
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
        for (const c of scopedConditions) {
          if (!c.damage || !c.damage.trim()) continue;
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

    // Clamp each damage type net total >= 0 so typed totals always reconcile with totalDamage.
    let totalDamage = 0;
    for (const k of Object.keys(byType)) {
      if (byType[k] < 0) byType[k] = 0;
      totalDamage += byType[k];
    }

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
      warning: warnings.length ? warnings.join(' ') : null,
    };
  }

  function formatStrikeLine(actorName, st) {
    let head = '';
    if (st.rollKind.kind === 'attack') {
      const tag = st.naturalOne ? ' [MISS / NAT 1]' : st.critical ? ' [CRIT]' : '';
      head = `${actorName} — ${st.label}: d20 [${st.d20Rolls.join(', ')}] → ${st.keptD20} ${signed(st.baseBonus + st.adjTotal)} = ${st.attackTotal}${tag}`;
    } else if (st.rollKind.kind === 'save') {
      head = `${actorName} — ${st.label} (${st.rollKind.ability || 'Save'} DC ${st.rollKind.dc})`;
    } else if (st.rollKind.kind === 'unsupported') {
      head = `${actorName} — ${st.label} [Unsupported to-hit: ${st.rollKind.raw}]`;
    } else {
      head = `${actorName} — ${st.label}`;
    }
    const warnPart = st.warning ? ` [WARNING: ${st.warning}]` : '';
    if (!st.hit) return `${head}${warnPart}`;
    const parts = st.damageRows.map((r) => `${r.name}: ${r.total} ${r.damageType}`);
    return parts.length ? `${head} → ${st.totalDamage} dmg (${parts.join('; ')})${warnPart}` : `${head}${warnPart}`;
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
    const warnings = [];
    for (const res of currentTurn.values()) {
      totalDamage += res.totalDamage;
      for (const [k, v] of Object.entries(res.byType)) {
        byType[k] = (byType[k] || 0) + v;
      }
      for (const w of res.warnings || []) {
        if (!warnings.includes(w)) warnings.push(w);
      }
      for (const st of res.strikes) {
        const wTag = st.warning ? ' ⚠' : '';
        let summary = `${st.totalDamage} dmg${wTag}`;
        if (st.rollKind.kind === 'attack') {
          summary = st.naturalOne
            ? `${st.attackTotal} (Nat 1)`
            : st.critical
              ? `${st.attackTotal} CRIT · ${st.totalDamage}${wTag}`
              : `${st.attackTotal} · ${st.totalDamage}${wTag}`;
        } else if (st.rollKind.kind === 'save') {
          summary = `${st.rollKind.ability || 'Save'} DC ${st.rollKind.dc} · ${st.totalDamage}${wTag}`;
        } else if (st.rollKind.kind === 'unsupported') {
          summary = `Unsupported (${st.rollKind.raw})`;
        }
        chips.push({ name: st.label, summary, critical: st.critical, miss: !st.hit });
      }
    }
    return { totalDamage, byType, chips, warnings };
  }

  function formatTurnBreakdown() {
    if (currentTurn.size === 0) return '';
    const t = turnTotals();
    const typeStr = Object.entries(t.byType).map(([k, v]) => `${v} ${k}`).join(', ');
    const incTag = t.warnings.length ? ' [INCOMPLETE — see warnings]' : '';
    const lines = [
      typeStr
        ? `Combat Turn — Total damage: ${t.totalDamage} (${typeStr})${incTag}`
        : `Combat Turn — Total damage: ${t.totalDamage}${incTag}`,
    ];
    for (const res of currentTurn.values()) {
      for (const st of res.strikes) lines.push(formatStrikeLine(res.actorName, st));
    }
    return lines.join('\n');
  }

  function rollAction(key) {
    if (!currentSheet) return;
    try {
      pruneStaleTurnResults(currentSheet);
      const found = findAttack(currentSheet, key);
      if (!found) return;
      const { actor, attack } = found;
      const prefs = prefsFor(key);
      const count = Math.max(1, Math.min(6, Number(prefs.repeatCount) || 1));
      const strikes = [];
      let totalDamage = 0;
      const byType = {};
      const warnings = [];
      for (let i = 0; i < count; i++) {
        const lbl = count > 1 ? `${attack.name} #${i + 1}` : attack.name;
        const st = rollStrike(attack, lbl, prefs, overlay.extraSources, overlay.conditions);
        strikes.push(st);
        totalDamage += st.totalDamage;
        for (const [k, v] of Object.entries(st.byType)) byType[k] = (byType[k] || 0) + v;
        if (st.warning && !warnings.includes(st.warning)) warnings.push(st.warning);
      }
      const res = {
        key,
        attackSignature: attackSignature(attack),
        actorName: actor.name,
        actionName: attack.name,
        strikes,
        totalDamage,
        byType,
        warnings,
      };
      currentTurn.set(key, res);
      pushHistory(
        `${actor.name} — ${attack.name}`,
        warnings.length ? `${totalDamage} dmg (incomplete)` : `${totalDamage} dmg`,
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
      pruneStaleTurnResults(currentSheet);
      const found = findAttack(currentSheet, key);
      const existing = currentTurn.get(key);
      if (!found || !existing || !existing.strikes[idx]) {
        lastError = 'Attack changed on sheet — roll again.';
        render(currentSheet);
        return;
      }
      const { actor, attack } = found;
      const prefs = prefsFor(key);
      const lbl = existing.strikes.length > 1 ? `${attack.name} #${idx + 1}` : attack.name;
      const st = rollStrike(attack, lbl, prefs, overlay.extraSources, overlay.conditions);
      existing.attackSignature = attackSignature(attack);
      existing.actionName = attack.name;
      existing.strikes[idx] = st;
      existing.totalDamage = existing.strikes.reduce((s, x) => s + x.totalDamage, 0);
      existing.byType = {};
      existing.warnings = [];
      for (const s of existing.strikes) {
        for (const [k, v] of Object.entries(s.byType)) existing.byType[k] = (existing.byType[k] || 0) + v;
        if (s.warning && !existing.warnings.includes(s.warning)) existing.warnings.push(s.warning);
      }
      pushHistory(
        `Reroll: ${st.label}`,
        st.warning ? `${st.totalDamage} dmg (incomplete)` : `${st.totalDamage} dmg`,
        formatStrikeLine(actor.name, st)
      );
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
          const warnings = [];
          for (let i = 0; i < count; i++) {
            const lbl = count > 1 ? `${attack.name} #${i + 1}` : attack.name;
            const st = rollStrike(attack, lbl, prefs, overlay.extraSources, overlay.conditions);
            strikes.push(st);
            totalDamage += st.totalDamage;
            for (const [k, v] of Object.entries(st.byType)) byType[k] = (byType[k] || 0) + v;
            if (st.warning && !warnings.includes(st.warning)) warnings.push(st.warning);
          }
          currentTurn.set(attack.key, {
            key: attack.key,
            attackSignature: attackSignature(attack),
            actorName: actor.name,
            actionName: attack.name,
            strikes,
            totalDamage,
            byType,
            warnings,
          });
        }
      }
      const t = turnTotals();
      pushHistory(
        'Roll All',
        t.warnings.length ? `${t.totalDamage} total dmg (incomplete)` : `${t.totalDamage} total dmg`,
        formatTurnBreakdown()
      );
      lastError = '';
      render(currentSheet);
    } catch (e) {
      lastError = e.message || String(e);
      render(currentSheet);
    }
  }

  function rollCheck(label, bonusRaw, checkKind = 'check') {
    const bonus = parseSignedInt(bonusRaw) ?? 0;
    const applicable = overlay.conditions.filter(
      (c) => c && c.active && conditionMatchesActor(c, 'pc') && (checkKind === 'save' ? c.appliesToSaves : c.appliesToChecks)
    );
    const pool = resolveD20Pool('normal', applicable);
    const rolls = [];
    for (let i = 0; i < pool.count; i++) rolls.push(randomDie(20));
    const kept = pool.keepHigh ? Math.max(...rolls) : Math.min(...rolls);
    let adjTotal = 0;
    for (const c of applicable) {
      if (c.toHit && c.toHit.trim()) {
        try {
          adjTotal += rollTerms(parseFormula(c.toHit), 'none', false).total;
        } catch (_) {}
      }
    }
    const total = kept + bonus + adjTotal;
    const adjPart = adjTotal !== 0 ? ` ${signed(adjTotal)}` : '';
    const breakdown = `${label}: d20 [${rolls.join(', ')}] → ${kept} ${signed(bonus)}${adjPart} = ${total}`;
    pushHistory(label, String(total), breakdown);
    bridge?.showBanner?.(`${label}: ${total} (d20: ${rolls.join(', ')} ${signed(bonus)}${adjPart})`, 'ok');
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

  // --- Faceted SVG Polyhedral Dice ---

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
    return overlay.conditions.reduce((s, c) => {
      if (!c || !c.active || !conditionMatchesActor(c, 'pc')) return s;
      const ac = Math.max(-100, Math.min(100, Number(c.ac) || 0));
      return s + ac;
    }, 0);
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

    if (t.warnings.length) {
      box.append(el('div', 'cb-error', `⚠ Incomplete total: ${t.warnings.join(' ')}`));
    }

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
    } else if (st.rollKind.kind === 'unsupported') {
      head.append(el('span', 'cb-status miss', `Unsupported (${st.rollKind.raw})`));
    }

    const reroll = el('button', 'btn small cb-reroll', '↻');
    reroll.type = 'button';
    reroll.title = `Reroll ${st.label}`;
    reroll.onclick = () => rerollStrike(attackKey, idx);
    head.append(reroll);
    card.append(head);

    if (st.warning) {
      card.append(el('div', 'cb-error', st.warning));
    }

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
        const hpField = comp.hpField;
        const hpMaxField = comp.hpMaxField || `${comp.prefix || ''}Comp.Use.HP.Max`;
        const hpWrap = el('div', 'seg-group');
        hpWrap.append(el('span', 'status-badge', `HP ${comp.hpCurrent || '—'}/${comp.hpMax || '—'}`));
        for (const delta of [-5, -1, 1, 5]) {
          const b = el('button', `btn small ${delta < 0 ? 'danger' : 'success'}`, delta > 0 ? `+${delta}` : String(delta));
          b.type = 'button';
          b.onclick = () => {
            bridge?.adjustField?.({
              field: hpField,
              delta,
              min: 0,
              maxField: hpMaxField,
              blankDefaultFromField: hpMaxField,
            });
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
    const activeCount = overlay.conditions.filter((c) => c && c.active).length;
    const badge = $('cb-cond-count');
    if (badge) badge.textContent = activeCount ? `${activeCount} active` : 'None active';
    const clr = $('cb-cond-clear');
    if (clr) clr.classList.toggle('hidden', activeCount === 0);

    for (const c of overlay.conditions) {
      if (!c) continue;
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
      root.append(el('p', 'muted small-text', 'Add situational damage (Hex, Hunter’s Mark, Sneak Attack, Smite, Brutal Critical) to auto-include on PC attack rolls.'));
      return;
    }
    overlay.extraSources.forEach((src, idx) => {
      if (!src) return;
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
      initBtn.onclick = () => rollCheck('Initiative', v.init || '0', 'check');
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

    // Resources (sheet-backed, computed against latest accepted sheet inside enqueueStep)
    const resCard = $('cb-resources-card');
    const resList = $('cb-resources-list');
    const resources = sheet.resources || [];
    if (resCard && resList) {
      resCard.classList.toggle('hidden', !resources.length && !(sheet.spellSlots || []).length);
      resList.replaceChildren();
      for (const r of resources) {
        const usedField = r.usedField;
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
        minus.onclick = () => bridge?.adjustField?.({
          field: usedField,
          delta: -1,
          min: 0,
        });
        const plus = el('button', 'btn small accent', '+ Use');
        plus.type = 'button';
        plus.disabled = maxNum > 0 && usedNum >= maxNum;
        plus.onclick = () => bridge?.adjustField?.({
          field: usedField,
          delta: 1,
          min: 0,
          maxField: `Limited Feature Max Usages ${r.id}`,
        });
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
          pip.onclick = () => bridge?.activateField?.(b.field, b.widgetIndex ?? 0);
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
        chk.onclick = () => rollCheck(`${ab.label} Check`, ab.modifier || '0', 'check');
        const sav = el('button', 'btn small', `Save ${ab.saveProf ? '● ' : ''}${ab.saveMod || ab.modifier || '+0'}`);
        sav.type = 'button';
        sav.onclick = () => rollCheck(`${ab.label} Save`, ab.saveMod || ab.modifier || '0', 'save');
        btns.append(chk, sav);
        box.append(btns);
        abRoot.append(box);
      }
    }

    // Currency (sheet-backed, computed against latest accepted sheet inside enqueueStep)
    const currRoot = $('cb-currency-grid');
    const c = sheet.currency || {};
    if ($('cb-gp-summary')) $('cb-gp-summary').textContent = `${c.gp || '0'} GP`;
    if (currRoot) {
      currRoot.replaceChildren();
      [
        ['CP', 'cp', 'Copper Pieces'],
        ['SP', 'sp', 'Silver Pieces'],
        ['EP', 'ep', 'Electrum Pieces'],
        ['GP', 'gp', 'Gold Pieces'],
        ['PP', 'pp', 'Platinum Pieces'],
      ].forEach(([lbl, key, field]) => {
        const curNum = parseSignedInt(c[key]) ?? 0;
        const cell = el('div', 'cb-coin-cell');
        cell.append(el('span', 'vital-label', lbl));
        const ctrls = el('div', 'seg-group');
        const m = el('button', 'btn small', '−');
        m.type = 'button';
        m.onclick = () => bridge?.adjustField?.({ field, delta: -1, min: 0 });
        const n = el('strong', 'cb-coin-val', String(curNum));
        const p = el('button', 'btn small', '+');
        p.type = 'button';
        p.onclick = () => bridge?.adjustField?.({ field, delta: 1, min: 0 });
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
      resetTransientState();
      empty.classList.remove('hidden');
      content.classList.add('hidden');
      return;
    }
    syncOverlayForSheet(sheet);
    pruneStaleTurnResults(sheet);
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

  function isModalOpen() {
    return !!document.querySelector('.modal-backdrop:not(.hidden), dialog[open]');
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
    $('cb-btn-short-rest')?.addEventListener('click', () => bridge?.runCommand?.('short_rest'));
    $('cb-btn-long-rest')?.addEventListener('click', () => bridge?.runCommand?.('long_rest'));

    document.querySelectorAll('[data-cb-hp-delta]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const delta = parseInt(btn.dataset.cbHpDelta, 10) || 0;
        bridge?.adjustField?.({
          field: 'HP Current',
          delta,
          min: 0,
          maxField: 'HP Max',
          blankDefaultFromField: 'HP Max',
        });
      });
    });
    $('cb-hp-full')?.addEventListener('click', () => {
      bridge?.adjustField?.({
        field: 'HP Current',
        copyFromField: 'HP Max',
      });
    });

    $('cb-cond-clear')?.addEventListener('click', () => {
      overlay.conditions.forEach((c) => { if (c) c.active = false; });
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
      const acRaw = parseSignedInt($('cb-cond-ac')?.value || '0') ?? 0;
      overlay.conditions.push({
        id: uid(),
        name,
        active: true,
        effect: $('cb-cond-effect')?.value || 'none',
        toHit,
        damage,
        damageType: 'primary',
        damageCrit: 'none',
        ac: Math.max(-100, Math.min(100, acRaw)),
        actorScope: 'pc',
        appliesToSaves: false,
        appliesToChecks: false,
        meleeOnly: false,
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

    const typeSel = $('cb-src-type');
    if (typeSel && !typeSel.options.length) {
      DAMAGE_TYPES.forEach((t) => {
        const o = el('option', '', t);
        o.value = t;
        typeSel.append(o);
      });
    }

    // Keyboard shortcuts: suspended during modals and when focused on interactive controls
    document.addEventListener('keydown', (e) => {
      if (!bridge?.isActiveTab?.() || isModalOpen()) return;
      if (e.key === 'Escape' && historyOpen) {
        e.preventDefault();
        toggleHistory(false);
        return;
      }
      if (e.ctrlKey || e.altKey || e.metaKey || e.shiftKey || e.isComposing) return;
      const t = e.target;
      const isTextControl = t instanceof Element && !!t.closest('input,textarea,select,[contenteditable]');
      const isInteractive = t instanceof Element && !!t.closest('button,a[href],summary,[role="button"],input,textarea,select,[contenteditable]');
      if (e.code === 'Space' || e.key === ' ') {
        if (isInteractive) return;
        e.preventDefault();
        if (!e.repeat) rollAll();
      } else if (e.key.toLowerCase() === 'h') {
        if (isTextControl) return;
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
    _internal: {
      parseFormula,
      parseToHit,
      extractSheetDamageFormula,
      resolveD20Pool,
      cleanCondition,
      cleanSource,
      syncOverlayForSheet,
      getOverlay: () => overlay,
    },
  };
})();
