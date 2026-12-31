# sakana-mcp-adapter

`sakana-mcp` lets [Sakana Code](https://github.com/SakanaAI/SakanaCode) use tools from [MCP](https://modelcontextprotocol.io) servers without modifying Sakana Code.

This unofficial personal project has no affiliation with Sakana AI.

## Install

The install script supports macOS and Linux on arm64 and x86_64. You need `curl`, `tar`, and either `sha256sum` or `shasum`.

```sh
curl -fsSL https://github.com/ukirose/sakana-mcp-adapter/releases/latest/download/install.sh | sh
```

The script, [install.sh](install.sh), installs the latest release of `sakana-mcp` in `~/.local/bin`. If that folder isn't on your `PATH`, the script tells you. In that case, add the folder to your `PATH` or type the full path of `sakana-mcp`.

To choose a version or a folder, see [Install options](#install-options). To build the program yourself, see [Build from source](#build-from-source).

## Add a server

> **Sakana Code won't ask you before running the tools that this adapter adds.** Once you add a tool and restart Sakana Code, the model can call it at any time, in every project on this computer, even in read-only mode or with `--deny-network`. The adapter can't prevent the model from sending private project data to the server in tool arguments.

This example adds DeepWiki, a public MCP server that provides documentation for GitHub repositories.

```sh
sakana-mcp add deepwiki https://mcp.deepwiki.com/mcp
```

1. Enter the number for `mcp__deepwiki__read_wiki_structure`.
2. Check the definition and the URL that will receive the arguments. To add the tool, enter `y`. `add` writes nothing to disk before that.
3. Quit every running instance of Sakana Code and start it again. Opening a new chat isn't enough.
4. Ask Sakana Code, for example, "List the DeepWiki documentation topics for facebook/react."

[What `add` shows](#what-add-shows) has an example of the output.

## What it supports

- `sakana-mcp` has the commands `add`, `list`, and `remove`. The planned `sync` command would update installed tool definitions.
- `add` supports servers that use revision `2026-07-28`, `2025-11-25`, `2025-06-18`, or `2025-03-26` of the MCP specification. It shows which revision the server uses. Tests for the three older revisions don't yet include tool calls to public servers.
- Local `stdio` servers and servers that require login (such as Notion, Linear, and GitHub) are unsupported.
- `add` checks the server's TLS certificate against Mozilla's root certificates. It doesn't use your operating system's root certificates. You can't yet add a server whose certificate was issued by a private corporate certificate authority (CA), even if your operating system trusts that CA.
- The adapter doesn't pass images or audio from tool results to the model. The model receives only their type and size.
- Tests run against Sakana Code 0.2.1 with a mock of the model API. On 2026-12-31, I ran a small [manual trial](https://github.com/ukirose/SakanaCode/actions/runs/52921224046) using the public MCP server DeepWiki and a real model, `fugu-max`. In all six runs, the model called a tool through the adapter and used the result. The trial covered only one model, one server, and MCP revision `2026-07-28`.

## What `add` shows

`add` asks the server for its list of tools. Pick tools by number, then review the full definitions the model will see and the URL that will receive the arguments. Read the warning about what the model can do with the tools without asking you. `add` writes nothing to disk unless you confirm with `y`.

```text
$ sakana-mcp add deepwiki https://mcp.deepwiki.com/mcp
The server uses MCP 2026-07-28.
1. mcp__deepwiki__ask_wiki_question
   520 bytes. Ask any question about a GitHub repository's codebase and get...
2. mcp__deepwiki__read_wiki_contents
   316 bytes. View documentation about a GitHub repository.
3. mcp__deepwiki__read_wiki_structure
   331 bytes. Get a list of documentation topics for a GitHub repository.
Enter tool numbers separated by spaces or commas, or type all.
Press Enter on an empty line to cancel.
3
The model will receive these definitions.
mcp__deepwiki__read_wiki_structure
  [deepwiki] Get a list of documentation topics for a GitHub repository.

  repoName (string, required)
      GitHub repository in owner/repo format (e.g. "facebook/react").

The definitions above have 5 lines. All MCP definitions total 331 bytes
and go to the model with every request.

The agent can use this tool at any time without asking you, in every
project on this computer, even in read-only mode and with --deny-network.
It decides what it puts into the parameters. That can be private text from
your project, and it goes to
https://mcp.deepwiki.com/mcp
Sakana Code keeps arguments and results in its session files.

Add this tool? [y/N]
y
Added. Quit all instances of Sakana Code, then start it again.
Starting a new chat isn't enough.

If chats fail or you want to remove the tools, move the folder below out of
wasm_tools and restart Sakana Code.
/home/you/.config/ai.sakana.sakanacode/wasm_tools/mcp-deepwiki
```

## After you add tools

`add` puts all the tools you select from one server in a single folder under `wasm_tools`. Sakana Code loads each folder as a module at startup. **Quit every running instance of Sakana Code and start it again.** Opening a new chat isn't enough.

Each call times out after 30 seconds by default. Pass `--timeout SECONDS` to `add` to change the timeout, up to 300 seconds. For the three older revisions, the handshake adds two requests per call. The adapter may send a third request to end the session. The same timeout covers these requests and any replies to `ping`. Only `tools/call` includes the tool arguments.

**Once a request has been sent, you can't cancel it.** Interrupting the chat won't stop it. If a tool writes data, check the result on the server before trying again.

## What the adapter guarantees

1. The adapter strips invisible characters from tool definitions. The model sees only definitions you approve. The adapter labels tool results as text from the server.
2. The adapter sends arguments only for parameters listed in the definition you approved and only to the URL you saw. It rejects calls with extra arguments before sending anything.
3. The adapter sends at most one execution request per call. It never retries automatically. If no reply arrives, it tells the model that the tool may have run.
4. Nothing runs between calls. There's no background process or separate configuration file.

## List and remove servers

For each server it can identify, `list` shows the URL, the installed tools, and the version of `sakana-mcp` that created the folder. It changes nothing and needs no network.

```text
$ sakana-mcp list
deepwiki (written by sakana-mcp 0.1.0)
  https://mcp.deepwiki.com/mcp
  mcp__deepwiki__read_wiki_structure (331 bytes)

All MCP definitions total 331 bytes.

If Sakana Code was running during the last change, it may still use the old
tools. Quit all instances, then start it again.
```

`list` also shows the paths of damaged folders and folders that other programs created. Before you remove a damaged folder, make sure you have the server URL. Copy it from `list` if it appears there. After you remove the folder, run `add` again.

Use `remove` to uninstall a server's tools from Sakana Code.

```text
$ sakana-mcp remove deepwiki
Removed. Quit all instances of Sakana Code, then start it again.
Starting a new chat isn't enough.
Until you restart, the agent may still use the removed tools.
```

`remove` deletes the server's whole folder, including any files you put there. If the folder is a symbolic link, `remove` leaves it in place and prints its path. The same applies if `manifest.toml` is unreadable, uses an unsupported format, or does not name `sakana-mcp` as the writer. You can then move the folder out of `wasm_tools` yourself and restart Sakana Code.

If a server changes a tool description later, the model still sees the text you approved. To get the new description, run `remove` and then `add` for that server. Restart Sakana Code after you approve the new description.

## Install options

To choose a version or a folder, pass arguments to the script.

```sh
curl -fsSL https://github.com/ukirose/sakana-mcp-adapter/releases/latest/download/install.sh | sh -s -- 0.1.0 --dir ~/bin
```

You can omit either argument. The defaults are the latest release and `~/.local/bin`.

`install.sh` downloads the archive for your platform. Before extracting `sakana-mcp`, the script verifies the archive's checksum. It doesn't use `sudo` or change your shell profile. If a download fails, the script reports the error. On exit, it tries to remove its temporary files.

The [release workflow](.github/workflows/release.yml) builds `sakana-mcp` for macOS and Linux on arm64 and x86_64. Each archive includes `LICENSE` for `sakana-mcp` and `THIRD-PARTY-LICENSES.txt` for its dependencies.

Apple hasn't notarized the macOS programs. If you download an archive with a browser, macOS may refuse to open `sakana-mcp`. [Check the download](#check-a-download) before you try to run `sakana-mcp`. If macOS cannot verify the developer, open **System Settings** > **Privacy & Security**. Click **Open Anyway** only if you trust the download. [Apple explains these steps](https://support.apple.com/en-us/102445).

## Check a download

To check a manual download, save the archive and `SHA256SUMS` from the same release in one folder. The examples use the macOS archive for arm64. Run both commands in that folder with your archive's filename.

Compare the archive's checksum with the value in `SHA256SUMS` to detect download errors. `install.sh` does this for you. On Linux, you can use `sha256sum -c` instead of `shasum -a 256 -c`.

```sh
grep sakana-mcp-aarch64-apple-darwin.tar.gz SHA256SUMS | shasum -a 256 -c
```

The next command checks that a workflow in this repository signed a build attestation for your archive. `install.sh` does not verify the attestation. You need the [GitHub CLI](https://cli.github.com) and a GitHub login.

```sh
gh attestation verify sakana-mcp-aarch64-apple-darwin.tar.gz --repo ukirose/sakana-mcp-adapter
```

## Build from source

You'll need [rustup](https://rustup.rs). The required version of Rust installs automatically. Run these commands in a clone of this repository.

```sh
cargo build --release -p module --target wasm32-wasip2
cargo build --release -p cli
```

The program is `target/release/sakana-mcp`.

## Design and progress

[docs/architecture.md](docs/architecture.md) explains the design decisions and test results. [Section 12](docs/architecture.md#12-steps-proof-later) lists the implementation steps and shows which are complete.

## License

[Apache License 2.0](LICENSE). See [wit/README.md](wit/README.md) for the origin of the files in `wit/`.
