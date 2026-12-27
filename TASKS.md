# Aufgaben png2svg

## In Arbeit

### WinGet: Editor ohne OpenGL starten (GPT, 2026-12-27)
- [x] Kandidat im getrennten Zweig: Direct3D 12 für den Windows-Editor, bisheriger Glow-Renderer bei Bedarf explizit wählbar. Windows-MSVC-Crosscheck inklusive Testcode grün; die Tests sind auf Linux wegen des bestehenden Windows-Updaters nicht ausführbar. Nächster Schritt: tatsächliche Windows-Prüfung mit dem Paket aus genau diesem Commit.
- [x] Windows-CI [52178884938](https://github.com/tariktech7/png2svg/actions/runs/52178884938): 382 App- und 9 Installer-Tests, Paketbau, stille Installation und gerenderter erster Start erfolgreich mit Direct3D 12 auf dem Microsoft Basic Render Driver (CPU). Der zweite Bildtest lief in einen Timeout; noch keine Paketfreigabe.
- [x] Kandidat korrigiert: Der Wechsel der Ansicht hat den fertigen Hintergrundjob der ausgeblendeten Bildseite dauerhaft als beschäftigt markiert und damit den Screenshot blockiert. Beide Vorschau-Ergebnisse werden jetzt unabhängig von der Sichtbarkeit abgeholt, Regressionstest ergänzt, Windows-MSVC-Crosscheck einschließlich Testcode bestanden. Nächster Schritt: Windows-CI mit unveränderter Bildprüfung wiederholen.
- [ ] Native Prüfung wiederholen: gerendertes Bild, CLI-Export, Deinstallation, spezifischer vGPU-aus-Sandbox-Test und Hardware-Grafikadapter. Noch kein neuer Release oder geändertes WinGet-Manifest.

### Großes Update 3.0 (2026-12-24, Claude)
Ziel: ganzes Projekt analysieren, Logo reparieren, App deutlich schneller machen und neue Funktionen bauen, bis es ein großes Update ist. Veröffentlichung erst nach Tariks Ja.
- [x] Analyse: Codegraph aktualisiert, Messwerte (Foto 1,6 MP ca. 2 s, davon 1,5 s Verläufe; SVG absolut geschrieben und groß; Icon 256 px gestreift). Nächster Schritt: Logo.
- [x] Logo neu gezeichnet: `tools/make-icon.py` schreibt alle Größen (ico, App, Store-Kacheln), in der App angesehen, keine Streifen mehr. Nächster Schritt: resources.pri fürs Store-Paket.
- [x] Leistung Umwandlung: 16 Testbilder zusammen ca. 2,5x schneller (große Fotos 4,5 s auf 1,5 s), Start der Kommandozeile 85 ms auf 20 ms, SVG-Dateien ca. 35 % kleiner, Bildqualität gleich (PSNR 36,6). Laufzeitbibliothek ist jetzt eingebaut. 356 Tests grün. Nächster Schritt: Bearbeiten und Undo.
- [x] Leistung im Editor: kleine Undo-Schritte, 3D-Vorschau und alle Exporte laufen im Hintergrund, Schließen wartet auf eine halb geschriebene Datei. Nächster Schritt: Drehen der 3D-Vorschau bei großen Fotos messen.
- [x] Neue Eingaben: WebP und AVIF mit echten Fotos über die CLI geprüft, HEIC nur über die Tests (kein HEIC-Foto da). Nächster Schritt: ein Handyfoto als HEIC probieren.
- [x] Neue Ausgaben: PDF, EPS, DXF, PNG in jeder Größe, ICO in App, CLI und Batch; Projektdatei Version 6 speichert Format und Sticker. EPS wurde noch in keinem Programm geöffnet. Nächster Schritt: Speichern-Dialog und Zwischenablage von Hand prüfen, MCP-Server um `format` und `make` erweitern.
- [x] Sticker-Rand mit Schnittlinie, Malen nach Zahlen, Umrisse: Abschnitt „Turn it into“ im Fenster, per Bildschirmfoto angesehen. Nächster Schritt: Doku.
- [x] Formen genauer: 18 % weniger Formfehler, 57 % kleinere SVGs bei bekannten Formen, dünne Schrift bleibt erhalten. Nächster Schritt: keiner.
- [x] Reste: Updater prüft die SHA-256, die GitHub je Datei nennt (eigene SHA256SUMS unnötig), resources.pri im Store-Paket, MCP-Server mit `format` und `make` (75 Prüfungen grün). Offen: kleinste transparente Löcher (paints_all), Store-Text.
- [x] Doku, Bilder, Release-Notizen (docs/release-notes/v3.0.0.md), Version 3.0.0, 382 App-Tests und 9 Installer-Tests grün; Zwischenablage und Speichern-Dialog am echten Fenster geprüft. Nächster Schritt: Tariks Ja zur Veröffentlichung, dann Tag v3.0.0 und MSIX in den Store.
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
- [x] 2.0.0 ist im Store freigegeben; README verweist auf den Store. Nächster Schritt: nach der Freigabe prüfen, dass der Store 3.0.0 ausliefert.
- [x] WinGet-Antrag #512388 auf 3.0.0 aktualisiert, CLA bestätigt und stiller Installationsschritt bestanden. Offener Befund ist jetzt der Start des Editors in der Test-VM, siehe Testzweig oben; noch keine Paketfreigabe.

## Erledigt
- [x] 3.0.0 auf GitHub veröffentlicht (2026-12-24): Lauf grün, Latest mit Setup, Portable-ZIP und exe, Prüfsumme und Version nachgeprüft.
- [x] 3.0.0 im Microsoft Store eingereicht (2026-12-24): Paket validiert, Texte, fünf neue Bilder und Kacheln mit dem neuen Logo. Nächster Schritt: Zertifizierung abwarten (bis 3 Werktage).
- [x] 2.0.3 veröffentlicht (2026-12-20): Workflow grün, Latest mit Setup, Portable-ZIP und exe. Nächster Schritt: MSIX 2.0.3 nach Store-Freigabe einreichen.
- [x] 2.0.2 veröffentlicht (Updater-Fix), winget-Manifest validiert.
