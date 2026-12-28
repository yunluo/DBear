#!/usr/bin/env python3
"""Write a copy of Cargo.lock pruned to the Windows release build's dependency graph.

DBear ships only the Windows x64 archive (`cargo build --release --locked --target
x86_64-pc-windows-msvc -p dbear-app`). Cargo.lock is target-independent: it also carries the
Linux/macOS/WASM/Android side of cross-platform crates (gpui's platform split, D-Bus/atspi/
ashpd/zbus, objc2, ...) and optional dependencies that the release never builds.
`cargo audit --file Cargo.lock` checks all of them, so an advisory in code that is not compiled
into DBear.exe (for example RUSTSEC-2026-0724 in the Linux-only zbus 5.19.0) would fail the
release gate.

This script runs `cargo tree -p dbear-app --edges normal,build --target
x86_64-pc-windows-msvc` to get the packages that actually go into the release binary, keeps the
matching `[[package]]` blocks of Cargo.lock with their `dependencies` lists trimmed to the kept
packages, and writes the pruned lock file for `cargo audit --file`.

Usage: windows_audit_lock.py <Cargo.lock> <out.lock>
"""

import re
import subprocess
import sys
from pathlib import Path

TARGET = "x86_64-pc-windows-msvc"
PACKAGE = "dbear-app"
DEPENDENCIES = re.compile(r"^dependencies = \[\n((?:.*\n)*?)\]\n", re.MULTILINE)


def release_packages(manifest_dir: Path) -> set[tuple[str, str]]:
    result = subprocess.run(
        [
            "cargo",
            "tree",
            "--locked",
            "--target",
            TARGET,
            "-p",
            PACKAGE,
            "--edges",
            "normal,build",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ],
        cwd=manifest_dir,
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        sys.stderr.write(result.stderr)
        raise SystemExit("cargo tree failed")
    packages: set[tuple[str, str]] = set()
    for line in result.stdout.splitlines():
        parts = line.split()
        # `{p}` lines look like `name v1.2.3 (source)` / `name v1.2.3 (*)` / `name v1.2.3`.
        if len(parts) >= 2 and parts[1].startswith("v"):
            packages.add((parts[0], parts[1][1:]))
    if not packages:
        raise SystemExit("cargo tree returned no packages")
    return packages


def prune_dependencies(block: str, kept: set[tuple[str, str]]) -> str:
    """Drop dependency entries whose package was pruned (other-target-only dependencies).

    cargo-audit resolves every `dependencies` entry against the packages in the lock file, so
    a kept package that also lists a Linux/macOS-only dependency must lose that entry.
    """
    names = {name for name, _ in kept}
    match = DEPENDENCIES.search(block)
    if match is None:
        return block
    lines = []
    for raw in match.group(1).splitlines():
        fields = raw.strip().rstrip(",").strip('"').split()
        if not fields:
            continue
        if len(fields) == 1:
            if fields[0] in names:
                lines.append(raw)
        elif (fields[0], fields[1]) in kept:
            lines.append(raw)
    replacement = ""
    if lines:
        replacement = "dependencies = [\n" + "\n".join(lines) + "\n]\n"
    return block[: match.start()] + replacement + block[match.end() :]


def main() -> None:
    if len(sys.argv) != 3:
        raise SystemExit("usage: windows_audit_lock.py <Cargo.lock> <out.lock>")
    lock_path = Path(sys.argv[1]).resolve()
    out_path = Path(sys.argv[2])

    packages = release_packages(lock_path.parent)

    text = lock_path.read_text(encoding="utf-8")
    parts = text.split("[[package]]")
    header = parts[0]
    selected = []
    total = 0
    for block in parts[1:]:
        total += 1
        name = re.search(r'^name = "([^"]+)"$', block, re.MULTILINE)
        version = re.search(r'^version = "([^"]+)"$', block, re.MULTILINE)
        if name and version and (name.group(1), version.group(1)) in packages:
            selected.append(block)
    kept = {
        (
            re.search(r'^name = "([^"]+)"$', block, re.MULTILINE).group(1),
            re.search(r'^version = "([^"]+)"$', block, re.MULTILINE).group(1),
        )
        for block in selected
    }
    pruned = ["[[package]]" + prune_dependencies(block, kept) for block in selected]

    out_path.write_text(header + "".join(pruned), encoding="utf-8")
    print(
        f"{TARGET} {PACKAGE} graph: kept {len(pruned)} of {total} packages -> {out_path}"
    )


if __name__ == "__main__":
    main()
