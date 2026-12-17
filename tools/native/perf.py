#!/usr/bin/env python3
"""Reproducible performance testing apparatus for mpmb-reader.

Runs phase-level benchmarks against local MPMB fixtures (2014/2024) or a
deterministic synthetic PDF, stores reports under gitignored output/testing/,
and compares baseline vs candidate runs with regression/target gating.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import shutil
import subprocess
import sys
import time
from decimal import Decimal, InvalidOperation
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
BINARY_NAME = "mpmb-reader.exe" if sys.platform == "win32" else "mpmb-reader"

DERIVED_PHASE_COMPONENTS: dict[str, tuple[str, ...]] = {
    "interactive_loop": ("edit_calculate", "snapshot", "project", "render_page"),
    "total_workflow": (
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
    ),
}


def _finite_decimal(value: str) -> Decimal:
    try:
        parsed = Decimal(value)
    except InvalidOperation as exc:
        raise argparse.ArgumentTypeError(f"Expected a finite decimal number, got {value!r}") from exc
    if not parsed.is_finite():
        raise argparse.ArgumentTypeError(f"Expected a finite decimal number, got {value!r}")
    return parsed


def _compute_phase_metric_decimal(samples: list[Decimal], metric: str) -> tuple[Decimal, Decimal]:
    """Return (numerator, denominator) exact Decimal pair for the metric."""
    ordered = sorted(samples)
    n = len(ordered)
    if metric == "min_ms":
        return ordered[0], Decimal(1)
    if metric == "max_ms":
        return ordered[-1], Decimal(1)
    if metric == "median_ms":
        if n % 2 == 1:
            return ordered[n // 2], Decimal(1)
        return ordered[n // 2 - 1] + ordered[n // 2], Decimal(2)
    if metric == "mean_ms":
        return sum(ordered, Decimal(0)), Decimal(n)
    if metric == "p95_ms":
        idx = min(max(math.ceil(n * 0.95) - 1, 0), n - 1)
        return ordered[idx], Decimal(1)
    raise ValueError(f"Unsupported metric '{metric}'")


def _strict_finite_number(value: Any, label: str) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ValueError(f"Expected numeric value for {label}, got {type(value).__name__}: {value!r}")
    val = float(value)
    if not math.isfinite(val) or val < 0.0:
        raise ValueError(f"Non-finite or negative measurement for {label}: {val}")
    return val


def resolve_fixture_pdf(fixture: str, root: Path = ROOT) -> Path:
    fixtures_path = root / "docs" / "fixtures.json"
    entries = json.loads(fixtures_path.read_text(encoding="utf-8"))
    tag = f"_{fixture}_"
    match = next((item for item in entries if tag in item["file"]), None)
    if match is None:
        raise ValueError(f"Unknown fixture '{fixture}' in {fixtures_path}")
    pdf_path = root / "Testing" / match["file"]
    if not pdf_path.exists():
        raise FileNotFoundError(
            f"Fixture PDF not found at {pdf_path}. Paid MPMB PDFs stay local and gitignored; "
            "use --fixture synthetic for CI or machines without local fixtures."
        )
    actual_sha = hashlib.sha256(pdf_path.read_bytes()).hexdigest()
    if actual_sha != match["sha256"]:
        raise ValueError(
            f"Fixture integrity mismatch for {pdf_path}: got {actual_sha}, expected {match['sha256']}"
        )
    return pdf_path


def git_rev(root: Path = ROOT) -> str:
    try:
        proc = subprocess.run(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=root,
            capture_output=True,
            text=True,
            check=True,
            timeout=10,
        )
        return proc.stdout.strip()
    except Exception:
        return "unknown"


def _write_exclusive(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.exists():
        raise FileExistsError(f"Refusing to overwrite existing file: {path}")
    tmp = path.parent / f".{path.name}.mpmb-tmp-{os.getpid()}-{time.time_ns()}"
    try:
        with tmp.open("x", encoding="utf-8") as fh:
            fh.write(text)
            fh.flush()
            os.fsync(fh.fileno())
        os.link(tmp, path)
    finally:
        try:
            tmp.unlink()
        except FileNotFoundError:
            pass


def compare_reports(
    baseline: dict[str, Any],
    candidate: dict[str, Any],
    metric: str = "median_ms",
) -> dict[str, Any]:
    """Compare two benchmark suite reports (multi-fixture or single-fixture)."""
    base_cases = _extract_cases(baseline)
    cand_cases = _extract_cases(candidate)
    if not base_cases:
        raise ValueError("Baseline report contains no fixtures")
    missing_fixtures = [name for name in base_cases if name not in cand_cases]
    extra_fixtures = [name for name in cand_cases if name not in base_cases]
    if missing_fixtures or extra_fixtures:
        raise ValueError(
            f"Fixture set mismatch: missing={missing_fixtures}, extra={extra_fixtures}"
        )
    shared_fixtures = list(base_cases.keys())

    fixture_diffs: dict[str, Any] = {}
    for fixture in shared_fixtures:
        b_report = base_cases[fixture]
        c_report = cand_cases[fixture]
        if b_report.get("passed") is not True or c_report.get("passed") is not True:
            raise ValueError(
                f"Cannot compare failed benchmark report for '{fixture}': "
                f"baseline.passed={b_report.get('passed')}, candidate.passed={c_report.get('passed')}"
            )
        b_sha = b_report.get("fixture_sha256")
        c_sha = c_report.get("fixture_sha256")
        if not isinstance(b_sha, str) or not b_sha or not isinstance(c_sha, str) or not c_sha:
            raise ValueError(f"Missing mandatory fixture_sha256 metadata for '{fixture}'")
        if b_sha != c_sha:
            raise ValueError(
                f"Incomparable fixture_sha256 for '{fixture}': baseline={b_sha}, candidate={c_sha}"
            )
        b_skip = b_report.get("skip_render")
        c_skip = c_report.get("skip_render")
        if not isinstance(b_skip, bool) or not isinstance(c_skip, bool):
            raise ValueError(
                f"Missing or non-boolean skip_render metadata for '{fixture}': "
                f"baseline={b_skip!r}, candidate={c_skip!r}"
            )
        if b_skip != c_skip:
            raise ValueError(
                f"Incomparable skip_render setting for '{fixture}': "
                f"baseline={b_skip}, candidate={c_skip}"
            )
        b_warmup = b_report.get("warmup")
        c_warmup = c_report.get("warmup")
        if (
            not isinstance(b_warmup, int)
            or isinstance(b_warmup, bool)
            or not isinstance(c_warmup, int)
            or isinstance(c_warmup, bool)
            or b_warmup < 0
            or c_warmup < 0
        ):
            raise ValueError(
                f"Missing or invalid warmup metadata for '{fixture}': "
                f"baseline={b_warmup!r}, candidate={c_warmup!r}"
            )
        if b_warmup != c_warmup:
            raise ValueError(
                f"Incomparable warmup setting for '{fixture}': "
                f"baseline={b_warmup}, candidate={c_warmup}"
            )
        b_iters = b_report.get("iterations")
        c_iters = c_report.get("iterations")
        if (
            not isinstance(b_iters, int)
            or isinstance(b_iters, bool)
            or not isinstance(c_iters, int)
            or isinstance(c_iters, bool)
            or b_iters < 1
            or c_iters < 1
        ):
            raise ValueError(
                f"Missing or invalid iterations metadata for '{fixture}': "
                f"baseline={b_iters!r}, candidate={c_iters!r}"
            )
        if b_iters != c_iters:
            raise ValueError(
                f"Incomparable iterations setting for '{fixture}': "
                f"baseline={b_iters}, candidate={c_iters}"
            )
        b_phases = b_report["phases"]
        c_phases = c_report["phases"]
        if not isinstance(b_phases, dict) or not isinstance(c_phases, dict) or not b_phases:
            raise ValueError(f"Empty or invalid phase map for '{fixture}'")
        b_keys = set(b_phases.keys())
        c_keys = set(c_phases.keys())
        if b_keys != c_keys:
            missing_in_cand = sorted(b_keys - c_keys)
            extra_in_cand = sorted(c_keys - b_keys)
            raise ValueError(
                f"Phase set mismatch for '{fixture}': missing_in_cand={missing_in_cand}, "
                f"extra_in_cand={extra_in_cand}"
            )
        for side_name, report in (("Baseline", b_report), ("Candidate", c_report)):
            side_order = report.get("phase_order")
            if side_order is not None:
                if (
                    not isinstance(side_order, list)
                    or len(side_order) != len(b_keys)
                    or len(set(side_order)) != len(side_order)
                    or set(side_order) != b_keys
                ):
                    raise ValueError(
                        f"{side_name} phase_order for '{fixture}' must list every phase exactly once"
                    )
        raw_order = b_report.get("phase_order")
        order = raw_order if raw_order is not None else list(b_phases.keys())
        rows: list[dict[str, Any]] = []
        side_dec_samples: dict[str, dict[str, list[Decimal]]] = {"Baseline": {}, "Candidate": {}}
        side_ns_samples: dict[str, dict[str, list[int] | None]] = {"Baseline": {}, "Candidate": {}}
        for phase in order:
            computed_rats: dict[str, tuple[Decimal, Decimal]] = {}
            for side_name, phase_map in (("Baseline", b_phases), ("Candidate", c_phases)):
                samples = phase_map[phase].get("samples_ms")
                if not isinstance(samples, list) or len(samples) != b_iters:
                    raise ValueError(
                        f"{side_name} phase '{phase}' for '{fixture}' has "
                        f"{len(samples) if isinstance(samples, list) else type(samples).__name__} "
                        f"samples, expected {b_iters}"
                    )
                numeric_samples = [
                    _strict_finite_number(sample, f"{side_name} '{fixture}' phase '{phase}' sample")
                    for sample in samples
                ]
                samples_ns = phase_map[phase].get("samples_ns")
                validated_ns: list[int] | None = None
                if samples_ns is not None:
                    if not isinstance(samples_ns, list) or len(samples_ns) != b_iters:
                        raise ValueError(
                            f"{side_name} phase '{phase}' for '{fixture}' has "
                            f"{len(samples_ns) if isinstance(samples_ns, list) else type(samples_ns).__name__} "
                            f"samples_ns, expected {b_iters}"
                        )
                    dec_samples: list[Decimal] = []
                    validated_ns = []
                    for idx, ns_val in enumerate(samples_ns):
                        if isinstance(ns_val, bool) or not isinstance(ns_val, int) or ns_val < 0:
                            raise ValueError(
                                f"Invalid samples_ns value in {side_name} '{fixture}' phase '{phase}': {ns_val!r}"
                            )
                        dec_ms = Decimal(ns_val) / Decimal(1_000_000)
                        if not math.isclose(
                            float(dec_ms), numeric_samples[idx], rel_tol=1e-9, abs_tol=1e-9
                        ):
                            raise ValueError(
                                f"Contradictory samples_ns vs samples_ms in {side_name.lower()} "
                                f"'{fixture}' phase '{phase}'[{idx}]: "
                                f"samples_ns={ns_val}, samples_ms={numeric_samples[idx]}"
                            )
                        dec_samples.append(dec_ms)
                        validated_ns.append(ns_val)
                else:
                    dec_samples = [Decimal(str(s)) for s in numeric_samples]
                side_dec_samples[side_name][phase] = dec_samples
                side_ns_samples[side_name][phase] = validated_ns
                reported = _strict_finite_number(
                    phase_map[phase].get(metric),
                    f"{side_name} '{fixture}' phase '{phase}' {metric}",
                )
                num, den = _compute_phase_metric_decimal(dec_samples, metric)
                computed = float(num / den)
                if not math.isclose(computed, reported, rel_tol=1e-9, abs_tol=1e-9):
                    raise ValueError(
                        f"Contradictory {side_name.lower()} aggregate for '{fixture}' phase '{phase}' "
                        f"{metric}: reported={reported}, computed_from_samples={computed}"
                    )
                computed_rats[side_name] = (num, den)
            b_num, b_den = computed_rats["Baseline"]
            c_num, c_den = computed_rats["Candidate"]
            b_val = float(b_num / b_den)
            c_val = float(c_num / c_den)
            zero_baseline_regression = False
            if b_num > 0:
                # Exact rational improvement: (b_num/b_den - c_num/c_den) / (b_num/b_den) * 100
                # Since b_den == c_den for matching iteration counts, this simplifies to (b_num - c_num) / b_num * 100.
                improvement_pct_exact: float | None = float(
                    (b_num * c_den - c_num * b_den) * Decimal(100) / (b_num * c_den)
                )
                speedup = b_val / c_val if c_num > 0 else float("inf")
            elif c_num == 0:
                improvement_pct_exact = 0.0
                speedup = 1.0
            else:
                improvement_pct_exact = None
                zero_baseline_regression = True
                speedup = 0.0
            rows.append(
                {
                    "phase": phase,
                    "baseline_ms": round(b_val, 3),
                    "candidate_ms": round(c_val, 3),
                    "baseline_ms_exact": b_val,
                    "candidate_ms_exact": c_val,
                    "baseline_num": str(b_num),
                    "baseline_den": str(b_den),
                    "candidate_num": str(c_num),
                    "candidate_den": str(c_den),
                    "delta_ms": round(c_val - b_val, 3),
                    "improvement_pct": round(improvement_pct_exact, 2)
                    if improvement_pct_exact is not None
                    else None,
                    "improvement_pct_exact": improvement_pct_exact,
                    "zero_baseline_regression": zero_baseline_regression,
                    "speedup": round(speedup, 2) if math.isfinite(speedup) else None,
                }
            )
        for side_name in ("Baseline", "Candidate"):
            dec_map = side_dec_samples[side_name]
            ns_map = side_ns_samples[side_name]
            for derived_phase, components in DERIVED_PHASE_COMPONENTS.items():
                if derived_phase not in dec_map:
                    continue
                missing_components = [c for c in components if c not in dec_map]
                if missing_components:
                    raise ValueError(
                        f"{side_name} includes derived phase '{derived_phase}' for '{fixture}' "
                        f"but is missing component phases: {missing_components}"
                    )
                derived_ns = ns_map.get(derived_phase)
                comp_ns = [ns_map.get(c) for c in components]
                if derived_ns is not None and all(c is not None for c in comp_ns):
                    for idx in range(b_iters):
                        expected_ns = sum(c[idx] for c in comp_ns if c is not None)
                        if derived_ns[idx] != expected_ns:
                            raise ValueError(
                                f"Contradictory {side_name.lower()} '{derived_phase}' sample[{idx}] "
                                f"for '{fixture}': {derived_ns[idx]} ns != component sum {expected_ns} ns"
                            )
                else:
                    for idx in range(b_iters):
                        expected_dec = sum((dec_map[c][idx] for c in components), Decimal(0))
                        actual_dec = dec_map[derived_phase][idx]
                        if actual_dec != expected_dec:
                            raise ValueError(
                                f"Contradictory {side_name.lower()} '{derived_phase}' sample[{idx}] "
                                f"for '{fixture}': {actual_dec} ms != component sum {expected_dec} ms"
                            )

        fixture_diffs[fixture] = {
            "metric": metric,
            "rows": rows,
        }

    return {
        "metric": metric,
        "fixtures": fixture_diffs,
    }


def _extract_cases(report: dict[str, Any]) -> dict[str, dict[str, Any]]:
    if "cases" in report and isinstance(report["cases"], dict):
        return report["cases"]
    if "phases" in report and "fixture_label" in report:
        return {str(report["fixture_label"]): report}
    raise ValueError("Unrecognized benchmark report JSON structure")


def format_run_table(suite_report: dict[str, Any], metric: str = "median_ms") -> str:
    lines: list[str] = []
    for fixture, case in suite_report["cases"].items():
        lines.append(
            f"=== Fixture: {fixture} ({case['field_count']} fields, "
            f"{case['calculation_count']} calcs, {case['iterations']} iters, {case['warmup']} warmup) ==="
        )
        lines.append(f"{'Phase':<20} {'Min (ms)':>10} {'Median (ms)':>12} {'Mean (ms)':>11} {'P95 (ms)':>10}")
        lines.append("-" * 67)
        order = case.get("phase_order") or list(case["phases"].keys())
        for phase in order:
            if phase not in case["phases"]:
                continue
            s = case["phases"][phase]
            lines.append(
                f"{phase:<20} {s['min_ms']:>10.2f} {s['median_ms']:>12.2f} {s['mean_ms']:>11.2f} {s['p95_ms']:>10.2f}"
            )
        lines.append("")
    return "\n".join(lines).rstrip()


def format_comparison_table(diff: dict[str, Any]) -> str:
    lines: list[str] = []
    for fixture, info in diff["fixtures"].items():
        lines.append(f"=== Comparison: {fixture} (metric: {info['metric']}) ===")
        lines.append(
            f"{'Phase':<20} {'Baseline (ms)':>14} {'Candidate (ms)':>15} {'Saved (%)':>11} {'Speedup':>9}"
        )
        lines.append("-" * 73)
        for row in info["rows"]:
            sp = f"{row['speedup']:.2f}x" if row["speedup"] is not None else "inf"
            pct = (
                f"{row['improvement_pct']:>+10.2f}%"
                if row["improvement_pct"] is not None
                else f"{'-inf%':>11}"
            )
            lines.append(
                f"{row['phase']:<20} {row['baseline_ms']:>14.2f} {row['candidate_ms']:>15.2f} "
                f"{pct} {sp:>9}"
            )
        lines.append("")
    return "\n".join(lines).rstrip()


def cmd_run(args: argparse.Namespace) -> int:
    binary = args.binary.resolve()
    if not binary.exists():
        raise FileNotFoundError(
            f"Binary not found at {binary}. Build first with: cargo build --release --locked"
        )
    fixtures = args.fixture or ["synthetic"]
    if len(fixtures) != len(set(fixtures)):
        seen: set[str] = set()
        dups = [f for f in fixtures if f in seen or seen.add(f)]
        raise ValueError(f"Duplicate --fixture selection(s): {dups}")
    run_dir = ROOT / "output" / "testing" / f"perf-{time.time_ns()}"
    run_dir.mkdir(parents=True, exist_ok=True)
    save_dir = run_dir / "saves"
    save_dir.mkdir(parents=True, exist_ok=True)
    input_dir = run_dir / "inputs"
    input_dir.mkdir(parents=True, exist_ok=True)

    cases: dict[str, Any] = {}
    for fixture in fixtures:
        out_json = run_dir / f"{fixture}-report.json"
        log_path = run_dir / f"{fixture}.log"
        cmd = [str(binary), "bench"]
        if fixture == "synthetic":
            cmd.append("--synthetic")
        else:
            pdf_path = resolve_fixture_pdf(fixture)
            # Always run against a unique disposable copy so originals under Testing/ are untouched.
            staged_pdf = input_dir / f"{fixture}-{pdf_path.name}"
            shutil.copy2(pdf_path, staged_pdf)
            cmd.append(str(staged_pdf))
        cmd.extend(
            [
                "--fixture-label",
                fixture,
                "--iterations",
                str(args.iterations),
                "--warmup",
                str(args.warmup),
                "--save-dir",
                str(save_dir),
                "--output",
                str(out_json),
            ]
        )
        if args.skip_render:
            cmd.append("--skip-render")

        with log_path.open("w", encoding="utf-8") as log_file:
            proc = subprocess.run(
                cmd,
                cwd=ROOT,
                stdout=log_file,
                stderr=log_file,
                timeout=args.timeout,
            )
        if proc.returncode != 0 or not out_json.exists():
            tail = log_path.read_text(encoding="utf-8", errors="replace")[-2000:]
            raise RuntimeError(
                f"Benchmark failed for fixture '{fixture}' (rc={proc.returncode}). Log tail:\n{tail}"
            )
        case_report = json.loads(out_json.read_text(encoding="utf-8"))
        if not case_report.get("passed"):
            raise RuntimeError(f"Benchmark reported passed=false for fixture '{fixture}'")
        cases[fixture] = case_report

    suite_report = {
        "schema_version": 1,
        "git_rev": git_rev(),
        "binary": str(binary),
        "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "timestamp_ns": time.time_ns(),
        "directory": str(run_dir),
        "cases": cases,
    }
    summary_path = run_dir / "summary.json"
    summary_text = json.dumps(suite_report, indent=2, allow_nan=False)
    summary_path.write_text(summary_text, encoding="utf-8")
    if args.save_baseline:
        _write_exclusive(args.save_baseline, summary_text)

    print(format_run_table(suite_report))
    print(f"Report: {summary_path}")
    return 0


def _meets_min_improvement(row: dict[str, Any], min_improvement_pct: Decimal | float) -> bool:
    if row.get("zero_baseline_regression") or row["improvement_pct_exact"] is None:
        return False
    b_num = Decimal(row["baseline_num"])
    b_den = Decimal(row["baseline_den"])
    c_num = Decimal(row["candidate_num"])
    c_den = Decimal(row["candidate_den"])
    threshold_dec = (
        min_improvement_pct
        if isinstance(min_improvement_pct, Decimal)
        else Decimal(str(min_improvement_pct))
    )
    if b_num == 0:
        return Decimal(0) >= threshold_dec
    return Decimal(100) * (b_num * c_den - c_num * b_den) >= threshold_dec * (b_num * c_den)


def cmd_compare(args: argparse.Namespace) -> int:
    min_imp: Decimal | None = None
    if args.min_improvement_pct is not None:
        min_imp = (
            args.min_improvement_pct
            if isinstance(args.min_improvement_pct, Decimal)
            else Decimal(str(args.min_improvement_pct))
        )
        if not min_imp.is_finite():
            raise ValueError(f"--min-improvement-pct must be finite, got {args.min_improvement_pct!r}")
    max_reg: Decimal | None = None
    if args.max_regression_pct is not None:
        max_reg = (
            args.max_regression_pct
            if isinstance(args.max_regression_pct, Decimal)
            else Decimal(str(args.max_regression_pct))
        )
        if not max_reg.is_finite():
            raise ValueError(f"--max-regression-pct must be finite, got {args.max_regression_pct!r}")
    baseline = json.loads(args.baseline.read_text(encoding="utf-8"))
    candidate = json.loads(args.candidate.read_text(encoding="utf-8"))
    diff = compare_reports(baseline, candidate, metric=args.metric)
    print(format_comparison_table(diff))
    if args.json_out:
        _write_exclusive(args.json_out, json.dumps(diff, indent=2, allow_nan=False))

    failures: list[str] = []
    if min_imp is not None:
        target_phase = args.gate_phase
        for fixture, info in diff["fixtures"].items():
            row = next((r for r in info["rows"] if r["phase"] == target_phase), None)
            if row is None:
                failures.append(f"{fixture}: missing phase '{target_phase}'")
            elif row.get("zero_baseline_regression") or row["improvement_pct_exact"] is None:
                failures.append(
                    f"{fixture} {target_phase}: zero baseline regressed to {row['candidate_ms']:.3f} ms "
                    f"(< target {min_imp:.2f}%)"
                )
            elif not _meets_min_improvement(row, min_imp):
                failures.append(
                    f"{fixture} {target_phase}: {row['improvement_pct_exact']:.4f}% < target {min_imp}%"
                )
    if max_reg is not None:
        for fixture, info in diff["fixtures"].items():
            for row in info["rows"]:
                if row.get("zero_baseline_regression") or row["improvement_pct_exact"] is None:
                    failures.append(
                        f"{fixture} {row['phase']}: regressed from 0.000 ms to {row['candidate_ms']:.3f} ms "
                        f"(limit {max_reg:.2f}%)"
                    )
                elif not _meets_min_improvement(row, -max_reg):
                    failures.append(
                        f"{fixture} {row['phase']}: regressed by {-row['improvement_pct_exact']:.4f}% "
                        f"(limit {max_reg}%)"
                    )
    if failures:
        print("\nGATE FAILED:", file=sys.stderr)
        for item in failures:
            print(f"  - {item}", file=sys.stderr)
        return 1
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    run_p = sub.add_parser("run", help="Run benchmarks and write a JSON report")
    run_p.add_argument(
        "--fixture",
        choices=["2014", "2024", "synthetic"],
        action="append",
        help="Fixture to benchmark (repeat for multiple; defaults to synthetic)",
    )
    run_p.add_argument(
        "--binary",
        type=Path,
        default=ROOT / "target" / "release" / BINARY_NAME,
        help=f"Path to mpmb-reader binary (default: target/release/{BINARY_NAME})",
    )
    run_p.add_argument("--iterations", type=int, default=3, help="Measured iterations (default: 3)")
    run_p.add_argument("--warmup", type=int, default=1, help="Warmup iterations (default: 1)")
    run_p.add_argument("--skip-render", action="store_true", help="Skip PDFium render phase")
    run_p.add_argument("--timeout", type=int, default=600, help="Per-fixture timeout in seconds")
    run_p.add_argument("--save-baseline", type=Path, help="Copy summary JSON to this path")
    run_p.set_defaults(func=cmd_run)

    cmp_p = sub.add_parser("compare", help="Compare baseline and candidate JSON reports")
    cmp_p.add_argument("baseline", type=Path, help="Baseline summary/report JSON")
    cmp_p.add_argument("candidate", type=Path, help="Candidate summary/report JSON")
    cmp_p.add_argument(
        "--metric",
        choices=["min_ms", "median_ms", "mean_ms", "p95_ms", "max_ms"],
        default="median_ms",
        help="Statistic to compare (default: median_ms)",
    )
    cmp_p.add_argument(
        "--gate-phase",
        default="total_workflow",
        help="Phase checked by --min-improvement-pct (default: total_workflow)",
    )
    cmp_p.add_argument(
        "--min-improvement-pct",
        type=_finite_decimal,
        default=None,
        help="Require at least this percent reduction on --gate-phase",
    )
    cmp_p.add_argument(
        "--max-regression-pct",
        type=_finite_decimal,
        default=None,
        help="Fail if any phase regresses by more than this percent",
    )
    cmp_p.add_argument("--json-out", type=Path, help="Optional path to write comparison JSON")
    cmp_p.set_defaults(func=cmd_compare)

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
