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
    let dir = std::env::temp_dir().join(format!("koma-slots-{name}-{}", std::process::id()));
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
