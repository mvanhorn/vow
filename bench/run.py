"""Measure the five PR5 compute benchmarks and enforce the staged Rust limit."""

import argparse
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import tempfile
import time

from binary_size import measure_sizes

PROGRAMS = Path(__file__).resolve().parent / "programs"
WORKLOADS = ("fib", "sort", "trees", "words", "string_build")
LANGUAGES = ("vow", "rust", "go")
TRIALS = 15
RUST_LIMIT = 1.25


def summary(samples):
    q1, _, q3 = statistics.quantiles(samples, n=4, method="inclusive")
    return {"median": statistics.median(samples), "q1": q1, "q3": q3}


def measure(vow, directory):
    programs = {}
    expected = {}
    samples = {name: {lang: [] for lang in LANGUAGES} for name in WORKLOADS}
    suite = {lang: [] for lang in LANGUAGES}
    for name in WORKLOADS:
        src = PROGRAMS / name
        expected[name] = (src / "expected.txt").read_bytes().splitlines()
        for lang in LANGUAGES:
            path = directory / (name + "-" + lang + (".exe" if os.name == "nt" else ""))
            commands = {
                "vow": [vow, "build", "--release", src / "main.vow", "-o", path],
                "rust": ["rustc", "-O", src / "main.rs", "-o", path],
                "go": ["go", "build", "-o", path, src / "main.go"],
            }
            subprocess.run(commands[lang], check=True)
            programs[name, lang] = path

    for trial in range(TRIALS + 1):
        for name in WORKLOADS:
            for lang in LANGUAGES:
                start = time.perf_counter()
                output = subprocess.check_output([programs[name, lang]])
                elapsed = time.perf_counter() - start
                if output.splitlines() != expected[name]:
                    raise ValueError(f"{name}/{lang} output mismatch: {output!r}")
                if trial:
                    samples[name][lang].append(elapsed)
        if trial:
            for lang in LANGUAGES:
                suite[lang].append(statistics.geometric_mean(samples[n][lang][-1] for n in WORKLOADS))

    medians = {n: {lang: summary(v) for lang, v in row.items()} for n, row in samples.items()}
    ratios = {n: row["vow"]["median"] / row["rust"]["median"] for n, row in medians.items()}
    return {
        "system": platform.system(),
        "architecture": platform.machine(),
        "trials": TRIALS,
        "samples_seconds": samples,
        "workload_seconds": medians,
        "suite_samples_seconds": suite,
        "suite_seconds": {lang: summary(v) for lang, v in suite.items()},
        "vow_over_rust": ratios,
        "rust_limit": RUST_LIMIT,
        "missed_rust_limit": [name for name, ratio in ratios.items() if ratio > RUST_LIMIT],
    }, programs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("vow", type=Path, help="compiler with the LLVM feature")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        report, programs = measure(args.vow.resolve(strict=True), Path(directory))
        args.output.write_text(json.dumps(report, indent=2) + "\n")
        sizes = measure_sizes(programs, WORKLOADS, LANGUAGES)
        report["binary_size"] = sizes
        args.output.write_text(json.dumps(report, indent=2) + "\n")
    for name, ratio in report["vow_over_rust"].items():
        print(f"{name}: {ratio:.2f}x Rust")
    for lang, ratio in sizes["ratios"].items():
        print(f"Stripped suite size: {ratio:.3f}x {lang}")
    if report["missed_rust_limit"] or sizes["missed"]:
        raise SystemExit(f"Exceeded staged limit: runtime {report['missed_rust_limit']}, size {sizes['missed']}")


if __name__ == "__main__":
    main()
