//! A Git call whose guard fails is no answer of Git, whichever call of an order it is.
//!
//! The service is `worktree serve` where Git cannot be started at all. Where the guard of one call
//! alone fails, it is this test executable: a program that embeds the libraries, with a guard that
//! fails when it is told to, or that runs a program in the place of Git which ends as Git does in
//! a repository it cannot read.

use super::work::{advance, content, field, join, keep, show, write};
use super::{World, finish, look, make, refused_start, state};
use b10x_worktree::work::{Author, WorkSettings};
use b10x_worktree::{DeskSettings, OrderDesk, SystemClock, TreeBounds, WorktreeManager};
use b10x_worktree_domain::{GitRevision, OrderMessage};
use b10x_worktree_git::{OrderPrograms, ProcessGit};
use b10x_worktree_state::{
    SqliteRegistry, config_path, load_config, registry_path, resolve_policy, state_home,
};
use std::ffi::OsString;
use std::io::{BufRead as _, BufReader, Write as _};
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, ExitCode, Stdio};
use std::time::Duration;

/// The first argument that makes this executable the embedding program.
pub(crate) const EMBEDDER: &str = "an-embedder";
/// Names the file with the number of the call that fails.
const FAILS: &str = "WORKTREE_TEST_GUARD_FAILS";
/// What stands behind the number of an [`Unreadable`](Fault::Unreadable) call.
const UNREADABLE: &str = " unreadable";

/// What goes wrong with one call.
#[derive(Clone, Copy)]
enum Fault {
    /// Its guard ends before it starts Git.
    Guard,
    /// It looks for a commit, and Git cannot read the repository. Only such calls count.
    Unreadable,
}

/// The file that grows by one octet per call, beside the one with the number.
fn calls(fails: &Path) -> PathBuf {
    fails.with_file_name("guards")
}

/// The guard of the embedding program: `args` are the id of the service and the command.
pub(crate) fn guard(args: &[OsString]) -> ExitCode {
    let fails = PathBuf::from(std::env::var_os(FAILS).expect("the file is named"));
    let told = std::fs::read_to_string(&fails).unwrap();
    let unreadable = told.strip_suffix(UNREADABLE);
    let mut command = args[1..].to_vec();
    if unreadable.is_none() || command.iter().any(|arg| arg == "--verify") {
        let mut count = std::fs::OpenOptions::new()
            .append(true)
            .open(calls(&fails))
            .unwrap();
        count.write_all(b".").unwrap();
        let now = count.metadata().unwrap().len().to_string();
        if told == now {
            // What a program ends with that found no way to start Git.
            return ExitCode::FAILURE;
        }
        if unreadable == Some(now.as_str()) {
            command = ["sh", "-c", "exit 128"].map(OsString::from).to_vec();
        }
    }
    let service = args[0].to_str().unwrap().parse().unwrap();
    std::process::exit(b10x_worktree_git::guard(service, &command).unwrap())
}

/// The embedding program: it reads one order per line and writes one answer per line.
pub(crate) fn embedder(repository: &Path) -> ExitCode {
    let whole = |number| NonZeroU64::new(number).unwrap();
    let many = NonZeroUsize::new(1000).unwrap();
    let state = state_home().unwrap().join("worktree");
    let registry = SqliteRegistry::open(&registry_path().unwrap()).unwrap();
    registry.prepare_orders().unwrap();
    let config = load_config(&config_path().unwrap()).unwrap();
    let policy = resolve_policy(&config, repository).unwrap().clone();
    let git = ProcessGit::for_orders(
        state.join("orders"),
        OrderPrograms::default(),
        Duration::from_secs(1000),
    )
    .unwrap();
    let manager =
        WorktreeManager::new(git, registry, SystemClock).with_archive_root(state.join("archives"));
    let author = Author::new("Order Service".into(), "orders@example.invalid".into()).unwrap();
    let settings = DeskSettings {
        base: GitRevision::new("refs/remotes/origin/main").unwrap(),
        trees: many,
        tree: TreeBounds {
            bytes: whole(1_000_000),
            path_bytes: whole(1_000_000),
        },
        work: WorkSettings {
            author,
            keep_files: whole(1000),
            keep_bytes: whole(100_000),
            commits: many,
            show_file_bytes: whole(10_000),
            show_bytes: whole(100_000),
        },
    };
    let desk = OrderDesk::new(manager, policy, repository, settings, |id, name, reason| {
        eprintln!(
            "embedder: {id}: {name:?}: {}: {}",
            reason.code, reason.message
        );
    })
    .unwrap();
    for line in std::io::stdin().lines() {
        let order: OrderMessage = serde_json::from_str(&line.unwrap()).unwrap();
        let answer = desk.answer(order.check().unwrap());
        println!("{}", serde_json::to_string(&answer).unwrap());
    }
    ExitCode::SUCCESS
}

