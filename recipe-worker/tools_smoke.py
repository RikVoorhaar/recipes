#!/usr/bin/env python3
"""Exercise the remaining MCP tools against the local Worker."""
import json
import urllib.request
import uuid

BASE = "http://localhost:8793"
TOKEN = "test-secret"


def rpc(method, params=None):
    request = urllib.request.Request(
        BASE + "/mcp",
        data=json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}).encode(),
        headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=300) as response:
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


def failure(name, arguments=None):
    result = rpc("tools/call", {"name": name, "arguments": arguments or {}})
    assert result.get("isError"), (name, result)
    return json.loads(result["content"][0]["text"])


def tool_text(name, arguments=None):
    result = rpc("tools/call", {"name": name, "arguments": arguments or {}})
    assert not result.get("isError"), (name, result)
    return result["content"][0]["text"]


assert "guidelines" in tool_text("get_guidelines").lower()
assert "guidelines" in rpc("resources/read", {"uri": "recipe://guidelines"})["contents"][0]["text"].lower()

suffix = uuid.uuid4().hex[:8]
draft = tool("save_draft", {"document": {"title": "Discard me", "servings": 1, "body": "@x{1}"}})
assert any(item["id"] == draft["id"] for item in tool("list_drafts"))
tool("discard_draft", {"id": draft["id"], "expected_revision": draft["revision"]})
assert not any(item["id"] == draft["id"] for item in tool("list_drafts"))
assert failure("discard_draft", {"id": draft["id"], "expected_revision": draft["revision"]})["code"] == "conflict"

invalid = failure("validate_recipe", {"title": "Bad", "servings": 1, "body": ">> servings: 1\n@x{1}"})
assert invalid["code"] == "cooklang_metadata_forbidden"

first = tool("save_draft", {"document": {
    "title": "Tool smoke", "servings": 2,
    "body": f"Mix @alpha {suffix}{{2}} with @beta {suffix}{{1}}.",
    "tags": ["tools"],
}})
published = tool("publish_draft", {"id": first["id"], "expected_revision": first["revision"]})["recipe"]
edit = tool("save_draft", {"recipe_id": published["id"], "document": {"title": "Tool smoke edited"}})
edited = tool("publish_draft", {"id": edit["id"], "expected_revision": edit["revision"]})["recipe"]
assert edited["id"] == published["id"]
revisions = tool("list_revisions", {"id": published["id"]})
assert len(revisions) == 2
restored = tool("restore_revision", {
    "id": published["id"], "revision": revisions[0]["revision"],
    "base_revision": revisions[1]["revision"],
})
assert restored["title"] == "Tool smoke"
deleted = tool("delete_recipe", {"id": published["id"], "base_revision": restored["revision"]})
tool("restore_recipe", {"id": published["id"], "base_revision": deleted["revision"]})

carrot = next(item for item in tool("list_ingredients") if item["name"] == f"alpha {suffix}")
alias = f"alpha alias {suffix}"
tool("add_ingredient_alias", {"id": carrot["id"], "alias": alias})
assert alias in tool("get_ingredient", {"id": carrot["id"]})["aliases"]
tool("remove_ingredient_alias", {"id": carrot["id"], "alias": alias})
assert alias not in tool("get_ingredient", {"id": carrot["id"]})["aliases"]
renamed = f"alpha renamed {suffix}"
tool("rename_ingredient", {"id": carrot["id"], "name": renamed})
detail = tool("get_ingredient", {"id": carrot["id"]})
assert detail["name"] == renamed
tool("merge_ingredients", {"id": detail["id"], "survivor": f"beta {suffix}"})
assert failure("get_ingredient", {"id": detail["id"]})["code"] == "not_found"
survivor = next(item for item in tool("list_ingredients") if item["name"] == f"beta {suffix}")
assert renamed in survivor["redirected_names"]
assert failure("get_revision", {"id": published["id"], "revision": "missing"})["code"] == "not_found"
print("Worker MCP tools smoke passed")