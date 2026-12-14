use crate::runtime::Runtime;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_DICE: u32 = 100;
pub const MIN_SIDES: u32 = 2;
pub const MAX_SIDES: u32 = 10_000;
pub const MAX_FLAT: i32 = 100_000;
pub const MAX_TERMS: usize = 50;
pub const MAX_FORMULA_LEN: usize = 250;
pub const MAX_HISTORY: usize = 50;

pub const DAMAGE_TYPES: &[&str] = &[
    "slashing",
    "piercing",
    "bludgeoning",
    "fire",
    "cold",
    "lightning",
    "thunder",
    "acid",
    "poison",
    "necrotic",
    "radiant",
    "psychic",
    "force",
    "untyped",
];

// --- PRNG (OS-seeded SplitMix64, zero extra crate deps) ---

static RNG_STATE: AtomicU64 = AtomicU64::new(0);

fn next_u64() -> u64 {
    let mut cur = RNG_STATE.load(Ordering::Relaxed);
    if cur == 0 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15);
        // Mix in address-space entropy via RandomState
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(nanos);
        let seed = h.finish() ^ nanos.rotate_left(17) ^ 0xa076_1d64_78bd_642f;
        let _ = RNG_STATE.compare_exchange(
            0,
            if seed == 0 { 1 } else { seed },
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
        cur = RNG_STATE.load(Ordering::Relaxed);
    }
    let next = RNG_STATE
        .fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed)
        .wrapping_add(cur);
    let mut z = next;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

pub fn default_roll_die(sides: u32) -> u32 {
    if sides <= 1 {
        return 1;
    }
    let s = sides as u64;
    // Rejection sampling for uniform distribution
    let limit = u64::MAX - (u64::MAX % s);
    loop {
        let v = next_u64();
        if v < limit {
            return (v % s) as u32 + 1;
        }
    }
}

// --- Formula Parser ---

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum FormulaTerm {
    Dice { sign: i32, count: u32, sides: u32 },
    Flat { sign: i32, value: i32 },
}

pub fn normalize_minus(input: &str) -> String {
    input.replace(['\u{2212}', '\u{2013}', '\u{2014}'], "-")
}

pub fn parse_formula(raw: &str) -> Result<Vec<FormulaTerm>, String> {
    if raw.len() > MAX_FORMULA_LEN {
        return Err(format!("Formula exceeds {MAX_FORMULA_LEN} characters."));
    }
    let cleaned: String = normalize_minus(raw)
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if cleaned.is_empty() {
        return Err("Use dice and integers separated by + or -, for example 2d6+3.".into());
    }

    let bytes = cleaned.as_bytes();
    let mut pos = 0;
    let mut terms = Vec::new();

    while pos < bytes.len() {
        let sign = if bytes[pos] == b'+' {
            pos += 1;
            1
        } else if bytes[pos] == b'-' {
            pos += 1;
            -1
        } else if terms.is_empty() {
            1
        } else {
            return Err("Use dice and integers separated by + or -, for example 2d6+3.".into());
        };

        let start = pos;
        while pos < bytes.len() && bytes[pos] != b'+' && bytes[pos] != b'-' {
            pos += 1;
        }
        let token = &cleaned[start..pos];
        if token.is_empty() {
            return Err("Use dice and integers separated by + or -, for example 2d6+3.".into());
        }

        if let Some((a, b)) = token.split_once('d') {
            if b.contains('d') || b.is_empty() {
                return Err("Use dice and integers separated by + or -, for example 2d6+3.".into());
            }
            let count: u32 = if a.is_empty() {
                1
            } else {
                a.parse::<u32>()
                    .map_err(|_| "Dice count must be a positive integer.".to_string())?
            };
            let sides: u32 = b
                .parse::<u32>()
                .map_err(|_| "Dice sides must be a positive integer.".to_string())?;
            if !(1..=MAX_DICE).contains(&count) || !(MIN_SIDES..=MAX_SIDES).contains(&sides) {
                return Err(format!(
                    "Dice must have 1-{MAX_DICE} dice and {MIN_SIDES}-{MAX_SIDES} sides."
                ));
            }
            terms.push(FormulaTerm::Dice { sign, count, sides });
        } else {
            let value: i32 = token.parse::<i32>().map_err(|_| {
                "Use dice and integers separated by + or -, for example 2d6+3.".to_string()
            })?;
            if !(0..=MAX_FLAT).contains(&value) {
                return Err("Flat modifier too large.".into());
            }
            terms.push(FormulaTerm::Flat { sign, value });
        }

        if terms.len() > MAX_TERMS {
            return Err(format!("Too many formula terms (max {MAX_TERMS})."));
        }
    }

    if terms.is_empty() {
        return Err("Use dice and integers separated by + or -, for example 2d6+3.".into());
    }
    Ok(terms)
}

pub fn parse_optional_adjustment(raw: &str) -> Result<Vec<FormulaTerm>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    parse_formula(trimmed)
}

pub fn parse_signed_int(raw: &str) -> Option<i32> {
    let norm = normalize_minus(raw);
    let cleaned: String = norm.trim().chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() {
        return None;
    }
    cleaned.parse::<i32>().ok()
}

