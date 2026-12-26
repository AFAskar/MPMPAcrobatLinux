//! Copy-on-write PDF overlay and fast serializer for projection and saving.
//!
//! Avoids deep-cloning immutable source PDF graphs and preserves untouched
//! indirect objects via verified raw-byte slices when available.
use anyhow::Result;
use lopdf::xref::{Xref, XrefEntry, XrefSection, XrefType};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Read/write PDF object store implemented for both `lopdf::Document` and
/// copy-on-write `OverlayDoc`.
pub(crate) trait PdfStore {
    fn get_object(&self, id: ObjectId) -> lopdf::Result<&Object>;
    fn get_dictionary(&self, id: ObjectId) -> lopdf::Result<&Dictionary>;
    fn get_dictionary_mut(&mut self, id: ObjectId) -> lopdf::Result<&mut Dictionary>;
    fn dereference<'a>(
        &'a self,
        object: &'a Object,
    ) -> lopdf::Result<(Option<ObjectId>, &'a Object)>;
    fn catalog(&self) -> lopdf::Result<&Dictionary>;
    fn catalog_mut(&mut self) -> lopdf::Result<&mut Dictionary>;
    fn add_object<T: Into<Object>>(&mut self, object: T) -> ObjectId;
    fn new_object_id(&mut self) -> ObjectId;
    fn set_object<T: Into<Object>>(&mut self, id: ObjectId, object: T);
    fn trailer(&self) -> &Dictionary;
    fn get_pages(&self) -> BTreeMap<u32, ObjectId>;
}

impl PdfStore for Document {
    fn get_object(&self, id: ObjectId) -> lopdf::Result<&Object> {
        Document::get_object(self, id)
    }
    fn get_dictionary(&self, id: ObjectId) -> lopdf::Result<&Dictionary> {
        Document::get_dictionary(self, id)
    }
    fn get_dictionary_mut(&mut self, id: ObjectId) -> lopdf::Result<&mut Dictionary> {
        Document::get_dictionary_mut(self, id)
    }
    fn dereference<'a>(
        &'a self,
        object: &'a Object,
    ) -> lopdf::Result<(Option<ObjectId>, &'a Object)> {
        Document::dereference(self, object)
    }
    fn catalog(&self) -> lopdf::Result<&Dictionary> {
        Document::catalog(self)
    }
    fn catalog_mut(&mut self) -> lopdf::Result<&mut Dictionary> {
        Document::catalog_mut(self)
    }
    fn add_object<T: Into<Object>>(&mut self, object: T) -> ObjectId {
        Document::add_object(self, object)
    }
    fn new_object_id(&mut self) -> ObjectId {
        Document::new_object_id(self)
    }
    fn set_object<T: Into<Object>>(&mut self, id: ObjectId, object: T) {
        Document::set_object(self, id, object)
    }
    fn trailer(&self) -> &Dictionary {
        &self.trailer
    }
    fn get_pages(&self) -> BTreeMap<u32, ObjectId> {
        Document::get_pages(self)
    }
}

/// Copy-on-write overlay over an immutable base `lopdf::Document`.
/// Reads fall through to `base`; writes clone only the mutated object.
pub(crate) struct OverlayDoc<'a> {
    pub(crate) base: &'a Document,
    pub(crate) objects: BTreeMap<ObjectId, Object>,
    pub(crate) max_id: u32,
}

impl<'a> OverlayDoc<'a> {
    pub(crate) fn new(base: &'a Document) -> Self {
        Self {
            base,
            objects: BTreeMap::new(),
            max_id: base.max_id,
        }
    }

    pub(crate) fn get_object_mut(&mut self, id: ObjectId) -> lopdf::Result<&mut Object> {
        if !self.objects.contains_key(&id) {
            let cloned = self.base.get_object(id)?.clone();
            self.objects.insert(id, cloned);
        }
        self.objects
            .get_mut(&id)
            .ok_or(lopdf::Error::ObjectNotFound(id))
    }

    fn traverse_pages(
        &self,
        node_id: ObjectId,
        page_num: &mut u32,
        out: &mut BTreeMap<u32, ObjectId>,
        seen: &mut std::collections::HashSet<ObjectId>,
    ) {
        if !seen.insert(node_id) {
            return;
        }
        let Ok(dict) = self.get_dictionary(node_id) else {
            return;
        };
        let Ok(kind) = dict.get(b"Type").and_then(Object::as_name) else {
            return;
        };
        if kind == b"Page" {
            *page_num += 1;
            out.insert(*page_num, node_id);
        } else if kind == b"Pages" {
            if let Ok(kids) = dict
                .get(b"Kids")
                .and_then(|v| self.dereference(v).map(|(_, o)| o))
                .and_then(Object::as_array)
            {
                for kid in kids {
                    if let Ok(kid_id) = kid.as_reference() {
                        self.traverse_pages(kid_id, page_num, out, seen);
                    }
                }
            }
        }
    }
}

impl PdfStore for OverlayDoc<'_> {
    fn get_object(&self, id: ObjectId) -> lopdf::Result<&Object> {
        if let Some(obj) = self.objects.get(&id) {
            Ok(obj)
        } else {
            self.base.get_object(id)
        }
    }

    fn get_dictionary(&self, id: ObjectId) -> lopdf::Result<&Dictionary> {
        self.get_object(id)?.as_dict()
    }

    fn get_dictionary_mut(&mut self, id: ObjectId) -> lopdf::Result<&mut Dictionary> {
        self.get_object_mut(id)?.as_dict_mut()
    }

    fn dereference<'b>(
        &'b self,
        object: &'b Object,
    ) -> lopdf::Result<(Option<ObjectId>, &'b Object)> {
        let mut current = object;
        let mut id = None;
        for _ in 0..64 {
            match current {
                Object::Reference(next_id) => {
                    id = Some(*next_id);
                    current = self.get_object(*next_id)?;
                }
                _ => return Ok((id, current)),
            }
        }
        Err(lopdf::Error::ReferenceLimit)
    }

    fn catalog(&self) -> lopdf::Result<&Dictionary> {
        let root = self.base.trailer.get(b"Root")?.as_reference()?;
        self.get_dictionary(root)
    }

    fn catalog_mut(&mut self) -> lopdf::Result<&mut Dictionary> {
        let root = self.base.trailer.get(b"Root")?.as_reference()?;
        self.get_dictionary_mut(root)
    }

    fn add_object<T: Into<Object>>(&mut self, object: T) -> ObjectId {
        self.max_id = self.max_id.saturating_add(1);
        let id = (self.max_id, 0);
        self.objects.insert(id, object.into());
        id
    }

    fn new_object_id(&mut self) -> ObjectId {
        self.max_id = self.max_id.saturating_add(1);
        (self.max_id, 0)
    }

    fn set_object<T: Into<Object>>(&mut self, id: ObjectId, object: T) {
        if id.0 > self.max_id {
            self.max_id = id.0;
        }
        self.objects.insert(id, object.into());
    }

    fn trailer(&self) -> &Dictionary {
        &self.base.trailer
    }

    fn get_pages(&self) -> BTreeMap<u32, ObjectId> {
        if self.objects.is_empty() {
            return self.base.get_pages();
        }
        let mut out = BTreeMap::new();
        let Ok(cat) = self.catalog() else {
            return out;
        };
        let Ok(pages_id) = cat.get(b"Pages").and_then(Object::as_reference) else {
            return out;
        };
        let mut num = 0u32;
        let mut seen = std::collections::HashSet::new();
        self.traverse_pages(pages_id, &mut num, &mut out, &mut seen);
        out
    }
}

