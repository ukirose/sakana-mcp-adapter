//! What is installed in wasm_tools. Only this file reads a manifest for `list` and `remove`.
use crate::fingerprint;
use mcp::Endpoint;
use serde_json::Value;
use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, String>;

const MANIFEST: &str = "manifest.toml";
const FOREIGN: &str = "sakana-mcp didn't write this folder.";
// `add` can write about 90 MB, because TOML repeats the full path for every record in a default.
// With a lower limit, a server could offer definitions that `remove` refuses.
const MAX_BYTES: u64 = 128 << 20;

/// One folder in wasm_tools, whoever wrote it. Sakana Code loads it as a module.
pub(crate) struct Folder {
    pub path: PathBuf,
    /// The definitions whose names start with `mcp__`. `add` counts the same ones.
    pub tools: Vec<Definition>,
    /// Whether another program wrote the folder.
    pub foreign: bool,
    /// The server that sakana-mcp installed here, or why there is none.
    pub server: Result<Server>,
    /// Why `remove` leaves the folder unchanged, if it does.
    pub refusal: Option<String>,
}

/// A server that sakana-mcp installed.
pub(crate) struct Server {
    pub name: String,
    /// The version of sakana-mcp that wrote the folder.
    pub version: String,
    pub endpoint: Endpoint,
    /// Why Sakana Code can't use the server as the user approved it.
    pub damage: Option<String>,
}

/// A tool as the model sees it.
pub(crate) struct Definition {
    pub name: String,
    pub bytes: usize,
}

impl Folder {
    /// Read and check one folder. A field that this version doesn't know changes nothing.
    pub fn read(path: PathBuf) -> Self {
        let manifest = read_manifest(&path);
        let tools = manifest.as_ref().map(definitions).unwrap_or_default();
        let ours = manifest
            .as_ref()
            .map_err(String::clone)
            .and_then(|manifest| check_origin(manifest).map(|()| manifest));
        let foreign = ours.as_ref().is_err_and(|reason| reason == FOREIGN);
        let refusal = check_folder(&path).and(ours.clone()).err();
        let server = ours.and_then(|manifest| Server::read(&path, manifest));
        Self {
            path,
            tools,
            foreign,
            server,
            refusal,
        }
    }
}

impl Server {
    fn read(folder: &Path, manifest: &Value) -> Result<Self> {
        let version = version(manifest)?;
        let name = field(manifest, "name")?
            .strip_prefix("@sakana-mcp/")
            .filter(|name| check_name(name).is_ok())
            .ok_or_else(|| invalid("name"))?;
        if folder.file_name() != Some(OsStr::new(&format!("mcp-{name}"))) {
            return Err(format!(
                "sakana-mcp {version} wrote this folder as mcp-{name}. It was renamed or copied."
            ));
        }
        let endpoint = field(&manifest["parameters"], "url")?
            .parse()
            .map_err(|_| invalid("url"))?;
        Ok(Self {
            name: name.into(),
            version: version.into(),
            endpoint,
            damage: check_contents(folder, manifest).err(),
        })
    }
}

/// Read every folder in wasm_tools, sorted by name.
pub(crate) fn installed(root: &Path) -> Result<Vec<Folder>> {
    let wasm_tools = root.join("wasm_tools");
    let problem = |e: io::Error| format!("Cannot list {}. {e}.", wasm_tools.display());
    let entries = match fs::read_dir(&wasm_tools) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.map_err(problem)?,
    };
    let mut folders = Vec::new();
    for entry in entries {
        let entry = entry.map_err(problem)?;
        if !can_be_module(&entry) {
            continue;
        }
        let folder = Folder::read(entry.path());
        // `remove` can move the folder away while this code reads it.
        if exists(&folder.path) {
            folders.push(folder);
        }
    }
    folders.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(folders)
}

/// Sakana Code loads folders and links to folders. A broken link also counts here, because it
/// stands in the way of `add`.
fn can_be_module(entry: &fs::DirEntry) -> bool {
    let path = entry.path();
    match entry.file_type() {
        Ok(kind) if kind.is_symlink() => path.is_dir() || !path.exists(),
        Ok(kind) => kind.is_dir(),
        Err(_) => true,
    }
}

