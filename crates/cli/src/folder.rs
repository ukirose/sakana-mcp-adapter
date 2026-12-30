use crate::{Add, Approved, Result, WASM, fingerprint};
use mcp::Link;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env, fs, io,
    io::Write,
    path::{Path, PathBuf},
};

pub(crate) fn root() -> Result<PathBuf> {
    let home = || {
        env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or("Set HOME to an absolute path.")
    };
    let config = if cfg!(target_os = "macos") {
        home()?.join("Library/Application Support")
    } else if let Some(path) = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        path
    } else {
        home()?.join(".config")
    };
    Ok(config.join("ai.sakana.sakanacode"))
}

pub(crate) fn round_trip(value: &Value) -> std::result::Result<String, String> {
    let text = toml::to_string(value).map_err(|_| "definition cannot be written as TOML")?;
    if toml::from_str::<Value>(&text).as_ref() != Ok(value) {
        return Err("converting the definition to TOML and back changes it".into());
    }
    Ok(text)
}

fn problem<'a>(action: &'a str, path: &'a Path) -> impl FnOnce(io::Error) -> String + 'a {
    move |e| {
        format!(
            "Cannot {action} {}. {e}. Nothing was added.",
            path.display()
        )
    }
}

fn reject_link(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(problem("inspect", path)(e).into()),
        Ok(meta) if meta.is_symlink() => Err(format!(
            "Cannot use {} because it is a symbolic link. Nothing was added.",
            path.display()
        )
        .into()),
        _ => Ok(()),
    }
}

impl Add {
    pub(crate) fn destination(&self) -> PathBuf {
        self.root
            .join("wasm_tools")
            .join(format!("mcp-{}", self.name))
    }

    pub(crate) fn check_destination(&self) -> Result<()> {
        reject_link(&self.root)?;
        reject_link(&self.root.join("wasm_tools"))?;
        let path = self.destination();
        match path.symlink_metadata() {
            Ok(_) => Err(format!(
                "{} already exists. Nothing was added. Choose a different server name.",
                path.display()
            )
            .into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(problem("inspect", &path)(e).into()),
        }
    }

    pub(crate) fn total(&self, picked: &[Approved]) -> Result<usize> {
        self.check_destination()?;
        let mut names = BTreeSet::new();
        let mut bytes = 0;
        for tool in picked {
            if !names.insert(tool.name()) {
                return Err(format!(
                    "Multiple selected tools have the name {}. Select only one of them.",
                    tool.name()
                )
                .into());
            }
            bytes += tool.bytes;
        }
        let module = format!("@sakana-mcp/{}", self.name);
        let folder = self.root.join("wasm_tools");
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => Some(entries),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(problem("list", &folder)(e).into()),
        };
        for entry in entries.into_iter().flatten() {
            // Like Sakana Code, follow links when reading other modules and skip unreadable ones.
            let manifest = entry
                .map_err(problem("list", &folder))?
                .path()
                .join("manifest.toml");
            if !manifest.is_file() {
                continue;
            }
            let Ok(text) = fs::read_to_string(&manifest) else {
                continue;
            };
            let Ok(value) = toml::from_str::<Value>(&text) else {
                continue;
            };
            if value.get("name").and_then(Value::as_str) == Some(&module) {
                return Err(format!(
                    "The manifest at {} already uses this server name. Nothing was added. Choose a different server name.",
                    manifest.display()
                )
                .into());
            }
            let Some(tools) = value.get("tools").and_then(Value::as_array) else {
                continue;
            };
            for tool in tools {
                let Some(name) = tool.get("name").and_then(Value::as_str) else {
                    continue;
                };
                if names.contains(name) {
                    return Err(format!(
                        "The tool {name} is already defined in {}. Nothing was added. Choose a different server name.",
                        manifest.display()
                    )
                    .into());
                }
                if name.starts_with("mcp__") {
                    bytes += tool.to_string().len();
                }
            }
        }
        if bytes > 65536 {
            return Err("The MCP definitions total more than 64 KiB. Select fewer tools.".into());
        }
        Ok(bytes)
    }

    fn manifest(&self, picked: &[Approved], link: Link, source: &str) -> Result<String> {
        let version = env!("CARGO_PKG_VERSION");
        let tools: Vec<_> = picked.iter().map(|t| &t.definition).collect();
        let permissions: std::collections::BTreeMap<_, _> =
            picked.iter().map(|t| (t.name(), &t.permissions)).collect();
        let value = json!({
            "name": format!("@sakana-mcp/{}", self.name),
            "version": version,
            "display_name": format!("{} (MCP)", self.name),
            "description": format!("Tools from the MCP server at {}", self.endpoint),
            "kind": "tool.wasm_module",
            "api_version": "1.0.0",
            "source": source,
            "trust": "sandboxed-runtime",
            "links": {"wasi": true, "wasi_http": true},
            "limits": {"timeout_ms": 330000, "memory_mb": 128, "max_output_bytes": 262144},
            "parameters": {
                "format": 1,
                "written_by": "sakana-mcp",
                "url": self.endpoint.to_string(),
                "speaks": link,
                "timeout_s": self.timeout_s,
                "tools": permissions
            },
            "tools": tools,
        });
        let text = round_trip(&value)?;
        Ok(format!(
            "# Written by sakana-mcp {version}. Do not edit.\n{text}"
        ))
    }

    pub(crate) fn write(&self, picked: &[Approved], link: Link, shown: usize) -> Result<()> {
        let source = format!("mcp_tool-{:012x}.wasm", fingerprint(WASM) & 0xffffffffffff);
        let manifest = self.manifest(picked, link, &source)?;
        self.check_destination()?;
        fs::create_dir_all(&self.root).map_err(problem("create", &self.root))?;
        let lock_path = self.root.join("sakana-mcp.lock");
        reject_link(&lock_path)?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(problem("open", &lock_path))?;
        lock.lock().map_err(problem("lock", &lock_path))?;
        if self.total(picked)? != shown {
            return Err(
                "The total size of the installed MCP definitions has changed. Run add again."
                    .into(),
            );
        }
        let folder = self.root.join("wasm_tools");
        fs::create_dir_all(&folder).map_err(problem("create", &folder))?;
        // Sakana Code scans even hidden directories inside wasm_tools.
        let stage = self.root.join(".sakana-mcp");
        reject_link(&stage)?;
        if let Err(e) = fs::remove_dir_all(&stage)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(problem("clear", &stage)(e).into());
        }
        fs::create_dir(&stage).map_err(problem("create", &stage))?;
        let write = |name: &str, bytes: &[u8]| {
            let path = stage.join(name);
            let mut file = fs::File::create_new(&path).map_err(problem("create", &path))?;
            file.write_all(bytes).map_err(problem("write", &path))?;
            file.sync_all().map_err(problem("sync", &path))
        };
        let result = (|| {
            write(&source, WASM)?;
            write("manifest.toml", manifest.as_bytes())?;
            self.check_destination()?;
            let dest = self.destination();
            fs::rename(&stage, &dest).map_err(problem("move the module to", &dest))?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(stage);
        }
        result
    }
}
