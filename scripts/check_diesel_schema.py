#!/usr/bin/env python3
"""Check Diesel table declarations against a freshly migrated SQLite schema."""
import re
import sqlite3
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def check(schema_text: str, db: sqlite3.Connection) -> list[str]:
    declarations = {}
    for name, keys, body in re.findall(
        r"diesel::table!\s*\{\s*(\w+)\s*\(([^)]+)\)\s*\{([^}]+)\}\s*\}",
        schema_text,
    ):
        columns = re.findall(r"(\w+)\s*->\s*([\w<>]+)\s*,", body)
        declarations[name] = ([key.strip() for key in keys.split(",")], columns)
    tables = {
        row[0]
        for row in db.execute(
            "SELECT name FROM sqlite_master WHERE type='table' "
            "AND name NOT LIKE 'sqlite_%' AND name != '_sqlx_migrations'"
        )
    }
    errors = []
    if set(declarations) != tables:
        errors.append(
            f"tables differ: schema={sorted(declarations)} database={sorted(tables)}"
        )
    for name in sorted(tables & set(declarations)):
        rows = list(db.execute(f'PRAGMA table_info("{name}")'))
        keys, declared_columns = declarations[name]
        actual_keys = [r[1] for r in sorted(rows, key=lambda r: r[5]) if r[5]]
        if keys != actual_keys:
            errors.append(f"{name}: primary keys {keys} != {actual_keys}")
        actual_columns = []
        for _, column, kind, not_null, _, pk in rows:
            base = {"TEXT": "Text", "INTEGER": "Integer"}.get(kind.upper(), kind)
            # SQLite INTEGER PRIMARY KEY aliases rowid and is non-null in
            # stored rows even when PRAGMA's not-null flag is unset.
            nullable = not not_null and not (pk and kind.upper() == "INTEGER")
            actual_columns.append((column, base, nullable))
        if [name for name, _ in declared_columns] != [r[0] for r in actual_columns]:
            errors.append(f"{name}: column names or order differ")
            continue
        for (column, declared), (_, base, nullable) in zip(declared_columns, actual_columns):
            expected_nullable = declared.startswith("Nullable<")
            inner = declared.removeprefix("Nullable<").removesuffix(">")
            # BigInt is intentional for values that must retain SQLite's
            # full signed 64-bit range, although SQLite declares INTEGER.
            if inner == "BigInt" and base == "Integer":
                inner = "Integer"
            if inner != base or expected_nullable != nullable:
                errors.append(f"{name}.{column}: {declared} != {base}, nullable={nullable}")
    return errors


def main() -> int:
    with sqlite3.connect(":memory:") as db:
        for migration in sorted((ROOT / "recipe-app/migrations").glob("*.sql")):
            db.executescript(migration.read_text())
        errors = check((ROOT / "recipe-app/src/schema.rs").read_text(), db)
    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1
    print("Diesel schema matches migrated SQLite tables and columns")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
