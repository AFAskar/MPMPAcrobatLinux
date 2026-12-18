use crate::{pdf::Pdf, render::Renderer, runtime::Runtime};
use anyhow::{bail, Context, Result};
use lopdf::{
    content::{Content, Operation},
    dictionary, Document, Object, Stream,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const PHASE_ORDER: &[&str] = &[
    "pdf_open",
    "runtime_init",
    "startup_advance",
    "edit_simple",
    "edit_calculate",
    "heavy_workflow",
    "snapshot",
    "project",
    "render_page",
    "save_pdf",
    "interactive_loop",
    "total_workflow",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhaseStats {
    pub samples_ns: Vec<u64>,
    pub samples_ms: Vec<f64>,
    pub min_ms: f64,
    pub median_ms: f64,
    pub mean_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchReport {
    pub schema_version: u32,
    pub passed: bool,
    pub fixture_label: String,
    pub fixture_mode: String,
    pub fixture_sha256: String,
    pub binary_sha256: String,
    pub iterations: usize,
    pub warmup: usize,
    pub skip_render: bool,
    pub field_count: usize,
    pub script_count: usize,
    pub calculation_count: usize,
    pub phase_order: Vec<String>,
    pub phases: BTreeMap<String, PhaseStats>,
}

struct BenchConfig {
    pdf_path: Option<PathBuf>,
    synthetic: bool,
    iterations: usize,
    warmup: usize,
    fixture_label: Option<String>,
    output: Option<PathBuf>,
    save_dir: Option<PathBuf>,
    skip_render: bool,
}

fn parse_args(args: &[String]) -> Result<Option<BenchConfig>> {
    let mut cfg = BenchConfig {
        pdf_path: None,
        synthetic: false,
        iterations: 3,
        warmup: 1,
        fixture_label: None,
        output: None,
        save_dir: None,
        skip_render: false,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!(
                    "mpmb-reader bench — reproducible performance benchmark harness\n\
                     Usage:\n\
                       mpmb-reader bench <sheet.pdf> [options]\n\
                       mpmb-reader bench --synthetic [options]\n\
                     Options:\n\
                       --iterations <N>        Measured iterations (default: 3)\n\
                       --warmup <N>            Warmup iterations (default: 1)\n\
                       --fixture-label <NAME>  Fixture label in JSON report\n\
                       --output <PATH>         Write JSON report to PATH\n\
                       --save-dir <DIR>        Directory for disposable save outputs\n\
                       --skip-render           Skip PDFium page render phase"
                );
                return Ok(None);
            }
            "--synthetic" => cfg.synthetic = true,
            "--skip-render" => cfg.skip_render = true,
            "--iterations" => {
                i += 1;
                let v = args.get(i).context("--iterations requires a value")?;
                cfg.iterations = v
                    .parse()
                    .context("--iterations must be a positive integer")?;
                if cfg.iterations == 0 {
                    bail!("--iterations must be at least 1");
                }
            }
            "--warmup" => {
                i += 1;
                let v = args.get(i).context("--warmup requires a value")?;
                cfg.warmup = v
                    .parse()
                    .context("--warmup must be a non-negative integer")?;
            }
            "--fixture-label" => {
                i += 1;
                cfg.fixture_label = Some(
                    args.get(i)
                        .context("--fixture-label requires a value")?
                        .clone(),
                );
            }
            "--output" => {
                i += 1;
                cfg.output = Some(PathBuf::from(
                    args.get(i).context("--output requires a path")?,
                ));
            }
            "--save-dir" => {
                i += 1;
                cfg.save_dir = Some(PathBuf::from(
                    args.get(i).context("--save-dir requires a directory")?,
                ));
            }
            arg if arg.starts_with('-') => bail!("Unknown bench option: {arg}"),
            path => {
                if cfg.pdf_path.is_some() {
                    bail!("Unexpected extra positional argument: {path}");
                }
                cfg.pdf_path = Some(PathBuf::from(path));
            }
        }
        i += 1;
    }
    if cfg.synthetic && cfg.pdf_path.is_some() {
        bail!("Specify either a PDF path or --synthetic, not both");
    }
    if !cfg.synthetic && cfg.pdf_path.is_none() {
        bail!("Specify a PDF path or --synthetic (see --help)");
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

pub fn summarize_samples_ns(samples_ns: &[u64]) -> PhaseStats {
    assert!(!samples_ns.is_empty(), "samples must not be empty");
    let mut sorted = samples_ns.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    let min_ms = sorted[0] as f64 / 1_000_000.0;
    let max_ms = sorted[n - 1] as f64 / 1_000_000.0;
    let median_ms = if n % 2 == 1 {
        sorted[n / 2] as f64 / 1_000_000.0
    } else {
        (sorted[n / 2 - 1] as u128 + sorted[n / 2] as u128) as f64 / 2_000_000.0
    };
    let sum_ns: u128 = sorted.iter().map(|&v| v as u128).sum();
    let mean_ms = sum_ns as f64 / (n as f64 * 1_000_000.0);
    let p95_idx = ((n as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(n - 1);
    let p95_ms = sorted[p95_idx] as f64 / 1_000_000.0;
    PhaseStats {
        samples_ns: samples_ns.to_vec(),
        samples_ms: samples_ns.iter().map(|&v| v as f64 / 1_000_000.0).collect(),
        min_ms,
        median_ms,
        mean_ms,
        p95_ms,
        max_ms,
    }
}

fn assert_field_value(state: &Value, field: &str, expected: &str) -> Result<()> {
    let val = crate::pdf::snapshot_field_state(state, field)
        .and_then(|entry| entry.get("value"))
        .unwrap_or(&Value::Null);
    let actual = val
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| val.to_string());
    if actual != expected {
        bail!(
            "benchmark assertion failed for field '{field}': got '{actual}', expected '{expected}'"
        );
    }
    Ok(())
}

fn assert_no_runtime_errors(runtime: &Runtime) -> Result<()> {
    let diag = runtime.diagnostics()?;
    if diag["errors"].as_array().is_some_and(|e| !e.is_empty()) {
        bail!("benchmark runtime reported JS errors: {}", diag["errors"]);
    }
    Ok(())
}

/// Build a deterministic multi-page synthetic interactive PDF that exercises
/// AcroForm parsing, hierarchical parent-prefix `getField()` lookups, `/CO`
/// calculations, `Format` scripts, appearance generation, and rendering without
/// requiring paid MPMB PDFs.
pub fn build_synthetic_benchmark_pdf() -> Result<Vec<u8>> {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "Helv" => font_id },
    });

    let mut page_ids = Vec::new();
    let mut page_annots: Vec<Vec<Object>> = vec![Vec::new(); 4];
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
                        "MPMB Synthetic Performance Fixture — Page {}",
                        p + 1
                    ))],
                ),
                Operation::new("ET", vec![]),
            ],
        };
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode()?));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => resources_id,
            "Contents" => content_id,
            "Annots" => Vec::<Object>::new(),
        });
        page_ids.push(page_id);
    }

    let mut fields = Vec::new();
    let mut co = Vec::new();

    let add_text_field = |doc: &mut Document,
                          page_idx: usize,
                          page_id: lopdf::ObjectId,
                          name: &str,
                          value: &str,
                          rect: [f32; 4],
                          calc: Option<&str>,
                          fmt: Option<&str>,
                          annots: &mut [Vec<Object>],
                          fields: &mut Vec<Object>,
                          co: &mut Vec<Object>| {
        let mut dict = dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => Object::string_literal(name.as_bytes().to_vec()),
            "V" => Object::string_literal(value.as_bytes().to_vec()),
            "DA" => Object::string_literal("/Helv 10 Tf 0 g"),
            "Rect" => vec![rect[0].into(), rect[1].into(), rect[2].into(), rect[3].into()],
            "P" => page_id,
            "F" => 4,
        };
        let mut aa = dictionary! {};
        if let Some(code) = calc {
            let act = doc.add_object(dictionary! {
                "S" => "JavaScript",
                "JS" => Object::string_literal(code.as_bytes().to_vec()),
            });
            aa.set("C", act);
        }
        if let Some(code) = fmt {
            let act = doc.add_object(dictionary! {
                "S" => "JavaScript",
                "JS" => Object::string_literal(code.as_bytes().to_vec()),
            });
            aa.set("F", act);
        }
        if !aa.is_empty() {
            dict.set("AA", aa);
        }
        let id = doc.add_object(dict);
        annots[page_idx].push(Object::Reference(id));
        fields.push(Object::Reference(id));
        if calc.is_some() {
            co.push(Object::Reference(id));
        }
    };

    // Core stat & character fields
    add_text_field(
        &mut doc,
        0,
        page_ids[0],
        "PC Name",
        "",
        [36.0, 700.0, 250.0, 720.0],
        None,
        None,
        &mut page_annots,
        &mut fields,
        &mut co,
    );
    add_text_field(
        &mut doc,
        0,
        page_ids[0],
        "Str",
        "10",
        [36.0, 660.0, 90.0, 680.0],
        None,
        None,
        &mut page_annots,
        &mut fields,
        &mut co,
    );
    add_text_field(
        &mut doc,
        0,
        page_ids[0],
        "Character Level",
        "1",
        [100.0, 660.0, 150.0, 680.0],
        None,
        None,
        &mut page_annots,
        &mut fields,
        &mut co,
    );
    add_text_field(
        &mut doc,
        0,
        page_ids[0],
        "Str Mod",
        "0",
        [160.0, 660.0, 210.0, 680.0],
        Some("var s = Number(getField('Str').value) || 0; event.value = Math.floor((s - 10) / 2);"),
        Some("var n = Number(event.value); event.value = (n >= 0 ? '+' : '') + n;"),
        &mut page_annots,
        &mut fields,
        &mut co,
    );
    add_text_field(
        &mut doc,
        0,
        page_ids[0],
        "Proficiency Bonus",
        "2",
        [220.0, 660.0, 270.0, 680.0],
        Some("var lvl = Number(getField('Character Level').value) || 1; event.value = Math.ceil(lvl / 4) + 1;"),
        Some("event.value = '+' + event.value;"),
        &mut page_annots,
        &mut fields,
        &mut co,
    );

    // 120 calculated skill/attack/spell bonus fields across pages 0..2
    for idx in 0..120 {
        let page_idx = idx / 40;
        let row = (idx % 40) as f32;
        let y = 620.0 - row * 14.0;
        let group = if idx < 40 {
            "P1.Skill"
        } else if idx < 80 {
            "P2.Spell"
        } else {
            "P3.Attack"
        };
        let name = format!("{group}.{idx:03}");
        let calc = format!(
            "var m = Number(getField('Str Mod').value) || 0; var p = Number(getField('Proficiency Bonus').value) || 0; event.value = m + p + {};",
            idx % 5
        );
        add_text_field(
            &mut doc,
            page_idx,
            page_ids[page_idx],
            &name,
            "0",
            [36.0, y, 160.0, y + 12.0],
            Some(&calc),
            Some("var n = Number(event.value); event.value = (n >= 0 ? '+' : '') + n;"),
            &mut page_annots,
            &mut fields,
            &mut co,
        );
    }

    // 30 parent-prefix aggregate fields that call getField(prefix).getArray()
    for idx in 0..30 {
        let group = match idx % 3 {
            0 => "P1.Skill",
            1 => "P2.Spell",
            _ => "P3.Attack",
        };
        let name = format!("Summary.Group.{idx:02}");
        let calc = format!(
            "var arr = getField('{group}').getArray(); var sum = 0; for (var i = 0; i < arr.length; i++) sum += Number(arr[i].value) || 0; event.value = sum;"
        );
        let y = 620.0 - (idx as f32) * 14.0;
        add_text_field(
            &mut doc,
            3,
            page_ids[3],
            &name,
            "0",
            [200.0, y, 320.0, y + 12.0],
            Some(&calc),
            None,
            &mut page_annots,
            &mut fields,
            &mut co,
        );
    }

    // 350 static/plain fields across pages to approximate real sheet field density
    for idx in 0..350 {
        let page_idx = idx % 4;
        let col = ((idx / 4) % 3) as f32;
        let row = ((idx / 12) % 30) as f32;
        let x = 200.0 + col * 130.0;
        let y = 620.0 - row * 14.0;
        let name = format!("Notes.Slot.{idx:03}");
        add_text_field(
            &mut doc,
            page_idx,
            page_ids[page_idx],
            &name,
            "Ready",
            [x, y, x + 120.0, y + 12.0],
            None,
            None,
            &mut page_annots,
            &mut fields,
            &mut co,
        );
    }

    for (page_id, annots) in page_ids.iter().zip(page_annots) {
        doc.get_dictionary_mut(*page_id)?.set("Annots", annots);
    }
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => page_ids.iter().copied().map(Object::Reference).collect::<Vec<_>>(),
            "Count" => page_ids.len() as i64,
        }),
    );

    let js_action = doc.add_object(dictionary! {
        "S" => "JavaScript",
        "JS" => Object::string_literal(
            "function SyntheticRecalcBatch(level, str) { \
               getField('Character Level').value = String(level); \
               getField('Str').value = String(str); \
               calculateNow(); \
             } \
             app.setTimeOut('calculateNow();', 50);"
        ),
    });
    let js_tree = doc.add_object(dictionary! {
        "Names" => vec![Object::string_literal("00_Init"), Object::Reference(js_action)],
    });
    let names = doc.add_object(dictionary! { "JavaScript" => js_tree });
    let acroform = doc.add_object(dictionary! {
        "Fields" => fields,
        "CO" => co,
        "DR" => resources_id,
    });
    let catalog = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
        "AcroForm" => acroform,
        "Names" => names,
    });
    doc.trailer.set("Root", catalog);

    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    Ok(out)
}

