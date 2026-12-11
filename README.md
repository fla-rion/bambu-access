# Bambu Access

[English below](#english)

Eine barrierefreie Oberfläche für Bambu Studio, auf Deutsch und Englisch. Alles ist mit der Tastatur bedienbar, und jedes Feld und jeder Knopf hat einen Namen für Screenreader. Das Slicen selbst übernimmt das installierte Bambu Studio.

Dies ist kein Produkt von Bambu Lab.

## Starten

1. [Bambu Studio](https://bambulab.com/download/studio) installieren und einmal öffnen, um den Drucker einzurichten.
2. `dist\bambu-access.exe` starten. Eine Installation ist nicht nötig.

Beim ersten Start übernimmt das Programm Drucker, Druckprofil und Filamente aus Bambu Studio. Fehlt Bambu Studio, erklärt ein Dialog, was zu tun ist.

## Ein Modell drucken

1. `Strg+O`: Modell auswählen (STL, OBJ, 3MF oder STEP).
2. `Strg+2`: Drucker, Druckplatte und Filament prüfen.
3. `Strg+3`: Druckprofil wählen und bei Bedarf Einstellungen ändern.
4. `F5`: Slicen. Danach öffnet sich das Ergebnis mit Druckzeit, Filamentverbrauch und Warnungen.
5. Im Ergebnis „Mit Bambu Connect drucken“ wählen.

`F1` zeigt alle Tastenkürzel.

## Grenzen

- Das Programm schickt Druckaufträge nicht selbst an den Drucker. Es übergibt sie an Bambu Connect oder Bambu Studio.
- Es gibt keine 3D-Ansicht. Stützen, Nähte und Farben lassen sich deshalb nicht aufmalen. Farben können pro Modell oder ab einer Höhe gewechselt werden.
- Beim Slicen wird die vergangene Zeit angezeigt, aber kein Prozentwert.
- Skripte zur Nachbearbeitung des G-Codes werden nicht ausgeführt.
- Zu Einstellungen, für die Bambu Studio keine deutsche Übersetzung hat, erscheint der englische Text.

## Selbst bauen

Nötig sind Rust mit dem Ziel `x86_64-pc-windows-gnu`, MinGW-w64 (zum Beispiel WinLibs) und CMake im `PATH`.

```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1   # holt libclang, einmalig
cargo build --release
cargo test --release
```

Der erste Bau übersetzt wxWidgets und dauert einige Minuten. Die Tests in `tests\` slicen mit dem installierten Bambu Studio und werden ohne es übersprungen.

`assets\options.json` enthält Namen, Beschreibungen und Grenzen aller Einstellungen. Die Datei wird mit `scripts\generate-options.ps1` aus dem Quelltext von Bambu Studio erzeugt.

## Lizenz

AGPL-3.0-only. Namen und Beschreibungen der Einstellungen stammen aus [Bambu Studio](https://github.com/bambulab/BambuStudio), das unter derselben Lizenz steht.

---

## English

An accessible front end for Bambu Studio, in German and English. Everything works with the keyboard, and every field and button has a name for screen readers. The installed Bambu Studio does the slicing.

This is not a product of Bambu Lab.

### Start

1. Install [Bambu Studio](https://bambulab.com/download/studio) and open it once to set up your printer.
2. Run `dist\bambu-access.exe`. No installation is needed.

On the first start the program takes over printer, print profile and filaments from Bambu Studio. If Bambu Studio is missing, a dialog explains what to do. The language can be changed on the Options tab (`Ctrl+8`).

### Print a model

1. `Ctrl+O`: choose a model (STL, OBJ, 3MF or STEP).
2. `Ctrl+2`: check printer, build plate and filament.
3. `Ctrl+3`: choose a print profile and change settings if needed.
4. `F5`: slice. The result opens with print time, filament use and warnings.
5. Choose “Print with Bambu Connect” in the result.

`F1` shows all keyboard shortcuts.

### Limits

- The program does not send jobs to the printer itself. It hands them to Bambu Connect or Bambu Studio.
- There is no 3D view, so supports, seams and colours cannot be painted on. Colours can be set per model or changed at a height.
- While slicing, the elapsed time is shown, but no percentage.
- G-code post-processing scripts are not run.

### Build

You need Rust with the target `x86_64-pc-windows-gnu`, MinGW-w64 (for example WinLibs) and CMake in the `PATH`. Run `scripts\setup.ps1` once, then `cargo build --release`. The first build compiles wxWidgets and takes a few minutes.

### Licence

AGPL-3.0-only. Names and descriptions of the settings come from [Bambu Studio](https://github.com/bambulab/BambuStudio), which has the same licence.