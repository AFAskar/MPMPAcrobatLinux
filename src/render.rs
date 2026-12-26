mod flatten;

use anyhow::{bail, Result};
use libloading::Library;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn resolve_pdfium_path_from(
    env_override: Option<String>,
    exe_dir: Option<&Path>,
    is_windows: bool,
) -> PathBuf {
    if let Some(path) = env_override.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(path);
    }
    let mut candidates = Vec::new();
    if let Some(dir) = exe_dir {
        if is_windows {
            candidates.push(dir.join("pdfium.dll"));
            candidates.push(dir.join("bin").join("pdfium.dll"));
            candidates.push(dir.join("..").join("bin").join("pdfium.dll"));
        } else {
            candidates.push(dir.join("libpdfium.so"));
            candidates.push(dir.join("..").join("lib").join("libpdfium.so"));
            candidates.push(
                dir.join("..")
                    .join("lib64")
                    .join("mpmb-reader")
                    .join("libpdfium.so"),
            );
            candidates.push(
                dir.join("..")
                    .join("lib")
                    .join("mpmb-reader")
                    .join("libpdfium.so"),
            );
        }
    }
    if !is_windows {
        candidates.push(PathBuf::from("/app/lib/libpdfium.so"));
        candidates.push(PathBuf::from("/usr/lib64/mpmb-reader/libpdfium.so"));
        candidates.push(PathBuf::from("/usr/lib/mpmb-reader/libpdfium.so"));
        candidates.push(PathBuf::from("output/deps/lib/libpdfium.so"));
    } else {
        candidates.push(PathBuf::from("output/deps/bin/pdfium.dll"));
    }
    if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
        return found;
    }
    PathBuf::from(if is_windows {
        "pdfium.dll"
    } else {
        "output/deps/lib/libpdfium.so"
    })
}

pub fn resolve_pdfium_path() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    resolve_pdfium_path_from(
        std::env::var("MPMB_PDFIUM").ok(),
        exe_dir.as_deref(),
        cfg!(target_os = "windows"),
    )
}
type Handle = *mut c_void;
// PDFium calls must be serialized, and its V8 platform cannot restart after
// FPDF_DestroyLibrary. Keep the first successful initialization alive for the
// process, even when there are temporarily no renderers.
static PDFIUM: Mutex<Option<Arc<Library>>> = Mutex::new(None);
#[repr(C)]
struct Writer {
    version: i32,
    write: unsafe extern "C" fn(*mut Writer, *const c_void, std::ffi::c_ulong) -> i32,
    bytes: Vec<u8>,
}
unsafe extern "C" fn write_block(
    writer: *mut Writer,
    data: *const c_void,
    size: std::ffi::c_ulong,
) -> i32 {
    // PDFium calls synchronously while Writer and the supplied block are alive.
    unsafe {
        (*writer)
            .bytes
            .extend_from_slice(std::slice::from_raw_parts(data.cast(), size as usize));
    }
    1
}
#[repr(C)]
struct FileAccess {
    m_file_len: std::ffi::c_ulong,
    m_get_block:
        unsafe extern "C" fn(*mut c_void, std::ffi::c_ulong, *mut u8, std::ffi::c_ulong) -> i32,
    m_param: *mut c_void,
}

struct SplitBuf<'a> {
    base: &'a [u8],
    tail: &'a [u8],
}

