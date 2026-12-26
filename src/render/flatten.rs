//! Fast targeted PDF-level page widget flattening for disposable render buffers.
//!
//! Avoids PDFium's `FPDFPage_Flatten` (~65-162ms per page on large MPMB sheets)
//! by reading only the xref chain, target page dictionary, and its widget
//! appearance metadata, then appending a tiny ISO 32000-1 §7.5.6 incremental
//! update that places each visible widget's `/AP /N` Form XObject directly into
//! the page's `/Contents` stream per ISO 32000-1 §12.5.5.
//!
//! Any non-widget annotation or widget with unusual/missing appearance state is
//! left in `/Annots` so PDFium's `FPDFPage_Flatten` handles it cleanly.
use crate::pdf::fast_write;
use lopdf::xref::{Xref, XrefEntry, XrefType};
use lopdf::{Dictionary, Object, ObjectId, Stream, StringFormat};
use std::collections::HashMap;

#[inline]
fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x00 | 0x0C)
}

#[inline]
fn is_delim(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

#[inline]
fn is_boundary(b: u8) -> bool {
    is_ws(b) || is_delim(b)
}

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

struct Parser<'a> {
    raw: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(raw: &'a [u8], pos: usize) -> Self {
        Self { raw, pos }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.raw.len() {
            let b = self.raw[self.pos];
            if is_ws(b) {
                self.pos += 1;
            } else if b == b'%' {
                self.pos += 1;
                while self.pos < self.raw.len()
                    && self.raw[self.pos] != b'\n'
                    && self.raw[self.pos] != b'\r'
                {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.raw.get(self.pos).copied()
    }

    fn read_token(&mut self) -> Option<&'a [u8]> {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.raw.len() && !is_boundary(self.raw[self.pos]) {
            self.pos += 1;
        }
        if self.pos > start {
            Some(&self.raw[start..self.pos])
        } else {
            None
        }
    }

    fn read_u64(&mut self) -> Option<u64> {
        let tok = self.read_token()?;
        std::str::from_utf8(tok).ok()?.parse().ok()
    }

    fn parse_name(&mut self) -> Option<Vec<u8>> {
        if self.peek() != Some(b'/') {
            return None;
        }
        self.pos += 1;
        let mut out = Vec::new();
        while self.pos < self.raw.len() && !is_boundary(self.raw[self.pos]) {
            if self.raw[self.pos] == b'#' && self.pos + 2 < self.raw.len() {
                if let (Some(hi), Some(lo)) = (
                    hex_nibble(self.raw[self.pos + 1]),
                    hex_nibble(self.raw[self.pos + 2]),
                ) {
                    out.push((hi << 4) | lo);
                    self.pos += 3;
                    continue;
                }
            }
            out.push(self.raw[self.pos]);
            self.pos += 1;
        }
        Some(out)
    }

    fn parse_literal_string(&mut self) -> Option<Vec<u8>> {
        if self.peek() != Some(b'(') {
            return None;
        }
        self.pos += 1;
        let mut out = Vec::new();
        let mut depth = 1usize;
        while self.pos < self.raw.len() && depth > 0 {
            let b = self.raw[self.pos];
            self.pos += 1;
            match b {
                b'\\' => {
                    if self.pos >= self.raw.len() {
                        break;
                    }
                    let esc = self.raw[self.pos];
                    self.pos += 1;
                    match esc {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0C),
                        b'(' | b')' | b'\\' => out.push(esc),
                        b'\r' => {
                            if self.peek() == Some(b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut val = (esc - b'0') as u16;
                            for _ in 0..2 {
                                if let Some(d @ b'0'..=b'7') = self.peek() {
                                    val = (val << 3) | (d - b'0') as u16;
                                    self.pos += 1;
                                } else {
                                    break;
                                }
                            }
                            out.push((val & 0xFF) as u8);
                        }
                        other => out.push(other),
                    }
                }
                b'(' => {
                    depth += 1;
                    out.push(b'(');
                }
                b')' => {
                    depth -= 1;
                    if depth > 0 {
                        out.push(b')');
                    }
                }
                b'\r' => {
                    if self.peek() == Some(b'\n') {
                        self.pos += 1;
                    }
                    out.push(b'\n');
                }
                _ => out.push(b),
            }
        }
        if depth == 0 {
            Some(out)
        } else {
            None
        }
    }

    fn parse_hex_string(&mut self) -> Option<Vec<u8>> {
        if self.peek() != Some(b'<') {
            return None;
        }
        self.pos += 1;
        let mut out = Vec::new();
        let mut high: Option<u8> = None;
        while self.pos < self.raw.len() {
            let b = self.raw[self.pos];
            self.pos += 1;
            if b == b'>' {
                if let Some(hi) = high {
                    out.push(hi << 4);
                }
                return Some(out);
            }
            if is_ws(b) {
                continue;
            }
            let nib = hex_nibble(b)?;
            if let Some(hi) = high.take() {
                out.push((hi << 4) | nib);
            } else {
                high = Some(nib);
            }
        }
        None
    }

    fn parse_dict(&mut self, depth: usize) -> Option<Dictionary> {
        if depth > 64 || self.raw.get(self.pos..self.pos + 2) != Some(b"<<") {
            return None;
        }
        self.pos += 2;
        let mut dict = Dictionary::new();
        loop {
            self.skip_ws();
            if self.raw.get(self.pos..self.pos + 2) == Some(b">>") {
                self.pos += 2;
                return Some(dict);
            }
            let key = self.parse_name()?;
            let val = self.parse_object(depth + 1)?;
            dict.set(key, val);
        }
    }

    fn parse_array(&mut self, depth: usize) -> Option<Vec<Object>> {
        if depth > 64 || self.peek() != Some(b'[') {
            return None;
        }
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Some(items);
            }
            items.push(self.parse_object(depth + 1)?);
        }
    }

    fn parse_object(&mut self, depth: usize) -> Option<Object> {
        if depth > 64 {
            return None;
        }
        self.skip_ws();
        let b = self.peek()?;
        match b {
            b'/' => Some(Object::Name(self.parse_name()?)),
            b'(' => Some(Object::String(
                self.parse_literal_string()?,
                StringFormat::Literal,
            )),
            b'<' if self.raw.get(self.pos..self.pos + 2) == Some(b"<<") => {
                Some(Object::Dictionary(self.parse_dict(depth)?))
            }
            b'<' => Some(Object::String(
                self.parse_hex_string()?,
                StringFormat::Hexadecimal,
            )),
            b'[' => Some(Object::Array(self.parse_array(depth)?)),
            _ => {
                let tok = self.read_token()?;
                match tok {
                    b"true" => Some(Object::Boolean(true)),
                    b"false" => Some(Object::Boolean(false)),
                    b"null" => Some(Object::Null),
                    _ => {
                        let s = std::str::from_utf8(tok).ok()?;
                        if let Ok(iv) = s.parse::<i64>() {
                            // Look ahead for `<gen> R` indirect reference.
                            if iv >= 0 {
                                let saved = self.pos;
                                if let Some(gen_val) = self.read_u64() {
                                    if gen_val <= u16::MAX as u64 && self.read_token() == Some(b"R")
                                    {
                                        return Some(Object::Reference((
                                            iv as u32,
                                            gen_val as u16,
                                        )));
                                    }
                                }
                                self.pos = saved;
                            }
                            return Some(Object::Integer(iv));
                        }
                        if let Ok(fv) = s.parse::<f32>() {
                            if fv.is_finite() {
                                return Some(Object::Real(fv));
                            }
                        }
                        None
                    }
                }
            }
        }
    }
}

