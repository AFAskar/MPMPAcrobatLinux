mod appearance;
mod bookmark_tree;
mod buttons;
mod document_info;
mod embedded_fonts;
mod field_style;
mod installed_fonts;
mod rich_text;
mod structure;
pub(crate) mod xfdf;
use anyhow::{bail, Context, Result};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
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
fn is_empty_json_string(v: &Value) -> bool {
    v.as_str() == Some("")
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Field {
    pub name: String,
    pub id: ObjectId,
    pub value: Value,
    #[serde(default, skip_serializing_if = "is_empty_json_string")]
    pub default_value: Value,
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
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
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub rich_metadata: Value,
    pub widgets: Vec<Widget>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub export_values: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub caption: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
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

type FontIndex = (
    BTreeMap<String, EmbeddedFont>,
    BTreeMap<(String, [u8; 32]), ObjectId>,
);

#[derive(Default)]
pub struct PdfCache {
    pub(crate) raw_bytes: std::sync::Arc<Vec<u8>>,
    pub(crate) page_count: Option<usize>,
    font_index: std::sync::OnceLock<FontIndex>,
}

pub struct Pdf {
    pub doc: Document,
    pub fields: BTreeMap<String, Field>,
    pub scripts: Vec<(String, String)>,
    pub order: Vec<CalculationEntry>,
    pub info: Value,
    pub bookmarks: Value,
    pub path: PathBuf,
    pub templates: BTreeMap<String, Template>,
    pub cache: PdfCache,
}
fn resolved<'a>(d: &'a Document, o: &'a Object) -> Result<&'a Object> {
    Ok(d.dereference(o)?.1)
}
fn text(d: &Document, o: &Object) -> String {
    let Ok(o) = resolved(d, o) else {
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
        Some(String::from_utf16_lossy(
            &b[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|x| u16::from_be_bytes(*x))
                .collect::<Vec<_>>(),
        ))
    } else if b.starts_with(&[255, 254]) {
        Some(String::from_utf16_lossy(
            &b[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|x| u16::from_le_bytes(*x))
                .collect::<Vec<_>>(),
        ))
    } else if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        Some(String::from_utf8_lossy(&b[3..]).into_owned())
    } else {
        None
    }
}
fn decode_text_string(b: &[u8]) -> String {
    decode_bom(b).unwrap_or_else(|| b.iter().map(|&x| pdfdoc_char(x)).collect())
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
fn names(d: &Document, o: &Object, out: &mut Vec<(String, String)>) -> Result<()> {
    let n = resolved(d, o)?.as_dict()?;
    if let Ok(a) = n.get(b"Names").and_then(Object::as_array) {
        for p in a.as_chunks::<2>().0 {
            out.push((text(d, &p[0]), action(d, &p[1])));
        }
    }
    if let Ok(a) = n.get(b"Kids").and_then(Object::as_array) {
        for c in a {
            names(d, c, out)?;
        }
    }
    Ok(())
}
fn walk(
    d: &Document,
    r: &Object,
    prefix: &str,
    inherited: &Dictionary,
    page_map: &BTreeMap<ObjectId, i32>,
    out: &mut BTreeMap<String, Field>,
) -> Result<()> {
    let id = r.as_reference()?;
    let obj = resolved(d, r)?.as_dict()?;
    let partial = obj.get(b"T").map(|v| text(d, v)).unwrap_or_default();
    let name = if prefix.is_empty() {
        partial.clone()
    } else if partial.is_empty() {
        prefix.into()
    } else {
        format!("{prefix}.{partial}")
    };
    let kids = obj
        .get(b"Kids")
        .and_then(Object::as_array)
        .cloned()
        .unwrap_or_default();
    let named: Vec<_> = kids
        .iter()
        .filter(|k| {
            resolved(d, k)
                .and_then(|v| Ok(v.as_dict()?.has(b"T")))
                .unwrap_or(false)
        })
        .collect();
    if !named.is_empty() {
        let mut attrs = inherited.clone();
        for (k, v) in obj {
            if k != b"Kids" {
                attrs.set(k.clone(), v.clone());
            }
        }
        for k in named {
            walk(d, k, &name, &attrs, page_map, out)?;
        }
        return Ok(());
    }
    if name.is_empty() {
        return Ok(());
    }
    let get_attr = |key: &[u8]| obj.get(key).ok().or_else(|| inherited.get(key).ok());
    let val = |key: &[u8]| get_attr(key).map(|x| text(d, x)).unwrap_or_default();
    let mut actions = BTreeMap::new();
    let aa_node = if obj.has(b"AA") { obj } else { inherited };
    if let Ok(aa) = aa_node
        .get(b"AA")
        .and_then(|v| resolved(d, v).map_err(|_| lopdf::Error::ObjectNotFound(id)))
        .and_then(Object::as_dict)
    {
        for (k, v) in aa {
            actions.insert(String::from_utf8_lossy(k).into(), action(d, v));
        }
    }
    let mut export_values = Vec::new();
    let mut widgets = Vec::new();
    let refs = if obj.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Widget") {
        vec![r.clone()]
    } else {
        kids
    };
    let mut display = 0;
    for w in refs {
        let wid = w.as_reference()?;
        let wd = resolved(d, &w)?.as_dict()?;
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
                let code = action(d, v);
                if matches!(key.as_str(), "K" | "F" | "V" | "C") {
                    actions.entry(key).or_insert(code);
                } else {
                    widget_actions.insert(key, code);
                }
            }
        }
        if let Ok(a) = wd.get(b"A") {
            let code = action(d, a);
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
    let style_widget = widgets.first().and_then(|w| d.get_dictionary(w.id).ok());
    let da = style_widget
        .and_then(|widget| widget.get(b"DA").ok())
        .map(|appearance| text(d, appearance))
        .unwrap_or_else(|| val(b"DA"));
    let alignment = style_widget
        .and_then(|widget| widget.get(b"Q").ok())
        .and_then(|q| q.as_i64().ok())
        .unwrap_or_else(|| get_attr(b"Q").and_then(|v| v.as_i64().ok()).unwrap_or(0));
    let tokens: Vec<_> = da.split_whitespace().collect();
    let font_pos = tokens.iter().position(|t| *t == "Tf");
    let text_size = font_pos
        .and_then(|i| i.checked_sub(1))
        .and_then(|i| tokens[i].parse::<f64>().ok())
        .unwrap_or(0.);
    let text_font = font_pos
        .and_then(|i| i.checked_sub(2))
        .map(|i| tokens[i].trim_start_matches('/').to_owned())
        .unwrap_or_else(|| "Helvetica".into());
    // DA names address font resources. Reader's getter exposes the standard
    // font name, rather than aliases such as ZaDb, Helv or HeBo.
    let text_font = match text_font.as_str() {
        "Helv" => "Helvetica".into(),
        "HeBo" => "Helvetica-Bold".into(),
        "Cour" => "Courier".into(),
        "Symb" => "Symbol".into(),
        "ZaDb" => "ZapfDingbats".into(),
        _ => text_font,
    };
    let text_color =
        field_style::color(&da).with_context(|| format!("Default appearance color in {name}"))?;
    let fill_color = style_widget
        .and_then(|wd| widget_mk_color(d, wd, b"BG"))
        .unwrap_or_else(|| json!(["T"]));
    let stroke_color = style_widget
        .and_then(|wd| widget_mk_color(d, wd, b"BC"))
        .unwrap_or_else(|| json!(["T"]));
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
        json!(s)
    };
    let icon_key = if kind == "Btn" && flags & 65536 != 0 {
        widget_icon_key(d, &widgets)
    } else {
        None
    };
    let ds = if kind == "Tx" {
        val(b"DS")
    } else {
        String::new()
    };
    let rv = if kind == "Tx" {
        val(b"RV")
    } else {
        String::new()
    };
    let rich_metadata =
        if kind == "Tx" && (flags & 33554432 != 0 || !ds.is_empty() || !rv.is_empty()) {
            rich_text::metadata(&ds, &rv, &text_font, text_size, alignment)
                .with_context(|| format!("Rich-text metadata in {name}"))?
        } else {
            Value::Null
        };
    let caption = if kind == "Btn" {
        widgets_caption(d, obj)
    } else {
        String::new()
    };
    out.insert(
        name.clone(),
        Field {
            name: name.clone(),
            id,
            value,
            default_value: json!(val(b"DV")),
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
            caption,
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
        .cloned()
        .unwrap_or_default();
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
fn bookmarks(d: &Document, first: Option<&Object>, depth: usize) -> Result<Vec<Value>> {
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
            .and_then(|id| d.get_pages().values().position(|p| *p == id));
        let mut bookmark = json!({"id":r.as_reference().ok(),"name":dict.get(b"Title").map(|v|text(d,v)).unwrap_or_default(),"code":dict.get(b"A").map(|v|action(d,v)).unwrap_or_default(),"style":dict.get(b"F").and_then(Object::as_i64).unwrap_or(0)&3,"open":dict.get(b"Count").and_then(Object::as_i64).unwrap_or(0)>0,"children":bookmarks(d,dict.get(b"First").ok(),depth+1)?});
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
fn find_existing_unicode_font(
    doc: &Document,
    name: &str,
    expected_bytes: &[u8],
) -> Option<ObjectId> {
    for (&id, obj) in &doc.objects {
        let Ok(dict) = obj.as_dict() else {
            continue;
        };
        if dict.get(b"Type").and_then(Object::as_name).ok() != Some(b"Font")
            || dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Type0")
            || dict.get(b"BaseFont").and_then(Object::as_name).ok() != Some(name.as_bytes())
            || dict.get(b"Encoding").and_then(Object::as_name).ok() != Some(b"Identity-H")
        {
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
        if raw.as_slice() == expected_bytes {
            return Some(id);
        }
    }
    None
}

fn ensure_unicode_font(
    doc: &mut Document,
    bytes: Vec<u8>,
    name: &str,
) -> Result<(ObjectId, Vec<u8>)> {
    if let Some(existing) = find_existing_unicode_font(doc, name, &bytes) {
        return Ok((existing, bytes));
    }
    unicode_font(doc, bytes, name)
}

#[derive(Clone)]
struct UnicodeFontBlueprint {
    file_stream: Stream,
    descriptor_dict: Dictionary,
    gidmap_stream: Stream,
    widths: Vec<Object>,
    unicode_stream: Stream,
}

const MAX_UNICODE_FONT_BLUEPRINTS: usize = 16;

type UnicodeFontCache = std::collections::HashMap<(String, [u8; 32]), UnicodeFontBlueprint>;

static UNICODE_FONT_BLUEPRINTS: std::sync::OnceLock<std::sync::Mutex<UnicodeFontCache>> =
    std::sync::OnceLock::new();

fn build_unicode_font_blueprint(bytes: &[u8], name: &str) -> Result<UnicodeFontBlueprint> {
    let face = ttf_parser::Face::parse(bytes, 0)?;
    let units = face.units_per_em() as f32;
    let scale = |n: i16| n as f32 * 1000. / units;
    let bbox = face.global_bounding_box();
    let mut gids = vec![0u8; 65536 * 2];
    let mut widths = Vec::<Object>::new();
    for code in 0..65536u32 {
        if let Some(ch) = char::from_u32(code) {
            if let Some(gid) = face.glyph_index(ch) {
                gids[code as usize * 2..code as usize * 2 + 2]
                    .copy_from_slice(&gid.0.to_be_bytes());
                widths.push((code as i64).into());
                widths.push(Object::Array(vec![
                    ((face.glyph_hor_advance(gid).unwrap_or(0) as f32 * 1000. / units) as i64)
                        .into(),
                ]));
            }
        }
    }
    let mut file_stream = Stream::new(
        dictionary! {"Length1" => bytes.len() as i64},
        bytes.to_vec(),
    );
    let _ = file_stream.compress();
    let mut gidmap_stream = Stream::new(dictionary! {}, gids);
    let _ = gidmap_stream.compress();
    let cmap = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def /CMapName /MPMBIdentity def /CMapType 2 def 1 begincodespacerange <0000> <FFFF> endcodespacerange 1 beginbfrange <0000> <FFFF> <0000> endbfrange endcmap CMapName currentdict /CMap defineresource pop end end";
    let mut unicode_stream = Stream::new(dictionary! {}, cmap.to_vec());
    let _ = unicode_stream.compress();
    let descriptor_dict = dictionary! {
        "Type" => "FontDescriptor",
        "FontName" => name,
        "Flags" => 32,
        "FontBBox" => vec![
            scale(bbox.x_min).into(),
            scale(bbox.y_min).into(),
            scale(bbox.x_max).into(),
            scale(bbox.y_max).into()
        ],
        "ItalicAngle" => 0,
        "Ascent" => scale(face.ascender()),
        "Descent" => scale(face.descender()),
        "CapHeight" => scale(face.capital_height().unwrap_or(face.ascender())),
        "StemV" => 80,
    };
    Ok(UnicodeFontBlueprint {
        file_stream,
        descriptor_dict,
        gidmap_stream,
        widths,
        unicode_stream,
    })
}

fn unicode_font(doc: &mut Document, bytes: Vec<u8>, name: &str) -> Result<(ObjectId, Vec<u8>)> {
    let digest: [u8; 32] = <sha2::Sha256 as sha2::Digest>::digest(&bytes).into();
    let key = (name.to_owned(), digest);
    let cache = UNICODE_FONT_BLUEPRINTS.get_or_init(|| std::sync::Mutex::new(Default::default()));
    let cached = cache.lock().ok().and_then(|g| g.get(&key).cloned());
    let bp = if let Some(cached) = cached {
        cached
    } else {
        let built = build_unicode_font_blueprint(&bytes, name)?;
        if let Ok(mut g) = cache.lock() {
            if g.len() >= MAX_UNICODE_FONT_BLUEPRINTS {
                g.clear();
            }
            g.insert(key, built.clone());
        }
        built
    };
    let file = doc.add_object(bp.file_stream);
    let mut descriptor_dict = bp.descriptor_dict;
    descriptor_dict.set("FontFile2", file);
    let descriptor = doc.add_object(descriptor_dict);
    let gidmap = doc.add_object(bp.gidmap_stream);
    let cid = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "CIDFontType2",
        "BaseFont" => name,
        "CIDSystemInfo" => dictionary! {
            "Registry" => Object::string_literal("Adobe"),
            "Ordering" => Object::string_literal("Identity"),
            "Supplement" => 0
        },
        "FontDescriptor" => descriptor,
        "DW" => 1000,
        "W" => bp.widths,
        "CIDToGIDMap" => gidmap
    });
    let unicode = doc.add_object(bp.unicode_stream);
    Ok((
        doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => name,
            "Encoding" => "Identity-H",
            "DescendantFonts" => vec![cid.into()],
            "ToUnicode" => unicode
        }),
        bytes,
    ))
}
// Reuse embedded TrueType faces and their actual metrics when the field's
// requested font covers its text. Paid font bytes stay inside disposable PDFs.
#[derive(Clone)]
struct EmbeddedFont {
    bytes: Vec<u8>,
    metrics: appearance::RichFontMetrics,
    font_name: String,
}

pub fn snapshot_field_state<'a>(state: &'a Value, name: &str) -> Option<&'a Value> {
    state
        .get("__fields")
        .and_then(Value::as_object)
        .and_then(|m| m.get(name))
        .or_else(|| state.get(name))
}

