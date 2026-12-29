// Draws a run, or a workflow file, as a graph and keeps it current.
//
// The server decides where every job goes, from the jobs and their
// dependencies alone; a refresh here only repaints states. Text from the
// forge reaches the page as text, never as markup.

const $ = (id) => document.getElementById(id);
const SVG = "http://www.w3.org/2000/svg";
const NODE = { width: 216, height: 60, plate: 34 };
const ZOOM = { least: 0.12, most: 2.5, whole: 0.5, readable: 0.8, step: 1.3 };
const EVERY = { going: 5000, over: 60000, most: 120000, estimate: 30000 };
const GROUPS = ["passed", "skipped"];
const CLICK_SLOP = 5;

const STATES = {
  success: { word: "Passed", mark: "M4 9.5l3.2 3.2L14 5.5" },
  failure: { word: "Failed", mark: "M5 5l8 8M13 5l-8 8" },
  running: { word: "Running", mark: "M6 4.5l7 4.5-7 4.5z" },
  waiting: { word: "Waiting", mark: "M9 3.5a5.5 5.5 0 1 0 .01 0M9 6v3l2 1.4" },
  blocked: { word: "Blocked", mark: "M6.5 5v8M11.5 5v8" },
  cancelled: { word: "Cancelled", mark: "M4.5 9h9" },
  skipped: { word: "Skipped", mark: "M4.5 5l4 4-4 4M9.5 5l4 4-4 4" },
  unknown: { word: "State unknown", mark: "M6.5 7a2.5 2.5 0 1 1 2.5 2.5V11M9 13.6v.1" },
  absent: { word: "Not listed", mark: "M8.9 9h.2" },
};

const view = { x: 0, y: 0, k: 1 };
const now = {
  shown: null, // { kind: "run" | "preview", query, ... } being shown
  reply: null, // the last answer for it
  shape: "",
  nodes: new Map(), // key -> { node, el, index }
  edges: [], // { edge, el }
  picked: null,
  reach: "both",
  log: null, // { key, text, note, error }
  target: {}, // the commit the side lists
  commit: null,
  timer: 0,
  wait: EVERY.going,
  turn: 0,
  folded: [], // the groups drawn as one job each
  pointed: null, // the job under the mouse
  pointing: 0,
  estimate: undefined, // when the run will likely end; null if nothing says
  estimated: 0, // when that was last asked
  opening: null, // how the next graph drawn is placed: "open" or "start"
};

// ------------------------------------------------------------- small helpers

function make(tag, attributes = {}, ...children) {
  const el = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) {
    if (name.startsWith("on")) el.addEventListener(name.slice(2), value);
    else if (value !== null && value !== undefined && value !== false) el.setAttribute(name, value === true ? "" : value);
  }
  el.append(...children.filter((c) => c !== null && c !== undefined));
  return el;
}

function draw(tag, attributes = {}, ...children) {
  const el = document.createElementNS(SVG, tag);
  for (const [name, value] of Object.entries(attributes)) el.setAttribute(name, value);
  el.append(...children);
  return el;
}

const stateOf = (state) => (state && STATES[state] ? state : state ? "unknown" : "absent");

function icon(state) {
  const name = stateOf(state);
  return draw("svg", { class: `icon ${name}`, viewBox: "0 0 18 18", "aria-hidden": "true" },
    draw("rect", { width: 18, height: 18, rx: 4 }), draw("path", { d: STATES[name].mark }));
}

