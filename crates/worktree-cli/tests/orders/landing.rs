//! What a landing leaves in the primary checkout when it is refused, killed or overtaken.

use super::land::{
    TITLE, assert_nothing_beside_the_index, change, commits_of, files, index_lock, joined, killed,
    land, land_of, landed, lands, picture, refused, refused_landing, settled, tip, two, world,
};
use super::work::{advance, content, field, join, keep, make_from, write};
use super::{
    Caller, PATIENCE, Service, World, at_the_gate, bound, finish, git, kill_at_every_call, look,
    make, refusal,
};
use std::io::{BufRead as _, BufReader, Read as _};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The directory of the service beside the index.
fn beside(world: &World) -> PathBuf {
    world.repository.join(".git/worktree-land")
}

fn go_on(mut held: TcpStream) {
    held.shutdown(Shutdown::Write).unwrap();
    held.read_to_end(&mut Vec::new()).unwrap();
}

/// The answer to `line`, while `at` runs at each Git call that waits at `gate`.
fn answer_at(gate: &TcpListener, caller: &mut Caller, line: &str, at: impl Fn() + Sync) -> String {
    let answered = AtomicBool::new(false);
    let answer = std::thread::scope(|scope| {
        scope.spawn(|| {
            loop {
                let held = at_the_gate(gate);
                if answered.load(Ordering::SeqCst) {
                    return;
                }
                at();
                go_on(held);
            }
        });
        let answer = caller.ask(line);
        answered.store(true, Ordering::SeqCst);
        TcpStream::connect(gate.local_addr().unwrap()).unwrap();
        answer
    });
    answer.unwrap()
}

fn gate() -> (TcpListener, SocketAddr) {
    let gate = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = gate.local_addr().unwrap();
    (gate, address)
}

/// Stage a file no order knows, and change it once more. Returns its entry in the index.
fn stage(world: &World) -> String {
    let repository = &world.repository;
    write(&repository.join("staged"), "of somebody\n");
    git(repository, &["add", "staged"]);
    write(&repository.join("staged"), "of somebody, later\n");
    staged(world)
}

fn staged(world: &World) -> String {
    git(&world.repository, &["ls-files", "-s", "staged"])
}

/// The landing of `id` ends, and what [`stage`] left is as it was.
fn lands_beside(world: &World, caller: &mut Caller, id: &str, entry: &str) {
    let base = field(&caller.answer(&look(&format!("{id}-join"))), "base");
    let answer = caller.answer(&land_of(id));
    assert_eq!(answer, landed("land", id, &base, &tip(world)));
    assert_eq!(staged(world), entry, "{id}");
    let held = std::fs::read_to_string(world.repository.join("staged")).unwrap();
    assert_eq!(held, "of somebody, later\n");
    assert_eq!(
        git(&world.repository, &["status", "--porcelain"]),
        "AM staged"
    );
    assert_nothing_beside_the_index(world);
}

/// A kill while the files go back leaves the index as it was, wherever it comes.
pub(crate) fn killed_twice() {
    let world = world();
    let entry = stage(&world);
    kill_at_every_call(
        &world,
        "back",
        |id| {
            let service = world.serve();
            let mut caller = world.call(&service);
            // The first kill leaves the beginning of this in the one file, and not the other one.
            let changed = format!("changed by {id}\n");
            let new = [("source", changed.as_str()), ("deep/added", id)];
            joined(&world, &mut caller, id, &new, &["deep"]);
            drop(service);
            killed(&world, "half-written", id);
        },
        land_of,
        |id, caller| {
            settled(caller, id);
            lands_beside(&world, caller, id, &entry);
        },
    );

    // While the lock says that files are being written, the copy of the index is a whole one.
    let world = self::world();
    change(&world, &mut world.call(&world.serve()), "t");
    let entry = stage(&world);
    killed(&world, "half-written", "t");
    killed(&world, "dies:ls-files", "t");
    let copy = beside(&world).join("before");
    if let Ok(whole) = std::fs::read(&copy) {
        // What a kill in the middle of a copy would leave.
        std::fs::write(&copy, &whole[..whole.len() / 2]).unwrap();
    }
    let service = world.serve();
    let mut caller = world.call(&service);
    settled(&mut caller, "t");
    lands_beside(&world, &mut caller, "t", &entry);
}

