#!/usr/bin/env bash
# Lance le firmware dans l'émulateur esp32sim, avec le modèle de la carte 1.75C.
#
# Usage : scripts/esp32sim.sh [options d'esp32sim...]   compile puis émule 10 secondes
#         scripts/esp32sim.sh --build                   compile et assemble seulement
#
# Tout ce qui est récupéré ou compilé reste dans ~/.cache/board-esp-esp32sim (ou sous
# XDG_CACHE_HOME). La révision d'esp32sim est dans tools/esp32sim/upstream.
# ESP32SIM_ROM_DIR désigne un dossier de ROM déjà présent, qui n'est alors pas modifié.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cache="${XDG_CACHE_HOME:-$HOME/.cache}/board-esp-esp32sim"
src="$cache/src"
patch="$root/tools/esp32sim/amoled175c.patch"
url="$(sed -n 's/^url=//p' "$root/tools/esp32sim/upstream")"
rev="$(sed -n 's/^rev=//p' "$root/tools/esp32sim/upstream")"
build_only=
if [ "${1:-}" = "--build" ]; then
  build_only=1
  shift
fi

die() {
  echo "esp32sim.sh : $*" >&2
  exit 1
}
# Les deux outils du firmware sont vérifiés avant la longue compilation de l'émulateur.
espflash --version >/dev/null 2>&1 ||
  die "espflash est absent du PATH (ou son shim ne désigne aucune version). Installer espflash 4.7.0."
command -v xtensa-esp32s3-elf-gcc >/dev/null ||
  die "l'éditeur de liens Xtensa est absent du PATH. Charger l'environnement d'espup (~/export-esp.sh)."

# L'émulateur n'est recompilé que si la révision ou le correctif a changé.
stamp="$rev $(git hash-object "$patch")"
emulator="$cache/target/release/esp32sim"
if [ ! -x "$emulator" ] || [ "$(cat "$cache/stamp" 2>/dev/null || true)" != "$stamp" ]; then
  rm -f "$cache/stamp"
  [ -d "$src/.git" ] || git init -q "$src"
  git -C "$src" cat-file -e "$rev^{commit}" 2>/dev/null || git -C "$src" fetch -q --depth 1 "$url" "$rev"
  # Copie propre de la révision : le correctif précédent disparaît.
  git -C "$src" checkout -q --force --detach "$rev"
  git -C "$src" clean -qfdx
  git -C "$src" apply --whitespace=nowarn "$patch" ||
    die "tools/esp32sim/amoled175c.patch ne s'applique plus à la révision $rev. Adapter le correctif ou revenir à la révision précédente."
  (cd "$src" && CARGO_TARGET_DIR="$cache/target" cargo build --release --locked --bin esp32sim)
  echo "$stamp" >"$cache/stamp"
fi

# La feature sim saute le démarrage du Bluetooth, qui bloque dans l'émulateur.
(cd "$root" && CARGO_TARGET_DIR="$cache/firmware" cargo +esp build --release --bin board-esp --features sim)
elf="$cache/firmware/xtensa-esp32s3-none-elf/release/board-esp"
espflash save-image --chip esp32s3 --merge --flash-size 32mb \
  --bootloader "$root/bootloader/bootloader.bin" --partition-table "$root/partitions.csv" \
  --target-app-partition ota_0 "$elf" "$cache/flash.bin"

# Les ROM de démarrage viennent d'Espressif (Apache-2.0), par le script d'esp32sim qui vérifie
# leur empreinte.
if [ -z "${ESP32SIM_ROM_DIR:-}" ]; then
  "$src/tools/fetch-rom-elfs.sh" "$cache/roms"
  export ESP32SIM_ROM_DIR="$cache/roms"
fi

if [ -n "$build_only" ]; then
  exit 0
fi
exec "$emulator" --chip s3 --board waveshare-amoled175c --boot rom --flash-mb 32 --psram-mb 8 \
  --flash-image "$cache/flash.bin" --elf "$elf" --console usb --no-dump --max-seconds 10 "$@"
