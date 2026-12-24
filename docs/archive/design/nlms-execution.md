# SDD ledger — plan: docs/superpowers/plans/2026-12-19-nlms-phase-10.md

Git local `phase-10-nlms`, branche de base `045301a`, plan `5c49fa7`. Le dossier de travail reste sur Drive selon AGENTS.md. Le journal technique temporaire reste hors dépôt.

Pre-flight: Task 1 -> Task 2 : `probe` génère le PCM TX et `analyze` consomme des trames RX de 8 octets et une horloge µs.
Ruling: le rapport d’une prise complète expose les quatre créneaux même si le filtre est refusé, avec `Report.result` pour le diagnostic — les données aident à repérer une erreur de routage — aucune atténuation n’est annoncée si la référence est invalide.
Ruling: la copie de travail Drive est imposée, donc isolation par branche uniquement et fichiers de suivi hors dépôt.
Task 1: complete (5c49fa7..HEAD, host-tests.sh 66 passed, log nlms-host-1.log)
Task 2: complete (ed99fc4, both ESP release builds succeeded, 67 host + 32 simulated tests).
Final review: whole-branch review of 045301a..ed99fc4. Fixed premature amplifier activation, brief mute loss, late DMA errors and invalid dB windows. Regressions observed red then green; 72 host and 44 simulated tests pass. Both release variants rebuilt. Flash and hardware measurements still require agreement.
Final: minor (deferred): amplifier remains off if HAL start blocks synchronously; the monitor reports the delay but cannot recover the task.
Final: minor (deferred): TDM RX has 128 ms of buffer headroom. Do not resize or reclaim the unused TX buffer without measurements on the board.
Task 3 pre-flight 583317f: Task 2 supplies run/record and RX flags. No interface conflict. Seven generic DMA messages reproduced, 19 tests green after instrumentation. Simulating a 3 ms copy then waiting 2 ms exposes a 5 ms reading.
Task 3: Ruling: conserver progress pour STALL, horodater à part la fin de copie pour gap_us ; déplacer progress changerait le délai de rejet. Le surcoût est une lecture d’horloge par copie.
Task 3: local trace 583317f..593b9ca, 133 tests passed, dma-verified-*.log; both builds, trace only in nlms. Quality: 156 max, 0 duplicates, 33 killed / 3 survived / 124 uncovered.
Independent review: no blocking issues. Added tests of early RX error, early TX completion and exact deadline. Verified 136 tests; 35 killed, 1 equivalent survivor (discarded initial bytes), 124 uncovered. No flash.
