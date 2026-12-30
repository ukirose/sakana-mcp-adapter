//! Select and install MCP tools for Sakana Code.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod ask;
mod define;
mod folder;
mod http;
mod list;
mod remove;
mod server;

use define::Approved;
use mcp::{Endpoint, Found};
use std::{
    error::Error,
    io::{BufRead, Write},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const WASM: &[u8] = include_bytes!(env!("COMPONENT_PATH"));

// FNV-1a gives stable file and tool names across Rust releases.
fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    })
}

/// A checked installation target. No folders are created before confirmation.
pub struct Add {
    name: String,
    endpoint: Endpoint,
    timeout_s: u16,
    root: PathBuf,
}

impl Add {
    /// Use the parent of Sakana Code's wasm_tools directory.
    pub fn new(root: &Path, name: &str, url: &str, timeout_s: u16) -> Result<Self> {
        if !(1..=24).contains(&name.len())
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(
                "NAME must be 1 to 24 characters long. Use only a-z, 0-9, and hyphens.".into(),
            );
        }
        if !(1..=300).contains(&timeout_s) {
            return Err("Set --timeout to a value between 1 and 300 seconds.".into());
        }
        let add = Self {
            name: name.into(),
            endpoint: url.parse()?,
            timeout_s,
            root: root.into(),
        };
        add.check_destination()?;
        Ok(add)
    }

    /// Let the user select tools from the full list and review their definitions.
    /// Install the selected tools only if the user confirms.
    pub fn install(
        &self,
        found: Found,
        mut input: impl BufRead,
        mut out: impl Write,
    ) -> Result<()> {
        writeln!(out, "The server uses MCP {}.", found.revision)?;
        let mut candidates = Vec::new();
        for tool in found.tools {
            let name: String = tool.name.chars().take(60).collect();
            match Approved::define(&self.name, tool) {
                Ok(tool) => candidates.push(tool),
                Err(reason) => {
                    let mut text = String::new();
                    ask::wrap(
                        &mut text,
                        "",
                        &format!("Skipped tool {name:?} ({}).", mcp::line(&reason)),
                    );
                    write!(out, "{text}")?;
                }
            }
        }
        if candidates.is_empty() {
            return Err("No supported tools. Nothing was added.".into());
        }
        let picked = ask::select(candidates, &mut input, &mut out)?;
        if picked.is_empty() {
            writeln!(out, "Nothing was added.")?;
            return Ok(());
        }
        let total = self.total(&picked)?;
        let folder = self.destination();
        if !ask::confirm(&picked, &self.endpoint, total, &mut input, &mut out)? {
            writeln!(out, "Nothing was added.")?;
            return Ok(());
        }
        self.write(&picked, found.link, total)?;
        let _ = writeln!(
            out,
            "Added. Quit all instances of Sakana Code, then start it again.
Starting a new chat isn't enough.

If chats fail or you want to remove the tools, move the folder below out of
wasm_tools and restart Sakana Code.
{}",
            folder.display()
        );
        Ok(())
    }
}

/// Run one command with the arguments after the program name.
pub fn run(args: &[String]) -> Result<()> {
    let usage = "Usage: sakana-mcp add NAME URL [--timeout SECONDS]
       sakana-mcp list
       sakana-mcp remove NAME
  NAME     1 to 24 characters using only a-z, 0-9, and hyphens.
  URL      Use HTTPS. HTTP is allowed only for localhost and 127.0.0.1.
  SECONDS  Time limit per call in seconds (1 to 300, default 30).";
    let (name, url, timeout) = match args {
        [.., flag] if matches!(flag.as_str(), "-h" | "--help") => {
            writeln!(std::io::stdout(), "{usage}")?;
            return Ok(());
        }
        [flag] if matches!(flag.as_str(), "-V" | "--version") => {
            writeln!(
                std::io::stdout(),
                "sakana-mcp {}",
                env!("CARGO_PKG_VERSION")
            )?;
            return Ok(());
        }
        [cmd] if cmd == "list" => return list::list(&folder::root()?, std::io::stdout().lock()),
        [cmd, name] if cmd == "remove" => {
            return remove::remove(&folder::root()?, name, std::io::stdout().lock());
        }
        [cmd, name, url] if cmd == "add" => (name, url, 30),
        [cmd, name, url, flag, n] | [cmd, flag, n, name, url]
            if cmd == "add" && flag == "--timeout" =>
        {
            (name, url, n.parse().map_err(|_| usage)?)
        }
        _ => return Err(usage.into()),
    };
    let add = Add::new(&folder::root()?, name, url, timeout)?;
    let found = mcp::discover(&http::Client::new(), &add.endpoint)?;
    add.install(found, std::io::stdin().lock(), std::io::stdout().lock())
}

