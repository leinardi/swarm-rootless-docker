/*
 * MIT License
 *
 * Copyright (c) 2026 Roberto Leinardi
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 */
//! ci.yaml's gate: `ci-result` needs every job but the reviewdog annotations and runs always, and
//! the path-gated skips are wired to the one script that decides them
//! (`.github/scripts/ci-changes.sh`, the `changes` job), so an edited condition, a new job left
//! out of the gate, or a second writer of the decision fails here. The scripts' own logic is tested
//! by their `.test.sh` files (the `workflow-scripts` job).

use std::collections::BTreeSet;

use repo_meta::yaml::{self, Value};

const CI: &str = ".github/workflows/ci.yaml";

/// The jobs that only annotate pull requests: `pre-commit-all` is the gate for what they check.
const ANNOTATIONS: &[&str] = &[
    "actionlint",
    "pre-commit-hooks",
    "markdownlint",
    "shellcheck",
    "yamllint",
];

/// The `audit` job's condition: it runs on anything but the changes job's explicit false.
const AUDIT_IF: &str = "needs.changes.outputs.deps != 'false'";

/// The `image` job's condition: a push or a dispatch always runs it, and a pull request on
/// anything but the changes job's explicit false.
const IMAGE_IF: &str =
    "github.event_name != 'pull_request' || needs.changes.outputs.code != 'false'";

/// How the `changes` step runs the script, with the runner's own variables.
const CHANGES_RUN: &str =
    r#".github/scripts/ci-changes.sh "${GITHUB_EVENT_NAME}" "${GITHUB_OUTPUT}""#;

fn parse(content: &str) -> Value {
    yaml::parse(CI, content).unwrap_or_else(|problem| panic!("{problem}"))
}

fn ci_text() -> String {
    meta::repo().read(CI)
}

fn job<'doc>(document: &'doc Value, name: &str) -> &'doc Value {
    document["jobs"]
        .get(name)
        .unwrap_or_else(|| panic!("{CI} has no job {name}"))
}

fn steps(document: &Value, name: &str) -> Vec<Value> {
    job(document, name)["steps"]
        .as_array()
        .unwrap_or_else(|| panic!("{CI}'s {name} job has no steps"))
        .clone()
}

fn is_checkout(step: &Value) -> bool {
    step["uses"]
        .as_str()
        .is_some_and(|uses| uses.starts_with("actions/checkout@"))
}

