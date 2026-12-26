mod combat;
mod desktop_runtime;
mod header;
mod state;
mod theme;

use crate::{
    combat::{CombatDashboardState, CombatSheetSnapshot},
    pdf::Pdf,
    render::Renderer,
    runtime::Runtime,
};
use anyhow::{bail, Result};
use desktop_runtime::{ActionCompletion, DesktopBridge, DesktopRuntime, DialogEvent};
use eframe::egui::{self, ColorImage};
use serde_json::{json, Value};
use state::{
    pdf_rect_to_screen, LayoutPrefs, ProjectionCache, SidebarPosition, ToolbarPosition,
    ToolsBarPosition, ZoomState,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::PathBuf,
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};
use theme::{Palette, ThemeMode};

// Use the release's position and keys: later movement/key releases in the
// same frame can already have changed InputState's final pointer/key state.
fn activation_input(events: &[egui::Event], rect: egui::Rect) -> Option<(egui::Pos2, Value)> {
    events.iter().rev().find_map(|event| match event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers,
        } if rect.contains(*pos) => Some((
            *pos,
            json!({"shift":modifiers.shift,"modifier":modifiers.ctrl || modifiers.mac_cmd}),
        )),
        _ => None,
    })
}

fn page_widget_hit(widgets: &[Value], x: f32, y: f32) -> Option<Value> {
    widgets
        .iter()
        .rev()
        .find(|widget| {
            // MPMB uses large read-only push buttons for page artwork. They
            // remain visible, but must not intercept the editable fields drawn
            // over them (for example the Constitution score).
            if widget["type"] == "button" && widget["readonly"] == true {
                return false;
            }
            let rect = &widget["rect"];
            x >= rect[0].as_f64().unwrap_or(0.) as f32
                && x <= rect[2].as_f64().unwrap_or(0.) as f32
                && y >= rect[1].as_f64().unwrap_or(0.) as f32
                && y <= rect[3].as_f64().unwrap_or(0.) as f32
        })
        .cloned()
}

const TOOLBAR_IMPORT_SCRIPT_ACTION: &str = "if(ImportUserScriptFile())RunUserScript(false,false)";

// Map Unicode Mathematical Alphanumeric Symbols (U+1D400..=U+1D7FF) and the
// italic-h Planck constant (U+210E) to plain ASCII for display-only labels and
// choices because egui's bundled fonts do not ship glyphs for those ranges.
// Never apply this to stored values, field/control identifiers, or option keys.
fn math_alnum_ascii(ch: char) -> Option<char> {
    let cp = ch as u32;
    if cp == 0x210E {
        return Some('h');
    }
    if (0x1D400..=0x1D6A3).contains(&cp) {
        let unassigned = matches!(
            cp,
            0x1D455
                | 0x1D49D
                | 0x1D4A0
                | 0x1D4A1
                | 0x1D4A3
                | 0x1D4A4
                | 0x1D4A7
                | 0x1D4A8
                | 0x1D4AD
                | 0x1D4BA
                | 0x1D4BC
                | 0x1D4C4
                | 0x1D506
                | 0x1D50B
                | 0x1D50C
                | 0x1D515
                | 0x1D51D
                | 0x1D53A
                | 0x1D53F
                | 0x1D545
                | 0x1D547..=0x1D549 | 0x1D551
        );
        if unassigned {
            return None;
        }
        let offset = (cp - 0x1D400) % 52;
        let ascii = if offset < 26 {
            b'A' + offset as u8
        } else {
            b'a' + (offset - 26) as u8
        };
        return Some(ascii as char);
    }
    if (0x1D7CE..=0x1D7FF).contains(&cp) {
        let digit = ((cp - 0x1D7CE) % 10) as u8;
        return Some((b'0' + digit) as char);
    }
    None
}

fn readable_display_char(ch: char) -> Option<Option<char>> {
    if let Some(ascii) = math_alnum_ascii(ch) {
        return Some(Some(ascii));
    }
    match ch {
        // Strip zero-width sort/formatting characters MPMB uses in list labels.
        '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' => Some(None),
        // Normalize en/em/narrow spaces to standard ASCII space so they never render as tofu.
        '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' => Some(Some(' ')),
        _ => None,
    }
}

fn readable_display_text(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.chars().any(|ch| readable_display_char(ch).is_some()) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match readable_display_char(ch) {
            Some(Some(mapped)) => out.push(mapped),
            Some(None) => {}
            None => out.push(ch),
        }
    }
    std::borrow::Cow::Owned(out)
}

pub fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--dialog") {
        return dialog_process();
    }
    if matches!(
        args.first().map(String::as_str),
        Some("-h" | "--help" | "--version")
    ) {
        println!(
            "mpmb-reader {} — native desktop & web reader for MPMB Character Record Sheets\n\
             Usage:\n\
               mpmb-reader [<sheet.pdf>] [--probe <scenario.json> <report.json>]\n\
               mpmb-reader serve [--bind 127.0.0.1:8080] [--dir ./sheets] [--git-repo <url>]\n\
               mpmb-reader bench [<sheet.pdf> | --synthetic] [--iterations N] [--warmup N] [--skip-render] [--out report.json]\n\
               (Pass ./bench or ./serve to open a local file named 'bench' or 'serve'.)\n\
             PDFium: auto-discovered (MPMB_PDFIUM overrides)\n\
             Theme: MPMB_THEME=dark|light",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }
    let mut reader_theme = ThemeMode::from_env();
    let mut auto_opened_recent = false;
    let pdf = if let Some(first) = args.first() {
        let pdf_path = PathBuf::from(first);
        set_active_theme(reader_theme);
        let opened = Arc::new(Pdf::open(&pdf_path)?);
        let skip_recent = matches!(
            args.get(1).map(String::as_str),
            Some("--desktop-smoke" | "--probe")
        ) || std::env::var_os("MPMB_UI_SMOKE_DIR").is_some();
        if !skip_recent {
            record_recent_file(&opened.path);
        }
        opened
    } else {
        // Open the most recent sheet automatically when available; only show the
        // first-run launcher when there are no valid previous sheets.
        let auto_opened = load_recent_files().into_iter().find_map(|recent| {
            Pdf::open(&recent).ok().map(|opened| {
                set_active_theme(reader_theme);
                Arc::new(opened)
            })
        });
        if let Some(opened) = auto_opened {
            auto_opened_recent = true;
            opened
        } else {
            match run_launcher_window()? {
                Some((opened, mode)) => {
                    reader_theme = mode;
                    set_active_theme(reader_theme);
                    opened
                }
                None => return Ok(()),
            }
        }
    };
    if args.get(1).map(String::as_str) == Some("--probe") {
        let scenario: Value = serde_json::from_slice(&std::fs::read(
            args.get(2)
                .ok_or_else(|| anyhow::anyhow!("missing scenario"))?,
        )?)?;
        let report_path = args
            .get(3)
            .ok_or_else(|| anyhow::anyhow!("missing report"))?;
        let executable_calculations = pdf
            .order
            .iter()
            .filter(|entry| match entry {
                crate::pdf::CalculationEntry::Field(name) => {
                    pdf.fields.get(name).is_some_and(|field| {
                        field.actions.get("C").is_some_and(|code| !code.is_empty())
                    })
                }
                crate::pdf::CalculationEntry::Preserved { .. } => false,
            })
            .count();
        let mut report = json!({"passed":false,"stages":[],"script_count":pdf.scripts.len(),"field_count":pdf.fields.len(),"calculation_count":executable_calculations,"calculation_order_entries":pdf.order.len()});
        let result = (|| -> Result<()> {
            let runtime = Runtime::new(
                &pdf,
                scenario["dialogs"].as_array().cloned().unwrap_or_default(),
                scenario["alerts"].as_array().cloned().unwrap_or_default(),
                scenario["interactive"].as_bool().unwrap_or(false),
                scenario["print_output_dir"].as_str().map(PathBuf::from),
                scenario["attachment_output_dir"]
                    .as_str()
                    .map(PathBuf::from),
            )?;
            report["loaded_scripts"] = json!(runtime.loaded);
            if let Some(steps) = scenario["steps"].as_array() {
                for step in steps {
                    let result = match step["op"].as_str().unwrap_or("") {
                        "edit" => runtime
                            .edit(step["field"].as_str().unwrap_or(""), &step["value"])
                            .map(|_| Value::Null),
                        "user-edit" => runtime
                            .user_edit(step["field"].as_str().unwrap_or(""), &step["value"])
                            .map(|_| Value::Null),
                        "select-choice" => runtime
                            .select_choice(step["field"].as_str().unwrap_or(""), &step["value"])
                            .map(|_| Value::Null),
                        "eval" => runtime.eval(step["code"].as_str().unwrap_or("")),
                        "advance" => runtime
                            .advance(step["ms"].as_u64().unwrap_or(0))
                            .map(|_| Value::Null),
                        "assert" => {
                            let state = runtime.snapshot()?;
                            for (k, v) in step["values"]
                                .as_object()
                                .ok_or_else(|| anyhow::anyhow!("assert needs values"))?
                            {
                                if state[k]["value"]
                                    .as_str()
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| state[k]["value"].to_string())
                                    != v.as_str()
                                        .map(str::to_owned)
                                        .unwrap_or_else(|| v.to_string())
                                {
                                    bail!("field {k}: got {}, expected {v}", state[k]["value"])
                                }
                            }
                            Ok(Value::Null)
                        }
                        "save" => {
                            runtime.ready()?;
                            pdf.save_new(
                                &runtime.snapshot()?,
                                std::path::Path::new(step["path"].as_str().unwrap_or("")),
                            )
                            .map(|_| Value::Null)
                        }
                        "render" => {
                            let renderer = Renderer::new()?;
                            let (w, h, pixels) = renderer.render(
                                &pdf.project_for_render(&runtime.snapshot()?)?,
                                if let Some(code) = step["page_eval"].as_str() {
                                    runtime.eval(code)?.as_i64().ok_or_else(|| {
                                        anyhow::anyhow!("page expression must yield an integer")
                                    })? as i32
                                } else {
                                    step["page"].as_i64().unwrap_or(0) as i32
                                },
                                900,
                            )?;
                            let mut file = std::fs::File::create(
                                step["path"].as_str().unwrap_or("output/testing/render.ppm"),
                            )?;
                            write!(file, "P6\n{w} {h}\n255\n")?;
                            for p in pixels.as_chunks::<4>().0 {
                                file.write_all(&p[..3])?
                            }
                            Ok(json!({"width":w,"height":h}))
                        }
                        _ => bail!("unknown probe operation"),
                    };
                    report["stages"].as_array_mut().unwrap().push(json!({"op":step["op"],"passed":result.is_ok(),"result":result.as_ref().ok(),"error":result.as_ref().err().map(|e|format!("{e:#}"))}));
                    report["diagnostics"] = runtime.diagnostics()?;
                    result?;
                }
            }
            report["diagnostics"] = runtime.diagnostics()?;
            if report["diagnostics"]["errors"]
                .as_array()
                .is_some_and(|e| !e.is_empty())
            {
                bail!("original scripts reported errors; see diagnostics")
            }
            Ok(())
        })();
        report["passed"] = json!(result.is_ok());
        if let Err(e) = &result {
            report["error"] = json!(format!("{e:#}"))
        }
        std::fs::write(report_path, serde_json::to_vec_pretty(&report)?)?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        return result;
    }
    let smoke = if args.get(1).map(String::as_str) == Some("--desktop-smoke") {
        Some(PathBuf::from(
            args.get(2)
                .ok_or_else(|| anyhow::anyhow!("missing smoke directory"))?,
        ))
    } else {
        None
    };
    if let Some(dir) = &smoke {
        std::fs::create_dir_all(dir)?;
        std::env::set_var("MPMB_UI_SMOKE_DIR", dir);
    }
    let app = match build_reader(pdf, reader_theme, smoke.clone()) {
        Ok(app) => app,
        Err(err) if auto_opened_recent => {
            eprintln!("Failed to open most recent sheet ({err:#}); falling back to launcher.");
            match run_launcher_window()? {
                Some((opened, mode)) => {
                    reader_theme = mode;
                    set_active_theme(reader_theme);
                    build_reader(opened, reader_theme, smoke)?
                }
                None => return Ok(()),
            }
        }
        Err(err) => return Err(err),
    };
    let window_title = format!("{} — MPMB Reader", app.doc_title);
    eframe::run_native(&window_title, options(), Box::new(|_| Ok(Box::new(app))))
        .map_err(|e| anyhow::anyhow!(e.to_string()))
}

fn build_reader(pdf: Arc<Pdf>, reader_theme: ThemeMode, smoke: Option<PathBuf>) -> Result<Reader> {
    let mut smoke_dialogs = if smoke.is_some() {
        vec![json!({"result":"ok"})]
    } else {
        vec![]
    };
    if smoke.is_some() && std::env::var_os("MPMB_UI_SMOKE_CONSOLE").is_some() {
        if let Some(source) = std::env::var_os("MPMB_UI_SMOKE_IMPORT_SOURCE") {
            let source = PathBuf::from(source).canonicalize()?;
            smoke_dialogs.push(json!({"title":"IMPORT FROM PDF DIALOG","result":"ok","values":{"fLoc":source,"fRel":false,"icYe":false,"icNo":true}}));
        }
    }
    let (dialog_tx, dialog_rx) = mpsc::channel();
    let bridge = Arc::new(DesktopBridge::new(dialog_tx));
    let rt = DesktopRuntime::spawn(
        Arc::clone(&pdf),
        smoke_dialogs,
        if smoke.is_some() {
            vec![json!(1), json!(1)]
        } else {
            vec![]
        },
        Arc::clone(&bridge),
    )?;
    if smoke.is_some() {
        let smoke_bookmark = std::env::var_os("MPMB_UI_SMOKE_BOOKMARK").is_some();
        rt.call(move |rt| -> Result<()> {
            rt.advance(4100)?;
            rt.edit("PC Name", &json!("Native Vertical Slice"))?;
            rt.edit("Str", &json!("18"))?;
            if smoke_bookmark {
                rt.command("createBookmarks(bookmarkRoot,{'Native bookmark navigation':{cExpr:\"getField('PC Name').value=event.target.name;pageNum=1;\"}});bookmarkRoot.children[0].color=['RGB',0.2,0.7,0.4]")?;
            }
            Ok(())
        })??;
    }
    let editor = load_editor(&rt, "PC Name")?;
    let doc_title = pdf
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Character Sheet".into());
    let (initial_rev, initial_js_dirty) = rt
        .call(|rt| {
            let (rev, dirty) = query_runtime_state(rt);
            (rev.unwrap_or(0), dirty.unwrap_or(false))
        })
        .unwrap_or((0, false));
    let pdf_for_meta = Arc::clone(&pdf);
    let cache = rt.call(move |rt| {
        let mut cache = ProjectionCache::default();
        cache.ensure_metadata(rt, &pdf_for_meta, initial_rev);
        cache
    })?;
    let save_path = default_save_path(
        &pdf.path,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis(),
    );
    Ok(Reader {
        doc_title,
        menu_images: BTreeMap::new(),
        render_revision: initial_rev,
        last_js_dirty: initial_js_dirty,
        cache,
        cached_metadata_rev: Some(initial_rev),
        console_view: Value::Null,
        theme_mode: reader_theme,
        theme_applied: None,
        sidebar_open: true,
        reveal_editor: false,
        active_field_editor_open: false,
        active_widget_index: None,
        active_editor_page: None,
        active_editor_focus_ids: None,
        layout: load_layout_prefs(),
        alt_was_down: false,
        alt_other_key: false,
        menu_nav: MenuNav::default(),
        menu_anchor: egui::Rect::NOTHING,
        cached_menu_items: None,
        cached_runtime_highlight: None,
        recent_files: load_recent_files(),
        pending_open_path: None,
        zoom: ZoomState::default(),
        zoom_changed_at: None,
        page_jump_buf: "1".into(),
        save_modal_open: false,
        save_modal_focus: false,
        save_modal_close_after: false,
        save_error: None,
        unsaved: false,
        confirm_close: false,
        allow_close: false,
        pending_close: false,
        pending_save_in_place: false,
        pending_save_as: None,
        pending_step_field: None,
        prev_frame_focused: None,
        smoke,
        smoke_phase: 0,
        current_path: pdf.path.clone(),
        pdf,
        rt,
        bridge,
        dialog_rx,
        dialog_stack: Vec::new(),
        next_dialog_id: 0,
        renderer: Renderer::new()?,
        page: 0,
        last_js_page: 0,
        scroll_to_page: None,
        pending_scroll_delta: egui::Vec2::ZERO,
        page_frame_tick: 0,
        page_textures: BTreeMap::new(),
        page_aspects: BTreeMap::new(),
        page_widgets_cache: BTreeMap::new(),
        editor,
        status: "Ready".into(),
        status_is_error: false,
        bookmarks_pane_applied: false,
        save_path,
        combat_open: false,
        combat_state: CombatDashboardState::default(),
        combat_snapshot: CombatSheetSnapshot::default(),
        combat_snapshot_rev: None,
    })
}

const APP_ID: &str = "io.github.afaskar.MpmbReader";

fn options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id(APP_ID)
            .with_inner_size([1360., 900.])
            .with_min_inner_size([920., 620.]),
        ..Default::default()
    }
}
fn dialog_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id(APP_ID)
            .with_inner_size([960., 720.])
            .with_min_inner_size([420., 220.]),
        ..Default::default()
    }
}
fn default_save_path(source_pdf: &std::path::Path, stamp_ms: u128) -> String {
    let stem = source_pdf
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("character-sheet");
    let dir = source_pdf
        .parent()
        .filter(|p| !p.as_os_str().is_empty() && p.is_dir())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    dir.join(format!("{stem}-copy-{stamp_ms}.pdf"))
        .to_string_lossy()
        .into_owned()
}

fn base_copy_stem(stem: &str) -> &str {
    if let Some((prefix, suffix)) = stem.rsplit_once("-copy-") {
        if !prefix.is_empty()
            && !suffix.is_empty()
            && suffix
                .split('-')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        {
            return prefix;
        }
    }
    stem
}

fn next_unused_save_path(
    current_path: &str,
    source_pdf: &std::path::Path,
    stamp_ms: u128,
) -> String {
    let trimmed = current_path.trim();
    let current = if trimmed.is_empty() {
        None
    } else {
        Some(std::path::Path::new(trimmed))
    };
    let dir = current
        .and_then(|p| p.parent())
        .filter(|p| !p.as_os_str().is_empty() && p.is_dir())
        .or_else(|| {
            source_pdf
                .parent()
                .filter(|p| !p.as_os_str().is_empty() && p.is_dir())
        })
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let raw_stem = current
        .and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            source_pdf
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("character-sheet");
    let stem = base_copy_stem(raw_stem);
    let first = dir.join(format!("{stem}-copy-{stamp_ms}.pdf"));
    if !first.exists() && first != source_pdf {
        return first.to_string_lossy().into_owned();
    }
    for index in 2u32.. {
        let candidate = dir.join(format!("{stem}-copy-{stamp_ms}-{index}.pdf"));
        if !candidate.exists() && candidate != source_pdf {
            return candidate.to_string_lossy().into_owned();
        }
    }
    first.to_string_lossy().into_owned()
}

fn validate_desktop_save_target(raw_path: &str) -> Result<PathBuf> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        bail!("Enter a PDF file path to save.");
    }
    let target = PathBuf::from(trimmed);
    if target.is_dir() {
        bail!("That path is a folder. Choose a .pdf filename instead.");
    }
    Ok(target)
}

fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn save_path_input_row(
    ui: &mut egui::Ui,
    save_path: &mut String,
    save_error: &mut Option<String>,
    request_focus: &mut bool,
    width: f32,
) -> bool {
    let mut enter_submit = false;
    ui.horizontal(|ui| {
        let resp = ui.add(
            egui::TextEdit::singleline(save_path)
                .desired_width(width)
                .hint_text("output/testing/my-character.pdf"),
        );
        if std::mem::take(request_focus) {
            resp.request_focus();
        }
        if resp.changed() {
            *save_error = None;
        }
        if resp.lost_focus()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
        {
            enter_submit = true;
        }
        if ui.button("Browse…").clicked() {
            if let Some(chosen) = browse_save_path(save_path) {
                *save_path = chosen;
                *save_error = None;
            }
        }
    });
    enter_submit
}

const MAX_RECENT_FILES: usize = 10;

fn recent_files_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    #[cfg(not(target_os = "windows"))]
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".local/state"))
        })?;
    Some(base.join("mpmb-reader").join("recent.json"))
}

fn load_recent_files_from(store: &std::path::Path) -> Vec<PathBuf> {
    let Ok(raw) = std::fs::read_to_string(store) else {
        return Vec::new();
    };
    let Ok(entries) = serde_json::from_str::<Vec<String>>(&raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries {
        let p = PathBuf::from(entry);
        if p.is_file() && !out.contains(&p) {
            out.push(p);
            if out.len() >= MAX_RECENT_FILES {
                break;
            }
        }
    }
    out
}

fn load_recent_files() -> Vec<PathBuf> {
    recent_files_path()
        .map(|p| load_recent_files_from(&p))
        .unwrap_or_default()
}

fn record_recent_file_in(store: &std::path::Path, path: &std::path::Path) {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mut list = load_recent_files_from(store);
    list.retain(|p| p != &canonical);
    list.insert(0, canonical);
    list.truncate(MAX_RECENT_FILES);
    if let Some(parent) = store.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let strings: Vec<String> = list
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if let Ok(json) = serde_json::to_string_pretty(&strings) {
        let _ = std::fs::write(store, json);
    }
}

fn record_recent_file(path: &std::path::Path) {
    if let Some(store) = recent_files_path() {
        record_recent_file_in(&store, path);
    }
}

fn clear_recent_files() {
    if let Some(store) = recent_files_path() {
        let _ = std::fs::write(store, "[]");
    }
}

fn layout_prefs_path() -> Option<PathBuf> {
    recent_files_path().and_then(|p| p.parent().map(|dir| dir.join("layout.json")))
}

fn load_layout_prefs() -> LayoutPrefs {
    if std::env::var_os("MPMB_UI_SMOKE_DIR").is_some() {
        return LayoutPrefs::default();
    }
    layout_prefs_path()
        .map(|p| LayoutPrefs::load_from(&p))
        .unwrap_or_default()
}

fn save_layout_prefs(prefs: &LayoutPrefs) {
    if std::env::var_os("MPMB_UI_SMOKE_DIR").is_some() {
        return;
    }
    if let Some(path) = layout_prefs_path() {
        prefs.save_to(&path);
    }
}

type LauncherSelection = Arc<Mutex<Option<(Arc<Pdf>, ThemeMode)>>>;

struct Launcher {
    chosen: LauncherSelection,
    status: String,
    status_is_error: bool,
    theme_mode: ThemeMode,
    theme_applied: Option<ThemeMode>,
    recent_files: Vec<PathBuf>,
    recent_store: Option<PathBuf>,
}

impl Launcher {
    fn open_candidate(&mut self, ctx: &egui::Context, path: PathBuf, missing_msg: &str) -> bool {
        if !path.is_file() {
            self.status = format!("{missing_msg}: {}", path.display());
            self.status_is_error = true;
            return false;
        }
        match Pdf::open(&path) {
            Ok(pdf) => {
                if let Some(store) = &self.recent_store {
                    record_recent_file_in(store, &pdf.path);
                } else {
                    record_recent_file(&pdf.path);
                }
                *self.chosen.lock().unwrap() = Some((Arc::new(pdf), self.theme_mode));
                self.status.clear();
                self.status_is_error = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                true
            }
            Err(err) => {
                self.status = format!(
                    "Could not open {}: {err:#}. Choose a valid PDF character sheet and try again.",
                    path.display()
                );
                self.status_is_error = true;
                false
            }
        }
    }

    fn draw_launcher(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        if !self.recent_files.is_empty() {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Recent sheets")
                        .small()
                        .strong()
                        .color(p.text_secondary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new(egui::RichText::new("Clear").small()).frame(false))
                        .clicked()
                    {
                        if let Some(store) = &self.recent_store {
                            let _ = std::fs::write(store, "[]");
                        } else {
                            clear_recent_files();
                        }
                        self.recent_files.clear();
                    }
                });
            });
            let mut chosen_recent = None;
            for recent in &self.recent_files {
                let label = recent
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| recent.to_string_lossy().into_owned());
                if ui
                    .add(egui::Button::selectable(false, label).truncate())
                    .on_hover_text(recent.to_string_lossy().as_ref())
                    .clicked()
                {
                    chosen_recent = Some(recent.clone());
                }
            }
            if let Some(recent) = chosen_recent {
                if self.open_candidate(&ctx, recent, "Recent file not found") {
                    return;
                }
            }
            ui.add_space(theme::units::LARGE_SPACING);
        }

        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let hint = if hovering {
            "Drop to open"
        } else {
            "Drag a trusted MPMB PDF into this window"
        };
        let mut browse = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O));
        theme::card_frame(p)
            .fill(if hovering { p.accent_soft } else { p.card_bg })
            .stroke(egui::Stroke::new(
                1.0_f32,
                if hovering { p.accent } else { p.card_stroke },
            ))
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(10.);
                    header::mark(ui, 48., p.accent);
                    ui.label(
                        egui::RichText::new("Open a character sheet")
                            .size(23.)
                            .strong(),
                    );
                    ui.label(egui::RichText::new(hint).color(p.text_secondary));
                    ui.add_space(6.);
                    browse |= theme::accent_button(ui, p, "Choose PDF…")
                        .on_hover_text("Open a local sheet (Ctrl+O)")
                        .clicked();
                    ui.add_space(10.);
                });
            });
        if browse {
            match crate::platform::open_file_dialog(
                "Open MPMB Character Sheet",
                "PDF documents",
                &["*.pdf"],
                None,
                false,
            ) {
                Ok(Some(path)) => {
                    if self.open_candidate(&ctx, path, "Selected path is not a readable file") {
                        return;
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    self.status = format!("File picker unavailable ({e:#}). Drop a PDF here.");
                    self.status_is_error = true;
                }
            }
        }
        if !self.status.is_empty() {
            ui.add_space(theme::units::LARGE_SPACING);
            egui::Frame::new()
                .fill(if self.status_is_error {
                    p.err_bg
                } else {
                    p.accent_soft
                })
                .corner_radius(egui::CornerRadius::same(theme::units::CORNER_RADIUS))
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(&self.status).color(if self.status_is_error {
                            p.err
                        } else {
                            p.text_primary
                        }),
                    );
                });
        }
        ui.add_space(theme::units::MEDIUM_SPACING);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
                    .small()
                    .color(p.text_muted),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = match self.theme_mode {
                    ThemeMode::Dark => "Light mode",
                    ThemeMode::Light => "Dark mode",
                };
                if ui.button(label).clicked() {
                    self.theme_mode = self.theme_mode.toggled();
                    set_active_theme(self.theme_mode);
                }
            });
        });
    }
}

impl eframe::App for Launcher {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let p = if self.theme_applied != Some(self.theme_mode) {
            self.theme_applied = Some(self.theme_mode);
            set_active_theme(self.theme_mode);
            theme::apply(ctx, self.theme_mode)
        } else {
            Palette::for_mode(self.theme_mode)
        };
        if ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::COMMAND, egui::Key::Q)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
        }) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        // Accept drag-and-drop PDFs anywhere on the launcher window.
        let dropped: Option<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone()));
        if let Some(path) = dropped {
            if self.open_candidate(ctx, path, "Dropped path is not a readable file") {
                return;
            }
        }
        let frame = egui::Frame::new()
            .fill(p.canvas_bg)
            .inner_margin(egui::Margin::same(24));
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                self.draw_launcher(ui, &p);
            });
        });
    }
}

fn run_launcher_window() -> Result<Option<(Arc<Pdf>, ThemeMode)>> {
    let chosen = Arc::new(Mutex::new(None));
    let app = Launcher {
        chosen: Arc::clone(&chosen),
        status: String::new(),
        status_is_error: false,
        theme_mode: ThemeMode::from_env(),
        theme_applied: None,
        recent_files: load_recent_files(),
        recent_store: None,
    };
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id(APP_ID)
            .with_inner_size([560., 360.])
            .with_min_inner_size([420., 320.])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        "MPMB Reader — Open Character Sheet",
        opts,
        Box::new(|_| Ok(Box::new(app))),
    )
    .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let selected = chosen.lock().unwrap().take();
    Ok(selected)
}

fn browse_save_path(current: &str) -> Option<String> {
    let chosen = crate::platform::save_file_dialog(
        "Save Character Sheet Copy",
        Some(("PDF documents", &["*.pdf"])),
        Some(current),
    )
    .ok()??;
    let trimmed = chosen.to_string_lossy().into_owned();
    if trimmed.is_empty() {
        None
    } else if !trimmed.to_ascii_lowercase().ends_with(".pdf") {
        Some(format!("{trimmed}.pdf"))
    } else {
        Some(trimmed)
    }
}
fn consume_multiline_commit_enter(ui: &mut egui::Ui, edit_id: egui::Id) -> bool {
    if !ui.ctx().memory(|m| m.has_focus(edit_id)) {
        return false;
    }
    ui.input_mut(|i| {
        let mut committed = false;
        i.events.retain(|ev| {
            if let egui::Event::Key {
                key: egui::Key::Enter,
                pressed: true,
                modifiers,
                ..
            } = ev
            {
                if modifiers.matches_exact(egui::Modifiers::NONE)
                    || modifiers.matches_logically(egui::Modifiers::COMMAND)
                {
                    committed = true;
                    return false;
                }
            }
            true
        });
        committed
    })
}

fn pdf_text_to_editor_text(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

fn keyword_match_rank(haystack: &str, query: &str) -> Option<u8> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let lower = readable_display_text(haystack).to_ascii_lowercase();
    let tokens: Vec<&str> = q.split_whitespace().collect();
    if tokens.is_empty() {
        return Some(0);
    }
    for token in &tokens {
        if !lower.contains(token) {
            return None;
        }
    }
    if lower == q {
        return Some(0);
    }
    if lower.starts_with(&q) {
        return Some(1);
    }
    let all_word_prefix = tokens.iter().all(|token| {
        lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word.starts_with(token))
    });
    if all_word_prefix {
        return Some(2);
    }
    if lower.contains(&q) {
        return Some(3);
    }
    Some(4)
}

fn filter_choice_items<'a>(
    items: &'a [(String, String)],
    query: &str,
) -> Vec<(usize, &'a str, &'a str)> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return items
            .iter()
            .enumerate()
            .map(|(idx, (exp, label))| (idx, exp.as_str(), label.as_str()))
            .collect();
    }
    let mut matched: Vec<(u8, usize, &'a str, &'a str)> = items
        .iter()
        .enumerate()
        .filter_map(|(idx, (exp, label))| {
            let label_rank = keyword_match_rank(label, trimmed);
            let exp_rank = if exp != label {
                keyword_match_rank(exp, trimmed)
            } else {
                None
            };
            let rank = match (label_rank, exp_rank) {
                (Some(a), Some(b)) => a.min(b),
                (Some(a), None) => a,
                (None, Some(b)) => b,
                (None, None) => return None,
            };
            Some((rank, idx, exp.as_str(), label.as_str()))
        })
        .collect();
    matched.sort_by_key(|&(rank, idx, _, _)| (rank, idx));
    matched
        .into_iter()
        .map(|(_, idx, exp, label)| (idx, exp, label))
        .collect()
}

fn in_place_font_px(text_size_pt: f32, scale: f32, rect_height: f32, multiline: bool) -> f32 {
    let safe_scale = if scale.is_finite() && scale > 0.05 {
        scale
    } else {
        1.0
    };
    if text_size_pt.is_finite() && text_size_pt > 0.5 {
        (text_size_pt * safe_scale).clamp(9.0, 48.0)
    } else if multiline {
        (10.0 * safe_scale).clamp(10.0, 22.0)
    } else {
        (rect_height * 0.68).clamp(9.0, 36.0)
    }
}

fn in_place_alignment(alignment: &str) -> egui::Align {
    match alignment {
        "center" => egui::Align::Center,
        "right" => egui::Align::RIGHT,
        _ => egui::Align::LEFT,
    }
}

struct SidebarEditor {
    name: String,
    value: String,
    kind: String,
    editable: bool,
    readonly: bool,
    multiline: bool,
    text_size: f32,
    alignment: String,
    password: bool,
    items: Vec<(String, String)>,
    choice_search: String,
    choice_filter_active: bool,
    choice_highlight: Option<usize>,
    dirty: bool,
}

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
enum DraftAction {
    Apply,
    Discard,
}

enum InPlaceAction {
    CommitText { close: bool },
    SelectChoice(String),
}