struct CachedObjStm {
    data: Vec<u8>,
    first: usize,
    offsets: HashMap<u32, usize>,
}

struct MiniPdf<'a> {
    raw: &'a [u8],
    xref: Vec<Option<XrefEntry>>,
    trailer: Dictionary,
    xref_type: XrefType,
    orig_startxref: usize,
    max_id: u32,
    obj_streams: HashMap<u32, CachedObjStm>,
    obj_streams_bytes: usize,
}

const MAX_XREF_ENTRIES: usize = 2_000_000;
const MAX_OBJSTM_ENTRIES: usize = 200_000;
const MAX_PAGE_TREE_DEPTH: usize = 64;
const MAX_OBJ_RESOLVE_DEPTH: usize = 16;
const MAX_DECOMPRESSED_STREAM_BYTES: usize = 16 * 1024 * 1024;
const MAX_OBJSTM_CACHE_BYTES: usize = 64 * 1024 * 1024;

#[inline]
fn xref_insert_if_empty(
    xref: &mut Vec<Option<XrefEntry>>,
    id: u32,
    entry: XrefEntry,
) -> Option<()> {
    let idx = usize::try_from(id).ok()?;
    if idx >= MAX_XREF_ENTRIES {
        return None;
    }
    if idx >= xref.len() {
        xref.resize(idx + 1, None);
    }
    if xref[idx].is_none() {
        xref[idx] = Some(entry);
    }
    Some(())
}

fn read_be_uint(bytes: &[u8]) -> u64 {
    let mut v = 0u64;
    for &b in bytes {
        v = (v << 8) | u64::from(b);
    }
    v
}

