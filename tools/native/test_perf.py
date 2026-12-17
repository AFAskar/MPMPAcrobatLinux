#!/usr/bin/env python3
"""Unit tests for tools/native/perf.py."""
from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import perf  # noqa: E402


def _make_case(
    label: str,
    phase_ns: dict[str, int | list[int]],
    *,
    sha: str = "abc123",
    iterations: int = 3,
    warmup: int = 1,
    skip_render: bool = False,
    passed: bool = True,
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
        "schema_version": 1,
        "passed": passed,
        "fixture_label": label,
        "fixture_sha256": sha,
        "iterations": iterations,
        "warmup": warmup,
        "skip_render": skip_render,
        "field_count": 500,
        "script_count": 1,
        "calculation_count": 150,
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
        base = _make_case("a", {"pdf_open": 10_000_000, "total_workflow": 100_000_000})
        cand = _make_case("b", {"pdf_open": 12_000_000, "total_workflow": 80_000_000})
        table = perf.format_comparison_table(perf.compare_reports(base, cand))
        self.assertIn("pdf_open", table)
        self.assertIn("+20.00%", table)
        self.assertIn("-20.00%", table)
        run_table = perf.format_run_table({"a": base})
        self.assertIn("pdf_open", run_table)

    def test_parity_checks_reject_mismatches(self) -> None:
        base = _make_case("2014", {"edit": 10_000, "total_workflow": 20_000})
        bad_variants = [
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, sha="other"),
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, iterations=2),
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, warmup=0),
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, skip_render=True),
            _make_case("2014", {"edit": 10_000, "total_workflow": 20_000}, passed=False),
            _make_case("2014", {"total_workflow": 20_000}),
            _make_case("2014", {"edit": 10_000, "extra": 1, "total_workflow": 20_000}),
        ]
        for cand in bad_variants:
            with self.assertRaises(ValueError):
                perf.compare_reports(base, cand)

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
            for bad in ("nan", "inf", "-inf"):
                for flag in ("--min-improvement-pct", "--max-regression-pct"):
                    with self.assertRaises(SystemExit) as ctx:
                        perf.main(["compare", pb, pe, f"{flag}={bad}"])
                    self.assertNotEqual(ctx.exception.code, 0)

    def test_write_new_and_duplicate_fixture(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            existing = Path(tmp) / "out.json"
            existing.write_text("keep", encoding="utf-8")
            with self.assertRaises(FileExistsError):
                perf._write_new(existing, "{}")
            self.assertEqual(existing.read_text(encoding="utf-8"), "keep")

            fake_bin = Path(tmp) / "mpmb-reader"
            fake_bin.write_text("", encoding="utf-8")
            with self.assertRaises(ValueError):
                perf.main(["run", "--binary", str(fake_bin), "--fixture", "synthetic", "--fixture", "synthetic"])


if __name__ == "__main__":
    unittest.main()
