"""Offline regression tests for consolidated 2014/2024 native & Reader workflow drivers."""
import contextlib
import importlib.util
import io
import json
import os
import shlex
import stat
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
for _p in (str(ROOT / "tools/acrobat"), str(ROOT / "tools/native")):
    if _p not in sys.path:
        sys.path.insert(0, _p)

import class_workflow_runner as class_runner
import profiles_2014
import profiles_2024
import readiness
import toolbar_workflow_runner as toolbar_runner
import workflow_driver_common as common


def _load_script(name, filename):
    spec = importlib.util.spec_from_file_location(name, ROOT / "tools/native" / filename)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _make_fake_probe_binary(directory: Path, response: dict, exit_code: int = 0) -> Path:
    script = directory / "fake-mpmb-reader"
    payload = json.dumps(response)
    script.write_text(
        "#!/bin/sh\n"
        f"exec {shlex.quote(sys.executable)} - \"$@\" <<'PYTHON'\n"
        "import json, sys\n"
        "probe_out = sys.argv[sys.argv.index('--probe') + 2]\n"
        f"open(probe_out, 'w').write({payload!r})\n"
        f"sys.exit({exit_code})\nPYTHON\n"
    )
    script.chmod(script.stat().st_mode | stat.S_IXUSR)
    return script


def _make_readiness_report(scope, fingerprint="a" * 64):
    cases = readiness.case_plan(scope)
    report = {
        "passed": True,
        "status": "complete",
        "harness_sha256": fingerprint,
        "planned_cases": len(cases),
        "cases": [{"name": name, "passed": True} for name in cases],
    }
    report["fixture_scope"] = list(scope)
    report["expected_cases"] = cases
    return report


