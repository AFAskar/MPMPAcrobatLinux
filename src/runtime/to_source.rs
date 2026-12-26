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

/// Append a JSON/JS string literal with all non-ASCII UTF-16 code units escaped
/// as `\uXXXX` (protecting NBSP and line separators across PDF text transport).
#[inline]
fn push_source_string(out: &mut String, s: &str) {
    out.push('"');
    let bytes = s.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b >= 0x20 && b < 0x7F && b != b'"' && b != b'\\' {
            i += 1;
            continue;
        }
        if start < i {
            out.push_str(&s[start..i]);
        }
        if b < 0x80 {
            match b {
                b'"' => out.push_str("\\\""),
                b'\\' => out.push_str("\\\\"),
                0x08 => out.push_str("\\b"),
                0x0C => out.push_str("\\f"),
                b'\n' => out.push_str("\\n"),
                b'\r' => out.push_str("\\r"),
                b'\t' => out.push_str("\\t"),
                _ => {
                    out.push_str("\\u00");
                    out.push(HEX_LOWER[(b >> 4) as usize] as char);
                    out.push(HEX_LOWER[(b & 0x0F) as usize] as char);
                }
            }
            i += 1;
            start = i;
        } else {
            let ch = s[i..].chars().next().expect("valid UTF-8 char");
            let mut units = [0u16; 2];
            for u in ch.encode_utf16(&mut units) {
                let u = *u;
                out.push_str("\\u");
                out.push(HEX_LOWER[((u >> 12) & 0xF) as usize] as char);
                out.push(HEX_LOWER[((u >> 8) & 0xF) as usize] as char);
                out.push(HEX_LOWER[((u >> 4) & 0xF) as usize] as char);
                out.push(HEX_LOWER[(u & 0xF) as usize] as char);
            }
            i += ch.len_utf8();
            start = i;
        }
    }
    if start < bytes.len() {
        out.push_str(&s[start..]);
    }
    out.push('"');
}

