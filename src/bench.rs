use crate::{
    pdf::{CalculationEntry, Pdf},
    render::Renderer,
    runtime::{HostCapabilities, Runtime},
};
use anyhow::{bail, Context, Result};
use lopdf::{
    content::{Content, Operation},
    dictionary, Document, Object, ObjectId, Stream,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Ordered phase names emitted by `bench`.
/// Note: both `edit_simple` (`PC Name`) and `edit_calculate` (`Str`) invoke `user_edit`
/// and may trigger full document recalculation; phase keys are kept stable for reporting.
/// Also note: `project_for_render` times the uncompressed in-memory preview projection
/// (`Pdf::project_for_render`) used by desktop rendering, whereas `save_pdf` calls
/// `Pdf::save_new` (which runs compressed `Pdf::project` before atomic write);
/// do not double-count projection when interpreting `save_pdf` or `total_workflow`.
const ALL_PHASES: &[&str] = &[
    "pdf_open",
    "runtime_init",
    "startup_advance",
    "edit_simple",
    "edit_calculate",
    "ready",
    "snapshot",
    "project_for_render",
    "render_page",
    "save_pdf",
    "total_workflow",
];

const SYNTHETIC_GROUPS: [&str; 3] = ["P1.Skill", "P2.Spell", "P3.Attack"];
const SYNTHETIC_FORMATTED: [(&str, &str); 5] = [
    ("Str Mod", "+4"),
    ("Proficiency Bonus", "+2"),
    ("P1.Skill.000", "+6"),
    ("P2.Spell.041", "+7"),
    ("P3.Attack.084", "+10"),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PhaseStats {
    samples_ns: Vec<u64>,
    min_ms: f64,
    median_ms: f64,
    mean_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BenchReport {
    schema_version: u32,
    passed: bool,
    fixture_label: String,
    fixture_mode: String,
    fixture_sha256: String,
    iterations: usize,
    warmup: usize,
    skip_render: bool,
    field_count: usize,
    script_count: usize,
    calculation_count: usize,
    phase_order: Vec<String>,
    phases: BTreeMap<String, PhaseStats>,
}

struct BenchConfig {
    pdf_path: Option<PathBuf>,
    synthetic: bool,
    iterations: usize,
    warmup: usize,
    skip_render: bool,
    out: Option<PathBuf>,
    fixture_label: Option<String>,
    work_dir: Option<PathBuf>,
    expected_sha256: Option<String>,
}

#[derive(Clone, Copy)]
enum Mode {
    Synthetic,
    Real,
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn create_in(parent: &Path, prefix: &str) -> Result<Self> {
        std::fs::create_dir_all(parent)?;
        let pid = std::process::id();
        for _ in 0..1024 {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!("{prefix}-{pid}-{nanos}-{seq}"));
            match std::fs::create_dir(&candidate) {
                Ok(()) => return Ok(Self(candidate)),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(err)
                        .with_context(|| format!("create temp dir {}", candidate.display()));
                }
            }
        }
        bail!(
            "failed to create unique temp dir under {}",
            parent.display()
        );
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct RemoveOnDrop(Option<PathBuf>);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn bench_capabilities() -> HostCapabilities {
    HostCapabilities::server_restricted().with_dialog_trace(false)
}

fn take_value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str> {
    *i += 1;
    let v = args
        .get(*i)
        .with_context(|| format!("{flag} requires a value"))?;
    if v.is_empty() || v.starts_with('-') {
        bail!("{flag} requires a value (got '{v}'; use './{v}' for a path starting with '-')");
    }
    Ok(v)
}

fn parse_args(args: &[String]) -> Result<Option<BenchConfig>> {
    let mut cfg = BenchConfig {
        pdf_path: None,
        synthetic: false,
        iterations: 3,
        warmup: 1,
        skip_render: false,
        out: None,
        fixture_label: None,
        work_dir: None,
        expected_sha256: None,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!(
                    "mpmb-reader bench — performance benchmark harness\n\
                     Usage:\n  \
                       mpmb-reader bench [<sheet.pdf> | --synthetic] [options]\n\
                     Options:\n  \
                       --iterations <N>           Measured iterations (default: 3)\n  \
                       --warmup <N>               Warmup iterations (default: 1)\n  \
                       --skip-render              Skip PDFium page render phase\n  \
                       --out <PATH>               Write JSON report to PATH (create-only)\n  \
                       --fixture-label <NAME>     Override fixture label in JSON report\n  \
                       --work-dir <DIR>           Parent directory for nested scratch subdir\n  \
                       --expected-sha256 <HEX>    Verify input fixture SHA-256 before timing\n\
                     Notes:\n  \
                       Both edit_simple and edit_calculate call user_edit and may recalculate.\n  \
                       project_for_render times uncompressed render preview projection; save_pdf times compressed Pdf::save_new.\n  \
                       Pass ./-name for paths starting with '-', and ./bench to open a file named 'bench'."
                );
                return Ok(None);
            }
            "--synthetic" => cfg.synthetic = true,
            "--skip-render" => cfg.skip_render = true,
            "--iterations" => {
                cfg.iterations = take_value(args, &mut i, "--iterations")?
                    .parse()
                    .context("--iterations must be a positive integer")?;
                if cfg.iterations == 0 {
                    bail!("--iterations must be at least 1");
                }
            }
            "--warmup" => {
                cfg.warmup = take_value(args, &mut i, "--warmup")?
                    .parse()
                    .context("--warmup must be a non-negative integer")?;
            }
            "--out" => cfg.out = Some(PathBuf::from(take_value(args, &mut i, "--out")?)),
            "--fixture-label" => {
                cfg.fixture_label = Some(take_value(args, &mut i, "--fixture-label")?.to_owned());
            }
            "--work-dir" => {
                cfg.work_dir = Some(PathBuf::from(take_value(args, &mut i, "--work-dir")?))
            }
            "--expected-sha256" => {
                let hex = take_value(args, &mut i, "--expected-sha256")?;
                if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    bail!("--expected-sha256 must be a 64-character hex SHA-256 digest");
                }
                cfg.expected_sha256 = Some(hex.to_ascii_lowercase());
            }
            arg if arg.starts_with('-') => bail!("unknown bench option: {arg}"),
            path => {
                if cfg.pdf_path.is_some() {
                    bail!("unexpected extra positional argument: {path}");
                }
                cfg.pdf_path = Some(PathBuf::from(path));
            }
        }
        i += 1;
    }
    if cfg.synthetic == cfg.pdf_path.is_some() {
        bail!("specify either a PDF path or --synthetic (see --help)");
    }
    Ok(Some(cfg))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn ns_since(start: Instant) -> u64 {
    start.elapsed().as_nanos().min(u64::MAX as u128) as u64
}

fn summarize_samples_ns(samples_ns: &[u64]) -> Result<PhaseStats> {
    if samples_ns.is_empty() {
        bail!("samples_ns must not be empty");
    }
    let mut sorted = samples_ns.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    let median_ms = if n % 2 == 1 {
        sorted[n / 2] as f64 / 1_000_000.0
    } else {
        (sorted[n / 2 - 1] as u128 + sorted[n / 2] as u128) as f64 / 2_000_000.0
    };
    let sum_ns: u128 = sorted.iter().map(|&v| v as u128).sum();
    Ok(PhaseStats {
        samples_ns: samples_ns.to_vec(),
        min_ms: sorted[0] as f64 / 1_000_000.0,
        median_ms,
        mean_ms: sum_ns as f64 / (n as f64 * 1_000_000.0),
    })
}

fn snapshot_field_key(state: &Value, field: &str, key: &str) -> String {
    let val = state
        .get(field)
        .and_then(|entry| entry.get(key))
        .unwrap_or(&Value::Null);
    val.as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| val.to_string())
}

