const byId = (id) => document.getElementById(id);

const state = {
  user: null,
  messages: [],
  view: "chat",
  statusRange: "session",
  statsRange: "session",
  pollTimer: null,
  contextRequest: 0,
  contextLoading: false,
  catalog: null,
  presets: [],
  logLines: [],
  logAfter: 0,
  logInstanceId: null,
  logInitialized: false,
  logLoading: false,
  loraKey: null,
  confirmAction: null,
  confirmKey: null,
  chatPending: false,
  lastStatus: null,
};

const VIEW_ELEMENTS = {
  chat: "chat-view",
  status: "status-view",
  statistics: "statistics-view",
  models: "models-view",
  admin: "admin-view",
};

async function request(path, options = {}) {
  const headers = { ...options.headers };
  if (options.body !== undefined && !headers["Content-Type"]) {
    headers["Content-Type"] = "application/json";
  }
  const response = await fetch(path, {
    ...options,
    credentials: "same-origin",
    headers,
  });

  let data = null;
  if (response.status !== 204) {
    try {
      data = await response.json();
    } catch {
      // Empty and non-JSON responses are valid for some admin endpoints.
    }
  }

  if (!response.ok) {
    const message = data?.error?.message || `Request failed (${response.status})`;
    const error = new Error(message);
    error.status = response.status;
    throw error;
  }
  return data;
}

function setStatus(message) {
  byId("status").textContent = message || "";
}

function makeElement(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined && text !== null) node.textContent = String(text);
  return node;
}

function formatValue(value) {
  if (value === undefined || value === null || value === "") return "—";
  if (typeof value === "string") return value;
  if (typeof value === "number" || typeof value === "boolean") return String(value);
  try {
    return JSON.stringify(value);
  } catch {
    return String(value);
  }
}

function formatDate(value) {
  if (!value) return "—";
  const numeric = typeof value === "number" && value > 0 && value < 1_000_000_000_000;
  const date = new Date(numeric ? value * 1000 : value);
  return Number.isNaN(date.getTime()) ? String(value) : date.toLocaleString();
}