fn verify_real_pdf_fields(pdf: &Pdf, stage: &str) -> Result<()> {
    for (field, expected) in [
        ("PC Name", "Perf Benchmark"),
        ("Str", "18"),
        ("Str Mod", "4"),
        ("Class and Levels", "Fighter"),
        ("Character Level", "1"),
        ("Proficiency Bonus", "2"),
    ] {
        let actual = pdf
            .fields
            .get(field)
            .and_then(|f| f.value.as_str())
            .unwrap_or("");
        if actual != expected {
            bail!("reopened {stage} PDF field '{field}': got '{actual}', expected '{expected}'");
        }
    }
    Ok(())
}

fn verify_synthetic_pdf_fields(pdf: &Pdf, stage: &str) -> Result<()> {
    for (field, expected) in [
        ("PC Name", "Synthetic Hero"),
        ("Str", "18"),
        ("Str Mod", "4"),
        ("Character Level", "9"),
        ("Proficiency Bonus", "4"),
    ] {
        let actual = pdf
            .fields
            .get(field)
            .and_then(|f| f.value.as_str())
            .unwrap_or("");
        if actual != expected {
            bail!(
                "reopened synthetic {stage} PDF field '{field}': got '{actual}', expected '{expected}'"
            );
        }
    }
    for idx in 0..120 {
        let group = if idx < 40 {
            "P1.Skill"
        } else if idx < 80 {
            "P2.Spell"
        } else {
            "P3.Attack"
        };
        let field = format!("{group}.{idx:03}");
        let expected = (8 + (idx % 5)).to_string();
        let actual = pdf
            .fields
            .get(&field)
            .and_then(|f| f.value.as_str())
            .unwrap_or("");
        if actual != expected {
            bail!(
                "reopened synthetic {stage} PDF field '{field}': got '{actual}', expected '{expected}'"
            );
        }
    }
    for idx in 0..30 {
        let field = format!("Summary.Group.{idx:02}");
        let actual = pdf
            .fields
            .get(&field)
            .and_then(|f| f.value.as_str())
            .unwrap_or("");
        if actual != "400" {
            bail!("reopened synthetic {stage} PDF field '{field}': got '{actual}', expected '400'");
        }
    }
    Ok(())
}

