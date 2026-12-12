"""Shared native verification and Reader parity runners for 2014/2024 class suites."""
import argparse
import copy
import json
import shutil
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable, Optional, Sequence

from workflow_driver_common import (
    ROOT,
    _require,
    check_reader_console,
    dismiss_modal_dialogs,
    execute_probe_process,
    load_fixture,
    load_native_module,
    parse_cmd_call,
    parse_spend_eval,
    prepare_workflow_observer,
    scp_to_windows,
    sha256_file,
    wait_observer_installed,
)

for _p in (str(ROOT / "tools/acrobat"), str(ROOT / "tools/native")):
    if _p not in sys.path:
        sys.path.insert(0, _p)

import fighter_additional_diagnostics as diagnostics
import subclass_audit_qualification as qualification
from profile_qualification import finalize_profile_qualification
from verify import inspect, script_hashes
from workflow_state_comparison import encoded_state

ABILITY_FIELDS = ("Str", "Dex", "Con", "Int", "Wis", "Cha")


@dataclass(frozen=True)
class NativeClassEdition:
    edition: str
    description: str
    profiles: dict
    console_sentinel: str
    validate_profile_state: Callable[[str, str, dict], None]
    batch_choices: Sequence[str]
    require_input_args: bool
    fixture_marker: Optional[str]
    observer_filename: str
    output_prefix: str
    summary_filename: str
    include_fixture_field: bool
    clear_user_script_before_save: bool
    profile_pass_prefix: str


@dataclass(frozen=True)
class ReaderClassEdition:
    edition: str
    description: str
    profiles: dict
    console_sentinel: str
    batch_choices: Sequence[str]
    skip_paired_display_help: Optional[str]
    native_summary_filename: str
    native_summary_error: str
    output_prefix: str
    summary_filename: str
    run_tag_prefix: str
    include_fixture_field: bool
    state_mismatch_label: str
    final_pc_name_template: str
    mixed_note_template: str
    pass_prefix: str
    require_reference: Callable[[Path, str], tuple[dict, str]]


def build_phase_steps(ops):
    steps = []
    for op in ops:
        kind = op[0]
        if kind == "edit":
            steps.append({"op": "edit", "field": op[1], "value": op[2]})
        elif kind == "cmd":
            steps.append({"op": "eval", "code": "__host.command(" + json.dumps(op[1]) + ")"})
            steps.append({"op": "advance", "ms": 1000})
        elif kind == "eval":
            steps.append({"op": "eval", "code": op[1]})
            steps.append({"op": "advance", "ms": 500})
        else:
            raise ValueError(f"Unknown op kind: {kind}")
    return steps


def execute_native_class_probe(
    binary,
    pdf_path,
    folder,
    label,
    steps,
    dialogs,
    alerts,
    console_sentinel,
    profile_name,
    timeout=600,
    record_to=None,
    track_dialog_trace=True,
):
    extra_env = (
        {"MPMB_DIALOG_TRACE_DIR": str(folder / f"{label}-dialogs")}
        if track_dialog_trace
        else None
    )
    proc, data, probe, _log, _elapsed = execute_probe_process(
        binary,
        pdf_path,
        {"steps": steps, "dialogs": dialogs, "alerts": alerts},
        folder,
        label,
        timeout=timeout,
        evidence_suffix="-probe.json",
        extra_env=extra_env,
    )
    messages = data.get("diagnostics", {}).get("console", {}).get("messages", [])
    _require(
        [m["text"] for m in messages] == [console_sentinel],
        (profile_name, label, messages, data.get("error")),
    )
    strict = copy.deepcopy(data)
    strict["diagnostics"]["console"]["messages"] = []
    checked = qualification.qualify_probe(proc.returncode, strict, label)
    if record_to is not None:
        record_to.append(dict(checked, probe=str(probe), expected_console=messages))
    _require(checked["passed"], (profile_name, label, checked))
    return data, probe


