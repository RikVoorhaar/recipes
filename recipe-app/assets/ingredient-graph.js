// Ingredient co-occurrence graph: a small force layout in SVG, no libraries.
const data = JSON.parse(document.querySelector("#graph-data").textContent);
const svg = document.querySelector("#ingredient-graph");
const info = document.querySelector(".graph-info");
const legend = document.querySelector(".graph-legend");
const minShared = document.querySelector("#graph-min-shared");
const minSharedOutput = document.querySelector('output[for="graph-min-shared"]');
const hideCommon = document.querySelector("#graph-hide-common");
const NS = "http://www.w3.org/2000/svg";

// Category colours come from the --color-cat-* tokens in site.css.
const rootStyle = getComputedStyle(document.documentElement);
const colors = new Map();
function colorOf(category) {
  if (!colors.has(category)) {
    const value = rootStyle.getPropertyValue(`--color-cat-${category}`).trim();
    colors.set(category, value || rootStyle.getPropertyValue("--color-cat-uncategorized").trim());
  }
  return colors.get(category);
}
// "Everyday staples": ingredients used in at least a fifth of all recipes.
const COMMON_SHARE = 0.2;

const nodes = data.nodes.map((node, index) => ({
  ...node, index, uses: node.recipes.length, x: 0, y: 0, vx: 0, vy: 0,
  common: node.recipes.length >= Math.max(3, data.recipeCount * COMMON_SHARE),
}));
const allLinks = data.links.map(([a, b, shared]) => ({ a: nodes[a], b: nodes[b], shared }));
const radius = (node) => 4 + 2.4 * Math.sqrt(node.uses);

// Seed positions on a spiral so the first frames are calm.
nodes.forEach((node, i) => {
  const angle = i * 2.399963, r = 12 * Math.sqrt(i + 1);
  node.x = Math.cos(angle) * r;
  node.y = Math.sin(angle) * r;
});

let visibleNodes = [];
let visibleLinks = [];
let neighbours = new Map();
let selected = null;
let legendFocus = null;
let alpha = 1;
const view = { x: 0, y: 0, k: 1 };

const root = document.createElementNS(NS, "g");
const linkLayer = document.createElementNS(NS, "g");
const nodeLayer = document.createElementNS(NS, "g");
root.append(linkLayer, nodeLayer);
svg.append(root);

// Label the busiest nodes by default; the rest show on hover.
let labelUses = 3;

function rebuild() {
  const min = Number(minShared.value);
  minSharedOutput.textContent = min;
  const allowed = new Set(nodes.filter((n) => !(hideCommon.checked && n.common)));
  visibleLinks = allLinks.filter((l) => l.shared >= min && allowed.has(l.a) && allowed.has(l.b));
  const linked = new Set(visibleLinks.flatMap((l) => [l.a, l.b]));
  visibleNodes = nodes.filter((n) => linked.has(n));
  labelUses = visibleNodes.length > 60 ? 3 : 2;
  neighbours = new Map(visibleNodes.map((n) => [n, []]));
  for (const link of visibleLinks) {
    neighbours.get(link.a).push([link.b, link.shared]);
    neighbours.get(link.b).push([link.a, link.shared]);
  }
  for (const list of neighbours.values()) list.sort((p, q) => q[1] - p[1]);
  if (selected && !linked.has(selected)) selected = null;

  linkLayer.replaceChildren(...visibleLinks.map((link) => {
    const line = document.createElementNS(NS, "line");
    line.setAttribute("class", "graph-link");
    line.setAttribute("stroke-width", String(0.6 + 0.9 * Math.sqrt(link.shared)));
    link.el = line;
    return line;
  }));
  nodeLayer.replaceChildren(...visibleNodes.map((node) => {
    const g = document.createElementNS(NS, "g");
    g.setAttribute("class", "graph-node");
    g.setAttribute("tabindex", "0");
    g.setAttribute("role", "button");
    g.setAttribute("aria-label", `${node.name}, ${node.uses} recipes`);
    const circle = document.createElementNS(NS, "circle");
    circle.setAttribute("r", radius(node));
    circle.setAttribute("fill", colorOf(node.category));
    const label = document.createElementNS(NS, "text");
    label.textContent = node.name;
    label.setAttribute("dy", String(-radius(node) - 3));
    g.append(circle, label);
    g.addEventListener("pointerenter", () => { if (!dragging) show(node); });
    g.addEventListener("pointerleave", () => { if (!dragging) show(selected); });
    g.addEventListener("focus", () => select(node));
    g.addEventListener("pointerdown", (event) => startDrag(event, node));
    node.el = g;
    return g;
  }));
  buildLegend();
  alpha = Math.max(alpha, 0.6);
  show(selected);
  settle(160);
}

