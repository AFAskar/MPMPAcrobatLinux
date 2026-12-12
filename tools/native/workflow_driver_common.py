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

_IDENT_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
_OBJ_KEY_IDENT_RE = re.compile(r"[A-Za-z_$][A-Za-z0-9_$]*")
_NUMBER_RE = re.compile(r"-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?")
_IDENT_CONT_RE = re.compile(r"[A-Za-z0-9_$]")
_HEX_RE = re.compile(r"[0-9A-Fa-f]+")

_SIMPLE_ESCAPES = {
    "'": "'",
    '"': '"',
    "\\": "\\",
    "/": "/",
    "b": "\b",
    "f": "\f",
    "n": "\n",
    "r": "\r",
    "t": "\t",
    "v": "\v",
}

_MAX_PARSE_DEPTH = 64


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


class _JsArgParser:
    def __init__(self, text):
        self.text = text
        self.n = len(text)
        self.pos = 0

    def _error(self, detail):
        raise ValueError(f"Unsupported or malformed JS command ({detail}): {self.text!r}")

    def _skip_ws(self):
        while self.pos < self.n and self.text[self.pos].isspace():
            self.pos += 1

    def parse_call(self):
        self._skip_ws()
        m = _IDENT_RE.match(self.text, self.pos)
        if not m:
            self._error("expected function identifier")
        fn = m.group(0)
        self.pos = m.end()
        self._skip_ws()
        if self.pos >= self.n or self.text[self.pos] != "(":
            self._error("expected '('")
        self.pos += 1
        self._skip_ws()
        args = []
        if self.pos < self.n and self.text[self.pos] == ")":
            self.pos += 1
        else:
            while True:
                args.append(self._parse_value(0))
                self._skip_ws()
                if self.pos >= self.n:
                    self._error("unterminated argument list")
                ch = self.text[self.pos]
                if ch == ",":
                    self.pos += 1
                    self._skip_ws()
                    if self.pos >= self.n or self.text[self.pos] == ")":
                        self._error("trailing comma in argument list")
                    continue
                if ch == ")":
                    self.pos += 1
                    break
                self._error(f"expected ',' or ')' at index {self.pos}")
        self._skip_ws()
        if self.pos != self.n:
            self._error(f"unexpected trailing characters at index {self.pos}")
        return fn, args

    def _parse_value(self, depth):
        if depth > _MAX_PARSE_DEPTH:
            self._error("maximum nesting depth exceeded")
        self._skip_ws()
        if self.pos >= self.n:
            self._error("unexpected end of input")
        ch = self.text[self.pos]
        if ch in ("'", '"'):
            return self._parse_string()
        if ch == "[":
            return self._parse_array(depth + 1)
        if ch == "{":
            return self._parse_object(depth + 1)
        if ch == "-" or ch.isdigit():
            return self._parse_number()
        for kw, val in (("true", True), ("false", False), ("null", None)):
            if self.text.startswith(kw, self.pos):
                end = self.pos + len(kw)
                if end == self.n or not _IDENT_CONT_RE.match(self.text[end]):
                    self.pos = end
                    return val
        self._error(f"unexpected token at index {self.pos}")

    def _read_hex4(self):
        chunk = self.text[self.pos : self.pos + 4]
        if len(chunk) != 4 or not _HEX_RE.fullmatch(chunk):
            self._error(f"invalid \\u escape at index {self.pos}")
        self.pos += 4
        return int(chunk, 16)

    def _parse_string(self):
        quote = self.text[self.pos]
        self.pos += 1
        out = []
        while self.pos < self.n:
            ch = self.text[self.pos]
            if ch == quote:
                self.pos += 1
                return "".join(out)
            if ch in ("\n", "\r"):
                self._error("unescaped newline in string literal")
            if ch != "\\":
                out.append(ch)
                self.pos += 1
                continue
            self.pos += 1
            if self.pos >= self.n:
                self._error("unterminated escape sequence")
            esc = self.text[self.pos]
            if esc in _SIMPLE_ESCAPES:
                out.append(_SIMPLE_ESCAPES[esc])
                self.pos += 1
            elif esc == "0":
                self.pos += 1
                if self.pos < self.n and self.text[self.pos].isdigit():
                    self._error("octal escapes are not supported")
                out.append("\x00")
            elif esc == "x":
                self.pos += 1
                chunk = self.text[self.pos : self.pos + 2]
                if len(chunk) != 2 or not _HEX_RE.fullmatch(chunk):
                    self._error(f"invalid \\x escape at index {self.pos}")
                self.pos += 2
                out.append(chr(int(chunk, 16)))
            elif esc == "u":
                self.pos += 1
                if self.pos < self.n and self.text[self.pos] == "{":
                    close = self.text.find("}", self.pos + 1)
                    if close == -1:
                        self._error("unterminated \\u{...} escape")
                    hex_digits = self.text[self.pos + 1 : close]
                    if not hex_digits or not _HEX_RE.fullmatch(hex_digits):
                        self._error("invalid \\u{...} escape")
                    cp = int(hex_digits, 16)
                    if cp > 0x10FFFF or 0xD800 <= cp <= 0xDFFF:
                        self._error("invalid Unicode code point in \\u{...} escape")
                    self.pos = close + 1
                    out.append(chr(cp))
                else:
                    code_unit = self._read_hex4()
                    if 0xD800 <= code_unit <= 0xDBFF:
                        if self.text[self.pos : self.pos + 2] != "\\u":
                            self._error("unpaired high surrogate in \\u escape")
                        self.pos += 2
                        low = self._read_hex4()
                        if not (0xDC00 <= low <= 0xDFFF):
                            self._error("invalid low surrogate in \\u escape")
                        cp = 0x10000 + ((code_unit - 0xD800) << 10) + (low - 0xDC00)
                        out.append(chr(cp))
                    elif 0xDC00 <= code_unit <= 0xDFFF:
                        self._error("unpaired low surrogate in \\u escape")
                    else:
                        out.append(chr(code_unit))
            else:
                self._error(f"unsupported escape '\\{esc}'")
        self._error("unterminated string literal")

    def _parse_number(self):
        m = _NUMBER_RE.match(self.text, self.pos)
        if not m:
            self._error(f"malformed number at index {self.pos}")
        end = m.end()
        if end < self.n and (self.text[end] == "." or _IDENT_CONT_RE.match(self.text[end])):
            self._error(f"malformed number suffix at index {end}")
        raw = m.group(0)
        self.pos = end
        if "." in raw or "e" in raw or "E" in raw:
            return float(raw)
        return int(raw)

    def _parse_array(self, depth):
        self.pos += 1
        self._skip_ws()
        items = []
        if self.pos < self.n and self.text[self.pos] == "]":
            self.pos += 1
            return items
        while True:
            items.append(self._parse_value(depth))
            self._skip_ws()
            if self.pos >= self.n:
                self._error("unterminated array literal")
            ch = self.text[self.pos]
            if ch == ",":
                self.pos += 1
                self._skip_ws()
                if self.pos >= self.n or self.text[self.pos] == "]":
                    self._error("trailing comma in array literal")
                continue
            if ch == "]":
                self.pos += 1
                return items
            self._error(f"expected ',' or ']' at index {self.pos}")

    def _parse_object(self, depth):
        self.pos += 1
        self._skip_ws()
        obj = {}
        if self.pos < self.n and self.text[self.pos] == "}":
            self.pos += 1
            return obj
        while True:
            self._skip_ws()
            if self.pos >= self.n:
                self._error("unterminated object literal")
            ch = self.text[self.pos]
            if ch in ("'", '"'):
                key = self._parse_string()
            else:
                m = _OBJ_KEY_IDENT_RE.match(self.text, self.pos)
                if not m:
                    self._error(f"expected object key at index {self.pos}")
                key = m.group(0)
                self.pos = m.end()
            self._skip_ws()
            if self.pos >= self.n or self.text[self.pos] != ":":
                self._error(f"expected ':' after object key at index {self.pos}")
            self.pos += 1
            obj[key] = self._parse_value(depth)
            self._skip_ws()
            if self.pos >= self.n:
                self._error("unterminated object literal")
            ch = self.text[self.pos]
            if ch == ",":
                self.pos += 1
                self._skip_ws()
                if self.pos >= self.n or self.text[self.pos] == "}":
                    self._error("trailing comma in object literal")
                continue
            if ch == "}":
                self.pos += 1
                return obj
            self._error(f"expected ',' or '}}' at index {self.pos}")


def parse_cmd_call(cmd_str):
    if not isinstance(cmd_str, str):
        raise ValueError(f"Unsupported command type for Reader adapter: {type(cmd_str).__name__}")
    return _JsArgParser(cmd_str).parse_call()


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
