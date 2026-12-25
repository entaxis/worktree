//! A program reads whole files at the commit an order left (`orders/2`).

use super::land::two;
use super::work::{advance, field, join, joined, keep, make_from, sha256, show, write};
use super::{Caller, World, finish, git, kill_at_every_call, look, make, refusal};
use std::fmt::Write as _;
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::path::PathBuf;

/// A checkout has other line ends than what Git stores.
const ATTRIBUTES: &str = "* text eol=crlf\ncr -text\n";

/// The order for `files` at what `from` left.
fn files(id: &str, from: &str, files: &[&str]) -> String {
    let files = serde_json::to_string(files).unwrap();
    format!(r#"{{"version":2,"order":"show","id":"{id}","from":"{from}","files":{files}}}"#)
}

fn place(world: &World, id: &str) -> PathBuf {
    world
        .base()
        .join(format!("state/worktree/orders/shown/{id}"))
}

/// The answer to an order of `id` that wrote `text` from `commit`, once the file is that.
fn written(world: &World, id: &str, commit: &str, text: &str) -> String {
    let path = place(world, id);
    let found = String::from_utf8(std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(found, text);
    format!(
        r#"{{"version":2,"service":"worktree","ok":true,"order":"show","id":"{id}","state":"shown","commit":"{commit}","path":"{}","length":{},"sha256":"{}"}}"#,
        path.display(),
        text.len(),
        sha256(&path)
    )
}

/// The file that shows `parts`: for each its word, its path and what it holds.
fn text(id: &str, commit: &str, parts: &[(&str, &str, &str)]) -> String {
    let count = parts.len();
    let mut head = format!("worktree-files/1\nfiles {id}\ncommit {commit}\ncount {count}\n");
    let mut contents = String::new();
    for (word, path, content) in parts {
        let mut lines = 0;
        if *word == "text" {
            lines = content.matches('\n').count() + 1;
            contents.push_str(content);
            contents.push('\n');
        }
        writeln!(head, "{word} {lines} {path}").unwrap();
    }
    head + "\n" + &contents
}

/// Read `parts` at what `from` left, twice, and once more after somebody changed the file.
fn reads(
    world: &World,
    caller: &mut Caller,
    from: &str,
    commit: &str,
    parts: &[(&str, &str, &str)],
) {
    let id = format!("{from}-files");
    let names: Vec<&str> = parts.iter().map(|(_, path, _)| *path).collect();
    let order = files(&id, from, &names);
    let answer = caller.answer(&order);
    let whole = text(&id, commit, parts);
    assert_eq!(answer, written(world, &id, commit, &whole), "{from}");
    assert_eq!(caller.answer(&order), answer);
    std::fs::write(place(world, &id), "of somebody").unwrap();
    assert_eq!(caller.answer(&order), answer);
    assert_eq!(answer, written(world, &id, commit, &whole), "{from}");
}

/// Commit on the base branch what a commit can hold beside plain files, and publish it.
fn mixed(world: &World) -> String {
    let repository = &world.repository;
    write(&repository.join("deep/er/lines"), "one\ntwo");
    write(&repository.join("empty"), "");
    write(&repository.join("a [b] *?\\"), "strange\n");
    write(&repository.join("größe"), "ü\n");
    write(&repository.join("cr"), "a\r\nb\r\n");
    write(&repository.join("zero"), "a\0b\n");
    std::fs::write(repository.join("latin"), b"\xe4\n").unwrap();
    write(&repository.join("program"), "#!/bin/sh\n");
    super::set_mode(&repository.join("program"), 0o755);
    write(&repository.join("long"), &"x".repeat(10_001));
    write(&repository.join("longest"), &"x".repeat(10_000));
    write(&repository.join(".gitattributes"), ATTRIBUTES);
    symlink("source", repository.join("link")).unwrap();
    symlink("deep", repository.join("way")).unwrap();
    git(repository, &["add", "."]);
    let module = format!("160000,{},module", world.commit);
    git(
        repository,
        &["update-index", "--add", "--cacheinfo", &module],
    );
    git(repository, &["commit", "-m", "mixed"]);
    git(repository, &["push", "--quiet", "origin", "main"]);
    git(repository, &["rev-parse", "HEAD"])
}

pub(crate) fn whole_way() {
    let world = World::new();
    let commit = mixed(&world);
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&make("t", "refresh", &commit)), "made");
    let parts = [
        ("text", "source", "original\n"),
        ("text", "deep/er/lines", "one\ntwo"),
        ("gone", "deep/er", ""),
        ("gone", "deep", ""),
        ("gone", "deep/er/lines/more", ""),
        ("gone", "deep/nothing", ""),
        ("gone", "nothing/at/all", ""),
        ("gone", "DEEP/er/lines", ""),
        ("text", "empty", ""),
        ("text", "a [b] *?\\", "strange\n"),
        ("gone", "*", ""),
        ("gone", ":(top)source", ""),
        ("text", "größe", "ü\n"),
        ("text", "cr", "a\r\nb\r\n"),
        ("not-text", "zero", ""),
        ("not-text", "latin", ""),
        ("text", "program", "#!/bin/sh\n"),
        ("too-large", "long", ""),
        ("text", "longest", &"x".repeat(10_000)),
        // What a link names is not read, whatever it leads to.
        ("gone", "link", ""),
        ("gone", "way", ""),
        ("gone", "way/er/lines", ""),
        ("gone", "module", ""),
        ("gone", "module/source", ""),
        ("text", ".gitattributes", ATTRIBUTES),
    ];
    reads(&world, &mut caller, "t", &commit, &parts);
    let mode = std::fs::metadata(place(&world, "t-files")).unwrap().mode();
    assert_eq!(mode & 0o7777, 0o600);
    let shown = std::fs::read_dir(place(&world, "")).unwrap();
    assert_eq!(shown.count(), 1, "nothing half written stays");

    // The commit counts, not what stands in the tree or on the branch by now.
    write(&world.tree("t").join("source"), "changed\n");
    advance(&world, "source", "of main\n");
    reads(&world, &mut caller, "t", &commit, &parts[..3]);

    // No order is saved: the id asks for other files, and is free for a tree.
    let id = "twice";
    assert_eq!(caller.state(&files(id, "t", &["source"])), "shown");
    let other = caller.answer(&files(id, "t", &["second"]));
    let second = text(id, &commit, &[("text", "second", "second\n")]);
    assert_eq!(other, written(&world, id, &commit, &second));
    for (kind, line) in [("look", look(id)), ("show", show(id))] {
        assert_eq!(caller.answer(&line), refusal(kind, id, "id-unknown"));
    }
    assert_eq!(caller.state(&make(id, "refresh", &commit)), "made");
    let refused = two(&refusal("show", id, "id-has-other-content"));
    assert_eq!(caller.answer(&files(id, "t", &["source"])), refused);

    // Also at what a finished tree started from, and when nothing of it stands any more.
    assert_eq!(caller.state(&finish("t")), "finished");
    reads(&world, &mut caller, "t", &commit, &parts[..1]);
    std::fs::remove_dir_all(world.tree("t")).unwrap();
    reads(&world, &mut caller, "t", &commit, &parts[..2]);
}

