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
        let _pdfium = PDFIUM.lock().unwrap();
        unsafe {
            macro_rules! call { ($name:literal, $ty:ty $(,$a:expr)*) => { (self.lib.get::<$ty>(concat!($name,"\0").as_bytes())?)($($a),*) }; }
            let doc = call!(
                "FPDF_LoadMemDocument64",
                unsafe extern "C" fn(*const u8, usize, *const u8) -> Handle,
                bytes.as_ptr(),
                bytes.len(),
                std::ptr::null()
            );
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
            // Flatten only this ephemeral render document. The authoritative PDF
            // and all saved outputs retain their interactive widgets and scripts.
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
            let height = (width as f32 * h / w).ceil() as usize;
            let bm = call!(
                "FPDFBitmap_Create",
                unsafe extern "C" fn(i32, i32, i32) -> Handle,
                width as i32,
                height as i32,
                i32::from(transparent)
            );
            if bm.is_null() {
                bail!("bitmap allocation failed")
            }
            call!(
                "FPDFBitmap_FillRect",
                unsafe extern "C" fn(Handle, i32, i32, i32, i32, u32) -> i32,
                bm,
                0,
                0,
                width as i32,
                height as i32,
                if transparent { 0x00000000 } else { 0xffffffff }
            );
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
                1
            );
            let data = call!(
                "FPDFBitmap_GetBuffer",
                unsafe extern "C" fn(Handle) -> *const u8,
                bm
            );
            let stride = call!(
                "FPDFBitmap_GetStride",
                unsafe extern "C" fn(Handle) -> i32,
                bm
            ) as usize;
            let mut rgba = Vec::with_capacity(width * height * 4);
            for y in 0..height {
                for x in 0..width {
                    let p = std::slice::from_raw_parts(data.add(y * stride + x * 4), 4);
                    let a = if transparent { p[3] } else { 255 };
                    rgba.extend_from_slice(&[p[2], p[1], p[0], a]);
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
}