function formatUptime(milliseconds) {
  if (milliseconds === undefined || milliseconds === null) return "—";
  const totalSeconds = Math.max(0, Math.floor(Number(milliseconds) / 1000));
  const days = Math.floor(totalSeconds / 86400);
  const hours = Math.floor((totalSeconds % 86400) / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const seconds = totalSeconds % 60;
  if (days) return `${days}d ${hours}h ${minutes}m`;
  if (hours) return `${hours}h ${minutes}m ${seconds}s`;
  if (minutes) return `${minutes}m ${seconds}s`;
  return `${seconds}s`;
}

function formatDuration(milliseconds) {
  if (milliseconds === undefined || milliseconds === null || !Number.isFinite(Number(milliseconds))) return "—";
  const value = Math.max(0, Number(milliseconds));
  if (value < 1000) return `${Math.round(value)} ms`;
  if (value < 60000) return `${(value / 1000).toFixed(value < 10000 ? 1 : 0)} s`;
  if (value < 3600000) return `${Math.floor(value / 60000)} min ${Math.round((value % 60000) / 1000)} s`;
  return `${Math.floor(value / 3600000)} h ${Math.floor((value % 3600000) / 60000)} min`;
}

function formatTokens(value) {
  if (value === undefined || value === null || !Number.isFinite(Number(value))) return "—";
  return Number(value).toLocaleString("en-US", { maximumFractionDigits: 2 });
}

function formatRate(value) {
  if (value === undefined || value === null || !Number.isFinite(Number(value))) return "—";
  return `${Number(value).toFixed(1)} tok/s`;
}

function formatBytes(bytes) {
  if (bytes === undefined || bytes === null || !Number.isFinite(Number(bytes))) return "—";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = Math.max(0, Number(bytes));
  let index = 0;
  while (value >= 1024 && index < units.length - 1) {
    value /= 1024;
    index += 1;
  }
  return `${value.toFixed(index >= 3 ? 2 : index === 0 ? 0 : 1)} ${units[index]}`;
}

function formatDateTime(value) {
  if (!value) return "—";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return String(value);
  return date.toLocaleString();
}

function availabilityInfo(availability) {
  if (!availability) return { state: "unknown", label: "Unknown", tone: "" };
  if (typeof availability === "string") return { state: availability, label: availability, tone: "" };
  const state = availability.state || "unknown";
  const labels = {
    available: "Available",
    missing: "Not downloaded",
    checking: "Checking",
    downloading: "Downloading",
    finalizing: "Finalizing",
    cancelling: "Cancelling",
    failed: "Error",
    unknown: "Not checked",
  };
  const tones = {
    available: "success",
    missing: "danger",
    checking: "warning",
    downloading: "warning",
    finalizing: "warning",
    cancelling: "warning",
    failed: "danger",
  };
  return {
    state,
    label: labels[state] || state,
    tone: tones[state] || "",
    download: availability.download || null,
    error: availability.error || null,
  };
}

function renderAvailability(container, availability) {
  const info = availabilityInfo(availability);
  addBadge(container, info.label, info.tone);
  if (info.download) {
    const parts = [];
    if (Number.isFinite(Number(info.download.percent))) parts.push(`${Number(info.download.percent).toFixed(0)} %`);
    if (info.download.doneBytes != null) parts.push(formatBytes(info.download.doneBytes));
    if (info.download.totalBytes != null) parts.push(`/ ${formatBytes(info.download.totalBytes)}`);
    if (info.download.bytesPerSecond) parts.push(`${formatBytes(info.download.bytesPerSecond)}/s`);
    if (parts.length) container.append(makeElement("small", "", parts.join(" · ")));
  }
  if (info.error) container.append(makeElement("small", "", info.error));
}

function memorySummary(memory) {
  const samples = Array.isArray(memory?.samples) ? memory.samples : [];
  if (!samples.length) return "No memory samples yet";
  const latest = samples[samples.length - 1];
  return {
    "Current": formatBytes(latest.currentBytes),
    "Peak": formatBytes(latest.peakBytes),
    "KV active": formatBytes(latest.kvActiveBytes),
    "KV allocated": formatBytes(latest.kvAllocatedBytes),
    "Physical": formatBytes(latest.physicalMemoryBytes),
    "Pressure": latest.memoryPressure || "normal",
    "Samples": samples.length,
  };
}

function isAdmin() {
  return Boolean(state.user && Array.isArray(state.user.roles) && state.user.roles.includes("admin"));
}

function stopPolling() {
  if (state.pollTimer !== null) {
    window.clearInterval(state.pollTimer);
    state.pollTimer = null;
  }
}

function startPolling() {
  stopPolling();
  state.pollTimer = window.setInterval(() => {
    if (state.contextLoading) return;
    if (state.view === "models") {
      state.contextLoading = true;
      void loadCatalog()
        .catch((error) => {
          if (state.view === "models") setStatus(error.message);
        })
        .finally(() => {
          state.contextLoading = false;
        });
      return;
    }
    if (state.view !== "status" && state.view !== "statistics") return;
    void refreshContext().catch((error) => {
      if (state.view === "status" || state.view === "statistics") setStatus(error.message);
    });
  }, 2000);
}

function showLogin() {
  stopPolling();
  state.user = null;
  state.messages = [];
  state.catalog = null;
  state.lastStatus = null;
  state.logLines = [];
  state.logAfter = 0;
  state.logInstanceId = null;
  state.logInitialized = false;
  byId("login-section").hidden = false;
  byId("app-section").hidden = true;
  byId("logout-button").hidden = true;
  byId("login-password").value = "";
  byId("chat-prompt").value = "";
  byId("new-key").hidden = true;
  byId("new-key").textContent = "";
  renderMessages();
  setStatus("");
}

function showApp(user) {
  state.user = {
    ...user,
    name: user.name || user.username || "User",
    roles: Array.isArray(user.roles) ? user.roles : [],
  };
  byId("login-section").hidden = true;
  byId("app-section").hidden = false;
  byId("logout-button").hidden = false;
  byId("current-user").textContent = state.user.name;
  byId("current-roles").textContent = state.user.roles.join(" · ");
  byId("models-tab").hidden = !isAdmin();
  byId("admin-tab").hidden = !isAdmin();
  showView("chat");
  setStatus("");
  if (isAdmin()) {
    void loadAdmin().catch((error) => setStatus(error.message));
  }
}

function showView(view) {
  if ((view === "models" || view === "admin") && !isAdmin()) view = "chat";
  state.view = view;
  state.contextRequest += 1;
  state.contextLoading = false;
  stopPolling();

  for (const [name, id] of Object.entries(VIEW_ELEMENTS)) {
    byId(id).hidden = name !== view;
  }
  for (const button of document.querySelectorAll(".nav-button[data-view]")) {
    const active = button.dataset.view === view;
    button.classList.toggle("active", active);
    if (active) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  }

  if (view === "status" || view === "statistics") {
    void refreshContext().catch((error) => setStatus(error.message));
    startPolling();
  } else if (view === "models") {
    void loadModels().catch((error) => setStatus(error.message));
    startPolling();
  } else if (view === "admin") {
    void loadAdmin().catch((error) => setStatus(error.message));
  }
}

async function refreshContext({ resetLog = false } = {}) {
  const view = state.view;
  if (view !== "status" && view !== "statistics") return;
  if (state.contextLoading) return;

  const requestId = ++state.contextRequest;
  state.contextLoading = true;
  try {
    const requests = view === "status"
      ? [loadStatus(), loadDependencies(), loadLog(resetLog)]
      : [loadStatistics(), loadStatus()];
    const results = await Promise.allSettled(requests);
    const failure = results.find((result) => result.status === "rejected");
    if (failure && state.view === view && state.contextRequest === requestId) {
      setStatus(failure.reason.message);
    } else if (!failure && state.view === view && state.contextRequest === requestId) {
      setStatus("");
    }
  } finally {
    if (state.contextRequest === requestId) state.contextLoading = false;
  }
}

function appendValue(parent, value) {
  if (value === undefined || value === null || value === "") {
    parent.append(makeElement("span", "value-value", "—"));
    return;
  }
  if (Array.isArray(value)) {
    if (value.length === 0) {
      parent.append(makeElement("span", "value-value", "None"));
      return;
    }
    const list = makeElement("ul", "nested-list");
    for (const entry of value) {
      const item = makeElement("li");
      appendValue(item, entry);
      list.append(item);
    }
    parent.append(list);
    return;
  }
  if (typeof value === "object") {
    const list = makeElement("dl", "value-list");
    for (const [key, entry] of Object.entries(value)) {
      const row = makeElement("div", "value-row");
      row.append(makeElement("dt", "value-key", key));
      const description = makeElement("dd", "value-value");
      appendValue(description, entry);
      row.append(description);
      list.append(row);
    }
    parent.append(list);
    return;
  }
  parent.append(makeElement("span", "value-value", formatValue(value)));
}

function renderDefinitionList(container, values) {
  container.replaceChildren();
  if (!values || typeof values !== "object" || Array.isArray(values)) {
    appendValue(container, values);
    return;
  }
  const list = makeElement("dl", "value-list");
  for (const [key, value] of Object.entries(values)) {
    const row = makeElement("div", "value-row");
    row.append(makeElement("dt", "value-key", key));
    const description = makeElement("dd", "value-value");
    appendValue(description, value);
    row.append(description);
    list.append(row);
  }
  container.append(list);
}

function makeSummaryCard(label, value, detail, tone = "") {
  const card = makeElement("div", `summary-card${tone ? ` tone-${tone}` : ""}`);
  card.append(
    makeElement("span", "summary-label", label),
    makeElement("span", "summary-value", formatValue(value)),
  );
  if (detail !== undefined && detail !== null && detail !== "") {
    card.append(makeElement("span", "summary-detail", formatValue(detail)));
  }
  return card;
}

function modelKey(model) {
  return model?.key || model?.modelKey || model?.id || "";
}

function modelName(model) {
  return model?.name || model?.id || modelKey(model) || "Unnamed model";
}

function isDefaultModel(model) {
  return Boolean(model?.default || model?.is_default || model?.isDefault);
}

function addBadge(parent, text, tone = "") {
  if (text === undefined || text === null || text === "") return;
  parent.append(makeElement("span", `badge${tone ? ` badge-${tone}` : ""}`, text));
}

function renderStatusModels(models) {
  const container = byId("status-models");
  container.replaceChildren();
  if (!Array.isArray(models) || models.length === 0) {
    container.append(makeElement("div", "empty-state", "No proxy models reported."));
    return;
  }

  const table = makeElement("table", "data-table");
  const header = makeElement("thead");
  const headerRow = makeElement("tr");
  for (const label of ["Model", "Key", "State", "Availability", "Flags"]) {
    headerRow.append(makeElement("th", "", label));
  }
  header.append(headerRow);
  const body = makeElement("tbody");
  for (const model of models) {
    const row = makeElement("tr");
    const nameCell = makeElement("td");
    nameCell.append(makeElement("strong", "", modelName(model)));
    const identifiers = [
      model.id ? `Model ID: ${model.id}` : "",
      model.huggingFaceId && model.huggingFaceId !== model.id ? `Hugging Face ID: ${model.huggingFaceId}` : "",
    ].filter(Boolean);
    if (identifiers.length) nameCell.append(makeElement("small", "", identifiers.join(" · ")));
    row.append(nameCell);
    row.append(makeElement("td", "", modelKey(model)));
    row.append(makeElement("td", "", formatValue(model.state)));
    const availabilityCell = makeElement("td");
    renderAvailability(availabilityCell, model.availability);
    row.append(availabilityCell);
    const flags = makeElement("td");
    if (model.current) addBadge(flags, "current", "primary");
    if (model.default) addBadge(flags, "default", "success");
    if (model.active) addBadge(flags, "active", "success");
    if (!flags.children.length) flags.textContent = "—";
    row.append(flags);
    body.append(row);
  }
  table.append(header, body);
  container.append(table);
}

function renderRequestGroup(container, title, value, count) {
  const group = makeElement("div", "request-group");
  group.append(makeElement("h3", "", title));
  if (Array.isArray(value)) {
    if (value.length === 0) {
      group.append(makeElement("p", "panel-caption", "None"));
    } else {
      const list = makeElement("div", "request-lists");
      for (const requestValue of value) {
        const item = makeElement("div", "request-item");
        appendValue(item, requestValue);
        list.append(item);
      }
      group.append(list);
    }
  } else if (value !== undefined && value !== null && typeof value === "object") {
    appendValue(group, value);
  } else {
    const amount = count ?? value;
    group.append(makeElement("p", "panel-caption", amount === undefined ? "—" : `${amount} request(s)`));
  }
  container.append(group);
}

function renderDependencies(data) {
  const container = byId("dependencies-list");
  container.replaceChildren();
  const source = data && typeof data === "object" ? data : { status: data };
  const entries = Object.entries(source);
  if (entries.length === 0) {
    container.append(makeElement("div", "empty-state", "No dependencies reported."));
    return;
  }
  for (const [name, value] of entries) {
    const item = makeElement("div", "dependency-item");
    item.append(makeElement("h3", "", name));
    appendValue(item, value);
    container.append(item);
  }
}

function logLineText(line) {
  if (typeof line === "string") return line;
  if (line && typeof line === "object" && typeof line.line === "string") {
    const sequence = line.seq === undefined ? "" : `[${line.seq}] `;
    const timestamp = line.ts ? `${line.ts} ` : "";
    return `${sequence}${timestamp}${line.line}`;
  }
  return formatValue(line);
}

function renderLogLines() {
  const container = byId("splash-log");
  container.replaceChildren();
  if (state.logLines.length === 0) {
    container.append(makeElement("div", "log-line", "Waiting for log output…"));
  } else {
    for (const line of state.logLines) {
      container.append(makeElement("div", "log-line", logLineText(line)));
    }
  }
  if (byId("log-auto-scroll").checked) container.scrollTop = container.scrollHeight;
}

function renderLogMeta(data = {}) {
  const parts = [];
  if (data.truncated) parts.push("Output truncated");
  if (data.droppedLines) parts.push(`${data.droppedLines} line(s) dropped`);
  if (data.hasMore) parts.push("More output available");
  byId("log-meta").textContent = parts.join(" · ");
}

async function loadLog(reset = false) {
  if (state.logLoading) return;
  state.logLoading = true;
  try {
    const after = reset ? 0 : state.logAfter;
    let data = await request(`/v1/proxy/log?after=${encodeURIComponent(after)}&limit=1000`);
    if (!reset && state.logInstanceId !== null && data?.instanceId !== state.logInstanceId) {
      state.logLines = [];
      state.logAfter = 0;
      state.logInstanceId = data?.instanceId ?? null;
      data = await request("/v1/proxy/log?after=0&limit=1000");
      const incoming = Array.isArray(data?.lines) ? data.lines : [];
      state.logLines = incoming;
      state.logAfter = data?.nextAfter ?? incoming.length;
    } else {
      if (state.logInstanceId === null) state.logInstanceId = data?.instanceId ?? null;
      const incoming = Array.isArray(data?.lines) ? data.lines : [];
      state.logLines = reset ? incoming : [...state.logLines, ...incoming];
      state.logAfter = data?.nextAfter ?? after + incoming.length;
    }
    state.logInitialized = true;
    renderLogLines();
    renderLogMeta(data || {});
  } finally {
    state.logLoading = false;
  }
}

function renderStatus(data) {
  state.lastStatus = data || {};
  const proxy = data?.proxy || {};
  const activeCount = proxy.activeRequests ?? (Array.isArray(proxy.active) ? proxy.active.length : 0);
  const queuedCount = proxy.queuedRequests ?? (Array.isArray(proxy.queued) ? proxy.queued.length : 0);
  const summary = byId("status-summary");
  summary.replaceChildren(
    makeSummaryCard("Phase", proxy.phase || "Unknown", proxy.version ? `Version ${proxy.version}` : "", proxy.active ? "success" : ""),
    makeSummaryCard("Current model", proxy.currentModel || proxy.defaultModel || "—", proxy.defaultModel ? `Default: ${proxy.defaultModel}` : ""),
    makeSummaryCard("Active requests", activeCount, `${queuedCount} queued`, activeCount ? "warning" : "success"),
    makeSummaryCard("Uptime", formatUptime(proxy.uptimeMs), proxy.proxyStartedAt ? `Started ${formatDate(proxy.proxyStartedAt)}` : ""),
  );

  renderStatusModels(proxy.models);
  renderDefinitionList(byId("status-details"), {
    Version: proxy.version,
    Phase: proxy.phase,
    "Default model": proxy.defaultModel,
    "Control enabled": proxy.controlEnabled === undefined ? undefined : (proxy.controlEnabled ? "yes" : "no"),
    Upstream: data?.upstream,
    Memory: memorySummary(data?.memory),
  });

  const requests = byId("request-lists");
  requests.replaceChildren();
  renderRequestGroup(requests, "Active", proxy.active, proxy.activeRequests);
  renderRequestGroup(requests, "Queued", proxy.queued, proxy.queuedRequests);

  if (data?.dependencies) renderDependencies(data.dependencies);

  // The status response also carries a log snapshot for older proxies.
  if (!state.logInitialized && data?.splashLog) {
    const snapshot = Array.isArray(data.splashLog) ? data.splashLog : data.splashLog.lines;
    if (Array.isArray(snapshot)) {
      state.logLines = snapshot;
      state.logInitialized = true;
      renderLogLines();
      renderLogMeta(data.splashLog);
    }
  }
}

async function loadStatus() {
  const data = await request(`/status?format=json&range=${encodeURIComponent(state.statusRange)}`);
  renderStatus(data || {});
}

async function loadDependencies() {
  const data = await request("/v1/proxy/deps");
  renderDependencies(data || {});
}

function renderByModelTable(byModel) {
  const body = byId("stats-model-table");
  body.replaceChildren();
  const entries = Object.entries(byModel && typeof byModel === "object" ? byModel : {})
    .filter(([, totals]) => totals && typeof totals === "object")
    .sort((left, right) => (Number(right[1].requests) || 0) - (Number(left[1].requests) || 0));
  if (entries.length === 0) {
    const row = makeElement("tr");
    const cell = makeElement("td", "", "No requests in this range yet.");
    cell.colSpan = 8;
    row.append(cell);
    body.append(row);
    return;
  }
  for (const [name, totals] of entries) {
    const row = makeElement("tr");
    row.append(makeElement("td", "", name));
    row.append(makeElement("td", "", formatTokens(totals.requests ?? 0)));
    row.append(makeElement("td", "", formatTokens(totals.tokensIn)));
    row.append(makeElement("td", "", formatTokens(totals.tokensOut)));
    row.append(makeElement("td", "", formatDuration(totals.ttftAvgMs)));
    row.append(makeElement("td", "", formatRate(totals.prefillTokPerSec)));
    row.append(makeElement("td", "", formatRate(totals.decodeTokPerSec)));
    row.append(makeElement("td", "", formatDuration(totals.avgDurationMs)));
    body.append(row);
  }
}

function renderModelStarts(starts) {
  const body = byId("stats-model-starts-table");
  body.replaceChildren();
  const list = Array.isArray(starts) ? starts.slice(0, 10) : [];
  if (list.length === 0) {
    const row = makeElement("tr");
    const cell = makeElement("td", "", "No model starts recorded yet.");
    cell.colSpan = 5;
    row.append(cell);
    body.append(row);
    return;
  }
  for (const start of list) {
    const row = makeElement("tr");
    row.append(makeElement("td", "", formatDateTime(start.startedAt)));
    row.append(makeElement("td", "", start.model || start.modelKey || "—"));
    const resultCell = makeElement("td");
    const ok = start.outcome === "ready";
    const notAvailable = start.outcome === "not_available";
    addBadge(resultCell, ok ? "Ready" : (notAvailable ? "Not downloaded" : "Error"), ok ? "success" : (notAvailable ? "warning" : "danger"));
    row.append(resultCell);
    row.append(makeElement("td", "", formatDuration(start.durationMs)));
    row.append(makeElement("td", "", start.error || "—"));
    body.append(row);
  }
}

function renderStatistics(data) {
  const stats = data?.stats && typeof data.stats === "object" ? data.stats : (data || {});
  const sessionTotals = stats.session?.totals || {};
  const range = state.statsRange;
  const rangeStats = range === "session" ? stats.session : stats.overall;
  const rangeTotals = rangeStats?.totals || {};
  const last = stats.lastGeneration;
  const proxy = state.lastStatus?.proxy || {};

  const summary = byId("stats-summary");
  summary.replaceChildren();
  summary.append(
    makeSummaryCard("Requests (session)", sessionTotals.requests ?? 0),
    makeSummaryCard(
      "Tokens in / out (session)",
      `${formatTokens(sessionTotals.tokensIn)} / ${formatTokens(sessionTotals.tokensOut)}`,
    ),
    makeSummaryCard("TTFT avg (session)", formatDuration(sessionTotals.ttftAvgMs)),
    makeSummaryCard("Decode avg (session)", formatRate(sessionTotals.decodeTokPerSec)),
    makeSummaryCard("Requests (range)", rangeTotals.requests ?? 0, range),
    makeSummaryCard(
      "Tokens in / out (range)",
      `${formatTokens(rangeTotals.tokensIn)} / ${formatTokens(rangeTotals.tokensOut)}`,
      range,
    ),
  );
  if (last) {
    const details = [];
    if (last.ttftMs != null) details.push(`${formatDuration(last.ttftMs)} TTFT`);
    if (last.tokensPerSecond != null) details.push(`${Number(last.tokensPerSecond).toFixed(1)} tok/s`);
    details.push(`${last.inputTokens ?? "–"} / ${last.outputTokens ?? "–"} tokens`);
    summary.append(makeSummaryCard("Last generation", formatDuration(last.durationMs), details.join(" · ")));
  } else {
    summary.append(makeSummaryCard("Last generation", "—", "No completed generation"));
  }
  summary.append(
    makeSummaryCard(
      "Uptime",
      formatUptime(proxy.uptimeMs),
      proxy.proxyStartedAt ? `Started ${formatDate(proxy.proxyStartedAt)}` : "",
    ),
  );

  renderByModelTable(rangeStats?.byModel);
  renderModelStarts(stats.modelStarts);
}

async function loadStatistics() {
  const data = await request(`/v1/proxy/stats?range=${encodeURIComponent(state.statsRange)}`);
  renderStatistics(data || {});
}

function normalizeCatalog(data) {
  if (Array.isArray(data)) {
    const models = data.map((model) => ({ ...model, default: isDefaultModel(model) }));
    return {
      object: "model.catalog",
      defaultModel: models.find(isDefaultModel)?.key || null,
      models,
      removed: [],
    };
  }
  const models = (Array.isArray(data?.models) ? data.models : []).map((model) => ({
    ...model,
    default: isDefaultModel(model),
  }));
  return {
    ...(data || {}),
    defaultModel: data?.defaultModel || models.find(isDefaultModel)?.key || null,
    models,
    removed: Array.isArray(data?.removed) ? data.removed : [],
  };
}

async function getCatalog() {
  try {
    return await request("/api/admin/catalog");
  } catch (error) {
    // Keep the original catalog usable with older backends as well.
    if (error.status === 404) return request("/api/admin/models");
    throw error;
  }
}

async function getPresets() {
  try {
    return await request("/api/admin/models/presets");
  } catch (error) {
    if (error.status === 404) return { models: [] };
    throw error;
  }
}

async function loadCatalog() {
  const data = await getCatalog();
  state.catalog = normalizeCatalog(data);
  renderCatalog();
  updateChatModelOptions();
}

async function loadModels() {
  const [catalogResult, presetResult] = await Promise.allSettled([getCatalog(), getPresets()]);
  if (catalogResult.status === "rejected") throw catalogResult.reason;
  state.catalog = normalizeCatalog(catalogResult.value);
  state.presets = presetResult.status === "fulfilled" && Array.isArray(presetResult.value?.families)
    ? presetResult.value.families
    : [];
  renderCatalog();
  renderPresets();
  updateChatModelOptions();
  if (presetResult.status === "rejected" && state.view === "models") setStatus(presetResult.reason.message);
}

function presetFamilies() {
  return Array.isArray(state.presets) ? state.presets : [];
}

function selectedPresetFamily() {
  const index = Number(byId("model-family").value);
  return Number.isInteger(index) && index >= 0 ? presetFamilies()[index] : null;
}

function selectedPresetFormat() {
  const family = selectedPresetFamily();
  const index = Number(byId("model-format").value);
  return family && Number.isInteger(index) && index >= 0 ? family.formats?.[index] || null : null;
}

function selectedPresetVariant() {
  const format = selectedPresetFormat();
  const index = Number(byId("model-variant").value);
  return format && Number.isInteger(index) && index >= 0 ? format.variants?.[index] || null : null;
}

function resetSelect(select, placeholder) {
  select.replaceChildren(makeElement("option", "", placeholder));
  select.firstChild.value = "";
  select.value = "";
  select.disabled = true;
}

function renderPresets() {
  const familySelect = byId("model-family");
  familySelect.replaceChildren(makeElement("option", "", "Choose a model…"));
  familySelect.firstChild.value = "";
  presetFamilies().forEach((family, index) => {
    const option = makeElement("option", "", family.family || `Model ${index + 1}`);
    option.value = String(index);
    familySelect.append(option);
  });
  resetSelect(byId("model-format"), "Choose a format…");
  resetSelect(byId("model-variant"), "Choose a variant…");
  byId("model-hugging-face-id-display").textContent = "—";
}

function renderPresetFormats() {
  const family = selectedPresetFamily();
  const formatSelect = byId("model-format");
  formatSelect.replaceChildren(makeElement("option", "", "Choose a format…"));
  formatSelect.firstChild.value = "";
  resetSelect(byId("model-variant"), "Choose a variant…");
  byId("model-hugging-face-id-display").textContent = "—";
  const formats = family?.formats || [];
  formats.forEach((format, index) => {
    const option = makeElement("option", "", format.format || `Format ${index + 1}`);
    option.value = String(index);
    formatSelect.append(option);
  });
  formatSelect.disabled = formats.length === 0;
}

function renderPresetVariants() {
  const format = selectedPresetFormat();
  const variantSelect = byId("model-variant");
  variantSelect.replaceChildren(makeElement("option", "", "Choose a variant…"));
  variantSelect.firstChild.value = "";
  byId("model-hugging-face-id-display").textContent = "—";
  const variants = format?.variants || [];
  let group = null;
  let groupKind = null;
  (variants).forEach((variant, index) => {
    if (variant.kind !== groupKind) {
      groupKind = variant.kind;
      group = document.createElement("optgroup");
      group.label = variant.kind || "Variants";
      variantSelect.append(group);
    }
    const option = makeElement("option", "", variant.label || variant.name || `Variant ${index + 1}`);
    option.value = String(index);
    group.append(option);
  });
  variantSelect.disabled = variants.length === 0;
}

function updateChatModelOptions() {
  const list = byId("chat-model-options");
  list.replaceChildren();
  for (const model of state.catalog?.models || []) {
    const values = [model.id, model.name].filter(Boolean);
    for (const value of new Set(values)) {
      const option = document.createElement("option");
      option.value = value;
      option.label = modelName(model);
      list.append(option);
    }
  }
}

function renderCatalog() {
  const catalog = state.catalog || normalizeCatalog(null);
  const list = byId("model-list");
  list.replaceChildren();
  byId("catalog-meta").textContent = `${catalog.models.length} model(s)${catalog.defaultModel ? ` · Default: ${catalog.defaultModel}` : ""}`;

  if (catalog.models.length === 0) {
    list.append(makeElement("div", "empty-state", "No models in the catalog yet."));
  }

  for (const model of catalog.models) {
    const key = modelKey(model);
    if (!key) continue;
    const card = makeElement("article", "model-card");
    const header = makeElement("div", "model-card-header");
    const identity = makeElement("div");
    identity.append(makeElement("h3", "", modelName(model)));
    identity.append(makeElement("p", "", `Key: ${key}`));
    if (model.id) identity.append(makeElement("p", "", `Model ID: ${model.id}`));
    if (model.huggingFaceId) identity.append(makeElement("p", "", `Hugging Face ID: ${model.huggingFaceId}`));
    const availability = availabilityInfo(model.availability);
    const badges = makeElement("div", "model-badges");
    if (isDefaultModel(model)) addBadge(badges, "Default", "success");
    renderAvailability(badges, model.availability);
    if (model.state) addBadge(badges, formatValue(model.state), "warning");
    header.append(identity, badges);
    card.append(header);

    const meta = makeElement("div", "model-meta");
    if (model.generationDefaults) meta.append(makeElement("div", "", `Generation: ${formatValue(model.generationDefaults)}`));
    if (model.lora) meta.append(makeElement("div", "", `LoRA: ${formatValue(model.lora)}`));
    if (model.capabilities) meta.append(makeElement("div", "", `Splash capabilities: ${formatValue(model.capabilities)}`));
    if (model.maxCompletionTokens) meta.append(makeElement("div", "", `Max completion tokens: ${model.maxCompletionTokens}`));
    card.append(meta);

    const actions = makeElement("div", "model-actions");
    const addAction = (label, action, style = "button-secondary", disabled = false, title = "") => {
      const button = makeElement("button", `button button-small ${style}`, label);
      button.type = "button";
      button.dataset.action = action;
      button.dataset.key = key;
      if (disabled) button.disabled = true;
      if (title) button.title = title;
      actions.append(button);
    };
    addAction("Edit", "edit");
    if (!isDefaultModel(model)) addAction("Set default", "default");
    const preparing = ["checking", "downloading", "finalizing", "cancelling"].includes(availability.state);
    if (preparing) addAction("Cancel", "cancel", "button-danger-soft");
    else if (availability.state !== "available") addAction("Download", "download");
    addAction(
      "Switch",
      "switch",
      "button-secondary",
      availability.state !== "available" && !model.current,
      availability.state !== "available" && !model.current ? "Download the model first" : "Load this model in Splash",
    );
    if (model.lora) addAction("LoRA", "lora");
    addAction("Remove", "remove", "button-danger-soft");
    card.append(actions);
    list.append(card);
  }

  const removed = byId("removed-model-list");
  removed.replaceChildren();
  if (catalog.removed.length === 0) {
    removed.append(makeElement("p", "panel-caption", "No removed models."));
  } else {
    for (const model of catalog.removed) {
      const item = makeElement("div", "removed-model-item");
      item.append(makeElement("h3", "", modelName(model)));
      const details = [`Key: ${modelKey(model)}`];
      if (model.id) details.push(`Model ID: ${model.id}`);
      if (model.huggingFaceId) details.push(`Hugging Face ID: ${model.huggingFaceId}`);
      if (model.deletedAt) details.push(`Removed ${formatDate(model.deletedAt)}`);
      item.append(makeElement("p", "", details.join(" · ")));
      const deleteWeights = makeElement("button", "button button-small button-danger-soft", "Delete weights");
      deleteWeights.type = "button";
      deleteWeights.dataset.action = "weights-removed";
      deleteWeights.dataset.key = model.key;
      item.append(deleteWeights);
      removed.append(item);
    }
  }
}

function selectedRoles(name, root = document) {
  return [...root.querySelectorAll(`input[name="${name}"]:checked`)].map((input) => input.value);
}

function renderUsers(users) {
  const container = byId("users-list");
  container.replaceChildren();
  if (!users.length) {
    container.append(makeElement("div", "empty-state", "No users found."));
    return;
  }
  for (const user of users) {
    const item = makeElement("div", "list-item");
    const header = makeElement("div", "list-item-header");
    const identity = makeElement("div");
    identity.append(makeElement("h3", "", user.username || user.name || `User ${user.id}`));
    identity.append(makeElement("p", "", (user.roles || []).join(", ")));
    header.append(identity);
    item.append(header);

    const editor = makeElement("div", "role-editor");
    const roles = makeElement("fieldset");
    roles.append(makeElement("legend", "", "Roles"));
    const roleName = `user-role-${user.id}`;
    for (const role of ["admin", "api", "chat"]) {
      const label = makeElement("label");
      const input = document.createElement("input");
      input.type = "checkbox";
      input.name = roleName;
      input.value = role;
      input.checked = (user.roles || []).includes(role);
      label.append(input, document.createTextNode(role));
      roles.append(label);
    }
    const save = makeElement("button", "button button-small button-secondary", "Save roles");
    save.type = "button";
    save.addEventListener("click", () => updateUserRoles(user, roles));
    editor.append(roles, save);
    item.append(editor);
    container.append(item);
  }
}

async function updateUserRoles(user, rolesContainer) {
  try {
    const roles = [...rolesContainer.querySelectorAll('input[type="checkbox"]:checked')]
      .map((input) => input.value);
    await request(`/api/admin/users/${encodeURIComponent(user.id)}/roles`, {
      method: "PUT",
      body: JSON.stringify({ roles }),
    });
    await loadAdmin();
    setStatus("User roles updated");
  } catch (error) {
    setStatus(error.message);
  }
}

function renderApiKeys(keys) {
  const container = byId("api-keys-list");
  container.replaceChildren();
  if (!keys.length) {
    container.append(makeElement("div", "empty-state", "No API keys found."));
    return;
  }
  for (const key of keys) {
    const item = makeElement("div", "list-item");
    const header = makeElement("div", "list-item-header");
    const identity = makeElement("div");
    identity.append(makeElement("h3", "", key.name || `Key ${key.id}`));
    identity.append(makeElement("p", "", (key.roles || []).join(", ")));
    const remove = makeElement("button", "button button-small button-danger-soft", "Delete");
    remove.type = "button";
    remove.addEventListener("click", () => {
      openConfirm({
        title: "Delete API key",
        message: `Delete the API key “${key.name || key.id}”? This cannot be undone.`,
        onConfirm: async () => {
          await request(`/api/admin/api-keys/${encodeURIComponent(key.id)}`, { method: "DELETE" });
          await loadAdmin();
          setStatus("API key deleted");
        },
      });
    });
    header.append(identity, remove);
    item.append(header);
    container.append(item);
  }
}

async function loadAdmin() {
  const [usersResult, keysResult] = await Promise.allSettled([
    request("/api/admin/users"),
    request("/api/admin/api-keys"),
  ]);
  if (usersResult.status === "rejected") throw usersResult.reason;
  if (keysResult.status === "rejected") throw keysResult.reason;
  const users = Array.isArray(usersResult.value) ? usersResult.value : (usersResult.value?.users || []);
  const keys = Array.isArray(keysResult.value) ? keysResult.value : (keysResult.value?.apiKeys || keysResult.value?.keys || []);
  renderUsers(users);
  renderApiKeys(keys);
}

function numberOrNull(value) {
  if (value.trim() === "") return null;
  const number = Number(value);
  if (!Number.isFinite(number)) throw new Error("Generation values must be numbers.");
  return number;
}

function tokenLimitOrNull(value) {
  if (value.trim() === "") return null;
  const number = Number(value);
  if (!Number.isInteger(number) || number < 1) throw new Error("Max completion tokens must be a positive integer.");
  return number;
}

function fillModelForm(preset) {
  if (!preset) {
    byId("model-hugging-face-id-display").textContent = "—";
    return;
  }
  byId("model-hugging-face-id-display").textContent = preset.huggingFaceId || "—";
  byId("model-name").value = preset.name || "";
  const generation = preset.generationDefaults || {};
  byId("model-temperature").value = generation.temperature ?? "";
  byId("model-top-p").value = generation.topP ?? "";
  byId("model-top-k").value = generation.topK ?? "";
  byId("model-max-completion-tokens").value = preset.maxCompletionTokens ?? "";
  const lora = preset.lora || {};
  byId("model-lora-id").value = lora.id || "";
  byId("model-lora-revision").value = lora.revision || "";
  byId("model-lora-path").value = lora.path || "";
  byId("model-default").checked = Boolean(preset.default);
}

function fillEditModelForm(model) {
  const key = modelKey(model);
  byId("edit-model-key").value = key;
  byId("edit-model-key-display").textContent = key || "—";
  byId("edit-model-hugging-face-id-display").textContent = model.huggingFaceId || "—";
  byId("edit-model-id").value = model.id || "";
  byId("edit-model-name").value = modelName(model);
  const generation = model.generationDefaults || {};
  byId("edit-model-temperature").value = generation.temperature ?? "";
  byId("edit-model-top-p").value = generation.topP ?? "";
  byId("edit-model-top-k").value = generation.topK ?? "";
  byId("edit-model-max-completion-tokens").value = model.maxCompletionTokens ?? "";
  const lora = model.lora || {};
  byId("edit-model-lora-id").value = lora.id || "";
  byId("edit-model-lora-revision").value = lora.revision || "";
  byId("edit-model-lora-path").value = lora.path || "";
  byId("edit-model-default").checked = isDefaultModel(model);
}

function modelParametersFrom(prefix) {
  const value = (suffix) => byId(`${prefix}${suffix}`).value;
  const lora = {
    id: value("lora-id").trim(),
    revision: value("lora-revision").trim() || null,
    path: value("lora-path").trim() || null,
  };
  const hasLora = Object.values(lora).some(Boolean);
  if (hasLora && !lora.id) throw new Error("LoRA ID is required when LoRA fields are set.");
  return {
    generationDefaults: {
      temperature: numberOrNull(value("temperature")),
      topP: numberOrNull(value("top-p")),
      topK: numberOrNull(value("top-k")),
    },
    lora: hasLora ? lora : null,
    maxCompletionTokens: tokenLimitOrNull(value("max-completion-tokens")),
  };
}

function openDialog(dialog) {
  if (typeof dialog.showModal === "function") dialog.showModal();
  else dialog.setAttribute("open", "");
}

function closeDialog(dialog) {
  if (typeof dialog.close === "function") dialog.close();
  else dialog.removeAttribute("open");
}

function openConfirm({ title, message, models = null, requireKey = null, onConfirm }) {
  state.confirmAction = onConfirm;
  state.confirmKey = requireKey;
  byId("confirm-title").textContent = title;
  byId("confirm-message").textContent = message;
  const keyField = byId("confirm-key-field");
  const keyInput = byId("confirm-key");
  keyField.hidden = !requireKey;
  keyInput.value = "";
  byId("confirm-key-label").textContent = requireKey || "";
  const defaultField = byId("remove-default-field");
  const defaultSelect = byId("remove-default");
  defaultSelect.replaceChildren();
  defaultField.hidden = !models;
  if (models) {
    const empty = makeElement("option", "", "No replacement");
    empty.value = "";
    defaultSelect.append(empty);
    for (const model of models) {
      const option = makeElement("option", "", modelName(model));
      option.value = modelKey(model);
      defaultSelect.append(option);
    }
    if (models.length) defaultSelect.value = modelKey(models[0]);
  }
  openDialog(byId("confirm-dialog"));
}

function findCatalogModel(key) {
  return state.catalog?.models.find((model) => modelKey(model) === key);
}

async function handleModelAction(button) {
  const key = button.dataset.key;
  const action = button.dataset.action;
  const model = findCatalogModel(key);
  if (!model) return;

  try {
    if (action === "edit") {
      byId("edit-model-key").value = key;
      fillEditModelForm(model);
      openDialog(byId("model-edit-dialog"));
      return;
    }
    if (action === "remove") {
      const replacements = state.catalog.models.filter((candidate) => modelKey(candidate) !== key);
      openConfirm({
        title: "Remove model",
        message: `Remove “${modelName(model)}” from the catalog?`,
        models: replacements,
        onConfirm: async () => {
          const newDefault = byId("remove-default").value;
          await request(`/api/admin/models/${encodeURIComponent(key)}`, {
            method: "DELETE",
            body: JSON.stringify(newDefault ? { newDefault } : {}),
          });
          await loadModels();
          setStatus("Model removed");
        },
      });
      return;
    }
    if (action === "lora") {
      const lora = await request(`/api/admin/models/${encodeURIComponent(key)}/lora`);
      state.loraKey = key;
      byId("lora-panel").hidden = false;
      byId("lora-content").replaceChildren();
      appendValue(byId("lora-content"), lora);
      byId("lora-download").hidden = false;
      return;
    }

    const base = `/api/admin/models/${encodeURIComponent(key)}`;
    if (action === "default") {
      await request(`${base}/default`, { method: "PUT", body: "{}" });
    } else if (action === "download") {
      await request(`${base}/download`, { method: "POST" });
    } else if (action === "cancel") {
      await request(`${base}/download`, { method: "DELETE" });
    } else if (action === "switch") {
      await request(`${base}/switch`, { method: "POST" });
    } else {
      return;
    }
    await loadModels();
    setStatus(`Model ${action === "default" ? "default updated" : action === "cancel" ? "download cancelled" : `${action} requested`}`);
  } catch (error) {
    setStatus(error.message);
  }
}

function handleRemovedWeights(key) {
  const model = state.catalog?.removed.find((entry) => entry.key === key);
  if (!model) return;
  openConfirm({
    title: "Delete model weights",
    message: `Permanently delete the downloaded weights for “${modelName(model)}”? This cannot be undone.`,
    requireKey: model.key,
    onConfirm: async () => {
      await request(`/api/admin/models/${encodeURIComponent(model.key)}/weights`, {
        method: "DELETE",
        body: JSON.stringify({ confirm: model.key }),
      });
      await loadModels();
      setStatus("Model weights deleted");
    },
  });
}

function renderMessages() {
  const container = byId("messages");
  container.replaceChildren();
  if (state.messages.length === 0) {
    container.append(makeElement("div", "empty-state", "No messages yet. Write your first message below."));
    return;
  }
  for (const message of state.messages) {
    const role = message.role === "assistant" ? "assistant" : "user";
    const item = makeElement("div", `message ${role}`);
    item.append(makeElement("strong", "", role));
    item.append(makeElement("p", "", message.content || ""));
    container.append(item);
  }
  container.scrollTop = container.scrollHeight;
}

byId("login-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    const user = await request("/api/auth/login", {
      method: "POST",
      body: JSON.stringify({
        username: byId("login-username").value,
        password: byId("login-password").value,
      }),
    });
    showApp(user);
  } catch (error) {
    setStatus(error.message);
  }
});

