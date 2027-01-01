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
  publicModels: [],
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
  if (info.error) container.append(makeElement("small", "", info.error));
}

function makeDownloadProgress(download) {
  const container = makeElement("div", "download-progress");
  let percent = Number(download.percent);
  if (!Number.isFinite(percent) && Number.isFinite(Number(download.doneBytes)) && Number(download.totalBytes) > 0) {
    percent = (Number(download.doneBytes) / Number(download.totalBytes)) * 100;
  }
  const hasPercent = Number.isFinite(percent);
  const label = makeElement("div", "download-progress-label");
  label.append(makeElement("span", "download-progress-file", download.file || download.repo || "Downloading…"));
  label.append(makeElement("span", "", hasPercent ? `${percent.toFixed(0)} %` : ""));
  container.append(label);

  const track = makeElement("div", "download-progress-track");
  const bar = makeElement("div", "download-progress-bar");
  if (hasPercent) {
    bar.style.width = `${Math.min(100, Math.max(0, percent))}%`;
  } else {
    container.classList.add("download-progress-indeterminate");
  }
  track.append(bar);
  container.append(track);

  const parts = [];
  if (download.doneBytes != null) parts.push(formatBytes(download.doneBytes));
  if (download.totalBytes != null) parts.push(`/ ${formatBytes(download.totalBytes)}`);
  if (download.bytesPerSecond) parts.push(`${formatBytes(download.bytesPerSecond)}/s`);
  if (download.file && download.repo) parts.push(`Repo: ${download.repo}`);
  if (parts.length) container.append(makeElement("small", "download-progress-detail", parts.join(" · ")));
  return container;
}

function memoryNumber(value) {
  if (value === undefined || value === null || value === "" || !Number.isFinite(Number(value))) return null;
  return Math.max(0, Number(value));
}