function duration(seconds) {
  if (seconds === null || seconds === undefined || seconds < 0) return "";
  const s = Math.round(seconds);
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`;
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
}

function took(job) {
  if (job.duration_seconds !== undefined) return duration(job.duration_seconds);
  if (job.state === "running" && job.started_at) return duration((Date.now() - Date.parse(job.started_at)) / 1000);
  return "";
}

function when(time) {
  const at = new Date(time);
  return Number.isNaN(at.getTime()) ? "" : at.toLocaleString([], { dateStyle: "medium", timeStyle: "short" });
}

/** A link to the forge; anything but a web address is left out. */
function outside(url, text) {
  if (!/^https?:\/\//i.test(url ?? "")) return null;
  return make("a", { href: url, target: "_blank", rel: "noopener noreferrer" }, text);
}

async function ask(path, query = {}) {
  let reply;
  try {
    reply = await fetch(`/api/${path}?${new URLSearchParams(query)}`, { headers: { accept: "application/json" } });
  } catch {
    throw new Error("gitforge-mcp isn't running any more. Start `gitforge-mcp ui` again and open its new link.");
  }
  if (reply.status === 403) throw new Error("This page's session has ended. Open the link `gitforge-mcp ui` printed when it last started.");
  const body = await reply.json();
  if (!reply.ok) throw new Error(body.error);
  return body;
}

// -------------------------------------------------------------- pan and zoom

const canvas = $("graph");

function apply() {
  $("view").setAttribute("transform", `translate(${view.x} ${view.y}) scale(${view.k})`);
}

function zoomAt(x, y, factor) {
  const k = Math.min(ZOOM.most, Math.max(Math.min(ZOOM.least, view.k), view.k * factor));
  view.x = x - ((x - view.x) * k) / view.k;
  view.y = y - ((y - view.y) * k) / view.k;
  view.k = k;
  apply();
}

function zoomMiddle(factor) {
  const { width, height } = canvas.getBoundingClientRect();
  zoomAt(width / 2, height / 2, factor);
}

function fitted() {
  const { width, height } = canvas.getBoundingClientRect();
  const graph = now.reply.graph;
  const margin = Math.min(40, width * 0.05);
  return Math.min((width - 2 * margin) / Math.max(graph.width, 1), (height - 2 * margin) / Math.max(graph.height, 1));
}

/** The part of the graph's space the job's panel leaves free. */
function room() {
  const box = canvas.getBoundingClientRect();
  const panel = $("panel").getBoundingClientRect();
  const covered = panel.width && panel.left < box.right ? box.bottom - panel.top : 0;
  const free = box.height - Math.max(covered, 0);
  return { width: box.width, height: free > NODE.height ? free : box.height };
}

function centre(x, y) {
  const { width, height } = room();
  view.x = width / 2 - x * view.k;
  view.y = height / 2 - y * view.k;
  apply();
}

function fitGraph() {
  if (!now.reply) return;
  view.k = Math.min(fitted(), 1.2);
  centre(now.reply.graph.width / 2, now.reply.graph.height / 2);
}

/** The whole graph if its labels aren't too small; if not, `jobs`, or the first of them. */
function showJobs(jobs) {
  if (fitted() >= ZOOM.whole) return fitGraph();
  const { graph } = now.reply;
  const { width, height } = canvas.getBoundingClientRect();
  const margin = Math.min(24, width * 0.05);
  const spread = (list) => {
    const [xs, ys] = [list.map((n) => n.at.x), list.map((n) => n.at.y)];
    const [left, top] = [Math.min(...xs), Math.min(...ys)];
    return { left, top, wide: Math.max(...xs) + NODE.width - left, tall: Math.max(...ys) + NODE.height - top };
  };
  const scale = (box) => Math.min((width - 2 * margin) / box.wide, (height - 2 * margin) / box.tall);
  let box = spread(jobs);
  if (scale(box) < ZOOM.readable) box = spread(jobs[0].at.x === 0 ? jobs.filter((n) => n.at.x === 0) : jobs.slice(0, 1));
  view.k = Math.min(1, Math.max(ZOOM.readable, scale(box)));
  // Centred, but with no more empty space beside the graph than needed.
  const place = (from, size, whole, room) => {
    const middle = room / 2 - (from + size / 2) * view.k;
    const last = room - margin - whole * view.k;
    if (last > margin) return (room - whole * view.k) / 2;
    if (size * view.k > room - 2 * margin) return margin - from * view.k;
    return Math.min(margin, Math.max(last, middle));
  };
  view.x = place(box.left, box.wide, graph.width, width);
  view.y = place(box.top, box.tall, graph.height, height);
  apply();
}

/** The view a graph starts from: its first jobs. */
function startView() {
  if (now.reply?.graph.nodes.length) showJobs(now.reply.graph.nodes.filter((n) => n.at.x === 0));
}

/** The view a graph opens with: what is running, or else its first jobs. */
function reset() {
  const running = now.reply?.graph.nodes.filter((n) => n.state === "running") ?? [];
  if (running.length) showJobs(running);
  else startView();
}

/** Shows a job whole, moving only if it isn't; `readable` also zooms in. */
function reveal(node, readable = true) {
  const { width, height } = room();
  const left = view.x + node.at.x * view.k;
  const top = view.y + node.at.y * view.k;
  const inside = left >= 0 && top >= 0 && left + NODE.width * view.k <= width && top + NODE.height * view.k <= height;
  if (readable && view.k < ZOOM.readable * 0.7) view.k = 1;
  else if (inside) return;
  centre(node.at.x + NODE.width / 2, node.at.y + NODE.height / 2);
}

const fingers = new Map();
let press = null;

canvas.addEventListener("wheel", (event) => {
  event.preventDefault();
  const box = canvas.getBoundingClientRect();
  const lines = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? box.height : 1;
  const amount = Math.max(-240, Math.min(240, event.deltaY * lines));
  zoomAt(event.clientX - box.left, event.clientY - box.top, Math.exp(-amount * (event.ctrlKey ? 0.01 : 0.002)));
}, { passive: false });

canvas.addEventListener("pointerdown", (event) => {
  if (event.button !== 0) return;
  fingers.set(event.pointerId, { x: event.clientX, y: event.clientY });
  press = fingers.size === 1 ? { x: event.clientX, y: event.clientY, moved: false, on: event.target.closest(".node") } : null;
});

canvas.addEventListener("pointermove", (event) => {
  const before = fingers.get(event.pointerId);
  if (!before) return;
  const at = { x: event.clientX, y: event.clientY };
  if (fingers.size === 2) {
    const other = [...fingers].find(([id]) => id !== event.pointerId)[1];
    const box = canvas.getBoundingClientRect();
    const spread = (a) => Math.hypot(a.x - other.x, a.y - other.y);
    view.x += (at.x - before.x) / 2;
    view.y += (at.y - before.y) / 2;
    zoomAt((at.x + other.x) / 2 - box.left, (at.y + other.y) / 2 - box.top, spread(at) / Math.max(spread(before), 1));
  } else {
    if (press && !press.moved) {
      if (Math.hypot(at.x - press.x, at.y - press.y) < CLICK_SLOP) return;
      press.moved = true;
      canvas.setPointerCapture(event.pointerId);
      canvas.classList.add("dragging");
    }
    view.x += at.x - before.x;
    view.y += at.y - before.y;
    apply();
  }
  fingers.set(event.pointerId, at);
});

function lift(event) {
  if (!fingers.delete(event.pointerId)) return;
  canvas.classList.remove("dragging");
  if (event.type === "pointerup" && press && !press.moved) pick(press.on ? press.on.dataset.key : null);
  press = null;
}
canvas.addEventListener("pointerup", lift);
canvas.addEventListener("pointercancel", lift);

/** Shows what the job under the mouse waits for and what waits for it, after a moment so that passing over one doesn't flash. */
function point(key) {
  clearTimeout(now.pointing);
  now.pointing = setTimeout(() => {
    if (now.pointed === key || !now.reply) return;
    now.pointed = key;
    mark();
  }, 80);
}
canvas.addEventListener("pointerover", (event) => {
  if (event.pointerType === "mouse" && !fingers.size) point(event.target.closest(".node")?.dataset.key ?? null);
});
canvas.addEventListener("pointerleave", () => point(null));

// ----------------------------------------------------------------- the graph

const pen = document.createElement("canvas").getContext("2d");

/** A name on at most two lines; a longer one loses its middle. */
function lines(name, room) {
  pen.font = `13.5px ${getComputedStyle(document.body).fontFamily}`;
  const fits = (text) => pen.measureText(text).width <= room;
  const split = (text) => {
    let first = "";
    let rest = text;
    while (rest) {
      const word = /^\s*\S+/.exec(rest)?.[0] ?? rest;
      if (!fits(first + word)) break;
      first += word;
      rest = rest.slice(word.length);
    }
    if (!first) {
      while (rest && fits(first + rest[0])) [first, rest] = [first + rest[0], rest.slice(1)];
    }
    return [first, rest.trim()];
  };
  let [first, rest] = split(name);
  if (!rest) return [first];
  if (fits(rest)) return [first, rest];
  for (let cut = 1; cut < name.length; cut += 1) {
    const keep = name.length - cut;
    const short = `${name.slice(0, Math.ceil(keep / 2))}…${name.slice(name.length - Math.floor(keep / 2))}`;
    [first, rest] = split(short);
    if (fits(rest)) return [first, rest];
  }
  return [first];
}

function path(points) {
  let d = `M${points[0].x} ${points[0].y}`;
  for (let n = 1; n < points.length; n += 1) {
    const [a, b] = [points[n - 1], points[n]];
    const bend = (a.x + b.x) / 2;
    d += a.y === b.y ? `H${b.x}` : `C${bend} ${a.y} ${bend} ${b.y} ${b.x} ${b.y}`;
  }
  return d;
}

function word(node) {
  if (node.state) return STATES[stateOf(node.state)].word;
  return now.reply.preview ? "Declared" : now.finished ? "Never listed" : "Not listed yet";
}

function how(node) {
  if (node.members) return "Choose to show them";
  const time = took(node);
  return time ? `${word(node)}, ${time}` : word(node);
}

function build(graph) {
  const nodes = $("nodes");
  const edges = $("edges");
  nodes.replaceChildren();
  edges.replaceChildren();
  now.nodes.clear();
  now.edges = graph.edges.map((edge) => {
    const el = draw("path", { d: path(edge.points) });
    edges.append(el);
    return { edge, el };
  });
  graph.nodes.forEach((node, index) => {
    const el = draw("g", { transform: `translate(${node.at.x} ${node.at.y})`, role: "button", tabindex: index ? -1 : 0 });
    el.dataset.key = node.key;
    const text = lines(node.name, NODE.width - NODE.plate - 18);
    const top = text.length === 1 ? 26 : 19;
    // A group looks like a stack of jobs.
    if (node.members) el.append(...[8, 4].map((n) => draw("rect", { class: "box", x: n, y: n, width: NODE.width - 2 * n, height: NODE.height, rx: 5 })));
    el.append(
      draw("rect", { class: "box", width: NODE.width, height: NODE.height, rx: 5 }),
      draw("path", { class: "plate", d: `M5 0H${NODE.plate}V${NODE.height}H5a5 5 0 0 1-5-5V5a5 5 0 0 1 5-5z` }),
      draw("path", { class: "mark", transform: `translate(${NODE.plate / 2 - 9} ${NODE.height / 2 - 9})` }),
      ...text.map((line, n) => {
        const t = draw("text", { x: NODE.plate + 10, y: top + n * 16 });
        t.textContent = line;
        return t;
      }),
      draw("text", { class: "how", x: NODE.plate + 10, y: top + (text.length - 1) * 16 + 17 }),
      draw("title"),
    );
    nodes.append(el);
    now.nodes.set(node.key, { node, el, index });
  });
}

function paint(graph) {
  graph.nodes.forEach((node) => {
    const held = now.nodes.get(node.key);
    held.node = node;
    held.el.querySelector(".mark").setAttribute("d", STATES[stateOf(node.state)].mark);
    held.el.querySelector(".how").textContent = how(node);
    held.el.querySelector("title").textContent = [node.name, how(node), node.note, ...(node.members ?? [])].filter(Boolean).join("\n");
    held.el.setAttribute("aria-label", `${node.name}: ${how(node)}`);
  });
  graph.edges.forEach((edge, n) => { now.edges[n].edge = edge; });
  mark();
}

/** The jobs reached from `start` along the edges, in one direction. */
function reached(start, from, to) {
  const next = new Map();
  for (const { edge } of now.edges) {
    if (!next.has(edge[from])) next.set(edge[from], []);
    next.get(edge[from]).push(edge[to]);
  }
  const seen = new Set([start]);
  const left = [start];
  while (left.length) {
    for (const n of next.get(left.pop()) ?? []) {
      if (!seen.has(n)) {
        seen.add(n);
        left.push(n);
      }
    }
  }
  return seen;
}

/** Sets every class that says what is picked, found or done. */
function mark() {
  // A job pointed at shows what it is tied to; then the chosen one does again.
  const pointed = now.nodes.get(now.pointed);
  const held = pointed ?? now.nodes.get(now.picked);
  const reach = pointed ? "both" : now.reach;
  const up = held && reach !== "down" && reach !== "none" ? reached(held.index, "to", "from") : new Set();
  const down = held && reach !== "up" && reach !== "none" ? reached(held.index, "from", "to") : new Set();
  const wanted = $("search").value.trim().toLowerCase();
  const found = [];
  for (const [key, { node, el, index }] of now.nodes) {
    const hit = wanted && [node.name, ...(node.members ?? [])].some((name) => name.toLowerCase().includes(wanted));
    if (hit) found.push(key);
    el.setAttribute("class", ["node", stateOf(node.state), key === now.picked && "picked",
      (up.has(index) || down.has(index)) && "related", hit && "found", node.members && "group"].filter(Boolean).join(" "));
    if (node.members) el.setAttribute("aria-expanded", "false");
    else el.setAttribute("aria-pressed", key === now.picked);
  }
  const states = now.reply.graph.nodes.map((n) => n.state);
  for (const { edge, el } of now.edges) {
    const both = (set) => set.has(edge.from) && set.has(edge.to);
    const before = states[edge.from];
    el.setAttribute("class", ["edge",
      before === "success" ? "done" : before === "failure" || before === "cancelled" ? "broken" : "ahead",
      edge.implied && "implied",
      held && !pointed && (edge.from === held.index || edge.to === held.index) && "near",
      (both(up) || both(down)) && "related"].filter(Boolean).join(" "));
  }
  canvas.classList.toggle("focused", Boolean(held) && reach !== "none");
  canvas.classList.toggle("searching", Boolean(wanted) && !held);
  now.found = found;
  $("matches").textContent = wanted ? `${found.length} of ${now.nodes.size}` : "";
}

function countEdges() {
  const all = now.reply.graph.edges.length;
  const said = now.reply.graph.edges.filter((e) => !e.implied).length;
  const on = $("all-edges").checked;
  canvas.classList.toggle("all-edges", on);
  $("edge-count").textContent = all ? `${on ? all : said} of ${all} shown`
    : now.reply.graph.dependencies === "unknown" ? "No dependencies known" : "";
}

canvas.addEventListener("keydown", (event) => {
  const el = event.target.closest?.(".node");
  if (!el) return;
  const { node, index } = now.nodes.get(el.dataset.key);
  if (event.key === "Enter" || event.key === " ") {
    event.preventDefault();
    pick(node.key);
    return;
  }
  const all = now.reply.graph.nodes;
  const beside = (from, to) => now.reply.graph.edges.filter((e) => e[from] === index).map((e) => all[e[to]]);
  const nearest = (list) => list.sort((a, b) => Math.abs(a.at.y - node.at.y) - Math.abs(b.at.y - node.at.y))[0];
  const column = (side) => nearest(all.filter((n) => n.at.x === node.at.x && Math.sign(n.at.y - node.at.y) === side));
  const next = {
    ArrowRight: () => nearest(beside("from", "to")),
    ArrowLeft: () => nearest(beside("to", "from")),
    ArrowDown: () => column(1),
    ArrowUp: () => column(-1),
  }[event.key];
  if (!next) return;
  event.preventDefault();
  const to = next();
  if (to) focusNode(to.key);
});

function focusNode(key) {
  for (const { el } of now.nodes.values()) el.setAttribute("tabindex", -1);
  const { node, el } = now.nodes.get(key);
  el.setAttribute("tabindex", 0);
  reveal(node);
  el.focus({ preventScroll: true });
}

// ----------------------------------------------------------- the job's panel

function pick(key) {
  if (key && now.nodes.get(key).node.members) return regroup(now.folded.filter((g) => `group:${g}` !== key));
  now.picked = key;
  if (now.log?.key !== key) now.log = null;
  remember();
  mark();
  panel();
  if (key) reveal(now.nodes.get(key).node, false);
}

function jobList(title, list) {
  if (!list.length) return [];
  return [make("h3", {}, title), make("ul", { class: "jobs" }, ...list.map((n) => make("li", {},
    make("button", { type: "button", onclick: () => pick(n.key) }, n.name))))];
}

function panel() {
  const el = $("panel");
  const held = now.picked ? now.nodes.get(now.picked) : null;
  el.hidden = !held;
  if (!held) {
    el.classList.remove("tall");
    return;
  }
  const { node, index } = held;
  const { nodes, edges } = now.reply.graph;
  const waits = edges.filter((e) => e.to === index).map((e) => nodes[e.from]);
  const waiting = edges.filter((e) => e.from === index).map((e) => nodes[e.to]);
  const scrolled = el.dataset.key === node.key ? el.scrollTop : 0;
  const atEnd = el.dataset.key === node.key && el.scrollTop + el.clientHeight >= el.scrollHeight - 30;
  const reach = (name, text) => make("button", { type: "button", "aria-pressed": String(now.reach === name),
    onclick: () => { now.reach = name; mark(); panel(); } }, text);
  el.dataset.key = node.key;
  el.replaceChildren(
    make("header", {}, icon(node.state), make("h2", {}, node.name),
      make("button", { type: "button", onclick: () => pick(null) }, "Close")),
    make("p", {}, how(node) + (node.optional ? ". It doesn't decide the result." : "")),
    ...[node.note, node.started_at && `Started ${when(node.started_at)}`].filter(Boolean).map((t) => make("p", { class: "quiet" }, t)),
    make("h3", {}, "Highlight"),
    make("div", { class: "row", role: "group", "aria-label": "Highlight" }, reach("up", "Upstream"), reach("down", "Downstream"),
      reach("both", "Both"), reach("none", "Nothing")),
    ...(node.needs_known ? jobList("Waits for", waits) : []),
    ...jobList("Holds up", waiting),
    ...(node.steps.length ? [make("h3", {}, "Steps"), make("ul", { class: "steps" }, ...node.steps.map((s) =>
      make("li", {}, icon(s.state), make("span", {}, s.name), make("span", { class: "quiet" }, duration(s.duration_seconds)))))] : []),
    ...logPart(node),
  );
  el.scrollTop = atEnd && now.log ? el.scrollHeight : scrolled;
}

function logPart(node) {
  if (now.reply.preview || !node.state) return [];
  const link = outside(node.url ?? now.reply.run.url, "Open on the forge");
  const parts = [make("h3", {}, "Log")];
  if (!now.reply.logs) parts.push(make("p", { class: "quiet" }, "Logs for this run can't be read here."));
  else {
    parts.push(make("div", { class: "row" }, make("button", { type: "button", id: "show-log", onclick: () => readLog(node.key) },
      now.log ? "Read again" : "Show log")));
  }
  if (now.log) {
    if (now.log.note) parts.push(make("p", { class: "quiet" }, now.log.note));
    if (now.log.text) parts.push(make("pre", { id: "log" }, now.log.text));
  }
  if (link) parts.push(make("p", { class: "row" }, link));
  return parts;
}

async function readLog(key) {
  const shown = now.shown;
  const first = now.log?.key !== key;
  if (first) {
    now.log = { key, note: "Reading the log" };
    panel();
  }
  let log;
  try {
    const { log: found } = await ask("log", { ...shown.query, job: key });
    log = { key, text: found.text, note: !found.text ? "The log is empty." : found.truncated || found.partial_fetch
      ? `The last ${found.lines_returned} lines.` : "" };
  } catch (error) {
    log = { key, note: `The log can't be shown: ${error.message}`, text: first ? "" : now.log?.text };
  }
  if (now.shown !== shown || now.picked !== key) return;
  now.log = log;
  $("panel").classList.add("tall");
  panel();
  if (first) $("panel").scrollTop = $("log") ? $("panel").scrollHeight : 0;
}

