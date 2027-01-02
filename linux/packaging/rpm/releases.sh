# shellcheck shell=bash
# The Fedora releases of the RPM, for build-rpm-in-container.sh and test-rpm-in-containers.sh.
# Source it; do not run it.

# A package depends on the libraries of the release that built it, so build on the oldest
# supported release and test on every supported one.
# shellcheck disable=SC2034 # Used by the scripts that source this file.
FEDORA_BUILD_RELEASE=44
# shellcheck disable=SC2034
FEDORA_TEST_RELEASES=(44 45)
