//! `list` prints what is installed. It changes nothing.
use crate::{
    Result,
    ask::wrap,
    server::{Folder, Server, installed},
};
use std::{
    io::{self, Write},
    path::Path,
};

const NOTE: &str = "
If Sakana Code was running during the last change, it may still use the old
tools. Quit all instances, then start it again.
";

pub(crate) fn list(root: &Path, mut out: impl Write) -> Result<()> {
    let mut folders = installed(root)?;
    folders.sort_by_key(|folder| folder.server.is_err());
    let mut text = String::new();
    for folder in &folders {
        describe(&mut text, folder);
    }
    if !folders.is_empty() {
        text.push('\n');
    }
    let total: usize = folders.iter().flat_map(|f| &f.tools).map(|t| t.bytes).sum();
    text.push_str(&match total {
        0 if folders.iter().all(|folder| folder.foreign) => "No MCP tools are installed.\n".into(),
        // `add` never installs a server without tools.
        0 => "No MCP tools were found, but at least one folder can't be read.\n".into(),
        _ => format!("All MCP definitions total {total} bytes.\n"),
    });
    text.push_str(NOTE);
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        // A reader such as `head` can close the output when it has enough.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => Ok(result?),
    }
}

fn describe(out: &mut String, folder: &Folder) {
    let path = escaped(&folder.path);
    let problem = match &folder.server {
        Ok(Server {
            name,
            version,
            endpoint,
            damage,
        }) => {
            let title = format!("{name} (written by sakana-mcp {version})");
            wrap(out, "", &title);
            out.push_str(&format!("  {endpoint}\n"));
            damage.as_ref()
        }
        Err(reason) => {
            out.push_str(&format!("{path}\n"));
            Some(reason)
        }
    };
    for tool in &folder.tools {
        let name = mcp::line(&tool.name);
        wrap(out, "  ", &format!("{name} ({} bytes)", tool.bytes));
    }
    let mut problems: Vec<_> = problem.into_iter().chain(&folder.refusal).collect();
    problems.dedup();
    for problem in &problems {
        wrap(out, "  ", problem);
    }
    if folder.server.is_ok() && !problems.is_empty() {
        out.push_str(&format!("  {path}\n"));
    }
}

/// A path on one line, so that the user can copy it. Invisible characters appear as codes.
fn escaped(path: &Path) -> String {
    let mut text = String::new();
    for c in path.display().to_string().chars() {
        if mcp::visible(c) {
            text.push(c);
        } else {
            text.extend(c.escape_unicode());
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::tests::{Home, tool};
    use std::io;

    struct Failing(io::ErrorKind);
    impl Write for Failing {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(self.0.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn only_a_closed_reader_ends_the_output_without_an_error() {
        let home = Home::new();
        home.add("docs", serde_json::json!([tool("lookup")]));
        list(&home.root(), Failing(io::ErrorKind::BrokenPipe)).unwrap();
        // An incomplete list in a file must not look like success.
        assert!(list(&home.root(), Failing(io::ErrorKind::StorageFull)).is_err());
    }

    #[test]
    fn an_unreadable_folder_is_an_error_and_not_an_empty_list() {
        let home = Home::new();
        std::fs::create_dir(home.root()).unwrap();
        std::fs::write(home.root().join("wasm_tools"), "").unwrap();
        let error = list(&home.root(), io::sink()).unwrap_err().to_string();
        assert!(
            error.starts_with(&format!("Cannot list {}", home.root().display())),
            "{error}"
        );
    }
}
