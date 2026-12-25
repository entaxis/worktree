//! A program keeps what changed in a tree, joins it with the base branch and has it shown.

use super::land::two;
use super::{
    Caller, World, at_the_gate, finish, git, kill_at_every_call, look, make, refusal,
    refused_start, set_mode,
};
use serde_json::Value;
use std::io::Read as _;
use std::net::TcpListener;
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) fn keep(id: &str, tree: &str) -> String {
    format!(r#"{{"version":1,"order":"keep","id":"{id}","tree":"{tree}"}}"#)
}

pub(crate) fn join(id: &str, tree: &str) -> String {
    format!(r#"{{"version":1,"order":"join","id":"{id}","tree":"{tree}"}}"#)
}

pub(crate) fn show(id: &str) -> String {
    format!(r#"{{"version":1,"order":"show","id":"{id}"}}"#)
}

pub(crate) fn make_from(id: &str, from: &str) -> String {
    format!(r#"{{"version":1,"order":"make","id":"{id}","purpose":"refresh","from":"{from}"}}"#)
}

/// A field of `answer`; empty when it has none.
pub(crate) fn field(answer: &str, name: &str) -> String {
    let answer: Value = serde_json::from_str(answer).unwrap();
    match &answer[name] {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// The start of an answer that is no refusal.
fn answered(order: &str, id: &str, state: &str, tree: &str) -> String {
    format!(
        r#"{{"version":1,"service":"worktree","ok":true,"order":"{order}","id":"{id}","state":"{state}","tree":"{tree}""#
    )
}

pub(crate) fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn parents(world: &World, commit: &str) -> String {
    git(
        &world.repository,
        &["log", "-1", "--no-walk", "--format=%P", commit],
    )
}

pub(crate) fn content(world: &World, commit: &str, path: &str) -> String {
    git(&world.repository, &["show", &format!("{commit}:{path}")])
}

pub(crate) fn sha256(path: &Path) -> String {
    let output = Command::new("sha256sum").arg(path).output().unwrap();
    let line = String::from_utf8(output.stdout).unwrap();
    line.split(' ').next().unwrap().to_owned()
}

/// Commit `content` at `path` on the base branch and publish it.
pub(crate) fn advance(world: &World, path: &str, content: &str) -> String {
    write(&world.repository.join(path), content);
    git(&world.repository, &["add", path]);
    git(&world.repository, &["commit", "-m", path]);
    git(&world.repository, &["push", "--quiet", "origin", "main"]);
    git(&world.repository, &["rev-parse", "HEAD"])
}

/// Make the tree `id` and write `files` in it.
fn changed_tree(
    world: &World,
    caller: &mut Caller,
    id: &str,
    commit: &str,
    files: &[(&str, &str)],
) -> PathBuf {
    let made = caller.answer(&make(id, "refresh", commit));
    assert_eq!(field(&made, "state"), "made", "{made}");
    let tree = world.tree(id);
    for (path, content) in files {
        write(&tree.join(path), content);
    }
    tree
}

/// Make a tree, change it, keep it and join it. All of it is named after `id`.
pub(crate) fn joined(
    world: &World,
    caller: &mut Caller,
    id: &str,
    files: &[(&str, &str)],
) -> String {
    changed_tree(world, caller, id, &world.commit, files);
    let kept = caller.answer(&keep(&format!("{id}-keep"), id));
    assert_eq!(field(&kept, "state"), "kept", "{kept}");
    caller.answer(&join(&format!("{id}-join"), id))
}

pub(crate) fn whole_way() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let (base, repository) = (&world.commit, &world.repository);
    let files = [
        ("source", "changed\n"),
        ("deep/added", "added\n"),
        ("ignored", "1"),
        ("deep/ignored", "2"),
        ("only/ignored", "3"),
    ];
    let tree = changed_tree(&world, &mut caller, "first", base, &files);
    write(&tree.join("deep/program"), "#!/bin/sh\n");
    set_mode(&tree.join("deep/program"), 0o755);
    std::fs::remove_file(tree.join("second")).unwrap();
    let before = git(&tree, &["status", "--porcelain", "-uall"]);

    let kept = caller.answer(&keep("k", "first"));
    let commit = field(&kept, "commit");
    assert_eq!(
        kept,
        answered("keep", "k", "kept", "first")
            + &format!(r#","base":"{base}","commit":"{commit}","ignored":3}}"#)
    );
    assert_eq!(caller.answer(&keep("k", "first")), kept);
    assert_eq!(
        caller.answer(&look("k")),
        kept.replace(r#""keep""#, r#""look""#)
    );
    assert_eq!(parents(&world, &commit), *base);
    let saved: i64 = world
        .registry()
        .query_row(
            "SELECT saved_at FROM typed_steps_1 WHERE id='k'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        git(
            repository,
            &["log", "-1", "--format=%an|%ae|%at|%cn|%ce|%ct|%B", &commit]
        ),
        format!(
            "Order Service|orders@example.invalid|{saved}|Order Service|\
             orders@example.invalid|{saved}|refresh\n\nOrder: k\nTree: first"
        )
    );
    assert_eq!(
        git(
            repository,
            &[
                "diff-tree",
                "-r",
                "--raw",
                "--abbrev=1",
                "--no-commit-id",
                &commit
            ]
        )
        .lines()
        .map(|line| {
            let (facts, path) = line.split_once('\t').unwrap();
            format!("{} {path}", facts.split(' ').nth(1).unwrap())
        })
        .collect::<Vec<_>>(),
        [
            "100644 deep/added",
            "100755 deep/program",
            "000000 second",
            "100644 source"
        ]
    );
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), *base);
    assert_eq!(git(&tree, &["status", "--porcelain", "-uall"]), before);

    let result = caller.answer(&join("j", "first"));
    let one = field(&result, "commit");
    assert_eq!(
        result,
        answered("join", "j", "joined", "first")
            + &format!(r#","kept":"{commit}","base":"{base}","commit":"{one}"}}"#)
    );
    assert_eq!(caller.answer(&join("j", "first")), result);
    assert_eq!(parents(&world, &one), *base);
    assert_eq!(content(&world, &one, "source"), "changed");
    assert_eq!(field(&caller.answer(&look("j")), "tip"), *base);
    let tip = advance(&world, "of-main", "of main\n");
    assert_eq!(
        caller.answer(&look("j")),
        result
            .replace(r#""join","id""#, r#""look","id""#)
            .replace('}', &format!(r#","tip":"{tip}"}}"#))
    );
}

pub(crate) fn from_a_kept_commit() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let repository = &world.repository;
    let result = joined(&world, &mut caller, "first", &[("source", "changed\n")]);
    let (commit, one) = (field(&result, "kept"), field(&result, "commit"));
    let tip = advance(&world, "of-main", "of main\n");

    // Nothing but the service's own refs holds the two commits, and that is enough.
    git(repository, &["gc", "--quiet", "--prune=now"]);
    for held in [&commit, &one] {
        assert_eq!(git(repository, &["cat-file", "-t", held]), "commit");
        let refs = git(
            repository,
            &["for-each-ref", "--format=%(refname)", "--contains", held],
        );
        assert!(refs.starts_with("refs/worktree-orders/"), "{refs}");
        assert_eq!(refs.lines().count(), 1, "{refs}");
    }

    // A tree that goes on from the kept commit is finished without an archive while a ref holds
    // the commit, as any other tree.
    let made = caller.answer(&make_from("second", "first-keep"));
    assert_eq!(field(&made, "commit"), commit, "{made}");
    assert_eq!(caller.answer(&make_from("second", "first-keep")), made);
    let second = world.tree("second");
    assert_eq!(git(&second, &["rev-parse", "HEAD"]), commit);
    write(&second.join("source"), "changed again\n");
    let kept = caller.answer(&keep("k-2", "second"));
    assert_eq!(field(&kept, "base"), commit);
    assert_eq!(parents(&world, &field(&kept, "commit")), commit);
    std::fs::write(second.join("source"), "changed\n").unwrap();
    assert_eq!(caller.state(&finish("second")), "finished");
    assert_eq!(world.archives("second"), [] as [String; 0]);
    let refused = refusal("keep", "k-3", "tree-finished");
    assert_eq!(caller.answer(&keep("k-3", "second")), refused);
    let result = caller.answer(&join("j-2", "second"));
    assert_eq!(field(&result, "base"), tip, "{result}");
    let commit = field(&result, "commit");
    assert_eq!(content(&world, &commit, "source"), "changed again");
    assert_eq!(content(&world, &commit, "of-main"), "of main");
}

pub(crate) fn shown() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let base = &world.commit;
    let files = [
        ("source", "changed\n"),
        ("bin", "a\0b"),
        ("a \"name\"", "x\n"),
    ];
    let result = joined(&world, &mut caller, "t", &files);
    let commit = field(&result, "commit");
    let answer = caller.answer(&show("t-join"));
    let path = PathBuf::from(field(&answer, "path"));
    assert_eq!(
        path,
        world.base().join("state/worktree/orders/shown/t-join")
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        answer,
        result
            .replace(r#""join","id""#, r#""show","id""#)
            .replace("joined", "shown")
            .replace(
                '}',
                &format!(
                    r#","path":"{}","length":{},"sha256":"{}"}}"#,
                    path.display(),
                    text.len(),
                    sha256(&path)
                )
            )
    );
    let (head, parts) = text.split_once("\n\n").unwrap();
    assert_eq!(
        head,
        format!(
            "worktree-join/1\njoin t-join\nbase {base}\ncommit {commit}\nfiles 3\n\
             text A 000000 100644 \"a \\\"name\\\"\"\n\
             not-shown A 000000 100644 bin\n\
             text M 100644 100644 source"
        )
    );
    assert!(parts.starts_with("diff --git "), "{parts}");
    assert!(parts.contains("\n-original\n+changed\n"), "{parts}");
    let mode = std::fs::metadata(&path).unwrap().mode() & 0o7777;
    assert_eq!(mode, 0o600);

    // The same file again, also when it is gone or no longer what it was.
    assert_eq!(caller.answer(&show("t-join")), answer);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(caller.answer(&show("t-join")), answer);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    std::fs::write(&path, "other\n").unwrap();
    assert_eq!(caller.answer(&show("t-join")), answer);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let directory = std::fs::read_dir(path.parent().unwrap()).unwrap();
    assert_eq!(directory.count(), 1, "nothing half written stays");

    for other in ["t", "t-keep", "nobody"] {
        assert_eq!(caller.state(&show(other)), "id-unknown", "{other}");
    }
}

/// A file whose part of the patch is no UTF-8 is named and not shown, octet for octet as Git writes
/// one that is binary.
pub(crate) fn shown_in_utf_8() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let tree = changed_tree(&world, &mut caller, "t", &world.commit, &[]);
    for (path, held) in [
        ("latin", &b"caf\xe9\n"[..]),
        ("na me", b"caf\xe9\n"),
        ("source", b"original\ncaf\xe9\n"),
        ("text", "caf\u{e9}\n".as_bytes()),
    ] {
        std::fs::write(tree.join(path), held).unwrap();
    }
    std::fs::remove_file(tree.join("second")).unwrap();
    assert_eq!(caller.state(&keep("t-keep", "t")), "kept");
    let commit = field(&caller.answer(&join("t-join", "t")), "commit");
    let answer = caller.answer(&show("t-join"));
    assert_eq!(field(&answer, "state"), "shown", "{answer}");
    let shown = std::fs::read(field(&answer, "path")).unwrap();
    let shown = String::from_utf8(shown).expect("the file is UTF-8");
    let (head, patch) = shown.split_once("\n\n").unwrap();
    let files: Vec<&str> = head.lines().skip(5).collect();
    assert_eq!(
        files,
        [
            "not-shown A 000000 100644 latin",
            "not-shown A 000000 100644 na me",
            "text D 100644 000000 second",
            "not-shown M 100644 100644 source",
            "text A 000000 100644 text",
        ]
    );
    let binary = "latin -diff\n\"na me\" -diff\nsource -diff\n";
    write(&world.repository.join(".git/info/attributes"), binary);
    let args = [
        "diff-tree",
        "-r",
        "-p",
        "--full-index",
        "--no-renames",
        &world.commit,
        &commit,
    ];
    assert_eq!(patch.trim_end(), git(&world.repository, &args));
}

/// Of a file that is named and not shown the bound on one file's part counts what is written.
pub(crate) fn long_and_no_utf_8() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let tree = changed_tree(&world, &mut caller, "t", &world.commit, &[]);
    let long = [&b"\xe9"[..], &b"x".repeat(20_000), b"\n"].concat();
    std::fs::write(tree.join("long"), long).unwrap();
    assert_eq!(caller.state(&keep("t-keep", "t")), "kept");
    assert_eq!(caller.state(&join("t-join", "t")), "joined");
    let answer = caller.answer(&show("t-join"));
    assert_eq!(field(&answer, "state"), "shown", "{answer}");
    let shown = std::fs::read_to_string(field(&answer, "path")).unwrap();
    let (head, patch) = shown.split_once("\n\n").unwrap();
    assert!(head.ends_with("\nnot-shown A 000000 100644 long"), "{head}");
    assert!(
        patch.ends_with("\nBinary files /dev/null and b/long differ\n"),
        "{patch}"
    );
}

/// The settings of the repository for its own differences leave the shown file as it is.
pub(crate) fn shown_alike() {
    let world = World::new();
    let repository = &world.repository;
    advance(&world, "blank", "one\n\ntwo\n");
    let base = advance(&world, "blocks", "{\n    a\n}\n{\n    b\n}\n");
    let service = world.serve();
    let mut caller = world.call(&service);
    let new = [
        ("blank", "one\n\nthree\n"),
        ("blocks", "{\n    a\n}\n{\n    c\n}\n{\n    b\n}\n"),
        ("f\u{fc}r", "new\n"),
        ("source", "changed\n"),
    ];
    changed_tree(&world, &mut caller, "t", &base, &new);
    assert_eq!(caller.state(&keep("t-keep", "t")), "kept");
    assert_eq!(caller.state(&join("t-join", "t")), "joined");
    let answer = caller.answer(&show("t-join"));
    let path = PathBuf::from(field(&answer, "path"));
    let shown = std::fs::read_to_string(&path).unwrap();
    let order = world.base().join("order");
    write(&order, "source\nf*\n");
    let mut through = Vec::new();
    for (key, value) in [
        ("diff.noprefix", "true"),
        ("diff.mnemonicPrefix", "true"),
        ("diff.indentHeuristic", "false"),
        ("diff.orderFile", order.to_str().unwrap()),
        ("diff.suppressBlankEmpty", "true"),
        ("core.quotePath", "false"),
        ("core.bigFileThreshold", "1"),
    ] {
        world.set(key, value);
        // The service writes the file again, and refuses to when its octets are others.
        std::fs::remove_file(&path).unwrap();
        if caller.answer(&show("t-join")) != answer {
            through.push(key);
        }
        git(repository, &["config", "--unset", key]);
        assert_eq!(caller.answer(&show("t-join")), answer);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), shown);
    }
    assert_eq!(through, [] as [&str; 0]);
}

/// How many commits in the repository are of the order `id`.
fn commits_of(world: &World, id: &str) -> usize {
    commits(world, id).len()
}

/// The commits in the repository that are of the order `id`, whether or not a ref holds them.
fn commits(world: &World, id: &str) -> Vec<String> {
    let objects = git(
        &world.repository,
        &[
            "cat-file",
            "--batch-all-objects",
            "--batch-check=%(objecttype) %(objectname)",
        ],
    );
    let line = format!("Order: {id}");
    objects
        .lines()
        .filter_map(|object| object.strip_prefix("commit "))
        .filter(|commit| {
            git(&world.repository, &["cat-file", "commit", commit])
                .lines()
                .any(|found| found == line)
        })
        .map(str::to_owned)
        .collect()
}

/// After a kill the order `line` with the id `id` ends with the one commit it ever made.
fn goes_on(world: &World, caller: &mut Caller, id: &str, line: &str, state: &str) {
    let seen = caller.state(&look(id));
    assert!(
        ["id-unknown", "interrupted", state].contains(&seen.as_str()),
        "{seen}"
    );
    let answer = caller.answer(line);
    assert_eq!(field(&answer, "state"), state, "{answer}");
    assert_eq!(caller.answer(line), answer);
    let commit = field(&answer, "commit");
    let held = git(
        &world.repository,
        &["rev-parse", &format!("refs/worktree-orders/{id}")],
    );
    if state != "conflict" {
        assert_eq!(held, commit);
    }
    assert_eq!(commits_of(world, id), 1, "{id}");
    let copies = world.base().join("state/worktree/orders/keeping");
    if let Ok(copies) = std::fs::read_dir(copies) {
        assert_eq!(copies.count(), 0);
    }
}

pub(crate) fn keep_kills() {
    let world = World::new();
    kill_at_every_call(
        &world,
        "keep",
        |id| {
            let service = world.serve();
            let mut caller = world.call(&service);
            let files = [("source", "changed\n"), ("ignored", "")];
            changed_tree(&world, &mut caller, id, &world.commit, &files);
        },
        |id| keep(&format!("k-{id}"), id),
        |id, caller| {
            let order = format!("k-{id}");
            goes_on(&world, caller, &order, &keep(&order, id), "kept");
        },
    );
}

pub(crate) fn join_kills() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let files = [("source", "changed\n")];
    changed_tree(&world, &mut caller, "t", &world.commit, &files);
    assert_eq!(caller.state(&keep("k", "t")), "kept");
    drop(caller);
    drop(service);
    for (name, state) in [("clean", "joined"), ("marks", "conflict")] {
        if state == "conflict" {
            advance(&world, "source", "of main\n");
        }
        kill_at_every_call(
            &world,
            name,
            |_| {},
            |id| join(id, "t"),
            |id, caller| goes_on(&world, caller, id, &join(id, "t"), state),
        );
    }
}

pub(crate) fn moved_base() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let first = joined(&world, &mut caller, "t", &[("source", "changed\n")]);
    assert_eq!(field(&first, "base"), world.commit);
    let tip = advance(&world, "of-main", "of main\n");
    let second = caller.answer(&join("again", "t"));
    assert_eq!(field(&second, "state"), "joined", "{second}");
    assert_eq!(field(&second, "base"), tip);
    assert_eq!(field(&second, "kept"), field(&first, "kept"));
    let commit = field(&second, "commit");
    assert_eq!(parents(&world, &commit), tip);
    assert_eq!(content(&world, &commit, "source"), "changed");
    assert_eq!(content(&world, &commit, "of-main"), "of main");
    assert_eq!(caller.answer(&join("t-join", "t")), first);
    for (id, base) in [("t-join", &world.commit), ("again", &tip)] {
        let seen = caller.answer(&look(id));
        assert_eq!(field(&seen, "base"), *base);
        assert_eq!(field(&seen, "tip"), tip);
    }

    // A join takes the commit that was kept last.
    std::fs::write(world.tree("t").join("source"), "changed again\n").unwrap();
    let kept = caller.answer(&keep("later", "t"));
    let third = caller.answer(&join("third", "t"));
    assert_eq!(field(&third, "kept"), field(&kept, "commit"));
    assert_eq!(caller.answer(&join("again", "t")), second);
}

pub(crate) fn conflict() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let files = [("source", "changed\n")];
    changed_tree(&world, &mut caller, "t", &world.commit, &files);
    let kept = field(&caller.answer(&keep("k", "t")), "commit");
    let tip = advance(&world, "source", "of main\n");
    let result = caller.answer(&join("j", "t"));
    assert_eq!(
        result,
        answered("join", "j", "conflict", "t") + &format!(r#","kept":"{kept}","base":"{tip}"}}"#)
    );
    assert_eq!(caller.answer(&join("j", "t")), result);
    assert_eq!(field(&caller.answer(&look("j")), "state"), "conflict");
    let refused = refusal("show", "j", "join-in-conflict");
    assert_eq!(caller.answer(&show("j")), refused);

    let made = caller.answer(&make_from("solve", "j"));
    assert_eq!(field(&made, "state"), "made", "{made}");
    let tree = world.tree("solve");
    let marked = std::fs::read_to_string(tree.join("source")).unwrap();
    assert!(marked.starts_with("<<<<<<< "), "{marked}");
    assert!(
        marked.contains("of main\n=======\nchanged\n>>>>>>> "),
        "{marked}"
    );
    std::fs::write(tree.join("source"), "both\n").unwrap();
    let solved = caller.answer(&keep("solved", "solve"));
    assert_eq!(field(&solved, "base"), tip, "{solved}");
    let commit = field(&solved, "commit");
    assert_eq!(parents(&world, &commit), tip, "no trace of the marks");
    let last = caller.answer(&join("j-2", "solve"));
    assert_eq!(field(&last, "state"), "joined", "{last}");
    assert_eq!(content(&world, &field(&last, "commit"), "source"), "both");
    assert_eq!(caller.state(&show("j-2")), "shown");
    assert_eq!(caller.state(&finish("solve")), "finished");

    // A tree starts from a kept commit or from a conflict, and from nothing else.
    for from in ["j-2", "t", "nobody"] {
        assert_eq!(caller.state(&make_from("x", from)), "start-unknown");
        assert_eq!(caller.state(&look("x")), "id-unknown", "{from}");
    }
    for other in [
        make_from("solve", "k"),
        make("solve", "refresh", &world.commit),
    ] {
        assert_eq!(caller.state(&other), "id-has-other-content");
    }
}

pub(crate) fn ids_and_trees() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let files = [("source", "changed\n")];
    changed_tree(&world, &mut caller, "a", &world.commit, &files);
    changed_tree(&world, &mut caller, "b", &world.commit, &[]);
    assert_eq!(caller.state(&join("j", "a")), "nothing-kept");
    assert_eq!(caller.state(&look("j")), "id-unknown");
    assert_eq!(caller.state(&keep("k", "a")), "kept");
    assert_eq!(caller.state(&join("j", "a")), "joined");
    for other in [
        keep("k", "b"),
        keep("a", "a"),
        keep("j", "a"),
        join("k", "a"),
        join("j", "b"),
        join("a", "a"),
        world.make("k"),
        world.make("j"),
        make_from("k", "k"),
    ] {
        assert_eq!(caller.state(&other), "id-has-other-content", "{other}");
    }
    for tree in ["nobody", "k", "j"] {
        assert_eq!(caller.state(&keep("x", tree)), "tree-unknown", "{tree}");
        assert_eq!(caller.state(&join("x", tree)), "tree-unknown", "{tree}");
    }
    assert_eq!(caller.state(&look("x")), "id-unknown");
    for step in ["k", "j"] {
        assert_eq!(caller.state(&finish(step)), "id-unknown", "{step}");
    }

    // An order that is refused stays open, and ends once the reason is gone.
    assert_eq!(caller.state(&keep("later", "b")), "nothing-to-keep");
    assert_eq!(caller.state(&look("later")), "interrupted");
    assert_eq!(caller.state(&join("j-b", "b")), "nothing-kept");
    write(&world.tree("b").join("added"), "");
    assert_eq!(caller.state(&keep("later", "b")), "kept");
}