impl SidebarEditor {
    #[cfg(test)]
    fn draw_text(&mut self, ui: &mut egui::Ui, reveal: bool) -> Option<DraftAction> {
        // TextEdit stores its cursor and undo stack under the widget ID.
        let response = ui.add(
            egui::TextEdit::multiline(&mut self.value)
                .id_salt(("field-value", &self.name))
                .desired_width(f32::INFINITY)
                .desired_rows(2),
        );
        if reveal {
            response.request_focus();
        }
        self.dirty |= response.changed();
        if !self.dirty || !ui.is_enabled() || ui.memory(|m| m.top_modal_layer().is_some()) {
            return None;
        }
        // Escape clears egui focus at the beginning of the frame.
        if (response.lost_focus() || response.has_focus())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            return Some(DraftAction::Discard);
        }
        if response.has_focus()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter))
        {
            return Some(DraftAction::Apply);
        }
        None
    }

    fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            value: String::new(),
            kind: "text".into(),
            editable: true,
            readonly: false,
            multiline: false,
            text_size: 0.0,
            alignment: "left".into(),
            password: false,
            items: Vec::new(),
            choice_search: String::new(),
            choice_filter_active: false,
            choice_highlight: None,
            dirty: false,
        }
    }

    fn can_edit(&self) -> bool {
        !self.readonly && matches!(self.kind.as_str(), "text" | "combobox" | "listbox")
    }

    fn is_choice(&self) -> bool {
        matches!(self.kind.as_str(), "combobox" | "listbox")
    }

    fn refresh(&mut self, rt: &Runtime) -> Result<()> {
        let info = rt.eval(&format!(
            "(function(){{var f=getField({});if(!f)return null;return {{value:f.valueAsString,type:f.type,editable:!!f.editable,readonly:!!f.readonly,multiline:!!f.multiline,textSize:Number(f.textSize)||0,alignment:String(f.alignment||'left'),password:!!f.password,items:(f.items||[]).map(function(it){{return Array.isArray(it)?[String(it[0]),String(it.length>1?it[1]:it[0])]:[String(it),String(it)]}})}}}})()",
            serde_json::to_string(&self.name)?
        ))?;
        self.value = pdf_text_to_editor_text(info["value"].as_str().unwrap_or(""));
        self.kind = info["type"].as_str().unwrap_or("text").to_owned();
        self.editable = info["editable"].as_bool().unwrap_or(true);
        self.readonly = info["readonly"].as_bool().unwrap_or(false);
        self.multiline = info["multiline"].as_bool().unwrap_or(false);
        self.text_size = info["textSize"].as_f64().unwrap_or(0.0) as f32;
        self.alignment = info["alignment"].as_str().unwrap_or("left").to_owned();
        self.password = info["password"].as_bool().unwrap_or(false);
        self.items = info["items"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|pair| {
                        let pair = pair.as_array()?;
                        Some((
                            pair.first()?.as_str()?.to_owned(),
                            pair.get(1)?.as_str()?.to_owned(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.choice_search.clear();
        self.choice_filter_active = false;
        self.choice_highlight = None;
        Ok(())
    }

    #[cfg(test)]
    fn commit(&mut self, rt: &Runtime) -> Result<()> {
        rt.user_edit(&self.name, &json!(self.value))?;
        self.refresh(rt)?;
        self.dirty = false;
        Ok(())
    }

    #[cfg(test)]
    fn commit_pending(&mut self, rt: &Runtime) -> Result<()> {
        if self.dirty {
            self.commit(rt)?;
        }
        Ok(())
    }

    #[cfg(test)]
    fn discard(
        &mut self,
        rt: &Runtime,
        status: &mut String,
        status_is_error: &mut bool,
    ) -> Result<()> {
        self.refresh(rt)?;
        self.dirty = false;
        *status = "Draft discarded".into();
        *status_is_error = false;
        Ok(())
    }

    #[cfg(test)]
    fn select(&mut self, rt: &Runtime, name: &str) -> Result<()> {
        self.commit_pending(rt)?;
        self.name = name.to_owned();
        self.refresh(rt)?;
        self.dirty = false;
        Ok(())
    }
}

// Load the name and all inspector state together. A failed field query must
// never pair the previous value with a different edit target.
fn load_editor(rt: &DesktopRuntime, name: &str) -> Result<SidebarEditor> {
    let mut editor = SidebarEditor::new(name);
    rt.call(move |rt| {
        editor.refresh(rt)?;
        Ok(editor)
    })?
}

struct ModalDialogSlot {
    id: u64,
    title_key: String,
    is_alert: bool,
    dialog: Dialog,
    reply_tx: Option<mpsc::Sender<Result<Value>>>,
}

fn apply_dialog_event(
    event: DialogEvent,
    stack: &mut Vec<ModalDialogSlot>,
    next_id: &mut u64,
    theme: ThemeMode,
) {
    match event {
        DialogEvent::Present {
            request,
            is_alert,
            reply_tx,
        } => {
            let title_key = request["description"]["name"]
                .as_str()
                .unwrap_or("")
                .to_owned();
            if let Some(pos) = stack.iter().rposition(|slot| {
                slot.reply_tx.is_none() && slot.is_alert == is_alert && slot.title_key == title_key
            }) {
                stack.truncate(pos + 1);
                let slot = &mut stack[pos];
                slot.dialog.apply_update(&request, theme);
                slot.reply_tx = Some(reply_tx);
            } else {
                *next_id += 1;
                let id = *next_id;
                let dialog = Dialog::from_request(&request, theme);
                stack.push(ModalDialogSlot {
                    id,
                    title_key,
                    is_alert,
                    dialog,
                    reply_tx: Some(reply_tx),
                });
            }
        }
        DialogEvent::PopAlert => {
            if let Some(pos) = stack.iter().rposition(|s| s.is_alert) {
                stack.remove(pos);
            }
        }
    }
}

fn default_modal_size(screen: egui::Vec2, is_alert: bool) -> egui::Vec2 {
    let max_w = (screen.x - 40.0).max(360.0);
    let max_h = (screen.y - 40.0).max(240.0);
    if is_alert {
        egui::vec2(680.0_f32.min(max_w), 440.0_f32.min(max_h))
    } else {
        egui::vec2(960.0_f32.min(max_w), 720.0_f32.min(max_h))
    }
}

struct CachedPageTexture {
    texture: egui::TextureHandle,
    page_size: (f32, f32),
    width_px: usize,
    rev: u64,
    last_used: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TopMenu {
    File,
    View,
    Sheets,
}

impl TopMenu {
    fn from_root_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::File),
            1 => Some(Self::View),
            2 => Some(Self::Sheets),
            _ => None,
        }
    }

    fn root_index(self) -> usize {
        match self {
            Self::File => 0,
            Self::View => 1,
            Self::Sheets => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MenuNav {
    open: bool,
    /// 0 = root (File / View / Sheets / Exit), 1 = category menu, 2 = nested submenu
    depth: u8,
    root_index: usize,
    item_index: usize,
    sub_index: usize,
}

impl MenuNav {
    fn open_root(&mut self) {
        self.open = true;
        self.depth = 0;
        self.root_index = 0;
        self.item_index = 0;
        self.sub_index = 0;
    }

    fn open_category(&mut self, menu: TopMenu) {
        self.open = true;
        self.depth = 1;
        self.root_index = menu.root_index();
        self.item_index = 0;
        self.sub_index = 0;
    }

    fn close(&mut self) {
        self.open = false;
        self.depth = 0;
        self.root_index = 0;
        self.item_index = 0;
        self.sub_index = 0;
    }

    fn active_category(&self) -> Option<TopMenu> {
        if self.open {
            TopMenu::from_root_index(self.root_index)
        } else {
            None
        }
    }

    fn step_down(&mut self, root_count: usize, item_count: usize, sub_count: usize) {
        match self.depth {
            0 if root_count > 0 => {
                self.root_index = (self.root_index + 1) % root_count;
                self.item_index = 0;
                self.sub_index = 0;
            }
            1 if item_count > 0 => {
                self.item_index = (self.item_index + 1) % item_count;
                self.sub_index = 0;
            }
            2 if sub_count > 0 => {
                self.sub_index = (self.sub_index + 1) % sub_count;
            }
            _ => {}
        }
    }

    fn step_up(&mut self, root_count: usize, item_count: usize, sub_count: usize) {
        match self.depth {
            0 if root_count > 0 => {
                self.root_index = (self.root_index + root_count - 1) % root_count;
                self.item_index = 0;
                self.sub_index = 0;
            }
            1 if item_count > 0 => {
                self.item_index = (self.item_index + item_count - 1) % item_count;
                self.sub_index = 0;
            }
            2 if sub_count > 0 => {
                self.sub_index = (self.sub_index + sub_count - 1) % sub_count;
            }
            _ => {}
        }
    }

    fn step_right(&mut self, has_category: bool, sub_count: usize) {
        match self.depth {
            0 if has_category => {
                self.depth = 1;
                self.item_index = 0;
                self.sub_index = 0;
            }
            1 if sub_count > 0 => {
                self.depth = 2;
                self.sub_index = 0;
            }
            _ => {}
        }
    }

    fn step_left(&mut self) {
        if self.depth > 0 {
            self.depth -= 1;
        }
    }
}

struct Reader {
    doc_title: String,
    menu_images: BTreeMap<String, egui::TextureHandle>,
    render_revision: u64,
    last_js_dirty: bool,
    cache: ProjectionCache,
    cached_metadata_rev: Option<u64>,
    console_view: Value,
    theme_mode: ThemeMode,
    theme_applied: Option<ThemeMode>,
    sidebar_open: bool,
    reveal_editor: bool,
    active_field_editor_open: bool,
    active_widget_index: Option<usize>,
    active_editor_page: Option<i32>,
    active_editor_focus_ids: Option<(egui::Id, egui::Id)>,
    layout: LayoutPrefs,
    alt_was_down: bool,
    alt_other_key: bool,
    menu_nav: MenuNav,
    menu_anchor: egui::Rect,
    cached_menu_items: Option<(u64, Vec<Value>)>,
    cached_runtime_highlight: Option<(u64, Option<egui::Color32>)>,
    recent_files: Vec<PathBuf>,
    pending_open_path: Option<PathBuf>,
    zoom: ZoomState,
    zoom_changed_at: Option<Instant>,
    page_jump_buf: String,
    save_modal_open: bool,
    save_modal_focus: bool,
    save_modal_close_after: bool,
    save_error: Option<String>,
    unsaved: bool,
    confirm_close: bool,
    allow_close: bool,
    pending_close: bool,
    pending_save_in_place: bool,
    pending_save_as: Option<bool>,
    pending_step_field: Option<(bool, i32)>,
    prev_frame_focused: Option<egui::Id>,
    smoke: Option<PathBuf>,
    smoke_phase: u8,
    current_path: PathBuf,
    pdf: Arc<Pdf>,
    rt: DesktopRuntime,
    bridge: Arc<DesktopBridge>,
    dialog_rx: mpsc::Receiver<DialogEvent>,
    dialog_stack: Vec<ModalDialogSlot>,
    next_dialog_id: u64,
    renderer: Renderer,
    page: i32,
    last_js_page: i32,
    scroll_to_page: Option<i32>,
    pending_scroll_delta: egui::Vec2,
    page_frame_tick: u64,
    page_textures: BTreeMap<i32, CachedPageTexture>,
    page_aspects: BTreeMap<i32, f32>,
    page_widgets_cache: BTreeMap<i32, (u64, Arc<[Value]>)>,
    editor: SidebarEditor,
    status: String,
    status_is_error: bool,
    bookmarks_pane_applied: bool,
    save_path: String,
    combat_open: bool,
    combat_state: CombatDashboardState,
    combat_snapshot: CombatSheetSnapshot,
    combat_snapshot_rev: Option<u64>,
}

fn bookmark_items(ui: &mut egui::Ui, node: &Value, path: &str, action: &mut Option<String>) {
    if let Some(children) = node["children"].as_array() {
        for (index, child) in children.iter().enumerate() {
            let path = format!("{path}.children[{index}]");
            let open = child["open"] == true;
            ui.horizontal(|ui| {
                if child["children"].as_array().is_some_and(|c| !c.is_empty()) {
                    if ui
                        .small_button(if open { "−" } else { "+" })
                        .on_hover_text(if open {
                            "Collapse bookmark section"
                        } else {
                            "Expand bookmark section"
                        })
                        .clicked()
                    {
                        *action = Some(format!("{path}.open=!{path}.open"));
                    }
                } else {
                    ui.add_space(18.);
                }
                let mut text = egui::RichText::new(
                    readable_display_text(child["name"].as_str().unwrap_or("")).as_ref(),
                );
                let style = child["style"].as_i64().unwrap_or(0);
                if style & 2 != 0 {
                    text = text.strong();
                }
                if style & 1 != 0 {
                    text = text.italics();
                }
                if let Some(color) = child["color"].as_array().filter(|c| {
                    c.len() == 4
                        && c[0] == "RGB"
                        && c[1..].iter().any(|v| v.as_f64().unwrap_or(0.) > 0.)
                }) {
                    let component = |index: usize| {
                        (color[index].as_f64().unwrap_or(0.).clamp(0., 1.) * 255.).round() as u8
                    };
                    text = text.color(theme::bookmark_color(
                        ui.visuals().panel_fill,
                        egui::Color32::from_rgb(component(1), component(2), component(3)),
                    ));
                }
                if ui.link(text).clicked() {
                    *action = Some(format!("{path}.execute()"));
                }
            });
            if open {
                ui.indent(&path, |ui| bookmark_items(ui, child, &path, action));
            }
        }
    }
}
/// Convert `__host.highlightState()` (`{enabled, color}`) into a translucent overlay tint
/// whose blended appearance over a white PDF page matches Adobe Acrobat's `runtimeHighlightColor`
/// while keeping black form text crisp and readable.
fn parse_runtime_highlight_color(state: &Value) -> Option<egui::Color32> {
    if !state["enabled"].as_bool().unwrap_or(false) {
        return None;
    }
    let arr = state["color"].as_array()?;
    let space = arr.first()?.as_str()?;
    let (r, g, b) = match space {
        "T" => return None,
        "RGB" if arr.len() >= 4 => (
            arr[1].as_f64()?.clamp(0.0, 1.0) as f32,
            arr[2].as_f64()?.clamp(0.0, 1.0) as f32,
            arr[3].as_f64()?.clamp(0.0, 1.0) as f32,
        ),
        "G" if arr.len() >= 2 => {
            let v = arr[1].as_f64()?.clamp(0.0, 1.0) as f32;
            (v, v, v)
        }
        "CMYK" if arr.len() >= 5 => {
            let c = arr[1].as_f64()?.clamp(0.0, 1.0) as f32;
            let m = arr[2].as_f64()?.clamp(0.0, 1.0) as f32;
            let y = arr[3].as_f64()?.clamp(0.0, 1.0) as f32;
            let k = arr[4].as_f64()?.clamp(0.0, 1.0) as f32;
            (
                (1.0 - c) * (1.0 - k),
                (1.0 - m) * (1.0 - k),
                (1.0 - y) * (1.0 - k),
            )
        }
        _ => return None,
    };
    // Solve `fg * alpha + 1.0 * (1.0 - alpha) = target` so pastel Acrobat highlights
    // (like MPMB's default ["RGB", 0.9, 0.9, 1.0]) render true-to-color over white
    // without washing out dark text.
    let alpha = 0.32_f32;
    let channel = |target: f32| -> u8 {
        (((target - (1.0 - alpha)) / alpha).clamp(0.0, 1.0) * 255.0).round() as u8
    };
    Some(egui::Color32::from_rgba_unmultiplied(
        channel(r),
        channel(g),
        channel(b),
        (alpha * 255.0).round() as u8,
    ))
}

/// Deduplicated editable form fields on a page, preserving the PDF's tab order.
fn editable_field_names_from_widgets(widgets: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    for w in widgets {
        if w["readonly"].as_bool().unwrap_or(false) {
            continue;
        }
        let kind = w["type"].as_str().unwrap_or("");
        if !matches!(kind, "text" | "combobox" | "listbox") {
            continue;
        }
        if let Some(name) = w["name"].as_str().filter(|s| !s.is_empty()) {
            if !out.iter().any(|existing: &String| existing == name) {
                out.push(name.to_owned());
            }
        }
    }
    out
}

/// Find the next or previous editable field on the current page.
/// Returns `None` when stepping past the end/start so the caller can cross pages.
fn next_editable_field_name(
    fields: &[String],
    current: Option<&str>,
    forward: bool,
) -> Option<String> {
    if fields.is_empty() {
        return None;
    }
    match current.and_then(|c| fields.iter().position(|f| f == c)) {
        Some(idx) if forward => fields.get(idx + 1).cloned(),
        Some(idx) => idx.checked_sub(1).and_then(|i| fields.get(i).cloned()),
        None => {
            if forward {
                fields.first().cloned()
            } else {
                fields.last().cloned()
            }
        }
    }
}

impl Reader {
    fn refresh_editor(&mut self) -> Result<()> {
        if !self.rt.is_available() {
            return Ok(());
        }
        self.editor = load_editor(&self.rt, &self.editor.name)?;
        Ok(())
    }

    fn pending_draft(&self) -> Option<(String, String)> {
        if self.editor.dirty {
            Some((self.editor.name.clone(), self.editor.value.clone()))
        } else {
            None
        }
    }

    fn start_standard_action(
        &mut self,
        f: impl FnOnce(&Runtime) -> Result<()> + Send + 'static,
        refresh_combat: bool,
    ) {
        let draft = self.pending_draft();
        self.rt.start_action(move |rt| {
            let mut committed_draft = false;
            if let Some((field, val)) = draft {
                if let Err(err) = rt.user_edit(&field, &json!(val)) {
                    return ActionCompletion::Standard {
                        result: Err(err),
                        committed_draft: false,
                        select_field: None,
                        refresh_combat,
                        reveal_canvas_editor: false,
                        close_canvas_editor: false,
                        target_editor_location: None,
                        mark_unsaved: false,
                        target_page: None,
                    };
                }
                committed_draft = true;
            }
            let result = f(rt);
            ActionCompletion::Standard {
                result,
                committed_draft,
                select_field: None,
                refresh_combat,
                reveal_canvas_editor: false,
                close_canvas_editor: false,
                target_editor_location: None,
                mark_unsaved: committed_draft,
                target_page: None,
            }
        });
    }

    fn commit_choice(&mut self, value: &str, close_on_ok: bool) {
        let field = self.editor.name.clone();
        let val = value.to_owned();
        let widget_idx = self.active_widget_index;
        self.rt.start_action(move |rt| {
            let result = rt
                .select_choice_widget(&field, &json!(val), widget_idx)
                .map(|_| ());
            let ok = result.is_ok();
            ActionCompletion::Standard {
                result,
                committed_draft: ok,
                select_field: None,
                refresh_combat: false,
                reveal_canvas_editor: false,
                close_canvas_editor: close_on_ok,
                target_editor_location: None,
                mark_unsaved: false,
                target_page: None,
            }
        });
    }

    fn commit_editor(&mut self, close_on_ok: bool) {
        let field = self.editor.name.clone();
        let val = self.editor.value.clone();
        let widget_idx = self.active_widget_index;
        self.rt.start_action(move |rt| {
            let result = rt
                .user_edit_widget(&field, &json!(val), widget_idx)
                .map(|_| ());
            let ok = result.is_ok();
            ActionCompletion::Standard {
                result,
                committed_draft: ok,
                select_field: None,
                refresh_combat: false,
                reveal_canvas_editor: false,
                close_canvas_editor: close_on_ok,
                target_editor_location: None,
                mark_unsaved: ok,
                target_page: None,
            }
        });
    }

    fn discard_editor(&mut self) -> Result<()> {
        if !self.rt.is_available() {
            return Ok(());
        }
        self.refresh_editor()?;
        self.status = "Draft discarded".into();
        self.status_is_error = false;
        self.page_textures.clear();
        Ok(())
    }

    fn start_save_in_place(&mut self, close_after: bool) {
        let target = self.current_path.clone();
        let draft = self.pending_draft();
        let widget_idx = self.active_widget_index;
        let pdf = Arc::clone(&self.pdf);
        if !self.rt.start_action(move |rt| {
            let mut committed_draft = false;
            if let Some((field, val)) = draft {
                if let Err(err) = rt.user_edit_widget(&field, &json!(val), widget_idx) {
                    return ActionCompletion::SaveCopy {
                        target,
                        result: Err(err),
                        committed_draft: false,
                        close_after,
                        in_place: true,
                    };
                }
                committed_draft = true;
            }
            let result = (|| -> Result<()> {
                rt.ready()?;
                pdf.save_overwrite(&rt.snapshot()?, &target)
            })();
            ActionCompletion::SaveCopy {
                target,
                result,
                committed_draft,
                close_after,
                in_place: true,
            }
        }) {
            let msg = "Could not start saving. The document worker is unavailable.".to_owned();
            self.save_error = Some(msg.clone());
            self.status = msg;
            self.status_is_error = true;
        }
    }

    fn start_save_copy(&mut self, close_after: bool, allow_overwrite: bool) {
        let target = match validate_desktop_save_target(&self.save_path) {
            Ok(target) => target,
            Err(err) => {
                let message = format!("{err:#}");
                self.save_error = Some(message.clone());
                self.status = message;
                self.status_is_error = true;
                return;
            }
        };
        let draft = self.pending_draft();
        let widget_idx = self.active_widget_index;
        let pdf = Arc::clone(&self.pdf);
        if !self.rt.start_action(move |rt| {
            let mut committed_draft = false;
            if let Some((field, val)) = draft {
                if let Err(err) = rt.user_edit_widget(&field, &json!(val), widget_idx) {
                    return ActionCompletion::SaveCopy {
                        target,
                        result: Err(err),
                        committed_draft: false,
                        close_after,
                        in_place: false,
                    };
                }
                committed_draft = true;
            }
            let result = (|| -> Result<()> {
                rt.ready()?;
                let snapshot = rt.snapshot()?;
                if allow_overwrite {
                    pdf.save_overwrite(&snapshot, &target)
                } else {
                    pdf.save_new(&snapshot, &target)
                }
            })();
            ActionCompletion::SaveCopy {
                target,
                result,
                committed_draft,
                close_after,
                in_place: false,
            }
        }) {
            let msg = "Could not start saving. The document worker is unavailable.".to_owned();
            self.save_error = Some(msg.clone());
            self.status = msg;
            self.status_is_error = true;
        }
    }

    fn ensure_fresh_save_path(&mut self) {
        let trimmed = self.save_path.trim();
        if trimmed.is_empty() || std::path::Path::new(trimmed).exists() {
            self.save_path =
                next_unused_save_path(&self.save_path, &self.current_path, now_millis());
        }
    }

    fn clear_save_error(&mut self) {
        if self.save_error.take().is_some() && self.status_is_error {
            self.status = "Ready".into();
            self.status_is_error = false;
        }
    }

    /// Industry-standard Save As: open the native OS Save As dialog directly
    /// (pre-filled with the current document path) and save immediately on confirm.
    /// Falls back to the in-app path modal only if no native file picker is available.
    fn trigger_save_as(&mut self, close_after: bool) {
        if !self.rt.is_available() {
            return;
        }
        let initial = self.current_path.to_string_lossy().into_owned();
        match crate::platform::save_file_dialog(
            "Save As",
            Some(("PDF documents", &["*.pdf"])),
            Some(&initial),
        ) {
            Ok(Some(chosen)) => {
                let mut path_str = chosen.to_string_lossy().into_owned();
                if path_str.trim().is_empty() {
                    return;
                }
                let appended_pdf = !path_str.to_ascii_lowercase().ends_with(".pdf");
                if appended_pdf {
                    path_str.push_str(".pdf");
                }
                self.clear_save_error();
                self.save_path = path_str;
                let existed = std::path::Path::new(&self.save_path).exists();
                // If appending ".pdf" collided with an existing file that the OS dialog
                // did not prompt about, ask for explicit confirmation in the Save As modal.
                if appended_pdf && existed {
                    self.confirm_close = false;
                    self.save_modal_close_after = close_after;
                    self.save_modal_open = true;
                    self.save_modal_focus = true;
                    return;
                }
                self.start_save_copy(close_after, existed);
            }
            Ok(None) => {
                // User cancelled the native Save As dialog; leave state unchanged.
            }
            Err(_) => {
                self.open_save_modal(close_after);
            }
        }
    }

    fn open_save_modal(&mut self, close_after: bool) {
        self.ensure_fresh_save_path();
        self.clear_save_error();
        self.confirm_close = false;
        self.save_modal_close_after = close_after;
        self.save_modal_open = true;
        self.save_modal_focus = true;
    }

    fn open_confirm_close(&mut self) {
        // A close request can arrive while Save Copy is still in progress.
        // Keep the failed path and its error together so the user can retry.
        if self.save_error.is_none() {
            self.ensure_fresh_save_path();
        }
        self.save_modal_open = false;
        self.confirm_close = true;
        self.save_modal_focus = true;
    }

    fn ensure_page_widgets_for(&mut self, page: i32) -> Arc<[Value]> {
        let rev = self.render_revision;
        if let Some((cached_rev, widgets)) = self.page_widgets_cache.get(&page) {
            if *cached_rev == rev {
                return Arc::clone(widgets);
            }
        }
        if !self.rt.is_available() {
            return Arc::default();
        }
        let mut cache = std::mem::take(&mut self.cache);
        if let Ok((next_cache, widgets)) = self.rt.call(move |rt| {
            let widgets = cache.widgets_for_page(rt, page, rev);
            (cache, widgets)
        }) {
            self.cache = next_cache;
            self.page_widgets_cache
                .insert(page, (rev, Arc::clone(&widgets)));
            widgets
        } else {
            Arc::default()
        }
    }

    fn draw_console(&mut self, ctx: &egui::Context) {
        if self.rt.is_available() {
            if let Ok(Ok(state)) = self.rt.call(|rt| rt.eval("__host.consoleView()")) {
                self.console_view = state;
            }
        }
        let state = &self.console_view;
        if state["visible"] != true {
            return;
        }
        let text = state["messages"]
            .as_array()
            .map(|messages| {
                messages
                    .iter()
                    .map(|message| {
                        format!(
                            "[{}]\n{}",
                            message["document"].as_str().unwrap_or(""),
                            message["text"].as_str().unwrap_or("")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        let mut open = true;
        let mut clear = false;
        egui::Window::new("JavaScript Console")
            .open(&mut open)
            .default_size([820., 350.])
            .show(ctx, |ui| {
                ui.add_enabled_ui(self.rt.is_available(), |ui| {
                    clear = ui.button("Clear").clicked();
                });
                if text.is_empty() {
                    ui.label("Console is empty");
                } else {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let mut read_only = text.as_str();
                            ui.add(
                                egui::TextEdit::multiline(&mut read_only)
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(ui.available_width()),
                            );
                        });
                }
            });
        if self.rt.is_available() {
            if clear {
                match self.rt.call(|rt| rt.eval("console.clear()")) {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) | Err(error) => {
                        self.status = format!("Console clear failed: {error:#}");
                    }
                }
            }
            if !open {
                match self.rt.call(|rt| rt.eval("__host.consoleVisible(false)")) {
                    Ok(Ok(_)) => {
                        self.console_view["visible"] = json!(false);
                    }
                    Ok(Err(error)) | Err(error) => {
                        self.status = format!("Console close failed: {error:#}");
                    }
                }
            }
        }
    }

    fn console_smoke(&mut self, ctx: &egui::Context, dir: &std::path::Path) {
        if !self.rt.is_available() {
            return;
        }
        let import_failure = std::env::var_os("MPMB_UI_SMOKE_IMPORT_SOURCE").is_some();
        let step = (|| -> Result<bool> {
            match self.smoke_phase {
                0 if !self.page_textures.is_empty() => {
                    self.rt.call(move |rt| {
                        if import_failure {
                            rt.command("console.clear();DirectImport(true)")
                        } else {
                            rt.command("console.clear();console.println('Native console output\\nSecond line.');console.show()")
                        }
                    })??;
                    self.smoke_phase = 1;
                }
                1 => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                    self.smoke_phase = 2;
                }
                2 if capture(ctx, &dir.join("console-visible.png")) => {
                    let state = self.rt.call(|rt| rt.eval("__host.consoleView()"))??;
                    if state["visible"] != true {
                        bail!("Console did not become visible");
                    }
                    let messages = state["messages"]
                        .as_array()
                        .ok_or_else(|| anyhow::anyhow!("Missing console messages"))?;
                    if import_failure {
                        if !messages.iter().any(|m| {
                            m["text"]
                                .as_str()
                                .unwrap_or("")
                                .contains("An error occurred during importing:")
                        }) {
                            bail!("Original import error was not displayed");
                        }
                        let diagnostics = self.rt.call(|rt| rt.diagnostics())??;
                        let errors = diagnostics["errors"].as_array().ok_or_else(|| {
                            anyhow::anyhow!("Missing original field error evidence")
                        })?;
                        if errors.len() != 2
                            || !errors.iter().all(|e| {
                                e["field"] == "Carrying Capacity Multiplier" && e["event"] == "F"
                            })
                        {
                            bail!("Original field error profile changed");
                        }
                    } else if messages.len() != 1
                        || messages[0]["text"] != "Native console output\nSecond line."
                    {
                        bail!("Console text changed");
                    }
                    std::fs::write(
                        dir.join("console-visible.json"),
                        serde_json::to_vec_pretty(&state)?,
                    )?;
                    self.rt.call(|rt| rt.eval("console.clear()"))??;
                    self.smoke_phase = 3;
                }
                3 => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                    self.smoke_phase = 4;
                }
                4 if capture(ctx, &dir.join("console-cleared.png")) => {
                    let state = self.rt.call(|rt| rt.eval("__host.consoleView()"))??;
                    if state["visible"] != true || state["messages"] != json!([]) {
                        bail!("Clear did not preserve an empty visible console");
                    }
                    std::fs::write(
                        dir.join("console-cleared.json"),
                        serde_json::to_vec_pretty(&state)?,
                    )?;
                    self.rt
                        .call(|rt| rt.eval("__host.consoleVisible(false)"))??;
                    self.smoke_phase = 5;
                }
                5 => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                    self.smoke_phase = 6;
                }
                6 if capture(ctx, &dir.join("console-closed.png")) => {
                    let state = self.rt.call(|rt| rt.eval("__host.consoleView()"))??;
                    if state["visible"] != false {
                        bail!("Console did not close");
                    }
                    std::fs::write(
                        dir.join("console-closed.json"),
                        serde_json::to_vec_pretty(&state)?,
                    )?;
                    return Ok(true);
                }
                _ => {}
            }
            Ok(false)
        })();
        if matches!(step, Ok(false)) {
            return;
        }
        let diagnostics = self
            .rt
            .call(|rt| rt.diagnostics().unwrap_or(Value::Null))
            .unwrap_or(Value::Null);
        let report = json!({"passed":step.is_ok(),"status":self.status,"scope":"Actual native console window show/output/clear/close. Scripted original import dialogs only; this is not clean-import or pointer-control qualification.","expected_original_import_failure":import_failure,"mpmb_workflow_passed":if import_failure {Some(false)} else {None},"error":step.err().map(|e|format!("{e:#}")),"diagnostics":diagnostics});
        let _ = std::fs::write(
            dir.join("desktop-result.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        );
        self.smoke_phase = 7;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn result(&mut self, r: Result<()>) {
        self.result_with_selection(r, None);
    }

    fn result_with_selection(&mut self, mut r: Result<()>, selection: Option<&str>) {
        self.cached_runtime_highlight = None;
        self.cached_menu_items = None;
        let mut rev_changed = false;
        if r.is_ok() {
            let prev_rev = self.render_revision;
            let (next_rev, next_js_dirty) =
                self.rt.call(query_runtime_state).unwrap_or((None, None));
            sync_runtime_dirty(
                &mut self.render_revision,
                &mut self.last_js_dirty,
                next_rev,
                next_js_dirty,
                &mut self.unsaved,
            );
            rev_changed = self.render_revision != prev_rev;
            if rev_changed {
                self.cache.invalidate_all();
                self.cached_metadata_rev = None;
            }
            if let Some(name) = selection {
                r = load_editor(&self.rt, name).map(|editor| self.editor = editor);
            } else if !self.editor.dirty {
                let _ = self.refresh_editor();
            }
        }
        self.status_is_error = r.is_err();
        self.status = match r {
            Ok(_) => "Completed".into(),
            Err(e) => format!("{e:#}"),
        };
        if rev_changed {
            self.page_textures.clear();
        }
    }

    fn go_to_page(&mut self, target: i32, page_count: i32) {
        if !self.rt.is_available() {
            return;
        }
        let next = target.clamp(0, (page_count - 1).max(0));
        if self.editor.dirty {
            let draft = self.pending_draft();
            self.rt.start_action(move |rt| {
                let mut committed_draft = false;
                if let Some((field, val)) = draft {
                    if let Err(err) = rt.user_edit(&field, &json!(val)) {
                        return ActionCompletion::Standard {
                            result: Err(err),
                            committed_draft: false,
                            select_field: None,
                            refresh_combat: false,
                            reveal_canvas_editor: false,
                            close_canvas_editor: false,
                            target_editor_location: None,
                            mark_unsaved: false,
                            target_page: None,
                        };
                    }
                    committed_draft = true;
                }
                let _ = rt.eval(&format!("pageNum={next}"));
                ActionCompletion::Standard {
                    result: Ok(()),
                    committed_draft,
                    select_field: None,
                    refresh_combat: false,
                    reveal_canvas_editor: false,
                    close_canvas_editor: false,
                    target_editor_location: None,
                    mark_unsaved: committed_draft,
                    target_page: Some(next),
                }
            });
            return;
        }
        if next != self.page {
            self.page = next;
            self.last_js_page = next;
            self.scroll_to_page = Some(next);
            self.page_jump_buf = (next + 1).to_string();
            let _ = self.rt.call(move |rt| rt.eval(&format!("pageNum={next}")));
        }
    }

    fn poll_dialog_events(&mut self) {
        while let Ok(event) = self.dialog_rx.try_recv() {
            apply_dialog_event(
                event,
                &mut self.dialog_stack,
                &mut self.next_dialog_id,
                self.theme_mode,
            );
        }
    }

    fn cancel_active_dialogs(&mut self) {
        for slot in self.dialog_stack.iter_mut().rev() {
            if let Some(tx) = slot.reply_tx.take() {
                let _ = tx.send(Ok(
                    json!({"result":"cancel","values":slot.dialog.values.clone()}),
                ));
            }
        }
    }

    fn finish_pending_action(&mut self, ctx: &egui::Context) {
        let Some(done) = self.rt.try_finish_action() else {
            return;
        };
        // Completion follows every event for this action, including a final
        // PopAlert that may have arrived after poll_dialog_events().
        self.dialog_rx.try_iter().for_each(drop);
        self.dialog_stack.clear();
        match done {
            ActionCompletion::Standard {
                result,
                committed_draft,
                select_field,
                refresh_combat,
                reveal_canvas_editor,
                close_canvas_editor,
                target_editor_location,
                mark_unsaved,
                target_page,
            } => {
                if committed_draft {
                    self.editor.dirty = false;
                }
                if mark_unsaved {
                    self.unsaved = true;
                }
                self.result_with_selection(result, select_field.as_deref());
                if self.status_is_error {
                    self.pending_save_in_place = false;
                    self.pending_save_as = None;
                    self.pending_step_field = None;
                }
                if !self.status_is_error && select_field.is_some() && !reveal_canvas_editor {
                    self.reveal_editor = true;
                }
                if let Some(next_page) = target_page {
                    self.page = next_page;
                    self.last_js_page = next_page;
                    self.scroll_to_page = Some(next_page);
                    self.page_jump_buf = (next_page + 1).to_string();
                }
                if refresh_combat {
                    self.combat_snapshot_rev = None;
                }
                if !self.status_is_error && close_canvas_editor {
                    self.active_field_editor_open = false;
                    self.active_widget_index = None;
                    self.active_editor_page = None;
                } else if !self.status_is_error
                    && reveal_canvas_editor
                    && self.editor.can_edit()
                    && matches!(self.editor.kind.as_str(), "text" | "combobox" | "listbox")
                {
                    if let Some((widget_idx, editor_page)) = target_editor_location {
                        self.active_widget_index = widget_idx;
                        self.active_editor_page = editor_page;
                    }
                    self.active_field_editor_open = true;
                    self.reveal_editor = true;
                } else if reveal_canvas_editor && !self.editor.dirty {
                    self.active_field_editor_open = false;
                    self.active_widget_index = None;
                    self.active_editor_page = None;
                }
            }
            ActionCompletion::WorkerStopped => {
                self.pending_save_in_place = false;
                self.pending_save_as = None;
                self.pending_step_field = None;
                self.save_modal_open = false;
                self.save_error = None;
                self.status = "Document worker stopped. Reopen the sheet to continue.".into();
                self.status_is_error = true;
                self.unsaved = true;
            }
            ActionCompletion::Timer { result } => {
                self.cached_runtime_highlight = None;
                self.cached_menu_items = None;
                if let Err(e) = result {
                    self.status = format!("Timer failed: {e:#}");
                    self.status_is_error = true;
                }
            }
            ActionCompletion::SaveCopy {
                target,
                result,
                committed_draft,
                close_after,
                in_place,
            } => {
                if committed_draft {
                    self.editor.dirty = false;
                    self.unsaved = true;
                }
                match result {
                    Ok(()) => {
                        self.result(Ok(()));
                        self.unsaved = false;
                        let _ = self.rt.call(|rt| rt.eval("dirty = false"));
                        self.last_js_dirty = false;
                        self.save_error = None;
                        let saved_display = target.to_string_lossy().into_owned();
                        record_recent_file(&target);
                        self.recent_files = load_recent_files();
                        if in_place {
                            let file_name = target
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or(&saved_display);
                            self.status = format!("Saved {file_name}");
                        } else {
                            self.current_path = target.clone();
                            let rt_target = target.clone();
                            let _ = self.rt.call(move |rt| rt.set_document_path(&rt_target));
                            let file_name = target
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or(&saved_display)
                                .to_owned();
                            self.doc_title = file_name.clone();
                            ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
                                "{file_name} — MPMB Reader"
                            )));
                            self.save_path = next_unused_save_path(
                                &saved_display,
                                &self.current_path,
                                now_millis(),
                            );
                            self.status = format!("Saved {file_name}");
                        }
                        self.status_is_error = false;
                        self.save_modal_open = false;
                        self.save_modal_close_after = false;
                        if let Some(next_pdf) = self.pending_open_path.take() {
                            self.confirm_close = false;
                            self.switch_to_pdf(ctx, next_pdf);
                        } else if close_after {
                            self.confirm_close = false;
                            self.allow_close = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                    Err(err) => {
                        let message = format!("{err:#}");
                        self.save_error = Some(message.clone());
                        self.result(Err(err));
                        self.status = message;
                        self.status_is_error = true;
                    }
                }
            }
            ActionCompletion::Smoke {
                result,
                diagnostics,
                print_smoke,
            } => {
                let passed = result.is_ok()
                    && (!print_smoke
                        || diagnostics["printJobs"] == json!([{"status":"cancelled"}]));
                self.result(result);
                if let Some(dir) = &self.smoke {
                    let _ = std::fs::write(
                        dir.join("desktop-result.json"),
                        json!({"passed":passed,"status":self.status,"diagnostics":diagnostics})
                            .to_string(),
                    );
                }
                self.smoke_phase = 3;
                if std::env::var_os("MPMB_UI_SMOKE_BOOKMARK").is_none() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn draw_active_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(slot) = self.dialog_stack.last_mut() else {
            return;
        };
        let screen = ctx.content_rect().size();
        let default_size = default_modal_size(screen, slot.is_alert);
        let max_size = egui::vec2((screen.x - 24.0).max(360.0), (screen.y - 24.0).max(240.0));
        let title = readable_display_text(
            slot.dialog.description["name"]
                .as_str()
                .unwrap_or("MPMB dialog"),
        )
        .into_owned();
        let interactive = slot.reply_tx.is_some();
        let mut reply: Option<Value> = None;

        if interactive && !egui::Popup::is_any_open(ctx) && !slot.dialog.has_active_menu_search() {
            let allow_escape = match slot.dialog.alert_type {
                None => true,
                Some(1 | 3) => true,
                Some(_) => false,
            };
            if allow_escape
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                reply = Some(json!({"result":"cancel"}));
            }
        }

        if interactive {
            if let Ok(dir) = std::env::var("MPMB_UI_SMOKE_DIR") {
                if !slot.dialog.capture_requested {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                    slot.dialog.capture_requested = true;
                }
                let name = if slot.dialog.description["name"]
                    .as_str()
                    .unwrap_or("")
                    .contains("CLASS SELECTION")
                {
                    "class-dialog.png"
                } else {
                    "dialog.png"
                };
                if capture(ctx, &PathBuf::from(dir).join(name)) {
                    reply = Some(json!({"result":"cancel"}));
                }
            }
        }

        let frame = egui::Frame::window(&ctx.style())
            .fill(p.panel_bg)
            .stroke(egui::Stroke::new(1.0_f32, p.dialog_stroke))
            .inner_margin(egui::Margin::ZERO);
        let allow_close_button = slot.dialog.alert_type != Some(2);
        egui::Modal::new(egui::Id::new(("mpmb-dialog-modal", slot.id)))
            .frame(frame)
            .show(ctx, |ui| {
                egui::Resize::default()
                    .id_salt(("mpmb-dialog-resize", slot.id))
                    .default_size(default_size)
                    .min_size([360.0, 220.0])
                    .max_size(max_size)
                    .show(ui, |ui| {
                        let header_frame = egui::Frame::new()
                            .fill(p.toolbar_bg)
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .stroke(egui::Stroke::new(1.0_f32, p.card_stroke));
                        egui::TopBottomPanel::top(egui::Id::new(("dialog-title", slot.id)))
                            .frame(header_frame)
                            .show_inside(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&title).strong().size(14.5),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&title);
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if allow_close_button
                                                && ui
                                                    .add_enabled(
                                                        interactive,
                                                        egui::Button::new(
                                                            egui::RichText::new("×").size(16.0),
                                                        ),
                                                    )
                                                    .on_hover_text("Close dialog")
                                                    .clicked()
                                            {
                                                reply = Some(json!({"result":"cancel"}));
                                            }
                                            if !interactive {
                                                ui.label(
                                                    egui::RichText::new("Updating…")
                                                        .small()
                                                        .color(p.text_muted),
                                                );
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_enabled_ui(interactive, |ui| {
                            if let Some(r) =
                                slot.dialog.render_dialog_body_and_footer(ui, p, slot.id)
                            {
                                reply.get_or_insert(r);
                            }
                        });
                    });
            });

        if let Some(mut r) = reply {
            r["values"] = json!(slot.dialog.values);
            if let Some(tx) = slot.reply_tx.take() {
                let _ = tx.send(Ok(r));
            }
        }
    }

    fn browse_and_open_pdf(&mut self, ctx: &egui::Context) {
        if !self.rt.is_available() {
            return;
        }
        match crate::platform::open_file_dialog(
            "Open MPMB Character Sheet",
            "PDF documents",
            &["*.pdf"],
            self.current_path.parent(),
            false,
        ) {
            Ok(Some(path)) => self.request_open_pdf(ctx, path),
            Ok(None) => {}
            Err(e) => {
                self.status = format!("File picker unavailable: {e:#}");
                self.status_is_error = true;
            }
        }
    }

    fn request_open_pdf(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.unsaved || self.editor.dirty || self.save_error.is_some() {
            self.pending_open_path = Some(path);
            self.open_confirm_close();
        } else {
            self.switch_to_pdf(ctx, path);
        }
    }

    fn switch_to_pdf(&mut self, ctx: &egui::Context, path: PathBuf) {
        if !path.is_file() {
            self.status = format!("File not found: {}", path.display());
            self.status_is_error = true;
            return;
        }
        let pdf = match Pdf::open(&path) {
            Ok(p) => Arc::new(p),
            Err(err) => {
                self.status = format!("Could not open {}: {err:#}", path.display());
                self.status_is_error = true;
                return;
            }
        };
        let (dialog_tx, dialog_rx) = mpsc::channel();
        let bridge = Arc::new(DesktopBridge::new(dialog_tx));
        let rt = match DesktopRuntime::spawn(
            Arc::clone(&pdf),
            Vec::new(),
            Vec::new(),
            Arc::clone(&bridge),
        ) {
            Ok(rt) => rt,
            Err(err) => {
                self.status = format!("Failed to start runtime for {}: {err:#}", path.display());
                self.status_is_error = true;
                return;
            }
        };
        bridge.attach_context(ctx);
        let editor = load_editor(&rt, "PC Name").unwrap_or_else(|_| SidebarEditor::new("PC Name"));
        let (initial_rev, initial_js_dirty) = rt
            .call(|rt| {
                let (rev, dirty) = query_runtime_state(rt);
                (rev.unwrap_or(0), dirty.unwrap_or(false))
            })
            .unwrap_or((0, false));
        let pdf_for_meta = Arc::clone(&pdf);
        let cache = rt
            .call(move |rt| {
                let mut cache = ProjectionCache::default();
                cache.ensure_metadata(rt, &pdf_for_meta, initial_rev);
                cache
            })
            .unwrap_or_default();
        let doc_title = pdf
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Character Sheet".into());
        let save_path = default_save_path(&pdf.path, now_millis());

        self.bridge.mark_closed();
        self.cancel_active_dialogs();
        self.current_path = pdf.path.clone();
        self.pdf = pdf;
        self.rt = rt;
        self.bridge = bridge;
        self.dialog_rx = dialog_rx;
        self.dialog_stack.clear();
        self.doc_title = doc_title;
        self.menu_images.clear();
        self.cached_menu_items = None;
        self.render_revision = initial_rev;
        self.last_js_dirty = initial_js_dirty;
        self.cache = cache;
        self.cached_metadata_rev = Some(initial_rev);
        self.console_view = Value::Null;
        self.page = 0;
        self.last_js_page = 0;
        self.scroll_to_page = Some(0);
        self.pending_scroll_delta = egui::Vec2::ZERO;
        self.page_jump_buf = "1".into();
        self.page_textures.clear();
        self.page_aspects.clear();
        self.page_widgets_cache.clear();
        self.editor = editor;
        self.active_field_editor_open = false;
        self.active_widget_index = None;
        self.active_editor_page = None;
        self.active_editor_focus_ids = None;
        self.reveal_editor = false;
        self.save_modal_open = false;
        self.save_modal_close_after = false;
        self.pending_save_in_place = false;
        self.pending_save_as = None;
        self.pending_step_field = None;
        self.save_error = None;
        self.save_path = save_path;
        self.unsaved = false;
        self.confirm_close = false;
        self.pending_open_path = None;
        self.combat_open = false;
        self.combat_state = CombatDashboardState::default();
        self.combat_snapshot = CombatSheetSnapshot::default();
        self.combat_snapshot_rev = None;
        self.bookmarks_pane_applied = false;
        self.cached_runtime_highlight = None;
        self.status = format!("Opened {}", self.doc_title);
        self.status_is_error = false;
        record_recent_file(&self.pdf.path);
        self.recent_files = load_recent_files();
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
            "{} — MPMB Reader",
            self.doc_title
        )));
    }

    fn ensure_runtime_highlight(&mut self) -> Option<egui::Color32> {
        let rev = self.render_revision;
        if let Some((cached_rev, color)) = self.cached_runtime_highlight {
            if cached_rev == rev {
                return color;
            }
        }
        if !self.rt.is_available() {
            return self.cached_runtime_highlight.and_then(|(_, c)| c);
        }
        let color = self
            .rt
            .call(|rt| rt.eval("__host.highlightState()"))
            .ok()
            .and_then(|r| r.ok())
            .and_then(|v| parse_runtime_highlight_color(&v));
        self.cached_runtime_highlight = Some((rev, color));
        color
    }

    fn ensure_menu_items(&mut self) -> Vec<Value> {
        let rev = self.render_revision;
        if let Some((cached_rev, items)) = &self.cached_menu_items {
            if *cached_rev == rev {
                return items.clone();
            }
        }
        if !self.rt.is_available() {
            return self
                .cached_menu_items
                .as_ref()
                .map(|(_, items)| items.clone())
                .unwrap_or_default();
        }
        if let Ok(Ok(Value::Array(items))) = self.rt.call(|rt| rt.eval("__host.menuItems()")) {
            self.cached_menu_items = Some((rev, items.clone()));
            items
        } else {
            Vec::new()
        }
    }

    fn mark_zoom_changed(&mut self, ctx: &egui::Context) {
        self.zoom_changed_at = Some(Instant::now());
        ctx.request_repaint_after(Duration::from_millis(120));
    }

    fn apply_zoom_immediately(&mut self, ctx: &egui::Context) {
        self.zoom_changed_at = None;
        ctx.request_repaint();
    }

    fn update_layout(&mut self, f: impl FnOnce(&mut LayoutPrefs)) {
        f(&mut self.layout);
        save_layout_prefs(&self.layout);
    }

    fn editable_fields_on_page(&mut self, page: i32) -> Vec<String> {
        let widgets = self.ensure_page_widgets_for(page);
        editable_field_names_from_widgets(&widgets)
    }

    /// Cycle keyboard focus across editable PDF form fields in PDF tab order
    /// (Adobe Acrobat & KDE Okular Tab / Shift+Tab convention), committing any
    /// uncommitted draft before switching fields.
    fn step_editable_field(&mut self, forward: bool, page_count: i32) {
        if !self.rt.is_available() {
            return;
        }
        let mut target_page = self.page.clamp(0, (page_count - 1).max(0));
        let fields = self.editable_fields_on_page(target_page);
        let mut target_name = if self.active_field_editor_open {
            next_editable_field_name(&fields, Some(self.editor.name.as_str()), forward)
        } else {
            next_editable_field_name(&fields, None, forward)
        };

        // Cross page boundaries when stepping past the last/first field on this page.
        if target_name.is_none() && page_count > 1 {
            let mut p = target_page;
            for _ in 0..page_count {
                p = if forward {
                    (p + 1) % page_count
                } else {
                    (p + page_count - 1) % page_count
                };
                let next_fields = self.editable_fields_on_page(p);
                if let Some(name) = if forward {
                    next_fields.first()
                } else {
                    next_fields.last()
                } {
                    target_page = p;
                    target_name = Some(name.clone());
                    break;
                }
            }
        }
        if target_name.is_none() {
            target_name = if forward {
                fields.first().cloned()
            } else {
                fields.last().cloned()
            };
        }
        let Some(field_name) = target_name else {
            return;
        };

        let changed_page = target_page != self.page;
        let target_widget_idx = self
            .ensure_page_widgets_for(target_page)
            .iter()
            .find(|w| w["name"].as_str() == Some(field_name.as_str()))
            .and_then(|w| w["index"].as_u64())
            .map(|i| i as usize);
        let draft = self.pending_draft();
        self.rt.start_action(move |rt| {
            let mut committed_draft = false;
            if let Some((field, val)) = draft {
                if let Err(err) = rt.user_edit(&field, &json!(val)) {
                    return ActionCompletion::Standard {
                        result: Err(err),
                        committed_draft: false,
                        select_field: None,
                        refresh_combat: false,
                        reveal_canvas_editor: false,
                        close_canvas_editor: false,
                        target_editor_location: None,
                        mark_unsaved: false,
                        target_page: None,
                    };
                }
                committed_draft = true;
            }
            if changed_page {
                let _ = rt.eval(&format!("pageNum={target_page}"));
            }
            let focus_res = if let (Ok(name_json), Some(idx)) =
                (serde_json::to_string(&field_name), target_widget_idx)
            {
                rt.eval(&format!("__host.focusField({name_json},{idx})"))
                    .map(|_| ())
            } else {
                Ok(())
            };
            ActionCompletion::Standard {
                result: focus_res,
                committed_draft,
                select_field: Some(field_name),
                refresh_combat: false,
                reveal_canvas_editor: true,
                close_canvas_editor: false,
                target_editor_location: Some((target_widget_idx, Some(target_page))),
                mark_unsaved: committed_draft,
                target_page: if changed_page {
                    Some(target_page)
                } else {
                    None
                },
            }
        });
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context, page_count: i32) {
        let typing = ctx.wants_keyboard_input();

        // Browser convention: tapping Alt alone toggles the File/View/Sheets menu bar.
        // Window focus transitions (e.g. KWin Alt+Tab) cancel the tap so switching away
        // never leaves the menu open.
        let (alt_down, other_key_down, lost_or_changed_focus) = ctx.input(|i| {
            let focus_changed = !i.focused
                || i.events
                    .iter()
                    .any(|ev| matches!(ev, egui::Event::WindowFocused(_)));
            let other = i.events.iter().any(|ev| {
                matches!(
                    ev,
                    egui::Event::Key { pressed: true, .. } | egui::Event::Text(_)
                )
            }) || i.modifiers.ctrl
                || i.modifiers.command
                || i.modifiers.shift;
            (i.modifiers.alt, other, focus_changed)
        });
        if lost_or_changed_focus {
            self.alt_other_key = true;
            self.alt_was_down = false;
        } else if alt_down {
            if !self.alt_was_down {
                self.alt_other_key = false;
            }
            if other_key_down {
                self.alt_other_key = true;
            }
            self.alt_was_down = true;
        } else {
            if self.alt_was_down && !self.alt_other_key && !typing {
                if self.menu_nav.open {
                    self.menu_nav.close();
                } else {
                    self.menu_nav.open_root();
                }
            }
            self.alt_was_down = false;
        }

        if !typing {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::F)) {
                self.menu_nav.open_category(TopMenu::File);
            } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::V)) {
                self.menu_nav.open_category(TopMenu::View);
            } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::S)) {
                self.menu_nav.open_category(TopMenu::Sheets);
            }
        }

        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O)) {
            self.browse_and_open_pdf(ctx);
        }
        if ctx.input_mut(|i| {
            i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::S,
            )
        }) {
            self.pending_save_as = Some(false);
        } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
            self.pending_save_in_place = true;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::B)) {
            self.sidebar_open = !self.sidebar_open;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::D)) {
            self.combat_open = !self.combat_open;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Equals))
            || ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Plus))
        {
            self.zoom.zoom_in();
            self.apply_zoom_immediately(ctx);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Minus)) {
            self.zoom.zoom_out();
            self.apply_zoom_immediately(ctx);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Num0)) {
            self.zoom.set_fit_width();
            self.apply_zoom_immediately(ctx);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Num1)) {
            self.zoom.set_100();
            self.apply_zoom_immediately(ctx);
        }
        // Form-field Tab / Shift+Tab switching (Adobe Acrobat & KDE Okular convention)
        if !self.combat_open && !self.menu_nav.open {
            // egui clears keyboard focus at the start of an Escape frame, so consult
            // the previous frame's focused widget ID to avoid stealing Escape from a
            // focused toolbar control while a canvas draft is open.
            let current_focus = ctx.memory(|m| m.focused());
            let effective_focus = current_focus.or(self.prev_frame_focused);
            let editor_owns_focus = self.reveal_editor
                || self
                    .active_editor_focus_ids
                    .is_some_and(|(a, b)| effective_focus == Some(a) || effective_focus == Some(b))
                || (current_focus.is_none() && self.prev_frame_focused.is_none());
            if self.active_field_editor_open && editor_owns_focus {
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab)) {
                    self.pending_step_field = Some((false, page_count));
                } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab)) {
                    self.pending_step_field = Some((true, page_count));
                } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                {
                    if self.editor.dirty {
                        if let Err(error) = self.discard_editor() {
                            self.result(Err(error));
                        }
                    }
                    self.active_field_editor_open = false;
                    self.active_widget_index = None;
                    self.active_editor_page = None;
                    self.active_editor_focus_ids = None;
                }
            } else if !self.active_field_editor_open
                && !typing
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F2))
            {
                self.active_widget_index = None;
                self.pending_step_field = Some((true, page_count));
            }
        }

        if !typing && !self.combat_open && !self.menu_nav.open {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::PageDown)) {
                self.go_to_page(self.page + 1, page_count);
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::PageUp)) {
                self.go_to_page(self.page - 1, page_count);
            }
            // Only claim Home/End/arrow keys for canvas scrolling when no widget
            // (such as the zoom slider or a toolbar button) holds keyboard focus.
            if ctx.memory(|m| m.focused()).is_none() {
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Home)) {
                    self.go_to_page(0, page_count);
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::End)) {
                    self.go_to_page(page_count - 1, page_count);
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                    self.pending_scroll_delta.y += 48.0;
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                    self.pending_scroll_delta.y -= 48.0;
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)) {
                    self.pending_scroll_delta.x += 48.0;
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)) {
                    self.pending_scroll_delta.x -= 48.0;
                }
            }
        }
    }

    fn draw_menu_bar(&mut self, ctx: &egui::Context, p: &Palette) {
        if !self.menu_nav.open {
            return;
        }
        let busy = !self.rt.is_available();

        #[derive(Clone)]
        enum MenuAction {
            BrowseOpen,
            OpenRecentSubmenu,
            OpenRecentFile(PathBuf),
            ClearRecent,
            Save,
            SaveCopy,
            CloseWindow,
            ToggleSidebar,
            ToggleToolsBar,
            ToggleCombat,
            LayoutSubmenu,
            SetSidebar(SidebarPosition),
            SetToolsBar(ToolsBarPosition),
            SetToolbar(ToolbarPosition),
            ResetLayout,
            ZoomIn,
            ZoomOut,
            Zoom100,
            ZoomFit,
            ToggleTheme,
            SheetCommand(&'static str),
            ImportScript,
            Recalculate,
            ShowConsole,
            Disabled,
        }

        struct MenuEntry {
            label: String,
            shortcut: &'static str,
            checked: Option<bool>,
            has_submenu: bool,
            separator_before: bool,
            hover_path: Option<String>,
            action: MenuAction,
        }

        let theme_label = match self.theme_mode {
            ThemeMode::Dark => "Switch to Light Mode",
            ThemeMode::Light => "Switch to Dark Mode",
        };
        let tools_visible = self.layout.tools_bar_position != ToolsBarPosition::Hidden;

        let entries_for = |menu: TopMenu| -> Vec<MenuEntry> {
            match menu {
                TopMenu::File => vec![
                    MenuEntry {
                        label: "Open PDF…".into(),
                        shortcut: "Ctrl+O",
                        checked: None,
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::BrowseOpen,
                    },
                    MenuEntry {
                        label: "Open Recent".into(),
                        shortcut: "",
                        checked: None,
                        has_submenu: true,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::OpenRecentSubmenu,
                    },
                    MenuEntry {
                        label: "Save".into(),
                        shortcut: "Ctrl+S",
                        checked: None,
                        has_submenu: false,
                        separator_before: true,
                        hover_path: None,
                        action: MenuAction::Save,
                    },
                    MenuEntry {
                        label: "Save As…".into(),
                        shortcut: "Ctrl+Shift+S",
                        checked: None,
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::SaveCopy,
                    },
                    MenuEntry {
                        label: "Close".into(),
                        shortcut: "Ctrl+Q",
                        checked: None,
                        has_submenu: false,
                        separator_before: true,
                        hover_path: None,
                        action: MenuAction::CloseWindow,
                    },
                ],
                TopMenu::View => vec![
                    MenuEntry {
                        label: "Sidebar".into(),
                        shortcut: "Ctrl+B",
                        checked: Some(self.sidebar_open),
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::ToggleSidebar,
                    },
                    MenuEntry {
                        label: "MPMB Tools Bar".into(),
                        shortcut: "",
                        checked: Some(tools_visible),
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::ToggleToolsBar,
                    },
                    MenuEntry {
                        label: "Combat Dashboard".into(),
                        shortcut: "Ctrl+D",
                        checked: Some(self.combat_open),
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::ToggleCombat,
                    },
                    MenuEntry {
                        label: "Customize Layout".into(),
                        shortcut: "",
                        checked: None,
                        has_submenu: true,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::LayoutSubmenu,
                    },
                    MenuEntry {
                        label: "Zoom In".into(),
                        shortcut: "Ctrl+=",
                        checked: None,
                        has_submenu: false,
                        separator_before: true,
                        hover_path: None,
                        action: MenuAction::ZoomIn,
                    },
                    MenuEntry {
                        label: "Zoom Out".into(),
                        shortcut: "Ctrl+-",
                        checked: None,
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::ZoomOut,
                    },
                    MenuEntry {
                        label: "Zoom 100%".into(),
                        shortcut: "Ctrl+1",
                        checked: None,
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::Zoom100,
                    },
                    MenuEntry {
                        label: "Fit Page".into(),
                        shortcut: "Ctrl+0",
                        checked: None,
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::ZoomFit,
                    },
                    MenuEntry {
                        label: theme_label.into(),
                        shortcut: "",
                        checked: None,
                        has_submenu: false,
                        separator_before: true,
                        hover_path: None,
                        action: MenuAction::ToggleTheme,
                    },
                ],
                TopMenu::Sheets => vec![
                    MenuEntry {
                        label: "Add Companion Page".into(),
                        shortcut: "",
                        checked: None,
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::SheetCommand("DoTemplate('AScomp','Add',null,true)"),
                    },
                    MenuEntry {
                        label: "Add Wild-Shape Page".into(),
                        shortcut: "",
                        checked: None,
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::SheetCommand("DoTemplate('WSfront','Add',null,true)"),
                    },
                    MenuEntry {
                        label: "Generate Spell Sheet…".into(),
                        shortcut: "",
                        checked: None,
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::SheetCommand("GenerateSpellSheet()"),
                    },
                    MenuEntry {
                        label: "Import User Script…".into(),
                        shortcut: "",
                        checked: None,
                        has_submenu: false,
                        separator_before: true,
                        hover_path: None,
                        action: MenuAction::ImportScript,
                    },
                    MenuEntry {
                        label: "Recalculate Sheet".into(),
                        shortcut: "",
                        checked: None,
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::Recalculate,
                    },
                    MenuEntry {
                        label: "JavaScript Console".into(),
                        shortcut: "",
                        checked: None,
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::ShowConsole,
                    },
                ],
            }
        };

        let submenu_for = |action: &MenuAction| -> Vec<MenuEntry> {
            match action {
                MenuAction::OpenRecentSubmenu => {
                    if self.recent_files.is_empty() {
                        vec![MenuEntry {
                            label: "No recent sheets".into(),
                            shortcut: "",
                            checked: None,
                            has_submenu: false,
                            separator_before: false,
                            hover_path: None,
                            action: MenuAction::Disabled,
                        }]
                    } else {
                        let mut out: Vec<MenuEntry> = self
                            .recent_files
                            .iter()
                            .map(|recent| {
                                let label = recent
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| recent.to_string_lossy().into_owned());
                                MenuEntry {
                                    label,
                                    shortcut: "",
                                    checked: None,
                                    has_submenu: false,
                                    separator_before: false,
                                    hover_path: Some(recent.to_string_lossy().into_owned()),
                                    action: MenuAction::OpenRecentFile(recent.clone()),
                                }
                            })
                            .collect();
                        out.push(MenuEntry {
                            label: "Clear Recent".into(),
                            shortcut: "",
                            checked: None,
                            has_submenu: false,
                            separator_before: true,
                            hover_path: None,
                            action: MenuAction::ClearRecent,
                        });
                        out
                    }
                }
                MenuAction::LayoutSubmenu => vec![
                    MenuEntry {
                        label: "Sidebar: Left".into(),
                        shortcut: "",
                        checked: Some(self.layout.sidebar_position == SidebarPosition::Left),
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::SetSidebar(SidebarPosition::Left),
                    },
                    MenuEntry {
                        label: "Sidebar: Right".into(),
                        shortcut: "",
                        checked: Some(self.layout.sidebar_position == SidebarPosition::Right),
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::SetSidebar(SidebarPosition::Right),
                    },
                    MenuEntry {
                        label: "Sidebar: Top".into(),
                        shortcut: "",
                        checked: Some(self.layout.sidebar_position == SidebarPosition::Top),
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::SetSidebar(SidebarPosition::Top),
                    },
                    MenuEntry {
                        label: "Sidebar: Bottom".into(),
                        shortcut: "",
                        checked: Some(self.layout.sidebar_position == SidebarPosition::Bottom),
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::SetSidebar(SidebarPosition::Bottom),
                    },
                    MenuEntry {
                        label: "MPMB Tools: Top".into(),
                        shortcut: "",
                        checked: Some(self.layout.tools_bar_position == ToolsBarPosition::Top),
                        has_submenu: false,
                        separator_before: true,
                        hover_path: None,
                        action: MenuAction::SetToolsBar(ToolsBarPosition::Top),
                    },
                    MenuEntry {
                        label: "MPMB Tools: Bottom".into(),
                        shortcut: "",
                        checked: Some(self.layout.tools_bar_position == ToolsBarPosition::Bottom),
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::SetToolsBar(ToolsBarPosition::Bottom),
                    },
                    MenuEntry {
                        label: "MPMB Tools: Popout".into(),
                        shortcut: "",
                        checked: Some(self.layout.tools_bar_position == ToolsBarPosition::Popout),
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::SetToolsBar(ToolsBarPosition::Popout),
                    },
                    MenuEntry {
                        label: "MPMB Tools: Hidden".into(),
                        shortcut: "",
                        checked: Some(self.layout.tools_bar_position == ToolsBarPosition::Hidden),
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::SetToolsBar(ToolsBarPosition::Hidden),
                    },
                    MenuEntry {
                        label: "Toolbar: Top".into(),
                        shortcut: "",
                        checked: Some(self.layout.toolbar_position == ToolbarPosition::Top),
                        has_submenu: false,
                        separator_before: true,
                        hover_path: None,
                        action: MenuAction::SetToolbar(ToolbarPosition::Top),
                    },
                    MenuEntry {
                        label: "Toolbar: Bottom".into(),
                        shortcut: "",
                        checked: Some(self.layout.toolbar_position == ToolbarPosition::Bottom),
                        has_submenu: false,
                        separator_before: false,
                        hover_path: None,
                        action: MenuAction::SetToolbar(ToolbarPosition::Bottom),
                    },
                    MenuEntry {
                        label: "Reset Layout to Defaults".into(),
                        shortcut: "",
                        checked: None,
                        has_submenu: false,
                        separator_before: true,
                        hover_path: None,
                        action: MenuAction::ResetLayout,
                    },
                ],
                _ => Vec::new(),
            }
        };

        let root_entries = [
            MenuEntry {
                label: "File".into(),
                shortcut: "",
                checked: None,
                has_submenu: true,
                separator_before: false,
                hover_path: None,
                action: MenuAction::Disabled,
            },
            MenuEntry {
                label: "View".into(),
                shortcut: "",
                checked: None,
                has_submenu: true,
                separator_before: false,
                hover_path: None,
                action: MenuAction::Disabled,
            },
            MenuEntry {
                label: "Sheets".into(),
                shortcut: "",
                checked: None,
                has_submenu: true,
                separator_before: false,
                hover_path: None,
                action: MenuAction::Disabled,
            },
            MenuEntry {
                label: "Exit".into(),
                shortcut: "Ctrl+Q",
                checked: None,
                has_submenu: false,
                separator_before: true,
                hover_path: None,
                action: MenuAction::CloseWindow,
            },
        ];

        let mut hide_menu = false;
        let mut chosen_action: Option<MenuAction> = None;

        // Clamp indices & handle keyboard navigation across all 3 Vivaldi menu levels
        if self.menu_nav.root_index >= root_entries.len() {
            self.menu_nav.root_index = 0;
        }
        let active_cat = self.menu_nav.active_category();
        let cat_items = active_cat.map(entries_for).unwrap_or_default();
        if self.menu_nav.depth >= 1 && cat_items.is_empty() {
            self.menu_nav.depth = 0;
        }
        if !cat_items.is_empty() && self.menu_nav.item_index >= cat_items.len() {
            self.menu_nav.item_index = 0;
        }
        let sub_items = cat_items
            .get(self.menu_nav.item_index)
            .map(|e| submenu_for(&e.action))
            .unwrap_or_default();
        let sub_navigable = sub_items
            .iter()
            .any(|e| !matches!(e.action, MenuAction::Disabled));
        let sub_count = if sub_navigable { sub_items.len() } else { 0 };
        if self.menu_nav.depth >= 2 && sub_count == 0 {
            self.menu_nav.depth = 1;
        }
        if sub_count > 0 && self.menu_nav.sub_index >= sub_count {
            self.menu_nav.sub_index = 0;
        }

        if !busy {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                self.menu_nav
                    .step_down(root_entries.len(), cat_items.len(), sub_count);
            } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                self.menu_nav
                    .step_up(root_entries.len(), cat_items.len(), sub_count);
            } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight))
            {
                self.menu_nav.step_right(active_cat.is_some(), sub_count);
            } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft))
            {
                self.menu_nav.step_left();
            } else if self.menu_nav.depth == 0
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F))
            {
                self.menu_nav.open_category(TopMenu::File);
            } else if self.menu_nav.depth == 0
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::V))
            {
                self.menu_nav.open_category(TopMenu::View);
            } else if self.menu_nav.depth == 0
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::S))
            {
                self.menu_nav.open_category(TopMenu::Sheets);
            } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
                match self.menu_nav.depth {
                    0 => {
                        if active_cat.is_some() {
                            self.menu_nav.depth = 1;
                            self.menu_nav.item_index = 0;
                            self.menu_nav.sub_index = 0;
                        } else if let Some(r) = root_entries.get(self.menu_nav.root_index) {
                            chosen_action = Some(r.action.clone());
                        }
                    }
                    1 => {
                        if let Some(entry) = cat_items.get(self.menu_nav.item_index) {
                            if entry.has_submenu {
                                if sub_count > 0 {
                                    self.menu_nav.depth = 2;
                                    self.menu_nav.sub_index = 0;
                                }
                            } else {
                                chosen_action = Some(entry.action.clone());
                            }
                        }
                    }
                    _ => {
                        if let Some(sub) = sub_items.get(self.menu_nav.sub_index) {
                            if !matches!(sub.action, MenuAction::Disabled) {
                                chosen_action = Some(sub.action.clone());
                            }
                        }
                    }
                }
            } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                if self.menu_nav.depth == 2 {
                    self.menu_nav.depth = 1;
                } else {
                    hide_menu = true;
                }
            }
        }

        // Recompute visible panels after any keyboard navigation
        let active_cat = self.menu_nav.active_category();
        let cat_items = active_cat.map(entries_for).unwrap_or_default();
        let sub_items = cat_items
            .get(self.menu_nav.item_index)
            .map(|e| submenu_for(&e.action))
            .unwrap_or_default();

        let popup_frame = egui::Frame::new()
            .fill(p.panel_bg)
            .stroke(egui::Stroke::new(1.0_f32, p.dialog_stroke))
            .corner_radius(egui::CornerRadius::same(theme::units::CORNER_RADIUS))
            .inner_margin(egui::Margin::same(theme::units::SMALL_SPACING as i8))
            .shadow(ctx.style().visuals.popup_shadow);

        let draw_row = |ui: &mut egui::Ui,
                        entry: &MenuEntry,
                        selected: bool,
                        focused: bool,
                        min_w: f32|
         -> egui::Response {
            let enabled = entry.has_submenu || !matches!(entry.action, MenuAction::Disabled);
            let row_h = 24.0;
            let (rect, resp) = ui.allocate_exact_size(
                egui::vec2(min_w, row_h),
                if enabled {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                },
            );
            if selected && enabled {
                ui.painter().rect(
                    rect,
                    egui::CornerRadius::same(theme::units::CORNER_RADIUS),
                    p.accent_soft,
                    egui::Stroke::new(if focused { 2.0_f32 } else { 1.0_f32 }, p.accent),
                    egui::StrokeKind::Inside,
                );
            }
            let text_color = if !enabled {
                p.text_muted
            } else {
                p.text_primary
            };
            let prefix = match entry.checked {
                Some(true) => "✓ ",
                Some(false) => "   ",
                None => "",
            };
            let display = format!("{prefix}{}", entry.label);
            let galley =
                ui.painter()
                    .layout_no_wrap(display, egui::FontId::proportional(13.0), text_color);
            let text_pos = egui::pos2(
                rect.left() + theme::units::LARGE_SPACING,
                rect.center().y - galley.size().y * 0.5,
            );
            ui.painter().galley(text_pos, galley, text_color);

            let right_text = if entry.has_submenu {
                "▸"
            } else {
                entry.shortcut
            };
            if !right_text.is_empty() {
                let rg = ui.painter().layout_no_wrap(
                    right_text.to_owned(),
                    egui::FontId::proportional(11.5),
                    p.text_secondary,
                );
                let rpos = egui::pos2(
                    rect.right() - theme::units::LARGE_SPACING - rg.size().x,
                    rect.center().y - rg.size().y * 0.5,
                );
                ui.painter().galley(rpos, rg, p.text_secondary);
            }
            if let Some(tip) = &entry.hover_path {
                resp.on_hover_text(tip)
            } else {
                resp
            }
        };

        // Level 0: Vivaldi-style root menu anchored to the ☰ hamburger button
        let root_pos = if self.layout.toolbar_position == ToolbarPosition::Top {
            egui::pos2(self.menu_anchor.left(), self.menu_anchor.bottom() + 4.0)
        } else {
            egui::pos2(
                self.menu_anchor.left(),
                (self.menu_anchor.top() - 124.0).max(8.0),
            )
        };
        let mut cat_anchor: Option<egui::Pos2> = None;
        let pointer_moved = ctx.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
        let root_area = egui::Area::new(egui::Id::new("vivaldi-menu-root"))
            .order(egui::Order::Foreground)
            .fixed_pos(root_pos)
            .show(ctx, |ui| {
                popup_frame.show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (r_idx, entry) in root_entries.iter().enumerate() {
                        if entry.separator_before {
                            ui.separator();
                        }
                        let is_sel = self.menu_nav.root_index == r_idx;
                        let resp =
                            draw_row(ui, entry, is_sel, is_sel && self.menu_nav.depth == 0, 170.0);
                        if is_sel && entry.has_submenu {
                            cat_anchor = Some(egui::pos2(resp.rect.right() + 6.0, resp.rect.top()));
                        }
                        if resp.hovered() && pointer_moved && !busy {
                            if self.menu_nav.root_index != r_idx {
                                self.menu_nav.root_index = r_idx;
                                self.menu_nav.item_index = 0;
                                self.menu_nav.sub_index = 0;
                            }
                            self.menu_nav.depth = 0;
                        }
                        if resp.clicked() && !busy {
                            if entry.has_submenu {
                                self.menu_nav.root_index = r_idx;
                                self.menu_nav.depth = 1;
                                self.menu_nav.item_index = 0;
                                self.menu_nav.sub_index = 0;
                            } else {
                                chosen_action = Some(entry.action.clone());
                            }
                        }
                    }
                });
            });
        let root_rect = root_area.response.rect;

        // Level 1: Category submenu (File / View / Sheets) shown automatically beside root selection
        let mut cat_rect = egui::Rect::NOTHING;
        let mut sub_anchor: Option<egui::Pos2> = None;
        if let Some(pos) = cat_anchor {
            if !cat_items.is_empty() {
                let cat_area = egui::Area::new(egui::Id::new("vivaldi-menu-cat"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(pos)
                    .show(ctx, |ui| {
                        popup_frame.show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            for (idx, entry) in cat_items.iter().enumerate() {
                                if entry.separator_before {
                                    ui.separator();
                                }
                                let is_sel =
                                    self.menu_nav.depth >= 1 && self.menu_nav.item_index == idx;
                                let resp = draw_row(
                                    ui,
                                    entry,
                                    is_sel,
                                    is_sel && self.menu_nav.depth == 1,
                                    220.0,
                                );
                                if is_sel && entry.has_submenu {
                                    sub_anchor =
                                        Some(egui::pos2(resp.rect.right() + 6.0, resp.rect.top()));
                                }
                                if resp.hovered() && pointer_moved && !busy {
                                    if self.menu_nav.item_index != idx {
                                        self.menu_nav.item_index = idx;
                                        self.menu_nav.sub_index = 0;
                                    }
                                    self.menu_nav.depth = 1;
                                }
                                if resp.clicked() && !busy {
                                    if entry.has_submenu {
                                        self.menu_nav.item_index = idx;
                                        self.menu_nav.depth = 2;
                                        self.menu_nav.sub_index = 0;
                                    } else {
                                        chosen_action = Some(entry.action.clone());
                                    }
                                }
                            }
                        });
                    });
                cat_rect = cat_area.response.rect;
            }
        }

        // Level 2: Nested submenu (Open Recent / Customize Layout) shown automatically beside Level 1
        let mut sub_rect = egui::Rect::NOTHING;
        if let Some(pos) = sub_anchor {
            if !sub_items.is_empty() {
                let sub_area = egui::Area::new(egui::Id::new("vivaldi-menu-sub"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(pos)
                    .show(ctx, |ui| {
                        popup_frame.show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            for (s_idx, entry) in sub_items.iter().enumerate() {
                                if entry.separator_before {
                                    ui.separator();
                                }
                                let is_sel =
                                    self.menu_nav.depth == 2 && self.menu_nav.sub_index == s_idx;
                                let resp = draw_row(ui, entry, is_sel, is_sel, 280.0);
                                if resp.hovered()
                                    && pointer_moved
                                    && !busy
                                    && !matches!(entry.action, MenuAction::Disabled)
                                {
                                    self.menu_nav.depth = 2;
                                    self.menu_nav.sub_index = s_idx;
                                }
                                if resp.clicked()
                                    && !busy
                                    && !matches!(entry.action, MenuAction::Disabled)
                                {
                                    chosen_action = Some(entry.action.clone());
                                }
                            }
                        });
                    });
                sub_rect = sub_area.response.rect;
            }
        }

        // Close menu if user clicks outside the ☰ button and all visible menu levels
        let clicked_outside = ctx.input(|i| {
            if i.pointer.any_pressed() {
                if let Some(pos) = i.pointer.interact_pos() {
                    return !self.menu_anchor.contains(pos)
                        && !root_rect.contains(pos)
                        && !cat_rect.contains(pos)
                        && !sub_rect.contains(pos);
                }
            }
            false
        });
        if clicked_outside {
            hide_menu = true;
        }

        if let Some(action) = chosen_action {
            match action {
                MenuAction::BrowseOpen => {
                    hide_menu = true;
                    self.browse_and_open_pdf(ctx);
                }
                MenuAction::OpenRecentFile(path) => {
                    hide_menu = true;
                    self.request_open_pdf(ctx, path);
                }
                MenuAction::ClearRecent => {
                    clear_recent_files();
                    self.recent_files.clear();
                    hide_menu = true;
                }
                MenuAction::Save => {
                    self.pending_save_in_place = true;
                    hide_menu = true;
                }
                MenuAction::SaveCopy => {
                    self.pending_save_as = Some(false);
                    hide_menu = true;
                }
                MenuAction::CloseWindow => {
                    hide_menu = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                MenuAction::ToggleSidebar => {
                    self.sidebar_open = !self.sidebar_open;
                    hide_menu = true;
                }
                MenuAction::ToggleToolsBar => {
                    let next = if tools_visible {
                        ToolsBarPosition::Hidden
                    } else {
                        ToolsBarPosition::Top
                    };
                    self.update_layout(|l| l.tools_bar_position = next);
                    hide_menu = true;
                }
                MenuAction::ToggleCombat => {
                    self.combat_open = !self.combat_open;
                    hide_menu = true;
                }
                MenuAction::SetSidebar(pos) => {
                    self.update_layout(|l| l.sidebar_position = pos);
                    hide_menu = true;
                }
                MenuAction::SetToolsBar(pos) => {
                    self.update_layout(|l| l.tools_bar_position = pos);
                    hide_menu = true;
                }
                MenuAction::SetToolbar(pos) => {
                    self.update_layout(|l| l.toolbar_position = pos);
                    hide_menu = true;
                }
                MenuAction::ResetLayout => {
                    self.update_layout(|l| *l = LayoutPrefs::default());
                    hide_menu = true;
                }
                MenuAction::ZoomIn => {
                    self.zoom.zoom_in();
                    self.apply_zoom_immediately(ctx);
                    hide_menu = true;
                }
                MenuAction::ZoomOut => {
                    self.zoom.zoom_out();
                    self.apply_zoom_immediately(ctx);
                    hide_menu = true;
                }
                MenuAction::Zoom100 => {
                    self.zoom.set_100();
                    self.apply_zoom_immediately(ctx);
                    hide_menu = true;
                }
                MenuAction::ZoomFit => {
                    self.zoom.set_fit_width();
                    self.apply_zoom_immediately(ctx);
                    hide_menu = true;
                }
                MenuAction::ToggleTheme => {
                    self.theme_mode = self.theme_mode.toggled();
                    set_active_theme(self.theme_mode);
                    hide_menu = true;
                }
                MenuAction::SheetCommand(code) => {
                    self.start_standard_action(move |rt| rt.command(code), false);
                    hide_menu = true;
                }
                MenuAction::ImportScript => {
                    self.start_standard_action(
                        |rt| rt.eval(TOOLBAR_IMPORT_SCRIPT_ACTION).map(|_| ()),
                        false,
                    );
                    hide_menu = true;
                }
                MenuAction::Recalculate => {
                    self.start_standard_action(|rt| rt.eval("calculateNow()").map(|_| ()), false);
                    hide_menu = true;
                }
                MenuAction::ShowConsole => {
                    match self.rt.call(|rt| rt.eval("console.show()")) {
                        Ok(Ok(_)) => {}
                        Ok(Err(error)) | Err(error) => {
                            self.status = format!("Console failed: {error:#}");
                            self.status_is_error = true;
                        }
                    }
                    hide_menu = true;
                }
                MenuAction::OpenRecentSubmenu
                | MenuAction::LayoutSubmenu
                | MenuAction::Disabled => {}
            }
        }
        if hide_menu {
            self.menu_nav.close();
        }
    }

    fn render_mpmb_tools_buttons(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        p: &Palette,
        items: &[Value],
    ) {
        ui.spacing_mut().item_spacing = egui::vec2(5.0, 4.0);
        ui.spacing_mut().button_padding = egui::vec2(7.0, 3.0);
        for item in items {
            let name = item["name"].as_str().unwrap_or("");
            if !self.menu_images.contains_key(name) {
                if let Some(image) = argb_image(&item["icon"]) {
                    self.menu_images.insert(
                        name.into(),
                        ctx.load_texture(name, image, Default::default()),
                    );
                }
            }
            let label = readable_display_text(item["label"].as_str().unwrap_or(name));
            let tooltip = readable_display_text(item["tooltip"].as_str().unwrap_or(""));
            let text = if item["marked"] == true {
                format!("✓ {label}")
            } else {
                label.into_owned()
            };
            let btn = if let Some(image) = self.menu_images.get(name) {
                egui::Button::image_and_text(
                    egui::Image::new(image).fit_to_exact_size(egui::vec2(16.0, 16.0)),
                    text,
                )
            } else {
                egui::Button::new(text)
            };
            let resp = ui.add_enabled(item["enabled"] == true, btn);
            theme::paint_focus_ring(ui, &resp, p);
            let resp = if !tooltip.is_empty() {
                resp.on_hover_text(tooltip.as_ref())
            } else {
                resp
            };
            if resp.clicked() {
                let code = format!(
                    "__host.invokeMenu({})",
                    serde_json::to_string(name).unwrap()
                );
                self.start_standard_action(move |rt| rt.eval(&code).map(|_| ()), false);
            }
        }
    }

    fn draw_mpmb_tools_bar(&mut self, ctx: &egui::Context, p: &Palette) {
        if self.combat_open || self.layout.tools_bar_position == ToolsBarPosition::Hidden {
            return;
        }
        let items = self.ensure_menu_items();
        if items.is_empty() {
            return;
        }
        let busy = !self.rt.is_available();
        match self.layout.tools_bar_position {
            ToolsBarPosition::Hidden => {}
            ToolsBarPosition::Popout => {
                let mut open = true;
                let mut next_pos: Option<ToolsBarPosition> = None;
                let win_frame = egui::Frame::window(&ctx.style())
                    .fill(p.panel_bg)
                    .stroke(egui::Stroke::new(1.0_f32, p.card_stroke));
                egui::Window::new("MPMB Tools")
                    .id(egui::Id::new("mpmb-tools-popout"))
                    .open(&mut open)
                    .resizable(true)
                    .collapsible(true)
                    .default_width(340.0)
                    .frame(win_frame)
                    .show(ctx, |ui| {
                        ui.add_enabled_ui(!busy, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Dock:").small().color(p.text_muted));
                                if ui.small_button("Top").clicked() {
                                    next_pos = Some(ToolsBarPosition::Top);
                                }
                                if ui.small_button("Bottom").clicked() {
                                    next_pos = Some(ToolsBarPosition::Bottom);
                                }
                            });
                            ui.separator();
                            ui.horizontal_wrapped(|ui| {
                                self.render_mpmb_tools_buttons(ctx, ui, p, &items);
                            });
                        });
                    });
                if let Some(pos) = next_pos {
                    self.update_layout(|l| l.tools_bar_position = pos);
                } else if !open {
                    self.update_layout(|l| l.tools_bar_position = ToolsBarPosition::Hidden);
                }
            }
            ToolsBarPosition::Top | ToolsBarPosition::Bottom => {
                let bar_frame = egui::Frame::new()
                    .fill(p.panel_bg)
                    .inner_margin(egui::Margin::symmetric(10, 4))
                    .stroke(egui::Stroke::new(1.0_f32, p.card_stroke));
                let panel = if self.layout.tools_bar_position == ToolsBarPosition::Top {
                    egui::TopBottomPanel::top("mpmb-tools-bar")
                } else {
                    egui::TopBottomPanel::bottom("mpmb-tools-bar")
                };
                let mut next_pos: Option<ToolsBarPosition> = None;
                panel.frame(bar_frame).show(ctx, |ui| {
                    ui.visuals_mut().widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
                    ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::NONE;
                    ui.add_enabled_ui(!busy, |ui| {
                        ui.horizontal(|ui| {
                            let controls_w = 78.0;
                            ui.allocate_ui_with_layout(
                                egui::vec2((ui.available_width() - controls_w).max(120.0), 0.0),
                                egui::Layout::left_to_right(egui::Align::Center)
                                    .with_main_wrap(true),
                                |ui| {
                                    self.render_mpmb_tools_buttons(ctx, ui, p, &items);
                                },
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let hide_btn =
                                        ui.small_button("×").on_hover_text("Hide MPMB Tools bar");
                                    theme::paint_focus_ring(ui, &hide_btn, p);
                                    if hide_btn.clicked() {
                                        next_pos = Some(ToolsBarPosition::Hidden);
                                    }
                                    let pop_btn = ui
                                        .small_button("↗")
                                        .on_hover_text("Pop out MPMB Tools into a floating window");
                                    theme::paint_focus_ring(ui, &pop_btn, p);
                                    if pop_btn.clicked() {
                                        next_pos = Some(ToolsBarPosition::Popout);
                                    }
                                    let flip_label = if self.layout.tools_bar_position
                                        == ToolsBarPosition::Top
                                    {
                                        "↓"
                                    } else {
                                        "↑"
                                    };
                                    let flip_hint = if self.layout.tools_bar_position
                                        == ToolsBarPosition::Top
                                    {
                                        "Dock MPMB Tools at bottom"
                                    } else {
                                        "Dock MPMB Tools at top"
                                    };
                                    let flip_btn =
                                        ui.small_button(flip_label).on_hover_text(flip_hint);
                                    theme::paint_focus_ring(ui, &flip_btn, p);
                                    if flip_btn.clicked() {
                                        next_pos = Some(
                                            if self.layout.tools_bar_position
                                                == ToolsBarPosition::Top
                                            {
                                                ToolsBarPosition::Bottom
                                            } else {
                                                ToolsBarPosition::Top
                                            },
                                        );
                                    }
                                },
                            );
                        });
                    });
                });
                if let Some(pos) = next_pos {
                    self.update_layout(|l| l.tools_bar_position = pos);
                }
            }
        }
    }

    fn draw_toolbar(&mut self, ctx: &egui::Context, p: &Palette, page_count: i32) {
        let toolbar_frame = egui::Frame::new()
            .fill(p.toolbar_bg)
            .inner_margin(egui::Margin::symmetric(
                theme::units::LARGE_SPACING as i8,
                theme::units::SMALL_SPACING as i8,
            ))
            .stroke(egui::Stroke::new(1.0_f32, p.card_stroke));
        let busy = !self.rt.is_available();
        let panel = if self.layout.toolbar_position == ToolbarPosition::Top {
            egui::TopBottomPanel::top("toolbar")
        } else {
            egui::TopBottomPanel::bottom("toolbar")
        };
        panel.frame(toolbar_frame).show(ctx, |ui| {
            ui.visuals_mut().button_frame = false;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::units::MEDIUM_SPACING;
                ui.spacing_mut().button_padding.x = theme::units::LARGE_SPACING;
                ui.add_enabled_ui(!busy, |ui| {
                    // Vivaldi-style application menu button (Alt / Alt+F / Alt+V / Alt+S)
                    let menu_btn = theme::selectable_button(ui, p, self.menu_nav.open, "☰")
                        .on_hover_text("Application menu (Alt · Alt+F · Alt+V · Alt+S)");
                    self.menu_anchor = menu_btn.rect;
                    if menu_btn.clicked() {
                        if self.menu_nav.open {
                            self.menu_nav.close();
                        } else {
                            self.menu_nav.open_root();
                        }
                    }
                    ui.separator();
                    if theme::selectable_button(ui, p, self.sidebar_open, "Sidebar")
                        .on_hover_text("Toggle sidebar (Ctrl+B)")
                        .clicked()
                    {
                        self.sidebar_open = !self.sidebar_open;
                    }
                    let tools_visible = self.layout.tools_bar_position != ToolsBarPosition::Hidden;
                    if theme::selectable_button(ui, p, tools_visible, "MPMB Tools")
                        .on_hover_text("Toggle MPMB Tools bar (dockable or popout)")
                        .clicked()
                    {
                        let next = if tools_visible {
                            ToolsBarPosition::Hidden
                        } else {
                            ToolsBarPosition::Top
                        };
                        self.update_layout(|l| l.tools_bar_position = next);
                    }
                    if theme::selectable_button(ui, p, !self.combat_open, "Sheet")
                        .on_hover_text("Return to the PDF sheet (Ctrl+D)")
                        .clicked()
                    {
                        self.combat_open = false;
                    }
                    if theme::selectable_button(ui, p, self.combat_open, "Combat")
                        .on_hover_text("Open combat dashboard (Ctrl+D)")
                        .clicked()
                    {
                        self.combat_open = true;
                    }
                    ui.separator();

                    if !self.combat_open {
                        // Direct page jump input (PageUp/PageDown/Home/End/scroll handle stepping)
                        ui.label(egui::RichText::new("Page").small().color(p.text_secondary));
                        let page_edit = ui
                            .add(
                                egui::TextEdit::singleline(&mut self.page_jump_buf)
                                    .desired_width(32.0)
                                    .horizontal_align(egui::Align::Center),
                            )
                            .on_hover_text("Type a page number and press Enter");
                        if page_edit.lost_focus()
                            && ui.input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                            })
                        {
                            if let Ok(num) = self.page_jump_buf.trim().parse::<i32>() {
                                self.go_to_page(num - 1, page_count);
                            }
                            self.page_jump_buf = (self.page + 1).to_string();
                        } else if !page_edit.has_focus() {
                            let current = (self.page + 1).to_string();
                            if self.page_jump_buf != current {
                                self.page_jump_buf = current;
                            }
                        }
                        ui.label(
                            egui::RichText::new(format!("/ {page_count}")).color(p.text_secondary),
                        );
                    }
                });

                // KDE HIG: keep only the primary Save action in the top-right corner;
                // Save As… lives in the hamburger menu (☰ -> File -> Save As…, Ctrl+Shift+S).
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = theme::units::SMALL_SPACING;
                    ui.add_enabled_ui(!busy, |ui| {
                        if theme::accent_button(ui, p, "Save")
                            .on_hover_text("Save changes to the current PDF file (Ctrl+S)")
                            .clicked()
                        {
                            self.pending_save_in_place = true;
                        }
                        if self.unsaved || self.editor.dirty {
                            ui.add_space(theme::units::SMALL_SPACING);
                            theme::status_pill(ui, "Unsaved", p.warn, p.warn_bg);
                        }
                    });
                    ui.add_space(theme::units::SMALL_SPACING);
                    ui.add(
                        egui::Label::new(&self.doc_title)
                            .truncate()
                            .show_tooltip_when_elided(false),
                    )
                    .on_hover_ui(|ui| {
                        let path = std::path::absolute(&self.current_path);
                        ui.label(
                            path.as_deref()
                                .unwrap_or(&self.current_path)
                                .to_string_lossy(),
                        );
                    });
                });
            });
        });
        self.draw_menu_bar(ctx, p);
    }

    fn draw_save_modal(&mut self, ctx: &egui::Context, p: &Palette) {
        if !self.save_modal_open || !self.dialog_stack.is_empty() {
            return;
        }
        let modal = egui::Modal::new("save-copy".into()).show(ctx, |ui| {
            ui.set_width(448.0);
            ui.heading("Save As");
            ui.label(
                egui::RichText::new(
                    "Saves an interactive PDF preserving all original MPMB scripts.",
                )
                .color(p.text_secondary),
            );
            ui.add_space(6.0);
            let busy = self.rt.is_busy();
            let mut submit = false;
            let mut target_exists = false;
            ui.add_enabled_ui(!busy, |ui| {
                let had_error = self.save_error.is_some();
                let enter_submitted = save_path_input_row(
                    ui,
                    &mut self.save_path,
                    &mut self.save_error,
                    &mut self.save_modal_focus,
                    340.0,
                );
                if had_error && self.save_error.is_none() && self.status_is_error {
                    self.status = "Ready".into();
                    self.status_is_error = false;
                }
                let trimmed_target = self.save_path.trim();
                target_exists =
                    !trimmed_target.is_empty() && std::path::Path::new(trimmed_target).is_file();
                if enter_submitted && !target_exists {
                    submit = true;
                }
                if target_exists {
                    ui.add_space(6.0);
                    egui::Frame::new()
                        .fill(p.warn_bg)
                        .corner_radius(egui::CornerRadius::same(4))
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(
                                    "A file with this name already exists. Saving will overwrite it.",
                                )
                                .color(p.warn),
                            );
                        });
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let action_btn = if target_exists {
                        theme::destructive_button(
                            ui,
                            p,
                            if busy { "Saving…" } else { "Overwrite" },
                        )
                    } else {
                        theme::accent_button(ui, p, if busy { "Saving…" } else { "Save" })
                    };
                    if action_btn.clicked() {
                        submit = true;
                    }
                    if theme::secondary_button(ui, p, "Cancel").clicked() {
                        self.save_modal_open = false;
                        self.save_modal_close_after = false;
                        self.pending_open_path = None;
                        self.clear_save_error();
                    }
                });
            });
            if submit && !busy {
                self.start_save_copy(self.save_modal_close_after, target_exists);
            }
            if let Some(error) = &self.save_error {
                ui.add_space(6.0);
                egui::Frame::new()
                    .fill(p.err_bg)
                    .corner_radius(egui::CornerRadius::same(4))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(error).color(p.err));
                    });
            }
        });
        if modal.should_close() && !self.rt.is_busy() {
            self.save_modal_open = false;
            self.save_modal_close_after = false;
            self.pending_open_path = None;
            self.clear_save_error();
        }
    }

    fn draw_character_card(&self, ui: &mut egui::Ui, p: &Palette) {
        let s = &self.cache.summary;
        theme::card_frame(p).show(ui, |ui| {
            let name = if s.name.is_empty() {
                "Unnamed Character"
            } else {
                &s.name
            };
            ui.vertical(|ui| {
                // KDE HIG: 0 spacing between title and subtitle text.
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(name).strong().size(15.5)).truncate(),
                    )
                    .on_hover_text(name);
                    if !s.level.is_empty() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            theme::badge(ui, &format!("Lv {}", s.level), p.accent, p.accent_soft);
                        });
                    }
                });
                if !s.class_and_levels.is_empty() {
                    ui.label(
                        egui::RichText::new(&s.class_and_levels)
                            .small()
                            .color(p.text_secondary),
                    );
                }
            });
            let has_vitals = !s.ac.is_empty() || !s.hp_max.is_empty() || !s.proficiency.is_empty();
            if has_vitals {
                ui.add_space(theme::units::SMALL_SPACING);
                ui.horizontal_wrapped(|ui| {
                    if !s.ac.is_empty() {
                        theme::badge(ui, &format!("AC {}", s.ac), p.text_primary, p.ro_badge_bg);
                    }
                    if !s.hp_max.is_empty() {
                        let hp = if s.hp_current.is_empty() {
                            format!("HP {}", s.hp_max)
                        } else {
                            format!("HP {}/{}", s.hp_current, s.hp_max)
                        };
                        theme::badge(ui, &hp, p.ok, p.ok_bg);
                    }
                    if !s.proficiency.is_empty() {
                        let prof = if s.proficiency.starts_with('+') {
                            format!("Prof {}", s.proficiency)
                        } else {
                            format!("Prof +{}", s.proficiency)
                        };
                        theme::badge(ui, &prof, p.text_secondary, p.ro_badge_bg);
                    }
                });
            }
            if !s.abilities.is_empty() {
                ui.add_space(6.0);
                ui.columns(s.abilities.len(), |cols| {
                    for (col, ab) in cols.iter_mut().zip(&s.abilities) {
                        col.vertical_centered(|ui| {
                            ui.label(egui::RichText::new(ab.label).small().color(p.text_muted));
                            let score = if ab.score.is_empty() {
                                "—"
                            } else {
                                &ab.score
                            };
                            ui.label(egui::RichText::new(score).strong());
                            let formatted_mod = if ab.modifier.is_empty() {
                                " ".to_string()
                            } else if let Ok(n) = ab.modifier.trim().parse::<i32>() {
                                if n > 0 {
                                    format!("+{n}")
                                } else {
                                    n.to_string()
                                }
                            } else {
                                ab.modifier.clone()
                            };
                            ui.label(egui::RichText::new(formatted_mod).small().color(p.accent));
                        });
                    }
                });
            }
        });
    }

    fn draw_sidebar_body(&mut self, ui: &mut egui::Ui, p: &Palette, horizontal: bool) {
        let mut action = None;
        let tree = self.cache.bookmarks.clone();
        if horizontal {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(300.0);
                    self.draw_character_card(ui, p);
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new("Bookmarks")
                            .strong()
                            .color(p.text_secondary),
                    );
                    egui::ScrollArea::vertical()
                        .id_salt("bookmarks-h")
                        .max_height(150.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            bookmark_items(ui, &tree, "bookmarkRoot", &mut action);
                        });
                });
            });
        } else {
            self.draw_character_card(ui, p);
            ui.add_space(theme::units::LARGE_SPACING);
            ui.label(
                egui::RichText::new("Bookmarks")
                    .strong()
                    .color(p.text_secondary),
            );
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("bookmarks")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    bookmark_items(ui, &tree, "bookmarkRoot", &mut action);
                });
        }
        if let Some(code) = action {
            self.start_standard_action(move |rt| rt.eval(&code).map(|_| ()), false);
        }
    }

    fn draw_sidebar(&mut self, ctx: &egui::Context, p: &Palette) {
        if !self.sidebar_open {
            return;
        }
        let side_frame = egui::Frame::new()
            .fill(p.panel_bg)
            .inner_margin(egui::Margin::same(theme::units::LARGE_SPACING as i8))
            .stroke(egui::Stroke::new(1.0_f32, p.card_stroke));
        let busy = !self.rt.is_available();
        match self.layout.sidebar_position {
            SidebarPosition::Left => {
                egui::SidePanel::left("sidebar-left")
                    .frame(side_frame)
                    .default_width(310.0)
                    .min_width(250.0)
                    .max_width(460.0)
                    .show(ctx, |ui| {
                        ui.add_enabled_ui(!busy, |ui| self.draw_sidebar_body(ui, p, false));
                    });
            }
            SidebarPosition::Right => {
                egui::SidePanel::right("sidebar-right")
                    .frame(side_frame)
                    .default_width(310.0)
                    .min_width(250.0)
                    .max_width(460.0)
                    .show(ctx, |ui| {
                        ui.add_enabled_ui(!busy, |ui| self.draw_sidebar_body(ui, p, false));
                    });
            }
            SidebarPosition::Top => {
                egui::TopBottomPanel::top("sidebar-top")
                    .frame(side_frame)
                    .resizable(true)
                    .default_height(190.0)
                    .min_height(130.0)
                    .max_height(340.0)
                    .show(ctx, |ui| {
                        ui.add_enabled_ui(!busy, |ui| self.draw_sidebar_body(ui, p, true));
                    });
            }
            SidebarPosition::Bottom => {
                egui::TopBottomPanel::bottom("sidebar-bottom")
                    .frame(side_frame)
                    .resizable(true)
                    .default_height(190.0)
                    .min_height(130.0)
                    .max_height(340.0)
                    .show(ctx, |ui| {
                        ui.add_enabled_ui(!busy, |ui| self.draw_sidebar_body(ui, p, true));
                    });
            }
        }
    }

    fn draw_in_place_field_editor(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        p_idx: i32,
        widget_rect: egui::Rect,
        scale: f32,
    ) -> (egui::Rect, Option<egui::Rect>, Option<InPlaceAction>) {
        let font_px = in_place_font_px(
            self.editor.text_size,
            scale,
            widget_rect.height(),
            self.editor.multiline,
        );
        let edit_rect = if self.editor.multiline {
            let min_h = (font_px * 2.5).max(36.0);
            if widget_rect.height() < min_h {
                egui::Rect::from_min_size(widget_rect.min, egui::vec2(widget_rect.width(), min_h))
            } else {
                widget_rect
            }
        } else {
            let min_h = (font_px + 6.0).max(18.0);
            if widget_rect.height() < min_h {
                egui::Rect::from_center_size(
                    widget_rect.center(),
                    egui::vec2(widget_rect.width(), min_h),
                )
            } else {
                widget_rect
            }
        };

        let viewport_clip = ui.clip_rect();
        if self.reveal_editor && !viewport_clip.contains_rect(edit_rect) {
            ui.scroll_to_rect(edit_rect.expand(16.0), Some(egui::Align::Center));
        }
        if !viewport_clip.intersects(edit_rect) {
            return (edit_rect, None, None);
        }

        let paper_bg = egui::Color32::from_rgb(252, 253, 255);
        let ink = egui::Color32::from_rgb(20, 24, 31);
        let align = in_place_alignment(&self.editor.alignment);
        let reveal = std::mem::take(&mut self.reveal_editor);
        let modal_open = ui.memory(|m| m.top_modal_layer().is_some());
        let busy = !self.rt.is_available();
        let is_choice = self.editor.is_choice() && !self.editor.items.is_empty();

        ui.painter().rect(
            edit_rect,
            egui::CornerRadius::same(2),
            paper_bg,
            egui::Stroke::new(2.0_f32, p.widget_selected_stroke),
            egui::StrokeKind::Outside,
        );

        let inner_rect = if edit_rect.width() > 8.0 && edit_rect.height() > 4.0 {
            edit_rect.shrink2(egui::vec2(3.0, 1.0))
        } else {
            edit_rect
        };

        let mut action: Option<InPlaceAction> = None;
        let mut dropdown_rect: Option<egui::Rect> = None;
        let mut nav_down = false;
        let mut nav_up = false;
        let mut choice_enter = false;
        let field_edit_id = ui.make_persistent_id(("field-value", &self.editor.name));
        let search_id = ui.make_persistent_id(("choice-search", &self.editor.name));
        self.active_editor_focus_ids = Some((field_edit_id, search_id));
        // Lock Tab on the active in-place input so egui's built-in Tab focus
        // traversal does not surrender focus before same-frame Event::Text runs.
        ui.ctx().memory_mut(|m| {
            let filter = egui::EventFilter {
                tab: true,
                ..Default::default()
            };
            if m.has_focus(field_edit_id) {
                m.set_focus_lock_filter(field_edit_id, filter);
            } else if m.has_focus(search_id) {
                m.set_focus_lock_filter(search_id, filter);
            }
        });
        let owns_key_focus = ui.ctx().memory(|m| {
            let f = m.focused();
            reveal || f.is_none() || f == Some(field_edit_id) || f == Some(search_id)
        });

        if is_choice && !modal_open && !busy && owns_key_focus {
            nav_down = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
            nav_up = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp));
            choice_enter = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        }

        ui.scope_builder(egui::UiBuilder::new().max_rect(inner_rect), |ui| {
            ui.shrink_clip_rect(edit_rect);
            let visuals = ui.visuals_mut();
            visuals.override_text_color = Some(ink);
            visuals.extreme_bg_color = paper_bg;
            visuals.selection.bg_fill = p.widget_selected_stroke.linear_multiply(0.28);
            visuals.selection.stroke = egui::Stroke::new(1.0_f32, ink);
            visuals.widgets.inactive.bg_fill = paper_bg;
            visuals.widgets.hovered.bg_fill = paper_bg;
            visuals.widgets.active.bg_fill = paper_bg;

            ui.add_enabled_ui(!busy, |ui| {
                if !is_choice {
                    if self.editor.multiline {
                        egui::ScrollArea::vertical()
                            .id_salt(("in-place-multiline", p_idx, &self.editor.name))
                            .max_height(inner_rect.height())
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if reveal {
                                    ui.memory_mut(|m| m.request_focus(field_edit_id));
                                }
                                // Consume plain Enter / Ctrl+Enter before TextEdit::multiline
                                // runs so Enter commits & closes without inserting a newline,
                                // while Shift+Enter falls through to insert a line break.
                                let commit_enter = !modal_open
                                    && !busy
                                    && consume_multiline_commit_enter(ui, field_edit_id);
                                let response = ui.add(
                                    egui::TextEdit::multiline(&mut self.editor.value)
                                        .id(field_edit_id)
                                        .frame(false)
                                        .font(egui::FontId::proportional(font_px))
                                        .text_color(ink)
                                        .horizontal_align(align)
                                        .desired_width(inner_rect.width())
                                        .min_size(inner_rect.size()),
                                );
                                self.editor.dirty |= response.changed();
                                if commit_enter {
                                    action = Some(InPlaceAction::CommitText { close: true });
                                }
                            });
                    } else {
                        ui.centered_and_justified(|ui| {
                            let response = ui.add(
                                egui::TextEdit::singleline(&mut self.editor.value)
                                    .id(field_edit_id)
                                    .frame(false)
                                    .font(egui::FontId::proportional(font_px))
                                    .text_color(ink)
                                    .horizontal_align(align)
                                    .password(self.editor.password)
                                    .desired_width(inner_rect.width()),
                            );
                            if reveal {
                                response.request_focus();
                            }
                            self.editor.dirty |= response.changed();
                            if !modal_open
                                && response.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                action = Some(InPlaceAction::CommitText { close: true });
                            }
                        });
                    }
                } else if self.editor.editable {
                    ui.centered_and_justified(|ui| {
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut self.editor.value)
                                .id(field_edit_id)
                                .frame(false)
                                .font(egui::FontId::proportional(font_px))
                                .text_color(ink)
                                .horizontal_align(align)
                                .hint_text("Type to search or enter custom value...")
                                .desired_width(inner_rect.width()),
                        );
                        if reveal {
                            response.request_focus();
                        }
                        if response.changed() {
                            self.editor.dirty = true;
                            self.editor.choice_filter_active = true;
                            self.editor.choice_highlight = Some(0);
                        }
                    });
                } else {
                    let selected_label = self
                        .editor
                        .items
                        .iter()
                        .find(|(exp, _)| *exp == self.editor.value)
                        .map(|(_, label)| label.as_str())
                        .unwrap_or(self.editor.value.as_str());
                    let display = readable_display_text(selected_label);
                    ui.centered_and_justified(|ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(display.as_ref())
                                    .font(egui::FontId::proportional(font_px))
                                    .color(ink),
                            )
                            .truncate(),
                        );
                    });
                }
            });
        });

        if is_choice {
            let screen = ui.ctx().content_rect();
            let dropdown_w = edit_rect.width().clamp(240.0, 460.0);
            let est_h = 280.0_f32;
            let place_above = edit_rect.bottom() + est_h > screen.bottom()
                && edit_rect.top() - screen.top() > est_h;
            let dropdown_x = edit_rect
                .left()
                .min((screen.right() - dropdown_w - 8.0).max(screen.left() + 8.0));
            let (pivot, anchor_pos) = if place_above {
                (
                    egui::Align2::LEFT_BOTTOM,
                    egui::pos2(dropdown_x, edit_rect.top() - 4.0),
                )
            } else {
                (
                    egui::Align2::LEFT_TOP,
                    egui::pos2(dropdown_x, edit_rect.bottom() + 2.0),
                )
            };

            let popup_frame = egui::Frame::new()
                .fill(p.panel_bg)
                .stroke(egui::Stroke::new(1.0_f32, p.dialog_stroke))
                .corner_radius(egui::CornerRadius::same(theme::units::CORNER_RADIUS))
                .inner_margin(egui::Margin::same(6))
                .shadow(ui.ctx().style().visuals.popup_shadow);

            let area_resp = egui::Area::new(egui::Id::new((
                "in-place-choice-dropdown",
                &self.editor.name,
            )))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(anchor_pos)
            .show(ui.ctx(), |ui| {
                popup_frame.show(ui, |ui| {
                    ui.set_width(dropdown_w);
                    ui.add_enabled_ui(!busy, |ui| {
                        if !self.editor.editable {
                            let search_resp = ui.add(
                                egui::TextEdit::singleline(&mut self.editor.choice_search)
                                    .id(search_id)
                                    .hint_text("Search options...")
                                    .desired_width(dropdown_w),
                            );
                            if reveal {
                                search_resp.request_focus();
                            }
                            if search_resp.changed() {
                                self.editor.choice_highlight = Some(0);
                            }
                            ui.add_space(4.0);
                        }

                        let query = if self.editor.editable {
                            if self.editor.choice_filter_active {
                                self.editor.value.as_str()
                            } else {
                                ""
                            }
                        } else {
                            self.editor.choice_search.as_str()
                        };
                        let filtered = filter_choice_items(&self.editor.items, query);
                        let total = self.editor.items.len();

                        if filtered.is_empty() {
                            self.editor.choice_highlight = None;
                        } else if let Some(h) = self.editor.choice_highlight {
                            if h >= filtered.len() {
                                self.editor.choice_highlight = Some(filtered.len() - 1);
                            }
                        }

                        let mut scroll_to_highlight = false;
                        if nav_down && !filtered.is_empty() {
                            let next = match self.editor.choice_highlight {
                                Some(h) => (h + 1).min(filtered.len() - 1),
                                None => 0,
                            };
                            self.editor.choice_highlight = Some(next);
                            scroll_to_highlight = true;
                        } else if nav_up && !filtered.is_empty() {
                            let prev = match self.editor.choice_highlight {
                                Some(h) => h.saturating_sub(1),
                                None => filtered.len() - 1,
                            };
                            self.editor.choice_highlight = Some(prev);
                            scroll_to_highlight = true;
                        }

                        if choice_enter {
                            if let Some(h) = self.editor.choice_highlight {
                                if let Some(&(_, exp, _)) = filtered.get(h) {
                                    action = Some(InPlaceAction::SelectChoice(exp.to_owned()));
                                }
                            } else if !self.editor.editable {
                                if !query.trim().is_empty() {
                                    if let Some(&(_, exp, _)) = filtered.first() {
                                        action = Some(InPlaceAction::SelectChoice(exp.to_owned()));
                                    }
                                } else {
                                    action = Some(InPlaceAction::CommitText { close: true });
                                }
                            } else {
                                action = Some(InPlaceAction::CommitText { close: true });
                            }
                        }

                        ui.horizontal(|ui| {
                            let status_text = if filtered.is_empty() {
                                if self.editor.editable {
                                    "No matches — Enter to keep custom text".to_owned()
                                } else {
                                    "No matching options".to_owned()
                                }
                            } else if !query.trim().is_empty() {
                                format!("{} of {} matches", filtered.len(), total)
                            } else {
                                format!("{total} options — type to filter")
                            };
                            ui.label(egui::RichText::new(status_text).small().color(p.text_muted));
                        });
                        ui.add_space(2.0);

                        if !filtered.is_empty() {
                            let row_h = 22.0_f32;
                            egui::ScrollArea::vertical()
                                .id_salt(("in-place-choice-list", &self.editor.name))
                                .max_height(220.0)
                                .auto_shrink([false, true])
                                .show_rows(ui, row_h, filtered.len(), |ui, row_range| {
                                    if scroll_to_highlight {
                                        if let Some(h) = self.editor.choice_highlight {
                                            let stride = row_h + ui.spacing().item_spacing.y;
                                            let target_y = ui.min_rect().top()
                                                + (h as f32 - row_range.start as f32) * stride;
                                            ui.scroll_to_rect(
                                                egui::Rect::from_min_size(
                                                    egui::pos2(ui.min_rect().left(), target_y),
                                                    egui::vec2(dropdown_w - 16.0, row_h),
                                                ),
                                                None,
                                            );
                                        }
                                    }
                                    for row_idx in row_range {
                                        let (_, exp, label) = filtered[row_idx];
                                        let is_highlighted =
                                            self.editor.choice_highlight == Some(row_idx);
                                        let is_current = self.editor.value == exp;
                                        let display = if label.is_empty() {
                                            std::borrow::Cow::Borrowed("(blank)")
                                        } else {
                                            readable_display_text(label)
                                        };
                                        let btn = egui::Button::selectable(
                                            is_highlighted || is_current,
                                            display.as_ref(),
                                        )
                                        .truncate()
                                        .min_size(egui::vec2(dropdown_w - 16.0, row_h));
                                        let row_resp = ui.add(btn);
                                        if row_resp.clicked() {
                                            action =
                                                Some(InPlaceAction::SelectChoice(exp.to_owned()));
                                        }
                                    }
                                });
                        }
                    });
                });
            });
            dropdown_rect = Some(area_resp.response.rect);
        }

        (edit_rect, dropdown_rect, action)
    }

    fn draw_combat_panel(&mut self, ctx: &egui::Context, p: &Palette) {
        if self.combat_snapshot_rev != Some(self.render_revision) && self.rt.is_available() {
            if let Ok(snap) = self.rt.call(CombatSheetSnapshot::fetch) {
                self.combat_snapshot = snap;
                self.combat_snapshot_rev = Some(self.render_revision);
            }
        }
        let canvas_frame = egui::Frame::new()
            .fill(p.canvas_bg)
            .inner_margin(egui::Margin::same(14));
        let mut mutations = Vec::new();
        let busy = !self.rt.is_available();
        egui::CentralPanel::default()
            .frame(canvas_frame)
            .show(ctx, |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    combat::draw_combat_dashboard(
                        ctx,
                        ui,
                        p,
                        &self.combat_snapshot,
                        &mut self.combat_state,
                        &mut mutations,
                    );
                });
            });
        for m in mutations {
            match m {
                combat::SheetMutation::AdjustNumericField {
                    field,
                    delta,
                    min,
                    max_field,
                    blank_default_from_field,
                } => {
                    self.start_standard_action(
                        move |rt| {
                            let read_raw = |rt: &Runtime, name: &str| -> Result<String> {
                                let q = serde_json::to_string(name)?;
                                let val = rt.eval(&format!(
                                    "(function(){{var f=getField({q});return f?String(f.valueAsString||''):'';}})()"
                                ))?;
                                Ok(val.as_str().unwrap_or("").trim().to_string())
                            };
                            let raw = read_raw(rt, &field)?;
                            let cur = if raw.is_empty() {
                                if let Some(df) = &blank_default_from_field {
                                    let draw = read_raw(rt, df)?;
                                    crate::combat::parse_signed_int(&draw).unwrap_or(0)
                                } else {
                                    0
                                }
                            } else {
                                crate::combat::parse_signed_int(&raw).ok_or_else(|| {
                                    anyhow::anyhow!("Field '{field}' has non-numeric value '{raw}'")
                                })?
                            };
                            let mut next = cur.saturating_add(delta).max(min);
                            if let Some(mf) = &max_field {
                                let mraw = read_raw(rt, mf)?;
                                if let Some(max_val) = crate::combat::parse_signed_int(&mraw) {
                                    if max_val > 0 {
                                        next = next.min(max_val);
                                    }
                                }
                            }
                            rt.user_edit(&field, &json!(next.to_string())).map(|_| ())
                        },
                        true,
                    );
                }
                combat::SheetMutation::CopyField {
                    from_field,
                    to_field,
                } => {
                    self.start_standard_action(
                        move |rt| {
                            let q = serde_json::to_string(&from_field)?;
                            let val = rt.eval(&format!(
                                "(function(){{var f=getField({q});return f?String(f.valueAsString||''):'';}})()"
                            ))?;
                            let s = val.as_str().unwrap_or("").trim().to_string();
                            if !s.is_empty() {
                                rt.user_edit(&to_field, &json!(s)).map(|_| ())
                            } else {
                                Ok(())
                            }
                        },
                        true,
                    );
                }
                combat::SheetMutation::ActivateField {
                    field,
                    widget_index,
                } => {
                    self.start_standard_action(
                        move |rt| {
                            rt.eval(&format!(
                                "__host.activate({},{widget_index},{{}})",
                                serde_json::to_string(&field).unwrap()
                            ))
                            .map(|_| ())
                        },
                        true,
                    );
                }
                combat::SheetMutation::RunCommand { action } => {
                    let script = match action {
                        "short_rest" => "if(typeof resetLimFeaUsed==='function')resetLimFeaUsed('short rest');calculateNow();",
                        "long_rest" => "if(typeof resetLimFeaUsed==='function')resetLimFeaUsed('long rest');var hm=getField('HP Max'),hc=getField('HP Current');if(hm&&hc&&hm.valueAsString)hc.value=hm.valueAsString;calculateNow();",
                        _ => "",
                    };
                    if !script.is_empty() {
                        self.start_standard_action(move |rt| rt.command(script).map(|_| ()), true);
                    }
                }
                combat::SheetMutation::CopyText { text } => {
                    ctx.copy_text(text);
                    self.status = "Copied combat breakdown to clipboard".into();
                    self.status_is_error = false;
                }
            }
        }
    }

    fn draw_canvas(&mut self, ctx: &egui::Context, p: &Palette) {
        let canvas_frame = egui::Frame::new()
            .fill(p.canvas_bg)
            .inner_margin(egui::Margin::symmetric(8, 0));
        egui::CentralPanel::default()
            .frame(canvas_frame)
            .show(ctx, |ui| {
                // Support crisp Ctrl+Scroll wheel & pinch zooming when pointer is over the sheet canvas.
                // Read raw MouseWheel events while Ctrl/Cmd is held so each wheel notch applies
                // immediately without egui's multi-frame smooth-scroll lag; use Event::Zoom for pinch.
                let modal_open =
                    !self.dialog_stack.is_empty() || self.save_modal_open || self.confirm_close;
                if !modal_open && ui.rect_contains_pointer(ui.max_rect()) {
                    let zoom_factor = ctx.input(|i| {
                        let mut factor = 1.0_f32;
                        let ctrl_held = i.modifiers.ctrl || i.modifiers.command;
                        let mut saw_wheel = false;
                        if ctrl_held {
                            for ev in &i.events {
                                if let egui::Event::MouseWheel { unit, delta, .. } = ev {
                                    if delta.y.abs() > 0.0 {
                                        saw_wheel = true;
                                        let step = match unit {
                                            egui::MouseWheelUnit::Point => 1.002_f32.powf(delta.y),
                                            egui::MouseWheelUnit::Line => 1.04_f32.powf(delta.y),
                                            egui::MouseWheelUnit::Page => 1.10_f32.powf(delta.y),
                                        };
                                        factor *= step;
                                    }
                                }
                            }
                        }
                        if !saw_wheel {
                            for ev in &i.events {
                                if let egui::Event::Zoom(z) = ev {
                                    factor *= *z;
                                }
                            }
                        }
                        factor
                    });
                    if (zoom_factor - 1.0).abs() > 0.001 {
                        self.zoom.zoom_by(zoom_factor);
                        self.mark_zoom_changed(ctx);
                    }
                }

                let avail = ui.available_size();
                let current_aspect = self
                    .page_textures
                    .get(&self.page)
                    .map(|entry| {
                        let s = entry.texture.size_vec2();
                        if s.x > 0.0 {
                            s.y / s.x
                        } else {
                            1.294
                        }
                    })
                    .or_else(|| self.page_aspects.get(&self.page).copied())
                    .unwrap_or(1.294);
                let target_px = self.zoom.render_pixel_width_for_viewport(
                    avail,
                    current_aspect,
                    ctx.pixels_per_point(),
                );
                let display_w = self.zoom.display_width_for_viewport(avail, current_aspect);
                let zoom_settling = self
                    .zoom_changed_at
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(110));
                if zoom_settling {
                    ctx.request_repaint_after(Duration::from_millis(16));
                } else {
                    self.zoom_changed_at = None;
                }
                let page_count = self.cache.page_count.max(1);
                let runtime_highlight_fill = self.ensure_runtime_highlight();
                self.page_frame_tick = self.page_frame_tick.wrapping_add(1);
                let tick = self.page_frame_tick;

                let mut projected_bytes: Option<Arc<Vec<u8>>> = None;
                let mut most_visible_page = self.page.clamp(0, page_count - 1);
                let mut best_overlap: f32 = 0.0;
                let mut clicked_activation: Option<(String, Value, i32, Value)> = None;
                let mut clicked_outside_editor = false;
                let mut active_editor_rect: Option<egui::Rect> = None;
                let mut active_dropdown_rect: Option<egui::Rect> = None;
                let mut in_place_action: Option<InPlaceAction> = None;
                let jumped_this_frame = self.scroll_to_page.is_some();

                egui::ScrollArea::both()
                    .id_salt("pdf-canvas-scroll")
                    .scroll_source(egui::scroll_area::ScrollSource {
                        scroll_bar: true,
                        drag: false,
                        mouse_wheel: true,
                    })
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        if self.pending_scroll_delta != egui::Vec2::ZERO {
                            ui.scroll_with_delta(-self.pending_scroll_delta);
                            self.pending_scroll_delta = egui::Vec2::ZERO;
                        }
                        let page_gap = 16.0_f32;
                        let content_min_w = (display_w + 4.0).max(viewport.width());
                        ui.set_min_width(content_min_w);

                        for p_idx in 0..page_count {
                            let aspect = self
                                .page_textures
                                .get(&p_idx)
                                .map(|entry| {
                                    let s = entry.texture.size_vec2();
                                    if s.x > 0.0 {
                                        s.y / s.x
                                    } else {
                                        1.294
                                    }
                                })
                                .or_else(|| self.page_aspects.get(&p_idx).copied())
                                .unwrap_or(1.294);
                            let img_size = egui::vec2(display_w, display_w * aspect);
                            let slot_h = img_size.y + 2.0;

                            let cur_y = ui.cursor().top() - ui.min_rect().top();
                            let slot_top = cur_y;
                            let slot_bottom = cur_y + slot_h;
                            let in_view = slot_bottom >= viewport.top() - 160.0
                                && slot_top <= viewport.bottom() + 160.0;
                            let overlap = (slot_bottom.min(viewport.bottom())
                                - slot_top.max(viewport.top()))
                            .max(0.0);
                            if overlap > best_overlap + 0.5
                                || ((overlap - best_overlap).abs() <= 0.5 && p_idx == self.page)
                            {
                                best_overlap = overlap;
                                most_visible_page = p_idx;
                            }

                            let scroll_target = self.scroll_to_page == Some(p_idx);
                            if in_view || scroll_target {
                                let need_render = self.rt.is_available()
                                    && match self.page_textures.get(&p_idx) {
                                        Some(entry) => {
                                            entry.rev != self.render_revision
                                                || (!zoom_settling && entry.width_px != target_px)
                                        }
                                        None => true,
                                    };
                                if need_render {
                                    if projected_bytes.is_none() {
                                        let pdf = Arc::clone(&self.pdf);
                                        let rev = self.render_revision;
                                        let mut cache = std::mem::take(&mut self.cache);
                                        match self.rt.call(move |rt| {
                                            let bytes = cache.projected_bytes(rt, &pdf, rev);
                                            (cache, bytes)
                                        }) {
                                            Ok((next_cache, Ok(bytes))) => {
                                                self.cache = next_cache;
                                                projected_bytes = Some(bytes);
                                            }
                                            Ok((next_cache, Err(e))) => {
                                                self.cache = next_cache;
                                                self.status = format!("Render failed: {e:#}");
                                                self.status_is_error = true;
                                            }
                                            Err(e) => {
                                                self.status = format!("Render failed: {e:#}");
                                                self.status_is_error = true;
                                            }
                                        }
                                    }
                                    if let Some(bytes) = &projected_bytes {
                                        match self.renderer.render(bytes, p_idx, target_px) {
                                            Ok((w, h, pixels)) => {
                                                let tex = ctx.load_texture(
                                                    format!("PDF page {p_idx}"),
                                                    ColorImage::from_rgba_unmultiplied(
                                                        [w, h],
                                                        &pixels,
                                                    ),
                                                    egui::TextureOptions::LINEAR,
                                                );
                                                let ps = self.renderer.page_size.get();
                                                if w > 0 {
                                                    self.page_aspects
                                                        .insert(p_idx, h as f32 / w as f32);
                                                }
                                                self.page_textures.insert(
                                                    p_idx,
                                                    CachedPageTexture {
                                                        texture: tex,
                                                        page_size: ps,
                                                        width_px: target_px,
                                                        rev: self.render_revision,
                                                        last_used: tick,
                                                    },
                                                );
                                            }
                                            Err(e) => {
                                                self.status = format!("Render failed: {e:#}");
                                                self.status_is_error = true;
                                            }
                                        }
                                    }
                                } else if let Some(entry) = self.page_textures.get_mut(&p_idx) {
                                    entry.last_used = tick;
                                }

                                let widgets = self.ensure_page_widgets_for(p_idx);
                                let tex_info = self.page_textures.get(&p_idx).map(|entry| {
                                    let ts = entry.texture.size_vec2();
                                    let a = if ts.x > 0.0 { ts.y / ts.x } else { 1.294 };
                                    (
                                        entry.texture.id(),
                                        egui::vec2(display_w, display_w * a),
                                        entry.page_size,
                                    )
                                });

                                let inner_resp = ui.vertical_centered(|ui| {
                                    if let Some((tex_id, draw_size, page_size)) = tex_info {
                                        let page_frame = egui::Frame::new()
                                            .fill(egui::Color32::WHITE)
                                            .shadow(p.page_shadow)
                                            .stroke(egui::Stroke::new(1.0_f32, p.card_stroke));
                                        let response = ui
                                            .allocate_ui_with_layout(
                                                draw_size,
                                                egui::Layout::top_down(egui::Align::Center),
                                                |ui| {
                                                    page_frame
                                                        .show(ui, |ui| {
                                                            ui.add(
                                                                egui::Image::new((
                                                                    tex_id, draw_size,
                                                                ))
                                                                .sense(egui::Sense::CLICK),
                                                            )
                                                        })
                                                        .inner
                                                },
                                            )
                                            .inner;
                                        // Acrobat runtimeHighlightColor tint over editable form fields
                                        if let Some(hl_fill) = runtime_highlight_fill {
                                            let painter = ui.painter();
                                            for w in widgets.iter() {
                                                let readonly =
                                                    w["readonly"].as_bool().unwrap_or(false);
                                                let kind = w["type"].as_str().unwrap_or("");
                                                if readonly
                                                    || !matches!(
                                                        kind,
                                                        "text"
                                                            | "combobox"
                                                            | "listbox"
                                                            | "checkbox"
                                                            | "radiobutton"
                                                    )
                                                {
                                                    continue;
                                                }
                                                if let Some(rect) =
                                                    w["rect"].as_array().and_then(|r| {
                                                        pdf_rect_to_screen(
                                                            r,
                                                            page_size,
                                                            response.rect,
                                                        )
                                                    })
                                                {
                                                    painter.rect_filled(
                                                        rect,
                                                        egui::CornerRadius::same(1),
                                                        hl_fill,
                                                    );
                                                }
                                            }
                                        }

                                        // In-place WYSIWYG field editor over the active widget rect
                                        let mut page_editor_rect: Option<egui::Rect> = None;
                                        if self.active_field_editor_open
                                            && self.editor.can_edit()
                                            && active_editor_rect.is_none()
                                            && self.active_editor_page.is_none_or(|ep| ep == p_idx)
                                        {
                                            let active_widget = match self.active_widget_index {
                                                Some(idx) => widgets.iter().find(|w| {
                                                    w["name"].as_str()
                                                        == Some(self.editor.name.as_str())
                                                        && w["index"].as_u64() == Some(idx as u64)
                                                }),
                                                None => widgets.iter().find(|w| {
                                                    w["name"].as_str()
                                                        == Some(self.editor.name.as_str())
                                                }),
                                            };
                                            if let Some(w) = active_widget {
                                                if let Some(rect) =
                                                    w["rect"].as_array().and_then(|r| {
                                                        pdf_rect_to_screen(
                                                            r,
                                                            page_size,
                                                            response.rect,
                                                        )
                                                    })
                                                {
                                                    let scale = if page_size.0 > 0.0 {
                                                        response.rect.width() / page_size.0
                                                    } else {
                                                        1.0
                                                    };
                                                    let (ed_rect, dd_rect, act) = self
                                                        .draw_in_place_field_editor(
                                                            ui, p, p_idx, rect, scale,
                                                        );
                                                    page_editor_rect = Some(ed_rect);
                                                    active_editor_rect = Some(ed_rect);
                                                    if dd_rect.is_some() {
                                                        active_dropdown_rect = dd_rect;
                                                    }
                                                    if act.is_some() {
                                                        in_place_action = act;
                                                    }
                                                }
                                            }
                                        }

                                        // Hover readout + subtle highlight
                                        if let Some(hover_pos) = response.hover_pos() {
                                            let over_active_editor = page_editor_rect
                                                .is_some_and(|r| r.contains(hover_pos))
                                                || active_dropdown_rect
                                                    .is_some_and(|r| r.contains(hover_pos));
                                            let (pw, ph) = page_size;
                                            if !over_active_editor && pw > 0.0 && ph > 0.0 {
                                                let x = (hover_pos.x - response.rect.left())
                                                    / response.rect.width()
                                                    * pw;
                                                let y = ph
                                                    - (hover_pos.y - response.rect.top())
                                                        / response.rect.height()
                                                        * ph;
                                                if let Some(hit) = page_widget_hit(&widgets, x, y) {
                                                    let htype = hit["type"]
                                                        .as_str()
                                                        .unwrap_or("field")
                                                        .to_owned();
                                                    let hro =
                                                        hit["readonly"].as_bool().unwrap_or(false);
                                                    if let Some(rect) =
                                                        hit["rect"].as_array().and_then(|r| {
                                                            pdf_rect_to_screen(
                                                                r,
                                                                page_size,
                                                                response.rect,
                                                            )
                                                        })
                                                    {
                                                        ui.painter().rect(
                                                            rect,
                                                            egui::CornerRadius::same(2),
                                                            p.widget_hover_fill,
                                                            egui::Stroke::new(
                                                                1.25_f32,
                                                                p.widget_hover_stroke,
                                                            ),
                                                            egui::StrokeKind::Outside,
                                                        );
                                                    }
                                                    if !hro {
                                                        ctx.set_cursor_icon(if htype == "text" {
                                                            egui::CursorIcon::Text
                                                        } else {
                                                            egui::CursorIcon::PointingHand
                                                        });
                                                    }
                                                }
                                            }
                                        }

                                        if response.clicked() && self.rt.is_available() {
                                            if let Some((pos, modifiers)) = ctx.input(|input| {
                                                activation_input(&input.events, response.rect)
                                            }) {
                                                let inside_editor = page_editor_rect
                                                    .is_some_and(|r| r.contains(pos))
                                                    || active_dropdown_rect
                                                        .is_some_and(|r| r.contains(pos));
                                                if !inside_editor {
                                                    let (width, height) = page_size;
                                                    let x = (pos.x - response.rect.left())
                                                        / response.rect.width()
                                                        * width;
                                                    let y = height
                                                        - (pos.y - response.rect.top())
                                                            / response.rect.height()
                                                            * height;
                                                    if let Some(w) = page_widget_hit(&widgets, x, y)
                                                    {
                                                        let target_name = w["name"]
                                                            .as_str()
                                                            .unwrap_or("")
                                                            .to_owned();
                                                        clicked_activation = Some((
                                                            target_name,
                                                            w["index"].clone(),
                                                            p_idx,
                                                            modifiers,
                                                        ));
                                                    } else if self.active_field_editor_open {
                                                        clicked_outside_editor = true;
                                                    }
                                                }
                                            }
                                        }
                                        response
                                    } else {
                                        let (_, resp) =
                                            ui.allocate_exact_size(img_size, egui::Sense::hover());
                                        resp
                                    }
                                });
                                if scroll_target {
                                    inner_resp.inner.scroll_to_me(Some(egui::Align::TOP));
                                    self.scroll_to_page = None;
                                }
                            } else {
                                ui.vertical_centered(|ui| {
                                    ui.allocate_exact_size(
                                        egui::vec2(display_w, slot_h),
                                        egui::Sense::hover(),
                                    );
                                });
                            }

                            if p_idx + 1 < page_count {
                                ui.add_space(page_gap);
                            }
                        }
                    });

                // Evict textures beyond 8 pages, preferring stale widths before current-width LRU.
                while self.page_textures.len() > 8 {
                    if let Some((&oldest_key, _)) = self
                        .page_textures
                        .iter()
                        .min_by_key(|(_, entry)| (entry.width_px == target_px, entry.last_used))
                    {
                        self.page_textures.remove(&oldest_key);
                    } else {
                        break;
                    }
                }

                // Sync current page indicator with scroll position when not programmatically jumping.
                if !jumped_this_frame
                    && self.scroll_to_page.is_none()
                    && most_visible_page != self.page
                {
                    self.page = most_visible_page;
                    self.last_js_page = most_visible_page;
                    self.page_jump_buf = (most_visible_page + 1).to_string();
                    if self.rt.is_available() {
                        let p_num = most_visible_page;
                        let _ = self.rt.call(move |rt| rt.eval(&format!("pageNum={p_num}")));
                    }
                }

                if let Some(action) = in_place_action {
                    match action {
                        InPlaceAction::SelectChoice(exp) => {
                            self.commit_choice(&exp, true);
                        }
                        InPlaceAction::CommitText { close } => {
                            if self.editor.dirty {
                                self.commit_editor(close);
                            } else if close {
                                self.active_field_editor_open = false;
                                self.active_widget_index = None;
                                self.active_editor_page = None;
                            }
                        }
                    }
                } else if let Some((target_name, widget_index, clicked_page, modifiers)) =
                    clicked_activation
                {
                    // Clicking the PDF's "Show extra features" button toggles the floating
                    // MPMB Tools window for this session without overwriting saved layout prefs.
                    if target_name == "Show Buttons" {
                        self.layout.tools_bar_position =
                            if self.layout.tools_bar_position == ToolsBarPosition::Popout {
                                ToolsBarPosition::Hidden
                            } else {
                                ToolsBarPosition::Popout
                            };
                    }
                    self.page = clicked_page;
                    self.last_js_page = clicked_page;
                    self.page_jump_buf = (clicked_page + 1).to_string();
                    let target_widget_idx = widget_index.as_u64().map(|i| i as usize);
                    let draft = self.pending_draft();
                    self.rt.start_action(move |rt| {
                        let mut committed_draft = false;
                        if let Some((field, val)) = draft {
                            if let Err(err) = rt.user_edit(&field, &json!(val)) {
                                return ActionCompletion::Standard {
                                    result: Err(err),
                                    committed_draft: false,
                                    select_field: None,
                                    refresh_combat: false,
                                    reveal_canvas_editor: false,
                                    close_canvas_editor: false,
                                    target_editor_location: None,
                                    mark_unsaved: false,
                                    target_page: None,
                                };
                            }
                            committed_draft = true;
                        }
                        let result = (|| -> Result<()> {
                            let name = serde_json::to_string(&target_name)?;
                            rt.eval(&format!(
                                "__host.activate({name},{widget_index},{modifiers})"
                            ))?;
                            Ok(())
                        })();
                        ActionCompletion::Standard {
                            result,
                            committed_draft,
                            select_field: Some(target_name),
                            refresh_combat: false,
                            reveal_canvas_editor: true,
                            close_canvas_editor: false,
                            target_editor_location: Some((target_widget_idx, Some(clicked_page))),
                            mark_unsaved: committed_draft,
                            target_page: None,
                        }
                    });
                } else if self.rt.is_available()
                    && !self.menu_nav.open
                    && (clicked_outside_editor
                        || (self.active_field_editor_open
                            && !modal_open
                            && ui.rect_contains_pointer(ui.max_rect())
                            && ctx.input(|i| {
                                i.pointer.primary_clicked()
                                    && i.pointer.interact_pos().is_some_and(|pos| {
                                        !active_editor_rect.is_some_and(|r| r.contains(pos))
                                            && !active_dropdown_rect
                                                .is_some_and(|r| r.contains(pos))
                                    })
                            })))
                {
                    if self.editor.dirty {
                        self.commit_editor(true);
                    } else {
                        self.active_field_editor_open = false;
                        self.active_widget_index = None;
                        self.active_editor_page = None;
                    }
                }
            });
    }

    fn draw_status_bar(&mut self, ctx: &egui::Context, p: &Palette, page_count: i32) {
        let bar_frame = egui::Frame::new()
            .fill(p.toolbar_bg)
            .inner_margin(egui::Margin::symmetric(10, 4))
            .stroke(egui::Stroke::new(1.0_f32, p.card_stroke));
        egui::TopBottomPanel::bottom("status_bar")
            .frame(bar_frame)
            .show(ctx, |ui| {
                ui.visuals_mut().button_frame = false;
                ui.horizontal(|ui| {
                    let status_text = if self.status_is_error {
                        Some((Some(theme::StatusKind::Error), self.status.as_str()))
                    } else if !self.dialog_stack.is_empty() {
                        Some((
                            None,
                            "Dialog open — complete or close the dialog to continue",
                        ))
                    } else if self.rt.is_busy() {
                        Some((None, "Working…"))
                    } else if !self.status.is_empty()
                        && self.status != "Ready"
                        && self.status != "Completed"
                    {
                        Some((Some(theme::StatusKind::Ok), self.status.as_str()))
                    } else {
                        None
                    };
                    if let Some((kind, text)) = status_text {
                        if let Some(kind) = kind {
                            theme::status_indicator(ui, p, kind);
                        }
                        ui.add(
                            egui::Label::new(egui::RichText::new(text).small().color(
                                if self.status_is_error {
                                    p.err
                                } else {
                                    p.text_secondary
                                },
                            ))
                            .truncate(),
                        )
                        .on_hover_text(text);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if !self.combat_open {
                            let pct_int = self.zoom.percent().round() as i32;
                            let is_fit = self.zoom.is_fit_width();
                            let zoom_hint = if is_fit {
                                "Fitted to page — click for 100% (Ctrl+1)"
                            } else {
                                "Click to fit page in window (Ctrl+0) · Ctrl+1 for 100%"
                            };
                            let zoom_btn = ui
                                .add(egui::Button::new(
                                    egui::RichText::new(format!("{pct_int}%"))
                                        .small()
                                        .monospace(),
                                ))
                                .on_hover_text(zoom_hint);
                            theme::paint_focus_ring(ui, &zoom_btn, p);
                            if zoom_btn.clicked() {
                                if is_fit {
                                    self.zoom.set_100();
                                } else {
                                    self.zoom.set_fit_width();
                                }
                                self.apply_zoom_immediately(ctx);
                            }
                            // Clickable + / − step controls (Sense::CLICK without FOCUSABLE so
                            // they aren't redundant Tab stops; the slider itself handles ←/→ zoom).
                            let plus_resp = ui
                                .add(
                                    egui::Label::new(egui::RichText::new(" + ").small().strong())
                                        .sense(egui::Sense::CLICK),
                                )
                                .on_hover_text("Zoom in 5% (Ctrl+=)");
                            if plus_resp.hovered() {
                                ui.painter().rect_filled(
                                    plus_resp.rect,
                                    egui::CornerRadius::same(theme::units::CORNER_RADIUS),
                                    p.accent_soft,
                                );
                            }
                            if plus_resp.clicked() {
                                self.zoom.zoom_in();
                                self.apply_zoom_immediately(ctx);
                            }
                            let mut pct = self.zoom.percent();
                            ui.spacing_mut().slider_width = 120.0;
                            let slider = ui
                                .add(
                                    egui::Slider::new(&mut pct, 50.0..=250.0)
                                        .show_value(false)
                                        .drag_value_speed(0.25),
                                )
                                .on_hover_text("Drag, scroll, or use ←/→ when focused to zoom");
                            theme::paint_focus_ring(ui, &slider, p);
                            if slider.changed() {
                                self.zoom.set_manual(pct / 100.0);
                                if slider.dragged() {
                                    self.mark_zoom_changed(ctx);
                                } else {
                                    self.apply_zoom_immediately(ctx);
                                }
                            } else if slider.drag_stopped() {
                                self.apply_zoom_immediately(ctx);
                            } else if slider.hovered() {
                                let wheel_factor = ctx.input(|i| {
                                    let mut factor = 1.0_f32;
                                    for ev in &i.events {
                                        if let egui::Event::MouseWheel { unit, delta, .. } = ev {
                                            if delta.y.abs() > 0.0 {
                                                let step = match unit {
                                                    egui::MouseWheelUnit::Point => {
                                                        1.002_f32.powf(delta.y)
                                                    }
                                                    egui::MouseWheelUnit::Line => {
                                                        1.04_f32.powf(delta.y)
                                                    }
                                                    egui::MouseWheelUnit::Page => {
                                                        1.10_f32.powf(delta.y)
                                                    }
                                                };
                                                factor *= step;
                                            }
                                        }
                                    }
                                    factor
                                });
                                if (wheel_factor - 1.0).abs() > 0.001 {
                                    self.zoom.zoom_by(wheel_factor);
                                    self.mark_zoom_changed(ctx);
                                }
                            }
                            let minus_resp = ui
                                .add(
                                    egui::Label::new(egui::RichText::new(" − ").small().strong())
                                        .sense(egui::Sense::CLICK),
                                )
                                .on_hover_text("Zoom out 5% (Ctrl+-)");
                            if minus_resp.hovered() {
                                ui.painter().rect_filled(
                                    minus_resp.rect,
                                    egui::CornerRadius::same(theme::units::CORNER_RADIUS),
                                    p.accent_soft,
                                );
                            }
                            if minus_resp.clicked() {
                                self.zoom.zoom_out();
                                self.apply_zoom_immediately(ctx);
                            }
                            ui.separator();
                            ui.label(
                                egui::RichText::new(format!(
                                    "Page {}/{}",
                                    self.page + 1,
                                    page_count
                                ))
                                .small()
                                .color(p.text_muted),
                            );
                        }
                    });
                });
            });
    }
}

