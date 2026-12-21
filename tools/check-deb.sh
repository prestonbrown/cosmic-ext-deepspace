#!/usr/bin/env bash
# Installs a .deb with apt in a fresh container, runs it, then removes it and checks that
# nothing is left. Usage: tools/check-deb.sh <file.deb> <image>   (image: ubuntu:24.04,
# debian:13). DOCKER_CPUS limits the container's cores. With OLD_DEB set to an earlier
# package, that one is installed first and the install under test is an upgrade.
set -euo pipefail

deb=$(realpath "${1:?usage: check-deb.sh file.deb image}")
image=${2:?usage: check-deb.sh file.deb image}
cpus=()
[ -z "${DOCKER_CPUS:-}" ] || cpus=(--cpus "$DOCKER_CPUS")

old=()
[ -z "${OLD_DEB:-}" ] || old=(-v "$(realpath "$OLD_DEB")":/old.deb:ro)

docker run --rm "${cpus[@]}" "${old[@]}" -v "$deb":/pkg.deb:ro "$image" bash -euo pipefail -c '
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
if [ -e /old.deb ]; then
    apt-get install -y --no-install-recommends /old.deb
    echo "--- upgrade from $(dpkg-query -W -f="\${Version}" cosmic-ext-deepspace)"
fi
apt-get install -y --no-install-recommends /pkg.deb
echo "installed: $(dpkg-query -W -f="\${Version}" cosmic-ext-deepspace)"

echo "--- version"
cosmic-ext-deepspace --version
version=$(cosmic-ext-deepspace --version)
case "$version" in *"$(dpkg-query -W -f="\${Version}" cosmic-ext-deepspace)") ;; *) echo "version output does not match the package: $version"; exit 1 ;; esac

echo "--- files"
dpkg -L cosmic-ext-deepspace | sort > /tmp/files
dpkg-query -W -f="\${Conffiles}" cosmic-ext-deepspace | awk "NF {print \$1}" > /tmp/conffiles
echo "conffiles: $(tr "\n" " " < /tmp/conffiles)"
for f in /usr/bin/cosmic-ext-deepspace \
    /usr/libexec/cosmic-ext-deepspace/dspace-scan \
    /usr/libexec/cosmic-ext-deepspace/dspace-remove \
    /usr/share/applications/io.github.prestonbrown.cosmic-ext-deepspace.desktop \
    /usr/share/icons/hicolor/scalable/apps/io.github.prestonbrown.cosmic-ext-deepspace.svg \
    /usr/share/icons/hicolor/symbolic/apps/io.github.prestonbrown.cosmic-ext-deepspace-symbolic.svg \
    /usr/share/metainfo/io.github.prestonbrown.cosmic-ext-deepspace.metainfo.xml \
    /usr/share/polkit-1/actions/io.github.prestonbrown.cosmic-ext-deepspace.policy \
    /usr/share/doc/cosmic-ext-deepspace/copyright; do
    test -e "$f" || { echo "missing $f"; exit 1; }
done
# The helpers are what pkexec runs, so they must be where the policy says and executable.
for h in dspace-scan dspace-remove; do
    test -x /usr/libexec/cosmic-ext-deepspace/$h || { echo "not executable: $h"; exit 1; }
    grep -q "/usr/libexec/cosmic-ext-deepspace/$h" /usr/share/polkit-1/actions/io.github.prestonbrown.cosmic-ext-deepspace.policy \
        || { echo "policy does not name $h"; exit 1; }
done
/usr/libexec/cosmic-ext-deepspace/dspace-scan --version
# Container images drop man pages and most docs from what dpkg unpacks, so these two
# are checked in the package itself.
for f in ./usr/share/man/man1/cosmic-ext-deepspace.1.gz \
    ./usr/share/doc/cosmic-ext-deepspace/THIRD-PARTY-LICENSES.md.gz; do
    dpkg-deb -c /pkg.deb | grep " $f\$" > /dev/null || { echo "not in the package: $f"; exit 1; }
done

echo "--- dependencies"
dpkg -s cosmic-ext-deepspace | grep -E "^(Depends|Recommends|Suggests):"
missing=$( (ldd /usr/bin/cosmic-ext-deepspace; ldd /usr/libexec/cosmic-ext-deepspace/dspace-scan; ldd /usr/libexec/cosmic-ext-deepspace/dspace-remove) | grep "not found" || true)
test -z "$missing" || { echo "unresolved libraries:"; echo "$missing"; exit 1; }

# Leftovers are files from the package that are still on disk. After remove only
# configuration files (conffiles) may stay; after purge nothing may.
leftovers() {
    while read -r f; do
        if [ -f "$f" ] || [ -L "$f" ]; then echo "$f"; fi
    done < /tmp/files
}

echo "--- remove"
apt-get remove -y cosmic-ext-deepspace
leftovers | sort > /tmp/left
hash -r
if ! command -v cosmic-ext-deepspace > /dev/null; then echo "binary gone"; else echo "still on PATH"; exit 1; fi
unexpected=$(grep -vxFf /tmp/conffiles /tmp/left || true)
test -z "$unexpected" || { echo "left behind after remove: $unexpected"; exit 1; }
echo "kept after remove (conffiles): $(tr "\n" " " < /tmp/left)"

echo "--- purge"
# A package with no configuration files is gone from the dpkg database after remove, so there is
# nothing left for apt to purge.
if dpkg -s cosmic-ext-deepspace > /dev/null 2>&1; then
    apt-get purge -y cosmic-ext-deepspace > /dev/null
else
    echo "no configuration files: remove already purged it"
fi
left=$(leftovers)
test -z "$left" || { echo "left behind after purge: $left"; exit 1; }
test -z "$(dpkg -l | grep cosmic-ext-deepspace || true)"
echo "OK $(cat /etc/os-release | sed -n "s/^PRETTY_NAME=//p")"
'
