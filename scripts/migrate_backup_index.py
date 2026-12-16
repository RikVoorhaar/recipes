#!/usr/bin/env python3
"""One-time adoption of files explicitly listed by a verified legacy manifest."""
import hashlib
import json
from pathlib import Path
import sys

from apply_book_archive import INDEX, MAX_BYTES, MAX_FILES, path_name, safe_path


def unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate manifest key")
        result[key] = value
    return result


def migrate(repo):
    current = safe_path(Path(repo), "book/current")
    index = safe_path(current, INDEX)
    if index.exists():
        raise ValueError("ownership index already exists")
    manifest = safe_path(current, "manifest.json")
    if not manifest.is_file() or manifest.stat().st_size > MAX_BYTES:
        raise ValueError("missing or oversized legacy manifest")
    value = json.loads(manifest.read_bytes(), object_pairs_hook=unique)
    files = value.get("files") if isinstance(value, dict) else None
    if not isinstance(files, dict) or len(files) >= MAX_FILES:
        raise ValueError("invalid legacy files list")
    total = manifest.stat().st_size
    names = {"manifest.json"}
    for name, digest in files.items():
        if (not isinstance(name, str) or path_name(name) != name or name in names
                or not isinstance(digest, str) or len(digest) != 64
                or any(c not in "0123456789abcdef" for c in digest)):
            raise ValueError("invalid legacy file entry")
        path = safe_path(current, name)
        if not path.is_file():
            raise ValueError("legacy file missing")
        total += path.stat().st_size
        if total > MAX_BYTES:
            raise ValueError("legacy files exceed size limit")
        hasher = hashlib.sha256()
        with path.open("rb") as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                hasher.update(chunk)
        if hasher.hexdigest() != digest:
            raise ValueError("legacy file checksum mismatch")
        names.add(name)
    # No file is changed until the entire legacy snapshot has been validated.
    with index.open("x") as stream:
        json.dump(sorted(names), stream, indent=2)
        stream.write("\n")


if __name__ == "__main__":
    try:
        if len(sys.argv) != 2:
            raise ValueError("usage: migrate_backup_index.py CHECKOUT")
        migrate(sys.argv[1])
    except (OSError, ValueError) as error:
        print(f"ownership migration failed: {error}", file=sys.stderr)
        sys.exit(1)
