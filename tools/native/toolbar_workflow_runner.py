"""Shared native toolbar verification and Reader toolbar parity runners for 2014/2024."""
import argparse
import hashlib
import json
import shutil
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable, Optional

from pypdf import PdfReader

from workflow_driver_common import (
    ROOT,
    _require,
    check_reader_console,
    execute_probe_process,
    load_fixture,
    load_native_module,
    prepare_workflow_observer,
    scp_to_windows,
    sha256_file,
    wait_observer_installed,
)

for _p in (str(ROOT / "tools/acrobat"), str(ROOT / "tools/native")):
    if _p not in sys.path:
        sys.path.insert(0, _p)

import fighter_additional_diagnostics as diagnostics
from verify import canonical_fields, inspect, script_hashes
from workflow_state_comparison import encoded_state

SOURCE = "SOURCE SELECTION DIALOG"


@dataclass(frozen=True)
class NativeToolbarEdition:
    edition: str
    description: str
    fixture_marker: str
    output_prefix: str
    include_fixture_field: bool
    faction_pc_name: str
    theme_pc_name: str
    bold_label: str
    check_direct_printf: bool
    expected_format2_errors: Optional[int]
    record_case4_format2_count: bool
    case_print_prefix: str
    case3_label: str


@dataclass(frozen=True)
class ReaderToolbarEdition:
    edition: str
    description: str
    console_sentinel: str
    fixture_marker: str
    observer_filename: str
    output_prefix: str
    run_tag_prefix: str
    binary_required: bool
    include_fixture_field: bool
    check_phase2_apis: bool
    native_pass_msg: str
    phase1_pass_msg: str
    phase2_pass_msg: str
    mixed_pass_msg: str
    require_reference: Callable[[Path, str], dict]


def run_toolbar_probe(
    binary,
    pdf,
    scenario,
    folder,
    label,
    timeout=300,
    allow_upstream_format2=False,
    expected_format2_errors=None,
):
    proc, data, evidence, log, elapsed = execute_probe_process(
        binary,
        pdf,
        scenario,
        folder,
        label,
        timeout=timeout,
        evidence_suffix="-report.json",
    )
    _require(
        not data["diagnostics"]["console"]["messages"],
        (label, data["diagnostics"]["console"]["messages"]),
    )
    errs = data["diagnostics"]["errors"]
    if allow_upstream_format2 and (expected_format2_errors is not None or errs):
        _require(
            all(s["passed"] for s in data["stages"]),
            (label, data.get("error"), str(log)),
        )
        if expected_format2_errors is not None:
            _require(len(errs) == expected_format2_errors, (label, errs))
        _require(
            all(
                e.get("field") == "Carrying Capacity Multiplier"
                and e.get("event") == "F"
                and "format2" in str(e.get("stack", ""))
                for e in errs
            ),
            (label, errs),
        )
    else:
        _require(proc.returncode == 0, (label, data.get("error"), str(log)))
        _require(data.get("passed") is True, (label, data.get("error")))
        _require(not errs, (label, errs))
    return {
        "probe": str(evidence),
        "seconds": elapsed,
        "strict_exit_code": proc.returncode,
        "diagnostics": data["diagnostics"],
        "stages": data["stages"],
    }


def build_native_toolbar_parser(edition: NativeToolbarEdition):
    parser = argparse.ArgumentParser(description=edition.description)
    parser.add_argument(
        "--binary",
        type=Path,
        default=ROOT / "target/debug/mpmb-reader",
        help="Runtime binary to qualify",
    )
    return parser


