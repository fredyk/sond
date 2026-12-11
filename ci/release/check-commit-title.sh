#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# check-commit-title.sh SUBJECT...: every SUBJECT (a pull request title or a commit subject) must
# follow Conventional Commits, because the release version is computed from them:
#
#   <type>[(<scope>)][!]: <description>
#
#   feat      a new feature                      bumps the minor version (the patch before 1.0)
#   fix       a bug fix                          bumps the patch version
#   revert    reverts an earlier commit          bumps the patch version
#   docs, test, ci, build, chore, refactor, perf, style: no release of their own
#
# A `!` after the type or scope, or a `BREAKING CHANGE:` footer, marks a breaking change: it bumps
# the major version (the minor before 1.0). The type is lower case; the scope, when present, is not
# empty; the description follows `: ` and is not empty.
# Exit 0 when every subject passes; otherwise every offending subject is listed and the exit is 1.
set -uo pipefail
[ $# -gt 0 ] || { echo "usage: check-commit-title.sh SUBJECT..." >&2; exit 2; }
re='^(feat|fix|revert|docs|test|ci|build|chore|refactor|perf|style)(\([A-Za-z0-9._/-]+\))?!?: [^ ].*$'
bad=0
for subject in "$@"; do
	if ! [[ $subject =~ $re ]]; then
		printf 'check-commit-title: not a Conventional Commits subject: "%s"\n' "$subject" >&2
		bad=1
	fi
done
if [ "$bad" = 1 ]; then
	echo 'check-commit-title: expected "<type>[(<scope>)][!]: <description>", type one of' \
		'feat fix revert docs test ci build chore refactor perf style' >&2
fi
exit $bad
