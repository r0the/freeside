#!/bin/sh
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repo_root"

fail() {
    printf 'release: %s\n' "$*" >&2
    exit 1
}

[ -z "$(git status --porcelain)" ] || fail "working tree is not clean"
branch=$(git symbolic-ref --quiet --short HEAD) ||
    fail "HEAD is detached; check out main"
[ "$branch" = "main" ] || fail "release must be run from main (current: $branch)"
tag=$(git describe --tags --exact-match HEAD 2>/dev/null) ||
    fail "HEAD is not tagged (expected annotated tag vX.Y.Z)"
version=$(cargo metadata --locked --no-deps --format-version 1 |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["packages"][0]["version"])')
[ "v$version" = "$tag" ] ||
    fail "tag $tag does not match Cargo.toml version $version"

if gh release view "$tag" >/dev/null 2>&1; then
    fail "GitHub release $tag already exists"
fi

host=$(rustc -vV | awk '/^host: / { print $2 }')
[ "$host" = "aarch64-apple-darwin" ] ||
    fail "release artifacts must be built on aarch64-apple-darwin (host: $host)"

cargo build --locked --release

target_dir=${CARGO_TARGET_DIR:-target}
binary="$target_dir/release/freeside"
dist_dir="$target_dir/release-dist"
name="freeside-$tag-$host"
stage="$dist_dir/$name"

rm -rf "$stage" "$dist_dir/$name.tar.gz" "$dist_dir/SHA256SUMS"
mkdir -p "$stage"
cp "$binary" README.md LICENSE CHANGELOG.md config.example.json "$stage/"
tar -C "$dist_dir" -czf "$dist_dir/$name.tar.gz" "$name"
(cd "$dist_dir" && shasum -a 256 "$name.tar.gz" >SHA256SUMS)

notes=$(mktemp "${TMPDIR:-/tmp}/freeside-release-notes.XXXXXX")
trap 'rm -f "$notes"' EXIT HUP INT TERM
awk -v heading="## [$version]" '
    index($0, heading) == 1 { found = 1; next }
    found && /^## / { exit }
    found && /^\[[^]]+\]: / { exit }
    found {
        if (!started && $0 ~ /^[[:space:]]*$/) next
        started = 1
        print
    }
' CHANGELOG.md >"$notes"
grep -q '[^[:space:]]' "$notes" ||
    fail "no changelog entry for $tag in CHANGELOG.md"

git ls-remote --exit-code --tags origin "refs/tags/$tag" >/dev/null ||
    fail "tag $tag has not been pushed to origin"

gh release create "$tag" \
    "$dist_dir/$name.tar.gz" "$dist_dir/SHA256SUMS" \
    --verify-tag \
    --title "Freeside $tag" \
    --notes-file "$notes"