// ------------------------------------------------------- runs, files, header

const sameQuery = (a, b) => JSON.stringify(a) === JSON.stringify(b);

function choice(state, name, more, query, kind) {
  const on = now.shown?.kind === kind && sameQuery(now.shown.query, query);
  return make("li", {}, make("button", { type: "button", "aria-current": String(on),
    onclick: () => { closeSide(); show(kind, query); } },
  state === undefined ? make("span") : icon(state), make("span", { class: "name" }, name), make("span", { class: "more" }, more)));
}

const text = (query) => Object.fromEntries(Object.entries(query).map(([k, v]) => [k, String(v)]));

/** How a run went, without the count of runs, which is always one. */
const summary = (run) => run.summary?.replace(/^1 run, /, "");

function runChoice(run, name) {
  return choice(run.state, name, summary(run) ?? [when(run.started_at), duration(run.duration_seconds)].filter(Boolean).join(", "), text(run.id), "run");
}

function side() {
  const commit = now.commit;
  if (!commit) return;
  $("commit").textContent = commit.sha ? `${commit.label} (${commit.sha.slice(0, 10)})` : commit.label;
  $("notes").replaceChildren(...commit.notes.map((n) => make("p", {}, n)));
  const none = (why) => make("li", { class: "none" }, why);
  $("runs").replaceChildren(...(commit.runs.length ? commit.runs.map((r) => runChoice(r, `${r.workflow} on ${r.event || "status"}`))
    : [none("This commit has no runs yet. Its workflow files are below.")]));
  $("files-section").hidden = false;
  $("files-note").textContent = commit.previews ? "Drawn as declared. Nothing in them has run."
    : "Previews need GitHub, Gitea or Forgejo workflow files.";
  $("files").replaceChildren(...(commit.workflows.length
    ? commit.workflows.map((p) => choice(undefined, p.split("/").pop(), "", { sha: commit.sha, workflow: p }, "preview"))
    : commit.previews ? [none("This commit has no workflow files.")] : []));
}

