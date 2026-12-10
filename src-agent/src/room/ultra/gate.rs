//! The test gate, the merge queue and the conflict hand-back (design §8.2 steps 5-6, §8.5).
//!
//! A task that passed review waits in `review_passed`. One task at a time holds the **test lease**
//! (`testing`): the daemon builds a candidate (the task merged onto the integration head) in the
//! one test worktree, runs the project's tests on it (the oracle no model can fake), and a
//! `code-tester` judges coverage and may add tests. The tester's additions are committed in the
//! author's still-held worktree and the candidate is rebuilt and tested once more. A task that
//! passes is `merge_ready` and joins the serial queue; the queue fast-forwards the integration
//! ref only for a candidate that was tested on the head it is about to move. A candidate built
//! on a head that has since moved is rebuilt and tested again (`retest_on_move`).
//!
//! Everything here is read from the database and the journal, so the same state always gives the
//! same Effects. The test run is journaled as `RunTests` but executes on the room's test runner,
//! outside the git queue and the repo lock.

use std::collections::HashSet;

use rusqlite::Connection;
use serde_json::{json, Value};

use super::stepper::{must_fix_of, new_assignment, rework, start, task_note, Cause, StepCtx, ROOM};
use super::store::{self, phase, Task};
use super::{code_key, latest_code, room_of, task_env, test_key, test_record_key, tests_of, testfail, Cfg, R};
use crate::room::git::testrun;
use crate::room::git::{journal, GitEnv, GitKind, GitOp};
use crate::room::types::{AssignmentKind, AssignmentStatus, Outcome};
use crate::room::work::{Audience, Effect};

/// How many times an infrastructure step (a candidate build, a test run, a commit) may fail before the task blocks.
const INFRA_TRIES: usize = 2;
/// How many tester runs may end without a report before the task blocks.
const TESTER_TRIES: usize = 3;
/// The journal id prefix of the baseline run: the test command on the integration head before any task.
pub const BASELINE: &str = "tests:base:";
/// The meta key that marks a task whose candidate was rebuilt because the integration head moved.
fn retest_key(task: &str) -> String {
    format!("retest:{task}")
}

/// A block flag: it rides in the turn the blocked task wakes the chief for, and starts none itself.
fn flag(avatar: &str, note: String) -> Effect {
    Effect::Flag { avatar: avatar.to_string(), severity: super::stepper::BLOCK_FLAG.to_string(), note }
}

fn visible(c: &StepCtx<'_>, nonce: String, text: String) -> Effect {
    Effect::Visible { author: "chief".to_string(), text, nonce, work_id: c.work.id.clone(), audience: Audience::Team }
}

/// The head of repo `repo`'s integration branch, as the room last recorded it.
pub fn int_head(conn: &Connection, repo: &str) -> Option<String> {
    store::repo_get(conn, repo, store::RepoCol::IntHead)
}

/// The newest journal row whose id is `<prefix><number>[...]`, with its number.
fn latest_row(conn: &Connection, prefix: &str) -> R<Option<(usize, journal::Row)>> {
    let rows = journal::with_prefix(conn, prefix)?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let n = r.op.op_id[prefix.len()..].split(':').next()?.parse::<usize>().ok()?;
            Some((n, r))
        })
        .max_by_key(|(n, _)| *n))
}

fn result_of(row: &journal::Row) -> Value {
    row.result.as_deref().and_then(|t| serde_json::from_str(t).ok()).unwrap_or(Value::Null)
}

fn failed(conn: &Connection, prefix: &str) -> usize {
    journal::count(conn, prefix, journal::FAILED)
}

fn block(c: &StepCtx<'_>, t: &Task, who: &str, why: String) -> R<Vec<Effect>> {
    block_as(c, t, store::BlockCause::Other, who, why)
}

fn block_as(c: &StepCtx<'_>, t: &Task, cause: store::BlockCause, who: &str, why: String) -> R<Vec<Effect>> {
    store::block_for(c.conn, &t.id, &why, cause)?;
    store::queue_remove(c.conn, &t.id)?;
    Ok(vec![flag(who, why)])
}

fn author_worktree(c: &StepCtx<'_>, env: &GitEnv, t: &Task) -> String {
    env.lane_worktree_name(&c.registry.alias_of(t.owner.as_deref().unwrap_or("")))
}

/// One pass of the gate: the leased task's pipeline, conflicts, the merge queue, then the next lease.
pub fn step(c: &StepCtx<'_>, cfg: &Cfg, used: &mut HashSet<String>) -> R<Vec<Effect>> {
    let mut fx = Vec::new();
    let holds = super::user::Holds::load(c.conn)?;
    for t in store::tasks_of(c.conn, &c.work.id)? {
        // A task the user holds is left exactly as it is.
        if holds.has(&t.id) {
            continue;
        }
        match t.phase.as_str() {
            phase::TESTING => fx.extend(testing(c, &t, cfg, used)?),
            phase::CONFLICT => fx.extend(conflict(c, &t)?),
            _ => {}
        }
    }
    fx.extend(merge_queue(c, &holds)?);
    fx.extend(baseline(c, cfg)?);
    fx.extend(grant(c, &holds)?);
    Ok(fx)
}

// ---- the baseline ----

