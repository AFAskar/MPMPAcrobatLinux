#!/usr/bin/env python3
"""Verify 2014 MPMB toolbar, utility, icon, date, color, mobile, import and print workflows.

Each case runs original 2014 scripts (v14.2.0+261023), verifying independent
pypdf canonical/widget/appearance/script checks and cold reopen persistence.
"""
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
for _p in (str(ROOT / "tools/acrobat"), str(ROOT / "tools/native")):
    if _p not in sys.path:
        sys.path.insert(0, _p)

from toolbar_workflow_runner import (
    NativeToolbarEdition,
    SOURCE,
    build_native_toolbar_parser,
    run_native_toolbar_workflows,
    run_toolbar_probe,
)
from workflow_driver_common import load_fixture

EDITION = NativeToolbarEdition(
    edition="2014",
    description=__doc__,
    fixture_marker="_2014_",
    output_prefix="native-2014-toolbar",
    include_fixture_field=True,
    faction_pc_name="AL Faction Hero 2014",
    theme_pc_name="Theme & Unicode Hero 2014",
    bold_label="Bold2014",
    check_direct_printf=False,
    expected_format2_errors=None,
    record_case4_format2_count=True,
    case_print_prefix="2014 ",
    case3_label="Color fillColor + non-BMP Unicode + MakeMobileReady + ResetAll",
)


def fixture_2014():
    return load_fixture("_2014_")


def run_probe(binary, pdf, scenario, folder, label, timeout=300, allow_upstream_format2=False):
    return run_toolbar_probe(
        binary,
        pdf,
        scenario,
        folder,
        label,
        timeout=timeout,
        allow_upstream_format2=allow_upstream_format2,
        expected_format2_errors=EDITION.expected_format2_errors,
    )


def build_parser():
    return build_native_toolbar_parser(EDITION)


def main(argv=None):
    run_native_toolbar_workflows(EDITION, argv=argv)


if __name__ == "__main__":
    main()