function buildLegend() {
  const present = new Set(visibleNodes.map((n) => n.category));
  legend.replaceChildren(...data.categories.filter((c) => present.has(c.key)).map((category) => {
    const item = document.createElement("li");
    const button = document.createElement("button");
    button.type = "button";
    button.className = "legend-item";
    button.setAttribute("aria-pressed", String(legendFocus === category.key));
    button.innerHTML = `<span class="swatch" style="background:${colorOf(category.key)}"></span>`;
    button.append(category.label);
    button.addEventListener("click", () => {
      legendFocus = legendFocus === category.key ? null : category.key;
      buildLegend();
      highlight(selected);
    });
    item.append(button);
    return item;
  }));
}

// --- simulation --------------------------------------------------------------
function tick() {
  const n = visibleNodes.length;
  for (let i = 0; i < n; i++) {
    const a = visibleNodes[i];
    for (let j = i + 1; j < n; j++) {
      const b = visibleNodes[j];
      let dx = b.x - a.x, dy = b.y - a.y;
      let d2 = dx * dx + dy * dy || 0.01;
      const min = radius(a) + radius(b) + 6;
      const push = (2600 / d2) * alpha + (d2 < min * min ? (min - Math.sqrt(d2)) * 0.25 : 0);
      const d = Math.sqrt(d2);
      dx /= d; dy /= d;
      a.vx -= dx * push; a.vy -= dy * push;
      b.vx += dx * push; b.vy += dy * push;
    }
  }
  for (const link of visibleLinks) {
    const { a, b, shared } = link;
    const dx = b.x - a.x, dy = b.y - a.y;
    const d = Math.sqrt(dx * dx + dy * dy) || 0.01;
    const rest = 70 + 110 / Math.sqrt(shared);
    const pull = ((d - rest) / d) * 0.02 * Math.min(shared, 4) * alpha;
    a.vx += dx * pull; a.vy += dy * pull;
    b.vx -= dx * pull; b.vy -= dy * pull;
  }
  for (const node of visibleNodes) {
    node.vx -= node.x * 0.004 * alpha;
    node.vy -= node.y * 0.004 * alpha;
    if (node.fixed) { node.vx = node.vy = 0; continue; }
    node.vx *= 0.6; node.vy *= 0.6;
    node.x += node.vx; node.y += node.vy;
  }
  alpha = Math.max(alpha * 0.985, 0.02);
}

function draw() {
  root.setAttribute("transform", `translate(${view.x},${view.y}) scale(${view.k})`);
  for (const link of visibleLinks) {
    link.el.setAttribute("x1", link.a.x); link.el.setAttribute("y1", link.a.y);
    link.el.setAttribute("x2", link.b.x); link.el.setAttribute("y2", link.b.y);
  }
  for (const node of visibleNodes) node.el.setAttribute("transform", `translate(${node.x},${node.y})`);
}

function frame() {
  if (alpha > 0.021 || dragging) { tick(); draw(); }
  requestAnimationFrame(frame);
}

// Scale and centre the view so every visible node fits in the stage.
function fit() {
  const box = svg.getBoundingClientRect();
  if (!visibleNodes.length || !box.width) return;
  let [x0, y0, x1, y1] = [Infinity, Infinity, -Infinity, -Infinity];
  for (const n of visibleNodes) {
    const r = radius(n) + 16;
    x0 = Math.min(x0, n.x - r); x1 = Math.max(x1, n.x + r);
    y0 = Math.min(y0, n.y - r); y1 = Math.max(y1, n.y + r);
  }
  view.k = Math.min(2, (box.width - 24) / (x1 - x0), (box.height - 24) / (y1 - y0));
  view.x = box.width / 2 - ((x0 + x1) / 2) * view.k;
  view.y = box.height / 2 - ((y0 + y1) / 2) * view.k;
}

// Run the layout ahead of painting, then frame it.
function settle(steps) {
  for (let i = 0; i < steps; i++) tick();
  fit();
  draw();
}

// --- highlighting and info panel ----------------------------------------------
function highlight(node) {
  const near = node ? new Set([node, ...neighbours.get(node).map(([other]) => other)]) : null;
  for (const n of visibleNodes) {
    const dim = (near && !near.has(n)) || (!near && legendFocus && n.category !== legendFocus);
    n.el.classList.toggle("is-dim", Boolean(dim));
    n.el.classList.toggle("is-active", n === node);
    n.el.classList.toggle("show-label", Boolean(near?.has(n)) || (!near && n.uses >= labelUses));
  }
  for (const l of visibleLinks) {
    const on = node && (l.a === node || l.b === node);
    l.el.classList.toggle("is-active", Boolean(on));
    l.el.classList.toggle("is-dim", Boolean(node && !on) || Boolean(!node && legendFocus && (l.a.category !== legendFocus || l.b.category !== legendFocus)));
  }
}

