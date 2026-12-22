#!/usr/bin/env bash
# Compile la référence C de la veille profonde (ESP-IDF 6.1, dans un conteneur) et copie
# veille.bin dans reference-c/veille/build/. Le script n'appelle ni espflash ni idf.py flash.
# Il utilise podman s'il est installé, sinon docker.
set -euo pipefail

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

# La compilation se fait dans un dossier temporaire hors du dépôt, et seul le binaire revient.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/main"
cp "$here/CMakeLists.txt" "$here/sdkconfig.defaults" "$work/"
cp "$here/main/CMakeLists.txt" "$here/main/veille.c" "$work/main/"
cp "$repo/partitions.csv" "$work/partitions.csv"

# Avec docker, le conteneur tourne en root : il rend la propriété à l'utilisateur à sa sortie.
# Podman sans root n'a rien à rendre. Pas de --user : l'image attend root.
"$runtime" run --rm -v "$work":/work -w /work "$image" bash -c '
  set -euo pipefail
  if [ "$1" = docker ]; then
    trap "chown -R $2:$3 /work || true" EXIT
  fi
  idf.py build
' bash "$runtime" "$(id -u)" "$(id -g)"

built="$work/build/veille.bin"
if [ ! -s "$built" ]; then
  echo "build.sh : veille.bin introuvable après la compilation." >&2
  exit 1
fi

mkdir -p "$here/build"
cp "$built" "$here/build/veille.bin"
echo "--- reference-c/veille/build/veille.bin écrit :"
wc -c < "$here/build/veille.bin"
shasum -a 256 "$here/build/veille.bin"