impl<'a> MiniPdf<'a> {
    fn open(raw: &'a [u8]) -> Option<Self> {
        // Detect last startxref (try both XrefType variants).
        let (orig_startxref, xref_type) =
            fast_write::find_last_startxref(raw, XrefType::CrossReferenceTable)
                .map(|off| (off, XrefType::CrossReferenceTable))
                .or_else(|| {
                    fast_write::find_last_startxref(raw, XrefType::CrossReferenceStream)
                        .map(|off| (off, XrefType::CrossReferenceStream))
                })?;

        let mut xref: Vec<Option<XrefEntry>> = Vec::new();
        let mut trailer: Option<Dictionary> = None;
        let mut max_id = 0u32;
        let mut visited_offsets = Vec::new();
        let mut cur_offset = Some(orig_startxref);

        while let Some(off) = cur_offset {
            if visited_offsets.contains(&off) || visited_offsets.len() > 64 {
                return None;
            }
            visited_offsets.push(off);
            let mut p = Parser::new(raw, off);
            p.skip_ws();
            if raw.get(p.pos..p.pos + 4) == Some(b"xref")
                && raw.get(p.pos + 4).is_some_and(|&b| is_boundary(b))
            {
                p.pos += 4;
                loop {
                    p.skip_ws();
                    if raw.get(p.pos..p.pos + 7) == Some(b"trailer")
                        && raw.get(p.pos + 7).is_some_and(|&b| is_boundary(b))
                    {
                        p.pos += 7;
                        break;
                    }
                    let start_id = u32::try_from(p.read_u64()?).ok()?;
                    let count = u32::try_from(p.read_u64()?).ok()?;
                    let end_id = start_id.checked_add(count)?;
                    let end_usize = usize::try_from(end_id).ok()?;
                    if end_usize > MAX_XREF_ENTRIES {
                        return None;
                    }
                    if end_usize > xref.len() {
                        xref.resize(end_usize, None);
                    }
                    for i in 0..count {
                        let offset = u32::try_from(p.read_u64()?).ok()?;
                        let generation = u16::try_from(p.read_u64()?).ok()?;
                        let kind = p.read_token()?;
                        let id = start_id.checked_add(i)?;
                        max_id = max_id.max(id);
                        if kind == b"n" {
                            xref_insert_if_empty(
                                &mut xref,
                                id,
                                XrefEntry::Normal { offset, generation },
                            )?;
                        } else if kind == b"f" {
                            xref_insert_if_empty(
                                &mut xref,
                                id,
                                if generation == 65535 {
                                    XrefEntry::UnusableFree
                                } else {
                                    XrefEntry::Free
                                },
                            )?;
                        } else {
                            return None;
                        }
                    }
                }
                p.skip_ws();
                let dict = p.parse_dict(0)?;
                if dict.has(b"Encrypt") || dict.has(b"XRefStm") {
                    return None;
                }
                let prev = dict
                    .get(b"Prev")
                    .ok()
                    .and_then(|v| v.as_i64().ok())
                    .and_then(|v| usize::try_from(v).ok());
                if let Ok(size) = dict.get(b"Size").and_then(Object::as_i64) {
                    if size > 0 {
                        max_id = max_id.max((size - 1) as u32);
                    }
                }
                if trailer.is_none() {
                    trailer = Some(dict);
                }
                cur_offset = prev;
            } else {
                // Cross-reference stream object.
                let (_, obj) = Self::parse_indirect_raw(raw, off, true)?;
                let stream = obj.as_stream().ok()?;
                if stream.dict.has(b"Encrypt") || stream.dict.has(b"XRefStm") {
                    return None;
                }
                let w_arr = stream.dict.get(b"W").ok()?.as_array().ok()?;
                if w_arr.len() != 3 {
                    return None;
                }
                let w0 = usize::try_from(w_arr[0].as_i64().ok()?).ok()?;
                let w1 = usize::try_from(w_arr[1].as_i64().ok()?).ok()?;
                let w2 = usize::try_from(w_arr[2].as_i64().ok()?).ok()?;
                let entry_size = w0.checked_add(w1)?.checked_add(w2)?;
                if entry_size == 0 || entry_size > 24 {
                    return None;
                }
                let size = stream.dict.get(b"Size").ok()?.as_i64().ok()?;
                let size_u32 = u32::try_from(size).ok()?;
                if size_u32 > 0 {
                    let s = usize::try_from(size_u32).ok()?;
                    if s > MAX_XREF_ENTRIES {
                        return None;
                    }
                    if s > xref.len() {
                        xref.resize(s, None);
                    }
                    max_id = max_id.max(size_u32 - 1);
                }
                let data = if stream.dict.has(b"Filter") {
                    stream
                        .decompressed_content_with_limit(MAX_DECOMPRESSED_STREAM_BYTES)
                        .ok()?
                } else {
                    if stream.content.len() > MAX_DECOMPRESSED_STREAM_BYTES {
                        return None;
                    }
                    stream.content.clone()
                };
                let index_pairs: Vec<(u32, u32)> =
                    if let Ok(idx_arr) = stream.dict.get(b"Index").and_then(Object::as_array) {
                        if idx_arr.len() % 2 != 0 {
                            return None;
                        }
                        let mut pairs = Vec::with_capacity(idx_arr.len() / 2);
                        for pair in idx_arr.as_chunks::<2>().0 {
                            let s_id = u32::try_from(pair[0].as_i64().ok()?).ok()?;
                            let cnt = u32::try_from(pair[1].as_i64().ok()?).ok()?;
                            pairs.push((s_id, cnt));
                        }
                        pairs
                    } else {
                        vec![(0, size_u32)]
                    };
                let mut pos = 0usize;
                for (start_id, count) in index_pairs {
                    for i in 0..count {
                        if pos + entry_size > data.len() {
                            return None;
                        }
                        let t = if w0 == 0 {
                            1
                        } else {
                            read_be_uint(&data[pos..pos + w0])
                        };
                        let f2 = read_be_uint(&data[pos + w0..pos + w0 + w1]);
                        let f3 = if w2 == 0 {
                            0
                        } else {
                            read_be_uint(&data[pos + w0 + w1..pos + entry_size])
                        };
                        pos += entry_size;
                        let id = start_id.checked_add(i)?;
                        max_id = max_id.max(id);
                        match t {
                            0 => {
                                xref_insert_if_empty(
                                    &mut xref,
                                    id,
                                    if f3 == 65535 {
                                        XrefEntry::UnusableFree
                                    } else {
                                        XrefEntry::Free
                                    },
                                )?;
                            }
                            1 => {
                                xref_insert_if_empty(
                                    &mut xref,
                                    id,
                                    XrefEntry::Normal {
                                        offset: u32::try_from(f2).ok()?,
                                        generation: u16::try_from(f3).ok()?,
                                    },
                                )?;
                            }
                            2 => {
                                xref_insert_if_empty(
                                    &mut xref,
                                    id,
                                    XrefEntry::Compressed {
                                        container: u32::try_from(f2).ok()?,
                                        index: u16::try_from(f3).ok()?,
                                    },
                                )?;
                            }
                            _ => {}
                        }
                    }
                }
                let prev = stream
                    .dict
                    .get(b"Prev")
                    .ok()
                    .and_then(|v| v.as_i64().ok())
                    .and_then(|v| usize::try_from(v).ok());
                if trailer.is_none() {
                    trailer = Some(stream.dict.clone());
                }
                cur_offset = prev;
            }
        }

        Some(Self {
            raw,
            xref,
            trailer: trailer?,
            xref_type,
            orig_startxref,
            max_id,
            obj_streams: HashMap::new(),
            obj_streams_bytes: 0,
        })
    }

