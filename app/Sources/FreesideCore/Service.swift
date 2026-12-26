import Foundation

/// The installed `freeside` binary the app manages. Resolution order:
/// `FREESIDE_BINARY` env, the app bundle's Resources, `freeside` on PATH,
/// then a Cargo build next to the working directory (for `swift run`).
public struct FreesideBinary: Sendable {
    public var url: URL

    public init(url: URL) { self.url = url }

    public static func resolve() -> FreesideBinary? {
        var candidates: [URL] = []
        if let env = ProcessInfo.processInfo.environment["FREESIDE_BINARY"], !env.isEmpty {
            candidates.append(URL(fileURLWithPath: env))
        }
        if let bundled = Bundle.main.url(forResource: "freeside", withExtension: nil, subdirectory: nil) {
            candidates.append(bundled)
        }
        if let path = ProcessInfo.processInfo.environment["PATH"] {
            for dir in path.split(separator: ":") {
                candidates.append(URL(fileURLWithPath: String(dir)).appendingPathComponent("freeside"))
            }
        }
        let cwd = URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
        for relative in ["../target/release/freeside", "../target/debug/freeside",
                         "target/release/freeside", "target/debug/freeside"] {
            candidates.append(cwd.appendingPathComponent(relative).standardizedFileURL)
        }
        return candidates.compactMap { FreesideBinary(url: $0) }.first { $0.url.isExecutableFile }
    }

    public static func resolve(candidates: [URL]) -> FreesideBinary? {
        candidates.first { $0.isExecutableFile }.map { FreesideBinary(url: $0) }
    }
}

private extension URL {
    var isExecutableFile: Bool {
        var isDir: ObjCBool = false
        return FileManager.default.fileExists(atPath: path, isDirectory: &isDir)
            && !isDir.boolValue
            && FileManager.default.isExecutableFile(atPath: path)
    }
}

public struct DoctorCheck: Decodable, Sendable {
    public var name: String
    public var ok: Bool
    public var detail: String

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        ok = try c.decodeIfPresent(Bool.self, forKey: .ok) ?? false
        detail = try c.decodeIfPresent(String.self, forKey: .detail) ?? ""
    }

    enum CodingKeys: String, CodingKey { case name, ok, detail }
}

public struct ListenInfo: Decodable, Sendable {
    public var host: String?
    public var port: Int?

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        host = try c.decodeIfPresent(String.self, forKey: .host)
        port = try c.decodeIfPresent(Int.self, forKey: .port)
    }

    enum CodingKeys: String, CodingKey { case host, port }
}

public struct DoctorReport: Decodable, Sendable {
    public var status: String
    public var version: String
    public var configPath: String
    public var listen: ListenInfo?
    public var checks: [DoctorCheck]
    public var problems: [String]

    public var hasProblems: Bool { !problems.isEmpty }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? ""
        version = try c.decodeIfPresent(String.self, forKey: .version) ?? ""
        configPath = try c.decodeIfPresent(String.self, forKey: .configPath) ?? ""
        listen = try c.decodeIfPresent(ListenInfo.self, forKey: .listen)
        checks = try c.decodeIfPresent([DoctorCheck].self, forKey: .checks) ?? []
        problems = try c.decodeIfPresent([String].self, forKey: .problems) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case status, version, configPath, listen, checks, problems
    }
}

public struct ServiceStatus: Sendable, Equatable {
    public var loaded: Bool
    public var pid: Int?
    public var plistPath: String
    public var plistExists: Bool

    public static func parse(_ stdout: String) -> ServiceStatus {
        var loaded = false
        var pid: Int? = nil
        var plistPath = ""
        var plistExists = false
        var sawExistsLine = false
        for line in stdout.split(separator: "\n") {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("Plist:") {
                plistPath = trimmed.dropFirst("Plist:".count).trimmingCharacters(in: .whitespaces)
            } else if trimmed.hasPrefix("Plist exists:") {
                sawExistsLine = true
                plistExists = trimmed.contains("yes")
            } else if trimmed.hasPrefix("Loaded:") {
                loaded = trimmed.contains("yes")
                if let range = trimmed.range(of: "(pid ", options: [.backwards]),
                   let end = trimmed[range.upperBound...].firstIndex(of: ")") {
                    pid = Int(trimmed[range.upperBound..<end])
                }
            }
        }
        // Older output has no "Plist exists" line; a loaded agent implies one.
        if !sawExistsLine && loaded { plistExists = true }
        return ServiceStatus(loaded: loaded, pid: pid, plistPath: plistPath, plistExists: plistExists)
    }
}

public enum ConfigInstaller {
    /// Copies `template` to `destination` when the destination does not
    /// exist yet. Returns whether a file was created.
    public static func ensureConfig(template: URL, destination: URL) throws -> Bool {
        guard !FileManager.default.fileExists(atPath: destination.path) else { return false }
        try FileManager.default.createDirectory(
            at: destination.deletingLastPathComponent(), withIntermediateDirectories: true)
        try FileManager.default.copyItem(at: template, to: destination)
        try FileManager.default.setAttributes(
            [.posixPermissions: 0o600], ofItemAtPath: destination.path)
        return true
    }
}

