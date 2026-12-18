#!/usr/bin/env python3
"""Unit tests for tools/native/perf.py."""
from __future__ import annotations

import json
import os
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import perf  # noqa: E402


def _make_case(
    label: str,
    phase_ns: dict[str, int | list[int]],
    *,
    schema_version: int = 1,
    fixture_mode: str = "synthetic",
    sha: str = "abc123",
    iterations: int = 3,
    warmup: int = 1,
    skip_render: bool = True,
    passed: bool = True,
    field_count: int = 500,
    script_count: int = 1,
    calculation_count: int = 150,
) -> dict:
    phases = {}
    for name, val in phase_ns.items():
        samples = list(val) if isinstance(val, list) else [val] * iterations
        ordered = sorted(samples)
        mid = len(ordered) // 2
        median_ns = ordered[mid] if len(ordered) % 2 == 1 else (ordered[mid - 1] + ordered[mid]) / 2
        phases[name] = {
            "samples_ns": samples,
            "min_ms": min(samples) / 1_000_000.0 if samples else 0.0,
            "median_ms": median_ns / 1_000_000.0 if samples else 0.0,
            "mean_ms": (sum(samples) / len(samples)) / 1_000_000.0 if samples else 0.0,
        }
    return {
        "schema_version": schema_version,
        "passed": passed,
        "fixture_label": label,
        "fixture_mode": fixture_mode,
        "fixture_sha256": sha,
        "iterations": iterations,
        "warmup": warmup,
        "skip_render": skip_render,
        "field_count": field_count,
        "script_count": script_count,
        "calculation_count": calculation_count,
        "phase_order": list(phase_ns.keys()),
        "phases": phases,
    }


def _wrap(case: dict) -> dict:
    return {"schema_version": 1, "cases": {case["fixture_label"]: case}}


