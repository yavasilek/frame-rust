#!/usr/bin/env bash
# Builds frame-rust-<version>-1.<dist>.x86_64.rpm and its source RPM with rpmbuild, from the
# working tree: tracked files as they are now, plus new files in linux/packaging.
#
#   linux/packaging/build-rpm.sh [--out DIR]
#
# Needs a Fedora system with rpm-build, git and the BuildRequires of rpm/frame-rust.spec; use
# build-rpm-in-container.sh to build without them. See common.sh for CARGO_TARGET_DIR and
# SOURCE_DATE_EPOCH. TMPDIR chooses where the build tree goes (several GB).
# Exits 0 and prints the path of the binary package, non-zero on failure.
# The package has no scriptlets: it changes no user setting, and the GNOME Shell extension stays
# disabled until the user enables it.

set -euo pipefail
# shellcheck source=common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

OUT_DIR="$REPO_DIR/dist"
while (($#)); do
    case "$1" in
        --out) OUT_DIR="${2:?--out needs a directory}"; shift 2 ;;
        *) die "unknown option $1" ;;
    esac
done

command -v rpmbuild >/dev/null || die "rpmbuild not found"
command -v git >/dev/null || die "git not found"
[[ "$(uname -m)" == x86_64 ]] || die "only x86_64 packages are supported"

VERSION="$(workspace_version)"
[[ -n "$VERSION" ]] || die "cannot read the workspace version"
[[ "$VERSION" != *-* ]] || die "rpm versions cannot contain '-': $VERSION"

export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(date +%s)}"
# rpmbuild runs the build from another directory.
if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
    CARGO_TARGET_DIR="$(realpath -m -- "$CARGO_TARGET_DIR")"
    export CARGO_TARGET_DIR
fi

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
TOP="$WORK/rpmbuild"
mkdir -p "$TOP/SOURCES" "$TOP/SPECS"

# Deleted but still tracked files are left out. The exclude list keeps ignored build outputs out.
(
    cd "$REPO_DIR"
    {
        git ls-files -z
        git ls-files -z --others --exclude-standard -- linux/packaging
    } | while IFS= read -r -d '' file; do
        if [[ -e "$file" || -L "$file" ]]; then
            printf '%s\0' "$file"
        fi
    done >"$WORK/files"
)
[[ -s "$WORK/files" ]] || die "git lists no source files in $REPO_DIR"
tar -C "$REPO_DIR" --null --verbatim-files-from -T "$WORK/files" \
    --transform "flags=r;s,^,frame-rust-$VERSION/," \
    --owner=0 --group=0 --numeric-owner --mtime="@$SOURCE_DATE_EPOCH" \
    -czf "$TOP/SOURCES/frame-rust-$VERSION.tar.gz"

SPEC="$TOP/SPECS/frame-rust.spec"
sed -e "s/@VERSION@/$VERSION/g" \
    -e "s/@DATE@/$(LC_ALL=C date -u -d "@$SOURCE_DATE_EPOCH" '+%a %b %d %Y')/g" \
    "$PACKAGING_DIR/rpm/frame-rust.spec" >"$SPEC"

rpmbuild -ba \
    --define "_topdir $TOP" \
    --define "use_source_date_epoch_as_buildtime 1" \
    --define "_buildhost frame-rust" \
    "$SPEC" >&2

shopt -s nullglob
binary=("$TOP"/RPMS/x86_64/frame-rust-"$VERSION"-*.x86_64.rpm)
source_rpm=("$TOP"/SRPMS/frame-rust-"$VERSION"-*.src.rpm)
((${#binary[@]} == 1 && ${#source_rpm[@]} == 1)) || die "rpmbuild did not write the expected packages"

mkdir -p "$OUT_DIR"
install -m 644 "${binary[0]}" "${source_rpm[0]}" "$OUT_DIR/"
echo "$OUT_DIR/$(basename "${binary[0]}")"
