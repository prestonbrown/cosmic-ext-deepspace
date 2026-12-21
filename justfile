name := 'cosmic-ext-deepspace'
export APPID := 'io.github.prestonbrown.cosmic-ext-deepspace'

rootdir := ''
prefix := '/usr'

base-dir := absolute_path(clean(rootdir / prefix))

cargo-target-dir := env('CARGO_TARGET_DIR', 'target')
release-dir := cargo-target-dir / 'release'
helper-dir := base-dir / 'libexec' / name

man-src := 'res' / name + '.1'
man-dst := base-dir / 'share' / 'man' / 'man1' / (name + '.1')

icon-symbolic-src := 'res' / (APPID + '-symbolic.svg')
icon-symbolic-dst := base-dir / 'share' / 'icons' / 'hicolor' / 'symbolic' / 'apps' / (APPID + '-symbolic.svg')

default: build-release

clean:
    cargo clean

clean-vendor:
    rm -rf .cargo .cargo-vendor

build-debug *args:
    cargo build {{args}}

build-release *args: (build-debug '--release' args)

build-vendored *args: vendor (build-release '--frozen --offline' args)

# Tests never reach the desktop session.
test *args:
    env -u WAYLAND_DISPLAY -u DISPLAY -u DBUS_SESSION_BUS_ADDRESS cargo test --workspace {{args}}

fmt:
    cargo fmt --all --check

clippy:
    cargo clippy --workspace --all-targets -- -D warnings

check: fmt clippy test

# Rewrites THIRD-PARTY-LICENSES.md and fails if a crate's license does not fit GPL-3.0-or-later.
third-party:
    scripts/gen-third-party.py > THIRD-PARTY-LICENSES.md

validate:
    appstreamcli validate --no-net res/{{APPID}}.metainfo.xml
    desktop-file-validate res/{{APPID}}.desktop

install:
    install -Dm0755 {{release-dir}}/{{name}} {{base-dir}}/bin/{{name}}
    install -Dm0755 {{release-dir}}/dspace-scan {{helper-dir}}/dspace-scan
    install -Dm0755 {{release-dir}}/dspace-remove {{helper-dir}}/dspace-remove
    install -Dm0644 res/{{APPID}}.desktop {{base-dir}}/share/applications/{{APPID}}.desktop
    install -Dm0644 res/{{APPID}}.metainfo.xml {{base-dir}}/share/metainfo/{{APPID}}.metainfo.xml
    install -Dm0644 res/{{APPID}}.svg {{base-dir}}/share/icons/hicolor/scalable/apps/{{APPID}}.svg
    install -Dm0644 res/{{APPID}}.policy {{base-dir}}/share/polkit-1/actions/{{APPID}}.policy
    install -Dm0644 {{man-src}} {{man-dst}}
    install -Dm0644 {{icon-symbolic-src}} {{icon-symbolic-dst}}

uninstall:
    rm -f {{base-dir}}/bin/{{name}} {{helper-dir}}/dspace-scan {{helper-dir}}/dspace-remove
    rm -f {{base-dir}}/share/applications/{{APPID}}.desktop {{base-dir}}/share/metainfo/{{APPID}}.metainfo.xml
    rm -f {{base-dir}}/share/icons/hicolor/scalable/apps/{{APPID}}.svg {{base-dir}}/share/polkit-1/actions/{{APPID}}.policy
    rm -f {{man-dst}} {{icon-symbolic-dst}}

vendor:
    #!/usr/bin/env bash
    set -euxo pipefail
    rm -rf .cargo .cargo-vendor
    mkdir -p .cargo
    cargo vendor --locked .cargo-vendor > .cargo/config.toml

# Builds the .deb via dpkg-buildpackage (runs `just install` through debian/rules)
package:
    #!/usr/bin/env bash
    set -euxo pipefail
    version="$(dpkg-parsechangelog -S Version)"
    arch="$(dpkg-architecture -q DEB_HOST_ARCH)"
    deb="../{{name}}_${version}_${arch}.deb"
    rm -f "${deb}"
    dpkg-buildpackage -us -uc -b
    ls -lh "${deb}"
    echo "built ${deb}"
