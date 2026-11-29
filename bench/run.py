"""Gate release runtime, shipped binary size and peak memory on the PR5 compute suite."""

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

from binary_size import measure_sizes

PROGRAMS = Path(__file__).resolve().parent / "programs"
WORKLOADS = ("fib", "sort", "trees", "words", "string_build")
LANGUAGES = ("vow", "rust", "go")
TRIALS = 15
RUST_LIMIT = 1.25


def summary(samples):
    q1, _, q3 = statistics.quantiles(samples, n=4, method="inclusive")
    return {"median": statistics.median(samples), "q1": q1, "q3": q3}


def cpu_model():
    """Record the runner CPU alongside timing samples from shared CI pools."""
    system = platform.system()
    try:
        if system == "Linux":
            first_cpu = Path("/proc/cpuinfo").read_text().split("\n\n", 1)[0]
            fields = dict(line.split(":", 1) for line in first_cpu.splitlines() if ":" in line)
            fields = {key.strip(): value.strip() for key, value in fields.items()}
            if "model name" in fields:
                return fields["model name"]
            if "CPU part" in fields:
                return ", ".join(f"{k} {fields[k]}" for k in
                                 ("CPU implementer", "CPU part", "CPU revision") if k in fields)
        elif system == "Darwin":
            result = subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"],
                                    capture_output=True, text=True)
            if result.returncode == 0:
                return result.stdout.strip()
        elif system == "Windows":
            import winreg
            key = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"
            with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, key) as cpu:
                return winreg.QueryValueEx(cpu, "ProcessorNameString")[0].strip()
    except OSError:
        pass
    return platform.processor() or None


def runtime_regressions(report):
    baseline = json.loads(Path(__file__).with_name("baseline.json").read_text())
    host = f"{report['system']}-{report['architecture']}"
    reference = baseline["hosts"][host]
    comparisons = {}
    missed = []
    for name in WORKLOADS:
        samples = report["samples_seconds"][name]
        # Normalize each trial against its Rust control to account for runner speed.
        paired = [v / r for v, r in zip(samples["vow"], samples["rust"], strict=True)]
        current = summary(paired)
        prior = reference[name]
        comparisons[name] = {"current": current, "baseline": prior}
        # Use the scorecard's timed decision rule in the slower direction.
        if current["median"] >= 1.02 * prior["median"] and current["q1"] > prior["q3"]:
            missed.append(name)
    return {"commit": baseline["commit"], "comparisons": comparisons, "missed": missed}


def measure_memory(programs, directory):
    windows = os.name == "nt"
    helper = directory / ("peak-rss.exe" if windows else "peak-rss")
    cc = ["x86_64-w64-mingw32-clang", "-municode"] if windows else ["cc"]
    source = Path(__file__).with_name("peak_rss.c")
    libraries = ["-lpsapi"] if windows else []
    subprocess.run([*cc, "-O2", source, "-o", helper, *libraries], check=True)
    samples = {name: {lang: [] for lang in LANGUAGES} for name in WORKLOADS}
    suite = {lang: [] for lang in LANGUAGES}
    expected = {n: (PROGRAMS / n / "expected.txt").read_bytes().splitlines() for n in WORKLOADS}
    for trial in range(TRIALS + 1):
        for name in WORKLOADS:
            for lang in LANGUAGES:
                run = subprocess.run([helper, programs[name, lang]], capture_output=True)
                if run.returncode or run.stdout.splitlines() != expected[name] or not run.stderr.strip().isdigit():
                    raise ValueError(f"Invalid memory sample for {name}/{lang} "
                                     f"(exit {run.returncode}): {run.stdout!r} {run.stderr!r}")
                peak = int(run.stderr.strip())
                if peak <= 0:
                    raise ValueError(f"Missing peak memory for {name}/{lang}")
                if trial:
                    samples[name][lang].append(peak)
        if trial:
            for lang in LANGUAGES:
                suite[lang].append(statistics.geometric_mean(samples[n][lang][-1] for n in WORKLOADS))
    stats = {lang: summary(values) for lang, values in suite.items()}
    with (PROGRAMS.parents[1] / "scorecard" / "metrics.toml").open("rb") as f:
        rule = next(v for v in tomllib.load(f)["vector"] if v["id"] == "peak_memory")
    limit = 1 + rule["margin_by_group"]["pr5"]
    ratios = {lang: stats["vow"]["median"] / stats[lang]["median"] for lang in ("rust", "go")}
    return {
        "samples_bytes": samples,
        "suite_samples_bytes": suite,
        "suite_bytes": stats,
        "ratios": ratios,
        "limit": limit,
        "missed": [lang for lang, r in ratios.items() if r > limit],
    }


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

    if os.name == "nt":
        # The default MSVC Rust build imports the Visual C++ redistributable.
        # Ship the runner's x64 runtime app-local so timing and stripped size
        # both use the same deployable files. Each EXE counts only its imports.
        runtime = Path(os.environ["SystemRoot"]) / "System32" / "vcruntime140.dll"
        shutil.copy2(runtime, directory / runtime.name)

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
        "cpu_model": cpu_model(),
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
        regressions = runtime_regressions(report)
        report["runtime_regressions"] = regressions
        args.output.write_text(json.dumps(report, indent=2) + "\n")
        sizes = measure_sizes(programs, WORKLOADS, LANGUAGES)
        report["binary_size"] = sizes
        args.output.write_text(json.dumps(report, indent=2) + "\n")
        memory = measure_memory(programs, Path(directory))
        report["peak_memory"] = memory
        args.output.write_text(json.dumps(report, indent=2) + "\n")
    for name, ratio in report["vow_over_rust"].items():
        print(f"{name}: {ratio:.2f}x Rust")
    for lang, ratio in sizes["ratios"].items():
        print(f"Stripped suite size: {ratio:.3f}x {lang}")
    for lang, ratio in memory["ratios"].items():
        print(f"Peak memory: {ratio:.3f}x {lang}")
    if regressions["missed"] or report["missed_rust_limit"] or sizes["missed"] or memory["missed"]:
        raise SystemExit(f"Exceeded staged limit: runtime {report['missed_rust_limit']}, "
                         f"baseline regressions {regressions['missed']}, size {sizes['missed']}, memory {memory['missed']}")


if __name__ == "__main__":
    main()