/// A copy of the index that is not what the lock says is put nowhere.
pub(crate) fn copy_not_whole() {
    for what in ["cut", "gone", "all gone"] {
        let world = world();
        change(&world, &mut world.call(&world.serve()), "t");
        let entry = stage(&world);
        killed(&world, "dies:update-ref", "t");
        let copy = beside(&world).join("before");
        let whole = std::fs::read(&copy).unwrap();
        let aside = world.base().join("aside");
        match what {
            "cut" => std::fs::write(&copy, &whole[..whole.len() / 2]).unwrap(),
            "gone" => std::fs::remove_file(&copy).unwrap(),
            _ => std::fs::rename(beside(&world), &aside).unwrap(),
        }
        let held = || {
            let own = world.repository.join(".git");
            let read = |name: &str| std::fs::read(own.join(name)).unwrap();
            (files(&world), read("index"), read("index.lock"))
        };
        let before = held();
        let service = world.serve();
        let mut caller = world.call(&service);
        settled(&mut caller, "t");
        let refused = two(&refusal("land", "t-land", "service-failed"));
        for _ in 0..2 {
            assert_eq!(caller.answer(&land_of("t")), refused, "{what}");
            assert_eq!(held(), before, "{what}");
            assert_eq!(tip(&world), world.commit, "{what}");
        }
        if what == "all gone" {
            std::fs::rename(&aside, beside(&world)).unwrap();
        } else {
            std::fs::write(&copy, &whole).unwrap();
        }
        lands_beside(&world, &mut caller, "t", &entry);
    }
}

/// A file that was on its way back when a kill came goes back whole.
pub(crate) fn cut_on_the_way_back() {
    let world = world();
    change(&world, &mut world.call(&world.serve()), "t");
    let before = files(&world);
    killed(&world, "half-written", "t");
    write(&world.repository.join("source"), "orig");
    write(&world.repository.join("second"), "");
    let other = ["commit-tree", "-p", &world.commit, "-m", "x", "main^{tree}"];
    let other = git(&world.repository, &other);
    git(
        &world.repository,
        &["update-ref", "refs/heads/main", &other],
    );
    let service = world.serve();
    let mut caller = world.call(&service);
    settled(&mut caller, "t");
    let name = two(&refusal("land", "t-land", "base-moved"));
    assert_eq!(caller.answer(&land_of("t")), name);
    assert_eq!(files(&world), before);
    assert_eq!(git(&world.repository, &["status", "--porcelain"]), "");
    assert_nothing_beside_the_index(&world);
}

pub(crate) fn back_with_land_off() {
    refused_after_a_kill("land = false", "land-not-allowed");
}

pub(crate) fn back_with_a_filter() {
    refused_after_a_kill("a filter", "filter-not-allowed");
}

pub(crate) fn back_with_another_filter() {
    refused_after_a_kill("a listed filter", "filter-not-allowed");
}

pub(crate) fn back_with_another_base() {
    refused_after_a_kill("another base", "base-moved");
}

pub(crate) fn back_without_a_commit() {
    refused_after_a_kill("no commit", "commit-not-made");
}

