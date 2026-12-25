//! A program without a shell and without Git orders a tree, looks at it and finishes it
//! (`docs/orders.md`), and the same order goes on after a kill at every step.
//!
//! This test runs without the libtest harness so that the test executable can also stand in for
//! `git` in the service's `PATH`. The stand-in passes every call to the real Git and, at the step
//! a test names, kills the service that called it.
#![cfg(unix)]

#[path = "orders/bound.rs"]
mod bound;
#[path = "orders/files.rs"]
mod files;
#[path = "orders/guard.rs"]
mod guard;
#[path = "orders/land.rs"]
mod land;
#[path = "orders/landing.rs"]
mod landing;
#[path = "orders/work.rs"]
mod work;

use rcgen::{
    BasicConstraints, Certificate, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, date_time_ymd,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use serde_json::Value;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Names the real Git the stand-in hands its calls to.
const REAL_GIT: &str = "WORKTREE_TEST_REAL_GIT";
/// What the stand-in does, and when.
const STEP: &str = "WORKTREE_TEST_GIT_STEP";
/// A file that grows by one octet per call of the stand-in.
const COUNT: &str = "WORKTREE_TEST_GIT_COUNT";
/// Where the stand-in waits for the test.
const GATE: &str = "WORKTREE_TEST_GATE";
/// The directory of a tree that a link takes the place of while Git hashes files, or the file of
/// one that holds something else while Git lists what is kept.
const SWAPPED: &str = "WORKTREE_TEST_SWAPPED";
/// The directory of a tree that is filled during an order, or the file that grows.
const FILLED: &str = "WORKTREE_TEST_FILLED";
/// A file the real Git takes for the settings of the machine. Without one it reads none.
const MACHINE: &str = "WORKTREE_TEST_MACHINE_SETTINGS";

const RIGHT: &str = "checkouts.orders.test";
/// How long a case waits for one thing: an answer, a line, a connection, the end of a process.
const PATIENCE: Duration = Duration::from_secs(120);

/// The cases, each with its name.
const CASES: &[(&str, fn())] = &[
    ("a_program_orders_a_tree_looks_and_finishes_it", whole_way),
    ("the_same_id_with_other_content_is_refused", other_content),
    ("a_line_that_is_no_order_is_refused_by_name", no_orders),
    ("only_a_commit_on_the_base_becomes_a_tree", commits),
    ("a_tree_of_somebody_else_is_not_touched", somebody_else),
    ("make_goes_on_after_a_kill_at_every_git_call", make_kills),
    (
        "finish_goes_on_after_a_kill_at_every_git_call",
        finish_kills,
    ),
    ("a_half_made_tree_is_completed_or_made_anew", half_made),
    ("an_answer_the_kill_took_is_given", unsaved_answers),
    ("git_that_outlives_the_service_is_not_doubled", orphaned_git),
    ("git_ends_with_the_service", git_ends_too),
    ("an_order_goes_on_when_its_caller_is_gone", caller_gone),
    (
        "a_caller_without_the_certificate_gets_nothing",
        certificates,
    ),
    ("the_service_listens_on_loopback_alone", addresses),
    ("finish_keeps_the_guarantees_of_finish", finish_guarantees),
    ("finish_asks_no_remote", no_remote),
    ("git_inherits_no_setting", inherited),
    ("a_git_call_has_a_time_limit", time_limit),
    ("one_service_serves_a_registry", one_service),
    ("a_service_without_descriptors_goes_on", no_descriptor),
    ("a_handshake_has_ten_seconds", slow_handshake),
    ("handshakes_and_callers_have_their_own_places", places),
    ("connections_have_a_bound_together", connections),
    ("no_caller_waits_until_the_lines_are_read", unread_lines),
    ("the_service_ends_whether_or_not_it_is_read", last_lines),
    ("a_git_call_without_a_thread_is_refused", no_thread),
    ("a_file_git_would_wait_at_is_refused", no_regular_files),
    ("a_deep_tree_is_kept_whole_or_refused", deep_tree),
    ("one_directory_is_open_at_any_depth", one_directory),
    ("a_patch_goes_to_a_file", patch_to_a_file),
    ("a_tree_has_a_largest_size", tree_size),
    ("the_keep_files_of_a_tree_have_a_bound", keep_files),
    ("the_patterns_of_keep_files_have_the_bound", keep_patterns),
    ("git_gets_the_keep_file_that_was_read", keep_file_read),
    ("the_refs_of_a_submodule_have_a_bound", submodule_refs),
    (
        "a_link_in_the_place_of_a_directory_is_not_followed",
        swapped,
    ),
    (
        "a_tree_is_found_by_the_id_of_its_order",
        other_tree_in_place,
    ),
    (
        "another_directory_in_the_place_of_a_tree_is_refused",
        other_directory_in_place,
    ),
    ("two_orders_do_not_take_one_place", last_place),
    ("no_hook_starts", no_hooks),
    ("a_filter_is_named_by_an_absolute_path", filters),
    ("a_filter_nobody_listed_is_refused", other_filters),
    (
        "a_filter_the_machine_sets_has_to_be_listed",
        machine_filters,
    ),
    ("an_unfinished_tree_keeps_its_place", kept_places),
    ("the_settings_are_checked_at_the_start", settings),
    ("a_program_keeps_and_joins_a_change", work::whole_way),
    (
        "a_tree_goes_on_from_a_kept_commit",
        work::from_a_kept_commit,
    ),
    ("a_tree_starts_from_a_join", work::from_a_join),
    (
        "a_tree_from_a_join_goes_on_after_a_kill_at_every_git_call",
        work::from_a_join_kills,
    ),
    ("a_join_is_shown_as_one_file", work::shown),
    ("a_join_is_shown_in_utf_8", work::shown_in_utf_8),
    (
        "a_long_file_that_is_no_utf_8_is_named",
        work::long_and_no_utf_8,
    ),
    (
        "a_join_is_shown_alike_whatever_the_settings",
        work::shown_alike,
    ),
    (
        "keep_goes_on_after_a_kill_at_every_git_call",
        work::keep_kills,
    ),
    (
        "join_goes_on_after_a_kill_at_every_git_call",
        work::join_kills,
    ),
    ("a_join_names_the_base_it_was_built_on", work::moved_base),
    ("a_conflict_is_taken_by_a_new_tree", work::conflict),
    ("an_id_is_of_one_order_and_one_tree", work::ids_and_trees),
    ("the_attributes_are_those_of_the_base", work::attributes),
    (
        "a_merge_driver_nobody_listed_is_refused",
        work::merge_settings,
    ),
    (
        "a_link_or_a_repository_is_not_kept",
        work::links_and_repositories,
    ),
    ("a_tree_in_use_is_not_kept", work::lease),
    ("a_refused_keep_leaves_no_object", work::refused_objects),
    ("keep_join_and_show_look_at_the_filters", work::filters),
    ("no_commit_is_signed", work::signatures),
    ("a_held_commit_has_a_ref_of_its_own", work::other_refs),
    ("a_lock_on_the_ref_of_a_commit_is_named", work::locked_ref),
    ("a_look_says_whether_a_step_is_decided", work::decided),
    ("a_ref_below_the_name_holds_no_commit", work::refs_below),
    ("each_bound_holds_at_its_limit", work::bounds),
    ("a_program_lands_a_join", land::whole_way),
    ("land_is_off_by_default", land::off_by_default),
    ("a_title_and_a_body_are_held_to_their_form", land::forms),
    ("the_first_version_stays_as_it_was", land::versions),
    ("a_landing_is_of_one_join_and_one_text", land::ids),
    (
        "land_moves_the_base_from_its_parent_alone",
        land::moved_base,
    ),
    (
        "a_base_checked_out_nowhere_moves_alone",
        land::not_checked_out,
    ),
    ("a_base_in_another_tree_is_not_moved", land::other_tree),
    ("a_file_in_the_way_of_a_landing_stays", land::in_the_way),
    ("a_file_written_during_a_landing_stays", land::late_change),
    (
        "a_refusal_known_without_the_lock_does_not_ask_for_it",
        land::refused_without_the_lock,
    ),
    (
        "the_base_is_looked_at_again_under_the_lock",
        land::changed_before_the_lock,
    ),
    ("a_locked_checkout_is_not_changed", land::locks),
    ("a_landing_follows_no_link", land::links),
    ("a_landing_starts_only_a_listed_filter", land::programs),
    ("land_goes_on_after_a_kill_at_every_git_call", land::kills),
    ("a_half_written_landing_goes_on", land::half_written),
    ("a_join_somebody_brought_has_landed", land::by_somebody),
    (
        "a_landing_of_what_landed_goes_on_after_a_kill",
        land::by_somebody_kills,
    ),
    (
        "a_change_after_a_killed_landing_stays",
        land::changed_after_a_kill,
    ),
    (
        "git_that_still_writes_a_landing_is_not_doubled",
        land::still_writing,
    ),
    (
        "a_kill_on_the_way_back_loses_nothing",
        landing::killed_twice,
    ),
    (
        "a_copy_of_the_index_that_is_not_whole_is_refused",
        landing::copy_not_whole,
    ),
    (
        "a_file_cut_on_the_way_back_goes_back_whole",
        landing::cut_on_the_way_back,
    ),
    (
        "the_files_are_back_before_land_is_off",
        landing::back_with_land_off,
    ),
    (
        "the_files_are_back_before_a_filter_is_refused",
        landing::back_with_a_filter,
    ),
    (
        "the_files_are_back_without_their_filter",
        landing::back_with_another_filter,
    ),
    (
        "the_files_are_back_before_the_base_is_another",
        landing::back_with_another_base,
    ),
    (
        "the_files_are_back_before_no_commit_is_made",
        landing::back_without_a_commit,
    ),
    (
        "a_branch_made_during_a_landing_keeps_its_files",
        landing::switched,
    ),
    (
        "a_long_path_goes_back_or_is_not_written",
        landing::long_path,
    ),
    (
        "a_checkout_that_lies_elsewhere_is_refused",
        landing::other_place,
    ),
    (
        "a_lock_that_stays_is_told_to_the_operator",
        landing::lock_that_stays,
    ),
    (
        "a_landing_with_a_file_in_the_way_locks_nothing",
        landing::no_lock_for_a_refusal,
    ),
    ("a_refused_landing_leaves_nothing", landing::leaves_nothing),
    (
        "the_locks_count_for_a_base_checked_out_nowhere",
        landing::locks_beside_the_branch,
    ),
    (
        "a_missing_or_marked_file_is_in_the_way",
        landing::missing_or_marked,
    ),
    ("a_landing_writes_files_alone", landing::no_files_alone),
    (
        "the_attributes_of_a_landing_are_its_own",
        landing::attributes,
    ),
    ("a_landing_needs_no_tree", landing::tree_gone),
    ("a_person_repairs_a_killed_landing", landing::by_hand_alone),
    ("a_commit_git_gc_took_is_made_again", landing::commit_gone),
    ("a_landing_at_its_time_limit_goes_back", landing::time_limit),
    ("the_id_of_a_landing_is_no_start", landing::id_of_a_landing),
    ("a_landing_takes_every_name", landing::strange_names),
    ("a_program_reads_files_of_a_commit", files::whole_way),
    ("files_are_read_where_an_order_left_them", files::starts),
    ("a_list_of_files_is_held_to_its_form", files::forms),
    ("files_that_do_not_fit_are_left_out", files::bounds),
    (
        "files_have_room_for_400000_octets_by_default",
        files::room_by_default,
    ),
    ("files_are_read_again_after_a_kill", files::kills),
    ("an_older_linux_is_refused_at_the_start", older_linux),
    ("the_paths_of_a_tree_have_a_bound_together", tree_paths),
    ("paths_that_come_later_have_the_same_bound", later_paths),
    (
        "finish_leaves_three_archives_set_aside_to_an_operator",
        archives_aside,
    ),
    ("a_failed_guard_is_no_answer_of_git", guard::failed_guard),
    (
        "a_repository_git_cannot_read_ends_no_order",
        guard::unreadable_repository,
    ),
    ("an_archive_is_read_whole_or_refused", guard::read_archives),
    ("a_service_without_git_ends_no_order", guard::no_git),
];

fn main() -> ExitCode {
    let mut args = std::env::args_os();
    let invoked = args.next().unwrap_or_default();
    if Path::new(&invoked).file_name() == Some("git".as_ref()) {
        return stand_in(&args.collect::<Vec<_>>());
    }
    let args: Vec<OsString> = args.collect();
    match args.split_first() {
        Some((first, rest)) if first == b10x_worktree_git::GUARD => return guard::guard(rest),
        Some((first, rest)) if first == guard::EMBEDDER => {
            return guard::embedder(Path::new(&rest[0]));
        }
        _ => {}
    }
    // The service runs there alone.
    if !cfg!(target_os = "linux") {
        return ExitCode::SUCCESS;
    }
    // The names of the cases to run; without one every case runs.
    let (mut passed, mut failed) = (0, Vec::new());
    for &(name, test) in CASES {
        if !args.is_empty() && !args.iter().any(|only| only == name) {
            continue;
        }
        println!("orders: {name}");
        match bound::case(name, || std::panic::catch_unwind(test)) {
            Ok(()) => passed += 1,
            Err(_) => failed.push(name),
        }
    }
    println!(
        "orders: {passed} passed, {} failed {failed:?}",
        failed.len()
    );
    if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

// ---- the stand-in for git ----

/// Every Git call of the service starts no hook.
fn assert_no_hooks(args: &[OsString]) {
    for setting in [
        "core.hooksPath=/dev/null",
        "core.fsmonitor=false",
        "hook.post-checkout.enabled=false",
        "hook.post-index-change.enabled=false",
        "hook.pre-auto-gc.enabled=false",
        "hook.reference-transaction.enabled=false",
    ] {
        assert!(args.iter().any(|arg| arg == setting), "{setting}: {args:?}");
    }
}

/// What holds for every Git call of the service.
fn assert_of_the_service(args: &[OsString]) {
    assert_no_hooks(args);
    assert!(
        ["commit-tree", "--no-gpg-sign"].map(|word| args.iter().any(|arg| arg == word))
            != [true, false],
        "no commit of the service is signed: {args:?}"
    );
    // The checkout alone may have to get content a partial clone left out.
    let transports = std::env::var_os("GIT_ALLOW_PROTOCOL");
    if args.iter().any(|arg| arg == "reset") {
        assert_eq!(transports, None, "{args:?}");
    } else {
        assert_eq!(transports, Some(OsString::new()), "{args:?}");
    }
}

fn stand_in(args: &[OsString]) -> ExitCode {
    // Only a service names a step. For the embedding program this is the real Git and no more.
    let Ok(step) = std::env::var(STEP) else {
        return real(args);
    };
    assert_of_the_service(args);
    let adds = args.iter().any(|arg| arg == "add");
    let (what, when) = step.split_once(':').unwrap_or((step.as_str(), ""));
    match what {
        "before" | "after" | "pause" => return counted(args, what, when.parse().unwrap()),
        "swap" if args.iter().any(|arg| arg == "hash-object") => return swap_and_hash(args),
        "keeps" => {
            if let Some(file) = args.iter().find_map(|arg| {
                let arg = arg.to_str().unwrap_or_default();
                arg.strip_prefix("--exclude-from=")
            }) {
                return list_kept(args, Path::new(file));
            }
            return real(args);
        }
        "patch"
            if ["diff", "--binary"]
                .iter()
                .all(|word| args.iter().any(|arg| arg == word)) =>
        {
            return patch_in_two(args);
        }
        "hashing"
            if args.iter().any(|arg| arg == "hash-object")
                && args.iter().any(|arg| is_named(arg, when)) =>
        {
            // The service holds the files open that Git has not read. Nobody waits later on.
            if let Ok(mut gate) = TcpStream::connect(std::env::var(GATE).unwrap()) {
                let _ = gate.write_all(b"here");
                let _ = gate.read_to_end(&mut Vec::new());
            }
            return real(args);
        }
        "git-2.54" if args.iter().any(|arg| arg == "version") => {
            println!("git version 2.54.0");
        }
        "half" if adds => {
            leave_half_made(args, when);
            kill_the_service();
        }
        "dies" if args.iter().any(|arg| arg == when) => kill_the_service(),
        "half-written" | "stuck-half-written"
            if ["read-tree", "-n"].map(|word| args.iter().any(|arg| arg == word))
                == [true, false] =>
        {
            leave_half_written(args);
            if what == "half-written" {
                kill_the_service();
            } else {
                wait_for_the_test();
            }
        }
        "fill" => {
            let (word, kind) = when.split_once(':').unwrap();
            if args.iter().any(|arg| arg == word) {
                fill(kind);
            }
            return real(args);
        }
        "grow" => {
            let file = PathBuf::from(std::env::var_os(FILLED).unwrap());
            if args.iter().any(|arg| arg == when) && file.exists() {
                std::fs::write(file, format!("{}\n", "#".repeat(99)).repeat(20_000)).unwrap();
            }
            return real(args);
        }
        "stall" if args.iter().any(|arg| arg == when) => {
            let Ok(gate) = TcpStream::connect(std::env::var(GATE).unwrap()) else {
                return real(args);
            };
            // A process Git started holds its output, and both hold the gate.
            let held = OwnedFd::from(gate.try_clone().unwrap());
            Command::new("cat").stdin(held).status().unwrap();
        }
        "wait" if args.iter().any(|arg| arg == when) => {
            wait_for_the_test();
            return real(args);
        }
        "hold" | "orphan" if adds => {
            if what == "orphan" {
                let service = service();
                kill(std::os::unix::process::parent_id());
                kill(service);
            }
            wait_for_the_test();
            return real(args);
        }
        _ => return real(args),
    }
    ExitCode::SUCCESS
}

/// The Git call that is number `at` since the test began: the service dies `before` or `after` it, or
/// the call waits for the test in a `pause`.
fn counted(args: &[OsString], what: &str, at: u64) -> ExitCode {
    let path = std::env::var_os(COUNT).expect("the count is named");
    let mut count = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap();
    count.write_all(b".").unwrap();
    if std::fs::metadata(&path).unwrap().len() != at {
        return real(args);
    }
    if what == "pause" {
        wait_for_the_test();
        return real(args);
    }
    if what == "after" {
        let _ = real(args);
    }
    kill_the_service();
    ExitCode::SUCCESS
}

/// The test closes its side to let Git go on, and reads to the end of this one.
fn wait_for_the_test() {
    let mut gate = TcpStream::connect(std::env::var(GATE).unwrap()).unwrap();
    gate.write_all(b"here").unwrap();
    gate.read_to_end(&mut Vec::new()).unwrap();
}

/// Fill the directory of [`FILLED`], where it stands and is empty, with entries of one `kind`.
/// Their paths have more than 40000 bytes together.
fn fill(kind: &str) {
    let place = PathBuf::from(std::env::var_os(FILLED).unwrap());
    if !std::fs::read_dir(&place).is_ok_and(|mut entries| entries.next().is_none()) {
        return;
    }
    for number in 0..200 {
        let entry = place.join(format!("{number:0200}"));
        if kind == "directories" {
            std::fs::create_dir(entry).unwrap();
        } else {
            std::fs::write(entry, "").unwrap();
        }
    }
}

/// Whether the last name of the path `arg` starts with `start`.
fn is_named(arg: &std::ffi::OsStr, start: &str) -> bool {
    let name = Path::new(arg).file_name().unwrap_or_default();
    name.as_encoded_bytes().starts_with(start.as_bytes())
}

/// Write one half of a patch, which no pipe holds, and look for the file it goes to before the
/// other half comes.
fn patch_in_two(args: &[OsString]) -> ExitCode {
    let git = real_command().args(args).output().unwrap();
    let (first, second) = git.stdout.split_at(git.stdout.len() / 2);
    let mut patch = std::io::stdout();
    patch.write_all(first).unwrap();
    patch.flush().unwrap();
    let file = std::fs::read_dir(format!("/proc/{}/fd", service()))
        .unwrap()
        .filter_map(|open| std::fs::read_link(open.unwrap().path()).ok())
        .find(|file| file.ends_with("dirty.patch"))
        .expect("the service has the file of the patch open");
    assert!(std::fs::metadata(file).unwrap().len() > 0);
    patch.write_all(second).unwrap();
    patch.flush().unwrap();
    ExitCode::SUCCESS
}

/// Let a link to a directory outside the tree stand in the place of one of it while Git hashes.
fn swap_and_hash(args: &[OsString]) -> ExitCode {
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input).unwrap();
    let place = PathBuf::from(std::env::var_os(SWAPPED).unwrap());
    let outside = PathBuf::from(std::env::var_os(COUNT).unwrap()).with_file_name("outside");
    let away = outside.with_file_name("away");
    std::fs::rename(&place, &away).unwrap();
    std::os::unix::fs::symlink(outside, &place).unwrap();
    let mut git = real_command()
        .args(args)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    git.stdin.take().unwrap().write_all(&input).unwrap();
    let status = git.wait().unwrap();
    std::fs::remove_file(&place).unwrap();
    std::fs::rename(away, place).unwrap();
    ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1))
}

