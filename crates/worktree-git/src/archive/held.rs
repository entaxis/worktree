//! Whether a remote holds a nested repository an archive images, observed for `prune-archives`.
//!
//! An image is read as recorded and never unpacked whole. Its listing gives every working file's
//! SHA-256; only what Git reads objects and refs from (`HEAD`, `packed-refs`, `shallow`, `refs/`
//! and `objects/` without `objects/info/`) is copied, into a scratch repository in the system's
//! temporary directory that is removed on every path out. That repository's configuration is
//! written here: of the image's own configuration only the remote URLs are taken, read as data
//! with `git config --file`, so no hook, filter, alternate, commit graph or setting of the image
//! takes part in the proof. Every Git query runs with replacement objects and grafts disabled.
//!
//! The remotes are asked by [`ProcessGit::observe_recovery`], the observation a tree's own
//! removal proof uses, anchored at each commit a ref or HEAD names: each remote's advertisement
//! is read afresh once per image, and again only after objects were fetched from it into the
//! scratch repository, which happens only when no advertised tip present there holds the commit.
//!
//! Every Git command here runs for nobody ([`Access::Nobody`]): without the user's global or
//! system configuration, credential helpers, password programs, `.netrc` or ssh keys, and
//! without a prompt. An image's remote is a URL read out of an archive; it is never handed an
//! account's credentials, and one that cannot be read without them leaves the image not held.