/// The files of a kept commit, of a join, and of a conflict with its marks.
pub(crate) fn starts() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let changed = [("source", "changed\n"), ("added", "new\n")];
    let one = joined(&world, &mut caller, "t", &changed);
    let kept = field(&one, "kept");
    let parts = [("text", "source", "changed\n"), ("text", "added", "new\n")];
    reads(&world, &mut caller, "t-keep", &kept, &parts);
    reads(
        &world,
        &mut caller,
        "t-join",
        &field(&one, "commit"),
        &parts,
    );
    let first = caller.answer(&show("t-join"));
    assert_eq!(super::state(&first), "shown");

    advance(&world, "source", "of main\n");
    assert_eq!(caller.state(&join("against", "t")), "conflict");
    let made = caller.answer(&make_from("solve", "against"));
    let marks = field(&made, "commit");
    let source = git(&world.repository, &["show", &format!("{marks}:source")]) + "\n";
    assert!(source.starts_with("<<<<<<< "), "{source}");
    let marked = [("text", "source", source.as_str()), parts[1]];
    for from in ["against", "solve"] {
        reads(&world, &mut caller, from, &marks, &marked);
    }

    // What has not ended has left nothing, and a landing brings what its join has.
    let open = |table: &str, change: &str, id: &str| {
        let open = format!("UPDATE {table} SET {change} WHERE id='{id}'");
        assert_eq!(world.registry().execute(&open, []).unwrap(), 1);
    };
    open("typed_steps_1", "ended=NULL", "against");
    open("typed_orders_1", "path=NULL", "solve");
    let unknown = two(&refusal("show", "x", "start-unknown"));
    for from in ["against", "solve", "nobody"] {
        assert_eq!(caller.answer(&files("x", from, &["source"])), unknown);
    }
    let taken = two(&refusal("show", "t-join", "id-has-other-content"));
    assert_eq!(caller.answer(&files("t-join", "t", &["source"])), taken);
    assert_eq!(caller.answer(&show("t-join")), first);

    // The repository lost the commit.
    let lost = format!("commit_id='{}'", "1".repeat(40));
    open("typed_steps_1", &lost, "t-keep");
    let refused = two(&refusal("show", "x", "commit-unknown"));
    assert_eq!(caller.answer(&files("x", "t-keep", &["source"])), refused);
    assert!(!place(&world, "x").exists());

    // The file cannot be written.
    std::fs::create_dir(place(&world, "x")).unwrap();
    let refused = two(&refusal("show", "x", "join-not-shown"));
    assert_eq!(caller.answer(&files("x", "t-join", &["source"])), refused);
    std::fs::remove_dir(place(&world, "x")).unwrap();
    assert_eq!(caller.state(&files("x", "t-join", &["source"])), "shown");
}

