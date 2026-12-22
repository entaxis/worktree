//! A tree id is free again once its record is removed; every other record that holds it refuses
//! `create` with a diagnostic naming that record and the command that retires it, never a raw
//! registry constraint.
#![cfg(unix)]

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const ID: &str = "reused";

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
            "maintenance.auto=false",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim_end().into()
}

/// Two repositories under one activated profile, each with its commit on a bare remote.
struct Fixture {
    root: tempfile::TempDir,
    alpha: PathBuf,
    beta: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let canonical = std::fs::canonicalize(root.path()).unwrap();
        let workspace = canonical.join("workspace");
        let alpha = workspace.join("alpha");
        let beta = workspace.join("beta");
        for repository in [&alpha, &beta] {
            std::fs::create_dir_all(repository).unwrap();
            git(repository, &["init", "-b", "main"]);
            std::fs::write(repository.join("source"), "original\n").unwrap();
            git(repository, &["add", "."]);
            git(repository, &["commit", "-m", "fixture"]);
            let remote = canonical.join(format!(
                "{}.git",
                repository.file_name().unwrap().to_str().unwrap()
            ));
            git(
                &canonical,
                &[
                    "clone",
                    "--bare",
                    repository.to_str().unwrap(),
                    remote.to_str().unwrap(),
                ],
            );
            git(
                repository,
                &["remote", "add", "origin", remote.to_str().unwrap()],
            );
            git(repository, &["fetch", "--quiet", "origin"]);
        }
        let profile = canonical.join("profile.toml");
        std::fs::write(
            &profile,
            "version = 1\nname = 'test'\nexpire_after_seconds = 604800\nprotect_workspace_root = false\n",
        )
        .unwrap();
        let fixture = Self { root, alpha, beta };
        fixture.ok(&[
            "activate",
            "--profile",
            profile.to_str().unwrap(),
            "--workspace",
            workspace.to_str().unwrap(),
        ]);
        fixture
    }

    fn run(&self, args: &[&str]) -> Output {
        let outside = self.root.path().join("elsewhere");
        std::fs::create_dir_all(&outside).unwrap();
        Command::new(env!("CARGO_BIN_EXE_worktree"))
            .arg("--json")
            .args(args)
            .current_dir(outside)
            .env("XDG_CONFIG_HOME", self.root.path().join("config"))
            .env("XDG_STATE_HOME", self.root.path().join("state"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("WORKTREE_SEED_TARGET")
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> Value {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "worktree {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn refused(&self, args: &[&str]) -> Value {
        let output = self.run(args);
        assert!(
            !output.status.success(),
            "worktree {args:?} unexpectedly succeeded: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        serde_json::from_slice(&output.stderr).unwrap_or_else(|error| {
            panic!(
                "worktree {args:?}: {error}: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        })
    }

    fn create_args<'a>(repository: &'a Path, purpose: &'a str) -> Vec<&'a str> {
        vec![
            "create",
            "--repo",
            repository.to_str().unwrap(),
            "--id",
            ID,
            "--purpose",
            purpose,
            "--seed-target",
        ]
    }

    /// Create the tree `ID` in `repository` and return its path.
    fn create(&self, repository: &Path, purpose: &str) -> PathBuf {
        let created = self.ok(&Self::create_args(repository, purpose));
        assert_eq!(created["evidence"]["id"], ID, "{created}");
        PathBuf::from(created["evidence"]["path"].as_str().unwrap())
    }

    fn refused_create(&self, repository: &Path) -> Value {
        self.refused(&Self::create_args(repository, "again"))
    }

    /// Finish the tree and remove it through a reviewed gc apply.
    fn finish_and_remove(&self, repository: &Path) {
        self.ok(&["finish", ID]);
        self.remove(repository);
    }

    /// Remove the finished tree through a reviewed gc apply.
    fn remove(&self, repository: &Path) {
        let removed = self.ok(&[
            "gc",
            "--repo",
            repository.to_str().unwrap(),
            "--apply",
            "--id",
            ID,
        ]);
        assert_eq!(removed["assessments"][0]["eligible"], true, "{removed}");
        assert_eq!(self.lifecycle(), "removed");
    }

    fn reconcile_apply(&self, repository: &Path) {
        let reconciled = self.ok(&[
            "reconcile",
            "--repo",
            repository.to_str().unwrap(),
            "--apply",
            "--id",
            ID,
        ]);
        assert_eq!(
            reconciled["assessments"][0]["eligible"], true,
            "{reconciled}"
        );
        assert_eq!(self.lifecycle(), "removed");
    }

    fn record(&self) -> Value {
        let listed = self.ok(&["status"]);
        let matching: Vec<&Value> = listed["records"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|record| record["id"] == ID)
            .collect();
        assert_eq!(matching.len(), 1, "{listed}");
        matching[0].clone()
    }

    fn lifecycle(&self) -> String {
        self.record()["lifecycle"].as_str().unwrap().to_owned()
    }
}

/// The refusal names the record that holds the id and never leaks a registry constraint.
fn assert_names_record(refusal: &Value, lifecycle: &str, repository: &Path, path: &Path) {
    assert_eq!(refusal["code"], "worktree-id-registered", "{refusal}");
    let message = refusal["message"].as_str().unwrap();
    assert!(!message.contains("UNIQUE"), "{message}");
    assert!(!message.contains("constraint"), "{message}");
    assert!(message.contains(ID), "{message}");
    assert!(message.contains(lifecycle), "{message}");
    assert!(message.contains(repository.to_str().unwrap()), "{message}");
    assert!(message.contains(path.to_str().unwrap()), "{message}");
    assert!(message.contains("another --id"), "{message}");
}

#[test]
fn an_id_is_created_again_after_its_tree_was_removed() {
    let fixture = Fixture::new();
    let first = fixture.create(&fixture.alpha, "first");
    fixture.finish_and_remove(&fixture.alpha);
    assert!(!first.exists());

    let second = fixture.create(&fixture.alpha, "second");

    assert_eq!(second, first);
    assert!(second.join("source").is_file());
    let record = fixture.record();
    assert_eq!(record["lifecycle"], "active", "{record}");
    assert_eq!(record["purpose"], "second", "{record}");
    // The new tree's own seed is recorded, not the removed tree's.
    assert!(record["seed"].is_object(), "{record}");
    // The new tree goes through the same lifecycle again.
    fixture.finish_and_remove(&fixture.alpha);
}

#[test]
fn an_id_removed_in_one_repository_is_created_in_another() {
    let fixture = Fixture::new();
    let first = fixture.create(&fixture.alpha, "alpha");
    fixture.finish_and_remove(&fixture.alpha);

    let second = fixture.create(&fixture.beta, "beta");

    assert_ne!(second, first);
    let record = fixture.record();
    assert_eq!(
        record["repository_root"],
        fixture.beta.to_str().unwrap(),
        "{record}"
    );
    assert_eq!(record["path"], second.to_str().unwrap(), "{record}");
    assert_eq!(record["lifecycle"], "active", "{record}");
}

#[test]
fn a_failed_create_names_its_record_and_reconcile_frees_the_id() {
    let fixture = Fixture::new();
    // Trees of one repository share a parent directory; a probe tree shows where it is.
    let probe = fixture.ok(&[
        "create",
        "--repo",
        fixture.alpha.to_str().unwrap(),
        "--id",
        "probe",
        "--purpose",
        "where trees go",
    ]);
    let path = Path::new(probe["evidence"]["path"].as_str().unwrap())
        .parent()
        .unwrap()
        .join(ID);
    // Something already at the tree's path makes Git refuse the creation.
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("blocker"), "in the way\n").unwrap();
    let failed = fixture.refused_create(&fixture.alpha);
    assert_ne!(failed["code"], "worktree-id-registered", "{failed}");
    assert_eq!(fixture.lifecycle(), "failed");
    std::fs::remove_dir_all(&path).unwrap();

    let refusal = fixture.refused_create(&fixture.alpha);

    assert_names_record(&refusal, "failed", &fixture.alpha, &path);
    let message = refusal["message"].as_str().unwrap();
    let repository = fixture.alpha.to_str().unwrap();
    assert!(
        message.contains(&format!(
            "worktree reconcile --repo {repository} --dry-run --id {ID}"
        )),
        "{message}"
    );
    assert!(
        message.contains(&format!(
            "worktree reconcile --repo {repository} --apply --id {ID}"
        )),
        "{message}"
    );
    fixture.reconcile_apply(&fixture.alpha);
    assert_eq!(fixture.create(&fixture.alpha, "retry"), path);
    assert_eq!(fixture.lifecycle(), "active");
}

#[test]
fn a_finished_record_whose_tree_is_gone_names_itself_and_reconcile_frees_the_id() {
    let fixture = Fixture::new();
    let path = fixture.create(&fixture.alpha, "first");
    fixture.ok(&["finish", ID]);
    // The tree disappears outside worktree; the record stays finished.
    std::fs::remove_dir_all(&path).unwrap();
    git(&fixture.alpha, &["worktree", "prune"]);
    let head = fixture.record()["head"].as_str().unwrap().to_owned();

    let refusal = fixture.refused_create(&fixture.alpha);

    assert_names_record(&refusal, "finished", &fixture.alpha, &path);
    let message = refusal["message"].as_str().unwrap();
    assert!(message.contains(&head), "{message}");
    assert!(message.contains("no longer exists"), "{message}");
    assert!(
        message.contains(&format!(
            "worktree reconcile --repo {} --apply --id {ID}",
            fixture.alpha.display()
        )),
        "{message}"
    );
    assert_eq!(fixture.lifecycle(), "finished");
    fixture.reconcile_apply(&fixture.alpha);
    assert_eq!(fixture.create(&fixture.alpha, "again"), path);
}

#[test]
fn an_active_tree_keeps_its_id_and_the_refusal_says_how_to_retire_it() {
    let fixture = Fixture::new();
    let path = fixture.create(&fixture.alpha, "first");
    std::fs::write(path.join("work"), "uncommitted\n").unwrap();

    let refusal = fixture.refused_create(&fixture.alpha);

    assert_names_record(&refusal, "active", &fixture.alpha, &path);
    let message = refusal["message"].as_str().unwrap();
    assert!(
        message.contains(&format!("worktree finish {ID}")),
        "{message}"
    );
    assert!(
        message.contains(&format!(
            "worktree gc --repo {} --apply --id {ID}",
            fixture.alpha.display()
        )),
        "{message}"
    );
    // The same id in another repository is refused the same way.
    assert_names_record(
        &fixture.refused_create(&fixture.beta),
        "active",
        &fixture.alpha,
        &path,
    );
    // Nothing of the live tree changed.
    let record = fixture.record();
    assert_eq!(record["lifecycle"], "active", "{record}");
    assert_eq!(record["purpose"], "first", "{record}");
    assert_eq!(
        std::fs::read_to_string(path.join("work")).unwrap(),
        "uncommitted\n"
    );
}

#[test]
fn a_finished_tree_still_on_disk_names_gc_as_its_release() {
    let fixture = Fixture::new();
    let path = fixture.create(&fixture.alpha, "first");
    fixture.ok(&["finish", ID]);

    let refusal = fixture.refused_create(&fixture.alpha);

    assert_names_record(&refusal, "finished", &fixture.alpha, &path);
    let message = refusal["message"].as_str().unwrap();
    assert!(
        message.contains(&format!(
            "worktree gc --repo {} --dry-run --id {ID}",
            fixture.alpha.display()
        )),
        "{message}"
    );
    assert!(!message.contains("worktree finish"), "{message}");
    fixture.remove(&fixture.alpha);
    assert_eq!(fixture.create(&fixture.alpha, "again"), path);
}

#[test]
fn adopt_takes_a_removed_id_and_names_the_record_holding_a_live_one() {
    let fixture = Fixture::new();
    let managed = fixture.create(&fixture.alpha, "managed");
    let legacy = std::fs::canonicalize(fixture.root.path())
        .unwrap()
        .join("legacy")
        .join("tree");
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    git(
        &fixture.alpha,
        &[
            "worktree",
            "add",
            "--detach",
            legacy.to_str().unwrap(),
            "main",
        ],
    );
    let (repository, path) = (fixture.alpha.to_str().unwrap(), legacy.to_str().unwrap());
    let adopt = |id| {
        [
            "repo",
            "adopt",
            "--repo",
            repository,
            "--path",
            path,
            "--id",
            id,
            "--purpose",
            "legacy",
        ]
    };

    // A live record keeps its id.
    let refusal = fixture.refused(&adopt(ID));
    assert_names_record(&refusal, "active", &fixture.alpha, &managed);

    // Once that record is removed, adopting takes its id over.
    fixture.finish_and_remove(&fixture.alpha);
    let adopted = fixture.ok(&adopt(ID));
    assert_eq!(adopted["evidence"]["path"], legacy.to_str().unwrap());
    let record = fixture.record();
    assert_eq!(record["lifecycle"], "active", "{record}");
    assert_eq!(record["path"], legacy.to_str().unwrap(), "{record}");

    // The adopted path is registered; another id cannot take it.
    let refusal = fixture.refused(&adopt("other"));
    assert_eq!(refusal["code"], "worktree-path-registered", "{refusal}");
    let message = refusal["message"].as_str().unwrap();
    assert!(!message.contains("UNIQUE"), "{message}");
    assert!(message.contains(&format!("record {ID}")), "{message}");
    assert!(message.contains(legacy.to_str().unwrap()), "{message}");
}

/// A repository with no commit has nothing to start a tree from: `create`
/// names the missing commit and the command that makes it.
#[test]
fn create_in_a_repository_without_a_commit_names_the_command_that_makes_one() {
    let fixture = Fixture::new();
    let fresh = fixture.alpha.with_file_name("fresh");
    std::fs::create_dir(&fresh).unwrap();
    git(&fresh, &["init", "-b", "main"]);
    let refusal = fixture.refused_create(&fresh);
    assert_eq!(refusal["code"], "repository-without-commit", "{refusal}");
    let message = refusal["message"].as_str().unwrap();
    assert!(message.contains("git commit --allow-empty"), "{message}");
    git(&fresh, &["commit", "--allow-empty", "-m", "first"]);
    fixture.create(&fresh, "after the first commit");
}
