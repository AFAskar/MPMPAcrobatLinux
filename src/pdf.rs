mod appearance;
mod bookmark_tree;
mod buttons;
mod document_info;
mod embedded_fonts;
pub(crate) mod fast_write;
mod field_style;
mod installed_fonts;
mod rich_text;
mod structure;
pub(crate) mod xfdf;
use anyhow::{bail, Context, Result};
use fast_write::PdfStore;
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, OnceLock},
};
use structure::Template;

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Widget {
    pub id: ObjectId,
    pub page: i32,
    pub rect: Vec<f64>,
    pub flags: i64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actions: BTreeMap<String, String>,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Field {
    pub name: String,
    pub id: ObjectId,
    pub value: Value,
    pub default_value: Value,
    pub kind: String,
    pub user_name: String,
    pub submit_name: String,
    pub flags: i64,
    pub alignment: i64,
    pub display: i32,
    pub text_size: f64,
    pub text_font: String,
    pub text_color: Value,
    pub fill_color: Value,
    pub stroke_color: Value,
    pub line_width: f64,
    pub border_style: String,
    pub rich_metadata: Value,
    pub widgets: Vec<Widget>,
    pub actions: BTreeMap<String, String>,
    pub items: Vec<Value>,
    pub export_values: Vec<String>,
    pub caption: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_key: Option<String>,
}
// Non-leaf field entries can occupy real /CO slots without an executable
// action. Preserve their references and positions; calcOrderIndex counts them.
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(untagged)]
pub enum CalculationEntry {
    Field(String),
    Preserved { reference: ObjectId },
}

#[derive(Default)]
pub(crate) struct PdfCaches {
    raw_bytes: Option<Arc<[u8]>>,
    raw_spans: OnceLock<HashMap<ObjectId, (usize, usize)>>,
    embedded_font_index: OnceLock<embedded_fonts::EmbeddedFontIndex>,
    embedded_font_state: Mutex<(bool, HashMap<String, Option<EmbeddedFont>>)>,
    existing_unicode_fonts: OnceLock<HashMap<(String, [u8; 32]), ObjectId>>,
    last_startxref: OnceLock<Option<usize>>,
    incremental_revisions: OnceLock<usize>,
    templates: OnceLock<BTreeMap<String, Template>>,
    icon_keys: Mutex<HashMap<ObjectId, Option<String>>>,
}

/// Maximum number of ISO 32000-1 incremental revisions allowed before the next
/// save automatically compacts the PDF into a single clean revision.
const MAX_INCREMENTAL_REVISIONS: usize = 8;

pub struct Pdf {
    pub doc: Document,
    pub fields: BTreeMap<String, Field>,
    pub scripts: Vec<(String, String)>,
    pub order: Vec<CalculationEntry>,
    pub info: Value,
    pub bookmarks: Value,
    pub path: PathBuf,
    pub template_names: Vec<String>,
    pub(crate) caches: PdfCaches,
}
fn resolved<'a>(d: &'a Document, o: &'a Object) -> Result<&'a Object> {
    Ok(d.dereference(o)?.1)
}
fn resolved_in<'a, D: PdfStore>(d: &'a D, o: &'a Object) -> Result<&'a Object> {
    Ok(d.dereference(o)?.1)
}
fn text(d: &Document, o: &Object) -> String {
    text_in(d, o)
}
fn text_in<D: PdfStore>(d: &D, o: &Object) -> String {
    let Ok(o) = resolved_in(d, o) else {
        return String::new();
    };
    match o {
        Object::String(b, _) => decode_text_string(b),
        Object::Name(b) => String::from_utf8_lossy(b).into(),
        Object::Integer(v) => v.to_string(),
        Object::Real(v) => v.to_string(),
        Object::Stream(s) => decode_stream(
            &s.decompressed_content()
                .unwrap_or_else(|_| s.content.clone()),
        ),
        _ => String::new(),
    }
}
fn pdfdoc_char(byte: u8) -> char {
    match byte {
        0x18 => '\u{02D8}',
        0x19 => '\u{02C7}',
        0x1A => '\u{02C6}',
        0x1B => '\u{02D9}',
        0x1C => '\u{02DD}',
        0x1D => '\u{02DB}',
        0x1E => '\u{02DA}',
        0x1F => '\u{02DC}',
        0x80 => '\u{2022}',
        0x81 => '\u{2020}',
        0x82 => '\u{2021}',
        0x83 => '\u{2026}',
        0x84 => '\u{2014}',
        0x85 => '\u{2013}',
        0x86 => '\u{0192}',
        0x87 => '\u{2044}',
        0x88 => '\u{2039}',
        0x89 => '\u{203A}',
        0x8A => '\u{2212}',
        0x8B => '\u{2030}',
        0x8C => '\u{201E}',
        0x8D => '\u{201C}',
        0x8E => '\u{201D}',
        0x8F => '\u{2018}',
        0x90 => '\u{2019}',
        0x91 => '\u{201A}',
        0x92 => '\u{2122}',
        0x93 => '\u{FB01}',
        0x94 => '\u{FB02}',
        0x95 => '\u{0141}',
        0x96 => '\u{0152}',
        0x97 => '\u{0160}',
        0x98 => '\u{0178}',
        0x99 => '\u{017D}',
        0x9A => '\u{0131}',
        0x9B => '\u{0142}',
        0x9C => '\u{0153}',
        0x9D => '\u{0161}',
        0x9E => '\u{017E}',
        0xA0 => '\u{20AC}',
        _ => char::from(byte),
    }
}
fn decode_bom(b: &[u8]) -> Option<String> {
    if b.starts_with(&[254, 255]) {
        let mut out = String::with_capacity(b.len() / 2);
        for res in char::decode_utf16(
            b[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|x| u16::from_be_bytes(*x)),
        ) {
            out.push(res.unwrap_or(char::REPLACEMENT_CHARACTER));
        }
        Some(out)
    } else if b.starts_with(&[255, 254]) {
        let mut out = String::with_capacity(b.len() / 2);
        for res in char::decode_utf16(
            b[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|x| u16::from_le_bytes(*x)),
        ) {
            out.push(res.unwrap_or(char::REPLACEMENT_CHARACTER));
        }
        Some(out)
    } else if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        Some(String::from_utf8_lossy(&b[3..]).into_owned())
    } else {
        None
    }
}
fn decode_text_string(b: &[u8]) -> String {
    if let Some(decoded) = decode_bom(b) {
        return decoded;
    }
    if b.iter()
        .all(|&x| (0x20..0x80).contains(&x) || matches!(x, b'\n' | b'\r' | b'\t'))
    {
        // Fast path: pure ASCII with no PDFDocEncoding control mappings (0x18..=0x1F).
        return String::from_utf8(b.to_vec()).expect("ASCII bytes are valid UTF-8");
    }
    let mut out = String::with_capacity(b.len() + 16);
    for &x in b {
        out.push(pdfdoc_char(x));
    }
    out
}
fn decode_stream(b: &[u8]) -> String {
    decode_bom(b).unwrap_or_else(|| {
        String::from_utf8(b.to_vec())
            .unwrap_or_else(|_| b.iter().map(|&x| pdfdoc_char(x)).collect())
    })
}
fn pdf_string(s: &str) -> Object {
    let mut b = vec![254, 255];
    for v in s.encode_utf16() {
        b.extend(v.to_be_bytes());
    }
    Object::String(b, StringFormat::Hexadecimal)
}
fn action(d: &Document, o: &Object) -> String {
    let Ok(a) = resolved(d, o).and_then(|x| Ok(x.as_dict()?)) else {
        return String::new();
    };
    a.get(b"JS").map(|x| text(d, x)).unwrap_or_default()
}
fn collect_name_pairs<'a>(
    d: &'a Document,
    o: &'a Object,
    out: &mut Vec<(String, &'a Object)>,
) -> Result<()> {
    let n = resolved(d, o)?.as_dict()?;
    if let Ok(a) = n.get(b"Names").and_then(Object::as_array) {
        for p in a.as_chunks::<2>().0 {
            out.push((text(d, &p[0]), &p[1]));
        }
    }
    if let Ok(a) = n.get(b"Kids").and_then(Object::as_array) {
        for c in a {
            collect_name_pairs(d, c, out)?;
        }
    }
    Ok(())
}
fn names(d: &Document, o: &Object, out: &mut Vec<(String, String)>) -> Result<()> {
    let mut pairs = Vec::new();
    collect_name_pairs(d, o, &mut pairs)?;
    if pairs.len() >= 4 {
        let decoded: Vec<(String, String)> = pairs
            .into_par_iter()
            .map(|(name, act)| (name, action(d, act)))
            .collect();
        out.extend(decoded);
    } else {
        for (name, act) in pairs {
            out.push((name, action(d, act)));
        }
    }
    Ok(())
}
fn action_cached(d: &Document, o: &Object, cache: &mut HashMap<ObjectId, String>) -> String {
    if let Ok(id) = o.as_reference() {
        if let Some(cached) = cache.get(&id) {
            return cached.clone();
        }
        let code = action(d, o);
        cache.insert(id, code.clone());
        return code;
    }
    action(d, o)
}
#[cfg(test)]
fn walk(
    d: &Document,
    r: &Object,
    prefix: &str,
    inherited: &Dictionary,
    page_map: &BTreeMap<ObjectId, i32>,
    out: &mut BTreeMap<String, Field>,
) -> Result<()> {
    let mut stack = Vec::with_capacity(8);
    if !inherited.is_empty() {
        stack.push(inherited);
    }
    let mut action_cache = HashMap::new();
    let hash_page_map: HashMap<ObjectId, i32> = page_map.iter().map(|(&k, &v)| (k, v)).collect();
    walk_inner(
        d,
        r,
        prefix,
        &mut stack,
        &hash_page_map,
        &mut action_cache,
        true,
        true,
        out,
    )
}
#[allow(clippy::too_many_arguments)]
fn walk_inner<'a>(
    d: &'a Document,
    r: &'a Object,
    prefix: &str,
    inherited: &mut Vec<&'a Dictionary>,
    page_map: &HashMap<ObjectId, i32>,
    action_cache: &mut HashMap<ObjectId, String>,
    compute_icon_keys: bool,
    eager_rich_defaults: bool,
    out: &mut BTreeMap<String, Field>,
) -> Result<()> {
    let id = r.as_reference()?;
    let obj = resolved(d, r)?.as_dict()?;
    let partial = obj.get(b"T").map(|v| text(d, v)).unwrap_or_default();
    let name = if prefix.is_empty() {
        partial
    } else if partial.is_empty() {
        prefix.into()
    } else {
        format!("{prefix}.{partial}")
    };
    let kids = obj
        .get(b"Kids")
        .and_then(Object::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if !kids.is_empty() {
        let mut named: Vec<&'a Object> = Vec::new();
        for k in kids {
            if resolved(d, k)
                .and_then(|v| Ok(v.as_dict()?.has(b"T")))
                .unwrap_or(false)
            {
                named.push(k);
            }
        }
        if !named.is_empty() {
            inherited.push(obj);
            if named.len() >= 4 && inherited.len() <= 3 {
                let parent_slice: &[&Dictionary] = inherited.as_slice();
                let chunks: Result<Vec<BTreeMap<String, Field>>> = named
                    .par_iter()
                    .map(|k| {
                        let mut local_fields = BTreeMap::new();
                        let mut local_inherited = parent_slice.to_vec();
                        let mut local_actions = HashMap::new();
                        walk_inner(
                            d,
                            k,
                            &name,
                            &mut local_inherited,
                            page_map,
                            &mut local_actions,
                            compute_icon_keys,
                            eager_rich_defaults,
                            &mut local_fields,
                        )?;
                        Ok(local_fields)
                    })
                    .collect();
                for chunk in chunks? {
                    out.extend(chunk);
                }
            } else {
                for k in named {
                    walk_inner(
                        d,
                        k,
                        &name,
                        inherited,
                        page_map,
                        action_cache,
                        compute_icon_keys,
                        eager_rich_defaults,
                        out,
                    )?;
                }
            }
            inherited.pop();
            return Ok(());
        }
    }
    if name.is_empty() {
        return Ok(());
    }
    let get_attr = |key: &[u8]| {
        obj.get(key)
            .ok()
            .or_else(|| inherited.iter().rev().find_map(|dict| dict.get(key).ok()))
    };
    let val = |key: &[u8]| get_attr(key).map(|x| text(d, x)).unwrap_or_default();
    let mut actions = BTreeMap::new();
    // Preserve legacy semantics where a leaf's /AA dictionary (even if null or
    // unresolved) overrides inherited /AA because attrs previously copied obj
    // over inherited before reading /AA.
    if let Some(aa) = get_attr(b"AA")
        .and_then(|v| resolved(d, v).ok())
        .and_then(|v| v.as_dict().ok())
    {
        for (k, v) in aa {
            actions.insert(
                String::from_utf8_lossy(k).into(),
                action_cached(d, v, action_cache),
            );
        }
    }
    let mut export_values = Vec::new();
    let mut widgets = Vec::new();
    let is_merged_widget = obj.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Widget");
    let refs = if is_merged_widget {
        std::slice::from_ref(r)
    } else {
        kids
    };
    let mut style_widget: Option<&Dictionary> = None;
    let mut display = 0;
    for w in refs {
        let (wid, wd) = if is_merged_widget {
            (id, obj)
        } else {
            (w.as_reference()?, resolved(d, w)?.as_dict()?)
        };
        if style_widget.is_none() {
            style_widget = Some(wd);
        }
        if let Ok(normal) = wd
            .get(b"AP")
            .and_then(|v| d.dereference(v).map(|(_, v)| v))
            .and_then(Object::as_dict)
            .and_then(|ap| ap.get(b"N"))
            .and_then(|v| d.dereference(v).map(|(_, v)| v))
            .and_then(Object::as_dict)
        {
            export_values.push(
                normal
                    .iter()
                    .find(|(k, _)| k.as_slice() != b"Off")
                    .map(|(k, _)| String::from_utf8_lossy(k).into_owned())
                    .unwrap_or_else(|| "Yes".into()),
            );
        }

        let mut widget_actions = BTreeMap::new();
        if let Ok(aa) = wd
            .get(b"AA")
            .and_then(|v| d.dereference(v).map(|(_, v)| v))
            .and_then(Object::as_dict)
        {
            for (k, v) in aa {
                let key = String::from_utf8_lossy(k).into_owned();
                let code = action_cached(d, v, action_cache);
                if matches!(key.as_str(), "K" | "F" | "V" | "C") {
                    actions.entry(key).or_insert(code);
                } else {
                    widget_actions.insert(key, code);
                }
            }
        }
        if let Ok(a) = wd.get(b"A") {
            let code = action_cached(d, a, action_cache);
            if !code.is_empty() {
                widget_actions.entry("U".into()).or_insert(code);
            }
        }
        let flags = wd
            .get(b"F")
            .ok()
            .and_then(|v| resolved(d, v).ok())
            .and_then(|v| v.as_i64().ok())
            .unwrap_or(4);
        display = if flags & 2 != 0 {
            1
        } else if flags & 32 != 0 {
            3
        } else if flags & 4 == 0 {
            2
        } else {
            0
        };
        let rect = wd
            .get(b"Rect")
            .and_then(Object::as_array)
            .map(|a| {
                a.iter()
                    .map(|v| v.as_float().unwrap_or(0.) as f64)
                    .collect()
            })
            .unwrap_or_default();
        widgets.push(Widget {
            id: wid,
            page: *page_map.get(&wid).unwrap_or(&-1),
            rect,
            flags,
            actions: widget_actions,
        });
    }
    let items = get_attr(b"Opt")
        .and_then(|v| resolved(d, v).ok())
        .and_then(|v| v.as_array().ok())
        .map(|a| {
            a.iter()
                .map(|o| match o {
                    Object::Array(a) => json!(a.iter().map(|x| text(d, x)).collect::<Vec<_>>()),
                    _ => json!(text(d, o)),
                })
                .collect()
        })
        .unwrap_or_default();
    // Reader base-field getters use widget zero even when it belongs to an
    // inactive template. Do not prefer a visible widget over PDF Kids order.
    let da = style_widget
        .and_then(|widget| widget.get(b"DA").ok())
        .map(|appearance| text(d, appearance))
        .unwrap_or_else(|| val(b"DA"));
    let alignment = style_widget
        .and_then(|widget| widget.get(b"Q").ok())
        .and_then(|q| q.as_i64().ok())
        .unwrap_or_else(|| get_attr(b"Q").and_then(|v| v.as_i64().ok()).unwrap_or(0));
    let mut stack_tokens = [""; 16];
    let mut stack_len = 0usize;
    let mut overflow_tokens: Vec<&str> = Vec::new();
    for tok in da.split_whitespace() {
        if overflow_tokens.is_empty() && stack_len < stack_tokens.len() {
            stack_tokens[stack_len] = tok;
            stack_len += 1;
        } else {
            if overflow_tokens.is_empty() {
                overflow_tokens.extend_from_slice(&stack_tokens[..stack_len]);
            }
            overflow_tokens.push(tok);
        }
    }
    let tokens: &[&str] = if overflow_tokens.is_empty() {
        &stack_tokens[..stack_len]
    } else {
        &overflow_tokens
    };
    let font_pos = tokens.iter().position(|t| *t == "Tf");
    let text_size = font_pos
        .and_then(|i| i.checked_sub(1))
        .and_then(|i| tokens[i].parse::<f64>().ok())
        .unwrap_or(0.);
    let text_font_raw = font_pos
        .and_then(|i| i.checked_sub(2))
        .map(|i| tokens[i].trim_start_matches('/'))
        .unwrap_or("Helvetica");
    // DA names address font resources. Reader's getter exposes the standard
    // font name, rather than aliases such as ZaDb, Helv or HeBo.
    let text_font = match text_font_raw {
        "Helv" => "Helvetica".to_owned(),
        "HeBo" => "Helvetica-Bold".to_owned(),
        "Cour" => "Courier".to_owned(),
        "Symb" => "Symbol".to_owned(),
        "ZaDb" => "ZapfDingbats".to_owned(),
        other => other.to_owned(),
    };
    let text_color = field_style::color_tokens(tokens)
        .with_context(|| format!("Default appearance color in {name}"))?;
    let fill_color = style_widget
        .and_then(|wd| widget_mk_color(d, wd, b"BG"))
        .unwrap_or_else(|| Value::Array(vec![Value::String("T".to_owned())]));
    let stroke_color = style_widget
        .and_then(|wd| widget_mk_color(d, wd, b"BC"))
        .unwrap_or_else(|| Value::Array(vec![Value::String("T".to_owned())]));
    let (line_width, border_style) = style_widget
        .map(|wd| widget_border(d, wd))
        .unwrap_or_else(|| (1.0, "solid".into()));
    let kind = val(b"FT");
    let flags = get_attr(b"Ff").and_then(|v| v.as_i64().ok()).unwrap_or(0);
    let value: Value = if kind == "Ch" && flags & 2097152 != 0 {
        match get_attr(b"V").and_then(|v| resolved(d, v).ok()) {
            Some(Object::Array(arr)) => {
                json!(arr.iter().map(|o| text(d, o)).collect::<Vec<_>>())
            }
            Some(obj) => json!(text(d, obj)),
            None => json!([]),
        }
    } else {
        let mut s = val(b"V");
        // Reader exposes an unset checkbox/radio value as Off. Keep the source
        // dictionary untouched so an unchanged logical Off does not invent /V.
        if kind == "Btn" && flags & 65536 == 0 && s.is_empty() {
            s = "Off".into();
        }
        Value::String(s)
    };
    let icon_key = if compute_icon_keys && kind == "Btn" && flags & 65536 != 0 {
        widget_icon_key(d, &widgets)
    } else {
        None
    };
    let ds = val(b"DS");
    let rv = val(b"RV");
    let rich_metadata = if eager_rich_defaults || !ds.is_empty() || !rv.is_empty() {
        rich_text::metadata(&ds, &rv, &text_font, text_size, alignment)
            .with_context(|| format!("Rich-text metadata in {name}"))?
    } else {
        Value::Null
    };
    out.insert(
        name.clone(),
        Field {
            name: name.clone(),
            id,
            value,
            default_value: Value::String(val(b"DV")),
            kind,
            user_name: val(b"TU"),
            submit_name: val(b"TM"),
            flags,
            alignment,
            display,
            text_size,
            rich_metadata,
            text_font,
            text_color,
            fill_color,
            stroke_color,
            line_width,
            border_style,
            widgets,
            actions,
            items,
            export_values,
            caption: widgets_caption(d, obj),
            icon_key,
        },
    );
    Ok(())
}
fn widget_mk_color(d: &Document, wd: &Dictionary, key: &[u8]) -> Option<Value> {
    let mk = wd
        .get(b"MK")
        .ok()
        .and_then(|v| resolved(d, v).ok())
        .and_then(|v| v.as_dict().ok())?;
    let arr = mk
        .get(key)
        .ok()
        .and_then(|v| resolved(d, v).ok())
        .and_then(|v| v.as_array().ok())?;
    let nums: Vec<f64> = arr
        .iter()
        .filter_map(|v| v.as_float().ok().map(f64::from))
        .collect();
    if nums.len() != arr.len() {
        return None;
    }
    Some(match nums.as_slice() {
        [] => json!(["T"]),
        [g] => json!(["G", g]),
        [r, g, b] => json!(["RGB", r, g, b]),
        [c, m, y, k] => json!(["CMYK", c, m, y, k]),
        _ => return None,
    })
}
fn pdf_mk_color(value: &Value) -> Option<Vec<Object>> {
    let arr = value.as_array()?;
    let space = arr.first()?.as_str()?;
    let expected = match space {
        "T" => 0,
        "G" => 1,
        "RGB" => 3,
        "CMYK" => 4,
        _ => return None,
    };
    if arr.len() != expected + 1 {
        return None;
    }
    let mut out = Vec::with_capacity(expected);
    for v in &arr[1..] {
        let n = v.as_f64()?;
        if !n.is_finite() {
            return None;
        }
        out.push(Object::Real(n.clamp(0.0, 1.0) as f32));
    }
    Some(out)
}
fn widget_border(d: &Document, wd: &Dictionary) -> (f64, String) {
    let bs = wd
        .get(b"BS")
        .ok()
        .and_then(|v| resolved(d, v).ok())
        .and_then(|v| v.as_dict().ok());
    let width = bs
        .and_then(|b| b.get(b"W").ok())
        .and_then(|v| v.as_float().ok())
        .map(f64::from)
        .unwrap_or(1.0);
    let style = bs
        .and_then(|b| b.get(b"S").ok())
        .and_then(|v| v.as_name().ok())
        .map(|s| match s {
            b"D" => "dashed",
            b"B" => "beveled",
            b"I" => "inset",
            b"U" => "underline",
            _ => "solid",
        })
        .unwrap_or("solid")
        .to_owned();
    (width, style)
}
fn hash_pdf_object(
    doc: &Document,
    obj: &Object,
    hasher: &mut sha2::Sha256,
    seen: &mut std::collections::BTreeSet<ObjectId>,
    depth: usize,
) {
    use sha2::Digest;
    if depth > 32 {
        hasher.update(b"DEPTH");
        return;
    }
    match obj {
        Object::Reference(id) => {
            if !seen.insert(*id) {
                hasher.update(b"CYCLE");
                return;
            }
            if let Ok(target) = doc.get_object(*id) {
                hash_pdf_object(doc, target, hasher, seen, depth + 1);
            } else {
                hasher.update(b"MISSING");
            }
            seen.remove(id);
        }
        Object::Null => hasher.update(b"N"),
        Object::Boolean(b) => hasher.update([b'B', u8::from(*b)]),
        Object::Integer(i) => {
            hasher.update(b"I");
            hasher.update(i.to_le_bytes());
        }
        Object::Real(r) => {
            hasher.update(b"R");
            hasher.update(r.to_bits().to_le_bytes());
        }
        Object::Name(n) => {
            hasher.update(b"M");
            hasher.update((n.len() as u64).to_le_bytes());
            hasher.update(n);
        }
        Object::String(s, _) => {
            hasher.update(b"S");
            hasher.update((s.len() as u64).to_le_bytes());
            hasher.update(s);
        }
        Object::Array(items) => {
            hasher.update(b"A");
            hasher.update((items.len() as u64).to_le_bytes());
            for item in items {
                hash_pdf_object(doc, item, hasher, seen, depth + 1);
            }
        }
        Object::Dictionary(dict) => {
            hasher.update(b"D");
            let mut entries: Vec<_> = dict
                .iter()
                .filter(|(k, _)| k.as_slice() != b"Parent" && k.as_slice() != b"Length")
                .collect();
            entries.sort_by_key(|(a, _)| *a);
            hasher.update((entries.len() as u64).to_le_bytes());
            for (k, v) in entries {
                hasher.update((k.len() as u64).to_le_bytes());
                hasher.update(k);
                hash_pdf_object(doc, v, hasher, seen, depth + 1);
            }
        }
        Object::Stream(stream) => {
            hasher.update(b"X");
            let (decompressed, bytes) = match stream.decompressed_content() {
                Ok(raw) => (true, raw),
                Err(_) => (false, stream.content.clone()),
            };
            let mut entries: Vec<_> = stream
                .dict
                .iter()
                .filter(|(k, _)| {
                    let k = k.as_slice();
                    if k == b"Parent" || k == b"Length" {
                        return false;
                    }
                    if decompressed && (k == b"Filter" || k == b"DecodeParms") {
                        return false;
                    }
                    true
                })
                .collect();
            entries.sort_by_key(|(a, _)| *a);
            hasher.update((entries.len() as u64).to_le_bytes());
            for (k, v) in entries {
                hasher.update((k.len() as u64).to_le_bytes());
                hasher.update(k);
                hash_pdf_object(doc, v, hasher, seen, depth + 1);
            }
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        }
    }
}
fn widget_icon_key(d: &Document, widgets: &[Widget]) -> Option<String> {
    use sha2::{Digest, Sha256};
    let wd = widgets.first().and_then(|w| d.get_dictionary(w.id).ok())?;
    let icon = wd
        .get(b"MK")
        .ok()
        .and_then(|v| resolved(d, v).ok())
        .and_then(|v| v.as_dict().ok())
        .and_then(|mk| mk.get(b"I").ok())
        .or_else(|| {
            wd.get(b"AP")
                .ok()
                .and_then(|v| resolved(d, v).ok())
                .and_then(|v| v.as_dict().ok())
                .and_then(|ap| ap.get(b"N").ok())
        })?;
    let _ = resolved(d, icon).ok()?.as_stream().ok()?;
    let mut hasher = Sha256::new();
    let mut seen = std::collections::BTreeSet::new();
    hash_pdf_object(d, icon, &mut hasher, &mut seen, 0);
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Some(digest)
}
fn widgets_caption(d: &Document, field: &Dictionary) -> String {
    let nodes = field
        .get(b"Kids")
        .ok()
        .and_then(|v| v.as_array().ok())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    std::iter::once(field)
        .chain(
            nodes
                .iter()
                .filter_map(|v| resolved(d, v).ok().and_then(|v| v.as_dict().ok())),
        )
        .find_map(|node| {
            node.get(b"MK")
                .ok()
                .and_then(|v| resolved(d, v).ok())
                .and_then(|v| v.as_dict().ok())
                .and_then(|mk| mk.get(b"CA").ok())
                .map(|v| text(d, v))
        })
        .unwrap_or_default()
}
fn bookmarks(
    d: &Document,
    first: Option<&Object>,
    depth: usize,
    page_index: &HashMap<ObjectId, usize>,
) -> Result<Vec<Value>> {
    if depth > 64 {
        bail!("bookmark depth limit")
    }
    let mut result = Vec::new();
    let mut node = first;
    let mut seen = std::collections::BTreeSet::new();
    while let Some(r) = node {
        if let Ok(id) = r.as_reference() {
            if !seen.insert(id) {
                bail!("cyclic bookmarks")
            }
        }
        let dict = resolved(d, r)?.as_dict()?;
        let destination = dict.get(b"Dest").ok().or_else(|| {
            dict.get(b"A")
                .ok()
                .and_then(|a| resolved(d, a).ok())
                .and_then(|a| a.as_dict().ok())
                .and_then(|a| a.get(b"D").ok())
        });
        let destination_page = destination
            .and_then(|a| resolved(d, a).ok())
            .and_then(|a| a.as_array().ok())
            .and_then(|a| a.first())
            .and_then(|p| p.as_reference().ok())
            .and_then(|id| page_index.get(&id).copied());
        let mut bookmark = json!({"id":r.as_reference().ok(),"name":dict.get(b"Title").map(|v|text(d,v)).unwrap_or_default(),"code":dict.get(b"A").map(|v|action(d,v)).unwrap_or_default(),"style":dict.get(b"F").and_then(Object::as_i64).unwrap_or(0)&3,"open":dict.get(b"Count").and_then(Object::as_i64).unwrap_or(0)>0,"children":bookmarks(d,dict.get(b"First").ok(),depth+1,page_index)?});
        if let Some(page) = destination_page {
            bookmark["destinationPage"] = json!(page);
            bookmark["destinationApproximate"] = json!(true);
        } else if destination.is_some() {
            bookmark["unsupportedAction"] = json!("named/unresolved destination");
        } else if let Some(kind) = dict
            .get(b"A")
            .ok()
            .and_then(|a| resolved(d, a).ok())
            .and_then(|a| a.as_dict().ok())
            .and_then(|a| a.get(b"S").ok())
            .map(|a| text(d, a))
        {
            if kind != "JavaScript" {
                bookmark["unsupportedAction"] = json!(kind);
            }
        }
        if let Ok(color) = dict.get(b"C").and_then(Object::as_array) {
            bookmark["color"] = json!([
                "RGB",
                color.first().and_then(|v| v.as_float().ok()).unwrap_or(0.),
                color.get(1).and_then(|v| v.as_float().ok()).unwrap_or(0.),
                color.get(2).and_then(|v| v.as_float().ok()).unwrap_or(0.)
            ]);
        }
        result.push(bookmark);
        node = dict.get(b"Next").ok();
    }
    Ok(result)
}
struct CachedUnicodeFont {
    bbox: [f32; 4],
    ascent: f32,
    descent: f32,
    cap_height: f32,
    widths: Vec<Object>,
    raw_file: Stream,
    compressed_file: Stream,
    raw_gidmap: Stream,
    compressed_gidmap: Stream,
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).into()
}