fn run_real_iteration(
    pdf_path: &Path,
    expected_sha256: &str,
    save_dir: &Path,
    iter_tag: &str,
    skip_render: bool,
    renderer: Option<&Renderer>,
) -> Result<(BTreeMap<String, u64>, usize, usize, usize)> {
    let mut timings = BTreeMap::new();

    let t0 = Instant::now();
    let pdf = Arc::new(Pdf::open(pdf_path)?);
    timings.insert("pdf_open".to_owned(), ns_since(t0));

    let opened_sha = sha256_hex(pdf.raw_bytes());
    if opened_sha != expected_sha256 {
        bail!(
            "benchmark fixture {} changed mid-run: expected sha256 {expected_sha256}, opened {opened_sha}",
            pdf_path.display()
        );
    }

    let field_count = pdf.fields.len();
    let script_count = pdf.scripts.len();
    let calculation_count = pdf
        .order
        .iter()
        .filter(|entry| match entry {
            crate::pdf::CalculationEntry::Field(name) => pdf
                .fields
                .get(name)
                .is_some_and(|f| f.actions.get("C").is_some_and(|c| !c.is_empty())),
            crate::pdf::CalculationEntry::Preserved { .. } => false,
        })
        .count();

    let dialogs = vec![
        json!({"result": "ok"}),
        json!({"event": "r0TX", "values": {"r0TX": "Fighter 1"}}),
        json!({"result": "ok"}),
        json!({"result": "ok"}),
    ];
    let alerts = vec![json!(1), json!(1), json!(1)];

    let t0 = Instant::now();
    let runtime = Runtime::new(&pdf, dialogs, alerts, false, None, None)?;
    timings.insert("runtime_init".to_owned(), ns_since(t0));

    let t0 = Instant::now();
    runtime.advance(4100)?;
    timings.insert("startup_advance".to_owned(), ns_since(t0));

    let t0 = Instant::now();
    runtime.edit("PC Name", &json!("Perf Benchmark"))?;
    timings.insert("edit_simple".to_owned(), ns_since(t0));

    let t0 = Instant::now();
    runtime.user_edit("Str", &json!("18"))?;
    timings.insert("edit_calculate".to_owned(), ns_since(t0));

    // Verify edit_calculate correctness before moving on
    {
        let check = runtime.snapshot()?;
        assert_field_value(&check, "Str", "18")?;
        assert_field_value(&check, "Str Mod", "4")?;
    }

    let t0 = Instant::now();
    runtime.eval("__host.invokeMenu('ClassesButton')")?;
    runtime.advance(500)?;
    timings.insert("heavy_workflow".to_owned(), ns_since(t0));

    let t0 = Instant::now();
    let state = runtime.snapshot()?;
    timings.insert("snapshot".to_owned(), ns_since(t0));

    assert_field_value(&state, "PC Name", "Perf Benchmark")?;
    assert_field_value(&state, "Str", "18")?;
    assert_field_value(&state, "Str Mod", "4")?;
    assert_field_value(&state, "Class and Levels", "Fighter")?;
    assert_field_value(&state, "Character Level", "1")?;
    assert_field_value(&state, "Proficiency Bonus", "2")?;
    assert_no_runtime_errors(&runtime)?;

    let t0 = Instant::now();
    let projected = pdf.project(&state)?;
    timings.insert("project".to_owned(), ns_since(t0));
    if !projected.starts_with(b"%PDF-") {
        bail!("projected output is not a valid PDF");
    }
    let projected_pdf = Pdf::open_bytes(pdf_path.to_path_buf(), &projected)?;
    verify_real_pdf_fields(&projected_pdf, "projected")?;

    let render_ns = if skip_render {
        0u64
    } else {
        let r = renderer.context("renderer not initialized")?;
        let t0 = Instant::now();
        let (w, h, pixels) = r.render(&projected, 0, 1100)?;
        let elapsed = ns_since(t0);
        if w == 0 || h == 0 || pixels.len() != w * h * 4 {
            bail!("invalid rendered page dimensions {w}x{h}");
        }
        elapsed
    };
    timings.insert("render_page".to_owned(), render_ns);

    let save_path = save_dir.join(format!("bench-{iter_tag}.pdf"));
    runtime.ready()?;
    assert_no_runtime_errors(&runtime)?;
    let save_state = runtime.snapshot()?;
    let t0 = Instant::now();
    pdf.save_new(&save_state, &save_path)?;
    timings.insert("save_pdf".to_owned(), ns_since(t0));
    let meta = std::fs::metadata(&save_path)?;
    if meta.len() < 1024 {
        bail!("saved PDF unexpectedly small ({} bytes)", meta.len());
    }
    let reopened = Pdf::open(&save_path)?;
    verify_real_pdf_fields(&reopened, "saved")?;
    let _ = std::fs::remove_file(&save_path);

    let interactive_loop = timings["edit_calculate"]
        + timings["snapshot"]
        + timings["project"]
        + timings["render_page"];
    let total_workflow = timings["pdf_open"]
        + timings["runtime_init"]
        + timings["startup_advance"]
        + timings["edit_simple"]
        + timings["edit_calculate"]
        + timings["heavy_workflow"]
        + timings["snapshot"]
        + timings["project"]
        + timings["render_page"]
        + timings["save_pdf"];
    timings.insert("interactive_loop".to_owned(), interactive_loop);
    timings.insert("total_workflow".to_owned(), total_workflow);

    Ok((timings, field_count, script_count, calculation_count))
}