fn widget_appearance_text(pdf: &Pdf, field_name: &str) -> Result<String> {
    let field = pdf
        .fields
        .get(field_name)
        .with_context(|| format!("missing field '{field_name}' in reopened PDF"))?;
    let widget = field
        .widgets
        .first()
        .with_context(|| format!("field '{field_name}' has no widget"))?;
    let dict = pdf.doc.get_dictionary(widget.id)?;
    let ap_obj = pdf.doc.dereference(dict.get(b"AP")?)?.1.as_dict()?;
    let n_stream = pdf.doc.dereference(ap_obj.get(b"N")?)?.1.as_stream()?;
    let raw = if n_stream.dict.has(b"Filter") {
        n_stream
            .decompressed_content()
            .context("decode appearance stream")?
    } else {
        n_stream.content.clone()
    };
    let content = Content::decode(&raw)?;
    let mut text = String::new();
    let mut push_pdf_str = |bytes: &[u8], fmt: lopdf::StringFormat| {
        if matches!(fmt, lopdf::StringFormat::Hexadecimal) && bytes.len().is_multiple_of(2) {
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_be_bytes(*pair))
                .collect();
            text.push_str(&String::from_utf16_lossy(&units));
        } else {
            text.push_str(&String::from_utf8_lossy(bytes));
        }
    };
    for op in content.operations {
        match op.operator.as_str() {
            "Tj" => {
                if let Some(Object::String(bytes, fmt)) = op.operands.first() {
                    push_pdf_str(bytes, *fmt);
                }
            }
            "TJ" => {
                if let Some(Object::Array(items)) = op.operands.first() {
                    for item in items {
                        if let Object::String(bytes, fmt) = item {
                            push_pdf_str(bytes, *fmt);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(text)
}

fn verify_reopened_appearances(pdf: &Pdf, expected: &[(&str, &str)]) -> Result<()> {
    for (field, want) in expected {
        let got = widget_appearance_text(pdf, field)
            .with_context(|| format!("read /AP /N for '{field}'"))?;
        if got != *want {
            bail!("reopened PDF /AP /N for '{field}': got '{got}', expected '{want}'");
        }
    }
    Ok(())
}

fn check_expected_fields(
    label: &str,
    expected: &[(&str, String)],
    mut read_value: impl FnMut(&str) -> String,
) -> Result<()> {
    for (field, want) in expected {
        let got = read_value(field);
        if &got != want {
            bail!("{label}: field '{field}' got '{got}', expected '{want}'");
        }
    }
    Ok(())
}

fn synthetic_expected() -> Vec<(&'static str, String)> {
    vec![
        ("PC Name", "Synthetic Hero".to_owned()),
        ("Str", "18".to_owned()),
        ("Str Mod", "4".to_owned()),
        ("Character Level", "1".to_owned()),
        ("Proficiency Bonus", "2".to_owned()),
    ]
}

fn verify_synthetic_grid(label: &str, mut read_value: impl FnMut(&str) -> String) -> Result<()> {
    for idx in 0..120usize {
        let name = format!("{}.{idx:03}", SYNTHETIC_GROUPS[idx / 40]);
        let want = (6 + (idx % 5)).to_string();
        let got = read_value(&name);
        if got != want {
            bail!("{label}: field '{name}' got '{got}', expected '{want}'");
        }
    }
    for idx in 0..30usize {
        let name = format!("Summary.Group.{idx:02}");
        let got = read_value(&name);
        if got != "320" {
            bail!("{label}: field '{name}' got '{got}', expected '320'");
        }
    }
    Ok(())
}

struct SyntheticBuilder {
    doc: Document,
    page_ids: Vec<ObjectId>,
    annots: Vec<Vec<Object>>,
    fields: Vec<Object>,
    co: Vec<Object>,
}

impl SyntheticBuilder {
    fn add_text(
        &mut self,
        page_idx: usize,
        name: &str,
        value: &str,
        rect: [f32; 4],
        calc: Option<&str>,
        fmt: Option<&str>,
    ) {
        let mut dict = dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => Object::string_literal(name.as_bytes().to_vec()),
            "V" => Object::string_literal(value.as_bytes().to_vec()),
            "DA" => Object::string_literal("/Helv 10 Tf 0 g"),
            "Rect" => rect.into_iter().map(Object::from).collect::<Vec<_>>(),
            "P" => self.page_ids[page_idx],
            "F" => 4,
        };
        let mut aa = dictionary! {};
        for (key, script) in [("C", calc), ("F", fmt)] {
            if let Some(code) = script {
                let act = self.doc.add_object(dictionary! {
                    "S" => "JavaScript",
                    "JS" => Object::string_literal(code.as_bytes().to_vec()),
                });
                aa.set(key, act);
            }
        }
        if !aa.is_empty() {
            dict.set("AA", aa);
        }
        let id = self.doc.add_object(dict);
        self.annots[page_idx].push(Object::Reference(id));
        self.fields.push(Object::Reference(id));
        if calc.is_some() {
            self.co.push(Object::Reference(id));
        }
    }
}

/// Build a deterministic 4-page synthetic interactive PDF with calculated,
/// parent-prefix aggregate, and static fields.
fn build_synthetic_pdf() -> Result<Vec<u8>> {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let resources_id = doc.add_object(dictionary! { "Font" => dictionary! { "Helv" => font_id } });
    let mut page_ids = Vec::with_capacity(4);
    for p in 0..4 {
        let content = Content {
            operations: vec![
                Operation::new("BT", vec![]),
                Operation::new(
                    "Tf",
                    vec![Object::Name(b"Helv".to_vec()), Object::Real(14.0)],
                ),
                Operation::new("Td", vec![Object::Real(36.0), Object::Real(756.0)]),
                Operation::new(
                    "Tj",
                    vec![Object::string_literal(format!(
                        "MPMB Synthetic Bench Page {}",
                        p + 1
                    ))],
                ),
                Operation::new("ET", vec![]),
            ],
        };
        let cid = doc.add_object(Stream::new(dictionary! {}, content.encode()?));
        page_ids.push(doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => resources_id,
            "Contents" => cid,
            "Annots" => Vec::<Object>::new(),
        }));
    }

    let mut b = SyntheticBuilder {
        doc,
        page_ids,
        annots: vec![Vec::new(); 4],
        fields: Vec::new(),
        co: Vec::new(),
    };
    let signed_fmt = Some("var n = Number(event.value); event.value = (n >= 0 ? '+' : '') + n;");
    b.add_text(0, "PC Name", "", [36.0, 700.0, 250.0, 720.0], None, None);
    b.add_text(0, "Str", "10", [36.0, 660.0, 90.0, 680.0], None, None);
    b.add_text(
        0,
        "Character Level",
        "1",
        [100.0, 660.0, 150.0, 680.0],
        None,
        None,
    );
    b.add_text(
        0,
        "Str Mod",
        "0",
        [160.0, 660.0, 210.0, 680.0],
        Some("var s = Number(getField('Str').value) || 0; event.value = Math.floor((s - 10) / 2);"),
        signed_fmt,
    );
    b.add_text(
        0,
        "Proficiency Bonus",
        "2",
        [220.0, 660.0, 270.0, 680.0],
        Some("var l = Number(getField('Character Level').value) || 1; event.value = Math.ceil(l / 4) + 1;"),
        signed_fmt,
    );
    for idx in 0..120usize {
        let y = 620.0 - (idx % 40) as f32 * 14.0;
        let name = format!("{}.{idx:03}", SYNTHETIC_GROUPS[idx / 40]);
        let calc = format!(
            "var m = Number(getField('Str Mod').value) || 0; \
             var p = Number(getField('Proficiency Bonus').value) || 0; \
             event.value = m + p + {};",
            idx % 5
        );
        b.add_text(
            idx / 40,
            &name,
            "0",
            [36.0, y, 160.0, y + 12.0],
            Some(&calc),
            signed_fmt,
        );
    }
    for idx in 0..30usize {
        let group = SYNTHETIC_GROUPS[idx % 3];
        let calc = format!(
            "var a = getField('{group}').getArray(), s = 0; \
             for (var i = 0; i < a.length; i++) s += Number(a[i].value) || 0; event.value = s;"
        );
        let y = 620.0 - idx as f32 * 14.0;
        b.add_text(
            3,
            &format!("Summary.Group.{idx:02}"),
            "0",
            [200.0, y, 320.0, y + 12.0],
            Some(&calc),
            None,
        );
    }
    for idx in 0..350usize {
        let x = 200.0 + ((idx / 4) % 3) as f32 * 130.0;
        let y = 620.0 - ((idx / 12) % 30) as f32 * 14.0;
        b.add_text(
            idx % 4,
            &format!("Notes.Slot.{idx:03}"),
            "Ready",
            [x, y, x + 120.0, y + 12.0],
            None,
            None,
        );
    }

    for (pid, annots) in b.page_ids.iter().zip(b.annots) {
        b.doc.get_dictionary_mut(*pid)?.set("Annots", annots);
    }
    b.doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => b.page_ids.iter().copied().map(Object::Reference).collect::<Vec<_>>(),
            "Count" => b.page_ids.len() as i64,
        }),
    );
    let init_js = b.doc.add_object(dictionary! {
        "S" => "JavaScript",
        "JS" => Object::string_literal("app.setTimeOut('calculateNow();', 50);"),
    });
    let names = b.doc.add_object(dictionary! {
        "JavaScript" => dictionary! {
            "Names" => vec![Object::string_literal("00_Init"), Object::Reference(init_js)],
        },
    });
    let acroform = b.doc.add_object(dictionary! {
        "Fields" => b.fields,
        "CO" => b.co,
        "DR" => resources_id,
    });
    let catalog = b.doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
        "AcroForm" => acroform,
        "Names" => names,
    });
    b.doc.trailer.set("Root", catalog);
    let mut out = Vec::new();
    b.doc.save_to(&mut out)?;
    Ok(out)
}

