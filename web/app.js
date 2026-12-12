// revu web UI. Every string from the repository (paths, code, notes, comments)
// is inserted with textContent, never as HTML: the agent wrote it.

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

class ApiError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}

/** Call the API with the session token; `body` is sent as JSON. */
async function api(path, method = "GET", body) {
  const headers = { Authorization: `Bearer ${token}` };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const res = await fetch(`/api/v1/${path}`, {
    method,
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const out = await res.json();
  if (res.status === 401) store.removeItem("revu-token");
  if (!res.ok) throw new ApiError(out.error?.code, out.error?.message || res.statusText);
  return out;
}

/** An element with attributes and children (strings become text nodes). */
function el(tag, attrs = {}, ...children) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined || v === false) continue;
    if (k === "class") e.className = v;
    else if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else e.setAttribute(k, v === true ? "" : v);
  }
  for (const c of children.flat()) {
    if (c === null || c === undefined || c === false) continue;
    e.append(typeof c === "string" ? document.createTextNode(c) : c);
  }
  return e;
}

const $ = (id) => document.getElementById(id);

function toast(text, isError = false) {
  const t = $("toast");
  t.textContent = text;
  t.className = isError ? "show error" : "show";
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => (t.className = ""), isError ? 6000 : 3000);
}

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

// What the page shows: the file list, the open file, the current hunk and a line selection.
const state = { summary: null, file: -1, last: 0, lastHunk: 0, data: null, hunk: 0, sel: null, version: "", split: false, fp: "" };

const MARK = { accepted: "✓", rejected: "✗", improve: "↻", mixed: "◐", pending: "○", accept: "✓", reject: "✗", pending_: "○" };

function setSummary(s) {
  if (!s) return;
  state.summary = s;
  $("counts").replaceChildren(
    el("span", { class: "acc" }, `✓ ${s.accepted}`),
    " ",
    el("span", { class: "rej" }, `✗ ${s.rejected}`),
    " ",
    s.improve ? el("span", { class: "imp", title: "of the rejected: to improve" }, `↻ ${s.improve} `) : "",
    el("span", { class: "dim" }, `○ ${s.pending}`),
  );
  $("undo").disabled = !s.undo;
  renderFiles();
  setButtons();
}

/** Write review works on the files only, and only with something to write. */
function setButtons() {
  const onFiles = state.file >= 0;
  const dirty = !!state.summary?.dirty;
  const w = $("submit");
  w.disabled = !onFiles || !dirty;
  w.title = !onFiles ? "w: back to the files first (f)" : dirty ? "w" : "w: nothing decided since the last review";
  $("back").hidden = onFiles || !state.summary?.files.length;
}

/** Leave the files for another view (a written review, the past reviews). */
function leaveFiles() {
  if (state.file >= 0) [state.last, state.lastHunk] = [state.file, state.hunk];
  state.data = null;
  state.file = -1;
  renderFiles();
  setButtons();
}

/** Back to the files, where they were left. */
function backToFiles() {
  const n = state.summary?.files.length || 0;
  if (!n) return message("No changes to review.");
  const i = Math.min(state.last, n - 1);
  return openFile(i, i === state.last ? state.lastHunk : 0);
}

function renderFiles() {
  const s = state.summary;
  if (!s) return;
  $("files").replaceChildren(
    ...s.files.map((f, i) =>
      el(
        "button",
        { type: "button", title: f.path, "aria-current": i === state.file ? "true" : "false", "data-i": String(i) },
        el("span", { class: `mark ${f.status}` }, MARK[f.status]),
        el("span", { class: "path" }, f.path),
        el("span", { class: "add" }, `+${f.added}`),
        el("span", { class: "del" }, `-${f.removed}`),
      ),
    ),
  );
}

const hunkAt = (i) => state.data?.hunks[i];

function lineDecision(h, li) {
  return h.line_decisions ? h.line_decisions[li] : h.decision;
}

function commentBox(h, c) {
  const range = c.line == null ? "hunk" : c.start != null ? `lines ${c.start + 1}-${c.line + 1}` : null;
  return el(
    "div",
    { class: "comment", "data-line": c.line == null ? "" : String(c.line) },
    range && el("span", { class: "dim" }, `${range}: `),
    el("span", { class: "text" }, c.text),
    el("button", { type: "button", class: "link", title: "Edit", onclick: () => editComment(h, c.line, c.start, c.text) }, "edit"),
  );
}