pub(crate) fn forms() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&make("t", "refresh", &world.commit)), "made");
    let refused = |name: &str| two(&refusal("show", "x", name));
    let long = "a/".repeat(512) + "b";
    for path in [
        "",
        "/",
        "/source",
        "//source",
        "source/",
        "a//b",
        ".",
        "..",
        "./source",
        "a/./b",
        "../b",
        "a/..",
        "a/../source",
        ".git",
        ".git/config",
        "a/.git",
        "a/.git/b",
        "a\nb",
        "a\tb",
        "a\0",
        "a\u{7f}",
        "a\u{85}b",
        &long,
    ] {
        let answer = caller.answer(&files("x", "t", &["source", path]));
        assert_eq!(answer, refused("files-not-allowed"), "{path:?}");
    }
    let many: Vec<String> = (0..33).map(|number| format!("n{number}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    for list in [&many[..], &[], &["a", "b", "a"]] {
        let answer = caller.answer(&files("x", "t", list));
        assert_eq!(answer, refused("files-not-allowed"), "{list:?}");
    }
    let parts: Vec<(&str, &str, &str)> = many[..32].iter().map(|n| ("gone", *n, "")).collect();
    reads(&world, &mut caller, "t", &world.commit, &parts);
    let allowed = ["a".repeat(1024), "..a/.gitignore/.git~".into(), "-".into()];
    let allowed: Vec<(&str, &str, &str)> = allowed.iter().map(|n| ("gone", &**n, "")).collect();
    reads(&world, &mut caller, "t", &world.commit, &allowed);

    for (line, name) in [
        (files("x", "T", &["source"]), "id-not-allowed"),
        (
            files("x", "t", &["a"]).replace(r#","from":"t""#, ""),
            "order-not-readable",
        ),
        (
            files("x", "t", &["a"]).replace(r#","files":["a"]"#, ""),
            "order-not-readable",
        ),
        (
            files("x", "t", &["a"]).replace("\"show\"", "\"look\""),
            "order-not-readable",
        ),
        (
            files("x", "t", &["a"]).replace(r#","files""#, r#","tree":"t","files""#),
            "order-not-readable",
        ),
    ] {
        let kind = field(&line, "order");
        assert_eq!(caller.answer(&line), two(&refusal(&kind, "x", name)));
    }
    // A line whose fields are not of their kind is no order, and says of nobody what it was.
    let none = r#"{"version":1,"service":"worktree","ok":false,"refusal":"order-not-readable"}"#;
    for list in [r#""a""#, "null", "[1]", "[null]", r#"[["a"]]"#] {
        let line = files("x", "t", &["a"]).replace(r#"["a"]"#, list);
        assert_eq!(caller.answer(&line), two(none), "{list}");
    }
    let first = files("x", "t", &["a"]).replace(r#""version":2"#, r#""version":1"#);
    assert_eq!(caller.answer(&first), none);
    assert!(!place(&world, "x").exists());
}

/// A file that does not fit any more is left out, and the next one is tried.
pub(crate) fn bounds() {
    let world = World::new();
    let repository = &world.repository;
    let (long, last) = ("l".repeat(499), "z".repeat(99));
    write(&repository.join("long"), &long);
    write(&repository.join("last"), &last);
    git(repository, &["add", "."]);
    let commit = advance(&world, "zero", "\0");
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&make("t", "refresh", &commit)), "made");
    drop(caller);
    drop(service);

    let all = [
        ("text", "source", "original\n"),
        ("not-text", "zero", ""),
        ("text", "long", long.as_str()),
        ("gone", "nothing", ""),
        ("text", "last", last.as_str()),
    ];
    let without = |left: &[&str]| {
        all.map(|(word, path, content)| {
            if left.contains(&path) {
                ("too-large", path, "")
            } else {
                (word, path, content)
            }
        })
    };
    let length = |left: &[&str]| text("t-files", &commit, &without(left)).len();
    // Before `zero` is read its line counts as the longer one of a file that does not fit.
    let nothing_fits = length(&["source", "long", "last"]) + 1;
    let mut before = "show_bytes = 100000\n".to_owned();
    for (bytes, left) in [
        (length(&[]), &[][..]),
        (length(&[]) - 1, &["last"]),
        (length(&["last"]), &["last"]),
        (length(&["last"]) - 1, &["long"]),
        (length(&["long"]), &["long"]),
        (length(&["long"]) - 1, &["long", "last"]),
        (nothing_fits, &["source", "long", "last"]),
    ] {
        let now = format!("show_bytes = 100000\nfiles_bytes = {bytes}\n");
        world.change_setting(&before, &now);
        before = now;
        let service = world.serve();
        let mut caller = world.call(&service);
        reads(&world, &mut caller, "t", &commit, &without(left));
    }

    // The head alone does not fit.
    let now = format!("show_bytes = 100000\nfiles_bytes = {}\n", nothing_fits - 1);
    world.change_setting(&before, &now);
    let service = world.serve();
    let mut caller = world.call(&service);
    let refused = two(&refusal("show", "x-files", "show-too-large"));
    let names = all.map(|(_, path, _)| path);
    assert_eq!(caller.answer(&files("x-files", "t", &names)), refused);
    assert!(!place(&world, "x-files").exists());
    drop(caller);
    drop(service);
    world.change_setting(&now, "show_bytes = 100000\nfiles_bytes = 0\n");
    assert_eq!(world.not_started("").0, "settings-invalid");
}

/// Without `files_bytes` in the settings a file with files has room for 400000 octets.
pub(crate) fn room_by_default() {
    let world = World::new();
    world.change_setting("show_file_bytes = 10000", "show_file_bytes = 500000");
    let head = text("t-files", &world.commit, &[("text", "fits", "")]).len();
    let fits = "x".repeat(400_000 - head);
    write(&world.repository.join("fits"), &fits);
    write(&world.repository.join("over"), &format!("{fits}x"));
    git(&world.repository, &["add", "."]);
    let commit = advance(&world, "source", "changed\n");
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&make("t", "refresh", &commit)), "made");
    let whole = [("text", "fits", fits.as_str())];
    reads(&world, &mut caller, "t", &commit, &whole);
    let none = [("too-large", "over", "")];
    reads(&world, &mut caller, "t", &commit, &none);
}

pub(crate) fn kills() {
    let world = World::new();
    let commit = mixed(&world);
    {
        let service = world.serve();
        let mut caller = world.call(&service);
        assert_eq!(caller.state(&make("t", "refresh", &commit)), "made");
        assert_eq!(caller.state(&keep("t-keep", "t")), "link-in-tree");
    }
    let parts = [
        ("text", "source", "original\n"),
        ("text", "deep/er/lines", "one\ntwo"),
        ("gone", "link", ""),
    ];
    let order = |id: &str| files(id, "t", &parts.map(|(_, path, _)| path));
    kill_at_every_call(
        &world,
        "read",
        |_| {},
        order,
        |id, caller| {
            assert!(!place(&world, id).exists(), "{id}");
            let answer = caller.answer(&order(id));
            let whole = text(id, &commit, &parts);
            assert_eq!(answer, written(&world, id, &commit, &whole));
        },
    );
}
