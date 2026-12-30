//! Check a finished program. The release workflow runs this on each platform with the
//! program from the archive.
#[allow(dead_code)]
mod support;

use serde_json::{Value, json};
use std::{env, fs, process::Command};
use support::{Home, Request, Server, respond};

#[test]
#[ignore = "needs SAKANA_MCP_BIN"]
fn packed_program_writes_the_component_built_first() {
    let program =
        fs::canonicalize(env::var_os("SAKANA_MCP_BIN").expect("set SAKANA_MCP_BIN")).unwrap();
    let home = Home::new();
    assert_eq!(
        home.run(Command::new(&program).arg("--version"), "", ""),
        format!("sakana-mcp {}\n", env!("CARGO_PKG_VERSION"))
    );

    let mcp = Server::start(|mut stream, _| {
        let request = Request::read(&stream);
        let reply = json!({"jsonrpc":"2.0","id":request.json["id"],"result":{"resultType":"complete",
            "tools":[{"name":"lookup","inputSchema":{"type":"object"}}]}});
        respond(&mut stream, "application/json", &reply.to_string());
        Some(request)
    });
    let url = format!("{}/mcp", mcp.url);
    home.run(
        Command::new(&program).args(["add", "docs", &url]),
        "1\ny\n",
        &url,
    );
    assert_eq!(mcp.finish().len(), 1);

    let folder = home.root().join("wasm_tools/mcp-docs");
    let manifest: Value =
        toml::from_str(&fs::read_to_string(folder.join("manifest.toml")).unwrap()).unwrap();
    let module = fs::read(folder.join(manifest["source"].as_str().unwrap())).unwrap();
    assert!(
        module == include_bytes!(env!("COMPONENT_PATH")),
        "the module on disk is not the component built first"
    );
}
