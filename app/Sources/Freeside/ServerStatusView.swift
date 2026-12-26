import FreesideCore
import SwiftUI

enum BadgeTone {
    case ok, warn, err, accent, neutral

    var color: Color {
        switch self {
        case .ok: return .green
        case .warn: return .orange
        case .err: return .red
        case .accent: return .blue
        case .neutral: return .secondary
        }
    }
}

struct StatusBadge: View {
    let text: String
    var tone: BadgeTone = .neutral

    var body: some View {
        Text(text)
            .font(.caption.weight(.medium))
            .padding(.horizontal, 7)
            .padding(.vertical, 2)
            .foregroundStyle(tone.color)
            .background(tone.color.opacity(0.16), in: Capsule())
    }
}

struct GlassPanel<Content: View>: View {
    let title: String
    var subtitle: String? = nil
    @ViewBuilder var content: () -> Content

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(title).font(.headline)
                if let subtitle {
                    Text(subtitle).font(.caption).foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
            }
            content()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(12)
        .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }
}

/// Renders everything the web `/status` page shows: overview, models,
/// active queries, memory, statistics & timings, Splash engine stats and
/// the Splash log. Used by the profile dashboard (local and remote).
struct ServerStatusSections: View {
    let status: ServerStatus?
    let error: String?
    let statsRange: String
    let onSelectRange: (String) -> Void
    let splashLines: [SplashLogLine]
    let splashDroppedLines: Int

    var body: some View {
        Group {
            if let status {
                VStack(alignment: .leading, spacing: 12) {
                    if let error {
                        Label(error, systemImage: "exclamationmark.triangle")
                            .foregroundStyle(.orange)
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                    }
                    OverviewPanel(status: status)
                    ModelLoadingBar(proxy: status.proxy)
                    ModelsPanel(models: status.proxy.models)
                    ActiveQueriesPanel(proxy: status.proxy)
                    MemoryPanel(memory: status.memory)
                    StatisticsPanel(
                        status: status,
                        statsRange: statsRange,
                        onSelectRange: onSelectRange
                    )
                    SplashLogPanel(lines: splashLines, droppedLines: splashDroppedLines)
                }
            } else if let error {
                GlassPanel(title: "Status") {
                    Label("Server nicht erreichbar: \(error)", systemImage: "wifi.slash")
                        .foregroundStyle(.orange)
                }
            } else {
                GlassPanel(title: "Status") {
                    Text("Warte auf Statusdaten …").foregroundStyle(.secondary)
                }
            }
        }
    }
}

// MARK: - Overview

struct OverviewPanel: View {
    let status: ServerStatus

    private var proxy: ProxyStatus { status.proxy }

    private var phaseTone: BadgeTone {
        switch proxy.phase {
        case "ready": return .ok
        case "starting", "stopping": return .warn
        case "failed": return .err
        default: return .neutral
        }
    }

    var body: some View {
        GlassPanel(title: "Übersicht") {
            HStack(spacing: 8) {
                Circle().fill(phaseTone.color).frame(width: 9, height: 9)
                StatusBadge(text: phaseLabel(proxy.phase), tone: phaseTone)
                if let version = proxy.version {
                    Text("v\(version)").foregroundStyle(.secondary)
                }
                Spacer()
                if let updated = proxy.proxyStartedAt {
                    Text("seit \(formatDateTime(updated))").font(.caption).foregroundStyle(.secondary)
                }
            }
            if let error = proxy.error {
                Label(error, systemImage: "exclamationmark.triangle.fill")
                    .foregroundStyle(.orange)
                    .textSelection(.enabled)
            }
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 170), spacing: 8)], alignment: .leading, spacing: 8) {
                StatTile(label: "Aktives Modell", value: proxy.currentModel ?? "–")
                StatTile(label: "Standardmodell", value: proxy.defaultModel ?? "–")
                StatTile(
                    label: "Anfragen",
                    value: "\(proxy.activeRequests ?? 0) aktiv · \(proxy.queuedRequests ?? 0) in Warteschlange"
                )
                StatTile(label: "Laufzeit", value: formatUptime(proxy.uptimeMs))
                if let listen = proxy.listen {
                    StatTile(label: "Listener", value: listen)
                }
                if let pid = proxy.pid {
                    StatTile(label: "PID", value: "\(pid)")
                }
                if let last = proxy.lastModel, last != proxy.currentModel {
                    StatTile(label: "Vorheriges Modell", value: last)
                }
                if let lastSwitch = proxy.lastSwitchMs {
                    StatTile(label: "Letzter Wechsel", value: formatDuration(lastSwitch))
                }
                if let pending = proxy.pendingSwitch {
                    StatTile(label: "Wechselt zu", value: pending)
                }
            }
        }
    }
}

