# Recipe App

Individual recipes and the full cookbook can be downloaded as PDFs. See
[recipe printing](docs/recipe-printing.md) for page layout and printer settings.

## OpenCode quickstart

Connect using the remote MCP endpoint. Modern and older clients are supported;
see [MCP compatibility and technical details](docs/mcp.md).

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

Operators configuring browser clients or public links should see the
[MCP configuration guide](docs/mcp.md#server-configuration).

Config reloads automatically; if needed run `/reload`. In that session, use `/mcps` and confirm `recipes` connects, then call `recipes_get_guidelines` through MCP. If MCP or the call is unavailable, stop and ask—do not create a file or bypass MCP.

Through MCP, first read `get_guidelines`, save the recipe as a draft, read it
back and validate it, and only then call `publish_draft` when publication is
explicitly requested. Drafts are private to the token owner and persist across
MCP sessions. After publishing, confirm success in chat and share the returned
`public_url`; if it is absent, say that a public link is unavailable rather
than guessing.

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

See the [cover prompt](ai-docs/recipe-cover-image-prompt.md) and [operations guide](docs/operations.md). For local development, run `cp config.example.toml config.toml && cargo run -p recipe-app`; health is at <http://127.0.0.1:3000/health>. The health response includes the release tag as `version` (the Cargo package version for local builds).

Run `make ci` for the same format, Clippy, Rust, and Python checks as CI. Use
`make container-build` to build the image locally; this does not publish it.
Schema and migration authoring are documented in the
[database schema guide](docs/database-schema.md).

Recipe credits can include multiple named references, links, or other recipes.
See [recipe references](docs/recipe-references.md) for authoring and archive compatibility.
