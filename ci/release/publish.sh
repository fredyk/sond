#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# publish.sh [--dry-run] --url URL BUNDLE...: publish verified release bundles to a Sond registry
# (dist.sond.dev), in its own format: each bundle's canonical object is content-addressed
# (sha256) and its log entry is signed with the publisher's Ed25519 key (sondpkg publish).
#
# Every bundle is checked before anything is sent: the bundle verifies, its payload carries no
# test and no source (check-no-sources.sh), and the registry is asked whether its name and version
# are already logged. Already logged with the same object: nothing to do (a re-run is safe).
# Logged with another object: the whole run stops before publishing anything; a published version
# is never overwritten. --dry-run stops there and prints what it would publish.
#
# Environment: SOND_PUBLISH_TOKEN, SOND_SIGNING_KEY (not needed for --dry-run; never written to a
# file nor printed), SONDPKG (the sondpkg command), CURL (default curl), SOND_LOG_KEY (the
# registry log's public key the inclusion proof is checked against; pinned to dist.sond.dev's),
# OBJECTS_OUT (a file to write `<name> <version> sha256:<hex>` to, one line per bundle: the input
# of brew-formula.sh).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
dry=0; url=""
while [ $# -gt 0 ]; do
	case $1 in
	--dry-run) dry=1; shift ;;
	--url) url=${2:?--url needs a value}; shift 2 ;;
	--) shift; break ;;
	-*) echo "publish: unknown option $1" >&2; exit 2 ;;
	*) break ;;
	esac
done
[ -n "$url" ] || { echo "usage: publish.sh [--dry-run] --url URL BUNDLE..." >&2; exit 2; }
[ $# -gt 0 ] || { echo "publish: no bundle given" >&2; exit 2; }
if [ "$dry" = 0 ] && { [ -z "${SOND_PUBLISH_TOKEN:-}" ] || [ -z "${SOND_SIGNING_KEY:-}" ]; }; then
	echo "publish: SOND_PUBLISH_TOKEN and SOND_SIGNING_KEY are required to publish (or use --dry-run)" >&2
	exit 1
fi
read -r -a sondpkg <<<"${SONDPKG:?SONDPKG must name the sondpkg command}"
curl_cmd=${CURL:-curl}
# The same pin as fredyk/sond-publish-action: never the key the registry itself serves.
log_key=${SOND_LOG_KEY:-072f2d42e0c81e0d075a50585e63bfbe74f2f8d65a0d6db2c1185f432d5a44e8}

work=$(mktemp -d "${TMPDIR:-/tmp}/publish.XXXXXX")
trap 'rm -rf "$work"' EXIT

todo=(); conflict=0
[ -z "${OBJECTS_OUT:-}" ] || : >"$OBJECTS_OUT"
for b in "$@"; do
	b=${b%/}
	"${sondpkg[@]}" verify-bundle "$b" >/dev/null || { echo "publish: $b does not verify" >&2; exit 1; }
	"$here/check-no-sources.sh" "$b/payload" || { echo "publish: $b refused" >&2; exit 1; }
	show=$("${sondpkg[@]}" show "$b")
	name=$(sed -n 's/^name = //p' <<<"$show")
	version=$(sed -n 's/^version = //p' <<<"$show")
	object=$("${sondpkg[@]}" object-id "$b")
	[ -n "$name" ] && [ -n "$version" ] && [ -n "$object" ] || { echo "publish: cannot read $b" >&2; exit 1; }
	code=$("$curl_cmd" -sS -o "$work/lookup" -w '%{http_code}' "$url/log/lookup?name=$name&version=$version")
	case $code in
	404)
		echo "would publish $name $version $object"
		[ -z "${OBJECTS_OUT:-}" ] || echo "$name $version $object" >>"$OBJECTS_OUT"
		todo+=("$b") ;;
	200)
		logged=$(sed -n 's/^content=//p' "$work/lookup")
		if [ "$logged" = "$object" ]; then
			echo "already published $name $version $object"
			[ -z "${OBJECTS_OUT:-}" ] || echo "$name $version $object" >>"$OBJECTS_OUT"
		else
			echo "publish: $name $version is already published as $logged, this build is $object: refused, a published version is never replaced" >&2
			conflict=1
		fi ;;
	*)
		echo "publish: the registry answered $code to the lookup of $name $version" >&2
		exit 1 ;;
	esac
done
[ "$conflict" = 0 ] || exit 1
if [ "$dry" = 1 ]; then
	echo "dry run: ${#todo[@]} bundle(s) would be published, nothing was sent"
	exit 0
fi

for b in "${todo[@]}"; do
	rc=0
	"${sondpkg[@]}" publish "$b" --url "$url" \
		--token-file <(printf '%s' "$SOND_PUBLISH_TOKEN") \
		--key-file <(printf '%s\n' "$SOND_SIGNING_KEY") >"$work/out" || rc=$?
	case $rc in
	0 | 3) sed 's/^/  /' "$work/out" ;;
	*) echo "publish: publishing $b failed ($rc)" >&2; exit 1 ;;
	esac
	"${sondpkg[@]}" verify-published "$b" --url "$url" --log-key "$log_key"
	echo "published $(basename "$b")"
done
