//! Embedded TrueType assets, including Type0 faces in saved appearances.
use super::{appearance::RichFontMetrics, resolved, EmbeddedFont};
use anyhow::Result;
use lopdf::{Dictionary, Document, Object, ObjectId};
use rayon::prelude::*;
use sha2::{Digest, Sha256};
#[cfg(test)]
use std::collections::BTreeMap;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

#[derive(Clone)]
struct CachedParsedFont {
    bytes: Arc<Vec<u8>>,
    parsed_ps_name: Option<String>,
    fallback_bbox_height: f32,
    base_metrics: RichFontMetrics,
}

type ParsedFontCacheMap = HashMap<[u8; 32], Option<CachedParsedFont>>;

static PARSED_FONT_CACHE: LazyLock<Mutex<ParsedFontCacheMap>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
const MAX_CACHED_FONTS: usize = 128;

fn hash_pdf_object(hasher: &mut Sha256, obj: &Object) {
    match obj {
        Object::Null => hasher.update(b"0"),
        Object::Boolean(v) => {
            hasher.update(b"B");
            hasher.update([u8::from(*v)]);
        }
        Object::Integer(v) => {
            hasher.update(b"I");
            hasher.update(v.to_le_bytes());
        }
        Object::Real(v) => {
            hasher.update(b"R");
            hasher.update(v.to_bits().to_le_bytes());
        }
        Object::Name(bytes) => {
            hasher.update(b"N");
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(bytes);
        }
        Object::String(bytes, _) => {
            hasher.update(b"S");
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(bytes);
        }
        Object::Array(items) => {
            hasher.update(b"A");
            hasher.update((items.len() as u64).to_le_bytes());
            for item in items {
                hash_pdf_object(hasher, item);
            }
        }
        Object::Dictionary(dict) => {
            hasher.update(b"D");
            hasher.update((dict.len() as u64).to_le_bytes());
            for (k, v) in dict {
                hasher.update((k.len() as u64).to_le_bytes());
                hasher.update(k);
                hash_pdf_object(hasher, v);
            }
        }
        Object::Reference((id, gen)) => {
            hasher.update(b"P");
            hasher.update(id.to_le_bytes());
            hasher.update(gen.to_le_bytes());
        }
        Object::Stream(stream) => {
            hasher.update(b"X");
            hasher.update((stream.content.len() as u64).to_le_bytes());
            hasher.update(&stream.content);
        }
    }
}

fn load_parsed_font(stream: &lopdf::Stream) -> Result<Option<CachedParsedFont>> {
    let filtered = stream.dict.has(b"Filter");
    let mut hasher = Sha256::new();
    hasher.update((stream.content.len() as u64).to_le_bytes());
    hasher.update(&stream.content);
    hasher.update([u8::from(filtered)]);
    if filtered {
        if let Ok(filter_obj) = stream.dict.get(b"Filter") {
            hasher.update(b"F");
            hash_pdf_object(&mut hasher, filter_obj);
        }
        if let Ok(parms_obj) = stream.dict.get(b"DecodeParms") {
            hasher.update(b"P");
            hash_pdf_object(&mut hasher, parms_obj);
        }
    }
    let cache_key: [u8; 32] = hasher.finalize().into();
    if let Some(hit) = PARSED_FONT_CACHE.lock().unwrap().get(&cache_key).cloned() {
        return Ok(hit);
    }
    let bytes = Arc::new(if filtered {
        stream.decompressed_content()?
    } else {
        stream.content.clone()
    });
    let parsed = if let Ok(face) = ttf_parser::Face::parse(&bytes, 0) {
        let parsed_ps_name = face
            .names()
            .into_iter()
            .filter(|entry| entry.name_id == ttf_parser::name_id::POST_SCRIPT_NAME)
            .find_map(|entry| entry.to_string());
        let bbox = face.global_bounding_box();
        let fallback_bbox_height =
            (f32::from(bbox.y_max) - f32::from(bbox.y_min)) / f32::from(face.units_per_em());
        let base_metrics = RichFontMetrics::from_face(&face, Some(fallback_bbox_height));
        Some(CachedParsedFont {
            bytes,
            parsed_ps_name,
            fallback_bbox_height,
            base_metrics,
        })
    } else {
        None
    };
    let mut cache = PARSED_FONT_CACHE.lock().unwrap();
    if cache.len() >= MAX_CACHED_FONTS {
        cache.clear();
    }
    cache.insert(cache_key, parsed.clone());
    Ok(parsed)
}