struct Embedder {
    child: Child,
    orders: ChildStdin,
    answers: BufReader<ChildStdout>,
    fails: PathBuf,
}

impl Embedder {
    fn start(world: &World) -> Self {
        let fails = world.base().join("fails");
        std::fs::write(&fails, "none").unwrap();
        std::fs::write(calls(&fails), "").unwrap();
        let mut child = world
            .within(&std::env::current_exe().unwrap())
            .arg(EMBEDDER)
            .arg(&world.repository)
            .env(FAILS, &fails)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut embedder = Self {
            orders: child.stdin.take().unwrap(),
            answers: BufReader::new(child.stdout.take().unwrap()),
            child,
            fails,
        };
        // The guards of its start are over when it answers.
        assert_eq!(embedder.state(&look("nobody")), "id-unknown");
        embedder
    }

    fn answer(&mut self, order: &str) -> String {
        writeln!(self.orders, "{order}").unwrap();
        let mut answer = String::new();
        self.answers.read_line(&mut answer).unwrap();
        assert!(!answer.is_empty(), "{order}");
        answer.trim_end().to_owned()
    }

    fn state(&mut self, order: &str) -> String {
        state(&self.answer(order))
    }

    /// The answer when the call `number` of `order` has `fault`, and whether it has so many.
    fn failing(&mut self, fault: Fault, number: u64, order: &str) -> (String, bool) {
        let mark = match fault {
            Fault::Guard => "",
            Fault::Unreadable => UNREADABLE,
        };
        std::fs::write(calls(&self.fails), "").unwrap();
        std::fs::write(&self.fails, format!("{number}{mark}")).unwrap();
        let answer = self.answer(order);
        std::fs::write(&self.fails, "none").unwrap();
        let made = std::fs::metadata(calls(&self.fails)).unwrap().len();
        (answer, made >= number)
    }

    /// Let each call of an order have `fault` in turn. `order` prepares and names the order for an
    /// id. It is refused without a word of Git, is not over, and ends in `end`.
    fn at_every_call(
        &mut self,
        fault: Fault,
        name: &str,
        end: &str,
        mut order: impl FnMut(&mut Self, &str) -> String,
    ) {
        let mut refused = 0;
        for number in 1.. {
            let id = format!("{name}-{number}");
            let order = order(self, &id);
            let (answer, reached) = self.failing(fault, number, &order);
            if !reached {
                assert_eq!(state(&answer), end, "{answer}");
                break;
            }
            if state(&answer) != end {
                assert_eq!(state(&answer), "service-failed", "call {number}: {answer}");
                refused += 1;
            }
            let looked = self.state(&look(&id));
            assert_ne!(looked, "refused", "call {number} of {order}");
            assert_eq!(self.state(&order), end, "call {number} of {order}");
        }
        let least = match fault {
            Fault::Guard => 4,
            Fault::Unreadable => 1,
        };
        assert!(refused >= least, "{refused} calls of {name}");
    }
}

impl Drop for Embedder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn failed_guard() {
    let world = World::new();
    advance(&world, ".gitattributes", "*.own filter=own\n");
    let commit = advance(&world, "with.own", "stored\n");
    let mut embedder = Embedder::start(&world);
    let changed = |embedder: &mut Embedder, id: &str| {
        assert_eq!(embedder.state(&make(id, "refresh", &commit)), "made");
        write(&world.tree(id).join("source"), "changed\n");
    };