function lineRow(h, hi, l, li) {
  const code = el("td", { class: "code" });
  for (const [color, text, changed] of l.spans) {
    const s = el("span", { class: changed ? "changed" : null }, text);
    if (color) s.style.color = color;
    code.append(s);
  }
  const cls = { "+": "add", "-": "del", " ": "ctx", "\\": "nonl" }[l.kind];
  const d = l.kind === "+" || l.kind === "-" ? lineDecision(h, li) : null;
  const sel = state.sel && state.sel.hunk === hi && li >= Math.min(state.sel.a, state.sel.b) && li <= Math.max(state.sel.a, state.sel.b);
  return el(
    "tr",
    { class: `${cls}${sel ? " selected" : ""}${h.line_decisions && d ? ` ld-${d}` : ""}`, "data-li": String(li) },
    el("td", { class: "no", title: "Click to select lines (shift-click extends)" }, l.old == null ? "" : String(l.old)),
    el("td", { class: "no", title: "Click to select lines (shift-click extends)" }, l.new == null ? "" : String(l.new)),
    el("td", { class: "sign" }, l.kind === "\\" ? "" : l.kind),
    code,
  );
}

/** One side of a split row: the line number and the code, or empty cells. */
function half(h, hi, li, side) {
  if (li === undefined) return [el("td", { class: "no empty" }), el("td", { class: "code empty" })];
  const l = h.lines[li];
  const row = lineRow(h, hi, l, li);
  const cells = [...row.children];
  const no = cells[side === "old" ? 0 : 1];
  no.dataset.li = String(li);
  const code = cells[3];
  code.dataset.li = String(li);
  const cls = { "+": "add", "-": "del", " ": "ctx", "\\": "nonl" }[l.kind];
  no.classList.add(cls);
  code.classList.add(cls);
  if (row.classList.contains("selected")) code.classList.add("selected");
  for (const c of row.classList) if (c.startsWith("ld-")) code.classList.add(c);
  return [no, code];
}

function splitRow(h, hi, left, right) {
  return el("tr", { class: "split" }, ...half(h, hi, left, "old"), ...half(h, hi, right, "new"));
}

function hunkBlock(h, i) {
  const btn = (label, title, fn, cls = "") => el("button", { type: "button", class: `btn ${cls}`, title, onclick: fn }, label);
  const head = el(
    "div",
    { class: "hunk-head" },
    el("span", { class: `mark ${h.decision}` }, h.decision === "mixed" ? "◐" : MARK[h.decision] || "○"),
    el("span", { class: "id" }, h.id),
    el("span", { class: "header" }, h.header),
    el("span", { class: "counts" }, el("span", { class: "add" }, `+${h.added}`), " ", el("span", { class: "del" }, `-${h.removed}`)),
    btn("Accept", "a", () => decide(i, "accept"), "acc"),
    btn("Reject", "r: reject and discard (reverted on write)", () => decide(i, "reject"), "rej"),
    btn("Improve", "m: reject to improve (kept for the agent, with your note)", () => improve(i), "imp"),
    btn("Reset", "u", () => decide(i, "pending")),
    btn("Comment", "c", () => editComment(h, null, null, hunkComment(h)?.text || "")),
  );
  const note = h.note ? el("p", { class: "note" }, el("strong", {}, "Agent: "), h.note) : null;
  const rows = [];
  const comments = (li) =>
    h.comments.filter((c) => c.line === li).map((c) => el("tr", { class: "comment-row" }, el("td", { colspan: state.split ? "6" : "4" }, commentBox(h, c))));
  if (state.split) {
    // Side by side: a run of removed lines next to the added lines that follow it.
    let li = 0;
    while (li < h.lines.length) {
      const l = h.lines[li];
      if (l.kind === " " || l.kind === "\\") {
        rows.push(splitRow(h, i, li, li));
        rows.push(...comments(li));
        li++;
        continue;
      }
      const dels = [];
      const adds = [];
      while (li < h.lines.length && h.lines[li].kind === "-") dels.push(li++);
      while (li < h.lines.length && h.lines[li].kind === "+") adds.push(li++);
      for (let k = 0; k < Math.max(dels.length, adds.length); k++) {
        rows.push(splitRow(h, i, dels[k], adds[k]));
        rows.push(...[dels[k], adds[k]].filter((x) => x !== undefined).flatMap(comments));
      }
    }
  } else {
    h.lines.forEach((l, li) => {
      rows.push(lineRow(h, i, l, li));
      rows.push(...comments(li));
    });
  }
  const hc = hunkComment(h);
  return el(
    "section",
    { class: `hunk d-${h.decision}${i === state.hunk ? " current" : ""}`, id: `hunk-${i}`, "data-i": String(i) },
    head,
    note,
    hc && commentBox(h, hc),
    el("table", { class: "diff" }, el("tbody", {}, rows)),
  );
}

const hunkComment = (h) => h.comments.find((c) => c.line == null);

// Line buttons: on the line under the mouse (or the selected lines), the actions
// the keys give, for the mouse. `b` turns them off (kept in this browser).
const linebar = el("span", { class: "linebar", role: "toolbar", "aria-label": "Line actions" });