struct StatTile: View {
    let label: String
    let value: String
    var small = false

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label).font(.caption).foregroundStyle(.secondary)
            Text(value)
                .font(small ? .callout.weight(.medium) : .callout.weight(.semibold))
                .lineLimit(2)
                .truncationMode(.middle)
                .textSelection(.enabled)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

struct ModelLoadingBar: View {
    let proxy: ProxyStatus

    var body: some View {
        if proxy.phase == "starting", let loading = proxy.loading {
            let total = loading.totalSteps ?? 0
            let step = loading.step ?? 0
            let hasProgress = loading.stage == "warming_up" && total > 0
            let percent = hasProgress
                ? min(100, max(0, loading.percent ?? (step / total * 100)))
                : nil
            let name = loading.model ?? loading.upstreamModel ?? "Modell"
            let detail = hasProgress
                ? "Wärmt auf · \(Int(step)) / \(Int(total)) Schritte · \(Int(percent ?? 0)) %"
                : "Lädt …"
            GlassPanel(title: "Lädt \(name)", subtitle: detail) {
                ProgressView(value: percent, total: 100)
                    .progressViewStyle(.linear)
            }
        }
    }
}

// MARK: - Models

struct ModelsPanel: View {
    let models: [StatusModel]

    var body: some View {
        GlassPanel(title: "Modelle", subtitle: "\(models.count) Modelle") {
            if models.isEmpty {
                Text("Keine Modelle konfiguriert.").foregroundStyle(.secondary)
            } else {
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(models, id: \.identifier) { model in
                        ModelRow(model: model)
                        if model.identifier != models.last?.identifier {
                            Divider()
                        }
                    }
                }
            }
        }
    }
}

struct ModelRow: View {
    let model: StatusModel

    private var stateTone: BadgeTone {
        switch model.state {
        case "ready": return .ok
        case "starting", "stopping": return .warn
        case "failed": return .err
        default: return .neutral
        }
    }

    private var availabilityTone: BadgeTone {
        switch model.availability?.state {
        case "available": return .ok
        case "checking", "downloading", "finalizing", "cancelling": return .warn
        case "missing", "failed": return .err
        default: return .neutral
        }
    }

    private var loraName: String {
        guard let lora = model.lora, !lora.isEmpty else { return "" }
        var trimmed = lora
        while trimmed.hasSuffix("/") { trimmed.removeLast() }
        let parts = trimmed.split(whereSeparator: { $0 == "/" || $0 == "\\" })
        return parts.last.map(String.init) ?? lora
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Text(model.name).font(.callout.weight(.semibold))
                if model.current == true {
                    StatusBadge(text: "Aktiv", tone: .ok)
                }
                if model.isDefault == true {
                    StatusBadge(text: "Standard", tone: .accent)
                }
                if model.configured == false {
                    StatusBadge(text: "Nicht konfiguriert", tone: .warn)
                }
                Spacer()
                StatusBadge(text: modelStateLabel(model.state), tone: stateTone)
                StatusBadge(text: availabilityLabel(model.availability?.state), tone: availabilityTone)
            }
            if let id = model.id, !id.isEmpty {
                Text(id).font(.caption.monospaced()).foregroundStyle(.secondary)
                    .lineLimit(1).truncationMode(.middle).textSelection(.enabled)
            }
            if !loraName.isEmpty {
                HStack(spacing: 4) {
                    Text("LoRA").font(.caption).foregroundStyle(.secondary)
                    Text(loraName).font(.caption.monospaced())
                }
            }
            if let download = model.availability?.download,
               model.availability?.state == "downloading" || model.availability?.state == "finalizing" {
                DownloadProgressView(download: download)
            } else if model.availability?.state == "checking" {
                Text("Prüft lokalen Cache …").font(.caption).foregroundStyle(.secondary)
            } else if model.availability?.state == "cancelling" {
                Text("Wird abgebrochen …").font(.caption).foregroundStyle(.secondary)
            }
            if let error = model.lastError ?? model.availability?.error, !error.isEmpty {
                Text(error).font(.caption).foregroundStyle(.orange)
                    .lineLimit(2).truncationMode(.tail).textSelection(.enabled)
            }
        }
    }
}

