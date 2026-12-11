#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# update-tap.sh VERSION OBJECTS: write the release's formula (brew-formula.sh) to Formula/sond.rb
# of the Homebrew tap and push it as one commit, `sond <VERSION>`. A release that changes nothing
# in the formula makes no commit.
#
# Pushing needs HOMEBREW_TAP_TOKEN (a token that can push to the tap repo). Without it the
# formula is printed and nothing is pushed. The token reaches git through GIT_ASKPASS from the
# environment: it is never written to the clone's config or to any file.
#
# Environment: HOMEBREW_TAP_TOKEN, TAP_URL (default https://github.com/fredyk/homebrew-sond.git).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
version=${1:?usage: update-tap.sh VERSION OBJECTS}
objects=${2:?usage: update-tap.sh VERSION OBJECTS}
url=${TAP_URL:-https://github.com/fredyk/homebrew-sond.git}
work=$(mktemp -d "${TMPDIR:-/tmp}/update-tap.XXXXXX")
trap 'rm -rf "$work"' EXIT
"$here/brew-formula.sh" "$version" "$objects" >"$work/sond.rb"
if [ -z "${HOMEBREW_TAP_TOKEN:-}" ]; then
	echo "update-tap: no HOMEBREW_TAP_TOKEN, the tap is not updated; the formula would be:"
	cat "$work/sond.rb"
	exit 0
fi
printf '#!/bin/sh\ncase $1 in Username*) echo x-access-token ;; *) printf %%s "$HOMEBREW_TAP_TOKEN" ;; esac\n' >"$work/askpass"
chmod 700 "$work/askpass"
export GIT_ASKPASS=$work/askpass GIT_TERMINAL_PROMPT=0
git clone -q "$url" "$work/tap" 2>&1
cd "$work/tap"
git checkout -q -B main 2>/dev/null || true
mkdir -p Formula
cp "$work/sond.rb" Formula/sond.rb
git add Formula/sond.rb
if git diff --cached --quiet 2>/dev/null && git rev-parse -q --verify HEAD >/dev/null; then
	echo "update-tap: Formula/sond.rb already describes sond $version"
	exit 0
fi
git commit -q -m "sond $version"
git push -q origin HEAD:main
echo "update-tap: pushed sond $version to $url"