/** The hunk index and line of a diff cell, or null. */
function lineAt(target) {
  const td = target.closest?.("td.code, td.no");
  const hunk = td?.closest(".hunk");
  if (!td || !hunk || td.classList.contains("empty") || td.closest(".comment-row")) return null;
  const li = td.dataset.li ?? td.parentElement.dataset.li;
  return li == null ? null : { hi: Number(hunk.dataset.i), li: Number(li), td };
}

/** The lines the line buttons act on: the selection when the line is in it, else the line. */
function lineRange(hi, li) {
  const sel = state.sel;
  if (sel && sel.hunk === hi) {
    const [a, b] = [Math.min(sel.a, sel.b), Math.max(sel.a, sel.b)];
    if (li >= a && li <= b) return [a, b];
  }
  return [li, li];
}

/** Show the line buttons on line `li` of hunk `hi`, in cell `td`. */
function showLinebar(hi, li, td) {
  const h = hunkAt(hi);
  if (!h || !state.lineButtons) return linebar.remove();
  const [a, b] = lineRange(hi, li);
  const changes = h.lines.slice(a, b + 1).some((l) => l.kind === "+" || l.kind === "-");
  const what = a === b ? "this line" : `lines ${a + 1}-${b + 1}`;
  const act = (fn) => (e) => {
    e.stopPropagation();
    state.sel = { hunk: hi, a, b };
    state.hunk = hi;
    fn();
  };
  const btn = (label, title, cls, fn) => el("button", { type: "button", class: `lb ${cls}`, title, onclick: act(fn) }, label);
  const existing = h.comments.find((c) => c.line === b);
  linebar.replaceChildren(
    ...(changes
      ? [
          btn("✓", `Accept ${what} (a)`, "acc", () => decide(hi, "accept")),
          btn("✗", `Reject ${what}: discard (r)`, "rej", () => decide(hi, "reject")),
          btn("○", `Reset ${what} to pending (u)`, "", () => decide(hi, "pending")),
          // Improve is for the whole hunk: the comment goes on these lines, the decision on the hunk.
          btn("↻", `Improve: comment on ${what} and send the hunk back to the agent to improve (m)`, "imp", () =>
            editComment(h, b, a < b ? a : null, existing?.text || "", "improve"),
          ),
        ]
      : []),
    btn("💬", `${existing ? "Edit the comment on" : "Comment on"} ${what} (c)`, "", () => editComment(h, b, a < b ? a : null, existing?.text || "")),
  );
  if (linebar.parentElement !== td) td.append(linebar);
}

function toggleLineButtons() {
  state.lineButtons = !state.lineButtons;
  localStorage.setItem("revu-linebar", state.lineButtons ? "" : "off");
  if (!state.lineButtons) linebar.remove();
  toast(state.lineButtons ? "Line buttons on (hover a line)." : "Line buttons off (b turns them back on).");
}

function renderFile(scroll = false) {
  const f = state.data;
  if (!f) return;
  const top = $("view").scrollTop;
  const title = el(
    "div",
    { class: "file-title" },
    el("h2", {}, f.path, " ", el("span", { class: "dim" }, `(${f.kind})`)),
    el("button", { type: "button", class: "btn acc", title: "A", onclick: () => decideMany("file", "accept") }, "Accept file"),
    el("button", { type: "button", class: "btn rej", title: "R", onclick: () => decideMany("file", "reject") }, "Reject file"),
    el("button", { type: "button", class: "btn imp", title: "M", onclick: () => decideMany("file", "improve") }, "Improve file"),
    el("button", { type: "button", class: "btn", title: "ctrl-a: pending hunks without a comment", onclick: () => decideMany("rest", "accept") }, "Accept rest"),
  );
  $("view").replaceChildren(title, ...f.hunks.map(hunkBlock));
  if (scroll) focusHunk(state.hunk, false);
  else $("view").scrollTop = top;
  // Keep the line buttons on the selection, where the mouse is.
  const sel = state.sel;
  if (sel) {
    const b = Math.max(sel.a, sel.b);
    const td = $(`hunk-${sel.hunk}`)?.querySelector(`tr[data-li="${b}"] td.code, td.code[data-li="${b}"]`);
    if (td) showLinebar(sel.hunk, b, td);
  }
}

async function openFile(i, hunk = 0) {
  const n = state.summary?.files.length || 0;
  if (i < 0 || i >= n) return;
  state.file = i;
  state.sel = null;
  renderFiles();
  setButtons();
  try {
    state.data = await api(`files/${i}/hunks`);
    state.hunk = hunk === -1 ? state.data.hunks.length - 1 : hunk;
    renderFile(true);
  } catch (e) {
    message(e.message, true);
  }
}