function renderMemory(memory) {
  const container = byId("memory-chart");
  const summary = byId("memory-summary");
  container.replaceChildren();
  const samples = Array.isArray(memory?.samples) ? memory.samples : [];
  if (!samples.length) {
    summary.textContent = "";
    container.append(makeElement("div", "empty-state", "No memory data yet (collected once Splash is ready)."));
    return;
  }

  const latest = samples[samples.length - 1];
  const current = memoryNumber(latest.currentBytes) ?? 0;
  const kvActive = memoryNumber(latest.kvActiveBytes);
  const kvAllocated = memoryNumber(latest.kvAllocatedBytes) ?? kvActive ?? 0;
  const kv = Math.min(current, kvAllocated);
  const splashOther = Math.max(0, current - kv);
  const proxy = memoryNumber(latest.proxyRssBytes) ?? 0;
  const physical = memoryNumber(latest.physicalMemoryBytes) ?? 0;
  const host = latest.host && typeof latest.host === "object" ? latest.host : null;
  const hostReady = Boolean(host) && physical > 0 && [
    host.freeBytes,
    host.wiredBytes,
    host.compressedBytes,
    host.fileBackedBytes,
  ].every((value) => memoryNumber(value) !== null);
  const splashActual = memoryNumber(latest.splashFootprintBytes);
  let segments;
  let used;

  if (hostReady && splashActual !== null) {
    const free = Math.min(physical, (memoryNumber(host.freeBytes) ?? 0) + (memoryNumber(host.speculativeBytes) ?? 0));
    const cache = Math.min(Math.max(0, physical - free), memoryNumber(host.fileBackedBytes) ?? 0);
    // Match Activity Monitor: file-backed pages are not counted as used memory.
    const memoryUsed = Math.max(0, physical - free - cache);
    const splash = Math.min(memoryUsed, splashActual);
    const rest = Math.max(0, memoryUsed - splash);
    used = splash + rest;
    segments = [
      { label: "Other apps & system", value: rest, color: "var(--mem-rest)" },
      { label: "Splash", value: splash, color: "var(--mem-splash)" },
      { label: "Free", value: Math.max(0, physical - memoryUsed), color: "var(--mem-free)" },
    ];
  } else {
    used = splashOther + kv + proxy;
    const total = Math.max(physical, used, 1);
    segments = [
      { label: "Splash", value: splashOther, color: "var(--mem-splash)" },
      { label: "KV cache", value: kv, color: "var(--mem-rest)" },
      { label: "Proxy", value: proxy, color: "var(--mem-rest)" },
      { label: "Free", value: Math.max(0, total - used), color: "var(--mem-free)" },
    ];
  }

  const total = Math.max(physical, used, 1);
  const percent = (value) => (value / total) * 100;
  summary.textContent = physical > 0
    ? `${percent(used).toFixed(1)} % used of ${formatBytes(physical)}`
    : `${formatBytes(used)} current`;

  const view = makeElement("div", "memory-view");
  const bar = makeElement("div", "memory-bar");
  bar.setAttribute("role", "img");
  bar.setAttribute("aria-label", `Memory usage: ${segments.map((segment) => `${segment.label} ${formatBytes(segment.value)}`).join(", ")}`);
  for (const segment of segments) {
    const part = makeElement("span", "memory-seg");
    part.style.flexBasis = `${percent(segment.value).toFixed(3)}%`;
    part.style.background = segment.color;
    part.title = `${segment.label}: ${formatBytes(segment.value)} (${percent(segment.value).toFixed(1)} %)`;
    bar.append(part);
  }
  view.append(bar);

  const legend = makeElement("div", "memory-legend");
  for (const segment of segments) {
    const row = makeElement("div", "memory-row");
    const dot = makeElement("i", "memory-dot");
    dot.style.background = segment.color;
    const value = makeElement("span", "memory-value", formatBytes(segment.value));
    value.title = `${Math.round(segment.value)} Bytes`;
    row.append(dot, makeElement("span", "memory-label", segment.label), value);
    legend.append(row);
  }
  view.append(legend);

  const totalRow = makeElement("div", "memory-total");
  totalRow.append(
    makeElement("span", "memory-total-label", "Total"),
    makeElement("strong", "", formatBytes(physical > 0 ? physical : used)),
  );
  view.append(totalRow);

  const meta = makeElement("div", "memory-meta");
  if (latest.peakBytes !== undefined && latest.peakBytes !== null) {
    meta.append(makeElement("span", "", `Peak: ${formatBytes(latest.peakBytes)}`));
  }
  if (latest.memoryPressure && String(latest.memoryPressure).toLowerCase() !== "normal") {
    meta.append(makeElement("span", "", `Memory pressure: ${latest.memoryPressure}`));
  }
  if (samples.length > 1) meta.append(makeElement("span", "", `${samples.length} samples`));
  if (meta.childElementCount) view.append(meta);
  container.append(view);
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
      const loader = isAdmin() ? loadCatalog : loadPublicModels;
      void loader()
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
  state.publicModels = [];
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
  byId("models-tab").hidden = false;
  byId("admin-tab").hidden = !isAdmin();
  showView("chat");
  setStatus("");
  if (isAdmin()) {
    void loadAdmin().catch((error) => setStatus(error.message));
  }
}