#[inline]
fn push_i64(out: &mut String, n: i64) {
    if n == 0 {
        out.push('0');
        return;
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
    let _ = n;
    // Safety: ASCII digits and optional '-'.
    out.push_str(unsafe { std::str::from_utf8_unchecked(&buf[idx..]) });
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

unsafe fn write_raw_value<'js>(
    ctx: &Ctx<'js>,
    raw_ctx: *mut qjs::JSContext,
    raw: qjs::JSValue,
    protos: &Protos<'js>,
    seen: &mut Vec<usize>,
    out: &mut String,
) -> rquickjs::Result<()> {
    let tag = qjs::JS_VALUE_GET_NORM_TAG(raw);
    match tag {
        qjs::JS_TAG_UNINITIALIZED | qjs::JS_TAG_UNDEFINED => {
            out.push_str("undefined");
            Ok(())
        }
        qjs::JS_TAG_NULL => {
            out.push_str("null");
            Ok(())
        }
        qjs::JS_TAG_BOOL => {
            out.push_str(if qjs::JS_VALUE_GET_BOOL(raw) {
                "true"
            } else {
                "false"
            });
            Ok(())
        }
        qjs::JS_TAG_INT => {
            push_i64(out, i64::from(qjs::JS_VALUE_GET_INT(raw)));
            Ok(())
        }
        qjs::JS_TAG_FLOAT64 => {
            let f = qjs::JS_VALUE_GET_FLOAT64(raw);
            if !f.is_finite() {
                out.push_str("null");
            } else if f == 0.0 {
                out.push('0');
            } else if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
                push_i64(out, f as i64);
            } else {
                let mut len: qjs::size_t = 0;
                let cstr = qjs::JS_ToCStringLen2(raw_ctx, &mut len, raw, false);
                if cstr.is_null() {
                    return Err(rquickjs::Error::Exception);
                }
                let slice = std::slice::from_raw_parts(cstr.cast::<u8>(), len as usize);
                if let Ok(s) = std::str::from_utf8(slice) {
                    out.push_str(s);
                } else {
                    out.push_str(&String::from_utf8_lossy(slice));
                }
                qjs::JS_FreeCString(raw_ctx, cstr);
            }
            Ok(())
        }
        qjs::JS_TAG_STRING | qjs::JS_TAG_STRING_ROPE => {
            let mut len: qjs::size_t = 0;
            let cstr = qjs::JS_ToCStringLen2(raw_ctx, &mut len, raw, false);
            if cstr.is_null() {
                return Err(rquickjs::Error::Exception);
            }
            let slice = std::slice::from_raw_parts(cstr.cast::<u8>(), len as usize);
            if let Ok(s) = std::str::from_utf8(slice) {
                push_source_string(out, s);
            } else {
                let owned = String::from_utf8_lossy(slice);
                push_source_string(out, &owned);
            }
            qjs::JS_FreeCString(raw_ctx, cstr);
            Ok(())
        }
        qjs::JS_TAG_OBJECT => {
            if qjs::JS_IsFunction(raw_ctx, raw) {
                let mut len: qjs::size_t = 0;
                let cstr = qjs::JS_ToCStringLen2(raw_ctx, &mut len, raw, false);
                if cstr.is_null() {
                    return Err(rquickjs::Error::Exception);
                }
                let slice = std::slice::from_raw_parts(cstr.cast::<u8>(), len as usize);
                out.push_str(&String::from_utf8_lossy(slice));
                qjs::JS_FreeCString(raw_ctx, cstr);
                return Ok(());
            }
            let ptr_id = qjs::JS_VALUE_GET_PTR(raw) as usize;
            if qjs::JS_IsArray(raw) {
                if seen.contains(&ptr_id) {
                    return Err(Exception::throw_message(ctx, "cyclic toSource"));
                }
                seen.push(ptr_id);
                let mut arr_len = 0i64;
                if qjs::JS_GetLength(raw_ctx, raw, &mut arr_len) < 0 {
                    seen.pop();
                    return Err(rquickjs::Error::Exception);
                }
                let len = arr_len.max(0) as u32;
                out.push('[');
                for i in 0..len {
                    if i > 0 {
                        out.push(',');
                    }
                    let item = qjs::JS_GetPropertyUint32(raw_ctx, raw, i);
                    if qjs::JS_IsException(item) {
                        seen.pop();
                        return Err(rquickjs::Error::Exception);
                    }
                    let res = write_raw_value(ctx, raw_ctx, item, protos, seen, out);
                    qjs::JS_FreeValue(raw_ctx, item);
                    if res.is_err() {
                        seen.pop();
                        return res;
                    }
                }
                out.push(']');
                seen.pop();
                return Ok(());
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
                        let text: String =
                            to_str.call((rquickjs::function::This(obj.clone()),))?;
                        out.push_str(&text);
                        return Ok(());
                    }
                    if obj.is_instance_of(&protos.date_ctor) {
                        let get_time: Function<'js> = obj.get("getTime")?;
                        let t: Value<'js> =
                            get_time.call((rquickjs::function::This(obj.clone()),))?;
                        out.push_str("(new Date(");
                        if let Some(i) = t.as_int() {
                            push_i64(out, i64::from(i));
                        } else if let Some(f) = t.as_float() {
                            if f.is_nan() {
                                out.push_str("NaN");
                            } else if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
                                push_i64(out, f as i64);
                            } else {
                                use std::fmt::Write;
                                let _ = write!(out, "{f}");
                            }
                        } else {
                            out.push_str("NaN");
                        }
                        out.push_str("))");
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
                        let msg: String = obj
                            .get::<_, Value<'js>>("message")
                            .ok()
                            .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()))
                            .unwrap_or_default();
                        out.push_str("(new ");
                        out.push_str(&name);
                        out.push('(');
                        push_source_string(out, &msg);
                        out.push_str("))");
                        return Ok(());
                    }
                }
            }

            if seen.contains(&ptr_id) {
                return Err(Exception::throw_message(ctx, "cyclic toSource"));
            }
            let is_root = seen.is_empty();
            seen.push(ptr_id);
            if is_root {
                out.push('(');
            }
            out.push('{');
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
                seen.pop();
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
                    out.push(',');
                }
                let mut klen: qjs::size_t = 0;
                let kptr = qjs::JS_AtomToCStringLen(raw_ctx, &mut klen, prop.atom);
                if kptr.is_null() {
                    res = Err(rquickjs::Error::Exception);
                    break;
                }
                let kslice = std::slice::from_raw_parts(kptr.cast::<u8>(), klen as usize);
                if let Ok(ks) = std::str::from_utf8(kslice) {
                    push_source_string(out, ks);
                } else {
                    let owned = String::from_utf8_lossy(kslice);
                    push_source_string(out, &owned);
                }
                qjs::JS_FreeCString(raw_ctx, kptr);
                out.push(':');
                let v = qjs::JS_GetProperty(raw_ctx, raw, prop.atom);
                if qjs::JS_IsException(v) {
                    res = Err(rquickjs::Error::Exception);
                    break;
                }
                let wres = write_raw_value(ctx, raw_ctx, v, protos, seen, out);
                qjs::JS_FreeValue(raw_ctx, v);
                if wres.is_err() {
                    res = wres;
                    break;
                }
            }
            if !ptab.is_null() {
                qjs::JS_FreePropertyEnum(raw_ctx, ptab, plen);
            }
            seen.pop();
            res?;
            out.push('}');
            if is_root {
                out.push(')');
            }
            Ok(())
        }
        _ => {
            let dup = qjs::JS_DupValue(raw_ctx, raw);
            let val = Value::from_raw(ctx.clone(), dup);
            if let Some(s) = ctx.json_stringify(val)? {
                out.push_str(&s.to_string()?);
            } else {
                out.push_str("undefined");
            }
            Ok(())
        }
    }
}

