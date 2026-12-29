# mint-tool: rpc-v1
"""Summarize a few sample readings without accessing files or devices."""

import statistics
import sys
import time

import mint_run as run

readings = [int(part) for part in sys.argv[1].split(",")]
# Deterministic sample data. Publish a rolling view without any device access.
samples = []
for i, value in enumerate(readings):
    samples.append(value)
    if i:
        run.trend("Latency (ms)", samples)
    run.log(f"Sample {i + 1} measured {value} ms")
    time.sleep(0.08)
run.table(["Metric", "Latency (ms)"], [
    ["Minimum", str(min(samples))],
    ["Median", f"{statistics.median(samples):.1f}"],
    ["Maximum", str(max(samples))],
])
run.progress(50)
summary = f"Mean {statistics.mean(readings):.1f}"
if run.ask("Include the range in the sample report?"):
    summary += f" · Range {min(readings)} to {max(readings)}"
run.progress(100)
run.result(summary)