/// Let the file of [`SWAPPED`] hold another line while Git lists what is kept, and note the modes
/// of the directory and of the `file` Git reads, with its path.
fn list_kept(args: &[OsString], file: &Path) -> ExitCode {
    let mode = |path: &Path| {
        std::fs::metadata(path).map_or(0, |found| {
            std::os::unix::fs::PermissionsExt::mode(&found.permissions()) & 0o7777
        })
    };
    let modes = [mode(file.parent().unwrap()), mode(file)];
    let mut noted = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::env::var_os(COUNT).unwrap())
        .unwrap();
    writeln!(noted, "{:o} {:o} {}", modes[0], modes[1], file.display()).unwrap();
    let place = PathBuf::from(std::env::var_os(SWAPPED).unwrap());
    let own = std::fs::read(&place).unwrap();
    std::fs::write(&place, "nothing\n").unwrap();
    let ended = real(args);
    std::fs::write(&place, own).unwrap();
    ended
}

/// The real Git. A service takes every `GIT_*` from the environment of its Git, so the settings of
/// the machine the tests run on are kept from it here: it reads those a test wrote, or none.
fn real_command() -> Command {
    let mut git = Command::new(std::env::var_os(REAL_GIT).expect("the real git is named"));
    if let Some(settings) = std::env::var_os(MACHINE) {
        git.env("GIT_CONFIG_SYSTEM", settings);
    } else {
        git.env("GIT_CONFIG_NOSYSTEM", "1");
    }
    git
}

fn real(args: &[OsString]) -> ExitCode {
    let status = real_command().args(args).status().unwrap();
    ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1))
}

fn kill_the_service() {
    kill(service());
}

/// The service this Git runs for. On Linux a guard stands between the two, which is started with
/// the id of the service.
fn service() -> u32 {
    let parent = std::os::unix::process::parent_id();
    let words = std::fs::read(format!("/proc/{parent}/cmdline")).unwrap_or_default();
    let mut words = words.split(|octet| *octet == 0);
    words
        .find(|word| *word == b"order-git")
        .and_then(|_| words.next())
        .map_or(parent, |id| {
            String::from_utf8_lossy(id).parse::<u32>().unwrap()
        })
}

/// End `process`, which may have ended already.
fn kill(process: u32) {
    let _ = Command::new("kill")
        .args(["-KILL", &process.to_string()])
        .stderr(Stdio::null())
        .status()
        .unwrap();
}

/// What a kill can leave of a tree that `git <settings> -C <repository> worktree add [options]
/// <path> <commit>` began.
fn leave_half_made(args: &[OsString], state: &str) {
    let verb = args.iter().position(|arg| arg == "add").unwrap();
    let place = &args[args.len() - 2..];
    let (repository, path) = (Path::new(&args[verb - 2]), Path::new(&place[0]));
    let admin = repository
        .join(".git/worktrees")
        .join(path.file_name().unwrap());
    let add = |content: bool| {
        let mut command = real_command();
        command.args(&args[..=verb]).arg("--detach");
        if !content {
            command.arg("--no-checkout");
        }
        assert!(command.args(place).status().unwrap().success());
        std::fs::write(admin.join("locked"), "initializing").unwrap();
    };
    match state {
        "content" | "no-mark" => {
            add(true);
            std::fs::remove_file(path.join("source")).unwrap();
            std::fs::write(path.join("second"), "sec").unwrap();
            std::fs::write(path.join("of-somebody"), "stays\n").unwrap();
            std::fs::write(admin.join("index.lock"), "").unwrap();
            if state == "no-mark" {
                std::fs::remove_file(admin.join("locked")).unwrap();
                std::fs::remove_file(admin.join("index")).unwrap();
            }
        }
        "on-a-branch" => {
            add(true);
            std::fs::remove_file(admin.join("locked")).unwrap();
            let mut command = real_command();
            command.arg("-C").arg(path).args(["switch", "-q", "-c"]);
            assert!(command.arg("of-somebody").status().unwrap().success());
            std::fs::write(path.join("source"), "of somebody\n").unwrap();
        }
        "no-content" => add(false),
        "no-head" => {
            add(false);
            std::fs::remove_file(admin.join("HEAD")).unwrap();
        }
        "no-commondir" => {
            add(false);
            std::fs::remove_file(admin.join("commondir")).unwrap();
        }
        "no-directory" => {
            add(false);
            std::fs::remove_dir_all(path).unwrap();
        }
        "empty-directory" => std::fs::create_dir_all(path).unwrap(),
        "only-the-lock" => {
            std::fs::create_dir_all(&admin).unwrap();
            std::fs::write(admin.join("locked"), "initializing").unwrap();
        }
        other => panic!("no such state: {other}"),
    }
}

/// What a kill can leave of a landing whose files `git <settings> -C <repository> read-tree ...`
/// was writing: one file in part and one not at all.
fn leave_half_written(args: &[OsString]) {
    let _ = real(args);
    let at = args.iter().position(|arg| arg == "-C").unwrap();
    let repository = Path::new(&args[at + 1]);
    std::fs::write(repository.join("source"), "cha").unwrap();
    std::fs::remove_dir_all(repository.join("deep")).unwrap();
}

// ---- certificates ----

struct Authority {
    issuer: Issuer<'static, KeyPair>,
    certificate: Certificate,
}

struct Identity {
    certificate: Certificate,
    key: KeyPair,
}

fn authority(name: &str) -> Authority {
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    params.distinguished_name.push(DnType::CommonName, name);
    let key = KeyPair::generate().unwrap();
    let certificate = params.self_signed(&key).unwrap();
    Authority {
        issuer: Issuer::new(params, key),
        certificate,
    }
}

fn identity(
    authority: &Authority,
    name: &str,
    usage: ExtendedKeyUsagePurpose,
    expired: bool,
) -> Identity {
    let mut params = CertificateParams::new(vec![name.to_owned()]).unwrap();
    params.extended_key_usages = vec![usage];
    if expired {
        params.not_before = date_time_ymd(2001, 1, 1);
        params.not_after = date_time_ymd(2002, 1, 1);
    }
    let key = KeyPair::generate().unwrap();
    let certificate = params.signed_by(&key, &authority.issuer).unwrap();
    Identity { certificate, key }
}

// ---- the world of one test ----

struct World {
    root: tempfile::TempDir,
    repository: PathBuf,
    commit: String,
    callers: Authority,
    servers: Authority,
    caller: Identity,
}

/// What `command` writes until it ends, for which it has the time of one wait. `name` is what the
/// program says it waited for when that time is over.
fn output_of(command: &mut Command, name: &str) -> Output {
    let what = format!("the end of {name}");
    bound::within(PATIENCE, &what, || command.output()).unwrap()
}

fn git(path: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command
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
        .env("GIT_CONFIG_NOSYSTEM", "1");
    let output = output_of(&mut command, &format!("git {args:?}"));
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim_end().into()
}

fn set_mode(path: &Path, mode: u32) {
    let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
    std::fs::set_permissions(path, mode).unwrap();
}

fn real_git() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|directory| directory.join("git"))
        .find(|candidate| candidate.is_file())
        .expect("git is on PATH")
}

