use std::process::ExitCode;

fn main() -> ExitCode {
    #[expect(
        deprecated,
        reason = "ring is the only TLS provider enabled in this build"
    )]
    if rustls::crypto::ring::default_provider()
        .install_default()
        .is_err()
    {
        eprintln!("Cannot initialize TLS with ring.");
        return ExitCode::FAILURE;
    }
    let Ok(args) = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string())
        .collect::<Result<Vec<_>, _>>()
    else {
        eprintln!("sakana-mcp: Arguments must be valid UTF-8.");
        return ExitCode::FAILURE;
    };
    match cli::run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sakana-mcp: {e}");
            ExitCode::FAILURE
        }
    }
}
