//! Whether a remote holds a nested repository that an archive images.
//!
//! `prune-archives` deletes an archive with every image in it, and an image is the only copy of
//! whatever the nested repository held that its own remote does not. The rule is the one a tree's
//! own repository is held to, applied to everything the image holds: every ref and HEAD by
//! ancestry of a ref a remote the repository names freshly advertises, every object reachable
//! from those refs, working files that are exactly HEAD's, and nothing in `.git` besides Git's
//! own bookkeeping. The values here are I/O-free; the Git adapter observes the image.

/// The first thing found that keeps one imaged nested repository
/// from being proven held by a remote of its own. Everything read from the image alone is
/// checked before a remote is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NestedGap {
    /// The image is not the one the manifest records, or what it holds cannot be read as one
    /// self-contained repository; the text says which.
    Unreadable(String),
    /// Entries of its `.git` that are neither an object, a ref nor Git's own bookkeeping
    /// ([`nested_git_bookkeeping`]), as paths relative to the tree root.
    GitState(Vec<String>),
    /// The repository names no remote.
    NoRemote,
    /// A remote it names cannot be asked from outside the tree; the text names it.
    RemoteUnusable(String),
    /// Working files that are not exactly HEAD's: changed, deleted, untracked or ignored.
    WorkingContent {
        /// The first of them, as paths relative to the tree root.
        paths: Vec<String>,
        /// How many there are.
        total: u64,
    },
    /// Objects none of its refs reaches: what only a reflog, the index or nothing names.
    UnreachableObjects {
        /// One of them.
        first: String,
        /// How many there are.
        total: u64,
    },
    /// A remote it names could not be read when asked as nobody, without any credential of an
    /// account; the text is Git's.
    RemoteUnavailable(String),
    /// Objects its refs or HEAD name that no freshly advertised ref holds: each object id with
    /// the names pointing at it.
    NotOnRemote(Vec<(String, Vec<String>)>),
}

/// How many names a gap prints before it only counts the rest.
const NAMED: usize = 5;

/// The first [`NAMED`] of `names`, and how many more there are.
fn named(names: impl ExactSizeIterator<Item = String>, total: u64) -> String {
    let shown = names.take(NAMED).collect::<Vec<_>>();
    let more = total.saturating_sub(shown.len() as u64);
    if more == 0 {
        shown.join(", ")
    } else {
        format!("{}, and {more} more", shown.join(", "))
    }
}

impl NestedGap {
    /// The gap in words, completing "images nested repository `<path>`, which ...".
    pub fn describe(&self) -> String {
        match self {
            Self::Unreadable(why) => format!("cannot be proven held by a remote: {why}"),
            Self::GitState(paths) => format!(
                "holds Git state no remote holds: {}",
                named(paths.iter().cloned(), paths.len() as u64)
            ),
            Self::NoRemote => "names no remote".into(),
            Self::RemoteUnusable(why) => format!("names a remote that cannot be asked: {why}"),
            Self::WorkingContent { paths, total } => format!(
                "holds {total} working file(s) that are not its HEAD's: {}",
                named(paths.iter().cloned(), *total)
            ),
            Self::UnreachableObjects { first, total } => {
                format!("holds {total} object(s) no ref of it reaches, {first} among them")
            }
            Self::RemoteUnavailable(why) => {
                format!("has a remote that could not be asked without account credentials: {why}")
            }
            Self::NotOnRemote(objects) => format!(
                "holds {}, held by no freshly advertised ref of its remotes; the archive is \
                 the only copy",
                named(
                    objects.iter().map(|(object, names)| format!(
                        "{object} ({})",
                        named(names.iter().cloned(), names.len() as u64)
                    )),
                    objects.len() as u64
                )
            ),
        }
    }
}

/// What the nested repository images of one archive are, for pruning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NestedObservation {
    /// A remote each imaged repository names holds all of it.
    Held,
    /// The first image, in manifest order, of which that is not proven.
    NotHeld {
        /// The image's repository root relative to the tree root.
        path: String,
        /// What is missing.
        gap: NestedGap,
    },
}

