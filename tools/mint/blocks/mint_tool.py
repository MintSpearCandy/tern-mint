"""Open a single trusted tool from the native Mint block chooser."""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))  # Isolated Python, never the caller's working directory.
from mint_toolbox import ReviewedPanel, console_utf8, show


def open_tool(path: Path | None):
    example = path is None
    if example:
        path = HERE / "demo.json"
    if not path.is_absolute() or ".." in path.parts or path.suffix.lower() != ".json":
        raise ValueError("Choose an absolute path to a local JSON file.")
    if os.name == "nt":
        import ctypes

        # A drive letter may be mapped to a network share. Check before reading.
        if (len(path.drive) != 2 or ":" in str(path)[2:]
                or ctypes.windll.kernel32.GetDriveTypeW(path.anchor) not in (2, 3, 6)):
            raise ValueError("Choose a JSON file on a local drive.")
    return ReviewedPanel(path, "Example" if example else "Local", allow_run=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--example", action="store_true")
    source.add_argument("--local", type=Path)
    options = parser.parse_args()
    with console_utf8():
        try:
            panel = open_tool(options.local)
        except (OSError, ValueError, RecursionError) as error:
            # A malformed definition may include terminal control characters.
            parser.error("".join(c if c.isprintable() else " " for c in str(error))[:512])
        show(panel)


if __name__ == "__main__":
    main()
