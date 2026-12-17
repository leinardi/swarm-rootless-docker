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
# ci-result's decision: whether every job it needs succeeded, or was skipped where a skip is
# allowed. The rules:
#
#   changes               must succeed (it is the only source of the skips below).
#   conventional-commits  may be skipped when EVENT is not pull_request (it runs on pull requests).
#   audit                 may be skipped only when DEPS is exactly false: what ci-changes.sh
#                         writes when no input of make rust-deny changed (and off pull requests).
#   image                 may be skipped only on a pull request whose CODE is exactly false: every
#                         changed path is on ci-changes.sh's docs list.
#   anything else         must succeed.
#
# Every comparison is case-sensitive (jq's ==): FALSE, an empty value or anything but the exact
# lowercase false never allows a skip, so a missing or malformed output from changes fails here.
#
# Environment: NEEDS (${{ toJSON(needs) }}), EVENT (github.event_name), CODE and DEPS (the changes
# job's outputs, empty when it did not run).
#
# Run: .github/scripts/ci-result.sh (from ci.yaml's ci-result job)
# Tests: bash .github/scripts/ci-result.test.sh

set -euo pipefail

: "${NEEDS:?NEEDS is not set}"
: "${EVENT:?EVENT is not set}"
CODE="${CODE-}"
DEPS="${DEPS-}"

if ! jq -e 'type == "object" and has("changes")' >/dev/null <<<"${NEEDS}"; then
	echo "::error::NEEDS is not an object naming the changes job: ${NEEDS}"
	exit 1
fi

failed="$(jq -r --arg event "${EVENT}" --arg code "${CODE}" --arg deps "${DEPS}" '
  to_entries[]
  | select(.value.result != "success")
  | select(
      (
        (
          $event != "pull_request"
          and .key == "conventional-commits"
          and .value.result == "skipped"
        )
        or (
          .key == "audit"
          and .value.result == "skipped"
          and $deps == "false"
        )
        or (
          $event == "pull_request"
          and .key == "image"
          and .value.result == "skipped"
          and $code == "false"
        )
      ) | not
    )
  | "\(.key): \(.value.result)"
' <<<"${NEEDS}")"

if [[ -n "${failed}" ]]; then
	echo "::error::Needed jobs did not succeed:"
	echo "${failed}"
	exit 1
fi
echo "Every needed job succeeded (code=${CODE}, deps=${DEPS})."
