#!/usr/bin/env python3
"""Apply a complete app-produced tar to a fresh data-repository checkout.

The index is deliberately independent of the app's manifest format. An existing
unindexed tree is not adopted automatically: it may contain unrelated files.
"""
import json
from pathlib import Path, PurePosixPath
import stat
import sys
import tarfile

INDEX = ".backup-files.json"
MAX_FILES = 10000
MAX_BYTES = 256 * 1024 * 1024


def fail(message):
    raise ValueError(message)


def path_name(name):
    # tar writers commonly prefix every member with "./".
    while name.startswith("./"):
        name = name[2:]
    if not name or name == ".":
        return None
    parts = name.split("/")
    if (name.startswith("/") or "\\" in name or
            any(part in ("", ".", "..", ".git") for part in parts)):
        fail("unsafe archive path")
    if parts[0] == INDEX:
        fail("reserved archive path")
    return "/".join(parts)


def read_archive(path):
    files = {}
    seen = set()
    total = 0
    with tarfile.open(path, "r:") as archive:
        for member in archive:
            name = path_name(member.name.rstrip("/") if member.isdir() else member.name)
            if name is None:
                if not member.isdir():
                    fail("invalid archive root")
                continue
            if name in seen:
                fail("duplicate archive path")
            seen.add(name)
            if len(seen) > MAX_FILES:
                fail("archive contains too many entries")
            if member.isdir():
                continue
            if not member.isfile() or member.size < 0:
                fail("archive contains a link or special file")
            total += member.size
            if total > MAX_BYTES:
                fail("archive exceeds size limit")
            source = archive.extractfile(member)
            if source is None:
                fail("unreadable archive member")
            data = source.read(member.size + 1)
            if len(data) != member.size:
                fail("truncated archive member")
            files[name] = data
    if "manifest.json" not in files:
        fail("archive is missing manifest.json")
    return files


def safe_path(root, name):
    path = root
    for part in PurePosixPath(name).parts:
        path = path / part
        try:
            mode = path.lstat().st_mode
        except FileNotFoundError:
            continue
        if stat.S_ISLNK(mode) or not (stat.S_ISDIR(mode) or stat.S_ISREG(mode)):
            fail("unsafe checkout path")
    return path


def normalized_manifest(data):
    try:
        value = json.loads(data)
        if not isinstance(value, dict):
            return data
        value.pop("exported_at", None)
        value.pop("app_version", None)
        return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()
    except (ValueError, UnicodeDecodeError):
        return data


def apply(repo, archive):
    files = read_archive(archive)
    repo = Path(repo)
    current = safe_path(repo, "book/current")
    index = safe_path(current, INDEX)
    old = set()
    if index.exists():
        value = json.loads(index.read_text())
        if not isinstance(value, list) or len(value) > MAX_FILES:
            fail("invalid ownership index")
        for item in value:
            if not isinstance(item, str) or path_name(item) != item or item in old:
                fail("invalid ownership index")
            old.add(item)
    for name in old | files.keys():
        target = safe_path(current, name)
        if name in files and target.exists() and name not in old:
            fail("archive would overwrite an unowned checkout file")
        if target.exists() and not target.is_file():
            fail("checkout target is not a regular file")
    # Preserve the old manifest byte-for-byte when only volatile metadata
    # changed. No format version, checksum list or file naming is interpreted.
    manifest = safe_path(current, "manifest.json")
    if "manifest.json" in old and manifest.is_file():
        previous = manifest.read_bytes()
        if normalized_manifest(previous) == normalized_manifest(files["manifest.json"]):
            files["manifest.json"] = previous
    for name in old - files.keys():
        target = safe_path(current, name)
        if target.exists():
            target.unlink()
    for name, data in files.items():
        target = safe_path(current, name)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
    current.mkdir(parents=True, exist_ok=True)
    index.write_text(json.dumps(sorted(files), indent=2) + "\n")


if __name__ == "__main__":
    try:
        if len(sys.argv) != 3:
            fail("usage: apply_book_archive.py CHECKOUT ARCHIVE")
        apply(sys.argv[1], sys.argv[2])
    except (OSError, ValueError, tarfile.TarError) as error:
        print(f"archive application failed: {error}", file=sys.stderr)
        sys.exit(1)