    fn parse_indirect_raw(
        raw: &[u8],
        offset: usize,
        read_stream_data: bool,
    ) -> Option<(ObjectId, Object)> {
        let mut p = Parser::new(raw, offset);
        let id = p.read_u64()? as u32;
        let generation = p.read_u64()? as u16;
        if p.read_token() != Some(b"obj") {
            return None;
        }
        let obj = p.parse_object(0)?;
        if let Object::Dictionary(dict) = obj {
            if p.read_token() == Some(b"stream") {
                if !read_stream_data {
                    return Some((
                        (id, generation),
                        Object::Stream(Stream {
                            dict,
                            content: Vec::new(),
                            allows_compression: false,
                            start_position: None,
                        }),
                    ));
                }
                let data_start = if raw.get(p.pos..p.pos + 2) == Some(b"\r\n") {
                    p.pos + 2
                } else if raw.get(p.pos) == Some(&b'\n') {
                    p.pos + 1
                } else {
                    return None;
                };
                let len = dict.get(b"Length").ok()?.as_i64().ok()?;
                let len = usize::try_from(len).ok()?;
                let data_end = data_start.checked_add(len)?;
                if data_end > raw.len() {
                    return None;
                }
                return Some((
                    (id, generation),
                    Object::Stream(Stream {
                        dict,
                        content: raw[data_start..data_end].to_vec(),
                        allows_compression: false,
                        start_position: None,
                    }),
                ));
            }
            return Some(((id, generation), Object::Dictionary(dict)));
        }
        Some(((id, generation), obj))
    }

    fn get_object(&mut self, id: ObjectId, read_stream_data: bool) -> Option<Object> {
        self.get_object_depth(id, read_stream_data, 0)
    }

    fn get_object_depth(
        &mut self,
        id: ObjectId,
        read_stream_data: bool,
        depth: usize,
    ) -> Option<Object> {
        if depth >= MAX_OBJ_RESOLVE_DEPTH {
            return None;
        }
        let entry = self.xref.get(id.0 as usize)?.as_ref()?.clone();
        match entry {
            XrefEntry::Normal { offset, .. } => {
                if !read_stream_data {
                    return Some(Self::parse_indirect_raw(self.raw, offset as usize, false)?.1);
                }
                // Handle indirect /Length for streams (e.g. ObjStm).
                let mut p = Parser::new(self.raw, offset as usize);
                let _oid = p.read_u64()?;
                let _gen = p.read_u64()?;
                if p.read_token() != Some(b"obj") {
                    return None;
                }
                let obj = p.parse_object(0)?;
                if let Object::Dictionary(dict) = obj {
                    if p.read_token() == Some(b"stream") {
                        let data_start = if self.raw.get(p.pos..p.pos + 2) == Some(b"\r\n") {
                            p.pos + 2
                        } else if self.raw.get(p.pos) == Some(&b'\n') {
                            p.pos + 1
                        } else {
                            return None;
                        };
                        let len_obj = dict.get(b"Length").ok()?.clone();
                        let len_resolved = self.resolve_obj_depth(&len_obj, false, depth + 1)?;
                        let len = usize::try_from(len_resolved.as_i64().ok()?).ok()?;
                        let data_end = data_start.checked_add(len)?;
                        if data_end > self.raw.len() {
                            return None;
                        }
                        return Some(Object::Stream(Stream {
                            dict,
                            content: self.raw[data_start..data_end].to_vec(),
                            allows_compression: false,
                            start_position: None,
                        }));
                    }
                    return Some(Object::Dictionary(dict));
                }
                Some(obj)
            }
            XrefEntry::Compressed { container, .. } => {
                if !self.obj_streams.contains_key(&container) {
                    let container_obj = self.get_object_depth((container, 0), true, depth + 1)?;
                    let stream = container_obj.as_stream().ok()?;
                    let first =
                        usize::try_from(stream.dict.get(b"First").ok()?.as_i64().ok()?).ok()?;
                    let count = usize::try_from(stream.dict.get(b"N").ok()?.as_i64().ok()?).ok()?;
                    let data = if stream.dict.has(b"Filter") {
                        stream
                            .decompressed_content_with_limit(MAX_DECOMPRESSED_STREAM_BYTES)
                            .ok()?
                    } else {
                        if stream.content.len() > MAX_DECOMPRESSED_STREAM_BYTES {
                            return None;
                        }
                        stream.content.clone()
                    };
                    if first > data.len() || count > MAX_OBJSTM_ENTRIES || count > first / 3 {
                        return None;
                    }
                    let next_total = self.obj_streams_bytes.checked_add(data.len())?;
                    if next_total > MAX_OBJSTM_CACHE_BYTES {
                        return None;
                    }
                    let mut header = Parser::new(&data[..first], 0);
                    let mut offsets = HashMap::with_capacity(count);
                    for _ in 0..count {
                        let oid = u32::try_from(header.read_u64()?).ok()?;
                        let rel = usize::try_from(header.read_u64()?).ok()?;
                        offsets.insert(oid, rel);
                    }
                    self.obj_streams_bytes = next_total;
                    self.obj_streams.insert(
                        container,
                        CachedObjStm {
                            data,
                            first,
                            offsets,
                        },
                    );
                }
                let cached = self.obj_streams.get(&container)?;
                let rel = *cached.offsets.get(&id.0)?;
                let pos = cached.first.checked_add(rel)?;
                let mut p = Parser::new(&cached.data, pos);
                p.parse_object(0)
            }
            XrefEntry::Free | XrefEntry::UnusableFree => None,
        }
    }

