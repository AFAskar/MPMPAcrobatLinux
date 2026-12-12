#!/usr/bin/env python3
"""Real Adobe Acrobat Reader parity + mixed-engine save/reopen for 2024 core classes.

Runs the exact same startup-observer input and original MPMB commands as
verify-2024-classes.py inside real Adobe Acrobat Reader (local or cloud),
checks live console sentinels, compares complete captured typed JSON states
byte-for-byte against native, runs verify-paired-feature-displays.py, and
reopens Reader's saved PDF in native for a changed mixed-engine save.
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
from profiles_2024 import CONSOLE_SENTINEL, PROFILES
from reference_2024_qualification import require_2024_reference
from workflow_driver_common import (
    load_native_module as load_module,
    parse_cmd_call,
    parse_spend_eval,
    sha256_file,
)


def _require_reference_2024(readiness_path, fingerprint):
    ready = json.loads(readiness_path.read_text())
    ref = require_2024_reference(ready, fingerprint)
    return ref, ready["harness_sha256"]


EDITION = ReaderClassEdition(
    edition="2024",
    description=__doc__,
    profiles=PROFILES,
    console_sentinel=CONSOLE_SENTINEL,
    batch_choices=("A", "B", "all"),
    skip_paired_display_help=(
        "Defer CPU-bound verify-paired-feature-displays.py so Reader VM can continue immediately"
    ),
    native_summary_filename="classes-2024.json",
    native_summary_error="Native summary must pass before Reader comparison",
    output_prefix="reader-2024-classes",
    summary_filename="reader-classes-2024.json",
    run_tag_prefix="class24",
    include_fixture_field=False,
    state_mismatch_label="Reader vs Native state mismatch",
    final_pc_name_template="Reader {profile_name} final",
    mixed_note_template="Mixed-engine native follow-up {profile_name}",
    pass_prefix="READER+MIXED",
    require_reference=_require_reference_2024,
)


def run_reader_profile(*args, **kwargs):
    return run_reader_class_profile(EDITION, *args, **kwargs)


def build_parser():
    return build_reader_class_parser(EDITION)


def main(argv=None):
    run_reader_class_cli(EDITION, argv=argv, control_mod=c)


if __name__ == "__main__":
    main()