async function recent() {
  const shown = now.shown;
  const section = $("recent-section");
  if (shown.kind !== "run" || !shown.query.run) {
    section.hidden = true;
    return;
  }
  try {
    const found = await ask("recent", shown.query);
    if (now.shown !== shown) return;
    section.hidden = false;
    $("recent-note").textContent = `The latest ${found.of}`;
    $("recent").replaceChildren(...found.runs.map((r) => runChoice(r, r.title || `Run ${r.number}`)));
  } catch {
    section.hidden = true;
  }
}

function heading() {
  const { run, preview } = now.reply;
  if (preview) {
    $("run-title").textContent = `Preview of ${preview.name ?? preview.path}`;
    $("run-line").textContent = `${preview.path} at ${preview.sha.slice(0, 10)}. Nothing here has run.`;
  } else {
    $("run-title").textContent = run.title || run.workflow;
    const link = outside(run.url, run.external ? "open" : `run ${run.number}`);
    $("run-line").replaceChildren(`${STATES[stateOf(run.state)].word}, ${summary(run) ?? "no jobs"}. ${run.workflow} on ${run.ref || run.sha.slice(0, 10)}, `,
      link ?? `run ${run.number}`);
  }
  timing();
  document.title = `${preview ? "Preview" : STATES[stateOf(run.state)].word}: ${preview ? preview.path.split("/").pop() : run.workflow}`;
}

