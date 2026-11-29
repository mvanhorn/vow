"""Measure stripped executables and their bundled libraries on the CI hosts."""

import os
from pathlib import Path
import platform
import statistics
import subprocess
import tempfile
import tomllib


def base_library(name, system):
    if system == "Darwin":
        return name.startswith(("/usr/lib/", "/System/Library/Frameworks/"))
    if system == "Windows":
        dll = name.lower()
        return dll.startswith(("api-ms-win-", "ext-ms-win-")) or dll in {
            "advapi32.dll", "bcrypt.dll", "bcryptprimitives.dll", "crypt32.dll",
            "dbghelp.dll", "kernel32.dll", "kernelbase.dll", "msvcrt.dll",
            "ntdll.dll", "ole32.dll", "psapi.dll", "rpcrt4.dll", "secur32.dll",
            "shell32.dll", "ucrtbase.dll", "user32.dll", "userenv.dll", "ws2_32.dll",
        }
    if system == "Linux":
        return name in {
            "libc.so.6", "libdl.so.2", "libgcc_s.so.1", "libm.so.6",
            "libpthread.so.0", "librt.so.1", "ld-linux-x86-64.so.2",
            "ld-linux-aarch64.so.1",
        }
    raise ValueError(f"Unsupported size measurement host: {system}")


def shipped_files(executable, tools, scratch):
    files = {}
    pending = [executable]
    while pending:
        path = pending.pop().resolve(strict=True)
        if path in files:
            continue
        output = subprocess.check_output([tools / "llvm-readobj", "--needed-libs", path], text=True)
        lines = output.splitlines()
        start = lines.index("NeededLibraries [") + 1
        imports = [line.strip() for line in lines[start:lines.index("]", start)]]
        stripped = scratch / "stripped"
        subprocess.run([tools / "llvm-strip", "--strip-all", "-o", stripped, path], check=True)
        files[path] = {"bytes": stripped.stat().st_size, "imports": imports}
        stripped.unlink()
        for name in imports:
            if base_library(name, platform.system()):
                continue
            # The benchmark builders ship one directory. Only count actual
            # bundled files. An unresolved dependency invalidates the sample.
            relative = name.removeprefix("@loader_path/").removeprefix("@executable_path/")
            lib = executable.parent / relative
            if Path(relative).name != relative or not lib.is_file():
                raise ValueError(f"{path.name} requires unaccounted library {name}")
            pending.append(lib)
    return {path.name: details for path, details in files.items()}


def measure_sizes(programs, workloads, languages):
    tools = Path(os.environ["LLVM_SYS_231_PREFIX"]) / "bin"
    metrics = Path(__file__).resolve().parents[1] / "scorecard" / "metrics.toml"
    with metrics.open("rb") as f:
        vectors = tomllib.load(f)["vector"]
    rule = next(vector for vector in vectors if vector["id"] == "binary_size")
    limit = 1 + rule["margin_by_group"]["pr5"]
    with tempfile.TemporaryDirectory() as temp:
        files = {
            n: {lang: shipped_files(programs[n, lang], tools, Path(temp)) for lang in languages}
            for n in workloads
        }
    means = {
        lang: statistics.geometric_mean(
            sum(file["bytes"] for file in files[n][lang].values()) for n in workloads
        )
        for lang in languages
    }
    ratios = {lang: means["vow"] / means[lang] for lang in ("rust", "go")}
    return {
        "files": files,
        "suite_bytes": means,
        "ratios": ratios,
        "limit": limit,
        "missed": [lang for lang, ratio in ratios.items() if ratio > limit],
    }