fn query_runtime_state(rt: &Runtime) -> (Option<u64>, Option<bool>) {
    let rev = rt.eval("__host.revision").ok().and_then(|v| v.as_u64());
    let js_dirty = rt.eval("!!dirty").ok().and_then(|v| v.as_bool());
    (rev, js_dirty)
}

fn sync_runtime_dirty(
    render_revision: &mut u64,
    last_js_dirty: &mut bool,
    next_revision: Option<u64>,
    next_js_dirty: Option<bool>,
    unsaved: &mut bool,
) -> bool {
    let rev_changed = match next_revision {
        Some(rev) if rev != *render_revision => {
            *render_revision = rev;
            true
        }
        Some(_) => false,
        None => true,
    };
    let dirty_raised = match next_js_dirty {
        Some(dirty) => {
            let raised = !*last_js_dirty && dirty;
            *last_js_dirty = dirty;
            raised
        }
        None => true,
    };
    if rev_changed || dirty_raised {
        *unsaved = true;
        true
    } else {
        false
    }
}

#[cfg(test)]
fn sync_revision_state(render_revision: &mut u64, next_revision: u64, unsaved: &mut bool) -> bool {
    let mut dummy_dirty = false;
    sync_runtime_dirty(
        render_revision,
        &mut dummy_dirty,
        Some(next_revision),
        Some(false),
        unsaved,
    )
}

