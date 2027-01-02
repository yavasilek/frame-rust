#!/usr/bin/env bash
# Runs test-rpm.sh in a fresh container of each given Fedora release.
#
#   linux/packaging/test-rpm-in-containers.sh PACKAGE.rpm [RELEASE...]
#
# Without releases it tests FEDORA_TEST_RELEASES of rpm/releases.sh if the package was built on
# FEDORA_BUILD_RELEASE, and otherwise the release in the package's name (.fc45 on Fedora 45).
# CONTAINER_ENGINE selects the program (default: docker; podman works too).
# Exits non-zero at the first release that fails.

set -euo pipefail
package="$(realpath -e -- "${1:?usage: test-rpm-in-containers.sh PACKAGE.rpm [RELEASE...]}")"
shift
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=rpm/releases.sh
source "$here/rpm/releases.sh"
releases=("$@")
if ((${#releases[@]} == 0)); then
    [[ "$(basename "$package")" =~ \.fc([0-9]+)\. ]] ||
        { echo "packaging: name the Fedora releases to test" >&2; exit 1; }
    releases=("${BASH_REMATCH[1]}")
    if [[ "${releases[0]}" == "$FEDORA_BUILD_RELEASE" ]]; then
        releases=("${FEDORA_TEST_RELEASES[@]}")
    fi
fi
for release in "${releases[@]}"; do
    image="registry.fedoraproject.org/fedora:$release"
    echo "== $image"
    "${CONTAINER_ENGINE:-docker}" run --rm --security-opt label=disable \
        -v "$package:/tmp/frame-rust.rpm:ro" -v "$here/test-rpm.sh:/tmp/test-rpm.sh:ro" \
        "$image" bash /tmp/test-rpm.sh /tmp/frame-rust.rpm
done
