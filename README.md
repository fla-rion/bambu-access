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
2. `Strg+3`: Drucker, Druckplatte und Filament prüfen.
3. `Strg+4`: Druckprofil wählen und bei Bedarf Einstellungen ändern.
4. `F5`: Slicen. Danach öffnet sich das Ergebnis mit Druckzeit, Filamentverbrauch und Warnungen.
5. `Strg+P`: Drucker wählen und drucken. Das geht über Bambu Cloud mit der Anmeldung von Bambu Studio (nur Windows). Ohne Anmeldung hilft „Mit Bambu Connect drucken“ im Ergebnis.
   Der Reiter Druckerstatus (`Strg+0`) zeigt den Zustand des Druckers (Fortschritt, Schicht, Restzeit, Temperaturen, Fehler) und sagt Änderungen an. Dort kannst du pausieren, fortsetzen, abbrechen, die Geschwindigkeit ändern und kalibrieren.

`F1` zeigt alle Tastenkürzel.

## Updates

Bambu Access sucht beim Start nach einer neuen Version und fragt, ob es sie installieren soll. Im Reiter Optionen (`Strg+9`) wählst du den Update-Kanal und kannst die Suche beim Start abschalten. Im Menü Hilfe steht „Nach Updates suchen“.

- **Stabil:** nur veröffentlichte Versionen.
- **Dev:** ein neuer Stand nach jeder Änderung. Er kann Fehler haben.

Jedes Update ist signiert und wird vor der Installation geprüft. Unter Windows ersetzt das Update das Programm und startet es neu. Ein nicht gespeichertes Projekt ist danach wieder da. Unter macOS öffnet sich das Festplattenabbild, und du ziehst die neue Version selbst in den Ordner Programme, solange das Programm nicht mit einer Apple-Entwickler-ID signiert ist.

## Grenzen

- Direkt drucken geht nur unter Windows, nur über Bambu Cloud (nicht im LAN-Modus) und nur, wenn du in Bambu Studio angemeldet bist. Das Programm nutzt dafür das Netzwerk-Plugin von Bambu Studio. Nach einem Update von Bambu Studio kann es ein Update von Bambu Access brauchen.
- Es gibt keine 3D-Ansicht. Stützen, Nähte und Farben lassen sich deshalb nicht aufmalen. Farben können pro Modell oder ab einer Höhe gewechselt werden.
- Beim Slicen wird die vergangene Zeit angezeigt, aber kein Prozentwert.
- Skripte zur Nachbearbeitung des G-Codes werden nicht ausgeführt.
- Zu Einstellungen, für die Bambu Studio keine deutsche Übersetzung hat, erscheint der englische Text.

## Selbst bauen

Nötig sind Rust mit dem Ziel `x86_64-pc-windows-msvc`, Visual Studio Build Tools (C++) und CMake im `PATH`.

```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1   # holt libclang, einmalig
cargo build --release
cargo test --release
```

Der erste Bau übersetzt wxWidgets und dauert einige Minuten. Die Tests in `tests\` slicen mit dem installierten Bambu Studio und werden ohne es übersprungen.

`assets\options.json` enthält Namen, Beschreibungen und Grenzen aller Einstellungen. Die Datei wird mit `scripts\generate-options.ps1` aus dem Quelltext von Bambu Studio erzeugt.

## Versionen veröffentlichen

Einmalig einen Signaturschlüssel ohne Passwort erzeugen (minisign 2 oder neuer, `minisign -G -W -p minisign.pub -s minisign.key`). Dann im Repository unter Settings, Secrets and variables, Actions:

- Secret `MINISIGN_SECRET_KEY`: der ganze Inhalt von `minisign.key`.
- Variable `MINISIGN_PUBLIC_KEY`: die zweite Zeile von `minisign.pub`.

Den geheimen Schlüssel nie ins Repository legen. Ohne öffentlichen Schlüssel baut das Programm ohne Updater.

- **Dev:** Jeder Push auf `master` baut neu und ersetzt die Vorabversion `latest` (`.github/workflows/dev.yml`).
- **Stabil:** Ein Tag wie `v1.1.0` baut, signiert und veröffentlicht eine Version (`.github/workflows/release.yml`). Ein Tag mit Bindestrich, etwa `v1.1.0-beta.1`, wird zur Vorabversion.

Jede Version enthält `bambu-access.zip` (Windows) und `bambu-access.dmg` (macOS), jeweils mit `.minisig` daneben. Die Namen müssen so bleiben.

## Lizenz

AGPL-3.0-only. Namen und Beschreibungen der Einstellungen stammen aus [Bambu Studio](https://github.com/bambulab/BambuStudio), das unter derselben Lizenz steht.

---

## English

An accessible front end for Bambu Studio, in German and English. Everything works with the keyboard, and every field and button has a name for screen readers. The installed Bambu Studio does the slicing.

This is not a product of Bambu Lab.

### Start

1. Install [Bambu Studio](https://bambulab.com/download/studio) and open it once to set up your printer.
2. Run `dist\bambu-access.exe`. No installation is needed.

On the first start the program takes over printer, print profile and filaments from Bambu Studio. If Bambu Studio is missing, a dialog explains what to do. The language can be changed on the Options tab (`Ctrl+9`).

### Print a model

1. `Ctrl+O`: choose a model (STL, OBJ, 3MF or STEP).
2. `Ctrl+3`: check printer, build plate and filament.
3. `Ctrl+4`: choose a print profile and change settings if needed.
4. `F5`: slice. The result opens with print time, filament use and warnings.
5. `Ctrl+P`: choose the printer and print. This goes through Bambu Cloud with the sign-in of Bambu Studio (Windows only). Without a sign-in, use “Print with Bambu Connect” in the result.
   The Printer status tab (`Ctrl+0`) shows the state of the printer (progress, layer, time left, temperatures, errors) and announces changes. There you can pause, resume, stop, change the speed and calibrate.

`F1` shows all keyboard shortcuts.

### Updates

Bambu Access looks for a new version at start and asks whether to install it. On the Options tab (`Ctrl+9`) you choose the update channel and can turn off the check at start. The Help menu has “Check for updates”.

- **Stable:** released versions only.
- **Dev:** a new build after every change. It may have bugs.

Every update is signed and checked before it is installed. On Windows the update replaces the program and starts it again, and an unsaved project comes back. On macOS the disk image opens and you drag the new version into Applications yourself, as long as the app is not signed with an Apple Developer ID.

### Limits

- Printing directly works only on Windows, only through Bambu Cloud (not in LAN mode) and only while you are signed in to Bambu Studio. It uses the network plugin of Bambu Studio, so an update of Bambu Studio may need an update of Bambu Access.
- There is no 3D view, so supports, seams and colours cannot be painted on. Colours can be set per model or changed at a height.
- While slicing, the elapsed time is shown, but no percentage.
- G-code post-processing scripts are not run.

### Build

You need Rust with the target `x86_64-pc-windows-msvc`, the Visual Studio Build Tools (C++) and CMake in the `PATH`. Run `scripts\setup.ps1` once, then `cargo build --release`. The first build compiles wxWidgets and takes a few minutes.

### Licence

AGPL-3.0-only. Names and descriptions of the settings come from [Bambu Studio](https://github.com/bambulab/BambuStudio), which has the same licence.