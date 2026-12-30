//! `remove` takes a server out of wasm_tools with one rename, then deletes its folder.
use crate::server::{Folder, check_name, exists};
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, String>;

fn problem<'a>(action: &'a str, path: &'a Path) -> impl FnOnce(io::Error) -> String + 'a {
    move |e| format!("Cannot {action} {}. {e}.", path.display())
}

fn nothing_removed(reason: String) -> String {
    format!("{reason} Nothing was removed.")
}

/// Take the lock that `add` takes. Like `add`, clear the staging folder, where an interrupted
/// command can leave files.
fn lock(root: &Path, stage: &Path) -> Result<fs::File> {
    let path = root.join("sakana-mcp.lock");
    for path in [root, &root.join("wasm_tools"), stage, &path] {
        if path.is_symlink() {
            return Err(format!(
                "Cannot use {} because it is a symbolic link.",
                path.display()
            ));
        }
    }
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(problem("open", &path))?;
    lock.lock().map_err(problem("lock", &path))?;
    match fs::remove_dir_all(stage) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(problem("clear", stage)(e)),
        _ => Ok(lock),
    }
}

/// A server that `remove` may delete. The lock keeps other commands away from it.
struct Removal {
    folder: PathBuf,
    stage: PathBuf,
    _lock: fs::File,
}

impl Removal {
    fn prepare(root: &Path, name: &str) -> Result<Self> {
        check_name(name).map_err(nothing_removed)?;
        let folder = root.join("wasm_tools").join(format!("mcp-{name}"));
        let stage = root.join(".sakana-mcp");
        let missing = || {
            format!(
                "{name} isn't installed. Run sakana-mcp list to see what is installed. If the agent still has its tools, quit all instances of Sakana Code, then start it again."
            )
        };
        // Don't create the lock file for a wrong name.
        if !exists(&folder) && !exists(&stage) {
            return Err(missing());
        }
        let lock = lock(root, &stage).map_err(nothing_removed)?;
        // With the lock, no other command can move the folder.
        if !exists(&folder) {
            return Err(missing());
        }
        if let Some(reason) = Folder::read(folder.clone()).refusal {
            return Err(format!(
                "Cannot remove {}. {reason} Nothing was removed. To remove it by hand, move the folder out of wasm_tools and restart Sakana Code.",
                folder.display()
            ));
        }
        Ok(Self {
            folder,
            stage,
            _lock: lock,
        })
    }

    /// After the rename, Sakana Code can no longer load the server, even if the deletion fails.
    /// A test can stop the deletion at any point.
    fn finish(
        self,
        mut out: impl Write,
        delete: impl FnOnce(&Path) -> io::Result<()>,
    ) -> Result<()> {
        let Self { folder, stage, .. } = &self;
        fs::rename(folder, stage).map_err(|e| nothing_removed(problem("move", folder)(e)))?;
        let deleted = delete(stage).map_err(problem("delete", stage));
        // Like `add`, succeed if the output closes after the change.
        let _ = writeln!(
            out,
            "Removed. Quit all instances of Sakana Code, then start it again.
Starting a new chat isn't enough.
Until you restart, the agent may still use the removed tools."
        );
        deleted.map_err(|e| {
            format!("{e} The server is removed, but files are left. Sakana Code doesn't load them. You can delete the folder yourself.")
        })
    }
}