pub(crate) fn attributes() {
    let world = World::new();
    let driver = world.base().join("driver");
    let started = world.base().join("started");
    let program = format!(
        "#!/bin/sh\necho driver >> '{}'\ncat \"$3\" > \"$2\"\n",
        started.display()
    );
    write(&driver, &program);
    set_mode(&driver, 0o755);
    let command = format!("'{}' %O %A %B", driver.display());
    world.change_setting("merge_drivers = []", "merge_drivers = ['mine']");
    world.set("merge.mine.driver", &command);
    advance(&world, "source", "of main\n");
    let service = world.serve();
    let mut caller = world.call(&service);
    // Neither does what the primary checkout says of files and no commit holds.
    let checkout = world.repository.join(".gitattributes");
    write(&checkout, "source merge=mine\nadded -diff\n");
    let tricks = |caller: &mut Caller, id: &str, attributes: &str| {
        let files = [("source", "changed\n"), (".gitattributes", attributes)];
        let result = joined(&world, caller, id, &files);
        assert_eq!(field(&result, "state"), "conflict", "{attributes}");
        assert_eq!(world.started(), "", "{attributes}");
    };

    // What the kept commit says of its files does not count.
    tricks(&mut caller, "driver", "source merge=mine\n");
    tricks(&mut caller, "union", "* merge=union\n");
    let files = [("added", "seen\n"), (".gitattributes", "added -diff\n")];
    joined(&world, &mut caller, "hidden", &files);
    let path = field(&caller.answer(&show("hidden-join")), "path");
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains("text A 000000 100644 added\n"), "{text}");
    assert!(text.contains("\n+seen\n"), "{text}");

    // What the base says counts from the next join on, also where the checkout says nothing.
    advance(&world, ".gitattributes", "added -diff\nsource merge=mine\n");
    write(&checkout, "");
    let result = caller.answer(&join("by-driver", "driver"));
    assert_eq!(field(&result, "state"), "conflict", "of the attributes");
    let files = [("source", "changed\n"), ("added", "unseen\n")];
    let result = joined(&world, &mut caller, "listed", &files);
    assert_eq!(field(&result, "state"), "joined", "{result}");
    assert!(world.started().ends_with("driver\n"));
    let path = field(&caller.answer(&show("listed-join")), "path");
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains("not-shown A 000000 100644 added\n"), "{text}");
    assert!(!text.contains("unseen"), "{text}");
}

