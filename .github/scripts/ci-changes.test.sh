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
# Tests for ci-changes.sh, against scratch git repositories whose HEAD is a real --no-ff merge of
# a pull request branch into main, as the merge commit a pull_request run checks out.
#
# Run: bash .github/scripts/ci-changes.test.sh

set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
script="${here}/ci-changes.sh"

work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT

# Every git command here, the script's included, sees only the scratch repositories.
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid
export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid

failures=0
case_count=0

pass() {
	echo "ok   $1"
}

fail() {
	echo "FAIL $1" >&2
	failures=$((failures + 1))
}

# A fresh repository on main with a base tree that has a file in every listed place, and a
# pull request branch "pr" checked out from it.
new_repo() {
	local path
	case_count=$((case_count + 1))
	repo="${work}/case${case_count}"
	mkdir -p "${repo}/src" "${repo}/docs" "${repo}/meta" "${repo}/.mk" "${repo}/scripts" \
		"${repo}/.github/workflows" "${repo}/.github/scripts"
	git -C "${repo}" init -q -b main
	for path in src/main.rs docs/guide.md README.md Cargo.toml Cargo.lock meta/Cargo.toml \
		Makefile .mk/rust.mk scripts/bootstrap-mk-common.sh .github/workflows/ci.yaml \
		.github/scripts/ci-changes.sh .github/scripts/ci-result.sh; do
		echo base >"${repo}/${path}"
	done
	git -C "${repo}" add -A
	git -C "${repo}" commit -q -m "chore(test): base"
	git -C "${repo}" switch -q -c pr
}

# change PATH...: on the pull request branch, append to each path (creating it) and commit.
change() {
	local path
	for path in "$@"; do
		mkdir -p "${repo}/$(dirname "${path}")"
		echo change >>"${repo}/${path}"
	done
	git -C "${repo}" add -A
	git -C "${repo}" commit -q -m "chore(test): change"
}

# merge: main moves on by an unrelated commit, then merges pr with --no-ff, leaving HEAD on the
# merge commit, as GitHub's refs/pull/N/merge.
merge() {
	git -C "${repo}" switch -q main
	echo other >"${repo}/main-only.txt"
	git -C "${repo}" add -A
	git -C "${repo}" commit -q -m "chore(test): main moves on"
	git -C "${repo}" merge -q --no-ff -m "Merge pr" pr
}

# run_script EVENT [REPO]: runs the script with a fresh output file that already holds a line
# from an earlier step; sets status, out (the output file without that line) and log (stdout and
# stderr).
run_script() {
	local dir="${2:-${repo}}"
	out_file="${dir}.output"
	echo "earlier=kept" >"${out_file}"
	status=0
	log="$(cd "${dir}" && bash "${script}" "$1" "${out_file}" 2>&1)" || status=$?
	first="$(head -n 1 "${out_file}")"
	out="$(tail -n +2 "${out_file}")"
}

# expect NAME CODE DEPS: the script succeeded, kept the earlier line, and wrote exactly these two
# lines.
expect() {
	local want
	want="$(printf 'code=%s\ndeps=%s' "$2" "$3")"
	if [[ "${status}" -ne 0 ]]; then
		fail "$1: exit ${status}: ${log}"
	elif [[ "${first}" != "earlier=kept" ]]; then
		fail "$1: the earlier output line is gone: '${first}'"
	elif [[ "${out}" != "${want}" ]]; then
		fail "$1: wrote '${out//$'\n'/ }', want '${want//$'\n'/ }'"
	else
		pass "$1"
	fi
}

# expect_warning NAME: the fallback warned on stdout, and the warning is not in the output file.
expect_warning() {
	if [[ "${log}" != *"::warning::"* ]]; then
		fail "$1: no ::warning on stdout: ${log}"
	elif grep -qF "::warning::" "${out_file}"; then
		fail "$1: the warning reached the output file"
	else
		pass "$1"
	fi
}

new_repo
change docs/guide.md README.md
merge
run_script pull_request
expect "docs only" false false

new_repo
change docs/guide.md src/main.rs
merge
run_script pull_request
expect "docs and code: no dependency input" true false

new_repo
change .agents/skills/review/SKILL.md .serena/project.yml LICENSE .coderabbit.yaml \
	.trivyignore.yaml docs/nested/deep/page.md .github/PULL_REQUEST_TEMPLATE.md
merge
run_script pull_request
expect "every docs-list entry" false false

for extra in src/main.rs README.txt docs.md.rs scripts/image-test.sh tests/integration/life.rs \
	deployments/docker/Dockerfile .dockerignore LICENSE.txt .github/workflows/release.yaml \
	testdata/nfs4/acl.txt unknown-file; do
	new_repo
	change docs/guide.md "${extra}"
	merge
	run_script pull_request
	expect "docs and ${extra}" true false