static ACTIVE_THEME: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
fn set_active_theme(mode: ThemeMode) {
    ACTIVE_THEME.store(
        match mode {
            ThemeMode::Dark => 0,
            ThemeMode::Light => 1,
        },
        std::sync::atomic::Ordering::Relaxed,
    );
}
fn active_theme_env() -> &'static str {
    if ACTIVE_THEME.load(std::sync::atomic::Ordering::Relaxed) == 1 {
        ThemeMode::Light.as_env()
    } else {
        ThemeMode::Dark.as_env()
    }
}

impl eframe::App for Reader {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.bridge.attach_context(ctx);
        let palette = if self.theme_applied != Some(self.theme_mode) {
            self.theme_applied = Some(self.theme_mode);
            set_active_theme(self.theme_mode);
            theme::apply(ctx, self.theme_mode)
        } else {
            Palette::for_mode(self.theme_mode)
        };

        self.poll_dialog_events();
        self.finish_pending_action(ctx);

        // A script may commit edits and then fail. Reconcile the live document
        // before resolving a deferred close, preserving any action error.
        let mut timers_due = false;
        if self.rt.is_available() {
            let (next_rev, next_js_dirty, next_page, due) = self
                .rt
                .call(|rt| {
                    let (rev, dirty) = query_runtime_state(rt);
                    let frame = rt
                        .eval("[pageNum, __host.desktopTimersDue()]")
                        .unwrap_or(Value::Null);
                    (rev, dirty, frame[0].as_i64(), frame[1] == true)
                })
                .unwrap_or((None, None, None, false));
            timers_due = due;
            if sync_runtime_dirty(
                &mut self.render_revision,
                &mut self.last_js_dirty,
                next_rev,
                next_js_dirty,
                &mut self.unsaved,
            ) {
                self.cache.invalidate_all();
                self.combat_snapshot_rev = None;
                self.cached_metadata_rev = None;
                if !self.editor.dirty {
                    let _ = self.refresh_editor();
                }
                self.page_textures.clear();
                self.page_widgets_cache.clear();
            }
            if self.cached_metadata_rev != Some(self.render_revision) {
                let prev_pages = self.cache.page_count;
                let pdf = Arc::clone(&self.pdf);
                let rev = self.render_revision;
                let mut cache = std::mem::take(&mut self.cache);
                if let Ok(next_cache) = self.rt.call(move |rt| {
                    cache.ensure_metadata(rt, &pdf, rev);
                    cache
                }) {
                    if next_cache.page_count != prev_pages {
                        self.page_aspects.clear();
                    }
                    self.cache = next_cache;
                    self.cached_metadata_rev = Some(rev);
                }
            }
            let page_count = self.cache.page_count;
            if let Some(p) = next_page {
                let clamped = p.clamp(0, (page_count - 1).max(0) as i64) as i32;
                if clamped != self.last_js_page {
                    self.last_js_page = clamped;
                    self.page = clamped;
                    self.page_jump_buf = (clamped + 1).to_string();
                    self.scroll_to_page = Some(clamped);
                }
            }
        }
        if self.pending_close && !self.rt.is_busy() {
            self.pending_close = false;
            if self.unsaved || self.editor.dirty || self.save_error.is_some() {
                self.open_confirm_close();
            } else {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }

        // Dismissal must not pass shortcuts through to the reader in this frame.
        let modal_at_start = self.confirm_close
            || self.save_modal_open
            || !self.dialog_stack.is_empty()
            || !self.rt.is_available();
        if self.confirm_close && self.dialog_stack.is_empty() {
            let busy = self.rt.is_busy();
            let opening_next = self.pending_open_path.is_some();
            let mut discard_and_open: Option<PathBuf> = None;
            let modal = egui::Modal::new("confirm-close".into()).show(ctx, |ui| {
                ui.set_width(448.0);
                if !busy && !self.rt.is_available() {
                    ui.heading("Close without saving?");
                    ui.label("The document worker stopped. Unsaved changes will be lost.");
                    if theme::destructive_button(ui, &palette, "Close without saving").clicked() {
                        if let Some(next_pdf) = self.pending_open_path.take() {
                            discard_and_open = Some(next_pdf);
                        } else {
                            self.allow_close = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                    if theme::secondary_button(ui, &palette, "Cancel").clicked() {
                        self.confirm_close = false;
                        self.pending_open_path = None;
                    }
                    return;
                }
                ui.heading("Save your changes?");
                let current_name = self
                    .current_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("the current PDF");
                ui.label(if opening_next {
                    format!("Save changes to {current_name} before opening another PDF?")
                } else {
                    format!("Save changes to {current_name} before closing?")
                });
                ui.add_space(10.0);
                let mut save_in_place_clicked = false;
                let mut open_save_as = false;
                ui.add_enabled_ui(!busy, |ui| {
                    ui.horizontal(|ui| {
                        let primary_label = if busy {
                            "Saving…"
                        } else if opening_next {
                            "Save and open"
                        } else {
                            "Save and close"
                        };
                        if theme::accent_button(ui, &palette, primary_label).clicked() {
                            save_in_place_clicked = true;
                        }
                        if theme::secondary_button(ui, &palette, "Save As…").clicked() {
                            open_save_as = true;
                        }
                        if theme::destructive_button(ui, &palette, "Discard changes").clicked() {
                            if let Some(next_pdf) = self.pending_open_path.take() {
                                discard_and_open = Some(next_pdf);
                            } else {
                                self.allow_close = true;
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        }
                        if theme::secondary_button(ui, &palette, "Cancel").clicked() {
                            self.confirm_close = false;
                            self.pending_open_path = None;
                            self.clear_save_error();
                        }
                    });
                });
                if save_in_place_clicked && !busy {
                    self.start_save_in_place(!opening_next);
                }
                if open_save_as && !busy {
                    self.pending_save_as = Some(!opening_next);
                }
                if let Some(error) = &self.save_error {
                    ui.add_space(4.0);
                    egui::Frame::new()
                        .fill(palette.err_bg)
                        .corner_radius(egui::CornerRadius::same(4))
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(error).color(palette.err));
                        });
                }
            });
            if let Some(next_pdf) = discard_and_open {
                self.confirm_close = false;
                self.switch_to_pdf(ctx, next_pdf);
            } else if modal.should_close() && !self.rt.is_busy() {
                self.confirm_close = false;
                self.pending_open_path = None;
                self.clear_save_error();
            }
        }
        if std::env::var_os("MPMB_UI_SMOKE_CONSOLE").is_some() {
            if let Some(dir) = self.smoke.clone() {
                if self.smoke_phase < 7 {
                    self.console_smoke(ctx, &dir);
                }
            }
        }
        if let Some(dir) = self
            .smoke
            .clone()
            .filter(|_| std::env::var_os("MPMB_UI_SMOKE_CONSOLE").is_none())
        {
            if !self.page_textures.is_empty() && self.smoke_phase == 0 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                self.smoke_phase = 1;
            }
            if self.smoke_phase == 1 && capture(ctx, &dir.join("reader.png")) {
                self.smoke_phase = 2;
            }
            if self.smoke_phase == 2 && self.rt.is_available() {
                let print_smoke = std::env::var_os("MPMB_UI_SMOKE_PRINT").is_some();
                let bookmark_smoke = std::env::var_os("MPMB_UI_SMOKE_BOOKMARK").is_some();
                self.smoke_phase = 20;
                self.rt.start_action(move |rt| {
                    let result = rt
                        .eval(if print_smoke {
                            "__host.command(\"Value('Print Remember','false!#TheListSeparator#!0,CSfront');PrintTheSheet()\")"
                        } else if bookmark_smoke {
                            "bookmarkRoot.children[0].execute();if(pageNum!==1||What('PC Name')!=='Native bookmark navigation')throw Error('Bookmark navigation failed')"
                        } else {
                            "__host.invokeMenu('ClassesButton')"
                        })
                        .map(|_| ());
                    let diagnostics = rt.diagnostics().unwrap_or(Value::Null);
                    ActionCompletion::Smoke {
                        result,
                        diagnostics,
                        print_smoke,
                    }
                });
            }
            if self.smoke_phase == 3
                && std::env::var_os("MPMB_UI_SMOKE_BOOKMARK").is_some()
                && !self.page_textures.is_empty()
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                self.smoke_phase = 4;
            }
            if self.smoke_phase == 4 && capture(ctx, &dir.join("bookmark-navigation.png")) {
                self.smoke_phase = 5;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        let page_count = self.cache.page_count;

        if !self.confirm_close
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Q))
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if !modal_at_start {
            self.handle_shortcuts(ctx, page_count);
        }
        self.draw_toolbar(ctx, &palette, page_count);
        self.draw_status_bar(ctx, &palette, page_count);
        self.draw_mpmb_tools_bar(ctx, &palette);
        self.draw_sidebar(ctx, &palette);
        if self.combat_open {
            self.draw_combat_panel(ctx, &palette);
        } else {
            self.draw_canvas(ctx, &palette);
        }
        self.draw_save_modal(ctx, &palette);
        self.draw_console(ctx);
        self.draw_active_dialog(ctx, &palette);
        // Dispatch queued Save / Save As / Tab navigation after canvas input so a
        // shortcut or toolbar click in the same frame as typed text includes it.
        if self.pending_save_in_place && !self.rt.is_busy() {
            self.pending_save_in_place = false;
            self.start_save_in_place(false);
        } else if let Some(close_after) = self.pending_save_as.filter(|_| !self.rt.is_busy()) {
            self.pending_save_as = None;
            self.trigger_save_as(close_after);
        } else if let Some((forward, pages)) =
            self.pending_step_field.filter(|_| !self.rt.is_busy())
        {
            self.pending_step_field = None;
            self.step_editable_field(forward, pages);
        }
        // Process this after text input so a close request in the same frame
        // as the final typed character cannot discard an uncommitted edit.
        if self.smoke.is_none()
            && !self.allow_close
            && ctx.input(|i| i.viewport().close_requested())
        {
            if self.rt.is_busy() || !self.dialog_stack.is_empty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.pending_close = true;
                self.cancel_active_dialogs();
            } else if self.unsaved || self.editor.dirty {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.open_confirm_close();
            }
        }
        // Dispatch callbacks only after this frame's input has been handled.
        if timers_due && self.rt.is_available() && !self.allow_close {
            self.rt.start_action(|rt| ActionCompletion::Timer {
                result: rt.advance(0),
            });
        }
        self.prev_frame_focused = ctx.memory(|m| m.focused());
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