use super::{Kind, Record, below, fingerprint, hash_reader, lossy, read_image, run};
use crate::process::{self, Ended, Input};
use crate::{Access, ProcessGit, SharedAdvertisements};
use b10x_worktree_domain::{
    ArchiveManifest, NestedGap, NestedObservation, NestedRepositoryImage, archive_image_file,
    nested_git_bookkeeping, remote_is_relative_path,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::io::{BufRead as _, Read as _, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// How many paths a gap names before it only counts them.
const NAMED: usize = 5;

/// The first image of `manifest`, in its order, that no remote of its own is proven to hold.
pub(crate) fn nested_held(archive: &Path, manifest: &ArchiveManifest) -> NestedObservation {
    for (index, image) in manifest.nested_repositories.iter().enumerate() {
        if let Err(gap) = image_held(archive, image, &archive_image_file(index + 1)) {
            return NestedObservation::NotHeld {
                path: image.path.clone(),
                gap,
            };
        }
    }
    NestedObservation::Held
}

fn unreadable(why: impl Into<String>) -> NestedGap {
    NestedGap::Unreadable(why.into())
}

/// Prove one image held, or name the first gap in [`NestedGap`]'s order.
fn image_held(archive: &Path, image: &NestedRepositoryImage, name: &str) -> Result<(), NestedGap> {
    let file = archive.join(name);
    let listing = recorded_listing(&file, image, name)?;
    let root = image.path.as_bytes();
    require_layout(root, &listing)?;

    let scratch = tempfile::Builder::new()
        .prefix(".worktree-nested-")
        .tempdir()
        .map_err(|error| unreadable(format!("no scratch directory: {error}")))?;
    let repository = Repository::extract(scratch.path(), &file, root)?;
    repository.add_remotes()?;
    repository.require_read_by_git()?;

    let head = repository.head()?;
    let objects = repository.named_objects(&head)?;
    let (paths, total) = repository
        .working_differences(&head, root, &listing)
        .map_err(unreadable)?;
    if total > 0 {
        return Err(NestedGap::WorkingContent { paths, total });
    }
    if let Some((first, total)) = repository
        .unreachable_objects(objects.keys())
        .map_err(unreadable)?
    {
        return Err(NestedGap::UnreachableObjects { first, total });
    }
    repository.require_on_remote(&head, &objects)
}

/// The image's listing, once the file has its recorded digest and the listing its recorded
/// fingerprint.
fn recorded_listing(
    file: &Path,
    image: &NestedRepositoryImage,
    name: &str,
) -> Result<Vec<Record>, NestedGap> {
    if image.image.file != name {
        return Err(unreadable(format!(
            "the manifest names {:?} where {name} is required",
            image.image.file
        )));
    }
    let (sha256, bytes) = std::fs::File::open(file)
        .and_then(hash_reader)
        .map_err(|error| unreadable(format!("{}: {error}", file.display())))?;
    if bytes != image.image.bytes || sha256 != image.image.sha256 {
        return Err(unreadable(format!(
            "{} no longer has the SHA-256 {} it was verified at",
            file.display(),
            image.image.sha256
        )));
    }
    let listing = read_image(file).map_err(unreadable)?;
    if listing.len() as u64 != image.entries || fingerprint(&listing) != image.fingerprint {
        return Err(unreadable(format!(
            "{} does not hold the listing the manifest records",
            file.display()
        )));
    }
    Ok(listing)
}

/// Refuse an image that is not one repository whose `.git` holds only objects, refs and Git's
/// own bookkeeping.
fn require_layout(root: &[u8], listing: &[Record]) -> Result<(), NestedGap> {
    let mut dot_git = root.to_vec();
    dot_git.extend_from_slice(b"/.git");
    let mut git_directory = false;
    let mut state: Vec<&[u8]> = Vec::new();
    let mut packs: Vec<&[u8]> = Vec::new();
    let mut indexes: BTreeSet<&[u8]> = BTreeSet::new();
    for record in listing {
        if record.path == root {
            continue;
        }
        let plain = below(&record.path, root).is_some_and(|rest| {
            rest.split(|byte| *byte == b'/')
                .all(|part| !matches!(part, b"" | b"." | b".."))
        });
        if !plain {
            return Err(unreadable(format!(
                "its image holds {}, which is not a plain path below its root",
                lossy(&record.path)
            )));
        }
        if record.path == dot_git {
            git_directory = record.kind == Kind::Directory;
            continue;
        }
        let Some(inside) = below(&record.path, &dot_git) else {
            if record.path.rsplit(|byte| *byte == b'/').next() == Some(b".git") {
                return Err(unreadable(format!(
                    "it holds another repository at {}",
                    lossy(&record.path)
                )));
            }
            continue;
        };
        if record.kind == Kind::Symlink {
            return Err(unreadable(format!(
                "{} is a symlink inside its .git",
                lossy(&record.path)
            )));
        }
        if inside == b"objects/info/alternates" && (record.kind != Kind::File || record.size > 0) {
            return Err(unreadable(format!(
                "{} borrows objects from another repository",
                lossy(&record.path)
            )));
        }
        if below(inside, b"objects/pack").is_some() {
            if let Some(stem) = record.path.strip_suffix(b".pack") {
                packs.push(stem);
            } else if let Some(stem) = record.path.strip_suffix(b".idx") {
                indexes.insert(stem);
            }
        }
        let bookkeeping = std::str::from_utf8(inside).is_ok_and(nested_git_bookkeeping);
        // Only the outermost entry is named: a directory, not each file below it.
        if !bookkeeping
            && !state
                .iter()
                .any(|outer| below(&record.path, outer).is_some())
        {
            state.push(&record.path);
        }
    }
    if !git_directory {
        return Err(unreadable("its .git is not a directory"));
    }
    if let Some(pack) = packs.iter().find(|stem| !indexes.contains(*stem)) {
        return Err(unreadable(format!(
            "{}.pack has no index, so Git reads none of the objects in it",
            lossy(pack)
        )));
    }
    if state.is_empty() {
        Ok(())
    } else {
        Err(NestedGap::GitState(
            state
                .into_iter()
                .map(|path| lossy(path).into_owned())
                .collect(),
        ))
    }
}

/// Whether `inside`, a path below the image's `.git`, is copied into the scratch repository.
fn read_by_git(inside: &[u8]) -> bool {
    let at_or_below = |directory: &[u8]| inside == directory || below(inside, directory).is_some();
    matches!(inside, b"HEAD" | b"packed-refs" | b"shallow")
        || at_or_below(b"refs")
        || (at_or_below(b"objects") && !at_or_below(b"objects/info"))
}

/// Mode and object of one path HEAD's tree holds.
struct Tracked {
    symlink: bool,
    executable: bool,
    object: String,
}

/// The scratch repository holding one image's objects and refs.
struct Repository {
    /// Its work tree, which stays empty; Git finds `.git` below it.
    root: PathBuf,
    /// The image's own `.git/config`, read as data only.
    image_config: PathBuf,
    /// An empty graft file for every query.
    grafts: PathBuf,
    /// An empty directory, the home directory of every Git command run here.
    home: PathBuf,
}

impl Repository {
    /// Copy the image's objects and refs below `scratch` and write a configuration of this
    /// module's own; the image's extensions must be ones this check reads.
    fn extract(scratch: &Path, image: &Path, root: &[u8]) -> Result<Self, NestedGap> {
        let repository = Self {
            root: scratch.join("repository"),
            image_config: scratch.join("image-config"),
            grafts: scratch.join("no-grafts"),
            home: scratch.join("home"),
        };
        let git_directory = repository.root.join(".git");
        let prepared = std::fs::create_dir_all(&git_directory)
            .and_then(|()| std::fs::create_dir(&repository.home))
            .and_then(|()| std::fs::write(&repository.grafts, b""));
        prepared.map_err(|error| unreadable(format!("no scratch repository: {error}")))?;
        let mut dot_git = root.to_vec();
        dot_git.extend_from_slice(b"/.git");
        copy_git_entries(image, &dot_git, &git_directory, &repository.image_config)
            .map_err(|error| unreadable(format!("{}: {error}", image.display())))?;

        let mut sha256 = false;
        for (key, value) in repository
            .image_settings("^extensions\\.")
            .map_err(unreadable)?
        {
            match (key.as_str(), value.as_str()) {
                ("extensions.objectformat", "sha1") | ("extensions.refstorage", "files") => {}
                ("extensions.objectformat", "sha256") => sha256 = true,
                _ => {
                    return Err(unreadable(format!(
                        "its configuration sets {key} = {value}, an extension this check does \
                         not read"
                    )));
                }
            }
        }
        let format = if sha256 {
            "[core]\n\trepositoryformatversion = 1\n\tbare = false\n[extensions]\n\tobjectformat \
             = sha256\n"
        } else {
            "[core]\n\trepositoryformatversion = 0\n\tbare = false\n"
        };
        // Without a user name Git would answer a Negotiate challenge with the session's own
        // ticket; this turns that off.
        let config = format!("{format}[http]\n\temptyAuth = false\n");
        std::fs::write(git_directory.join("config"), config)
            .map_err(|error| unreadable(format!("no scratch repository: {error}")))?;
        Ok(repository)
    }

    /// A `git` command run for nobody: see [`Access::Nobody`].
    fn git(&self) -> Command {
        self.access().git()
    }

    fn access(&self) -> Access<'_> {
        Access::Nobody { home: &self.home }
    }

    /// Settings of the image's own configuration whose key matches `pattern`, read as data: no
    /// include is followed and no command runs under that configuration. A missing file sets
    /// nothing.
    fn image_settings(&self, pattern: &str) -> Result<Vec<(String, String)>, String> {
        match std::fs::symlink_metadata(&self.image_config) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => return Err("its .git/config is not a regular file".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("its .git/config: {error}")),
        }
        let mut command = self.git();
        command
            .args(["config", "--file"])
            .arg(&self.image_config)
            .args(["--null", "--get-regexp", pattern]);
        let ended = process::run(&mut command, Input::Nothing, process::everything)
            .and_then(Ended::answered)
            .map_err(|refusal| format!("its .git/config was not read: {refusal}"))?;
        // Exit status 1 is Git's answer that no key matches.
        if ended.status.code() == Some(1) && ended.taken.is_empty() {
            return Ok(Vec::new());
        }
        if !ended.status.success() {
            return Err(format!(
                "its .git/config cannot be read: {}",
                String::from_utf8_lossy(&ended.errors).trim()
            ));
        }
        let mut settings = Vec::new();
        for entry in ended
            .taken
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
        {
            let entry = std::str::from_utf8(entry)
                .map_err(|_| "its .git/config holds a setting that is not UTF-8".to_owned())?;
            // A key without a value is printed without the separating newline.
            let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
            settings.push((key.to_owned(), value.to_owned()));
        }
        Ok(settings)
    }

    /// Give the scratch repository the remotes the image names, by their URLs alone.
    fn add_remotes(&self) -> Result<(), NestedGap> {
        let urls = self
            .image_settings("^remote\\..*\\.url$")
            .map_err(unreadable)?;
        if urls.is_empty() {
            return Err(NestedGap::NoRemote);
        }
        for (key, url) in &urls {
            let name = key
                .strip_prefix("remote.")
                .and_then(|rest| rest.strip_suffix(".url"))
                .unwrap_or(key);
            if remote_is_relative_path(url) {
                return Err(NestedGap::RemoteUnusable(format!(
                    "{name} is the relative path {url:?}, which names nothing once the tree is \
                     gone"
                )));
            }
            // Git refuses such a URL itself; here it would be read as an option.
            if url.starts_with('-') {
                return Err(NestedGap::RemoteUnusable(format!(
                    "{name} has the URL {url:?}, which begins with a dash"
                )));
            }
        }
        let config = self.root.join(".git/config");
        for (key, url) in urls {
            run(
                self.git()
                    .args(["config", "--file"])
                    .arg(&config)
                    .args(["--add", &key, &url]),
                None,
            )
            .map_err(|refusal| unreadable(format!("its remote {key}: {refusal}")))?;
        }
        Ok(())
    }

    /// Refuse a scratch repository Git does not read as the one at its own `.git`: from a
    /// `.git` Git does not take for a repository, Git would go on to answer for whatever
    /// repository lies above the scratch directory.
    fn require_read_by_git(&self) -> Result<(), NestedGap> {
        let not_read = || unreadable("Git does not read its .git as a repository");
        let reported = self
            .query(&["rev-parse", "--absolute-git-dir"], None)
            .map_err(|_| not_read())?;
        let reported = PathBuf::from(OsStr::from_bytes(reported.trim_ascii_end()));
        let expected = self.root.join(".git");
        match (
            std::fs::canonicalize(&reported),
            std::fs::canonicalize(&expected),
        ) {
            (Ok(reported), Ok(expected)) if reported == expected => Ok(()),
            _ => Err(not_read()),
        }
    }

    /// One Git query in the scratch repository, with replacement objects and grafts disabled.
    fn query(&self, args: &[&str], input: Option<Vec<u8>>) -> Result<Vec<u8>, String> {
        run(
            self.git()
                .arg("--no-replace-objects")
                .arg("-C")
                .arg(&self.root)
                .args(args)
                .env("GIT_GRAFT_FILE", &self.grafts),
            input,
        )
        .map_err(|refusal| refusal.to_string())
    }

    fn lines(&self, args: &[&str], input: Option<Vec<u8>>) -> Result<Vec<String>, String> {
        let output = String::from_utf8(self.query(args, input)?)
            .map_err(|_| format!("git {} did not answer in UTF-8", args[0]))?;
        Ok(output.lines().map(str::to_owned).collect())
    }

    /// The commit HEAD names.
    fn head(&self) -> Result<String, NestedGap> {
        self.lines(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], None)
            .ok()
            .and_then(|lines| lines.into_iter().next())
            .filter(|head| ProcessGit::validate_object_id(head).is_ok())
            .ok_or_else(|| unreadable("its HEAD names no commit"))
    }

    /// Every object HEAD or a ref names, with its type and the names pointing at it.
    fn named_objects(
        &self,
        head: &str,
    ) -> Result<BTreeMap<String, (String, Vec<String>)>, NestedGap> {
        let mut objects = BTreeMap::new();
        objects.insert(
            head.to_owned(),
            ("commit".to_owned(), vec!["HEAD".to_owned()]),
        );
        let refs = self
            .lines(
                &[
                    "for-each-ref",
                    "--format=%(objectname) %(objecttype) %(refname)",
                ],
                None,
            )
            .map_err(|error| unreadable(format!("its refs cannot be read: {error}")))?;
        for line in refs {
            let mut fields = line.splitn(3, ' ');
            let (Some(object), Some(kind), Some(name)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Err(unreadable(format!("its refs cannot be read: {line:?}")));
            };
            if ProcessGit::validate_object_id(object).is_err() {
                return Err(unreadable(format!("its refs cannot be read: {line:?}")));
            }
            objects
                .entry(object.to_owned())
                .or_insert_with(|| (kind.to_owned(), Vec::new()))
                .1
                .push(name.to_owned());
        }
        Ok(objects)
    }

    /// The working files of the image that are not exactly what `head`'s tree holds, and the
    /// tracked files the image lacks: the first of them relative to the tree root, and their
    /// number.
    ///
    /// Content is compared byte for byte with the blob, as no filter or line-ending conversion
    /// is applied; the mode by Git's own rule, the owner's execute bit. Directories hold no
    /// content of their own, and a submodule's commit is no file.
    fn working_differences(
        &self,
        head: &str,
        root: &[u8],
        listing: &[Record],
    ) -> Result<(Vec<String>, u64), String> {
        let mut tracked: BTreeMap<Vec<u8>, Tracked> = BTreeMap::new();
        let tree = self.query(&["ls-tree", "-r", "-z", "--full-tree", head], None)?;
        for entry in tree
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
        {
            let malformed = || format!("git ls-tree answered {:?}", lossy(entry));
            let tab = entry
                .iter()
                .position(|byte| *byte == b'\t')
                .ok_or_else(malformed)?;
            let fields = std::str::from_utf8(&entry[..tab]).map_err(|_| malformed())?;
            let mut fields = fields.split(' ');
            let (Some(mode), Some(kind), Some(object)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Err(malformed());
            };
            if kind != "blob" {
                continue;
            }
            tracked.insert(
                entry[tab + 1..].to_vec(),
                Tracked {
                    symlink: mode == "120000",
                    executable: mode == "100755",
                    object: object.to_owned(),
                },
            );
        }
        let blobs = self.blob_digests(tracked.values().map(|entry| entry.object.as_str()))?;

        let mut dot_git = root.to_vec();
        dot_git.extend_from_slice(b"/.git");
        let mut different: BTreeSet<Vec<u8>> = BTreeSet::new();
        for record in listing {
            let Some(relative) = below(&record.path, root) else {
                continue;
            };
            if record.kind == Kind::Directory
                || record.path == dot_git
                || below(&record.path, &dot_git).is_some()
            {
                continue;
            }
            let same = tracked.remove(relative).is_some_and(|entry| {
                let content = blobs.get(&entry.object).is_some_and(|(sha256, size)| {
                    record.sha256.as_deref() == Some(sha256.as_str()) && record.size == *size
                });
                let mode = match record.kind {
                    Kind::Symlink => entry.symlink,
                    Kind::File => !entry.symlink && (record.mode & 0o100 != 0) == entry.executable,
                    Kind::Directory => false,
                };
                content && mode
            });
            if !same {
                different.insert(record.path.clone());
            }
        }
        for missing in tracked.into_keys() {
            let mut path = root.to_vec();
            path.push(b'/');
            path.extend_from_slice(&missing);
            different.insert(path);
        }
        let total = different.len() as u64;
        let paths = different
            .iter()
            .take(NAMED)
            .map(|path| lossy(path).into_owned())
            .collect();
        Ok((paths, total))
    }

    /// SHA-256 and size of each blob in `objects`, streamed out of one `cat-file --batch`.
    fn blob_digests<'a>(
        &self,
        objects: impl Iterator<Item = &'a str>,
    ) -> Result<HashMap<String, (String, u64)>, String> {
        let objects = objects.collect::<BTreeSet<_>>();
        let mut digests = HashMap::with_capacity(objects.len());
        if objects.is_empty() {
            return Ok(digests);
        }
        let failed = |error: std::io::Error| format!("git cat-file --batch: {error}");
        let mut child = self
            .git()
            .arg("--no-replace-objects")
            .arg("-C")
            .arg(&self.root)
            .args(["cat-file", "--batch"])
            .env("GIT_GRAFT_FILE", &self.grafts)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(failed)?;
        // Git answers each line as it arrives: the ids are written beside the reader, so that
        // neither pipe fills.
        let mut stdin = child.stdin.take().expect("stdin was piped");
        let mut input = String::new();
        for object in &objects {
            input.push_str(object);
            input.push('\n');
        }
        let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
        let mut answers = std::io::BufReader::new(child.stdout.take().expect("stdout was piped"));
        let mut read_all = || -> Result<(), String> {
            let mut header = String::new();
            for object in &objects {
                header.clear();
                answers.read_line(&mut header).map_err(failed)?;
                let mut fields = header.trim_end().split(' ');
                let size = match (fields.next(), fields.next(), fields.next()) {
                    (Some(id), Some("blob"), Some(size)) if id == *object => size.parse::<u64>(),
                    _ => return Err(format!("git cat-file answered {header:?} for {object}")),
                }
                .map_err(|_| format!("git cat-file answered {header:?} for {object}"))?;
                let (sha256, read) = hash_reader((&mut answers).take(size)).map_err(failed)?;
                let mut newline = [0u8; 1];
                answers.read_exact(&mut newline).map_err(failed)?;
                if read != size || newline != *b"\n" {
                    return Err(format!("git cat-file ended inside {object}"));
                }
                digests.insert((*object).to_owned(), (sha256, size));
            }
            Ok(())
        };
        let read = read_all();
        drop(answers);
        let status = child.wait().map_err(failed)?;
        let written = writer
            .join()
            .map_err(|_| "git cat-file --batch: the writer panicked".to_owned())?;
        read?;
        written.map_err(failed)?;
        if !status.success() {
            return Err(format!("git cat-file --batch: {status}"));
        }
        Ok(digests)
    }

    /// One object, and the number of objects, that the store holds and nothing in `named`
    /// reaches.
    fn unreachable_objects<'a>(
        &self,
        named: impl Iterator<Item = &'a String>,
    ) -> Result<Option<(String, u64)>, String> {
        let stored = self.lines(
            &[
                "cat-file",
                "--batch-all-objects",
                "--batch-check=%(objectname)",
            ],
            None,
        )?;
        let mut tips = String::new();
        for object in named {
            tips.push_str(object);
            tips.push('\n');
        }
        let reached = self.lines(
            &["rev-list", "--objects", "--no-object-names", "--stdin"],
            Some(tips.into_bytes()),
        )?;
        let reached = reached.iter().map(String::as_str).collect::<HashSet<_>>();
        let mut unreached = stored
            .iter()
            .filter(|object| !reached.contains(object.as_str()));
        Ok(unreached
            .next()
            .cloned()
            .map(|first| (first, 1 + unreached.count() as u64)))
    }

    /// Refuse unless a ref a remote freshly advertises holds every object in `objects`: a
    /// commit by ancestry, any other object by being the advertised one itself.
    ///
    /// Each commit no advertised tip is itself gets the removal proof's own observation,
    /// which fetches the advertised refs when none present holds it. Within this one image a
    /// remote's advertisement is read once, and again only after such a fetch. A remote that
    /// does not answer nobody is [`NestedGap::RemoteUnavailable`].
    fn require_on_remote(
        &self,
        head: &str,
        objects: &BTreeMap<String, (String, Vec<String>)>,
    ) -> Result<(), NestedGap> {
        let unavailable = |refusal: b10x_worktree_domain::Refusal| match refusal.code.as_str() {
            "remote-advertisement-failed" | "remote-refresh-failed" => {
                NestedGap::RemoteUnavailable(refusal.to_string())
            }
            _ => unreadable(refusal.to_string()),
        };
        let access = self.access();
        let shared = SharedAdvertisements::new(Some(BTreeMap::new()));
        let (holding_head, mut tips) =
            ProcessGit::observe_recovery(access, Some(&shared), &self.root, head)
                .map_err(unavailable)?;
        let advertised_commits = |tips: &crate::AdvertisedTips| {
            ProcessGit::present_commits(access, &self.root, tips.keys())
                .map(|present| present.into_values().collect::<BTreeSet<_>>())
                .map_err(unavailable)
        };
        let mut advertised = advertised_commits(&tips)?;
        let mut on_remote = BTreeSet::new();
        if !holding_head.is_empty() {
            on_remote.insert(head);
        }
        for (object, (kind, _)) in objects {
            if kind != "commit" || object == head {
                continue;
            }
            if advertised.contains(object) {
                on_remote.insert(object.as_str());
                continue;
            }
            let (holding, observed) =
                ProcessGit::observe_recovery(access, Some(&shared), &self.root, object)
                    .map_err(unavailable)?;
            if !holding.is_empty() {
                on_remote.insert(object.as_str());
            }
            if observed != tips {
                tips = observed;
                advertised = advertised_commits(&tips)?;
            }
        }
        let mut missing = Vec::new();
        for (object, (kind, names)) in objects {
            let proven = if kind == "commit" {
                on_remote.contains(object.as_str())
            } else {
                tips.contains_key(object)
            };
            if !proven {
                missing.push((object.clone(), names.clone()));
            }
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(NestedGap::NotOnRemote(missing))
        }
    }
}

/// Copy the entries of `image` below `dot_git` that [`read_by_git`] names into `git_directory`,
/// and the repository's own `config` to `config`. Only regular files and directories are
/// written, each once, and never through a link.
fn copy_git_entries(
    image: &Path,
    dot_git: &[u8],
    git_directory: &Path,
    config: &Path,
) -> std::io::Result<()> {
    let file = std::fs::File::open(image)?;
    let mut archive = tar::Archive::new(std::io::BufReader::new(file));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let mut path = entry.path_bytes().into_owned();
        let directory = entry.header().entry_type() == tar::EntryType::Directory;
        if directory && path.len() > 1 && path.ends_with(b"/") {
            path.pop();
        }
        let Some(inside) = below(&path, dot_git) else {
            continue;
        };
        let target = if inside == b"config" {
            config.to_path_buf()
        } else if read_by_git(inside) {
            git_directory.join(OsStr::from_bytes(inside))
        } else {
            continue;
        };
        if directory {
            std::fs::create_dir_all(&target)?;
        } else if entry.header().entry_type() == tar::EntryType::Regular {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut copy = std::fs::File::create_new(&target)?;
            std::io::copy(&mut entry, &mut copy)?;
        }
    }
    Ok(())
}