/** How long the run took; or, while it goes, how long it has gone and when it will likely end. */
function timing() {
  const { run, preview, finished } = now.reply;
  $("run-time").textContent = preview ? "" : finished
    ? (run.duration_seconds === undefined ? "" : `Took ${duration(run.duration_seconds)}.`)
    : run.started_at ? `${duration((Date.now() - Date.parse(run.started_at)) / 1000)} so far. ${expected()}` : "Not started yet.";
}

function expected() {
  if (now.estimate === undefined) return "";
  const pass = now.estimate?.pass;
  if (!pass) return "No estimate of the finish: too few past runs to compare with.";
  const clock = (time) => new Date(time).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  const minutes = Math.round((Date.parse(pass.likely_at) - Date.now()) / 60000);
  if (minutes >= 1) return `Likely to finish in about ${minutes < 60 ? `${minutes} min` : duration(minutes * 60)}, around ${clock(pass.likely_at)}, or ${clock(pass.latest_at)} if slow.`;
  if (Date.now() < Date.parse(pass.latest_at)) return `Likely to finish any time now, or by ${clock(pass.latest_at)} if slow.`;
  return `Longer than 9 in 10 passing runs, which took up to ${duration(pass.p90_seconds)}.`;
}

/** Asks again when the run will end, without holding up the graph. */
async function estimate(shown) {
  if (now.finished || shown.kind !== "run" || Date.now() - now.estimated < EVERY.estimate) return;
  now.estimated = Date.now();
  try {
    const reply = await ask("estimate", shown.query);
    if (now.shown !== shown) return;
    now.estimate = reply.estimate;
    timing();
  } catch { /* the elapsed time still shows, and it is asked again */ }
}