pub(super) fn native_to_source<'js>(
    ctx: Ctx<'js>,
    val: Value<'js>,
    on_error: rquickjs::function::Opt<Function<'js>>,
) -> rquickjs::Result<String> {
    let protos = Protos::from_ctx(&ctx, on_error.0)?;
    let mut out = String::with_capacity(256);
    let mut seen = Vec::with_capacity(16);
    let raw_ctx = ctx.as_raw().as_ptr();
    unsafe { write_raw_value(&ctx, raw_ctx, val.as_raw(), &protos, &mut seen, &mut out)? };
    Ok(out)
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

/// Fast scan checking whether `b"__proto__"` appears anywhere in `haystack`.
#[inline]
fn contains_proto_key(haystack: &[u8]) -> bool {
    const NEEDLE: &[u8] = b"__proto__";
    if haystack.len() < NEEDLE.len() {
        return false;
    }
    let mut i = 0;
    let limit = haystack.len() - NEEDLE.len();
    while i <= limit {
        if haystack[i] == b'_' && &haystack[i..i + NEEDLE.len()] == NEEDLE {
            return true;
        }
        i += 1;
    }
    false
}

/// Zero-copy native C parser for pure-JSON `Function("return (<json>)")` bodies.
/// Returns `undefined` if `body` is not a pure JSON object/array literal or
/// contains `"__proto__"`, so the caller falls back to native `Function`.
pub(super) fn try_parse_json_return<'js>(
    ctx: Ctx<'js>,
    body: Value<'js>,
) -> rquickjs::Result<Value<'js>> {
    let raw_ctx = ctx.as_raw().as_ptr();
    let raw_body = body.as_raw();
    if unsafe { !qjs::JS_IsString(raw_body) } {
        return Ok(Value::new_undefined(ctx));
    }
    unsafe {
        let mut len: qjs::size_t = 0;
        let cstr = qjs::JS_ToCStringLen2(raw_ctx, &mut len, raw_body, false);
        if cstr.is_null() {
            return Err(rquickjs::Error::Exception);
        }
        let slice = std::slice::from_raw_parts(cstr.cast::<u8>(), len as usize);
        let parsed = (|| -> Option<qjs::JSValue> {
            let mut s = slice.strip_prefix(b"return ")?;
            while let Some(&first) = s.first() {
                if first.is_ascii_whitespace() {
                    s = &s[1..];
                } else {
                    break;
                }
            }
            while let Some(&last) = s.last() {
                if last.is_ascii_whitespace() {
                    s = &s[..s.len() - 1];
                } else {
                    break;
                }
            }
            if s.len() >= 2 && s[0] == b'(' && s[s.len() - 1] == b')' {
                s = &s[1..s.len() - 1];
                while let Some(&first) = s.first() {
                    if first.is_ascii_whitespace() {
                        s = &s[1..];
                    } else {
                        break;
                    }
                }
                while let Some(&last) = s.last() {
                    if last.is_ascii_whitespace() {
                        s = &s[..s.len() - 1];
                    } else {
                        break;
                    }
                }
            }
            if s.len() < 2 || (s[0] != b'{' && s[0] != b'[') || contains_proto_key(s) {
                return None;
            }
            // JS_ParseJSON requires NUL-terminated input at `buf[buf_len] == 0`.
            // If `s` already ends at the NUL terminator of `cstr`, parse in-place
            // with zero allocation; otherwise copy only `s` + NUL.
            let val = if s.as_ptr().add(s.len()) == slice.as_ptr().add(slice.len()) {
                qjs::JS_ParseJSON(
                    raw_ctx,
                    s.as_ptr().cast(),
                    s.len() as _,
                    c"<json>".as_ptr(),
                )
            } else {
                let mut buf = Vec::with_capacity(s.len() + 1);
                buf.extend_from_slice(s);
                buf.push(0);
                qjs::JS_ParseJSON(
                    raw_ctx,
                    buf.as_ptr().cast(),
                    s.len() as _,
                    c"<json>".as_ptr(),
                )
            };
            if qjs::JS_IsException(val) {
                let exc = qjs::JS_GetException(raw_ctx);
                qjs::JS_FreeValue(raw_ctx, exc);
                return None;
            }
            Some(val)
        })();
        qjs::JS_FreeCString(raw_ctx, cstr);
        match parsed {
            Some(v) => Ok(Value::from_raw(ctx, v)),
            None => Ok(Value::new_undefined(ctx)),
        }
    }
}