class ParseCmdCallTests(unittest.TestCase):
    def test_quoted_true_false_null_are_not_mutated(self):
        cases = [
            ("Run(0x10, -0Xff, '0x10')", ("Run", [16, -255, "0x10"])),
            ("Run('tab\there')", ("Run", ["tab\there"])),
            (
                "ApplyClasses('true strike', false)",
                ("ApplyClasses", ["true strike", False]),
            ),
            (
                'ApplyClasses("false alarm", \'null value\', true, false, null)',
                ("ApplyClasses", ["false alarm", "null value", True, False, None]),
            ),
            (
                "ClassFeatureOptions(['true', 'false', 'null', true, false, null])",
                ("ClassFeatureOptions", [["true", "false", "null", True, False, None]]),
            ),
            (
                'Configure({"true": "false", nullVal: "null", flag: true, empty: null})',
                ("Configure", [{"true": "false", "nullVal": "null", "flag": True, "empty": None}]),
            ),
            (
                "DoTemplate('ALlog', 'true', null, true)",
                ("DoTemplate", ["ALlog", "true", None, True]),
            ),
        ]
        for cmd, expected in cases:
            with self.subTest(cmd=cmd):
                self.assertEqual(common.parse_cmd_call(cmd), expected)

    def test_escapes_unicode_numbers_and_empty_args(self):
        self.assertEqual(common.parse_cmd_call("PrintTheSheet()"), ("PrintTheSheet", []))
        self.assertEqual(common.parse_cmd_call("  PrintTheSheet (   )  "), ("PrintTheSheet", []))
        self.assertEqual(
            common.parse_cmd_call(r"""ClassFeatureOptions(['warlock', "devil's sight", 'it\'s true', "say \"false\"", 'back\\slash', 'a\/b'])"""),
            (
                "ClassFeatureOptions",
                [["warlock", "devil's sight", "it's true", 'say "false"', "back\\slash", "a/b"]],
            ),
        )
        # Escaped backslash immediately before closing quote must not swallow the next argument.
        self.assertEqual(
            common.parse_cmd_call(r"Run('trailing\\', false, null)"),
            ("Run", ["trailing\\", False, None]),
        )
        self.assertEqual(
            common.parse_cmd_call(r"Escapes('\n\r\t\b\f\v\0', '\x27\x41', '\u00a0\u2028\ud83d\udd25', '\u{1F600}')"),
            ("Escapes", ["\n\r\t\b\f\v\x00", "'A", "\u00a0\u2028🔥", "😀"]),
        )
        self.assertEqual(
            common.parse_cmd_call("Nums(0, -1, 42, 3.14, -0.5, 1e3, 2.5E-2)"),
            ("Nums", [0, -1, 42, 3.14, -0.5, 1000.0, 0.025]),
        )

    def test_malformed_commands_and_args_are_rejected(self):
        bad_inputs = [
            None,
            123,
            "",
            "   ",
            "ApplyClasses",
            "123()",
            "obj.method('a')",
            "ApplyClasses('x'",
            "ApplyClasses('x'))",
            "ApplyClasses('x'); ResetAll(true)",
            "ApplyClasses(,)",
            "ApplyClasses('x',)",
            "ApplyClasses(,'x')",
            "ApplyClasses('x',,'y')",
            "ApplyClasses(True)",
            "ApplyClasses(False)",
            "ApplyClasses(None)",
            "ApplyClasses(undefined)",
            "ApplyClasses(variableName)",
            "ApplyClasses(trueish)",
            "ApplyClasses(1 + 2)",
            "ApplyClasses(inner())",
            "ApplyClasses('unterminated)",
            'ApplyClasses("unterminated\\")',
            "ApplyClasses('raw\nnewline')",
            r"ApplyClasses('bad\escape')",
            r"ApplyClasses('\01')",
            r"ApplyClasses('\x1')",
            r"ApplyClasses('\xZZ')",
            r"ApplyClasses('\u123')",
            r"ApplyClasses('\uZZZZ')",
            r"ApplyClasses('\ud83d')",
            r"ApplyClasses('\ud83d\u0041')",
            r"ApplyClasses('\udc00')",
            r"ApplyClasses('\u{110000}')",
            r"ApplyClasses('\u{d800}')",
            r"ApplyClasses('\u{}')",
            "ApplyClasses([1, 2,])",
            "ApplyClasses([1, 2)",
            "ApplyClasses({a: 1,})",
            "ApplyClasses({a: 1)",
            "ApplyClasses({: 1})",
            "ApplyClasses(01)",
            "ApplyClasses(-01)",
            "ApplyClasses(1.2.3)",
            "ApplyClasses(1e)",
            "ApplyClasses(1e999)",
            "ApplyClasses(12abc)",
        ]
        for bad in bad_inputs:
            with self.subTest(bad=bad):
                with self.assertRaises(ValueError):
                    common.parse_cmd_call(bad)

    def test_all_2014_and_2024_profile_commands_and_spend_evals_parse_cleanly(self):
        for edition_name, profiles in (("2014", profiles_2014.PROFILES), ("2024", profiles_2024.PROFILES)):
            cmd_count = 0
            eval_count = 0
            for profile_name, cfg in profiles.items():
                all_phases = list(cfg["phases"]) + [cfg["mixed_followup"]]
                for phase_label, ops in all_phases:
                    for op in ops:
                        kind = op[0]
                        if kind == "cmd":
                            fn, args = common.parse_cmd_call(op[1])
                            self.assertTrue(fn, (edition_name, profile_name, phase_label))
                            # Must round-trip as JSON for the Reader bridge payload.
                            self.assertEqual(json.loads(json.dumps(args)), args)
                            cmd_count += 1
                        elif kind == "eval":
                            prefix, amt = common.parse_spend_eval(op[1])
                            self.assertTrue(prefix)
                            self.assertTrue(amt)
                            eval_count += 1
            self.assertGreater(cmd_count, 10, edition_name)
            self.assertGreater(eval_count, 5, edition_name)

    def test_parse_spend_eval_handles_escapes_and_rejects_malformed(self):
        code = profiles_2014.spend_resource_js('Quoted "Power"', 3)
        self.assertEqual(common.parse_spend_eval(code), ('Quoted "Power"', "3"))
        with self.assertRaises(AssertionError):
            common.parse_spend_eval("not a spend helper")


