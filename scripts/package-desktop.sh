#!/usr/bin/env bash
# Builds the GPUI desktop app and its installers. The app inside is called `cboard`, as in the Tauri
# releases it replaces. Nothing is installed or signed.
#
#   scripts/package-desktop.sh <target-triple> <formats> [out-dir]
#
# Formats are cargo-packager's, comma-separated: wix (Windows); app,dmg (macOS); deb,appimage
# (Linux). Installers land in out-dir, by default target/<target-triple>/release/bundle.
# Needs: cargo-packager (the version below), node, and curl for appimage. WiX, linuxdeploy and create-dmg are downloaded
# by cargo-packager.
set -euo pipefail

want=0.11.8
if [ $# -lt 2 ]; then
  sed -n '2,10p' "${BASH_SOURCE[0]}" >&2
  exit 2
fi
target="$1"
formats="$2"

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# The packager runs in the staging folder, so a relative out-dir is resolved here.
mkdir -p "${3:-$root/target/$target/release/bundle}"
out="$(cd "${3:-$root/target/$target/release/bundle}" && pwd)"
cd "$root"

# packaging/main.wxs replaces a template of exactly this version.
have="$(cargo packager --version 2>/dev/null | awk '{ print $2 }' || true)"
if [ "$have" != "$want" ]; then
  echo "error: cargo-packager $want is needed (found: ${have:-none}); install it with: cargo install cargo-packager --locked --version $want" >&2
  exit 1
fi

# cboard-server embeds this folder at compile time and does not build without it. The GPUI app never
# serves it, so an empty one is enough.
mkdir -p apps/web/dist/site
# A clean Windows has no Visual C++ runtime, so it goes into the exe.
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static"
cargo build --release -p cboard-desktop-gpui --target "$target"
target_dir="$(cargo metadata --format-version 1 --no-deps |
  node -p 'JSON.parse(require("fs").readFileSync(0, "utf8")).target_directory')"

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
exe=""
case "$target" in *windows*) exe=".exe" ;; esac
cp "$target_dir/$target/release/cboard-desktop-gpui$exe" "$stage/cboard$exe"
if [ -n "$exe" ] && grep -qai 'vcruntime140.*\.dll' "$stage/cboard.exe"; then
  echo "error: cboard.exe needs the Visual C++ runtime, which a clean Windows does not have" >&2
  exit 1
fi
cp crates/cboard-desktop-gpui/packaging/* crates/cboard-desktop/icons/* "$stage/"

depends=""
case ",$formats," in
  *,deb,*)
    # The packages that own the libraries the binary links to, with the versions it needs. Vulkan is
    # loaded at run time, so it is not among them.
    mkdir "$stage/debian"
    touch "$stage/debian/control"
    depends="$(cd "$stage" && dpkg-shlibdeps -O ./cboard | sed -n 's/^shlibs:Depends=//p')"
    test -n "$depends"
    depends="$depends, libvulkan1"
    ;;
esac
case ",$formats," in
  *,appimage,*)
    # cargo-packager downloads AppRun without execute permission for other users, and appimagetool
    # refuses that. It keeps a file that is already in its cache, so put one there that all can run.
    tools="${XDG_CACHE_HOME:-$HOME/.cache}/.cargo-packager/AppImage"
    apprun="AppRun-${target%%-*}"
    mkdir -p "$tools"
    if [ ! -f "$tools/$apprun" ]; then
      curl -fsSL --retry 3 -o "$stage/$apprun" \
        "https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/$apprun"
      mv "$stage/$apprun" "$tools/$apprun"
    fi
    chmod 755 "$tools/$apprun"
    ;;
esac

version="$(cargo pkgid -p cboard-desktop-gpui | sed 's/.*[#@]//')"
# A pre-release such as 0.4.0-rc.1 needs another spelling on two systems.
case "$target" in
  # An MSI version is numbers only. main.wxs lets 0.4.0 replace an rc that is also 0.4.0.
  *windows*) version="${version%%-*}" ;;
  # dpkg sorts 0.4.0-rc.1 after 0.4.0, but 0.4.0~rc.1 before it.
  *linux*) version="$(sed 's/-/~/' <<<"$version")" ;;
esac
(
  cd "$stage"
  VERSION="$version" TARGET="$target" DEPENDS="$depends" node <<'EOF'
const fs = require("fs");
const config = JSON.parse(fs.readFileSync("packager.json", "utf8"));
config.version = process.env.VERSION;
config.targetTriple = process.env.TARGET;
config.binariesDir = ".";
config.outDir = "out";
if (process.env.DEPENDS) config.deb = { depends: process.env.DEPENDS.split(", ") };
fs.writeFileSync("packager.json", JSON.stringify(config, null, 2));
EOF
  cargo packager --config packager.json --formats "$formats"
)
find "$stage/out" -maxdepth 1 -mindepth 1 ! -name '.*' -exec cp -R {} "$out/" \;
ls -l "$out"