pub(crate) fn remove(root: &Path, name: &str, out: impl Write) -> crate::Result<()> {
    Ok(Removal::prepare(root, name)?.finish(out, |folder| fs::remove_dir_all(folder))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        WASM,
        list::list,
        server::tests::{Home, MISSING, tool},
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

    /// The two files of a server and their folder.
    const DELETIONS: usize = 3;

    /// Make one of the deletions. The system can delete the files in either order.
    fn delete_next(folder: &Path, reverse: bool) {
        let files = folder.read_dir().unwrap().map(|file| file.unwrap().path());
        let next = if reverse { files.max() } else { files.min() };
        match next {
            Some(file) => fs::remove_file(file).unwrap(),
            None => fs::remove_dir(folder).unwrap(),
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
        assert_eq!(home.refuse("docs"), MISSING);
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
        for (next, reverse) in next.iter().flat_map(|next| [(next, false), (next, true)]) {
            // The first stop is before the rename, the second one between the rename and the
            // first deletion.
            let stops = [None].into_iter().chain((0..=DELETIONS).map(Some));
            for stop in stops {
                let home = two_servers();
                let before = home.list();
                let removal = Removal::prepare(&home.root(), "docs").unwrap();
                if let Some(deletions) = stop {
                    let result = removal.finish(io::sink(), |folder| {
                        (0..deletions).for_each(|_| delete_next(folder, reverse));
                        Err(io::ErrorKind::Interrupted.into())
                    });
                    result.unwrap_err();
                    assert_eq!(stage(&home).exists(), deletions < DELETIONS);
                    let text = home.list();
                    assert!(text.starts_with("wiki (written by"), "{stop:?}: {text}");
                    assert!(!text.contains("docs") && !text.contains("The folder"));
                } else {
                    drop(removal);
                    assert_eq!(home.list(), before);
                }

                // Any next command deletes what is left.
                next(&home);
                assert!(!stage(&home).exists(), "{stop:?}");
                assert!(!home.list().contains("The folder"), "{stop:?}");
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
        for reverse in [false, true] {
            let home = two_servers();
            let removal = Removal::prepare(&home.root(), "docs").unwrap();
            let both = ["@sakana-mcp/docs", "@sakana-mcp/wiki"];
            let early = Start::read_manifests(&home);
            assert_eq!(early.read_components(), both);

            // One process starts before the removal and one at each point of it. Each reads its
            // components at every later point.
            let mut processes = vec![early];
            let mut start = |home: &Home| {
                let process = Start::read_manifests(home);
                // Only a change between the two reads can hide a component.
                assert_eq!(process.0.len(), 1);
                processes.push(process);
                for process in &processes {
                    assert_eq!(process.read_components(), ["@sakana-mcp/wiki"]);
                }
            };
            let result = removal.finish(io::sink(), |folder| {
                for _ in 0..DELETIONS {
                    start(&home);
                    delete_next(folder, reverse);
                }
                Ok(())
            });
            result.unwrap();
            start(&home);
            assert_eq!(processes.len(), 2 + DELETIONS);
        }
    }

    #[test]
    fn remove_clears_the_staging_folder_like_add() {
        let home = two_servers();
        let stage = stage(&home);
        fs::create_dir_all(stage.join("a")).unwrap();
        // An interrupted `add` can leave a part of each file.
        fs::write(stage.join("mcp_tool-0123456789ab.wasm"), &WASM[..9]).unwrap();
        fs::write(stage.join("manifest.toml"), "part").unwrap();
        fs::write(stage.join("a/notes.txt"), "mine").unwrap();
        home.remove("docs").unwrap();
        assert!(!home.folder("mcp-docs").exists() && !stage.exists());
        assert!(home.list().starts_with("wiki (written by"));

        fs::write(&stage, "").unwrap();
        let error = home.refuse("wiki");
        let expected = format!("Cannot clear {}.", stage.display());
        assert!(error.starts_with(&expected), "{error}");
    }

    #[test]
    fn a_copied_configuration_can_lack_the_lock_file() {
        let home = two_servers();
        fs::remove_file(home.root().join("sakana-mcp.lock")).unwrap();
        home.remove("docs").unwrap();
        assert!(!home.folder("mcp-docs").exists());
    }

    #[test]
    fn remove_decides_nothing_before_another_command_has_finished() {
        let home = two_servers();
        home.add("other", json!([tool("a")]));
        let manifest = |name: &str| home.folder(&format!("mcp-{name}/manifest.toml"));
        // `remove` refuses a folder without a manifest.
        let other = fs::read(manifest("other")).unwrap();
        fs::remove_file(manifest("other")).unwrap();
        let home = &home;
        thread::scope(|scope| {
            // A failed assertion drops the lock, so the threads never wait forever.
            let path = home.root().join("sakana-mcp.lock");
            let lock = fs::File::options().write(true).open(path).unwrap();
            lock.lock().unwrap();
            let removals = ["docs", "wiki", "other"].map(|name| scope.spawn(|| home.remove(name)));
            thread::sleep(Duration::from_millis(200));
            assert!(removals.iter().all(|removal| !removal.is_finished()));
            // The command that holds the lock changes all three folders.
            fs::remove_file(manifest("docs")).unwrap();
            fs::remove_dir_all(home.folder("mcp-wiki")).unwrap();
            fs::write(manifest("other"), other).unwrap();
            lock.unlock().unwrap();
            let [docs, wiki, other] = removals.map(|removal| removal.join().unwrap());
            assert!(
                docs.unwrap_err()
                    .contains("The folder has no manifest.toml.")
            );
            assert!(wiki.unwrap_err().starts_with("wiki isn't installed."));
            other.unwrap();
        });
        assert_eq!(home.folder("mcp-docs").read_dir().unwrap().count(), 1);
        assert!(!home.folder("mcp-other").exists());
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
    fn files_that_cannot_be_deleted_are_named_after_the_removal() {
        let home = two_servers();
        let removal = Removal::prepare(&home.root(), "docs").unwrap();
        let mut out = Vec::new();
        let result = removal.finish(&mut out, |_| Err(io::ErrorKind::PermissionDenied.into()));
        let error = result.unwrap_err();
        assert!(out.starts_with(b"Removed. Quit all instances of Sakana Code"));
        let expected = format!("Cannot delete {}.", stage(&home).display());
        assert!(error.starts_with(&expected), "{error}");
        assert!(!error.contains("Nothing was removed."), "{error}");
        assert!(stage(&home).join("manifest.toml").is_file());
        assert!(home.list().starts_with("wiki (written by"));
    }

    #[test]
    fn a_failed_move_changes_nothing() {
        let home = two_servers();
        let removal = Removal::prepare(&home.root(), "docs").unwrap();
        // Another program puts a folder in the way.
        fs::create_dir_all(stage(&home).join("other")).unwrap();
        let before = home.snapshot();
        let mut out = Vec::new();
        let result = removal.finish(&mut out, |_| panic!("deletes without the move"));
        let error = result.unwrap_err();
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
