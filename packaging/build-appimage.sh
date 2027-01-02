#!/usr/bin/env bash
# Run in the source root after a locked release build on Ubuntu 24.04 x86-64.
set -euo pipefail
test "$(uname -m)" = x86_64
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
root=$tmp/AppDir
mkdir -p "$root/usr/bin" "$root/usr/share/licenses"
install -m755 packaging/AppRun "$root/AppRun"
install -m755 target/release/onevolume "$root/usr/bin/"
install -m644 onevolume.py packaging/portable.py "$root/usr/bin/"
cp packaging/icons/com.onevolume.OneVolume.svg "$root/onevolume.svg"
ln -s onevolume.svg "$root/.DirIcon"
cp LICENSE packaging/runtime-LICENSE "$root/usr/share/licenses/"
mkdir "$tmp/crates"
cp Cargo.lock Cargo.toml "$tmp/crates/"
mkdir "$tmp/crates/src"
touch "$tmp/crates/src/main.rs"
script=$PWD/packaging/notices.py
(cd "$tmp/crates" && python3 "$script")
mv "$tmp/crates/notices" "$root/usr/share/licenses/crates"
cat > "$root/onevolume.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=OneVolume
Exec=AppRun
Icon=onevolume
Categories=AudioVideo;Audio;
Terminal=false
DESKTOP
desktop-file-validate "$root/onevolume.desktop"
curl --fail --location --retry 3 -o "$tmp/runtime" https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64
echo "617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46  $tmp/runtime" | sha256sum -c -
mksquashfs "$root" "$tmp/fs" -noappend -all-root -comp gzip -no-progress
cat "$tmp/runtime" "$tmp/fs" > "$tmp/OneVolume-x86_64.AppImage"
chmod +x "$tmp/OneVolume-x86_64.AppImage"
"$tmp/OneVolume-x86_64.AppImage" --appimage-extract-and-run --help
mv "$tmp/OneVolume-x86_64.AppImage" .
sha256sum OneVolume-x86_64.AppImage > OneVolume-x86_64.AppImage.sha256