fn read(
    doc: &Document,
    font: &Dictionary,
    resource_name: Option<String>,
    stream_cache: &mut HashMap<ObjectId, Option<CachedParsedFont>>,
) -> Result<Option<EmbeddedFont>> {
    let font = if font.has(b"FontDescriptor") {
        font
    } else {
        let Some(descendant) = font
            .get(b"DescendantFonts")
            .ok()
            .and_then(|value| resolved(doc, value).ok())
            .and_then(|value| value.as_array().ok())
            .and_then(|values| values.first())
            .and_then(|value| resolved(doc, value).ok())
            .and_then(|value| value.as_dict().ok())
        else {
            return Ok(None);
        };
        descendant
    };
    let Some(descriptor) = font
        .get(b"FontDescriptor")
        .ok()
        .and_then(|value| resolved(doc, value).ok())
        .and_then(|value| value.as_dict().ok())
    else {
        return Ok(None);
    };
    let Ok(font_file_ref) = descriptor.get(b"FontFile2") else {
        return Ok(None);
    };
    let stream_id = font_file_ref.as_reference().ok();
    let parsed = if let Some(id) = stream_id {
        if let Some(cached) = stream_cache.get(&id) {
            let Some(parsed) = cached else {
                return Ok(None);
            };
            parsed.clone()
        } else {
            let loaded = resolved(doc, font_file_ref)
                .ok()
                .and_then(|value| value.as_stream().ok())
                .map(load_parsed_font)
                .transpose()?
                .flatten();
            stream_cache.insert(id, loaded.clone());
            let Some(parsed) = loaded else {
                return Ok(None);
            };
            parsed
        }
    } else {
        let Some(stream) = resolved(doc, font_file_ref)
            .ok()
            .and_then(|value| value.as_stream().ok())
        else {
            return Ok(None);
        };
        let Some(parsed) = load_parsed_font(stream)? else {
            return Ok(None);
        };
        parsed
    };
    let Some(font_name) = resource_name.or_else(|| parsed.parsed_ps_name.clone()) else {
        return Ok(None);
    };
    let bbox_height = descriptor
        .get(b"FontBBox")
        .ok()
        .and_then(|value| resolved(doc, value).ok())
        .and_then(|value| value.as_array().ok())
        .and_then(|values| {
            Some((values.get(3)?.as_float().ok()? - values.get(1)?.as_float().ok()?) / 1000.)
        })
        .filter(|value| value.is_finite() && *value > 0.);
    let mut metrics = if let Some(h) = bbox_height {
        if (h - parsed.fallback_bbox_height).abs() <= 1e-6 {
            parsed.base_metrics
        } else if let Ok(face) = ttf_parser::Face::parse(&parsed.bytes, 0) {
            RichFontMetrics::from_face(&face, Some(h))
        } else {
            parsed.base_metrics
        }
    } else {
        parsed.base_metrics
    };
    let metric = |key: &[u8]| {
        descriptor
            .get(key)
            .ok()
            .and_then(|value| resolved(doc, value).ok())
            .and_then(|value| value.as_float().ok())
            .map(|value| value / 1000.)
    };
    if let (Some(ascent), Some(descent)) = (metric(b"Ascent"), metric(b"Descent")) {
        metrics = metrics.with_pdf_vertical_metrics(ascent, descent);
    }
    Ok(Some(EmbeddedFont {
        bytes: parsed.bytes,
        metrics,
        font_name,
    }))
}

fn descriptor_font_file_id(doc: &Document, font: &Dictionary) -> Option<ObjectId> {
    let font = if font.has(b"FontDescriptor") {
        font
    } else {
        font.get(b"DescendantFonts")
            .ok()
            .and_then(|value| resolved(doc, value).ok())
            .and_then(|value| value.as_array().ok())
            .and_then(|values| values.first())
            .and_then(|value| resolved(doc, value).ok())
            .and_then(|value| value.as_dict().ok())?
    };
    let descriptor = font
        .get(b"FontDescriptor")
        .ok()
        .and_then(|value| resolved(doc, value).ok())
        .and_then(|value| value.as_dict().ok())?;
    descriptor.get(b"FontFile2").ok()?.as_reference().ok()
}

fn is_standard_pdf_base_font(name: &str) -> bool {
    matches!(
        name,
        "Helvetica"
            | "Helvetica-Bold"
            | "Helvetica-Oblique"
            | "Helvetica-BoldOblique"
            | "Times-Roman"
            | "Times-Bold"
            | "Times-Italic"
            | "Times-BoldItalic"
            | "Courier"
            | "Courier-Bold"
            | "Courier-Oblique"
            | "Courier-BoldOblique"
            | "Symbol"
            | "ZapfDingbats"
    )
}