// Each spec retains both compressed and raw font files and glyph maps.
const MAX_UNICODE_FONT_SPECS: usize = 16;

fn get_or_build_unicode_font_spec(bytes: &[u8]) -> Result<Arc<CachedUnicodeFont>> {
    static CACHE: LazyLock<Mutex<HashMap<[u8; 32], Arc<CachedUnicodeFont>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let key = sha256_bytes(bytes);
    if let Some(cached) = CACHE.lock().unwrap().get(&key) {
        return Ok(Arc::clone(cached));
    }
    let face = ttf_parser::Face::parse(bytes, 0)?;
    let units = face.units_per_em() as f32;
    let scale = |n: i16| n as f32 * 1000. / units;
    let bbox = face.global_bounding_box();
    let mut gids = vec![0u8; 65536 * 2];
    // Encode CID widths in ISO 32000-1 §9.7.4.3 contiguous range form `start [w0 w1 ...]`
    // instead of one 1-element array per glyph.
    let mut widths = Vec::<Object>::new();
    let mut run_start: Option<u32> = None;
    let mut run_widths: Vec<Object> = Vec::new();
    let flush_run = |widths: &mut Vec<Object>, start: &mut Option<u32>, run: &mut Vec<Object>| {
        if let Some(c0) = start.take() {
            widths.push((c0 as i64).into());
            widths.push(Object::Array(std::mem::take(run)));
        }
    };
    let mut prev_code = 0u32;
    for code in 0..65536u32 {
        if let Some(ch) = char::from_u32(code) {
            if let Some(gid) = face.glyph_index(ch) {
                gids[code as usize * 2..code as usize * 2 + 2]
                    .copy_from_slice(&gid.0.to_be_bytes());
                let w = ((face.glyph_hor_advance(gid).unwrap_or(0) as f32 * 1000. / units) as i64)
                    .into();
                if run_start.is_some() && code == prev_code + 1 {
                    run_widths.push(w);
                } else {
                    flush_run(&mut widths, &mut run_start, &mut run_widths);
                    run_start = Some(code);
                    run_widths.push(w);
                }
                prev_code = code;
            }
        }
    }
    flush_run(&mut widths, &mut run_start, &mut run_widths);

    let raw_file = Stream::new(
        dictionary! {"Length1" => bytes.len() as i64},
        bytes.to_vec(),
    );
    let mut compressed_file = raw_file.clone();
    compressed_file.compress()?;
    let raw_gidmap = Stream::new(dictionary! {}, gids);
    let mut compressed_gidmap = raw_gidmap.clone();
    compressed_gidmap.compress()?;

    let spec = Arc::new(CachedUnicodeFont {
        bbox: [
            scale(bbox.x_min),
            scale(bbox.y_min),
            scale(bbox.x_max),
            scale(bbox.y_max),
        ],
        ascent: scale(face.ascender()),
        descent: scale(face.descender()),
        cap_height: scale(face.capital_height().unwrap_or(face.ascender())),
        widths,
        raw_file,
        compressed_file,
        raw_gidmap,
        compressed_gidmap,
    });
    let mut cache = CACHE.lock().unwrap();
    if cache.len() >= MAX_UNICODE_FONT_SPECS {
        cache.clear();
    }
    cache.insert(key, Arc::clone(&spec));
    Ok(spec)
}

fn collect_existing_unicode_fonts(doc: &Document) -> HashMap<(String, [u8; 32]), ObjectId> {
    let mut map = HashMap::new();
    for (&id, obj) in &doc.objects {
        let Ok(dict) = obj.as_dict() else {
            continue;
        };
        if dict.get(b"Type").and_then(Object::as_name).ok() != Some(b"Font")
            || dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Type0")
            || dict.get(b"Encoding").and_then(Object::as_name).ok() != Some(b"Identity-H")
        {
            continue;
        }
        let Ok(base_font) = dict.get(b"BaseFont").and_then(Object::as_name) else {
            continue;
        };
        if !base_font.starts_with(b"MPMB") {
            continue;
        }
        let Ok(descendants) = dict.get(b"DescendantFonts").and_then(Object::as_array) else {
            continue;
        };
        let Some(cid_id) = descendants.first().and_then(|o| o.as_reference().ok()) else {
            continue;
        };
        let Ok(cid) = doc.get_dictionary(cid_id) else {
            continue;
        };
        let Ok(desc_id) = cid.get(b"FontDescriptor").and_then(Object::as_reference) else {
            continue;
        };
        let Ok(desc) = doc.get_dictionary(desc_id) else {
            continue;
        };
        let Ok(file_id) = desc.get(b"FontFile2").and_then(Object::as_reference) else {
            continue;
        };
        let Ok(Object::Stream(stream)) = doc.get_object(file_id) else {
            continue;
        };
        let raw = stream
            .decompressed_content()
            .unwrap_or_else(|_| stream.content.clone());
        let name = String::from_utf8_lossy(base_font).into_owned();
        map.entry((name, sha256_bytes(&raw))).or_insert(id);
    }
    map
}

fn ensure_unicode_font<D: PdfStore>(
    doc: &mut D,
    existing_fonts: &HashMap<(String, [u8; 32]), ObjectId>,
    bytes: Arc<Vec<u8>>,
    name: &str,
    compress_streams: bool,
) -> Result<(ObjectId, Arc<Vec<u8>>)> {
    let hash = sha256_bytes(&bytes);
    if let Some(&existing) = existing_fonts.get(&(name.to_owned(), hash)) {
        return Ok((existing, bytes));
    }
    unicode_font(doc, bytes, name, compress_streams)
}

fn unicode_font<D: PdfStore>(
    doc: &mut D,
    bytes: Arc<Vec<u8>>,
    name: &str,
    compress_streams: bool,
) -> Result<(ObjectId, Arc<Vec<u8>>)> {
    let spec = get_or_build_unicode_font_spec(&bytes)?;
    let file = doc.add_object(if compress_streams {
        spec.compressed_file.clone()
    } else {
        spec.raw_file.clone()
    });
    let descriptor = doc.add_object(dictionary! {
        "Type"=>"FontDescriptor",
        "FontName"=>name,
        "Flags"=>32,
        "FontBBox"=>vec![spec.bbox[0].into(),spec.bbox[1].into(),spec.bbox[2].into(),spec.bbox[3].into()],
        "ItalicAngle"=>0,
        "Ascent"=>spec.ascent,
        "Descent"=>spec.descent,
        "CapHeight"=>spec.cap_height,
        "StemV"=>80,
        "FontFile2"=>file
    });
    let gidmap = doc.add_object(if compress_streams {
        spec.compressed_gidmap.clone()
    } else {
        spec.raw_gidmap.clone()
    });
    let cid = doc.add_object(dictionary! {
        "Type"=>"Font",
        "Subtype"=>"CIDFontType2",
        "BaseFont"=>name,
        "CIDSystemInfo"=>dictionary!{"Registry"=>Object::string_literal("Adobe"),"Ordering"=>Object::string_literal("Identity"),"Supplement"=>0},
        "FontDescriptor"=>descriptor,
        "DW"=>1000,
        "W"=>spec.widths.clone(),
        "CIDToGIDMap"=>gidmap
    });
    let cmap = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def /CMapName /MPMBIdentity def /CMapType 2 def 1 begincodespacerange <0000> <FFFF> endcodespacerange 1 beginbfrange <0000> <FFFF> <0000> endbfrange endcmap CMapName currentdict /CMap defineresource pop end end";
    let unicode = doc.add_object(Stream::new(dictionary! {}, cmap.to_vec()));
    Ok((
        doc.add_object(dictionary! {
            "Type"=>"Font",
            "Subtype"=>"Type0",
            "BaseFont"=>name,
            "Encoding"=>"Identity-H",
            "DescendantFonts"=>vec![cid.into()],
            "ToUnicode"=>unicode
        }),
        bytes,
    ))
}
// Reuse embedded TrueType faces and their actual metrics when the field's
// requested font covers its text. Paid font bytes stay inside disposable PDFs.
#[derive(Clone)]
struct EmbeddedFont {
    bytes: Arc<Vec<u8>>,
    metrics: appearance::RichFontMetrics,
    font_name: String,
}