/// A filter nobody listed that is set while the service runs refuses each of the three orders.
pub(crate) fn filters() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let files = [
        ("source", "changed\n"),
        (".gitattributes", "* filter=own\n"),
    ];
    let first = joined(&world, &mut caller, "t", &files);
    assert_eq!(field(&first, "state"), "joined", "{first}");
    let orders = [keep("k", "t"), join("j", "t"), show("t-join")];
    let filter = world.base().join("filter");
    world.program(&filter);
    for part in ["clean", "smudge", "process"] {
        let key = format!("filter.own.{part}");
        world.set(&key, filter.to_str().unwrap());
        let states = orders.each_ref().map(|order| caller.state(order));
        assert_eq!(states, ["filter-not-allowed"; 3], "{part}");
        git(&world.repository, &["config", "--unset", &key]);
    }
    assert_eq!(world.started(), "");
    let states = orders.each_ref().map(|order| caller.state(order));
    assert_eq!(states, ["kept", "joined", "shown"]);
}

/// The repository asks for a signature on every commit.
pub(crate) fn signatures() {
    let world = World::new();
    let signer = world.base().join("signer");
    world.program(&signer);
    world.set("commit.gpgsign", "true");
    world.set("gpg.program", signer.to_str().unwrap());
    let service = world.serve();
    let mut caller = world.call(&service);
    let files = [("source", "changed\n")];
    changed_tree(&world, &mut caller, "t", &world.commit, &files);
    for (order, state) in [(keep("k", "t"), "kept"), (join("j", "t"), "joined")] {
        let answer = caller.answer(&order);
        assert_eq!(field(&answer, "state"), state, "{answer}");
        let commit = field(&answer, "commit");
        let commit = git(&world.repository, &["cat-file", "commit", &commit]);
        assert!(!commit.contains("gpgsig"), "{commit}");
    }
    assert_eq!(world.started(), "");
}

