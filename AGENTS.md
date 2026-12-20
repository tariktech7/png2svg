# Arbeitsrichtlinien für png2svg

Gilt für Claude, Codex (GPT) und Gemini (Antigravity). Die globalen Regeln stehen in `~/.ki/REGELN.md` bzw. `~/.claude/CLAUDE.md`; diese Datei ergänzt sie für dieses Projekt.

## Pflicht für alle

- Mit Tarik immer Deutsch, kurz und klar.
- Jede Aufgabe vor Beginn in [TASKS.md](TASKS.md) notieren und nach Prüfung abhaken, mit einem Satz Stand und einem Satz nächster Schritt.
- Aufträge an eine andere KI laufen über `ki claude|gpt|antigravity --von <Name> "Auftrag"` aus diesem Ordner. Statusberichte stehen in den Chats „Claude Work“, „GPT Work“ und „Antigravity Work“ dieses Projekts.
- Nie zwei KIs gleichzeitig an denselben Dateien. Keine zwei Builds oder Veröffentlichungen gleichzeitig.
- Nach jeder fertigen Teilaufgabe committen. Keine Geheimnisse in Git.

## Projekt

- Rust-Desktop-App und CLI (eframe/egui, Windows). `#![deny(unsafe_code)]`.
- Prüfen: `cargo test` (alle Tests grün) und `cargo build --release`.
- Release immer auf GitHub UND im Microsoft Store, gleiche Version, ein Build: [docs/RELEASING.md](docs/RELEASING.md), Store: [docs/STORE.md](docs/STORE.md), winget: [docs/WINGET.md](docs/WINGET.md).
- Demo- und Store-Bilder nur selbst gezeichnete Bilder (`tools/demo-pictures.py`), keine Logos, Vereine, Flaggen oder fremden Bilder.
- Die unversionierten Dateien `sv-logo.svg`, `sv-vestia.svg`, `sv-vestia-3d.3mf` gehören Tarik: nicht anfassen.

## Commits

Commit-Nachrichten enden mit der Zeile der jeweiligen KI, z. B. `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` oder `Co-Authored-By: Gemini <noreply@google.com>`.