/// Lightweight index of embedded fonts in a `Document`, built without
/// decompressing any `FontFile2` streams. Individual fonts are decompressed
/// and parsed on demand when a dirty widget requests them.
pub(super) struct EmbeddedFontIndex {
    dr: HashMap<String, Object>,
    type0_by_hint: HashMap<String, Vec<ObjectId>>,
    unhinted_type0: Vec<ObjectId>,
}

impl EmbeddedFontIndex {
    pub(super) fn build(doc: &Document) -> Result<Self> {
        let mut dr = HashMap::new();
        let form = resolved(doc, doc.catalog()?.get(b"AcroForm")?)?.as_dict()?;
        if let Some(fonts) = form
            .get(b"DR")
            .ok()
            .and_then(|value| resolved(doc, value).ok())
            .and_then(|value| value.as_dict().ok())
            .and_then(|resources| resources.get(b"Font").ok())
            .and_then(|value| resolved(doc, value).ok())
            .and_then(|value| value.as_dict().ok())
        {
            for (key, value) in fonts {
                dr.insert(String::from_utf8_lossy(key).into_owned(), value.clone());
            }
        }
        let mut type0_by_hint: HashMap<String, Vec<ObjectId>> = HashMap::new();
        let mut unhinted_type0 = Vec::new();
        for (&id, object) in &doc.objects {
            let Object::Dictionary(font) = object else {
                continue;
            };
            if font.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Type0".as_slice()) {
                continue;
            }
            let mut is_mpmb_projection_font = false;
            if let Ok(base_font) = font.get(b"BaseFont").and_then(Object::as_name) {
                if base_font.len() > 7
                    && base_font[6] == b'+'
                    && base_font[..6].iter().all(|b| b.is_ascii_uppercase())
                {
                    continue;
                }
                let bf_str = String::from_utf8_lossy(base_font);
                if let Some(stripped) = bf_str.strip_prefix("MPMB") {
                    is_mpmb_projection_font = true;
                    type0_by_hint
                        .entry(stripped.to_owned())
                        .or_default()
                        .push(id);
                }
                type0_by_hint
                    .entry(bf_str.into_owned())
                    .or_default()
                    .push(id);
            }
            // MPMB-prefixed projection Type0 fonts already expose their exact
            // font identity via `/BaseFont` and never need a blind full-doc scan.
            if !is_mpmb_projection_font {
                unhinted_type0.push(id);
            }
        }
        Ok(Self {
            dr,
            type0_by_hint,
            unhinted_type0,
        })
    }

    pub(super) fn resolve(
        &self,
        doc: &Document,
        name: &str,
        scanned_all_type0: &mut bool,
        resolved_cache: &mut HashMap<String, Option<EmbeddedFont>>,
    ) -> Result<Option<EmbeddedFont>> {
        if let Some(hit) = resolved_cache.get(name) {
            return Ok(hit.clone());
        }
        let mut stream_cache = HashMap::new();
        if let Some(val) = self.dr.get(name) {
            let dict = resolved(doc, val)?.as_dict()?;
            let asset = read(doc, dict, Some(name.to_owned()), &mut stream_cache)?;
            if let Some(ref found) = asset {
                resolved_cache.insert(name.to_owned(), Some(found.clone()));
                return Ok(asset);
            }
        }
        if let Some(ids) = self.type0_by_hint.get(name) {
            for &id in ids {
                if let Ok(dict) = doc.get_dictionary(id) {
                    if let Some(asset) = read(doc, dict, None, &mut stream_cache)? {
                        let key = asset.font_name.clone();
                        resolved_cache
                            .entry(key.clone())
                            .or_insert_with(|| Some(asset.clone()));
                        if key == name {
                            return Ok(Some(asset));
                        }
                    }
                }
            }
        }
        if !*scanned_all_type0
            && !self.unhinted_type0.is_empty()
            && !is_standard_pdf_base_font(name)
        {
            *scanned_all_type0 = true;
            // Warm remaining non-subset Type0 FontFile2 streams in parallel.
            let mut unique_streams: HashSet<ObjectId> = HashSet::new();
            for &id in &self.unhinted_type0 {
                if let Ok(dict) = doc.get_dictionary(id) {
                    if let Some(sid) = descriptor_font_file_id(doc, dict) {
                        unique_streams.insert(sid);
                    }
                }
            }
            if unique_streams.len() >= 2 {
                let stream_ids: Vec<ObjectId> = unique_streams.into_iter().collect();
                let _: Result<Vec<_>> = stream_ids
                    .par_iter()
                    .map(|&sid| {
                        if let Ok(Object::Stream(stream)) = doc.get_object(sid) {
                            let _ = load_parsed_font(stream)?;
                        }
                        Ok(())
                    })
                    .collect();
            }
            for &id in &self.unhinted_type0 {
                if let Ok(dict) = doc.get_dictionary(id) {
                    if let Some(asset) = read(doc, dict, None, &mut stream_cache)? {
                        resolved_cache
                            .entry(asset.font_name.clone())
                            .or_insert_with(|| Some(asset));
                    }
                }
            }
            if let Some(hit) = resolved_cache.get(name) {
                return Ok(hit.clone());
            }
        }
        resolved_cache.insert(name.to_owned(), None);
        Ok(None)
    }

    /// Load all `/DR/Font` embedded TrueType faces into `out` so rich-text
    /// family/style matching can find embedded faces regardless of `/DR/Font`
    /// resource alias name (e.g. `F1`/`F2`).
    pub(super) fn load_all_dr(
        &self,
        doc: &Document,
        resolved_cache: &mut HashMap<String, Option<EmbeddedFont>>,
        out: &mut std::collections::BTreeMap<String, EmbeddedFont>,
    ) -> Result<()> {
        let insert_with_ps_name = |out: &mut std::collections::BTreeMap<String, EmbeddedFont>,
                                   alias: &str,
                                   asset: EmbeddedFont| {
            if let Ok(face) = ttf_parser::Face::parse(&asset.bytes, 0) {
                if let Some(ps_name) = face
                    .names()
                    .into_iter()
                    .filter(|entry| entry.name_id == ttf_parser::name_id::POST_SCRIPT_NAME)
                    .find_map(|entry| entry.to_string())
                {
                    if !ps_name.is_empty() && ps_name != alias {
                        out.entry(ps_name).or_insert_with(|| asset.clone());
                    }
                }
            }
            out.insert(alias.to_owned(), asset);
        };
        let mut stream_cache: HashMap<ObjectId, Option<CachedParsedFont>> = HashMap::new();
        for (alias, val) in &self.dr {
            if let Some(hit) = resolved_cache.get(alias) {
                if let Some(asset) = hit {
                    insert_with_ps_name(out, alias, asset.clone());
                }
                continue;
            }
            let dict = resolved(doc, val)?.as_dict()?;
            if let Some(found) = read(doc, dict, Some(alias.clone()), &mut stream_cache)? {
                // Only cache positive `/DR` hits; negative misses must remain
                // uncached so subsequent `resolve()` calls can still recover
                // saved Type0 appearance fonts with the same name.
                resolved_cache.insert(alias.clone(), Some(found.clone()));
                insert_with_ps_name(out, alias, found);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) fn collect(doc: &Document) -> Result<BTreeMap<String, EmbeddedFont>> {
    let mut dr_entries: Vec<(String, &Dictionary)> = Vec::new();
    let mut type0_entries: Vec<&Dictionary> = Vec::new();
    let mut unique_streams: HashSet<ObjectId> = HashSet::new();

    let form = resolved(doc, doc.catalog()?.get(b"AcroForm")?)?.as_dict()?;
    if let Some(fonts) = form
        .get(b"DR")
        .ok()
        .and_then(|value| resolved(doc, value).ok())
        .and_then(|value| value.as_dict().ok())
        .and_then(|resources| resources.get(b"Font").ok())
        .and_then(|value| resolved(doc, value).ok())
        .and_then(|value| value.as_dict().ok())
    {
        for (key, value) in fonts {
            let name = String::from_utf8_lossy(key).into_owned();
            let dict = resolved(doc, value)?.as_dict()?;
            if let Some(sid) = descriptor_font_file_id(doc, dict) {
                unique_streams.insert(sid);
            }
            dr_entries.push((name, dict));
        }
    }
    // Projection fonts are self-contained Type0 resources. Looking only in
    // AcroForm/DR loses their faces when a saved field is edited on a machine
    // without the system font. The font program supplies its real identity;
    // generated AP resource keys (Helv/Rich1/...) are not font family names.
    for object in doc.objects.values() {
        let Object::Dictionary(font) = object else {
            continue;
        };
        if font.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Type0".as_slice()) {
            continue;
        }
        // Skip ISO 32000-1 §9.6.4 subset page fonts (`ABCDEF+Name`): partial
        // subsets belong to static page content, not full editable form faces.
        if let Ok(base_font) = font.get(b"BaseFont").and_then(Object::as_name) {
            if base_font.len() > 7
                && base_font[6] == b'+'
                && base_font[..6].iter().all(|b| b.is_ascii_uppercase())
            {
                continue;
            }
        }
        if let Some(sid) = descriptor_font_file_id(doc, font) {
            unique_streams.insert(sid);
        }
        type0_entries.push(font);
    }

    // Warm the content-addressed parsed-font cache in parallel across all
    // unique FontFile2 streams before assembling per-descriptor metrics.
    if unique_streams.len() >= 2 {
        let stream_ids: Vec<ObjectId> = unique_streams.into_iter().collect();
        let _: Result<Vec<_>> = stream_ids
            .par_iter()
            .map(|&sid| {
                if let Ok(Object::Stream(stream)) = doc.get_object(sid) {
                    let _ = load_parsed_font(stream)?;
                }
                Ok(())
            })
            .collect();
    }

    let mut result = BTreeMap::new();
    let mut stream_cache = HashMap::new();
    for (name, dict) in dr_entries {
        if let Some(asset) = read(doc, dict, Some(name.clone()), &mut stream_cache)? {
            result.insert(name, asset);
        }
    }
    for font in type0_entries {
        if let Some(asset) = read(doc, font, None, &mut stream_cache)? {
            result.entry(asset.font_name.clone()).or_insert(asset);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;
    #[test]
    fn type0_appearance_faces_are_discovered_without_default_resources() {
        let bytes = std::fs::read(crate::pdf::installed_fonts::test_font_path(
            "DejaVuSans-Bold",
        ))
        .unwrap();
        let mut doc = Document::with_version("1.7");
        let form = doc.add_object(dictionary! {"DR"=>dictionary!{"Font"=>dictionary!{}}});
        let root = doc.add_object(dictionary! {"Type"=>"Catalog","AcroForm"=>form});
        doc.trailer.set("Root", root);
        super::super::unicode_font(
            &mut doc,
            Arc::new(bytes.clone()),
            "MPMBDejaVuSans-Bold",
            false,
        )
        .unwrap();
        let fonts = collect(&doc).unwrap();
        let recovered = &fonts["DejaVuSans-Bold"];
        assert_eq!(*recovered.bytes, bytes);
        assert_eq!(recovered.font_name, "DejaVuSans-Bold");
        assert!(ttf_parser::Face::parse(&recovered.bytes, 0)
            .unwrap()
            .glyph_index('W')
            .is_some());
        assert!(!fonts.contains_key("MPMBDejaVuSans-Bold"));
    }

    #[test]
    fn shared_font_file2_stream_preserves_distinct_descriptor_metrics() {
        let bytes = std::fs::read(crate::pdf::installed_fonts::test_font_path(
            "DejaVuSans-Bold",
        ))
        .unwrap();
        let mut doc = Document::with_version("1.7");
        let font_file = doc.add_object(Object::Stream(lopdf::Stream::new(dictionary! {}, bytes)));
        let desc_a = doc.add_object(dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => "DejaVuSans-Bold",
            "FontBBox" => vec![0.into(), (-200).into(), 1000.into(), 800.into()],
            "Ascent" => 800,
            "Descent" => -200,
            "FontFile2" => font_file,
        });
        let desc_b = doc.add_object(dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => "DejaVuSans-Bold",
            "FontBBox" => vec![0.into(), (-400).into(), 1000.into(), 1200.into()],
            "Ascent" => 1200,
            "Descent" => -400,
            "FontFile2" => font_file,
        });
        let font_a = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "TrueType",
            "BaseFont" => "DejaVuSans-Bold",
            "FontDescriptor" => desc_a,
        });
        let font_b = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "TrueType",
            "BaseFont" => "DejaVuSans-Bold",
            "FontDescriptor" => desc_b,
        });
        let form = doc.add_object(dictionary! {
            "DR" => dictionary! { "Font" => dictionary! { "F1" => font_a, "F2" => font_b } }
        });
        let root = doc.add_object(dictionary! { "Type" => "Catalog", "AcroForm" => form });
        doc.trailer.set("Root", root);

        let index = EmbeddedFontIndex::build(&doc).unwrap();
        let mut resolved_cache = HashMap::new();
        let mut out = BTreeMap::new();
        index
            .load_all_dr(&doc, &mut resolved_cache, &mut out)
            .unwrap();
        assert_ne!(out["F1"].metrics, out["F2"].metrics);
        assert!(Arc::ptr_eq(&out["F1"].bytes, &out["F2"].bytes));
    }
}