impl Pdf {
    pub fn open(path: &Path) -> Result<Self> {
        eprintln!("PDF: loading {}", path.display());
        let raw: Arc<[u8]> = std::fs::read(path)
            .with_context(|| format!("read PDF {}", path.display()))?
            .into();
        let doc = Document::load_mem_with_options(
            &raw,
            lopdf::LoadOptions {
                strict: true,
                ..Default::default()
            },
        )
        .context("read PDF")?;
        Self::from_document(path.to_owned(), doc, true, Some(raw))
    }

    pub fn open_bytes(path: PathBuf, bytes: &[u8]) -> Result<Self> {
        eprintln!("PDF: loading {} ({} bytes)", path.display(), bytes.len());
        let raw: Arc<[u8]> = Arc::from(bytes);
        let doc = Document::load_mem_with_options(
            &raw,
            lopdf::LoadOptions {
                strict: true,
                ..Default::default()
            },
        )
        .context("read PDF")?;
        Self::from_document(path, doc, false, Some(raw))
    }

    pub fn templates(&self) -> Result<&BTreeMap<String, Template>> {
        if let Some(t) = self.caches.templates.get() {
            return Ok(t);
        }
        let built = structure::templates(&self.doc, &self.fields)?;
        let _ = self.caches.templates.set(built);
        Ok(self.caches.templates.get().unwrap())
    }

    pub fn icon_key(&self, field_name: &str) -> Option<String> {
        let field = self.fields.get(field_name)?;
        if field.icon_key.is_some() {
            return field.icon_key.clone();
        }
        if field.kind != "Btn" || field.flags & 65536 == 0 {
            return None;
        }
        let wid = field.widgets.first()?.id;
        {
            let guard = self.caches.icon_keys.lock().unwrap();
            if let Some(cached) = guard.get(&wid) {
                return cached.clone();
            }
        }
        let computed = widget_icon_key(&self.doc, &field.widgets);
        self.caches
            .icon_keys
            .lock()
            .unwrap()
            .insert(wid, computed.clone());
        computed
    }

    fn cached_embedded_font_index(&self) -> Result<&embedded_fonts::EmbeddedFontIndex> {
        if let Some(index) = self.caches.embedded_font_index.get() {
            return Ok(index);
        }
        let built = embedded_fonts::EmbeddedFontIndex::build(&self.doc)?;
        let _ = self.caches.embedded_font_index.set(built);
        Ok(self.caches.embedded_font_index.get().unwrap())
    }

    fn resolve_embedded_font(&self, name: &str) -> Result<Option<EmbeddedFont>> {
        let index = self.cached_embedded_font_index()?;
        let mut state = self.caches.embedded_font_state.lock().unwrap();
        let (scanned_all, cache) = &mut *state;
        index.resolve(&self.doc, name, scanned_all, cache)
    }

    fn load_all_dr_embedded_fonts(&self, out: &mut BTreeMap<String, EmbeddedFont>) -> Result<()> {
        let index = self.cached_embedded_font_index()?;
        let mut state = self.caches.embedded_font_state.lock().unwrap();
        let (_, cache) = &mut *state;
        index.load_all_dr(&self.doc, cache, out)
    }

    fn cached_existing_unicode_fonts(&self) -> &HashMap<(String, [u8; 32]), ObjectId> {
        self.caches
            .existing_unicode_fonts
            .get_or_init(|| collect_existing_unicode_fonts(&self.doc))
    }

    fn cached_last_startxref(&self) -> Option<usize> {
        *self.caches.last_startxref.get_or_init(|| {
            if self.doc.is_encrypted()
                || self.doc.was_encrypted()
                || self.doc.trailer.has(b"XRefStm")
            {
                return None;
            }
            let raw = self.caches.raw_bytes.as_deref()?;
            fast_write::find_last_startxref(raw, self.doc.reference_table.cross_reference_type)
        })
    }

    fn cached_incremental_revision_count(&self) -> usize {
        *self.caches.incremental_revisions.get_or_init(|| {
            let Some(raw) = self.caches.raw_bytes.as_deref() else {
                return 0;
            };
            let Some(startxref) = self.cached_last_startxref() else {
                return 0;
            };
            fast_write::count_incremental_revisions(raw, startxref, MAX_INCREMENTAL_REVISIONS)
        })
    }

    fn should_compact_save(&self, state: &Value) -> bool {
        if self.cached_incremental_revision_count() >= MAX_INCREMENTAL_REVISIONS {
            return true;
        }
        if state
            .get("__iconAssets")
            .and_then(Value::as_object)
            .is_some_and(|icons| !icons.is_empty())
        {
            return true;
        }
        state
            .get("__structure")
            .and_then(Value::as_array)
            .is_some_and(|ops| {
                ops.iter().any(|op| {
                    matches!(
                        op.get("op").and_then(Value::as_str),
                        Some("deletePages" | "removeField")
                    )
                })
            })
    }

    fn cached_raw_spans(&self) -> Option<&HashMap<ObjectId, (usize, usize)>> {
        if self.doc.is_encrypted() || self.doc.was_encrypted() {
            return None;
        }
        let raw = self.caches.raw_bytes.as_deref()?;
        Some(
            self.caches
                .raw_spans
                .get_or_init(|| fast_write::index_raw_object_spans(&self.doc, raw)),
        )
    }

    fn from_document(
        path: PathBuf,
        doc: Document,
        canonicalize_path: bool,
        raw_bytes: Option<Arc<[u8]>>,
    ) -> Result<Self> {
        let path = path.as_path();
        eprintln!("PDF: parsed {} objects", doc.objects.len());
        let pages = doc.get_pages();
        let mut page_map = HashMap::with_capacity(doc.objects.len() / 3);
        let mut page_index = HashMap::with_capacity(pages.len());
        for (pos, (n, id)) in pages.into_iter().enumerate() {
            page_index.entry(id).or_insert(pos);
            if let Ok(a) = doc
                .get_dictionary(id)?
                .get(b"Annots")
                .and_then(|v| doc.dereference(v).map(|(_, o)| o))
                .and_then(Object::as_array)
            {
                for w in a {
                    if let Ok(id) = w.as_reference() {
                        page_map.insert(id, n as i32 - 1);
                    }
                }
            }
        }
        let cat = doc.catalog()?;
        let form = resolved(&doc, cat.get(b"AcroForm")?)?.as_dict()?;
        let form_fields = form.get(b"Fields")?.as_array()?;

        let walk_fields = || -> Result<BTreeMap<String, Field>> {
            let mut fields = BTreeMap::new();
            if form_fields.len() >= 4 {
                let chunks: Result<Vec<BTreeMap<String, Field>>> = form_fields
                    .par_iter()
                    .map(|f| {
                        let mut local_fields = BTreeMap::new();
                        let mut inherited = Vec::with_capacity(8);
                        let mut action_cache = HashMap::new();
                        walk_inner(
                            &doc,
                            f,
                            "",
                            &mut inherited,
                            &page_map,
                            &mut action_cache,
                            false,
                            false,
                            &mut local_fields,
                        )?;
                        Ok(local_fields)
                    })
                    .collect();
                for chunk in chunks? {
                    fields.extend(chunk);
                }
            } else {
                let mut inherited = Vec::with_capacity(8);
                let mut action_cache = HashMap::new();
                for f in form_fields {
                    walk_inner(
                        &doc,
                        f,
                        "",
                        &mut inherited,
                        &page_map,
                        &mut action_cache,
                        false,
                        false,
                        &mut fields,
                    )?;
                }
            }
            Ok(fields)
        };

        type AuxMetadata = (
            Vec<(String, String)>,
            serde_json::Map<String, Value>,
            Value,
            Vec<String>,
        );
        let load_aux = || -> Result<AuxMetadata> {
            let mut scripts = Vec::new();
            if let Ok(js) = cat
                .get(b"Names")
                .and_then(|v| resolved(&doc, v).map_err(|_| lopdf::Error::DictKey("Names".into())))
                .and_then(Object::as_dict)
                .and_then(|v| v.get(b"JavaScript"))
            {
                names(&doc, js, &mut scripts)?;
            }
            let mut info = serde_json::Map::new();
            if let Ok(i) = doc
                .trailer
                .get(b"Info")
                .and_then(|v| doc.get_dictionary(v.as_reference()?))
            {
                for (k, v) in i {
                    let value = match resolved(&doc, v)? {
                        Object::Integer(value) => json!(value),
                        Object::Real(value) => json!(value),
                        Object::Boolean(value) => json!(value),
                        _ => json!(text(&doc, v)),
                    };
                    info.insert(String::from_utf8_lossy(k).into(), value);
                }
            }
            document_info::overlay(&doc, cat, &mut info)?;
            let bkm = cat
                .get(b"Outlines")
                .ok()
                .and_then(|v| resolved(&doc, v).ok())
                .and_then(|v| v.as_dict().ok());
            let bookmarks = json!({"name":"Root","children":bookmarks(&doc,bkm.and_then(|v|v.get(b"First").ok()),0,&page_index)?});
            let template_names = structure::template_names(&doc)?;
            Ok((scripts, info, bookmarks, template_names))
        };

        let (fields_res, aux_res) = if form_fields.len() >= 4 {
            rayon::join(walk_fields, load_aux)
        } else {
            (walk_fields(), load_aux())
        };
        let fields = fields_res?;
        let (scripts, info, bookmarks, template_names) = aux_res?;

        let id_names: HashMap<ObjectId, &str> = fields
            .values()
            .flat_map(|f| {
                std::iter::once((f.id, f.name.as_str()))
                    .chain(f.widgets.iter().map(|w| (w.id, f.name.as_str())))
            })
            .collect();
        let mut order = Vec::new();
        if let Ok(entries) = form.get(b"CO").and_then(Object::as_array) {
            for entry in entries {
                let id = entry
                    .as_reference()
                    .context("Non-reference calculation order entry")?;
                if let Some(&name) = id_names.get(&id) {
                    order.push(CalculationEntry::Field(name.to_owned()));
                } else {
                    let node = doc.get_dictionary(id)?;
                    if let Ok(code) = node
                        .get(b"AA")
                        .and_then(|value| {
                            resolved(&doc, value).map_err(|_| lopdf::Error::DictKey("AA".into()))
                        })
                        .and_then(Object::as_dict)
                        .and_then(|actions| actions.get(b"C"))
                    {
                        if !action(&doc, code).is_empty() {
                            bail!("Unsupported Calculate action on a non-leaf field")
                        }
                    }
                    order.push(CalculationEntry::Preserved { reference: id });
                }
            }
        }
        eprintln!(
            "PDF: {} fields, {} original scripts",
            fields.len(),
            scripts.len()
        );
        if let Ok(trace) = std::env::var("MPMB_TRACE_FIELDS") {
            for name in trace.split(',') {
                if let Some(f) = fields.get(name) {
                    eprintln!("PDF initial {name}: {} at {:?}", f.value, f.id);
                }
            }
        }
        Ok(Self {
            template_names,
            doc,
            fields,
            scripts,
            order,
            bookmarks,
            info: Value::Object(info),
            path: if canonicalize_path {
                path.canonicalize()?
            } else {
                path.to_owned()
            },
            caches: PdfCaches {
                raw_bytes,
                ..Default::default()
            },
        })
    }
    // Serialization is a projection of the JS state; this document is never edited independently.
    pub fn project(&self, state: &Value) -> Result<Vec<u8>> {
        self.project_with_compression(state, true)
    }

    // Disposable projection for in-memory rendering; skips the final stream compression pass
    // while leaving already-filtered streams intact. Persisted paths must keep using `project`.
    pub fn project_for_render(&self, state: &Value) -> Result<Vec<u8>> {
        self.project_with_compression(state, false)
    }

