// revu web UI. Every string from the repository (paths, code, notes) is
// inserted with textContent, never as HTML: the agent wrote it.

const store = window.sessionStorage;
let token = null;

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
  const t = store.getItem("revu-token");
  if (!t) throw new Error("No session: open the link printed by `revu web`.");
  return t;
}

/** Call the API with the session token. */
async function api(path, options = {}) {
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

/** An element with attributes and children (strings become text nodes). */
function el(tag, attrs = {}, ...children) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined || v === false) continue;
    if (k === "class") e.className = v;
    else e.setAttribute(k, v === true ? "" : v);
  }
  for (const c of children) {
    if (c === null || c === undefined) continue;
    e.append(typeof c === "string" ? document.createTextNode(c) : c);
  }
  return e;
}

const $ = (id) => document.getElementById(id);

function message(text, isError = false) {
  $("view").replaceChildren(el("p", { id: "message", class: isError ? "error" : "" }, text));
}

/** Theme colors become CSS variables (CSSOM, allowed by the CSP). */
function applyTheme(t) {
  if (!t) return;
  const root = document.documentElement.style;
  const set = (name, v) => v && root.setProperty(name, v);
  set("--bg", t.background);
  set("--fg", t.foreground);
  set("--dim", t.gutter);
  set("--line", t.line_highlight || t.selection);
  set("--sel", t.selection);
  if (t.background) {
    const n = parseInt(t.background.slice(1), 16);
    const light = (0.299 * (n >> 16) + 0.587 * ((n >> 8) & 255) + 0.114 * (n & 255)) / 255 > 0.5;
    document.documentElement.classList.toggle("light", light);
    document.documentElement.style.colorScheme = light ? "light" : "dark";
  }
}

const state = { files: [], file: -1, hunk: 0 };

function renderFiles() {
  $("files").replaceChildren(
    ...state.files.map((f, i) =>
      el(
        "button",
        { type: "button", title: f.path, "aria-current": i === state.file ? "true" : "false", "data-i": String(i) },
        el("span", { class: "kind" }, f.kind === "modified" ? "" : f.kind.slice(0, 1).toUpperCase()),
        el("span", { class: "path" }, f.path),
        el("span", { class: "add" }, `+${f.added}`),
        el("span", { class: "del" }, `-${f.removed}`),
      ),
    ),
  );
}

function lineRow(l) {
  const code = el("td", { class: "code" });
  for (const [color, text, changed] of l.spans) {
    const s = el("span", { class: changed ? "changed" : null }, text);
    if (color) s.style.color = color;
    code.append(s);
  }
  const cls = { "+": "add", "-": "del", " ": "ctx", "\\": "nonl" }[l.kind];
  return el(
    "tr",
    { class: cls },
    el("td", { class: "no" }, l.old == null ? "" : String(l.old)),
    el("td", { class: "no" }, l.new == null ? "" : String(l.new)),
    el("td", { class: "sign" }, l.kind === "\\" ? "" : l.kind),
    code,
  );
}

function hunkBlock(h, i) {
  const head = el(
    "div",
    { class: "hunk-head" },
    el("span", { class: "id" }, h.id),
    el("span", { class: "header" }, h.header),
    el("span", { class: "counts" }, el("span", { class: "add" }, `+${h.added}`), " ", el("span", { class: "del" }, `-${h.removed}`)),
  );
  const note = h.note ? el("p", { class: "note" }, el("strong", {}, "Agent: "), h.note) : null;
  const table = el("table", { class: "diff" }, el("tbody", {}, ...h.lines.map(lineRow)));
  return el("section", { class: "hunk", id: `hunk-${i}`, "data-i": String(i) }, head, note, table);
}

async function openFile(i, hunk = 0) {
  if (i < 0 || i >= state.files.length) return;
  state.file = i;
  state.hunk = hunk;
  renderFiles();
  try {
    const f = await api(`files/${i}/hunks`);
    state.hunks = f.hunks;
    const title = el("h2", { class: "file-title" }, f.path, " ", el("span", { class: "dim" }, `(${f.kind})`));
    $("view").replaceChildren(title, ...f.hunks.map(hunkBlock));
    focusHunk(hunk === -1 ? f.hunks.length - 1 : hunk, false);
  } catch (e) {
    message(e.message, true);
  }
}

function focusHunk(i, smooth = true) {
  const n = state.hunks?.length || 0;
  if (!n) return;
  state.hunk = Math.max(0, Math.min(n - 1, i));
  document.querySelectorAll(".hunk").forEach((h) => h.classList.toggle("current", Number(h.dataset.i) === state.hunk));
  $(`hunk-${state.hunk}`)?.scrollIntoView({ block: "start", behavior: smooth ? "smooth" : "auto" });
}

function nextHunk(step) {
  const n = state.hunks?.length || 0;
  const i = state.hunk + step;
  if (i >= 0 && i < n) return focusHunk(i);
  // Past the edge of the file: on to the next or previous file.
  const f = state.file + step;
  if (f >= 0 && f < state.files.length) openFile(f, step > 0 ? 0 : -1);
}

const KEYS = [
  ["Move", [["n N", "next / previous hunk"], ["J K", "next / previous file"], ["g G", "first / last hunk"]]],
  ["Help", [["? F1", "this help"], ["Esc", "close it"]]],
];

function toggleHelp(show) {
  const d = $("help");
  if (!show) return d.close();
  d.replaceChildren(
    el("h2", {}, "Keys"),
    ...KEYS.map(([title, keys]) =>
      el("section", {}, el("h3", {}, title), el("dl", {}, ...keys.flatMap(([k, v]) => [el("dt", {}, k), el("dd", {}, v)]))),
    ),
    el("p", { class: "dim" }, `revu ${state.version || ""} · MIT license`),
  );
  d.showModal();
}

document.addEventListener("keydown", (e) => {
  if (e.ctrlKey || e.metaKey || e.altKey) return;
  if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
  const k = e.key;
  if (k === "?" || k === "F1") toggleHelp(!$("help").open);
  else if (k === "n") nextHunk(1);
  else if (k === "N") nextHunk(-1);
  else if (k === "J") openFile(state.file + 1);
  else if (k === "K") openFile(state.file - 1);
  else if (k === "g") focusHunk(0);
  else if (k === "G") focusHunk(Infinity);
  else return;
  e.preventDefault();
});

document.addEventListener("click", (e) => {
  const b = e.target.closest("#files button");
  if (b) openFile(Number(b.dataset.i));
  const h = e.target.closest(".hunk");
  if (h) focusHunk(Number(h.dataset.i), false);
});

async function start() {
  try {
    token = await login();
    const [review, files] = await Promise.all([api("review"), api("files")]);
    applyTheme(review.theme);
    state.version = review.version;
    $("repo").textContent = review.repo || "";
    const c = review.changes;
    const base = c.base ? ` on ${c.base}` : "";
    $("summary").textContent = `${c.files} file(s), ${c.hunks} hunk(s)${base} · ? for keys`;
    state.files = files.files;
    renderFiles();
    if (state.files.length) openFile(0);
    else message("No changes to review.");
  } catch (e) {
    message(e.message, true);
  }
}

start();
