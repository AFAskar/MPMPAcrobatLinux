#!/usr/bin/env python3
"""Benchmark runner and comparator for mpmb-reader."""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import subprocess
import sys
import tempfile
import time
from decimal import Decimal, InvalidOperation
from fractions import Fraction
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
BINARY_NAME = "mpmb-reader.exe" if sys.platform == "win32" else "mpmb-reader"
SCHEMA_VERSION = 1
U64_MAX = (1 << 64) - 1
PHASES = (
    "pdf_open", "runtime_init", "startup_advance", "edit_simple", "edit_calculate",
    "ready", "snapshot", "project_for_render", "render_page", "save_pdf", "total_workflow",
)


def _non_negative_pct(value: str) -> Fraction:
    s = value.strip()
    if not s or len(s) > 32:
        raise argparse.ArgumentTypeError(f"threshold out of bounds: {value!r}")
    try:
        dec = Decimal(s)
    except InvalidOperation as exc:
        raise argparse.ArgumentTypeError(f"expected finite number, got {value!r}") from exc
    exp = dec.as_tuple().exponent
    if not isinstance(exp, int) or dec < 0 or not (-12 <= exp <= 9) or dec > Decimal("1e9"):
        raise argparse.ArgumentTypeError(f"threshold out of bounds: {value!r}")
    return Fraction(dec)


