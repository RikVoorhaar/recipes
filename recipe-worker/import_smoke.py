#!/usr/bin/env python3
"""Verify a full native-book import in the local Worker."""
import json
import urllib.error
import urllib.parse
import urllib.request

BASE = "http://localhost:8794"
TOKEN = "imported-owner"


def request(path, method="GET", body=None, headers=None):
    data = body
    final = {"Authorization": f"Bearer {TOKEN}", **(headers or {})}
    if body is not None:
        final["Content-Type"] = "application/json"
    req = urllib.request.Request(BASE + path, data=data, headers=final, method=method)
    return urllib.request.urlopen(req, timeout=300)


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


recipes = tool("list_recipes")
assert [recipe["id"] for recipe in recipes] == ["rcp_imported"], recipes
recipe = tool("get_recipe", {"id": "rcp_imported"})
assert recipe["title"] == "Imported soup"
assert recipe["image"]["ref"] == "img_import"
assert recipe["references"][0]["name"] == "Original"
assert recipe["defining_ingredients"][0]["category"] == "vegetable"
assert tool("list_revisions", {"id": "rcp_imported"})[0]["revision"] == "rev_imported"

detached = tool("detach_image", {"id": "rcp_imported", "base_revision": recipe["revision"]})
assert detached["image"] is None
attached = tool("attach_image", {
    "id": "rcp_imported", "base_revision": detached["revision"], "image_ref": "img_import",
})
assert attached["image"]["ref"] == "img_import"
private = rpc("tools/call", {"name": "attach_image", "arguments": {
    "id": "rcp_imported", "base_revision": attached["revision"], "image_ref": "dimg_candidate",
}})
assert private["isError"]
assert "not_found" in private["content"][0]["text"]

draft = tool("get_draft", {"id": "drf_imported"})
assert draft["revision"] == 2 and draft["document"]["title"] == "Imported draft"

assert tool("search_recipes", {"query": {"ingredients": "orange root"}})[0]["id"] == "rcp_imported"
assert tool("list_tags")[0] == {"tag": "dinner", "count": 1}
ingredient = next(item for item in tool("list_ingredients") if item["name"] == "carrot")
assert ingredient["aliases"] == ["orange root"]

with request("/recipes/rcp_imported") as response:
    page = response.read().decode()
    assert "Imported soup" in page and "/images/img_import" in page and "Old notes" in page
with request("/images/img_import") as response:
    assert response.read()[:2] == b"\xff\xd8"
try:
    with request("/images/dimg_candidate") as response:
        response.read()
except urllib.error.HTTPError as error:
    assert error.code == 404
else:
    raise AssertionError("imported private candidate was public")

try:
    request("/admin/import", "POST", b'{"chunks":1,"tables":{"recipes":2}}', {"x-import-token": "import-secret"})
except urllib.error.HTTPError as error:
    assert error.code == 409
else:
    raise AssertionError("second import was accepted")
print("imported book smoke passed")