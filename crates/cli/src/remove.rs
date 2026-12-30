//! `remove` takes a server out of wasm_tools with one rename, then deletes its files.
use crate::server::{Folder, check_name, exists, owned_files};
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, String>;

/// One change on disk. A test can stop after any of them.
enum Step {
    /// Move a folder with exactly these files, or leave it where it is.
    Move(PathBuf, PathBuf, Vec<String>),
    Delete(PathBuf),
    DeleteFolder(PathBuf),
}

impl Step {
    fn run(&self) -> Result<()> {
        match self {
            Self::Move(from, to, files) => {
                fs::rename(from, to).map_err(|e| nothing_removed(problem("move", from)(e)))?;
                // Until now, another program could add a file or replace the folder.
                let reason = match owned_files(to) {
                    Ok(moved) if moved == *files => return Ok(()),
                    Ok(_) => "The folder has changed.".into(),
                    Err(reason) => reason,
                };
                fs::rename(to, from).map_err(|e| {
                    format!(
                        "{reason} It is now {} and can't be moved back. {e}. Move it to a safe place, because the next add deletes it. Then restart Sakana Code.",
                        to.display()
                    )
                })?;
                Err(refusal(from, &reason))
            }
            Self::Delete(file) => fs::remove_file(file).map_err(problem("delete", file)),
            Self::DeleteFolder(folder) => fs::remove_dir(folder).map_err(problem("delete", folder)),
        }
    }
}

fn problem<'a>(action: &'a str, path: &'a Path) -> impl FnOnce(io::Error) -> String + 'a {
    move |e| format!("Cannot {action} {}. {e}.", path.display())
}

fn nothing_removed(reason: String) -> String {
    format!("{reason} Nothing was removed.")
}

fn refusal(folder: &Path, reason: &str) -> String {
    format!(
        "Cannot remove {}. {reason} Nothing was removed. To remove it by hand, move the folder out of wasm_tools and restart Sakana Code.",
        folder.display()
    )
}

/// The changes that delete a folder with these files.
fn deletion(folder: &Path, files: &[String]) -> Vec<Step> {
    let files = files.iter().map(|file| Step::Delete(folder.join(file)));
    files.chain([Step::DeleteFolder(folder.into())]).collect()
}

/// Take the lock that `add` takes. Delete what an interrupted command left in the staging folder.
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
    if exists(stage) {
        let files = owned_files(stage)
            .map_err(|reason| format!("Cannot clear {}. {reason}", stage.display()))?;
        deletion(stage, &files).iter().try_for_each(Step::run)?;
    }
    Ok(lock)
}

/// Take the lock, check the server's folder, and return the changes that remove it.
fn prepare(root: &Path, name: &str) -> Result<(fs::File, Vec<Step>)> {
    check_name(name).map_err(nothing_removed)?;
    let path = root.join("wasm_tools").join(format!("mcp-{name}"));
    let stage = root.join(".sakana-mcp");
    let missing = || {
        format!(
            "{name} isn't installed. Run sakana-mcp list to see what is installed. If the agent still has its tools, quit all instances of Sakana Code, then start it again."
        )
    };
    // Don't create the lock file for a wrong name.
    if !exists(&path) && !exists(&stage) {
        return Err(missing());
    }
    let lock = lock(root, &stage).map_err(nothing_removed)?;
    // With the lock, no other command can move the folder.
    if !exists(&path) {
        return Err(missing());
    }
    let files = Folder::read(path.clone()).files;
    let files = files.map_err(|reason| refusal(&path, &reason))?;
    let deletion = deletion(&stage, &files);
    let mut steps = vec![Step::Move(path, stage, files)];
    steps.extend(deletion);
    Ok((lock, steps))
}

/// Make the changes. The first one takes the server away from Sakana Code.
fn finish(steps: &[Step], mut out: impl Write) -> Result<()> {
    let mut steps = steps.iter();
    steps.by_ref().take(1).try_for_each(Step::run)?;
    let deleted = steps.try_for_each(Step::run);
    // Like `add`, succeed if the output closes after the change.
    let _ = writeln!(
        out,
        "Removed. Quit all instances of Sakana Code, then start it again.
Starting a new chat isn't enough.
Until you restart, the agent may still use the removed tools."
    );
    deleted.map_err(|e| {
        format!("{e} The server is removed, but files are left. Sakana Code doesn't load them. Save your own files, because the next add clears this folder.")
    })
}

