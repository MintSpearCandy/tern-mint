"""Open a single trusted tool from the native Mint block chooser."""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))  # Isolated Python, never the caller's working directory.
from mint_block import console_utf8, show
from mint_review import ReviewedPanel
from mint_text import LANGUAGES, failure, language, tr


def open_tool(path: Path | None, *, expected=None, read_only=False, project=False):
    example = path is None
    if example:
        path = HERE / "demo.json"
    if not path.is_absolute() or ".." in path.parts or path.suffix.lower() != ".json":
        raise ValueError(tr("Choose an absolute path to a local JSON file."))
    if os.name == "nt":
        import ctypes

        # A drive letter may be mapped to a network share. Check before reading.
        if (len(path.drive) != 2 or ":" in str(path)[2:]
                or ctypes.windll.kernel32.GetDriveTypeW(path.anchor) not in (2, 3, 6)):
            raise ValueError(tr("Choose a JSON file on a local drive."))
    if (project or expected) and example:
        raise ValueError(tr("Choose a local definition for the reviewed tool."))
    scope = "Project" if project else "Example" if example else "Local"
    panel = ReviewedPanel(path, scope, allow_run=not read_only)
    if expected is not None and expected != panel.source_stamp:
        raise ValueError(tr("The definition or script changed. Reopen the tool to review it."))
    return panel


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--example", action="store_true")
    source.add_argument("--local", type=Path)
    parser.add_argument("--source-stamp")
    parser.add_argument("--read-only", action="store_true")
    parser.add_argument("--project", action="store_true")
    parser.add_argument("--ui-language", choices=LANGUAGES, default="en")
    options = parser.parse_args()
    language.set(options.ui_language)
    with console_utf8():
        try:
            panel = open_tool(options.local, expected=options.source_stamp,
                              read_only=options.read_only, project=options.project)
        except (OSError, ValueError, RecursionError) as error:
            # A malformed definition may include terminal control characters.
            message = "".join(c if c.isprintable() else " " for c in failure(error))[:512]
            parser.exit(2, message + "\n")
        show(panel)


if __name__ == "__main__":
    main()
