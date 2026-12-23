//! Entries of a tree, reached from its root without following a symbolic link.
//!
//! Whoever writes in a tree can put a link in the place of a directory while the tree is read. On
//! Linux every directory on the way to an entry is therefore opened from the one above it, and the
//! entry is addressed through the last of them: a link on the way is an error and never a way out
//! of the tree. Elsewhere each directory is looked at before the path is used.

use crate::cache::GIT_PATH_LIMIT;
use b10x_worktree::{FILE_NOT_REGULAR, TREE_TOO_DEEP, TREE_TOO_LARGE};
use b10x_worktree_domain::{KEEP_FILE, Refusal};
use std::ffi::OsStr;
use std::fs::{DirEntry, File, OpenOptions};
use std::io::{Error, ErrorKind, Result as IoResult};
use std::path::{Component, Path, PathBuf};

/// Files that Git or this tool reads in whichever directory they lie.
const READ_ANYWHERE: [&str; 4] = [".gitignore", ".gitattributes", ".gitmodules", KEEP_FILE];

/// The file of a linked tree that names its administrative directory.
const GIT_ENTRY: &str = ".git";

/// The descriptors a Git command needs beside the directories it holds open.
const GIT_DESCRIPTORS: u64 = 64;

/// A place below a root. While it lives, the directory its address goes through stays open.
pub(crate) struct Beneath {
    address: PathBuf,
    #[cfg(target_os = "linux")]
    _open: std::os::fd::OwnedFd,
}

impl Beneath {
    /// The directory `relative` below `root`; an empty path is `root` itself.
    pub(crate) fn directory(root: &Path, relative: &Path) -> IoResult<Self> {
        let names = relative.components().map(|component| match component {
            Component::Normal(name) => Ok(name),
            _ => Err(leads_out()),
        });
        Self::open(root, names)
    }

    /// The entry `relative` below `root`. The entry itself is not looked at.
    pub(crate) fn entry(root: &Path, relative: &Path) -> IoResult<Self> {
        let name = relative.file_name().ok_or_else(leads_out)?;
        let directory = relative.parent().ok_or_else(leads_out)?;
        let mut place = Self::directory(root, directory)?;
        place.address.push(name);
        Ok(place)
    }

    #[cfg(target_os = "linux")]
    fn open<'a>(root: &Path, names: impl Iterator<Item = IoResult<&'a OsStr>>) -> IoResult<Self> {
        use rustix::fs::{CWD, Mode, OFlags, openat};
        use std::os::fd::AsRawFd as _;

        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut open = openat(CWD, root, flags, Mode::empty())?;
        for name in names {
            open = openat(&open, name?, flags, Mode::empty())?;
        }
        Ok(Self {
            address: PathBuf::from(format!("/proc/self/fd/{}", open.as_raw_fd())),
            _open: open,
        })
    }

    #[cfg(not(target_os = "linux"))]
    fn open<'a>(root: &Path, names: impl Iterator<Item = IoResult<&'a OsStr>>) -> IoResult<Self> {
        let real = |path: &Path| {
            if std::fs::symlink_metadata(path)?.is_dir() {
                Ok(())
            } else {
                Err(Error::from(ErrorKind::NotADirectory))
            }
        };
        let mut address = root.to_path_buf();
        real(&address)?;
        for name in names {
            address.push(name?);
            real(&address)?;
        }
        Ok(Self { address })
    }

    /// The path that names this place in a call.
    pub(crate) fn address(&self) -> &Path {
        &self.address
    }
}

fn leads_out() -> Error {
    Error::new(ErrorKind::InvalidInput, "the path leads out of the tree")
}

/// Open the regular file at `path` for reading. A symbolic link there is not followed, and a pipe
/// or a device is refused without waiting for anybody at its other end.
pub(crate) fn open_file(path: &Path) -> IoResult<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt as _;
        let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
        options.custom_flags(flags.bits().cast_signed());
    }
    let file = options.open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(Error::new(ErrorKind::InvalidInput, "is no regular file"))
    }
}

/// The refusal of a part of a tree that cannot be looked at.
pub(crate) fn unreadable(path: &Path, error: &Error) -> Refusal {
    Refusal::new(
        "worktree-state-unreadable",
        format!("{}: {error}", path.display()),
    )
}

/// How far the directories of a tree reach.
#[derive(Default)]
pub(crate) struct Extent {
    /// The levels of directories below the root.
    levels: u64,
    /// The length of the longest path of a directory.
    longest: usize,
}

impl Extent {
    /// Refuse directories deeper than Git looks: it holds one descriptor per level and gives each
    /// directory by its path, and it leaves out one it cannot open and still succeeds.
    pub(crate) fn require_within_git(&self, root: &Path) -> Result<(), Refusal> {
        let open = self.levels.saturating_add(GIT_DESCRIPTORS);
        if most_descriptors().is_some_and(|most| open > most) || self.longest >= GIT_PATH_LIMIT {
            return Err(Refusal::new(
                TREE_TOO_DEEP,
                format!(
                    "{}: its directories go {} levels deep, and Git cannot look into the last of \
                     them with the descriptors and the length of a path it has here",
                    root.display(),
                    self.levels
                ),
            ));
        }
        Ok(())
    }
}

/// The most descriptors a process started by this one may hold, where there is a limit.
#[cfg(unix)]
fn most_descriptors() -> Option<u64> {
    rustix::process::getrlimit(rustix::process::Resource::Nofile).current
}