fn assert_no_runtime_errors(runtime: &Runtime) -> Result<()> {
    let diag = runtime.diagnostics()?;
    if diag["errors"].as_array().is_some_and(|e| !e.is_empty()) {
        bail!("runtime reported JS errors: {}", diag["errors"]);
    }
    Ok(())
}

fn run_iteration(
    mode: Mode,
    pdf_path: &Path,
    display_path: &Path,
    save_dir: &Path,
    run_idx: usize,
    renderer: Option<&Renderer>,
) -> Result<(BTreeMap<String, u64>, usize, usize, usize)> {
    let mut timings = BTreeMap::new();

    let t0 = Instant::now();
    let pdf = Arc::new(
        Pdf::open(pdf_path).with_context(|| format!("open PDF {}", display_path.display()))?,
    );
    timings.insert("pdf_open".to_owned(), ns_since(t0));

    let field_count = pdf.fields.len();
    let script_count = pdf.scripts.len();
    let calculation_count = pdf
        .order
        .iter()
        .filter(|entry| match entry {
            CalculationEntry::Field(name) => pdf
                .fields
                .get(name)
                .is_some_and(|f| f.actions.get("C").is_some_and(|c| !c.is_empty())),
            CalculationEntry::Preserved { .. } => false,
        })
        .count();

    if matches!(mode, Mode::Real) {
        for req in ["PC Name", "Str", "Str Mod"] {
            if !pdf.fields.contains_key(req) {
                bail!(
                    "real PDF {} is missing required benchmark field '{req}'",
                    display_path.display()
                );
            }
        }
    }

    let (dialogs, alerts, advance_ms, pc_name, expected) = match mode {
        Mode::Synthetic => (vec![], vec![], 200, "Synthetic Hero", synthetic_expected()),
        Mode::Real => (
            vec![json!({"result": "ok"}); 2],
            vec![json!(1); 3],
            4100,
            "Perf Benchmark",
            vec![
                ("PC Name", "Perf Benchmark".to_owned()),
                ("Str", "18".to_owned()),
                ("Str Mod", "4".to_owned()),
            ],
        ),
    };

    let t0 = Instant::now();
    let runtime = Runtime::new_with_capabilities(
        &pdf,
        dialogs,
        alerts,
        false,
        None,
        None,
        None,
        bench_capabilities(),
    )?;
    timings.insert("runtime_init".to_owned(), ns_since(t0));

    let t0 = Instant::now();
    runtime.advance(advance_ms)?;
    timings.insert("startup_advance".to_owned(), ns_since(t0));

    let t0 = Instant::now();
    runtime.user_edit("PC Name", &json!(pc_name))?;
    timings.insert("edit_simple".to_owned(), ns_since(t0));

    let t0 = Instant::now();
    runtime.user_edit("Str", &json!("18"))?;
    timings.insert("edit_calculate".to_owned(), ns_since(t0));

    let t0 = Instant::now();
    runtime.ready()?;
    timings.insert("ready".to_owned(), ns_since(t0));

    let t0 = Instant::now();
    let state = runtime.snapshot()?;
    timings.insert("snapshot".to_owned(), ns_since(t0));

    assert_no_runtime_errors(&runtime)?;
    check_expected_fields("live snapshot", &expected, |f| {
        snapshot_field_key(&state, f, "value")
    })?;
    if matches!(mode, Mode::Synthetic) {
        verify_synthetic_grid("live snapshot", |f| snapshot_field_key(&state, f, "value"))?;
        for (field, want) in SYNTHETIC_FORMATTED {
            let got = snapshot_field_key(&state, field, "formatted");
            if got != want {
                bail!("live snapshot formatted '{field}': got '{got}', expected '{want}'");
            }
        }
    }

    let t0 = Instant::now();
    let projected = pdf.project_for_render(&state)?;
    timings.insert("project_for_render".to_owned(), ns_since(t0));
    if !projected.starts_with(b"%PDF-") {
        bail!("projected output is not a valid PDF");
    }

    if let Some(r) = renderer {
        let t0 = Instant::now();
        let (w, h, pixels) = r.render(&projected, 0, 1100)?;
        let elapsed = ns_since(t0);
        if w == 0 || h == 0 || pixels.len() != w * h * 4 {
            bail!("invalid rendered page dimensions {w}x{h}");
        }
        timings.insert("render_page".to_owned(), elapsed);
    }

    let save_path = save_dir.join(format!("save-{run_idx}.pdf"));
    let _save_guard = RemoveOnDrop(Some(save_path.clone()));
    let t0 = Instant::now();
    pdf.save_new(&state, &save_path)?;
    timings.insert("save_pdf".to_owned(), ns_since(t0));

    let reopened = Pdf::open(&save_path)?;
    let read_reopened = |f: &str| {
        reopened
            .fields
            .get(f)
            .and_then(|field| field.value.as_str())
            .unwrap_or("")
            .to_owned()
    };
    check_expected_fields("reopened PDF", &expected, read_reopened)?;
    if matches!(mode, Mode::Synthetic) {
        verify_synthetic_grid("reopened PDF", read_reopened)?;
        verify_reopened_appearances(&reopened, &SYNTHETIC_FORMATTED)?;
    } else {
        // Untimed post-check: prove `Str Mod` actually recalculates on a live edit
        // (even if the input fixture already had Str=18 / Str Mod=4), while keeping
        // all timed phases and the saved 18/4 PDF untouched.
        runtime.user_edit("Str", &json!("16"))?;
        runtime.ready()?;
        let verify_state = runtime.snapshot()?;
        assert_no_runtime_errors(&runtime)?;
        check_expected_fields(
            "real recalculation check",
            &[("Str", "16".to_owned()), ("Str Mod", "3".to_owned())],
            |f| snapshot_field_key(&verify_state, f, "value"),
        )?;
    }

    let total: u64 = timings.values().copied().fold(0u64, u64::saturating_add);
    timings.insert("total_workflow".to_owned(), total);
    Ok((timings, field_count, script_count, calculation_count))
}

