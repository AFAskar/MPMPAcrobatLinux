#!/usr/bin/env python3
"""Unit tests for the performance testing apparatus (tools/native/perf.py)."""
from __future__ import annotations

from decimal import Decimal
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import perf  # noqa: E402


ALL_WORKFLOW_COMPONENTS = perf.DERIVED_PHASE_COMPONENTS["total_workflow"]


def _make_report(
    label: str,
    phase_medians: dict[str, float],
    *,
    fixture_sha256: str = "abc123",
    skip_render: bool = False,
    warmup: int = 1,
    iterations: int = 3,
    phase_samples: dict[str, list[float]] | None = None,
    phase_samples_ns: dict[str, list[int]] | None = None,
) -> dict:
    phases = {}
    for name, val in phase_medians.items():
        samples = (
            list(phase_samples[name])
            if phase_samples and name in phase_samples
            else [val] * iterations
        )
        entry: dict = {
            "samples_ms": samples,
            "min_ms": min(samples) if samples else val,
            "median_ms": val,
            "mean_ms": val,
            "p95_ms": max(samples) if samples else val,
            "max_ms": max(samples) if samples else val,
        }
        if phase_samples_ns and name in phase_samples_ns:
            entry["samples_ns"] = list(phase_samples_ns[name])
        phases[name] = entry
    return {
        "schema_version": 1,
        "cases": {
            label: {
                "schema_version": 1,
                "passed": True,
                "fixture_label": label,
                "fixture_sha256": fixture_sha256,
                "skip_render": skip_render,
                "field_count": 500,
                "script_count": 1,
                "calculation_count": 150,
                "iterations": iterations,
                "warmup": warmup,
                "phase_order": list(phase_medians.keys()),
                "phases": phases,
            }
        },
    }


def _make_workflow_report(
    label: str,
    phase_medians: dict[str, float],
    *,
    fixture_sha256: str = "abc123",
    skip_render: bool = False,
    warmup: int = 1,
    iterations: int = 3,
) -> dict:
    """Build a valid report containing all 10 workflow components summing to total_workflow."""
    full: dict[str, float] = {comp: 0.0 for comp in ALL_WORKFLOW_COMPONENTS}
    provided_sum = Decimal(0)
    for k, v in phase_medians.items():
        if k in full:
            full[k] = v
            provided_sum += Decimal(str(v))
    if "total_workflow" in phase_medians:
        total_dec = Decimal(str(phase_medians["total_workflow"]))
        remainder = total_dec - provided_sum
        if remainder < 0:
            raise ValueError(f"Component sum {provided_sum} exceeds total_workflow {total_dec}")
        # Put remainder into an unspecified component (preferring save_pdf)
        target = "save_pdf" if "save_pdf" not in phase_medians else next(
            c for c in ALL_WORKFLOW_COMPONENTS if c not in phase_medians
        )
        full[target] = float(remainder)
        full["total_workflow"] = phase_medians["total_workflow"]
    for k, v in phase_medians.items():
        if k not in full:
            full[k] = v
    return _make_report(
        label,
        full,
        fixture_sha256=fixture_sha256,
        skip_render=skip_render,
        warmup=warmup,
        iterations=iterations,
    )


