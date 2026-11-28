"""Time fresh development builds. Pass --compare for interleaved Rust and Go runs."""

import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

from generate import generate


def measure(root, language, command):
    project = root / language
    env = os.environ.copy()
    env.pop("RUSTC_WRAPPER", None)
    env.pop("RUSTC_WORKSPACE_WRAPPER", None)
    env["CARGO_TARGET_DIR"] = str(root / "cargo-target")
    env["GOCACHE"] = str(root / "go-cache")
    expected = (project / "expected.txt").read_text().strip()
    start = time.perf_counter()
    run = subprocess.run(
        command, cwd=project, env=env, stdout=subprocess.PIPE, check=True
    )
    elapsed = time.perf_counter() - start
    if run.stdout.decode().splitlines() != [expected]:
        raise ValueError(f"{language} checksum mismatch: {run.stdout!r}")
    return elapsed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("vow", type=Path, help="release build of the compiler")
    parser.add_argument("--compare", action="store_true")
    args = parser.parse_args()
    commands = {"vow": [str(args.vow.resolve(strict=True)), "run", "main.vow"]}
    if args.compare:
        commands.update(rust=["cargo", "run", "--quiet"], go=["go", "run", "."])
    samples = {lang: [] for lang in commands}
    for trial in range(16):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            for lang, command in commands.items():
                generate(root, lang, edited=False)
                if lang == "rust":
                    subprocess.run(
                        ["cargo", "generate-lockfile", "--offline"],
                        cwd=root / lang,
                        check=True,
                    )
                seconds = measure(root, lang, command)
                print(
                    f"{lang} trial {trial}: {seconds:.3f}s", file=sys.stderr, flush=True
                )
                if trial:
                    samples[lang].append(seconds)
    medians = {lang: statistics.median(values) for lang, values in samples.items()}
    print(json.dumps({"samples_seconds": samples, "median_seconds": medians}, indent=2))
    if medians["vow"] >= 1.0:
        raise SystemExit("Fresh Vow build missed the one-second target")


if __name__ == "__main__":
    main()