function notices() {
  const { graph } = now.reply;
  const all = [...graph.notices];
  if (graph.dependencies === "unknown" && !all.length) all.push("Nothing says what these jobs wait for.");
  const el = $("notices");
  const before = el.dataset.said;
  el.dataset.said = all.join("\n");
  el.hidden = !all.length;
  el.querySelector("summary").textContent = all.length === 1 ? "Something is missing" : `${all.length} things are missing`;
  el.querySelector("ul").replaceChildren(...all.map((n) => make("li", {}, n)));
  if (all.length && before !== el.dataset.said) el.open = canvas.clientWidth > 700;
}

// ------------------------------------------------------------ keeping current

function shapeOf(graph) {
  return JSON.stringify([graph.nodes.map((n) => [n.key, n.name, n.at]), graph.edges.map((e) => [e.from, e.to, e.implied, e.points])]);
}

function take(reply, fresh) {
  const opening = fresh ? "open" : now.opening;
  const steady = opening ? null : anchor(reply.graph);
  now.reply = reply;
  now.finished = reply.finished;
  now.opening = null;
  const shape = shapeOf(reply.graph);
  const redrawn = opening || shape !== now.shape;
  if (redrawn) {
    build(reply.graph);
    now.shape = shape;
    if (now.picked && !now.nodes.has(now.picked)) now.picked = null;
  }
  paint(reply.graph);
  countEdges();
  heading();
  notices();
  $("group").disabled = Boolean(reply.preview);
  $("empty").hidden = reply.graph.nodes.length > 0;
  $("empty").textContent = "The forge lists no jobs for this run yet.";
  if (opening === "start") startView();
  else if (opening) reset();
  else if (redrawn && steady) hold(steady);
  else if (redrawn) reset(); // nothing that was on screen is left
  // A selection in the log is lost if the panel is redrawn under it.
  if (opening || !$("panel").contains(document.getSelection()?.anchorNode ?? null) || document.getSelection().isCollapsed) keepFocus(panel);
  if (opening && now.picked) reveal(now.nodes.get(now.picked).node, fresh);
}

