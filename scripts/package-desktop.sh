#!/usr/bin/env bash
# Builds the desktop app and its installers. The app inside is called `cboard`, and the `cboard`
# command next to it `cboard-cli`. Nothing is installed or signed.
#
#   scripts/package-desktop.sh <target-triple> <formats> [out-dir]
#
# Formats are cargo-packager's, comma-separated: wix (Windows); app,dmg (macOS); deb,appimage
# (Linux). Installers land in out-dir, by default target/<target-triple>/release/bundle.
# Needs: cargo-packager (the version below), and curl for appimage. WiX, linuxdeploy and create-dmg
# are downloaded by cargo-packager.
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

# A clean Windows has no Visual C++ runtime, so it goes into the exe.
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static"
# One build each: together, the command would get the app's features.
for package in cboard-desktop-gpui cboard-cli; do
  cargo build --release -p "$package" --target "$target" --target-dir "$root/target"
done

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
exe=""
case "$target" in *windows*) exe=".exe" ;; esac
cp "$root/target/$target/release/cboard-desktop-gpui$exe" "$stage/cboard$exe"
cp "$root/target/$target/release/cboard$exe" "$stage/cboard-cli$exe"
if [ -n "$exe" ]; then
  for program in cboard cboard-cli; do
    if grep -qai 'vcruntime140.*\.dll' "$stage/$program.exe"; then
      echo "error: $program.exe needs the Visual C++ runtime, which a clean Windows does not have" >&2
      exit 1
    fi
  done
fi
cp crates/cboard-desktop-gpui/packaging/main.wxs crates/cboard-desktop-gpui/packaging/icons/* "$stage/"

depends=""
case ",$formats," in
  *,deb,*)
    # The packages that own the libraries the binary links to, with the versions it needs. Vulkan is
    # loaded at run time, so it is not among them.
    mkdir "$stage/debian"
    touch "$stage/debian/control"
    depends="$(cd "$stage" && dpkg-shlibdeps -O ./cboard ./cboard-cli | sed -n 's/^shlibs:Depends=//p')"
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
config="$(cat crates/cboard-desktop-gpui/packaging/packager.json)"
config="${config//@VERSION@/$version}"
config="${config//@TARGET@/$target}"
# `a (>= 1), b` becomes `"a (>= 1)", "b"`.
depends="$(sed 's/, */", "/g; s/^./"&/; s/.$/&"/' <<<"$depends")"
config="${config//@DEPENDS@/$depends}"
printf '%s\n' "$config" >"$stage/packager.json"
(
  cd "$stage"
  cargo packager --config packager.json --formats "$formats"
)
find "$stage/out" -maxdepth 1 -mindepth 1 ! -name '.*' -exec cp -R {} "$out/" \;
ls -l "$out"