/// Whatever refuses the order after a kill, the files are back before it does.
fn refused_after_a_kill(what: &str, name: &str) {
    let world = world();
    let repository = &world.repository;
    if what == "a listed filter" {
        advance(&world, ".gitattributes", "source filter=own\n");
        world.allow_filter("own");
        let upper = world.base().join("upper");
        std::fs::write(&upper, "#!/bin/sh\ntr a-z A-Z\n").unwrap();
        super::set_mode(&upper, 0o755);
        world.set("filter.own.smudge", upper.to_str().unwrap());
        let lower = world.base().join("lower");
        std::fs::write(&lower, "#!/bin/sh\ntr A-Z a-z\n").unwrap();
        super::set_mode(&lower, 0o755);
        world.set("filter.own.clean", lower.to_str().unwrap());
        std::fs::remove_file(repository.join("source")).unwrap();
        git(repository, &["checkout", "--", "source"]);
    }
    change(&world, &mut world.call(&world.serve()), "t");
    git(repository, &["update-ref", "refs/heads/other", "main"]);
    let (before, own) = (picture(&world), files(&world));
    killed(&world, "dies:update-ref", "t");
    assert_ne!(files(&world), own);
    let base = "base = 'refs/heads/main'";
    let made = field_of_landing(&world, "commit_id");
    match what {
        "land = false" => world.change_setting("land = true", "land = false"),
        "another base" => world.change_setting(base, "base = 'refs/heads/other'"),
        "no commit" => {
            // Its directory holds objects alone that nothing needs, once the others are packed.
            git(repository, &["repack", "-a", "-d", "-q"]);
            git(repository, &["prune-packed", "-q"]);
            let objects = repository.join(".git/objects").join(&made[..2]);
            std::fs::remove_dir_all(&objects).unwrap();
            std::fs::write(&objects, "").unwrap();
        }
        _ => {}
    }
    let service = world.serve();
    let mut caller = world.call(&service);
    // The service does not start with a filter it does not allow.
    if what == "a filter" {
        world.set("filter.own.smudge", "/bin/false");
        world.set("filter.own.required", "true");
    } else if what == "a listed filter" {
        world.set("filter.own.smudge", "false");
    }
    settled(&mut caller, "t");
    let refused = two(&refusal("land", "t-land", name));
    for _ in 0..2 {
        assert_eq!(caller.answer(&land_of("t")), refused, "{what}");
        assert!(!index_lock(&world).exists(), "{what}");
        assert_nothing_beside_the_index(&world);
        assert_eq!(picture(&world), before, "{what}");
    }
    drop(caller);
    drop(service);
    match what {
        "land = false" => world.change_setting("land = false", "land = true"),
        "another base" => world.change_setting("base = 'refs/heads/other'", base),
        "no commit" => {
            std::fs::remove_file(repository.join(".git/objects").join(&made[..2])).unwrap();
        }
        "a filter" => {
            git(repository, &["config", "--remove-section", "filter.own"]);
        }
        _ => {
            let upper = world.base().join("upper");
            world.set("filter.own.smudge", upper.to_str().unwrap());
        }
    }
    let commit = lands(&world, &mut world.call(&world.serve()), "t");
    assert_eq!(commit, made, "{what}");
}

/// `column` of the one saved landing.
fn field_of_landing(world: &World, column: &str) -> String {
    let query = format!("SELECT {column} FROM typed_landings_1 WHERE id='t-land'");
    let registry = world.registry();
    registry.query_row(&query, [], |row| row.get(0)).unwrap()
}

/// A person who makes a branch while the files are written goes on from the old commit.
pub(crate) fn switched() {
    for args in [
        &["switch", "--quiet", "-c", "mine"][..],
        &["checkout", "-b", "mine"],
        &["branch", "-m", "main", "mine"],
    ] {
        let world = world();
        change(&world, &mut world.call(&world.serve()), "t");
        let before = files(&world);
        let (gate, address) = gate();
        let service = world.start("wait:update-ref", Some(address)).unwrap();
        let mut caller = world.call(&service);
        let answer = answer_at(&gate, &mut caller, &land_of("t"), || {
            assert_ne!(files(&world), before);
            git(&world.repository, args);
        });
        let repository = &world.repository;
        let mine = git(repository, &["rev-parse", "refs/heads/mine"]);
        assert_eq!(mine, world.commit, "{args:?}");
        if args.contains(&"-m") {
            let gone = two(&refusal("land", "t-land", "base-moved"));
            assert_eq!(answer, gone, "{args:?}");
            // So it is when the order begins without the branch.
            assert_eq!(caller.answer(&land_of("t")), gone);
            assert_eq!(caller.state(&two(&look("t"))), "made");
        } else {
            let commit = tip(&world);
            assert_ne!(commit, world.commit);
            assert_eq!(answer, landed("land", "t", &world.commit, &commit));
        }
        assert_eq!(
            git(repository, &["symbolic-ref", "HEAD"]),
            "refs/heads/mine",
            "{args:?}"
        );
        assert_eq!(files(&world), before, "{args:?}");
        assert_eq!(git(repository, &["status", "--porcelain"]), "", "{args:?}");
        assert_nothing_beside_the_index(&world);
    }

    // The branch goes to another tree after the last look at the files.
    let world = world();
    let repository = &world.repository;
    change(&world, &mut world.call(&world.serve()), "t");
    let (gate, address) = gate();
    let service = world.start("wait:ls-files", Some(address)).unwrap();
    let mut caller = world.call(&service);
    let other = world.base().join("other");
    let answer = answer_at(&gate, &mut caller, &land_of("t"), || {
        if index_lock(&world).exists() && !other.exists() {
            git(repository, &["switch", "--quiet", "-c", "mine"]);
            let path = other.to_str().unwrap();
            git(repository, &["worktree", "add", "--quiet", path, "main"]);
        }
    });
    let name = two(&refusal("land", "t-land", "base-in-other-tree"));
    assert_eq!(answer, name);
    assert_eq!(tip(&world), world.commit);
    for tree in [repository, &other] {
        assert_eq!(git(tree, &["status", "--porcelain"]), "");
    }
    assert_nothing_beside_the_index(&world);
}