/// A ref of the service's name that leads to another name is neither followed nor replaced.
pub(crate) fn other_refs() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let files = [("source", "changed\n")];
    changed_tree(&world, &mut caller, "t", &world.commit, &files);
    let ours = "refs/worktree-orders/k";
    let refs = |options: &[&str]| git(&world.repository, options);
    refs(&["symbolic-ref", ours, "refs/heads/other"]);
    for _ in 0..2 {
        let refused = refusal("keep", "k", "commit-not-made");
        assert_eq!(caller.answer(&keep("k", "t")), refused);
        assert_eq!(refs(&["branch", "--list", "other"]), "");
        assert_eq!(refs(&["symbolic-ref", ours]), "refs/heads/other");
    }
    refs(&["symbolic-ref", "--delete", ours]);
    let kept = caller.answer(&keep("k", "t"));
    assert_eq!(field(&kept, "state"), "kept", "{kept}");
    assert_eq!(refs(&["rev-parse", ours]), field(&kept, "commit"));
}

/// What a Git process leaves that is killed while it writes the ref of a commit.
pub(crate) fn locked_ref() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let files = [("source", "changed\n")];
    let tree = changed_tree(&world, &mut caller, "t", &world.commit, &files);
    for (order, id, line, state) in [
        ("keep", "k", keep("k", "t"), "kept"),
        ("join", "j", join("j", "t"), "joined"),
    ] {
        let lock = world.repository.join(".git/refs/worktree-orders");
        let lock = lock.join(format!("{id}.lock"));
        write(&lock, "");
        for _ in 0..2 {
            assert_eq!(caller.answer(&line), refusal(order, id, "ref-locked"));
            assert_eq!(caller.state(&look(id)), "interrupted");
        }
        assert!(lock.exists(), "it may be of somebody who still writes");
        // The commit is made and saved, and stays that of the order.
        write(&tree.join("source"), "changed again\n");
        std::fs::remove_file(&lock).unwrap();
        let answer = caller.answer(&line);
        assert_eq!(field(&answer, "state"), state, "{answer}");
        assert_eq!(commits_of(&world, id), 1);
        let commit = field(&answer, "commit");
        assert_eq!(content(&world, &commit, "source"), "changed");
    }
}

