#!/usr/bin/env bash
# Compile la page du simulateur et la sert sur http://127.0.0.1:8765/ (localhost, que les
# navigateurs exigent pour le micro).
#
# Usage : scripts/web.sh           compile puis sert la page
#         scripts/web.sh --build   compile seulement
#
# CARGO_TARGET_DIR garde la compilation hors du dépôt (par défaut ~/.cache/board-esp-web).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
crate="$root/board-web"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/board-esp-web}"

# wasm-bindgen-cli doit avoir la version de la crate wasm-bindgen du Cargo.lock, sinon la page
# ne se charge pas. Le Cargo.lock naît à la première compilation.
if [ ! -f "$crate/Cargo.lock" ]; then
  (cd "$crate" && cargo fetch >/dev/null)
fi
wanted="$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/version = |"/, ""); print; exit }' "$crate/Cargo.lock")"
have="$(wasm-bindgen --version 2>/dev/null | awk '{ print $2 }' || true)"
if [ "$have" != "$wanted" ]; then
  echo "web.sh : wasm-bindgen-cli ${have:-absent}, mais board-web/Cargo.lock demande $wanted." >&2
  echo "Installer la bonne version : cargo install wasm-bindgen-cli --version $wanted --locked" >&2
  exit 1
fi

(cd "$crate" && cargo build --release)
wasm-bindgen --target web --out-dir "$crate/www/pkg" \
  "$CARGO_TARGET_DIR/wasm32-unknown-unknown/release/board_web.wasm"

# La page du badge charge Stack UI depuis le dossier qu'elle sert.
rm -rf "$crate/www/stack-ui"
cp -R "$root/ui/stack-ui" "$crate/www/stack-ui"

if [ "${1:-}" = "--build" ]; then
  exit 0
fi
exec python3 -m http.server 8765 --bind 127.0.0.1 --directory "$crate/www"