fn run_synthetic_iteration(
    pdf_path: &Path,
    save_dir: &Path,
    iter_tag: &str,
    skip_render: bool,
    renderer: Option<&Renderer>,
) -> Result<(BTreeMap<String, u64>, usize, usize, usize)> {
    let mut timings = BTreeMap::new();

    let t0 = Instant::now();
    let pdf = Arc::new(Pdf::open(pdf_path)?);
    timings.insert("pdf_open".to_owned(), ns_since(t0));

    let field_count = pdf.fields.len();
    let script_count = pdf.scripts.len();
    let calculation_count = pdf.order.len();

    let t0 = Instant::now();
    let runtime = Runtime::new(&pdf, vec![], vec![], false, None, None)?;
    timings.insert("runtime_init".to_owned(), ns_since(t0));

    let t0 = Instant::now();
    runtime.advance(200)?;
    timings.insert("startup_advance".to_owned(), ns_since(t0));

    let t0 = Instant::now();
    runtime.edit("PC Name", &json!("Synthetic Hero"))?;
    timings.insert("edit_simple".to_owned(), ns_since(t0));

    let t0 = Instant::now();
    runtime.user_edit("Str", &json!("18"))?;
    timings.insert("edit_calculate".to_owned(), ns_since(t0));

    {
        let check = runtime.snapshot()?;
        assert_field_value(&check, "Str", "18")?;
        assert_field_value(&check, "Str Mod", "4")?;
        assert_field_value(&check, "Proficiency Bonus", "2")?;
    }

    let t0 = Instant::now();
    runtime.eval("SyntheticRecalcBatch(5, 16); SyntheticRecalcBatch(9, 18);")?;
    timings.insert("heavy_workflow".to_owned(), ns_since(t0));

    let t0 = Instant::now();
    let state = runtime.snapshot()?;
    timings.insert("snapshot".to_owned(), ns_since(t0));

    assert_field_value(&state, "PC Name", "Synthetic Hero")?;
    assert_field_value(&state, "Str", "18")?;
    assert_field_value(&state, "Str Mod", "4")?;
    assert_field_value(&state, "Character Level", "9")?;
    assert_field_value(&state, "Proficiency Bonus", "4")?;
    for idx in 0..120 {
        let group = if idx < 40 {
            "P1.Skill"
        } else if idx < 80 {
            "P2.Spell"
        } else {
            "P3.Attack"
        };
        let name = format!("{group}.{idx:03}");
        let expected = (8 + (idx % 5)).to_string();
        assert_field_value(&state, &name, &expected)?;
    }
    for idx in 0..30 {
        let name = format!("Summary.Group.{idx:02}");
        assert_field_value(&state, &name, "400")?;
    }
    assert_no_runtime_errors(&runtime)?;

    let t0 = Instant::now();
    let projected = pdf.project(&state)?;
    timings.insert("project".to_owned(), ns_since(t0));
    if !projected.starts_with(b"%PDF-") {
        bail!("projected synthetic output is not a valid PDF");
    }
    let projected_pdf = Pdf::open_bytes(pdf_path.to_path_buf(), &projected)?;
    verify_synthetic_pdf_fields(&projected_pdf, "projected")?;

    let render_ns = if skip_render {
        0u64
    } else {
        let r = renderer.context("renderer not initialized")?;
        let t0 = Instant::now();
        let (w, h, pixels) = r.render(&projected, 0, 1100)?;
        let elapsed = ns_since(t0);
        if w == 0 || h == 0 || pixels.len() != w * h * 4 {
            bail!("invalid rendered page dimensions {w}x{h}");
        }
        elapsed
    };
    timings.insert("render_page".to_owned(), render_ns);

    let save_path = save_dir.join(format!("bench-synth-{iter_tag}.pdf"));
    runtime.ready()?;
    assert_no_runtime_errors(&runtime)?;
    let save_state = runtime.snapshot()?;
    let t0 = Instant::now();
    pdf.save_new(&save_state, &save_path)?;
    timings.insert("save_pdf".to_owned(), ns_since(t0));
    let reopened = Pdf::open(&save_path)?;
    verify_synthetic_pdf_fields(&reopened, "saved")?;
    let _ = std::fs::remove_file(&save_path);

    let interactive_loop = timings["edit_calculate"]
        + timings["snapshot"]
        + timings["project"]
        + timings["render_page"];
    let total_workflow = timings["pdf_open"]
        + timings["runtime_init"]
        + timings["startup_advance"]
        + timings["edit_simple"]
        + timings["edit_calculate"]
        + timings["heavy_workflow"]
        + timings["snapshot"]
        + timings["project"]
        + timings["render_page"]
        + timings["save_pdf"];
    timings.insert("interactive_loop".to_owned(), interactive_loop);
    timings.insert("total_workflow".to_owned(), total_workflow);

    Ok((timings, field_count, script_count, calculation_count))
}