/// A ref below the name of an order is not the one that holds its commit, whatever it names.
pub(crate) fn refs_below() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let files = [("source", "changed\n")];
    changed_tree(&world, &mut caller, "t", &world.commit, &files);
    let refs = |options: &[&str]| git(&world.repository, options);
    for (id, same) in [("other", false), ("same", true)] {
        let line = keep(id, "t");
        // The commit is made and saved, and no ref holds it.
        let lock = format!(".git/refs/worktree-orders/{id}.lock");
        let lock = world.repository.join(lock);
        write(&lock, "");
        assert_eq!(caller.state(&line), "ref-locked");
        std::fs::remove_file(&lock).unwrap();
        let commit = commits(&world, id).remove(0);
        let held = if same { &commit } else { &world.commit };
        let below = format!("refs/worktree-orders/{id}/x");
        refs(&["update-ref", &below, held]);
        for _ in 0..2 {
            let refused = refusal("keep", id, "commit-not-made");
            assert_eq!(caller.answer(&line), refused);
            assert_eq!(caller.state(&look(id)), "interrupted");
            let format = "--format=%(refname) %(objectname)";
            let name = format!("refs/worktree-orders/{id}");
            let found = refs(&["for-each-ref", format, &name]);
            assert_eq!(found, format!("{below} {held}"));
        }
        refs(&["update-ref", "-d", &below]);
        let kept = caller.answer(&line);
        assert_eq!(field(&kept, "state"), "kept", "{kept}");
        assert_eq!(field(&kept, "commit"), commit);
        let own = format!("refs/worktree-orders/{id}");
        assert_eq!(refs(&["rev-parse", &own]), commit);
    }
}

