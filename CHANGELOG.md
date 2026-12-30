# Changelog

## Unreleased

There's no release yet. This is what `main` can do today.

- `sakana-mcp add NAME URL` fetches the tool list from an MCP server. You select tools from the list. `add` shows you the definitions the model receives. If you confirm with `y`, it writes one Wasm tool module for Sakana Code.
- `add` supports MCP servers that use Streamable HTTP without login. It supports revisions `2026-07-28`, `2025-11-25`, `2025-06-18`, and `2025-03-26` of the MCP specification. It shows which revision the server uses.
- `add` skips tools with unsupported definitions and explains why.
- `add --timeout SECONDS` sets the time limit for each call, from 1 to 300 seconds. The default is 30.
- `sakana-mcp --help` prints usage information. `sakana-mcp --version` prints the version.
- The module sends arguments only for parameters you approve and only to the URL you review. It sends at most one `tools/call` request per call. It never retries.
- The module reports tool results to the model. It tells the model when the server refuses a call or needs more input. It distinguishes calls it never sends from calls that may have taken effect.