    fn resolve_obj(&mut self, obj: &Object, read_stream_data: bool) -> Option<Object> {
        self.resolve_obj_depth(obj, read_stream_data, 0)
    }

    fn resolve_obj_depth(
        &mut self,
        obj: &Object,
        read_stream_data: bool,
        depth: usize,
    ) -> Option<Object> {
        let mut cur = obj.clone();
        for hop in 0..MAX_OBJ_RESOLVE_DEPTH {
            match cur {
                Object::Reference(id) => {
                    cur = self.get_object_depth(id, read_stream_data, depth + hop + 1)?
                }
                other => return Some(other),
            }
        }
        None
    }

    fn find_page(
        &mut self,
        node_id: ObjectId,
        target: &mut usize,
        inherited_resources: Option<Object>,
        inherited_rotate: i64,
        depth: usize,
        visited: &mut std::collections::HashSet<u32>,
    ) -> Option<(ObjectId, Dictionary, Option<Object>, i64)> {
        if depth >= MAX_PAGE_TREE_DEPTH || !visited.insert(node_id.0) {
            return None;
        }
        let dict = self.get_object(node_id, false)?.as_dict().ok()?.clone();
        let kind = dict.get(b"Type").ok()?.as_name().ok()?;
        let resources = dict.get(b"Resources").ok().cloned().or(inherited_resources);
        let rotate = dict
            .get(b"Rotate")
            .ok()
            .and_then(|v| v.as_i64().ok())
            .unwrap_or(inherited_rotate);
        if kind == b"Page" {
            visited.remove(&node_id.0);
            if *target == 0 {
                return Some((node_id, dict, resources, rotate));
            }
            *target -= 1;
            return None;
        }
        if kind == b"Pages" {
            if let Ok(count) = dict.get(b"Count").and_then(Object::as_i64) {
                if count >= 0 && (*target as i64) >= count {
                    *target -= count as usize;
                    visited.remove(&node_id.0);
                    return None;
                }
            }
            let kids_obj = dict.get(b"Kids").ok()?.clone();
            let kids = self.resolve_obj(&kids_obj, false)?.as_array().ok()?.clone();
            for kid in kids {
                let kid_id = kid.as_reference().ok()?;
                if let Some(found) = self.find_page(
                    kid_id,
                    target,
                    resources.clone(),
                    rotate,
                    depth + 1,
                    visited,
                ) {
                    visited.remove(&node_id.0);
                    return Some(found);
                }
            }
        }
        visited.remove(&node_id.0);
        None
    }
}

fn num_f64(o: &Object) -> Option<f64> {
    match *o {
        Object::Integer(i) => Some(i as f64),
        Object::Real(f) => Some(f64::from(f)),
        _ => None,
    }
}

fn rect_4(arr: &[Object]) -> Option<[f64; 4]> {
    if arr.len() != 4 {
        return None;
    }
    Some([
        num_f64(&arr[0])?,
        num_f64(&arr[1])?,
        num_f64(&arr[2])?,
        num_f64(&arr[3])?,
    ])
}

fn matrix_6(arr: &[Object]) -> Option<[f64; 6]> {
    if arr.len() != 6 {
        return None;
    }
    Some([
        num_f64(&arr[0])?,
        num_f64(&arr[1])?,
        num_f64(&arr[2])?,
        num_f64(&arr[3])?,
        num_f64(&arr[4])?,
        num_f64(&arr[5])?,
    ])
}