def _is_strict_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _write_new(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fh = path.open("x", encoding="utf-8")
    try:
        with fh:
            fh.write(text)
            fh.flush()
            os.fsync(fh.fileno())
    except BaseException:
        try:
            path.unlink()
        except OSError:
            pass
        raise


def resolve_fixture(fixture: str, root: Path | None = None) -> tuple[Path, str]:
    base = ROOT if root is None else root
    fixtures_path = base / "docs" / "fixtures.json"
    entries = json.loads(fixtures_path.read_text(encoding="utf-8"))
    match = next((item for item in entries if f"_{fixture}_" in item["file"]), None)
    if match is None:
        raise ValueError(f"unknown fixture '{fixture}' in {fixtures_path}")
    pdf_path = base / "Testing" / match["file"]
    if not pdf_path.exists():
        raise FileNotFoundError(
            f"fixture PDF not found at {pdf_path}; paid MPMB PDFs stay local (use --fixture synthetic)"
        )
    expected_sha = match.get("sha256")
    if not isinstance(expected_sha, str) or len(expected_sha) != 64:
        raise ValueError(f"invalid sha256 in {fixtures_path} for '{fixture}'")
    expected_sha = expected_sha.lower()
    actual_sha = hashlib.sha256(pdf_path.read_bytes()).hexdigest()
    if actual_sha != expected_sha:
        raise ValueError(f"fixture sha256 mismatch for {pdf_path}: got {actual_sha}, expected {expected_sha}")
    return pdf_path, expected_sha


def _extract_case_pairs(
    baseline: Any, candidate: Any
) -> list[tuple[str, dict[str, Any], dict[str, Any]]]:
    if not isinstance(baseline, dict) or not isinstance(candidate, dict):
        raise ValueError("benchmark report root must be a JSON object")
    b_multi = isinstance(baseline.get("cases"), dict)
    c_multi = isinstance(candidate.get("cases"), dict)
    for role, rep, multi in (("baseline", baseline, b_multi), ("candidate", candidate, c_multi)):
        if multi and (not _is_strict_int(rep.get("schema_version")) or rep["schema_version"] != SCHEMA_VERSION):
            raise ValueError(f"{role} wrapper has unsupported schema_version {rep.get('schema_version')!r}")
    if not b_multi and not c_multi and "phases" in baseline and "phases" in candidate:
        label = str(baseline.get("fixture_label") or candidate.get("fixture_label") or "default")
        return [(label, baseline, candidate)]
    base_cases = (
        baseline["cases"]
        if b_multi
        else ({str(baseline["fixture_label"]): baseline} if "phases" in baseline and "fixture_label" in baseline else None)
    )
    cand_cases = (
        candidate["cases"]
        if c_multi
        else ({str(candidate["fixture_label"]): candidate} if "phases" in candidate and "fixture_label" in candidate else None)
    )
    if not isinstance(base_cases, dict) or not isinstance(cand_cases, dict):
        raise ValueError("unrecognized benchmark report JSON structure")
    if not base_cases:
        raise ValueError("baseline report contains no fixtures")
    missing = [k for k in base_cases if k not in cand_cases]
    extra = [k for k in cand_cases if k not in base_cases]
    if missing or extra:
        raise ValueError(f"fixture set mismatch: missing={missing}, extra={extra}")
    pairs: list[tuple[str, dict[str, Any], dict[str, Any]]] = []
    for k in base_cases:
        b_case, c_case = base_cases[k], cand_cases[k]
        if not isinstance(b_case, dict) or not isinstance(c_case, dict):
            raise ValueError(f"report entry for fixture '{k}' must be a JSON object")
        pairs.append((k, b_case, c_case))
    return pairs


def _validate_case(fixture: str, report: dict[str, Any], role: str) -> dict[str, list[int]]:
    if report.get("passed") is not True:
        raise ValueError(f"{role} report for '{fixture}' did not pass: passed={report.get('passed')!r}")
    sv = report.get("schema_version")
    if not _is_strict_int(sv) or sv != SCHEMA_VERSION:
        raise ValueError(f"{role} '{fixture}': unsupported schema_version {sv!r}")
    for key in ("fixture_mode", "fixture_sha256"):
        if not isinstance(report.get(key), str) or not report[key]:
            raise ValueError(f"{role} '{fixture}': missing {key}")
    iters = report.get("iterations")
    if not _is_strict_int(iters) or iters < 1:
        raise ValueError(f"{role} '{fixture}': invalid iterations {iters!r}")
    for key in ("warmup", "field_count", "script_count", "calculation_count"):
        if not _is_strict_int(report.get(key)) or report[key] < 0:
            raise ValueError(f"{role} '{fixture}': invalid {key} {report.get(key)!r}")
    skip_render = report.get("skip_render")
    if not isinstance(skip_render, bool):
        raise ValueError(f"{role} '{fixture}': invalid skip_render {skip_render!r}")

    expected = tuple(p for p in PHASES if not (skip_render and p == "render_page"))
    expected_set = set(expected)
    phases = report.get("phases")
    if isinstance(phases, dict) and "project" in phases:
        raise ValueError(f"{role} '{fixture}' measured compressed projection. Regenerate with project_for_render.")
    if not isinstance(phases, dict) or set(phases) != expected_set:
        raise ValueError(f"{role} '{fixture}': phases must match schema {SCHEMA_VERSION} phases")
    order = report.get("phase_order", list(phases))
    if (
        not isinstance(order, list)
        or not all(isinstance(p, str) for p in order)
        or len(order) != len(expected)
        or set(order) != expected_set
    ):
        raise ValueError(f"{role} '{fixture}': phase_order must list every phase exactly once")

    samples_by_phase: dict[str, list[int]] = {}
    for phase in expected:
        entry = phases[phase]
        if not isinstance(entry, dict):
            raise ValueError(f"{role} '{fixture}' '{phase}': phase entry must be a JSON object")
        samples = entry.get("samples_ns")
        if not isinstance(samples, list) or len(samples) != iters or any(
            not _is_strict_int(s) or s < 0 or s > U64_MAX for s in samples
        ):
            raise ValueError(f"{role} '{fixture}' '{phase}': invalid samples_ns")
        samples_by_phase[phase] = samples

    components = [p for p in expected if p != "total_workflow"]
    for idx, total in enumerate(samples_by_phase["total_workflow"]):
        want = min(U64_MAX, sum(samples_by_phase[p][idx] for p in components))
        if total != want:
            raise ValueError(f"{role} '{fixture}': iteration {idx} total_workflow ({total}) != {want}")
    return samples_by_phase


def _median_ns(samples: list[int]) -> Fraction:
    ordered = sorted(samples)
    mid = len(ordered) // 2
    if len(ordered) % 2 == 1:
        return Fraction(ordered[mid])
    return Fraction(ordered[mid - 1] + ordered[mid], 2)


def compare_reports(baseline: Any, candidate: Any) -> dict[str, Any]:
    """Validate workload parity and compute per-phase median deltas."""
    fixtures: dict[str, list[dict[str, Any]]] = {}
    for fixture, b_rep, c_rep in _extract_case_pairs(baseline, candidate):
        b_samples = _validate_case(fixture, b_rep, "baseline")
        c_samples = _validate_case(fixture, c_rep, "candidate")
        for key in (
            "fixture_mode", "fixture_sha256", "iterations", "warmup",
            "field_count", "script_count", "calculation_count", "skip_render",
        ):
            if b_rep[key] != c_rep[key]:
                raise ValueError(f"{key} mismatch for '{fixture}': {b_rep[key]!r} != {c_rep[key]!r}")

        rows: list[dict[str, Any]] = []
        for phase in b_rep.get("phase_order", list(b_rep["phases"])):
            b_ns = _median_ns(b_samples[phase])
            c_ns = _median_ns(c_samples[phase])
            if b_ns > 0:
                delta_pct: float | None = float((c_ns - b_ns) * 100 / b_ns)
                speedup: float | None = float(b_ns / c_ns) if c_ns > 0 else None
            elif c_ns == 0:
                delta_pct = 0.0
                speedup = 1.0
            else:
                delta_pct = None
                speedup = 0.0
            rows.append(
                {
                    "phase": phase,
                    "baseline_ns": b_ns,
                    "candidate_ns": c_ns,
                    "baseline_ms": float(b_ns) / 1_000_000.0,
                    "candidate_ms": float(c_ns) / 1_000_000.0,
                    "delta_pct": delta_pct,
                    "speedup": speedup,
                }
            )
        fixtures[fixture] = rows
    return {"fixtures": fixtures}


def format_run_table(cases: dict[str, Any]) -> str:
    lines: list[str] = []
    for fixture, case in cases.items():
        lines.append(
            f"=== {fixture} ({case['field_count']} fields, {case['calculation_count']} calcs, "
            f"{case['iterations']} iters, {case['warmup']} warmup) ==="
        )
        lines.append(f"{'Phase':<18} {'Min (ms)':>10} {'Median (ms)':>12} {'Mean (ms)':>11}")
        lines.append("-" * 54)
        for phase in case.get("phase_order") or list(case["phases"].keys()):
            s = case["phases"][phase]
            lines.append(
                f"{phase:<18} {s['min_ms']:>10.2f} {s['median_ms']:>12.2f} {s['mean_ms']:>11.2f}"
            )
        lines.append("")
    return "\n".join(lines).rstrip()


def format_comparison_table(diff: dict[str, Any]) -> str:
    lines: list[str] = []
    for fixture, rows in diff["fixtures"].items():
        lines.append(f"=== Compare: {fixture} ===")
        lines.append(f"{'Phase':<18} {'Base (ms)':>11} {'Cand (ms)':>11} {'Delta (%)':>11} {'Speedup':>9}")
        lines.append("-" * 64)
        for row in rows:
            delta = f"{row['delta_pct']:>+10.2f}%" if row["delta_pct"] is not None else f"{'+inf%':>11}"
            sp = f"{row['speedup']:.2f}x" if row["speedup"] is not None and math.isfinite(row["speedup"]) else "inf"
            lines.append(
                f"{row['phase']:<18} {row['baseline_ms']:>11.2f} {row['candidate_ms']:>11.2f} {delta} {sp:>9}"
            )
        lines.append("")
    return "\n".join(lines).rstrip()


def _output_path(path: Path) -> Path:
    """Resolve existing parent aliases but leave the final symlink for lexists."""
    path = path.absolute()
    for parent in path.parents:
        if os.path.lexists(parent):
            if not parent.is_dir():
                raise NotADirectoryError(parent)
            break
    return path.resolve() if path.name == ".." else path.parent.resolve() / path.name


def cmd_run(args: argparse.Namespace) -> int:
    if args.iterations < 1:
        raise ValueError(f"--iterations must be >= 1, got {args.iterations}")
    if args.warmup < 0:
        raise ValueError(f"--warmup must be >= 0, got {args.warmup}")
    if args.timeout <= 0:
        raise ValueError(f"--timeout must be > 0, got {args.timeout}")
    binary = args.binary.resolve()
    if not binary.is_file():
        raise FileNotFoundError(
            f"binary is not an existing file: {binary}; build with: cargo build --release --locked -j 1"
        )
    fixtures = args.fixture or ["synthetic"]
    if len(fixtures) != len(set(fixtures)):
        raise ValueError(f"duplicate --fixture selection: {fixtures}")

    fixture_specs = {f: resolve_fixture(f) for f in fixtures if f != "synthetic"}
    save_baseline = _output_path(args.save_baseline) if args.save_baseline is not None else None
    if save_baseline is not None and os.path.lexists(save_baseline):
        raise FileExistsError(f"--save-baseline already exists: {save_baseline}")

    scratch = ROOT / "output" / "testing"
    scratch_resolved = _output_path(scratch)
    out_dir = _output_path(args.out_dir if args.out_dir is not None else scratch)
    if save_baseline is not None and any(
        directory.is_relative_to(save_baseline) for directory in (out_dir, scratch_resolved)
    ):
        raise FileExistsError(f"--save-baseline collides with a run directory: {save_baseline}")
    if args.out_dir is not None:
        if os.path.lexists(out_dir) and (out_dir.is_symlink() or not out_dir.is_dir()):
            raise FileExistsError(f"--out-dir is not a directory: {out_dir}")
        for target in (
            [out_dir / "summary.json"]
            + [out_dir / f"{f}.json" for f in fixtures]
            + [out_dir / f"{f}.log" for f in fixtures]
        ):
            if os.path.lexists(target):
                raise FileExistsError(f"target output already exists: {target}")
            if save_baseline is not None and save_baseline.is_relative_to(target):
                raise FileExistsError(f"--save-baseline collides with run output: {target}")
        out_dir.mkdir(parents=True, exist_ok=True)
    else:
        out_dir.mkdir(parents=True, exist_ok=True)
        out_dir = Path(tempfile.mkdtemp(prefix="perf-", dir=out_dir))
    scratch.mkdir(parents=True, exist_ok=True)

    cases: dict[str, Any] = {}
    for fixture in fixtures:
        out_json = out_dir / f"{fixture}.json"
        log_path = out_dir / f"{fixture}.log"
        with tempfile.TemporaryDirectory(prefix=f"bench-work-{fixture}-", dir=scratch) as child_work:
            cmd = [str(binary), "bench"]
            expected_sha: str | None = None
            if fixture == "synthetic":
                cmd.append("--synthetic")
            else:
                pdf_path, expected_sha = fixture_specs[fixture]
                cmd.extend([str(pdf_path), "--expected-sha256", expected_sha])
            cmd.extend([
                "--work-dir", child_work, "--fixture-label", fixture,
                "--iterations", str(args.iterations), "--warmup", str(args.warmup), "--out", str(out_json),
            ])
            if args.skip_render:
                cmd.append("--skip-render")
            with log_path.open("x", encoding="utf-8") as log_file:
                proc = subprocess.run(cmd, cwd=ROOT, stdout=log_file, stderr=log_file, timeout=args.timeout)
        if proc.returncode != 0 or not out_json.exists():
            tail = log_path.read_text(encoding="utf-8", errors="replace")[-2000:]
            raise RuntimeError(f"bench failed for '{fixture}' (rc={proc.returncode}):\n{tail}")
        case = json.loads(out_json.read_text(encoding="utf-8"))
        _validate_case(fixture, case, "run")
        if (
            case["iterations"] != args.iterations
            or case["skip_render"] != args.skip_render
            or case["warmup"] != args.warmup
        ):
            raise ValueError(f"bench report metadata mismatch for '{fixture}'")
        if expected_sha is not None and case["fixture_sha256"] != expected_sha:
            raise ValueError(f"bench report sha256 mismatch for '{fixture}': {case['fixture_sha256']} != {expected_sha}")
        cases[fixture] = case

    summary = {"schema_version": 1, "timestamp_ns": time.time_ns(), "cases": cases}
    summary_text = json.dumps(summary, indent=2, allow_nan=False)
    summary_path = out_dir / "summary.json"
    _write_new(summary_path, summary_text)
    if save_baseline is not None:
        _write_new(save_baseline, summary_text)
    print(format_run_table(cases))
    print(f"Summary: {summary_path}")
    return 0


def cmd_compare(args: argparse.Namespace) -> int:
    try:
        baseline = json.loads(args.baseline.read_text(encoding="utf-8"))
        candidate = json.loads(args.candidate.read_text(encoding="utf-8"))
        diff = compare_reports(baseline, candidate)
    except (OSError, ValueError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    print(format_comparison_table(diff))

    failures: list[str] = []
    if args.min_improvement_pct is not None:
        min_imp: Fraction = args.min_improvement_pct
        for fixture, rows in diff["fixtures"].items():
            row = next((r for r in rows if r["phase"] == args.gate_phase), None)
            if row is None:
                failures.append(f"{fixture}: missing gate phase '{args.gate_phase}'")
                continue
            b_ns, c_ns = row["baseline_ns"], row["candidate_ns"]
            if b_ns == 0:
                if c_ns > 0 or min_imp > 0:
                    failures.append(
                        f"{fixture} {args.gate_phase}: 0 ns baseline cannot meet {float(min_imp)}% improvement "
                        f"(candidate {c_ns} ns)"
                    )
            elif (b_ns - c_ns) * 100 < min_imp * b_ns:
                failures.append(
                    f"{fixture} {args.gate_phase}: delta {row['delta_pct']:+.4f}% misses -{float(min_imp):.4f}% target"
                )

    if args.max_regression_pct is not None:
        max_reg: Fraction = args.max_regression_pct
        for fixture, rows in diff["fixtures"].items():
            for row in rows:
                b_ns, c_ns = row["baseline_ns"], row["candidate_ns"]
                if b_ns == 0 and c_ns > 0:
                    failures.append(
                        f"{fixture} {row['phase']}: regressed from 0 ns to {c_ns} ns ({row['candidate_ms']:.6f} ms)"
                    )
                elif b_ns > 0 and (c_ns - b_ns) * 100 > max_reg * b_ns:
                    detail = f" ({b_ns} ns -> {c_ns} ns)" if b_ns < 1_000_000 or c_ns < 1_000_000 else ""
                    failures.append(
                        f"{fixture} {row['phase']}: delta {row['delta_pct']:+.4f}% exceeds +{float(max_reg):.4f}% limit{detail}"
                    )

    if failures:
        print("GATE FAILED:", file=sys.stderr)
        for item in failures:
            print(f"  - {item}", file=sys.stderr)
        return 1
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    run_p = sub.add_parser("run", help="Run benchmarks over one or more fixtures")
    run_p.add_argument("--fixture", choices=["2014", "2024", "synthetic"], action="append")
    run_p.add_argument("--binary", type=Path, default=ROOT / "target" / "release" / BINARY_NAME)
    run_p.add_argument("--iterations", type=int, default=3)
    run_p.add_argument("--warmup", type=int, default=1)
    run_p.add_argument("--skip-render", action="store_true")
    run_p.add_argument("--timeout", type=int, default=600)
    run_p.add_argument("--out-dir", type=Path, default=None)
    run_p.add_argument("--save-baseline", type=Path, default=None)
    run_p.set_defaults(func=cmd_run)

    cmp_p = sub.add_parser("compare", help="Compare baseline and candidate JSON reports")
    cmp_p.add_argument("baseline", type=Path)
    cmp_p.add_argument("candidate", type=Path)
    cmp_p.add_argument(
        "--gate-phase",
        default="total_workflow",
        help="Phase checked by --min-improvement-pct only (--max-regression-pct checks all phases)",
    )
    cmp_p.add_argument("--min-improvement-pct", type=_non_negative_pct, default=None)
    cmp_p.add_argument("--max-regression-pct", type=_non_negative_pct, default=None)
    cmp_p.set_defaults(func=cmd_compare)
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
