#!/usr/bin/env python3
"""Exercise the local Worker only. Never point this script at a live book."""
import json
import sys
import urllib.error
import urllib.request
import uuid

BASE = "http://localhost:8793/mcp"
TOKEN = "test-secret"


def rpc(method, params=None):
    request = urllib.request.Request(
        BASE,
        data=json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}).encode(),
        headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=180) as response:
        result = json.load(response)
    if "error" in result:
        raise AssertionError(result)
    return result["result"]


def tool(name, arguments=None):
    result = rpc("tools/call", {"name": name, "arguments": arguments or {}})
    if result.get("isError"):
        raise AssertionError((name, result))
    text = result["content"][0]["text"]
    if not text:
        return None
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        return text


assert rpc("initialize", {"protocolVersion": "2025-03-26"})["protocolVersion"] == "2025-03-26"
assert "guidelines" in tool("get_guidelines").lower()
draft = tool("save_draft", {"document": {
    "title": "Local Worker smoke soup", "servings": 2,
    "body": "Simmer @smoke carrot{2} and @smoke salt{1%g}.", "tags": ["smoke"],
}})
assert tool("get_draft", {"id": draft["id"]})["revision"] == draft["revision"]
fit = tool("validate_recipe", {"title": "Local Worker smoke soup", "servings": 2,
                               "body": "Simmer @smoke carrot{2} and @smoke salt{1%g}."})
assert fit["print_fit"]["fits"]
saved = tool("publish_draft", {"id": draft["id"], "expected_revision": draft["revision"]})
recipe = saved["recipe"]
assert tool("get_recipe", {"id": recipe["id"]})["title"] == "Local Worker smoke soup"
assert any(item["id"] == recipe["id"] for item in tool("search_recipes", {"query": {"tags": "smoke"}}))
ingredients = tool("list_ingredients")
carrot = next(item for item in ingredients if item["name"] == "smoke carrot")
alias = f"test carrot alias {uuid.uuid4().hex}"
tool("add_ingredient_alias", {"id": carrot["id"], "alias": alias})
assert alias in tool("get_ingredient", {"id": carrot["id"]})["aliases"]
deleted = tool("delete_recipe", {"id": recipe["id"], "base_revision": recipe["revision"]})
assert deleted["deleted"]
restored = tool("restore_recipe", {"id": recipe["id"], "base_revision": deleted["revision"]})
assert not restored["deleted"]
print("local Worker MCP smoke passed")