function focusHunk(i, smooth = true) {
  const n = state.data?.hunks.length || 0;
  if (!n) return;
  if (state.hunk !== i) state.sel = null;
  state.hunk = Math.max(0, Math.min(n - 1, i));
  document.querySelectorAll(".hunk").forEach((h) => h.classList.toggle("current", Number(h.dataset.i) === state.hunk));
  $(`hunk-${state.hunk}`)?.scrollIntoView({ block: "start", behavior: smooth ? "smooth" : "auto" });
}

function nextHunk(step) {
  const n = state.data?.hunks.length || 0;
  const i = state.hunk + step;
  if (i >= 0 && i < n) return focusHunk(i);
  const f = state.file + step;
  if (f >= 0 && f < (state.summary?.files.length || 0)) openFile(f, step > 0 ? 0 : -1);
}

/** The next pending hunk after the current one, in this file or the next ones. */
async function nextPending() {
  if (!state.data || !state.summary) return;
  const hs = state.data.hunks;
  for (let i = state.hunk + 1; i < hs.length; i++) if (hs[i].decision === "pending") return focusHunk(i);
  const files = state.summary.files;
  for (let k = 1; k <= files.length; k++) {
    const f = (state.file + k) % files.length;
    if (files[f].pending > 0) {
      if (f === state.file) {
        const i = hs.findIndex((h) => h.decision === "pending");
        if (i >= 0) return focusHunk(i);
      } else {
        await openFile(f);
        const i = state.data.hunks.findIndex((h) => h.decision === "pending");
        return focusHunk(Math.max(0, i), false);
      }
    }
  }
}

/** Apply a change from the server: the file and the counts. */
function update(out, scroll = false) {
  if (out.summary) setSummary(out.summary);
  if (out.hunk && out.file_index === state.file && state.data?.hunks[out.hunk_index]?.id === out.hunk.id) {
    // One hunk changed: redraw only it (a big file would take long to redraw whole).
    const i = out.hunk_index;
    state.data.hunks[i] = out.hunk;
    $(`hunk-${i}`)?.replaceWith(hunkBlock(out.hunk, i));
    return;
  }
  if (out.file && out.file.index === state.file) {
    state.data = out.file;
    renderFile(scroll);
  }
}

// Actions run one after another, each on the state the previous one left: keys
// pressed while a request is on its way move on to the next hunk, not the same one.
let queue = Promise.resolve();

function guarded(fn) {
  queue = queue.then(async () => {
    try {
      await fn();
    } catch (e) {
      if (e.code === "stale") toast(`${e.message} (press L)`, true);
      else toast(e.message, true);
    }
  });
  return queue;
}

/** Decide hunk `i`, or the current hunk when the action runs (null). */
function decide(i, decision) {
  return guarded(async () => {
    if (!state.data) return;
    if (i === null) i = state.hunk;
    const h = hunkAt(i);
    if (!h) return;
    const body = { decision };
    if (state.sel && state.sel.hunk === i) body.lines = [Math.min(state.sel.a, state.sel.b), Math.max(state.sel.a, state.sel.b)];
    const out = await api(`hunks/${h.id}/decision`, "PUT", body);
    state.sel = null;
    state.hunk = i;
    update(out);
    if (decision !== "pending" && !body.lines) await nextPending();
  });
}

function decideMany(scope, decision) {
  return guarded(async () => {
    const out = await api("decisions", "POST", { scope, decision, file: state.file });
    update(out);
    if (!out.file) await openFile(state.file, state.hunk);
    if (out.skipped?.length) toast(`Skipped ${out.skipped.join(", ")}: changed since loaded (press L).`, true);
    else toast(scope === "rest_of_review" ? "Decided the pending hunks without a comment in every file." : "Done.");
  });
}

/** m: reject hunk i (whole) to improve; without a comment on it, ask what to change. */
function improve(i) {
  if (!state.data) return;
  if (i === null) i = state.hunk;
  const h = hunkAt(i);
  if (!h) return;
  state.sel = null;
  if (h.comments.length) return decide(i, "improve");
  editComment(h, null, null, "", "improve");
}

/** Open the comment editor on a hunk (line null), a line or lines start..line. */
function editComment(h, line, start, text, then = null) {
  const i = state.data.hunks.indexOf(h);
  const d = $("editor");
  const where = line == null ? `hunk ${h.id}` : start != null ? `lines ${start + 1}-${line + 1} of ${h.id}` : `line ${line + 1} of ${h.id}`;
  const area = el("textarea", { rows: "5", "aria-label": "Comment" });
  area.value = text || "";
  // `decision` ("reject" or "improve"): also decide the hunk once the comment is saved.
  const save = async (decision) => {
    d.close();
    await guarded(async () => {
      const out = await api(`hunks/${h.id}/comment`, "PUT", { text: area.value, line, start });
      state.sel = null;
      update(out);
      if (decision) decide(i, decision); // queued after this one (awaiting it here would wait forever)
    });
  };
  area.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      save(e.altKey ? "reject" : then);
    }
  });
  d.replaceChildren(
    el("h2", {}, then === "improve" ? `To improve: what should change in ${where}?` : `Comment on ${where}`),
    area,
    el(
      "p",
      { class: "actions" },
      el("span", { class: "dim" }, "Enter saves · Shift-Enter new line · Alt-Enter saves and rejects · empty removes"),
      el("button", { type: "button", class: "btn", onclick: () => d.close() }, "Cancel"),
      el("button", { type: "button", class: "btn rej", title: "reverted on write", onclick: () => save("reject") }, "Save and reject"),
      el("button", { type: "button", class: "btn imp", title: "kept for the agent", onclick: () => save("improve") }, "Save and improve"),
      el("button", { type: "button", class: "btn primary", onclick: () => save(then) }, "Save"),
    ),
  );
  d.showModal();
  area.focus();
}

