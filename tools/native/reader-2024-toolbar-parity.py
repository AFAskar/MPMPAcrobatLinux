#!/usr/bin/env python3
"""Real Adobe Acrobat Reader vs Native parity for 2024 toolbar/utility/format/color/mobile APIs.

Runs the exact same workflow-startup-input observer and original MPMB commands
in both the native runtime and real Adobe Acrobat Reader, checks live console
sentinels, verifies saved PDF canonical fields, formatted AP text for ALlog
dates/currency, non-BMP Unicode notes, Highlighting fillColor, MakeMobileReady
cold reopen, and mixed-engine Native reopening of Reader's saved PDFs.
"""
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
for _p in (str(ROOT / "tools/acrobat"), str(ROOT / "tools/native")):
    if _p not in sys.path:
        sys.path.insert(0, _p)

import control as c
from reference_2024_qualification import require_2024_reference
from toolbar_workflow_runner import (
    ReaderToolbarEdition,
    build_reader_toolbar_parser,
    read_toolbar_payload as read_payload,
    run_reader_toolbar_native_probe,
    run_reader_toolbar_parity,
)
from workflow_driver_common import load_native_module as load_module, sha256_file

CONSOLE_SENTINEL = "MPMB 2024 toolbar parity console sentinel"


def run_native_probe(binary, pdf, scenario, folder, label, timeout=300):
    return run_reader_toolbar_native_probe(
        binary, pdf, scenario, folder, label, CONSOLE_SENTINEL, timeout=timeout
    )


EDITION = ReaderToolbarEdition(
    edition="2024",
    description=__doc__,
    console_sentinel=CONSOLE_SENTINEL,
    fixture_marker="_2024_",
    observer_filename="toolbar-2024-observer.js",
    output_prefix="reader-2024-toolbar-parity",
    run_tag_prefix="toolbar24",
    binary_required=True,
    include_fixture_field=False,
    check_phase2_apis=True,
    native_pass_msg="Native toolbar parity phases 1 & 2: PASS",
    phase1_pass_msg="Reader toolbar parity phase 1 (APIs, ALlog, colors, non-BMP, mobile): PASS",
    phase2_pass_msg="Reader toolbar parity phase 2 (cold reopen + MakeMobileReady false): PASS",
    mixed_pass_msg="Mixed-engine Native reopen of Reader mobile/color/non-BMP/ALlog PDF: PASS",
    require_reference=lambda path, fp: require_2024_reference(json.loads(path.read_text()), fp),
)


def build_parser():
    return build_reader_toolbar_parser(EDITION)


def main(argv=None):
    run_reader_toolbar_parity(EDITION, argv=argv, control_mod=c)


if __name__ == "__main__":
    main()
