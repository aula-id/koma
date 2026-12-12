use super::classify::is_heavy;
use super::mem::{parse_meminfo_available, parse_meminfo_total, parse_tree_rss, parse_vm_stat, Machine};
use super::slots::SlotPool;
use super::*;
use std::time::Duration;

const GIB: u64 = 1024 * 1024 * 1024;

#[test]
fn the_classifier_finds_builds_through_wrappers_and_chains() {
    for yes in [
        "cargo test", "cd x && cargo build --release", "RUST_LOG=1 cargo test", "env FOO=1 cargo check", "sh -c 'cd a && cargo test'",
        "bash -lc \"npm run build\"", "/usr/bin/make -j4", "nice -n 10 cargo test", "time bun test", "go test ./...", "swift build",
        "echo hi; pytest -q", "npx vitest run", "node scripts/build.js", "(cd web && yarn build)", "ls | xargs jest", "gradlew assemble",
        "timeout 30 xcodebuild -scheme a", "tsc -p .",
    ] {
        assert!(is_heavy(yes), "{yes}");
    }
    for no in [
        "ls -la", "echo cargo", "grep cargo Cargo.toml", "cat Cargo.toml", "go version", "swift --version", "node --version", "node -e 'x'",
        "sh -c 'ls'", "echo 'cargo test'", "cd cargo && ls", "FOO=cargo ls", "",
    ] {
        assert!(!is_heavy(no), "{no}");
    }
}

#[test]
fn light_calls_of_heavy_programs_are_not_heavy() {
    for no in [
        "cargo --version", "cargo -V", "cargo fmt --all", "cargo +nightly fmt", "cargo metadata --format-version 1", "cargo tree", "cargo search serde",
        "cargo locate-project", "cargo pkgid", "cargo help build", "npm ls", "npm list --depth 0", "pnpm view react", "yarn info x", "npm outdated",
        "npm --version", "npm config get registry", "bun --version", "bun x prettier --check .", "bunx prettier -w .", "bunx eslint --version", "npx --version",
        "make -n", "make --dry-run all", "make -q", "make -j4 -n build", "node scripts/rebuild-icons.js", "node contest.js", "node src/index.js",
    ] {
        assert!(!is_heavy(no), "{no}");
    }
    for yes in ["cargo build", "cargo +nightly test", "cargo fmt && cargo test", "npm run build", "npm install", "bun x tsc", "bunx vite build", "npx tsc -p .", "make", "make -j4 all", "node scripts/build.js", "node node_modules/vite/bin/vite.js", "node run-tests/test.js"] {
        assert!(is_heavy(yes), "{yes}");
    }
}

#[test]
fn shell_keywords_do_not_hide_the_program() {
    for yes in ["for x in a b; do cargo test; done", "if cargo build; then echo ok; fi", "while ! cargo check; do sleep 1; done", "{ cargo test; }", "! cargo build", "until cargo test; do :; done", "if true; then cargo build; else echo no; fi"] {
        assert!(is_heavy(yes), "{yes}");
    }
    for no in ["for x in a b; do echo $x; done", "if true; then echo ok; fi", "for f in cargo npm; do ls; done"] {
        assert!(!is_heavy(no), "{no}");
    }
}

#[test]
fn the_slot_count_follows_cores_and_ram() {
    assert_eq!(slot_count(8, 16 * GIB, None), 2);
    assert_eq!(slot_count(2, 4 * GIB, None), 1);
    assert_eq!(slot_count(32, 16 * GIB, None), 2);
    assert_eq!(slot_count(8, 64 * GIB, None), 2);
    assert_eq!(slot_count(64, 256 * GIB, None), 16);
    assert_eq!(slot_count(8, 16 * GIB, Some("5")), 5);
    assert_eq!(slot_count(8, 16 * GIB, Some("0")), 2);
    assert_eq!(slot_count(8, 16 * GIB, Some("many")), 2);
    assert_eq!(build_jobs(8, 2), 4);
    assert_eq!(build_jobs(2, 4), 1);
}

