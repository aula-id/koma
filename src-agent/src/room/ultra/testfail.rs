//! Reading a test run: was the command itself broken, or the code?
//!
//! A run that fails for the test setup (a usage error before anything ran, a missing program, the
//! same failure again on code that did not change, a run of zero tests) says nothing about the
//! coder's work. These checks are deliberately narrow: when a run is not clearly broken it is read as
//! a code failure, as it always was.

use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// How many characters of a test failure the chief is shown.
pub const EXCERPT_MAX: usize = 500;

/// Every test count the output states: cargo's `running N tests`, bun's `N pass`, pytest's
/// `N passed`, `no tests ran` and `collected 0 items`.
fn counts(output: &str) -> Vec<u64> {
    let mut found = Vec::new();
    let number = |text: &str| text.parse::<u64>().ok();
    let passed = Regex::new(r"\b(\d+) passed\b").ok();
    for line in output.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("running ") {
            if let Some(n) = rest.strip_suffix(" tests").or_else(|| rest.strip_suffix(" test")).and_then(number) {
                found.push(n);
            }
        } else if let Some(n) = t.strip_suffix(" pass").and_then(number) {
            found.push(n);
        } else if t.contains("no tests ran") || t.contains("collected 0 items") {
            found.push(0);
        } else if let Some(m) = passed.as_ref().and_then(|re| re.captures(t)).and_then(|c| c.get(1)).and_then(|m| number(m.as_str())) {
            found.push(m);
        }
    }
    found
}

/// The run states a test count and every count is zero: nothing was tested. A run that states no
/// count at all is not told apart from a real one.
pub fn zero_tests(output: &str) -> bool {
    let found = counts(output);
    !found.is_empty() && found.iter().all(|n| *n == 0)
}

/// Why the command itself is broken, when its output shows it never got to run tests.
pub fn setup_problem(exit_code: Option<i64>, output: &str) -> Option<String> {
    if counts(output).iter().any(|n| *n > 0) {
        return None;
    }
    if exit_code == Some(127) || output.contains("command not found") || output.contains("is not recognized as an internal or external command") {
        return Some("the test command, or a program it calls, was not found".to_string());
    }
    const USAGE: [&str; 5] = ["error: unexpected argument", "error: no such command", "error: unrecognized subcommand", "error: Found argument", "error: unknown option"];
    USAGE.iter().find(|m| output.contains(**m)).map(|m| format!("the test command was refused before it ran anything ({m})"))
}

/// A fingerprint of a failing run on one task head: the same when the head, the integration head it
/// was merged onto and the output (minus its numbers: timings, counts) are the same.
pub fn signature(head: &str, onto: &str, output: &str) -> String {
    let stripped: String = output.chars().filter(|c| !c.is_ascii_digit()).collect();
    let digest = Sha256::digest(stripped.as_bytes());
    format!("{head}|{onto}|{:x}", digest).chars().take(160).collect()
}

/// A short excerpt, biased to the end of the text: a run's failure is at its end.
pub fn excerpt(text: &str) -> String {
    let t = text.trim();
    let chars: Vec<char> = t.chars().collect();
    if chars.len() <= EXCERPT_MAX {
        return t.to_string();
    }
    let head: String = chars[..120].iter().collect();
    let tail: String = chars[chars.len() - (EXCERPT_MAX - 125)..].iter().collect();
    format!("{head} ... {tail}")
}

/// What a finished baseline run says to the chief, or `None` when the command is sound.
pub fn baseline_problem(ran: &Value) -> Option<String> {
    if ran.get("skipped").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    let output = ran.get("output").and_then(Value::as_str).unwrap_or("");
    let code = ran.get("exit_code").and_then(Value::as_i64);
    let timed_out = ran.get("timed_out").and_then(Value::as_bool).unwrap_or(false);
    if let Some(why) = ran.get("killed").and_then(Value::as_str) {
        return Some(format!("it was {why}"));
    }
    if timed_out {
        return Some(format!("it timed out: {}", excerpt(output)));
    }
    if code != Some(0) {
        let how = code.map_or("ended abnormally".to_string(), |c| format!("exited {c}"));
        return Some(format!("it {how}: {}", excerpt(output)));
    }
    zero_tests(output).then(|| format!("it ran 0 tests: {}", excerpt(output)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn zero_tests_is_read_from_cargo_bun_and_pytest() {
        let cargo0 = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed\n\nrunning 0 tests\n\ntest result: ok. 0 passed";
        assert!(zero_tests(cargo0));
        let cargo_some = "running 0 tests\n\nrunning 12 tests\ntest result: ok. 12 passed; 0 failed";
        assert!(!zero_tests(cargo_some), "one binary ran tests");
        assert!(zero_tests("bun test v1.1\n\n 0 pass\n 0 fail\nRan 0 tests across 0 files."));
        assert!(!zero_tests(" 5 pass\n 0 fail"));
        assert!(zero_tests("============ no tests ran in 0.01s ============"));
        assert!(!zero_tests("== 4 passed in 0.31s =="));
        assert!(!zero_tests("all good, nothing numeric here"), "unsure is never broken");
        assert!(!zero_tests(""));
    }

    #[test]
    fn a_usage_error_or_a_missing_program_is_a_setup_problem() {
        assert!(setup_problem(Some(101), "error: unexpected argument '--nope' found").is_some());
        assert!(setup_problem(Some(101), "error: no such command: `tset`").is_some());
        assert!(setup_problem(Some(127), "sh: foo: command not found").is_some());
        assert!(setup_problem(Some(127), "").is_some());
        assert!(setup_problem(Some(101), "test a ... FAILED\nassertion failed").is_none());
        // Tests ran, so whatever else the output says, the code was exercised.
        assert!(setup_problem(Some(1), "running 3 tests\nerror: unexpected argument").is_none());
    }

    #[test]
    fn the_signature_ignores_numbers_but_not_the_head() {
        let a = signature("h1", "o1", "failed in 0.12s at line 40");
        assert_eq!(a, signature("h1", "o1", "failed in 0.99s at line 41"));
        assert_ne!(a, signature("h2", "o1", "failed in 0.12s at line 40"));
        assert_ne!(a, signature("h1", "o1", "another failure"));
    }

    #[test]
    fn an_excerpt_is_at_most_500_chars_and_keeps_the_end() {
        let long = format!("{}THE END", "x".repeat(3000));
        let e = excerpt(&long);
        assert!(e.chars().count() <= EXCERPT_MAX, "{}", e.chars().count());
        assert!(e.ends_with("THE END"));
        assert_eq!(excerpt("short"), "short");
    }

    #[test]
    fn the_baseline_names_a_failing_or_empty_run_and_passes_a_sound_one() {
        assert!(baseline_problem(&json!({ "exit_code": 0, "output": "running 4 tests\n4 passed" })).is_none());
        assert!(baseline_problem(&json!({ "exit_code": 2, "output": "error: unexpected argument" })).unwrap().contains("exited 2"));
        assert!(baseline_problem(&json!({ "exit_code": 0, "output": "running 0 tests" })).unwrap().contains("0 tests"));
        assert!(baseline_problem(&json!({ "exit_code": 0, "timed_out": true, "output": "" })).unwrap().contains("timed out"));
        assert!(baseline_problem(&json!({ "skipped": true, "exit_code": 0, "output": "no test command" })).is_none());
    }
}
