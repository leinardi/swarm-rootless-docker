# AGENTS.md

## What this is

A container image plus a small Rust launcher that gives a Docker Swarm service its **own dedicated
rootless Docker daemon** on the same node, without ever exposing the host's Docker daemon to that
consumer. The launcher runs as an unprivileged Swarm service with only the host socket, and creates
and supervises the daemon container from its own image digest, so Swarm owns the lifecycle and image
updates and rollbacks reach the daemon. The daemon container always gets one fixed security profile
(no `--privileged`, no added capabilities beyond `SETUID`/`SETGID`, no host namespaces).

**State:** the launcher, the image, the integration tests and the release workflow are in place;
the first release is next. [`README.md`](README.md) is the user-facing contract: keep it in step
with what the code does. [`docs/architecture.md`](docs/architecture.md) explains the launcher's
lifecycle and ownership rules, [`docs/release.md`](docs/release.md) the releases and their
recovery, [`docs/testing.md`](docs/testing.md) the test layers.

## Common commands

```bash
make rust-build    # cargo build --workspace --all-targets --all-features --locked, unstamped
make rust-test     # cargo test --workspace --locked (the meta-tests in meta/ included)
make rust-fmt      # cargo fmt --all; rust-fmt-check only checks
make rust-clippy   # cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
make verify        # verify-rust: rust-build, rust-fmt-check, rust-clippy, rust-test and rust-doc
make rust-doc      # cargo doc --workspace --all-features --no-deps --locked, warnings as errors
make rust-run ARGS="--version"   # run with SWARM_ROOTLESS_DOCKER_VERSION/_COMMIT/_DATE set from git
make rust-deny     # cargo deny --workspace check: advisories, licences, bans, sources (network)
make rust-deny-offline   # licences, bans, sources only, --frozen (after cargo fetch --locked)
make audit-deps    # cargo deny check advisories (network required)
make check         # pre-commit on all files: rustfmt, clippy, tests, droast, dclint, linters
make check-stage   # pre-commit on the staging area only
make help          # lists every target
```

