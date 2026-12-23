//! Entries of a tree, reached from its root without following a symbolic link.
//!
//! Whoever writes in a tree can put a link in the place of a directory while the tree is read. On
//! Linux every directory on the way to an entry is therefore opened from the one above it, and the
//! entry is addressed through the last of them: a link on the way is an error and never a way out
//! of the tree. Elsewhere each directory is looked at before the path is used.

use crate::cache::GIT_PATH_LIMIT;
use b10x_worktree::{
    FILE_NOT_REGULAR, TREE_PATHS_TOO_LARGE, TREE_TOO_DEEP, TREE_TOO_LARGE, TreeBounds,
};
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
    open: std::os::fd::OwnedFd,
}

impl Beneath {
    /// The directory `relative` below `root`; an empty path is `root` itself.
    pub(crate) fn directory(root: &Path, relative: &Path) -> IoResult<Self> {
        Self::open(root, names(relative))
    }

    /// The directory `relative` below this directory.
    #[cfg(target_os = "linux")]
    pub(crate) fn inside(&self, relative: &Path) -> IoResult<Self> {
        Self::below(self.open.try_clone()?, names(relative))
    }

    /// The directory `relative` below this directory.
    #[cfg(not(target_os = "linux"))]
    pub(crate) fn inside(&self, relative: &Path) -> IoResult<Self> {
        Self::directory(&self.address, relative)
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
        use rustix::fs::{CWD, Mode, openat};
        Self::below(openat(CWD, root, directory_only(), Mode::empty())?, names)
    }