    fn build_projection_overlay<'a>(
        &'a self,
        state: &Value,
        compress_streams: bool,
    ) -> Result<fast_write::OverlayDoc<'a>> {
        let (mut doc, fields) = self.structure_projection_overlay(state)?;
        let structure_empty = state["__structure"].as_array().is_none_or(|a| a.is_empty());
        if let Some(order) = state["__order"].as_array() {
            let order_unchanged = structure_empty
                && order.len() == self.order.len()
                && order.iter().zip(&self.order).all(|(val, orig)| match orig {
                    CalculationEntry::Field(name) => val.as_str() == Some(name.as_str()),
                    CalculationEntry::Preserved { reference } => val
                        .get("reference")
                        .and_then(Value::as_array)
                        .is_some_and(|a| {
                            a.len() == 2
                                && a[0].as_u64() == Some(u64::from(reference.0))
                                && a[1].as_u64() == Some(u64::from(reference.1))
                        }),
                });
            if !order_unchanged {
                let mut ids = Vec::with_capacity(order.len());
                for entry in order {
                    let entry: CalculationEntry = serde_json::from_value(entry.clone())
                        .context("Invalid calculation order entry")?;
                    let id = match &entry {
                        CalculationEntry::Field(name) => {
                            fields
                                .get(name)
                                .with_context(|| format!("Missing calculation field {name}"))?
                                .id
                        }
                        CalculationEntry::Preserved { reference } => {
                            if !self.order.contains(&entry) {
                                bail!("Unrecognized preserved calculation reference")
                            }
                            doc.get_dictionary(*reference)
                                .context("Missing preserved calculation object")?;
                            *reference
                        }
                    };
                    ids.push(Object::Reference(id));
                }
                let root = doc.trailer().get(b"Root")?.as_reference()?;
                let form = doc.get_dictionary(root)?.get(b"AcroForm")?.as_reference()?;
                doc.get_dictionary_mut(form)?.set("CO", ids);
            }
        }
        let pre_button_overlay = if structure_empty {
            None
        } else {
            Some((doc.objects.clone(), doc.max_id))
        };
        let mut embedded: Option<BTreeMap<String, EmbeddedFont>> = None;
        let mut installed_fonts = installed_fonts::Resolver::default();
        let mut font_cache: BTreeMap<String, (ObjectId, Arc<Vec<u8>>)> = BTreeMap::new();
        let mut fallback_font: Option<(ObjectId, Arc<Vec<u8>>)> = None;
        // When `__dirtyFields` is provided and no structural ops ran, only visit
        // fields whose live state diverged from the base PDF.
        let dirty_subset: Option<Vec<&str>> = if structure_empty {
            state
                .get("__dirtyFields")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        } else {
            None
        };
        let field_iter: Box<dyn Iterator<Item = (&String, &Field)> + '_> = match &dirty_subset {
            Some(dirty) => Box::new(dirty.iter().filter_map(|&name| fields.get_key_value(name))),
            None => Box::new(fields.iter()),
        };
        for (name, f) in field_iter {
            let Some(s) = state.get(name) else {
                bail!("state lost field {name}")
            };
            if s.get("__unchanged").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let is_multiselect = f.kind == "Ch" && f.flags & 2097152 != 0;
            let value = s["value"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| {
                    s["value"].as_array().map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                })
                .unwrap_or_else(|| s["value"].to_string());
            let changed = if is_multiselect {
                s["value"] != f.value
            } else {
                let original = f.value.as_str().unwrap_or("");
                value != original
            };
            let rich_changed = f.kind == "Tx" && s["richValueChanged"] == true;
            let rich_enabled = s["richText"].as_bool().unwrap_or(f.flags & 33554432 != 0);
            let rich_mode_changed = rich_enabled != (f.flags & 33554432 != 0);
            let style_field =
                f.kind == "Tx" || f.kind == "Ch" || (f.kind == "Btn" && f.flags & 65536 != 0);
            let font_size = s["textSize"].as_f64().unwrap_or(f.text_size);
            let font_name = s["textFont"].as_str().unwrap_or(&f.text_font);
            let text_color = s.get("textColor").unwrap_or(&f.text_color);
            let fill_color = s.get("fillColor").unwrap_or(&f.fill_color);
            let stroke_color = s.get("strokeColor").unwrap_or(&f.stroke_color);
            let line_width = s["lineWidth"].as_f64().unwrap_or(f.line_width);
            let border_style = s["borderStyle"].as_str().unwrap_or(&f.border_style);
            let fill_changed = !field_style::same(fill_color, &f.fill_color);
            let stroke_changed = !field_style::same(stroke_color, &f.stroke_color);
            let border_changed =
                (line_width - f.line_width).abs() > 1e-6 || border_style != f.border_style;
            let alignment = match s["alignment"].as_str() {
                Some("center") => 1,
                Some("right") => 2,
                Some("left") => 0,
                _ => f.alignment,
            };
            let da_changed = style_field
                && (font_size != f.text_size
                    || font_name != f.text_font
                    || !field_style::same(text_color, &f.text_color));
            let alignment_changed = style_field && alignment != f.alignment;
            let style_changed = da_changed || alignment_changed;
            let da = if da_changed {
                if f.kind == "Btn" {
                    Some(
                        field_style::button_appearance(
                            &mut doc,
                            f.widgets.first().map(|w| w.id),
                            font_name,
                            font_size,
                            text_color,
                        )
                        .with_context(|| format!("Persist button appearance defaults in {name}"))?,
                    )
                } else {
                    Some(
                        field_style::appearance(&doc, font_name, font_size, text_color)
                            .with_context(|| format!("Persist appearance defaults in {name}"))?,
                    )
                }
            } else {
                None
            };
            let visual_box_changed = fill_changed || stroke_changed || border_changed;
            let ds_changed = if f.kind == "Tx" && rich_enabled {
                if let Some(orig_ds) = f.rich_metadata.get("defaultStyle") {
                    !field_style::same(&s["defaultStyle"], orig_ds)
                } else {
                    let default_meta =
                        rich_text::metadata("", "", &f.text_font, f.text_size, f.alignment)?;
                    !field_style::same(&s["defaultStyle"], &default_meta["defaultStyle"])
                }
            } else {
                false
            };
            let items_changed = f.kind == "Ch"
                && s["items"]
                    .as_array()
                    .is_some_and(|items| items.as_slice() != f.items.as_slice());
            let readonly_changed = s["readonly"]
                .as_bool()
                .is_some_and(|ro| ro != (f.flags & 1 != 0));
            let editable_changed = f.kind == "Ch"
                && s["editable"]
                    .as_bool()
                    .is_some_and(|ed| ed != (f.flags & 262144 != 0));
            let multiline_changed = f.kind == "Tx"
                && s["multiline"]
                    .as_bool()
                    .is_some_and(|ml| ml != (f.flags & 4096 != 0));
            let submit_changed = s["submitName"].as_str().is_some_and(|v| v != f.submit_name);
            let user_changed = s["userName"].as_str().is_some_and(|v| v != f.user_name);
            let has_modified_actions = s["actions"].as_object().is_some_and(|a| !a.is_empty());
            let need_field_dict_mut = ds_changed
                || changed
                || items_changed
                || (is_multiselect && s["currentValueIndices"].is_array())
                || readonly_changed
                || editable_changed
                || rich_mode_changed
                || multiline_changed
                || (f.kind == "Tx" && rich_enabled && rich_changed)
                || submit_changed
                || user_changed;
            if need_field_dict_mut {
                let dict = doc.get_dictionary_mut(f.id)?;
                if ds_changed {
                    let css = rich_text::style_css(&s["defaultStyle"])
                        .with_context(|| format!("Persist default style in {name}"))?;
                    dict.set("DS", pdf_string(&css));
                }
                if changed {
                    if f.kind == "Btn" {
                        if f.flags & (65536 | 32768) == 0 && value == "Off" {
                            // Reader clears a checkbox's canonical value while its
                            // widgets retain /AS /Off. Runtime still reads Off.
                            dict.remove(b"V");
                        } else {
                            dict.set("V", Object::Name(value.as_bytes().to_vec()));
                        }
                    } else if is_multiselect {
                        if let Some(arr) = s["value"].as_array() {
                            if arr.is_empty() {
                                dict.remove(b"V");
                            } else {
                                dict.set(
                                    "V",
                                    Object::Array(
                                        arr.iter()
                                            .map(|v| pdf_string(v.as_str().unwrap_or("")))
                                            .collect(),
                                    ),
                                );
                            }
                        } else {
                            dict.set("V", pdf_string(&value));
                        }
                    } else {
                        dict.set("V", pdf_string(&value));
                    }
                }
                if f.kind == "Ch" {
                    if items_changed {
                        if let Some(items) = s["items"].as_array() {
                            dict.set(
                                "Opt",
                                items
                                    .iter()
                                    .map(|v| {
                                        if let Some(pair) = v.as_array() {
                                            Object::Array(
                                                pair.iter()
                                                    .map(|x| pdf_string(x.as_str().unwrap_or("")))
                                                    .collect(),
                                            )
                                        } else {
                                            pdf_string(v.as_str().unwrap_or(""))
                                        }
                                    })
                                    .collect::<Vec<_>>(),
                            );
                            dict.remove(b"I");
                        }
                    }
                    if is_multiselect {
                        if let Some(indices) = s["currentValueIndices"].as_array() {
                            let ints: Vec<Object> = indices
                                .iter()
                                .filter_map(|v| v.as_i64().map(Object::Integer))
                                .collect();
                            if ints.is_empty() {
                                dict.remove(b"I");
                            } else {
                                dict.set("I", Object::Array(ints));
                            }
                        }
                    } else if changed {
                        dict.remove(b"I");
                    }
                }
                if readonly_changed {
                    if let Some(readonly) = s["readonly"].as_bool() {
                        dict.set("Ff", if readonly { f.flags | 1 } else { f.flags & !1 });
                    }
                }
                if editable_changed {
                    if let Some(editable) = s["editable"].as_bool() {
                        let flags = dict.get(b"Ff").and_then(Object::as_i64).unwrap_or(f.flags);
                        let next = if editable {
                            flags | 262144
                        } else {
                            flags & !262144
                        };
                        if next != flags {
                            dict.set("Ff", next);
                        }
                    }
                }
                if f.kind == "Tx" {
                    if rich_mode_changed || multiline_changed {
                        let mut flags = dict.get(b"Ff").and_then(Object::as_i64).unwrap_or(f.flags);
                        for (property, mask) in [("richText", 33554432), ("multiline", 4096)] {
                            if let Some(enabled) = s[property].as_bool() {
                                flags = if enabled { flags | mask } else { flags & !mask };
                            }
                        }
                        dict.set("Ff", flags);
                    }
                    if !rich_enabled && rich_mode_changed {
                        dict.remove(b"RV");
                    } else if rich_enabled && (rich_changed || changed || rich_mode_changed) {
                        let spans = s["rawRichValue"]
                            .as_array()
                            .context("Missing raw rich spans")?;
                        let xml = rich_text::serialize(spans, &s["defaultStyle"])
                            .with_context(|| format!("Serialize rich field {name}"))?;
                        dict.set("RV", pdf_string(&xml));
                    }
                }
                if submit_changed {
                    if let Some(v) = s["submitName"].as_str() {
                        dict.set("TM", pdf_string(v));
                    }
                }
                if user_changed {
                    if let Some(v) = s["userName"].as_str() {
                        dict.set("TU", pdf_string(v));
                    }
                }
            }
            if has_modified_actions {
                if let Some(actions) = s["actions"].as_object() {
                    for (key, code) in actions {
                        let code = code
                            .as_str()
                            .context("Field action must be JavaScript text")?;
                        if ["C", "V", "K", "F"].contains(&key.as_str()) {
                            update_action(&mut doc, f.id, key, code)?;
                        } else if ["U", "D", "Fo", "Bl"].contains(&key.as_str()) {
                            for w in &f.widgets {
                                update_action(&mut doc, w.id, key, code)?;
                            }
                        } else {
                            bail!("Unsupported persisted field action {key}")
                        }
                    }
                }
            }
            for (widget_index, w) in f.widgets.iter().enumerate() {
                let display = s["display"].as_i64().unwrap_or(f.display as i64);
                let flags = s["widgets"][widget_index]["flags"]
                    .as_i64()
                    .unwrap_or_else(|| {
                        let visibility = match display {
                            1 => 6,
                            2 => 0,
                            3 => 36,
                            _ => 4,
                        };
                        (w.flags & !(2 | 4 | 32)) | visibility
                    });
                if flags < 0 {
                    bail!("invalid widget flags for {name}")
                }
                let rect = s["widgets"][widget_index]["rect"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|v| v.as_f64().unwrap_or(0.))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_else(|| w.rect.clone());
                let rect_changed = rect != w.rect;
                let flags_changed = flags != w.flags;
                let widget_style_changed = widget_index == 0 && (da.is_some() || alignment_changed);
                if rect_changed || flags_changed || widget_style_changed {
                    let wd = doc.get_dictionary_mut(w.id)?;
                    if rect_changed {
                        wd.set(
                            "Rect",
                            rect.iter()
                                .map(|v| Object::Real(*v as f32))
                                .collect::<Vec<_>>(),
                        );
                    }
                    // Base style assignments target widget zero in Reader, including
                    // inactive template widgets. Other widgets retain their defaults.
                    if widget_index == 0 {
                        if let Some(da) = &da {
                            // DA is PDF content, not a Unicode PDF text string.
                            wd.set("DA", Object::string_literal(da.as_bytes().to_vec()));
                        }
                        if alignment_changed {
                            wd.set("Q", alignment);
                        }
                    }
                    if flags_changed {
                        wd.set("F", flags);
                    }
                }
                if fill_changed || stroke_changed {
                    let mut mk = doc
                        .get_dictionary(w.id)?
                        .get(b"MK")
                        .ok()
                        .and_then(|v| resolved_in(&doc, v).ok())
                        .and_then(|v| v.as_dict().ok())
                        .cloned()
                        .unwrap_or_default();
                    if fill_changed {
                        if let Some(arr) = pdf_mk_color(fill_color) {
                            mk.set("BG", arr);
                        }
                    }
                    if stroke_changed {
                        if let Some(arr) = pdf_mk_color(stroke_color) {
                            mk.set("BC", arr);
                        }
                    }
                    doc.get_dictionary_mut(w.id)?.set("MK", mk);
                }
                if border_changed {
                    let mut bs = doc
                        .get_dictionary(w.id)?
                        .get(b"BS")
                        .ok()
                        .and_then(|v| resolved_in(&doc, v).ok())
                        .and_then(|v| v.as_dict().ok())
                        .cloned()
                        .unwrap_or_default();
                    bs.set("W", Object::Real(line_width.max(0.0) as f32));
                    let code = match border_style {
                        "dashed" => "D",
                        "beveled" => "B",
                        "inset" => "I",
                        "underline" => "U",
                        _ => "S",
                    };
                    bs.set("S", Object::Name(code.as_bytes().to_vec()));
                    doc.get_dictionary_mut(w.id)?.set("BS", bs);
                }
                if f.kind == "Btn" && f.flags & 65536 != 0 {
                    let button_dirty = s["icon"]["field"].is_string()
                        || s["icon"]["asset"].is_string()
                        || s["caption"].is_string()
                        || visual_box_changed
                        || da_changed;
                    if button_dirty {
                        if fallback_font.is_none() {
                            let fallback_bytes = installed_fonts::fallback_bytes()?;
                            fallback_font = Some(ensure_unicode_font(
                                &mut doc,
                                self.cached_existing_unicode_fonts(),
                                fallback_bytes,
                                "MPMBDejaVuSans",
                                compress_streams,
                            )?);
                        }
                        let (font_id, font_bytes) = fallback_font
                            .as_ref()
                            .expect("fallback font initialized for dirty button");
                        let face = ttf_parser::Face::parse(font_bytes, 0)?;
                        if let Some((ref orig_objects, orig_max_id)) = pre_button_overlay {
                            let icon_source = fast_write::OverlayDoc {
                                base: &self.doc,
                                objects: orig_objects.clone(),
                                max_id: orig_max_id,
                            };
                            buttons::project(
                                &mut doc,
                                &icon_source,
                                &fields,
                                w,
                                &rect,
                                (s, &state["__iconAssets"], visual_box_changed || da_changed),
                                (&face, *font_id),
                            )?;
                        } else {
                            buttons::project(
                                &mut doc,
                                &self.doc,
                                &fields,
                                w,
                                &rect,
                                (s, &state["__iconAssets"], visual_box_changed || da_changed),
                                (&face, *font_id),
                            )?;
                        }
                    }
                    continue;
                }
                if !changed
                    && !rich_changed
                    && !rich_mode_changed
                    && !style_changed
                    && !visual_box_changed
                    && s["appearanceDirty"] != true
                {
                    continue;
                }
                if f.kind == "Btn" {
                    doc.get_dictionary_mut(w.id)?
                        .set("AS", Object::Name(value.as_bytes().to_vec()));
                    continue;
                }
                if f.kind != "Tx" && f.kind != "Ch" {
                    continue;
                }
                // noView fields still need fresh appearances for printing.
                if w.page < 0 || flags & 2 != 0 {
                    continue;
                }
                if rect.len() != 4 {
                    continue;
                }
                let embedded = embedded.get_or_insert_with(BTreeMap::new);
                let ensure_embedded = |pdf: &Self,
                                       map: &mut BTreeMap<String, EmbeddedFont>,
                                       name: &str|
                 -> Result<()> {
                    if !map.contains_key(name) {
                        if let Some(asset) = pdf.resolve_embedded_font(name)? {
                            map.insert(name.to_owned(), asset);
                        }
                    }
                    Ok(())
                };
                let width = (rect[2] - rect[0]).abs() as f32;
                let height = (rect[3] - rect[1]).abs() as f32;
                let rich_fonts = appearance::rich_font_candidates(s);
                for name in &rich_fonts {
                    ensure_embedded(self, embedded, name)?;
                }
                ensure_embedded(
                    self,
                    embedded,
                    s["textFont"].as_str().unwrap_or(&f.text_font),
                )?;
                if s["richRenderActive"] == true {
                    // Load all `/DR/Font` embedded faces first so embedded
                    // bold/italic faces under arbitrary aliases (e.g. `F2`)
                    // always take priority over installed or base fallback faces.
                    self.load_all_dr_embedded_fonts(embedded)?;
                    let mut requested_faces = vec![rich_fonts.clone()];
                    if let Some(name) = s["textFont"].as_str() {
                        requested_faces.push(vec![name.to_owned()]);
                    }
                    if let Some(spans) = s["richValue"].as_array() {
                        for span in spans {
                            let span_state = json!({"richRenderActive":true,"richValue":[span],"defaultStyle":s["defaultStyle"]});
                            requested_faces.push(appearance::rich_font_candidates(&span_state));
                        }
                    }
                    for candidates in requested_faces {
                        for candidate in &candidates {
                            ensure_embedded(self, embedded, candidate)?;
                        }
                        if candidates.iter().any(|name| embedded.contains_key(name)) {
                            continue;
                        }
                        for candidate in candidates {
                            installed_fonts.resolve(&candidate, embedded);
                            if embedded.contains_key(&candidate) {
                                break;
                            }
                        }
                    }
                    // CSS families are not necessarily PostScript names (Arial
                    // versus ArialMT). Validate family/style identity separately.
                    let resolve_family =
                        |alias: &str,
                         style: &Value,
                         resolver: &mut installed_fonts::Resolver,
                         fonts: &mut BTreeMap<String, EmbeddedFont>| {
                            if let Some(family) = style["fontFamily"]
                                .as_array()
                                .and_then(|names| names.first())
                                .and_then(Value::as_str)
                            {
                                resolver.resolve_family(
                                    alias,
                                    family,
                                    u16::try_from(style["fontWeight"].as_u64().unwrap_or(400))
                                        .unwrap_or(400),
                                    matches!(
                                        style["fontStyle"].as_str(),
                                        Some("italic" | "oblique")
                                    ),
                                    fonts,
                                );
                            }
                        };
                    if let Some(alias) = s["textFont"].as_str() {
                        resolve_family(alias, &s["defaultStyle"], &mut installed_fonts, embedded);
                    }
                    if let Some(spans) = s["richValue"].as_array() {
                        for span in spans {
                            let span_state = json!({"richRenderActive":true,"richValue":[span],"defaultStyle":s["defaultStyle"]});
                            let candidates = appearance::rich_font_candidates(&span_state);
                            if !candidates.iter().any(|name| embedded.contains_key(name)) {
                                if let Some(alias) = candidates.first() {
                                    resolve_family(alias, span, &mut installed_fonts, embedded);
                                }
                            }
                        }
                    }
                }
                let requested = rich_fonts
                    .iter()
                    .find(|name| embedded.contains_key(*name))
                    .map(String::as_str)
                    .unwrap_or_else(|| s["textFont"].as_str().unwrap_or(&f.text_font));
                let render_text = if let Some(spans) = s["richValue"]
                    .as_array()
                    .filter(|v| !v.is_empty() || s["richRenderActive"] == true)
                {
                    spans
                        .iter()
                        .filter_map(|v| v["text"].as_str())
                        .collect::<String>()
                } else {
                    appearance::display_text(f, s, &value)
                };
                let covers = |name: &str, text: &str| {
                    embedded.get(name).is_some_and(|font| {
                        ttf_parser::Face::parse(&font.bytes, 0).is_ok_and(|face| {
                            text.chars()
                                .all(|c| c.is_control() || face.glyph_index(c).is_some())
                        })
                    })
                };
                let base = covers(requested, &render_text).then(|| requested.to_owned());
                let mut selected = vec![base.clone()];
                let mut span_fonts = Vec::new();
                if let Some(spans) = s["richValue"]
                    .as_array()
                    .filter(|spans| !spans.is_empty() || s["richRenderActive"] == true)
                {
                    let mut span_candidates: Vec<(&str, Vec<String>)> =
                        Vec::with_capacity(spans.len());
                    for span in spans {
                        let text = span["text"].as_str().unwrap_or("");
                        let span_state = json!({"richRenderActive":true,"richValue":[span],"defaultStyle":s["defaultStyle"]});
                        let candidates = appearance::rich_font_candidates(&span_state);
                        for name in &candidates {
                            ensure_embedded(self, embedded, name)?;
                        }
                        span_candidates.push((text, candidates));
                    }
                    let covers = |name: &str, text: &str| {
                        embedded.get(name).is_some_and(|font| {
                            ttf_parser::Face::parse(&font.bytes, 0).is_ok_and(|face| {
                                text.chars()
                                    .all(|c| c.is_control() || face.glyph_index(c).is_some())
                            })
                        })
                    };
                    for (text, candidates) in span_candidates {
                        let chosen = candidates
                            .into_iter()
                            .find(|name| covers(name, text))
                            .or_else(|| base.as_ref().filter(|name| covers(name, text)).cloned());
                        let index = selected
                            .iter()
                            .position(|name| *name == chosen)
                            .unwrap_or_else(|| {
                                selected.push(chosen);
                                selected.len() - 1
                            });
                        span_fonts.push(index);
                    }
                }
                for key in selected.iter().flatten() {
                    if !font_cache.contains_key(key) {
                        let asset = &embedded[key];
                        let mapped = ensure_unicode_font(
                            &mut doc,
                            self.cached_existing_unicode_fonts(),
                            Arc::clone(&asset.bytes),
                            &format!("MPMB{}", asset.font_name),
                            compress_streams,
                        )?;
                        font_cache.insert(key.clone(), mapped);
                    }
                }
                if (base.is_none() || selected.iter().any(Option::is_none))
                    && fallback_font.is_none()
                {
                    let fallback_bytes = installed_fonts::fallback_bytes()?;
                    fallback_font = Some(ensure_unicode_font(
                        &mut doc,
                        self.cached_existing_unicode_fonts(),
                        fallback_bytes,
                        "MPMBDejaVuSans",
                        compress_streams,
                    )?);
                }
                let default_metrics = match field_style::widget_font(&doc, w.id)? {
                    Some(name) => {
                        ensure_embedded(self, embedded, &name)?;
                        embedded.get(&name).map(|font| font.metrics)
                    }
                    None => None,
                };
                let metrics = if let Some(key) = base.as_ref() {
                    embedded[key].metrics
                } else {
                    let (_, fallback_bytes) = fallback_font
                        .as_ref()
                        .expect("fallback font initialized when base is absent");
                    let fallback_face = ttf_parser::Face::parse(fallback_bytes, 0)?;
                    appearance::RichFontMetrics::from_face(&fallback_face, None)
                };
                let metrics = default_metrics
                    .map(|defaults| metrics.with_default_bounds(defaults))
                    .unwrap_or(metrics);
                let mut font_resources = Dictionary::new();
                let mut render_fonts = Vec::new();
                for (index, key) in selected.iter().enumerate() {
                    let resource = if index == 0 {
                        "Helv".to_owned()
                    } else {
                        format!("Rich{index}")
                    };
                    let id = if let Some(key) = key.as_ref() {
                        font_cache[key].0
                    } else {
                        fallback_font
                            .as_ref()
                            .expect("fallback font initialized for fallback run")
                            .0
                    };
                    // Each parsed face borrows its existing cache bytes; no field
                    // state is created by the appearance renderer.
                    let parsed = if let Some(key) = key {
                        ttf_parser::Face::parse(&font_cache[key].1, 0)?
                    } else {
                        ttf_parser::Face::parse(
                            &fallback_font
                                .as_ref()
                                .expect("fallback font initialized for fallback run")
                                .1,
                            0,
                        )?
                    };
                    font_resources.set(resource.as_bytes().to_vec(), id);
                    render_fonts.push(appearance::RenderFont {
                        face: parsed,
                        resource,
                    });
                }
                let layout = appearance::FontLayout {
                    fonts: render_fonts,
                    span_fonts,
                    metrics,
                };
                let inset = field_style::plain_text_inset(&doc, w.id)?;
                let content =
                    appearance::content_with_fonts(&layout, width, height, f, s, &value, inset)?;
                let ap = doc.add_object(Stream::new(
                    dictionary! {"Type"=>"XObject","Subtype"=>"Form","BBox"=>vec![0.into(),0.into(),width.into(),height.into()],"Resources"=>dictionary!{"Font"=>font_resources}},
                    content,
                ));
                doc.get_dictionary_mut(w.id)?
                    .set("AP", dictionary! {"N"=>ap});
            }
        }
        if state.get("__bookmarksUnchanged").and_then(Value::as_bool) != Some(true) {
            if let Some(bookmarks) = state.get("__bookmarks") {
                if bookmarks != &self.bookmarks {
                    bookmark_tree::project(&mut doc, bookmarks)?;
                }
            }
        }
        Ok(doc)
    }

    fn project_with_compression(&self, state: &Value, compress_streams: bool) -> Result<Vec<u8>> {
        let mut doc = self.build_projection_overlay(state, compress_streams)?;
        let allow_incremental = !compress_streams || !self.should_compact_save(state);
        if allow_incremental {
            if let (Some(raw), Some(orig_startxref)) = (
                self.caches.raw_bytes.as_deref(),
                self.cached_last_startxref(),
            ) {
                let header_patch = if compress_streams {
                    mpmb_header_patch_end(raw)
                } else {
                    Some(0)
                };
                if let Some(patch_end) = header_patch {
                    // Append a minimal ISO 32000-1 §7.5.6 incremental update without
                    // rewriting untouched base objects or unpacking object streams.
                    let mut out = fast_write::write_incremental_pdf(
                        &self.doc,
                        raw,
                        orig_startxref,
                        &mut doc,
                        compress_streams,
                    )?;
                    if patch_end >= 15 {
                        out[8..15].copy_from_slice(b"\n%\xCD\xD0\xCD\xC2\n");
                        out[15..patch_end].fill(b'\n');
                    }
                    return Ok(out);
                }
            }
        }
        let raw_bytes = self.caches.raw_bytes.as_deref();
        let raw_spans = self.cached_raw_spans();
        fast_write::write_projected_pdf(&self.doc, raw_bytes, raw_spans, &mut doc, compress_streams)
    }

    pub fn save_new(&self, state: &Value, path: &Path) -> Result<()> {
        // Refuse overwrites, including originals, aliases, and existing generated outputs.
        if path.exists() {
            bail!("save requires a new disposable path");
        }
        if !self.should_compact_save(state) {
            if let (Some(raw), Some(orig_startxref)) = (
                self.caches.raw_bytes.as_deref(),
                self.cached_last_startxref(),
            ) {
                if let Some(patch_end) = mpmb_header_patch_end(raw) {
                    let mut doc = self.build_projection_overlay(state, true)?;
                    let tail = fast_write::build_incremental_pdf_tail(
                        &self.doc,
                        raw.len(),
                        raw.ends_with(b"\n"),
                        orig_startxref,
                        &mut doc,
                        true,
                    )?;
                    return write_bytes_atomic_new(raw, path, |file, base| {
                        use std::io::Write;
                        if patch_end >= 15 {
                            file.write_all(&base[..8])?;
                            file.write_all(b"\n%\xCD\xD0\xCD\xC2\n")?;
                            for _ in 15..patch_end {
                                file.write_all(b"\n")?;
                            }
                            file.write_all(&base[patch_end..])?;
                        } else {
                            file.write_all(base)?;
                        }
                        if let Some(ref extra) = tail {
                            file.write_all(extra)?;
                        }
                        file.sync_all()?;
                        Ok(())
                    });
                }
            }
        }
        let bytes = self.project(state)?;
        write_bytes_atomic_new(&bytes, path, |file, data| {
            use std::io::Write;
            file.write_all(data)?;
            file.sync_all()?;
            Ok(())
        })
    }

    pub fn save_overwrite(&self, state: &Value, path: &Path) -> Result<()> {
        let bytes = self.project(state)?;
        write_bytes_atomic_overwrite(&bytes, path)
    }
}