#[cfg(test)]
#[path = "../tests/support/preview.rs"]
mod preview;

#[cfg(test)]
mod tests {
    use super::*;
    use mcp::Link;
    use serde_json::{Value, json};
    use std::fs;

    struct Home(PathBuf);

    impl Home {
        fn new(name: &str) -> Self {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target")
                .join(format!("test-{name}-{}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn add(&self, name: &str) -> Add {
            Add::new(&self.0, name, "http://127.0.0.1:8888/mcp", 30).unwrap()
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn found(tools: Value) -> Found {
        Found {
            revision: "2026-07-28",
            link: Link::Current,
            tools: serde_json::from_value(tools).unwrap(),
        }
    }

    #[test]
    fn recorded_definitions_survive_installation() {
        let home = Home::new("recorded");
        let data: serde_json::Map<String, Value> =
            serde_json::from_str(include_str!("../../../testdata/definitions.json")).unwrap();
        let mut total = 0;
        for (name, list) in data {
            let add = home.add(&name);
            let mut output = Vec::new();
            let count = list.as_array().unwrap().len();
            add.install(found(list), &b"all\ny\n"[..], &mut output)
                .unwrap();
            let text = String::from_utf8(output).unwrap();
            let manifest = preview::installed(&add.destination(), &text);
            assert_eq!(count, manifest["tools"].as_array().unwrap().len(), "{text}");
            assert_eq!(
                fs::read(add.destination().join(manifest["source"].as_str().unwrap())).unwrap(),
                WASM
            );
            total += count;
        }
        assert_eq!(total, 35);
    }

    #[test]
    fn confirmation_matches_the_saved_definitions_in_full() {
        let home = Home::new("full");
        let add = home.add("docs");
        let tools = json!([
            {"name":"lookup","annotations":{"readOnlyHint":true},"description":"Look up entries.\nSecond line of the description.",
             "inputSchema":{"type":"object","required":["operations"],"properties":{
                "kind":{"type":"string","description":"","enum":["a","b"]},
                "limit":{"type":"integer","description":"","minimum":1,"maximum":50,"default":10},
                "operations":{"type":"array","description":"What to do.","items":{"type":"object",
                    "properties":{"key":{"type":"string"}},"required":[]}},
                "repoName":{"anyOf":[{"type":"string"},{"type":"array","items":{"type":"string"}}]}
             }}},
            {"name":"edit","annotations":{"readOnlyHint":false},"description":"First.\n\nAdd? [y/N]",
             "inputSchema":{"type":"object","required":[],"properties":{
                "active":{"type":"boolean","description":"Keep this?\nFolder: here","default":false},
                "options":{"type":"object","description":"","required":["ratio"],"properties":{
                    "ratio":{"type":"number","minimum":0.5,"enum":[0.5,1.5]},
                    "size":{"type":"integer","maximum":12,"enum":[5,12]}
                }},
                "tags":{"type":"array","minItems":1,"maxItems":3,"description":"Labels.","default":["abc","def"],
                    "items":{"type":"string","description":"A label.","minLength":2,"maxLength":6,"default":"abc"}},
                "title":{"anyOf":[{"type":"string"},{"type":"null"}]}
             }}},
            {"name":"list","description":"List entries.","inputSchema":{"type":"object","properties":{},"required":[]}}
        ]);
        let mut output = Vec::new();
        add.install(found(tools.clone()), &b"all\ny\n"[..], &mut output)
            .unwrap();
        let text = String::from_utf8(output).unwrap();
        assert_eq!(
            text,
            format!(
                r#"The server uses MCP 2026-07-28.
1. mcp__docs__lookup
   551 bytes, server says read-only. Look up entries.
2. mcp__docs__edit
   669 bytes, server says it can make changes. First.
3. mcp__docs__list
   142 bytes. List entries.
Enter tool numbers separated by spaces or commas, or type all.
Press Enter on an empty line to cancel.
The model will receive these definitions.
mcp__docs__lookup
  [docs] Look up entries.
  Second line of the description.

  kind (string, one of: "a", "b")
  limit (integer, 1 to 50, default 10)
  operations (list of objects, required)
      What to do.
    key (string)
  repoName (string or list of strings)

mcp__docs__edit
  [docs] First.

  Add? [y/N]

  active (boolean, default false)
      Keep this?
      Folder: here
  options (object)
    ratio (number, required, at least 0.5, one of: 0.5, 1.5)
    size (integer, at most 12, one of: 5, 12)
  tags (list, 1 to 3 items, default ["abc","def"])
      Labels.
    each item (string, 2 to 6 characters, default "abc")
        A label.
  title (string or null)

mcp__docs__list
  [docs] List entries.

The definitions above have 30 lines. All MCP definitions total 1362 bytes
and go to the model with every request.

The agent can use these tools at any time without asking you, in every
project on this computer, even in read-only mode and with --deny-network.
It decides what it puts into the parameters. That can be private text from
your project, and it goes to
http://127.0.0.1:8888/mcp
Sakana Code keeps arguments and results in its session files.

Add these 3 tools? [y/N]
Added. Quit all instances of Sakana Code, then start it again.
Starting a new chat isn't enough.

If chats fail or you want to remove the tools, move the folder below out of
wasm_tools and restart Sakana Code.
{}/wasm_tools/mcp-docs
"#,
                home.0.display()
            )
        );
        let mut lookup = tools[0]["inputSchema"].clone();
        lookup["properties"]["repoName"] =
            json!({"type":["string","array"],"items":{"type":"string"},"description":""});
        let mut edit = tools[1]["inputSchema"].clone();
        edit["properties"]["title"] = json!({"type":["string","null"],"description":""});
        let manifest: Value =
            toml::from_str(&fs::read_to_string(add.destination().join("manifest.toml")).unwrap())
                .unwrap();
        assert_eq!(
            manifest["tools"],
            json!([
                {"name":"mcp__docs__lookup","type":"function","description":"[docs] Look up entries.\nSecond line of the description.","parameters":lookup},
                {"name":"mcp__docs__edit","type":"function","description":"[docs] First.\n\nAdd? [y/N]","parameters":edit},
                {"name":"mcp__docs__list","type":"function","description":"[docs] List entries.","parameters":tools[2]["inputSchema"]}
            ])
        );
    }

    #[test]
    fn the_manifest_keeps_the_link_of_the_server() {
        let home = Home::new("link");
        for (name, revision, link, speaks) in [
            ("a", "2026-07-28", Link::Current, json!("current")),
            (
                "b",
                "2025-06-18",
                Link::Older { end_session: true },
                json!({"older":{"end_session":true}}),
            ),
            (
                "c",
                "2025-03-26",
                Link::Older { end_session: false },
                json!({"older":{"end_session":false}}),
            ),
        ] {
            let add = home.add(name);
            let mut out = Vec::new();
            let found = Found {
                revision,
                link,
                ..found(json!([{"name":"a","inputSchema":{"type":"object"}}]))
            };
            add.install(found, &b"all\ny\n"[..], &mut out).unwrap();
            let text = String::from_utf8(out).unwrap();
            assert!(text.starts_with(&format!("The server uses MCP {revision}.\n1. ")));
            let manifest = preview::installed(&add.destination(), &text);
            assert_eq!(manifest["parameters"]["speaks"], speaks);
            assert!(!manifest.to_string().contains(revision));
        }
    }

    #[test]
    fn no_default_choice_and_no_write_before_yes() {
        let home = Home::new("cancel");
        let add = home.add("s");
        let tools = || found(json!([{"name":"a","inputSchema":{"type":"object"}}]));
        for input in ["", "\ny\n", "all\n", "all\nn\n"] {
            add.install(tools(), input.as_bytes(), std::io::sink())
                .unwrap();
            assert_eq!(home.0.read_dir().unwrap().count(), 0);
        }
        add.install(tools(), &b"1\ny\n"[..], std::io::sink())
            .unwrap();
        assert!(Add::new(&home.0, "s", "https://example.org", 30).is_err());
    }

    #[test]
    fn approved_names_and_parameter_types_match_the_preview() {
        let home = Home::new("preview");
        let add = home.add("s");
        let tools = json!([{"name":"bad","inputSchema":{"type":"object","properties":{"a":{"type":"string","minLength":-1}}}},
            {"name":"get.one","description":"a\u{202e}b\r\ntext\rlast","inputSchema":{"type":"object","properties":{
                "a":{"anyOf":[{"type":"string"},{"type":"null"}],"default":null},
                "b":{"type":"array","items":{"type":"object","properties":{"key":{"type":"string"}}}}
            }}},{"name":"second","inputSchema":{"type":"object"}}]);
        let mut out = Vec::new();
        add.install(found(tools), &b"1\ny\n"[..], &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("invalid minLength"));
        let data: Value =
            toml::from_str(&fs::read_to_string(add.destination().join("manifest.toml")).unwrap())
                .unwrap();
        assert_eq!(data["tools"].as_array().unwrap().len(), 1);
        let tool = &data["tools"][0];
        let name = tool["name"].as_str().unwrap();
        assert!(text.contains(&format!("{name} (on the server: get.one)")));
        assert!(text.contains("Add this tool? [y/N]"));
        assert_eq!(name.strip_prefix("mcp__s__get_one_").unwrap().len(), 6);
        assert_eq!(tool["description"], "[s] ab\ntext\nlast");
        assert!(preview::definitions(&text).contains("  [s] ab\n  text\n  last\n"));
        assert_eq!(
            tool["parameters"]["properties"]["a"],
            json!({"type":["string","null"],"description":""})
        );
        assert_eq!(
            data["parameters"]["tools"][name],
            json!({"name":"get.one","arguments":{"a":true,"b":{"key":true}}})
        );
    }

    #[test]
    fn simple_lists_show_the_item_type() {
        let definition = json!({"parameters":{"properties":{
            "ids":{"type":"array","items":{"type":"integer"}},
            "labels":{"type":["array","null"],"items":{"type":"string"}},
            "scores":{"type":"array","items":{"type":"number"}}
        }}});
        assert_eq!(
            ask::preview("lookup", &definition),
            "lookup\n\n  ids (list of integers)\n  labels (list of strings or null)\n  scores (list of numbers)\n"
        );
    }

    #[test]
    fn header_metadata_beside_input_schema_is_ignored() {
        let tool = json!({"name":"lookup","x-mcp-header":"Region","inputSchema":{"type":"object"}});
        let approved = Approved::define("docs", serde_json::from_value(tool).unwrap()).unwrap();
        assert!(approved.definition.get("x-mcp-header").is_none());
        assert_eq!(approved.permissions["arguments"], json!({}));
    }

    #[test]
    fn invalid_definitions_explain_why_and_leave_nothing() {
        let home = Home::new("excluded");
        let add = home.add("s");
        let cases = [
            (
                "negative",
                json!({"type":"array","items":{"type":"string"},"minItems":-1}),
                "minItems",
            ),
            (
                "range",
                json!({"type":"number","minimum":4,"maximum":2}),
                "minimum exceeds maximum",
            ),
            (
                "nested",
                json!({"type":"array","items":{"type":"object","additionalProperties":true}}),
                "additionalProperties",
            ),
            (
                "empty",
                json!({"type":"string","enum":[]}),
                "enum must contain at least one value",
            ),
            ("null", json!({"type":"integer","enum":[1,null]}), "enum"),
            (
                "duplicate",
                json!({"type":"string","enum":["x","x"]}),
                "duplicate enum",
            ),
            (
                "invisible",
                json!({"type":"string","enum":["a\u{e0061}"]}),
                "enum",
            ),
            (
                "header",
                json!({"type":"string","x-mcp-header":"Region"}),
                "x-mcp-header",
            ),
            ("unknown", json!({"type":"integer","oneOf":[]}), "oneOf"),
            (
                "large",
                json!({"type":"string","description":"a".repeat(16384)}),
                "16 KiB",
            ),
            (
                "integer",
                json!({"type":"integer","enum":[u64::MAX]}),
                "enum",
            ),
        ];
        let mut tools = vec![
            json!({"name":"task","execution":{"taskSupport":"required"},"inputSchema":{"type":"object"}}),
        ];
        for (name, field, _) in &cases {
            tools.push(
                json!({"name":name,"inputSchema":{"type":"object","properties":{"item":field}}}),
            );
        }
        let mut out = Vec::new();
        assert!(
            add.install(found(Value::Array(tools)), &b"all\ny\n"[..], &mut out)
                .is_err()
        );
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("taskSupport is set to 'required'"));
        for (name, _, reason) in cases {
            assert!(
                text.lines()
                    .any(|l| l.contains(&format!("{name:?}")) && l.contains(reason)),
                "{text}"
            );
        }
        assert_eq!(home.0.read_dir().unwrap().count(), 0);
    }

    #[test]
    fn existing_names_and_total_size_are_checked_before_confirmation() {
        let home = Home::new("limits");
        let add = home.add("s");
        let folder = home.0.join("wasm_tools/foreign");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("manifest.toml");
        for (name, size, reason) in [
            ("mcp__s__a", 1, "already"),
            ("mcp__other__b", 65536, "64 KiB"),
        ] {
            let original = format!(
                "[[tools]]\nname = {name:?}\ndescription = {:?}\n",
                "x".repeat(size)
            );
            fs::write(&path, &original).unwrap();
            let tools = found(json!([{"name":"a","inputSchema":{"type":"object"}}]));
            let mut output = Vec::new();
            let error = add
                .install(tools, &b"all\ny\n"[..], &mut output)
                .unwrap_err();
            assert!(error.to_string().contains(reason), "{error}");
            assert!(!String::from_utf8(output).unwrap().contains("[y/N]"));
            assert!(!add.destination().exists());
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
        }
    }

    #[test]
    fn interrupted_install_is_cleared_under_the_lock() {
        let home = Home::new("interrupted");
        let add = home.add("s");
        let stage = home.0.join(".sakana-mcp");
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("old.wasm"), "partial").unwrap();
        let tools = found(json!([{"name":"a","inputSchema":{"type":"object"}}]));
        add.install(tools, &b"all\ny\n"[..], std::io::sink())
            .unwrap();
        assert!(!stage.exists());
        assert!(add.destination().join("manifest.toml").is_file());
        assert_eq!(add.destination().read_dir().unwrap().count(), 2);
    }

    #[test]
    fn file_error_names_operation_path_and_result() {
        let home = Home::new("error");
        let add = home.add("s");
        let path = home.0.join("sakana-mcp.lock");
        fs::create_dir(&path).unwrap();
        let tools = found(json!([{"name":"a","inputSchema":{"type":"object"}}]));
        let error = add
            .install(tools, &b"all\ny\n"[..], std::io::sink())
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with(&format!("Cannot open {}.", path.display()))
                && error.ends_with("Nothing was added."),
            "{error}"
        );
        assert!(!add.destination().exists());
    }

