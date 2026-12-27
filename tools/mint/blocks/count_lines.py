"""An example action. Read a UTF-8 file and report its actual line count."""

import sys
from pathlib import Path

if __name__ == "__main__":
    source = Path(sys.argv[1])
    count = len(source.read_text(encoding="utf-8").splitlines())
    print(f"Read {count} lines from {source.name}")
