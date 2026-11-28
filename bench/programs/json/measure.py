"""Measure release binaries against the same dynamic JSON input."""
import argparse
import hashlib
import json
import platform
import statistics
import subprocess
import sys
import time
from pathlib import Path


def measure(binaries):
    source = Path(__file__).resolve().parent
    corpus = subprocess.check_output([sys.executable, source / "corpus.py"])
    expected = (source / "expected.txt").read_bytes().splitlines()
    names = list(binaries)
    samples = {name: [] for name in names}
    for trial in range(16):
        offset = trial % len(names)
        for name in names[offset:] + names[:offset]:
            start = time.perf_counter()
            output = subprocess.check_output([binaries[name]], input=corpus)
            elapsed = time.perf_counter() - start
            if output.splitlines() != expected:
                raise ValueError(f"{name} returned {output!r}, expected {expected!r}")
            if trial:
                samples[name].append(elapsed)
    return {
        "workload": "json",
        "system": platform.system(),
        "architecture": platform.machine(),
        "input_sha256": hashlib.sha256(corpus).hexdigest(),
        "samples_seconds": samples,
        "median_seconds": {name: statistics.median(values) for name, values in samples.items()},
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for language in ("vow", "rust", "go", "zig"):
        parser.add_argument(f"--{language}", type=Path, required=True)
    binaries = {name: path.resolve(strict=True) for name, path in vars(parser.parse_args()).items()}
    print(json.dumps(measure(binaries), indent=2))