impl World {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        let repository = base.join("workspace/demo");
        std::fs::create_dir_all(&repository).unwrap();
        git(&repository, &["init", "-b", "main"]);
        std::fs::write(repository.join("source"), "original\n").unwrap();
        std::fs::write(repository.join("second"), "second\n").unwrap();
        std::fs::write(repository.join(".gitignore"), "ignored\n").unwrap();
        git(&repository, &["add", "."]);
        git(&repository, &["commit", "-m", "fixture"]);
        let remote = base.join("remote.git");
        let (from, to) = (repository.to_str().unwrap(), remote.to_str().unwrap());
        git(&base, &["clone", "--bare", from, to]);
        git(&repository, &["remote", "add", "origin", to]);
        git(&repository, &["fetch", "--quiet", "origin"]);
        let double = base.join("double");
        std::fs::create_dir(&double).unwrap();
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), double.join("git")).unwrap();

        let (callers, servers) = (authority("callers"), authority("servers"));
        let caller = identity(&callers, RIGHT, ExtendedKeyUsagePurpose::ClientAuth, false);
        let server = identity(
            &servers,
            "localhost",
            ExtendedKeyUsagePurpose::ServerAuth,
            false,
        );
        std::fs::write(base.join("server.pem"), server.certificate.pem()).unwrap();
        std::fs::write(base.join("server.key"), server.key.serialize_pem()).unwrap();
        set_mode(&base.join("server.key"), 0o600);
        std::fs::write(base.join("callers.pem"), callers.certificate.pem()).unwrap();
        let world = Self {
            commit: git(&repository, &["rev-parse", "HEAD"]),
            root,
            repository,
            callers,
            servers,
            caller,
        };
        world.write_settings("127.0.0.1:0", 1000);
        let profile = world.base().join("profile.toml");
        std::fs::write(
            &profile,
            "version = 1\nname = 'test'\nexpire_after_seconds = 604800\nprotect_workspace_root = false\n",
        )
        .unwrap();
        let workspace = world.base().join("workspace");
        world.ok(&[
            "activate",
            "--profile",
            profile.to_str().unwrap(),
            "--workspace",
            workspace.to_str().unwrap(),
        ]);
        world
    }

    fn base(&self) -> PathBuf {
        std::fs::canonicalize(self.root.path()).unwrap()
    }

    fn write_settings(&self, listen: &str, trees: usize) {
        let base = self.base();
        let at = |name: &str| base.join(name).display().to_string();
        std::fs::write(
            base.join("serve.toml"),
            format!(
                "version = 1\nlisten = '{listen}'\nrepository = '{}'\n\
                 base = 'refs/remotes/origin/main'\ntrees = {trees}\nfilters = []\n\
                 merge_drivers = []\ngit_seconds = 1000\ntree_bytes = 1000000\n\
                 tree_path_bytes = 3000000\n\
                 author_name = 'Order Service'\nauthor_email = 'orders@example.invalid'\n\
                 keep_files = 1000\nkeep_bytes = 100000\ncommits = 1000\n\
                 show_file_bytes = 10000\nshow_bytes = 100000\n\
                 certificate = '{}'\nkey = '{}'\n\
                 client_ca = '{}'\nclient_name = '{RIGHT}'\n",
                self.repository.display(),
                at("server.pem"),
                at("server.key"),
                at("callers.pem"),
            ),
        )
        .unwrap();
    }

    /// List the content filter `name` in the settings.
    fn allow_filter(&self, name: &str) {
        self.change_setting("filters = []", &format!("filters = ['{name}']"));
    }

    fn change_setting(&self, from: &str, to: &str) {
        let path = self.base().join("serve.toml");
        let settings = std::fs::read_to_string(&path).unwrap();
        let changed = settings.replace(from, to);
        assert_ne!(changed, settings);
        std::fs::write(path, changed).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = self.within(Path::new(env!("CARGO_BIN_EXE_worktree")));
        command.args(args);
        command
    }

    /// `program` with the directories and the Git settings of this world.
    fn within(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(self.root.path())
            .env("HOME", self.root.path())
            .env("XDG_CONFIG_HOME", self.root.path().join("config"))
            .env("XDG_STATE_HOME", self.root.path().join("state"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("WORKTREE_SEED_TARGET");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = self.command(args);
        output_of(command.arg("--json"), &format!("worktree {args:?}"))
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

    /// The service with Git doing `step`.
    fn service(&self, step: &str) -> Command {
        let count = self.root.path().join("count");
        let _ = std::fs::remove_file(&count);
        let settings = self.base().join("serve.toml");
        let mut command = self.command(&["serve", "--settings", settings.to_str().unwrap()]);
        self.stand_in(&mut command);
        command.env(STEP, step).env(COUNT, count);
        command
    }

    /// Let `command` find the stand-in where it looks for Git. What serves orders takes every
    /// `GIT_*` from the environment of its Git, and the stand-in alone keeps the settings of the
    /// machine from the real one.
    fn stand_in(&self, command: &mut Command) {
        let path = std::env::var_os("PATH").unwrap();
        let directories =
            std::iter::once(self.base().join("double")).chain(std::env::split_paths(&path));
        command
            .env("PATH", std::env::join_paths(directories).unwrap())
            .env(REAL_GIT, real_git());
    }

    /// The code and the message the service is refused with at its start.
    fn not_started(&self, step: &str) -> (String, String) {
        refused_start(self.service(step))
    }

    /// Start the service with Git doing `step`; `None` when it ended before it listened.
    fn start(&self, step: &str, gate: Option<SocketAddr>) -> Option<Service> {
        let mut command = self.service(step);
        if let Some(gate) = gate {
            command.env(GATE, gate.to_string());
        }
        Self::listening(command)
    }

    /// Start the service `command` is; `None` when it ended before it listened.
    fn listening(mut command: Command) -> Option<Service> {
        let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
        let line = first_line(&mut child);
        let mut service = Service {
            child,
            address: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        service.address = line.trim().strip_prefix("listening on ")?.parse().unwrap();
        Some(service)
    }

    fn serve(&self) -> Service {
        self.start("", None).expect("the service listens")
    }

    fn call(&self, service: &Service) -> Caller {
        Caller::connect(self, service, Some(&self.caller))
    }

    fn make(&self, id: &str) -> String {
        make(id, "refresh", &self.commit)
    }

    fn records(&self, id: &str) -> Vec<Value> {
        let status = self.ok(&["status"]);
        let records = status["records"].as_array().unwrap();
        records
            .iter()
            .filter(|record| record["id"] == id)
            .cloned()
            .collect()
    }

    fn has_no_record(&self, id: &str) {
        assert_eq!(self.records(id), [] as [Value; 0]);
    }

    fn tree(&self, id: &str) -> PathBuf {
        let records = self.records(id);
        PathBuf::from(records[0]["path"].as_str().unwrap())
    }

    /// The order `id` has made one tree and nothing twice; it stands at the commit.
    fn assert_one_tree(&self, id: &str, answer: &str) {
        let records = self.records(id);
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(records[0]["lifecycle"], "active", "{records:?}");
        assert_eq!(records[0]["owner"], "typed-order");
        let path = self.tree(id);
        assert_eq!(
            answer,
            format!(
                r#"{{"version":1,"service":"worktree","ok":true,"order":"make","id":"{id}","state":"made","commit":"{}","path":"{}"}}"#,
                self.commit,
                path.display()
            )
        );
        let listed = git(&self.repository, &["worktree", "list", "--porcelain"]);
        let own = listed
            .lines()
            .filter(|line| *line == format!("worktree {}", path.display()))
            .count();
        assert_eq!(own, 1, "{listed}");
        let locked = listed.lines().any(|line| line.starts_with("locked"));
        assert!(!locked, "{listed}");
        assert_eq!(git(&path, &["rev-parse", "HEAD"]), self.commit);
        assert_eq!(git(&path, &["status", "--porcelain", "-uno"]), "");
        assert_eq!(
            std::fs::read_to_string(path.join("source")).unwrap(),
            "original\n"
        );
    }

    fn archives(&self, id: &str) -> Vec<String> {
        let root = self.root.path().join("state/worktree/archives/demo");
        let Ok(entries) = std::fs::read_dir(root) else {
            return Vec::new();
        };
        entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name == id || name.starts_with(&format!("{id}.")))
            .collect()
    }

    /// The patch the one archive of `id` holds.
    fn patch(&self, id: &str) -> String {
        assert_eq!(self.archives(id), [id]);
        let archive = self.base().join("state/worktree/archives/demo").join(id);
        let manifest = std::fs::read(archive.join("manifest.json")).unwrap();
        let manifest: Value = serde_json::from_slice(&manifest).unwrap();
        let patch = manifest["patch"]["file"].as_str().unwrap();
        std::fs::read_to_string(archive.join(patch)).unwrap()
    }

    /// Commit a program at `path` that records its start, and publish the commit.
    fn commit_program(&mut self, path: &str) {
        self.program(&self.repository.join(path));
        git(&self.repository, &["add", "."]);
        git(&self.repository, &["commit", "-m", path]);
        git(&self.repository, &["push", "--quiet", "origin", "main"]);
        self.commit = git(&self.repository, &["rev-parse", "HEAD"]);
    }

    /// An executable that records its own start and passes its input on.
    fn program(&self, path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let started = self.base().join("started");
        let source = format!("#!/bin/sh\necho \"$0\" >> '{}'\ncat\n", started.display());
        std::fs::write(path, source).unwrap();
        set_mode(path, 0o755);
    }

    /// Which programs started since the last call.
    fn started(&self) -> String {
        let path = self.base().join("started");
        let started = std::fs::read_to_string(&path).unwrap_or_default();
        let _ = std::fs::remove_file(path);
        started
    }

    fn set(&self, key: &str, value: &str) {
        git(&self.repository, &["config", key, value]);
    }

    fn registry(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.root.path().join("state/worktree/registry.sqlite3"))
            .unwrap()
    }
}

struct Service {
    child: Child,
    address: SocketAddr,
}

impl Service {
    /// Wait for the end a step of the stand-in brings.
    fn ended(mut self) {
        let what = "the end of a service that a step of its Git ends";
        bound::within(PATIENCE, what, || self.child.wait()).unwrap();
    }

    /// Let the service, and every Git it starts, hold `most` descriptors.
    #[cfg(target_os = "linux")]
    fn limit_descriptors(&self, most: u32) {
        let process = self.child.id().to_string();
        let limited = Command::new("prlimit")
            .args(["--pid", &process, &format!("--nofile={most}:")])
            .status()
            .unwrap();
        assert!(limited.success());
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The code and the message `command` refuses to start the service with.
fn refused_start(mut command: Command) -> (String, String) {
    command.arg("--json");
    let child = command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut service = Service {
        child: child.spawn().unwrap(),
        address: SocketAddr::from(([127, 0, 0, 1], 0)),
    };
    let line = first_line(&mut service.child);
    assert_eq!(line, "", "the service does not listen");
    let mut written = String::new();
    let mut errors = service.child.stderr.take().unwrap();
    let ended = bound::within(PATIENCE, "the end of a service that does not start", || {
        errors.read_to_string(&mut written).unwrap();
        service.child.wait().unwrap()
    });
    let refused: Value =
        serde_json::from_str(&written).unwrap_or_else(|error| panic!("{error}: {written}"));
    assert!(!ended.success());
    let text = |field: &str| refused[field].as_str().unwrap().to_owned();
    (text("code"), text("message"))
}

/// The first line `service` writes on its standard output; empty when it ends without one.
fn first_line(service: &mut Child) -> String {
    let mut output = BufReader::new(service.stdout.take().unwrap());
    let mut line = String::new();
    let what = "the line of a service that says where it listens, or its end";
    bound::within(PATIENCE, what, || output.read_line(&mut line)).unwrap();
    line
}

/// The Git that waits for the test at `gate`. What the test reads from it has a time limit.
fn at_the_gate(gate: &TcpListener) -> TcpStream {
    let what = "a Git that comes to the gate";
    let (held, _) = bound::within(PATIENCE, what, || gate.accept()).unwrap();
    held.set_read_timeout(Some(PATIENCE)).unwrap();
    held
}

fn make(id: &str, purpose: &str, commit: &str) -> String {
    format!(
        r#"{{"version":1,"order":"make","id":"{id}","purpose":"{purpose}","commit":"{commit}"}}"#
    )
}

fn look(id: &str) -> String {
    format!(r#"{{"version":1,"order":"look","id":"{id}"}}"#)
}

fn finish(id: &str) -> String {
    format!(r#"{{"version":1,"order":"finish","id":"{id}"}}"#)
}

fn refusal(order: &str, id: &str, refusal: &str) -> String {
    format!(
        r#"{{"version":1,"service":"worktree","ok":false,"order":"{order}","id":"{id}","refusal":"{refusal}"}}"#
    )
}

#[expect(deprecated, reason = "the service uses the same provider")]
fn provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// The state in `answer`, or the refusal.
fn state(answer: &str) -> String {
    let answer: Value = serde_json::from_str(answer).unwrap();
    answer["state"]
        .as_str()
        .or(answer["refusal"].as_str())
        .unwrap()
        .to_owned()
}

struct Caller {
    stream: BufReader<StreamOwned<ClientConnection, TcpStream>>,
}

impl Caller {
    fn connect(world: &World, service: &Service, identity: Option<&Identity>) -> Self {
        let mut roots = RootCertStore::empty();
        roots.add(world.servers.certificate.der().clone()).unwrap();
        let provider = Arc::new(provider());
        let builder = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots);
        let config = match identity {
            None => builder.with_no_client_auth(),
            Some(identity) => {
                let chain: Vec<CertificateDer<'static>> = vec![identity.certificate.der().clone()];
                let key =
                    PrivateKeyDer::from(PrivatePkcs8KeyDer::from(identity.key.serialize_der()));
                builder.with_client_auth_cert(chain, key).unwrap()
            }
        };
        let session =
            ClientConnection::new(Arc::new(config), ServerName::try_from("localhost").unwrap())
                .unwrap();
        let socket = TcpStream::connect(service.address).unwrap();
        socket.set_read_timeout(Some(PATIENCE)).unwrap();
        Self {
            stream: BufReader::new(StreamOwned::new(session, socket)),
        }
    }

    fn send(&mut self, line: &str) -> std::io::Result<()> {
        let stream = self.stream.get_mut();
        stream.write_all(format!("{line}\n").as_bytes())?;
        stream.flush()
    }

    /// The next answer, or `None` when the connection ended without one.
    fn read(&mut self) -> Option<String> {
        let mut line = String::new();
        self.stream.read_line(&mut line).ok()?;
        line.strip_suffix('\n').map(str::to_owned)
    }

    fn ask(&mut self, line: &str) -> Option<String> {
        self.send(line).ok()?;
        self.read()
    }

    fn answer(&mut self, line: &str) -> String {
        self.ask(line).expect("the service answers")
    }

    fn state(&mut self, line: &str) -> String {
        state(&self.answer(line))
    }

    /// Look until nothing runs for `id` any more.
    fn settled(&mut self, id: &str) -> String {
        let patience = Instant::now() + PATIENCE;
        loop {
            let state = self.state(&look(id));
            if state != "running" {
                return state;
            }
            assert!(Instant::now() < patience, "{id} still runs");
            std::thread::yield_now();
        }
    }
}

// ---- the tests ----

fn whole_way() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(
        caller.answer(&look("change-17")),
        refusal("look", "change-17", "id-unknown")
    );
    let made = caller.answer(&world.make("change-17"));
    world.assert_one_tree("change-17", &made);
    assert_eq!(caller.state(&look("change-17")), "made");
    assert_eq!(caller.answer(&world.make("change-17")), made);

    let finished = caller.answer(&finish("change-17"));
    assert_eq!(
        finished,
        format!(
            r#"{{"version":1,"service":"worktree","ok":true,"order":"finish","id":"change-17","state":"finished","commit":"{0}","head":"{0}","path":"{1}"}}"#,
            world.commit,
            world.tree("change-17").display()
        )
    );
    assert_eq!(world.records("change-17")[0]["lifecycle"], "finished");
    assert_eq!(caller.state(&look("change-17")), "finished");
    drop(caller);
    drop(service);

    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.answer(&finish("change-17")), finished);
    assert_eq!(caller.answer(&world.make("change-17")), made);
    let repository = world.repository.to_str().unwrap();
    world.ok(&["gc", "--repo", repository, "--apply", "--id", "change-17"]);
    assert_eq!(caller.state(&look("change-17")), "removed");
    assert_eq!(caller.answer(&finish("change-17")), finished);
    assert_eq!(caller.answer(&world.make("change-17")), made);
}

fn other_content() {
    let world = World::new();
    std::fs::write(world.repository.join("source"), "newer\n").unwrap();
    git(&world.repository, &["commit", "-am", "newer"]);
    git(&world.repository, &["push", "--quiet", "origin", "main"]);
    let newer = git(&world.repository, &["rev-parse", "HEAD"]);
    let service = world.serve();
    let mut caller = world.call(&service);
    let made = caller.answer(&world.make("a"));
    for other in [
        make("a", "another", &world.commit),
        make("a", "refresh", &newer),
    ] {
        assert_eq!(
            caller.answer(&other),
            refusal("make", "a", "id-has-other-content")
        );
    }
    world.assert_one_tree("a", &made);
    caller.answer(&finish("a"));
    assert_eq!(
        caller.answer(&make("a", "another", &world.commit)),
        refusal("make", "a", "id-has-other-content")
    );
}

fn no_orders() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    for (line, name) in [
        ("", "order-not-readable"),
        ("make a tree", "order-not-readable"),
        ("[]", "order-not-readable"),
        (
            r#"{"version":1,"order":"look","id":"a","path":"/"}"#,
            "order-not-readable",
        ),
        (
            r#"{"version":1,"service":"worktree","order":"look","id":"a"}"#,
            "order-not-readable",
        ),
        (
            r#"{"version":1,"order":"look","id":"a","purpose":null}"#,
            "order-not-readable",
        ),
        (
            r#"{"version":1,"order":"finish","id":"a","commit":null}"#,
            "order-not-readable",
        ),
        (r#"{"version":2,"do":"look"}"#, "order-not-readable"),
        (r#"{"version":3,"do":"look"}"#, "version-not-supported"),
        (
            r#"{"version":1,"order":"remove","id":"a"}"#,
            "order-unknown",
        ),
        (&look("../a"), "id-not-allowed"),
        (&look("-a"), "id-not-allowed"),
        (&make("a", "--force", &world.commit), "purpose-not-allowed"),
        (&make("a", "b", "HEAD"), "commit-not-allowed"),
        (&make("a", "b", &world.commit[..12]), "commit-not-allowed"),
    ] {
        assert_eq!(caller.state(line), name, "{line}");
    }
    assert_eq!(caller.state(&look("a")), "id-unknown");
    assert_eq!(caller.state(&"x".repeat(5000)), "order-not-readable");
    assert_eq!(caller.ask(&look("a")), None, "a long line ends it");
}

/// Nothing was made for a `make` that these refusals stopped, so the same order goes on once its commit
/// is there and on the base.
fn commits() {
    let world = World::new();
    git(&world.repository, &["tag", "-a", "-m", "tag", "tag"]);
    let tag = git(&world.repository, &["rev-parse", "tag"]);
    git(&world.repository, &["switch", "--quiet", "-c", "side"]);
    git(
        &world.repository,
        &["commit", "--allow-empty", "-m", "side"],
    );
    let side = git(&world.repository, &["rev-parse", "HEAD"]);
    git(&world.repository, &["switch", "--quiet", "main"]);
    let service = world.serve();
    let mut caller = world.call(&service);
    let mut refused = |id: &str, commit: &str, name: &str| {
        for _ in 0..2 {
            assert_eq!(
                caller.answer(&make(id, "refresh", commit)),
                refusal("make", id, name)
            );
            assert_eq!(
                caller.answer(&look(id)),
                format!(
                    r#"{{"version":1,"service":"worktree","ok":true,"order":"look","id":"{id}","state":"interrupted","commit":"{commit}"}}"#
                )
            );
        }
        assert_eq!(
            caller.answer(&finish(id)),
            refusal("finish", id, "tree-not-ready")
        );
        world.has_no_record(id);
    };
    let absent = "0123456789abcdef0123456789abcdef01234567";
    refused("absent", absent, "commit-unknown");
    refused("tag", &tag, "commit-unknown");
    let store = world.repository.join(".git/objects");
    let object = store.join(&side[..2]).join(&side[2..]);
    let away = world.base().join("away");
    std::fs::rename(&object, &away).unwrap();
    refused("side", &side, "commit-unknown");
    std::fs::rename(&away, &object).unwrap();
    refused("side", &side, "commit-not-on-base");
    git(
        &world.repository,
        &["push", "--quiet", "origin", "side:main"],
    );
    let made = caller.answer(&make("side", "refresh", &side));
    assert_eq!(state(&made), "made", "{made}");
    assert_eq!(caller.answer(&make("side", "refresh", &side)), made);
    assert_eq!(
        caller.answer(&make("side", "refresh", absent)),
        refusal("make", "side", "id-has-other-content")
    );
}

fn somebody_else() {
    let world = World::new();
    let repository = world.repository.to_str().unwrap();
    world.ok(&[
        "create",
        "--repo",
        repository,
        "--id",
        "theirs",
        "--purpose",
        "refresh",
    ]);
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&look("theirs")), "id-unknown");
    assert_eq!(caller.state(&finish("theirs")), "id-unknown");
    for _ in 0..2 {
        assert_eq!(caller.state(&world.make("theirs")), "id-taken");
        assert_eq!(caller.state(&look("theirs")), "interrupted");
        assert_eq!(caller.state(&finish("theirs")), "tree-not-ready");
        assert_eq!(world.records("theirs")[0]["lifecycle"], "active");
    }
    world.ok(&["finish", world.tree("theirs").to_str().unwrap()]);
    world.ok(&["gc", "--repo", repository, "--apply", "--id", "theirs"]);
    let made = caller.answer(&world.make("theirs"));
    world.assert_one_tree("theirs", &made);

    // The id of a tree of this right that was removed and then used by somebody else.
    caller.answer(&world.make("mine"));
    caller.answer(&finish("mine"));
    world.ok(&["gc", "--repo", repository, "--apply", "--id", "mine"]);
    world
        .registry()
        .execute("UPDATE typed_orders_1 SET head=NULL WHERE id='mine'", [])
        .unwrap();
    let again = ["create", "--repo", repository, "--id", "mine"];
    world.ok(&[&again[..], &["--purpose", "refresh"]].concat());
    assert_eq!(caller.state(&look("mine")), "removed");
    assert_eq!(caller.state(&finish("mine")), "tree-gone");
    assert_eq!(world.records("mine")[0]["lifecycle"], "active");

    // Something stands where the tree would.
    let path = world.tree("theirs").with_file_name("blocked");
    std::fs::create_dir(&path).unwrap();
    std::fs::write(path.join("file"), "stays\n").unwrap();
    for _ in 0..2 {
        assert_eq!(caller.state(&world.make("blocked")), "tree-not-made");
        assert_eq!(caller.state(&look("blocked")), "interrupted");
        let kept = std::fs::read_to_string(path.join("file")).unwrap();
        assert_eq!(kept, "stays\n");
    }
    std::fs::remove_dir_all(&path).unwrap();
    let made = caller.answer(&world.make("blocked"));
    world.assert_one_tree("blocked", &made);
}

/// Kill the service at the first, second, ... Git call of `order` until one runs to its end, and
/// after each kill let `again` repeat the order at a new service.
fn kill_at_every_call(
    world: &World,
    name: &str,
    prepare: impl Fn(&str),
    order: impl Fn(&str) -> String,
    again: impl Fn(&str, &mut Caller),
) {
    for when in ["before", "after"] {
        let mut kills = 0;
        for call in 1.. {
            let id = format!("{name}-{when}-{call}");
            prepare(&id);
            if let Some(service) = world.start(&format!("{when}:{call}"), None) {
                let answered = world.call(&service).ask(&order(&id));
                if let Some(answer) = answered {
                    assert!(answer.contains(r#""ok":true"#), "{answer}");
                    break;
                }
                service.ended();
                kills += 1;
            }
            let service = world.serve();
            again(&id, &mut world.call(&service));
        }
        assert!(kills > 2, "{kills} kills {when} a call reached the order");
    }
}

fn make_kills() {
    let world = World::new();
    kill_at_every_call(
        &world,
        "make",
        |_| {},
        |id| world.make(id),
        |id, caller| {
            let seen = caller.settled(id);
            assert!(["id-unknown", "interrupted"].contains(&seen.as_str()));
            let made = caller.answer(&world.make(id));
            world.assert_one_tree(id, &made);
            assert_eq!(caller.answer(&world.make(id)), made);
            assert_eq!(
                caller.state(&make(id, "another", &world.commit)),
                "id-has-other-content"
            );
        },
    );
}

fn finish_kills() {
    let world = World::new();
    kill_at_every_call(
        &world,
        "finish",
        |id| {
            let service = world.serve();
            assert_eq!(world.call(&service).state(&world.make(id)), "made");
            std::fs::write(world.tree(id).join("note"), "kept\n").unwrap();
            std::fs::write(world.tree(id).join(".worktreekeep"), "note\n").unwrap();
        },
        finish,
        |id, caller| {
            let seen = caller.state(&look(id));
            assert!(["made", "interrupted"].contains(&seen.as_str()), "{seen}");
            let finished = caller.answer(&finish(id));
            assert!(finished.contains(r#""state":"finished""#), "{finished}");
            assert_eq!(caller.answer(&finish(id)), finished);
            assert_eq!(world.records(id)[0]["lifecycle"], "finished");
            assert_eq!(world.archives(id), [id], "one archive, none set aside");
            let note = std::fs::read_to_string(world.tree(id).join("note")).unwrap();
            assert_eq!(note, "kept\n");
            let files = world.base().join("state/worktree/orders/keep-files");
            // An archive that stands by then is used as it is, and no file is made for Git.
            if let Ok(files) = std::fs::read_dir(files) {
                assert_eq!(files.count(), 0);
            }
        },
    );
}

fn half_made() {
    let world = World::new();
    for state in [
        "content",
        "no-mark",
        "no-content",
        "no-head",
        "no-commondir",
        "no-directory",
        "empty-directory",
        "only-the-lock",
    ] {
        let service = world.start(&format!("half:{state}"), None).unwrap();
        assert_eq!(world.call(&service).ask(&world.make(state)), None);
        service.ended();
        let service = world.serve();
        let mut caller = world.call(&service);
        assert_eq!(caller.settled(state), "interrupted", "{state}");
        assert_eq!(caller.state(&finish(state)), "tree-not-ready", "{state}");
        let made = caller.answer(&world.make(state));
        world.assert_one_tree(state, &made);
        assert_eq!(caller.answer(&world.make(state)), made);
    }
    for state in ["content", "no-mark"] {
        let foreign = world.tree(state).join("of-somebody");
        assert_eq!(std::fs::read_to_string(foreign).unwrap(), "stays\n");
    }

    // Somebody took the tree over before it was made.
    let service = world.start("half:on-a-branch", None).unwrap();
    assert_eq!(world.call(&service).ask(&world.make("taken")), None);
    service.ended();
    let service = world.serve();
    let refused = refusal("make", "taken", "tree-not-made");
    assert_eq!(world.call(&service).answer(&world.make("taken")), refused);
    drop(service);
    let source = world
        .base()
        .join("state/worktree/trees/test/demo/taken/source");
    assert_eq!(std::fs::read_to_string(source).unwrap(), "of somebody\n");

    // An operator clears an interrupted creation; its order was never answered.
    let service = world.start("half:only-the-lock", None).unwrap();
    assert_eq!(world.call(&service).ask(&world.make("cleared")), None);
    service.ended();
    let repository = world.repository.to_str().unwrap();
    let repair = ["reconcile", "--repo", repository, "--apply"];
    world.ok(&[&repair[..], &["--id", "cleared"]].concat());
    let service = world.serve();
    let made = world.call(&service).answer(&world.make("cleared"));
    world.assert_one_tree("cleared", &made);
}

/// A kill between the last step of an order and the saving of its answer.
fn unsaved_answers() {
    let world = World::new();
    let made = world.call(&world.serve()).answer(&world.make("a"));
    let forget = |statement: &str| {
        let changed = world.registry().execute(statement, []).unwrap();
        assert_eq!(changed, 1);
    };
    forget("UPDATE typed_orders_1 SET path=NULL WHERE id='a'");
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&look("a")), "interrupted");
    assert_eq!(caller.answer(&world.make("a")), made);
    world.assert_one_tree("a", &made);
    let finished = caller.answer(&finish("a"));
    drop(caller);
    drop(service);
    forget("UPDATE typed_orders_1 SET head=NULL WHERE id='a'");
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&look("a")), "finished");
    assert_eq!(caller.answer(&finish("a")), finished);
}

fn orphaned_git() {
    let world = World::new();
    let gate = TcpListener::bind("127.0.0.1:0").unwrap();
    let first = world
        .start("orphan", Some(gate.local_addr().unwrap()))
        .unwrap();
    assert_eq!(world.call(&first).ask(&world.make("a")), None);
    let mut orphan = at_the_gate(&gate);
    first.ended();
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&look("a")), "running");
    assert_eq!(caller.state(&world.make("a")), "running");
    assert_eq!(
        caller.state(&make("a", "b", &world.commit)),
        "id-has-other-content"
    );
    orphan.shutdown(Shutdown::Write).unwrap();
    orphan.read_to_end(&mut Vec::new()).unwrap();
    assert_eq!(caller.settled("a"), "interrupted");
    let made = caller.answer(&world.make("a"));
    world.assert_one_tree("a", &made);
}

