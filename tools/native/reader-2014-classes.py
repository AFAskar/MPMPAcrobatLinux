#!/usr/bin/env python3
"""Real Adobe Acrobat Reader parity + mixed-engine save/reopen for 2014 core classes.

Requires a full 24-case 3-fixture readiness report covering 2014, 2024 and Ashnar.
Runs the exact same startup-observer input and original MPMB commands as
verify-2014-classes.py inside real Adobe Acrobat Reader, checks live console
sentinels, compares complete captured typed JSON states byte-for-byte against
native, runs verify-paired-feature-displays.py, and reopens Reader's final saved
PDF in native for a changed mixed-engine save with independent canonical and
visible-appearance verification.
"""
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
for _p in (str(ROOT / "tools/acrobat"), str(ROOT / "tools/native")):
    if _p not in sys.path:
        sys.path.insert(0, _p)

import control as c
from class_workflow_runner import (
    ReaderClassEdition,
    build_reader_class_parser,
    run_reader_class_cli,
    run_reader_class_profile,
)
from profiles_2014 import CONSOLE_SENTINEL, PROFILES
from reference_2024_qualification import require_fixture_reference
from workflow_driver_common import (
    load_native_module as load_module,
    parse_cmd_call,
    parse_spend_eval,
    sha256_file,
)


def require_full_three_fixture_reference(readiness_path, fingerprint=None):
    fp = c.harness_fingerprint() if fingerprint is None else fingerprint
    ref = require_fixture_reference(json.loads(readiness_path.read_text()), fp, "2014")
    return dict(ref, readiness=str(readiness_path.resolve()))


def _require_reference_2014(readiness_path, fingerprint):
    ref = require_full_three_fixture_reference(readiness_path, fingerprint=fingerprint)
    return ref, ref["harness_sha256"]


EDITION = ReaderClassEdition(
    edition="2014",
    description=__doc__,
    profiles=PROFILES,
    console_sentinel=CONSOLE_SENTINEL,
    batch_choices=("A", "B", "C", "all"),
    skip_paired_display_help=None,
    native_summary_filename="classes-2014.json",
    native_summary_error="Native 2014 summary must pass before Reader comparison",
    output_prefix="reader-2014-classes",
    summary_filename="reader-classes-2014.json",
    run_tag_prefix="class14",
    include_fixture_field=True,
    state_mismatch_label="Reader vs Native 2014 state mismatch",
    final_pc_name_template="Reader 2014 {profile_name} final",
    mixed_note_template="Mixed-engine 2014 native follow-up {profile_name}",
    pass_prefix="READER+MIXED 2014",
    require_reference=_require_reference_2014,
)


def run_reader_profile(*args, **kwargs):
    return run_reader_class_profile(EDITION, *args, **kwargs)


def build_parser():
    return build_reader_class_parser(EDITION)


def main(argv=None):
    run_reader_class_cli(EDITION, argv=argv, control_mod=c)


if __name__ == "__main__":
    main()
