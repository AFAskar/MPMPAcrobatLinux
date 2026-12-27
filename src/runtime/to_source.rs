//! Native QuickJS `Object.prototype.toSource` implementation and native
//! `String.prototype.replace` fast-path dispatcher.
//!
//! MPMB's `newObj()` clones massive lookup tables (`SpellsList`, `MagicItemsList`,
//! `ClassList`, etc.) via `eval(obj.toSource())` during startup and workflows.
//! Walking QuickJS values directly via the C API avoids intermediate Rust
//! `String` allocations while preserving exact Acrobat/SpiderMonkey `toSource`
//! semantics.
use rquickjs::{qjs, Ctx, Exception, Function, Object, Value};
use std::ptr;

const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

#[inline]
fn push_u16_escape<'js>(
    ctx: &Ctx<'js>,
    state: &mut SourceState<'_>,
    u: u16,
) -> rquickjs::Result<()> {
    let esc = [
        b'\\',
        b'u',
        HEX_LOWER[((u >> 12) & 0xF) as usize],
        HEX_LOWER[((u >> 8) & 0xF) as usize],
        HEX_LOWER[((u >> 4) & 0xF) as usize],
        HEX_LOWER[(u & 0xF) as usize],
    ];
    // Safety: pure ASCII.
    state.push_str(ctx, unsafe { std::str::from_utf8_unchecked(&esc) })
}

/// Append a JSON/JS string literal from QuickJS's WTF-8/CESU-8 bytes with all
/// non-ASCII UTF-16 code units (including unpaired surrogates) escaped as
/// `\uXXXX`, enforcing output byte limits on actual emitted bytes and checking
/// the execution budget during long strings.
fn push_source_bytes<'js>(
    ctx: &Ctx<'js>,
    state: &mut SourceState<'_>,
    bytes: &[u8],
) -> rquickjs::Result<()> {
    state.push_char(ctx, '"')?;
    let mut start = 0usize;
    let mut i = 0usize;
    let mut next_budget_check = 4096usize;
    while i < bytes.len() {
        if i >= next_budget_check {
            state.check_budget(ctx)?;
            next_budget_check = i.saturating_add(4096);
        }
        let b = bytes[i];
        if (0x20..0x7F).contains(&b) && b != b'"' && b != b'\\' {
            i += 1;
            continue;
        }
        if start < i {
            // Safety: bytes[start..i] are all ASCII 0x20..0x7F.
            let chunk = unsafe { std::str::from_utf8_unchecked(&bytes[start..i]) };
            state.push_str(ctx, chunk)?;
        }
        if b < 0x80 {
            match b {
                b'"' => state.push_str(ctx, "\\\"")?,
                b'\\' => state.push_str(ctx, "\\\\")?,
                0x08 => state.push_str(ctx, "\\b")?,
                0x0C => state.push_str(ctx, "\\f")?,
                b'\n' => state.push_str(ctx, "\\n")?,
                b'\r' => state.push_str(ctx, "\\r")?,
                b'\t' => state.push_str(ctx, "\\t")?,
                _ => push_u16_escape(ctx, state, u16::from(b))?,
            }
            i += 1;
            start = i;
        } else if b & 0xE0 == 0xC0 && i + 1 < bytes.len() && (bytes[i + 1] & 0xC0) == 0x80 {
            let cp = ((u32::from(b & 0x1F)) << 6) | u32::from(bytes[i + 1] & 0x3F);
            push_u16_escape(ctx, state, cp as u16)?;
            i += 2;
            start = i;
        } else if b & 0xF0 == 0xE0
            && i + 2 < bytes.len()
            && (bytes[i + 1] & 0xC0) == 0x80
            && (bytes[i + 2] & 0xC0) == 0x80
        {
            // Decodes both BMP scalar values and WTF-8/CESU-8 lone surrogates (0xD800..=0xDFFF).
            let cp = ((u32::from(b & 0x0F)) << 12)
                | ((u32::from(bytes[i + 1] & 0x3F)) << 6)
                | u32::from(bytes[i + 2] & 0x3F);
            push_u16_escape(ctx, state, cp as u16)?;
            i += 3;
            start = i;
        } else if b & 0xF8 == 0xF0
            && i + 3 < bytes.len()
            && (bytes[i + 1] & 0xC0) == 0x80
            && (bytes[i + 2] & 0xC0) == 0x80
            && (bytes[i + 3] & 0xC0) == 0x80
        {
            let cp = ((u32::from(b & 0x07)) << 18)
                | ((u32::from(bytes[i + 1] & 0x3F)) << 12)
                | ((u32::from(bytes[i + 2] & 0x3F)) << 6)
                | u32::from(bytes[i + 3] & 0x3F);
            if (0x10000..=0x10FFFF).contains(&cp) {
                let adj = cp - 0x10000;
                push_u16_escape(ctx, state, (0xD800 + (adj >> 10)) as u16)?;
                push_u16_escape(ctx, state, (0xDC00 + (adj & 0x3FF)) as u16)?;
            } else {
                push_u16_escape(ctx, state, 0xFFFD)?;
            }
            i += 4;
            start = i;
        } else {
            push_u16_escape(ctx, state, 0xFFFD)?;
            i += 1;
            start = i;
        }
    }
    if start < bytes.len() {
        let chunk = unsafe { std::str::from_utf8_unchecked(&bytes[start..]) };
        state.push_str(ctx, chunk)?;
    }
    state.push_char(ctx, '"')
}

