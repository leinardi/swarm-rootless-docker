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

//! The release: the Docker major lives in the Dockerfile alone, the two workflows that read the
//! published images agree on what they are, and the release's write access stays away from a build.
//!
//! `release.yaml` compiles the launcher in a job that can write nothing and holds no secret, and no
//! job that can write runs a build of its own: a build runs the dependencies' build scripts and
//! procedural macros, so whatever they carry would otherwise hold the release's token, its OIDC
//! identity and its registry login. These rules read the parsed workflow, and each has a negative
//! control on an altered copy of the real file. The step that takes the built launcher is run as it
//! is written.
//!
//! Those rules are adapted from swarm-scheduler-exporter/meta/tests/release.rs at f37392751afd.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use regex::Regex;
use repo_meta::scratch::ScratchRepo;
use repo_meta::yaml::{self, Value};

const RELEASE: &str = ".github/workflows/release.yaml";
const SCHEDULED_SCAN: &str = ".github/workflows/scheduled-scan.yaml";
const CI: &str = ".github/workflows/ci.yaml";
const HARNESS: &str = "tests/integration/harness.rs";
const TRIVY_GATE: &str = "leinardi/gh-composite-actions/trivy-gate";

/// The files that derive the Docker major from the Dockerfile of the commit they handle, and so
/// must never name one: a literal would be wrong the day the Dockerfile moves to the next major,
/// or for a base rebuild of a release on the previous one.
const MAJOR_FREE: &[&str] = &[
    RELEASE,
    SCHEDULED_SCAN,
    CI,
    ".github/scripts/release-plan.sh",
    "scripts/image-test.sh",
];

/// The settings both workflows read the published images with.
const SHARED_ENV: &[&str] = &[
    "RELEASE_TAG_REGEX",
    "IMAGE_REPO",
    "IMAGE_VARIANTS",
    "PLATFORMS",
];

/// The settings CI's image job tests the release's packaging path with: every variant it ships,
/// and the one the integration tests are written for.
const CI_IMAGE_ENV: &[&str] = &["IMAGE_VARIANTS", "INTEGRATION_VARIANT"];

/// The job that compiles the launcher.
const BUILD: &str = "build";
/// What it compiles it with.
const BUILD_COMMAND: &str = "make image-binary ";
/// The job that builds the images from it, and publishes them.
const PUBLISHER: &str = "release";
/// The jobs whose success both require.
const GATES: &[&str] = &["guard", "plan", "ci-green"];

/// The steps the rules read by name.
const SET_UP_RUST: &str = "Set up Rust";
const RECOVER: &str = "Recover the recorded toolchain";
const ADD_TARGET: &str = "Add the musl target";
const COMPILE: &str = "Build the launcher binary";
const COMPILE_TESTS: &str = "Build the integration tests";
const DIGESTS: &str = "Record the sha256 of each file";
const DOWNLOAD: &str = "Download the built launcher";
const TAKE: &str = "Take the built launcher";
const RECORD: &str = "Record the toolchain";
const FULL_SUITE: &str = "Test the built images (full suite)";
const AUDIT_WAIT: &str = "Require the audit to have passed";
const TAG_GATE: &str = "Gate the tag";
const IMAGE_GATE: &str = "Check the version images are absent";
/// When the last two run: whenever the run may push a tag, and on every dry run. Only the recovery of
/// an existing tag, which pushes none, skips them.
const GATE_CONDITION: &str = "steps.tag.outputs.exists != 'true' || env.DRY_RUN == 'true'";

/// A compiler or a build tool as a whole word, a path before it included: what a shell line of a
/// privileged job may not hold.
const BUILD_TOOL: &str = r"(?:^|[^\w.-])((?:cargo(?:-\w+)*|rustc|cross|zig|make|npm|npx|pnpm|yarn)|docker\s+(?:buildx\s+|compose\s+)?(?:build|bake))(?:$|[^\w-])";
/// What makes an image build compile nothing: the build context that replaces the Dockerfile's
/// build stage with the launcher the build job built.
const PREBUILT_CONTEXT: &str = r#"--build-context "build=target/image-context""#;
/// The actions a build needs and a publisher does not.
const BUILD_ACTIONS: &[&str] = &[
    "/setup-zigbuild@",
    "swatinem/rust-cache@",
    "actions/cache@",
    "actions/cache/",
    "actions/setup-node@",
    "actions/setup-go@",
    "dtolnay/rust-toolchain@",
    "docker/build-push-action@",
    "docker/bake-action@",
];
/// The actions that restore from the Actions cache unless an input turns it off, with that input. A
/// job that runs third-party code can write the cache, so a privileged job restores nothing.
const DEFAULT_CACHES: &[(&str, &str)] = &[
    ("docker/setup-qemu-action@", "cache-image"),
    ("docker/setup-buildx-action@", "cache-binary"),
];
/// The inputs that turn a cache on.
const CACHE_INPUTS: &[&str] = &["cache", "cache-from", "cache-to"];

/// An edit of the parsed workflow.
type Edit<'edit> = &'edit dyn Fn(&mut Value);
/// A change of the files the step that takes the launcher finds.
type Tamper<'tamper> = &'tamper dyn Fn(&ScratchRepo);

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|error| panic!("invalid pattern {pattern:?}: {error}"))
}

fn major_patterns() -> [Regex; 2] {
    [
        re(r"docker:\d+-dind-rootless"),
        // A floating tag: digits that start a word, so not a version's patch or a shell argument.
        re(r"(?:^|[^\w.$])\d+-uid"),
    ]
}

fn major_hits(content: &str) -> Vec<String> {
    let patterns = major_patterns();
    content
        .lines()
        .filter(|line| patterns.iter().any(|pattern| pattern.is_match(line)))
        .map(|line| line.trim().to_owned())
        .collect()
}

fn workflow(file: &str) -> Value {
    yaml::parse(file, &meta::repo().read(file)).unwrap_or_else(|problem| panic!("{problem}"))
}

fn env_value(file: &str, document: &Value, key: &str) -> String {
    document["env"][key]
        .as_str()
        .unwrap_or_else(|| panic!("{file} has no top-level env {key}"))
        .to_owned()
}

/// No release file names a Docker major, as a base reference or as a floating tag.
#[test]
fn release_files_name_no_docker_major() {
    let problems: Vec<String> = MAJOR_FREE
        .iter()
        .flat_map(|file| {
            major_hits(&meta::repo().read(file))
                .into_iter()
                .map(move |line| format!("{file}: {line}"))
        })
        .collect();
    assert!(
        problems.is_empty(),
        "a Docker major is named:\n{}",
        problems.join("\n")
    );
}