fn is_regenerated_on_save(object: &Object) -> bool {
    matches!(
        object.type_name(),
        Ok(name) if name == b"ObjStm" || name == b"XRef" || name == b"Linearized"
    )
}

#[inline]
fn is_pdf_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x00 | 0x0C)
}

#[inline]
fn is_pdf_delim(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

#[inline]
fn is_pdf_boundary(b: u8) -> bool {
    is_pdf_ws(b) || is_pdf_delim(b)
}

fn parse_obj_header_end(
    raw: &[u8],
    start: usize,
    expected_id: u32,
    expected_gen: u16,
) -> Option<usize> {
    let mut i = start;
    while i < raw.len() && is_pdf_ws(raw[i]) {
        i += 1;
    }
    let id_start = i;
    while i < raw.len() && raw[i].is_ascii_digit() {
        i += 1;
    }
    if i == id_start {
        return None;
    }
    let parsed_id: u32 = std::str::from_utf8(&raw[id_start..i]).ok()?.parse().ok()?;
    if parsed_id != expected_id {
        return None;
    }
    if i >= raw.len() || !is_pdf_ws(raw[i]) {
        return None;
    }
    while i < raw.len() && is_pdf_ws(raw[i]) {
        i += 1;
    }
    let gen_start = i;
    while i < raw.len() && raw[i].is_ascii_digit() {
        i += 1;
    }
    if i == gen_start {
        return None;
    }
    let parsed_gen: u16 = std::str::from_utf8(&raw[gen_start..i]).ok()?.parse().ok()?;
    if parsed_gen != expected_gen {
        return None;
    }
    if i >= raw.len() || !is_pdf_ws(raw[i]) {
        return None;
    }
    while i < raw.len() && is_pdf_ws(raw[i]) {
        i += 1;
    }
    if raw.get(i..i + 3) != Some(b"obj") {
        return None;
    }
    i += 3;
    if i < raw.len() && !is_pdf_boundary(raw[i]) {
        return None;
    }
    Some(i)
}

/// Scan PDF tokens from `pos` until top-level keyword `target` (`b"endobj"` or `b"stream"`),
/// skipping string literals, hex strings, and comments accurately.
fn find_keyword_end(raw: &[u8], mut i: usize, limit: usize, target: &[u8]) -> Option<usize> {
    let end = limit.min(raw.len());
    while i < end {
        match raw[i] {
            b'%' => {
                i += 1;
                while i < end && raw[i] != b'\n' && raw[i] != b'\r' {
                    i += 1;
                }
            }
            b'(' => {
                i += 1;
                let mut depth = 1usize;
                while i < end && depth > 0 {
                    match raw[i] {
                        b'\\' => i = (i + 2).min(end),
                        b'(' => {
                            depth += 1;
                            i += 1;
                        }
                        b')' => {
                            depth -= 1;
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }
            }
            b'<' if i + 1 < end && raw[i + 1] != b'<' => {
                i += 1;
                while i < end && raw[i] != b'>' {
                    i += 1;
                }
                if i < end {
                    i += 1;
                }
            }
            b'<' if i + 1 < end && raw[i + 1] == b'<' => i += 2,
            b'>' if i + 1 < end && raw[i + 1] == b'>' => i += 2,
            b'/' => {
                // Consume full PDF name token so names like `/endobj` are never
                // mistaken for structural keywords.
                i += 1;
                while i < end && !is_pdf_boundary(raw[i]) {
                    i += 1;
                }
            }
            b if is_pdf_boundary(b) => i += 1,
            _ => {
                let tok_start = i;
                while i < end && !is_pdf_boundary(raw[i]) {
                    i += 1;
                }
                if &raw[tok_start..i] == target {
                    return Some(i);
                }
            }
        }
    }
    None
}

/// Locate verified raw `(start, end)` byte slices in `raw` for indirect
/// objects recorded as `XrefEntry::Normal` in `doc.reference_table`.
pub(crate) fn index_raw_object_spans(
    doc: &Document,
    raw: &[u8],
) -> HashMap<ObjectId, (usize, usize)> {
    let mut normal: Vec<(usize, ObjectId)> = doc
        .reference_table
        .entries
        .iter()
        .filter_map(|(&id, entry)| match *entry {
            XrefEntry::Normal { offset, generation } => Some((offset as usize, (id, generation))),
            _ => None,
        })
        .collect();
    normal.sort_unstable_by_key(|&(offset, _)| offset);

    let mut spans = HashMap::with_capacity(normal.len());
    for idx in 0..normal.len() {
        let (start, obj_id) = normal[idx];
        let limit = normal
            .get(idx + 1)
            .map(|&(next_off, _)| next_off)
            .unwrap_or(raw.len());
        let Some(obj) = doc.objects.get(&obj_id) else {
            continue;
        };
        if is_regenerated_on_save(obj) {
            continue;
        }
        let Some(body_start) = parse_obj_header_end(raw, start, obj_id.0, obj_id.1) else {
            continue;
        };
        let end = match obj {
            Object::Stream(stream) => {
                let Some(after_stream_kw) = find_keyword_end(raw, body_start, limit, b"stream")
                else {
                    continue;
                };
                // ISO 32000-1 §7.3.8.1: `stream` is followed by CRLF or LF (not lone CR).
                let data_start = if raw.get(after_stream_kw..after_stream_kw + 2) == Some(b"\r\n") {
                    after_stream_kw + 2
                } else if raw.get(after_stream_kw) == Some(&b'\n') {
                    after_stream_kw + 1
                } else {
                    continue;
                };
                let Some(data_end) = data_start.checked_add(stream.content.len()) else {
                    continue;
                };
                if data_end > limit {
                    continue;
                }
                let Some(after_endstream) = find_keyword_end(raw, data_end, limit, b"endstream")
                else {
                    continue;
                };
                let Some(after_endobj) = find_keyword_end(raw, after_endstream, limit, b"endobj")
                else {
                    continue;
                };
                after_endobj
            }
            _ => {
                let Some(after_endobj) = find_keyword_end(raw, body_start, limit, b"endobj") else {
                    continue;
                };
                after_endobj
            }
        };
        if start < end && end <= raw.len() {
            spans.insert(obj_id, (start, end));
        }
    }
    spans
}

const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

#[inline]
fn need_separator(object: &Object) -> bool {
    matches!(
        *object,
        Object::Null
            | Object::Boolean(_)
            | Object::Integer(_)
            | Object::Real(_)
            | Object::Reference(_)
    )
}

#[inline]
fn need_end_separator(object: &Object) -> bool {
    matches!(
        *object,
        Object::Null
            | Object::Boolean(_)
            | Object::Integer(_)
            | Object::Real(_)
            | Object::Name(_)
            | Object::Reference(_)
            | Object::Stream(_)
    )
}

#[inline]
fn push_u32(out: &mut Vec<u8>, v: u32) {
    use std::io::Write;
    let _ = write!(out, "{v}");
}

#[inline]
fn push_i64(out: &mut Vec<u8>, v: i64) {
    use std::io::Write;
    let _ = write!(out, "{v}");
}

#[inline]
fn push_u16(out: &mut Vec<u8>, v: u16) {
    use std::io::Write;
    let _ = write!(out, "{v}");
}

fn write_name(out: &mut Vec<u8>, name: &[u8]) {
    out.push(b'/');
    for &byte in name {
        if !(33..=126).contains(&byte) || b" \t\n\r\x0C()<>[]{}/%#".contains(&byte) {
            out.push(b'#');
            out.push(HEX_UPPER[(byte >> 4) as usize]);
            out.push(HEX_UPPER[(byte & 0x0F) as usize]);
        } else {
            out.push(byte);
        }
    }
}

fn write_string(out: &mut Vec<u8>, text: &[u8], format: StringFormat) {
    match format {
        StringFormat::Literal => {
            // Fast scan: check if any byte needs escaping or parentheses are unbalanced.
            let mut needs_escape = false;
            let mut paren_depth: i32 = 0;
            for &b in text {
                match b {
                    b'\\' | b'\r' => {
                        needs_escape = true;
                        break;
                    }
                    b'(' => paren_depth += 1,
                    b')' => {
                        paren_depth -= 1;
                        if paren_depth < 0 {
                            needs_escape = true;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if paren_depth != 0 {
                needs_escape = true;
            }
            out.push(b'(');
            if !needs_escape {
                out.extend_from_slice(text);
            } else {
                // Single-pass escape: escape `\`, `\r`, and any parentheses.
                out.reserve(text.len() + 8);
                for &b in text {
                    match b {
                        b'\\' | b'(' | b')' => {
                            out.push(b'\\');
                            out.push(b);
                        }
                        b'\r' => {
                            out.extend_from_slice(b"\\r");
                        }
                        _ => out.push(b),
                    }
                }
            }
            out.push(b')');
        }
        StringFormat::Hexadecimal => {
            out.reserve(text.len() * 2 + 2);
            out.push(b'<');
            for &b in text {
                out.push(HEX_UPPER[(b >> 4) as usize]);
                out.push(HEX_UPPER[(b & 0x0F) as usize]);
            }
            out.push(b'>');
        }
    }
}

fn write_dictionary(out: &mut Vec<u8>, dict: &Dictionary) {
    out.extend_from_slice(b"<<");
    for (key, value) in dict {
        write_name(out, key);
        if need_separator(value) {
            out.push(b' ');
        }
        write_object(out, value);
    }
    out.extend_from_slice(b">>");
}

fn write_array(out: &mut Vec<u8>, array: &[Object]) {
    out.push(b'[');
    let mut first = true;
    for item in array {
        if first {
            first = false;
        } else if need_separator(item) {
            out.push(b' ');
        }
        write_object(out, item);
    }
    out.push(b']');
}

fn write_stream(out: &mut Vec<u8>, stream: &Stream) {
    // Ensure /Length matches stream.content.len() even if mutated.
    let stored_len = stream.dict.get(b"Length").and_then(Object::as_i64).ok();
    if stored_len == Some(stream.content.len() as i64) {
        write_dictionary(out, &stream.dict);
    } else {
        out.extend_from_slice(b"<<");
        let mut wrote_len = false;
        for (key, value) in &stream.dict {
            write_name(out, key);
            if key.as_slice() == b"Length" {
                out.push(b' ');
                push_i64(out, stream.content.len() as i64);
                wrote_len = true;
            } else {
                if need_separator(value) {
                    out.push(b' ');
                }
                write_object(out, value);
            }
        }
        if !wrote_len {
            out.extend_from_slice(b"/Length ");
            push_i64(out, stream.content.len() as i64);
        }
        out.extend_from_slice(b">>");
    }
    out.extend_from_slice(b"stream\n");
    out.extend_from_slice(&stream.content);
    out.extend_from_slice(b"\nendstream");
}

pub(crate) fn write_object(out: &mut Vec<u8>, object: &Object) {
    match object {
        Object::Null => out.extend_from_slice(b"null"),
        Object::Boolean(true) => out.extend_from_slice(b"true"),
        Object::Boolean(false) => out.extend_from_slice(b"false"),
        Object::Integer(v) => push_i64(out, *v),
        Object::Real(v) => {
            use std::io::Write;
            let _ = write!(out, "{v}");
        }
        Object::Name(n) => write_name(out, n),
        Object::String(bytes, fmt) => write_string(out, bytes, *fmt),
        Object::Array(items) => write_array(out, items),
        Object::Dictionary(dict) => write_dictionary(out, dict),
        Object::Stream(stream) => write_stream(out, stream),
        Object::Reference(id) => {
            push_u32(out, id.0);
            out.push(b' ');
            push_u16(out, id.1);
            out.extend_from_slice(b" R");
        }
    }
}

pub(crate) fn write_incremental_xref_table_pub(
    out: &mut Vec<u8>,
    xref: &Xref,
    trailer: &mut Dictionary,
    max_id: u32,
) {
    use std::io::Write;
    out.extend_from_slice(b"xref\n");
    let sections = xref_sections(xref);
    for section in &sections {
        let _ = writeln!(out, "{} {}", section.starting_id, section.entries.len());
        for entry in &section.entries {
            match *entry {
                XrefEntry::Normal { offset, generation } => {
                    let _ = writeln!(out, "{offset:010} {generation:05} n ");
                }
                XrefEntry::Free => {
                    out.extend_from_slice(b"0000000000 00000 f \n");
                }
                XrefEntry::UnusableFree => {
                    out.extend_from_slice(b"0000000000 65535 f \n");
                }
                XrefEntry::Compressed { container, index } => {
                    let _ = writeln!(out, "{container:010} {index:05} f ");
                }
            }
        }
    }
    trailer.set("Size", i64::from(max_id) + 1);
    out.extend_from_slice(b"trailer\n");
    write_dictionary(out, trailer);
}

fn write_indirect_object(
    out: &mut Vec<u8>,
    id: u32,
    generation: u16,
    object: &Object,
    xref: &mut Xref,
) {
    let offset = out.len() as u32;
    xref.insert(id, XrefEntry::Normal { offset, generation });
    push_u32(out, id);
    out.push(b' ');
    push_u16(out, generation);
    out.extend_from_slice(b" obj\n");
    if need_separator(object) {
        out.push(b' ');
    }
    write_object(out, object);
    if need_end_separator(object) {
        out.push(b' ');
    }
    out.extend_from_slice(b"\nendobj\n");
}

fn xref_sections(xref: &Xref) -> Vec<XrefSection> {
    let mut sections: Vec<XrefSection> = Vec::new();
    for (&obj_id, entry) in xref.entries.range(1..) {
        match sections.last_mut() {
            Some(section) if section.starting_id + section.entries.len() as u32 == obj_id => {
                section.add_entry(entry.clone());
            }
            _ => {
                let mut section = XrefSection::new(obj_id);
                section.add_entry(entry.clone());
                sections.push(section);
            }
        }
    }
    sections
}

fn write_xref_table(out: &mut Vec<u8>, xref: &Xref, trailer: &mut Dictionary, max_id: u32) {
    use std::io::Write;
    out.extend_from_slice(b"xref\n");
    let mut sections = xref_sections(xref);
    if sections.first().is_some_and(|s| s.starting_id == 1) {
        sections[0].starting_id = 0;
    } else {
        sections.insert(0, XrefSection::new(0));
    }
    sections[0].entries.insert(0, XrefEntry::UnusableFree);
    for section in &sections {
        let _ = writeln!(out, "{} {}", section.starting_id, section.entries.len());
        for entry in &section.entries {
            match *entry {
                XrefEntry::Normal { offset, generation } => {
                    let _ = writeln!(out, "{offset:010} {generation:05} n ");
                }
                XrefEntry::Free => {
                    out.extend_from_slice(b"0000000000 00000 f \n");
                }
                XrefEntry::UnusableFree => {
                    out.extend_from_slice(b"0000000000 65535 f \n");
                }
                XrefEntry::Compressed { container, index } => {
                    let _ = writeln!(out, "{container:010} {index:05} f ");
                }
            }
        }
    }
    trailer.set("Size", i64::from(max_id) + 1);
    out.extend_from_slice(b"trailer\n");
    write_dictionary(out, trailer);
}

fn write_xref_stream(
    out: &mut Vec<u8>,
    xref: &mut Xref,
    trailer: &mut Dictionary,
    max_id: &mut u32,
    xref_start: u32,
) {
    *max_id = max_id.saturating_add(1);
    let crs_id = *max_id;
    xref.insert(
        crs_id,
        XrefEntry::Normal {
            offset: xref_start,
            generation: 0,
        },
    );
    let sections = xref_sections(xref);
    let mut stream_data = Vec::with_capacity(xref.entries.len() * 7);
    let mut index_arr = Vec::with_capacity(sections.len() * 2);
    for section in sections {
        index_arr.push(Object::Integer(section.starting_id as i64));
        index_arr.push(Object::Integer(section.entries.len() as i64));
        for (obj_id, entry) in (section.starting_id..=u32::MAX).zip(section.entries) {
            match entry {
                XrefEntry::Free => {
                    stream_data.push(0);
                    stream_data.extend_from_slice(&obj_id.to_be_bytes());
                    stream_data.extend_from_slice(&[0, 0]);
                }
                XrefEntry::UnusableFree => {
                    stream_data.push(0);
                    stream_data.extend_from_slice(&obj_id.to_be_bytes());
                    stream_data.extend_from_slice(&65535_u16.to_be_bytes());
                }
                XrefEntry::Normal { offset, generation } => {
                    stream_data.push(1);
                    stream_data.extend_from_slice(&offset.to_be_bytes());
                    stream_data.extend_from_slice(&generation.to_be_bytes());
                }
                XrefEntry::Compressed { container, index } => {
                    stream_data.push(2);
                    stream_data.extend_from_slice(&container.to_be_bytes());
                    stream_data.extend_from_slice(&index.to_be_bytes());
                }
            }
        }
    }
    trailer.set("Type", Object::Name(b"XRef".to_vec()));
    trailer.set("Size", i64::from(*max_id) + 1);
    trailer.set(
        "W",
        Object::Array(vec![
            Object::Integer(1),
            Object::Integer(4),
            Object::Integer(2),
        ]),
    );
    trailer.set("Index", Object::Array(index_arr));
    trailer.remove(b"Filter");
    trailer.remove(b"DecodeParms");
    trailer.set("Length", stream_data.len() as i64);
    let crs = Object::Stream(Stream {
        dict: trailer.clone(),
        allows_compression: false,
        content: stream_data,
        start_position: None,
    });
    write_indirect_object(out, crs_id, 0, &crs, xref);
}

/// Locate the byte offset of the last `startxref` cross-reference section in `raw`,
/// verifying that it points to a matching `xref` table or cross-reference stream object.
pub(crate) fn find_last_startxref(raw: &[u8], xref_type: XrefType) -> Option<usize> {
    let search_start = raw.len().saturating_sub(4096);
    let tail = &raw[search_start..];
    let kw = b"startxref";
    let rel = tail.windows(kw.len()).rposition(|w| w == kw)?;
    let mut i = search_start + rel + kw.len();
    while i < raw.len() && is_pdf_ws(raw[i]) {
        i += 1;
    }
    let num_start = i;
    while i < raw.len() && raw[i].is_ascii_digit() {
        i += 1;
    }
    if i == num_start {
        return None;
    }
    let offset: usize = std::str::from_utf8(&raw[num_start..i]).ok()?.parse().ok()?;
    if offset >= raw.len() {
        return None;
    }
    let mut probe = offset;
    while probe < raw.len() && is_pdf_ws(raw[probe]) {
        probe += 1;
    }
    match xref_type {
        XrefType::CrossReferenceTable => {
            if raw.get(probe..probe + 4) == Some(b"xref")
                && raw.get(probe + 4).is_some_and(|&b| is_pdf_boundary(b))
            {
                Some(offset)
            } else {
                None
            }
        }
        XrefType::CrossReferenceStream => {
            // Verify `<id> <gen> obj` header at `probe`.
            let id_start = probe;
            while probe < raw.len() && raw[probe].is_ascii_digit() {
                probe += 1;
            }
            if probe == id_start || !raw.get(probe).is_some_and(|&b| is_pdf_ws(b)) {
                return None;
            }
            while probe < raw.len() && is_pdf_ws(raw[probe]) {
                probe += 1;
            }
            let gen_start = probe;
            while probe < raw.len() && raw[probe].is_ascii_digit() {
                probe += 1;
            }
            if probe == gen_start || !raw.get(probe).is_some_and(|&b| is_pdf_ws(b)) {
                return None;
            }
            while probe < raw.len() && is_pdf_ws(raw[probe]) {
                probe += 1;
            }
            if raw.get(probe..probe + 3) == Some(b"obj")
                && raw.get(probe + 3).is_some_and(|&b| is_pdf_boundary(b))
            {
                Some(offset)
            } else {
                None
            }
        }
    }
}

/// Skip PDF whitespace and `%...` line comments starting at `i`.
fn skip_ws_and_comments(raw: &[u8], mut i: usize) -> usize {
    while i < raw.len() {
        while i < raw.len() && is_pdf_ws(raw[i]) {
            i += 1;
        }
        if i < raw.len() && raw[i] == b'%' {
            i += 1;
            while i < raw.len() && raw[i] != b'\n' && raw[i] != b'\r' {
                i += 1;
            }
        } else {
            break;
        }
    }
    i
}

/// Parse a non-negative ASCII decimal integer token at `i` (optionally prefixed
/// with `+` when `allow_plus` is true), returning `(value, next_pos)`.
fn parse_usize_token(raw: &[u8], i: usize, allow_plus: bool) -> Option<(usize, usize)> {
    let mut digits_start = i;
    if allow_plus && raw.get(digits_start) == Some(&b'+') {
        digits_start += 1;
    }
    let mut end = digits_start;
    while end < raw.len() && raw[end].is_ascii_digit() {
        end += 1;
    }
    if end == digits_start || (end < raw.len() && !is_pdf_boundary(raw[end])) {
        return None;
    }
    let val = std::str::from_utf8(&raw[digits_start..end])
        .ok()?
        .parse()
        .ok()?;
    Some((val, end))
}

/// Decode a hex nibble (`0-9`, `a-f`, `A-F`).
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Compare a raw PDF name body (after `/`) against `expected`, decoding ISO 32000-1
/// §7.3.5 `#XX` hex escapes when present.
fn pdf_name_matches(raw_name: &[u8], expected: &[u8]) -> bool {
    if !raw_name.contains(&b'#') {
        return raw_name == expected;
    }
    let mut decoded = Vec::with_capacity(raw_name.len());
    let mut i = 0;
    while i < raw_name.len() {
        if raw_name[i] == b'#' {
            let (Some(hi), Some(lo)) = (
                raw_name.get(i + 1).copied().and_then(hex_nibble),
                raw_name.get(i + 2).copied().and_then(hex_nibble),
            ) else {
                return false;
            };
            decoded.push((hi << 4) | lo);
            i += 3;
        } else {
            decoded.push(raw_name[i]);
            i += 1;
        }
    }
    decoded.as_slice() == expected
}

/// Skip a PDF literal string starting at `(` (returning the position after `)`).
fn skip_literal_string(raw: &[u8], mut i: usize) -> std::result::Result<usize, ()> {
    if raw.get(i) != Some(&b'(') {
        return Err(());
    }
    i += 1;
    let mut paren_depth = 1usize;
    while i < raw.len() && paren_depth > 0 {
        match raw[i] {
            b'\\' => {
                i += 2;
                if i > raw.len() {
                    return Err(());
                }
            }
            b'(' => {
                paren_depth += 1;
                i += 1;
            }
            b')' => {
                paren_depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    if paren_depth == 0 {
        Ok(i)
    } else {
        Err(())
    }
}

/// Skip a PDF hex string starting at `<` (not `<<`), returning the position after `>`.
fn skip_hex_string(raw: &[u8], mut i: usize) -> std::result::Result<usize, ()> {
    if raw.get(i) != Some(&b'<') || raw.get(i + 1) == Some(&b'<') {
        return Err(());
    }
    i += 1;
    while i < raw.len() && raw[i] != b'>' {
        i += 1;
    }
    if i < raw.len() {
        Ok(i + 1)
    } else {
        Err(())
    }
}

/// Skip a single PDF value (dictionary, array, string, name, indirect reference,
/// or scalar token) starting at `start`.
fn skip_pdf_value(raw: &[u8], start: usize) -> std::result::Result<usize, ()> {
    let mut i = skip_ws_and_comments(raw, start);
    if i >= raw.len() {
        return Err(());
    }
    match raw[i] {
        b'(' => skip_literal_string(raw, i),
        b'<' if raw.get(i + 1) != Some(&b'<') => skip_hex_string(raw, i),
        b'/' => {
            i += 1;
            while i < raw.len() && !is_pdf_boundary(raw[i]) {
                i += 1;
            }
            Ok(i)
        }
        b'<' | b'[' => {
            let mut dict_depth = 0usize;
            let mut array_depth = 0usize;
            if raw[i] == b'<' {
                dict_depth = 1;
                i += 2;
            } else {
                array_depth = 1;
                i += 1;
            }
            while i < raw.len() && (dict_depth > 0 || array_depth > 0) {
                i = skip_ws_and_comments(raw, i);
                if i >= raw.len() {
                    return Err(());
                }
                match raw[i] {
                    b'<' if raw.get(i + 1) == Some(&b'<') => {
                        dict_depth += 1;
                        i += 2;
                    }
                    b'>' if raw.get(i + 1) == Some(&b'>') => {
                        dict_depth = dict_depth.checked_sub(1).ok_or(())?;
                        i += 2;
                    }
                    b'[' => {
                        array_depth += 1;
                        i += 1;
                    }
                    b']' => {
                        array_depth = array_depth.checked_sub(1).ok_or(())?;
                        i += 1;
                    }
                    b'(' => i = skip_literal_string(raw, i)?,
                    b'<' => i = skip_hex_string(raw, i)?,
                    b'/' => {
                        i += 1;
                        while i < raw.len() && !is_pdf_boundary(raw[i]) {
                            i += 1;
                        }
                    }
                    _ => i += 1,
                }
            }
            if dict_depth == 0 && array_depth == 0 {
                Ok(i)
            } else {
                Err(())
            }
        }
        b if is_pdf_boundary(b) => Err(()),
        _ => {
            let tok_start = i;
            while i < raw.len() && !is_pdf_boundary(raw[i]) {
                i += 1;
            }
            // If this is the first integer of an indirect reference (`<id> <gen> R`),
            // consume all three tokens so the caller stays aligned on the next key.
            if parse_usize_token(raw, tok_start, false).is_some() {
                let gen_start = skip_ws_and_comments(raw, i);
                if let Some((_, after_gen)) = parse_usize_token(raw, gen_start, false) {
                    let r_pos = skip_ws_and_comments(raw, after_gen);
                    if raw.get(r_pos) == Some(&b'R')
                        && raw.get(r_pos + 1).is_none_or(|&b| is_pdf_boundary(b))
                    {
                        return Ok(r_pos + 1);
                    }
                }
            }
            Ok(i)
        }
    }
}

/// Parse a trailer or cross-reference stream dictionary starting at `<<`,
/// strictly alternating top-level keys and values. When `require_xref_stream`
/// is true, requires `/Type /XRef` inside the dictionary and a `stream` keyword
/// immediately following `>>`.
fn parse_xref_dict(
    raw: &[u8],
    start: usize,
    require_xref_stream: bool,
) -> std::result::Result<Option<usize>, ()> {
    if raw.get(start..start + 2) != Some(b"<<") {
        return Err(());
    }
    let mut i = start + 2;
    let mut prev_offset: Option<usize> = None;
    let mut saw_type_xref = false;
    loop {
        i = skip_ws_and_comments(raw, i);
        if i >= raw.len() {
            return Err(());
        }
        if raw.get(i..i + 2) == Some(b">>") {
            i += 2;
            break;
        }
        if raw[i] != b'/' {
            return Err(());
        }
        let key_start = i + 1;
        i = key_start;
        while i < raw.len() && !is_pdf_boundary(raw[i]) {
            i += 1;
        }
        let key = &raw[key_start..i];
        let val_start = skip_ws_and_comments(raw, i);
        if pdf_name_matches(key, b"Prev") {
            if prev_offset.is_some() {
                return Err(());
            }
            let (prev, after_prev) = parse_usize_token(raw, val_start, true).ok_or(())?;
            // ISO 32000-1 Table 15: /Prev shall not be an indirect reference.
            let maybe_gen = skip_ws_and_comments(raw, after_prev);
            if let Some((_, after_gen)) = parse_usize_token(raw, maybe_gen, false) {
                let maybe_r = skip_ws_and_comments(raw, after_gen);
                if raw.get(maybe_r) == Some(&b'R')
                    && raw.get(maybe_r + 1).is_none_or(|&b| is_pdf_boundary(b))
                {
                    return Err(());
                }
            }
            prev_offset = Some(prev);
            i = after_prev;
        } else if require_xref_stream && pdf_name_matches(key, b"Type") {
            if raw.get(val_start) != Some(&b'/') {
                return Err(());
            }
            let type_start = val_start + 1;
            let mut type_end = type_start;
            while type_end < raw.len() && !is_pdf_boundary(raw[type_end]) {
                type_end += 1;
            }
            if !pdf_name_matches(&raw[type_start..type_end], b"XRef") {
                return Err(());
            }
            saw_type_xref = true;
            i = type_end;
        } else {
            i = skip_pdf_value(raw, val_start)?;
        }
    }
    if require_xref_stream {
        if !saw_type_xref {
            return Err(());
        }
        let stream_pos = skip_ws_and_comments(raw, i);
        if raw.get(stream_pos..stream_pos + 6) != Some(b"stream")
            || !matches!(raw.get(stream_pos + 6), Some(b'\n' | b'\r'))
        {
            return Err(());
        }
    }
    Ok(prev_offset)
}

/// Read the `/Prev` offset from the cross-reference section (either an `xref`
/// table's `trailer` dictionary or an indirect `/Type /XRef` stream) at `offset`.
fn read_xref_prev(raw: &[u8], offset: usize) -> std::result::Result<Option<usize>, ()> {
    const MAX_XREF_ENTRIES: usize = 2_000_000;
    let probe = skip_ws_and_comments(raw, offset);
    if raw.get(probe..probe + 4) == Some(b"xref")
        && raw.get(probe + 4).is_some_and(|&b| is_pdf_boundary(b))
    {
        let mut i = probe + 4;
        let mut total_entries = 0usize;
        loop {
            i = skip_ws_and_comments(raw, i);
            if i >= raw.len() {
                return Err(());
            }
            if raw.get(i..i + 7) == Some(b"trailer")
                && raw.get(i + 7).is_some_and(|&b| is_pdf_boundary(b))
            {
                let dict_start = skip_ws_and_comments(raw, i + 7);
                return parse_xref_dict(raw, dict_start, false);
            }
            let (_, after_first) = parse_usize_token(raw, i, false).ok_or(())?;
            let count_start = skip_ws_and_comments(raw, after_first);
            let (count, mut pos) = parse_usize_token(raw, count_start, false).ok_or(())?;
            total_entries = total_entries.checked_add(count).ok_or(())?;
            if total_entries > MAX_XREF_ENTRIES {
                return Err(());
            }
            for _ in 0..count {
                pos = skip_ws_and_comments(raw, pos);
                let (_, after_off) = parse_usize_token(raw, pos, false).ok_or(())?;
                pos = skip_ws_and_comments(raw, after_off);
                let (_, after_gen) = parse_usize_token(raw, pos, false).ok_or(())?;
                pos = skip_ws_and_comments(raw, after_gen);
                let flag = *raw.get(pos).ok_or(())?;
                if (flag != b'n' && flag != b'f')
                    || !raw.get(pos + 1).is_some_and(|&b| is_pdf_boundary(b))
                {
                    return Err(());
                }
                pos += 1;
            }
            i = pos;
        }
    }

    // Indirect cross-reference stream: `<id> <gen> obj << /Type /XRef ... >> stream`.
    let (_, after_id) = parse_usize_token(raw, probe, false).ok_or(())?;
    let gen_start = skip_ws_and_comments(raw, after_id);
    let (_, after_gen) = parse_usize_token(raw, gen_start, false).ok_or(())?;
    let obj_kw = skip_ws_and_comments(raw, after_gen);
    if raw.get(obj_kw..obj_kw + 3) != Some(b"obj")
        || !raw.get(obj_kw + 3).is_some_and(|&b| is_pdf_boundary(b))
    {
        return Err(());
    }
    let dict_start = skip_ws_and_comments(raw, obj_kw + 3);
    parse_xref_dict(raw, dict_start, true)
}

/// Count the number of `/Prev` incremental revisions chained from `startxref`,
/// stopping once `limit` is reached. Returns `limit` conservatively if the
/// chain is cyclic or malformed so the caller triggers a clean compaction.
pub(crate) fn count_incremental_revisions(raw: &[u8], startxref: usize, limit: usize) -> usize {
    let mut count = 0usize;
    let mut offset = startxref;
    let mut visited = Vec::with_capacity(limit.min(32).saturating_add(1));
    while count < limit {
        if offset >= raw.len() || visited.contains(&offset) {
            return limit;
        }
        visited.push(offset);
        match read_xref_prev(raw, offset) {
            Ok(Some(prev)) => {
                count += 1;
                offset = prev;
            }
            Ok(None) => return count,
            Err(()) => return limit,
        }
    }
    count
}

/// Build ONLY the appended ISO 32000-1 §7.5.6 incremental tail bytes (with xref
/// offsets computed relative to `raw_len`), avoiding a full `raw_bytes` memcpy
/// when streaming directly to disk. Returns `Ok(None)` when no objects changed.
pub(crate) fn build_incremental_pdf_tail(
    base: &Document,
    raw_len: usize,
    raw_ends_with_nl: bool,
    orig_startxref: usize,
    overlay: &mut OverlayDoc<'_>,
    compress_streams: bool,
) -> Result<Option<Vec<u8>>> {
    use std::io::Write;
    if compress_streams {
        // Compress any large untouched uncompressed base streams (>= 512 bytes)
        // into the overlay so saved PDFs retain FlateDecode compression without
        // rewriting thousands of tiny untouched base appearance streams.
        let mut pending_base: Vec<(ObjectId, Stream)> = Vec::new();
        for (&id, obj) in &base.objects {
            if overlay.objects.contains_key(&id) || is_regenerated_on_save(obj) {
                continue;
            }
            if let Object::Stream(stream) = obj {
                if stream.allows_compression
                    && !stream.dict.has(b"Filter")
                    && stream.content.len() >= 512
                {
                    pending_base.push((id, stream.clone()));
                }
            }
        }
        for (id, mut stream) in pending_base {
            stream.compress()?;
            overlay.objects.insert(id, Object::Stream(stream));
        }
        for obj in overlay.objects.values_mut() {
            if let Object::Stream(stream) = obj {
                if stream.allows_compression && !stream.dict.has(b"Filter") {
                    stream.compress()?;
                }
            }
        }
    }

    let has_emitted = overlay.objects.values().any(|o| !is_regenerated_on_save(o));
    if !has_emitted {
        return Ok(None);
    }

    let est_extra = overlay.objects.len() * 256 + 1024;
    let mut tail = Vec::with_capacity(est_extra);
    if !raw_ends_with_nl {
        tail.push(b'\n');
    }

    let mut max_id = overlay.max_id.max(base.max_id);
    let xref_type = base.reference_table.cross_reference_type;
    let mut xref = Xref::new(max_id.saturating_add(1), xref_type);

    for (&id, obj) in &overlay.objects {
        if !is_regenerated_on_save(obj) {
            let abs_offset = (raw_len + tail.len()) as u32;
            xref.insert(
                id.0,
                XrefEntry::Normal {
                    offset: abs_offset,
                    generation: id.1,
                },
            );
            push_u32(&mut tail, id.0);
            tail.push(b' ');
            push_u16(&mut tail, id.1);
            tail.extend_from_slice(b" obj\n");
            if need_separator(obj) {
                tail.push(b' ');
            }
            write_object(&mut tail, obj);
            if need_end_separator(obj) {
                tail.push(b' ');
            }
            tail.extend_from_slice(b"\nendobj\n");
        }
    }

    let xref_start = raw_len + tail.len();
    let mut trailer = base.trailer.clone();
    trailer.remove(b"XRefStm");
    trailer.remove(b"Length");
    trailer.remove(b"Filter");
    trailer.remove(b"DecodeParms");
    trailer.remove(b"W");
    trailer.remove(b"Index");
    trailer.remove(b"Type");
    trailer.set("Prev", orig_startxref as i64);

    match xref_type {
        XrefType::CrossReferenceTable => {
            write_incremental_xref_table_pub(&mut tail, &xref, &mut trailer, max_id);
        }
        XrefType::CrossReferenceStream => {
            write_xref_stream_at_offset(
                &mut tail,
                &mut xref,
                &mut trailer,
                &mut max_id,
                xref_start as u32,
            );
        }
    }
    let _ = write!(tail, "\nstartxref\n{xref_start}\n%%EOF\n");
    Ok(Some(tail))
}

pub(crate) fn write_xref_stream_at_offset(
    out: &mut Vec<u8>,
    xref: &mut Xref,
    trailer: &mut Dictionary,
    max_id: &mut u32,
    xref_start: u32,
) {
    *max_id = max_id.saturating_add(1);
    let crs_id = *max_id;
    xref.insert(
        crs_id,
        XrefEntry::Normal {
            offset: xref_start,
            generation: 0,
        },
    );
    let sections = xref_sections(xref);
    let mut stream_data = Vec::with_capacity(xref.entries.len() * 7);
    let mut index_arr = Vec::with_capacity(sections.len() * 2);
    for section in sections {
        index_arr.push(Object::Integer(section.starting_id as i64));
        index_arr.push(Object::Integer(section.entries.len() as i64));
        for (obj_id, entry) in (section.starting_id..=u32::MAX).zip(section.entries) {
            match entry {
                XrefEntry::Free => {
                    stream_data.push(0);
                    stream_data.extend_from_slice(&obj_id.to_be_bytes());
                    stream_data.extend_from_slice(&[0, 0]);
                }
                XrefEntry::UnusableFree => {
                    stream_data.push(0);
                    stream_data.extend_from_slice(&obj_id.to_be_bytes());
                    stream_data.extend_from_slice(&65535_u16.to_be_bytes());
                }
                XrefEntry::Normal { offset, generation } => {
                    stream_data.push(1);
                    stream_data.extend_from_slice(&offset.to_be_bytes());
                    stream_data.extend_from_slice(&generation.to_be_bytes());
                }
                XrefEntry::Compressed { container, index } => {
                    stream_data.push(2);
                    stream_data.extend_from_slice(&container.to_be_bytes());
                    stream_data.extend_from_slice(&index.to_be_bytes());
                }
            }
        }
    }
    trailer.set("Type", Object::Name(b"XRef".to_vec()));
    trailer.set("Size", i64::from(*max_id) + 1);
    trailer.set(
        "W",
        Object::Array(vec![
            Object::Integer(1),
            Object::Integer(4),
            Object::Integer(2),
        ]),
    );
    trailer.set("Index", Object::Array(index_arr));
    trailer.remove(b"Filter");
    trailer.remove(b"DecodeParms");
    trailer.set("Length", stream_data.len() as i64);
    let crs = Object::Stream(Stream {
        dict: trailer.clone(),
        allows_compression: false,
        content: stream_data,
        start_position: None,
    });
    push_u32(out, crs_id);
    out.extend_from_slice(b" 0 obj\n");
    write_object(out, &crs);
    out.extend_from_slice(b" \nendobj\n");
}

/// Serialize `base` merged with `overlay` using an ISO 32000-1 §7.5.6 incremental
/// update appended to `raw_bytes`. Avoids rewriting all untouched base objects
/// and preserves existing object streams verbatim.
pub(crate) fn write_incremental_pdf(
    base: &Document,
    raw_bytes: &[u8],
    orig_startxref: usize,
    overlay: &mut OverlayDoc<'_>,
    compress_streams: bool,
) -> Result<Vec<u8>> {
    let Some(tail) = build_incremental_pdf_tail(
        base,
        raw_bytes.len(),
        raw_bytes.ends_with(b"\n"),
        orig_startxref,
        overlay,
        compress_streams,
    )?
    else {
        return Ok(raw_bytes.to_vec());
    };
    let mut out = Vec::with_capacity(raw_bytes.len() + tail.len());
    out.extend_from_slice(raw_bytes);
    out.extend_from_slice(&tail);
    Ok(out)
}

/// Collect all indirect object IDs reachable from `base.trailer` across the
/// merged `(base, overlay)` object graph so compaction drops superseded
/// appearance streams, replaced icons, and deleted fields/pages.
fn collect_reachable_objects(
    base: &Document,
    overlay: &OverlayDoc<'_>,
) -> Option<HashSet<ObjectId>> {
    if !base.trailer.has(b"Root") {
        return None;
    }
    let mut reachable = HashSet::with_capacity(base.objects.len().min(65536));
    let mut stack: Vec<ObjectId> = Vec::with_capacity(256);

    fn push_refs(obj: &Object, reachable: &mut HashSet<ObjectId>, stack: &mut Vec<ObjectId>) {
        let mut work: Vec<&Object> = vec![obj];
        while let Some(cur) = work.pop() {
            match cur {
                Object::Reference(id) => {
                    if reachable.insert(*id) {
                        stack.push(*id);
                    }
                }
                Object::Array(arr) => {
                    for item in arr {
                        work.push(item);
                    }
                }
                Object::Dictionary(dict) => {
                    for (_, val) in dict.iter() {
                        work.push(val);
                    }
                }
                Object::Stream(stream) => {
                    for (_, val) in stream.dict.iter() {
                        work.push(val);
                    }
                }
                _ => {}
            }
        }
    }

    for (key, val) in base.trailer.iter() {
        if matches!(
            key.as_slice(),
            b"Prev"
                | b"XRefStm"
                | b"Length"
                | b"Filter"
                | b"DecodeParms"
                | b"W"
                | b"Index"
                | b"Type"
                | b"Size"
        ) {
            continue;
        }
        push_refs(val, &mut reachable, &mut stack);
    }

    while let Some(id) = stack.pop() {
        let Some(obj) = overlay.objects.get(&id).or_else(|| base.objects.get(&id)) else {
            continue;
        };
        if is_regenerated_on_save(obj) {
            continue;
        }
        push_refs(obj, &mut reachable, &mut stack);
    }
    Some(reachable)
}

/// Serialize `base` merged with `overlay` into a complete single-revision PDF,
/// pruning unreachable objects and copying untouched indirect objects directly
/// from `raw_bytes` when available.
pub(crate) fn write_projected_pdf(
    base: &Document,
    raw_bytes: Option<&[u8]>,
    raw_spans: Option<&HashMap<ObjectId, (usize, usize)>>,
    overlay: &mut OverlayDoc<'_>,
    compress_streams: bool,
) -> Result<Vec<u8>> {
    use std::io::Write;
    let est_cap = raw_bytes.map(|b| b.len() + 65536).unwrap_or(65536);
    let mut out = Vec::with_capacity(est_cap);

    let _ = writeln!(out, "%PDF-{}", base.version);
    let binary_mark: &[u8] = if compress_streams {
        // ISO 32000-1 §7.5.2 binary comment: "MPMB" with high bits set.
        &[0xCD, 0xD0, 0xCD, 0xC2]
    } else {
        &base.binary_mark
    };
    if binary_mark.iter().all(|&b| b >= 0x80) && !binary_mark.is_empty() {
        out.push(b'%');
        out.extend_from_slice(binary_mark);
        out.push(b'\n');
    }

    let reachable = collect_reachable_objects(base, overlay);
    let is_live = |id: &ObjectId| reachable.as_ref().is_none_or(|live| live.contains(id));

    let mut max_id = match &reachable {
        Some(live) => live
            .iter()
            .filter(|id| {
                overlay
                    .objects
                    .get(id)
                    .or_else(|| base.objects.get(id))
                    .is_some_and(|obj| !is_regenerated_on_save(obj))
            })
            .map(|&(id, _)| id)
            .max()
            .unwrap_or(0),
        None => overlay.max_id.max(base.max_id),
    };
    let xref_type = base.reference_table.cross_reference_type;
    let mut xref = Xref::new(max_id.saturating_add(1), xref_type);
    let can_copy_raw =
        !base.is_encrypted() && !base.was_encrypted() && raw_bytes.is_some() && raw_spans.is_some();

    // Merge-iterate `base.objects` and `overlay.objects` in ascending ObjectId order.
    // Pre-compress uncompressed live overlay and base streams in parallel when saving.
    let compressed_base: HashMap<ObjectId, Stream> = if compress_streams {
        let mut overlay_streams: Vec<&mut Stream> = overlay
            .objects
            .iter_mut()
            .filter_map(|(id, obj)| {
                if !is_live(id) {
                    return None;
                }
                match obj {
                    Object::Stream(s) if s.allows_compression && !s.dict.has(b"Filter") => Some(s),
                    _ => None,
                }
            })
            .collect();
        if overlay_streams.len() >= 8 {
            overlay_streams
                .par_iter_mut()
                .try_for_each(|s| s.compress())?;
        } else {
            for s in overlay_streams {
                s.compress()?;
            }
        }
        let pending_base: Vec<(ObjectId, &Stream)> = base
            .objects
            .iter()
            .filter_map(|(&id, obj)| {
                if !is_live(&id) || overlay.objects.contains_key(&id) || is_regenerated_on_save(obj)
                {
                    return None;
                }
                match obj {
                    Object::Stream(s) if s.allows_compression && !s.dict.has(b"Filter") => {
                        Some((id, s))
                    }
                    _ => None,
                }
            })
            .collect();
        if pending_base.len() >= 8 {
            let results: Result<Vec<(ObjectId, Stream)>> = pending_base
                .par_iter()
                .map(|&(id, s)| {
                    let mut cloned = s.clone();
                    cloned.compress()?;
                    Ok((id, cloned))
                })
                .collect();
            results?.into_iter().collect()
        } else {
            let mut map = HashMap::with_capacity(pending_base.len());
            for (id, s) in pending_base {
                let mut cloned = s.clone();
                cloned.compress()?;
                map.insert(id, cloned);
            }
            map
        }
    } else {
        HashMap::new()
    };

    let mut base_iter = base.objects.iter().peekable();
    let mut over_iter = overlay.objects.iter().peekable();

    loop {
        match (base_iter.peek(), over_iter.peek()) {
            (Some(&(bk, bv)), Some(&(ok, ov))) => {
                if ok < bk {
                    if is_live(ok) && !is_regenerated_on_save(ov) {
                        write_indirect_object(&mut out, ok.0, ok.1, ov, &mut xref);
                    }
                    over_iter.next();
                } else if ok == bk {
                    if is_live(ok) && !is_regenerated_on_save(ov) {
                        write_indirect_object(&mut out, ok.0, ok.1, ov, &mut xref);
                    }
                    base_iter.next();
                    over_iter.next();
                } else {
                    if is_live(bk) {
                        emit_base_object(
                            &mut out,
                            *bk,
                            bv,
                            can_copy_raw,
                            raw_bytes,
                            raw_spans,
                            compressed_base.get(bk),
                            &mut xref,
                        );
                    }
                    base_iter.next();
                }
            }
            (Some(&(bk, bv)), None) => {
                if is_live(bk) {
                    emit_base_object(
                        &mut out,
                        *bk,
                        bv,
                        can_copy_raw,
                        raw_bytes,
                        raw_spans,
                        compressed_base.get(bk),
                        &mut xref,
                    );
                }
                base_iter.next();
            }
            (None, Some(&(ok, ov))) => {
                if is_live(ok) && !is_regenerated_on_save(ov) {
                    write_indirect_object(&mut out, ok.0, ok.1, ov, &mut xref);
                }
                over_iter.next();
            }
            (None, None) => break,
        }
    }

    let xref_start = out.len();
    let mut trailer = base.trailer.clone();
    trailer.remove(b"Prev");
    trailer.remove(b"XRefStm");
    match xref_type {
        XrefType::CrossReferenceTable => {
            write_xref_table(&mut out, &xref, &mut trailer, max_id);
        }
        XrefType::CrossReferenceStream => {
            write_xref_stream(
                &mut out,
                &mut xref,
                &mut trailer,
                &mut max_id,
                xref_start as u32,
            );
        }
    }
    let _ = write!(out, "\nstartxref\n{xref_start}\n%%EOF");
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn emit_base_object(
    out: &mut Vec<u8>,
    id: ObjectId,
    obj: &Object,
    can_copy_raw: bool,
    raw_bytes: Option<&[u8]>,
    raw_spans: Option<&HashMap<ObjectId, (usize, usize)>>,
    compressed_override: Option<&Stream>,
    xref: &mut Xref,
) {
    if is_regenerated_on_save(obj) {
        return;
    }
    if let Some(stream) = compressed_override {
        write_indirect_object(out, id.0, id.1, &Object::Stream(stream.clone()), xref);
        return;
    }
    // Never raw-copy `Object::Stream`: `lopdf` normalizes indirect `/Length`
    // references into inline integers on load, so reachability pruning drops the
    // original indirect length object while raw bytes would keep a dangling ref.
    if can_copy_raw && !matches!(obj, Object::Stream(_)) {
        if let (Some(raw), Some(spans)) = (raw_bytes, raw_spans) {
            if let Some(&(start, end)) = spans.get(&id) {
                let offset = out.len() as u32;
                xref.insert(
                    id.0,
                    XrefEntry::Normal {
                        offset,
                        generation: id.1,
                    },
                );
                out.extend_from_slice(&raw[start..end]);
                out.push(b'\n');
                return;
            }
        }
    }
    write_indirect_object(out, id.0, id.1, obj, xref);
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    fn make_sample_pdf() -> (Document, Vec<u8>, ObjectId) {
        let mut doc = Document::with_version("1.7");
        let field_id = doc.add_object(dictionary! {
            "FT" => "Tx",
            "T" => Object::string_literal("Hero"),
            "V" => Object::string_literal("Original"),
        });
        let pages_id = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Kids" => Vec::<Object>::new(),
            "Count" => 0,
        });
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
            "AcroForm" => dictionary! { "Fields" => vec![Object::Reference(field_id)] },
        });
        doc.trailer.set("Root", catalog_id);
        let mut raw = Vec::new();
        doc.save_to(&mut raw).unwrap();
        let reloaded = Document::load_mem(&raw).unwrap();
        (reloaded, raw, field_id)
    }

    #[test]
    fn incremental_pdf_roundtrips_with_unmodified_base_bytes() {
        let (base, raw, field_id) = make_sample_pdf();
        let startxref =
            find_last_startxref(&raw, base.reference_table.cross_reference_type).unwrap();
        let mut overlay = OverlayDoc::new(&base);
        overlay
            .get_dictionary_mut(field_id)
            .unwrap()
            .set("V", Object::string_literal("Updated"));
        let out = write_incremental_pdf(&base, &raw, startxref, &mut overlay, true).unwrap();
        assert!(out.starts_with(&raw));
        let reloaded = Document::load_mem(&out).unwrap();
        let dict = reloaded.get_dictionary(field_id).unwrap();
        assert_eq!(dict.get(b"V").unwrap().as_str().unwrap(), b"Updated");
    }

    #[test]
    fn incremental_tail_returns_none_when_overlay_is_empty() {
        let (base, raw, _) = make_sample_pdf();
        let startxref =
            find_last_startxref(&raw, base.reference_table.cross_reference_type).unwrap();
        let mut overlay = OverlayDoc::new(&base);
        let tail = build_incremental_pdf_tail(
            &base,
            raw.len(),
            raw.ends_with(b"\n"),
            startxref,
            &mut overlay,
            true,
        )
        .unwrap();
        assert!(tail.is_none());
    }
}