#[test]
fn the_settings_override_beats_env_and_auto() {
    let machine = Machine { cores: 8, total: 16 * GIB, available: None };
    // Settings Some(n>0) wins over both the env and the auto formula (2 here).
    assert_eq!(slot_count_for(&machine, Some(7), Some("5")), 7);
    assert_eq!(slot_count_for(&machine, Some(100_000), None), 100_000, "no cap");
    // Unset or stored 0 falls through to the env, then to auto.
    assert_eq!(slot_count_for(&machine, None, Some("5")), 5);
    assert_eq!(slot_count_for(&machine, Some(0), Some("5")), 5);
    assert_eq!(slot_count_for(&machine, None, None), 2);
    assert_eq!(slot_count_for(&machine, Some(0), None), 2);
}

#[test]
fn vm_stat_and_meminfo_text_parse() {
    let vm = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free:                               10000.\nPages active:                            500000.\nPages inactive:                           20000.\nPages purgeable:                           5000.\n";
    assert_eq!(parse_vm_stat(vm), Some(35_000 * 16384));
    let more = format!("{vm}Pages speculative:                          3000.\nPages occupied by compressor:            90000.\n");
    assert_eq!(parse_vm_stat(&more), Some(38_000 * 16384), "speculative counts, the compressor does not");
    assert_eq!(parse_vm_stat("nonsense"), None);
    let info = "MemTotal:       16384000 kB\nMemFree:          100000 kB\nMemAvailable:    8192000 kB\n";
    assert_eq!(parse_meminfo_available(info), Some(8_192_000 * 1024));
    assert_eq!(parse_meminfo_total(info), Some(16_384_000 * 1024));
    assert_eq!(parse_meminfo_available("MemTotal: 1 kB"), None);
}

#[test]
fn a_process_trees_memory_adds_its_descendants_only() {
    let ps = "  1     0  100\n 10     1  200\n 11    10  300\n 12    11  400\n 20     1  900\n";
    assert_eq!(parse_tree_rss(ps, 10), 900 * 1024);
    assert_eq!(parse_tree_rss(ps, 12), 400 * 1024);
}

#[test]
fn low_memory_is_ten_percent_between_2_5_and_4_gb() {
    assert_eq!(low_threshold(32 * GIB), 32 * GIB / 100 * 10);
    assert_eq!(low_threshold(64 * GIB), 4 * GIB);
    assert_eq!(low_threshold(36 * GIB), 36 * GIB / 100 * 10);
    assert_eq!(low_threshold(16 * GIB), 5 * GIB / 2);
    assert_eq!(low_threshold(8 * GIB), 5 * GIB / 2);
    assert!(is_low(Some(2 * GIB), 16 * GIB));
    assert!(!is_low(Some(4 * GIB), 16 * GIB));
    assert!(!is_low(None, 16 * GIB));
}

#[test]
fn the_budget_is_sixty_percent_over_the_slots_unless_overridden() {
    assert_eq!(budget_bytes(16 * GIB, 2, None), 16 * GIB / 100 * 60 / 2);
    assert_eq!(budget_bytes(16 * GIB, 2, Some("3")), 3 * GIB);
    assert_eq!(budget_bytes(16 * GIB, 2, Some("-1")), 16 * GIB / 100 * 60 / 2);
    assert_eq!(over_budget_message(3 * GIB), "killed: over the memory budget (3.0 GB)");
}

#[test]
fn fan_out_holds_on_low_memory_or_a_full_busy_machine() {
    let m = |available| Machine { cores: 8, total: 16 * GIB, available };
    assert!(fan_out_hold(&m(Some(GIB)), 2, 0, 1), "low memory holds");
    assert!(!fan_out_hold(&m(Some(8 * GIB)), 2, 1, 5), "a free slot does not hold");
    assert!(!fan_out_hold(&m(Some(8 * GIB)), 2, 2, 3), "slots + 1 coders may code");
    assert!(fan_out_hold(&m(Some(8 * GIB)), 2, 2, 4), "all slots busy and too many coders");
    assert!(!fan_out_hold(&m(None), 2, 0, 9), "unknown memory never holds");
    assert!(!fan_out_hold(&m(Some(GIB)), 2, 0, 0), "no coder coding: nothing to hold, whatever memory reads");
    assert!(fan_out_hold(&m(Some(GIB)), 2, 0, 1), "low memory with a coder running holds");
}

fn held(a: Acquired) -> Permit {
    match a {
        Acquired::Held(p) => p,
        _ => panic!("expected a held slot"),
    }
}

fn pool(name: &str, count: usize) -> (SlotPool, std::path::PathBuf) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    // Unique per call, not just per process: tests run in parallel threads
    // of one process, and a recycled dir would let a stale lock file from a
    // panicked sibling read as busy.
    let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("koma-slots-{name}-{}-{unique}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    (SlotPool::new(dir.clone(), count), dir)
}

