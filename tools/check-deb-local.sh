#!/usr/bin/env bash
# The release workflow's package build and install checks, run in local containers.
# Builds from the committed tree (git archive), so uncommitted changes are not tested.
# Usage: tools/check-deb-local.sh [scratch-dir]. DOCKER_CPUS limits each container.
set -euo pipefail
cd "$(dirname "$0")/.."

scratch=$(realpath "${1:-$(mktemp -d)}")
src="$scratch/src"
rm -rf "$src"
mkdir -p "$src"
git archive HEAD | tar -x -C "$src"
cpus=()
[ -z "${DOCKER_CPUS:-}" ] || cpus=(--cpus "$DOCKER_CPUS")

docker run --rm "${cpus[@]}" -e "HOST_IDS=$(id -u):$(id -g)" -v "$src":/work/src -w /work/src ubuntu:24.04 bash -euo pipefail -c '
trap "chown -R $HOST_IDS /work/src" EXIT
apt-get update -qq
apt-get install -y --no-install-recommends curl ca-certificates >/dev/null
curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable
export PATH=$HOME/.cargo/bin:$PATH
tools/build-deb.sh
'

for image in ubuntu:24.04 debian:13; do
    echo "=== $image"
    tools/check-deb.sh "$src"/dist/cosmic-ext-deepspace_*.deb "$image"
done
echo "deb: $(ls "$src"/dist/*.deb)"
