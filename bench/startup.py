"""Measure warm release startup and enforce the current scorecard margin."""

import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import tempfile
import time
import tomllib

from run import LANGUAGES, TRIALS, summary

SCORECARD = Path(__file__).resolve().parents[1] / "scorecard"
LAUNCHES = 100


def measure(vow, directory):
    sources = SCORECARD / "baseline"
    suffix = ".exe" if os.name == "nt" else ""
    programs = {lang: directory / (lang + suffix) for lang in LANGUAGES}
    subprocess.run(
        [vow, "build", "--release", sources / "hello.vow", "-o", programs["vow"]],
        check=True,
    )
    (directory / "src").mkdir()
    shutil.copyfile(sources / "hello.rs", directory / "src/main.rs")
    (directory / "Cargo.toml").write_text(
        '[package]\nname = "hello"\nversion = "0.1.0"\nedition = "2024"\n'
    )
    subprocess.run(
        ["cargo", "build", "--release", "--target-dir", "target"],
        cwd=directory,
        check=True,
    )
    shutil.copy(directory / "target/release" / ("hello" + suffix), programs["rust"])
    subprocess.run(
        ["go", "build", "-o", programs["go"], sources / "hello.go"], check=True
    )

    def launch(program):
        start = time.perf_counter_ns()
        output = subprocess.check_output([program], cwd=directory)
        elapsed_ms = (time.perf_counter_ns() - start) / 1e6
        if output.splitlines() != [b"hello, world"]:
            raise ValueError(f"{program.name} output mismatch: {output!r}")
        return elapsed_ms

    for program in programs.values():
        launch(program)
    samples = {lang: [] for lang in LANGUAGES}
    for _ in range(TRIALS):
        batch = {lang: [] for lang in LANGUAGES}
        for _ in range(LAUNCHES):
            for lang, program in programs.items():
                batch[lang].append(launch(program))
        for lang in LANGUAGES:
            samples[lang].append(batch[lang])
    return samples


def report(samples, margin):
    measurements = {
        lang: summary([statistics.median(batch) for batch in batches])
        for lang, batches in samples.items()
    }
    ratios = {
        lang: measurements["vow"]["median"] / measurements[lang]["median"]
        for lang in ("rust", "go")
    }
    return {
        "system": platform.system(),
        "architecture": platform.machine(),
        "launches_ms": samples,
        "startup_ms": measurements,
        "margin": margin,
        "vow_over": ratios,
        "exceeded": [lang for lang, ratio in ratios.items() if ratio > 1 + margin],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("vow", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    with (SCORECARD / "metrics.toml").open("rb") as file:
        vector = next(
            row for row in tomllib.load(file)["vector"] if row["id"] == "startup"
        )
    with tempfile.TemporaryDirectory() as directory:
        result = report(
            measure(args.vow.resolve(strict=True), Path(directory)),
            vector["margin_by_group"]["pr5"],
        )
    args.output.write_text(json.dumps(result) + "\n")
    print(
        "Startup medians (ms):",
        {lang: row["median"] for lang, row in result["startup_ms"].items()},
    )
    if result["exceeded"]:
        raise SystemExit(
            "Startup exceeds the PR5 margin against " + ", ".join(result["exceeded"])
        )


if __name__ == "__main__":
    main()