/// The test command, run once on each repo's unchanged integration head before any task is tested, so a
/// command that is broken on its own is found before a coder is blamed for it. It uses the test worktree,
/// so it runs only while no task holds the lease, and a task waits for it (`grant`). Coding does not wait.
fn baseline(c: &StepCtx<'_>, cfg: &Cfg) -> R<Vec<Effect>> {
    let tasks = store::tasks_of(c.conn, &c.work.id)?;
    let repos: std::collections::BTreeSet<&str> = tasks.iter().map(|t| t.repo.as_str()).collect();
    let mut fx = Vec::new();
    for repo in repos {
        let command = store::repo_get(c.conn, repo, store::RepoCol::TestCommand).unwrap_or_default();
        let Some(head) = int_head(c.conn, repo).filter(|_| !command.trim().is_empty()) else { continue };
        // Once per repo, and only while the head is the one the goal started on.
        if tasks.iter().any(|t| t.repo == repo && matches!(t.phase.as_str(), phase::TESTING | phase::MERGING | phase::INTEGRATED)) || !journal::with_prefix(c.conn, &format!("{BASELINE}{repo}:"))?.is_empty() {
            continue;
        }
        let Some(worktree) = room_of(c.conn).and_then(|room| room.env(repo).map(|e| e.test_worktree_name())) else { continue };
        let op = GitOp {
            op_id: format!("{BASELINE}{repo}:{head}"),
            kind: GitKind::RunTests,
            args: json!({ "task": "", "candidate": head, "name": worktree, "command": command, "timeout_s": cfg.timeout_s, "baseline": true }),
        }
        .in_repo(repo);
        journal::insert_intent(c.conn, &op)?;
        fx.push(Effect::Git(op));
    }
    Ok(fx)
}

/// A finished baseline run: the chief is told when the command is broken on the unchanged code.
pub fn baseline_done(ran: &Value) -> Vec<Effect> {
    match testfail::baseline_problem(ran) {
        Some(problem) => vec![Effect::Flag {
            avatar: ROOM.to_string(),
            severity: "warn".to_string(),
            note: format!("the test command is broken on the unchanged code: {problem}. Nobody has changed anything yet, so this is not the coders' doing: find out how the tests are run (put_plan again with a corrected test_command), before tasks are tested."),
        }],
        None => Vec::new(),
    }
}

// ---- the lease ----

/// The next approved task takes the test lease, FIFO, when nobody holds it.
fn grant(c: &StepCtx<'_>, holds: &super::user::Holds) -> R<Vec<Effect>> {
    let tasks = store::tasks_of(c.conn, &c.work.id)?;
    let repos: std::collections::BTreeSet<&str> = tasks.iter().map(|t| t.repo.as_str()).collect();
    let mut fx = Vec::new();
    // One lease per repo: the repos share no worktree, ref or lock.
    for repo in repos {
        if tasks.iter().any(|t| t.repo == repo && t.phase == phase::TESTING) {
            continue;
        }
        // The baseline run holds the test worktree until it is done.
        if journal::with_prefix(c.conn, &format!("{BASELINE}{repo}:"))?.iter().any(|r| r.state == journal::INTENT) {
            continue;
        }
        let Some(next) = tasks.iter().filter(|t| t.repo == repo && t.phase == phase::REVIEW_PASSED && !holds.has(&t.id)).min_by_key(|t| (t.updated, t.seq)) else { continue };
        let Some(onto) = int_head(c.conn, repo) else { continue };
        let env = task_env(c.conn, next).ok_or("no repository")?;
        store::set_phase(c.conn, &next.id, phase::TESTING)?;
        fx.extend(emit_candidate(c, &env, next, &onto)?);
    }
    Ok(fx)
}

fn emit_candidate(c: &StepCtx<'_>, env: &GitEnv, t: &Task, onto: &str) -> R<Vec<Effect>> {
    let k = journal::with_prefix(c.conn, &format!("cand:{}:", t.id))?.len() + 1;
    let op = GitOp {
        op_id: format!("cand:{}:{k}", t.id),
        kind: GitKind::BuildCandidate,
        args: json!({ "task": t.id, "branch": t.branch, "onto": onto, "name": env.test_worktree_name() }),
    }
    .in_repo(&t.repo);
    journal::insert_intent(c.conn, &op)?;
    Ok(vec![Effect::Git(op)])
}

