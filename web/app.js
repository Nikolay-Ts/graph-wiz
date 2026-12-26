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

  getBibtexEntries() {
    this.exports.get_bibtex_entries_json();
    return JSON.parse(this._readLastStr() || "[]");
  }

  exportBibtex(selectedKeys = null) {
    const json = selectedKeys ? JSON.stringify(Array.from(selectedKeys)) : "";
    const [jp, jl] = this._writeStr(json);
    try {
      this.exports.export_bibtex_json(jp, jl);
      return this._readLastStr();
    } finally {
      this._freeStr(jp, jl);
    }
  }

  exportObsidianMd(selectedKeys = null) {
    const json = selectedKeys ? JSON.stringify(Array.from(selectedKeys)) : "";
    const [jp, jl] = this._writeStr(json);
    try {
      this.exports.export_obsidian_md_json(jp, jl);
      return this._readLastStr();
    } finally {
      this._freeStr(jp, jl);
    }
  }

  exportState() {
    this.exports.export_state_json();
    return this._readLastStr();
  }

  importState(jsonStr) {
    const [jp, jl] = this._writeStr(jsonStr);
    try {
      const ok = this.exports.import_state_json(jp, jl);
      const msg = this._readLastStr();
      if (ok === 0) {
        return { ok: false, error: msg || "Invalid JSON state file." };
      }
      return { ok: true, config: JSON.parse(msg || "{}") };
    } finally {
      this._freeStr(jp, jl);
    }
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
            ? `${surname} (${rw.publication_year}): ${truncateText(rTitle, 140)}`
            : rw.publication_year
              ? `(${rw.publication_year}) ${truncateText(rTitle, 140)}`
              : truncateText(rTitle, 150);
        links.push({ target, display });
      }
    } catch {
      links = refIds.map((rid) => ({ target: `oa:${rid}`, display: rid }));
    }
  } else {
    links = refIds.map((rid) => ({ target: `oa:${rid}`, display: rid }));
  }

  const displayTitle = work.publication_year
    ? `${truncateText(rawTitle, 150)} (${work.publication_year})`
    : truncateText(rawTitle, 160);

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

  showLabels: true,
  showArrows: true,
  organicMotion: true,
  focusQuery: "",
  directOnly: true,
  highlightedClusterLabel: null,

  hoveredNodeKey: null,
  selectedNodeKeys: new Set(),
  multiSelectMode: false,
  pointerDownMulti: false,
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
  addModalFiles: [],
  bibEntries: [],
  bibScopeKeys: null,
  bibSelectedKeys: new Set(),
  bibScope: "all",
  bibFormat: "bib",
  bibFilterKind: "all",
  bibSearchQuery: "",
  studioMode: "research",
  isDefaultVault: true,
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
  floatingInspectorBadge: document.getElementById("floating-inspector-badge"),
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
  rngMaxSources: document.getElementById("rng-max-sources"),
  valMaxSources: document.getElementById("val-max-sources"),
  canvasLegend: document.getElementById("canvas-legend"),

  btnFit: document.getElementById("btn-fit"),
  btnReheat: document.getElementById("btn-reheat"),
  btnZoomIn: document.getElementById("btn-zoom-in"),
  btnZoomOut: document.getElementById("btn-zoom-out"),
  btnExportPng: document.getElementById("btn-export-png"),
  btnExportSvg: document.getElementById("btn-export-svg"),
  btnExportState: document.getElementById("btn-export-state"),
  btnImportState: document.getElementById("btn-import-state"),
  stateImportInput: document.getElementById("state-import-input"),
  btnExportCitationsSidebar: document.getElementById("btn-export-citations-sidebar"),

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
  btnBuildGraph: document.getElementById("btn-build-graph"),

  graphStage: document.getElementById("graph-stage"),
  sidebar: document.getElementById("sidebar"),
  btnToggleSidebar: document.getElementById("btn-toggle-sidebar"),
  btnCloseSidebar: document.getElementById("btn-close-sidebar"),
  btnMultiSelect: document.getElementById("btn-multi-select"),
  multiSelectLabel: document.getElementById("multi-select-label"),

  centerSearchForm: document.getElementById("center-search-form"),
  centerSearchInput: document.getElementById("center-search-input"),
  centerFileInput: document.getElementById("center-file-input"),
  centerFolderInput: document.getElementById("center-folder-input"),
  promptAttachments: document.getElementById("prompt-attachments"),
  btnCenterUpload: document.getElementById("btn-center-upload"),
  btnCenterFolder: document.getElementById("btn-center-folder"),
  btnCenterClear: document.getElementById("btn-center-clear"),

  btnOpenBibtex: document.getElementById("btn-open-bibtex"),
  btnOpenAddModal: document.getElementById("btn-open-add-modal"),
  bibtexModal: document.getElementById("bibtex-modal"),
  btnCloseBibtex: document.getElementById("btn-close-bibtex"),
  bibSelectedCount: document.getElementById("bib-selected-count"),
  bibScopePills: document.getElementById("bib-scope-pills"),
  bibFormatPills: document.getElementById("bib-format-pills"),
  bibSearchInput: document.getElementById("bib-search-input"),
  bibKindPills: document.getElementById("bib-kind-pills"),
  btnBibSelectAll: document.getElementById("btn-bib-select-all"),
  btnBibSelectNone: document.getElementById("btn-bib-select-none"),
  bibEntryList: document.getElementById("bib-entry-list"),
  bibPreviewSummary: document.getElementById("bib-preview-summary"),
  bibPreview: document.getElementById("bib-preview"),
  btnBibCopy: document.getElementById("btn-bib-copy"),
  btnBibDownload: document.getElementById("btn-bib-download"),

  addModal: document.getElementById("add-modal"),
  btnCloseAdd: document.getElementById("btn-close-add"),
  btnCancelAdd: document.getElementById("btn-cancel-add"),
  btnConfirmAdd: document.getElementById("btn-confirm-add"),
  addFileInput: document.getElementById("add-file-input"),
  addFolderInput: document.getElementById("add-folder-input"),
  btnAddPickFiles: document.getElementById("btn-add-pick-files"),
  btnAddPickFolder: document.getElementById("btn-add-pick-folder"),
  addFileChips: document.getElementById("add-file-chips"),
  addRefsTextarea: document.getElementById("add-refs-textarea"),
  chkAddReplace: document.getElementById("chk-add-replace"),
};

const ctx = els.canvas.getContext("2d");