fn write_report_new(out: &Path, json_text: &str) -> Result<()> {
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    // Declare guard before `file` so the handle closes before remove_file on drop (Windows).
    let mut guard = RemoveOnDrop(None);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(out)
        .with_context(|| format!("create report {} (refusing to overwrite)", out.display()))?;
    guard.0 = Some(out.to_path_buf());
    file.write_all(json_text.as_bytes())?;
    file.sync_all()?;
    guard.0 = None;
    Ok(())
}

pub fn main(args: Vec<String>) -> Result<()> {
    let Some(cfg) = parse_args(&args)? else {
        return Ok(());
    };
    let total_runs = cfg
        .warmup
        .checked_add(cfg.iterations)
        .context("--warmup + --iterations overflows")?;
    if let Some(out) = &cfg.out {
        if std::fs::symlink_metadata(out).is_ok() {
            bail!(
                "--out path {} already exists; refusing to overwrite",
                out.display()
            );
        }
    }

    let (mode, display_path, fixture_label, bytes) = if cfg.synthetic {
        (
            Mode::Synthetic,
            PathBuf::from("synthetic"),
            cfg.fixture_label.unwrap_or_else(|| "synthetic".to_owned()),
            build_synthetic_pdf()?,
        )
    } else {
        let src = cfg.pdf_path.as_ref().unwrap();
        let bytes =
            std::fs::read(src).with_context(|| format!("read benchmark PDF {}", src.display()))?;
        let default_label = src
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("pdf")
            .to_owned();
        (
            Mode::Real,
            src.clone(),
            cfg.fixture_label.unwrap_or(default_label),
            bytes,
        )
    };
    let fixture_sha256 = sha256_hex(&bytes);
    if let Some(expected) = &cfg.expected_sha256 {
        if fixture_sha256 != *expected {
            bail!(
                "fixture {} sha256 mismatch: got {fixture_sha256}, expected {expected}",
                display_path.display()
            );
        }
    }

    let work_parent = cfg
        .work_dir
        .as_deref()
        .unwrap_or_else(|| Path::new("output/testing"));
    let work_dir = TempDir::create_in(work_parent, "bench")?;
    if cfg.out.as_ref().is_some_and(|out| out.is_dir()) {
        bail!("--out must be a new file outside the benchmark directory hierarchy");
    }
    let staged_pdf = work_dir.path().join("input.pdf");
    std::fs::write(&staged_pdf, &bytes)?;
    drop(bytes);

    let renderer = if cfg.skip_render {
        None
    } else {
        Some(Renderer::new()?)
    };
    let phase_order: Vec<String> = ALL_PHASES
        .iter()
        .filter(|&&p| !(cfg.skip_render && p == "render_page"))
        .map(|&s| s.to_owned())
        .collect();
    let mut samples: BTreeMap<String, Vec<u64>> = phase_order
        .iter()
        .map(|k| (k.clone(), Vec::with_capacity(cfg.iterations)))
        .collect();
    let (mut field_count, mut script_count, mut calculation_count) = (0, 0, 0);

    for run_idx in 0..total_runs {
        let (timings, fc, sc, cc) = run_iteration(
            mode,
            &staged_pdf,
            &display_path,
            work_dir.path(),
            run_idx,
            renderer.as_ref(),
        )?;
        (field_count, script_count, calculation_count) = (fc, sc, cc);
        if timings.len() != phase_order.len()
            || !phase_order.iter().all(|k| timings.contains_key(k))
        {
            bail!("iteration timings keys did not match phase_order");
        }
        if run_idx >= cfg.warmup {
            for (k, v) in timings {
                samples
                    .get_mut(&k)
                    .with_context(|| format!("unexpected phase '{k}'"))?
                    .push(v);
            }
        }
    }

    let mut phases = BTreeMap::new();
    for (k, v) in samples {
        phases.insert(k, summarize_samples_ns(&v)?);
    }
    let report = BenchReport {
        schema_version: 1,
        passed: true,
        fixture_label,
        fixture_mode: match mode {
            Mode::Synthetic => "synthetic",
            Mode::Real => "pdf",
        }
        .to_owned(),
        fixture_sha256,
        iterations: cfg.iterations,
        warmup: cfg.warmup,
        skip_render: cfg.skip_render,
        field_count,
        script_count,
        calculation_count,
        phase_order,
        phases,
    };

    let json_text = serde_json::to_string_pretty(&report)?;
    if let Some(out) = &cfg.out {
        write_report_new(out, &json_text)?;
    } else {
        println!("{json_text}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_samples_computes_min_median_mean() {
        let even = summarize_samples_ns(&[40_000_000, 10_000_000, 20_000_000, 30_000_000]).unwrap();
        assert_eq!(even.min_ms, 10.0);
        assert_eq!(even.median_ms, 25.0);
        assert_eq!(even.mean_ms, 25.0);
        assert_eq!(
            even.samples_ns,
            vec![40_000_000, 10_000_000, 20_000_000, 30_000_000]
        );
        let odd = summarize_samples_ns(&[1_005_000, 3_000_000, 2_000_000]).unwrap();
        assert_eq!(odd.median_ms, 2.0);
        assert!(summarize_samples_ns(&[]).is_err());
    }

    #[test]
    fn parse_args_validates_inputs() {
        let s = |xs: &[&str]| xs.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        for bad in [
            &[][..],
            &["--synthetic", "a.pdf"],
            &["--synthetic", "--iterations", "0"],
            &["--synthetic", "--iterations", "-1"],
            &["--synthetic", "--warmup", "-1"],
            &["--synthetic", "--out"],
            &["--synthetic", "--out", "--skip-render"],
            &["--synthetic", "--out", ""],
            &["--synthetic", "--fixture-label", "-x"],
            &["--synthetic", "--work-dir", "--out"],
            &["--synthetic", "--expected-sha256", "not-a-sha"],
            &["--synthetic", "--unknown"],
            &["a.pdf", "b.pdf"],
        ] {
            assert!(parse_args(&s(bad)).is_err(), "expected err for {bad:?}");
        }
        assert!(parse_args(&s(&["-h"])).unwrap().is_none());

        let sha = "A".repeat(64);
        let cfg = parse_args(&s(&[
            "--synthetic",
            "--iterations",
            "2",
            "--warmup",
            "0",
            "--skip-render",
            "--out",
            "./-r.json",
            "--fixture-label",
            "./-lbl",
            "--work-dir",
            "./-work",
            "--expected-sha256",
            &sha,
        ]))
        .unwrap()
        .unwrap();
        assert!(cfg.synthetic && cfg.skip_render);
        assert_eq!((cfg.iterations, cfg.warmup), (2, 0));
        assert_eq!(cfg.out, Some(PathBuf::from("./-r.json")));
        assert_eq!(cfg.fixture_label.as_deref(), Some("./-lbl"));
        assert_eq!(cfg.work_dir, Some(PathBuf::from("./-work")));
        assert_eq!(
            cfg.expected_sha256.as_deref(),
            Some("a".repeat(64).as_str())
        );
    }

    #[test]
    fn synthetic_bench_verifies_live_and_reopened_values() {
        let dir = TempDir::create_in(&std::env::temp_dir(), "mpmb-bench-test").unwrap();
        let bytes = build_synthetic_pdf().unwrap();
        assert_eq!(bytes, build_synthetic_pdf().unwrap());
        let pdf_path = dir.path().join("synthetic.pdf");
        std::fs::write(&pdf_path, &bytes).unwrap();

        let (timings, fields, scripts, calcs) = run_iteration(
            Mode::Synthetic,
            &pdf_path,
            Path::new("synthetic"),
            dir.path(),
            0,
            None,
        )
        .unwrap();
        assert!(fields >= 500, "expected >= 500 fields, got {fields}");
        assert_eq!(scripts, 1);
        assert!(calcs >= 150, "expected >= 150 calcs, got {calcs}");
        assert!(!timings.contains_key("render_page"));
        assert!(timings.contains_key("ready"));
        assert!(timings.contains_key("project_for_render"));
        assert!(!timings.contains_key("project"));
        let component_sum: u64 = timings
            .iter()
            .filter(|(k, _)| k.as_str() != "total_workflow")
            .map(|(_, &v)| v)
            .sum();
        assert_eq!(timings["total_workflow"], component_sum);
        assert!(component_sum > 0);
        run_iteration(Mode::Real, &pdf_path, &pdf_path, dir.path(), 1, None).unwrap();
    }

    #[test]
    fn appearance_check_validates_formatted_text_and_rejects_mismatch() {
        let dir = TempDir::create_in(&std::env::temp_dir(), "mpmb-bench-ap").unwrap();
        let pdf_path = dir.path().join("synthetic.pdf");
        let saved_path = dir.path().join("saved.pdf");
        std::fs::write(&pdf_path, build_synthetic_pdf().unwrap()).unwrap();
        let pdf = Arc::new(Pdf::open(&pdf_path).unwrap());
        let rt = Runtime::new_with_capabilities(
            &pdf,
            vec![],
            vec![],
            false,
            None,
            None,
            None,
            bench_capabilities(),
        )
        .unwrap();
        rt.advance(200).unwrap();
        rt.user_edit("Str", &json!("18")).unwrap();
        rt.ready().unwrap();
        let state = rt.snapshot().unwrap();
        pdf.save_new(&state, &saved_path).unwrap();
        let reopened = Pdf::open(&saved_path).unwrap();
        verify_reopened_appearances(&reopened, &SYNTHETIC_FORMATTED).unwrap();
        assert!(verify_reopened_appearances(&reopened, &[("P3.Attack.084", "+1")]).is_err());
        assert!(verify_reopened_appearances(&reopened, &[("Str Mod", "+99")]).is_err());
    }

    #[test]
    fn write_report_new_refuses_overwrite() {
        let dir = TempDir::create_in(&std::env::temp_dir(), "mpmb-bench-out").unwrap();
        let orig = dir.path().join("existing.json");
        std::fs::write(&orig, "keep").unwrap();
        assert!(write_report_new(&orig, "{}").is_err());
        assert_eq!(std::fs::read_to_string(&orig).unwrap(), "keep");

        let link = dir.path().join("hardlink.json");
        std::fs::hard_link(&orig, &link).unwrap();
        assert!(write_report_new(&link, "{}").is_err());
        assert_eq!(std::fs::read_to_string(&orig).unwrap(), "keep");

        #[cfg(unix)]
        {
            let sym = dir.path().join("symlink.json");
            std::os::unix::fs::symlink(&orig, &sym).unwrap();
            assert!(write_report_new(&sym, "{}").is_err());
            assert_eq!(std::fs::read_to_string(&orig).unwrap(), "keep");

            let target = dir.path().join("dangling-target.json");
            let dangling = dir.path().join("dangling.json");
            std::os::unix::fs::symlink(&target, &dangling).unwrap();
            assert!(write_report_new(&dangling, "{}").is_err());
            assert!(!target.exists());
        }

        let fresh = dir.path().join("nested").join("report.json");
        write_report_new(&fresh, "{\"ok\":true}").unwrap();
        assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "{\"ok\":true}");
    }

    #[test]
    fn bench_capabilities_disable_host_fs_and_dialogs() {
        assert!(HostCapabilities::desktop().allow_dialog_trace);
        assert!(HostCapabilities::server_restricted().allow_dialog_trace);
        let caps = bench_capabilities();
        assert!(!caps.allow_host_fs);
        assert!(!caps.allow_native_dialogs);
        assert!(!caps.allow_dialog_trace);
        assert!(caps.script_timeout.is_some());
    }

    #[test]
    fn temp_dir_cleans_up_on_drop_and_is_unique() {
        let a = TempDir::create_in(&std::env::temp_dir(), "mpmb-bench-uniq").unwrap();
        let b = TempDir::create_in(&std::env::temp_dir(), "mpmb-bench-uniq").unwrap();
        assert_ne!(a.path(), b.path());
        let path_a = a.path().to_path_buf();
        std::fs::write(path_a.join("file.txt"), b"x").unwrap();
        drop(a);
        assert!(!path_a.exists());
    }
}