// A separate native window handles synchronous Acrobat dialogs while the original JS
// call remains on its stack. Every control event returns to the original handler.
pub fn modal(request: &Value) -> Result<Value> {
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .arg("--dialog")
        .env("MPMB_THEME", active_theme_env())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(serde_json::to_string(request)?.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("native dialog process failed")
    };
    Ok(serde_json::from_slice(&out.stdout)?)
}
fn dialog_process() -> Result<()> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let data: Value = serde_json::from_str(&input)?;
    let app = Dialog::from_request(&data, ThemeMode::from_env());
    let result = Arc::clone(&app.result);
    let title = data["description"]["name"]
        .as_str()
        .unwrap_or("MPMB dialog")
        .to_owned();
    eframe::run_native(&title, dialog_options(), Box::new(|_| Ok(Box::new(app))))
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    println!("{}", result.lock().unwrap());
    Ok(())
}

impl Dialog {
    fn from_request(data: &Value, theme_mode: ThemeMode) -> Self {
        let values: BTreeMap<String, Value> = data["values"]
            .as_object()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let popup_options: BTreeMap<String, Value> = values
            .iter()
            .filter(|(_, v)| v.is_object())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        Self {
            description: data["description"].clone(),
            values,
            popup_options,
            enabled: data["enabled"].clone(),
            visible: data["visible"].clone(),
            red: data["red"].clone(),
            result: Arc::new(Mutex::new(json!({"result":"cancel"}))),
            images: BTreeMap::new(),
            capture_requested: false,
            focus: data["focus"].as_str().map(str::to_owned),
            focus_requested: false,
            edited_controls: BTreeSet::new(),
            alert_type: data["alert_type"].as_i64(),
            theme_mode,
            theme_applied: false,
            menu_search: String::new(),
            menu_search_focused: false,
            menu_highlight: 0,
            list_filters: BTreeMap::new(),
        }
    }

    fn apply_update(&mut self, data: &Value, theme_mode: ThemeMode) {
        let next_values: BTreeMap<String, Value> = data["values"]
            .as_object()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        self.images
            .retain(|k, _| next_values.contains_key(k) && self.values.get(k) == next_values.get(k));
        self.popup_options
            .retain(|k, _| next_values.contains_key(k));
        for (k, v) in &next_values {
            if v.is_object() {
                self.popup_options.insert(k.clone(), v.clone());
            }
        }
        if data["description"] != self.description
            || data["description"]["name"].as_str() == Some("MPMB menu")
        {
            self.menu_search.clear();
            self.menu_highlight = 0;
            self.menu_search_focused = false;
        }
        self.description = data["description"].clone();
        self.values = next_values;
        self.enabled = data["enabled"].clone();
        self.visible = data["visible"].clone();
        self.red = data["red"].clone();
        self.alert_type = data["alert_type"].as_i64();
        self.theme_mode = theme_mode;
        let next_focus = data["focus"].as_str().map(str::to_owned);
        if next_focus != self.focus {
            self.focus = next_focus;
            self.focus_requested = false;
        }
        self.edited_controls.clear();
        *self.result.lock().unwrap() = json!({"result":"cancel"});
    }

    fn has_active_menu_search(&self) -> bool {
        self.description["name"].as_str() == Some("MPMB menu")
            && !self.menu_search.trim().is_empty()
    }
}
struct Dialog {
    description: Value,
    values: BTreeMap<String, Value>,
    popup_options: BTreeMap<String, Value>,
    enabled: Value,
    visible: Value,
    red: Value,
    result: Arc<Mutex<Value>>,
    images: BTreeMap<String, egui::TextureHandle>,
    capture_requested: bool,
    focus: Option<String>,
    focus_requested: bool,
    edited_controls: BTreeSet<String>,
    alert_type: Option<i64>,
    theme_mode: ThemeMode,
    theme_applied: bool,
    menu_search: String,
    menu_search_focused: bool,
    menu_highlight: usize,
    list_filters: BTreeMap<String, String>,
}

struct MenuLeafItem {
    id: String,
    label: String,
    breadcrumb: String,
    enabled: bool,
}

