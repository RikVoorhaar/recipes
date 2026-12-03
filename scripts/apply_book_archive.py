#!/usr/bin/env python3
"""Apply a complete app-produced tar to a fresh data-repository checkout.

The index is deliberately independent of the app's manifest format. An existing
unindexed tree is not adopted automatically: it may contain unrelated files.
"""
import json
import hashlib
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import sys
import tarfile
import tempfile
import re

INDEX = ".backup-files.json"
MAX_FILES = 10000
MAX_BYTES = 256 * 1024 * 1024


def fail(message):
    raise ValueError(message)


def verify_download(path, headers_path):
    # curl's header dump may contain interim responses; only the final response
    # describes the downloaded body. Reject ambiguous duplicate fields.
    blocks = re.split(br"\r?\n\r?\n", Path(headers_path).read_bytes())
    blocks = [block for block in blocks if block.strip()]
    if not blocks:
        fail("missing response headers")
    lines = blocks[-1].splitlines()
    if not re.fullmatch(br"HTTP/\S+ 2[0-9][0-9](?: .*)?", lines[0]):
        fail("backup response was not successful")
    fields = {}
    for line in lines[1:]:
        name, sep, value = line.partition(b":")
        if not sep:
            fail("invalid response header")
        name = name.strip().lower()
        if name in (b"content-length", b"x-backup-sha256"):
            if name in fields:
                fail("duplicate integrity header")
            fields[name] = value.strip()
    length = fields.get(b"content-length", b"")
    digest = fields.get(b"x-backup-sha256", b"")
    if not re.fullmatch(br"[0-9]+", length) or not re.fullmatch(br"[0-9a-f]{64}", digest):
        fail("missing or invalid integrity headers")
    if int(length) > MAX_BYTES or Path(path).stat().st_size != int(length):
        fail("archive length mismatch")
    hasher = hashlib.sha256()
    with open(path, "rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            hasher.update(chunk)
    actual = hasher.hexdigest().encode()
    if actual != digest:
        fail("archive checksum mismatch")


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
    for name in files:
        parts = name.split("/")
        if any("/".join(parts[:i]) in files for i in range(1, len(parts))):
            fail("archive file is an ancestor of another file")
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


def apply_tree(current, files):
    index = safe_path(current, INDEX)
    old = set()
    if index.exists():
        if not index.is_file() or index.stat().st_size > 4 * 1024 * 1024:
            fail("invalid ownership index")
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


def apply(repo, archive):
    files = read_archive(archive)
    repo = Path(repo)
    current = safe_path(repo, "book/current")
    if current.exists() and not current.is_dir():
        fail("backup destination is not a directory")
    # Build and validate the entire replacement away from the checkout.
    # Reject symlinks and special files even in unrelated content.
    with tempfile.TemporaryDirectory(prefix=".backup-stage-", dir=repo) as temporary:
        stage = Path(temporary)
        candidate = stage / "current"
        previous = stage / "previous"
        if current.exists():
            for base, directories, filenames in os.walk(current, followlinks=False):
                for name in directories + filenames:
                    path = Path(base) / name
                    mode = path.lstat().st_mode
                    if not (stat.S_ISDIR(mode) or stat.S_ISREG(mode)):
                        fail("unsafe checkout path")
            shutil.copytree(current, candidate)
        else:
            candidate.mkdir()
        apply_tree(candidate, files)
        book = current.parent
        book_created = not book.exists()
        book.mkdir(exist_ok=True)
        moved = False
        try:
            if current.exists():
                current.rename(previous)
                moved = True
            candidate.rename(current)
        except OSError:
            if moved:
                previous.rename(current)
            if book_created:
                book.rmdir()
            raise


if __name__ == "__main__":
    try:
        if len(sys.argv) != 4:
            fail("usage: apply_book_archive.py CHECKOUT ARCHIVE RESPONSE_HEADERS")
        verify_download(sys.argv[2], sys.argv[3])
        apply(sys.argv[1], sys.argv[2])
    except (OSError, ValueError, tarfile.TarError) as error:
        print(f"archive application failed: {error}", file=sys.stderr)
        sys.exit(1)