fn widget_has_fallback_visual(mini: &mut MiniPdf<'_>, wd: &Dictionary) -> bool {
    if let Ok(mk_obj) = wd.get(b"MK") {
        if let Some(Object::Dictionary(mk)) = mini.resolve_obj(mk_obj, false) {
            for key in [b"BG".as_slice(), b"BC".as_slice()] {
                if let Ok(arr_obj) = mk.get(key) {
                    if let Some(Object::Array(arr)) = mini.resolve_obj(arr_obj, false) {
                        if !arr.is_empty() {
                            return true;
                        }
                    }
                }
            }
        }
    }
    let check_v = |mini: &mut MiniPdf<'_>, d: &Dictionary| -> bool {
        let Ok(v_obj) = d.get(b"V") else {
            return false;
        };
        let Some(v) = mini.resolve_obj(v_obj, false) else {
            return true;
        };
        match v {
            Object::String(bytes, _) => !bytes.is_empty(),
            Object::Name(n) => !n.is_empty() && n.as_slice() != b"Off",
            Object::Array(a) => !a.is_empty(),
            Object::Null => false,
            _ => true,
        }
    };
    if check_v(mini, wd) {
        return true;
    }
    if let Ok(parent_ref) = wd.get(b"Parent").and_then(Object::as_reference) {
        if let Some(Object::Dictionary(parent)) = mini.get_object(parent_ref, false) {
            if check_v(mini, &parent) {
                return true;
            }
        }
    }
    false
}