class PerfApparatusTests(unittest.TestCase):
    def test_compare_reports_computes_exact_improvement_and_speedup(self) -> None:
        base = _make_workflow_report("2014", {"edit_calculate": 100.0, "total_workflow": 1000.0})
        cand = _make_workflow_report("2014", {"edit_calculate": 15.0, "total_workflow": 180.0})
        diff = perf.compare_reports(base, cand)
        rows = {r["phase"]: r for r in diff["fixtures"]["2014"]["rows"]}
        self.assertEqual(rows["edit_calculate"]["improvement_pct"], 85.0)
        self.assertAlmostEqual(rows["edit_calculate"]["speedup"], 6.67, places=2)
        self.assertEqual(rows["total_workflow"]["improvement_pct"], 82.0)
        self.assertAlmostEqual(rows["total_workflow"]["speedup"], 5.56, places=2)

    def test_compare_cli_gates_min_improvement_and_regressions(self) -> None:
        base = _make_workflow_report(
            "synthetic", {"edit_calculate": 100.0, "total_workflow": 1000.0}
        )
        good = _make_workflow_report(
            "synthetic", {"edit_calculate": 18.0, "total_workflow": 180.0}
        )
        weak = _make_workflow_report(
            "synthetic", {"edit_calculate": 50.0, "total_workflow": 500.0}
        )
        regressed = _make_workflow_report(
            "synthetic", {"edit_calculate": 120.0, "total_workflow": 190.0}
        )

        with tempfile.TemporaryDirectory() as tmp:
            p_base = Path(tmp) / "base.json"
            p_good = Path(tmp) / "good.json"
            p_weak = Path(tmp) / "weak.json"
            p_reg = Path(tmp) / "reg.json"
            p_base.write_text(json.dumps(base), encoding="utf-8")
            p_good.write_text(json.dumps(good), encoding="utf-8")
            p_weak.write_text(json.dumps(weak), encoding="utf-8")
            p_reg.write_text(json.dumps(regressed), encoding="utf-8")

            self.assertEqual(
                perf.main(["compare", str(p_base), str(p_good), "--min-improvement-pct", "80"]),
                0,
            )
            self.assertEqual(
                perf.main(["compare", str(p_base), str(p_weak), "--min-improvement-pct", "80"]),
                1,
            )
            self.assertEqual(
                perf.main(
                    [
                        "compare",
                        str(p_base),
                        str(p_reg),
                        "--min-improvement-pct",
                        "80",
                        "--max-regression-pct",
                        "5",
                    ]
                ),
                1,
            )

    def test_format_tables_include_all_phases(self) -> None:
        base = _make_workflow_report("synthetic", {"pdf_open": 10.0, "total_workflow": 100.0})
        cand = _make_workflow_report("synthetic", {"pdf_open": 2.0, "total_workflow": 18.0})
        run_table = perf.format_run_table(base)
        self.assertIn("pdf_open", run_table)
        self.assertIn("total_workflow", run_table)
        cmp_table = perf.format_comparison_table(perf.compare_reports(base, cand))
        self.assertIn("+82.00%", cmp_table)
        self.assertIn("5.56x", cmp_table)

    def test_compare_rejects_incomparable_workloads_and_unrounded_rounding_cheat(self) -> None:
        base = _make_workflow_report("2014", {"edit_calculate": 100.0, "total_workflow": 1000.0})
        base["cases"]["2024"] = _make_workflow_report(
            "2024", {"edit_calculate": 100.0, "total_workflow": 1000.0}
        )["cases"]["2024"]

        # Missing fixture in candidate must fail
        cand_missing_fixture = _make_workflow_report(
            "2014", {"edit_calculate": 10.0, "total_workflow": 100.0}
        )
        with self.assertRaises(ValueError):
            perf.compare_reports(base, cand_missing_fixture)

        # Missing phase in candidate must fail
        single_base = _make_workflow_report(
            "2014", {"edit_calculate": 100.0, "total_workflow": 1000.0}
        )
        cand_missing_phase = _make_report("2014", {"total_workflow": 100.0})
        with self.assertRaises(ValueError):
            perf.compare_reports(single_base, cand_missing_phase)

        # Mismatched fixture_sha256 must fail
        cand_bad_sha = _make_workflow_report(
            "2014",
            {"edit_calculate": 10.0, "total_workflow": 100.0},
            fixture_sha256="different",
        )
        with self.assertRaises(ValueError):
            perf.compare_reports(single_base, cand_bad_sha)

        # Mismatched skip_render must fail
        cand_skip_render = _make_workflow_report(
            "2014",
            {"edit_calculate": 10.0, "total_workflow": 100.0},
            skip_render=True,
        )
        with self.assertRaises(ValueError):
            perf.compare_reports(single_base, cand_skip_render)

        # Non-boolean skip_render must fail even if falsy
        cand_str_skip = _make_workflow_report(
            "2014", {"edit_calculate": 10.0, "total_workflow": 100.0}
        )
        cand_str_skip["cases"]["2014"]["skip_render"] = "false"
        with self.assertRaises(ValueError):
            perf.compare_reports(single_base, cand_str_skip)

        cand_int_skip = _make_workflow_report(
            "2014", {"edit_calculate": 10.0, "total_workflow": 100.0}
        )
        cand_int_skip["cases"]["2014"]["skip_render"] = 0
        with self.assertRaises(ValueError):
            perf.compare_reports(single_base, cand_int_skip)

        # Non-finite measurement must fail
        cand_nan = _make_workflow_report(
            "2014", {"edit_calculate": 10.0, "total_workflow": 100.0}
        )
        cand_nan["cases"]["2014"]["phases"]["edit_calculate"]["samples_ms"] = [float("nan")] * 3
        with self.assertRaises(ValueError):
            perf.compare_reports(single_base, cand_nan)

        # Unrounded 79.996% must NOT pass an 80% gate even though it rounds to 80.00%
        cand_just_under = _make_workflow_report(
            "2014", {"edit_calculate": 10.0, "total_workflow": 200.04}
        )
        with tempfile.TemporaryDirectory() as tmp:
            p_base = Path(tmp) / "base.json"
            p_cand = Path(tmp) / "cand.json"
            p_base.write_text(json.dumps(single_base), encoding="utf-8")
            p_cand.write_text(json.dumps(cand_just_under), encoding="utf-8")
            self.assertEqual(
                perf.main(["compare", str(p_base), str(p_cand), "--min-improvement-pct", "80"]),
                1,
            )

        # Extra candidate fixture must fail
        cand_extra_fixture = _make_workflow_report(
            "2014", {"edit_calculate": 10.0, "total_workflow": 100.0}
        )
        cand_extra_fixture["cases"]["2024"] = _make_workflow_report(
            "2024", {"edit_calculate": 10.0, "total_workflow": 100.0}
        )["cases"]["2024"]
        with self.assertRaises(ValueError):
            perf.compare_reports(single_base, cand_extra_fixture)

        # Missing fixture_sha256 must fail
        cand_no_sha = _make_workflow_report(
            "2014", {"edit_calculate": 10.0, "total_workflow": 100.0}
        )
        del cand_no_sha["cases"]["2014"]["fixture_sha256"]
        with self.assertRaises(ValueError):
            perf.compare_reports(single_base, cand_no_sha)

        # Failed report (passed=False) must fail
        cand_failed = _make_workflow_report(
            "2014", {"edit_calculate": 10.0, "total_workflow": 100.0}
        )
        cand_failed["cases"]["2014"]["passed"] = False
        with self.assertRaises(ValueError):
            perf.compare_reports(single_base, cand_failed)

        # Incomplete baseline phase_order must fail even when phases map has all keys
        truncated_order_base = _make_workflow_report(
            "2014", {"edit_calculate": 100.0, "total_workflow": 1000.0}
        )
        truncated_order_base["cases"]["2014"]["phase_order"] = ["total_workflow"]
        cand_slow_edit = _make_workflow_report(
            "2014", {"edit_calculate": 500.0, "total_workflow": 600.0}
        )
        with self.assertRaises(ValueError):
            perf.compare_reports(truncated_order_base, cand_slow_edit)

        cand_missing_edit = _make_report("2014", {"total_workflow": 100.0})
        with self.assertRaises(ValueError):
            perf.compare_reports(truncated_order_base, cand_missing_edit)

        dup_order_base = _make_workflow_report(
            "2014", {"edit_calculate": 100.0, "total_workflow": 1000.0}
        )
        dup_order_base["cases"]["2014"]["phase_order"] = [
            "total_workflow",
            "total_workflow",
        ]
        with self.assertRaises(ValueError):
            perf.compare_reports(dup_order_base, cand_slow_edit)

        # Incomplete baseline phase list must fail
        bad_base = _make_report("2014", {"total_workflow": 1000.0})
        bad_base["cases"]["2014"]["phase_order"] = ["edit_calculate", "total_workflow"]
        with self.assertRaises(ValueError):
            perf.compare_reports(bad_base, single_base)

        # Zero baseline followed by positive candidate must fail regression gate
        # and emit strictly valid JSON (no -Infinity / NaN) when --json-out is used.
        zero_base = _make_workflow_report("2014", {"render_page": 0.0, "total_workflow": 1000.0})
        zero_cand = _make_workflow_report("2014", {"render_page": 5.0, "total_workflow": 100.0})
        with tempfile.TemporaryDirectory() as tmp:
            p_base = Path(tmp) / "zb.json"
            p_cand = Path(tmp) / "zc.json"
            p_out = Path(tmp) / "diff.json"
            p_base.write_text(json.dumps(zero_base), encoding="utf-8")
            p_cand.write_text(json.dumps(zero_cand), encoding="utf-8")
            self.assertEqual(
                perf.main(
                    [
                        "compare",
                        str(p_base),
                        str(p_cand),
                        "--max-regression-pct",
                        "5",
                        "--json-out",
                        str(p_out),
                    ]
                ),
                1,
            )
            raw_json = p_out.read_text(encoding="utf-8")
            self.assertNotIn("Infinity", raw_json)
            self.assertNotIn("NaN", raw_json)
            parsed = json.loads(raw_json)
            row = next(
                r for r in parsed["fixtures"]["2014"]["rows"] if r["phase"] == "render_page"
            )
            self.assertTrue(row["zero_baseline_regression"])
            self.assertIsNone(row["improvement_pct_exact"])
            self.assertIsNone(row["improvement_pct"])
            # Also fails --min-improvement-pct when gating on the zero-baseline phase
            self.assertEqual(
                perf.main(
                    [
                        "compare",
                        str(p_base),
                        str(p_cand),
                        "--gate-phase",
                        "render_page",
                        "--min-improvement-pct",
                        "1",
                    ]
                ),
                1,
            )

    def test_write_exclusive_refuses_existing_file(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            existing = Path(tmp) / "original.pdf"
            existing.write_text("protected", encoding="utf-8")
            with self.assertRaises(FileExistsError):
                perf._write_exclusive(existing, "{}")
            self.assertEqual(existing.read_text(encoding="utf-8"), "protected")

    def test_exact_boundary_regression_and_nonfinite_thresholds(self) -> None:
        base = _make_workflow_report("2014", {"edit_calculate": 1.0, "total_workflow": 100.0})
        cand_exact_5pct = _make_workflow_report(
            "2014", {"edit_calculate": 1.05, "total_workflow": 100.0}
        )
        cand_over_5pct = _make_workflow_report(
            "2014", {"edit_calculate": 1.051, "total_workflow": 100.0}
        )
        with tempfile.TemporaryDirectory() as tmp:
            p_base = Path(tmp) / "base.json"
            p_exact = Path(tmp) / "exact.json"
            p_over = Path(tmp) / "over.json"
            p_base.write_text(json.dumps(base), encoding="utf-8")
            p_exact.write_text(json.dumps(cand_exact_5pct), encoding="utf-8")
            p_over.write_text(json.dumps(cand_over_5pct), encoding="utf-8")
            # 1.000 -> 1.050 ms is exactly 5.0% regression and must pass --max-regression-pct 5
            self.assertEqual(
                perf.main(["compare", str(p_base), str(p_exact), "--max-regression-pct", "5"]),
                0,
            )
            # 1.000 -> 1.051 ms exceeds 5.0% regression and must fail
            self.assertEqual(
                perf.main(["compare", str(p_base), str(p_over), "--max-regression-pct", "5"]),
                1,
            )
            # Non-finite thresholds must be rejected by argument parsing
            for bad_val in ("nan", "inf", "-inf"):
                for flag in ("--min-improvement-pct", "--max-regression-pct"):
                    with self.assertRaises(SystemExit) as ctx:
                        perf.main(["compare", str(p_base), str(p_over), flag, bad_val])
                    self.assertNotEqual(ctx.exception.code, 0)

    def test_compare_rejects_mismatched_or_missing_warmup(self) -> None:
        cold_base = _make_workflow_report(
            "2014", {"edit_calculate": 100.0, "total_workflow": 1000.0}, warmup=0
        )
        warm_cand = _make_workflow_report(
            "2014", {"edit_calculate": 10.0, "total_workflow": 100.0}, warmup=1
        )
        with self.assertRaises(ValueError):
            perf.compare_reports(cold_base, warm_cand)

        missing_warmup = _make_workflow_report(
            "2014", {"edit_calculate": 10.0, "total_workflow": 100.0}, warmup=1
        )
        del missing_warmup["cases"]["2014"]["warmup"]
        with self.assertRaises(ValueError):
            perf.compare_reports(warm_cand, missing_warmup)

        one_iter_base = _make_workflow_report(
            "2014", {"edit_calculate": 10.0, "total_workflow": 100.0}, warmup=0, iterations=1
        )
        three_iter_cand = _make_workflow_report(
            "2014", {"edit_calculate": 1.0, "total_workflow": 10.0}, warmup=0, iterations=3
        )
        with self.assertRaises(ValueError):
            perf.compare_reports(one_iter_base, three_iter_cand)

        missing_iters = _make_workflow_report(
            "2014", {"edit_calculate": 1.0, "total_workflow": 10.0}, warmup=0, iterations=1
        )
        del missing_iters["cases"]["2014"]["iterations"]
        with self.assertRaises(ValueError):
            perf.compare_reports(one_iter_base, missing_iters)

        mismatched_samples = _make_workflow_report(
            "2014", {"edit_calculate": 1.0, "total_workflow": 10.0}, warmup=0, iterations=3
        )
        mismatched_samples["cases"]["2014"]["phases"]["edit_calculate"]["samples_ms"] = [1.0]
        with self.assertRaises(ValueError):
            perf.compare_reports(three_iter_cand, mismatched_samples)

        # Contradictory aggregate vs samples must fail
        contradictory = _make_workflow_report(
            "2014", {"edit_calculate": 10.0, "total_workflow": 10.0}, warmup=0, iterations=3
        )
        contradictory["cases"]["2014"]["phases"]["edit_calculate"]["samples_ms"] = [
            200.0,
            200.0,
            200.0,
        ]
        with self.assertRaises(ValueError):
            perf.compare_reports(three_iter_cand, contradictory)

        # Booleans and numeric strings in samples_ms must be rejected
        bool_samples = _make_workflow_report(
            "2014", {"edit_calculate": 1.0, "total_workflow": 10.0}, warmup=0, iterations=3
        )
        bool_samples["cases"]["2014"]["phases"]["edit_calculate"]["samples_ms"] = [
            True,
            True,
            True,
        ]
        with self.assertRaises(ValueError):
            perf.compare_reports(three_iter_cand, bool_samples)

        str_samples = _make_workflow_report(
            "2014", {"edit_calculate": 1.0, "total_workflow": 10.0}, warmup=0, iterations=3
        )
        str_samples["cases"]["2014"]["phases"]["edit_calculate"]["samples_ms"] = [
            "1.0",
            "1.0",
            "1.0",
        ]
        with self.assertRaises(ValueError):
            perf.compare_reports(three_iter_cand, str_samples)

    def test_exact_80pct_gate_for_even_median_and_mean(self) -> None:
        # Even-count median: [0.6, 0.7] -> 0.65 vs [0.12, 0.14] -> 0.13 (exact 80%)
        even_base = _make_workflow_report("2014", {"total_workflow": 0.65}, iterations=2)
        even_base["cases"]["2014"]["phases"]["save_pdf"]["samples_ms"] = [0.6, 0.7]
        even_base["cases"]["2014"]["phases"]["total_workflow"]["samples_ms"] = [0.6, 0.7]
        even_cand = _make_workflow_report("2014", {"total_workflow": 0.13}, iterations=2)
        even_cand["cases"]["2014"]["phases"]["save_pdf"]["samples_ms"] = [0.12, 0.14]
        even_cand["cases"]["2014"]["phases"]["total_workflow"]["samples_ms"] = [0.12, 0.14]

        # Mean: [0.1, 0.2, 0.3] -> 0.2 vs [0.02, 0.04, 0.06] -> 0.04 (exact 80%)
        mean_base = _make_workflow_report("2014", {"total_workflow": 0.2}, iterations=3)
        mean_base["cases"]["2014"]["phases"]["save_pdf"]["samples_ms"] = [0.1, 0.2, 0.3]
        mean_base["cases"]["2014"]["phases"]["total_workflow"]["samples_ms"] = [0.1, 0.2, 0.3]
        mean_cand = _make_workflow_report("2014", {"total_workflow": 0.04}, iterations=3)
        mean_cand["cases"]["2014"]["phases"]["save_pdf"]["samples_ms"] = [0.02, 0.04, 0.06]
        mean_cand["cases"]["2014"]["phases"]["total_workflow"]["samples_ms"] = [0.02, 0.04, 0.06]

        with tempfile.TemporaryDirectory() as tmp:
            eb, ec = Path(tmp) / "eb.json", Path(tmp) / "ec.json"
            mb, mc = Path(tmp) / "mb.json", Path(tmp) / "mc.json"
            eb.write_text(json.dumps(even_base), encoding="utf-8")
            ec.write_text(json.dumps(even_cand), encoding="utf-8")
            mb.write_text(json.dumps(mean_base), encoding="utf-8")
            mc.write_text(json.dumps(mean_cand), encoding="utf-8")
            self.assertEqual(
                perf.main(["compare", str(eb), str(ec), "--metric", "median_ms", "--min-improvement-pct", "80"]),
                0,
            )
            self.assertEqual(
                perf.main(["compare", str(mb), str(mc), "--metric", "mean_ms", "--min-improvement-pct", "80"]),
                0,
            )
            # High-precision Decimal threshold above 80% must NOT be rounded down to float 80.0
            self.assertEqual(
                perf.main(
                    [
                        "compare",
                        str(eb),
                        str(ec),
                        "--metric",
                        "median_ms",
                        "--min-improvement-pct",
                        "80.000000000000001",
                    ]
                ),
                1,
            )

        # Integer nanosecond samples_ns avoid binary float drift (5,025,000 ns vs 1,005,000 ns = exact 80%)
        ns_base = _make_workflow_report("2014", {"total_workflow": 5.025}, iterations=1)
        for comp in ALL_WORKFLOW_COMPONENTS:
            ns_base["cases"]["2014"]["phases"][comp]["samples_ns"] = (
                [5_025_000] if comp == "save_pdf" else [0]
            )
        ns_base["cases"]["2014"]["phases"]["total_workflow"]["samples_ns"] = [5_025_000]
        ns_cand = _make_workflow_report("2014", {"total_workflow": 1.0050000000000001}, iterations=1)
        for comp in ALL_WORKFLOW_COMPONENTS:
            ns_cand["cases"]["2014"]["phases"][comp]["samples_ns"] = (
                [1_005_000] if comp == "save_pdf" else [0]
            )
        ns_cand["cases"]["2014"]["phases"]["total_workflow"]["samples_ns"] = [1_005_000]
        with tempfile.TemporaryDirectory() as tmp:
            nb, nc = Path(tmp) / "nb.json", Path(tmp) / "nc.json"
            nb.write_text(json.dumps(ns_base), encoding="utf-8")
            nc.write_text(json.dumps(ns_cand), encoding="utf-8")
            self.assertEqual(
                perf.main(["compare", str(nb), str(nc), "--metric", "median_ms", "--min-improvement-pct", "80"]),
                0,
            )

    def test_compare_rejects_contradictory_derived_workflow_totals(self) -> None:
        components = {
            "pdf_open": 10.0,
            "runtime_init": 20.0,
            "startup_advance": 5.0,
            "edit_simple": 2.0,
            "edit_calculate": 3.0,
            "heavy_workflow": 10.0,
            "snapshot": 4.0,
            "project": 6.0,
            "render_page": 15.0,
            "save_pdf": 25.0,
            "interactive_loop": 28.0,  # 3 + 4 + 6 + 15
            "total_workflow": 100.0,   # sum of all 10 components
        }
        base = _make_report("2014", components, iterations=3)
        tampered = _make_report("2014", {**components, "total_workflow": 1.0}, iterations=3)
        with self.assertRaises(ValueError):
            perf.compare_reports(base, tampered)

        tampered_loop = _make_report("2014", {**components, "interactive_loop": 1.0}, iterations=3)
        with self.assertRaises(ValueError):
            perf.compare_reports(base, tampered_loop)

        # Sub-microsecond discrepancy (200.000001 vs 200.0) must also fail exact derived-sum check
        sub_us_base = _make_report(
            "2014",
            {
                "pdf_open": 100.0,
                "runtime_init": 200.0,
                "startup_advance": 50.0,
                "edit_simple": 20.0,
                "edit_calculate": 30.0,
                "heavy_workflow": 100.0,
                "snapshot": 40.0,
                "project": 60.0,
                "render_page": 150.0,
                "save_pdf": 250.0,
                "interactive_loop": 280.0,
                "total_workflow": 1000.0,
            },
            iterations=1,
        )
        sub_us_cand = _make_report(
            "2014",
            {
                "pdf_open": 20.000001,
                "runtime_init": 40.0,
                "startup_advance": 10.0,
                "edit_simple": 4.0,
                "edit_calculate": 6.0,
                "heavy_workflow": 20.0,
                "snapshot": 8.0,
                "project": 12.0,
                "render_page": 30.0,
                "save_pdf": 50.0,
                "interactive_loop": 56.0,
                "total_workflow": 200.0,
            },
            iterations=1,
        )
        with self.assertRaises(ValueError):
            perf.compare_reports(sub_us_base, sub_us_cand)

        # Omitting a component phase while keeping total_workflow must also fail
        missing_comp_base = {k: v for k, v in components.items() if k != "save_pdf"}
        missing_comp_cand = {k: v for k, v in components.items() if k != "save_pdf"}
        with self.assertRaises(ValueError):
            perf.compare_reports(
                _make_report("2014", missing_comp_base, iterations=1),
                _make_report("2014", missing_comp_cand, iterations=1),
            )

    def test_run_rejects_duplicate_fixture_selections(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake_bin = Path(tmp) / "mpmb-reader"
            fake_bin.write_text("", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "Duplicate --fixture"):
                perf.main(
                    [
                        "run",
                        "--binary",
                        str(fake_bin),
                        "--fixture",
                        "synthetic",
                        "--fixture",
                        "synthetic",
                    ]
                )


if __name__ == "__main__":
    unittest.main()
