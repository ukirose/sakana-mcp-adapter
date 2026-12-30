//! `remove` takes a server out of wasm_tools with one rename, then deletes its files.
use crate::Result;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// One change on disk. A test can stop after any of them.
enum Step {
    Move(PathBuf, PathBuf),
    Delete(PathBuf),
    DeleteFolder(PathBuf),
}

impl Step {
    fn run(&self) -> std::result::Result<(), String> {
        Err("not implemented".into())
    }
}

/// The changes that delete a folder with these files.
fn deletion(_folder: &Path, _files: &[String]) -> Vec<Step> {
    Vec::new()
}

/// Take the lock, check the server's folder, and return the changes that remove it.
fn prepare(_root: &Path, _name: &str) -> std::result::Result<(fs::File, Vec<Step>), String> {
    Err("not implemented".into())
}

/// Make the changes. The first one takes the server away from Sakana Code.
fn finish(_steps: &[Step], _out: impl Write) -> Result<()> {
    Err("not implemented".into())
}

pub(crate) fn remove(root: &Path, name: &str, out: impl Write) -> Result<()> {
    let (_lock, steps) = prepare(root, name)?;
    finish(&steps, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        WASM,
        list::list,
        server::{
            owned_files,
            tests::{Home, tool},
        },
    };
    use serde_json::{Value, json};
    use std::{io, sync::Barrier, thread, time::Duration};

    fn two_servers() -> Home {
        let home = Home::new();
        home.add("docs", json!([tool("lookup")]));
        home.add("wiki", json!([tool("read")]));
        home
    }

    fn stage(home: &Home) -> PathBuf {
        home.root().join(".sakana-mcp")
    }

    fn run(steps: &[Step]) {
        for step in steps {
            step.run().unwrap();
        }
    }

    #[test]
    fn remove_deletes_one_server_and_asks_for_a_restart() {
        let home = two_servers();
        assert_eq!(
            home.remove("docs").unwrap(),
            "Removed. Quit all instances of Sakana Code, then start it again.
Starting a new chat isn't enough.
Until you restart, the agent may still use the removed tools.
"
        );
        assert!(!home.folder("mcp-docs").exists());
        assert!(!stage(&home).exists());
        assert!(home.list().starts_with("wiki (written by"));
        assert_eq!(
            home.refuse("docs"),
            "docs isn't installed. Nothing was removed. Run sakana-mcp list to see what is installed."
        );
    }

    // A killed process stops between two changes, and the system releases its lock.
    #[test]
    fn an_interruption_at_any_point_leaves_the_whole_server_or_none() {
        let next: [fn(&Home); 3] = [
            |home| {
                let _ = home.remove("docs");
                assert!(!home.folder("mcp-docs").exists());
            },
            |home| {
                home.remove("wiki").unwrap();
            },
            |home| {
                home.add("new", json!([tool("a")]));
            },
        ];
        for next in next {
            for stop in 0..=4 {
                let home = two_servers();
                let before = home.list();
                let (lock, steps) = prepare(&home.root(), "docs").unwrap();
                assert_eq!(steps.len(), 4);
                run(&steps[..stop]);
                drop(lock);

                let text = home.list();
                if stop == 0 {
                    assert_eq!(text, before);
                } else {
                    assert!(text.starts_with("wiki (written by"), "{stop}: {text}");
                    assert!(!text.contains("docs") && !text.contains("The folder"));
                }

                // Any next command deletes what is left.
                next(&home);
                assert!(!stage(&home).exists(), "{stop}");
                assert!(!home.list().contains("The folder"), "{stop}");
            }
        }
    }

    /// Sakana Code 0.2.1 reads all manifests first and all components after that.
    /// It skips a module without a component and starts normally.
    struct Start(Vec<(PathBuf, Value)>);

    impl Start {
        fn read_manifests(home: &Home) -> Self {
            let folders = home.folder("").read_dir().unwrap();
            Self(
                folders
                    .map(|entry| entry.unwrap().path())
                    .filter(|folder| folder.join("manifest.toml").is_file())
                    .map(|folder| {
                        let text = fs::read_to_string(folder.join("manifest.toml")).unwrap();
                        (folder, toml::from_str(&text).unwrap())
                    })
                    .collect(),
            )
        }

        fn read_components(&self) -> Vec<&str> {
            let mut loaded = Vec::new();
            for (folder, manifest) in &self.0 {
                match fs::read(folder.join(manifest["source"].as_str().unwrap())) {
                    Ok(bytes) => {
                        assert!(bytes == WASM);
                        loaded.push(manifest["name"].as_str().unwrap());
                    }
                    Err(e) => assert_eq!(e.kind(), io::ErrorKind::NotFound),
                }
            }
            loaded.sort_unstable();
            loaded
        }
    }

    #[test]
    fn a_process_that_starts_during_a_removal_loads_the_whole_server_or_none() {
        for manifests in 0..=4 {
            for components in manifests..=4 {
                let home = two_servers();
                let (_lock, steps) = prepare(&home.root(), "docs").unwrap();
                run(&steps[..manifests]);
                let process = Start::read_manifests(&home);
                run(&steps[manifests..components]);
                let loaded = process.read_components();
                if components == 0 {
                    assert_eq!(loaded, ["@sakana-mcp/docs", "@sakana-mcp/wiki"]);
                } else {
                    assert_eq!(loaded, ["@sakana-mcp/wiki"]);
                }
                // Only a change between the two reads can hide a component.
                if manifests == components {
                    assert_eq!(process.0.len(), loaded.len());
                }
            }
        }
    }

    #[test]
    fn leftovers_of_an_interrupted_add_are_deleted_after_any_interruption() {
        for stop in 0..=3 {
            let home = two_servers();
            let stage = stage(&home);
            fs::create_dir(&stage).unwrap();
            fs::write(stage.join("mcp_tool-0123456789ab.wasm"), &WASM[..9]).unwrap();
            fs::write(stage.join("manifest.toml"), "part").unwrap();
            let steps = deletion(&stage, &owned_files(&stage).unwrap());
            assert_eq!(steps.len(), 3);
            run(&steps[..stop]);
            home.remove("docs").unwrap();
            assert!(!stage.exists());
            assert!(home.list().starts_with("wiki (written by"));
        }
    }

    #[test]
    fn an_unknown_file_in_the_staging_folder_is_kept() {
        let home = two_servers();
        fs::create_dir(stage(&home)).unwrap();
        fs::write(stage(&home).join("manifest.toml"), "part").unwrap();
        fs::write(stage(&home).join("notes.txt"), "mine").unwrap();
        let error = home.refuse("docs");
        assert!(
            error.contains(&stage(&home).display().to_string()) && error.contains("notes.txt"),
            "{error}"
        );
    }

    #[test]
    fn wasm_files_of_earlier_versions_are_deleted_too() {
        let home = two_servers();
        fs::write(
            home.folder("mcp-docs/mcp_tool-0123456789ab.wasm"),
            "earlier",
        )
        .unwrap();
        assert!(!home.list().contains("The folder"));
        home.remove("docs").unwrap();
        assert!(!home.folder("mcp-docs").exists() && !stage(&home).exists());
    }

    #[test]
    fn remove_waits_for_another_command_and_then_checks_the_folder() {
        let home = two_servers();
        let path = home.root().join("sakana-mcp.lock");
        let lock = fs::File::options().write(true).open(path).unwrap();
        lock.lock().unwrap();
        thread::scope(|scope| {
            let docs = scope.spawn(|| home.remove("docs"));
            let wiki = scope.spawn(|| home.remove("wiki"));
            thread::sleep(Duration::from_millis(200));
            assert!(!docs.is_finished() && !wiki.is_finished());
            // The other command still changes both folders.
            fs::write(home.folder("mcp-docs/notes.txt"), "mine").unwrap();
            fs::remove_dir_all(home.folder("mcp-wiki")).unwrap();
            lock.unlock().unwrap();
            let error = docs.join().unwrap().unwrap_err();
            assert!(error.contains("notes.txt"), "{error}");
            let error = wiki.join().unwrap().unwrap_err();
            assert!(error.starts_with("wiki isn't installed."), "{error}");
        });
        assert_eq!(home.folder("mcp-docs").read_dir().unwrap().count(), 3);
    }

    #[test]
    fn commands_at_the_same_time_do_not_mix() {
        for _ in 0..20 {
            let home = two_servers();
            let start = Barrier::new(4);
            let added = thread::scope(|scope| {
                let same = [(); 2].map(|()| {
                    scope.spawn(|| {
                        start.wait();
                        home.remove("docs")
                    })
                });
                let other = scope.spawn(|| {
                    start.wait();
                    home.remove("wiki")
                });
                start.wait();
                let added = home.try_add("new", json!([tool("a")]));
                let [a, b] = same.map(|thread| thread.join().unwrap());
                // One of two equal commands removes the server. The other finds nothing.
                assert_ne!(a.is_ok(), b.is_ok());
                let error = a.and(b).unwrap_err();
                assert!(error.starts_with("docs isn't installed."), "{error}");
                other.join().unwrap().unwrap();
                match added {
                    Ok(_) => true,
                    Err(e) => {
                        // `add` stops if a removal changes the total that it showed.
                        assert!(e.to_string().contains("Run add again."), "{e}");
                        false
                    }
                }
            });
            let text = home.list();
            assert_eq!(text.matches("mcp__").count(), usize::from(added), "{text}");
            assert!(!text.contains("The folder"), "{text}");
            assert!(!stage(&home).exists());
        }
    }

    #[test]
    fn list_during_a_removal_shows_the_whole_server_or_none() {
        for _ in 0..20 {
            let home = two_servers();
            let start = Barrier::new(2);
            thread::scope(|scope| {
                let removal = scope.spawn(|| {
                    start.wait();
                    home.remove("docs").unwrap();
                });
                start.wait();
                while !removal.is_finished() {
                    let mut out = Vec::new();
                    list(&home.root(), &mut out).unwrap();
                    let text = String::from_utf8(out).unwrap();
                    assert!(text.contains("wiki (written by"), "{text}");
                    assert!(!text.contains("The folder"), "{text}");
                }
            });
        }
    }

    #[test]
    fn a_file_that_appears_after_the_check_survives() {
        let home = two_servers();
        let (_lock, steps) = prepare(&home.root(), "docs").unwrap();
        fs::write(home.folder("mcp-docs/notes.txt"), "mine").unwrap();
        let mut out = Vec::new();
        let error = finish(&steps, &mut out).unwrap_err().to_string();
        // The server is gone, so the user still has to restart Sakana Code.
        assert!(out.starts_with(b"Removed. Quit all instances of Sakana Code"));
        assert!(!home.folder("mcp-docs").exists());
        let stage = stage(&home);
        assert!(error.contains(&stage.display().to_string()), "{error}");
        assert!(!error.contains("Nothing was removed"), "{error}");
        assert_eq!(fs::read(stage.join("notes.txt")).unwrap(), b"mine");
    }

    #[test]
    fn a_failed_move_changes_nothing() {
        let home = two_servers();
        let (_lock, steps) = prepare(&home.root(), "docs").unwrap();
        // Another program puts a folder in the way.
        fs::create_dir_all(stage(&home).join("other")).unwrap();
        let before = home.snapshot();
        let mut out = Vec::new();
        let error = finish(&steps, &mut out).unwrap_err().to_string();
        assert!(
            error.starts_with(&format!(
                "Cannot move {}.",
                home.folder("mcp-docs").display()
            )) && error.ends_with("Nothing was removed."),
            "{error}"
        );
        assert!(out.is_empty() && home.snapshot() == before);
    }

    #[test]
    fn closed_output_after_the_removal_is_success() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        let home = two_servers();
        remove(&home.root(), "docs", Closed).unwrap();
        assert!(!home.folder("mcp-docs").exists() && !stage(&home).exists());
    }
}
