#!/usr/bin/env bash
# Compile le programme de mesure C (ESP-IDF 6.1, dans un conteneur) et copie l'image dans
# reference-c/bilan/build/. Le script n'appelle ni espflash ni idf.py flash.
# Usage : ./build.sh <full|partial> <screen|radios>
# Il utilise podman s'il est installé, sinon docker.
set -euo pipefail

usage() {
  echo "usage : build.sh <full|partial> <screen|radios>" >&2
  exit 2
}
[ $# -eq 2 ] || usage
config=$1
variant=$2
case $config in full | partial) ;; *) usage ;; esac
case $variant in screen | radios) ;; *) usage ;; esac

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)

# Même image et même empreinte que bootloader/build.sh.
idf_tag=v6.1
idf_digest=sha256:81893c71bb5e570088901f21def8684c25cd2a9020281bd01b843a7655edb18c
image=docker.io/espressif/idf:$idf_tag@$idf_digest

if command -v podman >/dev/null 2>&1; then
  runtime=podman
elif command -v docker >/dev/null 2>&1; then
  runtime=docker
else
  echo "build.sh : ni podman ni docker n'est installé." >&2
  exit 1
fi

defaults="sdkconfig.defaults;sdkconfig.$config"
[ "$variant" = radios ] && defaults="$defaults;sdkconfig.radios"

# La compilation se fait dans un dossier temporaire hors du dépôt, et seule l'image revient.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/main"
cp "$here/CMakeLists.txt" "$here"/sdkconfig.* "$here/dependencies.lock" "$work/"
cp "$here"/main/* "$work/main/"
cp "$repo/partitions.csv" "$work/partitions.csv"

# Avec docker, le conteneur tourne en root : il rend la propriété à l'utilisateur à sa sortie.
# Podman sans root n'a rien à rendre. Pas de --user : l'image attend root.
# Deux tâches de compilation à la fois : la machine podman n'a que 2 coeurs et 2 Go de mémoire.
# Un volume garde le cache de compilation entre deux appels : LVGL est long à compiler.
"$runtime" run --rm -v "$work":/work -v bilan-ccache:/ccache -e CCACHE_DIR=/ccache -w /work "$image" bash -c '
  set -euo pipefail
  if [ "$1" = docker ]; then
    trap "chown -R $2:$3 /work || true" EXIT
  fi
  idf.py -D "SDKCONFIG_DEFAULTS=$4" reconfigure
  cmake --build build -j 2
' bash "$runtime" "$(id -u)" "$(id -g)" "$defaults"

built="$work/build/bilan.bin"
if [ ! -s "$built" ]; then
  echo "build.sh : bilan.bin introuvable après la compilation." >&2
  exit 1
fi

name=bilan-$config-$variant
mkdir -p "$here/build"
cp "$built" "$here/build/$name.bin"
cp "$work/build/bilan.elf" "$here/build/$name.elf"
cp "$work/build/bilan.map" "$here/build/$name.map"
cp "$work/sdkconfig" "$here/build/$name.sdkconfig"
# Les versions résolues des dépendances restent figées dans le dépôt.
cp "$work/dependencies.lock" "$here/dependencies.lock"

size=$(wc -c <"$here/build/$name.bin")
echo "--- reference-c/bilan/build/$name.bin écrit :"
echo "$size octets"
shasum -a 256 "$here/build/$name.bin"
if [ "$size" -gt $((0x400000)) ]; then
  echo "build.sh : l'image dépasse l'emplacement de 4 Mio." >&2
  exit 1
fi