/** A job on screen that is also in `next`, to stay where it is when the jobs move: the chosen one, or else a running one, or else the one nearest the middle. */
function anchor(next) {
  const stay = new Set(next.nodes.map((n) => n.key));
  const { width, height } = room();
  const off = (n) => {
    const x = view.x + (n.at.x + NODE.width / 2) * view.k;
    const y = view.y + (n.at.y + NODE.height / 2) * view.k;
    const outside = x < 0 || y < 0 || x > width || y > height;
    return outside ? Infinity : Math.hypot(x - width / 2, y - height / 2);
  };
  const rank = (n) => (n.key === now.picked ? 0 : n.state === "running" ? 1 : 2);
  const seen = [...now.nodes.values()].map((h) => h.node).filter((n) => stay.has(n.key) && off(n) < Infinity);
  return seen.sort((a, b) => rank(a) - rank(b) || off(a) - off(b))[0] ?? null;
}

function hold(before) {
  const { at } = now.nodes.get(before.key).node;
  view.x += (before.at.x - at.x) * view.k;
  view.y += (before.at.y - at.y) * view.k;
  apply();
}

/** Redraws the panel without losing the button that has the focus. */
function keepFocus(redraw) {
  const buttons = () => [...$("panel").querySelectorAll("button, a")];
  const at = buttons().indexOf(document.activeElement);
  redraw();
  if (at >= 0) buttons()[at]?.focus({ preventScroll: true });
}

function fail(error, blank) {
  if (blank) {
    now.reply = null;
    $("nodes").replaceChildren();
    $("edges").replaceChildren();
    $("panel").hidden = true;
    $("notices").hidden = true;
    $("run-title").textContent = "Nothing to draw";
    $("run-line").textContent = "";
    $("run-time").textContent = "";
    $("edge-count").textContent = "";
    $("empty").hidden = false;
    $("empty").textContent = error.message;
  } else {
    $("stale").hidden = false;
    $("stale").textContent = `Not refreshed since ${new Date(now.read).toLocaleTimeString()}: ${error.message}`;
  }
}

async function show(kind, query, picked = null) {
  now.shown = { kind, query };
  now.picked = picked;
  now.log = null;
  now.wait = EVERY.going;
  now.shape = "";
  now.pointed = null;
  now.estimate = undefined;
  now.estimated = 0;
  $("stale").hidden = true;
  $("run-title").textContent = "Loading";
  $("run-line").textContent = "";
  $("run-time").textContent = "";
  remember();
  side();
  await refresh(true);
  recent();
}

/** Asks for each group's jobs as one. A job being looked at stays itself. */
function grouping() {
  if (!now.folded.length) return {};
  const group = now.folded.join();
  return now.picked ? { group, keep: now.picked } : { group };
}

/** The switch is on while either group is folded, and half on for one. */
function fold(groups) {
  now.folded = groups;
  $("group").checked = groups.length > 0;
  $("group").indeterminate = groups.length === 1;
}

/** Folds these groups, and shows the jobs of the others. */
function regroup(groups) {
  fold(groups);
  now.opening = groups.length === GROUPS.length ? "open" : "start";
  remember();
  refresh();
}

/** Reads what is shown again. A newer call makes an older one's answer moot. */
async function refresh(fresh = false) {
  clearTimeout(now.timer);
  now.turn += 1;
  const { turn, shown } = now;
  if (!shown) return;
  let over = false;
  try {
    const reply = shown.kind === "run" ? await ask("graph", { ...shown.query, ...grouping() }) : await ask("preview", shown.query);
    if (turn !== now.turn) return;
    now.read = Date.now();
    $("stale").hidden = true;
    take(reply, fresh || !now.reply);
    over = reply.finished;
    estimate(shown);
    now.wait = over ? EVERY.over : EVERY.going;
    const held = now.picked && now.nodes.get(now.picked);
    if (!fresh && held && now.log && held.node.state === "running") readLog(now.picked);
    if (!fresh) await list(turn);
  } catch (error) {
    if (turn !== now.turn) return;
    fail(error, fresh || !now.reply);
    now.wait = Math.min(now.wait * 2, EVERY.most);
  }
  if (turn === now.turn) now.timer = setTimeout(tick, now.wait);
}

/** Reads the commit's runs again, quietly. */
async function list(turn) {
  const commit = await ask("commit", now.target);
  if (turn !== now.turn) return;
  now.commit = commit;
  side();
}

function tick() {
  if (document.hidden) return; // `visibilitychange` picks it up again
  refresh();
}
document.addEventListener("visibilitychange", () => { if (!document.hidden) refresh(); });

