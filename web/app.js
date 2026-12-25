// Interactive Knowledge & Citation Graph Web App

const encoder = new TextEncoder();
const decoder = new TextDecoder();

class WasmGraphClient {
  constructor(instance) {
    this.exports = instance.exports;
    this.memory = instance.exports.memory;
  }

  _writeStr(str) {
    const bytes = encoder.encode(str);
    const ptr = this.exports.alloc(bytes.length || 1);
    if (bytes.length > 0) {
      new Uint8Array(this.memory.buffer, ptr, bytes.length).set(bytes);
    }
    return [ptr, bytes.length];
  }

  _freeStr(ptr, len) {
    this.exports.dealloc(ptr, len || 1);
  }

  _readLastStr() {
    const ptr = this.exports.last_str_ptr();
    const len = this.exports.last_str_len();
    if (!len) return "";
    return decoder.decode(new Uint8Array(this.memory.buffer, ptr, len));
  }

  initDemo(seed) {
    this.exports.init_demo(BigInt(seed >>> 0));
  }

  clearVault(researchMode) {
    this.exports.clear_vault(researchMode ? 1 : 0);
  }

  addMarkdown(name, content, asResearch) {
    const [np, nl] = this._writeStr(name);
    const [cp, cl] = this._writeStr(content);
    this.exports.add_markdown(np, nl, cp, cl, asResearch ? 1 : 0);
    this._freeStr(np, nl);
    this._freeStr(cp, cl);
  }

  addBibtex(name, content) {
    const [np, nl] = this._writeStr(name);
    const [cp, cl] = this._writeStr(content);
    this.exports.add_bibtex(np, nl, cp, cl);
    this._freeStr(np, nl);
    this._freeStr(cp, cl);
  }

  addPdfText(name, text) {
    const [np, nl] = this._writeStr(name);
    const [tp, tl] = this._writeStr(text);
    this.exports.add_pdf_text(np, nl, tp, tl);
    this._freeStr(np, nl);
    this._freeStr(tp, tl);
  }

  addRemotePaper(paperObj) {
    const [jp, jl] = this._writeStr(JSON.stringify(paperObj));
    const ok = this.exports.add_remote_paper_json(jp, jl);
    this._freeStr(jp, jl);
    return ok !== 0;
  }

  setConfig(cfg) {
    const [jp, jl] = this._writeStr(JSON.stringify(cfg));
    this.exports.set_config_json(jp, jl);
    this._freeStr(jp, jl);
  }

  stepPhysics(dt, organicTime) {
    return this.exports.step_physics(dt, organicTime);
  }

  reheat() {
    this.exports.reheat();
  }

  dragNode(id, x, y, dx, dy) {
    this.exports.drag_node(id, x, y, dx, dy);
  }

  releaseNode(id) {
    this.exports.release_node(id);
  }

  getSnapshot() {
    this.exports.get_snapshot_json();
    return JSON.parse(this._readLastStr());
  }

  exportSvg(width = 1800, height = 1200, showLabels = false) {
    this.exports.export_svg(width, height, showLabels ? 1 : 0);
    return this._readLastStr();
  }

  exportCsv() {
    this.exports.export_csv();
    return this._readLastStr();
  }
}

// ============================================================
// Go-style Bounded Concurrent Worker Pool for OpenAlex/CrossRef
// Streams every resolved paper one-by-one into WASM immediately!
// ============================================================

const OPENALEX_SELECT =
  "id,doi,title,publication_year,authorships,referenced_works,concepts,cited_by_count";

function shortOaId(urlOrId) {
  return String(urlOrId || "").trim().split("/").pop() || "";
}

function normalizeDoi(raw) {
  const m = String(raw || "").match(/10\.\d{4,9}\/[-._;()/:A-Za-z0-9]+/);
  return m ? m[0].replace(/[.,;)\]>'"]+$/, "").toLowerCase() : null;
}

function extractArxivId(raw) {
  const m = String(raw || "").match(/(?:arxiv[:\s/]+|arxiv\.org\/(?:abs|pdf)\/)(\d{4}\.\d{4,5})(?:v\d+)?/i);
  return m ? m[1] : null;
}

function truncateText(s, max) {
  const clean = String(s || "").replace(/\s+/g, " ").trim();
  return clean.length <= max ? clean : clean.slice(0, max - 1) + "…";
}

function normalizedTitleSlug(title) {
  const stop = new Set([
    "a","an","the","of","for","in","on","to","and","or","with","via","from","by","at","as","into","using"
  ]);
  const words = String(title || "")
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter((w) => w.length >= 2 && !stop.has(w))
    .slice(0, 6);
  return words.length >= 2 ? words.join("-") : null;
}

async function fetchJson(url, signal) {
  const resp = await fetch(url, {
    headers: { Accept: "application/json" },
    signal,
  });
  if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
  return resp.json();
}

async function lookupWorkByRef(raw, signal) {
  const trimmed = raw.trim();
  const lower = trimmed.toLowerCase();

  // 1. OpenAlex direct URL/ID
  if (lower.includes("openalex.org/w") || /^w\d{5,}$/i.test(trimmed)) {
    const wid = shortOaId(trimmed).toUpperCase();
    try {
      return await fetchJson(`https://api.openalex.org/works/${wid}?select=${OPENALEX_SELECT}`, signal);
    } catch {}
  }

  // 2. DOI anywhere in input
  const doi = normalizeDoi(trimmed);
  if (doi) {
    try {
      const data = await fetchJson(
        `https://api.openalex.org/works?filter=doi:${encodeURIComponent("https://doi.org/" + doi)}&per-page=1&select=${OPENALEX_SELECT}`,
        signal
      );
      if (data.results && data.results[0]) return data.results[0];
    } catch {}

    // CrossRef fallback
    try {
      const cr = await fetchJson(`https://api.crossref.org/works/${encodeURIComponent(doi)}`, signal);
      const msg = cr.message;
      if (msg && msg.title && msg.title[0]) {
        const yr = msg.published?.["date-parts"]?.[0]?.[0] || msg.created?.["date-parts"]?.[0]?.[0];
        const authorships = (msg.author || []).map((a) => ({
          author: { display_name: `${a.given || ""} ${a.family || ""}`.trim() },
        }));
        return {
          id: `https://doi.org/${doi}`,
          doi: `https://doi.org/${doi}`,
          title: msg.title[0],
          publication_year: yr,
          authorships,
          referenced_works: [],
          concepts: [],
        };
      }
    } catch {}
  }

  // 3. arXiv URL or ID
  const arxiv = extractArxivId(trimmed);
  if (arxiv) {
    try {
      const arxivDoi = `https://doi.org/10.48550/arxiv.${arxiv}`;
      const data = await fetchJson(
        `https://api.openalex.org/works?filter=doi:${encodeURIComponent(arxivDoi)}&per-page=1&select=${OPENALEX_SELECT}`,
        signal
      );
      if (data.results && data.results[0]) return data.results[0];
    } catch {}
    try {
      const data = await fetchJson(
        `https://api.openalex.org/works?search=${encodeURIComponent(arxiv)}&per-page=1&select=${OPENALEX_SELECT}`,
        signal
      );
      if (data.results && data.results[0]) return data.results[0];
    } catch {}
  }

  // 4. Generic paper landing URL
  if (lower.startsWith("http://") || lower.startsWith("https://")) {
    try {
      const data = await fetchJson(
        `https://api.openalex.org/works?filter=locations.landing_page_url:${encodeURIComponent(trimmed)}&per-page=1&select=${OPENALEX_SELECT}`,
        signal
      );
      if (data.results && data.results[0]) return data.results[0];
    } catch {}
  }

  return null;
}

