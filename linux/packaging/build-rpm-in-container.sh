#!/usr/bin/env bash
# Builds the Fedora packages from the working tree in a disposable Fedora container.
#
#   linux/packaging/build-rpm-in-container.sh [--out DIR] [--release N]
#
# --release is the Fedora release to build on (default: FEDORA_BUILD_RELEASE in rpm/releases.sh).
# A package depends on the libraries of the release that built it.
# CONTAINER_ENGINE selects the program (default: docker; podman works too). SOURCE_DATE_EPOCH
# defaults to the time of the last commit; CARGO_BUILD_JOBS is passed on.
# The repository is mounted read-only and nothing is written to its target directory.
# Exits 0 and prints the path of the binary package, non-zero on failure.

set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
# shellcheck source=rpm/releases.sh
source "$here/rpm/releases.sh"
out="$repo/dist"
release="$FEDORA_BUILD_RELEASE"
fail() { echo "packaging: $*" >&2; exit 1; }
while (($#)); do
    case "$1" in
        --out) out="${2:?--out needs a directory}"; shift 2 ;;
        --release) release="${2:?--release needs a Fedora release number}"; shift 2 ;;
        *) fail "unknown option $1" ;;
    esac
done
[[ "$(uname -m)" == x86_64 ]] || fail "only x86_64 packages are supported"
[[ "$release" =~ ^[0-9]+$ ]] || fail "not a Fedora release number: $release"

epoch="${SOURCE_DATE_EPOCH:-$(git -C "$repo" log -1 --format=%ct)}"
mkdir -p "$out"
out="$(realpath "$out")"
# The container writes here; only finished packages are moved into the output directory.
work="$(mktemp -d "$out/.rpm-build.XXXXXX")"
trap 'rm -rf -- "$work"' EXIT

# SELinux labelling is switched off instead of relabelling the user's checkout with :z.
# shellcheck disable=SC2016 # Variables inside the quoted script belong to the container.
"${CONTAINER_ENGINE:-docker}" run --rm --security-opt label=disable \
    -e CARGO_BUILD_JOBS -e "SOURCE_DATE_EPOCH=$epoch" \
    -v "$repo:/src:ro" -v "$work:/output" \
    "registry.fedoraproject.org/fedora:$release" bash -euo pipefail -c '
        dnf5 install -y -q rpm-build git-core tar gzip
        mapfile -t requires < <(sed -n "s/^BuildRequires: *//p" /src/linux/packaging/rpm/frame-rust.spec)
        dnf5 install -y -q "${requires[@]}"
        # With rootful Docker the checkout belongs to another user than the container root.
        git config --global --add safe.directory /src
        /src/linux/packaging/build-rpm.sh --out /tmp/packages
        install -m 644 /tmp/packages/*.rpm /output/
        chown "$(stat -c %u:%g /output)" /output/*.rpm
    ' >&2

shopt -s nullglob
binary=("$work"/*.x86_64.rpm)
((${#binary[@]} == 1)) || fail "the container did not produce exactly one binary package"
mv -f -- "$work"/*.rpm "$out/"
echo "$out/$(basename "${binary[0]}")"