    #[cfg(target_os = "linux")]
    fn below<'a>(
        mut open: std::os::fd::OwnedFd,
        names: impl Iterator<Item = IoResult<&'a OsStr>>,
    ) -> IoResult<Self> {
        use rustix::fs::{Mode, openat};
        use std::os::fd::AsRawFd as _;

        for name in names {
            open = openat(&open, name?, directory_only(), Mode::empty())?;
        }
        Ok(Self {
            address: PathBuf::from(format!("/proc/self/fd/{}", open.as_raw_fd())),
            open,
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

    /// The path that names this directory in a process this one starts.
    #[cfg(target_os = "linux")]
    pub(crate) fn address_for_a_child(&self) -> PathBuf {
        use std::os::fd::AsRawFd as _;
        format!("/proc/{}/fd/{}", std::process::id(), self.open.as_raw_fd()).into()
    }

    /// The path that names this directory in a process this one starts.
    #[cfg(not(target_os = "linux"))]
    pub(crate) fn address_for_a_child(&self) -> PathBuf {
        self.address.clone()
    }
}

/// What opens a directory to go through it, and nothing else.
#[cfg(target_os = "linux")]
fn directory_only() -> rustix::fs::OFlags {
    use rustix::fs::OFlags;
    OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// The names on the way to `relative`.
fn names(relative: &Path) -> impl Iterator<Item = IoResult<&OsStr>> {
    relative.components().map(|component| match component {
        Component::Normal(name) => Ok(name),
        _ => Err(leads_out()),
    })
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

/// How far a walk may go.
#[derive(Clone, Copy)]
pub(crate) struct Reach {
    /// The levels of directories below the root, and the descriptors a Git command needs beside.
    descriptors: u64,
    /// The length the path of a directory stays below.
    path: usize,
}

impl Reach {
    /// Wherever directories lead.
    pub(crate) const ANYWHERE: Self = Self {
        descriptors: u64::MAX,
        path: usize::MAX,
    };

    /// As far as Git looks, which holds one descriptor for each level of directories and gives
    /// each directory by its path.
    pub(crate) fn of_git() -> Self {
        Self {
            descriptors: most_descriptors().unwrap_or(u64::MAX),
            path: GIT_PATH_LIMIT,
        }
    }

    /// Refuse the directory at `path`, which lies `level` levels below the root.
    fn require(self, path: &Path, level: u64) -> Result<(), Refusal> {
        if level.saturating_add(GIT_DESCRIPTORS) <= self.descriptors
            && path.as_os_str().len() < self.path
        {
            return Ok(());
        }
        Err(Refusal::new(
            TREE_TOO_DEEP,
            format!(
                "{} lies {level} levels deep, and Git cannot look into it with the descriptors and \
                 the length of a path it has here",
                path.display()
            ),
        ))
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
/// into it. However deep directories lie, one is open at a time, and none beyond `reach` is.
pub(crate) fn walk(
    root: &Path,
    start: &Path,
    reach: Reach,
    mut visit: impl FnMut(&Path, &DirEntry) -> Result<bool, Refusal>,
) -> Result<(), Refusal> {
    let mut pending = vec![(start.to_path_buf(), start.components().count() as u64)];
    while let Some((relative, level)) = pending.pop() {
        let path = root.join(&relative);
        reach.require(&path, level)?;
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
    Ok(())
}

/// What a tree may still hold while it is walked.
pub(crate) struct Room<'a> {
    root: &'a Path,
    largest: &'a TreeBounds,
    files: u64,
    paths: u64,
}

impl<'a> Room<'a> {
    pub(crate) fn new(root: &'a Path, largest: &'a TreeBounds) -> Self {
        Self {
            root,
            largest,
            files: largest.bytes.get(),
            paths: largest.path_bytes.get(),
        }
    }

    /// The bytes files may still have.
    pub(crate) fn files(&self) -> u64 {
        self.files
    }

    /// Take the room of an entry, whatever it is: that of its path from the root.
    pub(crate) fn entry(&mut self, path: &Path) -> Result<(), Refusal> {
        let length = path.as_os_str().len() as u64;
        self.paths = self.paths.checked_sub(length).ok_or_else(|| {
            Refusal::new(
                TREE_PATHS_TOO_LARGE,
                format!(
                    "{}: the paths of its entries are longer together than the {} bytes the \
                     settings allow",
                    self.root.display(),
                    self.largest.path_bytes
                ),
            )
        })?;
        Ok(())
    }

    /// Take the room of a file or a link of `length` bytes.
    pub(crate) fn file(&mut self, length: u64) -> Result<(), Refusal> {
        self.files = self.files.checked_sub(length).ok_or_else(|| {
            Refusal::new(
                TREE_TOO_LARGE,
                format!(
                    "{}: its files are larger together than the {} bytes the settings allow",
                    self.root.display(),
                    self.largest.bytes
                ),
            )
        })?;
        Ok(())
    }
}

/// Refuse a tree at `root` that Git cannot read to its end or that is larger than `largest`, with
/// all its files, links and directories, ignored ones and build output included. No file is
/// opened, and no directory once the entries before it have taken the room.
pub(crate) fn require_finishable(root: &Path, largest: &TreeBounds) -> Result<(), Refusal> {
    let mut left = Room::new(root, largest);
    walk(root, Path::new(""), Reach::of_git(), |path, entry| {
        left.entry(path)?;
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
        left.file(entry.metadata().map_err(failed)?.len())?;
        Ok(false)
    })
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
    fn a_walk_follows_no_link_and_stays_within_its_reach() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("a/b/c")).unwrap();
        std::fs::write(root.path().join("a/file"), "12345").unwrap();
        symlink("..", root.path().join("a/b/up")).unwrap();
        let walked = |reach| {
            let mut seen = Vec::new();
            let walked = walk(root.path(), Path::new(""), reach, |path, entry| {
                seen.push(path.to_str().unwrap().to_owned());
                Ok(entry.file_type().unwrap().is_dir())
            });
            seen.sort();
            (seen, walked.err().map(|refusal| refusal.code))
        };
        let whole = ["a", "a/b", "a/b/c", "a/b/up", "a/file"];
        let deep = Some(TREE_TOO_DEEP.to_owned());
        let levels = |levels: u64| Reach {
            descriptors: levels + GIT_DESCRIPTORS,
            ..Reach::ANYWHERE
        };
        let path = |path: usize| Reach {
            path,
            ..Reach::ANYWHERE
        };
        let longest = root.path().join("a/b/c").as_os_str().len();
        for reach in [Reach::ANYWHERE, levels(3), path(longest + 1)] {
            assert_eq!(walked(reach), (whole.map(str::to_owned).to_vec(), None));
        }
        // The directory beyond the reach is seen in the one above it and not opened.
        for reach in [levels(2), path(longest)] {
            assert_eq!(walked(reach).1, deep);
        }
        assert_eq!(walked(levels(1)).0, ["a", "a/b", "a/file"]);
        assert_eq!(walked(path(longest - 2)).0, ["a", "a/b", "a/file"]);

        let length = 5 + "..".len() as u64;
        let paths = "a".len() + "a/b".len() + "a/b/c".len() + "a/b/up".len() + "a/file".len();
        let paths = paths as u64;
        let refused = |bytes, path_bytes| {
            require_finishable(root.path(), &bounds(bytes, path_bytes))
                .err()
                .map(|refusal| refusal.code)
        };
        assert_eq!(refused(length, paths), None);
        assert_eq!(refused(length - 1, paths).unwrap(), TREE_TOO_LARGE);
        assert_eq!(refused(length, paths - 1).unwrap(), TREE_PATHS_TOO_LARGE);
    }

    fn bounds(bytes: u64, path_bytes: u64) -> TreeBounds {
        TreeBounds {
            bytes: bytes.try_into().unwrap(),
            path_bytes: path_bytes.try_into().unwrap(),
        }
    }

    #[test]
    fn no_directory_is_opened_beyond_the_bound_of_the_paths() {
        let root = tempfile::tempdir().unwrap();
        for directory in ["aa", "bb", "cc"] {
            // Whoever looks into one of them is refused for another reason.
            std::fs::create_dir_all(root.path().join(directory).join(".gitignore")).unwrap();
        }
        let refused = |path_bytes| {
            require_finishable(root.path(), &bounds(1, path_bytes))
                .unwrap_err()
                .code
        };
        assert_eq!(refused(5), TREE_PATHS_TOO_LARGE);
        assert_eq!(refused(100), FILE_NOT_REGULAR);
    }
}