/// Flatten visible widget annotations on `page` (0-indexed) directly into the
/// page's `/Contents` stream using an ISO 32000-1 incremental update appended to
/// `raw`. Returns `Some((patched_bytes, all_annots_removed))` on success, or
/// `None` if nothing needed flattening or the PDF requires PDFium fallback.
pub(crate) fn flatten_page_widgets(raw: &[u8], page: i32) -> Option<(Vec<u8>, bool)> {
    let target_idx = usize::try_from(page).ok()?;
    let mut mini = MiniPdf::open(raw)?;
    let root_id = mini.trailer.get(b"Root").ok()?.as_reference().ok()?;
    let catalog = mini.get_object(root_id, false)?.as_dict().ok()?.clone();
    let pages_id = catalog.get(b"Pages").ok()?.as_reference().ok()?;
    let mut remaining_target = target_idx;
    let mut visited_pages = std::collections::HashSet::new();
    let (page_id, mut page_dict, inherited_resources, rotate) = mini.find_page(
        pages_id,
        &mut remaining_target,
        None,
        0,
        0,
        &mut visited_pages,
    )?;

    let annots_obj = page_dict.get(b"Annots").ok()?.clone();
    let annots_arr = mini
        .resolve_obj(&annots_obj, false)?
        .as_array()
        .ok()?
        .clone();
    if annots_arr.is_empty() {
        return None;
    }

    let page_rotate = rotate.rem_euclid(360);
    let mut remaining_annots: Vec<Object> = Vec::new();
    let mut flattened_xobjs: Vec<(Vec<u8>, ObjectId)> = Vec::new();
    let mut draw_ops = String::new();
    let mut flattened_count = 0usize;

    // Resolve existing /Resources and /XObject map to avoid resource-name collisions.
    let (mut resources_dict, resources_ref_id) = match inherited_resources {
        Some(Object::Reference(rid)) => {
            let d = mini.get_object(rid, false)?.as_dict().ok()?.clone();
            (d, Some(rid))
        }
        Some(Object::Dictionary(d)) => (d, None),
        _ => (Dictionary::new(), None),
    };
    let mut xobj_dict = match resources_dict.get(b"XObject").ok().cloned() {
        Some(obj) => mini.resolve_obj(&obj, false)?.as_dict().ok()?.clone(),
        None => Dictionary::new(),
    };

    let mut xobj_seq = 0usize;
    for annot_entry in annots_arr {
        let Some(Object::Dictionary(wd)) = mini.resolve_obj(&annot_entry, false) else {
            remaining_annots.push(annot_entry);
            continue;
        };
        let is_widget = wd
            .get(b"Subtype")
            .ok()
            .and_then(|v| v.as_name().ok())
            .is_some_and(|n| n == b"Widget");
        if !is_widget {
            remaining_annots.push(annot_entry);
            continue;
        }
        let flags = wd
            .get(b"F")
            .ok()
            .and_then(|v| mini.resolve_obj(v, false))
            .and_then(|v| v.as_i64().ok())
            .unwrap_or(0);
        // FLAT_NORMALDISPLAY: Hidden (bit 2 = 2) and NoView (bit 6 = 32) are not drawn.
        if (flags & 2) != 0 || (flags & 32) != 0 {
            flattened_count += 1;
            continue;
        }
        if page_rotate != 0 && ((flags & 16) != 0 || (flags & 8) != 0) {
            remaining_annots.push(annot_entry);
            continue;
        }
        let Some(rect) = wd
            .get(b"Rect")
            .ok()
            .and_then(|v| mini.resolve_obj(v, false))
            .and_then(|v| v.as_array().ok().and_then(|a| rect_4(a)))
        else {
            remaining_annots.push(annot_entry);
            continue;
        };
        let rx0 = rect[0].min(rect[2]);
        let rx1 = rect[0].max(rect[2]);
        let ry0 = rect[1].min(rect[3]);
        let ry1 = rect[1].max(rect[3]);
        if rx1 - rx0 <= 1e-6 || ry1 - ry0 <= 1e-6 {
            flattened_count += 1;
            continue;
        }

        // Resolve /AP /N appearance Form XObject stream reference.
        let mut ap_stream_id: Option<ObjectId> = None;
        let mut needs_fallback = false;
        let resolve_ap_subdict = |mini: &mut MiniPdf<'_>,
                                  wd: &Dictionary,
                                  sub: &Dictionary,
                                  ap_stream_id: &mut Option<ObjectId>,
                                  needs_fallback: &mut bool| {
            let as_resolved = wd.get(b"AS").ok().and_then(|v| mini.resolve_obj(v, false));
            let Some(Object::Name(as_name)) = as_resolved else {
                *needs_fallback = true;
                return;
            };
            match sub.get(&as_name) {
                Ok(Object::Reference(state_id)) => {
                    if matches!(mini.get_object(*state_id, false), Some(Object::Stream(_))) {
                        *ap_stream_id = Some(*state_id);
                    } else {
                        *needs_fallback = true;
                    }
                }
                Err(_) if as_name.as_slice() == b"Off" => {
                    if widget_has_fallback_visual(mini, wd) {
                        *needs_fallback = true;
                    }
                }
                _ => *needs_fallback = true,
            }
        };
        if let Ok(ap_obj) = wd.get(b"AP") {
            if let Some(Object::Dictionary(ap)) = mini.resolve_obj(ap_obj, false) {
                if let Ok(n_obj) = ap.get(b"N") {
                    match n_obj {
                        Object::Reference(id) => match mini.get_object(*id, false) {
                            Some(Object::Stream(_)) => ap_stream_id = Some(*id),
                            Some(Object::Dictionary(sub)) => resolve_ap_subdict(
                                &mut mini,
                                &wd,
                                &sub,
                                &mut ap_stream_id,
                                &mut needs_fallback,
                            ),
                            _ => needs_fallback = true,
                        },
                        Object::Dictionary(sub) => resolve_ap_subdict(
                            &mut mini,
                            &wd,
                            sub,
                            &mut ap_stream_id,
                            &mut needs_fallback,
                        ),
                        _ => needs_fallback = true,
                    }
                } else if widget_has_fallback_visual(&mut mini, &wd) {
                    needs_fallback = true;
                }
            } else if widget_has_fallback_visual(&mut mini, &wd) {
                needs_fallback = true;
            }
        } else if widget_has_fallback_visual(&mut mini, &wd) {
            needs_fallback = true;
        }

        if needs_fallback {
            remaining_annots.push(annot_entry);
            continue;
        }

        let Some(ap_id) = ap_stream_id else {
            // Visible widget with empty/Off state and no fallback visuals: drop cleanly.
            flattened_count += 1;
            continue;
        };

        let Some(Object::Stream(ap_stream)) = mini.get_object(ap_id, false) else {
            remaining_annots.push(annot_entry);
            continue;
        };
        if let Ok(subtype) = ap_stream.dict.get(b"Subtype").and_then(Object::as_name) {
            if subtype != b"Form" {
                remaining_annots.push(annot_entry);
                continue;
            }
        }
        let Some(bbox) = ap_stream
            .dict
            .get(b"BBox")
            .ok()
            .and_then(|v| mini.resolve_obj(v, false))
            .and_then(|v| v.as_array().ok().and_then(|a| rect_4(a)))
        else {
            remaining_annots.push(annot_entry);
            continue;
        };
        let mat = ap_stream
            .dict
            .get(b"Matrix")
            .ok()
            .and_then(|v| mini.resolve_obj(v, false))
            .and_then(|v| v.as_array().ok().and_then(|a| matrix_6(a)))
            .unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

        // ISO 32000-1 §12.5.5: transform BBox corners by Form /Matrix, then map
        // the transformed axis-aligned bounding box onto the annotation /Rect.
        let corners = [
            (bbox[0], bbox[1]),
            (bbox[2], bbox[1]),
            (bbox[2], bbox[3]),
            (bbox[0], bbox[3]),
        ];
        let mut tx0 = f64::INFINITY;
        let mut ty0 = f64::INFINITY;
        let mut tx1 = f64::NEG_INFINITY;
        let mut ty1 = f64::NEG_INFINITY;
        for (x, y) in corners {
            let xp = mat[0] * x + mat[2] * y + mat[4];
            let yp = mat[1] * x + mat[3] * y + mat[5];
            tx0 = tx0.min(xp);
            ty0 = ty0.min(yp);
            tx1 = tx1.max(xp);
            ty1 = ty1.max(yp);
        }
        let tw = tx1 - tx0;
        let th = ty1 - ty0;
        if !tw.is_finite() || !th.is_finite() || tw <= 1e-6 || th <= 1e-6 {
            flattened_count += 1;
            continue;
        }
        let sx = (rx1 - rx0) / tw;
        let sy = (ry1 - ry0) / th;
        let tx = rx0 - sx * tx0;
        let ty = ry0 - sy * ty0;
        // Decline fast flattening if fixed-precision formatting would collapse
        // a tiny nonzero scale or emit non-finite coordinates.
        if !sx.is_finite()
            || !sy.is_finite()
            || !tx.is_finite()
            || !ty.is_finite()
            || sx.abs() < 1e-5
            || sy.abs() < 1e-5
        {
            return None;
        }

        let res_name = loop {
            let cand = format!("MPMBW{xobj_seq}");
            xobj_seq += 1;
            if !xobj_dict.has(cand.as_bytes()) {
                break cand;
            }
        };
        xobj_dict.set(res_name.as_bytes().to_vec(), Object::Reference(ap_id));
        flattened_xobjs.push((res_name.as_bytes().to_vec(), ap_id));
        use std::fmt::Write;
        let _ = writeln!(
            draw_ops,
            "q {sx:.6} 0 0 {sy:.6} {tx:.6} {ty:.6} cm /{res_name} Do Q"
        );
        flattened_count += 1;
    }

    // Decline partial flattening when any annotation remains, because PDFium
    // renders remaining annotations above `/Contents`, which would invert
    // stacking order relative to widgets flattened into `/Contents`.
    if flattened_count == 0 || !remaining_annots.is_empty() {
        return None;
    }

    // Build a minimal ISO 32000-1 incremental update appended to `raw`.
    let mut max_id = mini.max_id;
    let mut new_objects: Vec<(ObjectId, Object)> = Vec::with_capacity(4);

    if !draw_ops.is_empty() {
        // Wrap existing page /Contents with `q` ... `Q` so unclosed graphics state
        // in page content streams cannot affect flattened widget placements.
        let mut contents_refs: Vec<Object> = match page_dict.get(b"Contents").ok().cloned() {
            Some(Object::Reference(cid)) => match mini.get_object(cid, false) {
                Some(Object::Array(arr)) => arr,
                _ => vec![Object::Reference(cid)],
            },
            Some(Object::Array(arr)) => arr,
            _ => Vec::new(),
        };

        let mut draw_bytes = Vec::with_capacity(draw_ops.len() + 4);
        if !contents_refs.is_empty() {
            max_id = max_id.saturating_add(1);
            let q_id = (max_id, 0);
            new_objects.push((
                q_id,
                Object::Stream(Stream::new(dictionary! {}, b"q\n".to_vec())),
            ));
            contents_refs.insert(0, Object::Reference(q_id));
            draw_bytes.extend_from_slice(b"Q\n");
        }
        draw_bytes.extend_from_slice(draw_ops.as_bytes());
        max_id = max_id.saturating_add(1);
        let draw_id = (max_id, 0);
        new_objects.push((
            draw_id,
            Object::Stream(Stream::new(dictionary! {}, draw_bytes)),
        ));
        contents_refs.push(Object::Reference(draw_id));
        page_dict.set("Contents", Object::Array(contents_refs));

        resources_dict.set("XObject", Object::Dictionary(xobj_dict));
        if let Some(rid) = resources_ref_id {
            // Allocate a fresh Resources object so shared parent Resources are never mutated.
            let _ = rid;
            max_id = max_id.saturating_add(1);
            let new_res_id = (max_id, 0);
            new_objects.push((new_res_id, Object::Dictionary(resources_dict)));
            page_dict.set("Resources", Object::Reference(new_res_id));
        } else {
            page_dict.set("Resources", Object::Dictionary(resources_dict));
        }
    }

    let all_removed = remaining_annots.is_empty();
    if all_removed {
        page_dict.remove(b"Annots");
    } else {
        page_dict.set("Annots", Object::Array(remaining_annots));
    }
    new_objects.push((page_id, Object::Dictionary(page_dict)));

    // Emit ONLY the incremental tail (offsets computed relative to `raw.len()`),
    // so PDFium can read `(raw, tail)` directly via `FPDF_LoadCustomDocument`
    // without allocating or copying a multi-megabyte buffer.
    let mut tail = Vec::with_capacity(draw_ops.len() + flattened_xobjs.len() * 24 + 1024);
    if !raw.ends_with(b"\n") {
        tail.push(b'\n');
    }

    let mut xref = Xref::new(max_id.saturating_add(1), mini.xref_type);
    for (id, obj) in &new_objects {
        let abs_offset = (raw.len() + tail.len()) as u32;
        xref.insert(
            id.0,
            XrefEntry::Normal {
                offset: abs_offset,
                generation: id.1,
            },
        );
        use std::io::Write;
        let _ = writeln!(tail, "{} {} obj", id.0, id.1);
        fast_write::write_object(&mut tail, obj);
        tail.extend_from_slice(b"\nendobj\n");
    }

    let xref_start = raw.len() + tail.len();
    let mut trailer = mini.trailer;
    trailer.remove(b"XRefStm");
    trailer.remove(b"Length");
    trailer.remove(b"Filter");
    trailer.remove(b"DecodeParms");
    trailer.remove(b"W");
    trailer.remove(b"Index");
    trailer.remove(b"Type");
    trailer.set("Prev", mini.orig_startxref as i64);

    use std::io::Write;
    match mini.xref_type {
        XrefType::CrossReferenceTable => {
            fast_write::write_incremental_xref_table_pub(&mut tail, &xref, &mut trailer, max_id);
        }
        XrefType::CrossReferenceStream => {
            fast_write::write_xref_stream_at_offset(
                &mut tail,
                &mut xref,
                &mut trailer,
                &mut max_id,
                xref_start as u32,
            );
        }
    }
    let _ = write!(tail, "\nstartxref\n{xref_start}\n%%EOF\n");
    Some((tail, all_removed))
}

use lopdf::dictionary;