pub(crate) fn remove(root: &Path, name: &str, out: impl Write) -> crate::Result<()> {
    let (_lock, steps) = prepare(root, name)?;
    Ok(finish(&steps, out)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        WASM,
        list::list,
        server::{
            owned_files,
            tests::{Home, MISSING, tool},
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
    fn a_copied_configuration_can_lack_the_lock_file() {
        let home = two_servers();
        fs::remove_file(home.root().join("sakana-mcp.lock")).unwrap();
        home.remove("docs").unwrap();
        assert!(!home.folder("mcp-docs").exists());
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
    fn remove_decides_nothing_before_another_command_has_finished() {
        let home = two_servers();
        home.add("other", json!([tool("a")]));
        fs::write(home.folder("mcp-other/notes.txt"), "mine").unwrap();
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
            fs::write(home.folder("mcp-docs/notes.txt"), "mine").unwrap();
            fs::remove_dir_all(home.folder("mcp-wiki")).unwrap();
            fs::remove_file(home.folder("mcp-other/notes.txt")).unwrap();
            lock.unlock().unwrap();
            let [docs, wiki, other] = removals.map(|removal| removal.join().unwrap());
            assert!(docs.unwrap_err().contains("notes.txt"));
            assert!(wiki.unwrap_err().starts_with("wiki isn't installed."));
            other.unwrap();
        });
        assert_eq!(home.folder("mcp-docs").read_dir().unwrap().count(), 3);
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

    // Another program can change the folder between the check and the move.
    #[test]
    fn a_folder_that_changes_after_the_check_goes_back() {
        type Change = fn(&Home);
        let changes: &[(&str, Change)] = &[
            ("the file \"notes.txt\"", |home| {
                fs::write(home.folder("mcp-docs/notes.txt"), "mine").unwrap();
            }),
            ("The folder has changed.", |home| {
                let wasm = "mcp-docs/mcp_tool-0123456789ab.wasm";
                fs::write(home.folder(wasm), "mine").unwrap();
            }),
            #[cfg(unix)]
            ("The folder is a symbolic link.", |home| {
                let (folder, outside) = (home.folder("mcp-docs"), home.0.join("outside"));
                fs::rename(&folder, &outside).unwrap();
                std::os::unix::fs::symlink(outside, folder).unwrap();
            }),
        ];
        for (reason, change) in changes {
            let home = two_servers();
            let (lock, steps) = prepare(&home.root(), "docs").unwrap();
            change(&home);
            let before = home.snapshot();
            let mut out = Vec::new();
            let error = finish(&steps, &mut out).unwrap_err();
            drop(lock);
            assert!(error.contains(reason), "{error}");
            assert!(
                error.contains("Nothing was removed. To remove it by hand,"),
                "{error}"
            );
            assert!(out.is_empty() && home.snapshot() == before, "{reason}");
            // `add` clears the staging folder. It must find nothing of the user there.
            home.add("new", json!([tool("a")]));
            assert!(before.keys().all(|path| path.symlink_metadata().is_ok()));
        }
    }

    #[test]
    fn a_folder_that_cannot_go_back_is_not_called_unchanged() {
        let home = two_servers();
        // This path leads through the folder itself, so it ends with the move.
        let from = home.folder("mcp-docs/../mcp-docs");
        let steps = [Step::Move(from, stage(&home), Vec::new())];
        let mut out = Vec::new();
        let error = finish(&steps, &mut out).unwrap_err();
        assert!(out.is_empty());
        assert!(!error.contains("Nothing was removed."), "{error}");
        let stage = stage(&home);
        assert!(error.contains(&stage.display().to_string()), "{error}");
        assert!(error.contains("restart Sakana Code"), "{error}");
        assert_eq!(stage.read_dir().unwrap().count(), 2);
    }

    #[test]
    fn files_that_cannot_be_deleted_are_named_after_the_removal() {
        let home = two_servers();
        let (_lock, mut steps) = prepare(&home.root(), "docs").unwrap();
        // One file is still there, so the system refuses to delete the folder.
        steps.remove(1);
        let mut out = Vec::new();
        let error = finish(&steps, &mut out).unwrap_err();
        assert!(out.starts_with(b"Removed. Quit all instances of Sakana Code"));
        assert!(!error.contains("Nothing was removed."), "{error}");
        let stage = stage(&home);
        assert!(error.contains(&stage.display().to_string()), "{error}");
        assert!(stage.join("manifest.toml").is_file());
        assert!(home.list().starts_with("wiki (written by"));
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