byId("logout-button").addEventListener("click", async () => {
  try {
    await request("/api/auth/logout", { method: "POST" });
    showLogin();
  } catch (error) {
    setStatus(error.message);
  }
});

for (const button of document.querySelectorAll(".nav-button[data-view]")) {
  button.addEventListener("click", () => showView(button.dataset.view));
}

byId("chat-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  if (state.chatPending) return;
  const prompt = byId("chat-prompt").value;
  if (!prompt) return;
  const model = byId("chat-model").value;
  const messages = [...state.messages, { role: "user", content: prompt }];
  const payload = { messages };
  if (model) payload.model = model;
  state.messages = messages;
  state.chatPending = true;
  byId("chat-send").disabled = true;
  renderMessages();
  setStatus("Waiting for Splash…");
  try {
    const data = await request("/api/chat", {
      method: "POST",
      body: JSON.stringify(payload),
    });
    const content = data?.choices?.[0]?.message?.content || data?.message?.content || "No response";
    state.messages = [...messages, { role: "assistant", content }];
    byId("chat-prompt").value = "";
    renderMessages();
    setStatus("");
  } catch (error) {
    setStatus(error.message);
  } finally {
    state.chatPending = false;
    byId("chat-send").disabled = false;
  }
});

byId("user-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    await request("/api/admin/users", {
      method: "POST",
      body: JSON.stringify({
        username: byId("user-username").value,
        password: byId("user-password").value,
        roles: selectedRoles("user-role"),
      }),
    });
    event.target.reset();
    await loadAdmin();
    setStatus("User created");
  } catch (error) {
    setStatus(error.message);
  }
});

