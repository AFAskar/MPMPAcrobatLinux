#!/usr/bin/env python3
"""Unit tests for tools/native/perf.py."""
from __future__ import annotations

import contextlib
import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from statistics import mean, median
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import perf  # noqa: E402


def _make_case(label: str = "s", overrides: dict[str, int | list[int]] | None = None, **kw) -> dict:
    cfg = {
        "schema_version": 1, "passed": True, "fixture_label": label, "fixture_mode": "synthetic",
        "fixture_sha256": "a" * 64, "iterations": 3, "warmup": 1, "skip_render": True,
        "field_count": 500, "script_count": 1, "calculation_count": 150, **kw,
    }
    iters = cfg["iterations"]
    expected = [p for p in perf.PHASES if not (cfg["skip_render"] and p == "render_page")]
    samples = {}
    for phase in expected:
        if phase == "total_workflow":
            continue
        value = (overrides or {}).get(phase, 0)
        samples[phase] = value if isinstance(value, list) else [value] * iters
    totals = [min(perf.U64_MAX, sum(row)) for row in zip(*samples.values())]
    samples["total_workflow"] = totals
    phases = {
        phase: {"samples_ns": values, "min_ms": min(values) / 1e6,
                "median_ms": median(values) / 1e6, "mean_ms": mean(values) / 1e6}
        for phase, values in samples.items()
    }
    return {**cfg, "phase_order": expected, "phases": phases}


def _wrap(case: dict, schema_version: int = 1) -> dict:
    return {"schema_version": schema_version, "cases": {case["fixture_label"]: case}}


