# sakana-mcp-adapter

A program that lets [Sakana Code](https://github.com/SakanaAI/SakanaCode) use tools from [MCP](https://modelcontextprotocol.io) servers. It does not change Sakana Code itself.

This is an unofficial personal project. It is not affiliated with Sakana AI.

> **In development. Not released yet.** Only `add` works, and it supports servers that speak MCP 2026-07-28. For older servers, `add` says so and stops. Tests use the released Sakana Code and a mock model API. It has not been tried with a real model yet. Progress is in [Section 12 of the design](docs/architecture.md#12-steps-proof-later).

## Usage

```
$ sakana-mcp add deepwiki https://mcp.deepwiki.com/mcp
1. mcp__deepwiki__ask_wiki_question
   520 bytes. Ask any question about a GitHub repository's codebase and get...
2. mcp__deepwiki__read_wiki_contents
   316 bytes. View documentation about a GitHub repository.
3. mcp__deepwiki__read_wiki_structure
   331 bytes. Get a list of documentation topics for a GitHub repository.
Pick numbers separated by spaces or commas, or type all. Enter cancels.
3
The model will receive these definitions.
mcp__deepwiki__read_wiki_structure
  [deepwiki] Get a list of documentation topics for a GitHub repository.

  repoName (text, required)
      GitHub repository in owner/repo format (e.g. "facebook/react").

The definitions above have 5 lines. All MCP definitions together have
331 bytes and go to the model with every request.

The agent can use this tool at any time without asking you, in every
project on this computer, also in read-only mode and with --deny-network.
It decides what it writes into the parameters. That can be private text of
your project, and it goes to
https://mcp.deepwiki.com/mcp
Sakana Code keeps arguments and results in its session files.

Add this tool? [y/N]
y
Added. Quit every running Sakana Code and start it again.
```

`add` writes the chosen tools as a Sakana Code module in one folder. Sakana Code loads modules when it starts. When you restart it, the model can use those tools just like its built-in tools.

- It waits up to 30 seconds for a call. For a slow server, add it with `--timeout 120`. The limit is 300 seconds.
- To remove a tool, move the folder that `add` showed at the end out of `wasm_tools` and restart Sakana Code.
- Even if the server changes a tool's description later, the text that the model reads does not change. To use the new description, remove the tool and add it again.

## Promises

1. **The model reads only what you were shown.** Invisible characters are removed.
2. **Only the parameters you were shown are sent, and only to the address you were shown.** A call with any other parameter is refused before anything is sent.
3. **One call asks the server to run the tool at most once.** If no answer arrives, the model is told that the tool may have run.
4. **Nothing runs between calls.** There is no background program and no separate config file.

## What the first version cannot do

- You cannot use servers that require login. This includes Notion, Linear, and GitHub.
- Servers that run on your local computer (stdio) are not supported.
- Images and audio are not passed to the model. Only their type and size are reported.
- It cannot stop the model from putting private content into search terms. Sakana Code does not ask the user before running a module's tool.
- Even if you interrupt a conversation, a request that has been sent cannot be canceled. If a tool writes something, check the result on the server before you try again.

## Try from source

You need [rustup](https://rustup.rs). The required Rust version is installed automatically.

```
cargo build --release -p module --target wasm32-wasip2
cargo build --release -p cli
target/release/sakana-mcp add deepwiki https://mcp.deepwiki.com/mcp
```

`add` verifies the server using Mozilla's root certificates. Internal certificates added only to the OS cannot be used yet.

## Design

The reasons, research, and test results are in [docs/architecture.md](docs/architecture.md).

## License

[Apache License 2.0](LICENSE). The origin of the files in `wit/` is in [wit/README.md](wit/README.md).