fn collect_menu_leaf_items(
    e: &Value,
    enabled_map: &Value,
    parent_enabled: bool,
    path: &mut Vec<String>,
    out: &mut Vec<MenuLeafItem>,
) {
    let id = e["item_id"].as_str().unwrap_or("");
    let kind = e["type"].as_str().unwrap_or("view");
    let is_enabled = parent_enabled && (id.is_empty() || enabled_map[id] != false);
    if kind == "button" && !id.is_empty() {
        let label = e["name"].as_str().unwrap_or("").to_owned();
        let breadcrumb = path.join(" › ");
        out.push(MenuLeafItem {
            id: id.to_owned(),
            label,
            breadcrumb,
            enabled: is_enabled,
        });
        return;
    }
    if let Some(children) = e["elements"].as_array() {
        let pushed = if kind == "cluster" {
            let name = e["name"].as_str().unwrap_or("").trim();
            if !name.is_empty() {
                path.push(name.to_owned());
                true
            } else {
                false
            }
        } else {
            false
        };
        for child in children {
            collect_menu_leaf_items(child, enabled_map, is_enabled, path, out);
        }
        if pushed {
            path.pop();
        }
    }
}

fn filter_menu_leaf_items<'a>(items: &'a [MenuLeafItem], query: &str) -> Vec<&'a MenuLeafItem> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return items.iter().collect();
    }
    let mut ranked: Vec<(u8, usize, &'a MenuLeafItem)> = items
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            let full = if item.breadcrumb.is_empty() {
                item.label.clone()
            } else {
                format!("{} {}", item.breadcrumb, item.label)
            };
            let label_rank = keyword_match_rank(&item.label, trimmed);
            let full_rank = keyword_match_rank(&full, trimmed).map(|r| r.saturating_add(1));
            let rank = match (label_rank, full_rank) {
                (Some(a), Some(b)) => a.min(b),
                (Some(a), None) => a,
                (None, Some(b)) => b,
                (None, None) => return None,
            };
            Some((rank, idx, item))
        })
        .collect();
    ranked.sort_by_key(|&(rank, idx, _)| (rank, idx));
    ranked.into_iter().map(|(_, _, item)| item).collect()
}
fn argb_image(value: &Value) -> Option<ColorImage> {
    let argb = value["argb"].as_str()?;
    let w = value["width"].as_u64()? as usize;
    let h = value["height"].as_u64()? as usize;
    if w == 0 || h == 0 || w > 1024 || h > 1024 || argb.len() != w * h * 8 {
        return None;
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for pixel in argb.as_bytes().as_chunks::<8>().0 {
        let n = u32::from_str_radix(std::str::from_utf8(pixel).ok()?, 16).ok()?;
        rgba.extend_from_slice(&[
            ((n >> 16) & 255) as u8,
            ((n >> 8) & 255) as u8,
            (n & 255) as u8,
            (n >> 24) as u8,
        ]);
    }
    Some(ColorImage::from_rgba_unmultiplied([w, h], &rgba))
}
fn option_min_order(value: &Value) -> i64 {
    if let Some(n) = value.as_i64() {
        return n.saturating_abs();
    }
    value
        .as_object()
        .and_then(|map| map.values().map(option_min_order).min())
        .unwrap_or(i64::MAX)
}
fn option_leaves(value: &Value, path: &mut Vec<String>, out: &mut Vec<(Vec<String>, i64)>) {
    if let Some(object) = value.as_object() {
        let mut entries: Vec<_> = object.iter().collect();
        entries.sort_by(|(ka, va), (kb, vb)| {
            option_min_order(va)
                .cmp(&option_min_order(vb))
                .then_with(|| ka.cmp(kb))
        });
        for (name, v) in entries {
            path.push(name.clone());
            if let Some(n) = v.as_i64() {
                out.push((path.clone(), n))
            } else if let Some(b) = v.as_bool() {
                out.push((path.clone(), if b { 1 } else { -1 }))
            } else {
                option_leaves(v, path, out)
            }
            path.pop();
        }
    }
}
fn select_option(value: &mut Value, path: &[String], multiple: bool) {
    fn clear(value: &mut Value) {
        if let Some(object) = value.as_object_mut() {
            for v in object.values_mut() {
                if let Some(n) = v.as_i64() {
                    *v = json!(-n.abs().max(1));
                } else if v.is_boolean() {
                    *v = json!(false);
                } else {
                    clear(v)
                }
            }
        }
    }
    if !multiple {
        clear(value)
    }
    let mut current = value;
    for key in path {
        current = &mut current[key];
    }
    if let Some(old_bool) = current.as_bool() {
        *current = json!(if multiple { !old_bool } else { true });
    } else {
        let old = current.as_i64().unwrap_or(-1);
        *current = json!(if multiple && old > 0 {
            -old
        } else {
            old.abs().max(1)
        });
    }
}
struct HoistedAction {
    element: Value,
    enabled: bool,
}

fn dialog_display_text(text: &str) -> String {
    let readable = readable_display_text(text);
    if readable.contains("&&") {
        readable.replace("&&", "&")
    } else {
        readable.into_owned()
    }
}

fn dialog_control_min_height(e: &Value, kind: &str) -> Option<f32> {
    let h = e["height"].as_f64()? as f32;
    if h <= 0.0 || h > 80.0 {
        return None;
    }
    match kind {
        "static_text" => {
            if e["wrap_name"].as_bool().unwrap_or(false) && h >= 28.0 {
                Some(h.max(50.0))
            } else if h >= 18.0 {
                Some(h.max(26.0))
            } else {
                Some(h)
            }
        }
        "edit_text"
            if !e["multiline"].as_bool().unwrap_or(false)
                && e["char_height"].as_i64().unwrap_or(1) <= 1 =>
        {
            Some(h.max(26.0))
        }
        "popup" | "button" | "check_box" | "radio" => Some(h.max(26.0)),
        _ => None,
    }
}

fn static_text_wrap_width(e: &Value, display: &str, wrap_budget: f32) -> Option<f32> {
    let cap = wrap_budget.max(220.0);
    let wraps = e["wrap_name"].as_bool().unwrap_or(false);
    if let Some(w) = e["width"].as_f64().filter(|w| *w > 0.0) {
        let min_w = if wraps { 48.0 } else { 120.0 };
        Some((w as f32).clamp(min_w, cap))
    } else if wraps {
        if let Some(cw) = e["char_width"].as_f64().filter(|cw| *cw > 0.0) {
            Some((cw as f32 * 6.8).clamp(58.0, cap))
        } else {
            Some(cap)
        }
    } else if display.chars().count() > 64 {
        Some(cap)
    } else {
        None
    }
}

impl Dialog {
    fn is_primary_action(&self, e: &Value) -> bool {
        let kind = e["type"].as_str().unwrap_or("view");
        let id = e["item_id"].as_str().unwrap_or("");
        matches!(kind, "ok" | "ok_cancel" | "ok_cancel_other")
            || (self.alert_type.is_some() && id == "__alert_actions")
    }

    fn collect_hoisted_actions(
        &self,
        e: &Value,
        parent_enabled: bool,
        out: &mut Vec<HoistedAction>,
    ) {
        let id = e["item_id"].as_str().unwrap_or("");
        if self.visible[id] == false || e["height"].as_i64().unwrap_or(0) < 0 {
            return;
        }
        let enabled = parent_enabled && self.enabled[id] != false;
        if self.is_primary_action(e) {
            out.push(HoistedAction {
                element: e.clone(),
                enabled,
            });
            return;
        }
        if let Some(children) = e["elements"].as_array() {
            for child in children {
                self.collect_hoisted_actions(child, enabled, out);
            }
        }
    }

    fn render_ok_buttons(
        &mut self,
        ui: &mut egui::Ui,
        p: Option<&Palette>,
        e: &Value,
    ) -> Option<Value> {
        let id = e["item_id"].as_str().unwrap_or("");
        let kind = e["type"].as_str().unwrap_or("ok");
        let wants_focus =
            !id.is_empty() && self.focus.as_deref() == Some(id) && !self.focus_requested;
        let mut reply = None;
        ui.horizontal_wrapped(|ui| {
            let ok_label = readable_display_text(e["ok_name"].as_str().unwrap_or("OK"));
            let ok_resp = if let Some(palette) = p {
                theme::accent_button(ui, palette, ok_label.as_ref())
            } else {
                ui.button(ok_label.as_ref())
            };
            if wants_focus {
                ok_resp.request_focus();
                self.focus_requested = true;
            }
            if ok_resp.clicked() {
                reply = Some(json!({"result":"ok"}));
            }
            if kind == "ok_cancel_other"
                && ui
                    .button(
                        readable_display_text(e["other_name"].as_str().unwrap_or("Other")).as_ref(),
                    )
                    .clicked()
            {
                reply = Some(json!({"result":"other"}));
            }
            if kind != "ok"
                && ui
                    .button(
                        readable_display_text(e["cancel_name"].as_str().unwrap_or("Cancel"))
                            .as_ref(),
                    )
                    .clicked()
            {
                reply = Some(json!({"result":"cancel"}));
            }
        });
        reply
    }

    fn render_footer(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        actions: &[HoistedAction],
    ) -> Option<Value> {
        let mut reply = None;
        ui.horizontal_wrapped(|ui| {
            for (idx, action) in actions.iter().enumerate() {
                ui.push_id(("footer-action", idx), |ui| {
                    ui.add_enabled_ui(action.enabled, |ui| {
                        let kind = action.element["type"].as_str().unwrap_or("view");
                        if matches!(kind, "ok" | "ok_cancel" | "ok_cancel_other") {
                            if let Some(r) = self.render_ok_buttons(ui, Some(p), &action.element) {
                                reply = Some(r);
                            }
                        } else if let Some(buttons) = action.element["elements"].as_array() {
                            for (bidx, btn) in buttons.iter().enumerate() {
                                let bid = btn["item_id"].as_str().unwrap_or("");
                                if self.visible[bid] == false {
                                    continue;
                                }
                                let b_enabled = self.enabled[bid] != false;
                                ui.add_enabled_ui(b_enabled, |ui| {
                                    let caption = self
                                        .values
                                        .get(bid)
                                        .and_then(Value::as_str)
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or_else(|| btn["name"].as_str().unwrap_or("OK"));
                                    let label = readable_display_text(caption);
                                    let response = if bidx == 0 {
                                        theme::accent_button(ui, p, label.as_ref())
                                    } else {
                                        ui.button(label.as_ref())
                                    };
                                    if self.focus.as_deref() == Some(bid) && !self.focus_requested {
                                        response.request_focus();
                                        self.focus_requested = true;
                                    }
                                    if response.clicked() {
                                        reply = Some(json!({"event": bid}));
                                    }
                                });
                            }
                        }
                    });
                });
            }
        });
        reply
    }

    fn render_dialog_body_and_footer(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        scroll_salt: u64,
    ) -> Option<Value> {
        let description = self.description.clone();
        let mut hoisted = Vec::new();
        self.collect_hoisted_actions(&description, true, &mut hoisted);
        let mut reply = None;
        if !hoisted.is_empty() {
            let footer_frame = egui::Frame::new()
                .fill(p.toolbar_bg)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .stroke(egui::Stroke::new(1.0_f32, p.card_stroke));
            egui::TopBottomPanel::bottom(egui::Id::new(("dialog-footer", scroll_salt)))
                .frame(footer_frame)
                .show_inside(ui, |ui| {
                    if let Some(r) = self.render_footer(ui, p, &hoisted) {
                        reply = Some(r);
                    }
                });
        }
        let body_frame = egui::Frame::new()
            .fill(p.panel_bg)
            .inner_margin(egui::Margin::same(12));
        let is_popup_menu = description["name"].as_str() == Some("MPMB menu");
        let menu_leaves = if is_popup_menu {
            let mut leaves = Vec::new();
            collect_menu_leaf_items(
                &description,
                &self.enabled,
                true,
                &mut Vec::new(),
                &mut leaves,
            );
            leaves
        } else {
            Vec::new()
        };
        let show_menu_search = is_popup_menu && menu_leaves.len() > 8;
        let mut menu_nav_down = false;
        let mut menu_nav_up = false;
        let mut menu_enter = false;
        if show_menu_search {
            let search_frame = egui::Frame::new()
                .fill(p.toolbar_bg)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .stroke(egui::Stroke::new(1.0_f32, p.card_stroke));
            egui::TopBottomPanel::top(egui::Id::new(("dialog-menu-search", scroll_salt)))
                .frame(search_frame)
                .show_inside(ui, |ui| {
                    if !self.menu_search.trim().is_empty() {
                        menu_nav_down = ui.input_mut(|i| {
                            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                        });
                        menu_nav_up = ui.input_mut(|i| {
                            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                        });
                        menu_enter = ui
                            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                        {
                            self.menu_search.clear();
                            self.menu_highlight = 0;
                            self.menu_search_focused = false;
                        }
                    }
                    ui.horizontal(|ui| {
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.menu_search)
                                .id_salt(("mpmb-menu-search-input", scroll_salt))
                                .hint_text(format!(
                                    "Search {} items by keyword...",
                                    menu_leaves.len()
                                ))
                                .desired_width((ui.available_width() - 28.0).max(160.0)),
                        );
                        if !self.menu_search_focused {
                            resp.request_focus();
                            self.menu_search_focused = true;
                        }
                        if resp.changed() {
                            self.menu_highlight = 0;
                        }
                        if !self.menu_search.is_empty()
                            && ui.small_button("×").on_hover_text("Clear search").clicked()
                        {
                            self.menu_search.clear();
                            self.menu_highlight = 0;
                        }
                    });
                });
        }
        egui::CentralPanel::default()
            .frame(body_frame)
            .show_inside(ui, |ui| {
                if show_menu_search && !self.menu_search.trim().is_empty() {
                    let filtered = filter_menu_leaf_items(&menu_leaves, &self.menu_search);
                    if filtered.is_empty() {
                        self.menu_highlight = 0;
                        ui.label(egui::RichText::new("No matching items.").color(p.text_muted));
                    } else {
                        if self.menu_highlight >= filtered.len() {
                            self.menu_highlight = filtered.len() - 1;
                        }
                        let mut scroll_to_hl = false;
                        if menu_nav_down {
                            self.menu_highlight = (self.menu_highlight + 1).min(filtered.len() - 1);
                            scroll_to_hl = true;
                        } else if menu_nav_up {
                            self.menu_highlight = self.menu_highlight.saturating_sub(1);
                            scroll_to_hl = true;
                        }
                        if menu_enter {
                            if let Some(item) = filtered.get(self.menu_highlight) {
                                if item.enabled {
                                    reply = Some(json!({"event": item.id}));
                                }
                            }
                        }
                        ui.label(
                            egui::RichText::new(format!(
                                "{} of {} items",
                                filtered.len(),
                                menu_leaves.len()
                            ))
                            .small()
                            .color(p.text_muted),
                        );
                        ui.add_space(4.0);
                        let avail_w = ui.available_width();
                        egui::ScrollArea::vertical()
                            .id_salt(("dialog-menu-filtered", scroll_salt))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for (idx, item) in filtered.iter().enumerate() {
                                    let is_hl = idx == self.menu_highlight;
                                    let label = readable_display_text(&item.label);
                                    let crumb = readable_display_text(&item.breadcrumb);
                                    let text = if crumb.is_empty() {
                                        label.into_owned()
                                    } else {
                                        format!("{label}  —  {crumb}")
                                    };
                                    ui.add_enabled_ui(item.enabled, |ui| {
                                        let resp = ui.add(
                                            egui::Button::selectable(is_hl, text)
                                                .min_size(egui::vec2(avail_w - 8.0, 24.0)),
                                        );
                                        if scroll_to_hl && is_hl {
                                            resp.scroll_to_me(None);
                                        }
                                        if resp.clicked() {
                                            reply = Some(json!({"event": item.id}));
                                        }
                                    });
                                }
                            });
                    }
                    return;
                }
                let wrap_budget = (ui.available_width() - 24.0).clamp(220.0, 680.0);
                egui::ScrollArea::both()
                    .id_salt(("dialog-body", scroll_salt))
                    .scroll_source(egui::scroll_area::ScrollSource {
                        scroll_bar: true,
                        drag: false,
                        mouse_wheel: true,
                    })
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let mut root_natural_w = 0.0_f32;
                        if let Some(r) = self.element_inner(
                            ui,
                            &description,
                            !hoisted.is_empty(),
                            wrap_budget,
                            0.0,
                            None,
                            &mut root_natural_w,
                        ) {
                            // An edit losing focus must not replace a footer click.
                            reply.get_or_insert(r);
                        }
                    });
            });
        reply
    }

    fn dismiss_alert(&mut self, ctx: &egui::Context) -> bool {
        let Some(kind) = self.alert_type else {
            return false;
        };
        if self.result.lock().unwrap().get("event").is_some() {
            return false;
        }
        // Reader ignores Escape when the alert offers no Cancel button. Its
        // window-close result is resolved separately by alert() below.
        let escape = matches!(kind, 1 | 3)
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if escape || ctx.input(|i| i.viewport().close_requested()) {
            *self.result.lock().unwrap() = json!({"result":"cancel","values":self.values});
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return true;
        }
        false
    }

    #[cfg(test)]
    fn element(&mut self, ui: &mut egui::Ui, e: &Value) -> Option<Value> {
        let mut natural_w = 0.0_f32;
        self.element_inner(ui, e, false, 640.0, 0.0, None, &mut natural_w)
    }

    #[allow(clippy::too_many_arguments)]
    fn element_inner(
        &mut self,
        ui: &mut egui::Ui,
        e: &Value,
        skip_primary_actions: bool,
        wrap_budget: f32,
        parent_col_w: f32,
        parent_align: Option<&str>,
        col_natural_w: &mut f32,
    ) -> Option<Value> {
        let id = e["item_id"].as_str().unwrap_or("");
        let kind = e["type"].as_str().unwrap_or("view");
        if self.visible[id] == false || e["height"].as_i64().unwrap_or(0) < 0 {
            // In Acrobat ADM dialogs, hiding a fixed-height leaf control preserves its
            // vertical row slot so adjacent columns (e.g. Point Buy total) stay aligned.
            if self.visible[id] == false && e["elements"].is_null() {
                if let Some(min_h) = dialog_control_min_height(e, kind) {
                    ui.allocate_space(egui::vec2(0.0, min_h));
                }
            }
            return None;
        }
        if skip_primary_actions && self.is_primary_action(e) {
            return None;
        }
        let mut reply = None;
        ui.add_enabled_ui(self.enabled[id] != false, |ui| {
            if let Some(children) = e["elements"].as_array() {
                // Keep source order and source labels; sizing can be refined without changing dialog semantics.
                if kind == "cluster" {
                    // Acrobat `cluster` is a static titled group box (like KDE Breeze QGroupBox),
                    // not a collapsible button — keeping it non-focusable prevents phantom Tab stops.
                    let cluster_title =
                        dialog_display_text(e["name"].as_str().unwrap_or("Options"));
                    let group_frame = egui::Frame::new()
                        .stroke(egui::Stroke::new(
                            1.0_f32,
                            ui.visuals().widgets.noninteractive.bg_stroke.color,
                        ))
                        .corner_radius(egui::CornerRadius::same(theme::units::CORNER_RADIUS))
                        .inner_margin(egui::Margin::same(8));
                    group_frame.show(ui, |ui| {
                        let col_id = ui.id().with("adm-col-w");
                        let prev_w = ui.ctx().data(|d| d.get_temp::<f32>(col_id).unwrap_or(0.0));
                        let child_align = match e["align_children"].as_str() {
                            Some(a @ ("align_center" | "align_right")) => Some(a),
                            _ => None,
                        };
                        let mut inner_natural_w = 0.0_f32;
                        ui.vertical(|ui| {
                            if !cluster_title.trim().is_empty() {
                                let title_resp =
                                    ui.label(egui::RichText::new(cluster_title.as_str()).strong());
                                inner_natural_w = inner_natural_w.max(title_resp.rect.width());
                                ui.add_space(4.0);
                            }
                            for (i, c) in children.iter().enumerate() {
                                ui.push_id(i, |ui| {
                                    if let Some(r) = self.element_inner(
                                        ui,
                                        c,
                                        skip_primary_actions,
                                        wrap_budget,
                                        prev_w,
                                        child_align,
                                        &mut inner_natural_w,
                                    ) {
                                        reply = Some(r)
                                    }
                                });
                            }
                        });
                        if (inner_natural_w - prev_w).abs() > 0.5 {
                            ui.ctx()
                                .data_mut(|d| d.insert_temp(col_id, inner_natural_w));
                            ui.ctx().request_repaint();
                        }
                        *col_natural_w = col_natural_w.max(inner_natural_w + 16.0);
                    });
                } else if matches!(
                    e["align_children"].as_str(),
                    Some("align_row" | "align_distribute")
                ) {
                    let row = ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        for (i, c) in children.iter().enumerate() {
                            ui.push_id(i, |ui| {
                                let mut child_natural_w = 0.0_f32;
                                ui.vertical(|ui| {
                                    if let Some(r) = self.element_inner(
                                        ui,
                                        c,
                                        skip_primary_actions,
                                        wrap_budget,
                                        0.0,
                                        None,
                                        &mut child_natural_w,
                                    ) {
                                        reply = Some(r)
                                    }
                                });
                            });
                        }
                    });
                    *col_natural_w = col_natural_w.max(row.response.rect.width());
                } else {
                    let col_id = ui.id().with("adm-col-w");
                    let prev_w = ui.ctx().data(|d| d.get_temp::<f32>(col_id).unwrap_or(0.0));
                    let child_align = match e["align_children"].as_str() {
                        Some(a @ ("align_center" | "align_right")) => Some(a),
                        _ => None,
                    };
                    let mut inner_natural_w = 0.0_f32;
                    ui.vertical(|ui| {
                        for (i, c) in children.iter().enumerate() {
                            ui.push_id(i, |ui| {
                                if let Some(r) = self.element_inner(
                                    ui,
                                    c,
                                    skip_primary_actions,
                                    wrap_budget,
                                    prev_w,
                                    child_align,
                                    &mut inner_natural_w,
                                ) {
                                    reply = Some(r)
                                }
                            });
                        }
                    });
                    if (inner_natural_w - prev_w).abs() > 0.5 {
                        ui.ctx()
                            .data_mut(|d| d.insert_temp(col_id, inner_natural_w));
                        ui.ctx().request_repaint();
                    }
                    *col_natural_w = col_natural_w.max(inner_natural_w);
                }
                return;
            }
            let name = e["name"].as_str().unwrap_or("");
            let focus_requested = &mut self.focus_requested;
            let wants_focus = self.focus.as_deref() == Some(id) && !*focus_requested;
            // Rendering a button must not invent a value in dialog.store().
            // Explicit dialog.load() captions remain available for display.
            let mut unstored = Value::Null;
            let value = if id.is_empty()
                || matches!(kind, "button" | "ok" | "ok_cancel" | "ok_cancel_other")
            {
                self.values.get_mut(id).unwrap_or(&mut unstored)
            } else {
                self.values.entry(id.into()).or_insert(json!(""))
            };
            let is_red = self.red[id] == true;
            let is_bold = e["bold"].as_bool().unwrap_or(false);
            let is_heading = e["font"].as_str() == Some("heading");
            let styled_text = |s: &str| {
                let mut text = egui::RichText::new(dialog_display_text(s));
                if is_heading {
                    text = text.size(14.5).strong();
                } else if is_bold {
                    text = text.strong();
                }
                if is_red {
                    text = text.color(egui::Color32::from_rgb(218, 68, 83));
                }
                text
            };
            let min_row_h = dialog_control_min_height(e, kind);
            let row_top = ui.cursor().top();
            match kind {
                "static_text" => {
                    let s = value.as_str().filter(|s| !s.is_empty()).unwrap_or(name);
                    let display = dialog_display_text(s);
                    let alignment = e["alignment"].as_str().or(parent_align);
                    let halign = match alignment {
                        Some("align_center") => egui::Align::Center,
                        Some("align_right") => egui::Align::RIGHT,
                        _ => egui::Align::LEFT,
                    };
                    let mut job = Arc::unwrap_or_clone(
                        egui::WidgetText::from(styled_text(s)).into_layout_job(
                            ui.style(),
                            egui::FontSelection::Default,
                            ui.text_valign(),
                        ),
                    );
                    job.wrap = if let Some(max_w) = static_text_wrap_width(e, &display, wrap_budget)
                    {
                        egui::text::TextWrapping::from_wrap_mode_and_width(
                            egui::TextWrapMode::Wrap,
                            max_w,
                        )
                    } else {
                        egui::text::TextWrapping::from_wrap_mode_and_width(
                            egui::TextWrapMode::Extend,
                            f32::INFINITY,
                        )
                    };
                    job.halign = halign;
                    let galley = ui.fonts_mut(|f| f.layout_job(job));
                    let natural_size = galley.size();
                    *col_natural_w = col_natural_w.max(natural_size.x);
                    let box_w = if halign != egui::Align::LEFT && parent_col_w > 1.0 {
                        parent_col_w.max(natural_size.x)
                    } else {
                        natural_size.x
                    };
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(box_w, natural_size.y),
                        egui::Sense::hover(),
                    );
                    let text_pos = match halign {
                        egui::Align::Center => egui::pos2(rect.center().x, rect.top()),
                        egui::Align::RIGHT => egui::pos2(rect.right(), rect.top()),
                        egui::Align::LEFT => rect.left_top(),
                    };
                    ui.painter()
                        .galley(text_pos, galley, ui.visuals().text_color());
                }
                "link_text" => {
                    let s = value.as_str().filter(|s| !s.is_empty()).unwrap_or(name);
                    let response = ui.link(styled_text(s));
                    if response.has_focus() {
                        ui.painter().rect_stroke(
                            response.rect.expand(2.0),
                            egui::CornerRadius::same(theme::units::CORNER_RADIUS),
                            egui::Stroke::new(2.0_f32, ui.visuals().selection.stroke.color),
                            egui::StrokeKind::Outside,
                        );
                    }
                    if wants_focus {
                        response.request_focus();
                        *focus_requested = true;
                    }
                    if response.clicked() {
                        reply = Some(json!({"event":id}));
                    }
                }
                "edit_text"
                    if e["PopupEdit"].as_bool().unwrap_or(false)
                        && (value.is_object() || self.popup_options.contains_key(id)) =>
                {
                    if value.is_object() {
                        self.popup_options.insert(id.to_owned(), value.clone());
                    }
                    let mut opts = self
                        .popup_options
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    let mut leaves = Vec::new();
                    option_leaves(&opts, &mut Vec::new(), &mut leaves);
                    let mut text = if let Some(typed) = value.as_str() {
                        typed.to_owned()
                    } else {
                        leaves
                            .iter()
                            .find(|(_, v)| *v > 0)
                            .map(|(p, _)| p.last().cloned().unwrap_or_default())
                            .unwrap_or_default()
                    };
                    let width =
                        (e["char_width"].as_f64().unwrap_or(20.) as f32 * 7.).clamp(40., 600.);
                    ui.horizontal(|ui| {
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut text)
                                .desired_width((width - 28.).max(32.))
                                .interactive(!e["readonly"].as_bool().unwrap_or(false)),
                        );
                        if wants_focus {
                            response.request_focus();
                            *focus_requested = true;
                        }
                        if response.changed() {
                            *value = json!(text);
                            self.edited_controls.insert(id.to_owned());
                        }
                        if response.lost_focus() && self.edited_controls.remove(id) {
                            reply = Some(json!({"event":id}));
                        }
                        if !leaves.is_empty() {
                            let filter_key = format!("popup-edit:{id}");
                            let show_filter = leaves.len() > 12;
                            let mut cb = egui::ComboBox::from_id_salt(("popup-edit", id))
                                .width(24.)
                                .selected_text("");
                            if show_filter {
                                cb = cb
                                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
                            }
                            cb.show_ui(ui, |ui| {
                                let query = if show_filter {
                                    let q = self.list_filters.entry(filter_key).or_default();
                                    ui.add(
                                        egui::TextEdit::singleline(q)
                                            .hint_text("Filter...")
                                            .desired_width(220.0),
                                    );
                                    ui.separator();
                                    q.clone()
                                } else {
                                    String::new()
                                };
                                for (path, selection) in &leaves {
                                    let joined = path.join(" › ");
                                    if !query.trim().is_empty()
                                        && keyword_match_rank(&joined, &query).is_none()
                                    {
                                        continue;
                                    }
                                    let label = readable_display_text(&joined);
                                    if ui
                                        .selectable_label(*selection > 0, label.as_ref())
                                        .clicked()
                                    {
                                        select_option(&mut opts, path, false);
                                        self.popup_options.insert(id.to_owned(), opts.clone());
                                        *value = opts.clone();
                                        reply = Some(json!({"event":id}));
                                        if show_filter {
                                            ui.close();
                                        }
                                    }
                                }
                            });
                        }
                    });
                }
                "edit_text" | "popup" | "list_box" | "hier_list_box" if value.is_object() => {
                    let mut leaves = Vec::new();
                    option_leaves(value, &mut Vec::new(), &mut leaves);
                    if matches!(kind, "list_box" | "hier_list_box") {
                        let list_w = e["width"]
                            .as_f64()
                            .map(|w| (w as f32).clamp(200.0, 380.0))
                            .unwrap_or(260.0);
                        let list_h = e["height"]
                            .as_f64()
                            .map(|h| (h as f32).clamp(180.0, 360.0))
                            .unwrap_or(200.0);
                        let list_id = ui.make_persistent_id(("dialog-listbox", id));
                        let list_focused = ui.ctx().memory(|m| m.has_focus(list_id));
                        let mut nav_target: Option<usize> = None;
                        let frame_resp = ui
                            .vertical(|ui| {
                                let filter_query = if leaves.len() > 12 {
                                    let q = self.list_filters.entry(id.to_owned()).or_default();
                                    ui.add(
                                        egui::TextEdit::singleline(q)
                                            .id_salt(("dialog-listbox-filter", id))
                                            .hint_text(format!("Filter {} items...", leaves.len()))
                                            .desired_width(list_w),
                                    );
                                    ui.add_space(4.0);
                                    q.clone()
                                } else {
                                    String::new()
                                };
                                let visible_indices: Vec<usize> = if filter_query.trim().is_empty()
                                {
                                    (0..leaves.len()).collect()
                                } else {
                                    let mut ranked: Vec<(u8, usize)> = leaves
                                        .iter()
                                        .enumerate()
                                        .filter_map(|(idx, (path, _))| {
                                            let joined = path.join(" › ");
                                            keyword_match_rank(&joined, &filter_query)
                                                .map(|rank| (rank, idx))
                                        })
                                        .collect();
                                    ranked.sort_by_key(|&(rank, idx)| (rank, idx));
                                    ranked.into_iter().map(|(_, idx)| idx).collect()
                                };
                                if list_focused && ui.is_enabled() && !visible_indices.is_empty() {
                                    let cur_pos =
                                        visible_indices.iter().position(|&idx| leaves[idx].1 > 0);
                                    let next_pos = if ui.input_mut(|i| {
                                        i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                                    }) {
                                        Some(
                                            cur_pos
                                                .map(|p| (p + 1).min(visible_indices.len() - 1))
                                                .unwrap_or(0),
                                        )
                                    } else if ui.input_mut(|i| {
                                        i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                                    }) {
                                        Some(
                                            cur_pos
                                                .map(|p| p.saturating_sub(1))
                                                .unwrap_or(visible_indices.len() - 1),
                                        )
                                    } else if ui.input_mut(|i| {
                                        i.consume_key(egui::Modifiers::NONE, egui::Key::Home)
                                    }) {
                                        Some(0)
                                    } else if ui.input_mut(|i| {
                                        i.consume_key(egui::Modifiers::NONE, egui::Key::End)
                                    }) {
                                        Some(visible_indices.len() - 1)
                                    } else {
                                        None
                                    };
                                    if let Some(pos) = next_pos {
                                        let target_idx = visible_indices[pos];
                                        nav_target = Some(target_idx);
                                        select_option(value, &leaves[target_idx].0, false);
                                        reply = Some(json!({"event":id}));
                                    }
                                }
                                let list_frame = egui::Frame::new()
                                    .fill(ui.visuals().extreme_bg_color)
                                    .stroke(if list_focused {
                                        egui::Stroke::new(
                                            2.0_f32,
                                            ui.visuals().selection.stroke.color,
                                        )
                                    } else {
                                        egui::Stroke::new(
                                            1.0_f32,
                                            ui.visuals().widgets.noninteractive.bg_stroke.color,
                                        )
                                    })
                                    .corner_radius(egui::CornerRadius::same(4))
                                    .inner_margin(egui::Margin::same(6));
                                list_frame.show(ui, |ui| {
                                    ui.set_width(list_w);
                                    egui::ScrollArea::vertical()
                                        .id_salt(id)
                                        .scroll_source(egui::scroll_area::ScrollSource {
                                            scroll_bar: true,
                                            drag: false,
                                            mouse_wheel: true,
                                        })
                                        .min_scrolled_height(list_h)
                                        .max_height(list_h)
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            for &idx in &visible_indices {
                                                let (path, selection) = &leaves[idx];
                                                let is_selected = nav_target
                                                    .map(|t| t == idx)
                                                    .unwrap_or(*selection > 0);
                                                let joined = path.join(" › ");
                                                let label = readable_display_text(&joined);
                                                // Rows use Sense::CLICK (not FOCUSABLE) so the list box
                                                // acts as a single Tab stop and Up/Down arrows navigate rows.
                                                let row_resp = ui.add(
                                                    egui::Button::selectable(
                                                        is_selected,
                                                        label.as_ref(),
                                                    )
                                                    .sense(egui::Sense::CLICK),
                                                );
                                                if nav_target == Some(idx) {
                                                    row_resp.scroll_to_me(None);
                                                }
                                                if row_resp.clicked() {
                                                    ui.ctx()
                                                        .memory_mut(|m| m.request_focus(list_id));
                                                    select_option(
                                                        value,
                                                        path,
                                                        ui.input(|i| i.modifiers.ctrl),
                                                    );
                                                    reply = Some(json!({"event":id}));
                                                }
                                            }
                                        });
                                })
                            })
                            .inner;
                        let list_focus_resp = ui.interact(
                            frame_resp.response.rect,
                            list_id,
                            egui::Sense::focusable_noninteractive(),
                        );
                        if wants_focus {
                            list_focus_resp.request_focus();
                            *focus_requested = true;
                        }
                        if list_focus_resp.gained_focus() {
                            // Ensure a follow-up frame runs immediately so set_focus_lock_filter
                            // (which requires had_focus_last_frame) arms before the first arrow press.
                            ui.ctx().request_repaint();
                        }
                        if ui.ctx().memory(|m| m.has_focus(list_id)) {
                            ui.memory_mut(|m| {
                                m.set_focus_lock_filter(
                                    list_id,
                                    egui::EventFilter {
                                        vertical_arrows: true,
                                        ..Default::default()
                                    },
                                );
                            });
                        }
                    } else {
                        let selected = leaves
                            .iter()
                            .find(|(_, v)| *v > 0)
                            .map(|(p, _)| p.last().cloned().unwrap_or_default())
                            .unwrap_or_default();
                        let show_filter = leaves.len() > 12;
                        let popup_w =
                            (e["char_width"].as_f64().unwrap_or(18.) as f32 * 7.).max(100.);
                        let mut cb = egui::ComboBox::from_id_salt(id)
                            .width(popup_w)
                            .selected_text(readable_display_text(&selected).as_ref());
                        if show_filter {
                            cb = cb.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
                        }
                        cb.show_ui(ui, |ui| {
                            let query = if show_filter {
                                let q = self.list_filters.entry(id.to_owned()).or_default();
                                ui.add(
                                    egui::TextEdit::singleline(q)
                                        .hint_text("Filter...")
                                        .desired_width(popup_w.max(180.0)),
                                );
                                ui.separator();
                                q.clone()
                            } else {
                                String::new()
                            };
                            for (path, selection) in &leaves {
                                let joined = path.join(" › ");
                                if !query.trim().is_empty()
                                    && keyword_match_rank(&joined, &query).is_none()
                                {
                                    continue;
                                }
                                let label = readable_display_text(&joined);
                                if ui
                                    .selectable_label(*selection > 0, label.as_ref())
                                    .clicked()
                                {
                                    select_option(value, path, false);
                                    reply = Some(json!({"event":id}));
                                    if show_filter {
                                        ui.close();
                                    }
                                }
                            }
                        });
                    }
                }
                "edit_text" => {
                    let readonly = e["readonly"].as_bool().unwrap_or(false);
                    let mut text = value
                        .as_str()
                        .map(|s| {
                            if readonly {
                                readable_display_text(s).into_owned()
                            } else {
                                s.to_owned()
                            }
                        })
                        .unwrap_or_else(|| value.to_string());
                    let width =
                        (e["char_width"].as_f64().unwrap_or(25.) as f32 * 7.).clamp(25., 600.);
                    let spin = e["SpinEdit"].as_bool().unwrap_or(false)
                        && !e["PopupEdit"].as_bool().unwrap_or(false)
                        && !readonly;
                    ui.horizontal(|ui| {
                        if spin {
                            ui.spacing_mut().item_spacing.x = 1.0;
                        }
                        let edit = if e["multiline"].as_bool().unwrap_or(false)
                            || e["char_height"].as_i64().unwrap_or(1) > 1
                        {
                            egui::TextEdit::multiline(&mut text).desired_width(width)
                        } else {
                            egui::TextEdit::singleline(&mut text)
                                .password(e["password"].as_bool().unwrap_or(false))
                                .desired_width(if spin { width.max(28.0) } else { width })
                        };
                        let response = ui.add(edit.interactive(!readonly));
                        if wants_focus {
                            response.request_focus();
                            *focus_requested = true;
                        }
                        if response.changed() {
                            *value = json!(text);
                            self.edited_controls.insert(id.to_owned());
                        }
                        if response.lost_focus() && self.edited_controls.remove(id) {
                            reply = Some(json!({"event":id}));
                        }
                        if spin {
                            let mut step = theme::spin_stepper(ui, true, true, false);
                            if response.has_focus() {
                                if ui.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                                }) {
                                    step += 1;
                                }
                                if ui.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                                }) {
                                    step -= 1;
                                }
                            }
                            if step != 0 {
                                let current = value
                                    .as_str()
                                    .and_then(|s| s.trim().parse::<i64>().ok())
                                    .unwrap_or(0);
                                *value = json!(current.saturating_add(step).to_string());
                                reply = Some(json!({"event":id}));
                            }
                        }
                    });
                }
                "radio" => {
                    if ui
                        .radio(value.as_bool().unwrap_or(false), styled_text(name))
                        .clicked()
                    {
                        *value = json!(true);
                        reply = Some(json!({"event":id}));
                    }
                }
                "check_box" => {
                    let mut selected = value.as_bool().unwrap_or(false);
                    if ui.checkbox(&mut selected, styled_text(name)).changed() {
                        *value = json!(selected);
                        reply = Some(json!({"event":id}));
                    }
                }
                "popup" | "list_box" | "hier_list_box" => {
                    ui.label("No choices available");
                }
                "button" => {
                    let caption = value.as_str().filter(|s| !s.is_empty()).unwrap_or(name);
                    let response = ui.button(readable_display_text(caption).as_ref());
                    if self.focus.as_deref() == Some(id) && !self.focus_requested {
                        response.request_focus();
                        self.focus_requested = true;
                    }
                    if response.clicked() {
                        reply = Some(json!({"event":id}))
                    }
                }
                "ok" | "ok_cancel" | "ok_cancel_other" => {
                    if let Some(r) = self.render_ok_buttons(ui, None, e) {
                        reply = Some(r);
                    }
                }
                "image" => {
                    if !self.images.contains_key(id) {
                        if let (Some(argb), Some(w), Some(h)) = (
                            value["argb"].as_str(),
                            value["width"].as_u64(),
                            value["height"].as_u64(),
                        ) {
                            if w > 0
                                && h > 0
                                && w <= 1024
                                && h <= 1024
                                && argb.len() == w as usize * h as usize * 8
                            {
                                let mut rgba = Vec::new();
                                let mut valid = true;
                                for pixel in argb.as_bytes().as_chunks::<8>().0 {
                                    if let Ok(hex) = std::str::from_utf8(pixel) {
                                        if let Ok(n) = u32::from_str_radix(hex, 16) {
                                            rgba.extend_from_slice(&[
                                                ((n >> 16) & 255) as u8,
                                                ((n >> 8) & 255) as u8,
                                                (n & 255) as u8,
                                                (n >> 24) as u8,
                                            ]);
                                        } else {
                                            valid = false;
                                            break;
                                        }
                                    } else {
                                        valid = false;
                                        break;
                                    }
                                }
                                if valid {
                                    self.images.insert(
                                        id.into(),
                                        ui.ctx().load_texture(
                                            id,
                                            ColorImage::from_rgba_unmultiplied(
                                                [w as usize, h as usize],
                                                &rgba,
                                            ),
                                            Default::default(),
                                        ),
                                    );
                                }
                            }
                        }
                    }
                    if let Some(texture) = self.images.get(id) {
                        ui.image(texture);
                    }
                }
                "gap" => {
                    ui.add_space(5.);
                }
                _ => {
                    ui.colored_label(
                        egui::Color32::RED,
                        format!("Unsupported dialog control: {kind} ({id})"),
                    );
                }
            }
            if let Some(min_h) = min_row_h {
                let used = ui.cursor().top() - row_top - ui.spacing().item_spacing.y;
                if used < min_h {
                    ui.add_space(min_h - used);
                }
            }
            if kind != "static_text" {
                *col_natural_w = col_natural_w.max(ui.min_rect().width());
            }
        });
        reply
    }
}
fn capture(ctx: &egui::Context, path: &std::path::Path) -> bool {
    ctx.input(|input| {
        for event in &input.events {
            if let egui::Event::Screenshot { image, .. } = event {
                let bytes: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
                if let Err(e) = image::save_buffer(
                    path,
                    &bytes,
                    image.size[0] as u32,
                    image.size[1] as u32,
                    image::ColorType::Rgba8,
                ) {
                    eprintln!("screenshot: {e}");
                    return false;
                }
                return true;
            }
        }
        false
    })
}
impl eframe::App for Dialog {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if !self.theme_applied {
            theme::apply(ctx, self.theme_mode);
            self.theme_applied = true;
        }
        let palette = Palette::for_mode(self.theme_mode);
        if self.dismiss_alert(ctx) {
            return;
        }
        if self.alert_type.is_none()
            && !self.has_active_menu_search()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            *self.result.lock().unwrap() = json!({"result":"cancel","values":self.values});
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if let Ok(dir) = std::env::var("MPMB_UI_SMOKE_DIR") {
            if !self.capture_requested {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                self.capture_requested = true;
            }
            if capture(
                ctx,
                &PathBuf::from(dir).join(
                    if self.description["name"]
                        .as_str()
                        .unwrap_or("")
                        .contains("CLASS SELECTION")
                    {
                        "class-dialog.png"
                    } else {
                        "dialog.png"
                    },
                ),
            ) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                if let Some(mut r) = self.render_dialog_body_and_footer(ui, &palette, 0) {
                    r["values"] = json!(self.values);
                    *self.result.lock().unwrap() = r;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
    }
}

fn build_alert_request(value: &Value, values: &Value) -> (i64, Value) {
    let mut elements =
        vec![json!({"type":"static_text","name":value["cMsg"],"item_id":"body","wrap_name":true})];
    if !value["oCheckbox"].is_null() {
        elements.push(json!({"type":"check_box","name":value["oCheckbox"]["cMsg"].as_str().unwrap_or("Do not show this message again"),"item_id":"ckbx"}));
    }
    let kind = value["nType"].as_i64().unwrap_or(0);
    let buttons: Vec<(&str, i32)> = match kind {
        1 => vec![("OK", 1), ("Cancel", 2)],
        2 => vec![("Yes", 4), ("No", 3)],
        3 => vec![("Yes", 4), ("No", 3), ("Cancel", 2)],
        _ => vec![("OK", 1)],
    };
    elements.push(json!({
        "type":"view",
        "item_id":"__alert_actions",
        "align_children":"align_row",
        "elements":buttons.iter().map(|(label,number)|json!({"type":"button","name":label,"item_id":format!("btn{number}")})).collect::<Vec<_>>()
    }));
    let req = json!({
        "description":{"name":value["cTitle"].as_str().unwrap_or("MPMB"),"elements":elements},
        "values":values,
        "enabled":{},
        "visible":{},
        "alert_type":kind,
        "focus":format!("btn{}",buttons[0].1)
    });
    (kind, req)
}

fn initial_alert_values(value: &Value) -> Value {
    let mut values = json!({});
    if !value["oCheckbox"].is_null() {
        values["ckbx"] = json!(value["oCheckbox"]["bInitialValue"]
            .as_bool()
            .unwrap_or(false));
    }
    values
}

pub fn alert(value: &Value) -> Result<Value> {
    let mut values = initial_alert_values(value);
    loop {
        let (kind, request) = build_alert_request(value, &values);
        let reply = modal(&request)?;
        if let Some(v) = reply.get("values") {
            values = v.clone();
        }
        let event = reply["event"].as_str().unwrap_or("");
        if let Some(n) = event
            .strip_prefix("btn")
            .and_then(|s| s.parse::<i32>().ok())
        {
            return Ok(json!({"button":n,"checked":values["ckbx"]}));
        }
        if reply["result"] == "cancel" {
            // Actual Reader window-close codes: OK-only -> OK, Yes/No -> Yes,
            // and alerts offering Cancel -> Cancel. Escape only closes the
            // latter; the native dialog retains that distinction.
            let button = match kind {
                1 | 3 => 2,
                2 => 4,
                _ => 1,
            };
            return Ok(json!({"button":button,"checked":values["ckbx"]}));
        }
    }
}

#[cfg(test)]
mod dialog_tests {
    use super::*;

