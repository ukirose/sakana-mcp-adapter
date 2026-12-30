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

// The tests cover the error codes of the host. Everything else here needs WASI.
#[cfg(any(target_os = "wasi", test))]
#[cfg_attr(test, allow(dead_code))]
mod wasi_http;

#[cfg(any(target_os = "wasi", test))]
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
            let report = mcp::call(
                &http,
                &call.endpoint,
                call.link,
                &call.remote,
                &call.arguments,
            );
            // An older server gets a handshake even if the call itself is not sent.
            let network =
                call.link != mcp::Link::Current || !matches!(report, mcp::Report::NotSent { .. });
            render::response(&call.origin, report, network)
        }
        Err(reason) => {
            let message = None;
            render::response(tool, mcp::Report::NotSent { reason, message }, false)
        }
    }
}