/// The leased task's pipeline: candidate, test run, tester, tester's additions, pass.
fn testing(c: &StepCtx<'_>, t: &Task, cfg: &Cfg, used: &mut HashSet<String>) -> R<Vec<Effect>> {
    let env = task_env(c.conn, t).ok_or("no repository")?;
    let cand_prefix = format!("cand:{}:", t.id);
    let Some((k, cand)) = latest_row(c.conn, &cand_prefix)? else {
        let Some(onto) = int_head(c.conn, &t.repo) else { return Ok(Vec::new()) };
        return emit_candidate(c, &env, t, &onto);
    };
    match cand.state.as_str() {
        journal::INTENT => return Ok(Vec::new()),
        journal::FAILED => {
            if failed(c.conn, &cand_prefix) >= INFRA_TRIES {
                let why = format!("the candidate for task {} could not be built {} times: {}", t.id, INFRA_TRIES, cand.result.unwrap_or_default());
                return block_as(c, t, store::BlockCause::Setup, ROOM, why);
            }
            let Some(onto) = int_head(c.conn, &t.repo) else { return Ok(Vec::new()) };
            return emit_candidate(c, &env, t, &onto);
        }
        _ => {}
    }
    let built = result_of(&cand);
    if built.get("conflict").and_then(Value::as_bool).unwrap_or(false) {
        return conflict_found(c, t, cfg, &built);
    }
    let candidate = built.get("candidate").and_then(Value::as_str).unwrap_or_default().to_string();
    let onto = built.get("onto").and_then(Value::as_str).unwrap_or_default().to_string();
    let retest = store::meta_get(c.conn, &retest_key(&t.id)).is_some();

    // (a) the daemon's own test run.
    let mut zero_tests: Option<String> = None;
    let tests_prefix = format!("tests:{}:", t.id);
    if !(retest && !cfg.retest_on_move) {
        match journal::get(c.conn, &format!("{tests_prefix}{k}"))? {
            None => {
                let op = GitOp {
                    op_id: format!("{tests_prefix}{k}"),
                    kind: GitKind::RunTests,
                    args: json!({
                        "task": t.id, "candidate": candidate, "name": env.test_worktree_name(),
                        "command": store::repo_get(c.conn, &t.repo, store::RepoCol::TestCommand).unwrap_or_default(), "timeout_s": cfg.timeout_s,
                    }),
                }
                .in_repo(&t.repo);
                journal::insert_intent(c.conn, &op)?;
                return Ok(vec![Effect::Git(op)]);
            }
            Some(row) if row.state == journal::INTENT => return Ok(Vec::new()),
            Some(row) if row.state == journal::FAILED => {
                if failed(c.conn, &tests_prefix) >= INFRA_TRIES {
                    return block_as(c, t, store::BlockCause::Setup, ROOM, format!("the test run for task {} could not be started {} times: {}", t.id, INFRA_TRIES, row.result.unwrap_or_default()));
                }
                // The next build gives the run a fresh id.
                return emit_candidate(c, &env, t, &int_head(c.conn, &t.repo).unwrap_or(onto));
            }
            Some(row) => {
                let ran = result_of(&row);
                let code = ran.get("exit_code").and_then(Value::as_i64);
                let timed_out = ran.get("timed_out").and_then(Value::as_bool).unwrap_or(false);
                let command = ran.get("command").and_then(Value::as_str).unwrap_or("");
                let output = ran.get("output").and_then(Value::as_str).unwrap_or("");
                // A run the watchdog killed, or one that timed out before any test spoke, is the machine's
                // problem, not the coder's: no rework, nothing counted. It runs once more, then the room blocks.
                let killed = ran.get("killed").and_then(Value::as_str);
                if killed.is_some() || (timed_out && output.trim().is_empty()) {
                    let why = killed.map_or_else(|| format!("timed out after {} s before any test ran", cfg.timeout_s), str::to_string);
                    if infra_runs(c.conn, &tests_prefix)? < INFRA_TRIES {
                        return emit_candidate(c, &env, t, &int_head(c.conn, &t.repo).unwrap_or(onto));
                    }
                    let reason = format!(
                        "the test run for task {} was stopped twice ({why}), so the tests never judged its code. The memory budget for builds is the likely cause: raise it, free memory, or give a lighter test_command (put_plan), then retry the task with task_retry (mode retest). Nothing was counted against the coder.",
                        t.id
                    );
                    return block_as(c, t, store::BlockCause::Setup, ROOM, reason);
                }
                if timed_out || code != Some(0) {
                    let how = if timed_out { format!("timed out after {} s", cfg.timeout_s) } else { format!("exited {}", code.map_or("abnormally".to_string(), |c| c.to_string())) };
                    let finding = format!("the project's tests failed on your task merged onto the integration branch (`{command}` {how}):\n{}", testrun::excerpt(output));
                    // A command that never got to run, or the same failure on the same code, says nothing about the code.
                    let broken = match (timed_out, testfail::setup_problem(code, output)) {
                        (true, _) => None,
                        (false, Some(problem)) => Some(problem),
                        (false, None) => repeated_failure(c, t, &onto, output)?,
                    };
                    return failed_tests(c, t, cfg, retest, finding, broken);
                }
                if !ran.get("skipped").and_then(Value::as_bool).unwrap_or(false) && testfail::zero_tests(output) {
                    zero_tests = Some(format!("`{command}` exited 0 but ran 0 tests"));
                }
            }
        }
    }

    // (b) the tester's verdict, and the tests it added.
    if cfg.tester_verdict {
        match tester(c, t, cfg, used, k, &env)? {
            Stage::Wait(fx) => return Ok(fx),
            Stage::Rework(must_fix) => {
                let round = format!("{}.{}", t.review_round, t.conflict_round);
                let mut fx = vec![task_note(t, "tests-failed", &round, format!("{} tests failed", t.id)), chief_note(c, t, &round, &must_fix.join("; "))];
                fx.extend(rework(c, t, cfg, must_fix, Cause::Tests)?);
                return Ok(fx);
            }
            Stage::Rebuild => {
                let Some(head) = int_head(c.conn, &t.repo) else { return Ok(Vec::new()) };
                return emit_candidate(c, &env, t, &head);
            }
            Stage::Pass => {}
        }
    }
    // A project with no tests must still integrate: a run of none passes, with a warning in the chief's
    // inbox (a note, no wake) and "0 tests ran" in the task's progress.
    let mut fx = pass(c, t, &candidate, &onto, zero_tests.is_some())?;
    if let Some(why) = zero_tests {
        fx.push(Effect::ChiefNote {
            work_id: c.work.id.clone(),
            nonce: format!("ultra-zerotests:{}:{}:{}", c.work.id, t.id, t.head12()),
            text: format!("Task {} passed the gate without a test to prove it: {why}. If the project has tests, check the test command; if not, the review is the only check.", t.id),
        });
    }
    Ok(fx)
}

