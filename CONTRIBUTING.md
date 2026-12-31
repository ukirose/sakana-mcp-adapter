# Contributing to sakana-mcp-adapter

I'm developing this unofficial adapter as a personal project.

## Report a problem

The most useful reports are about servers whose tools `sakana-mcp add NAME URL` can't add to Sakana Code and messages that don't explain what went wrong.

[Open a bug report](https://github.com/ukirose/sakana-mcp-adapter/issues/new?template=bug_report.yml) and include the output of `add` and the server URL if it's public. Remove tokens and private text first.

Keep vulnerabilities out of public issues. Follow [SECURITY.md](SECURITY.md) to report them privately.

## Before you start

For a small fix, go straight to a pull request (PR).

Section 12 of [docs/architecture.md](docs/architecture.md) lays out implementation steps 1 through 5. Open an issue first to discuss a new feature or work that skips ahead to a later step.

## Run the checks

Install `rustup`. It reads [rust-toolchain.toml](rust-toolchain.toml) and automatically installs the specified Rust version and the `wasm32-wasip2` target.

Build `module` before `cli` because `cli` embeds the resulting Wasm. CI runs these commands in order.

```sh
cargo fmt --check
cargo build --locked --release -p module --target wasm32-wasip2
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked -p module --target wasm32-wasip2 -- -D warnings
cargo test --locked --workspace --lib
cargo test --locked -p cli --test imports --test command
```

CI also runs [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) with [deny.toml](deny.toml). It fails if a crate in `Cargo.lock` has a known vulnerability, is a withdrawn version, or comes from a source other than crates.io. A new advisory can fail a PR that changes no dependency. Update the crate in a separate PR.

### End-to-end tests

Set `SAKANA_BIN` to the path of the Sakana Code 0.2.1 executable, then run the tests.

```sh
cargo test --locked -p cli --test e2e -- --ignored --test-threads=1
```

These tests run the real Sakana Code with a temporary directory as `HOME`. They mock the MCP server and model API. They never touch your Sakana Code settings or call a real model. CI runs them on Linux and macOS.

One more test uses the official MCP server "everything", which needs Node.js. Start version 1.0.0 of "everything" as shown in [ci.yml](.github/workflows/ci.yml). Set `EVERYTHING_URL` to `http://127.0.0.1:3001/mcp`. Then run the test.

```sh
cargo test --locked -p cli --test everything -- --ignored
```

### Release files

`shellcheck` reads both scripts without running them. `tests/install.sh` runs `install.sh` with a temporary `HOME`. The tests use release files from a local folder instead of GitHub.

```sh
shellcheck install.sh tests/install.sh
sh tests/install.sh
```

[release.yml](.github/workflows/release.yml) builds and tests the release files on macOS and Linux. A PR triggers a dry run if it changes `Cargo.lock` or another file listed under `pull_request.paths`. A dry run skips the `attest` and `draft` jobs. A maintainer can also start a dry run for any branch in the **Actions** tab.

For each dependency it checks, `cargo-about` must find a licence that [about.toml](about.toml) allows. The dry run also fails if a licence in the report has no source path.

This is how a maintainer makes a release.

1. Set the version in [Cargo.toml](Cargo.toml). If you change it, update `Cargo.lock` too. Set the heading of the top entry in [CHANGELOG.md](CHANGELOG.md) to that version and the release date.
2. Push a tag with `v` followed by the version number, such as `v0.1.0`. After the checks pass, `attest` creates a build attestation for all four archives. Then `draft` creates a draft release.
3. Check the draft, then publish it.

## What to preserve

- Keep the four guarantees in the [README](README.md). If your change affects any of them, say which ones in the PR.
- `crates/mcp` and `crates/module` must never panic.
- The Wasm must not import filesystem or socket capabilities. The `imports` test checks this.
- Never retry `tools/call` automatically.
- To support a new tool definition format, name a real server that uses it and add a test. In `testdata/`, keep only the structure and rewrite the server's text in your own words.
- If behavior changes, update [docs/architecture.md](docs/architecture.md) in the same PR.
- Explain why each new dependency is necessary.

## Pull requests

Keep each PR to one change. Use the [PR template](.github/pull_request_template.md) and keep all four headings.

`gh pr create --body-file` doesn't include the template automatically. Copy the template into your PR body file and fill it in.

Contributions are accepted under the Apache License 2.0.
