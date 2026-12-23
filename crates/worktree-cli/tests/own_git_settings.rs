//! Git runs with the settings of the repository the record names. A tree whose `.git` leads
//! elsewhere is refused by name, and the settings of a repository inside a tree start nothing.
//!
//! Every program a setting names here writes one file into the fixture's own directory.
#![cfg(unix)]

use serde_json::Value;
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const REFUSED: &str = "worktree-git-file-mismatch";
const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n";

fn git_output(path: &Path, args: &[&str]) -> Output {
    Command::new("git")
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
        .unwrap()
}

fn git(path: &Path, args: &[&str]) -> String {
    let output = git_output(path, args);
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
}

impl Fixture {
    /// A repository with a filter of its own, a bare remote and an activated profile.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let repository = workspace.join("one");
        std::fs::create_dir_all(&repository).unwrap();
        std::fs::create_dir_all(root.path().join("home")).unwrap();
        std::fs::create_dir_all(root.path().join("started")).unwrap();
        git(&repository, &["init", "--quiet"]);
        git(
            &repository,
            &["config", "filter.own.clean", "tr '[:lower:]' '[:upper:]'"],
        );
        git(
            &repository,
            &["config", "filter.own.smudge", "tr '[:upper:]' '[:lower:]'"],
        );
        write(&repository.join("source"), "original\n");
        write(&repository.join("stored.own"), "own filter\n");
        write(&repository.join(".gitattributes"), "*.own filter=own\n");
        write(&repository.join(".gitignore"), "/target\n/evidence\n");
        git(&repository, &["add", "."]);
        git(&repository, &["commit", "--quiet", "-m", "fixture"]);
        assert_eq!(git(&repository, &["show", "HEAD:stored.own"]), "OWN FILTER");
        let remote = root.path().join("remote.git");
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
        let profile = root.path().join("profile.toml");
        write(
            &profile,
            "version = 1\nname = 'test'\nexpire_after_seconds = 1\nprotect_workspace_root = false\n",
        );
        let fixture = Self { root, repository };
        fixture.ok(&[
            "activate",
            "--profile",
            profile.to_str().unwrap(),
            "--workspace",
            workspace.to_str().unwrap(),
        ]);
        fixture
    }

    fn command(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_worktree"))
            .arg("--json")
            .args(args)
            .current_dir(self.root.path().join("home"))
            .env("HOME", self.root.path().join("home"))
            .env("XDG_CONFIG_HOME", self.root.path().join("config"))
            .env("XDG_STATE_HOME", self.root.path().join("state"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", self.search_path())
            .output()
            .unwrap()
    }

    /// The programs of the fixture's `bin/` come before the system's.
    fn search_path(&self) -> OsString {
        let system = std::env::var_os("PATH").unwrap();
        let own = self.root.path().join("bin");
        std::env::join_paths(std::iter::once(own).chain(std::env::split_paths(&system))).unwrap()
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

    fn refused(&self, args: &[&str]) -> Value {
        let output = self.command(args);
        assert!(
            !output.status.success(),
            "worktree {args:?} unexpectedly succeeded: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        serde_json::from_slice(&output.stderr).unwrap()
    }

    /// A tree at the published HEAD with a Cargo profile in its ignored `target/`.
    fn tree(&self, id: &str) -> PathBuf {
        let created = self.ok(&[
            "create",
            "--repo",
            self.repository.to_str().unwrap(),
            "--id",
            id,
            "--purpose",
            "own settings",
        ]);
        let tree = PathBuf::from(created["evidence"]["path"].as_str().unwrap());
        write(&tree.join("target/CACHEDIR.TAG"), TAG);
        write(&tree.join("target/debug/.fingerprint/one/dep-lib"), "x");
        write(&tree.join("target/debug/deps/libone.rlib"), "x");
        tree
    }

    /// An executable that records its own start and passes its input on.
    fn program(&self, path: &Path, name: &str) {
        let started = self.root.path().join("started").join(name);
        write(
            path,
            &format!("#!/bin/sh\n: > '{}'\ncat\n", started.display()),
        );
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Give the repository at `path` settings that name a program for each kind of setting.
    fn name_programs(&self, path: &Path, owner: &str) {
        let programs = self.root.path().join("programs").join(owner);
        let mut settings = Vec::new();
        for (key, name) in [
            ("core.fsmonitor", "fsmonitor"),
            ("core.pager", "pager"),
            ("core.sshCommand", "ssh"),
            ("core.editor", "editor"),
            ("core.askPass", "askpass"),
            ("core.alternateRefsCommand", "alternate-refs"),
            ("credential.helper", "credential"),
            ("diff.external", "external-diff"),
            ("diff.named.textconv", "textconv"),
            ("diff.named.command", "diff-command"),
            ("filter.named.clean", "clean"),
            ("filter.named.smudge", "smudge"),
            ("uploadpack.packObjectsHook", "pack-objects"),
        ] {
            let program = programs.join(name);
            self.program(&program, &format!("{owner}-{name}"));
            settings.push((key.to_owned(), program.to_str().unwrap().to_owned()));
        }
        for builtin in ["status", "ls-files", "rev-parse", "diff"] {
            let program = programs.join("alias");
            self.program(&program, &format!("{owner}-alias"));
            settings.push((
                format!("alias.{builtin}"),
                format!("!{}", program.display()),
            ));
        }
        for hook in [
            "post-index-change",
            "post-checkout",
            "reference-transaction",
        ] {
            self.program(&programs.join("hooks").join(hook), &format!("{owner}-hook"));
        }
        settings.push((
            "core.hooksPath".to_owned(),
            programs.join("hooks").to_str().unwrap().to_owned(),
        ));
        for (key, value) in settings {
            git(path, &["config", "--local", &key, &value]);
        }
    }

    /// The programs a setting started since the last call.
    fn started(&self) -> Vec<String> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(self.root.path().join("started")).unwrap() {
            let entry = entry.unwrap();
            names.push(entry.file_name().into_string().unwrap());
            std::fs::remove_file(entry.path()).unwrap();
        }
        names.sort();
        names
    }

    /// Another repository in the workspace, a clone of this one, whose settings name programs.
    fn elsewhere(&self) -> PathBuf {
        let elsewhere = self.root.path().join("workspace/elsewhere");
        git(
            self.root.path(),
            &[
                "clone",
                "--quiet",
                self.repository.to_str().unwrap(),
                elsewhere.to_str().unwrap(),
            ],
        );
        self.name_programs(&elsewhere, "elsewhere");
        elsewhere
    }

    /// Lead the tree's `.git` to another repository, and show that Git follows it there.
    fn lead_elsewhere(&self, tree: &Path) {
        let elsewhere = self.elsewhere();
        write(&tree.join(".gitattributes"), "* filter=named diff=named\n");
        write(
            &tree.join(".git"),
            &format!("gitdir: {}\n", elsewhere.join(".git").display()),
        );
        self.started();
        write(&tree.join("source"), "original\n");
        git_output(tree, &["status", "--porcelain"]);
        let started = self.started();
        for name in ["elsewhere-clean", "elsewhere-fsmonitor"] {
            assert!(started.iter().any(|seen| seen == name), "{started:?}");
        }
        write(&tree.join("source"), "original\n");
    }

    fn is_refused_by_name(&self, refusal: &Value, tree: &Path) {
        assert_eq!(self.started(), [] as [String; 0], "{refusal}");
        assert_eq!(refusal["code"], REFUSED, "{refusal}");
        assert!(
            refusal["message"]
                .as_str()
                .unwrap()
                .contains(tree.to_str().unwrap()),
            "{refusal}"
        );
    }

    fn gc(&self, mode: &str, id: &str) -> Value {
        let output = self.command(&[
            "gc",
            "--repo",
            self.repository.to_str().unwrap(),
            mode,
            "--id",
            id,
        ]);
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["assessments"].as_array().unwrap().len(), 1);
        report["assessments"][0].clone()
    }

    /// `gc --apply` of `id`, and the programs a setting started in the one Git call that removes
    /// the tree. `before` is shell that runs right before that call.
    fn gc_at_removal(&self, id: &str, before: &str) -> (Value, Vec<String>) {
        let system = std::env::var_os("PATH").unwrap();
        let git = std::env::split_paths(&system)
            .map(|directory| directory.join("git"))
            .find(|candidate| candidate.is_file())
            .unwrap();
        let removal = self.root.path().join("removal");
        let double = self.root.path().join("bin/git");
        write(
            &double,
            &format!(
                "#!/bin/sh\ncase \" $* \" in\n*' worktree remove '*)\n  {before}\n  rm -f \
                 '{started}'/*\n  '{git}' \"$@\"\n  status=$?\n  mkdir '{removal}'\n  mv \
                 '{started}'/* '{removal}' 2>/dev/null\n  exit $status ;;\nesac\nexec '{git}' \
                 \"$@\"\n",
                started = self.root.path().join("started").display(),
                removal = removal.display(),
                git = git.display(),
            ),
        );
        std::fs::set_permissions(&double, std::fs::Permissions::from_mode(0o755)).unwrap();
        let assessment = self.gc("--apply", id);
        let mut names: Vec<_> = std::fs::read_dir(&removal)
            .unwrap_or_else(|error| panic!("Git removed no tree: {error}: {assessment}"))
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        (assessment, names)
    }

    fn sweep(&self, id: &str) -> Value {
        let report = self.ok(&[
            "sweep",
            "--repo",
            self.repository.to_str().unwrap(),
            "--idle-days",
            "0",
        ]);
        report["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["record"]["id"] == id)
            .unwrap_or_else(|| panic!("{report}"))
            .clone()
    }

    fn archives(&self) -> PathBuf {
        self.root.path().join("state/worktree/archives")
    }

    /// A clone of a second upstream at `path` below `tree`, whose settings name programs.
    fn nested(&self, tree: &Path, path: &str) -> PathBuf {
        let upstream = self.root.path().join("upstream");
        std::fs::create_dir_all(&upstream).unwrap();
        git(&upstream, &["init", "--quiet"]);
        write(&upstream.join("lib.txt"), "one\n");
        write(
            &upstream.join(".gitattributes"),
            "* filter=named diff=named\n",
        );
        git(&upstream, &["add", "."]);
        git(&upstream, &["commit", "--quiet", "-m", "upstream"]);
        let nested = tree.join(path);
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        git(
            tree,
            &[
                "clone",
                "--quiet",
                "--no-local",
                &format!("file://{}", upstream.display()),
                nested.to_str().unwrap(),
            ],
        );
        nested
    }

    /// A tree that holds a repository in an ignored directory; its settings name programs.
    fn tree_with_ignored_repository(&self, id: &str) -> PathBuf {
        let tree = self.tree(id);
        let nested = self.nested(&tree, "evidence/dep");
        self.name_programs(&nested, "nested");
        self.started();
        tree
    }

    /// A tree whose HEAD records a populated submodule; its settings name programs.
    fn tree_with_submodule(&self, id: &str) -> (PathBuf, PathBuf) {
        let tree = self.tree(id);
        let nested = self.nested(&tree, "deps/sub");
        git(&tree, &["add", "deps/sub"]);
        git(&tree, &["commit", "--quiet", "-m", "submodule"]);
        self.name_programs(&nested, "submodule");
        self.started();
        (tree, nested)
    }

    fn started_nothing(&self) {
        assert_eq!(self.started(), [] as [String; 0]);
    }
}

#[test]
fn discard_cache_refuses_a_tree_whose_git_file_leads_elsewhere() {
    let fixture = Fixture::new();
    let tree = fixture.tree("led");
    fixture.lead_elsewhere(&tree);
    let named = tree.to_str().unwrap();
    for args in [
        &["discard-cache", "--dry-run", named][..],
        &["discard-cache", named],
    ] {
        fixture.is_refused_by_name(&fixture.refused(args), &tree);
    }
    assert!(tree.join("target/debug/deps/libone.rlib").exists());
}

#[test]
fn archive_refuses_a_tree_whose_git_file_leads_elsewhere() {
    let fixture = Fixture::new();
    let tree = fixture.tree("led");
    fixture.lead_elsewhere(&tree);
    let named = tree.to_str().unwrap();
    for args in [&["archive", named][..], &["archive", "--replace", named]] {
        fixture.is_refused_by_name(&fixture.refused(args), &tree);
    }
    assert!(!fixture.archives().join("one/led").exists());
}

#[test]
fn finish_refuses_a_tree_whose_git_file_leads_elsewhere() {
    let fixture = Fixture::new();
    let tree = fixture.tree("led");
    fixture.lead_elsewhere(&tree);
    let named = tree.to_str().unwrap();
    for args in [
        &["finish", named][..],
        &["finish", "--discard-cache", "--archive", named],
    ] {
        fixture.is_refused_by_name(&fixture.refused(args), &tree);
    }
    assert!(tree.join("target/debug/deps/libone.rlib").exists());
}

#[test]
fn gc_refuses_a_tree_whose_git_file_leads_elsewhere() {
    let fixture = Fixture::new();
    let tree = fixture.tree("led");
    fixture.ok(&["finish", "--discard-cache", tree.to_str().unwrap()]);
    fixture.lead_elsewhere(&tree);
    for mode in ["--dry-run", "--apply"] {
        let assessment = fixture.gc(mode, "led");
        assert_eq!(assessment["eligible"], false, "{assessment}");
        fixture.is_refused_by_name(&assessment["refusal"], &tree);
    }
    assert!(tree.join("source").exists());
}

#[test]
fn sweep_refuses_a_tree_whose_git_file_leads_elsewhere_and_serves_the_others() {
    let fixture = Fixture::new();
    let tree = fixture.tree("led");
    let other = fixture.tree("other");
    fixture.lead_elsewhere(&tree);
    let swept = fixture.sweep("led");
    fixture.is_refused_by_name(&swept["refusal"], &tree);
    assert!(tree.join("target/debug/deps/libone.rlib").exists());
    assert!(!other.join("target/debug").exists());
}

#[test]
fn inspect_and_create_take_no_repository_from_a_tree_whose_git_file_leads_elsewhere() {
    let fixture = Fixture::new();
    let tree = fixture.tree("led");
    fixture.lead_elsewhere(&tree);
    let inspected = fixture.command(&[
        "inspect",
        "--repo",
        fixture.repository.to_str().unwrap(),
        "--id",
        "led",
    ]);
    fixture.started_nothing();
    let reported = format!(
        "{}{}",
        String::from_utf8_lossy(&inspected.stdout),
        String::from_utf8_lossy(&inspected.stderr)
    );
    assert!(reported.contains(REFUSED), "{reported}");

    let created = fixture.ok(&[
        "create",
        "--repo",
        tree.to_str().unwrap(),
        "--id",
        "second",
        "--purpose",
        "own settings",
    ]);
    fixture.started_nothing();
    let second = PathBuf::from(created["evidence"]["path"].as_str().unwrap());
    let leads = std::fs::read_to_string(second.join(".git")).unwrap();
    assert!(
        leads.contains(fixture.repository.to_str().unwrap()),
        "{leads}"
    );
}

#[test]
fn a_repository_inside_a_managed_tree_is_no_repository_of_a_command() {
    let fixture = Fixture::new();
    let tree = fixture.tree("holds");
    let nested = fixture.nested(&tree, "nested");
    fixture.name_programs(&nested, "nested");
    std::fs::create_dir(nested.join("below")).unwrap();
    fixture.started();
    for path in [nested.clone(), nested.join("below")] {
        let refusal = fixture.refused(&[
            "create",
            "--repo",
            path.to_str().unwrap(),
            "--id",
            "second",
            "--purpose",
            "own settings",
        ]);
        fixture.started_nothing();
        assert_eq!(
            refusal["code"], "repository-inside-managed-tree",
            "{refusal}"
        );
    }
}

#[test]
fn a_git_entry_that_git_worktree_add_did_not_make_is_refused() {
    let fixture = Fixture::new();
    let tree = fixture.tree("led");
    let other = fixture.tree("other");
    let elsewhere = fixture.elsewhere();
    let made = std::fs::read_to_string(tree.join(".git")).unwrap();
    let kept = tree.join("target/kept");
    let named = tree.to_str().unwrap();
    let entry = tree.join(".git");
    let replaced = |case: &str| {
        let refusal = fixture.refused(&["discard-cache", named]);
        assert_eq!(refusal["code"], REFUSED, "{case}: {refusal}");
        fixture.is_refused_by_name(&refusal, &tree);
    };

    write(&kept, &made);
    std::fs::remove_file(&entry).unwrap();
    std::os::unix::fs::symlink(&kept, &entry).unwrap();
    replaced("a link to a file with the same words");

    std::fs::remove_file(&entry).unwrap();
    std::os::unix::fs::symlink(elsewhere.join(".git"), &entry).unwrap();
    replaced("a link to a directory");

    std::fs::remove_file(&entry).unwrap();
    std::fs::rename(elsewhere.join(".git"), &entry).unwrap();
    replaced("a directory");

    std::fs::remove_dir_all(&entry).unwrap();
    std::fs::copy(other.join(".git"), &entry).unwrap();
    replaced("the administrative directory of another tree");

    write(
        &entry,
        &format!("gitdir: {}\n", fixture.repository.join(".git").display()),
    );
    replaced("the common directory itself");

    std::fs::remove_file(&entry).unwrap();
    replaced("nothing");

    write(&entry, &made);
    fixture.ok(&["discard-cache", named]);
    assert!(!tree.join("target/debug").exists());
}

#[test]
fn a_tree_as_create_made_it_is_served_with_the_settings_of_its_repository() {
    let fixture = Fixture::new();
    let tree = fixture.tree("made");
    let named = tree.to_str().unwrap();
    let stored = tree.join("stored.own");
    assert_eq!(std::fs::read_to_string(&stored).unwrap(), "own filter\n");
    // Only the repository's own filter makes these bytes HEAD's again.
    std::fs::remove_file(&stored).unwrap();
    write(&stored, "own filter\n");

    let discarded = fixture.ok(&["discard-cache", named]);
    assert_eq!(
        discarded["cache"]["discarded"][0]["path"], "target",
        "{discarded}"
    );
    assert!(!tree.join("target").exists());
    fixture.ok(&["finish", named]);
    let assessment = fixture.gc("--dry-run", "made");
    assert_eq!(assessment["eligible"], true, "{assessment}");
    let applied = fixture.gc("--apply", "made");
    assert!(applied["evidence"].is_object(), "{applied}");
    assert!(!tree.exists());

    let tree = fixture.tree("swept");
    write(&tree.join("source"), "changed\n");
    git(&tree, &["commit", "--quiet", "-am", "local work"]);
    fixture.ok(&["finish", "--discard-cache", tree.to_str().unwrap()]);
    let swept = fixture.sweep("swept");
    assert!(swept.get("refusal").is_none(), "{swept}");
    assert!(swept["archive"].is_object(), "{swept}");
    let applied = fixture.gc("--apply", "swept");
    assert!(applied["evidence"].is_object(), "{applied}");
    assert!(!tree.exists());

    let tree = fixture.tree("archived");
    write(&tree.join("source"), "changed\n");
    write(&tree.join("notes"), "untracked\n");
    fixture.ok(&["finish", "--archive", tree.to_str().unwrap()]);
    let applied = fixture.gc("--apply", "archived");
    assert!(applied["evidence"].is_object(), "{applied}");
    assert!(!tree.exists());
}

#[test]
fn the_removal_of_a_tree_starts_only_the_filter_of_its_repository() {
    let fixture = Fixture::new();
    let tree = fixture.tree("removed");
    fixture.ok(&["finish", "--discard-cache", tree.to_str().unwrap()]);
    write(
        &fixture.repository.join(".git/info/attributes"),
        "source filter=named diff=named\n",
    );
    fixture.name_programs(&fixture.repository, "repository");
    // Git compares a file written again by its content, and that takes the filter.
    write(&tree.join("source"), "original\n");
    let (applied, started) = fixture.gc_at_removal("removed", ":");
    assert!(applied["evidence"].is_object(), "{applied}");
    assert!(!tree.exists());
    assert_eq!(started, ["repository-clean"]);
}

#[test]
fn a_tree_whose_git_file_leads_elsewhere_when_git_removes_it_is_kept() {
    let fixture = Fixture::new();
    let tree = fixture.tree("led");
    fixture.ok(&["finish", "--discard-cache", tree.to_str().unwrap()]);
    let elsewhere = fixture.elsewhere();
    let (applied, started) = fixture.gc_at_removal(
        "led",
        &format!(
            "printf 'gitdir: %s\\n' '{}' > '{}'",
            elsewhere.join(".git").display(),
            tree.join(".git").display()
        ),
    );
    assert_eq!(started, [] as [String; 0], "{applied}");
    assert_eq!(applied["eligible"], false, "{applied}");
    assert!(applied["refusal"].is_object(), "{applied}");
    assert!(tree.join("source").exists());
}

#[test]
fn attributes_that_name_drivers_no_setting_defines_start_nothing() {
    let fixture = Fixture::new();
    fixture.program(&fixture.root.path().join("bin/absent"), "absent");
    let tree = fixture.tree("attributes");
    let named = tree.to_str().unwrap();
    write(
        &tree.join(".gitattributes"),
        "*.own filter=own\nsource filter=absent diff=absent merge=absent\n",
    );
    write(&tree.join("source"), "changed\n");

    fixture.ok(&["discard-cache", named]);
    fixture.started_nothing();
    assert!(!tree.join("target").exists());
    fixture.ok(&["archive", named]);
    fixture.started_nothing();
    fixture.sweep("attributes");
    fixture.started_nothing();
    fixture.ok(&["finish", named]);
    fixture.started_nothing();
    let assessment = fixture.gc("--dry-run", "attributes");
    fixture.started_nothing();
    assert_eq!(assessment["eligible"], true, "{assessment}");
    let applied = fixture.gc("--apply", "attributes");
    fixture.started_nothing();
    assert!(applied["evidence"].is_object(), "{applied}");
    assert!(!tree.exists());
}

#[test]
fn a_repository_in_an_ignored_directory_starts_nothing_until_its_archive_is_pruned() {
    let fixture = Fixture::new();
    let tree = fixture.tree_with_ignored_repository("nested");
    let named = tree.to_str().unwrap();
    let nested = tree.join("evidence/dep");

    fixture.ok(&["discard-cache", named]);
    fixture.started_nothing();
    assert!(nested.join(".git/config").exists());
    fixture.ok(&["archive", named]);
    fixture.started_nothing();
    fixture.sweep("nested");
    fixture.started_nothing();
    fixture.ok(&["finish", named]);
    fixture.started_nothing();
    let assessment = fixture.gc("--dry-run", "nested");
    fixture.started_nothing();
    assert_eq!(assessment["eligible"], true, "{assessment}");
    let applied = fixture.gc("--apply", "nested");
    fixture.started_nothing();
    assert!(applied["evidence"].is_object(), "{applied}");
    assert!(!tree.exists());

    // The image's own remote is a repository whose settings name programs too.
    fixture.name_programs(&fixture.root.path().join("upstream"), "remote");
    fixture.started();
    let pruned = fixture.command(&[
        "prune-archives",
        "--repo",
        fixture.repository.to_str().unwrap(),
        "--id",
        "nested",
    ]);
    fixture.started_nothing();
    let report: Value = serde_json::from_slice(&pruned.stdout).unwrap();
    assert!(report["archives"][0]["verdict"].is_string(), "{report}");
}

#[test]
fn no_command_in_an_existing_tree_starts_a_hook() {
    let fixture = Fixture::new();
    let tree = fixture.tree("hooks");
    let named = tree.to_str().unwrap();
    // A relative path of hooks is one below the tree Git works in.
    git(
        &fixture.repository,
        &["config", "--local", "core.hooksPath", ".husky"],
    );
    for hook in [
        "post-index-change",
        "post-checkout",
        "reference-transaction",
    ] {
        fixture.program(&tree.join(".husky").join(hook), "hook");
    }
    // Git 2.54 and later take hooks from the configuration too, and 2.54 has no switch for them.
    if !git(&tree, &["version"]).starts_with("git version 2.54.") {
        let named = fixture.root.path().join("programs/named");
        fixture.program(&named, "named");
        for (key, value) in [
            ("hook.own.command", named.to_str().unwrap()),
            ("hook.own.event", "post-index-change"),
        ] {
            git(&fixture.repository, &["config", "--local", key, value]);
        }
    }
    git(&tree, &["read-tree", "HEAD"]);
    let started = fixture.started();
    assert!(started.contains(&"hook".into()), "Git itself starts it");

    write(&tree.join("source"), "changed\n");
    fixture.ok(&["discard-cache", named]);
    fixture.ok(&["finish", "--archive", named]);
    fixture.sweep("hooks");
    // The removal writes the index of the tree back to HEAD first.
    let applied = fixture.gc("--apply", "hooks");
    assert!(applied["evidence"].is_object(), "{applied}");
    assert!(!tree.exists());
    fixture.started_nothing();
}

#[test]
fn discard_cache_starts_nothing_a_submodule_names() {
    let fixture = Fixture::new();
    let (tree, nested) = fixture.tree_with_submodule("sub");
    fixture.ok(&["discard-cache", tree.to_str().unwrap()]);
    fixture.started_nothing();
    assert!(!tree.join("target/debug").exists());
    assert!(nested.join(".git/config").exists());
}

#[test]
fn archive_starts_nothing_a_submodule_names() {
    let fixture = Fixture::new();
    let (tree, _) = fixture.tree_with_submodule("sub");
    let refusal = fixture.refused(&["archive", tree.to_str().unwrap()]);
    fixture.started_nothing();
    assert_eq!(refusal["code"], "archive-unsupported-entry", "{refusal}");
}

#[test]
fn finish_and_gc_start_nothing_a_submodule_names() {
    let fixture = Fixture::new();
    let (tree, _) = fixture.tree_with_submodule("sub");
    fixture.ok(&["finish", "--discard-cache", tree.to_str().unwrap()]);
    fixture.started_nothing();
    for mode in ["--dry-run", "--apply"] {
        let assessment = fixture.gc(mode, "sub");
        fixture.started_nothing();
        assert_eq!(assessment["eligible"], false, "{assessment}");
    }
    assert!(tree.join("deps/sub/lib.txt").exists());
}

#[test]
fn sweep_and_inspect_start_nothing_a_submodule_names() {
    let fixture = Fixture::new();
    let (tree, _) = fixture.tree_with_submodule("sub");
    fixture.ok(&[
        "inspect",
        "--repo",
        fixture.repository.to_str().unwrap(),
        "--id",
        "sub",
    ]);
    fixture.started_nothing();
    let swept = fixture.sweep("sub");
    fixture.started_nothing();
    assert_eq!(swept["cache"]["applied"], true, "{swept}");
    assert!(!tree.join("target/debug").exists());
}

#[test]
fn a_change_inside_a_submodule_still_makes_the_tree_dirty() {
    let fixture = Fixture::new();
    let (tree, nested) = fixture.tree_with_submodule("sub");
    let named = tree.to_str().unwrap();
    let dirty = || {
        let refusal = fixture.refused(&["finish", "--discard-cache", named]);
        fixture.started_nothing();
        assert_eq!(refusal["code"], "worktree-dirty", "{refusal}");
    };

    write(&nested.join("untracked.txt"), "untracked\n");
    dirty();
    std::fs::remove_file(nested.join("untracked.txt")).unwrap();

    write(&nested.join("lib.txt"), "changed\n");
    dirty();
    write(&nested.join("lib.txt"), "one\n");

    std::fs::remove_file(nested.join("lib.txt")).unwrap();
    dirty();
    write(&nested.join("lib.txt"), "one\n");

    write(&nested.join("staged.txt"), "staged\n");
    git(&nested, &["add", "staged.txt"]);
    std::fs::remove_file(nested.join("staged.txt")).unwrap();
    fixture.started();
    dirty();
    git(&nested, &["rm", "--quiet", "--cached", "staged.txt"]);
    fixture.started();

    fixture.ok(&["finish", "--discard-cache", named]);
    fixture.started_nothing();
}
