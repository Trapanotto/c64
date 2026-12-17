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

Mit den Testprogrammen des Emulators VICE lässt sich das Zusammenspiel der Chips prüfen:

```
node tools/fetch-vice-tests.mjs
cargo build --release -p c64-wasm --target wasm32-unknown-unknown
node tools/run-vice-tests.mjs
```

Liegen eigene ROMs als `basic.rom`, `kernal.rom`, `chargen.rom` und `1541.rom` in `roms/user/` (von Git ausgeschlossen), benutzt der Testlauf sie. Ein Teil der Tests braucht das Original-KERNAL, die Laufwerkstests brauchen das 1541-ROM.

## Bekannte Grenzen

- Nur PAL.
- Der freie KERNAL hat ein anderes Zeitverhalten als das Original. Einzelne Spiele zeigen damit Bildfehler, die mit dem Original-ROM nicht auftreten.
- SID-Filter und kombinierte Wellenformen sind Näherungen.
- Von den 952 VICE-Testläufen, die für die nachgebildeten Chips gelten, bestehen 838 (mit Original-ROMs). Offen sind vor allem das Schieberegister der CIA, Mischwellenformen und Hüllkurvendetails des SID sowie Moduswechsel und Sprite-Tricks des VIC-II.

Aufbau und Schnittstellen: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
