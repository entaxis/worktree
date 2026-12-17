//! A finished tree whose ignored directory holds a clone, or a `.git` directory Git does not take
//! for a repository (an empty one a test made, one holding only `config`), is archived with an
//! image of that directory by `finish --discard-cache --archive` and removed by `gc --apply`. A
//! repository holding a commit found nowhere else leaves the tree only inside an image that
//! restores the commit, and `prune-archives` never deletes that archive.
#![cfg(unix)]

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const ID: &str = "clone";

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

struct Fixture {
    root: tempfile::TempDir,
    repository: PathBuf,
    tree: PathBuf,
}

impl Fixture {
    /// A managed tree whose HEAD a remote holds; `build/` and every `.entaxis-run/` are ignored.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let repository = workspace.join("demo");
        std::fs::create_dir_all(&repository).unwrap();
        git(&repository, &["init", "-b", "main"]);
        write(&repository.join("source"), "original\n");
        write(&repository.join("mcp/README"), "mcp\n");
        write(&repository.join(".gitignore"), "/build/\n.entaxis-run/\n");
        git(&repository, &["add", "."]);
        git(&repository, &["commit", "-m", "fixture"]);
        let remote = root.path().join("remote.git");
        git(
            root.path(),
            &[
                "clone",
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
        let profile = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../profiles/default.toml");
        let mut fixture = Self {
            root,
            repository,
            tree: PathBuf::new(),
        };
        fixture.ok(&[
            "activate",
            "--profile",
            profile.to_str().unwrap(),
            "--workspace",
            workspace.to_str().unwrap(),
        ]);
        let created = fixture.ok(&[
            "create",
            "--repo",
            fixture.repository.to_str().unwrap(),
            "--id",
            ID,
            "--purpose",
            "ignored nested clone",
        ]);
        fixture.tree = PathBuf::from(created["evidence"]["path"].as_str().unwrap());
        fixture
    }

    fn command(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_worktree"))
            .arg("--json")
            .args(args)
            .env("XDG_CONFIG_HOME", self.root.path().join("config"))
            .env("XDG_STATE_HOME", self.root.path().join("state"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> Value {
        let output = self.command(args);
        assert!(
            output.status.success(),
            "worktree {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn tree_str(&self) -> &str {
        self.tree.to_str().unwrap()
    }

    fn repo_str(&self) -> &str {
        self.repository.to_str().unwrap()
    }

    /// `finish --discard-cache --archive`, then a review and `gc --apply`; returns the finish
    /// output. Panics, naming the refusal, when the tree is not removed.
    fn finish_and_collect(&self) -> Value {
        let finished = self.ok(&["finish", "--discard-cache", "--archive", self.tree_str()]);
        assert!(
            finished["archive"]["blocker"].is_null(),
            "the archive names a blocker: {finished}"
        );
        let review = self.ok(&["gc", "--repo", self.repo_str(), "--dry-run", "--id", ID]);
        assert_eq!(review["assessments"][0]["eligible"], true, "{review}");
        let applied = self.ok(&["gc", "--repo", self.repo_str(), "--apply", "--id", ID]);
        assert!(
            applied["assessments"][0]["evidence"].is_object(),
            "{applied}"
        );
        assert!(!self.tree.exists());
        finished
    }

    /// Extract every image `finished` names into a fresh directory; returns it.
    fn restore_images(&self, finished: &Value) -> PathBuf {
        let archive = PathBuf::from(finished["archive"]["path"].as_str().unwrap());
        let restored = self.root.path().join("restored");
        std::fs::create_dir(&restored).unwrap();
        for image in finished["archive"]["manifest"]["nested_repositories"]
            .as_array()
            .unwrap()
        {
            let file = archive.join(image["image"]["file"].as_str().unwrap());
            let extracted = Command::new("tar")
                .arg("-xpf")
                .arg(&file)
                .arg("-C")
                .arg(&restored)
                .output()
                .unwrap();
            assert!(
                extracted.status.success(),
                "{}",
                String::from_utf8_lossy(&extracted.stderr)
            );
        }
        restored
    }
}

fn images(finished: &Value) -> Vec<String> {
    finished["archive"]["manifest"]["nested_repositories"]
        .as_array()
        .map(|images| {
            images
                .iter()
                .map(|image| image["path"].as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// The path of `commit`'s loose object below a Git directory.
fn loose_object(git_dir: &Path, commit: &str) -> PathBuf {
    git_dir
        .join("objects")
        .join(&commit[..2])
        .join(&commit[2..])
}

/// A clone of the repository in an ignored directory, every commit of it in the repository's
/// object store: `discard-cache` keeps it, the archive images it, and the tree is collected.
#[test]
fn a_clone_of_the_repository_in_an_ignored_directory_is_imaged_and_collected() {
    let fixture = Fixture::new();
    let clone = fixture.tree.join("build/fixtures/clone");
    std::fs::create_dir_all(clone.parent().unwrap()).unwrap();
    git(
        fixture.root.path(),
        &[
            "clone",
            "--quiet",
            "--no-hardlinks",
            fixture.repo_str(),
            clone.to_str().unwrap(),
        ],
    );

    let finished = fixture.finish_and_collect();
    assert_eq!(images(&finished), ["build/fixtures/clone"], "{finished}");
}

/// The two shapes the org gap names: a test's empty `.git` beside the file it keeps (Entaxis
/// Spec's `build/build-tests/run/update/repo/.git`) and a `.git` holding only `config` in a test
/// runner's ignored run cache (Entaxis Dev Tools' `mcp/.entaxis-run/wire/deny/.git`). Git lists
/// neither as a repository and skips every entry named `.git`, so before the archive held neither
/// and `gc` refused both as `worktree-hidden-state`.
#[test]
fn dot_git_directories_git_does_not_take_for_repositories_are_imaged_and_collected() {
    let fixture = Fixture::new();
    let repo = fixture.tree.join("build/build-tests/run/update/repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    write(&repo.join("keep.txt"), "keep");
    let deny = fixture.tree.join("mcp/.entaxis-run/wire/deny");
    write(&deny.join(".git/config"), "[core]\n\tbare = false\n");
    write(&deny.join("board.spec"), "board\n");
    std::fs::create_dir_all(deny.join("node_modules")).unwrap();

    let planned = fixture.ok(&["discard-cache", fixture.tree_str(), "--dry-run"])["cache"].clone();
    let retained = planned["retained_ignored"].to_string();
    assert!(
        retained.contains("build/build-tests/run/update/repo"),
        "{planned}"
    );
    assert!(retained.contains("mcp/.entaxis-run/wire/deny"), "{planned}");

    let finished = fixture.finish_and_collect();
    assert_eq!(
        images(&finished),
        [
            "build/build-tests/run/update/repo",
            "mcp/.entaxis-run/wire/deny"
        ],
        "{finished}"
    );
    let restored = fixture.restore_images(&finished);
    let repo = restored.join("build/build-tests/run/update/repo");
    assert!(repo.join(".git").is_dir());
    assert_eq!(
        std::fs::read_to_string(repo.join("keep.txt")).unwrap(),
        "keep"
    );
    let deny = restored.join("mcp/.entaxis-run/wire/deny");
    assert_eq!(
        std::fs::read_to_string(deny.join(".git/config")).unwrap(),
        "[core]\n\tbare = false\n"
    );
    assert_eq!(
        std::fs::read_to_string(deny.join("board.spec")).unwrap(),
        "board\n"
    );
}

/// A repository in an ignored directory whose one commit nothing else holds, with its `HEAD` gone
/// so that Git no longer takes it for a repository. `discard-cache` keeps it; the tree leaves
/// only inside an image that restores the commit's object, and `prune-archives --apply` refuses
/// that archive and keeps every file of it.
#[test]
fn a_commit_found_nowhere_else_leaves_the_tree_only_in_an_image_that_is_never_pruned() {
    let fixture = Fixture::new();
    let nested = fixture.tree.join("build/fixtures/broken");
    std::fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init", "-b", "main"]);
    write(&nested.join("work.txt"), "only copy\n");
    git(&nested, &["add", "."]);
    git(&nested, &["commit", "-m", "only copy"]);
    let commit = git(&nested, &["rev-parse", "HEAD"]);
    std::fs::remove_file(nested.join(".git/HEAD")).unwrap();
    let object = loose_object(&nested.join(".git"), &commit);
    let committed = std::fs::read(&object).unwrap();

    fixture.ok(&["discard-cache", fixture.tree_str()]);
    assert!(object.is_file(), "discard-cache deleted the only copy");

    let finished = fixture.finish_and_collect();
    assert_eq!(images(&finished), ["build/fixtures/broken"], "{finished}");
    let restored = fixture.restore_images(&finished);
    assert_eq!(
        std::fs::read(loose_object(
            &restored.join("build/fixtures/broken/.git"),
            &commit
        ))
        .unwrap(),
        committed
    );

    let archive = PathBuf::from(finished["archive"]["path"].as_str().unwrap());
    let before = std::fs::read_dir(&archive).unwrap().count();
    let output = fixture.command(&[
        "prune-archives",
        "--repo",
        fixture.repo_str(),
        "--apply",
        "--id",
        ID,
    ]);
    assert!(!output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["archives"][0]["verdict"], "nested-repositories",
        "{report}"
    );
    assert_eq!(std::fs::read_dir(&archive).unwrap().count(), before);
}

/// A repository Git lists, below a directory whose own `.git` Git does not take for one: one image
/// of the outer directory holds both, and no file below it reaches the patch.
#[test]
fn a_repository_below_an_unlisted_dot_git_is_held_by_the_outer_image() {
    let fixture = Fixture::new();
    let outer = fixture.tree.join("build/outer");
    write(&outer.join(".git/config"), "[core]\n");
    write(&outer.join("note.txt"), "outer\n");
    let inner = outer.join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    git(&inner, &["init", "-b", "main"]);
    write(&inner.join("work.txt"), "inner\n");
    git(&inner, &["add", "."]);
    git(&inner, &["commit", "-m", "inner"]);

    let finished = fixture.finish_and_collect();
    assert_eq!(images(&finished), ["build/outer"], "{finished}");
    assert!(
        finished["archive"]["manifest"]["patch"].is_null(),
        "{finished}"
    );
    let restored = fixture.restore_images(&finished);
    assert_eq!(
        std::fs::read_to_string(restored.join("build/outer/note.txt")).unwrap(),
        "outer\n"
    );
    assert!(restored.join("build/outer/inner/.git/HEAD").is_file());
}

/// A clone that borrows its objects through `objects/info/alternates`, its `HEAD` gone so that
/// Git does not take it for a repository: no image holds what it borrows, so `archive` refuses
/// naming it and writes nothing, `finish` without an archive refuses the dirty tree, and the
/// clone stays.
#[test]
fn a_dot_git_directory_that_borrows_objects_is_refused_and_kept() {
    let fixture = Fixture::new();
    let clone = fixture.tree.join("build/shared");
    std::fs::create_dir_all(clone.parent().unwrap()).unwrap();
    git(
        fixture.root.path(),
        &[
            "clone",
            "--quiet",
            "--shared",
            fixture.repo_str(),
            clone.to_str().unwrap(),
        ],
    );
    std::fs::remove_file(clone.join(".git/HEAD")).unwrap();
    let alternates = clone.join(".git/objects/info/alternates");
    assert!(alternates.is_file());

    let output = fixture.command(&["archive", fixture.tree_str()]);
    assert!(!output.status.success(), "{output:?}");
    let refused: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(refused["code"], "archive-unsupported-entry", "{refused}");
    let message = refused["message"].as_str().unwrap();
    assert!(
        message.contains("build/shared/.git/objects/info/alternates"),
        "{message}"
    );
    let archives = std::fs::canonicalize(fixture.root.path())
        .unwrap()
        .join("state/worktree/archives/demo")
        .join(ID);
    assert!(!archives.exists());
    let finished = fixture.command(&["finish", "--discard-cache", fixture.tree_str()]);
    assert!(!finished.status.success(), "{finished:?}");
    assert!(alternates.is_file());
    assert!(clone.join(".git/objects").is_dir());
}