async function convertWorkToPaperPayload(work, rawRef, signal, resolveRefTitles = true) {
  const oaId = shortOaId(work.id) || `ref-${Math.random().toString(36).slice(2, 8)}`;
  const rawTitle = work.title || rawRef || oaId;
  const doi = normalizeDoi(work.doi || rawRef);
  const authors = (work.authorships || [])
    .map((a) => a.author?.display_name)
    .filter(Boolean)
    .slice(0, 10);

  const tags = Array.from(
    new Set(
      (work.concepts || [])
        .filter((c) => (c.score || 0) >= 0.3)
        .slice(0, 5)
        .map((c) =>
          String(c.display_name || "")
            .toLowerCase()
            .replace(/[^a-z0-9]+/g, "-")
            .replace(/^-|-$/g, "")
        )
        .filter((t) => t.length >= 2)
    )
  );

  const aliases = [`oa:${oaId}`, oaId, rawTitle];
  if (rawRef) aliases.push(rawRef);
  if (doi) {
    aliases.push(`doi:${doi}`, `https://doi.org/${doi}`);
  }
  const arxiv = extractArxivId(rawRef);
  if (arxiv) {
    aliases.push(`arxiv:${arxiv}`, `https://arxiv.org/abs/${arxiv}`);
  }
  const slug = normalizedTitleSlug(rawTitle);
  if (slug) {
    aliases.push(`ref:title:${slug}`);
    if (work.publication_year) aliases.push(`ref:${work.publication_year}:${slug}`);
  }

  const refIds = (work.referenced_works || []).slice(0, 26).map(shortOaId).filter(Boolean);
  let links = [];

  if (resolveRefTitles && refIds.length > 0) {
    try {
      const batch = await fetchJson(
        `https://api.openalex.org/works?filter=openalex:${encodeURIComponent(refIds.join("|"))}&per-page=30&select=id,doi,title,publication_year,authorships`,
        signal
      );
      for (const rw of batch.results || []) {
        const rid = shortOaId(rw.id);
        const rDoi = normalizeDoi(rw.doi);
        const target = rDoi ? `doi:${rDoi}` : `oa:${rid}`;
        const surname = rw.authorships?.[0]?.author?.display_name?.split(/\s+/).pop();
        const rTitle = rw.title || rid;
        const display =
          surname && rw.publication_year
            ? `${surname} (${rw.publication_year}): ${truncateText(rTitle, 28)}`
            : rw.publication_year
              ? `(${rw.publication_year}) ${truncateText(rTitle, 32)}`
              : truncateText(rTitle, 36);
        links.push({ target, display });
      }
    } catch {
      links = refIds.map((rid) => ({ target: `oa:${rid}`, display: rid }));
    }
  } else {
    links = refIds.map((rid) => ({ target: `oa:${rid}`, display: rid }));
  }

  const displayTitle = work.publication_year
    ? `${truncateText(rawTitle, 52)} (${work.publication_year})`
    : truncateText(rawTitle, 58);

  return {
    id: oaId,
    title: displayTitle,
    authors,
    tags,
    aliases,
    url: doi ? `https://doi.org/${doi}` : work.id,
    links,
    _rawWork: work,
  };
}

/**
 * Go-style bounded concurrent worker pool:
 * Spawns `concurrency` async workers pulling jobs from a shared queue and invokes
 * `onPaper` immediately for each paper as it completes (non-blocking streaming!).
 */
async function runWorkerPool(items, concurrency, workerFn, signal) {
  let cursor = 0;
  const workers = Array.from({ length: Math.min(concurrency, items.length) }, async () => {
    while (!signal.aborted) {
      const idx = cursor++;
      if (idx >= items.length) break;
      await workerFn(items[idx], idx);
    }
  });
  await Promise.all(workers);
}

// ============================================================
// Main Interactive Web App Controller
// ============================================================

const state = {
  wasm: null,
  snap: null,
  camX: 0,
  camY: 0,
  camVelX: 0,
  camVelY: 0,
  camZoom: 1,
  camZoomVel: 0,
  camZoomAnchor: null,
  lastPanTime: 0,
  needsFit: true,
  organicTime: 0,

  showLabels: true,
  showArrows: true,
  organicMotion: true,
  focusQuery: "",
  directOnly: true,
  highlightedCluster: null,

  hoveredNode: null,
  selectedNode: null,
  draggingNode: null,
  isPanning: false,
  lastPointer: null,
  lastDragWorld: null,

  pendingFiles: [],
  studioMode: "research",
  activeAbort: null,
  seededWorks: new Map(), // oaId -> OpenAlex work for depth expansion
};

const els = {
  canvas: document.getElementById("graph-canvas"),
  canvasWrap: document.getElementById("canvas-wrap"),
  topbarStats: document.getElementById("topbar-stats"),
  clusterList: document.getElementById("cluster-list"),
  inspectorGroup: document.getElementById("inspector-group"),
  inspectorBody: document.getElementById("inspector-body"),
  tooltip: document.getElementById("hover-tooltip"),
  loadingOverlay: document.getElementById("loading-overlay"),
  loadingTitle: document.getElementById("loading-title"),
  loadingSub: document.getElementById("loading-sub"),
  btnCancelLoad: document.getElementById("btn-cancel-load"),
  toastStack: document.getElementById("toast-stack"),

  inputFocus: document.getElementById("input-focus"),
  btnClearFocus: document.getElementById("btn-clear-focus"),
  chkDirectOnly: document.getElementById("chk-direct-only"),
  inputQuickDoi: document.getElementById("input-quick-doi"),
  btnQuickAdd: document.getElementById("btn-quick-add"),
  rngDepth: document.getElementById("rng-depth"),
  valDepth: document.getElementById("val-depth"),

  chkBubbles: document.getElementById("chk-bubbles"),
  chkLabels: document.getElementById("chk-labels"),
  chkArrows: document.getElementById("chk-arrows"),
  chkOrganic: document.getElementById("chk-organic"),
  chkOrphans: document.getElementById("chk-orphans"),
  chkPdfSrc: document.getElementById("chk-pdf-src"),
  selColor: document.getElementById("sel-color"),

  rngSpread: document.getElementById("rng-spread"),
  valSpread: document.getElementById("val-spread"),
  rngLooseness: document.getElementById("rng-looseness"),
  valLooseness: document.getElementById("val-looseness"),
  rngCluster: document.getElementById("rng-cluster"),
  valCluster: document.getElementById("val-cluster"),
  rngMinCite: document.getElementById("rng-min-cite"),
  valMinCite: document.getElementById("val-min-cite"),

  btnShuffle: document.getElementById("btn-shuffle"),
  btnFit: document.getElementById("btn-fit"),
  btnReheat: document.getElementById("btn-reheat"),
  btnZoomIn: document.getElementById("btn-zoom-in"),
  btnZoomOut: document.getElementById("btn-zoom-out"),
  btnExportPng: document.getElementById("btn-export-png"),
  btnExportSvg: document.getElementById("btn-export-svg"),
  btnExportCsv: document.getElementById("btn-export-csv"),

  dropzone: document.getElementById("dropzone"),
  fileInput: document.getElementById("file-input"),
  btnBrowse: document.getElementById("btn-browse"),
  fileChips: document.getElementById("file-chips"),
  textareaRefs: document.getElementById("textarea-refs"),
  btnPresetDist: document.getElementById("btn-preset-dist"),
  btnPresetMl: document.getElementById("btn-preset-ml"),
  modeResearch: document.getElementById("mode-research"),
  modeObsidian: document.getElementById("mode-obsidian"),
  studioBubbles: document.getElementById("studio-bubbles"),
  studioNoOrphans: document.getElementById("studio-no-orphans"),
  studioNoPdf: document.getElementById("studio-no-pdf"),
  studioDepth: document.getElementById("studio-depth"),
  btnResetSample: document.getElementById("btn-reset-sample"),
  btnBuildGraph: document.getElementById("btn-build-graph"),

  graphStage: document.getElementById("graph-stage"),
  sidebar: document.getElementById("sidebar"),
  btnToggleSidebar: document.getElementById("btn-toggle-sidebar"),
  btnCloseSidebar: document.getElementById("btn-close-sidebar"),
  optionsBtnIcon: document.getElementById("options-btn-icon"),
  optionsBtnLabel: document.getElementById("options-btn-label"),

  centerSearchForm: document.getElementById("center-search-form"),
  centerSearchInput: document.getElementById("center-search-input"),
  centerFileInput: document.getElementById("center-file-input"),
  btnCenterUpload: document.getElementById("btn-center-upload"),
  btnCenterClear: document.getElementById("btn-center-clear"),
};

const ctx = els.canvas.getContext("2d");

function showToast(msg) {
  const toast = document.createElement("div");
  toast.className = "toast";
  toast.innerHTML = `<span class="toast-icon">!</span><span class="toast-msg"></span><button class="toast-close" title="Dismiss">✕</button>`;
  toast.querySelector(".toast-msg").textContent = msg;
  toast.querySelector(".toast-close").addEventListener("click", () => toast.remove());
  els.toastStack.appendChild(toast);
}

function setLoading(visible, title = "", sub = "", cancellable = false) {
  els.loadingOverlay.hidden = !visible;
  if (title) els.loadingTitle.textContent = title;
  if (sub) els.loadingSub.textContent = sub;
  els.btnCancelLoad.hidden = !cancellable;
}

function resizeCanvas() {
  const rect = els.canvasWrap.getBoundingClientRect();
  const dpr = window.devicePixelRatio || 1;
  els.canvas.width = Math.max(1, Math.floor(rect.width * dpr));
  els.canvas.height = Math.max(1, Math.floor(rect.height * dpr));
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
}

function worldToScreen(wx, wy) {
  const rect = els.canvasWrap.getBoundingClientRect();
  return [
    rect.width * 0.5 + wx * state.camZoom + state.camX,
    rect.height * 0.5 + wy * state.camZoom + state.camY,
  ];
}

