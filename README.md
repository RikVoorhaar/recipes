# Recipe App

## OpenCode quickstart

The MCP endpoint uses Streamable HTTP; the stdio adapter has been removed.
It supports `2026-07-28` per-request metadata and the legacy initialize-based
revisions through `2025-11-25`. Select `2026-07-28` in clients that support it;
older clients can continue to use initialize-based negotiation. The OpenCode
configuration below does not itself select a revision: check the client's
negotiated version rather than assuming it uses the current one. Live connector
compatibility remains to be verified in issue #16.

Modern clients send `MCP-Protocol-Version: 2026-07-28` and `Mcp-Method` on
every request, and `Mcp-Name` on tool calls and resource reads. Each request's
`params._meta` contains `io.modelcontextprotocol/protocolVersion` with the same
version and `io.modelcontextprotocol/clientCapabilities` (an empty object is
valid). `server/discover` reports supported revisions and capabilities;
`tools/list` and `tools/call` can also be sent without a prior handshake.
All requests still require authentication. Modern cacheable results include
`ttlMs: 0` (immediately stale) and `cacheScope: "private"` (reuse only within
the same authorization context); these hints do not replace access controls.
See the [2026 caching specification](https://modelcontextprotocol.io/specification/2026-07-28/server/utilities/caching).
Server tool input schemas use the default JSON Schema 2020-12 dialect.

Local interoperability check: `scripts/mcp_2026_probe.py`
(`python-stdlib-mcp-probe` 1.0, Python 3.12.3) explicitly used `2026-07-28`
for discovery, tool listing, and a tool call against a loopback-only server.
This hand-written probe is supplemental, not an independent MCP SDK or a live
connector.

Independent client check (2026-11-27): the released
[official Python SDK `mcp==2.3.0`](https://pypi.org/project/mcp/2.3.0/),
with `mcp-types==2.3.0` and Python 3.13.12, was run against a local loopback
server with `mode="2026-07-28"`. The initial check failed SDK validation because
`cacheScope` and `ttlMs` were absent. After adding the required hints,
`scripts/mcp_sdk_2026_probe.py` passed actual discovery, tool listing and
`get_guidelines` call, and resource listing and reading. The probe explicitly
sends discovery because the SDK's explicit-version mode otherwise synthesizes
its discovery result. No live connector was exercised.

Merge this into `~/.config/opencode/opencode.json`:

```json
{
  "mcp": {
    "servers": {
      "recipes": {
        "type": "remote",
        "url": "https://recipes.rikvoorhaar.com/mcp",
        "oauth": false,
        "headers": { "Authorization": "Bearer {file:~/.config/recipes.token}" }
      }
    }
  }
}
```

An operator creates a bearer secret using the host-local CLI described in
[operations](docs/operations.md). Save the printed `rcp_` secret to
`~/.config/recipes.token` on the OpenCode machine and set permissions with
`chmod 600 ~/.config/recipes.token`. OpenCode reads it through
[file substitution](https://opencode.ai/docs/config#variables). Keep it
outside the repo; never put the secret in config, commands, prompts, or chat.

For browser-based MCP clients, configure trusted origins explicitly using
`mcp_allowed_origins = ["https://inspector.example"]` in `config.toml`, or
`APP__MCP_ALLOWED_ORIGINS=https://inspector.example,http://localhost:6274`
in the server environment (including an environment file or Compose
`environment:`). Use exact origins without paths or trailing slashes. The
default is empty: requests without Origin are accepted, but all browser origins
are rejected until configured. Never derive this allowlist from Host.
The example configuration explicitly trusts the recipe site's origin; replace
that value when deploying elsewhere.

Set `public_base_url` in `config.toml` or `APP__PUBLIC_BASE_URL` to the
externally reachable HTTP(S) base URL to include public recipe and PDF links in
MCP results. A deployment path prefix is supported. Without it, links are
omitted; request Host headers are never used. URLs with credentials, query
strings, or fragments are rejected at startup.

Config reloads automatically; if needed run `/reload`. In that session, use `/mcps` and confirm `recipes` connects, then call `recipes_get_guidelines` through MCP. If MCP or the call is unavailable, stop and ask—do not create a file or bypass MCP.

Through MCP, first read `get_guidelines`, save the recipe as a draft, read it
back and validate it, and only then call `publish_draft` when publication is
explicitly requested. Drafts are private to the token owner and persist across
MCP sessions.

### Cover generation (server configuration)

Cover generation is server-side and requires `APP__OPENROUTER_API_KEY`. The
operator can set `APP__COVER_MODEL` (default
`black-forest-labs/flux-3-image-klein`) and `APP__COVER_PROMPT_FILE` (a Markdown
file containing the house prompt; when omitted, the built-in prompt matches
the checked-in house style in `ai-docs/recipe-cover-image-prompt.md`). Set these
only in the recipe server environment. Never configure the provider key in the
MCP client. Generation sends only the finished-dish description and house
prompt to OpenRouter.

Then prompt:

> Read the writing guidelines, draft a chicken soup recipe, read it back and validate it, then explicitly publish it using the recipes MCP tools. Do not create or edit local files. Verify it on the public site and give me its URL. If MCP is unavailable, stop and tell me.

See the [cover prompt](ai-docs/recipe-cover-image-prompt.md) and [operations guide](docs/operations.md). For local development, run `cp config.example.toml config.toml && cargo run -p recipe-app`; health is at <http://127.0.0.1:3000/health>.

Run `make ci` for the same format, Clippy, Rust, and Python checks as CI. Use
`make container-build` to build the image locally; this does not publish it.