function editNote() {
  const d = $("editor");
  const area = el("textarea", { rows: "8", "aria-label": "Note for the agent" });
  area.value = state.summary?.note || "";
  const save = async () => {
    d.close();
    await guarded(async () => update(await api("note", "PUT", { text: area.value })));
  };
  d.replaceChildren(
    el("h2", {}, "Overall note for the agent"),
    area,
    el(
      "p",
      { class: "actions" },
      el("button", { type: "button", class: "btn", onclick: () => d.close() }, "Cancel"),
      el("button", { type: "button", class: "btn primary", onclick: save }, "Save"),
    ),
  );
  d.showModal();
  area.focus();
}

function undo() {
  return guarded(async () => {
    const out = await api("undo", "POST", {});
    setSummary(out.summary);
    if (!out.undone) toast("Nothing to undo.");
    await openFile(state.file, state.hunk);
  });
}

function reload() {
  return guarded(async () => {
    const out = await api("reload", "POST", {});
    await resync();
    setSummary(out.summary);
    toast(out.dropped ? `Reloaded: ${out.dropped} decision(s) no longer match the code.` : "Reloaded from disk.");
    await openFile(Math.min(Math.max(state.file, 0), out.summary.files.length - 1), 0);
  });
}

function confirmSubmit() {
  if ($("submit").disabled) return toast($("submit").title.replace(/^w: /, "Write review: "));
  const s = state.summary;
  const d = $("editor");
  const go = async () => {
    d.close();
    await guarded(async () => {
      const out = await api("submit", "POST", {});
      await resync();
      setSummary(out.summary);
      showResult(out.result);
    });
  };
  d.replaceChildren(
    el("h2", {}, "Write the review"),
    el(
      "p",
      {},
      `Accepted hunks are staged, rejected ones are reverted (backed up first, revu undo puts them back), those to improve stay as they are, unstaged, and the review is written for the agent: `,
      el("strong", {}, `✓ ${s.accepted}  ✗ ${s.rejected}${s.improve ? ` (↻ ${s.improve} to improve)` : ""}  ○ ${s.pending}`),
      ".",
    ),
    el(
      "p",
      { class: "actions" },
      el("button", { type: "button", class: "btn", onclick: () => d.close() }, "Cancel"),
      el("button", { type: "button", class: "btn primary", onclick: go }, "Write review"),
    ),
  );
  d.showModal();
}

function showResult(r) {
  const lines = [];
  if (r.base) lines.push(`Reverted ${r.reverted} hunk(s); the reverts are staged as a new change, commit them.`);
  else lines.push(`Staged ${r.staged} hunk(s), reverted ${r.reverted}.`);
  if (r.backup) lines.push(`Original diff saved: ${r.backup}`);
  if (r.undo) lines.push("Changed your mind? revu undo");
  lines.push(`Feedback: ${r.feedback} (review ${r.review})`);
  for (const p of r.unstaged) lines.push(`Warning: ${p} has unstaged changes that were kept.`);
  for (const e of r.errors) lines.push(`Error: ${e}`);
  if (r.failed.length) lines.push("The decisions on those files are kept as a draft.");
  lines.push("Next: in Claude Code run /revu:feedback; with any other agent, ask it to run `revu feedback`.");
  const actions = el("p", { class: "actions start" });
  $("view").replaceChildren(
    el("h2", {}, "Review written"),
    ...lines.map((l) => el("p", { class: l.startsWith("Error") ? "error" : "" }, l)),
    actions,
  );
  if (r.review) {
    api(`reviews/${encodeURIComponent(r.review)}`)
      .then((full) => actions.replaceChildren(copyButton(full.markdown), ...exportButtons(r.review), el("button", { type: "button", class: "btn", onclick: () => showReview(r.review) }, "Show the review")))
      .catch(() => {});
  }
  leaveFiles();
}