#[inline]
fn push_i64<'js>(ctx: &Ctx<'js>, state: &mut SourceState<'_>, n: i64) -> rquickjs::Result<()> {
    if n == 0 {
        return state.push_char(ctx, '0');
    }
    let mut buf = [0u8; 24];
    let neg = n < 0;
    let mut u = if neg {
        n.wrapping_neg() as u64
    } else {
        n as u64
    };
    let mut idx = buf.len();
    while u > 0 {
        idx -= 1;
        buf[idx] = b'0' + (u % 10) as u8;
        u /= 10;
    }
    if neg {
        idx -= 1;
        buf[idx] = b'-';
    }
    // Safety: ASCII digits and optional '-'.
    let s = unsafe { std::str::from_utf8_unchecked(&buf[idx..]) };
    state.push_str(ctx, s)
}

struct Protos<'js> {
    object_proto_ptr: usize,
    regexp_ctor: Value<'js>,
    date_ctor: Value<'js>,
    error_ctor: Value<'js>,
    on_error: Option<Function<'js>>,
}

impl<'js> Protos<'js> {
    fn from_ctx(ctx: &Ctx<'js>, on_error: Option<Function<'js>>) -> rquickjs::Result<Self> {
        let globals = ctx.globals();
        let object_ctor: Object<'js> = globals.get("Object")?;
        let object_proto: Value<'js> = object_ctor.get("prototype")?;
        let object_proto_ptr = unsafe { object_proto.as_raw().u.ptr as usize };
        let regexp_ctor: Value<'js> = globals.get("RegExp")?;
        let date_ctor: Value<'js> = globals.get("Date")?;
        let error_ctor: Value<'js> = globals.get("Error")?;
        Ok(Self {
            object_proto_ptr,
            regexp_ctor,
            date_ctor,
            error_ctor,
            on_error,
        })
    }
}

const MAX_TO_SOURCE_DEPTH: usize = 128;
const MAX_TO_SOURCE_ITEMS: usize = 2_000_000;
const MAX_TO_SOURCE_BYTES: usize = 64 * 1024 * 1024;

struct SourceState<'a> {
    seen: Vec<usize>,
    items: usize,
    out: String,
    budget: Option<&'a super::ExecutionBudget>,
}