fn caller_gone() {
    let world = World::new();
    let gate = TcpListener::bind("127.0.0.1:0").unwrap();
    let service = world
        .start("hold", Some(gate.local_addr().unwrap()))
        .unwrap();
    let mut first = world.call(&service);
    first.send(&world.make("a")).unwrap();
    let mut held = at_the_gate(&gate);
    drop(first);
    let mut second = world.call(&service);
    assert_eq!(second.state(&world.make("a")), "running");
    assert_eq!(second.state(&look("a")), "running");
    assert_eq!(second.state(&finish("a")), "running");
    held.shutdown(Shutdown::Write).unwrap();
    held.read_to_end(&mut Vec::new()).unwrap();
    assert_eq!(second.settled("a"), "made");
    let made = second.answer(&world.make("a"));
    world.assert_one_tree("a", &made);
}

/// The gate stands open as long as Git or a process that it started holds the other side.
#[cfg(target_os = "linux")]
fn git_ends_too() {
    let world = World::new();
    let gate = TcpListener::bind("127.0.0.1:0").unwrap();
    for (verb, state) in [
        ("add", "make"),
        ("reset", "make"),
        ("hash-object", "finish"),
    ] {
        let address = Some(gate.local_addr().unwrap());
        let mut service = world.start(&format!("stall:{verb}"), address).unwrap();
        let mut caller = world.call(&service);
        let order = if state == "make" {
            world.make(verb)
        } else {
            assert_eq!(caller.state(&world.make(verb)), "made");
            std::fs::write(world.tree(verb).join("source"), "changed\n").unwrap();
            finish(verb)
        };
        caller.send(&order).unwrap();
        let mut held = at_the_gate(&gate);
        service.child.kill().unwrap();
        service.child.wait().unwrap();
        let left = held.read_to_end(&mut Vec::new());
        assert!(left.is_ok(), "{verb}: a process is left: {left:?}");
        drop(service);
        let service = world.serve();
        let done = world.call(&service).state(&order);
        assert_eq!(done, if state == "make" { "made" } else { "finished" });
    }
}