/** Copy text to the clipboard (127.0.0.1 counts as a secure page, so the API is there). */
async function copy(text, what = "Report") {
  try {
    await navigator.clipboard.writeText(text);
    toast(`${what} copied: paste it anywhere.`);
  } catch {
    // Fallback: select it in a text box for ctrl-c.
    const area = el("textarea", { rows: "16", "aria-label": what, readonly: true });
    area.value = text;
    const d = $("editor");
    d.replaceChildren(el("h2", {}, `${what}: press ctrl-c (cmd-c)`), area, el("p", { class: "actions" }, el("button", { type: "button", class: "btn", onclick: () => d.close() }, "Close")));
    d.showModal();
    area.select();
  }
}

const copyButton = (text, label = "Copy report") =>
  el("button", { type: "button", class: "btn primary", title: "the review as Markdown, as the agent reads it", onclick: () => copy(text) }, label);

/** Open review `id` exported as JSON or HTML in a new tab (a short-lived link, never the token). */
const exportTab = (id, format) =>
  linkTab(`reviews/${encodeURIComponent(id)}/export`, { format }, `run revu export --format ${format}`);

/** The decisions so far as a page for people, in a new tab. Writes nothing. */
const previewTab = () => linkTab("preview", {}, "or write the review and use Export HTML");

/** Open in a new tab the short-lived link that POST `path` answers. */
async function linkTab(path, body, otherwise) {
  // Open the tab inside the click, before awaiting, so popup blockers allow it.
  const tab = window.open("", "_blank");
  if (!tab) return toast(`Popup blocked: allow popups for this page, ${otherwise}.`, true);
  try {
    const { url } = await api(path, "POST", body);
    tab.opener = null;
    tab.location.href = url;
  } catch (e) {
    tab.close();
    toast(`Failed: ${e.message}`, true);
  }
}

const exportButtons = (id) => [
  el("button", { type: "button", class: "btn", title: "the review as JSON (revu export), in a new tab", onclick: () => exportTab(id, "json") }, "Export JSON"),
  el("button", { type: "button", class: "btn", title: "the review as a standalone HTML page, in a new tab", onclick: () => exportTab(id, "html") }, "Export HTML"),
];

function ago(t) {
  const s = Math.max(0, Date.now() / 1000 - t);
  if (s < 90) return "just now";
  if (s < 5400) return `${Math.round(s / 60)} min ago`;
  if (s < 129600) return `${Math.round(s / 3600)} h ago`;
  return `${Math.round(s / 86400)} days ago`;
}

/** Past reviews, newest first: their state and the agent's replies. */
async function showHistory() {
  await guarded(async () => {
    const { reviews } = await api("reviews");
    leaveFiles();
    const rows = reviews.map((r) =>
      el(
        "tr",
        {},
        el("td", {}, el("button", { type: "button", class: "link", onclick: () => showReview(r.id) }, r.id)),
        el("td", { class: `status ${r.status}` }, r.status),
        el("td", { class: "dim" }, ago(r.created)),
        el("td", {}, `✓ ${r.accepted}  ✗ ${r.rejected}  ○ ${r.pending}`),
        el("td", { class: "dim" }, r.items.length ? `${Object.keys(r.replies).length}/${r.items.length} replied` : ""),
        el("td", { class: "dim" }, r.changed_files?.length ? `${r.changed_files.length} file(s) changed since` : ""),
      ),
    );
    $("view").replaceChildren(
      el("h2", {}, "Reviews"),
      reviews.length ? el("table", { class: "history" }, el("tbody", {}, rows)) : el("p", { class: "dim" }, "No reviews yet."),
    );
  });
}

async function showReview(id) {
  await guarded(async () => {
    const r = await api(`reviews/${encodeURIComponent(id)}`);
    leaveFiles();
    const replies = r.items.map((item, n) =>
      el(
        "li",
        {},
        el("p", { class: "item" }, item),
        r.replies[n + 1] ? el("p", { class: "reply" }, el("strong", {}, "Agent: "), r.replies[n + 1]) : el("p", { class: "dim" }, "No reply yet."),
      ),
    );
    const reopen = async () => {
      await guarded(async () => {
        const out = await api(`reviews/${encodeURIComponent(id)}/reopen`, "POST", {});
        toast(`Review ${out.id} is open again (${out.status}): the agent reads it with revu feedback.`);
        showReview(id); // queued after this one
      });
    };
    // replaceChildren would print null as text: drop the parts that are not there.
    const parts = [
      el(
        "div",
        { class: "file-title" },
        el("h2", {}, `Review ${r.id} `, el("span", { class: "dim" }, `(${r.status}, ${ago(r.created)})`)),
        copyButton(r.markdown),
        ...exportButtons(r.id),
        el("button", { type: "button", class: "btn", onclick: showHistory }, "All reviews"),
        r.status === "done" ? el("button", { type: "button", class: "btn", onclick: reopen }, "Reopen") : null,
      ),
      r.changed_files?.length ? el("p", { class: "dim" }, `Changed since: ${r.changed_files.join(", ")}`) : null,
      r.items.length ? el("h3", {}, "Items and replies") : null,
      r.items.length ? el("ol", { class: "items" }, replies) : null,
      el("h3", {}, "The review as the agent reads it"),
      el("pre", { class: "markdown" }, r.markdown),
    ];
    $("view").replaceChildren(...parts.filter(Boolean));
  });
}

