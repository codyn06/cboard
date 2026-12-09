#!/usr/bin/env bash
# Builds the /next wasm shell into crates/cboard-web/dist (gitignored), which cboard-server embeds
# with the `next-ui` feature. Asset names carry a content hash so the server can cache them
# forever; index.html is always revalidated.
#
# Needs: the wasm32-unknown-unknown target and wasm-bindgen-cli at the exact Cargo.lock version.
# wasm-opt (binaryen) runs only when it is on PATH.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

want="$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/version = |"/, ""); print; exit }' Cargo.lock)"
if [ -z "$want" ]; then
  echo "error: no wasm-bindgen entry in Cargo.lock" >&2
  exit 1
fi
if ! command -v wasm-bindgen >/dev/null 2>&1; then
  echo "error: wasm-bindgen CLI not found; install it with: cargo install wasm-bindgen-cli --locked --version $want" >&2
  exit 1
fi
have="$(wasm-bindgen --version | awk '{ print $2 }')"
if [ "$have" != "$want" ]; then
  echo "error: wasm-bindgen CLI $have does not match Cargo.lock wasm-bindgen $want; install it with: cargo install wasm-bindgen-cli --locked --version $want" >&2
  exit 1
fi

cargo build -p cboard-web --profile wasm-release --target wasm32-unknown-unknown

target_dir="$(cargo metadata --format-version 1 --no-deps |
  sed -E 's/.*"target_directory":"([^"]*)".*/\1/; s/\\\\/\//g')"
wasm="$target_dir/wasm32-unknown-unknown/wasm-release/cboard_web.wasm"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
wasm-bindgen --target web --no-typescript --out-dir "$tmp" "$wasm"
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext \
    --enable-mutable-globals --enable-reference-types --enable-multivalue \
    -o "$tmp/cboard_web_bg.wasm" "$tmp/cboard_web_bg.wasm"
else
  echo "wasm-opt not on PATH: skipping -Oz"
fi

sha() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$@"; else shasum -a 256 "$@"; fi
}
hash="$(cat "$tmp/cboard_web.js" "$tmp/cboard_web_bg.wasm" | sha | cut -c1-16)"
js="cboard_web-$hash.js"
bg="cboard_web_bg-$hash.wasm"

out="crates/cboard-web/dist"
rm -rf "$out"
mkdir -p "$out/assets"
cp "$tmp/cboard_web.js" "$out/assets/$js"
cp "$tmp/cboard_web_bg.wasm" "$out/assets/$bg"
sed -e "s/__JS__/$js/" -e "s/__WASM__/$bg/" crates/cboard-web/index.html >"$out/index.html"

raw="$(wc -c <"$out/assets/$bg" | tr -d ' ')"
gz="$(gzip -9 -c "$out/assets/$bg" | wc -c | tr -d ' ')"
js_raw="$(wc -c <"$out/assets/$js" | tr -d ' ')"
echo "cboard-web: wasm $raw bytes raw, $gz bytes gzip; js $js_raw bytes -> $out"