fn widget_has_integer_flags(doc: &Document, id: ObjectId) -> bool {
    doc.get_dictionary(id)
        .ok()
        .and_then(|d| d.get(b"F").ok())
        .and_then(|v| resolved(doc, v).ok())
        .and_then(|v| v.as_i64().ok())
        .is_some()
}

impl Pdf {
    pub fn open(path: &Path) -> Result<Self> {
        eprintln!("PDF: loading {}", path.display());
        let raw_bytes = std::fs::read(path).context("read PDF")?;
        let doc = Document::load_mem_with_options(
            &raw_bytes,
            lopdf::LoadOptions {
                strict: true,
                ..Default::default()
            },
        )
        .context("read PDF")?;
        Self::from_document(path.to_owned(), doc, true, std::sync::Arc::new(raw_bytes))
    }

    pub fn open_bytes(path: PathBuf, bytes: &[u8]) -> Result<Self> {
        eprintln!("PDF: loading {} ({} bytes)", path.display(), bytes.len());
        let doc = Document::load_mem_with_options(
            bytes,
            lopdf::LoadOptions {
                strict: true,
                ..Default::default()
            },
        )
        .context("read PDF")?;
        Self::from_document(path, doc, false, std::sync::Arc::new(bytes.to_vec()))
    }

    pub fn page_count(&self) -> usize {
        self.cache
            .page_count
            .unwrap_or_else(|| self.doc.get_pages().len())
    }

    pub fn raw_bytes(&self) -> &[u8] {
        &self.cache.raw_bytes
    }