impl<'a> SourceState<'a> {
    fn check_budget<'js>(&self, ctx: &Ctx<'js>) -> rquickjs::Result<()> {
        if let Some(budget) = self.budget {
            if budget.is_expired() {
                return Err(Exception::throw_message(ctx, "interrupted"));
            }
        }
        Ok(())
    }

    fn check_step<'js>(&mut self, ctx: &Ctx<'js>) -> rquickjs::Result<()> {
        self.items += 1;
        if self.items > MAX_TO_SOURCE_ITEMS {
            return Err(Exception::throw_range(ctx, "toSource item limit exceeded"));
        }
        if self.out.len() > MAX_TO_SOURCE_BYTES {
            return Err(Exception::throw_range(
                ctx,
                "toSource output size limit exceeded",
            ));
        }
        if self.items & 0xFFF == 0 {
            self.check_budget(ctx)?;
        }
        Ok(())
    }

    fn check_bytes<'js>(&self, ctx: &Ctx<'js>, extra: usize) -> rquickjs::Result<()> {
        if self.out.len().saturating_add(extra) > MAX_TO_SOURCE_BYTES {
            return Err(Exception::throw_range(
                ctx,
                "toSource output size limit exceeded",
            ));
        }
        Ok(())
    }

    #[inline]
    fn push_str<'js>(&mut self, ctx: &Ctx<'js>, s: &str) -> rquickjs::Result<()> {
        self.check_bytes(ctx, s.len())?;
        self.out.push_str(s);
        Ok(())
    }

    #[inline]
    fn push_char<'js>(&mut self, ctx: &Ctx<'js>, ch: char) -> rquickjs::Result<()> {
        self.check_bytes(ctx, ch.len_utf8())?;
        self.out.push(ch);
        Ok(())
    }
}

