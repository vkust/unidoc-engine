#!/usr/bin/env python3
"""Verify a packaged unidoc-engine archive and its sibling .sha256 file.

Checks the 100 MiB budget, strict archive entry names (forward slashes, no
absolute/traversal/directory/duplicate entries), the exact expected file set,
the model manifest (required fields + every model's size/SHA-256), license
coverage for every model file, relative Markdown links inside the shipped docs,
and the .sha256 checksum file.

Usage:
    python scripts/verify_package.py dist/unidoc-engine-0.2.0-windows-x64.zip --version 0.2.0
"""

from __future__ import annotations

import argparse
import hashlib
import json
import posixpath
import re
import sys
import zipfile
from pathlib import Path

MAX_BYTES = 104_857_600
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
REQUIRED_MODEL_FIELDS = ("file", "bytes", "sha256", "source", "license")
FIXED_ENTRIES = (
    "unidoc-engine.exe",
    "onnxruntime.dll",
    "onnxruntime_providers_shared.dll",
    "pdfium.dll",
    "LICENSE",
    "README.md",
    "THIRD_PARTY_LICENSES.txt",
    "docs/licenses.md",
    "models/manifest.json",
    "models/README.md",
)
TEXT_ENTRIES = (
    "LICENSE",
    "README.md",
    "THIRD_PARTY_LICENSES.txt",
    "docs/licenses.md",
    "models/README.md",
)
LINK_RE = re.compile(r"\]\(([^)\s]+)(?:\s+\"[^\"]*\")?\)")
SCHEME_RE = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:")


class PackageError(Exception):
    pass


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def check_relative_links(archive: zipfile.ZipFile, names: set[str], doc: str) -> None:
    try:
        text = archive.read(doc).decode("utf-8")
    except UnicodeDecodeError as exc:
        raise PackageError(f"{doc} is not valid UTF-8: {exc}") from exc
    base = posixpath.dirname(doc)
    for match in LINK_RE.finditer(text):
        target = match.group(1)
        if target.startswith("#") or SCHEME_RE.match(target):
            continue
        path = target.split("#", 1)[0].split("?", 1)[0]
        if not path:
            continue
        resolved = posixpath.normpath(posixpath.join(base, path))
        if resolved.startswith("../") or resolved == "..":
            raise PackageError(f"{doc} links outside the archive: {target!r}")
        if resolved not in names:
            raise PackageError(f"{doc} links to missing archive entry: {target!r}")


