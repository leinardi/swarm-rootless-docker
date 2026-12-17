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
# Tests for ci-result.sh: the needs JSON GitHub passes (each job's result), the event, and the
# outputs of the changes job.
#
# Run: bash .github/scripts/ci-result.test.sh

set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
script="${here}/ci-result.sh"

failures=0

pass() {
	echo "ok   $1"
}

fail() {
	echo "FAIL $1" >&2
	failures=$((failures + 1))
}

# needs JOB=RESULT...: the needs JSON, every job of ci-result's needs succeeded unless named.
needs() {
	local -A results=(
		[changes]=success [pre-commit-all]=success [conventional-commits]=success
		[workflow-scripts]=success [rust]=success [audit]=success [image]=success
	)
	local pair job json="{"
	for pair in "$@"; do
		results["${pair%%=*}"]="${pair#*=}"
	done
	for job in "${!results[@]}"; do
		json+="\"${job}\":{\"result\":\"${results[${job}]}\",\"outputs\":{}},"
	done
	echo "${json%,}}"
}

# run NEEDS EVENT CODE DEPS: sets status and log.
run() {
	status=0
	log="$(NEEDS="$1" EVENT="$2" CODE="$3" DEPS="$4" bash "${script}" 2>&1)" || status=$?
}

expect_pass() {
	if [[ "${status}" -eq 0 ]]; then
		pass "$1"
	else
		fail "$1: exit ${status}: ${log}"
	fi
}

# expect_fail NAME JOB: ci-result failed and named JOB.
expect_fail() {
	if [[ "${status}" -eq 0 ]]; then
		fail "$1: passed: ${log}"
	elif [[ "${log}" != *"$2"* ]]; then
		fail "$1: want '$2' in: ${log}"
	else
		pass "$1"
	fi
}

run "$(needs)" pull_request true true
expect_pass "every job succeeded"

run "$(needs audit=skipped)" pull_request true false
expect_pass "audit skipped on a pull request with deps=false"

run "$(needs audit=skipped conventional-commits=skipped)" push true false
expect_pass "a push skips audit and conventional-commits"

for deps in "" true FALSE False " false" "false "; do
	run "$(needs audit=skipped)" pull_request true "${deps}"
	expect_fail "audit skipped with deps='${deps}'" "audit: skipped"
done

run "$(needs audit=failure)" pull_request true true
expect_fail "audit failed" "audit: failure"

run "$(needs audit=failure)" pull_request true false
expect_fail "audit failed although deps=false" "audit: failure"

run "$(needs rust=failure)" pull_request true false
expect_fail "a failure" "rust: failure"

run "$(needs image=cancelled)" push true false
expect_fail "a cancellation" "image: cancelled"

run "$(needs image=skipped)" pull_request true false
expect_fail "image skipped on a code pull request" "image: skipped"

run "$(needs image=skipped audit=skipped)" pull_request false false
expect_pass "a docs-only pull request skips image and audit"

for code in "" true FALSE False " false" "false "; do
	run "$(needs image=skipped)" pull_request "${code}" true
	expect_fail "image skipped with code='${code}'" "image: skipped"
done

run "$(needs image=skipped audit=skipped conventional-commits=skipped)" push false false
expect_fail "image skipped on a push, even with code=false" "image: skipped"

run "$(needs image=skipped audit=skipped conventional-commits=skipped)" workflow_dispatch false false
expect_fail "image skipped on a dispatch, even with code=false" "image: skipped"

run "$(needs image=failure)" pull_request false false
expect_fail "image failed on a docs-only pull request" "image: failure"

run "$(needs changes=failure audit=skipped image=skipped rust=skipped)" pull_request "" ""
expect_fail "changes failed" "changes: failure"

run "$(needs changes=skipped audit=skipped)" pull_request "" ""
expect_fail "changes skipped" "changes: skipped"

run "$(needs conventional-commits=skipped)" push true false
expect_pass "conventional-commits skipped on a push"

run "$(needs conventional-commits=skipped)" workflow_dispatch true false
expect_pass "conventional-commits skipped on a dispatch"

run "$(needs conventional-commits=skipped)" pull_request true false
expect_fail "conventional-commits skipped on a pull request" "conventional-commits: skipped"

run '{"rust":{"result":"success"}}' pull_request true true
expect_fail "needs without the changes job" "changes"

run 'not json' pull_request true true
expect_fail "needs that is not JSON" "NEEDS"

status=0
log="$(NEEDS="$(needs)" bash "${script}" 2>&1)" || status=$?
expect_fail "EVENT unset" "EVENT"

if [[ "${failures}" -ne 0 ]]; then
	echo "${failures} check(s) failed" >&2
	exit 1
fi
echo "every check passed"