/// The negative control: both spellings of a major are found, and the placeholders the files use
/// instead are not.
#[test]
fn docker_major_patterns_are_recognized() {
    for sample in [
        "FROM docker:29-dind-rootless AS runtime",
        "ghcr.io/leinardi/swarm-rootless-docker:29-uid568",
        "tags 30-uid1000",
    ] {
        assert_eq!(major_hits(sample).len(), 1, "{sample:?} is not found");
    }
    for sample in [
        "docker:<major>-dind-rootless",
        "the <docker-major>-uid<UID> tags",
        "$MAJOR-uid${entry%%=*}",
        "v0.1.0-uid568",
    ] {
        assert!(major_hits(sample).is_empty(), "{sample:?} is found");
    }
}

/// The scheduled scan reads the images the release publishes, with its scanner: the same tags,
/// repository, variants, platform and Trivy.
#[test]
fn the_scheduled_scan_reads_what_the_release_publishes() {
    let release = workflow(RELEASE);
    let scan = workflow(SCHEDULED_SCAN);
    let problems: Vec<String> = SHARED_ENV
        .iter()
        .filter_map(|key| {
            let published = env_value(RELEASE, &release, key);
            let scanned = env_value(SCHEDULED_SCAN, &scan, key);
            (published != scanned).then(|| {
                format!("{key} is {published:?} in {RELEASE}, {scanned:?} in {SCHEDULED_SCAN}")
            })
        })
        .collect();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The integration tests run against one variant, the one they are written for: it must be a
/// variant that ships, and its UID the one the tests assert.
#[test]
fn the_integration_variant_is_the_tested_one() {
    let release = workflow(RELEASE);
    let variants = env_value(RELEASE, &release, "IMAGE_VARIANTS");
    let integration = env_value(RELEASE, &release, "INTEGRATION_VARIANT");
    assert!(
        variants
            .split_whitespace()
            .any(|variant| variant == integration),
        "INTEGRATION_VARIANT {integration:?} is not one of IMAGE_VARIANTS {variants:?}"
    );

    let uid = re(r#"(?m)^pub\(crate\) const UID_TEXT: &str = "(\d+)";$"#)
        .captures(&meta::repo().read(HARNESS))
        .map_or_else(
            || panic!("{HARNESS} has no UID_TEXT"),
            |captures| captures[1].to_owned(),
        );
    assert_eq!(
        integration,
        format!("{uid}:{uid}"),
        "the integration tests assert UID {uid}"
    );
}

/// CI's image job builds and tests every variant the release ships, through the same packaging
/// path, and runs the integration tests on the same one.
#[test]
fn ci_tests_every_variant_the_release_ships() {
    let release = workflow(RELEASE);
    let ci = workflow(CI);
    let problems: Vec<String> = CI_IMAGE_ENV
        .iter()
        .filter_map(|key| {
            let shipped = env_value(RELEASE, &release, key);
            let tested = ci["jobs"]["image"]["env"][key]
                .as_str()
                .unwrap_or_else(|| panic!("{CI}'s image job has no env {key}"));
            (shipped != tested).then(|| {
                format!("{key} is {shipped:?} in {RELEASE}, {tested:?} in {CI}'s image job")
            })
        })
        .collect();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The UIDs of `variants` (UID:GID pairs) whose built image no trivy-gate step of `release`
/// scans: each variant's scan reads its platform digest from the `images` step's `uid<UID>`
/// output, and a variant added without one would ship unscanned.
fn unscanned_uids(release: &Value, variants: &str) -> Vec<String> {
    let scanned: Vec<String> = yaml::action_steps(RELEASE, release)
        .into_iter()
        .filter(|step| step.action == TRIVY_GATE)
        .filter_map(|step| step.with.get("image").cloned())
        .collect();
    variants
        .split_whitespace()
        .filter_map(|variant| variant.split_once(':').map(|(uid, _)| uid.to_owned()))
        .filter(|uid| {
            let output = format!("steps.images.outputs.uid{uid} }}}}");
            !scanned.iter().any(|image| image.ends_with(&output))
        })
        .collect()
}

/// Every variant the release builds has a scan step of its own before the tag.
#[test]
fn every_released_variant_is_scanned() {
    let release = workflow(RELEASE);
    let variants = env_value(RELEASE, &release, "IMAGE_VARIANTS");
    let unscanned = unscanned_uids(&release, &variants);
    assert!(
        unscanned.is_empty(),
        "no trivy-gate step in {RELEASE} scans the variants with UID {unscanned:?}"
    );
}

/// The negative control: a variant with no scan step is found, and the shipped one is not.
#[test]
fn an_unscanned_variant_is_recognized() {
    let release = workflow(RELEASE);
    let variants = env_value(RELEASE, &release, "IMAGE_VARIANTS");
    assert_eq!(
        unscanned_uids(&release, &format!("{variants} 1000:1000")),
        ["1000"]
    );
}

const DOCKERFILE: &str = "deployments/docker/Dockerfile";
const CHECK_PINNED_BASES: &str = "leinardi/gh-composite-actions/check-pinned-bases";

/// The repository the shipped Dockerfile's runtime stage is FROM, as written.
fn runtime_repository(dockerfile: &str) -> String {
    let from = re(r"(?m)^FROM\s+(\S+)\s+AS\s+runtime\s*$")
        .captures(dockerfile)
        .unwrap_or_else(|| panic!("{DOCKERFILE} has no FROM <image> AS runtime"))[1]
        .to_owned();
    from.rsplit_once(':')
        .map_or(from.clone(), |(repository, _)| repository.to_owned())
}

/// What is wrong with the tag-only exemptions `workflow` passes to check-pinned-bases: exactly
/// the dhi.io registry and `want`, the runtime base's repository as the Dockerfile writes it, so
/// nothing else on Docker Hub may float by tag.
fn tag_only_problems(file: &str, workflow: &Value, want: &str) -> Vec<String> {
    let steps: Vec<_> = yaml::action_steps(file, workflow)
        .into_iter()
        .filter(|step| step.action == CHECK_PINNED_BASES)
        .collect();
    if steps.is_empty() {
        return vec![format!("{file} has no check-pinned-bases step")];
    }
    steps
        .iter()
        .filter_map(|step| {
            let mut entries: Vec<&str> = step
                .with
                .get("tag-only-images")
                .map(|value| {
                    value
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            entries.sort_unstable();
            let mut expected = vec!["dhi.io", want];
            expected.sort_unstable();
            (entries != expected).then(|| {
                format!("{file}: check-pinned-bases exempts {entries:?}, want {expected:?}")
            })
        })
        .collect()
}

/// CI exempts exactly the shipped runtime base's canonical repository from the digest rule, and
/// the release the repository of the commit it builds, which the plan resolves (`base_repo`).
#[test]
fn the_tag_only_exemption_is_the_runtime_base() {
    let repository = runtime_repository(&meta::repo().read(DOCKERFILE));
    assert_eq!(repository, "docker.io/library/docker");
    let mut problems = tag_only_problems(CI, &workflow(CI), &repository);
    problems.extend(tag_only_problems(
        RELEASE,
        &workflow(RELEASE),
        "${{ needs.plan.outputs.base_repo }}",
    ));
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The negative control: the bare docker namespace, or a missing entry, is refused.
#[test]
fn a_wider_tag_only_exemption_is_recognized() {
    let ci = meta::repo().read(CI);
    for (from, to) in [
        (
            "            docker.io/library/docker\n",
            "            docker.io/library/docker\n            docker\n",
        ),
        (
            "            docker.io/library/docker\n",
            "            docker\n",
        ),
        ("            docker.io/library/docker\n", ""),
    ] {
        assert!(ci.contains(from), "{from:?} is gone from {CI}");
        let altered = yaml::parse(CI, &ci.replacen(from, to, 1))
            .unwrap_or_else(|problem| panic!("{problem}"));
        assert_eq!(
            tag_only_problems(CI, &altered, "docker.io/library/docker").len(),
            1,
            "{to:?}"
        );
    }
}

/// The musl target `make image-binary` builds for (`MUSL_TARGET`) is the one the build job adds to
/// the active toolchain in every mode, the one a recovered toolchain installs, and the one the
/// legacy fallback builds: a commit whose rust-toolchain.toml lists no musl target (v0.3.0 and
/// earlier) still builds.
#[test]
fn the_release_installs_the_musl_target_it_builds() {
    let target =
        repo_meta::toolchain::make_value(&meta::repo().read(".mk/image.mk"), "MUSL_TARGET")
            .expect(".mk/image.mk sets MUSL_TARGET");
    let release = workflow(RELEASE);
    let step = |name: &str| &steps(&release["jobs"][BUILD])[position(&release, BUILD, name)];
    let add = format!("rustup target add {target}");
    assert!(
        script(step(ADD_TARGET)).lines().any(|line| line == add),
        "the {BUILD} job never runs `{add}`"
    );
    assert_eq!(
        step(RECOVER)["with"]["rust-targets"].as_str(),
        Some(target.as_str()),
        "toolchain-recover's rust-targets"
    );
    assert!(
        script(step(COMPILE)).contains(&format!("--target {target} --bin swarm-rootless-docker")),
        "the legacy fallback does not build for {target}"
    );
    assert!(
        position(&release, BUILD, RECOVER) < position(&release, BUILD, ADD_TARGET)
            && position(&release, BUILD, ADD_TARGET) < position(&release, BUILD, COMPILE),
        "the musl target is not added after the toolchain recovery and before the build"
    );
}

/// The toolchain the tag records is the one the build job builds with: the publisher, which
/// records it, sets it up with the same steps and the same recovery.
#[test]
fn the_recorded_toolchain_is_the_one_that_builds() {
    let release = workflow(RELEASE);
    let step =
        |job: &str, name: &str| steps(&release["jobs"][job])[position(&release, job, name)].clone();
    assert_eq!(
        script(&step(BUILD, SET_UP_RUST)),
        script(&step(PUBLISHER, SET_UP_RUST))
    );
    let mut build = step(BUILD, RECOVER)["with"].clone();
    build
        .as_object_mut()
        .expect("toolchain-recover has inputs")
        .remove("rust-targets");
    assert_eq!(build, step(PUBLISHER, RECOVER)["with"]);
    assert!(
        position(&release, PUBLISHER, SET_UP_RUST) < position(&release, PUBLISHER, RECOVER)
            && position(&release, PUBLISHER, RECOVER) < position(&release, PUBLISHER, RECORD),
        "the toolchain is recorded before it is recovered"
    );
}

fn steps(job: &Value) -> &[Value] {
    job["steps"].as_array().map_or(&[], Vec::as_slice)
}

fn name_of(step: &Value) -> &str {
    step["name"].as_str().unwrap_or("a step with no name")
}

fn script(step: &Value) -> &str {
    step["run"].as_str().unwrap_or_default()
}

/// Where the step `name` is in the job `job` of `workflow`.
fn position(workflow: &Value, job: &str, name: &str) -> usize {
    steps(&workflow["jobs"][job])
        .iter()
        .position(|step| name_of(step) == name)
        .unwrap_or_else(|| panic!("the {job} job has no step {name:?}"))
}

fn push_step(workflow: &mut Value, job: &str, step: Value) {
    workflow["jobs"][job]["steps"]
        .as_array_mut()
        .unwrap_or_else(|| panic!("the {job} job has no steps"))
        .push(step);
}

/// Whether `job` of `workflow` holds anything worth stealing: a token that can write or mint an
/// identity (its own permissions, else the workflow's, else a default that may be either), an
/// environment, or a secret. `GITHUB_TOKEN` is no secret of its own: it is the token whose
/// permissions are read here.
fn privileged(workflow: &Value, job: &Value) -> bool {
    let permissions = match (&job["permissions"], &workflow["permissions"]) {
        (Value::Null, inherited) => inherited,
        (own, _) => own,
    };
    let writes = match permissions {
        Value::Object(scopes) => scopes.values().any(|access| access == "write"),
        Value::String(all) => all != "read-all",
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) => true,
    };
    writes
        || !job["environment"].is_null()
        || secrets_reaching(workflow, job)
            .iter()
            .any(|secret| secret != "github_token")
}

/// The secrets that reach `job` of `workflow`, in lowercase: the ones its own text or the
/// workflow's `env` names, and the ones it passes to a reusable workflow.
fn secrets_reaching(workflow: &Value, job: &Value) -> Vec<String> {
    let mut found = Vec::new();
    if !job["secrets"].is_null() {
        found.push("the ones it passes on".to_owned());
    }
    secrets_named(job, &mut found);
    secrets_named(&workflow["env"], &mut found);
    found
}

/// Adds the secrets the expressions anywhere in `node` read to `found`; a use of the `secrets`
/// context that is no plain `secrets.NAME` counts as all of them. GitHub ignores the case of both.
fn secrets_named(node: &Value, found: &mut Vec<String>) {
    match node {
        Value::Object(map) => map.values().for_each(|value| secrets_named(value, found)),
        Value::Array(items) => items.iter().for_each(|item| secrets_named(item, found)),
        Value::String(text) => {
            let secret = re(r"(?i)\bsecrets\b(?:\.(\w+))?");
            for expression in re(r"(?s)\$\{\{.*?\}\}").find_iter(text) {
                found.extend(
                    secret
                        .captures_iter(expression.as_str())
                        .map(|captures| captures.get(1).map_or("all", |name| name.as_str()))
                        .map(str::to_lowercase),
                );
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// Every build step in a privileged job of `workflow`: a shell command that names a build tool (an
/// image build that takes the built launcher excepted), an action only a build needs, or a cache,
/// which would hand it what another job's build wrote.
fn build_step_problems(workflow: &Value) -> Vec<String> {
    let tool = re(BUILD_TOOL);
    let mut problems = Vec::new();
    for (job_name, job) in workflow["jobs"].as_object().into_iter().flatten() {
        if !privileged(workflow, job) {
            continue;
        }
        for step in steps(job) {
            let at = format!("the privileged {job_name} job's step {:?}", name_of(step));
            // A command continued over several lines is one.
            for line in script(step)
                .replace("\\\n", " ")
                .lines()
                .filter(|line| !line.trim_start().starts_with('#'))
            {
                let prebuilt = line.contains(PREBUILT_CONTEXT) && !line.contains("--cache-");
                for found in tool.captures_iter(line) {
                    if !(prebuilt && found[1].starts_with("docker")) {
                        problems.push(format!("{at} runs {}", &found[1]));
                    }
                }
            }
            let uses = step["uses"].as_str().unwrap_or_default().to_lowercase();
            if BUILD_ACTIONS.iter().any(|action| {
                uses.starts_with(action) || (action.starts_with('/') && uses.contains(action))
            }) {
                problems.push(format!("{at} uses {uses}"));
            }
            for (action, input) in DEFAULT_CACHES {
                if uses.starts_with(action) && yaml::scalar_text(&step["with"][input]) != "false" {
                    problems.push(format!("{at} does not set {input}: false"));
                }
            }
            for input in CACHE_INPUTS {
                let value = &step["with"][input];
                if !value.is_null() && yaml::scalar_text(value) != "false" {
                    problems.push(format!("{at} sets {input}"));
                }
            }
        }
    }
    problems
}

/// What is wrong with the job that compiles the launcher: it may read the contents and nothing
/// else, holds no environment, secret or registry login, leaves no token in its checkout, and its
/// only cache is the release's own.
fn build_job_problems(workflow: &Value) -> Vec<String> {
    let job = &workflow["jobs"][BUILD];
    let mut problems = Vec::new();
    let permissions: BTreeMap<&str, &str> = job["permissions"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(scope, access)| (scope.as_str(), access.as_str().unwrap_or_default()))
        .collect();
    if permissions != BTreeMap::from([("contents", "read")]) {
        problems.push(format!("{BUILD} has permissions {permissions:?}"));
    }
    if !job["environment"].is_null() {
        problems.push(format!("{BUILD} runs in an environment"));
    }
    if !secrets_reaching(workflow, job).is_empty() {
        problems.push(format!("{BUILD} holds a secret"));
    }
    let mut compiles = false;
    for step in steps(job) {
        let uses = step["uses"].as_str().unwrap_or_default().to_lowercase();
        compiles |= script(step).contains(BUILD_COMMAND);
        if uses.starts_with("docker/login-action@") || script(step).contains("docker login") {
            problems.push(format!("{BUILD} logs in to a registry"));
        }
        if uses.starts_with("actions/checkout@")
            && step["with"]["persist-credentials"] != Value::Bool(false)
        {
            problems.push(format!("{BUILD} keeps its token in the checkout"));
        }
        if uses.starts_with("actions/cache")
            || (uses.starts_with("swatinem/rust-cache@")
                && (step["with"]["prefix-key"] != "release"
                    || !step["with"]["shared-key"].is_null()))
        {
            problems.push(format!(
                "{BUILD} uses a cache that is not the release's own"
            ));
        }
    }
    if !compiles {
        problems.push(format!("{BUILD} does not run {BUILD_COMMAND}"));
    }
    problems
}

/// The parts of the GitHub expression `condition` (its `${{ }}` wrapper removed) joined by
/// `operator` outside parentheses and quotes.
fn top_level<'condition>(condition: &'condition str, operator: &str) -> Vec<&'condition str> {
    let expression = condition.trim();
    let expression = expression
        .strip_prefix("${{")
        .and_then(|inner| inner.strip_suffix("}}"))
        .unwrap_or(expression);
    let mut parts = Vec::new();
    let (mut depth, mut quoted, mut start) = (0_i32, false, 0);
    for (at, character) in expression.char_indices() {
        match character {
            '\'' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth -= 1,
            _ if !quoted && depth == 0 && expression[at..].starts_with(operator) && at >= start => {
                parts.push(expression[start..at].trim());
                start = at + operator.len();
            }
            _ => {}
        }
    }
    parts.push(expression[start..].trim());
    parts
}

/// The terms `condition` requires all of: none when a top-level `||` lets it pass without them.
fn required(condition: &str) -> Vec<&str> {
    if top_level(condition, "||").len() > 1 {
        return Vec::new();
    }
    top_level(condition, "&&")
}

/// What is wrong with the conditions. The build job and every job after it write their own instead
/// of the implicit `success()`, which is false when any job before them failed, and so require the
/// success of each job they need; but none names the result of the build, which a recovery that
/// reuses every published image can do without. Nothing runs when the plan has nothing to release,
/// and nothing after the publisher on a dry run. The publisher downloads only what it needs, from a
/// build that succeeded, by the attempt that ran it.
fn condition_problems(workflow: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let jobs = yaml::jobs(workflow);
    let mut after = BTreeSet::from([BUILD.to_owned()]);
    loop {
        let before = after.len();
        for (name, job) in &jobs {
            if job.needs.iter().any(|need| after.contains(need)) {
                after.insert(name.clone());
            }
        }
        if after.len() == before {
            break;
        }
    }
    for name in &after {
        let condition = workflow["jobs"][name]["if"].as_str().unwrap_or_default();
        let terms = required(condition);
        let mut want = vec!["!cancelled()".to_owned()];
        want.extend(
            jobs[name]
                .needs
                .iter()
                .filter(|need| *need != BUILD)
                .map(|need| format!("needs.{need}.result == 'success'")),
        );
        want.push(if name == BUILD || name == PUBLISHER {
            "needs.plan.outputs.mode != 'none'".to_owned()
        } else {
            "!inputs.dry_run".to_owned()
        });
        for term in want {
            if !terms.contains(&term.as_str()) {
                problems.push(format!("{name} does not require {term}"));
            }
        }
        if condition.contains(&format!("needs.{BUILD}.")) {
            problems.push(format!(
                "{name} depends on the result of {BUILD}, which a recovery that builds nothing \
                 must survive"
            ));
        }
    }
    for (name, wanted) in [(BUILD, GATES), (PUBLISHER, GATES), (PUBLISHER, &[BUILD])] {
        for need in wanted {
            if !jobs[name].needs.iter().any(|found| found == need) {
                problems.push(format!("{name} does not need {need}"));
            }
        }
    }

    let publisher = &workflow["jobs"][PUBLISHER];
    let download = &steps(publisher)[position(workflow, PUBLISHER, DOWNLOAD)];
    let take = &steps(publisher)[position(workflow, PUBLISHER, TAKE)];
    for step in [download, take] {
        if !required(step["if"].as_str().unwrap_or_default())
            .contains(&"steps.decide.outputs.build == 'true'")
        {
            problems.push(format!("{:?} runs when nothing is built", name_of(step)));
        }
    }
    if !required(download["if"].as_str().unwrap_or_default())
        .contains(&format!("needs.{BUILD}.result == 'success'").as_str())
    {
        problems.push(format!(
            "{DOWNLOAD:?} takes the artifact of a build that failed"
        ));
    }
    if !download["with"]["name"]
        .as_str()
        .is_some_and(|name| name.ends_with(&format!("-${{{{ needs.{BUILD}.outputs.attempt }}}}")))
    {
        problems.push(format!("{DOWNLOAD:?} may take another attempt's artifact"));
    }
    problems
}

/// Whether `step` changes anything outside the run.
fn publishes(step: &Value) -> bool {
    step["uses"]
        .as_str()
        .is_some_and(|uses| uses.starts_with("actions/attest"))
        || [
            "push origin",
            "cosign sign",
            "imagetools create",
            "gh release create",
            r#""docker://$IMAGE_REPO@$digest" < /dev/null"#,
        ]
        .iter()
        .any(|command| script(step).contains(command))
}

/// What is wrong with the publisher's last checks: the wait for the audit, which nothing may skip,
/// comes first, then the look at the remote's tags and at the version's images, which only the
/// recovery of an existing tag skips, then the first step that publishes.
fn order_problems(workflow: &Value) -> Vec<String> {
    let publisher = steps(&workflow["jobs"][PUBLISHER]);
    let audit = position(workflow, PUBLISHER, AUDIT_WAIT);
    let mut problems = Vec::new();
    if publisher[audit]["with"]["job"] != "audit" {
        problems.push("the wait for the audit waits for something else".to_owned());
    }
    for tolerance in ["if", "continue-on-error"] {
        if !publisher[audit][tolerance].is_null() {
            problems.push(format!("the wait for the audit has {tolerance}"));
        }
    }
    let first = publisher
        .iter()
        .position(publishes)
        .unwrap_or_else(|| panic!("the {PUBLISHER} job publishes nothing"));
    for gate in [TAG_GATE, IMAGE_GATE] {
        let gate_at = position(workflow, PUBLISHER, gate);
        if publisher[gate_at]["if"] != GATE_CONDITION {
            problems.push(format!("{gate:?} does not run if: {GATE_CONDITION}"));
        }
        if !publisher[gate_at]["continue-on-error"].is_null() {
            problems.push(format!("{gate:?} has continue-on-error"));
        }
        if gate_at < audit {
            problems.push(format!("{gate:?} runs before the wait for the audit"));
        }
        if first < gate_at {
            problems.push(format!(
                "{:?} publishes before {gate:?}",
                name_of(&publisher[first])
            ));
        }
    }
    if first < audit {
        problems.push(format!(
            "{:?} publishes before the wait for the audit",
            name_of(&publisher[first])
        ));
    }
    problems
}

#[test]
fn no_privileged_job_builds() {
    let release = workflow(RELEASE);
    for job in [PUBLISHER, "publish", "finalize"] {
        assert!(
            privileged(&release, &release["jobs"][job]),
            "the {job} job is not read as privileged; the scan would check nothing"
        );
    }
    assert!(
        !privileged(&release, &release["jobs"][BUILD]),
        "the {BUILD} job is privileged"
    );
    let problems = build_step_problems(&release);
    assert!(problems.is_empty(), "{problems:#?}");
}

/// The negative control: each way to build in the publisher, added to the real workflow, is one
/// problem.
#[test]
fn a_build_step_in_the_publisher_is_refused() {
    let run = |script: &str| Value::from_iter([("run", script)]);
    let uses = |action: &str| Value::from_iter([("uses", action)]);
    let with = |action: &str, input: &str, value: Value| {
        Value::from_iter([
            ("uses", action.into()),
            ("with", Value::from_iter([(input, value)])),
        ])
    };
    for (step, want) in [
        (run("make image-binary"), "runs make"),
        (run("set -e\nif true; then make -C . x; fi"), "runs make"),
        (run("/usr/bin/make all"), "runs make"),
        (
            run("CARGO_TERM_COLOR=never cargo build --release"),
            "runs cargo",
        ),
        (
            run("SRD_IT=1 \\\n  cargo test --locked --test integration"),
            "runs cargo",
        ),
        (run("bash -c 'cargo zigbuild'"), "runs cargo"),
        (run("cargo-zigbuild zigbuild"), "runs cargo-zigbuild"),
        (run("zig cc main.c"), "runs zig"),
        (run("npm ci"), "runs npm"),
        (run("docker build ."), "runs docker build"),
        (
            run("docker buildx build \\\n  --file deployments/docker/Dockerfile \\\n  ."),
            "runs docker buildx build",
        ),
        (
            run(&format!(
                "docker buildx build {PREBUILT_CONTEXT} --cache-from type=gha ."
            )),
            "runs docker buildx build",
        ),
        (
            run(&format!(
                "docker buildx build {PREBUILT_CONTEXT} . && cargo build"
            )),
            "runs cargo",
        ),
        (
            uses("leinardi/gh-composite-actions/setup-zigbuild@0"),
            "uses leinardi/gh-composite-actions/setup-zigbuild@0",
        ),
        (uses("Swatinem/rust-cache@0"), "uses swatinem/rust-cache@0"),
        (
            uses("actions/cache/restore@0"),
            "uses actions/cache/restore@0",
        ),
        (
            uses("docker/build-push-action@0"),
            "uses docker/build-push-action@0",
        ),
        (
            uses("docker/setup-qemu-action@0"),
            "does not set cache-image: false",
        ),
        (
            uses("docker/setup-buildx-action@0"),
            "does not set cache-binary: false",
        ),
        (
            with("docker/setup-buildx-action@0", "cache-binary", true.into()),
            "does not set cache-binary: false",
        ),
        (
            with("owner/action@0", "cache-from", "type=gha".into()),
            "sets cache-from",
        ),
        (with("owner/action@0", "cache", true.into()), "sets cache"),
    ] {
        let mut release = workflow(RELEASE);
        push_step(&mut release, PUBLISHER, step.clone());
        let problems = build_step_problems(&release);
        assert_eq!(problems.len(), 1, "{step}: {problems:#?}");
        assert!(problems[0].contains(want), "{step}: {problems:#?}");
    }
    // A comment that only names a tool is no build.
    let mut release = workflow(RELEASE);
    push_step(
        &mut release,
        PUBLISHER,
        run("# make would fetch code\ndocker buildx imagetools inspect x"),
    );
    assert_eq!(build_step_problems(&release), Vec::<String>::new());
}

/// The negative control of what counts as privileged: the build job, given any one thing worth
/// stealing, is refused its own build.
#[test]
fn a_build_job_with_access_is_refused() {
    let edits: [(&str, Edit); 5] = [
        ("a write", &|release| {
            release["jobs"][BUILD]["permissions"]["packages"] = "write".into();
        }),
        ("an identity", &|release| {
            release["jobs"][BUILD]["permissions"]["id-token"] = "write".into();
        }),
        ("every write", &|release| {
            release["jobs"][BUILD]["permissions"] = "write-all".into();
        }),
        ("an environment", &|release| {
            release["jobs"][BUILD]["environment"] = "release".into();
        }),
        ("inherited secrets", &|release| {
            release["jobs"][BUILD]["secrets"] = "inherit".into();
        }),
    ];
    for (name, edit) in edits {
        let mut release = workflow(RELEASE);
        edit(&mut release);
        assert_privileged_build(name, &release);
    }
    for expression in [
        "${{ secrets.TOKEN }}",
        "${{ Secrets.TOKEN }}",
        "${{ secrets['TOKEN'] }}",
        "${{ toJSON(secrets) }}",
        "${{ secrets.GITHUB_TOKEN || secrets.TOKEN }}",
        "${{ format('{0}',\nsecrets.TOKEN) }}",
    ] {
        let mut release = workflow(RELEASE);
        release["jobs"][BUILD]["env"]["TOKEN"] = expression.into();
        assert_privileged_build(expression, &release);
        let mut release = workflow(RELEASE);
        release["env"]["TOKEN"] = expression.into();
        assert_privileged_build(&format!("{expression} for every job"), &release);
    }
    // The job's own token is as strong as its permissions: no privilege, but not handed to a build.
    let mut release = workflow(RELEASE);
    release["jobs"][BUILD]["env"]["TOKEN"] = "${{ secrets.GITHUB_TOKEN }}".into();
    assert!(!privileged(&release, &release["jobs"][BUILD]));
    assert_eq!(build_job_problems(&release), ["build holds a secret"]);
    // Text that only says the word reads no secret.
    let mut release = workflow(RELEASE);
    release["env"]["NOTE"] = "${{ github.sha }} holds no secrets".into();
    assert!(!privileged(&release, &release["jobs"][BUILD]));
}

/// The build job of `release` is read as privileged, and that is its one problem.
fn assert_privileged_build(name: &str, release: &Value) {
    assert!(
        build_step_problems(release)
            .iter()
            .any(|problem| problem.contains("the privileged build job")
                && problem.ends_with("runs make")),
        "{name} is not read as privileged"
    );
    let problems = build_job_problems(release);
    assert_eq!(problems.len(), 1, "{name}: {problems:#?}");
}

#[test]
fn the_build_job_holds_nothing() {
    let problems = build_job_problems(&workflow(RELEASE));
    assert!(problems.is_empty(), "{problems:#?}");
}

/// The negative control of the rest of the build job's rules.
#[test]
fn a_build_job_that_shares_state_is_refused() {
    let edits: [(&str, Edit); 5] = [
        ("has permissions {}", &|release| {
            release["jobs"][BUILD]["permissions"] = Value::Null;
        }),
        ("logs in to a registry", &|release| {
            let login = Value::from_iter([("uses", "docker/login-action@0")]);
            push_step(release, BUILD, login);
        }),
        ("keeps its token in the checkout", &|release| {
            let at = position(release, BUILD, "Checkout the commit to release");
            release["jobs"][BUILD]["steps"][at]["with"]["persist-credentials"] = Value::Null;
        }),
        ("a cache that is not the release's own", &|release| {
            let at = position(release, BUILD, "Cache the Rust build");
            release["jobs"][BUILD]["steps"][at]["with"] =
                Value::from_iter([("shared-key", "ci-static")]);
        }),
        ("does not run make image-binary", &|release| {
            let at = position(release, BUILD, COMPILE);
            release["jobs"][BUILD]["steps"][at]["run"] = "true".into();
        }),
    ];
    for (want, edit) in edits {
        let mut release = workflow(RELEASE);
        edit(&mut release);
        let problems = build_job_problems(&release);
        assert_eq!(problems.len(), 1, "{want}: {problems:#?}");
        assert!(problems[0].contains(want), "{want}: {problems:#?}");
    }
}

#[test]
fn the_conditions_hold_for_every_trigger_and_recovery() {
    let problems = condition_problems(&workflow(RELEASE));
    assert!(problems.is_empty(), "{problems:#?}");
}

/// `value`, a string, with its first `from` replaced by `to`.
fn replace(value: &mut Value, from: &str, to: &str) {
    let text = value.as_str().unwrap_or_default().to_owned();
    assert!(text.contains(from), "{from:?} is gone from {text:?}");
    *value = text.replacen(from, to, 1).into();
}

/// The negative control: each altered condition is refused, and the change is the one problem.
#[test]
fn a_condition_that_skips_or_publishes_too_much_is_refused() {
    let drop_term = |release: &mut Value, job: &str, term: &str| {
        replace(&mut release["jobs"][job]["if"], &format!("{term} && "), "");
    };
    for (job, term) in [
        (BUILD, "needs.ci-green.result == 'success'"),
        (PUBLISHER, "!cancelled()"),
        (PUBLISHER, "needs.ci-green.result == 'success'"),
        ("publish", "!cancelled()"),
        ("publish", "!inputs.dry_run"),
        ("finalize", "!cancelled()"),
        ("finalize", "!inputs.dry_run"),
        ("finalize", "needs.release.result == 'success'"),
    ] {
        let mut release = workflow(RELEASE);
        drop_term(&mut release, job, term);
        assert_eq!(
            condition_problems(&release),
            [format!("{job} does not require {term}")]
        );
    }
    let edits: [(&str, usize, Edit); 9] = [
        ("publish does not require !cancelled()", 4, &|release| {
            release["jobs"]["publish"]["if"] = Value::Null;
        }),
        (
            "release does not require needs.plan.result == 'success'",
            5,
            &|release| {
                replace(
                    &mut release["jobs"][PUBLISHER]["if"],
                    "${{ ",
                    "${{ github.event_name == 'schedule' || ",
                );
            },
        ),
        (
            "release does not require needs.plan.outputs.mode != 'none'",
            1,
            &|release| {
                replace(
                    &mut release["jobs"][PUBLISHER]["if"],
                    " && needs.plan.outputs.mode != 'none'",
                    "",
                );
            },
        ),
        ("release depends on the result of build", 1, &|release| {
            replace(
                &mut release["jobs"][PUBLISHER]["if"],
                " }}",
                " && needs.build.result == 'success' }}",
            );
        }),
        ("release does not need guard", 1, &|release| {
            release["jobs"][PUBLISHER]["needs"] = [BUILD, "plan", "ci-green"].into_iter().collect();
        }),
        ("\"Download the built launcher\" takes", 1, &|release| {
            let at = position(release, PUBLISHER, DOWNLOAD);
            replace(
                &mut release["jobs"][PUBLISHER]["steps"][at]["if"],
                " && needs.build.result == 'success'",
                "",
            );
        }),
        ("may take another attempt's artifact", 1, &|release| {
            let at = position(release, PUBLISHER, DOWNLOAD);
            replace(
                &mut release["jobs"][PUBLISHER]["steps"][at]["with"]["name"],
                "-${{ needs.build.outputs.attempt }}",
                "",
            );
        }),
        ("runs when nothing is built", 1, &|release| {
            let at = position(release, PUBLISHER, TAKE);
            release["jobs"][PUBLISHER]["steps"][at]["if"] = Value::Null;
        }),
        ("release does not need build", 1, &|release| {
            release["jobs"][PUBLISHER]["needs"] = GATES.iter().copied().collect();
            // Nothing else follows the build then, so no other condition is read.
        }),
    ];
    for (want, count, edit) in edits {
        let mut release = workflow(RELEASE);
        edit(&mut release);
        let problems = condition_problems(&release);
        assert_eq!(problems.len(), count, "{want}: {problems:#?}");
        assert!(
            problems.iter().any(|problem| problem.contains(want)),
            "{want}: {problems:#?}"
        );
    }
}

#[test]
fn the_last_checks_come_right_before_publishing() {
    let problems = order_problems(&workflow(RELEASE));
    assert!(problems.is_empty(), "{problems:#?}");
}

/// The negative control: a last check moved before the audit's wait, a step that publishes moved
/// before all of them, a wait for the audit that a condition can skip or that waits for another
/// job, and a look at the tags or the images that another condition skips or whose failure is let
/// through.
#[test]
fn a_late_or_optional_last_check_is_refused() {
    let before_audit = |release: &mut Value, name: &str| {
        let at = position(release, PUBLISHER, name);
        let audit = position(release, PUBLISHER, AUDIT_WAIT);
        let list = release["jobs"][PUBLISHER]["steps"]
            .as_array_mut()
            .unwrap_or_else(|| panic!("the {PUBLISHER} job has no steps"));
        let step = list.remove(at);
        list.insert(audit, step);
    };
    let edits: [(&str, usize, Edit); 6] = [
        ("\"Gate the tag\" runs before the wait", 1, &|release| {
            before_audit(release, TAG_GATE);
        }),
        ("are absent\" runs before the wait", 1, &|release| {
            before_audit(release, IMAGE_GATE);
        }),
        (
            "\"Push the tag\" publishes before the wait",
            3,
            &|release| {
                before_audit(release, "Push the tag");
            },
        ),
        (
            "\"Copy the images to GHCR by digest\" publishes before the wait",
            3,
            &|release| {
                before_audit(release, "Copy the images to GHCR by digest");
            },
        ),
        ("the wait for the audit has if", 1, &|release| {
            let at = position(release, PUBLISHER, AUDIT_WAIT);
            release["jobs"][PUBLISHER]["steps"][at]["if"] = "inputs.dry_run".into();
        }),
        ("waits for something else", 1, &|release| {
            let at = position(release, PUBLISHER, AUDIT_WAIT);
            release["jobs"][PUBLISHER]["steps"][at]["with"]["job"] = "build".into();
        }),
    ];
    for (want, count, edit) in edits {
        let mut release = workflow(RELEASE);
        edit(&mut release);
        let problems = order_problems(&release);
        assert_eq!(problems.len(), count, "{want}: {problems:#?}");
        assert!(
            problems.iter().any(|problem| problem.contains(want)),
            "{want}: {problems:#?}"
        );
    }
    for gate in [TAG_GATE, IMAGE_GATE] {
        for (key, value, want) in [
            (
                "if",
                Value::from("env.DRY_RUN == 'true'"),
                format!("{gate:?} does not run if: {GATE_CONDITION}"),
            ),
            (
                "if",
                Value::Null,
                format!("{gate:?} does not run if: {GATE_CONDITION}"),
            ),
            (
                "continue-on-error",
                true.into(),
                format!("{gate:?} has continue-on-error"),
            ),
        ] {
            let mut release = workflow(RELEASE);
            let at = position(&release, PUBLISHER, gate);
            release["jobs"][PUBLISHER]["steps"][at][key] = value;
            assert_eq!(order_problems(&release), [want]);
        }
    }
}

/// What is wrong with the runners of the two jobs that share the integration tests: the binary links
/// the glibc of the one that compiled it, so both name one fixed Ubuntu release.
fn runner_problems(workflow: &Value) -> Vec<String> {
    let fixed = re(r"^ubuntu-\d+\.\d+$");
    let runner = |job: &str| {
        workflow["jobs"][job]["runs-on"]
            .as_str()
            .unwrap_or_default()
    };
    let mut problems = Vec::new();
    if !fixed.is_match(runner(BUILD)) {
        problems.push(format!("{BUILD} runs on {:?}", runner(BUILD)));
    }
    if runner(PUBLISHER) != runner(BUILD) {
        problems.push(format!(
            "{PUBLISHER} runs on {:?}, {BUILD} on {:?}",
            runner(PUBLISHER),
            runner(BUILD)
        ));
    }
    problems
}

/// The integration tests run on the Ubuntu release they were compiled on; the negative control moves
/// each job, and both, back to the label GitHub moves.
#[test]
fn the_integration_tests_run_where_they_were_compiled() {
    assert_eq!(runner_problems(&workflow(RELEASE)), Vec::<String>::new());
    for (jobs, count) in [
        (&[PUBLISHER][..], 1),
        (&[BUILD, PUBLISHER], 1),
        (&[BUILD], 2),
    ] {
        let mut release = workflow(RELEASE);
        for job in jobs {
            release["jobs"][job]["runs-on"] = "ubuntu-latest".into();
        }
        let problems = runner_problems(&release);
        assert_eq!(problems.len(), count, "{jobs:?}: {problems:#?}");
    }
}

/// The publisher runs the full suite without make and cargo, so the commands it writes out must stay
/// the ones the make targets run, on the tests the build job compiled for exactly that case.
#[test]
fn the_full_suite_runs_what_the_make_targets_run() {
    let makefile = meta::repo().read(".mk/image.mk");
    for recipe in [
        r#"	scripts/image-test.sh "$(IMAGE)" "$(ROOTLESS_UID)" "$(ROOTLESS_GID)" $(if $(IMAGE_TEST_BINARY),"$(IMAGE_TEST_BINARY)")"#,
        r#"	SRD_IT=1 SRD_IT_IMAGE="$(IMAGE)" $(CARGO) test --locked --test integration -- --test-threads=1"#,
    ] {
        assert!(
            makefile.lines().any(|line| line == recipe),
            ".mk/image.mk no longer runs {recipe:?}: change the release's full suite with it"
        );
    }
    let release = workflow(RELEASE);
    let suite = &steps(&release["jobs"][PUBLISHER])[position(&release, PUBLISHER, FULL_SUITE)];
    for command in [
        r#"scripts/image-test.sh "$IMAGE" "$uid" "$gid" < /dev/null"#,
        r#"SRD_IT=1 SRD_IT_IMAGE="$IMAGE" "$RUNNER_TEMP/built/integration-tests" --test-threads=1 < /dev/null"#,
    ] {
        assert!(
            script(suite).lines().any(|line| line.trim() == command),
            "{FULL_SUITE:?} does not run {command}"
        );
    }
    assert!(
        required(suite["if"].as_str().unwrap_or_default()).contains(&"env.FULL_SUITE == 'true'")
    );
    assert_eq!(
        release["jobs"][PUBLISHER]["env"]["FULL_SUITE"],
        "${{ needs.plan.outputs.full_suite }}"
    );
    let compile = &steps(&release["jobs"][BUILD])[position(&release, BUILD, COMPILE_TESTS)];
    assert_eq!(compile["if"], "needs.plan.outputs.full_suite == 'true'");
    assert!(script(compile).contains("cargo build --locked --test integration "));
}

const LAUNCHER: &str = "swarm-rootless-docker";
const TESTS: &str = "integration-tests";

/// Runs the step that takes the built launcher, as the real workflow writes it, for a build job
/// that ended `build_result` and handed over `built` (each file reads "built NAME"), after `tamper`
/// changed the downloaded files: whether it succeeded, its output, and the directory it ran in. The
/// digests are the ones the build job's own step records.
fn take(
    build_result: &str,
    built: &[&str],
    full_suite: bool,
    tamper: Tamper,
) -> (bool, String, ScratchRepo) {
    let release = workflow(RELEASE);
    let run = |job: &str, name: &str| {
        script(&steps(&release["jobs"][job])[position(&release, job, name)]).to_owned()
    };
    let dir = ScratchRepo::new();
    for name in built {
        dir.write(&format!("temp/built/{name}"), &format!("built {name}\n"));
    }
    let record = format!(
        "export RUNNER_TEMP=temp GITHUB_OUTPUT=\"$PWD/recorded\"\n{}",
        run(BUILD, DIGESTS)
    );
    dir.write("record.sh", &record);
    let (passed, output) = dir.run(Path::new("bash"), &["record.sh"]);
    assert!(passed, "{output}");
    let recorded = dir.read("recorded");
    // A job that did not succeed hands over no output.
    let sums = if build_result == "success" {
        recorded
            .strip_prefix("sha256sums<<EOF\n")
            .and_then(|text| text.strip_suffix("EOF\n"))
            .unwrap_or_else(|| panic!("the output is not one sha256sums value: {recorded}"))
    } else {
        ""
    };
    // What an artifact does to the executable bit.
    let (passed, output) = dir.run(Path::new("bash"), &["-c", "chmod 0644 temp/built/*"]);
    assert!(passed, "{output}");
    tamper(&dir);
    dir.write(
        "take.sh",
        &format!(
            "export BUILD_RESULT='{build_result}' BUILT=temp/built BUILT_SHA256SUMS='{sums}' \
             FULL_SUITE={full_suite} GITHUB_OUTPUT=output LC_ALL=C\n{}",
            run(PUBLISHER, TAKE)
        ),
    );
    let (passed, output) = dir.run(Path::new("bash"), &["take.sh"]);
    (passed, output, dir)
}

/// The launcher lands where the image build's context expects it, executable, with the sha256 the
/// smoke test compares; with the full suite, so do the integration tests.
#[test]
fn the_built_launcher_is_taken_as_it_was_built() {
    for full_suite in [false, true] {
        let built: &[&str] = if full_suite {
            &[LAUNCHER, TESTS]
        } else {
            &[LAUNCHER]
        };
        let (passed, output, dir) = take("success", built, full_suite, &|_| ());
        assert!(passed, "{output}");
        let mut files = vec![(format!("target/image-context/out/{LAUNCHER}"), LAUNCHER)];
        if full_suite {
            files.push((format!("temp/built/{TESTS}"), TESTS));
        }
        for (path, name) in files {
            assert_eq!(dir.read(&path), format!("built {name}\n"));
            let mode = std::fs::metadata(dir.path().join(&path))
                .unwrap_or_else(|error| panic!("{path}: {error}"))
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111, "{path} is not executable: {mode:o}");
        }
        let (passed, sum) = dir.run(
            Path::new("bash"),
            &[
                "-c",
                &format!("sha256sum < temp/built/{LAUNCHER} | cut -d' ' -f1"),
            ],
        );
        assert!(passed, "{sum}");
        assert_eq!(dir.read("output"), format!("sha256={sum}"));
    }
}

/// The negative control: an image that must be built stops the run when the build job did not
/// succeed, even beside an artifact of an earlier attempt, and when a file is not the one the build
/// job recorded, or is missing.
#[test]
fn a_launcher_the_build_job_did_not_hand_over_is_refused() {
    for build_result in ["failure", "cancelled", "skipped", ""] {
        let (passed, output, _) = take(build_result, &[LAUNCHER, TESTS], true, &|_| ());
        assert!(!passed, "{build_result:?} passed: {output}");
        assert!(
            output.contains(&format!("which ended '{build_result}'")),
            "{output}"
        );
    }
    for name in [LAUNCHER, TESTS] {
        let path = format!("temp/built/{name}");
        let tampers: [(&str, Tamper); 2] = [
            ("is not the one the build job recorded", &|dir| {
                dir.write(&path, "other bytes\n");
            }),
            ("No such file or directory", &|dir| {
                std::fs::remove_file(dir.path().join(&path))
                    .unwrap_or_else(|error| panic!("{path}: {error}"));
            }),
        ];
        for (want, tamper) in tampers {
            let (passed, output, _) = take("success", &[LAUNCHER, TESTS], true, tamper);
            assert!(!passed, "{name}, {want}: {output}");
            assert!(output.contains(want), "{name}, {want}: {output}");
        }
    }
    // A full suite without its tests: the build job recorded none.
    let (passed, output, _) = take("success", &[LAUNCHER], true, &|_| ());
    assert!(!passed, "a missing {TESTS} passed: {output}");
}
