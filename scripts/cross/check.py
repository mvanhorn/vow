#!/usr/bin/env python3
"""Verifies cross-built smoke binaries and runs the ones this host can.

Usage: check.py <dir> --run <target>... [--qemu] [--llvm]

<dir> holds smoke binaries named smoke-<target>-<profile>[.exe], built from
scripts/cross/smoke.vow on any host. Every binary's header is checked
against its target: format, architecture, static or dynamic linking, the
macOS code signature and, on Windows, that it imports only DLLs the OS
ships. Each target named with --run is then run (natively, under Rosetta,
or under qemu-user with --qemu) and its output compared with smoke.out.
Exits nonzero on any failure, or when a --run target has no binary.
"""

import re
import struct
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
EXPECTED = (HERE / "smoke.out").read_text()
PANIC = HERE.parents[1] / "conformance/run/panic_trace.vow"
PANIC_OUT = PANIC.with_suffix(".out").read_text()
PANIC_ERR = "".join(
    ("  " if line.startswith("// stderr: at ") else "") + line.removeprefix("// stderr: ")
    for line in PANIC.read_text().splitlines(keepends=True) if line.startswith("// stderr: ")
)
TARGETS = [
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-gnullvm",
    "aarch64-pc-windows-gnullvm",
]
# DLLs every supported Windows ships, by exact name, and the API sets that
# forward to the UCRT and the core system DLLs.
SYSTEM_DLLS = {f"{n}.dll" for n in (
    "kernel32", "ntdll", "advapi32", "shell32", "user32", "ws2_32", "userenv",
    "bcrypt", "bcryptprimitives", "secur32", "crypt32", "ncrypt", "ole32",
    "oleaut32", "dbghelp", "ucrtbase")}
API_SET = re.compile(r"api-ms-win-(crt|core)-[a-z0-9-]+-l\d+-\d+-\d+\.dll")
PROFILES = ("release", "debug")


def elf(b, target):
    if b[:4] != b"\x7fELF" or b[4] != 2:
        return "not a 64-bit ELF file"
    (machine,) = struct.unpack_from("<H", b, 18)
    want = 0xB7 if target.startswith("aarch64") else 0x3E
    if machine != want:
        return f"ELF machine {machine:#x}, expected {want:#x}"
    phoff, = struct.unpack_from("<Q", b, 32)
    phentsize, phnum = struct.unpack_from("<HH", b, 54)
    interp = None
    for i in range(phnum):
        off = phoff + i * phentsize
        ptype, = struct.unpack_from("<I", b, off)
        if ptype == 3:  # PT_INTERP
            o, = struct.unpack_from("<Q", b, off + 8)
            n, = struct.unpack_from("<Q", b, off + 32)
            interp = b[o:o + n].rstrip(b"\0").decode()
    if "musl" in target and interp is not None:
        return f"musl build is dynamic (interpreter {interp})"
    if "gnu" in target:
        want = "/lib/ld-linux-aarch64.so.1" if target.startswith("aarch64") else "/lib64/ld-linux-x86-64.so.2"
        if interp != want:
            return f"glibc build has interpreter {interp}, expected {want}"
    return None


def macho(b, target):
    magic, cpu = struct.unpack_from("<II", b, 0)
    if magic != 0xFEEDFACF:
        return "not a 64-bit Mach-O file"
    want = 0x0100000C if target.startswith("aarch64") else 0x01000007
    if cpu != want:
        return f"Mach-O CPU {cpu:#x}, expected {want:#x}"
    ncmds, = struct.unpack_from("<I", b, 16)
    off, signed = 32, False
    for _ in range(ncmds):
        cmd, size = struct.unpack_from("<II", b, off)
        signed |= cmd == 0x1D  # LC_CODE_SIGNATURE
        off += size
    if target.startswith("aarch64") and not signed:
        return "arm64 Mach-O file has no code signature, so macOS will not run it"
    return None


def pe(b, target):
    if b[:2] != b"MZ":
        return "not a PE file"
    pe_off, = struct.unpack_from("<I", b, 0x3C)
    if b[pe_off:pe_off + 4] != b"PE\0\0":
        return "no PE signature"
    machine, nsec = struct.unpack_from("<HH", b, pe_off + 4)
    want = 0xAA64 if target.startswith("aarch64") else 0x8664
    if machine != want:
        return f"PE machine {machine:#x}, expected {want:#x}"
    opt_size, = struct.unpack_from("<H", b, pe_off + 20)
    opt = pe_off + 24
    if struct.unpack_from("<H", b, opt)[0] != 0x20B:
        return "not a PE32+ file"
    subsystem, = struct.unpack_from("<H", b, opt + 68)
    if subsystem != 3:
        return f"subsystem {subsystem}, expected the console subsystem"
    imp_rva, = struct.unpack_from("<I", b, opt + 112 + 8)
    sections = []
    for i in range(nsec):
        s = opt + opt_size + i * 40
        vsize, va, rsize, raw = struct.unpack_from("<IIII", b, s + 8)
        sections.append((va, max(vsize, rsize), raw))

    def at(rva):
        for va, size, raw in sections:
            if va <= rva < va + size:
                return rva - va + raw
        raise ValueError(f"RVA {rva:#x} is in no section")

    dlls, d = [], at(imp_rva)
    while True:
        name_rva, = struct.unpack_from("<I", b, d + 12)
        if name_rva == 0:
            break
        n = at(name_rva)
        dlls.append(b[n:b.index(b"\0", n)].decode().lower())
        d += 20
    odd = [x for x in dlls if x not in SYSTEM_DLLS and not API_SET.fullmatch(x)]
    if odd:
        return f"imports DLLs Windows does not ship: {', '.join(odd)}"
    return None