function escapeHtml(text) {
  return text.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
}

function show(node) {
  highlight(node);
  if (!node) {
    info.innerHTML = `<p class="quiet">Hover or tap an ingredient to see what it is used with. Drag to move, scroll or pinch to zoom.</p><p class="quiet">${visibleNodes.length} ingredients, ${visibleLinks.length} links.</p>`;
    return;
  }
  const category = data.categories.find((c) => c.key === node.category)?.label ?? "";
  const with_ = neighbours.get(node).slice(0, 8)
    .map(([other, shared]) => `<li><button type="button" data-node="${other.index}"><span class="swatch" style="background:${colorOf(other.category)}"></span>${escapeHtml(other.name)}</button> <span class="quiet">${shared}</span></li>`).join("");
  const recipes = node.recipes.map(([slug, title]) => `<li><a href="/recipes/${encodeURIComponent(slug)}">${escapeHtml(title)}</a></li>`).join("");
  info.innerHTML = `<h2>${escapeHtml(node.name)}</h2><p class="quiet">${escapeHtml(category)} · ${node.uses} recipe${node.uses === 1 ? "" : "s"}</p>${with_ ? `<h3>Shares recipes with</h3><ul class="graph-neighbours">${with_}</ul>` : ""}<h3>Recipes</h3><ul class="ingredient-recipes">${recipes}</ul>`;
  for (const button of info.querySelectorAll("[data-node]")) {
    button.addEventListener("click", () => select(nodes[Number(button.dataset.node)]));
  }
}

function select(node) {
  selected = node;
  show(node);
}

// --- pointer interaction: drag nodes, pan, zoom ------------------------------
let dragging = null;
let panning = null;
const pointers = new Map();

function toGraph(event) {
  const box = svg.getBoundingClientRect();
  return { x: (event.clientX - box.left - view.x) / view.k, y: (event.clientY - box.top - view.y) / view.k };
}

function startDrag(event, node) {
  event.stopPropagation();
  svg.setPointerCapture(event.pointerId);
  dragging = { node, moved: false, id: event.pointerId };
  node.fixed = true;
  alpha = Math.max(alpha, 0.3);
}

svg.addEventListener("pointerdown", (event) => {
  pointers.set(event.pointerId, event);
  if (dragging) return;
  svg.setPointerCapture(event.pointerId);
  panning = { x: event.clientX - view.x, y: event.clientY - view.y, moved: false };
});

svg.addEventListener("pointermove", (event) => {
  const previous = pointers.get(event.pointerId);
  pointers.set(event.pointerId, event);
  if (pointers.size === 2 && previous) {
    // Pinch zoom.
    const [p, q] = [...pointers.values()];
    const other = p.pointerId === event.pointerId ? q : p;
    const before = Math.hypot(previous.clientX - other.clientX, previous.clientY - other.clientY);
    const after = Math.hypot(event.clientX - other.clientX, event.clientY - other.clientY);
    if (before > 0) zoomAt((event.clientX + other.clientX) / 2, (event.clientY + other.clientY) / 2, after / before);
    panning = null;
    return;
  }
  if (dragging && dragging.id === event.pointerId) {
    const point = toGraph(event);
    dragging.node.x = point.x; dragging.node.y = point.y;
    dragging.moved = true;
    alpha = Math.max(alpha, 0.2);
    draw();
  } else if (panning) {
    view.x = event.clientX - panning.x; view.y = event.clientY - panning.y;
    panning.moved = true;
    draw();
  }
});

function endPointer(event) {
  pointers.delete(event.pointerId);
  if (dragging && dragging.id === event.pointerId) {
    dragging.node.fixed = false;
    if (!dragging.moved) select(dragging.node);
    dragging = null;
  } else if (panning) {
    if (!panning.moved) select(null);
    panning = null;
  }
}
svg.addEventListener("pointerup", endPointer);
svg.addEventListener("pointercancel", endPointer);

function zoomAt(clientX, clientY, factor) {
  const box = svg.getBoundingClientRect();
  const k = Math.min(4, Math.max(0.25, view.k * factor));
  const px = clientX - box.left, py = clientY - box.top;
  view.x = px - ((px - view.x) * k) / view.k;
  view.y = py - ((py - view.y) * k) / view.k;
  view.k = k;
  draw();
}
svg.addEventListener("wheel", (event) => {
  event.preventDefault();
  zoomAt(event.clientX, event.clientY, Math.exp(-event.deltaY * 0.0015));
}, { passive: false });

minShared.addEventListener("input", rebuild);
hideCommon.addEventListener("change", rebuild);
window.addEventListener("resize", () => { fit(); draw(); });

rebuild();
settle(150);
requestAnimationFrame(frame);