/// What is wrong with `ci-result`'s `needs`: a gating job it leaves out, or one it names that is
/// not a gating job of the workflow (itself included).
fn needs_problems(document: &Value) -> Vec<String> {
    let jobs = yaml::jobs(document);
    let gating: BTreeSet<&str> = jobs
        .keys()
        .map(String::as_str)
        .filter(|name| *name != "ci-result" && !ANNOTATIONS.contains(name))
        .collect();
    let needed: BTreeSet<&str> = jobs
        .get("ci-result")
        .map(|ci_result| ci_result.needs.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let mut problems: Vec<String> = gating
        .difference(&needed)
        .map(|name| format!("ci-result does not need the {name} job"))
        .collect();
    problems.extend(
        needed
            .difference(&gating)
            .map(|name| format!("ci-result needs {name}, which is not a gating job of {CI}")),
    );
    problems
}

/// What is wrong with `ci-result`'s condition: anything but `always()` lets a skipped or failed
/// need skip it, and a skipped required check reads as passing.
fn always_problems(document: &Value) -> Vec<String> {
    match job(document, "ci-result").get("if").and_then(Value::as_str) {
        Some("always()") => Vec::new(),
        other => vec![format!("ci-result's if is {other:?}, not always()")],
    }
}

/// `ci-result` needs every job of the workflow but itself and the reviewdog annotations, so a new
/// job cannot escape the gate.
#[test]
fn ci_result_needs_every_gating_job() {
    let problems = needs_problems(&parse(&ci_text()));
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The negative controls: a real prerequisite removed from `needs`, and an annotation job added
/// to it, are both reported.
#[test]
fn a_missing_or_extra_need_is_recognized() {
    let ci = ci_text();
    let need = "      - audit\n";
    assert!(ci.contains(need), "{need:?} is gone from {CI}");
    let removed = needs_problems(&parse(&ci.replacen(need, "", 1)));
    assert_eq!(removed, ["ci-result does not need the audit job"]);
    let added = needs_problems(&parse(&ci.replacen(
        need,
        "      - audit\n      - yamllint\n",
        1,
    )));
    assert_eq!(
        added,
        [format!(
            "ci-result needs yamllint, which is not a gating job of {CI}"
        )]
    );
}

/// `ci-result` runs always: the audit job is skipped on every push, and a failed `changes` skips
/// the jobs that need it; without `always()` either would skip `ci-result` too.
#[test]
fn ci_result_runs_always() {
    let problems = always_problems(&parse(&ci_text()));
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The negative control: `ci-result` without its condition, or with `success()`, is reported.
#[test]
fn a_ci_result_that_does_not_run_always_is_recognized() {
    let ci = ci_text();
    let condition = "  ci-result:\n    if: always()\n";
    assert!(ci.contains(condition), "{condition:?} is gone from {CI}");
    for altered in [
        ci.replacen(condition, "  ci-result:\n", 1),
        ci.replacen(condition, "  ci-result:\n    if: success()\n", 1),
    ] {
        assert_eq!(always_problems(&parse(&altered)).len(), 1);
    }
}

/// `audit` needs `changes` and runs on anything but its explicit `deps=false`.
#[test]
fn the_audit_runs_unless_changes_says_false() {
    let document = parse(&ci_text());
    assert_eq!(
        job(&document, "audit")["if"].as_str(),
        Some(AUDIT_IF),
        "{CI}'s audit condition"
    );
    assert_eq!(
        yaml::jobs(&document)["audit"].needs,
        ["changes"],
        "{CI}'s audit needs"
    );
}

/// `image` needs `changes`, runs on every push and dispatch, and on a pull request on anything
/// but its explicit `code=false`.
#[test]
fn the_image_runs_unless_a_pull_request_changes_only_docs() {
    let document = parse(&ci_text());
    assert_eq!(
        job(&document, "image")["if"].as_str(),
        Some(IMAGE_IF),
        "{CI}'s image condition"
    );
    assert_eq!(
        yaml::jobs(&document)["image"].needs,
        ["changes"],
        "{CI}'s image needs"
    );
}

/// The `changes` job checks out two commits (the merge commit and its first parent), runs the
/// script in a step with id `changes`, and declares both outputs from that step: without the
/// declaration, the jobs that read them see nothing.
#[test]
fn the_changes_job_declares_the_decision() {
    let document = parse(&ci_text());
    let changes = job(&document, "changes");
    for output in ["code", "deps"] {
        let want = format!("${{{{ steps.changes.outputs.{output} }}}}");
        assert_eq!(
            changes["outputs"][output].as_str(),
            Some(want.as_str()),
            "{CI}'s changes job output {output}"
        );
    }
    let steps = steps(&document, "changes");
    let checkout = steps
        .iter()
        .find(|step| is_checkout(step))
        .unwrap_or_else(|| panic!("{CI}'s changes job checks nothing out"));
    assert_eq!(
        yaml::scalar_text(&checkout["with"]["fetch-depth"]),
        "2",
        "{CI}'s changes checkout fetch-depth"
    );
    let decide = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("changes"))
        .unwrap_or_else(|| panic!("{CI}'s changes job has no step with id changes"));
    assert_eq!(decide["run"].as_str(), Some(CHANGES_RUN));
}

/// No step of any workflow but the `changes` step runs ci-changes.sh or writes a `code=` or
/// `deps=` output: the decision has one writer.
#[test]
fn only_the_changes_step_decides() {
    let repo = meta::repo();
    let files = repo.files_under(".github/workflows", &[".yaml", ".yml"]);
    assert!(
        files.iter().any(|file| file == CI),
        "no workflow found: {files:?}"
    );
    let mut problems = Vec::new();
    let mut deciders = 0;
    for file in &files {
        let document =
            yaml::parse(file, &repo.read(file)).unwrap_or_else(|problem| panic!("{problem}"));
        for (name, job) in yaml::jobs(&document) {
            for step in &job.steps {
                let Some(run) = step["run"].as_str() else {
                    continue;
                };
                if file == CI && name == "changes" && step["id"].as_str() == Some("changes") {
                    deciders += 1;
                    continue;
                }
                if run.contains("ci-changes.sh") && !run.contains("ci-changes.test.sh") {
                    problems.push(format!("{file}: {name} runs ci-changes.sh"));
                }
                if run.contains("GITHUB_OUTPUT") && (run.contains("code=") || run.contains("deps="))
                {
                    problems.push(format!("{file}: {name} writes a code= or deps= output"));
                }
            }
        }
    }
    assert_eq!(deciders, 1, "the changes step of {CI}");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// `ci-result` checks the repository out before it runs ci-result.sh, and passes it the needs, the
/// event and the changes job's two outputs.
#[test]
fn ci_result_runs_the_script_on_the_decision() {
    let document = parse(&ci_text());
    let steps = steps(&document, "ci-result");
    let checkout = steps.iter().position(is_checkout);
    let script = steps
        .iter()
        .position(|step| step["run"].as_str() == Some(".github/scripts/ci-result.sh"));
    let (Some(checkout), Some(script)) = (checkout, script) else {
        panic!("{CI}'s ci-result: checkout at {checkout:?}, ci-result.sh at {script:?}");
    };
    assert!(
        checkout < script,
        "{CI}'s ci-result runs ci-result.sh before its checkout"
    );
    let env = &steps[script]["env"];
    for (key, want) in [
        ("NEEDS", "${{ toJSON(needs) }}"),
        ("EVENT", "${{ github.event_name }}"),
        ("CODE", "${{ needs.changes.outputs.code }}"),
        ("DEPS", "${{ needs.changes.outputs.deps }}"),
    ] {
        assert_eq!(env[key].as_str(), Some(want), "{CI}'s ci-result env {key}");
    }
}