fn write_bytes_atomic_overwrite(bytes: &[u8], path: &Path) -> Result<()> {
    let target = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = parent.join(format!(".mpmb-save-{pid}-{nanos}.tmp"));
    let existing_perms = std::fs::metadata(&target).ok().map(|m| m.permissions());
    if existing_perms.as_ref().is_some_and(|p| p.readonly()) {
        bail!(
            "{} is read-only; choose a different filename to save a copy.",
            target.display()
        );
    }
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        // Restrict staging file mode while overwriting an existing target so its
        // bytes are never transiently exposed before original permissions are restored.
        if existing_perms.is_some() {
            opts.mode(0o600);
        }
    }
    let mut file = opts
        .open(&tmp)
        .with_context(|| format!("failed to create staging file {}", tmp.display()))?;
    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    let perm_res = match existing_perms {
        Some(perms) => file.set_permissions(perms),
        None => Ok(()),
    };
    drop(file);
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(err).context("failed to write staged PDF");
    }
    if let Err(err) = perm_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(err)
            .with_context(|| format!("failed to preserve permissions for {}", target.display()));
    }
    if let Err(err) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err).with_context(|| format!("failed to replace {}", target.display()));
    }
    if let Ok(dir) = std::fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn write_bytes_atomic_new<F>(bytes: &[u8], path: &Path, writer: F) -> Result<()>