Before calling a change done, run the rows of the [validation matrix](#validation-matrix) that
match it.

Single test (an integration test is named by its file):

```bash
cargo test --locked -p meta --test toolchain
```

The Makefile pulls shared snippets from `leinardi/make-common@v1` into `.mk/` on first run. To
refresh: `make mk-common-update`. The Rust targets are make-common's `rust.mk`, set up in the
Makefile's project config (`RUST_STAMP_PREFIX`). Project targets live in the
local `.mk/*.mk` files listed in `MK_LOCAL_FILES` (`verify.mk`, `audit-deps.mk`, `image.mk`),
never as recipes in the Makefile.

The image and its integration tests:

```bash
make image-build            # the 568 variant (ROOTLESS_UID/ROOTLESS_GID); needs a dhi.io login
make image-binary           # the static launcher the release ships, into target/image-context/out
make image-build-prebuilt   # the image from that binary: the release's packaging path, no dhi.io
make image-test             # the built image without a daemon (IMAGE_TEST_BINARY: compare its binary)
make image-build-test       # image-build, then image-test (ordered, safe under make -j)
make integration-test       # tests/integration.rs on this Docker; needs the AppArmor sysctl at 0
```

In CI, `ci-result` is the one required check of CI, and the one the release gates on: it needs
`changes`, `pre-commit-all`, `conventional-commits`, `workflow-scripts`, `rust`, `audit` and
`image` (`ci.yaml`; `meta/tests/ci_gates.rs` holds it to every job but the reviewdog ones, which
only annotate pull requests). `rust` runs cargo-deny's licences, bans and sources offline
(`make rust-deny-offline`); `audit` runs the full `make rust-deny`, advisories included, only on a
pull request that changes an input of it or a path the rules do not know (`changes`). `image` tests
the release's packaging path for every variant: `make image-build-prebuilt`, `make image-test` with
`IMAGE_TEST_BINARY` (the image's launcher must be that binary), and the integration tests; it needs
no secret, and a pull request that changes only documentation skips it (`changes`).
`workflow-scripts` runs the release script's tests:

```bash
bash .github/scripts/release-plan.test.sh    # the release plan, against scratch repositories
```

Releases are cut by `release.yaml`: daily on a schedule, or dispatched on `main` (with an
explicit version for the first one, and a dry run first). `release-plan.sh` decides what a run
releases: HEAD as a new version, the latest release's own commit as a patch when upstream's base
has a new digest, the finishing of a release that failed part-way, or nothing. Whatever it picks,
`ci-result` must be green on that exact commit (gh-composite-actions' `require-ci-green`), and
the release runs a smoke test and the Trivy gate rather than the suites CI ran, except in base
mode and for a base digest no release was built on, where it runs the whole image suite
([`docs/release.md`](docs/release.md)). Its `build` job compiles the launcher with
`contents: read` and no secret; the jobs that can write take it by sha256 and run no cargo, zig or
make (`meta/tests/release.rs`).

## Layout

A Cargo workspace: the root package `swarm-rootless-docker` (the binary) and `meta`.
`rust-toolchain.toml` pins the toolchain (release, components and target; CI installs it with
`rustup toolchain install`), `rustfmt.toml` and `clippy.toml` sit at the root,
`deny.toml` configures cargo-deny, and the lint set is `[workspace.lints]` in the root
`Cargo.toml`.

- `src/` — the one binary. `main.rs` runs the mode `cli.rs` parses: `launcher/` (the `launch` mode
  and the probe run), `daemon/` (the `daemon` and `daemon-health` modes), `probe/` (the host-side
  checks, NFSv4 ACL decoding included) and `status/` (the status socket the `healthcheck` mode
  asks). Around them: `config/` (every flag as a validated type), `spec/` (each container the
  launcher creates, from one function, and the labels), `node/` (the node lock and stale rules),
  `docker/` (the Docker API behind a trait: bollard through rust-common's `docker-client`, and the
  recording fake for tests), `mounts/`
  (where a host path lies, from `mountinfo`), `socket/`, `output.rs` (stdout and stderr off the
  runtime), `logger.rs` and `version.rs`.
- `tests/integration/` — the integration tests against the built image (`docs/testing.md`);
  `testdata/nfs4/` — NFSv4 ACL fixtures captured on the target node.
- `deployments/docker/` — the `Dockerfile` (the shipped image) and `docker-compose.yaml` (the
  Swarm stack example the README walks through).
- `meta/` — the repository meta-tests, `publish = false`: `meta/tests/toolchain.rs` (the Rust line
  and the exact Rust release, ShellCheck one value, Trivy never pinned, no vacuous flags),
  `dockerfiles.rs` (the image's stages and runtime rules), `release.rs` (no Docker major outside the
  Dockerfile, the image workflows agree on the variants, every variant scanned, no build in a
  release job that can write), and
  `workspace_lints.rs` (every member opts into the workspace lints), `ci_gates.rs` (which CI jobs
  a change may skip: the rules in `.github/ci-changes.rules`, and the workflow wiring that applies
  them; `ci-result` needs every job but the reviewdog ones),
  `rust_common_pins.rs` (the rust-common pins are `vX.Y.Z` tags with the matching `version`, one
  tag throughout) and `rust_common_boundary.rs` (one package per crate at rust-common's boundary,
  taken through its re-export). Most run
  rust-common's `repo-meta` checks with this repository's parameters, beside the rules that are
  its own.
  `meta/src/lib.rs` holds what they share: `repo()`, the repository under test.
- `.github/workflows/` — `ci.yaml` (the gates and `ci-result`), `release.yaml` (plan, compile the
  launcher in an unprivileged job, build, test and scan each variant, tag, publish to GHCR with
  provenance and a cosign signature, move the floating tags), `scheduled-scan.yaml` (weekly: the
  images behind the floating tags, a pull request refreshing the `.trivyignore.yaml` entries that
  expire within ten days, and cargo-deny), `pre-commit-warmup.yaml` (refreshes the pre-commit
  cache on `main`) and `ai-review.yaml` (ai-code-review on every pull request, set up in
  `.ai-code-review.yaml`; [Pull request reviews](#pull-request-reviews)). `.github/scripts/` holds
  the release's own script and its tests, `release-plan.sh` (what to release), and
  `.github/ci-changes.rules` what each changed path needs in CI. The shared steps come from
  `leinardi/gh-composite-actions`, pinned by SHA: `ci-changes`
  (which path-gated jobs a CI run needs), `ci-result` (the required check's verdict),
  `require-ci-green`, `require-job-success`, `check-pinned-bases`, `trivy-gate` (the Trivy gate,
  with the base diff in base mode), `trivyignore-refresh` (the expiring entries' pull request,
  through a GitHub App token: `vars.TRIVYIGNORE_APP_CLIENT_ID`,
  `secrets.TRIVYIGNORE_APP_PRIVATE_KEY`), `toolchain-record`/`toolchain-recover`, `setup-svu`,
  `setup-cargo-deny` and `setup-shellcheck` (the pinned ShellCheck droast's required bridge runs).
  `.trivyignore.yaml` lists the scans' accepted findings.
- `droast.toml` — the Dockerfile Roast policy (the seven required OCI labels, strict labels, a
  required ShellCheck bridge); `.dclintrc` — the Compose lint rules.
- `.license-headers.conf` — which files carry the license header and its text, for make-common's
  `check-license-headers` hook.
- `scripts/` — `image-test.sh` (`make image-test`), `hooks/rustfmt-on-edit.sh` (the Claude Code
  edit hook in `.claude/settings.json`) and make-common's `bootstrap-mk-common.sh`.

### Generated or vendored: never hand-edit

- `.mk/{help,password,pre-commit,rust}.mk`, `.mk/.mk-common-version` and
  `scripts/bootstrap-mk-common.sh`: fetched from make-common; refresh them with
  `make mk-common-update`, and port a change upstream.
- `Cargo.lock`: written by cargo; change it with `cargo update -p <crate>`, never by hand.

### Shared crates (rust-common)

`repo-meta` and `testenv-core` (the meta crate's dependencies, default features), `tracing-setup`
(the logger's subscriber, written to its `Lane`; the root `[dev-dependencies]` add its `testing`
feature for the logger tests' `Capture`), `service-kit` (`buildinfo!` only, no features) and
`docker-client` (feature `attach`) come from
[leinardi/rust-common](https://github.com/leinardi/rust-common), a git dependency pinned by
release tag (`tag`, with `version` the tag's `<major>.<minor>`) in the root `Cargo.toml`'s
`[workspace.dependencies]`.
Each member opts in with `<name>.workspace = true`.

The current pin is `v5.0.0`. <!-- rust-pin-current -->

- **A behaviour difference is a parameter of the shared crate**, passed from here, never a fork of
  its code into this repository. A fix to shared code lands in rust-common first, then reaches here
  by moving the `tag`.
- **Moving the `tag`** needs the network: `make rust-pin-bump TAG=vX.Y.Z` rewrites `tag` and
  `version` on every rust-common line and the current-pin line above, re-resolves `Cargo.lock`
  and fails unless only rust-common's packages moved. Commit the `Cargo.toml` and `Cargo.lock`
  changes together. `deny.toml` allow-lists the source (`allow-git`); it changes with the URL.
  `make rust-deny` checks every workspace member's graph (`--workspace`), the meta crate's
  rust-common crates included.
- **A crate whose types cross rust-common's API comes through its re-export**, never a declaration
  of its own: bollard as `docker_client::bollard`, tracing-subscriber (the logger's `MakeWriter`)
  as `tracing_setup::tracing_subscriber`. Two copies compile apart and fail at the boundary with
  E0277 or E0308; `meta/tests/rust_common_boundary.rs` holds each to one package (CI runs it
  before the build).
- **Local work on a shared crate** uses an uncommitted
  `[patch."https://github.com/leinardi/rust-common"]` table in the root `Cargo.toml`, one
  `<name> = { path = "../rust-common/crates/<name>" }` line per crate the workspace names (a
  patched crate's own rust-common dependencies are path dependencies there, so they follow). The
  patch re-locks the crates, so refresh `Cargo.lock` once without `--locked` (`cargo fetch`). When
  done, remove the table and `git checkout Cargo.lock`: neither the table nor the patched lock is
  ever committed, since CI and the image build cannot see the path.

This repository's intentional differences from the other Rust services:

- **`docker-client`, not rust-common's `docker-engine`:** the launcher was never a Go port, so it
  has no Go client's wire behaviour to keep. It uses `docker-client` (feature `attach`) for the
  connection, the whole-call bound, the error kinds and the attach and wait pumps, and bollard
  comes through it (`docker_client::bollard`); the `DockerApi` trait, its own types and
  `DockerError` stay here.
- **No wall-clock ban** (no go-clock, no `disallowed_methods` for `SystemTime`): the launcher's own
  code reads no calendar time (only the log timestamps do, through tracing-subscriber); its
  deadlines are monotonic, and the launcher and node tests drive the timers with the paused tokio
  clock.

## Validation matrix

Run before considering an edit done. `make check` applies to every row.

| You edited | Run |
| --- | --- |
| `**/*.rs` | `make verify`, then `make check-stage` |
| `Cargo.toml`, `meta/Cargo.toml`, `Cargo.lock`, `deny.toml` | `make verify`, `make rust-deny` (network; the commit hook runs it too), `cargo test --locked -p meta --test toolchain --test workspace_lints` |
| the rust-common `tag` in the root `Cargo.toml` | `cargo fetch` (only rust-common lines change in `Cargo.lock`), then `make verify` and `make rust-deny`, with the network ([Shared crates](#shared-crates-rust-common)); the `[patch]` table and a patched `Cargo.lock` are never committed |
| `rust-toolchain.toml`, `clippy.toml`, `rustfmt.toml` | `make verify`, `cargo test --locked -p meta --test toolchain` |
| `.license-headers.conf` | `pre-commit run check-license-headers --all-files --verbose` |
| `scripts/hooks/rustfmt-on-edit.sh` | shellcheck (in `make check`); run it once by editing a `.rs` file in Claude Code |
| `droast.toml`, `.dclintrc` | `make check` (droast and dclint) |
| `deployments/docker/Dockerfile`, `scripts/image-test.sh` | `make image-build-test`, `cargo test --locked -p meta --test dockerfiles --test release`; a new Docker major also updates the README and the Compose example (the release meta test names them) |
| `tests/integration/**`, the launcher's behaviour | `make integration-test` (the AppArmor sysctl at 0 for the run, then back to 1; `docs/testing.md`) |
| `deployments/docker/docker-compose.yaml` | `make check` (dclint); `docker stack config -c deployments/docker/docker-compose.yaml` with `DOCKER_GID` set; keep the README's deployment section in step |
| `.github/workflows/**`, `.github/actions/**`, `.github/dependabot.yml` | `pre-commit run actionlint --all-files`, `cargo test --locked -p meta --test toolchain --test release --test ci_gates`; reason through each trigger the workflow has (pull request, push, dispatch, schedule) and keep `ci-result`'s `needs` and `jobs` complete; for `release.yaml`, dispatch a dry run |
| `.github/scripts/**` | `bash .github/scripts/<script>.test.sh` for each script changed, `cargo test --locked -p meta --test release` |
| `.github/ci-changes.rules` | `cargo test --locked -p meta --test ci_gates`; keep the skip rules in [Conventions](#conventions-worth-knowing) and `docs/release.md#what-ci-proves` true |
| `.trivyignore.yaml` | every entry scoped to paths (an Alpine package, which has none, to `purls`), with a statement and an `expired_at` about a month out (more than ten days, or the scheduled scan's `trivyignore-refresh` proposes it again); scan the image with the latest Trivy and this file, as trivy-gate does (`trivy image --ignore-unfixed --severity HIGH,CRITICAL --ignorefile .trivyignore.yaml`) |
| `.pre-commit-config.yaml`, `Makefile`, `.mk/**` | `make check`, `cargo test --locked -p meta --test toolchain`, `make help`; a hook that needs a system tool also gets it in `ci.yaml`'s `pre-commit-all` |
| `scripts/bootstrap-mk-common.sh`, the make-common `.mk` files | never by hand: port the change to make-common, then `make mk-common-update` and `make help` |
| `meta/**` | `SWARM_ROOTLESS_DOCKER_REQUIRE_TOOLS=1 cargo test --locked -p meta` |
| `**/*.md`, `.agents/skills/**` | `pre-commit run markdownlint-cli2 --all-files` (relative links and fragments, prose wrapped at 100 columns; without `--all-files`, pre-commit hides unstaged edits from the hook) |

## Rust coding rules

Use the maintainer's user-level Rust skills for general coding guidance. The lints live once,
in `[workspace.lints]` of the root `Cargo.toml`, with their settings in `clippy.toml`; every member
declares `[lints] workspace = true`, and every lint and test command runs workspace-wide. In short:

- **Lint baseline:** `unsafe_code` is forbidden; `clippy::pedantic` warns, and clippy runs with
  `-D warnings`.
- **Suppressions:** only `#[expect(lint, reason = "...")]`. `#[allow]` is denied
  (`allow_attributes`), and so is a suppression without a reason. The reason says why the fix does
  not apply here, not which lint fired.
- **No panics outside tests:** `unwrap_used` and `expect_used` are denied (tests may use both).
  Return an error, one `thiserror` enum per module.
- **No direct printing:** `print_stdout` and `print_stderr` are denied. Log through `tracing`; the
  version output is an explicit `writeln!` to stdout.
- **Exhaustive matches:** `wildcard_enum_match_arm` is denied: a match on an enum names every
  variant.
- **Descriptive names:** `min_ident_chars` refuses single-letter names. Prefer `index`, `state`,
  `container_id`.
- **Item order:** public items before private ones within an `impl`.
- **Tests:** unit tests sit in a `#[cfg(test)] mod tests` beside the code (or a `tests.rs` in the
  module directory). Timers are driven by the paused tokio clock, not by sleeping. A test ported
  from swarm-device-access (Go) carries a doc comment naming the Go test it replaces
  (``/// Go: `TestRun_CallOrder` ``).

## Conventions worth knowing

- **Fail closed.** An empty, unknown or malformed flag, label or probe result refuses; it never
  falls back to a wider daemon profile, and the launcher never touches a container it does not
  provably own.
- **Only `changes` decides a path-based skip.** gh-composite-actions' `ci-changes` (ci.yaml's
  `changes` job) matches the changed paths of the merge commit a pull request run checked out with
  the base commit's `.github/ci-changes.rules`.
  - It fails closed: a path no rule matches, a diff it cannot establish, or a change of the rules
    themselves runs every job, `audit` included. A new top-level file needs a rule
    (`meta/tests/ci_gates.rs`).
  - `image` is skipped only on a pull request whose every path has a `none` rule. Nothing the image
    checks or the integration tests read may have one.
  - `audit` is skipped when no changed path has a `deps` rule, so a new input of `make rust-deny`
    needs one.
  - `rust` is never skipped: it runs on a documentation pull request too.
  - If `changes` fails or gives no output, the gated jobs run: their condition is `!cancelled()` and
    `!= 'false'`. The run still fails, because `ci-result` (`if: always()`) needs `changes` to
    succeed, and it accepts a skip only on an explicit lowercase `false`.
  - Off pull requests `conventional-commits` keeps its own exception. A normal push to `main`
    skips exactly `audit` (the release runs its own) and `conventional-commits`; it never skips
    `image`.
- **The Rust caches** have one writer each, on `main` only: `ci` (the `rust` job; `pre-commit-all`
  restores it), `ci-static` (the `image` job) and the release's own (`prefix-key: release`, its
  `build` job). A release job that can write restores no Actions cache. Never a `key` beside
  `shared-key`, which rust-cache ignores. CI and the pre-commit warm-up name one exact Python
  release, since it is part of the pre-commit cache's key.
- **Version strings:** `src/version.rs` reads `SWARM_ROOTLESS_DOCKER_VERSION`,
  `SWARM_ROOTLESS_DOCKER_COMMIT` and `SWARM_ROOTLESS_DOCKER_DATE` at compile time (service-kit's
  `buildinfo!`), falling back to `dev`, `none` and `unknown`; an empty variable stamps the empty
  string, and `long()` formats the version line here. `make rust-run` sets them from git, the date
  from HEAD's commit (make-common's `.mk/rust.mk`, with `RUST_STAMP_PREFIX := SWARM_ROOTLESS_DOCKER`
  and `BUILD_DATE` in the Makefile), and so do `make rust-dist`, `make image-binary` and
  `make image-build-prebuilt`; `make rust-build` builds unstamped, as the tests do
  (`RUST_BUILD_ENV :=`).
- Every Rust and shell file, the Makefile and the repo-local `.mk` fragments carry the MIT license
  header, with the year of the file's first commit (copy it from any Rust or shell file, or use the
  IntelliJ MIT copyright profile in `.idea/copyright/`). The `check-license-headers` pre-commit hook,
  from make-common, checks the whole tree with `.license-headers.conf`; the make-common files are
  exempt.
- `SWARM_ROOTLESS_DOCKER_REQUIRE_TOOLS=1` (set by the `rust` CI job) turns a missing external tool
  a unit test drives (`setfacl`, in the probe's tests) into a failure instead of a skip.
- Pin every action and reusable workflow by full commit SHA, with the version in a trailing comment
  (`@<sha> # vX.Y.Z`). The one exception is ai-code-review in `ai-review.yaml`, the maintainer's own,
  at `@v1`. Give every workflow a top-level `permissions: contents: read`, and widen it only on the
  job that needs more. Pass `${{ }}` expressions into `run:` scripts through `env:`.
- `.serena/` is Serena's own config and memories; pre-commit excludes it.

## Markdown

Prose wraps at 100 columns (markdownlint `line-length`, `.editorconfig`); tables, code blocks and
headings may run longer. Never wrap inside a table, a code block or a link target.

## Project skills

Skills live in `.agents/skills/` (symlinked as `.claude/skills`). Load them before the work, not
after review:

- `adversarial-review` — for any review request ("review my diff", "is this ready to merge").

## Pull request reviews

[ai-code-review](https://github.com/leinardi/ai-code-review) reviews every pull request with Claude
(`.github/workflows/ai-review.yaml`, settings in `.ai-code-review.yaml`; the versions on `main`
count). The App `leinardi-ai-review-public` posts the results. It replaces CodeRabbit: do not comment
`@coderabbitai` any more.

- **It starts by itself** when a pull request is opened, marked ready or pushed to. Comment `/review`,
  with nothing else in the comment, to get a review again or after a failed one. Every review uses the
  maintainer's Claude plan, so push finished work, not every small step.
- **One comment is the summary**, edited after each round: the result, the open findings and a prompt
  with all of them. New findings on the diff also get inline comments. Older reviews are hidden.
- **Check each finding against the code.** Fix it, or answer in its conversation why it does not hold:
  the next round reads the answer. Conversations about fixed findings are resolved automatically.
- **The required check `ai-code-review (main)`** is green when nothing blocks the merge, yellow while
  there is no result, and red for blocking findings or a failed review; its text gives the reason.
- **Approvals:** the App approves the maintainer's pull requests when nothing blocks them. It never
  approves those of bots, such as Dependabot, or from forks: they get the comment, the check and,
  where something blocks, a request for changes, and the maintainer decides. A fork's pull request
  needs a `/review` from the maintainer for each commit.
- A push makes the approval outdated, and a pull request has to be up to date with `main`: update it
  once, right before the merge.

## Commit messages

All commits MUST be Conventional Commits 1.0.0 **with a scope**:
`<type>(<scope>)[!]: <description>`, optional blank-line body and footers. Enforced by the
`conventional-pre-commit` `commit-msg` hook (`--force-scope`, installed by
`make pre-commit-install`) and by the `conventional-commits` CI job. Types: `feat`, `fix`, `docs`,
`test`, `refactor`, `perf`, `build`, `ci`, `chore`, `style`, `revert`. Breaking changes use `!`
before `:` or a `BREAKING CHANGE:` footer. Release notes are not built from these messages:
`gh release create --generate-notes` lists the merged pull requests by title. Examples:
`fix(launcher): stop the daemon by ID`, `feat(image): add the uid 1000 variant`.

Release versions are derived by `svu` from the commits since the last `vX.Y.Z` tag, so a wrong type
ships a wrong version:

| Release | Commit | Example |
| --- | --- | --- |
| major | any type with `!` before the colon, or a `BREAKING CHANGE:` footer | `feat(launcher)!: rename the --data-root flag` |
| minor | `feat` | `feat(image): add the uid 1000 variant` |
| patch | `fix` | `fix(launcher): stop the daemon by ID` |
| none | everything else: `perf`, `refactor`, `build`, `ci`, `chore`, `docs`, `style`, `test`, `revert` | `docs(readme): fix a link` |

The highest bump among the commits wins; with only "none" commits since the last tag, a release
with no version fails with "nothing to bump".

**Pick the type by whether the change should ship, not by what kind of change it is.** Anything
that changes the shipped image and that users should receive is `fix` (or `feat`), even when it is
a performance improvement, a refactor or a revert. Use `perf`, `refactor`, `style` and `revert`
only when the commit is deliberately not meant to trigger a release on its own. A `revert` of a
shipped `feat` or `fix` is itself a `fix`. `svu` matches `feat`/`fix` anywhere in the subject (e.g.
`prefix:` counts as `fix:`), so avoid a word ending in `feat` or `fix` directly before a colon in
other subjects. PRs land as merge commits, so every commit counts, not just the PR title.
