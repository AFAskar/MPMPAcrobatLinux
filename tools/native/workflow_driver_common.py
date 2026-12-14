"""Shared helpers for 2014/2024 native and Adobe Acrobat Reader workflow drivers."""
import hashlib
import importlib.util
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

MPMB_MODAL_DIALOGS = {
    "ASK USER DIALOG",
    "CHANGES ALERT DIALOG",
    "SOURCE SELECTION DIALOG",
    "SPELL SELECTION DIALOG",
    "SPELL LIST GENERATION DIALOG",
    "CLASS SELECTION DIALOG",
}

def _require(condition, message=None):
    if not condition:
        raise AssertionError(message)


def load_native_module(name, filename):
    spec = importlib.util.spec_from_file_location(name, ROOT / "tools/native" / filename)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def sha256_file(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def load_fixture(marker):
    fixtures = json.loads((ROOT / "docs/fixtures.json").read_text())
    item = next(x for x in fixtures if marker in x["file"])
    pdf = ROOT / "Testing" / item["file"]
    _require(
        sha256_file(pdf) == item["sha256"],
        f"Fixture SHA256 mismatch for {item['file']}",
    )
    return pdf, item["sha256"]


def prepare_workflow_observer(orig_pdf, observer_path):
    prep = subprocess.run(
        [
            sys.executable,
            str(ROOT / "tools/native/prepare-workflow-observer.py"),
            "--input",
            str(orig_pdf),
            "--observer",
            str(observer_path),
        ],
        cwd=ROOT,
        check=True,
        capture_output=True,
        text=True,
    )
    manifest_path = Path(prep.stdout.strip().splitlines()[-1]).resolve()
    manifest = json.loads(manifest_path.read_text())
    source = Path(manifest["input"]).resolve()
    return source, manifest_path, manifest


# Profiles use JSON-like literals with JS single quotes, escapes and bare object keys.
# Tokenize strings whole so words such as "true" in a spell name stay untouched.
_JS_TOKEN = re.compile(
    r"""'(?:[^'\\\r\n]|\\.)*'|"(?:[^"\\\r\n]|\\.)*"|\b0[xX][0-9a-fA-F]+\b|[a-zA-Z_$][\w$]*(?=\s*:)"""
)
_JS_ESCAPE = re.compile(r'\\(?:u\{[0-9a-fA-F]+\}|x[0-9a-fA-F]{2}|0(?!\d)|.)|"')


def _json_escape(match):
    token = match.group()
    if token == '"':
        return r'\"'
    if token == r"\'":
        return "'"
    if token == r"\0" and match.string[match.end():match.end()+1].isdigit():
        raise ValueError("Octal escape in Reader command")
    if token in (r"\0", r"\v"):
        return r"\u0000" if token == r"\0" else r"\u000b"
    if token.startswith(r"\x") and len(token) == 4:
        return r"\u00" + token[2:]
    if token.startswith(r"\u{"):
        return json.dumps(chr(int(token[3:-1], 16)))[1:-1]
    return token


def parse_cmd_call(cmd_str):
    match = re.fullmatch(r"\s*([A-Za-z_]\w*)\s*\((.*)\)\s*", cmd_str) if isinstance(cmd_str, str) else None
    if not match:
        raise ValueError("Expected a single Reader command")
    def as_json(part):
        token = part[0]
        if token[0] in ("'", '"'):
            return '"' + _JS_ESCAPE.sub(_json_escape, token[1:-1]).replace("\t", r"\t") + '"'
        if token.startswith(("0x", "0X")):
            return str(int(token, 16))
        return json.dumps(token)

    def reject_constant(value):
        raise ValueError(f"Unsupported Reader argument {value}")

    args = json.loads("[" + _JS_TOKEN.sub(as_json, match[2]) + "]", parse_constant=reject_constant)
    json.dumps(args, ensure_ascii=False, allow_nan=False).encode("utf-8")  # Reject unpaired surrogates.
    return match[1], args


def parse_spend_eval(code):
    m_prefix = re.search(r'indexOf\(("(?:[^"\\]|\\.)*")\)===0', code)
    m_amt = re.search(r'value=("(?:[^"\\]|\\.)*")', code)
    _require(m_prefix and m_amt, f"Cannot parse spend helper for Reader: {code}")
    return json.loads(m_prefix.group(1)), json.loads(m_amt.group(1))


def scp_to_windows(control_mod, local_path, remote_win_path):
    filename = remote_win_path.replace("\\", "/").split("/")[-1]
    remote_dir = "MPMB-Testing/runs/" + filename
    subprocess.run(
        control_mod.SCP + [str(local_path), f"{control_mod.SCP_TARGET}:{remote_dir}"],
        check=True,
        capture_output=True,
    )


def wait_observer_installed(control_mod, remote, context=None, timeout=60):
    deadline = time.monotonic() + timeout
    while True:
        marker = control_mod.script("read", path=remote, fields=["User Script"])["fields"]["User Script"]
        if marker == "// MPMB workflow observer installed":
            return
        details = ("Observer installation timeout", context, marker) if context is not None else ("Observer installation timeout", marker)
        _require(time.monotonic() < deadline, details)
        time.sleep(0.25)


def check_reader_console(
    control_mod,
    console_mod,
    remote,
    expected_sentinel,
    console_checks,
    request=True,
    context=None,
    timeout=30,
):
    if request:
        control_mod.script("set", path=remote, values={"User Script": "// MPMB workflow console request"})
    deadline = time.monotonic() + timeout
    while True:
        rows = control_mod.command("inspect")
        roots = [r for r in rows if r["class"] == "#32770" and r["name"] == "JavaScript Debugger"]
        if roots:
            break
        msg = (context, "Console debugger did not appear") if context is not None else "Console debugger did not appear"
        _require(time.monotonic() < deadline, msg)
        time.sleep(0.2)
    _require(len(roots) == 1, "len(roots) == 1")
    owner = roots[0]["handle"]
    edits = [r for r in rows if r["owner"] == owner and r["class"] == "RICHEDIT50W"]
    _require(len(edits) == 1, "len(edits) == 1")
    observed = console_mod.read_console_text(owner, edits[0]["handle"])
    console_checks.append(observed)
    observed["close"] = console_mod.close_console(observed)
    actual = observed["live"]["text"].rstrip("\r\n")
    mismatch = (context, observed["live"]["text"]) if context is not None else observed["live"]["text"]
    _require(actual == expected_sentinel, mismatch)


def dismiss_modal_dialogs(control_mod):
    dismissed = []
    rows = control_mod.command("inspect")
    dialogs = [
        r
        for r in rows
        if r["class"] == "#32770" and r["name"] in MPMB_MODAL_DIALOGS
    ]
    for dlg in dialogs:
        btns = [
            b
            for b in rows
            if b.get("owner") == dlg["handle"]
            and b["class"] == "Button"
            and b["name"] in ("OK", "Apply", "Continue", "Yes")
        ]
        if btns:
            control_mod.command("invoke", name=btns[0]["name"], owner=dlg["handle"])
            dismissed.append({"dialog": dlg["name"], "button": btns[0]["name"]})
            time.sleep(0.25)
    return dismissed


def execute_probe_process(
    binary,
    pdf_path,
    scenario,
    folder,
    label,
    timeout=300,
    evidence_suffix="-probe.json",
    extra_env=None,
):
    spec = folder / f"{label}-scenario.json"
    evidence = folder / f"{label}{evidence_suffix}"
    log = folder / f"{label}.log"
    spec.write_text(json.dumps(scenario, indent=2))
    env = dict(os.environ, **extra_env) if extra_env else None
    started = time.monotonic()
    with log.open("w") as out:
        proc = subprocess.run(
            [str(binary), str(pdf_path), "--probe", str(spec), str(evidence)],
            cwd=ROOT,
            stdout=out,
            stderr=out,
            timeout=timeout,
            env=env,
        )
    elapsed = round(time.monotonic() - started, 3)
    data = (
        json.loads(evidence.read_text())
        if evidence.exists()
        else {"passed": False, "error": f"No probe report; inspect {log}"}
    )
    return proc, data, evidence, log, elapsed
