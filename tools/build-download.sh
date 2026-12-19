#!/usr/bin/env bash
# Build the native release assets and the local Home Assistant app archive.
set -euo pipefail
cd "$(dirname "$0")/../bifrost"
version=$(awk -F '"' '/^version:/{print $2}' config.yaml)
grep -Fxq "version = \"$version\"" Cargo.toml
grep -Fq "v$version</small>" src/index.html
grep -Fxq "ARG BUILD_VERSION=$version" Dockerfile
out="$PWD/target/download/$version"
mkdir -p "$out"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/bifrost/package"
export RUSTFLAGS="--remap-path-prefix=$HOME=/builder --remap-path-prefix=$PWD=/src"
for cpu in aarch64 x86_64; do
  target="$cpu-unknown-linux-musl"
  cargo build --locked --release --target "$target" --config "target.$target.linker='rust-lld'"
  cp "target/$target/release/bifrost" "$out/bifrost-$cpu"
  cp "$out/bifrost-$cpu" "$stage/bifrost/package/"
done
(cd "$out" && shasum -a 256 bifrost-aarch64 bifrost-x86_64) >package/SHA256SUMS
cp package/SHA256SUMS "$stage/bifrost/package/"
cp Dockerfile config.yaml icon.png "$stage/bifrost/"
(cd "$stage" && COPYFILE_DISABLE=1 zip -q -X -r app.zip bifrost)
mv "$stage/app.zip" "$out/BIFROST-$version.zip"
(cd "$out" && shasum -a 256 bifrost-aarch64 bifrost-x86_64 "BIFROST-$version.zip" > SHA256SUMS)