where
    F: FnOnce(&mut std::fs::File, &[u8]) -> std::io::Result<()>,
{
    if path.exists() {
        bail!("save requires a new disposable path");
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("output.pdf");
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = parent.join(format!(".{stem}.mpmb-tmp-{pid}-{nanos}"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .with_context(|| format!("failed to create staging file {}", tmp.display()))?;
    let write_res = writer(&mut file, bytes);
    drop(file);
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(err).context("failed to write staged PDF");
    }
    let publish_res = publish_new_file(&tmp, path);
    let _ = std::fs::remove_file(&tmp);
    publish_res?;
    if let Ok(dir) = std::fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Check whether `raw` can carry the MPMB MIME magic (`\n%\xCD\xD0\xCD\xC2\n` at
/// offset 8) without shifting any PDF byte offsets.
/// - Returns `Some(0)` when `raw` already matches the MPMB MIME magic.
/// - Returns `Some(end)` (`>= 15`) when `raw` has a `%PDF-x.y` header followed
///   by a comment line ending at `end` that can be rewritten in-place to the
///   7-byte MPMB marker plus `(end - 15)` newline bytes.
/// - Returns `None` when a full serialization is required to emit the marker.
fn mpmb_header_patch_end(raw: &[u8]) -> Option<usize> {
    if !raw.starts_with(b"%PDF-") || raw.len() < 15 {
        return None;
    }
    if raw.get(8..15) == Some(b"\n%\xCD\xD0\xCD\xC2\n") {
        return Some(0);
    }
    // Header line must be 8 bytes (`%PDF-1.7`) followed by `\n`, `\r`, or `\r\n`.
    let eol1 = match raw[8] {
        b'\n' => 9,
        b'\r' => {
            if raw.get(9) == Some(&b'\n') {
                10
            } else {
                9
            }
        }
        _ => return None,
    };
    if raw.get(eol1) != Some(&b'%') {
        return None;
    }
    // Scan to the end of the comment line (bounded to a short header line).
    let limit = raw.len().min(64);
    let mut i = eol1 + 1;
    while i < limit && raw[i] != b'\n' && raw[i] != b'\r' {
        i += 1;
    }
    if i >= limit {
        return None;
    }
    let eol2 = if raw[i] == b'\r' && raw.get(i + 1) == Some(&b'\n') {
        i + 2
    } else {
        i + 1
    };
    (eol2 >= 15).then_some(eol2)
}

fn is_hard_link_unsupported(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::AlreadyExists {
        return false;
    }
    if matches!(
        err.kind(),
        std::io::ErrorKind::Unsupported | std::io::ErrorKind::InvalidInput
    ) {
        return true;
    }
    // Common errno / Win32 codes on FAT32/exFAT/FUSE/portal mounts where hard_link is disallowed:
    // Unix: EPERM(1), EXDEV(18), EINVAL(22), ENOSYS(38), EOPNOTSUPP(95)
    // Windows: ERROR_INVALID_FUNCTION(1), ERROR_NOT_SUPPORTED(50)
    #[cfg(unix)]
    let fallback_codes = [1, 18, 22, 38, 95];
    #[cfg(windows)]
    let fallback_codes = [1, 50];
    #[cfg(not(any(unix, windows)))]
    let fallback_codes: [i32; 0] = [];
    err.raw_os_error()
        .is_some_and(|code| fallback_codes.contains(&code))
}

fn publish_new_file(tmp: &Path, path: &Path) -> Result<()> {
    match std::fs::hard_link(tmp, path) {
        Ok(()) => Ok(()),
        Err(err) if is_hard_link_unsupported(&err) => create_new_fallback_from_file(tmp, path),
        Err(err) => Err(err).context("save requires a new disposable path"),
    }
}

fn create_new_fallback_from_file(src_path: &Path, path: &Path) -> Result<()> {
    let mut src = std::fs::File::open(src_path).context("failed to read staged PDF")?;
    let mut dst = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .context("save requires a new disposable path")?;
    if let Err(err) = std::io::copy(&mut src, &mut dst).and_then(|_| dst.sync_all()) {
        drop(dst);
        let _ = std::fs::remove_file(path);
        return Err(err).context("failed to write new PDF");
    }
    Ok(())
}

fn update_action<D: PdfStore>(doc: &mut D, id: ObjectId, key: &str, code: &str) -> Result<()> {
    let mut aa = doc
        .get_dictionary(id)?
        .get(b"AA")
        .ok()
        .and_then(|v| resolved_in(doc, v).ok())
        .and_then(|v| v.as_dict().ok())
        .cloned()
        .unwrap_or_default();
    if code.is_empty() {
        aa.remove(key.as_bytes());
    } else {
        aa.set(key, dictionary! {"S"=>"JavaScript","JS"=>pdf_string(code)});
    }
    doc.get_dictionary_mut(id)?.set("AA", aa);
    Ok(())
}
#[cfg(test)]
mod projection_tests {
    use super::*;

    struct ProjectionFixture {
        pdf: Pdf,
        field_id: ObjectId,
        raw_content_id: ObjectId,
        raw_page_content: Vec<u8>,
        flate_id: ObjectId,
        flate_raw: Vec<u8>,
        flate_compressed: Vec<u8>,
        dct_id: ObjectId,
        dct_bytes: Vec<u8>,
        state: Value,
        long_value: String,
    }

    fn make_projection_fixture() -> ProjectionFixture {
        let mut doc = Document::new();
        let root = doc.new_object_id();
        let form = doc.new_object_id();
        let pages = doc.new_object_id();
        let page = doc.new_object_id();

        let raw_page_content = b"q 0 0 0 rg 10 100 100 20 re f Q\n".repeat(40);
        let raw_content_id = doc.add_object(Stream::new(dictionary! {}, raw_page_content.clone()));

        let flate_raw = b"q 0 1 0 rg 0 0 50 50 re f Q\n".repeat(40);
        let mut flate_stream = Stream::new(dictionary! {}, flate_raw.clone());
        flate_stream.compress().unwrap();
        assert_eq!(
            flate_stream
                .dict
                .get(b"Filter")
                .and_then(Object::as_name)
                .ok(),
            Some(b"FlateDecode".as_slice())
        );
        let flate_compressed = flate_stream.content.clone();
        let flate_id = doc.add_object(flate_stream);

        let dct_bytes = b"\xFF\xD8\xFF\xE0\x00\x10JFIF\xFF\xD9".repeat(32);
        let dct_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 1,
                "Height" => 1,
                "BitsPerComponent" => 8,
                "ColorSpace" => "DeviceRGB",
                "Filter" => "DCTDecode",
            },
            dct_bytes.clone(),
        ));

        let script = doc.add_object(Stream::new(
            dictionary! {},
            b"var ready = true;\n".repeat(32),
        ));
        let action = doc.add_object(dictionary! {"S"=>"JavaScript", "JS"=>script});
        let field_id = doc.add_object(dictionary! {
            "AA" => dictionary! {"F" => action},
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "Ff" => 0,
            "T" => Object::string_literal("Notes"),
            "V" => Object::string_literal(""),
            "Rect" => vec![10.into(), 10.into(), 400.into(), 30.into()],
            "P" => page,
        });

        doc.set_object(
            page,
            dictionary! {
                "Type" => "Page",
                "Parent" => pages,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Contents" => vec![Object::Reference(raw_content_id), Object::Reference(flate_id)],
                "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => dct_id } },
                "Annots" => vec![Object::Reference(field_id)],
            },
        );
        doc.set_object(
            pages,
            dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page)],
                "Count" => 1,
            },
        );
        doc.set_object(
            form,
            dictionary! { "Fields" => vec![Object::Reference(field_id)] },
        );
        doc.set_object(
            root,
            dictionary! {
                "Type" => "Catalog",
                "Pages" => pages,
                "AcroForm" => form,
                "Names" => dictionary! {"JavaScript"=>dictionary! {
                    "Names"=>vec![Object::string_literal("Startup"),action.into()]
                }},
            },
        );
        doc.trailer.set("Root", root);

        let mut raw = Vec::new();
        doc.save_to(&mut raw).unwrap();
        let pdf = Pdf::open_bytes(PathBuf::from("synthetic.pdf"), &raw).unwrap();

        let long_value = "Archmage Notes - ".repeat(40);
        let state = json!({
            "__structure": [],
            "__order": [],
            "Notes": {
                "value": &long_value,
                "formatted": &long_value,
                "readonly": false,
                "display": 0,
                "fillColor": ["RGB", 0.9, 0.95, 1.0],
                "strokeColor": ["RGB", 0.2, 0.2, 0.2],
                "lineWidth": 1.0,
                "borderStyle": "solid",
            }
        });

        ProjectionFixture {
            pdf,
            field_id,
            raw_content_id,
            raw_page_content,
            flate_id,
            flate_raw,
            flate_compressed,
            dct_id,
            dct_bytes,
            state,
            long_value,
        }
    }

    fn stream_filter_name(stream: &Stream) -> Option<&[u8]> {
        stream.dict.get(b"Filter").and_then(Object::as_name).ok()
    }

    fn widget_ap_stream(doc: &Document, field_id: ObjectId) -> &Stream {
        let ap_ref = doc
            .get_dictionary(field_id)
            .unwrap()
            .get(b"AP")
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"N")
            .unwrap();
        resolved(doc, ap_ref).unwrap().as_stream().unwrap()
    }

    fn strip_stream_encoding(dict: &Dictionary) -> BTreeMap<Vec<u8>, Object> {
        dict.iter()
            .filter(|(k, _)| k.as_slice() != b"Length" && k.as_slice() != b"Filter")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    #[test]
    fn project_for_render_skips_compression_and_matches_decoded_output() {
        let fx = make_projection_fixture();
        let compressed_bytes = fx.pdf.project(&fx.state).unwrap();
        let render_bytes = fx.pdf.project_for_render(&fx.state).unwrap();
        assert!(render_bytes.len() > compressed_bytes.len());

        let compressed_pdf =
            Pdf::open_bytes(PathBuf::from("compressed.pdf"), &compressed_bytes).unwrap();
        let render_pdf = Pdf::open_bytes(PathBuf::from("render.pdf"), &render_bytes).unwrap();

        assert_eq!(
            serde_json::to_value(&compressed_pdf.fields).unwrap(),
            serde_json::to_value(&render_pdf.fields).unwrap()
        );
        assert_eq!(render_pdf.fields["Notes"].value, json!(fx.long_value));

        assert!(!fx.pdf.scripts.is_empty());
        assert_eq!(render_pdf.scripts, fx.pdf.scripts);
        assert_eq!(compressed_pdf.scripts, fx.pdf.scripts);
        assert_eq!(
            render_pdf.fields["Notes"].actions["F"],
            fx.pdf.fields["Notes"].actions["F"]
        );

        let font = render_pdf
            .doc
            .objects
            .values()
            .filter_map(|obj| obj.as_dict().ok())
            .find_map(|dict| dict.get(b"FontFile2").ok())
            .unwrap();
        let stream = resolved(&render_pdf.doc, font)
            .unwrap()
            .as_stream()
            .unwrap();
        assert_eq!(stream_filter_name(stream), None);
        assert_eq!(
            stream
                .dict
                .get(b"Length1")
                .and_then(Object::as_i64)
                .unwrap(),
            stream.content.len() as i64
        );

        let compressed_ap = widget_ap_stream(&compressed_pdf.doc, fx.field_id);
        let render_ap = widget_ap_stream(&render_pdf.doc, fx.field_id);
        assert_eq!(
            stream_filter_name(compressed_ap),
            Some(b"FlateDecode".as_slice())
        );
        assert_eq!(stream_filter_name(render_ap), None);
        assert!(render_ap.content.len() > compressed_ap.content.len());
        assert_eq!(
            compressed_ap.decompressed_content().unwrap(),
            render_ap.content
        );
        assert_eq!(
            render_ap
                .dict
                .get(b"Length")
                .and_then(Object::as_i64)
                .unwrap(),
            render_ap.content.len() as i64
        );

        for (doc, compressed) in [(&compressed_pdf.doc, true), (&render_pdf.doc, false)] {
            let stream = |id| doc.get_object(id).unwrap().as_stream().unwrap();
            let raw = stream(fx.raw_content_id);
            assert_eq!(
                stream_filter_name(raw),
                compressed.then_some(b"FlateDecode".as_slice())
            );
            assert_eq!(raw.decompressed_content().unwrap(), fx.raw_page_content);

            let flate = stream(fx.flate_id);
            assert_eq!(stream_filter_name(flate), Some(b"FlateDecode".as_slice()));
            assert_eq!(flate.content, fx.flate_compressed);
            assert_eq!(flate.decompressed_content().unwrap(), fx.flate_raw);

            let dct = stream(fx.dct_id);
            assert_eq!(stream_filter_name(dct), Some(b"DCTDecode".as_slice()));
            assert_eq!(dct.content, fx.dct_bytes);
        }

        let is_xref_stream = |obj: &Object| {
            obj.as_stream()
                .ok()
                .and_then(|s| s.dict.get(b"Type").and_then(Object::as_name).ok())
                == Some(b"XRef")
        };
        let compressed_non_xref: BTreeMap<ObjectId, &Object> = compressed_pdf
            .doc
            .objects
            .iter()
            .filter(|(_, obj)| !is_xref_stream(obj))
            .map(|(id, obj)| (*id, obj))
            .collect();
        let render_non_xref: BTreeMap<ObjectId, &Object> = render_pdf
            .doc
            .objects
            .iter()
            .filter(|(_, obj)| !is_xref_stream(obj))
            .map(|(id, obj)| (*id, obj))
            .collect();
        assert_eq!(compressed_non_xref.len(), render_non_xref.len());
        for (id, compressed_obj) in compressed_non_xref {
            let render_obj = render_non_xref[&id];
            match (compressed_obj, render_obj) {
                (Object::Stream(cs), Object::Stream(rs)) => {
                    assert_eq!(
                        strip_stream_encoding(&cs.dict),
                        strip_stream_encoding(&rs.dict)
                    );
                    if stream_filter_name(rs) == Some(b"DCTDecode".as_slice()) {
                        assert_eq!(cs.dict, rs.dict);
                        assert_eq!(cs.content, rs.content);
                    } else {
                        assert_eq!(
                            cs.decompressed_content().unwrap(),
                            rs.decompressed_content().unwrap()
                        );
                    }
                }
                (co, ro) => assert_eq!(co, ro),
            }
        }
    }

    #[test]
    fn pdfium_renders_the_same_pixels_with_or_without_compression() {
        if !crate::render::resolve_pdfium_path().is_file()
            && std::env::var("MPMB_PDFIUM")
                .unwrap_or_default()
                .trim()
                .is_empty()
        {
            return;
        }
        let fx = make_projection_fixture();
        let saved = fx.pdf.project(&fx.state).unwrap();
        let preview = fx.pdf.project_for_render(&fx.state).unwrap();
        let render = |bytes: Vec<u8>| {
            let renderer = crate::render::Renderer::new().unwrap();
            let (w, h, pixels) = renderer.render(&bytes, 0, 612).unwrap();
            ((w, h, renderer.page_size.get()), pixels)
        };
        let worker = std::thread::spawn(move || render(saved));
        let (preview_size, rendered) = render(preview);
        let (saved_size, pixels) = worker.join().unwrap();
        assert_eq!(saved_size, preview_size);
        assert!(pixels.iter().any(|&v| v != 255));
        assert!(pixels == rendered, "PDFium rendered different pixels");
    }

    #[test]
    fn save_new_retains_stream_compression() {
        let fx = make_projection_fixture();
        let compressed_bytes = fx.pdf.project(&fx.state).unwrap();
        let render_bytes = fx.pdf.project_for_render(&fx.state).unwrap();

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("mpmb-save-compress-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let saved_path = dir.join("saved.pdf");

        fx.pdf.save_new(&fx.state, &saved_path).unwrap();
        let saved_bytes = std::fs::read(&saved_path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(saved_bytes, compressed_bytes);
        assert_eq!(&saved_bytes[8..15], b"\n%\xCD\xD0\xCD\xC2\n");
        assert!(saved_bytes.len() < render_bytes.len());

        let saved_doc = Document::load_mem(&saved_bytes).unwrap();
        assert_eq!(
            stream_filter_name(widget_ap_stream(&saved_doc, fx.field_id)),
            Some(b"FlateDecode".as_slice())
        );
        let raw_stream = saved_doc
            .get_object(fx.raw_content_id)
            .unwrap()
            .as_stream()
            .unwrap();
        assert_eq!(
            stream_filter_name(raw_stream),
            Some(b"FlateDecode".as_slice())
        );
    }
}

#[cfg(test)]
mod action_tests {
    use super::*;
    #[test]
    fn unset_checkbox_value_is_logical_off_without_changing_the_pdf() {
        let mut doc = Document::new();
        for (flags, stored, expected) in [
            (0, None, "Off"),
            (0, Some(""), "Off"),
            (0, Some("True"), "True"),
            (32768, None, "Off"),
            (65536, None, ""),
        ] {
            let mut field =
                dictionary! {"FT"=>"Btn","Ff"=>flags,"T"=>Object::string_literal("Check")};
            if let Some(value) = stored {
                field.set("V", Object::string_literal(value));
            }
            let id = doc.add_object(field.clone());
            let mut fields = BTreeMap::new();
            walk(
                &doc,
                &id.into(),
                "",
                &Dictionary::new(),
                &BTreeMap::new(),
                &mut fields,
            )
            .unwrap();
            assert_eq!(fields["Check"].value, json!(expected));
            assert_eq!(doc.get_dictionary(id).unwrap(), &field);
        }
    }
    #[test]
    fn changed_action_retains_unrelated_actions_and_does_not_modify_shared_source() {
        let mut doc = Document::new();
        let shared=doc.add_object(dictionary!{"C"=>dictionary!{"S"=>"JavaScript","JS"=>Object::string_literal("event.value=1")},"F"=>dictionary!{"S"=>"JavaScript","JS"=>Object::string_literal("event.value='formatted'")}});
        let field = doc.add_object(dictionary! {"AA"=>shared});
        update_action(&mut doc, field, "C", "event.value=2").unwrap();
        let aa = doc
            .get_dictionary(field)
            .unwrap()
            .get(b"AA")
            .unwrap()
            .as_dict()
            .unwrap();
        assert_eq!(action(&doc, aa.get(b"C").unwrap()), "event.value=2");
        assert!(aa.has(b"F"));
        assert_eq!(
            action(&doc, doc.get_dictionary(shared).unwrap().get(b"C").unwrap()),
            "event.value=1"
        );
        update_action(&mut doc, field, "C", "").unwrap();
        let aa = doc
            .get_dictionary(field)
            .unwrap()
            .get(b"AA")
            .unwrap()
            .as_dict()
            .unwrap();
        assert!(!aa.has(b"C"));
        assert!(aa.has(b"F"));
    }
    #[test]
    fn combobox_editable_flag_roundtrips_through_projection() {
        let mut doc = Document::new();
        let root = doc.new_object_id();
        let form = doc.new_object_id();
        let pages = doc.new_object_id();
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Resources" => dictionary! {}, "Annots" => Vec::<Object>::new()
        });
        let combo = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => "Ch", "Ff" => 131072,
            "T" => Object::string_literal("Faction"), "V" => Object::string_literal(""),
            "Rect" => vec![10.into(), 10.into(), 100.into(), 30.into()], "P" => page
        });
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", vec![Object::Reference(combo)]);
        doc.set_object(
            pages,
            dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(page)],"Count"=>1},
        );
        doc.set_object(form, dictionary! {"Fields"=>vec![Object::Reference(combo)]});
        doc.set_object(
            root,
            dictionary! {"Type"=>"Catalog","Pages"=>pages,"AcroForm"=>form},
        );
        doc.trailer.set("Root", root);
        let mut fields = BTreeMap::new();
        let page_map = BTreeMap::from([(combo, 0)]);
        walk(
            &doc,
            &combo.into(),
            "",
            &Dictionary::new(),
            &page_map,
            &mut fields,
        )
        .unwrap();
        let pdf = Pdf {
            doc,
            fields,
            scripts: Vec::new(),
            order: Vec::new(),
            info: json!({}),
            bookmarks: json!({"name":"Root","children":[]}),
            path: PathBuf::from("synthetic.pdf"),
            template_names: Vec::new(),
            caches: Default::default(),
        };
        let bytes = pdf
            .project(&json!({
                "__structure": [],
                "__order": [],
                "Faction": {"value": "", "readonly": false, "editable": true, "display": 0}
            }))
            .unwrap();
        let reloaded = Document::load_mem(&bytes).unwrap();
        let ff = reloaded
            .get_dictionary(combo)
            .unwrap()
            .get(b"Ff")
            .unwrap()
            .as_i64()
            .unwrap();
        assert_eq!(ff & (131072 | 262144 | 1), 131072 | 262144);
    }
    #[test]
    fn widget_colors_border_and_non_bmp_text_roundtrip_through_projection() {
        let mut doc = Document::new();
        let root = doc.new_object_id();
        let form = doc.new_object_id();
        let pages = doc.new_object_id();
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Resources" => dictionary! {}, "Annots" => Vec::<Object>::new()
        });
        let field = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => "Tx", "Ff" => 0,
            "T" => Object::string_literal("Styled"), "V" => Object::string_literal(""),
            "Rect" => vec![10.into(), 10.into(), 140.into(), 30.into()], "P" => page,
            "MK" => dictionary! {"BG" => vec![Object::Real(0.9), Object::Real(0.9), Object::Real(1.0)]},
            "BS" => dictionary! {"W" => Object::Real(1.0), "S" => "S"}
        });
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", vec![Object::Reference(field)]);
        doc.set_object(
            pages,
            dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(page)],"Count"=>1},
        );
        doc.set_object(form, dictionary! {"Fields"=>vec![Object::Reference(field)]});
        doc.set_object(
            root,
            dictionary! {"Type"=>"Catalog","Pages"=>pages,"AcroForm"=>form},
        );
        doc.trailer.set("Root", root);
        let mut fields = BTreeMap::new();
        let page_map = BTreeMap::from([(field, 0)]);
        walk(
            &doc,
            &field.into(),
            "",
            &Dictionary::new(),
            &page_map,
            &mut fields,
        )
        .unwrap();
        assert_eq!(fields["Styled"].fill_color[0], json!("RGB"));
        let pdf = Pdf {
            doc,
            fields,
            scripts: Vec::new(),
            order: Vec::new(),
            info: json!({}),
            bookmarks: json!({"name":"Root","children":[]}),
            path: PathBuf::from("synthetic.pdf"),
            template_names: Vec::new(),
            caches: Default::default(),
        };
        let bold_hi = "\u{1D407}\u{1D422} \u{1F525}";
        let bytes = pdf
            .project(&json!({
                "__structure": [],
                "__order": [],
                "Styled": {
                    "value": bold_hi,
                    "formatted": bold_hi,
                    "readonly": false,
                    "display": 0,
                    "fillColor": ["CMYK", 0.1, 0.2, 0.3, 0.4],
                    "strokeColor": ["RGB", 0.5, 0.0, 0.0],
                    "lineWidth": 2.0,
                    "borderStyle": "dashed"
                }
            }))
            .unwrap();
        let reloaded = Document::load_mem(&bytes).unwrap();
        let mut out_fields = BTreeMap::new();
        let out_pages = BTreeMap::from([(field, 0)]);
        walk(
            &reloaded,
            &field.into(),
            "",
            &Dictionary::new(),
            &out_pages,
            &mut out_fields,
        )
        .unwrap();
        assert_eq!(out_fields["Styled"].value, json!(bold_hi));
        assert_eq!(out_fields["Styled"].fill_color[0], json!("CMYK"));
        assert_eq!(out_fields["Styled"].stroke_color[0], json!("RGB"));
        assert_eq!(out_fields["Styled"].line_width, 2.0);
        assert_eq!(out_fields["Styled"].border_style, "dashed");
        assert!(reloaded.get_dictionary(field).unwrap().has(b"AP"));
        let ap_ref = reloaded
            .get_dictionary(field)
            .unwrap()
            .get(b"AP")
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"N")
            .unwrap();
        let ap_text = String::from_utf8(
            resolved(&reloaded, ap_ref)
                .unwrap()
                .as_stream()
                .unwrap()
                .decompressed_content()
                .unwrap_or_else(|_| {
                    resolved(&reloaded, ap_ref)
                        .unwrap()
                        .as_stream()
                        .unwrap()
                        .content
                        .clone()
                }),
        )
        .unwrap();
        assert!(ap_text.contains("0.1 0.2 0.3 0.4 k"));
        assert!(ap_text.contains("0.5 0 0 RG 2 w [3] 0 d"));
    }
    #[test]
    fn icon_keys_distinguish_embedded_images_and_button_style_handles_missing_fonts() {
        let mut doc = Document::with_version("1.7");
        let pages = doc.new_object_id();
        let img_red = doc.add_object(Stream::new(
            dictionary! {"Type"=>"XObject","Subtype"=>"Image","Width"=>1,"Height"=>1,"BitsPerComponent"=>8,"ColorSpace"=>"DeviceRGB"},
            vec![255, 0, 0],
        ));
        let img_blue = doc.add_object(Stream::new(
            dictionary! {"Type"=>"XObject","Subtype"=>"Image","Width"=>1,"Height"=>1,"BitsPerComponent"=>8,"ColorSpace"=>"DeviceRGB"},
            vec![0, 0, 255],
        ));
        let form_a = doc.add_object(Stream::new(
            dictionary! {"Type"=>"XObject","Subtype"=>"Form","BBox"=>vec![0.into(),0.into(),10.into(),10.into()],"Resources"=>dictionary!{"XObject"=>dictionary!{"Im"=>img_red}}},
            b"q 10 0 0 10 0 0 cm /Im Do Q".to_vec(),
        ));
        let form_b = doc.add_object(Stream::new(
            dictionary! {"Type"=>"XObject","Subtype"=>"Form","BBox"=>vec![0.into(),0.into(),10.into(),10.into()],"Resources"=>dictionary!{"XObject"=>dictionary!{"Im"=>img_blue}}},
            b"q 10 0 0 10 0 0 cm /Im Do Q".to_vec(),
        ));
        let form_a_copy = doc.add_object(Stream::new(
            dictionary! {"Type"=>"XObject","Subtype"=>"Form","BBox"=>vec![0.into(),0.into(),10.into(),10.into()],"Resources"=>dictionary!{"XObject"=>dictionary!{"Im"=>img_red}}},
            b"q 10 0 0 10 0 0 cm /Im Do Q".to_vec(),
        ));
        let btn_a = doc.add_object(dictionary! {
            "Type"=>"Annot","Subtype"=>"Widget","FT"=>"Btn","Ff"=>65536,
            "T"=>Object::string_literal("BtnA"),
            "Rect"=>vec![0.into(),0.into(),20.into(),20.into()],
            "MK"=>dictionary!{"I"=>form_a}
        });
        let btn_b = doc.add_object(dictionary! {
            "Type"=>"Annot","Subtype"=>"Widget","FT"=>"Btn","Ff"=>65536,
            "T"=>Object::string_literal("BtnB"),
            "Rect"=>vec![30.into(),0.into(),50.into(),20.into()],
            "MK"=>dictionary!{"I"=>form_b}
        });
        let btn_c = doc.add_object(dictionary! {
            "Type"=>"Annot","Subtype"=>"Widget","FT"=>"Btn","Ff"=>65536,
            "T"=>Object::string_literal("BtnC"),
            "Rect"=>vec![60.into(),0.into(),80.into(),20.into()],
            "MK"=>dictionary!{"I"=>form_a_copy}
        });
        let box_only = doc.add_object(dictionary! {
            "Type"=>"Annot","Subtype"=>"Widget","FT"=>"Tx",
            "T"=>Object::string_literal("BoxOnly"),
            "Rect"=>vec![0.into(),30.into(),100.into(),50.into()],
            "MK"=>dictionary!{"BG"=>vec![Object::Real(1.),Object::Real(1.),Object::Real(1.)]}
        });
        let page = doc.add_object(dictionary! {
            "Type"=>"Page","Parent"=>pages,
            "MediaBox"=>vec![0.into(),0.into(),200.into(),100.into()],
            "Annots"=>vec![btn_a.into(),btn_b.into(),btn_c.into(),box_only.into()]
        });
        doc.objects.insert(
            pages,
            Object::Dictionary(dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1}),
        );
        let acro = doc.add_object(dictionary! {
            "Fields"=>vec![btn_a.into(),btn_b.into(),btn_c.into(),box_only.into()]
        });
        let root = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages,"AcroForm"=>acro});
        doc.trailer.set("Root", root);
        let mut fields = BTreeMap::new();
        let page_map = BTreeMap::from([(btn_a, 0), (btn_b, 0), (btn_c, 0), (box_only, 0)]);
        for id in [btn_a, btn_b, btn_c, box_only] {
            walk(
                &doc,
                &id.into(),
                "",
                &Dictionary::new(),
                &page_map,
                &mut fields,
            )
            .unwrap();
        }
        assert_ne!(fields["BtnA"].icon_key, fields["BtnB"].icon_key);
        assert_eq!(fields["BtnA"].icon_key, fields["BtnC"].icon_key);
        let pdf = Pdf {
            doc,
            fields,
            scripts: Vec::new(),
            order: Vec::new(),
            info: json!({}),
            bookmarks: json!({"name":"Root","children":[]}),
            path: PathBuf::from("synthetic-icons.pdf"),
            template_names: Vec::new(),
            caches: Default::default(),
        };
        let bytes = pdf
            .project(&json!({
                "__structure": [],
                "__order": [],
                "BtnA": {"value":"","formatted":"","readonly":false,"display":0,"textColor":["RGB",0.1,0.2,0.3],"fillColor":["RGB",0.8,0.85,1.0]},
                "BtnB": {"value":"","formatted":"","readonly":false,"display":0},
                "BtnC": {"value":"","formatted":"","readonly":false,"display":0},
                "BoxOnly": {"value":"","formatted":"","readonly":false,"display":0,"fillColor":["RGB",0.8,0.85,1.0]}
            }))
            .unwrap();
        let reloaded = Document::load_mem(&bytes).unwrap();
        assert!(reloaded.get_dictionary(btn_a).unwrap().has(b"DA"));
        assert!(reloaded.get_dictionary(box_only).unwrap().has(b"AP"));
    }

    #[test]
    fn atomic_save_cleans_up_failed_writes_and_refuses_overwrites() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!(
            "mpmb-atomic-save-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("character.pdf");

        // Failed write must clean up staging file and leave target nonexistent so retry works.
        let err = write_bytes_atomic_new(b"%PDF-1.7\n", &target, |file, data| {
            file.write_all(&data[..4])?;
            Err(std::io::Error::other("simulated disk full"))
        });
        assert!(err.is_err());
        assert!(!target.exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

        // Retry on the exact same path succeeds cleanly and leaves zero temp files.
        write_bytes_atomic_new(b"%PDF-1.7\nfull", &target, |file, data| {
            file.write_all(data)?;
            file.sync_all()
        })
        .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"%PDF-1.7\nfull");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);

        // Existing target is never overwritten.
        let overwrite =
            write_bytes_atomic_new(b"clobber", &target, |file, data| file.write_all(data));
        assert!(overwrite.is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"%PDF-1.7\nfull");

        // In-place atomic overwrite replaces existing target cleanly with zero leftover temp files.
        write_bytes_atomic_overwrite(b"%PDF-1.7\nupdated", &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"%PDF-1.7\nupdated");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);

        // Long filenames near the 255-byte component limit still stage cleanly without ENAMETOOLONG.
        let long_target = dir.join(format!("{}.pdf", "a".repeat(230)));
        std::fs::write(&long_target, b"%PDF-1.7\norig").unwrap();
        write_bytes_atomic_overwrite(b"%PDF-1.7\nlong-updated", &long_target).unwrap();
        assert_eq!(
            std::fs::read(&long_target).unwrap(),
            b"%PDF-1.7\nlong-updated"
        );
        let _ = std::fs::remove_file(&long_target);

        // Read-only target is rejected up front without leaving staging files.
        let orig_perms = std::fs::metadata(&target).unwrap().permissions();
        let mut ro_perms = orig_perms.clone();
        ro_perms.set_readonly(true);
        std::fs::set_permissions(&target, ro_perms).unwrap();
        let ro_err = write_bytes_atomic_overwrite(b"%PDF-1.7\nclobber", &target);
        assert!(ro_err.is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"%PDF-1.7\nupdated");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::set_permissions(&target, orig_perms);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_text_strings_decode_pdfdocencoding_and_bom_encodings() {
        let mut doc = Document::new();
        let page = doc.add_object(
            dictionary! {"Type"=>"Page","MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()]},
        );
        let pages =
            doc.add_object(dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1});
        doc.get_dictionary_mut(page).unwrap().set("Parent", pages);
        let field = doc.add_object(dictionary! {
            "FT"=>"Tx",
            // Field name containing PDFDocEncoding bullet (0x80) and em-dash (0x84).
            "T"=>Object::String(b"Note \x80 \x84 1".to_vec(), StringFormat::Literal),
            // Value containing bullet (0x80), dagger (0x81), euro (0xA0), breve (0x18).
            "V"=>Object::String(b"\x80\x81\xA0\x18".to_vec(), StringFormat::Literal),
            "Subtype"=>"Widget",
            "Rect"=>vec![10.into(),700.into(),200.into(),720.into()],
            "P"=>page,
            "F"=>4
        });
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", vec![field.into()]);
        let form = doc.add_object(dictionary! {"Fields"=>vec![field.into()]});
        let info = doc.add_object(dictionary! {
            "Title"=>Object::String(b"Hero \x84 \xA0".to_vec(), StringFormat::Literal),
            "Author"=>Object::String(b"\xEF\xBB\xBF\xE2\x80\xA2 UTF8".to_vec(), StringFormat::Literal)
        });
        let root = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages,"AcroForm"=>form});
        doc.trailer.set("Root", root);
        doc.trailer.set("Info", info);

        let dir = std::env::temp_dir().join(format!("mpmb-pdfdoc-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pdfdoc.pdf");
        doc.save(&path).unwrap();

        let opened = Pdf::open(&path).unwrap();
        let expected_name = "Note \u{2022} \u{2014} 1";
        let loaded = opened
            .fields
            .get(expected_name)
            .expect("decoded PDFDocEncoding field name");
        assert_eq!(loaded.value, json!("\u{2022}\u{2020}\u{20AC}\u{02D8}"));
        assert_eq!(opened.info["Title"], json!("Hero \u{2014} \u{20AC}"));
        assert_eq!(opened.info["Author"], json!("\u{2022} UTF8"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeated_cold_noop_and_edited_saves_keep_bounded_size_and_objects() {
        let mut doc = Document::new();
        let page = doc.add_object(
            dictionary! {"Type"=>"Page","MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()]},
        );
        let pages =
            doc.add_object(dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1});
        doc.get_dictionary_mut(page).unwrap().set("Parent", pages);
        let field = doc.add_object(dictionary! {
            "FT"=>"Tx","T"=>Object::string_literal("Note"),"V"=>Object::string_literal("Hello"),
            "Subtype"=>"Widget","Rect"=>vec![10.into(),700.into(),200.into(),720.into()],"P"=>page,"F"=>4
        });
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", vec![field.into()]);
        let form = doc.add_object(dictionary! {"Fields"=>vec![field.into()]});
        let root = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages,"AcroForm"=>form});
        doc.trailer.set("Root", root);

        let dir = std::env::temp_dir().join(format!("mpmb-noop-size-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut current = dir.join("cycle-0.pdf");
        doc.save(&current).unwrap();
        let initial_len = std::fs::metadata(&current).unwrap().len();

        // Four fresh cold no-op saves must not embed any fallback font or bloat the file.
        for i in 1..=4 {
            let pdf = Pdf::open(&current).unwrap();
            let next = dir.join(format!("cycle-{i}.pdf"));
            pdf.save_new(
                &json!({
                    "__structure": [],
                    "__order": [],
                    "Note": {"value":"Hello","formatted":"Hello","readonly":false,"display":0}
                }),
                &next,
            )
            .unwrap();
            let size = std::fs::metadata(&next).unwrap().len();
            assert!(
                size < initial_len + 4096,
                "no-op cycle {i} unexpectedly grew from {initial_len} to {size} bytes"
            );
            current = next;
        }

        // Four fresh cold edited saves embed the fallback font once and reuse it afterward.
        let mut edited_sizes = Vec::new();
        let mut edited_objects = Vec::new();
        for i in 1..=4 {
            let pdf = Pdf::open(&current).unwrap();
            let next = dir.join(format!("edited-{i}.pdf"));
            let val = format!("Edited {i}");
            pdf.save_new(
                &json!({
                    "__structure": [],
                    "__order": [],
                    "Note": {"value":val,"formatted":val,"readonly":false,"display":0}
                }),
                &next,
            )
            .unwrap();
            edited_sizes.push(std::fs::metadata(&next).unwrap().len());
            edited_objects.push(Document::load(&next).unwrap().objects.len());
            current = next;
        }
        // Cycles 2..4 reuse the already-embedded Type0 font rather than adding ~450 KB each time.
        assert!(
            edited_sizes[3] < edited_sizes[0] + 4096,
            "repeated edited saves grew unexpectedly: {edited_sizes:?}"
        );
        assert!(
            edited_objects[3] <= edited_objects[0] + 6,
            "repeated edited saves leaked objects: {edited_objects:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multiselect_choice_preserves_pdf_array_values_and_indices() {
        let mut doc = Document::new();
        let page = doc.add_object(
            dictionary! {"Type"=>"Page","MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()]},
        );
        let pages =
            doc.add_object(dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1});
        doc.get_dictionary_mut(page).unwrap().set("Parent", pages);
        let list = doc.add_object(dictionary! {
            "FT"=>"Ch",
            "Ff"=>2097152, // MultiSelect listbox
            "T"=>Object::string_literal("Tags"),
            "Opt"=>vec![
                Object::Array(vec![Object::string_literal("a"), Object::string_literal("Alpha")]),
                Object::string_literal("2"),
                Object::string_literal("c")
            ],
            "V"=>vec![Object::string_literal("a"), Object::string_literal("c")],
            "I"=>vec![0.into(), 2.into()],
            "Subtype"=>"Widget",
            "Rect"=>vec![10.into(),650.into(),150.into(),720.into()],
            "P"=>page,
            "F"=>4
        });
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", vec![list.into()]);
        let form = doc.add_object(dictionary! {"Fields"=>vec![list.into()]});
        let root = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages,"AcroForm"=>form});
        doc.trailer.set("Root", root);

        let dir = std::env::temp_dir().join(format!("mpmb-multiselect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("input.pdf");
        let saved = dir.join("saved.pdf");
        doc.save(&input).unwrap();

        let pdf = std::sync::Arc::new(Pdf::open(&input).unwrap());
        assert_eq!(pdf.fields["Tags"].value, json!(["a", "c"]));

        let rt = crate::runtime::Runtime::new(&pdf, vec![], vec![], false, None, None).unwrap();
        assert_eq!(
            rt.eval("getField('Tags').value").unwrap(),
            json!(["a", "c"])
        );
        assert_eq!(
            rt.eval("getField('Tags').currentValueIndices").unwrap(),
            json!([0, 2])
        );
        // Editing a selection in place must still reach the delta snapshot.
        rt.eval("var tags=getField('Tags'), v=tags.value; v.pop(); tags.value=v; v.push('c');")
            .unwrap();
        assert_eq!(rt.snapshot().unwrap()["Tags"]["value"], json!(["a"]));
        rt.eval("var opts=tags.items.slice(); opts[0][1]='Edited'; tags.setItems(opts); opts[0][1]='Later';")
            .unwrap();
        rt.eval("tags.currentValueIndices = [0, 1]").unwrap();
        // An unchanged Calculate event exposes a string but must retain the PDF array.
        rt.eval("getField('Tags').setAction('Calculate', '/* unchanged */'); calculateNow()")
            .unwrap();
        assert_eq!(
            rt.eval("getField('Tags').value").unwrap(),
            json!(["a", "2"])
        );

        // Numeric exports must still serialize as PDF strings.
        rt.eval("tags.value = ['a', 2]").unwrap();
        pdf.save_new(&rt.snapshot().unwrap(), &saved).unwrap();

        // Independently verify saved PDF object types: /V is Array of strings, /I is Array of ints.
        let raw_saved = Document::load(&saved).unwrap();
        let saved_dict = raw_saved.get_dictionary(list).unwrap();
        let v_arr = saved_dict
            .get(b"V")
            .unwrap()
            .as_array()
            .expect("/V must be a PDF array");
        let decoded_v: Vec<String> = v_arr.iter().map(|o| text(&raw_saved, o)).collect();
        assert_eq!(decoded_v, vec!["a", "2"]);
        let i_arr = saved_dict
            .get(b"I")
            .unwrap()
            .as_array()
            .expect("/I must be a PDF array");
        let decoded_i: Vec<i64> = i_arr.iter().map(|o| o.as_i64().unwrap()).collect();
        assert_eq!(decoded_i, vec![0, 1]);

        // Reopen into fresh runtime and confirm round-trip fidelity.
        let reopened = std::sync::Arc::new(Pdf::open(&saved).unwrap());
        assert_eq!(reopened.fields["Tags"].value, json!(["a", "2"]));
        assert_eq!(reopened.fields["Tags"].items[0], json!(["a", "Edited"]));
        let rt2 =
            crate::runtime::Runtime::new(&reopened, vec![], vec![], false, None, None).unwrap();
        assert_eq!(
            rt2.eval("getField('Tags').currentValueIndices").unwrap(),
            json!([0, 1])
        );
        // An unchanged option list must leave the reopened field clean.
        assert_eq!(
            rt2.eval("var tags=getField('Tags'), opts=tags.items, rev=__host.revision; tags.setItems(opts); __host.revision===rev").unwrap(),
            json!(true)
        );
        // A label edit alone must dirty a freshly reopened field.
        rt2.eval("opts[0][1]='Only'; tags.setItems(opts)").unwrap();
        assert_eq!(rt2.snapshot().unwrap()["Tags"]["items"][0][1], "Only");
        rt2.eval("tags.value=[]; tags.value=''").unwrap();
        assert_eq!(rt2.snapshot().unwrap()["Tags"]["value"], json!([]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_widget_field_dispatches_per_widget_actions_independently() {
        let mut doc = Document::new();
        let page = doc.add_object(
            dictionary! {"Type"=>"Page","MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()]},
        );
        let pages =
            doc.add_object(dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1});
        doc.get_dictionary_mut(page).unwrap().set("Parent", pages);

        let js_act = |code: &str| {
            Object::Dictionary(dictionary! {
                "S"=>"JavaScript",
                "JS"=>Object::string_literal(code)
            })
        };
        let parent_id = doc.add_object(dictionary! {
            "FT"=>"Btn",
            "Ff"=>65536,
            "T"=>Object::string_literal("MultiBtn")
        });
        let w0 = doc.add_object(dictionary! {
            "Subtype"=>"Widget","Parent"=>parent_id,"P"=>page,"F"=>4,
            "Rect"=>vec![10.into(),700.into(),50.into(),720.into()],
            "A"=>js_act("log.push('w0:U')"),
            "AA"=>dictionary! {
                "Fo"=>js_act("log.push('w0:Fo')"),
                "Bl"=>js_act("log.push('w0:Bl')")
            }
        });
        let w1 = doc.add_object(dictionary! {
            "Subtype"=>"Widget","Parent"=>parent_id,"P"=>page,"F"=>4,
            "Rect"=>vec![60.into(),700.into(),100.into(),720.into()],
            "AA"=>dictionary! {
                "U"=>js_act("log.push('w1:U')"),
                "Fo"=>js_act("log.push('w1:Fo')"),
                "Bl"=>js_act("log.push('w1:Bl')")
            }
        });
        // Widget 2 has NO actions of its own; it must NOT run widget 0's handlers.
        let w2 = doc.add_object(dictionary! {
            "Subtype"=>"Widget","Parent"=>parent_id,"P"=>page,"F"=>4,
            "Rect"=>vec![110.into(),700.into(),150.into(),720.into()]
        });
        doc.get_dictionary_mut(parent_id)
            .unwrap()
            .set("Kids", vec![w0.into(), w1.into(), w2.into()]);

        // Also test a field with a field-level /AA /U fallback overridden only on widget 1.
        let fallback_parent = doc.add_object(dictionary! {
            "FT"=>"Btn",
            "Ff"=>65536,
            "T"=>Object::string_literal("FallbackBtn"),
            "AA"=>dictionary! {"U"=>js_act("log.push('field:U')")}
        });
        let f0 = doc.add_object(dictionary! {
            "Subtype"=>"Widget","Parent"=>fallback_parent,"P"=>page,"F"=>4,
            "Rect"=>vec![10.into(),650.into(),50.into(),670.into()]
        });
        let f1 = doc.add_object(dictionary! {
            "Subtype"=>"Widget","Parent"=>fallback_parent,"P"=>page,"F"=>4,
            "Rect"=>vec![60.into(),650.into(),100.into(),670.into()],
            "AA"=>dictionary! {"U"=>js_act("log.push('f1:U')")}
        });
        doc.get_dictionary_mut(fallback_parent)
            .unwrap()
            .set("Kids", vec![f0.into(), f1.into()]);

        doc.get_dictionary_mut(page).unwrap().set(
            "Annots",
            vec![w0.into(), w1.into(), w2.into(), f0.into(), f1.into()],
        );
        let form =
            doc.add_object(dictionary! {"Fields"=>vec![parent_id.into(), fallback_parent.into()]});
        let root = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages,"AcroForm"=>form});
        doc.trailer.set("Root", root);

        let dir = std::env::temp_dir().join(format!("mpmb-widget-actions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("widgets.pdf");
        doc.save(&path).unwrap();

        let pdf = std::sync::Arc::new(Pdf::open(&path).unwrap());
        let rt = crate::runtime::Runtime::new(&pdf, vec![], vec![], false, None, None).unwrap();
        rt.eval("var log=[];").unwrap();
        rt.eval("__host.activate('MultiBtn', 1, {});").unwrap();
        rt.eval("__host.activate('MultiBtn', 0, {});").unwrap();
        rt.eval("__host.activate('MultiBtn', 2, {});").unwrap();
        rt.eval("__host.focusField(null);").unwrap();
        rt.eval("__host.activate('FallbackBtn', 0, {});").unwrap();
        rt.eval("__host.activate('FallbackBtn', 1, {});").unwrap();
        assert_eq!(
            rt.eval("log").unwrap(),
            json!(["w1:Fo", "w1:U", "w1:Bl", "w0:Fo", "w0:U", "w0:Bl", "field:U", "f1:U"])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn create_new_fallback_writes_new_file_and_refuses_overwrites() {
        let dir = std::env::temp_dir().join(format!("mpmb-create-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let staged = dir.join("staged.pdf");
        let target = dir.join("out.pdf");
        let edited = b"%PDF-1.7\n%\xCD\xD0\xCD\xC2\n% edited payload\n";
        std::fs::write(&staged, edited).unwrap();

        create_new_fallback_from_file(&staged, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), edited);
        // Must never overwrite an existing file.
        let overwrite_staged = dir.join("staged2.pdf");
        std::fs::write(&overwrite_staged, b"overwrite").unwrap();
        assert!(create_new_fallback_from_file(&overwrite_staged, &target).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), edited);
        assert!(!is_hard_link_unsupported(&std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "exists"
        )));
        assert!(is_hard_link_unsupported(&std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "unsupported"
        )));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn incremental_saves_compact_at_revision_cap_and_on_deletions() {
        for (label, xref_type) in [
            ("table", lopdf::xref::XrefType::CrossReferenceTable),
            ("stream", lopdf::xref::XrefType::CrossReferenceStream),
        ] {
            let mut doc = Document::with_version("1.7");
            doc.binary_mark = vec![0xCD, 0xD0, 0xCD, 0xC2];
            doc.reference_table.cross_reference_type = xref_type;
            let pages = doc.new_object_id();
            let page = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages,
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
            });
            doc.objects.insert(
                pages,
                Object::Dictionary(dictionary! {
                    "Type" => "Pages",
                    "Kids" => vec![page.into()],
                    "Count" => 1,
                }),
            );
            let field_a = doc.add_object(dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "FT" => "Tx",
                "T" => Object::string_literal("Name"),
                "V" => Object::string_literal("v0"),
                "DA" => Object::string_literal("/Helv 10 Tf 0 g"),
                "P" => page,
                "F" => 4,
                "Rect" => vec![10.into(), 10.into(), 150.into(), 30.into()],
            });
            let field_b = doc.add_object(dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "FT" => "Tx",
                "T" => Object::string_literal("Extra"),
                "V" => Object::string_literal("keep-secret-sentinel"),
                "DA" => Object::string_literal("/Helv 10 Tf 0 g"),
                "P" => page,
                "F" => 4,
                "Rect" => vec![10.into(), 40.into(), 150.into(), 60.into()],
            });
            let icon_btn = doc.add_object(dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "FT" => "Btn",
                "Ff" => 65536,
                "T" => Object::string_literal("Portrait"),
                "P" => page,
                "F" => 4,
                "Rect" => vec![160.into(), 10.into(), 195.into(), 60.into()],
            });
            doc.get_dictionary_mut(page).unwrap().set(
                "Annots",
                vec![field_a.into(), field_b.into(), icon_btn.into()],
            );
            let form = doc.add_object(dictionary! {
                "Fields" => vec![field_a.into(), field_b.into(), icon_btn.into()],
            });
            let root = doc.add_object(dictionary! {
                "Type" => "Catalog",
                "Pages" => pages,
                "AcroForm" => form,
            });
            doc.trailer.set("Root", root);

            let dir =
                std::env::temp_dir().join(format!("mpmb-compact-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let mut current_path = dir.join("rev0.pdf");
            doc.save(&current_path).unwrap();

            let cycle = MAX_INCREMENTAL_REVISIONS + 1;
            let mut peak_incremental_len = 0usize;
            let mut first_compacted_objs = 0usize;
            for rev in 1..=(cycle * 2 + 1) {
                let pdf = Pdf::open(&current_path).unwrap();
                let val = format!("value-{rev}");
                let state = json!({
                    "Name": { "value": val, "formatted": val, "appearanceDirty": true },
                    "__dirtyFields": ["Name"],
                    "__bookmarksUnchanged": true,
                });
                // Render projection must always stay incremental, even at the cap.
                if rev == cycle {
                    assert_eq!(
                        pdf.cached_incremental_revision_count(),
                        MAX_INCREMENTAL_REVISIONS,
                        "{label}: expected revision cap before compaction"
                    );
                    let render_bytes = pdf.project_for_render(&state).unwrap();
                    let render_doc = Document::load_mem(&render_bytes).unwrap();
                    let render_sx = fast_write::find_last_startxref(
                        &render_bytes,
                        render_doc.reference_table.cross_reference_type,
                    )
                    .unwrap();
                    assert_eq!(
                        fast_write::count_incremental_revisions(
                            &render_bytes,
                            render_sx,
                            MAX_INCREMENTAL_REVISIONS + 2
                        ),
                        MAX_INCREMENTAL_REVISIONS + 1,
                        "{label}: project_for_render must remain incremental"
                    );
                }

                let next_path = dir.join(format!("rev{rev}.pdf"));
                pdf.save_new(&state, &next_path).unwrap();
                let saved_bytes = std::fs::read(&next_path).unwrap();
                assert_eq!(&saved_bytes[..5], b"%PDF-");
                assert_eq!(&saved_bytes[8..15], b"\n%\xCD\xD0\xCD\xC2\n");
                let reloaded = Pdf::open(&next_path).unwrap();
                assert_eq!(reloaded.fields["Name"].value, json!(val));

                let expected_revs = rev % cycle;
                assert_eq!(
                    reloaded.cached_incremental_revision_count(),
                    expected_revs,
                    "{label}: revision {rev} unexpected incremental count"
                );
                if expected_revs == 0 {
                    assert!(
                        saved_bytes.len() < peak_incremental_len,
                        "{label}: compacted PDF ({}) should be smaller than {}-revision chain ({})",
                        saved_bytes.len(),
                        MAX_INCREMENTAL_REVISIONS,
                        peak_incremental_len
                    );
                    if rev == cycle {
                        first_compacted_objs = reloaded.doc.objects.len();
                    } else {
                        // Reachability GC must drop superseded appearance streams so
                        // object count does not grow across compaction cycles.
                        assert_eq!(
                            reloaded.doc.objects.len(),
                            first_compacted_objs,
                            "{label}: object count grew across compaction cycles"
                        );
                    }
                    peak_incremental_len = 0;
                } else {
                    peak_incremental_len = peak_incremental_len.max(saved_bytes.len());
                }
                current_path = next_path;
            }

            // Structural deletion (`removeField`) compacts immediately and drops unreachable objects.
            let pdf = Pdf::open(&current_path).unwrap();
            assert_eq!(pdf.cached_incremental_revision_count(), 1);
            let removed_path = dir.join("removed.pdf");
            let remove_state = json!({
                "Name": { "value": "after-remove", "formatted": "after-remove", "appearanceDirty": true },
                "Portrait": { "__unchanged": true },
                "__structure": [{ "op": "removeField", "name": "Extra" }],
                "__bookmarksUnchanged": true,
            });
            pdf.save_new(&remove_state, &removed_path).unwrap();
            let removed_bytes = std::fs::read(&removed_path).unwrap();
            assert!(
                !removed_bytes
                    .windows(b"keep-secret-sentinel".len())
                    .any(|w| w == b"keep-secret-sentinel"),
                "{label}: removed field payload must be pruned on compaction"
            );
            let after_remove = Pdf::open(&removed_path).unwrap();
            assert_eq!(after_remove.cached_incremental_revision_count(), 0);
            assert!(!after_remove.fields.contains_key("Extra"));
            assert_eq!(after_remove.fields["Name"].value, json!("after-remove"));

            // Repeated icon replacements must compact and keep only 1 live Image XObject.
            let mut icon_path = removed_path;
            let mut first_icon_len = 0usize;
            for step in 0..4u8 {
                let mut img = image::RgbaImage::new(32, 32);
                for (x, y, px) in img.enumerate_pixels_mut() {
                    *px = image::Rgba([
                        (x as u8).wrapping_mul(7).wrapping_add(step * 40),
                        (y as u8).wrapping_mul(11),
                        step.wrapping_mul(60),
                        255,
                    ]);
                }
                let png_path = dir.join(format!("icon-{step}.png"));
                image::DynamicImage::ImageRgba8(img)
                    .save(&png_path)
                    .unwrap();
                let imported = crate::icon_import::request(
                    &json!({ "path": png_path.to_string_lossy(), "page": 0 }),
                    false,
                    &dir,
                )
                .unwrap();
                assert_eq!(imported["code"], json!(0));
                let asset = imported["asset"].clone();
                let key = format!("icon-{step}");
                let icon_state = json!({
                    "Portrait": { "icon": { "asset": key }, "appearanceDirty": true },
                    "__dirtyFields": ["Portrait"],
                    "__iconAssets": { key: asset },
                    "__bookmarksUnchanged": true,
                });
                let cur = Pdf::open(&icon_path).unwrap();
                let next_icon_path = dir.join(format!("icon{step}.pdf"));
                cur.save_new(&icon_state, &next_icon_path).unwrap();
                let bytes = std::fs::read(&next_icon_path).unwrap();
                let reloaded = Pdf::open(&next_icon_path).unwrap();
                assert_eq!(reloaded.cached_incremental_revision_count(), 0);
                let image_xobjects = reloaded
                    .doc
                    .objects
                    .values()
                    .filter(|obj| {
                        obj.as_stream()
                            .ok()
                            .and_then(|s| s.dict.get(b"Subtype").ok())
                            .and_then(|v| v.as_name().ok())
                            == Some(b"Image")
                    })
                    .count();
                assert_eq!(
                    image_xobjects, 1,
                    "{label}: step {step} retained unreachable icon images"
                );
                if step == 0 {
                    first_icon_len = bytes.len();
                } else {
                    assert!(
                        bytes.len() <= first_icon_len + 2048,
                        "{label}: icon replacement {step} grew from {first_icon_len} to {}",
                        bytes.len()
                    );
                }
                icon_path = next_icon_path;
            }
            let _ = std::fs::remove_dir_all(&dir);
        }

        // Edge-case checks for `count_incremental_revisions`: escaped `/Pr#65v`,
        // explicit `+` offset, `/Custom /Prev` name value, and non-XRef `/Type /Page`.
        let base_xref = b"xref\n0 1\n0000000000 65535 f \ntrailer\n<</Size 1/Custom /Prev>>\n";
        assert_eq!(
            fast_write::count_incremental_revisions(base_xref, 0, 8),
            0,
            "name value `/Prev` must not be mistaken for a `/Prev` key"
        );
        let mut chained = base_xref.to_vec();
        let second_off = chained.len();
        chained
            .extend_from_slice(b"xref\n0 1\n0000000000 65535 f \ntrailer\n<</Size 1/Pr#65v +0>>\n");
        assert_eq!(
            fast_write::count_incremental_revisions(&chained, second_off, 8),
            1,
            "escaped `/Pr#65v` with `+0` offset should be followed"
        );
        let non_xref = b"1 0 obj\n<</Type /Page/Size 1>>\nstream\n\nendstream\nendobj\n";
        assert_eq!(
            fast_write::count_incremental_revisions(non_xref, 0, 8),
            8,
            "non-XRef indirect stream must conservatively trigger compaction"
        );
        let mut dup_prev = base_xref.to_vec();
        let dup_off = dup_prev.len();
        dup_prev.extend_from_slice(
            b"xref\n0 1\n0000000000 65535 f \ntrailer\n<</Size 1/Prev 0/Pr#65v 0>>\n",
        );
        assert_eq!(
            fast_write::count_incremental_revisions(&dup_prev, dup_off, 8),
            8,
            "duplicate `/Prev` keys must conservatively trigger compaction"
        );

        // Compaction must preserve compressed streams whose original `/Length` was an indirect object.
        for (label, xref_type) in [
            ("table", lopdf::xref::XrefType::CrossReferenceTable),
            ("stream", lopdf::xref::XrefType::CrossReferenceStream),
        ] {
            let mut doc = Document::with_version("1.7");
            doc.binary_mark = vec![0xCD, 0xD0, 0xCD, 0xC2];
            doc.reference_table.cross_reference_type = xref_type;
            let payload = b"q 0 0 0 rg 10 10 50 20 re f Q\n% ok".repeat(32);
            let mut stream = Stream::new(dictionary! {}, payload.clone());
            stream.compress().unwrap();
            assert!(
                stream.dict.has(b"Filter"),
                "{label}: test stream must be compressed to exercise raw-copy guard"
            );
            let len_obj = doc.add_object(Object::Integer(stream.content.len() as i64));
            stream.dict.set("Length", Object::Reference(len_obj));
            let content = doc.add_object(Object::Stream(stream));
            let pages = doc.new_object_id();
            let page = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages,
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
                "Contents" => content,
            });
            doc.objects.insert(
                pages,
                Object::Dictionary(dictionary! {
                    "Type" => "Pages",
                    "Kids" => vec![page.into()],
                    "Count" => 1,
                }),
            );
            let field = doc.add_object(dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "FT" => "Tx",
                "T" => Object::string_literal("Extra"),
                "V" => Object::string_literal("bye"),
                "DA" => Object::string_literal("/Helv 10 Tf 0 g"),
                "P" => page,
                "F" => 4,
                "Rect" => vec![10.into(), 10.into(), 150.into(), 30.into()],
            });
            doc.get_dictionary_mut(page)
                .unwrap()
                .set("Annots", vec![field.into()]);
            let form = doc.add_object(dictionary! { "Fields" => vec![field.into()] });
            let root = doc.add_object(dictionary! {
                "Type" => "Catalog",
                "Pages" => pages,
                "AcroForm" => form,
            });
            doc.trailer.set("Root", root);

            let dir = std::env::temp_dir()
                .join(format!("mpmb-indirect-len-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let src_path = dir.join("src.pdf");
            let out_path = dir.join("compacted.pdf");
            doc.save(&src_path).unwrap();

            let pdf = Pdf::open(&src_path).unwrap();
            // Trigger immediate compaction via `removeField`.
            let state = json!({
                "__structure": [{ "op": "removeField", "name": "Extra" }],
                "__bookmarksUnchanged": true,
            });
            pdf.save_new(&state, &out_path).unwrap();
            let reloaded = Document::load(&out_path).unwrap();
            let reloaded_stream = reloaded.get_object(content).unwrap().as_stream().unwrap();
            let decoded = reloaded_stream
                .decompressed_content()
                .unwrap_or_else(|_| reloaded_stream.content.clone());
            assert_eq!(
                decoded, payload,
                "{label}: indirect-/Length stream corrupted on compaction"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn walk_preserves_aa_override_indirect_flags_rich_metadata_and_caption() {
        let mut doc = Document::new();
        let indirect_flag = doc.add_object(Object::Integer(2)); // Hidden
        let child_override = doc.add_object(dictionary! {
            "Subtype" => "Widget",
            "T" => Object::string_literal("Override"),
            "AA" => dictionary! {
                "F" => dictionary! {"S" => "JavaScript", "JS" => Object::string_literal("event.value='fmt';")}
            },
            "MK" => dictionary! {"CA" => Object::string_literal("TextCaption")},
            "Rect" => vec![0.into(), 0.into(), 50.into(), 20.into()],
            "F" => Object::Reference(indirect_flag),
        });
        let child_null_aa = doc.add_object(dictionary! {
            "Subtype" => "Widget",
            "T" => Object::string_literal("NullAA"),
            "AA" => Object::Null,
            "Rect" => vec![0.into(), 0.into(), 50.into(), 20.into()],
            "F" => 2,
        });
        let child_inherit = doc.add_object(dictionary! {
            "Subtype" => "Widget",
            "T" => Object::string_literal("Inherit"),
            "DA" => Object::string_literal("/HeBo 9 Tf 1 0 0 rg"),
            "Q" => 2,
            "Rect" => vec![0.into(), 0.into(), 50.into(), 20.into()],
            "F" => 4,
        });
        let child_dangling_flag = doc.add_object(dictionary! {
            "Subtype" => "Widget",
            "T" => Object::string_literal("DanglingFlag"),
            "Rect" => vec![0.into(), 0.into(), 50.into(), 20.into()],
            "F" => Object::Reference((999, 0)),
        });
        let parent = doc.add_object(dictionary! {
            "FT" => "Tx",
            "T" => Object::string_literal("Parent"),
            "DA" => Object::string_literal("/Helv 12 Tf 0 g"),
            "Q" => 1,
            "AA" => dictionary! {
                "V" => dictionary! {"S" => "JavaScript", "JS" => Object::string_literal("event.rc=false;")}
            },
            "Kids" => vec![
                Object::Reference(child_override),
                Object::Reference(child_null_aa),
                Object::Reference(child_inherit),
                Object::Reference(child_dangling_flag),
            ],
        });
        let mut fields = BTreeMap::new();
        walk(
            &doc,
            &Object::Reference(parent),
            "",
            &Dictionary::new(),
            &BTreeMap::new(),
            &mut fields,
        )
        .unwrap();

        let ov = &fields["Parent.Override"];
        assert_eq!(
            ov.actions.get("F").map(String::as_str),
            Some("event.value='fmt';")
        );
        assert!(!ov.actions.contains_key("V"));
        // Indirect /F resolves to the same flags/display as direct /F = 2 (hidden).
        let null_aa = &fields["Parent.NullAA"];
        assert_eq!(ov.widgets[0].flags, 2);
        assert_eq!(ov.display, 1);
        assert_eq!(ov.widgets[0].flags, null_aa.widgets[0].flags);
        assert_eq!(ov.display, null_aa.display);
        // Non-Btn /MK /CA and default rich_metadata remain populated.
        assert_eq!(ov.caption, "TextCaption");
        assert_eq!(ov.rich_metadata["spans"], json!([]));
        assert_eq!(
            ov.rich_metadata["defaultStyle"]["alignment"],
            json!("center")
        );
        assert_eq!(
            ov.rich_metadata["defaultStyle"]["fontFamily"],
            json!(["Helvetica"])
        );

        // Null /AA on the leaf still suppresses inherited parent /AA.
        assert!(null_aa.actions.is_empty());

        // Leaf without /AA inherits parent /AA; widget-local /DA and /Q win.
        let inh = &fields["Parent.Inherit"];
        assert_eq!(
            inh.actions.get("V").map(String::as_str),
            Some("event.rc=false;")
        );
        assert_eq!(inh.widgets[0].flags, 4);
        assert_eq!(inh.display, 0);
        assert_eq!(inh.text_font, "Helvetica-Bold");
        assert_eq!(inh.text_size, 9.0);
        assert_eq!(inh.alignment, 2);
        assert_eq!(inh.text_color, json!(["RGB", 1.0, 0.0, 0.0]));

        // Unresolvable indirect /F falls back to 4 (visible).
        let dangling = &fields["Parent.DanglingFlag"];
        assert_eq!(dangling.widgets[0].flags, 4);
        assert_eq!(dangling.display, 0);
    }

    #[test]
    fn separate_widgets_use_first_kid_for_field_style() {
        let mut doc = Document::new();
        let first = doc.add_object(dictionary! {
            "Subtype" => "Widget", "Rect" => vec![0.into(),0.into(),20.into(),10.into()],
            "DA" => Object::string_literal("/HeBo 9 Tf 1 0 0 rg"), "Q" => 2,
            "MK" => dictionary!{"BG"=>vec![0.into()], "BC"=>vec![1.into()]},
        });
        let second = doc.add_object(dictionary! {
            "Subtype" => "Widget", "Rect" => vec![0.into(),0.into(),20.into(),10.into()],
            "DA" => Object::string_literal("/Helv 10 Tf 0 g"), "Q" => 1,
            "MK" => dictionary!{"BG"=>vec![1.into()], "BC"=>vec![0.into()]},
        });
        let parent = doc.add_object(dictionary! {
            "T"=>Object::string_literal("Name"), "FT"=>"Tx",
            "DA"=>Object::string_literal("/Helv 12 Tf 0 g"), "Q"=>0,
            "Kids"=>vec![first.into(),second.into()],
        });
        let mut fields = BTreeMap::new();
        walk(
            &doc,
            &parent.into(),
            "",
            &Dictionary::new(),
            &BTreeMap::new(),
            &mut fields,
        )
        .unwrap();
        let f = &fields["Name"];
        assert_eq!(f.widgets.len(), 2);
        assert_eq!(f.text_font, "Helvetica-Bold");
        assert_eq!(f.text_size, 9.0);
        assert_eq!(f.alignment, 2);
        assert_eq!(f.fill_color, json!(["G", 0.0]));
        assert_eq!(f.stroke_color, json!(["G", 1.0]));
    }

    #[test]
    fn bookmarks_resolve_destination_pages_via_page_index() {
        let mut doc = Document::new();
        let pages_id = doc.new_object_id();
        let p0 = doc.add_object(dictionary! {"Type" => "Page", "Parent" => pages_id});
        let p1 = doc.add_object(dictionary! {"Type" => "Page", "Parent" => pages_id});
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(p0), Object::Reference(p1)],
                "Count" => 2,
            }),
        );
        let missing = doc.add_object(dictionary! {
            "Title" => Object::string_literal("Missing"),
            "Dest" => vec![Object::Reference((999, 0)), "Fit".into()],
        });
        let child = doc.add_object(dictionary! {
            "Title" => Object::string_literal("Second"),
            "A" => dictionary! {"S"=>"GoTo", "D"=>vec![p1.into(), "Fit".into()]},
            "Next" => missing,
        });
        let first = doc.add_object(dictionary! {
            "Title" => Object::string_literal("First"),
            "Dest" => vec![p0.into(), "Fit".into()],
            "First" => child,
        });
        let root = doc.add_object(dictionary! {
            "Type"=>"Catalog","Pages"=>pages_id,
            "AcroForm"=>dictionary! {"Fields"=>Vec::<Object>::new()},
            "Outlines"=>dictionary! {"First"=>first},
        });
        doc.trailer.set("Root", root);
        let pdf = Pdf::from_document("bookmarks.pdf".into(), doc, false, None).unwrap();
        let parent = &pdf.bookmarks["children"][0];
        assert_eq!(parent["destinationPage"], json!(0));
        assert_eq!(parent["children"][0]["destinationPage"], json!(1));
        assert_eq!(parent["children"][1]["name"], "Missing");
        assert!(parent["children"][1].get("destinationPage").is_none());
    }
}