unsafe fn write_raw_value<'js>(
    ctx: &Ctx<'js>,
    raw_ctx: *mut qjs::JSContext,
    raw: qjs::JSValue,
    protos: &Protos<'js>,
    state: &mut SourceState<'_>,
) -> rquickjs::Result<()> {
    state.check_step(ctx)?;
    let tag = qjs::JS_VALUE_GET_NORM_TAG(raw);
    match tag {
        qjs::JS_TAG_UNINITIALIZED | qjs::JS_TAG_UNDEFINED => state.push_str(ctx, "undefined"),
        qjs::JS_TAG_NULL => state.push_str(ctx, "null"),
        qjs::JS_TAG_BOOL => state.push_str(
            ctx,
            if qjs::JS_VALUE_GET_BOOL(raw) {
                "true"
            } else {
                "false"
            },
        ),
        qjs::JS_TAG_INT => push_i64(ctx, state, i64::from(qjs::JS_VALUE_GET_INT(raw))),
        qjs::JS_TAG_FLOAT64 => {
            let f = qjs::JS_VALUE_GET_FLOAT64(raw);
            if !f.is_finite() {
                state.push_str(ctx, "null")
            } else if f == 0.0 {
                state.push_char(ctx, '0')
            } else if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
                push_i64(ctx, state, f as i64)
            } else {
                let mut len: qjs::size_t = 0;
                let cstr = qjs::JS_ToCStringLen2(raw_ctx, &mut len, raw, false);
                if cstr.is_null() {
                    return Err(rquickjs::Error::Exception);
                }
                let slice = std::slice::from_raw_parts(cstr.cast::<u8>(), len as usize);
                let res = if let Ok(s) = std::str::from_utf8(slice) {
                    state.push_str(ctx, s)
                } else {
                    let owned = String::from_utf8_lossy(slice);
                    state.push_str(ctx, &owned)
                };
                qjs::JS_FreeCString(raw_ctx, cstr);
                res
            }
        }
        qjs::JS_TAG_STRING | qjs::JS_TAG_STRING_ROPE => {
            let mut len: qjs::size_t = 0;
            let cstr = qjs::JS_ToCStringLen2(raw_ctx, &mut len, raw, false);
            if cstr.is_null() {
                return Err(rquickjs::Error::Exception);
            }
            let slice = std::slice::from_raw_parts(cstr.cast::<u8>(), len as usize);
            let res = push_source_bytes(ctx, state, slice);
            qjs::JS_FreeCString(raw_ctx, cstr);
            res
        }
        qjs::JS_TAG_OBJECT => {
            if qjs::JS_IsFunction(raw_ctx, raw) {
                let mut len: qjs::size_t = 0;
                let cstr = qjs::JS_ToCStringLen2(raw_ctx, &mut len, raw, false);
                if cstr.is_null() {
                    return Err(rquickjs::Error::Exception);
                }
                let slice = std::slice::from_raw_parts(cstr.cast::<u8>(), len as usize);
                let res = if let Ok(s) = std::str::from_utf8(slice) {
                    state.push_str(ctx, s)
                } else {
                    let owned = String::from_utf8_lossy(slice);
                    state.push_str(ctx, &owned)
                };
                qjs::JS_FreeCString(raw_ctx, cstr);
                return res;
            }
            let ptr_id = qjs::JS_VALUE_GET_PTR(raw) as usize;
            if qjs::JS_IsArray(raw) {
                if state.seen.contains(&ptr_id) {
                    return Err(Exception::throw_message(ctx, "cyclic toSource"));
                }
                if state.seen.len() >= MAX_TO_SOURCE_DEPTH {
                    return Err(Exception::throw_range(
                        ctx,
                        "Maximum call stack size exceeded",
                    ));
                }
                state.seen.push(ptr_id);
                let mut arr_len = 0i64;
                if qjs::JS_GetLength(raw_ctx, raw, &mut arr_len) < 0 {
                    state.seen.pop();
                    return Err(rquickjs::Error::Exception);
                }
                if arr_len < 0 || (arr_len as usize) > MAX_TO_SOURCE_ITEMS {
                    state.seen.pop();
                    return Err(Exception::throw_range(
                        ctx,
                        "toSource array length limit exceeded",
                    ));
                }
                let len = arr_len as u32;
                if let Err(e) = state.push_char(ctx, '[') {
                    state.seen.pop();
                    return Err(e);
                }
                let mut last_present = true;
                for i in 0..len {
                    if i > 0 {
                        if let Err(e) = state.push_char(ctx, ',') {
                            state.seen.pop();
                            return Err(e);
                        }
                    }
                    let atom = qjs::JS_NewAtomUInt32(raw_ctx, i);
                    let has = qjs::JS_HasProperty(raw_ctx, raw, atom);
                    qjs::JS_FreeAtom(raw_ctx, atom);
                    if has < 0 {
                        state.seen.pop();
                        return Err(rquickjs::Error::Exception);
                    }
                    if has == 0 {
                        if let Err(e) = state.check_step(ctx) {
                            state.seen.pop();
                            return Err(e);
                        }
                        last_present = false;
                        continue;
                    }
                    last_present = true;
                    let item = qjs::JS_GetPropertyUint32(raw_ctx, raw, i);
                    if qjs::JS_IsException(item) {
                        state.seen.pop();
                        return Err(rquickjs::Error::Exception);
                    }
                    let res = write_raw_value(ctx, raw_ctx, item, protos, state);
                    qjs::JS_FreeValue(raw_ctx, item);
                    if res.is_err() {
                        state.seen.pop();
                        return res;
                    }
                }
                if len > 0 && !last_present {
                    if let Err(e) = state.push_char(ctx, ',') {
                        state.seen.pop();
                        return Err(e);
                    }
                }
                state.seen.pop();
                return state.push_char(ctx, ']');
            }

            let proto = qjs::JS_GetPrototype(raw_ctx, raw);
            let is_plain_object = !qjs::JS_IsException(proto)
                && qjs::JS_VALUE_GET_TAG(proto) == qjs::JS_TAG_OBJECT
                && (qjs::JS_VALUE_GET_PTR(proto) as usize) == protos.object_proto_ptr;
            qjs::JS_FreeValue(raw_ctx, proto);

            if !is_plain_object {
                let dup = qjs::JS_DupValue(raw_ctx, raw);
                let val = Value::from_raw(ctx.clone(), dup);
                if let Some(obj) = val.as_object() {
                    if obj.is_instance_of(&protos.regexp_ctor) {
                        let to_str: Function<'js> = obj.get("toString")?;
                        let text: String = to_str.call((rquickjs::function::This(obj.clone()),))?;
                        state.push_str(ctx, &text)?;
                        return Ok(());
                    }
                    if obj.is_instance_of(&protos.date_ctor) {
                        let get_time: Function<'js> = obj.get("getTime")?;
                        let t: Value<'js> =
                            get_time.call((rquickjs::function::This(obj.clone()),))?;
                        state.push_str(ctx, "(new Date(")?;
                        if let Some(i) = t.as_int() {
                            push_i64(ctx, state, i64::from(i))?;
                        } else if let Some(f) = t.as_float() {
                            if f.is_nan() {
                                state.push_str(ctx, "NaN")?;
                            } else if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
                                push_i64(ctx, state, f as i64)?;
                            } else {
                                let formatted = format!("{f}");
                                state.push_str(ctx, &formatted)?;
                            }
                        } else {
                            state.push_str(ctx, "NaN")?;
                        }
                        state.push_str(ctx, "))")?;
                        return Ok(());
                    }
                    if obj.is_error() || obj.is_instance_of(&protos.error_ctor) {
                        if let Some(cb) = &protos.on_error {
                            let _: Value<'js> = cb.call((val.clone(),))?;
                        }
                        let name: String = obj
                            .get::<_, Value<'js>>("name")
                            .ok()
                            .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()))
                            .unwrap_or_else(|| "Error".to_owned());
                        state.push_str(ctx, "(new ")?;
                        state.push_str(ctx, &name)?;
                        state.push_char(ctx, '(')?;
                        let msg_raw = qjs::JS_GetPropertyStr(raw_ctx, raw, c"message".as_ptr());
                        if qjs::JS_IsException(msg_raw) {
                            let exc = qjs::JS_GetException(raw_ctx);
                            qjs::JS_FreeValue(raw_ctx, exc);
                            push_source_bytes(ctx, state, b"")?;
                        } else if qjs::JS_IsString(msg_raw) {
                            let mut mlen: qjs::size_t = 0;
                            let mptr = qjs::JS_ToCStringLen2(raw_ctx, &mut mlen, msg_raw, false);
                            let mres = if mptr.is_null() {
                                Err(rquickjs::Error::Exception)
                            } else {
                                let mslice =
                                    std::slice::from_raw_parts(mptr.cast::<u8>(), mlen as usize);
                                let r = push_source_bytes(ctx, state, mslice);
                                qjs::JS_FreeCString(raw_ctx, mptr);
                                r
                            };
                            qjs::JS_FreeValue(raw_ctx, msg_raw);
                            mres?;
                        } else {
                            qjs::JS_FreeValue(raw_ctx, msg_raw);
                            push_source_bytes(ctx, state, b"")?;
                        }
                        state.push_str(ctx, "))")?;
                        return Ok(());
                    }
                }
            }

            if state.seen.contains(&ptr_id) {
                return Err(Exception::throw_message(ctx, "cyclic toSource"));
            }
            if state.seen.len() >= MAX_TO_SOURCE_DEPTH {
                return Err(Exception::throw_range(
                    ctx,
                    "Maximum call stack size exceeded",
                ));
            }
            let is_root = state.seen.is_empty();
            state.seen.push(ptr_id);
            if is_root {
                if let Err(e) = state.push_char(ctx, '(') {
                    state.seen.pop();
                    return Err(e);
                }
            }
            if let Err(e) = state.push_char(ctx, '{') {
                state.seen.pop();
                return Err(e);
            }
            let mut ptab: *mut qjs::JSPropertyEnum = ptr::null_mut();
            let mut plen: u32 = 0;
            if qjs::JS_GetOwnPropertyNames(
                raw_ctx,
                &mut ptab,
                &mut plen,
                raw,
                (qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_ENUM_ONLY) as i32,
            ) < 0
            {
                state.seen.pop();
                return Err(rquickjs::Error::Exception);
            }
            let props = if plen > 0 && !ptab.is_null() {
                std::slice::from_raw_parts(ptab, plen as usize)
            } else {
                &[]
            };
            let mut res: rquickjs::Result<()> = Ok(());
            for (i, prop) in props.iter().enumerate() {
                if i > 0 {
                    if let Err(e) = state.push_char(ctx, ',') {
                        res = Err(e);
                        break;
                    }
                }
                let mut klen: qjs::size_t = 0;
                let kptr = qjs::JS_AtomToCStringLen(raw_ctx, &mut klen, prop.atom);
                if kptr.is_null() {
                    res = Err(rquickjs::Error::Exception);
                    break;
                }
                let kslice = std::slice::from_raw_parts(kptr.cast::<u8>(), klen as usize);
                let kres = push_source_bytes(ctx, state, kslice);
                qjs::JS_FreeCString(raw_ctx, kptr);
                if kres.is_err() {
                    res = kres;
                    break;
                }
                if let Err(e) = state.push_char(ctx, ':') {
                    res = Err(e);
                    break;
                }
                let v = qjs::JS_GetProperty(raw_ctx, raw, prop.atom);
                if qjs::JS_IsException(v) {
                    res = Err(rquickjs::Error::Exception);
                    break;
                }
                let wres = write_raw_value(ctx, raw_ctx, v, protos, state);
                qjs::JS_FreeValue(raw_ctx, v);
                if wres.is_err() {
                    res = wres;
                    break;
                }
            }
            if !ptab.is_null() {
                qjs::JS_FreePropertyEnum(raw_ctx, ptab, plen);
            }
            state.seen.pop();
            res?;
            state.push_char(ctx, '}')?;
            if is_root {
                state.push_char(ctx, ')')?;
            }
            Ok(())
        }
        _ => {
            let dup = qjs::JS_DupValue(raw_ctx, raw);
            let val = Value::from_raw(ctx.clone(), dup);
            if let Some(s) = ctx.json_stringify(val)? {
                let text = s.to_string()?;
                state.push_str(ctx, &text)
            } else {
                state.push_str(ctx, "undefined")
            }
        }
    }
}