struct DownloadProgressView: View {
    let download: DownloadProgress

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if let percent = download.percent, percent.isFinite {
                ProgressView(value: min(100, max(0, percent)), total: 100)
                    .progressViewStyle(.linear)
            } else {
                ProgressView().progressViewStyle(.linear)
            }
            Text(detail).font(.caption).foregroundStyle(.secondary)
        }
    }

    private var detail: String {
        var parts: [String] = []
        if let percent = download.percent, percent.isFinite {
            parts.append("\(Int(percent.rounded())) %")
            if let done = download.doneBytes, let total = download.totalBytes, total > 0 {
                parts.append("\(formatBytes(done)) / \(formatBytes(total))")
            }
        } else if let done = download.doneBytes {
            parts.append(formatBytes(done))
        } else {
            parts.append("Vorbereitung …")
        }
        if let rate = download.bytesPerSecond, rate > 0 {
            parts.append("\(formatBytes(rate))/s")
        }
        if let eta = download.etaSeconds, eta > 0 {
            parts.append("ETA \(formatDuration(eta * 1000))")
        }
        return parts.joined(separator: " · ")
    }
}

// MARK: - Active queries

struct ActiveQueriesPanel: View {
    let proxy: ProxyStatus

    var body: some View {
        GlassPanel(
            title: "Aktive Anfragen",
            subtitle: "\(proxy.activeRequests ?? proxy.active.count) aktiv · \(proxy.queuedRequests ?? 0) in Warteschlange"
        ) {
            if proxy.active.isEmpty {
                Text("Keine aktiven Anfragen.").foregroundStyle(.secondary)
            } else {
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(Array(proxy.active.enumerated()), id: \.offset) { _, request in
                        ActiveRequestRow(request: request)
                    }
                }
            }
            if !proxy.queued.isEmpty {
                Divider()
                Text("Warteschlange: " + queueText)
                    .font(.caption).foregroundStyle(.secondary)
            }
        }
    }

    private var queueText: String {
        proxy.queued.map { item in
            var text = "\(item.count ?? 0)× \(item.model ?? "–")"
            if let wait = item.oldestWaitMs, wait > 0 {
                text += " (älteste \(formatDuration(wait)))"
            }
            return text
        }.joined(separator: ", ")
    }
}

struct ActiveRequestRow: View {
    let request: ActiveRequest

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Text(request.requestNumber).font(.callout.monospaced().weight(.semibold))
                Text(request.path ?? "/").font(.caption.monospaced()).foregroundStyle(.secondary)
                    .lineLimit(1).truncationMode(.middle)
                Spacer()
                if let effort = request.effort, !effort.isEmpty, effort != "absent" {
                    StatusBadge(text: "Effort \(effort)", tone: .accent)
                }
                Text(formatDuration(request.durationMs)).font(.caption.monospaced())
            }
            HStack(spacing: 12) {
                Text("Tokens in \(formatTokens(request.tokensIn))").font(.caption).foregroundStyle(.secondary)
                Text("Cached \(formatTokens(request.cachedTokens))").font(.caption).foregroundStyle(.secondary)
                if let model = request.model {
                    Text(model).font(.caption).foregroundStyle(.secondary)
                }
            }
            if request.streaming == true {
                PrefillRow(request: request)
            }
        }
    }
}

struct PrefillRow: View {
    let request: ActiveRequest

    var body: some View {
        if request.prefillStage == "decoding" {
            VStack(alignment: .leading, spacing: 3) {
                ProgressView(value: 100, total: 100).progressViewStyle(.linear)
                Text(decodingText).font(.caption).foregroundStyle(.secondary)
            }
        } else {
            let percent = request.prefillPercent.map { min(100, max(0, $0)) }
            VStack(alignment: .leading, spacing: 3) {
                if let percent {
                    ProgressView(value: percent, total: 100).progressViewStyle(.linear)
                } else {
                    ProgressView().progressViewStyle(.linear)
                }
                Text(prefillText).font(.caption).foregroundStyle(.secondary)
            }
        }
    }

    private var decodingText: String {
        if let ttft = request.ttftMs {
            return "Decoding · TTFT \(formatDuration(ttft))"
        }
        return "Decoding"
    }