#[cfg(not(target_os = "linux"))]
fn git_ends_too() {}

fn certificates() {
    let world = World::new();
    let service = world.serve();
    let client = ExtendedKeyUsagePurpose::ClientAuth;
    let stranger = authority("callers");
    let callers = [
        ("none", None),
        (
            "another authority of the same name",
            Some(identity(&stranger, RIGHT, client.clone(), false)),
        ),
        (
            "another right",
            Some(identity(
                &world.callers,
                "releases.orders.test",
                client.clone(),
                false,
            )),
        ),
        (
            "a wildcard over this right and others",
            Some(identity(
                &world.callers,
                "*.orders.test",
                client.clone(),
                false,
            )),
        ),
        (
            "expired",
            Some(identity(&world.callers, RIGHT, client, true)),
        ),
        (
            "not for a client",
            Some(identity(
                &world.callers,
                RIGHT,
                ExtendedKeyUsagePurpose::ServerAuth,
                false,
            )),
        ),
    ];
    for (what, identity) in &callers {
        let mut caller = Caller::connect(&world, &service, identity.as_ref());
        assert_eq!(caller.ask(&world.make("a")), None, "{what}");
    }
    let mut plain = TcpStream::connect(service.address).unwrap();
    plain.set_read_timeout(Some(PATIENCE)).unwrap();
    plain
        .write_all(format!("{}\n", world.make("a")).as_bytes())
        .unwrap();
    let mut answer = Vec::new();
    let _ = plain.read_to_end(&mut answer);
    assert!(
        !answer.contains(&b'{'),
        "a caller without TLS reads no line"
    );
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&look("a")), "id-unknown", "nothing was saved");
    world.has_no_record("a");
    assert_eq!(caller.state(&world.make("a")), "made");
}

fn addresses() {
    let world = World::new();
    let settings = world.base().join("serve.toml");
    for listen in [
        "0.0.0.0:0",
        "[::]:0",
        "192.0.2.1:7421",
        "[::ffff:127.0.0.1]:0",
    ] {
        world.write_settings(listen, 1);
        let output = world.run(&["serve", "--settings", settings.to_str().unwrap()]);
        assert!(!output.status.success(), "{listen}");
        let refused: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(refused["code"], "listen-address-not-loopback", "{listen}");
    }
}

fn finish_guarantees() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&world.make("a")), "made");
    let tree = world.tree("a");
    let path = tree.to_str().unwrap();

    let session = ["--path", path, "--session", "somebody"];
    world.ok(&[&["hook", "session-start"], &session[..]].concat());
    assert_eq!(caller.state(&finish("a")), "tree-in-use");
    assert_eq!(caller.state(&look("a")), "made", "it may be sent again");
    world.ok(&[&["hook", "session-end"], &session[..]].concat());

    git(&world.repository, &["worktree", "lock", path]);
    assert_eq!(caller.state(&finish("a")), "tree-locked");
    git(&world.repository, &["worktree", "unlock", path]);
    let index_lock = world.repository.join(".git/worktrees/a/index.lock");
    std::fs::write(&index_lock, "").unwrap();
    assert_eq!(caller.state(&finish("a")), "tree-locked");
    std::fs::remove_file(&index_lock).unwrap();
    assert_eq!(world.archives("a"), [] as [String; 0]);

    std::fs::write(tree.join("source"), "committed\n").unwrap();
    git(&tree, &["commit", "-am", "local only"]);
    let head = git(&tree, &["rev-parse", "HEAD"]);
    std::fs::write(tree.join("second"), "changed\n").unwrap();
    std::fs::write(tree.join("untracked"), "untracked\n").unwrap();
    std::fs::write(tree.join("ignored"), "ignored\n").unwrap();
    let finished: Value = serde_json::from_str(&caller.answer(&finish("a"))).unwrap();
    assert_eq!(finished["state"], "finished", "{finished}");
    assert_eq!(finished["head"], head.as_str());
    assert_eq!(finished["commit"], world.commit.as_str());
    for (file, content) in [
        ("source", "committed\n"),
        ("second", "changed\n"),
        ("untracked", "untracked\n"),
        ("ignored", "ignored\n"),
    ] {
        assert_eq!(std::fs::read_to_string(tree.join(file)).unwrap(), content);
    }
    let archive = world.root.path().join("state/worktree/archives/demo/a");
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(archive.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["unique_commits"].as_array().map(Vec::len), Some(1));
    let changes = std::fs::read_to_string(archive.join("dirty.patch")).unwrap();
    for file in ["second", "untracked", "ignored"] {
        assert!(changes.contains(&format!("b/{file}")), "{changes}");
    }
}

/// What a ref of the repository holds needs no archive. Every other commit goes into one, and no
/// remote is asked for it: one that is not there and one that never answers change nothing.
fn no_remote() {
    let world = World::new();
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    silent.set_nonblocking(true).unwrap();
    let hanging = format!("git://{}/demo", silent.local_addr().unwrap());
    let absent = world.base().join("absent.git").display().to_string();
    let service = world.serve();
    let mut caller = world.call(&service);
    for (name, remote) in [("absent", absent), ("hanging", hanging)] {
        world.set("remote.origin.url", &remote);
        let commit = |id: &str| {
            let tree = world.tree(id);
            std::fs::write(tree.join("source"), format!("{id}\n")).unwrap();
            git(&tree, &["commit", "-am", id]);
            git(&tree, &["rev-parse", "HEAD"])
        };

        let base = format!("{name}-base");
        assert_eq!(caller.state(&world.make(&base)), "made");
        assert_eq!(caller.state(&finish(&base)), "finished");
        assert_eq!(world.archives(&base), [] as [String; 0]);

        let branch = format!("{name}-branch");
        assert_eq!(caller.state(&world.make(&branch)), "made");
        let head = commit(&branch);
        git(&world.repository, &["branch", &branch, &head]);
        assert_eq!(caller.state(&finish(&branch)), "finished");
        assert_eq!(world.archives(&branch), [] as [String; 0]);

        let own = format!("{name}-own");
        assert_eq!(caller.state(&world.make(&own)), "made");
        let head = commit(&own);
        assert_eq!(caller.state(&finish(&own)), "finished");
        let archive = world.base().join("state/worktree/archives/demo").join(&own);
        let manifest = std::fs::read(archive.join("manifest.json")).unwrap();
        let manifest: Value = serde_json::from_slice(&manifest).unwrap();
        assert_eq!(manifest["format"], "worktree.archive/4");
        assert_eq!(manifest["remotes_asked"], false);
        assert_eq!(manifest["unique_commits"], serde_json::json!([head]));
        let bundle = archive.join("commits.bundle");
        let heads = git(
            &world.repository,
            &["bundle", "list-heads", bundle.to_str().unwrap()],
        );
        assert_eq!(heads, format!("{head} refs/worktree-archive/head"));
    }
    let asked = silent.accept().map(|_| ()).unwrap_err();
    assert_eq!(asked.kind(), std::io::ErrorKind::WouldBlock);
}

fn inherited() {
    let world = World::new();
    let mut command = world.service("");
    let nowhere = world.base().join("nowhere");
    for name in ["GIT_DIR", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY"] {
        command.env(name, &nowhere);
    }
    command
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "filter.inherited.clean")
        .env("GIT_CONFIG_VALUE_0", "/bin/false");
    let service = World::listening(command).expect("the service listens");
    let mut caller = world.call(&service);
    let made = caller.answer(&world.make("a"));
    world.assert_one_tree("a", &made);
    std::fs::write(world.tree("a").join("untracked"), "untracked\n").unwrap();
    assert_eq!(caller.state(&finish("a")), "finished");
    assert_eq!(world.archives("a"), ["a"]);
}

/// A Git call that does not end is ended with every process it started, and the same order, sent
/// again, goes on.
fn time_limit() {
    let world = World::new();
    world.change_setting("git_seconds = 1000", "git_seconds = 5");
    for (verb, order) in [
        ("add", "make"),
        ("reset", "make"),
        ("status", "finish"),
        ("hash-object", "finish"),
    ] {
        let gate = TcpListener::bind("127.0.0.1:0").unwrap();
        let step = format!("stall:{verb}");
        let service = world
            .start(&step, Some(gate.local_addr().unwrap()))
            .unwrap();
        let mut caller = world.call(&service);
        let line = if order == "make" {
            world.make(verb)
        } else {
            assert_eq!(world.call(&service).state(&look("add")), "made");
            std::fs::write(world.tree("add").join("untracked"), verb).unwrap();
            finish("add")
        };
        let id = if order == "make" { verb } else { "add" };
        assert_eq!(caller.answer(&line), refusal(order, id, "time-limit"));
        let mut held = at_the_gate(&gate);
        held.read_to_end(&mut Vec::new())
            .expect("no process of the call is left");
        drop(gate);
        if order == "make" {
            assert_eq!(caller.state(&look(id)), "interrupted");
            let made = caller.answer(&line);
            world.assert_one_tree(id, &made);
        } else if verb == "status" {
            assert_eq!(caller.state(&look(id)), "made");
        } else {
            assert_eq!(caller.state(&line), "finished");
            assert_eq!(world.archives(id), [id]);
        }
    }
}

fn one_service() {
    let world = World::new();
    let _first = world.serve();
    let settings = world.base().join("serve.toml");
    let output = world.run(&["serve", "--settings", settings.to_str().unwrap()]);
    assert!(!output.status.success());
    let refused: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(refused["code"], "orders-already-served");
}

/// Without a free descriptor the service waits a moment and accepts again; it does not end.
#[cfg(target_os = "linux")]
fn no_descriptor() {
    let world = World::new();
    let mut command = world.service("");
    command.stderr(Stdio::piped());
    let mut service = World::listening(command).unwrap();
    let mut notes = BufReader::new(service.child.stderr.take().unwrap());
    let open = Path::new("/proc").join(service.child.id().to_string());
    let free = (0..1024)
        .find(|number: &u32| {
            std::fs::symlink_metadata(open.join("fd").join(number.to_string())).is_err()
        })
        .unwrap();
    service.limit_descriptors(free);
    // Linux reserves a descriptor before it waits, so the first caller may still be accepted.
    let waiting = [(); 2].map(|()| TcpStream::connect(service.address).unwrap());
    let what = "the line of a service that says that it can accept no connection";
    bound::within(PATIENCE, what, || {
        let mut note = String::new();
        while !note.contains("no connection can be accepted now") {
            note.clear();
            let read = notes.read_line(&mut note).unwrap();
            assert!(read > 0, "the service ended");
        }
    });
    service.limit_descriptors(1024);
    drop(waiting);
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&look("a")), "id-unknown");
}

#[cfg(not(target_os = "linux"))]
fn no_descriptor() {}

