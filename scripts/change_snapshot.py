"""Plan a checked rename and materialize the reviewed change in a fresh source tree."""
import argparse
import collections
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def snapshot(project, out):
    if (project / "vow.toml").exists() or not (project / "main.vow").is_file():
        raise ValueError("transaction prototype requires a standalone Vow directory")
    hashes = {}
    for source in sorted(project.rglob("*")):
        if source.is_symlink():
            raise ValueError(f"symlink unsupported in checked snapshot: {source}")
        if source.name == "vow.toml":
            raise ValueError("nested packages unsupported")
        if source.is_file() and source.suffix == ".vow":
            name = source.relative_to(project)
            target = out / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, target)
            hashes[name.as_posix()] = digest(target)
    return hashes


def query(vow, source, symbol, new=None):
    args = [vow, "query", "change", "--symbol", symbol, source]
    if new is not None:
        args.extend(["--rename-to", new])
    return json.loads(subprocess.check_output(args))


def plan(vow, project, tmp, symbol, new):
    files = snapshot(project, tmp)
    return reviewed_plan(vow, tmp, files, digest(vow), symbol, new)


def reviewed_plan(vow, tree, files, compiler, symbol, new):
    rename = query(vow, tree, symbol, new)["rename"]
    return {"schema": 1, "symbol": symbol, "compiler_sha256": compiler,
            "sources_sha256": files, "rename": rename}


def apply(vow, project, *plans):
    root = Path(tempfile.mkdtemp(prefix="vow-change-"))
    try:
        if not plans:
            raise ValueError("supply at least one reviewed plan")
        files = snapshot(project, root)
        compiler = digest(vow)
        by_file = collections.defaultdict(list)
        names = set()
        targets = []
        for expected in plans:
            symbol = expected["symbol"]
            new = expected["rename"]["new"]
            actual = reviewed_plan(vow, root, files, compiler, symbol, new)
            if actual != expected:
                raise ValueError("stale or altered plan; generate a new plan for review")
            rename = actual["rename"]
            old = rename["old"]
            if names.intersection((old, new)):
                raise ValueError(f"conflicting rename involving {old} or {new}")
            names.update((old, new))
            targets.append(symbol.rsplit("::", 1)[0] + "::" + new)
            for name, start, end in rename["edits"]:
                by_file[name].append((start, end, old.encode(), new.encode()))
        for name, edits in by_file.items():
            path = root / name
            data = path.read_bytes()
            boundary = len(data)
            for start, end, old, new in sorted(edits, reverse=True):
                if not 0 <= start < end <= boundary or data[start:end] != old:
                    raise ValueError(f"overlapping or invalid source edit in {name}")
                data = data[:start] + new + data[end:]
                boundary = start
            path.write_bytes(data)
        for target in targets:
            query(vow, root, target)
    except BaseException:
        shutil.rmtree(root)
        raise
    return root


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--vow", required=True, type=Path)
    subs = parser.add_subparsers(dest="mode", required=True)
    p = subs.add_parser("plan")
    p.add_argument("project", type=Path)
    p.add_argument("symbol")
    p.add_argument("new")
    p = subs.add_parser("apply")
    p.add_argument("project", type=Path)
    p.add_argument("plans", type=Path, nargs="+")
    args = parser.parse_args()
    vow = args.vow.resolve(strict=True)
    if args.mode == "apply":
        print(apply(vow, args.project, *(json.loads(path.read_text()) for path in args.plans)))
    else:
        with tempfile.TemporaryDirectory() as work:
            print(json.dumps(plan(vow, args.project, Path(work), args.symbol, args.new), indent=2))


if __name__ == "__main__":
    try:
        main()
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError) as exc:
        sys.exit(str(exc))