/// Whether `rest`, a path below a nested repository's `.git`, is an object, a ref or Git's own
/// bookkeeping: what a new clone has too, or what Git leaves behind without it being anyone's
/// work.
///
/// That is `refs/` and `logs/` with everything below them; in `objects/` what Git reads objects
/// from ([`object_store_entry`]); `HEAD`, `config`, `description`, `index`, `packed-refs`,
/// `shallow`, `FETCH_HEAD`, `ORIG_HEAD`, `COMMIT_EDITMSG` and `REBASE_HEAD`; `hooks/` with
/// `*.sample` files; `info/` with `exclude`; and an empty `branches/`. What the refs, the
/// reflogs and the index name is held to the remote through the objects, not here. Everything
/// else is state of the repository's owner no remote holds: a hook, a graft file, an operation
/// in progress (`MERGE_HEAD`, `rebase-merge/`), submodule repositories (`modules/`), or a file
/// Git does not write.
pub fn nested_git_bookkeeping(rest: &str) -> bool {
    let mut parts = rest.split('/');
    let first = parts.next().unwrap_or_default();
    let second = parts.next();
    let deeper = parts.next().is_some();
    match (first, second) {
        ("objects", Some(_)) => object_store_entry(&rest["objects/".len()..]),
        ("refs" | "logs", _)
        | (
            "HEAD" | "config" | "description" | "index" | "packed-refs" | "shallow" | "FETCH_HEAD"
            | "ORIG_HEAD" | "COMMIT_EDITMSG" | "REBASE_HEAD" | "hooks" | "info" | "branches"
            | "objects",
            None,
        ) => true,
        ("hooks", Some(name)) => !deeper && name.ends_with(".sample") && name != ".sample",
        ("info", Some("exclude")) => !deeper,
        _ => false,
    }
}

/// Whether `inside`, a path below a nested repository's `.git/objects`, is part of an object
/// store as Git reads one: a loose object `<2 hex>/<38 or 62 hex>` and its directory; in
/// `pack/`, `pack-<hex>` with the extension `pack`, `idx`, `rev`, `bitmap`, `keep`, `mtimes` or
/// `promisor`, and `multi-pack-index`; and `info/` with everything below it, which only
/// describes the store. A temporary file of an interrupted write (`tmp_pack_*`, `tmp_obj_*`)
/// and any other name hold bytes Git lists no object for, so nothing can prove them held.
pub fn object_store_entry(inside: &str) -> bool {
    let hex = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    };
    let mut parts = inside.split('/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some("info"), _, _) | (Some("pack"), None, _) => true,
        (Some("pack"), Some(name), None) => {
            name == "multi-pack-index"
                || name
                    .strip_prefix("pack-")
                    .and_then(|rest| rest.rsplit_once('.'))
                    .is_some_and(|(id, extension)| {
                        hex(id)
                            && matches!(
                                extension,
                                "pack" | "idx" | "rev" | "bitmap" | "keep" | "mtimes" | "promisor"
                            )
                    })
        }
        (Some(fan), None, _) => fan.len() == 2 && hex(fan),
        (Some(fan), Some(name), None) => {
            fan.len() == 2 && hex(fan) && matches!(name.len(), 38 | 62) && hex(name)
        }
        _ => false,
    }
}

