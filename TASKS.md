# Aufgaben png2svg

## In Arbeit

### Projekt-Check durch GPT und Antigravity (2026-12-20)
Ziel: Beide analysieren getrennt Fehler und Schwachstellen; Claude entscheidet, was gefixt wird; GPT setzt um.
- [x] ki-Projektdateien angelegt (AGENTS.md, CLAUDE.md, GEMINI.md, TASKS.md). Nächster Schritt: Analysen starten.
- [x] GPT-Analyse (nur lesen): 4 Befunde (CLI überschreibt Eingabe, Update-Neustart ohne Sicherung, Autosave-Test, Workflow ohne Tests/Versionscheck).
- [x] Antigravity-Analyse (nur lesen): Updater-Härtung, PNG-Limits, winget-Bedingung, STL/3D-Fehler, .pspj- und CLI-Validierung u. a.
- [x] Entscheidung (Claude): Teil GPT = CLI/Config/Updater/GUI-Updates+Batch/Workflow/Doku; Teil Antigravity = PNG-Decoder, STL/3D, GUI-Druck, .pspj. Zurückgestellt: paints_all, JPEG-Speicher, Undo-Speicher, MCP-Härtung, threemf weld, Druckberechnung im Hintergrund, Farbgrenzen vereinheitlichen, SHA-Prüfung im Updater.
- [x] Teil GPT umgesetzt und geprüft: 349 App-Tests, 9 Installer-Tests und Release-Build grün. Nächster Schritt: Claude prüft und committet den Gesamtstand.
  - [x] CLI-Ausgabepfade und CLI-/Konfigurationswerte geprüft, inklusive Hardlinks und PNG auf stdout im CLI-Smoke-Test. Nächster Schritt: Diff übernehmen.
  - [x] Update-Härtung und Batch-Fixes umgesetzt, Rust-Tests grün. Nächster Schritt: Update-Neustart mit Testinstallation durchspielen.
  - [x] Release-Sperren, winget-Bedingung und Doku aktualisiert. Der lokale Versionscheck akzeptiert den passenden Tag und weist den falschen ab. Nächster Schritt: Workflow beim nächsten Release beobachten.
  - [x] Temporäres Prüfverzeichnis `target/gpt-fix-review` entfernt (Claude).
- [x] Teil Antigravity umgesetzt: PNG-Limits, STL/3D-Fixes, GUI-STL mit Hintergrund, .pspj-Prüfung. Danach die drei von GPT eingebauten Crates (same-file, serde_json, url) wieder entfernt; Abhängigkeiten nur eframe und windows-sys.
- [x] Claude geprüft: cargo test 349/349 grün, Release-Build grün, committet. Offen: Store-Manifest-Text (BMP/STL/3MF) und SHA256SUMS im Workflow nicht umgesetzt; Update-Neustart beim nächsten Release real testen.

### Offen aus früheren Arbeiten
- [x] winget: erster Pull Request gestellt (2.0.3): https://github.com/microsoft/winget-pkgs/pull/512388. Nächster Schritt: Prüfung durch Microsoft abwarten; danach optional Secret `WINGET_TOKEN` für automatische Updates.
- [ ] Nach Store-Freigabe: Update mit aktueller MSIX einreichen, Screenshot 3 gegen `target/store-shots/png2svg-3-photo.png` tauschen, README auf Store-Download umstellen.

## Erledigt
- [x] 2.0.3 veröffentlicht (2026-12-20): Workflow grün, Latest mit Setup, Portable-ZIP und exe. Nächster Schritt: MSIX 2.0.3 nach Store-Freigabe einreichen.
- [x] 2.0.2 veröffentlicht (Updater-Fix), winget-Manifest validiert.