/// The time a caller has for the handshake is one for all of it, however often it sends something.
fn slow_handshake() {
    let world = World::new();
    let service = world.serve();
    let mut socket = TcpStream::connect(service.address).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let begun = Instant::now();
    // The head of a record of 512 octets, which then come one by one.
    let mut octets = [22, 3, 1, 2, 0].into_iter().chain(std::iter::repeat(1));
    loop {
        let sent = socket.write_all(&[octets.next().unwrap()]);
        match socket.read(&mut [0; 64]) {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && sent.is_ok() => {}
            _ => break,
        }
        assert!(begun.elapsed() < Duration::from_secs(60), "it goes on");
    }
    assert!(begun.elapsed() > Duration::from_secs(8), "it ended early");
    assert_eq!(world.call(&service).state(&look("a")), "id-unknown");
}

/// Whoever shows no certificate takes no place of a caller, and the latest handshake always runs.
fn places() {
    let world = World::new();
    let service = world.serve();
    let begun = Instant::now();
    let mut first = TcpStream::connect(service.address).unwrap();
    let mut silent = Vec::new();
    let mut open_silent = || {
        silent.extend((0..20).map(|_| TcpStream::connect(service.address).unwrap()));
    };
    for _ in 0..5 {
        open_silent();
        assert_eq!(world.call(&service).state(&look("a")), "id-unknown");
    }

    // The first connection gave way, before the time of its handshake was over.
    first.set_read_timeout(Some(PATIENCE)).unwrap();
    assert_eq!(first.read(&mut [0; 1]).unwrap_or(0), 0);
    assert!(
        begun.elapsed() < Duration::from_secs(10),
        "it was not closed"
    );

    // The place of a caller that left is free a moment later.
    let patience = Instant::now() + PATIENCE;
    let mut callers = Vec::new();
    while callers.len() < 16 {
        let mut caller = world.call(&service);
        if caller.ask(&look("a")).is_some() {
            callers.push(caller);
        }
        assert!(Instant::now() < patience, "{} callers", callers.len());
    }
    assert_eq!(world.call(&service).ask(&look("a")), None);
    open_silent();
    for caller in &mut callers {
        assert_eq!(caller.state(&look("a")), "id-unknown");
    }
}

/// Connections without a word come and go beside a caller. That 64 are the most at once is a test of
/// the loop that accepts them: here only 32 last.
fn connections() {
    const MOST: usize = 64;
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&world.make("a")), "made");

    let silent: Vec<TcpStream> = (0..2 * MOST)
        .map(|_| TcpStream::connect(service.address).unwrap())
        .collect();
    if let Ok(threads) = std::fs::read_dir(format!("/proc/{}/task", service.child.id())) {
        // One more accepts, and one writes the lines for the operator.
        let threads = threads.count();
        assert!(threads <= MOST + 2, "{threads} threads");
    }
    assert_eq!(caller.state(&look("a")), "made", "who is in goes on");

    drop(silent);
    let patience = Instant::now() + PATIENCE;
    while world.call(&service).ask(&look("a")).is_none() {
        assert!(Instant::now() < patience, "no caller gets in");
    }
}

/// A socket that takes no octet until somebody reads from the other one.
fn full_socket() -> (UnixStream, UnixStream) {
    let (mut full, reader) = UnixStream::pair().unwrap();
    full.set_nonblocking(true).unwrap();
    for size in [4096, 1] {
        while let Ok(written) = full.write(&vec![b'.'; size]) {
            assert!(written > 0);
        }
    }
    full.set_nonblocking(false).unwrap();
    (full, reader)
}

/// The thread that accepts panics when it cannot say where it listens. The service ends with the
/// code of a panic, also when nobody reads its lines, and whoever reads finds the reason. This case
/// need not be red without the wait for the last lines: the unit test
/// `every_end_waits_for_the_last_lines_but_not_for_long` holds that.
fn last_lines() {
    let world = World::new();
    let (errors, mut operator) = UnixStream::pair().unwrap();
    operator.set_read_timeout(Some(PATIENCE)).unwrap();
    let (runs, is_running) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        runs.send(()).unwrap();
        let mut text = String::new();
        operator.read_to_string(&mut text).unwrap();
        text
    });
    is_running.recv_timeout(PATIENCE).expect("the reader runs");
    ends_with_a_panic(&world, errors);
    let text = reader.join().unwrap();
    assert!(text.starts_with("worktree serve: panicked at "), "{text}");
    assert!(text.contains("failed printing to stdout"), "{text}");

    let (errors, _nobody_reads) = full_socket();
    ends_with_a_panic(&world, errors);
}

/// Start a service that cannot say where it listens and writes its lines to `errors`, and see it end.
fn ends_with_a_panic(world: &World, errors: UnixStream) {
    let full = std::fs::File::options().write(true).open("/dev/full");
    let mut command = world.service("");
    command.stdout(full.unwrap()).stderr(OwnedFd::from(errors));
    let mut service = Service {
        child: command.spawn().unwrap(),
        address: SocketAddr::from(([127, 0, 0, 1], 0)),
    };
    drop(command);
    let until = Instant::now() + PATIENCE;
    let status = loop {
        if let Some(status) = service.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < until, "it does not end");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(101));
}

/// Nobody reads what the service writes for its operator, and that holds up nobody. Whoever reads
/// later finds each line, or the number of those that were dropped.
fn unread_lines() {
    const EACH: usize = 200;
    let world = World::new();
    let (errors, operator) = full_socket();
    let mut command = world.service("");
    command.stderr(OwnedFd::from(errors));
    let service = World::listening(command).unwrap();
    for _ in 0..EACH {
        let mut socket = TcpStream::connect(service.address).unwrap();
        socket.set_read_timeout(Some(PATIENCE)).unwrap();
        socket.shutdown(Shutdown::Write).unwrap();
        assert_eq!(socket.read(&mut [0; 1]).unwrap(), 0);
    }
    let mut caller = world.call(&service);
    let refused = refusal("finish", "nobody", "id-unknown");
    for _ in 0..EACH {
        assert_eq!(caller.answer(&finish("nobody")), refused);
    }

    operator.set_read_timeout(Some(PATIENCE)).unwrap();
    let mut lines = BufReader::new(operator).lines();
    let (mut found, mut dropped) = (0, 0);
    while found + dropped < 2 * EACH {
        let line = lines.next().unwrap().unwrap();
        // What filled the socket stands before the first.
        let line = line.trim_start_matches('.');
        let line = line.strip_prefix("worktree serve: ").expect(line);
        match line.strip_prefix("lines dropped: ") {
            Some(number) => dropped += number.parse::<usize>().unwrap(),
            None => found += 1,
        }
    }
    assert_eq!(found + dropped, 2 * EACH);
    assert!(dropped > 0, "{found} lines");
}

/// The first Git call of the service is that of its start.
fn no_thread() {
    let world = World::new();
    let mut command = world.service("");
    // No process has room for such a stack.
    command.env("RUST_MIN_STACK", (1_u64 << 62).to_string());
    let (code, message) = refused_start(command);
    assert_eq!(code, "git-without-answer", "{message}");
    assert!(message.contains("no thread"), "{message}");
}

fn pipe(path: &Path) {
    let made = Command::new("mkfifo").arg(path).status().unwrap();
    assert!(made.success());
}

/// Git and this tool read these files wherever they lie, and a pipe would never end.
fn no_regular_files() {
    let world = World::new();
    world.change_setting("git_seconds = 1000", "git_seconds = 10");
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&world.make("a")), "made");
    let inner = world.tree("a").join("inner");
    std::fs::create_dir(&inner).unwrap();
    std::fs::write(inner.join("note"), "kept\n").unwrap();
    let refused = refusal("finish", "a", "file-not-regular");
    for name in [
        ".gitignore",
        ".gitattributes",
        ".gitmodules",
        ".worktreekeep",
    ] {
        let path = inner.join(name);
        pipe(&path);
        assert_eq!(caller.answer(&finish("a")), refused, "{name}");
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("note", &path).unwrap();
        assert_eq!(caller.answer(&finish("a")), refused, "{name}");
        std::fs::remove_file(&path).unwrap();
    }
    let entry = world.tree("a").join(".git");
    let kept = std::fs::read(&entry).unwrap();
    std::fs::remove_file(&entry).unwrap();
    pipe(&entry);
    assert_eq!(caller.answer(&finish("a")), refused);
    std::fs::remove_file(&entry).unwrap();
    std::fs::write(&entry, kept).unwrap();
    assert_eq!(caller.state(&look("a")), "made");
    assert_eq!(world.archives("a"), [] as [String; 0]);
    assert_eq!(caller.state(&finish("a")), "finished");
    assert!(world.patch("a").contains("+kept\n"));
}

#[cfg(target_os = "linux")]
fn deep_tree() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&world.make("a")), "made");
    let top = world.tree("a").join("d");
    let bottom = top.join(vec!["d"; 999].join("/"));
    std::fs::create_dir_all(&bottom).unwrap();
    std::fs::write(bottom.join("deep"), "at the bottom\n").unwrap();
    // Whoever looks into the last directory refuses the tree for this one.
    std::fs::create_dir(bottom.join(".gitignore")).unwrap();

    service.limit_descriptors(512);
    let refused = refusal("finish", "a", "tree-too-deep");
    assert_eq!(caller.answer(&finish("a")), refused);
    std::fs::remove_dir(bottom.join(".gitignore")).unwrap();
    assert_eq!(caller.state(&look("a")), "made");
    service.limit_descriptors(2048);
    assert_eq!(caller.state(&finish("a")), "finished");
    assert!(world.patch("a").contains("+at the bottom\n"));

    // The command line keeps such a tree as well where Git cannot see to its bottom.
    let repository = world.repository.to_str().unwrap();
    let collect = ["gc", "--repo", repository, "--apply", "--id", "a", "--json"];
    let mut command = Command::new("prlimit");
    command.arg("--nofile=512:").arg("--");
    let worktree = world.command(&collect);
    command
        .arg(worktree.get_program())
        .args(worktree.get_args());
    for (name, value) in worktree.get_envs() {
        if let Some(value) = value {
            command.env(name, value);
        }
    }
    let output = command.output().unwrap();
    assert!(bottom.join("deep").exists(), "{output:?}");
    // The cleaning of a temporary directory holds one descriptor per level too.
    let removed = Command::new("rm").arg("-rf").arg(&top).status().unwrap();
    assert!(removed.success());
}

#[cfg(not(target_os = "linux"))]
fn deep_tree() {}

/// The service may hold as many descriptors here as Git needs for the depth of the tree. Beside the
/// files of three other orders, one for each level would be more.
#[cfg(target_os = "linux")]
fn one_directory() {
    const LEVELS: u16 = 300;
    let world = World::new();
    let gate = TcpListener::bind("127.0.0.1:0").unwrap();
    let service = world
        .start("hashing:wide", Some(gate.local_addr().unwrap()))
        .unwrap();
    let mut caller = world.call(&service);
    let wide = ["wide-1", "wide-2", "wide-3"];
    for id in wide {
        assert_eq!(caller.state(&world.make(id)), "made");
        for number in 0..40 {
            std::fs::write(world.tree(id).join(format!("file-{number}")), "x\n").unwrap();
        }
    }
    assert_eq!(caller.state(&world.make("deep")), "made");
    let tree = world.tree("deep");
    // One part is searched for repositories, and the other one is a repository that is listed.
    let nested = tree.join("nested");
    for (top, levels) in [(&tree, LEVELS), (&nested, LEVELS - 1)] {
        let bottom = top.join(vec!["d"; levels.into()].join("/"));
        std::fs::create_dir_all(&bottom).unwrap();
        std::fs::write(bottom.join("note"), "at the bottom\n").unwrap();
    }
    git(&nested, &["init", "-b", "main"]);
    git(&nested, &["add", "."]);
    git(&nested, &["commit", "-m", "nested"]);

    let mut others = wide.map(|id| {
        let mut other = world.call(&service);
        other.send(&finish(id)).unwrap();
        let mut hashing = at_the_gate(&gate);
        hashing.read_exact(&mut [0; 4]).unwrap();
        (other, hashing)
    });
    service.limit_descriptors(u32::from(LEVELS) + 64);
    assert_eq!(caller.state(&finish("deep")), "finished");
    drop(gate);
    for (other, hashing) in &mut others {
        hashing.shutdown(std::net::Shutdown::Both).unwrap();
        assert_eq!(state(&other.read().unwrap()), "finished");
    }
}

#[cfg(not(target_os = "linux"))]
fn one_directory() {}

fn patch_to_a_file() {
    let world = World::new();
    world.change_setting("tree_bytes = 1000000", "tree_bytes = 10000000");
    let service = world.start("patch", None).unwrap();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&world.make("a")), "made");
    let text = "a line of the file\n".repeat(200_000);
    std::fs::write(world.tree("a").join("large"), &text).unwrap();
    assert_eq!(caller.state(&finish("a")), "finished");
    assert!(world.patch("a").len() > text.len());
}

/// The service reads the keep files of a tree up to 64 KiB together.
fn keep_files() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&world.make("a")), "made");
    let refused = refusal("finish", "a", "worktreekeep-too-large");
    let root = world.tree("a").join(".worktreekeep");
    std::fs::write(&root, "#".repeat(64 * 1024 + 1)).unwrap();
    for _ in 0..2 {
        assert_eq!(caller.answer(&finish("a")), refused);
        assert_eq!(caller.state(&look("a")), "made");
    }
    std::fs::write(&root, "#".repeat(64 * 1024)).unwrap();
    let below = world.tree("a").join("below");
    std::fs::create_dir(&below).unwrap();
    std::fs::write(below.join(".worktreekeep"), "#").unwrap();
    assert_eq!(caller.answer(&finish("a")), refused);
    std::fs::remove_dir_all(&below).unwrap();
    assert_eq!(caller.state(&finish("a")), "finished");
}

/// Each line of a nested `.worktreekeep` counts with the path of its directory before it.
fn keep_patterns() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&world.make("a")), "made");
    // The path has 1999 bytes, and the pattern of each line 2005.
    let deep: PathBuf = std::iter::repeat_n("d".repeat(199), 10).collect();
    let deep = world.tree("a").join(deep);
    std::fs::create_dir_all(&deep).unwrap();
    let file = deep.join(".worktreekeep");
    std::fs::write(&file, "a\n".repeat(33)).unwrap();
    let refused = refusal("finish", "a", "worktreekeep-too-large");
    for _ in 0..2 {
        assert_eq!(caller.answer(&finish("a")), refused);
        assert_eq!(caller.state(&look("a")), "made");
        assert_eq!(world.archives("a"), [] as [&str; 0]);
    }
    std::fs::write(&file, "a\n".repeat(32)).unwrap();
    assert_eq!(caller.state(&finish("a")), "finished");
}