    #[test]
    fn page_artwork_does_not_intercept_the_editable_score_beneath_it() {
        let widgets = vec![
            json!({"name":"Con","type":"text","readonly":false,"rect":[40,440,66,458]}),
            json!({"name":"Image.calc_boxes.CSfront","type":"button","readonly":true,"rect":[30,24,566,668]}),
        ];
        assert_eq!(page_widget_hit(&widgets, 53., 449.).unwrap()["name"], "Con");
        assert_eq!(page_widget_hit(&widgets, 100., 100.), None);
        assert_eq!(page_widget_hit(&widgets, 600., 700.), None);
    }

    #[test]
    fn active_buttons_and_readonly_text_keep_their_page_hit_targets() {
        let mut widgets = vec![
            json!({"name":"Con","type":"text","readonly":false,"rect":[40,440,66,458]}),
            json!({"name":"Action","type":"button","readonly":false,"rect":[40,440,66,458]}),
        ];
        assert_eq!(
            page_widget_hit(&widgets, 53., 449.).unwrap()["name"],
            "Action"
        );
        widgets[1]["readonly"] = json!(true);
        assert_eq!(page_widget_hit(&widgets, 53., 449.).unwrap()["name"], "Con");
        widgets[1]["type"] = json!("text");
        assert_eq!(
            page_widget_hit(&widgets, 53., 449.).unwrap()["name"],
            "Action"
        );
    }

    fn alert_dialog(kind: Option<i64>) -> Dialog {
        Dialog {
            description: json!({}),
            values: BTreeMap::from([("ckbx".into(), json!(true))]),
            popup_options: BTreeMap::new(),
            enabled: json!({}),
            visible: json!({}),
            red: json!({}),
            result: Arc::new(Mutex::new(json!({"result":"pending"}))),
            images: BTreeMap::new(),
            capture_requested: false,
            focus: None,
            focus_requested: false,
            edited_controls: BTreeSet::new(),
            alert_type: kind,
            theme_mode: ThemeMode::Dark,
            theme_applied: true,
            menu_search: String::new(),
            menu_search_focused: false,
            menu_highlight: 0,
            list_filters: BTreeMap::new(),
        }
    }

