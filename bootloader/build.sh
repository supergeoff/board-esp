#!/usr/bin/env bash
# Compile le bootloader ESP-IDF (second étage) de board-esp, avec retour arrière activé.
# Le résultat remplace bootloader/bootloader.bin. Le script utilise podman s'il est installé,
# sinon docker. Le premier lancement télécharge l'image espressif/idf, qui est volumineuse.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)

# Version d'ESP-IDF : voir bootloader/README.md pour la raison de ce choix.
idf_tag=v6.1
image=docker.io/espressif/idf:$idf_tag

if command -v podman >/dev/null 2>&1; then
  runtime=podman
elif command -v docker >/dev/null 2>&1; then
  runtime=docker
else
  echo "build.sh : ni podman ni docker n'est installé." >&2
  exit 1
fi

# Le projet ESP-IDF vit dans un dossier temporaire hors du dépôt, et seul le binaire revient.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp "$here/sdkconfig.defaults" "$work/sdkconfig.defaults"

"$runtime" run --rm -v "$work":/work -w /work "$image" bash -c '
  set -euo pipefail
  idf.py create-project bootloader_build
  cd bootloader_build
  cp /work/sdkconfig.defaults .
  idf.py set-target esp32s3
  idf.py bootloader
'

built="$work/bootloader_build/build/bootloader/bootloader.bin"
if [ ! -s "$built" ]; then
  echo "build.sh : bootloader.bin introuvable après la compilation." >&2
  exit 1
fi

echo "--- Options retenues (sdkconfig généré) :"
grep -E '^CONFIG_(IDF_TARGET|BOOTLOADER_APP_ROLLBACK_ENABLE|PARTITION_TABLE_OFFSET)=' \
  "$work/bootloader_build/sdkconfig"

cp "$built" "$here/bootloader.bin"
echo "--- bootloader/bootloader.bin écrit :"
wc -c < "$here/bootloader.bin"
shasum -a 256 "$here/bootloader.bin"