/// What the service read is what an archive holds, whatever stands in the file when Git lists.
fn keep_file_read() {
    let world = World::new();
    let service = world.serve();
    assert_eq!(world.call(&service).state(&world.make("a")), "made");
    drop(service);
    let tree = world.tree("a");
    for (path, content) in [
        (".worktreekeep", "/target/debug/deps/libkept.rlib\n"),
        (
            "target/CACHEDIR.TAG",
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        ),
        ("target/debug/.fingerprint/one/dep-lib", "x"),
        ("target/debug/deps/libkept.rlib", "of the kept one\n"),
        ("target/debug/deps/libother.rlib", "of the other one\n"),
    ] {
        work::write(&tree.join(path), content);
    }
    let mut command = world.service("keeps");
    command.env(SWAPPED, tree.join(".worktreekeep"));
    let service = World::listening(command).unwrap();
    assert_eq!(world.call(&service).state(&finish("a")), "finished");
    let patch = world.patch("a");
    assert!(patch.contains("+of the kept one\n"), "{patch}");
    assert!(!patch.contains("of the other one"), "{patch}");

    // Git read a file of the service, which is gone with the order.
    let own = world.base().join("state/worktree/orders/keep-files");
    let noted = std::fs::read_to_string(world.base().join("count")).unwrap();
    assert_ne!(noted, "");
    for line in noted.lines() {
        let file = line.strip_prefix("700 600 ").expect(line);
        assert_eq!(Path::new(file).parent().unwrap(), own);
    }
    assert_eq!(std::fs::read_dir(&own).unwrap().count(), 0);
    drop(service);

    // One that a kill leaves goes at the next start.
    std::fs::write(own.join("left"), "").unwrap();
    let _service = world.serve();
    assert!(!own.join("left").exists());
}

fn tree_size() {
    let world = World::new();
    world.change_setting("tree_bytes = 1000000", "tree_bytes = 2000");
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&world.make("a")), "made");
    let refused = refusal("finish", "a", "tree-too-large");
    let large = world.tree("a").join("large");
    // One file with a hole, more than the machine could hold in memory.
    std::fs::File::create(&large)
        .and_then(|file| file.set_len(1 << 42))
        .unwrap();
    assert_eq!(caller.answer(&finish("a")), refused);
    assert_eq!(caller.state(&look("a")), "made");
    std::fs::remove_file(&large).unwrap();
    // Several that are too large together only, one of them where Git does not look.
    std::fs::write(&large, "x".repeat(1000)).unwrap();
    let ignored = world.tree("a").join("ignored");
    std::fs::write(&ignored, "x".repeat(1000)).unwrap();
    assert_eq!(caller.answer(&finish("a")), refused);
    std::fs::remove_file(&ignored).unwrap();
    assert_eq!(caller.state(&finish("a")), "finished");
    assert!(world.patch("a").contains(&"x".repeat(1000)));
}

/// An archive that is written over another sets that one aside, and the service deletes none.
fn archives_aside() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let archived = |id: &str, times: usize| {
        assert_eq!(world.call(&service).state(&world.make(id)), "made");
        let tree = world.tree(id);
        for time in 0..times {
            std::fs::write(tree.join("source"), format!("{time}\n")).unwrap();
            world.ok(&["archive", "--replace", tree.to_str().unwrap()]);
        }
        std::fs::write(tree.join("source"), "the last\n").unwrap();
        let mut archives = world.archives(id);
        archives.sort();
        assert_eq!(archives.len(), times);
        archives
    };

    // Two are set aside, and the finish sets the third one aside.
    let before = archived("a", 3);
    assert_eq!(caller.state(&finish("a")), "finished");
    let after = world.archives("a");
    assert_eq!(after.len(), 4);
    assert!(before.iter().all(|archive| after.contains(archive)));

    let before = archived("b", 4);
    let refused = refusal("finish", "b", "archives-set-aside");
    for _ in 0..2 {
        assert_eq!(caller.answer(&finish("b")), refused);
        let mut after = world.archives("b");
        after.sort();
        assert_eq!(after, before);
    }
    assert_eq!(caller.state(&look("b")), "made");
    // The operator puts one of them elsewhere.
    let folder = world.base().join("state/worktree/archives/demo");
    let aside = before.iter().find(|name| *name != "b").unwrap();
    std::fs::rename(folder.join(aside), world.base().join("elsewhere")).unwrap();
    assert_eq!(caller.state(&finish("b")), "finished");
    assert_eq!(world.archives("b").len(), 4);
}

/// Empty files and directories have no bytes, but a path each.
fn tree_paths() {
    let world = World::new();
    world.change_setting("tree_path_bytes = 3000000", "tree_path_bytes = 1000");
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&world.make("a")), "made");
    let tree = world.tree("a");
    let kept = r#"{"version":1,"order":"keep","id":"k","tree":"a"}"#;
    std::fs::write(tree.join("source"), "changed\n").unwrap();
    // The entries every tree of this world has.
    let own = [".git", ".gitignore", "second", "source"].concat().len();
    let name = |length: usize| "e".repeat(length);
    let above = |inside: usize| name(150) + "/" + &name(inside);
    // The path of an entry counts from the root, with that of its directory.
    let inside = [1, 2, 3].map(|part| above(150 + part));
    let inside_length: usize = inside.iter().map(String::len).sum();
    assert!(own + 150 + inside_length > 1000);
    for (path, directory) in inside.iter().zip([true, false, true]) {
        let path = tree.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        if directory {
            std::fs::create_dir(path).unwrap();
        } else {
            std::fs::write(path, "").unwrap();
        }
    }
    for (order, id, line) in [("finish", "a", finish("a")), ("keep", "k", kept.to_owned())] {
        let refused = refusal(order, id, "tree-paths-too-large");
        assert_eq!(caller.answer(&line), refused);
    }
    assert_eq!(caller.state(&look("a")), "made");

    // At the bound to the octet.
    std::fs::remove_dir(tree.join(&inside[2])).unwrap();
    let left = 1000 - own - 150 - inside[0].len() - inside[1].len();
    std::fs::write(tree.join(name(left)), "").unwrap();
    assert_eq!(caller.state(kept), "kept");
    std::fs::rename(tree.join(name(left)), tree.join(name(left + 1))).unwrap();
    let refused = refusal("finish", "a", "tree-paths-too-large");
    assert_eq!(caller.answer(&finish("a")), refused);
    std::fs::remove_file(tree.join(name(left + 1))).unwrap();
    assert_eq!(caller.state(&finish("a")), "finished");
}

/// The tree is walked once before Git looks at it. What is added after that walk is counted by
/// every listing and every walk that comes after it.
fn later_paths() {
    let world = World::new();
    world.change_setting("tree_path_bytes = 3000000", "tree_path_bytes = 20000");
    // Git lists files, and no empty directory.
    for step in [
        "fill:status:files",
        "fill:--others:files",
        "fill:--others:directories",
    ] {
        let id = step.replace(':', "-").replace("--", "");
        let place = world.base().join(&id);
        let mut command = world.service(step);
        command.env(FILLED, &place);
        let service = World::listening(command).unwrap();
        let mut caller = world.call(&service);
        assert_eq!(caller.state(&world.make(&id)), "made");
        let tree = world.tree(&id);
        std::fs::write(tree.join("note"), "kept\n").unwrap();
        std::fs::create_dir(tree.join("filled")).unwrap();
        std::os::unix::fs::symlink(tree.join("filled"), &place).unwrap();

        let refused = refusal("finish", &id, "tree-paths-too-large");
        assert_eq!(caller.answer(&finish(&id)), refused, "{step}");
        let entries = std::fs::read_dir(tree.join("filled")).unwrap().count();
        assert_eq!(entries, 200, "{step}");
        assert_eq!(caller.state(&look(&id)), "made");
        assert_eq!(world.archives(&id), [] as [String; 0]);

        std::fs::remove_file(&place).unwrap();
        std::fs::remove_dir_all(tree.join("filled")).unwrap();
        assert_eq!(caller.state(&finish(&id)), "finished", "{step}");
        assert!(world.patch(&id).contains("+kept\n"));
    }
}

/// The packed refs of a submodule are read within bounds, wherever they lie and whenever they grew.
fn submodule_refs() {
    let mut world = World::new();
    let repository = world.repository.clone();
    let module = format!("160000,{},module", world.commit);
    git(
        &repository,
        &["update-index", "--add", "--cacheinfo", &module],
    );
    git(&repository, &["commit", "-m", "module"]);
    git(&repository, &["push", "--quiet", "origin", "main"]);
    world.commit = git(&repository, &["rev-parse", "HEAD"]);
    let trees = world.base().join("state/worktree/trees/test/demo");
    let mut command = world.service("grow:status");
    command.env(FILLED, trees.join("grows/module/.git/packed-refs"));
    let service = World::listening(command).unwrap();
    let mut caller = world.call(&service);
    let elsewhere = world.base().join("elsewhere");
    for (id, length) in [("line", 500_000), ("grows", 100), ("outside", 1 << 26)] {
        assert_eq!(caller.state(&world.make(id)), "made");
        let entry = trees.join(id).join("module/.git");
        let state = if id == "outside" {
            work::write(&entry, &format!("gitdir: {}\n", elsewhere.display()));
            &elsewhere
        } else {
            &entry
        };
        work::write(&state.join("HEAD"), "ref: refs/heads/x\n");
        // Zeros without a line end.
        std::fs::File::create(state.join("packed-refs"))
            .and_then(|file| file.set_len(length))
            .unwrap();
        let refused = refusal("finish", id, "tree-too-large");
        for _ in 0..2 {
            assert_eq!(caller.answer(&finish(id)), refused);
            assert_eq!(caller.state(&look(id)), "made");
            assert_eq!(world.archives(id), [] as [&str; 0]);
        }
        if entry.is_dir() {
            std::fs::remove_dir_all(&entry).unwrap();
        } else {
            std::fs::remove_file(&entry).unwrap();
        }
        assert_eq!(caller.state(&finish(id)), "finished");
    }
}

fn swapped() {
    let world = World::new();
    let outside = world.root.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("note"), "of somebody else\n").unwrap();
    let service = world.serve();
    assert_eq!(world.call(&service).state(&world.make("a")), "made");
    drop(service);
    let inner = world.tree("a").join("inner");
    std::fs::create_dir(&inner).unwrap();
    std::fs::write(inner.join("note"), "of the tree\n").unwrap();
    let mut command = world.service("swap");
    command.env(SWAPPED, &inner);
    let service = World::listening(command).unwrap();
    assert_eq!(world.call(&service).state(&finish("a")), "finished");
    let patch = world.patch("a");
    assert!(patch.contains("+of the tree\n"), "{patch}");
    assert!(!patch.contains("somebody else"), "{patch}");
}

fn other_tree_in_place() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    for id in ["a", "b"] {
        assert_eq!(caller.state(&world.make(id)), "made");
    }
    let (own, other) = (world.tree("a"), world.tree("b"));
    let away = world.base().join("away");
    std::fs::rename(&own, &away).unwrap();
    std::os::unix::fs::symlink(&other, &own).unwrap();
    let refused = refusal("finish", "a", "tree-not-finished");
    assert_eq!(caller.answer(&finish("a")), refused);
    assert_eq!(caller.state(&look("b")), "made");
    std::fs::remove_file(&own).unwrap();
    std::fs::rename(&away, &own).unwrap();
    assert_eq!(caller.state(&finish("a")), "finished");
    assert_eq!(caller.state(&look("b")), "made");
}

/// A directory is the tree of a record when Git made it for that path.
fn other_directory_in_place() {
    let world = World::new();
    let service = world.serve();
    let mut caller = world.call(&service);
    let trees = ["a", "b"].map(|id| {
        assert_eq!(caller.state(&world.make(id)), "made");
        let tree = world.tree(id);
        std::fs::write(tree.join("source"), format!("changed in {id}\n")).unwrap();
        tree
    });
    let away = world.base().join("away");
    let mut refused = |ids: &[&str]| {
        for id in ids {
            let answer = refusal("finish", id, "tree-not-finished");
            assert_eq!(caller.answer(&finish(id)), answer);
            assert_eq!(caller.state(&look(id)), "made");
            assert_eq!(world.archives(id), [] as [&str; 0]);
        }
    };

    std::fs::rename(&trees[0], &away).unwrap();
    std::fs::create_dir(&trees[0]).unwrap();
    std::fs::write(trees[0].join("source"), "of nobody\n").unwrap();
    refused(&["a"]);
    std::fs::remove_dir_all(&trees[0]).unwrap();
    // Each tree stands at the path of the other.
    std::fs::rename(&trees[1], &trees[0]).unwrap();
    std::fs::rename(&away, &trees[1]).unwrap();
    refused(&["a", "b"]);

    std::fs::rename(&trees[1], &away).unwrap();
    std::fs::rename(&trees[0], &trees[1]).unwrap();
    std::fs::rename(&away, &trees[0]).unwrap();
    for id in ["a", "b"] {
        assert_eq!(caller.state(&finish(id)), "finished");
        assert!(world.patch(id).contains(&format!("+changed in {id}\n")));
    }
}

/// Two orders for the last place, the first held at each of its Git calls in turn.
fn last_place() {
    let world = World::new();
    let calls = || {
        let count = world.root.path().join("count");
        std::fs::metadata(count).unwrap().len()
    };
    let service = world.start("pause:0", None).unwrap();
    let before = calls();
    assert_eq!(world.call(&service).state(&world.make("first")), "made");
    let after = calls();
    drop(service);
    assert!(after - before > 5, "{before} to {after}");
    for (trees, call) in (2..).zip(before + 1..=after) {
        world.write_settings("127.0.0.1:0", trees);
        let gate = TcpListener::bind("127.0.0.1:0").unwrap();
        let step = format!("pause:{call}");
        let service = world
            .start(&step, Some(gate.local_addr().unwrap()))
            .unwrap();
        let mut held = world.call(&service);
        held.send(&world.make(&format!("held-{call}"))).unwrap();
        let mut git = at_the_gate(&gate);
        git.read_exact(&mut [0; 4]).unwrap();
        let other = world.make(&format!("other-{call}"));
        let other = world.call(&service).state(&other);
        drop(git);
        let mut states = [state(&held.read().unwrap()), other];
        states.sort();
        assert_eq!(states, ["made", "too-many-trees"], "call {call}");
    }
}

