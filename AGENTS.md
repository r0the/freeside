# Freeside – Arbeitsverfahren

## Commits

- Commits werden direkt auf dem Branch `main` erstellt.
- Commits und Pushes werden nur vorgenommen, wenn der Nutzer dies verlangt oder die Aufgabe dies eindeutig erfordert.

## Semantische Versionierung

Die Paketversion in `Cargo.toml` folgt Semantic Versioning 2.0.0 (`MAJOR.MINOR.PATCH`). Die Versionsänderung wird auch in `Cargo.lock` übernommen.

- **PATCH**: rückwärtskompatible Fehlerbehebungen
- **MINOR**: rückwärtskompatible neue Funktionen
- **MAJOR**: inkompatible, breaking Changes

Release-Tags haben das Format `vMAJOR.MINOR.PATCH`, beispielsweise `v0.2.0`.

## Deployment und Release

Ein Deployment wird nur durchgeführt, wenn der Nutzer dies ausdrücklich verlangt. In diesem Fall:

1. Die neue Version anhand des Umfangs der Änderungen nach den oben genannten SemVer-Regeln festlegen und in `Cargo.toml` sowie `Cargo.lock` aktualisieren.
2. Die Versionsänderung auf `main` committen.
3. Den separaten Build ausführen:

   ```sh
   scripts/build.sh
   ```

   Das Build-Skript führt `cargo fmt --check`, `cargo test` und
   `cargo build --release --bin freeside` aus. Splash wird nicht mitgeliefert;
   das zu deployende Binary ist `target/release/freeside`.
4. Den Tag `vMAJOR.MINOR.PATCH` auf dem zugehörigen `main`-Commit erstellen.
5. `main` und den neuen Tag pushen.
6. Das Binary lokal mit dem Deployment-Skript deployen und den Server neu starten.

Das Release-Skript ist `scripts/release.sh`. Es wird mit dem Versionsumfang
(`patch`, `minor` oder `major`) aufgerufen. Standardmäßig verwendet
`scripts/deploy.sh` das Verzeichnis `~/Library/Application Support/Freeside`;
der Server-Neustart nutzt den LaunchAgent `dev.freeside`. Beide Defaults können
über `FREESIDE_DEPLOY_DIR` beziehungsweise `FREESIDE_RESTART_COMMAND` oder die
entsprechenden CLI-Optionen überschrieben werden:

```sh
scripts/release.sh patch --dry-run
FREESIDE_DEPLOY_DIR=/absoluter/zielpfad \
FREESIDE_RESTART_COMMAND='/pfad/zum/neustart' \
scripts/release.sh minor
```

Alternativ können `FREESIDE_DEPLOY_SCRIPT`, `FREESIDE_DEPLOY_DIR`,
`FREESIDE_RESTART_COMMAND` und `FREESIDE_REMOTE` gesetzt werden. Das
Deployment-Skript wird mit dem Binary-Pfad und der Version aufgerufen; das
Neustartkommando erhält `FREESIDE_VERSION`, `FREESIDE_TAG` und
`FREESIDE_BINARY` in der Umgebung. Ungültige Zielverzeichnisse oder fehlende
Neustartkonfigurationen werden vor Versionsänderung, Commit, Tag oder Push
abgefangen.