public actor LocalService {
    private let binary: FreesideBinary
    private let installURL: URL
    private let configURL: URL

    public init(binary: FreesideBinary, installURL: URL? = nil, configURL: URL? = nil) {
        self.binary = binary
        self.installURL = installURL ?? FileManager.default
            .urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Freeside/freeside")
        self.configURL = configURL ?? FileManager.default
            .homeDirectoryForCurrentUser
            .appendingPathComponent(".config/freeside/config.json")
    }

    public func version() async throws -> String {
        let result = try await run(binary.url, arguments: ["--version"])
        guard result.exitCode == 0 else {
            throw FreesideError.unreachable("`freeside --version` schlug fehl")
        }
        // Output looks like "freeside 0.2.0".
        return result.stdout.split(separator: " ").last.map(String.init) ?? result.stdout.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Copies the app-bundled binary to the install location and writes
    /// the LaunchAgent plist with that copy. Idempotent when `force`.
    public func install(force: Bool = false) async throws -> String {
        if binary.url.standardizedFileURL != installURL.standardizedFileURL {
            try FileManager.default.createDirectory(
                at: installURL.deletingLastPathComponent(), withIntermediateDirectories: true)
            if FileManager.default.fileExists(atPath: installURL.path) {
                try FileManager.default.removeItem(at: installURL)
            }
            try FileManager.default.copyItem(at: binary.url, to: installURL)
            try FileManager.default.setAttributes(
                [.posixPermissions: 0o755], ofItemAtPath: installURL.path)
        }
        var args = ["--config", configURL.path, "service", "install"]
        if force { args.append("--force") }
        let result = try await run(installURL, arguments: args)
        guard result.exitCode == 0 else {
            throw FreesideError.unreachable(result.stderr.isEmpty ? result.stdout : result.stderr)
        }
        return result.stdout
    }

    public func start() async throws -> String { try await action("start") }
    public func stop() async throws -> String { try await action("stop") }
    public func restart() async throws -> String { try await action("restart") }
    public func uninstall() async throws -> String { try await action("uninstall") }

    public func status() async throws -> ServiceStatus {
        let result = try await run(binary.url, arguments: ["--config", configURL.path, "service", "status"])
        guard result.exitCode == 0 else {
            throw FreesideError.unreachable(result.stderr.isEmpty ? result.stdout : result.stderr)
        }
        return ServiceStatus.parse(result.stdout)
    }

    /// `doctor` exits non-zero when checks fail, but still prints the
    /// JSON report on stdout – parse it either way.
    public func doctor() async throws -> DoctorReport {
        let result = try await run(binary.url, arguments: [
            "--config", configURL.path, "doctor", "--format", "json",
        ])
        do {
            return try JSONDecoder().decode(DoctorReport.self, from: Data(result.stdout.utf8))
        } catch {
            if result.exitCode != 0 {
                throw FreesideError.unreachable(result.stderr.isEmpty ? "doctor fehlgeschlagen" : result.stderr)
            }
            throw FreesideError.decoding(error.localizedDescription)
        }
    }

    private func action(_ name: String) async throws -> String {
        let result = try await run(binary.url, arguments: ["--config", configURL.path, "service", name])
        guard result.exitCode == 0 else {
            throw FreesideError.unreachable(result.stderr.isEmpty ? result.stdout : result.stderr)
        }
        return result.stdout
    }

    private struct ProcessResult {
        var exitCode: Int32
        var stdout: String
        var stderr: String
    }

    private func run(_ executable: URL, arguments: [String]) async throws -> ProcessResult {
        try await withCheckedThrowingContinuation { continuation in
            let process = Process()
            process.executableURL = executable
            process.arguments = arguments
            let stdoutPipe = Pipe()
            let stderrPipe = Pipe()
            process.standardOutput = stdoutPipe
            process.standardError = stderrPipe
            // A hung helper process must not wedge the UI (buttons stay
            // enabled via isBusy only while an action actually runs).
            let timer = DispatchSource.makeTimerSource(queue: .global())
            timer.schedule(deadline: .now() + 15)
            timer.setEventHandler { [weak process] in
                process?.terminate()
            }
            timer.resume()
            process.terminationHandler = { process in
                timer.cancel()
                let stdout = String(
                    decoding: stdoutPipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
                let stderr = String(
                    decoding: stderrPipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
                continuation.resume(returning: ProcessResult(
                    exitCode: process.terminationStatus, stdout: stdout, stderr: stderr))
            }
            do {
                try process.run()
            } catch {
                timer.cancel()
                continuation.resume(throwing: FreesideError.unreachable(error.localizedDescription))
            }
        }
    }
}
