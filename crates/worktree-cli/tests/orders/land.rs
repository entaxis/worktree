//! A program moves the base branch to the change of a join (`orders/2`).

use super::work::{advance, content, field, join, keep, show, write};
use super::{
    Caller, PATIENCE, World, at_the_gate, git, kill_at_every_call, look, make, refusal, set_mode,
};
use std::fmt::Write as _;
use std::io::Read as _;
use std::net::{Shutdown, TcpListener};
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::PathBuf;
use std::time::Instant;

pub(crate) const TITLE: &str = "feat: the change of a program";

/// `line` in the version of the protocol that has `land`.
pub(crate) fn two(line: &str) -> String {
    line.replacen(r#""version":1"#, r#""version":2"#, 1)
}

fn text(value: &str) -> String {
    serde_json::to_string(value).unwrap()
}

pub(crate) fn land(id: &str, join: &str, title: &str, body: Option<&str>) -> String {
    let body = body.map_or_else(String::new, |body| format!(r#","body":{}"#, text(body)));
    format!(
        r#"{{"version":2,"order":"land","id":"{id}","join":"{join}","title":{}{body}}}"#,
        text(title)
    )
}

/// The landing of the join of the tree `id`, named after it.
pub(crate) fn land_of(id: &str) -> String {
    land(
        &format!("{id}-land"),
        &format!("{id}-join"),
        &format!("feat: {id}"),
        None,
    )
}

pub(crate) fn landed(order: &str, id: &str, base: &str, commit: &str) -> String {
    format!(
        r#"{{"version":2,"service":"worktree","ok":true,"order":"{order}","id":"{id}-land","state":"landed","join":"{id}-join","tree":"{id}","base":"{base}","commit":"{commit}","branch":"refs/heads/main"}}"#
    )
}

/// A world whose service may land on `main`, which the primary checkout has checked out.
pub(crate) fn world() -> World {
    let world = World::new();
    world.change_setting(
        "base = 'refs/remotes/origin/main'",
        "base = 'refs/heads/main'\nland = true",
    );
    world
}

pub(crate) fn tip(world: &World) -> String {
    git(&world.repository, &["rev-parse", "refs/heads/main"])
}

/// Make a tree at the tip of the base, write `files`, remove `gone`, keep it and join it. All of
/// it is named after `id`.
pub(crate) fn joined(
    world: &World,
    caller: &mut Caller,
    id: &str,
    files: &[(&str, &str)],
    gone: &[&str],
) {
    let made = caller.answer(&make(id, "refresh", &tip(world)));
    assert_eq!(field(&made, "state"), "made", "{made}");
    let tree = world.tree(id);
    for path in gone {
        let path = tree.join(path);
        if path.is_dir() {
            std::fs::remove_dir_all(path).unwrap();
        } else if path.exists() {
            std::fs::remove_file(path).unwrap();
        }
    }
    for (path, content) in files {
        write(&tree.join(path), content);
    }
    let kept = caller.answer(&keep(&format!("{id}-keep"), id));
    assert_eq!(field(&kept, "state"), "kept", "{kept}");
    let one = caller.answer(&join(&format!("{id}-join"), id));
    assert_eq!(field(&one, "state"), "joined", "{one}");
}

/// The change most cases land: one file changed, one added in a new directory, one removed.
pub(crate) fn change(world: &World, caller: &mut Caller, id: &str) {
    let files = [("source", "changed\n"), ("deep/added", "added\n")];
    joined(world, caller, id, &files, &["second"]);
}

/// Every file of the primary checkout, with its mode and what it holds.
pub(crate) fn files(world: &World) -> String {
    let mut lines = Vec::new();
    let mut pending = vec![world.repository.clone()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            let found = std::fs::symlink_metadata(&path).unwrap();
            let name = path.strip_prefix(&world.repository).unwrap().display();
            if path.ends_with(".git") {
                continue;
            }
            if found.is_dir() {
                pending.push(path);
            } else if found.is_symlink() {
                lines.push(format!("{name} -> {}", path.read_link().unwrap().display()));
            } else {
                let mode = found.permissions().mode() & 0o7777;
                let held = std::fs::read(&path).unwrap();
                lines.push(format!("{name} {mode:o} {}", held.escape_ascii()));
            }
        }
    }
    lines.sort();
    lines.join("\n")
}

/// All a person sees of the primary checkout and of the refs.
pub(crate) fn picture(world: &World) -> String {
    let repository = &world.repository;
    let mut seen = files(world);
    for args in [
        &["status", "--porcelain", "-uall", "--ignored"][..],
        &["for-each-ref"],
    ] {
        write!(seen, "\n{}", git(repository, args)).unwrap();
    }
    let head = std::fs::read_to_string(repository.join(".git/HEAD")).unwrap();
    write!(seen, "\n{head}").unwrap();
    seen
}

pub(crate) fn index_lock(world: &World) -> PathBuf {
    world.repository.join(".git/index.lock")
}

/// Nothing of the service stays beside the index.
pub(crate) fn assert_nothing_beside_the_index(world: &World) {
    let left: Vec<String> = std::fs::read_dir(world.repository.join(".git"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name != "index" && (name.starts_with("index") || name.contains("land")))
        .collect();
    assert_eq!(left, [] as [String; 0]);
}

/// The order `line` with `id` is refused as `name`, and nothing of the checkout or a ref changes.
pub(crate) fn refused(world: &World, caller: &mut Caller, id: &str, line: &str, name: &str) {
    let before = picture(world);
    assert_eq!(caller.answer(line), two(&refusal("land", id, name)));
    assert_eq!(picture(world), before, "{name}");
}

/// The landing of the tree `id` is refused as `name`, and changes nothing.
pub(crate) fn refused_landing(world: &World, caller: &mut Caller, id: &str, name: &str) {
    refused(world, caller, &format!("{id}-land"), &land_of(id), name);
    assert_nothing_beside_the_index(world);
}

/// The landing of the tree `id` ends as it should, with the primary checkout on the base branch.
pub(crate) fn lands(world: &World, caller: &mut Caller, id: &str) -> String {
    let base = field(&caller.answer(&look(&format!("{id}-join"))), "base");
    let answer = caller.answer(&land_of(id));
    let commit = tip(world);
    assert_eq!(answer, landed("land", id, &base, &commit));
    assert_ne!(commit, base);
    assert_eq!(caller.answer(&land_of(id)), answer);
    assert_eq!(git(&world.repository, &["status", "--porcelain"]), "");
    assert!(!index_lock(world).exists());
    assert_nothing_beside_the_index(world);
    commit
}

pub(crate) fn whole_way() {
    let world = world();
    // Git runs a trailer's command, takes a line for a comment and fills in a template only where it
    // writes a message itself.
    let program = world.base().join("trailer");
    world.program(&program);
    world.set("trailer.reviewed-by.command", program.to_str().unwrap());
    world.set("trailer.reviewed-by.ifExists", "replace");
    world.set("core.commentChar", "#");
    world.set("commit.cleanup", "strip");
    let service = world.serve();
    let mut caller = world.call(&service);
    let base = world.commit.clone();
    change(&world, &mut caller, "t");
    let one = field(&caller.answer(&look("t-join")), "commit");

    // What a person works on beside the change stays as it is.
    let repository = &world.repository;
    write(&repository.join("of-somebody"), "untracked\n");
    write(&repository.join("ignored"), "ignored\n");
    write(&repository.join("staged"), "staged\n");
    git(repository, &["add", "staged"]);
    let refs = git(repository, &["for-each-ref"]);

    let body = "# no comment\n\n--amend\n-m\n  two  \n\nReviewed-by: Somebody <s@example.invalid>";
    let order = land("t-land", "t-join", TITLE, Some(body));
    let answer = caller.answer(&order);
    let commit = tip(&world);
    assert_eq!(answer, landed("land", "t", &base, &commit));
    assert_eq!(caller.answer(&order), answer);
    assert_eq!(
        caller.answer(&two(&look("t-land"))),
        landed("look", "t", &base, &commit)
    );

    let saved: i64 = world
        .registry()
        .query_row("SELECT saved_at FROM typed_landings_1", [], |row| {
            row.get(0)
        })
        .unwrap();
    let files_of = |commit: &str| git(repository, &["rev-parse", &format!("{commit}^{{tree}}")]);
    let by = format!("Order Service <orders@example.invalid> {saved} +0000");
    assert_eq!(
        git(repository, &["cat-file", "commit", &commit]),
        format!(
            "tree {}\nparent {base}\nauthor {by}\ncommitter {by}\n\n{TITLE}\n\n{body}",
            files_of(&one)
        )
    );
    assert_eq!(world.started(), "");
    assert_eq!(
        git(repository, &["for-each-ref"]),
        refs.replace(
            &format!("{base} commit\trefs/heads/main"),
            &format!("{commit} commit\trefs/heads/main")
        ),
        "no other ref moves"
    );
    assert_eq!(
        git(repository, &["symbolic-ref", "HEAD"]),
        "refs/heads/main"
    );
    assert_eq!(
        files(&world),
        ".gitignore 644 ignored\\n\ndeep/added 644 added\\n\nignored 644 ignored\\n\n\
         of-somebody 644 untracked\\n\nsource 644 changed\\n\nstaged 644 staged\\n"
    );
    assert_eq!(
        git(repository, &["status", "--porcelain"]),
        "A  staged\n?? of-somebody"
    );
    assert_nothing_beside_the_index(&world);
    let logged = git(repository, &["reflog", "-1", "refs/heads/main"]);
    assert!(logged.contains("worktree land t-land"), "{logged}");

    // A directory in the place of a file, a file in the place of a directory, and a mode.
    git(repository, &["rm", "-q", "--cached", "staged"]);
    joined(
        &world,
        &mut caller,
        "u",
        &[("source/inner", "in\n"), ("deep", "flat\n")],
        &["source", "deep"],
    );
    std::fs::remove_file(repository.join("staged")).unwrap();
    std::fs::remove_file(repository.join("of-somebody")).unwrap();
    lands(&world, &mut caller, "u");
    let made = caller.answer(&make("v", "refresh", &tip(&world)));
    assert_eq!(field(&made, "state"), "made", "{made}");
    set_mode(&world.tree("v").join("deep"), 0o755);
    assert_eq!(caller.state(&keep("v-keep", "v")), "kept");
    assert_eq!(caller.state(&join("v-join", "v")), "joined");
    lands(&world, &mut caller, "v");
    assert_eq!(
        files(&world),
        ".gitignore 644 ignored\\n\ndeep 755 flat\\n\nignored 644 ignored\\n\nsource/inner 644 in\\n"
    );
}

/// Without its setting the order is refused, and nothing is read or saved for it.
pub(crate) fn off_by_default() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    refused_landing(&world, &mut caller, "t", "land-not-allowed");
    refused_landing(&world, &mut caller, "nobody", "land-not-allowed");
    let saved: i64 = world
        .registry()
        .query_row("SELECT COUNT(*) FROM typed_landings_1", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(saved, 0);
    assert_eq!(caller.state(&two(&look("t-land"))), "id-unknown");
    drop(caller);
    drop(service);

    // A ref that is no branch of the repository cannot be moved to a change.
    let base = "base = 'refs/remotes/origin/main'";
    world.change_setting(base, &format!("{base}\nland = false"));
    drop(world.serve());
    world.change_setting("land = false", "land = true");
    let refused = || world.not_started("").0;
    assert_eq!(refused(), "land-base-not-a-branch");
    git(
        &world.repository,
        &["symbolic-ref", "refs/heads/other", "refs/heads/main"],
    );
    let mut before = "refs/remotes/origin/main";
    for name in ["refs/heads/other", "main", "refs/heads/main~0"] {
        world.change_setting(before, name);
        assert_eq!(refused(), "land-base-not-a-branch", "{name}");
        before = name;
    }
    world.change_setting("refs/heads/main~0", "refs/heads/main");
    let service = world.serve();
    let mut caller = world.call(&service);
    lands(&world, &mut caller, "t");
}

pub(crate) fn forms() {
    let world = world();
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    let long = "é".repeat(100);
    for title in [
        "",
        " \u{a0}",
        "a\nb",
        "a\rb",
        "a\tb",
        "a\0",
        "a\u{1b}[2J",
        "a\u{85}b",
        "a\u{2028}b",
        &format!("{long}x"),
    ] {
        let order = land("t-land", "t-join", title, None);
        refused(&world, &mut caller, "t-land", &order, "title-not-allowed");
    }
    for body in ["", "a\r\nb", "a\tb", "\u{7f}", &"x".repeat(8193)] {
        let order = land("t-land", "t-join", TITLE, Some(body));
        refused(&world, &mut caller, "t-land", &order, "body-not-allowed");
    }
    let order = land("t-land", "../t", TITLE, None);
    refused(&world, &mut caller, "t-land", &order, "id-not-allowed");
    for line in [
        r#"{"version":2,"order":"land","id":"t-land","join":"t-join"}"#,
        r#"{"version":2,"order":"land","id":"t-land","title":"a"}"#,
        r#"{"version":2,"order":"land","id":"t-land","join":"t-join","title":"a","tree":"t"}"#,
        r#"{"version":2,"order":"join","id":"t-land","tree":"t","title":"a"}"#,
    ] {
        assert_eq!(caller.state(line), "order-not-readable", "{line}");
    }
    assert_eq!(caller.state(&two(&look("t-land"))), "id-unknown");

    // The longest title and the longest body, in the longest way to write them.
    let body = "\"".repeat(8191) + "\n";
    let escaped = format!("\"{}\"", "\\u0022".repeat(8191) + "\\u000a");
    let order = land("t-land", "t-join", &long, Some(&body)).replace(&text(&body), &escaped);
    assert!(order.len() > 49_000);
    let answer = caller.answer(&order);
    assert_eq!(field(&answer, "state"), "landed", "{answer}");
    let commit = git(&world.repository, &["cat-file", "commit", "main"]);
    let (_, message) = commit.split_once("\n\n").unwrap();
    assert_eq!(message, format!("{long}\n\n{}", body.trim_end()));
}

/// `orders/1` answers as it did before there was another version.
pub(crate) fn versions() {
    let world = world();
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    let joined = caller.answer(&look("t-join"));
    let made = caller.answer(&look("t"));
    let none = r#"{"version":1,"service":"worktree","ok":false"#;
    let not_readable = format!(r#"{none},"refusal":"order-not-readable"}}"#);
    let one = |line: &str| line.replacen(r#""version":2"#, r#""version":1"#, 1);
    assert_eq!(caller.answer(&one(&land_of("t"))), not_readable);
    for (line, answer) in [
        (
            r#"{"version":1,"order":"land","id":"a"}"#,
            format!(r#"{none},"id":"a","refusal":"order-unknown"}}"#),
        ),
        (
            r#"{"version":1,"order":"look","id":"t","join":"t-join"}"#,
            not_readable.clone(),
        ),
        (
            r#"{"version":3,"order":"land","id":"a"}"#,
            format!(r#"{none},"id":"a","refusal":"version-not-supported"}}"#),
        ),
        (
            r#"{"version":3,"order":"look","id":"a","title":"b"}"#,
            format!(r#"{none},"refusal":"version-not-supported"}}"#),
        ),
        (
            r#"{"version":2,"order":"look","id":"a","force":true}"#,
            two(&not_readable),
        ),
        (
            r#"{"version":2,"order":"remove","id":"a"}"#,
            two(&format!(r#"{none},"id":"a","refusal":"order-unknown"}}"#)),
        ),
    ] {
        assert_eq!(caller.answer(line), answer, "{line}");
    }

    // The orders both have are the same ones, and the answers differ in the version alone.
    assert_eq!(caller.answer(&two(&look("t-join"))), two(&joined));
    assert_eq!(caller.answer(&two(&look("t"))), two(&made));
    let shown = caller.answer(&two(&show("t-join")));
    assert_eq!(caller.answer(&one(&show("t-join"))), one(&shown));

    // Whether a join or a tree has landed is told in the second version alone.
    let base = world.commit.clone();
    let commit = lands(&world, &mut caller, "t");
    let moved = joined.replace(
        &format!(r#""tip":"{base}""#),
        &format!(r#""tip":"{commit}""#),
    );
    assert_eq!(caller.answer(&look("t-join")), moved);
    assert_eq!(caller.answer(&look("t")), made);
    assert_eq!(
        caller.answer(&two(&look("t-join"))),
        two(&moved).replace(
            &format!(r#""tip":"{commit}""#),
            &format!(r#""tip":"{commit}","landed":"{commit}""#)
        )
    );
    let seen = caller.answer(&two(&look("t")));
    assert_eq!(field(&seen, "landed"), commit, "{seen}");
    assert_eq!(field(&seen, "state"), "made", "{seen}");
    assert_eq!(
        caller.answer(&look("t-land")),
        refusal("look", "t-land", "id-unknown")
    );
    assert_eq!(
        caller.state(&make("t-land", "refresh", &world.commit)),
        "id-has-other-content"
    );
    drop(caller);

    // A longer line than the first version has says at its start that it is of the second.
    let mut caller = world.call(&service);
    let long = land("t-land", "t-join", "feat: t", Some(&"x".repeat(5000)));
    assert_eq!(caller.state(&long), "id-has-other-content");
    assert_eq!(caller.answer(&one(&long)), not_readable);
    assert_eq!(caller.ask(&look("t")), None, "a long line ends it");
    let mut caller = world.call(&service);
    let long = land("t-land", "t-join", "feat: t", Some(&"x".repeat(70_000)));
    assert_eq!(caller.answer(&long), two(&not_readable));
    assert_eq!(caller.ask(&look("t")), None, "a long line ends it");
}

pub(crate) fn ids() {
    let world = world();
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    let to = |id: &str, join: &str| land(id, join, TITLE, None);
    for join in ["nobody", "t", "t-keep"] {
        refused(
            &world,
            &mut caller,
            "free",
            &to("free", join),
            "join-unknown",
        );
    }
    for id in ["t", "t-keep", "t-join"] {
        let order = to(id, "t-join");
        refused(&world, &mut caller, id, &order, "id-has-other-content");
    }
    let step = |statement: &str| {
        let changed = world.registry().execute(statement, []).unwrap();
        assert_eq!(changed, 1, "{statement}");
    };
    for (column, name) in [
        ("ended=NULL", "join-not-ready"),
        ("conflict=1", "join-in-conflict"),
    ] {
        let (key, _) = column.split_once('=').unwrap();
        step(&format!(
            "UPDATE typed_steps_1 SET {column} WHERE id='t-join'"
        ));
        refused(&world, &mut caller, "free", &to("free", "t-join"), name);
        let before = if key == "ended" { "2" } else { "0" };
        step(&format!(
            "UPDATE typed_steps_1 SET {key}={before} WHERE id='t-join'"
        ));
    }
    // None of these took the id.
    assert_eq!(caller.state(&two(&look("free"))), "id-unknown");

    let order = land("t-land", "t-join", TITLE, Some("one"));
    let answer = caller.answer(&order);
    assert_eq!(field(&answer, "state"), "landed", "{answer}");
    for other in [
        land("t-land", "t-join", TITLE, Some("two")),
        land("t-land", "t-join", TITLE, None),
        land("t-land", "t-join", "another", Some("one")),
        land("t-land", "t", TITLE, Some("one")),
    ] {
        refused(
            &world,
            &mut caller,
            "t-land",
            &other,
            "id-has-other-content",
        );
    }
    for (kind, line) in [
        ("make", make("t-land", "refresh", &world.commit)),
        ("keep", keep("t-land", "t")),
        ("join", join("t-land", "t")),
    ] {
        let name = refusal(kind, "t-land", "id-has-other-content");
        assert_eq!(caller.answer(&line), name);
    }
    for (kind, line) in [
        ("finish", super::finish("t-land")),
        ("show", show("t-land")),
    ] {
        assert_eq!(
            caller.answer(&line),
            refusal(kind, "t-land", "id-unknown"),
            "{line}"
        );
    }
}

/// The branch moves from the parent of the join alone, also when somebody moves it at that moment.
pub(crate) fn moved_base() {
    let world = world();
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    let of_main = advance(&world, "of-main", "of main\n");
    refused_landing(&world, &mut caller, "t", "base-moved");
    refused_landing(&world, &mut caller, "t", "base-moved");
    // Refused by the first look, so nothing was saved.
    assert_eq!(caller.state(&two(&look("t-land"))), "id-unknown");
    // A branch that went back would move over more than the change.
    assert_eq!(caller.state(&join("again-join", "t")), "joined");
    let again = land("again-land", "again-join", TITLE, None);
    git(&world.repository, &["reset", "--quiet", "--hard", "HEAD~1"]);
    refused(&world, &mut caller, "again-land", &again, "base-moved");
    git(&world.repository, &["reset", "--quiet", "--hard", &of_main]);
    drop(caller);
    drop(service);

    // Git waits at the move until somebody else has moved the branch.
    git(
        &world.repository,
        &["commit", "--allow-empty", "-m", "late"],
    );
    let late = tip(&world);
    git(&world.repository, &["reset", "--quiet", "--hard", &of_main]);
    let gate = TcpListener::bind("127.0.0.1:0").unwrap();
    let service = world
        .start("wait:update-ref", Some(gate.local_addr().unwrap()))
        .unwrap();
    let mut caller = world.call(&service);
    let before = files(&world);
    caller.send(&again).unwrap();
    let mut held = at_the_gate(&gate);
    assert_ne!(files(&world), before, "the files come before the branch");
    let mut second = world.call(&service);
    assert_eq!(second.state(&two(&look("again-land"))), "running");
    assert_eq!(second.state(&again), "running");
    git(&world.repository, &["update-ref", "refs/heads/main", &late]);
    held.shutdown(Shutdown::Write).unwrap();
    held.read_to_end(&mut Vec::new()).unwrap();
    let name = two(&refusal("land", "again-land", "base-moved"));
    assert_eq!(caller.read().unwrap(), name);
    let seen = caller.answer(&two(&look("again-land")));
    assert_eq!(field(&seen, "state"), "interrupted", "{seen}");
    assert_eq!(field(&seen, "decided"), "true", "{seen}");
    assert_eq!(field(&seen, "commit"), "", "{seen}");
    assert_eq!(tip(&world), late);
    assert_eq!(files(&world), before);
    assert_eq!(git(&world.repository, &["status", "--porcelain"]), "");
    assert_nothing_beside_the_index(&world);
}

/// Where no tree has the branch, the branch alone moves.
pub(crate) fn not_checked_out() {
    let world = world();
    let service = world.serve();
    let mut caller = world.call(&service);
    let repository = &world.repository;
    for (id, away) in [
        ("on-a-branch", &["switch", "--quiet", "-c", "side"][..]),
        ("detached", &["switch", "--quiet", "--detach", "side"]),
    ] {
        change(&world, &mut caller, id);
        git(repository, away);
        let own = files(&world);
        let head = std::fs::read(repository.join(".git/HEAD")).unwrap();
        let commit = lands(&world, &mut caller, id);
        assert_eq!(files(&world), own);
        assert_eq!(std::fs::read(repository.join(".git/HEAD")).unwrap(), head);
        assert_eq!(content(&world, &commit, "source"), "changed");
        git(repository, &["switch", "--quiet", "main"]);
        write(&repository.join("source"), "original\n");
        write(&repository.join("second"), "second\n");
        std::fs::remove_dir_all(repository.join("deep")).unwrap();
        git(repository, &["add", "."]);
        git(repository, &["commit", "-m", "back"]);
    }
}

/// A branch another tree has checked out, or is rebasing, does not move under it.
pub(crate) fn other_tree() {
    let world = world();
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    let repository = &world.repository;
    git(repository, &["switch", "--quiet", "-c", "side"]);
    let other = world.base().join("other");
    let path = other.to_str().unwrap();
    git(repository, &["worktree", "add", "--quiet", path, "main"]);
    refused_landing(&world, &mut caller, "t", "base-in-other-tree");
    assert_eq!(git(&other, &["status", "--porcelain"]), "");
    git(&other, &["switch", "--quiet", "--detach"]);
    let rebase = repository.join(".git/worktrees/other/rebase-merge");
    write(&rebase.join("head-name"), "refs/heads/main\n");
    refused_landing(&world, &mut caller, "t", "base-in-other-tree");
    write(&rebase.join("head-name"), "refs/heads/another\n");
    lands(&world, &mut caller, "t");
}

/// Whatever stands where a file is to be written or removed is somebody's, and stays.
pub(crate) fn in_the_way() {
    let world = world();
    let repository = &world.repository;
    write(&repository.join("folder/one"), "1\n");
    write(&repository.join("folder/two"), "2\n");
    git(repository, &["add", "."]);
    git(repository, &["commit", "-m", "folder"]);
    let service = world.serve();
    let mut caller = world.call(&service);
    let new = [
        ("source", "changed\n"),
        ("deep/er/added", "added\n"),
        ("folder", "a file\n"),
    ];
    joined(&world, &mut caller, "t", &new, &["second", "folder"]);
    write(&repository.join(".git/info/exclude"), "*.ignored\n/deep\n");

    let at = |path: &str| repository.join(path);
    let remove = |path: &str| std::fs::remove_file(at(path)).unwrap();
    let mut refuse = || refused_landing(&world, &mut caller, "t", "file-in-the-way");
    // Local changes, in the file, in the index alone, and of a file that goes.
    write(&at("source"), "of somebody\n");
    refuse();
    git(repository, &["add", "source"]);
    write(&at("source"), "original\n");
    refuse();
    // The same content as the change is somebody's as well.
    write(&at("source"), "changed\n");
    git(repository, &["add", "source"]);
    refuse();
    write(&at("source"), "original\n");
    git(repository, &["add", "source"]);
    write(&at("second"), "of somebody\n");
    refuse();
    write(&at("second"), "second\n");
    git(repository, &["update-index", "--chmod=+x", "source"]);
    refuse();
    git(repository, &["update-index", "--chmod=-x", "source"]);
    // An ignored file where one is to be written, above it, and below it.
    write(&at("deep/er/added"), "of somebody\n");
    refuse();
    std::fs::remove_dir_all(at("deep")).unwrap();
    write(&at("deep"), "of somebody\n");
    refuse();
    remove("deep");
    write(&at("deep/er/added/a.ignored"), "of somebody\n");
    refuse();
    std::fs::remove_dir_all(at("deep")).unwrap();
    write(&at("folder/a.ignored"), "of somebody\n");
    refuse();
    remove("folder/a.ignored");
    // An untracked one.
    write(&repository.join(".git/info/exclude"), "");
    write(&at("deep/er/added"), "of somebody\n");
    refuse();
    std::fs::remove_dir_all(at("deep")).unwrap();
    write(&at("folder/new"), "of somebody\n");
    refuse();
    remove("folder/new");
    // A file with another time and an empty directory are nothing of somebody's.
    write(&at("source"), "original\n");
    std::fs::create_dir_all(at("deep/er/added")).unwrap();
    assert_eq!(git(repository, &["status", "--porcelain"]), "");
    lands(&world, &mut caller, "t");
    assert_eq!(
        files(&world),
        ".gitignore 644 ignored\\n\ndeep/er/added 644 added\\n\nfolder 644 a file\\n\n\
         source 644 changed\\n"
    );
}

/// A file that somebody writes between the check and the change stays, and nothing else changes.
pub(crate) fn late_change() {
    let world = world();
    let before = files(&world);
    change(&world, &mut world.call(&world.serve()), "t");
    let gate = TcpListener::bind("127.0.0.1:0").unwrap();
    let service = world
        .start("wait:read-tree", Some(gate.local_addr().unwrap()))
        .unwrap();
    let mut caller = world.call(&service);
    caller.send(&land_of("t")).unwrap();
    for call in ["the look", "the check", "the change"] {
        let mut held = at_the_gate(&gate);
        if call == "the change" {
            write(&world.repository.join("source"), "of somebody\n");
        }
        held.shutdown(Shutdown::Write).unwrap();
        held.read_to_end(&mut Vec::new()).unwrap();
    }
    let name = two(&refusal("land", "t-land", "file-in-the-way"));
    assert_eq!(caller.read().unwrap(), name);
    assert_eq!(files(&world), before.replace("original", "of somebody"));
    assert_eq!(tip(&world), world.commit);
    assert_eq!(
        git(&world.repository, &["status", "--porcelain"]),
        " M source"
    );
    assert_nothing_beside_the_index(&world);
}

pub(crate) fn locks() {
    let world = world();
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    let repository = &world.repository;
    let own = repository.join(".git");
    for lock in ["index.lock", "HEAD.lock"] {
        write(&own.join(lock), "");
        refused(
            &world,
            &mut caller,
            "t-land",
            &land_of("t"),
            "checkout-locked",
        );
        assert!(own.join(lock).exists(), "{lock} is somebody's");
        std::fs::remove_file(own.join(lock)).unwrap();
    }
    for operation in ["rebase-merge", "rebase-apply"] {
        std::fs::create_dir(own.join(operation)).unwrap();
        refused_landing(&world, &mut caller, "t", "checkout-locked");
        std::fs::remove_dir(own.join(operation)).unwrap();
    }
    git(repository, &["switch", "--quiet", "-c", "side"]);
    git(repository, &["commit", "--allow-empty", "-m", "side"]);
    git(repository, &["switch", "--quiet", "main"]);
    git(repository, &["merge", "--no-ff", "--no-commit", "side"]);
    refused_landing(&world, &mut caller, "t", "checkout-locked");
    git(repository, &["merge", "--abort"]);
    write(&own.join("refs/heads/main.lock"), "");
    refused_landing(&world, &mut caller, "t", "ref-locked");
    std::fs::remove_file(own.join("refs/heads/main.lock")).unwrap();

    // No session can hold a lease on a primary checkout, and one on the tree of the join says
    // nothing of the base.
    let session = |path: &std::path::Path| {
        let path = path.to_str().unwrap();
        world.run(&["hook", "session-start", "--path", path, "--session", "s"])
    };
    let answer = session(repository);
    assert!(!answer.status.success());
    let said = String::from_utf8_lossy(&answer.stderr).into_owned();
    assert!(said.contains("unmanaged-worktree"), "{said}");
    assert!(session(&world.tree("t")).status.success());
    lands(&world, &mut caller, "t");
}

/// What is known without Git's lock on the index refuses an order before it asks for that lock, so
/// one that is sent again and again keeps nobody from working. Somebody holds the lock here, and
/// `checkout-locked` would say that the service asked for it.
pub(crate) fn refused_without_the_lock() {
    let world = world();
    let repository = &world.repository;
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    let made = caller.answer(&make("c", "refresh", &world.commit));
    assert_eq!(field(&made, "state"), "made", "{made}");
    write(&world.tree("c").join("source"), "changed\n");
    assert_eq!(caller.state(&keep("c-keep", "c")), "kept");
    let lock = index_lock(&world);
    let refused_beside_a_lock = |caller: &mut Caller, orders: &[(String, &str, &str)]| {
        write(&lock, "of somebody\n");
        for (line, id, name) in orders {
            refused(&world, caller, id, line, name);
        }
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), "of somebody\n");
        std::fs::remove_file(&lock).unwrap();
        assert_nothing_beside_the_index(&world);
    };

    let new = |join: &str, title: &str, body: Option<&str>| land("new", join, title, body);
    refused_beside_a_lock(
        &mut caller,
        &[
            (new("t-join", "a\nb", None), "new", "title-not-allowed"),
            (new("t-join", TITLE, Some("")), "new", "body-not-allowed"),
            (new("nobody", TITLE, None), "new", "join-unknown"),
        ],
    );

    git(repository, &["switch", "--quiet", "-c", "side"]);
    let other = world.base().join("other");
    let path = other.to_str().unwrap();
    git(repository, &["worktree", "add", "--quiet", path, "main"]);
    let elsewhere = (land_of("t"), "t-land", "base-in-other-tree");
    refused_beside_a_lock(&mut caller, &[elsewhere]);
    git(repository, &["worktree", "remove", path]);
    git(repository, &["switch", "--quiet", "main"]);

    advance(&world, "source", "of main\n");
    assert_eq!(caller.state(&join("c-join", "c")), "conflict");
    joined(&world, &mut caller, "n", &[("another", "new\n")], &[]);
    let open = "UPDATE typed_steps_1 SET ended=NULL WHERE id='n-join'";
    assert_eq!(world.registry().execute(open, []).unwrap(), 1);
    refused_beside_a_lock(
        &mut caller,
        &[
            (new("n-join", TITLE, None), "new", "join-not-ready"),
            (new("c-join", TITLE, None), "new", "join-in-conflict"),
            (land_of("t"), "t-land", "base-moved"),
        ],
    );
    drop(caller);
    drop(service);
    world.change_setting("land = true", "land = false");
    let service = world.serve();
    let off = (land_of("t"), "t-land", "land-not-allowed");
    refused_beside_a_lock(&mut world.call(&service), &[off]);
}

/// The branch can change between the first look and the lock, so the service looks again under it.
/// Until then a person works in the checkout as ever.
pub(crate) fn changed_before_the_lock() {
    for (somebody, name) in [
        ("commits", "base-moved"),
        ("takes the branch away", "base-in-other-tree"),
    ] {
        let world = world();
        let repository = &world.repository;
        change(&world, &mut world.call(&world.serve()), "t");
        git(repository, &["switch", "--quiet", "-c", "side"]);
        if somebody == "commits" {
            git(repository, &["switch", "--quiet", "main"]);
        }
        let gate = TcpListener::bind("127.0.0.1:0").unwrap();
        // The commit is made when nothing refused the order, and before the lock is taken.
        let service = world
            .start("wait:commit-tree", Some(gate.local_addr().unwrap()))
            .unwrap();
        let mut caller = world.call(&service);
        caller.send(&land_of("t")).unwrap();
        let mut held = at_the_gate(&gate);
        assert!(!index_lock(&world).exists(), "{somebody}");
        if somebody == "commits" {
            advance(&world, "of-main", "of main\n");
        } else {
            let other = world.base().join("other");
            let path = other.to_str().unwrap();
            git(repository, &["worktree", "add", "--quiet", path, "main"]);
        }
        let (before, moved) = (files(&world), tip(&world));
        held.shutdown(Shutdown::Write).unwrap();
        held.read_to_end(&mut Vec::new()).unwrap();
        let refused = two(&refusal("land", "t-land", name));
        assert_eq!(caller.read().unwrap(), refused, "{somebody}");
        assert_eq!(files(&world), before);
        assert_eq!(tip(&world), moved);
        assert_eq!(git(repository, &["status", "--porcelain"]), "");
        assert_nothing_beside_the_index(&world);
    }
}

/// What is written stays in the checkout, wherever a link in it leads.
pub(crate) fn links() {
    let world = world();
    let repository = &world.repository;
    write(&repository.join("folder/file"), "original\n");
    git(repository, &["add", "."]);
    git(repository, &["commit", "-m", "folder"]);
    let service = world.serve();
    let mut caller = world.call(&service);
    let new = [("folder/file", "changed\n"), ("new/file", "added\n")];
    joined(&world, &mut caller, "t", &new, &[]);
    let outside = world.base().join("outside");
    write(&outside.join("file"), "original\n");

    symlink(&outside, repository.join("new")).unwrap();
    refused_landing(&world, &mut caller, "t", "file-in-the-way");
    write(&repository.join(".git/info/exclude"), "/new\n");
    refused_landing(&world, &mut caller, "t", "file-in-the-way");
    std::fs::remove_file(repository.join("new")).unwrap();
    std::fs::rename(repository.join("folder"), world.base().join("away")).unwrap();
    symlink(&outside, repository.join("folder")).unwrap();
    refused_landing(&world, &mut caller, "t", "file-in-the-way");
    std::fs::remove_file(repository.join("folder")).unwrap();
    std::fs::rename(world.base().join("away"), repository.join("folder")).unwrap();
    symlink(outside.join("file"), repository.join("folder/link")).unwrap();
    std::fs::remove_file(repository.join("folder/file")).unwrap();
    symlink(outside.join("file"), repository.join("folder/file")).unwrap();
    refused_landing(&world, &mut caller, "t", "file-in-the-way");
    std::fs::remove_file(repository.join("folder/link")).unwrap();
    std::fs::remove_file(repository.join("folder/file")).unwrap();
    git(repository, &["checkout", "--quiet", "--", "folder/file"]);
    lands(&world, &mut caller, "t");
    let held: Vec<_> = std::fs::read_dir(&outside).unwrap().collect();
    assert_eq!(held.len(), 1);
    let file = std::fs::read_to_string(outside.join("file")).unwrap();
    assert_eq!(file, "original\n");
}

pub(crate) fn programs() {
    let world = world();
    let repository = &world.repository;
    advance(&world, ".gitattributes", "source filter=own\n");
    for hook in [
        "post-checkout",
        "post-index-change",
        "post-merge",
        "reference-transaction",
        "monitor",
    ] {
        world.program(&repository.join(".git/own").join(hook));
    }
    world.set("core.hooksPath", ".git/own");
    world.set("core.fsmonitor", ".git/own/monitor");
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    world.started();

    let program = world.base().join("filter");
    world.program(&program);
    world.set("filter.own.smudge", program.to_str().unwrap());
    let refuse = |caller: &mut Caller, name: &str| {
        let refused = two(&refusal("land", "t-land", name));
        assert_eq!(caller.answer(&land_of("t")), refused);
        assert_eq!(world.started(), "", "{name}");
        assert_eq!(tip(&world), field(&caller.answer(&look("t-join")), "base"));
        assert_nothing_beside_the_index(&world);
    };
    refuse(&mut caller, "filter-not-allowed");
    drop(caller);
    git(repository, &["config", "--unset", "filter.own.smudge"]);
    drop(service);
    world.allow_filter("own");
    let service = world.serve();
    let mut caller = world.call(&service);
    let inside = repository.join("tools/filter");
    world.program(&inside);
    world.set("filter.own.smudge", inside.to_str().unwrap());
    refuse(&mut caller, "filter-in-tree");
    std::fs::remove_dir_all(repository.join("tools")).unwrap();

    // Git ends in the middle where a filter it needs fails.
    let fails = world.base().join("fails");
    let source = "#!/bin/sh\nheld=$(cat)\n[ \"$held\" = changed ] && exit 1\necho \"$held\"\n";
    std::fs::write(&fails, source).unwrap();
    set_mode(&fails, 0o755);
    world.set("filter.own.smudge", fails.to_str().unwrap());
    world.set("filter.own.required", "true");
    world.set("filter.own.clean", "/bin/cat");
    let before = picture(&world);
    world.started();
    refuse(&mut caller, "base-not-moved");
    assert_eq!(picture(&world), before);
    world.started();

    world.set("filter.own.smudge", program.to_str().unwrap());
    assert_eq!(caller.state(&land_of("t")), "landed");
    let started = world.started();
    assert!(started.contains(program.to_str().unwrap()), "{started}");
    assert!(!started.contains(".git/own"), "{started}");
}

/// How many commits with the title of the landing of `id` the repository holds.
pub(crate) fn commits_of(world: &World, id: &str) -> usize {
    let repository = &world.repository;
    let format = "--batch-check=%(objecttype) %(objectname)";
    let objects = git(repository, &["cat-file", "--batch-all-objects", format]);
    objects
        .lines()
        .filter_map(|object| object.strip_prefix("commit "))
        .filter(|commit| {
            git(repository, &["cat-file", "commit", commit])
                .lines()
                .any(|line| line == format!("feat: {id}"))
        })
        .count()
}

/// Look until nothing runs for the landing of `id` any more.
pub(crate) fn settled(caller: &mut Caller, id: &str) -> String {
    let patience = Instant::now() + PATIENCE;
    loop {
        let answer = caller.answer(&two(&look(&format!("{id}-land"))));
        if super::state(&answer) != "running" {
            return answer;
        }
        assert!(Instant::now() < patience, "{id} still runs");
        std::thread::yield_now();
    }
}

pub(crate) fn kills() {
    for checked_out in [true, false] {
        let world = world();
        if !checked_out {
            git(&world.repository, &["switch", "--quiet", "-c", "side"]);
        }
        let own = files(&world);
        kill_at_every_call(
            &world,
            if checked_out { "here" } else { "away" },
            |id| {
                let service = world.serve();
                let added = format!("added/{id}");
                let new = [("source", id), (added.as_str(), "added\n")];
                joined(&world, &mut world.call(&service), id, &new, &["added"]);
            },
            land_of,
            |id, caller| {
                let seen = super::state(&settled(caller, id));
                assert!(
                    ["id-unknown", "interrupted"].contains(&seen.as_str()),
                    "{seen}"
                );
                let commit = lands(&world, caller, id);
                assert_eq!(commits_of(&world, id), 1);
                if checked_out {
                    let source = std::fs::read_to_string(world.repository.join("source"));
                    assert_eq!(source.unwrap(), id);
                    let added = std::fs::read_dir(world.repository.join("added")).unwrap();
                    assert_eq!(added.count(), 1);
                } else {
                    assert_eq!(files(&world), own);
                }
                assert_eq!(content(&world, &commit, "source"), id);
            },
        );
    }
}

/// Kill the service of `world` at `step` of the landing of `id`.
pub(crate) fn killed(world: &World, step: &str, id: &str) {
    let service = world.start(step, None).unwrap();
    assert_eq!(world.call(&service).ask(&land_of(id)), None, "{step}");
    service.ended();
}

/// A kill leaves some of the files written, one of them in part, and the branch where it was.
pub(crate) fn half_written() {
    let world = world();
    change(&world, &mut world.call(&world.serve()), "t");
    killed(&world, "half-written", "t");
    let half = ".gitignore 644 ignored\\n\nsource 644 cha";
    assert_eq!(files(&world), half);
    assert_eq!(tip(&world), world.commit);
    let marked = std::fs::read_to_string(index_lock(&world)).unwrap();
    assert!(marked.contains("worktree land t-land"), "{marked}");

    // Another landing has no part in it.
    let service = world.serve();
    let mut caller = world.call(&service);
    let other = land("other", "t-join", TITLE, None);
    let name = two(&refusal("land", "other", "checkout-locked"));
    assert_eq!(caller.answer(&other), name);
    assert_eq!(files(&world), half);

    let seen = settled(&mut caller, "t");
    assert_eq!(field(&seen, "decided"), "true", "{seen}");
    let commit = lands(&world, &mut caller, "t");
    let after = ".gitignore 644 ignored\\n\ndeep/added 644 added\\n\nsource 644 changed\\n";
    assert_eq!(files(&world), after);
    assert_eq!(commits_of(&world, "t"), 1);
    // The branch holds the change by then, so the other one has nothing to bring.
    let held = landed("land", "t", &world.commit, &commit).replace("t-land", "other");
    assert_eq!(caller.answer(&other), held);
    assert_eq!(tip(&world), commit);
    drop(caller);
    drop(service);

    // A kill between the move and the answer leaves the lock, and the branch where it belongs.
    let ended = "UPDATE typed_landings_1 SET ended=NULL WHERE id='t-land'";
    assert_eq!(world.registry().execute(ended, []).unwrap(), 1);
    std::fs::write(index_lock(&world), marked).unwrap();
    assert_eq!(lands(&world, &mut world.call(&world.serve()), "t"), commit);
    assert_eq!(files(&world), after);
}

/// What somebody did after a kill stays, and the rest is as it was before the order.
pub(crate) fn changed_after_a_kill() {
    for (step, somebody) in [
        ("half-written", "changes a file"),
        ("dies:update-ref", "changes a file"),
        ("dies:update-ref", "moves the branch"),
        ("half-written", "moves the branch"),
    ] {
        let world = world();
        let repository = &world.repository;
        write(&repository.join("folder/one"), "1\n");
        write(&repository.join("file"), "a file\n");
        git(repository, &["add", "."]);
        git(repository, &["commit", "-m", "folder"]);
        let base = tip(&world);
        let before = files(&world);
        let new = [
            ("source", "changed\n"),
            ("deep/added", "added\n"),
            ("folder", "a file now\n"),
            ("file/inner", "in\n"),
        ];
        let gone = ["second", "folder", "file"];
        joined(&world, &mut world.call(&world.serve()), "t", &new, &gone);
        killed(&world, step, "t");
        assert_ne!(files(&world), before);
        let service = world.serve();
        let mut caller = world.call(&service);
        settled(&mut caller, "t");
        if somebody == "changes a file" {
            write(&repository.join("source"), "of somebody\n");
            write(&repository.join("deep/new"), "of somebody\n");
            let name = two(&refusal("land", "t-land", "file-in-the-way"));
            assert_eq!(caller.answer(&land_of("t")), name, "{step}");
            std::fs::remove_file(repository.join("deep/new")).unwrap();
            std::fs::remove_dir(repository.join("deep")).unwrap();
            assert_eq!(files(&world), before.replace("original", "of somebody"));
            assert_eq!(git(repository, &["status", "--porcelain"]), " M source");
            assert_eq!(tip(&world), base);
            assert_nothing_beside_the_index(&world);
            write(&repository.join("source"), "original\n");
            lands(&world, &mut caller, "t");
        } else {
            let other = ["commit-tree", "-p", &base, "-m", "x", "main^{tree}"];
            let other = git(repository, &other);
            git(repository, &["update-ref", "refs/heads/main", &other]);
            let name = two(&refusal("land", "t-land", "base-moved"));
            assert_eq!(caller.answer(&land_of("t")), name, "{step}");
            assert_eq!(files(&world), before);
            assert_eq!(git(repository, &["status", "--porcelain"]), "");
            assert_eq!(tip(&world), other);
            assert_nothing_beside_the_index(&world);
        }
    }
}

/// A Git process of an earlier service that still writes keeps the next one from starting.
pub(crate) fn still_writing() {
    let world = world();
    change(&world, &mut world.call(&world.serve()), "t");
    killed(&world, "dies:update-ref", "t");
    let lock = world.base().join("state/worktree/orders/t-land.lock");
    let lock = std::fs::File::open(lock).unwrap();
    let service = world.serve();
    let mut caller = world.call(&service);
    settled(&mut caller, "t");
    lock.lock().unwrap();
    let before = files(&world);
    for line in [two(&look("t-land")), land_of("t")] {
        let answer = caller.answer(&line);
        assert_eq!(field(&answer, "state"), "running", "{answer}");
        assert_eq!(field(&answer, "decided"), "", "{answer}");
    }
    assert_eq!(files(&world), before);
    drop(lock);
    lands(&world, &mut caller, "t");
}

/// Bring the commit of the join `id` to the base branch as a person does.
fn brought(world: &World, caller: &mut Caller, id: &str) -> String {
    let commit = field(&caller.answer(&look(id)), "commit");
    git(
        &world.repository,
        &["merge", "--quiet", "--ff-only", &commit],
    );
    assert_eq!(tip(world), commit);
    commit
}

/// A join has landed when the branch holds its change, whoever brought it there.
pub(crate) fn by_somebody() {
    let world = world();
    let service = world.serve();
    let mut caller = world.call(&service);
    let base = world.commit.clone();
    change(&world, &mut caller, "t");
    let has_landed = |caller: &mut Caller, id: &str| {
        let first = caller.answer(&look(id));
        assert_eq!(field(&first, "landed"), "", "{first}");
        let seen = caller.answer(&two(&look(id)));
        let landed = field(&seen, "landed");
        let without = seen.replace(&format!(r#","landed":"{landed}""#), "");
        assert_eq!(without, two(&first));
        landed
    };
    for id in ["t", "t-join", "t-keep"] {
        assert_eq!(has_landed(&mut caller, id), "", "{id}");
    }

    let one = brought(&world, &mut caller, "t-join");
    assert_eq!(has_landed(&mut caller, "t-join"), one);
    let later = advance(&world, "of-main", "of main\n");
    for id in ["t", "t-join"] {
        assert_eq!(has_landed(&mut caller, id), one, "{id}");
    }
    assert_eq!(has_landed(&mut caller, "t-keep"), "");

    // The order has nothing to bring, so nothing stands in its way.
    write(&world.repository.join("source"), "of somebody\n");
    std::fs::write(index_lock(&world), "").unwrap();
    let before = picture(&world);
    let answer = caller.answer(&land_of("t"));
    assert_eq!(answer, landed("land", "t", &base, &one));
    assert_eq!(caller.answer(&land_of("t")), answer);
    let seen = caller.answer(&two(&look("t-land")));
    assert_eq!(seen, landed("look", "t", &base, &one));
    assert_eq!(picture(&world), before);
    assert_eq!(tip(&world), later);
    assert_eq!(commits_of(&world, "t"), 0, "no commit is made");
    std::fs::remove_file(index_lock(&world)).unwrap();

    // A branch that went back holds it no more. The first answer stays, and a new order brings it.
    git(&world.repository, &["reset", "--quiet", "--hard", &base]);
    for id in ["t", "t-join"] {
        assert_eq!(has_landed(&mut caller, id), "", "{id}");
    }
    assert_eq!(caller.answer(&land_of("t")), answer);
    assert_eq!(tip(&world), base);
    let again = caller.answer(&land("again", "t-join", TITLE, None));
    let new = tip(&world);
    let expected = landed("land", "t", &base, &new).replace("t-land", "again");
    assert_eq!(again, expected);
    assert_ne!(new, one);
    for id in ["t", "t-join"] {
        assert_eq!(has_landed(&mut caller, id), new, "{id}");
    }

    // Of a tree it is the last join that landed.
    write(&world.tree("t").join("third"), "third\n");
    assert_eq!(caller.state(&keep("t-keep-2", "t")), "kept");
    assert_eq!(caller.state(&join("t-join-2", "t")), "joined");
    assert_eq!(has_landed(&mut caller, "t"), new);
    assert_eq!(has_landed(&mut caller, "t-join-2"), "");
    let second = brought(&world, &mut caller, "t-join-2");
    for (id, landed) in [("t", &second), ("t-join-2", &second), ("t-join", &new)] {
        assert_eq!(&has_landed(&mut caller, id), landed, "{id}");
    }
    drop(caller);
    drop(service);

    // Somebody brings it while a killed landing is open.
    let world = self::world();
    change(&world, &mut world.call(&world.serve()), "t");
    let before = files(&world);
    killed(&world, "dies:update-ref", "t");
    assert_ne!(files(&world), before);
    let service = world.serve();
    let mut caller = world.call(&service);
    let one = field(&caller.answer(&look("t-join")), "commit");
    git(
        &world.repository,
        &["update-ref", "refs/heads/main", &one, &world.commit],
    );
    settled(&mut caller, "t");
    let answer = caller.answer(&land_of("t"));
    assert_eq!(answer, landed("land", "t", &world.commit, &one));
    assert_eq!(tip(&world), one);
    assert_eq!(files(&world), before, "as if the order had not begun");
    assert_nothing_beside_the_index(&world);
}

pub(crate) fn by_somebody_kills() {
    let world = world();
    kill_at_every_call(
        &world,
        "held",
        |id| {
            let service = world.serve();
            let mut caller = world.call(&service);
            joined(&world, &mut caller, id, &[("source", id)], &[]);
            brought(&world, &mut caller, &format!("{id}-join"));
        },
        land_of,
        |id, caller| {
            let before = picture(&world);
            settled(caller, id);
            let join = caller.answer(&look(&format!("{id}-join")));
            let (base, commit) = (field(&join, "base"), field(&join, "commit"));
            let expected = landed("land", id, &base, &commit);
            assert_eq!(caller.answer(&land_of(id)), expected);
            assert_eq!(caller.answer(&land_of(id)), expected);
            assert_eq!(tip(&world), commit);
            assert_eq!(picture(&world), before);
            assert_eq!(commits_of(&world, id), 0);
            assert_nothing_beside_the_index(&world);
        },
    );
}