#[test]
fn two_holders_fill_the_pool_and_a_waiter_gets_a_freed_slot() {
    let (pool, dir) = pool("fill", 2);
    let a = pool.try_acquire(2).expect("first");
    let b = pool.try_acquire(2).expect("second");
    assert!(pool.try_acquire(2).is_none());
    assert_eq!(pool.busy(), 2);
    drop(a);
    assert_eq!(pool.busy(), 1);
    let c = held(pool.acquire(Duration::from_secs(5), || 2, || false));
    drop((b, c));
    assert_eq!(pool.busy(), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_waiter_runs_anyway_after_the_wait() {
    let (pool, dir) = pool("late", 1);
    let _held = pool.try_acquire(1).expect("held");
    assert!(matches!(pool.acquire(Duration::from_millis(10), || 1, || false), Acquired::TimedOut));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn raising_the_pool_hands_out_slots_beyond_the_old_count_live() {
    let (pool, dir) = pool("resize-up", 1);
    let a = pool.try_acquire(1).expect("first");
    assert!(pool.try_acquire(3).is_none(), "clamped to the old count");
    pool.resize(3);
    assert_eq!(pool.count(), 3);
    let b = pool.try_acquire(3).expect("new slot file created on demand");
    let c = pool.try_acquire(3).expect("third, beyond the old count");
    assert!(pool.try_acquire(3).is_none());
    assert_eq!(pool.busy(), 3);
    // Drop through Option take so the handles really close: `drop(a)` on a
    // moved Permit works too, but binding them as Option makes the intent
    // explicit and avoids any doubt that a rebind keeps the lock.
    drop(Some(a));
    drop(Some(b));
    drop(Some(c));
    assert_eq!(pool.busy(), 0, "all released permits free their slots");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn lowering_the_pool_keeps_in_flight_permits_and_stops_new_ones() {
    let (pool, dir) = pool("resize-down", 3);
    let a = pool.try_acquire(3).expect("first");
    let b = pool.try_acquire(3).expect("second");
    pool.resize(1);
    assert_eq!(pool.count(), 1);
    // The in-flight permit past the new count keeps its handle and still
    // counts as busy only within the probed range; new acquisitions stop.
    assert!(pool.try_acquire(3).is_none(), "no slot is handed out past the new count");
    pool.resize(0);
    assert_eq!(pool.count(), 1, "0 clamps to 1");
    drop((a, b));
    let c = pool.try_acquire(1).expect("the single slot again");
    drop(c);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn low_memory_allows_one_heavy_command_on_the_whole_machine() {
    let (pool, dir) = pool("low", 2);
    let first = pool.try_acquire(2).expect("first");
    assert!(pool.try_acquire(1).is_none(), "another is running");
    drop(first);
    let only = pool.try_acquire(1).expect("idle machine");
    assert!(pool.try_acquire(1).is_none());
    drop(only);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn a_command_over_its_memory_budget_is_killed() {
    if mem::tree_rss_bytes(std::process::id()).is_none() {
        eprintln!("skipped: this machine has neither /proc nor ps to measure process memory with");
        return;
    }
    // A budget of one byte: any real process tree is over it, and the first look is due after the interval.
    let (pool, dir) = pool("watch", 1);
    let permit = pool.try_acquire(1).expect("slot");
    let guard = Guard { permit, waited: Duration::ZERO, timed_out: false, unavailable: false, cores: 1, slots: 1, budget: 1 };
    // This process is the tree: no child is spawned, which would hold the other tests' lock files for a moment.
    let mut watch = guard.watch();
    assert_eq!(watch.over_budget(std::process::id()), None, "the first look is not due yet");
    std::thread::sleep(WATCH_EVERY + Duration::from_millis(100));
    let why = watch.over_budget(std::process::id());
    assert_eq!(why.as_deref(), Some("killed: over the memory budget (0.0 GB)"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_proc_stat_line_gives_its_parent_even_with_odd_command_names() {
    assert_eq!(mem::parse_stat_ppid("42 (a b) c) S 7 42 42 0 -1"), Some(7));
    assert_eq!(mem::parse_statm_resident("100 25 3 1 0 9 0"), Some(25));
    assert_eq!(mem::parse_stat_ppid("garbage"), None);
}

#[test]
fn resources_report_free_memory_to_a_tenth_of_a_gb_and_the_low_flag() {
    let plenty = Machine { cores: 8, total: 16 << 30, available: Some((3.15 * GB) as u64) };
    let r = resources_from(&plenty, 2, 1, 3, vec!["x".into()]);
    assert_eq!((r.slots, r.busy, r.waiting, r.low), (2, 1, 3, false));
    assert_eq!(r.mem_available_gb, 3.1);
    let tight = Machine { cores: 8, total: 16 << 30, available: Some(1 << 30) };
    assert!(resources_from(&tight, 2, 0, 0, Vec::new()).low);
    let unknown = Machine { cores: 8, total: 16 << 30, available: None };
    let r = resources_from(&unknown, 2, 0, 0, Vec::new());
    assert!((r.mem_available_gb, r.low) == (0.0, false));
}

#[test]
fn a_kill_is_kept_in_the_last_three_events_and_queued_once_for_the_chief() {
    take_kill_notes();
    for i in 0..4 {
        record_kill(&format!("cargo build --kill-test-{i}\nsecond line"), "killed: over the memory budget (1.0 GB)");
    }
    let events = resources().events;
    let ours: Vec<&String> = events.iter().filter(|e| e.contains("kill-test")).collect();
    assert!(events.len() <= 3 && !ours.is_empty());
    assert!(ours.iter().all(|e| !e.contains("second line")), "only the first line of the command");
    let notes = take_kill_notes();
    assert!(notes.iter().any(|n| n.contains("--kill-test-3") && n.contains("watchdog")), "{notes:?}");
    assert!(take_kill_notes().iter().all(|n| !n.contains("kill-test")), "taken once");
}

#[test]
fn a_waiter_stops_waiting_when_cancelled_and_a_lane_stop_is_counted() {
    let (pool, dir) = pool("cancel", 1);
    let _held = pool.try_acquire(1).expect("held");
    let polls = std::cell::Cell::new(0);
    let out = pool.acquire(Duration::from_secs(60), || 1, || {
        polls.set(polls.get() + 1);
        polls.get() > 2
    });
    assert!(matches!(out, Acquired::Cancelled));
    let before = lane_stops("cancel-test.work");
    cancel_lane("cancel-test.work");
    assert_eq!(lane_stops("cancel-test.work"), before + 1);
    assert_eq!(lane_stops("cancel-test-other.work"), 0);
    assert_eq!(lane_key("a", true), "a.chat");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_waiter_stops_when_its_working_directory_is_gone() {
    let gone = std::env::temp_dir().join(format!("koma-heavy-gone-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&gone);
    // `enter` asks the cancel check too: a gone directory cancels before any slot is looked at.
    assert!(enter(&gone, &|| false).is_err());
}

#[test]
fn an_unusable_lock_directory_means_no_limiter_not_a_busy_one() {
    let dir = std::env::temp_dir().join(format!("koma-slots-bad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::write(&dir, "a file where the directory should be").unwrap();
    let pool = SlotPool::new(dir.clone(), 2);
    assert!(matches!(pool.acquire(Duration::from_secs(60), || 2, || false), Acquired::Unavailable));
    let _ = std::fs::remove_file(dir);
}

#[test]
fn the_watchdog_does_nothing_without_a_budget() {
    let (pool, dir) = pool("nobudget", 1);
    let permit = pool.try_acquire(1).expect("slot");
    let guard = Guard { permit, waited: Duration::ZERO, timed_out: false, unavailable: false, cores: 1, slots: 1, budget: budget_bytes(0, 2, None) };
    assert_eq!(budget_bytes(0, 2, None), 0, "unknown RAM gives no budget");
    let mut watch = guard.watch();
    std::thread::sleep(WATCH_EVERY + Duration::from_millis(100));
    assert_eq!(watch.over_budget(std::process::id()), None);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn the_slot_records_its_command_group_and_clears_it_on_release() {
    let (pool, dir) = pool("record", 1);
    let permit = pool.try_acquire(1).expect("slot");
    permit.record_group(4242);
    let text = std::fs::read_to_string(dir.join("slot-0.lock")).unwrap();
    assert_eq!(super::slots::parse_record(&text).map(|r| r.0), Some(4242), "{text}");
    drop(permit);
    assert_eq!(std::fs::read_to_string(dir.join("slot-0.lock")).unwrap(), "");
    assert_eq!(super::slots::parse_record("1 5"), None, "group 1 is never signalled");
    assert_eq!(super::slots::parse_record("nonsense"), None);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn a_group_left_by_a_dead_holder_is_killed_when_its_slot_is_taken() {
    use std::os::unix::process::CommandExt;
    let (pool, dir) = pool("reap", 1);
    let mut child = std::process::Command::new("sleep").arg("60").process_group(0).spawn().expect("spawn");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("slot-0.lock"), format!("{} {now}\n", child.id())).unwrap();
    let permit = pool.try_acquire(1).expect("the lock is free");
    let status = child.wait().expect("wait");
    assert!(!status.success(), "the leftover group was killed: {status:?}");
    assert_eq!(std::fs::read_to_string(dir.join("slot-0.lock")).unwrap(), "", "the record is cleared");
    drop(permit);
    // A record of a group that is still ours is never signalled, and an old one is ignored.
    let mine = unsafe { libc::getpgrp() };
    std::fs::write(dir.join("slot-0.lock"), format!("{mine} {now}\n")).unwrap();
    pool.sweep();
    assert_eq!(std::fs::read_to_string(dir.join("slot-0.lock")).unwrap(), "");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn a_held_slot_is_not_swept() {
    use std::os::unix::process::CommandExt;
    let (pool, dir) = pool("noswept", 1);
    let permit = pool.try_acquire(1).expect("slot");
    let mut child = std::process::Command::new("sleep").arg("60").process_group(0).spawn().expect("spawn");
    permit.record_group(child.id());
    pool.sweep();
    assert!(child.try_wait().unwrap().is_none(), "the holder is alive: its command is left alone");
    let _ = child.kill();
    let _ = child.wait();
    drop(permit);
    let _ = std::fs::remove_dir_all(dir);
}

/// A fake `/proc`: `(pid, stat line, statm line)`; `None` leaves the file out.
fn fake_proc(name: &str, procs: &[(u32, Option<&str>, Option<&str>)]) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("koma-fakeproc-{name}-{}-{:08x}", std::process::id(), rand::random::<u32>()));
    std::fs::create_dir_all(&root).unwrap();
    for (pid, stat, statm) in procs {
        let d = root.join(pid.to_string());
        std::fs::create_dir_all(&d).unwrap();
        if let Some(s) = stat {
            std::fs::write(d.join("stat"), s).unwrap();
        }
        if let Some(s) = statm {
            std::fs::write(d.join("statm"), s).unwrap();
        }
    }
    root
}

#[test]
fn a_fake_proc_tree_sums_the_root_and_its_descendants() {
    // Page size 4 KB; resident pages are the second statm field.
    let root = fake_proc(
        "tree",
        &[
            (1, Some("1 (init) S 0 1 1 0"), Some("10 100 0 0 0 0 0")),
            (10, Some("10 (my cmd (x)) S 1 10 10 0"), Some("10 200 0 0 0 0 0")),
            (11, Some("11 (child) S 10 10 10 0"), Some("10 300 0 0 0 0 0")),
            (20, Some("20 (other) S 1 20 20 0"), Some("10 900 0 0 0 0 0")),
        ],
    );
    std::fs::create_dir_all(root.join("self")).unwrap();
    std::fs::write(root.join("cpuinfo"), "x").unwrap();
    let rows = mem::proc_rows_for_test(&root, 4).unwrap();
    assert_eq!(rows.len(), 4, "self and cpuinfo are not pids");
    assert_eq!(mem::proc_tree_in_for_test(&root, 4, 20, 10), Some((200 + 300) * 4 * 1024), "comm with spaces and ')' still parses");
    assert_eq!(mem::proc_tree_in_for_test(&root, 4, 20, 11), Some(300 * 4 * 1024));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_pid_without_statm_counts_zero_and_one_without_stat_is_skipped() {
    let root = fake_proc(
        "gaps",
        &[
            (5, Some("5 (me) S 1 5 5 0"), Some("1 50 0")),
            (6, Some("6 (nostatm) S 5 5 5 0"), None),
            (7, None, Some("1 999 0")),
            (8, Some("8 (garbled) S 5"), Some("nonsense")),
        ],
    );
    let rows = mem::proc_rows_for_test(&root, 4).unwrap();
    let pids: Vec<u32> = { let mut p: Vec<u32> = rows.iter().map(|r| r.0).collect(); p.sort(); p };
    assert_eq!(pids, vec![5, 6, 8], "pid 7 has no stat");
    assert_eq!(mem::proc_tree_in_for_test(&root, 4, 5, 5), Some(50 * 4 * 1024), "missing and garbled statm are zero");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_proc_without_this_process_is_not_trusted() {
    let hidden = fake_proc("hidden", &[(10, Some("10 (a) S 1 10 10 0"), Some("1 5 0"))]);
    assert_eq!(mem::proc_tree_in_for_test(&hidden, 4, 4242, 10), None, "hidepid-style table without us falls back to ps");
    assert_eq!(mem::proc_tree_in_for_test(&hidden.join("nope"), 4, 10, 10), None, "no directory");
    let _ = std::fs::remove_dir_all(&hidden);
}

#[test]
fn a_parent_cycle_in_the_process_table_ends() {
    let ps = " 10 11 100\n 11 10 200\n 12 12 400\n";
    assert_eq!(parse_tree_rss(ps, 10), 300 * 1024);
    assert_eq!(parse_tree_rss(ps, 12), 400 * 1024, "pid == ppid is its own tree only");
    assert_eq!(parse_tree_rss("garbage\n 1 2\n x y z\n 10 1 7\n", 10), 7 * 1024, "malformed rows are skipped");
    assert_eq!(parse_tree_rss("", 10), 0);
}

#[test]
fn meminfo_edge_cases_never_panic_or_overflow() {
    assert_eq!(parse_meminfo_available("MemAvailable:\t 2048 kB\r\nMemTotal: 1 kB\r\n"), Some(2048 * 1024), "tabs and CRLF");
    assert_eq!(parse_meminfo_available("MemAvailable: 2048"), Some(2048 * 1024), "no unit is read as kB");
    assert_eq!(parse_meminfo_available(&format!("MemAvailable: {} kB", u64::MAX)), None, "kB * 1024 overflows");
    assert_eq!(parse_meminfo_available("MemAvailable: lots kB"), None);
    assert_eq!(parse_meminfo_total(""), None);
}

#[test]
fn vm_stat_edge_cases() {
    let intel = "Mach Virtual Memory Statistics: (page size of 4096 bytes)\nPages free:   100.\nPages inactive:   50.\n";
    assert_eq!(parse_vm_stat(intel), Some(150 * 4096));
    assert_eq!(parse_vm_stat("Mach Virtual Memory Statistics: (page size of 4096 bytes)\nPages free: 0.\n"), None, "nothing free reads as unknown");
    assert_eq!(parse_vm_stat("Mach Virtual Memory Statistics: (page size of abc bytes)\nPages free: 5.\n"), None);
}

#[test]
fn slot_records_ignore_garbage_and_the_init_group() {
    use super::slots::parse_record;
    assert_eq!(parse_record("123 456"), Some((123, 456)));
    assert_eq!(parse_record("1 456"), None, "pgid 1 is never signalled");
    assert_eq!(parse_record("0 456"), None);
    assert_eq!(parse_record("-5 456"), None);
    assert_eq!(parse_record("123"), None);
    assert_eq!(parse_record("abc def"), None);
    assert_eq!(parse_record("99999999999999999999 1"), None, "overflow");
    assert_eq!(parse_record(""), None);
}

#[test]
fn the_low_memory_boundaries_are_exact() {
    let total = 16 * GIB;
    let edge = low_threshold(total);
    assert_eq!(edge, 5 * GIB / 2);
    assert!(is_low(Some(edge - 1), total));
    assert!(!is_low(Some(edge), total), "exactly 2.5 GB is not low");
    let big = 64 * GIB;
    assert!(is_low(Some(4 * GIB - 1), big));
    assert!(!is_low(Some(4 * GIB), big), "exactly 4 GB is not low");
    assert!(!is_low(Some(0), 0), "an unknown total is never low");
}

/// Windows has no `ps`: the memory watchdog stays off there, and this documents it.
#[cfg(windows)]
#[test]
fn windows_has_no_memory_reading_and_never_panics() {
    let m = Machine::probe();
    assert!(m.cores >= 1);
    assert_eq!(m.total, 0);
    assert_eq!(m.available, None);
    assert_eq!(mem::tree_rss_bytes(std::process::id()), None);
}
