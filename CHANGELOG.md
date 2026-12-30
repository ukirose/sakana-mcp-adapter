# Changelog

## Unreleased

There's no release yet. This is what `main` can do today.

- `sakana-mcp add NAME URL` asks an MCP server once for its tools, lets you pick some, and shows the definitions that the model will read. If you confirm with `y`, it writes one Wasm tool module for Sakana Code.
- `add` works with servers that need no login and use revision `2026-07-28`, `2025-11-25`, `2025-06-18`, or `2025-03-26` of the MCP specification. It shows which revision the server uses.
- `add` skips a tool if its definition isn't supported, and gives the reason.
- `add --timeout SECONDS` sets the time limit for each call, from 1 to 300 seconds. The default is 30.
- `sakana-mcp --help` prints the usage, and `sakana-mcp --version` prints the version.
- The module sends only parameters that you approved, only to the URL that you saw, and at most one request to run the tool per call. It never retries.
- The module tells the model whether the tool returned a result, the server refused the call, the call was never sent, or the tool may have run.