/** The next color theme (for this server run; set `theme` in the config to keep one). */
function cycleTheme() {
  return guarded(async () => {
    const t = await api("theme", "POST", {});
    applyTheme(t);
    toast(`Theme: ${t.name}`);
    if (state.file >= 0) await openFile(state.file, state.hunk);
  });
}

/** Notice the agent's edits while the page is open, like revu --watch. */
async function watch() {
  const banner = $("changed");
  const text = banner.textContent;
  let fails = 0;
  for (;;) {
    try {
      const r = await api(state.fp ? `events?since=${encodeURIComponent(state.fp)}` : "events");
      if (fails) {
        // Back after a network drop (a laptop that slept): hide the warning.
        banner.textContent = text;
        banner.hidden = !r.changed;
        fails = 0;
      }
      if (r.changed) banner.hidden = false;
      state.fp = r.fingerprint;
    } catch (e) {
      if (e instanceof ApiError && e.code === "no_token") {
        banner.hidden = false;
        banner.textContent = "This page's session ended (revu web restarted?): open the new link.";
        return;
      }
      // Not reachable: say so, and keep trying (slower and slower, up to 30 s).
      fails++;
      banner.hidden = false;
      banner.textContent = "The revu server is not reachable. If it stopped, run revu web again (your draft is kept).";
      await new Promise((ok) => setTimeout(ok, Math.min(30000, 1000 * 2 ** fails)));
    }
  }
}

async function resync() {
  $("changed").hidden = true;
  try {
    state.fp = (await api("events")).fingerprint;
  } catch {}
}

const KEYS = [
  ["Move", [["n N", "next / previous hunk"], ["J K", "next / previous file"], ["g G", "first / last hunk"], [">", "next pending hunk"]]],
  [
    "Decide",
    [
      ["a r", "accept / reject the hunk (or the selected lines); reject discards it"],
      ["m", "reject to improve: kept for the agent, asks what to change"],
      ["u", "reset to pending"],
      ["A R M", "accept / reject / improve the whole file"],
      ["ctrl-a ctrl-r", "accept / reject the rest of the file"],
      ["z", "undo"],
      ["click a line number", "select lines; shift-click extends"],
      ["Esc", "clear the selection"],
    ],
  ],
  ["Comment", [["c", "comment on the hunk or the selected lines"], ["C", "overall note for the agent"]]],
  ["Mouse", [["hover a line", "✓ ✗ ○ ↻ 💬: accept, reject, reset, improve (comment + hunk back to the agent), comment"], ["drag line numbers", "select lines"], ["b", "line buttons on / off"]]],
  ["View", [["f Esc", "back to the files"], ["p", "preview: accepted, changes requested, undecided (new tab, writes nothing)"], ["s", "side by side / unified"], ["t", "next color theme"], ["i", "past reviews, replies, Copy report, Export"]]],
  ["Review", [["w", "write the review (apply and hand it to the agent; on the files, once something changed)"], ["L", "reload from disk, keeping decisions"]]],
  ["Help", [["? F1", "this help"]]],
];

function toggleHelp(show) {
  const d = $("help");
  if (!show) return d.close();
  d.replaceChildren(
    el("h2", {}, "Keys"),
    el(
      "dl",
      {},
      KEYS.flatMap(([title, keys]) => [el("dt", { class: "group" }, title), el("dd", {}), ...keys.flatMap(([k, v]) => [el("dt", {}, k), el("dd", {}, v)])]),
    ),
    el("p", { class: "dim" }, `revu ${state.version} · MIT license`),
  );
  d.showModal();
}

function commentKey() {
  const h = hunkAt(state.hunk);
  if (!h) return;
  if (state.sel && state.sel.hunk === state.hunk) {
    const [a, b] = [Math.min(state.sel.a, state.sel.b), Math.max(state.sel.a, state.sel.b)];
    const existing = h.comments.find((c) => c.line === b);
    return editComment(h, b, a < b ? a : null, existing?.text || "");
  }
  editComment(h, null, null, hunkComment(h)?.text || "");
}