function showToast(msg, kind = "error") {
  const toast = document.createElement("div");
  toast.className = kind === "info" ? "toast toast-info" : "toast";
  toast.innerHTML = `<span class="toast-icon">${kind === "info" ? "✓" : "!"}</span><span class="toast-msg"></span><button class="toast-close" title="Dismiss">✕</button>`;
  toast.querySelector(".toast-msg").textContent = msg;
  toast.querySelector(".toast-close").addEventListener("click", () => toast.remove());
  els.toastStack.appendChild(toast);
  if (kind === "info") {
    setTimeout(() => toast.remove(), 4800);
  }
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

  for (const key of Array.from(state.selectedNodeKeys)) {
    if (!map.has(key)) state.selectedNodeKeys.delete(key);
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

function getSelectedNodes() {
  const out = [];
  for (const key of state.selectedNodeKeys) {
    const n = state.nodeByKey.get(key);
    if (n) out.push(n);
  }
  return out;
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

function worldToScreen(wx, wy) {
  return [
    state.viewW * 0.5 + wx * state.camZoom + state.camX,
    state.viewH * 0.5 + wy * state.camZoom + state.camY,
  ];
}

function screenToWorld(sx, sy) {
  return [
    (sx - state.viewW * 0.5 - state.camX) / state.camZoom,
    (sy - state.viewH * 0.5 - state.camY) / state.camZoom,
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
  const wh = Math.max(140, maxY - minY);
  state.camZoom = Math.max(0.14, Math.min(2.4, Math.min((availW * 0.88) / ww, (availH * 0.86) / wh)));
  const cx = (minX + maxX) * 0.5;
  const cy = (minY + maxY) * 0.5;
  const verticalShift = (topPad - bottomPad) * 0.5;
  state.camX = -cx * state.camZoom;
  state.camY = -cy * state.camZoom + verticalShift;
  state.camVelX = 0;
  state.camVelY = 0;
  state.camZoomVel = 0;
}

function hitTestNode(sx, sy) {
  if (!state.snap) return null;
  let best = null;
  let bestDist = Infinity;
  const zoomScale = Math.max(0.55, Math.min(2.0, state.camZoom));
  for (const n of state.snap.nodes) {
    const [nx, ny] = worldToScreen(n.x, n.y);
    const rad = Math.max(11, n.radius * zoomScale) + 6;
    const d = Math.hypot(nx - sx, ny - sy);
    if (d <= rad && d < bestDist) {
      bestDist = d;
      best = n;
    }
  }
  return best;
}

function getNodeRoleMeta(n) {
  const isResearch = Boolean(state.snap?.stats?.research_mode);
  if (n.kind === "Note") {
    if (isResearch) {
      return { label: "Original Paper", cls: "role-original" };
    }
    const isSrc = (n.tags || []).some((t) => {
      const l = t.toLowerCase();
      return l === "source" || l === "sources" || l === "paper" || l === "reference";
    });
    return isSrc
      ? { label: "Source Note", cls: "role-shared" }
      : { label: "Obsidian Note", cls: "role-original" };
  }
  if (n.kind === "Citation") {
    return n.in_degree >= 2
      ? { label: `Shared Source (${n.in_degree} papers)`, cls: "role-shared" }
      : { label: "Parsed Source", cls: "role-parsed" };
  }
  if (n.kind === "Url") return { label: "External URL", cls: "role-parsed" };
  if (n.kind === "UnresolvedNote") return { label: "Linked File", cls: "role-parsed" };
  return { label: n.kind, cls: "role-parsed" };
}

function updateLegendForMode() {
  if (!els.canvasLegend || !state.snap) return;
  if (state.snap.stats?.research_mode) {
    els.canvasLegend.innerHTML = `
      <span><i class="dot dot-paper-orig"></i> Original Paper</span>
      <span><i class="dot dot-source"></i> Shared Source</span>
      <span><i class="dot dot-parsed"></i> Parsed Source</span>
      <span><i class="dot dot-url"></i> URL</span>
    `;
  } else {
    els.canvasLegend.innerHTML = `
      <span><i class="dot dot-note"></i> Note</span>
      <span><i class="dot dot-source"></i> Source / Citation</span>
      <span><i class="dot dot-url"></i> URL</span>
    `;
  }
}

function refreshSidebarFromSnapshot() {
  if (!state.snap) return;
  const s = state.snap.stats;
  els.topbarStats.textContent = s.research_mode
    ? `${s.visible_notes} original paper${s.visible_notes === 1 ? "" : "s"} • ${s.visible_citations} parsed sources • ${s.visible_edges} citations • ${s.multi_node_clusters} clusters`
    : `${s.visible_notes} notes • ${s.visible_edges} links • ${s.multi_node_clusters} clusters`;
  updateLegendForMode();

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

function updateMultiSelectButton() {
  if (!els.btnMultiSelect) return;
  const count = state.selectedNodeKeys.size;
  const active = state.multiSelectMode || count > 1;
  els.btnMultiSelect.classList.toggle("active", active);
  els.btnMultiSelect.setAttribute("aria-pressed", String(state.multiSelectMode));
  if (els.multiSelectLabel) {
    if (count > 0 && (state.multiSelectMode || count > 1)) {
      els.multiSelectLabel.textContent = `Multi-Select (${count})`;
    } else if (state.multiSelectMode) {
      els.multiSelectLabel.textContent = "Multi-Select: On";
    } else {
      els.multiSelectLabel.textContent = "Multi-Select";
    }
  }
}

function updateInspector() {
  updateMultiSelectButton();
  const selected = getSelectedNodes();
  if (selected.length === 0) {
    els.inspectorGroup.hidden = true;
    els.floatingInspector.hidden = true;
    return;
  }
  els.inspectorGroup.hidden = false;
  els.floatingInspector.hidden = false;

  if (selected.length === 1) {
    const n = selected[0];
    if (els.floatingInspectorBadge) {
      els.floatingInspectorBadge.textContent = "2-Hop Focus";
    }
    const fullName = n.full_title || n.label;
    const fields = [];
    if (n.authors?.length) {
      fields.push(`<div class="inspector-field"><strong>Authors:</strong> ${escapeHtml(n.authors.join(", "))}</div>`);
    }
    if (n.year) {
      fields.push(`<div class="inspector-field"><strong>Year:</strong> ${escapeHtml(n.year)}</div>`);
    }
    if (n.doi) {
      const doiUrl = `https://doi.org/${encodeURI(n.doi)}`;
      fields.push(`<div class="inspector-field"><strong>DOI:</strong> <a class="inspector-id-code" href="${escapeAttr(doiUrl)}" target="_blank" rel="noopener">${escapeHtml(n.doi)}</a></div>`);
    } else if (n.arxiv) {
      const axUrl = `https://arxiv.org/abs/${encodeURI(n.arxiv)}`;
      fields.push(`<div class="inspector-field"><strong>arXiv:</strong> <a class="inspector-id-code" href="${escapeAttr(axUrl)}" target="_blank" rel="noopener">${escapeHtml(n.arxiv)}</a></div>`);
    } else if (n.url) {
      fields.push(`<div class="inspector-field"><strong>URL:</strong> <a class="inspector-id-code" href="${escapeAttr(n.url)}" target="_blank" rel="noopener">${escapeHtml(n.url)}</a></div>`);
    }
    const fieldsHtml = fields.length
      ? `<div class="inspector-fields">${fields.join("")}</div>`
      : "";
    const tagsHtml = n.tags?.length
      ? `<div class="inspector-tags">${n.tags.map((t) => `<span class="tag-chip">#${escapeHtml(t)}</span>`).join("")}</div>`
      : "";
    const linkBtn = n.url
      ? `<a class="btn btn-sm btn-accent" href="${escapeAttr(n.url)}" target="_blank" rel="noopener">Open Source ↗</a>`
      : "";

    const role = getNodeRoleMeta(n);
    const html = `
      <div class="inspector-title">${escapeHtml(fullName)}</div>
      <div class="inspector-tags"><span class="role-badge ${role.cls}">${escapeHtml(role.label)}</span></div>
      ${fieldsHtml}
      <div class="inspector-meta">${n.in_degree} incoming • ${n.out_degree} outgoing links</div>
      ${tagsHtml}
      <div class="inspector-actions">
        <button type="button" class="btn btn-sm btn-primary" data-action="export-linked">Export BibTeX (.bib)</button>
        ${linkBtn}
      </div>
    `;
    els.inspectorBody.innerHTML = html;
    els.floatingInspectorBody.innerHTML = html;
  } else {
    if (els.floatingInspectorBadge) {
      els.floatingInspectorBadge.textContent = `${selected.length} Nodes Selected`;
    }
    const chipsHtml = selected
      .map(
        (n) =>
          `<span class="selected-chip"><span title="${escapeAttr(n.label)}">${escapeHtml(n.label)}</span><button type="button" data-unselect-key="${escapeAttr(n.key || String(n.id))}" title="Remove from selection">✕</button></span>`
      )
      .join("");
    const html = `
      <div class="inspector-title">${selected.length} nodes selected</div>
      <div class="selected-chips">${chipsHtml}</div>
      <div class="inspector-actions">
        <button type="button" class="btn btn-sm btn-primary" data-action="export-linked">Export Selected &amp; Linked (.bib / .md)</button>
      </div>
    `;
    els.inspectorBody.innerHTML = html;
    els.floatingInspectorBody.innerHTML = html;
  }

  for (const container of [els.inspectorBody, els.floatingInspectorBody]) {
    container.querySelector('[data-action="export-linked"]')?.addEventListener("click", () => {
      openExportModal();
    });
    container.querySelectorAll("[data-unselect-key]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const k = btn.getAttribute("data-unselect-key");
        if (k) state.selectedNodeKeys.delete(k);
        updateInspector();
      });
    });
  }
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

  // Resolve active selected nodes by stable key (supports Shift-click multi-select!)
  const selectedNodes = getSelectedNodes();
  const selIds = new Set(selectedNodes.map((n) => n.id));
  const selHop1 = new Set();
  const selHop2 = new Set();
  if (selIds.size > 0) {
    for (const e of snap.edges) {
      if (selIds.has(e.source) && !selIds.has(e.target)) selHop1.add(e.target);
      if (selIds.has(e.target) && !selIds.has(e.source)) selHop1.add(e.source);
    }
    for (const e of snap.edges) {
      if (selHop1.has(e.source) && !selIds.has(e.target) && !selHop1.has(e.target)) {
        selHop2.add(e.target);
      }
      if (selHop1.has(e.target) && !selIds.has(e.source) && !selHop1.has(e.source)) {
        selHop2.add(e.source);
      }
    }
  }
  const hasSelectedFocus = selIds.size > 0;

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
    for (const n of selectedNodes) activeBubbleClusters.add(n.cluster_id);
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

  // Precompute 2D screen coordinates for every node once per frame
  const screenNodes = new Array(snap.nodes.length);
  for (let i = 0; i < snap.nodes.length; i++) {
    const n = snap.nodes[i];
    const [sx, sy] = worldToScreen(n.x, n.y);
    screenNodes[i] = { sx, sy };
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

    const fillAlpha = hasSelectedFocus
      ? (dimmed ? 0.025 : 0.07)
      : focused
        ? 0.18
        : dimmed
          ? 0.035
          : 0.11;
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

  // Layer 2: Edges
  const nodeMap = snap.nodes;
  const zoomScale = Math.max(0.55, Math.min(2.0, state.camZoom));

  for (const e of snap.edges) {
    const src = nodeMap[e.source];
    const dst = nodeMap[e.target];
    const ps = screenNodes[e.source];
    const pt = screenNodes[e.target];
    if (!src || !dst || !ps || !pt) continue;

    const x0 = ps.sx, y0 = ps.sy;
    const x1 = pt.sx, y1 = pt.sy;
    const [r, g, b] = e.color;

    const isSelHop1Edge =
      hasSelectedFocus && (selIds.has(e.source) || selIds.has(e.target));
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

    let alpha = e.same_cluster ? 0.44 : 0.28;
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
      const dstRad = dst.radius * zoomScale + 3.5;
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

  // Layer 3A: Nodes (all shapes drawn before labels)
  const maxIn = Math.max(1, ...snap.nodes.map((n) => n.in_degree));
  const labelQueue = [];

  for (let i = 0; i < snap.nodes.length; i++) {
    const n = snap.nodes[i];
    const p = screenNodes[i];
    const cx = p.sx;
    const cy = p.sy;
    const rad = n.radius * zoomScale;
    const [r, g, b] = n.color;

    const isHover = hoverId === n.id;
    const isSel = selIds.has(n.id);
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

    const isResearchMode = Boolean(snap.stats?.research_mode);
    const isOriginalPaper = isResearchMode && n.kind === "Note";
    const isSharedCitation = n.kind === "Citation" && n.in_degree >= 2;
    const isParsedSingle = n.kind === "Citation" && n.in_degree < 2;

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
    } else if (!dimmed && isOriginalPaper) {
      // Crisp bright double-ring halo so Original Uploaded Papers stand out immediately from parsed sources!
      ctx.beginPath();
      ctx.arc(cx, cy, rad + 3.6, 0, Math.PI * 2);
      ctx.strokeStyle = `rgba(235, 246, 255, ${(0.82 * alpha).toFixed(2)})`;
      ctx.lineWidth = 1.9;
      ctx.stroke();
    } else if (!dimmed && isSharedCitation) {
      // Warm gold outer aura around shared cited sources (cited by 2+ papers)
      ctx.beginPath();
      ctx.arc(cx, cy, rad + 3.8, 0, Math.PI * 2);
      ctx.strokeStyle = `rgba(245, 194, 86, ${(0.45 * alpha).toFixed(2)})`;
      ctx.lineWidth = 1.5;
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
      if (isParsedSingle) {
        // Single-paper parsed source: dark translucent hexagon with dashed colored border
        ctx.save();
        drawHexagon(ctx, cx, cy, rad * 1.12);
        ctx.fillStyle = `rgba(18, 24, 36, ${(0.88 * alpha).toFixed(2)})`;
        ctx.fill();
        ctx.setLineDash([4, 2.5]);
        ctx.strokeStyle = `rgba(${r},${g},${b},${(0.92 * alpha).toFixed(2)})`;
        ctx.lineWidth = 1.7;
        ctx.stroke();
        ctx.restore();
      } else {
        // Shared source (cited by 2+ papers): solid glowing hexagon
        drawHexagon(ctx, cx, cy, rad * 1.18);
        ctx.fill();
        ctx.stroke();
      }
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
      if (isOriginalPaper) {
        // Subtle crisp center core dot on original uploaded papers
        ctx.beginPath();
        ctx.arc(cx, cy, Math.max(2.2, rad * 0.3), 0, Math.PI * 2);
        ctx.fillStyle = `rgba(255,255,255,${(0.75 * alpha).toFixed(2)})`;
        ctx.fill();
      }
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
    const canvasLbl = isSel || isHover ? truncateText(n.label, 68) : truncateText(n.label, 42);
    const ly = cy + rad + 6;
    const textW = ctx.measureText(canvasLbl).width;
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
    ctx.strokeText(canvasLbl, cx, ly);
    ctx.fillStyle = isSel
      ? "#ffffff"
      : isFocusHit
        ? "#ffe073"
        : n.kind === "Citation"
          ? "#f8d686"
          : n.kind === "Url"
            ? "#94e2dc"
            : "#e6edf3";
    ctx.fillText(canvasLbl, cx, ly);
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

  canvas.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    const rect = canvas.getBoundingClientRect();
    const sx = e.clientX - rect.left;
    const sy = e.clientY - rect.top;
    const hit = hitTestNode(sx, sy);
    state.lastPointer = [sx, sy];
    state.pointerDownPos = [sx, sy];
    state.pointerDownMulti = Boolean(e.shiftKey || e.ctrlKey || e.metaKey || state.multiSelectMode);
    // Arrest any ongoing drift immediately on grab for crisp tactile control
    state.camVelX = 0;
    state.camVelY = 0;
    state.camZoomVel = 0;

    if (hit) {
      state.dragCandidateKey = hit.key || String(hit.id);
      state.draggingNodeKey = null;
      state.dragActivated = false;
      state.pendingDrag = null;
      state.lastDragWorld = [hit.x, hit.y];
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
        state.pendingDrag = screenToWorld(sx, sy);
      }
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
      const role = getNodeRoleMeta(hit);
      const authors = hit.authors?.length ? `<div style="color:#9db2ce;margin-top:3px;">${escapeHtml(hit.authors.slice(0, 4).join(", "))}</div>` : "";
      const tags = hit.tags?.length ? `<div style="color:#7cb8ff;margin-top:3px;">${hit.tags.slice(0, 5).map((t) => "#" + escapeHtml(t)).join(" ")}</div>` : "";
      els.tooltip.innerHTML = `<div style="font-weight:700">${escapeHtml(hit.label)}</div><div style="margin-top:3px;"><span class="role-badge ${role.cls}">${escapeHtml(role.label)}</span> <span style="color:#8b9bb4;margin-left:4px;">${hit.in_degree} in / ${hit.out_degree} out</span></div>${authors}${tags}<div style="color:#6d7c94;font-size:11px;margin-top:3px;">Shift+click to multi-select</div>`;
      els.tooltip.hidden = false;
      positionTooltip(sx, sy);
    } else {
      els.tooltip.hidden = true;
    }
  });

  canvas.addEventListener("pointerleave", () => {
    if (!state.isPanning && state.dragCandidateKey === null) {
      state.hoveredNodeKey = null;
      els.tooltip.hidden = true;
    }
  });

  const endPointer = (e) => {
    if (state.dragCandidateKey !== null) {
      if (state.dragActivated && state.draggingNodeKey !== null && state.wasm) {
        const dragged = state.nodeByKey.get(state.draggingNodeKey);
        if (dragged) state.wasm.releaseNode(dragged.id);
      } else {
        const key = state.dragCandidateKey;
        const isMulti = Boolean(
          state.multiSelectMode ||
          state.pointerDownMulti ||
          (e && (e.shiftKey || e.ctrlKey || e.metaKey))
        );
        if (isMulti) {
          // Multi-select mode or Shift/Ctrl/Cmd+click: toggle this node in multi-selection set
          if (state.selectedNodeKeys.has(key)) {
            state.selectedNodeKeys.delete(key);
          } else {
            state.selectedNodeKeys.add(key);
          }
        } else {
          // Plain click: toggle single focus on/off
          if (state.selectedNodeKeys.size === 1 && state.selectedNodeKeys.has(key)) {
            state.selectedNodeKeys.clear();
          } else {
            state.selectedNodeKeys.clear();
            state.selectedNodeKeys.add(key);
          }
        }
        updateInspector();
      }
    }

    if (state.isPanning) {
      if (!state.panMoved) {
        // Short click on empty canvas clears node focus & cluster highlight (unless Multi-Select / Shift held)
        state.camVelX = 0;
        state.camVelY = 0;
        let changed = false;
        const keepMulti = Boolean(
          state.multiSelectMode ||
          state.pointerDownMulti ||
          (e && (e.shiftKey || e.ctrlKey || e.metaKey))
        );
        if (!keepMulti && state.selectedNodeKeys.size > 0) {
          state.selectedNodeKeys.clear();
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
        } else {
          const maxV = 34;
          const mag = Math.hypot(state.camVelX, state.camVelY);
          if (mag > maxV) {
            state.camVelX = (state.camVelX / mag) * maxV;
            state.camVelY = (state.camVelY / mag) * maxV;
          }
        }
      }
    }

    state.dragCandidateKey = null;
    state.draggingNodeKey = null;
    state.dragActivated = false;
    state.pendingDrag = null;
    state.lastDragWorld = null;
    state.pointerDownPos = null;
    state.pointerDownMulti = false;
    state.isPanning = false;
    state.panMoved = false;
    state.lastPointer = null;
    canvas.style.cursor = getHoveredNode() ? "grab" : "default";
  };
  canvas.addEventListener("pointerup", endPointer);
  canvas.addEventListener("pointercancel", endPointer);

  // Escape closes open modals or clears selection/focus
  window.addEventListener("keydown", (e) => {
    const tag = document.activeElement?.tagName;
    const isTyping = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
    if (e.key === "Escape") {
      if (els.bibtexModal && !els.bibtexModal.hidden) {
        els.bibtexModal.hidden = true;
        return;
      }
      if (els.addModal && !els.addModal.hidden) {
        els.addModal.hidden = true;
        return;
      }
      if (isTyping) {
        document.activeElement.blur();
        return;
      }
      let changed = false;
      if (state.selectedNodeKeys.size > 0) {
        state.selectedNodeKeys.clear();
        updateInspector();
        changed = true;
      }
      if (state.highlightedClusterLabel !== null) {
        state.highlightedClusterLabel = null;
        changed = true;
      }
      if (changed) refreshSidebarFromSnapshot();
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
      ingestUploadedFilesIntoCurrentGraph(files, state.isDefaultVault, fromFolder);
    }
  });
}

// ============================================================
// PDF Client-Side Extraction
// Tier 1: PDF.js v4 with CORS-safe Blob Worker & gap-aware line reconstruction
// Tier 2: Built-in pure-JS FlateDecode + ToUnicode CMap + BT..ET offline parser
// Tier 3: Raw ASCII text fallback
// ============================================================

const PDFJS_CDNS = [
  {
    lib: "https://cdnjs.cloudflare.com/ajax/libs/pdf.js/4.2.67/pdf.min.mjs",
    worker: "https://cdnjs.cloudflare.com/ajax/libs/pdf.js/4.2.67/pdf.worker.min.mjs",
  },
  {
    lib: "https://cdn.jsdelivr.net/npm/pdfjs-dist@4.2.67/build/pdf.min.mjs",
    worker: "https://cdn.jsdelivr.net/npm/pdfjs-dist@4.2.67/build/pdf.worker.min.mjs",
  },
  {
    lib: "https://unpkg.com/pdfjs-dist@4.2.67/build/pdf.min.mjs",
    worker: "https://unpkg.com/pdfjs-dist@4.2.67/build/pdf.worker.min.mjs",
  },
];

let pdfJsLoadPromise = null;
let pdfJsWorkerConfigured = false;

async function getPdfJsLib() {
  if (window.pdfjsLib) return window.pdfjsLib;
  if (!pdfJsLoadPromise) {
    pdfJsLoadPromise = (async () => {
      for (const cdn of PDFJS_CDNS) {
        try {
          const mod = await Promise.race([
            import(cdn.lib),
            new Promise((_, reject) => setTimeout(() => reject(new Error("PDF.js timeout")), 8000)),
          ]);
          if (mod && typeof mod.getDocument === "function") {
            await configurePdfJsWorker(mod, cdn.worker);
            return mod;
          }
        } catch {}
      }
      return null;
    })();
  }
  return pdfJsLoadPromise;
}

async function configurePdfJsWorker(pdfjs, workerUrl) {
  if (pdfJsWorkerConfigured || !pdfjs?.GlobalWorkerOptions) return;
  // Fetch worker source and wrap in a same-origin Blob URL for workerSrc (NOT workerPort,
  // because PDF.js destroys workerPort on pdf.destroy(), breaking every PDF after the first!).
  try {
    const resp = await Promise.race([
      fetch(workerUrl),
      new Promise((_, reject) => setTimeout(() => reject(new Error("worker fetch timeout")), 7000)),
    ]);
    if (resp && resp.ok) {
      const code = await resp.text();
      const blob = new Blob([code], { type: "text/javascript" });
      pdfjs.GlobalWorkerOptions.workerSrc = URL.createObjectURL(blob);
      pdfJsWorkerConfigured = true;
      return;
    }
  } catch {}
  try {
    const shim = new Blob([`import "${workerUrl}";`], { type: "text/javascript" });
    pdfjs.GlobalWorkerOptions.workerSrc = URL.createObjectURL(shim);
    pdfJsWorkerConfigured = true;
    return;
  } catch {}
  try {
    pdfjs.GlobalWorkerOptions.workerSrc = workerUrl;
    pdfJsWorkerConfigured = true;
  } catch {}
}

function normalizeLigaturesJs(text) {
  return String(text || "")
    .replace(/\uFB00/g, "ff")
    .replace(/\uFB01/g, "fi")
    .replace(/\uFB02/g, "fl")
    .replace(/\uFB03/g, "ffi")
    .replace(/\uFB04/g, "ffl")
    .replace(/\uFB05/g, "st")
    .replace(/\uFB06/g, "st");
}

function groupItemsIntoLines(items) {
  if (!items.length) return [];
  // Sort top-to-bottom (descending PDF Y), then left-to-right (ascending X)
  const sorted = items.slice().sort((a, b) => {
    const dy = b.y - a.y;
    const tol = Math.max(2.5, Math.min(a.fs, b.fs) * 0.35);
    if (Math.abs(dy) > tol) return dy;
    return a.x - b.x;
  });

  const rows = [];
  let curRow = [sorted[0]];
  let rowY = sorted[0].y;
  let rowFs = sorted[0].fs;

  for (let i = 1; i < sorted.length; i++) {
    const it = sorted[i];
    const tol = Math.max(2.6, Math.min(rowFs, it.fs) * 0.42);
    if (Math.abs(it.y - rowY) <= tol) {
      curRow.push(it);
    } else {
      rows.push(curRow);
      curRow = [it];
      rowY = it.y;
      rowFs = it.fs;
    }
  }
  rows.push(curRow);

  const lines = [];
  for (const row of rows) {
    row.sort((a, b) => a.x - b.x);
    let line = "";
    let prevEndX = null;
    for (const it of row) {
      const s = it.str;
      if (!s) continue;
      if (line.length > 0 && prevEndX !== null) {
        const gap = it.x - prevEndX;
        const needsSpace =
          !line.endsWith(" ") &&
          !s.startsWith(" ") &&
          gap > Math.max(1.1, it.fs * 0.16);
        line += needsSpace ? " " + s : s;
      } else {
        line += s;
      }
      prevEndX = it.x + Math.max(it.w, s.length * it.fs * 0.35);
    }
    const trimmed = line.trim();
    if (trimmed) lines.push(trimmed);
  }
  return lines;
}

function reconstructPdfJsPageLines(rawItems, pageWidth = 612) {
  const items = [];
  for (const it of rawItems || []) {
    const str = normalizeLigaturesJs(typeof it.str === "string" ? it.str : "");
    if (!str) continue;
    const tr = Array.isArray(it.transform) ? it.transform : null;
    const x = tr ? tr[4] : 0;
    const y = tr ? tr[5] : 0;
    const fs = tr ? Math.max(6, Math.hypot(tr[0], tr[1]) || Math.abs(tr[3]) || 10) : 10;
    const w = typeof it.width === "number" && it.width >= 0 ? it.width : 0;
    items.push({ str, x, y, fs, w });
  }
  if (items.length === 0) return "";

  // Detect 2-column academic layout cleanly: if many items sit strictly on the left half
  // and many on the right half with a clean vertical gutter near the midpoint, read Left
  // column top-to-bottom BEFORE Right column top-to-bottom!
  const midX = pageWidth * 0.5;
  const gutter = Math.max(14, pageWidth * 0.025);
  const fullWidth = [];
  const leftCol = [];
  const rightCol = [];

  for (const it of items) {
    const endX = it.x + it.w;
    if (it.x < midX - gutter && endX > midX + gutter) {
      fullWidth.push(it);
    } else if (endX <= midX + gutter * 0.5) {
      leftCol.push(it);
    } else if (it.x >= midX - gutter * 0.5) {
      rightCol.push(it);
    } else {
      fullWidth.push(it);
    }
  }

  const isTwoColumn =
    leftCol.length >= 12 &&
    rightCol.length >= 12 &&
    fullWidth.length < (leftCol.length + rightCol.length) * 0.28;

  if (!isTwoColumn) {
    return groupItemsIntoLines(items).join("\n");
  }

  // Keep full-width header lines (above column top) first, then Left col, then Right col, then full-width footer
  const colTopY = Math.max(
    ...leftCol.map((i) => i.y),
    ...rightCol.map((i) => i.y)
  );
  const colBotY = Math.min(
    ...leftCol.map((i) => i.y),
    ...rightCol.map((i) => i.y)
  );
  const topSpan = fullWidth.filter((i) => i.y > colTopY - 4);
  const midSpan = fullWidth.filter((i) => i.y <= colTopY - 4 && i.y >= colBotY + 4);
  const botSpan = fullWidth.filter((i) => i.y < colBotY + 4);

  const out = [];
  if (topSpan.length) out.push(...groupItemsIntoLines(topSpan), "");
  out.push(...groupItemsIntoLines(leftCol.concat(midSpan)));
  out.push("");
  out.push(...groupItemsIntoLines(rightCol));
  if (botSpan.length) out.push("", ...groupItemsIntoLines(botSpan));
  return out.join("\n");
}

async function inflatePdfStreamBytes(raw) {
  if (typeof DecompressionStream !== "function") return null;
  let end = raw.length;
  while (end > 0 && (raw[end - 1] === 10 || raw[end - 1] === 13)) end--;
  if (end === 0) return null;
  const u8 = raw.subarray(0, end);
  for (const fmt of ["deflate", "deflate-raw"]) {
    const chunks = [];
    try {
      const ds = new DecompressionStream(fmt);
      const writer = ds.writable.getWriter();
      const writeP = writer.write(u8).then(() => writer.close()).catch(() => {});
      const reader = ds.readable.getReader();
      try {
        while (true) {
          const { done, value } = await reader.read();
          if (done) break;
          if (value) chunks.push(value);
        }
      } catch {}
      await writeP;
    } catch {}
    const total = chunks.reduce((a, b) => a + b.length, 0);
    if (total > 0) {
      const out = new Uint8Array(total);
      let off = 0;
      for (const c of chunks) {
        out.set(c, off);
        off += c.length;
      }
      return out;
    }
  }
  return null;
}

function decodeHexToUnicode(hex) {
  const clean = hex.replace(/\s+/g, "");
  let s = "";
  for (let i = 0; i + 3 < clean.length; i += 4) {
    s += String.fromCharCode(parseInt(clean.slice(i, i + 4), 16));
  }
  if (!s && clean.length >= 2) {
    for (let i = 0; i + 1 < clean.length; i += 2) {
      s += String.fromCharCode(parseInt(clean.slice(i, i + 2), 16));
    }
  }
  return s;
}

function parsePdfToUnicodeCMap(text, cmap) {
  const bfchar = /beginbfchar([\s\S]*?)endbfchar/g;
  let m;
  while ((m = bfchar.exec(text))) {
    const pairRe = /<([0-9A-Fa-f]+)>\s*<([0-9A-Fa-f]+)>/g;
    let p;
    while ((p = pairRe.exec(m[1]))) {
      const v = decodeHexToUnicode(p[2]);
      if (v) cmap.set(p[1].toUpperCase(), v);
    }
  }
  const bfrange = /beginbfrange([\s\S]*?)endbfrange/g;
  while ((m = bfrange.exec(text))) {
    const lineRe = /<([0-9A-Fa-f]+)>\s*<([0-9A-Fa-f]+)>\s*(?:<([0-9A-Fa-f]+)>|\[([^\]]+)\])/g;
    let r;
    while ((r = lineRe.exec(m[1]))) {
      const start = parseInt(r[1], 16);
      const end = parseInt(r[2], 16);
      const hexLen = r[1].length;
      if (end - start > 512) continue;
      if (r[3]) {
        let base = parseInt(r[3], 16);
        for (let c = start; c <= end; c++, base++) {
          cmap.set(c.toString(16).toUpperCase().padStart(hexLen, "0"), String.fromCharCode(base));
        }
      } else if (r[4]) {
        const vals = Array.from(r[4].matchAll(/<([0-9A-Fa-f]+)>/g)).map((x) => decodeHexToUnicode(x[1]));
        for (let c = start, idx = 0; c <= end && idx < vals.length; c++, idx++) {
          cmap.set(c.toString(16).toUpperCase().padStart(hexLen, "0"), vals[idx]);
        }
      }
    }
  }
}

function decodePdfLiteralStr(str, cmap) {
  let out = "";
  for (let i = 0; i < str.length; i++) {
    const ch = str[i];
    if (ch === "\\" && i + 1 < str.length) {
      const next = str[++i];
      if (next === "n") { out += "\n"; continue; }
      if (next === "r") { out += "\r"; continue; }
      if (next === "t") { out += "\t"; continue; }
      if (next === "b" || next === "f") continue;
      if (next === "\r" || next === "\n") {
        if (next === "\r" && str[i + 1] === "\n") i++;
        continue;
      }
      if (next >= "0" && next <= "7") {
        let oct = next;
        if (i + 1 < str.length && str[i + 1] >= "0" && str[i + 1] <= "7") oct += str[++i];
        if (i + 1 < str.length && str[i + 1] >= "0" && str[i + 1] <= "7") oct += str[++i];
        const code = parseInt(oct, 8);
        const mapped = cmap.get(code.toString(16).toUpperCase().padStart(2, "0"));
        out += mapped || (code >= 32 && code < 127 ? String.fromCharCode(code) : " ");
        continue;
      }
      out += next;
      continue;
    }
    const code = ch.charCodeAt(0);
    if (code >= 32 && code < 127) out += ch;
    else {
      const mapped = cmap.get(code.toString(16).toUpperCase().padStart(2, "0"));
      if (mapped) out += mapped;
    }
  }
  return out;
}

function decodePdfHexStr(hex, cmap) {
  const clean = hex.replace(/\s+/g, "").toUpperCase();
  if (!clean) return "";
  if (clean.length % 4 === 0 && cmap.size > 0) {
    let tmp = "";
    let matched4 = 0;
    for (let i = 0; i < clean.length; i += 4) {
      const tok = clean.slice(i, i + 4);
      if (cmap.has(tok)) {
        tmp += cmap.get(tok);
        matched4++;
      }
    }
    if (matched4 * 2 >= clean.length / 4) return tmp;
  }
  let out = "";
  for (let i = 0; i + 1 < clean.length; i += 2) {
    const tok = clean.slice(i, i + 2);
    if (cmap.has(tok)) out += cmap.get(tok);
    else {
      const code = parseInt(tok, 16);
      if (code >= 32 && code < 127) out += String.fromCharCode(code);
    }
  }
  return out;
}

function extractTextFromPdfContentStream(s, cmap) {
  const lines = [];
  let cur = "";
  let prevTmY = null;
  const flush = () => {
    if (cur.trim()) lines.push(cur.trim());
    cur = "";
  };

  const btRe = /BT([\s\S]*?)ET/g;
  let bm;
  while ((bm = btRe.exec(s))) {
    const body = bm[1];
    let i = 0;
    const len = body.length;
    const nums = [];
    while (i < len) {
      const c = body[i];
      if (c <= " ") { i++; continue; }
      if (c === "(") {
        let depth = 1, j = i + 1;
        while (j < len && depth > 0) {
          if (body[j] === "\\") { j += 2; continue; }
          if (body[j] === "(") depth++;
          else if (body[j] === ")") depth--;
          j++;
        }
        cur += decodePdfLiteralStr(body.slice(i + 1, j - 1), cmap);
        i = j;
        continue;
      }
      if (c === "<" && body[i + 1] !== "<") {
        const end = body.indexOf(">", i + 1);
        if (end === -1) break;
        cur += decodePdfHexStr(body.slice(i + 1, end), cmap);
        i = end + 1;
        continue;
      }
      if (c === "[") {
        let j = i + 1;
        while (j < len && body[j] !== "]") {
          const ch = body[j];
          if (ch === "(") {
            let depth = 1, k = j + 1;
            while (k < len && depth > 0) {
              if (body[k] === "\\") { k += 2; continue; }
              if (body[k] === "(") depth++;
              else if (body[k] === ")") depth--;
              k++;
            }
            cur += decodePdfLiteralStr(body.slice(j + 1, k - 1), cmap);
            j = k;
          } else if (ch === "<") {
            const end = body.indexOf(">", j + 1);
            if (end === -1) break;
            cur += decodePdfHexStr(body.slice(j + 1, end), cmap);
            j = end + 1;
          } else if (ch === "-" || (ch >= "0" && ch <= "9") || ch === ".") {
            let k = j + 1;
            while (k < len && ((body[k] >= "0" && body[k] <= "9") || body[k] === ".")) k++;
            const val = parseFloat(body.slice(j, k));
            if (val < -130 && cur && !cur.endsWith(" ")) cur += " ";
            j = k;
          } else {
            j++;
          }
        }
        i = j + 1;
        continue;
      }
      let j = i;
      while (j < len && body[j] > " " && !"()<>[]/%".includes(body[j])) j++;
      if (j === i) { i++; continue; }
      const tok = body.slice(i, j);
      const num = Number(tok);
      if (!Number.isNaN(num)) {
        nums.push(num);
        if (nums.length > 8) nums.shift();
      } else {
        if (tok === "T*" || tok === "'" || tok === "\"") {
          flush();
        } else if (tok === "Td" || tok === "TD") {
          const dy = nums.length >= 1 ? nums[nums.length - 1] : 0;
          const dx = nums.length >= 2 ? nums[nums.length - 2] : 0;
          if (Math.abs(dy) > 4.5) flush();
          else if (dx > 8 && cur && !cur.endsWith(" ")) cur += " ";
        } else if (tok === "Tm" && nums.length >= 6) {
          const ty = nums[nums.length - 1];
          const tx = nums[nums.length - 2];
          if (prevTmY !== null && Math.abs(ty - prevTmY) > 4.5) flush();
          else if (prevTmY !== null && tx > 0 && cur && !cur.endsWith(" ")) {
            // Keep characters on the same baseline together without breaking into 1-char lines
          }
          prevTmY = ty;
        }
        nums.length = 0;
      }
      i = j;
    }
    flush();
  }
  return normalizeLigaturesJs(lines.join("\n"));
}

async function extractPdfTextOfflineFlate(buf) {
  const bytes = new Uint8Array(buf);
  const latin = new TextDecoder("latin1").decode(bytes);
  const rawStreams = [];
  let pos = 0;
  let streamCount = 0;
  while (streamCount < 500) {
    const sIdx = latin.indexOf("stream", pos);
    if (sIdx === -1) break;
    let start = sIdx + 6;
    if (bytes[start] === 13 && bytes[start + 1] === 10) start += 2;
    else if (bytes[start] === 10) start += 1;
    else { pos = sIdx + 6; continue; }
    const eIdx = latin.indexOf("endstream", start);
    if (eIdx === -1) break;
    streamCount++;
    const dictBefore = latin.slice(Math.max(0, sIdx - 420), sIdx);
    if (
      !dictBefore.includes("/DCTDecode") &&
      !dictBefore.includes("/JPXDecode") &&
      !dictBefore.includes("/JBIG2Decode")
    ) {
      const slice = bytes.subarray(start, eIdx);
      let decoded = null;
      if (dictBefore.includes("/FlateDecode")) {
        const inf = await inflatePdfStreamBytes(slice);
        if (inf) decoded = new TextDecoder("latin1").decode(inf);
      } else if (slice.length < 2_000_000) {
        decoded = latin.slice(start, eIdx);
      }
      if (decoded) rawStreams.push(decoded);
    }
    pos = eIdx + 9;
  }

  // Only merge 4-hex-digit CID mappings into cmap (never let conflicting 2-digit custom font maps
  // overwrite standard ASCII literal strings!).
  const cmap = new Map();
  for (const s of rawStreams) {
    if (s.includes("beginbfchar") || s.includes("beginbfrange")) {
      const tmp = new Map();
      parsePdfToUnicodeCMap(s, tmp);
      for (const [k, v] of tmp.entries()) {
        if (k.length === 4 && !cmap.has(k)) cmap.set(k, v);
      }
    }
  }
  const parts = [];
  for (const s of rawStreams) {
    if (s.includes("BT") && s.includes("ET") && (s.includes("Tj") || s.includes("TJ"))) {
      const t = extractTextFromPdfContentStream(s, cmap);
      if (t.trim()) parts.push(t);
    }
  }
  return parts.join("\n\n");
}

async function extractTextFromPdfFile(file) {
  const buf = await file.arrayBuffer();

  // Tier 1: PDF.js v4 with same-origin Blob workerSrc, timeout guard, & 2-column line reconstruction
  const pdfjs = await getPdfJsLib();
  if (pdfjs) {
    let pdf = null;
    try {
      const copy = new Uint8Array(buf.slice(0));
      const loadingTask = pdfjs.getDocument({
        data: copy,
        useSystemFonts: true,
        disableFontFace: true,
      });
      pdf = await Promise.race([
        loadingTask.promise,
        new Promise((_, reject) => setTimeout(() => reject(new Error("PDF parse timeout")), 15000)),
      ]);
      let fullText = "";
      const maxPages = Math.min(pdf.numPages, 80);
      for (let p = 1; p <= maxPages; p++) {
        const page = await pdf.getPage(p);
        const vp = page.getViewport({ scale: 1.0 });
        const tc = await page.getTextContent();
        fullText += reconstructPdfJsPageLines(tc.items, vp?.width || 612) + "\n\n";
      }
      if (fullText.trim().length > 40) return fullText;
    } catch {
      // Fall through cleanly to built-in offline FlateDecode PDF extractor
    } finally {
      if (pdf) {
        try {
          await pdf.destroy();
        } catch {}
      }
    }
  }

  // Tier 2: Built-in pure-JS FlateDecode + BT..ET extractor (100% offline fallback)
  try {
    const offlineText = await extractPdfTextOfflineFlate(buf);
    if (offlineText.trim().length > 40) return offlineText;
  } catch {}

  // Tier 3: Raw ASCII string fallback for uncompressed/exotic PDFs
  const raw = new TextDecoder("latin1").decode(new Uint8Array(buf));
  const chunks = raw.match(/[\x20-\x7E]{6,}/g) || [];
  const fallback = chunks.join("\n");
  if (fallback.trim().length < 40) {
    showToast(`"${file.name}" appears to be a scanned image PDF with no extractable text.`);
  }
  return fallback;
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
  state.isDefaultVault = false;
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
              // Assign explicit depth = d - 1 (at d=2: upgrades Direct Sources on Level 1 and adds Level 2 sources;
              // at d=3: upgrades Level 2 papers and adds Level 3 sources, etc.)
              const refLimit = d >= 3 ? 8 : 12;
              const payload = await convertWorkToPaperPayload(w, id, signal, true, refLimit);
              if (signal.aborted) return;
              const { _rawWork, ...wasmPayload } = payload;
              wasmPayload.depth = d - 1;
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

const IGNORED_FOLDER_SEGMENTS = new Set([
  ".git",
  ".obsidian",
  ".trash",
  ".vscode",
  "node_modules",
  "__macosx",
]);

function getUploadPath(file) {
  return String(file?._relPath || file?.webkitRelativePath || file?.name || "")
    .replace(/\\/g, "/")
    .replace(/^\/+/, "");
}

function isHiddenOrIgnoredPath(relPath) {
  const parts = String(relPath || "").split("/");
  return parts.some((seg) => !seg || seg.startsWith(".") || IGNORED_FOLDER_SEGMENTS.has(seg.toLowerCase()));
}

function isSupportedUploadFile(file) {
  const rel = getUploadPath(file);
  if (isHiddenOrIgnoredPath(rel)) return false;
  const lower = String(file?.name || "").toLowerCase();
  return (
    lower.endsWith(".pdf") ||
    lower.endsWith(".md") ||
    lower.endsWith(".markdown") ||
    lower.endsWith(".bib") ||
    lower.endsWith(".json")
  );
}

function filterSupportedFiles(files, fromFolder = false) {
  const valid = [];
  const rejected = [];
  for (const f of files) {
    if (isSupportedUploadFile(f)) valid.push(f);
    else rejected.push(f.name);
  }
  if (fromFolder) {
    if (valid.length === 0) {
      showToast("No supported .pdf, .md, .bib, or .json files found in that folder.");
    }
  } else if (rejected.length > 0) {
    showToast(
      `Skipped unsupported file${rejected.length === 1 ? "" : "s"} (${rejected.slice(0, 3).join(", ")}). Supported: .pdf, .md, .bib, .json`
    );
  }
  return valid;
}

async function readDirectoryEntriesRecursive(dirEntry, prefix = "") {
  const reader = dirEntry.createReader();
  const entries = [];
  // FileSystemDirectoryReader.readEntries returns at most ~100 entries per call; loop until empty
  while (true) {
    const batch = await new Promise((resolve, reject) => reader.readEntries(resolve, reject));
    if (!batch || batch.length === 0) break;
    entries.push(...batch);
  }

  const out = [];
  for (const entry of entries) {
    const name = entry.name || "";
    if (!name || name.startsWith(".") || IGNORED_FOLDER_SEGMENTS.has(name.toLowerCase())) {
      continue;
    }
    const rel = prefix ? `${prefix}/${name}` : name;
    if (entry.isDirectory) {
      const sub = await readDirectoryEntriesRecursive(entry, rel);
      out.push(...sub);
    } else if (entry.isFile) {
      const file = await new Promise((resolve) => entry.file(resolve, () => resolve(null)));
      if (file) {
        try {
          Object.defineProperty(file, "_relPath", { value: rel, configurable: true });
        } catch {
          file._relPath = rel;
        }
        out.push(file);
      }
    }
  }
  return out;
}

async function extractFilesFromDataTransfer(dt) {
  if (!dt) return { files: [], fromFolder: false };
  const items = Array.from(dt.items || []);
  const entries = items
    .map((it) => (typeof it.webkitGetAsEntry === "function" ? it.webkitGetAsEntry() : null))
    .filter(Boolean);

  if (entries.length > 0) {
    const hasDir = entries.some((en) => en.isDirectory);
    const collected = [];
    for (const entry of entries) {
      if (entry.isDirectory) {
        if (!entry.name.startsWith(".") && !IGNORED_FOLDER_SEGMENTS.has(entry.name.toLowerCase())) {
          const sub = await readDirectoryEntriesRecursive(entry, entry.name);
          collected.push(...sub);
        }
      } else if (entry.isFile) {
        const file = await new Promise((resolve) => entry.file(resolve, () => resolve(null)));
        if (file) collected.push(file);
      }
    }
    return { files: collected, fromFolder: hasDir };
  }

  return { files: Array.from(dt.files || []), fromFolder: false };
}

function renderCompactChips(container, files, onRemoveSingle, onClearAll) {
  container.innerHTML = "";
  if (files.length === 0) return;

  if (files.length > 8) {
    const topFolders = new Set(
      files
        .map((f) => {
          const p = getUploadPath(f);
          return p.includes("/") ? p.split("/")[0] : null;
        })
        .filter(Boolean)
    );
    const label =
      topFolders.size === 1
        ? `📁 ${Array.from(topFolders)[0]} (${files.length} files)`
        : `📁 ${files.length} files selected`;
    const chip = document.createElement("span");
    chip.className = "file-chip";
    chip.innerHTML = `<span>${escapeHtml(label)}</span><button type="button" title="Clear all">✕</button>`;
    chip.querySelector("button").addEventListener("click", onClearAll);
    container.appendChild(chip);
    return;
  }

  files.forEach((f, idx) => {
    const chip = document.createElement("span");
    chip.className = "file-chip";
    const display = getUploadPath(f);
    chip.innerHTML = `<span>${escapeHtml(display)}</span><button type="button" title="Remove">✕</button>`;
    chip.querySelector("button").addEventListener("click", () => onRemoveSingle(idx));
    container.appendChild(chip);
  });
}

function renderFileChips() {
  renderCompactChips(
    els.fileChips,
    state.pendingFiles,
    (idx) => {
      state.pendingFiles.splice(idx, 1);
      renderFileChips();
    },
    () => {
      state.pendingFiles = [];
      renderFileChips();
    }
  );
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
  els.promptAttachments.hidden = state.promptFiles.length === 0;
  els.btnCenterClear.hidden =
    els.centerSearchInput.value.trim().length === 0 && state.promptFiles.length === 0;
  renderCompactChips(
    els.promptAttachments,
    state.promptFiles,
    (idx) => {
      state.promptFiles.splice(idx, 1);
      renderPromptAttachments();
    },
    () => {
      state.promptFiles = [];
      renderPromptAttachments();
    }
  );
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

function syncUiFromConfig(cfg) {
  if (!cfg || typeof cfg !== "object") return;
  if (typeof cfg.show_cluster_bubbles === "boolean") els.chkBubbles.checked = cfg.show_cluster_bubbles;
  if (typeof cfg.include_orphans === "boolean") els.chkOrphans.checked = cfg.include_orphans;
  if (typeof cfg.include_pdf_sources === "boolean") els.chkPdfSrc.checked = cfg.include_pdf_sources;
  if (typeof cfg.min_shared_citations === "number") {
    const v = Math.max(1, Math.min(5, Math.round(cfg.min_shared_citations)));
    els.rngMinCite.value = String(v);
    els.valMinCite.textContent = String(v);
  }
  if (typeof cfg.max_sources_per_paper === "number" && els.rngMaxSources) {
    const v = cfg.max_sources_per_paper === 0 ? 31 : Math.max(1, Math.min(30, Math.round(cfg.max_sources_per_paper)));
    els.rngMaxSources.value = String(v);
    if (els.valMaxSources) els.valMaxSources.textContent = v >= 31 ? "All" : String(v);
  }
  if (typeof cfg.spread === "number") {
    els.rngSpread.value = String(cfg.spread);
    els.valSpread.textContent = cfg.spread.toFixed(2);
  }
  if (typeof cfg.looseness === "number") {
    els.rngLooseness.value = String(cfg.looseness);
    els.valLooseness.textContent = cfg.looseness.toFixed(2);
  }
  if (typeof cfg.cluster_strength === "number") {
    els.rngCluster.value = String(cfg.cluster_strength);
    els.valCluster.textContent = cfg.cluster_strength.toFixed(2);
  }
  if (typeof cfg.color_mode === "string") {
    els.selColor.value = cfg.color_mode;
  }
  if (typeof cfg.research_mode === "boolean") {
    state.studioMode = cfg.research_mode ? "research" : "obsidian";
    els.modeResearch?.classList.toggle("active", cfg.research_mode);
    els.modeObsidian?.classList.toggle("active", !cfg.research_mode);
  }
}

function importStateJsonText(jsonText, sourceLabel = "state.json", isDefault = false) {
  const res = state.wasm.importState(jsonText);
  if (!res.ok) {
    showToast(`Failed to import "${sourceLabel}": ${res.error}`);
    return false;
  }
  state.isDefaultVault = isDefault;
  state.highlightedClusterLabel = null;
  state.selectedNodeKeys.clear();
  state.seededWorks.clear();
  clearFocusQuery();
  syncUiFromConfig(res.config);
  setSnapshot(state.wasm.getSnapshot());
  fitToView();
  refreshSidebarFromSnapshot();
  if (!isDefault) {
    const s = state.snap?.stats;
    showToast(
      `Imported "${sourceLabel}" (${s?.visible_nodes || 0} nodes, ${s?.visible_edges || 0} links)`,
      "info"
    );
  }
  return true;
}

async function ingestUploadedFilesIntoCurrentGraph(rawFiles, replaceExisting = false, fromFolder = false) {
  const files = filterSupportedFiles(Array.from(rawFiles || []), fromFolder);
  if (files.length === 0) return;

  // If a JSON state snapshot / custom map file was uploaded, import it directly!
  const jsonFile = files.find((f) => f.name.toLowerCase().endsWith(".json"));
  if (jsonFile && files.length === 1) {
    abortActiveFetch();
    setLoading(true, "Importing JSON graph state…", jsonFile.name, false);
    try {
      const text = await jsonFile.text();
      importStateJsonText(text, jsonFile.name, false);
    } catch (err) {
      showToast(`Failed to read "${jsonFile.name}": ${err?.message || "unexpected error"}`);
    } finally {
      setLoading(false);
    }
    return;
  }

  const docFiles = files.filter((f) => !f.name.toLowerCase().endsWith(".json"));
  if (docFiles.length === 0) return;

  abortActiveFetch();
  const gen = ++state.loadGen;
  clearFocusQuery();

  const hasPdfOrBib = docFiles.some((f) => {
    const l = f.name.toLowerCase();
    return l.endsWith(".pdf") || l.endsWith(".bib");
  });
  const isResearch = fromFolder
    ? hasPdfOrBib
    : state.studioMode === "research" || hasPdfOrBib;
  state.isDefaultVault = false;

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
    state.selectedNodeKeys.clear();
    state.seededWorks.clear();
  } else {
    ensureSinglePaperSourcesVisible();
  }

  const prevCitations = state.snap?.stats?.visible_citations || 0;
  const prevEdges = state.snap?.stats?.visible_edges || 0;
  let pdfCount = 0;

  setLoading(true, "Processing documents…", `Reading ${docFiles.length} file${docFiles.length === 1 ? "" : "s"}`, false);
  try {
    for (let i = 0; i < docFiles.length; i++) {
      if (state.loadGen !== gen) return;
      const f = docFiles[i];
      const relPath = getUploadPath(f);
      setLoading(true, `Processing file ${i + 1}/${docFiles.length}…`, relPath, false);
      try {
        const lower = f.name.toLowerCase();
        if (lower.endsWith(".pdf")) {
          pdfCount++;
          const text = await extractTextFromPdfFile(f);
          if (state.loadGen !== gen) return;
          state.wasm.addPdfText(relPath, text);
        } else if (lower.endsWith(".bib")) {
          const text = await f.text();
          if (state.loadGen !== gen) return;
          state.wasm.addBibtex(relPath, text);
        } else {
          const text = await f.text();
          if (state.loadGen !== gen) return;
          state.wasm.addMarkdown(relPath, text, isResearch);
        }
        setSnapshot(state.wasm.getSnapshot());
        refreshSidebarFromSnapshot();
      } catch (err) {
        showToast(`Failed to parse "${relPath}": ${err?.message || "unexpected format"}`);
      }
    }
    if (state.loadGen === gen) {
      fitToView();
      const s = state.snap?.stats;
      const addedSources = replaceExisting
        ? (s?.visible_citations || 0)
        : Math.max(0, (s?.visible_citations || 0) - prevCitations);
      const addedLinks = replaceExisting
        ? (s?.visible_edges || 0)
        : Math.max(0, (s?.visible_edges || 0) - prevEdges);
      if (pdfCount > 0 && addedSources === 0) {
        showToast(
          `Loaded ${pdfCount} PDF${pdfCount === 1 ? "" : "s"}, but no bibliography references were detected (may be a scanned/non-reference PDF).`
        );
      } else {
        showToast(
          `Loaded ${docFiles.length} file${docFiles.length === 1 ? "" : "s"} — ${addedSources > 0 ? `${addedSources} cited sources` : `${addedLinks} links`} extracted.`,
          "info"
        );
      }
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

  if (attached.length > 0) {
    state.promptFiles = [];
    renderPromptAttachments();
    await ingestUploadedFilesIntoCurrentGraph(attached, state.isDefaultVault);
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

  // 2. Check if it matches any node already in the graph (unless user starts with "find:" / "add:")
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
        state.isDefaultVault = false;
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
          state.selectedNodeKeys.clear();
          state.selectedNodeKeys.add(added.key || String(added.id));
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

// ============================================================
// Linked Citations (.bib) & Obsidian Notes (.md) Export Modal
// Supports single-node, Shift+click multi-select, and full graph
// ============================================================

function isBibSourceEntry(entry) {
  if (!entry) return false;
  if (typeof entry.is_published === "boolean") return entry.is_published;
  if (entry.kind === "Citation") return true;
  return Boolean(entry.doi || entry.arxiv || (entry.authors && entry.authors.length > 0));
}

function computeLinkedScopeKeys(entries, selectedKeys) {
  const byKey = new Map(entries.map((e) => [e.node_key, e]));
  const result = new Set();
  const directSourceKeys = new Set();

  for (const sk of selectedKeys) {
    result.add(sk);
    const entry = byKey.get(sk);
    if (!entry) continue;
    if (isBibSourceEntry(entry)) {
      directSourceKeys.add(sk);
    }
    for (const dst of entry.links_to_keys || []) {
      result.add(dst);
      const dstEntry = byKey.get(dst);
      if (!dstEntry) continue;
      if (isBibSourceEntry(dstEntry)) {
        directSourceKeys.add(dst);
      }
      // Traverse 2-hop wikilink -> #source / DOI / arXiv / URL so selecting an Obsidian note
      // surfaces BibTeX sources referenced through linked notes & #source wrapper notes!
      for (const sub of dstEntry.links_to_keys || []) {
        const subEntry = byKey.get(sub);
        if (!subEntry) continue;
        if (dstEntry.is_source_note && subEntry.kind !== "Note") {
          result.add(sub);
          if (isBibSourceEntry(subEntry)) directSourceKeys.add(sub);
        } else if (isBibSourceEntry(subEntry)) {
          result.add(sub);
        }
      }
    }
    for (const src of entry.linked_from_keys || []) {
      result.add(src);
    }
  }
  return { scopeKeys: result, directSourceKeys };
}

function getScopedBibEntries() {
  if (state.bibScope === "selected" && state.selectedNodeKeys.size > 0) {
    return state.bibEntries.filter((e) => state.selectedNodeKeys.has(e.node_key));
  }
  if (state.bibScope === "linked" && state.bibScopeKeys) {
    return state.bibEntries.filter((e) => state.bibScopeKeys.has(e.node_key));
  }
  return state.bibEntries;
}

function getFilteredBibEntries() {
  const q = state.bibSearchQuery.trim().toLowerCase();
  return getScopedBibEntries().filter((e) => {
    if (state.bibFilterKind !== "all" && e.kind !== state.bibFilterKind) return false;
    if (!q) return true;
    return (
      e.title.toLowerCase().includes(q) ||
      e.citekey.toLowerCase().includes(q) ||
      (e.doi && e.doi.toLowerCase().includes(q)) ||
      (e.arxiv && e.arxiv.toLowerCase().includes(q)) ||
      (e.tags || []).some((t) => t.toLowerCase().includes(q.replace(/^#/, ""))) ||
      (e.authors || []).some((a) => a.toLowerCase().includes(q)) ||
      (e.referenced_by || []).some((r) => r.toLowerCase().includes(q))
    );
  });
}

function updateExportModalPreviewAndCount() {
  const scoped = getScopedBibEntries();
  const total = scoped.length;
  const activeSelectedKeys = new Set(
    scoped.filter((e) => state.bibSelectedKeys.has(e.node_key)).map((e) => e.node_key)
  );
  if (els.bibSelectedCount) {
    els.bibSelectedCount.textContent = `${activeSelectedKeys.size} / ${total}`;
  }
  const isMd = state.bibFormat === "md";
  if (els.bibPreviewSummary) {
    els.bibPreviewSummary.innerHTML = isMd
      ? "Preview generated Obsidian <code>.md</code> output"
      : "Preview generated <code>.bib</code> output";
  }
  if (els.btnBibCopy) {
    els.btnBibCopy.textContent = isMd ? "Copy Markdown" : "Copy BibTeX";
  }
  if (els.btnBibDownload) {
    els.btnBibDownload.textContent = isMd ? "Download linked-notes.md" : "Download references.bib";
  }
  if (els.bibPreview && state.wasm) {
    if (activeSelectedKeys.size === 0) {
      els.bibPreview.textContent = isMd ? "<!-- No entries selected. -->" : "% No sources selected.";
    } else {
      els.bibPreview.textContent = isMd
        ? state.wasm.exportObsidianMd(activeSelectedKeys)
        : state.wasm.exportBibtex(activeSelectedKeys);
    }
  }
}

function renderBibtexModalList() {
  if (!els.bibEntryList) return;
  const filtered = getFilteredBibEntries();
  els.bibEntryList.innerHTML = "";
  if (filtered.length === 0) {
    els.bibEntryList.innerHTML = `<div class="bib-empty">${
      state.bibEntries.length === 0
        ? "No sources or notes found in the current graph yet."
        : "No items match your current filter."
    }</div>`;
    updateExportModalPreviewAndCount();
    return;
  }

  for (const entry of filtered) {
    const row = document.createElement("label");
    row.className = "bib-row";
    const checked = state.bibSelectedKeys.has(entry.node_key);
    const kindLabel =
      entry.kind === "Citation"
        ? "Source"
        : entry.kind === "Url"
          ? "URL"
          : entry.kind === "UnresolvedNote"
            ? "Linked File"
            : state.snap?.stats?.research_mode
              ? "Paper"
              : "Note";
    const metaParts = [kindLabel];
    if (entry.authors?.length) metaParts.push(entry.authors.slice(0, 2).join(", "));
    if (entry.year) metaParts.push(entry.year);
    if (entry.doi) metaParts.push(`DOI:${entry.doi}`);
    else if (entry.arxiv) metaParts.push(`arXiv:${entry.arxiv}`);
    else if (entry.tags?.length) metaParts.push(entry.tags.slice(0, 3).map((t) => `#${t}`).join(" "));
    const refsHtml = entry.referenced_by?.length
      ? `<div class="bib-row-refs">Referenced by: ${escapeHtml(entry.referenced_by.slice(0, 4).join(", "))}${
          entry.referenced_by.length > 4 ? ` (+${entry.referenced_by.length - 4} more)` : ""
        }</div>`
      : "";
    const badgeRight = state.bibFormat === "md"
      ? `[[${escapeHtml(entry.title)}]]`
      : `@${escapeHtml(entry.citekey)}`;

    row.innerHTML = `
      <input type="checkbox" ${checked ? "checked" : ""} />
      <div class="bib-row-main">
        <div class="bib-row-top">
          <span class="bib-row-title">${escapeHtml(entry.title)}</span>
          <span class="bib-row-key">${badgeRight}</span>
        </div>
        <div class="bib-row-meta">${escapeHtml(metaParts.join(" • "))}</div>
        ${refsHtml}
      </div>
    `;
    const cb = row.querySelector("input");
    cb.addEventListener("change", () => {
      if (cb.checked) state.bibSelectedKeys.add(entry.node_key);
      else state.bibSelectedKeys.delete(entry.node_key);
      updateExportModalPreviewAndCount();
    });
    els.bibEntryList.appendChild(row);
  }
  updateExportModalPreviewAndCount();
}

function applyScopeDefaultChecks() {
  const scoped = getScopedBibEntries();
  const isResearch = Boolean(state.snap?.stats?.research_mode);

  if (state.bibScope === "selected") {
    state.bibSelectedKeys = new Set(scoped.map((e) => e.node_key));
    return;
  }

  if (state.bibScope === "linked") {
    if (isResearch) {
      // Research mode: ONLY directly selected/added papers ON by default; parsed cited sources stay OFF unless checked
      state.bibSelectedKeys = new Set(
        scoped
          .filter((e) => state.selectedNodeKeys.has(e.node_key))
          .map((e) => e.node_key)
      );
    } else {
      // Obsidian mode: ONLY direct BibTeX sources resolved from the selected notes' [[wikilinks]] ON by default;
      // other linked concept notes & indirect sources stay OFF unless the user turns them on
      const directSet = state.bibDirectSourceKeys || new Set();
      state.bibSelectedKeys = new Set(
        scoped
          .filter((e) => directSet.has(e.node_key))
          .map((e) => e.node_key)
      );
    }
    return;
  }

  // Entire Graph: ONLY direct papers added (research mode) or direct #source/DOI entries (Obsidian mode) ON by default
  state.bibSelectedKeys = new Set(
    scoped.filter((e) => e.default_selected).map((e) => e.node_key)
  );
}

function openExportModal(preferredFormat = null) {
  if (!state.wasm || !els.bibtexModal) return;
  state.bibEntries = state.wasm.getBibtexEntries();
  const hasSelection = state.selectedNodeKeys.size > 0;
  if (hasSelection) {
    const { scopeKeys, directSourceKeys } = computeLinkedScopeKeys(
      state.bibEntries,
      state.selectedNodeKeys
    );
    state.bibScopeKeys = scopeKeys;
    state.bibDirectSourceKeys = directSourceKeys;
    state.bibScope = "linked";
    if (els.bibScopePills) els.bibScopePills.hidden = false;
  } else {
    state.bibScopeKeys = null;
    state.bibDirectSourceKeys = null;
    state.bibScope = "all";
    if (els.bibScopePills) els.bibScopePills.hidden = true;
  }

  // Always default to BibTeX (.bib) unless caller explicitly chose another format
  state.bibFormat = preferredFormat || "bib";
  state.bibFilterKind = "all";
  state.bibSearchQuery = "";
  if (els.bibSearchInput) els.bibSearchInput.value = "";
  els.bibScopePills?.querySelectorAll(".mode-pill").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.scope === state.bibScope);
  });
  els.bibFormatPills?.querySelectorAll(".mode-pill").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.format === state.bibFormat);
  });
  els.bibKindPills?.querySelectorAll(".mode-pill").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.kind === "all");
  });

  applyScopeDefaultChecks();
  els.bibtexModal.hidden = false;
  renderBibtexModalList();
  els.bibSearchInput?.focus();
}