/// How many of a task's test runs were stopped for the machine's sake (killed, or out of time before any test).
fn infra_runs(conn: &Connection, prefix: &str) -> R<usize> {
    Ok(journal::with_prefix(conn, prefix)?
        .iter()
        .filter(|row| {
            let ran = result_of(row);
            let silent = ran.get("output").and_then(Value::as_str).is_none_or(|o| o.trim().is_empty());
            ran.get("killed").is_some_and(|k| k.is_string()) || (ran.get("timed_out").and_then(Value::as_bool).unwrap_or(false) && silent)
        })
        .count())
}

/// The same failing output on the same task head and the same integration head as the failure before:
/// nothing the coder can change is left to try. `None` for a first sight. Remembers this one.
pub(super) fn repeated_failure(c: &StepCtx<'_>, t: &Task, onto: &str, output: &str) -> R<Option<String>> {
    let key = format!("tsig:{}", t.id);
    let sig = testfail::signature(t.head_commit.as_deref().unwrap_or(""), onto, output);
    let again = store::meta_get(c.conn, &key).as_deref() == Some(sig.as_str());
    store::meta_set(c.conn, &key, &sig)?;
    Ok(again.then(|| "the same failure came back on code that did not change".to_string()))
}

/// The test setup is broken, not the task: block it for the room and the chief. The coder is not told to
/// rework, and nothing is counted against it.
fn setup_broken(c: &StepCtx<'_>, t: &Task, why: &str, finding: &str) -> R<Vec<Effect>> {
    let reason = format!(
        "task {} is stuck on the test setup, not on its code ({why}). Look at how the tests are run (the test command, the toolchain); retry the task with task_retry (mode retest) once that is fixed. The run said: {}",
        t.id,
        testfail::excerpt(finding)
    );
    block_as(c, t, store::BlockCause::Setup, ROOM, reason)
}

/// A failing run goes back to the author as a rework, and counts toward the test failures (apart from
/// the review rounds). A candidate rebuilt after the integration moved goes back as a merge instead: the
/// author's lane may have moved on, and the merge puts it back on the task's branch with the new head
/// merged in. A run that failed for the test setup (`broken`) blocks the task for the chief instead.
fn failed_tests(c: &StepCtx<'_>, t: &Task, cfg: &Cfg, retest: bool, finding: String, broken: Option<String>) -> R<Vec<Effect>> {
    store::meta_set(c.conn, &format!("fail_note:{}", t.id), &finding)?;
    if let Some(why) = broken {
        return setup_broken(c, t, &why, &finding);
    }
    let round = format!("{}.{}", t.review_round, t.conflict_round);
    let mut fx = vec![task_note(t, "tests-failed", &round, format!("{} tests failed", t.id)), chief_note(c, t, &round, &finding)];
    if retest {
        fx.extend(to_conflict(c, t, cfg, Some(finding))?);
    } else {
        fx.extend(rework(c, t, cfg, vec![finding], Cause::Tests)?);
    }
    Ok(fx)
}

/// What the chief reads of a test failure on its next turn: one per task per round, never a turn of its own.
fn chief_note(c: &StepCtx<'_>, t: &Task, round: &str, finding: &str) -> Effect {
    Effect::ChiefNote {
        work_id: c.work.id.clone(),
        nonce: format!("ultra-testfail:{}:{}:{round}", c.work.id, t.id),
        text: format!("Tests failed on task {} (round {round}, coder {}): {}", t.id, t.owner.as_deref().unwrap_or("-"), testfail::excerpt(finding)),
    }
}

enum Stage {
    Wait(Vec<Effect>),
    Rework(Vec<String>),
    /// The tester's tests were committed: build and test the candidate again.
    Rebuild,
    Pass,
}

