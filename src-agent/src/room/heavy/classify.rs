//! Which shell commands are heavy: the ones that build or test and so use many cores and much memory.

/// Programs that are heavy whatever they are asked to do.
const ALWAYS: &[&str] = &[
    "cargo", "rustc", "bun", "bunx", "npm", "pnpm", "yarn", "npx", "gradle", "gradlew", "mvn", "make", "cmake", "xcodebuild", "pytest", "tsc", "vitest", "jest",
];
/// Programs heavy only for these subcommands.
const BY_SUBCOMMAND: &[(&str, &[&str])] = &[("go", &["build", "test", "install", "vet", "run"]), ("swift", &["build", "test", "run"])];
/// `node` is heavy when it runs one of these (a build or test script).
const NODE_SCRIPTS: &[&str] = &["build", "test", "vite", "webpack", "tsc", "jest", "vitest", "esbuild", "rollup", "next"];
/// Shell keywords that open a command: the program is the word after them.
const KEYWORDS: &[&str] = &["for", "do", "done", "if", "then", "else", "elif", "fi", "while", "until", "case", "esac", "{", "}", "!"];
/// `cargo` subcommands that only read or print.
const CARGO_LIGHT: &[&str] = &["fmt", "metadata", "tree", "search", "locate-project", "pkgid", "help", "version", "--version", "-V", "--help", "-h"];
/// Package manager subcommands that only read or print.
const PM_LIGHT: &[&str] = &["ls", "list", "view", "info", "outdated", "config", "--version", "-v", "-V", "help", "--help"];
/// Programs a runner (`npx`, `bunx`, `bun x`) starts that are light: formatters.
const RUNNER_LIGHT: &[&str] = &["prettier", "biome", "dprint"];
/// Words that wrap another command: the program is the word after them.
const WRAPPERS: &[&str] = &["env", "sudo", "nice", "time", "command", "exec", "nohup", "xargs", "caffeinate", "stdbuf", "ionice"];
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh"];

/// Whether `command` (a shell line) runs a heavy program anywhere in it.
pub fn is_heavy(command: &str) -> bool {
    segments(command).iter().any(|words| segment_is_heavy(words))
}

fn segment_is_heavy(words: &[String]) -> bool {
    let mut i = 0;
    let mut wrapped = false;
    while i < words.len() {
        let word = words[i].as_str();
        // After a wrapper, its own flags and numbers (`nice -n 10`, `timeout 30`) are not the program.
        let wrapper_arg = wrapped && (word.starts_with('-') || word.chars().all(|c| c.is_ascii_digit()));
        if is_assignment(word) || wrapper_arg || KEYWORDS.contains(&word) {
            i += 1;
            continue;
        }
        let prog = base(word);
        if WRAPPERS.contains(&prog) || prog == "timeout" {
            wrapped = true;
            i += 1;
            continue;
        }
        if SHELLS.contains(&prog) {
            // `sh -c "cargo test"`: look inside the script.
            let script = words[i + 1..].iter().position(|w| w == "-c" || (w.starts_with('-') && w.ends_with('c') && !w.starts_with("--")));
            return script.and_then(|p| words.get(i + 2 + p)).is_some_and(|s| is_heavy(s));
        }
        return program_is_heavy(prog, &words[i + 1..]);
    }
    false
}

fn program_is_heavy(prog: &str, args: &[String]) -> bool {
    let prog = prog.strip_suffix(".exe").unwrap_or(prog);
    if ALWAYS.contains(&prog) {
        return !is_light(prog, args);
    }
    if let Some((_, subs)) = BY_SUBCOMMAND.iter().find(|(p, _)| *p == prog) {
        return args.iter().find(|a| !a.starts_with('-')).is_some_and(|a| subs.contains(&a.as_str()));
    }
    if prog == "node" {
        return args.iter().any(|a| !a.starts_with('-') && a.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| NODE_SCRIPTS.contains(&w)));
    }
    false
}

/// Whether a call of a heavy program only reads or prints (a version, a listing, a formatter, a dry run).
fn is_light(prog: &str, args: &[String]) -> bool {
    let first = |skip_plus: bool| args.iter().find(|a| !(skip_plus && a.starts_with('+'))).map(String::as_str);
    match prog {
        "cargo" => first(true).is_some_and(|a| CARGO_LIGHT.contains(&a)),
        "npm" | "pnpm" | "yarn" => first(false).is_some_and(|a| PM_LIGHT.contains(&a)),
        "npx" | "bunx" => runner_is_light(args),
        "bun" => match first(false) {
            Some("--version" | "-v" | "-V" | "--help" | "help") => true,
            Some("x") => runner_is_light(&args[1..]),
            _ => false,
        },
        "make" => args.iter().any(|a| matches!(a.as_str(), "--dry-run" | "--just-print" | "--recon" | "--question") || is_cluster(a, "nq")),
        _ => false,
    }
}

/// A short-flag cluster (`-n`, `-kn`) that holds one of `wanted`.
fn is_cluster(arg: &str, wanted: &str) -> bool {
    let Some(flags) = arg.strip_prefix('-').filter(|f| !f.starts_with('-') && !f.is_empty()) else { return false };
    flags.chars().all(|c| "nqkBsiwe".contains(c)) && flags.chars().any(|c| wanted.contains(c))
}

/// Whether what `npx`/`bunx` is asked to start is a formatter, or is only asked its version.
fn runner_is_light(args: &[String]) -> bool {
    let Some(i) = args.iter().position(|a| !a.starts_with('-') || a == "--version" || a == "-v") else { return false };
    if matches!(args[i].as_str(), "--version" | "-v") {
        return true;
    }
    let tool = base(&args[i]);
    RUNNER_LIGHT.contains(&tool) || args[i + 1..].iter().any(|a| a == "--version" || a == "-v" || a == "-V")
}

fn is_assignment(word: &str) -> bool {
    match word.split_once('=') {
        Some((name, _)) => !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !name.starts_with(|c: char| c.is_ascii_digit()),
        None => false,
    }
}

/// The program name of a word: its last path part.
fn base(word: &str) -> &str {
    word.rsplit(['/', '\\']).next().unwrap_or(word)
}

/// Split a command line into segments (at `;`, `&`, `|`, parentheses, backticks and newlines outside
/// quotes), each a list of words with quotes and backslashes resolved.
fn segments(command: &str) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();
    let flush_word = |cur: &mut String, started: &mut bool, words: &mut Vec<String>| {
        if *started {
            words.push(std::mem::take(cur));
            *started = false;
        }
    };
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('"') if c == '\\' => {
                if let Some(n) = chars.next_if(|n| matches!(n, '"' | '\\' | '$' | '`')) {
                    cur.push(n);
                } else {
                    cur.push(c);
                }
            }
            Some(_) => cur.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                started = true;
            }
            None if c == '\\' => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    started = true;
                }
            }
            None if c.is_whitespace() && c != '\n' => flush_word(&mut cur, &mut started, &mut words),
            None if matches!(c, ';' | '&' | '|' | '(' | ')' | '`' | '\n') => {
                flush_word(&mut cur, &mut started, &mut words);
                if !words.is_empty() {
                    out.push(std::mem::take(&mut words));
                }
            }
            None => {
                cur.push(c);
                started = true;
            }
        }
    }
    flush_word(&mut cur, &mut started, &mut words);
    if !words.is_empty() {
        out.push(words);
    }
    out
}