pub(super) fn native_to_source_with_budget<'js>(
    ctx: Ctx<'js>,
    val: Value<'js>,
    on_error: rquickjs::function::Opt<Function<'js>>,
    budget: Option<&super::ExecutionBudget>,
) -> rquickjs::Result<String> {
    let protos = Protos::from_ctx(&ctx, on_error.0)?;
    let mut state = SourceState {
        seen: Vec::with_capacity(16),
        items: 0,
        out: String::with_capacity(256),
        budget,
    };
    let raw_ctx = ctx.as_raw().as_ptr();
    unsafe { write_raw_value(&ctx, raw_ctx, val.as_raw(), &protos, &mut state)? };
    Ok(state.out)
}

unsafe extern "C" fn fast_string_replace(
    ctx: *mut qjs::JSContext,
    this_val: qjs::JSValue,
    argc: std::ffi::c_int,
    argv: *mut qjs::JSValue,
    _magic: std::ffi::c_int,
    func_data: *mut qjs::JSValue,
) -> qjs::JSValue {
    // Fast path: non-function replacement (the 99.9% case) delegates straight
    // to QuickJS's native C String.prototype.replace with zero JS frame.
    let target_fn = if argc >= 2 && qjs::JS_IsFunction(ctx, *argv.add(1)) {
        *func_data.add(1)
    } else {
        *func_data
    };
    qjs::JS_Call(ctx, target_fn, this_val, argc, argv)
}

