const byId = (id) => document.getElementById(id);
const state = { user: null, messages: [] };

async function request(path, options = {}) {
  const response = await fetch(path, {
    credentials: "same-origin",
    ...options,
    headers: { "Content-Type": "application/json", ...options.headers },
  });
  if (!response.ok) {
    let message = `Request failed (${response.status})`;
    try {
      const data = await response.json();
      message = data.error?.message || message;
    } catch {
      // Keep the status-based message when the response is not JSON.
    }
    throw new Error(message);
  }
  return response.status === 204 ? null : response.json();
}

function setStatus(message) {
  byId("status").textContent = message;
}

function showLogin() {
  state.user = null;
  byId("login-section").hidden = false;
  byId("app-section").hidden = true;
}

async function showApp(user) {
  state.user = user;
  byId("login-section").hidden = true;
  byId("app-section").hidden = false;
  byId("current-user").textContent = user.name;
  byId("admin-tab").hidden = !user.roles.includes("admin");
  showView("chat");
  if (user.roles.includes("admin")) await loadAdmin();
}

function showView(view) {
  byId("chat-view").hidden = view !== "chat";
  byId("admin-view").hidden = view !== "admin";
}

function renderMessages() {
  const container = byId("messages");
  container.replaceChildren();
  for (const message of state.messages) {
    const item = document.createElement("div");
    item.className = `message ${message.role}`;
    const role = document.createElement("strong");
    role.textContent = message.role;
    const content = document.createElement("p");
    content.textContent = message.content;
    item.append(role, content);
    container.append(item);
  }
}

function renderList(id, items, label) {
  const list = byId(id);
  list.replaceChildren();
  for (const item of items) {
    const entry = document.createElement("li");
    entry.textContent = `${label(item)} (${item.roles.join(", ")})`;
    list.append(entry);
  }
}

async function loadAdmin() {
  const [users, keys] = await Promise.all([
    request("/api/admin/users"),
    request("/api/admin/api-keys"),
  ]);
  renderList("users-list", users, (user) => user.username);
  renderList("api-keys-list", keys, (key) => key.name);
}

function selectedRoles(name) {
  return [...document.querySelectorAll(`input[name="${name}"]:checked`)]
    .map((input) => input.value);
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
    await showApp(user);
    setStatus("");
  } catch (error) {
    setStatus(error.message);
  }
});

byId("logout-button").addEventListener("click", async () => {
  try {
    await request("/api/auth/logout", { method: "POST" });
    showLogin();
    setStatus("");
  } catch (error) {
    setStatus(error.message);
  }
});

byId("chat-tab").addEventListener("click", () => showView("chat"));
byId("admin-tab").addEventListener("click", async () => {
  showView("admin");
  try {
    await loadAdmin();
  } catch (error) {
    setStatus(error.message);
  }
});

byId("chat-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const prompt = byId("chat-prompt").value;
  if (!prompt) return;
  const model = byId("chat-model").value;
  const messages = [...state.messages, { role: "user", content: prompt }];
  const payload = { messages };
  if (model) payload.model = model;
  state.messages = messages;
  renderMessages();
  setStatus("Waiting for Splash…");
  try {
    const data = await request("/api/chat", {
      method: "POST",
      body: JSON.stringify(payload),
    });
    const content = data.choices?.[0]?.message?.content || "No response";
    state.messages = [...messages, { role: "assistant", content }];
    renderMessages();
    byId("chat-prompt").value = "";
    setStatus("");
  } catch (error) {
    setStatus(error.message);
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
    const display = byId("new-key");
    display.hidden = false;
    display.textContent = `API key (copy now): ${key.key}`;
    setStatus("API key created");
  } catch (error) {
    setStatus(error.message);
  }
});

request("/api/auth/me")
  .then(showApp)
  .catch(showLogin);