document.addEventListener("keydown", (e) => {
  if (document.querySelector("dialog[open]")) return;
  if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
  if (e.metaKey || e.altKey) return;
  const k = e.key;
  if (e.ctrlKey) {
    if (k === "a" && state.data) decideMany("rest", "accept");
    else if (k === "r" && state.data) decideMany("rest", "reject");
    else return;
    e.preventDefault();
    return;
  }
  if (k === "?" || k === "F1") toggleHelp(true);
  else if (k === "n") nextHunk(1);
  else if (k === "N") nextHunk(-1);
  else if (k === "J") openFile(state.file + 1);
  else if (k === "K") openFile(state.file - 1);
  else if (k === "g") focusHunk(0);
  else if (k === "G") focusHunk(Infinity);
  else if (k === ">") guarded(nextPending);
  else if (k === "a" && state.data) decide(null, "accept");
  else if (k === "r" && state.data) decide(null, "reject");
  else if (k === "m" && state.data) improve(null);
  else if (k === "u" && state.data) decide(null, "pending");
  else if (k === "A" && state.data) decideMany("file", "accept");
  else if (k === "R" && state.data) decideMany("file", "reject");
  else if (k === "M" && state.data) decideMany("file", "improve");
  else if (k === "c" && state.data) commentKey();
  else if (k === "C") editNote();
  else if (k === "z") undo();
  else if (k === "L") reload();
  else if (k === "w") confirmSubmit();
  else if (k === "s" && state.data) {
    state.split = !state.split;
    store.setItem("revu-split", state.split ? "1" : "");
    renderFile();
  } else if (k === "i") showHistory();
  else if (k === "t") cycleTheme();
  else if (k === "b") toggleLineButtons();
  else if (k === "Escape" && state.sel) {
    state.sel = null;
    renderFile();
  } else if ((k === "f" || k === "Escape") && state.file < 0) backToFiles();
  else if (k === "p") previewTab();
  else return;
  e.preventDefault();
});

document.addEventListener("mouseover", (e) => {
  if (!state.lineButtons || e.target.closest(".linebar")) return;
  const at = lineAt(e.target);
  if (at) showLinebar(at.hi, at.li, at.td.classList.contains("code") ? at.td : at.td.parentElement.querySelector("td.code"));
});

// Drag over line numbers to select lines (a click selects one, as before).
let drag = null;
document.addEventListener("mousedown", (e) => {
  const at = e.button === 0 && e.target.closest("td.no") ? lineAt(e.target) : null;
  drag = at && !e.shiftKey ? at : null;
  if (drag) e.preventDefault(); // no text selection while dragging
});
document.addEventListener("mouseup", (e) => {
  const from = drag;
  drag = null;
  const at = from && lineAt(e.target);
  if (!at || at.hi !== from.hi || at.li === from.li) return; // a click: the click handler selects
  state.sel = { hunk: from.hi, a: from.li, b: at.li };
  state.hunk = from.hi;
  renderFile();
});

document.addEventListener("click", (e) => {
  if (e.target.closest(".linebar")) return;
  const b = e.target.closest("#files button");
  if (b) return openFile(Number(b.dataset.i));
  const no = e.target.closest("td.no");
  const hunk = e.target.closest(".hunk");
  if (no && hunk) {
    const hi = Number(hunk.dataset.i);
    const li = Number(no.dataset.li ?? no.parentElement.dataset.li);
    if (e.shiftKey && state.sel && state.sel.hunk === hi) state.sel.b = li;
    else state.sel = { hunk: hi, a: li, b: li };
    state.hunk = hi;
    return renderFile();
  }
  if (hunk && !e.target.closest("button")) focusHunk(Number(hunk.dataset.i), false);
});

async function start() {
  $("undo").addEventListener("click", undo);
  $("note").addEventListener("click", editNote);
  $("reload").addEventListener("click", reload);
  $("submit").addEventListener("click", confirmSubmit);
  $("back").addEventListener("click", backToFiles);
  $("preview").addEventListener("click", previewTab);
  $("helpbtn").addEventListener("click", () => toggleHelp(true));
  $("history").addEventListener("click", showHistory);
  $("changed").addEventListener("click", reload);
  state.split = !!store.getItem("revu-split");
  state.lineButtons = localStorage.getItem("revu-linebar") !== "off";
  try {
    token = await login();
    const review = await api("review");
    applyTheme(review.theme);
    state.version = review.version;
    $("repo").textContent = review.repo || "";
    const base = review.changes.base ? `on ${review.changes.base}` : "";
    $("summary").textContent = base;
    setSummary(review.session);
    const r = review.restored;
    if (r && (r.decisions || r.comments)) {
      const dropped = r.dropped ? `, ${r.dropped} no longer match the code` : "";
      toast(`Resumed your draft: ${r.decisions} decision(s), ${r.comments} comment(s)${dropped}.`);
    } else if (review.pre_accepted) toast(`${review.pre_accepted} file(s) accepted in advance by .revu.toml.`);
    else if (review.notice) toast(review.notice);
    if (review.session.files.length) openFile(0);
    else message("No changes to review.");
    await resync();
    watch();
  } catch (e) {
    message(e.message, true);
  }
}

start();