/// Extract a rollable primary damage formula from an MPMB sheet damage cell.
/// Handles strings like `"2d6 + 5"`, `"1d8+4 / 1d10+4"`, or `"2d6+5 slashing"`.
pub fn extract_sheet_damage_formula(raw: &str) -> Option<String> {
    let first_segment = raw.split('/').next().unwrap_or(raw).trim();
    if first_segment.is_empty() {
        return None;
    }
    if parse_formula(first_segment).is_ok() {
        return Some(first_segment.to_string());
    }
    // Try keeping only leading dice/number/sign/whitespace prefix
    let norm = normalize_minus(first_segment);
    let mut end = 0;
    for (idx, ch) in norm.char_indices() {
        if ch.is_ascii_digit()
            || ch == 'd'
            || ch == 'D'
            || ch == '+'
            || ch == '-'
            || ch.is_whitespace()
        {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    let candidate = norm[..end].trim().trim_end_matches(['+', '-']).trim();
    if !candidate.is_empty() && parse_formula(candidate).is_ok() {
        return Some(candidate.to_string());
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AttackRollKind {
    AttackRoll { bonus: i32 },
    Save { ability: Option<String>, dc: i32 },
    Direct,
}

pub fn parse_to_hit(raw: &str) -> AttackRollKind {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return AttackRollKind::Direct;
    }
    if let Some(bonus) = parse_signed_int(trimmed) {
        return AttackRollKind::AttackRoll { bonus };
    }
    let upper = trimmed.to_ascii_uppercase();
    // Look for "DC 15" or "DEX DC 15" or "WIS 14"
    let abilities = ["STR", "DEX", "CON", "INT", "WIS", "CHA"];
    let found_ability = abilities
        .iter()
        .find(|ab| {
            upper
                .split_whitespace()
                .any(|tok| tok == **ab || tok.starts_with(&format!("{ab}:")))
        })
        .map(|s| (*s).to_string());
    let has_dc = upper.contains("DC");
    if has_dc || found_ability.is_some() {
        // Extract first integer
        let mut digits = String::new();
        for ch in upper.chars() {
            if ch.is_ascii_digit() {
                digits.push(ch);
            } else if !digits.is_empty() {
                break;
            }
        }
        if let Ok(dc) = digits.parse::<i32>() {
            if (1..=60).contains(&dc) {
                return AttackRollKind::Save {
                    ability: found_ability,
                    dc,
                };
            }
        }
    }
    AttackRollKind::Direct
}

pub fn signed(n: i32) -> String {
    if n < 0 {
        format!("-{}", n.abs())
    } else {
        format!("+{n}")
    }
}

// --- Sheet Combat Snapshot (Source of Truth from QuickJS Runtime) ---

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SheetAbility {
    pub label: String,
    pub score_field: String,
    pub score: String,
    pub modifier: String,
    pub save_mod: String,
    pub save_prof: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SheetAttack {
    pub key: String,
    pub index: usize,
    pub name: String,
    pub to_hit: String,
    pub damage: String,
    pub damage_type: String,
    pub range: String,
    pub description: String,
}

impl SheetAttack {
    pub fn roll_kind(&self) -> AttackRollKind {
        parse_to_hit(&self.to_hit)
    }

    pub fn parsed_damage_formula(&self) -> Option<String> {
        extract_sheet_damage_formula(&self.damage)
    }

    pub fn normalized_damage_type(&self) -> String {
        let t = self.damage_type.trim().to_ascii_lowercase();
        if t.is_empty() {
            "untyped".to_string()
        } else {
            t
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SheetResource {
    pub id: String,
    pub name: String,
    pub max: String,
    pub used: String,
    pub recovery: String,
    pub used_field: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SheetSlotBox {
    pub field: String,
    pub checked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SheetSpellSlot {
    pub level: u8,
    pub label: String,
    pub total: usize,
    pub used: usize,
    pub boxes: Vec<SheetSlotBox>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SheetCurrency {
    pub cp: String,
    pub sp: String,
    pub ep: String,
    pub gp: String,
    pub pp: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SheetSpellcasting {
    pub dc1: String,
    pub mod1: String,
    pub dc2: String,
    pub mod2: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SheetCompanion {
    pub id: String,
    pub prefix: String,
    pub name: String,
    pub ac: String,
    pub hp_current: String,
    pub hp_max: String,
    pub hp_temp: String,
    pub hp_field: String,
    pub hp_temp_field: String,
    pub attacks: Vec<SheetAttack>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CombatSheetSnapshot {
    pub name: String,
    pub class_and_levels: String,
    pub level: String,
    pub ac: String,
    pub init: String,
    pub speed: String,
    pub proficiency: String,
    pub hp_current: String,
    pub hp_max: String,
    pub hp_temp: String,
    pub inspiration: bool,
    pub spellcasting: SheetSpellcasting,
    pub abilities: Vec<SheetAbility>,
    pub attacks: Vec<SheetAttack>,
    pub companions: Vec<SheetCompanion>,
    pub resources: Vec<SheetResource>,
    pub spell_slots: Vec<SheetSpellSlot>,
    pub currency: SheetCurrency,
}

const EXTRACT_COMBAT_SNAPSHOT_JS: &str = r#"(function(){
  function gv(n){var f=getField(n);return f?String(f.valueAsString||''):'';}
  function gd(n){var f=getField(n);if(!f)return '';return f._formatted!==undefined&&f._formatted!==''?String(f._formatted):String(f.valueAsString||'');}
  function gb(n){var f=getField(n);if(!f)return false;var v=String(f.valueAsString||'');return v!==''&&v!=='Off'&&v!=='false';}
  var abilitiesSpec=[
    ['STR','Str','Str Mod','Str ST Mod','Str ST Prof'],
    ['DEX','Dex','Dex Mod','Dex ST Mod','Dex ST Prof'],
    ['CON','Con','Con Mod','Con ST Mod','Con ST Prof'],
    ['INT','Int','Int Mod','Int ST Mod','Int ST Prof'],
    ['WIS','Wis','Wis Mod','Wis ST Mod','Wis ST Prof'],
    ['CHA','Cha','Cha Mod','Cha ST Mod','Cha ST Prof']
  ];
  var abilities=[];
  for(var i=0;i<abilitiesSpec.length;i++){
    var a=abilitiesSpec[i];
    abilities.push({
      label:a[0],scoreField:a[1],score:gv(a[1]),modifier:gd(a[2]),
      saveMod:gd(a[3]),saveProf:gb(a[4])
    });
  }
  var attacks=[];
  for(var ai=1;ai<=5;ai++){
    var wName=gv('BlueText.Attack.'+ai)||gv('Attack.'+ai+'.Weapon Selection');
    var toHit=gv('Attack.'+ai+'.To Hit');
    var dmg=gv('Attack.'+ai+'.Damage');
    if(wName||toHit||dmg){
      attacks.push({
        key:'pc:'+ai,
        index:ai,
        name:wName||('Attack '+ai),
        toHit:toHit,
        damage:dmg,
        damageType:gv('Attack.'+ai+'.Damage Type'),
        range:gv('Attack.'+ai+'.Range'),
        description:gv('Attack.'+ai+'.Description')
      });
    }
  }
  var compPrefixes=[];
  var seenComp={};
  var rawComp=gv('Template.extras.AScomp');
  if(rawComp){
    var parts=rawComp.split(',');
    for(var ci=0;ci<parts.length;ci++){
      var p=parts[ci];
      if(!seenComp[p]){seenComp[p]=true;compPrefixes.push(p);}
    }
  }
  if(!seenComp[''] && (getField('Comp.Use.Name')||getField('Comp.Use.Attack.1.Weapon Selection'))){
    seenComp['']=true;
    compPrefixes.unshift('');
  }
  var companions=[];
  for(var cpi=0;cpi<compPrefixes.length;cpi++){
    var cp=compPrefixes[cpi];
    var cName=gv(cp+'Comp.Use.Name')||gv(cp+'Comp.Use.Race');
    var cAc=gv(cp+'Comp.Use.AC');
    var cHpCur=gv(cp+'Comp.Use.HP.Current');
    var cHpMax=gv(cp+'Comp.Use.HP.Max');
    var cHpTemp=gv(cp+'Comp.Use.HP.Temp');
    var cAttacks=[];
    for(var cai=1;cai<=3;cai++){
      var cw=gv(cp+'Comp.Use.Attack.'+cai+'.Weapon Selection')||gv(cp+'Comp.Use.Attack.'+cai+'.Weapon');
      var cth=gv(cp+'Comp.Use.Attack.'+cai+'.To Hit');
      var cdmg=gv(cp+'Comp.Use.Attack.'+cai+'.Damage');
      if(cw||cth||cdmg){
        cAttacks.push({
          key:'comp:'+cpi+':'+cai,
          index:cai,
          name:cw||('Attack '+cai),
          toHit:cth,
          damage:cdmg,
          damageType:gv(cp+'Comp.Use.Attack.'+cai+'.Damage Type'),
          range:gv(cp+'Comp.Use.Attack.'+cai+'.Range'),
          description:gv(cp+'Comp.Use.Attack.'+cai+'.Description')
        });
      }
    }
    if(cName||cAc||cHpMax||cAttacks.length>0){
      companions.push({
        id:'comp:'+cpi,
        prefix:cp,
        name:cName||('Companion '+(cpi+1)),
        ac:cAc,
        hpCurrent:cHpCur,
        hpMax:cHpMax,
        hpTemp:cHpTemp,
        hpField:cp+'Comp.Use.HP.Current',
        hpTempField:cp+'Comp.Use.HP.Temp',
        attacks:cAttacks
      });
    }
  }
  var resources=[];
  var seenRes={};
  for(var ni=0;ni<__host.names.length;ni++){
    var fn=__host.names[ni];
    if(fn.indexOf('Limited Feature ')===0 && fn.indexOf('Limited Feature Max Usages ')!==0 && fn.indexOf('Limited Feature Used ')!==0 && fn.indexOf('Limited Feature Recovery ')!==0){
      var suffix=fn.slice('Limited Feature '.length);
      if(!seenRes[suffix]){
        seenRes[suffix]=true;
        var rName=gv(fn);
        var rMax=gv('Limited Feature Max Usages '+suffix);
        var rUsed=gv('Limited Feature Used '+suffix);
        var rRec=gv('Limited Feature Recovery '+suffix);
        if(rName||rMax){
          resources.push({
            id:suffix,name:rName||('Feature '+suffix),
            max:rMax,used:rUsed,recovery:rRec,
            usedField:'Limited Feature Used '+suffix
          });
        }
      }
    }
  }
  var spellSlots=[];
  var slotOrder=['mid','top1','top2.1','top2.2','bottom1','bottom2.1','bottom2.2'];
  for(var lvl=1;lvl<=9;lvl++){
    var total=parseInt(gv('SpellSlots.CheckboxesSet.lvl'+lvl),10)||0;
    if(total>0){
      var boxes=[];
      var usedCount=0;
      for(var bi=0;bi<slotOrder.length;bi++){
        var bName='SpellSlots.Checkboxes.lvl'+lvl+'.'+slotOrder[bi];
        var bf=getField(bName);
        if(bf && bf.display!==display.hidden && bf.display!==display.noView){
          var ch=gb(bName);
          if(ch)usedCount++;
          boxes.push({field:bName,checked:ch});
        }
      }
      if(boxes.length===0){
        for(var bj=0;bj<Math.min(total,slotOrder.length);bj++){
          var fb='SpellSlots.Checkboxes.lvl'+lvl+'.'+slotOrder[bj];
          if(getField(fb)){
            var ch2=gb(fb);
            if(ch2)usedCount++;
            boxes.push({field:fb,checked:ch2});
          }
        }
      }
      spellSlots.push({level:lvl,label:'Level '+lvl,total:total,used:usedCount,boxes:boxes});
    }
  }
  var pactTotal=parseInt(gv('Pact Magic Slots'),10)||0;
  if(pactTotal>0){
    var pBoxes=[];
    var pUsed=0;
    for(var pi=0;pi<slotOrder.length;pi++){
      var pb='SpellSlots.Checkboxes.lvl0.'+slotOrder[pi];
      var pf=getField(pb);
      if(pf && pf.display!==display.hidden && pf.display!==display.noView){
        var pc=gb(pb);
        if(pc)pUsed++;
        pBoxes.push({field:pb,checked:pc});
      }
    }
    spellSlots.unshift({level:0,label:'Pact Magic',total:pactTotal,used:pUsed,boxes:pBoxes});
  }
  return {
    name:gv('PC Name'),
    classAndLevels:gv('Class and Levels'),
    level:gv('Character Level'),
    ac:gv('AC'),
    init:gd('Init'),
    speed:gv('Speed'),
    proficiency:gd('Proficiency Bonus'),
    hpCurrent:gv('HP Current'),
    hpMax:gv('HP Max'),
    hpTemp:gv('HP Temp'),
    inspiration:gb('Inspiration'),
    spellcasting:{
      dc1:gv('Spell save DC 1'),
      mod1:gd('Spell DC 1 Mod'),
      dc2:gv('Spell save DC 2'),
      mod2:gd('Spell DC 2 Mod')
    },
    abilities:abilities,
    attacks:attacks,
    companions:companions,
    resources:resources,
    spellSlots:spellSlots,
    currency:{
      cp:gv('Copper Pieces'),
      sp:gv('Silver Pieces'),
      ep:gv('Electrum Pieces'),
      gp:gv('Gold Pieces'),
      pp:gv('Platinum Pieces')
    }
  };
})()"#;

impl CombatSheetSnapshot {
    pub fn fetch(rt: &Runtime) -> Self {
        let Ok(val) = rt.eval(EXTRACT_COMBAT_SNAPSHOT_JS) else {
            return Self::default();
        };
        serde_json::from_value(val).unwrap_or_default()
    }

    pub fn find_attack(&self, key: &str) -> Option<(&str, &SheetAttack)> {
        if let Some(a) = self.attacks.iter().find(|a| a.key == key) {
            let actor = if self.name.trim().is_empty() {
                "Character"
            } else {
                self.name.trim()
            };
            return Some((actor, a));
        }
        for comp in &self.companions {
            if let Some(a) = comp.attacks.iter().find(|a| a.key == key) {
                return Some((comp.name.as_str(), a));
            }
        }
        None
    }

    pub fn all_attack_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.attacks.iter().map(|a| a.key.clone()).collect();
        for comp in &self.companions {
            keys.extend(comp.attacks.iter().map(|a| a.key.clone()));
        }
        keys
    }
}

// --- Combat Configuration & Roll Models ---

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RollMode {
    #[default]
    Normal,
    Advantage,
    Disadvantage,
    SuperAdvantage,
}

impl RollMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Advantage => "Adv",
            Self::Disadvantage => "Dis",
            Self::SuperAdvantage => "3d20",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CritMode {
    #[default]
    DoubleDice,
    DoubleResult,
    NoDouble,
}

impl CritMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::DoubleDice => "Double dice",
            Self::DoubleResult => "Double result",
            Self::NoDouble => "Do not double",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DamageCondition {
    #[default]
    Always,
    Crit,
    NonCrit,
    NaturalGt {
        value: i32,
    },
    TotalGte {
        value: i32,
    },
}

impl DamageCondition {
    pub fn label(self) -> String {
        match self {
            Self::Always => "Always".into(),
            Self::Crit => "Critical hit".into(),
            Self::NonCrit => "Non-crit".into(),
            Self::NaturalGt { value } => format!("Nat d20 > {value}"),
            Self::TotalGte { value } => format!("Total >= {value}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConditionRollEffect {
    #[default]
    None,
    Advantage,
    ExtraDie,
    Disadvantage,
}

impl ConditionRollEffect {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Track only",
            Self::Advantage => "Advantage",
            Self::ExtraDie => "+1d20 Adv",
            Self::Disadvantage => "Disadvantage",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttackRollPrefs {
    pub repeat_count: u8,
    pub roll_mode: RollMode,
    pub crit_threshold: u8,
    pub crit_mode: CritMode,
    pub to_hit_adjustment: String,
}

impl Default for AttackRollPrefs {
    fn default() -> Self {
        Self {
            repeat_count: 1,
            roll_mode: RollMode::Normal,
            crit_threshold: 20,
            crit_mode: CritMode::DoubleDice,
            to_hit_adjustment: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtraDamageSource {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub formula: String,
    pub damage_type: String,
    pub crit_mode: CritMode,
    pub condition: DamageCondition,
    /// Empty string means applies to all attacks; otherwise matches `SheetAttack.key`.
    pub attack_scope: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CombatCondition {
    pub id: String,
    pub name: String,
    pub active: bool,
    pub effect: ConditionRollEffect,
    pub to_hit_adjustment: String,
    pub damage_formula: String,
    pub damage_type: String,
    pub damage_crit: CritMode,
    pub ac_mod: i32,
    pub note: String,
}

pub fn default_conditions() -> Vec<CombatCondition> {
    vec![
        CombatCondition {
            id: "reckless".into(),
            name: "Reckless Attack".into(),
            active: false,
            effect: ConditionRollEffect::Advantage,
            to_hit_adjustment: String::new(),
            damage_formula: String::new(),
            damage_type: "primary".into(),
            damage_crit: CritMode::NoDouble,
            ac_mod: 0,
            note: "Advantage on melee STR attacks; attacks against you have advantage.".into(),
        },
        CombatCondition {
            id: "raging".into(),
            name: "Raging".into(),
            active: false,
            effect: ConditionRollEffect::None,
            to_hit_adjustment: String::new(),
            damage_formula: "2".into(),
            damage_type: "primary".into(),
            damage_crit: CritMode::NoDouble,
            ac_mod: 0,
            note: "Bonus melee damage while raging (adjust value for level).".into(),
        },
        CombatCondition {
            id: "bless".into(),
            name: "Bless".into(),
            active: false,
            effect: ConditionRollEffect::None,
            to_hit_adjustment: "+1d4".into(),
            damage_formula: String::new(),
            damage_type: "primary".into(),
            damage_crit: CritMode::NoDouble,
            ac_mod: 0,
            note: "Add 1d4 to attack rolls and saving throws.".into(),
        },
        CombatCondition {
            id: "blinded".into(),
            name: "Blinded".into(),
            active: false,
            effect: ConditionRollEffect::Disadvantage,
            to_hit_adjustment: String::new(),
            damage_formula: String::new(),
            damage_type: "primary".into(),
            damage_crit: CritMode::NoDouble,
            ac_mod: 0,
            note: "Attack rolls have disadvantage.".into(),
        },
        CombatCondition {
            id: "frightened".into(),
            name: "Frightened".into(),
            active: false,
            effect: ConditionRollEffect::Disadvantage,
            to_hit_adjustment: String::new(),
            damage_formula: String::new(),
            damage_type: "primary".into(),
            damage_crit: CritMode::NoDouble,
            ac_mod: 0,
            note: "Disadvantage on attack rolls while source of fear is in sight.".into(),
        },
        CombatCondition {
            id: "poisoned".into(),
            name: "Poisoned".into(),
            active: false,
            effect: ConditionRollEffect::Disadvantage,
            to_hit_adjustment: String::new(),
            damage_formula: String::new(),
            damage_type: "primary".into(),
            damage_crit: CritMode::NoDouble,
            ac_mod: 0,
            note: "Disadvantage on attack rolls and ability checks.".into(),
        },
        CombatCondition {
            id: "prone".into(),
            name: "Prone".into(),
            active: false,
            effect: ConditionRollEffect::Disadvantage,
            to_hit_adjustment: String::new(),
            damage_formula: String::new(),
            damage_type: "primary".into(),
            damage_crit: CritMode::NoDouble,
            ac_mod: 0,
            note: "Disadvantage on attack rolls.".into(),
        },
        CombatCondition {
            id: "restrained".into(),
            name: "Restrained".into(),
            active: false,
            effect: ConditionRollEffect::Disadvantage,
            to_hit_adjustment: String::new(),
            damage_formula: String::new(),
            damage_type: "primary".into(),
            damage_crit: CritMode::NoDouble,
            ac_mod: 0,
            note: "Attack rolls have disadvantage; speed 0.".into(),
        },
        CombatCondition {
            id: "invisible".into(),
            name: "Invisible".into(),
            active: false,
            effect: ConditionRollEffect::Advantage,
            to_hit_adjustment: String::new(),
            damage_formula: String::new(),
            damage_type: "primary".into(),
            damage_crit: CritMode::NoDouble,
            ac_mod: 0,
            note: "Advantage on attack rolls against targets that cannot see you.".into(),
        },
    ]
}

// --- Roll Results ---

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RolledTerm {
    pub sign: i32,
    pub sides: Option<u32>,
    pub rolls: Vec<u32>,
    pub flat: Option<i32>,
    pub subtotal: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RolledDamageSource {
    pub name: String,
    pub damage_type: String,
    pub formula: String,
    pub terms: Vec<RolledTerm>,
    pub total: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StrikeRollResult {
    pub label: String,
    pub roll_kind: AttackRollKind,
    pub d20_rolls: Vec<u32>,
    pub kept_index: usize,
    pub kept_d20: u32,
    pub base_bonus: i32,
    pub adjustment_terms: Vec<RolledTerm>,
    pub adjustment_total: i32,
    pub attack_total: i32,
    pub natural_one: bool,
    pub critical: bool,
    pub hit: bool,
    pub damage_rows: Vec<RolledDamageSource>,
    pub excluded_sources: Vec<String>,
    pub total_damage: i32,
    pub by_type: BTreeMap<String, i32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionRollResult {
    pub attack_key: String,
    pub actor_name: String,
    pub action_name: String,
    pub strikes: Vec<StrikeRollResult>,
    pub total_damage: i32,
    pub by_type: BTreeMap<String, i32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollHistoryEntry {
    pub id: u64,
    pub timestamp_secs: u64,
    pub label: String,
    pub headline: String,
    pub breakdown: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnTotals {
    pub total_damage: i32,
    pub by_type: BTreeMap<String, i32>,
    pub strike_chips: Vec<(String, String, bool, bool)>,
}

#[derive(Clone, Debug)]
pub struct CombatDashboardState {
    pub attack_prefs: BTreeMap<String, AttackRollPrefs>,
    pub extra_sources: Vec<ExtraDamageSource>,
    pub conditions: Vec<CombatCondition>,
    pub current_turn: BTreeMap<String, ActionRollResult>,
    pub history: Vec<RollHistoryEntry>,
    pub next_id: u64,
    pub history_open: bool,
    pub last_error: Option<String>,
    // Inline add-source draft fields (for desktop UI)
    pub draft_source_name: String,
    pub draft_source_formula: String,
    pub draft_source_type: String,
    pub draft_source_crit: CritMode,
    pub draft_source_cond: DamageCondition,
    // Inline add-condition draft fields
    pub draft_cond_name: String,
    pub draft_cond_effect: ConditionRollEffect,
    pub draft_cond_to_hit: String,
    pub draft_cond_damage: String,
    pub draft_cond_ac: String,
}

impl Default for CombatDashboardState {
    fn default() -> Self {
        Self {
            attack_prefs: BTreeMap::new(),
            extra_sources: Vec::new(),
            conditions: default_conditions(),
            current_turn: BTreeMap::new(),
            history: Vec::new(),
            next_id: 1,
            history_open: false,
            last_error: None,
            draft_source_name: String::new(),
            draft_source_formula: "1d6".into(),
            draft_source_type: "slashing".into(),
            draft_source_crit: CritMode::DoubleDice,
            draft_source_cond: DamageCondition::Always,
            draft_cond_name: String::new(),
            draft_cond_effect: ConditionRollEffect::None,
            draft_cond_to_hit: String::new(),
            draft_cond_damage: String::new(),
            draft_cond_ac: "0".into(),
        }
    }
}

impl CombatDashboardState {
    pub fn prefs_for(&self, key: &str) -> AttackRollPrefs {
        self.attack_prefs.get(key).cloned().unwrap_or_default()
    }

    pub fn prefs_for_mut(&mut self, key: &str) -> &mut AttackRollPrefs {
        self.attack_prefs.entry(key.to_string()).or_default()
    }

    pub fn active_ac_delta(&self) -> i32 {
        self.conditions
            .iter()
            .filter(|c| c.active)
            .map(|c| c.ac_mod)
            .sum()
    }

    pub fn effective_ac(&self, base_ac_raw: &str) -> (String, i32) {
        let delta = self.active_ac_delta();
        if delta == 0 {
            return (
                if base_ac_raw.trim().is_empty() {
                    "—".into()
                } else {
                    base_ac_raw.trim().to_string()
                },
                0,
            );
        }
        if let Some(base) = parse_signed_int(base_ac_raw) {
            ((base + delta).to_string(), delta)
        } else {
            (format!("{} ({})", base_ac_raw.trim(), signed(delta)), delta)
        }
    }

    pub fn push_history(&mut self, label: String, headline: String, breakdown: String) {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let timestamp_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.history.insert(
            0,
            RollHistoryEntry {
                id,
                timestamp_secs,
                label,
                headline,
                breakdown,
            },
        );
        if self.history.len() > MAX_HISTORY {
            self.history.truncate(MAX_HISTORY);
        }
    }

    pub fn turn_totals(&self) -> TurnTotals {
        let mut totals = TurnTotals::default();
        for res in self.current_turn.values() {
            totals.total_damage += res.total_damage;
            for (k, v) in &res.by_type {
                *totals.by_type.entry(k.clone()).or_insert(0) += v;
            }
            for st in &res.strikes {
                let chip_val = match &st.roll_kind {
                    AttackRollKind::AttackRoll { .. } => {
                        if st.natural_one {
                            format!("{} (Nat 1)", st.attack_total)
                        } else if st.critical {
                            format!("{} CRIT · {}", st.attack_total, st.total_damage)
                        } else {
                            format!("{} · {}", st.attack_total, st.total_damage)
                        }
                    }
                    AttackRollKind::Save { ability, dc } => {
                        let ab = ability.as_deref().unwrap_or("Save");
                        format!("{ab} DC {dc} · {}", st.total_damage)
                    }
                    AttackRollKind::Direct => format!("{} dmg", st.total_damage),
                };
                totals
                    .strike_chips
                    .push((st.label.clone(), chip_val, st.critical, !st.hit));
            }
        }
        totals
    }

    pub fn format_turn_breakdown(&self) -> String {
        if self.current_turn.is_empty() {
            return String::new();
        }
        let totals = self.turn_totals();
        let mut lines = Vec::new();
        let types_str: String = totals
            .by_type
            .iter()
            .map(|(k, v)| format!("{v} {k}"))
            .collect::<Vec<_>>()
            .join(", ");
        if types_str.is_empty() {
            lines.push(format!(
                "Combat Turn — Total damage: {}",
                totals.total_damage
            ));
        } else {
            lines.push(format!(
                "Combat Turn — Total damage: {} ({types_str})",
                totals.total_damage
            ));
        }
        for res in self.current_turn.values() {
            for st in &res.strikes {
                lines.push(format_strike_line(&res.actor_name, st));
            }
        }
        lines.join("\n")
    }
}

pub fn format_strike_line(actor_name: &str, st: &StrikeRollResult) -> String {
    let head = match &st.roll_kind {
        AttackRollKind::AttackRoll { .. } => {
            let dice_str = st
                .d20_rolls
                .iter()
                .map(|d| d.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let tag = if st.natural_one {
                " [MISS / NAT 1]"
            } else if st.critical {
                " [CRIT]"
            } else {
                ""
            };
            format!(
                "{actor_name} — {}: d20 [{dice_str}] -> {} {} = {}{tag}",
                st.label,
                st.kept_d20,
                signed(st.base_bonus + st.adjustment_total),
                st.attack_total
            )
        }
        AttackRollKind::Save { ability, dc } => {
            let ab = ability.as_deref().unwrap_or("Save");
            format!("{actor_name} — {} ({ab} DC {dc})", st.label)
        }
        AttackRollKind::Direct => format!("{actor_name} — {}", st.label),
    };
    if !st.hit {
        return head;
    }
    let dmg_parts: Vec<String> = st
        .damage_rows
        .iter()
        .map(|r| format!("{}: {} {}", r.name, r.total, r.damage_type))
        .collect();
    if dmg_parts.is_empty() {
        head
    } else {
        format!(
            "{head} -> {} dmg ({})",
            st.total_damage,
            dmg_parts.join("; ")
        )
    }
}

// --- Core Rolling Engine ---

fn roll_terms<F: FnMut(u32) -> u32>(
    terms: &[FormulaTerm],
    crit_mode: CritMode,
    is_crit: bool,
    rng: &mut F,
) -> (Vec<RolledTerm>, i32) {
    let mut rolled = Vec::with_capacity(terms.len());
    let mut total = 0i32;

    for term in terms {
        match *term {
            FormulaTerm::Dice { sign, count, sides } => {
                let effective_count = if is_crit && crit_mode == CritMode::DoubleDice {
                    count.saturating_mul(2)
                } else {
                    count
                };
                let mut rolls = Vec::with_capacity(effective_count as usize);
                let mut sum = 0i32;
                for _ in 0..effective_count {
                    let r = rng(sides);
                    rolls.push(r);
                    sum += r as i32;
                }
                let subtotal = if is_crit && crit_mode == CritMode::DoubleResult {
                    sign * sum * 2
                } else {
                    sign * sum
                };
                total += subtotal;
                rolled.push(RolledTerm {
                    sign,
                    sides: Some(sides),
                    rolls,
                    flat: None,
                    subtotal,
                });
            }
            FormulaTerm::Flat { sign, value } => {
                let subtotal = sign * value;
                total += subtotal;
                rolled.push(RolledTerm {
                    sign,
                    sides: None,
                    rolls: Vec::new(),
                    flat: Some(value),
                    subtotal,
                });
            }
        }
    }

    (rolled, total)
}

/// Resolve effective (dice_count, keep_high) from attack pref + active conditions (5e adv/dis cancellation).
pub fn resolve_d20_pool(pref_mode: RollMode, conditions: &[CombatCondition]) -> (u32, bool) {
    let mut adv_count = match pref_mode {
        RollMode::Advantage => 1u32,
        RollMode::SuperAdvantage => 2u32,
        _ => 0u32,
    };
    let mut has_dis = matches!(pref_mode, RollMode::Disadvantage);
    let mut extra_dice = 0u32;

    for c in conditions.iter().filter(|c| c.active) {
        match c.effect {
            ConditionRollEffect::Advantage => adv_count = adv_count.max(1),
            ConditionRollEffect::ExtraDie => {
                adv_count = adv_count.max(1);
                extra_dice += 1;
            }
            ConditionRollEffect::Disadvantage => has_dis = true,
            ConditionRollEffect::None => {}
        }
    }

    let has_adv = adv_count > 0;
    if has_adv && has_dis {
        // 5e rule: advantage and disadvantage cancel out
        (1, true)
    } else if has_dis {
        (2, false)
    } else if has_adv {
        let base = if matches!(pref_mode, RollMode::SuperAdvantage) {
            3
        } else {
            2
        };
        ((base + extra_dice).min(MAX_DICE), true)
    } else {
        (1, true)
    }
}

pub fn roll_strike_with_rng<F: FnMut(u32) -> u32>(
    attack: &SheetAttack,
    strike_label: String,
    prefs: &AttackRollPrefs,
    extra_sources: &[ExtraDamageSource],
    conditions: &[CombatCondition],
    rng: &mut F,
) -> Result<StrikeRollResult, String> {
    let roll_kind = attack.roll_kind();

    let (
        d20_rolls,
        kept_index,
        kept_d20,
        base_bonus,
        adjustment_terms,
        adjustment_total,
        attack_total,
        natural_one,
        critical,
        hit,
    ) = match &roll_kind {
        AttackRollKind::AttackRoll { bonus } => {
            let (dice_count, keep_high) = resolve_d20_pool(prefs.roll_mode, conditions);
            let mut rolls = Vec::with_capacity(dice_count as usize);
            for _ in 0..dice_count {
                rolls.push(rng(20));
            }
            let mut best_idx = 0usize;
            for (i, &v) in rolls.iter().enumerate().skip(1) {
                if (keep_high && v > rolls[best_idx]) || (!keep_high && v < rolls[best_idx]) {
                    best_idx = i;
                }
            }
            let kept = rolls[best_idx];

            // Combine to-hit adjustments from prefs + active conditions
            let mut adj_terms_parsed = Vec::new();
            if !prefs.to_hit_adjustment.trim().is_empty() {
                adj_terms_parsed.extend(parse_optional_adjustment(&prefs.to_hit_adjustment)?);
            }
            for c in conditions
                .iter()
                .filter(|c| c.active && !c.to_hit_adjustment.trim().is_empty())
            {
                adj_terms_parsed.extend(parse_optional_adjustment(&c.to_hit_adjustment)?);
            }
            let (adj_rolled, adj_total) =
                roll_terms(&adj_terms_parsed, CritMode::NoDouble, false, rng);
            let total = kept as i32 + *bonus + adj_total;
            let nat1 = kept == 1;
            let crit = !nat1 && kept >= prefs.crit_threshold.clamp(15, 20) as u32;
            (
                rolls, best_idx, kept, *bonus, adj_rolled, adj_total, total, nat1, crit, !nat1,
            )
        }
        AttackRollKind::Save { .. } | AttackRollKind::Direct => {
            (Vec::new(), 0, 0, 0, Vec::new(), 0, 0, false, false, true)
        }
    };

    let mut damage_rows = Vec::new();
    let mut excluded_sources = Vec::new();
    let mut by_type: BTreeMap<String, i32> = BTreeMap::new();
    let primary_type = attack.normalized_damage_type();

    if hit {
        if let Some(dmg_formula) = attack.parsed_damage_formula() {
            if let Ok(terms) = parse_formula(&dmg_formula) {
                let (rolled_terms, total) = roll_terms(&terms, prefs.crit_mode, critical, rng);
                let total = total.max(0);
                *by_type.entry(primary_type.clone()).or_insert(0) += total;
                damage_rows.push(RolledDamageSource {
                    name: attack.name.clone(),
                    damage_type: primary_type.clone(),
                    formula: dmg_formula,
                    terms: rolled_terms,
                    total,
                });
            }
        }

        let is_attack_roll = matches!(roll_kind, AttackRollKind::AttackRoll { .. });

        // Extra user-defined damage sources
        for src in extra_sources
            .iter()
            .filter(|s| s.enabled && (s.attack_scope.is_empty() || s.attack_scope == attack.key))
        {
            let triggered = match src.condition {
                DamageCondition::Always => true,
                DamageCondition::Crit => is_attack_roll && critical,
                DamageCondition::NonCrit => !critical,
                DamageCondition::NaturalGt { value } => is_attack_roll && (kept_d20 as i32) > value,
                DamageCondition::TotalGte { value } => is_attack_roll && attack_total >= value,
            };
            if !triggered {
                excluded_sources.push(src.name.clone());
                continue;
            }
            let terms = parse_formula(&src.formula)?;
            let (rolled_terms, total) = roll_terms(&terms, src.crit_mode, critical, rng);
            let dtype = if src.damage_type == "primary" || src.damage_type.trim().is_empty() {
                primary_type.clone()
            } else {
                src.damage_type.to_ascii_lowercase()
            };
            *by_type.entry(dtype.clone()).or_insert(0) += total;
            damage_rows.push(RolledDamageSource {
                name: src.name.clone(),
                damage_type: dtype,
                formula: src.formula.clone(),
                terms: rolled_terms,
                total,
            });
        }

        // Active condition bonus damage (e.g. Raging +2)
        if is_attack_roll {
            for cond in conditions
                .iter()
                .filter(|c| c.active && !c.damage_formula.trim().is_empty())
            {
                let terms = parse_formula(&cond.damage_formula)?;
                let (rolled_terms, total) = roll_terms(&terms, cond.damage_crit, critical, rng);
                let dtype = if cond.damage_type == "primary" || cond.damage_type.trim().is_empty() {
                    primary_type.clone()
                } else {
                    cond.damage_type.to_ascii_lowercase()
                };
                *by_type.entry(dtype.clone()).or_insert(0) += total;
                damage_rows.push(RolledDamageSource {
                    name: cond.name.clone(),
                    damage_type: dtype,
                    formula: cond.damage_formula.clone(),
                    terms: rolled_terms,
                    total,
                });
            }
        }
    }

    let total_damage: i32 = damage_rows.iter().map(|r| r.total).sum::<i32>().max(0);

    Ok(StrikeRollResult {
        label: strike_label,
        roll_kind,
        d20_rolls,
        kept_index,
        kept_d20,
        base_bonus,
        adjustment_terms,
        adjustment_total,
        attack_total,
        natural_one,
        critical,
        hit,
        damage_rows,
        excluded_sources,
        total_damage,
        by_type,
    })
}

pub fn roll_action_with_rng<F: FnMut(u32) -> u32>(
    snapshot: &CombatSheetSnapshot,
    state: &mut CombatDashboardState,
    attack_key: &str,
    rng: &mut F,
) -> Result<ActionRollResult, String> {
    let (actor_name, attack) = snapshot
        .find_attack(attack_key)
        .ok_or_else(|| format!("Attack '{attack_key}' not found on sheet."))?;
    let actor_name = actor_name.to_string();
    let attack = attack.clone();
    let prefs = state.prefs_for(attack_key);
    let count = prefs.repeat_count.clamp(1, 6);

    let mut strikes = Vec::with_capacity(count as usize);
    let mut total_damage = 0i32;
    let mut by_type: BTreeMap<String, i32> = BTreeMap::new();

    for i in 0..count {
        let label = if count > 1 {
            format!("{} #{}", attack.name, i + 1)
        } else {
            attack.name.clone()
        };
        let strike = roll_strike_with_rng(
            &attack,
            label,
            &prefs,
            &state.extra_sources,
            &state.conditions,
            rng,
        )?;
        total_damage += strike.total_damage;
        for (k, v) in &strike.by_type {
            *by_type.entry(k.clone()).or_insert(0) += v;
        }
        strikes.push(strike);
    }

    let result = ActionRollResult {
        attack_key: attack_key.to_string(),
        actor_name: actor_name.clone(),
        action_name: attack.name.clone(),
        strikes,
        total_damage,
        by_type,
    };
    state
        .current_turn
        .insert(attack_key.to_string(), result.clone());
    let breakdown = result
        .strikes
        .iter()
        .map(|s| format_strike_line(&actor_name, s))
        .collect::<Vec<_>>()
        .join("\n");
    state.push_history(
        format!("{actor_name} — {}", attack.name),
        format!("{} dmg", result.total_damage),
        breakdown,
    );
    state.last_error = None;
    Ok(result)
}

pub fn reroll_strike_with_rng<F: FnMut(u32) -> u32>(
    snapshot: &CombatSheetSnapshot,
    state: &mut CombatDashboardState,
    attack_key: &str,
    strike_idx: usize,
    rng: &mut F,
) -> Result<ActionRollResult, String> {
    let (actor_name, attack) = snapshot
        .find_attack(attack_key)
        .ok_or_else(|| format!("Attack '{attack_key}' not found on sheet."))?;
    let actor_name = actor_name.to_string();
    let attack = attack.clone();
    let prefs = state.prefs_for(attack_key);
    let existing = state
        .current_turn
        .get(attack_key)
        .ok_or_else(|| "Roll this action first.".to_string())?
        .clone();
    if strike_idx >= existing.strikes.len() {
        return Err("Strike index out of range.".into());
    }
    let label = existing.strikes[strike_idx].label.clone();
    let next_strike = roll_strike_with_rng(
        &attack,
        label,
        &prefs,
        &state.extra_sources,
        &state.conditions,
        rng,
    )?;
    let mut updated = existing;
    updated.strikes[strike_idx] = next_strike;
    updated.total_damage = updated.strikes.iter().map(|s| s.total_damage).sum();
    updated.by_type.clear();
    for st in &updated.strikes {
        for (k, v) in &st.by_type {
            *updated.by_type.entry(k.clone()).or_insert(0) += v;
        }
    }
    state
        .current_turn
        .insert(attack_key.to_string(), updated.clone());
    let line = format_strike_line(&actor_name, &updated.strikes[strike_idx]);
    state.push_history(
        format!("Reroll: {}", updated.strikes[strike_idx].label),
        format!("{} dmg", updated.strikes[strike_idx].total_damage),
        line,
    );
    state.last_error = None;
    Ok(updated)
}

pub fn roll_all_with_rng<F: FnMut(u32) -> u32>(
    snapshot: &CombatSheetSnapshot,
    state: &mut CombatDashboardState,
    rng: &mut F,
) -> Result<usize, String> {
    let keys = snapshot.all_attack_keys();
    if keys.is_empty() {
        return Err("No attacks on this character sheet yet.".into());
    }
    state.current_turn.clear();
    for key in &keys {
        let (actor_name, attack) = snapshot.find_attack(key).unwrap();
        let actor_name = actor_name.to_string();
        let attack = attack.clone();
        let prefs = state.prefs_for(key);
        let count = prefs.repeat_count.clamp(1, 6);
        let mut strikes = Vec::with_capacity(count as usize);
        let mut total_damage = 0i32;
        let mut by_type: BTreeMap<String, i32> = BTreeMap::new();
        for i in 0..count {
            let label = if count > 1 {
                format!("{} #{}", attack.name, i + 1)
            } else {
                attack.name.clone()
            };
            let strike = roll_strike_with_rng(
                &attack,
                label,
                &prefs,
                &state.extra_sources,
                &state.conditions,
                rng,
            )?;
            total_damage += strike.total_damage;
            for (k, v) in &strike.by_type {
                *by_type.entry(k.clone()).or_insert(0) += v;
            }
            strikes.push(strike);
        }
        state.current_turn.insert(
            key.clone(),
            ActionRollResult {
                attack_key: key.clone(),
                actor_name,
                action_name: attack.name,
                strikes,
                total_damage,
                by_type,
            },
        );
    }
    let totals = state.turn_totals();
    let breakdown = state.format_turn_breakdown();
    state.push_history(
        "Roll All".into(),
        format!("{} total dmg", totals.total_damage),
        breakdown,
    );
    state.last_error = None;
    Ok(keys.len())
}

pub fn roll_check_with_rng<F: FnMut(u32) -> u32>(
    state: &mut CombatDashboardState,
    label: &str,
    bonus: i32,
    mode: RollMode,
    rng: &mut F,
) -> (Vec<u32>, u32, i32) {
    let (count, keep_high) = match mode {
        RollMode::Normal => (1, true),
        RollMode::Advantage => (2, true),
        RollMode::Disadvantage => (2, false),
        RollMode::SuperAdvantage => (3, true),
    };
    let mut rolls = Vec::with_capacity(count);
    for _ in 0..count {
        rolls.push(rng(20));
    }
    let kept = if keep_high {
        *rolls.iter().max().unwrap()
    } else {
        *rolls.iter().min().unwrap()
    };
    let total = kept as i32 + bonus;
    let dice_str = rolls
        .iter()
        .map(|d| d.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let breakdown = format!(
        "{label}: d20 [{dice_str}] -> {kept} {} = {total}",
        signed(bonus)
    );
    state.push_history(label.to_string(), format!("{total}"), breakdown);
    (rolls, kept, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq_rng(values: Vec<u32>) -> impl FnMut(u32) -> u32 {
        let mut idx = 0;
        move |sides| {
            let v = values.get(idx).copied().unwrap_or(1);
            idx += 1;
            v.clamp(1, sides.max(1))
        }
    }

    #[test]
    fn parse_formula_handles_dice_flat_and_unicode_minus() {
        let terms = parse_formula("2d6 + 5 − 1d4 + d8").unwrap();
        assert_eq!(
            terms,
            vec![
                FormulaTerm::Dice {
                    sign: 1,
                    count: 2,
                    sides: 6
                },
                FormulaTerm::Flat { sign: 1, value: 5 },
                FormulaTerm::Dice {
                    sign: -1,
                    count: 1,
                    sides: 4
                },
                FormulaTerm::Dice {
                    sign: 1,
                    count: 1,
                    sides: 8
                },
            ]
        );
        assert!(parse_formula("0d6").is_err());
        assert!(parse_formula("101d6").is_err());
        assert!(parse_formula("1d1").is_err());
        assert!(parse_formula("bad").is_err());
    }

    #[test]
    fn parse_to_hit_distinguishes_attack_save_and_direct() {
        assert_eq!(parse_to_hit("+9"), AttackRollKind::AttackRoll { bonus: 9 });
        assert_eq!(parse_to_hit("−2"), AttackRollKind::AttackRoll { bonus: -2 });
        assert_eq!(
            parse_to_hit("Dex DC 15"),
            AttackRollKind::Save {
                ability: Some("DEX".into()),
                dc: 15,
            }
        );
        assert_eq!(
            parse_to_hit("DC 14"),
            AttackRollKind::Save {
                ability: None,
                dc: 14,
            }
        );
        assert_eq!(parse_to_hit("Auto"), AttackRollKind::Direct);
    }

    #[test]
    fn extract_sheet_damage_handles_versatile_and_suffixes() {
        assert_eq!(
            extract_sheet_damage_formula("1d8 + 4 / 1d10 + 4"),
            Some("1d8 + 4".into())
        );
        assert_eq!(
            extract_sheet_damage_formula("2d6+5 slashing"),
            Some("2d6+5".into())
        );
        assert_eq!(extract_sheet_damage_formula("—"), None);
    }

    #[test]
    fn advantage_and_disadvantage_cancel_out() {
        let mut conds = default_conditions();
        conds[0].active = true; // Reckless (Adv)
        assert_eq!(resolve_d20_pool(RollMode::Normal, &conds), (2, true));
        conds[3].active = true; // Blinded (Dis)
        assert_eq!(resolve_d20_pool(RollMode::Normal, &conds), (1, true));
    }

    #[test]
    fn crit_doubles_dice_and_triggers_crit_only_sources() {
        let attack = SheetAttack {
            key: "pc:1".into(),
            index: 1,
            name: "Greataxe".into(),
            to_hit: "+9".into(),
            damage: "1d12 + 5".into(),
            damage_type: "Slashing".into(),
            range: "Melee".into(),
            description: String::new(),
        };
        let prefs = AttackRollPrefs::default();
        let extras = vec![ExtraDamageSource {
            id: "bc".into(),
            name: "Brutal Critical".into(),
            enabled: true,
            formula: "1d12".into(),
            damage_type: "slashing".into(),
            crit_mode: CritMode::NoDouble,
            condition: DamageCondition::Crit,
            attack_scope: String::new(),
        }];
        let mut conds = default_conditions();
        conds[1].active = true; // Raging (+2)

        // d20 = 20 (crit!), 1d12 doubled -> 10, 8 (+5 = 23), Brutal Critical 1d12 -> 7, Rage -> +2 => 32
        let mut rng = seq_rng(vec![20, 10, 8, 7]);
        let res = roll_strike_with_rng(
            &attack,
            "Greataxe".into(),
            &prefs,
            &extras,
            &conds,
            &mut rng,
        )
        .unwrap();
        assert!(res.critical);
        assert!(res.hit);
        assert_eq!(res.attack_total, 29);
        assert_eq!(res.total_damage, 32);
        assert_eq!(res.by_type.get("slashing"), Some(&32));
        assert_eq!(res.damage_rows.len(), 3);
    }

    #[test]
    fn natural_one_misses_and_deals_zero_damage() {
        let attack = SheetAttack {
            key: "pc:1".into(),
            index: 1,
            name: "Longsword".into(),
            to_hit: "+7".into(),
            damage: "1d8 + 4".into(),
            damage_type: "Slashing".into(),
            range: "Melee".into(),
            description: String::new(),
        };
        let mut rng = seq_rng(vec![1]);
        let res = roll_strike_with_rng(
            &attack,
            "Longsword".into(),
            &AttackRollPrefs::default(),
            &[],
            &[],
            &mut rng,
        )
        .unwrap();
        assert!(res.natural_one);
        assert!(!res.hit);
        assert_eq!(res.total_damage, 0);
        assert!(res.damage_rows.is_empty());
    }

    #[test]
    fn roll_all_and_reroll_single_strike_update_turn_totals() {
        let snapshot = CombatSheetSnapshot {
            name: "Kara".into(),
            attacks: vec![SheetAttack {
                key: "pc:1".into(),
                index: 1,
                name: "Longbow".into(),
                to_hit: "+8".into(),
                damage: "1d8 + 4".into(),
                damage_type: "Piercing".into(),
                range: "150/600".into(),
                description: String::new(),
            }],
            ..Default::default()
        };
        let mut state = CombatDashboardState::default();
        state.prefs_for_mut("pc:1").repeat_count = 2;

        // Strike 1: d20=12, dmg=5+4=9. Strike 2: d20=15, dmg=6+4=10. Total=19.
        let mut rng = seq_rng(vec![12, 5, 15, 6]);
        let rolled = roll_all_with_rng(&snapshot, &mut state, &mut rng).unwrap();
        assert_eq!(rolled, 1);
        assert_eq!(state.turn_totals().total_damage, 19);

        // Reroll Strike 1: d20=18, dmg=8+4=12. New total = 12 + 10 = 22.
        let mut rng2 = seq_rng(vec![18, 8]);
        reroll_strike_with_rng(&snapshot, &mut state, "pc:1", 0, &mut rng2).unwrap();
        assert_eq!(state.turn_totals().total_damage, 22);
        assert!(state.format_turn_breakdown().contains("Total damage: 22"));
    }

    #[test]
    fn fetch_extracts_attacks_spellcasting_currency_and_companions_from_runtime() {
        use crate::pdf::Pdf;
        use lopdf::{dictionary, Document, Object, StringFormat};

        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );

        let text_fields = [
            ("PC Name", "Kaelen"),
            ("Class and Levels", "Barbarian 5"),
            ("AC", "16"),
            ("Init", "+2"),
            ("HP Current", "48"),
            ("HP Max", "55"),
            ("Attack.1.Weapon Selection", "Greataxe"),
            ("Attack.1.To Hit", "+7"),
            ("Attack.1.Damage", "1d12 + 4"),
            ("Attack.1.Damage Type", "Slashing"),
            ("Spell save DC 1", "14"),
            ("Gold Pieces", "250"),
            ("Template.extras.AScomp", "P1.AScomp."),
            ("P1.AScomp.Comp.Use.Name", "Red Hound"),
            ("P1.AScomp.Comp.Use.AC", "17"),
            ("P1.AScomp.Comp.Use.HP.Current", "120"),
            ("P1.AScomp.Comp.Use.HP.Max", "120"),
            ("P1.AScomp.Comp.Use.Attack.1.Weapon Selection", "Claw"),
            ("P1.AScomp.Comp.Use.Attack.1.To Hit", "+10"),
            ("P1.AScomp.Comp.Use.Attack.1.Damage", "2d10 + 6"),
            ("P1.AScomp.Comp.Use.Attack.1.Damage Type", "Slashing"),
        ];
        let mut field_refs = Vec::new();
        for (name, val) in text_fields {
            let fid = doc.add_object(dictionary! {
                "FT" => "Tx",
                "T" => Object::String(name.as_bytes().to_vec(), StringFormat::Literal),
                "V" => Object::String(val.as_bytes().to_vec(), StringFormat::Literal),
            });
            field_refs.push(fid.into());
        }
        let acro_id = doc.add_object(dictionary! { "Fields" => field_refs });
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
            "AcroForm" => acro_id,
        });
        doc.trailer.set("Root", catalog_id);

        let tmp_path =
            std::env::temp_dir().join(format!("mpmb-combat-test-{}.pdf", std::process::id()));
        doc.save(&tmp_path).unwrap();
        let pdf = std::sync::Arc::new(Pdf::open(&tmp_path).unwrap());
        let rt = Runtime::new(&pdf, vec![], vec![], false, None, None).unwrap();
        let _ = std::fs::remove_file(&tmp_path);

        let snap = CombatSheetSnapshot::fetch(&rt);
        assert_eq!(snap.name, "Kaelen");
        assert_eq!(snap.ac, "16");
        assert_eq!(snap.hp_current, "48");
        assert_eq!(snap.spellcasting.dc1, "14");
        assert_eq!(snap.currency.gp, "250");
        assert_eq!(snap.attacks.len(), 1);
        assert_eq!(snap.attacks[0].name, "Greataxe");
        assert_eq!(snap.companions.len(), 1);
        assert_eq!(snap.companions[0].name, "Red Hound");
        assert_eq!(snap.companions[0].attacks.len(), 1);
        assert_eq!(snap.companions[0].attacks[0].name, "Claw");
    }
}