    fn font_index(&self) -> Result<&FontIndex> {
        if let Some(cached) = self.cache.font_index.get() {
            return Ok(cached);
        }
        let embedded = embedded_fonts::collect(&self.doc)?;
        let mut unicode = BTreeMap::new();
        for (&id, object) in &self.doc.objects {
            let Object::Dictionary(font) = object else {
                continue;
            };
            if font.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Type0".as_slice()) {
                continue;
            }
            if font.get(b"Encoding").and_then(Object::as_name).ok()
                != Some(b"Identity-H".as_slice())
            {
                continue;
            }
            let Ok(base_font) = font.get(b"BaseFont").and_then(Object::as_name) else {
                continue;
            };
            let Some(cid) = font
                .get(b"DescendantFonts")
                .ok()
                .and_then(|value| resolved(&self.doc, value).ok())
                .and_then(|value| value.as_array().ok())
                .and_then(|values| values.first())
                .and_then(|value| resolved(&self.doc, value).ok())
                .and_then(|value| value.as_dict().ok())
            else {
                continue;
            };
            let Some(stream) = cid
                .get(b"FontDescriptor")
                .ok()
                .and_then(|value| resolved(&self.doc, value).ok())
                .and_then(|value| value.as_dict().ok())
                .and_then(|descriptor| descriptor.get(b"FontFile2").ok())
                .and_then(|value| resolved(&self.doc, value).ok())
                .and_then(|value| value.as_stream().ok())
            else {
                continue;
            };
            let Some(gidmap_stream) = cid
                .get(b"CIDToGIDMap")
                .ok()
                .and_then(|value| resolved(&self.doc, value).ok())
                .and_then(|value| value.as_stream().ok())
            else {
                continue;
            };
            let bytes = if stream.dict.has(b"Filter") {
                match stream.decompressed_content() {
                    Ok(b) => b,
                    Err(_) => continue,
                }
            } else {
                stream.content.clone()
            };
            let gidmap_bytes = if gidmap_stream.dict.has(b"Filter") {
                match gidmap_stream.decompressed_content() {
                    Ok(b) => b,
                    Err(_) => continue,
                }
            } else {
                gidmap_stream.content.clone()
            };
            let Ok(face) = ttf_parser::Face::parse(&bytes, 0) else {
                continue;
            };
            if gidmap_bytes.len() != 65536 * 2 {
                continue;
            }
            let mut expected_gids = vec![0u8; 65536 * 2];
            for code in 0..65536u32 {
                if let Some(ch) = char::from_u32(code) {
                    if let Some(gid) = face.glyph_index(ch) {
                        expected_gids[code as usize * 2..code as usize * 2 + 2]
                            .copy_from_slice(&gid.0.to_be_bytes());
                    }
                }
            }
            if gidmap_bytes != expected_gids {
                continue;
            }
            let digest: [u8; 32] = <sha2::Sha256 as sha2::Digest>::digest(&bytes).into();
            let key = (String::from_utf8_lossy(base_font).into_owned(), digest);
            unicode.entry(key).or_insert(id);
        }
        let _ = self.cache.font_index.set((embedded, unicode));
        Ok(self.cache.font_index.get().unwrap())
    }

    fn embedded_fonts(&self) -> Result<&BTreeMap<String, EmbeddedFont>> {
        Ok(&self.font_index()?.0)
    }

    fn existing_unicode_font_in_base(&self, name: &str, bytes: &[u8]) -> Option<ObjectId> {
        let digest: [u8; 32] = <sha2::Sha256 as sha2::Digest>::digest(bytes).into();
        self.font_index()
            .ok()?
            .1
            .get(&(name.to_owned(), digest))
            .copied()
    }

    fn from_document(
        path: PathBuf,
        doc: Document,
        canonicalize_path: bool,
        raw_bytes: std::sync::Arc<Vec<u8>>,
    ) -> Result<Self> {
        let path = path.as_path();
        eprintln!("PDF: parsed {} objects", doc.objects.len());
        let pages = doc.get_pages();
        let page_count = pages.len();
        let mut page_map = BTreeMap::new();
        for (n, id) in pages {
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
        let mut fields = BTreeMap::new();
        for f in form.get(b"Fields")?.as_array()? {
            walk(&doc, f, "", &Dictionary::new(), &page_map, &mut fields)?;
        }
        let mut scripts = Vec::new();
        if let Ok(js) = cat
            .get(b"Names")
            .and_then(|v| resolved(&doc, v).map_err(|_| lopdf::Error::DictKey("Names".into())))
            .and_then(Object::as_dict)
            .and_then(|v| v.get(b"JavaScript"))
        {
            names(&doc, js, &mut scripts)?;
        }
        let id_names: BTreeMap<_, _> = fields
            .values()
            .flat_map(|f| {
                std::iter::once((f.id, f.name.clone()))
                    .chain(f.widgets.iter().map(|w| (w.id, f.name.clone())))
            })
            .collect();
        let mut order = Vec::new();
        if let Ok(entries) = form.get(b"CO").and_then(Object::as_array) {
            for entry in entries {
                let id = entry
                    .as_reference()
                    .context("Non-reference calculation order entry")?;
                if let Some(name) = id_names.get(&id) {
                    order.push(CalculationEntry::Field(name.clone()));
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
        let mut info = serde_json::Map::new();
        if let Ok(i) = doc
            .trailer
            .get(b"Info")
            .and_then(|v| doc.get_dictionary(v.as_reference()?))
        {
            for (k, v) in i {
                // Preserve PDF scalar types instead of forcing every Info
                // entry to text. XMP supplements these values; custom scalar
                // coercion is applied by the JavaScript info getters.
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
        let bookmarks = json!({"name":"Root","children":bookmarks(&doc,bkm.and_then(|v|v.get(b"First").ok()),0)?});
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
        let templates = structure::templates(&doc, &fields)?;
        Ok(Self {
            templates,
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
            cache: PdfCache {
                raw_bytes,
                page_count: Some(page_count),
                font_index: std::sync::OnceLock::new(),
            },
        })
    }
    // Serialization is a projection of the JS state; this document is never edited independently.
    pub fn project(&self, state: &Value) -> Result<Vec<u8>> {
        if let Some(bytes) = self.project_incremental(state)? {
            return Ok(bytes);
        }
        self.project_full(state)
    }

    fn project_incremental(&self, state: &Value) -> Result<Option<Vec<u8>>> {
        if self.cache.raw_bytes.is_empty()
            || !self.cache.raw_bytes.starts_with(b"%PDF-")
            || self.doc.xref_start == 0
            || self.doc.is_encrypted()
            || state
                .get("__structure")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
        {
            return Ok(None);
        }

        let mut inc_doc = Document::new_from_prev(&self.doc);
        let ensure_dict = |base: &Document, delta: &mut Document, id: ObjectId| -> Result<()> {
            if !delta.has_object(id) {
                let obj = base.get_object(id)?.clone();
                delta.set_object(id, obj);
            }
            Ok(())
        };

        if let Some(order) = state["__order"].as_array() {
            let mut parsed = Vec::with_capacity(order.len());
            for entry in order {
                let entry: CalculationEntry = serde_json::from_value(entry.clone())
                    .context("Invalid calculation order entry")?;
                parsed.push(entry);
            }
            if parsed != self.order {
                let mut ids = Vec::with_capacity(parsed.len());
                for entry in &parsed {
                    let id = match entry {
                        CalculationEntry::Field(name) => {
                            self.fields
                                .get(name)
                                .with_context(|| format!("Missing calculation field {name}"))?
                                .id
                        }
                        CalculationEntry::Preserved { reference } => {
                            if !self.order.contains(entry) {
                                bail!("Unrecognized preserved calculation reference")
                            }
                            self.doc
                                .get_dictionary(*reference)
                                .context("Missing preserved calculation object")?;
                            *reference
                        }
                    };
                    ids.push(Object::Reference(id));
                }
                let root = self.doc.trailer.get(b"Root")?.as_reference()?;
                let form = self
                    .doc
                    .get_dictionary(root)?
                    .get(b"AcroForm")?
                    .as_reference()?;
                ensure_dict(&self.doc, &mut inc_doc, form)?;
                inc_doc.get_dictionary_mut(form)?.set("CO", ids);
            }
        }

        let mut extra_fonts: BTreeMap<String, EmbeddedFont> = BTreeMap::new();
        let mut installed_fonts = installed_fonts::Resolver::default();
        let mut font_cache: BTreeMap<String, (ObjectId, Vec<u8>)> = BTreeMap::new();
        let mut fallback_font: Option<(ObjectId, Vec<u8>)> = None;

        for (name, f) in &self.fields {
            let Some(s) = snapshot_field_state(state, name) else {
                bail!("state lost field {name}")
            };
            // Fast path for unmodified fields coming from Runtime's compact base snapshot.
            if let Some(obj) = s.as_object() {
                if obj.len() == 1
                    && obj.get("value") == Some(&f.value)
                    && f.widgets
                        .iter()
                        .all(|w| widget_has_integer_flags(&self.doc, w.id))
                {
                    continue;
                }
            }
            let has_actions = s["actions"].as_object().is_some_and(|m| !m.is_empty());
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
            let visual_box_changed = fill_changed || stroke_changed || border_changed;
            let appearance_dirty = s["appearanceDirty"] == true;

            if f.kind == "Btn" && f.flags & 65536 != 0 && da_changed {
                return Ok(None);
            }
            let button_dirty = f.kind == "Btn"
                && f.flags & 65536 != 0
                && (s["icon"]["field"].is_string()
                    || s["icon"]["asset"].is_string()
                    || s["caption"].is_string()
                    || visual_box_changed
                    || da_changed);

            let items_changed = f.kind == "Ch"
                && s["items"]
                    .as_array()
                    .is_some_and(|items| items.as_slice() != f.items.as_slice());
            let readonly_changed = s["readonly"]
                .as_bool()
                .is_some_and(|r| r != (f.flags & 1 != 0));
            let editable_changed = f.kind == "Ch"
                && s["editable"]
                    .as_bool()
                    .is_some_and(|e| e != (f.flags & 262144 != 0));
            let multiline_changed = f.kind == "Tx"
                && s["multiline"]
                    .as_bool()
                    .is_some_and(|m| m != (f.flags & 4096 != 0));
            let submit_changed = s["submitName"].as_str().is_some_and(|v| v != f.submit_name);
            let user_changed = s["userName"].as_str().is_some_and(|v| v != f.user_name);
            let ds_changed = f.kind == "Tx"
                && rich_enabled
                && !field_style::same(&s["defaultStyle"], &f.rich_metadata["defaultStyle"]);
            let multiselect_indices_changed =
                is_multiselect && changed && s["currentValueIndices"].is_array();

            let field_dict_dirty = changed
                || items_changed
                || multiselect_indices_changed
                || readonly_changed
                || editable_changed
                || multiline_changed
                || rich_changed
                || rich_mode_changed
                || submit_changed
                || user_changed
                || ds_changed
                || has_actions;

            let explicit_display = s["display"].as_i64();
            let mut any_widget_dirty = false;
            if !field_dict_dirty
                && !style_changed
                && !visual_box_changed
                && !appearance_dirty
                && !button_dirty
            {
                for (widget_index, w) in f.widgets.iter().enumerate() {
                    let flags = s["widgets"][widget_index]["flags"]
                        .as_i64()
                        .unwrap_or_else(|| match explicit_display {
                            Some(display) => {
                                let visibility = match display {
                                    1 => 6,
                                    2 => 0,
                                    3 => 36,
                                    _ => 4,
                                };
                                (w.flags & !(2 | 4 | 32)) | visibility
                            }
                            None => w.flags,
                        });
                    let flags_missing = !widget_has_integer_flags(&self.doc, w.id);
                    if flags != w.flags || flags_missing {
                        any_widget_dirty = true;
                        break;
                    }
                    if let Some(a) = s["widgets"][widget_index]["rect"].as_array() {
                        if a.len() != w.rect.len()
                            || a.iter()
                                .zip(w.rect.iter())
                                .any(|(v, &orig)| v.as_f64().unwrap_or(0.) != orig)
                        {
                            any_widget_dirty = true;
                            break;
                        }
                    }
                }
                if !any_widget_dirty {
                    continue;
                }
            }

            let da = if da_changed {
                Some(
                    field_style::appearance(&self.doc, font_name, font_size, text_color)
                        .with_context(|| format!("Persist appearance defaults in {name}"))?,
                )
            } else {
                None
            };

            if field_dict_dirty {
                ensure_dict(&self.doc, &mut inc_doc, f.id)?;
                let dict = inc_doc.get_dictionary_mut(f.id)?;
                if ds_changed {
                    let css = rich_text::style_css(&s["defaultStyle"])
                        .with_context(|| format!("Persist default style in {name}"))?;
                    dict.set("DS", pdf_string(&css));
                }
                if changed {
                    if f.kind == "Btn" {
                        if f.flags & (65536 | 32768) == 0 && value == "Off" {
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
                if f.kind == "Ch" && !is_multiselect && (changed || items_changed) {
                    dict.remove(b"I");
                }
                if is_multiselect && (changed || items_changed) {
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
                }
                if readonly_changed {
                    if let Some(readonly) = s["readonly"].as_bool() {
                        let flags = dict.get(b"Ff").and_then(Object::as_i64).unwrap_or(f.flags);
                        dict.set("Ff", if readonly { flags | 1 } else { flags & !1 });
                    }
                }
                if editable_changed {
                    if let Some(editable) = s["editable"].as_bool() {
                        let flags = dict.get(b"Ff").and_then(Object::as_i64).unwrap_or(f.flags);
                        dict.set(
                            "Ff",
                            if editable {
                                flags | 262144
                            } else {
                                flags & !262144
                            },
                        );
                    }
                }
                if f.kind == "Tx" && (rich_mode_changed || multiline_changed) {
                    let mut flags = dict.get(b"Ff").and_then(Object::as_i64).unwrap_or(f.flags);
                    for (property, mask) in [("richText", 33554432), ("multiline", 4096)] {
                        if let Some(enabled) = s[property].as_bool() {
                            flags = if enabled { flags | mask } else { flags & !mask };
                        }
                    }
                    dict.set("Ff", flags);
                }
                if f.kind == "Tx" {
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
                if let Some(actions) = s["actions"].as_object() {
                    for (key, code) in actions {
                        let code = code
                            .as_str()
                            .context("Field action must be JavaScript text")?;
                        if ["C", "V", "K", "F"].contains(&key.as_str()) {
                            update_action_incremental(&self.doc, &mut inc_doc, f.id, key, code)?;
                        } else if ["U", "D", "Fo", "Bl"].contains(&key.as_str()) {
                            for w in &f.widgets {
                                ensure_dict(&self.doc, &mut inc_doc, w.id)?;
                                update_action_incremental(
                                    &self.doc,
                                    &mut inc_doc,
                                    w.id,
                                    key,
                                    code,
                                )?;
                            }
                        } else {
                            bail!("Unsupported persisted field action {key}")
                        }
                    }
                }
            }

            let needs_ap = changed
                || rich_changed
                || rich_mode_changed
                || style_changed
                || visual_box_changed
                || appearance_dirty;

            for (widget_index, w) in f.widgets.iter().enumerate() {
                let flags = s["widgets"][widget_index]["flags"]
                    .as_i64()
                    .unwrap_or_else(|| match explicit_display {
                        Some(display) => {
                            let visibility = match display {
                                1 => 6,
                                2 => 0,
                                3 => 36,
                                _ => 4,
                            };
                            (w.flags & !(2 | 4 | 32)) | visibility
                        }
                        None => w.flags,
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
                let flags_missing = !widget_has_integer_flags(&self.doc, w.id);
                let flags_changed = flags != w.flags || flags_missing;
                let widget_style_changed = widget_index == 0 && (da.is_some() || alignment_changed);
                let widget_needs_update = rect_changed
                    || flags_changed
                    || widget_style_changed
                    || fill_changed
                    || stroke_changed
                    || border_changed
                    || needs_ap
                    || button_dirty;
                if !widget_needs_update {
                    continue;
                }

                ensure_dict(&self.doc, &mut inc_doc, w.id)?;
                if rect_changed {
                    inc_doc.get_dictionary_mut(w.id)?.set(
                        "Rect",
                        rect.iter()
                            .map(|v| Object::Real(*v as f32))
                            .collect::<Vec<_>>(),
                    );
                }
                if widget_index == 0 {
                    if let Some(da) = &da {
                        inc_doc
                            .get_dictionary_mut(w.id)?
                            .set("DA", Object::string_literal(da.as_bytes().to_vec()));
                    }
                    if alignment_changed {
                        inc_doc.get_dictionary_mut(w.id)?.set("Q", alignment);
                    }
                }
                if fill_changed || stroke_changed {
                    let mut mk = self
                        .doc
                        .get_dictionary(w.id)?
                        .get(b"MK")
                        .ok()
                        .and_then(|v| resolved(&self.doc, v).ok())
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
                    inc_doc.get_dictionary_mut(w.id)?.set("MK", mk);
                }
                if border_changed {
                    let mut bs = self
                        .doc
                        .get_dictionary(w.id)?
                        .get(b"BS")
                        .ok()
                        .and_then(|v| resolved(&self.doc, v).ok())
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
                    inc_doc.get_dictionary_mut(w.id)?.set("BS", bs);
                }
                if flags_changed {
                    inc_doc.get_dictionary_mut(w.id)?.set("F", flags);
                }

                if f.kind == "Btn" && f.flags & 65536 != 0 {
                    if button_dirty {
                        if fallback_font.is_none() {
                            let fallback_bytes = installed_fonts::fallback_bytes()?;
                            let mapped = if let Some(existing_id) = self
                                .existing_unicode_font_in_base("MPMBDejaVuSans", &fallback_bytes)
                            {
                                (existing_id, fallback_bytes)
                            } else {
                                ensure_unicode_font(&mut inc_doc, fallback_bytes, "MPMBDejaVuSans")?
                            };
                            fallback_font = Some(mapped);
                        }
                        let (font_id, font_bytes) = fallback_font
                            .as_ref()
                            .expect("fallback font initialized for dirty button");
                        let face = ttf_parser::Face::parse(font_bytes, 0)?;
                        buttons::project(
                            &mut inc_doc,
                            &self.doc,
                            &self.fields,
                            w,
                            &rect,
                            (s, &state["__iconAssets"], visual_box_changed || da_changed),
                            (&face, *font_id),
                        )?;
                    }
                    continue;
                }

                if !needs_ap {
                    continue;
                }
                if f.kind == "Btn" {
                    if f.flags & 65536 == 0 {
                        inc_doc
                            .get_dictionary_mut(w.id)?
                            .set("AS", Object::Name(value.as_bytes().to_vec()));
                    }
                    continue;
                }
                if f.kind != "Tx" && f.kind != "Ch" {
                    continue;
                }
                if w.page < 0 || flags & 2 != 0 || rect.len() != 4 {
                    continue;
                }

                let width = (rect[2] - rect[0]).abs() as f32;
                let height = (rect[3] - rect[1]).abs() as f32;
                let rich_fonts = appearance::rich_font_candidates(s);
                let base_embedded = self.embedded_fonts()?;
                fn lookup_font<'a>(
                    base: &'a BTreeMap<String, EmbeddedFont>,
                    extra: &'a BTreeMap<String, EmbeddedFont>,
                    name: &str,
                ) -> Option<&'a EmbeddedFont> {
                    base.get(name).or_else(|| extra.get(name))
                }

                if s["richRenderActive"] == true {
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
                        if candidates
                            .iter()
                            .any(|name| lookup_font(base_embedded, &extra_fonts, name).is_some())
                        {
                            continue;
                        }
                        for candidate in candidates {
                            installed_fonts.resolve(&candidate, &mut extra_fonts);
                            if extra_fonts.contains_key(&candidate) {
                                break;
                            }
                        }
                    }
                    let resolve_family =
                        |alias: &str,
                         style: &Value,
                         resolver: &mut installed_fonts::Resolver,
                         fonts: &mut BTreeMap<String, EmbeddedFont>| {
                            if base_embedded.contains_key(alias) || fonts.contains_key(alias) {
                                return;
                            }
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
                                    Some(base_embedded),
                                    fonts,
                                );
                            }
                        };
                    if let Some(alias) = s["textFont"].as_str() {
                        resolve_family(
                            alias,
                            &s["defaultStyle"],
                            &mut installed_fonts,
                            &mut extra_fonts,
                        );
                    }
                    if let Some(spans) = s["richValue"].as_array() {
                        for span in spans {
                            let span_state = json!({"richRenderActive":true,"richValue":[span],"defaultStyle":s["defaultStyle"]});
                            let candidates = appearance::rich_font_candidates(&span_state);
                            if !candidates.iter().any(|name| {
                                lookup_font(base_embedded, &extra_fonts, name).is_some()
                            }) {
                                if let Some(alias) = candidates.first() {
                                    resolve_family(
                                        alias,
                                        span,
                                        &mut installed_fonts,
                                        &mut extra_fonts,
                                    );
                                }
                            }
                        }
                    }
                }

                let requested = rich_fonts
                    .iter()
                    .find(|name| lookup_font(base_embedded, &extra_fonts, name).is_some())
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
                    lookup_font(base_embedded, &extra_fonts, name).is_some_and(|font| {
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
                    for span in spans {
                        let text = span["text"].as_str().unwrap_or("");
                        let span_state = json!({"richRenderActive":true,"richValue":[span],"defaultStyle":s["defaultStyle"]});
                        let candidates = appearance::rich_font_candidates(&span_state);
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
                        let asset = lookup_font(base_embedded, &extra_fonts, key)
                            .expect("selected font key exists in embedded or extra fonts");
                        let mpmb_name = format!("MPMB{}", asset.font_name);
                        let mapped = if let Some(existing_id) =
                            self.existing_unicode_font_in_base(&mpmb_name, &asset.bytes)
                        {
                            (existing_id, asset.bytes.clone())
                        } else {
                            ensure_unicode_font(&mut inc_doc, asset.bytes.clone(), &mpmb_name)?
                        };
                        font_cache.insert(key.clone(), mapped);
                    }
                }
                if (base.is_none() || selected.iter().any(Option::is_none))
                    && fallback_font.is_none()
                {
                    let fallback_bytes = installed_fonts::fallback_bytes()?;
                    let mapped = if let Some(existing_id) =
                        self.existing_unicode_font_in_base("MPMBDejaVuSans", &fallback_bytes)
                    {
                        (existing_id, fallback_bytes)
                    } else {
                        ensure_unicode_font(&mut inc_doc, fallback_bytes, "MPMBDejaVuSans")?
                    };
                    fallback_font = Some(mapped);
                }
                let default_metrics =
                    field_style::widget_font_with_fallback(&inc_doc, Some(&self.doc), w.id)?
                        .and_then(|name| {
                            lookup_font(base_embedded, &extra_fonts, &name).map(|font| font.metrics)
                        });
                let metrics = if let Some(key) = base.as_ref() {
                    lookup_font(base_embedded, &extra_fonts, key)
                        .expect("base font key exists")
                        .metrics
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
                let inset =
                    field_style::plain_text_inset_with_fallback(&inc_doc, Some(&self.doc), w.id)?;
                let content =
                    appearance::content_with_fonts(&layout, width, height, f, s, &value, inset)?;
                let mut ap_stream = Stream::new(
                    dictionary! {
                        "Type" => "XObject",
                        "Subtype" => "Form",
                        "BBox" => vec![0.into(), 0.into(), width.into(), height.into()],
                        "Resources" => dictionary!{"Font" => font_resources}
                    },
                    content,
                );
                let _ = ap_stream.compress();
                let ap = inc_doc.add_object(ap_stream);
                inc_doc
                    .get_dictionary_mut(w.id)?
                    .set("AP", dictionary! {"N" => ap});
            }
        }

        if let Some(bookmarks) = state.get("__bookmarks") {
            let root_id = self.doc.trailer.get(b"Root")?.as_reference()?;
            ensure_dict(&self.doc, &mut inc_doc, root_id)?;
            bookmark_tree::project(&mut inc_doc, Some(&self.doc), bookmarks)?;
        }

        if inc_doc.objects.is_empty() {
            return Ok(Some(self.cache.raw_bytes.as_ref().clone()));
        }
        for object in inc_doc.objects.values_mut() {
            if let Object::Stream(stream) = object {
                if stream.allows_compression && !stream.dict.has(b"Filter") {
                    stream.compress()?;
                }
            }
        }
        let mut prev_stub = Document::new_from_prev(&self.doc);
        prev_stub.xref_start = self.doc.xref_start;
        prev_stub.encryption_state = self.doc.encryption_state.clone();
        let mut inc = lopdf::IncrementalDocument::create_from(
            self.cache.raw_bytes.as_ref().clone(),
            prev_stub,
        );
        inc.new_document = inc_doc;
        let mut bytes = Vec::with_capacity(self.cache.raw_bytes.len() + 65536);
        inc.save_to(&mut bytes)?;
        Ok(Some(bytes))
    }

    pub fn project_full(&self, state: &Value) -> Result<Vec<u8>> {
        let (mut doc, fields) = self.structure_projection(state)?;
        if let Some(order) = state["__order"].as_array() {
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
            let root = doc.trailer.get(b"Root")?.as_reference()?;
            let form = doc.get_dictionary(root)?.get(b"AcroForm")?.as_reference()?;
            doc.get_dictionary_mut(form)?.set("CO", ids);
        }
        let mut icon_source: Option<Document> = None;
        let mut embedded = self.embedded_fonts()?.clone();
        let mut installed_fonts = installed_fonts::Resolver::default();
        let mut font_cache = BTreeMap::new();
        let mut fallback_font: Option<(ObjectId, Vec<u8>)> = None;
        for (name, f) in &fields {
            let Some(s) = snapshot_field_state(state, name) else {
                bail!("state lost field {name}")
            };
            if let Some(obj) = s.as_object() {
                if obj.len() == 1
                    && obj.get("value") == Some(&f.value)
                    && f.widgets
                        .iter()
                        .all(|w| widget_has_integer_flags(&doc, w.id))
                {
                    continue;
                }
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
            let dict = doc.get_dictionary_mut(f.id)?;
            if f.kind == "Tx"
                && rich_enabled
                && !field_style::same(&s["defaultStyle"], &f.rich_metadata["defaultStyle"])
            {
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
                }
            }
            if let Some(readonly) = s["readonly"].as_bool() {
                dict.set("Ff", if readonly { f.flags | 1 } else { f.flags & !1 });
            }
            if f.kind == "Ch" {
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
                let mut flags = dict.get(b"Ff").and_then(Object::as_i64).unwrap_or(f.flags);
                for (property, mask) in [("richText", 33554432), ("multiline", 4096)] {
                    if let Some(enabled) = s[property].as_bool() {
                        flags = if enabled { flags | mask } else { flags & !mask };
                    }
                }
                dict.set("Ff", flags);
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
            if let Some(v) = s["submitName"].as_str() {
                if v != f.submit_name {
                    dict.set("TM", pdf_string(v));
                }
            }
            if let Some(v) = s["userName"].as_str() {
                if v != f.user_name {
                    dict.set("TU", pdf_string(v));
                }
            }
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
            let explicit_display = s["display"].as_i64();
            for (widget_index, w) in f.widgets.iter().enumerate() {
                let flags = s["widgets"][widget_index]["flags"]
                    .as_i64()
                    .unwrap_or_else(|| match explicit_display {
                        Some(display) => {
                            let visibility = match display {
                                1 => 6,
                                2 => 0,
                                3 => 36,
                                _ => 4,
                            };
                            (w.flags & !(2 | 4 | 32)) | visibility
                        }
                        None => w.flags,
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
                let wd = doc.get_dictionary_mut(w.id)?;
                if rect != w.rect {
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
                if fill_changed || stroke_changed {
                    let mut mk = doc
                        .get_dictionary(w.id)?
                        .get(b"MK")
                        .ok()
                        .and_then(|v| resolved(&doc, v).ok())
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
                        .and_then(|v| resolved(&doc, v).ok())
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
                let wd = doc.get_dictionary_mut(w.id)?;
                wd.set("F", flags);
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
                                fallback_bytes,
                                "MPMBDejaVuSans",
                            )?);
                        }
                        let (font_id, font_bytes) = fallback_font
                            .as_ref()
                            .expect("fallback font initialized for dirty button");
                        let face = ttf_parser::Face::parse(font_bytes, 0)?;
                        let source_ref = icon_source.get_or_insert_with(|| doc.clone());
                        buttons::project(
                            &mut doc,
                            source_ref,
                            &fields,
                            w,
                            &rect,
                            (s, &state["__iconAssets"], visual_box_changed || da_changed),
                            (&face, *font_id),
                        )?;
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
                    wd.set("AS", Object::Name(value.as_bytes().to_vec()));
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
                let width = (rect[2] - rect[0]).abs() as f32;
                let height = (rect[3] - rect[1]).abs() as f32;
                let rich_fonts = appearance::rich_font_candidates(s);
                if s["richRenderActive"] == true {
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
                        if candidates.iter().any(|name| embedded.contains_key(name)) {
                            continue;
                        }
                        for candidate in candidates {
                            installed_fonts.resolve(&candidate, &mut embedded);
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
                                    None,
                                    fonts,
                                );
                            }
                        };
                    if let Some(alias) = s["textFont"].as_str() {
                        resolve_family(
                            alias,
                            &s["defaultStyle"],
                            &mut installed_fonts,
                            &mut embedded,
                        );
                    }
                    if let Some(spans) = s["richValue"].as_array() {
                        for span in spans {
                            let span_state = json!({"richRenderActive":true,"richValue":[span],"defaultStyle":s["defaultStyle"]});
                            let candidates = appearance::rich_font_candidates(&span_state);
                            if !candidates.iter().any(|name| embedded.contains_key(name)) {
                                if let Some(alias) = candidates.first() {
                                    resolve_family(
                                        alias,
                                        span,
                                        &mut installed_fonts,
                                        &mut embedded,
                                    );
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
                    for span in spans {
                        let text = span["text"].as_str().unwrap_or("");
                        let span_state = json!({"richRenderActive":true,"richValue":[span],"defaultStyle":s["defaultStyle"]});
                        let candidates = appearance::rich_font_candidates(&span_state);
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
                            asset.bytes.clone(),
                            &format!("MPMB{}", asset.font_name),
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
                        fallback_bytes,
                        "MPMBDejaVuSans",
                    )?);
                }
                let default_metrics = field_style::widget_font(&doc, w.id)?
                    .and_then(|name| embedded.get(&name).map(|font| font.metrics));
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
                let ap=doc.add_object(Stream::new(dictionary!{"Type"=>"XObject","Subtype"=>"Form","BBox"=>vec![0.into(),0.into(),width.into(),height.into()],"Resources"=>dictionary!{"Font"=>font_resources}},content));
                doc.get_dictionary_mut(w.id)?
                    .set("AP", dictionary! {"N"=>ap});
            }
        }
        if let Some(bookmarks) = state.get("__bookmarks") {
            bookmark_tree::project(&mut doc, None, bookmarks)?;
        }
        doc.prune_objects();
        for object in doc.objects.values_mut() {
            if let Object::Stream(stream) = object {
                if stream.allows_compression && !stream.dict.has(b"Filter") {
                    stream.compress()?;
                }
            }
        }
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes)?;
        Ok(bytes)
    }
    pub fn save_new(&self, state: &Value, path: &Path) -> Result<()> {
        // Refuse overwrites, including originals, aliases, and existing generated outputs.
        if path.exists() {
            bail!("save requires a new disposable path");
        }
        // Persistent saves use a compact full rewrite so cleared values are never
        // retained in prior PDF revisions and repeated saves do not grow unboundedly.
        let bytes = self.project_full(state)?;
        write_bytes_atomic_new(&bytes, path, |file, data| {
            use std::io::Write;
            file.write_all(data)?;
            file.sync_all()?;
            Ok(())
        })
    }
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
    let publish_res = publish_new_file(&tmp, path, bytes);
    let _ = std::fs::remove_file(&tmp);
    publish_res?;
    if let Ok(dir) = std::fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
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

fn publish_new_file(tmp: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    match std::fs::hard_link(tmp, path) {
        Ok(()) => Ok(()),
        Err(err) if is_hard_link_unsupported(&err) => create_new_fallback(path, bytes),
        Err(err) => Err(err).context("save requires a new disposable path"),
    }
}

fn create_new_fallback(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut dst = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .context("save requires a new disposable path")?;
    if let Err(err) = dst.write_all(bytes).and_then(|_| dst.sync_all()) {
        drop(dst);
        let _ = std::fs::remove_file(path);
        return Err(err).context("failed to write new PDF");
    }
    Ok(())
}

fn update_action(doc: &mut Document, id: ObjectId, key: &str, code: &str) -> Result<()> {
    let mut aa = doc
        .get_dictionary(id)?
        .get(b"AA")
        .ok()
        .and_then(|v| resolved(doc, v).ok())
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

fn update_action_incremental(
    source: &Document,
    delta: &mut Document,
    id: ObjectId,
    key: &str,
    code: &str,
) -> Result<()> {
    let mut aa = delta
        .get_dictionary(id)
        .ok()
        .and_then(|d| d.get(b"AA").ok())
        .and_then(|v| resolved(delta, v).or_else(|_| resolved(source, v)).ok())
        .and_then(|v| v.as_dict().ok())
        .cloned()
        .unwrap_or_default();
    if code.is_empty() {
        aa.remove(key.as_bytes());
    } else {
        aa.set(key, dictionary! {"S"=>"JavaScript","JS"=>pdf_string(code)});
    }
    delta.get_dictionary_mut(id)?.set("AA", aa);
    Ok(())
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
            templates: BTreeMap::new(),
            cache: Default::default(),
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
            templates: BTreeMap::new(),
            cache: Default::default(),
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
            templates: BTreeMap::new(),
            cache: Default::default(),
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
                Object::string_literal("a"),
                Object::string_literal("b"),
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
        rt.eval("getField('Tags').currentValueIndices = [0, 1]")
            .unwrap();
        assert_eq!(
            rt.eval("getField('Tags').value").unwrap(),
            json!(["a", "b"])
        );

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
        assert_eq!(decoded_v, vec!["a", "b"]);
        let i_arr = saved_dict
            .get(b"I")
            .unwrap()
            .as_array()
            .expect("/I must be a PDF array");
        let decoded_i: Vec<i64> = i_arr.iter().map(|o| o.as_i64().unwrap()).collect();
        assert_eq!(decoded_i, vec![0, 1]);

        // Reopen into fresh runtime and confirm round-trip fidelity.
        let reopened = std::sync::Arc::new(Pdf::open(&saved).unwrap());
        assert_eq!(reopened.fields["Tags"].value, json!(["a", "b"]));
        let rt2 =
            crate::runtime::Runtime::new(&reopened, vec![], vec![], false, None, None).unwrap();
        assert_eq!(
            rt2.eval("getField('Tags').currentValueIndices").unwrap(),
            json!([0, 1])
        );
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
        let target = dir.join("out.pdf");

        create_new_fallback(&target, b"%PDF-1.7\n").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"%PDF-1.7\n");
        // Must never overwrite an existing file.
        assert!(create_new_fallback(&target, b"overwrite").is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"%PDF-1.7\n");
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
    fn incremental_projection_clears_single_choice_index_updates_inset_and_verifies_font_identity()
    {
        let mut doc = Document::with_version("1.7");
        let page = doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        let pages = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page.into()],
            "Count" => 1,
        });
        doc.get_dictionary_mut(page).unwrap().set("Parent", pages);

        // Add an incompatible Type0 font named MPMBDejaVuSans with non-Identity-H encoding.
        let fake_stream = doc.add_object(Stream::new(dictionary! {}, b"not-a-ttf".to_vec()));
        let fake_desc = doc.add_object(dictionary! {
            "Type" => "FontDescriptor", "FontName" => "MPMBDejaVuSans", "FontFile2" => fake_stream,
        });
        let fake_cid = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "CIDFontType2", "BaseFont" => "MPMBDejaVuSans",
            "FontDescriptor" => fake_desc,
        });
        let fake_type0 = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type0", "BaseFont" => "MPMBDejaVuSans",
            "Encoding" => "WinAnsiEncoding",
            "DescendantFonts" => vec![fake_cid.into()],
        });

        let choice = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => "Ch", "Ff" => 131072,
            "T" => Object::string_literal("Pick"),
            "Opt" => vec![Object::string_literal("A"), Object::string_literal("B")],
            "V" => Object::string_literal("A"),
            "I" => vec![Object::Integer(0)],
            "Rect" => vec![10.into(), 700.into(), 120.into(), 720.into()],
            "P" => page, "F" => 4,
        });
        let note = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => "Tx",
            "T" => Object::string_literal("Note"),
            "V" => Object::string_literal("Initial"),
            "BS" => dictionary! { "W" => 1, "S" => "S" },
            "Rect" => vec![10.into(), 650.into(), 120.into(), 670.into()],
            "P" => page, "F" => 4,
        });
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", vec![choice.into(), note.into()]);
        let form = doc.add_object(dictionary! {
            "Fields" => vec![choice.into(), note.into()],
        });
        let root = doc.add_object(dictionary! {
            "Type" => "Catalog", "Pages" => pages, "AcroForm" => form,
        });
        doc.trailer.set("Root", root);

        let dir = std::env::temp_dir().join(format!("mpmb-inc-regress-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src_path = dir.join("src.pdf");
        let out_path = dir.join("out.pdf");
        doc.save(&src_path).unwrap();

        let pdf = Pdf::open(&src_path).unwrap();
        // Incompatible non-Identity-H font must not be reused.
        let fallback_bytes = installed_fonts::fallback_bytes().unwrap();
        assert_ne!(
            pdf.existing_unicode_font_in_base("MPMBDejaVuSans", &fallback_bytes),
            Some(fake_type0)
        );

        let bordered_state = json!({
            "__structure": [],
            "__order": [],
            "Pick": {
                "value": "A",
                "formatted": "A",
                "items": ["A", "B"],
                "readonly": false,
                "display": 0
            },
            "Note": {
                "value": "Updated",
                "formatted": "Updated",
                "lineWidth": 1.0,
                "borderStyle": "solid",
                "readonly": false,
                "display": 0
            }
        });
        let bordered_bytes = pdf.project(&bordered_state).unwrap();
        let bordered_doc = Document::load_mem(&bordered_bytes).unwrap();

        let state = json!({
            "__structure": [],
            "__order": [],
            "Pick": {
                "value": "B",
                "formatted": "B",
                "items": ["A", "B"],
                "readonly": false,
                "display": 0
            },
            "Note": {
                "value": "Updated",
                "formatted": "Updated",
                "lineWidth": 0.0,
                "borderStyle": "solid",
                "readonly": false,
                "display": 0
            }
        });
        let projected_bytes = pdf.project(&state).unwrap();
        let reopened = Document::load_mem(&projected_bytes).unwrap();
        // Also ensure save_new (full rewrite) does not leave cleared original values in output bytes.
        let cleared_state = json!({
            "__structure": [],
            "__order": [],
            "Pick": {
                "value": "B",
                "formatted": "B",
                "items": ["A", "B"],
                "readonly": false,
                "display": 0
            },
            "Note": {
                "value": "",
                "formatted": "",
                "lineWidth": 0.0,
                "borderStyle": "solid",
                "readonly": false,
                "display": 0
            }
        });
        pdf.save_new(&cleared_state, &out_path).unwrap();
        let saved_bytes = std::fs::read(&out_path).unwrap();
        assert!(
            !saved_bytes
                .windows(b"Initial".len())
                .any(|w| w == b"Initial"),
            "persistent save_new must not retain cleared original field values in prior revisions"
        );
        // Single-selection choice edit with unchanged /Opt must clear stale /I.
        let pick_dict = reopened.get_dictionary(choice).unwrap();
        assert_eq!(text(&reopened, pick_dict.get(b"V").unwrap()), "B");
        assert!(
            !pick_dict.has(b"I"),
            "stale /I must be removed on single-selection choice edit"
        );
        // Updated /BS /W 0 must produce borderless inset in the generated /AP /N Tm matrix.
        let extract_tm_x = |doc: &Document, id: ObjectId| -> f32 {
            let dict = doc.get_dictionary(id).unwrap();
            let ap_ref = dict
                .get(b"AP")
                .unwrap()
                .as_dict()
                .unwrap()
                .get(b"N")
                .unwrap()
                .as_reference()
                .unwrap();
            let stream = doc.get_object(ap_ref).unwrap().as_stream().unwrap();
            let bytes = stream
                .decompressed_content()
                .unwrap_or_else(|_| stream.content.clone());
            let content = String::from_utf8_lossy(&bytes);
            let marker = "1 0 0 1 ";
            let start = content
                .find(marker)
                .unwrap_or_else(|| panic!("expected Tm matrix in AP stream, got:\n{content}"))
                + marker.len();
            let x_str = content[start..]
                .split_whitespace()
                .next()
                .expect("Tm x translation");
            x_str.parse::<f32>().expect("numeric Tm x translation")
        };
        let bordered_inset = field_style::plain_text_inset(&bordered_doc, note).unwrap();
        let borderless_inset = field_style::plain_text_inset(&reopened, note).unwrap();
        assert!(bordered_inset > borderless_inset);
        assert_eq!(borderless_inset, 0.0);
        let bordered_tm_x = extract_tm_x(&bordered_doc, note);
        let borderless_tm_x = extract_tm_x(&reopened, note);
        assert!(
            (bordered_tm_x - bordered_inset).abs() < 1e-3,
            "bordered Tm x ({bordered_tm_x}) must match bordered inset ({bordered_inset})"
        );
        assert!(
            (borderless_tm_x - borderless_inset).abs() < 1e-3,
            "borderless Tm x ({borderless_tm_x}) must match borderless inset ({borderless_inset})"
        );
        assert!(
            bordered_tm_x > borderless_tm_x,
            "bordered Tm x ({bordered_tm_x}) must exceed borderless Tm x ({borderless_tm_x})"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prefixed_pdf_falls_back_to_full_projection_and_strict_reopens() {
        let mut doc = Document::with_version("1.7");
        let page = doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        let pages = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page.into()],
            "Count" => 1,
        });
        doc.get_dictionary_mut(page).unwrap().set("Parent", pages);
        let field = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => Object::string_literal("Hero"),
            "V" => Object::string_literal("SECRET-PII-9999"),
            "Rect" => vec![10.into(), 700.into(), 120.into(), 720.into()],
            "P" => page,
            "F" => 4,
        });
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", vec![field.into()]);
        let form = doc.add_object(dictionary! {
            "Fields" => vec![field.into()],
        });
        let root = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages,
            "AcroForm" => form,
        });
        doc.trailer.set("Root", root);

        let mut pdf_bytes = Vec::new();
        doc.save_to(&mut pdf_bytes).unwrap();
        let mut prefixed = b"LEADING-JUNK-PREFIX\n".to_vec();
        prefixed.extend_from_slice(&pdf_bytes);

        let dir = std::env::temp_dir().join(format!("mpmb-prefixed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src_path = dir.join("prefixed.pdf");
        let out_path = dir.join("saved.pdf");
        std::fs::write(&src_path, &prefixed).unwrap();

        let pdf = Pdf::open(&src_path).unwrap();
        let state = json!({
            "__structure": [],
            "__order": [],
            "Hero": {
                "value": "Redacted",
                "formatted": "Redacted",
                "readonly": false,
                "display": 0
            }
        });
        // Disposable projection must fall back cleanly and strict-reopen without offset corruption.
        let projected = pdf.project(&state).unwrap();
        let reopened_mem = Document::load_mem_with_options(
            &projected,
            lopdf::LoadOptions {
                strict: true,
                ..Default::default()
            },
        )
        .expect("projected prefixed PDF must strict-reopen");
        assert_eq!(
            text(
                &reopened_mem,
                reopened_mem
                    .get_dictionary(field)
                    .unwrap()
                    .get(b"V")
                    .unwrap()
            ),
            "Redacted"
        );
        // Persistent save_new must also strict-reopen and drop the cleared original secret.
        pdf.save_new(&state, &out_path).unwrap();
        let saved_bytes = std::fs::read(&out_path).unwrap();
        assert!(
            !saved_bytes
                .windows(b"SECRET-PII-9999".len())
                .any(|w| w == b"SECRET-PII-9999"),
            "saved PDF must not retain cleared secret value"
        );
        let reopened = Pdf::open(&out_path).unwrap();
        assert_eq!(reopened.fields["Hero"].value, json!("Redacted"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leaf_aa_dictionary_replaces_inherited_parent_aa_dictionary() {
        let mut doc = Document::new();
        let child = doc.add_object(dictionary! {
            "Subtype" => "Widget",
            "T" => Object::string_literal("Child"),
            "AA" => dictionary! {
                "F" => dictionary! {"S" => "JavaScript", "JS" => Object::string_literal("event.value='fmt';")}
            },
            "Rect" => vec![0.into(), 0.into(), 50.into(), 20.into()],
            "F" => 4,
        });
        let parent = doc.add_object(dictionary! {
            "FT" => "Tx",
            "T" => Object::string_literal("Parent"),
            "AA" => dictionary! {
                "V" => dictionary! {"S" => "JavaScript", "JS" => Object::string_literal("event.rc=false;")}
            },
            "Kids" => vec![Object::Reference(child)],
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
        let child_field = &fields["Parent.Child"];
        assert_eq!(
            child_field.actions.get("F").map(String::as_str),
            Some("event.value='fmt';")
        );
        assert!(
            !child_field.actions.contains_key("V"),
            "child /AA must replace parent /AA rather than merging inherited actions"
        );
    }

    #[test]
    fn incremental_projection_materializes_missing_widget_f_flag_for_printing() {
        let mut doc = Document::with_version("1.7");
        let page = doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        let pages = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page.into()],
            "Count" => 1,
        });
        doc.get_dictionary_mut(page).unwrap().set("Parent", pages);
        // Intentionally omit /F, set direct /F null, and set indirect /F -> null.
        let field = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => Object::string_literal("NoFlag"),
            "V" => Object::string_literal("Printed"),
            "Rect" => vec![10.into(), 700.into(), 120.into(), 720.into()],
            "P" => page,
        });
        let field_direct_null = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => Object::string_literal("DirectNullFlag"),
            "V" => Object::string_literal("Printed"),
            "Rect" => vec![10.into(), 670.into(), 120.into(), 690.into()],
            "P" => page,
            "F" => Object::Null,
        });
        let null_obj = doc.add_object(Object::Null);
        let field_indirect_null = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => Object::string_literal("IndirectNullFlag"),
            "V" => Object::string_literal("Printed"),
            "Rect" => vec![10.into(), 640.into(), 120.into(), 660.into()],
            "P" => page,
            "F" => Object::Reference(null_obj),
        });
        doc.get_dictionary_mut(page).unwrap().set(
            "Annots",
            vec![
                field.into(),
                field_direct_null.into(),
                field_indirect_null.into(),
            ],
        );
        let form = doc.add_object(dictionary! {
            "Fields" => vec![
                field.into(),
                field_direct_null.into(),
                field_indirect_null.into(),
            ],
        });
        let root = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages,
            "AcroForm" => form,
        });
        doc.trailer.set("Root", root);

        let dir = std::env::temp_dir().join(format!("mpmb-missing-f-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.pdf");
        doc.save(&src).unwrap();

        let pdf = std::sync::Arc::new(Pdf::open(&src).unwrap());
        let rt = crate::runtime::Runtime::new(&pdf, vec![], vec![], false, None, None).unwrap();
        let snap = rt.snapshot().unwrap();
        for name in ["NoFlag", "DirectNullFlag", "IndirectNullFlag"] {
            assert_eq!(
                snap[name],
                json!({ "value": "Printed" }),
                "untouched plain field {name} must exercise compact Runtime snapshot path"
            );
        }
        // Both incremental projection and persistent full save must materialize /F 4.
        let projected = pdf.project(&snap).unwrap();
        let reopened_inc = Document::load_mem(&projected).unwrap();
        let saved = dir.join("saved.pdf");
        pdf.save_new(&snap, &saved).unwrap();
        let reopened_full = Document::load(&saved).unwrap();
        for (label, id) in [
            ("omitted /F", field),
            ("direct /F null", field_direct_null),
            ("indirect /F null", field_indirect_null),
        ] {
            assert_eq!(
                reopened_inc
                    .get_dictionary(id)
                    .unwrap()
                    .get(b"F")
                    .unwrap()
                    .as_i64()
                    .unwrap(),
                4,
                "incremental projection must materialize /F 4 for {label}"
            );
            assert_eq!(
                reopened_full
                    .get_dictionary(id)
                    .unwrap()
                    .get(b"F")
                    .unwrap()
                    .as_i64()
                    .unwrap(),
                4,
                "persistent full save must materialize /F 4 for {label}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compact_snapshot_preserves_mixed_widget_visibility_in_both_orders() {
        for hidden_first in [true, false] {
            let mut doc = Document::with_version("1.7");
            let page = doc.add_object(dictionary! {
                "Type" => "Page",
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            });
            let pages = doc.add_object(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page.into()],
                "Count" => 1,
            });
            doc.get_dictionary_mut(page).unwrap().set("Parent", pages);
            let w_hidden = doc.add_object(dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "Rect" => vec![10.into(), 700.into(), 60.into(), 720.into()],
                "P" => page,
                "F" => 6,
            });
            let w_missing_f = doc.add_object(dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "Rect" => vec![70.into(), 700.into(), 120.into(), 720.into()],
                "P" => page,
            });
            let kids = if hidden_first {
                vec![w_hidden.into(), w_missing_f.into()]
            } else {
                vec![w_missing_f.into(), w_hidden.into()]
            };
            let parent = doc.add_object(dictionary! {
                "FT" => "Tx",
                "T" => Object::string_literal("Mixed"),
                "V" => Object::string_literal("Keep"),
                "Kids" => kids.clone(),
            });
            doc.get_dictionary_mut(w_hidden)
                .unwrap()
                .set("Parent", parent);
            doc.get_dictionary_mut(w_missing_f)
                .unwrap()
                .set("Parent", parent);
            doc.get_dictionary_mut(page).unwrap().set("Annots", kids);
            let form = doc.add_object(dictionary! {
                "Fields" => vec![parent.into()],
            });
            let root = doc.add_object(dictionary! {
                "Type" => "Catalog",
                "Pages" => pages,
                "AcroForm" => form,
            });
            doc.trailer.set("Root", root);

            let dir = std::env::temp_dir().join(format!(
                "mpmb-mixed-vis-{}-{}",
                std::process::id(),
                hidden_first
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let src = dir.join("src.pdf");
            let saved = dir.join("saved.pdf");
            doc.save(&src).unwrap();

            let pdf = std::sync::Arc::new(Pdf::open(&src).unwrap());
            let rt = crate::runtime::Runtime::new(&pdf, vec![], vec![], false, None, None).unwrap();
            let snap = rt.snapshot().unwrap();
            assert_eq!(snap["Mixed"], json!({ "value": "Keep" }));

            let projected = pdf.project(&snap).unwrap();
            let inc_doc = Document::load_mem(&projected).unwrap();
            assert_eq!(
                inc_doc
                    .get_dictionary(w_hidden)
                    .unwrap()
                    .get(b"F")
                    .unwrap()
                    .as_i64()
                    .unwrap(),
                6,
                "incremental projection must keep hidden widget /F 6 (hidden_first={hidden_first})"
            );
            assert_eq!(
                inc_doc
                    .get_dictionary(w_missing_f)
                    .unwrap()
                    .get(b"F")
                    .unwrap()
                    .as_i64()
                    .unwrap(),
                4,
                "incremental projection must materialize missing /F 4 (hidden_first={hidden_first})"
            );

            pdf.save_new(&snap, &saved).unwrap();
            let full_doc = Document::load(&saved).unwrap();
            assert_eq!(
                full_doc
                    .get_dictionary(w_hidden)
                    .unwrap()
                    .get(b"F")
                    .unwrap()
                    .as_i64()
                    .unwrap(),
                6,
                "full save must keep hidden widget /F 6 (hidden_first={hidden_first})"
            );
            assert_eq!(
                full_doc
                    .get_dictionary(w_missing_f)
                    .unwrap()
                    .get(b"F")
                    .unwrap()
                    .as_i64()
                    .unwrap(),
                4,
                "full save must materialize missing /F 4 (hidden_first={hidden_first})"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn full_save_prunes_indirect_cleared_values_and_superseded_appearances() {
        let mut doc = Document::with_version("1.7");
        let page = doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        let pages = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page.into()],
            "Count" => 1,
        });
        doc.get_dictionary_mut(page).unwrap().set("Parent", pages);
        let indirect_secret = doc.add_object(Object::string_literal("INDIRECT-SECRET-7777"));
        let field = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => Object::string_literal("Secret"),
            "V" => Object::Reference(indirect_secret),
            "Rect" => vec![10.into(), 700.into(), 120.into(), 720.into()],
            "P" => page,
            "F" => 4,
        });
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", vec![field.into()]);
        let form = doc.add_object(dictionary! {
            "Fields" => vec![field.into()],
        });
        let root = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages,
            "AcroForm" => form,
        });
        doc.trailer.set("Root", root);

        let dir = std::env::temp_dir().join(format!("mpmb-prune-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.pdf");
        doc.save(&src).unwrap();

        // 1. Clearing an indirect /V must prune the unreachable object from saved bytes.
        let pdf0 = Pdf::open(&src).unwrap();
        let save1 = dir.join("save1.pdf");
        let state1 = json!({
            "__structure": [],
            "__order": [],
            "Secret": {
                "value": "",
                "formatted": "",
                "readonly": false,
                "display": 0
            }
        });
        pdf0.save_new(&state1, &save1).unwrap();
        let bytes1 = std::fs::read(&save1).unwrap();
        assert!(
            !bytes1
                .windows(b"INDIRECT-SECRET-7777".len())
                .any(|w| w == b"INDIRECT-SECRET-7777"),
            "cleared indirect /V must be pruned from persistent save"
        );

        // 2. Repeated edited saves must not accumulate unreachable /AP stream objects.
        let save2 = dir.join("save2.pdf");
        let save3 = dir.join("save3.pdf");
        let pdf1 = Pdf::open(&save1).unwrap();
        let state2 = json!({
            "__structure": [],
            "__order": [],
            "Secret": {
                "value": "Edit Two",
                "formatted": "Edit Two",
                "readonly": false,
                "display": 0
            }
        });
        pdf1.save_new(&state2, &save2).unwrap();
        let count2 = Document::load(&save2).unwrap().objects.len();

        let pdf2 = Pdf::open(&save2).unwrap();
        let state3 = json!({
            "__structure": [],
            "__order": [],
            "Secret": {
                "value": "Edit Three",
                "formatted": "Edit Three",
                "readonly": false,
                "display": 0
            }
        });
        pdf2.save_new(&state3, &save3).unwrap();
        let count3 = Document::load(&save3).unwrap().objects.len();
        assert_eq!(
            count3, count2,
            "repeated edited saves must prune superseded appearance streams instead of growing object count"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn indirect_widget_f_flag_preserved_across_incremental_and_full_projection() {
        let mut doc = Document::with_version("1.7");
        let page = doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        let pages = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page.into()],
            "Count" => 1,
        });
        doc.get_dictionary_mut(page).unwrap().set("Parent", pages);
        let indirect_flags = doc.add_object(Object::Integer(6));
        let field = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => Object::string_literal("HiddenIndirect"),
            "V" => Object::string_literal("old"),
            "Rect" => vec![10.into(), 700.into(), 120.into(), 720.into()],
            "P" => page,
            "F" => Object::Reference(indirect_flags),
        });
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", vec![field.into()]);
        let form = doc.add_object(dictionary! {
            "Fields" => vec![field.into()],
        });
        let root = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages,
            "AcroForm" => form,
        });
        doc.trailer.set("Root", root);

        let dir = std::env::temp_dir().join(format!("mpmb-indirect-f-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.pdf");
        let saved = dir.join("saved.pdf");
        doc.save(&src).unwrap();

        let pdf = std::sync::Arc::new(Pdf::open(&src).unwrap());
        assert_eq!(pdf.fields["HiddenIndirect"].widgets[0].flags, 6);
        let rt = crate::runtime::Runtime::new(&pdf, vec![], vec![], false, None, None).unwrap();
        rt.user_edit("HiddenIndirect", &json!("new")).unwrap();
        let snap = rt.snapshot().unwrap();

        let inc_bytes = pdf.project(&snap).unwrap();
        let inc_pdf = Pdf::open_bytes(dir.join("inc.pdf"), &inc_bytes).unwrap();
        assert_eq!(inc_pdf.fields["HiddenIndirect"].widgets[0].flags, 6);
        assert_eq!(inc_pdf.fields["HiddenIndirect"].value, json!("new"));

        pdf.save_new(&snap, &saved).unwrap();
        let full_pdf = Pdf::open(&saved).unwrap();
        assert_eq!(full_pdf.fields["HiddenIndirect"].widgets[0].flags, 6);
        assert_eq!(full_pdf.fields["HiddenIndirect"].value, json!("new"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