def run_native_toolbar_workflows(edition: NativeToolbarEdition, argv=None):
    args = build_native_toolbar_parser(edition).parse_args(argv)
    pdf, orig_sha = load_fixture(edition.fixture_marker)
    orig_scripts = script_hashes(pdf)
    folder = ROOT / "output/testing" / f"{edition.output_prefix}-{time.time_ns()}"
    folder.mkdir(parents=True)
    binary = folder / "mpmb-reader"
    shutil.copy2(args.binary.resolve(), binary)
    binary_sha = hashlib.sha256(binary.read_bytes()).hexdigest()
    report: dict[str, Any] = {"passed": False}
    if edition.include_fixture_field:
        report["fixture"] = edition.edition
    report.update(
        {
            "binary": str(args.binary.resolve()),
            "binary_sha256": binary_sha,
            "fixture_sha256": orig_sha,
            "cases": {},
        }
    )
    print(folder, flush=True)

    def probe(target_pdf, scenario, label, allow_upstream_format2=False):
        return run_toolbar_probe(
            binary,
            target_pdf,
            scenario,
            folder,
            label,
            allow_upstream_format2=allow_upstream_format2,
            expected_format2_errors=edition.expected_format2_errors,
        )

    faction_pc_js = json.dumps(edition.faction_pc_name)
    bold_label_js = json.dumps(edition.bold_label)

    try:
        # Case 1: Faction (event.changeEx + buttonGetIcon ===), ALlog dates (scand/printd), decimal comma (printf)
        c1_pdf = folder / "case1-faction-allog.pdf"
        c1_allog_code = (
            "var alList=What('Template.extras.ALlog').split(',').slice(1);"
            "if(!alList.length)throw Error('ALlog template missing: '+What('Template.extras.ALlog'));"
            "var pre=alList[0];"
            "Value('DateFormat_Remember','d-m-yyyy');"
            "var df=getField(pre+'AdvLog.1.date');"
            "df.value='2024-03-05';"
            "var s1=JSON.parse(__host.snapshot())[df.name].formatted;"
            "Value('DateFormat_Remember','d mmm yyyy');"
            "df.value='2024-03-06';"
            "var s2=JSON.parse(__host.snapshot())[df.name].formatted;"
            "Value('Decimal Separator','comma');"
            "var gp=getField(pre+'AdvLog.1.gold.gain');"
            "gp.value='1200+34.5';"
            "var gfmt=JSON.parse(__host.snapshot())[gp.name].formatted;"
        )
        if edition.check_direct_printf:
            c1_allog_code += (
                "var pf0=util.printf('%,0.2f',1234.5),pf2=util.printf('%,2.1f',1234.5);"
                "if(s1!=='5-3-2024')throw Error('Bad d-m-yyyy: '+s1);"
                "if(s2!=='6 Mar 2024')throw Error('Bad d mmm yyyy: '+s2);"
                "if(gfmt!=='1.234,5')throw Error('Bad comma printf via format2: '+gfmt);"
                "if(pf0!=='1,234.50'||pf2!=='1.234,5')throw Error('Bad direct printf: '+pf0+' / '+pf2);"
                "({pre:pre,d1:s1,d2:s2,gold:gfmt,pf0:pf0,pf2:pf2})"
            )
        else:
            c1_allog_code += (
                "if(s1!=='5-3-2024')throw Error('Bad d-m-yyyy: '+s1);"
                "if(s2!=='6 Mar 2024')throw Error('Bad d mmm yyyy: '+s2);"
                "if(gfmt!=='1.234,5')throw Error('Bad comma printf via format2: '+gfmt);"
                "({pre:pre,d1:s1,d2:s2,gold:gfmt})"
            )

        c1_scenario = {
            "dialogs": [{"title": SOURCE, "result": "ok"}] + [{"result": "ok"}] * 10,
            "alerts": [1] * 20,
            "steps": [
                {"op": "advance", "ms": 4100},
                {"op": "edit", "field": "PC Name", "value": edition.faction_pc_name},
                {"op": "select-choice", "field": "Background_Faction.Text", "value": "harpers"},
                {"op": "advance", "ms": 500},
                {
                    "op": "eval",
                    "code": (
                        "var sym=getField('Symbol'),harp=getField('SaveIMG.Faction.harpers.symbol'),rank=getField('Background_FactionRank.Text');"
                        "if(sym.display!==display.visible)throw Error('Symbol not visible');"
                        "if(sym.buttonGetIcon()!==harp.buttonGetIcon())throw Error('Symbol icon identity mismatch');"
                        "if(rank.numItems<4)throw Error('Faction ranks not populated: '+rank.numItems);"
                        "if(getField('Background_Faction.Text').editable!==true)throw Error('Faction combo should be editable');"
                        "({ranks:rank.numItems,editable:getField('Background_Faction.Text').editable})"
                    ),
                },
                {"op": "eval", "code": "__host.command(\"DoTemplate('ALlog','Add',null,true)\")"},
                {"op": "advance", "ms": 500},
                {"op": "eval", "code": c1_allog_code},
                {"op": "save", "path": str(c1_pdf)},
            ],
        }
        r1 = probe(pdf, c1_scenario, "case1-create")
        _require(script_hashes(c1_pdf) == orig_scripts, 'script_hashes(c1_pdf) == orig_scripts')
        r1_reopen = probe(
            c1_pdf,
            {
                "dialogs": [{"result": "ok"}] * 10,
                "alerts": [1] * 20,
                "steps": [
                    {"op": "advance", "ms": 4100},
                    {
                        "op": "eval",
                        "code": (
                            "var sym=getField('Symbol'),harp=getField('SaveIMG.Faction.harpers.symbol');"
                            "if(sym.buttonGetIcon()!==harp.buttonGetIcon())throw Error('Cold icon identity mismatch');"
                            "var pre=What('Template.extras.ALlog').split(',').slice(1)[0];"
                            "if(What(pre+'AdvLog.1.date')!=='2024-03-06')throw Error('Cold AL date lost: '+What(pre+'AdvLog.1.date'));"
                            "if(What('Background_Faction.Text')!=='harpers')throw Error('Cold faction lost');"
                            "true"
                        ),
                    },
                ],
            },
            "case1-reopen",
        )
        report["cases"]["faction_allog_dates_printf"] = {
            "passed": True,
            "create": r1["probe"],
            "reopen": r1_reopen["probe"],
            "pdf": str(c1_pdf),
        }
        print(
            f"{edition.case_print_prefix}Case 1 (Faction + ALlog dates + printf comma + cold icon ===): PASS",
            flush=True,
        )

        # Case 2: Sources dialog + Patreon dialog (util.iconStreamFromIcon + Date.toSource + launchURL + pane)
        c2_pdf = folder / "case2-sources-patreon.pdf"
        c2_scenario = {
            "dialogs": [
                {"title": SOURCE, "result": "ok"},
                {"title": SOURCE, "event": "BTRA"},
                {"title": SOURCE, "event": "bLin"},
                {"title": SOURCE, "result": "ok"},
                {"title": "SUPPORT ON PATREON DIALOG", "event": "bPat"},
                {"title": "SUPPORT ON PATREON DIALOG", "result": "ok"},
            ]
            + [{"result": "ok"}] * 10,
            "alerts": [1] * 20,
            "steps": [
                {"op": "advance", "ms": 4100},
                {
                    "op": "eval",
                    "code": (
                        "var m=app.monitors.primary();if(!m||!m[0]||m[0].rect[3]!==1080)throw Error('monitors');"
                        "if(/hamburger/i.test(app.listMenuItems().toSource()))throw Error('listMenuItems');"
                        "if(pane!=='bookmarks')throw Error('Expected OpeningStatement pane=bookmarks, got '+pane);"
                        "true"
                    ),
                },
                {"op": "eval", "code": "__host.command('resourceDecisionDialog()')"},
                {"op": "advance", "ms": 500},
                {"op": "eval", "code": "__host.command('PatreonStatement(true)')"},
                {"op": "advance", "ms": 500},
                {
                    "op": "eval",
                    "code": (
                        "var saved=eval_ish(getField('SaveIMG.Patreon').submitName);"
                        "if(!(saved instanceof Date)||isNaN(saved.getTime()))throw Error('Patreon Date.toSource failed: '+getField('SaveIMG.Patreon').submitName);"
                        "var diag=JSON.parse(__host.diagnostics());"
                        "if(!diag.launchedUrls.some(function(u){return /patreon|flapkan/i.test(u.url)}))throw Error('Patreon launchURL missing: '+JSON.stringify(diag.launchedUrls));"
                        "({date:saved.toISOString(),urls:diag.launchedUrls.map(function(u){return u.url})})"
                    ),
                },
                {"op": "save", "path": str(c2_pdf)},
            ],
        }
        r2 = probe(pdf, c2_scenario, "case2-create")
        _require(script_hashes(c2_pdf) == orig_scripts, 'script_hashes(c2_pdf) == orig_scripts')
        report["cases"]["sources_patreon_iconstream_launchurl_pane"] = {
            "passed": True,
            "create": r2["probe"],
            "launched_urls": r2["diagnostics"]["launchedUrls"],
            "pane": r2["diagnostics"]["pane"],
        }
        print(
            f"{edition.case_print_prefix}Case 2 (Sources link_text + monitors + Patreon iconStream + Date.toSource + launchURL + pane): PASS",
            flush=True,
        )

        # Case 3: Highlighting fillColor, non-BMP Unicode notes, MakeMobileReady toggle, ResetAll
        c3_pdf = folder / "case3-color-nonbmp-mobile.pdf"
        c3_unmobile_pdf = folder / "case3-unmobile.pdf"
        c3_reset_pdf = folder / "case3-reset.pdf"
        c3_scenario = {
            "dialogs": [{"title": SOURCE, "result": "ok"}] + [{"result": "ok"}] * 10,
            "alerts": [1] * 20,
            "steps": [
                {"op": "advance", "ms": 4100},
                {"op": "edit", "field": "PC Name", "value": edition.theme_pc_name},
                {
                    "op": "eval",
                    "code": (
                        "__host.command(\"ColoryOptions(['color','highlights','adobe default'])\");"
                        "var hl=getField('Highlighting').fillColor;"
                        "if(!Array.isArray(hl)||hl[0]!=='RGB')throw Error('Bad Highlighting.fillColor: '+JSON.stringify(hl));"
                        f"var bold=toUni({bold_label_js},'bold')+' 🔥';"
                        "getField('Notes.Left').value=bold;"
                        "__host.command('MakeMobileReady(true)');"
                        "if(!CurrentVars.mobileset||!CurrentVars.mobileset.active)throw Error('Mobile mode not active');"
                        "if(getField('PC Name').readonly!==true)throw Error('PC Name should be readonly in mobile mode');"
                        "({bold:bold,hl:hl})"
                    ),
                },
                {"op": "save", "path": str(c3_pdf)},
            ],
        }
        r3 = probe(pdf, c3_scenario, "case3-create")
        _require(script_hashes(c3_pdf) == orig_scripts, 'script_hashes(c3_pdf) == orig_scripts')
        c3_fields = canonical_fields(PdfReader(c3_pdf))
        _require("🔥" in c3_fields["Notes.Left"]["/V"], c3_fields["Notes.Left"]["/V"])
        r3_reopen = probe(
            c3_pdf,
            {
                "dialogs": [{"result": "ok"}] * 10,
                "alerts": [1] * 20,
                "steps": [
                    {"op": "advance", "ms": 4100},
                    {
                        "op": "eval",
                        "code": (
                            "var hl=getField('Highlighting').fillColor;"
                            "if(hl[0]!=='RGB'||Math.abs(hl[1]-0.8)>0.01)throw Error('Cold Highlighting.fillColor lost: '+JSON.stringify(hl));"
                            "if(What('Notes.Left').indexOf('🔥')<0)throw Error('Cold non-BMP lost');"
                            "__host.command('MakeMobileReady(false)');"
                            "if(CurrentVars.mobileset.active)throw Error('Mobile mode did not disable');"
                            "if(getField('PC Name').readonly!==false)throw Error('PC Name still readonly after unmobile');"
                            "true"
                        ),
                    },
                    {"op": "save", "path": str(c3_unmobile_pdf)},
                ],
            },
            "case3-reopen-unmobile",
        )
        r3_reset = probe(
            c3_unmobile_pdf,
            {
                "dialogs": [{"result": "ok"}] * 10,
                "alerts": [1] * 20,
                "steps": [
                    {"op": "advance", "ms": 4100},
                    {"op": "eval", "code": "__host.command('ResetAll(true)')"},
                    {"op": "advance", "ms": 1000},
                    {
                        "op": "eval",
                        "code": "if(What('PC Name')!=='')throw Error('ResetAll did not clear PC Name: '+What('PC Name'));true",
                    },
                    {"op": "save", "path": str(c3_reset_pdf)},
                ],
            },
            "case3-reset",
            allow_upstream_format2=True,
        )
        _require(script_hashes(c3_unmobile_pdf) == orig_scripts, 'script_hashes(c3_unmobile_pdf) == orig_scripts')
        _require(script_hashes(c3_reset_pdf) == orig_scripts, 'script_hashes(c3_reset_pdf) == orig_scripts')
        report["cases"]["color_nonbmp_mobile_reset"] = {
            "passed": True,
            "create": r3["probe"],
            "reopen_unmobile": r3_reopen["probe"],
            "reset": r3_reset["probe"],
            "upstream_format2_errors": len(r3_reset["diagnostics"]["errors"]),
        }
        print(f"{edition.case_print_prefix}Case 3 ({edition.case3_label}): PASS", flush=True)

        # Case 4: DirectImport built-in Faction icon === + XFDF export/import + FAQ.pdf + Print
        c4_xfdf = folder / "case4-export.xfdf"
        c4_import_pdf = folder / "case4-direct-import.pdf"
        c4_xfdf_pdf = folder / "case4-xfdf-import.pdf"
        c4_attach_dir = folder / "attachments"
        c4_print_dir = folder / "prints"
        r4_direct = probe(
            pdf,
            {
                "dialogs": [
                    {"title": SOURCE, "result": "ok"},
                    {
                        "title": "IMPORT FROM PDF DIALOG",
                        "result": "ok",
                        "values": {
                            "fLoc": str(c1_pdf),
                            "fRel": False,
                            "icYe": False,
                            "icNo": True,
                        },
                    },
                ]
                + [{"result": "ok"}] * 30,
                "alerts": [1] * 30,
                "attachment_output_dir": str(c4_attach_dir),
                "print_output_dir": str(c4_print_dir),
                "steps": [
                    {"op": "advance", "ms": 4100},
                    {"op": "eval", "code": "__host.command('DirectImport(true)')"},
                    {"op": "advance", "ms": 2000},
                    {
                        "op": "eval",
                        "code": (
                            f"if(What('PC Name')!=={faction_pc_js})throw Error('DirectImport PC Name mismatch: '+What('PC Name'));"
                            "if(What('Background_Faction.Text')!=='harpers')throw Error('DirectImport Faction mismatch');"
                            "var sym=getField('Symbol'),harp=getField('SaveIMG.Faction.harpers.symbol');"
                            "if(sym.buttonGetIcon()!==harp.buttonGetIcon())throw Error('DirectImport built-in Faction icon not recognized via ===');"
                            "var xfdf=exportAsXFDFStr({aFields:['PC Name','Background_Faction.Text','Extra.Notes']});"
                            f"if(xfdf.indexOf({faction_pc_js})<0)throw Error('XFDF export missing PC Name');"
                            "exportDataObject({cName:'FAQ.pdf',nLaunch:0});"
                            "Value('Print Remember','false!#TheListSeparator#!0,CSfront');"
                            "__host.command('PrintTheSheet()');"
                            "xfdf"
                        ),
                    },
                    {"op": "save", "path": str(c4_import_pdf)},
                ],
            },
            "case4-direct-xfdf-attach-print",
            allow_upstream_format2=True,
        )
        xfdf_text = r4_direct["stages"][-2]["result"]
        c4_xfdf.write_text(xfdf_text)
        _require(list(c4_attach_dir.glob("*.pdf")), "FAQ.pdf export missing")
        prints = list(c4_print_dir.glob("*.pdf"))
        _require(prints and len(PdfReader(prints[0]).pages) == 1, "Print output invalid")
        r4_xfdf = probe(
            pdf,
            {
                "dialogs": [{"title": SOURCE, "result": "ok"}] + [{"result": "ok"}] * 10,
                "alerts": [1] * 20,
                "steps": [
                    {"op": "advance", "ms": 4100},
                    {"op": "eval", "code": f"importAnXFDF({json.dumps(str(c4_xfdf))})"},
                    {"op": "advance", "ms": 1000},
                    {
                        "op": "eval",
                        "code": f"if(What('PC Name')!=={faction_pc_js})throw Error('XFDF import PC Name mismatch');true",
                    },
                    {"op": "save", "path": str(c4_xfdf_pdf)},
                ],
            },
            "case4-xfdf-import",
        )
        _require(script_hashes(c4_import_pdf) == orig_scripts, 'script_hashes(c4_import_pdf) == orig_scripts')
        _require(script_hashes(c4_xfdf_pdf) == orig_scripts, 'script_hashes(c4_xfdf_pdf) == orig_scripts')
        case4_entry: dict[str, Any] = {
            "passed": True,
            "direct": r4_direct["probe"],
            "xfdf_import": r4_xfdf["probe"],
            "print_pdf": str(prints[0]),
        }
        if edition.record_case4_format2_count:
            case4_entry["upstream_format2_errors"] = len(r4_direct["diagnostics"]["errors"])
        report["cases"]["direct_import_xfdf_attachment_print"] = case4_entry
        print(
            f"{edition.case_print_prefix}Case 4 (DirectImport built-in icon === + XFDF export/import + FAQ.pdf + Print): PASS",
            flush=True,
        )

        _require(
            sha256_file(pdf) == orig_sha,
            'hashlib.sha256(pdf.read_bytes()).hexdigest() == orig_sha',
        )
        report["passed"] = True
    except Exception as exc:
        report["error"] = str(exc)
        raise
    finally:
        (folder / "toolbar-workflows.json").write_text(json.dumps(report, indent=2))
        print(folder / "toolbar-workflows.json", flush=True)


