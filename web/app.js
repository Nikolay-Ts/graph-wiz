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
    const safe = BigInt(Math.max(1, Math.floor(Math.abs(Number(seed) || 1))));
    this.exports.init_demo(safe);
  }

  clearVault(researchMode) {
    this.exports.clear_vault(researchMode ? 1 : 0);
  }

  addMarkdown(name, content, asResearch) {
    const [np, nl] = this._writeStr(name);
    let cp = 0, cl = 0;
    try {
      [cp, cl] = this._writeStr(content);
      this.exports.add_markdown(np, nl, cp, cl, asResearch ? 1 : 0);
    } finally {
      if (cp) this._freeStr(cp, cl);
      this._freeStr(np, nl);
    }
  }

  addBibtex(name, content) {
    const [np, nl] = this._writeStr(name);
    let cp = 0, cl = 0;
    try {
      [cp, cl] = this._writeStr(content);
      this.exports.add_bibtex(np, nl, cp, cl);
    } finally {
      if (cp) this._freeStr(cp, cl);
      this._freeStr(np, nl);
    }
  }

  addPdfText(name, text) {
    const [np, nl] = this._writeStr(name);
    let tp = 0, tl = 0;
    try {
      [tp, tl] = this._writeStr(text);
      this.exports.add_pdf_text(np, nl, tp, tl);
    } finally {
      if (tp) this._freeStr(tp, tl);
      this._freeStr(np, nl);
    }
  }

  addRemotePaper(paperObj) {
    const [jp, jl] = this._writeStr(JSON.stringify(paperObj));
    try {
      const ok = this.exports.add_remote_paper_json(jp, jl);
      return ok !== 0;
    } finally {
      this._freeStr(jp, jl);
    }
  }

  setConfig(cfg) {
    const [jp, jl] = this._writeStr(JSON.stringify(cfg));
    try {
      this.exports.set_config_json(jp, jl);
    } finally {
      this._freeStr(jp, jl);
    }
  }

  stepPhysics(dt, organicTime) {
    const safeDt = Number.isFinite(dt) ? dt : 0.5;
    const safeTime = Number.isFinite(organicTime) ? organicTime : 0;
    return this.exports.step_physics(safeDt, safeTime);
  }

  reheat() {
    this.exports.reheat();
  }

  dragNode(id, x, y, dx, dy) {
    if (!Number.isInteger(id) || id < 0) return;
    if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(dx) || !Number.isFinite(dy)) return;
    this.exports.drag_node(id, x, y, dx, dy);
  }

  releaseNode(id) {
    if (!Number.isInteger(id) || id < 0) return;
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

async function convertWorkToPaperPayload(work, rawRef, signal, resolveRefTitles = true, maxRefs = 26) {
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

  const refIds = (work.referenced_works || []).slice(0, maxRefs).map(shortOaId).filter(Boolean);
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
  nodeByKey: new Map(),
  viewW: 800,
  viewH: 600,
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

  // 2D <-> 3D camera & depth-layer state
  is3D: false,
  dimBlend: 0, // Smoothly morphs 0 (flat 2D) <-> 1 (depth-layered 3D)
  camYaw: 0,
  camPitch: 0,
  targetYaw: 0.42,
  targetPitch: 0.94,
  camYawVel: 0,
  camPitchVel: 0,
  isOrbiting: false,
  layerSpacing: 190,

  showLabels: true,
  showArrows: true,
  organicMotion: true,
  focusQuery: "",
  directOnly: true,
  highlightedClusterLabel: null,

  hoveredNodeKey: null,
  selectedNodeKey: null,
  draggingNodeKey: null,
  dragCandidateKey: null,
  dragActivated: false,
  pendingDrag: null,
  isPanning: false,
  panMoved: false,
  pointerDownPos: null,
  lastPointer: null,
  lastDragWorld: null,

  pendingFiles: [],
  promptFiles: [],
  studioMode: "research",
  isSampleGraph: true,
  activeAbort: null,
  loadGen: 0,
  seededWorks: new Map(), // oaId -> OpenAlex work for depth expansion
};

const els = {
  canvas: document.getElementById("graph-canvas"),
  canvasWrap: document.getElementById("canvas-wrap"),
  topbarStats: document.getElementById("topbar-stats"),
  clusterList: document.getElementById("cluster-list"),
  inspectorGroup: document.getElementById("inspector-group"),
  inspectorBody: document.getElementById("inspector-body"),
  floatingInspector: document.getElementById("floating-inspector"),
  floatingInspectorBody: document.getElementById("floating-inspector-body"),
  btnClearSelection: document.getElementById("btn-clear-selection"),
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

  chk3d: document.getElementById("chk-3d"),
  btnDim2d: document.getElementById("btn-dim-2d"),
  btnDim3d: document.getElementById("btn-dim-3d"),
  orbitHint: document.getElementById("orbit-hint"),
  rngLayerSpacing: document.getElementById("rng-layer-spacing"),
  valLayerSpacing: document.getElementById("val-layer-spacing"),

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
  folderInput: document.getElementById("folder-input"),
  btnBrowse: document.getElementById("btn-browse"),
  btnBrowseFolder: document.getElementById("btn-browse-folder"),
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

  centerSearchForm: document.getElementById("center-search-form"),
  centerSearchInput: document.getElementById("center-search-input"),
  centerFileInput: document.getElementById("center-file-input"),
  centerFolderInput: document.getElementById("center-folder-input"),
  promptAttachments: document.getElementById("prompt-attachments"),
  btnCenterUpload: document.getElementById("btn-center-upload"),
  btnCenterFolder: document.getElementById("btn-center-folder"),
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

function setSnapshot(snap) {
  state.snap = snap;
  const map = new Map();
  if (snap && Array.isArray(snap.nodes)) {
    for (const n of snap.nodes) {
      map.set(n.key || String(n.id), n);
    }
  }
  state.nodeByKey = map;

  if (state.selectedNodeKey !== null && !map.has(state.selectedNodeKey)) {
    state.selectedNodeKey = null;
  }
  if (state.hoveredNodeKey !== null && !map.has(state.hoveredNodeKey)) {
    state.hoveredNodeKey = null;
    els.tooltip.hidden = true;
  }
  if (state.draggingNodeKey !== null && !map.has(state.draggingNodeKey)) {
    state.draggingNodeKey = null;
    state.dragActivated = false;
    state.pendingDrag = null;
  }
  if (
    state.highlightedClusterLabel !== null &&
    !(snap?.clusters || []).some((c) => c.label === state.highlightedClusterLabel)
  ) {
    state.highlightedClusterLabel = null;
  }
}

function getSelectedNode() {
  return state.selectedNodeKey !== null ? state.nodeByKey.get(state.selectedNodeKey) || null : null;
}

function getHoveredNode() {
  return state.hoveredNodeKey !== null ? state.nodeByKey.get(state.hoveredNodeKey) || null : null;
}

function getHighlightedClusterId() {
  if (state.highlightedClusterLabel === null || !state.snap) return null;
  const c = (state.snap.clusters || []).find((cl) => cl.label === state.highlightedClusterLabel);
  return c ? c.id : null;
}

function resizeCanvas() {
  const rect = els.canvasWrap.getBoundingClientRect();
  state.viewW = Math.max(1, rect.width);
  state.viewH = Math.max(1, rect.height);
  const dpr = window.devicePixelRatio || 1;
  els.canvas.width = Math.max(1, Math.floor(state.viewW * dpr));
  els.canvas.height = Math.max(1, Math.floor(state.viewH * dpr));
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
}

const DEPTH_LEVEL_COLORS = [
  [88, 166, 255],  // Level 0: Seed Papers / Notes (blue)
  [245, 194, 86],  // Level 1: Direct Sources (amber)
  [78, 205, 196],  // Level 2: Depth 2 (teal)
  [167, 139, 250], // Level 3: Depth 3 (violet)
  [244, 114, 182], // Level 4+: Depth 4+ (rose)
];

function getDepthLabel(depth) {
  const isResearch = state.snap?.stats?.research_mode !== false;
  if (depth === 0) return isResearch ? "Level 0 · Seed Papers" : "Level 0 · Root Notes";
  if (depth === 1) return isResearch ? "Level 1 · Direct Sources" : "Level 1 · Linked Notes";
  return `Level ${depth} · Depth ${depth} Sources`;
}

function getDepthColor(depth) {
  return DEPTH_LEVEL_COLORS[Math.min(depth || 0, DEPTH_LEVEL_COLORS.length - 1)];
}

function getDepthZ(depth, maxDepth = state.snap?.max_depth || 0) {
  const mid = (maxDepth || 0) * 0.5;
  return (mid - (depth || 0)) * state.layerSpacing * state.dimBlend;
}

function set3DMode(enabled, resetAngles = false) {
  state.is3D = Boolean(enabled);
  if (els.chk3d) els.chk3d.checked = state.is3D;
  if (els.btnDim2d) {
    els.btnDim2d.classList.toggle("active", !state.is3D);
    els.btnDim2d.setAttribute("aria-pressed", String(!state.is3D));
  }
  if (els.btnDim3d) {
    els.btnDim3d.classList.toggle("active", state.is3D);
    els.btnDim3d.setAttribute("aria-pressed", String(state.is3D));
  }
  if (els.orbitHint) {
    els.orbitHint.hidden = !state.is3D;
  }
  if (state.is3D && (resetAngles || Math.abs(state.targetPitch) < 0.25)) {
    state.targetYaw = 0.42;
    state.targetPitch = 0.94;
  }
  state.camYawVel = 0;
  state.camPitchVel = 0;
}

function project3D(wx, wy, wz = 0) {
  const blend = state.dimBlend;
  if (blend < 0.001 && Math.abs(state.camYaw) < 0.001 && Math.abs(state.camPitch) < 0.001) {
    return [
      state.viewW * 0.5 + wx * state.camZoom + state.camX,
      state.viewH * 0.5 + wy * state.camZoom + state.camY,
      1.0,
      0.0,
    ];
  }
  const cosY = Math.cos(state.camYaw);
  const sinY = Math.sin(state.camYaw);
  const cosP = Math.cos(state.camPitch);
  const sinP = Math.sin(state.camPitch);

  const x1 = wx * cosY - wy * sinY;
  const y1 = wx * sinY + wy * cosY;
  const sy3 = y1 * cosP - wz * sinP;
  const cz3 = y1 * sinP + wz * cosP;

  const focal = 1650;
  const k = state.camZoom * blend;
  const persp = focal / Math.max(280, focal - cz3 * k);

  return [
    state.viewW * 0.5 + x1 * state.camZoom * persp + state.camX,
    state.viewH * 0.5 + sy3 * state.camZoom * persp + state.camY,
    persp,
    cz3,
  ];
}

function worldToScreen(wx, wy, wz = 0) {
  const [sx, sy] = project3D(wx, wy, wz);
  return [sx, sy];
}

function screenToWorld(sx, sy, planeZ = 0) {
  const blend = state.dimBlend;
  if (blend < 0.001 && Math.abs(state.camYaw) < 0.001 && Math.abs(state.camPitch) < 0.001) {
    return [
      (sx - state.viewW * 0.5 - state.camX) / state.camZoom,
      (sy - state.viewH * 0.5 - state.camY) / state.camZoom,
    ];
  }
  const ux = (sx - state.viewW * 0.5 - state.camX) / state.camZoom;
  const uy = (sy - state.viewH * 0.5 - state.camY) / state.camZoom;

  const cosY = Math.cos(state.camYaw);
  const sinY = Math.sin(state.camYaw);
  const cosP = Math.cos(state.camPitch);
  const sinP = Math.sin(state.camPitch);

  const focal = 1650;
  const k = state.camZoom * blend;
  let denom = focal * cosP + uy * k * sinP;
  if (Math.abs(denom) < 40) denom = denom >= 0 ? 40 : -40;
  const y1 = (uy * (focal - k * planeZ * cosP) + focal * planeZ * sinP) / denom;
  const cz3 = y1 * sinP + planeZ * cosP;
  const persp = focal / Math.max(280, focal - cz3 * k);
  const x1 = ux / persp;

  return [x1 * cosY + y1 * sinY, -x1 * sinY + y1 * cosY];
}

function zoomAround(sx, sy, factor) {
  const clamped = Math.max(0.65, Math.min(1.55, factor));
  const [wx, wy] = screenToWorld(sx, sy, 0);
  state.camZoom = Math.max(0.08, Math.min(5.5, state.camZoom * clamped));
  const [nx, ny] = worldToScreen(wx, wy, 0);
  state.camX += sx - nx;
  state.camY += sy - ny;
}

function fitToView() {
  if (!state.snap || state.snap.nodes.length === 0) {
    state.camX = 0;
    state.camY = 0;
    state.camZoom = 1;
    state.camVelX = 0;
    state.camVelY = 0;
    state.camZoomVel = 0;
    return;
  }
  const topPad = 56;
  const bottomPad = 122; // Leave generous room for sticky bottom prompt dock
  const sidePad = 48;
  const availW = Math.max(180, state.viewW - sidePad * 2);
  const availH = Math.max(180, state.viewH - topPad - bottomPad);

  let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
  for (const n of state.snap.nodes) {
    minX = Math.min(minX, n.x - 65);
    minY = Math.min(minY, n.y - 75);
    maxX = Math.max(maxX, n.x + 65);
    maxY = Math.max(maxY, n.y + 65);
  }
  for (const b of state.snap.bubbles || []) {
    if (b.label_pos) {
      minY = Math.min(minY, b.label_pos[1] - 32);
    }
    for (const [px, py] of b.polygon || []) {
      minX = Math.min(minX, px - 12);
      maxX = Math.max(maxX, px + 12);
      minY = Math.min(minY, py - 12);
      maxY = Math.max(maxY, py + 12);
    }
  }
  const ww = Math.max(140, maxX - minX);
  const maxD = state.snap.max_depth || 0;
  const extra3dH = state.is3D ? maxD * state.layerSpacing * 0.92 : 0;
  const wh = Math.max(140, maxY - minY + extra3dH);
  state.camZoom = Math.max(0.14, Math.min(2.4, Math.min((availW * 0.88) / ww, (availH * 0.86) / wh)));
  const cx = (minX + maxX) * 0.5;
  const cy = (minY + maxY) * 0.5;
  const verticalShift = (topPad - bottomPad) * 0.5;
  if (state.is3D) {
    state.camX = 0;
    state.camY = verticalShift;
    state.targetYaw = 0.42;
    state.targetPitch = 0.94;
  } else {
    state.camX = -cx * state.camZoom;
    state.camY = -cy * state.camZoom + verticalShift;
  }
  state.camVelX = 0;
  state.camVelY = 0;
  state.camZoomVel = 0;
  state.camYawVel = 0;
  state.camPitchVel = 0;
}

function hitTestNode(sx, sy) {
  if (!state.snap) return null;
  const maxDepth = state.snap.max_depth || 0;
  let best = null;
  let bestScore = Infinity;
  for (const n of state.snap.nodes) {
    const wz = getDepthZ(n.depth, maxDepth);
    const [nx, ny, persp, cz] = project3D(n.x, n.y, wz);
    const rad = Math.max(11, n.radius * Math.max(0.55, Math.min(2.0, state.camZoom)) * persp) + 6;
    const d = Math.hypot(nx - sx, ny - sy);
    if (d <= rad) {
      // Slightly prefer nodes closer to camera in 3D when circles overlap
      const score = d - cz * 0.002 * state.dimBlend;
      if (score < bestScore) {
        bestScore = score;
        best = n;
      }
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
    btn.className = "cluster-item" + (state.highlightedClusterLabel === c.label ? " active" : "");
    btn.innerHTML = `<span class="cluster-swatch" style="background:rgb(${c.color.join(",")})"></span><span class="cluster-name"></span><span class="cluster-count">${c.node_count}</span>`;
    btn.querySelector(".cluster-name").textContent = c.label;
    btn.addEventListener("click", () => {
      state.highlightedClusterLabel = state.highlightedClusterLabel === c.label ? null : c.label;
      refreshSidebarFromSnapshot();
    });
    els.clusterList.appendChild(btn);
  }

  updateInspector();
}

function updateInspector() {
  const n = getSelectedNode();
  if (!n) {
    els.inspectorGroup.hidden = true;
    els.floatingInspector.hidden = true;
    return;
  }
  els.inspectorGroup.hidden = false;
  els.floatingInspector.hidden = false;
  const authorsHtml = n.authors?.length
    ? `<div class="inspector-meta"><strong>Authors:</strong> ${escapeHtml(n.authors.join(", "))}</div>`
    : "";
  const tagsHtml = n.tags?.length
    ? `<div class="inspector-tags">${n.tags.map((t) => `<span class="tag-chip">#${escapeHtml(t)}</span>`).join("")}</div>`
    : "";
  const linkBtn = n.url
    ? `<a class="btn btn-sm btn-accent" href="${escapeAttr(n.url)}" target="_blank" rel="noopener">Open DOI / Source ↗</a>`
    : "";

  const depthTag = `<span class="tag-chip" style="background:rgba(${getDepthColor(n.depth).join(",")},0.16);color:rgb(${getDepthColor(n.depth).join(",")})">${escapeHtml(getDepthLabel(n.depth))}</span>`;
  const html = `
    <div class="inspector-title">${escapeHtml(n.label)}</div>
    <div class="inspector-meta">${escapeHtml(n.kind)} • ${n.in_degree} in / ${n.out_degree} out</div>
    <div class="inspector-tags">${depthTag}</div>
    ${authorsHtml}
    ${tagsHtml}
    ${linkBtn}
  `;
  els.inspectorBody.innerHTML = html;
  els.floatingInspectorBody.innerHTML = html;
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
  const w = state.viewW;
  const h = state.viewH;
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

  // Resolve active focused node by stable key (never blacks out if re-indexed)
  const selNode = getSelectedNode();
  const selId = selNode ? selNode.id : null;
  const selHop1 = new Set();
  const selHop2 = new Set();
  if (selId !== null) {
    for (const e of snap.edges) {
      if (e.source === selId) selHop1.add(e.target);
      else if (e.target === selId) selHop1.add(e.source);
    }
    for (const e of snap.edges) {
      if (selHop1.has(e.source) && e.target !== selId && !selHop1.has(e.target)) {
        selHop2.add(e.target);
      }
      if (selHop1.has(e.target) && e.source !== selId && !selHop1.has(e.source)) {
        selHop2.add(e.source);
      }
    }
  }
  const hasSelectedFocus = selId !== null;

  // Compute hover 1-hop spotlight (only when no node is actively click-focused)
  const hoverNode = getHoveredNode();
  const hoverId = hoverNode ? hoverNode.id : null;
  const hoverSet = new Set();
  if (hoverId !== null && !hasSelectedFocus) {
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

  const hiClusterId = getHighlightedClusterId();

  // Track which clusters contain focused/matched nodes so unrelated bubbles dim during focus/search
  const activeBubbleClusters = new Set();
  if (hasSelectedFocus) {
    if (selNode) activeBubbleClusters.add(selNode.cluster_id);
    for (const nid of selHop1) {
      const n = snap.nodes[nid];
      if (n) activeBubbleClusters.add(n.cluster_id);
    }
  } else if (fq) {
    const activeSet = state.directOnly ? focusDirect : focusMatches;
    for (const nid of activeSet) {
      const n = snap.nodes[nid];
      if (n) activeBubbleClusters.add(n.cluster_id);
    }
  }

  const maxDepth = snap.max_depth || 0;
  const blend = state.dimBlend;

  // Precompute 3D projected coordinates for every node once per frame
  const projNodes = new Array(snap.nodes.length);
  const depthCounts = new Map();
  let minWX = Infinity, maxWX = -Infinity, minWY = Infinity, maxWY = -Infinity;
  for (let i = 0; i < snap.nodes.length; i++) {
    const n = snap.nodes[i];
    const d = n.depth || 0;
    depthCounts.set(d, (depthCounts.get(d) || 0) + 1);
    if (n.x < minWX) minWX = n.x;
    if (n.x > maxWX) maxWX = n.x;
    if (n.y < minWY) minWY = n.y;
    if (n.y > maxWY) maxWY = n.y;
    const wz = getDepthZ(d, maxDepth);
    const [sx, sy, persp, cz] = project3D(n.x, n.y, wz);
    projNodes[i] = { sx, sy, persp, cz, wz };
  }

  // Layer 0 (3D only): Translucent Horizontal Depth-Level Glass Planes
  if (blend > 0.03 && snap.nodes.length > 0) {
    const padX = Math.max(110, (maxWX - minWX) * 0.14);
    const padY = Math.max(110, (maxWY - minWY) * 0.14);
    const xMin = minWX - padX;
    const xMax = maxWX + padX;
    const yMin = minWY - padY;
    const yMax = maxWY + padY;

    const levels = [];
    for (let d = 0; d <= maxDepth; d++) {
      if (!depthCounts.has(d)) continue;
      const wz = getDepthZ(d, maxDepth);
      const [, , , centerCz] = project3D((xMin + xMax) * 0.5, (yMin + yMax) * 0.5, wz);
      levels.push({ d, wz, centerCz, count: depthCounts.get(d) || 0 });
    }
    // Paint farthest depth shelf first
    levels.sort((a, b) => a.centerCz - b.centerCz);

    for (const lv of levels) {
      const [lr, lg, lb] = getDepthColor(lv.d);
      const c0 = project3D(xMin, yMin, lv.wz);
      const c1 = project3D(xMax, yMin, lv.wz);
      const c2 = project3D(xMax, yMax, lv.wz);
      const c3 = project3D(xMin, yMax, lv.wz);

      ctx.save();
      ctx.beginPath();
      ctx.moveTo(c0[0], c0[1]);
      ctx.lineTo(c1[0], c1[1]);
      ctx.lineTo(c2[0], c2[1]);
      ctx.lineTo(c3[0], c3[1]);
      ctx.closePath();

      ctx.fillStyle = `rgba(${lr},${lg},${lb},${(0.055 * blend).toFixed(3)})`;
      ctx.fill();
      ctx.strokeStyle = `rgba(${lr},${lg},${lb},${(0.32 * blend).toFixed(3)})`;
      ctx.lineWidth = 1.25;
      ctx.stroke();

      // Subtle architectural grid lines on each level plane
      ctx.strokeStyle = `rgba(${lr},${lg},${lb},${(0.08 * blend).toFixed(3)})`;
      ctx.lineWidth = 0.8;
      const gridSteps = 4;
      for (let g = 1; g < gridSteps; g++) {
        const t = g / gridSteps;
        const gx = xMin + (xMax - xMin) * t;
        const gy = yMin + (yMax - yMin) * t;
        const a = project3D(gx, yMin, lv.wz);
        const b = project3D(gx, yMax, lv.wz);
        ctx.beginPath();
        ctx.moveTo(a[0], a[1]);
        ctx.lineTo(b[0], b[1]);
        ctx.stroke();

        const p = project3D(xMin, gy, lv.wz);
        const q = project3D(xMax, gy, lv.wz);
        ctx.beginPath();
        ctx.moveTo(p[0], p[1]);
        ctx.lineTo(q[0], q[1]);
        ctx.stroke();
      }

      // Glowing Level Badge pinned to the left corner of each plane
      const anchor = c0[0] <= c3[0] ? c0 : c3;
      const badge = `${getDepthLabel(lv.d)} (${lv.count})`;
      ctx.font = "600 11.5px Inter, system-ui, sans-serif";
      const tw = ctx.measureText(badge).width;
      const bw = tw + 18;
      const bh = 22;
      const bx = anchor[0] + 6;
      const by = anchor[1] - bh * 0.5;

      ctx.globalAlpha = Math.min(1, blend * 1.15);
      ctx.beginPath();
      ctx.roundRect(bx, by, bw, bh, 11);
      ctx.fillStyle = "rgba(13, 17, 25, 0.9)";
      ctx.fill();
      ctx.strokeStyle = `rgba(${lr},${lg},${lb},0.68)`;
      ctx.lineWidth = 1.1;
      ctx.stroke();

      ctx.fillStyle = `rgb(${lr},${lg},${lb})`;
      ctx.textAlign = "left";
      ctx.textBaseline = "middle";
      ctx.fillText(badge, bx + 9, by + bh * 0.5 + 0.5);
      ctx.restore();
    }
  }

  // Compute average Z plane per cluster so cluster bubbles sit neatly on their 3D level
  const clusterAvgZ = new Map();
  if (blend > 0.01) {
    const sums = new Map();
    const cnts = new Map();
    for (let i = 0; i < snap.nodes.length; i++) {
      const cid = snap.nodes[i].cluster_id;
      sums.set(cid, (sums.get(cid) || 0) + projNodes[i].wz);
      cnts.set(cid, (cnts.get(cid) || 0) + 1);
    }
    for (const [cid, sum] of sums.entries()) {
      clusterAvgZ.set(cid, sum / (cnts.get(cid) || 1));
    }
  }

  // Layer 1: Cluster Background Bubbles
  for (const b of snap.bubbles || []) {
    if (!b.polygon || b.polygon.length < 3) continue;
    const [r, g, bl] = b.color;
    const focused = hiClusterId === b.cluster_id;
    let dimmed = hiClusterId !== null && !focused;
    if (hasSelectedFocus || fq) {
      dimmed = !activeBubbleClusters.has(b.cluster_id);
    }

    const bz = clusterAvgZ.get(b.cluster_id) || 0;
    const pts = b.polygon.map(([px, py]) => worldToScreen(px, py, bz));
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

    const fillAlpha = hasSelectedFocus
      ? (dimmed ? 0.025 : 0.07)
      : focused
        ? 0.18
        : dimmed
          ? 0.035
          : blend > 0.2 ? 0.075 : 0.11;
    const strokeAlpha = hasSelectedFocus
      ? (dimmed ? 0.12 : 0.34)
      : focused
        ? 0.85
        : dimmed
          ? 0.16
          : 0.48;

    ctx.fillStyle = `rgba(${r},${g},${bl},${fillAlpha})`;
    ctx.fill();
    ctx.save();
    ctx.setLineDash([6, 4]);
    ctx.strokeStyle = `rgba(${r},${g},${bl},${strokeAlpha})`;
    ctx.lineWidth = focused ? 2.1 : 1.4;
    ctx.stroke();
    ctx.restore();

    // Cluster tag pill at top crown
    const [lx, ly] = worldToScreen(b.label_pos[0], b.label_pos[1], bz);
    const badge = `${b.label} (${b.node_count})`;
    ctx.font = "600 12px Inter, system-ui, sans-serif";
    const tw = ctx.measureText(badge).width;
    const pw = Math.max(60, tw + 20);
    const ph = 22;
    const px = lx - pw * 0.5;
    const py = ly - ph * 0.65;

    ctx.beginPath();
    ctx.roundRect(px, py, pw, ph, 11);
    ctx.fillStyle = `rgba(13, 17, 25, ${dimmed ? 0.38 : 0.92})`;
    ctx.fill();
    ctx.strokeStyle = `rgba(${r},${g},${bl},${dimmed ? 0.2 : 0.78})`;
    ctx.lineWidth = 1.2;
    ctx.stroke();

    ctx.fillStyle = `rgba(${r},${g},${bl},${dimmed ? 0.32 : 0.98})`;
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.fillText(badge, lx, py + ph * 0.5 + 0.5);
  }

  // Layer 2: Edges (depth-sorted in 3D with graceful inter-level curves)
  const nodeMap = snap.nodes;
  const edgeOrder = snap.edges.map((e, idx) => {
    const ps = projNodes[e.source];
    const pt = projNodes[e.target];
    return { e, idx, cz: ps && pt ? (ps.cz + pt.cz) * 0.5 : 0 };
  });
  if (blend > 0.02) {
    edgeOrder.sort((a, b) => a.cz - b.cz);
  }

  for (const { e } of edgeOrder) {
    const src = nodeMap[e.source];
    const dst = nodeMap[e.target];
    const ps = projNodes[e.source];
    const pt = projNodes[e.target];
    if (!src || !dst || !ps || !pt) continue;

    const x0 = ps.sx, y0 = ps.sy;
    const x1 = pt.sx, y1 = pt.sy;
    const crossLevel = blend > 0.05 && (src.depth || 0) !== (dst.depth || 0);
    const [r, g, b] = crossLevel ? getDepthColor(dst.depth || 0) : e.color;

    const isSelHop1Edge =
      hasSelectedFocus && (e.source === selId || e.target === selId);
    const isSelHop2Edge =
      hasSelectedFocus &&
      !isSelHop1Edge &&
      ((selHop1.has(e.source) && (selHop1.has(e.target) || selHop2.has(e.target))) ||
        (selHop1.has(e.target) && (selHop1.has(e.source) || selHop2.has(e.source))));
    const isHot = !hasSelectedFocus && hoverId !== null && (e.source === hoverId || e.target === hoverId);
    const isFocusEdge = !hasSelectedFocus && fq && (focusMatches.has(e.source) || focusMatches.has(e.target));
    const inHiCluster =
      hiClusterId !== null &&
      src.cluster_id === hiClusterId &&
      dst.cluster_id === hiClusterId;

    let alpha = crossLevel ? 0.36 : e.same_cluster ? 0.44 : 0.28;
    if (hasSelectedFocus) {
      if (isSelHop1Edge) alpha = 0.92;
      else if (isSelHop2Edge) alpha = 0.52;
      else alpha = 0.05;
    } else if (isHot || isFocusEdge) {
      alpha = 0.88;
    } else if (hoverId !== null || fq) {
      alpha = 0.08;
    } else if (hiClusterId !== null) {
      alpha = inHiCluster ? 0.68 : 0.1;
    }

    const lw = Math.min(
      3.4,
      (1.0 + Math.max(0, e.weight - 1) * 0.35 + (e.bidirectional ? 0.45 : 0)) *
        (isSelHop1Edge || isHot || isFocusEdge ? 1.45 : isSelHop2Edge ? 1.05 : 1.0)
    );

    const dx = x1 - x0;
    const dy = y1 - y0;
    const dist = Math.hypot(dx, dy) || 1;
    let mx, my;
    if (crossLevel) {
      // Graceful 3D arch connecting different depth shelves
      const midW = project3D(
        (src.x + dst.x) * 0.5,
        (src.y + dst.y) * 0.5,
        (ps.wz + pt.wz) * 0.5 + 22 * blend
      );
      mx = midW[0] - (dy / dist) * dist * 0.06;
      my = midW[1] + (dx / dist) * dist * 0.06;
    } else {
      const curve = e.same_cluster ? dist * 0.05 : dist * 0.08;
      mx = (x0 + x1) * 0.5 - (dy / dist) * curve;
      my = (y0 + y1) * 0.5 + (dx / dist) * curve;
    }

    ctx.beginPath();
    ctx.moveTo(x0, y0);
    ctx.quadraticCurveTo(mx, my, x1, y1);
    ctx.strokeStyle = `rgba(${r},${g},${b},${alpha})`;
    ctx.lineWidth = lw;
    ctx.stroke();

    if (state.showArrows && !e.bidirectional && dist > 18) {
      const dstRad = dst.radius * Math.max(0.55, Math.min(2.0, state.camZoom)) * pt.persp + 3.5;
      const tx = x1 - mx;
      const ty = y1 - my;
      const tlen = Math.hypot(tx, ty) || 1;
      const ux = tx / tlen;
      const uy = ty / tlen;
      const tipX = x1 - ux * dstRad;
      const tipY = y1 - uy * dstRad;
      const al = Math.max(5, Math.min(10, 6.5 * state.camZoom * pt.persp));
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

  // Layer 3A: Nodes (painter's order back-to-front in 3D, all shapes drawn before labels)
  const maxIn = Math.max(1, ...snap.nodes.map((n) => n.in_degree));
  const labelQueue = [];
  const nodeOrder = snap.nodes.map((n, i) => ({ n, p: projNodes[i] }));
  if (blend > 0.02) {
    nodeOrder.sort((a, b) => a.p.cz - b.p.cz);
  }

  for (const { n, p } of nodeOrder) {
    const cx = p.sx;
    const cy = p.sy;
    const rad = n.radius * Math.max(0.55, Math.min(2.0, state.camZoom)) * p.persp;
    const [r, g, b] = n.color;

    const isHover = hoverId === n.id;
    const isSel = selId === n.id;
    const isHop1 = hasSelectedFocus && selHop1.has(n.id);
    const isHop2 = hasSelectedFocus && selHop2.has(n.id);
    const isFocusHit = focusMatches.has(n.id);
    const isFocusDir = focusDirect.has(n.id);

    let dimmed = false;
    let alpha = 1.0;
    if (hasSelectedFocus) {
      if (isSel || isHop1) {
        alpha = 1.0;
      } else if (isHop2) {
        alpha = 0.78;
      } else {
        dimmed = true;
        alpha = 0.12;
      }
    } else if (hoverId !== null) {
      dimmed = !hoverSet.has(n.id);
      alpha = dimmed ? 0.18 : 1.0;
    } else if (fq) {
      dimmed = state.directOnly ? !isFocusDir : !isFocusHit;
      alpha = dimmed ? 0.18 : 1.0;
    } else if (hiClusterId !== null) {
      dimmed = n.cluster_id !== hiClusterId;
      alpha = dimmed ? 0.18 : 1.0;
    }

    // Subtle atmospheric depth cueing in 3D for far-away background nodes
    if (!dimmed && !isSel && !isHover && blend > 0.1) {
      const depthCue = Math.max(0.68, Math.min(1.0, 0.84 + (p.persp - 0.85) * 0.55));
      alpha *= depthCue;
    }

    // Outer highlight ring
    if (isSel) {
      ctx.beginPath();
      ctx.arc(cx, cy, rad + 6.0, 0, Math.PI * 2);
      ctx.strokeStyle = "#ffffff";
      ctx.lineWidth = 2.4;
      ctx.stroke();
      ctx.beginPath();
      ctx.arc(cx, cy, rad + 10.5, 0, Math.PI * 2);
      ctx.strokeStyle = `rgba(${r},${g},${b},0.45)`;
      ctx.lineWidth = 1.6;
      ctx.stroke();
    } else if (isHover || isFocusHit) {
      ctx.beginPath();
      ctx.arc(cx, cy, rad + 4.5, 0, Math.PI * 2);
      ctx.strokeStyle = isFocusHit ? "#ffd452" : "rgba(255,255,255,0.88)";
      ctx.lineWidth = 2.0;
      ctx.stroke();
    } else if (isHop1) {
      ctx.beginPath();
      ctx.arc(cx, cy, rad + 3.5, 0, Math.PI * 2);
      ctx.strokeStyle = `rgba(${r},${g},${b},0.65)`;
      ctx.lineWidth = 1.4;
      ctx.stroke();
    } else if (!dimmed && !hasSelectedFocus && n.in_degree >= 2 && n.in_degree * 2 >= maxIn) {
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

    // Queue label for Layer 3B (drawn on top of all nodes with priority-ordered collision culling)
    let showLabel = false;
    if (hasSelectedFocus) {
      showLabel = isSel || isHop1 || isHop2 || isHover;
    } else {
      const forceLabel = isHover || isFocusHit || (fq && isFocusDir) || (hoverId !== null && hoverSet.has(n.id));
      showLabel =
        forceLabel ||
        (state.showLabels && !dimmed && (state.camZoom >= 0.45 || n.in_degree * 2 >= maxIn));
    }

    if (showLabel) {
      const priority = isSel
        ? 1000
        : isHover
          ? 900
          : isFocusHit
            ? 850
            : isHop1
              ? 700 + n.in_degree
              : isHop2
                ? 400 + n.in_degree
                : n.in_degree * 10 + n.degree;
      labelQueue.push({ n, cx, cy, rad, isSel, isHover, isHop1, isHop2, isFocusHit, priority });
    }
  }

  // Layer 3B: Crisp Labels Above All Nodes (highest-priority labels always win collisions)
  labelQueue.sort((a, b) => b.priority - a.priority);
  const placedBoxes = [];
  ctx.textAlign = "center";
  ctx.textBaseline = "top";

  for (const item of labelQueue) {
    const { n, cx, cy, rad, isSel, isHover, isHop1, isHop2, isFocusHit } = item;
    const fontSize = isSel
      ? 13.5
      : isHop1 || isHover
        ? 12.0
        : isHop2
          ? 10.5
          : Math.max(9.5, Math.min(13, 10.5 * state.camZoom));
    ctx.font = `${isSel ? 700 : isHop1 || isHover ? 600 : 400} ${fontSize}px Inter, system-ui, sans-serif`;
    const ly = cy + rad + 6;
    const textW = ctx.measureText(n.label).width;
    const box = [cx - textW * 0.5 - 4, ly - 1, cx + textW * 0.5 + 4, ly + fontSize + 3];

    // Always draw selected, hovered, focus-matched, and hop-1 labels; cull overlapping background/hop-2 labels
    const mustDraw = isSel || isHover || isFocusHit || isHop1;
    if (!mustDraw) {
      let overlaps = false;
      for (const b of placedBoxes) {
        if (box[0] < b[2] && box[2] > b[0] && box[1] < b[3] && box[3] > b[1]) {
          overlaps = true;
          break;
        }
      }
      if (overlaps) continue;
    }
    placedBoxes.push(box);

    ctx.save();
    ctx.globalAlpha = isHop2 ? 0.85 : 1.0;
    ctx.lineWidth = 3.4;
    ctx.strokeStyle = "rgba(11,15,23,0.92)";
    ctx.strokeText(n.label, cx, ly);
    ctx.fillStyle = isSel
      ? "#ffffff"
      : isFocusHit
        ? "#ffe073"
        : n.kind === "Citation"
          ? "#f8d686"
          : n.kind === "Url"
            ? "#94e2dc"
            : "#e6edf3";
    ctx.fillText(n.label, cx, ly);
    ctx.restore();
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

  // Smooth 2D <-> 3D morph animation & weighted 3D orbit inertia
  const step60 = dtSec * 60;
  const targetBlend = state.is3D ? 1 : 0;
  const blendLerp = 1 - Math.pow(0.84, step60);
  if (Math.abs(state.dimBlend - targetBlend) > 0.001) {
    state.dimBlend += (targetBlend - state.dimBlend) * blendLerp;
  } else {
    state.dimBlend = targetBlend;
  }

  if (state.is3D) {
    if (!state.isOrbiting) {
      if (Math.abs(state.camYawVel) > 0.0001 || Math.abs(state.camPitchVel) > 0.0001) {
        state.targetYaw += state.camYawVel * step60;
        state.targetPitch = Math.max(0.18, Math.min(1.42, state.targetPitch + state.camPitchVel * step60));
        const orbitFriction = Math.pow(0.9, step60);
        state.camYawVel *= orbitFriction;
        state.camPitchVel *= orbitFriction;
      } else {
        state.camYawVel = 0;
        state.camPitchVel = 0;
      }
    }
    state.camYaw += (state.targetYaw - state.camYaw) * blendLerp;
    state.camPitch += (state.targetPitch - state.camPitch) * blendLerp;
  } else {
    state.camYaw += (0 - state.camYaw) * blendLerp;
    state.camPitch += (0 - state.camPitch) * blendLerp;
    if (Math.abs(state.camYaw) < 0.0005) state.camYaw = 0;
    if (Math.abs(state.camPitch) < 0.0005) state.camPitch = 0;
  }

  // Weighted camera pan drift & smooth zoom inertia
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
    const anchor = state.camZoomAnchor || [state.viewW * 0.5, state.viewH * 0.5];
    zoomAround(anchor[0], anchor[1], Math.exp(state.camZoomVel * step60));
    state.camZoomVel *= Math.pow(0.84, step60);
  } else {
    state.camZoomVel = 0;
  }

  if (state.wasm) {
    let draggedThisFrame = false;
    if (state.pendingDrag && state.draggingNodeKey !== null) {
      const dragNode = state.nodeByKey.get(state.draggingNodeKey);
      if (dragNode) {
        const [wx, wy] = state.pendingDrag;
        const prev = state.lastDragWorld || [dragNode.x, dragNode.y];
        state.wasm.dragNode(dragNode.id, wx, wy, wx - prev[0], wy - prev[1]);
        state.lastDragWorld = [wx, wy];
        draggedThisFrame = true;
      }
      state.pendingDrag = null;
    }

    if (state.organicMotion) {
      state.organicTime += dtSec;
    }
    const energy = state.wasm.stepPhysics(state.organicMotion ? 0.45 : 0.55, state.organicTime);
    const hasNodes = (state.snap?.nodes?.length || 0) > 0;
    if ((hasNodes && (state.organicMotion || energy > 0.015)) || draggedThisFrame || !state.snap) {
      setSnapshot(state.wasm.getSnapshot());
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

function positionTooltip(sx, sy) {
  const pad = 14;
  const tw = els.tooltip.offsetWidth || 240;
  const th = els.tooltip.offsetHeight || 72;
  let left = sx + 16;
  let top = sy + 14;
  if (left + tw > state.viewW - pad) left = Math.max(pad, sx - tw - 14);
  if (top + th > state.viewH - pad) top = Math.max(pad, sy - th - 14);
  els.tooltip.style.left = `${left}px`;
  els.tooltip.style.top = `${top}px`;
}

function setupCanvasInteractions() {
  const canvas = els.canvas;
  const DRAG_DEADZONE = 5;

  canvas.addEventListener("contextmenu", (e) => {
    if (state.is3D) e.preventDefault();
  });

  canvas.addEventListener("pointerdown", (e) => {
    const isPrimary = e.button === 0;
    const isRightPan3D = state.is3D && e.button === 2;
    if (!isPrimary && !isRightPan3D) return;
    const rect = canvas.getBoundingClientRect();
    const sx = e.clientX - rect.left;
    const sy = e.clientY - rect.top;
    const hit = isPrimary ? hitTestNode(sx, sy) : null;
    state.lastPointer = [sx, sy];
    state.pointerDownPos = [sx, sy];
    // Arrest any ongoing drift immediately on grab for crisp tactile control
    state.camVelX = 0;
    state.camVelY = 0;
    state.camZoomVel = 0;
    state.camYawVel = 0;
    state.camPitchVel = 0;

    if (hit) {
      state.dragCandidateKey = hit.key || String(hit.id);
      state.draggingNodeKey = null;
      state.dragActivated = false;
      state.pendingDrag = null;
      state.lastDragWorld = [hit.x, hit.y];
      canvas.setPointerCapture(e.pointerId);
      canvas.style.cursor = "grabbing";
    } else if (state.is3D && isPrimary && !e.shiftKey) {
      // Left-drag background in 3D mode orbits smoothly around the citation tower
      state.isOrbiting = true;
      state.panMoved = false;
      state.lastPanTime = performance.now();
      canvas.setPointerCapture(e.pointerId);
      canvas.style.cursor = "grabbing";
    } else {
      state.isPanning = true;
      state.panMoved = false;
      state.lastPanTime = performance.now();
      canvas.setPointerCapture(e.pointerId);
      canvas.style.cursor = "grabbing";
    }
  });

  canvas.addEventListener("pointermove", (e) => {
    const rect = canvas.getBoundingClientRect();
    const sx = e.clientX - rect.left;
    const sy = e.clientY - rect.top;

    if (state.dragCandidateKey !== null && state.wasm) {
      if (!state.dragActivated && state.pointerDownPos) {
        const moved = Math.hypot(sx - state.pointerDownPos[0], sy - state.pointerDownPos[1]);
        if (moved >= DRAG_DEADZONE) {
          state.dragActivated = true;
          state.draggingNodeKey = state.dragCandidateKey;
          els.tooltip.hidden = true;
        }
      }
      if (state.dragActivated && state.draggingNodeKey !== null) {
        const dn = state.nodeByKey.get(state.draggingNodeKey);
        const planeZ = dn ? getDepthZ(dn.depth, state.snap?.max_depth || 0) : 0;
        state.pendingDrag = screenToWorld(sx, sy, planeZ);
      }
      return;
    }

    if (state.isOrbiting && state.lastPointer) {
      const dx = sx - state.lastPointer[0];
      const dy = sy - state.lastPointer[1];
      if (!state.panMoved && state.pointerDownPos) {
        const total = Math.hypot(sx - state.pointerDownPos[0], sy - state.pointerDownPos[1]);
        if (total >= DRAG_DEADZONE) state.panMoved = true;
      }
      if (state.panMoved) {
        const dyaw = dx * 0.0068;
        const dpitch = dy * 0.0058;
        state.targetYaw += dyaw;
        state.targetPitch = Math.max(0.18, Math.min(1.42, state.targetPitch + dpitch));
        state.camYaw = state.targetYaw;
        state.camPitch = state.targetPitch;
        state.camYawVel = state.camYawVel * 0.5 + dyaw * 0.5;
        state.camPitchVel = state.camPitchVel * 0.5 + dpitch * 0.5;
        state.lastPanTime = performance.now();
      }
      state.lastPointer = [sx, sy];
      return;
    }

    if (state.isPanning && state.lastPointer) {
      const dx = sx - state.lastPointer[0];
      const dy = sy - state.lastPointer[1];
      if (!state.panMoved && state.pointerDownPos) {
        const total = Math.hypot(sx - state.pointerDownPos[0], sy - state.pointerDownPos[1]);
        if (total >= DRAG_DEADZONE) state.panMoved = true;
      }
      if (state.panMoved) {
        state.camX += dx;
        state.camY += dy;
        state.camVelX = state.camVelX * 0.52 + dx * 0.48;
        state.camVelY = state.camVelY * 0.52 + dy * 0.48;
        state.lastPanTime = performance.now();
      }
      state.lastPointer = [sx, sy];
      return;
    }

    const hit = hitTestNode(sx, sy);
    state.hoveredNodeKey = hit ? hit.key || String(hit.id) : null;
    canvas.style.cursor = hit ? "grab" : "default";
    if (hit) {
      const dColor = getDepthColor(hit.depth).join(",");
      const depthRow = `<div style="color:rgb(${dColor});font-size:11px;margin-top:2px;">${escapeHtml(getDepthLabel(hit.depth))}</div>`;
      const authors = hit.authors?.length ? `<div style="color:#9db2ce;margin-top:3px;">${escapeHtml(hit.authors.slice(0, 4).join(", "))}</div>` : "";
      const tags = hit.tags?.length ? `<div style="color:#7cb8ff;margin-top:3px;">${hit.tags.slice(0, 5).map((t) => "#" + escapeHtml(t)).join(" ")}</div>` : "";
      els.tooltip.innerHTML = `<div style="font-weight:700">${escapeHtml(hit.label)}</div><div style="color:#8b9bb4">${hit.in_degree} in / ${hit.out_degree} out • ${escapeHtml(hit.kind)}</div>${depthRow}${authors}${tags}`;
      els.tooltip.hidden = false;
      positionTooltip(sx, sy);
    } else {
      els.tooltip.hidden = true;
    }
  });

  canvas.addEventListener("pointerleave", () => {
    if (!state.isPanning && !state.isOrbiting && state.dragCandidateKey === null) {
      state.hoveredNodeKey = null;
      els.tooltip.hidden = true;
    }
  });

  const endPointer = () => {
    if (state.dragCandidateKey !== null) {
      if (state.dragActivated && state.draggingNodeKey !== null && state.wasm) {
        const dragged = state.nodeByKey.get(state.draggingNodeKey);
        if (dragged) state.wasm.releaseNode(dragged.id);
      } else {
        // Pure click on a node (< deadzone): toggle 2-hop focus on/off cleanly
        state.selectedNodeKey =
          state.selectedNodeKey === state.dragCandidateKey ? null : state.dragCandidateKey;
        updateInspector();
      }
    }

    if (state.isPanning || state.isOrbiting) {
      if (!state.panMoved) {
        // Short click on empty canvas clears node focus & cluster highlight with zero drift
        state.camVelX = 0;
        state.camVelY = 0;
        state.camYawVel = 0;
        state.camPitchVel = 0;
        let changed = false;
        if (state.selectedNodeKey !== null) {
          state.selectedNodeKey = null;
          updateInspector();
          changed = true;
        }
        if (state.highlightedClusterLabel !== null) {
          state.highlightedClusterLabel = null;
          changed = true;
        }
        if (changed) refreshSidebarFromSnapshot();
      } else {
        const idleMs = performance.now() - state.lastPanTime;
        if (idleMs > 90) {
          state.camVelX = 0;
          state.camVelY = 0;
          state.camYawVel = 0;
          state.camPitchVel = 0;
        } else if (state.isPanning) {
          const maxV = 34;
          const mag = Math.hypot(state.camVelX, state.camVelY);
          if (mag > maxV) {
            state.camVelX = (state.camVelX / mag) * maxV;
            state.camVelY = (state.camVelY / mag) * maxV;
          }
        } else if (state.isOrbiting) {
          state.camYawVel = Math.max(-0.045, Math.min(0.045, state.camYawVel));
          state.camPitchVel = Math.max(-0.035, Math.min(0.035, state.camPitchVel));
        }
      }
    }

    state.dragCandidateKey = null;
    state.draggingNodeKey = null;
    state.dragActivated = false;
    state.pendingDrag = null;
    state.lastDragWorld = null;
    state.pointerDownPos = null;
    state.isPanning = false;
    state.isOrbiting = false;
    state.panMoved = false;
    state.lastPointer = null;
    canvas.style.cursor = getHoveredNode() ? "grab" : "default";
  };
  canvas.addEventListener("pointerup", endPointer);
  canvas.addEventListener("pointercancel", endPointer);

  // Escape clears focus; "3" toggles 2D <-> 3D cleanly when not typing in an input
  window.addEventListener("keydown", (e) => {
    const tag = document.activeElement?.tagName;
    const isTyping = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
    if (e.key === "Escape") {
      if (isTyping) {
        document.activeElement.blur();
        return;
      }
      let changed = false;
      if (state.selectedNodeKey !== null) {
        state.selectedNodeKey = null;
        updateInspector();
        changed = true;
      }
      if (state.highlightedClusterLabel !== null) {
        state.highlightedClusterLabel = null;
        changed = true;
      }
      if (changed) refreshSidebarFromSnapshot();
    } else if (e.key === "3" && !isTyping && !e.ctrlKey && !e.metaKey && !e.altKey) {
      set3DMode(!state.is3D);
    }
  });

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

  // Trackpad pinch-to-zoom, smooth two-finger pan, and mouse wheel zoom (Firefox deltaMode-safe)
  canvas.addEventListener(
    "wheel",
    (e) => {
      e.preventDefault();
      const rect = canvas.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;

      // Normalize Firefox line/page scroll modes to pixel deltas
      let dx = e.deltaX;
      let dy = e.deltaY;
      if (e.deltaMode === 1) {
        dx *= 18;
        dy *= 18;
      } else if (e.deltaMode === 2) {
        dx *= state.viewH * 0.85;
        dy *= state.viewH * 0.85;
      }

      if (e.ctrlKey || e.metaKey) {
        // Trackpad pinch gesture or Ctrl+scroll: zoom smoothly around cursor without double-overshoot
        const deltaLog = Math.max(-0.22, Math.min(0.22, -dy * 0.008));
        zoomAround(sx, sy, Math.exp(deltaLog));
        state.camZoomAnchor = [sx, sy];
        state.camZoomVel = Math.max(-0.025, Math.min(0.025, deltaLog * 0.14));
      } else if (Math.abs(dx) > 0.5) {
        // Two-finger trackpad pan: move immediately with subtle weighted settle (no 5x overshoot)
        state.camX -= dx;
        state.camY -= dy;
        const clampV = (v) => Math.max(-18, Math.min(18, v));
        state.camVelX = clampV(state.camVelX * 0.35 - dx * 0.14);
        state.camVelY = clampV(state.camVelY * 0.35 - dy * 0.14);
      } else {
        // Vertical mouse wheel or vertical scroll -> smooth weighted zoom around cursor
        const impulse = Math.max(-0.2, Math.min(0.2, -dy * 0.0018));
        zoomAround(sx, sy, Math.exp(impulse * 0.78));
        state.camZoomAnchor = [sx, sy];
        state.camZoomVel = Math.max(-0.03, Math.min(0.03, impulse * 0.16));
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
    const ratio = e.scale / lastGestureScale;
    lastGestureScale = e.scale;
    zoomAround(state.viewW * 0.5, state.viewH * 0.5, ratio);
  });

  // Dropping files onto the canvas ingests them cleanly instead of navigating the tab away
  window.addEventListener("dragover", (e) => e.preventDefault());
  window.addEventListener("drop", (e) => {
    if (!e.target?.closest?.("#dropzone") && !e.target?.closest?.("#center-search-form")) {
      e.preventDefault();
    }
  });
  els.canvasWrap.addEventListener("dragover", (e) => {
    e.preventDefault();
    els.canvasWrap.classList.add("dragover");
  });
  els.canvasWrap.addEventListener("dragleave", (e) => {
    if (!els.canvasWrap.contains(e.relatedTarget)) {
      els.canvasWrap.classList.remove("dragover");
    }
  });
  els.canvasWrap.addEventListener("drop", async (e) => {
    e.preventDefault();
    els.canvasWrap.classList.remove("dragover");
    const { files, fromFolder } = await extractFilesFromDataTransfer(e.dataTransfer);
    if (files.length > 0) {
      ingestUploadedFilesIntoCurrentGraph(files, state.isSampleGraph, fromFolder);
    }
  });
}

// ============================================================
// PDF Client-Side Extraction (Lazy PDF.js with Line Reconstruction)
// ============================================================

let pdfJsPromise = null;
async function getPdfJsLib() {
  if (window.pdfjsLib) return window.pdfjsLib;
  if (!pdfJsPromise) {
    pdfJsPromise = Promise.race([
      import("https://cdnjs.cloudflare.com/ajax/libs/pdf.js/4.2.67/pdf.min.mjs"),
      new Promise((_, reject) => setTimeout(() => reject(new Error("PDF.js timeout")), 6000)),
    ]).catch(() => null);
  }
  return pdfJsPromise;
}

async function extractTextFromPdfFile(file) {
  const buf = await file.arrayBuffer();
  const pdfjs = await getPdfJsLib();
  if (pdfjs) {
    let pdf = null;
    try {
      // Pass a cloned Uint8Array with disableWorker:true to avoid ArrayBuffer detachment & cross-origin worker SecurityError
      const copy = new Uint8Array(buf.slice(0));
      pdf = await pdfjs.getDocument({ data: copy, disableWorker: true }).promise;
      let fullText = "";
      const maxPages = Math.min(pdf.numPages, 40);
      for (let p = 1; p <= maxPages; p++) {
        const page = await pdf.getPage(p);
        const tc = await page.getTextContent();
        let pageLines = [];
        let curLine = "";
        let prevY = null;
        for (const it of tc.items || []) {
          const str = typeof it.str === "string" ? it.str : "";
          const y = Array.isArray(it.transform) ? it.transform[5] : prevY;
          if (prevY !== null && y !== null && Math.abs(y - prevY) > 3.2) {
            if (curLine.trim()) pageLines.push(curLine.trim());
            curLine = str;
          } else {
            curLine += curLine && str && !curLine.endsWith(" ") && !str.startsWith(" ") ? " " + str : str;
          }
          if (it.hasEOL) {
            if (curLine.trim()) pageLines.push(curLine.trim());
            curLine = "";
            prevY = null;
          } else {
            prevY = y;
          }
        }
        if (curLine.trim()) pageLines.push(curLine.trim());
        fullText += pageLines.join("\n") + "\n\n";
      }
      if (fullText.trim().length > 40) return fullText;
    } catch {
      // Fall through to raw ASCII byte scan
    } finally {
      if (pdf) {
        try {
          await pdf.destroy();
        } catch {}
      }
    }
  }
  // Fallback ASCII string extraction from untouched `buf`
  const raw = new TextDecoder("latin1").decode(new Uint8Array(buf));
  const chunks = raw.match(/[\x20-\x7E]{6,}/g) || [];
  return chunks.join("\n");
}

// ============================================================
// Concurrent Streaming Fetcher (DOIs/URLs + Citation Depth)
// ============================================================

function abortActiveFetch() {
  state.loadGen++;
  if (state.activeAbort) {
    state.activeAbort.abort();
    state.activeAbort = null;
  }
}

function clearFocusQuery() {
  state.focusQuery = "";
  els.inputFocus.value = "";
}

function ensureSinglePaperSourcesVisible() {
  if (parseInt(els.rngMinCite.value, 10) > 1) {
    els.rngMinCite.value = "1";
    els.valMinCite.textContent = "1";
    state.wasm.setConfig({ min_shared_citations: 1 });
  }
}

async function streamRemoteRefs(refs, depth = 1) {
  if (!refs.length) return;
  abortActiveFetch();
  const controller = new AbortController();
  state.activeAbort = controller;
  const signal = controller.signal;

  // Never leave stale search dimming active when adding new papers
  clearFocusQuery();
  state.isSampleGraph = false;
  if (refs.length === 1) {
    ensureSinglePaperSourcesVisible();
  }

  let loadedCount = 0;
  let doneCount = 0;
  const resolvedWorks = [];

  setLoading(
    true,
    `Loading ${refs.length} paper${refs.length === 1 ? "" : "s"}…`,
    "Fetching concurrently — papers appear one by one",
    true
  );

  try {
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
          setSnapshot(state.wasm.getSnapshot());
          loadedCount++;
          if (loadedCount === 1) fitToView();
          refreshSidebarFromSnapshot();
        }
        if (!signal.aborted && state.activeAbort === controller) {
          setLoading(
            true,
            `Streaming papers (${doneCount}/${refs.length})…`,
            `Added ${loadedCount} paper${loadedCount === 1 ? "" : "s"} into the live graph`,
            true
          );
        }
      },
      signal
    );

    if (!signal.aborted && depth > 1 && resolvedWorks.length > 0) {
      await streamCitationDepth(depth, resolvedWorks, signal);
    }
  } finally {
    if (state.activeAbort === controller) {
      state.activeAbort = null;
      setLoading(false);
    }
    if (state.snap) refreshSidebarFromSnapshot();
  }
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

  try {
    if (seedWorksInput && seedWorksInput.length > 0) {
      for (const w of seedWorksInput) {
        const id = shortOaId(w.id);
        visited.add(id);
        frontier.push(w);
      }
    } else if (state.seededWorks.size > 0) {
      for (const [id, w] of state.seededWorks.entries()) {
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
          if (!work && !node.url && !signal.aborted) {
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
              state.seededWorks.set(id, work);
              frontier.push(work);
            }
          }
        },
        signal
      );
    }

    if (frontier.length === 0 && !signal.aborted) {
      showToast("Could not resolve seed papers on OpenAlex for citation depth expansion.");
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
              // Resolve citation titles for intermediate hops; at the deepest hop, keep only resolved cross-links to avoid raw "W..." leaf stubs
              const isLeafDepth = d === targetDepth;
              const payload = await convertWorkToPaperPayload(w, id, signal, !isLeafDepth);
              if (signal.aborted) return;
              const { _rawWork, ...wasmPayload } = payload;
              if (isLeafDepth) {
                wasmPayload.links = wasmPayload.links.filter((l) => {
                  const targetId = l.target.replace(/^oa:/i, "");
                  return visited.has(targetId) || l.target.startsWith("doi:");
                });
              }
              state.wasm.addRemotePaper(wasmPayload);
              streamed++;
              setSnapshot(state.wasm.getSnapshot());
              refreshSidebarFromSnapshot();
              if (!signal.aborted) {
                setLoading(
                  true,
                  `Citation Depth ${d}/${targetDepth}: Streaming sources…`,
                  `Streamed ${streamed} sources into graph live`,
                  true
                );
              }
            }
          } catch {}
        },
        signal
      );

      frontier = nextFrontier;
    }
  } finally {
    if (controller && state.activeAbort === controller) {
      state.activeAbort = null;
      setLoading(false);
    }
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
  const svgText = state.wasm.exportSvg(2000, 1300, state.showLabels);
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

function isSupportedUploadFile(file) {
  const lower = String(file?.name || "").toLowerCase();
  return (
    lower.endsWith(".pdf") ||
    lower.endsWith(".md") ||
    lower.endsWith(".markdown") ||
    lower.endsWith(".bib")
  );
}

function filterSupportedFiles(files) {
  const valid = [];
  const rejected = [];
  for (const f of files) {
    if (isSupportedUploadFile(f)) valid.push(f);
    else rejected.push(f.name);
  }
  if (rejected.length > 0) {
    showToast(
      `Skipped unsupported file${rejected.length === 1 ? "" : "s"} (${rejected.slice(0, 3).join(", ")}). Supported: .pdf, .md, .bib`
    );
  }
  return valid;
}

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
  setSnapshot(state.wasm.getSnapshot());
  refreshSidebarFromSnapshot();
}

function setSidebarOpen(open) {
  els.graphStage.classList.toggle("sidebar-collapsed", !open);
  els.sidebar.setAttribute("aria-hidden", String(!open));
  els.sidebar.inert = !open;
  els.btnToggleSidebar.setAttribute("aria-expanded", String(open));
  setTimeout(resizeCanvas, 240);
}

function renderPromptAttachments() {
  els.promptAttachments.innerHTML = "";
  els.promptAttachments.hidden = state.promptFiles.length === 0;
  els.btnCenterClear.hidden =
    els.centerSearchInput.value.trim().length === 0 && state.promptFiles.length === 0;
  state.promptFiles.forEach((f, idx) => {
    const chip = document.createElement("span");
    chip.className = "file-chip";
    chip.innerHTML = `<span>${escapeHtml(f.name)}</span><button type="button" title="Remove">✕</button>`;
    chip.querySelector("button").addEventListener("click", () => {
      state.promptFiles.splice(idx, 1);
      renderPromptAttachments();
    });
    els.promptAttachments.appendChild(chip);
  });
}

function autoResizePromptInput() {
  const ta = els.centerSearchInput;
  ta.style.height = "auto";
  ta.style.height = `${Math.min(120, Math.max(24, ta.scrollHeight))}px`;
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

function looksLikePartialDoiOrUrl(q) {
  const s = q.trim().toLowerCase();
  return (
    looksLikeDoiOrUrl(s) ||
    /^10\.\d*$/.test(s) ||
    s.startsWith("http") ||
    s.startsWith("www.") ||
    s.startsWith("doi") ||
    s.startsWith("arxiv")
  );
}

async function ingestUploadedFilesIntoCurrentGraph(rawFiles, replaceExisting = false) {
  const files = filterSupportedFiles(Array.from(rawFiles || []));
  if (files.length === 0) return;

  abortActiveFetch();
  const gen = ++state.loadGen;
  clearFocusQuery();

  const isResearch =
    state.studioMode === "research" ||
    files.some((f) => f.name.toLowerCase().endsWith(".pdf") || f.name.toLowerCase().endsWith(".bib"));
  state.isSampleGraph = false;

  if (replaceExisting) {
    state.wasm.clearVault(isResearch);
    els.rngMinCite.value = "1";
    els.valMinCite.textContent = "1";
    state.wasm.setConfig({
      research_mode: isResearch,
      show_cluster_bubbles: els.chkBubbles.checked,
      include_orphans: els.chkOrphans.checked,
      include_pdf_sources: els.chkPdfSrc.checked,
      min_shared_citations: 1,
    });
    state.highlightedClusterLabel = null;
    state.selectedNodeKey = null;
    state.seededWorks.clear();
  } else if (files.length === 1) {
    ensureSinglePaperSourcesVisible();
  }

  setLoading(true, "Processing documents…", `Reading ${files.length} file${files.length === 1 ? "" : "s"}`, false);
  try {
    for (let i = 0; i < files.length; i++) {
      if (state.loadGen !== gen) return;
      const f = files[i];
      setLoading(true, `Processing file ${i + 1}/${files.length}…`, f.name, false);
      try {
        const lower = f.name.toLowerCase();
        if (lower.endsWith(".pdf")) {
          const text = await extractTextFromPdfFile(f);
          if (state.loadGen !== gen) return;
          state.wasm.addPdfText(f.name, text);
        } else if (lower.endsWith(".bib")) {
          const text = await f.text();
          if (state.loadGen !== gen) return;
          state.wasm.addBibtex(f.name, text);
        } else {
          const text = await f.text();
          if (state.loadGen !== gen) return;
          state.wasm.addMarkdown(f.name, text, isResearch);
        }
        setSnapshot(state.wasm.getSnapshot());
        refreshSidebarFromSnapshot();
      } catch (err) {
        showToast(`Failed to parse "${f.name}": ${err?.message || "unexpected format"}`);
      }
    }
    if (state.loadGen === gen) {
      fitToView();
    }
  } finally {
    if (state.loadGen === gen) {
      setLoading(false);
    }
  }
}

async function handleCenterSearchSubmit(rawQuery) {
  const attached = state.promptFiles.slice();
  const q = rawQuery.trim();

  // If files were attached via the paperclip icon: replace initial sample graph, or append to user's graph
  if (attached.length > 0) {
    state.promptFiles = [];
    renderPromptAttachments();
    await ingestUploadedFilesIntoCurrentGraph(attached, state.isSampleGraph);
    if (!q) return;
  }

  if (!q) {
    clearFocusQuery();
    els.btnCenterClear.hidden = true;
    return;
  }

  // 1. Multi-line or single DOI / URL paste -> stream all concurrently!
  const lines = q
    .split(/[\n,]+/)
    .map((s) => s.trim())
    .filter(Boolean);
  if (lines.length > 0 && lines.every(looksLikeDoiOrUrl)) {
    els.centerSearchInput.value = "";
    autoResizePromptInput();
    els.btnCenterClear.hidden = true;
    clearFocusQuery();
    await streamRemoteRefs(lines, 1);
    return;
  }

  // 2. Check if it matches any node already in the graph (unless user holds Shift or starts with "find:" / "add:")
  const forceRemote = /^(?:find|add|fetch):/i.test(q);
  const cleanQuery = forceRemote ? q.replace(/^(?:find|add|fetch):/i, "").trim() : q;
  if (!forceRemote) {
    const ql = cleanQuery.toLowerCase();
    const hasLocalMatch = (state.snap?.nodes || []).some(
      (n) =>
        n.label.toLowerCase().includes(ql) ||
        (n.authors || []).some((a) => a.toLowerCase().includes(ql)) ||
        (n.tags || []).some((t) => t.toLowerCase().includes(ql.replace(/^#/, "")))
    );

    if (hasLocalMatch) {
      state.focusQuery = cleanQuery;
      els.inputFocus.value = cleanQuery;
      els.btnCenterClear.hidden = false;
      return;
    }
  }

  // 3. Otherwise search OpenAlex for that paper title / query and stream it right into the graph!
  abortActiveFetch();
  clearFocusQuery();
  const controller = new AbortController();
  state.activeAbort = controller;
  setLoading(true, `Searching for "${truncateText(cleanQuery, 32)}"…`, "Looking up paper and cited sources", true);
  try {
    const res = await fetchJson(
      `https://api.openalex.org/works?search=${encodeURIComponent(cleanQuery)}&per-page=1&select=${OPENALEX_SELECT}`,
      controller.signal
    );
    const work = res.results?.[0];
    if (!work) {
      showToast(`Could not find paper matching "${truncateText(cleanQuery, 42)}"`);
    } else {
      const payload = await convertWorkToPaperPayload(work, cleanQuery, controller.signal, true);
      if (!controller.signal.aborted) {
        const { _rawWork, ...wasmPayload } = payload;
        state.isSampleGraph = false;
        ensureSinglePaperSourcesVisible();
        state.seededWorks.set(payload.id, _rawWork);
        state.wasm.addRemotePaper(wasmPayload);
        setSnapshot(state.wasm.getSnapshot());
        els.centerSearchInput.value = "";
        autoResizePromptInput();
        els.btnCenterClear.hidden = true;
        // Focus the newly fetched paper cleanly
        const added = (state.snap?.nodes || []).find((n) => n.rel_path === `remote/${payload.id}`);
        if (added) {
          state.selectedNodeKey = added.key || String(added.id);
        }
        fitToView();
        refreshSidebarFromSnapshot();
      }
    }
  } catch {
    if (!controller.signal.aborted) {
      showToast(`Could not find paper: ${truncateText(cleanQuery, 42)}`);
    }
  } finally {
    if (state.activeAbort === controller) {
      state.activeAbort = null;
      setLoading(false);
    }
  }
}

function wireControls() {
  // Collapsible toolbar controls (starts collapsed by default)
  els.btnToggleSidebar.addEventListener("click", () => {
    const isCollapsed = els.graphStage.classList.contains("sidebar-collapsed");
    setSidebarOpen(isCollapsed);
  });
  els.btnCloseSidebar.addEventListener("click", () => setSidebarOpen(false));
  els.btnClearSelection.addEventListener("click", () => {
    state.selectedNodeKey = null;
    updateInspector();
  });

  // Keep canvas crisp whenever sidebar opens/closes
  if (window.ResizeObserver) {
    new ResizeObserver(() => resizeCanvas()).observe(els.canvasWrap);
  }

  // Sticky bottom Claude-style prompt bar & paperclip attachment
  els.btnCenterUpload.addEventListener("click", () => els.centerFileInput.click());
  els.centerFileInput.addEventListener("change", () => {
    const files = filterSupportedFiles(Array.from(els.centerFileInput.files || []));
    els.centerFileInput.value = "";
    if (files.length > 0) {
      state.promptFiles.push(...files);
      renderPromptAttachments();
      els.centerSearchInput.focus();
    }
  });
  els.centerSearchForm.addEventListener("dragover", (e) => {
    e.preventDefault();
    els.centerSearchForm.classList.add("dragover");
  });
  els.centerSearchForm.addEventListener("dragleave", () => {
    els.centerSearchForm.classList.remove("dragover");
  });
  els.centerSearchForm.addEventListener("drop", (e) => {
    e.preventDefault();
    els.centerSearchForm.classList.remove("dragover");
    const files = filterSupportedFiles(Array.from(e.dataTransfer.files || []));
    if (files.length > 0) {
      state.promptFiles.push(...files);
      renderPromptAttachments();
    }
  });
  els.centerSearchInput.addEventListener("input", () => {
    autoResizePromptInput();
    const val = els.centerSearchInput.value;
    els.btnCenterClear.hidden = val.trim().length === 0 && state.promptFiles.length === 0;
    if (looksLikePartialDoiOrUrl(val) || val.includes("\n") || state.promptFiles.length > 0) {
      // Never dim the graph while typing a DOI/URL or preparing file attachments
      if (state.focusQuery) clearFocusQuery();
    } else {
      state.focusQuery = val;
      els.inputFocus.value = val;
    }
  });
  els.centerSearchInput.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      handleCenterSearchSubmit(els.centerSearchInput.value);
    }
  });
  els.btnCenterClear.addEventListener("click", () => {
    els.centerSearchInput.value = "";
    autoResizePromptInput();
    clearFocusQuery();
    state.promptFiles = [];
    renderPromptAttachments();
    els.btnCenterClear.hidden = true;
  });
  els.centerSearchForm.addEventListener("submit", (e) => {
    e.preventDefault();
    handleCenterSearchSubmit(els.centerSearchInput.value);
  });

  // Generate fresh random Distributed Systems paper graph
  els.btnShuffle.addEventListener("click", () => {
    abortActiveFetch();
    setLoading(false);
    const seed = Math.floor(Math.random() * 1_000_000_000) + 1;
    state.wasm.initDemo(seed);
    state.isSampleGraph = true;
    state.highlightedClusterLabel = null;
    state.selectedNodeKey = null;
    state.seededWorks.clear();
    clearFocusQuery();
    els.centerSearchInput.value = "";
    autoResizePromptInput();
    els.btnCenterClear.hidden = state.promptFiles.length === 0;
    els.rngDepth.value = "1";
    els.valDepth.textContent = "1";
    els.rngMinCite.value = "1";
    els.valMinCite.textContent = "1";
    setSnapshot(state.wasm.getSnapshot());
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
    autoResizePromptInput();
    els.btnCenterClear.hidden = els.inputFocus.value.trim().length === 0 && state.promptFiles.length === 0;
  });
  els.btnClearFocus.addEventListener("click", () => {
    clearFocusQuery();
    els.centerSearchInput.value = "";
    autoResizePromptInput();
    els.btnCenterClear.hidden = state.promptFiles.length === 0;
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
    } else if (state.seededWorks.size > 0) {
      // Rebuild depth-1 graph from seeded works when sliding back to 1
      const seeds = Array.from(state.seededWorks.keys());
      state.wasm.clearVault(true);
      state.wasm.setConfig({
        research_mode: true,
        show_cluster_bubbles: els.chkBubbles.checked,
        include_orphans: els.chkOrphans.checked,
        include_pdf_sources: els.chkPdfSrc.checked,
        min_shared_citations: parseInt(els.rngMinCite.value, 10) || 1,
      });
      streamRemoteRefs(seeds, 1);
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
    zoomAround(state.viewW * 0.5, state.viewH * 0.5, 1.25);
  });
  els.btnZoomOut.addEventListener("click", () => {
    zoomAround(state.viewW * 0.5, state.viewH * 0.5, 1 / 1.25);
  });

  // Exports (respect user's Show Labels toggle)
  els.btnExportSvg.addEventListener("click", () => {
    const svg = state.wasm.exportSvg(1800, 1200, state.showLabels);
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
    const valid = filterSupportedFiles(Array.from(els.fileInput.files || []));
    for (const f of valid) state.pendingFiles.push(f);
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
    const valid = filterSupportedFiles(Array.from(e.dataTransfer.files || []));
    for (const f of valid) state.pendingFiles.push(f);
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
    const gen = ++state.loadGen;
    clearFocusQuery();
    window.scrollTo({ top: 0, behavior: "smooth" });

    const isResearch = state.studioMode === "research" || refs.length > 0;
    const depth = parseInt(els.studioDepth.value, 10) || 1;
    state.isSampleGraph = false;
    els.chkBubbles.checked = els.studioBubbles.checked;
    els.chkOrphans.checked = !els.studioNoOrphans.checked;
    els.chkPdfSrc.checked = !els.studioNoPdf.checked;
    els.rngDepth.value = String(depth);
    els.valDepth.textContent = String(depth);
    els.rngMinCite.value = "1";
    els.valMinCite.textContent = "1";

    setLoading(true, "Processing uploaded documents…", "Parsing files and building citation graph", false);

    state.wasm.clearVault(isResearch);
    state.wasm.setConfig({
      research_mode: isResearch,
      show_cluster_bubbles: els.studioBubbles.checked,
      include_orphans: !els.studioNoOrphans.checked,
      include_pdf_sources: !els.studioNoPdf.checked,
      min_shared_citations: 1,
    });
    state.highlightedClusterLabel = null;
    state.selectedNodeKey = null;
    state.seededWorks.clear();

    const filesToProcess = state.pendingFiles.slice();
    try {
      // Parse local files inside WASM
      for (let i = 0; i < filesToProcess.length; i++) {
        if (state.loadGen !== gen) return;
        const f = filesToProcess[i];
        setLoading(
          true,
          `Parsing file ${i + 1}/${filesToProcess.length}…`,
          f.name,
          false
        );
        try {
          const lower = f.name.toLowerCase();
          if (lower.endsWith(".pdf")) {
            const text = await extractTextFromPdfFile(f);
            if (state.loadGen !== gen) return;
            state.wasm.addPdfText(f.name, text);
          } else if (lower.endsWith(".bib")) {
            const text = await f.text();
            if (state.loadGen !== gen) return;
            state.wasm.addBibtex(f.name, text);
          } else {
            const text = await f.text();
            if (state.loadGen !== gen) return;
            state.wasm.addMarkdown(f.name, text, isResearch);
          }
          setSnapshot(state.wasm.getSnapshot());
          refreshSidebarFromSnapshot();
        } catch (err) {
          showToast(`Failed to parse "${f.name}": ${err?.message || "unexpected format"}`);
        }
      }

      if (state.loadGen !== gen) return;
      if (filesToProcess.length > 0) {
        fitToView();
      }
    } finally {
      if (state.loadGen === gen && refs.length === 0 && !(depth > 1 && isResearch)) {
        setLoading(false);
      }
    }

    // Stream remote DOIs / URLs concurrently one by one!
    if (refs.length > 0) {
      await streamRemoteRefs(refs, depth);
    } else if (depth > 1 && isResearch) {
      await streamCitationDepth(depth);
    }
  });
}

// ============================================================
// Boot WebAssembly Engine
// ============================================================

async function loadWasmInstance() {
  if (WebAssembly.instantiateStreaming) {
    try {
      const res = await WebAssembly.instantiateStreaming(fetch("./graph_viz_web.wasm"), {});
      return res.instance;
    } catch {
      // Fallback for dev/static servers that serve .wasm with application/octet-stream
    }
  }
  const resp = await fetch("./graph_viz_web.wasm");
  if (!resp.ok) throw new Error(`HTTP ${resp.status} loading graph engine`);
  const bytes = await resp.arrayBuffer();
  const res = await WebAssembly.instantiate(bytes, {});
  return res.instance;
}

async function boot() {
  resizeCanvas();
  window.addEventListener("resize", resizeCanvas);
  setLoading(true, "Initializing Graph Engine…", "Preparing interactive workspace", false);

  try {
    const instance = await loadWasmInstance();

    state.wasm = new WasmGraphClient(instance);
    const seed = Math.floor(Math.random() * 1_000_000_000) + 1;
    state.wasm.initDemo(seed);
    setSnapshot(state.wasm.getSnapshot());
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