/// A step that was interrupted is decided once its commit is made. It ends with that commit then,
/// and before with what the tree holds when it is sent again.
pub(crate) fn decided() {
    let world = World::new();
    world.change_setting("git_seconds = 1000", "git_seconds = 5");
    let tree = {
        let service = world.serve();
        let files = [("source", "first\n")];
        let mut caller = world.call(&service);
        changed_tree(&world, &mut caller, "t", &world.commit, &files)
    };
    let source = tree.join("source");
    // The answer of the order `line`, sent again after the time limit ended its call of `verb`.
    let again = |verb: &str, id: &str, line: &str, decided: bool, meanwhile: &dyn Fn()| {
        let gate = TcpListener::bind("127.0.0.1:0").unwrap();
        let service = world
            .start(&format!("stall:{verb}"), Some(gate.local_addr().unwrap()))
            .unwrap();
        let mut caller = world.call(&service);
        assert_eq!(caller.state(line), "time-limit");
        drop(gate);
        let looks = |caller: &mut Caller| {
            let seen = caller.answer(&look(id));
            assert_eq!(field(&seen, "state"), "interrupted", "{seen}");
            assert_eq!(field(&seen, "decided"), decided.to_string(), "{seen}");
            assert_eq!(field(&seen, "commit"), "", "{seen}");
        };
        looks(&mut caller);
        meanwhile();
        looks(&mut caller);
        let answer = caller.answer(line);
        assert!(!answer.contains("decided"), "{answer}");
        assert_eq!(caller.answer(line), answer);
        assert_eq!(commits(&world, id), [field(&answer, "commit")]);
        answer
    };
    let holds = |answer: &str| {
        assert_eq!(field(answer, "state"), "kept", "{answer}");
        content(&world, &field(answer, "commit"), "source")
    };

    let kept = again("write-tree", "before", &keep("before", "t"), false, &|| {
        write(&source, "second\n");
    });
    assert_eq!(holds(&kept), "second");
    let kept = again("update-ref", "after", &keep("after", "t"), true, &|| {
        write(&source, "third\n");
    });
    assert_eq!(holds(&kept), "second");
    // A commit that is gone is made again, from the files as they are by then.
    let kept = again("update-ref", "gone", &keep("gone", "t"), true, &|| {
        write(&source, "fourth\n");
        let commit = commits(&world, "gone").remove(0);
        let (directory, file) = commit.split_at(2);
        let objects = world.repository.join(".git/objects");
        std::fs::remove_file(objects.join(directory).join(file)).unwrap();
    });
    assert_eq!(holds(&kept), "fourth");

    let mut tip = world.commit.clone();
    for (verb, id, decided) in [
        ("merge-tree", "join-before", false),
        ("update-ref", "join-after", true),
    ] {
        let joined = again(verb, id, &join(id, "t"), decided, &|| {
            advance(&world, id, "of main\n");
        });
        assert_eq!(field(&joined, "state"), "joined", "{joined}");
        assert_eq!(field(&joined, "base"), tip);
        assert_eq!(field(&joined, "kept"), field(&kept, "commit"));
        tip = git(&world.repository, &["rev-parse", "HEAD"]);
    }
}

pub(crate) fn merge_settings() {
    let world = World::new();
    let merges = |key: &str, value: &str| world.set(key, value);
    let unset = |key: &str| {
        git(&world.repository, &["config", "--unset", key]);
    };
    // A driver nobody listed, and one whose command names a file of whatever is merged.
    let refused = |key: &str| {
        let (code, message) = world.not_started("");
        assert_eq!(code, "merge-driver-not-allowed");
        assert!(message.contains(key), "{message}");
    };
    merges("merge.mine.driver", "/bin/true %A");
    refused("merge.mine.driver");
    world.change_setting("merge_drivers = []", "merge_drivers = ['mine']");
    merges("merge.mine.driver", "./driver %A");
    refused("merge.mine.driver");
    merges("merge.mine.driver", "/bin/true %A");
    merges("merge.default", "union");
    refused("merge.default");
    unset("merge.default");

    // The same at a `join`, once the service runs.
    let main = git(&world.repository, &["rev-parse", "HEAD"]);
    let service = world.serve();
    let mut caller = world.call(&service);
    let files = [("source", "changed\n")];
    changed_tree(&world, &mut caller, "t", &main, &files);
    assert_eq!(caller.state(&keep("k", "t")), "kept");
    advance(&world, "source", "original\r\n");
    let tip = advance(&world, ".gitattributes", "source text\n");
    for (key, value) in [
        ("merge.default", "union"),
        ("merge.other.driver", "/bin/true %A"),
    ] {
        merges(key, value);
        let refused = refusal("join", "j", "merge-driver-not-allowed");
        assert_eq!(caller.answer(&join("j", "t")), refused, "{key}");
        assert_eq!(caller.state(&look("j")), "interrupted");
        unset(key);
    }
    // With renormalization the two would not touch the same line.
    merges("merge.renormalize", "true");
    let result = caller.answer(&join("j", "t"));
    assert_eq!(field(&result, "state"), "conflict", "{result}");
    assert_eq!(field(&result, "base"), tip);
}

pub(crate) fn links_and_repositories() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let files = [("source", "changed\n")];
    let tree = changed_tree(&world, &mut caller, "t", &world.commit, &files);
    git(&tree, &["add", "source"]);
    let index = world.repository.join(".git/worktrees/t/index");
    let before = std::fs::read(&index).unwrap();
    let refuses = |caller: &mut Caller, name: &str| {
        let refused = refusal("keep", "k", name);
        assert_eq!(caller.answer(&keep("k", "t")), refused);
        assert_eq!(caller.state(&look("k")), "interrupted");
        assert_eq!(std::fs::read(&index).unwrap(), before);
        assert_eq!(commits_of(&world, "k"), 0);
    };

    let link = tree.join("deep/link");
    std::fs::create_dir(tree.join("deep")).unwrap();
    symlink("../source", &link).unwrap();
    refuses(&mut caller, "link-in-tree");
    std::fs::remove_file(&link).unwrap();
    symlink("/", &link).unwrap();
    refuses(&mut caller, "link-in-tree");
    std::fs::remove_file(&link).unwrap();

    let nested = tree.join("deep/nested");
    std::fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-b", "main"]);
    refuses(&mut caller, "repository-in-tree");
    write(&nested.join("file"), "");
    git(&nested, &["add", "."]);
    git(&nested, &["commit", "-m", "nested"]);
    refuses(&mut caller, "repository-in-tree");
    std::fs::remove_dir_all(&nested).unwrap();
    write(&nested.join(".git"), "gitdir: /nowhere\n");
    refuses(&mut caller, "repository-in-tree");
    std::fs::remove_dir_all(&nested).unwrap();

    let pipe = tree.join("deep/pipe");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    refuses(&mut caller, "file-not-regular");
    std::fs::remove_file(&pipe).unwrap();

    // Neither is looked for in what Git ignores; each of its files is counted.
    let ignored = tree.join("deep/ignored");
    std::fs::create_dir(&ignored).unwrap();
    symlink("/", ignored.join("link")).unwrap();
    write(&ignored.join("nested/.git/config"), "");
    write(&ignored.join("nested/file"), "");
    let kept = caller.answer(&keep("k", "t"));
    assert_eq!(field(&kept, "ignored"), "3", "{kept}");
    let commit = field(&kept, "commit");
    assert_eq!(
        git(
            &world.repository,
            &["diff-tree", "-r", "--name-only", "--no-commit-id", &commit]
        ),
        "source"
    );

    // Also when the base already holds one.
    symlink("source", world.repository.join("link")).unwrap();
    git(&world.repository, &["add", "link"]);
    git(&world.repository, &["commit", "-m", "link"]);
    git(&world.repository, &["push", "--quiet", "origin", "main"]);
    let linked = git(&world.repository, &["rev-parse", "HEAD"]);
    changed_tree(&world, &mut caller, "linked", &linked, &files);
    assert_eq!(caller.state(&keep("k-2", "linked")), "link-in-tree");
    let module = format!("160000,{linked},module");
    git(
        &world.repository,
        &["update-index", "--add", "--cacheinfo", &module],
    );
    git(&world.repository, &["rm", "--quiet", "link"]);
    git(&world.repository, &["commit", "-m", "module"]);
    git(&world.repository, &["push", "--quiet", "origin", "main"]);
    let module = git(&world.repository, &["rev-parse", "HEAD"]);
    changed_tree(&world, &mut caller, "module", &module, &files);
    assert_eq!(caller.state(&keep("k-3", "module")), "repository-in-tree");
}