def check_header(path, target):
    b = path.read_bytes()
    if "linux" in target:
        return elf(b, target)
    if "apple" in target:
        return macho(b, target)
    return pe(b, target)


def runner(target, qemu):
    host = sys.platform
    if "linux" in target and host.startswith("linux"):
        if target.startswith("x86_64"):
            return []
        if qemu:
            return ["qemu-aarch64", "-L", "/usr/aarch64-linux-gnu"]
    if "apple" in target and host == "darwin":
        return ["arch", "-x86_64"] if target.startswith("x86_64") else []
    if "windows" in target and host == "win32":
        return []
    return None


def main():
    args = sys.argv[1:]
    d = Path(args[0])
    qemu = "--qemu" in args
    run = [a for a in args[1:] if a in TARGETS]
    failed, ran = [], set()
    symbols = set()
    if "--llvm" in args:
        for target in TARGETS:
            for profile in ("llvm", "panic"):
                name = f"smoke-{target}-{profile}"
                if "windows" in target:
                    pdb = d / (name + ".exe.pdb")
                    symbols.add(pdb)
                    if not pdb.is_file():
                        failed.append(f"{pdb.name}: missing PDB")
                    else:
                        with pdb.open("rb") as f:
                            if f.read(32) != b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0":
                                failed.append(f"{pdb.name}: invalid PDB header")
                elif "apple" in target:
                    bundle = d / (name + ".dSYM")
                    symbols.add(bundle)
                    dwarf = bundle / "Contents/Resources/DWARF" / name
                    if not dwarf.is_file():
                        failed.append(f"{bundle.name}: missing DWARF file")
                    else:
                        with dwarf.open("rb") as f:
                            header = f.read(16)
                        cpu = 0x0100000C if target.startswith("aarch64") else 0x01000007
                        # MH_DSYM is a Mach-O debug companion (file type 10).
                        fields = struct.unpack("<4I", header) if len(header) == 16 else ()
                        if not fields or (fields[0], fields[1], fields[3]) != (0xFEEDFACF, cpu, 10):
                            failed.append(f"{bundle.name}: invalid Mach-O debug companion for {target}")
    bins = sorted(p for p in d.iterdir() if p.name.startswith("smoke-") and p not in symbols)
    profiles = PROFILES + (("llvm", "panic") if "--llvm" in args else ())
    for p in bins:
        stem = p.name.removesuffix(".exe").removeprefix("smoke-")
        target, _, profile = stem.rpartition("-")
        if target not in TARGETS or profile not in profiles:
            failed.append(f"{p.name}: unknown target or profile")
            continue
        err = check_header(p, target)
        status = err or "header ok"
        if not err and target in run:
            cmd = runner(target, qemu)
            if cmd is None:
                err = status = "this host cannot run it"
            else:
                p.chmod(0o755)
                r = subprocess.run(cmd + [str(p.resolve())], capture_output=True, text=True, timeout=120)
                out = r.stdout.replace("\r\n", "\n")
                expected = (101, PANIC_OUT, PANIC_ERR) if profile == "panic" else (0, EXPECTED, "")
                if (r.returncode, out, r.stderr) != expected:
                    err = status = f"exit {r.returncode}, stdout {out!r}, stderr {r.stderr[-400:]!r}"
                else:
                    status = "ran ok"
                    ran.add(target)
        print(f"{p.name:50} {status}")
        if err:
            failed.append(f"{p.name}: {err}")
    for t in run:
        if t not in ran:
            failed.append(f"{t}: no binary ran")
    names = {p.name.removesuffix(".exe") for p in bins}
    for t in TARGETS:
        for prof in profiles:
            if f"smoke-{t}-{prof}" not in names:
                failed.append(f"smoke-{t}-{prof}: not built")
    if failed:
        print("\nFAILED:\n  " + "\n  ".join(failed))
        sys.exit(1)
    print(f"\n{len(bins)} binaries verified, {len(ran)} targets run")


if __name__ == "__main__":
    main()
