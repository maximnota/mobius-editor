#!/bin/sh
# Gathers what a Mobius server needs into one folder, ready for `docker build` or `railway up`:
#   deploy/stage.sh <project folder> [out folder, default ./mobius-server]   one game's server
#   deploy/stage.sh --hub [out folder, default ./mobius-hub]                 a hub for every game
# The hub is a crate of its own (deploy/hub): just the source files a server needs, no engine.
set -e
if [ "$1" = "--hub" ]; then
  hub=1
  project=""
  out="${2:-mobius-hub}"
else
  hub=""
  project="$1"
  out="${2:-mobius-server}"
  if [ -z "$project" ] || [ ! -f "$project/project.json" ]; then
    echo "usage: $0 <project folder (with project.json)> [out folder]" >&2
    echo "   or: $0 --hub [out folder]" >&2
    exit 1
  fi
fi
here="$(cd "$(dirname "$0")" && pwd)"
editor="$(dirname "$here")"

if [ -n "$hub" ]; then
  fresh=$(mktemp -d)
  trap 'rm -rf "$fresh"' EXIT
  mkdir -p "$fresh/src" "$out"
  cp "$here/hub/Cargo.toml" "$here/hub/build.rs" "$here/hub/Dockerfile" "$here/hub/railway.toml" "$here/hub/README.md" "$fresh/"
  cp "$here/hub/gitignore" "$fresh/.gitignore"
  cp "$here/hub/main.rs" "$fresh/src/main.rs"
  for f in animation carve character constraints ground guard gui_cmds kept looks names netplay online payments person physics pixels project roblox_materials roblox_terrain scene shapes shop skeleton social terrain transport walkers; do
    cp "$editor/src/$f.rs" "$fresh/src/"
  done
  rsync -a --exclude python.rs "$editor/src/scripting/" "$fresh/src/scripting/"
  # its own lock file: the editor's, cut down to what the hub uses (nothing is downloaded)
  cp "$editor/Cargo.lock" "$fresh/"
  (cd "$fresh" && rustup run stable cargo update --workspace --offline --quiet) \
    || { echo "couldn't make the hub's Cargo.lock (needs rustup, and the editor built once)" >&2; exit 1; }
  # (mirrored into $out, keeping its git history and any build there)
  rsync -a --delete --exclude /.git --exclude /target --exclude /mobius-data "$fresh/" "$out/"
  echo "Ready in $out ($(cd "$out" && git ls-files 2>/dev/null | wc -l | tr -d ' ') files tracked; $(find "$out/src" -type f | wc -l | tr -d ' ') source files). Then, in that folder:"
  echo "  cargo run --release            (a hub on localhost:8080)"
  echo "  or push it, and deploy it on Railway with a volume mounted at /data"
  exit 0
fi
engine="$(dirname "$editor")/mobius-game-engine"
[ -d "$engine" ] || { echo "can't find the engine at $engine" >&2; exit 1; }

mkdir -p "$out"
# only what the server's build reads: sources, the lock files, the engine's shaders and the few
# files they embed (no demo models, sounds, material photos, examples or docs)
# (gathered fresh, then mirrored into $out, leaving any target/ a build or an IDE made there)
fresh=$(mktemp -d)
trap 'rm -rf "$fresh"' EXIT
rsync -a --prune-empty-dirs \
  --include /Cargo.toml --include /Cargo.lock --include /.cargo/ --include /.cargo/config.toml \
  --include '/src/***' --include /assets/ --include /assets/fonts/ --include '/assets/fonts/***' \
  --exclude '.DS_Store' --exclude '*' "$editor/" "$fresh/mobius-editor/"
rsync -a --prune-empty-dirs \
  --include /Cargo.toml --include /Cargo.lock --include '/src/***' --include '/shaders/***' \
  --include /textures/ --include '/textures/engine/***' \
  --exclude '.DS_Store' --exclude '*' "$engine/" "$fresh/mobius-game-engine/"
for part in mobius-editor mobius-game-engine; do
  rsync -a --delete --exclude /target "$fresh/$part/" "$out/$part/"
done
rsync -a --delete --exclude target --exclude .git --exclude .DS_Store "$project/" "$out/game/"
cp "$here/Dockerfile" "$out/"
cp "$here/railway.toml" "$out/"
cp "$here/dockerignore" "$out/.dockerignore"
cp "$here/dockerignore" "$out/.railwayignore"
echo "Ready in $out ($(du -sh "$out" | cut -f1)). Then, in that folder:"
echo "  docker build -t mobius-server . && docker run --rm -p 8080:8080 mobius-server"
echo "  or: railway up"
