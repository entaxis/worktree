//! `prune-archives` removes an archive that images a nested repository only when a remote that
//! repository names holds all of it: every ref and HEAD by ancestry of a freshly advertised ref,
//! every object reachable from those refs, and working files that are exactly HEAD's. Anything
//! else keeps the archive, and the reason names what no remote holds. The remote is asked
//! without the user's Git configuration and without any credential of an account.
#![cfg(unix)]

use serde_json::Value;
use std::cell::RefCell;
use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(path)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "maintenance.auto=false",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} in {}: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim_end().into()
}

fn write(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// File names directly in `dir`, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// One repository with a bare remote under an activated profile, and a second bare repository,
/// the upstream, that nested clones are taken from.
struct Fixture {
    root: tempfile::TempDir,
    repository: PathBuf,
    /// What the commands run from now on get in their environment, over the fixture's own.
    environment: RefCell<Vec<(&'static str, OsString)>>,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let repository = workspace.join("alpha");
        std::fs::create_dir_all(&repository).unwrap();
        git(&repository, &["init", "--quiet"]);
        write(&repository.join("source"), "original\n");
        write(&repository.join(".gitignore"), "evidence/\n");
        git(&repository, &["add", "."]);
        git(&repository, &["commit", "--quiet", "-m", "fixture"]);
        let remote = root.path().join("alpha.git");
        git(
            root.path(),
            &[
                "clone",
                "--quiet",
                "--bare",
                repository.to_str().unwrap(),
                remote.to_str().unwrap(),
            ],
        );
        git(
            &repository,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git(&repository, &["fetch", "--quiet", "origin"]);

        let source = root.path().join("upstream-source");
        std::fs::create_dir_all(&source).unwrap();
        git(&source, &["init", "--quiet"]);
        write(&source.join("lib.txt"), "one\n");
        write(&source.join("bin/run.sh"), "#!/bin/sh\n");
        write(&source.join(".gitignore"), "*.log\n");
        std::fs::set_permissions(
            source.join("bin/run.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        std::os::unix::fs::symlink("lib.txt", source.join("link")).unwrap();
        git(&source, &["add", "."]);
        git(&source, &["commit", "--quiet", "-m", "first"]);
        git(&source, &["tag", "-a", "v1", "-m", "first release"]);
        write(&source.join("lib.txt"), "two\n");
        git(&source, &["commit", "--quiet", "-am", "second"]);
        let upstream = root.path().join("upstream.git");
        git(
            root.path(),
            &[
                "clone",
                "--quiet",
                "--bare",
                source.to_str().unwrap(),
                upstream.to_str().unwrap(),
            ],
        );

        let profile = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../profiles/default.toml");
        let fixture = Self {
            root,
            repository,
            environment: RefCell::default(),
        };
        fixture.ok(&[
            "activate",
            "--profile",
            profile.to_str().unwrap(),
            "--workspace",
            workspace.to_str().unwrap(),
        ]);
        fixture
    }

    fn upstream(&self) -> PathBuf {
        self.root.path().join("upstream.git")
    }

    /// Commit one more change upstream, so that its `main` is ahead of every earlier clone.
    fn advance_upstream(&self) {
        let source = self.root.path().join("upstream-source");
        write(&source.join("lib.txt"), "three\n");
        git(&source, &["commit", "--quiet", "-am", "third"]);
        git(
            &source,
            &["push", "--quiet", self.upstream().to_str().unwrap(), "main"],
        );
    }

    fn command(&self, args: &[&str]) -> Command {
        let outside = self.root.path().join("elsewhere");
        std::fs::create_dir_all(&outside).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_worktree"));
        command
            .args(args)
            .current_dir(outside)
            .env("XDG_CONFIG_HOME", self.root.path().join("config"))
            .env("XDG_STATE_HOME", self.root.path().join("state"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            // A build machine's own guard would answer before the account's programs.
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS")
            .envs(self.environment.borrow().iter().cloned());
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut json = vec!["--json"];
        json.extend_from_slice(args);
        self.command(&json).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> Value {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    /// A managed tree whose one commit its remote holds; `evidence/` is ignored in it.
    fn tree(&self, id: &str) -> PathBuf {
        let created = self.ok(&[
            "create",
            "--repo",
            self.repository.to_str().unwrap(),
            "--id",
            id,
            "--purpose",
            "prune nested archives",
        ]);
        let tree = PathBuf::from(created["evidence"]["path"].as_str().unwrap());
        write(&tree.join("work.txt"), &format!("{id}\n"));
        git(&tree, &["add", "work.txt"]);
        git(&tree, &["commit", "--quiet", "-m", id]);
        let target = format!("HEAD:refs/heads/{id}");
        git(&tree, &["push", "--quiet", "origin", &target]);
        tree
    }

    /// Clone the upstream into the tree's ignored `evidence/dep`; returns the clone.
    fn clone_into(&self, tree: &Path, extra: &[&str]) -> PathBuf {
        let nested = tree.join("evidence/dep");
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        let url = format!("file://{}", self.upstream().display());
        let mut args = vec!["clone", "--quiet", "--no-local"];
        args.extend_from_slice(extra);
        args.extend_from_slice(&[&url, nested.to_str().unwrap()]);
        git(tree, &args);
        nested
    }

    /// A tree holding a fresh clone of the upstream.
    fn tree_with_clone(&self, id: &str) -> (PathBuf, PathBuf) {
        let tree = self.tree(id);
        let nested = self.clone_into(&tree, &[]);
        (tree, nested)
    }

    /// Archive the tree, then finish it and remove it with `gc --apply`; returns the archive.
    fn retire(&self, id: &str, tree: &Path) -> PathBuf {
        let archive = PathBuf::from(
            self.ok(&["archive", id])["archive"]["path"]
                .as_str()
                .unwrap(),
        );
        assert!(archive.join("nested-1.tar").is_file());
        self.ok(&["finish", id]);
        let report = self.ok(&[
            "gc",
            "--repo",
            self.repository.to_str().unwrap(),
            "--apply",
            "--id",
            id,
        ]);
        assert!(report["assessments"][0]["evidence"].is_object(), "{report}");
        assert!(!tree.exists(), "{}", tree.display());
        archive
    }

    fn prune(&self, extra: &[&str]) -> Output {
        let mut args = vec![
            "prune-archives",
            "--repo",
            self.repository.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        self.run(&args)
    }

    /// The dry-run assessment of the archive directory `id`.
    fn assessment(&self, id: &str) -> Value {
        let output = self.prune(&["--id", id]);
        assert!(output.status.success(), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["archives"].as_array().unwrap().len(), 1, "{report}");
        report["archives"][0].clone()
    }

    /// The archive is assessed removable, and `--apply --id` deletes it whole.
    fn is_removed(&self, id: &str, archive: &Path) {
        let item = self.assessment(id);
        assert_eq!(item["verdict"], "removable", "{item}");
        assert!(archive.join("nested-1.tar").is_file());
        let output = self.prune(&["--apply", "--id", id]);
        assert!(output.status.success(), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["archives"][0]["removed"], true, "{report}");
        assert!(!archive.exists());
    }

    /// The archive is refused as `NestedRepositories` with a reason holding every one of
    /// `named`, in a dry-run and under `--apply --id`, and keeps every file.
    fn is_kept(&self, id: &str, archive: &Path, named: &[&str]) {
        let before = names(archive);
        let item = self.assessment(id);
        assert_eq!(item["verdict"], "nested-repositories", "{item}");
        let reason = item["reason"].as_str().unwrap();
        for part in named {
            assert!(reason.contains(part), "{part:?} is not in {reason:?}");
        }
        let output = self.prune(&["--apply", "--id", id]);
        assert!(!output.status.success(), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            report["archives"][0]["verdict"], "nested-repositories",
            "{report}"
        );
        assert_eq!(report["archives"][0]["removed"], false, "{report}");
        assert_eq!(names(archive), before);
    }
}

#[test]
fn a_nested_clone_its_remote_holds_is_removable_and_removed() {
    let fixture = Fixture::new();
    let (tree, nested) = fixture.tree_with_clone("held");
    // The clone holds a branch, its remote-tracking refs and the annotated tag the remote
    // advertises, and nothing else.
    assert_eq!(git(&nested, &["cat-file", "-t", "refs/tags/v1"]), "tag");
    let archive = fixture.retire("held", &tree);

    let item = fixture.assessment("held");
    assert_eq!(item["verdict"], "removable", "{item}");
    assert!(
        item["reason"].as_str().unwrap().contains("nested"),
        "{item}"
    );
    fixture.is_removed("held", &archive);
}

#[test]
fn a_remote_that_moved_on_still_holds_the_nested_commit() {
    let fixture = Fixture::new();
    let (tree, _) = fixture.tree_with_clone("behind");
    let archive = fixture.retire("behind", &tree);
    // No ref the remote advertises now is in the image: the proof has to fetch.
    fixture.advance_upstream();

    fixture.is_removed("behind", &archive);
}

#[test]
fn a_shallow_nested_checkout_is_removable_when_an_advertised_ref_holds_its_commit() {
    let fixture = Fixture::new();
    let tree = fixture.tree("shallow");
    let nested = fixture.clone_into(&tree, &["--depth", "1"]);
    assert!(nested.join(".git/shallow").is_file());
    let archive = fixture.retire("shallow", &tree);
    fixture.advance_upstream();

    fixture.is_removed("shallow", &archive);
}

#[test]
fn a_ref_behind_its_advertised_branch_is_held_once_that_branch_is_fetched() {
    let fixture = Fixture::new();
    let source = fixture.root.path().join("upstream-source");
    let upstream = fixture.upstream();
    let side = |contents: &str| {
        git(&source, &["switch", "--quiet", "side"]);
        write(&source.join("side.txt"), contents);
        git(&source, &["add", "side.txt"]);
        git(&source, &["commit", "--quiet", "-m", contents.trim_end()]);
        git(
            &source,
            &["push", "--quiet", upstream.to_str().unwrap(), "side"],
        );
        git(&source, &["switch", "--quiet", "main"]);
    };
    git(&source, &["branch", "side", "v1"]);
    side("side one\n");
    let (tree, nested) = fixture.tree_with_clone("side");
    let tracked = git(&nested, &["rev-parse", "refs/remotes/origin/side"]);
    let archive = fixture.retire("side", &tree);
    // An advertised ref in the image holds HEAD, so nothing is fetched for it; the image's
    // `origin/side` is an ancestor only of a commit the image does not have.
    side("side two\n");
    assert_ne!(git(&upstream, &["rev-parse", "refs/heads/side"]), tracked);

    fixture.is_removed("side", &archive);
}

#[test]
fn a_nested_commit_no_remote_holds_is_refused_and_named() {
    let fixture = Fixture::new();
    let (tree, nested) = fixture.tree_with_clone("local-commit");
    write(&nested.join("lib.txt"), "local work\n");
    git(&nested, &["commit", "--quiet", "-am", "local work"]);
    let commit = git(&nested, &["rev-parse", "HEAD"]);
    let archive = fixture.retire("local-commit", &tree);

    fixture.is_kept(
        "local-commit",
        &archive,
        &["evidence/dep", &commit, "refs/heads/main"],
    );
}

#[test]
fn nested_uncommitted_changes_are_refused() {
    let fixture = Fixture::new();
    let (tree, nested) = fixture.tree_with_clone("edited");
    write(&nested.join("lib.txt"), "edited, never committed\n");
    let edited = fixture.retire("edited", &tree);
    fixture.is_kept("edited", &edited, &["evidence/dep/lib.txt"]);

    let (tree, nested) = fixture.tree_with_clone("deleted");
    std::fs::remove_file(nested.join("link")).unwrap();
    let deleted = fixture.retire("deleted", &tree);
    fixture.is_kept("deleted", &deleted, &["evidence/dep/link"]);

    let (tree, nested) = fixture.tree_with_clone("mode");
    std::fs::set_permissions(
        nested.join("lib.txt"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let mode = fixture.retire("mode", &tree);
    fixture.is_kept("mode", &mode, &["evidence/dep/lib.txt"]);
}

#[test]
fn nested_untracked_and_ignored_files_are_refused() {
    let fixture = Fixture::new();
    let (tree, nested) = fixture.tree_with_clone("untracked");
    write(&nested.join("notes/new.txt"), "never added\n");
    let untracked = fixture.retire("untracked", &tree);
    fixture.is_kept("untracked", &untracked, &["evidence/dep/notes/new.txt"]);

    // The clone's own `.gitignore` hides the file from its status; it is content all the same.
    let (tree, nested) = fixture.tree_with_clone("ignored");
    write(&nested.join("run.log"), "only copy\n");
    assert_eq!(git(&nested, &["status", "--porcelain"]), "");
    let ignored = fixture.retire("ignored", &tree);
    fixture.is_kept("ignored", &ignored, &["evidence/dep/run.log"]);
}

#[test]
fn a_nested_repository_without_a_remote_is_refused() {
    let fixture = Fixture::new();
    let tree = fixture.tree("no-remote");
    let nested = tree.join("evidence/dep");
    std::fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init", "--quiet"]);
    write(&nested.join("a.txt"), "one\n");
    git(&nested, &["add", "."]);
    git(&nested, &["commit", "--quiet", "-m", "nested"]);
    let archive = fixture.retire("no-remote", &tree);

    fixture.is_kept("no-remote", &archive, &["evidence/dep", "names no remote"]);
}

#[test]
fn a_nested_stash_a_local_branch_and_a_local_tag_are_refused_and_named() {
    let fixture = Fixture::new();
    let (tree, nested) = fixture.tree_with_clone("stash");
    write(&nested.join("lib.txt"), "stashed\n");
    git(&nested, &["stash", "--quiet"]);
    assert_eq!(git(&nested, &["status", "--porcelain"]), "");
    let stash = git(&nested, &["rev-parse", "refs/stash"]);
    let archive = fixture.retire("stash", &tree);
    fixture.is_kept("stash", &archive, &["refs/stash", &stash]);

    // HEAD is back on the commit the remote holds; the branch beside it is not.
    let (tree, nested) = fixture.tree_with_clone("branch");
    git(&nested, &["switch", "--quiet", "-c", "topic"]);
    write(&nested.join("lib.txt"), "topic\n");
    git(&nested, &["commit", "--quiet", "-am", "topic"]);
    let topic = git(&nested, &["rev-parse", "HEAD"]);
    git(&nested, &["switch", "--quiet", "main"]);
    let archive = fixture.retire("branch", &tree);
    fixture.is_kept("branch", &archive, &["refs/heads/topic", &topic]);

    // An annotated tag of a commit the remote holds is still an object only the image has.
    let (tree, nested) = fixture.tree_with_clone("tag");
    git(&nested, &["tag", "-a", "local", "-m", "local tag"]);
    let tag = git(&nested, &["rev-parse", "refs/tags/local"]);
    let archive = fixture.retire("tag", &tree);
    fixture.is_kept("tag", &archive, &["refs/tags/local", &tag]);
}

#[test]
fn nested_objects_no_ref_reaches_are_refused() {
    let fixture = Fixture::new();
    // A commit dropped by a reset: only the reflog and ORIG_HEAD name it.
    let (tree, nested) = fixture.tree_with_clone("reset");
    write(&nested.join("lib.txt"), "dropped\n");
    git(&nested, &["commit", "--quiet", "-am", "dropped"]);
    git(&nested, &["reset", "--quiet", "--hard", "HEAD~1"]);
    let archive = fixture.retire("reset", &tree);
    fixture.is_kept("reset", &archive, &["evidence/dep", "no ref"]);

    // Content that was staged and then removed from the working files and the index.
    let (tree, nested) = fixture.tree_with_clone("staged");
    write(&nested.join("draft.txt"), "staged once\n");
    git(&nested, &["add", "draft.txt"]);
    git(&nested, &["rm", "--quiet", "--cached", "draft.txt"]);
    std::fs::remove_file(nested.join("draft.txt")).unwrap();
    let archive = fixture.retire("staged", &tree);
    fixture.is_kept("staged", &archive, &["evidence/dep", "no ref"]);
}

#[test]
fn nested_git_state_a_clone_does_not_make_is_refused() {
    let fixture = Fixture::new();
    let (tree, nested) = fixture.tree_with_clone("hook");
    write(&nested.join(".git/hooks/pre-commit"), "#!/bin/sh\nexit 0\n");
    let archive = fixture.retire("hook", &tree);
    fixture.is_kept("hook", &archive, &["evidence/dep/.git/hooks/pre-commit"]);

    // A merge in progress, and a file Git does not write: each named once, by its outermost
    // entry.
    let (tree, nested) = fixture.tree_with_clone("merging");
    let head = git(&nested, &["rev-parse", "HEAD"]);
    write(&nested.join(".git/MERGE_HEAD"), &format!("{head}\n"));
    write(
        &nested.join(".git/notes/plan.txt"),
        "kept beside the objects\n",
    );
    let archive = fixture.retire("merging", &tree);
    fixture.is_kept(
        "merging",
        &archive,
        &["evidence/dep/.git/MERGE_HEAD", "evidence/dep/.git/notes"],
    );
    let reason = fixture.assessment("merging")["reason"].to_string();
    assert!(!reason.contains("plan.txt"), "{reason}");

    // What Git leaves behind after a commit the remote holds is nobody's work.
    let (tree, nested) = fixture.tree_with_clone("pushed");
    write(&nested.join("lib.txt"), "pushed work\n");
    git(&nested, &["commit", "--quiet", "-am", "pushed work"]);
    git(
        &nested,
        &["push", "--quiet", "origin", "HEAD:refs/heads/work"],
    );
    assert!(nested.join(".git/COMMIT_EDITMSG").is_file());
    let archive = fixture.retire("pushed", &tree);
    fixture.is_removed("pushed", &archive);
}

#[test]
fn bytes_in_the_nested_object_store_that_git_lists_no_object_for_are_refused() {
    let fixture = Fixture::new();
    let pack_file = |nested: &Path, extension: &str| {
        std::fs::read_dir(nested.join(".git/objects/pack"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|found| found == extension))
            .unwrap()
    };
    // A pack whose index is gone: Git reads no object from it, so nothing in it is compared.
    let (tree, nested) = fixture.tree_with_clone("unindexed");
    std::fs::remove_file(pack_file(&nested, "idx")).unwrap();
    let archive = fixture.retire("unindexed", &tree);
    fixture.is_kept(
        "unindexed",
        &archive,
        &["evidence/dep", ".pack has no index"],
    );

    // What an interrupted write left beside the packs.
    let (tree, nested) = fixture.tree_with_clone("interrupted");
    write(
        &nested.join(".git/objects/pack/tmp_pack_Ab12Cd"),
        "half a pack\n",
    );
    let archive = fixture.retire("interrupted", &tree);
    fixture.is_kept(
        "interrupted",
        &archive,
        &["evidence/dep/.git/objects/pack/tmp_pack_Ab12Cd"],
    );
}

#[test]
fn a_repository_inside_the_nested_repository_is_refused() {
    let fixture = Fixture::new();
    let (tree, nested) = fixture.tree_with_clone("inner");
    let inner = nested.join("vendor/inner");
    std::fs::create_dir_all(&inner).unwrap();
    git(&inner, &["init", "--quiet"]);
    write(&inner.join("a.txt"), "one\n");
    git(&inner, &["add", "."]);
    git(&inner, &["commit", "--quiet", "-m", "inner"]);
    let archive = fixture.retire("inner", &tree);
    assert_eq!(names(&archive), ["manifest.json", "nested-1.tar"]);

    fixture.is_kept("inner", &archive, &["evidence/dep/vendor/inner/.git"]);
}

#[test]
fn a_nested_remote_that_cannot_be_asked_is_refused() {
    let fixture = Fixture::new();
    let (tree, nested) = fixture.tree_with_clone("gone");
    let gone = fixture.root.path().join("gone.git");
    git(
        &nested,
        &["remote", "set-url", "origin", gone.to_str().unwrap()],
    );
    let archive = fixture.retire("gone", &tree);
    fixture.is_kept("gone", &archive, &["evidence/dep", "origin"]);

    // A relative path named the remote from inside the tree, which is gone.
    let (tree, nested) = fixture.tree_with_clone("relative");
    git(
        &nested,
        &["remote", "set-url", "origin", "../../../upstream.git"],
    );
    let archive = fixture.retire("relative", &tree);
    fixture.is_kept(
        "relative",
        &archive,
        &["evidence/dep", "origin", "relative path"],
    );
}

#[test]
fn replacement_refs_and_grafts_never_prove_a_nested_commit_held() {
    let fixture = Fixture::new();
    // The local commit is replaced by the commit the remote holds: with replacements read, Git
    // would report it an ancestor of the advertised branch.
    let (tree, nested) = fixture.tree_with_clone("replaced");
    let held = git(&nested, &["rev-parse", "HEAD"]);
    write(&nested.join("lib.txt"), "local work\n");
    git(&nested, &["commit", "--quiet", "-am", "local work"]);
    let local = git(&nested, &["rev-parse", "HEAD"]);
    git(&nested, &["replace", &local, &held]);
    let archive = fixture.retire("replaced", &tree);
    fixture.is_kept("replaced", &archive, &["evidence/dep", &local]);

    let (tree, nested) = fixture.tree_with_clone("grafted");
    write(&nested.join(".git/info/grafts"), "");
    let archive = fixture.retire("grafted", &tree);
    fixture.is_kept("grafted", &archive, &["evidence/dep/.git/info/grafts"]);
}

#[test]
fn an_image_that_is_not_the_recorded_one_is_refused() {
    let fixture = Fixture::new();
    let (tree, _) = fixture.tree_with_clone("changed");
    let archive = fixture.retire("changed", &tree);
    let image = archive.join("nested-1.tar");
    let mut bytes = std::fs::read(&image).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&image, bytes).unwrap();

    fixture.is_kept("changed", &archive, &["evidence/dep", "nested-1.tar"]);
}

#[test]
fn one_image_no_remote_holds_keeps_an_archive_of_several() {
    let fixture = Fixture::new();
    let (tree, _) = fixture.tree_with_clone("several");
    let second = tree.join("evidence/fixture");
    std::fs::create_dir_all(&second).unwrap();
    git(&second, &["init", "--quiet"]);
    write(&second.join("a.txt"), "one\n");
    git(&second, &["add", "."]);
    git(&second, &["commit", "--quiet", "-m", "fixture"]);
    let archive = fixture.retire("several", &tree);
    assert!(archive.join("nested-2.tar").is_file());

    fixture.is_kept(
        "several",
        &archive,
        &["evidence/fixture", "names no remote"],
    );
}

/// What `prune-archives` says of a remote it could not read as nobody.
const NOT_WITHOUT_AN_ACCOUNT: &str = "could not be asked without account credentials";

/// One way an account's credentials reach Git on a machine.
#[derive(Clone, Copy, Debug)]
enum Means {
    /// A credential helper in the user's global configuration.
    GlobalHelper,
    /// A credential helper in configuration handed over in the environment.
    EnvironmentHelper,
    /// A credential helper in the configuration a calling `git -c` hands on.
    ParametersHelper,
    /// The program Git asks for a password.
    Askpass,
    /// The program Git asks when it has no other.
    SshAskpass,
    /// The home directory's `.netrc`.
    Netrc,
    /// The ssh client, with the keys it finds.
    Ssh,
}

/// An account on this machine: programs that record that they ran, a `.netrc` for the loopback
/// address, and the environment that hands one of them to Git.
struct Account {
    directory: PathBuf,
}

impl Account {
    fn new(directory: PathBuf) -> Self {
        let account = Self { directory };
        for (program, answer) in [
            ("helper", "echo username=account\necho password=secret"),
            ("askpass", "echo secret"),
            ("ssh", "exit 255"),
        ] {
            let path = account.directory.join(program);
            let ran = account.directory.join(format!("{program}-ran"));
            write(
                &path,
                &format!("#!/bin/sh\n: > '{}'\n{answer}\n", ran.display()),
            );
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let netrc = account.directory.join("home/.netrc");
        write(&netrc, "machine 127.0.0.1 login account password secret\n");
        std::fs::set_permissions(&netrc, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::create_dir_all(account.directory.join("nobody")).unwrap();
        let helper = account.directory.join("helper");
        git(
            &account.directory,
            &[
                "config",
                "--file",
                "gitconfig",
                "credential.helper",
                helper.to_str().unwrap(),
            ],
        );
        account
    }

    /// The environment that hands Git this account by `means`.
    fn environment(&self, means: Means) -> Vec<(&'static str, OsString)> {
        let file = |name: &str| self.directory.join(name).into_os_string();
        match means {
            Means::GlobalHelper => vec![("GIT_CONFIG_GLOBAL", file("gitconfig"))],
            Means::EnvironmentHelper => vec![
                ("GIT_CONFIG_COUNT", "1".into()),
                ("GIT_CONFIG_KEY_0", "credential.helper".into()),
                ("GIT_CONFIG_VALUE_0", file("helper")),
            ],
            Means::ParametersHelper => {
                let mut parameters = OsString::from("'credential.helper=");
                parameters.push(file("helper"));
                parameters.push("'");
                vec![("GIT_CONFIG_PARAMETERS", parameters)]
            }
            Means::Askpass => vec![("GIT_ASKPASS", file("askpass"))],
            Means::SshAskpass => vec![("SSH_ASKPASS", file("askpass"))],
            Means::Netrc => vec![("HOME", file("home"))],
            Means::Ssh => vec![("GIT_SSH_COMMAND", file("ssh"))],
        }
    }

    /// Whether Git itself, handed this account by `means` and nothing else, reads `url`.
    fn git_reads(&self, means: Means, url: &str) -> bool {
        Command::new("git")
            .args(["ls-remote", "--refs", "--", url])
            .current_dir(&self.directory)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("HOME", self.directory.join("nobody"))
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS")
            .env_remove("GIT_SSH_COMMAND")
            .env_remove("NETRC")
            .envs(self.environment(means))
            .output()
            .unwrap()
            .status
            .success()
    }

    /// The programs of this account that ran since the last call.
    fn ran(&self) -> Vec<&'static str> {
        let mut ran = Vec::new();
        for program in ["helper", "askpass", "ssh"] {
            let marker = self.directory.join(format!("{program}-ran"));
            if marker.exists() {
                std::fs::remove_file(marker).unwrap();
                ran.push(program);
            }
        }
        ran
    }
}

/// A loopback HTTP server that answers every request with a Basic challenge and records
/// whether the request carried credentials.
struct Challenger {
    address: std::net::SocketAddr,
    credentials: Arc<Mutex<Vec<bool>>>,
}

impl Challenger {
    fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let credentials = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&credentials);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                    .unwrap();
                let mut head = Vec::new();
                let mut byte = [0_u8];
                while !head.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
                seen.lock()
                    .unwrap()
                    .push(head.contains("\r\nauthorization:"));
                let _ = stream.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"nested\"\r\n\
                      Content-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        Self {
            address,
            credentials,
        }
    }

    /// For each request since the last call, whether it carried credentials.
    fn requests(&self) -> Vec<bool> {
        std::mem::take(&mut *self.credentials.lock().unwrap())
    }
}

#[test]
fn a_nested_remote_is_asked_without_any_credential_of_the_account() {
    let fixture = Fixture::new();
    let server = Challenger::start();
    let (tree, nested) = fixture.tree_with_clone("private");
    let url = format!("http://{}/upstream.git", server.address);
    git(&nested, &["remote", "set-url", "origin", &url]);
    let archive = fixture.retire("private", &tree);
    let account = Account::new(fixture.root.path().join("account"));

    // Every way in which the account took part in an assessment.
    let mut used = Vec::new();
    for means in [
        Means::GlobalHelper,
        Means::EnvironmentHelper,
        Means::ParametersHelper,
        Means::Askpass,
        Means::SshAskpass,
        Means::Netrc,
    ] {
        // Git itself answers the challenge with what this account hands it.
        assert!(!account.git_reads(means, &url), "{means:?}");
        let (ran, requests) = (account.ran(), server.requests());
        assert!(
            !ran.is_empty() || requests.contains(&true),
            "{means:?} hands Git nothing"
        );

        fixture.environment.replace(account.environment(means));
        let item = fixture.assessment("private");
        let ran = account.ran();
        let requests = server.requests();
        assert!(!requests.is_empty(), "{means:?}: the remote was not asked");
        if !ran.is_empty() || requests.contains(&true) {
            used.push(format!("{means:?} ran {ran:?} and sent {requests:?}"));
        }
        assert_eq!(item["verdict"], "nested-repositories", "{means:?}: {item}");
        let reason = item["reason"].as_str().unwrap();
        if !reason.contains(NOT_WITHOUT_AN_ACCOUNT) {
            used.push(format!("{means:?} is refused with {reason:?}"));
        }
    }
    assert_eq!(used, Vec::<String>::new());
    fixture.environment.take();
    fixture.is_kept(
        "private",
        &archive,
        &["evidence/dep", "origin", NOT_WITHOUT_AN_ACCOUNT],
    );
}

#[test]
fn a_nested_remote_over_ssh_is_refused_and_ssh_never_runs() {
    let fixture = Fixture::new();
    let (tree, nested) = fixture.tree_with_clone("keyed");
    let url = "ssh://git@127.0.0.1/upstream.git";
    git(&nested, &["remote", "set-url", "origin", url]);
    let archive = fixture.retire("keyed", &tree);
    let account = Account::new(fixture.root.path().join("account"));

    // Git itself starts the ssh client, which authenticates with the account's keys.
    assert!(!account.git_reads(Means::Ssh, url));
    assert_eq!(account.ran(), ["ssh"]);

    fixture.environment.replace(account.environment(Means::Ssh));
    fixture.assessment("keyed");
    assert_eq!(account.ran(), Vec::<&str>::new());
    fixture.is_kept(
        "keyed",
        &archive,
        &["evidence/dep", "origin", NOT_WITHOUT_AN_ACCOUNT],
    );
    assert_eq!(account.ran(), Vec::<&str>::new());
}

#[test]
fn the_users_git_configuration_does_not_reach_a_nested_remote() {
    let fixture = Fixture::new();
    // In the user's own Git this rewrite sends the nested repository's remote nowhere. The
    // tree's own remote is a plain path the rewrite does not match.
    let rewrite = fixture.root.path().join("gitconfig");
    let nested_remotes = format!("file://{}/", fixture.root.path().display());
    git(
        fixture.root.path(),
        &[
            "config",
            "--file",
            rewrite.to_str().unwrap(),
            "url.file:///nowhere/.insteadOf",
            &nested_remotes,
        ],
    );
    let as_global = vec![("GIT_CONFIG_GLOBAL", rewrite.clone().into_os_string())];
    let as_system = vec![
        ("GIT_CONFIG_SYSTEM", rewrite.into_os_string()),
        ("GIT_CONFIG_NOSYSTEM", "0".into()),
    ];
    for (id, environment) in [("global", as_global), ("system", as_system)] {
        let (tree, _) = fixture.tree_with_clone(id);
        let archive = fixture.retire(id, &tree);
        let rewritten = Command::new("git")
            .args(["ls-remote", "--refs", "--"])
            .arg(format!("{nested_remotes}upstream.git"))
            .current_dir(fixture.root.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .envs(environment.iter().cloned())
            .output()
            .unwrap();
        assert!(!rewritten.status.success(), "{id}: the rewrite is not read");

        fixture.environment.replace(environment);
        fixture.is_removed(id, &archive);
        fixture.environment.take();
    }
}
