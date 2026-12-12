#!/usr/bin/env python3
"""Run comprehensive 2024 core class, multiclass, species, background, feat, spell,
wildshape and companion workflows natively with strict diagnostics, independent pypdf
checks and cold reopen verification.
"""
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
for _p in (str(ROOT / "tools/acrobat"), str(ROOT / "tools/native")):
    if _p not in sys.path:
        sys.path.insert(0, _p)

from class_workflow_runner import (
    NativeClassEdition,
    build_native_class_parser,
    build_phase_steps,
    run_native_class_cli,
    run_native_class_profile,
)
from profiles_2024 import CONSOLE_SENTINEL, PROFILES, validate_profile_state
from workflow_driver_common import load_native_module as load_module, sha256_file

EDITION = NativeClassEdition(
    edition="2024",
    description=__doc__,
    profiles=PROFILES,
    console_sentinel=CONSOLE_SENTINEL,
    validate_profile_state=validate_profile_state,
    batch_choices=("A", "B", "all"),
    require_input_args=True,
    fixture_marker=None,
    observer_filename="class-2024-observer.js",
    output_prefix="native-2024-classes",
    summary_filename="classes-2024.json",
    include_fixture_field=False,
    clear_user_script_before_save=False,
    profile_pass_prefix="Profile",
)


def run_profile(*args, **kwargs):
    return run_native_class_profile(EDITION, *args, **kwargs)


def build_parser():
    return build_native_class_parser(EDITION)


def main(argv=None):
    run_native_class_cli(EDITION, argv=argv)


if __name__ == "__main__":
    main()