byId("api-key-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    const key = await request("/api/admin/api-keys", {
      method: "POST",
      body: JSON.stringify({
        name: byId("api-key-name").value,
        roles: selectedRoles("api-key-role"),
      }),
    });
    event.target.reset();
    await loadAdmin();
    // The raw key is shown once, as required for the existing create-key flow.
    byId("new-key").hidden = false;
    byId("new-key").textContent = `API key (copy now): ${key.key}`;
    setStatus("API key created");
  } catch (error) {
    setStatus(error.message);
  }
});

byId("admin-refresh").addEventListener("click", () => {
  void loadAdmin().then(() => setStatus("")).catch((error) => setStatus(error.message));
});

byId("models-refresh").addEventListener("click", () => {
  void loadModels().then(() => setStatus("")).catch((error) => setStatus(error.message));
});

byId("model-list").addEventListener("click", (event) => {
  const button = event.target.closest?.("button[data-action]");
  if (button) void handleModelAction(button);
});
byId("removed-model-list").addEventListener("click", (event) => {
  const button = event.target.closest?.('button[data-action="weights-removed"]');
  if (button) handleRemovedWeights(button.dataset.key);
});

byId("model-family").addEventListener("change", () => {
  renderPresetFormats();
  fillModelForm(null);
});

byId("model-format").addEventListener("change", () => {
  renderPresetVariants();
  fillModelForm(null);
});