function screenToWorld(sx, sy) {
  const rect = els.canvasWrap.getBoundingClientRect();
  return [
    (sx - rect.width * 0.5 - state.camX) / state.camZoom,
    (sy - rect.height * 0.5 - state.camY) / state.camZoom,
  ];
}

function zoomAround(sx, sy, factor) {
  const clamped = Math.max(0.65, Math.min(1.55, factor));
  const [wx, wy] = screenToWorld(sx, sy);
  state.camZoom = Math.max(0.08, Math.min(5.5, state.camZoom * clamped));
  const [nx, ny] = worldToScreen(wx, wy);
  state.camX += sx - nx;
  state.camY += sy - ny;
}

function fitToView() {
  if (!state.snap || state.snap.nodes.length === 0) {
    state.camX = 0;
    state.camY = 0;
    state.camZoom = 1;
    return;
  }
  const rect = els.canvasWrap.getBoundingClientRect();
  let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
  for (const n of state.snap.nodes) {
    minX = Math.min(minX, n.x - 60);
    minY = Math.min(minY, n.y - 60);
    maxX = Math.max(maxX, n.x + 60);
    maxY = Math.max(maxY, n.y + 60);
  }
  const ww = Math.max(140, maxX - minX);
  const wh = Math.max(140, maxY - minY);
  state.camZoom = Math.max(0.14, Math.min(2.6, Math.min((rect.width * 0.84) / ww, (rect.height * 0.84) / wh)));
  const cx = (minX + maxX) * 0.5;
  const cy = (minY + maxY) * 0.5;
  state.camX = -cx * state.camZoom;
  state.camY = -cy * state.camZoom;
  state.camVelX = 0;
  state.camVelY = 0;
  state.camZoomVel = 0;
}

function hitTestNode(sx, sy) {
  if (!state.snap) return null;
  let best = null;
  let bestDist = Infinity;
  for (const n of state.snap.nodes) {
    const [nx, ny] = worldToScreen(n.x, n.y);
    const rad = Math.max(11, n.radius * Math.max(0.55, Math.min(2.0, state.camZoom))) + 6;
    const d = Math.hypot(nx - sx, ny - sy);
    if (d <= rad && d < bestDist) {
      bestDist = d;
      best = n;
    }
  }
  return best;
}

function refreshSidebarFromSnapshot() {
  if (!state.snap) return;
  const s = state.snap.stats;
  els.topbarStats.textContent = s.research_mode
    ? `${s.visible_notes} papers • ${s.visible_citations} common sources • ${s.visible_edges} citations • ${s.multi_node_clusters} clusters`
    : `${s.visible_notes} notes • ${s.visible_edges} links • ${s.multi_node_clusters} clusters`;

  // Rebuild cluster list
  els.clusterList.innerHTML = "";
  for (const c of state.snap.clusters) {
    const btn = document.createElement("button");
    btn.className = "cluster-item" + (state.highlightedCluster === c.id ? " active" : "");
    btn.innerHTML = `<span class="cluster-swatch" style="background:rgb(${c.color.join(",")})"></span><span class="cluster-name"></span><span class="cluster-count">${c.node_count}</span>`;
    btn.querySelector(".cluster-name").textContent = c.label;
    btn.addEventListener("click", () => {
      state.highlightedCluster = state.highlightedCluster === c.id ? null : c.id;
      refreshSidebarFromSnapshot();
    });
    els.clusterList.appendChild(btn);
  }

  updateInspector();
}

function updateInspector() {
  const nid = state.selectedNode;
  if (nid === null || !state.snap || !state.snap.nodes[nid]) {
    els.inspectorGroup.hidden = true;
    return;
  }
  const n = state.snap.nodes[nid];
  els.inspectorGroup.hidden = false;
  const authorsHtml = n.authors?.length
    ? `<div class="inspector-meta"><strong>Authors:</strong> ${escapeHtml(n.authors.join(", "))}</div>`
    : "";
  const tagsHtml = n.tags?.length
    ? `<div class="inspector-tags">${n.tags.map((t) => `<span class="tag-chip">#${escapeHtml(t)}</span>`).join("")}</div>`
    : "";
  const linkBtn = n.url
    ? `<a class="btn btn-sm btn-accent" href="${escapeAttr(n.url)}" target="_blank" rel="noopener">Open DOI / Source ↗</a>`
    : "";

  els.inspectorBody.innerHTML = `
    <div class="inspector-title">${escapeHtml(n.label)}</div>
    <div class="inspector-meta">${escapeHtml(n.kind)} • ${n.in_degree} in / ${n.out_degree} out</div>
    ${authorsHtml}
    ${tagsHtml}
    ${linkBtn}
  `;
}

