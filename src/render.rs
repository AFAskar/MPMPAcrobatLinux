use anyhow::{bail, Result};
use libloading::Library;
use std::ffi::c_void;
use std::path::{Path, PathBuf};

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
static USERS: std::sync::Mutex<usize> = std::sync::Mutex::new(0);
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
struct RenderFns {
    load_mem: unsafe extern "C" fn(*const u8, usize, *const u8) -> Handle,
    close_doc: unsafe extern "C" fn(Handle),
    load_page: unsafe extern "C" fn(Handle, i32) -> Handle,
    close_page: unsafe extern "C" fn(Handle),
    flatten_page: unsafe extern "C" fn(Handle, i32) -> i32,
    get_page_width: unsafe extern "C" fn(Handle) -> f32,
    get_page_height: unsafe extern "C" fn(Handle) -> f32,
    bitmap_create: unsafe extern "C" fn(i32, i32, i32) -> Handle,
    bitmap_fill_rect: unsafe extern "C" fn(Handle, i32, i32, i32, i32, u32) -> i32,
    render_page_bitmap: unsafe extern "C" fn(Handle, Handle, i32, i32, i32, i32, i32, i32),
    bitmap_get_buffer: unsafe extern "C" fn(Handle) -> *const u8,
    bitmap_get_stride: unsafe extern "C" fn(Handle) -> i32,
    bitmap_destroy: unsafe extern "C" fn(Handle),
}

// Only rendering is delegated to PDFium. No PDFium form environment/JS isolate is created.
pub struct Renderer {
    lib: Library,
    fns: RenderFns,
    pub page_size: std::cell::Cell<(f32, f32)>,
}
impl Renderer {
    pub fn new() -> Result<Self> {
        let path = resolve_pdfium_path();
        unsafe {
            let lib = Library::new(&path).map_err(|e| {
                anyhow::anyhow!(
                    "failed to load PDFium library from {}: {e} (set MPMB_PDFIUM to override)",
                    path.display()
                )
            })?;
            let fns = RenderFns {
                load_mem: *lib.get(b"FPDF_LoadMemDocument64\0")?,
                close_doc: *lib.get(b"FPDF_CloseDocument\0")?,
                load_page: *lib.get(b"FPDF_LoadPage\0")?,
                close_page: *lib.get(b"FPDF_ClosePage\0")?,
                flatten_page: *lib.get(b"FPDFPage_Flatten\0")?,
                get_page_width: *lib.get(b"FPDF_GetPageWidthF\0")?,
                get_page_height: *lib.get(b"FPDF_GetPageHeightF\0")?,
                bitmap_create: *lib.get(b"FPDFBitmap_Create\0")?,
                bitmap_fill_rect: *lib.get(b"FPDFBitmap_FillRect\0")?,
                render_page_bitmap: *lib.get(b"FPDF_RenderPageBitmap\0")?,
                bitmap_get_buffer: *lib.get(b"FPDFBitmap_GetBuffer\0")?,
                bitmap_get_stride: *lib.get(b"FPDFBitmap_GetStride\0")?,
                bitmap_destroy: *lib.get(b"FPDFBitmap_Destroy\0")?,
            };
            let mut users = USERS.lock().unwrap();
            if *users == 0 {
                (lib.get::<unsafe extern "C" fn()>(b"FPDF_InitLibrary\0")?)();
            }
            *users += 1;
            Ok(Self {
                lib,
                fns,
                page_size: std::cell::Cell::new((0., 0.)),
            })
        }
    }
    pub fn print_copy(&self, bytes: &[u8], pages: &[i32]) -> Result<Vec<u8>> {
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
        unsafe {
            let f = &self.fns;
            let doc = (f.load_mem)(bytes.as_ptr(), bytes.len(), std::ptr::null());
            if doc.is_null() {
                bail!("PDFium failed loading PDF")
            }
            let mut pg = (f.load_page)(doc, page);
            if pg.is_null() {
                (f.close_doc)(doc);
                bail!("invalid page {page}")
            }
            // Flatten only this ephemeral render document. The authoritative PDF
            // and all saved outputs retain their interactive widgets and scripts.
            let flat = (f.flatten_page)(pg, 0);
            if flat == 0 {
                (f.close_page)(pg);
                (f.close_doc)(doc);
                bail!("PDFium render-only annotation flatten failed")
            }
            if flat == 1 {
                (f.close_page)(pg);
                pg = (f.load_page)(doc, page);
                if pg.is_null() {
                    (f.close_doc)(doc);
                    bail!("reload flattened render page failed")
                }
            }
            let w = (f.get_page_width)(pg);
            let h = (f.get_page_height)(pg);
            self.page_size.set((w, h));
            let height = (width as f32 * h / w).ceil() as usize;
            let bm = (f.bitmap_create)(width as i32, height as i32, i32::from(transparent));
            if bm.is_null() {
                (f.close_page)(pg);
                (f.close_doc)(doc);
                bail!("bitmap allocation failed")
            }
            (f.bitmap_fill_rect)(
                bm,
                0,
                0,
                width as i32,
                height as i32,
                if transparent { 0x00000000 } else { 0xffffffff },
            );
            (f.render_page_bitmap)(bm, pg, 0, 0, width as i32, height as i32, 0, 1);
            let data = (f.bitmap_get_buffer)(bm);
            let stride = (f.bitmap_get_stride)(bm) as usize;
            let mut rgba = vec![0u8; width * height * 4];
            for y in 0..height {
                let src_row = std::slice::from_raw_parts(data.add(y * stride), width * 4);
                let dst_row = &mut rgba[y * width * 4..(y + 1) * width * 4];
                if transparent {
                    for (src, dst) in src_row
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                    {
                        dst[0] = src[2];
                        dst[1] = src[1];
                        dst[2] = src[0];
                        dst[3] = src[3];
                    }
                } else {
                    for (src, dst) in src_row
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                    {
                        dst[0] = src[2];
                        dst[1] = src[1];
                        dst[2] = src[0];
                        dst[3] = 255;
                    }
                }
            }
            (f.bitmap_destroy)(bm);
            (f.close_page)(pg);
            (f.close_doc)(doc);
            Ok((width, height, rgba))
        }
    }
}
impl Drop for Renderer {
    fn drop(&mut self) {
        let mut users = USERS.lock().unwrap();
        *users -= 1;
        if *users != 0 {
            return;
        }
        unsafe {
            if let Ok(f) = self
                .lib
                .get::<unsafe extern "C" fn()>(b"FPDF_DestroyLibrary\0")
            {
                f();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