unsafe extern "C" fn read_split_block(
    param: *mut c_void,
    position: std::ffi::c_ulong,
    p_buf: *mut u8,
    size: std::ffi::c_ulong,
) -> i32 {
    let split = unsafe { &*(param as *const SplitBuf<'_>) };
    let pos = position as usize;
    let len = size as usize;
    let total = split.base.len() + split.tail.len();
    if pos.checked_add(len).is_none_or(|end| end > total) {
        return 0;
    }
    let dst = unsafe { std::slice::from_raw_parts_mut(p_buf, len) };
    if pos < split.base.len() {
        let base_avail = (split.base.len() - pos).min(len);
        dst[..base_avail].copy_from_slice(&split.base[pos..pos + base_avail]);
        if base_avail < len {
            let tail_len = len - base_avail;
            dst[base_avail..].copy_from_slice(&split.tail[..tail_len]);
        }
    } else {
        let tail_off = pos - split.base.len();
        dst.copy_from_slice(&split.tail[tail_off..tail_off + len]);
    }
    1
}

// Only rendering is delegated to PDFium. No PDFium form environment/JS isolate is created.
pub struct Renderer {
    lib: Arc<Library>,
    pub page_size: std::cell::Cell<(f32, f32)>,
}
impl Renderer {
    pub fn new() -> Result<Self> {
        let mut shared = PDFIUM.lock().unwrap();
        let lib = if let Some(lib) = shared.as_ref() {
            Arc::clone(lib)
        } else {
            let path = resolve_pdfium_path();
            let lib = unsafe {
                let lib = Library::new(&path).map_err(|e| {
                    anyhow::anyhow!(
                        "failed to load PDFium library from {}: {e} (set MPMB_PDFIUM to override)",
                        path.display()
                    )
                })?;
                (lib.get::<unsafe extern "C" fn()>(b"FPDF_InitLibrary\0")?)();
                Arc::new(lib)
            };
            *shared = Some(Arc::clone(&lib));
            lib
        };
        Ok(Self {
            lib,
            page_size: std::cell::Cell::new((0., 0.)),
        })
    }
    pub fn print_copy(&self, bytes: &[u8], pages: &[i32]) -> Result<Vec<u8>> {
        let _pdfium = PDFIUM.lock().unwrap();
        unsafe {
            // Resolve all entry points before acquiring native handles so an
            // unavailable symbol cannot leak a document.
            let load = self
                .lib
                .get::<unsafe extern "C" fn(*const u8, usize, *const u8) -> Handle>(
                    b"FPDF_LoadMemDocument64\0",
                )?;
            let create = self
                .lib
                .get::<unsafe extern "C" fn() -> Handle>(b"FPDF_CreateNewDocument\0")?;
            let close = self
                .lib
                .get::<unsafe extern "C" fn(Handle)>(b"FPDF_CloseDocument\0")?;
            let import = self.lib.get::<unsafe extern "C" fn(
                Handle,
                Handle,
                *const i32,
                std::ffi::c_ulong,
                i32,
            ) -> i32>(b"FPDF_ImportPagesByIndex\0")?;
            let load_page = self
                .lib
                .get::<unsafe extern "C" fn(Handle, i32) -> Handle>(b"FPDF_LoadPage\0")?;
            let close_page = self
                .lib
                .get::<unsafe extern "C" fn(Handle)>(b"FPDF_ClosePage\0")?;
            let flatten = self
                .lib
                .get::<unsafe extern "C" fn(Handle, i32) -> i32>(b"FPDFPage_Flatten\0")?;
            let save =
                self.lib
                    .get::<unsafe extern "C" fn(Handle, *mut Writer, std::ffi::c_ulong) -> i32>(
                        b"FPDF_SaveAsCopy\0",
                    )?;
            let source = load(bytes.as_ptr(), bytes.len(), std::ptr::null());
            if source.is_null() {
                bail!("PDFium failed loading print projection")
            }
            let output = create();
            if output.is_null() {
                close(source);
                bail!("PDFium could not create print copy")
            }
            let result = (|| -> Result<Vec<u8>> {
                if import(
                    output,
                    source,
                    pages.as_ptr(),
                    pages.len() as std::ffi::c_ulong,
                    0,
                ) == 0
                {
                    bail!("PDFium failed selecting print pages")
                }
                for index in 0..pages.len() {
                    let page = load_page(output, index as i32);
                    if page.is_null() {
                        bail!("PDFium failed loading print page {index}")
                    }
                    let status = flatten(page, 1); // FLAT_PRINT respects annotation Print and Hidden flags.
                    close_page(page);
                    if status == 0 {
                        bail!("PDFium failed flattening print page {index}")
                    }
                }
                let mut writer = Writer {
                    version: 1,
                    write: write_block,
                    bytes: Vec::new(),
                };
                if save(output, &mut writer, 2) == 0 {
                    bail!("PDFium failed serializing print copy")
                }
                Ok(writer.bytes)
            })();
            close(output);
            close(source);
            result
        }
    }
    pub fn render(&self, bytes: &[u8], page: i32, width: usize) -> Result<(usize, usize, Vec<u8>)> {
        self.render_with_alpha(bytes, page, width, false)
    }
    pub fn render_transparent(
        &self,
        bytes: &[u8],
        page: i32,
        width: usize,
    ) -> Result<(usize, usize, Vec<u8>)> {
        self.render_with_alpha(bytes, page, width, true)
    }
    fn render_with_alpha(
        &self,
        bytes: &[u8],
        page: i32,
        width: usize,
        transparent: bool,
    ) -> Result<(usize, usize, Vec<u8>)> {
        let patched = flatten::flatten_page_widgets(bytes, page);
        let all_flattened = patched.as_ref().is_some_and(|(_, all)| *all);
        let _pdfium = PDFIUM.lock().unwrap();
        unsafe {
            macro_rules! call { ($name:literal, $ty:ty $(,$a:expr)*) => { (self.lib.get::<$ty>(concat!($name,"\0").as_bytes())?)($($a),*) }; }
            let mut split_buf = patched.as_ref().map(|(tail, _)| SplitBuf {
                base: bytes,
                tail: tail.as_slice(),
            });
            let doc = if let Some(ref mut split) = split_buf {
                let mut access = FileAccess {
                    m_file_len: (split.base.len() + split.tail.len()) as std::ffi::c_ulong,
                    m_get_block: read_split_block,
                    m_param: (split as *mut SplitBuf<'_>).cast(),
                };
                call!(
                    "FPDF_LoadCustomDocument",
                    unsafe extern "C" fn(*mut FileAccess, *const u8) -> Handle,
                    &mut access,
                    std::ptr::null()
                )
            } else {
                call!(
                    "FPDF_LoadMemDocument64",
                    unsafe extern "C" fn(*const u8, usize, *const u8) -> Handle,
                    bytes.as_ptr(),
                    bytes.len(),
                    std::ptr::null()
                )
            };
            if doc.is_null() {
                bail!("PDFium failed loading PDF")
            }
            let mut pg = call!(
                "FPDF_LoadPage",
                unsafe extern "C" fn(Handle, i32) -> Handle,
                doc,
                page
            );
            if pg.is_null() {
                call!("FPDF_CloseDocument", unsafe extern "C" fn(Handle), doc);
                bail!("invalid page {page}")
            }
            // Flatten only this ephemeral render document. When all widgets on
            // the page were already flattened into `/Contents` above, skip
            // PDFium's expensive content-stream rewrite and page reload.
            if !all_flattened {
                let flat = call!(
                    "FPDFPage_Flatten",
                    unsafe extern "C" fn(Handle, i32) -> i32,
                    pg,
                    0
                );
                if flat == 0 {
                    call!("FPDF_ClosePage", unsafe extern "C" fn(Handle), pg);
                    call!("FPDF_CloseDocument", unsafe extern "C" fn(Handle), doc);
                    bail!("PDFium render-only annotation flatten failed")
                }
                if flat == 1 {
                    call!("FPDF_ClosePage", unsafe extern "C" fn(Handle), pg);
                    pg = call!(
                        "FPDF_LoadPage",
                        unsafe extern "C" fn(Handle, i32) -> Handle,
                        doc,
                        page
                    );
                    if pg.is_null() {
                        call!("FPDF_CloseDocument", unsafe extern "C" fn(Handle), doc);
                        bail!("reload flattened render page failed")
                    }
                }
            }
            let w = call!(
                "FPDF_GetPageWidthF",
                unsafe extern "C" fn(Handle) -> f32,
                pg
            );
            let h = call!(
                "FPDF_GetPageHeightF",
                unsafe extern "C" fn(Handle) -> f32,
                pg
            );
            self.page_size.set((w, h));
            const MAX_RENDER_BITMAP_BYTES: usize = 256 * 1024 * 1024;
            let dims = (|| -> Result<(usize, i32, i32, i32, usize)> {
                if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 || width == 0 {
                    bail!("invalid PDF page dimensions ({w}x{h}) or width ({width})")
                }
                let height_f = (width as f64 * (h as f64) / (w as f64)).ceil();
                if !height_f.is_finite() || height_f < 1.0 || height_f > i32::MAX as f64 {
                    bail!("rendered page height out of range: {height_f}")
                }
                let height = height_f as usize;
                let width_i32 = i32::try_from(width)
                    .map_err(|_| anyhow::anyhow!("render width out of range"))?;
                let height_i32 = i32::try_from(height)
                    .map_err(|_| anyhow::anyhow!("render height out of range"))?;
                let row_bytes = width
                    .checked_mul(4)
                    .ok_or_else(|| anyhow::anyhow!("render stride overflow"))?;
                let row_bytes_i32 = i32::try_from(row_bytes)
                    .map_err(|_| anyhow::anyhow!("render stride out of range"))?;
                let total_bytes = row_bytes
                    .checked_mul(height)
                    .ok_or_else(|| anyhow::anyhow!("render bitmap size overflow"))?;
                if total_bytes > MAX_RENDER_BITMAP_BYTES {
                    bail!(
                        "rendered page bitmap exceeds {MAX_RENDER_BITMAP_BYTES} byte limit ({width}x{height})"
                    )
                }
                Ok((height, width_i32, height_i32, row_bytes_i32, total_bytes))
            })();
            let (height, width_i32, height_i32, row_bytes_i32, total_bytes) = match dims {
                Ok(v) => v,
                Err(err) => {
                    call!("FPDF_ClosePage", unsafe extern "C" fn(Handle), pg);
                    call!("FPDF_CloseDocument", unsafe extern "C" fn(Handle), doc);
                    return Err(err);
                }
            };
            let mut rgba = vec![if transparent { 0u8 } else { 255u8 }; total_bytes];
            // Render directly into `rgba` with FPDFBitmap_BGRA (`4`) +
            // FPDF_REVERSE_BYTE_ORDER (`0x10`) so PDFium writes packed RGBA
            // in-place with zero intermediate bitmap allocation or memcpy.
            let bm = call!(
                "FPDFBitmap_CreateEx",
                unsafe extern "C" fn(i32, i32, i32, *mut c_void, i32) -> Handle,
                width_i32,
                height_i32,
                4,
                rgba.as_mut_ptr().cast(),
                row_bytes_i32
            );
            if bm.is_null() {
                call!("FPDF_ClosePage", unsafe extern "C" fn(Handle), pg);
                call!("FPDF_CloseDocument", unsafe extern "C" fn(Handle), doc);
                bail!("bitmap allocation failed")
            }
            // 0x01 = FPDF_ANNOT (skip when all annotations were already flattened
            // into `/Contents`), 0x10 = FPDF_REVERSE_BYTE_ORDER (direct RGBA).
            let render_flags = if all_flattened { 0x10 } else { 0x11 };
            call!(
                "FPDF_RenderPageBitmap",
                unsafe extern "C" fn(Handle, Handle, i32, i32, i32, i32, i32, i32),
                bm,
                pg,
                0,
                0,
                width as i32,
                height as i32,
                0,
                render_flags
            );
            if !transparent {
                // Ensure opaque alpha even if a PDF blend mode wrote partial alpha.
                let alpha_mask = u32::from_ne_bytes([0, 0, 0, 255]);
                let (prefix, words, suffix) = rgba.align_to_mut::<u32>();
                if prefix.is_empty() && suffix.is_empty() {
                    for px in words {
                        *px |= alpha_mask;
                    }
                } else {
                    for px in rgba.as_chunks_mut::<4>().0 {
                        px[3] = 255;
                    }
                }
            }
            call!("FPDFBitmap_Destroy", unsafe extern "C" fn(Handle), bm);
            call!("FPDF_ClosePage", unsafe extern "C" fn(Handle), pg);
            call!("FPDF_CloseDocument", unsafe extern "C" fn(Handle), doc);
            Ok((width, height, rgba))
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_renderer_keeps_pdfium_alive_for_the_next_one() {
        if !resolve_pdfium_path().is_file()
            && std::env::var("MPMB_PDFIUM")
                .unwrap_or_default()
                .trim()
                .is_empty()
        {
            return;
        }
        let previous = {
            let renderer = Renderer::new().unwrap();
            Arc::downgrade(&renderer.lib)
        };
        let live = previous
            .upgrade()
            .expect("PDFium unloaded between renderers");
        let next = Renderer::new().unwrap();
        assert!(Arc::ptr_eq(&live, &next.lib));
    }

    #[test]
    fn resolve_pdfium_prefers_env_then_bundled_executable_dir() {
        let dir = std::env::temp_dir().join(format!("mpmb-pdfium-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let bundled_win = dir.join("pdfium.dll");
        let bundled_nix = dir.join("libpdfium.so");
        std::fs::write(&bundled_win, b"stub").unwrap();
        std::fs::write(&bundled_nix, b"stub").unwrap();

        assert_eq!(
            resolve_pdfium_path_from(Some("/custom/pdfium.so".into()), Some(&dir), false),
            PathBuf::from("/custom/pdfium.so")
        );
        assert_eq!(
            resolve_pdfium_path_from(None, Some(&dir), true),
            bundled_win
        );
        assert_eq!(
            resolve_pdfium_path_from(None, Some(&dir), false),
            bundled_nix
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fast_widget_flatten_matches_pdfium_flatten_pixels() {
        if !resolve_pdfium_path().is_file()
            && std::env::var("MPMB_PDFIUM")
                .unwrap_or_default()
                .trim()
                .is_empty()
        {
            return;
        }
        use lopdf::{dictionary, Document, Object, Stream};
        let mut doc = Document::with_version("1.7");
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let page_content = doc.add_object(Stream::new(
            dictionary! {},
            b"0.95 0.95 0.95 rg 0 0 200 100 re f\n".to_vec(),
        ));
        let ap_vis = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 80.into(), 20.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "Helv" => font_id } },
            },
            b"0.2 0.4 0.8 rg 0 0 80 20 re f 1 1 1 rg BT /Helv 12 Tf 4 5 Td (Hello) Tj ET\n"
                .to_vec(),
        ));
        let ap_hidden = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 80.into(), 20.into()],
            },
            b"1 0 0 rg 0 0 80 20 re f\n".to_vec(),
        ));
        let w_vis = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => Object::string_literal("Visible"),
            "Rect" => vec![10.into(), 40.into(), 90.into(), 60.into()],
            "F" => 4,
            "AP" => dictionary! { "N" => ap_vis },
        });
        let w_hidden = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => Object::string_literal("Hidden"),
            "Rect" => vec![100.into(), 40.into(), 180.into(), 60.into()],
            "F" => 6,
            "AP" => dictionary! { "N" => ap_hidden },
        });
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
            "Contents" => page_content,
            "Annots" => vec![Object::Reference(w_vis), Object::Reference(w_hidden)],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);
        let mut raw = Vec::new();
        doc.save_to(&mut raw).unwrap();

        let (tail, all_removed) =
            flatten::flatten_page_widgets(&raw, 0).expect("fast flatten should succeed");
        assert!(all_removed);
        assert!(!tail.is_empty());

        let renderer = Renderer::new().unwrap();
        let (w_fast, h_fast, rgba_fast) = renderer.render(&raw, 0, 200).unwrap();

        // Render the exact same PDF directly through PDFium FPDFPage_Flatten + BGRA conversion.
        let rgba_ref = {
            let _pdfium = PDFIUM.lock().unwrap();
            unsafe {
                let load = renderer
                    .lib
                    .get::<unsafe extern "C" fn(*const u8, usize, *const u8) -> Handle>(
                        b"FPDF_LoadMemDocument64\0",
                    )
                    .unwrap();
                let load_page = renderer
                    .lib
                    .get::<unsafe extern "C" fn(Handle, i32) -> Handle>(b"FPDF_LoadPage\0")
                    .unwrap();
                let close_page = renderer
                    .lib
                    .get::<unsafe extern "C" fn(Handle)>(b"FPDF_ClosePage\0")
                    .unwrap();
                let close_doc = renderer
                    .lib
                    .get::<unsafe extern "C" fn(Handle)>(b"FPDF_CloseDocument\0")
                    .unwrap();
                let flatten = renderer
                    .lib
                    .get::<unsafe extern "C" fn(Handle, i32) -> i32>(b"FPDFPage_Flatten\0")
                    .unwrap();
                let bm_create = renderer
                    .lib
                    .get::<unsafe extern "C" fn(i32, i32, i32) -> Handle>(b"FPDFBitmap_Create\0")
                    .unwrap();
                let bm_fill = renderer
                    .lib
                    .get::<unsafe extern "C" fn(Handle, i32, i32, i32, i32, std::ffi::c_ulong)>(
                        b"FPDFBitmap_FillRect\0",
                    )
                    .unwrap();
                let bm_buf = renderer
                    .lib
                    .get::<unsafe extern "C" fn(Handle) -> *const u8>(b"FPDFBitmap_GetBuffer\0")
                    .unwrap();
                let bm_destroy = renderer
                    .lib
                    .get::<unsafe extern "C" fn(Handle)>(b"FPDFBitmap_Destroy\0")
                    .unwrap();
                let render_bm = renderer
                    .lib
                    .get::<unsafe extern "C" fn(Handle, Handle, i32, i32, i32, i32, i32, i32)>(
                        b"FPDF_RenderPageBitmap\0",
                    )
                    .unwrap();
                let d = load(raw.as_ptr(), raw.len(), std::ptr::null());
                if d.is_null() {
                    panic!("FPDF_LoadMemDocument64 returned null");
                }
                let mut p = load_page(d, 0);
                let st = flatten(p, 0);
                if st == 1 {
                    close_page(p);
                    p = load_page(d, 0);
                }
                let bm = bm_create(w_fast as i32, h_fast as i32, 1);
                bm_fill(bm, 0, 0, w_fast as i32, h_fast as i32, 0xFFFFFFFF);
                render_bm(bm, p, 0, 0, w_fast as i32, h_fast as i32, 0, 1);
                let src = std::slice::from_raw_parts(bm_buf(bm), w_fast * h_fast * 4);
                let mut out = vec![0u8; src.len()];
                for (dpx, spx) in out
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(src.as_chunks::<4>().0)
                {
                    dpx[0] = spx[2];
                    dpx[1] = spx[1];
                    dpx[2] = spx[0];
                    dpx[3] = 255;
                }
                bm_destroy(bm);
                close_page(p);
                close_doc(d);
                out
            }
        };
        if rgba_fast != rgba_ref {
            let mut diffs = 0usize;
            let mut first_diff = None;
            for (idx, (a, b)) in rgba_fast
                .as_chunks::<4>()
                .0
                .iter()
                .zip(rgba_ref.as_chunks::<4>().0)
                .enumerate()
            {
                if a != b {
                    diffs += 1;
                    if first_diff.is_none() {
                        first_diff = Some((idx % w_fast, idx / w_fast, a, b));
                    }
                }
            }
            panic!("pixel mismatch: {diffs} differing pixels, first={first_diff:?}");
        }
    }
}