/// Let `git` in the repository of `world` work on the index `by-hand`.
fn by_hand(world: &World, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(&world.repository)
        .args(args)
        .env("GIT_INDEX_FILE", world.base().join("by-hand"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

/// Let the join of `id` stand for a commit with `entry` on top of the base, which no keep makes.
fn from_hand(world: &World, id: &str, entry: &str) {
    let repository = &world.repository;
    by_hand(world, &["read-tree", "main"]);
    by_hand(world, &["update-index", "--add", "--cacheinfo", entry]);
    let tree = by_hand(world, &["write-tree"]);
    let commit = git(repository, &["commit-tree", "-p", "main", "-m", "x", &tree]);
    let step = format!("UPDATE typed_steps_1 SET commit_id='{commit}' WHERE id='{id}-join'");
    assert_eq!(world.registry().execute(&step, []).unwrap(), 1);
}

/// A path as long as the checkout takes goes back as well, and a longer one is refused before a
/// file is written.
pub(crate) fn long_path() {
    for (last, name) in [(40, "landed"), (60, "base-not-moved")] {
        let world = world();
        let repository = &world.repository;
        let new = [("source", "changed\n")];
        joined(&world, &mut world.call(&world.serve()), "t", &new, &[]);
        let blob = git(repository, &["rev-parse", "main:source"]);
        let path = format!("{}/", "d".repeat(200)).repeat(20) + &"f".repeat(last);
        from_hand(&world, "t", &format!("100644,{blob},{path}"));
        let clean = || {
            assert_eq!(git(repository, &["status", "--porcelain"]), "");
            assert!(!repository.join("d".repeat(200)).exists());
            assert_eq!(tip(&world), world.commit);
            assert_nothing_beside_the_index(&world);
        };
        if name == "landed" {
            killed(&world, "dies:update-ref", "t");
            assert!(repository.join("d".repeat(200)).exists());
            // Something of somebody stands against the order, so the files have to go back.
            write(&repository.join(".git/HEAD.lock"), "");
            let service = world.serve();
            let mut caller = world.call(&service);
            settled(&mut caller, "t");
            let refused = two(&refusal("land", "t-land", "checkout-locked"));
            assert_eq!(caller.answer(&land_of("t")), refused);
            std::fs::remove_file(repository.join(".git/HEAD.lock")).unwrap();
            clean();
        }
        let service = world.serve();
        let mut caller = world.call(&service);
        assert_eq!(caller.state(&land_of("t")), name);
        if name == "landed" {
            assert_eq!(git(repository, &["status", "--porcelain"]), "");
            assert_ne!(tip(&world), world.commit);
        } else {
            clean();
        }
    }
}

/// Settings of the repository that lead its files to another place refuse the order.
pub(crate) fn other_place() {
    let world = world();
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    let outside = world.base().join("outside");
    for (path, held) in [
        ("source", "original\n"),
        ("second", "second\n"),
        (".gitignore", "ignored\n"),
    ] {
        write(&outside.join(path), held);
    }
    let own = files(&world);
    for value in [outside.to_str().unwrap(), "../../../outside"] {
        world.set("core.worktree", value);
        let refused = two(&refusal("land", "t-land", "checkout-elsewhere"));
        assert_eq!(caller.answer(&land_of("t")), refused, "{value}");
        assert_eq!(tip(&world), world.commit);
        assert_eq!(files(&world), own);
        let held = std::fs::read_to_string(outside.join("source")).unwrap();
        assert_eq!(held, "original\n");
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 3);
        assert_nothing_beside_the_index(&world);
    }
    git(&world.repository, &["config", "--unset", "core.worktree"]);
    lands(&world, &mut caller, "t");
}

/// The service with Git doing `step`, and what it writes to the operator.
fn logged(world: &World, step: &str, gate: SocketAddr) -> (Service, BufReader<ChildStderr>) {
    let mut command = world.service(step);
    command
        .env(super::GATE, gate.to_string())
        .stderr(Stdio::piped());
    let mut service = World::listening(command).unwrap();
    let said = BufReader::new(service.child.stderr.take().unwrap());
    (service, said)
}

/// A lock the service cannot take away again is told to the operator, with what the order was
/// refused for.
pub(crate) fn lock_that_stays() {
    let world = world();
    change(&world, &mut world.call(&world.serve()), "t");
    let (gate, address) = gate();
    let (service, mut said) = logged(&world, "wait:-n", address);
    let mut caller = world.call(&service);
    let lock = index_lock(&world);
    let answer = answer_at(&gate, &mut caller, &land_of("t"), || {
        if lock.is_file() {
            std::fs::remove_file(&lock).unwrap();
            write(&lock.join("of-somebody"), "");
            write(&world.repository.join("source"), "of somebody\n");
        }
    });
    let name = two(&refusal("land", "t-land", "file-in-the-way"));
    assert_eq!(answer, name);
    let line = bound::within(PATIENCE, "the line of the refusal", || {
        let mut lines = said.by_ref().lines().map(Result::unwrap);
        lines.find(|line| line.contains("t-land")).unwrap()
    });
    assert!(line.contains("source"), "{line}");
    assert!(line.contains("index.lock"), "{line}");
}

/// What is in the way is seen before the index is locked, so an order that is refused for it keeps
/// no Git command of a person from working, however often it is sent.
pub(crate) fn no_lock_for_a_refusal() {
    let world = world();
    change(&world, &mut world.call(&world.serve()), "t");
    write(&world.repository.join("source"), "of somebody\n");
    let (gate, address) = gate();
    let service = world.start("wait:ls-files", Some(address)).unwrap();
    let mut caller = world.call(&service);
    let (looks, locked) = (AtomicUsize::new(0), AtomicBool::new(false));
    let name = two(&refusal("land", "t-land", "file-in-the-way"));
    for _ in 0..3 {
        let answer = answer_at(&gate, &mut caller, &land_of("t"), || {
            looks.fetch_add(1, Ordering::SeqCst);
            locked.fetch_or(index_lock(&world).exists(), Ordering::SeqCst);
        });
        assert_eq!(answer, name);
    }
    assert!(looks.load(Ordering::SeqCst) >= 3);
    assert!(!locked.load(Ordering::SeqCst), "the index was locked");
}

/// What the repository and the registry hold of landings.
fn left(world: &World) -> (String, i64) {
    let objects = git(&world.repository, &["count-objects"]);
    let rows = "SELECT COUNT(*) FROM typed_landings_1";
    let rows = world.registry().query_row(rows, [], |row| row.get(0));
    (objects, rows.unwrap())
}

/// An order that is refused by what stands leaves no commit and no saved order, whatever its id.
pub(crate) fn leaves_nothing() {
    let world = world();
    let repository = &world.repository;
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    let own = repository.join(".git");
    let mut number = 0;
    let mut refuse = |caller: &mut Caller, name: &str| {
        let before = left(&world);
        for _ in 0..2 {
            number += 1;
            let id = format!("n{number}");
            let order = land(&id, "t-join", TITLE, Some(&id));
            refused(&world, caller, &id, &order, name);
            let unknown = two(&refusal("look", &id, "id-unknown"));
            assert_eq!(caller.answer(&two(&look(&id))), unknown);
        }
        assert_eq!(left(&world), before, "{name}");
    };
    write(&repository.join("source"), "of somebody\n");
    refuse(&mut caller, "file-in-the-way");
    write(&repository.join("source"), "original\n");
    for lock in ["index.lock", "HEAD.lock"] {
        write(&own.join(lock), "");
        refuse(&mut caller, "checkout-locked");
        std::fs::remove_file(own.join(lock)).unwrap();
    }
    write(&own.join("refs/heads/main.lock"), "");
    refuse(&mut caller, "ref-locked");
    std::fs::remove_file(own.join("refs/heads/main.lock")).unwrap();
    world.set("filter.own.smudge", "/bin/cat");
    refuse(&mut caller, "filter-not-allowed");
    git(repository, &["config", "--unset", "filter.own.smudge"]);
    git(repository, &["switch", "--quiet", "-c", "side"]);
    let other = world.base().join("other");
    let path = other.to_str().unwrap();
    git(repository, &["worktree", "add", "--quiet", path, "main"]);
    refuse(&mut caller, "base-in-other-tree");
    git(repository, &["worktree", "remove", path]);
    git(repository, &["switch", "--quiet", "main"]);
    advance(&world, "of-main", "of main\n");
    refuse(&mut caller, "base-moved");
}

/// The locks of the primary checkout count as well when nothing has the branch checked out.
pub(crate) fn locks_beside_the_branch() {
    let world = world();
    let repository = &world.repository;
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    git(repository, &["switch", "--quiet", "-c", "side"]);
    let own = repository.join(".git");
    for (lock, name) in [
        ("index.lock", "checkout-locked"),
        ("HEAD.lock", "checkout-locked"),
        ("refs/heads/main.lock", "ref-locked"),
    ] {
        write(&own.join(lock), "");
        refused(&world, &mut caller, "t-land", &land_of("t"), name);
        std::fs::remove_file(own.join(lock)).unwrap();
    }
    std::fs::create_dir(own.join("rebase-merge")).unwrap();
    refused_landing(&world, &mut caller, "t", "checkout-locked");
    std::fs::remove_dir(own.join("rebase-merge")).unwrap();
    lands(&world, &mut caller, "t");
}

/// A file of the change that is missing or that Git was told not to look at is in the way.
pub(crate) fn missing_or_marked() {
    let world = world();
    let repository = &world.repository;
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    for path in ["source", "second"] {
        for mark in ["assume-unchanged", "skip-worktree"] {
            git(repository, &["update-index", &format!("--{mark}"), path]);
            refused_landing(&world, &mut caller, "t", "file-in-the-way");
            let no = format!("--no-{mark}");
            git(repository, &["update-index", &no, path]);
        }
        std::fs::remove_file(repository.join(path)).unwrap();
        refused_landing(&world, &mut caller, "t", "file-in-the-way");
        assert!(!repository.join(path).exists(), "{path} stays away");
        git(repository, &["checkout", "--quiet", "--", path]);
    }
    lands(&world, &mut caller, "t");
}

/// A commit with a link or a submodule is refused by its name, and none of it is written.
pub(crate) fn no_files_alone() {
    let world = world();
    let repository = &world.repository;
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    let blob = git(repository, &["rev-parse", "main:source"]);
    for (entry, name) in [
        (format!("120000,{blob},new"), "link-in-tree"),
        (format!("160000,{},new", world.commit), "repository-in-tree"),
    ] {
        from_hand(&world, "t", &entry);
        refused_landing(&world, &mut caller, "t", name);
        assert!(!repository.join("new").exists());
    }
}

/// The attributes of the new commit say how a file of it is written, after a kill too.
pub(crate) fn attributes() {
    for step in ["", "half-written", "dies:update-ref"] {
        let world = world();
        let new = [
            ("source", "changed\n"),
            ("deep/added", "added\n"),
            (".gitattributes", "* eol=crlf\n"),
        ];
        joined(&world, &mut world.call(&world.serve()), "t", &new, &[]);
        let before = picture(&world);
        if !step.is_empty() {
            killed(&world, step, "t");
            write(&world.repository.join(".git/HEAD.lock"), "");
            let service = world.serve();
            let mut caller = world.call(&service);
            settled(&mut caller, "t");
            let name = two(&refusal("land", "t-land", "checkout-locked"));
            assert_eq!(caller.answer(&land_of("t")), name);
            std::fs::remove_file(world.repository.join(".git/HEAD.lock")).unwrap();
            assert_eq!(picture(&world), before);
        }
        lands(&world, &mut world.call(&world.serve()), "t");
        let held = std::fs::read_to_string(world.repository.join("source")).unwrap();
        assert_eq!(held, "changed\r\n", "{step}");
    }
}

/// `land` needs the join and not its tree.
pub(crate) fn tree_gone() {
    for gone in [false, true] {
        let world = world();
        let service = world.serve();
        let mut caller = world.call(&service);
        change(&world, &mut caller, "t");
        assert_eq!(caller.state(&finish("t")), "finished");
        if gone {
            let tree = world.tree("t");
            git(
                &world.repository,
                &[
                    "push",
                    "--quiet",
                    "origin",
                    "refs/worktree-orders/*:refs/heads/orders/*",
                ],
            );
            git(&world.repository, &["fetch", "--quiet", "origin"]);
            let path = world.repository.to_str().unwrap();
            world.ok(&["gc", "--repo", path, "--apply", "--id", "t"]);
            assert!(!tree.exists());
        }
        lands(&world, &mut caller, "t");
    }
}

/// Bring the files of the change back as the documentation tells a person to, without the service.
pub(crate) fn by_hand_alone() {
    for step in ["half-written", "dies:update-ref"] {
        let world = world();
        let repository = &world.repository;
        write(&repository.join("of-somebody"), "original\n");
        git(repository, &["add", "."]);
        git(repository, &["commit", "-m", "of-somebody"]);
        let base = tip(&world);
        change(&world, &mut world.call(&world.serve()), "t");
        write(&repository.join("of-somebody"), "of somebody\n");
        let entry = stage(&world);
        let before = picture(&world);
        let one = field(
            &world.call(&world.serve()).answer(&look("t-join")),
            "commit",
        );
        killed(&world, step, "t");
        let first = std::fs::read_to_string(index_lock(&world)).unwrap();
        assert!(first.starts_with("worktree land t-land\n"), "{first}");

        std::fs::rename(beside(&world).join("before"), repository.join(".git/index")).unwrap();
        for path in [index_lock(&world), beside(&world)] {
            if path.is_dir() {
                std::fs::remove_dir_all(path).unwrap();
            } else {
                std::fs::remove_file(path).unwrap();
            }
        }
        let args = ["diff-tree", "-r", "--no-commit-id", "--name-status", &one];
        for line in git(repository, &args).lines() {
            let (kind, path) = line.split_once('\t').unwrap();
            if kind != "A" {
                let args = [
                    "restore",
                    "--source=HEAD",
                    "--staged",
                    "--worktree",
                    "--",
                    path,
                ];
                git(repository, &args);
            } else if repository.join(path).exists() {
                std::fs::remove_file(repository.join(path)).unwrap();
            }
        }
        if repository.join("deep").exists() {
            std::fs::remove_dir(repository.join("deep")).unwrap();
        }
        assert_eq!(picture(&world), before, "{step}");
        assert_eq!(staged(&world), entry);
        assert_eq!(tip(&world), base);

        let answer = world.call(&world.serve()).answer(&land_of("t"));
        assert_eq!(answer, landed("land", "t", &base, &tip(&world)));
        assert_eq!(staged(&world), entry);
        assert_eq!(
            git(repository, &["status", "--porcelain"]),
            " M of-somebody\nAM staged"
        );
    }
}

/// `git gc` can take the commit of a landing that no ref holds yet. The same one is made again.
pub(crate) fn commit_gone() {
    for step in ["half-written", "dies:update-ref"] {
        let world = world();
        change(&world, &mut world.call(&world.serve()), "t");
        killed(&world, step, "t");
        let made = field_of_landing(&world, "commit_id");
        git(&world.repository, &["prune", "--expire=now"]);
        let objects = git(
            &world.repository,
            &["cat-file", "--batch-all-objects", "--batch-check"],
        );
        assert!(!objects.contains(&made), "{step}");
        let service = world.serve();
        let mut caller = world.call(&service);
        settled(&mut caller, "t");
        assert_eq!(lands(&world, &mut caller, "t"), made, "{step}");
        assert_eq!(commits_of(&world, "t"), 1);
    }
}

/// A Git call at its limit is ended, and the files go back.
pub(crate) fn time_limit() {
    let world = world();
    change(&world, &mut world.call(&world.serve()), "t");
    world.change_setting("git_seconds = 1000", "git_seconds = 5");
    let before = picture(&world);
    for step in ["stuck-half-written", "stall:update-ref"] {
        let (gate, address) = gate();
        let service = world.start(step, Some(address)).unwrap();
        let mut caller = world.call(&service);
        let limit = two(&refusal("land", "t-land", "time-limit"));
        assert_eq!(caller.answer(&land_of("t")), limit, "{step}");
        let mut held = at_the_gate(&gate);
        held.read_to_end(&mut Vec::new())
            .expect("no process of the call is left");
        assert_eq!(picture(&world), before, "{step}");
        assert_nothing_beside_the_index(&world);
        let seen = settled(&mut caller, "t");
        assert_eq!(field(&seen, "decided"), "true", "{seen}");
    }
    let made = field_of_landing(&world, "commit_id");
    let service = world.serve();
    assert_eq!(lands(&world, &mut world.call(&service), "t"), made);
}

/// The id of a landing is of its repository, and names no start of a tree or of a file.
pub(crate) fn id_of_a_landing() {
    let world = world();
    let service = world.serve();
    let mut caller = world.call(&service);
    change(&world, &mut caller, "t");
    lands(&world, &mut caller, "t");
    let files = r#"{"version":2,"order":"show","id":"f","from":"t-land","files":["source"]}"#;
    let unknown = two(&refusal("show", "f", "start-unknown"));
    assert_eq!(caller.answer(files), unknown);
    for line in [make_from("m", "t-land"), two(&make_from("m", "t-land"))] {
        assert_eq!(caller.state(&line), "start-unknown");
    }
    let away = "UPDATE typed_landings_1 SET repository_root='/nowhere' WHERE id='t-land'";
    assert_eq!(world.registry().execute(away, []).unwrap(), 1);
    refused(&world, &mut caller, "t-land", &land_of("t"), "id-taken");
    let unknown = two(&refusal("look", "t-land", "id-unknown"));
    assert_eq!(caller.answer(&two(&look("t-land"))), unknown);
}

/// A name in a commit reaches Git as a name, however it looks.
pub(crate) fn strange_names() {
    let world = world();
    let repository = &world.repository;
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&make("t", "refresh", &tip(&world))), "made");
    let tree = world.tree("t");
    let names = [
        "-u",
        "--prefix=x",
        ":(top)x",
        "a\nb",
        "a\\b",
        "\"q\"",
        "a\tx",
        " lead",
    ];
    for name in names {
        write(&tree.join(name), "x\n");
    }
    assert_eq!(caller.state(&keep("t-keep", "t")), "kept");
    assert_eq!(caller.state(&join("t-join", "t")), "joined");
    drop(caller);
    drop(service);
    let before = picture(&world);
    killed(&world, "dies:update-ref", "t");
    write(&repository.join(".git/HEAD.lock"), "");
    let service = world.serve();
    let mut caller = world.call(&service);
    settled(&mut caller, "t");
    let name = two(&refusal("land", "t-land", "checkout-locked"));
    assert_eq!(caller.answer(&land_of("t")), name);
    std::fs::remove_file(repository.join(".git/HEAD.lock")).unwrap();
    assert_eq!(picture(&world), before);
    let commit = lands(&world, &mut caller, "t");
    for name in names {
        assert_eq!(content(&world, &commit, name), "x");
        let held = std::fs::read_to_string(repository.join(Path::new(name))).unwrap();
        assert_eq!(held, "x\n");
    }
}