class EditionDriverParityTests(unittest.TestCase):
    def setUp(self):
        self.reader_2014_classes = _load_script("r14_cls", "reader-2014-classes.py")
        self.reader_2024_classes = _load_script("r24_cls", "reader-2024-classes.py")
        self.reader_2014_toolbar = _load_script("r14_tb", "reader-2014-toolbar-parity.py")
        self.reader_2024_toolbar = _load_script("r24_tb", "reader-2024-toolbar-parity.py")
        self.verify_2014_classes = _load_script("v14_cls", "verify-2014-classes.py")
        self.verify_2024_classes = _load_script("v24_cls", "verify-2024-classes.py")
        self.verify_2014_toolbar = _load_script("v14_tb", "verify-2014-toolbar-workflows.py")
        self.verify_2024_toolbar = _load_script("v24_tb", "verify-2024-toolbar-workflows.py")

    def test_both_edition_reader_scripts_share_fixed_parse_cmd_call(self):
        self.assertIs(self.reader_2014_classes.parse_cmd_call, common.parse_cmd_call)
        self.assertIs(self.reader_2024_classes.parse_cmd_call, common.parse_cmd_call)
        for mod in (self.reader_2014_classes, self.reader_2024_classes):
            self.assertEqual(
                mod.parse_cmd_call("ApplyClasses('true strike', false)"),
                ("ApplyClasses", ["true strike", False]),
            )

    def test_edition_cli_and_config_invariants_preserved(self):
        # Verify-classes CLI differences: 2014 optional input/instrumentation + batch C; 2024 required + A/B.
        args_v14 = self.verify_2014_classes.build_parser().parse_args(["--batch", "C"])
        self.assertIsNone(args_v14.input)
        self.assertEqual(args_v14.batch, "C")
        self.assertTrue(self.verify_2014_classes.EDITION.clear_user_script_before_save)
        self.assertTrue(self.verify_2014_classes.EDITION.include_fixture_field)
        self.assertEqual(self.verify_2014_classes.EDITION.observer_filename, "class-2014-observer.js")
        self.assertEqual(self.verify_2014_classes.EDITION.summary_filename, "classes-2014.json")

        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            self.verify_2024_classes.build_parser().parse_args([])
        args_v24 = self.verify_2024_classes.build_parser().parse_args(
            ["--input", "in.pdf", "--instrumentation", "in.json", "--batch", "B"]
        )
        self.assertEqual(args_v24.batch, "B")
        self.assertFalse(self.verify_2024_classes.EDITION.clear_user_script_before_save)
        self.assertFalse(self.verify_2024_classes.EDITION.include_fixture_field)
        self.assertEqual(self.verify_2024_classes.EDITION.observer_filename, "class-2024-observer.js")
        self.assertEqual(self.verify_2024_classes.EDITION.summary_filename, "classes-2024.json")

        # Reader-classes CLI & metadata differences
        args_r14 = self.reader_2014_classes.build_parser().parse_args(
            ["--native-dir", "n", "--readiness", "r.json", "--batch", "C"]
        )
        self.assertEqual(args_r14.batch, "C")
        self.assertEqual(self.reader_2014_classes.EDITION.run_tag_prefix, "class14")
        self.assertEqual(self.reader_2014_classes.EDITION.summary_filename, "reader-classes-2014.json")

        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            self.reader_2024_classes.build_parser().parse_args(
                ["--native-dir", "n", "--readiness", "r.json", "--batch", "C"]
            )
        self.assertEqual(self.reader_2024_classes.EDITION.run_tag_prefix, "class24")
        self.assertEqual(self.reader_2024_classes.EDITION.summary_filename, "reader-classes-2024.json")

        # Reader-toolbar CLI differences: 2014 defaults --binary; 2024 requires --binary.
        args_rt14 = self.reader_2014_toolbar.build_parser().parse_args(["--readiness", "r.json"])
        self.assertTrue(str(args_rt14.binary).endswith("target/debug/mpmb-reader"))
        self.assertEqual(self.reader_2014_toolbar.EDITION.observer_filename, "toolbar-2014-observer.js")
        self.assertEqual(self.reader_2014_toolbar.EDITION.run_tag_prefix, "toolbar14")
        self.assertFalse(self.reader_2014_toolbar.EDITION.check_phase2_apis)

        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            self.reader_2024_toolbar.build_parser().parse_args(["--readiness", "r.json"])
        args_rt24 = self.reader_2024_toolbar.build_parser().parse_args(
            ["--readiness", "r.json", "--binary", "bin"]
        )
        self.assertEqual(args_rt24.binary, Path("bin"))
        self.assertEqual(self.reader_2024_toolbar.EDITION.observer_filename, "toolbar-2024-observer.js")
        self.assertEqual(self.reader_2024_toolbar.EDITION.run_tag_prefix, "toolbar24")
        self.assertTrue(self.reader_2024_toolbar.EDITION.check_phase2_apis)

    def test_edition_readiness_guards(self):
        fp = "f" * 64
        with tempfile.TemporaryDirectory() as td:
            full_path = Path(td) / "full.json"
            scoped_2024_path = Path(td) / "scoped-2024.json"
            full_path.write_text(json.dumps(_make_readiness_report(["2014", "2024", "ashnar"], fp)))
            scoped_2024_path.write_text(json.dumps(_make_readiness_report(["2024"], fp)))

            legacy = json.loads(full_path.read_text())
            del legacy["fixture_scope"], legacy["expected_cases"]
            legacy_path = Path(td) / "legacy.json"
            legacy_path.write_text(json.dumps(legacy))
            self.reader_2014_classes.EDITION.require_reference(legacy_path, fp)
            self.reader_2024_toolbar.EDITION.require_reference(legacy_path, fp)

            # 2014 accepts full 3-fixture readiness and rejects 2024-only readiness.
            ref14, sha14 = self.reader_2014_classes.EDITION.require_reference(full_path, fp)
            self.assertTrue(ref14["full_three_fixture_readiness"])
            self.assertEqual(sha14, fp)
            self.assertEqual(ref14["readiness"], str(full_path.resolve()))
            with self.assertRaises(AssertionError):
                self.reader_2014_classes.EDITION.require_reference(scoped_2024_path, fp)
            with self.assertRaises(AssertionError):
                self.reader_2014_toolbar.EDITION.require_reference(scoped_2024_path, fp)

            # 2024 accepts both scoped 2024 and full 3-fixture readiness, rejects wrong fingerprint.
            ref24_scoped, sha24 = self.reader_2024_classes.EDITION.require_reference(scoped_2024_path, fp)
            self.assertFalse(ref24_scoped["full_three_fixture_readiness"])
            self.assertEqual(sha24, fp)
            ref24_full = self.reader_2024_toolbar.EDITION.require_reference(full_path, fp)
            self.assertTrue(ref24_full["full_three_fixture_readiness"])
            with self.assertRaises(AssertionError):
                self.reader_2024_classes.EDITION.require_reference(scoped_2024_path, "0" * 64)

    def test_toolbar_run_probe_edition_format2_and_strict_semantics(self):
        format2_err = {
            "field": "Carrying Capacity Multiplier",
            "event": "F",
            "stack": "at format2 (Document:1)",
        }
        other_err = {"field": "PC Name", "event": "C", "stack": "at other (Document:1)"}

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            dummy_pdf = root / "dummy.pdf"
            dummy_pdf.write_bytes(b"%PDF-1.4\n")

            # Clean pass works for both editions.
            (root / "clean").mkdir()
            clean_bin = _make_fake_probe_binary(
                root / "clean",
                {
                    "passed": True,
                    "stages": [{"passed": True, "result": True}],
                    "diagnostics": {"errors": [], "console": {"messages": []}},
                },
                exit_code=0,
            )
            r14 = self.verify_2014_toolbar.run_probe(clean_bin, dummy_pdf, {"steps": []}, root / "clean", "p14")
            r24 = self.verify_2024_toolbar.run_probe(clean_bin, dummy_pdf, {"steps": []}, root / "clean", "p24")
            self.assertEqual(r14["strict_exit_code"], 0)
            self.assertEqual(r24["strict_exit_code"], 0)
            self.assertTrue(r14["probe"].endswith("p14-report.json"))

            # allow_upstream_format2=True with 0 errors: 2014 passes, 2024 requires exactly 2.
            self.verify_2014_toolbar.run_probe(
                clean_bin, dummy_pdf, {"steps": []}, root / "clean", "p14-f2-zero", allow_upstream_format2=True
            )
            with self.assertRaises(AssertionError):
                self.verify_2024_toolbar.run_probe(
                    clean_bin, dummy_pdf, {"steps": []}, root / "clean", "p24-f2-zero", allow_upstream_format2=True
                )

            # allow_upstream_format2=True with 2 format2 errors: both 2014 and 2024 pass.
            two_dir = root / "two"
            two_dir.mkdir()
            two_bin = _make_fake_probe_binary(
                two_dir,
                {
                    "passed": False,
                    "stages": [{"passed": True, "result": True}],
                    "diagnostics": {"errors": [format2_err, format2_err], "console": {"messages": []}},
                },
                exit_code=1,
            )
            self.verify_2014_toolbar.run_probe(
                two_bin, dummy_pdf, {"steps": []}, two_dir, "p14-f2-two", allow_upstream_format2=True
            )
            self.verify_2024_toolbar.run_probe(
                two_bin, dummy_pdf, {"steps": []}, two_dir, "p24-f2-two", allow_upstream_format2=True
            )

            # Unrelated error fails even when allow_upstream_format2=True.
            bad_dir = root / "bad"
            bad_dir.mkdir()
            bad_bin = _make_fake_probe_binary(
                bad_dir,
                {
                    "passed": False,
                    "stages": [{"passed": True, "result": True}],
                    "diagnostics": {"errors": [format2_err, other_err], "console": {"messages": []}},
                },
                exit_code=1,
            )
            with self.assertRaises(AssertionError):
                self.verify_2014_toolbar.run_probe(
                    bad_bin, dummy_pdf, {"steps": []}, bad_dir, "p14-bad", allow_upstream_format2=True
                )
            with self.assertRaises(AssertionError):
                self.verify_2024_toolbar.run_probe(
                    bad_bin, dummy_pdf, {"steps": []}, bad_dir, "p24-bad", allow_upstream_format2=True
                )

    def test_native_class_probe_and_phase_step_builder(self):
        steps = class_runner.build_phase_steps(
            [
                ("edit", "Race", "Half-Orc"),
                ("cmd", "ApplyClasses('true strike', false)"),
                ("eval", profiles_2014.spend_resource_js("Rage", 2)),
            ]
        )
        self.assertEqual(steps[0], {"op": "edit", "field": "Race", "value": "Half-Orc"})
        self.assertEqual(steps[1]["op"], "eval")
        self.assertIn("__host.command(", steps[1]["code"])
        self.assertEqual(steps[2], {"op": "advance", "ms": 1000})
        self.assertEqual(steps[4], {"op": "advance", "ms": 500})
        with self.assertRaises(ValueError):
            class_runner.build_phase_steps([("bogus", "x")])

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            dummy_pdf = root / "dummy.pdf"
            dummy_pdf.write_bytes(b"%PDF-1.4\n")
            for edition, sentinel in (
                ("2014", profiles_2014.CONSOLE_SENTINEL),
                ("2024", profiles_2024.CONSOLE_SENTINEL),
            ):
                ed_dir = root / edition
                ed_dir.mkdir()
                ok_bin = _make_fake_probe_binary(
                    ed_dir,
                    {
                        "passed": True,
                        "stages": [{"passed": True, "result": True}],
                        "diagnostics": {
                            "errors": [],
                            "gaps": [],
                            "unsupported": [],
                            "repairs": [],
                            "console": {"messages": [{"text": sentinel}]},
                        },
                    },
                    exit_code=0,
                )
                quals = []
                data, probe_path = class_runner.execute_native_class_probe(
                    ok_bin,
                    dummy_pdf,
                    ed_dir,
                    "primary",
                    [{"op": "advance", "ms": 100}],
                    [{"result": "ok"}],
                    [1],
                    sentinel,
                    "fighter",
                    record_to=quals,
                )
                self.assertTrue(data["passed"])
                self.assertTrue(probe_path.name.endswith("primary-probe.json"))
                self.assertEqual(len(quals), 1)
                self.assertTrue(quals[0]["passed"])

                # Wrong console sentinel must fail.
                with self.assertRaises(AssertionError):
                    class_runner.execute_native_class_probe(
                        ok_bin,
                        dummy_pdf,
                        ed_dir,
                        "wrong-sentinel",
                        [],
                        [],
                        [],
                        "wrong sentinel",
                        "fighter",
                    )

    def test_execute_reader_ops_dispatch_and_quoted_literals(self):
        calls = []

        class FakeControl:
            @staticmethod
            def script(op, **kwargs):
                calls.append(("script", op, kwargs))
                return {"ok": True}

        def fake_submit(op, timeout=240, **params):
            calls.append(("submit", op, timeout, params))
            return {"result": {"ok": True}, "dismissed_dialogs": []}

        inputs_log = []
        last_state = {"rows": [{"name": "Rage", "row": "1"}]}
        ops = [
            ("edit", "Str", "18"),
            ("edit", "Race", "Half-Orc"),
            ("cmd", r"ClassFeatureOptions(['true', 'false', 'null', 'it\'s ok', true, false, null])"),
            ("eval", profiles_2014.spend_resource_js("Rage", 2)),
        ]
        class_runner.execute_reader_ops(
            ops,
            last_state,
            profile_name="barbarian",
            remote="C:\\runs\\sheet.pdf",
            control_mod=FakeControl,
            submit_with_dialogs=fake_submit,
            inputs_log=inputs_log,
        )
        self.assertEqual(calls[0], ("script", "set", {"path": "C:\\runs\\sheet.pdf", "values": {"Str": "18"}}))
        self.assertEqual(calls[1], ("submit", "set", 240, {"values": {"Race": "Half-Orc"}}))
        self.assertEqual(
            calls[2],
            (
                "submit",
                "call",
                240,
                {
                    "name": "ClassFeatureOptions",
                    "args": [["true", "false", "null", "it's ok", True, False, None]],
                },
            ),
        )
        self.assertEqual(
            calls[3],
            ("script", "set", {"path": "C:\\runs\\sheet.pdf", "values": {"Limited Feature Used 1": "2"}}),
        )
        self.assertEqual(len(inputs_log), 4)

        with self.assertRaises(ValueError):
            class_runner.execute_reader_ops(
                [("unknown", "x")],
                last_state,
                profile_name="barbarian",
                remote="C:\\runs\\sheet.pdf",
                control_mod=FakeControl,
                submit_with_dialogs=fake_submit,
                inputs_log=[],
            )

    def test_reader_toolbar_native_probe_checks_edition_console_sentinels(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            dummy_pdf = root / "dummy.pdf"
            dummy_pdf.write_bytes(b"%PDF-1.4\n")
            for label, mod in (
                ("2014", self.reader_2014_toolbar),
                ("2024", self.reader_2024_toolbar),
            ):
                ed_dir = root / label
                ed_dir.mkdir()
                ok_bin = _make_fake_probe_binary(
                    ed_dir,
                    {
                        "passed": True,
                        "stages": [{"passed": True, "result": True}],
                        "diagnostics": {
                            "errors": [],
                            "console": {"messages": [{"text": mod.CONSOLE_SENTINEL + "\r\n"}]},
                        },
                    },
                    exit_code=0,
                )
                data = mod.run_native_probe(ok_bin, dummy_pdf, {"steps": []}, ed_dir, "nat-p1")
                self.assertTrue(data["passed"])
                other = self.reader_2024_toolbar if label == "2014" else self.reader_2014_toolbar
                with self.assertRaises(AssertionError):
                    other.run_native_probe(ok_bin, dummy_pdf, {"steps": []}, ed_dir, "nat-wrong")


if __name__ == "__main__":
    unittest.main()
