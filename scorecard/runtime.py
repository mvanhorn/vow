"""Evaluate one host's release timings under the runtime rule in metrics.toml."""

import argparse
import json
import math
from pathlib import Path
import statistics

LANGUAGES = ("vow", "rust", "go")
WORKLOADS = ("fib", "sort", "trees", "words", "string_build", "json", "http", "pipeline")


def summarize(samples):
    if len(samples) != 15 or any(
        type(t) not in (int, float) or not math.isfinite(t) or t <= 0 for t in samples
    ):
        raise ValueError("expected 15 positive finite times after warm-up")
    q1, median, q3 = statistics.quantiles(samples, n=4, method="inclusive")
    return {"median": median, "q1": q1, "q3": q3}


def compare(vow, other):
    if vow["median"] <= 0.98 * other["median"] and vow["q3"] < other["q1"]:
        return "won"
    if other["median"] <= 0.98 * vow["median"] and other["q3"] < vow["q1"]:
        return "lost"
    return "tied"


def evaluate(samples):
    if not samples or set(samples).difference(WORKLOADS):
        raise ValueError("expected recognized runtime workloads")
    workloads = {}
    for name, times in samples.items():
        summaries = {lang: summarize(times[lang]) for lang in LANGUAGES}
        vow, rust, go = (summaries[lang] for lang in LANGUAGES)
        workloads[name] = {
            "within_rust_limit": vow["median"] <= 1.10 * rust["median"],
            "against_go": compare(vow, go),
        }

    # Preserve the trial pairing. The IQR of individual benchmark medians
    # measures variation between workloads instead of between suite runs.
    suite = {}
    for lang in LANGUAGES:
        suite[lang] = summarize([
            statistics.geometric_mean(row[lang][i] for row in samples.values())
            for i in range(15)
        ])
    against = {lang: compare(suite["vow"], suite[lang]) for lang in ("rust", "go")}
    missing = [name for name in WORKLOADS if name not in samples]
    if missing:
        verdict = "unproven"
    elif ("lost" in against.values()
          or any(not row["within_rust_limit"] or row["against_go"] == "lost"
                 for row in workloads.values())):
        verdict = "lost"
    elif "tied" in against.values() or any(row["against_go"] == "tied" for row in workloads.values()):
        verdict = "tied"
    else:
        verdict = "won"
    return {"host_verdict": verdict, "missing_workloads": missing, "workloads": workloads,
            "measured_suite": against, "suite_seconds": suite}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path, help="compute-runtime.json from bench/run.py")
    report = json.loads(parser.parse_args().report.read_text())
    print(json.dumps(evaluate(report["samples_seconds"]), indent=2))
