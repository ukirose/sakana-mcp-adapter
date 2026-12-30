//! Sakana Code tool module. Only the host bindings require WASI.
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

mod render;
mod settings;

#[cfg(target_os = "wasi")]
mod wasi_http;

#[cfg(target_os = "wasi")]
wit_bindgen::generate!({ path: "../../wit", world: "tool-module-wasi", generate_all });

#[cfg(target_os = "wasi")]
struct Component;
#[cfg(target_os = "wasi")]
export!(Component);

#[cfg(target_os = "wasi")]
impl Guest for Component {
    fn invoke(tool_name: String, args_json: String) -> String {
        invoke(
            &sakanacode::tool::host::parameters(),
            &tool_name,
            &args_json,
            wasi_http::Client::new,
        )
    }
}

/// Validate the manifest and arguments before creating the HTTP client.
/// Return the tool output to Sakana Code.
pub fn invoke<H: mcp::Http>(
    parameters: &str,
    tool: &str,
    args: &str,
    connect: impl FnOnce(u16) -> H,
) -> String {
    match settings::Invocation::parse(parameters, tool, args) {
        Ok(call) => {
            let http = connect(call.timeout_s);
            let report = mcp::call(&http, &call.endpoint, &call.remote, &call.arguments);
            render::response(&call.origin, report)
        }
        Err(reason) => render::response(tool, mcp::Report::NotSent(reason)),
    }
}