    private var prefillText: String {
        var parts: [String] = []
        if let percent = request.prefillPercent {
            parts.append("\(Int(percent.rounded())) %")
        }
        if let context = request.prefillContextTokens {
            parts.append("\(request.prefillEstimated == true ? "≈" : "")\(formatTokens(context)) tok")
        }
        if let rate = request.prefillTokPerSec {
            parts.append(formatRate(rate))
        }
        if let eta = request.prefillEtaMs, eta > 0 {
            parts.append("ETA \(formatDuration(eta))")
        }
        return parts.isEmpty ? "Prefilling …" : parts.joined(separator: " · ")
    }
}

// MARK: - Memory

struct MemoryPanel: View {
    let memory: MemoryInfo?

    var body: some View {
        let breakdown = MemoryBreakdown.summarize(memory?.latest)
        GlassPanel(title: "Speicher", subtitle: breakdown?.summary) {
            if let breakdown {
                VStack(alignment: .leading, spacing: 8) {
                    GeometryReader { geometry in
                        HStack(spacing: 1) {
                            ForEach(breakdown.segments) { segment in
                                let width = geometry.size.width * breakdown.segmentPercent(segment) / 100
                                Rectangle()
                                    .fill(color(for: segment.kind))
                                    .frame(width: max(0, width))
                            }
                        }
                        .clipShape(Capsule())
                    }
                    .frame(height: 14)
                    .background(.quaternary, in: Capsule())
                    VStack(alignment: .leading, spacing: 4) {
                        ForEach(breakdown.segments) { segment in
                            HStack(spacing: 6) {
                                Circle().fill(color(for: segment.kind)).frame(width: 8, height: 8)
                                Text(segment.label).font(.caption)
                                Spacer()
                                Text(formatMemoryBytes(segment.bytes)).font(.caption.monospaced())
                            }
                        }
                        Divider()
                        HStack {
                            Text("Gesamt").font(.caption.weight(.semibold))
                            Spacer()
                            Text(formatMemoryBytes(breakdown.physicalBytes > 0 ? breakdown.physicalBytes : breakdown.usedBytes))
                                .font(.caption.monospaced().weight(.semibold))
                        }
                    }
                    if let pressure = breakdown.pressure, pressure.lowercased() != "normal" {
                        Text("Memory pressure \(pressure)").font(.caption).foregroundStyle(.orange)
                    }
                }
            } else {
                Text("Noch keine Speicherdaten (wird gesammelt, sobald Splash bereit ist).")
                    .foregroundStyle(.secondary)
            }
        }
    }

    private func color(for kind: MemorySegment.Kind) -> Color {
        switch kind {
        case .rest: return .gray
        case .splash: return .blue
        case .free: return .green.opacity(0.55)
        case .kv: return .purple
        case .proxy: return .teal
        }
    }
}

// MARK: - Statistics

struct StatisticsPanel: View {
    let status: ServerStatus
    let statsRange: String
    let onSelectRange: (String) -> Void

    private var stats: StatsInfo? { status.proxy.stats ?? status.stats }

    private var selectedRange: StatsRange? {
        statsRange == "session" ? stats?.session : stats?.overall
    }

