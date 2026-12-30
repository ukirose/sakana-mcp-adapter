//! What is installed in wasm_tools. Only this file reads a manifest for `list` and `remove`.
use mcp::Endpoint;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;

/// A definition that the model reads.
pub(crate) struct Tool {
    pub name: String,
    pub bytes: usize,
}

/// A server that sakana-mcp installed and Sakana Code can load.
pub(crate) struct Server {
    pub name: String,
    pub version: String,
    pub endpoint: Endpoint,
}

/// One folder in wasm_tools, whoever wrote it. Sakana Code loads it as a module.
pub(crate) struct Folder {
    pub path: PathBuf,
    /// The definitions whose names start with `mcp__`. `add` counts the same ones.
    pub tools: Vec<Tool>,
    /// The installed server, or why there is none.
    pub server: Result<Server>,
    /// The files that `remove` deletes, or why it leaves the folder unchanged.
    pub files: Result<Vec<String>>,
}

const MAX_BYTES: u64 = 0;

impl Folder {
    /// Read and check one folder.
    pub fn read(path: PathBuf) -> Self {
        Self {
            path,
            tools: Vec::new(),
            server: Err("not implemented".into()),
            files: Err("not implemented".into()),
        }
    }
}

/// Read every folder in wasm_tools, sorted by name.
pub(crate) fn installed(_root: &Path) -> Result<Vec<Folder>> {
    Err("not implemented".into())
}

