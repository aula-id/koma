//! What the machine has: cores, RAM, the memory free right now, and a process tree's resident size.
//! No system-info crate: macOS answers to `sysctl` and `vm_stat`, Linux to `/proc`, and `ps` gives
//! the process table on both. Anything unreadable is `None`, and unknown never limits.

/// The machine's size and, when it can be read, its free memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Machine {
    pub cores: usize,
    /// Physical memory in bytes. Zero when unknown.
    pub total: u64,
    /// Memory a new process could use, in bytes.
    pub available: Option<u64>,
}

impl Machine {
    pub fn probe() -> Machine {
        Machine { cores: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1), total: total_ram().unwrap_or(0), available: available_ram() }
    }
}

/// Free + inactive + speculative + purgeable memory, in bytes, from `vm_stat` text. Pages held by the
/// compressor are left out: they are not free to hand out.
pub fn parse_vm_stat(text: &str) -> Option<u64> {
    let first = text.lines().next()?;
    let page: u64 = first.split("page size of").nth(1)?.split_whitespace().next()?.parse().ok()?;
    let pages = |name: &str| -> u64 {
        text.lines()
            .find_map(|l| l.strip_prefix(name))
            .and_then(|rest| rest.trim_start_matches(':').trim().trim_end_matches('.').parse().ok())
            .unwrap_or(0)
    };
    let total = pages("Pages free") + pages("Pages inactive") + pages("Pages speculative") + pages("Pages purgeable");
    (total > 0).then_some(total * page)
}

/// A `Name:  123 kB` line of `/proc/meminfo`, in bytes.
fn meminfo_field(text: &str, name: &str) -> Option<u64> {
    let rest = text.lines().find_map(|l| l.strip_prefix(name))?.trim_start_matches(':').trim();
    let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
    Some(kb * 1024)
}

/// `MemAvailable` from `/proc/meminfo` text, in bytes.
pub fn parse_meminfo_available(text: &str) -> Option<u64> {
    meminfo_field(text, "MemAvailable")
}

/// `MemTotal` from `/proc/meminfo` text, in bytes.
pub fn parse_meminfo_total(text: &str) -> Option<u64> {
    meminfo_field(text, "MemTotal")
}

fn output_of(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Run the first of `programs` that works: a GUI-launched daemon has a bare `PATH`, so the system
/// tools are named by absolute path first and by name after.
fn output_of_any(programs: &[&str], args: &[&str]) -> Option<String> {
    programs.iter().find_map(|p| output_of(p, args))
}

fn total_ram() -> Option<u64> {
    if cfg!(target_os = "macos") {
        return output_of_any(&["/usr/sbin/sysctl", "sysctl"], &["-n", "hw.memsize"])?.trim().parse().ok();
    }
    if cfg!(target_os = "linux") {
        return parse_meminfo_total(&std::fs::read_to_string("/proc/meminfo").ok()?);
    }
    None
}

fn available_ram() -> Option<u64> {
    if cfg!(target_os = "macos") {
        return parse_vm_stat(&output_of_any(&["/usr/bin/vm_stat", "vm_stat"], &[])?);
    }
    if cfg!(target_os = "linux") {
        return parse_meminfo_available(&std::fs::read_to_string("/proc/meminfo").ok()?);
    }
    None
}

/// The resident bytes of `root` and all its descendants, from `ps -axo pid=,ppid=,rss=` text.
pub fn parse_tree_rss(ps: &str, root: u32) -> u64 {
    let rows: Vec<(u32, u32, u64)> = ps
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            Some((f.next()?.parse().ok()?, f.next()?.parse().ok()?, f.next()?.parse().ok()?))
        })
        .collect();
    let mut tree = vec![root];
    let mut i = 0;
    while i < tree.len() {
        let pid = tree[i];
        for (p, parent, _) in &rows {
            if *parent == pid && !tree.contains(p) {
                tree.push(*p);
            }
        }
        i += 1;
    }
    let kb: u64 = rows.iter().filter(|(p, _, _)| tree.contains(p)).map(|(_, _, rss)| rss).sum();
    kb * 1024
}

/// The resident bytes of a process tree now. `None` where `ps` cannot say.
pub fn tree_rss_bytes(root: u32) -> Option<u64> {
    if !cfg!(unix) {
        return None;
    }
    Some(parse_tree_rss(&output_of_any(&["/bin/ps", "/usr/bin/ps", "ps"], &["-axo", "pid=,ppid=,rss="])?, root))
}
