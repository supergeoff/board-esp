# Sources du projet

- **Kaneo** porte le statut des étapes et leur suivi dans les commentaires.
- Le document Google **Findings** porte les mesures, les comparaisons C/Rust et les causes.
- Ce dépôt porte le code, le plan dans `docs/plan.md` et les spécifications de phases dans `docs/phases/`. Une phase validée sur la carte est fusionnée dans `main`. Ne pas créer de fichier d'état dans le dépôt. Les plans terminés sont déplacés dans `docs/archive/`.
- Les fiches HTML du Drive illustrent une phase terminée, sans points ouverts.
- La mémoire garde les décisions et le matériel, jamais l'avancement.
- Le dépôt se clone en dépôt Git normal dans le dossier des dépôts de chaque machine (`~/Developer/board-esp` sur le Mac). GitHub est la copie de référence.
- Les worktrees vont dans `~/.cache/worktrees/board-esp/`, jamais dans le dossier des dépôts, et sont supprimés après la fusion.
- `.local/`, ignoré par Git, garde les mesures, firmwares de test et sauvegardes de la carte, qui ne sont jamais publiés.