def verify(zip_path: Path, version: str | None) -> dict:
    if not zip_path.is_file():
        raise PackageError(f"archive not found: {zip_path}")
    if version is not None and zip_path.name != f"unidoc-engine-{version}-windows-x64.zip":
        raise PackageError(
            f"archive name {zip_path.name!r} does not match version {version!r}"
        )
    size = zip_path.stat().st_size
    if size > MAX_BYTES:
        raise PackageError(
            f"archive is {size} bytes, above the {MAX_BYTES}-byte (100 MiB) limit"
        )
    digest = sha256_file(zip_path)

    sha_path = zip_path.with_name(zip_path.name + ".sha256")
    if not sha_path.is_file():
        raise PackageError(f"missing checksum file: {sha_path}")
    try:
        checksum_text = sha_path.read_text(encoding="utf-8")
    except UnicodeDecodeError as exc:
        raise PackageError(f"{sha_path} is not valid UTF-8: {exc}") from exc
    checksum_lines = [
        line.strip()
        for line in checksum_text.splitlines()
        if line.strip()
    ]
    if len(checksum_lines) != 1:
        raise PackageError(f"{sha_path} must contain exactly one checksum line")
    checksum_match = re.fullmatch(r"([0-9a-f]{64})  (\S+)", checksum_lines[0])
    if not checksum_match:
        raise PackageError(f"{sha_path} is not in '<sha256>  <filename>' format")
    if checksum_match.group(1) != digest:
        raise PackageError(
            f"sha256 file mismatch: archive is {digest}, file says {checksum_match.group(1)}"
        )
    if checksum_match.group(2) != zip_path.name:
        raise PackageError(
            f"sha256 file names {checksum_match.group(2)!r}, expected {zip_path.name!r}"
        )

    with zipfile.ZipFile(zip_path) as archive:
        bad = archive.testzip()
        if bad is not None:
            raise PackageError(f"corrupt zip entry: {bad}")
        names: list[str] = []
        info_by_name: dict[str, zipfile.ZipInfo] = {}
        for info in archive.infolist():
            name = info.filename
            if info.is_dir():
                raise PackageError(f"directory entry in archive: {name!r}")
            if "\\" in name:
                raise PackageError(f"zip entry uses backslash: {name!r}")
            if name.startswith("/"):
                raise PackageError(f"zip entry is absolute: {name!r}")
            if any(part in ("", ".", "..") for part in name.split("/")):
                raise PackageError(f"unsafe zip entry name: {name!r}")
            if info.flag_bits & 0x1:
                raise PackageError(f"encrypted zip entry: {name!r}")
            if name in info_by_name:
                raise PackageError(f"duplicate zip entry: {name!r}")
            names.append(name)
            info_by_name[name] = info

        if "models/manifest.json" not in info_by_name:
            raise PackageError("missing models/manifest.json")
        try:
            manifest = json.loads(archive.read("models/manifest.json").decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise PackageError(f"invalid models/manifest.json: {exc}") from exc
        if not isinstance(manifest, dict):
            raise PackageError("models/manifest.json must be a JSON object")
        models = manifest.get("models")
        if not isinstance(models, list) or not models:
            raise PackageError("models/manifest.json lists no models")

        model_checks: dict[str, tuple[int, str]] = {}
        for entry in models:
            label = entry.get("name") if isinstance(entry, dict) else None
            if not isinstance(entry, dict):
                raise PackageError("models/manifest.json contains a non-object entry")
            for field in REQUIRED_MODEL_FIELDS:
                value = entry.get(field)
                if value is None or (isinstance(value, str) and not value.strip()):
                    raise PackageError(
                        f"models/manifest.json entry {label or '?'} is missing required field {field!r}"
                    )
            file_name = entry["file"]
            if (
                not isinstance(file_name, str)
                or not file_name
                or "/" in file_name
                or "\\" in file_name
                or file_name in (".", "..")
            ):
                raise PackageError(f"unsafe model file name in manifest: {file_name!r}")
            if not isinstance(entry["bytes"], int) or isinstance(entry["bytes"], bool) or entry["bytes"] <= 0:
                raise PackageError(f"invalid bytes for model file {file_name!r}")
            sha = str(entry["sha256"]).lower()
            if not SHA256_RE.fullmatch(sha):
                raise PackageError(f"invalid sha256 for model file {file_name!r}")
            entry_name = f"models/{file_name}"
            if entry_name in model_checks:
                raise PackageError(f"duplicate model file in manifest: {file_name!r}")
            model_checks[entry_name] = (entry["bytes"], sha)

        expected = set(FIXED_ENTRIES) | set(model_checks)
        missing = sorted(expected - set(names))
        unexpected = sorted(set(names) - expected)
        if missing:
            raise PackageError("missing required entries: " + ", ".join(missing))
        if unexpected:
            raise PackageError("unexpected entries: " + ", ".join(unexpected))
        if "docs/benchmark.md" in info_by_name:
            raise PackageError("docs/benchmark.md must not be shipped (self-referential)")

        for name, (expected_bytes, expected_sha) in sorted(model_checks.items()):
            data = archive.read(name)
            if len(data) != expected_bytes:
                raise PackageError(
                    f"size mismatch for {name}: expected {expected_bytes}, got {len(data)}"
                )
            actual_sha = hashlib.sha256(data).hexdigest()
            if actual_sha != expected_sha:
                raise PackageError(
                    f"SHA-256 mismatch for {name}: expected {expected_sha}, got {actual_sha}"
                )

        for name in TEXT_ENTRIES:
            if not archive.read(name).strip():
                raise PackageError(f"archive entry is empty: {name}")
        for name in FIXED_ENTRIES:
            if name not in TEXT_ENTRIES and info_by_name[name].file_size <= 0:
                raise PackageError(f"archive entry is empty: {name}")

        try:
            licenses = archive.read("THIRD_PARTY_LICENSES.txt").decode("utf-8")
        except UnicodeDecodeError as exc:
            raise PackageError(f"THIRD_PARTY_LICENSES.txt is not valid UTF-8: {exc}") from exc
        for entry_name in sorted(model_checks):
            if entry_name not in licenses:
                raise PackageError(
                    f"THIRD_PARTY_LICENSES.txt does not list {entry_name}"
                )

        name_set = set(names)
        for doc in ("README.md", "docs/licenses.md"):
            check_relative_links(archive, name_set, doc)

    return {
        "entries": len(names),
        "size": size,
        "sha256": digest,
        "models": len(model_checks),
        "sha256_file": str(sha_path),
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("zip_path", help="path to unidoc-engine-<ver>-windows-x64.zip")
    parser.add_argument(
        "--version",
        help="expected release version (checks the archive file name)",
    )
    args = parser.parse_args(argv)
    try:
        result = verify(Path(args.zip_path), args.version)
    except (OSError, PackageError, zipfile.BadZipFile, UnicodeDecodeError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    print(f"archive: {args.zip_path}")
    print(f"entries: {result['entries']}")
    print(f"models: {result['models']}")
    print(f"size: {result['size']} bytes ({result['size'] / (1024 * 1024):.2f} MiB)")
    print(f"sha256: {result['sha256']}")
    print(f"sha256 file: {result['sha256_file']}")
    print("package verified")
    return 0


if __name__ == "__main__":
    sys.exit(main())