def run_reader_toolbar_native_probe(binary, pdf, scenario, folder, label, console_sentinel, timeout=300):
    proc, data, _evidence, log, _elapsed = execute_probe_process(
        binary,
        pdf,
        scenario,
        folder,
        label,
        timeout=timeout,
        evidence_suffix="-report.json",
    )
    _require(proc.returncode == 0 and data.get("passed") is True, (label, data.get("error"), str(log)))
    _require(not data["diagnostics"]["errors"], (label, data["diagnostics"]["errors"]))
    msgs = [
        (m["text"] if isinstance(m, dict) else str(m)).rstrip("\r\n")
        for m in data["diagnostics"]["console"]["messages"]
    ]
    _require(msgs == [console_sentinel], (label, msgs))
    return data


def read_toolbar_payload(pdf):
    fields = canonical_fields(PdfReader(pdf))
    raw = fields["PC Name"]["/V"]
    data = json.loads(raw)
    _require(data.pop("sentinel", None) == "\u00a0\u2028\U0001f600", "Missing Unicode sentinel")
    return data


def build_reader_toolbar_parser(edition: ReaderToolbarEdition):
    parser = argparse.ArgumentParser(description=edition.description)
    parser.add_argument("--readiness", type=Path, required=True)
    if edition.binary_required:
        parser.add_argument("--binary", type=Path, required=True)
    else:
        parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/mpmb-reader")
    return parser