/// Whether the remote URL `url` is a relative local path: no scheme (`<scheme>://`), not
/// absolute, and no `<host>:<path>` (a colon before the first slash, Git's own rule).
///
/// Such a path named the remote from inside the tree and names nothing once the tree is gone.
pub fn remote_is_relative_path(url: &str) -> bool {
    if url.starts_with('/') || url.contains("://") {
        return false;
    }
    match (url.find(':'), url.find('/')) {
        (Some(colon), Some(slash)) => colon > slash,
        (Some(_), None) => false,
        (None, _) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_objects_refs_and_gits_own_files_are_bookkeeping() {
        for rest in [
            "HEAD",
            "config",
            "description",
            "index",
            "packed-refs",
            "shallow",
            "FETCH_HEAD",
            "ORIG_HEAD",
            "COMMIT_EDITMSG",
            "REBASE_HEAD",
            "hooks",
            "hooks/pre-commit.sample",
            "info",
            "info/exclude",
            "branches",
            "objects",
            "objects/pack",
            "objects/pack/pack-0a1b.pack",
            "objects/pack/pack-0a1b.idx",
            "objects/pack/pack-0a1b.rev",
            "objects/pack/multi-pack-index",
            "objects/info",
            "objects/info/packs",
            "objects/info/commit-graphs/chain",
            "objects/ab",
            "objects/ab/0123456789abcdef0123456789abcdef012345",
            "refs",
            "refs/heads/topic/a",
            "logs",
            "logs/refs/heads/main",
        ] {
            assert!(nested_git_bookkeeping(rest), "{rest}");
        }
        for rest in [
            "",
            "hooks/pre-commit",
            "hooks/.sample",
            "hooks/pre-commit.sample/run",
            "info/grafts",
            "info/attributes",
            "info/exclude/more",
            "branches/legacy",
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "rebase-merge",
            "rebase-merge/done",
            "sequencer",
            "modules",
            "modules/dep/HEAD",
            "worktrees",
            "reftable",
            "lfs",
            "index.lock",
            "notes.txt",
            "HEAD/more",
            "objects/pack/tmp_pack_Ab12",
            "objects/pack/pack-0a1b.txt",
            "objects/pack/pack-XYZ.pack",
            "objects/pack/pack-0a1b.pack/more",
            "objects/ab/tmp_obj_Ab12",
            "objects/ab/0123",
            "objects/abc",
            "objects/notes.txt",
        ] {
            assert!(!nested_git_bookkeeping(rest), "{rest}");
        }
    }

    #[test]
    fn a_remote_url_without_scheme_host_or_root_is_a_relative_path() {
        for url in [
            "../upstream.git",
            "upstream",
            "./a:b/c",
            "dir/with:colon",
            "",
        ] {
            assert!(remote_is_relative_path(url), "{url}");
        }
        for url in [
            "/srv/git/upstream.git",
            "https://example.invalid/a.git",
            "file:///srv/git/upstream.git",
            "ssh://git@example.invalid/a.git",
            "git@example.invalid:a/b.git",
            "example.invalid:a.git",
            "ext::sh -c true",
        ] {
            assert!(!remote_is_relative_path(url), "{url}");
        }
    }

    #[test]
    fn every_gap_says_what_no_remote_holds() {
        let commit = "c".repeat(40);
        let cases = [
            (
                NestedGap::Unreadable("x.tar is gone".into()),
                "x.tar is gone",
            ),
            (
                NestedGap::GitState(vec!["dep/.git/hooks/pre-commit".into()]),
                "dep/.git/hooks/pre-commit",
            ),
            (NestedGap::NoRemote, "names no remote"),
            (
                NestedGap::RemoteUnusable("origin is the relative path ../a".into()),
                "relative path ../a",
            ),
            (
                NestedGap::WorkingContent {
                    paths: vec!["dep/a.txt".into()],
                    total: 4,
                },
                "4 working file(s) that are not its HEAD's: dep/a.txt, and 3 more",
            ),
            (
                NestedGap::UnreachableObjects {
                    first: commit.clone(),
                    total: 3,
                },
                "3 object(s) no ref of it reaches",
            ),
            (
                NestedGap::RemoteUnavailable("origin: not found".into()),
                "could not be asked without account credentials: origin: not found",
            ),
            (
                NestedGap::NotOnRemote(vec![(
                    commit.clone(),
                    vec!["HEAD".into(), "refs/heads/main".into()],
                )]),
                "(HEAD, refs/heads/main)",
            ),
        ];
        for (gap, expected) in cases {
            assert!(gap.describe().contains(expected), "{}", gap.describe());
        }
        assert!(
            NestedGap::NotOnRemote(vec![(commit.clone(), vec!["HEAD".into()])])
                .describe()
                .contains(&commit)
        );
    }
}
