#!/usr/bin/env python3
"""Validate the workspace release version and compare it with a release tag.

Every crate under ``crates/*`` shares the release version. The version must be
strict SemVer 2.0 and must match the entries in ``Cargo.lock``, so the release
tag (``v<version>``), the packaged CLI (``unidoc-engine --version``) and the
archive name agree.

Usage:
    python scripts/check_version.py [--print]
    python scripts/check_version.py --expected v0.2.0
    python scripts/check_version.py --expected 0.2.0
"""

from __future__ import annotations

import argparse
import re
import sys
import tomllib
from pathlib import Path

# Official SemVer 2.0.0 grammar (https://semver.org/#is-there-a-suggested-regular-expression-regex-to-check-a-semver-string).
SEMVER_RE = re.compile(
    r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)"
    r"(?:-(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)"
    r"(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*)?"
    r"(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$"
)


def load_toml(path: Path) -> dict:
    return tomllib.loads(path.read_text(encoding="utf-8"))


def workspace_versions(root: Path) -> tuple[str, dict[str, str]]:
    crates_dir = root / "crates"
    if not crates_dir.is_dir():
        raise ValueError(f"missing crates directory: {crates_dir}")
    versions: dict[str, str] = {}
    for cargo_toml in sorted(crates_dir.glob("*/Cargo.toml")):
        package = load_toml(cargo_toml).get("package") or {}
        name = package.get("name")
        version = package.get("version")
        if not isinstance(name, str) or not isinstance(version, str):
            raise ValueError(f"{cargo_toml} has no [package] name/version")
        versions[name] = version
    if "unidoc-cli" not in versions:
        raise ValueError("crates/unidoc-cli/Cargo.toml is missing")
    cli_version = versions["unidoc-cli"]
    if not SEMVER_RE.fullmatch(cli_version):
        raise ValueError(f"unidoc-cli version {cli_version!r} is not strict SemVer")
    for name, version in sorted(versions.items()):
        if version != cli_version:
            raise ValueError(
                f"crate {name} version {version!r} differs from unidoc-cli {cli_version!r}"
            )
    lock_path = root / "Cargo.lock"
    if not lock_path.is_file():
        raise ValueError(f"missing lockfile: {lock_path}")
    lock = load_toml(lock_path)
    locked = {
        package.get("name"): package.get("version")
        for package in lock.get("package", [])
    }
    for name, version in sorted(versions.items()):
        if locked.get(name) != version:
            raise ValueError(
                f"Cargo.lock has {name} {locked.get(name)!r}, expected {version!r}; "
                "run cargo metadata/check to refresh the lockfile"
            )
    return cli_version, versions


def check_expected(version: str, expected: str) -> str:
    tag_version = expected[1:] if expected.startswith("v") else expected
    if not SEMVER_RE.fullmatch(tag_version):
        kind = "tag" if expected.startswith("v") else "expected version"
        raise ValueError(f"{kind} {expected!r} is not strict SemVer")
    if tag_version != version:
        raise ValueError(
            f"version mismatch: workspace is {version}, expected {tag_version}"
        )
    return tag_version


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--print",
        action="store_true",
        dest="print_version",
        help="print the validated version (for workflow outputs)",
    )
    parser.add_argument(
        "--expected",
        help="release tag (v<version>) or exact version that must match",
    )
    args = parser.parse_args(argv)
    root = Path(__file__).resolve().parent.parent
    try:
        version, _ = workspace_versions(root)
        if args.expected is not None:
            check_expected(version, args.expected)
    except (OSError, ValueError, tomllib.TOMLDecodeError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    if args.print_version:
        print(version)
    else:
        print(f"ok: workspace version {version} matches Cargo.lock")
    return 0


if __name__ == "__main__":
    sys.exit(main())
