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
3. Die Prüfungen und den Release-Build ausführen:

   ```sh
   cargo fmt --check
   cargo test
   cargo build --release --bins
   ```

   Das zu deployende Binary ist `target/release/freeside`.
4. Den Tag `vMAJOR.MINOR.PATCH` auf dem zugehörigen `main`-Commit erstellen.
5. `main` und den neuen Tag pushen.
6. Das Binary lokal mit dem Deployment-Skript deployen und den Server neu starten.

Das Release-Skript ist `scripts/release.sh`. Es wird mit dem Versionsumfang
(`patch`, `minor` oder `major`) aufgerufen, beispielsweise:

```sh
scripts/release.sh patch --dry-run
scripts/release.sh patch --deploy-script /pfad/zum/deploy.sh --restart-command '/pfad/zum/neustart'
```

Alternativ können `FREESIDE_DEPLOY_SCRIPT`, `FREESIDE_RESTART_COMMAND` und
`FREESIDE_REMOTE` gesetzt werden. Das Deployment-Skript wird mit dem Binary-Pfad
und der Version aufgerufen; das Neustartkommando erhält `FREESIDE_VERSION`,
`FREESIDE_TAG` und `FREESIDE_BINARY` in der Umgebung. Das Deployment-Skript und
das Server-Neustartkommando sind nicht im Repository hinterlegt. Deren Pfad
beziehungsweise Befehl sind vor der Ausführung zu ermitteln; es wird kein
Skriptname geraten.