fn tester(c: &StepCtx<'_>, t: &Task, cfg: &Cfg, used: &mut HashSet<String>, k: usize, env: &GitEnv) -> R<Stage> {
    let runs = tests_of(c.work, &t.id, t.review_round, t.conflict_round);
    if runs.iter().any(|a| a.status.is_pending()) {
        return Ok(Stage::Wait(Vec::new()));
    }
    let votes = store::votes(c.conn, &t.id, t.review_round)?;
    let report = votes.iter().find(|v| matches!(v.1.as_str(), "pass" | "fail"));
    let Some(report) = report else {
        if runs.len() >= TESTER_TRIES {
            let why = format!("the tester ended {} times on task {} without a report.", runs.len(), t.id);
            store::block_for(c.conn, &t.id, &why, store::BlockCause::Setup)?;
            return Ok(Stage::Wait(vec![flag(ROOM, why)]));
        }
        return Ok(Stage::Wait(start_tester(c, t, used, runs.len() + 1)?));
    };
    if report.1 == "fail" {
        let rejects = [report];
        return Ok(Stage::Rework(must_fix_of(c, &t.id, &rejects)));
    }
    // The tester passed it. Its additions are committed in the author's worktree, then the candidate is rebuilt.
    let prefix = format!("tcommit:{}:{}:{}:", t.id, t.review_round, t.conflict_round);
    match latest_row(c.conn, &prefix)? {
        Some((_, row)) if row.state == journal::INTENT => Ok(Stage::Wait(Vec::new())),
        Some((_, row)) if row.state == journal::DONE => {
            let res = result_of(&row);
            let built_on = row.op.args.get("build").and_then(Value::as_u64).unwrap_or(0) as usize;
            if res.get("unchanged").and_then(Value::as_bool).unwrap_or(false) || built_on < k {
                Ok(Stage::Pass)
            } else {
                Ok(Stage::Rebuild)
            }
        }
        Some((_, row)) if failed(c.conn, &prefix) >= INFRA_TRIES => {
            let why = format!("the tester's tests for task {} could not be committed {} times: {}", t.id, INFRA_TRIES, row.result.unwrap_or_default());
            store::block_for(c.conn, &t.id, &why, store::BlockCause::Setup)?;
            Ok(Stage::Wait(vec![flag(ROOM, why)]))
        }
        found => {
            let attempt = found.map_or(0, |(n, _)| n) + 1;
            let op = GitOp {
                op_id: format!("{prefix}{attempt}"),
                kind: GitKind::CommitLane,
                args: json!({
                    "task": t.id, "avatar": t.owner, "worktree": author_worktree(c, env, t), "title": "tests added by the code tester",
                    "base": t.head_commit, "by": "code-tester", "from_worktree": env.test_worktree_name(), "build": k,
                }),
            }
            .in_repo(&t.repo);
            journal::insert_intent(c.conn, &op)?;
            let _ = cfg;
            Ok(Stage::Wait(vec![Effect::Git(op)]))
        }
    }
}

fn start_tester(c: &StepCtx<'_>, t: &Task, used: &mut HashSet<String>, attempt: usize) -> R<Vec<Effect>> {
    let roles = crate::room::policy::resolve(&c.registry.preset.workflow)
        .map(|p| p.roles_for(AssignmentKind::Test, c.registry))
        .unwrap_or_default();
    let author = t.owner.clone().unwrap_or_default();
    let tester = c
        .registry
        .order
        .iter()
        .filter(|id| c.registry.avatar(id).is_some_and(|a| roles.contains(&a.role)))
        .find(|id| **id != author && !used.contains(id.as_str()) && (c.lane_idle)(id));
    let Some(tester) = tester else { return Ok(Vec::new()) };
    used.insert(tester.clone());
    let key = test_record_key(&t.id, &t.head12());
    let prompt = c
        .registry
        .render("test", &[("task", &t.id), ("title", &t.title), ("spec", &t.spec), ("test_key", &key)])
        .map_err(|e| e.to_string())?;
    let a = new_assignment(c.conn, c.work, tester, AssignmentKind::Test, &test_key(&t.id, t.review_round, t.conflict_round, attempt), prompt)?;
    Ok(start(c.registry, c.work, a))
}

/// The task passed the gate: it joins the merge queue and its coder is free again.
fn pass(c: &StepCtx<'_>, t: &Task, candidate: &str, onto: &str, zero_tests: bool) -> R<Vec<Effect>> {
    store::queue_push(c.conn, &t.id, candidate, onto)?;
    store::set_phase(c.conn, &t.id, phase::MERGE_READY)?;
    c.conn.execute("DELETE FROM ultra_meta WHERE key IN (?1, ?2)", [retest_key(&t.id), format!("fail_note:{}", t.id)]).map_err(|e| e.to_string())?;
    Ok(vec![task_note(t, "tested", &candidate[..candidate.len().min(12)], if zero_tests { format!("{} passed the gate: 0 tests ran", t.id) } else { format!("{} tests passed", t.id) })])
}

// ---- the merge queue ----

/// One item at a time, first in first out: fast-forward the integration ref when the candidate was
/// tested on the current head; otherwise send it back for a fresh candidate.
fn merge_queue(c: &StepCtx<'_>, holds: &super::user::Holds) -> R<Vec<Effect>> {
    let tasks = store::tasks_of(c.conn, &c.work.id)?;
    let mut fx = Vec::new();
    let mut merging: HashSet<String> = tasks.iter().filter(|t| t.phase == phase::MERGING).map(|t| t.repo.clone()).collect();
    // One serial queue per repo: a repo with a task being merged waits; the others go on.
    for row in store::queue(c.conn)? {
        let Some(t) = tasks.iter().find(|t| t.id == row.task_id).filter(|t| t.phase == phase::MERGE_READY) else {
            store::queue_remove(c.conn, &row.task_id)?;
            continue;
        };
        if merging.contains(&t.repo) {
            continue;
        }
        let Some(cur) = int_head(c.conn, &t.repo) else { continue };
        if holds.has(&t.id) {
            continue;
        }
        if row.tested_on == cur {
            let attempt = journal::with_prefix(c.conn, &format!("ff:{}:", t.id))?.len() + 1;
            let op = GitOp {
                op_id: format!("ff:{}:{attempt}", t.id),
                kind: GitKind::FastForward,
                args: json!({ "task": t.id, "candidate": row.candidate, "old": cur }),
            }
            .in_repo(&t.repo);
            journal::insert_intent(c.conn, &op)?;
            store::set_phase(c.conn, &t.id, phase::MERGING)?;
            fx.push(Effect::Git(op));
            merging.insert(t.repo.clone());
            continue;
        }
        // Tested on a head that has since moved: only a commit tested as merged integrates.
        store::queue_remove(c.conn, &t.id)?;
        store::set_phase(c.conn, &t.id, phase::REVIEW_PASSED)?;
        store::meta_set(c.conn, &retest_key(&t.id), "1")?;
        fx.push(visible(c, format!("ultra-retest:{}:{}:{}", c.work.id, t.id, cur.chars().take(12).collect::<String>()), format!("The integration branch moved: task {} is rebuilt and tested again before it merges.", t.id)));
    }
    Ok(fx)
}