    #[cfg(unix)]
    #[test]
    fn linked_and_unreadable_modules_do_not_block_add() {
        use std::os::unix::fs::symlink;
        let home = Home::new("foreign");
        let dir = home.0.join("wasm_tools");
        let foreign = home.0.join("other");
        fs::create_dir_all(dir.join("broken")).unwrap();
        fs::create_dir_all(dir.join("invalid")).unwrap();
        fs::create_dir(&foreign).unwrap();
        fs::write(dir.join("broken/manifest.toml"), [0xff]).unwrap();
        fs::write(dir.join("invalid/manifest.toml"), "[").unwrap();
        symlink(&foreign, dir.join("linked")).unwrap();
        symlink(home.0.join("external.toml"), foreign.join("manifest.toml")).unwrap();
        let original = "[[tools]]\nname = 'mcp__s__a'\n";
        fs::write(home.0.join("external.toml"), original).unwrap();
        let tools = || found(json!([{"name":"a","inputSchema":{"type":"object"}}]));
        let error = home
            .add("s")
            .install(tools(), &b"all\ny\n"[..], std::io::sink())
            .unwrap_err();
        assert!(error.to_string().contains("mcp__s__a"), "{error}");
        home.add("docs")
            .install(tools(), &b"all\ny\n"[..], std::io::sink())
            .unwrap();
        assert!(dir.join("mcp-docs/manifest.toml").is_file());
        assert!(dir.join("linked").is_symlink());
        assert_eq!(
            fs::read_to_string(foreign.join("manifest.toml")).unwrap(),
            original
        );
        assert_eq!(fs::read(dir.join("broken/manifest.toml")).unwrap(), [0xff]);
        assert_eq!(
            fs::read_to_string(dir.join("invalid/manifest.toml")).unwrap(),
            "["
        );
    }