function showView(view) {
  if (view === "admin" && !isAdmin()) view = "chat";
  state.view = view;
  if (view === "models") {
    const admin = isAdmin();
    byId("models-add").hidden = !admin;
    byId("removed-models-panel").hidden = !admin;
    byId("lora-panel").hidden = true;
    byId("catalog-title").textContent = admin ? "Model catalog" : "Available models";
    byId("models-description").textContent = admin
      ? "Configure model IDs, generation defaults, downloads, and LoRAs."
      : "Locally available models and their capabilities from /v1/models.";
  }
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
      ? [loadStatus(), loadLog(resetLog)]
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

function isActiveModel(model) {
  // Older backends did not expose the flag; their models are active by default.
  return model?.active !== false && model?.isActive !== false && model?.is_active !== false;
}

function addBadge(parent, text, tone = "") {
  if (text === undefined || text === null || text === "") return;
  parent.append(makeElement("span", `badge${tone ? ` badge-${tone}` : ""}`, text));
}

const CAPABILITY_PATHS = {
  context: ["M4 7h16", "M4 12h10", "M4 17h16"],
  input: ["M5 12h14", "M13 6l6 6-6 6"],
  output: ["M19 12H5", "M11 6l-6 6 6 6"],
  reasoning: ["M9 18h6", "M10 21h4", "M12 3a6 6 0 0 0-4 10.5V16h8v-2.5A6 6 0 0 0 12 3Z"],
  parameters: ["M4 7h16", "M4 17h16", "M8 4v6", "M16 14v6"],
  completion: ["M4 5h16v14H4z", "M8 9h8", "M8 13h5"],
};

function capabilityIcon(kind) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("class", "capability-icon");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.8");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");
  for (const path of CAPABILITY_PATHS[kind] || CAPABILITY_PATHS.context) {
    const element = document.createElementNS("http://www.w3.org/2000/svg", "path");
    element.setAttribute("d", path);
    svg.append(element);
  }
  return svg;
}

function capabilityItems(model) {
  const stored = model.capabilities && typeof model.capabilities === "object" ? model.capabilities : {};
  const architecture = model.architecture && typeof model.architecture === "object" ? model.architecture : {};
  const reasoning = model.reasoning ?? stored.reasoning ?? null;
  const modalityParts = String(architecture.modality || "").split("->");
  const inputModalities = architecture.input_modalities || stored.inputModalities || stored.input_modalities
    || (modalityParts[0] ? modalityParts[0].split("+") : []);
  const outputModalities = architecture.output_modalities
    || (modalityParts[1] ? modalityParts[1].split("+") : []);
  const contextLength = model.context_length ?? model.top_provider?.context_length
    ?? stored.contextLength ?? stored.context_length;
  const maxCompletionTokens = model.top_provider?.max_completion_tokens ?? model.maxCompletionTokens;
  const items = [];
  const add = (kind, label, value) => {
    if (value !== undefined && value !== null && value !== "" && (!Array.isArray(value) || value.length)) {
      items.push({ kind, label, value: Array.isArray(value) ? value.join(", ") : String(value) });
    }
  };

  add("context", "Context", contextLength == null ? null : `${formatTokens(contextLength)} tokens`);
  add("input", "Input", inputModalities.length ? inputModalities.join(" + ") : null);
  add("output", "Output", outputModalities.length ? outputModalities.join(" + ") : null);

  if (reasoning && typeof reasoning === "object") {
    const parts = [];
    if (reasoning.mandatory) parts.push("Mandatory");
    if (reasoning.default_enabled ?? reasoning.defaultEnabled) parts.push("Default on");
    const efforts = reasoning.supported_efforts || reasoning.supportedEfforts || [];
    if (efforts.length) parts.push(`Efforts: ${efforts.join(", ")}`);
    const defaultEffort = reasoning.default_effort || reasoning.defaultEffort;
    if (defaultEffort) parts.push(`Default effort: ${defaultEffort}`);
    add("reasoning", "Reasoning", parts.length ? parts.join(" · ") : "Available");
  }
  add("parameters", "Parameters", model.supported_parameters || []);
  add("completion", "Max completion", maxCompletionTokens == null ? null : `${formatTokens(maxCompletionTokens)} tokens`);
  return items;
}

function makeCapabilities(model) {
  const section = makeElement("section", "capabilities");
  section.append(makeElement("h4", "", "Capabilities"));
  const items = capabilityItems(model);
  if (!items.length) {
    section.append(makeElement("p", "capability-empty", "No capabilities reported."));
    return section;
  }
  const grid = makeElement("div", "capability-grid");
  for (const item of items) {
    const entry = makeElement("div", "capability-item");
    const icon = makeElement("span", "capability-icon-wrap");
    icon.append(capabilityIcon(item.kind));
    const copy = makeElement("span", "capability-copy");
    copy.append(
      makeElement("span", "capability-label", item.label),
      makeElement("span", "capability-value", item.value),
    );
    entry.append(icon, copy);
    grid.append(entry);
  }
  section.append(grid);
  return section;
}