// ---- conflicts ----

fn conflict_found(c: &StepCtx<'_>, t: &Task, cfg: &Cfg, built: &Value) -> R<Vec<Effect>> {
    let files: Vec<String> = built.get("files").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    store::meta_set(c.conn, &format!("conflict_files:{}", t.id), &files.join("\n"))?;
    to_conflict(c, t, cfg, None)
}

/// The task goes back to its author to merge the integration head in, or blocks past the limit.
fn to_conflict(c: &StepCtx<'_>, t: &Task, cfg: &Cfg, note: Option<String>) -> R<Vec<Effect>> {
    let next = t.conflict_round + 1;
    if next > cfg.max_conflict_rounds {
        let why = format!(
            "task {} could not be merged after {} conflict rounds (limit {}). Re-split it, drop it with a reason, or ask the user.",
            t.id, t.conflict_round, cfg.max_conflict_rounds
        );
        return block(c, t, ROOM, why);
    }
    store::set_conflict_round(c.conn, &t.id, next)?;
    store::set_phase(c.conn, &t.id, phase::CONFLICT)?;
    // The merge is judged afresh: review, tester and tests all run again.
    c.conn.execute("DELETE FROM ultra_meta WHERE key = ?1", [retest_key(&t.id)]).map_err(|e| e.to_string())?;
    match note {
        Some(n) => store::meta_set(c.conn, &format!("conflict_note:{}:{next}", t.id), &n)?,
        None => c.conn.execute("DELETE FROM ultra_meta WHERE key = ?1", [format!("conflict_note:{}:{next}", t.id)]).map(|_| ()).map_err(|e| e.to_string())?,
    }
    Ok(Vec::new())
}

/// Whether the author's lane is free for this task's merge: it is idle and holds no other task.
fn author_free(c: &StepCtx<'_>, t: &Task) -> R<bool> {
    let Some(owner) = t.owner.as_deref() else { return Ok(false) };
    let tasks = store::tasks_of(c.conn, &c.work.id)?;
    Ok((c.lane_idle)(owner) && !tasks.iter().any(|o| o.id != t.id && o.owner.as_deref() == Some(owner) && o.holds()))
}

/// A task in `conflict`: merge the integration head into the author's branch (markers left), hand it
/// to the author, and commit the resolution once the author is done.
fn conflict(c: &StepCtx<'_>, t: &Task) -> R<Vec<Effect>> {
    let env = task_env(c.conn, t).ok_or("no repository")?;
    let cr = t.conflict_round;
    let start_prefix = format!("cstart:{}:{cr}:", t.id);
    let owner = t.owner.clone().unwrap_or_default();
    match latest_row(c.conn, &start_prefix)? {
        None => {
            if !author_free(c, t)? {
                return Ok(Vec::new());
            }
            let Some(integration) = int_head(c.conn, &t.repo) else { return Ok(Vec::new()) };
            emit_start_conflict(c, &env, t, &integration, 1)
        }
        Some((_, row)) if row.state == journal::INTENT => Ok(Vec::new()),
        Some((n, row)) if row.state == journal::FAILED => {
            if failed(c.conn, &start_prefix) >= INFRA_TRIES {
                return block(c, t, ROOM, format!("the merge into task {}'s branch could not start {} times: {}", t.id, INFRA_TRIES, row.result.unwrap_or_default()));
            }
            if !author_free(c, t)? {
                return Ok(Vec::new());
            }
            let integration = row.op.arg("integration").to_string();
            emit_start_conflict(c, &env, t, &integration, n + 1)
        }
        Some((_, start)) => {
            // The merge is in the author's worktree. Wait for the author's run; commit it when it passes.
            let Some(crun) = store::meta_get(c.conn, &format!("crun:{}:{cr}", t.id)).and_then(|n| n.parse::<usize>().ok()) else { return Ok(Vec::new()) };
            let Some((n, run)) = latest_code(c.work, &t.id) else { return Ok(Vec::new()) };
            if n < crun || run.status.is_pending() {
                return Ok(Vec::new());
            }
            if run.status != AssignmentStatus::Completed || run.outcome != Some(Outcome::Passed) {
                let why = format!("{owner} ended its merge run on task {} without a passing result ({:?}, {:?}).", t.id, run.status, run.outcome);
                return block_as(c, t, store::BlockCause::Coder, ROOM, why);
            }
            let op_id = format!("cresolve:{}:{cr}:{n}", t.id);
            if journal::exists(c.conn, &op_id) {
                return Ok(Vec::new());
            }
            let started = result_of(&start);
            Ok(vec![Effect::Git(commit_conflict_op(c, &env, t, &op_id, &started, start.op.arg("integration"))?)])
        }
    }
}

