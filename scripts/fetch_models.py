#!/usr/bin/env python3
"""Download and verify the OCR ONNX models listed in models/manifest.json.

Weights only: the PaddleOCR/RapidOCR training and inference code is not used,
only the Apache-2.0 ONNX model files and character dictionaries.

Usage:
    python scripts/fetch_models.py [--out models] [--manifest models/manifest.json]

Every file is checked against the byte size and SHA-256 recorded in the
manifest before and after the download. Repeated runs are idempotent: files
that already match are kept and not downloaded again.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys
import urllib.request
from pathlib import Path

CHUNK = 256 * 1024


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(CHUNK), b""):
            digest.update(chunk)
    return digest.hexdigest()


def matches(path: Path, entry: dict) -> bool:
    if not path.is_file():
        return False
    if path.stat().st_size != int(entry["bytes"]):
        return False
    return sha256_file(path) == str(entry["sha256"]).lower()


def download(url: str, target: Path, expected_bytes: int, name: str) -> None:
    partial = target.with_name(target.name + ".part")
    if partial.exists():
        partial.unlink()
    request = urllib.request.Request(
        url, headers={"User-Agent": "unidoc-model-fetcher/1.0"}
    )
    print(f"fetch {name}: {url}", file=sys.stderr)
    try:
        with urllib.request.urlopen(request, timeout=120) as response, partial.open("wb") as out:
            total = 0
            reported = 0
            while True:
                chunk = response.read(CHUNK)
                if not chunk:
                    break
                out.write(chunk)
                total += len(chunk)
                if total - reported >= 4 * 1024 * 1024 or total == expected_bytes:
                    print(
                        f"  {name}: {total / (1024 * 1024):.1f} MiB / "
                        f"{expected_bytes / (1024 * 1024):.1f} MiB",
                        file=sys.stderr,
                    )
                    reported = total
    except Exception:
        if partial.exists():
            partial.unlink()
        raise
    actual = partial.stat().st_size
    if actual != expected_bytes:
        partial.unlink()
        raise RuntimeError(
            f"{name}: size mismatch: expected {expected_bytes} bytes, got {actual}"
        )
    os.replace(partial, target)


def main(argv: list[str] | None = None) -> int:
    root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default="models", help="output directory (default: models)")
    parser.add_argument(
        "--manifest",
        default=str(root / "models" / "manifest.json"),
        help="path to manifest.json",
    )
    args = parser.parse_args(argv)

    manifest_path = Path(args.manifest)
    out_dir = Path(args.out)
    out_dir.mkdir(parents=True, exist_ok=True)
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    models = manifest.get("models")
    if not isinstance(models, list) or not models:
        print(f"error: {manifest_path} has no models", file=sys.stderr)
        return 1

    for entry in models:
        name = str(entry["name"])
        file_name = str(entry["file"])
        # Model files live directly inside the output directory; reject paths.
        if Path(file_name).name != file_name or file_name in ("", ".", ".."):
            print(f"error: unsafe file name in manifest: {file_name!r}", file=sys.stderr)
            return 1
        expected_bytes = int(entry["bytes"])
        expected_sha = str(entry["sha256"]).lower()
        if expected_bytes <= 0 or len(expected_sha) != 64:
            print(f"error: bad manifest entry for {name}", file=sys.stderr)
            return 1
        target = out_dir / file_name
        if matches(target, entry):
            print(f"ok {name} ({file_name})", file=sys.stderr)
            continue
        if target.exists():
            print(f"stale {name} ({file_name}): re-downloading", file=sys.stderr)
            target.unlink()
        try:
            download(str(entry["source"]), target, expected_bytes, name)
        except Exception as exc:
            print(f"error: failed to fetch {name}: {exc}", file=sys.stderr)
            return 1
        actual_sha = sha256_file(target)
        if actual_sha != expected_sha:
            target.unlink()
            print(
                f"error: sha256 mismatch for {name}: expected {expected_sha}, got {actual_sha}",
                file=sys.stderr,
            )
            return 1
        print(f"ok {name} ({file_name}) sha256 {actual_sha}", file=sys.stderr)

    print(f"all {len(models)} model files verified in {out_dir}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
