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
fn low_memory_is_the_larger_of_2_5_gb_and_15_percent() {
    assert_eq!(low_threshold(32 * GIB), 32 * GIB / 100 * 15);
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
    assert!(fan_out_hold(&m(Some(GIB)), 2, 0, 0), "low memory holds");
    assert!(!fan_out_hold(&m(Some(8 * GIB)), 2, 1, 5), "a free slot does not hold");
    assert!(!fan_out_hold(&m(Some(8 * GIB)), 2, 2, 3), "slots + 1 coders may code");
    assert!(fan_out_hold(&m(Some(8 * GIB)), 2, 2, 4), "all slots busy and too many coders");
    assert!(!fan_out_hold(&m(None), 2, 0, 9), "unknown memory never holds");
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
    let (c, timed_out) = pool.acquire(Duration::from_secs(5), || 2);
    assert!(!timed_out);
    drop((b, c));
    assert_eq!(pool.busy(), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_waiter_runs_anyway_after_the_wait() {
    let (pool, dir) = pool("late", 1);
    let _held = pool.try_acquire(1).expect("held");
    let (_permit, timed_out) = pool.acquire(Duration::from_millis(10), || 1);
    assert!(timed_out);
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
    // A budget of one byte: any real process tree is over it, and the first look is due after the interval.
    let (pool, dir) = pool("watch", 1);
    let permit = pool.try_acquire(1).expect("slot");
    let guard = Guard { _permit: permit, waited: Duration::ZERO, timed_out: false, cores: 1, slots: 1, budget: 1 };
    // This process is the tree: no child is spawned, which would hold the other tests' lock files for a moment.
    let mut watch = guard.watch();
    assert_eq!(watch.over_budget(std::process::id()), None, "the first look is not due yet");
    std::thread::sleep(WATCH_EVERY + Duration::from_millis(100));
    let why = watch.over_budget(std::process::id());
    assert_eq!(why.as_deref(), Some("killed: over the memory budget (0.0 GB)"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn resources_report_free_memory_to_a_tenth_of_a_gb_and_the_low_flag() {
    let plenty = Machine { cores: 8, total: 16 << 30, available: Some((3.14 * GB) as u64) };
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