/// Install a native C-level `String.prototype.replace` shim that only enters
/// the legacy Acrobat empty-capture wrapper when `replacement` is a function.
pub(super) fn install_fast_string_replace(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
    let string_ctor: Object<'_> = ctx.globals().get("String")?;
    let string_proto: Object<'_> = string_ctor.get("prototype")?;
    let native_replace: Value<'_> = string_proto.get("replace")?;
    let fn_wrapper: Function<'_> = ctx.eval(
        r#"(function(nativeReplace){
            return function(pattern, replacement){
                return nativeReplace.call(this, pattern, function(...args){
                    const end = args.length - (typeof args[args.length - 1] === 'object' ? 3 : 2);
                    for (let i = 1; i < end; i++) if (args[i] === undefined) args[i] = '';
                    return replacement.apply(undefined, args);
                });
            };
        })"#,
    )?;
    let bound_wrapper: Value<'_> = fn_wrapper.call((native_replace.clone(),))?;
    let raw_ctx = ctx.as_raw().as_ptr();
    unsafe {
        let mut data = [native_replace.as_raw(), bound_wrapper.as_raw()];
        let cfunc = qjs::JS_NewCFunctionData(
            raw_ctx,
            Some(fast_string_replace),
            2,
            0,
            2,
            data.as_mut_ptr(),
        );
        if qjs::JS_IsException(cfunc) {
            return Err(rquickjs::Error::Exception);
        }
        let val = Value::from_raw(ctx.clone(), cfunc);
        string_proto.set("replace", val)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rquickjs::{Context, Runtime};

    #[test]
    fn native_to_source_handles_outer_parens_ropes_unicode_and_cycles() {
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        ctx.with(|ctx| {
            fn test_to_source<'js>(
                ctx: Ctx<'js>,
                val: Value<'js>,
                on_error: rquickjs::function::Opt<Function<'js>>,
            ) -> rquickjs::Result<String> {
                native_to_source_with_budget(ctx, val, on_error, None)
            }
            ctx.globals()
                .set("__toSource", Function::new(ctx.clone(), test_to_source).unwrap())
                .unwrap();
            let s: String = ctx
                .eval(
                    r#"
                    var rope = "alpha\u00a0" + "beta".repeat(64);
                    var obj = { a: 1, nested: { b: rope }, arr: [true, null, undefined], re: /abc/gi, d: new Date(1234) };
                    __toSource(obj)
                    "#,
                )
                .unwrap();
            assert!(s.starts_with("({") && s.ends_with("})"));
            assert!(s.contains(r#""nested":{"b":"alpha\u00a0beta"#));
            assert!(!s.contains(r#""nested":({"#));
            assert!(s.contains("/abc/gi"));
            assert!(s.contains("(new Date(1234))"));

            let cyclic: bool = ctx
                .eval(
                    r#"
                    var c = {}; c.self = c;
                    var threw = false;
                    try { __toSource(c); } catch (e) { threw = /cyclic/.test(String(e)); }
                    threw
                    "#,
                )
                .unwrap();
            assert!(cyclic);

            let deep_guarded: bool = ctx
                .eval(
                    r#"
                    var root = {}, cur = root;
                    for (var i = 0; i < 200; i++) { cur.next = {}; cur = cur.next; }
                    var threw = false;
                    try { __toSource(root); } catch (e) { threw = e instanceof RangeError; }
                    threw
                    "#,
                )
                .unwrap();
            assert!(deep_guarded);

            let lone_surrogate_ok: bool = ctx
                .eval(
                    r#"
                    var s = "😀".slice(0, 1);
                    var src = __toSource([s]);
                    var round = eval(src);
                    src === '["\\ud83d"]' && round[0] === s
                    "#,
                )
                .unwrap();
            assert!(lone_surrogate_ok);

            let holes_ok: bool = ctx
                .eval(
                    r#"
                    __toSource([,1]) === '[,1]'
                        && __toSource([,]) === '[,]'
                        && __toSource([1,,]) === '[1,,]'
                        && !(0 in eval(__toSource([,1])))
                    "#,
                )
                .unwrap();
            assert!(holes_ok);
        });
    }
}