fn commit_conflict_op(c: &StepCtx<'_>, env: &GitEnv, t: &Task, op_id: &str, started: &Value, integration: &str) -> R<GitOp> {
    let op = GitOp {
        op_id: op_id.to_string(),
        kind: GitKind::CommitConflict,
        args: json!({
            "task": t.id, "worktree": author_worktree(c, env, t), "files": started.get("files").cloned().unwrap_or(json!([])),
            "integration": integration, "prev_head": t.head_commit, "owned_paths": t.local_paths(),
        }),
    }
    .in_repo(&t.repo);
    journal::insert_intent(c.conn, &op)?;
    Ok(op)
}

fn emit_start_conflict(c: &StepCtx<'_>, env: &GitEnv, t: &Task, integration: &str, attempt: usize) -> R<Vec<Effect>> {
    let op = GitOp {
        op_id: format!("cstart:{}:{}:{attempt}", t.id, t.conflict_round),
        kind: GitKind::StartConflict,
        args: json!({
            "task": t.id, "avatar": t.owner, "worktree": author_worktree(c, env, t), "integration": integration,
            "branch": t.branch,
        }),
    }
    .in_repo(&t.repo);
    journal::insert_intent(c.conn, &op)?;
    Ok(vec![Effect::Git(op)])
}

// ---- what a finished op does (called from `apply`) ----

/// The task ids integrated so far, for the author's merge prompt.
fn integrated_ids(conn: &Connection) -> R<String> {
    let ids: Vec<String> = store::all_tasks(conn)?.into_iter().filter(|t| t.phase == phase::INTEGRATED).map(|t| t.id).collect();
    Ok(if ids.is_empty() { "(none yet)".to_string() } else { ids.join(", ") })
}

/// `StartConflict` finished: the markers are in the author's worktree. Hand the task to its author.
pub fn conflict_started(conn: &Connection, registry: &crate::room::registry::Registry, task_id: &str, v: &Value) -> R<Vec<Effect>> {
    let Some(t) = store::task(conn, task_id)? else { return Ok(Vec::new()) };
    if t.phase != phase::CONFLICT {
        return Ok(Vec::new());
    }
    let Some(work) = crate::room::work::store::work_by_id(conn, &t.work_id)? else { return Ok(Vec::new()) };
    let owner = t.owner.clone().unwrap_or_default();
    let files: Vec<String> = v.get("files").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let note = store::meta_get(conn, &format!("conflict_note:{}:{}", t.id, t.conflict_round));
    let n = latest_code(&work, &t.id).map_or(0, |(n, _)| n) + 1;
    let prompt = if !files.is_empty() {
        registry
            .render("conflict", &[("task", &t.id), ("files", &files.join(", ")), ("tasks", &integrated_ids(conn)?)])
            .map_err(|e| e.to_string())?
    } else if let Some(note) = note {
        format!(
            "Task {task} ({title}) no longer passes now that the integration branch changed (tasks {tasks}). The integration branch is already merged into your worktree. {note}\n\nFix it inside your owned paths, run the tests, and call group_task_complete once with outcome passed. The room commits it for you.",
            task = t.id,
            title = t.title,
            tasks = integrated_ids(conn)?,
        )
    } else {
        // Nothing conflicted after all (the head moved to something that merges cleanly): commit the merge.
        let op_id = format!("cresolve:{}:{}:0", t.id, t.conflict_round);
        let Some(env) = task_env(conn, &t) else { return Ok(Vec::new()) };
        let integration = journal::with_prefix(conn, &format!("cstart:{}:{}:", t.id, t.conflict_round))?.last().map(|r| r.op.arg("integration").to_string()).unwrap_or_default();
        let op = GitOp {
            op_id,
            kind: GitKind::CommitConflict,
            args: json!({
                "task": t.id, "worktree": env.lane_worktree_name(&registry.alias_of(&owner)), "files": [],
                "integration": integration, "prev_head": t.head_commit, "owned_paths": t.local_paths(),
            }),
        }
        .in_repo(&t.repo);
        journal::insert_intent(conn, &op)?;
        return Ok(vec![Effect::Git(op)]);
    };
    store::meta_set(conn, &format!("crun:{}:{}", t.id, t.conflict_round), &n.to_string())?;
    let a = new_assignment(conn, &work, &owner, AssignmentKind::Code, &code_key(&t.id, n), prompt)?;
    Ok(start(registry, &work, a))
}

/// The author's resolution (or merge) is committed: it is reviewed again, from a clean slate, then tested again.
pub fn conflict_committed(conn: &Connection, task_id: &str, v: &Value) -> R<Vec<Effect>> {
    let Some(t) = store::task(conn, task_id)? else { return Ok(Vec::new()) };
    let head = v.get("head").and_then(Value::as_str).unwrap_or_default();
    if v.get("unchanged").and_then(Value::as_bool).unwrap_or(false) {
        // The merge changed nothing: the reviewed head stands and goes back to the gate.
        store::set_phase(conn, task_id, phase::REVIEW_PASSED)?;
        return Ok(Vec::new());
    }
    let int = |k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0);
    store::set_committed(conn, task_id, head, int("adds"), int("dels"), int("files"))?;
    store::clear_votes(conn, task_id, t.review_round)?;
    let head12: String = head.chars().take(12).collect();
    let diff = v.get("diff").and_then(Value::as_str).unwrap_or("");
    let note = crate::room::git::ops::diff_note(diff, &t.local_paths());
    store::meta_set(conn, &format!("{}{}", super::OUTBOX, super::diff_key(task_id, &head12)), &note)?;
    let outside: Vec<&str> = v.get("outside").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if !outside.is_empty() {
        let finding = format!("edits outside owned_paths ({}): {}. Revert them.", t.local_paths().join(", "), outside.join(", "));
        store::put_vote(conn, task_id, t.review_round, "daemon", "reject", &format!("auto:{finding}"))?;
    }
    Ok(Vec::new())
}

