#[test]
fn help_and_version_use_stdout() {
    for flag in ["-h", "--help", "-V", "--version"] {
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_sakana-mcp"))
            .arg(flag)
            .output()
            .unwrap();
        assert!(result.status.success() && result.stderr.is_empty());
        let text = String::from_utf8(result.stdout).unwrap();
        if matches!(flag, "-h" | "--help") {
            assert!(text.starts_with("Usage: sakana-mcp add NAME URL [--timeout SECONDS]\n"));
            for key in ["NAME", "URL", "SECONDS"] {
                assert!(text.lines().any(|s| s.trim_start().starts_with(key)));
            }
        } else {
            assert_eq!(text, format!("sakana-mcp {}\n", env!("CARGO_PKG_VERSION")));
        }
    }
}

#[cfg(unix)]
#[test]
fn invalid_utf8_is_a_usage_error() {
    use std::os::unix::ffi::OsStrExt;
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_sakana-mcp"))
        .arg(std::ffi::OsStr::from_bytes(b"\xff"))
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(
        result.stderr,
        b"sakana-mcp: Arguments must be valid UTF-8.\n"
    );
}
