#!/usr/bin/env python3
"""Export a native book and upload it to the Worker Durable Object.

The export is read-only and produces INSERT-only chunks plus a manifest.
Run this against a copy of live data; the Worker import requires an empty book.
"""
import argparse
import hashlib
import json
import math
import pathlib
import sqlite3
import urllib.error
import urllib.request

# Parent tables precede children. Foreign keys are not relied upon.
TABLES = [
    "app_metadata",
    "api_tokens",
    "recipes",
    "recipe_revisions",
    "ingredients",
    "ingredient_aliases",
    "ingredient_history",
    "ingredient_occurrences",
    "ingredient_resolution_provenance",
    "recipe_drafts",
    "draft_cover_candidates",
    "private_image_refs",
]
SKIP_METADATA_PREFIX = "worker_import_"
CHUNK_BYTES = 4 * 1024 * 1024
MAX_STATEMENTS = 5_000
MAX_STATEMENT_BYTES = 90_000


def quote(value):
    if value is None:
        return "NULL"
    if isinstance(value, bytes):
        return "X'" + value.hex() + "'"
    if isinstance(value, bool):
        return "1" if value else "0"
    if isinstance(value, float):
        return repr(value) if math.isfinite(value) else "NULL"
    if isinstance(value, int):
        return repr(value)
    if isinstance(value, str):
        if "\x00" in value:
            raise ValueError("text values containing NUL cannot be imported")
        return "'" + value.replace("'", "''") + "'"
    raise TypeError(f"unsupported SQLite value {type(value)!r}")


def connect_read_only(path):
    uri = pathlib.Path(path).resolve().as_uri() + "?mode=ro"
    return sqlite3.connect(uri, uri=True)


def export(database, output, chunk_bytes):
    output = pathlib.Path(output)
    output.mkdir(parents=True, exist_ok=True)
    connection = connect_read_only(database)
    connection.row_factory = sqlite3.Row
    present = {
        row["name"]
        for row in connection.execute(
            "SELECT name FROM sqlite_master WHERE type='table' "
            "AND name NOT LIKE 'sqlite_%' AND name <> '_sqlx_migrations'"
        )
    }
    if present != set(TABLES):
        missing = sorted(set(TABLES) - present)
        extra = sorted(present - set(TABLES))
        raise SystemExit(
            f"import table list is out of date; missing={missing} extra={extra}"
        )
    statements = []
    batch = 0
    size = 0
    tables = {}
    chunks = []

    def flush():
        nonlocal batch, size
        if not statements:
            return
        payload = json.dumps(statements, ensure_ascii=False, separators=(",", ":")).encode()
        name = f"chunk-{batch:05d}.json"
        (output / name).write_bytes(payload)
        chunks.append({"file": name, "sha256": hashlib.sha256(payload).hexdigest()})
        batch += 1
        statements.clear()
        size = 0

    for table in TABLES:
        columns = [row["name"] for row in connection.execute(f'PRAGMA table_info("{table}")')]
        if not columns:
            raise SystemExit(f"source database has no table {table}")
        column_sql = ",".join(f'"{column}"' for column in columns)
        count = 0
        for row in connection.execute(f'SELECT {column_sql} FROM "{table}"'):
            values = dict(zip(columns, tuple(row)))
            if table == "app_metadata" and str(values.get("key", "")).startswith(
                SKIP_METADATA_PREFIX
            ):
                continue
            statement = f'INSERT INTO "{table}" ({column_sql}) VALUES (' + ",".join(
                quote(values[column]) for column in columns
            ) + ")"
            encoded = len(statement.encode())
            if encoded > MAX_STATEMENT_BYTES:
                raise SystemExit(
                    f"{table} row is {encoded} bytes, over the 90 KB statement limit; "
                    "reduce the stored recipe or split the import"
                )
            statements.append(statement)
            count += 1
            size += encoded
            if size >= chunk_bytes or len(statements) >= MAX_STATEMENTS:
                flush()
        # Import state lives in app_metadata, so its row count is not stable.
        if table != "app_metadata":
            tables[table] = count
    flush()
    manifest = {"chunks": len(chunks), "tables": tables, "files": chunks}
    (output / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(json.dumps({"output": str(output), **{k: manifest[k] for k in ("chunks", "tables")}}))


def image_files(content_dir):
    root = pathlib.Path(content_dir)
    for path in sorted(root.rglob("*")):
        if not path.is_file():
            continue
        relative = path.relative_to(root)
        if any(part.startswith(".") for part in relative.parts):
            continue
        suffix = path.suffix.lower()
        if suffix in {".jpg", ".jpeg"}:
            reference = path.stem
        elif suffix == "":
            reference = path.name
        else:
            continue
        if not reference.startswith(("img_", "dimg_")) or not all(
            char.isalnum() or char in "_-" for char in reference
        ):
            raise SystemExit(f"invalid image filename {path}")
        yield reference, path


def request(url, method, token, body=None, headers=None):
    request_headers = {"x-import-token": token, **(headers or {})}
    if body is not None and "content-type" not in {key.lower() for key in request_headers}:
        request_headers["content-type"] = "application/json"
    req = urllib.request.Request(url, data=body, headers=request_headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=600) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as error:
        raise SystemExit(f"{method} {url} failed: {error.code} {error.read().decode()}")


def upload(directory, base_url, token, content_dir):
    directory = pathlib.Path(directory)
    manifest_bytes = (directory / "manifest.json").read_bytes()
    manifest = json.loads(manifest_bytes)
    status, state_body = request(base_url.rstrip("/") + "/admin/import", "GET", token)
    state = json.loads(state_body)
    start = state.get("next", 0)
    if state.get("started"):
        if state.get("chunks") != manifest["chunks"]:
            raise SystemExit("the Worker has a different import in progress")
        print(f"resuming import at chunk {start}")
    else:
        request(base_url.rstrip("/") + "/admin/import", "POST", token, manifest_bytes)
    for index, chunk in enumerate(manifest["files"]):
        if index < start:
            continue
        body = (directory / chunk["file"]).read_bytes()
        digest = hashlib.sha256(body).hexdigest()
        if digest != chunk["sha256"]:
            raise SystemExit(f"chunk {chunk['file']} changed after export")
        request(
            base_url.rstrip("/") + "/admin/import",
            "POST",
            token,
            body,
            {"x-import-index": str(index), "x-import-hash": digest},
        )
    images = 0
    if content_dir:
        for reference, path in image_files(content_dir):
            request(
                base_url.rstrip("/") + f"/admin/image/{reference}",
                "PUT",
                token,
                path.read_bytes(),
                {"content-type": "image/jpeg"},
            )
            images += 1
    request(base_url.rstrip("/") + "/admin/import", "PUT", token, None)
    print(json.dumps({"imported_chunks": manifest["chunks"], "images": images}))


def main():
    parser = argparse.ArgumentParser()
    subparsers = parser.add_subparsers(dest="command", required=True)
    export_parser = subparsers.add_parser("export")
    export_parser.add_argument("--database", required=True)
    export_parser.add_argument("--output", required=True)
    export_parser.add_argument("--chunk-bytes", type=int, default=CHUNK_BYTES)
    upload_parser = subparsers.add_parser("upload")
    upload_parser.add_argument("--directory", required=True)
    upload_parser.add_argument("--url", required=True)
    upload_parser.add_argument("--token", required=True)
    upload_parser.add_argument("--content-dir")
    args = parser.parse_args()
    if args.command == "export":
        export(args.database, args.output, args.chunk_bytes)
    else:
        upload(args.directory, args.url, args.token, args.content_dir)


if __name__ == "__main__":
    main()