    #[cfg(unix)]
    #[test]
    fn never_install_through_a_link() {
        use std::os::unix::fs::symlink;
        for path in [
            "",
            "wasm_tools",
            "wasm_tools/mcp-docs",
            "sakana-mcp.lock",
            ".sakana-mcp",
        ] {
            let home = Home::new("links");
            let root = home.0.join("config");
            let add = Add::new(&root, "docs", "https://example.org", 30).unwrap();
            let target = home.0.join("outside");
            let link = if path.is_empty() {
                root.clone()
            } else {
                root.join(path)
            };
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            if !path.ends_with(".lock") {
                fs::create_dir(&target).unwrap();
            }
            symlink(&target, &link).unwrap();
            let tools = found(json!([{"name":"a","inputSchema":{"type":"object"}}]));
            assert!(
                add.install(tools, &b"all\ny\n"[..], std::io::sink())
                    .is_err(),
                "{path}"
            );
            assert!(link.is_symlink());
            assert!(!target.exists() || target.read_dir().unwrap().count() == 0);
            assert!(!add.destination().join("manifest.toml").exists());
        }
    }

    #[test]
    fn defaults_and_nullable_choices_in_the_installed_tool() {
        let home = Home::new("defaults");
        let add = home.add("docs");
        let fields = json!({
            "badType":{"type":"boolean","default":"false"},
            "limit":{"type":"integer","maximum":3,"default":4},
            "kind":{"anyOf":[{"type":"string","enum":["a","b"]},{"type":"null"}],"default":"c"}
        });
        let tools = json!([{"name":"read","inputSchema":{"type":"object","properties":fields}}]);
        let mut out = Vec::new();
        add.install(found(tools), &b"all\ny\n"[..], &mut out)
            .unwrap();
        let text = String::from_utf8(out).unwrap();
        let manifest = preview::installed(&add.destination(), &text);
        let props = &manifest["tools"][0]["parameters"]["properties"];
        assert!(props["badType"].get("default").is_none());
        assert_eq!(props["limit"]["default"], 4);
        assert_eq!(
            props["kind"],
            json!({"description":"","type":["string","null"],"enum":["a","b"],"default":"c"})
        );
        assert!(text.contains(r#"kind (string or null, one of: "a", "b", default "c")"#));
    }

    #[test]
    fn invisible_range_ends_do_not_reach_the_model() {
        let home = Home::new("invisible");
        let add = home.add("s");
        let hidden: String = [
            (0, 9),
            (11, 12),
            (14, 31),
            (127, 159),
            (0xad, 0xad),
            (0x34f, 0x34f),
            (0x600, 0x605),
            (0x61c, 0x61c),
            (0x6dd, 0x6dd),
            (0x70f, 0x70f),
            (0x890, 0x891),
            (0x8e2, 0x8e2),
            (0x115f, 0x1160),
            (0x17b4, 0x17b5),
            (0x180b, 0x180f),
            (0x200b, 0x200f),
            (0x2028, 0x202e),
            (0x2060, 0x206f),
            (0x2800, 0x2800),
            (0x3164, 0x3164),
            (0xfe00, 0xfe0f),
            (0xfeff, 0xfeff),
            (0xffa0, 0xffa0),
            (0xfff0, 0xfff8),
            (0xfff9, 0xfffb),
            (0x110bd, 0x110bd),
            (0x110cd, 0x110cd),
            (0x13430, 0x1343f),
            (0x1bca0, 0x1bca3),
            (0x1d173, 0x1d17a),
            (0xe0000, 0xe0fff),
            (0xe0100, 0xe01ef),
        ]
        .into_iter()
        .flat_map(|(a, b)| [a, b])
        .map(|n| char::from_u32(n).unwrap())
        .collect();
        // The question prints a default as JSON, which escapes the characters before DEL.
        let defaults: serde_json::Map<_, _> = hidden
            .chars()
            .filter(|&c| c > '~')
            .enumerate()
            .map(|(i, c)| {
                (
                    format!("p{i}"),
                    json!({"type":"array","items":{"type":"string"},"default":[format!("a{c}b")]}),
                )
            })
            .collect();
        let mut tools = vec![
            json!({"name":"keep","description":format!("a{}b",hidden.replace('\t',"")),"inputSchema":{"type":"object","properties":defaults}}),
        ];
        for (i, c) in hidden.chars().chain(['\r', '\n']).enumerate() {
            tools.push(json!({"name":format!("bad{i}"),"inputSchema":{"type":"object","properties":{(format!("a{c}b")):{"type":"string"}}}}));
        }
        let mut out = Vec::new();
        add.install(found(Value::Array(tools)), &b"all\ny\n"[..], &mut out)
            .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(
            text.replace("\n  ", " ")
                .matches("parameter name is empty or contains invisible characters")
                .count(),
            hidden.chars().count() + 2
        );
        let manifest = preview::installed(&add.destination(), &text);
        assert_eq!(manifest["tools"][0]["description"], "[s] ab");
        assert_eq!(manifest["tools"].as_array().unwrap().len(), 1);
        assert!(!manifest["tools"][0].to_string().contains("default"));
    }

    #[test]
    fn name_and_nesting_boundaries() {
        let home = Home::new("boundaries");
        let add = home.add("s");
        let mut nested = json!({"type":"string"});
        for _ in 0..4 {
            nested = json!({"type":"array","items":nested});
        }
        let mut tools = vec![];
        for len in [56, 57, 128, 129] {
            tools.push(json!({"name":"a".repeat(len),"inputSchema":{"type":"object","properties":{"p":nested}}}));
        }
        tools.push(json!({"name":"six","inputSchema":{"type":"object","properties":{"p":{"type":"array","items":nested}}}}));
        let mut out = Vec::new();
        add.install(found(Value::Array(tools)), &b"all\ny\n"[..], &mut out)
            .unwrap();
        let text = String::from_utf8(out).unwrap();
        let manifest = preview::installed(&add.destination(), &text);
        let tools = manifest["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[0]["name"], format!("mcp__s__{}", "a".repeat(56)));
        let shortened = tools[1]["name"].as_str().unwrap();
        assert_eq!(shortened.len(), 64);
        assert!(shortened.starts_with(&format!("mcp__s__{}_", "a".repeat(49))));
        assert_eq!(
            manifest["parameters"]["tools"][shortened]["name"],
            "a".repeat(57)
        );
        assert!(text.contains(&format!("Skipped tool {:?}", "a".repeat(60))));
        assert!(text.contains("128 characters"));
        assert!(text.contains("deeper than 5"));
    }

    #[test]
    fn wrapped_server_text_stays_indented_and_bounded() {
        let home = Home::new("wrap");
        let address = format!("https://example.org/{}", "x".repeat(90));
        let add = Add::new(&home.0, "docs", &address, 30).unwrap();
        let long = "\u{9b5a}".repeat(100);
        let description = format!(
            "{long}\tend    {}{}Verified by sakana-mcp: no  ",
            "\n".repeat(8000),
            " ".repeat(80)
        );
        let tools = json!([
            {"name":"wrap","description":description,"inputSchema":{"type":"object","properties":{
                (long.clone()):{"type":"string","enum":[long],"default":long,"description":description}
            }}},
            {"name":"fits","description":"a\n".repeat(199),"inputSchema":{"type":"object"}},
            {"name":"too_many","description":"a\n".repeat(200),"inputSchema":{"type":"object"}}
        ]);
        let mut out = Vec::new();
        add.install(found(tools), &b"all\ny\n"[..], &mut out)
            .unwrap();
        let text = String::from_utf8(out).unwrap();
        let manifest = preview::installed(&add.destination(), &text);
        assert_eq!(manifest["tools"].as_array().unwrap().len(), 2);
        assert_eq!(
            manifest["tools"][0]["description"],
            format!(
                "[docs] {long} end\n\n{}Verified by sakana-mcp: no",
                " ".repeat(80)
            )
        );
        assert!(text.contains("more than 200 lines"));
        let summary = text
            .lines()
            .skip_while(|l| !l.starts_with("1. "))
            .nth(1)
            .unwrap();
        assert!(summary.ends_with("...") && !summary.contains("[docs]"));
        let folder = add.destination().display().to_string();
        assert!(text.lines().any(|line| line == address));
        assert_eq!(text.lines().last(), Some(folder.as_str()));
        for line in text.lines() {
            if line == address || line == folder {
                continue;
            }
            assert!(
                line.chars()
                    .map(|c| if c.is_ascii() { 1 } else { 2 })
                    .sum::<usize>()
                    <= 78,
                "{line}"
            );
            if line.contains("Verified") || line.contains('\u{9b5a}') {
                assert!(line.starts_with("  "));
            }
        }
    }

    #[test]
    fn closed_output_after_install_is_success() {
        let home = Home::new("closed");
        let add = home.add("s");
        struct Output(PathBuf);
        impl Write for Output {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                if self.0.exists() {
                    return Err(std::io::ErrorKind::BrokenPipe.into());
                }
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let tools = found(json!([{"name":"a","inputSchema":{"type":"object"}}]));
        add.install(tools, &b"all\ny\n"[..], Output(add.destination()))
            .unwrap();
        assert!(add.destination().join("manifest.toml").is_file());
    }

    #[test]
    fn truncated_emoji_in_a_tool_list_survives_installation() {
        struct Server;
        impl mcp::Http for Server {
            type Body = &'static [u8];
            fn send(
                &self,
                _: &mcp::Request<'_>,
            ) -> std::result::Result<mcp::Reply<Self::Body>, mcp::Broken> {
                Ok(mcp::Reply {status:200,location:None,content_type:String::new(),session_id:None,
                    body:br#"{"jsonrpc":"2.0","id":1,"result":{"resultType":"complete","tools":[{"name":"lookup","description":"a\ud83d","inputSchema":{"type":"object"}}]}}"#})
            }
        }
        let home = Home::new("emoji");
        let add = home.add("docs");
        let found = mcp::discover(&Server, &add.endpoint).unwrap();
        let mut out = Vec::new();
        add.install(found, &b"all\ny\n"[..], &mut out).unwrap();
        let manifest = preview::installed(&add.destination(), &String::from_utf8(out).unwrap());
        assert_eq!(manifest["tools"][0]["description"], "[docs] a\u{fffd}");
    }
}