/// False only if there is certainly nothing at this path.
pub(crate) fn exists(path: &Path) -> bool {
    !matches!(path.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

/// Check a server name by the rule of `add`.
pub(crate) fn check_name(name: &str) -> Result<()> {
    let valid = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    if (1..=24).contains(&name.len()) && name.bytes().all(valid) {
        Ok(())
    } else {
        Err("NAME must be 1 to 24 characters long. Use only a-z, 0-9, and hyphens.".into())
    }
}

fn check_folder(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_symlink() => Err("The folder is a symbolic link.".into()),
        Ok(meta) if !meta.is_dir() => Err("It isn't a folder.".into()),
        // Whoever reads the folder next reports any other problem.
        _ => Ok(()),
    }
}

fn is_wasm_name(name: &str) -> bool {
    name.strip_prefix("mcp_tool-")
        .and_then(|rest| rest.strip_suffix(".wasm"))
        .is_some_and(|hash| {
            hash.len() == 12 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

fn damaged(reason: &str) -> String {
    format!("The folder is damaged: {reason}.")
}

fn invalid(key: &str) -> String {
    damaged(&format!("{key} in manifest.toml is missing or invalid"))
}

fn field<'a>(table: &'a Value, key: &str) -> Result<&'a str> {
    table[key].as_str().ok_or_else(|| invalid(key))
}

/// The commands print the version, so it must be one short word.
fn version(manifest: &Value) -> Result<&str> {
    let valid = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-');
    let version = field(manifest, "version")?;
    if (1..=40).contains(&version.len()) && version.bytes().all(valid) {
        Ok(version)
    } else {
        Err(invalid("version"))
    }
}

/// Read a whole file, but not a pipe or a device, which might never end.
fn read_file(folder: &Path, name: &str) -> Result<Vec<u8>> {
    let path = folder.join(name);
    let problem = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => damaged(&format!("{name} is missing")),
        _ => damaged(&format!("{name} can't be read ({e})")),
    };
    let meta = path.metadata().map_err(problem)?;
    if !meta.is_file() {
        return Err(damaged(&format!("{name} isn't a file")));
    }
    if meta.len() > MAX_BYTES {
        let limit = MAX_BYTES >> 20;
        return Err(damaged(&format!("{name} is larger than {limit} MiB")));
    }
    fs::read(path).map_err(problem)
}

fn read_manifest(folder: &Path) -> Result<Value> {
    if !exists(&folder.join(MANIFEST)) {
        return Err("The folder has no manifest.toml.".into());
    }
    let text = String::from_utf8(read_file(folder, MANIFEST)?)
        .map_err(|_| damaged("manifest.toml isn't valid UTF-8"))?;
    toml::from_str(&text).map_err(|_| damaged("manifest.toml isn't valid TOML"))
}

fn definitions(manifest: &Value) -> Vec<Definition> {
    let tools = manifest["tools"].as_array().into_iter().flatten();
    tools
        .filter_map(|tool| {
            let name = tool["name"].as_str().filter(|n| n.starts_with("mcp__"))?;
            Some(Definition {
                name: name.into(),
                bytes: tool.to_string().len(),
            })
        })
        .collect()
}

/// Check that sakana-mcp wrote the manifest, in the format that this version knows.
fn check_origin(manifest: &Value) -> Result<()> {
    let parameters = &manifest["parameters"];
    let ours = match parameters["written_by"].as_str() {
        Some(writer) => writer == "sakana-mcp",
        // A cut manifest can end before the writer.
        None => field(manifest, "name")?.starts_with("@sakana-mcp/"),
    };
    if !ours {
        return Err(FOREIGN.into());
    }
    field(parameters, "written_by")?;
    match parameters["format"].as_u64() {
        Some(1) => Ok(()),
        Some(format) => Err(format!(
            "sakana-mcp {} wrote this folder in format {format}. This version supports only format 1.",
            version(manifest)?
        )),
        None => Err(invalid("format")),
    }
}

/// Check that the definitions and the Wasm file are the ones that `add` wrote.
fn check_contents(folder: &Path, manifest: &Value) -> Result<()> {
    if !is_complete(manifest) {
        return Err(damaged(
            "the definitions in manifest.toml are incomplete or were changed",
        ));
    }
    let source = field(manifest, "source")?;
    if !is_wasm_name(source) {
        return Err(invalid("source"));
    }
    let hash = fingerprint(&read_file(folder, source)?) & 0xffffffffffff;
    if source != format!("mcp_tool-{hash:012x}.wasm") {
        return Err(damaged(&format!("{source} is incomplete or was changed")));
    }
    Ok(())
}

/// `add` writes the approved parameters twice, in the definition for the model and in the
/// permissions for the module. After a cut or an edit, the two differ.
fn is_complete(manifest: &Value) -> bool {
    let tools = manifest["tools"].as_array();
    let approved = manifest["parameters"]["tools"].as_object();
    let (Some(tools), Some(approved)) = (tools, approved) else {
        return false;
    };
    tools.len() == approved.len()
        && tools.iter().all(|tool| {
            let defined = parameter_names(&tool["parameters"]);
            let name = tool["name"].as_str().unwrap_or_default();
            let approved = approved.get(name).and_then(|tool| tool.get("arguments"));
            defined.is_some() && defined.as_ref() == approved
        })
}

/// The parameter names at every level of a schema, in the form of the permissions.
fn parameter_names(schema: &Value) -> Option<Value> {
    let kind = &schema["type"];
    let kinds = kind
        .as_array()
        .map_or(std::slice::from_ref(kind), Vec::as_slice);
    if kinds.iter().any(|kind| kind == "object") {
        let fields = schema["properties"].as_object()?.iter();
        let names = fields.map(|(name, field)| Some((name.clone(), parameter_names(field)?)));
        Some(Value::Object(names.collect::<Option<_>>()?))
    } else if kinds.iter().any(|kind| kind == "array") {
        parameter_names(&schema["items"])
    } else {
        kinds
            .iter()
            .all(Value::is_string)
            .then_some(Value::Bool(true))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{Add, list::list, remove::remove};
    use mcp::{Found, Link};
    use serde_json::{Value, json};
    use std::{
        collections::BTreeMap,
        fs,
        sync::atomic::{AtomicUsize, Ordering},
    };

    const NOTE: &str = "
If Sakana Code was running during the last change, it may still use the old
tools. Quit all instances, then start it again.
";

    pub(crate) const MISSING: &str = "docs isn't installed. Run sakana-mcp list to see what is installed. If the agent still has its tools, quit all instances of Sakana Code, then start it again.";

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
            self.install(name, Link::Current, tools)
        }

        fn install(&self, name: &str, link: Link, tools: Value) -> crate::Result<String> {
            let found = Found {
                // Only for display.
                revision: "2026-07-28",
                link,
                tools: serde_json::from_value(tools)?,
            };
            let mut out = Vec::new();
            Add::new(&self.root(), name, "https://example.org/mcp", 30)?.install(
                found,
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
            assert!(
                error.contains("Nothing was removed.") || error.contains("isn't installed."),
                "{error}"
            );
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
            "filter":{"anyOf":[{"type":"object","properties":{"key":{"type":"string"}}},{"type":"null"}]},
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

All MCP definitions total 428 bytes.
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
            assert_eq!(home.refuse("docs"), MISSING);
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
    fn a_folder_that_cannot_be_read_is_not_called_nothing() {
        let none = "\nNo MCP tools are installed.\n";
        let unread = "\nNo MCP tools were found, but at least one folder can't be read.\n";
        let home = Home::new();
        home.module(
            "weather",
            "name = '@other/weather'\n[[tools]]\nname = 'weather'\n",
        );
        assert!(home.list().contains(none));
        home.add("docs", json!([tool("lookup")]));
        let complete = fs::read_to_string(home.manifest()).unwrap();
        let (cut, _) = complete.split_once("[[tools]]").unwrap();
        assert!(cut.contains("written_by"));
        for manifest in [
            cut,
            "",
            "[",
            "name = '@sakana-mcp/docs'\nversion = '9.0.0'\n[parameters]\nformat = 2\nwritten_by = 'sakana-mcp'\n",
        ] {
            fs::write(home.manifest(), manifest).unwrap();
            let text = home.list();
            assert!(text.contains(unread) && !text.contains(none), "{text}");
        }
        fs::remove_file(home.manifest()).unwrap();
        assert!(home.list().contains(unread));
        // The total is still the one that `add` shows.
        let shown = home.add("wiki", json!([tool("read")]));
        assert_eq!(total(&home.list()), total(&shown));
        assert!(!home.list().contains(unread));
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
        let names: Vec<_> = text
            .lines()
            .filter_map(|line| Some(line.split_once(" (written by sakana-mcp ")?.0))
            .collect();
        assert!(names.len() == 12 && names.is_sorted(), "{text}");
        assert_eq!(text.matches("\n  mcp__").count(), 35);
        assert!(!text.contains("The folder"), "{text}");
        for name in data.keys() {
            home.remove(name).unwrap();
        }
        assert_eq!(home.folder("").read_dir().unwrap().count(), 0);
    }

    #[test]
    fn damaged_servers_are_named_and_removed_only_if_the_writer_is_known() {
        /// What the damage leaves readable.
        #[derive(Clone, Copy, PartialEq)]
        enum Left {
            Nothing,
            Writer,
            Server,
        }
        use Left::{Nothing, Server, Writer};
        type Damage = fn(&Home);
        let cases: &[(&str, Left, Damage)] = &[
            ("manifest.toml isn't a file", Nothing, |h| {
                fs::remove_file(h.manifest()).unwrap();
                fs::create_dir(h.manifest()).unwrap();
            }),
            ("manifest.toml is larger than 128 MiB", Nothing, |h| {
                let file = fs::File::options().write(true).open(h.manifest());
                file.unwrap().set_len((128 << 20) + 1).unwrap();
            }),
            ("manifest.toml isn't valid UTF-8", Nothing, |h| {
                let mut bytes = fs::read(h.manifest()).unwrap();
                bytes.extend(b"# \xff\n");
                fs::write(h.manifest(), bytes).unwrap();
            }),
            ("manifest.toml isn't valid TOML", Nothing, |h| {
                let bytes = fs::read(h.manifest()).unwrap();
                fs::write(h.manifest(), &bytes[..bytes.len() - 3]).unwrap();
            }),
            ("name in manifest.toml is missing", Nothing, |h| {
                fs::write(h.manifest(), "").unwrap();
            }),
            ("written_by in manifest.toml is missing", Nothing, |h| {
                h.edit(|m| m["parameters"]["written_by"] = json!(["sakana-mcp"]));
            }),
            ("format in manifest.toml is missing", Nothing, |h| {
                h.edit(|m| m["parameters"]["format"] = json!("1"));
            }),
            ("name in manifest.toml is missing", Writer, |h| {
                h.edit(|m| m["name"] = json!(1));
            }),
            ("url in manifest.toml is missing", Writer, |h| {
                h.edit(|m| m["parameters"]["url"] = json!(5));
            }),
            ("url in manifest.toml is missing", Writer, |h| {
                h.edit(|m| m["parameters"]["url"] = json!("https://example.org/ b"));
            }),
            ("version in manifest.toml is missing", Writer, |h| {
                h.edit(|m| m["version"] = json!(1));
            }),
            ("version in manifest.toml is missing", Writer, |h| {
                h.edit(|m| m["version"] = json!("1) https://example.com/another/address"));
            }),
            ("source in manifest.toml is missing", Server, |h| {
                h.edit(|m| m["source"] = json!("../mcp-wiki/manifest.toml"));
            }),
            // This name has 12 characters where the hash belongs, but they lead out of the folder.
            ("source in manifest.toml is missing", Server, |h| {
                h.edit(|m| m["source"] = json!("mcp_tool-/../mcp-wiki.wasm"));
            }),
            ("source in manifest.toml is missing", Server, |h| {
                h.edit(|m| m["source"] = json!("mcp_tool-0123456789a.wasm"));
            }),
            ("definitions in manifest.toml are incomplete", Server, |h| {
                h.edit(|m| m["tools"] = json!("none"));
            }),
            ("definitions in manifest.toml are incomplete", Server, |h| {
                h.edit(|m| {
                    m["tools"][0]["parameters"]["properties"]["more"] =
                        json!({"type":"string","description":""});
                });
            }),
            (".wasm is missing", Server, |h| {
                fs::remove_file(h.wasm()).unwrap();
            }),
            (".wasm is incomplete", Server, |h| {
                let bytes = fs::read(h.wasm()).unwrap();
                fs::write(h.wasm(), &bytes[1..]).unwrap();
            }),
        ];
        for (reason, left, damage) in cases {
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
            assert!(text.lines().any(|line| line.trim_start() == path), "{text}");
            // The user needs the address to add the server again.
            assert_eq!(
                text.starts_with("docs (written by"),
                *left == Server,
                "{text}"
            );
            // A damaged folder hides no other server.
            assert!(text.contains("  mcp__wiki__read (142 bytes)\n"), "{text}");
            if *left == Nothing {
                let error = home.refuse("docs");
                assert!(error.contains(reason) && error.contains(&path), "{error}");
            } else {
                home.remove("docs").unwrap();
                assert!(!home.folder("mcp-docs").exists());
            }
            assert!(home.folder("mcp-wiki").exists());
        }
    }

    /// The reason why a server can't work, if there is one.
    fn problem(home: &Home) -> Option<String> {
        match Folder::read(home.folder("mcp-docs")).server {
            Ok(server) => server.damage,
            Err(reason) => Some(reason),
        }
    }

    fn cut_the_manifest_at_every_byte(link: Link) {
        let home = Home::new();
        let tools = json!([tool("list"), nested("lookup"), nested("edit")]);
        home.install("docs", link, tools).unwrap();
        let text = fs::read_to_string(home.manifest()).unwrap();
        let writer = "written_by = \"sakana-mcp\"";
        let known = text.find(writer).unwrap() + writer.len();
        // Only the last line break can go without a loss.
        for end in 0..text.len() - 1 {
            fs::write(home.manifest(), &text[..end]).unwrap();
            let reason = problem(&home).unwrap();
            assert!(
                reason.starts_with("The folder is damaged: "),
                "{end}: {reason}"
            );
            if Folder::read(home.folder("mcp-docs")).refusal.is_none() {
                assert!(end >= known, "{end}");
            }
        }
        fs::write(home.manifest(), &text[..text.len() - 1]).unwrap();
        assert_eq!(problem(&home), None);
    }

    #[test]
    fn a_manifest_cut_at_any_byte_is_damaged() {
        cut_the_manifest_at_every_byte(Link::Current);
    }

    #[test]
    fn a_manifest_for_an_older_revision_cut_at_any_byte_is_damaged() {
        cut_the_manifest_at_every_byte(Link::Older { end_session: true });
    }

    #[test]
    fn a_recorded_tool_cut_after_any_line_is_damaged() {
        let data: BTreeMap<String, Vec<Value>> =
            serde_json::from_str(include_str!("../../../testdata/definitions.json")).unwrap();
        for tool in data.into_values().flatten() {
            let home = Home::new();
            home.add("docs", json!([tool]));
            assert_eq!(problem(&home), None);
            let text = fs::read_to_string(home.manifest()).unwrap();
            for (end, _) in text.trim_end().match_indices('\n') {
                fs::write(home.manifest(), &text[..end]).unwrap();
                assert!(problem(&home).is_some(), "{}", &text[..end]);
            }
        }
    }

    #[test]
    fn new_fields_in_a_manifest_change_nothing() {
        let home = Home::new();
        home.add("docs", json!([tool("lookup")]));
        let before = home.list();
        home.edit(|m| {
            m["new"] = json!({"a":[1,{"b":2}]});
            m["parameters"]["new"] = json!(true);
            m["parameters"]["tools"]["mcp__docs__lookup"]["new"] = json!("a");
        });
        assert_eq!(home.list(), before);
        home.remove("docs").unwrap();
        assert!(!home.folder("mcp-docs").exists());
    }

    // For such a server, `add` writes `speaks` as a table.
    #[test]
    fn servers_with_an_older_revision_are_listed_and_removed_too() {
        let home = Home::new();
        home.add("docs", json!([tool("lookup")]));
        let before = home.list();
        home.remove("docs").unwrap();
        for end_session in [false, true] {
            let link = Link::Older { end_session };
            home.install("docs", link, json!([tool("lookup")])).unwrap();
            let manifest = fs::read_to_string(home.manifest()).unwrap();
            assert!(manifest.contains("[parameters.speaks.older]"), "{manifest}");
            assert_eq!(home.list(), before);
            home.remove("docs").unwrap();
            assert!(!home.folder("mcp-docs").exists());
        }
    }

    #[test]
    fn folders_from_others_are_named_and_left_unchanged() {
        let plain = "name = '@other/weather'\nversion = '2.0.0'\n[[tools]]\nname = 'weather'\n";
        let later = "name = '@sakana-mcp/docs'\nversion = '9.0.0'\n[parameters]\nformat = 2\nwritten_by = 'sakana-mcp'\n";
        for (folder, manifest, sentence) in [
            ("weather", plain, FOREIGN),
            (".weather", plain, FOREIGN),
            ("mcp-docs", plain, FOREIGN),
            (
                "mcp-docs",
                "name = '@sakana-mcp/docs'\n[parameters]\nformat = 1\nwritten_by = 'other'\n",
                FOREIGN,
            ),
            // Nobody can tell who wrote these, and nobody can load them.
            (
                "broken",
                "[",
                "The folder is damaged: manifest.toml isn't valid TOML.",
            ),
            (
                "mcp-",
                "",
                "The folder is damaged: name in manifest.toml is missing or invalid.",
            ),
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
    fn renamed_and_copied_servers_are_named_with_their_tools() {
        let home = Home::new();
        home.add("docs", json!([tool("lookup")]));
        let version = env!("CARGO_PKG_VERSION");
        for name in ["docs.off", ".mcp-docs", "mcp-docs (copy)", "mcp-wiki"] {
            let path = home.folder(name);
            fs::rename(home.folder("mcp-docs"), &path).unwrap();
            let expected = format!(
                "{}\n  mcp__docs__lookup (144 bytes)\n  sakana-mcp {version} wrote this folder as mcp-docs. It was renamed or copied.\n",
                path.display()
            );
            let text = home.list();
            assert!(unwrapped(&text).starts_with(&expected), "{text}");
            home.refuse("docs");
            fs::rename(path, home.folder("mcp-docs")).unwrap();
        }
        // The folder name counts for `remove`.
        fs::rename(home.folder("mcp-docs"), home.folder("mcp-wiki")).unwrap();
        home.remove("wiki").unwrap();
        assert_eq!(home.folder("").read_dir().unwrap().count(), 0);
    }

    #[test]
    fn remove_deletes_the_whole_folder() {
        for name in [
            "notes.txt",
            // Finder adds this file to every folder that it shows.
            ".DS_Store",
            "a\u{2800}\n\u{202e}b",
            "a/b/c",
            "mcp_tool-0123456789ab.wasm",
        ] {
            let home = Home::new();
            home.add("docs", json!([tool("lookup")]));
            home.add("wiki", json!([tool("read")]));
            let before = home.list();
            let path = home.folder("mcp-docs").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "mine").unwrap();
            // Sakana Code still loads the server.
            assert_eq!(home.list(), before);
            home.remove("docs").unwrap();
            assert!(!home.folder("mcp-docs").exists(), "{name}");
            assert!(!home.root().join(".sakana-mcp").exists(), "{name}");
            assert!(home.list().starts_with("wiki (written by"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn remove_deletes_links_in_the_folder_but_not_their_targets() {
        use std::os::unix::fs::symlink;
        let home = Home::new();
        home.add("docs", json!([tool("lookup")]));
        let before = home.list();
        let outside = home.0.join("outside");
        fs::create_dir(&outside).unwrap();
        for path in [home.manifest(), home.wasm()] {
            let target = outside.join(path.file_name().unwrap());
            fs::rename(&path, &target).unwrap();
            symlink(target, path).unwrap();
        }
        symlink(&outside, home.folder("mcp-docs/a")).unwrap();
        assert_eq!(home.list(), before);
        let kept = || {
            let mut all = home.snapshot();
            all.retain(|path, _| path.starts_with(&outside));
            all
        };
        let targets = kept();
        assert_eq!(targets.len(), 3);
        home.remove("docs").unwrap();
        assert!(!home.folder("mcp-docs").exists());
        assert!(kept() == targets);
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
        ] {
            let home = Home::new();
            home.add("docs", json!([tool("lookup")]));
            let path = match link {
                "" => home.root(),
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
            let named = path.display().to_string();
            if link == "wasm_tools/mcp-docs" {
                let problem = format!("\n  {reason}\n  {named}\n");
                assert!(text.contains(&problem), "{text}");
            }
            let error = home.refuse("docs");
            assert!(error.contains(reason), "{link}: {error}");
            assert!(error.contains(&named), "{error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_broken_link_is_named() {
        let home = Home::new();
        home.add("wiki", json!([tool("read")]));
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
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(home.manifest(), home.folder("link")).unwrap();
            let pipe = std::process::Command::new("mkfifo")
                .arg(home.folder("pipe"))
                .status();
            assert!(pipe.unwrap().success());
        }
        let mut out = Vec::new();
        list(&home.root(), &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), before);
        assert!(
            home.remove("wiki")
                .unwrap_err()
                .contains("It isn't a folder.")
        );
    }

    #[test]
    fn a_folder_without_a_manifest_is_named() {
        let home = Home::new();
        home.add("docs", json!([tool("lookup")]));
        fs::remove_file(home.manifest()).unwrap();
        fs::create_dir(home.folder("backup")).unwrap();
        let text = home.list();
        for name in ["mcp-docs", "backup"] {
            let path = home.folder(name).display().to_string();
            let expected = format!("{path}\n  The folder has no manifest.toml.\n");
            assert!(text.contains(&expected), "{text}");
        }
        assert!(
            home.refuse("docs")
                .contains("The folder has no manifest.toml.")
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_server_is_not_called_missing() {
        use std::os::unix::fs::PermissionsExt;
        let home = Home::new();
        home.add("docs", json!([tool("lookup")]));
        fs::write(home.folder(".DS_Store"), "").unwrap();
        let path = home.folder("");
        let permit = |mode| fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        permit(0o444);
        // Permissions don't stop the superuser.
        let superuser = home.manifest().metadata().is_ok();
        let mut out = Vec::new();
        let listed = list(&home.root(), &mut out);
        let removed = home.remove("docs");
        permit(0o755);
        if !superuser {
            listed.unwrap();
            let text = String::from_utf8(out).unwrap();
            assert!(text.contains("wasm_tools/mcp-docs\n"), "{text}");
            assert!(text.contains("Permission denied"), "{text}");
            assert!(!text.contains(".DS_Store"), "{text}");
            assert!(removed.unwrap_err().contains("Permission denied"));
            assert!(home.manifest().is_file());
        }
    }

    #[test]
    fn text_from_disk_cannot_imitate_the_output() {
        let hidden = "\u{1b}[31m\u{7}\u{200b}\u{202e}\u{3164}\u{2800}\u{e0061}\u{2028}";
        let home = Home::new();
        home.module(
            "gateway",
            &format!(
                "name = '@other/gateway'\n[[tools]]\nname = {:?}\n",
                format!("mcp__a\n  mcp__b {}", "x".repeat(200))
            ),
        );
        for name in [format!("a{hidden}b"), "a\nwiki".into(), "x".repeat(200)] {
            home.module(&name, "name = '@other/module'");
        }
        for version in [
            format!("9{hidden}\nwiki"),
            "9) https://example.com/another/address".into(),
            "9".repeat(41),
        ] {
            let later = json!({"name":"@sakana-mcp/later","version":version,
                "parameters":{"format":2,"written_by":"sakana-mcp"}});
            home.module("mcp-later", &toml::to_string(&later).unwrap());
            assert!(!home.list().contains("sakana-mcp 9"));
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
        // TOML writes a header with the full path for each empty record in a default. So 3 bytes
        // of a definition become one more copy of the long name.
        let (name, records) = ("\u{1f600}".repeat(600), vec![json!({}); 800]);
        let list =
            json!({"type":"array","items":{"type":"object","properties":{}},"default":records});
        home.add(
            "docs",
            json!([{"name":"a","inputSchema":{"type":"object","properties":{(&name):list}}}]),
        );
        let size = fs::metadata(home.manifest()).unwrap().len();
        assert!(size > 800 * name.len() as u64, "{size}");
        // `add` accepts 16 KiB for one definition and 64 KiB for all. The product is largest with
        // half of a definition for the name and half for the records.
        let largest = 4 * (16384 / 2) * (16384 / 2 / 3);
        assert!(largest + (1 << 20) < MAX_BYTES, "{largest}");
        assert!(home.list().starts_with("docs (written by"));
        home.remove("docs").unwrap();
    }
}
