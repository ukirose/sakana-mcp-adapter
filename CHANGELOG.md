# Changelog

## Unreleased

There's no release yet. This is what `main` can do today.

- `sakana-mcp add NAME URL` fetches the tool list from an MCP server. You select tools from the list. `add` shows you the definitions the model receives. If you confirm with `y`, it writes one Wasm tool module for Sakana Code.
- `add` supports MCP servers that use Streamable HTTP without login. It supports revisions `2026-07-28`, `2025-11-25`, `2025-06-18`, and `2025-03-26` of the MCP specification. It shows which revision the server uses.
- `add` skips tools with unsupported definitions and explains why.
- `add --timeout SECONDS` sets the time limit for each call, from 1 to 300 seconds. The default is 30.
- `sakana-mcp list` runs without arguments, changes nothing, and never uses the network. For each server it can identify, it shows the URL, the installed tools, the size of each tool's definition in bytes, and the version of `sakana-mcp` that created the folder. It also shows the paths of damaged folders and folders that other programs created.
- `sakana-mcp remove NAME` removes the server's tools from Sakana Code by deleting the server's entire folder, including any files you put there. Restart Sakana Code for the change to take effect. If the folder is a symbolic link or `manifest.toml` doesn't confirm that `sakana-mcp` created it, `remove` leaves the folder in place and prints its path.
- `sakana-mcp --help` prints usage information. `sakana-mcp --version` prints the version.
- The module sends arguments only for parameters you approve and only to the URL you review. It sends at most one `tools/call` request per call. It never retries.
- The module reports tool results to the model. It tells the model when the server refuses a call or needs more input. It distinguishes calls it never sends from calls that may have taken effect.
