#!/usr/bin/env python3
"""Baseline measurements of Vow against Rust and Go on one machine.

Follows the timed rule in scorecard/metrics.toml: one untimed warm-up, then
15 timed runs with the three languages interleaved run by run, wall time on
a monotonic clock from just before the process starts to just after it
exits, output drained through a pipe. Reports the median and the IQR (25th
to 75th percentile, linear interpolation).

These are development baselines, not scored rows: they run on a developer
machine rather than the dedicated runners, and use single programs where
the scored vectors use the benchmark suite.

Usage: scorecard/baseline/run.py <vow-binary> <output.toml>
"""

import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
LANGS = ["vow", "rust", "go"]
RUNS = 15
LAUNCHES = 100


def sh(*args, **kw):
    return subprocess.run(args, check=True, capture_output=True, text=True, **kw).stdout.strip()


def timed(cmd, env=None, cwd=None):
    t = time.monotonic_ns()
    p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env, cwd=cwd)
    dt = time.monotonic_ns() - t
    if p.returncode != 0:
        sys.exit(f"{cmd} failed: {p.stderr.decode()}")
    return dt / 1e9


def quantile(xs, q):
    xs = sorted(xs)
    pos = (len(xs) - 1) * q
    lo = int(pos)
    hi = min(lo + 1, len(xs) - 1)
    return xs[lo] + (xs[hi] - xs[lo]) * (pos - lo)


def summary(xs):
    return {"median": statistics.median(xs), "q1": quantile(xs, 0.25), "q3": quantile(xs, 0.75)}


class Project:
    """One program in one language, with a clean-build command and its binary."""

    def __init__(self, lang, name, vow, root):
        self.lang, self.name = lang, name
        self.dir = root / f"{lang}-{name}"
        self.dir.mkdir()
        self.env = dict(os.environ)
        if lang == "vow":
            shutil.copy(HERE / f"{name}.vow", self.dir / "main.vow")
            self.bin = self.dir / name
            self.build_cmd = [vow, "build", "--release", "main.vow", "-o", str(self.bin)]
        elif lang == "rust":
            (self.dir / "src").mkdir()
            shutil.copy(HERE / f"{name}.rs", self.dir / "src" / "main.rs")
            (self.dir / "Cargo.toml").write_text(
                f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2024"\n'
            )
            self.bin = self.dir / "target" / "release" / name
            self.build_cmd = ["cargo", "+stable", "build", "--release", "--quiet"]
        else:
            shutil.copy(HERE / f"{name}.go", self.dir / "main.go")
            (self.dir / "go.mod").write_text(f"module {name}\n\ngo 1.26\n")
            self.bin = self.dir / name
            self.gocache = self.dir / "gocache"
            self.env["GOCACHE"] = str(self.gocache)
            self.build_cmd = ["go", "build", "-o", name]

    def clean(self):
        """Empties every cache a first build fills."""
        if self.lang == "rust":
            shutil.rmtree(self.dir / "target", ignore_errors=True)
        elif self.lang == "go":
            shutil.rmtree(self.gocache, ignore_errors=True)
        self.bin.unlink(missing_ok=True)

    def build(self):
        self.clean()
        return timed(self.build_cmd, env=self.env, cwd=self.dir)

    def run(self):
        return timed([str(self.bin)], cwd=self.dir)

    def startup(self):
        """One startup measurement: the median of 100 separately timed launches."""
        return statistics.median(self.run() for _ in range(LAUNCHES))

    def stripped_size(self):
        tmp = self.dir / "stripped"
        shutil.copy(self.bin, tmp)
        subprocess.run(["strip", str(tmp)], check=True, capture_output=True)
        return tmp.stat().st_size


def interleave(projects, f):
    """The timed rule: one untimed warm-up each, then 15 interleaved samples."""
    for p in projects:
        f(p)
    samples = {p.lang: [] for p in projects}
    for _ in range(RUNS):
        for p in projects:
            samples[p.lang].append(f(p))
    return {lang: summary(xs) for lang, xs in samples.items()}


def main():
    vow, out = os.path.abspath(sys.argv[1]), Path(sys.argv[2])
    root = Path(tempfile.mkdtemp(prefix="vow-baseline-"))
    hello = [Project(l, "hello", vow, root) for l in LANGS]
    fib = [Project(l, "fib", vow, root) for l in LANGS]

    results = {}
    print("compile time (hello world, clean release build)", file=sys.stderr)
    results["compile_hello"] = interleave(hello, Project.build)
    for p in hello + fib:
        p.build()
    results["binary_size"] = {p.lang: p.stripped_size() for p in fib}
    results["binary_size_hello"] = {p.lang: p.stripped_size() for p in hello}
    print("startup (hello world, 100 launches per sample)", file=sys.stderr)
    results["startup"] = interleave(hello, Project.startup)
    print("runtime (fib(40))", file=sys.stderr)
    results["fib40"] = interleave(fib, Project.run)

    pins = {
        "vow_commit": sh("git", "-C", str(HERE), "rev-parse", "HEAD"),
        "rustc": sh("rustc", "+stable", "--version"),
        "cargo": sh("cargo", "+stable", "--version"),
        "go": sh("go", "version"),
        "cc": sh("cc", "--version").splitlines()[0],
        "os": f"{platform.system()} {platform.mac_ver()[0] or platform.release()} {platform.machine()}",
        "cpu": sh("sysctl", "-n", "machdep.cpu.brand_string") if sys.platform == "darwin" else platform.processor(),
    }
    write(out, pins, results)
    shutil.rmtree(root)


def write(out, pins, r):
    lines = [
        "# Development baseline: one developer machine, not a dedicated runner,",
        "# and single programs rather than the benchmark suite, so these rows",
        "# are not scored. Produced by scorecard/baseline/run.py under the",
        "# timed rule of scorecard/metrics.toml.",
        "",
        "[pins]",
    ]
    lines += [f'{k} = "{v}"' for k, v in pins.items()]

    def timed_table(key, title, unit, scale, workload):
        lines.extend(["", f"[{key}]", f'name = "{title}"', f'unit = "{unit}"', f'workload = "{workload}"'])
        for lang in LANGS:
            s = r[key][lang]
            lines.append(
                f"{lang} = {{ median = {s['median'] * scale:.3f}, q1 = {s['q1'] * scale:.3f}, q3 = {s['q3'] * scale:.3f} }}"
            )

    timed_table("compile_hello", "Compile time", "seconds", 1,
                "hello world, clean release build with every build cache emptied before each run")
    timed_table("startup", "Startup time", "milliseconds", 1000,
                "hello world, release build; each sample is the median of 100 launches")
    timed_table("fib40", "Runtime", "seconds", 1, "naive recursive fib(40), release build")
    for key, prog in [("binary_size", "fib"), ("binary_size_hello", "hello world")]:
        lines.extend(["", f"[{key}]", 'name = "Binary size"', 'unit = "bytes"',
                      f'workload = "{prog}, release build, stripped; none of the three needs a library beyond the OS base install"'])
        lines += [f"{lang} = {r[key][lang]}" for lang in LANGS]
    out.write_text("\n".join(lines) + "\n")
    print(out.read_text())


if __name__ == "__main__":
    main()
