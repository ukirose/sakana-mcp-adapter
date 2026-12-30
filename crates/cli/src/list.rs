//! `list` prints what is installed. It changes nothing.
use crate::Result;
use std::{io::Write, path::Path};

pub(crate) fn list(root: &Path, _out: impl Write) -> Result<()> {
    crate::server::installed(root)?;
    Ok(())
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
