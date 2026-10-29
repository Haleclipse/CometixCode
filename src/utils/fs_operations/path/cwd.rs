use std::{
    borrow::Cow,
    io,
    path::{Path, PathBuf},
    sync::RwLock,
};

/// The last directory [`process_cwd`] answered with.
static LAST_PROCESS_CWD: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Maps to Node `process.cwd()`.
///
/// Node caches the first answer and only `process.chdir` clears it, so a cwd
/// that is deleted or renamed afterwards keeps answering with its old path
/// (Node v24 and Bun both, checked by deleting and by renaming the cwd), and
/// `path.resolve`/`path.relative` keep working. Rust cannot see every
/// `set_current_dir`, so the live directory is read each time and the last
/// answer stands in only when that read fails: a deleted cwd behaves as in
/// Node, a renamed one reports its new path where Node keeps the old one.
/// `bootstrap::state::RESOLVED_CWD`, forced at startup, is the first call.
pub(crate) fn process_cwd() -> io::Result<PathBuf> {
    match std::env::current_dir() {
        Ok(cwd) => {
            *LAST_PROCESS_CWD
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cwd.clone());
            Ok(cwd)
        }
        Err(error) => LAST_PROCESS_CWD
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .ok_or(error),
    }
}

pub(super) fn try_get_current_dir() -> io::Result<Cow<'static, Path>> {
    process_cwd().map(Cow::Owned)
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::SugarPath;
    use super::*;

    /// A deleted cwd keeps resolving against its last path, as Node's cached
    /// `process.cwd()` does, instead of failing or panicking in `relative`.
    #[test]
    fn deleted_cwd_keeps_answering_with_its_last_path() {
        let original = std::env::current_dir().unwrap();
        let doomed =
            std::env::temp_dir().join(format!("cometix-deleted-cwd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&doomed).unwrap();
        let doomed = doomed.canonicalize().unwrap();
        std::env::set_current_dir(&doomed).unwrap();
        let before = process_cwd().unwrap();
        std::fs::remove_dir(&doomed).unwrap();

        assert!(std::env::current_dir().is_err());
        let after = process_cwd();
        let resolved = Path::new("x").try_absolutize().map(Cow::into_owned);
        let relative = Path::new("untitled:buffer")
            .try_relative("/")
            .map(Cow::into_owned);
        std::env::set_current_dir(&original).unwrap();

        assert_eq!(after.unwrap(), before);
        assert_eq!(resolved.unwrap(), before.join("x"));
        assert_eq!(
            relative.unwrap(),
            before.join("untitled:buffer").strip_prefix("/").unwrap()
        );
    }
}