unsafe fn clone_json_raw(
    raw_ctx: *mut qjs::JSContext,
    raw: qjs::JSValue,
    depth: usize,
) -> Option<qjs::JSValue> {
    if depth > 128 {
        return None;
    }
    let tag = qjs::JS_VALUE_GET_NORM_TAG(raw);
    if tag != qjs::JS_TAG_OBJECT {
        return Some(qjs::JS_DupValue(raw_ctx, raw));
    }
    if qjs::JS_IsArray(raw) {
        let mut arr_len = 0i64;
        if qjs::JS_GetLength(raw_ctx, raw, &mut arr_len) < 0 {
            return None;
        }
        let len = arr_len.max(0) as u32;
        let out = qjs::JS_NewArray(raw_ctx);
        if qjs::JS_IsException(out) {
            return None;
        }
        for i in 0..len {
            let item = qjs::JS_GetPropertyUint32(raw_ctx, raw, i);
            if qjs::JS_IsException(item) {
                qjs::JS_FreeValue(raw_ctx, out);
                return None;
            }
            let cloned = clone_json_raw(raw_ctx, item, depth + 1);
            qjs::JS_FreeValue(raw_ctx, item);
            let Some(cloned) = cloned else {
                qjs::JS_FreeValue(raw_ctx, out);
                return None;
            };
            if qjs::JS_DefinePropertyValueUint32(
                raw_ctx,
                out,
                i,
                cloned,
                qjs::JS_PROP_C_W_E as i32,
            ) < 0
            {
                qjs::JS_FreeValue(raw_ctx, out);
                return None;
            }
        }
        return Some(out);
    }
    let out = qjs::JS_NewObject(raw_ctx);
    if qjs::JS_IsException(out) {
        return None;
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
        qjs::JS_FreeValue(raw_ctx, out);
        return None;
    }
    let props = if plen > 0 && !ptab.is_null() {
        std::slice::from_raw_parts(ptab, plen as usize)
    } else {
        &[]
    };
    let mut ok = true;
    for prop in props {
        let v = qjs::JS_GetProperty(raw_ctx, raw, prop.atom);
        if qjs::JS_IsException(v) {
            ok = false;
            break;
        }
        let cloned = clone_json_raw(raw_ctx, v, depth + 1);
        qjs::JS_FreeValue(raw_ctx, v);
        let Some(cloned) = cloned else {
            ok = false;
            break;
        };
        if qjs::JS_DefinePropertyValue(
            raw_ctx,
            out,
            prop.atom,
            cloned,
            qjs::JS_PROP_C_W_E as i32,
        ) < 0
        {
            ok = false;
            break;
        }
    }
    if !ptab.is_null() {
        qjs::JS_FreePropertyEnum(raw_ctx, ptab, plen);
    }
    if !ok {
        qjs::JS_FreeValue(raw_ctx, out);
        return None;
    }
    Some(out)
}

/// Fast native C deep-cloner for immutable pure-JSON JS template graphs.
/// Refcounts strings/primitives in O(1) while creating fresh mutable objects/arrays.
pub(super) fn clone_pure_json<'js>(
    ctx: Ctx<'js>,
    val: Value<'js>,
) -> rquickjs::Result<Value<'js>> {
    let raw_ctx = ctx.as_raw().as_ptr();
    unsafe {
        match clone_json_raw(raw_ctx, val.as_raw(), 0) {
            Some(cloned) => Ok(Value::from_raw(ctx, cloned)),
            None => Err(rquickjs::Error::Exception),
        }
    }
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
            ctx.globals()
                .set("__toSource", Function::new(ctx.clone(), native_to_source).unwrap())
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
        });
    }

    #[test]
    fn try_parse_json_return_and_clone_handle_ropes_proto_and_isolation() {
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        ctx.with(|ctx| {
            ctx.globals()
                .set(
                    "__tryParse",
                    Function::new(ctx.clone(), try_parse_json_return).unwrap(),
                )
                .unwrap();
            ctx.globals()
                .set(
                    "__clone",
                    Function::new(ctx.clone(), clone_pure_json).unwrap(),
                )
                .unwrap();
            let ok: bool = ctx
                .eval(
                    r#"
                    var big = '{"k":"' + 'x'.repeat(2048) + '","arr":[1,{"n":2}]}';
                    var parsed = __tryParse('return (' + big + ')');
                    var c1 = __clone(parsed);
                    var c2 = __clone(parsed);
                    c1.arr[1].n = 99;
                    var protoRejected = __tryParse('return ({"__proto__":{"polluted":1}})') === undefined;
                    var nonJsonRejected = __tryParse('return ({a: () => 1})') === undefined;
                    parsed && parsed.k.length === 2048 && c2.arr[1].n === 2 && c1.arr[1].n === 99 && protoRejected && nonJsonRejected
                    "#,
                )
                .unwrap();
            assert!(ok);
        });
    }
}