class PerfTests(unittest.TestCase):
    def test_compare_delta_and_speedup_odd_and_even(self) -> None:
        base = _make_case("synthetic", {"edit_calculate": [100_000_000, 300_000_000, 200_000_000], "total_workflow": 1_000_000_000})
        cand = _make_case("synthetic", {"edit_calculate": [100_000_000, 100_000_000, 100_000_000], "total_workflow": 200_000_000})
        diff = perf.compare_reports(base, cand)
        rows = {r["phase"]: r for r in diff["fixtures"]["synthetic"]}
        self.assertAlmostEqual(rows["edit_calculate"]["delta_pct"], -50.0)
        self.assertAlmostEqual(rows["edit_calculate"]["speedup"], 2.0)
        self.assertAlmostEqual(rows["total_workflow"]["delta_pct"], -80.0)
        self.assertAlmostEqual(rows["total_workflow"]["speedup"], 5.0)

        even_base = _make_case("s", {"total_workflow": [600_000, 700_000]}, iterations=2)
        even_cand = _make_case("s", {"total_workflow": [120_000, 140_000]}, iterations=2)
        erow = perf.compare_reports(even_base, even_cand)["fixtures"]["s"][0]
        self.assertAlmostEqual(erow["delta_pct"], -80.0)

    def test_compare_single_fixture_and_formatting(self) -> None:
        base = _make_case("a", {"pdf_open": 10_000_000, "render_page": 5_000_000, "total_workflow": 100_000_000}, skip_render=False)
        cand = _make_case("b", {"pdf_open": 12_000_000, "render_page": 5_000_000, "total_workflow": 80_000_000}, skip_render=False)
        table = perf.format_comparison_table(perf.compare_reports(base, cand))
        self.assertIn("pdf_open", table)
        self.assertIn("+20.00%", table)
        self.assertIn("-20.00%", table)
        self.assertIn("pdf_open", perf.format_run_table({"a": base}))

    def test_parity_checks_reject_mismatches(self) -> None:
        base = _make_case("2014", {"edit": 10_000, "total_workflow": 20_000})
        bad_variants = [
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, schema_version=2),
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, fixture_mode="pdf"),
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, sha="other"),
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, iterations=2),
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, warmup=0),
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, field_count=501),
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, script_count=2),
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, calculation_count=151),
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, skip_render=False),
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, passed=False),
            _make_case("2014", {"total_workflow": 20_000}),
            _make_case("2014", {"edit": 10_000, "extra": 1, "total_workflow": 20_000}),
        ]
        for cand in bad_variants:
            with self.assertRaises(ValueError):
                perf.compare_reports(base, cand)

        # skip_render vs render_page presence consistency
        skip_with_render = _make_case("s", {"render_page": 1, "total_workflow": 2}, skip_render=True)
        with self.assertRaises(ValueError):
            perf.compare_reports(skip_with_render, skip_with_render)
        noskip_no_render = _make_case("s", {"total_workflow": 2}, skip_render=False)
        with self.assertRaises(ValueError):
            perf.compare_reports(noskip_no_render, noskip_no_render)

        int_skip = _make_case("2014", {"edit": 10_000, "total_workflow": 20_000})
        int_skip["skip_render"] = 0
        with self.assertRaises(ValueError):
            perf.compare_reports(base, int_skip)

        bad_len = _make_case("2014", {"edit": 10_000, "total_workflow": 20_000})
        bad_len["phases"]["edit"]["samples_ns"] = [10_000]
        with self.assertRaises(ValueError):
            perf.compare_reports(base, bad_len)

        bool_sample = _make_case("2014", {"edit": 10_000, "total_workflow": 20_000})
        bool_sample["phases"]["edit"]["samples_ns"] = [True, True, True]
        with self.assertRaises(ValueError):
            perf.compare_reports(base, bool_sample)

        multi_base = _wrap(base)
        multi_cand = _wrap(_make_case("2024", {"edit": 10_000, "total_workflow": 20_000}))
        with self.assertRaises(ValueError):
            perf.compare_reports(multi_base, multi_cand)

    def test_malformed_and_non_dict_json_return_exit_2(self) -> None:
        valid = _make_case("s", {"total_workflow": 100})
        bad_payloads = ["[]", "null", "42", '"str"', '{"cases":{"s":null}}', '{"cases":[]}', "{bad"]
        for raw in bad_payloads[:-1]:
            with self.assertRaises(ValueError):
                perf.compare_reports(json.loads(raw), valid)
        for order in (None, False, 42, [[]], "total_workflow", [], ["bogus"], ["total_workflow"] * 2):
            invalid = dict(valid, phase_order=order)
            bad_payloads.append(json.dumps(invalid))
            with self.assertRaises(ValueError):
                perf.compare_reports(invalid, valid)
            with self.assertRaises(ValueError):
                perf.compare_reports(valid, invalid)
        null_phase = _make_case("s", {"total_workflow": 100})
        null_phase["phases"]["total_workflow"] = None
        with self.assertRaises(ValueError):
            perf.compare_reports(valid, null_phase)

        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)
            pv = t / "valid.json"
            pv.write_text(json.dumps(valid), encoding="utf-8")
            for idx, raw in enumerate(bad_payloads + [json.dumps(null_phase)]):
                pb = t / f"bad-{idx}.json"
                pb.write_text(raw, encoding="utf-8")
                self.assertEqual(perf.main(["compare", str(pv), str(pb)]), 2)

    def test_cli_gates_and_exact_boundaries(self) -> None:
        base = _make_case("s", {"edit": 1_000_000, "total_workflow": 1_000_000_000})
        exact_80 = _make_case("s", {"edit": 1_000_000, "total_workflow": 200_000_000})
        just_under = _make_case("s", {"edit": 1_000_000, "total_workflow": 200_040_000})
        exact_5_reg = _make_case("s", {"edit": 1_050_000, "total_workflow": 1_000_000_000})
        over_5_reg = _make_case("s", {"edit": 1_051_000, "total_workflow": 1_000_000_000})
        zero_base = _make_case("s", {"edit": 0, "total_workflow": 100})
        zero_reg = _make_case("s", {"edit": 5, "total_workflow": 100})

        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)

            def dump(name: str, obj: dict) -> str:
                p = t / f"{name}.json"
                p.write_text(json.dumps(obj), encoding="utf-8")
                return str(p)

            pb, pe, pu = dump("base", base), dump("e80", exact_80), dump("under", just_under)
            pr5, pro, zb, zr = dump("r5", exact_5_reg), dump("ro", over_5_reg), dump("zb", zero_base), dump("zr", zero_reg)

            self.assertEqual(perf.main(["compare", pb, pe, "--min-improvement-pct", "80"]), 0)
            self.assertEqual(perf.main(["compare", pb, pu, "--min-improvement-pct", "80"]), 1)
            self.assertEqual(perf.main(["compare", pb, pr5, "--max-regression-pct", "5"]), 0)
            self.assertEqual(perf.main(["compare", pb, pro, "--max-regression-pct", "5"]), 1)
            self.assertEqual(perf.main(["compare", zb, zr, "--max-regression-pct", "5"]), 1)
            self.assertEqual(
                perf.main(["compare", pb, pe, "--gate-phase", "missing", "--min-improvement-pct", "1"]),
                1,
            )
            for bad in ("nan", "inf", "-inf", "-1", "-0.01"):
                for flag in ("--min-improvement-pct", "--max-regression-pct"):
                    with self.assertRaises(SystemExit) as ctx:
                        perf.main(["compare", pb, pe, f"{flag}={bad}"])
                    self.assertNotEqual(ctx.exception.code, 0)

    def test_run_relative_out_dir_from_other_cwd_and_preflight_checks(self) -> None:
        sample_report = _make_case("synthetic", {"total_workflow": 100}, iterations=1, warmup=0)
        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)
            fake_bin = t / "mpmb-reader"
            fake_bin.write_text(
                f"#!{sys.executable}\n"
                "import json, sys\n"
                "from pathlib import Path\n"
                "out = Path(sys.argv[sys.argv.index('--out') + 1])\n"
                f"out.write_text(json.dumps({sample_report!r}), encoding='utf-8')\n",
                encoding="utf-8",
            )
            fake_bin.chmod(fake_bin.stat().st_mode | stat.S_IXUSR)

            caller_cwd = t / "caller"
            caller_cwd.mkdir()
            prev_cwd = os.getcwd()
            try:
                os.chdir(caller_cwd)
                rc = perf.main(
                    [
                        "run",
                        "--binary",
                        str(fake_bin),
                        "--iterations",
                        "1",
                        "--warmup",
                        "0",
                        "--skip-render",
                        "--out-dir",
                        "rel-out",
                        "--save-baseline",
                        "rel-base.json",
                    ]
                )
                self.assertEqual(rc, 0)
            finally:
                os.chdir(prev_cwd)

            self.assertTrue((caller_cwd / "rel-out" / "synthetic.json").is_file())
            self.assertTrue((caller_cwd / "rel-out" / "summary.json").is_file())
            self.assertTrue((caller_cwd / "rel-base.json").is_file())

            # Existing --save-baseline or target output must fail fast before spawning subprocess
            with mock.patch("perf.subprocess.run") as run_mock:
                with self.assertRaises(FileExistsError):
                    perf.main(
                        [
                            "run",
                            "--binary",
                            str(fake_bin),
                            "--out-dir",
                            str(t / "fresh"),
                            "--save-baseline",
                            str(caller_cwd / "rel-base.json"),
                        ]
                    )
                with self.assertRaises(FileExistsError):
                    perf.main(["run", "--binary", str(fake_bin), "--out-dir", str(caller_cwd / "rel-out")])
                if hasattr(os, "symlink"):
                    dangling = t / "dangling.json"
                    os.symlink(t / "missing-target.json", dangling)
                    with self.assertRaises(FileExistsError):
                        perf.main(
                            [
                                "run",
                                "--binary",
                                str(fake_bin),
                                "--out-dir",
                                str(t / "fresh2"),
                                "--save-baseline",
                                str(dangling),
                            ]
                        )
                fresh = t / "unused"
                args = ["run", "--binary", str(fake_bin), "--out-dir", str(fresh)]
                for name in ("", "summary.json", "synthetic.log", "synthetic.json"):
                    with self.assertRaises(FileExistsError):
                        perf.main(args + ["--save-baseline", str(fresh / name)])
                with mock.patch("perf.resolve_fixture_pdf", side_effect=FileNotFoundError):
                    with self.assertRaises(FileNotFoundError):
                        perf.main(args + ["--fixture", "synthetic", "--fixture", "2014"])
                self.assertFalse(fresh.exists())
                with mock.patch("perf.ROOT", t / "default"):
                    with self.assertRaises(FileExistsError):
                        perf.main(args[:3] + ["--save-baseline", str(t / "default/output")])
                    with mock.patch("perf.resolve_fixture_pdf", side_effect=ValueError):
                        with self.assertRaises(ValueError):
                            perf.main(args[:3] + ["--fixture", "2014"])
                    self.assertFalse((t / "default").exists())
                with self.assertRaises(FileExistsError):
                    perf.main(args[:3] + ["--out-dir", str(fresh / "run"), "--save-baseline", str(fresh)])
                with self.assertRaises(NotADirectoryError):
                    perf.main(args + ["--save-baseline", str(fake_bin / "baseline")])
                for name in ("summary.json", "synthetic.json", "synthetic.log"):
                    with self.assertRaises(FileExistsError):
                        perf.main(args + ["--save-baseline", str(fresh / name / "baseline")])
                if hasattr(os, "symlink"):
                    alias = t / "alias"
                    alias.symlink_to(t, target_is_directory=True)
                    with self.assertRaises(FileExistsError):
                        perf.main(args + ["--save-baseline", str(alias / fresh.name / "summary.json")])
                self.assertFalse(fresh.exists())
                run_mock.assert_not_called()

            # Invalid numeric flags, duplicate fixture, and directory binary
            with self.assertRaises(ValueError):
                perf.main(["run", "--binary", str(fake_bin), "--iterations", "0"])
            with self.assertRaises(ValueError):
                perf.main(["run", "--binary", str(fake_bin), "--warmup", "-1"])
            with self.assertRaises(ValueError):
                perf.main(["run", "--binary", str(fake_bin), "--timeout", "0"])
            with self.assertRaises(FileNotFoundError):
                perf.main(["run", "--binary", str(caller_cwd)])
            with self.assertRaises(ValueError):
                perf.main(["run", "--binary", str(fake_bin), "--fixture", "synthetic", "--fixture", "synthetic"])


if __name__ == "__main__":
    unittest.main()
