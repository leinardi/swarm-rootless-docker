#!/usr/bin/env bash
#
# MIT License
#
# Copyright (c) 2026 Roberto Leinardi
#
# Permission is hereby granted, free of charge, to any person obtaining a copy
# of this software and associated documentation files (the "Software"), to deal
# in the Software without restriction, including without limitation the rights
# to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
# copies of the Software, and to permit persons to whom the Software is
# furnished to do so, subject to the following conditions:
#
# The above copyright notice and this permission notice shall be included in all
# copies or substantial portions of the Software.
#
# THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
# IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
# FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
# AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
# LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
# OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
# SOFTWARE.
#
# Decides which of ci.yaml's path-gated jobs a run needs, from the paths the run's commit changes.
# It is the only writer of the two outputs, and ci-result.sh accepts a skip only on its explicit
# false (AGENTS.md, "Only changes decides a path-based skip").
#
#   ci-changes.sh EVENT OUTPUT_FILE
#       Appends code=true|false and deps=true|false to OUTPUT_FILE ($GITHUB_OUTPUT in the
#       workflow), and nothing else. Diagnostics, ::warning included, go to stdout, which never
#       reaches OUTPUT_FILE. Changed paths are never printed: a path is the pull request author's
#       text, and a line of it could read as a workflow command.
#
#   code  false only when every changed path is on the docs list below, and the image job is then
#         skipped. A path that is not on it runs the image job: unlisted means "may matter".
#   deps  true when any changed path is an input of make rust-deny (its list below), which the
#         audit job checks with the advisories. This list is explicit, so a path that is not on it
#         skips the audit: a new input of make rust-deny must join it.
#
# EVENT other than pull_request: code=true and deps=false (a push to main and a dispatch run
# every job but the audit; the release runs its own). For pull_request, the paths are the diff
# between the merge commit the run checked out and its first parent, the base (checkout with
# fetch-depth: 2): a re-run of the same commit sees the same paths, and no API is read. When
# that diff cannot be established (HEAD is not a merge, a parent is missing from a shallow clone,
# git fails, nothing changed), both are true and a ::warning says why; the script still exits 0.
#
# Run: .github/scripts/ci-changes.sh "${GITHUB_EVENT_NAME}" "${GITHUB_OUTPUT}"
# Tests: bash .github/scripts/ci-changes.test.sh

set -euo pipefail

if [[ $# -ne 2 || -z "$1" || -z "$2" ]]; then
	echo "usage: ci-changes.sh EVENT OUTPUT_FILE" >&2
	exit 2
fi
event="$1"
output="$2"

# emit CODE DEPS: each must be exactly true or false. GitHub's expressions compare strings
# case-insensitively, so FALSE would pass for false in a job's if; no other value may ever reach
# the output.
emit() {
	local value
	for value in "$1" "$2"; do
		case "${value}" in
		true | false) ;;
		*)
			echo "ci-changes.sh: refusing to write the value '${value}': not exactly true or false" >&2
			exit 1
			;;
		esac
	done
	printf 'code=%s\ndeps=%s\n' "$1" "$2" >>"${output}"
	echo "code=$1 deps=$2"
}

# fallback REASON: the diff is unknown, so every job runs.
fallback() {
	echo "::warning::ci-changes.sh: $1; running every job"
	emit true true
	exit 0
}

# A path the image job cannot read: the docs and agent files the build context leaves out
# (.dockerignore: docs, *.md, .agents, .serena), the licence, and configuration of tools CI's image
# job does not run (CodeRabbit; Trivy runs only in the release). Nothing the image checks or the
# integration tests read may be added here: a listed path skips the image job.
is_docs() {
	case "$1" in
	docs/* | *.md | .agents/* | .serena/* | LICENSE | .coderabbit.yaml | .trivyignore.yaml)
		return 0
		;;
	*)
		return 1
		;;
	esac
}

# An input of make rust-deny: the manifests and the lock, its configuration, the make files that
# define the recipe (every name GNU make reads by default: GNUmakefile and makefile come before
# Makefile) (and the bootstrap script the Makefile runs before loading them), cargo's
# configuration and toolchain, the workflow that runs it, and the gate's own scripts, so a change
# to how this skip is decided or accepted runs the job it can skip.
is_deps_input() {
	case "$1" in
	Cargo.lock | Cargo.toml | */Cargo.toml | deny.toml | GNUmakefile | makefile | Makefile | .mk/* | \
		scripts/bootstrap-mk-common.sh | .cargo/* | rust-toolchain.toml | \
		.github/workflows/ci.yaml | .github/scripts/ci-changes.sh | .github/scripts/ci-result.sh)
		return 0
		;;
	*)
		return 1
		;;
	esac
}

if [[ "${event}" != pull_request ]]; then
	emit true false
	exit 0
fi

if ! git rev-parse -q --verify 'HEAD^2^{commit}' >/dev/null ||
	! git rev-parse -q --verify 'HEAD^1^{commit}' >/dev/null; then
	fallback "HEAD is not a merge commit with both parents present"
fi

paths="$(mktemp)"
trap 'rm -f "${paths}"' EXIT
if ! git diff -z --no-renames --name-only 'HEAD^1' HEAD >"${paths}"; then
	fallback "git diff HEAD^1 HEAD failed"
fi

count=0
code=false
deps=false
while IFS= read -r -d '' path; do
	count=$((count + 1))
	if ! is_docs "${path}"; then
		code=true
	fi
	if is_deps_input "${path}"; then
		deps=true
	fi
done <"${paths}"

if [[ "${count}" -eq 0 ]]; then
	fallback "the merge commit changes no path"
fi

echo "${count} changed path(s)"
emit "${code}" "${deps}"
