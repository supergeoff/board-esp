#!/usr/bin/env bash
# Compile le bootloader ESP-IDF (second étage) de board-esp, avec retour arrière activé.
# Le résultat remplace bootloader/bootloader.bin. Le script utilise podman s'il est installé,
# sinon docker. Le premier lancement télécharge l'image espressif/idf, qui est volumineuse.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)

# Version d'ESP-IDF : voir bootloader/README.md pour la raison de ce choix.
idf_tag=v6.1
# Empreinte de l'index de l'image $idf_tag : elle fige le contenu, car un tag peut être repoussé.
# Le tag reste dans la référence pour la lisibilité. Voir bootloader/README.md pour la mettre à jour.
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

# Le projet ESP-IDF vit dans un dossier temporaire hors du dépôt, et seul le binaire revient.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp "$here/sdkconfig.defaults" "$work/sdkconfig.defaults"

# Avec docker, le conteneur tourne en root : les fichiers créés dans /work appartiendraient à root
# sur l'hôte. Le conteneur rend donc la propriété à l'utilisateur à sa sortie (trap EXIT), y compris
# si la compilation échoue, car sinon le nettoyage ci-dessus ne pourrait pas supprimer ces fichiers.
# Podman sans root fait correspondre root à l'utilisateur, et n'a rien à rendre. Pas de --user :
# l'image attend root.
"$runtime" run --rm -v "$work":/work -w /work "$image" bash -c '
  set -euo pipefail
  if [ "$1" = docker ]; then
    trap "chown -R $2:$3 /work || true" EXIT
  fi
  idf.py create-project bootloader_build
  cd bootloader_build
  cp /work/sdkconfig.defaults .
  idf.py set-target esp32s3
  idf.py bootloader
' bash "$runtime" "$(id -u)" "$(id -g)"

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
