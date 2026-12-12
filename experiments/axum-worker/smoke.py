"""Verify the local Worker transport without accessing application data."""

import json
import sys
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import urlopen

BASE = sys.argv[1].rstrip("/") if len(sys.argv) > 1 else "http://127.0.0.1:8787"
ASSETS = Path(__file__).resolve().parents[2] / "recipe-app" / "assets"


def get(path):
    with urlopen(BASE + path) as response:
        return response.status, response.headers["Content-Type"], response.read()


status, content_type, body = get("/health")
assert status == 200 and content_type == "application/json"
assert json.loads(body) == {"status": "ok", "version": "0.1.0"}

expected_assets = {
    "site.css": (
        "text/css; charset=utf-8",
        (ASSETS / "site.css").read_bytes()
        + b"\n"
        + (ASSETS / "recipe-detail.css").read_bytes(),
    ),
    "ingredient-filter.js": (
        "text/javascript; charset=utf-8",
        (ASSETS / "ingredient-filter.js").read_bytes(),
    ),
    "recipe-sort.js": (
        "text/javascript; charset=utf-8",
        (ASSETS / "recipe-sort.js").read_bytes(),
    ),
    "recipe-selection.js": (
        "text/javascript; charset=utf-8",
        (ASSETS / "recipe-selection.js").read_bytes(),
    ),
    "Lora.ttf": ("font/ttf", (ASSETS / "Lora.ttf").read_bytes()),
}
for name, (expected_type, expected_bytes) in expected_assets.items():
    status, content_type, body = get("/assets/" + name)
    assert (status, content_type, body) == (200, expected_type, expected_bytes), name

try:
    urlopen(BASE + "/not-a-route")
    raise AssertionError("unknown route unexpectedly succeeded")
except HTTPError as error:
    assert error.code == 404

print("Health, assets and 404 OK")
