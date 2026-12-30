use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

/// A temporary home. The program gets no other variables.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("command-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn root(&self) -> PathBuf {
        let config = if cfg!(target_os = "macos") {
            "Library/Application Support"
        } else {
            ".config"
        };
        self.0.join(config).join("ai.sakana.sakanacode")
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.root().join("wasm_tools").join(name)
    }

    /// Install a server like a user who approves every tool. This needs no network.
    fn add(&self, name: &str, url: &str, tools: Value) {
        let found = mcp::Found {
            revision: "2026-07-28",
            link: mcp::Link::Current,
            tools: serde_json::from_value(tools).unwrap(),
        };
        cli::Add::new(&self.root(), name, url, 30)
            .unwrap()
            .install(found, &b"all\ny\n"[..], std::io::sink())
            .unwrap();
    }

    fn deepwiki(&self) {
        let tools = json!([{"name":"read_wiki_structure",
            "description":"Get a list of documentation topics for a GitHub repository.",
            "inputSchema":{"type":"object","required":["repoName"],"properties":{"repoName":{"type":"string",
                "description":"GitHub repository in owner/repo format (e.g. \"facebook/react\")."}}}}]);
        self.add("deepwiki", "https://mcp.deepwiki.com/mcp", tools);
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sakana-mcp"));
        command.args(args).env_clear().env("HOME", &self.0);
        command
    }

    fn success(&self, args: &[&str]) -> String {
        let result = self.command(args).output().unwrap();
        assert!(
            result.status.success() && result.stderr.is_empty(),
            "{result:?}"
        );
        String::from_utf8(result.stdout).unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn failure(result: Output) -> String {
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(result.stdout.is_empty(), "{result:?}");
    String::from_utf8(result.stderr).unwrap()
}

#[test]
fn documented_examples_match_the_output() {
    let home = Home::new("examples");
    let version = |number: &str| format!("written by sakana-mcp {number}");
    let example = |documents: &[&str], args: &[&str]| {
        let text = home
            .success(args)
            .replace(
                &home.root().display().to_string(),
                "/home/you/.config/ai.sakana.sakanacode",
            )
            // The documents keep their examples when the version changes.
            .replace(&version(env!("CARGO_PKG_VERSION")), &version("0.1.0"));
        let example = format!("$ sakana-mcp {}\n{text}```\n", args.join(" "));
        for document in documents {
            assert!(document.contains(&example), "{example}");
        }
    };
    home.deepwiki();
    let readme = include_str!("../../../README.md");
    let architecture = include_str!("../../../docs/architecture.md");
    example(&[readme], &["list"]);

    let folder = home.folder("mcp-docs");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("manifest.toml"), "").unwrap();
    let folder = home.folder("weather");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("manifest.toml"), "name = '@std/weather'").unwrap();
    example(&[architecture], &["list"]);

    example(&[readme, architecture], &["remove", "deepwiki"]);
}

#[test]
fn a_reader_that_closes_early_is_not_an_error() {
    let home = Home::new("closed");
    home.deepwiki();
    for args in [&["list"][..], &["remove", "deepwiki"]] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let result = home.command(args).stdout(writer).output().unwrap();
        assert!(
            result.status.success() && result.stderr.is_empty(),
            "{result:?}"
        );
    }
    assert!(!home.folder("mcp-deepwiki").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn an_incomplete_list_is_an_error() {
    let home = Home::new("full");
    let full = fs::File::options().write(true).open("/dev/full").unwrap();
    let error = failure(home.command(&["list"]).stdout(full).output().unwrap());
    assert!(
        error.starts_with("sakana-mcp: No space left on device"),
        "{error}"
    );
}

#[test]
fn one_of_two_processes_removes_the_server() {
    let home = Home::new("processes");
    for _ in 0..10 {
        home.deepwiki();
        let started = [(); 2].map(|()| {
            home.command(&["remove", "deepwiki"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        });
        let results = started.map(|child| child.wait_with_output().unwrap());
        let [a, b] = results;
        let (removed, missing) = if a.status.success() { (a, b) } else { (b, a) };
        assert!(removed.status.success() && removed.stdout.starts_with(b"Removed."));
        let error = failure(missing);
        assert!(
            error.starts_with("sakana-mcp: deepwiki isn't installed."),
            "{error}"
        );
        assert_eq!(home.folder("").read_dir().unwrap().count(), 0);
        assert!(!home.root().join(".sakana-mcp").exists());
    }
}

#[test]
fn wrong_arguments_change_nothing() {
    let home = Home::new("arguments");
    home.deepwiki();
    for args in [
        &["list", "deepwiki"][..],
        &["remove"],
        &["remove", "deepwiki", "again"],
        &["delete", "deepwiki"],
        &[],
    ] {
        let error = failure(home.command(args).output().unwrap());
        assert!(error.starts_with("sakana-mcp: Usage: "), "{args:?} {error}");
    }
    for name in [
        "",
        "../wasm_tools/mcp-deepwiki",
        "deepwiki/",
        "Deepwiki",
        "deep\nwiki",
    ] {
        let error = failure(home.command(&["remove", name]).output().unwrap());
        assert!(
            error.starts_with("sakana-mcp: NAME must be 1 to 24"),
            "{error}"
        );
    }
    assert!(home.folder("mcp-deepwiki/manifest.toml").is_file());
}

#[test]
fn help_and_version_use_stdout() {
    for args in [
        &["-h"][..],
        &["--help"],
        &["add", "--help"],
        &["list", "--help"],
        &["remove", "--help"],
        &["-V"],
        &["--version"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_sakana-mcp"))
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success() && result.stderr.is_empty());
        let text = String::from_utf8(result.stdout).unwrap();
        if matches!(args.last(), Some(&"-h" | &"--help")) {
            assert!(text.starts_with("Usage: sakana-mcp add NAME URL [--timeout SECONDS]\n"));
            for command in ["sakana-mcp list", "sakana-mcp remove NAME"] {
                assert!(text.lines().any(|s| s.trim_start() == command));
            }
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
    let result = Command::new(env!("CARGO_BIN_EXE_sakana-mcp"))
        .arg(std::ffi::OsStr::from_bytes(b"\xff"))
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(
        result.stderr,
        b"sakana-mcp: Arguments must be valid UTF-8.\n"
    );
}