done

new_repo
git -C "${repo}" mv src/main.rs docs/main.rs
git -C "${repo}" commit -q -m "chore(test): move"
merge
run_script pull_request
expect "a source file moved into docs: both sides count" true false

new_repo
git -C "${repo}" rm -q src/main.rs
git -C "${repo}" commit -q -m "chore(test): delete"
merge
run_script pull_request
expect "a deleted source file" true false

new_repo
git -C "${repo}" rm -q docs/guide.md
git -C "${repo}" commit -q -m "chore(test): delete"
merge
run_script pull_request
expect "a deleted docs file" false false

new_repo
change Cargo.lock
merge
run_script pull_request
expect "Cargo.lock only" true true

new_repo
change Cargo.toml
merge
run_script pull_request
expect "the root Cargo.toml" true true

new_repo
change meta/Cargo.toml
merge
run_script pull_request
expect "a member's Cargo.toml" true true

new_repo
change deny.toml
merge
run_script pull_request
expect "deny.toml" true true

new_repo
change Makefile
merge
run_script pull_request
expect "Makefile only" true true

for makefile in GNUmakefile makefile; do
	new_repo
	change "${makefile}"
	merge
	run_script pull_request
	expect "${makefile} only" true true
done

new_repo
change .mk/rust.mk
merge
run_script pull_request
expect ".mk/rust.mk only" true true

new_repo
change scripts/bootstrap-mk-common.sh
merge
run_script pull_request
expect "scripts/bootstrap-mk-common.sh only" true true

new_repo
change .cargo/config.toml
merge
run_script pull_request
expect ".cargo/config.toml" true true

new_repo
change rust-toolchain.toml
merge
run_script pull_request
expect "rust-toolchain.toml" true true

new_repo
change .github/workflows/ci.yaml
merge
run_script pull_request
expect "ci.yaml" true true

new_repo
change .github/scripts/ci-changes.sh
merge
run_script pull_request
expect "ci-changes.sh only" true true

new_repo
change .github/scripts/ci-result.sh
merge
run_script pull_request
expect "ci-result.sh only" true true

new_repo
change docs/Cargo.toml.md src/Cargo.lock.rs
merge
run_script pull_request
expect "names that only contain an input's name" true false

new_repo
git -C "${repo}" mv Cargo.lock docs/Cargo.lock
git -C "${repo}" commit -q -m "chore(test): move"
merge
run_script pull_request
expect "a dependency input moved into docs: both sides count" true true

new_repo
git -C "${repo}" mv docs/guide.md deny.toml
git -C "${repo}" commit -q -m "chore(test): move"
merge
run_script pull_request
expect "a docs file moved to a dependency input: both sides count" true true

new_repo
change "docs/with space.md" $'docs/with\nnewline.md'
merge
run_script pull_request
expect "paths with a space and a newline" false false
if [[ "${log}" == *"newline"* || "${log}" == *"with space"* ]]; then
	fail "changed paths are never printed: ${log}"
else
	pass "changed paths are never printed"
fi

new_repo
change $'docs/x\nCargo.lock'
merge
run_script pull_request
expect "a newline in a path does not forge a dependency input" false false

new_repo
change Cargo.lock
run_script pull_request
expect "HEAD is not a merge commit" true true
expect_warning "HEAD is not a merge commit: warning"

new_repo
change docs/guide.md
merge
shallow="${work}/shallow${case_count}"
git clone -q --depth 1 "file://${repo}" "${shallow}"
run_script pull_request "${shallow}"
expect "a shallow clone without the merge's parents" true true
expect_warning "a shallow clone: warning"

new_repo
git -C "${repo}" switch -q main
git -C "${repo}" merge -q --no-ff -m "Merge pr" pr
run_script pull_request
expect "a merge that changes nothing" true true
expect_warning "a merge that changes nothing: warning"

new_repo
change Cargo.lock
merge
run_script push
expect "push" true false
run_script workflow_dispatch
expect "dispatch" true false

new_repo
change docs/guide.md
merge
status=0
log="$(cd "${repo}" && bash "${script}" pull_request 2>&1)" || status=$?
if [[ "${status}" -ne 0 && "${log}" == *usage* ]]; then
	pass "a missing output file is refused"
else
	fail "a missing output file: exit ${status}, got '${log}'"
fi

if [[ "${failures}" -ne 0 ]]; then
	echo "${failures} check(s) failed" >&2
	exit 1
fi
echo "every check passed"