#[cfg(not(unix))]
fn most_descriptors() -> Option<u64> {
    None
}

/// Visit every entry below `start`, a directory below `root`; an empty path is `root` itself.
///
/// `visit` gets the path of an entry relative to `root`, and says of a directory whether to go
/// into it. However deep directories lie, one is open at a time.
pub(crate) fn walk(
    root: &Path,
    start: &Path,
    mut visit: impl FnMut(&Path, &DirEntry) -> Result<bool, Refusal>,
) -> Result<Extent, Refusal> {
    let mut extent = Extent::default();
    let mut pending = vec![(start.to_path_buf(), start.components().count() as u64)];
    while let Some((relative, level)) = pending.pop() {
        let path = root.join(&relative);
        extent.levels = extent.levels.max(level);
        extent.longest = extent.longest.max(path.as_os_str().len());
        let failed = |error: Error| unreadable(&path, &error);
        let directory = Beneath::directory(root, &relative).map_err(failed)?;
        for entry in std::fs::read_dir(directory.address()).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let inner = relative.join(entry.file_name());
            if visit(&inner, &entry)? {
                pending.push((inner, level + 1));
            }
        }
    }
    Ok(extent)
}

/// Refuse a tree at `root` that Git cannot read to its end or that is larger than `largest`: the
/// lengths of all its files and links together, ignored ones and build output included. No file
/// is opened.
pub(crate) fn require_finishable(root: &Path, largest: u64) -> Result<(), Refusal> {
    let mut left = largest;
    let extent = walk(root, Path::new(""), |path, entry| {
        let failed = |error: Error| unreadable(&root.join(path), &error);
        let kind = entry.file_type().map_err(failed)?;
        let name = entry.file_name();
        let read = READ_ANYWHERE.iter().any(|known| name == *known) || path == Path::new(GIT_ENTRY);
        if read && !kind.is_file() {
            return Err(Refusal::new(
                FILE_NOT_REGULAR,
                format!(
                    "{}: Git reads it, and it is no regular file",
                    root.join(path).display()
                ),
            ));
        }
        if kind.is_dir() {
            return Ok(true);
        }
        let length = entry.metadata().map_err(failed)?.len();
        left = left.checked_sub(length).ok_or_else(|| {
            Refusal::new(
                TREE_TOO_LARGE,
                format!(
                    "{}: its files are larger together than the {largest} bytes the settings allow",
                    root.display()
                ),
            )
        })?;
        Ok(false)
    })?;
    extent.require_within_git(root)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_link_on_the_way_is_not_followed() {
        let root = tempfile::tempdir().unwrap();
        let tree = root.path().join("tree");
        std::fs::create_dir_all(tree.join("real/inner")).unwrap();
        std::fs::create_dir(root.path().join("outside")).unwrap();
        symlink("../outside", tree.join("link")).unwrap();

        assert!(Beneath::directory(&tree, Path::new("")).is_ok());
        assert!(Beneath::directory(&tree, Path::new("real/inner")).is_ok());
        for refused in ["link", "link/below", "../outside", "/", "real/../real"] {
            assert!(
                Beneath::directory(&tree, Path::new(refused)).is_err(),
                "{refused}"
            );
        }
        assert!(Beneath::directory(&tree.join("link"), Path::new("")).is_err());

        std::fs::write(root.path().join("outside/file"), "").unwrap();
        std::fs::write(tree.join("real/file"), "").unwrap();
        let open = |path: &str| {
            Beneath::entry(&tree, Path::new(path)).and_then(|entry| open_file(entry.address()))
        };
        assert!(open("real/file").is_ok());
        for refused in ["link/file", "../outside/file", "link", "real/..", ""] {
            assert!(open(refused).is_err(), "{refused}");
        }
        let link = Beneath::entry(&tree, Path::new("link")).unwrap();
        let link = std::fs::symlink_metadata(link.address()).unwrap();
        assert!(link.is_symlink());
    }

    #[test]
    fn only_a_regular_file_is_opened() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("file");
        std::fs::write(&file, "content").unwrap();
        let link = root.path().join("link");
        symlink("file", &link).unwrap();
        assert!(open_file(&file).is_ok());
        assert!(open_file(&link).is_err());
        assert!(open_file(root.path()).is_err());
        assert!(open_file(Path::new("/dev/null")).is_err());
    }

    #[test]
    fn a_walk_follows_no_link_and_counts_the_levels() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("a/b/c")).unwrap();
        std::fs::write(root.path().join("a/file"), "12345").unwrap();
        symlink("..", root.path().join("a/b/up")).unwrap();
        let mut seen = Vec::new();
        let extent = walk(root.path(), Path::new(""), |path, entry| {
            seen.push(path.to_str().unwrap().to_owned());
            Ok(entry.file_type().unwrap().is_dir())
        })
        .unwrap();
        seen.sort();
        assert_eq!(seen, ["a", "a/b", "a/b/c", "a/b/up", "a/file"]);
        assert_eq!(extent.levels, 3);

        let length = 5 + "..".len() as u64;
        assert!(require_finishable(root.path(), length).is_ok());
        let refusal = require_finishable(root.path(), length - 1).unwrap_err();
        assert_eq!(refusal.code, TREE_TOO_LARGE);
    }
}
