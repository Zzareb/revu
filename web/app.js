// revu web UI. Every string from the repository (paths, code, notes) is
// inserted with textContent, never as HTML: the agent wrote it.

const store = window.sessionStorage;

/** Swap the single-use launch code in the URL fragment for the session token. */
async function login() {
  const params = new URLSearchParams(location.hash.slice(1));
  const code = params.get("code");
  if (code) {
    history.replaceState(null, "", location.pathname);
    const res = await fetch("/api/v1/session", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ code }),
    });
    const body = await res.json();
    if (!res.ok) throw new Error(body.error?.message || "could not sign in");
    store.setItem("revu-token", body.token);
  }
  const token = store.getItem("revu-token");
  if (!token) throw new Error("No session: open the link printed by `revu web`.");
  return token;
}

let token = null;

/** Call the API with the session token. */
export async function api(path, options = {}) {
  const headers = { Authorization: `Bearer ${token}`, ...(options.headers || {}) };
  if (options.body !== undefined) headers["Content-Type"] = "application/json";
  const res = await fetch(`/api/v1/${path}`, {
    ...options,
    headers,
    body: options.body === undefined ? undefined : JSON.stringify(options.body),
  });
  const body = await res.json();
  if (res.status === 401) store.removeItem("revu-token");
  if (!res.ok) throw new Error(body.error?.message || res.statusText);
  return body;
}

/** An element with text content and attributes. */
export function el(tag, attrs = {}, ...children) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === "class") e.className = v;
    else e.setAttribute(k, v);
  }
  for (const c of children) e.append(typeof c === "string" ? document.createTextNode(c) : c);
  return e;
}

function message(text, isError = false) {
  const m = el("p", { id: "message", class: isError ? "error" : "" }, text);
  document.getElementById("view").replaceChildren(m);
}

async function start() {
  try {
    token = await login();
    const [review, files] = await Promise.all([api("review"), api("files")]);
    document.getElementById("repo").textContent = review.repo || "";
    const c = review.changes;
    const base = c.base ? ` on ${c.base}` : "";
    document.getElementById("summary").textContent = `${c.files} file(s), ${c.hunks} hunk(s)${base}`;
    const nav = document.getElementById("files");
    nav.replaceChildren(
      ...files.files.map((f) =>
        el(
          "button",
          { type: "button", title: f.path },
          el("span", { class: "path" }, f.path),
          el("span", { class: "add" }, `+${f.added}`),
          el("span", { class: "del" }, `-${f.removed}`),
        ),
      ),
    );
    message(files.files.length ? "Pick a file." : "No changes to review.");
  } catch (e) {
    message(e.message, true);
  }
}

start();