pub(crate) fn lease() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let files = [("source", "changed\n")];
    let tree = changed_tree(&world, &mut caller, "t", &world.commit, &files);
    let session = ["--path", tree.to_str().unwrap(), "--session", "somebody"];
    world.ok(&[&["hook", "session-start"], &session[..]].concat());
    let refused = refusal("keep", "k", "tree-in-use");
    assert_eq!(caller.answer(&keep("k", "t")), refused);
    assert_eq!(commits_of(&world, "k"), 0);
    world.ok(&[&["hook", "session-end"], &session[..]].concat());
    assert_eq!(caller.state(&keep("k", "t")), "kept");
}

/// The number of files at any depth below `directory`.
fn files_below(directory: &Path) -> usize {
    std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                files_below(&entry.path())
            } else {
                1
            }
        })
        .sum()
}

/// The repository holds nothing of a refused `keep`, and all that an ended one is made of.
pub(crate) fn refused_objects() {
    let world = World::new();
    world.change_setting("keep_files = 1000", "keep_files = 2");
    world.change_setting("keep_bytes = 100000", "keep_bytes = 10");
    // Git writes each of these contents into a pack, not into a file of its own.
    world.set("core.bigFileThreshold", "1");
    let objects = || files_below(&world.repository.join(".git/objects"));
    let service = world.serve();
    let mut caller = world.call(&service);
    let files = [("source", "12345"), ("deep/added", "123456")];
    let tree = changed_tree(&world, &mut caller, "t", &world.commit, &files);
    let before = objects();
    let refused = refusal("keep", "k", "keep-too-large");
    assert_eq!(caller.answer(&keep("k", "t")), refused);
    assert_eq!(objects(), before);
    write(&tree.join("deep/added"), "12345");
    std::fs::remove_file(tree.join("second")).unwrap();
    let refused = refusal("keep", "k", "keep-too-many-files");
    assert_eq!(caller.answer(&keep("k", "t")), refused);
    assert_eq!(objects(), before);
    write(&tree.join("second"), "second\n");
    drop(caller);
    drop(service);

    // A lease that comes while the files are read refuses as well.
    let gate = TcpListener::bind("127.0.0.1:0").unwrap();
    let service = world
        .start("wait:write-tree", Some(gate.local_addr().unwrap()))
        .unwrap();
    let mut caller = world.call(&service);
    let hook = |hook: &str| {
        let session = ["--path", tree.to_str().unwrap(), "--session", "somebody"];
        world.ok(&[&["hook", hook], &session[..]].concat());
    };
    let mut keep_while = |meanwhile: &dyn Fn()| {
        caller.send(&keep("k", "t")).unwrap();
        let mut git = at_the_gate(&gate);
        git.read_exact(&mut [0; 4]).unwrap();
        meanwhile();
        drop(git);
        caller.read().unwrap()
    };
    let refused = refusal("keep", "k", "tree-in-use");
    assert_eq!(keep_while(&|| hook("session-start")), refused);
    assert_eq!(objects(), before);
    hook("session-end");
    let kept = keep_while(&|| ());
    assert_eq!(field(&kept, "state"), "kept", "{kept}");
    assert!(objects() > before);
    let commit = field(&kept, "commit");
    assert_eq!(content(&world, &commit, "source"), "12345");
    assert_eq!(content(&world, &commit, "deep/added"), "12345");
    git(&world.repository, &["fsck", "--strict"]);
}

pub(crate) fn bounds() {
    let world = World::new();
    world.change_setting("keep_files = 1000", "keep_files = 2");
    world.change_setting("keep_bytes = 100000", "keep_bytes = 10");
    world.change_setting("commits = 1000", "commits = 2");
    let service = world.serve();
    let mut caller = world.call(&service);
    let files = [("source", "12345"), ("added", "123456")];
    let tree = changed_tree(&world, &mut caller, "t", &world.commit, &files);
    let refused = refusal("keep", "k", "keep-too-large");
    assert_eq!(caller.answer(&keep("k", "t")), refused);
    std::fs::write(tree.join("added"), "12345").unwrap();
    // A deleted file is a changed one and has no bytes.
    std::fs::remove_file(tree.join("second")).unwrap();
    let refused = refusal("keep", "k", "keep-too-many-files");
    assert_eq!(caller.answer(&keep("k", "t")), refused);
    assert_eq!(commits_of(&world, "k"), 0);
    std::fs::write(tree.join("second"), "second\n").unwrap();
    assert_eq!(caller.state(&keep("k", "t")), "kept", "both at the bound");

    let first = caller.answer(&join("j", "t"));
    assert_eq!(field(&first, "state"), "joined");
    let refused = refusal("join", "j-2", "too-many-commits");
    assert_eq!(caller.answer(&join("j-2", "t")), refused);
    assert_eq!(caller.state(&keep("k-2", "t")), "too-many-commits");
    assert_eq!(caller.answer(&join("j", "t")), first);
    git(
        &world.repository,
        &["update-ref", "-d", "refs/worktree-orders/j"],
    );
    assert_eq!(caller.state(&join("j-2", "t")), "joined");
    assert_eq!(caller.state(&keep("k-2", "t")), "too-many-commits");
    drop(caller);
    drop(service);

    // The ids are of one length, so the files that show the joins are too.
    world.change_setting("commits = 2", "commits = 1000");
    let service = world.serve();
    let mut caller = world.call(&service);
    let path = field(&caller.answer(&show("j-2")), "path");
    let text = std::fs::read_to_string(path).unwrap();
    let whole = text.len();
    let parts: Vec<&str> = text.split("\ndiff --git ").skip(1).collect();
    assert_eq!(parts.len(), 2, "{text}");
    let last = parts.len() - 1;
    let longest = parts
        .iter()
        .enumerate()
        .map(|(at, part)| "diff --git ".len() + part.len() + usize::from(at != last))
        .max()
        .unwrap();
    assert_eq!(caller.state(&join("j-3", "t")), "joined");
    assert_eq!(caller.state(&join("j-4", "t")), "joined");
    drop(caller);
    drop(service);
    for (from, to, id, state) in [
        (
            "show_file_bytes = 10000".to_owned(),
            format!("show_file_bytes = {}", longest - 1),
            "j-3",
            "show-file-too-large",
        ),
        (
            format!("show_file_bytes = {}", longest - 1),
            format!("show_file_bytes = {longest}"),
            "j-3",
            "shown",
        ),
        (
            "show_bytes = 100000".to_owned(),
            format!("show_bytes = {}", whole - 1),
            "j-4",
            "show-too-large",
        ),
        (
            format!("show_bytes = {}", whole - 1),
            format!("show_bytes = {whole}"),
            "j-4",
            "shown",
        ),
    ] {
        world.change_setting(&from, &to);
        let service = world.serve();
        assert_eq!(world.call(&service).state(&show(id)), state, "{to}");
    }
    let shown = world.base().join("state/worktree/orders/shown");
    assert_eq!(std::fs::read_dir(shown).unwrap().count(), 3);
}

