# C64-Emulator für den Browser

Ein zyklengenau arbeitender C64-Emulator (PAL) mit 1541-Laufwerk. Der Kern ist in Rust geschrieben und läuft als WebAssembly, die Oberfläche ist TypeScript ohne Framework.

**Ausprobieren:** https://trapanotto.github.io/c64/

## Was emuliert wird

- 6510 mit allen 256 Opcodes, ein Buszugriff pro Takt
- VIC-II 6569: Badlines, Sprites, Rasterinterrupts, offene Ränder, FLI/FLD
- zwei CIA 6526, SID 6581 und 8580
- 1541 mit eigener CPU, zwei VIA 6522 und echtem GCR-Bitstrom
- Dateien: PRG, P00, T64, D64, G64, CRT (Standard, Ocean, System 3, Dinamic, Magic Desk, EasyFlash ohne Flash-Schreiben)

## ROMs

Mitgeliefert sind die freien [MEGA65 Open ROMs](https://github.com/MEGA65/open-roms) (LGPL 3, siehe `roms/open/LICENSE`). Ihr BASIC ist noch unvollständig. Eigene ROM-Dateien lassen sich in der Oberfläche laden. Sie bleiben im Browser und werden nicht hochgeladen. Das 1541-Laufwerk braucht ein eigenes 1541-ROM. Ohne dieses lassen sich Programme aus D64-Dateien trotzdem direkt starten.

## Bauen

Voraussetzungen: Rust mit dem Target `wasm32-unknown-unknown` und Node.js.

```
cd web
npm install
npm run wasm
npm run dev
```

`npm run build` erzeugt die statische Seite in `web/dist`.

## Testen

```
node tools/fetch-cpu-tests.mjs
cargo test --workspace --release
```

Der erste Befehl lädt rund 40 MB Referenzdaten von [SingleStepTests/65x02](https://github.com/SingleStepTests/65x02) (MIT). Damit wird jeder CPU-Befehl Zyklus für Zyklus verglichen. Ohne die Daten wird dieser Test übersprungen.

## Bekannte Grenzen

- Nur PAL.
- Die 1541 wurde bisher nur mit eigenen Test-ROMs geprüft.
- SID-Filter und kombinierte Wellenformen sind Näherungen.
- Einige Feinheiten von VIC-II und CIA folgen der Dokumentation und sind nicht gegen echte Hardware gemessen.

Aufbau und Schnittstellen: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