    #[test]
    fn alert_escape_and_window_close_preserve_distinct_reader_policies() {
        for kind in [None, Some(0), Some(1), Some(2), Some(3)] {
            for window_close in [false, true] {
                let ctx = egui::Context::default();
                let mut dialog = alert_dialog(kind);
                let mut input = egui::RawInput::default();
                if window_close {
                    input
                        .viewports
                        .entry(egui::ViewportId::ROOT)
                        .or_default()
                        .events
                        .push(egui::ViewportEvent::Close);
                } else {
                    input.events.push(egui::Event::Key {
                        key: egui::Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let expected = kind.is_some() && (window_close || matches!(kind, Some(1 | 3)));
                let _ = ctx.run(input, |ctx| {
                    assert_eq!(
                        dialog.dismiss_alert(ctx),
                        expected,
                        "{kind:?}/{window_close}"
                    );
                });
                let actual = dialog.result.lock().unwrap().clone();
                assert_eq!(
                    actual,
                    if expected {
                        json!({"result":"cancel","values":{"ckbx":true}})
                    } else {
                        json!({"result":"pending"})
                    }
                );
            }
        }
    }

    #[test]
    fn alert_close_does_not_replace_an_already_selected_no_button() {
        let ctx = egui::Context::default();
        let mut dialog = alert_dialog(Some(2));
        let selected = json!({"event":"btn3","values":{"ckbx":false}});
        *dialog.result.lock().unwrap() = selected.clone();
        let mut input = egui::RawInput::default();
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        let _ = ctx.run(input, |ctx| assert!(!dialog.dismiss_alert(ctx)));
        assert_eq!(*dialog.result.lock().unwrap(), selected);
    }

    fn button_frame(
        ctx: &egui::Context,
        dialog: &mut Dialog,
        buttons: &Value,
        key: Option<egui::Key>,
    ) -> Option<Value> {
        let events = key
            .into_iter()
            .flat_map(|key| {
                [true, false].map(|pressed| egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                })
            })
            .collect();
        let mut reply = None;
        let _ = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    reply = dialog.element(ui, buttons);
                });
            },
        );
        reply
    }

    #[test]
    fn alert_default_buttons_accept_enter_without_inventing_stored_values() {
        for (kind, first, caption) in [(0, 1, "OK"), (1, 1, "OK"), (2, 4, "Yes"), (3, 4, "Yes")] {
            let ctx = egui::Context::default();
            let mut dialog = alert_dialog(Some(kind));
            dialog.focus = Some(format!("btn{first}"));
            let buttons = json!({"type":"button","name":caption,"item_id":format!("btn{first}")});
            assert_eq!(button_frame(&ctx, &mut dialog, &buttons, None), None);
            assert!(dialog.focus_requested);
            assert_eq!(
                button_frame(&ctx, &mut dialog, &buttons, Some(egui::Key::Enter)),
                Some(json!({"event":format!("btn{first}")}))
            );
            assert_eq!(
                dialog.values,
                BTreeMap::from([("ckbx".into(), json!(true))])
            );
        }
    }

    #[test]
    fn initial_button_focus_does_not_steal_a_later_tab_selection() {
        for (first, second) in [(1, 2), (4, 3)] {
            let ctx = egui::Context::default();
            let mut dialog = alert_dialog(None);
            dialog.focus = Some(format!("btn{first}"));
            let buttons = json!({"type":"view","elements":[
                {"type":"button","name":"First","item_id":format!("btn{first}")},
                {"type":"button","name":"Second","item_id":format!("btn{second}")}
            ]});
            assert_eq!(button_frame(&ctx, &mut dialog, &buttons, None), None);
            assert_eq!(
                button_frame(&ctx, &mut dialog, &buttons, Some(egui::Key::Tab)),
                None
            );
            assert_eq!(
                button_frame(&ctx, &mut dialog, &buttons, Some(egui::Key::Enter)),
                Some(json!({"event":format!("btn{second}")}))
            );
        }
    }

    #[test]
    fn dialog_readonly_edits_and_unstored_buttons_preserve_values() {
        let ctx = egui::Context::default();
        let mut dialog = Dialog {
            description: json!({}),
            values: BTreeMap::from([("read".into(), json!("locked"))]),
            popup_options: BTreeMap::new(),
            enabled: json!({}),
            visible: json!({}),
            red: json!({}),
            result: Arc::new(Mutex::new(json!({}))),
            images: BTreeMap::new(),
            capture_requested: false,
            focus: Some("read".into()),
            focus_requested: false,
            edited_controls: BTreeSet::new(),
            alert_type: None,
            theme_mode: ThemeMode::Dark,
            theme_applied: true,
            menu_search: String::new(),
            menu_search_focused: false,
            menu_highlight: 0,
            list_filters: BTreeMap::new(),
        };
        for events in [vec![], vec![egui::Event::Text("changed".into())]] {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        dialog.element(
                            ui,
                            &json!({"type":"edit_text","item_id":"read","readonly":true}),
                        );
                        dialog.element(
                            ui,
                            &json!({"type":"button","item_id":"butn","name":"Unused"}),
                        );
                        dialog.element(ui, &json!({"type":"ok"}));
                    });
                },
            );
        }
        assert_eq!(
            dialog.values,
            BTreeMap::from([("read".into(), json!("locked"))])
        );
        assert!(dialog.edited_controls.is_empty());
    }

    #[test]
    fn page_activation_uses_release_position_and_keys_despite_later_input() {
        let pos = egui::pos2(10., 20.);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100., 100.));
        let release = |button, modifiers| egui::Event::PointerButton {
            pos,
            button,
            pressed: false,
            modifiers,
        };
        let events = vec![
            release(
                egui::PointerButton::Primary,
                egui::Modifiers {
                    shift: true,
                    ctrl: true,
                    ..Default::default()
                },
            ),
            egui::Event::PointerMoved(egui::pos2(30., 40.)),
            egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        assert_eq!(
            activation_input(&events, rect),
            Some((pos, json!({"shift":true,"modifier":true})))
        );
        assert_eq!(activation_input(&events, egui::Rect::NOTHING), None);
        assert_eq!(activation_input(&[], rect), None);
        for (modifiers, expected) in [
            (
                egui::Modifiers {
                    alt: true,
                    ..Default::default()
                },
                false,
            ),
            (
                egui::Modifiers {
                    mac_cmd: true,
                    ..Default::default()
                },
                true,
            ),
        ] {
            assert_eq!(
                activation_input(&[release(egui::PointerButton::Primary, modifiers)], rect),
                Some((pos, json!({"shift":false,"modifier":expected})))
            );
            assert_eq!(
                activation_input(&[release(egui::PointerButton::Secondary, modifiers)], rect),
                None
            );
        }
    }

    #[test]
    fn dialog_typing_survives_frames_and_dispatches_after_focus_leaves() {
        let ctx = egui::Context::default();
        let mut dialog = Dialog {
            description: json!({}),
            values: BTreeMap::from([("text".into(), json!(""))]),
            popup_options: BTreeMap::new(),
            enabled: json!({}),
            visible: json!({}),
            red: json!({}),
            result: Arc::new(Mutex::new(json!({}))),
            images: BTreeMap::new(),
            capture_requested: false,
            focus: Some("text".into()),
            focus_requested: false,
            edited_controls: BTreeSet::new(),
            alert_type: None,
            theme_mode: ThemeMode::Dark,
            theme_applied: true,
            menu_search: String::new(),
            menu_search_focused: false,
            menu_highlight: 0,
            list_filters: BTreeMap::new(),
        };
        let control = json!({"type":"edit_text","item_id":"text"});
        let mut frame = |events: Vec<egui::Event>| {
            let mut reply = None;
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        reply = dialog.element(ui, &control);
                        ui.button("Next").clicked();
                    });
                },
            );
            (dialog.values["text"].clone(), reply)
        };
        frame(vec![]);
        let (text, event) = frame(vec![egui::Event::Text("A".into())]);
        assert_eq!(text, "A");
        assert!(
            event.is_none(),
            "Typing must not invoke handlers on every character"
        );
        let (text, event) = frame(vec![egui::Event::Text("B".into())]);
        assert_eq!(text, "AB");
        assert!(event.is_none());
        let (text, event) = frame(vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert_eq!(text, "AB");
        assert_eq!(event, Some(json!({"event":"text"})));
        assert!(
            frame(vec![]).1.is_none(),
            "A committed edit must not repeat its event"
        );
    }

    #[test]
    fn link_text_control_accepts_focus_enter_and_red_styling() {
        let ctx = egui::Context::default();
        let mut dialog = alert_dialog(None);
        dialog.values.insert("bLin".into(), json!("Source Link"));
        dialog.red = json!({"bLin": true});
        dialog.focus = Some("bLin".into());
        let link = json!({"type":"link_text","item_id":"bLin","name":"Fallback"});
        assert_eq!(button_frame(&ctx, &mut dialog, &link, None), None);
        assert!(dialog.focus_requested);
        assert_eq!(
            button_frame(&ctx, &mut dialog, &link, Some(egui::Key::Enter)),
            Some(json!({"event":"bLin"}))
        );
        assert_eq!(dialog.values["bLin"], json!("Source Link"));
    }

    #[test]
    fn option_leaves_follow_acrobat_numeric_entry_order() {
        let map = json!({
            "Zebra": -1,
            "Alpha": -3,
            "Middle": 2,
            "GroupB": {"Second": -4, "First": -2}
        });
        let mut leaves = Vec::new();
        option_leaves(&map, &mut Vec::new(), &mut leaves);
        let labels: Vec<String> = leaves.into_iter().map(|(p, _)| p.join("/")).collect();
        assert_eq!(
            labels,
            vec!["Zebra", "GroupB/First", "GroupB/Second", "Middle", "Alpha"]
        );
    }

    #[test]
    fn popup_edit_accepts_typed_text_and_dispatches_on_focus_loss() {
        let ctx = egui::Context::default();
        let mut dialog = alert_dialog(None);
        dialog
            .values
            .insert("sp01".into(), json!({"Fireball": -1, "Shield": 2}));
        dialog.focus = Some("sp01".into());
        let control = json!({"type":"edit_text","item_id":"sp01","PopupEdit":true});
        let mut frame = |events: Vec<egui::Event>| {
            let mut reply = None;
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        reply = dialog.element(ui, &control);
                        ui.button("Next").clicked();
                    });
                },
            );
            (dialog.values["sp01"].clone(), reply)
        };
        frame(vec![]);
        let (val, ev) = frame(vec![egui::Event::Text("!".into())]);
        assert_eq!(val, json!("Shield!"));
        assert!(ev.is_none());
        let (_, ev) = frame(vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert_eq!(ev, Some(json!({"event":"sp01"})));
        assert_eq!(
            dialog.popup_options.get("sp01"),
            Some(&json!({"Fireball": -1, "Shield": 2}))
        );
    }

    #[test]
    fn toolbar_import_script_skips_rerun_when_import_is_cancelled() {
        let mut doc = lopdf::Document::new();
        let pages = doc.add_object(lopdf::dictionary! {"Type"=>"Pages","Kids"=>vec![],"Count"=>0});
        let root = doc.add_object(lopdf::dictionary! {"Type"=>"Catalog","Pages"=>pages});
        doc.trailer.set("Root", root);
        let pdf = Pdf {
            doc,
            fields: BTreeMap::new(),
            scripts: vec![(
                "ImportHarness".into(),
                "var runs=0; var nextImport=false; function ImportUserScriptFile(){return nextImport;} function RunUserScript(a,b){runs++;}".into(),
            )],
            order: Vec::new(),
            info: json!({}),
            bookmarks: json!({"name":"Root","children":[]}),
            path: PathBuf::from("Cargo.toml"),
            templates: BTreeMap::new(),
        };
        let rt = Runtime::new(&Arc::new(pdf), vec![], vec![], false, None, None).unwrap();
        rt.eval(TOOLBAR_IMPORT_SCRIPT_ACTION).unwrap();
        assert_eq!(rt.eval("runs").unwrap(), json!(0));
        rt.eval("nextImport = true").unwrap();
        rt.eval(TOOLBAR_IMPORT_SCRIPT_ACTION).unwrap();
        assert_eq!(rt.eval("runs").unwrap(), json!(1));
    }

    fn draft_frame(
        ctx: &egui::Context,
        editor: &mut SidebarEditor,
        reveal: bool,
        events: Vec<egui::Event>,
    ) -> Option<DraftAction> {
        let mut action = None;
        let _ = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = editor.draw_text(ui, reveal);
                });
            },
        );
        action
    }

    fn draft_key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn undo_does_not_transfer_a_previous_fields_text() {
        let ctx = egui::Context::default();
        let mut editor = SidebarEditor::new("PC Name");
        editor.value = "Hero".into();
        draft_frame(&ctx, &mut editor, true, vec![]);
        draft_frame(
            &ctx,
            &mut editor,
            false,
            vec![egui::Event::Text("ine".into())],
        );
        assert!(editor.dirty);
        editor.name = "HP Current".into();
        editor.value = "28".into();
        editor.dirty = false;
        draft_frame(&ctx, &mut editor, true, vec![]);
        draft_frame(
            &ctx,
            &mut editor,
            false,
            vec![draft_key(egui::Key::Z, egui::Modifiers::COMMAND)],
        );
        assert_eq!(editor.value, "28");
        assert!(!editor.dirty);
    }

    #[test]
    fn readonly_sidebar_selection_and_discard_do_not_strand_earlier_edits() {
        let mut doc = lopdf::Document::new();
        let page = doc.add_object(lopdf::dictionary! {"Type"=>"Page","MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()]});
        let pages = doc
            .add_object(lopdf::dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1});
        doc.get_dictionary_mut(page).unwrap().set("Parent", pages);
        let name_field = doc.add_object(lopdf::dictionary! {
            "FT"=>"Tx","T"=>lopdf::Object::string_literal("PC Name"),"V"=>lopdf::Object::string_literal(""),
            "Subtype"=>"Widget","Rect"=>vec![10.into(),700.into(),150.into(),720.into()],"P"=>page,"F"=>4
        });
        let ro_field = doc.add_object(lopdf::dictionary! {
            "FT"=>"Tx","T"=>lopdf::Object::string_literal("Str Mod"),"V"=>lopdf::Object::string_literal("+2"),
            "Ff"=>1,"Subtype"=>"Widget","Rect"=>vec![10.into(),660.into(),60.into(),680.into()],"P"=>page,"F"=>4
        });
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", vec![name_field.into(), ro_field.into()]);
        let form = doc.add_object(lopdf::dictionary! {
            "Fields"=>vec![name_field.into(), ro_field.into()],
            "NeedAppearances"=>true
        });
        let root =
            doc.add_object(lopdf::dictionary! {"Type"=>"Catalog","Pages"=>pages,"AcroForm"=>form});
        doc.trailer.set("Root", root);

        let dir = std::env::temp_dir().join(format!("mpmb-sidebar-ro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src_path = dir.join("input.pdf");
        doc.save(&src_path).unwrap();

        let pdf = Arc::new(Pdf::open(&src_path).unwrap());
        let rt = Runtime::new(&pdf, vec![], vec![], false, None, None).unwrap();
        let mut editor = SidebarEditor::new("PC Name");
        editor.refresh(&rt).unwrap();
        assert!(!editor.readonly);
        assert!(editor.can_edit());

        let ctx = egui::Context::default();
        draft_frame(&ctx, &mut editor, true, vec![]);
        draft_frame(
            &ctx,
            &mut editor,
            false,
            vec![egui::Event::Text("Unwanted".into())],
        );
        assert!(editor.dirty);
        let action = draft_frame(
            &ctx,
            &mut editor,
            false,
            vec![draft_key(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert_eq!(action, Some(DraftAction::Discard));
        let mut status = String::new();
        let mut failed = false;
        editor.discard(&rt, &mut status, &mut failed).unwrap();
        assert!(!failed);
        editor.select(&rt, "Str Mod").unwrap();
        editor.select(&rt, "PC Name").unwrap();
        assert_eq!(editor.value, "");

        // Make a valid character edit first.
        editor.value = "Saved Hero".into();
        editor.dirty = true;
        editor.select(&rt, "Str Mod").unwrap();
        assert_eq!(
            rt.eval("getField('PC Name').valueAsString").unwrap(),
            json!("Saved Hero")
        );

        // Read-only field disables editing in the sidebar model.
        assert!(editor.readonly);
        assert!(!editor.can_edit());
        assert!(!editor.dirty);
        assert_eq!(editor.value, "+2");

        // Even if a draft becomes dirty on a field whose commit fails (e.g. turned read-only),
        // discarding clears ONLY the pending draft without losing earlier committed edits.
        editor.value = "+9".into();
        editor.dirty = true;
        status = editor.commit_pending(&rt).unwrap_err().to_string();
        failed = true;
        assert!(editor.dirty);
        editor.discard(&rt, &mut status, &mut failed).unwrap();
        assert!(!failed);
        assert_eq!(status, "Draft discarded");
        assert!(!editor.dirty);
        assert_eq!(editor.value, "+2");

        // Navigation and saving now succeed and preserve the earlier character edit.
        editor.commit_pending(&rt).unwrap();
        rt.ready().unwrap();
        let out_path = dir.join("saved.pdf");
        pdf.save_new(&rt.snapshot().unwrap(), &out_path).unwrap();
        let reopened = Pdf::open(&out_path).unwrap();
        assert_eq!(reopened.fields["PC Name"].value, json!("Saved Hero"));
        assert_eq!(reopened.fields["Str Mod"].value, json!("+2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timer_revision_change_marks_document_unsaved_for_close_prompt() {
        let pdf = single_field_pdf("PC Name", "Initial");
        let rt = Runtime::new(&pdf, vec![], vec![], false, None, None).unwrap();
        let mut render_revision = rt.eval("__host.revision").unwrap().as_u64().unwrap();
        let mut unsaved = false;

        // A callback scheduled after a long action gets its entire delay.
        rt.eval("var tick = 0, tickCount = 0; __host.desktopNow = () => tick; app.setTimeOut('tickCount++', 100); tick = 120;")
            .unwrap();
        rt.eval("app.setTimeOut(\"getField('PC Name').value = 'Timer Updated';\", 50);")
            .unwrap();
        assert!(!sync_revision_state(
            &mut render_revision,
            rt.eval("__host.revision").unwrap().as_u64().unwrap(),
            &mut unsaved
        ));
        assert!(!unsaved);

        // A timer that was already waiting can run immediately. Its overdue
        // deadline must not rewind the clock for the later registration.
        assert_eq!(rt.eval("__host.desktopTimersDue()").unwrap(), true);
        rt.advance(0).unwrap();
        assert_eq!(rt.eval("tickCount").unwrap(), 1);
        assert_eq!(
            rt.eval("tick = 169; __host.desktopTimersDue()").unwrap(),
            false
        );
        assert_eq!(
            rt.eval("tick = 170; __host.desktopTimersDue()").unwrap(),
            true
        );
        assert_ne!(
            rt.eval("getField('PC Name').valueAsString").unwrap(),
            "Timer Updated"
        );
        rt.advance(0).unwrap();
        assert_eq!(
            rt.eval("getField('PC Name').valueAsString").unwrap(),
            json!("Timer Updated")
        );
        let next_rev = rt.eval("__host.revision").unwrap().as_u64().unwrap();
        assert!(sync_revision_state(
            &mut render_revision,
            next_rev,
            &mut unsaved
        ));
        assert!(
            unsaved,
            "timer-driven field change must mark document unsaved"
        );
    }

    #[test]
    fn toolbar_identity_follows_save_as() {
        if !crate::render::resolve_pdfium_path().is_file()
            && std::env::var_os("MPMB_PDFIUM").is_none()
        {
            return;
        }
        // Save As writes recent files. Isolate that history without changing other tests' environment.
        let Some(dir) = std::env::var_os("MPMB_TEST_TOOLBAR_DIR") else {
            let dir = std::env::temp_dir().join(format!("mpmb-toolbar-{}", now_millis()));
            std::fs::create_dir(&dir).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env("MPMB_TEST_TOOLBAR_DIR", &dir)
                .env("XDG_STATE_HOME", &dir)
                .env("LOCALAPPDATA", &dir)
                .status()
                .unwrap();
            std::fs::remove_dir_all(dir).unwrap();
            assert!(status.success());
            return;
        };
        let pdf = single_field_pdf("PC Name", "Initial");
        let source = PathBuf::from(dir).join("Original.pdf");
        pdf.doc
            .clone()
            .save_to(&mut std::fs::File::create_new(&source).unwrap())
            .unwrap();
        let source = source.canonicalize().unwrap();
        let pdf = Arc::new(Pdf::open(&source).unwrap());
        let mut reader = build_reader(pdf, ThemeMode::Dark, None).unwrap();
        let ctx = egui::Context::default();
        ctx.style_mut(|s| {
            s.interaction.tooltip_delay = 0.;
            s.interaction.show_tooltips_only_when_still = false;
        });
        let palette = Palette::for_mode(ThemeMode::Dark);
        let check = |reader: &mut Reader, path: &std::path::Path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            let mut input = egui::RawInput::default();
            // Hover the painted label and allow the tooltip a sizing frame.
            for _ in 0..4 {
                let out = ctx.run(input.clone(), |ctx| reader.draw_toolbar(ctx, &palette, 1));
                let text_at = |expected: &str| {
                    out.shapes.iter().find_map(|shape| match &shape.shape {
                        egui::Shape::Text(t) if t.galley.text() == expected => {
                            Some(t.visual_bounding_rect().center())
                        }
                        _ => None,
                    })
                };
                let label = text_at(name).expect("missing toolbar filename");
                if text_at(&path.to_string_lossy()).is_some() {
                    return;
                }
                input.events = vec![egui::Event::PointerMoved(label)];
            }
            panic!("missing tooltip for {}", path.display());
        };
        check(&mut reader, &source);
        let copy = source.with_file_name("Copy.pdf");
        reader.save_path = copy.to_string_lossy().into_owned();
        reader.start_save_copy(false, false);
        let start = std::time::Instant::now();
        while reader.rt.is_busy() {
            reader.finish_pending_action(&ctx);
            assert!(start.elapsed().as_secs() < 10);
            std::thread::yield_now();
        }
        assert!(copy.is_file(), "{:?}", reader.save_error);
        check(&mut reader, &copy);
    }

    #[test]
    fn deferred_close_after_failed_action_protects_only_completed_edits() {
        if !crate::render::resolve_pdfium_path().is_file()
            && std::env::var("MPMB_PDFIUM")
                .unwrap_or_default()
                .trim()
                .is_empty()
        {
            return;
        }
        let pdf = single_field_pdf("PC Name", "Initial");
        for (timer, edited) in [(false, true), (true, true), (false, false), (true, false)] {
            let mut reader = build_reader(Arc::clone(&pdf), ThemeMode::Dark, None).unwrap();
            let ctx = egui::Context::default();
            reader.bridge.attach_context(&ctx);
            let edit = if edited {
                "getField('PC Name').value = 'Completed';"
            } else {
                ""
            };
            let script = format!("{edit} app.alert('Waiting'); throw Error('action failed')");
            if timer {
                reader
                    .rt
                    .call(move |rt| rt.eval(&format!("app.setTimeOut({}, 1)", json!(script))))
                    .unwrap()
                    .unwrap();
            } else {
                reader.start_standard_action(move |rt| rt.eval(&script).map(|_| ()), false);
            }

            // Request close while the worker is blocked on the alert.
            let mut frame = eframe::Frame::_new_kittest();
            let start = std::time::Instant::now();
            let mut sent_close = false;
            while !sent_close || reader.rt.is_busy() {
                assert!(
                    start.elapsed() < std::time::Duration::from_secs(10),
                    "timer={timer}, edited={edited}"
                );
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960., 640.),
                    )),
                    ..Default::default()
                };
                if !sent_close && !reader.dialog_stack.is_empty() {
                    input
                        .viewports
                        .entry(egui::ViewportId::ROOT)
                        .or_default()
                        .events
                        .push(egui::ViewportEvent::Close);
                    sent_close = true;
                }
                let _ = ctx.run(input, |ctx| {
                    eframe::App::update(&mut reader, ctx, &mut frame)
                });
            }
            assert!(sent_close && !reader.pending_close);
            assert_eq!(
                reader.editor.value,
                if edited { "Completed" } else { "Initial" }
            );
            assert!(
                reader.status_is_error && reader.status.contains("action failed"),
                "{}",
                reader.status
            );
            assert_eq!(reader.confirm_close, edited, "timer={timer}");
            assert_eq!(reader.allow_close, !edited, "timer={timer}");
        }
    }

    #[test]
    fn save_after_dialog_drains_resume_chain_without_firing_background_timer() {
        let rt = Runtime::new(&class_test_pdf(), vec![], vec![], false, None, None).unwrap();
        rt.eval(
            r#"
            var tick = 0, events = [];
            __host.desktopNow = () => tick;
            app.setTimeOut("events.push('background')", 5000);
            tick = 3000; // Time spent in a validation dialog during Save Copy.
            this.delay = true;
            function resume() { events.push('resume'); this.delay = false; }
            app.setTimeOut("app.setTimeOut('resume()', 100)", 100);
            "#,
        )
        .unwrap();
        rt.ready().unwrap();
        assert_eq!(rt.eval("events").unwrap(), json!(["resume"]));
        assert_eq!(
            rt.eval("tick = 3010; __host.desktopTimersDue()").unwrap(),
            false
        );
        assert_eq!(
            rt.eval("tick = 5000; __host.desktopTimersDue()").unwrap(),
            true
        );
        rt.advance(0).unwrap();
        assert_eq!(rt.eval("events").unwrap(), json!(["resume", "background"]));
    }

    #[test]
    fn default_save_path_targets_writable_source_directory_without_overwriting() {
        let dir = std::env::temp_dir().join(format!("mpmb-default-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("Hero Sheet.pdf");
        std::fs::write(&src, b"orig").unwrap();
        let out = PathBuf::from(default_save_path(&src, 12345));
        assert_eq!(out.parent(), Some(dir.as_path()));
        assert_ne!(out, src);
        assert_eq!(
            out.file_name().and_then(|s| s.to_str()),
            Some("Hero Sheet-copy-12345.pdf")
        );
        let fallback = PathBuf::from(default_save_path(
            std::path::Path::new("/nonexistent-mpmb-dir-999/char.pdf"),
            67890,
        ));
        assert_eq!(fallback.parent(), Some(std::env::temp_dir().as_path()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn math_alphanumeric_display_fallback_preserves_stored_dialog_values_and_keys() {
        // Bold "5.5e version" + italic "sheet" (including U+210E Planck h) + bold digits "2024"
        let bold_55e = "\u{1D7D3}.\u{1D7D3}\u{1D41E} \u{1D42F}\u{1D41E}\u{1D42B}\u{1D42C}\u{1D422}\u{1D428}\u{1D427}";
        let italic_sheet = "\u{1D460}\u{210E}\u{1D452}\u{1D452}\u{1D461}";
        let bold_2024 = "\u{1D7D0}\u{1D7CE}\u{1D7D0}\u{1D7D2}";
        assert_eq!(readable_display_text(bold_55e), "5.5e version");
        assert_eq!(readable_display_text(italic_sheet), "sheet");
        assert_eq!(readable_display_text(bold_2024), "2024");
        assert_eq!(
            readable_display_text("Plain — text • 100%"),
            "Plain — text • 100%"
        );

        let raw_choice_key = format!("{bold_55e} ({bold_2024})");
        let ctx = egui::Context::default();
        let mut dialog = alert_dialog(None);
        dialog.values = BTreeMap::from([
            (
                "body".into(),
                json!(format!("Welcome to {bold_55e} {italic_sheet}")),
            ),
            ("srcs".into(), json!({ raw_choice_key.clone(): 1 })),
        ]);
        let desc = json!({
            "type": "view",
            "elements": [
                {"type": "static_text", "item_id": "body"},
                {"type": "list_box", "item_id": "srcs"}
            ]
        });
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                dialog.element(ui, &desc);
            });
        });
        let rendered_texts: Vec<String> = output
            .shapes
            .into_iter()
            .filter_map(|clipped| match clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(
            rendered_texts
                .iter()
                .any(|t| t.contains("Welcome to 5.5e version sheet")),
            "expected readable fallback in rendered dialog text: {rendered_texts:?}"
        );
        assert!(
            rendered_texts
                .iter()
                .any(|t| t.contains("5.5e version (2024)")),
            "expected readable fallback in rendered choice label: {rendered_texts:?}"
        );
        // Stored values and option keys must remain untouched.
        assert_eq!(
            dialog.values["body"],
            json!(format!("Welcome to {bold_55e} {italic_sheet}"))
        );
        assert_eq!(dialog.values["srcs"], json!({ raw_choice_key: 1 }));
    }

    #[test]
    fn launcher_invalid_existing_pdf_shows_error_and_allows_retry() {
        let dir = std::env::temp_dir().join(format!("mpmb-launcher-retry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let broken = dir.join("broken.pdf");
        std::fs::write(&broken, b"not a valid pdf file").unwrap();

        let valid = dir.join("valid.pdf");
        let mut doc = lopdf::Document::new();
        let page = doc.add_object(lopdf::dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()]
        });
        let pages = doc.add_object(lopdf::dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page.into()],
            "Count" => 1
        });
        doc.get_dictionary_mut(page).unwrap().set("Parent", pages);
        let form = doc.add_object(lopdf::dictionary! {"Fields" => Vec::<lopdf::Object>::new()});
        let root = doc.add_object(lopdf::dictionary! {
            "Type" => "Catalog",
            "Pages" => pages,
            "AcroForm" => form
        });
        doc.trailer.set("Root", root);
        doc.save(&valid).unwrap();

        let chosen = Arc::new(Mutex::new(None));
        let mut launcher = Launcher {
            chosen: Arc::clone(&chosen),
            status: String::new(),
            status_is_error: false,
            theme_mode: ThemeMode::Dark,
            theme_applied: Some(ThemeMode::Dark),
            recent_files: Vec::new(),
            recent_store: Some(dir.join("recent.json")),
        };
        let ctx = egui::Context::default();
        let p = theme::apply(&ctx, ThemeMode::Dark);

        // Attempt opening broken.pdf (same path used by manual Enter, browse, and drop).
        let out_fail = ctx.run(egui::RawInput::default(), |ctx| {
            assert!(!launcher.open_candidate(ctx, broken.clone(), "File not found"));
            egui::CentralPanel::default().show(ctx, |ui| launcher.draw_launcher(ui, &p));
        });
        assert!(launcher.status_is_error);
        assert!(
            launcher.status.contains("broken.pdf"),
            "{}",
            launcher.status
        );
        assert!(chosen.lock().unwrap().is_none());
        assert!(
            !out_fail.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::Close),
            "launcher must remain open after invalid PDF"
        );

        // Retrying with a valid PDF succeeds, returns parsed Pdf, and closes launcher.
        let out_ok = ctx.run(egui::RawInput::default(), |ctx| {
            assert!(launcher.open_candidate(ctx, valid.clone(), "File not found"));
        });
        assert!(!launcher.status_is_error);
        assert!(launcher.status.is_empty());
        let opened = chosen.lock().unwrap().take().expect("valid PDF chosen");
        assert_eq!(opened.0.path, valid.canonicalize().unwrap());
        assert!(out_ok.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn class_test_pdf() -> Arc<Pdf> {
        single_field_pdf("Class and Levels", "Fighter 1")
    }

    fn single_field_pdf(name: &str, value: &str) -> Arc<Pdf> {
        let mut doc = lopdf::Document::new();
        let page = doc.add_object(lopdf::dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()]
        });
        let pages = doc.add_object(lopdf::dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page.into()],
            "Count" => 1
        });
        doc.get_dictionary_mut(page).unwrap().set("Parent", pages);
        let field = doc.add_object(lopdf::dictionary! {
            "FT" => "Tx",
            "T" => lopdf::Object::string_literal(name),
            "V" => lopdf::Object::string_literal(value),
            "Subtype" => "Widget",
            "Rect" => vec![10.into(), 10.into(), 120.into(), 30.into()],
            "P" => page,
            "F" => 4
        });
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", vec![field.into()]);
        let form = doc.add_object(lopdf::dictionary! {"Fields" => vec![field.into()]});
        let root = doc.add_object(lopdf::dictionary! {
            "Type" => "Catalog",
            "Pages" => pages,
            "AcroForm" => form
        });
        doc.trailer.set("Root", root);

        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        Arc::new(Pdf::open_bytes("Cargo.toml".into(), &bytes).unwrap())
    }

    #[test]
    fn noop_dialog_and_print_cancellations_do_not_dirty_clean_sheet_while_real_changes_do() {
        let pdf = class_test_pdf();
        let rt = Runtime::new(
            &pdf,
            vec![json!({"result": "cancel"}), json!({"result": "cancel"})],
            vec![],
            false,
            None,
            None,
        )
        .unwrap();
        let (rev0, dirty0) = query_runtime_state(&rt);
        let mut render_revision = rev0.unwrap();
        let mut last_js_dirty = dirty0.unwrap();
        let mut unsaved = false;

        // 1. Clean document -> Classes dialog Escape (cancel) leaves sheet clean.
        rt.eval("app.execDialog({description:{name:'Classes',elements:[]}});")
            .unwrap();
        let (rev1, dirty1) = query_runtime_state(&rt);
        assert!(!sync_runtime_dirty(
            &mut render_revision,
            &mut last_js_dirty,
            rev1,
            dirty1,
            &mut unsaved
        ));
        assert!(!unsaved);

        // 2. Clean document -> Print selection Cancel leaves sheet clean.
        rt.eval("app.execDialog({description:{name:'Print Selection',elements:[]}});")
            .unwrap();
        let (rev2, dirty2) = query_runtime_state(&rt);
        assert!(!sync_runtime_dirty(
            &mut render_revision,
            &mut last_js_dirty,
            rev2,
            dirty2,
            &mut unsaved
        ));
        assert!(!unsaved);

        // 3. Action not tracked by revision (explicit JS dirty=true) marks unsaved.
        rt.eval("dirty = true;").unwrap();
        let (rev3, dirty3) = query_runtime_state(&rt);
        assert_eq!(rev3, Some(render_revision));
        assert!(sync_runtime_dirty(
            &mut render_revision,
            &mut last_js_dirty,
            rev3,
            dirty3,
            &mut unsaved
        ));
        assert!(unsaved);

        // 4. Subsequent no-op never clears prior unsaved state.
        let (rev4, dirty4) = query_runtime_state(&rt);
        assert!(!sync_runtime_dirty(
            &mut render_revision,
            &mut last_js_dirty,
            rev4,
            dirty4,
            &mut unsaved
        ));
        assert!(unsaved);

        // 5. After saving resets unsaved + dirty, a real field edit marks unsaved again.
        unsaved = false;
        rt.eval("dirty = false;").unwrap();
        last_js_dirty = false;
        rt.user_edit("Class and Levels", &json!("Fighter 2"))
            .unwrap();
        let (rev5, dirty5) = query_runtime_state(&rt);
        assert!(sync_runtime_dirty(
            &mut render_revision,
            &mut last_js_dirty,
            rev5,
            dirty5,
            &mut unsaved
        ));
        assert!(unsaved);

        // 6. Query failure conservatively preserves safety by marking unsaved.
        unsaved = false;
        assert!(sync_runtime_dirty(
            &mut render_revision,
            &mut last_js_dirty,
            None,
            Some(false),
            &mut unsaved
        ));
        assert!(unsaved);
    }

    #[test]
    fn save_copy_suggests_fresh_adjacent_path_and_formats_existing_target_errors() {
        let dir = std::env::temp_dir().join(format!("mpmb-save-fresh-{}", std::process::id()));
        let sub = dir.join("exports");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&sub).unwrap();
        let src = dir.join("Fighter.pdf");
        std::fs::write(&src, b"original").unwrap();

        let first = PathBuf::from(next_unused_save_path("", &src, 1000));
        assert_eq!(first, dir.join("Fighter-copy-1000.pdf"));
        std::fs::write(&first, b"saved1").unwrap();

        // Same millisecond collision increments cleanly without stacking -copy- suffixes.
        let second = PathBuf::from(next_unused_save_path(&first.to_string_lossy(), &src, 1000));
        assert_eq!(second, dir.join("Fighter-copy-1000-2.pdf"));
        assert!(!second.exists());

        // Saving into a custom subdirectory keeps the next suggestion adjacent in that directory.
        let custom = sub.join("hero.pdf");
        std::fs::write(&custom, b"saved2").unwrap();
        let third = PathBuf::from(next_unused_save_path(&custom.to_string_lossy(), &src, 2000));
        assert_eq!(third, sub.join("hero-copy-2000.pdf"));

        // Existing targets (including the current PDF) are allowed so Save As can overwrite
        // after OS confirmation, while directories and blank paths are still rejected.
        assert_eq!(
            validate_desktop_save_target(&src.to_string_lossy()).unwrap(),
            src
        );
        assert_eq!(
            validate_desktop_save_target(&first.to_string_lossy()).unwrap(),
            first
        );
        assert!(validate_desktop_save_target(&dir.to_string_lossy()).is_err());
        assert!(validate_desktop_save_target("   ").is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_filename_enter_submits_once_clears_stale_error_and_prevents_key_bleed() {
        let ctx = egui::Context::default();
        let mut path = "/tmp/existing.pdf".to_owned();
        let mut save_error = Some("File already exists: /tmp/existing.pdf".to_owned());
        let mut focus = true;
        let mut submit_count = 0usize;
        let mut leaked_enter = false;

        fn run_frame(
            ctx: &egui::Context,
            path: &mut String,
            save_error: &mut Option<String>,
            focus: &mut bool,
            submit_count: &mut usize,
            leaked_enter: &mut bool,
            events: Vec<egui::Event>,
        ) {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let submitted = save_path_input_row(ui, path, save_error, focus, 320.0);
                        if submitted {
                            *submit_count += 1;
                        }
                        if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            *leaked_enter = true;
                        }
                    });
                },
            );
        }

        // Frame 0: focus the filename input.
        run_frame(
            &ctx,
            &mut path,
            &mut save_error,
            &mut focus,
            &mut submit_count,
            &mut leaked_enter,
            vec![],
        );
        assert!(!focus);
        assert!(save_error.is_some());

        // Frame 1: editing clears the stale path error.
        run_frame(
            &ctx,
            &mut path,
            &mut save_error,
            &mut focus,
            &mut submit_count,
            &mut leaked_enter,
            vec![egui::Event::Text("2".into())],
        );
        assert_eq!(path, "/tmp/existing.pdf2");
        assert!(save_error.is_none());
        assert_eq!(submit_count, 0);

        // Frame 2: pressing Enter submits once and consumes Enter (no bleed).
        run_frame(
            &ctx,
            &mut path,
            &mut save_error,
            &mut focus,
            &mut submit_count,
            &mut leaked_enter,
            vec![draft_key(egui::Key::Enter, egui::Modifiers::NONE)],
        );
        assert_eq!(submit_count, 1);
        assert!(!leaked_enter, "Enter must be consumed to avoid key bleed");

        // Frame 3: idle frame does not double-submit.
        run_frame(
            &ctx,
            &mut path,
            &mut save_error,
            &mut focus,
            &mut submit_count,
            &mut leaked_enter,
            vec![],
        );
        assert_eq!(submit_count, 1);
    }

    #[test]
    fn tall_wide_dialog_pins_primary_apply_action_visible_at_default_and_small_sizes() {
        let mut elements: Vec<Value> = (0..40)
            .map(|i| json!({"type":"check_box","item_id":format!("cb{i:02}"),"name":format!("Source Book Entry {i}")}))
            .collect();
        elements.push(json!({
            "type": "view",
            "align_children": "align_distribute",
            "elements": [
                {
                    "type": "static_text",
                    "item_id": "tx02",
                    "wrap_name": true,
                    "width": 510,
                    "name": "Select which official and third-party sourcebooks are included or excluded before applying changes to the sheet."
                },
                {
                    "type": "ok_cancel",
                    "item_id": "appl",
                    "ok_name": "Apply"
                }
            ]
        }));
        let desc = json!({"name": "SOURCE MATERIAL SELECTION", "elements": elements});

        for (w, h) in [(960.0_f32, 720.0_f32), (420.0_f32, 320.0_f32)] {
            let ctx = egui::Context::default();
            let p = theme::apply(&ctx, ThemeMode::Dark);
            let mut dialog = alert_dialog(None);
            dialog.description = desc.clone();
            dialog.focus = Some("appl".into());
            let mut reply = None;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(w, h),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            reply = dialog.render_dialog_body_and_footer(ui, &p, 1);
                        });
                },
            );
            let apply_rects: Vec<egui::Rect> = output
                .shapes
                .into_iter()
                .filter_map(|c| match c.shape {
                    egui::Shape::Text(t) if t.galley.text() == "Apply" => {
                        Some(t.visual_bounding_rect())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(apply_rects.len(), 1, "Apply must appear once ({w}x{h})");
            let rect = apply_rects[0];
            assert!(
                rect.left() >= 0.0 && rect.right() <= w && rect.top() >= 0.0 && rect.bottom() <= h,
                "Apply button {rect:?} must be reachable without scrolling in {w}x{h}"
            );
            // Focused primary Apply responds to Enter on next frame.
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(w, h),
                    )),
                    events: vec![draft_key(egui::Key::Enter, egui::Modifiers::NONE)],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            reply = dialog.render_dialog_body_and_footer(ui, &p, 1);
                        });
                },
            );
            assert_eq!(reply, Some(json!({"result":"ok"})));
        }
    }

    #[test]
    fn desktop_runtime_keeps_same_modal_slot_across_callbacks_and_nested_alerts() {
        let pdf = class_test_pdf();
        let (dialog_tx, dialog_rx) = mpsc::channel();
        let bridge = Arc::new(DesktopBridge::new(dialog_tx));
        let ctx = egui::Context::default();
        bridge.attach_context(&ctx);
        let mut rt =
            DesktopRuntime::spawn(Arc::clone(&pdf), vec![], vec![], Arc::clone(&bridge)).unwrap();

        // A document getter reached from a synchronous query must not
        // deadlock the event loop waiting for the user.
        assert!(rt
            .call(|rt| rt.eval("app.alert('unexpected')"))
            .unwrap()
            .is_err());
        assert!(dialog_rx.try_recv().is_err());

        // Launch a multi-callback dialog on the worker thread (mimicking Classes + and a nested alert).
        assert!(rt.start_action(|rt| {
            let result = rt
                .eval(
                    r#"
                    var lvl = 1;
                    var r = app.execDialog({
                        description: {
                            name: 'CLASS SELECTION',
                            elements: [
                                {type: 'static_text', item_id: 'lvTx', name: '1'},
                                {type: 'button', item_id: 'bInc', name: '+'},
                                {type: 'button', item_id: 'bInf', name: 'Info'},
                                {type: 'ok_cancel', item_id: 'appl', ok_name: 'Apply'}
                            ]
                        },
                        initialize(d) { d.load({lvTx: String(lvl)}); },
                        bInc(d) { lvl += 1; d.load({lvTx: String(lvl)}); },
                        bInf(d) { app.alert({cTitle: 'Info', cMsg: 'Nested alert', nType: 0}); },
                        commit(d) { getField('Class and Levels').value = 'Fighter ' + lvl; }
                    });
                    r
                    "#,
                )
                .map(|_| ());
            ActionCompletion::Standard {
                result,
                committed_draft: false,
                select_field: None,
                refresh_combat: false,
                reveal_canvas_editor: false,
                close_canvas_editor: false,
                target_editor_location: None,
                mark_unsaved: false,
                target_page: None,
            }
        }));
        assert!(
            rt.is_busy(),
            "main thread must return immediately while dialog runs"
        );

        assert!(rt.call(|_| ()).is_err());
        let mut stack: Vec<ModalDialogSlot> = Vec::new();
        let mut next_id = 0u64;
        let recv_event = |rx: &mpsc::Receiver<DialogEvent>,
                          stack: &mut Vec<ModalDialogSlot>,
                          next_id: &mut u64| {
            let ev = rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("expected dialog event");
            apply_dialog_event(ev, stack, next_id, ThemeMode::Dark);
        };

        // 1. Initial Classes dialog arrives as slot id=1 with lvl="1".
        recv_event(&dialog_rx, &mut stack, &mut next_id);
        assert_eq!(stack.len(), 1);
        assert_eq!(stack[0].id, 1);
        assert_eq!(stack[0].dialog.values["lvTx"], json!("1"));

        // 2. Click '+' callback: reuses the exact same slot id=1 (preserving resize & scroll).
        stack[0]
            .reply_tx
            .take()
            .unwrap()
            .send(Ok(
                json!({"event": "bInc", "values": stack[0].dialog.values}),
            ))
            .unwrap();
        recv_event(&dialog_rx, &mut stack, &mut next_id);
        assert_eq!(stack.len(), 1);
        assert_eq!(stack[0].id, 1, "callback must reuse the same dialog slot");
        assert_eq!(stack[0].dialog.values["lvTx"], json!("2"));

        // 3. Click 'Info' opening a nested alert: pushes alert on top without losing slot id=1.
        stack[0]
            .reply_tx
            .take()
            .unwrap()
            .send(Ok(
                json!({"event": "bInf", "values": stack[0].dialog.values}),
            ))
            .unwrap();
        recv_event(&dialog_rx, &mut stack, &mut next_id);
        assert_eq!(stack.len(), 2);
        assert!(stack[1].is_alert);
        stack[1]
            .reply_tx
            .take()
            .unwrap()
            .send(Ok(json!({"event": "btn1", "values": {}})))
            .unwrap();
        // PopAlert removes the alert, then Classes resumes in slot id=1.
        recv_event(&dialog_rx, &mut stack, &mut next_id);
        assert_eq!(stack.len(), 1);
        recv_event(&dialog_rx, &mut stack, &mut next_id);
        assert_eq!(stack.len(), 1);
        assert_eq!(
            stack[0].id, 1,
            "outer dialog slot must survive nested alert"
        );

        // 4. Click Apply ('ok'): worker finishes and updates the field.
        stack[0]
            .reply_tx
            .take()
            .unwrap()
            .send(Ok(
                json!({"result": "ok", "values": stack[0].dialog.values}),
            ))
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let completion = loop {
            if let Some(done) = rt.try_finish_action() {
                break done;
            }
            assert!(std::time::Instant::now() < deadline, "action timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert!(!rt.is_busy());
        match completion {
            ActionCompletion::Standard { result, .. } => result.unwrap(),
            _ => panic!("unexpected completion variant"),
        }
        let val = rt
            .call(|rt| rt.eval("getField('Class and Levels').valueAsString"))
            .unwrap()
            .unwrap();
        assert_eq!(val, json!("Fighter 2"));
        drop(rt);
    }

    #[test]
    fn readonly_edit_text_and_zero_width_display_fallback_preserve_stored_values() {
        assert_eq!(
            readable_display_text(
                "\u{200B}\u{200B}• \u{1D5E1}\u{1D5D8}\u{1D5EA}\u{2002}Antimatter rifle"
            ),
            "• NEW Antimatter rifle"
        );
        let raw_value = "• \u{1D5E1}\u{1D5D8}\u{1D5EA} Antimatter rifle (DMG'24 73)";
        let ctx = egui::Context::default();
        let mut dialog = Dialog {
            description: json!({
                "name": "Sources",
                "elements": [{
                    "type": "edit_text",
                    "item_id": "excl",
                    "multiline": true,
                    "readonly": true
                }]
            }),
            values: BTreeMap::from([("excl".to_owned(), json!(raw_value))]),
            enabled: json!({}),
            visible: json!({}),
            red: json!({}),
            popup_options: BTreeMap::new(),
            images: BTreeMap::new(),
            result: Arc::new(Mutex::new(json!({}))),
            capture_requested: false,
            theme_mode: ThemeMode::Dark,
            theme_applied: false,
            focus: None,
            focus_requested: false,
            edited_controls: BTreeSet::new(),
            alert_type: None,
            menu_search: String::new(),
            menu_search_focused: false,
            menu_highlight: 0,
            list_filters: BTreeMap::new(),
        };
        let mut rendered = Vec::new();
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let desc = dialog.description.clone();
                let _ = dialog.element(ui, &desc);
            });
        });
        for shape in &out.shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                rendered.push(text.galley.text().to_owned());
            }
        }
        assert!(
            rendered.iter().any(|s| s.contains("NEW Antimatter rifle")),
            "expected readable fallback in readonly edit_text: {rendered:?}"
        );
        assert_eq!(dialog.values["excl"], json!(raw_value));
    }

    #[test]
    fn recent_files_persist_deduplicate_and_filter_missing() {
        let dir = std::env::temp_dir().join(format!("mpmb-recent-test-{}", now_millis()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join("recent.json");
        let a = dir.join("a.pdf");
        let b = dir.join("b.pdf");
        std::fs::write(&a, b"%PDF-1.4\n").unwrap();
        std::fs::write(&b, b"%PDF-1.4\n").unwrap();
        record_recent_file_in(&store, &a);
        record_recent_file_in(&store, &b);
        record_recent_file_in(&store, &a);
        let loaded = load_recent_files_from(&store);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0], a.canonicalize().unwrap());
        assert_eq!(loaded[1], b.canonicalize().unwrap());
        std::fs::remove_file(&b).unwrap();
        let after_delete = load_recent_files_from(&store);
        assert_eq!(after_delete, vec![a.canonicalize().unwrap()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_highlight_color_parses_acrobat_spaces_and_respects_enabled() {
        assert_eq!(
            parse_runtime_highlight_color(
                &json!({"enabled": false, "color": ["RGB", 0.9, 0.9, 1.0]})
            ),
            None
        );
        assert_eq!(
            parse_runtime_highlight_color(&json!({"enabled": true, "color": ["T"]})),
            None
        );
        let default_blue = parse_runtime_highlight_color(
            &json!({"enabled": true, "color": ["RGB", 0.9, 0.9, 1.0]}),
        )
        .expect("RGB highlight");
        assert!(default_blue.b() > default_blue.r() && default_blue.a() > 0);
        let gray = parse_runtime_highlight_color(&json!({"enabled": true, "color": ["G", 0.85]}))
            .expect("Grayscale highlight");
        assert_eq!(gray.r(), gray.g());
        assert_eq!(gray.g(), gray.b());
        let cmyk = parse_runtime_highlight_color(
            &json!({"enabled": true, "color": ["CMYK", 0.0, 0.2, 0.2, 0.0]}),
        )
        .expect("CMYK highlight");
        assert!(cmyk.r() > cmyk.g() && cmyk.r() > cmyk.b());
    }

    #[test]
    fn alt_menu_keyboard_navigation_enters_and_navigates_submenus() {
        let mut nav = MenuNav::default();
        nav.open_root();
        assert!(nav.open && nav.depth == 0 && nav.active_category() == Some(TopMenu::File));
        // Alt+F jumps straight into File level 1 at Open PDF…
        nav.open_category(TopMenu::File);
        assert_eq!(nav.depth, 1);
        assert_eq!(nav.item_index, 0);
        // Down moves to Open Recent; Right enters Open Recent submenu (level 2)
        nav.step_down(4, 4, 0);
        assert_eq!(nav.item_index, 1);
        nav.step_right(true, 3);
        assert_eq!(nav.depth, 2);
        assert_eq!(nav.sub_index, 0);
        nav.step_down(4, 4, 3);
        assert_eq!(nav.sub_index, 1);
        nav.step_up(4, 4, 3);
        assert_eq!(nav.sub_index, 0);
        // Left steps back through level 1 -> level 0
        nav.step_left();
        assert_eq!(nav.depth, 1);
        nav.step_left();
        assert_eq!(nav.depth, 0);
        nav.step_down(4, 4, 0);
        assert_eq!(nav.active_category(), Some(TopMenu::View));
    }

    #[test]
    fn editable_field_tab_order_skips_readonly_and_buttons_and_steps_both_ways() {
        let widgets = vec![
            json!({"name": "Show Buttons", "type": "button", "readonly": false}),
            json!({"name": "PC Name", "type": "text", "readonly": false}),
            json!({"name": "Str Mod", "type": "text", "readonly": true}),
            json!({"name": "Class", "type": "combobox", "readonly": false}),
            json!({"name": "PC Name", "type": "text", "readonly": false}), // duplicate widget
        ];
        let fields = editable_field_names_from_widgets(&widgets);
        assert_eq!(fields, vec!["PC Name".to_string(), "Class".to_string()]);
        assert_eq!(
            next_editable_field_name(&fields, None, true).as_deref(),
            Some("PC Name")
        );
        assert_eq!(
            next_editable_field_name(&fields, Some("PC Name"), true).as_deref(),
            Some("Class")
        );
        assert_eq!(next_editable_field_name(&fields, Some("Class"), true), None);
        assert_eq!(
            next_editable_field_name(&fields, Some("Class"), false).as_deref(),
            Some("PC Name")
        );
        assert_eq!(
            next_editable_field_name(&fields, Some("PC Name"), false),
            None
        );
    }

    #[test]
    fn option_leaves_and_select_option_support_boolean_popup_entries() {
        let mut popup = json!({
            "*7th ability*": true,
            "Honor": false,
            "Sanity": false,
        });
        let mut leaves = Vec::new();
        option_leaves(&popup, &mut Vec::new(), &mut leaves);
        assert_eq!(
            leaves,
            vec![
                (vec!["*7th ability*".into()], 1),
                (vec!["Honor".into()], -1),
                (vec!["Sanity".into()], -1),
            ]
        );
        select_option(&mut popup, &["Honor".into()], false);
        assert_eq!(popup["*7th ability*"], json!(false));
        assert_eq!(popup["Honor"], json!(true));
        assert_eq!(popup["Sanity"], json!(false));
    }

    #[test]
    fn centered_column_headers_do_not_push_sibling_columns_offscreen() {
        let mut dialog = Dialog::from_request(
            &json!({
                "description": {
                    "name": "SOURCE SELECTION DIALOG",
                    "elements": [{
                        "type": "cluster",
                        "name": "The Sourcebooks",
                        "elements": [{
                            "type": "view",
                            "align_children": "align_row",
                            "elements": [
                                {
                                    "type": "view",
                                    "elements": [
                                        { "type": "static_text", "name": "Excluded from the automation", "alignment": "align_center" },
                                        { "type": "hier_list_box", "item_id": "ExcL", "width": 250, "height": 200 }
                                    ]
                                },
                                {
                                    "type": "view",
                                    "elements": [
                                        { "type": "button", "item_id": "bInc", "name": "Include >>" },
                                        { "type": "button", "item_id": "bExc", "name": "<< Exclude" }
                                    ]
                                },
                                {
                                    "type": "view",
                                    "elements": [
                                        { "type": "static_text", "name": "Included in the automation", "alignment": "align_center" },
                                        { "type": "hier_list_box", "item_id": "IncL", "width": 250, "height": 200 }
                                    ]
                                }
                            ]
                        }]
                    }, {
                        "type": "ok_cancel",
                        "ok_name": "Apply"
                    }]
                },
                "values": {
                    "ExcL": { "Legacy": { "Book A": -1 } },
                    "IncL": { "Core": { "PHB": 1 } }
                },
                "enabled": {},
                "visible": {},
                "red": {}
            }),
            ThemeMode::Dark,
        );
        let ctx = egui::Context::default();
        let desc = dialog.description.clone();
        let mut content_max_x = 0.0_f32;
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::pos2(0.0, 0.0),
                        egui::vec2(960.0, 720.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let resp = ui.scope(|ui| {
                            let _ = dialog.element(ui, &desc);
                        });
                        content_max_x = resp.response.rect.right();
                    });
                },
            );
        }
        assert!(
            content_max_x <= 960.0,
            "multi-column dialog with centered headers must fit within 960px (got {content_max_x})"
        );
    }

    #[test]
    fn static_text_centers_and_right_aligns_within_measured_column() {
        let mut dialog = Dialog::from_request(
            &json!({
                "description": {
                    "name": "ALIGNMENT TEST",
                    "elements": [{
                        "type": "view",
                        "align_children": "align_row",
                        "elements": [
                            {
                                "type": "view",
                                "elements": [
                                    { "type": "static_text", "item_id": "wide", "name": "Wide Left Column Header" },
                                    { "type": "static_text", "item_id": "rght", "name": "Right:", "alignment": "align_right" }
                                ]
                            },
                            {
                                "type": "view",
                                "elements": [
                                    { "type": "static_text", "item_id": "pbhd", "name": "Point Buy", "wrap_name": true, "alignment": "align_center" },
                                    { "type": "static_text", "item_id": "pbvl", "name": "0", "alignment": "align_center" }
                                ]
                            }
                        ]
                    }]
                },
                "values": {},
                "enabled": {},
                "visible": {},
                "red": {}
            }),
            ThemeMode::Dark,
        );
        let ctx = egui::Context::default();
        let desc = dialog.description.clone();
        let run_two_frames = |dialog: &mut Dialog| -> (BTreeMap<String, (egui::Rect, usize)>, f32) {
            let mut last_output = None;
            let mut total_w = 0.0_f32;
            for _ in 0..2 {
                last_output = Some(ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::pos2(0.0, 0.0),
                            egui::vec2(640.0, 240.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let resp = ui.scope(|ui| {
                                let _ = dialog.element(ui, &desc);
                            });
                            total_w = resp.response.rect.width();
                        });
                    },
                ));
            }
            let mut rects: BTreeMap<String, (egui::Rect, usize)> = BTreeMap::new();
            for clipped in &last_output.unwrap().shapes {
                if let egui::Shape::Text(text) = &clipped.shape {
                    rects.insert(
                        text.galley.text().to_owned(),
                        (text.visual_bounding_rect(), text.galley.rows.len()),
                    );
                }
            }
            (rects, total_w)
        };

        let (rects, total_w) = run_two_frames(&mut dialog);
        let left_hdr = rects["Wide Left Column Header"].0;
        let right_lbl = rects["Right:"].0;
        let pb_hdr = rects["Point Buy"].0;
        let pb_val = rects["0"].0;
        assert!(
            total_w < 350.0,
            "wrapped align_center label must not explode row width to wrap_budget (got {total_w})"
        );
        assert!(
            pb_hdr.left() >= left_hdr.right(),
            "wrapped align_center column must not spill left into sibling: {pb_hdr:?} vs {left_hdr:?}"
        );
        assert!(
            (right_lbl.right() - left_hdr.right()).abs() < 4.0,
            "align_right should align to column right edge: {right_lbl:?} vs {left_hdr:?}"
        );
        assert!(
            (pb_val.center().x - pb_hdr.center().x).abs() < 4.0,
            "align_center should center under column header: {pb_val:?} vs {pb_hdr:?}"
        );

        // Hiding the wide sibling must shrink the column (no high-water-mark latch).
        dialog.visible["wide"] = json!(false);
        let (shrunk_rects, shrunk_w) = run_two_frames(&mut dialog);
        assert!(
            shrunk_w + 40.0 < total_w,
            "hiding wide sibling must shrink column width: before={total_w}, after={shrunk_w}"
        );
        assert!(
            shrunk_rects["Right:"].0.left() < right_lbl.left() - 40.0,
            "align_right label should move left when column shrinks"
        );

        // Dynamically widening an unwrapped align_center label must extend on one line.
        dialog
            .values
            .insert("pbvl".into(), json!("Over the point buy limit"));
        let (grown_rects, _) = run_two_frames(&mut dialog);
        let (grown, grown_rows) = grown_rects["Over the point buy limit"];
        assert_eq!(
            grown_rows, 1,
            "unwrapped align_center label must extend on one line instead of wrapping: {grown:?}"
        );
    }

    #[test]
    fn listbox_arrow_navigation_moves_selection_within_single_tab_stop() {
        let mut dialog = Dialog::from_request(
            &json!({
                "description": {
                    "name": "LIST TEST",
                    "elements": [
                        {
                            "type": "hier_list_box",
                            "item_id": "ExcL",
                            "width": 250,
                            "height": 200
                        },
                        {
                            "type": "button",
                            "item_id": "NextBtn",
                            "name": "Next"
                        }
                    ]
                },
                "values": {
                    "ExcL": {
                        "Book A": 1,
                        "Book B": -2,
                        "Book C": -3
                    }
                },
                "focus": "ExcL",
                "enabled": {},
                "visible": {},
                "red": {}
            }),
            ThemeMode::Dark,
        );
        let ctx = egui::Context::default();
        let desc = dialog.description.clone();
        // Frame 1: initial focus lands on the list box; Frame 2: arms focus lock filter.
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = dialog.element(ui, &desc);
                });
            });
        }
        // Frame 2 & 3: consecutive ArrowDown presses stay locked in the list box
        // (do not jump focus to the sibling button below).
        for (expected_a, expected_b, expected_c) in [(-1, 2, -3), (-1, -2, 3)] {
            let mut reply = None;
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key: egui::Key::ArrowDown,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    reply = dialog.element(ui, &desc);
                });
            });
            assert_eq!(reply, Some(json!({"event": "ExcL"})));
            assert_eq!(dialog.values["ExcL"]["Book A"], json!(expected_a));
            assert_eq!(dialog.values["ExcL"]["Book B"], json!(expected_b));
            assert_eq!(dialog.values["ExcL"]["Book C"], json!(expected_c));
        }
    }

    #[test]
    fn multiline_enter_commits_and_shift_enter_inserts_newline() {
        let ctx = egui::Context::default();
        let edit_id = egui::Id::new("test-multiline-enter");
        let mut text = "Line 1".to_owned();

        // Frame 1: focus the multiline TextEdit.
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let resp = ui.add(egui::TextEdit::multiline(&mut text).id(edit_id));
                resp.request_focus();
            });
        });

        // Frame 2: Shift+Enter (even when Shift is released before frame end, so
        // RawInput.modifiers is NONE while the Enter event carries SHIFT) inserts a
        // newline and does NOT commit.
        let mut committed = false;
        let mut shift_enter = egui::RawInput::default();
        shift_enter.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::SHIFT,
        });
        let _ = ctx.run(shift_enter, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                committed = consume_multiline_commit_enter(ui, edit_id);
                ui.add(egui::TextEdit::multiline(&mut text).id(edit_id));
            });
        });
        assert!(!committed, "Shift+Enter must not commit");
        assert_eq!(text, "Line 1\n", "Shift+Enter must insert a newline");

        // Frame 3: Type "Line 2" + plain Enter in same frame -> commits without trailing newline.
        let mut plain_enter = egui::RawInput::default();
        plain_enter.events.push(egui::Event::Text("Line 2".into()));
        plain_enter.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(plain_enter, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                committed = consume_multiline_commit_enter(ui, edit_id);
                ui.add(egui::TextEdit::multiline(&mut text).id(edit_id));
            });
        });
        assert!(committed, "Plain Enter must commit");
        assert_eq!(
            text, "Line 1\nLine 2",
            "Plain Enter must preserve same-frame text without appending a newline"
        );

        // Reveal frame: requesting focus before consuming Enter preserves first-frame text + Enter.
        let reveal_ctx = egui::Context::default();
        let reveal_id = egui::Id::new("test-multiline-reveal");
        let mut reveal_text = String::new();
        let mut reveal_committed = false;
        let mut first_frame = egui::RawInput::default();
        first_frame.events.push(egui::Event::Text("Fast".into()));
        first_frame.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = reveal_ctx.run(first_frame, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.memory_mut(|m| m.request_focus(reveal_id));
                reveal_committed = consume_multiline_commit_enter(ui, reveal_id);
                ui.add(egui::TextEdit::multiline(&mut reveal_text).id(reveal_id));
            });
        });
        assert!(reveal_committed, "Reveal-frame Enter must commit");
        assert_eq!(
            reveal_text, "Fast",
            "Reveal-frame text before Enter must be preserved"
        );
    }

    #[test]
    fn pdf_cr_newlines_normalize_for_multiline_editing_and_boolean_fields_never_open_text_editor() {
        assert_eq!(
            pdf_text_to_editor_text("Line 1\rLine 2\r\nLine 3\nLine 4"),
            "Line 1\nLine 2\nLine 3\nLine 4"
        );

        let mut editor = SidebarEditor::new("Proficient");
        editor.kind = "checkbox".into();
        assert!(!editor.can_edit());
        editor.kind = "radiobutton".into();
        assert!(!editor.can_edit());
        editor.kind = "button".into();
        assert!(!editor.can_edit());
        editor.kind = "text".into();
        assert!(editor.can_edit());
        editor.kind = "combobox".into();
        assert!(editor.can_edit());
        editor.readonly = true;
        assert!(!editor.can_edit());

        // Fixed PDF point size scales proportionally; auto-size (0.0) adapts to rect height / multiline.
        assert!((in_place_font_px(10.0, 1.5, 24.0, false) - 15.0).abs() < 1e-3);
        assert!(in_place_font_px(0.0, 1.0, 20.0, false) >= 12.0);
        assert!(in_place_font_px(0.0, 1.5, 200.0, true) >= 14.0);
    }

    #[test]
    fn keyword_search_filters_and_ranks_feats_magic_items_and_popup_menus() {
        let items = vec![
            ("".into(), "".into()),
            ("Bag of Devouring".into(), "Bag of Devouring".into()),
            ("Bag of Holding".into(), "Bag of Holding".into()),
            ("Cloak of Protection".into(), "Cloak of Protection".into()),
            ("Ring of Protection".into(), "Ring of Protection".into()),
            ("Great Weapon Master".into(), "Great Weapon Master".into()),
        ];
        let bag_hits = filter_choice_items(&items, "bag hold");
        assert_eq!(bag_hits.len(), 1);
        assert_eq!(bag_hits[0].1, "Bag of Holding");

        let prot_hits = filter_choice_items(&items, "cloak prot");
        assert_eq!(prot_hits.len(), 1);
        assert_eq!(prot_hits[0].1, "Cloak of Protection");

        let feat_hits = filter_choice_items(&items, "weapon master");
        assert_eq!(feat_hits.len(), 1);
        assert_eq!(feat_hits[0].1, "Great Weapon Master");

        // Nested MPMB popup menu (> 8 items) exposes searchable leaf items with breadcrumbs.
        let mut elements = Vec::new();
        for i in 0..10 {
            elements.push(json!({
                "type": "button",
                "item_id": format!("menu{i}"),
                "name": if i == 7 { "Cloak of Protection" } else { "Other Item" }
            }));
        }
        let mut dialog = Dialog::from_request(
            &json!({
                "description": {
                    "name": "MPMB menu",
                    "elements": [
                        {
                            "type": "cluster",
                            "item_id": "cat0",
                            "name": "Wondrous Item",
                            "elements": elements
                        }
                    ]
                },
                "values": {},
                "enabled": {},
                "visible": {},
                "red": {}
            }),
            ThemeMode::Dark,
        );
        dialog.menu_search = "wondrous cloak".into();
        assert!(dialog.has_active_menu_search());
        let ctx = egui::Context::default();
        let palette = Palette::for_mode(ThemeMode::Dark);
        let mut reply = None;
        let mut esc_input = egui::RawInput::default();
        esc_input.events.push(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(esc_input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                reply = dialog.render_dialog_body_and_footer(ui, &palette, 1);
            });
        });
        assert!(reply.is_none());
        assert!(!dialog.has_active_menu_search());

        dialog.menu_search = "wondrous cloak".into();
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                reply = dialog.render_dialog_body_and_footer(ui, &palette, 1);
            });
        });
        assert_eq!(reply, Some(json!({"event": "menu7"})));
    }
}