/// List the files of a folder, if sakana-mcp wrote all of them.
pub(crate) fn owned_files(_folder: &Path) -> Result<Vec<String>> {
    Err("not implemented".into())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{Add, list::list, remove::remove};
    use serde_json::{Value, json};
    use std::{
        collections::BTreeMap,
        fs,
        sync::atomic::{AtomicUsize, Ordering},
    };

    const FOREIGN: &str = "sakana-mcp didn't write this folder.";
    const NOTE: &str = "
If Sakana Code was running during the last change, it may still use the old
tools. Quit all instances, then start it again.
";

    /// A temporary folder that contains the configuration folder of Sakana Code.
    pub(crate) struct Home(pub PathBuf);

    impl Home {
        pub fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target")
                .join(format!("test-installed-{}-{id}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        pub fn root(&self) -> PathBuf {
            self.0.join("config")
        }

        pub fn folder(&self, name: &str) -> PathBuf {
            self.root().join("wasm_tools").join(name)
        }

        /// Install a server like a user who approves every tool. Return what `add` prints.
        pub fn try_add(&self, name: &str, tools: Value) -> crate::Result<String> {
            let mut out = Vec::new();
            Add::new(&self.root(), name, "https://example.org/mcp", 30)?.install(
                serde_json::from_value(tools)?,
                &b"all\ny\n"[..],
                &mut out,
            )?;
            Ok(String::from_utf8(out)?)
        }

        pub fn add(&self, name: &str, tools: Value) -> String {
            self.try_add(name, tools).unwrap()
        }

        /// Run `list` and check that it changes nothing.
        pub fn list(&self) -> String {
            let before = self.snapshot();
            let mut out = Vec::new();
            list(&self.root(), &mut out).unwrap();
            assert!(self.snapshot() == before);
            String::from_utf8(out).unwrap()
        }

        pub fn remove(&self, name: &str) -> Result<String> {
            let mut out = Vec::new();
            remove(&self.root(), name, &mut out).map_err(|e| e.to_string())?;
            Ok(String::from_utf8(out).unwrap())
        }

        /// Run `remove`, check that it fails and changes nothing, and return the reason.
        pub fn refuse(&self, name: &str) -> String {
            let before = self.snapshot();
            let error = self.remove(name).unwrap_err();
            assert!(self.snapshot() == before, "{error}");
            assert!(error.contains("Nothing was removed."), "{error}");
            error
        }

        /// Every path with its contents. Links are not followed.
        pub fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
            let mut seen = BTreeMap::new();
            let mut paths = vec![self.0.clone()];
            while let Some(path) = paths.pop() {
                let kind = path.symlink_metadata().unwrap().file_type();
                let contents = if kind.is_symlink() {
                    format!("link to {}", fs::read_link(&path).unwrap().display()).into()
                } else if kind.is_dir() {
                    paths.extend(path.read_dir().unwrap().map(|e| e.unwrap().path()));
                    "folder".into()
                } else {
                    fs::read(&path).unwrap()
                };
                seen.insert(path, contents);
            }
            seen
        }

        fn manifest(&self) -> PathBuf {
            self.folder("mcp-docs/manifest.toml")
        }

        fn wasm(&self) -> PathBuf {
            let mut files = self.folder("mcp-docs").read_dir().unwrap();
            files
                .find_map(|e| Some(e.unwrap().path()).filter(|p| p.extension().unwrap() == "wasm"))
                .unwrap()
        }

        /// Change the manifest of the server docs by hand.
        fn edit(&self, change: impl FnOnce(&mut Value)) {
            let text = fs::read_to_string(self.manifest()).unwrap();
            let mut manifest = toml::from_str(&text).unwrap();
            change(&mut manifest);
            fs::write(self.manifest(), toml::to_string(&manifest).unwrap()).unwrap();
        }

        fn module(&self, folder: &str, manifest: &str) {
            fs::create_dir_all(self.folder(folder)).unwrap();
            fs::write(self.folder(folder).join("manifest.toml"), manifest).unwrap();
            fs::write(self.folder(folder).join("tool.wasm"), "component").unwrap();
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn tool(name: &str) -> Value {
        json!({"name":name,"description":"List entries.","inputSchema":{"type":"object"}})
    }

    /// A tool with parameters at several levels.
    fn nested(name: &str) -> Value {
        json!({"name":name,"description":"Look up entries.","inputSchema":{"type":"object","required":["operations"],"properties":{
            "limit":{"type":"integer","minimum":1,"default":10},
            "operations":{"type":"array","items":{"type":"object","properties":{
                "key":{"type":"string","enum":["a","b"]},
                "tags":{"anyOf":[{"type":"array","items":{"type":"string"}},{"type":"null"}]}
            }}},
            "options":{"type":"object","properties":{}},
            "repoName":{"anyOf":[{"type":"string"},{"type":"array","items":{"type":"string"}}]}
        }}})
    }

    fn unwrapped(text: &str) -> String {
        text.replace("\n    ", " ")
    }

    fn total(text: &str) -> usize {
        let (_, rest) = text.split_once("All MCP definitions total ").unwrap();
        rest.split_once(" bytes").unwrap().0.parse().unwrap()
    }

    fn assert_narrow(text: &str, except: impl Fn(&str) -> bool) {
        for line in text.lines().filter(|line| !except(line)) {
            let width: usize = line.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
            assert!(width <= 78, "{width}: {line}");
        }
    }

    #[test]
    fn list_names_servers_versions_tools_and_sizes() {
        let home = Home::new();
        home.add("wiki", json!([tool("read")]));
        home.add("docs", json!([tool("lookup"), tool("edit")]));
        let version = env!("CARGO_PKG_VERSION");
        assert_eq!(
            home.list(),
            format!(
                "docs (written by sakana-mcp {version})
  https://example.org/mcp
  mcp__docs__lookup (144 bytes)
  mcp__docs__edit (142 bytes)
wiki (written by sakana-mcp {version})
  https://example.org/mcp
  mcp__wiki__read (142 bytes)

All MCP definitions total 428 bytes and go to the model with every request.
{NOTE}"
            )
        );
    }

    #[test]
    fn missing_and_empty_folders_have_nothing_to_list_or_remove() {
        let home = Home::new();
        let nothing = format!("No MCP tools are installed.\n{NOTE}");
        for folder in ["", "config", "config/wasm_tools"] {
            fs::create_dir_all(home.0.join(folder)).unwrap();
            assert_eq!(home.list(), nothing, "{folder}");
            assert_eq!(
                home.refuse("docs"),
                "docs isn't installed. Nothing was removed. Run sakana-mcp list to see what is installed."
            );
        }
    }

    #[test]
    fn list_and_add_show_the_same_total() {
        let home = Home::new();
        home.add("docs", json!([nested("lookup")]));
        // `add` counts the definitions of a server that Sakana Code can't load.
        fs::remove_file(home.wasm()).unwrap();
        home.module(
            "gateway",
            "[[tools]]\nname = 'mcp__other__a'\n[[tools]]\nname = 'weather'\n[[tools]]\nname = 1\n",
        );
        let shown = home.add("wiki", json!([tool("read")]));
        let text = home.list();
        assert_eq!(total(&text), total(&shown));
        let sizes = text.lines().filter_map(|line| {
            let size = line.strip_prefix("  mcp__")?.split_once(" (")?.1;
            Some(size.strip_suffix(" bytes)")?.parse::<usize>().unwrap())
        });
        assert_eq!(sizes.sum::<usize>(), total(&text), "{text}");
        assert!(text.contains("  mcp__other__a (") && !text.contains("weather"));
    }

    #[test]
    fn recorded_servers_are_listed_as_complete() {
        let home = Home::new();
        let data: BTreeMap<String, Value> =
            serde_json::from_str(include_str!("../../../testdata/definitions.json")).unwrap();
        for (name, tools) in &data {
            home.add(name, tools.clone());
        }
        let text = home.list();
        assert_eq!(text.matches(" (written by sakana-mcp ").count(), 12);
        assert_eq!(text.matches("\n  mcp__").count(), 35);
        assert!(!text.contains("The folder"), "{text}");
        for name in data.keys() {
            home.remove(name).unwrap();
        }
        assert_eq!(home.folder("").read_dir().unwrap().count(), 0);
    }

    #[test]
    fn damaged_servers_are_named_and_removed_only_if_the_writer_is_known() {
        type Damage = fn(&Home);
        let cases: &[(&str, bool, Damage)] = &[
            ("manifest.toml is missing", false, |h| {
                fs::remove_file(h.manifest()).unwrap();
            }),
            ("manifest.toml isn't a file", false, |h| {
                fs::remove_file(h.manifest()).unwrap();
                fs::create_dir(h.manifest()).unwrap();
            }),
            ("manifest.toml is larger than 32 MiB", false, |h| {
                let file = fs::File::options().write(true).open(h.manifest());
                file.unwrap().set_len((32 << 20) + 1).unwrap();
            }),
            ("manifest.toml isn't valid UTF-8", false, |h| {
                let mut bytes = fs::read(h.manifest()).unwrap();
                bytes.extend(b"# \xff\n");
                fs::write(h.manifest(), bytes).unwrap();
            }),
            ("manifest.toml isn't valid TOML", false, |h| {
                let bytes = fs::read(h.manifest()).unwrap();
                fs::write(h.manifest(), &bytes[..bytes.len() - 3]).unwrap();
            }),
            (
                "written_by in manifest.toml is missing or invalid",
                false,
                |h| {
                    fs::write(h.manifest(), "").unwrap();
                },
            ),
            (
                "written_by in manifest.toml is missing or invalid",
                false,
                |h| {
                    h.edit(|m| m["parameters"]["written_by"] = json!(["sakana-mcp"]));
                },
            ),
            (
                "format in manifest.toml is missing or invalid",
                false,
                |h| {
                    h.edit(|m| m["parameters"]["format"] = json!("1"));
                },
            ),
            ("url in manifest.toml is missing or invalid", true, |h| {
                h.edit(|m| m["parameters"]["url"] = json!(5));
            }),
            ("url in manifest.toml is missing or invalid", true, |h| {
                h.edit(|m| m["parameters"]["url"] = json!("https://example.org/ b"));
            }),
            (
                "version in manifest.toml is missing or invalid",
                true,
                |h| {
                    h.edit(|m| m["version"] = json!(1));
                },
            ),
            ("source in manifest.toml is missing or invalid", true, |h| {
                h.edit(|m| m["source"] = json!("../mcp-wiki/manifest.toml"));
            }),
            (
                "the definitions in manifest.toml are incomplete or were changed",
                true,
                |h| {
                    h.edit(|m| m["tools"] = json!("none"));
                },
            ),
            (
                "the definitions in manifest.toml are incomplete or were changed",
                true,
                |h| {
                    h.edit(|m| {
                        m["tools"][0]["parameters"]["properties"]["more"] =
                            json!({"type":"string","description":""})
                    });
                },
            ),
            (".wasm is missing", true, |h| {
                fs::remove_file(h.wasm()).unwrap();
            }),
            (".wasm is incomplete or was changed", true, |h| {
                let bytes = fs::read(h.wasm()).unwrap();
                fs::write(h.wasm(), &bytes[1..]).unwrap();
            }),
        ];
        for (reason, removable, damage) in cases {
            let home = Home::new();
            home.add("docs", json!([nested("lookup")]));
            home.add("wiki", json!([tool("read")]));
            damage(&home);
            let path = home.folder("mcp-docs").display().to_string();
            let text = home.list();
            let sentence = unwrapped(&text);
            let sentence = sentence
                .lines()
                .find(|line| line.starts_with("  The folder is damaged: "));
            assert!(sentence.unwrap().contains(reason), "{reason}\n{text}");
            assert!(text.lines().any(|line| line == path), "{text}");
            assert!(!text.contains("docs (written by"), "{text}");
            // A damaged folder hides no other server.
            assert!(text.contains("  mcp__wiki__read (142 bytes)\n"), "{text}");
            if *removable {
                home.remove("docs").unwrap();
                assert!(!home.folder("mcp-docs").exists());
            } else {
                let error = home.refuse("docs");
                assert!(error.contains(reason) && error.contains(&path), "{error}");
            }
            assert!(home.folder("mcp-wiki").exists());
        }
    }

    #[test]
    fn a_manifest_cut_at_any_byte_is_damaged() {
        let home = Home::new();
        home.add(
            "docs",
            json!([nested("lookup"), nested("edit"), tool("list")]),
        );
        let text = fs::read_to_string(home.manifest()).unwrap();
        let writer = "written_by = \"sakana-mcp\"";
        let known = text.find(writer).unwrap() + writer.len();
        // Only the last line break can go without a loss.
        for end in 0..text.len() - 1 {
            fs::write(home.manifest(), &text[..end]).unwrap();
            let folder = Folder::read(home.folder("mcp-docs"));
            let reason = folder.server.err().unwrap();
            assert!(
                reason.starts_with("The folder is damaged: "),
                "{end}: {reason}"
            );
            if folder.files.is_ok() {
                assert!(end >= known, "{end}");
            }
        }
        fs::write(home.manifest(), &text[..text.len() - 1]).unwrap();
        assert!(Folder::read(home.folder("mcp-docs")).server.is_ok());
    }

    #[test]
    fn new_fields_in_a_manifest_change_nothing() {
        let home = Home::new();
        home.add("docs", json!([tool("lookup")]));
        let before = home.list();
        home.edit(|m| {
            m["new"] = json!({"a":[1,{"b":2}]});
            m["parameters"]["new"] = json!(true);
            // Step 2 replaces the text "current" with a table for some servers.
            m["parameters"]["speaks"] = json!({"older":{"end_session":true}});
            m["parameters"]["tools"]["mcp__docs__lookup"]["new"] = json!("a");
        });
        assert_eq!(home.list(), before);
        home.remove("docs").unwrap();
        assert!(!home.folder("mcp-docs").exists());
    }

    #[test]
    fn folders_from_others_are_named_and_left_unchanged() {
        let plain = "name = '@other/weather'\nversion = '2.0.0'\n[[tools]]\nname = 'weather'\n";
        let later = "version = '9.0.0'\n[parameters]\nformat = 2\nwritten_by = 'sakana-mcp'\n";
        for (folder, manifest, sentence) in [
            ("weather", plain, FOREIGN),
            (".weather", plain, FOREIGN),
            ("mcp-docs", plain, FOREIGN),
            (
                "mcp-docs",
                "name = '@sakana-mcp/docs'\n[parameters]\nformat = 1\nwritten_by = 'other'\n",
                FOREIGN,
            ),
            // sakana-mcp never writes to folders with these names.
            ("broken", "[", FOREIGN),
            ("mcp-Docs", "[", FOREIGN),
            ("mcp-", "", FOREIGN),
            (
                "mcp-docs",
                later,
                "sakana-mcp 9.0.0 wrote this folder in format 2. This version supports only format 1.",
            ),
        ] {
            let home = Home::new();
            home.add("wiki", json!([tool("read")]));
            home.module(folder, manifest);
            let path = home.folder(folder).display().to_string();
            let text = home.list();
            assert!(
                unwrapped(&text).contains(&format!("\n{path}\n  {sentence}\n")),
                "{text}"
            );
            assert!(text.starts_with("wiki (written by"), "{text}");
            assert_narrow(&text, |line| line == path);
            if folder == "mcp-docs" {
                let error = home.refuse("docs");
                assert!(error.contains(sentence) && error.contains(&path), "{error}");
            }
        }
    }

    #[test]
    fn a_renamed_server_is_named_because_sakana_code_still_loads_it() {
        let home = Home::new();
        home.add("docs", json!([tool("lookup")]));
        for name in ["docs.off", ".mcp-docs", "mcp-docs (copy)"] {
            let path = home.folder(name);
            fs::rename(home.folder("mcp-docs"), &path).unwrap();
            let text = home.list();
            assert!(
                text.starts_with(&format!(
                    "{}\n  mcp__docs__lookup (144 bytes)\n  The folder was renamed. ",
                    path.display()
                )),
                "{text}"
            );
            home.refuse("docs");
            fs::rename(path, home.folder("mcp-docs")).unwrap();
        }
    }

    #[test]
    fn unknown_files_are_named_and_never_deleted() {
        for (name, what) in [
            ("notes.txt", "the file \"notes.txt\""),
            (".DS_Store", "the file \".DS_Store\""),
            ("Manifest.toml", "the file \"Manifest.toml\""),
            ("mcp_tool-0123456789AB.wasm", "the file \"mcp_tool-"),
            ("mcp_tool-0123456789a.wasm", "the file \"mcp_tool-"),
            ("a/b", "the folder \"a\""),
            (
                "mcp_tool-0123456789ab.wasm/b",
                "the folder \"mcp_tool-0123456789ab.wasm\"",
            ),
        ] {
            let home = Home::new();
            home.add("docs", json!([tool("lookup")]));
            let path = home.folder("mcp-docs").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "mine").unwrap();
            let sentence = format!("The folder contains {what}");
            let text = home.list();
            // Sakana Code still loads the server.
            assert!(text.starts_with("docs (written by"), "{text}");
            assert!(text.contains("  mcp__docs__lookup (144 bytes)\n"), "{text}");
            assert!(unwrapped(&text).contains(&sentence), "{text}");
            let folder = home.folder("mcp-docs").display().to_string();
            assert!(text.contains(&folder), "{text}");
            let error = home.refuse("docs");
            assert!(
                error.contains(&sentence) && error.contains(&folder),
                "{error}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn list_follows_links_and_remove_never_does() {
        use std::os::unix::fs::symlink;
        for (link, reason) in [
            ("", "it is a symbolic link"),
            ("wasm_tools", "it is a symbolic link"),
            ("sakana-mcp.lock", "it is a symbolic link"),
            (".sakana-mcp", "it is a symbolic link"),
            ("wasm_tools/mcp-docs", "The folder is a symbolic link."),
            (
                "wasm_tools/mcp-docs/manifest.toml",
                "The folder contains the symbolic link \"manifest.toml\"",
            ),
            (
                "wasm_tools/mcp-docs/*.wasm",
                "The folder contains the symbolic link \"mcp_tool-",
            ),
        ] {
            let home = Home::new();
            home.add("docs", json!([tool("lookup")]));
            let path = match link {
                "" => home.root(),
                _ if link.ends_with("*.wasm") => home.wasm(),
                _ => home.root().join(link),
            };
            let target = home.0.join("outside");
            if path.exists() {
                fs::rename(&path, &target).unwrap();
            } else {
                fs::create_dir(&target).unwrap();
            }
            symlink(&target, &path).unwrap();
            let text = home.list();
            assert!(text.starts_with("docs (written by"), "{link}: {text}");
            assert!(text.contains("  mcp__docs__lookup (144 bytes)\n"), "{text}");
            if link.contains("mcp-docs") {
                assert!(unwrapped(&text).contains(reason), "{link}: {text}");
            }
            let error = home.refuse("docs");
            assert!(error.contains(reason), "{link}: {error}");
            let named = if link.contains("mcp-docs") {
                home.folder("mcp-docs")
            } else {
                path
            };
            assert!(error.contains(&named.display().to_string()), "{error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_broken_link_is_named() {
        let home = Home::new();
        fs::create_dir_all(home.folder("")).unwrap();
        std::os::unix::fs::symlink(home.0.join("nowhere"), home.folder("mcp-docs")).unwrap();
        let text = home.list();
        assert!(
            text.contains(&home.folder("mcp-docs").display().to_string())
                && text.contains("  The folder is a symbolic link.\n"),
            "{text}"
        );
        assert!(
            home.refuse("docs")
                .contains("The folder is a symbolic link.")
        );
    }

    #[test]
    fn other_files_in_wasm_tools_are_not_modules() {
        let home = Home::new();
        home.add("docs", json!([tool("lookup")]));
        let before = home.list();
        fs::write(home.folder(".DS_Store"), "").unwrap();
        fs::write(home.folder("mcp-wiki"), "").unwrap();
        assert_eq!(home.list(), before);
        assert!(home.refuse("wiki").contains("It isn't a folder."));
    }

    #[test]
    fn text_from_disk_cannot_imitate_the_output() {
        let hidden = "\u{1b}[31m\u{7}\u{200b}\u{202e}\u{3164}\u{2800}\u{e0061}\u{2028}";
        let home = Home::new();
        home.add("docs", json!([tool("lookup")]));
        home.edit(|m| {
            m["version"] = json!(format!(
                "1{hidden}\nwiki (written by {}",
                "\u{9b5a}".repeat(99)
            ))
        });
        home.module(
            "gateway",
            &format!(
                "[[tools]]\nname = {:?}\n",
                format!("mcp__a\n  mcp__b {}", "x".repeat(200))
            ),
        );
        for name in [format!("a{hidden}b"), "a\nwiki".into(), "x".repeat(200)] {
            home.module(&name, "");
        }
        let text = home.list();
        assert!(text.chars().all(|c| c == '\n' || mcp::visible(c)), "{text}");
        assert!(!text.contains("\nwiki"), "{text}");
        assert!(!text.contains("\n  mcp__b"), "{text}");
        let wasm_tools = home.folder("").display().to_string();
        assert_narrow(&text, |line| line.starts_with(&wasm_tools));
        for name in ["a\\u{1b}[31m\\u{7}\\u{200b}", "a\\u{a}wiki"] {
            assert!(text.contains(&format!("{wasm_tools}{name}")), "{text}");
        }
        assert_eq!(text.matches(FOREIGN).count(), 4, "{text}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn folder_names_need_not_be_utf8() {
        use std::os::unix::ffi::OsStrExt;
        let home = Home::new();
        let name = std::ffi::OsStr::from_bytes(b"mcp-\xff");
        fs::create_dir_all(home.folder("").join(name)).unwrap();
        assert!(home.list().contains("wasm_tools/mcp-\u{fffd}\n"));
    }

    #[test]
    fn names_follow_the_rule_of_add() {
        let home = Home::new();
        home.add("docs", json!([tool("lookup")]));
        for name in [
            "",
            ".",
            "..",
            "/",
            "../docs",
            "docs/",
            "docs/../docs",
            "Docs",
            "do cs",
            "docs\n",
            "do\u{202e}cs",
            "d\u{f6}cs",
            "mcp_docs",
            "*",
            "a-name-with-25-characters",
        ] {
            let rule = Add::new(&home.root(), name, "https://example.org", 30)
                .err()
                .unwrap()
                .to_string();
            assert_eq!(home.refuse(name), format!("{rule} Nothing was removed."));
        }
        for name in ["-", "0", "a-name-with-24-character"] {
            home.add(name, json!([tool("a")]));
            home.remove(name).unwrap();
        }
    }

    #[test]
    fn two_hundred_tools_are_listed_and_removed() {
        let home = Home::new();
        let tools: Vec<_> = (0..200).map(|n| tool(&format!("tool_{n}"))).collect();
        let shown = home.add("docs", Value::Array(tools));
        let text = home.list();
        for n in 0..200 {
            assert!(text.contains(&format!("\n  mcp__docs__tool_{n} (")), "{n}");
        }
        assert_eq!(text.matches("mcp__").count(), 200);
        assert_eq!(total(&text), total(&shown));
        home.remove("docs").unwrap();
        assert!(!home.folder("mcp-docs").exists());
    }

    // A server must not be able to offer definitions that `add` accepts and `remove` refuses.
    #[test]
    fn the_largest_manifest_from_add_is_still_readable() {
        let home = Home::new();
        // TOML repeats the long name in the header of every record below it.
        let fields: serde_json::Map<_, _> = (0..130)
            .map(|n| (format!("{n:x}"), json!({"type":"object","properties":{}})))
            .collect();
        let long = "\u{1f600}".repeat(2300);
        home.add(
            "docs",
            json!([{"name":"a","inputSchema":{"type":"object","properties":{
            (long):{"type":"object","properties":fields}}}}]),
        );
        // Four tools of this size reach the limit of 64 KiB for all definitions.
        let size = fs::metadata(home.manifest()).unwrap().len();
        assert!(size > 3 << 20, "{size}");
        assert!(4 * size < MAX_BYTES, "{size}");
        assert!(home.list().starts_with("docs (written by"));
        home.remove("docs").unwrap();
    }
}