    var body: some View {
        GlassPanel(title: "Statistik & Zeiten") {
            VStack(alignment: .leading, spacing: 14) {
                sessionCards
                Divider()
                HStack {
                    Text("Nach Modell").font(.subheadline.weight(.semibold))
                    Spacer()
                    Picker("Zeitraum", selection: Binding(
                        get: { statsRange },
                        set: { onSelectRange($0) }
                    )) {
                        Text("Session").tag("session")
                        Text("Tag").tag("day")
                        Text("Woche").tag("week")
                        Text("Monat").tag("month")
                        Text("Gesamt").tag("all")
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .frame(maxWidth: 360)
                }
                byModelTable
                Divider()
                Text("Letzte Modellstarts").font(.subheadline.weight(.semibold))
                modelStarts
                if status.upstream != nil {
                    Divider()
                    Text("Splash Engine").font(.subheadline.weight(.semibold))
                    upstreamStats
                }
            }
        }
    }

    private var sessionCards: some View {
        let sess = stats?.session?.totals
        let gen = stats?.lastGeneration
        return LazyVGrid(columns: [GridItem(.adaptive(minimum: 180), spacing: 8)], alignment: .leading, spacing: 8) {
            StatTile(label: "Anfragen (Session)", value: "\(sess?.requests ?? 0)")
            StatTile(
                label: "Tokens in / out (Session)",
                value: "\(formatTokens(sess?.tokensIn)) / \(formatTokens(sess?.tokensOut))"
            )
            StatTile(label: "TTFT Ø (Session)", value: formatDuration(sess?.ttftAvgMs))
            StatTile(label: "Decode Ø (Session)", value: formatRate(sess?.decodeTokPerSec))
            if let gen {
                StatTile(label: "Letzte Generation", value: lastGenerationText(gen))
            } else {
                StatTile(label: "Letzte Generation", value: "– · noch keine abgeschlossen")
            }
            StatTile(
                label: "Laufzeit",
                value: formatUptime(status.proxy.uptimeMs)
                    + (status.proxy.proxyStartedAt.map { " · seit \(formatDateTime($0))" } ?? "")
            )
        }
    }

    private func lastGenerationText(_ gen: LastGeneration) -> String {
        var parts: [String] = []
        if let ttft = gen.ttftMs { parts.append("\(formatDuration(ttft)) TTFT") }
        if let tps = gen.tokensPerSecond { parts.append(String(format: "%.1f tok/s", tps)) }
        parts.append("\(gen.inputTokens.map(String.init) ?? "–") / \(gen.outputTokens.map(String.init) ?? "–") Tokens")
        return "\(formatDuration(gen.durationMs)) · " + parts.joined(separator: " · ")
    }

    private var byModelRows: [(name: String, totals: StatsTotals, isTotal: Bool)] {
        guard let range = selectedRange else { return [] }
        var rows: [(String, StatsTotals, Bool)] = (range.byModel ?? [:])
            .map { ($0.key, $0.value, false) }
            .sorted { ($0.1.requests ?? 0) > ($1.1.requests ?? 0) }
        if let totals = range.totals {
            rows.append(("Gesamt", totals, true))
        }
        return rows
    }

    @ViewBuilder
    private var byModelTable: some View {
        if byModelRows.isEmpty {
            Text("Keine Anfragen in diesem Zeitraum.").foregroundStyle(.secondary)
        } else {
            ScrollView(.horizontal, showsIndicators: false) {
                Grid(alignment: .leading, horizontalSpacing: 16, verticalSpacing: 6) {
                    GridRow {
                        Text("Modell")
                        Text("Anfragen").gridColumnAlignment(.trailing)
                        Text("Tokens in").gridColumnAlignment(.trailing)
                        Text("Tokens out").gridColumnAlignment(.trailing)
                        Text("TTFT Ø").gridColumnAlignment(.trailing)
                        Text("Prefill").gridColumnAlignment(.trailing)
                        Text("Decode").gridColumnAlignment(.trailing)
                        Text("Dauer Ø").gridColumnAlignment(.trailing)
                    }
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                    Divider()
                    ForEach(Array(byModelRows.enumerated()), id: \.offset) { _, row in
                        GridRow {
                            Text(row.name).fontWeight(row.isTotal ? .semibold : .regular)
                            Text("\(row.totals.requests ?? 0)").monospacedDigit()
                            Text(formatTokens(row.totals.tokensIn)).monospacedDigit()
                            Text(formatTokens(row.totals.tokensOut)).monospacedDigit()
                            Text(formatDuration(row.totals.ttftAvgMs)).monospacedDigit()
                            Text(formatRate(row.totals.prefillTokPerSec)).monospacedDigit()
                            Text(formatRate(row.totals.decodeTokPerSec)).monospacedDigit()
                            Text(formatDuration(row.totals.avgDurationMs)).monospacedDigit()
                        }
                        .font(.callout)
                        .fontWeight(row.isTotal ? .semibold : .regular)
                    }
                }
                .padding(.vertical, 2)
            }
        }
    }

    @ViewBuilder
    private var modelStarts: some View {
        let starts = Array((stats?.modelStarts ?? []).prefix(5))
        if starts.isEmpty {
            Text("Noch keine Modellstarts.").foregroundStyle(.secondary)
        } else {
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(starts.enumerated()), id: \.offset) { _, start in
                    HStack(spacing: 8) {
                        Text(formatDateTime(start.startedAt)).font(.caption.monospaced()).foregroundStyle(.secondary)
                        Text(start.model ?? "–").font(.callout)
                        Spacer()
                        if let outcome = start.outcome {
                            statusBadge(for: outcome)
                        }
                        Text(formatDuration(start.durationMs)).font(.caption.monospaced()).foregroundStyle(.secondary)
                        if let error = start.error, !error.isEmpty {
                            Text(error).font(.caption).foregroundStyle(.orange)
                                .lineLimit(1).truncationMode(.tail)
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func statusBadge(for outcome: String) -> some View {
        switch outcome {
        case "ready": StatusBadge(text: "Ready", tone: .ok)
        case "not_available": StatusBadge(text: "Nicht geladen", tone: .warn)
        default: StatusBadge(text: "Fehler", tone: .err)
        }
    }

    private var upstreamItems: [(String, String)] {
        guard let u = status.upstream else { return [] }
        var items: [(String, String)] = []
        func add(_ label: String, _ value: String?) {
            if let value, !value.isEmpty { items.append((label, value)) }
        }
        if let req = u["requests"] {
            add("An Splash gesendet", req["submitted"].flatMap(numberText))
            add("Von Splash erledigt", req["completed"].flatMap(numberText))
            add("Splash-Timeouts", req["timed_out"].flatMap(numberText))
        }
        if let metrics = u["metrics"] {
            if let ttft = metrics["ttft_ms"] {
                add("TTFT p50", ttft["p50"].flatMap { msText($0) })
                add("TTFT p95", ttft["p95"].flatMap { msText($0) })
            }
            if let itl = metrics["itl_ms"], let p50 = itl["p50"] {
                add("ITL p50", msText(p50))
            }
            add("Decode tok/s", metrics["decode_tokens_per_second"].flatMap { fixed1($0) })
            add("Prefill tok/s", metrics["prefill_tokens_per_second"].flatMap { fixed1($0) })
            add("Draft acceptance", metrics["draft_acceptance_rate"].flatMap { percentRatio($0) })
        }
        if let cache = u["cache"] {
            add("Cache hit rate", cache["token_hit_rate"].flatMap { percentRatio($0) })
            add("Cache hits", cache["hits"].flatMap(numberText))
        }
        if let mem = u["memory_actual"] {
            add("Speicher aktuell", mem["current_bytes"].flatMap { memoryText($0) })
            add("Speicher Peak", mem["peak_bytes"].flatMap { memoryText($0) })
        }
        if let kv = u["kv"] {
            add("KV aktiv", kv["active_bytes"].flatMap { memoryText($0) })
        }
        if let scheduler = u["scheduler"] {
            add("Decoding", scheduler["decoding"].flatMap(numberText))
            add("Prefilling", scheduler["prefilling"].flatMap(numberText))
        }
        return items
    }

    private func numberText(_ value: JSONValue) -> String? {
        if let i = value.intValue { return "\(i)" }
        if let d = value.numberValue { return String(format: "%.1f", d) }
        return value.stringValue
    }

    private func fixed1(_ value: JSONValue) -> String? {
        value.numberValue.map { String(format: "%.1f", $0) }
    }

    private func msText(_ value: JSONValue) -> String? {
        value.numberValue.map { String(format: "%.1f ms", $0) }
    }

    private func percentRatio(_ value: JSONValue) -> String? {
        value.numberValue.map { formatPercentRatio($0) }
    }

    private func memoryText(_ value: JSONValue) -> String? {
        value.numberValue.map { formatMemoryBytes($0) }
    }

    @ViewBuilder
    private var upstreamStats: some View {
        if upstreamItems.isEmpty {
            Text("Keine detaillierten Splash-Statistiken verfügbar.").foregroundStyle(.secondary)
        } else {
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 160), spacing: 8)], alignment: .leading, spacing: 8) {
                ForEach(Array(upstreamItems.enumerated()), id: \.offset) { _, item in
                    StatTile(label: item.0, value: item.1, small: true)
                }
            }
        }
    }
}

// MARK: - Splash log

struct SplashLogPanel: View {
    let lines: [SplashLogLine]
    let droppedLines: Int

    var body: some View {
        GlassPanel(title: "Splash-Log", subtitle: meta) {
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 1) {
                        ForEach(Array(lines.enumerated()), id: \.offset) { index, entry in
                            Text(entry.line)
                                .font(.caption.monospaced())
                                .textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .id(index)
                        }
                        if lines.isEmpty {
                            Text("(keine Ausgabe)").font(.caption.monospaced()).foregroundStyle(.secondary)
                        }
                    }
                }
                .frame(maxHeight: 260)
                .onChange(of: lines.count) { _, newCount in
                    if newCount > 0 {
                        proxy.scrollTo(newCount - 1, anchor: .bottom)
                    }
                }
            }
        }
    }

    private var meta: String {
        let count = lines.count
        let dropped = droppedLines
        return dropped > 0 ? "\(count) Zeilen (\(dropped) ältere verworfen)" : "\(count) Zeilen"
    }
}