class PerfTests(unittest.TestCase):
    def test_compare_delta_formatting_and_phase_order(self) -> None:
        base = _make_case("synthetic", {"edit_calculate": [100_000_000, 300_000_000, 200_000_000], "save_pdf": [900_000_000, 700_000_000, 800_000_000]})
        cand = _make_case("synthetic", {"edit_calculate": 100_000_000, "save_pdf": 100_000_000})
        rows = {r["phase"]: r for r in perf.compare_reports(base, cand)["fixtures"]["synthetic"]}
        self.assertAlmostEqual(rows["edit_calculate"]["delta_pct"], -50.0)
        self.assertAlmostEqual(rows["edit_calculate"]["speedup"], 2.0)
        self.assertAlmostEqual(rows["total_workflow"]["delta_pct"], -80.0)
        self.assertAlmostEqual(rows["total_workflow"]["speedup"], 5.0)

        eb = _make_case("s", {"save_pdf": [600_000, 700_000]}, iterations=2)
        ec = _make_case("s", {"save_pdf": [120_000, 140_000]}, iterations=2)
        self.assertAlmostEqual(
            {r["phase"]: r for r in perf.compare_reports(eb, ec)["fixtures"]["s"]}["total_workflow"]["delta_pct"], -80.0
        )

        rb = _make_case("a", {"pdf_open": 10_000_000, "render_page": 5_000_000, "save_pdf": 85_000_000}, skip_render=False)
        rc = _make_case("b", {"pdf_open": 12_000_000, "render_page": 5_000_000, "save_pdf": 63_000_000}, skip_render=False)
        table = perf.format_comparison_table(perf.compare_reports(rb, rc))
        for tok in ("render_page", "+20.00%", "-20.00%"):
            self.assertIn(tok, table)
        self.assertIn("pdf_open", perf.format_run_table({"a": rb}))

        no_order = _make_case("s", {"save_pdf": 10})
        no_order.pop("phase_order")
        self.assertIn("s", perf.compare_reports(no_order, no_order)["fixtures"])
        rev = _make_case("s", {"save_pdf": 10})
        rev["phase_order"] = list(reversed(rev["phase_order"]))
        self.assertEqual([r["phase"] for r in perf.compare_reports(rev, rev)["fixtures"]["s"]], rev["phase_order"])

    def test_schema_parity_u64_and_component_sum(self) -> None:
        base = _make_case("2014", {"edit_calculate": 10_000, "save_pdf": 10_000})
        for kw in (
            {"schema_version": 2}, {"fixture_mode": "pdf"}, {"fixture_sha256": "b" * 64},
            {"iterations": 2}, {"warmup": 0}, {"field_count": 501},
            {"script_count": 2}, {"calculation_count": 151}, {"skip_render": False}, {"passed": False},
        ):
            with self.assertRaises(ValueError):
                perf.compare_reports(base, _make_case("2014", {"edit_calculate": 10_000, "save_pdf": 10_000}, **kw))

        v2 = _make_case("2014", {"save_pdf": 10_000}, schema_version=2)
        for pair in ((v2, v2), (_wrap(base, 2), _wrap(base)), (_wrap(base), _wrap(_make_case("2024", {"save_pdf": 10_000})))):
            with self.assertRaises(ValueError):
                perf.compare_reports(*pair)

        missing = _make_case()
        del missing["phases"]["ready"]
        missing["phase_order"].remove("ready")
        extra = _make_case()
        extra["phases"]["bogus"] = extra["phases"]["save_pdf"]
        extra["phase_order"].append("bogus")
        legacy = _make_case("s", {"project_for_render": 100})
        legacy["phases"]["project"] = legacy["phases"].pop("project_for_render")
        legacy["phase_order"] = [
            "project" if p == "project_for_render" else p for p in legacy["phase_order"]
        ]
        for bad in (missing, extra, legacy, dict(base, skip_render=False), dict(base, skip_render=0),
                    dict(_make_case(skip_render=False), skip_render=True)):
            with self.assertRaises(ValueError):
                perf.compare_reports(bad, bad)
        with self.assertRaisesRegex(ValueError, "project_for_render"):
            perf.compare_reports(legacy, _make_case("s", {"project_for_render": 100}))

        for samples in ([10], [True] * 3, [-1, 0, 0], [perf.U64_MAX + 1] * 3):
            bad = _make_case()
            bad["phases"]["save_pdf"]["samples_ns"] = samples
            with self.assertRaisesRegex(ValueError, "samples_ns"):
                perf.compare_reports(bad, bad)

        half_plus = (perf.U64_MAX // 2) + 10
        sat = _make_case("s", {"pdf_open": half_plus, "save_pdf": half_plus})
        self.assertEqual(sat["phases"]["total_workflow"]["samples_ns"], [perf.U64_MAX] * 3)
        self.assertIn("s", perf.compare_reports(sat, sat)["fixtures"])

        valid = _make_case("s", {"edit_calculate": [10, 20, 30], "save_pdf": [30, 20, 10]})
        forged = _make_case("s", {"edit_calculate": [10, 20, 30], "save_pdf": [30, 20, 10]})
        forged["phases"]["total_workflow"]["samples_ns"] = [39, 40, 41]
        with self.assertRaises(ValueError):
            perf.compare_reports(valid, forged)
        with tempfile.TemporaryDirectory() as tmp:
            p_ok, p_bad = Path(tmp) / "ok.json", Path(tmp) / "bad.json"
            p_ok.write_text(json.dumps(valid), encoding="utf-8")
            p_bad.write_text(json.dumps(forged), encoding="utf-8")
            self.assertEqual(perf.main(["compare", str(p_ok), str(p_bad), "--max-regression-pct", "5"]), 2)

    def test_malformed_reports_return_exit_2(self) -> None:
        valid = _make_case("s", {"save_pdf": 100})
        null_phase = _make_case("s", {"save_pdf": 100})
        null_phase["phases"]["total_workflow"] = None
        payloads = [
            "[]", "null", "42", '"str"', '{"cases":{"s":null}}', '{"cases":[]}', "{bad", json.dumps(null_phase),
            *(json.dumps(dict(valid, phase_order=o)) for o in (None, False, 42, [[]], "total_workflow", [], ["bogus"])),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            pv = Path(tmp) / "valid.json"
            pv.write_text(json.dumps(valid), encoding="utf-8")
            for i, raw in enumerate(payloads):
                pb = Path(tmp) / f"bad-{i}.json"
                pb.write_text(raw, encoding="utf-8")
                self.assertEqual(perf.main(["compare", str(pv), str(pb)]), 2)

    def test_compare_missing_file_returns_exit_2(self) -> None:
        valid = _make_case("s", {"save_pdf": 100})
        with tempfile.TemporaryDirectory() as tmp:
            pv = Path(tmp) / "valid.json"
            missing = Path(tmp) / "missing.json"
            pv.write_text(json.dumps(valid), encoding="utf-8")
            for argv in (["compare", str(missing), str(pv)], ["compare", str(pv), str(missing)]):
                err = io.StringIO()
                with contextlib.redirect_stderr(err):
                    rc = perf.main(argv)
                self.assertEqual(rc, 2)
                self.assertIn("error:", err.getvalue())
                self.assertNotIn("Traceback", err.getvalue())

    def test_cli_gates_and_threshold_bounds(self) -> None:
        cases = {
            "base": _make_case("s", {"edit_calculate": 1_000_000, "save_pdf": 999_000_000}),
            "e80": _make_case("s", {"edit_calculate": 1_000_000, "save_pdf": 199_000_000}),
            "under": _make_case("s", {"edit_calculate": 1_000_000, "save_pdf": 199_040_000}),
            "r5": _make_case("s", {"edit_calculate": 1_050_000, "save_pdf": 998_950_000}),
            "ro": _make_case("s", {"edit_calculate": 1_051_000, "save_pdf": 998_949_000}),
            "zb": _make_case("s", {"save_pdf": 100}),
            "zr": _make_case("s", {"edit_calculate": 5, "save_pdf": 95}),
        }
        with tempfile.TemporaryDirectory() as tmp:
            p = {k: str(Path(tmp) / f"{k}.json") for k in cases}
            for k, v in cases.items():
                Path(p[k]).write_text(json.dumps(v), encoding="utf-8")
            for argv, want in (
                (["compare", p["base"], p["e80"], "--min-improvement-pct", "80"], 0),
                (["compare", p["base"], p["under"], "--min-improvement-pct", "80"], 1),
                (["compare", p["base"], p["r5"], "--max-regression-pct", "5"], 0),
                (["compare", p["base"], p["ro"], "--max-regression-pct", "5"], 1),
                (["compare", p["zb"], p["zr"], "--max-regression-pct", "5"], 1),
                (["compare", p["base"], p["e80"], "--max-regression-pct", "1e-12"], 0),
                (["compare", p["base"], p["ro"], "--max-regression-pct", "1e9"], 0),
                (["compare", p["base"], p["e80"], "--gate-phase", "missing", "--min-improvement-pct", "1"], 1),
            ):
                self.assertEqual(perf.main(argv), want, argv)
            for bad in ("nan", "inf", "-inf", "-1", "-0.01", "1e309", "1e10000000", "1e-10000000", "0e10000000", "1e-13", "1e10", "1." + "0" * 40):
                for flag in ("--min-improvement-pct", "--max-regression-pct"):
                    with self.assertRaises(SystemExit) as ctx:
                        perf.main(["compare", p["base"], p["e80"], f"{flag}={bad}"])
                    self.assertNotEqual(ctx.exception.code, 0)

    def test_write_new_exclusive_and_cleanup(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            existing, target = Path(tmp) / "keep.json", Path(tmp) / "fail.json"
            existing.write_text("orig", encoding="utf-8")
            with self.assertRaises(FileExistsError):
                perf._write_new(existing, "overwrite")
            self.assertEqual(existing.read_text(encoding="utf-8"), "orig")
            with mock.patch("os.fsync", side_effect=OSError("disk full")), self.assertRaises(OSError):
                perf._write_new(target, '{"partial": true}')
            self.assertFalse(target.exists())

    def test_run_hash_work_dir_timeout_and_preflight(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)
            root = t / "repo"
            (root / "docs").mkdir(parents=True)
            (root / "Testing").mkdir(parents=True)
            pdf_bytes = b"%PDF-1.7\npaid fixture bytes\n"
            pdf_sha = hashlib.sha256(pdf_bytes).hexdigest()
            pdf_file = root / "Testing" / "MPMB_2014_Test.pdf"
            pdf_file.write_bytes(pdf_bytes)
            (root / "docs" / "fixtures.json").write_text(json.dumps([{"file": pdf_file.name, "sha256": pdf_sha}]), encoding="utf-8")
            fake_bin = t / "mpmb-reader"
            fake_bin.write_text("", encoding="utf-8")
            self.assertEqual(perf.resolve_fixture("2014", root), (pdf_file, pdf_sha))

            seen: list[list[str]] = []

            def make_run(sha_override: str | None = None, timeout_err: bool = False):
                def _run(cmd, *, cwd, stdout, stderr, timeout):
                    seen.append(list(cmd))
                    wd = Path(cmd[cmd.index("--work-dir") + 1])
                    self.assertTrue(wd.is_relative_to(root / "output" / "testing"))
                    (wd / "nested-copy.pdf").write_bytes(pdf_bytes)
                    if timeout_err:
                        raise subprocess.TimeoutExpired(cmd, timeout)
                    lbl = cmd[cmd.index("--fixture-label") + 1]
                    sha = sha_override or (pdf_sha if lbl == "2014" else "a" * 64)
                    out = Path(cmd[cmd.index("--out") + 1])
                    self.assertTrue(out.is_absolute())
                    self.assertEqual(cwd, root)
                    case = _make_case(lbl, fixture_sha256=sha, iterations=1, warmup=0)
                    out.write_text(json.dumps(case), encoding="utf-8")
                    return subprocess.CompletedProcess(cmd, 0)
                return _run

            caller, prev = t / "caller", os.getcwd()
            caller.mkdir()
            rb = ["run", "--binary", str(fake_bin)]
            with mock.patch("perf.ROOT", root), mock.patch("perf.subprocess.run", side_effect=make_run()):
                try:
                    os.chdir(caller)
                    self.assertEqual(perf.main(rb + [
                        "--fixture", "synthetic", "--fixture", "2014", "--iterations", "1", "--warmup", "0",
                        "--skip-render", "--out-dir", "rel-out", "--save-baseline", "rel-base.json",
                    ]), 0)
                finally:
                    os.chdir(prev)
            for p in (caller / "rel-out" / "2014.json", caller / "rel-out" / "summary.json", caller / "rel-base.json"):
                self.assertTrue(p.is_file())
            self.assertEqual(seen[1][seen[1].index("--expected-sha256") + 1], pdf_sha)
            self.assertEqual(list((root / "output" / "testing").iterdir()), [])

            with mock.patch("perf.ROOT", root), mock.patch("perf.subprocess.run", side_effect=make_run(timeout_err=True)), self.assertRaises(subprocess.TimeoutExpired):
                perf.main(rb + ["--fixture", "2014", "--out-dir", str(t / "timed-out")])
            self.assertEqual(list((root / "output" / "testing").iterdir()), [])

            bad_out = t / "bad-sha"
            with mock.patch("perf.ROOT", root), mock.patch("perf.subprocess.run", side_effect=make_run(sha_override="0" * 64)), self.assertRaises(ValueError):
                perf.main(rb + ["--fixture", "2014", "--iterations", "1", "--warmup", "0", "--skip-render", "--out-dir", str(bad_out)])
            self.assertFalse((bad_out / "summary.json").exists())

            with mock.patch("perf.subprocess.run") as run_mock:
                fresh = t / "unused"
                base_args = rb + ["--out-dir", str(fresh)]
                for exc, bad_args in (
                    (FileExistsError, rb + ["--out-dir", str(t / "f1"), "--save-baseline", str(caller / "rel-base.json")]),
                    (FileExistsError, rb + ["--out-dir", str(caller / "rel-out")]),
                    (FileExistsError, base_args + ["--save-baseline", str(fresh)]),
                    (FileExistsError, base_args + ["--save-baseline", str(fresh / "summary.json")]),
                    (FileExistsError, base_args + ["--save-baseline", str(fresh / "summary.json" / "baseline")]),
                    (FileExistsError, rb + ["--out-dir", str(fresh / "run"), "--save-baseline", str(fresh)]),
                    (NotADirectoryError, base_args + ["--save-baseline", str(fake_bin / "baseline")]),
                    (ValueError, rb + ["--iterations", "0"]),
                    (ValueError, rb + ["--warmup", "-1"]),
                    (ValueError, rb + ["--timeout", "0"]),
                    (FileNotFoundError, ["run", "--binary", str(caller)]),
                    (ValueError, rb + ["--fixture", "synthetic", "--fixture", "synthetic"]),
                ):
                    with self.assertRaises(exc):
                        perf.main(bad_args)
                if hasattr(os, "symlink"):
                    dangling, alias = t / "dangling.json", t / "alias"
                    os.symlink(t / "missing.json", dangling)
                    alias.symlink_to(t, target_is_directory=True)
                    for target in (dangling, alias / fresh.name / "summary.json"):
                        with self.assertRaises(FileExistsError):
                            perf.main(base_args + ["--save-baseline", str(target)])
                with mock.patch("perf.resolve_fixture", side_effect=FileNotFoundError), self.assertRaises(FileNotFoundError):
                    perf.main(base_args + ["--fixture", "synthetic", "--fixture", "2014"])
                with mock.patch("perf.ROOT", t / "default"), self.assertRaises(FileExistsError):
                    perf.main(rb + ["--save-baseline", str(t / "default" / "output")])
                self.assertFalse((t / "default").exists())
                self.assertFalse(fresh.exists())
                run_mock.assert_not_called()

    def test_perf_wrapper_ignores_cdpath(self) -> None:
        if os.name == "nt" or shutil.which("bash") is None:
            self.skipTest("POSIX bash wrapper test")
        tools_dir = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "native").mkdir()
            env = dict(os.environ, CDPATH=f"{tmp}:.", MPMB_PYTHON=sys.executable)
            proc = subprocess.run(["native/perf", "--help"], cwd=tools_dir, env=env, capture_output=True, text=True, check=False)
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertIn("compare", proc.stdout)


if __name__ == "__main__":
    unittest.main()
