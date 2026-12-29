# mint-tool: rpc-v1
"""Summarize a few sample readings without accessing files or devices."""

import statistics
import sys

import mint_run as run

readings = [int(part) for part in sys.argv[1].split(",")]
run.progress(50)
summary = f"Mean {statistics.mean(readings):.1f}"
if run.ask("Include the range in the sample report?"):
    summary += f" · Range {min(readings)} to {max(readings)}"
run.progress(100)
run.result(summary)