def run_reader_toolbar_parity(
    edition: ReaderToolbarEdition,
    argv=None,
    control_mod=None,
    closing_mod=None,
):
    if control_mod is None:
        import control as control_mod
    if closing_mod is None:
        import reader_document_controls as closing_mod

    args = build_reader_toolbar_parser(edition).parse_args(argv)
    reference = edition.require_reference(args.readiness, control_mod.harness_fingerprint())
    console_mod = load_native_module("reader_console", "reader-console.py")
    style = load_native_module("reader_style", "default-style-persistence.py")

    out = ROOT / "output/testing" / f"{edition.output_prefix}-{time.time_ns()}"
    out.mkdir(parents=True)
    print(out, flush=True)

    orig_pdf, _orig_sha = load_fixture(edition.fixture_marker)
    source, _manifest_path, _manifest = prepare_workflow_observer(
        orig_pdf, ROOT / "tools/native" / edition.observer_filename
    )
    expected_scripts = script_hashes(source)
    binary = out / "mpmb-reader"
    shutil.copy2(args.binary.resolve(), binary)
    binary_sha = sha256_file(binary)

    nat_s1 = out / "native-phase1-mobile.pdf"
    nat_s2 = out / "native-phase2-unmobile.pdf"
    nat_steps_1 = [
        {"op": "advance", "ms": 4100},
        {"op": "eval", "code": "__host.command(\"DoTemplate('ALlog','Add',null,true)\")"},
        {"op": "advance", "ms": 500},
        {
            "op": "eval",
            "code": (
                "Value('DateFormat_Remember','d mmm yyyy');"
                "Value('Decimal Separator','comma');"
                "var pre=What('Template.extras.ALlog').split(',').slice(1)[0];"
                "getField(pre+'AdvLog.1.date').value='2024-03-06';"
                "getField(pre+'AdvLog.1.gold.gain').value='1200+34.5';"
                "true"
            ),
        },
        {"op": "advance", "ms": 500},
        {"op": "eval", "code": diagnostics.native_request()},
        {"op": "eval", "code": "Value('User Script','');true"},
        {"op": "save", "path": str(nat_s1)},
    ]
    run_reader_toolbar_native_probe(
        binary,
        source,
        {"dialogs": [{"result": "ok"}] * 10, "alerts": [1] * 20, "steps": nat_steps_1},
        out,
        "native-p1",
        edition.console_sentinel,
    )
    _require(script_hashes(nat_s1) == expected_scripts, 'script_hashes(nat_s1) == expected_scripts')
    nat_state_1 = read_toolbar_payload(nat_s1)

    nat_steps_2 = [
        {"op": "advance", "ms": 4100},
        {"op": "eval", "code": diagnostics.native_request()},
        {"op": "eval", "code": "Value('User Script','');true"},
        {"op": "save", "path": str(nat_s2)},
    ]
    run_reader_toolbar_native_probe(
        binary,
        nat_s1,
        {"dialogs": [{"result": "ok"}] * 10, "alerts": [1] * 20, "steps": nat_steps_2},
        out,
        "native-p2",
        edition.console_sentinel,
    )
    _require(script_hashes(nat_s2) == expected_scripts, 'script_hashes(nat_s2) == expected_scripts')
    nat_state_2 = read_toolbar_payload(nat_s2)
    print(edition.native_pass_msg, flush=True)

    run_tag = f"{edition.run_tag_prefix}-{time.time_ns()}"
    base = control_mod.remote_path("runs/" + run_tag)
    remote = base + ".pdf"
    opened = False
    report: dict[str, Any] = {"passed": False}
    if edition.include_fixture_field:
        report["fixture"] = edition.edition
    report.update(
        {
            "binary": str(args.binary.resolve()),
            "binary_sha256": binary_sha,
            "readiness": str(args.readiness.resolve()),
            "reference": reference,
            "input": str(source),
            "input_sha256": sha256_file(source),
            "native_states": {"phase1": nat_state_1, "phase2": nat_state_2},
            "reader_states": {},
            "console_checks": [],
            "mixed_native": None,
            "display_checks": {},
        }
    )

    def check_console():
        check_reader_console(
            control_mod,
            console_mod,
            remote,
            edition.console_sentinel,
            report["console_checks"],
            request=True,
        )

    try:
        with control_mod.desktop_lock():
            try:
                _require(
                    not [
                        r
                        for r in control_mod.command("inspect")
                        if r["class"] == "AcrobatSDIWindow" and ".pdf" in r["name"].lower()
                    ],
                    "Pre-existing Reader document",
                )
                scp_to_windows(control_mod, source, remote)
                opened = True
                control_mod.ensure_document(remote)
                wait_observer_installed(control_mod, remote)
                control_mod.script("call", path=remote, name="DoTemplate", args=["ALlog", "Add", None, True])
                al_list = control_mod.script("read", path=remote, fields=["Template.extras.ALlog"])["fields"][
                    "Template.extras.ALlog"
                ]
                al_pre = al_list.split(",")[1]
                control_mod.script(
                    "set",
                    path=remote,
                    values={"DateFormat_Remember": "d mmm yyyy", "Decimal Separator": "comma"},
                )
                control_mod.script(
                    "set",
                    path=remote,
                    values={
                        al_pre + "AdvLog.1.date": "2024-03-06",
                        al_pre + "AdvLog.1.gold.gain": "1200+34.5",
                    },
                )

                timer1 = diagnostics.reader_request(control_mod, remote)
                summary1 = control_mod.script("field_summary", path=remote, fields=["PC Name"])["fields"]["PC Name"]
                control_mod.script("set", path=remote, values={"User Script": ""})
                rdr_remote_1 = base + "-phase1-mobile.pdf"
                control_mod.script("save", path=remote, output=rdr_remote_1)
                remote = rdr_remote_1
                rdr_s1 = control_mod.fetch(remote, out / "reader-phase1-mobile.pdf")
                rdr_state_1 = style.saved_capture(rdr_s1, summary1, source)
                _require(script_hashes(rdr_s1) == expected_scripts, 'script_hashes(rdr_s1) == expected_scripts')
                check_console()
                report["phase1_close"] = closing_mod.close_saved(control_mod, remote)
                opened = False

                _require(
                    encoded_state(rdr_state_1) == encoded_state(nat_state_1),
                    ("Phase 1 Reader vs Native mismatch", rdr_state_1, nat_state_1),
                )
                report["reader_states"]["phase1"] = {"state": rdr_state_1, "timer": timer1, "pdf": str(rdr_s1)}
                print(edition.phase1_pass_msg, flush=True)

                remote, report["phase2_reopen"] = closing_mod.reopen_snapshot(control_mod, remote)
                opened = True
                control_mod.ensure_document(remote)
                wait_observer_installed(control_mod, remote)
                timer2 = diagnostics.reader_request(control_mod, remote)
                summary2 = control_mod.script("field_summary", path=remote, fields=["PC Name"])["fields"]["PC Name"]
                control_mod.script("set", path=remote, values={"User Script": ""})
                rdr_remote_2 = base + "-phase2-unmobile.pdf"
                control_mod.script("save", path=remote, output=rdr_remote_2)
                remote = rdr_remote_2
                rdr_s2 = control_mod.fetch(remote, out / "reader-phase2-unmobile.pdf")
                rdr_state_2 = style.saved_capture(rdr_s2, summary2, source)
                _require(script_hashes(rdr_s2) == expected_scripts, 'script_hashes(rdr_s2) == expected_scripts')
                check_console()
                report["phase2_close"] = closing_mod.close_saved(control_mod, remote)
                opened = False

                report["reader_states"]["phase2"] = {"state": rdr_state_2, "timer": timer2, "pdf": str(rdr_s2)}
                for key in ("alLog", "highlightingFill", "notesLeft", "preMobile", "mobile", "pages", "errors"):
                    _require(
                        rdr_state_2[key] == nat_state_2[key],
                        ("Phase 2 persistent state mismatch", key, rdr_state_2[key], nat_state_2[key]),
                    )
                if edition.check_phase2_apis:
                    for api_key in (
                        "printf",
                        "scand",
                        "dateToSourceRoundtrip",
                        "iconStreamValid",
                        "factionEditable",
                    ):
                        _require(
                            rdr_state_2["apis"][api_key] == nat_state_2["apis"][api_key],
                            (
                                "Phase 2 API mismatch",
                                api_key,
                                rdr_state_2["apis"][api_key],
                                nat_state_2["apis"][api_key],
                            ),
                        )
                    report["phase2_reader_vm_notes"] = {
                        "reader_calculation": rdr_state_2["calculation"],
                        "native_calculation": nat_state_2["calculation"],
                        "reader_monitors_primary": rdr_state_2["apis"]["monitorsPrimaryValid"],
                        "native_monitors_primary": nat_state_2["apis"]["monitorsPrimaryValid"],
                    }
                print(edition.phase2_pass_msg, flush=True)
            finally:
                if opened:
                    try:
                        report["cleanup_close"] = closing_mod.close_saved(control_mod, remote)
                        opened = False
                    except Exception as err:
                        report["cleanup_error"] = str(err)

        for label, npdf, rpdf in [("phase1", nat_s1, rdr_s1), ("phase2", nat_s2, rdr_s2)]:
            al_pre_chk = nat_state_1["alLog"]["prefix"]
            n_ins = inspect(
                npdf,
                {al_pre_chk + "AdvLog.1.date": "2024-03-06", al_pre_chk + "AdvLog.1.gold.gain": "1200+34.5"},
            )
            r_ins = inspect(
                rpdf,
                {al_pre_chk + "AdvLog.1.date": "2024-03-06", al_pre_chk + "AdvLog.1.gold.gain": "1200+34.5"},
            )
            n_date_ap = [w["appearance_text"].strip() for w in n_ins["widgets"] if w["name"] == al_pre_chk + "AdvLog.1.date"]
            r_date_ap = [w["appearance_text"].strip() for w in r_ins["widgets"] if w["name"] == al_pre_chk + "AdvLog.1.date"]
            n_gold_ap = [w["appearance_text"].strip() for w in n_ins["widgets"] if w["name"] == al_pre_chk + "AdvLog.1.gold.gain"]
            r_gold_ap = [w["appearance_text"].strip() for w in r_ins["widgets"] if w["name"] == al_pre_chk + "AdvLog.1.gold.gain"]
            _require(n_date_ap == r_date_ap == ["6 Mar 2024"], (label, n_date_ap, r_date_ap))
            _require(n_gold_ap == r_gold_ap == ["1.234,5"], (label, n_gold_ap, r_gold_ap))
            report["display_checks"][label] = {
                "date_ap_native": n_date_ap,
                "date_ap_reader": r_date_ap,
                "gold_ap_native": n_gold_ap,
                "gold_ap_reader": r_gold_ap,
            }

        mixed_pdf = out / "mixed-native-from-reader-p1.pdf"
        run_reader_toolbar_native_probe(
            binary,
            rdr_s1,
            {
                "dialogs": [{"result": "ok"}] * 10,
                "alerts": [1] * 20,
                "steps": nat_steps_2[:-1] + [{"op": "save", "path": str(mixed_pdf)}],
            },
            out,
            "mixed-native",
            edition.console_sentinel,
        )
        _require(script_hashes(mixed_pdf) == expected_scripts, 'script_hashes(mixed_pdf) == expected_scripts')
        mixed_state = read_toolbar_payload(mixed_pdf)
        _require(
            encoded_state(mixed_state) == encoded_state(nat_state_2),
            ("Mixed Native vs Native phase 2 mismatch", mixed_state, nat_state_2),
        )
        report["mixed_native"] = {"passed": True, "pdf": str(mixed_pdf), "state": mixed_state}
        report["passed"] = True
        print(edition.mixed_pass_msg, flush=True)
    except Exception as err:
        report["error"] = str(err)
        raise
    finally:
        (out / "toolbar-parity.json").write_text(json.dumps(report, indent=2) + "\n")
        print(out / "toolbar-parity.json", flush=True)
