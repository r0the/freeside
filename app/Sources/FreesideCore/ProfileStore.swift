import Foundation

/// JSON file persistence for server profiles. Pure file functions so the
/// store can be unit-tested against a temporary directory. Secrets are
/// not stored here; those belong in the Keychain (later phases).
public enum ProfileStore {
    public static var defaultFileURL: URL {
        let base = FileManager.default
            .urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        return base.appendingPathComponent("Freeside/profiles.json")
    }

    public static func load(from url: URL) throws -> [ServerProfile] {
        guard FileManager.default.fileExists(atPath: url.path) else {
            return [.localDefault]
        }
        let data = try Data(contentsOf: url)
        let profiles = try JSONDecoder().decode([ServerProfile].self, from: data)
        return profiles.isEmpty ? [.localDefault] : profiles
    }

    public static func save(_ profiles: [ServerProfile], to url: URL) throws {
        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        let data = try encoder.encode(profiles)
        try data.write(to: url, options: .atomic)
    }
}
