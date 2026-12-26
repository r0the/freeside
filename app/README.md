# Freeside macOS App

Native SwiftUI client for a freeside server (see `../PLAN.md`, section 11.3).
Phase 1 is read-only: profile list, polling of `/health` and
`/status?format=json`, dashboard (phase, model, uptime, requests, models,
stats) and a menu-bar extra. Server installation, service control and
model control are later phases.

## Layout

- `Sources/FreesideCore/` – platform-independent core: models, async HTTP
  client (`FreesideClient`), profile persistence (`ProfileStore`). Tested
  without Xcode.
- `Sources/Freeside/` – SwiftUI app shell: `AppViewModel` (3 s polling),
  `ContentView`/`DashboardView`, `MenuBarExtra`.
- `scripts/make-bundle.sh` – assembles an unsigned `Freeside.app` from a
  release build.
- `scripts/make-icon.sh` – regenerates `Resources/Freeside.icns` from the
  single source of truth `../app-icon.svg` (Material Design Icons
  «router», white on `#cb3a3a`); the PNG iconset is temporary only.

## Build & test

Requires **Xcode** (SwiftUI macros such as `@State` are not shipped with
the CommandLineTools). With only CommandLineTools installed, the core and
its tests still build:

```sh
cd app
swift build --target FreesideCoreTests
swift test --skip-build        # `swift test` alone also builds the UI target
```

With Xcode:

```sh
swift build                      # or: open Package.swift in Xcode
swift test
./scripts/make-bundle.sh 0.1.0   # unsigned build/Freeside.app
```

## Notes

- Profiles live in `~/Library/Application Support/Freeside/profiles.json`
  (atomic writes). Default profile: `http://127.0.0.1:8000` (local).
- Remote profiles are plain HTTP until M5 (HTTPS); they belong on the
  WireGuard network. Remote writes are not part of Phase 1.
- Minimum deployment target: macOS 26 (Liquid Glass).
- Signing, notarization and Sparkle auto-update are later phases and
  depend on a Developer ID certificate.