/// A commit is somebody else's work: no file of it runs on the host.
fn no_hooks() {
    let mut world = World::new();
    for hook in [
        "post-checkout",
        "post-index-change",
        "reference-transaction",
        "monitor",
        "named",
    ] {
        world.commit_program(&format!(".husky/{hook}"));
    }
    world.set("core.hooksPath", ".husky");
    world.set("core.fsmonitor", ".husky/monitor");
    world.set("hook.own.command", ".husky/named");
    world.set("hook.own.event", "post-checkout");
    for event in ["post-index-change", "reference-transaction"] {
        git(
            &world.repository,
            &["config", "--add", "hook.own.event", event],
        );
    }
    let control = world.base().join("control");
    let control = ["worktree", "add", "--detach", control.to_str().unwrap()];
    git(
        &world.repository,
        &[&control[..], &[&world.commit]].concat(),
    );
    git(&world.base().join("control"), &["status"]);
    git(
        &world.repository,
        &["update-ref", "refs/control/ref", &world.commit],
    );
    let started = world.started();
    let mut programs = vec![
        "post-checkout",
        "post-index-change",
        "reference-transaction",
        "monitor",
    ];
    // Git takes hooks from its configuration since 2.54.
    let version = git(&world.repository, &["version"]);
    let minor = version.split([' ', '.']).nth(3).unwrap();
    if minor.parse::<u32>().unwrap() >= 54 {
        programs.push("named");
    }
    for program in programs {
        assert!(started.contains(program), "Git itself starts it: {started}");
    }

    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.state(&world.make("whole")), "made");
    assert_eq!(world.started(), "");
    std::fs::write(world.tree("whole").join("another"), "added\n").unwrap();
    for (order, state) in [
        (work::keep("k", "whole"), "kept"),
        (work::join("j", "whole"), "joined"),
        (work::show("j"), "shown"),
    ] {
        assert_eq!(caller.state(&order), state);
        assert_eq!(world.started(), "", "{state}");
    }
    drop(caller);
    drop(service);
    let service = world.start("half:no-content", None).unwrap();
    assert_eq!(world.call(&service).ask(&world.make("half")), None);
    service.ended();
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.settled("half"), "interrupted");
    assert_eq!(caller.state(&world.make("half")), "made");
    assert_eq!(world.started(), "");
    for id in ["whole", "half"] {
        let source = world.tree(id).join("source");
        assert_eq!(std::fs::read_to_string(&source).unwrap(), "original\n");
        std::fs::write(source, "changed\n").unwrap();
        assert_eq!(caller.state(&finish(id)), "finished");
    }
    assert_eq!(world.started(), "");
}

fn filters() {
    let mut world = World::new();
    std::fs::write(
        world.repository.join(".gitattributes"),
        "*.own filter=own\n",
    )
    .unwrap();
    // Git checks files out in their order, the filter before the file it is for.
    std::fs::write(world.repository.join("with.own"), "stored\n").unwrap();
    world.commit_program("tools/filter");
    world.set("filter.own.smudge", "tools/filter");
    let control = world.base().join("control");
    let control = ["worktree", "add", "--detach", control.to_str().unwrap()];
    git(
        &world.repository,
        &[&control[..], &[&world.commit]].concat(),
    );
    assert_eq!(world.started(), "tools/filter\n", "Git itself starts it");

    world.allow_filter("own");
    let outside = world.base().join("filter");
    world.program(&outside);
    let outside = outside.to_str().unwrap();
    let refused_commands = [
        "tools/filter".to_owned(),
        "cat".to_owned(),
        format!("sh {outside}"),
        format!("{outside} ./tools/filter"),
        format!("{outside} --settings=tools/filter"),
    ];
    for command in &refused_commands {
        world.set("filter.own.smudge", command);
        let (code, message) = world.not_started("");
        assert_eq!(code, "filter-not-allowed", "{command}");
        assert!(message.contains(command), "{message}");
    }

    world.set("filter.own.smudge", outside);
    let service = world.serve();
    let mut caller = world.call(&service);
    for command in &refused_commands {
        world.set("filter.own.smudge", command);
        let refused = refusal("make", "a", "filter-not-allowed");
        assert_eq!(caller.answer(&world.make("a")), refused, "{command}");
        assert_eq!(caller.state(&look("a")), "interrupted");
        world.has_no_record("a");
    }
    let in_tree = world.base().join("state/worktree/trees/test/demo/a/tools");
    world.set(
        "filter.own.smudge",
        in_tree.join("filter").to_str().unwrap(),
    );
    let refused = refusal("make", "a", "filter-in-tree");
    assert_eq!(caller.answer(&world.make("a")), refused);
    world.has_no_record("a");
    assert_eq!(world.started(), "");

    // The operator chose these words. That the commit has files of the same names changes nothing.
    let named = format!("{outside} tools source --settings=source -fsource");
    world.set("filter.own.smudge", &named);
    let made = caller.answer(&world.make("a"));
    assert_eq!(world.started().trim_end(), outside);
    world.assert_one_tree("a", &made);
    assert_eq!(world.tree("a").join("tools"), in_tree);

    // A setting that applies in the new tree alone is known once the tree stands.
    let included = world.base().join("included");
    std::fs::write(&included, "[filter \"own\"]\nsmudge = tools/filter\n").unwrap();
    let key = "includeIf.gitdir:**/worktrees/b.path";
    world.set(key, included.to_str().unwrap());
    let refused = refusal("make", "b", "filter-not-allowed");
    assert_eq!(caller.answer(&world.make("b")), refused);
    assert_eq!(caller.state(&look("b")), "interrupted");
    let begun = in_tree.parent().unwrap().with_file_name("b");
    let begun = std::fs::read_dir(begun)
        .unwrap()
        .map(|entry| entry.unwrap().file_name());
    assert_eq!(
        begun.collect::<Vec<_>>(),
        [".git"],
        "no file is checked out"
    );
    assert_eq!(world.started(), "");
    git(&world.repository, &["config", "--unset", key]);
    let made = caller.answer(&world.make("b"));
    assert_eq!(world.started().trim_end(), outside);
    world.assert_one_tree("b", &made);

    let filtered = world.tree("a").join("with.own");
    std::fs::write(filtered, "changed\n").unwrap();
    for (command, name) in [
        ("tools/filter", "filter-not-allowed"),
        (in_tree.join("filter").to_str().unwrap(), "filter-in-tree"),
    ] {
        world.set("filter.own.clean", command);
        assert_eq!(caller.answer(&finish("a")), refusal("finish", "a", name));
        assert_eq!(caller.state(&look("a")), "made");
    }
    assert_eq!(world.started(), "");
    world.set("filter.own.clean", &named);
    assert_eq!(caller.state(&finish("a")), "finished");
}

/// A filter gets what anybody's commit holds, so one that is set has to be listed as well.
fn other_filters() {
    let world = World::new();
    world.set("filter.own.clean", "cat");
    let (code, message) = world.not_started("");
    assert_eq!(code, "filter-not-allowed");
    assert!(message.contains("filter.own.clean"), "{message}");
    git(
        &world.repository,
        &["config", "--unset", "filter.own.clean"],
    );

    world.allow_filter("own");
    let service = world.serve();
    let mut caller = world.call(&service);
    let made = caller.answer(&world.make("a"));
    world.assert_one_tree("a", &made);
    world.set("filter.own.clean", "/bin/cat");
    for part in ["clean", "smudge", "process"] {
        let key = format!("filter.own.er.{part}");
        world.set(&key, "cat");
        let refused = refusal("make", "b", "filter-not-allowed");
        assert_eq!(caller.answer(&world.make("b")), refused, "{part}");
        assert_eq!(caller.state(&look("b")), "interrupted");
        world.has_no_record("b");
        let refused = refusal("finish", "a", "filter-not-allowed");
        assert_eq!(caller.answer(&finish("a")), refused, "{part}");
        assert_eq!(caller.state(&look("a")), "made");
        git(&world.repository, &["config", "--unset", &key]);
    }
    assert_eq!(world.archives("a"), [] as [String; 0]);
    let made = caller.answer(&world.make("b"));
    world.assert_one_tree("b", &made);
    assert_eq!(caller.state(&finish("a")), "finished");
}

/// Git LFS, installed for every account, sets its filter in the settings of the machine, with
/// commands that name no path. Such a filter counts as one of the repository does.
fn machine_filters() {
    let world = World::new();
    let machine = world.base().join("machine.gitconfig");
    let installed = |program: &str| {
        let lines = format!(
            "[filter \"lfs\"]\n\tclean = {program} clean -- %f\n\tsmudge = {program} smudge -- %f\n\
             \tprocess = {program} filter-process\n\trequired = true\n"
        );
        std::fs::write(&machine, lines).unwrap();
    };
    let service = || {
        let mut command = world.service("");
        command.env(MACHINE, &machine);
        command
    };
    installed("git-lfs");
    let (code, message) = refused_start(service());
    assert_eq!(code, "filter-not-allowed");
    assert!(message.contains("filter.lfs.clean"), "{message}");
    assert!(message.contains("`lfs` is not in the list"), "{message}");

    world.allow_filter("lfs");
    let (code, message) = refused_start(service());
    assert_eq!(code, "filter-not-allowed");
    assert!(message.contains("git-lfs clean -- %f"), "{message}");

    installed("/usr/bin/git-lfs");
    let service = World::listening(service()).expect("the service listens");
    let made = world.call(&service).answer(&world.make("a"));
    world.assert_one_tree("a", &made);
}

/// A tree has its place among the `trees` until it is finished, and one that is being made or whose
/// creation was interrupted has one.
fn kept_places() {
    let world = World::new();
    world.write_settings("127.0.0.1:0", 2);
    let service = world.serve();
    let mut caller = world.call(&service);
    let made = caller.answer(&world.make("a"));
    assert_eq!(caller.state(&world.make("b")), "made");
    let refused = refusal("make", "c", "too-many-trees");
    assert_eq!(caller.answer(&world.make("c")), refused);
    assert_eq!(caller.state(&look("c")), "interrupted");
    world.has_no_record("c");
    assert_eq!(caller.answer(&world.make("a")), made);
    assert_eq!(caller.state(&finish("a")), "finished");
    let made = caller.answer(&world.make("c"));
    world.assert_one_tree("c", &made);
    // The finished one stands on, and gives its place once.
    assert!(world.tree("a").join("source").exists());
    assert_eq!(caller.state(&look("a")), "finished");
    assert_eq!(caller.state(&world.make("d")), "too-many-trees");
    let repository = world.repository.to_str().unwrap();
    world.ok(&["gc", "--repo", repository, "--apply", "--id", "a"]);
    assert!(!world.tree("a").exists());
    assert_eq!(caller.state(&world.make("d")), "too-many-trees");
    drop(caller);
    drop(service);

    // A tree that is being made has its place too, and an interrupted one keeps it.
    world.write_settings("127.0.0.1:0", 3);
    let gate = TcpListener::bind("127.0.0.1:0").unwrap();
    let service = world
        .start("hold", Some(gate.local_addr().unwrap()))
        .unwrap();
    let mut first = world.call(&service);
    first.send(&world.make("d")).unwrap();
    let held = at_the_gate(&gate);
    let mut second = world.call(&service);
    assert_eq!(second.state(&world.make("e")), "too-many-trees");
    drop(service);
    drop(held);
    let service = world.serve();
    let mut caller = world.call(&service);
    assert_eq!(caller.settled("d"), "interrupted");
    assert_eq!(caller.state(&world.make("e")), "too-many-trees");
    let made = caller.answer(&world.make("d"));
    world.assert_one_tree("d", &made);
}

/// `setarch` has the system give a program the number 2.6 for its release.
fn older_linux() {
    let world = World::new();
    let service = world.service("");
    let mut older = world.within(Path::new("setarch"));
    older
        .arg("--uname-2.6")
        .arg(service.get_program())
        .args(service.get_args())
        .envs(
            service
                .get_envs()
                .filter_map(|(name, value)| Some((name, value?))),
        );
    let (code, message) = refused_start(older);
    assert_eq!(code, "system-not-supported");
    assert!(message.contains("Linux 5.3 or later"), "{message}");
    assert!(message.contains("this is Linux 2.6."), "{message}");
    drop(world.serve());
}

fn settings() {
    let world = World::new();
    let key = world.base().join("server.key");
    for mode in [0o644, 0o602, 0o604] {
        set_mode(&key, mode);
        let (code, message) = world.not_started("");
        assert_eq!(code, "key-exposed");
        assert!(message.contains(key.to_str().unwrap()), "{message}");
        assert!(message.contains(&format!("{mode:04o}")), "{message}");
    }
    set_mode(&key, 0o640);
    drop(world.serve());
    std::fs::remove_file(&key).unwrap();
    std::os::unix::fs::symlink("/dev/null", &key).unwrap();
    let (code, message) = world.not_started("");
    assert_eq!(code, "certificate-settings-invalid");
    assert!(message.ends_with("is no regular file"), "{message}");

    world.write_settings("127.0.0.1:0", 0);
    assert_eq!(world.not_started("").0, "settings-invalid");
    work::settings();

    let world = World::new();
    let (code, _) = world.not_started("git-2.54");
    assert_eq!(code, "git-version-not-supported");

    // Git and its filters run in the root of a tree, where these entries lead into the tree.
    let double = world.base().join("double");
    for entry in ["", ".", "tools", "./tools"] {
        let mut service = world.service("");
        service.env("PATH", format!("{}:{entry}", double.display()));
        let (code, _) = refused_start(service);
        assert_eq!(code, "path-entry-not-absolute", "{entry:?}");
    }
}