def run_native_class_profile(
    edition: NativeClassEdition,
    profile_name,
    source,
    instrumentation,
    binary,
    out_root,
    style,
    profile_mod,
    fields_mod,
):
    cfg = edition.profiles[profile_name]
    folder = out_root / profile_name
    folder.mkdir(parents=True, exist_ok=True)
    report = {"passed": False}
    if edition.include_fixture_field:
        report["fixture"] = edition.edition
    report.update(
        {
            "profile": profile_name,
            "batch": cfg["batch"],
            "description": cfg["description"],
            "input": str(source),
            "input_sha256": sha256_file(source),
            "instrumentation": str(instrumentation),
            "binary_sha256": sha256_file(binary),
            "phases": [],
            "probe_qualifications": [],
        }
    )
    expected_scripts = script_hashes(source)

    # Phase run 1: all primary phases in one session
    steps = [
        {"op": "advance", "ms": 5100},
        {"op": "assert", "values": {"User Script": "// MPMB workflow observer installed"}},
    ]
    capture_specs = []
    for phase_label, ops in cfg["phases"]:
        steps.extend(build_phase_steps(ops))
        steps.append({"op": "advance", "ms": 1000})
        steps.append({"op": "eval", "code": diagnostics.native_request()})
        steps.append({"op": "eval", "code": profile_mod.SUMMARY})
        summary_idx = len(steps) - 1
        if edition.clear_user_script_before_save:
            steps.append({"op": "eval", "code": "Value('User Script','');true"})
        saved_pdf = folder / f"{phase_label}.pdf"
        capture_specs.append((phase_label, summary_idx, saved_pdf))
        steps.append({"op": "save", "path": str(saved_pdf)})

    primary_dialogs = (
        cfg.get("dialogs", [{"title": "SOURCE SELECTION DIALOG", "result": "ok"}])
        + [{"result": "ok"}] * 100
    )
    primary_data, _ = execute_native_class_probe(
        binary,
        source,
        folder,
        "primary",
        steps,
        primary_dialogs,
        [1] * 100,
        edition.console_sentinel,
        profile_name,
        timeout=600,
        record_to=report["probe_qualifications"],
    )
    markers = [
        s["result"]
        for s in primary_data["stages"]
        if isinstance(s.get("result"), str) and s["result"].startswith(diagnostics.DONE)
    ]
    _require(
        markers == [diagnostics.DONE + str(i + 1) for i in range(len(capture_specs))],
        (profile_name, "primary", markers),
    )
    primary_phases = []
    for cap_label, summary_idx, saved_pdf in capture_specs:
        state = style.saved_capture(saved_pdf, primary_data["stages"][summary_idx]["result"], source)
        edition.validate_profile_state(profile_name, cap_label, state)
        _require(script_hashes(saved_pdf) == expected_scripts, (profile_name, cap_label, "script hashes changed"))
        canonical_check = fields_mod.compare(saved_pdf, dict(state["fields"], **state["resources"]))
        populated = {k: v for k, v in state["fields"].items() if str(v).strip()}
        visible_check = inspect(saved_pdf, populated)
        _require(visible_check["actual"] == populated, (profile_name, cap_label, "canonical mismatch"))
        missing_ap = [
            w["name"]
            for w in visible_check["widgets"]
            if w["visible"] and (not w["appearance"] or not (w["appearance_text"] or "").strip())
        ]
        _require(not missing_ap, (profile_name, cap_label, "missing visible AP text", missing_ap))
        primary_phases.append(
            {
                "label": cap_label,
                "pdf": str(saved_pdf),
                "pdf_sha256": sha256_file(saved_pdf),
                "state": state,
                "canonical": canonical_check,
            }
        )
    report["phases"].extend(primary_phases)

    # Phase run 2: cold reopen of last primary PDF + exact logical state equality + mixed_followup edit
    last_phase = primary_phases[-1]
    cold_label = last_phase["label"] + "-cold"
    follow_label, follow_ops = cfg["mixed_followup"]
    cold_steps = [
        {"op": "advance", "ms": 5100},
        {"op": "assert", "values": {"User Script": "// MPMB workflow observer installed"}},
        {"op": "eval", "code": diagnostics.native_request()},
        {"op": "eval", "code": profile_mod.SUMMARY},
    ]
    cold_pdf = folder / f"{cold_label}.pdf"
    cold_caps = [(cold_label, len(cold_steps) - 1, cold_pdf)]
    if edition.clear_user_script_before_save:
        cold_steps.append({"op": "eval", "code": "Value('User Script','');true"})
    cold_steps.append({"op": "save", "path": str(cold_pdf)})
    cold_steps.extend(build_phase_steps(follow_ops))
    cold_steps.append({"op": "advance", "ms": 1000})
    cold_steps.append({"op": "eval", "code": diagnostics.native_request()})
    cold_steps.append({"op": "eval", "code": profile_mod.SUMMARY})
    follow_pdf = folder / f"{follow_label}.pdf"
    cold_caps.append((follow_label, len(cold_steps) - 1, follow_pdf))
    if edition.clear_user_script_before_save:
        cold_steps.append({"op": "eval", "code": "Value('User Script','');true"})
    cold_steps.append({"op": "save", "path": str(follow_pdf)})

    reopen_data, _ = execute_native_class_probe(
        binary,
        last_phase["pdf"],
        folder,
        "reopen",
        cold_steps,
        [{"result": "ok"}] * 40,
        [1] * 40,
        edition.console_sentinel,
        profile_name,
        timeout=600,
        record_to=report["probe_qualifications"],
    )

    cold_state = style.saved_capture(cold_pdf, reopen_data["stages"][cold_caps[0][1]]["result"], source)
    _require(
        encoded_state(cold_state) == encoded_state(last_phase["state"]),
        (profile_name, "Cold reopen logical state diverged"),
    )
    _require(script_hashes(cold_pdf) == expected_scripts, 'script_hashes(cold_pdf) == expected_scripts')
    reopen_results = [
        {
            "label": cold_label,
            "pdf": str(cold_pdf),
            "pdf_sha256": sha256_file(cold_pdf),
            "state": cold_state,
            "canonical": fields_mod.compare(cold_pdf, dict(cold_state["fields"], **cold_state["resources"])),
        }
    ]

    follow_state = style.saved_capture(follow_pdf, reopen_data["stages"][cold_caps[1][1]]["result"], source)
    edition.validate_profile_state(profile_name, follow_label, follow_state)
    _require(script_hashes(follow_pdf) == expected_scripts, 'script_hashes(follow_pdf) == expected_scripts')
    reopen_results.append(
        {
            "label": follow_label,
            "pdf": str(follow_pdf),
            "pdf_sha256": sha256_file(follow_pdf),
            "state": follow_state,
            "canonical": fields_mod.compare(follow_pdf, dict(follow_state["fields"], **follow_state["resources"])),
        }
    )
    report["phases"].extend(reopen_results)
    report["passed"] = True
    (folder / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(
        f"{edition.profile_pass_prefix} {profile_name} ({len(report['phases'])} phases incl. cold reopen + follow-up): PASS",
        flush=True,
    )
    return report


def build_native_class_parser(edition: NativeClassEdition):
    parser = argparse.ArgumentParser(description=edition.description)
    parser.add_argument(
        "--input",
        type=Path,
        required=edition.require_input_args,
        help=f"Startup-observer instrumented {edition.edition} PDF",
    )
    parser.add_argument(
        "--instrumentation",
        type=Path,
        required=edition.require_input_args,
        help="input.json from prepare-workflow-observer.py",
    )
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/mpmb-reader")
    parser.add_argument("--batch", choices=list(edition.batch_choices), default="all")
    parser.add_argument("--profile", action="append", choices=sorted(edition.profiles))
    return parser


def run_native_class_cli(edition: NativeClassEdition, argv=None):
    args = build_native_class_parser(edition).parse_args(argv)

    orig_pdf = None
    orig_sha = None
    if edition.fixture_marker is not None:
        orig_pdf, orig_sha = load_fixture(edition.fixture_marker)

    if args.input and args.instrumentation:
        source = args.input.resolve()
        inst_path = args.instrumentation.resolve()
        manifest = json.loads(inst_path.read_text())
    else:
        _require(orig_pdf is not None, f"Missing fixture marker for auto-prepare in {edition.edition}")
        source, inst_path, manifest = prepare_workflow_observer(
            orig_pdf, ROOT / "tools/native" / edition.observer_filename
        )

    _require(
        manifest["passed"] and manifest["mode"] == "startup-script-timer",
        'manifest["passed"] and manifest["mode"] == "startup-script-timer"',
    )
    _require(
        Path(manifest["input"]).resolve() == source and manifest["input_sha256"] == sha256_file(source),
        'Path(manifest["input"]).resolve() == source and manifest["input_sha256"] == sha256_file(source)',
    )
    _require(
        manifest["observer_sha256"] == sha256_file(ROOT / "tools/native" / edition.observer_filename),
        f'manifest["observer_sha256"] == sha256_file(ROOT / "tools/native/{edition.observer_filename}")',
    )
    _require(
        manifest["diagnostic_helper_sha256"] == sha256_file(Path(diagnostics.__file__)),
        'manifest["diagnostic_helper_sha256"] == sha256_file(Path(diagnostics.__file__))',
    )

    selected = args.profile or [
        name for name, cfg in edition.profiles.items() if args.batch == "all" or cfg["batch"] == args.batch
    ]
    folder = ROOT / "output/testing" / f"{edition.output_prefix}-{time.time_ns()}"
    folder.mkdir(parents=True)
    binary = folder / "mpmb-reader"
    shutil.copy2(args.binary.resolve(), binary)
    print(folder, flush=True)

    style = load_native_module("class_style", "default-style-persistence.py")
    profile_mod = load_native_module("class_profile", "fighter-styles.py")
    fields_mod = load_native_module("class_fields", "field-state-comparison.py")

    summary = {"passed": False}
    if edition.include_fixture_field:
        summary["fixture"] = edition.edition
    if orig_pdf is not None:
        summary["original"] = str(orig_pdf)
        summary["original_sha256"] = orig_sha
    summary.update(
        {
            "batch": args.batch,
            "selected": selected,
            "input": str(source),
            "input_sha256": sha256_file(source),
            "instrumentation": str(inst_path),
            "binary_sha256": sha256_file(binary),
            "profiles": {},
        }
    )
    try:
        for name in selected:
            res = run_native_class_profile(
                edition,
                name,
                source,
                inst_path,
                binary,
                folder,
                style,
                profile_mod,
                fields_mod,
            )
            summary["profiles"][name] = {
                "passed": res["passed"],
                "report": str(folder / name / "report.json"),
                "phase_count": len(res["phases"]),
            }
        if orig_pdf is not None:
            _require(sha256_file(orig_pdf) == orig_sha, "Original fixture SHA256 changed during run")
        summary["passed"] = True
    except Exception as exc:
        summary["error"] = str(exc)
        raise
    finally:
        (folder / edition.summary_filename).write_text(json.dumps(summary, indent=2) + "\n")
        print(folder / edition.summary_filename, flush=True)


def execute_reader_ops(
    ops,
    last_state,
    *,
    profile_name,
    remote,
    control_mod,
    submit_with_dialogs,
    inputs_log,
):
    for op in ops:
        kind = op[0]
        if kind == "edit":
            if op[1] in ABILITY_FIELDS:
                reply = control_mod.script("set", path=remote, values={op[1]: op[2]})
            else:
                reply = submit_with_dialogs("set", timeout=240, values={op[1]: op[2]})
            inputs_log.append({"edit": [op[1], op[2]], "reply": reply})
        elif kind == "cmd":
            fn, fn_args = parse_cmd_call(op[1])
            reply = submit_with_dialogs("call", timeout=240, name=fn, args=fn_args)
            inputs_log.append({"call": fn, "args": fn_args, "reply": reply})
        elif kind == "eval":
            prefix, amt = parse_spend_eval(op[1])
            _require(last_state is not None, "last_state is not None")
            matches = [r for r in last_state["rows"] if r["name"].startswith(prefix)]
            _require(len(matches) == 1, (profile_name, prefix, matches))
            field = "Limited Feature Used " + matches[0]["row"]
            reply = control_mod.script("set", path=remote, values={field: amt})
            inputs_log.append({"spend": [prefix, field, amt], "reply": reply})
        else:
            raise ValueError(f"Unsupported op: {op}")


def run_reader_class_profile(
    edition: ReaderClassEdition,
    profile_name,
    native_profile_report_path,
    readiness_path,
    reference,
    binary,
    out_root,
    style,
    console_mod,
    fields_mod,
    profile_mod,
    skip_paired_display=False,
    control_mod=None,
    closing_mod=None,
):
    if control_mod is None:
        import control as control_mod
    if closing_mod is None:
        import reader_document_controls as closing_mod

    native = json.loads(native_profile_report_path.read_text())
    _require(native["passed"], (profile_name, "Native report did not pass"))
    wanted = {p["label"]: p["state"] for p in native["phases"]}
    source = Path(native["input"]).resolve()
    _require(sha256_file(source) == native["input_sha256"], 'sha256_file(source) == native["input_sha256"]')
    expected_scripts = script_hashes(source)
    cfg = edition.profiles[profile_name]

    folder = out_root / profile_name
    folder.mkdir(parents=True, exist_ok=True)
    run_tag = f"{edition.run_tag_prefix}-{profile_name}-{time.time_ns()}"
    base = control_mod.remote_path("runs/" + run_tag)
    remote = base + ".pdf"
    opened = False
    report: dict[str, Any] = {"passed": False}
    if edition.include_fixture_field:
        report["fixture"] = edition.edition
    report.update(
        {
            "profile": profile_name,
            "batch": cfg["batch"],
            "native": str(native_profile_report_path.resolve()),
            "readiness": str(readiness_path.resolve()),
            "reference": reference,
            "input": str(source),
            "input_sha256": native["input_sha256"],
            "phases": [],
            "console_checks": [],
            "inputs": [],
            "mixed_native": None,
            "paired_display": None,
        }
    )

    def persist():
        (folder / "progress.json").write_text(json.dumps(report, indent=2) + "\n")

    pending_ident = None

    def submit_with_dialogs(op, timeout=240, **params):
        nonlocal pending_ident
        control_mod.ensure_document(remote)
        ident = control_mod.script_submit(op, path=remote, **params)
        pending_ident = ident
        deadline = time.monotonic() + timeout
        dismissed = []
        while True:
            found = dismiss_modal_dialogs(control_mod)
            dismissed.extend(found)
            try:
                res = control_mod.script_result(ident, timeout=10)
                pending_ident = None
                return {"result": res, "dismissed_dialogs": dismissed}
            except RuntimeError as err:
                if time.monotonic() >= deadline:
                    raise
                found = dismiss_modal_dialogs(control_mod)
                dismissed.extend(found)
                if "timed out" not in str(err).lower() and not found:
                    raise

    def check_console(request=True):
        check_reader_console(
            control_mod,
            console_mod,
            remote,
            edition.console_sentinel,
            report["console_checks"],
            request=request,
            context=profile_name,
        )

    def capture(label):
        nonlocal remote
        timer = diagnostics.reader_request(control_mod, remote)
        summary = control_mod.script("field_summary", path=remote, fields=["PC Name"])["fields"]["PC Name"]
        control_mod.script("set", path=remote, values={"User Script": ""})
        output = base + "-" + label + ".pdf"
        control_mod.script("save", path=remote, output=output)
        remote = output
        pdf = control_mod.fetch(remote, folder / f"{label}.pdf")
        observed = style.saved_capture(pdf, summary, source)
        _require(
            encoded_state(observed) == encoded_state(wanted[label]),
            (profile_name, label, edition.state_mismatch_label),
        )
        _require(script_hashes(pdf) == expected_scripts, 'script_hashes(pdf) == expected_scripts')
        canonical = fields_mod.compare(pdf, dict(observed["fields"], **observed["resources"]))
        point = {
            "label": label,
            "pdf": str(pdf),
            "pdf_sha256": sha256_file(pdf),
            "state": observed,
            "timer": timer,
            "canonical": canonical,
        }
        report["phases"].append(point)
        persist()
        return point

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
                wait_observer_installed(control_mod, remote, context=profile_name)

                last_state = None
                for phase_label, ops in cfg["phases"]:
                    execute_reader_ops(
                        ops,
                        last_state,
                        profile_name=profile_name,
                        remote=remote,
                        control_mod=control_mod,
                        submit_with_dialogs=submit_with_dialogs,
                        inputs_log=report["inputs"],
                    )
                    pt = capture(phase_label)
                    last_state = pt["state"]
                check_console()

                # Cold close & reopen in Reader
                cold_label = cfg["phases"][-1][0] + "-cold"
                report["cold_close"] = closing_mod.close_saved(control_mod, remote)
                opened = False
                remote, report["cold_reopen"] = closing_mod.reopen_snapshot(control_mod, remote)
                opened = True
                control_mod.ensure_document(remote)
                wait_observer_installed(control_mod, remote, context=profile_name)
                pt_cold = capture(cold_label)

                # Follow-up changed edit in Reader
                follow_label, follow_ops = cfg["mixed_followup"]
                execute_reader_ops(
                    follow_ops,
                    pt_cold["state"],
                    profile_name=profile_name,
                    remote=remote,
                    control_mod=control_mod,
                    submit_with_dialogs=submit_with_dialogs,
                    inputs_log=report["inputs"],
                )
                pt_follow = capture(follow_label)
                check_console()

                control_mod.script(
                    "set",
                    path=remote,
                    values={
                        "User Script": "",
                        "PC Name": edition.final_pc_name_template.format(profile_name=profile_name),
                    },
                )
                final_remote = base + "-final.pdf"
                control_mod.script("save", path=remote, output=final_remote)
                remote = final_remote
                report["final_close"] = closing_mod.close_saved(control_mod, remote)
                opened = False
                reader_final_pdf = control_mod.fetch(remote, folder / "reader-final.pdf")
                report["reader_final_pdf"] = str(reader_final_pdf)
            finally:
                if opened:
                    try:
                        if pending_ident:
                            for _ in range(6):
                                dismiss_modal_dialogs(control_mod)
                                try:
                                    report["cleanup_collected"] = control_mod.script_result(pending_ident, timeout=5)
                                    pending_ident = None
                                    break
                                except RuntimeError:
                                    time.sleep(0.5)
                        rows = control_mod.command("inspect")
                        if any(r["name"] == "JavaScript Debugger" for r in rows):
                            try:
                                check_console(request=False)
                            except Exception as cerr:
                                report["cleanup_console_error"] = str(cerr)
                        if any(r["class"] == "#32768" for r in control_mod.command("inspect")):
                            control_mod.command("keys", keys="{ESC}")
                        retained = base + "-failed-retained.pdf"
                        control_mod.script("save", path=remote, output=retained)
                        report["cleanup_close"] = closing_mod.close_saved(control_mod, retained)
                        opened = False
                        control_mod.fetch(retained, folder / "failed-retained.pdf")
                    except Exception as cerr:
                        report["cleanup_error"] = str(cerr)

        # Further Native Mixed-Engine Reopen & Changed Save on Reader's final PDF (required)
        _require(binary is not None, "Mixed-engine native binary is required for Reader class parity")
        mixed_pdf = folder / "further-native-changed.pdf"
        expected_note = edition.mixed_note_template.format(profile_name=profile_name)
        mixed_steps = [
            {"op": "advance", "ms": 5100},
            {"op": "assert", "values": {"User Script": "// MPMB workflow observer installed"}},
            {"op": "edit", "field": "Extra.Notes", "value": expected_note},
            {"op": "advance", "ms": 500},
            {"op": "eval", "code": diagnostics.native_request()},
            {"op": "eval", "code": profile_mod.SUMMARY},
            {"op": "eval", "code": "Value('User Script','');true"},
            {"op": "save", "path": str(mixed_pdf)},
        ]
        mdata, mixed_probe = execute_native_class_probe(
            binary,
            reader_final_pdf,
            folder,
            "further-native",
            mixed_steps,
            [{"result": "ok"}] * 20,
            [1] * 20,
            edition.console_sentinel,
            profile_name,
            timeout=300,
            track_dialog_trace=False,
        )
        _require(script_hashes(mixed_pdf) == expected_scripts, 'script_hashes(mixed_pdf) == expected_scripts')
        mixed_summary = mdata["stages"][5]["result"]
        mixed_state = style.saved_capture(mixed_pdf, mixed_summary, source)
        _require(mixed_state["notesAndActions"]["Extra.Notes"] == expected_note, (profile_name, "mixed note mismatch"))
        _require(mixed_state["identity"] == pt_follow["state"]["identity"], (profile_name, "mixed identity mismatch"))
        _require(mixed_state["fields"] == pt_follow["state"]["fields"], (profile_name, "mixed fields mismatch"))
        _require(mixed_state["resources"] == pt_follow["state"]["resources"], (profile_name, "mixed resources mismatch"))
        _require(mixed_state["templates"] == pt_follow["state"]["templates"], (profile_name, "mixed templates mismatch"))
        _require(mixed_state["pages"] == pt_follow["state"]["pages"], (profile_name, "mixed pages mismatch"))
        mixed_expected = {
            "Extra.Notes": expected_note,
            "Character Level": pt_follow["state"]["fields"]["Character Level"],
            "Proficiency Bonus": pt_follow["state"]["fields"]["Proficiency Bonus"],
            "Class and Levels": pt_follow["state"]["fields"]["Class and Levels"],
        }
        mixed_inspect = inspect(mixed_pdf, mixed_expected)
        _require(mixed_inspect["actual"] == mixed_expected, (profile_name, "mixed canonical inspect mismatch"))
        note_widgets = [w for w in mixed_inspect["widgets"] if w["name"] == "Extra.Notes" and w["visible"]]
        _require(
            note_widgets and all((w.get("appearance_text") or "").strip() for w in note_widgets),
            (profile_name, "mixed Extra.Notes missing visible AP"),
        )
        report["mixed_native"] = {
            "passed": True,
            "probe": str(mixed_probe),
            "pdf": str(mixed_pdf),
            "pdf_sha256": sha256_file(mixed_pdf),
            "verified_fields": mixed_expected,
            "pages": mixed_state["pages"],
        }

        finalize_profile_qualification(
            report,
            folder,
            native_profile_report_path,
            source,
            skip_paired_display=skip_paired_display,
            timeout=3600,
        )
        status = "PASS" if report["passed"] else "CAPTURE-ONLY (paired display deferred)"
        print(f"{edition.pass_prefix} {profile_name} ({len(report['phases'])} phases): {status}", flush=True)
        return report

    except Exception as exc:
        report["passed"] = False
        report["error"] = str(exc)
        raise
    finally:
        (folder / "report.json").write_text(json.dumps(report, indent=2) + "\n")


def build_reader_class_parser(edition: ReaderClassEdition):
    parser = argparse.ArgumentParser(description=edition.description)
    parser.add_argument("--native-dir", type=Path, required=True)
    parser.add_argument("--readiness", type=Path, required=True)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/mpmb-reader")
    parser.add_argument("--batch", choices=list(edition.batch_choices), default="all")
    parser.add_argument("--profile", action="append", choices=sorted(edition.profiles))
    skip_kwargs = {"action": "store_true"}
    if edition.skip_paired_display_help is not None:
        skip_kwargs["help"] = edition.skip_paired_display_help
    parser.add_argument("--skip-paired-display", **skip_kwargs)
    return parser


def run_reader_class_cli(edition: ReaderClassEdition, argv=None, control_mod=None):
    if control_mod is None:
        import control as control_mod

    args = build_reader_class_parser(edition).parse_args(argv)
    reference, expected_harness_sha = edition.require_reference(args.readiness, control_mod.harness_fingerprint())
    native_summary = json.loads((args.native_dir / edition.native_summary_filename).read_text())
    _require(native_summary["passed"], edition.native_summary_error)

    selected = args.profile or [
        name
        for name in native_summary["selected"]
        if args.batch == "all" or edition.profiles[name]["batch"] == args.batch
    ]
    folder = ROOT / "output/testing" / f"{edition.output_prefix}-{args.batch}-{time.time_ns()}"
    folder.mkdir(parents=True)
    print(folder, flush=True)

    binary = None
    if args.binary:
        binary = folder / "mpmb-reader"
        shutil.copy2(args.binary.resolve(), binary)

    style = load_native_module("class_style", "default-style-persistence.py")
    console_mod = load_native_module("class_console", "reader-console.py")
    fields_mod = load_native_module("class_fields", "field-state-comparison.py")
    profile_mod = load_native_module("class_profile", "fighter-styles.py")

    summary: dict[str, Any] = {"passed": False}
    if edition.include_fixture_field:
        summary["fixture"] = edition.edition
    summary.update(
        {
            "batch": args.batch,
            "selected": selected,
            "readiness": str(args.readiness.resolve()),
            "reference": reference,
            "native_dir": str(args.native_dir.resolve()),
            "profiles": {},
        }
    )
    try:
        for name in selected:
            native_report = args.native_dir / name / "report.json"
            res = run_reader_class_profile(
                edition,
                name,
                native_report,
                args.readiness,
                reference,
                binary,
                folder,
                style,
                console_mod,
                fields_mod,
                profile_mod,
                skip_paired_display=args.skip_paired_display,
                control_mod=control_mod,
            )
            summary["profiles"][name] = {
                "passed": res["passed"],
                "state_capture_passed": res.get("state_capture_passed", False),
                "paired_display_status": res.get("paired_display_status"),
                "report": str(folder / name / "report.json"),
                "capture_report": res.get("capture_report"),
                "paired_display": res["paired_display"],
                "mixed_native": res["mixed_native"],
            }
        if control_mod.harness_fingerprint() != expected_harness_sha:
            raise AssertionError("Harness fingerprint changed during suite")
        summary["state_capture_passed"] = all(
            p.get("state_capture_passed") is True for p in summary["profiles"].values()
        )
        summary["passed"] = all(p.get("passed") is True for p in summary["profiles"].values())
    except Exception as exc:
        summary["error"] = str(exc)
        raise
    finally:
        (folder / edition.summary_filename).write_text(json.dumps(summary, indent=2) + "\n")
        print(folder / edition.summary_filename, flush=True)
