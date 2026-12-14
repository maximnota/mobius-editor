#!/bin/sh
# Builds the Windows installer from a Mac: compiles the editor for Windows with MinGW, then wraps
# it with NSIS. Needs rustup, MinGW and NSIS (brew install mingw-w64 nsis).
#   deploy/windows/build-installer.sh [output folder]   (default: target/windows-installer)
# Python scripting isn't in the Windows build (it would need Python built for Windows); Luau,
# Rust scripts and Roblox import are.
set -e
cd "$(dirname "$0")/../.."
out="${1:-target/windows-installer}"
target=x86_64-pc-windows-gnu
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

gcc=$(command -v x86_64-w64-mingw32-gcc) || { echo "MinGW is missing: brew install mingw-w64"; exit 1; }
command -v makensis >/dev/null || { echo "NSIS is missing: brew install nsis"; exit 1; }
# (the stable toolchain, whatever the default is)
rustup target list --installed --toolchain stable | grep -qx "$target" || rustup target add --toolchain stable "$target"

# fermium links SDL by its MSVC name: the export's alias folder holds MinGW's build under it
alias_dir="$HOME/.mobius/players/sdl-alias"
build() {
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$gcc" RUSTFLAGS="-L $alias_dir" \
        rustup run stable cargo build --release --no-default-features --features editor --target "$target"
}
if ! build; then
    # first Windows build: SDL was just compiled, so give it the name fermium looks for and go again
    sdl=$(find "target/$target/release/build" -path '*fermium*' -name libSDL2.a | head -1)
    [ -n "$sdl" ] || { echo "SDL didn't build for Windows"; exit 1; }
    mkdir -p "$alias_dir"
    cp "$sdl" "$alias_dir/libSDL2-static.a"
    build
fi

stage="target/windows-stage"
rm -rf "$stage"
mkdir -p "$stage" "$out"
cp "target/$target/release/mobius-editor.exe" "$stage/"
lib=$(dirname "$("$gcc" -print-file-name=libstdc++-6.dll)")
for dll in libstdc++-6.dll libgcc_s_seh-1.dll libwinpthread-1.dll; do
    if [ -f "$lib/$dll" ]; then cp "$lib/$dll" "$stage/"; elif [ -f "$lib/../bin/$dll" ]; then cp "$lib/../bin/$dll" "$stage/"; else echo "Couldn't find MinGW's $dll"; exit 1; fi
done

installer="$(cd "$out" && pwd)/Mobius-Setup-$version.exe"
# (makensis crashes with bad_alloc on macOS when no locale is set)
LC_ALL=en_US.UTF-8 LANG=en_US.UTF-8 makensis -V2 -DVERSION="$version" -DSTAGE="$(pwd)/$stage" -DOUT="$installer" deploy/windows/installer.nsi
echo "Built $installer"
