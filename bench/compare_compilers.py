"""Time two compiler outputs on the same host after a regression gate fails."""
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import time


def compare(directory, expected_file):
    expected = expected_file.read_bytes().splitlines()
    samples = {"current": [], "frozen": []}
    suffix = ".exe" if os.name == "nt" else ""
    for trial in range(16):
        for name in (reversed(samples) if trial % 2 else samples):
            start = time.perf_counter()
            output = subprocess.check_output([directory / (name + suffix)])
            elapsed = time.perf_counter() - start
            if output.splitlines() != expected:
                raise ValueError(f"{name} output mismatch for {expected_file}")
            if trial:
                samples[name].append(elapsed)
    print(json.dumps({"workload": expected_file.parent.name, "samples_seconds": samples,
                      "median_seconds": {k: statistics.median(v) for k, v in samples.items()}}))


if __name__ == "__main__":
    compare(Path(sys.argv[1]).resolve(), Path(sys.argv[2]))