byId("model-variant").addEventListener("change", () => {
  fillModelForm(selectedPresetVariant());
});

byId("models-add").addEventListener("click", () => {
  byId("model-form").reset();
  byId("model-family").value = "";
  renderPresets();
  openDialog(byId("model-add-dialog"));
});

byId("model-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    const preset = selectedPresetVariant();
    if (!preset) throw new Error("Choose a curated model variant.");
    const parameters = modelParametersFrom("model-");
    const id = byId("model-id").value.trim();
    await request("/api/admin/models", {
      method: "POST",
      body: JSON.stringify({
        preset: preset.huggingFaceId,
        id: id || undefined,
        name: byId("model-name").value,
        generationDefaults: parameters.generationDefaults,
        lora: parameters.lora,
        maxCompletionTokens: parameters.maxCompletionTokens,
        default: byId("model-default").checked,
      }),
    });
    closeDialog(byId("model-add-dialog"));
    await loadModels();
    setStatus("Model added");
  } catch (error) {
    setStatus(error.message);
  }
});

byId("model-edit-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const key = byId("edit-model-key").value;
  if (!key) return;
  try {
    const parameters = modelParametersFrom("edit-model-");
    await request(`/api/admin/models/${encodeURIComponent(key)}`, {
      method: "PATCH",
      body: JSON.stringify({
        id: byId("edit-model-id").value.trim(),
        name: byId("edit-model-name").value,
        generationDefaults: parameters.generationDefaults,
        lora: parameters.lora,
        maxCompletionTokens: parameters.maxCompletionTokens,
        default: byId("edit-model-default").checked,
      }),
    });
    closeDialog(byId("model-edit-dialog"));
    await loadModels();
    setStatus("Model updated");
  } catch (error) {
    setStatus(error.message);
  }
});