function wireControls() {
  // Collapsible toolbar controls (starts collapsed by default)
  els.btnToggleSidebar.addEventListener("click", () => {
    const isCollapsed = els.graphStage.classList.contains("sidebar-collapsed");
    setSidebarOpen(isCollapsed);
  });
  els.btnCloseSidebar.addEventListener("click", () => setSidebarOpen(false));
  els.btnMultiSelect?.addEventListener("click", () => {
    state.multiSelectMode = !state.multiSelectMode;
    updateMultiSelectButton();
  });
  els.btnClearSelection.addEventListener("click", () => {
    state.selectedNodeKeys.clear();
    state.multiSelectMode = false;
    updateInspector();
  });

  // Keep canvas crisp whenever sidebar opens/closes
  if (window.ResizeObserver) {
    new ResizeObserver(() => resizeCanvas()).observe(els.canvasWrap);
  }

  // Sticky bottom Claude-style prompt bar, instant file & folder upload
  els.btnCenterUpload.addEventListener("click", () => els.centerFileInput.click());
  els.btnCenterFolder?.addEventListener("click", () => els.centerFolderInput.click());
  els.centerFileInput.addEventListener("change", async () => {
    const files = filterSupportedFiles(Array.from(els.centerFileInput.files || []), false);
    els.centerFileInput.value = "";
    if (files.length > 0) {
      await ingestUploadedFilesIntoCurrentGraph(files, state.isDefaultVault, false);
    }
  });
  els.centerFolderInput?.addEventListener("change", async () => {
    const files = filterSupportedFiles(Array.from(els.centerFolderInput.files || []), true);
    els.centerFolderInput.value = "";
    if (files.length > 0) {
      await ingestUploadedFilesIntoCurrentGraph(files, state.isDefaultVault, true);
    }
  });
  els.centerSearchForm.addEventListener("dragover", (e) => {
    e.preventDefault();
    els.centerSearchForm.classList.add("dragover");
  });
  els.centerSearchForm.addEventListener("dragleave", () => {
    els.centerSearchForm.classList.remove("dragover");
  });
  els.centerSearchForm.addEventListener("drop", async (e) => {
    e.preventDefault();
    els.centerSearchForm.classList.remove("dragover");
    const { files: dropped, fromFolder } = await extractFilesFromDataTransfer(e.dataTransfer);
    const files = filterSupportedFiles(dropped, fromFolder);
    if (files.length > 0) {
      await ingestUploadedFilesIntoCurrentGraph(files, state.isDefaultVault, fromFolder);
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

  // Export modal bindings (Quill FAB, sidebar button, scope/format/filter switches)
  els.btnOpenBibtex?.addEventListener("click", () => openExportModal());
  els.btnExportCitationsSidebar?.addEventListener("click", () => openExportModal());
  els.btnCloseBibtex?.addEventListener("click", () => { els.bibtexModal.hidden = true; });
  els.bibtexModal?.addEventListener("click", (e) => {
    if (e.target === els.bibtexModal) els.bibtexModal.hidden = true;
  });
  els.bibScopePills?.addEventListener("click", (e) => {
    const btn = e.target.closest(".mode-pill");
    if (!btn) return;
    state.bibScope = btn.dataset.scope || "all";
    els.bibScopePills.querySelectorAll(".mode-pill").forEach((b) => {
      b.classList.toggle("active", b === btn);
    });
    applyScopeDefaultChecks();
    renderBibtexModalList();
  });
  els.bibFormatPills?.addEventListener("click", (e) => {
    const btn = e.target.closest(".mode-pill");
    if (!btn) return;
    state.bibFormat = btn.dataset.format || "bib";
    els.bibFormatPills.querySelectorAll(".mode-pill").forEach((b) => {
      b.classList.toggle("active", b === btn);
    });
    renderBibtexModalList();
  });
  els.bibSearchInput?.addEventListener("input", () => {
    state.bibSearchQuery = els.bibSearchInput.value;
    renderBibtexModalList();
  });
  els.bibKindPills?.addEventListener("click", (e) => {
    const btn = e.target.closest(".mode-pill");
    if (!btn) return;
    state.bibFilterKind = btn.dataset.kind || "all";
    els.bibKindPills.querySelectorAll(".mode-pill").forEach((b) => {
      b.classList.toggle("active", b === btn);
    });
    renderBibtexModalList();
  });
  els.btnBibSelectAll?.addEventListener("click", () => {
    for (const e of getFilteredBibEntries()) state.bibSelectedKeys.add(e.node_key);
    renderBibtexModalList();
  });
  els.btnBibSelectNone?.addEventListener("click", () => {
    for (const e of getFilteredBibEntries()) state.bibSelectedKeys.delete(e.node_key);
    renderBibtexModalList();
  });
  const getActiveExportKeys = () => {
    const scoped = getScopedBibEntries();
    return new Set(scoped.filter((e) => state.bibSelectedKeys.has(e.node_key)).map((e) => e.node_key));
  };
  els.btnBibCopy?.addEventListener("click", async () => {
    const activeKeys = getActiveExportKeys();
    if (activeKeys.size === 0) {
      showToast("Select at least one entry to copy.");
      return;
    }
    const isMd = state.bibFormat === "md";
    const text = isMd
      ? state.wasm.exportObsidianMd(activeKeys)
      : state.wasm.exportBibtex(activeKeys);
    try {
      await navigator.clipboard.writeText(text);
      const prev = els.btnBibCopy.textContent;
      els.btnBibCopy.textContent = "Copied!";
      setTimeout(() => { els.btnBibCopy.textContent = prev; }, 1400);
    } catch {
      showToast(`Clipboard copy failed — use Download instead.`);
    }
  });
  els.btnBibDownload?.addEventListener("click", () => {
    const activeKeys = getActiveExportKeys();
    if (activeKeys.size === 0) {
      showToast("Select at least one entry to export.");
      return;
    }
    const isMd = state.bibFormat === "md";
    const text = isMd
      ? state.wasm.exportObsidianMd(activeKeys)
      : state.wasm.exportBibtex(activeKeys);
    triggerDownload(
      new Blob([text], { type: isMd ? "text/markdown;charset=utf-8" : "application/x-bibtex;charset=utf-8" }),
      isMd ? "linked-notes.md" : "references.bib"
    );
    els.bibtexModal.hidden = true;
  });

  // ============================================================
  // Bottom-Right "+" Button -> Quick-Add Sources / Notes Modal
  // ============================================================
  const renderAddModalChips = () => {
    if (!els.addFileChips) return;
    renderCompactChips(
      els.addFileChips,
      state.addModalFiles,
      (idx) => {
        state.addModalFiles.splice(idx, 1);
        renderAddModalChips();
      },
      () => {
        state.addModalFiles = [];
        renderAddModalChips();
      }
    );
  };

  const openAddModal = () => {
    if (!els.addModal) return;
    state.addModalFiles = [];
    renderAddModalChips();
    if (els.addRefsTextarea) els.addRefsTextarea.value = "";
    if (els.chkAddReplace) els.chkAddReplace.checked = false;
    els.addModal.hidden = false;
  };

  els.btnOpenAddModal?.addEventListener("click", openAddModal);
  els.btnCloseAdd?.addEventListener("click", () => { els.addModal.hidden = true; });
  els.btnCancelAdd?.addEventListener("click", () => { els.addModal.hidden = true; });
  els.addModal?.addEventListener("click", (e) => {
    if (e.target === els.addModal) els.addModal.hidden = true;
  });
  els.btnAddPickFiles?.addEventListener("click", () => els.addFileInput?.click());
  els.btnAddPickFolder?.addEventListener("click", () => els.addFolderInput?.click());
  els.addFileInput?.addEventListener("change", () => {
    const valid = filterSupportedFiles(Array.from(els.addFileInput.files || []), false);
    els.addFileInput.value = "";
    if (valid.length > 0) {
      state.addModalFiles.push(...valid);
      renderAddModalChips();
    }
  });
  els.addFolderInput?.addEventListener("change", () => {
    const valid = filterSupportedFiles(Array.from(els.addFolderInput.files || []), true);
    els.addFolderInput.value = "";
    if (valid.length > 0) {
      state.addModalFiles.push(...valid);
      renderAddModalChips();
    }
  });
  els.btnConfirmAdd?.addEventListener("click", async () => {
    const files = state.addModalFiles.slice();
    const refs = (els.addRefsTextarea?.value || "")
      .split(/[\n,]+/)
      .map((s) => s.trim())
      .filter(Boolean);
    const replace = Boolean(els.chkAddReplace?.checked);

    if (files.length === 0 && refs.length === 0) {
      showToast("Pick at least one file/folder or paste a DOI/URL to add.");
      return;
    }

    els.addModal.hidden = true;
    state.addModalFiles = [];
    renderAddModalChips();

    if (files.length > 0) {
      const fromFolder = files.some((f) => getUploadPath(f).includes("/"));
      await ingestUploadedFilesIntoCurrentGraph(files, replace || state.isDefaultVault, fromFolder);
    } else if (replace) {
      state.wasm.clearVault(true);
      state.isDefaultVault = false;
      state.highlightedClusterLabel = null;
      state.selectedNodeKeys.clear();
      state.seededWorks.clear();
    }

    if (refs.length > 0) {
      await streamRemoteRefs(refs, parseInt(els.rngDepth?.value || "1", 10) || 1);
    }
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
  els.rngMaxSources?.addEventListener("input", () => {
    const raw = parseInt(els.rngMaxSources.value, 10);
    const cap = raw >= 31 ? 0 : raw;
    if (els.valMaxSources) els.valMaxSources.textContent = cap === 0 ? "All" : String(cap);
    pushConfig({ max_sources_per_paper: cap });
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

  // Exports & Lossless JSON State Import/Export
  els.btnExportSvg.addEventListener("click", () => {
    const svg = state.wasm.exportSvg(1800, 1200, state.showLabels);
    triggerDownload(new Blob([svg], { type: "image/svg+xml;charset=utf-8" }), "knowledge-graph.svg");
  });
  els.btnExportPng.addEventListener("click", exportPngImage);
  els.btnExportState?.addEventListener("click", () => {
    const json = state.wasm.exportState();
    triggerDownload(
      new Blob([json], { type: "application/json;charset=utf-8" }),
      "knowledge-graph-state.json"
    );
    showToast("Exported lossless graph state to knowledge-graph-state.json", "info");
  });
  els.btnImportState?.addEventListener("click", () => els.stateImportInput?.click());
  els.stateImportInput?.addEventListener("change", async () => {
    const file = els.stateImportInput.files?.[0];
    els.stateImportInput.value = "";
    if (!file) return;
    try {
      const text = await file.text();
      importStateJsonText(text, file.name, false);
    } catch (err) {
      showToast(`Failed to read "${file.name}": ${err?.message || "unexpected error"}`);
    }
  });

  // Upload Studio mode switch
  const setStudioMode = (mode) => {
    state.studioMode = mode;
    els.modeResearch.classList.toggle("active", mode === "research");
    els.modeObsidian.classList.toggle("active", mode === "obsidian");
  };
  els.modeResearch.addEventListener("click", () => setStudioMode("research"));
  els.modeObsidian.addEventListener("click", () => setStudioMode("obsidian"));

  // File & folder dropzone
  els.btnBrowse.addEventListener("click", () => els.fileInput.click());
  els.btnBrowseFolder?.addEventListener("click", (e) => {
    e.stopPropagation();
    els.folderInput.click();
  });
  els.dropzone.addEventListener("click", (e) => {
    if (e.target !== els.btnBrowse && e.target !== els.btnBrowseFolder) els.fileInput.click();
  });
  els.fileInput.addEventListener("change", () => {
    const valid = filterSupportedFiles(Array.from(els.fileInput.files || []), false);
    for (const f of valid) state.pendingFiles.push(f);
    els.fileInput.value = "";
    renderFileChips();
  });
  els.folderInput?.addEventListener("change", () => {
    const valid = filterSupportedFiles(Array.from(els.folderInput.files || []), true);
    for (const f of valid) state.pendingFiles.push(f);
    els.folderInput.value = "";
    renderFileChips();
  });
  els.dropzone.addEventListener("dragover", (e) => {
    e.preventDefault();
    els.dropzone.classList.add("dragover");
  });
  els.dropzone.addEventListener("dragleave", () => els.dropzone.classList.remove("dragover"));
  els.dropzone.addEventListener("drop", async (e) => {
    e.preventDefault();
    els.dropzone.classList.remove("dragover");
    const { files: dropped, fromFolder } = await extractFilesFromDataTransfer(e.dataTransfer);
    const valid = filterSupportedFiles(dropped, fromFolder);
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
      showToast("Upload at least one .md/.bib/.pdf/.json file or paste a DOI/URL first.");
      return;
    }

    // Direct JSON state load if user dropped a single .json file in Upload Studio
    if (
      state.pendingFiles.length === 1 &&
      refs.length === 0 &&
      state.pendingFiles[0].name.toLowerCase().endsWith(".json")
    ) {
      const jf = state.pendingFiles[0];
      state.pendingFiles = [];
      renderFileChips();
      window.scrollTo({ top: 0, behavior: "smooth" });
      setLoading(true, "Importing JSON graph state…", jf.name, false);
      try {
        const text = await jf.text();
        importStateJsonText(text, jf.name, false);
      } catch (err) {
        showToast(`Failed to read "${jf.name}": ${err?.message || "unexpected error"}`);
      } finally {
        setLoading(false);
      }
      return;
    }

    abortActiveFetch();
    const gen = ++state.loadGen;
    clearFocusQuery();
    window.scrollTo({ top: 0, behavior: "smooth" });

    const filesToProcess = state.pendingFiles.filter((f) => !f.name.toLowerCase().endsWith(".json"));
    const hasPdfOrBib = filesToProcess.some((f) => {
      const l = f.name.toLowerCase();
      return l.endsWith(".pdf") || l.endsWith(".bib");
    });
    const isResearch = state.studioMode === "research" || refs.length > 0 || hasPdfOrBib;
    const depth = parseInt(els.studioDepth.value, 10) || 1;
    state.isDefaultVault = false;
    els.chkBubbles.checked = els.studioBubbles.checked;
    els.chkOrphans.checked = !els.studioNoOrphans.checked;
    els.chkPdfSrc.checked = !els.studioNoPdf.checked;
    els.rngDepth.value = String(depth);
    els.valDepth.textContent = String(depth);
    els.rngMinCite.value = "1";
    els.valMinCite.textContent = "1";

    setLoading(true, "Processing uploaded documents…", "Parsing files and building graph", false);

    state.wasm.clearVault(isResearch);
    state.wasm.setConfig({
      research_mode: isResearch,
      show_cluster_bubbles: els.studioBubbles.checked,
      include_orphans: !els.studioNoOrphans.checked,
      include_pdf_sources: !els.studioNoPdf.checked,
      min_shared_citations: 1,
    });
    state.highlightedClusterLabel = null;
    state.selectedNodeKeys.clear();
    state.seededWorks.clear();

    try {
      for (let i = 0; i < filesToProcess.length; i++) {
        if (state.loadGen !== gen) return;
        const f = filesToProcess[i];
        const relPath = getUploadPath(f);
        setLoading(
          true,
          `Parsing file ${i + 1}/${filesToProcess.length}…`,
          relPath,
          false
        );
        try {
          const lower = f.name.toLowerCase();
          if (lower.endsWith(".pdf")) {
            const text = await extractTextFromPdfFile(f);
            if (state.loadGen !== gen) return;
            state.wasm.addPdfText(relPath, text);
          } else if (lower.endsWith(".bib")) {
            const text = await f.text();
            if (state.loadGen !== gen) return;
            state.wasm.addBibtex(relPath, text);
          } else {
            const text = await f.text();
            if (state.loadGen !== gen) return;
            state.wasm.addMarkdown(relPath, text, isResearch);
          }
          setSnapshot(state.wasm.getSnapshot());
          refreshSidebarFromSnapshot();
        } catch (err) {
          showToast(`Failed to parse "${relPath}": ${err?.message || "unexpected format"}`);
        }
      }

      if (state.loadGen !== gen) return;
      if (filesToProcess.length > 0) {
        fitToView();
        const s = state.snap?.stats;
        showToast(
          `Built graph from ${filesToProcess.length} file${filesToProcess.length === 1 ? "" : "s"} (${s?.visible_nodes || 0} nodes, ${s?.visible_citations || 0} cited sources).`,
          "info"
        );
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
// Boot WebAssembly Engine & Load Default Obsidian Vault
// ============================================================

const ASSET_VER = "20261226c";

async function loadWasmInstance() {
  const wasmUrl = `./graph_viz_web.wasm?v=${ASSET_VER}`;
  if (WebAssembly.instantiateStreaming) {
    try {
      const res = await WebAssembly.instantiateStreaming(fetch(wasmUrl), {});
      return res.instance;
    } catch {
      // Fallback for dev/static servers that serve .wasm with application/octet-stream
    }
  }
  const resp = await fetch(wasmUrl);
  if (!resp.ok) throw new Error(`HTTP ${resp.status} loading graph engine`);
  const bytes = await resp.arrayBuffer();
  const res = await WebAssembly.instantiate(bytes, {});
  return res.instance;
}

async function boot() {
  resizeCanvas();
  window.addEventListener("resize", resizeCanvas);
  setLoading(true, "Loading Obsidian Vault…", "Initializing interactive knowledge graph", false);

  try {
    const [instance, vaultResp] = await Promise.all([
      loadWasmInstance(),
      fetch(`./default-vault.json?v=${ASSET_VER}`),
    ]);

    state.wasm = new WasmGraphClient(instance);
    if (!vaultResp.ok) {
      throw new Error(`HTTP ${vaultResp.status} loading default-vault.json`);
    }
    const vaultJson = await vaultResp.text();
    importStateJsonText(vaultJson, "default-vault.json", true);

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