/** Lists a commit's runs and shows the one that matters most. */
async function look(target, wanted) {
  try {
    // Keep user info and private query parameters out of requests and history.
    if (target.run && !/^\d+$/.test(target.run)) {
      const url = new URL(target.run);
      if (!["http:", "https:"].includes(url.protocol) || url.username || url.password || url.searchParams.has("by_index")) {
        throw new Error("Enter a run number or a direct run URL without credentials.");
      }
      target.run = url.origin + url.pathname;
    }
    now.target = target;
    now.commit = await ask("commit", target);
  } catch (error) {
    now.commit = null;
    now.shown = null;
    now.turn += 1;
    for (const id of ["commit", "notes", "runs", "files"]) $(id).replaceChildren();
    $("recent-section").hidden = true;
    fail(error, true);
    return;
  }
  side();
  if (wanted) return show(wanted.kind, wanted.query, wanted.picked);
  const { runs, workflows, sha } = now.commit;
  const first = runs.find((r) => r.state === "failure") ?? runs.find((r) => r.state === "running") ?? runs[0];
  if (first) return show("run", text(first.id));
  if (workflows.length) return show("preview", { sha, workflow: workflows[0] });
  now.shown = null;
  fail(new Error([...now.commit.notes, "This commit has no runs and no workflow files to draw. Look up another branch, commit or run above."].join(" ")), true);
}

// --------------------------------------------------------- the page's address

function remember() {
  const parts = new URLSearchParams({ show: now.shown?.kind ?? "", ...now.shown?.query });
  for (const [name, value] of Object.entries(now.target)) parts.set(`at-${name}`, value);
  if (now.picked) parts.set("job", now.picked);
  if (now.folded.length) parts.set("group", now.folded.join());
  history.replaceState(null, "", `#${parts}`);
}

function recall() {
  const parts = Object.fromEntries(new URLSearchParams(location.hash.slice(1)));
  const { show: kind, job, group, ...rest } = parts;
  fold(GROUPS.filter((g) => group?.split(",").includes(g)));
  const target = {};
  const query = {};
  for (const [name, value] of Object.entries(rest)) (name.startsWith("at-") ? target : query)[name.replace(/^at-/, "")] = value;
  const wanted = (kind === "run" || kind === "preview") && Object.keys(query).length ? { kind, query, picked: job ?? null } : null;
  return { target, wanted };
}

// ------------------------------------------------------------------- controls

function closeSide() {
  $("side").classList.remove("open");
  $("open-side").setAttribute("aria-expanded", "false");
}
$("open-side").addEventListener("click", () => {
  const open = $("side").classList.toggle("open");
  $("open-side").setAttribute("aria-expanded", String(open));
});
$("find").addEventListener("submit", (event) => {
  event.preventDefault();
  const value = $("find-value").value.trim();
  closeSide();
  if (value) look({ [$("find-kind").value]: value });
});
$("find-head").addEventListener("click", () => { closeSide(); look({}); });
$("zoom-in").addEventListener("click", () => zoomMiddle(ZOOM.step));
$("zoom-out").addEventListener("click", () => zoomMiddle(1 / ZOOM.step));
$("fit").addEventListener("click", fitGraph);
$("reset").addEventListener("click", reset);
$("group").addEventListener("change", (event) => regroup(event.target.checked ? GROUPS : []));
$("all-edges").addEventListener("change", () => { if (now.reply) countEdges(); });

let at = -1;
$("search").addEventListener("input", () => {
  at = -1;
  if (!now.reply) return;
  if (now.picked) pick(null);
  mark();
});
$("search").addEventListener("keydown", (event) => {
  if (event.key === "Escape") {
    event.target.value = "";
    if (now.reply) mark();
  }
  if (event.key !== "Enter" || !now.found?.length) return;
  at = (at + (event.shiftKey ? -1 : 1) + now.found.length) % now.found.length;
  reveal(now.nodes.get(now.found[at]).node);
  $("matches").textContent = `${at + 1} of ${now.found.length}`;
});

document.addEventListener("keydown", (event) => {
  if (event.target.closest?.("input, select") || event.ctrlKey || event.metaKey || event.altKey) return;
  const act = {
    "+": () => zoomMiddle(ZOOM.step),
    "=": () => zoomMiddle(ZOOM.step),
    "-": () => zoomMiddle(1 / ZOOM.step),
    f: fitGraph,
    0: reset,
    "/": () => $("search").focus(),
    Escape: () => { closeSide(); if (now.picked) pick(null); },
  }[event.key];
  if (!act) return;
  event.preventDefault();
  act();
});

// Running jobs' times move on between reads.
setInterval(() => {
  if (document.hidden || !now.reply) return;
  for (const { node, el } of now.nodes.values()) {
    if (node.state === "running") el.querySelector(".how").textContent = how(node);
  }
  timing();
}, 1000);

async function start() {
  try {
    const found = await ask("context");
    $("repo").textContent = found.repository;
    $("repo").title = `${found.forge} at ${found.host}`;
    $("find-value").placeholder = found.default_branch;
    $("find-head").hidden = !found.has_checkout;
  } catch (error) {
    fail(error, true);
    return;
  }
  const { target, wanted } = recall();
  await look(target, wanted);
}
start();