pub(crate) fn settings() {
    let world = World::new();
    let path = world.base().join("serve.toml");
    let whole = std::fs::read_to_string(&path).unwrap();
    let start_with = |settings: &str| {
        std::fs::write(&path, settings).unwrap();
        refused_start(world.service(""))
    };
    for name in [
        "merge_drivers",
        "author_name",
        "author_email",
        "keep_files",
        "keep_bytes",
        "commits",
        "show_file_bytes",
        "show_bytes",
    ] {
        let line = whole
            .lines()
            .find(|line| line.starts_with(&format!("{name} = ")))
            .unwrap();
        let (code, message) = start_with(&whole.replace(line, ""));
        assert_eq!(code, "settings-invalid", "{name}");
        assert!(message.contains(name), "{message}");
        if line.ends_with(|last: char| last.is_ascii_digit()) {
            let (code, _) = start_with(&whole.replace(line, &format!("{name} = 0")));
            assert_eq!(code, "settings-invalid", "{name}");
        }
    }
    let (code, _) = start_with(&whole.replace("'Order Service'", "'Order <Service>'"));
    assert_eq!(code, "author-not-allowed");
}

/// A program checks what a join made, and goes on from it, in a tree of its own.
pub(crate) fn from_a_join() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let repository = &world.repository;
    let base = advance(&world, "of-main", "of main\n");
    let one = joined(&world, &mut caller, "t", &[("source", "changed\n")]);
    assert_eq!(field(&one, "base"), base);
    let one = field(&one, "commit");

    // The first version starts no tree there, and leaves the id free.
    let first = make_from("check", "t-join");
    assert_eq!(caller.state(&first), "start-unknown");
    assert_eq!(caller.state(&look("check")), "id-unknown");
    let made = caller.answer(&two(&first));
    let tree = world.tree("check");
    let start = r#"{"version":2,"service":"worktree","ok":true,"order":"make","id":"check""#;
    let path = tree.display();
    let expected = format!(r#"{start},"state":"made","commit":"{one}","path":"{path}"}}"#);
    assert_eq!(made, expected);
    assert_eq!(caller.answer(&two(&first)), made);
    assert_eq!(two(&caller.answer(&first)), made, "it is the same order");
    let seen = made.replace(r#""make""#, r#""look""#);
    assert_eq!(caller.answer(&two(&look("check"))), seen);
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), one);
    assert_eq!(git(&tree, &["status", "--porcelain"]), "");
    for (path, held) in [("source", "changed\n"), ("of-main", "of main\n")] {
        assert_eq!(std::fs::read_to_string(tree.join(path)).unwrap(), held);
    }

    // What is kept from it stands on the commit of the join, as on a kept one, and the next join
    // has the change of both.
    write(&tree.join("second"), "checked\n");
    let kept = caller.answer(&keep("check-keep", "check"));
    assert_eq!(field(&kept, "base"), one, "{kept}");
    assert_eq!(parents(&world, &field(&kept, "commit")), one);
    let later = advance(&world, "of-main", "later\n");
    let both = caller.answer(&join("check-join", "check"));
    assert_eq!(field(&both, "state"), "joined", "{both}");
    let both = field(&both, "commit");
    assert_eq!(parents(&world, &both), later);
    for (path, held) in [
        ("source", "changed"),
        ("second", "checked"),
        ("of-main", "later"),
    ] {
        assert_eq!(content(&world, &both, path), held);
    }
    assert_eq!(caller.state(&finish("check")), "finished");
    let held = git(repository, &["rev-parse", "refs/worktree-orders/t-join"]);
    assert_eq!(held, one, "the commit stays held");

    // A tree starts from a join that ended, and from nothing else of an id.
    let open = "UPDATE typed_steps_1 SET ended=NULL WHERE id='check-join'";
    assert_eq!(world.registry().execute(open, []).unwrap(), 1);
    for from in ["check-join", "check", "nobody"] {
        let refused = caller.state(&two(&make_from("x", from)));
        assert_eq!(refused, "start-unknown", "{from}");
        assert_eq!(caller.state(&look("x")), "id-unknown", "{from}");
    }
}

pub(crate) fn from_a_join_kills() {
    let world = World::new();
    let files = [("source", "changed\n")];
    let one = joined(&world, &mut world.call(&world.serve()), "t", &files);
    let one = field(&one, "commit");
    let order = |id: &str| two(&make_from(id, "t-join"));
    kill_at_every_call(
        &world,
        "of-join",
        |_| {},
        order,
        |id, caller| {
            let seen = caller.settled(id);
            assert!(["id-unknown", "interrupted"].contains(&seen.as_str()));
            let made = caller.answer(&order(id));
            assert_eq!(field(&made, "state"), "made", "{made}");
            assert_eq!(field(&made, "commit"), one);
            let tree = world.tree(id);
            assert_eq!(git(&tree, &["rev-parse", "HEAD"]), one);
            assert_eq!(git(&tree, &["status", "--porcelain"]), "");
            let source = std::fs::read_to_string(tree.join("source")).unwrap();
            assert_eq!(source, "changed\n");
            assert_eq!(caller.answer(&order(id)), made);
        },
    );
}