struct TempDirGuard(Option<PathBuf>);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

struct TempFileGuard(Option<PathBuf>);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(file) = self.0.take() {
            let _ = std::fs::remove_file(file);
        }
    }
}

fn write_report_new(out: &Path, json_text: &str) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    if out.exists() {
        bail!("refusing to overwrite existing output {}", out.display());
    }
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = out
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("report.json");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = parent.join(format!(".{stem}.mpmb-tmp-{}-{nonce}", std::process::id()));
    let mut tmp_guard = TempFileGuard(Some(tmp.clone()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .with_context(|| format!("create temporary report {}", tmp.display()))?;
    file.write_all(json_text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::hard_link(&tmp, out)
        .with_context(|| format!("refusing to overwrite existing output {}", out.display()))?;
    let _ = std::fs::remove_file(&tmp);
    tmp_guard.0 = None;
    Ok(())
}

pub fn main(args: Vec<String>) -> Result<()> {
    let Some(cfg) = parse_args(&args)? else {
        return Ok(());
    };

    let total_runs = cfg
        .warmup
        .checked_add(cfg.iterations)
        .ok_or_else(|| anyhow::anyhow!("--warmup + --iterations overflows usize"))?;

    if let Some(out) = &cfg.output {
        if out.exists() {
            bail!(
                "--output path {} already exists; refusing to overwrite",
                out.display()
            );
        }
    }

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let owned_save_dir = cfg.save_dir.is_none();
    let save_dir = cfg.save_dir.unwrap_or_else(|| {
        std::env::temp_dir().join(format!("mpmb-bench-{}-{nonce}", std::process::id()))
    });
    std::fs::create_dir_all(&save_dir)?;
    let _save_dir_guard = TempDirGuard(owned_save_dir.then(|| save_dir.clone()));

    let binary_sha256 = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::read(p).ok())
        .map(|b| sha256_hex(&b))
        .unwrap_or_else(|| "unknown".to_owned());

    let (fixture_label, fixture_mode, fixture_sha256, synthetic_path) = if cfg.synthetic {
        let bytes = build_synthetic_benchmark_pdf()?;
        let hash = sha256_hex(&bytes);
        let path = save_dir.join(format!("synthetic-fixture-{nonce}.pdf"));
        std::fs::write(&path, &bytes)?;
        (
            cfg.fixture_label.unwrap_or_else(|| "synthetic".to_owned()),
            "synthetic".to_owned(),
            hash,
            Some(path),
        )
    } else {
        let path = cfg.pdf_path.as_ref().unwrap();
        let bytes = std::fs::read(path)
            .with_context(|| format!("failed reading benchmark PDF {}", path.display()))?;
        let hash = sha256_hex(&bytes);
        let default_label = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("pdf")
            .to_owned();
        (
            cfg.fixture_label.unwrap_or(default_label),
            "pdf".to_owned(),
            hash,
            None,
        )
    };
    let _synthetic_file_guard = TempFileGuard(synthetic_path.clone());

    let renderer = if cfg.skip_render {
        None
    } else {
        Some(Renderer::new()?)
    };

    let mut samples: BTreeMap<String, Vec<u64>> = PHASE_ORDER
        .iter()
        .map(|k| ((*k).to_owned(), Vec::with_capacity(cfg.iterations)))
        .collect();
    let mut field_count = 0;
    let mut script_count = 0;
    let mut calculation_count = 0;

    for run_idx in 0..total_runs {
        let is_warmup = run_idx < cfg.warmup;
        let tag = format!("{nonce}-{run_idx}");
        let (timings, fc, sc, cc) = if let Some(path) = &synthetic_path {
            run_synthetic_iteration(path, &save_dir, &tag, cfg.skip_render, renderer.as_ref())?
        } else {
            run_real_iteration(
                cfg.pdf_path.as_ref().unwrap(),
                &fixture_sha256,
                &save_dir,
                &tag,
                cfg.skip_render,
                renderer.as_ref(),
            )?
        };
        field_count = fc;
        script_count = sc;
        calculation_count = cc;
        if !is_warmup {
            for (k, v) in timings {
                samples.entry(k).or_default().push(v);
            }
        }
    }

    let phases: BTreeMap<String, PhaseStats> = samples
        .into_iter()
        .map(|(k, v)| (k, summarize_samples_ns(&v)))
        .collect();

    let report = BenchReport {
        schema_version: 1,
        passed: true,
        fixture_label,
        fixture_mode,
        fixture_sha256,
        binary_sha256,
        iterations: cfg.iterations,
        warmup: cfg.warmup,
        skip_render: cfg.skip_render,
        field_count,
        script_count,
        calculation_count,
        phase_order: PHASE_ORDER.iter().map(|s| (*s).to_owned()).collect(),
        phases,
    };

    let json_text = serde_json::to_string_pretty(&report)?;
    if let Some(out) = &cfg.output {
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
    fn summarize_samples_computes_exact_statistics() {
        let stats = summarize_samples_ns(&[40_000_000, 10_000_000, 20_000_000, 30_000_000]);
        assert_eq!(stats.min_ms, 10.0);
        assert_eq!(stats.median_ms, 25.0);
        assert_eq!(stats.mean_ms, 25.0);
        assert_eq!(stats.max_ms, 40.0);
        assert_eq!(stats.p95_ms, 40.0);
        assert_eq!(
            stats.samples_ns,
            vec![40_000_000, 10_000_000, 20_000_000, 30_000_000]
        );
        assert_eq!(stats.samples_ms, vec![40.0, 10.0, 20.0, 30.0]);
        let precise = summarize_samples_ns(&[1_005_000]);
        assert_eq!(precise.samples_ns, vec![1_005_000]);
        assert_eq!(precise.median_ms, 1.005);
    }

    #[test]
    fn synthetic_benchmark_runs_and_verifies_calculations() {
        let bytes = build_synthetic_benchmark_pdf().unwrap();
        let dir = std::env::temp_dir().join(format!("mpmb-bench-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("synthetic-unit.pdf");
        std::fs::write(&pdf_path, &bytes).unwrap();
        let (timings, field_count, script_count, calc_count) =
            run_synthetic_iteration(&pdf_path, &dir, "unit", true, None).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            field_count >= 500,
            "expected >= 500 fields, got {field_count}"
        );
        assert_eq!(script_count, 1);
        assert!(
            calc_count >= 150,
            "expected >= 150 calculations, got {calc_count}"
        );
        for phase in PHASE_ORDER {
            assert!(timings.contains_key(*phase), "missing phase {phase}");
        }
        assert!(timings["total_workflow"] > 0);
    }

    #[test]
    fn write_report_new_refuses_hard_link_overwrite() {
        let dir = std::env::temp_dir().join(format!("mpmb-bench-hardlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let orig = dir.join("fixture.pdf");
        let link = dir.join("alias.json");
        std::fs::write(&orig, b"%PDF-1.7-original").unwrap();
        std::fs::hard_link(&orig, &link).unwrap();
        assert!(write_report_new(&link, "{}").is_err());
        assert_eq!(std::fs::read(&orig).unwrap(), b"%PDF-1.7-original");
        let fresh = dir.join("fresh-report.json");
        write_report_new(&fresh, "{\"ok\":true}").unwrap();
        assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "{\"ok\":true}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
