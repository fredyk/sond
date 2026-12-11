#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# check-version.sh TAG CARGO_TOML: a release tag is `v` followed by exactly the compiler crate's
# version. Prints the version and exits 0, or says why not and exits 1. A release whose tag and
# crate disagree would publish binaries that report one version under another name.
set -euo pipefail
tag=${1-}
toml=${2:?usage: check-version.sh TAG CARGO_TOML}
[ -n "$tag" ] || { echo "check-version: empty tag" >&2; exit 1; }
case $tag in
v*) ;;
*) echo "check-version: tag \`$tag\` must be v<version>" >&2; exit 1 ;;
esac
# The [package] table's version, not a dependency's.
version=$(awk '/^\[/{pkg=($0=="[package]")} pkg && /^version *=/{gsub(/^version *= *"|".*$/,""); print; exit}' "$toml")
[ -n "$version" ] || { echo "check-version: no [package] version in $toml" >&2; exit 1; }
if [ "${tag#v}" != "$version" ]; then
	echo "check-version: tag \`$tag\` does not match the crate version $version ($toml)" >&2
	exit 1
fi
printf '%s\n' "$version"