function escapeHtml(s) {
  return String(s || "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

function escapeAttr(s) {
  return escapeHtml(s);
}

// ============================================================
// Canvas Renderer (Smooth Bubbles, Curved Edges, Shapes, Glow)
// ============================================================

function drawFrame() {
  const rect = els.canvasWrap.getBoundingClientRect();
  const w = rect.width;
  const h = rect.height;
  ctx.clearRect(0, 0, w, h);

  // Subtle dot grid
  const step = Math.max(20, Math.min(88, 42 * state.camZoom));
  const ox = ((w * 0.5 + state.camX) % step + step) % step;
  const oy = ((h * 0.5 + state.camY) % step + step) % step;
  ctx.fillStyle = "rgba(255,255,255,0.055)";
  for (let x = ox; x < w; x += step) {
    for (let y = oy; y < h; y += step) {
      ctx.beginPath();
      ctx.arc(x, y, 1.1, 0, Math.PI * 2);
      ctx.fill();
    }
  }

  const snap = state.snap;
  if (!snap) return;

  // Compute focus / hover spotlight sets
  const hoverId = state.hoveredNode?.id ?? null;
  const hoverSet = new Set();
  if (hoverId !== null) {
    hoverSet.add(hoverId);
    for (const e of snap.edges) {
      if (e.source === hoverId) hoverSet.add(e.target);
      if (e.target === hoverId) hoverSet.add(e.source);
    }
  }

  const fq = state.focusQuery.trim().toLowerCase();
  const focusMatches = new Set();
  const focusDirect = new Set();
  if (fq) {
    for (const n of snap.nodes) {
      const hitLabel = n.label.toLowerCase().includes(fq);
      const hitAuthor = (n.authors || []).some((a) => a.toLowerCase().includes(fq));
      const hitTag = (n.tags || []).some((t) => t.toLowerCase().includes(fq.replace(/^#/, "")));
      if (hitLabel || hitAuthor || hitTag) {
        focusMatches.add(n.id);
        focusDirect.add(n.id);
      }
    }
    if (state.directOnly) {
      for (const e of snap.edges) {
        if (focusMatches.has(e.source)) focusDirect.add(e.target);
        if (focusMatches.has(e.target)) focusDirect.add(e.source);
      }
    }
  }

  // Layer 1: Cluster Background Bubbles
  for (const b of snap.bubbles || []) {
    if (!b.polygon || b.polygon.length < 3) continue;
    const [r, g, bl] = b.color;
    const focused = state.highlightedCluster === b.cluster_id;
    const dimmed = state.highlightedCluster !== null && !focused;

    const pts = b.polygon.map(([px, py]) => worldToScreen(px, py));
    ctx.beginPath();
    const mid = (a, c) => [(a[0] + c[0]) * 0.5, (a[1] + c[1]) * 0.5];
    const start = mid(pts[pts.length - 1], pts[0]);
    ctx.moveTo(start[0], start[1]);
    for (let i = 0; i < pts.length; i++) {
      const curr = pts[i];
      const next = pts[(i + 1) % pts.length];
      const m = mid(curr, next);
      ctx.quadraticCurveTo(curr[0], curr[1], m[0], m[1]);
    }
    ctx.closePath();

    ctx.fillStyle = `rgba(${r},${g},${bl},${focused ? 0.18 : dimmed ? 0.04 : 0.11})`;
    ctx.fill();
    ctx.save();
    ctx.setLineDash([6, 4]);
    ctx.strokeStyle = `rgba(${r},${g},${bl},${focused ? 0.85 : dimmed ? 0.18 : 0.48})`;
    ctx.lineWidth = focused ? 2.1 : 1.4;
    ctx.stroke();
    ctx.restore();

    // Cluster tag pill at top crown
    const [lx, ly] = worldToScreen(b.label_pos[0], b.label_pos[1]);
    const badge = `${b.label} (${b.node_count})`;
    ctx.font = "600 12px Inter, system-ui, sans-serif";
    const tw = ctx.measureText(badge).width;
    const pw = Math.max(60, tw + 20);
    const ph = 22;
    const px = lx - pw * 0.5;
    const py = ly - ph * 0.65;

    ctx.beginPath();
    ctx.roundRect(px, py, pw, ph, 11);
    ctx.fillStyle = `rgba(13, 17, 25, ${dimmed ? 0.55 : 0.92})`;
    ctx.fill();
    ctx.strokeStyle = `rgba(${r},${g},${bl},${dimmed ? 0.28 : 0.78})`;
    ctx.lineWidth = 1.2;
    ctx.stroke();

    ctx.fillStyle = `rgba(${r},${g},${bl},${dimmed ? 0.45 : 0.98})`;
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.fillText(badge, lx, py + ph * 0.5 + 0.5);
  }

  // Layer 2: Edges
  const nodeMap = snap.nodes;
  for (const e of snap.edges) {
    const src = nodeMap[e.source];
    const dst = nodeMap[e.target];
    if (!src || !dst) continue;

    const [x0, y0] = worldToScreen(src.x, src.y);
    const [x1, y1] = worldToScreen(dst.x, dst.y);
    const [r, g, b] = e.color;

    const isHot = hoverId !== null && (e.source === hoverId || e.target === hoverId);
    const isFocusEdge = fq && (focusMatches.has(e.source) || focusMatches.has(e.target));
    const inHiCluster =
      state.highlightedCluster !== null &&
      src.cluster_id === state.highlightedCluster &&
      dst.cluster_id === state.highlightedCluster;

    let alpha = e.same_cluster ? 0.44 : 0.28;
    if (isHot || isFocusEdge) alpha = 0.88;
    else if (hoverId !== null || fq) alpha = 0.08;
    else if (state.highlightedCluster !== null) alpha = inHiCluster ? 0.68 : 0.1;

    const lw = Math.min(3.4, (1.0 + Math.max(0, e.weight - 1) * 0.35 + (e.bidirectional ? 0.45 : 0)) * (isHot || isFocusEdge ? 1.4 : 1.0));

    const dx = x1 - x0;
    const dy = y1 - y0;
    const dist = Math.hypot(dx, dy) || 1;
    const curve = e.same_cluster ? dist * 0.05 : dist * 0.08;
    const mx = (x0 + x1) * 0.5 - (dy / dist) * curve;
    const my = (y0 + y1) * 0.5 + (dx / dist) * curve;

    ctx.beginPath();
    ctx.moveTo(x0, y0);
    ctx.quadraticCurveTo(mx, my, x1, y1);
    ctx.strokeStyle = `rgba(${r},${g},${b},${alpha})`;
    ctx.lineWidth = lw;
    ctx.stroke();

    if (state.showArrows && !e.bidirectional && dist > 18) {
      const dstRad = dst.radius * Math.max(0.55, Math.min(2.0, state.camZoom)) + 3.5;
      const tx = x1 - mx;
      const ty = y1 - my;
      const tlen = Math.hypot(tx, ty) || 1;
      const ux = tx / tlen;
      const uy = ty / tlen;
      const tipX = x1 - ux * dstRad;
      const tipY = y1 - uy * dstRad;
      const al = Math.max(5, Math.min(10, 6.5 * state.camZoom));
      const aw = al * 0.46;
      const bx = tipX - ux * al;
      const by = tipY - uy * al;

      ctx.beginPath();
      ctx.moveTo(tipX, tipY);
      ctx.lineTo(bx - uy * aw, by + ux * aw);
      ctx.lineTo(bx + uy * aw, by - ux * aw);
      ctx.closePath();
      ctx.fillStyle = `rgba(${r},${g},${b},${Math.min(0.95, alpha + 0.15)})`;
      ctx.fill();
    }
  }

  // Layer 3: Nodes & Labels
  const maxIn = Math.max(1, ...snap.nodes.map((n) => n.in_degree));
  for (const n of snap.nodes) {
    const [cx, cy] = worldToScreen(n.x, n.y);
    const rad = n.radius * Math.max(0.55, Math.min(2.0, state.camZoom));
    const [r, g, b] = n.color;

    const isHover = hoverId === n.id;
    const isSel = state.selectedNode === n.id;
    const isFocusHit = focusMatches.has(n.id);
    const isFocusDir = focusDirect.has(n.id);

    let dimmed = false;
    if (hoverId !== null) dimmed = !hoverSet.has(n.id);
    else if (fq) dimmed = state.directOnly ? !isFocusDir : !isFocusHit;
    else if (state.highlightedCluster !== null) dimmed = n.cluster_id !== state.highlightedCluster;

    const alpha = dimmed ? 0.18 : 1.0;

    // Outer highlight ring for hubs / hovered / selected / focused
    if (isHover || isSel || isFocusHit) {
      ctx.beginPath();
      ctx.arc(cx, cy, rad + 4.5, 0, Math.PI * 2);
      ctx.strokeStyle = isFocusHit ? "#ffd452" : "rgba(255,255,255,0.88)";
      ctx.lineWidth = 2.0;
      ctx.stroke();
    } else if (!dimmed && n.in_degree >= 2 && n.in_degree * 2 >= maxIn) {
      ctx.beginPath();
      ctx.arc(cx, cy, rad + 3.2, 0, Math.PI * 2);
      ctx.strokeStyle = `rgba(${r},${g},${b},0.38)`;
      ctx.lineWidth = 1.4;
      ctx.stroke();
    }

    ctx.fillStyle = `rgba(${r},${g},${b},${alpha})`;
    ctx.strokeStyle = `rgba(11,15,23,${alpha})`;
    ctx.lineWidth = 1.4;

    if (n.kind === "Citation") {
      drawHexagon(ctx, cx, cy, rad * 1.15);
      ctx.fill();
      ctx.stroke();
    } else if (n.kind === "Url") {
      const d = rad * 1.22;
      ctx.beginPath();
      ctx.moveTo(cx, cy - d);
      ctx.lineTo(cx + d, cy);
      ctx.lineTo(cx, cy + d);
      ctx.lineTo(cx - d, cy);
      ctx.closePath();
      ctx.fill();
      ctx.stroke();
    } else if (n.kind === "Image") {
      const sz = rad * 1.85;
      ctx.beginPath();
      ctx.roundRect(cx - sz * 0.5, cy - sz * 0.5, sz, sz, 3);
      ctx.fill();
      ctx.stroke();
    } else if (n.kind === "UnresolvedNote") {
      ctx.beginPath();
      ctx.arc(cx, cy, rad, 0, Math.PI * 2);
      ctx.fillStyle = `rgba(20,25,35,${alpha})`;
      ctx.fill();
      ctx.strokeStyle = `rgba(${r},${g},${b},${alpha})`;
      ctx.stroke();
    } else {
      ctx.beginPath();
      ctx.arc(cx, cy, rad, 0, Math.PI * 2);
      ctx.fill();
      ctx.stroke();
    }

    // Labels
    const forceLabel = isHover || isSel || isFocusHit || (fq && isFocusDir) || (hoverId !== null && hoverSet.has(n.id));
    const showLabel =
      forceLabel ||
      (state.showLabels && !dimmed && (state.camZoom >= 0.45 || n.in_degree * 2 >= maxIn));

    if (showLabel) {
      const fontSize = isHover || isSel ? 12.5 : Math.max(9.5, Math.min(13, 10.5 * state.camZoom));
      ctx.font = `${isHover || isSel ? 600 : 400} ${fontSize}px Inter, system-ui, sans-serif`;
      ctx.textAlign = "center";
      ctx.textBaseline = "top";
      const ly = cy + rad + 6;
      ctx.lineWidth = 3.2;
      ctx.strokeStyle = "rgba(11,15,23,0.88)";
      ctx.strokeText(n.label, cx, ly);
      ctx.fillStyle = isFocusHit
        ? "#ffe073"
        : n.kind === "Citation"
          ? "#f8d686"
          : n.kind === "Url"
            ? "#94e2dc"
            : "#e6edf3";
      ctx.fillText(n.label, cx, ly);
    }
  }
}

function drawHexagon(c, cx, cy, r) {
  c.beginPath();
  for (let i = 0; i < 6; i++) {
    const a = (i * Math.PI) / 3 - Math.PI / 6;
    const x = cx + Math.cos(a) * r;
    const y = cy + Math.sin(a) * r;
    if (i === 0) c.moveTo(x, y);
    else c.lineTo(x, y);
  }
  c.closePath();
}

// ============================================================
// Animation Loop
// ============================================================

let lastTime = performance.now();
function tick(now) {
  const dtSec = Math.min(0.05, Math.max(0.001, (now - lastTime) / 1000));
  lastTime = now;

  // Weighted camera pan drift & smooth zoom inertia
  const step60 = dtSec * 60;
  if (!state.isPanning) {
    const speed = Math.hypot(state.camVelX, state.camVelY);
    if (speed > 0.04) {
      state.camX += state.camVelX * step60;
      state.camY += state.camVelY * step60;
      const friction = Math.pow(0.915, step60);
      state.camVelX *= friction;
      state.camVelY *= friction;
    } else if (speed > 0) {
      state.camVelX = 0;
      state.camVelY = 0;
    }
  }

  if (Math.abs(state.camZoomVel) > 0.0004) {
    const anchor = state.camZoomAnchor || [
      els.canvasWrap.clientWidth * 0.5,
      els.canvasWrap.clientHeight * 0.5,
    ];
    zoomAround(anchor[0], anchor[1], Math.exp(state.camZoomVel * step60));
    state.camZoomVel *= Math.pow(0.84, step60);
  } else {
    state.camZoomVel = 0;
  }

  if (state.wasm) {
    if (state.organicMotion) {
      state.organicTime += dtSec;
    }
    const energy = state.wasm.stepPhysics(state.organicMotion ? 0.45 : 0.55, state.organicTime);
    if (state.organicMotion || energy > 0.015 || state.draggingNode !== null || !state.snap) {
      state.snap = state.wasm.getSnapshot();
      if (state.needsFit && state.snap.nodes.length > 0) {
        fitToView();
        state.needsFit = false;
      }
    }
    drawFrame();
  }

  requestAnimationFrame(tick);
}

// ============================================================
// Canvas Pointer / Trackpad / Drag Interactions
// ============================================================

function setupCanvasInteractions() {
  const canvas = els.canvas;

  canvas.addEventListener("pointerdown", (e) => {
    const rect = canvas.getBoundingClientRect();
    const sx = e.clientX - rect.left;
    const sy = e.clientY - rect.top;
    const hit = hitTestNode(sx, sy);
    state.lastPointer = [sx, sy];
    // Arrest any ongoing drift immediately on grab for crisp tactile control
    state.camVelX = 0;
    state.camVelY = 0;
    state.camZoomVel = 0;

    if (hit) {
      state.draggingNode = hit.id;
      state.selectedNode = hit.id;
      state.lastDragWorld = [hit.x, hit.y];
      canvas.setPointerCapture(e.pointerId);
      canvas.style.cursor = "grabbing";
      updateInspector();
    } else {
      state.isPanning = true;
      state.lastPanTime = performance.now();
      canvas.setPointerCapture(e.pointerId);
      canvas.style.cursor = "grabbing";
    }
  });

  canvas.addEventListener("pointermove", (e) => {
    const rect = canvas.getBoundingClientRect();
    const sx = e.clientX - rect.left;
    const sy = e.clientY - rect.top;

    if (state.draggingNode !== null && state.wasm) {
      const [wx, wy] = screenToWorld(sx, sy);
      const prev = state.lastDragWorld || [wx, wy];
      state.wasm.dragNode(state.draggingNode, wx, wy, wx - prev[0], wy - prev[1]);
      state.lastDragWorld = [wx, wy];
      state.snap = state.wasm.getSnapshot();
      return;
    }

    if (state.isPanning && state.lastPointer) {
      const dx = sx - state.lastPointer[0];
      const dy = sy - state.lastPointer[1];
      state.camX += dx;
      state.camY += dy;
      // Exponentially smoothed release velocity for weighty post-drag drift
      state.camVelX = state.camVelX * 0.52 + dx * 0.48;
      state.camVelY = state.camVelY * 0.52 + dy * 0.48;
      state.lastPanTime = performance.now();
      state.lastPointer = [sx, sy];
      return;
    }

    const hit = hitTestNode(sx, sy);
    state.hoveredNode = hit;
    canvas.style.cursor = hit ? "grab" : "default";
    if (hit) {
      const authors = hit.authors?.length ? `<div style="color:#9db2ce;margin-top:3px;">${escapeHtml(hit.authors.slice(0, 4).join(", "))}</div>` : "";
      const tags = hit.tags?.length ? `<div style="color:#7cb8ff;margin-top:3px;">${hit.tags.slice(0, 5).map((t) => "#" + escapeHtml(t)).join(" ")}</div>` : "";
      els.tooltip.innerHTML = `<div style="font-weight:700">${escapeHtml(hit.label)}</div><div style="color:#8b9bb4">${hit.in_degree} in / ${hit.out_degree} out • ${escapeHtml(hit.kind)}</div>${authors}${tags}`;
      els.tooltip.hidden = false;
      els.tooltip.style.left = `${Math.min(rect.width - 280, sx + 16)}px`;
      els.tooltip.style.top = `${Math.min(rect.height - 90, sy + 14)}px`;
    } else {
      els.tooltip.hidden = true;
    }
  });

  const endPointer = () => {
    if (state.draggingNode !== null && state.wasm) {
      state.wasm.releaseNode(state.draggingNode);
    }
    if (state.isPanning) {
      // If user paused their pointer before letting go, dampen drift cleanly; otherwise glide with weight
      const idleMs = performance.now() - state.lastPanTime;
      if (idleMs > 90) {
        state.camVelX = 0;
        state.camVelY = 0;
      } else {
        const maxV = 42;
        const mag = Math.hypot(state.camVelX, state.camVelY);
        if (mag > maxV) {
          state.camVelX = (state.camVelX / mag) * maxV;
          state.camVelY = (state.camVelY / mag) * maxV;
        }
      }
    }
    state.draggingNode = null;
    state.lastDragWorld = null;
    state.isPanning = false;
    state.lastPointer = null;
    canvas.style.cursor = state.hoveredNode ? "grab" : "default";
  };
  canvas.addEventListener("pointerup", endPointer);
  canvas.addEventListener("pointercancel", endPointer);

  // Double-click opens DOI / URL in a new tab
  canvas.addEventListener("dblclick", (e) => {
    const rect = canvas.getBoundingClientRect();
    const hit = hitTestNode(e.clientX - rect.left, e.clientY - rect.top);
    if (hit && hit.url) {
      window.open(hit.url, "_blank", "noopener");
    } else if (hit) {
      showToast(`"${hit.label}" has no external URL or DOI attached.`);
    }
  });

  // Trackpad pinch-to-zoom (ctrlKey + wheel in Chromium/Firefox/Wayland) + macOS-style two-finger pan + mouse wheel zoom
  canvas.addEventListener(
    "wheel",
    (e) => {
      e.preventDefault();
      const rect = canvas.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;

      if (e.ctrlKey || e.metaKey) {
        // Trackpad pinch gesture or Ctrl+scroll with smooth weighted glide
        const factor = Math.pow(1.008, -e.deltaY);
        zoomAround(sx, sy, factor);
        state.camZoomAnchor = [sx, sy];
        state.camZoomVel = Math.max(-0.08, Math.min(0.08, state.camZoomVel * 0.4 + Math.log(factor) * 0.25));
      } else if (Math.abs(e.deltaX) > 0.5 || (e.deltaMode === 0 && Math.abs(e.deltaY) < 40)) {
        if (Math.abs(e.deltaX) > Math.abs(e.deltaY) * 0.45) {
          state.camX -= e.deltaX;
          state.camY -= e.deltaY;
          state.camVelX = state.camVelX * 0.45 - e.deltaX * 0.35;
          state.camVelY = state.camVelY * 0.45 - e.deltaY * 0.35;
        } else {
          const impulse = Math.max(-0.14, Math.min(0.14, -e.deltaY * 0.0028));
          state.camZoomAnchor = [sx, sy];
          state.camZoomVel = Math.max(-0.1, Math.min(0.1, state.camZoomVel * 0.45 + impulse * 0.55));
          zoomAround(sx, sy, Math.exp(impulse * 0.65));
        }
      } else {
        const impulse = Math.max(-0.18, Math.min(0.18, -e.deltaY * 0.0022));
        state.camZoomAnchor = [sx, sy];
        state.camZoomVel = Math.max(-0.1, Math.min(0.1, state.camZoomVel * 0.4 + impulse * 0.55));
        zoomAround(sx, sy, Math.exp(impulse * 0.6));
      }
    },
    { passive: false }
  );

  // Safari native gesturechange pinch-to-zoom
  let lastGestureScale = 1;
  canvas.addEventListener("gesturestart", (e) => {
    e.preventDefault();
    lastGestureScale = 1;
  });
  canvas.addEventListener("gesturechange", (e) => {
    e.preventDefault();
    const rect = canvas.getBoundingClientRect();
    const ratio = e.scale / lastGestureScale;
    lastGestureScale = e.scale;
    zoomAround(rect.width * 0.5, rect.height * 0.5, ratio);
  });
}

// ============================================================
// PDF Client-Side Extraction (PDF.js with Pure-JS Fallback)
// ============================================================

async function extractTextFromPdfFile(file) {
  const buf = await file.arrayBuffer();
  if (window.pdfjsLib) {
    try {
      window.pdfjsLib.GlobalWorkerOptions.workerSrc =
        "https://cdnjs.cloudflare.com/ajax/libs/pdf.js/4.2.67/pdf.worker.min.mjs";
      const pdf = await window.pdfjsLib.getDocument({ data: buf }).promise;
      let fullText = "";
      const maxPages = Math.min(pdf.numPages, 40);
      for (let p = 1; p <= maxPages; p++) {
        const page = await pdf.getPage(p);
        const tc = await page.getTextContent();
        fullText += tc.items.map((it) => it.str).join(" ") + "\n";
      }
      if (fullText.trim().length > 40) return fullText;
    } catch {}
  }
  // Fallback ASCII string extraction from raw PDF bytes (still catches DOIs, arXiv IDs, uncompressed metadata)
  const raw = new TextDecoder("latin1").decode(buf);
  const chunks = raw.match(/[\x20-\x7E]{6,}/g) || [];
  return chunks.join("\n");
}

// ============================================================
// Concurrent Streaming Fetcher (DOIs/URLs + Citation Depth)
// ============================================================

function abortActiveFetch() {
  if (state.activeAbort) {
    state.activeAbort.abort();
    state.activeAbort = null;
  }
}

async function streamRemoteRefs(refs, depth = 1) {
  if (!refs.length) return;
  abortActiveFetch();
  const controller = new AbortController();
  state.activeAbort = controller;
  const signal = controller.signal;

  let loadedCount = 0;
  let doneCount = 0;
  const resolvedWorks = [];

  setLoading(
    true,
    `Loading ${refs.length} paper${refs.length === 1 ? "" : "s"}…`,
    "Fetching concurrently — papers appear one by one",
    true
  );

  await runWorkerPool(
    refs,
    4,
    async (rawRef) => {
      if (signal.aborted) return;
      const work = await lookupWorkByRef(rawRef, signal);
      doneCount++;
      if (signal.aborted) return;

      if (!work) {
        showToast(`Could not find paper: ${truncateText(rawRef, 48)}`);
      } else {
        const payload = await convertWorkToPaperPayload(work, rawRef, signal, true);
        if (signal.aborted) return;
        const { _rawWork, ...wasmPayload } = payload;
        state.seededWorks.set(payload.id, _rawWork);
        resolvedWorks.push(_rawWork);
        state.wasm.addRemotePaper(wasmPayload);
        state.snap = state.wasm.getSnapshot();
        loadedCount++;
        if (loadedCount === 1) fitToView();
        refreshSidebarFromSnapshot();
      }
      setLoading(
        true,
        `Streaming papers (${doneCount}/${refs.length})…`,
        `Added ${loadedCount} paper${loadedCount === 1 ? "" : "s"} into the live graph`,
        true
      );
    },
    signal
  );

  if (!signal.aborted && depth > 1 && resolvedWorks.length > 0) {
    await streamCitationDepth(depth, resolvedWorks, signal);
  }

  if (state.activeAbort === controller) {
    state.activeAbort = null;
  }
  setLoading(false);
  if (state.snap) refreshSidebarFromSnapshot();
}

async function streamCitationDepth(targetDepth, seedWorksInput = null, existingSignal = null) {
  let controller = null;
  let signal = existingSignal;
  if (!signal) {
    abortActiveFetch();
    controller = new AbortController();
    state.activeAbort = controller;
    signal = controller.signal;
  }

  const visited = new Set();
  let frontier = [];

  if (seedWorksInput && seedWorksInput.length > 0) {
    for (const w of seedWorksInput) {
      const id = shortOaId(w.id);
      visited.add(id);
      frontier.push(w);
    }
  } else {
    // Resolve current graph papers (by DOI/URL/title) to seed depth expansion
    const candidates = (state.snap?.nodes || [])
      .filter((n) => n.kind === "Note" || n.kind === "Citation")
      .slice(0, 12);

    setLoading(
      true,
      `Citation Depth 1/${targetDepth}: Resolving seed papers…`,
      "Worker pool looking up DOIs & titles via OpenAlex",
      true
    );

    await runWorkerPool(
      candidates,
      4,
      async (node) => {
        if (signal.aborted) return;
        const ref = node.url || node.label;
        let work = await lookupWorkByRef(ref, signal);
        if (!work && !node.url) {
          try {
            const cleanTitle = node.label.replace(/\s*\(\d{4}\)\s*$/, "");
            const res = await fetchJson(
              `https://api.openalex.org/works?search=${encodeURIComponent(cleanTitle)}&per-page=1&select=${OPENALEX_SELECT}`,
              signal
            );
            work = res.results?.[0] || null;
          } catch {}
        }
        if (work && !signal.aborted) {
          const id = shortOaId(work.id);
          if (!visited.has(id)) {
            visited.add(id);
            frontier.push(work);
          }
        }
      },
      signal
    );
  }

  if (frontier.length === 0 && !signal.aborted) {
    showToast("Could not resolve seed papers on OpenAlex for citation depth expansion.");
    if (controller) {
      state.activeAbort = null;
      setLoading(false);
    }
    return;
  }

  const MAX_PER_LEVEL = 24;
  let streamed = 0;

  for (let d = 2; d <= targetDepth && !signal.aborted; d++) {
    const freq = new Map();
    for (const w of frontier) {
      for (const rw of (w.referenced_works || []).slice(0, 16)) {
        const rid = shortOaId(rw);
        if (rid && !visited.has(rid)) {
          freq.set(rid, (freq.get(rid) || 0) + 1);
        }
      }
    }
    const ranked = Array.from(freq.entries())
      .sort((a, b) => b[1] - a[1])
      .slice(0, MAX_PER_LEVEL)
      .map(([id]) => id);

    if (ranked.length === 0) break;

    setLoading(
      true,
      `Citation Depth ${d}/${targetDepth}: Streaming ${ranked.length} sources…`,
      `Added ${streamed} sources so far (non-blocking worker pool)`,
      true
    );

    // Split into small chunks of 6 across 3 concurrent workers so papers appear progressively!
    const chunks = [];
    for (let i = 0; i < ranked.length; i += 6) chunks.push(ranked.slice(i, i + 6));
    const nextFrontier = [];

    await runWorkerPool(
      chunks,
      3,
      async (chunk) => {
        if (signal.aborted) return;
        try {
          const data = await fetchJson(
            `https://api.openalex.org/works?filter=openalex:${encodeURIComponent(chunk.join("|"))}&per-page=12&select=${OPENALEX_SELECT}`,
            signal
          );
          for (const w of data.results || []) {
            if (signal.aborted) return;
            const id = shortOaId(w.id);
            if (visited.has(id)) continue;
            visited.add(id);
            nextFrontier.push(w);
            const payload = await convertWorkToPaperPayload(w, id, signal, false);
            const { _rawWork, ...wasmPayload } = payload;
            state.wasm.addRemotePaper(wasmPayload);
            streamed++;
            state.snap = state.wasm.getSnapshot();
            refreshSidebarFromSnapshot();
            setLoading(
              true,
              `Citation Depth ${d}/${targetDepth}: Streaming sources…`,
              `Streamed ${streamed} sources into graph live`,
              true
            );
          }
        } catch {}
      },
      signal
    );

    frontier = nextFrontier;
  }

  if (controller) {
    if (state.activeAbort === controller) state.activeAbort = null;
    setLoading(false);
  }
}

// ============================================================
// Export Helpers (SVG, High-DPI PNG, CSV)
// ============================================================

function triggerDownload(blob, filename) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

function exportPngImage() {
  const svgText = state.wasm.exportSvg(2000, 1300, false);
  const svgBlob = new Blob([svgText], { type: "image/svg+xml;charset=utf-8" });
  const url = URL.createObjectURL(svgBlob);
  const img = new Image();
  img.onload = () => {
    const off = document.createElement("canvas");
    off.width = 2000;
    off.height = 1300;
    const octx = off.getContext("2d");
    octx.drawImage(img, 0, 0);
    URL.revokeObjectURL(url);
    off.toBlob((pngBlob) => {
      if (pngBlob) triggerDownload(pngBlob, "knowledge-graph.png");
    }, "image/png");
  };
  img.onerror = () => {
    URL.revokeObjectURL(url);
    showToast("Failed to rasterize PNG — try Export SVG instead.");
  };
  img.src = url;
}

// ============================================================
// UI Bindings & Upload Studio
// ============================================================

function renderFileChips() {
  els.fileChips.innerHTML = "";
  state.pendingFiles.forEach((f, idx) => {
    const chip = document.createElement("span");
    chip.className = "file-chip";
    chip.innerHTML = `<span>${escapeHtml(f.name)}</span><button title="Remove">✕</button>`;
    chip.querySelector("button").addEventListener("click", () => {
      state.pendingFiles.splice(idx, 1);
      renderFileChips();
    });
    els.fileChips.appendChild(chip);
  });
}

function pushConfig(partial) {
  if (!state.wasm) return;
  state.wasm.setConfig(partial);
  state.snap = state.wasm.getSnapshot();
  refreshSidebarFromSnapshot();
}

function setSidebarOpen(open) {
  els.graphStage.classList.toggle("sidebar-collapsed", !open);
  els.sidebar.setAttribute("aria-hidden", String(!open));
  els.btnToggleSidebar.setAttribute("aria-expanded", String(open));
  if (els.optionsBtnIcon) els.optionsBtnIcon.textContent = open ? "⟨" : "☰";
  if (els.optionsBtnLabel) els.optionsBtnLabel.textContent = open ? "Hide" : "Options";
  // Resize canvas cleanly during/after CSS width transition
  setTimeout(resizeCanvas, 240);
}

function looksLikeDoiOrUrl(q) {
  const s = q.trim().toLowerCase();
  return (
    s.startsWith("http://") ||
    s.startsWith("https://") ||
    s.startsWith("doi:") ||
    s.startsWith("arxiv:") ||
    /^10\.\d{4,9}\//.test(s)
  );
}

async function ingestUploadedFilesIntoCurrentGraph(files, replaceExisting = false) {
  if (!files || files.length === 0) return;
  const isResearch = state.studioMode === "research" || Array.from(files).some((f) => f.name.toLowerCase().endsWith(".pdf") || f.name.toLowerCase().endsWith(".bib"));
  if (replaceExisting) {
    state.wasm.clearVault(isResearch);
    state.wasm.setConfig({
      research_mode: isResearch,
      show_cluster_bubbles: els.chkBubbles.checked,
      include_orphans: els.chkOrphans.checked,
      include_pdf_sources: els.chkPdfSrc.checked,
      min_shared_citations: 1,
    });
    state.highlightedCluster = null;
    state.selectedNode = null;
    state.seededWorks.clear();
  }

  setLoading(true, "Processing documents…", `Reading ${files.length} file${files.length === 1 ? "" : "s"}`, false);
  for (let i = 0; i < files.length; i++) {
    const f = files[i];
    setLoading(true, `Processing file ${i + 1}/${files.length}…`, f.name, false);
    const lower = f.name.toLowerCase();
    if (lower.endsWith(".pdf")) {
      const text = await extractTextFromPdfFile(f);
      state.wasm.addPdfText(f.name, text);
    } else if (lower.endsWith(".bib")) {
      const text = await f.text();
      state.wasm.addBibtex(f.name, text);
    } else {
      const text = await f.text();
      state.wasm.addMarkdown(f.name, text, isResearch);
    }
    state.snap = state.wasm.getSnapshot();
    refreshSidebarFromSnapshot();
  }
  fitToView();
  setLoading(false);
}

async function handleCenterSearchSubmit(rawQuery) {
  const q = rawQuery.trim();
  if (!q) {
    state.focusQuery = "";
    els.inputFocus.value = "";
    els.btnCenterClear.hidden = true;
    return;
  }

  // 1. If the user pasted a DOI or URL, stream that paper directly into the graph!
  if (looksLikeDoiOrUrl(q)) {
    els.centerSearchInput.value = "";
    els.btnCenterClear.hidden = true;
    await streamRemoteRefs([q], 1);
    return;
  }

  // 2. Check if it matches any node (paper, researcher, or tag) already in the graph
  const ql = q.toLowerCase();
  const hasLocalMatch = (state.snap?.nodes || []).some(
    (n) =>
      n.label.toLowerCase().includes(ql) ||
      (n.authors || []).some((a) => a.toLowerCase().includes(ql)) ||
      (n.tags || []).some((t) => t.toLowerCase().includes(ql.replace(/^#/, "")))
  );

  if (hasLocalMatch) {
    state.focusQuery = q;
    els.inputFocus.value = q;
    els.btnCenterClear.hidden = false;
    return;
  }

  // 3. Otherwise search OpenAlex for that paper title / query and stream it right into the graph!
  abortActiveFetch();
  const controller = new AbortController();
  state.activeAbort = controller;
  setLoading(true, `Searching for "${truncateText(q, 32)}"…`, "Looking up paper and cited sources", true);
  try {
    const res = await fetchJson(
      `https://api.openalex.org/works?search=${encodeURIComponent(q)}&per-page=1&select=${OPENALEX_SELECT}`,
      controller.signal
    );
    const work = res.results?.[0];
    if (!work) {
      showToast(`Could not find paper matching "${truncateText(q, 42)}"`);
    } else {
      const payload = await convertWorkToPaperPayload(work, q, controller.signal, true);
      if (!controller.signal.aborted) {
        const { _rawWork, ...wasmPayload } = payload;
        state.seededWorks.set(payload.id, _rawWork);
        state.wasm.addRemotePaper(wasmPayload);
        state.snap = state.wasm.getSnapshot();
        fitToView();
        refreshSidebarFromSnapshot();
      }
    }
  } catch (err) {
    if (!controller.signal.aborted) {
      showToast(`Could not find paper: ${truncateText(q, 42)}`);
    }
  } finally {
    if (state.activeAbort === controller) state.activeAbort = null;
    setLoading(false);
  }
}

function wireControls() {
  // Collapsible toolbar controls (starts collapsed by default)
  els.btnToggleSidebar.addEventListener("click", () => {
    const isCollapsed = els.graphStage.classList.contains("sidebar-collapsed");
    setSidebarOpen(isCollapsed);
  });
  els.btnCloseSidebar.addEventListener("click", () => setSidebarOpen(false));

  // Keep canvas crisp whenever sidebar opens/closes
  if (window.ResizeObserver) {
    new ResizeObserver(() => resizeCanvas()).observe(els.canvasWrap);
  }

  // Centered search & PDF/MD/BibTeX quick-upload bar
  els.btnCenterUpload.addEventListener("click", () => els.centerFileInput.click());
  els.centerFileInput.addEventListener("change", async () => {
    const files = Array.from(els.centerFileInput.files || []);
    els.centerFileInput.value = "";
    if (files.length > 0) {
      await ingestUploadedFilesIntoCurrentGraph(files, true);
    }
  });
  els.centerSearchInput.addEventListener("input", () => {
    const val = els.centerSearchInput.value;
    els.btnCenterClear.hidden = val.trim().length === 0;
    if (!looksLikeDoiOrUrl(val)) {
      state.focusQuery = val;
      els.inputFocus.value = val;
    }
  });
  els.btnCenterClear.addEventListener("click", () => {
    els.centerSearchInput.value = "";
    els.inputFocus.value = "";
    state.focusQuery = "";
    els.btnCenterClear.hidden = true;
  });
  els.centerSearchForm.addEventListener("submit", (e) => {
    e.preventDefault();
    handleCenterSearchSubmit(els.centerSearchInput.value);
  });

  // Generate fresh random Distributed Systems paper graph
  els.btnShuffle.addEventListener("click", () => {
    abortActiveFetch();
    const seed = Math.floor(Math.random() * 1_000_000_000) + 1;
    state.wasm.initDemo(seed);
    state.highlightedCluster = null;
    state.selectedNode = null;
    els.rngDepth.value = "1";
    els.valDepth.textContent = "1";
    state.snap = state.wasm.getSnapshot();
    fitToView();
    refreshSidebarFromSnapshot();
  });

  els.btnResetSample.addEventListener("click", () => {
    els.btnShuffle.click();
    window.scrollTo({ top: 0, behavior: "smooth" });
  });

  // Focus researcher / paper
  els.inputFocus.addEventListener("input", () => {
    state.focusQuery = els.inputFocus.value;
    els.centerSearchInput.value = els.inputFocus.value;
    els.btnCenterClear.hidden = els.inputFocus.value.trim().length === 0;
  });
  els.btnClearFocus.addEventListener("click", () => {
    els.inputFocus.value = "";
    els.centerSearchInput.value = "";
    state.focusQuery = "";
    els.btnCenterClear.hidden = true;
  });
  els.chkDirectOnly.addEventListener("change", () => {
    state.directOnly = els.chkDirectOnly.checked;
  });

  // Quick Add DOI / URL live
  const doQuickAdd = () => {
    const raw = els.inputQuickDoi.value.trim();
    if (!raw) return;
    els.inputQuickDoi.value = "";
    streamRemoteRefs([raw], 1);
  };
  els.btnQuickAdd.addEventListener("click", doQuickAdd);
  els.inputQuickDoi.addEventListener("keydown", (e) => {
    if (e.key === "Enter") doQuickAdd();
  });

  // Citation depth slider
  els.rngDepth.addEventListener("input", () => {
    els.valDepth.textContent = els.rngDepth.value;
  });
  els.rngDepth.addEventListener("change", () => {
    const depth = parseInt(els.rngDepth.value, 10);
    if (depth > 1) {
      streamCitationDepth(depth);
    }
  });

  els.btnCancelLoad.addEventListener("click", () => {
    abortActiveFetch();
    setLoading(false);
  });

  // Display checkboxes
  els.chkBubbles.addEventListener("change", () => pushConfig({ show_cluster_bubbles: els.chkBubbles.checked }));
  els.chkLabels.addEventListener("change", () => { state.showLabels = els.chkLabels.checked; });
  els.chkArrows.addEventListener("change", () => { state.showArrows = els.chkArrows.checked; });
  els.chkOrganic.addEventListener("change", () => {
    state.organicMotion = els.chkOrganic.checked;
    pushConfig({ organic_motion: state.organicMotion });
  });
  els.chkOrphans.addEventListener("change", () => pushConfig({ include_orphans: els.chkOrphans.checked }));
  els.chkPdfSrc.addEventListener("change", () => pushConfig({ include_pdf_sources: els.chkPdfSrc.checked }));
  els.selColor.addEventListener("change", () => pushConfig({ color_mode: els.selColor.value }));

  // Physics sliders
  els.rngSpread.addEventListener("input", () => {
    const v = parseFloat(els.rngSpread.value);
    els.valSpread.textContent = v.toFixed(2);
    pushConfig({ spread: v });
  });
  els.rngLooseness.addEventListener("input", () => {
    const v = parseFloat(els.rngLooseness.value);
    els.valLooseness.textContent = v.toFixed(2);
    pushConfig({ looseness: v });
  });
  els.rngCluster.addEventListener("input", () => {
    const v = parseFloat(els.rngCluster.value);
    els.valCluster.textContent = v.toFixed(2);
    pushConfig({ cluster_strength: v });
  });
  els.rngMinCite.addEventListener("input", () => {
    const v = parseInt(els.rngMinCite.value, 10);
    els.valMinCite.textContent = String(v);
    pushConfig({ min_shared_citations: v });
  });

  // Toolbar actions
  els.btnFit.addEventListener("click", fitToView);
  els.btnReheat.addEventListener("click", () => state.wasm?.reheat());
  els.btnZoomIn.addEventListener("click", () => {
    const r = els.canvasWrap.getBoundingClientRect();
    zoomAround(r.width * 0.5, r.height * 0.5, 1.25);
  });
  els.btnZoomOut.addEventListener("click", () => {
    const r = els.canvasWrap.getBoundingClientRect();
    zoomAround(r.width * 0.5, r.height * 0.5, 1 / 1.25);
  });

  // Exports
  els.btnExportSvg.addEventListener("click", () => {
    const svg = state.wasm.exportSvg(1800, 1200, false);
    triggerDownload(new Blob([svg], { type: "image/svg+xml;charset=utf-8" }), "knowledge-graph.svg");
  });
  els.btnExportPng.addEventListener("click", exportPngImage);
  els.btnExportCsv.addEventListener("click", () => {
    const csv = state.wasm.exportCsv();
    triggerDownload(new Blob([csv], { type: "text/csv;charset=utf-8" }), "knowledge-graph.csv");
  });

  // Upload Studio mode switch
  const setStudioMode = (mode) => {
    state.studioMode = mode;
    els.modeResearch.classList.toggle("active", mode === "research");
    els.modeObsidian.classList.toggle("active", mode === "obsidian");
  };
  els.modeResearch.addEventListener("click", () => setStudioMode("research"));
  els.modeObsidian.addEventListener("click", () => setStudioMode("obsidian"));

  // File dropzone
  els.btnBrowse.addEventListener("click", () => els.fileInput.click());
  els.dropzone.addEventListener("click", (e) => {
    if (e.target !== els.btnBrowse) els.fileInput.click();
  });
  els.fileInput.addEventListener("change", () => {
    for (const f of els.fileInput.files) state.pendingFiles.push(f);
    els.fileInput.value = "";
    renderFileChips();
  });
  els.dropzone.addEventListener("dragover", (e) => {
    e.preventDefault();
    els.dropzone.classList.add("dragover");
  });
  els.dropzone.addEventListener("dragleave", () => els.dropzone.classList.remove("dragover"));
  els.dropzone.addEventListener("drop", (e) => {
    e.preventDefault();
    els.dropzone.classList.remove("dragover");
    for (const f of e.dataTransfer.files) state.pendingFiles.push(f);
    renderFileChips();
  });

  // Presets
  els.btnPresetDist.addEventListener("click", () => {
    els.textareaRefs.value = [
      "10.1145/3293611.3331591",
      "10.1145/2491245",
      "10.1145/1294261.1294281",
      "10.1145/3318464.3386134",
    ].join("\n");
    setStudioMode("research");
  });
  els.btnPresetMl.addEventListener("click", () => {
    els.textareaRefs.value = [
      "https://arxiv.org/abs/1706.03762",
      "https://arxiv.org/abs/2205.14135",
      "https://arxiv.org/abs/2307.08691",
    ].join("\n");
    setStudioMode("research");
  });

  // Build Graph from uploaded files + DOIs/URLs
  els.btnBuildGraph.addEventListener("click", async () => {
    const refs = els.textareaRefs.value
      .split(/[\n,]+/)
      .map((s) => s.trim())
      .filter(Boolean);

    if (state.pendingFiles.length === 0 && refs.length === 0) {
      showToast("Upload at least one .md/.bib/.pdf file or paste a DOI/URL first.");
      return;
    }

    abortActiveFetch();
    window.scrollTo({ top: 0, behavior: "smooth" });

    const isResearch = state.studioMode === "research" || refs.length > 0;
    const depth = parseInt(els.studioDepth.value, 10) || 1;
    els.chkBubbles.checked = els.studioBubbles.checked;
    els.chkOrphans.checked = !els.studioNoOrphans.checked;
    els.chkPdfSrc.checked = !els.studioNoPdf.checked;
    els.rngDepth.value = String(depth);
    els.valDepth.textContent = String(depth);

    setLoading(true, "Processing uploaded documents…", "Parsing files and building citation graph", false);

    state.wasm.clearVault(isResearch);
    state.wasm.setConfig({
      research_mode: isResearch,
      show_cluster_bubbles: els.studioBubbles.checked,
      include_orphans: !els.studioNoOrphans.checked,
      include_pdf_sources: !els.studioNoPdf.checked,
      min_shared_citations: 1,
    });
    state.highlightedCluster = null;
    state.selectedNode = null;
    state.seededWorks.clear();

    // Parse local files inside WASM
    for (let i = 0; i < state.pendingFiles.length; i++) {
      const f = state.pendingFiles[i];
      setLoading(
        true,
        `Parsing file ${i + 1}/${state.pendingFiles.length}…`,
        f.name,
        false
      );
      const lower = f.name.toLowerCase();
      if (lower.endsWith(".pdf")) {
        const text = await extractTextFromPdfFile(f);
        state.wasm.addPdfText(f.name, text);
      } else if (lower.endsWith(".bib")) {
        const text = await f.text();
        state.wasm.addBibtex(f.name, text);
      } else {
        const text = await f.text();
        state.wasm.addMarkdown(f.name, text, isResearch);
      }
      state.snap = state.wasm.getSnapshot();
      refreshSidebarFromSnapshot();
    }

    if (state.pendingFiles.length > 0) {
      fitToView();
    }

    // Stream remote DOIs / URLs concurrently one by one!
    if (refs.length > 0) {
      await streamRemoteRefs(refs, depth);
    } else if (depth > 1 && isResearch) {
      await streamCitationDepth(depth);
    } else {
      setLoading(false);
    }
  });
}

// ============================================================
// Boot WebAssembly Engine
// ============================================================

async function boot() {
  resizeCanvas();
  window.addEventListener("resize", resizeCanvas);
  setLoading(true, "Initializing Graph Engine…", "Preparing interactive workspace", false);

  try {
    let instance;
    if (WebAssembly.instantiateStreaming) {
      const res = await WebAssembly.instantiateStreaming(fetch("./graph_viz_web.wasm"), {});
      instance = res.instance;
    } else {
      const bytes = await (await fetch("./graph_viz_web.wasm")).arrayBuffer();
      const res = await WebAssembly.instantiate(bytes, {});
      instance = res.instance;
    }

    state.wasm = new WasmGraphClient(instance);
    const seed = Math.floor(Math.random() * 1_000_000_000) + 1;
    state.wasm.initDemo(seed);
    state.snap = state.wasm.getSnapshot();
    fitToView();
    refreshSidebarFromSnapshot();
    setupCanvasInteractions();
    wireControls();
    setLoading(false);
    requestAnimationFrame(tick);
  } catch (err) {
    setLoading(false);
    showToast(`Failed to start graph engine: ${err.message}`);
  }
}

boot();