byId("model-add-cancel").addEventListener("click", () => closeDialog(byId("model-add-dialog")));
byId("model-edit-cancel").addEventListener("click", () => closeDialog(byId("model-edit-dialog")));
byId("confirm-cancel").addEventListener("click", () => {
  state.confirmAction = null;
  closeDialog(byId("confirm-dialog"));
});
byId("confirm-dialog").addEventListener("close", () => {
  state.confirmAction = null;
  state.confirmKey = null;
});
byId("confirm-accept").addEventListener("click", async () => {
  const action = state.confirmAction;
  if (!action) return;
  if (state.confirmKey && byId("confirm-key").value.trim() !== state.confirmKey) {
    setStatus("Confirmation key does not match.");
    return;
  }
  const button = byId("confirm-accept");
  button.disabled = true;
  try {
    await action();
    closeDialog(byId("confirm-dialog"));
    state.confirmAction = null;
    state.confirmKey = null;
  } catch (error) {
    setStatus(error.message);
  } finally {
    button.disabled = false;
  }
});

byId("lora-close").addEventListener("click", () => {
  byId("lora-panel").hidden = true;
  state.loraKey = null;
});
byId("lora-download").addEventListener("click", async () => {
  if (!state.loraKey) return;
  try {
    const key = state.loraKey;
    await request(`/api/admin/models/${encodeURIComponent(key)}/lora/download`, { method: "POST" });
    const lora = await request(`/api/admin/models/${encodeURIComponent(key)}/lora`);
    byId("lora-content").replaceChildren();
    appendValue(byId("lora-content"), lora);
    await loadModels();
    setStatus("LoRA download requested");
  } catch (error) {
    setStatus(error.message);
  }
});

byId("status-range").addEventListener("change", (event) => {
  state.statusRange = event.target.value;
  void refreshContext({ resetLog: true }).catch((error) => setStatus(error.message));
});
byId("stats-range").addEventListener("change", (event) => {
  state.statsRange = event.target.value;
  void loadStatistics().then(() => setStatus("")).catch((error) => setStatus(error.message));
});
byId("status-refresh").addEventListener("click", () => {
  void refreshContext({ resetLog: true }).catch((error) => setStatus(error.message));
});
byId("statistics-refresh").addEventListener("click", () => {
  void refreshContext().catch((error) => setStatus(error.message));
});
byId("dependencies-refresh").addEventListener("click", () => {
  void loadDependencies().then(() => setStatus("")).catch((error) => setStatus(error.message));
});
byId("log-refresh").addEventListener("click", () => {
  void loadLog(true).then(() => setStatus("")).catch((error) => setStatus(error.message));
});
byId("log-auto-scroll").addEventListener("change", () => {
  if (byId("log-auto-scroll").checked) {
    const log = byId("splash-log");
    log.scrollTop = log.scrollHeight;
  }
});

renderMessages();
request("/api/auth/me").then(showApp).catch(showLogin);