function makeQueryPrefill(request) {
  const container = makeElement("div", "prefill-content");
  if (!request.streaming) {
    container.textContent = "—";
    return container;
  }
  if (request.prefillStage === "decoding") {
    const track = makeElement("div", "download-progress-track prefill-bar");
    const bar = makeElement("div", "download-progress-bar");
    bar.style.width = "100%";
    track.append(bar);
    container.append(track, makeElement("small", "prefill-meta", `Decoding${request.ttftMs != null ? ` · TTFT ${formatDuration(request.ttftMs)}` : ""}`));
    return container;
  }

  const rawPercent = Number(request.prefillPercent);
  const hasPercent = request.prefillPercent !== undefined && request.prefillPercent !== null && Number.isFinite(rawPercent);
  const percent = hasPercent ? Math.min(100, Math.max(0, rawPercent)) : null;
  const track = makeElement("div", `download-progress-track prefill-bar${percent === null ? " download-progress-indeterminate" : ""}`);
  const bar = makeElement("div", "download-progress-bar");
  if (percent !== null) bar.style.width = `${percent}%`;
  track.append(bar);
  const parts = [];
  if (percent !== null) parts.push(`${Math.round(percent)} %`);
  if (request.prefillContextTokens != null) {
    parts.push(`${request.prefillEstimated ? "≈" : ""}${formatTokens(request.prefillContextTokens)} tok`);
  }
  if (request.prefillTokPerSec != null) parts.push(formatRate(request.prefillTokPerSec));
  if (percent !== null && request.prefillEtaMs != null && request.prefillEtaMs > 0) {
    parts.push(`ETA ${formatDuration(request.prefillEtaMs)}`);
  }
  container.append(track, makeElement("small", "prefill-meta", parts.length ? parts.join(" · ") : "Prefilling …"));
  return container;
}