    let fault = Fault::Guard;
    embedder.at_every_call(fault, "made", "made", |_, id| make(id, "refresh", &commit));
    embedder.at_every_call(fault, "finished", "finished", |embedder, id| {
        changed(embedder, id);
        finish(id)
    });
    changed(&mut embedder, "t");
    embedder.at_every_call(fault, "kept", "kept", |_, id| keep(id, "t"));
    embedder.at_every_call(fault, "joined", "joined", |_, id| join(id, "t"));
    embedder.at_every_call(fault, "shown", "shown", |embedder, id| {
        assert_eq!(embedder.state(&join(id, "t")), "joined");
        show(id)
    });

    // A content filter nobody listed, which Git knows of once the tree stands.
    let filter = world.base().join("filter");
    world.program(&filter);
    let included = world.base().join("included");
    write(
        &included,
        &format!("[filter \"own\"]\nsmudge = {}\n", filter.display()),
    );
    world.set(
        "includeIf.gitdir:**/worktrees/filtered-*.path",
        included.to_str().unwrap(),
    );
    for number in 1.. {
        let order = make(&format!("filtered-{number}"), "refresh", &commit);
        let (answer, reached) = embedder.failing(fault, number, &order);
        assert_eq!(world.started(), "", "call {number}: {answer}");
        if !reached {
            assert_eq!(state(&answer), "filter-not-allowed");
            break;
        }
        assert_eq!(state(&answer), "service-failed", "call {number}: {answer}");
        assert_eq!(embedder.state(&order), "filter-not-allowed");
        assert_eq!(world.started(), "", "call {number}");
    }
}

/// Git that cannot read the repository says nothing of a commit it is asked for.
pub(crate) fn unreadable_repository() {
    let world = World::new();
    let mut embedder = Embedder::start(&world);
    let fault = Fault::Unreadable;
    let made = |id: &str| make(id, "refresh", &world.commit);
    embedder.at_every_call(fault, "made", "made", |_, id| made(id));
    assert_eq!(embedder.state(&made("t")), "made");
    let source = world.tree("t").join("source");
    write(&source, "changed\n");
    embedder.at_every_call(fault, "kept", "kept", |_, id| keep(id, "t"));
    embedder.at_every_call(fault, "joined", "joined", |_, id| join(id, "t"));

    // The commit that was saved stays that of the order, whatever the tree holds by now.
    for _ in 0..2 {
        let (answer, _) = embedder.failing(fault, 1, &keep("k", "t"));
        assert_eq!(state(&answer), "service-failed", "{answer}");
        write(&source, "changed again\n");
    }
    let kept = embedder.answer(&keep("k", "t"));
    assert_eq!(
        content(&world, &field(&kept, "commit"), "source"),
        "changed"
    );
}

pub(crate) fn no_git() {
    let world = World::new();
    let (there, away) = (world.base().join("double/git"), world.base().join("away"));
    let serve = || {
        let mut command = world.service("");
        command.env("PATH", world.base().join("double"));
        command
    };
    std::fs::rename(&there, &away).unwrap();
    let (code, message) = refused_start(serve());
    assert_eq!(code, "git-without-answer", "{message}");

    std::fs::rename(&away, &there).unwrap();
    let service = World::listening(serve()).expect("the service listens");
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&world.make("t")), "made");
    write(&world.tree("t").join("source"), "changed\n");
    let kept = caller.answer(&keep("k", "t"));
    assert_eq!(field(&kept, "state"), "kept", "{kept}");
    assert_eq!(caller.state(&join("j", "t")), "joined");

    let orders = [
        (world.make("new"), "made"),
        (keep("k-new", "t"), "kept"),
        (join("j-new", "t"), "joined"),
        (show("j"), "shown"),
        (finish("t"), "finished"),
    ];
    std::fs::rename(&there, &away).unwrap();
    for (order, _) in &orders {
        assert_eq!(caller.state(order), "service-failed", "{order}");
    }
    assert_eq!(caller.state(&look("new")), "interrupted");
    std::fs::rename(&away, &there).unwrap();
    for (order, state) in &orders {
        assert_eq!(caller.state(order), *state, "{order}");
    }
}
