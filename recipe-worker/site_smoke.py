#!/usr/bin/env python3
"""End-to-end local Worker check: site pages, PDFs, images and cover privacy."""
import base64
import json
import sys
import urllib.error
import urllib.parse
import urllib.request
import uuid

BASE = "http://localhost:8793"
TOKEN = "test-secret"


def request(path, method="GET", body=None, headers=None, form=None):
    data = body
    final = {"Authorization": f"Bearer {TOKEN}", **(headers or {})}
    if form is not None:
        data = urllib.parse.urlencode(form).encode()
        final["Content-Type"] = "application/x-www-form-urlencoded"
    elif body is not None:
        final["Content-Type"] = "application/json"
    req = urllib.request.Request(BASE + path, data=data, headers=final, method=method)
    return urllib.request.urlopen(req, timeout=300)


def get(path, headers=None):
    with request(path, headers=headers) as response:
        return response.status, response.headers, response.read()


def rpc(method, params=None):
    with request("/mcp", "POST", json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}).encode()) as response:
        result = json.load(response)
    if "error" in result:
        raise AssertionError(result)
    return result["result"]


def tool(name, arguments=None):
    result = rpc("tools/call", {"name": name, "arguments": arguments or {}})
    if result.get("isError"):
        raise AssertionError((name, result))
    text = result["content"][0]["text"]
    return json.loads(text) if text else None


# Health, browse and static assets.
status, headers, body = get("/health")
assert status == 200 and json.loads(body)["status"] == "ok"
status, headers, body = get("/")
assert status == 200 and "Rik’s Cookbook" in body.decode()
status, headers, body = get("/assets/site.css")
assert status == 200 and headers["content-type"].startswith("text/css") and len(body) > 1000
status, headers, body = get("/assets/Lora.ttf")
assert status == 200 and len(body) > 100000

# Create a draft with a generated private cover.
name = f"Worker site soup {uuid.uuid4().hex[:8]}"
draft = tool("save_draft", {"document": {
    "title": name, "servings": 2, "tags": ["smoke"],
    "body": "Simmer @carrot{2} and @salt{1%g}.",
}})
assert tool("get_draft", {"id": draft["id"]})["revision"] == draft["revision"]
cover = rpc("tools/call", {"name": "generate_cover", "arguments": {
    "draft_id": draft["id"], "expected_revision": draft["revision"],
    "dish_description": "a bowl of carrot soup",
}})
assert len(cover["content"]) == 2 and cover["content"][1]["type"] == "image"
candidate = json.loads(cover["content"][0]["text"])["image_ref"]
# The candidate preview is authenticated; the public image route must not leak it.
try:
    get(f"/images/{candidate}")
except urllib.error.HTTPError as error:
    assert error.code == 404
else:
    raise AssertionError("private cover was publicly readable")

published = tool("publish_draft", {"id": draft["id"], "expected_revision": draft["revision"], "image_ref": candidate})
recipe = published["recipe"]
assert recipe["image"]["ref"] == candidate

# Recipe detail, scaled servings, list filters and PDFs.
status, _, body = get(f"/recipes/{recipe['id']}")
html = body.decode()
assert status == 200 and name in html and "/images/" + candidate in html and "Method" in html
status, _, body = get(f"/recipes/{recipe['id']}?servings=4")
assert "Serves 4" in body.decode()
status, _, body = get("/recipes?q=" + urllib.parse.quote(name))
assert status == 200 and name in body.decode()
status, headers, body = get(f"/recipes/{recipe['id']}.pdf")
assert headers["content-type"] == "application/pdf" and body[:5] == b"%PDF-"
status, headers, body = get("/recipes.pdf")
assert headers["content-type"] == "application/pdf" and body[:5] == b"%PDF-"
with request("/recipes.pdf", "POST", form={"selected": recipe["id"]}) as response:
    assert response.headers["content-type"] == "application/pdf"
    assert response.read()[:5] == b"%PDF-"
# Same-origin form posts from a browser must not be blocked by MCP origin rules.
with request("/recipes.pdf", "POST", form={"selected": recipe["id"]},
             headers={"Origin": BASE}) as response:
    assert response.headers["content-type"] == "application/pdf"
    assert response.read()[:5] == b"%PDF-"
try:
    request("/mcp", "POST", b'{"jsonrpc":"2.0","id":1,"method":"ping"}',
            {"Origin": "https://evil.example", "Content-Type": "application/json"})
except urllib.error.HTTPError as error:
    assert error.code == 403
else:
    raise AssertionError("disallowed MCP origin was accepted")

# Published cover is public; replacing requires replace=true.
status, _, body = get(f"/images/{candidate}")
assert status == 200 and body[:2] == b"\xff\xd8"
failed = rpc("tools/call", {"name": "generate_cover", "arguments": {
    "recipe_id": recipe["id"], "base_revision": recipe["revision"],
    "dish_description": "another bowl",
}})
assert failed["isError"], failed
replaced = rpc("tools/call", {"name": "generate_cover", "arguments": {
    "recipe_id": recipe["id"], "base_revision": recipe["revision"],
    "dish_description": "another bowl", "replace": True,
}})
assert len(replaced["content"]) == 1, replaced
updated = json.loads(replaced["content"][0]["text"])
assert updated["image"]["ref"] != candidate

# Ingredient directory and tag pages.
status, _, body = get("/ingredients")
assert status == 200 and "Ingredients" in body.decode() and "carrot" in body.decode().lower()
status, _, body = get("/tags/smoke")
assert status == 200 and name in body.decode()

# Public MCP links and search.
recipe = tool("get_recipe", {"id": recipe["id"]})
assert tool("search_recipes", {"query": {"tags": "smoke"}})
print("local Worker site and cover smoke passed")