/// The tester's tests were committed in the author's worktree: the task has a new head.
pub fn tests_committed(conn: &Connection, task_id: &str, v: &Value) -> R<Vec<Effect>> {
    if v.get("unchanged").and_then(Value::as_bool).unwrap_or(false) {
        return Ok(Vec::new());
    }
    let head = v.get("head").and_then(Value::as_str).unwrap_or_default();
    let Some(t) = store::task(conn, task_id)? else { return Ok(Vec::new()) };
    let int = |k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0);
    store::set_head(conn, task_id, head, t.adds + int("adds"), t.dels + int("dels"), t.files.max(int("files")))?;
    Ok(Vec::new())
}

/// The shelf note of a finished test run: the command, how it ended and the end of its output.
pub fn run_note(task: &str, v: &Value) -> (String, String) {
    let candidate = v.get("candidate").and_then(Value::as_str).unwrap_or_default();
    let key = format!("notes/ultra/run/{task}@{}", candidate.chars().take(12).collect::<String>());
    let body = format!(
        "command: {}\nexit: {}{}\n\n{}",
        v.get("command").and_then(Value::as_str).unwrap_or(""),
        v.get("exit_code").map_or("none".to_string(), |c| c.to_string()),
        if v.get("timed_out").and_then(Value::as_bool).unwrap_or(false) { " (timed out)" } else { "" },
        v.get("output").and_then(Value::as_str).unwrap_or("")
    );
    (key, body)
}

// ---- the finish rule's checks (design §8.6) ----

/// (c): in every repo with integrated work, the daemon's latest test run on the current integration head
/// exited 0 (or there was no test command to run). Only a candidate tested as merged integrates, so the
/// head of the integration branch is always one a run covered; this checks that run's result.
pub fn final_test_refusal(conn: &Connection) -> R<()> {
    let tasks = store::all_tasks(conn)?;
    let repos: std::collections::BTreeSet<&str> = tasks.iter().filter(|t| t.phase == phase::INTEGRATED).map(|t| t.repo.as_str()).collect();
    for repo in repos {
        final_test_refusal_of(conn, repo)?;
    }
    Ok(())
}

/// [`final_test_refusal`] for one repo.
pub fn final_test_refusal_of(conn: &Connection, repo: &str) -> R<()> {
    let Some(head) = int_head(conn, repo) else { return Ok(()) };
    let mut latest: Option<Value> = None;
    // The baseline run is the room's own, on a head before any task: it is not a task's run.
    for row in journal::with_prefix_in(conn, "tests:", repo)?.into_iter().filter(|r| r.state == journal::DONE && !r.op.op_id.starts_with(BASELINE)) {
        let v = result_of(&row);
        if v.get("candidate").and_then(Value::as_str) == Some(head.as_str()) {
            latest = Some(v);
        }
    }
    match latest {
        Some(v) if v.get("exit_code").and_then(Value::as_i64) == Some(0) && !v.get("timed_out").and_then(Value::as_bool).unwrap_or(false) => Ok(()),
        Some(_) => Err("The last test run on the integration branch did not pass.".to_string()),
        // With no test command at all nothing was run, and the gate said so.
        None if store::repo_get(conn, repo, store::RepoCol::TestCommand).is_none() => Ok(()),
        None => Err("No passing test run covers the integration branch's current head.".to_string()),
    }
}

/// (d): every lane worktree is clean. The worktree of a dropped task is not asked about: nobody can
/// clean it but the daemon, and its work is dropped on purpose.
pub fn dirty_lane_refusal(conn: &Connection, registry: &crate::room::registry::Registry) -> R<()> {
    let Some(room) = room_of(conn) else { return Ok(()) };
    let tasks = store::all_tasks(conn)?;
    for (id, env) in &room.repos {
        if !crate::gitx::is_repo(&env.repo) {
            continue;
        }
        for avatar in &registry.order {
            let name = env.lane_worktree_name(&registry.alias_of(avatar));
            let Ok(path) = env.worktree_path(&name) else { continue };
            if !path.is_dir() || !crate::gitx::is_worktree(&env.repo, &path) {
                continue;
            }
            let on_dropped = crate::gitx::worktree_list(&env.repo)
                .into_iter()
                .find(|w| w.path.canonicalize().unwrap_or_else(|_| w.path.clone()) == path.canonicalize().unwrap_or_else(|_| path.clone()))
                .and_then(|w| w.branch)
                .and_then(|b| b.strip_prefix(&format!("refs/heads/{}", env.branch_prefix())).map(str::to_string))
                .is_some_and(|task| tasks.iter().any(|t| t.id == task && t.repo == *id && t.phase == phase::DROPPED));
            if on_dropped {
                continue;
            }
            if crate::gitx::status_porcelain(&path).is_ok_and(|s| !s.is_empty()) {
                return Err(format!("The worktree {name} still has uncommitted changes: the room commits every lane's work, so something is unfinished."));
            }
        }
    }
    Ok(())
}