function renderActiveQueries(proxy) {
  const container = byId("request-lists");
  container.replaceChildren();
  const active = Array.isArray(proxy.active) ? proxy.active : [];
  const queued = Array.isArray(proxy.queued) ? proxy.queued : [];
  const activeCount = proxy.activeRequests ?? active.length;
  const queuedCount = proxy.queuedRequests ?? queued.reduce((sum, group) => sum + (Number(group.count) || 0), 0);
  byId("request-count").textContent = `${activeCount} active · ${queuedCount} queued`;

  if (!active.length) {
    container.append(makeElement("div", "empty-state", "No active queries."));
  } else {
    const wrap = makeElement("div", "table-wrap");
    const table = makeElement("table", "data-table query-table");
    const head = makeElement("thead");
    const headRow = makeElement("tr");
    for (const label of ["Request", "Model", "Path", "Tokens in", "Cached", "Prefill", "Effort", "Duration"]) {
      headRow.append(makeElement("th", "", label));
    }
    head.append(headRow);
    const body = makeElement("tbody");
    for (const request of active) {
      const row = makeElement("tr");
      const requestNumber = request.splashRequest ?? request.id;
      row.append(makeElement("td", "", requestNumber === undefined || requestNumber === null ? "—" : `#${requestNumber}`));
      row.append(makeElement("td", "", request.model || request.modelKey || "—"));
      const path = makeElement("td");
      path.append(makeElement("code", "", request.path || "/"));
      row.append(path);
      row.append(makeElement("td", "", formatTokens(request.tokensIn)));
      row.append(makeElement("td", "", formatTokens(request.cachedTokens)));
      const prefill = makeElement("td", "prefill-cell");
      prefill.append(makeQueryPrefill(request));
      row.append(prefill);
      row.append(makeElement("td", "", request.effort && request.effort !== "absent" ? request.effort : "—"));
      const startedMs = Date.parse(request.startedAt);
      const duration = Number.isFinite(startedMs)
        ? Math.max(Number(request.durationMs) || 0, Date.now() - startedMs)
        : request.durationMs;
      row.append(makeElement("td", "", formatDuration(duration)));
      body.append(row);
    }
    table.append(head, body);
    wrap.append(table);
    container.append(wrap);
  }

  if (queued.length) {
    const queue = makeElement("div", "queued-queries");
    queue.append(makeElement("strong", "", "Queued"));
    for (const group of queued) {
      const oldest = group.oldestWaitMs ? ` · oldest ${formatDuration(group.oldestWaitMs)}` : "";
      queue.append(makeElement("div", "queued-query", `${Number(group.count) || 0}× ${group.model || group.modelKey || "—"}${oldest}`));
    }
    container.append(queue);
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

  renderMemory(data?.memory || proxy.memory);
  renderActiveQueries(proxy);
  renderStatistics(data || {}, "status");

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

function renderByModelTable(byModel, bodyId = "stats-model-table", totals = null) {
  const body = byId(bodyId);
  body.replaceChildren();
  const entries = Object.entries(byModel && typeof byModel === "object" ? byModel : {})
    .filter(([, aggregate]) => aggregate && typeof aggregate === "object")
    .sort((left, right) => (Number(right[1].requests) || 0) - (Number(left[1].requests) || 0));
  if (entries.length === 0) {
    const row = makeElement("tr");
    const cell = makeElement("td", "", "No requests in this range yet.");
    cell.colSpan = 8;
    row.append(cell);
    body.append(row);
    return;
  }
  const appendRow = (name, aggregate, className = "") => {
    const row = makeElement("tr", className);
    row.append(makeElement("td", "", name));
    row.append(makeElement("td", "", formatTokens(aggregate.requests ?? 0)));
    row.append(makeElement("td", "", formatTokens(aggregate.tokensIn)));
    row.append(makeElement("td", "", formatTokens(aggregate.tokensOut)));
    row.append(makeElement("td", "", formatDuration(aggregate.ttftAvgMs)));
    row.append(makeElement("td", "", formatRate(aggregate.prefillTokPerSec)));
    row.append(makeElement("td", "", formatRate(aggregate.decodeTokPerSec)));
    row.append(makeElement("td", "", formatDuration(aggregate.avgDurationMs)));
    body.append(row);
  };
  for (const [name, aggregate] of entries) appendRow(name, aggregate);
  if (totals && typeof totals === "object") appendRow("Total", totals, "total-row");
}

function renderModelStarts(starts, bodyId = "stats-model-starts-table", limit = 10) {
  const body = byId(bodyId);
  body.replaceChildren();
  const list = Array.isArray(starts) ? starts.slice(0, limit) : [];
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

function formatPercentRatio(value) {
  if (value === undefined || value === null || !Number.isFinite(Number(value))) return "—";
  const number = Number(value);
  return `${(number <= 1 ? number * 100 : number).toFixed(1)} %`;
}

function renderUpstreamStats(upstream) {
  const container = byId("upstream-stats");
  container.replaceChildren();
  if (!upstream || typeof upstream !== "object") {
    container.append(makeElement("div", "empty-state", "Splash is not ready – no engine statistics available."));
    return;
  }
  const items = [];
  const add = (label, value, formatter = formatValue) => {
    if (value !== undefined && value !== null && value !== "") items.push({ label, value: formatter(value) });
  };
  const requests = upstream.requests;
  if (requests && typeof requests === "object") {
    add("Submitted to Splash", requests.submitted);
    add("Completed by Splash", requests.completed);
    add("Splash timeouts", requests.timed_out);
  }
  const metrics = upstream.metrics;
  if (metrics && typeof metrics === "object") {
    add("TTFT p50", metrics.ttft_ms?.p50, (value) => `${Number(value).toFixed(1)} ms`);
    add("TTFT p95", metrics.ttft_ms?.p95, (value) => `${Number(value).toFixed(1)} ms`);
    add("ITL p50", metrics.itl_ms?.p50, (value) => `${Number(value).toFixed(1)} ms`);
    add("Decode tok/s", metrics.decode_tokens_per_second, formatRate);
    add("Prefill tok/s", metrics.prefill_tokens_per_second, formatRate);
    add("Draft acceptance", metrics.draft_acceptance_rate, formatPercentRatio);
  }
  const cache = upstream.cache;
  if (cache && typeof cache === "object") {
    add("Cache hit rate", cache.token_hit_rate, formatPercentRatio);
    add("Cache hits", cache.hits, formatTokens);
  }
  const memory = upstream.memory_actual;
  if (memory && typeof memory === "object") {
    add("Memory current", memory.current_bytes, formatBytes);
    add("Memory peak", memory.peak_bytes, formatBytes);
  }
  add("KV active", upstream.kv?.active_bytes, formatBytes);
  add("Decoding", upstream.scheduler?.decoding);
  add("Prefilling", upstream.scheduler?.prefill);
  if (!items.length) {
    container.append(makeElement("div", "empty-state", "No detailed Splash statistics available."));
    return;
  }
  for (const item of items) container.append(makeSummaryCard(item.label, item.value));
}

function renderStatistics(data, target = "statistics") {
  const stats = data?.stats && typeof data.stats === "object"
    ? data.stats
    : (data?.proxy?.stats && typeof data.proxy.stats === "object" ? data.proxy.stats : (data || {}));
  const sessionTotals = stats.session?.totals || {};
  const isStatus = target === "status";
  const range = isStatus ? state.statusRange : state.statsRange;
  const rangeStats = range === "session" ? stats.session : stats.overall;
  const rangeTotals = rangeStats?.totals || {};
  const last = stats.lastGeneration;
  const proxy = (isStatus ? data?.proxy : state.lastStatus?.proxy) || state.lastStatus?.proxy || {};

  const summary = byId(isStatus ? "status-stats-summary" : "stats-summary");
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

  renderByModelTable(
    rangeStats?.byModel,
    isStatus ? "status-stats-model-table" : "stats-model-table",
    rangeStats?.totals,
  );
  renderModelStarts(
    stats.modelStarts,
    isStatus ? "status-model-starts-table" : "stats-model-starts-table",
    isStatus ? 3 : 10,
  );
  if (isStatus) renderUpstreamStats(data?.upstream);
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

async function loadPublicModels() {
  const data = await request("/v1/models");
  state.publicModels = Array.isArray(data?.data) ? data.data : [];
  renderPublicModels();
  updateChatModelOptions();
}

async function loadModels() {
  if (!isAdmin()) {
    await loadPublicModels();
    return;
  }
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
  const value = byId("model-family").value;
  if (value === "") return null;
  const index = Number(value);
  return Number.isInteger(index) && index >= 0 ? presetFamilies()[index] : null;
}

function selectedPresetFormat() {
  const family = selectedPresetFamily();
  const value = byId("model-format").value;
  if (!family || value === "") return null;
  const index = Number(value);
  return Number.isInteger(index) && index >= 0 ? family.formats?.[index] || null : null;
}

function selectedPresetVariant() {
  const format = selectedPresetFormat();
  const value = byId("model-variant").value;
  if (!format || value === "") return null;
  const index = Number(value);
  return Number.isInteger(index) && index >= 0 ? format.variants?.[index] || null : null;
}

function resetSelect(select, placeholder) {
  select.replaceChildren(makeElement("option", "", placeholder));
  select.firstChild.value = "";
  select.value = "";
  select.disabled = true;
}

function setFormatFieldVisible(visible) {
  byId("model-format-label").hidden = !visible;
  byId("model-format").hidden = !visible;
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
  setFormatFieldVisible(false);
  byId("model-hugging-face-id-display").textContent = "—";
}

function renderPresetFormats() {
  const family = selectedPresetFamily();
  const formats = family?.formats || [];
  const formatSelect = byId("model-format");
  formatSelect.replaceChildren(makeElement("option", "", "Choose a format…"));
  formatSelect.firstChild.value = "";
  formats.forEach((format, index) => {
    const option = makeElement("option", "", format.format || `Format ${index + 1}`);
    option.value = String(index);
    formatSelect.append(option);
  });
  const singleFormat = formats.length === 1;
  if (singleFormat) {
    formatSelect.value = "0";
    formatSelect.disabled = true;
  } else {
    formatSelect.disabled = formats.length === 0;
  }
  setFormatFieldVisible(formats.length > 1);
  resetSelect(byId("model-variant"), "Choose a variant…");
  byId("model-hugging-face-id-display").textContent = "—";
  if (singleFormat) renderPresetVariants();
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
  const models = isAdmin()
    ? (state.catalog?.models || []).filter(isActiveModel)
    : state.publicModels;
  for (const model of models) {
    const values = [model.id, model.name].filter(Boolean);
    for (const value of new Set(values)) {
      const option = document.createElement("option");
      option.value = value;
      option.label = modelName(model);
      list.append(option);
    }
  }
}

function renderPublicModels() {
  const models = state.publicModels;
  const list = byId("model-list");
  list.replaceChildren();
  byId("catalog-meta").textContent = `${models.length} available model(s) · /v1/models`;
  byId("removed-model-list").replaceChildren();
  if (!models.length) {
    list.append(makeElement("div", "empty-state", "No locally available models reported by /v1/models."));
    return;
  }
  for (const model of models) {
    const card = makeElement("article", "model-card public-model-card");
    const header = makeElement("div", "model-card-header");
    const identity = makeElement("div");
    identity.append(makeElement("h3", "", modelName(model)));
    identity.append(makeElement("p", "", `Model ID: ${model.id || "—"}`));
    const badges = makeElement("div", "model-badges");
    addBadge(badges, "Available", "success");
    header.append(identity, badges);
    card.append(header, makeCapabilities(model));
    list.append(card);
  }
}

function renderCatalog() {
  if (!isAdmin()) {
    renderPublicModels();
    return;
  }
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
    if (!isActiveModel(model)) addBadge(badges, "Inactive", "warning");
    renderAvailability(badges, model.availability);
    if (model.state) addBadge(badges, formatValue(model.state), "warning");
    header.append(identity, badges);
    card.append(header);
    if (availability.download) card.append(makeDownloadProgress(availability.download));

    const meta = makeElement("div", "model-meta");
    if (model.generationDefaults) meta.append(makeElement("div", "", `Generation: ${formatValue(model.generationDefaults)}`));
    if (model.lora) meta.append(makeElement("div", "", `LoRA: ${formatValue(model.lora)}`));
    card.append(meta, makeCapabilities(model));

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
    addAction(isActiveModel(model) ? "Deactivate" : "Activate", "toggle-active");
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
  byId("edit-model-active").checked = isActiveModel(model);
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
    if (action === "toggle-active") {
      await request(base, {
        method: "PATCH",
        body: JSON.stringify({ active: !isActiveModel(model) }),
      });
    } else if (action === "default") {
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
    let status = `${action} requested`;
    if (action === "default") status = "default updated";
    if (action === "cancel") status = "download cancelled";
    if (action === "toggle-active") {
      status = isActiveModel(model) ? "deactivated" : "activated";
    }
    setStatus(`Model ${status}`);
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
        active: byId("model-active").checked,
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
        active: byId("edit-model-active").checked,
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
byId("log-refresh").addEventListener("click", () => {
  void loadLog(true).then(() => setStatus("")).catch((error) => setStatus(error.message));
});
byId("log-auto-scroll").addEventListener("change", () => {
  if (byId("log-auto-scroll").checked) {
    const log = byId("splash-log");
    log.scrollTop = log.scrollHeight;
  }
});

async function loadVersion() {
  try {
    const data = await request("/api/version");
    byId("app-version").textContent = data?.version ? `v${data.version}` : "Version unavailable";
  } catch {
    byId("app-version").textContent = "Version unavailable";
  }
}

renderMessages();
void loadVersion();
request("/api/auth/me").then(showApp).catch(showLogin);
