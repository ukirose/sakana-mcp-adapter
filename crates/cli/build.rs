use std::{env, path::PathBuf, process};

fn main() {
    println!("cargo:rerun-if-env-changed=SAKANA_MCP_WASM");
    let path = env::var_os("SAKANA_MCP_WASM")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("../../target/wasm32-wasip2/release/module.wasm"));
    if !path.is_file() {
        eprintln!(
            "Missing {}, build the component with cargo build --release -p module --target wasm32-wasip2 or set SAKANA_MCP_WASM.",
            path.display()
        );
        process::exit(1);
    }
    println!("cargo:rerun-if-changed={}", path.display());
    println!(
        "cargo:rustc-env=COMPONENT_PATH={}",
        path.canonicalize()
            .expect("cannot resolve component path")
            .display()
    );
}
