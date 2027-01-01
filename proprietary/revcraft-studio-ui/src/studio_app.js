// RevCraft Studio — Zero-CDN Interactive 3D BIM & Cloud Workshare Client (Phase 8)
'use strict';

const state = {
  token: sessionStorage.getItem('revcraft_token') || '',
  authMode: sessionStorage.getItem('revcraft_auth_mode') === 'api_key' ? 'api_key' : 'bearer',
  scene: null,
  lodMode: 'auto',
  lodStats: { tier: 'high', instanced: 0, edges: 0, drawCalls: 0, streamedTotal: 0 },
  sceneStreamSeq: 0,
  mcpTools: null,
  mcpActivity: [],
  analytics: null,
  cloud: null,
  collab: null,
  bcfPins: [],
  families: [],
  selectedFamilyId: null,
  schedule: null,
  scheduleFilterCat: 'ALL',
  scheduleSearch: '',
  clashes: null,
  clashToleranceM: 0.0,
  clashDiscA: 'ALL',
  clashDiscB: 'ALL',
  clashIncludeHosted: false,
  clashBusy: false,
  highlightedClash: null,
  worksetConflictOverride: null,
  worksetConflictWorkset: null,
  selectedPinId: null,
  bcfPinMode: false,
  draft2dMode: false,
  draft2dCategory: 'Wall',
  draft2dStroke: null,
  pendingPin: null,
  renderedPins: [],
  sectionBox: { enabled: false, min_m: [-1, -1, -1], max_m: [12, 10, 5] },
  selectedId: null,
  selectedIds: new Set(),
  modelAudit: null,
  elemFilter: '',
  activeView: '3D Isometric',
  cam: { yaw: -0.68, pitch: 0.52, zoom: 34, panX: 0, panY: 0, target: [5, 4, 1.5] },
  useWebGl: true,
  glState: null,
  splitView: false,
  orthoHits: { plan: [], section: [], elev: [] },
  snapEnabled: true,
  snapStep: 0.25,
  snapMode: 'all',
  snapGuides: [],
  tempDims: [],
  renderedQuads: [],
  gizmoHandles: [],
  hoveredGizmo: null,
  sectionBoxHandles: [],
  hoveredSectionHandle: null,
  marqueeMode: false,
  marqueeRect: null,
  drag: null,
  ws: null,
  heartbeatTimer: null,
  wsReconnectTimer: null,
  wsReconnectAttempt: 0,
};

function authHeaders() {
  if (!state.token) return {};
  return state.authMode === 'api_key'
    ? { 'X-API-Key': state.token }
    : { 'Authorization': 'Bearer ' + state.token };
}

function setStatus(msg) {
  const el = document.getElementById('status-msg');
  if (el) el.textContent = msg;
}

function setWsStatus(text) {
  const el = document.getElementById('ws-status');
  if (el) el.textContent = text;
}

function setFormError(msg) {
  const el = document.getElementById('add-form-err');
  if (!el) return;
  el.textContent = msg || '';
  el.style.display = msg ? 'block' : 'none';
}

function openAuthModal() {
  const modeSel = document.getElementById('auth-mode-select');
  const input = document.getElementById('auth-token-input');
  const modal = document.getElementById('auth-modal');
  if (modeSel) modeSel.value = state.authMode;
  if (input) input.value = state.token;
  if (modal) modal.classList.add('open');
  if (input) input.focus();
}

function closeAuthModal() {
  const modal = document.getElementById('auth-modal');
  if (modal) modal.classList.remove('open');
}

function cancelActiveSceneStream() {
  state.sceneStreamSeq += 1;
  if (state.sceneStreamAbort) {
    try { state.sceneStreamAbort.abort(); } catch (_e) {}
    state.sceneStreamAbort = null;
  }
}

function saveAuthToken() {
  const modeSel = document.getElementById('auth-mode-select');
  const input = document.getElementById('auth-token-input');
  state.authMode = modeSel && modeSel.value === 'api_key' ? 'api_key' : 'bearer';
  state.token = input ? input.value.trim() : '';
  cancelActiveSceneStream();
  state.worksetConflictOverride = null;
  state.worksetConflictWorkset = null;
  state.highlightedClash = null;
  state.mcpTools = null;
  state.mcpActivity = [];
  renderMcpTab();
  sessionStorage.setItem('revcraft_auth_mode', state.authMode);
  sessionStorage.setItem('revcraft_token', state.token);
  closeAuthModal();
  clearWsTimers();
  state.wsReconnectAttempt = 0;
  if (state.ws) {
    const prev = state.ws;
    state.ws = null;
    try { prev.close(); } catch (_e) {}
  }
  refreshAll().then(() => {
    if (state.token) {
      connectStudioWs();
      sendPresenceHeartbeat();
    }
  });
}

async function apiJson(url, opts = {}) {
  const res = await fetch(url, { ...opts, headers: { ...authHeaders(), ...(opts.headers || {}) } });
  if (res.status === 401) {
    openAuthModal();
    throw new Error('Unauthorized — enter Bearer JWT or API key');
  }
  if (!res.ok) {
    const errText = await res.text();
    if (res.status === 409 && /workset|lease|locked/i.test(errText)) {
      state.worksetConflictOverride = errText;
      state.worksetConflictWorkset = activeWorksetForSelection();
      renderWorksetConflictBanner();
    }
    throw new Error(errText);
  }
  return res.json();
}

function syncSectionBoxInputs() {
  const sb = state.sectionBox;
  const en = document.getElementById('sb-enabled');
  if (en) en.checked = Boolean(sb.enabled);
  const tb = document.getElementById('btn-toggle-section-box');
  if (tb) {
    tb.textContent = sb.enabled ? 'Section Box: On' : 'Section Box: Off';
    tb.setAttribute('aria-pressed', sb.enabled ? 'true' : 'false');
    tb.classList.toggle('primary', Boolean(sb.enabled));
  }
  const ids = [
    ['sb-min-x', sb.min_m[0]], ['sb-max-x', sb.max_m[0]],
    ['sb-min-y', sb.min_m[1]], ['sb-max-y', sb.max_m[1]],
    ['sb-min-z', sb.min_m[2]], ['sb-max-z', sb.max_m[2]],
  ];
  for (const [id, val] of ids) {
    const inp = document.getElementById(id);
    if (inp) inp.value = String(Number(val).toFixed(2));
  }
}

function getLiveSelectedIds() {
  if (!state.scene || !Array.isArray(state.scene.elements)) return [];
  const live = new Set(state.scene.elements.map(e => e.id));
  const out = [];
  for (const id of Array.from(state.selectedIds)) {
    if (live.has(id)) out.push(id);
    else state.selectedIds.delete(id);
  }
  if (state.selectedId != null && !live.has(state.selectedId)) {
    state.selectedId = out.length > 0 ? out[0] : null;
  }
  if (out.length === 0 && state.selectedId != null && live.has(state.selectedId)) {
    state.selectedIds.add(state.selectedId);
    out.push(state.selectedId);
  }
  return out;
}

function updateDeleteButton() {
  const liveIds = getLiveSelectedIds();
  const dBtn = document.getElementById('btn-delete-selected');
  if (dBtn) {
    dBtn.disabled = liveIds.length === 0;
    dBtn.textContent = liveIds.length > 1
      ? ('Delete (' + liveIds.length + ')')
      : (liveIds.length === 1 ? ('Delete #' + liveIds[0]) : 'Delete');
  }
  const dupBtn = document.getElementById('btn-duplicate-selected');
  if (dupBtn) {
    dupBtn.disabled = liveIds.length === 0;
    dupBtn.textContent = liveIds.length > 1
      ? ('Duplicate (' + liveIds.length + ')')
      : (liveIds.length === 1 ? ('Duplicate #' + liveIds[0]) : 'Duplicate / Array');
  }
  const mirBtn = document.getElementById('btn-mirror-selected');
  if (mirBtn) {
    mirBtn.disabled = liveIds.length === 0;
    mirBtn.textContent = liveIds.length > 1 ? ('Mirror (' + liveIds.length + ')') : 'Mirror';
  }
  const tfBtn = document.getElementById('btn-transform-selected');
  if (tfBtn) {
    tfBtn.disabled = liveIds.length === 0;
    tfBtn.textContent = liveIds.length > 1 ? ('Move / Rotate (' + liveIds.length + ')') : 'Move / Rotate';
  }
  const pinBtn = document.getElementById('btn-pin-selected');
  if (pinBtn) {
    pinBtn.disabled = liveIds.length === 0;
    pinBtn.textContent = liveIds.length > 1 ? ('Pin (' + liveIds.length + ')') : 'Pin';
  }
  const unpinBtn = document.getElementById('btn-unpin-selected');
  if (unpinBtn) {
    unpinBtn.disabled = liveIds.length === 0;
    unpinBtn.textContent = liveIds.length > 1 ? ('Unpin (' + liveIds.length + ')') : 'Unpin';
  }
  const alignBtn = document.getElementById('btn-align-selected');
  if (alignBtn) {
    alignBtn.disabled = liveIds.length === 0;
    alignBtn.textContent = liveIds.length > 1 ? ('Align (' + liveIds.length + ')') : 'Align / Distribute';
  }
  const matchBtn = document.getElementById('btn-match-type-selected');
  if (matchBtn) {
    matchBtn.disabled = liveIds.length === 0;
    matchBtn.textContent = liveIds.length > 1 ? ('Match Type (' + liveIds.length + ')') : 'Match Type';
  }
  const splitBtn = document.getElementById('btn-split-selected');
  if (splitBtn) {
    splitBtn.disabled = liveIds.length !== 1;
  }
  const offsetBtn = document.getElementById('btn-offset-selected');
  if (offsetBtn) {
    offsetBtn.disabled = liveIds.length === 0;
    offsetBtn.textContent = liveIds.length > 1 ? ('Offset (' + liveIds.length + ')') : 'Offset';
  }
  const groupBtn = document.getElementById('btn-group-selected');
  if (groupBtn) {
    groupBtn.disabled = liveIds.length < 2;
    groupBtn.textContent = liveIds.length >= 2 ? ('Group (' + liveIds.length + ')') : 'Group';
  }
  const ungroupBtn = document.getElementById('btn-ungroup-selected');
  if (ungroupBtn) {
    const selGrouped = state.scene && Array.isArray(state.scene.elements)
      && liveIds.some(id => {
        const e = state.scene.elements.find(x => x.id === id);
        return e && e.group_id != null;
      });
    ungroupBtn.disabled = !selGrouped;
  }
  const trimBtn = document.getElementById('btn-trim-corner-selected');
  if (trimBtn) {
    trimBtn.disabled = liveIds.length !== 2;
  }
  const radialBtn = document.getElementById('btn-radial-array-selected');
  if (radialBtn) {
    radialBtn.disabled = liveIds.length === 0 || liveIds.length > 64;
    radialBtn.textContent = liveIds.length > 1 ? ('Radial Array (' + liveIds.length + ')') : 'Radial Array';
  }
  const scaleBtn = document.getElementById('btn-scale-selected');
  if (scaleBtn) {
    scaleBtn.disabled = liveIds.length === 0 || liveIds.length > 64;
    scaleBtn.textContent = liveIds.length > 1 ? ('Scale (' + liveIds.length + ')') : 'Scale';
  }
  const csBtn = document.getElementById('btn-create-similar-selected');
  if (csBtn) {
    csBtn.disabled = liveIds.length !== 1;
  }
  const tbBtn = document.getElementById('btn-trim-boundary-selected');
  if (tbBtn) {
    tbBtn.disabled = liveIds.length < 2 || liveIds.length > 65;
  }
  const hideBtn = document.getElementById('btn-hide-selected');
  if (hideBtn) {
    hideBtn.disabled = liveIds.length === 0 || liveIds.length > 64;
  }
  const isoBtn = document.getElementById('btn-isolate-selected');
  if (isoBtn) {
    isoBtn.disabled = liveIds.length === 0 || liveIds.length > 64;
  }
  const resetVisBtn = document.getElementById('btn-reset-visibility');
  if (resetVisBtn) {
    const hiddenCount = state.scene && Array.isArray(state.scene.elements)
      ? state.scene.elements.filter(e => e.hidden).length
      : 0;
    resetVisBtn.disabled = hiddenCount === 0;
    resetVisBtn.textContent = hiddenCount > 0 ? ('Unhide All (' + hiddenCount + ')') : 'Unhide All';
  }
  const saBtn = document.getElementById('btn-select-similar');
  if (saBtn) {
    saBtn.disabled = liveIds.length !== 1;
  }
  const pasteLvlsBtn = document.getElementById('btn-paste-levels-selected');
  if (pasteLvlsBtn) {
    pasteLvlsBtn.disabled = liveIds.length === 0 || liveIds.length > 64;
  }
  const eodBtn = document.getElementById('btn-override-graphics');
  if (eodBtn) {
    eodBtn.disabled = liveIds.length === 0 || liveIds.length > 64;
  }
  const bxBtn = document.getElementById('btn-selection-box-bx');
  if (bxBtn) {
    bxBtn.disabled = liveIds.length === 0 || liveIds.length > 64;
  }
  const laBtn = document.getElementById('btn-linear-array');
  if (laBtn) {
    laBtn.disabled = liveIds.length === 0 || liveIds.length > 16;
  }
  const diBtn = document.getElementById('btn-measure-di');
  if (diBtn) {
    diBtn.disabled = liveIds.length < 2 || liveIds.length > 32;
  }
  const badge = document.getElementById('sel-count-badge');
  if (badge) {
    badge.textContent = liveIds.length + ' selected';
  }
}

function updateUndoRedoButtons() {
  const uBtn = document.getElementById('btn-undo');
  const rBtn = document.getElementById('btn-redo');
  const u = state.scene ? (state.scene.undo_depth || 0) : 0;
  const r = state.scene ? (state.scene.redo_depth || 0) : 0;
  if (uBtn) {
    uBtn.textContent = 'Undo (' + u + ')';
    uBtn.disabled = u === 0;
  }
  if (rBtn) {
    rBtn.textContent = 'Redo (' + r + ')';
    rBtn.disabled = r === 0;
  }
  updateDeleteButton();
}

let refreshSeq = 0;
let clashScanSeq = 0;

async function refreshAll() {
  const seq = ++refreshSeq;
  const cSeq = ++clashScanSeq;
  cancelActiveSceneStream();
  try {
    setStatus('Loading live BIM model & Cloud Workshare...');
    const [scene, analytics, cloud, collab, bcfPins, families, schedule, clashes] = await Promise.all([
      apiJson('/api/studio/scene'),
      apiJson('/api/studio/analytics/summary'),
      apiJson('/api/studio/cloud/status'),
      apiJson('/api/studio/collaboration'),
      apiJson('/api/studio/bcf/pins').catch(err => {
        if (err && /401|auth/i.test(String(err.message || ''))) throw err;
        return null;
      }),
      apiJson('/api/studio/families').catch(err => {
        if (err && /401|auth/i.test(String(err.message || ''))) throw err;
        return null;
      }),
      apiJson('/api/studio/schedules/qto').catch(err => {
        if (err && /401|auth/i.test(String(err.message || ''))) throw err;
        return null;
      }),
      apiJson(buildClashQueryUrl('/api/studio/clashes')).catch(err => {
        if (err && /401|auth/i.test(String(err.message || ''))) throw err;
        return null;
      }),
    ]);
    if (seq !== refreshSeq) return;
    state.scene = scene;
    state.lodStats.streamedTotal = Array.isArray(scene.elements) ? scene.elements.length : 0;
    state.lodStats.pointCloudStride = null;
    state.lodStats.summary = null;
    state.analytics = analytics;
    state.cloud = cloud;
    state.collab = collab;
    if (Array.isArray(bcfPins)) state.bcfPins = bcfPins;
    if (Array.isArray(families)) {
      state.families = families;
      if (state.selectedFamilyId == null && families.length > 0) {
        state.selectedFamilyId = families[0].id;
      }
    }
    if (schedule && Array.isArray(schedule.rows)) state.schedule = schedule;
    if (clashes && Array.isArray(clashes.clashes) && cSeq === clashScanSeq) {
      state.clashes = clashes;
      reconcileHighlightedClash(clashes);
    }
    clearStaleWorksetConflictOverride();
    if (scene.section_box) {
      state.sectionBox = scene.section_box;
      syncSectionBoxInputs();
    }
    updateUndoRedoButtons();
    const projectBadgeText = scene.project_name + ' · Revit ' + scene.revit_release;
    const projectBadgeEl = document.getElementById('project-badge');
    if (projectBadgeEl) {
      projectBadgeEl.textContent = projectBadgeText;
      projectBadgeEl.title = projectBadgeText;
    }
    document.getElementById('cloud-rev').textContent =
      'Cloud Rev #' + cloud.revision + ' · ' + cloud.workset_count + ' worksets · ' +
      collab.presence.length + ' online · ' + cloud.open_issue_count + ' BCF issues';
    renderCollabPresenceBar();
    renderWorksetConflictBanner();
    renderElementList();
    renderProperties();
    renderSchedules();
    renderFamilies();
    renderClashes();
    renderAnalytics();
    renderCloud();
    render3d();
    if (window._syncRevCraftLevelsDropdown) window._syncRevCraftLevelsDropdown();
    setStatus('Live dual-engine sync ready (' + scene.elements.length + ' elements)');
  } catch (e) {
    if (seq !== refreshSeq) return;
    setStatus('Error: ' + e.message);
  }
}

async function refreshCollaborationOnly() {
  try {
    state.collab = await apiJson('/api/studio/collaboration');
    clearStaleWorksetConflictOverride();
    renderCollabPresenceBar();
    renderWorksetConflictBanner();
    renderCloud();
    render3d();
  } catch (_e) {
    // Ignore transient poll errors while offline
  }
}

function clearWsTimers() {
  if (state.heartbeatTimer) {
    clearInterval(state.heartbeatTimer);
    state.heartbeatTimer = null;
  }
  if (state.wsReconnectTimer) {
    clearTimeout(state.wsReconnectTimer);
    state.wsReconnectTimer = null;
  }
}

function scheduleWsReconnect() {
  if (!state.token || state.wsReconnectTimer) return;
  const attempt = state.wsReconnectAttempt || 0;
  const delayMs = Math.min(15000, 1000 * Math.pow(2, Math.min(attempt, 4)));
  state.wsReconnectAttempt = attempt + 1;
  state.wsReconnectTimer = setTimeout(() => {
    state.wsReconnectTimer = null;
    connectStudioWs();
  }, delayMs);
}

async function connectStudioWs() {
  if (!state.token) {
    clearWsTimers();
    return;
  }
  if (state.ws && (state.ws.readyState === WebSocket.OPEN || state.ws.readyState === WebSocket.CONNECTING)) {
    return;
  }
  try {
    const ticketResp = await apiJson('/api/studio/ws-ticket', { method: 'POST' });
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const wsUrl = proto + '//' + window.location.host + '/api/studio/ws?ticket=' + encodeURIComponent(ticketResp.ticket);
    const sock = new WebSocket(wsUrl);
    state.ws = sock;
    sock.addEventListener('open', () => {
      state.wsReconnectAttempt = 0;
      if (state.wsReconnectTimer) {
        clearTimeout(state.wsReconnectTimer);
        state.wsReconnectTimer = null;
      }
      setWsStatus('WS: Live');
      if (!state.heartbeatTimer) {
        state.heartbeatTimer = setInterval(sendPresenceHeartbeat, 25000);
      }
    });
    sock.addEventListener('close', () => {
      setWsStatus('WS: Offline');
      if (state.ws === sock) {
        state.ws = null;
      }
      if (state.heartbeatTimer) {
        clearInterval(state.heartbeatTimer);
        state.heartbeatTimer = null;
      }
      scheduleWsReconnect();
    });
    sock.addEventListener('message', ev => {
      try {
        const msg = JSON.parse(ev.data);
        if (msg.event_type === 'presence_updated') {
          refreshCollaborationOnly();
        } else if (msg.event_type === 'mcp_tool_called') {
          state.mcpActivity.unshift({
            actor: msg.actor || 'agent',
            detail: msg.detail || 'tool_called',
            timestamp_s: msg.timestamp_s || Math.floor(Date.now() / 1000),
          });
          if (state.mcpActivity.length > 50) state.mcpActivity.length = 50;
          renderMcpTab();
        } else if (
          msg.event_type === 'element_created' ||
          msg.event_type === 'element_updated' ||
          msg.event_type === 'element_deleted' ||
          msg.event_type === 'scene_changed' ||
          msg.event_type === 'model_imported' ||
          msg.event_type === 'section_box_updated' ||
          msg.event_type === 'cloud_synced' ||
          msg.event_type === 'bcf_pin_created' ||
          msg.event_type === 'bcf_pin_updated' ||
          msg.event_type === 'family_updated' ||
          msg.event_type === 'clashes_synced' ||
          msg.event_type === 'resync_required'
        ) {
          refreshAll();
        }
      } catch (_err) {
        // Ignore malformed frame
      }
    });
  } catch (_e) {
    setWsStatus('WS: Offline');
    scheduleWsReconnect();
  }
}

function activeWorksetForSelection() {
  if (!state.scene || state.selectedId == null) return 'Architecture';
  const el = state.scene.elements.find(e => e.id === state.selectedId);
  if (!el) return 'Architecture';
  const d = disciplineOf(el.category);
  if (d === 'struct') return 'Structure';
  if (d === 'mep') return 'MEP';
  return 'Architecture';
}

function cursorPositionForSelection() {
  if (state.scene && state.selectedId != null) {
    const el = state.scene.elements.find(e => e.id === state.selectedId);
    if (el) {
      return [
        (el.bbox_min_m[0] + el.bbox_max_m[0]) * 0.5,
        (el.bbox_min_m[1] + el.bbox_max_m[1]) * 0.5,
        el.bbox_max_m[2] + 0.35,
      ];
    }
  }
  return state.cam.target.slice();
}

async function sendPresenceHeartbeat() {
  if (!state.token) return;
  try {
    state.collab = await apiJson('/api/studio/presence', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        active_workset: activeWorksetForSelection(),
        active_view: state.activeView,
        selected_element_id: state.selectedId,
        cursor_m: cursorPositionForSelection(),
        ttl_s: 60,
      }),
    });
    clearStaleWorksetConflictOverride();
    renderCollabPresenceBar();
    renderWorksetConflictBanner();
    renderCloud();
    render3d();
  } catch (_e) {
    // Non-fatal if unauthenticated
  }
}

function disciplineOf(cat) {
  if (['Column', 'Beam', 'Rebar'].includes(cat)) return 'struct';
  if (['Pipe', 'Duct', 'CableTray', 'MechanicalEquipment', 'FabricationPipework', 'FabricationDuctwork'].includes(cat)) return 'mep';
  return 'arch';
}

function isVisible(el) {
  if (el && el.hidden) return false;
  const d = disciplineOf(el.category);
  const cb = document.getElementById('vis-' + d);
  return !cb || cb.checked;
}

function selectElement(id, opts) {
  const toggle = Boolean(opts && opts.toggle);
  const prevWs = activeWorksetForSelection();
  if (toggle) {
    if (state.selectedIds.has(id)) {
      state.selectedIds.delete(id);
      if (state.selectedId === id) {
        const remaining = getLiveSelectedIds();
        state.selectedId = remaining.length > 0 ? remaining[0] : null;
      }
    } else {
      state.selectedIds.add(id);
      state.selectedId = id;
    }
  } else {
    state.selectedIds = new Set(id != null ? [id] : []);
    state.selectedId = id;
  }
  if (activeWorksetForSelection() !== prevWs) {
    state.worksetConflictOverride = null;
    state.worksetConflictWorkset = null;
  }
  renderWorksetConflictBanner();
  renderElementList();
  renderProperties();
  renderSchedules();
  updateDeleteButton();
  render3d();
  sendPresenceHeartbeat();
}

function getFilteredElements() {
  if (!state.scene || !Array.isArray(state.scene.elements)) return [];
  const query = String(state.elemFilter || '').trim().toLowerCase();
  return query
    ? state.scene.elements.filter(el => {
        const hay = (el.category + ' #' + el.id + ' ' + el.id + ' ' + (el.material_name || '')).toLowerCase();
        return hay.includes(query);
      })
    : state.scene.elements;
}

function selectFilteredElements() {
  const filtered = getFilteredElements();
  state.selectedIds = new Set(filtered.map(e => e.id));
  state.selectedId = filtered.length > 0 ? filtered[0].id : null;
  renderWorksetConflictBanner();
  renderElementList();
  renderProperties();
  renderSchedules();
  updateDeleteButton();
  render3d();
  setStatus('Selected ' + filtered.length + ' element(s)');
}

function clearSelection() {
  state.selectedIds = new Set();
  state.selectedId = null;
  renderWorksetConflictBanner();
  renderElementList();
  renderProperties();
  renderSchedules();
  updateDeleteButton();
  render3d();
}

function parseMaterialInput(id) {
  const inp = document.getElementById(id);
  if (!inp) return undefined;
  const val = String(inp.value || '').trim();
  const byteLen = typeof TextEncoder === 'function' ? new TextEncoder().encode(val).length : val.length;
  if (byteLen > 128) {
    throw new Error('Material name must be <= 128 UTF-8 bytes');
  }
  for (let i = 0; i < val.length; i++) {
    const code = val.charCodeAt(i);
    if (code < 32 || (code >= 127 && code <= 159)) {
      throw new Error('Material name must not contain control characters');
    }
  }
  return val;
}

function renderElementList() {
  const list = document.getElementById('element-list');
  list.textContent = '';
  if (!state.scene) return;
  const query = String(state.elemFilter || '').trim().toLowerCase();
  const total = state.scene.elements.length;
  const filtered = getFilteredElements();
  const liveSel = new Set(getLiveSelectedIds());
  document.getElementById('elem-count').textContent = query ? (filtered.length + '/' + total) : String(total);
  for (const el of filtered) {
    const isSel = liveSel.has(el.id);
    const row = document.createElement('div');
    row.className = 'elem-row' + (isSel ? ' selected' : '');
    row.setAttribute('role', 'button');
    row.setAttribute('tabindex', '0');
    row.setAttribute('aria-pressed', isSel ? 'true' : 'false');
    const left = document.createElement('span');
    const chk = document.createElement('input');
    chk.type = 'checkbox';
    chk.className = 'elem-chk';
    chk.checked = isSel;
    chk.setAttribute('aria-label', 'Select ' + el.category + ' #' + el.id);
    chk.addEventListener('click', e => {
      e.stopPropagation();
      selectElement(el.id, { toggle: true });
    });
    left.appendChild(chk);
    const sw = document.createElement('span');
    sw.className = 'swatch';
    sw.style.background = el.color_hex;
    left.appendChild(sw);
    left.appendChild(document.createTextNode(el.category + ' #' + el.id));
    if (el.pinned) {
      const ptag = document.createElement('span');
      ptag.className = 'mat-tag';
      ptag.textContent = 'PIN';
      left.appendChild(ptag);
    }
    if (el.group_name) {
      const gtag = document.createElement('span');
      gtag.className = 'mat-tag';
      gtag.textContent = 'GRP:' + el.group_name;
      left.appendChild(gtag);
    }
    if (el.material_name) {
      const mtag = document.createElement('span');
      mtag.className = 'mat-tag';
      mtag.textContent = el.material_name;
      left.appendChild(mtag);
    }
    const right = document.createElement('span');
    right.style.color = 'var(--muted)';
    right.style.fontSize = '11px';
    const dx = (el.bbox_max_m[0] - el.bbox_min_m[0]).toFixed(1);
    const dy = (el.bbox_max_m[1] - el.bbox_min_m[1]).toFixed(1);
    right.textContent = dx + '×' + dy + 'm';
    row.appendChild(left);
    row.appendChild(right);
    row.addEventListener('click', e => selectElement(el.id, { toggle: e.ctrlKey || e.metaKey || e.shiftKey }));
    row.addEventListener('keydown', e => {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        selectElement(el.id, { toggle: e.ctrlKey || e.metaKey || e.shiftKey });
      }
    });
    list.appendChild(row);
  }
  updateDeleteButton();
}

async function applySelectedTransform(elId) {
  try {
    const payload = {
      x_m: parseFiniteInput('edit-x', 'X', -10000, 10000),
      y_m: parseFiniteInput('edit-y', 'Y', -10000, 10000),
      z_m: parseFiniteInput('edit-z', 'Z', -10000, 10000),
      length_x_m: parseFiniteInput('edit-dx', 'Len X', 0.01, 500),
      width_y_m: parseFiniteInput('edit-dy', 'Wid Y', 0.01, 500),
      height_z_m: parseFiniteInput('edit-dz', 'Hgt Z', 0.01, 500),
      yaw_deg: parseFiniteInput('edit-yaw', 'Yaw', -360, 360),
      slope_deg: document.getElementById('edit-slope') ? parseFiniteInput('edit-slope', 'Slope', -60, 60) : 0,
      arc_sagitta_m: document.getElementById('edit-arc') ? parseFiniteInput('edit-arc', 'Arc Sagitta', -25, 25) : 0,
      cantilever_m: document.getElementById('edit-cantilever') ? parseFiniteInput('edit-cantilever', 'Cantilever', 0, 25) : 0,
      material_name: parseMaterialInput('edit-material'),
    };
    await apiJson('/api/studio/elements/' + elId, {
      method: 'PATCH',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    await refreshAll();
    setStatus('Updated Element #' + elId);
  } catch (e) {
    setStatus('Transform failed: ' + e.message);
  }
}

function openResetSceneModal() {
  const m = document.getElementById('reset-scene-modal');
  const inp = document.getElementById('reset-project-name');
  if (inp) {
    inp.value = (state.scene && state.scene.project_name) ? state.scene.project_name : 'Untitled Project';
  }
  if (m) m.classList.add('open');
  if (inp) {
    inp.focus();
    inp.select();
  }
}

function closeResetSceneModal() {
  const m = document.getElementById('reset-scene-modal');
  if (m) m.classList.remove('open');
}

async function confirmResetScene() {
  const inp = document.getElementById('reset-project-name');
  const name = inp ? inp.value.trim() : '';
  try {
    const res = await apiJson('/api/studio/scene/reset', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ project_name: name || null }),
    });
    closeResetSceneModal();
    state.selectedId = null;
    state.selectedIds = new Set();
    state.modelAudit = null;
    state.elemFilter = '';
    const filterInp = document.getElementById('elem-filter-input');
    if (filterInp) filterInp.value = '';
    await refreshAll();
    setStatus('Started new empty project "' + res.project_name + '" (' + res.element_count + ' elements)');
  } catch (e) {
    setStatus('New project failed: ' + e.message);
  }
}

async function deleteSelectedElement(elId) {
  try {
    await apiJson('/api/studio/elements/' + elId, { method: 'DELETE' });
    state.selectedIds.delete(elId);
    const rem = getLiveSelectedIds().filter(id => id !== elId);
    state.selectedId = rem.length > 0 ? rem[0] : null;
    await refreshAll();
    setStatus('Deleted Element #' + elId + ' (Ctrl+Z to undo)');
  } catch (e) {
    setStatus('Delete failed: ' + e.message);
  }
}

function openDuplicateModal() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0) return;
  const m = document.getElementById('duplicate-modal');
  const sum = document.getElementById('dup-modal-summary');
  const errEl = document.getElementById('dup-form-err');
  if (errEl) {
    errEl.style.display = 'none';
    errEl.textContent = '';
  }
  if (sum) {
    sum.textContent = 'Duplicating ' + ids.length + ' selected element(s) with 1-step Undo/Redo.';
  }
  if (m) m.classList.add('open');
  const cnt = document.getElementById('dup-count');
  if (cnt) {
    cnt.focus();
    cnt.select();
  }
}

function closeDuplicateModal() {
  const m = document.getElementById('duplicate-modal');
  if (m) m.classList.remove('open');
}

async function confirmDuplicateElements() {
  const ids = getLiveSelectedIds();
  const errEl = document.getElementById('dup-form-err');
  if (ids.length === 0) {
    closeDuplicateModal();
    return;
  }
  try {
    const rawCount = parseFiniteInput('dup-count', 'Copies', 1, 64, '');
    if (!Number.isInteger(rawCount)) throw new Error('Copies must be a whole number');
    const count = rawCount;
    const dx = parseFiniteInput('dup-dx', 'Offset X', -10000, 10000, ' m');
    const dy = parseFiniteInput('dup-dy', 'Offset Y', -10000, 10000, ' m');
    const dz = parseFiniteInput('dup-dz', 'Offset Z', -10000, 10000, ' m');
    const yawStep = parseFiniteInput('dup-yaw-step', 'Yaw Step', -360, 360, '°');
    if (ids.length * count > 256) {
      throw new Error('Total copies (' + (ids.length * count) + ') exceeds max 256');
    }
    const res = await apiJson('/api/studio/elements/duplicate', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        element_ids: ids,
        count,
        offset_m: [dx, dy, dz],
        yaw_step_deg: yawStep,
      }),
    });
    closeDuplicateModal();
    if (Array.isArray(res.created_element_ids) && res.created_element_ids.length > 0) {
      state.selectedIds = new Set(res.created_element_ids);
      state.selectedId = res.created_element_ids[0];
    }
    await refreshAll();
    setStatus('Created ' + res.created_count + ' duplicated element(s) (Ctrl+Z to undo)');
  } catch (e) {
    if (errEl) {
      errEl.textContent = e.message;
      errEl.style.display = 'block';
    }
    setStatus('Duplicate failed: ' + e.message);
  }
}

function syncMirrorAxisFields() {
  const axisEl = document.getElementById('mirror-axis');
  const isLine = axisEl && axisEl.value === 'line';
  const offWrap = document.getElementById('mirror-offset-wrap');
  if (offWrap) offWrap.style.display = isLine ? 'none' : '';
  for (const id of ['mirror-lsx-wrap', 'mirror-lsy-wrap', 'mirror-lex-wrap', 'mirror-ley-wrap']) {
    const el = document.getElementById(id);
    if (el) el.style.display = isLine ? '' : 'none';
  }
}

function openMirrorModal() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0) return;
  const m = document.getElementById('mirror-modal');
  const sum = document.getElementById('mirror-modal-summary');
  const errEl = document.getElementById('mirror-form-err');
  if (errEl) {
    errEl.style.display = 'none';
    errEl.textContent = '';
  }
  if (sum) {
    sum.textContent = 'Mirroring ' + ids.length + ' selected element(s) with 1-step Undo/Redo.';
  }
  syncMirrorAxisFields();
  if (m) m.classList.add('open');
  const axisEl = document.getElementById('mirror-axis');
  if (axisEl) axisEl.focus();
}

function closeMirrorModal() {
  const m = document.getElementById('mirror-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-mirror-selected');
  if (trigger && !trigger.disabled) trigger.focus();
}

async function confirmMirrorElements() {
  const ids = getLiveSelectedIds();
  const errEl = document.getElementById('mirror-form-err');
  const btn = document.getElementById('btn-mirror-confirm');
  if (ids.length === 0) {
    closeMirrorModal();
    return;
  }
  if (ids.length > 64) {
    if (errEl) {
      errEl.textContent = 'Select at most 64 elements to mirror at once.';
      errEl.style.display = 'block';
    }
    return;
  }
  if (btn && btn.disabled) return;
  if (btn) btn.disabled = true;
  try {
    const axis = (document.getElementById('mirror-axis') || {}).value || 'x';
    const copy = !!(document.getElementById('mirror-copy') || {}).checked;
    const payload = { element_ids: ids, axis, copy };
    if (axis === 'line') {
      const lsx = parseFiniteInput('mirror-lsx', 'Line Start X', -10000, 10000, ' m');
      const lsy = parseFiniteInput('mirror-lsy', 'Line Start Y', -10000, 10000, ' m');
      const lex = parseFiniteInput('mirror-lex', 'Line End X', -10000, 10000, ' m');
      const ley = parseFiniteInput('mirror-ley', 'Line End Y', -10000, 10000, ' m');
      if (Math.hypot(lex - lsx, ley - lsy) < 1e-4) {
        throw new Error('Mirror line endpoints must be at least 0.0001 m apart');
      }
      payload.line_start_m = [lsx, lsy];
      payload.line_end_m = [lex, ley];
    } else {
      payload.axis_offset_m = parseFiniteInput('mirror-offset', 'Axis Offset', -10000, 10000, ' m');
    }
    const res = await apiJson('/api/studio/elements/mirror', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    closeMirrorModal();
    await refreshAll();
    if (Array.isArray(res.affected_element_ids) && res.affected_element_ids.length > 0) {
      const liveIds = new Set(((state.scene && state.scene.elements) || []).map(e => e.id));
      const nextSel = res.affected_element_ids.filter(id => liveIds.has(id));
      if (nextSel.length > 0) {
        state.selectedIds = new Set(nextSel);
        state.selectedId = nextSel[0];
        renderElementList();
        renderInspector();
      }
    }
    setStatus('Mirrored ' + res.affected_count + ' element(s) (' + (res.copy ? 'copy' : 'in-place') + ', Ctrl+Z to undo)');
  } catch (e) {
    if (errEl) {
      errEl.textContent = e.message;
      errEl.style.display = 'block';
    }
    setStatus('Mirror failed: ' + e.message);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function openTransformModal() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0) return;
  const m = document.getElementById('transform-modal');
  const sum = document.getElementById('transform-modal-summary');
  const errEl = document.getElementById('tf-form-err');
  if (errEl) {
    errEl.style.display = 'none';
    errEl.textContent = '';
  }
  if (sum) {
    sum.textContent = 'Rotates around pivot (or auto centroid) then moves ' + ids.length + ' selected element(s) (1 Undo step).';
  }
  if (m) m.classList.add('open');
  const dxEl = document.getElementById('tf-dx');
  if (dxEl) {
    dxEl.focus();
    dxEl.select();
  }
}

function closeTransformModal() {
  const m = document.getElementById('transform-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-transform-selected');
  if (trigger && !trigger.disabled) trigger.focus();
}

async function confirmTransformElements() {
  const ids = getLiveSelectedIds();
  const errEl = document.getElementById('tf-form-err');
  const btn = document.getElementById('btn-tf-confirm');
  if (ids.length === 0) {
    closeTransformModal();
    return;
  }
  if (ids.length > 64) {
    if (errEl) {
      errEl.textContent = 'Select at most 64 elements to transform at once.';
      errEl.style.display = 'block';
    }
    return;
  }
  if (btn && btn.disabled) return;
  if (btn) btn.disabled = true;
  try {
    const dx = parseFiniteInput('tf-dx', 'Move dX', -10000, 10000, ' m');
    const dy = parseFiniteInput('tf-dy', 'Move dY', -10000, 10000, ' m');
    const dz = parseFiniteInput('tf-dz', 'Move dZ', -10000, 10000, ' m');
    const rot = parseFiniteInput('tf-rot', 'Rotate', -360, 360, '°');
    if (Math.abs(dx) <= 1e-9 && Math.abs(dy) <= 1e-9 && Math.abs(dz) <= 1e-9 && Math.abs(rot) <= 1e-9) {
      throw new Error('Enter a non-zero move offset or rotation angle');
    }
    const pxStr = String((document.getElementById('tf-px') || {}).value || '').trim();
    const pyStr = String((document.getElementById('tf-py') || {}).value || '').trim();
    const payload = { element_ids: ids, offset_m: [dx, dy, dz], rotate_deg: rot };
    if (pxStr !== '' || pyStr !== '') {
      if (pxStr === '' || pyStr === '') {
        throw new Error('Provide both Pivot X and Pivot Y, or leave both blank for auto centroid');
      }
      const px = parseFiniteInput('tf-px', 'Pivot X', -10000, 10000, ' m');
      const py = parseFiniteInput('tf-py', 'Pivot Y', -10000, 10000, ' m');
      payload.pivot_m = [px, py];
    }
    const res = await apiJson('/api/studio/elements/transform', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    closeTransformModal();
    await refreshAll();
    setStatus('Transformed ' + res.transformed_count + ' element(s) (Ctrl+Z to undo)');
  } catch (e) {
    if (errEl) {
      errEl.textContent = e.message;
      errEl.style.display = 'block';
    }
    setStatus('Transform failed: ' + e.message);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function setSelectedPinned(pinned) {
  const ids = getLiveSelectedIds();
  if (ids.length === 0) return;
  if (ids.length > 64) {
    setStatus('Select at most 64 elements to ' + (pinned ? 'pin' : 'unpin') + ' at once.');
    return;
  }
  const btn = document.getElementById(pinned ? 'btn-pin-selected' : 'btn-unpin-selected');
  if (btn && btn.disabled) return;
  if (btn) btn.disabled = true;
  try {
    const res = await apiJson('/api/studio/elements/pin', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ element_ids: ids, pinned }),
    });
    await refreshAll();
    setStatus((res.pinned ? 'Pinned ' : 'Unpinned ') + res.affected_count + ' element(s) (Ctrl+Z to undo)');
  } catch (e) {
    setStatus((pinned ? 'Pin' : 'Unpin') + ' failed: ' + e.message);
  } finally {
    updateDeleteButton();
  }
}

function syncAlignRefInputState() {
  const modeEl = document.getElementById('align-mode');
  const refEl = document.getElementById('align-ref-id');
  if (!modeEl || !refEl) return;
  const isDist = String(modeEl.value || '').startsWith('distribute_');
  refEl.disabled = isDist;
  if (isDist) refEl.value = '';
}

function openAlignModal() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0) return;
  const m = document.getElementById('align-modal');
  const sum = document.getElementById('align-modal-summary');
  const errEl = document.getElementById('align-form-err');
  if (errEl) {
    errEl.style.display = 'none';
    errEl.textContent = '';
  }
  if (sum) {
    sum.textContent = 'Align or evenly distribute ' + ids.length + ' selected element(s) (1 Undo step).';
  }
  syncAlignRefInputState();
  if (m) m.classList.add('open');
  const modeEl = document.getElementById('align-mode');
  if (modeEl) modeEl.focus();
}

function closeAlignModal() {
  const m = document.getElementById('align-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-align-selected');
  if (trigger && !trigger.disabled) trigger.focus();
}

async function confirmAlignElements() {
  const ids = getLiveSelectedIds();
  const errEl = document.getElementById('align-form-err');
  const btn = document.getElementById('btn-align-confirm');
  if (ids.length === 0) {
    closeAlignModal();
    return;
  }
  if (ids.length > 64) {
    if (errEl) {
      errEl.textContent = 'Select at most 64 elements to align at once.';
      errEl.style.display = 'block';
    }
    return;
  }
  if (btn && btn.disabled) return;
  if (btn) btn.disabled = true;
  try {
    const mode = String((document.getElementById('align-mode') || {}).value || 'min_x');
    const refStr = String((document.getElementById('align-ref-id') || {}).value || '').trim();
    const payload = { element_ids: ids, mode };
    if (refStr !== '') {
      if (!/^\d+$/.test(refStr)) {
        throw new Error('Reference Element ID must be a positive integer');
      }
      const refId = parseInt(refStr, 10);
      if (!Number.isSafeInteger(refId) || refId < 1) {
        throw new Error('Reference Element ID must be a positive integer');
      }
      payload.reference_element_id = refId;
    }
    const res = await apiJson('/api/studio/elements/align', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    closeAlignModal();
    await refreshAll();
    setStatus('Aligned ' + res.affected_count + ' element(s) via ' + res.mode + ' (Ctrl+Z to undo)');
  } catch (e) {
    if (errEl) {
      errEl.textContent = e.message;
      errEl.style.display = 'block';
    }
    setStatus('Align failed: ' + e.message);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function openMatchTypeModal() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0) return;
  const m = document.getElementById('match-type-modal');
  const sum = document.getElementById('match-type-modal-summary');
  const errEl = document.getElementById('match-form-err');
  if (errEl) {
    errEl.style.display = 'none';
    errEl.textContent = '';
  }
  if (sum) {
    sum.textContent = 'Copy properties from Source Element ID onto ' + ids.length + ' selected target element(s) (1 Undo step).';
  }
  if (m) m.classList.add('open');
  const srcEl = document.getElementById('match-src-id');
  if (srcEl) {
    srcEl.focus();
    srcEl.select();
  }
}

function closeMatchTypeModal() {
  const m = document.getElementById('match-type-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-match-type-selected');
  if (trigger && !trigger.disabled) trigger.focus();
}

async function confirmMatchTypeElements() {
  const ids = getLiveSelectedIds();
  const errEl = document.getElementById('match-form-err');
  const btn = document.getElementById('btn-match-confirm');
  if (ids.length === 0) {
    closeMatchTypeModal();
    return;
  }
  if (ids.length > 64) {
    if (errEl) {
      errEl.textContent = 'Select at most 64 target elements to match at once.';
      errEl.style.display = 'block';
    }
    return;
  }
  if (btn && btn.disabled) return;
  if (btn) btn.disabled = true;
  try {
    const srcStr = String((document.getElementById('match-src-id') || {}).value || '').trim();
    if (!/^\d+$/.test(srcStr)) {
      throw new Error('Enter a valid positive Source Element ID');
    }
    const srcId = parseInt(srcStr, 10);
    if (!Number.isSafeInteger(srcId) || srcId < 1) {
      throw new Error('Enter a valid positive Source Element ID');
    }
    const payload = {
      source_element_id: srcId,
      target_element_ids: ids,
      include_material: Boolean((document.getElementById('match-inc-material') || {}).checked),
      include_level: Boolean((document.getElementById('match-inc-level') || {}).checked),
      include_dimensions: Boolean((document.getElementById('match-inc-dims') || {}).checked),
    };
    const res = await apiJson('/api/studio/elements/match-type', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    closeMatchTypeModal();
    await refreshAll();
    setStatus('Matched properties from #' + res.source_element_id + ' onto ' + res.affected_count + ' element(s) (Ctrl+Z to undo)');
  } catch (e) {
    if (errEl) {
      errEl.textContent = e.message;
      errEl.style.display = 'block';
    }
    setStatus('Match Type failed: ' + e.message);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function openSplitModal() {
  const ids = getLiveSelectedIds();
  if (ids.length !== 1) return;
  const m = document.getElementById('split-modal');
  const sum = document.getElementById('split-modal-summary');
  const errEl = document.getElementById('split-form-err');
  if (errEl) {
    errEl.style.display = 'none';
    errEl.textContent = '';
  }
  if (sum) {
    sum.textContent = 'Split element #' + ids[0] + ' into two collinear segments (1 Undo step).';
  }
  if (m) m.classList.add('open');
  const rEl = document.getElementById('split-ratio');
  if (rEl) {
    rEl.focus();
    rEl.select();
  }
}

function closeSplitModal() {
  const m = document.getElementById('split-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-split-selected');
  if (trigger && !trigger.disabled) trigger.focus();
}

async function confirmSplitElement() {
  const ids = getLiveSelectedIds();
  const errEl = document.getElementById('split-form-err');
  const btn = document.getElementById('btn-split-confirm');
  if (ids.length !== 1) {
    closeSplitModal();
    return;
  }
  if (btn && btn.disabled) return;
  if (btn) btn.disabled = true;
  try {
    const ratio = parseFiniteInput('split-ratio', 'Split Ratio', 0.05, 0.95, '');
    const gap = parseFiniteInput('split-gap', 'Gap', 0, 5);
    const res = await apiJson('/api/studio/elements/split', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ element_id: ids[0], split_ratio: ratio, gap_m: gap }),
    });
    closeSplitModal();
    state.selectedIds = new Set([res.original_element_id, res.created_element_id]);
    state.selectedId = res.created_element_id;
    await refreshAll();
    setStatus('Split #' + res.original_element_id + ' into #' + res.original_element_id + ' + #' + res.created_element_id + ' (Ctrl+Z to undo)');
  } catch (e) {
    if (errEl) {
      errEl.textContent = e.message;
      errEl.style.display = 'block';
    }
    setStatus('Split failed: ' + e.message);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function openOffsetModal() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0) return;
  const m = document.getElementById('offset-modal');
  const sum = document.getElementById('offset-modal-summary');
  const errEl = document.getElementById('offset-form-err');
  if (errEl) {
    errEl.style.display = 'none';
    errEl.textContent = '';
  }
  if (sum) {
    sum.textContent = 'Offset ' + ids.length + ' selected element(s) perpendicular to orientation (1 Undo step).';
  }
  if (m) m.classList.add('open');
  const dEl = document.getElementById('offset-dist');
  if (dEl) {
    dEl.focus();
    dEl.select();
  }
}

function closeOffsetModal() {
  const m = document.getElementById('offset-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-offset-selected');
  if (trigger && !trigger.disabled) trigger.focus();
}

async function confirmOffsetElements() {
  const ids = getLiveSelectedIds();
  const errEl = document.getElementById('offset-form-err');
  const btn = document.getElementById('btn-offset-confirm');
  if (ids.length === 0) {
    closeOffsetModal();
    return;
  }
  if (ids.length > 64) {
    if (errEl) {
      errEl.textContent = 'Select at most 64 elements to offset at once.';
      errEl.style.display = 'block';
    }
    return;
  }
  if (btn && btn.disabled) return;
  if (btn) btn.disabled = true;
  try {
    const dist = parseFiniteInput('offset-dist', 'Distance', -500, 500);
    if (Math.abs(dist) < 1e-4) {
      throw new Error('Distance must be non-zero (|d| >= 0.0001 m)');
    }
    const copy = Boolean((document.getElementById('offset-copy') || {}).checked);
    const res = await apiJson('/api/studio/elements/offset', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ element_ids: ids, distance_m: dist, copy }),
    });
    closeOffsetModal();
    if (Array.isArray(res.affected_element_ids) && res.affected_element_ids.length > 0) {
      state.selectedIds = new Set(res.affected_element_ids);
      state.selectedId = res.affected_element_ids[0];
    }
    await refreshAll();
    setStatus((res.copy ? 'Offset-copied ' : 'Offset-moved ') + res.affected_count + ' element(s) by ' + res.distance_m + 'm (Ctrl+Z to undo)');
  } catch (e) {
    if (errEl) {
      errEl.textContent = e.message;
      errEl.style.display = 'block';
    }
    setStatus('Offset failed: ' + e.message);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function openGroupModal() {
  const ids = getLiveSelectedIds();
  if (ids.length < 2) return;
  const m = document.getElementById('group-modal');
  const sum = document.getElementById('group-modal-summary');
  const errEl = document.getElementById('group-form-err');
  if (errEl) {
    errEl.style.display = 'none';
    errEl.textContent = '';
  }
  if (sum) {
    sum.textContent = 'Create a named Model Group with ' + ids.length + ' selected elements (1 Undo step).';
  }
  if (m) m.classList.add('open');
  const nEl = document.getElementById('group-name');
  if (nEl) {
    nEl.focus();
    nEl.select();
  }
}

function closeGroupModal() {
  const m = document.getElementById('group-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-group-selected');
  if (trigger && !trigger.disabled) trigger.focus();
}

async function confirmGroupElements() {
  const ids = getLiveSelectedIds();
  const errEl = document.getElementById('group-form-err');
  const btn = document.getElementById('btn-group-confirm');
  if (ids.length < 2) {
    closeGroupModal();
    return;
  }
  if (ids.length > 64) {
    if (errEl) {
      errEl.textContent = 'Select at most 64 elements per model group.';
      errEl.style.display = 'block';
    }
    return;
  }
  if (btn && btn.disabled) return;
  if (btn) btn.disabled = true;
  try {
    const name = String((document.getElementById('group-name') || {}).value || '').trim();
    if (!name || name.length > 64) {
      throw new Error('Enter a Group Name (1–64 characters)');
    }
    const res = await apiJson('/api/studio/elements/group', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ action: 'create', name, element_ids: ids }),
    });
    closeGroupModal();
    await refreshAll();
    setStatus('Created group "' + res.name + '" (#' + res.group_id + ', ' + res.member_ids.length + ' elements) (Ctrl+Z to undo)');
  } catch (e) {
    if (errEl) {
      errEl.textContent = e.message;
      errEl.style.display = 'block';
    }
    setStatus('Create group failed: ' + e.message);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function ungroupActiveSelection() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0 || !state.scene || !Array.isArray(state.scene.elements)) return;
  const groupIds = [];
  for (const id of ids) {
    const el = state.scene.elements.find(x => x.id === id);
    if (el && el.group_id != null && !groupIds.includes(el.group_id)) {
      groupIds.push(el.group_id);
    }
  }
  if (groupIds.length === 0) return;
  if (groupIds.length > 1) {
    setStatus('Select elements from one group at a time to ungroup (' + groupIds.length + ' groups selected)');
    return;
  }
  const btn = document.getElementById('btn-ungroup-selected');
  if (btn && btn.disabled) return;
  if (btn) btn.disabled = true;
  try {
    const res = await apiJson('/api/studio/elements/group', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ action: 'ungroup', group_id: groupIds[0] }),
    });
    await refreshAll();
    setStatus('Ungrouped "' + res.name + '" (#' + res.group_id + ') (Ctrl+Z to undo)');
  } catch (e) {
    setStatus('Ungroup failed: ' + e.message);
  } finally {
    updateDeleteButton();
  }
}

async function trimCornerActiveSelection() {
  const ids = getLiveSelectedIds();
  if (ids.length !== 2) {
    setStatus('Select exactly 2 intersecting linear elements to Trim/Extend to Corner');
    return;
  }
  const btn = document.getElementById('btn-trim-corner-selected');
  if (btn && btn.disabled) return;
  if (btn) btn.disabled = true;
  try {
    const res = await apiJson('/api/studio/elements/trim-corner', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ element_a_id: ids[0], element_b_id: ids[1] }),
    });
    await refreshAll();
    setStatus('Trimmed/extended #' + res.element_a_id + ' & #' + res.element_b_id + ' to corner (' + res.corner_x_m.toFixed(2) + ', ' + res.corner_y_m.toFixed(2) + ') (Ctrl+Z to undo)');
  } catch (e) {
    setStatus('Trim/Extend Corner failed: ' + e.message);
  } finally {
    updateDeleteButton();
  }
}

function openRadialArrayModal() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0 || ids.length > 64) return;
  const m = document.getElementById('radial-array-modal');
  const sum = document.getElementById('radial-array-modal-summary');
  const err = document.getElementById('radial-form-err');
  if (err) err.textContent = '';
  if (sum) sum.textContent = 'Create radial array from ' + ids.length + ' selected element' + (ids.length === 1 ? '' : 's') + ' around a 2D center.';
  if (m) m.classList.add('open');
  const cx = document.getElementById('radial-cx');
  if (cx) cx.focus();
}

function closeRadialArrayModal() {
  const m = document.getElementById('radial-array-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-radial-array-selected');
  if (trigger && !trigger.disabled) trigger.focus();
}

async function confirmRadialArray() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0 || ids.length > 64) return;
  const err = document.getElementById('radial-form-err');
  const confirmBtn = document.getElementById('btn-radial-confirm');
  if (err) err.textContent = '';
  let payload;
  try {
    const cx = parseFiniteInput('radial-cx', 'Center X', -10000, 10000);
    const cy = parseFiniteInput('radial-cy', 'Center Y', -10000, 10000);
    const rawCount = (document.getElementById('radial-count').value || '').trim();
    if (!/^\d+$/.test(rawCount)) {
      throw new Error('Count must be an integer between 2 and 36');
    }
    const count = Number(rawCount);
    if (count < 2 || count > 36) {
      throw new Error('Count must be between 2 and 36');
    }
    const angle = parseFiniteInput('radial-angle', 'Total Angle', -360, 360, ' deg');
    if (Math.abs(angle) < 1.0) {
      throw new Error('Total Angle magnitude must be at least 1 deg');
    }
    const rotateEl = document.getElementById('radial-rotate');
    payload = {
      element_ids: ids,
      center_x_m: cx,
      center_y_m: cy,
      count,
      total_angle_deg: angle,
      rotate_elements: !!(rotateEl && rotateEl.checked),
    };
  } catch (e) {
    if (err) err.textContent = e.message;
    return;
  }
  if (confirmBtn) confirmBtn.disabled = true;
  try {
    const res = await apiJson('/api/studio/elements/radial-array', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    closeRadialArrayModal();
    await refreshAll();
    setStatus('Created ' + res.created_count + ' radial array copy(ies) at ' + res.step_angle_deg.toFixed(1) + ' deg step (Ctrl+Z to undo)');
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (confirmBtn) confirmBtn.disabled = false;
  }
}

function openScaleModal() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0 || ids.length > 64) return;
  const m = document.getElementById('scale-modal');
  const sum = document.getElementById('scale-modal-summary');
  const err = document.getElementById('scale-form-err');
  if (err) err.textContent = '';
  if (sum) sum.textContent = 'Scale ' + ids.length + ' selected element' + (ids.length === 1 ? '' : 's') + ' around selection centroid.';
  if (m) m.classList.add('open');
  const inp = document.getElementById('scale-factor');
  if (inp) inp.focus();
}

function closeScaleModal() {
  const m = document.getElementById('scale-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-scale-selected');
  if (trigger && !trigger.disabled) trigger.focus();
}

async function confirmScaleElements() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0 || ids.length > 64) return;
  const err = document.getElementById('scale-form-err');
  const confirmBtn = document.getElementById('btn-scale-confirm');
  if (err) err.textContent = '';
  let payload;
  try {
    const factor = parseFiniteInput('scale-factor', 'Scale Factor', 0.1, 10.0, '');
    if (Math.abs(factor - 1.0) < 1e-4) {
      throw new Error('Scale Factor must differ from 1.0');
    }
    const zEl = document.getElementById('scale-z');
    payload = { element_ids: ids, factor, scale_z: !!(zEl && zEl.checked) };
  } catch (e) {
    if (err) err.textContent = e.message;
    return;
  }
  if (confirmBtn) confirmBtn.disabled = true;
  try {
    const res = await apiJson('/api/studio/elements/scale', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    closeScaleModal();
    await refreshAll();
    setStatus('Scaled ' + res.affected_count + ' element(s) by ' + res.factor.toFixed(2) + 'x (Ctrl+Z to undo)');
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (confirmBtn) confirmBtn.disabled = false;
  }
}

function openCreateSimilarModal() {
  const ids = getLiveSelectedIds();
  if (ids.length !== 1) return;
  const src = state.scene && Array.isArray(state.scene.elements)
    ? state.scene.elements.find(e => e.id === ids[0])
    : null;
  const err = document.getElementById('cs-form-err');
  if (err) err.textContent = '';
  const summary = document.getElementById('create-similar-modal-summary');
  if (summary && src) {
    summary.textContent = 'Clone ' + src.category + ' #' + src.id + ' (' + (src.mark || 'no mark') + ') at new XY coordinates.';
  }
  if (src && Array.isArray(src.bbox_min_m) && Array.isArray(src.bbox_max_m)) {
    const cx = 0.5 * (src.bbox_min_m[0] + src.bbox_max_m[0]);
    const cy = 0.5 * (src.bbox_min_m[1] + src.bbox_max_m[1]);
    const xEl = document.getElementById('cs-x');
    const yEl = document.getElementById('cs-y');
    if (xEl) xEl.value = (cx + 2.0).toFixed(2);
    if (yEl) yEl.value = cy.toFixed(2);
  }
  const yawEl = document.getElementById('cs-yaw');
  if (yawEl) yawEl.value = '';
  const m = document.getElementById('create-similar-modal');
  if (m) m.classList.add('open');
  const inp = document.getElementById('cs-x');
  if (inp) inp.focus();
}

function closeCreateSimilarModal() {
  const m = document.getElementById('create-similar-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-create-similar-selected');
  if (trigger && !trigger.disabled) trigger.focus();
}

async function confirmCreateSimilar() {
  const ids = getLiveSelectedIds();
  if (ids.length !== 1) return;
  const err = document.getElementById('cs-form-err');
  const confirmBtn = document.getElementById('btn-cs-confirm');
  if (err) err.textContent = '';
  let payload;
  try {
    const x = parseFiniteInput('cs-x', 'Target X', -10000, 10000, ' m');
    const y = parseFiniteInput('cs-y', 'Target Y', -10000, 10000, ' m');
    payload = { source_element_id: ids[0], x_m: x, y_m: y };
    const yawEl = document.getElementById('cs-yaw');
    if (yawEl && yawEl.value.trim() !== '') {
      payload.yaw_deg = parseFiniteInput('cs-yaw', 'Yaw Override', -360, 360, ' deg');
    }
  } catch (e) {
    if (err) err.textContent = e.message;
    return;
  }
  if (confirmBtn) confirmBtn.disabled = true;
  try {
    const res = await apiJson('/api/studio/elements/create-similar', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    closeCreateSimilarModal();
    await refreshAll();
    setStatus('Created similar ' + res.category + ' #' + res.created_element_id + ' (Ctrl+Z to undo)');
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (confirmBtn) confirmBtn.disabled = false;
  }
}

async function trimBoundaryActiveSelection() {
  const ids = getLiveSelectedIds();
  if (ids.length < 2 || ids.length > 65) return;
  const btn = document.getElementById('btn-trim-boundary-selected');
  if (btn) btn.disabled = true;
  try {
    const res = await apiJson('/api/studio/elements/trim-boundary', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ boundary_element_id: ids[0], target_element_ids: ids.slice(1) }),
    });
    await refreshAll();
    setStatus('Trimmed/extended ' + res.affected_count + ' element(s) to boundary #' + res.boundary_element_id + ' (Ctrl+Z to undo)');
  } catch (e) {
    setStatus('Trim to Boundary failed: ' + e.message, true);
  } finally {
    updateDeleteButton();
  }
}

async function applyVisibilityAction(action) {
  const ids = action === 'reset' ? [] : getLiveSelectedIds();
  if (action !== 'reset' && (ids.length === 0 || ids.length > 64)) return;
  try {
    const res = await apiJson('/api/studio/elements/visibility', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ action, element_ids: ids }),
    });
    await refreshAll();
    setStatus('Visibility ' + res.action + ': ' + res.hidden_count + ' hidden, ' + res.visible_count + ' visible (Ctrl+Z to undo)');
  } catch (e) {
    setStatus('Visibility action failed: ' + e.message, true);
  } finally {
    updateDeleteButton();
  }
}

async function selectSimilarActiveSelection() {
  const ids = getLiveSelectedIds();
  if (ids.length !== 1) return;
  const btn = document.getElementById('btn-select-similar');
  if (btn) btn.disabled = true;
  try {
    const res = await apiJson('/api/studio/elements/select-instances', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ source_element_id: ids[0], include_hidden: false }),
    });
    const matched = Array.isArray(res.element_ids) ? res.element_ids : [];
    state.selectedIds = new Set(matched);
    state.selectedId = matched.length > 0 ? matched[0] : null;
    renderElementList();
    renderInspector();
    renderAllViews();
    updateDeleteButton();
    setStatus('Select Similar (SA): selected ' + matched.length + ' visible element(s)');
  } catch (e) {
    setStatus('Select Similar failed: ' + e.message, true);
  } finally {
    updateDeleteButton();
  }
}

async function openPasteLevelsModal() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0 || ids.length > 64) return;
  const err = document.getElementById('paste-levels-form-err');
  if (err) err.textContent = '';
  const summary = document.getElementById('paste-levels-modal-summary');
  if (summary) {
    summary.textContent = 'Paste ' + ids.length + ' selected element(s) aligned onto target levels:';
  }
  const container = document.getElementById('paste-levels-list');
  if (container) {
    while (container.firstChild) container.removeChild(container.firstChild);
    try {
      const datums = await apiJson('/api/studio/datums');
      const levels = Array.isArray(datums.levels) ? datums.levels : [];
      for (const lvl of levels) {
        const lbl = document.createElement('label');
        lbl.style.display = 'flex';
        lbl.style.alignItems = 'center';
        lbl.style.gap = '6px';
        lbl.style.marginBottom = '4px';
        const cb = document.createElement('input');
        cb.type = 'checkbox';
        cb.value = lvl.name;
        cb.className = 'paste-level-cb';
        lbl.appendChild(cb);
        const span = document.createElement('span');
        span.textContent = lvl.name + ' (' + Number(lvl.elevation_m).toFixed(2) + ' m)';
        lbl.appendChild(span);
        container.appendChild(lbl);
      }
    } catch (e) {
      if (err) err.textContent = 'Failed to load levels: ' + e.message;
    }
  }
  const m = document.getElementById('paste-levels-modal');
  if (m) m.classList.add('open');
  const firstCb = document.querySelector('#paste-levels-list input.paste-level-cb');
  const cancelBtn = document.getElementById('btn-paste-levels-cancel');
  if (firstCb) firstCb.focus();
  else if (cancelBtn) cancelBtn.focus();
}

function closePasteLevelsModal() {
  const m = document.getElementById('paste-levels-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-paste-levels-selected');
  if (trigger && !trigger.disabled) trigger.focus();
}

async function confirmPasteLevels() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0 || ids.length > 64) return;
  const err = document.getElementById('paste-levels-form-err');
  const confirmBtn = document.getElementById('btn-paste-levels-confirm');
  if (err) err.textContent = '';
  const checked = Array.from(document.querySelectorAll('#paste-levels-list input.paste-level-cb:checked')).map(el => el.value);
  if (checked.length === 0) {
    if (err) err.textContent = 'Select at least one target level.';
    return;
  }
  if (confirmBtn) confirmBtn.disabled = true;
  try {
    const res = await apiJson('/api/studio/elements/paste-aligned-levels', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ element_ids: ids, target_level_names: checked }),
    });
    closePasteLevelsModal();
    await refreshAll();
    setStatus('Pasted ' + res.created_count + ' element(s) to ' + res.target_levels.join(', ') + ' (Ctrl+Z to undo)');
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (confirmBtn) confirmBtn.disabled = false;
  }
}

async function refreshSelectionSetsModalList() {
  const listEl = document.getElementById('sel-sets-list');
  const err = document.getElementById('sel-sets-form-err');
  if (!listEl) return;
  while (listEl.firstChild) listEl.removeChild(listEl.firstChild);
  try {
    const data = await apiJson('/api/studio/selection-sets');
    const sets = Array.isArray(data.sets) ? data.sets : [];
    if (sets.length === 0) {
      const empty = document.createElement('div');
      empty.textContent = 'No saved selection sets yet.';
      listEl.appendChild(empty);
      return;
    }
    for (const s of sets) {
      const row = document.createElement('div');
      row.style.display = 'flex';
      row.style.alignItems = 'center';
      row.style.justifyContent = 'space-between';
      row.style.gap = '6px';
      row.style.marginBottom = '4px';
      const title = document.createElement('span');
      title.textContent = s.name + ' (' + s.count + ')';
      row.appendChild(title);
      const actions = document.createElement('span');
      actions.style.display = 'flex';
      actions.style.gap = '4px';
      const loadBtn = document.createElement('button');
      loadBtn.type = 'button';
      loadBtn.textContent = 'Load';
      loadBtn.addEventListener('click', () => {
        const liveIds = Array.isArray(s.element_ids) ? s.element_ids : [];
        state.selectedIds = new Set(liveIds);
        state.selectedId = liveIds.length > 0 ? liveIds[0] : null;
        renderElementList();
        renderInspector();
        renderAllViews();
        updateDeleteButton();
        closeSelectionSetsModal();
        setStatus('Loaded selection set "' + s.name + '" (' + liveIds.length + ' elements)');
      });
      const delBtn = document.createElement('button');
      delBtn.type = 'button';
      delBtn.textContent = 'Delete';
      delBtn.addEventListener('click', async () => {
        delBtn.disabled = true;
        try {
          await apiJson('/api/studio/selection-sets/' + encodeURIComponent(s.name), { method: 'DELETE' });
          await refreshSelectionSetsModalList();
          await refreshAll();
          setStatus('Deleted selection set "' + s.name + '" (Ctrl+Z to undo)');
        } catch (e) {
          if (err) err.textContent = e.message;
        } finally {
          delBtn.disabled = false;
        }
      });
      actions.appendChild(loadBtn);
      actions.appendChild(delBtn);
      row.appendChild(actions);
      listEl.appendChild(row);
    }
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function openSelectionSetsModal() {
  const err = document.getElementById('sel-sets-form-err');
  if (err) err.textContent = '';
  const saveBtn = document.getElementById('btn-sel-set-save');
  const ids = getLiveSelectedIds();
  if (saveBtn) saveBtn.disabled = ids.length === 0 || ids.length > 256;
  await refreshSelectionSetsModalList();
  const m = document.getElementById('selection-sets-modal');
  if (m) m.classList.add('open');
  const inp = document.getElementById('sel-set-name');
  if (inp) inp.focus();
}

function closeSelectionSetsModal() {
  const m = document.getElementById('selection-sets-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-selection-sets');
  if (trigger) trigger.focus();
}

async function saveCurrentSelectionSet() {
  const ids = getLiveSelectedIds();
  const err = document.getElementById('sel-sets-form-err');
  const inp = document.getElementById('sel-set-name');
  if (err) err.textContent = '';
  if (ids.length === 0 || ids.length > 256) {
    if (err) err.textContent = 'Select 1 to 256 elements first.';
    return;
  }
  const name = inp ? inp.value.trim() : '';
  if (!name) {
    if (err) err.textContent = 'Enter a selection set name.';
    return;
  }
  const saveBtn = document.getElementById('btn-sel-set-save');
  if (saveBtn) saveBtn.disabled = true;
  try {
    await apiJson('/api/studio/selection-sets', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, element_ids: ids }),
    });
    if (inp) inp.value = '';
    await refreshSelectionSetsModalList();
    await refreshAll();
    setStatus('Saved selection set "' + name + '" (' + ids.length + ' elements)');
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (saveBtn) {
      const liveIds = getLiveSelectedIds();
      saveBtn.disabled = liveIds.length === 0 || liveIds.length > 256;
    }
  }
}

function openOverrideGraphicsModal() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0 || ids.length > 64) return;
  const err = document.getElementById('eod-form-err');
  if (err) err.textContent = '';
  const summary = document.getElementById('override-graphics-summary');
  if (summary) summary.textContent = 'Override graphics for ' + ids.length + ' selected element(s):';
  const m = document.getElementById('override-graphics-modal');
  if (m) m.classList.add('open');
  const colorInp = document.getElementById('eod-color-hex');
  if (colorInp) colorInp.focus();
}

function closeOverrideGraphicsModal() {
  const m = document.getElementById('override-graphics-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-override-graphics');
  if (trigger && !trigger.disabled) trigger.focus();
}

async function submitOverrideGraphics(clear) {
  const ids = getLiveSelectedIds();
  if (ids.length === 0 || ids.length > 64) return;
  const err = document.getElementById('eod-form-err');
  const applyBtn = document.getElementById('btn-eod-apply');
  const clearBtn = document.getElementById('btn-eod-clear');
  if (err) err.textContent = '';
  const payload = { element_ids: ids, clear: Boolean(clear) };
  if (!clear) {
    const colorInp = document.getElementById('eod-color-hex');
    const transInp = document.getElementById('eod-transparency');
    const lwInp = document.getElementById('eod-line-weight');
    const htInp = document.getElementById('eod-halftone');
    if (colorInp && colorInp.value.trim()) payload.color_hex = colorInp.value.trim();
    if (transInp && transInp.value !== '') payload.transparency_pct = Number(transInp.value);
    if (lwInp && lwInp.value !== '') payload.line_weight = Number(lwInp.value);
    if (htInp) payload.halftone = Boolean(htInp.checked);
  }
  if (applyBtn) applyBtn.disabled = true;
  if (clearBtn) clearBtn.disabled = true;
  try {
    const res = await apiJson('/api/studio/view/overrides', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    closeOverrideGraphicsModal();
    await refreshAll();
    setStatus((clear ? 'Cleared' : 'Applied') + ' graphic overrides (' + res.total_overrides + ' active, Ctrl+Z to undo)');
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (applyBtn) applyBtn.disabled = false;
    if (clearBtn) clearBtn.disabled = false;
  }
}

async function fitSelectionBoxBx() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0 || ids.length > 64) return;
  const bxBtn = document.getElementById('btn-selection-box-bx');
  if (bxBtn) bxBtn.disabled = true;
  try {
    const res = await apiJson('/api/studio/section-box/from-selection', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ element_ids: ids, padding_m: 0.5 }),
    });
    if (res && res.section_box) state.sectionBox = res.section_box;
    await refreshAll();
    setStatus('Fitted 3D Selection Box (BX) around ' + res.fitted_count + ' element(s) (Ctrl+Z to undo)');
  } catch (e) {
    setStatus('Selection Box (BX) failed: ' + e.message);
  } finally {
    updateDeleteButton();
  }
}

async function refreshViewFiltersModalList() {
  const listEl = document.getElementById('vf-list');
  const err = document.getElementById('vf-form-err');
  if (!listEl) return;
  while (listEl.firstChild) listEl.removeChild(listEl.firstChild);
  try {
    const data = await apiJson('/api/studio/view/filters');
    const filters = Array.isArray(data.filters) ? data.filters : [];
    if (filters.length === 0) {
      const empty = document.createElement('div');
      empty.textContent = 'No view filters defined yet.';
      listEl.appendChild(empty);
      return;
    }
    for (const f of filters) {
      const row = document.createElement('div');
      row.style.display = 'flex';
      row.style.alignItems = 'center';
      row.style.justifyContent = 'space-between';
      row.style.gap = '6px';
      row.style.marginBottom = '4px';
      const title = document.createElement('span');
      title.textContent = f.name + ' (' + f.matched_count + ' matched' + (f.visible ? '' : ', hidden') + ')';
      row.appendChild(title);
      const delBtn = document.createElement('button');
      delBtn.type = 'button';
      delBtn.textContent = 'Delete';
      delBtn.addEventListener('click', async () => {
        delBtn.disabled = true;
        try {
          await apiJson('/api/studio/view/filters/' + encodeURIComponent(f.name), { method: 'DELETE' });
          await refreshViewFiltersModalList();
          await refreshAll();
          setStatus('Deleted view filter "' + f.name + '" (Ctrl+Z to undo)');
        } catch (e) {
          if (err) err.textContent = e.message;
        } finally {
          delBtn.disabled = false;
        }
      });
      row.appendChild(delBtn);
      listEl.appendChild(row);
    }
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function openViewFiltersModal() {
  const err = document.getElementById('vf-form-err');
  if (err) err.textContent = '';
  await refreshViewFiltersModalList();
  const m = document.getElementById('view-filters-modal');
  if (m) m.classList.add('open');
  const inp = document.getElementById('vf-name');
  if (inp) inp.focus();
}

function closeViewFiltersModal() {
  const m = document.getElementById('view-filters-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-view-filters');
  if (trigger) trigger.focus();
}

async function saveViewFilter() {
  const err = document.getElementById('vf-form-err');
  const saveBtn = document.getElementById('btn-vf-save');
  if (err) err.textContent = '';
  const nameInp = document.getElementById('vf-name');
  const catInp = document.getElementById('vf-category');
  const lvlInp = document.getElementById('vf-level');
  const colorInp = document.getElementById('vf-color');
  const visInp = document.getElementById('vf-visible');
  const name = nameInp ? nameInp.value.trim() : '';
  if (!name) {
    if (err) err.textContent = 'Enter a filter name.';
    return;
  }
  const payload = { name, visible: visInp ? Boolean(visInp.checked) : true, enabled: true };
  if (catInp && catInp.value.trim()) payload.category = catInp.value.trim();
  if (lvlInp && lvlInp.value.trim()) payload.level_name = lvlInp.value.trim();
  if (colorInp && colorInp.value.trim()) payload.color_hex = colorInp.value.trim();
  if (saveBtn) saveBtn.disabled = true;
  try {
    const res = await apiJson('/api/studio/view/filters', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    if (nameInp) nameInp.value = '';
    await refreshViewFiltersModalList();
    await refreshAll();
    const matched = res && res.filter ? res.filter.matched_count : 0;
    setStatus('Saved view filter "' + name + '" (' + matched + ' matched)');
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (saveBtn) saveBtn.disabled = false;
  }
}

function openLinearArrayModal() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0 || ids.length > 16) return;
  const err = document.getElementById('la-form-err');
  if (err) err.textContent = '';
  const m = document.getElementById('linear-array-modal');
  if (m) m.classList.add('open');
  const inp = document.getElementById('la-count');
  if (inp) inp.focus();
}

function closeLinearArrayModal() {
  const m = document.getElementById('linear-array-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-linear-array');
  if (trigger) trigger.focus();
}

async function submitLinearArray() {
  const ids = getLiveSelectedIds();
  const err = document.getElementById('la-form-err');
  const applyBtn = document.getElementById('btn-la-apply');
  if (err) err.textContent = '';
  if (ids.length === 0 || ids.length > 16) {
    if (err) err.textContent = 'Select 1 to 16 elements first.';
    return;
  }
  const countVal = Number(document.getElementById('la-count').value);
  const modeVal = document.getElementById('la-mode').value || 'move_to_second';
  const dx = Number(document.getElementById('la-dx').value);
  const dy = Number(document.getElementById('la-dy').value);
  const dz = Number(document.getElementById('la-dz').value);
  if (!Number.isFinite(countVal) || !Number.isFinite(dx) || !Number.isFinite(dy) || !Number.isFinite(dz)) {
    if (err) err.textContent = 'Count and offset values must be finite numbers.';
    return;
  }
  if (applyBtn) applyBtn.disabled = true;
  try {
    const res = await apiJson('/api/studio/elements/linear-array', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        element_ids: ids,
        count: Math.trunc(countVal),
        offset_m: [dx, dy, dz],
        mode: modeVal,
      }),
    });
    closeLinearArrayModal();
    await refreshAll();
    setStatus('Linear Array (AR) created ' + (res.created_count || 0) + ' element(s)');
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (applyBtn) applyBtn.disabled = false;
  }
}

async function refreshTagAllModalList() {
  const listEl = document.getElementById('tg-list');
  if (!listEl) return;
  while (listEl.firstChild) listEl.removeChild(listEl.firstChild);
  try {
    const res = await apiJson('/api/studio/tags');
    const tags = Array.isArray(res.tags) ? res.tags : [];
    if (tags.length === 0) {
      const p = document.createElement('p');
      p.className = 'modal-desc';
      p.textContent = 'No element tags yet.';
      listEl.appendChild(p);
      return;
    }
    for (const t of tags) {
      const row = document.createElement('div');
      row.style.display = 'flex';
      row.style.justifyContent = 'space-between';
      row.style.alignItems = 'center';
      row.style.gap = '8px';
      row.style.marginBottom = '4px';
      const label = document.createElement('span');
      label.textContent = '#' + t.element_id + ' [' + t.category + '] ' + t.tag_label;
      const delBtn = document.createElement('button');
      delBtn.type = 'button';
      delBtn.textContent = 'Delete';
      delBtn.addEventListener('click', async () => {
        try {
          await apiJson('/api/studio/tags/' + encodeURIComponent(String(t.element_id)), { method: 'DELETE' });
          await refreshTagAllModalList();
          await refreshAll();
        } catch (e) {
          const err = document.getElementById('tg-form-err');
          if (err) err.textContent = e.message;
        }
      });
      row.appendChild(label);
      row.appendChild(delBtn);
      listEl.appendChild(row);
    }
  } catch (e) {
    const err = document.getElementById('tg-form-err');
    if (err) err.textContent = e.message;
  }
}

async function openTagAllModal() {
  const err = document.getElementById('tg-form-err');
  if (err) err.textContent = '';
  await refreshTagAllModalList();
  const m = document.getElementById('tag-all-modal');
  if (m) m.classList.add('open');
  const inp = document.getElementById('tg-category');
  if (inp) inp.focus();
}

function closeTagAllModal() {
  const m = document.getElementById('tag-all-modal');
  if (m) m.classList.remove('open');
  const trigger = document.getElementById('btn-tag-all');
  if (trigger) trigger.focus();
}

async function submitTagAll() {
  const err = document.getElementById('tg-form-err');
  const btn = document.getElementById('btn-tg-apply');
  if (err) err.textContent = '';
  const catInp = document.getElementById('tg-category');
  const prefInp = document.getElementById('tg-prefix');
  const payload = {};
  if (catInp && catInp.value.trim()) payload.category = catInp.value.trim();
  if (prefInp && prefInp.value.trim()) payload.prefix = prefInp.value.trim();
  if (btn) btn.disabled = true;
  try {
    const res = await apiJson('/api/studio/tags/tag-all', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    await refreshTagAllModalList();
    await refreshAll();
    setStatus('Tagged ' + (res.tagged_count || 0) + ' element(s) (' + (res.total_tags || 0) + ' total)');
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function measureSelectedReferencesDi() {
  const ids = getLiveSelectedIds();
  if (ids.length < 2 || ids.length > 32) return;
  const btn = document.getElementById('btn-measure-di');
  if (btn) btn.disabled = true;
  try {
    const res = await apiJson('/api/studio/measure', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ element_ids: ids }),
    });
    const d3 = typeof res.total_distance_3d_m === 'number' ? res.total_distance_3d_m.toFixed(3) : '0.000';
    const gapPart = typeof res.clear_gap_m === 'number' ? ' | Clear gap: ' + res.clear_gap_m.toFixed(3) + ' m' : '';
    setStatus('Measure (DI): ' + d3 + ' m' + gapPart);
  } catch (e) {
    setStatus('Measure (DI) failed: ' + e.message);
  } finally {
    updateDeleteButton();
  }
}

async function refreshDocToolsLists() {
  const spotsEl = document.getElementById('doc-spots-list');
  const revsEl = document.getElementById('doc-revs-list');
  const calloutsEl = document.getElementById('doc-callouts-list');
  const err = document.getElementById('doc-form-err');
  if (err) err.textContent = '';
  try {
    const [spRes, revRes, coRes] = await Promise.all([
      apiJson('/api/studio/annotations/spots'),
      apiJson('/api/studio/annotations/revisions'),
      apiJson('/api/studio/views/callouts'),
    ]);
    if (spotsEl) {
      while (spotsEl.firstChild) spotsEl.removeChild(spotsEl.firstChild);
      const list = Array.isArray(spRes.spots) ? spRes.spots : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No spot annotations yet.';
        spotsEl.appendChild(empty);
      } else {
        for (const s of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          lbl.textContent = '#' + s.id + ' [' + s.kind + '] ' + s.label;
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/annotations/spots/' + encodeURIComponent(String(s.id)), { method: 'DELETE' });
              await refreshDocToolsLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          spotsEl.appendChild(row);
        }
      }
    }
    if (revsEl) {
      while (revsEl.firstChild) revsEl.removeChild(revsEl.firstChild);
      const list = Array.isArray(revRes.revisions) ? revRes.revisions : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No revision clouds yet.';
        revsEl.appendChild(empty);
      } else {
        for (const r of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          lbl.textContent = 'Rev #' + r.sequence_number + ' [' + r.status + '] ' + r.description;
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/annotations/revisions/' + encodeURIComponent(String(r.id)), { method: 'DELETE' });
              await refreshDocToolsLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          revsEl.appendChild(row);
        }
      }
    }
    if (calloutsEl) {
      while (calloutsEl.firstChild) calloutsEl.removeChild(calloutsEl.firstChild);
      const list = Array.isArray(coRes.callouts) ? coRes.callouts : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No callout views yet.';
        calloutsEl.appendChild(empty);
      } else {
        for (const c of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          lbl.textContent = c.name + ' (' + c.view_kind + ', ' + c.scale_label + ', ' + c.elements_in_crop + ' el)';
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/views/callouts/' + encodeURIComponent(String(c.id)), { method: 'DELETE' });
              await refreshDocToolsLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          calloutsEl.appendChild(row);
        }
      }
    }
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openDocToolsModal() {
  const modal = document.getElementById('doc-tools-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshDocToolsLists();
  const inp = document.getElementById('doc-spot-kind');
  if (inp) inp.focus();
}

function closeDocToolsModal() {
  const modal = document.getElementById('doc-tools-modal');
  if (!modal) return;
  modal.classList.remove('open');
  const trigger = document.getElementById('btn-doc-tools');
  if (trigger) trigger.focus();
}

async function submitDocAddSpot() {
  const err = document.getElementById('doc-form-err');
  if (err) err.textContent = '';
  const kind = (document.getElementById('doc-spot-kind')?.value || 'elevation').trim();
  const datum = Number(document.getElementById('doc-spot-datum')?.value || '0');
  if (!Number.isFinite(datum)) {
    if (err) err.textContent = 'Datum offset must be a finite number.';
    return;
  }
  const ids = getLiveSelectedIds();
  const payload = ids.length > 0
    ? { kind, element_id: ids[0], datum_offset_m: datum }
    : (kind === 'slope'
        ? { kind, point_m: [0, 0, 0], to_point_m: [5, 0, 0.5], datum_offset_m: datum }
        : { kind, point_m: [0, 0, 0], datum_offset_m: datum });
  try {
    await apiJson('/api/studio/annotations/spots', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    await refreshDocToolsLists();
    await refreshAll();
    setStatus('Created spot ' + kind + ' annotation');
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitDocAddRevision() {
  const err = document.getElementById('doc-form-err');
  if (err) err.textContent = '';
  const desc = (document.getElementById('doc-rev-desc')?.value || '').trim();
  const status = (document.getElementById('doc-rev-status')?.value || 'Open').trim();
  if (!desc) {
    if (err) err.textContent = 'Enter a revision description.';
    return;
  }
  const ids = getLiveSelectedIds();
  const payload = ids.length > 0
    ? { description: desc, status, element_ids: ids.slice(0, 64), padding_m: 0.5 }
    : { description: desc, status, min_m: [-5, -5, 0], max_m: [10, 10, 4] };
  try {
    await apiJson('/api/studio/annotations/revisions', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    await refreshDocToolsLists();
    await refreshAll();
    setStatus('Created revision cloud: ' + desc);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitDocAddCallout() {
  const err = document.getElementById('doc-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('doc-callout-name')?.value || '').trim();
  const viewKind = (document.getElementById('doc-callout-kind')?.value || 'detail').trim();
  const scaleDenom = Number(document.getElementById('doc-callout-scale')?.value || '20');
  if (!name) {
    if (err) err.textContent = 'Enter a callout view name.';
    return;
  }
  if (!Number.isFinite(scaleDenom) || scaleDenom < 1 || scaleDenom > 5000) {
    if (err) err.textContent = 'Scale denominator must be between 1 and 5000.';
    return;
  }
  try {
    await apiJson('/api/studio/views/callouts', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        view_kind: viewKind,
        scale_denom: Math.trunc(scaleDenom),
        min_m: [-10, -10, -2],
        max_m: [30, 30, 12],
      }),
    });
    await refreshDocToolsLists();
    await refreshAll();
    setStatus('Created callout view: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function refreshDatumNotesLists() {
  const err = document.getElementById('dn-form-err');
  if (err) err.textContent = '';
  const rpEl = document.getElementById('dn-rp-list');
  const tnEl = document.getElementById('dn-tn-list');
  const mlEl = document.getElementById('dn-ml-list');
  try {
    const [rpRes, tnRes, mlRes] = await Promise.all([
      apiJson('/api/studio/datum/reference-planes'),
      apiJson('/api/studio/annotations/text-notes'),
      apiJson('/api/studio/views/matchlines'),
    ]);
    if (rpEl) {
      while (rpEl.firstChild) rpEl.removeChild(rpEl.firstChild);
      const list = Array.isArray(rpRes.reference_planes) ? rpRes.reference_planes : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No reference planes yet.';
        rpEl.appendChild(empty);
      } else {
        for (const rp of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          const rpLen = Number(rp.length_m);
          lbl.textContent = rp.name + ' [' + rp.strength + '] (' + (Number.isFinite(rpLen) ? rpLen.toFixed(1) : '0.0') + ' m)';
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/datum/reference-planes/' + encodeURIComponent(String(rp.id)), { method: 'DELETE' });
              await refreshDatumNotesLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          rpEl.appendChild(row);
        }
      }
    }
    if (tnEl) {
      while (tnEl.firstChild) tnEl.removeChild(tnEl.firstChild);
      const list = Array.isArray(tnRes.text_notes) ? tnRes.text_notes : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No text notes yet.';
        tnEl.appendChild(empty);
      } else {
        for (const tn of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          const tnSize = Number(tn.text_size_mm);
          lbl.textContent = '[' + tn.view_name + '] ' + tn.text + ' (' + (Number.isFinite(tnSize) ? tnSize.toFixed(1) : '2.5') + ' mm)';
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/annotations/text-notes/' + encodeURIComponent(String(tn.id)), { method: 'DELETE' });
              await refreshDatumNotesLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          tnEl.appendChild(row);
        }
      }
    }
    if (mlEl) {
      while (mlEl.firstChild) mlEl.removeChild(mlEl.firstChild);
      const list = Array.isArray(mlRes.matchlines) ? mlRes.matchlines : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No matchlines yet.';
        mlEl.appendChild(empty);
      } else {
        for (const ml of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          lbl.textContent = ml.name + ' (' + ml.left_sheet + ': ' + ml.left_elements_count + ' | ' + ml.right_sheet + ': ' + ml.right_elements_count + ')';
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/views/matchlines/' + encodeURIComponent(String(ml.id)), { method: 'DELETE' });
              await refreshDatumNotesLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          mlEl.appendChild(row);
        }
      }
    }
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openDatumNotesModal() {
  const modal = document.getElementById('datum-notes-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshDatumNotesLists();
  const inp = document.getElementById('dn-rp-name');
  if (inp) inp.focus();
}

function closeDatumNotesModal() {
  const modal = document.getElementById('datum-notes-modal');
  if (!modal) return;
  modal.classList.remove('open');
  const trigger = document.getElementById('btn-datum-notes');
  if (trigger) trigger.focus();
}

async function submitDnAddRefPlane() {
  const err = document.getElementById('dn-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('dn-rp-name')?.value || '').trim();
  const strength = (document.getElementById('dn-rp-strength')?.value || 'strong_reference').trim();
  if (!name) {
    if (err) err.textContent = 'Enter a reference plane name.';
    return;
  }
  try {
    await apiJson('/api/studio/datum/reference-planes', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        start_m: [0, 0, 0],
        end_m: [12, 0, 0],
        strength,
        pinned: false,
      }),
    });
    await refreshDatumNotesLists();
    await refreshAll();
    setStatus('Created reference plane: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitDnAddTextNote() {
  const err = document.getElementById('dn-form-err');
  if (err) err.textContent = '';
  const text = (document.getElementById('dn-tn-text')?.value || '').trim();
  const alignment = (document.getElementById('dn-tn-align')?.value || 'left').trim();
  const sizeMm = Number(document.getElementById('dn-tn-size')?.value || '2.5');
  if (!text) {
    if (err) err.textContent = 'Enter text note content.';
    return;
  }
  if (!Number.isFinite(sizeMm) || sizeMm < 1.0 || sizeMm > 50.0) {
    if (err) err.textContent = 'Text size must be between 1.0 and 50.0 mm.';
    return;
  }
  const ids = getLiveSelectedIds();
  const payload = {
    text,
    view_name: 'Level 1 Plan',
    anchor_m: [2, 2, 0],
    leader_end_m: [0.5, 0.5, 0],
    text_size_mm: sizeMm,
    alignment,
    bold: false,
  };
  if (ids.length > 0) payload.element_id = ids[0];
  try {
    await apiJson('/api/studio/annotations/text-notes', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    await refreshDatumNotesLists();
    await refreshAll();
    setStatus('Created text note');
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitDnAddMatchline() {
  const err = document.getElementById('dn-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('dn-ml-name')?.value || '').trim();
  const leftSheet = (document.getElementById('dn-ml-left')?.value || 'A101-A').trim();
  const rightSheet = (document.getElementById('dn-ml-right')?.value || 'A101-B').trim();
  if (!name) {
    if (err) err.textContent = 'Enter a matchline name.';
    return;
  }
  if (!leftSheet || !rightSheet) {
    if (err) err.textContent = 'Enter both left and right sheet references.';
    return;
  }
  try {
    await apiJson('/api/studio/views/matchlines', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        parent_view: 'Level 1 Overall Plan',
        left_sheet: leftSheet,
        right_sheet: rightSheet,
        start_m: [5, -10, 0],
        end_m: [5, 20, 0],
      }),
    });
    await refreshDatumNotesLists();
    await refreshAll();
    setStatus('Created matchline: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function refreshDetailToolsLists() {
  const frEl = document.getElementById('dt-fr-list');
  const dlEl = document.getElementById('dt-dl-list');
  const knEl = document.getElementById('dt-kn-list');
  const err = document.getElementById('dt-form-err');
  if (err) err.textContent = '';
  try {
    const [frRes, dlRes, knRes] = await Promise.all([
      apiJson('/api/studio/detailing/filled-regions'),
      apiJson('/api/studio/detailing/lines'),
      apiJson('/api/studio/annotations/keynotes'),
    ]);
    if (frEl) {
      while (frEl.firstChild) frEl.removeChild(frEl.firstChild);
      const list = Array.isArray(frRes.filled_regions) ? frRes.filled_regions : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No filled or masking regions yet.';
        frEl.appendChild(empty);
      } else {
        for (const fr of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          const areaVal = Number(fr.area_m2);
          lbl.textContent = fr.name + ' [' + fr.pattern + '] (' + (Number.isFinite(areaVal) ? areaVal.toFixed(2) : '0.00') + ' m2)';
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/detailing/filled-regions/' + encodeURIComponent(String(fr.id)), { method: 'DELETE' });
              await refreshDetailToolsLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          frEl.appendChild(row);
        }
      }
    }
    if (dlEl) {
      while (dlEl.firstChild) dlEl.removeChild(dlEl.firstChild);
      const list = Array.isArray(dlRes.detail_lines) ? dlRes.detail_lines : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No detail or model lines yet.';
        dlEl.appendChild(empty);
      } else {
        for (const dl of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          const lenVal = Number(dl.length_m);
          lbl.textContent = dl.kind + ' [' + dl.line_style + '] (' + (Number.isFinite(lenVal) ? lenVal.toFixed(2) : '0.00') + ' m)';
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/detailing/lines/' + encodeURIComponent(String(dl.id)), { method: 'DELETE' });
              await refreshDetailToolsLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          dlEl.appendChild(row);
        }
      }
    }
    if (knEl) {
      while (knEl.firstChild) knEl.removeChild(knEl.firstChild);
      const list = Array.isArray(knRes.keynotes) ? knRes.keynotes : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No keynotes yet.';
        knEl.appendChild(empty);
      } else {
        for (const kn of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          lbl.textContent = '[' + kn.keynote_code + '] ' + kn.description + ' (' + kn.kind + ')';
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/annotations/keynotes/' + encodeURIComponent(String(kn.id)), { method: 'DELETE' });
              await refreshDetailToolsLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          knEl.appendChild(row);
        }
      }
    }
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openDetailToolsModal() {
  const modal = document.getElementById('detail-tools-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshDetailToolsLists();
  const inp = document.getElementById('dt-fr-name');
  if (inp) inp.focus();
}

function closeDetailToolsModal() {
  const modal = document.getElementById('detail-tools-modal');
  if (!modal) return;
  modal.classList.remove('open');
  const trigger = document.getElementById('btn-detail-tools');
  if (trigger) trigger.focus();
}

async function submitDtAddFilledRegion() {
  const err = document.getElementById('dt-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('dt-fr-name')?.value || '').trim();
  const pattern = (document.getElementById('dt-fr-pattern')?.value || 'concrete').trim();
  if (!name) {
    if (err) err.textContent = 'Enter a filled region name.';
    return;
  }
  const kind = pattern === 'none' ? 'masking_region' : 'filled_region';
  try {
    await apiJson('/api/studio/detailing/filled-regions', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        view_name: 'Level 1 Plan',
        kind,
        pattern,
        color_hex: kind === 'masking_region' ? '#FFFFFF' : '#A8B5C2',
        masking: true,
        boundary_m: [[0, 0], [4, 0], [4, 3], [0, 3]],
      }),
    });
    await refreshDetailToolsLists();
    await refreshAll();
    setStatus('Created filled region: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitDtAddDetailLine() {
  const err = document.getElementById('dt-form-err');
  if (err) err.textContent = '';
  const kind = (document.getElementById('dt-dl-kind')?.value || 'detail_line').trim();
  const lineStyle = (document.getElementById('dt-dl-style')?.value || 'thin_lines').trim();
  const payload = {
    kind,
    line_style: lineStyle,
    start_m: [0, 0, 0],
    end_m: kind === 'model_line' ? [0, 0, 4] : [5, 0, 0],
    locked: false,
  };
  if (kind === 'detail_line') payload.view_name = 'Level 1 Plan';
  try {
    await apiJson('/api/studio/detailing/lines', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    await refreshDetailToolsLists();
    await refreshAll();
    setStatus('Created ' + kind + ' (' + lineStyle + ')');
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitDtAddKeynote() {
  const err = document.getElementById('dt-form-err');
  if (err) err.textContent = '';
  const code = (document.getElementById('dt-kn-code')?.value || '').trim();
  const desc = (document.getElementById('dt-kn-desc')?.value || '').trim();
  const kind = (document.getElementById('dt-kn-kind')?.value || 'element').trim();
  if (!code || !desc) {
    if (err) err.textContent = 'Enter both a keynote code and description.';
    return;
  }
  const ids = getLiveSelectedIds();
  const payload = {
    keynote_code: code,
    description: desc,
    kind,
    view_name: 'Level 1 Plan',
    anchor_m: [2, 2, 0],
    leader_end_m: [0.5, 0.5, 0],
  };
  if (ids.length > 0) payload.element_id = ids[0];
  try {
    await apiJson('/api/studio/annotations/keynotes', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    await refreshDetailToolsLists();
    await refreshAll();
    setStatus('Created keynote: ' + code);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function refreshSpatialToolsLists() {
  const rsEl = document.getElementById('sp-rs-list');
  const abEl = document.getElementById('sp-ab-list');
  const csEl = document.getElementById('sp-cs-list');
  const err = document.getElementById('sp-form-err');
  if (err) err.textContent = '';
  try {
    const [rsRes, abRes, csRes] = await Promise.all([
      apiJson('/api/studio/spatial/room-separations'),
      apiJson('/api/studio/spatial/area-boundaries'),
      apiJson('/api/studio/spatial/color-schemes'),
    ]);
    if (rsEl) {
      while (rsEl.firstChild) rsEl.removeChild(rsEl.firstChild);
      const list = Array.isArray(rsRes.room_separations) ? rsRes.room_separations : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No room separation lines yet.';
        rsEl.appendChild(empty);
      } else {
        for (const rs of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          const lenVal = Number(rs.length_m);
          lbl.textContent = rs.name + ' [' + rs.phase + '] (' + (Number.isFinite(lenVal) ? lenVal.toFixed(2) : '0.00') + ' m)';
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/spatial/room-separations/' + encodeURIComponent(String(rs.id)), { method: 'DELETE' });
              await refreshSpatialToolsLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          rsEl.appendChild(row);
        }
      }
    }
    if (abEl) {
      while (abEl.firstChild) abEl.removeChild(abEl.firstChild);
      const list = Array.isArray(abRes.area_boundaries) ? abRes.area_boundaries : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No area boundaries yet.';
        abEl.appendChild(empty);
      } else {
        for (const ab of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          const areaVal = Number(ab.area_m2);
          lbl.textContent = ab.name + ' [' + ab.area_scheme + '] (' + (Number.isFinite(areaVal) ? areaVal.toFixed(2) : '0.00') + ' m2)';
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/spatial/area-boundaries/' + encodeURIComponent(String(ab.id)), { method: 'DELETE' });
              await refreshSpatialToolsLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          abEl.appendChild(row);
        }
      }
    }
    if (csEl) {
      while (csEl.firstChild) csEl.removeChild(csEl.firstChild);
      const list = Array.isArray(csRes.color_schemes) ? csRes.color_schemes : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No color fill schemes yet.';
        csEl.appendChild(empty);
      } else {
        for (const cs of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          const cnt = Array.isArray(cs.entries) ? cs.entries.length : 0;
          lbl.textContent = cs.name + ' [' + cs.category + '/' + cs.color_by + '] (' + cnt + ' entries)';
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/spatial/color-schemes/' + encodeURIComponent(String(cs.id)), { method: 'DELETE' });
              await refreshSpatialToolsLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          csEl.appendChild(row);
        }
      }
    }
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openSpatialToolsModal() {
  const modal = document.getElementById('spatial-tools-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshSpatialToolsLists();
  const inp = document.getElementById('sp-rs-name');
  if (inp) inp.focus();
}

function closeSpatialToolsModal() {
  const modal = document.getElementById('spatial-tools-modal');
  if (!modal) return;
  modal.classList.remove('open');
  const trigger = document.getElementById('btn-spatial-tools');
  if (trigger) trigger.focus();
}

async function submitSpAddRoomSeparation() {
  const err = document.getElementById('sp-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('sp-rs-name')?.value || '').trim();
  const phase = (document.getElementById('sp-rs-phase')?.value || 'new_construction').trim();
  if (!name) {
    if (err) err.textContent = 'Enter a room separation name.';
    return;
  }
  try {
    await apiJson('/api/studio/spatial/room-separations', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        level_name: 'Level 1',
        start_m: [0, 0, 0],
        end_m: [6, 0, 0],
        phase,
        locked: false,
      }),
    });
    await refreshSpatialToolsLists();
    await refreshAll();
    setStatus('Created room separation: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitSpAddAreaBoundary() {
  const err = document.getElementById('sp-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('sp-ab-name')?.value || '').trim();
  const areaScheme = (document.getElementById('sp-ab-scheme')?.value || 'rentable').trim();
  if (!name) {
    if (err) err.textContent = 'Enter an area boundary name.';
    return;
  }
  try {
    await apiJson('/api/studio/spatial/area-boundaries', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        level_name: 'Level 1',
        area_scheme: areaScheme,
        boundary_m: [[0, 0], [10, 0], [10, 5], [0, 5]],
      }),
    });
    await refreshSpatialToolsLists();
    await refreshAll();
    setStatus('Created area boundary: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitSpAddColorScheme() {
  const err = document.getElementById('sp-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('sp-cs-name')?.value || '').trim();
  const category = (document.getElementById('sp-cs-category')?.value || 'rooms').trim();
  const colorBy = (document.getElementById('sp-cs-by')?.value || 'department').trim();
  if (!name) {
    if (err) err.textContent = 'Enter a color scheme name.';
    return;
  }
  try {
    await apiJson('/api/studio/spatial/color-schemes', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        category,
        color_by: colorBy,
        view_name: 'Level 1 Plan',
        include_in_legend: true,
        entries: [
          { label: 'Engineering', color_hex: '#3B82F6', fill_pattern: 'solid_fill' },
          { label: 'Circulation', color_hex: '#E5E7EB', fill_pattern: 'diagonal_crosshatch' },
        ],
      }),
    });
    await refreshSpatialToolsLists();
    await refreshAll();
    setStatus('Created color fill scheme: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function refreshOpeningsToolsLists() {
  const err = document.getElementById('op-form-err');
  const shEl = document.getElementById('op-sh-list');
  const woEl = document.getElementById('op-wo-list');
  const foEl = document.getElementById('op-fo-list');
  if (err) err.textContent = '';
  try {
    const [shRes, woRes, foRes] = await Promise.all([
      apiJson('/api/studio/openings/shafts'),
      apiJson('/api/studio/openings/walls'),
      apiJson('/api/studio/openings/floors'),
    ]);
    if (shEl) {
      while (shEl.firstChild) shEl.removeChild(shEl.firstChild);
      const list = Array.isArray(shRes.shaft_openings) ? shRes.shaft_openings : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No shaft openings yet.';
        shEl.appendChild(empty);
      } else {
        for (const sh of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          const vol = Number(sh.volume_m3);
          lbl.textContent = sh.name + ' [' + sh.shaft_kind + '] (' + (Number.isFinite(vol) ? vol.toFixed(1) : '0.0') + ' m3)';
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/openings/shafts/' + encodeURIComponent(String(sh.id)), { method: 'DELETE' });
              await refreshOpeningsToolsLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          shEl.appendChild(row);
        }
      }
    }
    if (woEl) {
      while (woEl.firstChild) woEl.removeChild(woEl.firstChild);
      const list = Array.isArray(woRes.wall_openings) ? woRes.wall_openings : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No wall openings yet.';
        woEl.appendChild(empty);
      } else {
        for (const wo of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          const areaVal = Number(wo.area_m2);
          lbl.textContent = wo.name + ' [' + wo.opening_kind + ', host #' + wo.host_element_id + '] (' + (Number.isFinite(areaVal) ? areaVal.toFixed(2) : '0.00') + ' m2)';
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/openings/walls/' + encodeURIComponent(String(wo.id)), { method: 'DELETE' });
              await refreshOpeningsToolsLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          woEl.appendChild(row);
        }
      }
    }
    if (foEl) {
      while (foEl.firstChild) foEl.removeChild(foEl.firstChild);
      const list = Array.isArray(foRes.floor_openings) ? foRes.floor_openings : [];
      if (list.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'muted';
        empty.textContent = 'No floor openings yet.';
        foEl.appendChild(empty);
      } else {
        for (const fo of list) {
          const row = document.createElement('div');
          row.className = 'row-between';
          const lbl = document.createElement('span');
          const areaVal = Number(fo.area_m2);
          lbl.textContent = fo.name + ' [' + fo.opening_kind + '] (' + (Number.isFinite(areaVal) ? areaVal.toFixed(2) : '0.00') + ' m2)';
          const del = document.createElement('button');
          del.type = 'button';
          del.textContent = 'Delete';
          del.addEventListener('click', async () => {
            try {
              await apiJson('/api/studio/openings/floors/' + encodeURIComponent(String(fo.id)), { method: 'DELETE' });
              await refreshOpeningsToolsLists();
              await refreshAll();
            } catch (e) {
              if (err) err.textContent = e.message;
            }
          });
          row.appendChild(lbl);
          row.appendChild(del);
          foEl.appendChild(row);
        }
      }
    }
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openOpeningsToolsModal() {
  const modal = document.getElementById('openings-tools-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshOpeningsToolsLists();
  const inp = document.getElementById('op-sh-name');
  if (inp) inp.focus();
}

function closeOpeningsToolsModal() {
  const modal = document.getElementById('openings-tools-modal');
  if (!modal) return;
  modal.classList.remove('open');
  const trigger = document.getElementById('btn-openings-tools');
  if (trigger) trigger.focus();
}

async function submitOpAddShaft() {
  const err = document.getElementById('op-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('op-sh-name')?.value || '').trim();
  const shaftKind = (document.getElementById('op-sh-kind')?.value || 'elevator').trim();
  if (!name) {
    if (err) err.textContent = 'Enter a shaft opening name.';
    return;
  }
  try {
    await apiJson('/api/studio/openings/shafts', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        shaft_kind: shaftKind,
        base_level: 'Level 1',
        top_level: 'Roof',
        base_elevation_m: 0,
        top_elevation_m: 12,
        boundary_m: [[0, 0], [3, 0], [3, 2.5], [0, 2.5]],
        locked: false,
      }),
    });
    await refreshOpeningsToolsLists();
    await refreshAll();
    setStatus('Created shaft opening: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitOpAddWall() {
  const err = document.getElementById('op-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('op-wo-name')?.value || '').trim();
  const openingKind = (document.getElementById('op-wo-kind')?.value || 'rectangular').trim();
  if (!name) {
    if (err) err.textContent = 'Enter a wall opening name.';
    return;
  }
  const elems = state.scene && Array.isArray(state.scene.elements) ? state.scene.elements : [];
  const hostId = state.selectedId != null ? state.selectedId : (elems.length > 0 ? elems[0].id : 0);
  if (!hostId) {
    if (err) err.textContent = 'No placed host element available for wall opening.';
    return;
  }
  try {
    await apiJson('/api/studio/openings/walls', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        host_element_id: hostId,
        opening_kind: openingKind,
        width_m: 1.5,
        height_m: 1.2,
        sill_height_m: 0.9,
        offset_along_wall_m: 1.0,
        locked: false,
      }),
    });
    await refreshOpeningsToolsLists();
    await refreshAll();
    setStatus('Created wall opening: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitOpAddFloor() {
  const err = document.getElementById('op-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('op-fo-name')?.value || '').trim();
  const openingKind = (document.getElementById('op-fo-kind')?.value || 'vertical_penetration').trim();
  if (!name) {
    if (err) err.textContent = 'Enter a floor opening name.';
    return;
  }
  try {
    await apiJson('/api/studio/openings/floors', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        level_name: 'Level 2',
        opening_kind: openingKind,
        boundary_m: [[0, 0], [4, 0], [4, 3], [0, 3]],
        locked: false,
      }),
    });
    await refreshOpeningsToolsLists();
    await refreshAll();
    setStatus('Created floor opening: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openFacadeToolsModal() {
  const modal = document.getElementById('facade-tools-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshFacadeToolsLists();
  const inp = document.getElementById('fa-cg-name');
  if (inp) inp.focus();
}

function closeFacadeToolsModal() {
  const modal = document.getElementById('facade-tools-modal');
  if (!modal) return;
  modal.classList.remove('open');
  const trigger = document.getElementById('btn-facade-tools');
  if (trigger) trigger.focus();
}

function resolveFacadeHostId() {
  const elems = state.scene && Array.isArray(state.scene.elements) ? state.scene.elements : [];
  return state.selectedId != null ? state.selectedId : (elems.length > 0 ? elems[0].id : 0);
}

async function refreshFacadeToolsLists() {
  const cgEl = document.getElementById('fa-cg-list');
  const cmEl = document.getElementById('fa-cm-list');
  const wsEl = document.getElementById('fa-ws-list');
  const renderRows = (container, items, fmtText, delPath) => {
    if (!container) return;
    container.replaceChildren();
    if (!items || items.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'muted';
      empty.textContent = 'None yet.';
      container.appendChild(empty);
      return;
    }
    for (const item of items) {
      const row = document.createElement('div');
      row.className = 'list-row';
      const lbl = document.createElement('span');
      lbl.textContent = fmtText(item);
      const del = document.createElement('button');
      del.type = 'button';
      del.textContent = 'Delete';
      del.addEventListener('click', async () => {
        const err = document.getElementById('fa-form-err');
        if (err) err.textContent = '';
        try {
          await apiJson(delPath + '/' + item.id, { method: 'DELETE' });
          await refreshFacadeToolsLists();
          await refreshAll();
        } catch (e) {
          if (err) err.textContent = e.message;
        }
      });
      row.appendChild(lbl);
      row.appendChild(del);
      container.appendChild(row);
    }
  };
  try {
    const [cg, cm, ws] = await Promise.all([
      apiJson('/api/studio/facade/curtain-grids'),
      apiJson('/api/studio/facade/mullions'),
      apiJson('/api/studio/facade/wall-sweeps'),
    ]);
    renderRows(
      cgEl,
      cg.curtain_grids || [],
      g => g.name + ' [' + g.axis + ', host #' + g.host_element_id + '] (' + Number(g.segment_length_m || 0).toFixed(2) + ' m)',
      '/api/studio/facade/curtain-grids'
    );
    renderRows(
      cmEl,
      cm.curtain_mullions || [],
      m => m.name + ' [' + m.profile_kind + ', host #' + m.host_element_id + '] (' + Number(m.volume_m3 || 0).toFixed(4) + ' m3)',
      '/api/studio/facade/mullions'
    );
    renderRows(
      wsEl,
      ws.wall_sweeps || [],
      s => s.name + ' [' + s.sweep_kind + ', host #' + s.host_element_id + '] (' + Number(s.volume_m3 || 0).toFixed(3) + ' m3)',
      '/api/studio/facade/wall-sweeps'
    );
  } catch (e) {
    const err = document.getElementById('fa-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitFaAddCurtainGrid() {
  const err = document.getElementById('fa-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('fa-cg-name')?.value || '').trim();
  const axis = (document.getElementById('fa-cg-axis')?.value || 'vertical').trim();
  if (!name) { if (err) err.textContent = 'Enter a curtain grid name.'; return; }
  const hostId = resolveFacadeHostId();
  if (!hostId) { if (err) err.textContent = 'No placed host element available.'; return; }
  try {
    await apiJson('/api/studio/facade/curtain-grids', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, host_element_id: hostId, axis, offset_m: 1.5, span_start_m: 0.0, span_end_m: 3.6, locked: false }),
    });
    await refreshFacadeToolsLists();
    await refreshAll();
    setStatus('Created curtain grid: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitFaAddMullion() {
  const err = document.getElementById('fa-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('fa-cm-name')?.value || '').trim();
  const profileKind = (document.getElementById('fa-cm-profile')?.value || 'rectangular').trim();
  if (!name) { if (err) err.textContent = 'Enter a mullion name.'; return; }
  const hostId = resolveFacadeHostId();
  if (!hostId) { if (err) err.textContent = 'No placed host element available.'; return; }
  try {
    await apiJson('/api/studio/facade/mullions', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, host_element_id: hostId, profile_kind: profileKind, width_m: 0.05, depth_m: 0.15, length_m: 3.0, locked: false }),
    });
    await refreshFacadeToolsLists();
    await refreshAll();
    setStatus('Created curtain mullion: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitFaAddWallSweep() {
  const err = document.getElementById('fa-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('fa-ws-name')?.value || '').trim();
  const sweepKind = (document.getElementById('fa-ws-kind')?.value || 'sweep').trim();
  if (!name) { if (err) err.textContent = 'Enter a wall sweep or reveal name.'; return; }
  const hostId = resolveFacadeHostId();
  if (!hostId) { if (err) err.textContent = 'No placed host element available.'; return; }
  try {
    await apiJson('/api/studio/facade/wall-sweeps', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, host_element_id: hostId, sweep_kind: sweepKind, orientation: 'horizontal', width_m: 0.15, depth_m: 0.2, length_m: 6.0, locked: false }),
    });
    await refreshFacadeToolsLists();
    await refreshAll();
    setStatus('Created wall ' + sweepKind + ': ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openCirculationToolsModal() {
  const modal = document.getElementById('circulation-tools-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshCirculationToolsLists();
  const inp = document.getElementById('ci-st-name');
  if (inp) inp.focus();
}

function closeCirculationToolsModal() {
  const modal = document.getElementById('circulation-tools-modal');
  if (!modal) return;
  modal.classList.remove('open');
  const trigger = document.getElementById('btn-circulation-tools');
  if (trigger) trigger.focus();
}

async function refreshCirculationToolsLists() {
  const stEl = document.getElementById('ci-st-list');
  const rpEl = document.getElementById('ci-rp-list');
  const rlEl = document.getElementById('ci-rl-list');
  const renderRows = (container, items, fmtText, delPath) => {
    if (!container) return;
    container.replaceChildren();
    if (!items || items.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'muted';
      empty.textContent = 'None yet.';
      container.appendChild(empty);
      return;
    }
    for (const item of items) {
      const row = document.createElement('div');
      row.className = 'list-row';
      const lbl = document.createElement('span');
      lbl.textContent = fmtText(item);
      const del = document.createElement('button');
      del.type = 'button';
      del.textContent = 'Delete';
      del.addEventListener('click', async () => {
        const err = document.getElementById('ci-form-err');
        if (err) err.textContent = '';
        try {
          await apiJson(delPath + '/' + item.id, { method: 'DELETE' });
          await refreshCirculationToolsLists();
          await refreshAll();
        } catch (e) {
          if (err) err.textContent = e.message;
        }
      });
      row.appendChild(lbl);
      row.appendChild(del);
      container.appendChild(row);
    }
  };
  try {
    const [st, rp, rl] = await Promise.all([
      apiJson('/api/studio/circulation/stairs'),
      apiJson('/api/studio/circulation/ramps'),
      apiJson('/api/studio/circulation/railings'),
    ]);
    renderRows(
      stEl,
      st.stairs || [],
      s => s.name + ' [' + s.stair_kind + ', ' + s.riser_count + 'R, IBC:' + (s.code_compliant ? 'OK' : 'WARN') + ']',
      '/api/studio/circulation/stairs'
    );
    renderRows(
      rpEl,
      rp.ramps || [],
      r => r.name + ' [' + r.ramp_kind + ', 1:' + Number(r.slope_ratio || 0).toFixed(1) + ', ADA:' + (r.ada_compliant ? 'OK' : 'WARN') + ']',
      '/api/studio/circulation/ramps'
    );
    renderRows(
      rlEl,
      rl.railings || [],
      r => r.name + ' [' + r.railing_kind + ', ' + r.post_count + ' posts, IBC:' + (r.ibc_guard_compliant ? 'OK' : 'WARN') + ']',
      '/api/studio/circulation/railings'
    );
  } catch (e) {
    const err = document.getElementById('ci-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitCiAddStair() {
  const err = document.getElementById('ci-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('ci-st-name')?.value || '').trim();
  const stairKind = (document.getElementById('ci-st-kind')?.value || 'straight').trim();
  if (!name) { if (err) err.textContent = 'Enter a stair name.'; return; }
  try {
    await apiJson('/api/studio/circulation/stairs', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, stair_kind: stairKind, base_level_m: 0.0, top_level_m: 3.2, run_width_m: 1.2, riser_count: 20, tread_depth_m: 0.28, locked: false }),
    });
    await refreshCirculationToolsLists();
    await refreshAll();
    setStatus('Created stair: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitCiAddRamp() {
  const err = document.getElementById('ci-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('ci-rp-name')?.value || '').trim();
  const rampKind = (document.getElementById('ci-rp-kind')?.value || 'straight').trim();
  if (!name) { if (err) err.textContent = 'Enter a ramp name.'; return; }
  try {
    await apiJson('/api/studio/circulation/ramps', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, ramp_kind: rampKind, base_level_m: 0.0, top_level_m: 0.6, run_length_m: 7.2, width_m: 1.2, locked: false }),
    });
    await refreshCirculationToolsLists();
    await refreshAll();
    setStatus('Created ramp: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitCiAddRailing() {
  const err = document.getElementById('ci-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('ci-rl-name')?.value || '').trim();
  const railingKind = (document.getElementById('ci-rl-kind')?.value || 'guardrail').trim();
  if (!name) { if (err) err.textContent = 'Enter a railing name.'; return; }
  try {
    await apiJson('/api/studio/circulation/railings', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, railing_kind: railingKind, height_m: railingKind === 'handrail' ? 0.9 : 1.1, length_m: 5.0, post_spacing_m: 1.25, locked: false }),
    });
    await refreshCirculationToolsLists();
    await refreshAll();
    setStatus('Created railing: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openEnvelopeToolsModal() {
  const modal = document.getElementById('envelope-tools-modal');
  if (!modal) return;
  const err = document.getElementById('env-form-err');
  if (err) err.textContent = '';
  modal.classList.add('open');
  refreshEnvelopeToolsLists();
}

function closeEnvelopeToolsModal() {
  const modal = document.getElementById('envelope-tools-modal');
  if (!modal) return;
  modal.classList.remove('open');
}

async function refreshEnvelopeToolsLists() {
  const err = document.getElementById('env-form-err');
  try {
    const [clRes, soRes, skRes] = await Promise.all([
      apiJson('/api/studio/envelope/ceilings'),
      apiJson('/api/studio/envelope/soffits'),
      apiJson('/api/studio/envelope/skylights'),
    ]);
    const renderList = (containerId, items, labelFn, deletePrefix) => {
      const box = document.getElementById(containerId);
      if (!box) return;
      box.replaceChildren();
      for (const item of items) {
        const row = document.createElement('div');
        row.className = 'sheet-list-row';
        const span = document.createElement('span');
        span.textContent = labelFn(item);
        const del = document.createElement('button');
        del.type = 'button';
        del.textContent = 'Delete';
        del.addEventListener('click', async () => {
          if (err) err.textContent = '';
          try {
            await apiJson(deletePrefix + '/' + item.id, { method: 'DELETE' });
            await refreshEnvelopeToolsLists();
            await refreshAll();
          } catch (e) {
            if (err) err.textContent = e.message;
          }
        });
        row.appendChild(span);
        row.appendChild(del);
        box.appendChild(row);
      }
    };
    renderList(
      'env-cl-list',
      clRes.ceilings || [],
      c => `#${c.id} ${c.name} (${c.ceiling_kind}, ${c.area_m2.toFixed(1)}m², plenum ${c.plenum_height_m.toFixed(2)}m, IBC ${c.ibc_height_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/envelope/ceilings'
    );
    renderList(
      'env-so-list',
      soRes.soffits || [],
      s => `#${s.id} ${s.name} (${s.accessory_kind}, ${s.length_m.toFixed(1)}m, ${s.flow_rate_l_min.toFixed(0)} L/min, ${s.recommended_downspouts} DS)`,
      '/api/studio/envelope/soffits'
    );
    renderList(
      'env-sk-list',
      skRes.skylights || [],
      k => `#${k.id} ${k.name} (${k.skylight_kind}, ${k.glazed_area_m2.toFixed(2)}m², SFR ${k.sfr_pct.toFixed(1)}%, IECC ${k.iecc_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/envelope/skylights'
    );
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitEnvAddCeiling() {
  const err = document.getElementById('env-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('env-cl-name')?.value || '').trim();
  const ceilingKind = (document.getElementById('env-cl-kind')?.value || 'acoustic_grid_600').trim();
  if (!name) { if (err) err.textContent = 'Enter a ceiling name.'; return; }
  try {
    await apiJson('/api/studio/envelope/ceilings', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, ceiling_kind: ceilingKind, floor_elevation_m: 0.0, ceiling_elevation_m: 2.7, slab_elevation_m: 3.6, width_m: 6.0, length_m: 8.0, nrc_rating: 0.75, locked: false }),
    });
    await refreshEnvelopeToolsLists();
    await refreshAll();
    setStatus('Created ceiling: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitEnvAddSoffit() {
  const err = document.getElementById('env-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('env-so-name')?.value || '').trim();
  const accessoryKind = (document.getElementById('env-so-kind')?.value || 'box_gutter').trim();
  if (!name) { if (err) err.textContent = 'Enter a soffit or gutter name.'; return; }
  try {
    await apiJson('/api/studio/envelope/soffits', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, accessory_kind: accessoryKind, length_m: 18.0, profile_width_m: 0.15, drainage_area_m2: 240.0, rainfall_mm_hr: 100.0, locked: false }),
    });
    await refreshEnvelopeToolsLists();
    await refreshAll();
    setStatus('Created soffit/gutter: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitEnvAddSkylight() {
  const err = document.getElementById('env-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('env-sk-name')?.value || '').trim();
  const skylightKind = (document.getElementById('env-sk-kind')?.value || 'fixed_skylight').trim();
  if (!name) { if (err) err.textContent = 'Enter a skylight or roof hatch name.'; return; }
  try {
    await apiJson('/api/studio/envelope/skylights', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, skylight_kind: skylightKind, width_m: 1.2, length_m: 1.5, room_floor_area_m2: 48.0, u_factor_w_m2k: 2.2, shgc: 0.35, locked: false }),
    });
    await refreshEnvelopeToolsLists();
    await refreshAll();
    setStatus('Created skylight/hatch: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openFoundationsToolsModal() {
  const modal = document.getElementById('foundations-tools-modal');
  if (!modal) return;
  const err = document.getElementById('fnd-form-err');
  if (err) err.textContent = '';
  modal.classList.add('open');
  refreshFoundationsToolsLists();
}

function closeFoundationsToolsModal() {
  const modal = document.getElementById('foundations-tools-modal');
  if (!modal) return;
  modal.classList.remove('open');
}

async function refreshFoundationsToolsLists() {
  const err = document.getElementById('fnd-form-err');
  try {
    const [ftRes, plRes, rwRes] = await Promise.all([
      apiJson('/api/studio/foundations/footings'),
      apiJson('/api/studio/foundations/piles'),
      apiJson('/api/studio/foundations/retaining-walls'),
    ]);
    const renderList = (containerId, items, labelFn, deletePrefix) => {
      const box = document.getElementById(containerId);
      if (!box) return;
      box.replaceChildren();
      for (const item of items) {
        const row = document.createElement('div');
        row.className = 'sheet-list-row';
        const span = document.createElement('span');
        span.textContent = labelFn(item);
        const del = document.createElement('button');
        del.type = 'button';
        del.textContent = 'Delete';
        del.addEventListener('click', async () => {
          if (err) err.textContent = '';
          try {
            await apiJson(deletePrefix + '/' + item.id, { method: 'DELETE' });
            await refreshFoundationsToolsLists();
            await refreshAll();
          } catch (e) {
            if (err) err.textContent = e.message;
          }
        });
        row.appendChild(span);
        row.appendChild(del);
        box.appendChild(row);
      }
    };
    renderList(
      'fnd-ft-list',
      ftRes.footings || [],
      f => `#${f.id} ${f.name} (${f.footing_kind}, ${f.bearing_area_m2.toFixed(1)}m², ${f.applied_bearing_kpa.toFixed(0)}/${f.allowable_bearing_kpa.toFixed(0)} kPa, ACI ${f.aci_bearing_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/foundations/footings'
    );
    renderList(
      'fnd-pl-list',
      plRes.piles || [],
      p => `#${p.id} ${p.name} (${p.pile_kind}, L/D ${p.slenderness_l_over_d.toFixed(1)}, util ${(p.axial_utilization_ratio * 100).toFixed(0)}%, Geo ${p.geo_capacity_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/foundations/piles'
    );
    renderList(
      'fnd-rw-list',
      rwRes.retaining_walls || [],
      w => `#${w.id} ${w.name} (${w.wall_kind}, H ${w.retained_height_m.toFixed(1)}m, FS_OT ${w.fs_overturning.toFixed(2)}, FS_SL ${w.fs_sliding.toFixed(2)}, IBC ${w.ibc_stability_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/foundations/retaining-walls'
    );
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitFndAddFooting() {
  const err = document.getElementById('fnd-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('fnd-ft-name')?.value || '').trim();
  const footingKind = (document.getElementById('fnd-ft-kind')?.value || 'isolated_pad').trim();
  if (!name) { if (err) err.textContent = 'Enter a footing name.'; return; }
  try {
    await apiJson('/api/studio/foundations/footings', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, footing_kind: footingKind, width_m: 2.0, length_m: 2.5, thickness_m: 0.5, factored_load_kn: 750.0, allowable_bearing_kpa: 200.0, locked: false }),
    });
    await refreshFoundationsToolsLists();
    await refreshAll();
    setStatus('Created footing: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitFndAddPile() {
  const err = document.getElementById('fnd-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('fnd-pl-name')?.value || '').trim();
  const pileKind = (document.getElementById('fnd-pl-kind')?.value || 'bored_cast_in_place').trim();
  if (!name) { if (err) err.textContent = 'Enter a pile name.'; return; }
  try {
    await apiJson('/api/studio/foundations/piles', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, pile_kind: pileKind, diameter_m: 0.6, length_m: 12.0, design_load_kn: 800.0, axial_capacity_kn: 1200.0, locked: false }),
    });
    await refreshFoundationsToolsLists();
    await refreshAll();
    setStatus('Created pile: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitFndAddRetainingWall() {
  const err = document.getElementById('fnd-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('fnd-rw-name')?.value || '').trim();
  const wallKind = (document.getElementById('fnd-rw-kind')?.value || 'cantilever_concrete').trim();
  if (!name) { if (err) err.textContent = 'Enter a retaining wall name.'; return; }
  try {
    await apiJson('/api/studio/foundations/retaining-walls', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, wall_kind: wallKind, retained_height_m: 3.0, length_m: 20.0, base_width_m: 2.0, soil_unit_weight_kn_m3: 18.0, friction_angle_deg: 30.0, resisting_moment_knm_per_m: 90.0, sliding_resistance_kn_per_m: 60.0, locked: false }),
    });
    await refreshFoundationsToolsLists();
    await refreshAll();
    setStatus('Created retaining wall: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openFramingToolsModal() {
  const modal = document.getElementById('framing-tools-modal');
  if (!modal) return;
  const err = document.getElementById('frm-form-err');
  if (err) err.textContent = '';
  modal.classList.add('open');
  refreshFramingToolsLists();
}

function closeFramingToolsModal() {
  const modal = document.getElementById('framing-tools-modal');
  if (!modal) return;
  modal.classList.remove('open');
}

async function refreshFramingToolsLists() {
  const err = document.getElementById('frm-form-err');
  try {
    const [bmRes, brRes, trRes] = await Promise.all([
      apiJson('/api/studio/structure/beams'),
      apiJson('/api/studio/structure/bracing'),
      apiJson('/api/studio/structure/trusses'),
    ]);
    const renderList = (containerId, items, labelFn, deletePrefix) => {
      const box = document.getElementById(containerId);
      if (!box) return;
      box.replaceChildren();
      for (const item of items) {
        const row = document.createElement('div');
        row.className = 'sheet-list-row';
        const span = document.createElement('span');
        span.textContent = labelFn(item);
        const del = document.createElement('button');
        del.type = 'button';
        del.textContent = 'Delete';
        del.addEventListener('click', async () => {
          if (err) err.textContent = '';
          try {
            await apiJson(deletePrefix + '/' + item.id, { method: 'DELETE' });
            await refreshFramingToolsLists();
            await refreshAll();
          } catch (e) {
            if (err) err.textContent = e.message;
          }
        });
        row.appendChild(span);
        row.appendChild(del);
        box.appendChild(row);
      }
    };
    renderList(
      'frm-bm-list',
      bmRes.beams || [],
      b => `#${b.id} ${b.name} (${b.beam_kind}, L/d ${b.span_to_depth_ratio.toFixed(1)}, util ${(b.governing_utilization_ratio * 100).toFixed(0)}%, Code ${b.code_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/structure/beams'
    );
    renderList(
      'frm-br-list',
      brRes.bracing || [],
      b => `#${b.id} ${b.name} (${b.bracing_kind}, KL/r ${b.slenderness_kl_over_r.toFixed(0)}, util ${(b.axial_utilization_ratio * 100).toFixed(0)}%, AISC ${b.aisc_buckling_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/structure/bracing'
    );
    renderList(
      'frm-tr-list',
      trRes.trusses || [],
      t => `#${t.id} ${t.name} (${t.truss_kind}, L/d ${t.span_to_depth_ratio.toFixed(1)}, chord ${(t.chord_utilization_ratio * 100).toFixed(0)}%, Truss ${t.truss_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/structure/trusses'
    );
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitFrmAddBeam() {
  const err = document.getElementById('frm-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('frm-bm-name')?.value || '').trim();
  const beamKind = (document.getElementById('frm-bm-kind')?.value || 'wide_flange_steel').trim();
  if (!name) { if (err) err.textContent = 'Enter a beam name.'; return; }
  try {
    await apiJson('/api/studio/structure/beams', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, beam_kind: beamKind, span_m: 8.0, depth_m: 0.45, width_m: 0.2, factored_moment_knm: 180.0, moment_capacity_knm: 260.0, factored_shear_kn: 95.0, shear_capacity_kn: 180.0, locked: false }),
    });
    await refreshFramingToolsLists();
    await refreshAll();
    setStatus('Created beam: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitFrmAddBracing() {
  const err = document.getElementById('frm-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('frm-br-name')?.value || '').trim();
  const bracingKind = (document.getElementById('frm-br-kind')?.value || 'diagonal_x_brace').trim();
  if (!name) { if (err) err.textContent = 'Enter a brace name.'; return; }
  try {
    await apiJson('/api/studio/structure/bracing', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, bracing_kind: bracingKind, unbraced_length_m: 4.5, effective_length_k: 1.0, radius_of_gyration_mm: 55.0, axial_force_kn: 320.0, axial_capacity_kn: 500.0, locked: false }),
    });
    await refreshFramingToolsLists();
    await refreshAll();
    setStatus('Created brace: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitFrmAddTruss() {
  const err = document.getElementById('frm-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('frm-tr-name')?.value || '').trim();
  const trussKind = (document.getElementById('frm-tr-kind')?.value || 'pratt_steel').trim();
  if (!name) { if (err) err.textContent = 'Enter a truss name.'; return; }
  try {
    await apiJson('/api/studio/structure/trusses', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, truss_kind: trussKind, span_m: 18.0, depth_m: 1.5, panel_count: 6, uniform_load_kn_m: 12.0, chord_capacity_kn: 450.0, locked: false }),
    });
    await refreshFramingToolsLists();
    await refreshAll();
    setStatus('Created truss: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openReinforcementToolsModal() {
  const modal = document.getElementById('reinforcement-tools-modal');
  if (!modal) return;
  const err = document.getElementById('rnf-form-err');
  if (err) err.textContent = '';
  modal.classList.add('open');
  refreshReinforcementToolsLists();
}

function closeReinforcementToolsModal() {
  const modal = document.getElementById('reinforcement-tools-modal');
  if (!modal) return;
  modal.classList.remove('open');
}

async function refreshReinforcementToolsLists() {
  const err = document.getElementById('rnf-form-err');
  try {
    const [rbRes, scRes, ptRes] = await Promise.all([
      apiJson('/api/studio/structure/rebar'),
      apiJson('/api/studio/structure/connections'),
      apiJson('/api/studio/structure/tendons'),
    ]);
    const renderList = (containerId, items, labelFn, deletePrefix) => {
      const box = document.getElementById(containerId);
      if (!box) return;
      box.replaceChildren();
      for (const item of items) {
        const row = document.createElement('div');
        row.className = 'sheet-list-row';
        const span = document.createElement('span');
        span.textContent = labelFn(item);
        const del = document.createElement('button');
        del.type = 'button';
        del.textContent = 'Delete';
        del.addEventListener('click', async () => {
          if (err) err.textContent = '';
          try {
            await apiJson(deletePrefix + '/' + item.id, { method: 'DELETE' });
            await refreshReinforcementToolsLists();
            await refreshAll();
          } catch (e) {
            if (err) err.textContent = e.message;
          }
        });
        row.appendChild(span);
        row.appendChild(del);
        box.appendChild(row);
      }
    };
    renderList(
      'rnf-rb-list',
      rbRes.rebar_sets || [],
      r => `#${r.id} ${r.name} (${r.rebar_kind}, rho ${(r.reinforcement_ratio_rho * 100).toFixed(2)}%, ACI ${r.aci_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/structure/rebar'
    );
    renderList(
      'rnf-sc-list',
      scRes.connections || [],
      c => `#${c.id} ${c.name} (${c.connection_kind}, util ${(c.governing_utilization_ratio * 100).toFixed(0)}%, AISC ${c.aisc_connection_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/structure/connections'
    );
    renderList(
      'rnf-pt-list',
      ptRes.tendons || [],
      t => `#${t.id} ${t.name} (${t.tendon_kind}, bal ${(t.balanced_load_ratio * 100).toFixed(0)}%, PT ${t.pt_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/structure/tendons'
    );
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitRnfAddRebar() {
  const err = document.getElementById('rnf-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('rnf-rb-name')?.value || '').trim();
  const rebarKind = (document.getElementById('rnf-rb-kind')?.value || 'flexural_main').trim();
  if (!name) { if (err) err.textContent = 'Enter a rebar set name.'; return; }
  try {
    await apiJson('/api/studio/structure/rebar', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, rebar_kind: rebarKind, bar_diameter_mm: 25.0, bar_count: 4, section_width_mm: 400.0, effective_depth_mm: 500.0, clear_cover_mm: 40.0, bar_spacing_mm: 100.0, locked: false }),
    });
    await refreshReinforcementToolsLists();
    await refreshAll();
    setStatus('Created rebar set: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitRnfAddConnection() {
  const err = document.getElementById('rnf-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('rnf-sc-name')?.value || '').trim();
  const connectionKind = (document.getElementById('rnf-sc-kind')?.value || 'baseplate_anchor').trim();
  if (!name) { if (err) err.textContent = 'Enter a connection name.'; return; }
  try {
    await apiJson('/api/studio/structure/connections', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, connection_kind: connectionKind, bolt_count: 4, bolt_shear_demand_kn: 200.0, bolt_shear_capacity_kn: 100.0, weld_demand_kn: 250.0, weld_capacity_kn: 400.0, plate_bearing_stress_mpa: 12.0, allowable_bearing_mpa: 20.0, locked: false }),
    });
    await refreshReinforcementToolsLists();
    await refreshAll();
    setStatus('Created steel connection: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitRnfAddTendon() {
  const err = document.getElementById('rnf-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('rnf-pt-name')?.value || '').trim();
  const tendonKind = (document.getElementById('rnf-pt-kind')?.value || 'unbonded_monostrand').trim();
  if (!name) { if (err) err.textContent = 'Enter a tendon name.'; return; }
  try {
    await apiJson('/api/studio/structure/tendons', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, tendon_kind: tendonKind, jacking_force_kn: 200.0, prestress_loss_pct: 15.0, span_m: 10.0, sag_eccentricity_m: 0.12, section_depth_m: 0.30, dead_load_kn_m: 2.0, locked: false }),
    });
    await refreshReinforcementToolsLists();
    await refreshAll();
    setStatus('Created PT tendon: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function openMepHvacToolsModal() {
  const modal = document.getElementById('mep-hvac-tools-modal');
  if (!modal) return;
  const err = document.getElementById('hvac-form-err');
  if (err) err.textContent = '';
  modal.classList.add('open');
  await refreshMepHvacToolsLists();
}

function closeMepHvacToolsModal() {
  const modal = document.getElementById('mep-hvac-tools-modal');
  if (modal) modal.classList.remove('open');
}

function renderMepHvacList(containerId, items, formatter, deleteUrlPrefix) {
  const el = document.getElementById(containerId);
  if (!el) return;
  el.replaceChildren();
  if (!Array.isArray(items) || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None yet.';
    el.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const lbl = document.createElement('span');
    lbl.textContent = formatter(item);
    row.appendChild(lbl);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      try {
        await apiJson(deleteUrlPrefix + '/' + item.id, { method: 'DELETE' });
        await refreshMepHvacToolsLists();
        await refreshAll();
      } catch (e) {
        const err = document.getElementById('hvac-form-err');
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    el.appendChild(row);
  }
}

async function refreshMepHvacToolsLists() {
  try {
    const [dtRes, atRes, meRes] = await Promise.all([
      apiJson('/api/studio/mep/ducts'),
      apiJson('/api/studio/mep/air-terminals'),
      apiJson('/api/studio/mep/equipment'),
    ]);
    renderMepHvacList(
      'hvac-dt-list',
      dtRes.ducts || [],
      d => '#' + d.id + ' ' + d.name + ' (' + d.duct_kind + ', V=' + Number(d.velocity_m_s).toFixed(2) + ' m/s, ' + (d.ashrae_duct_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/mep/ducts'
    );
    renderMepHvacList(
      'hvac-at-list',
      atRes.air_terminals || [],
      t => '#' + t.id + ' ' + t.name + ' (' + t.terminal_kind + ', NC=' + Number(t.nc_rating).toFixed(0) + ', ' + (t.terminal_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/mep/air-terminals'
    );
    renderMepHvacList(
      'hvac-me-list',
      meRes.equipment || [],
      e => '#' + e.id + ' ' + e.name + ' (' + e.equipment_kind + ', COP=' + Number(e.cop).toFixed(2) + ', ' + (e.equipment_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/mep/equipment'
    );
  } catch (e) {
    const err = document.getElementById('hvac-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitHvacAddDuct() {
  const err = document.getElementById('hvac-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('hvac-dt-name')?.value || '').trim();
  const ductKind = document.getElementById('hvac-dt-kind')?.value || 'supply_main';
  try {
    await apiJson('/api/studio/mep/ducts', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, duct_kind: ductKind, width_mm: 600.0, height_mm: 400.0, length_m: 18.0, airflow_l_s: 1200.0, locked: false }),
    });
    await refreshMepHvacToolsLists();
    await refreshAll();
    setStatus('Created MEP duct run: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitHvacAddTerminal() {
  const err = document.getElementById('hvac-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('hvac-at-name')?.value || '').trim();
  const terminalKind = document.getElementById('hvac-at-kind')?.value || 'supply_diffuser';
  try {
    await apiJson('/api/studio/mep/air-terminals', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, terminal_kind: terminalKind, airflow_cfm: 300.0, face_area_ft2: 1.0, throw_m: 3.0, characteristic_length_m: 4.0, nc_rating: 26.0, locked: false }),
    });
    await refreshMepHvacToolsLists();
    await refreshAll();
    setStatus('Created MEP air terminal: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitHvacAddEquipment() {
  const err = document.getElementById('hvac-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('hvac-me-name')?.value || '').trim();
  const equipmentKind = document.getElementById('hvac-me-kind')?.value || 'ahu';
  try {
    await apiJson('/api/studio/mep/equipment', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, equipment_kind: equipmentKind, cooling_capacity_kw: 120.0, heating_capacity_kw: 80.0, electrical_input_kw: 30.0, design_airflow_l_s: 4000.0, connected_airflow_l_s: 3900.0, external_static_pressure_pa: 500.0, system_pressure_drop_pa: 420.0, locked: false }),
    });
    await refreshMepHvacToolsLists();
    await refreshAll();
    setStatus('Created MEP mechanical equipment: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function openMepPlumbingToolsModal() {
  const modal = document.getElementById('mep-plumbing-tools-modal');
  if (!modal) return;
  const err = document.getElementById('plumb-form-err');
  if (err) err.textContent = '';
  modal.classList.add('open');
  await refreshMepPlumbingToolsLists();
}

function closeMepPlumbingToolsModal() {
  const modal = document.getElementById('mep-plumbing-tools-modal');
  if (modal) modal.classList.remove('open');
}

function renderMepPlumbingList(containerId, items, formatter, deleteUrlPrefix) {
  const el = document.getElementById(containerId);
  if (!el) return;
  el.replaceChildren();
  if (!Array.isArray(items) || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None yet.';
    el.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const lbl = document.createElement('span');
    lbl.textContent = formatter(item);
    row.appendChild(lbl);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      try {
        await apiJson(deleteUrlPrefix + '/' + item.id, { method: 'DELETE' });
        await refreshMepPlumbingToolsLists();
        await refreshAll();
      } catch (e) {
        const err = document.getElementById('plumb-form-err');
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    el.appendChild(row);
  }
}

async function refreshMepPlumbingToolsLists() {
  try {
    const [ppRes, pfRes, fsRes] = await Promise.all([
      apiJson('/api/studio/mep/pipes'),
      apiJson('/api/studio/mep/plumbing-fixtures'),
      apiJson('/api/studio/mep/fire-sprinklers'),
    ]);
    renderMepPlumbingList(
      'plumb-pp-list',
      ppRes.pipes || [],
      p => '#' + p.id + ' ' + p.name + ' (' + p.pipe_kind + ', V=' + Number(p.velocity_m_s).toFixed(2) + ' m/s, ' + (p.pipe_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/mep/pipes'
    );
    renderMepPlumbingList(
      'plumb-pf-list',
      pfRes.plumbing_fixtures || [],
      f => '#' + f.id + ' ' + f.name + ' (' + f.fixture_kind + ', WSFU=' + Number(f.wsfu).toFixed(1) + ', ' + (f.fixture_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/mep/plumbing-fixtures'
    );
    renderMepPlumbingList(
      'plumb-fs-list',
      fsRes.fire_sprinklers || [],
      s => '#' + s.id + ' ' + s.name + ' (' + s.hazard_class + ', Q=' + Number(s.discharge_l_min).toFixed(1) + ' L/min, ' + (s.nfpa13_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/mep/fire-sprinklers'
    );
  } catch (e) {
    const err = document.getElementById('plumb-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitPlumbAddPipe() {
  const err = document.getElementById('plumb-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('plumb-pp-name')?.value || '').trim();
  const pipeKind = document.getElementById('plumb-pp-kind')?.value || 'domestic_cold_water';
  const slopePct = (pipeKind === 'sanitary_drain' || pipeKind === 'storm_drain') ? 2.0 : 0.0;
  try {
    await apiJson('/api/studio/mep/pipes', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        pipe_kind: pipeKind,
        diameter_mm: 50.0,
        length_m: 20.0,
        flow_l_s: 2.0,
        roughness_mm: 0.0015,
        hazen_williams_c: 130.0,
        slope_pct: slopePct,
        operating_pressure_kpa: 400.0,
        rated_pressure_kpa: 1000.0,
        locked: false,
      }),
    });
    await refreshMepPlumbingToolsLists();
    await refreshAll();
    setStatus('Created MEP pipe run: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitPlumbAddFixture() {
  const err = document.getElementById('plumb-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('plumb-pf-name')?.value || '').trim();
  const fixtureKind = document.getElementById('plumb-pf-kind')?.value || 'water_closet';
  try {
    await apiJson('/api/studio/mep/plumbing-fixtures', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        fixture_kind: fixtureKind,
        wsfu: fixtureKind === 'floor_drain' ? 0.0 : 2.5,
        dfu: 3.0,
        trap_diameter_mm: 75.0,
        vent_diameter_mm: 50.0,
        vent_distance_m: 1.8,
        locked: false,
      }),
    });
    await refreshMepPlumbingToolsLists();
    await refreshAll();
    setStatus('Created MEP plumbing fixture: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitPlumbAddSprinkler() {
  const err = document.getElementById('plumb-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('plumb-fs-name')?.value || '').trim();
  const hazardClass = document.getElementById('plumb-fs-hazard')?.value || 'light';
  try {
    await apiJson('/api/studio/mep/fire-sprinklers', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        hazard_class: hazardClass,
        k_factor_metric: 80.6,
        residual_pressure_bar: 1.0,
        coverage_area_m2: 18.0,
        design_area_m2: 140.0,
        locked: false,
      }),
    });
    await refreshMepPlumbingToolsLists();
    await refreshAll();
    setStatus('Created MEP fire sprinkler: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function openMepElectricalToolsModal() {
  const modal = document.getElementById('mep-electrical-tools-modal');
  if (!modal) return;
  const err = document.getElementById('elec-form-err');
  if (err) err.textContent = '';
  modal.classList.add('open');
  await refreshMepElectricalToolsLists();
}

function closeMepElectricalToolsModal() {
  const modal = document.getElementById('mep-electrical-tools-modal');
  if (modal) modal.classList.remove('open');
}

function renderMepElectricalList(containerId, items, formatter, deleteUrlPrefix) {
  const el = document.getElementById(containerId);
  if (!el) return;
  el.replaceChildren();
  if (!Array.isArray(items) || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None yet.';
    el.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const lbl = document.createElement('span');
    lbl.textContent = formatter(item);
    row.appendChild(lbl);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      try {
        await apiJson(deleteUrlPrefix + '/' + item.id, { method: 'DELETE' });
        await refreshMepElectricalToolsLists();
        await refreshAll();
      } catch (e) {
        const err = document.getElementById('elec-form-err');
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    el.appendChild(row);
  }
}

async function refreshMepElectricalToolsLists() {
  try {
    const [epRes, ltRes, ctRes] = await Promise.all([
      apiJson('/api/studio/mep/panels'),
      apiJson('/api/studio/mep/lighting'),
      apiJson('/api/studio/mep/conduits'),
    ]);
    renderMepElectricalList(
      'elec-ep-list',
      epRes.panels || [],
      p => '#' + p.id + ' ' + p.name + ' (' + p.occupancy_kind + ', ' + Number(p.demand_load_kva).toFixed(1) + ' kVA, ' + (p.panel_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/mep/panels'
    );
    renderMepElectricalList(
      'elec-lt-list',
      ltRes.lighting_circuits || [],
      l => '#' + l.id + ' ' + l.name + ' (' + l.space_type + ', ' + Number(l.average_illuminance_lux).toFixed(0) + ' lux, ' + Number(l.lpd_w_m2).toFixed(2) + ' W/m2, ' + (l.lighting_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/mep/lighting'
    );
    renderMepElectricalList(
      'elec-ct-list',
      ctRes.conduits || [],
      c => '#' + c.id + ' ' + c.name + ' (' + c.raceway_kind + ', fill=' + Number(c.fill_ratio_pct).toFixed(1) + '%, Vd=' + Number(c.voltage_drop_pct).toFixed(2) + '%, ' + (c.conduit_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/mep/conduits'
    );
  } catch (e) {
    const err = document.getElementById('elec-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitElecAddPanel() {
  const err = document.getElementById('elec-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('elec-ep-name')?.value || '').trim();
  const occupancyKind = document.getElementById('elec-ep-occupancy')?.value || 'office';
  try {
    await apiJson('/api/studio/mep/panels', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        system_voltage_v: 208.0,
        phases: 3,
        main_breaker_a: 225.0,
        aic_rating_ka: 22.0,
        available_fault_ka: 12.0,
        phase_a_kva: 15.0,
        phase_b_kva: 15.0,
        phase_c_kva: 15.0,
        occupancy_kind: occupancyKind,
        locked: false,
      }),
    });
    await refreshMepElectricalToolsLists();
    await refreshAll();
    setStatus('Created MEP panelboard: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitElecAddLighting() {
  const err = document.getElementById('elec-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('elec-lt-name')?.value || '').trim();
  const spaceType = document.getElementById('elec-lt-space')?.value || 'office';
  try {
    await apiJson('/api/studio/mep/lighting', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        space_type: spaceType,
        fixture_count: 16,
        lumens_per_fixture: 4200.0,
        watts_per_fixture: 30.0,
        room_area_m2: 100.0,
        coefficient_of_utilization: 0.72,
        light_loss_factor: 0.80,
        circuit_voltage_v: 277.0,
        circuit_breaker_a: 20.0,
        locked: false,
      }),
    });
    await refreshMepElectricalToolsLists();
    await refreshAll();
    setStatus('Created MEP lighting circuit: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitElecAddConduit() {
  const err = document.getElementById('elec-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('elec-ct-name')?.value || '').trim();
  const racewayKind = document.getElementById('elec-ct-raceway')?.value || 'emt';
  try {
    await apiJson('/api/studio/mep/conduits', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        raceway_kind: racewayKind,
        circuit_role: 'feeder',
        conductor_material: 'copper',
        phases: 3,
        system_voltage_v: 480.0,
        load_current_a: 100.0,
        conductor_ampacity_a: 150.0,
        length_m: 40.0,
        conductor_count: 4,
        conductor_area_mm2: 53.5,
        conductor_outer_area_mm2: 85.0,
        raceway_inner_area_mm2: 1316.0,
        power_factor: 0.90,
        locked: false,
      }),
    });
    await refreshMepElectricalToolsLists();
    await refreshAll();
    setStatus('Created MEP conduit/tray: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function openMepCoordinationToolsModal() {
  const modal = document.getElementById('mep-coordination-tools-modal');
  if (!modal) return;
  const err = document.getElementById('coord-form-err');
  if (err) err.textContent = '';
  modal.classList.add('open');
  await refreshMepCoordinationToolsLists();
}

function closeMepCoordinationToolsModal() {
  const modal = document.getElementById('mep-coordination-tools-modal');
  if (modal) modal.classList.remove('open');
}

function renderMepCoordinationList(containerId, items, formatter, deleteUrlPrefix) {
  const el = document.getElementById(containerId);
  if (!el) return;
  el.replaceChildren();
  if (!Array.isArray(items) || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None yet.';
    el.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const lbl = document.createElement('span');
    lbl.textContent = formatter(item);
    row.appendChild(lbl);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      try {
        await apiJson(deleteUrlPrefix + '/' + item.id, { method: 'DELETE' });
        await refreshMepCoordinationToolsLists();
        await refreshAll();
      } catch (e) {
        const err = document.getElementById('coord-form-err');
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    el.appendChild(row);
  }
}

async function refreshMepCoordinationToolsLists() {
  try {
    const [hsRes, inRes, bmRes] = await Promise.all([
      apiJson('/api/studio/mep/supports'),
      apiJson('/api/studio/mep/insulation'),
      apiJson('/api/studio/mep/bms'),
    ]);
    renderMepCoordinationList(
      'coord-hs-list',
      hsRes.supports || [],
      s => '#' + s.id + ' ' + s.name + ' (' + s.service_kind + ', SDC ' + s.seismic_design_category + ', Fp=' + Number(s.seismic_force_fp_kn).toFixed(2) + ' kN, ' + (s.support_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/mep/supports'
    );
    renderMepCoordinationList(
      'coord-in-list',
      inRes.insulation || [],
      i => '#' + i.id + ' ' + i.name + ' (' + i.application_kind + ', R=' + Number(i.r_value_si_m2k_w).toFixed(2) + ', IL=' + Number(i.insertion_loss_db).toFixed(1) + ' dB, ' + (i.insulation_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/mep/insulation'
    );
    renderMepCoordinationList(
      'coord-bm-list',
      bmRes.bms_controls || [],
      b => '#' + b.id + ' ' + b.name + ' (' + b.sequence_kind + ', ' + b.bacnet_object_type + ':' + b.bacnet_device_instance + ', ' + (b.bms_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/mep/bms'
    );
  } catch (e) {
    const err = document.getElementById('coord-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitCoordAddSupport() {
  const err = document.getElementById('coord-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('coord-hs-name')?.value || '').trim();
  const serviceKind = document.getElementById('coord-hs-service')?.value || 'fire_sprinkler';
  try {
    await apiJson('/api/studio/mep/supports', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        service_kind: serviceKind,
        nominal_size_mm: 100.0,
        hanger_spacing_m: 3.0,
        seismic_design_category: 'D',
        lateral_brace_spacing_m: 10.0,
        longitudinal_brace_spacing_m: 20.0,
        operating_weight_kg_per_m: 25.0,
        rod_diameter_mm: 12.0,
        sds_g: 0.9,
        importance_factor_ip: 1.5,
        height_ratio_z_over_h: 0.5,
        locked: false,
      }),
    });
    await refreshMepCoordinationToolsLists();
    await refreshAll();
    setStatus('Created MEP support: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitCoordAddInsulation() {
  const err = document.getElementById('coord-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('coord-in-name')?.value || '').trim();
  const applicationKind = document.getElementById('coord-in-app')?.value || 'chilled_water_pipe';
  try {
    await apiJson('/api/studio/mep/insulation', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        application_kind: applicationKind,
        material_kind: 'elastomeric_foam',
        thickness_mm: 80.0,
        thermal_conductivity_w_mk: 0.036,
        fluid_temp_c: 6.0,
        ambient_temp_c: 26.0,
        ambient_rh_pct: 60.0,
        surface_film_r_m2k_w: 0.12,
        acoustic_liner_length_m: 3.0,
        acoustic_nrc: 0.70,
        duct_perimeter_over_area_m_inv: 10.0,
        target_insertion_loss_db: 10.0,
        locked: false,
      }),
    });
    await refreshMepCoordinationToolsLists();
    await refreshAll();
    setStatus('Created MEP insulation: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitCoordAddBms() {
  const err = document.getElementById('coord-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('coord-bm-name')?.value || '').trim();
  const sequenceKind = document.getElementById('coord-bm-seq')?.value || 'ahu_sat_reset';
  try {
    await apiJson('/api/studio/mep/bms', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        sequence_kind: sequenceKind,
        bacnet_device_instance: 10101,
        bacnet_object_type: 'AV',
        point_count: 32,
        controller_point_capacity: 64,
        polling_interval_sec: 5.0,
        cooling_setpoint_c: 24.0,
        heating_setpoint_c: 20.5,
        trim_respond_max_requests: 4,
        has_freeze_stat_interlock: true,
        has_smoke_shutdown_interlock: true,
        has_high_static_interlock: true,
        has_flow_proving_interlock: true,
        locked: false,
      }),
    });
    await refreshMepCoordinationToolsLists();
    await refreshAll();
    setStatus('Created BMS control: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function openSiteCivilToolsModal() {
  const modal = document.getElementById('site-civil-tools-modal');
  if (!modal) return;
  const err = document.getElementById('site-form-err');
  if (err) err.textContent = '';
  modal.classList.add('open');
  await refreshSiteCivilToolsLists();
}

function closeSiteCivilToolsModal() {
  const modal = document.getElementById('site-civil-tools-modal');
  if (modal) modal.classList.remove('open');
}

function renderSiteCivilList(containerId, items, formatter, deleteUrlPrefix) {
  const el = document.getElementById(containerId);
  if (!el) return;
  el.replaceChildren();
  if (!Array.isArray(items) || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None yet.';
    el.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const lbl = document.createElement('span');
    lbl.textContent = formatter(item);
    row.appendChild(lbl);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      try {
        await apiJson(deleteUrlPrefix + '/' + item.id, { method: 'DELETE' });
        await refreshSiteCivilToolsLists();
        await refreshAll();
      } catch (e) {
        const err = document.getElementById('site-form-err');
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    el.appendChild(row);
  }
}

async function refreshSiteCivilToolsLists() {
  try {
    const [sgRes, swRes, pkRes] = await Promise.all([
      apiJson('/api/studio/site/grading'),
      apiJson('/api/studio/site/stormwater'),
      apiJson('/api/studio/site/parking'),
    ]);
    renderSiteCivilList(
      'site-sg-list',
      sgRes.gradings || [],
      g => '#' + g.id + ' ' + g.name + ' (' + g.grading_kind + ', net ' + Number(g.net_earthwork_m3).toFixed(1) + ' m3, ' + Number(g.slope_pct).toFixed(1) + '%, ' + (g.code_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/site/grading'
    );
    renderSiteCivilList(
      'site-sw-list',
      swRes.stormwater || [],
      s => '#' + s.id + ' ' + s.name + ' (' + s.conveyance_kind + ', Q=' + Number(s.peak_runoff_m3_s).toFixed(2) + '/' + Number(s.capacity_m3_s).toFixed(2) + ' m3/s, ' + (s.code_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/site/stormwater'
    );
    renderSiteCivilList(
      'site-pk-list',
      pkRes.parking || [],
      p => '#' + p.id + ' ' + p.name + ' (' + p.facility_kind + ', ADA ' + p.accessible_spaces_provided + '/' + p.min_accessible_spaces + ', van ' + p.van_accessible_spaces_provided + '/' + p.min_van_spaces + ', ' + (p.code_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/site/parking'
    );
  } catch (e) {
    const err = document.getElementById('site-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitSiteAddGrading() {
  const err = document.getElementById('site-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('site-sg-name')?.value || '').trim();
  const gradingKind = document.getElementById('site-sg-kind')?.value || 'building_pad';
  try {
    await apiJson('/api/studio/site/grading', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        grading_kind: gradingKind,
        area_m2: 2400.0,
        existing_elev_m: 100.0,
        proposed_elev_m: 100.6,
        cut_volume_m3: 1200.0,
        fill_volume_m3: 1000.0,
        shrinkage_factor: 1.15,
        slope_pct: 2.5,
        soil_class: 'stiff_clay',
        locked: false,
      }),
    });
    await refreshSiteCivilToolsLists();
    await refreshAll();
    setStatus('Created site grading: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitSiteAddStormwater() {
  const err = document.getElementById('site-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('site-sw-name')?.value || '').trim();
  const conveyanceKind = document.getElementById('site-sw-kind')?.value || 'circular_pipe';
  try {
    await apiJson('/api/studio/site/stormwater', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        conveyance_kind: conveyanceKind,
        catchment_area_ha: 2.0,
        runoff_coeff_c: 0.75,
        rainfall_intensity_mm_hr: 72.0,
        manning_n: 0.013,
        channel_slope_m_m: 0.01,
        pipe_diameter_mm: conveyanceKind === 'circular_pipe' ? 600.0 : 0.0,
        channel_bottom_width_m: conveyanceKind === 'trapezoidal_channel' ? 1.2 : 0.0,
        channel_depth_m: conveyanceKind === 'trapezoidal_channel' ? 0.5 : 0.0,
        channel_side_slope_z: conveyanceKind === 'trapezoidal_channel' ? 3.0 : 0.0,
        storm_duration_min: 30.0,
        detention_provided_m3: conveyanceKind === 'detention_basin' ? 400.0 : 0.0,
        pre_dev_runoff_m3_s: 0.10,
        locked: false,
      }),
    });
    await refreshSiteCivilToolsLists();
    await refreshAll();
    setStatus('Created stormwater element: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitSiteAddParking() {
  const err = document.getElementById('site-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('site-pk-name')?.value || '').trim();
  const facilityKind = document.getElementById('site-pk-kind')?.value || 'surface_lot';
  try {
    await apiJson('/api/studio/site/parking', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        facility_kind: facilityKind,
        total_spaces: 250,
        accessible_spaces_provided: facilityKind === 'hospital_outpatient' ? 25 : 8,
        van_accessible_spaces_provided: facilityKind === 'hospital_outpatient' ? 5 : 2,
        stall_width_m: 2.75,
        drive_aisle_width_m: 7.35,
        parking_angle_deg: 90.0,
        accessible_route_slope_pct: 4.2,
        cross_slope_pct: 1.8,
        is_ramp: false,
        locked: false,
      }),
    });
    await refreshSiteCivilToolsLists();
    await refreshAll();
    setStatus('Created parking facility: ' + name);
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function openConstructionToolsModal() {
  const modal = document.getElementById('construction-tools-modal');
  if (!modal) return;
  const err = document.getElementById('const-form-err');
  if (err) err.textContent = '';
  modal.classList.add('open');
  await refreshConstructionToolsLists();
}

function closeConstructionToolsModal() {
  const modal = document.getElementById('construction-tools-modal');
  if (modal) modal.classList.remove('open');
}

function renderConstructionList(containerId, items, formatter, deleteUrlPrefix) {
  const el = document.getElementById(containerId);
  if (!el) return;
  el.replaceChildren();
  if (!Array.isArray(items) || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None yet.';
    el.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const lbl = document.createElement('span');
    lbl.textContent = formatter(item);
    row.appendChild(lbl);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      try {
        await apiJson(deleteUrlPrefix + '/' + item.id, { method: 'DELETE' });
        await refreshConstructionToolsLists();
        await refreshAll();
      } catch (e) {
        const err = document.getElementById('const-form-err');
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    el.appendChild(row);
  }
}

async function refreshConstructionToolsLists() {
  try {
    const [tcRes, sfRes, slRes] = await Promise.all([
      apiJson('/api/studio/construction/cranes'),
      apiJson('/api/studio/construction/shoring'),
      apiJson('/api/studio/construction/logistics'),
    ]);
    renderConstructionList(
      'const-tc-list',
      tcRes.cranes || [],
      c => '#' + c.id + ' ' + c.name + ' (' + c.crane_type + ', tip ' + Number(c.tip_capacity_t).toFixed(1) + ' t, util ' + Number(c.pick_utilization_pct).toFixed(0) + '%, ' + (c.code_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/construction/cranes'
    );
    renderConstructionList(
      'const-sf-list',
      sfRes.shoring_systems || [],
      f => '#' + f.id + ' ' + f.name + ' (' + f.system_type + ', SF ' + Number(f.safety_factor).toFixed(2) + '/' + Number(f.required_safety_factor).toFixed(1) + ', ' + (f.code_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/construction/shoring'
    );
    renderConstructionList(
      'const-sl-list',
      slRes.logistics_zones || [],
      z => '#' + z.id + ' ' + z.name + ' (' + z.zone_type + ', W=' + Number(z.road_width_m).toFixed(1) + ' m, ' + (z.code_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/construction/logistics'
    );
  } catch (e) {
    const err = document.getElementById('const-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitConstAddCrane() {
  const err = document.getElementById('const-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('const-tc-name')?.value || '').trim();
  const craneType = document.getElementById('const-tc-type')?.value || 'hammerhead';
  try {
    await apiJson('/api/studio/construction/cranes', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        crane_type: craneType,
        jib_radius_m: 50.0,
        rated_load_moment_tm: 250.0,
        max_capacity_t: 12.0,
        design_pick_t: 4.5,
        design_pick_radius_m: 40.0,
        hook_height_m: 65.0,
        freestanding_height_m: 50.0,
        tie_in_count: 2,
        swing_clearance_m: 3.5,
        in_service_wind_ms: 14.0,
        foundation_bearing_kpa: 180.0,
        allowable_bearing_kpa: 220.0,
        locked: false,
      }),
    });
    await refreshConstructionToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitConstAddShoring() {
  const err = document.getElementById('const-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('const-sf-name')?.value || '').trim();
  const systemType = document.getElementById('const-sf-type')?.value || 'wall_formwork';
  const payload =
    systemType === 'supported_scaffold'
      ? { name, system_type: systemType, duty_class: 'medium', applied_load_kpa: 2.2, ultimate_capacity_kpa: 10.0, locked: false }
      : systemType === 'slab_shoring_reshoring'
      ? { name, system_type: systemType, applied_load_kpa: 10.0, ultimate_capacity_kpa: 30.0, reshoring_levels: 2, min_reshoring_levels: 2, locked: false }
      : { name, system_type: systemType, applied_load_kpa: 0.0, ultimate_capacity_kpa: 110.0, pour_height_m: 3.6, pour_rate_m_hr: 1.8, concrete_temp_c: 20.0, unit_weight_kn_m3: 24.0, c_w: 1.0, c_c: 1.0, locked: false };
  try {
    await apiJson('/api/studio/construction/shoring', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    await refreshConstructionToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitConstAddLogistics() {
  const err = document.getElementById('const-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('const-sl-name')?.value || '').trim();
  const zoneType = document.getElementById('const-sl-type')?.value || 'haul_road_two_way';
  try {
    await apiJson('/api/studio/construction/logistics', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        zone_type: zoneType,
        road_width_m: 8.0,
        turning_radius_m: 14.0,
        road_grade_pct: 6.0,
        laydown_area_m2: 600.0,
        laydown_load_kpa: 110.0,
        allowable_bearing_kpa: 150.0,
        peak_trucks_per_hr: 8.0,
        gate_capacity_trucks_hr: 12.0,
        locked: false,
      }),
    });
    await refreshConstructionToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openFmToolsModal() {
  const modal = document.getElementById('fm-tools-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshFmToolsLists();
}

function closeFmToolsModal() {
  const modal = document.getElementById('fm-tools-modal');
  if (modal) modal.classList.remove('open');
}

function renderFmList(containerId, items, formatLabel, deletePrefix) {
  const host = document.getElementById(containerId);
  if (!host) return;
  host.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    host.appendChild(empty);
    return;
  }
  items.forEach(item => {
    const row = document.createElement('div');
    row.className = 'list-row';
    const span = document.createElement('span');
    span.textContent = formatLabel(item);
    row.appendChild(span);
    const del = document.createElement('button');
    del.type = 'button';
    del.textContent = 'Delete';
    del.addEventListener('click', async () => {
      const err = document.getElementById('fm-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(deletePrefix + '/' + item.id, { method: 'DELETE' });
        await refreshFmToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(del);
    host.appendChild(row);
  });
}

async function refreshFmToolsLists() {
  try {
    const [cxRes, omRes, pmRes] = await Promise.all([
      apiJson('/api/studio/fm/commissioning'),
      apiJson('/api/studio/fm/cobie-handover'),
      apiJson('/api/studio/fm/preventive-maintenance'),
    ]);
    renderFmList(
      'fm-cx-list',
      cxRes.commissioning_tests || [],
      c => '#' + c.id + ' ' + c.name + ' (' + c.equipment_tag + ', ' + c.test_status.toUpperCase() + ')',
      '/api/studio/fm/commissioning'
    );
    renderFmList(
      'fm-om-list',
      omRes.cobie_handover_records || [],
      r => '#' + r.id + ' ' + r.name + ' (' + Number(r.overall_completeness_pct).toFixed(0) + '%, ' + (r.handover_ready ? 'READY' : 'GAPS') + ')',
      '/api/studio/fm/cobie-handover'
    );
    renderFmList(
      'fm-pm-list',
      pmRes.preventive_maintenance_plans || [],
      p => '#' + p.id + ' ' + p.name + ' (RUL=' + Number(p.remaining_useful_life_yr).toFixed(1) + ' yr, ' + (p.code_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/fm/preventive-maintenance'
    );
  } catch (e) {
    const err = document.getElementById('fm-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitFmAddCx() {
  const err = document.getElementById('fm-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('fm-cx-name')?.value || '').trim();
  const discipline = document.getElementById('fm-cx-discipline')?.value || 'hvac';
  try {
    await apiJson('/api/studio/fm/commissioning', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        system_discipline: discipline,
        test_stage: 'functional_performance',
        equipment_tag: 'AHU-01',
        test_parameter: 'Supply Air Temp (C)',
        setpoint_value: 13.0,
        measured_value: 13.3,
        tolerance_abs: 0.5,
        stabilization_min: 20.0,
        min_stabilization_min: 15.0,
        open_deficiencies: 0,
        critical_deficiencies: 0,
        witnessed_by_cxa: true,
        locked: false,
      }),
    });
    await refreshFmToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitFmAddOm() {
  const err = document.getElementById('fm-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('fm-om-name')?.value || '').trim();
  const category = document.getElementById('fm-om-category')?.value || 'hvac_equipment';
  try {
    await apiJson('/api/studio/fm/cobie-handover', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        asset_category: category,
        cobie_space: 'MER-Roof-01',
        cobie_type_name: 'AHU-25000CFM-VAV',
        component_count: 8,
        serial_tagged_count: 8,
        barcode_tagged_count: 8,
        warranty_parts_months: 24,
        warranty_labor_months: 12,
        spare_parts_listed: 4,
        min_spare_parts_required: 2,
        om_manual_attached: true,
        training_completed: true,
        cobie_sheets_populated: 10,
        locked: false,
      }),
    });
    await refreshFmToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitFmAddPm() {
  const err = document.getElementById('fm-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('fm-pm-name')?.value || '').trim();
  const eqClass = document.getElementById('fm-pm-class')?.value || 'chiller_centrifugal';
  try {
    await apiJson('/api/studio/fm/preventive-maintenance', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        equipment_class: eqClass,
        criticality: 'mission_critical',
        current_age_yr: 8.0,
        pm_interval_days: 90,
        pm_compliance_pct: 96.0,
        replacement_cost_usd: 300000.0,
        annual_reserve_funded_usd: 22000.0,
        condition_index: 85.0,
        locked: false,
      }),
    });
    await refreshFmToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openSustainabilityToolsModal() {
  const modal = document.getElementById('sustainability-tools-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshSustainabilityToolsLists();
}

function closeSustainabilityToolsModal() {
  const modal = document.getElementById('sustainability-tools-modal');
  if (modal) modal.classList.remove('open');
}

function renderSustainabilityList(containerId, items, formatLabel, deletePrefix) {
  const host = document.getElementById(containerId);
  if (!host) return;
  host.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    host.appendChild(empty);
    return;
  }
  items.forEach(item => {
    const row = document.createElement('div');
    row.className = 'list-row';
    const span = document.createElement('span');
    span.textContent = formatLabel(item);
    row.appendChild(span);
    const del = document.createElement('button');
    del.type = 'button';
    del.textContent = 'Delete';
    del.addEventListener('click', async () => {
      const err = document.getElementById('sust-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(deletePrefix + '/' + item.id, { method: 'DELETE' });
        await refreshSustainabilityToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(del);
    host.appendChild(row);
  });
}

async function refreshSustainabilityToolsLists() {
  try {
    const [ecRes, beRes, wdRes] = await Promise.all([
      apiJson('/api/studio/sustainability/embodied-carbon'),
      apiJson('/api/studio/sustainability/energy-eui'),
      apiJson('/api/studio/sustainability/water-circularity'),
    ]);
    renderSustainabilityList(
      'sust-ec-list',
      ecRes.embodied_carbon_assessments || [],
      c => '#' + c.id + ' ' + c.name + ' (' + Number(c.upfront_intensity_kgco2e_m2).toFixed(0) + ' kgCO2e/m2, ' + (c.code_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/sustainability/embodied-carbon'
    );
    renderSustainabilityList(
      'sust-be-list',
      beRes.energy_benchmarks || [],
      b => '#' + b.id + ' ' + b.name + ' (EUI ' + Number(b.net_site_eui_kwh_m2).toFixed(0) + ' kWh/m2/yr, ' + (b.code_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/sustainability/energy-eui'
    );
    renderSustainabilityList(
      'sust-wd-list',
      wdRes.water_circularity_records || [],
      w => '#' + w.id + ' ' + w.name + ' (Water -' + Number(w.potable_water_reduction_pct).toFixed(0) + '%, C&D ' + Number(w.cd_diversion_pct).toFixed(0) + '%, ' + (w.code_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/sustainability/water-circularity'
    );
  } catch (e) {
    const err = document.getElementById('sust-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitSustAddEc() {
  const err = document.getElementById('sust-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('sust-ec-name')?.value || '').trim();
  const structuralSystem = document.getElementById('sust-ec-system')?.value || 'mass_timber';
  try {
    await apiJson('/api/studio/sustainability/embodied-carbon', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        building_type: 'office',
        structural_system: structuralSystem,
        gross_floor_area_m2: 10000.0,
        a1_a3_product_tco2e: 2800.0,
        a4_a5_construction_tco2e: 400.0,
        b4_replacement_tco2e: 600.0,
        c1_c4_eol_tco2e: 200.0,
        biogenic_sequestration_tco2e: 900.0,
        epd_verified_mass_pct: 85.0,
        locked: false,
      }),
    });
    await refreshSustainabilityToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitSustAddBe() {
  const err = document.getElementById('sust-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('sust-be-name')?.value || '').trim();
  const climateZone = document.getElementById('sust-be-zone')?.value || '4A';
  try {
    await apiJson('/api/studio/sustainability/energy-eui', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        building_type: 'office',
        climate_zone: climateZone,
        gross_floor_area_m2: 10000.0,
        annual_electricity_kwh: 900000.0,
        annual_fossil_fuel_kwh: 100000.0,
        onsite_renewable_kwh: 200000.0,
        grid_emission_factor_kg_per_kwh: 0.386,
        wwr_pct: 34.0,
        target_eui_reduction_pct: 30.0,
        locked: false,
      }),
    });
    await refreshSustainabilityToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitSustAddWd() {
  const err = document.getElementById('sust-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('sust-wd-name')?.value || '').trim();
  const ratingSystem = document.getElementById('sust-wd-rating')?.value || 'leed_v5';
  try {
    await apiJson('/api/studio/sustainability/water-circularity', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        rating_system: ratingSystem,
        baseline_potable_water_m3_yr: 10000.0,
        design_potable_water_m3_yr: 7000.0,
        non_potable_reuse_m3_yr: 1000.0,
        cd_waste_total_tonnes: 100.0,
        cd_waste_diverted_tonnes: 85.0,
        recycled_content_mass_pct: 28.0,
        reusable_disassembly_mass_pct: 35.0,
        locked: false,
      }),
    });
    await refreshSustainabilityToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openLifeSafetyToolsModal() {
  const modal = document.getElementById('life-safety-tools-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshLifeSafetyToolsLists();
}

function closeLifeSafetyToolsModal() {
  const modal = document.getElementById('life-safety-tools-modal');
  if (modal) modal.classList.remove('open');
}

function renderLifeSafetyList(containerId, items, formatLabel, deletePrefix) {
  const host = document.getElementById(containerId);
  if (!host) return;
  host.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    host.appendChild(empty);
    return;
  }
  items.forEach(item => {
    const row = document.createElement('div');
    row.className = 'list-row';
    const span = document.createElement('span');
    span.textContent = formatLabel(item) + ' ';
    row.appendChild(span);
    const del = document.createElement('button');
    del.type = 'button';
    del.textContent = 'Delete';
    del.addEventListener('click', async () => {
      const err = document.getElementById('ls-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(deletePrefix + '/' + item.id, { method: 'DELETE' });
        await refreshLifeSafetyToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(del);
    host.appendChild(row);
  });
}

async function refreshLifeSafetyToolsLists() {
  try {
    const [acRes, fsRes, egRes] = await Promise.all([
      apiJson('/api/studio/life-safety/acoustics'),
      apiJson('/api/studio/life-safety/smoke-compartmentation'),
      apiJson('/api/studio/life-safety/egress'),
    ]);
    renderLifeSafetyList(
      'ls-ac-list',
      acRes.acoustic_assessments || [],
      a => '#' + a.id + ' ' + a.name + ' (RT60 ' + Number(a.rt60_sec).toFixed(2) + 's, STC ' + Number(a.partition_stc).toFixed(0) + ', ' + (a.code_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/life-safety/acoustics'
    );
    renderLifeSafetyList(
      'ls-fs-list',
      fsRes.smoke_compartments || [],
      s => '#' + s.id + ' ' + s.name + ' (' + s.compartment_type + ', ' + (s.code_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/life-safety/smoke-compartmentation'
    );
    renderLifeSafetyList(
      'ls-eg-list',
      egRes.egress_simulations || [],
      g => '#' + g.id + ' ' + g.name + ' (' + g.design_occupant_load + ' occ, RSET ' + Number(g.rset_sec).toFixed(0) + 's, ' + (g.code_compliant ? 'OK' : 'FAIL') + ')',
      '/api/studio/life-safety/egress'
    );
  } catch (e) {
    const err = document.getElementById('ls-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitLsAddAc() {
  const err = document.getElementById('ls-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('ls-ac-name')?.value || '').trim();
  const spaceType = document.getElementById('ls-ac-type')?.value || 'classroom';
  try {
    await apiJson('/api/studio/life-safety/acoustics', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        space_type: spaceType,
        room_volume_m3: 240.0,
        surface_area_m2: 240.0,
        mean_absorption_alpha: 0.30,
        partition_stc: 54.0,
        floor_ceiling_iic: 52.0,
        background_noise_dba: 32.0,
        speech_level_dba: 62.0,
        locked: false,
      }),
    });
    await refreshLifeSafetyToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitLsAddFs() {
  const err = document.getElementById('ls-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('ls-fs-name')?.value || '').trim();
  const compartmentType = document.getElementById('ls-fs-type')?.value || 'stairwell_pressurization';
  try {
    await apiJson('/api/studio/life-safety/smoke-compartmentation', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        compartment_type: compartmentType,
        sprinklered: true,
        compartment_area_m2: 45.0,
        fire_rating_hr: 2.0,
        opening_protective_rating_hr: 1.5,
        smoke_damper_leakage_class: 'class_i',
        pressure_diff_pa: 37.5,
        door_opening_force_n: 110.0,
        smoke_exhaust_rate_m3_s: 42.0,
        design_plume_rate_m3_s: 36.0,
        tenable_clear_height_m: 2.4,
        locked: false,
      }),
    });
    await refreshLifeSafetyToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitLsAddEg() {
  const err = document.getElementById('ls-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('ls-eg-name')?.value || '').trim();
  const occupancyGroup = document.getElementById('ls-eg-occ')?.value || 'business_b';
  try {
    await apiJson('/api/studio/life-safety/egress', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        occupancy_group: occupancyGroup,
        sprinklered: true,
        floor_area_m2: 2000.0,
        exit_count: 2,
        total_exit_width_mm: 2200.0,
        min_door_clear_width_mm: 914.0,
        stair_egress: true,
        max_travel_distance_m: 55.0,
        common_path_of_travel_m: 20.0,
        dead_end_corridor_m: 10.0,
        aset_sec: 480.0,
        pre_movement_time_sec: 60.0,
        locked: false,
      }),
    });
    await refreshLifeSafetyToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openStructuralLoadsToolsModal() {
  const modal = document.getElementById('structural-loads-tools-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshStructuralLoadsToolsLists();
}

function closeStructuralLoadsToolsModal() {
  const modal = document.getElementById('structural-loads-tools-modal');
  if (modal) modal.classList.remove('open');
}

function renderStructuralLoadsList(containerId, items, formatLabel, deletePrefix) {
  const host = document.getElementById(containerId);
  if (!host) return;
  host.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    host.appendChild(empty);
    return;
  }
  items.forEach(item => {
    const row = document.createElement('div');
    row.className = 'list-row';
    const span = document.createElement('span');
    span.textContent = formatLabel(item) + ' ';
    row.appendChild(span);
    const del = document.createElement('button');
    del.type = 'button';
    del.textContent = 'Delete';
    del.addEventListener('click', async () => {
      const err = document.getElementById('sl-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deletePrefix}/${item.id}`, { method: 'DELETE' });
        await refreshStructuralLoadsToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(del);
    host.appendChild(row);
  });
}

async function refreshStructuralLoadsToolsLists() {
  const err = document.getElementById('sl-form-err');
  if (err) err.textContent = '';
  try {
    const [smRes, wlRes, fnRes] = await Promise.all([
      apiJson('/api/studio/structural-loads/seismic'),
      apiJson('/api/studio/structural-loads/wind'),
      apiJson('/api/studio/structural-loads/foundations'),
    ]);
    renderStructuralLoadsList(
      'sl-sm-list',
      smRes.seismic_analyses || [],
      s => `#${s.id} ${s.name} (SDC ${s.seismic_design_category}, V=${s.base_shear_kn.toFixed(0)} kN, ${s.code_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/structural-loads/seismic'
    );
    renderStructuralLoadsList(
      'sl-wl-list',
      wlRes.wind_loads || [],
      w => `#${w.id} ${w.name} (Exp ${w.exposure_category}, qh=${w.velocity_pressure_qh_kpa.toFixed(2)} kPa, ${w.code_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/structural-loads/wind'
    );
    renderStructuralLoadsList(
      'sl-fn-list',
      fnRes.foundation_designs || [],
      f => `#${f.id} ${f.name} (${f.foundation_type}, ${f.estimated_settlement_mm.toFixed(1)}mm, ${f.code_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/structural-loads/foundations'
    );
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitSlAddSm() {
  const err = document.getElementById('sl-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('sl-sm-name')?.value || '').trim() || 'SM-Tower-Core-NS';
  const structuralSystem = document.getElementById('sl-sm-sys')?.value || 'special_rc_moment_frame';
  try {
    await apiJson('/api/studio/structural-loads/seismic', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        risk_category: 'II',
        structural_system: structuralSystem,
        sds_g: 1.0,
        sd1_g: 0.45,
        s1_g: 0.40,
        building_height_m: 30.0,
        story_height_m: 4.0,
        seismic_weight_kn: 45000.0,
        elastic_story_drift_mm: 10.0,
        locked: false,
      }),
    });
    await refreshStructuralLoadsToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitSlAddWl() {
  const err = document.getElementById('sl-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('sl-wl-name')?.value || '').trim() || 'WL-Tower-ExposureC';
  const exposureCategory = document.getElementById('sl-wl-exp')?.value || 'C';
  try {
    await apiJson('/api/studio/structural-loads/wind', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        exposure_category: exposureCategory,
        enclosure_class: 'enclosed',
        basic_wind_speed_m_s: 51.0,
        mean_roof_height_m: 40.0,
        elevation_m: 100.0,
        cladding_effective_area_m2: 2.0,
        mwfrs_design_capacity_kpa: 3.0,
        cladding_design_capacity_kpa: 3.5,
        locked: false,
      }),
    });
    await refreshStructuralLoadsToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitSlAddFn() {
  const err = document.getElementById('sl-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('sl-fn-name')?.value || '').trim() || 'FN-Spread-C1';
  const foundationType = document.getElementById('sl-fn-type')?.value || 'spread_footing';
  const isDeep = foundationType === 'driven_pile_group' || foundationType === 'drilled_shaft_group';
  try {
    await apiJson('/api/studio/structural-loads/foundations', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(
        isDeep
          ? {
              name,
              foundation_type: foundationType,
              service_axial_load_kn: 2800.0,
              factored_axial_load_kn: 3920.0,
              footing_width_m: 2.6,
              footing_length_m: 2.6,
              footing_thickness_m: 1.05,
              column_width_m: 0.60,
              concrete_fc_mpa: 35.0,
              soil_modulus_mpa: 60.0,
              pile_count: 4,
              pile_rows: 2,
              pile_cols: 2,
              pile_diameter_m: 0.45,
              pile_spacing_m: 1.35,
              single_pile_allowable_kn: 1000.0,
              locked: false,
            }
          : {
              name,
              foundation_type: foundationType,
              service_axial_load_kn: 1200.0,
              factored_axial_load_kn: 1680.0,
              service_moment_kn_m: 120.0,
              footing_width_m: 3.0,
              footing_length_m: 3.0,
              footing_thickness_m: 0.65,
              column_width_m: 0.50,
              concrete_fc_mpa: 28.0,
              allowable_bearing_kpa: 220.0,
              soil_modulus_mpa: 35.0,
              locked: false,
            }
      ),
    });
    await refreshStructuralLoadsToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openHealthcareToolsModal() {
  const modal = document.getElementById('healthcare-tools-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshHealthcareToolsLists();
}

function openMissionCriticalToolsModal() {
  const modal = document.getElementById('mission-critical-tools-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshMissionCriticalToolsLists();
}

function closeMissionCriticalToolsModal() {
  const modal = document.getElementById('mission-critical-tools-modal');
  if (modal) modal.classList.remove('open');
}

function renderMissionCriticalList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      const err = document.getElementById('mc-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${item.id}`, { method: 'DELETE' });
        await refreshMissionCriticalToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshMissionCriticalToolsLists() {
  const err = document.getElementById('mc-form-err');
  if (err) err.textContent = '';
  try {
    const [dcRes, caRes, upRes] = await Promise.all([
      apiJson('/api/studio/mission-critical/data-center-cooling'),
      apiJson('/api/studio/mission-critical/compressed-air'),
      apiJson('/api/studio/mission-critical/ups-generator'),
    ]);
    renderMissionCriticalList(
      'mc-dc-list',
      dcRes.data_center_cooling_systems || [],
      d => `#${d.id} ${d.name} (${d.containment_type}, PUE=${d.pue}, ${d.code_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/mission-critical/data-center-cooling'
    );
    renderMissionCriticalList(
      'mc-ca-list',
      caRes.compressed_air_systems || [],
      c => `#${c.id} ${c.name} (${c.service_type}, FAD=${c.design_fad_m3_min} m3/min, ${c.code_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/mission-critical/compressed-air'
    );
    renderMissionCriticalList(
      'mc-up-list',
      upRes.ups_generator_systems || [],
      u => `#${u.id} ${u.name} (${u.tier_level}, ${u.redundancy_topology}, ${u.code_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/mission-critical/ups-generator'
    );
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitMcAddDc() {
  const err = document.getElementById('mc-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('mc-dc-name') || {}).value || 'DC-Hall-A-HAC';
  const containment_type = (document.getElementById('mc-dc-containment') || {}).value || 'hot_aisle_containment';
  try {
    await apiJson('/api/studio/mission-critical/data-center-cooling', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        ashrae_class: 'a1',
        containment_type,
        redundancy_topology: 'n_plus_1',
        rack_count: 40,
        kw_per_rack: 15.0,
        supply_air_temp_c: 22.0,
        delta_t_c: 12.0,
        cooling_unit_capacity_kw: 250.0,
        cooling_unit_count: 4,
        cooling_cop: 4.5,
        ups_and_pd_loss_pct: 6.0,
        lighting_and_misc_kw: 12.0,
        target_pue: 1.35,
      }),
    });
    await refreshMissionCriticalToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitMcAddCa() {
  const err = document.getElementById('mc-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('mc-ca-name') || {}).value || 'CA-Instrument-Main';
  const service_type = (document.getElementById('mc-ca-service') || {}).value || 'instrument_air';
  const isVac = service_type === 'industrial_vacuum';
  try {
    await apiJson('/api/studio/mission-critical/compressed-air', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        service_type,
        pipe_material: 'stainless_steel',
        peak_demand_fad_m3_min: 20.0,
        diversity_factor: 0.8,
        working_pressure_kpa_abs: isVac ? 35.0 : 800.0,
        compressor_unit_capacity_m3_min: 10.0,
        compressor_unit_count: 3,
        receiver_volume_m3: 14.0,
        header_diameter_mm: isVac ? 150.0 : 80.0,
        equivalent_header_length_m: 120.0,
        pressure_dew_point_c: -40.0,
        oil_free_certified: true,
      }),
    });
    await refreshMissionCriticalToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitMcAddUp() {
  const err = document.getElementById('mc-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('mc-up-name') || {}).value || 'PWR-Tier4-2N-Main';
  const tier_level = (document.getElementById('mc-up-tier') || {}).value || 'tier_4';
  try {
    await apiJson('/api/studio/mission-critical/ups-generator', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        tier_level,
        redundancy_topology: '2n',
        critical_it_load_kw: 1000.0,
        mechanical_aux_load_kw: 350.0,
        power_factor: 0.95,
        ups_module_kva: 600.0,
        ups_module_count: 4,
        ups_efficiency: 0.96,
        battery_runtime_min: 15.0,
        battery_bank_kwh: 550.0,
        generator_unit_kw: 2000.0,
        generator_unit_count: 2,
        fuel_storage_hours: 72.0,
        ats_transfer_time_s: 8.0,
        dual_bus_sts_installed: true,
      }),
    });
    await refreshMissionCriticalToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function closeHealthcareToolsModal() {
  const modal = document.getElementById('healthcare-tools-modal');
  if (modal) modal.classList.remove('open');
}

function openTransitInfraToolsModal() {
  const modal = document.getElementById('transit-infra-tools-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshTransitInfraToolsLists();
}

function closeTransitInfraToolsModal() {
  const modal = document.getElementById('transit-infra-tools-modal');
  if (modal) modal.classList.remove('open');
}

function renderTransitInfraList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      const err = document.getElementById('ti-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${item.id}`, { method: 'DELETE' });
        await refreshTransitInfraToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshTransitInfraToolsLists() {
  const err = document.getElementById('ti-form-err');
  if (err) err.textContent = '';
  try {
    const [atRes, tvRes, pbRes] = await Promise.all([
      apiJson('/api/studio/transit-infra/airport-terminal'),
      apiJson('/api/studio/transit-infra/tunnel-ventilation'),
      apiJson('/api/studio/transit-infra/pedestrian-bridge'),
    ]);
    renderTransitInfraList(
      'ti-at-list',
      atRes.airport_terminals || [],
      a => `#${a.id} ${a.name} (${a.aircraft_mix}, gates=${a.gate_count}/${a.required_gates}, ${a.code_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/transit-infra/airport-terminal'
    );
    renderTransitInfraList(
      'ti-tv-list',
      tvRes.tunnel_ventilations || [],
      t => `#${t.id} ${t.name} (${t.lining_material}, v=${t.achieved_velocity_m_s}/${t.critical_velocity_m_s} m/s, ${t.code_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/transit-infra/tunnel-ventilation'
    );
    renderTransitInfraList(
      'ti-pb-list',
      pbRes.pedestrian_bridges || [],
      p => `#${p.id} ${p.name} (${p.environment_class}, fv=${p.vertical_frequency_hz} Hz, ${p.code_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/transit-infra/pedestrian-bridge'
    );
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitTiAddAt() {
  const err = document.getElementById('ti-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('ti-at-name') || {}).value || 'AT-Concourse-B-Hub';
  const aircraft_mix = (document.getElementById('ti-at-mix') || {}).value || 'mixed';
  try {
    await apiJson('/api/studio/transit-infra/airport-terminal', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        aircraft_mix,
        target_los: 'optimum',
        peak_hour_departing_pax: 1200,
        peak_hour_arriving_pax: 1000,
        avg_seats_per_flight: 180,
        turnaround_min: 55.0,
        gate_count: 10,
        holdroom_area_m2: 2400.0,
        security_lanes: 10,
        lane_throughput_pax_hr: 150.0,
        baggage_carousels: 4,
        carousel_claim_length_m: 60.0,
        baggage_hall_area_m2: 2000.0,
      }),
    });
    await refreshTransitInfraToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitTiAddTv() {
  const err = document.getElementById('ti-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('ti-tv-name') || {}).value || 'TV-Metro-Line2-Bore';
  const lining_material = (document.getElementById('ti-tv-lining') || {}).value || 'concrete_lined';
  try {
    await apiJson('/api/studio/transit-infra/tunnel-ventilation', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        lining_material,
        tunnel_length_m: 800.0,
        tunnel_area_m2: 45.0,
        tunnel_height_m: 6.0,
        tunnel_grade_pct: -2.0,
        design_fire_mw: 15.0,
        jet_fan_thrust_n: 800.0,
        jet_fan_count: 6,
        platform_occupant_load: 900,
        platform_egress_width_m: 10.5,
        total_egress_width_m: 10.5,
        max_travel_distance_m: 72.0,
      }),
    });
    await refreshTransitInfraToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitTiAddPb() {
  const err = document.getElementById('ti-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('ti-pb-name') || {}).value || 'PB-Terminal-Skybridge-1';
  const environment_class = (document.getElementById('ti-pb-env') || {}).value || 'indoor_concourse';
  try {
    await apiJson('/api/studio/transit-infra/pedestrian-bridge', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        support_condition: 'simply_supported',
        environment_class,
        span_length_m: 24.0,
        deck_clear_width_m: 4.5,
        dead_load_kpa: 7.5,
        design_live_load_kpa: 4.5,
        flexural_rigidity_ei_mn_m2: 8000.0,
        lateral_frequency_hz: 1.8,
        damping_ratio: 0.025,
      }),
    });
    await refreshTransitInfraToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openAssemblyVenueToolsModal() {
  const modal = document.getElementById('assembly-venue-tools-modal');
  if (!modal) return;
  modal.classList.add('open');
  refreshAssemblyVenueToolsLists();
}

function closeAssemblyVenueToolsModal() {
  const modal = document.getElementById('assembly-venue-tools-modal');
  if (modal) modal.classList.remove('open');
}

function renderAssemblyVenueList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      const err = document.getElementById('av-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(deleteBase + '/' + item.id, { method: 'DELETE' });
        await refreshAssemblyVenueToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshAssemblyVenueToolsLists() {
  const err = document.getElementById('av-form-err');
  if (err) err.textContent = '';
  try {
    const [sbs, lrs, bls] = await Promise.all([
      apiJson('/api/studio/assembly-venue/stadium-sightlines'),
      apiJson('/api/studio/assembly-venue/arena-roof'),
      apiJson('/api/studio/assembly-venue/broadcast-acoustics'),
    ]);
    renderAssemblyVenueList(
      'av-sb-list',
      sbs.stadium_sightlines || [],
      x => '#' + x.id + ' ' + x.name + ' (' + x.tier_type + ', C=' + x.c_value_mm + ' mm, ' + (x.compliant ? 'OK' : 'NON-COMPLIANT') + ')',
      '/api/studio/assembly-venue/stadium-sightlines'
    );
    renderAssemblyVenueList(
      'av-lr-list',
      lrs.arena_roofs || [],
      x => '#' + x.id + ' ' + x.name + ' (' + x.roof_system + ', util=' + x.chord_utilization + ', ' + (x.compliant ? 'OK' : 'NON-COMPLIANT') + ')',
      '/api/studio/assembly-venue/arena-roof'
    );
    renderAssemblyVenueList(
      'av-bl-list',
      bls.venue_broadcast_acoustics || [],
      x => '#' + x.id + ' ' + x.name + ' (' + x.lighting_class + ', STI=' + x.sti + ', ' + (x.compliant ? 'OK' : 'NON-COMPLIANT') + ')',
      '/api/studio/assembly-venue/broadcast-acoustics'
    );
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitAvAddSb() {
  const err = document.getElementById('av-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('av-sb-name')?.value || '').trim();
  const tier_type = document.getElementById('av-sb-tier')?.value || 'lower_bowl';
  try {
    await apiJson('/api/studio/assembly-venue/stadium-sightlines', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        tier_type,
        focal_distance_m: 30.0,
        eye_height_above_focal_m: 6.0,
        riser_height_mm: 320.0,
        tread_depth_mm: 850.0,
        tier_occupants: 2400,
        vomitory_clear_width_m: 16.0,
        smoke_protected_seating: true,
      }),
    });
    await refreshAssemblyVenueToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitAvAddLr() {
  const err = document.getElementById('av-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('av-lr-name')?.value || '').trim();
  const roof_system = document.getElementById('av-lr-sys')?.value || 'long_span_truss';
  try {
    await apiJson('/api/studio/assembly-venue/arena-roof', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        roof_system,
        span_m: 90.0,
        truss_depth_m: 6.5,
        bay_spacing_m: 12.0,
        roof_slope_pct: 3.0,
        dead_load_kpa: 1.4,
        ground_snow_pg_kpa: 1.8,
        exposure_ce: 1.0,
        thermal_ct: 1.0,
        winter_wind_w2: 0.45,
        drift_fetch_lu_m: 30.0,
        step_height_hc_m: 2.5,
        rigging_point_load_kn: 250.0,
        flexural_rigidity_ei_mn_m2: 220000.0,
        chord_area_cm2: 450.0,
        steel_fy_mpa: 345.0,
        unbraced_chord_len_m: 6.0,
        chord_radius_gyration_mm: 120.0,
      }),
    });
    await refreshAssemblyVenueToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitAvAddBl() {
  const err = document.getElementById('av-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('av-bl-name')?.value || '').trim();
  const lighting_class = document.getElementById('av-bl-class')?.value || 'broadcast_4k_uhd';
  try {
    await apiJson('/api/studio/assembly-venue/broadcast-acoustics', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        lighting_class,
        field_area_m2: 7140.0,
        maintained_eh_lux: 2200.0,
        maintained_ev_lux: 1600.0,
        uniformity_u1: 0.78,
        glare_rating_gr: 44.0,
        cri: 92.0,
        luminaire_lumens: 180000.0,
        luminaire_watts: 1500.0,
        utilization_cu: 0.68,
        maintenance_mf: 0.85,
        venue_volume_m3: 180000.0,
        surface_area_m2: 42000.0,
        mean_absorption_alpha: 0.38,
        pa_snr_db: 18.0,
      }),
    });
    await refreshAssemblyVenueToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openWaterTreatmentToolsModal() {
  const m = document.getElementById('water-treatment-tools-modal');
  if (m) m.classList.add('open');
  refreshWaterTreatmentToolsLists();
}

function closeWaterTreatmentToolsModal() {
  const m = document.getElementById('water-treatment-tools-modal');
  if (m) m.classList.remove('open');
}

function renderWaterTreatmentList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      const err = document.getElementById('wt-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${item.id}`, { method: 'DELETE' });
        await refreshWaterTreatmentToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshWaterTreatmentToolsLists() {
  const err = document.getElementById('wt-form-err');
  if (err) err.textContent = '';
  try {
    const [wcs, wws, ros] = await Promise.all([
      apiJson('/api/studio/water-treatment/clarifier-filtration'),
      apiJson('/api/studio/water-treatment/wastewater-bioreactor'),
      apiJson('/api/studio/water-treatment/desalination-ro'),
    ]);
    renderWaterTreatmentList(
      'wt-wc-list',
      wcs.items || [],
      x => '#' + x.id + ' ' + x.label + ' (' + x.category + ', SOR=' + x.surface_overflow_rate_m_h + ' m/h, ' + (x.compliant ? 'OK' : 'NON-COMPLIANT') + ')',
      '/api/studio/water-treatment/clarifier-filtration'
    );
    renderWaterTreatmentList(
      'wt-ww-list',
      wws.items || [],
      x => '#' + x.id + ' ' + x.label + ' (' + x.category + ', F/M=' + x.fm_ratio_day_inv + ', ' + x.blower_power_kw + ' kW, ' + (x.compliant ? 'OK' : 'NON-COMPLIANT') + ')',
      '/api/studio/water-treatment/wastewater-bioreactor'
    );
    renderWaterTreatmentList(
      'wt-ro-list',
      ros.items || [],
      x => '#' + x.id + ' ' + x.label + ' (' + x.category + ', SEC=' + x.sec_kwh_m3 + ' kWh/m3, ' + (x.compliant ? 'OK' : 'NON-COMPLIANT') + ')',
      '/api/studio/water-treatment/desalination-ro'
    );
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitWtAddWc() {
  const err = document.getElementById('wt-form-err');
  if (err) err.textContent = '';
  const label = (document.getElementById('wt-wc-name')?.value || '').trim();
  const category = document.getElementById('wt-wc-cat')?.value || 'circular_clarifier';
  try {
    await apiJson('/api/studio/water-treatment/clarifier-filtration', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        label,
        category,
        design_flow_m3_day: 24000.0,
        surface_area_m2: 800.0,
        basin_depth_m: 4.0,
        weir_length_m: 120.0,
        water_temp_c: 20.0,
        floc_power_kw: 1.0,
        floc_time_min: 30.0,
        filter_media_depth_m: 0.9,
        media_effective_size_mm: 0.85,
        media_porosity: 0.45,
        locked: false,
      }),
    });
    await refreshWaterTreatmentToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitWtAddWw() {
  const err = document.getElementById('wt-form-err');
  if (err) err.textContent = '';
  const label = (document.getElementById('wt-ww-name')?.value || '').trim();
  const category = document.getElementById('wt-ww-cat')?.value || 'bnr_a2o';
  try {
    await apiJson('/api/studio/water-treatment/wastewater-bioreactor', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        label,
        category,
        design_flow_m3_day: 20000.0,
        influent_bod5_mg_l: 240.0,
        effluent_bod5_mg_l: 10.0,
        influent_nh4_n_mg_l: 35.0,
        effluent_nh4_n_mg_l: 1.5,
        reactor_volume_m3: 8000.0,
        mlss_mg_l: 3500.0,
        mlvss_fraction: 0.78,
        srt_days: 14.0,
        diffuser_submergence_m: 5.5,
        alpha_factor: 0.55,
        fouling_factor: 0.85,
        clarifier_area_m2: 1200.0,
        ras_ratio: 0.75,
        locked: false,
      }),
    });
    await refreshWaterTreatmentToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitWtAddRo() {
  const err = document.getElementById('wt-form-err');
  if (err) err.textContent = '';
  const label = (document.getElementById('wt-ro-name')?.value || '').trim();
  const category = document.getElementById('wt-ro-cat')?.value || 'swro_single_pass';
  try {
    await apiJson('/api/studio/water-treatment/desalination-ro', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        label,
        category,
        permeate_flow_m3_day: 25000.0,
        feed_tds_mg_l: 35000.0,
        recovery_pct: 45.0,
        water_temp_c: 22.0,
        target_flux_lmh: 14.0,
        elements_per_vessel: 7,
        salt_rejection_pct: 99.6,
        erd_type: 'isobaric_px',
        high_pressure_pump_eff: 0.85,
        locked: false,
      }),
    });
    await refreshWaterTreatmentToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openRenewableEnergyToolsModal() {
  const m = document.getElementById('renewable-energy-tools-modal');
  if (m) m.classList.add('open');
  refreshRenewableEnergyToolsLists();
}

function closeRenewableEnergyToolsModal() {
  const m = document.getElementById('renewable-energy-tools-modal');
  if (m) m.classList.remove('open');
}

function renderRenewableEnergyList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const span = document.createElement('span');
    span.textContent = formatter(item);
    row.appendChild(span);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      const err = document.getElementById('re-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${item.id}`, { method: 'DELETE' });
        await refreshRenewableEnergyToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshRenewableEnergyToolsLists() {
  const err = document.getElementById('re-form-err');
  try {
    const [pv, bs, st] = await Promise.all([
      apiJson('/api/studio/renewable-energy/solar-pv-arrays'),
      apiJson('/api/studio/renewable-energy/bess-storage'),
      apiJson('/api/studio/renewable-energy/substation-transformers'),
    ]);
    renderRenewableEnergyList(
      're-pv-list',
      pv.items || [],
      x => `#${x.id} ${x.name} (${x.category}, ILR=${x.dc_ac_ilr}, ${x.annual_energy_mwh} MWh/yr, ${x.compliant ? 'OK' : 'NON-COMPLIANT'})`,
      '/api/studio/renewable-energy/solar-pv-arrays',
    );
    renderRenewableEnergyList(
      're-bs-list',
      bs.items || [],
      x => `#${x.id} ${x.name} (${x.category}, ${x.usable_eol_mwh} MWh, ${x.cooling_tons_tr} TR, ${x.compliant ? 'OK' : 'NON-COMPLIANT'})`,
      '/api/studio/renewable-energy/bess-storage',
    );
    renderRenewableEnergyList(
      're-st-list',
      st.items || [],
      x => `#${x.id} ${x.name} (${x.category}, Isc=${x.i_sc_lv_ka} kA, Rgrid=${x.r_grid_ohm} ohm, ${x.compliant ? 'OK' : 'NON-COMPLIANT'})`,
      '/api/studio/renewable-energy/substation-transformers',
    );
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitReAddPv() {
  const err = document.getElementById('re-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('re-pv-name')?.value || '').trim();
  const category = document.getElementById('re-pv-cat')?.value || 'single_axis_tracker';
  try {
    await apiJson('/api/studio/renewable-energy/solar-pv-arrays', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        category,
        system_voltage_v: 1500.0,
        module_pmax_w: 550.0,
        module_voc_v: 49.8,
        module_vmp_v: 41.9,
        beta_voc_pct_per_c: -0.27,
        beta_vmp_pct_per_c: -0.34,
        t_min_c: -10.0,
        t_amb_max_c: 40.0,
        noct_c: 45.0,
        modules_per_string: 26,
        strings_per_inverter: 250,
        inverter_count: 10,
        inverter_ac_kw: 3000.0,
        mppt_min_v: 860.0,
        mppt_max_v: 1300.0,
        poa_kwh_m2_yr: 2050.0,
        performance_ratio: 0.82,
        gcr: 0.38,
        locked: false,
      }),
    });
    await refreshRenewableEnergyToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitReAddBs() {
  const err = document.getElementById('re-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('re-bs-name')?.value || '').trim();
  const category = document.getElementById('re-bs-cat')?.value || 'lfp_containerized';
  try {
    await apiJson('/api/studio/renewable-energy/bess-storage', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        category,
        nameplate_mwh: 100.0,
        rated_power_mw: 25.0,
        dod_pct: 90.0,
        eol_soh_pct: 80.0,
        round_trip_eff_pct: 86.0,
        enclosure_count: 25,
        enclosure_floor_area_m2: 30.0,
        fire_barrier_2hr: false,
        separation_setback_m: 3.5,
        exhaust_vent_l_s_m2: 6.0,
        ambient_temp_c: 35.0,
        locked: false,
      }),
    });
    await refreshRenewableEnergyToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitReAddSt() {
  const err = document.getElementById('re-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('re-st-name')?.value || '').trim();
  const category = document.getElementById('re-st-cat')?.value || 'collector_substation_gsut';
  try {
    await apiJson('/api/studio/renewable-energy/substation-transformers', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        category,
        rated_mva: 100.0,
        hv_kv: 230.0,
        lv_kv: 34.5,
        impedance_pct: 10.0,
        xr_ratio: 25.0,
        grid_sc_mva: 5000.0,
        no_load_loss_kw: 45.0,
        load_loss_kw: 320.0,
        load_factor: 0.85,
        power_factor: 0.95,
        lv_breaker_ka: 40.0,
        soil_resistivity_ohm_m: 60.0,
        grid_area_m2: 4900.0,
        buried_conductor_m: 1800.0,
        locked: false,
      }),
    });
    await refreshRenewableEnergyToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

function openMaritimeCoastalToolsModal() {
  const m = document.getElementById('maritime-coastal-tools-modal');
  if (m) m.classList.add('open');
  refreshMaritimeCoastalToolsLists();
}

function closeMaritimeCoastalToolsModal() {
  const m = document.getElementById('maritime-coastal-tools-modal');
  if (m) m.classList.remove('open');
}

function renderMaritimeCoastalList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const span = document.createElement('span');
    span.textContent = formatter(item);
    row.appendChild(span);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      const err = document.getElementById('maritime-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${item.id}`, { method: 'DELETE' });
        await refreshMaritimeCoastalToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshMaritimeCoastalToolsLists() {
  const err = document.getElementById('maritime-form-err');
  try {
    const [bw, qw, dd] = await Promise.all([
      apiJson('/api/studio/maritime-coastal/breakwaters'),
      apiJson('/api/studio/maritime-coastal/quay-walls'),
      apiJson('/api/studio/maritime-coastal/drydocks'),
    ]);
    renderMaritimeCoastalList(
      'mc-bw-list',
      bw.items || [],
      x => `#${x.id} ${x.name} (${x.category}, W50=${x.req_hudson_mass_t} t, q=${x.overtopping_q_l_s_m} L/s/m, ${x.compliant ? 'OK' : 'NON-COMPLIANT'})`,
      '/api/studio/maritime-coastal/breakwaters',
    );
    renderMaritimeCoastalList(
      'mc-qw-list',
      qw.items || [],
      x => `#${x.id} ${x.name} (${x.category}, Ea=${x.abnormal_berthing_energy_kj} kJ, UKC=${x.under_keel_clearance_m} m, ${x.compliant ? 'OK' : 'NON-COMPLIANT'})`,
      '/api/studio/maritime-coastal/quay-walls',
    );
    renderMaritimeCoastalList(
      'mc-dd-list',
      dd.items || [],
      x => `#${x.id} ${x.name} (${x.category}, t=${x.dewater_time_h} h, FS=${x.uplift_safety_factor}, ${x.compliant ? 'OK' : 'NON-COMPLIANT'})`,
      '/api/studio/maritime-coastal/drydocks',
    );
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitMcAddBw() {
  const err = document.getElementById('maritime-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('mc-bw-name')?.value || '').trim();
  const category = document.getElementById('mc-bw-cat')?.value || 'rubble_mound_rock';
  try {
    await apiJson('/api/studio/maritime-coastal/breakwaters', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        category,
        sig_wave_height_m: 4.5,
        peak_wave_period_s: 11.0,
        water_depth_m: 14.0,
        armor_density_kg_m3: 2650.0,
        seawater_density_kg_m3: 1025.0,
        slope_cot_alpha: 2.0,
        kd_stability_coeff: 4.0,
        crest_freeboard_m: 7.5,
        armor_layers: 2,
        layer_coeff_k_delta: 1.0,
        design_unit_mass_t: 12.0,
        roughness_gamma_f: 0.55,
        locked: false,
      }),
    });
    await refreshMaritimeCoastalToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitMcAddQw() {
  const err = document.getElementById('maritime-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('mc-qw-name')?.value || '').trim();
  const category = document.getElementById('mc-qw-cat')?.value || 'container_post_panamax';
  try {
    await apiJson('/api/studio/maritime-coastal/quay-walls', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        category,
        vessel_displacement_t: 85000.0,
        berthing_velocity_m_s: 0.12,
        eccentricity_ce: 0.65,
        virtual_mass_cm: 1.60,
        softness_cs: 0.95,
        berth_config_cc: 0.90,
        abnormal_factor_cab: 1.50,
        fender_rated_energy_kj: 1200.0,
        chart_depth_m: 17.5,
        vessel_draft_m: 14.0,
        block_coeff_cb: 0.72,
        approach_speed_knots: 4.0,
        wind_lateral_area_m2: 6500.0,
        design_wind_m_s: 28.0,
        bollard_swl_kn: 1500.0,
        active_mooring_lines: 6,
        locked: false,
      }),
    });
    await refreshMaritimeCoastalToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitMcAddDd() {
  const err = document.getElementById('maritime-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('mc-dd-name')?.value || '').trim();
  const category = document.getElementById('mc-dd-cat')?.value || 'graving_drydock_concrete';
  try {
    await apiJson('/api/studio/maritime-coastal/drydocks', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        category,
        basin_length_m: 260.0,
        basin_width_m: 44.0,
        water_depth_over_sill_m: 11.5,
        vessel_displacement_t: 55000.0,
        seawater_density_kg_m3: 1025.0,
        pump_flow_m3_h: 24000.0,
        pump_tdh_m: 15.0,
        pump_efficiency: 0.82,
        keel_block_count: 140,
        keel_block_area_m2: 2.0,
        floor_slab_thickness_m: 3.5,
        concrete_density_kg_m3: 2450.0,
        anchor_uplift_capacity_kn: 1400000.0,
        max_dewater_time_h: 6.0,
        locked: false,
      }),
    });
    await refreshMaritimeCoastalToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function openHighwayInfraToolsModal() {
  const m = document.getElementById('highway-infra-tools-modal');
  if (!m) return;
  const err = document.getElementById('highway-form-err');
  if (err) err.textContent = '';
  m.classList.add('open');
  await refreshHighwayInfraToolsLists();
}

function closeHighwayInfraToolsModal() {
  const m = document.getElementById('highway-infra-tools-modal');
  if (m) m.classList.remove('open');
}

function renderHighwayInfraList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      const err = document.getElementById('highway-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${item.id}`, { method: 'DELETE' });
        await refreshHighwayInfraToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshHighwayInfraToolsLists() {
  const err = document.getElementById('highway-form-err');
  try {
    const [haResp, bgResp, pvmResp] = await Promise.all([
      apiJson('/api/studio/highway-infra/alignments'),
      apiJson('/api/studio/highway-infra/bridge-girders'),
      apiJson('/api/studio/highway-infra/pavements'),
    ]);
    renderHighwayInfraList(
      'hw-ha-list',
      haResp.items || [],
      x => `#${x.id} ${x.name} (${x.facility_class}) Rmin=${x.min_curve_radius_m}m SSD=${x.stopping_sight_distance_m}m K=${x.k_provided}/${x.k_min_required} ${x.aashto_compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/highway-infra/alignments',
    );
    renderHighwayInfraList(
      'hw-bg-list',
      bgResp.items || [],
      x => `#${x.id} ${x.name} (${x.girder_type}) Mu=${x.factored_moment_mu_knm}kNm DC=${x.flexural_dc_ratio} defl=${x.live_deflection_mm}/${x.allowable_deflection_mm}mm ${x.lrfd_compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/highway-infra/bridge-girders',
    );
    renderHighwayInfraList(
      'hw-pvm-list',
      pvmResp.items || [],
      x => `#${x.id} ${x.name} (${x.pavement_class}) SN=${x.sn_provided}/${x.sn_required} MR=${x.subgrade_mr_psi}psi ${x.aashto_pavement_compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/highway-infra/pavements',
    );
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitHwAddHa() {
  const err = document.getElementById('highway-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('hw-ha-name')?.value || '').trim();
  const facility_class = document.getElementById('hw-ha-class')?.value || 'freeway_interstate';
  try {
    await apiJson('/api/studio/highway-infra/alignments', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        facility_class,
        design_speed_kmh: 110.0,
        curve_radius_m: 650.0,
        superelevation_pct: 6.0,
        side_friction_factor: 0.11,
        spiral_length_m: 100.0,
        grade_in_pct: 2.0,
        grade_out_pct: -2.0,
        vertical_curve_length_m: 400.0,
        perception_reaction_s: 2.5,
        deceleration_ms2: 3.4,
        locked: false,
      }),
    });
    await refreshHighwayInfraToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitHwAddBg() {
  const err = document.getElementById('highway-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('hw-bg-name')?.value || '').trim();
  const girder_type = document.getElementById('hw-bg-type')?.value || 'prestressed_i_girder';
  try {
    await apiJson('/api/studio/highway-infra/bridge-girders', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        girder_type,
        span_length_m: 30.0,
        girder_spacing_m: 2.6,
        dc_dead_load_kn_m: 35.0,
        dw_wearing_load_kn_m: 6.0,
        ll_distribution_factor: 0.72,
        nominal_moment_capacity_knm: 11000.0,
        composite_ei_knm2: 5500000.0,
        locked: false,
      }),
    });
    await refreshHighwayInfraToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitHwAddPvm() {
  const err = document.getElementById('highway-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('hw-pvm-name')?.value || '').trim();
  const pavement_class = document.getElementById('hw-pvm-class')?.value || 'interstate_heavy';
  try {
    await apiJson('/api/studio/highway-infra/pavements', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        pavement_class,
        initial_daily_esals: 2000.0,
        annual_growth_rate_pct: 3.0,
        design_life_years: 20,
        subgrade_cbr_pct: 8.0,
        hma_surface_in: 6.0,
        base_course_in: 12.0,
        subbase_in: 12.0,
        drainage_coeff: 1.0,
        locked: false,
      }),
    });
    await refreshHighwayInfraToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function openHydroGeoToolsModal() {
  const m = document.getElementById('hydro-geo-tools-modal');
  if (!m) return;
  const err = document.getElementById('hydro-geo-form-err');
  if (err) err.textContent = '';
  m.classList.add('open');
  await refreshHydroGeoToolsLists();
}

function closeHydroGeoToolsModal() {
  const m = document.getElementById('hydro-geo-tools-modal');
  if (m) m.classList.remove('open');
}

function renderHydroGeoList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      const err = document.getElementById('hydro-geo-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${item.id}`, { method: 'DELETE' });
        await refreshHydroGeoToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshHydroGeoToolsLists() {
  try {
    const [gd, tb, hp] = await Promise.all([
      apiJson('/api/studio/hydro-geo/gravity-dams'),
      apiJson('/api/studio/hydro-geo/tunnel-linings'),
      apiJson('/api/studio/hydro-geo/hydro-penstocks'),
    ]);
    renderHydroGeoList(
      'hg-gd-list',
      gd.items || [],
      x => `#${x.id} ${x.name} (${x.dam_category}) FS_s=${x.sliding_fs} FS_ot=${x.overturning_fs} e/B=${x.eccentricity_ratio} ${x.usace_compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/hydro-geo/gravity-dams',
    );
    renderHydroGeoList(
      'hg-tb-list',
      tb.items || [],
      x => `#${x.id} ${x.name} (${x.tunnel_category}) N=${x.hoop_thrust_kn_per_m}kN/m M=${x.ovalization_moment_knm_per_m}kNm/m e/t=${x.eccentricity_ratio} ${x.ita_aci_compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/hydro-geo/tunnel-linings',
    );
    renderHydroGeoList(
      'hg-hp-list',
      hp.items || [],
      x => `#${x.id} ${x.name} (${x.turbine_type}) P=${x.electrical_power_mw}MW dH=${x.joukowsky_surge_head_m}m DC=${x.hoop_stress_dc_ratio} ${x.asce79_compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/hydro-geo/hydro-penstocks',
    );
  } catch (e) {
    const err = document.getElementById('hydro-geo-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitHgAddGd() {
  const err = document.getElementById('hydro-geo-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('hg-gd-name')?.value || '').trim();
  const dam_category = document.getElementById('hg-gd-cat')?.value || 'high_hazard_concrete';
  try {
    await apiJson('/api/studio/hydro-geo/gravity-dams', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        dam_category,
        dam_height_m: 40.0,
        crest_width_m: 6.0,
        base_width_m: 32.0,
        headwater_depth_m: 36.0,
        tailwater_depth_m: 4.0,
        concrete_unit_weight_kn_m3: 24.0,
        base_friction_angle_deg: 38.0,
        base_cohesion_kpa: 150.0,
        drainage_gallery_efficiency: 0.50,
        foundation_bearing_capacity_kpa: 3500.0,
        locked: false,
      }),
    });
    await refreshHydroGeoToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitHgAddTb() {
  const err = document.getElementById('hydro-geo-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('hg-tb-name')?.value || '').trim();
  const tunnel_category = document.getElementById('hg-tb-cat')?.value || 'metro_transit_tbm';
  try {
    await apiJson('/api/studio/hydro-geo/tunnel-linings', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        tunnel_category,
        internal_diameter_m: 6.0,
        segment_thickness_m: 0.35,
        overburden_depth_m: 25.0,
        groundwater_head_m: 15.0,
        soil_unit_weight_kn_m3: 20.0,
        earth_pressure_k0: 0.65,
        ground_modulus_mpa: 120.0,
        concrete_fc_mpa: 50.0,
        locked: false,
      }),
    });
    await refreshHydroGeoToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitHgAddHp() {
  const err = document.getElementById('hydro-geo-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('hg-hp-name')?.value || '').trim();
  const turbine_type = document.getElementById('hg-hp-type')?.value || 'francis_reaction';
  try {
    await apiJson('/api/studio/hydro-geo/hydro-penstocks', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        turbine_type,
        gross_head_m: 180.0,
        design_flow_m3s: 35.0,
        penstock_diameter_m: 3.2,
        penstock_length_m: 600.0,
        wall_thickness_mm: 24.0,
        steel_yield_mpa: 355.0,
        roughness_mm: 0.045,
        valve_closure_time_s: 12.0,
        turbine_efficiency: 0.92,
        generator_efficiency: 0.97,
        locked: false,
      }),
    });
    await refreshHydroGeoToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function openOffshoreGeoToolsModal() {
  const m = document.getElementById('offshore-geo-tools-modal');
  if (!m) return;
  const err = document.getElementById('offshore-geo-form-err');
  if (err) err.textContent = '';
  m.classList.add('open');
  await refreshOffshoreGeoToolsLists();
}

function closeOffshoreGeoToolsModal() {
  const m = document.getElementById('offshore-geo-tools-modal');
  if (m) m.classList.remove('open');
}

function renderOffshoreGeoList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      const err = document.getElementById('offshore-geo-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${item.id}`, { method: 'DELETE' });
        await refreshOffshoreGeoToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshOffshoreGeoToolsLists() {
  try {
    const [ow, sp, gt] = await Promise.all([
      apiJson('/api/studio/offshore-geo/monopiles'),
      apiJson('/api/studio/offshore-geo/subsea-pipelines'),
      apiJson('/api/studio/offshore-geo/geothermal-plants'),
    ]);
    renderOffshoreGeoList(
      'og-ow-list',
      ow.items || [],
      x => `#${x.id} ${x.name} (${x.foundation_class}) M=${x.mudline_moment_knm}kNm DC=${x.mudline_dc_ratio} FS=${x.geotech_overturning_fs} f=${x.natural_freq_hz}Hz ${x.dnv_compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/offshore-geo/monopiles',
    );
    renderOffshoreGeoList(
      'og-sp-list',
      sp.items || [],
      x => `#${x.id} ${x.name} (${x.service_class}) Pc=${x.collapse_pressure_mpa}MPa DC_b=${x.burst_dc_ratio} DC_c=${x.collapse_dc_ratio} FS=${x.on_bottom_stability_fs} ${x.dnv_f101_compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/offshore-geo/subsea-pipelines',
    );
    renderOffshoreGeoList(
      'og-gt-list',
      gt.items || [],
      x => `#${x.id} ${x.name} (${x.cycle_type}) P=${x.net_electrical_mw}MW eta=${x.net_thermal_efficiency_pct}% DC=${x.casing_dc_ratio} ${x.geothermal_compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/offshore-geo/geothermal-plants',
    );
  } catch (e) {
    const err = document.getElementById('offshore-geo-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitOgAddOw() {
  const err = document.getElementById('offshore-geo-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('og-ow-name')?.value || '').trim();
  const foundation_class = document.getElementById('og-ow-class')?.value || 'monopile_fixed';
  try {
    await apiJson('/api/studio/offshore-geo/monopiles', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        foundation_class,
        water_depth_m: 35.0,
        hub_height_m: 120.0,
        pile_diameter_m: 8.5,
        wall_thickness_mm: 90.0,
        embedment_depth_m: 35.0,
        sig_wave_height_m: 7.5,
        wave_period_s: 11.0,
        rotor_thrust_kn: 1800.0,
        steel_yield_mpa: 355.0,
        soil_undrained_su_kpa: 110.0,
        locked: false,
      }),
    });
    await refreshOffshoreGeoToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitOgAddSp() {
  const err = document.getElementById('offshore-geo-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('og-sp-name')?.value || '').trim();
  const service_class = document.getElementById('og-sp-class')?.value || 'export_gas_trunkline';
  try {
    await apiJson('/api/studio/offshore-geo/subsea-pipelines', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        service_class,
        outer_diameter_mm: 610.0,
        wall_thickness_mm: 22.0,
        water_depth_m: 350.0,
        internal_pressure_mpa: 16.0,
        steel_smys_mpa: 450.0,
        concrete_coating_mm: 60.0,
        seabed_current_ms: 0.75,
        soil_friction_mu: 0.60,
        locked: false,
      }),
    });
    await refreshOffshoreGeoToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitOgAddGt() {
  const err = document.getElementById('offshore-geo-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('og-gt-name')?.value || '').trim();
  const cycle_type = document.getElementById('og-gt-cycle')?.value || 'double_flash_steam';
  try {
    await apiJson('/api/studio/offshore-geo/geothermal-plants', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        cycle_type,
        well_depth_m: 2600.0,
        reservoir_temp_c: 260.0,
        reinjection_temp_c: 100.0,
        mass_flow_kg_s: 150.0,
        wellhead_pressure_mpa: 6.5,
        casing_od_mm: 244.5,
        casing_thickness_mm: 11.99,
        casing_yield_mpa: 552.0,
        ambient_temp_c: 15.0,
        locked: false,
      }),
    });
    await refreshOffshoreGeoToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function openMiningProcessingToolsModal() {
  const m = document.getElementById('mining-processing-tools-modal');
  if (!m) return;
  const err = document.getElementById('mining-processing-form-err');
  if (err) err.textContent = '';
  m.classList.add('open');
  await refreshMiningProcessingToolsLists();
}

function closeMiningProcessingToolsModal() {
  const m = document.getElementById('mining-processing-tools-modal');
  if (m) m.classList.remove('open');
}

function renderMiningProcessingList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      const err = document.getElementById('mining-processing-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${item.id}`, { method: 'DELETE' });
        await refreshMiningProcessingToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshMiningProcessingToolsLists() {
  try {
    const [ts, mv, mc] = await Promise.all([
      apiJson('/api/studio/mining-processing/tailings-embankments'),
      apiJson('/api/studio/mining-processing/mine-ventilations'),
      apiJson('/api/studio/mining-processing/ore-comminutions'),
    ]);
    renderMiningProcessingList(
      'mp-ts-list',
      ts.items || [],
      x => `#${x.id} ${x.name} (${x.raise_method}) FS=${x.fs_static}/${x.fs_seismic} q=${x.seepage_m3_day_m}m3/d/m ${x.compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/mining-processing/tailings-embankments',
    );
    renderMiningProcessingList(
      'mp-mv-list',
      mv.items || [],
      x => `#${x.id} ${x.name} (${x.airway_type}) v=${x.air_velocity_m_s}m/s dP=${x.total_pressure_pa}Pa P=${x.fan_shaft_power_kw}kW ${x.compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/mining-processing/mine-ventilations',
    );
    renderMiningProcessingList(
      'mp-mc-list',
      mc.items || [],
      x => `#${x.id} ${x.name} (${x.circuit_type}) W=${x.specific_energy_kwh_t}kWh/t U=${x.motor_utilization} Nc=${x.critical_speed_rpm}rpm ${x.compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/mining-processing/ore-comminutions',
    );
  } catch (e) {
    const err = document.getElementById('mining-processing-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitMpAddTs() {
  const err = document.getElementById('mining-processing-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('mp-ts-name')?.value || '').trim();
  const raise_method = document.getElementById('mp-ts-method')?.value || 'downstream';
  try {
    await apiJson('/api/studio/mining-processing/tailings-embankments', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        raise_method,
        embankment_height_m: 40.0,
        downstream_slope_h_to_v: 3.0,
        crest_width_m: 12.0,
        friction_angle_deg: 32.0,
        cohesion_kpa: 10.0,
        unit_weight_kn_m3: 19.0,
        pore_pressure_ratio_ru: 0.20,
        seismic_coeff_kh: 0.10,
        beach_width_m: 150.0,
        hydraulic_conductivity_m_s: 1e-6,
        locked: false,
      }),
    });
    await refreshMiningProcessingToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitMpAddMv() {
  const err = document.getElementById('mining-processing-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('mp-mv-name')?.value || '').trim();
  const airway_type = document.getElementById('mp-mv-type')?.value || 'shotcrete_main_drift';
  try {
    await apiJson('/api/studio/mining-processing/mine-ventilations', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        airway_type,
        airflow_m3_s: 120.0,
        airway_length_m: 800.0,
        cross_section_area_m2: 24.0,
        perimeter_m: 20.0,
        atkinson_k_kg_m3: 0.008,
        air_density_kg_m3: 1.25,
        shock_loss_factor_x: 1.5,
        fan_total_efficiency: 0.78,
        diesel_fleet_kw: 1200.0,
        locked: false,
      }),
    });
    await refreshMiningProcessingToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitMpAddMc() {
  const err = document.getElementById('mining-processing-form-err');
  if (err) err.textContent = '';
  const name = (document.getElementById('mp-mc-name')?.value || '').trim();
  const circuit_type = document.getElementById('mp-mc-type')?.value || 'ball_mill_closed';
  try {
    await apiJson('/api/studio/mining-processing/ore-comminutions', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        circuit_type,
        throughput_tph: 850.0,
        bond_work_index_kwh_t: 14.5,
        feed_f80_um: 2500.0,
        product_p80_um: 106.0,
        mill_diameter_m: 7.0,
        mill_speed_rpm: 12.0,
        installed_motor_kw: 12000.0,
        drivetrain_efficiency: 0.94,
        circulating_load_pct: 250.0,
        locked: false,
      }),
    });
    await refreshMiningProcessingToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function openCryoVesselFlareToolsModal() {
  const m = document.getElementById('cryo-vessel-flare-tools-modal');
  if (!m) return;
  const err = document.getElementById('cryo-vessel-flare-form-err');
  if (err) err.textContent = '';
  m.classList.add('open');
  await refreshCryoVesselFlareToolsLists();
}

function closeCryoVesselFlareToolsModal() {
  const m = document.getElementById('cryo-vessel-flare-tools-modal');
  if (m) m.classList.remove('open');
}

function renderCryoVesselFlareList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      if (!Number.isSafeInteger(item.id) || item.id <= 0) return;
      const err = document.getElementById('cryo-vessel-flare-form-err');
      if (err) err.textContent = '';
      delBtn.disabled = true;
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(String(item.id))}`, { method: 'DELETE' });
        await refreshCryoVesselFlareToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      } finally {
        delBtn.disabled = false;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshCryoVesselFlareToolsLists() {
  try {
    const [ct, pv, fs] = await Promise.all([
      apiJson('/api/studio/cryo-vessel-flare/cryogenic-tanks'),
      apiJson('/api/studio/cryo-vessel-flare/pressure-vessels'),
      apiJson('/api/studio/cryo-vessel-flare/flare-stacks'),
    ]);
    renderCryoVesselFlareList(
      'cvf-ct-list',
      Array.isArray(ct) ? ct : (ct.items || []),
      x => `#${x.id} ${x.name} (${x.tank_type}) BOR=${x.boil_off_rate_pct_day}%/d Q=${x.heat_ingress_kw}kW P=${x.total_bottom_pressure_kpa}kPa ${x.compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/cryo-vessel-flare/cryogenic-tanks',
    );
    renderCryoVesselFlareList(
      'cvf-pv-list',
      Array.isArray(pv) ? pv : (pv.items || []),
      x => `#${x.id} ${x.name} (${x.head_type}) tmin=${x.min_total_wall_mm}mm MAWP=${x.mawp_mpa}MPa U=${x.wall_utilization} ${x.compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/cryo-vessel-flare/pressure-vessels',
    );
    renderCryoVesselFlareList(
      'cvf-fs-list',
      Array.isArray(fs) ? fs : (fs.items || []),
      x => `#${x.id} ${x.name} (${x.tip_type}) K=${x.radiation_kw_m2}kW/m2 M=${x.exit_mach} Lf=${x.flame_length_m}m ${x.compliant ? 'OK' : 'FAIL'}`,
      '/api/studio/cryo-vessel-flare/flare-stacks',
    );
  } catch (e) {
    const err = document.getElementById('cryo-vessel-flare-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitCvfAddCt() {
  const err = document.getElementById('cryo-vessel-flare-form-err');
  const btn = document.getElementById('cvf-ct-create-btn');
  if (err) err.textContent = '';
  const name = (document.getElementById('cvf-ct-name')?.value || '').trim();
  const tank_type = document.getElementById('cvf-ct-type')?.value || 'full_containment_lng';
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/cryo-vessel-flare/cryogenic-tanks', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        tank_type,
        inner_diameter_m: 80.0,
        liquid_height_m: 38.0,
        insulation_thickness_m: 1.0,
        insulation_k_w_mk: 0.032,
        ambient_temp_c: 25.0,
        design_pressure_kpa: 25.0,
        locked: false,
      }),
    });
    await refreshCryoVesselFlareToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitCvfAddPv() {
  const err = document.getElementById('cryo-vessel-flare-form-err');
  const btn = document.getElementById('cvf-pv-create-btn');
  if (err) err.textContent = '';
  const name = (document.getElementById('cvf-pv-name')?.value || '').trim();
  const head_type = document.getElementById('cvf-pv-head')?.value || 'ellipsoidal_2to1';
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/cryo-vessel-flare/pressure-vessels', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        head_type,
        inside_diameter_m: 2.4,
        tangent_length_m: 8.0,
        design_pressure_mpa: 2.5,
        allowable_stress_mpa: 138.0,
        joint_efficiency: 1.0,
        corrosion_allowance_mm: 3.0,
        nominal_wall_mm: 30.0,
        locked: false,
      }),
    });
    await refreshCryoVesselFlareToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitCvfAddFs() {
  const err = document.getElementById('cryo-vessel-flare-form-err');
  const btn = document.getElementById('cvf-fs-create-btn');
  if (err) err.textContent = '';
  const name = (document.getElementById('cvf-fs-name')?.value || '').trim();
  const tip_type = document.getElementById('cvf-fs-tip')?.value || 'pipe_flare';
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/cryo-vessel-flare/flare-stacks', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        tip_type,
        mass_flow_kg_s: 25.0,
        molecular_weight_kg_kmol: 28.0,
        lower_heating_value_mj_kg: 46.0,
        gas_temp_k: 350.0,
        tip_diameter_m: 1.2,
        stack_height_m: 85.0,
        sterile_radius_m: 120.0,
        max_radiation_kw_m2: 4.73,
        wind_speed_m_s: 9.0,
        locked: false,
      }),
    });
    await refreshCryoVesselFlareToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (btn) btn.disabled = false;
  }
}

function openNuclearShieldingToolsModal() {
  const m = document.getElementById('nuclear-shielding-tools-modal');
  if (!m) return;
  const err = document.getElementById('nuclear-shielding-form-err');
  if (err) err.textContent = '';
  m.classList.add('open');
  refreshNuclearShieldingToolsLists();
}

function closeNuclearShieldingToolsModal() {
  const m = document.getElementById('nuclear-shielding-tools-modal');
  if (m) m.classList.remove('open');
}

function renderNsList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const span = document.createElement('span');
    span.textContent = formatter(item);
    const del = document.createElement('button');
    del.type = 'button';
    del.textContent = 'Del';
    del.addEventListener('click', async () => {
      const err = document.getElementById('nuclear-shielding-form-err');
      if (err) err.textContent = '';
      if (!Number.isSafeInteger(item.id) || item.id <= 0) return;
      if (del.disabled) return;
      del.disabled = true;
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(String(item.id))}`, { method: 'DELETE' });
        await refreshNuclearShieldingToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      } finally {
        del.disabled = false;
      }
    });
    row.appendChild(span);
    row.appendChild(del);
    box.appendChild(row);
  }
}

async function refreshNuclearShieldingToolsLists() {
  try {
    const [ncs, sfs, rss] = await Promise.all([
      apiJson('/api/studio/nuclear-shielding/containments'),
      apiJson('/api/studio/nuclear-shielding/spent-fuel-pools'),
      apiJson('/api/studio/nuclear-shielding/radiation-shields'),
    ]);
    renderNsList(
      'ns-nc-list',
      ncs,
      x => `#${x.id} ${x.name} (${x.containment_type}, net=${x.net_hoop_stress_mpa}MPa, V=${x.free_volume_m3}m3, ${x.compliant ? 'OK' : 'CHECK'})`,
      '/api/studio/nuclear-shielding/containments'
    );
    renderNsList(
      'ns-sf-list',
      sfs,
      x => `#${x.id} ${x.name} (${x.pool_type}, tboil=${x.time_to_boil_hr}h, dQ=${x.cooling_margin_mw}MW, ${x.compliant ? 'OK' : 'CHECK'})`,
      '/api/studio/nuclear-shielding/spent-fuel-pools'
    );
    renderNsList(
      'ns-rs-list',
      rss,
      x => `#${x.id} ${x.name} (${x.shield_material}, H=${x.shielded_dose_usv_hr}uSv/h, TVL=${x.tvl_cm}cm, ${x.compliant ? 'OK' : 'CHECK'})`,
      '/api/studio/nuclear-shielding/radiation-shields'
    );
  } catch (e) {
    const err = document.getElementById('nuclear-shielding-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitNsAddNc() {
  const err = document.getElementById('nuclear-shielding-form-err');
  const btn = document.getElementById('ns-nc-create-btn');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const name = (document.getElementById('ns-nc-name')?.value || '').trim();
  const containment_type = document.getElementById('ns-nc-type')?.value || 'prestressed_concrete_dry';
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/nuclear-shielding/containments', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify((() => {
        const defaultsByType = {
          prestressed_concrete_dry: { inside_diameter_m: 42.0, cylinder_height_m: 45.0, wall_thickness_m: 1.2, design_pressure_kpa: 415.0, prestress_compression_mpa: 9.0, liner_leak_rate_pct_day: 0.08, seismic_pga_g: 0.30 },
          free_standing_steel: { inside_diameter_m: 40.0, cylinder_height_m: 45.0, wall_thickness_m: 0.045, design_pressure_kpa: 280.0, prestress_compression_mpa: 0.0, liner_leak_rate_pct_day: 0.08, seismic_pga_g: 0.30 },
          ice_condenser_concrete: { inside_diameter_m: 36.0, cylinder_height_m: 40.0, wall_thickness_m: 1.0, design_pressure_kpa: 80.0, prestress_compression_mpa: 0.0, liner_leak_rate_pct_day: 0.20, seismic_pga_g: 0.30 },
          boiling_water_mark_iii: { inside_diameter_m: 38.0, cylinder_height_m: 42.0, wall_thickness_m: 1.0, design_pressure_kpa: 75.0, prestress_compression_mpa: 0.0, liner_leak_rate_pct_day: 0.20, seismic_pga_g: 0.25 },
        };
        const d = defaultsByType[containment_type] || defaultsByType.prestressed_concrete_dry;
        return { name, containment_type, ...d, locked: false };
      })()),
    });
    await refreshNuclearShieldingToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitNsAddSf() {
  const err = document.getElementById('nuclear-shielding-form-err');
  const btn = document.getElementById('ns-sf-create-btn');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const name = (document.getElementById('ns-sf-name')?.value || '').trim();
  const pool_type = document.getElementById('ns-sf-type')?.value || 'pwr_borated_pool';
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/nuclear-shielding/spent-fuel-pools', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        pool_type,
        pool_length_m: 14.0,
        pool_width_m: 10.0,
        water_depth_m: 12.5,
        decay_heat_mw: 6.5,
        cooling_capacity_mw: 10.0,
        bulk_water_temp_c: 38.0,
        submergence_above_fuel_m: 7.2,
        locked: false,
      }),
    });
    await refreshNuclearShieldingToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitNsAddRs() {
  const err = document.getElementById('nuclear-shielding-form-err');
  const btn = document.getElementById('ns-rs-create-btn');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const name = (document.getElementById('ns-rs-name')?.value || '').trim();
  const shield_material = document.getElementById('ns-rs-mat')?.value || 'ordinary_concrete';
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/nuclear-shielding/radiation-shields', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        shield_material,
        source_activity_tbq: 50.0,
        gamma_energy_mev: 1.25,
        shield_thickness_cm: 165.0,
        standoff_distance_m: 4.0,
        occupancy_factor: 1.0,
        dose_limit_usv_hr: 2.5,
        locked: false,
      }),
    });
    await refreshNuclearShieldingToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (btn) btn.disabled = false;
  }
}

function openAerospaceLaunchToolsModal() {
  const m = document.getElementById('aerospace-launch-tools-modal');
  if (!m) return;
  const err = document.getElementById('aerospace-launch-form-err');
  if (err) err.textContent = '';
  m.classList.add('open');
  refreshAerospaceLaunchToolsLists().catch(e => {
    if (err) err.textContent = e.message;
  });
}

function closeAerospaceLaunchToolsModal() {
  const m = document.getElementById('aerospace-launch-tools-modal');
  if (m) m.classList.remove('open');
}

function renderAlList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const span = document.createElement('span');
    span.textContent = formatter(item);
    const del = document.createElement('button');
    del.type = 'button';
    del.textContent = 'Del';
    del.setAttribute('aria-label', `Delete #${item.id} ${item.name}`);
    del.addEventListener('click', async () => {
      const err = document.getElementById('aerospace-launch-form-err');
      if (err) err.textContent = '';
      if (!Number.isSafeInteger(item.id) || item.id <= 0) return;
      if (del.disabled) return;
      del.disabled = true;
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(String(item.id))}`, { method: 'DELETE' });
        await refreshAerospaceLaunchToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      } finally {
        del.disabled = false;
      }
    });
    row.appendChild(span);
    row.appendChild(del);
    box.appendChild(row);
  }
}

async function refreshAerospaceLaunchToolsLists() {
  try {
    const [lps, wts, tvs] = await Promise.all([
      apiJson('/api/studio/aerospace-launch/launch-pads'),
      apiJson('/api/studio/aerospace-launch/wind-tunnels'),
      apiJson('/api/studio/aerospace-launch/tvac-chambers'),
    ]);
    renderAlList(
      'al-lp-list',
      lps,
      x => `#${x.id} ${x.name} (${x.pad_type}, OASPL=${x.oaspl_db}dB, Z=${x.scaled_distance_m_kg13}, ${x.compliant ? 'OK' : 'CHECK'})`,
      '/api/studio/aerospace-launch/launch-pads'
    );
    renderAlList(
      'al-wt-list',
      wts,
      x => `#${x.id} ${x.name} (${x.tunnel_type}, M=${x.mach_number}, q=${x.dynamic_pressure_kpa}kPa, ${x.compliant ? 'OK' : 'CHECK'})`,
      '/api/studio/aerospace-launch/wind-tunnels'
    );
    renderAlList(
      'al-tv-list',
      tvs,
      x => `#${x.id} ${x.name} (${x.chamber_type}, SF=${x.buckling_sf}, Qrad=${x.radiative_load_kw}kW, ${x.compliant ? 'OK' : 'CHECK'})`,
      '/api/studio/aerospace-launch/tvac-chambers'
    );
  } catch (e) {
    const err = document.getElementById('aerospace-launch-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitAlAddLp() {
  const err = document.getElementById('aerospace-launch-form-err');
  const btn = document.getElementById('al-lp-create-btn');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const name = (document.getElementById('al-lp-name')?.value || '').trim();
  const pad_type = document.getElementById('al-lp-type')?.value || 'orbital_heavy_lift';
  if (!name) {
    if (err) err.textContent = 'Name is required.';
    return;
  }
  if (btn) btn.disabled = true;
  try {
    const defaultsByType = {
      orbital_heavy_lift: { engine_thrust_mn: 35.0, exhaust_velocity_m_s: 3100.0, nozzle_exit_area_m2: 22.0, trench_area_m2: 260.0, deluge_flow_m3_s: 22.0, standoff_distance_m: 1500.0, tnt_equiv_tonnes: 200.0 },
      medium_lift_pad: { engine_thrust_mn: 8.0, exhaust_velocity_m_s: 3000.0, nozzle_exit_area_m2: 6.0, trench_area_m2: 60.0, deluge_flow_m3_s: 5.0, standoff_distance_m: 1000.0, tnt_equiv_tonnes: 80.0 },
      small_sat_pad: { engine_thrust_mn: 1.2, exhaust_velocity_m_s: 2950.0, nozzle_exit_area_m2: 1.0, trench_area_m2: 8.0, deluge_flow_m3_s: 0.5, standoff_distance_m: 600.0, tnt_equiv_tonnes: 15.0 },
      vertical_landing_pad: { engine_thrust_mn: 2.5, exhaust_velocity_m_s: 2800.0, nozzle_exit_area_m2: 1.5, trench_area_m2: 10.0, deluge_flow_m3_s: 0.0, standoff_distance_m: 600.0, tnt_equiv_tonnes: 15.0 },
    };
    const d = Object.hasOwn(defaultsByType, pad_type) ? defaultsByType[pad_type] : defaultsByType.orbital_heavy_lift;
    await apiJson('/api/studio/aerospace-launch/launch-pads', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, pad_type, ...d, locked: false }),
    });
    await refreshAerospaceLaunchToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitAlAddWt() {
  const err = document.getElementById('aerospace-launch-form-err');
  const btn = document.getElementById('al-wt-create-btn');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const name = (document.getElementById('al-wt-name')?.value || '').trim();
  const tunnel_type = document.getElementById('al-wt-type')?.value || 'subsonic_closed_return';
  if (!name) {
    if (err) err.textContent = 'Name is required.';
    return;
  }
  if (btn) btn.disabled = true;
  try {
    const defaultsByType = {
      subsonic_closed_return: { test_width_m: 3.0, test_height_m: 2.5, mach_number: 0.30, stagnation_pressure_kpa: 101.325, stagnation_temp_k: 300.0, contraction_ratio: 9.0, diffuser_recovery: 0.80, model_frontal_area_m2: 0.25 },
      transonic_slotted_wall: { test_width_m: 2.5, test_height_m: 2.5, mach_number: 0.95, stagnation_pressure_kpa: 150.0, stagnation_temp_k: 310.0, contraction_ratio: 8.0, diffuser_recovery: 0.75, model_frontal_area_m2: 0.20 },
      supersonic_blowdown: { test_width_m: 1.2, test_height_m: 1.2, mach_number: 2.5, stagnation_pressure_kpa: 800.0, stagnation_temp_k: 350.0, contraction_ratio: 6.0, diffuser_recovery: 0.45, model_frontal_area_m2: 0.06 },
      hypersonic_arc_jet: { test_width_m: 1.0, test_height_m: 1.0, mach_number: 6.0, stagnation_pressure_kpa: 2500.0, stagnation_temp_k: 1200.0, contraction_ratio: 8.0, diffuser_recovery: 0.30, model_frontal_area_m2: 0.05 },
    };
    const d = Object.hasOwn(defaultsByType, tunnel_type) ? defaultsByType[tunnel_type] : defaultsByType.subsonic_closed_return;
    await apiJson('/api/studio/aerospace-launch/wind-tunnels', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, tunnel_type, ...d, locked: false }),
    });
    await refreshAerospaceLaunchToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitAlAddTv() {
  const err = document.getElementById('aerospace-launch-form-err');
  const btn = document.getElementById('al-tv-create-btn');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const name = (document.getElementById('al-tv-name')?.value || '').trim();
  const chamber_type = document.getElementById('al-tv-type')?.value || 'large_spacecraft_tvac';
  if (!name) {
    if (err) err.textContent = 'Name is required.';
    return;
  }
  if (btn) btn.disabled = true;
  try {
    const defaultsByType = {
      large_spacecraft_tvac: { inside_diameter_m: 4.0, cylinder_length_m: 6.0, target_pressure_pa: 1.0e-4, shroud_temp_k: 80.0, wall_emissivity: 0.85, pumping_speed_l_s: 100000.0, outgassing_flux_pa_m3_s_m2: 1.0e-6, shell_thickness_mm: 16.0, stiffener_spacing_m: 1.5 },
      small_sat_tvac: { inside_diameter_m: 2.0, cylinder_length_m: 3.0, target_pressure_pa: 1.0e-4, shroud_temp_k: 80.0, wall_emissivity: 0.85, pumping_speed_l_s: 50000.0, outgassing_flux_pa_m3_s_m2: 1.0e-6, shell_thickness_mm: 10.0, stiffener_spacing_m: 1.0 },
      solar_simulator_tvac: { inside_diameter_m: 3.0, cylinder_length_m: 4.5, target_pressure_pa: 1.0e-4, shroud_temp_k: 77.0, wall_emissivity: 0.90, pumping_speed_l_s: 120000.0, outgassing_flux_pa_m3_s_m2: 5.0e-7, shell_thickness_mm: 14.0, stiffener_spacing_m: 1.2 },
    };
    const d = Object.hasOwn(defaultsByType, chamber_type) ? defaultsByType[chamber_type] : defaultsByType.large_spacecraft_tvac;
    await apiJson('/api/studio/aerospace-launch/tvac-chambers', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, chamber_type, ...d, locked: false }),
    });
    await refreshAerospaceLaunchToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (btn) btn.disabled = false;
  }
}

function openSemiconductorFabToolsModal() {
  const m = document.getElementById('modal-p101');
  if (!m) return;
  const err = document.getElementById('p101-form-err');
  if (err) err.textContent = '';
  m.classList.add('open');
  const firstInput = document.getElementById('p101-ul-name');
  if (firstInput) firstInput.focus();
  refreshSemiconductorFabToolsLists();
}

function closeSemiconductorFabToolsModal() {
  const m = document.getElementById('modal-p101');
  if (m) m.classList.remove('open');
  const openBtn = document.getElementById('btn-p101-open');
  if (openBtn) openBtn.focus();
}

function renderP101List(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Del';
    delBtn.setAttribute('aria-label', 'Delete ' + (item.name || ('#' + item.id)));
    delBtn.addEventListener('click', async () => {
      if (delBtn.disabled) return;
      delBtn.disabled = true;
      const err = document.getElementById('p101-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(deleteBase + '/' + encodeURIComponent(item.id), { method: 'DELETE' });
        await refreshSemiconductorFabToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      } finally {
        delBtn.disabled = false;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshSemiconductorFabToolsLists() {
  try {
    const [uls, vfs, exs] = await Promise.all([
      apiJson('/api/studio/semiconductor-fab/upw-loops'),
      apiJson('/api/studio/semiconductor-fab/lithography-pedestals'),
      apiJson('/api/studio/semiconductor-fab/exhaust-scrubbers'),
    ]);
    renderP101List(
      'p101-ul-list',
      uls,
      x => '#' + x.id + ' ' + x.name + ' [' + x.piping_material + '] v=' + x.velocity_m_s + 'm/s dP=' + x.pressure_drop_kpa + 'kPa L/D=' + x.dead_leg_ratio + (x.upw_compliant ? ' OK' : ' FAIL'),
      '/api/studio/semiconductor-fab/upw-loops'
    );
    renderP101List(
      'p101-vf-list',
      vfs,
      x => '#' + x.id + ' ' + x.name + ' [' + x.vc_class + '] fn=' + x.natural_freq_hz + 'Hz Tr=' + x.transmissibility + ' v=' + x.transmitted_um_s + 'um/s' + (x.vc_compliant ? ' OK' : ' FAIL'),
      '/api/studio/semiconductor-fab/lithography-pedestals'
    );
    renderP101List(
      'p101-ex-list',
      exs,
      x => '#' + x.id + ' ' + x.name + ' [' + x.exhaust_stream + '] vg=' + x.superficial_gas_velocity_m_s + 'm/s eff=' + x.removal_efficiency_pct + '%' + (x.scrubber_compliant ? ' OK' : ' FAIL'),
      '/api/studio/semiconductor-fab/exhaust-scrubbers'
    );
  } catch (e) {
    const err = document.getElementById('p101-form-err');
    if (err) err.textContent = e.message;
  }
}

async function submitP101AddUl() {
  const err = document.getElementById('p101-form-err');
  const btn = document.getElementById('p101-ul-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const name = (document.getElementById('p101-ul-name')?.value || '').trim();
  const piping_material = document.getElementById('p101-ul-mat')?.value || 'pvdf_hp';
  if (!name) {
    if (err) err.textContent = 'Name is required.';
    return;
  }
  if (btn) btn.disabled = true;
  try {
    const defaultsByMat = {
      pvdf_hp: { loop_flow_m3_h: 40.0, pipe_inner_diameter_mm: 80.0, loop_length_m: 300.0, water_temp_c: 22.0, max_dead_leg_mm: 12.0, branch_diameter_mm: 20.0, resistivity_mohm_cm: 18.24, toc_ppb: 0.45 },
      pfa_hp: { loop_flow_m3_h: 25.0, pipe_inner_diameter_mm: 63.0, loop_length_m: 220.0, water_temp_c: 22.0, max_dead_leg_mm: 10.0, branch_diameter_mm: 20.0, resistivity_mohm_cm: 18.25, toc_ppb: 0.30 },
      electropolished_316l: { loop_flow_m3_h: 45.0, pipe_inner_diameter_mm: 80.0, loop_length_m: 260.0, water_temp_c: 75.0, max_dead_leg_mm: 15.0, branch_diameter_mm: 25.0, resistivity_mohm_cm: 18.22, toc_ppb: 0.50 },
    };
    const d = Object.hasOwn(defaultsByMat, piping_material) ? defaultsByMat[piping_material] : defaultsByMat.pvdf_hp;
    await apiJson('/api/studio/semiconductor-fab/upw-loops', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, piping_material, ...d, locked: false }),
    });
    await refreshSemiconductorFabToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP101AddVf() {
  const err = document.getElementById('p101-form-err');
  const btn = document.getElementById('p101-vf-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const name = (document.getElementById('p101-vf-name')?.value || '').trim();
  const vc_class = document.getElementById('p101-vf-vc')?.value || 'vc_g';
  if (!name) {
    if (err) err.textContent = 'Name is required.';
    return;
  }
  if (btn) btn.disabled = true;
  try {
    const defaultsByVc = {
      vc_d: { tool_mass_kg: 12000.0, isolator_stiffness_kn_m: 2000.0, damping_ratio: 0.10, floor_vibration_um_s: 20.0, disturbance_freq_hz: 12.0, waffle_slab_depth_m: 1.0, column_span_m: 7.2 },
      vc_e: { tool_mass_kg: 15000.0, isolator_stiffness_kn_m: 1600.0, damping_ratio: 0.08, floor_vibration_um_s: 15.0, disturbance_freq_hz: 12.0, waffle_slab_depth_m: 1.1, column_span_m: 7.2 },
      vc_f: { tool_mass_kg: 16000.0, isolator_stiffness_kn_m: 1400.0, damping_ratio: 0.08, floor_vibration_um_s: 12.0, disturbance_freq_hz: 12.0, waffle_slab_depth_m: 1.2, column_span_m: 7.2 },
      vc_g: { tool_mass_kg: 18000.0, isolator_stiffness_kn_m: 1200.0, damping_ratio: 0.08, floor_vibration_um_s: 12.0, disturbance_freq_hz: 12.0, waffle_slab_depth_m: 1.2, column_span_m: 7.2 },
    };
    const d = Object.hasOwn(defaultsByVc, vc_class) ? defaultsByVc[vc_class] : defaultsByVc.vc_g;
    await apiJson('/api/studio/semiconductor-fab/lithography-pedestals', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, vc_class, ...d, locked: false }),
    });
    await refreshSemiconductorFabToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP101AddEx() {
  const err = document.getElementById('p101-form-err');
  const btn = document.getElementById('p101-ex-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const name = (document.getElementById('p101-ex-name')?.value || '').trim();
  const exhaust_stream = document.getElementById('p101-ex-stream')?.value || 'solvent_voc';
  if (!name) {
    if (err) err.textContent = 'Name is required.';
    return;
  }
  if (btn) btn.disabled = true;
  try {
    const defaultsByStream = {
      solvent_voc: { gas_flow_m3_h: 36000.0, column_diameter_m: 2.6, packing_height_m: 4.0, htu_m: 0.65, liquid_recirc_l_min: 1200.0, inlet_conc_ppm: 1500.0, lfl_ppm: 20000.0, absorption_factor: 4.0, thermal_pou_abatement: false },
      acid_corrosive: { gas_flow_m3_h: 45000.0, column_diameter_m: 3.0, packing_height_m: 4.5, htu_m: 0.60, liquid_recirc_l_min: 1500.0, inlet_conc_ppm: 800.0, lfl_ppm: 50000.0, absorption_factor: 4.0, thermal_pou_abatement: false },
      ammonia_alkaline: { gas_flow_m3_h: 30000.0, column_diameter_m: 2.4, packing_height_m: 4.0, htu_m: 0.55, liquid_recirc_l_min: 1000.0, inlet_conc_ppm: 500.0, lfl_ppm: 150000.0, absorption_factor: 4.0, thermal_pou_abatement: false },
      pyrophoric_silane: { gas_flow_m3_h: 12000.0, column_diameter_m: 1.6, packing_height_m: 3.5, htu_m: 0.50, liquid_recirc_l_min: 450.0, inlet_conc_ppm: 1000.0, lfl_ppm: 13700.0, absorption_factor: 4.0, thermal_pou_abatement: true },
    };
    const d = Object.hasOwn(defaultsByStream, exhaust_stream) ? defaultsByStream[exhaust_stream] : defaultsByStream.solvent_voc;
    await apiJson('/api/studio/semiconductor-fab/exhaust-scrubbers', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, exhaust_stream, ...d, locked: false }),
    });
    await refreshSemiconductorFabToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  } finally {
    if (btn) btn.disabled = false;
  }
}

function handleP102FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const m = document.getElementById('modal-p102');
  if (!m || !m.classList.contains('open')) return;
  const focusables = Array.from(m.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])'));
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (e.shiftKey && document.activeElement === first) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
}

function openBiopharmaGmpToolsModal() {
  const m = document.getElementById('modal-p102');
  if (!m) return;
  const err = document.getElementById('p102-form-err');
  if (err) err.textContent = '';
  m.classList.add('open');
  m.addEventListener('keydown', handleP102FocusTrap);
  const firstInput = document.getElementById('p102-bg-name');
  if (firstInput) firstInput.focus();
  refreshBiopharmaGmpToolsLists();
}

function closeBiopharmaGmpToolsModal() {
  const m = document.getElementById('modal-p102');
  if (!m || !m.classList.contains('open')) return;
  m.removeEventListener('keydown', handleP102FocusTrap);
  m.classList.remove('open');
  const openBtn = document.getElementById('btn-p102-open');
  if (openBtn) openBtn.focus();
}

function renderBiopharmaGmpList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.setAttribute('aria-label', `Delete ${item.name || item.id}`);
    delBtn.addEventListener('click', async () => {
      if (delBtn.disabled) return;
      delBtn.disabled = true;
      const err = document.getElementById('p102-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${item.id}`, { method: 'DELETE' });
        await refreshBiopharmaGmpToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
        delBtn.disabled = false;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshBiopharmaGmpToolsLists() {
  try {
    const [bgRes, wfRes, siRes] = await Promise.all([
      apiJson('/api/studio/biopharma-gmp/bioreactor-vessels'),
      apiJson('/api/studio/biopharma-gmp/wfi-still-loops'),
      apiJson('/api/studio/biopharma-gmp/sterile-isolators'),
    ]);
    renderBiopharmaGmpList(
      'p102-bg-list',
      Array.isArray(bgRes) ? bgRes : (bgRes?.bioreactor_vessels || []),
      x => `#${x.id} ${x.name} (${x.culture_type}, kLa=${Number(x.kla_h_inv).toFixed(1)}/h, vtip=${Number(x.impeller_tip_speed_m_s).toFixed(2)} m/s, ${x.gmp_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/biopharma-gmp/bioreactor-vessels'
    );
    renderBiopharmaGmpList(
      'p102-wf-list',
      Array.isArray(wfRes) ? wfRes : (wfRes?.wfi_still_loops || []),
      x => `#${x.id} ${x.name} (${x.sanitization_mode}, v=${Number(x.velocity_m_s).toFixed(2)} m/s, L/D=${Number(x.dead_leg_ratio).toFixed(2)}, ${x.wfi_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/biopharma-gmp/wfi-still-loops'
    );
    renderBiopharmaGmpList(
      'p102-si-list',
      Array.isArray(siRes) ? siRes : (siRes?.sterile_isolators || []),
      x => `#${x.id} ${x.name} (${x.isolator_mode}, v=${Number(x.udaf_velocity_m_s).toFixed(2)} m/s, CT=${Math.round(x.vhp_ct_ppm_min)}, ${x.isolator_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/biopharma-gmp/sterile-isolators'
    );
  } catch (e) {
    const err = document.getElementById('p102-form-err');
    if (err) err.textContent = e?.message || String(e);
  }
}

async function submitP102AddBg() {
  const err = document.getElementById('p102-form-err');
  const btn = document.getElementById('p102-bg-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const nameEl = document.getElementById('p102-bg-name');
  const name = (nameEl?.value || '').trim();
  const culture_type = document.getElementById('p102-bg-culture')?.value || 'mammalian_cho';
  if (!name) {
    if (err) err.textContent = 'Bioreactor name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (btn) btn.disabled = true;
  try {
    const defaultsByCulture = {
      mammalian_cho: { working_volume_m3: 2.0, vessel_diameter_m: 1.25, impeller_diameter_m: 0.45, agitation_rpm: 110.0, power_number_np: 1.8, sparge_rate_vvm: 0.05, cooling_capacity_kw: 15.0 },
      microbial_ecoli: { working_volume_m3: 1.0, vessel_diameter_m: 0.95, impeller_diameter_m: 0.35, agitation_rpm: 300.0, power_number_np: 5.0, sparge_rate_vvm: 1.0, cooling_capacity_kw: 60.0 },
      yeast_pichia: { working_volume_m3: 1.5, vessel_diameter_m: 1.1, impeller_diameter_m: 0.40, agitation_rpm: 240.0, power_number_np: 4.5, sparge_rate_vvm: 0.8, cooling_capacity_kw: 55.0 },
      single_use_perfusion: { working_volume_m3: 0.5, vessel_diameter_m: 0.8, impeller_diameter_m: 0.30, agitation_rpm: 120.0, power_number_np: 1.5, sparge_rate_vvm: 0.08, cooling_capacity_kw: 10.0 },
    };
    const d = Object.hasOwn(defaultsByCulture, culture_type) ? defaultsByCulture[culture_type] : defaultsByCulture.mammalian_cho;
    await apiJson('/api/studio/biopharma-gmp/bioreactor-vessels', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, culture_type, ...d, locked: false }),
    });
    await refreshBiopharmaGmpToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP102AddWf() {
  const err = document.getElementById('p102-form-err');
  const btn = document.getElementById('p102-wf-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const nameEl = document.getElementById('p102-wf-name');
  const name = (nameEl?.value || '').trim();
  const sanitization_mode = document.getElementById('p102-wf-mode')?.value || 'hot_self_sanitizing';
  if (!name) {
    if (err) err.textContent = 'WFI loop name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (btn) btn.disabled = true;
  try {
    const defaultsByMode = {
      hot_self_sanitizing: { still_capacity_l_h: 1500.0, med_effects: 6, loop_flow_m3_h: 12.0, pipe_inner_diameter_mm: 50.0, loop_length_m: 250.0, loop_temp_c: 82.0, max_dead_leg_mm: 35.0, branch_diameter_mm: 25.0, conductivity_us_cm: 0.95, toc_ppb: 180.0, endotoxin_eu_ml: 0.05 },
      ambient_ozonated: { still_capacity_l_h: 1500.0, med_effects: 6, loop_flow_m3_h: 12.0, pipe_inner_diameter_mm: 50.0, loop_length_m: 250.0, loop_temp_c: 22.0, max_dead_leg_mm: 35.0, branch_diameter_mm: 25.0, conductivity_us_cm: 0.85, toc_ppb: 150.0, endotoxin_eu_ml: 0.05 },
    };
    const d = Object.hasOwn(defaultsByMode, sanitization_mode) ? defaultsByMode[sanitization_mode] : defaultsByMode.hot_self_sanitizing;
    await apiJson('/api/studio/biopharma-gmp/wfi-still-loops', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, sanitization_mode, ...d, locked: false }),
    });
    await refreshBiopharmaGmpToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP102AddSi() {
  const err = document.getElementById('p102-form-err');
  const btn = document.getElementById('p102-si-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const nameEl = document.getElementById('p102-si-name');
  const name = (nameEl?.value || '').trim();
  const isolator_mode = document.getElementById('p102-si-mode')?.value || 'positive_aseptic';
  if (!name) {
    if (err) err.textContent = 'Sterile isolator name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (btn) btn.disabled = true;
  try {
    const defaultsByMode = {
      positive_aseptic: { chamber_volume_m3: 8.0, hepa_face_area_m2: 4.5, supply_airflow_m3_h: 7290.0, diff_pressure_pa: 25.0, hourly_leak_rate_pct: 0.15, vhp_conc_ppm: 350.0, vhp_dwell_min: 35.0, chamber_temp_c: 22.0 },
      negative_containment: { chamber_volume_m3: 6.0, hepa_face_area_m2: 3.5, supply_airflow_m3_h: 5670.0, diff_pressure_pa: -30.0, hourly_leak_rate_pct: 0.12, vhp_conc_ppm: 350.0, vhp_dwell_min: 35.0, chamber_temp_c: 22.0 },
    };
    const d = Object.hasOwn(defaultsByMode, isolator_mode) ? defaultsByMode[isolator_mode] : defaultsByMode.positive_aseptic;
    await apiJson('/api/studio/biopharma-gmp/sterile-isolators', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, isolator_mode, ...d, locked: false }),
    });
    await refreshBiopharmaGmpToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function handleP103FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const m = document.getElementById('modal-p103');
  if (!m || !m.classList.contains('open')) return;
  const focusables = Array.from(m.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])'));
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (!focusables.includes(document.activeElement)) {
    e.preventDefault();
    (e.shiftKey ? last : first).focus();
    return;
  }
  if (e.shiftKey && document.activeElement === first) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
}

function openColdChainFoodToolsModal() {
  const m = document.getElementById('modal-p103');
  if (!m) return;
  const err = document.getElementById('p103-form-err');
  if (err) err.textContent = '';
  m.classList.add('open');
  m.addEventListener('keydown', handleP103FocusTrap);
  const firstInput = document.getElementById('p103-am-name');
  if (firstInput) firstInput.focus();
  refreshColdChainFoodToolsLists();
}

function closeColdChainFoodToolsModal() {
  const m = document.getElementById('modal-p103');
  if (!m || !m.classList.contains('open')) return;
  m.removeEventListener('keydown', handleP103FocusTrap);
  m.classList.remove('open');
  const openBtn = document.getElementById('btn-p103-open');
  if (openBtn) openBtn.focus();
}

function renderColdChainFoodList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.setAttribute('aria-label', `Delete ${item.name || 'item'} (#${item.id})`);
    delBtn.addEventListener('click', async () => {
      if (delBtn.disabled) return;
      delBtn.disabled = true;
      const err = document.getElementById('p103-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(item.id)}`, { method: 'DELETE' });
        await refreshColdChainFoodToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
        delBtn.disabled = false;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshColdChainFoodToolsLists() {
  try {
    const [amRes, bfRes, cpRes] = await Promise.all([
      apiJson('/api/studio/cold-chain-food/ammonia-plants'),
      apiJson('/api/studio/cold-chain-food/blast-freezers'),
      apiJson('/api/studio/cold-chain-food/cip-skids'),
    ]);
    renderColdChainFoodList(
      'p103-am-list',
      Array.isArray(amRes) ? amRes : (amRes?.ammonia_plants || []),
      x => `#${x.id} ${x.name} (${x.refrigerant_type}, COP=${Number(x.actual_cop).toFixed(2)}, P=${Number(x.compressor_power_kw).toFixed(1)} kW, ${x.iiar_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/cold-chain-food/ammonia-plants'
    );
    renderColdChainFoodList(
      'p103-bf-list',
      Array.isArray(bfRes) ? bfRes : (bfRes?.blast_freezers || []),
      x => `#${x.id} ${x.name} (${x.insulation_type}, U=${Number(x.u_value_w_m2k).toFixed(3)}, Q=${Number(x.total_refrigeration_load_kw).toFixed(1)} kW, ${x.envelope_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/cold-chain-food/blast-freezers'
    );
    renderColdChainFoodList(
      'p103-cp-list',
      Array.isArray(cpRes) ? cpRes : (cpRes?.cip_skids || []),
      x => `#${x.id} ${x.name} (${x.circuit_type}, v=${Number(x.velocity_m_s).toFixed(2)} m/s, tau=${Number(x.wall_shear_pa).toFixed(2)} Pa, ${x.sanitary_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/cold-chain-food/cip-skids'
    );
  } catch (e) {
    const err = document.getElementById('p103-form-err');
    if (err) err.textContent = e?.message || String(e);
  }
}

async function submitP103AddAm() {
  const err = document.getElementById('p103-form-err');
  const btn = document.getElementById('p103-am-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const nameEl = document.getElementById('p103-am-name');
  const name = (nameEl?.value || '').trim();
  const refrigerant_type = document.getElementById('p103-am-refrig')?.value || 'ammonia_r717';
  if (!name) {
    if (err) err.textContent = 'Refrigeration plant name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (btn) btn.disabled = true;
  try {
    const defaultsByRefrig = {
      ammonia_r717: { cooling_capacity_kw: 1200.0, evaporating_temp_c: -25.0, condensing_temp_c: 35.0, charge_kg: 1800.0, machine_room_volume_m3: 600.0, emergency_ventilation_ach: 35.0, nh3_detector_setpoint_ppm: 25.0, relief_discharge_height_m: 5.0 },
      co2_r744_transcritical: { cooling_capacity_kw: 800.0, evaporating_temp_c: -10.0, condensing_temp_c: 35.0, charge_kg: 1200.0, machine_room_volume_m3: 500.0, emergency_ventilation_ach: 35.0, nh3_detector_setpoint_ppm: 4500.0, relief_discharge_height_m: 5.0 },
      ammonia_co2_cascade: { cooling_capacity_kw: 1500.0, evaporating_temp_c: -32.0, condensing_temp_c: 32.0, charge_kg: 1400.0, machine_room_volume_m3: 650.0, emergency_ventilation_ach: 35.0, nh3_detector_setpoint_ppm: 25.0, relief_discharge_height_m: 5.0 },
    };
    const d = Object.hasOwn(defaultsByRefrig, refrigerant_type) ? defaultsByRefrig[refrigerant_type] : defaultsByRefrig.ammonia_r717;
    await apiJson('/api/studio/cold-chain-food/ammonia-plants', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, refrigerant_type, ...d, locked: false }),
    });
    await refreshColdChainFoodToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP103AddBf() {
  const err = document.getElementById('p103-form-err');
  const btn = document.getElementById('p103-bf-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const nameEl = document.getElementById('p103-bf-name');
  const name = (nameEl?.value || '').trim();
  const insulation_type = document.getElementById('p103-bf-insul')?.value || 'pir_panel';
  if (!name) {
    if (err) err.textContent = 'Blast freezer name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (btn) btn.disabled = true;
  try {
    const defaultsByInsul = {
      pir_panel: { floor_area_m2: 400.0, clear_height_m: 8.0, interior_temp_c: -28.0, ambient_temp_c: 30.0, panel_thickness_mm: 180.0, product_throughput_kg_h: 2500.0, product_inlet_temp_c: 8.0, product_freezing_point_c: -1.5, infiltration_ach: 0.6, underfloor_heating_w_m2: 20.0 },
      pur_panel: { floor_area_m2: 400.0, clear_height_m: 8.0, interior_temp_c: -28.0, ambient_temp_c: 30.0, panel_thickness_mm: 200.0, product_throughput_kg_h: 2500.0, product_inlet_temp_c: 8.0, product_freezing_point_c: -1.5, infiltration_ach: 0.6, underfloor_heating_w_m2: 20.0 },
      xps_foam: { floor_area_m2: 400.0, clear_height_m: 8.0, interior_temp_c: -28.0, ambient_temp_c: 30.0, panel_thickness_mm: 240.0, product_throughput_kg_h: 2500.0, product_inlet_temp_c: 8.0, product_freezing_point_c: -1.5, infiltration_ach: 0.6, underfloor_heating_w_m2: 20.0 },
    };
    const d = Object.hasOwn(defaultsByInsul, insulation_type) ? defaultsByInsul[insulation_type] : defaultsByInsul.pir_panel;
    await apiJson('/api/studio/cold-chain-food/blast-freezers', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, insulation_type, ...d, locked: false }),
    });
    await refreshColdChainFoodToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP103AddCp() {
  const err = document.getElementById('p103-form-err');
  const btn = document.getElementById('p103-cp-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  const nameEl = document.getElementById('p103-cp-name');
  const name = (nameEl?.value || '').trim();
  const circuit_type = document.getElementById('p103-cp-circuit')?.value || 'dairy_pasteurizer';
  if (!name) {
    if (err) err.textContent = 'CIP skid name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (btn) btn.disabled = true;
  try {
    const defaultsByCircuit = {
      dairy_pasteurizer: { largest_pipe_id_mm: 60.0, supply_flow_m3_h: 22.0, caustic_temp_c: 75.0, caustic_conc_pct: 2.0, acid_conc_pct: 1.0, spray_ball_pressure_bar: 2.4, surface_roughness_ra_um: 0.5, return_pump_head_m: 32.0 },
      brewery_fermenter: { largest_pipe_id_mm: 50.0, supply_flow_m3_h: 16.0, caustic_temp_c: 72.0, caustic_conc_pct: 1.8, acid_conc_pct: 0.8, spray_ball_pressure_bar: 2.2, surface_roughness_ra_um: 0.6, return_pump_head_m: 28.0 },
      beverage_filler: { largest_pipe_id_mm: 40.0, supply_flow_m3_h: 12.0, caustic_temp_c: 78.0, caustic_conc_pct: 2.2, acid_conc_pct: 1.2, spray_ball_pressure_bar: 2.5, surface_roughness_ra_um: 0.4, return_pump_head_m: 30.0 },
    };
    const d = Object.hasOwn(defaultsByCircuit, circuit_type) ? defaultsByCircuit[circuit_type] : defaultsByCircuit.dairy_pasteurizer;
    await apiJson('/api/studio/cold-chain-food/cip-skids', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, circuit_type, ...d, locked: false }),
    });
    await refreshColdChainFoodToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function handleP104FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const m = document.getElementById('modal-p104');
  if (!m || !m.classList.contains('open')) return;
  const focusables = Array.from(m.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])'));
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (!focusables.includes(document.activeElement)) {
    e.preventDefault();
    (e.shiftKey ? last : first).focus();
    return;
  }
  if (e.shiftKey && document.activeElement === first) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
}

function fmtP104Num(val, digits) {
  const n = Number(val);
  return Number.isFinite(n) ? n.toFixed(digits) : '—';
}

function openBatteryGigafactoryToolsModal() {
  const m = document.getElementById('modal-p104');
  if (!m) return;
  const err = document.getElementById('p104-form-err');
  if (err) err.textContent = '';
  const statusEl = document.getElementById('p104-form-status');
  if (statusEl) statusEl.textContent = '';
  for (const id of ['p104-dr-name', 'p104-sc-name', 'p104-fc-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.setAttribute('aria-invalid', 'false');
  }
  m.classList.add('open');
  m.addEventListener('keydown', handleP104FocusTrap);
  const firstInput = document.getElementById('p104-dr-name');
  if (firstInput) firstInput.focus();
  refreshBatteryGigafactoryToolsLists();
}

function closeBatteryGigafactoryToolsModal() {
  const m = document.getElementById('modal-p104');
  if (!m || !m.classList.contains('open')) return;
  m.removeEventListener('keydown', handleP104FocusTrap);
  m.classList.remove('open');
  const openBtn = document.getElementById('btn-p104-open');
  if (openBtn) openBtn.focus();
}

function renderBatteryGigafactoryList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.setAttribute('aria-label', `Delete ${item.name || 'item'} (#${item.id})`);
    delBtn.addEventListener('click', async () => {
      if (delBtn.disabled) return;
      delBtn.disabled = true;
      const err = document.getElementById('p104-form-err');
      const statusEl = document.getElementById('p104-form-status');
      if (err) err.textContent = '';
      if (statusEl) statusEl.textContent = '';
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(item.id)}`, { method: 'DELETE' });
        if (statusEl) statusEl.textContent = `Deleted ${item.name || 'item'} (#${item.id}).`;
        await refreshBatteryGigafactoryToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
        if (delBtn.isConnected) delBtn.disabled = false;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshBatteryGigafactoryToolsLists() {
  const err = document.getElementById('p104-form-err');
  const [drOut, scOut, fcOut] = await Promise.allSettled([
    apiJson('/api/studio/battery-gigafactory/dry-rooms'),
    apiJson('/api/studio/battery-gigafactory/coating-lines'),
    apiJson('/api/studio/battery-gigafactory/formation-racks'),
  ]);
  const errs = [];
  if (drOut.status === 'fulfilled') {
    const drRes = drOut.value;
    renderBatteryGigafactoryList(
      'p104-dr-list',
      Array.isArray(drRes) ? drRes : (drRes?.dry_rooms || []),
      x => `#${x.id} ${x.name} (${x.room_class}, DP=${fmtP104Num(x.supply_dew_point_c, 1)} C, Regen=${fmtP104Num(x.regen_power_kw, 1)} kW, ${x.dry_room_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/battery-gigafactory/dry-rooms'
    );
  } else {
    errs.push(drOut.reason?.message || String(drOut.reason));
  }
  if (scOut.status === 'fulfilled') {
    const scRes = scOut.value;
    renderBatteryGigafactoryList(
      'p104-sc-list',
      Array.isArray(scRes) ? scRes : (scRes?.coating_lines || []),
      x => `#${x.id} ${x.name} (${x.electrode_type}, LEL=${fmtP104Num(x.lel_pct, 1)}%, Q=${fmtP104Num(x.dryer_thermal_kw, 1)} kW, ${x.nfpa86_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/battery-gigafactory/coating-lines'
    );
  } else {
    errs.push(scOut.reason?.message || String(scOut.reason));
  }
  if (fcOut.status === 'fulfilled') {
    const fcRes = fcOut.value;
    renderBatteryGigafactoryList(
      'p104-fc-list',
      Array.isArray(fcRes) ? fcRes : (fcRes?.formation_racks || []),
      x => `#${x.id} ${x.name} (${x.cell_format}, E=${fmtP104Num(x.rack_energy_kwh, 1)} kWh, AC=${fmtP104Num(x.ac_grid_draw_kw, 1)} kW, ${x.nfpa855_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/battery-gigafactory/formation-racks'
    );
  } else {
    errs.push(fcOut.reason?.message || String(fcOut.reason));
  }
  if (errs.length > 0 && err) {
    err.textContent = errs.join('; ');
  }
}

async function submitP104AddDr() {
  const err = document.getElementById('p104-form-err');
  const statusEl = document.getElementById('p104-form-status');
  const btn = document.getElementById('p104-dr-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p104-dr-name');
  const name = (nameEl?.value || '').trim();
  const room_class = document.getElementById('p104-dr-class')?.value || 'electrolyte_filling';
  if (!name) {
    if (nameEl) nameEl.setAttribute('aria-invalid', 'true');
    if (err) err.textContent = 'Dry room name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (nameEl) nameEl.setAttribute('aria-invalid', 'false');
  if (btn) btn.disabled = true;
  try {
    const defaultsByClass = {
      electrolyte_filling: { floor_area_m2: 1200.0, clear_height_m: 4.5, supply_dew_point_c: -45.0, room_temp_c: 21.0, occupant_count: 12, air_changes_per_hour: 35.0, ambient_humidity_ratio_g_kg: 14.0, desiccant_regeneration_temp_c: 135.0, positive_pressure_pa: 22.0 },
      cell_assembly_stacking: { floor_area_m2: 1500.0, clear_height_m: 4.5, supply_dew_point_c: -42.0, room_temp_c: 21.0, occupant_count: 16, air_changes_per_hour: 32.0, ambient_humidity_ratio_g_kg: 14.0, desiccant_regeneration_temp_c: 130.0, positive_pressure_pa: 20.0 },
      electrode_mixing: { floor_area_m2: 900.0, clear_height_m: 5.0, supply_dew_point_c: -32.0, room_temp_c: 22.0, occupant_count: 10, air_changes_per_hour: 28.0, ambient_humidity_ratio_g_kg: 14.0, desiccant_regeneration_temp_c: 125.0, positive_pressure_pa: 18.0 },
      pouch_sealing: { floor_area_m2: 800.0, clear_height_m: 4.0, supply_dew_point_c: -35.0, room_temp_c: 21.0, occupant_count: 8, air_changes_per_hour: 30.0, ambient_humidity_ratio_g_kg: 14.0, desiccant_regeneration_temp_c: 125.0, positive_pressure_pa: 18.0 },
    };
    const d = Object.hasOwn(defaultsByClass, room_class) ? defaultsByClass[room_class] : defaultsByClass.electrolyte_filling;
    await apiJson('/api/studio/battery-gigafactory/dry-rooms', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, room_class, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added dry room ${name}.`;
    await refreshBatteryGigafactoryToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP104AddSc() {
  const err = document.getElementById('p104-form-err');
  const statusEl = document.getElementById('p104-form-status');
  const btn = document.getElementById('p104-sc-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p104-sc-name');
  const name = (nameEl?.value || '').trim();
  const electrode_type = document.getElementById('p104-sc-type')?.value || 'nmc_cathode_nmp';
  if (!name) {
    if (nameEl) nameEl.setAttribute('aria-invalid', 'true');
    if (err) err.textContent = 'Coating line name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (nameEl) nameEl.setAttribute('aria-invalid', 'false');
  if (btn) btn.disabled = true;
  try {
    const defaultsByType = {
      nmc_cathode_nmp: { web_width_m: 1.2, line_speed_m_min: 60.0, wet_coating_thickness_um: 140.0, solvent_mass_fraction: 0.42, oven_exhaust_flow_nm3_h: 65000.0, oven_temp_c: 140.0, nmp_recovery_efficiency_pct: 99.2 },
      lfp_cathode_nmp: { web_width_m: 1.2, line_speed_m_min: 55.0, wet_coating_thickness_um: 160.0, solvent_mass_fraction: 0.45, oven_exhaust_flow_nm3_h: 70000.0, oven_temp_c: 145.0, nmp_recovery_efficiency_pct: 99.0 },
      graphite_anode_water: { web_width_m: 1.2, line_speed_m_min: 70.0, wet_coating_thickness_um: 150.0, solvent_mass_fraction: 0.48, oven_exhaust_flow_nm3_h: 35000.0, oven_temp_c: 130.0, nmp_recovery_efficiency_pct: 0.0 },
      silicon_anode_water: { web_width_m: 1.0, line_speed_m_min: 50.0, wet_coating_thickness_um: 110.0, solvent_mass_fraction: 0.50, oven_exhaust_flow_nm3_h: 30000.0, oven_temp_c: 125.0, nmp_recovery_efficiency_pct: 0.0 },
    };
    const d = Object.hasOwn(defaultsByType, electrode_type) ? defaultsByType[electrode_type] : defaultsByType.nmc_cathode_nmp;
    await apiJson('/api/studio/battery-gigafactory/coating-lines', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, electrode_type, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added coating line ${name}.`;
    await refreshBatteryGigafactoryToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP104AddFc() {
  const err = document.getElementById('p104-form-err');
  const statusEl = document.getElementById('p104-form-status');
  const btn = document.getElementById('p104-fc-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p104-fc-name');
  const name = (nameEl?.value || '').trim();
  const cell_format = document.getElementById('p104-fc-format')?.value || 'prismatic_nmc';
  if (!name) {
    if (nameEl) nameEl.setAttribute('aria-invalid', 'true');
    if (err) err.textContent = 'Formation rack name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (nameEl) nameEl.setAttribute('aria-invalid', 'false');
  if (btn) btn.disabled = true;
  try {
    const defaultsByFormat = {
      prismatic_nmc: { cells_per_rack: 256, cell_capacity_ah: 100.0, nominal_voltage_v: 3.65, charge_c_rate: 0.5, cycler_efficiency_pct: 92.0, regen_bus_enabled: true, rack_exhaust_m3_h: 1500.0, fire_suppression_type: 'water_mist_deluge' },
      prismatic_lfp: { cells_per_rack: 256, cell_capacity_ah: 120.0, nominal_voltage_v: 3.2, charge_c_rate: 0.5, cycler_efficiency_pct: 93.0, regen_bus_enabled: true, rack_exhaust_m3_h: 1500.0, fire_suppression_type: 'water_mist_deluge' },
      cylindrical_4680: { cells_per_rack: 512, cell_capacity_ah: 26.0, nominal_voltage_v: 3.7, charge_c_rate: 0.7, cycler_efficiency_pct: 91.5, regen_bus_enabled: true, rack_exhaust_m3_h: 900.0, fire_suppression_type: 'novec_1230_clean_agent' },
      pouch_high_ni: { cells_per_rack: 192, cell_capacity_ah: 85.0, nominal_voltage_v: 3.7, charge_c_rate: 0.5, cycler_efficiency_pct: 92.0, regen_bus_enabled: true, rack_exhaust_m3_h: 1200.0, fire_suppression_type: 'water_mist_deluge' },
    };
    const d = Object.hasOwn(defaultsByFormat, cell_format) ? defaultsByFormat[cell_format] : defaultsByFormat.prismatic_nmc;
    await apiJson('/api/studio/battery-gigafactory/formation-racks', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, cell_format, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added formation rack ${name}.`;
    await refreshBatteryGigafactoryToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function handleP105FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const m = document.getElementById('modal-p105');
  if (!m || !m.classList.contains('open')) return;
  const focusables = Array.from(m.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])'));
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (!focusables.includes(document.activeElement)) {
    e.preventDefault();
    (e.shiftKey ? last : first).focus();
    return;
  }
  if (e.shiftKey && document.activeElement === first) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
}

function fmtP105Num(val, digits) {
  if (val === null || val === undefined || val === '' || typeof val === 'boolean') return '—';
  const n = Number(val);
  return Number.isFinite(n) ? n.toFixed(digits) : '—';
}

function openGreenHydrogenToolsModal() {
  const m = document.getElementById('modal-p105');
  if (!m) return;
  const err = document.getElementById('p105-form-err');
  if (err) err.textContent = '';
  const statusEl = document.getElementById('p105-form-status');
  if (statusEl) statusEl.textContent = '';
  for (const id of ['p105-el-name', 'p105-hc-name', 'p105-hd-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.setAttribute('aria-invalid', 'false');
  }
  m.classList.add('open');
  m.addEventListener('keydown', handleP105FocusTrap);
  const firstInput = document.getElementById('p105-el-name');
  if (firstInput) firstInput.focus();
  refreshGreenHydrogenToolsLists();
}

function closeGreenHydrogenToolsModal() {
  const m = document.getElementById('modal-p105');
  if (!m || !m.classList.contains('open')) return;
  m.removeEventListener('keydown', handleP105FocusTrap);
  m.classList.remove('open');
  const openBtn = document.getElementById('btn-p105-open');
  if (openBtn) openBtn.focus();
}

function renderGreenHydrogenList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.setAttribute('aria-label', `Delete ${item.name || 'item'} (#${item.id})`);
    delBtn.addEventListener('click', async () => {
      if (delBtn.disabled) return;
      delBtn.disabled = true;
      const err = document.getElementById('p105-form-err');
      const statusEl = document.getElementById('p105-form-status');
      if (err) err.textContent = '';
      if (statusEl) statusEl.textContent = '';
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(item.id)}`, { method: 'DELETE' });
        if (statusEl) statusEl.textContent = `Deleted ${item.name || 'item'} (#${item.id}).`;
        await refreshGreenHydrogenToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
        if (delBtn.isConnected) delBtn.disabled = false;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshGreenHydrogenToolsLists() {
  const err = document.getElementById('p105-form-err');
  const [elOut, hcOut, hdOut] = await Promise.allSettled([
    apiJson('/api/studio/green-hydrogen/electrolyzer-bays'),
    apiJson('/api/studio/green-hydrogen/compression-storage'),
    apiJson('/api/studio/green-hydrogen/dispenser-pipelines'),
  ]);
  const errs = [];
  if (elOut.status === 'fulfilled') {
    const elRes = elOut.value;
    renderGreenHydrogenList(
      'p105-el-list',
      Array.isArray(elRes) ? elRes : (elRes?.electrolyzer_bays || []),
      x => `#${x.id} ${x.name} (${x.electrolyzer_type}, H2=${fmtP105Num(x.h2_production_kg_h, 1)} kg/h, LFL=${fmtP105Num(x.leak_lfl_pct, 1)}%, ${x.iso22734_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/green-hydrogen/electrolyzer-bays'
    );
  } else {
    errs.push(elOut.reason?.message || String(elOut.reason));
  }
  if (hcOut.status === 'fulfilled') {
    const hcRes = hcOut.value;
    renderGreenHydrogenList(
      'p105-hc-list',
      Array.isArray(hcRes) ? hcRes : (hcRes?.compression_storage || []),
      x => `#${x.id} ${x.name} (${x.compressor_type}, P=${fmtP105Num(x.compression_power_kw, 1)} kW, M=${fmtP105Num(x.stored_h2_mass_kg, 0)} kg, ${x.nfpa2_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/green-hydrogen/compression-storage'
    );
  } else {
    errs.push(hcOut.reason?.message || String(hcOut.reason));
  }
  if (hdOut.status === 'fulfilled') {
    const hdRes = hdOut.value;
    renderGreenHydrogenList(
      'p105-hd-list',
      Array.isArray(hdRes) ? hdRes : (hdRes?.dispenser_pipelines || []),
      x => `#${x.id} ${x.name} (${x.fueling_protocol}, Util=${fmtP105Num(x.stress_utilization_ratio, 3)}, Q=${fmtP105Num(x.precooling_duty_kw, 1)} kW, ${x.asme_b31_12_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/green-hydrogen/dispenser-pipelines'
    );
  } else {
    errs.push(hdOut.reason?.message || String(hdOut.reason));
  }
  if (err) {
    err.textContent = errs.length > 0 ? errs.join('; ') : '';
  }
}

async function submitP105AddEl() {
  const err = document.getElementById('p105-form-err');
  const statusEl = document.getElementById('p105-form-status');
  const btn = document.getElementById('p105-el-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p105-el-name');
  const name = (nameEl?.value || '').trim();
  const electrolyzer_type = document.getElementById('p105-el-type')?.value || 'pem';
  if (!name) {
    if (nameEl) nameEl.setAttribute('aria-invalid', 'true');
    if (err) err.textContent = 'Electrolyzer bay name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (nameEl) nameEl.setAttribute('aria-invalid', 'false');
  if (btn) btn.disabled = true;
  try {
    const defaultsByType = {
      pem: { stack_power_mw: 20.0, specific_energy_kwh_kg: 52.0, operating_pressure_bar: 30.0, bay_volume_m3: 2400.0, ventilation_ach: 18.0, credible_leak_nm3_h: 120.0 },
      alkaline: { stack_power_mw: 40.0, specific_energy_kwh_kg: 54.0, operating_pressure_bar: 15.0, bay_volume_m3: 4000.0, ventilation_ach: 16.0, credible_leak_nm3_h: 150.0 },
      soec: { stack_power_mw: 10.0, specific_energy_kwh_kg: 41.0, operating_pressure_bar: 10.0, bay_volume_m3: 1800.0, ventilation_ach: 20.0, credible_leak_nm3_h: 90.0 },
    };
    const d = Object.hasOwn(defaultsByType, electrolyzer_type) ? defaultsByType[electrolyzer_type] : defaultsByType.pem;
    await apiJson('/api/studio/green-hydrogen/electrolyzer-bays', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, electrolyzer_type, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added electrolyzer bay ${name}.`;
    await refreshGreenHydrogenToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP105AddHc() {
  const err = document.getElementById('p105-form-err');
  const statusEl = document.getElementById('p105-form-status');
  const btn = document.getElementById('p105-hc-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p105-hc-name');
  const name = (nameEl?.value || '').trim();
  const compressor_type = document.getElementById('p105-hc-type')?.value || 'diaphragm_oil_free';
  if (!name) {
    if (nameEl) nameEl.setAttribute('aria-invalid', 'true');
    if (err) err.textContent = 'Compression train name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (nameEl) nameEl.setAttribute('aria-invalid', 'false');
  if (btn) btn.disabled = true;
  try {
    const defaultsByType = {
      diaphragm_oil_free: { mass_flow_kg_h: 120.0, suction_pressure_bar: 30.0, discharge_pressure_bar: 900.0, stages: 4, suction_temp_c: 20.0, isentropic_efficiency_pct: 78.0, storage_volume_m3: 45.0, setback_distance_m: 20.0 },
      ionic_liquid_piston: { mass_flow_kg_h: 150.0, suction_pressure_bar: 30.0, discharge_pressure_bar: 900.0, stages: 5, suction_temp_c: 20.0, isentropic_efficiency_pct: 82.0, storage_volume_m3: 60.0, setback_distance_m: 22.0 },
      reciprocating_labyrinth: { mass_flow_kg_h: 300.0, suction_pressure_bar: 25.0, discharge_pressure_bar: 500.0, stages: 4, suction_temp_c: 22.0, isentropic_efficiency_pct: 76.0, storage_volume_m3: 100.0, setback_distance_m: 25.0 },
      electrochemical: { mass_flow_kg_h: 50.0, suction_pressure_bar: 20.0, discharge_pressure_bar: 875.0, stages: 4, suction_temp_c: 20.0, isentropic_efficiency_pct: 80.0, storage_volume_m3: 25.0, setback_distance_m: 18.0 },
    };
    const d = Object.hasOwn(defaultsByType, compressor_type) ? defaultsByType[compressor_type] : defaultsByType.diaphragm_oil_free;
    await apiJson('/api/studio/green-hydrogen/compression-storage', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, compressor_type, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added compression storage ${name}.`;
    await refreshGreenHydrogenToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP105AddHd() {
  const err = document.getElementById('p105-form-err');
  const statusEl = document.getElementById('p105-form-status');
  const btn = document.getElementById('p105-hd-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p105-hd-name');
  const name = (nameEl?.value || '').trim();
  const fueling_protocol = document.getElementById('p105-hd-protocol')?.value || 'sae_j2601_h70_t40';
  if (!name) {
    if (nameEl) nameEl.setAttribute('aria-invalid', 'true');
    if (err) err.textContent = 'Dispenser / pipeline name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (nameEl) nameEl.setAttribute('aria-invalid', 'false');
  if (btn) btn.disabled = true;
  try {
    const defaultsByProtocol = {
      sae_j2601_h70_t40: { dispense_rate_kg_min: 3.6, precooling_temp_c: -40.0, pipe_od_mm: 60.3, pipe_wall_mm: 11.09, design_pressure_bar: 950.0, smys_mpa: 450.0, material_performance_factor: 0.92, gas_velocity_m_s: 14.0 },
      sae_j2601_h70_t20: { dispense_rate_kg_min: 2.4, precooling_temp_c: -20.0, pipe_od_mm: 60.3, pipe_wall_mm: 11.09, design_pressure_bar: 950.0, smys_mpa: 450.0, material_performance_factor: 0.92, gas_velocity_m_s: 14.0 },
      sae_j2601_h35_t40: { dispense_rate_kg_min: 7.2, precooling_temp_c: -38.0, pipe_od_mm: 60.3, pipe_wall_mm: 5.54, design_pressure_bar: 450.0, smys_mpa: 415.0, material_performance_factor: 0.95, gas_velocity_m_s: 18.0 },
      asme_b31_12_transmission: { dispense_rate_kg_min: 12.0, precooling_temp_c: 20.0, pipe_od_mm: 406.4, pipe_wall_mm: 12.7, design_pressure_bar: 100.0, smys_mpa: 358.0, material_performance_factor: 0.95, gas_velocity_m_s: 22.0 },
    };
    const d = Object.hasOwn(defaultsByProtocol, fueling_protocol) ? defaultsByProtocol[fueling_protocol] : defaultsByProtocol.sae_j2601_h70_t40;
    await apiJson('/api/studio/green-hydrogen/dispenser-pipelines', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, fueling_protocol, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added dispenser / pipeline ${name}.`;
    await refreshGreenHydrogenToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function handleP106FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const m = document.getElementById('modal-p106');
  if (!m || !m.classList.contains('open')) return;
  const focusables = Array.from(m.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])'));
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (!focusables.includes(document.activeElement)) {
    e.preventDefault();
    (e.shiftKey ? last : first).focus();
    return;
  }
  if (e.shiftKey && document.activeElement === first) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
}

function fmtP106Num(val, digits) {
  if (val === null || val === undefined || val === '' || typeof val === 'boolean') return '—';
  const n = Number(val);
  return Number.isFinite(n) ? n.toFixed(digits) : '—';
}

function openCarbonCaptureToolsModal() {
  const m = document.getElementById('modal-p106');
  if (!m) return;
  const err = document.getElementById('p106-form-err');
  if (err) err.textContent = '';
  const statusEl = document.getElementById('p106-form-status');
  if (statusEl) statusEl.textContent = '';
  for (const id of ['p106-cc-name', 'p106-co-name', 'p106-cs-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.setAttribute('aria-invalid', 'false');
  }
  m.classList.add('open');
  m.addEventListener('keydown', handleP106FocusTrap);
  const firstInput = document.getElementById('p106-cc-name');
  if (firstInput) firstInput.focus();
  refreshCarbonCaptureToolsLists();
}

function closeCarbonCaptureToolsModal() {
  const m = document.getElementById('modal-p106');
  if (!m || !m.classList.contains('open')) return;
  m.removeEventListener('keydown', handleP106FocusTrap);
  m.classList.remove('open');
  const openBtn = document.getElementById('btn-p106-open');
  if (openBtn) openBtn.focus();
}

function renderCarbonCaptureList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.setAttribute('aria-label', `Delete ${item.name || 'item'} (#${item.id})`);
    delBtn.addEventListener('click', async () => {
      if (delBtn.disabled) return;
      delBtn.disabled = true;
      const err = document.getElementById('p106-form-err');
      const statusEl = document.getElementById('p106-form-status');
      if (err) err.textContent = '';
      if (statusEl) statusEl.textContent = '';
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(item.id)}`, { method: 'DELETE' });
        if (statusEl) statusEl.textContent = `Deleted ${item.name || 'item'} (#${item.id}).`;
        await refreshCarbonCaptureToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
        if (delBtn.isConnected) delBtn.disabled = false;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshCarbonCaptureToolsLists() {
  const err = document.getElementById('p106-form-err');
  const [ccOut, coOut, csOut] = await Promise.allSettled([
    apiJson('/api/studio/carbon-capture/capture-units'),
    apiJson('/api/studio/carbon-capture/co2-pipelines'),
    apiJson('/api/studio/carbon-capture/injection-wells'),
  ]);
  const errs = [];
  if (ccOut.status === 'fulfilled') {
    const ccRes = ccOut.value;
    renderCarbonCaptureList(
      'p106-cc-list',
      Array.isArray(ccRes) ? ccRes : (ccRes?.capture_units || []),
      x => `#${x.id} ${x.name} (${x.capture_technology}, Net=${fmtP106Num(x.net_removal_efficiency_pct, 1)}%, ${fmtP106Num(x.annual_net_co2_kt_yr, 1)} kt/yr, ${x.iso27919_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/carbon-capture/capture-units'
    );
  } else {
    errs.push(ccOut.reason?.message || String(ccOut.reason));
  }
  if (coOut.status === 'fulfilled') {
    const coRes = coOut.value;
    renderCarbonCaptureList(
      'p106-co-list',
      Array.isArray(coRes) ? coRes : (coRes?.co2_pipelines || []),
      x => `#${x.id} ${x.name} (${x.pipeline_class}, Util=${fmtP106Num(x.stress_utilization_ratio, 3)}, CVNmin=${fmtP106Num(x.min_arrest_cvn_j, 0)} J, ${x.dnv_f104_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/carbon-capture/co2-pipelines'
    );
  } else {
    errs.push(coOut.reason?.message || String(coOut.reason));
  }
  if (csOut.status === 'fulfilled') {
    const csRes = csOut.value;
    renderCarbonCaptureList(
      'p106-cs-list',
      Array.isArray(csRes) ? csRes : (csRes?.injection_wells || []),
      x => `#${x.id} ${x.name} (${x.formation_type}, BHP=${fmtP106Num(x.bottomhole_pressure_bar, 1)} bar, Util=${fmtP106Num(x.bhp_fracture_utilization, 3)}, ${x.epa_class_vi_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/carbon-capture/injection-wells'
    );
  } else {
    errs.push(csOut.reason?.message || String(csOut.reason));
  }
  if (err) {
    err.textContent = errs.length > 0 ? errs.join('; ') : '';
  }
}

async function submitP106AddCc() {
  const err = document.getElementById('p106-form-err');
  const statusEl = document.getElementById('p106-form-status');
  const btn = document.getElementById('p106-cc-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p106-cc-name');
  const name = (nameEl?.value || '').trim();
  const capture_technology = document.getElementById('p106-cc-tech')?.value || 'amine_post_combustion';
  if (!name) {
    if (nameEl) nameEl.setAttribute('aria-invalid', 'true');
    if (err) err.textContent = 'Capture unit name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (nameEl) nameEl.setAttribute('aria-invalid', 'false');
  if (btn) btn.disabled = true;
  try {
    const defaultsByTech = {
      amine_post_combustion: { co2_captured_t_day: 1200.0, capture_rate_pct: 92.0, specific_thermal_gj_t: 2.8, specific_elec_kwh_t: 220.0, grid_carbon_intensity_kg_mwh: 150.0, amine_slip_ppmv: 2.0 },
      dac_solid_sorbent: { co2_captured_t_day: 500.0, capture_rate_pct: 80.0, specific_thermal_gj_t: 4.8, specific_elec_kwh_t: 400.0, grid_carbon_intensity_kg_mwh: 120.0, amine_slip_ppmv: 0.4 },
      dac_liquid_solvent: { co2_captured_t_day: 1000.0, capture_rate_pct: 78.0, specific_thermal_gj_t: 5.4, specific_elec_kwh_t: 360.0, grid_carbon_intensity_kg_mwh: 120.0, amine_slip_ppmv: 0.2 },
      cryogenic_capture: { co2_captured_t_day: 800.0, capture_rate_pct: 94.0, specific_thermal_gj_t: 1.6, specific_elec_kwh_t: 310.0, grid_carbon_intensity_kg_mwh: 140.0, amine_slip_ppmv: 0.1 },
    };
    const d = Object.hasOwn(defaultsByTech, capture_technology) ? defaultsByTech[capture_technology] : defaultsByTech.amine_post_combustion;
    await apiJson('/api/studio/carbon-capture/capture-units', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, capture_technology, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added capture unit ${name}.`;
    await refreshCarbonCaptureToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP106AddCo() {
  const err = document.getElementById('p106-form-err');
  const statusEl = document.getElementById('p106-form-status');
  const btn = document.getElementById('p106-co-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p106-co-name');
  const name = (nameEl?.value || '').trim();
  const pipeline_class = document.getElementById('p106-co-class')?.value || 'onshore_trunk';
  if (!name) {
    if (nameEl) nameEl.setAttribute('aria-invalid', 'true');
    if (err) err.textContent = 'CO2 pipeline name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (nameEl) nameEl.setAttribute('aria-invalid', 'false');
  if (btn) btn.disabled = true;
  try {
    const defaultsByClass = {
      onshore_trunk: { mass_flow_t_h: 600.0, operating_pressure_bar: 120.0, operating_temp_c: 28.0, co2_density_kg_m3: 820.0, pipe_od_mm: 508.0, pipe_wall_mm: 19.05, smys_mpa: 450.0, water_content_ppmv: 25.0, charpy_cvn_j: 220.0 },
      offshore_subsea: { mass_flow_t_h: 850.0, operating_pressure_bar: 145.0, operating_temp_c: 12.0, co2_density_kg_m3: 920.0, pipe_od_mm: 609.6, pipe_wall_mm: 25.4, smys_mpa: 485.0, water_content_ppmv: 20.0, charpy_cvn_j: 260.0 },
      gathering_lateral: { mass_flow_t_h: 180.0, operating_pressure_bar: 110.0, operating_temp_c: 25.0, co2_density_kg_m3: 800.0, pipe_od_mm: 273.1, pipe_wall_mm: 12.7, smys_mpa: 415.0, water_content_ppmv: 30.0, charpy_cvn_j: 180.0 },
    };
    const d = Object.hasOwn(defaultsByClass, pipeline_class) ? defaultsByClass[pipeline_class] : defaultsByClass.onshore_trunk;
    await apiJson('/api/studio/carbon-capture/co2-pipelines', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, pipeline_class, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added CO2 pipeline ${name}.`;
    await refreshCarbonCaptureToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP106AddCs() {
  const err = document.getElementById('p106-form-err');
  const statusEl = document.getElementById('p106-form-status');
  const btn = document.getElementById('p106-cs-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p106-cs-name');
  const name = (nameEl?.value || '').trim();
  const formation_type = document.getElementById('p106-cs-formation')?.value || 'deep_saline_aquifer';
  if (!name) {
    if (nameEl) nameEl.setAttribute('aria-invalid', 'true');
    if (err) err.textContent = 'Injection well name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (nameEl) nameEl.setAttribute('aria-invalid', 'false');
  if (btn) btn.disabled = true;
  try {
    const defaultsByFormation = {
      deep_saline_aquifer: { injection_rate_t_day: 2500.0, tvd_m: 1800.0, wellhead_pressure_bar: 95.0, co2_column_density_kg_m3: 780.0, tubing_friction_loss_bar: 12.0, fracture_gradient_bar_km: 170.0, caprock_thickness_m: 65.0, annulus_pressure_margin_bar: 15.0 },
      depleted_hydrocarbon: { injection_rate_t_day: 1800.0, tvd_m: 2200.0, wellhead_pressure_bar: 80.0, co2_column_density_kg_m3: 760.0, tubing_friction_loss_bar: 10.0, fracture_gradient_bar_km: 165.0, caprock_thickness_m: 45.0, annulus_pressure_margin_bar: 14.0 },
      basalt_mineralization: { injection_rate_t_day: 900.0, tvd_m: 950.0, wellhead_pressure_bar: 65.0, co2_column_density_kg_m3: 740.0, tubing_friction_loss_bar: 8.0, fracture_gradient_bar_km: 185.0, caprock_thickness_m: 28.0, annulus_pressure_margin_bar: 12.0 },
    };
    const d = Object.hasOwn(defaultsByFormation, formation_type) ? defaultsByFormation[formation_type] : defaultsByFormation.deep_saline_aquifer;
    await apiJson('/api/studio/carbon-capture/injection-wells', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, formation_type, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added injection well ${name}.`;
    await refreshCarbonCaptureToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function handleP107FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const m = document.getElementById('modal-p107');
  if (!m || !m.classList.contains('open')) return;
  const focusables = Array.from(m.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"]):not([disabled])'));
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (!focusables.includes(document.activeElement)) {
    e.preventDefault();
    (e.shiftKey ? last : first).focus();
    return;
  }
  if (e.shiftKey && document.activeElement === first) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
}

function fmtP107Num(val, digits) {
  if (val === null || val === undefined || typeof val === 'boolean' || (typeof val === 'string' && val.trim() === '')) return '—';
  const n = Number(val);
  return Number.isFinite(n) ? n.toFixed(digits) : '—';
}

function openDistrictEnergyToolsModal() {
  const m = document.getElementById('modal-p107');
  if (!m) return;
  const err = document.getElementById('p107-form-err');
  if (err) err.textContent = '';
  const statusEl = document.getElementById('p107-form-status');
  if (statusEl) statusEl.textContent = '';
  for (const id of ['p107-de-name', 'p107-ts-name', 'p107-dp-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.setAttribute('aria-invalid', 'false');
  }
  m.classList.add('open');
  m.addEventListener('keydown', handleP107FocusTrap);
  const firstInput = document.getElementById('p107-de-name');
  if (firstInput) firstInput.focus();
  refreshDistrictEnergyToolsLists();
}

function closeDistrictEnergyToolsModal() {
  const m = document.getElementById('modal-p107');
  if (!m || !m.classList.contains('open')) return;
  m.removeEventListener('keydown', handleP107FocusTrap);
  m.classList.remove('open');
  const openBtn = document.getElementById('btn-p107-open');
  if (openBtn) openBtn.focus();
}

function renderDistrictEnergyList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.setAttribute('aria-label', `Delete ${item.name || 'item'} (#${item.id})`);
    delBtn.addEventListener('click', async () => {
      if (delBtn.disabled) return;
      delBtn.disabled = true;
      const err = document.getElementById('p107-form-err');
      const statusEl = document.getElementById('p107-form-status');
      if (err) err.textContent = '';
      if (statusEl) statusEl.textContent = '';
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(item.id)}`, { method: 'DELETE' });
        if (statusEl) statusEl.textContent = `Deleted ${item.name || 'item'} (#${item.id}).`;
        await refreshDistrictEnergyToolsLists();
        await refreshAll();
        const nextBtn = document.getElementById(containerId)?.querySelector('button:not([disabled])');
        const fallbackId = containerId === 'p107-de-list' ? 'p107-de-name' : containerId === 'p107-ts-list' ? 'p107-ts-name' : 'p107-dp-name';
        const fallbackEl = document.getElementById(fallbackId);
        if (nextBtn) nextBtn.focus();
        else if (fallbackEl) fallbackEl.focus();
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
        if (delBtn.isConnected) delBtn.disabled = false;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshDistrictEnergyToolsLists() {
  const err = document.getElementById('p107-form-err');
  const [deOut, tsOut, dpOut] = await Promise.allSettled([
    apiJson('/api/studio/district-energy/central-plants'),
    apiJson('/api/studio/district-energy/tes-tanks'),
    apiJson('/api/studio/district-energy/piping-runs'),
  ]);
  const errs = [];
  if (deOut.status === 'fulfilled') {
    const deRes = deOut.value;
    renderDistrictEnergyList(
      'p107-de-list',
      Array.isArray(deRes) ? deRes : (deRes?.central_plants || []),
      x => `#${x.id} ${x.name} (${x.plant_type}, dT=${fmtP107Num(x.delta_t_k, 1)} K, Perf=${fmtP107Num(x.overall_efficiency_or_cop, 2)}, ${x.ashrae_idea_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/district-energy/central-plants'
    );
  } else {
    errs.push(deOut.reason?.message || String(deOut.reason));
  }
  if (tsOut.status === 'fulfilled') {
    const tsRes = tsOut.value;
    renderDistrictEnergyList(
      'p107-ts-list',
      Array.isArray(tsRes) ? tsRes : (tsRes?.tes_tanks || []),
      x => `#${x.id} ${x.name} (${x.tes_mode}, ${fmtP107Num(x.usable_thermal_mwh, 1)} MWh, Fr=${fmtP107Num(x.diffuser_froude_number, 2)}, ${x.ashrae150_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/district-energy/tes-tanks'
    );
  } else {
    errs.push(tsOut.reason?.message || String(tsOut.reason));
  }
  if (dpOut.status === 'fulfilled') {
    const dpRes = dpOut.value;
    renderDistrictEnergyList(
      'p107-dp-list',
      Array.isArray(dpRes) ? dpRes : (dpRes?.piping_runs || []),
      x => `#${x.id} ${x.name} (${x.insulation_series}, v=${fmtP107Num(x.velocity_m_s, 2)} m/s, q=${fmtP107Num(x.heat_loss_w_m, 1)} W/m, ${x.en13941_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/district-energy/piping-runs'
    );
  } else {
    errs.push(dpOut.reason?.message || String(dpOut.reason));
  }
  if (err) {
    err.textContent = errs.length > 0 ? errs.join('; ') : '';
  }
}

async function submitP107AddDe() {
  const err = document.getElementById('p107-form-err');
  const statusEl = document.getElementById('p107-form-status');
  const btn = document.getElementById('p107-de-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p107-de-name');
  const name = (nameEl?.value || '').trim();
  const plant_type = document.getElementById('p107-de-type')?.value || 'chp_gas_turbine';
  if (!name) {
    if (nameEl) nameEl.setAttribute('aria-invalid', 'true');
    if (err) err.textContent = 'Central plant name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (nameEl) nameEl.setAttribute('aria-invalid', 'false');
  if (btn) btn.disabled = true;
  try {
    const defaultsByType = {
      chp_gas_turbine: { thermal_capacity_mw: 30.0, electrical_output_mw: 20.0, fuel_or_elec_input_mw: 60.0, supply_temp_c: 95.0, return_temp_c: 55.0, annual_load_factor_pct: 65.0, distribution_loss_pct: 7.5 },
      central_heat_pump: { thermal_capacity_mw: 15.0, electrical_output_mw: 0.0, fuel_or_elec_input_mw: 4.2, supply_temp_c: 75.0, return_temp_c: 50.0, annual_load_factor_pct: 60.0, distribution_loss_pct: 6.0 },
      district_chiller_plant: { thermal_capacity_mw: 24.0, electrical_output_mw: 0.0, fuel_or_elec_input_mw: 3.8, supply_temp_c: 6.0, return_temp_c: 14.0, annual_load_factor_pct: 55.0, distribution_loss_pct: 4.5 },
      waste_heat_recovery: { thermal_capacity_mw: 18.0, electrical_output_mw: 0.0, fuel_or_elec_input_mw: 22.0, supply_temp_c: 85.0, return_temp_c: 55.0, annual_load_factor_pct: 75.0, distribution_loss_pct: 8.0 },
    };
    const d = Object.hasOwn(defaultsByType, plant_type) ? defaultsByType[plant_type] : defaultsByType.chp_gas_turbine;
    await apiJson('/api/studio/district-energy/central-plants', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, plant_type, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added central plant ${name}.`;
    await refreshDistrictEnergyToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP107AddTs() {
  const err = document.getElementById('p107-form-err');
  const statusEl = document.getElementById('p107-form-status');
  const btn = document.getElementById('p107-ts-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p107-ts-name');
  const name = (nameEl?.value || '').trim();
  const tes_mode = document.getElementById('p107-ts-mode')?.value || 'chilled_water_stratified';
  if (!name) {
    if (nameEl) nameEl.setAttribute('aria-invalid', 'true');
    if (err) err.textContent = 'TES tank name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (nameEl) nameEl.setAttribute('aria-invalid', 'false');
  if (btn) btn.disabled = true;
  try {
    const defaultsByMode = {
      chilled_water_stratified: { tank_diameter_m: 16.0, water_height_m: 18.0, hot_temp_c: 14.0, cold_temp_c: 6.0, figure_of_merit: 0.92, charge_discharge_hours: 8.0, diffuser_inlet_velocity_m_s: 0.08, diffuser_slot_height_m: 0.25, standby_loss_pct_day: 0.6 },
      hot_water_stratified: { tank_diameter_m: 14.0, water_height_m: 20.0, hot_temp_c: 90.0, cold_temp_c: 55.0, figure_of_merit: 0.91, charge_discharge_hours: 10.0, diffuser_inlet_velocity_m_s: 0.18, diffuser_slot_height_m: 0.25, standby_loss_pct_day: 0.9 },
      ice_slurry_latent: { tank_diameter_m: 10.0, water_height_m: 12.0, hot_temp_c: 10.0, cold_temp_c: 2.0, figure_of_merit: 0.88, charge_discharge_hours: 6.0, diffuser_inlet_velocity_m_s: 0.05, diffuser_slot_height_m: 0.25, standby_loss_pct_day: 0.8 },
    };
    const d = Object.hasOwn(defaultsByMode, tes_mode) ? defaultsByMode[tes_mode] : defaultsByMode.chilled_water_stratified;
    await apiJson('/api/studio/district-energy/tes-tanks', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, tes_mode, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added TES tank ${name}.`;
    await refreshDistrictEnergyToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP107AddDp() {
  const err = document.getElementById('p107-form-err');
  const statusEl = document.getElementById('p107-form-status');
  const btn = document.getElementById('p107-dp-create');
  if (btn && btn.disabled) return;
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p107-dp-name');
  const name = (nameEl?.value || '').trim();
  const insulation_series = document.getElementById('p107-dp-series')?.value || 'series_2_reinforced';
  if (!name) {
    if (nameEl) nameEl.setAttribute('aria-invalid', 'true');
    if (err) err.textContent = 'Piping run name is required.';
    if (nameEl) nameEl.focus();
    return;
  }
  if (nameEl) nameEl.setAttribute('aria-invalid', 'false');
  if (btn) btn.disabled = true;
  try {
    const defaultsBySeries = {
      series_1_standard: { mass_flow_kg_s: 110.0, pipe_id_mm: 300.0, pipe_length_m: 850.0, roughness_mm: 0.045, fluid_temp_c: 85.0, ground_temp_c: 10.0, insulation_thickness_mm: 75.0, pu_foam_k_w_mk: 0.026, steel_smys_mpa: 235.0, operating_pressure_bar: 16.0 },
      series_2_reinforced: { mass_flow_kg_s: 120.0, pipe_id_mm: 300.0, pipe_length_m: 1200.0, roughness_mm: 0.045, fluid_temp_c: 90.0, ground_temp_c: 10.0, insulation_thickness_mm: 85.0, pu_foam_k_w_mk: 0.026, steel_smys_mpa: 275.0, operating_pressure_bar: 16.0 },
      series_3_super: { mass_flow_kg_s: 125.0, pipe_id_mm: 300.0, pipe_length_m: 1500.0, roughness_mm: 0.045, fluid_temp_c: 95.0, ground_temp_c: 10.0, insulation_thickness_mm: 115.0, pu_foam_k_w_mk: 0.025, steel_smys_mpa: 355.0, operating_pressure_bar: 16.0 },
    };
    const d = Object.hasOwn(defaultsBySeries, insulation_series) ? defaultsBySeries[insulation_series] : defaultsBySeries.series_2_reinforced;
    await apiJson('/api/studio/district-energy/piping-runs', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, insulation_series, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added piping run ${name}.`;
    await refreshDistrictEnergyToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function handleP108FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const m = document.getElementById('modal-p108');
  if (!m || !m.classList.contains('open')) return;
  const focusables = Array.from(m.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"]):not([disabled])'));
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (!focusables.includes(document.activeElement)) { e.preventDefault(); (e.shiftKey ? last : first).focus(); return; }
  if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
  else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
}

function openControlledAgToolsModal() {
  const m = document.getElementById('modal-p108');
  if (!m) return;
  const err = document.getElementById('p108-form-err');
  if (err) err.textContent = '';
  const statusEl = document.getElementById('p108-form-status');
  if (statusEl) statusEl.textContent = '';
  for (const id of ['p108-vf-name', 'p108-gh-name', 'p108-hf-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.setAttribute('aria-invalid', 'false');
  }
  m.classList.add('open');
  document.addEventListener('keydown', handleP108FocusTrap);
  const firstInput = document.getElementById('p108-vf-name');
  if (firstInput) firstInput.focus();
  refreshControlledAgToolsLists();
}

function closeControlledAgToolsModal() {
  const m = document.getElementById('modal-p108');
  if (m) m.classList.remove('open');
  document.removeEventListener('keydown', handleP108FocusTrap);
  const openBtn = document.getElementById('btn-p108-open');
  if (openBtn) openBtn.focus();
}

function renderControlledAgList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.style.cssText = 'display:flex;justify-content:space-between;align-items:center;gap:8px;padding:4px 0;border-bottom:1px solid var(--border,#2b3545);font-size:12px;';
    const txt = document.createElement('span');
    txt.textContent = formatter(item);
    row.appendChild(txt);
    const del = document.createElement('button');
    del.type = 'button';
    del.textContent = 'Delete';
    del.setAttribute('aria-label', `Delete ${item.name || 'item'} #${item.id}`);
    del.addEventListener('click', async () => {
      const err = document.getElementById('p108-form-err');
      const statusEl = document.getElementById('p108-form-status');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(item.id)}`, { method: 'DELETE' });
        if (statusEl) statusEl.textContent = `Deleted ${item.name || 'item'} (#${item.id}).`;
        await refreshControlledAgToolsLists();
        await refreshAll();
        const nextBtn = document.getElementById(containerId)?.querySelector('button:not([disabled])');
        const fallbackId = containerId === 'p108-vf-list' ? 'p108-vf-name' : containerId === 'p108-gh-list' ? 'p108-gh-name' : 'p108-hf-name';
        const fallbackEl = document.getElementById(fallbackId);
        if (nextBtn) nextBtn.focus();
        else if (fallbackEl) fallbackEl.focus();
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
      }
    });
    row.appendChild(del);
    box.appendChild(row);
  }
}

async function refreshControlledAgToolsLists() {
  const err = document.getElementById('p108-form-err');
  try {
    const [vfs, ghs, hfs] = await Promise.all([
      apiJson('/api/studio/controlled-agriculture/grow-racks'),
      apiJson('/api/studio/controlled-agriculture/greenhouse-envelopes'),
      apiJson('/api/studio/controlled-agriculture/fertigation-loops'),
    ]);
    renderControlledAgList(
      'p108-vf-list',
      vfs,
      x => `#${x.id} ${x.name} (${x.crop_profile}) | DLI=${x.dli_mol_m2_day} | VPD=${x.leaf_vpd_kpa} kPa | ${x.lighting_power_kw} kW | ${x.asabe_cea_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/controlled-agriculture/grow-racks'
    );
    renderControlledAgList(
      'p108-gh-list',
      ghs,
      x => `#${x.id} ${x.name} (${x.glazing_type}) | Q=${x.winter_heating_load_kw} kW | dT_v=${x.ventilation_temp_rise_c} C | Texh=${x.house_exhaust_temp_c} C | ${x.asabe_ep406_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/controlled-agriculture/greenhouse-envelopes'
    );
    renderControlledAgList(
      'p108-hf-list',
      hfs,
      x => `#${x.id} ${x.name} (${x.hydroponic_system}) | v=${x.velocity_m_s} m/s | UV=${x.uv_dose_mj_cm2} mJ/cm2 | DO=${x.do_saturation_pct}% | ${x.fertigation_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/controlled-agriculture/fertigation-loops'
    );
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  }
}

async function submitP108AddVf() {
  const err = document.getElementById('p108-form-err');
  const statusEl = document.getElementById('p108-form-status');
  const btn = document.getElementById('p108-vf-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p108-vf-name');
  const name = (nameEl?.value || '').trim();
  const crop_profile = document.getElementById('p108-vf-profile')?.value || 'leafy_greens';
  if (!name) {
    if (nameEl) { nameEl.setAttribute('aria-invalid', 'true'); nameEl.focus(); }
    if (err) err.textContent = 'Grow rack name is required.';
    return;
  }
  const defaults = {
    leafy_greens: { rack_length_m: 12, rack_width_m: 1.2, tier_count: 6, ppfd_umol_m2_s: 280, photoperiod_h_day: 16, led_efficacy_umol_j: 3.1, air_temp_c: 22, air_rh_pct: 65, leaf_temp_offset_c: -0.5, transpiration_fraction: 0.45 },
    fruiting_vine: { rack_length_m: 15, rack_width_m: 1.5, tier_count: 3, ppfd_umol_m2_s: 480, photoperiod_h_day: 16, led_efficacy_umol_j: 3.2, air_temp_c: 24, air_rh_pct: 60, leaf_temp_offset_c: -0.5, transpiration_fraction: 0.50 },
    microgreens: { rack_length_m: 10, rack_width_m: 1.2, tier_count: 8, ppfd_umol_m2_s: 220, photoperiod_h_day: 16, led_efficacy_umol_j: 2.9, air_temp_c: 21, air_rh_pct: 65, leaf_temp_offset_c: -0.5, transpiration_fraction: 0.40 },
    propagation_nursery: { rack_length_m: 8, rack_width_m: 1.2, tier_count: 6, ppfd_umol_m2_s: 160, photoperiod_h_day: 16, led_efficacy_umol_j: 2.8, air_temp_c: 23, air_rh_pct: 75, leaf_temp_offset_c: -0.5, transpiration_fraction: 0.45 },
  };
  const d = defaults[crop_profile] || defaults.leafy_greens;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/controlled-agriculture/grow-racks', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, crop_profile, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added grow rack ${name}.`;
    await refreshControlledAgToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP108AddGh() {
  const err = document.getElementById('p108-form-err');
  const statusEl = document.getElementById('p108-form-status');
  const btn = document.getElementById('p108-gh-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p108-gh-name');
  const name = (nameEl?.value || '').trim();
  const glazing_type = document.getElementById('p108-gh-glazing')?.value || 'double_venlo_glass';
  if (!name) {
    if (nameEl) { nameEl.setAttribute('aria-invalid', 'true'); nameEl.focus(); }
    if (err) err.textContent = 'Greenhouse name is required.';
    return;
  }
  const defaults = {
    single_glass: { floor_area_m2: 4000, glazing_surface_ratio: 1.35, mean_height_m: 5.0, u_value_w_m2_k: 5.8, solar_transmittance: 0.80, winter_indoor_temp_c: 18, winter_outdoor_temp_c: 0, infiltration_ach: 0.8, summer_outdoor_db_c: 32, summer_outdoor_wb_c: 21, peak_solar_irradiance_w_m2: 750, pad_efficiency: 0.80, ventilation_rate_m3_m2_s: 0.08, installed_heating_w_m2: 200 },
    double_venlo_glass: { floor_area_m2: 5000, glazing_surface_ratio: 1.35, mean_height_m: 5.5, u_value_w_m2_k: 3.1, solar_transmittance: 0.72, winter_indoor_temp_c: 20, winter_outdoor_temp_c: -5, infiltration_ach: 0.6, summer_outdoor_db_c: 34, summer_outdoor_wb_c: 22, peak_solar_irradiance_w_m2: 800, pad_efficiency: 0.82, ventilation_rate_m3_m2_s: 0.08, installed_heating_w_m2: 160 },
    twinwall_polycarbonate: { floor_area_m2: 3000, glazing_surface_ratio: 1.40, mean_height_m: 4.8, u_value_w_m2_k: 3.5, solar_transmittance: 0.68, winter_indoor_temp_c: 19, winter_outdoor_temp_c: -8, infiltration_ach: 0.7, summer_outdoor_db_c: 33, summer_outdoor_wb_c: 21, peak_solar_irradiance_w_m2: 780, pad_efficiency: 0.80, ventilation_rate_m3_m2_s: 0.08, installed_heating_w_m2: 190 },
    etfe_cushion: { floor_area_m2: 6000, glazing_surface_ratio: 1.30, mean_height_m: 6.0, u_value_w_m2_k: 2.8, solar_transmittance: 0.78, winter_indoor_temp_c: 20, winter_outdoor_temp_c: -10, infiltration_ach: 0.5, summer_outdoor_db_c: 35, summer_outdoor_wb_c: 22, peak_solar_irradiance_w_m2: 820, pad_efficiency: 0.84, ventilation_rate_m3_m2_s: 0.09, installed_heating_w_m2: 160 },
  };
  const d = defaults[glazing_type] || defaults.double_venlo_glass;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/controlled-agriculture/greenhouse-envelopes', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, glazing_type, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added greenhouse envelope ${name}.`;
    await refreshControlledAgToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP108AddHf() {
  const err = document.getElementById('p108-form-err');
  const statusEl = document.getElementById('p108-form-status');
  const btn = document.getElementById('p108-hf-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p108-hf-name');
  const name = (nameEl?.value || '').trim();
  const hydroponic_system = document.getElementById('p108-hf-system')?.value || 'nft_channel';
  if (!name) {
    if (nameEl) { nameEl.setAttribute('aria-invalid', 'true'); nameEl.focus(); }
    if (err) err.textContent = 'Fertigation loop name is required.';
    return;
  }
  const defaults = {
    nft_channel: { flow_rate_m3_h: 12, sump_volume_m3: 4, pipe_dn_mm: 65, pipe_length_m: 120, water_temp_c: 19, nutrient_ec_ms_cm: 1.8, nutrient_ph: 5.9, uv_intensity_mw_cm2: 25, uv_residence_time_s: 6, delivered_do_mg_l: 8.0 },
    deep_water_culture: { flow_rate_m3_h: 24, sump_volume_m3: 16, pipe_dn_mm: 80, pipe_length_m: 150, water_temp_c: 18, nutrient_ec_ms_cm: 1.6, nutrient_ph: 6.0, uv_intensity_mw_cm2: 45, uv_residence_time_s: 6, delivered_do_mg_l: 8.5 },
    ebb_and_flow_bench: { flow_rate_m3_h: 15, sump_volume_m3: 5, pipe_dn_mm: 65, pipe_length_m: 100, water_temp_c: 20, nutrient_ec_ms_cm: 2.0, nutrient_ph: 5.8, uv_intensity_mw_cm2: 25, uv_residence_time_s: 5, delivered_do_mg_l: 7.8 },
    aeroponic_mist: { flow_rate_m3_h: 10, sump_volume_m3: 2, pipe_dn_mm: 50, pipe_length_m: 80, water_temp_c: 18, nutrient_ec_ms_cm: 1.5, nutrient_ph: 5.8, uv_intensity_mw_cm2: 50, uv_residence_time_s: 6, delivered_do_mg_l: 8.8 },
  };
  const d = defaults[hydroponic_system] || defaults.nft_channel;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/controlled-agriculture/fertigation-loops', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, hydroponic_system, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added fertigation loop ${name}.`;
    await refreshControlledAgToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function handleP109FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const m = document.getElementById('modal-p109');
  if (!m || !m.classList.contains('open')) return;
  const focusables = Array.from(m.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"]):not([disabled])'));
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (!focusables.includes(document.activeElement)) { e.preventDefault(); (e.shiftKey ? last : first).focus(); return; }
  if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
  else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
}

function openAquaticNatatoriumToolsModal() {
  const m = document.getElementById('modal-p109');
  if (!m) return;
  const err = document.getElementById('p109-form-err');
  if (err) err.textContent = '';
  const statusEl = document.getElementById('p109-form-status');
  if (statusEl) statusEl.textContent = '';
  for (const id of ['p109-nh-name', 'p109-pf-name', 'p109-ph-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.setAttribute('aria-invalid', 'false');
  }
  m.classList.add('open');
  document.addEventListener('keydown', handleP109FocusTrap);
  const firstInput = document.getElementById('p109-nh-name');
  if (firstInput) firstInput.focus();
  refreshAquaticNatatoriumToolsLists();
}

function closeAquaticNatatoriumToolsModal() {
  const m = document.getElementById('modal-p109');
  if (m) m.classList.remove('open');
  document.removeEventListener('keydown', handleP109FocusTrap);
  const openBtn = document.getElementById('btn-p109-open');
  if (openBtn) openBtn.focus();
}

function renderAquaticNatatoriumList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.style.cssText = 'display:flex;justify-content:space-between;align-items:center;gap:8px;padding:4px 0;border-bottom:1px solid var(--border,#2b3545);font-size:12px;';
    const txt = document.createElement('span');
    txt.textContent = formatter(item);
    row.appendChild(txt);
    const del = document.createElement('button');
    del.type = 'button';
    del.textContent = 'Delete';
    del.setAttribute('aria-label', `Delete ${item.name || 'item'} #${item.id}`);
    del.addEventListener('click', async () => {
      const err = document.getElementById('p109-form-err');
      const statusEl = document.getElementById('p109-form-status');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(item.id)}`, { method: 'DELETE' });
        if (statusEl) statusEl.textContent = `Deleted ${item.name || 'item'} (#${item.id}).`;
        await refreshAquaticNatatoriumToolsLists();
        await refreshAll();
        const nextBtn = document.getElementById(containerId)?.querySelector('button:not([disabled])');
        const fallbackId = containerId === 'p109-nh-list' ? 'p109-nh-name' : containerId === 'p109-pf-list' ? 'p109-pf-name' : 'p109-ph-name';
        const fallbackEl = document.getElementById(fallbackId);
        if (nextBtn) nextBtn.focus();
        else if (fallbackEl) fallbackEl.focus();
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
      }
    });
    row.appendChild(del);
    box.appendChild(row);
  }
}

async function refreshAquaticNatatoriumToolsLists() {
  const err = document.getElementById('p109-form-err');
  try {
    const [nhs, pfs, phs] = await Promise.all([
      apiJson('/api/studio/aquatic-natatorium/dehumidification-units'),
      apiJson('/api/studio/aquatic-natatorium/filtration-loops'),
      apiJson('/api/studio/aquatic-natatorium/thermal-chemical-systems'),
    ]);
    renderAquaticNatatoriumList(
      'p109-nh-list',
      nhs,
      x => `#${x.id} ${x.name} (${x.pool_activity}) | Evap=${x.evaporation_rate_kg_h} kg/h | OA=${x.oa_rate_l_s_m2} L/s·m2 | NegP=${x.negative_pressure_pct}% | ${x.ashrae_natatorium_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/aquatic-natatorium/dehumidification-units'
    );
    renderAquaticNatatoriumList(
      'p109-pf-list',
      pfs,
      x => `#${x.id} ${x.name} (${x.pool_category}/${x.filter_media}) | T=${x.turnover_hours} h | Flux=${x.filter_flux_m_h} m/h | v_s=${x.suction_velocity_m_s} m/s | ${x.mahc_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/aquatic-natatorium/filtration-loops'
    );
    renderAquaticNatatoriumList(
      'p109-ph-list',
      phs,
      x => `#${x.id} ${x.name} (${x.water_profile}) | Qreq=${x.required_heater_kw} kW | LSI=${x.langelier_saturation_index} | ${x.apsp_mahc_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/aquatic-natatorium/thermal-chemical-systems'
    );
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  }
}

async function submitP109AddNh() {
  const err = document.getElementById('p109-form-err');
  const statusEl = document.getElementById('p109-form-status');
  const btn = document.getElementById('p109-nh-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p109-nh-name');
  const name = (nameEl?.value || '').trim();
  const pool_activity = document.getElementById('p109-nh-activity')?.value || 'lap_competition';
  if (!name) {
    if (nameEl) { nameEl.setAttribute('aria-invalid', 'true'); nameEl.focus(); }
    if (err) err.textContent = 'Dehumidifier unit name is required.';
    return;
  }
  const defaults = {
    lap_competition: { pool_surface_area_m2: 1250, deck_area_m2: 600, water_temp_c: 27, air_temp_c: 28.5, air_rh_pct: 55, air_velocity_m_s: 0.10, outdoor_air_m3_s: 5.0, exhaust_air_m3_s: 5.7, dehumidifier_mrc_kg_h: 220 },
    recreation_leisure: { pool_surface_area_m2: 600, deck_area_m2: 400, water_temp_c: 28, air_temp_c: 29.5, air_rh_pct: 55, air_velocity_m_s: 0.10, outdoor_air_m3_s: 3.0, exhaust_air_m3_s: 3.5, dehumidifier_mrc_kg_h: 180 },
    therapy_hydrotherapy: { pool_surface_area_m2: 150, deck_area_m2: 120, water_temp_c: 33, air_temp_c: 34.5, air_rh_pct: 55, air_velocity_m_s: 0.08, outdoor_air_m3_s: 1.0, exhaust_air_m3_s: 1.2, dehumidifier_mrc_kg_h: 70 },
    waterpark_wave: { pool_surface_area_m2: 1500, deck_area_m2: 1000, water_temp_c: 28, air_temp_c: 30, air_rh_pct: 55, air_velocity_m_s: 0.12, outdoor_air_m3_s: 7.5, exhaust_air_m3_s: 8.6, dehumidifier_mrc_kg_h: 650 },
  };
  const d = defaults[pool_activity] || defaults.lap_competition;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/aquatic-natatorium/dehumidification-units', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, pool_activity, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added dehumidifier ${name}.`;
    await refreshAquaticNatatoriumToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP109AddPf() {
  const err = document.getElementById('p109-form-err');
  const statusEl = document.getElementById('p109-form-status');
  const btn = document.getElementById('p109-pf-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p109-pf-name');
  const name = (nameEl?.value || '').trim();
  const pool_category = document.getElementById('p109-pf-category')?.value || 'competition_50m';
  const filter_media = document.getElementById('p109-pf-media')?.value || 'high_rate_sand';
  if (!name) {
    if (nameEl) { nameEl.setAttribute('aria-invalid', 'true'); nameEl.focus(); }
    if (err) err.textContent = 'Filtration loop name is required.';
    return;
  }
  const catDefaults = {
    competition_50m: { pool_volume_m3: 2500, recirc_flow_m3_h: 450, suction_pipe_dn_mm: 350, return_pipe_dn_mm: 300, loop_length_m: 180, water_temp_c: 27, uv_dose_mj_cm2: 60, areas: { high_rate_sand: 15, regenerative_de: 100, cartridge_pleated: 550 } },
    recreation_pool: { pool_volume_m3: 600, recirc_flow_m3_h: 120, suction_pipe_dn_mm: 200, return_pipe_dn_mm: 150, loop_length_m: 120, water_temp_c: 28, uv_dose_mj_cm2: 50, areas: { high_rate_sand: 4.0, regenerative_de: 30, cartridge_pleated: 150 } },
    therapy_spa: { pool_volume_m3: 25, recirc_flow_m3_h: 60, suction_pipe_dn_mm: 150, return_pipe_dn_mm: 125, loop_length_m: 60, water_temp_c: 36, uv_dose_mj_cm2: 60, areas: { high_rate_sand: 2.0, regenerative_de: 15, cartridge_pleated: 75 } },
    wading_splash: { pool_volume_m3: 40, recirc_flow_m3_h: 50, suction_pipe_dn_mm: 125, return_pipe_dn_mm: 100, loop_length_m: 50, water_temp_c: 29, uv_dose_mj_cm2: 60, areas: { high_rate_sand: 1.8, regenerative_de: 12, cartridge_pleated: 65 } },
  };
  const c = catDefaults[pool_category] || catDefaults.competition_50m;
  const filter_area_m2 = c.areas[filter_media] || c.areas.high_rate_sand;
  const { areas: _areas, ...rest } = c;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/aquatic-natatorium/filtration-loops', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, pool_category, filter_media, filter_area_m2, ...rest, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added filtration loop ${name}.`;
    await refreshAquaticNatatoriumToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP109AddPh() {
  const err = document.getElementById('p109-form-err');
  const statusEl = document.getElementById('p109-form-status');
  const btn = document.getElementById('p109-ph-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p109-ph-name');
  const name = (nameEl?.value || '').trim();
  const water_profile = document.getElementById('p109-ph-profile')?.value || 'competition_chlorine';
  if (!name) {
    if (nameEl) { nameEl.setAttribute('aria-invalid', 'true'); nameEl.focus(); }
    if (err) err.textContent = 'Thermal/chemical system name is required.';
    return;
  }
  const defaults = {
    competition_chlorine: { pool_volume_m3: 2500, pool_surface_area_m2: 1250, target_water_temp_c: 27, makeup_water_temp_c: 12, air_temp_c: 28.5, heatup_hours: 48, cover_credit_fraction: 0.40, installed_heater_kw: 1100, water_ph: 7.45, calcium_hardness_ppm: 300, total_alkalinity_ppm: 100, tds_ppm: 800, free_chlorine_ppm: 2.0 },
    recreation_chlorine: { pool_volume_m3: 600, pool_surface_area_m2: 400, target_water_temp_c: 28, makeup_water_temp_c: 12, air_temp_c: 29.5, heatup_hours: 36, cover_credit_fraction: 0.35, installed_heater_kw: 400, water_ph: 7.45, calcium_hardness_ppm: 300, total_alkalinity_ppm: 100, tds_ppm: 1000, free_chlorine_ppm: 2.5 },
    therapy_spa_chlorine: { pool_volume_m3: 30, pool_surface_area_m2: 25, target_water_temp_c: 38, makeup_water_temp_c: 12, air_temp_c: 32, heatup_hours: 12, cover_credit_fraction: 0.50, installed_heater_kw: 100, water_ph: 7.40, calcium_hardness_ppm: 250, total_alkalinity_ppm: 100, tds_ppm: 1200, free_chlorine_ppm: 3.5 },
    saltwater_chlorinator: { pool_volume_m3: 800, pool_surface_area_m2: 500, target_water_temp_c: 27.5, makeup_water_temp_c: 12, air_temp_c: 29, heatup_hours: 48, cover_credit_fraction: 0.40, installed_heater_kw: 400, water_ph: 7.50, calcium_hardness_ppm: 320, total_alkalinity_ppm: 110, tds_ppm: 3500, free_chlorine_ppm: 2.0 },
  };
  const d = defaults[water_profile] || defaults.competition_chlorine;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/aquatic-natatorium/thermal-chemical-systems', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, water_profile, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added thermal/chemical system ${name}.`;
    await refreshAquaticNatatoriumToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function handleP110FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const m = document.getElementById('modal-p110');
  if (!m || !m.classList.contains('open')) return;
  const focusables = Array.from(m.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"]):not([disabled])'));
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (!focusables.includes(document.activeElement)) { e.preventDefault(); (e.shiftKey ? last : first).focus(); return; }
  if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
  else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
}

function openIceRinkToolsModal() {
  const m = document.getElementById('modal-p110');
  if (!m) return;
  const err = document.getElementById('p110-form-err');
  if (err) err.textContent = '';
  const statusEl = document.getElementById('p110-form-status');
  if (statusEl) statusEl.textContent = '';
  for (const id of ['p110-is-name', 'p110-id-name', 'p110-fh-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.setAttribute('aria-invalid', 'false');
  }
  m.classList.add('open');
  document.addEventListener('keydown', handleP110FocusTrap);
  const firstInput = document.getElementById('p110-is-name');
  if (firstInput) firstInput.focus();
  refreshIceRinkToolsLists();
}

function closeIceRinkToolsModal() {
  const m = document.getElementById('modal-p110');
  if (m) m.classList.remove('open');
  document.removeEventListener('keydown', handleP110FocusTrap);
  const openBtn = document.getElementById('btn-p110-open');
  if (openBtn) openBtn.focus();
}

function renderIceRinkList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.style.cssText = 'display:flex;justify-content:space-between;align-items:center;gap:8px;padding:4px 0;border-bottom:1px solid var(--border,#2b3545);font-size:12px;';
    const txt = document.createElement('span');
    txt.textContent = formatter(item);
    row.appendChild(txt);
    const del = document.createElement('button');
    del.type = 'button';
    del.textContent = 'Delete';
    del.setAttribute('aria-label', `Delete ${item.name || 'item'} #${item.id}`);
    del.addEventListener('click', async () => {
      const err = document.getElementById('p110-form-err');
      const statusEl = document.getElementById('p110-form-status');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(item.id)}`, { method: 'DELETE' });
        if (statusEl) statusEl.textContent = `Deleted ${item.name || 'item'} (#${item.id}).`;
        await refreshIceRinkToolsLists();
        await refreshAll();
        const nextBtn = document.getElementById(containerId)?.querySelector('button:not([disabled])');
        const fallbackId = containerId === 'p110-is-list' ? 'p110-is-name' : containerId === 'p110-id-list' ? 'p110-id-name' : 'p110-fh-name';
        const fallbackEl = document.getElementById(fallbackId);
        if (nextBtn) nextBtn.focus();
        else if (fallbackEl) fallbackEl.focus();
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
      }
    });
    row.appendChild(del);
    box.appendChild(row);
  }
}

async function refreshIceRinkToolsLists() {
  const err = document.getElementById('p110-form-err');
  try {
    const [iss, ids, fhs] = await Promise.all([
      apiJson('/api/studio/ice-rink/slab-piping-systems'),
      apiJson('/api/studio/ice-rink/dehumidification-units'),
      apiJson('/api/studio/ice-rink/subfloor-heat-recovery'),
    ]);
    renderIceRinkList(
      'p110-is-list',
      iss,
      x => `#${x.id} ${x.name} (${x.profile}/${x.coolant}) | Q=${x.total_peak_load_kw} kW (${x.total_peak_load_tr} TR) | v=${x.brine_velocity_m_s} m/s | ${x.ashrae_ch44_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/ice-rink/slab-piping-systems'
    );
    renderIceRinkList(
      'p110-id-list',
      ids,
      x => `#${x.id} ${x.name} (${x.profile}/${x.resurfacer_fuel}) | DP=${x.arena_dew_point_c} C | Load=${x.total_moisture_load_kg_h} kg/h | ${x.ashrae_62_1_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/ice-rink/dehumidification-units'
    );
    renderIceRinkList(
      'p110-fh-list',
      fhs,
      x => `#${x.id} ${x.name} (${x.subfloor_type}) | R=${x.insulation_r_value_m2k_w} | Qsub=${x.required_subfloor_kw} kW | CO2e=${x.annual_co2e_avoided_tonnes} t/yr | ${x.frost_heave_protected ? 'OK' : 'CHECK'}`,
      '/api/studio/ice-rink/subfloor-heat-recovery'
    );
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  }
}

async function submitP110AddIs() {
  const err = document.getElementById('p110-form-err');
  const statusEl = document.getElementById('p110-form-status');
  const btn = document.getElementById('p110-is-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p110-is-name');
  const name = (nameEl?.value || '').trim();
  const profile = document.getElementById('p110-is-profile')?.value || 'nhl_hockey';
  const coolant = document.getElementById('p110-is-coolant')?.value || 'calcium_chloride_brine';
  if (!name) {
    if (nameEl) { nameEl.setAttribute('aria-invalid', 'true'); nameEl.focus(); }
    if (err) err.textContent = 'Slab piping system name is required.';
    return;
  }
  const defaults = {
    nhl_hockey: { ice_length_m: 60.96, ice_width_m: 25.91, ice_surface_temp_c: -5.0, arena_air_temp_c: 13.0, arena_rh_pct: 45.0, ceiling_temp_c: 16.0, ceiling_emissivity: 0.08, lighting_power_w_m2: 12.0, resurfacing_events_per_day: 10, brine_delta_t_c: 1.05, header_pipe_dn_mm: 340.0, loop_equiv_length_m: 150.0, installed_refrigeration_kw: 500.0 },
    iihf_olympic: { ice_length_m: 60.0, ice_width_m: 30.0, ice_surface_temp_c: -5.0, arena_air_temp_c: 13.0, arena_rh_pct: 45.0, ceiling_temp_c: 16.0, ceiling_emissivity: 0.08, lighting_power_w_m2: 14.0, resurfacing_events_per_day: 12, brine_delta_t_c: 1.1, header_pipe_dn_mm: 350.0, loop_equiv_length_m: 160.0, installed_refrigeration_kw: 600.0 },
    figure_skating: { ice_length_m: 60.0, ice_width_m: 26.0, ice_surface_temp_c: -4.0, arena_air_temp_c: 13.0, arena_rh_pct: 45.0, ceiling_temp_c: 16.0, ceiling_emissivity: 0.08, lighting_power_w_m2: 12.0, resurfacing_events_per_day: 8, brine_delta_t_c: 1.05, header_pipe_dn_mm: 330.0, loop_equiv_length_m: 150.0, installed_refrigeration_kw: 500.0 },
    curling_sheet: { ice_length_m: 45.7, ice_width_m: 5.0, ice_surface_temp_c: -4.5, arena_air_temp_c: 8.0, arena_rh_pct: 45.0, ceiling_temp_c: 12.0, ceiling_emissivity: 0.08, lighting_power_w_m2: 10.0, resurfacing_events_per_day: 4, brine_delta_t_c: 1.0, header_pipe_dn_mm: 150.0, loop_equiv_length_m: 110.0, installed_refrigeration_kw: 120.0 },
    recreational_public: { ice_length_m: 56.0, ice_width_m: 26.0, ice_surface_temp_c: -3.5, arena_air_temp_c: 13.0, arena_rh_pct: 48.0, ceiling_temp_c: 16.0, ceiling_emissivity: 0.09, lighting_power_w_m2: 10.0, resurfacing_events_per_day: 8, brine_delta_t_c: 1.05, header_pipe_dn_mm: 320.0, loop_equiv_length_m: 140.0, installed_refrigeration_kw: 450.0 },
  };
  const d = defaults[profile] || defaults.nhl_hockey;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/ice-rink/slab-piping-systems', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, profile, coolant, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added slab piping system ${name}.`;
    await refreshIceRinkToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP110AddId() {
  const err = document.getElementById('p110-form-err');
  const statusEl = document.getElementById('p110-form-status');
  const btn = document.getElementById('p110-id-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p110-id-name');
  const name = (nameEl?.value || '').trim();
  const profile = document.getElementById('p110-id-profile')?.value || 'competition_spectator';
  const resurfacer_fuel = document.getElementById('p110-id-fuel')?.value || 'electric_battery';
  if (!name) {
    if (nameEl) { nameEl.setAttribute('aria-invalid', 'true'); nameEl.focus(); }
    if (err) err.textContent = 'Arena dehumidifier name is required.';
    return;
  }
  const exhaustForArea = (area) => (resurfacer_fuel === 'electric_battery' ? 0.0 : area * 1.6);
  const defaults = {
    competition_spectator: { arena_floor_area_m2: 3200, ice_surface_temp_c: -5.0, arena_air_temp_c: 13.0, arena_rh_pct: 45.0, spectator_count: 1200, outdoor_air_l_s: 4200, outdoor_humidity_ratio_g_kg: 12.0, infiltration_ach: 0.15, arena_volume_m3: 36000, resurfacer_exhaust_l_s: exhaustForArea(3200), desiccant_mrc_kg_h: 260 },
    practice_training: { arena_floor_area_m2: 2400, ice_surface_temp_c: -5.0, arena_air_temp_c: 12.0, arena_rh_pct: 45.0, spectator_count: 250, outdoor_air_l_s: 1600, outdoor_humidity_ratio_g_kg: 11.0, infiltration_ach: 0.12, arena_volume_m3: 24000, resurfacer_exhaust_l_s: exhaustForArea(2400), desiccant_mrc_kg_h: 120 },
    curling_club: { arena_floor_area_m2: 1200, ice_surface_temp_c: -4.5, arena_air_temp_c: 8.0, arena_rh_pct: 45.0, spectator_count: 100, outdoor_air_l_s: 700, outdoor_humidity_ratio_g_kg: 10.0, infiltration_ach: 0.10, arena_volume_m3: 8000, resurfacer_exhaust_l_s: exhaustForArea(1200), desiccant_mrc_kg_h: 60 },
    multi_purpose_arena: { arena_floor_area_m2: 5000, ice_surface_temp_c: -5.0, arena_air_temp_c: 14.0, arena_rh_pct: 44.0, spectator_count: 3000, outdoor_air_l_s: 9500, outdoor_humidity_ratio_g_kg: 12.0, infiltration_ach: 0.15, arena_volume_m3: 65000, resurfacer_exhaust_l_s: exhaustForArea(5000), desiccant_mrc_kg_h: 600 },
  };
  const d = defaults[profile] || defaults.competition_spectator;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/ice-rink/dehumidification-units', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, profile, resurfacer_fuel, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added arena dehumidifier ${name}.`;
    await refreshIceRinkToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP110AddFh() {
  const err = document.getElementById('p110-form-err');
  const statusEl = document.getElementById('p110-form-status');
  const btn = document.getElementById('p110-fh-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p110-fh-name');
  const name = (nameEl?.value || '').trim();
  const subfloor_type = document.getElementById('p110-fh-type')?.value || 'heated_concrete_slab';
  if (!name) {
    if (nameEl) { nameEl.setAttribute('aria-invalid', 'true'); nameEl.focus(); }
    if (err) err.textContent = 'Sub-floor heat recovery system name is required.';
    return;
  }
  const defaults = {
    heated_concrete_slab: { rink_area_m2: 1580, brine_temp_c: -10.0, target_subfloor_temp_c: 6.0, insulation_thickness_mm: 100, insulation_k_w_mk: 0.029, glycol_concentration_pct: 35, plant_evaporator_kw: 350, plant_cop: 3.2, installed_subfloor_heating_kw: 25, dhw_snowmelt_demand_kw: 85, operating_hours_per_year: 5000 },
    sand_floor_seasonal: { rink_area_m2: 1580, brine_temp_c: -9.5, target_subfloor_temp_c: 5.5, insulation_thickness_mm: 100, insulation_k_w_mk: 0.029, glycol_concentration_pct: 35, plant_evaporator_kw: 320, plant_cop: 3.0, installed_subfloor_heating_kw: 25, dhw_snowmelt_demand_kw: 60, operating_hours_per_year: 3500 },
    elevated_structural_deck: { rink_area_m2: 1800, brine_temp_c: -10.5, target_subfloor_temp_c: 6.5, insulation_thickness_mm: 120, insulation_k_w_mk: 0.028, glycol_concentration_pct: 38, plant_evaporator_kw: 420, plant_cop: 3.3, installed_subfloor_heating_kw: 30, dhw_snowmelt_demand_kw: 95, operating_hours_per_year: 6000 },
  };
  const d = defaults[subfloor_type] || defaults.heated_concrete_slab;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/ice-rink/subfloor-heat-recovery', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, subfloor_type, ...d, locked: false }),
    });
    if (statusEl) statusEl.textContent = `Added sub-floor heat recovery system ${name}.`;
    await refreshIceRinkToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function handleP111FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const m = document.getElementById('modal-p111');
  if (!m || !m.classList.contains('open')) return;
  const focusables = Array.from(m.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"]):not([disabled])'));
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (!focusables.includes(document.activeElement)) { e.preventDefault(); (e.shiftKey ? last : first).focus(); return; }
  if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
  else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
}

function openCommercialKitchenToolsModal() {
  const m = document.getElementById('modal-p111');
  if (!m) return;
  const err = document.getElementById('p111-form-err');
  if (err) err.textContent = '';
  const statusEl = document.getElementById('p111-form-status');
  if (statusEl) statusEl.textContent = '';
  for (const id of ['p111-kh-name', 'p111-gi-name', 'p111-kf-name']) {
    const inp = document.getElementById(id);
    if (inp) {
      inp.setAttribute('aria-invalid', 'false');
      inp.removeAttribute('aria-describedby');
    }
  }
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  for (const btnId of ['p111-kh-create', 'p111-gi-create', 'p111-kf-create']) {
    const b = document.getElementById(btnId);
    if (b) b.disabled = isViewer;
  }
  m.classList.add('open');
  document.addEventListener('keydown', handleP111FocusTrap);
  const firstInput = document.getElementById('p111-kh-name');
  if (firstInput) firstInput.focus();
  refreshCommercialKitchenToolsLists();
}

function closeCommercialKitchenToolsModal() {
  const m = document.getElementById('modal-p111');
  if (m) m.classList.remove('open');
  document.removeEventListener('keydown', handleP111FocusTrap);
  const openBtn = document.getElementById('btn-p111-open');
  if (openBtn) openBtn.focus();
}

function renderCommercialKitchenList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'p111-list-row';
    const txt = document.createElement('span');
    txt.textContent = formatter(item);
    row.appendChild(txt);
    const del = document.createElement('button');
    del.type = 'button';
    del.textContent = 'Delete';
    del.disabled = isViewer;
    del.setAttribute('aria-label', `Delete ${item.name || 'item'} #${item.id}`);
    del.addEventListener('click', async () => {
      const err = document.getElementById('p111-form-err');
      const statusEl = document.getElementById('p111-form-status');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(item.id)}`, { method: 'DELETE' });
        if (statusEl) statusEl.textContent = `Deleted ${item.name || 'item'} (#${item.id}).`;
        await refreshCommercialKitchenToolsLists();
        await refreshAll();
        const nextBtn = document.getElementById(containerId)?.querySelector('button:not([disabled])');
        const fallbackId = containerId === 'p111-kh-list' ? 'p111-kh-name' : containerId === 'p111-gi-list' ? 'p111-gi-name' : 'p111-kf-name';
        const fallbackEl = document.getElementById(fallbackId);
        if (nextBtn) nextBtn.focus();
        else if (fallbackEl) fallbackEl.focus();
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
      }
    });
    row.appendChild(del);
    box.appendChild(row);
  }
}

async function refreshCommercialKitchenToolsLists() {
  const err = document.getElementById('p111-form-err');
  try {
    const [khs, gis, kfs] = await Promise.all([
      apiJson('/api/studio/kitchen/exhaust-hoods'),
      apiJson('/api/studio/kitchen/grease-interceptors'),
      apiJson('/api/studio/kitchen/fire-suppression'),
    ]);
    renderCommercialKitchenList(
      'p111-kh-list',
      khs,
      x => `#${x.id} ${x.name} (${x.hood_type}/${x.duty_class}) | Q=${x.exhaust_airflow_l_s} L/s | v=${x.duct_velocity_m_s} m/s | Ps=${x.fan_static_pressure_pa} Pa | ${x.ashrae_154_nfpa_96_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/kitchen/exhaust-hoods'
    );
    renderCommercialKitchenList(
      'p111-gi-list',
      gis,
      x => `#${x.id} ${x.name} (${x.interceptor_type}/${x.facility_class}) | RT=${x.retention_time_min} min | FOG=${x.fog_utilization_pct}% | v=${x.drain_velocity_m_s} m/s | ${x.ipc_pdi_g101_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/kitchen/grease-interceptors'
    );
    renderCommercialKitchenList(
      'p111-kf-list',
      kfs,
      x => `#${x.id} ${x.name} (${x.agent}/${x.hazard_class}) | Pts=${x.installed_flow_points}/${x.required_flow_points} | Vol=${x.installed_agent_volume_l} L | ${x.nfpa_96_ul300_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/kitchen/fire-suppression'
    );
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  }
}

async function submitP111AddKh() {
  const err = document.getElementById('p111-form-err');
  const statusEl = document.getElementById('p111-form-status');
  const btn = document.getElementById('p111-kh-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p111-kh-name');
  const name = (nameEl?.value || '').trim();
  const hood_type = document.getElementById('p111-kh-type')?.value || 'type_i_wall_canopy';
  const duty_class = document.getElementById('p111-kh-duty')?.value || 'heavy_duty';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p111-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'Exhaust hood name is required.';
    return;
  }
  const linearRates = {
    type_i_wall_canopy: { light_duty: 310, medium_duty: 465, heavy_duty: 620, extra_heavy_duty: 850 },
    type_i_island_canopy: { light_duty: 620, medium_duty: 775, heavy_duty: 930, extra_heavy_duty: 1085 },
    type_i_backshelf: { light_duty: 310, medium_duty: 465, heavy_duty: 620, extra_heavy_duty: 775 },
    type_ii_condensate: { light_duty: 230, medium_duty: 260, heavy_duty: 310, extra_heavy_duty: 350 },
  };
  const hood_length_m = 3.6;
  const rate = (linearRates[hood_type] || linearRates.type_i_wall_canopy)[duty_class] || 620;
  const exhaust_airflow_l_s = Math.round(rate * hood_length_m * 1.15);
  const makeup_air_l_s = Math.round(exhaust_airflow_l_s * 0.85);
  const targetAreaM2 = (exhaust_airflow_l_s / 1000.0) / 7.2;
  const sideMm = Math.max(250, Math.round((Math.sqrt(targetAreaM2) * 1000.0) / 25.0) * 25);
  const duct_width_mm = Math.min(2000, sideMm + 50);
  const duct_height_mm = Math.max(200, sideMm - 25);
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/kitchen/exhaust-hoods', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        hood_type,
        duty_class,
        hood_length_m,
        hood_width_m: 1.35,
        hood_overhang_mm: 200.0,
        exhaust_airflow_l_s,
        makeup_air_l_s,
        duct_width_mm,
        duct_height_mm,
        duct_length_m: 24.0,
        fitting_loss_coeff_sum: 4.2,
        filter_pressure_drop_pa: 140.0,
        fan_efficiency: 0.68,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added kitchen exhaust hood ${name}.`;
    await refreshCommercialKitchenToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP111AddGi() {
  const err = document.getElementById('p111-form-err');
  const statusEl = document.getElementById('p111-form-status');
  const btn = document.getElementById('p111-gi-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p111-gi-name');
  const name = (nameEl?.value || '').trim();
  const interceptor_type = document.getElementById('p111-gi-type')?.value || 'gravity_exterior_tank';
  const facility_class = document.getElementById('p111-gi-facility')?.value || 'full_service_restaurant';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p111-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'Grease interceptor name is required.';
    return;
  }
  const giPresets = {
    gravity_exterior_tank: { interceptor_liquid_vol_l: 7500.0, fog_storage_capacity_kg: 500.0, pumpout_interval_days: 30 },
    hydromechanical_pdi_g101: { interceptor_liquid_vol_l: 450.0, fog_storage_capacity_kg: 200.0, pumpout_interval_days: 14 },
    automatic_grease_removal: { interceptor_liquid_vol_l: 320.0, fog_storage_capacity_kg: 120.0, pumpout_interval_days: 7 },
  };
  const giSizing = giPresets[interceptor_type] || giPresets.gravity_exterior_tank;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/kitchen/grease-interceptors', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        interceptor_type,
        facility_class,
        fixture_unit_dfu: 28,
        peak_influent_flow_l_s: 3.2,
        interceptor_liquid_vol_l: giSizing.interceptor_liquid_vol_l,
        rated_flow_capacity_l_s: 4.5,
        fog_storage_capacity_kg: giSizing.fog_storage_capacity_kg,
        daily_meals_served: 400,
        pumpout_interval_days: giSizing.pumpout_interval_days,
        influent_temp_c: 48.0,
        drain_pipe_dn_mm: 75.0,
        drain_pipe_length_m: 22.0,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added grease interceptor ${name}.`;
    await refreshCommercialKitchenToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function submitP111AddKf() {
  const err = document.getElementById('p111-form-err');
  const statusEl = document.getElementById('p111-form-status');
  const btn = document.getElementById('p111-kf-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p111-kf-name');
  const name = (nameEl?.value || '').trim();
  const agent = document.getElementById('p111-kf-agent')?.value || 'potassium_carbonate_wet_chem';
  const hazard_class = document.getElementById('p111-kf-hazard')?.value || 'deep_fat_fryer_line';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p111-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'Fire suppression system name is required.';
    return;
  }
  const kfAgentVolume = {
    potassium_carbonate_wet_chem: 48.0,
    potassium_acetate_wet_chem: 44.0,
    water_mist_ul300: 90.0,
  };
  const installed_agent_volume_l = kfAgentVolume[agent] || 48.0;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/kitchen/fire-suppression', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        agent,
        hazard_class,
        hood_length_m: 3.6,
        protected_appliances_count: 6,
        duct_exhaust_collars_count: 2,
        installed_flow_points: 26,
        installed_agent_volume_l,
        discharge_duration_s: 45.0,
        fuel_electric_shunt_interlock: true,
        manual_pull_distance_m: 5.5,
        class_k_extinguisher_distance_m: 6.5,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added kitchen fire suppression system ${name}.`;
    await refreshCommercialKitchenToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function handleP112FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const m = document.getElementById('modal-p112');
  if (!m || !m.classList.contains('open')) return;
  const focusables = Array.from(m.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"]):not([disabled])'));
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (!focusables.includes(document.activeElement)) { e.preventDefault(); (e.shiftKey ? last : first).focus(); return; }
  if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
  else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
}

function openVerticalTransportToolsModal() {
  const m = document.getElementById('modal-p112');
  if (!m) return;
  const err = document.getElementById('p112-form-err');
  if (err) err.textContent = '';
  const statusEl = document.getElementById('p112-form-status');
  if (statusEl) statusEl.textContent = '';
  for (const id of ['p112-el-name', 'p112-es-name', 'p112-fs-name']) {
    const inp = document.getElementById(id);
    if (inp) {
      inp.setAttribute('aria-invalid', 'false');
      inp.removeAttribute('aria-describedby');
    }
  }
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  for (const btnId of ['p112-el-create', 'p112-es-create', 'p112-fs-create']) {
    const b = document.getElementById(btnId);
    if (b) b.disabled = isViewer;
  }
  m.classList.add('open');
  document.addEventListener('keydown', handleP112FocusTrap);
  const focusTarget = document.getElementById(isViewer ? 'btn-p112-close' : 'p112-el-name');
  if (focusTarget) focusTarget.focus();
  refreshVerticalTransportToolsLists();
}

function closeVerticalTransportToolsModal() {
  const m = document.getElementById('modal-p112');
  if (m) m.classList.remove('open');
  document.removeEventListener('keydown', handleP112FocusTrap);
  const openBtn = document.getElementById('btn-p112-open');
  if (openBtn) openBtn.focus();
}

function renderVerticalTransportList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'p112-list-row';
    const txt = document.createElement('span');
    txt.textContent = formatter(item);
    row.appendChild(txt);
    const del = document.createElement('button');
    del.type = 'button';
    del.textContent = 'Delete';
    del.disabled = isViewer;
    del.setAttribute('aria-label', `Delete ${item.name || 'item'} #${item.id}`);
    del.addEventListener('click', async () => {
      const err = document.getElementById('p112-form-err');
      const statusEl = document.getElementById('p112-form-status');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(item.id)}`, { method: 'DELETE' });
        if (statusEl) statusEl.textContent = `Deleted ${item.name || 'item'} (#${item.id}).`;
        await refreshVerticalTransportToolsLists();
        await refreshAll();
        const nextBtn = document.getElementById(containerId)?.querySelector('button:not([disabled])');
        const fallbackId = containerId === 'p112-el-list' ? 'p112-el-name' : containerId === 'p112-es-list' ? 'p112-es-name' : 'p112-fs-name';
        const fallbackEl = document.getElementById(fallbackId);
        if (nextBtn) nextBtn.focus();
        else if (fallbackEl) fallbackEl.focus();
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
      }
    });
    row.appendChild(del);
    box.appendChild(row);
  }
}

async function refreshVerticalTransportToolsLists() {
  const err = document.getElementById('p112-form-err');
  try {
    const [els, ess, fss] = await Promise.all([
      apiJson('/api/studio/vertical-transport/elevator-banks'),
      apiJson('/api/studio/vertical-transport/escalators'),
      apiJson('/api/studio/vertical-transport/fire-hoistways'),
    ]);
    renderVerticalTransportList(
      'p112-el-list',
      els,
      x => `#${x.id} ${x.name} (${x.drive_type}/${x.building_class}) | INT=${x.interval_s}s | HC5=${x.handling_capacity_5min_pct}% | P=${x.motor_power_kw} kW | ${x.cibse_asme_a17_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/vertical-transport/elevator-banks'
    );
    renderVerticalTransportList(
      'p112-es-list',
      ess,
      x => `#${x.id} ${x.name} (${x.system_type}/${x.step_width}) | Cap=${x.practical_capacity_pph} pph | Span=${x.truss_span_m}m | P=${x.drive_power_kw} kW | ${x.en115_asme_a17_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/vertical-transport/escalators'
    );
    renderVerticalTransportList(
      'p112-fs-list',
      fss,
      x => `#${x.id} ${x.name} (${x.hoistway_class}/${x.injection_type}) | dP=${x.design_pressure_pa} Pa | Q=${x.installed_fan_airflow_m3_s} m3/s | ${x.ibc_nfpa92_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/vertical-transport/fire-hoistways'
    );
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  }
}

async function submitP112AddEl() {
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer) return;
  const err = document.getElementById('p112-form-err');
  const statusEl = document.getElementById('p112-form-status');
  const btn = document.getElementById('p112-el-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p112-el-name');
  const name = (nameEl?.value || '').trim();
  const drive_type = document.getElementById('p112-el-drive')?.value || 'gearless_traction';
  const building_class = document.getElementById('p112-el-class')?.value || 'commercial_office_standard';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p112-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'Elevator bank name is required.';
    return;
  }
  if (nameEl) {
    nameEl.setAttribute('aria-invalid', 'false');
    nameEl.removeAttribute('aria-describedby');
  }
  const drivePresets = {
    geared_traction: { served_floors: 10, floor_to_floor_m: 3.6, rated_speed_m_s: 2.0, cars_in_group: 6, population_served: 550, pit_depth_m: 2.2, overhead_clearance_m: 4.8 },
    gearless_traction: { served_floors: 16, floor_to_floor_m: 3.8, rated_speed_m_s: 4.0, cars_in_group: 6, population_served: 700, pit_depth_m: 3.2, overhead_clearance_m: 6.2 },
    mrl_permanent_magnet: { served_floors: 12, floor_to_floor_m: 3.6, rated_speed_m_s: 2.5, cars_in_group: 6, population_served: 600, pit_depth_m: 2.4, overhead_clearance_m: 5.0 },
    hydraulic_roped: { served_floors: 4, floor_to_floor_m: 3.6, rated_speed_m_s: 0.75, cars_in_group: 4, population_served: 360, pit_depth_m: 1.8, overhead_clearance_m: 4.2 },
  };
  const preset = drivePresets[drive_type] || drivePresets.gearless_traction;
  const rated_capacity_kg = building_class === 'hospital_clinical' ? 2000.0 : 1600.0;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/vertical-transport/elevator-banks', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        drive_type,
        building_class,
        cars_in_group: preset.cars_in_group,
        served_floors: preset.served_floors,
        floor_to_floor_m: preset.floor_to_floor_m,
        rated_capacity_kg,
        rated_speed_m_s: preset.rated_speed_m_s,
        accel_m_s2: 1.0,
        door_cycle_time_s: 5.5,
        population_served: preset.population_served,
        pit_depth_m: preset.pit_depth_m,
        overhead_clearance_m: preset.overhead_clearance_m,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added elevator bank ${name}.`;
    await refreshVerticalTransportToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer;
  }
}

async function submitP112AddEs() {
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer) return;
  const err = document.getElementById('p112-form-err');
  const statusEl = document.getElementById('p112-form-status');
  const btn = document.getElementById('p112-es-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p112-es-name');
  const name = (nameEl?.value || '').trim();
  const system_type = document.getElementById('p112-es-type')?.value || 'commercial_escalator';
  const step_width = document.getElementById('p112-es-width')?.value || 'width_1000_mm';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p112-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'Escalator / walkway name is required.';
    return;
  }
  if (nameEl) {
    nameEl.setAttribute('aria-invalid', 'false');
    nameEl.removeAttribute('aria-describedby');
  }
  const sysPresets = {
    commercial_escalator: { inclination_deg: 30.0, vertical_rise_m: 5.0, horizontal_run_m: 8.66, rated_speed_m_s: 0.50 },
    heavy_transit_escalator: { inclination_deg: 30.0, vertical_rise_m: 9.0, horizontal_run_m: 15.59, rated_speed_m_s: 0.65 },
    inclined_moving_walkway: { inclination_deg: 10.0, vertical_rise_m: 3.0, horizontal_run_m: 17.01, rated_speed_m_s: 0.50 },
    horizontal_moving_walkway: { inclination_deg: 0.0, vertical_rise_m: 0.0, horizontal_run_m: 40.0, rated_speed_m_s: 0.65 },
  };
  const sp = sysPresets[system_type] || sysPresets.commercial_escalator;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/vertical-transport/escalators', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        system_type,
        step_width,
        vertical_rise_m: sp.vertical_rise_m,
        inclination_deg: sp.inclination_deg,
        horizontal_run_m: sp.horizontal_run_m,
        rated_speed_m_s: sp.rated_speed_m_s,
        headroom_clearance_m: 2.5,
        truss_dead_load_kn_m: 12.0,
        motor_efficiency: 0.85,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added escalator / walkway ${name}.`;
    await refreshVerticalTransportToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer;
  }
}

async function submitP112AddFs() {
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer) return;
  const err = document.getElementById('p112-form-err');
  const statusEl = document.getElementById('p112-form-status');
  const btn = document.getElementById('p112-fs-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p112-fs-name');
  const name = (nameEl?.value || '').trim();
  const hoistway_class = document.getElementById('p112-fs-class')?.value || 'fsae_ibc_3007';
  const injection_type = document.getElementById('p112-fs-inj')?.value || 'multiple_injection';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p112-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'Fire-service hoistway name is required.';
    return;
  }
  if (nameEl) {
    nameEl.setAttribute('aria-invalid', 'false');
    nameEl.removeAttribute('aria-describedby');
  }
  const isMulti = injection_type === 'multiple_injection';
  const shaft_height_m = isMulti ? 60.0 : 26.0;
  const served_floors = isMulti ? 15 : 7;
  const installed_fan_airflow_m3_s = isMulti ? 16.0 : 9.0;
  const lobby_area_m2 = hoistway_class === 'oee_ibc_3008' ? 28.0 : 16.0;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/vertical-transport/fire-hoistways', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        hoistway_class,
        injection_type,
        shaft_height_m,
        served_floors,
        cars_in_hoistway: 2,
        design_pressure_pa: 37.5,
        installed_fan_airflow_m3_s,
        lobby_area_m2,
        door_width_m: 1.0,
        door_height_m: 2.1,
        door_closer_force_n: 45.0,
        shaft_fire_rating_hr: 2.0,
        standby_power_kva: 150.0,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added fire-service hoistway ${name}.`;
    await refreshVerticalTransportToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer;
  }
}

function handleP113FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const m = document.getElementById('modal-p113');
  if (!m || !m.classList.contains('open')) return;
  const focusables = Array.from(m.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"]):not([disabled])'));
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (!focusables.includes(document.activeElement)) { e.preventDefault(); (e.shiftKey ? last : first).focus(); return; }
  if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
  else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
}

function openParkingEvToolsModal() {
  const m = document.getElementById('modal-p113');
  if (!m) return;
  const err = document.getElementById('p113-form-err');
  if (err) err.textContent = '';
  const statusEl = document.getElementById('p113-form-status');
  if (statusEl) statusEl.textContent = '';
  for (const id of ['p113-pg-name', 'p113-ev-name', 'p113-ef-name']) {
    const inp = document.getElementById(id);
    if (inp) {
      inp.setAttribute('aria-invalid', 'false');
      inp.removeAttribute('aria-describedby');
    }
  }
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  for (const btnId of ['p113-pg-create', 'p113-ev-create', 'p113-ef-create']) {
    const b = document.getElementById(btnId);
    if (b) b.disabled = isViewer;
  }
  m.classList.add('open');
  document.addEventListener('keydown', handleP113FocusTrap);
  const focusTarget = document.getElementById(isViewer ? 'btn-p113-close' : 'p113-pg-name');
  if (focusTarget) focusTarget.focus();
  refreshParkingEvToolsLists();
}

function closeParkingEvToolsModal() {
  const m = document.getElementById('modal-p113');
  if (m) m.classList.remove('open');
  document.removeEventListener('keydown', handleP113FocusTrap);
  const openBtn = document.getElementById('btn-p113-open');
  if (openBtn) openBtn.focus();
}

function renderParkingEvList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'p113-list-row';
    const txt = document.createElement('span');
    txt.textContent = formatter(item);
    row.appendChild(txt);
    const del = document.createElement('button');
    del.type = 'button';
    del.textContent = 'Delete';
    del.disabled = isViewer;
    del.setAttribute('aria-label', `Delete ${item.name || 'item'} #${item.id}`);
    del.addEventListener('click', async () => {
      if (isViewer) return;
      const err = document.getElementById('p113-form-err');
      const statusEl = document.getElementById('p113-form-status');
      if (err) err.textContent = '';
      del.disabled = true;
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(item.id)}`, { method: 'DELETE' });
        if (statusEl) statusEl.textContent = `Deleted ${item.name || 'item'} (#${item.id}).`;
        await refreshParkingEvToolsLists();
        await refreshAll();
        const nextBtn = document.getElementById(containerId)?.querySelector('button:not([disabled])');
        const fallbackId = containerId === 'p113-pg-list' ? 'p113-pg-name' : containerId === 'p113-ev-list' ? 'p113-ev-name' : 'p113-ef-name';
        const fallbackEl = document.getElementById(fallbackId);
        if (nextBtn) nextBtn.focus();
        else if (fallbackEl) fallbackEl.focus();
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
      } finally {
        if (del.isConnected) del.disabled = isViewer;
      }
    });
    row.appendChild(del);
    box.appendChild(row);
  }
}

async function refreshParkingEvToolsLists() {
  const err = document.getElementById('p113-form-err');
  try {
    const [pgs, evs, efs] = await Promise.all([
      apiJson('/api/studio/parking-ev/ventilation'),
      apiJson('/api/studio/parking-ev/ev-charging'),
      apiJson('/api/studio/parking-ev/fire-protection'),
    ]);
    renderParkingEvList(
      'p113-pg-list',
      pgs,
      x => `#${x.id} ${x.name} (${x.ventilation_mode}/${x.fuel_fleet_mix}) | Q=${x.exhaust_airflow_m3_s} m3/s | CO=${x.steady_state_co_ppm} ppm | P=${x.fan_power_kw} kW | ${x.imc404_ashrae62_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/parking-ev/ventilation'
    );
    renderParkingEvList(
      'p113-ev-list',
      evs,
      x => `#${x.id} ${x.name} (${x.charger_level}/${x.load_management}) | Dem=${x.demand_kw} kW | NEC=${x.nec_continuous_load_kva} kVA | VD=${x.feeder_voltage_drop_pct}% | ${x.nec625_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/parking-ev/ev-charging'
    );
    renderParkingEvList(
      'p113-ef-list',
      efs,
      x => `#${x.id} ${x.name} (${x.structure_type}/${x.hazard_class}) | Flow=${x.total_flow_lpm} L/min | Stor=${x.required_storage_m3} m3 | ${x.nfpa88a_nfpa13_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/parking-ev/fire-protection'
    );
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  }
}

async function submitP113AddPg() {
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer) return;
  const err = document.getElementById('p113-form-err');
  const statusEl = document.getElementById('p113-form-status');
  const btn = document.getElementById('p113-pg-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p113-pg-name');
  const name = (nameEl?.value || '').trim();
  const ventilation_mode = document.getElementById('p113-pg-mode')?.value || 'demand_controlled_co_no2';
  const fuel_fleet_mix = document.getElementById('p113-pg-fleet')?.value || 'mixed_ice_ev_fleet';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p113-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'Garage ventilation zone name is required.';
    return;
  }
  if (nameEl) {
    nameEl.setAttribute('aria-invalid', 'false');
    nameEl.removeAttribute('aria-describedby');
  }
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/parking-ev/ventilation', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        ventilation_mode,
        fuel_fleet_mix,
        floor_area_m2: 4000.0,
        ceiling_height_m: 3.2,
        total_spaces: 120,
        peak_activity_pct: 2.5,
        exhaust_airflow_m3_s: 20.0,
        makeup_airflow_m3_s: 18.0,
        static_pressure_pa: 350.0,
        fan_efficiency: 0.72,
        co_sensor_count: 10,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added parking ventilation zone ${name}.`;
    await refreshParkingEvToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer;
  }
}

async function submitP113AddEv() {
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer) return;
  const err = document.getElementById('p113-form-err');
  const statusEl = document.getElementById('p113-form-status');
  const btn = document.getElementById('p113-ev-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p113-ev-name');
  const name = (nameEl?.value || '').trim();
  const charger_level = document.getElementById('p113-ev-level')?.value || 'level2_ac_7kw';
  const load_management = document.getElementById('p113-ev-mgmt')?.value || 'dynamic_ems_nec625_42';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p113-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'EV charging bank name is required.';
    return;
  }
  if (nameEl) {
    nameEl.setAttribute('aria-invalid', 'false');
    nameEl.removeAttribute('aria-describedby');
  }
  const evPresets = {
    level2_ac_7kw: { charger_count: 20, service_voltage_v: 208.0, transformer_kva: 250.0, ems_setpoint_kw: 100.0, feeder_length_m: 30.0, conductor_r_ohm_per_km: 0.08, ada_ev_stalls: 2 },
    level2_ac_11kw: { charger_count: 20, service_voltage_v: 208.0, transformer_kva: 350.0, ems_setpoint_kw: 160.0, feeder_length_m: 30.0, conductor_r_ohm_per_km: 0.08, ada_ev_stalls: 2 },
    level2_ac_19kw: { charger_count: 16, service_voltage_v: 208.0, transformer_kva: 500.0, ems_setpoint_kw: 200.0, feeder_length_m: 25.0, conductor_r_ohm_per_km: 0.06, ada_ev_stalls: 2 },
    dc_fast_50kw: { charger_count: 8, service_voltage_v: 480.0, transformer_kva: 750.0, ems_setpoint_kw: 300.0, feeder_length_m: 40.0, conductor_r_ohm_per_km: 0.06, ada_ev_stalls: 1 },
    dc_fast_150kw: { charger_count: 6, service_voltage_v: 480.0, transformer_kva: 1500.0, ems_setpoint_kw: 650.0, feeder_length_m: 40.0, conductor_r_ohm_per_km: 0.04, ada_ev_stalls: 1 },
    dc_ultra_350kw: { charger_count: 4, service_voltage_v: 480.0, transformer_kva: 2000.0, ems_setpoint_kw: 1000.0, feeder_length_m: 35.0, conductor_r_ohm_per_km: 0.03, ada_ev_stalls: 1 },
  };
  const ep = evPresets[charger_level] || evPresets.level2_ac_7kw;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/parking-ev/ev-charging', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        charger_level,
        load_management,
        charger_count: ep.charger_count,
        service_voltage_v: ep.service_voltage_v,
        power_factor: 0.95,
        sharing_ratio: 2.0,
        ems_diversity_factor: 0.70,
        ems_setpoint_kw: ep.ems_setpoint_kw,
        transformer_kva: ep.transformer_kva,
        feeder_length_m: ep.feeder_length_m,
        conductor_r_ohm_per_km: ep.conductor_r_ohm_per_km,
        ada_ev_stalls: ep.ada_ev_stalls,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added EV charging bank ${name}.`;
    await refreshParkingEvToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer;
  }
}

async function submitP113AddEf() {
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer) return;
  const err = document.getElementById('p113-form-err');
  const statusEl = document.getElementById('p113-form-status');
  const btn = document.getElementById('p113-ef-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p113-ef-name');
  const name = (nameEl?.value || '').trim();
  const structure_type = document.getElementById('p113-ef-struct')?.value || 'enclosed_multilevel';
  const hazard_class = document.getElementById('p113-ef-hazard')?.value || 'ev_charging_zone_oh2_enhanced';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p113-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'EV fire protection zone name is required.';
    return;
  }
  if (nameEl) {
    nameEl.setAttribute('aria-invalid', 'false');
    nameEl.removeAttribute('aria-describedby');
  }
  const dry_or_preaction = structure_type === 'open_deck_garage';
  const deck_fire_rating_hr = structure_type === 'open_deck_garage' ? 1.5 : 2.0;
  const efPresets = {
    standard_ice_parking_oh2: dry_or_preaction
      ? { density: 8.2, area: 185.0, supply: 3000.0, contain: 100.0 }
      : { density: 8.2, area: 145.0, supply: 2500.0, contain: 85.0 },
    ev_charging_zone_oh2_enhanced: dry_or_preaction
      ? { density: 8.5, area: 310.0, supply: 4000.0, contain: 200.0 }
      : { density: 8.5, area: 240.0, supply: 3400.0, contain: 160.0 },
    high_density_ev_stacker_eh1: dry_or_preaction
      ? { density: 12.5, area: 310.0, supply: 6200.0, contain: 300.0 }
      : { density: 12.5, area: 240.0, supply: 5400.0, contain: 260.0 },
  };
  const fp = efPresets[hazard_class] || efPresets.ev_charging_zone_oh2_enhanced;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/parking-ev/fire-protection', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        structure_type,
        hazard_class,
        dry_or_preaction,
        installed_density_mm_min: fp.density,
        installed_area_m2: fp.area,
        water_supply_lpm: fp.supply,
        containment_volume_m3: fp.contain,
        deck_fire_rating_hr,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added EV fire protection zone ${name}.`;
    await refreshParkingEvToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer;
  }
}

function handleP114FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const m = document.getElementById('modal-p114');
  if (!m || !m.classList.contains('open')) return;
  const focusables = Array.from(m.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"]):not([disabled])'));
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (!focusables.includes(document.activeElement)) { e.preventDefault(); (e.shiftKey ? last : first).focus(); return; }
  if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
  else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
}

function openSteamPlantToolsModal() {
  const m = document.getElementById('modal-p114');
  if (!m) return;
  const err = document.getElementById('p114-form-err');
  if (err) err.textContent = '';
  const statusEl = document.getElementById('p114-form-status');
  if (statusEl) statusEl.textContent = '';
  for (const id of ['p114-sb-name', 'p114-cr-name', 'p114-st-name']) {
    const inp = document.getElementById(id);
    if (inp) {
      inp.setAttribute('aria-invalid', 'false');
      inp.removeAttribute('aria-describedby');
    }
  }
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  for (const btnId of ['p114-sb-create', 'p114-cr-create', 'p114-st-create']) {
    const b = document.getElementById(btnId);
    if (b) b.disabled = isViewer;
  }
  m.classList.add('open');
  document.addEventListener('keydown', handleP114FocusTrap);
  const focusTarget = document.getElementById(isViewer ? 'btn-p114-close' : 'p114-sb-name');
  if (focusTarget) focusTarget.focus();
  refreshSteamPlantToolsLists();
}

function closeSteamPlantToolsModal() {
  const m = document.getElementById('modal-p114');
  if (m) m.classList.remove('open');
  document.removeEventListener('keydown', handleP114FocusTrap);
  const openBtn = document.getElementById('btn-p114-open');
  if (openBtn) openBtn.focus();
}

function renderSteamPlantList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  const isP114ReadOnly = () => state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'p114-list-row';
    const txt = document.createElement('span');
    txt.textContent = formatter(item);
    row.appendChild(txt);
    const del = document.createElement('button');
    del.type = 'button';
    del.textContent = 'Delete';
    del.disabled = isP114ReadOnly();
    del.setAttribute('aria-label', `Delete ${item.name || 'item'} #${item.id}`);
    del.addEventListener('click', async () => {
      if (isP114ReadOnly()) return;
      const err = document.getElementById('p114-form-err');
      const statusEl = document.getElementById('p114-form-status');
      if (err) err.textContent = '';
      if (statusEl) statusEl.textContent = '';
      del.disabled = true;
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(item.id)}`, { method: 'DELETE' });
        if (statusEl) statusEl.textContent = `Deleted ${item.name || 'item'} (#${item.id}).`;
        await refreshSteamPlantToolsLists();
        await refreshAll();
        const modal = document.getElementById('modal-p114');
        if (modal && modal.classList.contains('open')) {
          const nextBtn = document.getElementById(containerId)?.querySelector('button:not([disabled])');
          const fallbackId = containerId === 'p114-sb-list' ? 'p114-sb-name' : containerId === 'p114-cr-list' ? 'p114-cr-name' : 'p114-st-name';
          const fallbackEl = document.getElementById(fallbackId);
          if (nextBtn) nextBtn.focus();
          else if (fallbackEl) fallbackEl.focus();
        }
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
      } finally {
        if (del.isConnected) del.disabled = isP114ReadOnly();
      }
    });
    row.appendChild(del);
    box.appendChild(row);
  }
}

async function refreshSteamPlantToolsLists() {
  const err = document.getElementById('p114-form-err');
  try {
    const [sbs, crs, sts] = await Promise.all([
      apiJson('/api/studio/steam-plant/boilers'),
      apiJson('/api/studio/steam-plant/condensate-return'),
      apiJson('/api/studio/steam-plant/piping-traps'),
    ]);
    renderSteamPlantList(
      'p114-sb-list',
      sbs,
      x => `#${x.id} ${x.name} (${x.boiler_type}/${x.pressure_class}) | Out=${x.thermal_output_kw} kW (${x.boiler_horsepower} BHP) | BD=${x.blowdown_pct}% | ${x.asme_bpvc_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/steam-plant/boilers'
    );
    renderSteamPlantList(
      'p114-cr-list',
      crs,
      x => `#${x.id} ${x.name} (${x.system_type}/${x.pipe_material}) | Flash=${x.flash_steam_pct}% | v=${x.condensate_velocity_m_s} m/s | NPSH+=${x.npsh_margin_m} m | ${x.condensate_system_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/steam-plant/condensate-return'
    );
    renderSteamPlantList(
      'p114-st-list',
      sts,
      x => `#${x.id} ${x.name} (${x.trap_type}/${x.header_service}) | v=${x.steam_velocity_m_s}/${x.max_velocity_m_s} m/s | dL=${x.thermal_expansion_mm} mm | ${x.asme_b31_1_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/steam-plant/piping-traps'
    );
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  }
}

async function submitP114AddSb() {
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer) return;
  const err = document.getElementById('p114-form-err');
  const statusEl = document.getElementById('p114-form-status');
  const btn = document.getElementById('p114-sb-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p114-sb-name');
  const name = (nameEl?.value || '').trim();
  const boiler_type = document.getElementById('p114-sb-type')?.value || 'firetube_scotch_marine';
  const pressure_class = document.getElementById('p114-sb-press')?.value || 'medium_pressure_100psig';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p114-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'Boiler plant name is required.';
    return;
  }
  if (nameEl) {
    nameEl.setAttribute('aria-invalid', 'false');
    nameEl.removeAttribute('aria-describedby');
  }
  const effByType = {
    firetube_scotch_marine: 0.85,
    watertube_packaged: 0.86,
    condensing_modular_cast: 0.94,
    electrode_zero_carbon: 0.99,
  };
  const pressPresets = {
    low_pressure_15psig: { unit_cap: 2500.0, load: 4500.0, fw_tds: 120.0, max_tds: 3500.0, relief: 2800.0, air_cm2: 20000.0 },
    medium_pressure_100psig: { unit_cap: 3000.0, load: 5500.0, fw_tds: 100.0, max_tds: 3000.0, relief: 3300.0, air_cm2: 25000.0 },
    high_pressure_150psig: { unit_cap: 4000.0, load: 7200.0, fw_tds: 80.0, max_tds: 2500.0, relief: 4400.0, air_cm2: 32000.0 },
  };
  const pp = pressPresets[pressure_class] || pressPresets.medium_pressure_100psig;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/steam-plant/boilers', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        boiler_type,
        pressure_class,
        boiler_count: 3,
        unit_capacity_kg_h: pp.unit_cap,
        design_load_kg_h: pp.load,
        thermal_efficiency: effByType[boiler_type] || 0.85,
        feedwater_tds_ppm: pp.fw_tds,
        max_boiler_tds_ppm: pp.max_tds,
        relief_valve_capacity_kg_h: pp.relief,
        combustion_air_area_cm2: boiler_type === 'electrode_zero_carbon' ? 0.0 : pp.air_cm2,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added steam boiler plant ${name}.`;
    await refreshSteamPlantToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer;
  }
}

async function submitP114AddCr() {
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer) return;
  const err = document.getElementById('p114-form-err');
  const statusEl = document.getElementById('p114-form-status');
  const btn = document.getElementById('p114-cr-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p114-cr-name');
  const name = (nameEl?.value || '').trim();
  const system_type = document.getElementById('p114-cr-type')?.value || 'pressurized_deaerator';
  const pipe_material = document.getElementById('p114-cr-mat')?.value || 'stainless_316l';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p114-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'Condensate return system name is required.';
    return;
  }
  if (nameEl) {
    nameEl.setAttribute('aria-invalid', 'false');
    nameEl.removeAttribute('aria-describedby');
  }
  const isDeaerator = system_type === 'pressurized_deaerator';
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/steam-plant/condensate-return', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        system_type,
        pipe_material,
        condensate_load_kg_h: 6000.0,
        supply_condensate_temp_c: 165.0,
        receiver_temp_c: isDeaerator ? 108.0 : 95.0,
        pipe_id_mm: 52.5,
        static_head_m: 4.0,
        friction_loss_m: 0.4,
        pump_npsh_required_m: 2.2,
        receiver_volume_l: isDeaerator ? 1500.0 : 800.0,
        pump_capacity_lpm: 240.0,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added condensate return system ${name}.`;
    await refreshSteamPlantToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer;
  }
}

async function submitP114AddSt() {
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer) return;
  const err = document.getElementById('p114-form-err');
  const statusEl = document.getElementById('p114-form-status');
  const btn = document.getElementById('p114-st-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p114-st-name');
  const name = (nameEl?.value || '').trim();
  const trap_type = document.getElementById('p114-st-trap')?.value || 'float_and_thermostatic';
  const header_service = document.getElementById('p114-st-svc')?.value || 'saturated_main_header';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p114-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'Steam header / trap name is required.';
    return;
  }
  if (nameEl) {
    nameEl.setAttribute('aria-invalid', 'false');
    nameEl.removeAttribute('aria-describedby');
  }
  const svcPresets = {
    saturated_main_header: { flow: 5000.0, density: 4.1, pipe_id: 154.0, temp: 170.0 },
    branch_equipment_runout: { flow: 1800.0, density: 4.1, pipe_id: 102.0, temp: 170.0 },
    superheated_process: { flow: 8500.0, density: 4.8, pipe_id: 154.0, temp: 260.0 },
  };
  const sp = svcPresets[header_service] || svcPresets.saturated_main_header;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/steam-plant/piping-traps', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        trap_type,
        header_service,
        steam_mass_flow_kg_h: sp.flow,
        steam_density_kg_m3: sp.density,
        pipe_id_mm: sp.pipe_id,
        condensate_design_kg_h: 450.0,
        installed_trap_capacity_kg_h: 1500.0,
        upstream_pressure_bar: 7.0,
        back_pressure_bar: 1.5,
        drip_leg_spacing_m: 35.0,
        pipe_length_m: 80.0,
        steam_temp_c: sp.temp,
        ambient_temp_c: 20.0,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added steam header & trap ${name}.`;
    await refreshSteamPlantToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer;
  }
}

function handleP115FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const m = document.getElementById('modal-p115');
  if (!m || !m.classList.contains('open')) return;
  const focusables = Array.from(m.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"]):not([disabled])'));
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (!focusables.includes(document.activeElement)) { e.preventDefault(); (e.shiftKey ? last : first).focus(); return; }
  if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
  else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
}

function openChillerPlantToolsModal() {
  const m = document.getElementById('modal-p115');
  if (!m) return;
  const err = document.getElementById('p115-form-err');
  if (err) err.textContent = '';
  const statusEl = document.getElementById('p115-form-status');
  if (statusEl) statusEl.textContent = '';
  for (const id of ['p115-cw-name', 'p115-ct-name', 'p115-hp-name']) {
    const inp = document.getElementById(id);
    if (inp) {
      inp.setAttribute('aria-invalid', 'false');
      inp.removeAttribute('aria-describedby');
    }
  }
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  for (const btnId of ['p115-cw-create', 'p115-ct-create', 'p115-hp-create']) {
    const b = document.getElementById(btnId);
    if (b) b.disabled = isViewer;
  }
  m.classList.add('open');
  document.addEventListener('keydown', handleP115FocusTrap);
  const focusTarget = document.getElementById(isViewer ? 'btn-p115-close' : 'p115-cw-name');
  if (focusTarget) focusTarget.focus();
  refreshChillerPlantToolsLists();
}

function closeChillerPlantToolsModal() {
  const m = document.getElementById('modal-p115');
  if (m) m.classList.remove('open');
  document.removeEventListener('keydown', handleP115FocusTrap);
  const openBtn = document.getElementById('btn-p115-open');
  if (openBtn) openBtn.focus();
}

function renderChillerPlantList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  const isP115ReadOnly = () => state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'p115-list-row';
    const txt = document.createElement('span');
    txt.textContent = formatter(item);
    row.appendChild(txt);
    const del = document.createElement('button');
    del.type = 'button';
    del.textContent = 'Delete';
    del.disabled = isP115ReadOnly();
    del.setAttribute('aria-label', `Delete ${item.name || 'item'} #${item.id}`);
    del.addEventListener('click', async () => {
      if (isP115ReadOnly()) return;
      const err = document.getElementById('p115-form-err');
      const statusEl = document.getElementById('p115-form-status');
      if (err) err.textContent = '';
      if (statusEl) statusEl.textContent = '';
      del.disabled = true;
      try {
        await apiJson(`${deleteBase}/${encodeURIComponent(item.id)}`, { method: 'DELETE' });
        if (statusEl) statusEl.textContent = `Deleted ${item.name || 'item'} (#${item.id}).`;
        await refreshChillerPlantToolsLists();
        await refreshAll();
        const modal = document.getElementById('modal-p115');
        if (modal && modal.classList.contains('open')) {
          const nextBtn = document.getElementById(containerId)?.querySelector('button:not([disabled])');
          const fallbackId = containerId === 'p115-cw-list' ? 'p115-cw-name' : containerId === 'p115-ct-list' ? 'p115-ct-name' : 'p115-hp-name';
          const fallbackEl = document.getElementById(fallbackId);
          if (nextBtn) nextBtn.focus();
          else if (fallbackEl) fallbackEl.focus();
        }
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
      } finally {
        if (del.isConnected) del.disabled = isP115ReadOnly();
      }
    });
    row.appendChild(del);
    box.appendChild(row);
  }
}

async function refreshChillerPlantToolsLists() {
  const err = document.getElementById('p115-form-err');
  try {
    const [cws, cts, hps] = await Promise.all([
      apiJson('/api/studio/chiller-plant/chillers'),
      apiJson('/api/studio/chiller-plant/cooling-towers'),
      apiJson('/api/studio/chiller-plant/hydronic-distribution'),
    ]);
    renderChillerPlantList(
      'p115-cw-list',
      cws,
      x => `#${x.id} ${x.name} (${x.chiller_type}/${x.refrigerant_class}) | Cap=${x.installed_capacity_rt} RT (N+1=${x.firm_n_plus_1_rt}) | COP=${x.full_load_cop} | Q=${x.evaporator_flow_l_s} L/s | ${x.ashrae_90_1_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/chiller-plant/chillers'
    );
    renderChillerPlantList(
      'p115-ct-list',
      cts,
      x => `#${x.id} ${x.name} (${x.tower_type}/${x.fill_media}) | R=${x.range_c}C Appr=${x.approach_c}C | Fan=${x.fan_efficiency_gpm_per_hp} gpm/hp | MU=${x.total_makeup_l_s} L/s | ${x.cti_ashrae188_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/chiller-plant/cooling-towers'
    );
    renderChillerPlantList(
      'p115-hp-list',
      hps,
      x => `#${x.id} ${x.name} (${x.pumping_topology}/${x.hydronic_fluid}) | v=${x.velocity_m_s} m/s | dH=${x.head_loss_m} m | ${x.specific_pump_power_w_per_gpm} W/gpm | ${x.ashrae_hydronic_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/chiller-plant/hydronic-distribution'
    );
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  }
}

async function submitP115AddCw() {
  const isViewer = () => state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer()) return;
  const err = document.getElementById('p115-form-err');
  const statusEl = document.getElementById('p115-form-status');
  const btn = document.getElementById('p115-cw-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p115-cw-name');
  const name = (nameEl?.value || '').trim();
  const chiller_type = document.getElementById('p115-cw-type')?.value || 'water_cooled_centrifugal';
  const refrigerant_class = document.getElementById('p115-cw-ref')?.value || 'r1233zd_e_a1';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p115-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'Chiller plant name is required.';
    return;
  }
  if (nameEl) {
    nameEl.setAttribute('aria-invalid', 'false');
    nameEl.removeAttribute('aria-describedby');
  }
  const effPresets = {
    water_cooled_centrifugal: { fl: 0.50, iplv: 0.36 },
    magnetic_bearing_oil_free: { fl: 0.48, iplv: 0.32 },
    water_cooled_screw: { fl: 0.60, iplv: 0.46 },
    air_cooled_scroll: { fl: 1.02, iplv: 0.76 },
  };
  const ep = effPresets[chiller_type] || effPresets.water_cooled_centrifugal;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/chiller-plant/chillers', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        chiller_type,
        refrigerant_class,
        chiller_count: 3,
        unit_capacity_rt: 500.0,
        design_load_rt: 900.0,
        full_load_kw_per_rt: ep.fl,
        iplv_kw_per_rt: ep.iplv,
        chw_supply_temp_c: 6.5,
        chw_return_temp_c: 13.5,
        machinery_room_volume_m3: 1200.0,
        ventilation_cfm: 2600.0,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added chilled water plant ${name}.`;
    await refreshChillerPlantToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer();
  }
}

async function submitP115AddCt() {
  const isViewer = () => state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer()) return;
  const err = document.getElementById('p115-form-err');
  const statusEl = document.getElementById('p115-form-status');
  const btn = document.getElementById('p115-ct-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p115-ct-name');
  const name = (nameEl?.value || '').trim();
  const tower_type = document.getElementById('p115-ct-type')?.value || 'induced_counterflow';
  const fill_media = document.getElementById('p115-ct-fill')?.value || 'pvc_film';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p115-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'Cooling tower name is required.';
    return;
  }
  if (nameEl) {
    nameEl.setAttribute('aria-invalid', 'false');
    nameEl.removeAttribute('aria-describedby');
  }
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/chiller-plant/cooling-towers', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        tower_type,
        fill_media,
        cell_count: 3,
        heat_rejection_kw: 4600.0,
        entering_water_temp_c: 35.0,
        leaving_water_temp_c: 29.4,
        ambient_wet_bulb_c: 25.5,
        cycles_of_concentration: 5.0,
        drift_loss_pct: 0.001,
        fan_power_kw: 45.0,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added cooling tower system ${name}.`;
    await refreshChillerPlantToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer();
  }
}

async function submitP115AddHp() {
  const isViewer = () => state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer()) return;
  const err = document.getElementById('p115-form-err');
  const statusEl = document.getElementById('p115-form-status');
  const btn = document.getElementById('p115-hp-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameEl = document.getElementById('p115-hp-name');
  const name = (nameEl?.value || '').trim();
  const pumping_topology = document.getElementById('p115-hp-topo')?.value || 'variable_primary';
  const hydronic_fluid = document.getElementById('p115-hp-fluid')?.value || 'chilled_water';
  if (!name) {
    if (nameEl) {
      nameEl.setAttribute('aria-invalid', 'true');
      nameEl.setAttribute('aria-describedby', 'p115-form-err');
      nameEl.focus();
    }
    if (err) err.textContent = 'Hydronic loop name is required.';
    return;
  }
  if (nameEl) {
    nameEl.setAttribute('aria-invalid', 'false');
    nameEl.removeAttribute('aria-describedby');
  }
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/chiller-plant/hydronic-distribution', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        pumping_topology,
        hydronic_fluid,
        flow_rate_l_s: 130.0,
        pipe_id_mm: 300.0,
        pipe_length_m: 240.0,
        minor_loss_k: 14.0,
        roughness_mm: 0.045,
        pump_efficiency: 0.82,
        motor_efficiency: 0.95,
        system_volume_m3: 45.0,
        static_npsh_available_m: 6.5,
        pump_npsh_required_m: 2.8,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added hydronic distribution loop ${name}.`;
    await refreshChillerPlantToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer();
  }
}

function handleP116FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const modal = document.getElementById('modal-p116');
  if (!modal || !modal.classList.contains('open')) return;
  const focusable = Array.from(modal.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])')).filter(el => el.offsetParent !== null);
  if (focusable.length === 0) return;
  const first = focusable[0];
  const last = focusable[focusable.length - 1];
  if (e.shiftKey && document.activeElement === first) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
}

function openAirHandlingToolsModal() {
  const modal = document.getElementById('modal-p116');
  if (!modal) return;
  const err = document.getElementById('p116-form-err');
  const statusEl = document.getElementById('p116-form-status');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const isViewer = state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  for (const id of ['p116-ahu-create', 'p116-vav-create', 'p116-eco-create']) {
    const b = document.getElementById(id);
    if (b) b.disabled = isViewer;
  }
  for (const id of ['p116-ahu-name', 'p116-vav-name', 'p116-eco-name']) {
    const inp = document.getElementById(id);
    if (inp) {
      inp.setAttribute('aria-invalid', 'false');
      inp.removeAttribute('aria-describedby');
    }
  }
  modal.classList.add('open');
  document.addEventListener('keydown', handleP116FocusTrap);
  refreshAirHandlingToolsLists();
  const focusTarget = document.getElementById('p116-ahu-name') || document.getElementById('btn-p116-close');
  if (focusTarget) focusTarget.focus();
}

function closeAirHandlingToolsModal() {
  const modal = document.getElementById('modal-p116');
  if (!modal) return;
  modal.classList.remove('open');
  document.removeEventListener('keydown', handleP116FocusTrap);
  const trigger = document.getElementById('btn-p116-open');
  if (trigger) trigger.focus();
}

function renderAirHandlingList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  const isP116ReadOnly = () => state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'p116-list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.setAttribute('aria-label', `Delete ${item.name || item.id}`);
    delBtn.disabled = isP116ReadOnly() || item.locked === true;
    delBtn.addEventListener('click', async () => {
      if (isP116ReadOnly()) return;
      const err = document.getElementById('p116-form-err');
      const statusEl = document.getElementById('p116-form-status');
      if (err) err.textContent = '';
      if (statusEl) statusEl.textContent = '';
      delBtn.disabled = true;
      try {
        await apiJson(`${deleteBase}/${item.id}`, { method: 'DELETE' });
        if (statusEl) statusEl.textContent = `Deleted #${item.id}.`;
        await refreshAirHandlingToolsLists();
        await refreshAll();
        const modal = document.getElementById('modal-p116');
        if (modal && modal.classList.contains('open')) {
          const nextBtn = box.querySelector('button:not([disabled])');
          const fallbackEl = document.getElementById('btn-p116-close');
          if (nextBtn) nextBtn.focus();
          else if (fallbackEl) fallbackEl.focus();
        }
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
      } finally {
        delBtn.disabled = isP116ReadOnly() || item.locked === true;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshAirHandlingToolsLists() {
  const err = document.getElementById('p116-form-err');
  try {
    const [ahus, vavs, ecos] = await Promise.all([
      apiJson('/api/studio/air-handling/ahu-doas'),
      apiJson('/api/studio/air-handling/vav-ducts'),
      apiJson('/api/studio/air-handling/economizers'),
    ]);
    renderAirHandlingList(
      'p116-ahu-list',
      ahus,
      x => `#${x.id} ${x.name} (${x.unit_type}/${x.erv_type}) | Q=${x.supply_airflow_l_s} L/s | Vface=${x.coil_face_velocity_m_s} m/s | ${x.specific_fan_power_w_per_cfm} W/CFM | ERV=${x.erv_sensible_recovery_kw} kW | ${x.ashrae_90_1_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/air-handling/ahu-doas'
    );
    renderAirHandlingList(
      'p116-vav-list',
      vavs,
      x => `#${x.id} ${x.name} (${x.terminal_type}/${x.space_class}) | v=${x.duct_velocity_m_s} m/s | dP/L=${x.friction_gradient_pa_m} Pa/m | TD=${x.turndown_ratio_pct}% | RH=${x.reheat_capacity_kw} kW | ${x.smacna_ashrae_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/air-handling/vav-ducts'
    );
    renderAirHandlingList(
      'p116-eco-list',
      ecos,
      x => `#${x.id} ${x.name} (${x.economizer_control}/${x.climate_zone}) | hOA=${x.oa_enthalpy_kj_kg} kJ/kg | Tmix=${x.mixed_air_temp_c}C | Save=${x.free_cooling_savings_kw} kW | ${x.ashrae_90_1_economizer_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/air-handling/economizers'
    );
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  }
}

async function submitP116AddAhu() {
  const isViewer = () => state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer()) return;
  const err = document.getElementById('p116-form-err');
  const statusEl = document.getElementById('p116-form-status');
  const btn = document.getElementById('p116-ahu-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameInput = document.getElementById('p116-ahu-name');
  const name = (nameInput?.value || '').trim();
  if (!name) {
    if (err) err.textContent = 'AHU / DOAS name is required.';
    if (nameInput) {
      nameInput.setAttribute('aria-invalid', 'true');
      nameInput.setAttribute('aria-describedby', 'p116-form-err');
      nameInput.focus();
    }
    return;
  }
  if (nameInput) {
    nameInput.setAttribute('aria-invalid', 'false');
    nameInput.removeAttribute('aria-describedby');
  }
  const unit_type = document.getElementById('p116-ahu-type')?.value || 'doas_dedicated_oa';
  const erv_type = document.getElementById('p116-ahu-erv')?.value || 'enthalpy_wheel';
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/air-handling/ahu-doas', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        name,
        unit_type,
        erv_type,
        supply_airflow_l_s: 5000.0,
        outdoor_air_fraction: 1.0,
        coil_face_area_m2: 2.4,
        total_static_pressure_pa: 600.0,
        fan_total_efficiency: 0.75,
        motor_efficiency: 0.95,
        erv_sensible_eff: 0.78,
        erv_latent_eff: 0.72,
        oa_temp_c: 35.0,
        exhaust_temp_c: 24.0,
        merv_rating: 14,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added AHU / DOAS ${name}.`;
    await refreshAirHandlingToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer();
  }
}

async function submitP116AddVav() {
  const isViewer = () => state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer()) return;
  const err = document.getElementById('p116-form-err');
  const statusEl = document.getElementById('p116-form-status');
  const btn = document.getElementById('p116-vav-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameInput = document.getElementById('p116-vav-name');
  const name = (nameInput?.value || '').trim();
  if (!name) {
    if (err) err.textContent = 'VAV duct zone name is required.';
    if (nameInput) {
      nameInput.setAttribute('aria-invalid', 'true');
      nameInput.setAttribute('aria-describedby', 'p116-form-err');
      nameInput.focus();
    }
    return;
  }
  if (nameInput) {
    nameInput.setAttribute('aria-invalid', 'false');
    nameInput.removeAttribute('aria-describedby');
  }
  const terminal_type = document.getElementById('p116-vav-type')?.value || 'single_duct_reheat';
  const space_class = document.getElementById('p116-vav-space')?.value || 'office_open';
  const nc_rating = space_class === 'conference_room' ? 28.0 : space_class === 'office_open' ? 32.0 : 36.0;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/air-handling/vav-ducts', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        name,
        terminal_type,
        space_class,
        design_airflow_l_s: 1200.0,
        min_airflow_l_s: 300.0,
        duct_width_mm: 600.0,
        duct_height_mm: 400.0,
        duct_length_m: 45.0,
        minor_loss_k: 3.5,
        reheat_supply_temp_c: 32.0,
        primary_air_temp_c: 13.0,
        nc_rating,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added VAV duct system ${name}.`;
    await refreshAirHandlingToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer();
  }
}

async function submitP116AddEco() {
  const isViewer = () => state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
  if (isViewer()) return;
  const err = document.getElementById('p116-form-err');
  const statusEl = document.getElementById('p116-form-status');
  const btn = document.getElementById('p116-eco-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameInput = document.getElementById('p116-eco-name');
  const name = (nameInput?.value || '').trim();
  if (!name) {
    if (err) err.textContent = 'Economizer system name is required.';
    if (nameInput) {
      nameInput.setAttribute('aria-invalid', 'true');
      nameInput.setAttribute('aria-describedby', 'p116-form-err');
      nameInput.focus();
    }
    return;
  }
  if (nameInput) {
    nameInput.setAttribute('aria-invalid', 'false');
    nameInput.removeAttribute('aria-describedby');
  }
  const economizer_control = document.getElementById('p116-eco-ctrl')?.value || 'differential_enthalpy';
  const climate_zone = document.getElementById('p116-eco-zone')?.value || 'zone_4a_mixed_humid';
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/air-handling/economizers', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        name,
        economizer_control,
        climate_zone,
        supply_airflow_l_s: 8000.0,
        oa_dry_bulb_c: 16.0,
        oa_rel_humidity_pct: 55.0,
        ra_dry_bulb_c: 24.0,
        ra_rel_humidity_pct: 50.0,
        oa_fraction: 0.75,
        damper_leakage_cfm_ft2: 3.0,
        building_pressure_pa: 18.0,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added air-side economizer ${name}.`;
    await refreshAirHandlingToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isViewer();
  }
}

function isP117ReadOnly() {
  return state?.role === 'Viewer' || state?.role === 'Reviewer' || state?.readOnly === true;
}

function handleP117FocusTrap(e) {
  if (e.key !== 'Tab') return;
  const modal = document.getElementById('modal-p117');
  if (!modal || !modal.classList.contains('open')) return;
  const focusable = Array.from(modal.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])')).filter(el => el.offsetParent !== null);
  if (focusable.length === 0) return;
  const first = focusable[0];
  const last = focusable[focusable.length - 1];
  if (e.shiftKey && document.activeElement === first) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
}

function openHeatPumpRadiantToolsModal() {
  const modal = document.getElementById('modal-p117');
  if (!modal) return;
  const err = document.getElementById('p117-form-err');
  const statusEl = document.getElementById('p117-form-status');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const readOnly = isP117ReadOnly();
  for (const id of ['p117-vrf-create', 'p117-gshp-create', 'p117-rad-create']) {
    const b = document.getElementById(id);
    if (b) b.disabled = readOnly;
  }
  for (const id of ['p117-vrf-name', 'p117-gshp-name', 'p117-rad-name']) {
    const inp = document.getElementById(id);
    if (inp) {
      inp.setAttribute('aria-invalid', 'false');
      inp.removeAttribute('aria-describedby');
    }
  }
  modal.classList.add('open');
  document.addEventListener('keydown', handleP117FocusTrap);
  refreshHeatPumpRadiantToolsLists();
  const focusTarget = document.getElementById('p117-vrf-name') || document.getElementById('btn-p117-close');
  if (focusTarget) focusTarget.focus();
}

function closeHeatPumpRadiantToolsModal() {
  const modal = document.getElementById('modal-p117');
  if (!modal) return;
  modal.classList.remove('open');
  document.removeEventListener('keydown', handleP117FocusTrap);
  const trigger = document.getElementById('btn-p117-open');
  if (trigger) trigger.focus();
}

function renderHeatPumpRadiantList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'p117-list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.setAttribute('aria-label', `Delete ${item.name || item.id}`);
    delBtn.disabled = isP117ReadOnly() || item.locked === true;
    delBtn.addEventListener('click', async () => {
      if (isP117ReadOnly()) return;
      const err = document.getElementById('p117-form-err');
      const statusEl = document.getElementById('p117-form-status');
      if (err) err.textContent = '';
      if (statusEl) statusEl.textContent = '';
      delBtn.disabled = true;
      try {
        await apiJson(`${deleteBase}/${item.id}`, { method: 'DELETE' });
        if (statusEl) statusEl.textContent = `Deleted #${item.id}.`;
        await refreshHeatPumpRadiantToolsLists();
        await refreshAll();
        const modal = document.getElementById('modal-p117');
        if (modal && modal.classList.contains('open')) {
          const nextBtn = box.querySelector('button:not([disabled])');
          const fallbackEl = document.getElementById('btn-p117-close');
          if (nextBtn) nextBtn.focus();
          else if (fallbackEl) fallbackEl.focus();
        }
      } catch (e) {
        if (err) err.textContent = e?.message || String(e);
      } finally {
        delBtn.disabled = isP117ReadOnly() || item.locked === true;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshHeatPumpRadiantToolsLists() {
  const err = document.getElementById('p117-form-err');
  try {
    const [vrfs, gshps, rads] = await Promise.all([
      apiJson('/api/studio/heat-pump-radiant/vrf-systems'),
      apiJson('/api/studio/heat-pump-radiant/gshp-borefields'),
      apiJson('/api/studio/heat-pump-radiant/radiant-beams'),
    ]);
    renderHeatPumpRadiantList(
      'p117-vrf-list',
      vrfs,
      x => `#${x.id} ${x.name} (${x.system_type}/${x.refrigerant}) | Div=${x.diversity_ratio_pct}% | Conc=${x.refrigerant_conc_kg_m3}/${x.rcl_limit_kg_m3} kg/m3 | SCHP=${x.effective_schp_cop} | ${x.ahri1230_ashrae15_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/heat-pump-radiant/vrf-systems'
    );
    renderHeatPumpRadiantList(
      'p117-gshp-list',
      gshps,
      x => `#${x.id} ${x.name} (${x.borehole_config}/${x.soil_lithology}) | L=${x.total_drilled_length_m} m | q=${x.specific_heat_exchange_w_m} W/m | EWT=${x.entering_water_temp_cool_c}/${x.entering_water_temp_heat_c}C | ${x.igshpa_ashrae_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/heat-pump-radiant/gshp-borefields'
    );
    renderHeatPumpRadiantList(
      'p117-rad-list',
      rads,
      x => `#${x.id} ${x.name} (${x.terminal_type}/${x.fluid_type}) | dTdp=${x.condensation_margin_c}C | q=${x.specific_flux_w_m2} W/m2 | v=${x.pipe_velocity_m_s} m/s | dP=${x.circuit_dp_kpa} kPa | ${x.iso11855_en14240_compliant ? 'OK' : 'CHECK'}`,
      '/api/studio/heat-pump-radiant/radiant-beams'
    );
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  }
}

async function submitP117AddVrf() {
  if (isP117ReadOnly()) return;
  const err = document.getElementById('p117-form-err');
  const statusEl = document.getElementById('p117-form-status');
  const btn = document.getElementById('p117-vrf-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameInput = document.getElementById('p117-vrf-name');
  const name = (nameInput?.value || '').trim();
  if (!name) {
    if (err) err.textContent = 'VRF system name is required.';
    if (nameInput) {
      nameInput.setAttribute('aria-invalid', 'true');
      nameInput.setAttribute('aria-describedby', 'p117-form-err');
      nameInput.focus();
    }
    return;
  }
  if (nameInput) {
    nameInput.setAttribute('aria-invalid', 'false');
    nameInput.removeAttribute('aria-describedby');
  }
  const system_type = document.getElementById('p117-vrf-type')?.value || 'three_pipe_heat_recovery';
  const refrigerant = document.getElementById('p117-vrf-ref')?.value || 'r410a_a1';
  const smallest_room_volume_m3 = refrigerant === 'r410a_a1' ? 85.0 : 520.0;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/heat-pump-radiant/vrf-systems', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        name,
        system_type,
        refrigerant,
        outdoor_capacity_kw: 70.0,
        connected_indoor_kw: 80.0,
        cooling_ieer: 22.5,
        heating_cop: 3.8,
        simultaneous_recovery_pct: 45.0,
        refrigerant_charge_kg: 18.0,
        smallest_room_volume_m3,
        max_piping_length_m: 95.0,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added VRF system ${name}.`;
    await refreshHeatPumpRadiantToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isP117ReadOnly();
  }
}

async function submitP117AddGshp() {
  if (isP117ReadOnly()) return;
  const err = document.getElementById('p117-form-err');
  const statusEl = document.getElementById('p117-form-status');
  const btn = document.getElementById('p117-gshp-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameInput = document.getElementById('p117-gshp-name');
  const name = (nameInput?.value || '').trim();
  if (!name) {
    if (err) err.textContent = 'GSHP borefield name is required.';
    if (nameInput) {
      nameInput.setAttribute('aria-invalid', 'true');
      nameInput.setAttribute('aria-describedby', 'p117-form-err');
      nameInput.focus();
    }
    return;
  }
  if (nameInput) {
    nameInput.setAttribute('aria-invalid', 'false');
    nameInput.removeAttribute('aria-describedby');
  }
  const borehole_config = document.getElementById('p117-gshp-cfg')?.value || 'vertical_double_u';
  const soil_lithology = document.getElementById('p117-gshp-soil')?.value || 'granite_bedrock';
  const borehole_count = soil_lithology === 'dry_silty_loam' ? 40 : 24;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/heat-pump-radiant/gshp-borefields', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        name,
        borehole_config,
        soil_lithology,
        borehole_count,
        borehole_depth_m: 120.0,
        borehole_spacing_m: 6.5,
        peak_cooling_load_kw: 140.0,
        peak_heating_load_kw: 125.0,
        undisturbed_ground_temp_c: 13.5,
        loop_flow_l_s: 9.5,
        borehole_resistance_m_k_w: 0.11,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added GSHP borefield ${name}.`;
    await refreshHeatPumpRadiantToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isP117ReadOnly();
  }
}

async function submitP117AddRad() {
  if (isP117ReadOnly()) return;
  const err = document.getElementById('p117-form-err');
  const statusEl = document.getElementById('p117-form-status');
  const btn = document.getElementById('p117-rad-create');
  if (err) err.textContent = '';
  if (statusEl) statusEl.textContent = '';
  const nameInput = document.getElementById('p117-rad-name');
  const name = (nameInput?.value || '').trim();
  if (!name) {
    if (err) err.textContent = 'Radiant / chilled beam zone name is required.';
    if (nameInput) {
      nameInput.setAttribute('aria-invalid', 'true');
      nameInput.setAttribute('aria-describedby', 'p117-form-err');
      nameInput.focus();
    }
    return;
  }
  if (nameInput) {
    nameInput.setAttribute('aria-invalid', 'false');
    nameInput.removeAttribute('aria-describedby');
  }
  const terminal_type = document.getElementById('p117-rad-type')?.value || 'tabs_radiant_slab';
  const fluid_type = document.getElementById('p117-rad-fluid')?.value || 'chilled_water_ht';
  const water_supply_temp_c = fluid_type === 'heating_water_lt' ? 36.0 : 16.5;
  const water_return_temp_c = fluid_type === 'heating_water_lt' ? 32.0 : 19.5;
  const pipe_id_mm = fluid_type === 'glycol_20pct' ? 28.0 : 26.0;
  if (btn) btn.disabled = true;
  try {
    await apiJson('/api/studio/heat-pump-radiant/radiant-beams', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        name,
        terminal_type,
        fluid_type,
        zone_area_m2: 120.0,
        water_supply_temp_c,
        water_return_temp_c,
        zone_air_temp_c: 24.0,
        zone_rh_pct: 48.0,
        loop_flow_l_s: 0.45,
        pipe_id_mm,
        circuit_length_m: 85.0,
        locked: false,
      }),
    });
    if (statusEl) statusEl.textContent = `Added radiant / chilled beam ${name}.`;
    await refreshHeatPumpRadiantToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e?.message || String(e);
  } finally {
    if (btn) btn.disabled = isP117ReadOnly();
  }
}

function renderHealthcareList(containerId, items, formatter, deleteBase) {
  const box = document.getElementById(containerId);
  if (!box) return;
  box.textContent = '';
  if (!items || items.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'None created yet.';
    box.appendChild(empty);
    return;
  }
  for (const item of items) {
    const row = document.createElement('div');
    row.className = 'list-row';
    const label = document.createElement('span');
    label.textContent = formatter(item);
    row.appendChild(label);
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.textContent = 'Delete';
    delBtn.addEventListener('click', async () => {
      const err = document.getElementById('hc-form-err');
      if (err) err.textContent = '';
      try {
        await apiJson(`${deleteBase}/${item.id}`, { method: 'DELETE' });
        await refreshHealthcareToolsLists();
        await refreshAll();
      } catch (e) {
        if (err) err.textContent = e.message;
      }
    });
    row.appendChild(delBtn);
    box.appendChild(row);
  }
}

async function refreshHealthcareToolsLists() {
  const err = document.getElementById('hc-form-err');
  if (err) err.textContent = '';
  try {
    const [mgRes, crRes, fhRes] = await Promise.all([
      apiJson('/api/studio/healthcare/medical-gas'),
      apiJson('/api/studio/healthcare/cleanroom'),
      apiJson('/api/studio/healthcare/fume-hood'),
    ]);
    renderHealthcareList(
      'hc-mg-list',
      mgRes.medical_gas_systems || [],
      m => `#${m.id} ${m.name} (${m.gas_service}, Q=${m.design_flow_slpm} SLPM, ${m.code_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/healthcare/medical-gas'
    );
    renderHealthcareList(
      'hc-cr-list',
      crRes.cleanrooms || [],
      c => `#${c.id} ${c.name} (ISO ${c.iso_class}, ${c.achieved_ach} ACH, ${c.code_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/healthcare/cleanroom'
    );
    renderHealthcareList(
      'hc-fh-list',
      fhRes.fume_hoods || [],
      f => `#${f.id} ${f.name} (${f.hood_type}, Vface=${f.face_velocity_m_s} m/s, ${f.code_compliant ? 'OK' : 'FAIL'})`,
      '/api/studio/healthcare/fume-hood'
    );
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitHcAddMg() {
  const err = document.getElementById('hc-form-err');
  if (err) err.textContent = '';
  try {
    const name = (document.getElementById('hc-mg-name')?.value || 'MG-ICU-O2-Riser').trim();
    const gasService = document.getElementById('hc-mg-service')?.value || 'oxygen';
    await apiJson('/api/studio/healthcare/medical-gas', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        gas_service: gasService,
        risk_category: 'category_1',
        outlet_count: 24,
        pipe_nominal_diameter_mm: 25.4,
        equivalent_pipe_length_m: 60.0,
        zone_valve_box_installed: true,
        master_area_alarms_installed: true,
        locked: false,
      }),
    });
    await refreshHealthcareToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitHcAddCr() {
  const err = document.getElementById('hc-form-err');
  if (err) err.textContent = '';
  try {
    const name = (document.getElementById('hc-cr-name')?.value || 'CR-ISO7-Compounding').trim();
    const isoClass = parseInt(document.getElementById('hc-cr-class')?.value || '7', 10);
    await apiJson('/api/studio/healthcare/cleanroom', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        iso_class: isoClass,
        room_area_m2: 60.0,
        ceiling_height_m: 3.0,
        supply_airflow_m3_h: isoClass <= 5 ? 48000.0 : isoClass === 6 ? 15000.0 : 7200.0,
        exhaust_return_airflow_m3_h: isoClass <= 5 ? 45000.0 : isoClass === 6 ? 14000.0 : 6500.0,
        filter_grade: isoClass <= 6 ? 'H14' : 'H13',
        ceiling_filter_coverage_pct: isoClass <= 5 ? 65.0 : isoClass === 6 ? 30.0 : 25.0,
        design_diff_pressure_pa: 15.0,
        pressurization_mode: 'positive',
        locked: false,
      }),
    });
    await refreshHealthcareToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function submitHcAddFh() {
  const err = document.getElementById('hc-form-err');
  if (err) err.textContent = '';
  try {
    const name = (document.getElementById('hc-fh-name')?.value || 'FH-ChemLab-01').trim();
    const hoodType = document.getElementById('hc-fh-type')?.value || 'vav_bench';
    const isCav = hoodType === 'cav_bench' || hoodType === 'perchloric';
    await apiJson('/api/studio/healthcare/fume-hood', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name,
        hood_type: hoodType,
        sash_width_m: 1.5,
        operating_sash_height_m: 0.45,
        exhaust_airflow_m3_h: hoodType === 'radioisotope' || hoodType === 'perchloric' ? 1350.0 : 1215.0,
        vav_turndown_ratio: isCav ? 1.0 : 0.40,
        exhaust_duct_diameter_mm: 250.0,
        stack_discharge_velocity_m_s: 16.5,
        lab_volume_m3: 100.0,
        face_velocity_alarm_installed: true,
        locked: false,
      }),
    });
    await refreshHealthcareToolsLists();
    await refreshAll();
  } catch (e) {
    if (err) err.textContent = e.message;
  }
}

async function deleteActiveSelection() {
  const ids = getLiveSelectedIds();
  if (ids.length === 0) return;
  if (ids.length > 64) {
    setStatus('Batch delete failed: select at most 64 elements at once');
    return;
  }
  if (ids.length === 1) {
    await deleteSelectedElement(ids[0]);
    return;
  }
  try {
    const res = await apiJson('/api/studio/elements/batch-delete', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ element_ids: ids }),
    });
    state.selectedIds = new Set();
    state.selectedId = null;
    await refreshAll();
    setStatus('Deleted ' + res.deleted_count + ' element(s) atomically (Ctrl+Z to undo)');
  } catch (e) {
    setStatus('Batch delete failed: ' + e.message);
  }
}

async function applyBulkParameterEdit() {
  const ids = getLiveSelectedIds();
  const errEl = document.getElementById('bulk-edit-err');
  if (errEl) {
    errEl.style.display = 'none';
    errEl.textContent = '';
  }
  if (ids.length === 0) return;
  try {
    const paramInp = document.getElementById('bulk-param-name');
    const modeSel = document.getElementById('bulk-param-mode');
    const valInp = document.getElementById('bulk-param-value');
    const paramName = String(paramInp ? paramInp.value : '').trim();
    const val = String(valInp ? valInp.value : '').trim();
    const mode = modeSel ? modeSel.value : 'constant';
    if (!paramName) throw new Error('Parameter name is required');
    if (!val) throw new Error('Value or sequence prefix is required');
    const payload = {
      element_ids: ids,
      parameter_name: paramName,
      dry_run: false,
    };
    if (mode === 'sequence') {
      payload.sequence_prefix = val;
      payload.start_index = 1;
      payload.pad_width = 3;
    } else {
      payload.value = val;
    }
    const res = await apiJson('/api/studio/parameters/bulk-edit', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    await refreshAll();
    setStatus('Bulk edited "' + paramName + '": ' + res.applied + ' applied, ' + res.skipped + ' skipped (Ctrl+Z to undo)');
  } catch (e) {
    if (errEl) {
      errEl.textContent = e.message;
      errEl.style.display = 'block';
    }
    setStatus('Bulk edit failed: ' + e.message);
  }
}

async function runModelHealthAudit() {
  try {
    setStatus('Running Revit Model Health Audit...');
    state.modelAudit = await apiJson('/api/studio/audit/model-health');
    renderAnalytics();
    const nFindings = Array.isArray(state.modelAudit.findings) ? state.modelAudit.findings.length : 0;
    setStatus('Model Health Audit complete: score ' + state.modelAudit.health_score + '/100 (' + nFindings + ' findings)');
  } catch (e) {
    setStatus('Model Health Audit failed: ' + e.message);
  }
}

async function undoAction() {
  try {
    const res = await apiJson('/api/studio/undo', { method: 'POST' });
    await refreshAll();
    setStatus('Undid action on #' + res.element_id + ' (' + res.undo_depth + ' left)');
  } catch (e) {
    setStatus('Undo: ' + e.message);
  }
}

async function redoAction() {
  try {
    const res = await apiJson('/api/studio/redo', { method: 'POST' });
    await refreshAll();
    setStatus('Redid action on #' + res.element_id + ' (' + res.redo_depth + ' left)');
  } catch (e) {
    setStatus('Redo: ' + e.message);
  }
}

function appendBulkEditCard(box, liveSel) {
  if (!liveSel || liveSel.length === 0) return;
  const bulkCard = document.createElement('div');
  bulkCard.className = 'card';
  bulkCard.id = 'bulk-edit-card';
  const bh = document.createElement('h4');
  bh.textContent = 'Bulk Parameter Edit (' + liveSel.length + ' selected)';
  bulkCard.appendChild(bh);

  const bGrid = document.createElement('div');
  bGrid.className = 'form-grid';

  const nameRow = document.createElement('label');
  nameRow.textContent = 'Parameter Name';
  const nameInp = document.createElement('input');
  nameInp.id = 'bulk-param-name';
  nameInp.type = 'text';
  nameInp.value = 'Mark';
  nameInp.placeholder = 'e.g. Mark, Comments, FireRating';
  nameRow.appendChild(nameInp);
  bGrid.appendChild(nameRow);

  const modeRow = document.createElement('label');
  modeRow.textContent = 'Mode';
  const modeSel = document.createElement('select');
  modeSel.id = 'bulk-param-mode';
  for (const [val, label] of [['sequence', 'Auto-Sequence (Prefix-001...)'], ['constant', 'Constant Value']]) {
    const opt = document.createElement('option');
    opt.value = val;
    opt.textContent = label;
    modeSel.appendChild(opt);
  }
  modeRow.appendChild(modeSel);
  bGrid.appendChild(modeRow);

  const valRow = document.createElement('label');
  valRow.className = 'full';
  valRow.textContent = 'Value / Sequence Prefix';
  const valInp = document.createElement('input');
  valInp.id = 'bulk-param-value';
  valInp.type = 'text';
  valInp.value = 'EL-';
  valInp.placeholder = 'Prefix (EL-) or constant value';
  valRow.appendChild(valInp);
  bGrid.appendChild(valRow);

  const errDiv = document.createElement('div');
  errDiv.id = 'bulk-edit-err';
  errDiv.className = 'form-err full';
  errDiv.setAttribute('role', 'alert');
  errDiv.style.display = 'none';
  bGrid.appendChild(errDiv);

  const btnRow = document.createElement('div');
  btnRow.className = 'modal-actions full';
  const applyBtn = document.createElement('button');
  applyBtn.id = 'btn-bulk-edit-apply';
  applyBtn.type = 'button';
  applyBtn.className = 'primary';
  applyBtn.textContent = 'Apply Bulk Edit';
  applyBtn.addEventListener('click', applyBulkParameterEdit);
  const dupBtn = document.createElement('button');
  dupBtn.id = 'btn-bulk-duplicate';
  dupBtn.type = 'button';
  dupBtn.textContent = 'Copy / Array...';
  dupBtn.addEventListener('click', openDuplicateModal);
  btnRow.appendChild(applyBtn);
  btnRow.appendChild(dupBtn);
  bGrid.appendChild(btnRow);

  bulkCard.appendChild(bGrid);
  box.appendChild(bulkCard);
}

function renderProperties() {
  const box = document.getElementById('tab-props');
  box.textContent = '';
  if (!state.scene) return;
  const liveSel = getLiveSelectedIds();
  const el = state.selectedId == null
    ? null
    : state.scene.elements.find(e => e.id === state.selectedId);
  if (!el) {
    if (liveSel.length > 0) {
      appendBulkEditCard(box, liveSel);
      appendP125CsgCard(box, null, true);
      appendP126JoinCard(box, null, liveSel);
      appendP127AssemblyCard(box, null, liveSel);
      return;
    }
    const empty = document.createElement('div');
    empty.className = 'card';
    empty.textContent = 'Click any 3D element or list row to inspect, transform, or delete it.';
    box.appendChild(empty);
    appendP125CsgCard(box, null);
    appendP126JoinCard(box, null, []);
    appendP127AssemblyCard(box, null, []);
    return;
  }
  const dx = el.bbox_max_m[0] - el.bbox_min_m[0];
  const dy = el.bbox_max_m[1] - el.bbox_min_m[1];
  const dz = el.bbox_max_m[2] - el.bbox_min_m[2];
  const card = document.createElement('div');
  card.className = 'card';
  const h = document.createElement('h4');
  h.textContent = 'Element #' + el.id + ' (' + el.category + ')';
  card.appendChild(h);
  const kv = document.createElement('div');
  kv.className = 'kv';
  const propRows = [
    ['Min (m)', el.bbox_min_m.map(v => v.toFixed(2)).join(', ')],
    ['Max (m)', el.bbox_max_m.map(v => v.toFixed(2)).join(', ')],
    ['Dimensions', dx.toFixed(2) + ' × ' + dy.toFixed(2) + ' × ' + dz.toFixed(2) + ' m'],
    ['Yaw', (((Number(el.yaw_rad) || 0) * 180) / Math.PI).toFixed(1) + '°'],
    ['Slope', (Number(el.slope_deg) || 0).toFixed(1) + '°'],
    ['Arc Sagitta', (Number(el.arc_sagitta_m) || 0).toFixed(2) + ' m'],
    ['Cantilever', (Number(el.cantilever_m) || 0).toFixed(2) + ' m'],
    ['Material', el.material_name || 'Default'],
    ['3D Mesh', Array.isArray(el.mesh_triangles_m) && el.mesh_triangles_m.length > 0 ? (el.mesh_triangles_m.length + ' tris') : 'Instanced Box'],
    ['Volume', (dx * dy * dz).toFixed(3) + ' m³'],
    ['Phase Created', el.phase_created || 'Existing'],
    ['Demolished', el.phase_demolished || 'None'],
  ];
  for (const [k, v] of propRows) {
    const ks = document.createElement('span');
    ks.className = 'k';
    ks.textContent = k;
    const vs = document.createElement('span');
    vs.textContent = String(v);
    kv.appendChild(ks);
    kv.appendChild(vs);
  }
  card.appendChild(kv);
  box.appendChild(card);

  // Direct 3D Transform & Delete Card
  const editCard = document.createElement('div');
  editCard.className = 'card';
  const eh = document.createElement('h4');
  eh.textContent = 'Direct 3D Transform (Move / Resize)';
  editCard.appendChild(eh);
  const grid = document.createElement('div');
  grid.className = 'form-grid';
  const fields = [
    ['edit-x', 'X (m)', el.bbox_min_m[0], -10000, 10000, 0.25],
    ['edit-y', 'Y (m)', el.bbox_min_m[1], -10000, 10000, 0.25],
    ['edit-z', 'Z (m)', el.bbox_min_m[2], -10000, 10000, 0.25],
    ['edit-dx', 'Len X (m)', dx, 0.01, 500, 0.1],
    ['edit-dy', 'Wid Y (m)', dy, 0.01, 500, 0.1],
    ['edit-dz', 'Hgt Z (m)', dz, 0.01, 500, 0.1],
    ['edit-yaw', 'Yaw (°)', ((Number(el.yaw_rad) || 0) * 180) / Math.PI, -360, 360, 5],
    ['edit-slope', 'Slope (°)', Number(el.slope_deg) || 0, -60, 60, 1],
    ['edit-arc', 'Arc Sagitta (m)', Number(el.arc_sagitta_m) || 0, -25, 25, 0.1],
    ['edit-cantilever', 'Cantilever (m)', Number(el.cantilever_m) || 0, 0, 25, 0.25],
  ];
  for (const [id, labelText, val, min, max, step] of fields) {
    const lbl = document.createElement('label');
    lbl.textContent = labelText;
    const inp = document.createElement('input');
    inp.type = 'number';
    inp.id = id;
    inp.value = val.toFixed(2);
    inp.min = String(min);
    inp.max = String(max);
    inp.step = String(step);
    lbl.appendChild(inp);
    grid.appendChild(lbl);
  }
  const matLbl = document.createElement('label');
  matLbl.className = 'full';
  matLbl.textContent = 'Material';
  const matInp = document.createElement('input');
  matInp.type = 'text';
  matInp.id = 'edit-material';
  matInp.maxLength = 128;
  matInp.placeholder = 'e.g. Cast-in-Place Concrete';
  matInp.value = el.material_name || '';
  matLbl.appendChild(matInp);
  grid.appendChild(matLbl);

  const applyBtn = document.createElement('button');
  applyBtn.type = 'button';
  applyBtn.className = 'primary';
  applyBtn.textContent = 'Apply Transform';
  applyBtn.addEventListener('click', () => applySelectedTransform(el.id));
  const delBtn = document.createElement('button');
  delBtn.type = 'button';
  delBtn.textContent = 'Delete Element';
  delBtn.style.borderColor = 'var(--err)';
  delBtn.style.color = '#fca5a5';
  delBtn.addEventListener('click', () => deleteSelectedElement(el.id));
  grid.appendChild(applyBtn);
  grid.appendChild(delBtn);
  editCard.appendChild(grid);
  box.appendChild(editCard);

  // Phase 5: Family Type & BIM Metadata Card
  const metaCard = document.createElement('div');
  metaCard.className = 'card';
  const mh = document.createElement('h4');
  mh.textContent = 'Family Type & BIM Parameters';
  metaCard.appendChild(mh);
  const mGrid = document.createElement('div');
  mGrid.className = 'form-grid';

  const typeLabel = document.createElement('label');
  typeLabel.className = 'full';
  typeLabel.appendChild(document.createTextNode('Family Type'));
  const typeSel = document.createElement('select');
  typeSel.id = 'meta-type-id';
  const matchingFams = state.families.filter(f => f.category === el.category);
  if (matchingFams.length === 0) {
    const opt = document.createElement('option');
    opt.value = '';
    opt.textContent = el.type_name || ('Standard ' + el.category);
    typeSel.appendChild(opt);
  } else {
    for (const f of matchingFams) {
      const opt = document.createElement('option');
      opt.value = String(f.id);
      opt.textContent = f.name + ' ($' + Number(f.unit_cost_usd).toFixed(0) + '/' + f.cost_unit + ')';
      if (f.id === el.type_id) opt.selected = true;
      typeSel.appendChild(opt);
    }
  }
  typeLabel.appendChild(typeSel);
  mGrid.appendChild(typeLabel);

  const mkField = (label, id, val, full) => {
    const l = document.createElement('label');
    if (full) l.className = 'full';
    l.appendChild(document.createTextNode(label));
    const inp = document.createElement('input');
    inp.type = 'text';
    inp.id = id;
    inp.value = val || '';
    l.appendChild(inp);
    mGrid.appendChild(l);
  };
  mkField('Mark', 'meta-mark', el.mark || '', false);
  mkField('Level', 'meta-level', el.level_name || 'Level 1', false);
  mkField('Comments', 'meta-comments', el.comments || '', true);

  const applyDimsRow = document.createElement('label');
  applyDimsRow.className = 'toggle-row full';
  const applyDimsSpan = document.createElement('span');
  applyDimsSpan.textContent = 'Resize element to Family Type defaults';
  const applyDimsCb = document.createElement('input');
  applyDimsCb.type = 'checkbox';
  applyDimsCb.id = 'meta-apply-dims';
  applyDimsRow.appendChild(applyDimsSpan);
  applyDimsRow.appendChild(applyDimsCb);
  mGrid.appendChild(applyDimsRow);

  const saveMetaBtn = document.createElement('button');
  saveMetaBtn.type = 'button';
  saveMetaBtn.className = 'primary full';
  saveMetaBtn.textContent = 'Save Metadata';
  saveMetaBtn.addEventListener('click', async () => {
    try {
      const body = {
        mark: document.getElementById('meta-mark').value.trim() || undefined,
        level_name: document.getElementById('meta-level').value.trim() || undefined,
        comments: document.getElementById('meta-comments').value,
        apply_type_dims: Boolean(document.getElementById('meta-apply-dims').checked),
      };
      const tid = Number(document.getElementById('meta-type-id').value);
      if (Number.isInteger(tid) && tid > 0) body.type_id = tid;
      await apiJson('/api/studio/elements/' + el.id + '/meta', {
        method: 'PATCH',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
      });
      await refreshAll();
      setStatus('Updated BIM metadata for #' + el.id);
    } catch (e) {
      setStatus('Metadata update failed: ' + e.message);
    }
  });
  mGrid.appendChild(saveMetaBtn);
  metaCard.appendChild(mGrid);
  box.appendChild(metaCard);
  appendP125CsgCard(box, el);
  appendP126JoinCard(box, el, liveSel);
  appendP127AssemblyCard(box, el, liveSel);
  appendBulkEditCard(box, liveSel);
}

function appendP125CsgCard(box, selectedEl, isMultiSelect) {
  const elems = (state.scene && Array.isArray(state.scene.elements)) ? state.scene.elements : [];
  const target = isMultiSelect
    ? null
    : (selectedEl || elems.find(e => e.category === 'Wall' || e.category === 'Floor' || e.category === 'StructuralColumn') || elems[0] || null);
  const targetId = target ? target.id : null;
  if (state.p125LastTargetId !== targetId) {
    state.p125LastTargetId = targetId;
    state.p125LastMsg = isMultiSelect ? 'Select a single element to cut or inspect CSG voids.' : '';
    state.p125LastErr = false;
  }
  const p125Draft = state.p125Draft || (state.p125Draft = {
    boxW: '1.20',
    boxH: '1.20',
    cylR: '0.35',
  });
  const card = document.createElement('div');
  card.className = 'card';
  card.id = 'p125-csg-card';

  const head = document.createElement('h4');
  head.textContent = target
    ? ('True CSG Boolean Void Cutting — #' + target.id + ' (' + target.category + ')')
    : 'True CSG Boolean Void Cutting';
  card.appendChild(head);

  const grid = document.createElement('div');
  grid.className = 'form-grid';

  const mkInp = (id, labelTxt, draftKey) => {
    const lbl = document.createElement('label');
    lbl.textContent = labelTxt;
    const inp = document.createElement('input');
    inp.id = id;
    inp.type = 'number';
    inp.step = '0.05';
    inp.min = '0.05';
    inp.value = String(p125Draft[draftKey]);
    inp.addEventListener('input', () => { p125Draft[draftKey] = inp.value; });
    lbl.appendChild(inp);
    grid.appendChild(lbl);
    return inp;
  };
  const inpBoxW = mkInp('p125-box-w', 'Box Void Width (m)', 'boxW');
  const inpBoxH = mkInp('p125-box-h', 'Box Void Height (m)', 'boxH');
  const inpCylR = mkInp('p125-cyl-r', 'Cylinder Radius (m)', 'cylR');

  const statusEl = document.createElement('div');
  statusEl.id = 'p125-status';
  statusEl.className = state.p125LastErr ? 'p125-err full' : 'muted full';
  statusEl.setAttribute('role', state.p125LastErr ? 'alert' : 'status');
  statusEl.setAttribute('aria-live', state.p125LastErr ? 'assertive' : 'polite');
  if (state.p125LastMsg) statusEl.textContent = state.p125LastMsg;

  const setP125Status = (msg, isErr) => {
    const text = String(msg || '').slice(0, 260);
    state.p125LastMsg = text;
    state.p125LastErr = !!isErr;
    const dst = document.getElementById('p125-status') || statusEl;
    dst.textContent = text;
    dst.className = isErr ? 'p125-err full' : 'muted full';
    dst.setAttribute('role', isErr ? 'alert' : 'status');
    dst.setAttribute('aria-live', isErr ? 'assertive' : 'polite');
  };

  const centerAndSpan = (el) => {
    const cx = 0.5 * (el.bbox_min_m[0] + el.bbox_max_m[0]);
    const cy = 0.5 * (el.bbox_min_m[1] + el.bbox_max_m[1]);
    const cz = 0.5 * (el.bbox_min_m[2] + el.bbox_max_m[2]);
    const sx = Math.max(0.05, el.bbox_max_m[0] - el.bbox_min_m[0]);
    const sy = Math.max(0.05, el.bbox_max_m[1] - el.bbox_min_m[1]);
    const sz = Math.max(0.05, el.bbox_max_m[2] - el.bbox_min_m[2]);
    return { cx, cy, cz, sx, sy, sz };
  };

  const actionBtns = [];
  const setBusy = (busy) => {
    for (const b of actionBtns) {
      b.disabled = busy || !target;
    }
  };

  const postCsg = async (url, payload, onOk) => {
    setBusy(true);
    try {
      const res = await fetch(url, {
        method: 'POST',
        headers: Object.assign({ 'Content-Type': 'application/json' }, authHeaders()),
        body: JSON.stringify(payload),
      });
      if (res.status === 401) { openAuthModal(); return; }
      if (!res.ok) {
        const errTxt = await res.text();
        setP125Status('CSG error (' + res.status + '): ' + errTxt, true);
        return;
      }
      const data = await res.json();
      await onOk(data);
    } catch (err) {
      setP125Status('CSG request failed: ' + (err && err.message ? err.message : String(err)), true);
    } finally {
      setBusy(false);
    }
  };

  const btnBox = document.createElement('button');
  btnBox.type = 'button';
  btnBox.id = 'p125-cut-box-btn';
  btnBox.className = 'primary';
  btnBox.textContent = 'Cut Box Void';
  btnBox.disabled = !target;
  btnBox.addEventListener('click', async () => {
    if (!target) return;
    const vw = Number(inpBoxW.value);
    const vh = Number(inpBoxH.value);
    if (!Number.isFinite(vw) || vw <= 0 || !Number.isFinite(vh) || vh <= 0) {
      setP125Status('Enter positive finite width and height for box void.', true);
      return;
    }
    const { cx, cy, cz, sx, sy, sz } = centerAndSpan(target);
    const size = sx >= sy
      ? [Math.min(vw, sx * 0.8), sy + 0.4, Math.min(vh, sz * 0.8)]
      : [sx + 0.4, Math.min(vw, sy * 0.8), Math.min(vh, sz * 0.8)];
    const yawDeg = (Number(target.yaw_rad) || 0) * 180 / Math.PI;
    await postCsg('/api/studio/geometry/csg/void-cut', {
      target_element_id: target.id,
      voids: [{ kind: 'box', center_m: [cx, cy, cz], size_m: size, yaw_deg: yawDeg }],
    }, async (data) => {
      const m = data.manifold || {};
      setP125Status(
        'Cut box void on #' + target.id + ': ' + m.triangle_count + ' tris, watertight=' + m.watertight + ', genus=' + m.genus + ', net=' + Number(m.net_volume_m3 || 0).toFixed(3) + ' m3',
        false
      );
      await refreshAll();
    });
  });

  const btnCyl = document.createElement('button');
  btnCyl.type = 'button';
  btnCyl.id = 'p125-cut-cyl-btn';
  btnCyl.textContent = 'Cut Cylinder Void';
  btnCyl.disabled = !target;
  btnCyl.addEventListener('click', async () => {
    if (!target) return;
    const rad = Number(inpCylR.value);
    if (!Number.isFinite(rad) || rad <= 0) {
      setP125Status('Enter a positive finite cylinder radius.', true);
      return;
    }
    const { cx, cy, cz, sx, sy, sz } = centerAndSpan(target);
    const axis = sx >= sy ? 'y' : 'x';
    const length = (axis === 'y' ? sy : sx) + 0.4;
    const maxR = Math.max(0.05, Math.min(sz, Math.max(sx, sy)) * 0.35);
    await postCsg('/api/studio/geometry/csg/void-cut', {
      target_element_id: target.id,
      voids: [{ kind: 'cylinder', center_m: [cx, cy, cz], radius_m: Math.min(rad, maxR), length_m: length, axis, segments: 12 }],
    }, async (data) => {
      const m = data.manifold || {};
      setP125Status(
        'Cut cylinder void on #' + target.id + ': ' + m.triangle_count + ' tris, watertight=' + m.watertight + ', genus=' + m.genus + ', net=' + Number(m.net_volume_m3 || 0).toFixed(3) + ' m3',
        false
      );
      await refreshAll();
    });
  });

  const btnInspect = document.createElement('button');
  btnInspect.type = 'button';
  btnInspect.id = 'p125-inspect-btn';
  btnInspect.textContent = 'Inspect Manifold';
  btnInspect.disabled = !target;
  btnInspect.addEventListener('click', async () => {
    if (!target) return;
    await postCsg('/api/studio/geometry/csg/inspect', {
      element_id: target.id,
    }, async (data) => {
      const m = data.manifold || {};
      setP125Status(
        'Manifold #' + target.id + ': V=' + m.vertex_count + ' E=' + m.edge_count + ' F=' + m.triangle_count + ' chi=' + m.euler_characteristic + ' g=' + m.genus + ' watertight=' + m.watertight,
        false
      );
    });
  });

  const btnReset = document.createElement('button');
  btnReset.type = 'button';
  btnReset.id = 'p125-reset-btn';
  btnReset.textContent = 'Reset Solid';
  btnReset.disabled = !target;
  btnReset.addEventListener('click', async () => {
    if (!target) return;
    await postCsg('/api/studio/geometry/csg/void-reset', {
      target_element_id: target.id,
    }, async (data) => {
      setP125Status(
        data.did_reset ? ('Reset CSG void cuts on #' + target.id + ' to base solid.') : ('Element #' + target.id + ' has no active CSG cuts.'),
        false
      );
      await refreshAll();
    });
  });

  actionBtns.push(btnBox, btnCyl, btnInspect, btnReset);
  grid.appendChild(btnBox);
  grid.appendChild(btnCyl);
  grid.appendChild(btnInspect);
  grid.appendChild(btnReset);
  grid.appendChild(statusEl);
  card.appendChild(grid);
  box.appendChild(card);
}

function appendP126JoinCard(box, selectedEl, liveSel) {
  const elems = (state.scene && Array.isArray(state.scene.elements)) ? state.scene.elements : [];
  const defaultA = selectedEl
    ? selectedEl.id
    : (Array.isArray(liveSel) && liveSel.length > 0 ? liveSel[0] : (elems[0] ? elems[0].id : ''));
  const defaultB = (Array.isArray(liveSel) && liveSel.length > 1)
    ? liveSel[1]
    : (elems.find(e => e.id !== defaultA) ? elems.find(e => e.id !== defaultA).id : '');

  const p126Draft = state.p126Draft || (state.p126Draft = {
    elemA: String(defaultA || ''),
    elemB: String(defaultB || ''),
    attachment: 'top',
  });
  const selSig = Array.isArray(liveSel) && liveSel.length > 0
    ? liveSel.join(',')
    : (selectedEl ? String(selectedEl.id) : '');
  if (state.p126LastSelSig !== selSig) {
    state.p126LastSelSig = selSig;
    if (Array.isArray(liveSel) && liveSel.length >= 2) {
      p126Draft.elemA = String(liveSel[0]);
      p126Draft.elemB = String(liveSel[1]);
    } else if (selectedEl) {
      p126Draft.elemA = String(selectedEl.id);
    }
  }

  const card = document.createElement('div');
  card.className = 'card';
  card.id = 'p126-join-card';

  const head = document.createElement('h4');
  head.textContent = '3D CSG Join Geometry & Wall Attach Top/Base';
  card.appendChild(head);

  const grid = document.createElement('div');
  grid.className = 'form-grid';

  const mkNumInp = (id, labelTxt, draftKey, onUserEdit) => {
    const lbl = document.createElement('label');
    lbl.textContent = labelTxt;
    const inp = document.createElement('input');
    inp.id = id;
    inp.type = 'number';
    inp.step = '1';
    inp.min = '1';
    inp.value = String(p126Draft[draftKey] || '');
    inp.addEventListener('input', () => {
      p126Draft[draftKey] = inp.value;
      if (onUserEdit) onUserEdit();
    });
    lbl.appendChild(inp);
    grid.appendChild(lbl);
    return inp;
  };
  const inpA = mkNumInp('p126-elem-a', 'Element A / Wall ID', 'elemA');
  const inpB = mkNumInp('p126-elem-b', 'Element B / Target ID', 'elemB');

  const attLbl = document.createElement('label');
  attLbl.textContent = 'Wall Attachment';
  const attSel = document.createElement('select');
  attSel.id = 'p126-attach-side';
  for (const optVal of ['top', 'base']) {
    const opt = document.createElement('option');
    opt.value = optVal;
    opt.textContent = optVal === 'top' ? 'Attach Top' : 'Attach Base';
    if (p126Draft.attachment === optVal) opt.selected = true;
    attSel.appendChild(opt);
  }
  attSel.addEventListener('change', () => { p126Draft.attachment = attSel.value; });
  attLbl.appendChild(attSel);
  grid.appendChild(attLbl);

  const statusEl = document.createElement('div');
  statusEl.id = 'p126-status';
  statusEl.className = state.p126LastErr ? 'p126-err full' : 'muted full';
  statusEl.setAttribute('role', state.p126LastErr ? 'alert' : 'status');
  statusEl.setAttribute('aria-live', state.p126LastErr ? 'assertive' : 'polite');
  if (state.p126LastMsg) statusEl.textContent = state.p126LastMsg;

  const setP126Status = (msg, isErr) => {
    const text = String(msg || '').slice(0, 260);
    state.p126LastMsg = text;
    state.p126LastErr = !!isErr;
    const dst = document.getElementById('p126-status') || statusEl;
    dst.textContent = text;
    dst.className = isErr ? 'p126-err full' : 'muted full';
    dst.setAttribute('role', isErr ? 'alert' : 'status');
    dst.setAttribute('aria-live', isErr ? 'assertive' : 'polite');
  };

  const actionBtns = [];
  const setBusy = (busy) => {
    for (const b of actionBtns) b.disabled = busy;
  };

  const callP126 = async (url, method, payload, onOk) => {
    setBusy(true);
    try {
      const opts = {
        method,
        headers: authHeaders(),
      };
      if (payload !== undefined) {
        opts.headers = Object.assign({ 'Content-Type': 'application/json' }, opts.headers);
        opts.body = JSON.stringify(payload);
      }
      const res = await fetch(url, opts);
      if (res.status === 401) { openAuthModal(); return; }
      if (!res.ok) {
        const errTxt = await res.text();
        setP126Status('Join/Attach error (' + res.status + '): ' + errTxt, true);
        return;
      }
      const data = await res.json();
      await onOk(data);
    } catch (err) {
      setP126Status('Join/Attach request failed: ' + (err && err.message ? err.message : String(err)), true);
    } finally {
      setBusy(false);
    }
  };

  const MAX_U32 = 4294967295;
  const parsePair = () => {
    const a = Number(inpA.value);
    const b = Number(inpB.value);
    if (!Number.isInteger(a) || a < 1 || a > MAX_U32 || !Number.isInteger(b) || b < 1 || b > MAX_U32 || a === b) {
      setP126Status('Enter two distinct positive integer element IDs (1..' + MAX_U32 + ').', true);
      return null;
    }
    return { a, b };
  };

  const mkBtn = (id, text, cls, handler) => {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.id = id;
    if (cls) btn.className = cls;
    btn.textContent = text;
    btn.addEventListener('click', handler);
    actionBtns.push(btn);
    grid.appendChild(btn);
    return btn;
  };

  mkBtn('p126-join-btn', 'Join Geometry', 'primary', async () => {
    const pair = parsePair();
    if (!pair) return;
    await callP126('/api/studio/geometry/join', 'POST', {
      element_a_id: pair.a,
      element_b_id: pair.b,
      mode: 'join',
    }, async (data) => {
      const m = data.manifold || {};
      setP126Status(
        'Joined #' + data.cutter_element_id + ' -> #' + data.cut_element_id + ': ' + m.triangle_count + ' tris, watertight=' + m.watertight + ', cut=' + Number(m.void_cut_volume_m3 || 0).toFixed(3) + ' m3',
        false
      );
      await refreshAll();
    });
  });

  mkBtn('p126-switch-btn', 'Switch Join Order', '', async () => {
    const pair = parsePair();
    if (!pair) return;
    await callP126('/api/studio/geometry/join', 'POST', {
      element_a_id: pair.a,
      element_b_id: pair.b,
      mode: 'switch',
    }, async (data) => {
      const m = data.manifold || {};
      setP126Status(
        'Switched join order: #' + data.cutter_element_id + ' now cuts #' + data.cut_element_id + ' (' + m.triangle_count + ' tris, watertight=' + m.watertight + ')',
        false
      );
      await refreshAll();
    });
  });

  mkBtn('p126-unjoin-btn', 'Unjoin Geometry', '', async () => {
    const pair = parsePair();
    if (!pair) return;
    await callP126('/api/studio/geometry/join', 'POST', {
      element_a_id: pair.a,
      element_b_id: pair.b,
      mode: 'unjoin',
    }, async (data) => {
      setP126Status(
        data.did_change ? ('Unjoined #' + pair.a + ' & #' + pair.b + ' to base solids.') : ('Elements #' + pair.a + ' & #' + pair.b + ' were not joined.'),
        false
      );
      await refreshAll();
    });
  });

  mkBtn('p126-attach-btn', 'Attach Wall Top/Base', 'primary', async () => {
    const pair = parsePair();
    if (!pair) return;
    await callP126('/api/studio/geometry/wall-attach', 'POST', {
      wall_id: pair.a,
      target_element_id: pair.b,
      attachment: attSel.value || 'top',
      detach: false,
    }, async (data) => {
      const m = data.manifold || {};
      setP126Status(
        'Attached wall #' + data.wall_id + ' ' + data.attachment + ' to #' + data.target_element_id + ': ' + m.triangle_count + ' tris, watertight=' + m.watertight + ', net=' + Number(m.net_volume_m3 || 0).toFixed(3) + ' m3',
        false
      );
      await refreshAll();
    });
  });

  mkBtn('p126-detach-btn', 'Detach Wall', '', async () => {
    const pair = parsePair();
    if (!pair) return;
    await callP126('/api/studio/geometry/wall-attach', 'POST', {
      wall_id: pair.a,
      target_element_id: pair.b,
      attachment: attSel.value || 'top',
      detach: true,
    }, async (data) => {
      setP126Status(
        data.did_change ? ('Detached wall #' + data.wall_id + ' ' + data.attachment + '.') : ('Wall #' + data.wall_id + ' had no active ' + data.attachment + ' attachment.'),
        false
      );
      await refreshAll();
    });
  });

  mkBtn('p126-list-btn', 'List Joins', '', async () => {
    await callP126('/api/studio/geometry/joins', 'GET', undefined, async (data) => {
      setP126Status(
        'Active joins: ' + (data.join_count || 0) + ', wall attachments: ' + (data.attachment_count || 0) + '.',
        false
      );
    });
  });

  grid.appendChild(statusEl);
  card.appendChild(grid);
  box.appendChild(card);
}


function appendP127AssemblyCard(box, selectedEl, liveSel) {
  const PRESETS = {
    ext_brick_wall: {
      name: 'Exterior Insulated Brick Cavity Wall',
      host_category: 'Wall',
      core_start_idx: 2,
      core_end_idx: 2,
      wrap_at_inserts: 'Both',
      wrap_at_ends: 'Exterior',
      layers: [
        { name: 'Face Brick', function: 'Finish1', material_name: 'Clay Brick', thickness_mm: 100, thermal_conductivity_w_mk: 0.72, density_kg_m3: 1920, structural: false, variable: false, wraps: true },
        { name: 'Mineral Wool Cavity', function: 'ThermalAir', material_name: 'Mineral Wool', thickness_mm: 80, thermal_conductivity_w_mk: 0.038, density_kg_m3: 45, structural: false, variable: false, wraps: false },
        { name: 'Structural Concrete Core', function: 'Structure', material_name: 'Concrete 30MPa', thickness_mm: 150, thermal_conductivity_w_mk: 1.7, density_kg_m3: 2400, structural: true, variable: false, wraps: false },
        { name: 'Interior Gypsum', function: 'Finish2', material_name: 'Gypsum Wall Board', thickness_mm: 15, thermal_conductivity_w_mk: 0.16, density_kg_m3: 800, structural: false, variable: false, wraps: true }
      ]
    },
    insulated_roof: {
      name: 'Insulated Concrete Flat Roof',
      host_category: 'Roof',
      core_start_idx: 2,
      core_end_idx: 2,
      wrap_at_inserts: 'None',
      wrap_at_ends: 'None',
      layers: [
        { name: 'TPO Membrane', function: 'Membrane', material_name: 'TPO Single-Ply', thickness_mm: 2, thermal_conductivity_w_mk: 0.17, density_kg_m3: 1200, structural: false, variable: false, wraps: false },
        { name: 'Polyiso Rigid Insulation', function: 'ThermalAir', material_name: 'Polyiso Foam', thickness_mm: 120, thermal_conductivity_w_mk: 0.024, density_kg_m3: 32, structural: false, variable: true, wraps: false },
        { name: 'Structural Roof Slab', function: 'Structure', material_name: 'Concrete 35MPa', thickness_mm: 180, thermal_conductivity_w_mk: 1.7, density_kg_m3: 2400, structural: true, variable: false, wraps: false }
      ]
    },
    composite_floor: {
      name: 'Composite Concrete Slab Floor',
      host_category: 'Floor',
      core_start_idx: 1,
      core_end_idx: 1,
      wrap_at_inserts: 'None',
      wrap_at_ends: 'None',
      layers: [
        { name: 'Hardwood Finish', function: 'Finish1', material_name: 'White Oak', thickness_mm: 20, thermal_conductivity_w_mk: 0.16, density_kg_m3: 720, structural: false, variable: false, wraps: false },
        { name: 'Structural Slab', function: 'Structure', material_name: 'Concrete 30MPa', thickness_mm: 200, thermal_conductivity_w_mk: 1.7, density_kg_m3: 2400, structural: true, variable: false, wraps: false }
      ]
    }
  };

  const defaultId = selectedEl ? String(selectedEl.id) : (Array.isArray(liveSel) && liveSel.length > 0 ? String(liveSel[0]) : '');
  const p127Draft = state.p127Draft || (state.p127Draft = {
    preset: 'ext_brick_wall',
    targetIds: defaultId,
    assemblyId: '',
  });
  const selSig = Array.isArray(liveSel) && liveSel.length > 0 ? liveSel.join(',') : (selectedEl ? String(selectedEl.id) : '');
  if (state.p127LastSelSig !== selSig) {
    state.p127LastSelSig = selSig;
    if (selSig) p127Draft.targetIds = selSig;
  }

  const card = document.createElement('div');
  card.className = 'card';
  card.id = 'p127-assembly-card';

  const head = document.createElement('h4');
  head.textContent = 'Compound Multi-Layer Assemblies (Core & Thermal R/U)';
  card.appendChild(head);

  const grid = document.createElement('div');
  grid.className = 'form-grid';

  const presetSel = document.createElement('select');
  presetSel.id = 'p127-preset';
  [
    ['ext_brick_wall', 'Exterior Brick Cavity Wall (345mm)'],
    ['insulated_roof', 'Insulated Flat Roof (302mm)'],
    ['composite_floor', 'Composite Concrete Floor (220mm)']
  ].forEach(([v, lbl]) => {
    const o = document.createElement('option');
    o.value = v;
    o.textContent = lbl;
    presetSel.appendChild(o);
  });
  presetSel.value = p127Draft.preset;
  presetSel.addEventListener('change', () => { p127Draft.preset = presetSel.value; });
  grid.appendChild(presetSel);

  const inpTargets = document.createElement('input');
  inpTargets.id = 'p127-target-ids';
  inpTargets.type = 'text';
  inpTargets.placeholder = 'Target Element IDs (comma-separated)';
  inpTargets.value = p127Draft.targetIds;
  inpTargets.addEventListener('input', () => { p127Draft.targetIds = inpTargets.value; });
  grid.appendChild(inpTargets);

  const inpAsmId = document.createElement('input');
  inpAsmId.id = 'p127-assembly-id';
  inpAsmId.type = 'number';
  inpAsmId.min = '1';
  inpAsmId.step = '1';
  inpAsmId.placeholder = 'Assembly ID (for assign)';
  inpAsmId.value = p127Draft.assemblyId;
  inpAsmId.addEventListener('input', () => { p127Draft.assemblyId = inpAsmId.value; });
  grid.appendChild(inpAsmId);

  const statusEl = document.createElement('div');
  statusEl.id = 'p127-status';
  statusEl.className = state.p127LastErr ? 'p126-err full' : 'muted full';
  statusEl.textContent = state.p127LastMsg || 'Define compound layers with core boundaries & ISO 6946 thermal physics.';

  const setP127Status = (msg, isErr) => {
    state.p127LastMsg = msg;
    state.p127LastErr = !!isErr;
    const dst = document.getElementById('p127-status') || statusEl;
    dst.textContent = msg;
    dst.className = isErr ? 'p126-err full' : 'muted full';
  };

  const MAX_U32 = 4294967295;
  const parseIds = () => {
    const raw = (inpTargets.value || '').trim();
    if (!raw) return [];
    const out = [];
    for (const part of raw.split(',')) {
      const s = part.trim();
      if (!s) continue;
      if (!/^\d+$/.test(s)) return null;
      const n = Number(s);
      if (!Number.isSafeInteger(n) || n < 1 || n > MAX_U32) return null;
      out.push(n);
    }
    return out;
  };

  const callP127 = async (path, method, payload, onOk) => {
    try {
      const opts = { method };
      if (payload !== undefined) {
        opts.headers = { 'Content-Type': 'application/json' };
        opts.body = JSON.stringify(payload);
      }
      const data = await apiJson(path, opts);
      if (onOk) await onOk(data);
    } catch (e) {
      setP127Status('Error: ' + (e && e.message ? e.message : String(e)), true);
    }
  };

  const mkBtn = (id, label, cls, fn) => {
    const b = document.createElement('button');
    b.id = id;
    b.type = 'button';
    b.className = cls || '';
    b.textContent = label;
    b.addEventListener('click', fn);
    grid.appendChild(b);
  };

  mkBtn('p127-upsert-btn', 'Upsert & Apply', 'primary', async () => {
    const ids = parseIds();
    if (ids === null) {
      setP127Status('Enter valid positive integer Element IDs (1..4294967295).', true);
      return;
    }
    const basePreset = PRESETS[presetSel.value] || PRESETS.ext_brick_wall;
    const spec = Object.assign({}, basePreset, {
      apply_to_element_ids: ids,
      sync_thickness: true,
    });
    try {
      const existingList = await apiJson('/api/studio/assemblies/compound?host_category=' + encodeURIComponent(basePreset.host_category));
      const match = (existingList && Array.isArray(existingList.assemblies) ? existingList.assemblies : [])
        .find((entry) => entry && entry.assembly && String(entry.assembly.name || '').toLowerCase() === String(basePreset.name || '').toLowerCase());
      if (match && match.assembly && match.assembly.id) {
        spec.id = match.assembly.id;
      }
    } catch (_) {
      // Fallback to fresh create if listing fails
    }
    await callP127('/api/studio/assemblies/compound', 'POST', spec, async (data) => {
      const a = data.assembly;
      if (a && a.id) {
        p127Draft.assemblyId = String(a.id);
        inpAsmId.value = String(a.id);
      }
      const appliedCount = data.applied_count || 0;
      const appliedNote = appliedCount > 0 ? ', applied=' + appliedCount : ' (0 elements assigned)';
      setP127Status(
        'Saved #' + a.id + ' ' + a.name + ': ' + a.total_thickness_mm + 'mm (core ' + a.core_thickness_mm + 'mm), R=' + a.r_value_m2k_w + ', U=' + a.u_value_w_m2k + appliedNote,
        false
      );
      await refreshAll();
    });
  });

  mkBtn('p127-assign-btn', 'Assign Selected', '', async () => {
    const ids = parseIds();
    if (!ids || ids.length === 0) {
      setP127Status('Enter at least one valid target Element ID (1..4294967295).', true);
      return;
    }
    const rawAid = (inpAsmId.value || '').trim();
    if (!/^\d+$/.test(rawAid)) {
      setP127Status('Enter a valid positive Assembly ID.', true);
      return;
    }
    const aid = Number(rawAid);
    if (!Number.isSafeInteger(aid) || aid < 1 || aid > MAX_U32) {
      setP127Status('Assembly ID must be 1..4294967295.', true);
      return;
    }
    await callP127('/api/studio/assemblies/compound/assign', 'POST', {
      assembly_id: aid,
      element_ids: ids,
      sync_thickness: true,
    }, async (data) => {
      setP127Status('Assigned assembly #' + aid + ' to ' + (data.assigned_count || 0) + ' element(s).', false);
      await refreshAll();
    });
  });

  mkBtn('p127-unassign-btn', 'Unassign', '', async () => {
    const ids = parseIds();
    if (!ids || ids.length === 0) {
      setP127Status('Enter at least one valid target Element ID.', true);
      return;
    }
    await callP127('/api/studio/assemblies/compound/assign', 'POST', {
      assembly_id: null,
      element_ids: ids,
      sync_thickness: false,
    }, async (data) => {
      setP127Status('Unassigned compound assembly from ' + (data.assigned_count || 0) + ' element(s).', false);
      await refreshAll();
    });
  });

  mkBtn('p127-list-btn', 'List Assemblies', '', async () => {
    await callP127('/api/studio/assemblies/compound', 'GET', undefined, async (data) => {
      setP127Status(
        'Compound assemblies: ' + (data.total_assemblies || 0) + ', assigned elements: ' + (data.total_assigned_elements || 0) + '.',
        false
      );
    });
  });

  grid.appendChild(statusEl);
  card.appendChild(grid);
  box.appendChild(card);
}

function renderSchedules() {
  const box = document.getElementById('tab-schedules');
  if (!box || box.style.display === 'none') return;
  box.textContent = '';

  // Phase 124: Bi-Directional Schedule, Formula Columns & Multi-Layer Material Takeoff Card
  const p124Draft = state.p124Draft || (state.p124Draft = {
    formula: 'Volume * UnitCost',
    grouped: false,
    editField: 'fire_rating',
    editVal: '2 HR UL-U419',
    groupBy: 'material',
  });
  const p124Card = document.createElement('div');
  p124Card.className = 'card';
  p124Card.id = 'p124-schedule-card';
  const p124Head = document.createElement('div');
  p124Head.className = 'card-title';
  p124Head.textContent = 'Bi-Directional Schedule & Material Takeoff';
  p124Card.appendChild(p124Head);

  const p124Grid = document.createElement('div');
  p124Grid.className = 'form-grid';

  const mkP124Field = (id, labelTxt, val, draftKey) => {
    const wrap = document.createElement('label');
    wrap.textContent = labelTxt;
    const inp = document.createElement('input');
    inp.id = id;
    inp.value = val;
    inp.addEventListener('input', () => { p124Draft[draftKey] = inp.value; });
    wrap.appendChild(inp);
    p124Grid.appendChild(wrap);
    return inp;
  };
  const p124Formula = mkP124Field('p124-formula', 'Calculated Formula (ExtendedCost)', p124Draft.formula, 'formula');
  const p124EditVal = mkP124Field('p124-edit-val', 'Bulk Cell Edit Value (Fire Rating)', p124Draft.editVal, 'editVal');

  const p124Status = document.createElement('div');
  p124Status.id = 'p124-status';
  p124Status.className = state.p124LastErr ? 'p124-err full' : 'muted full';
  p124Status.setAttribute('role', state.p124LastErr ? 'alert' : 'status');
  p124Status.setAttribute('aria-live', state.p124LastErr ? 'assertive' : 'polite');
  if (state.p124LastMsg) p124Status.textContent = state.p124LastMsg;

  const setP124Status = (msg, isErr) => {
    const text = String(msg || '').slice(0, 240);
    state.p124LastMsg = text;
    state.p124LastErr = !!isErr;
    const target = document.getElementById('p124-status') || p124Status;
    target.textContent = text;
    target.className = isErr ? 'p124-err full' : 'muted full';
    target.setAttribute('role', isErr ? 'alert' : 'status');
    target.setAttribute('aria-live', isErr ? 'assertive' : 'polite');
  };

  const evalBtn = document.createElement('button');
  evalBtn.type = 'button';
  evalBtn.id = 'p124-eval-btn';
  evalBtn.textContent = 'Evaluate Schedule';
  evalBtn.addEventListener('click', async () => {
    try {
      const expr = p124Formula.value.trim();
      if (!expr) throw new Error('Formula expression must not be empty');
      const res = await apiJson('/api/studio/schedules/bidirectional/evaluate', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          title: 'Live Studio Schedule',
          group_by: ['level', 'category'],
          itemize_every_instance: !p124Draft.grouped,
          calculated_columns: [{ name: 'ExtendedCost', expression: expr, unit_label: 'USD', aggregate: 'sum' }],
          include_csv: true,
        }),
      });
      state.p124LastEval = res;
      const tot = (res.grand_totals && res.grand_totals.calculated && res.grand_totals.calculated.ExtendedCost && res.grand_totals.calculated.ExtendedCost.sum) || 0;
      setP124Status('Evaluated ' + (res.rows || []).length + ' rows (' + (res.groups || []).length + ' groups), ExtendedCost=$' + Number(tot).toFixed(2), false);
    } catch (e) {
      setP124Status('Evaluate failed: ' + (e.message || e), true);
    }
  });

  const editBtn = document.createElement('button');
  editBtn.type = 'button';
  editBtn.id = 'p124-edit-btn';
  editBtn.textContent = 'Apply Cell Edit';
  editBtn.addEventListener('click', async () => {
    try {
      const last = state.p124LastEval;
      const rows = (last && last.rows) || [];
      const ids = rows.length > 0 && Array.isArray(rows[0].element_ids) ? rows[0].element_ids : [];
      if (ids.length === 0) throw new Error('Evaluate schedule first to select target rows');
      const val = p124EditVal.value.trim();
      const res = await apiJson('/api/studio/schedules/bidirectional/edit', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          edits: [{ element_ids: ids, field: p124Draft.editField || 'fire_rating', value: val }],
        }),
      });
      await refreshAll();
      setP124Status('Updated ' + (res.updated_element_ids || []).length + ' element(s) via bi-directional edit (undo=' + res.undo_depth + ')', false);
    } catch (e) {
      setP124Status('Cell edit failed: ' + (e.message || e), true);
    }
  });

  const takeoffBtn = document.createElement('button');
  takeoffBtn.type = 'button';
  takeoffBtn.id = 'p124-takeoff-btn';
  takeoffBtn.textContent = 'Material Takeoff';
  takeoffBtn.addEventListener('click', async () => {
    try {
      const res = await apiJson('/api/studio/schedules/material-takeoff', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          title: 'Project Material Takeoff',
          group_by: p124Draft.groupBy || 'material',
          include_csv: true,
        }),
      });
      state.p124LastTakeoff = res;
      const gt = res.grand_totals || {};
      setP124Status(
        'Takeoff: ' + (res.rows || []).length + ' materials, Vol=' + Number(gt.volume_m3 || 0).toFixed(2) + 'm3, Mass=' + Number(gt.mass_kg || 0).toFixed(0) + 'kg, CO2e=' + Number(gt.embodied_carbon_kgco2e || 0).toFixed(0) + 'kg',
        false
      );
    } catch (e) {
      setP124Status('Material takeoff failed: ' + (e.message || e), true);
    }
  });

  const p124Btns = document.createElement('div');
  p124Btns.className = 'btn-row full';
  p124Btns.appendChild(evalBtn);
  p124Btns.appendChild(editBtn);
  p124Btns.appendChild(takeoffBtn);
  p124Grid.appendChild(p124Btns);
  p124Grid.appendChild(p124Status);
  p124Card.appendChild(p124Grid);
  box.appendChild(p124Card);

  const sched = state.schedule;
  if (!sched) {
    const empty = document.createElement('div');
    empty.style.color = 'var(--muted)';
    empty.textContent = 'Loading live BIM schedule & 5D QTO...';
    box.appendChild(empty);
    return;
  }

  // Filter rows first so summary reflects active filter/search accurately
  const isFiltered = state.scheduleFilterCat !== 'ALL' || Boolean(state.scheduleSearch);
  const filtered = sched.rows.filter(r => {
    if (state.scheduleFilterCat !== 'ALL' && r.category !== state.scheduleFilterCat) return false;
    if (state.scheduleSearch) {
      const hay = (r.mark + ' ' + r.category + ' ' + r.type_name + ' ' + r.comments).toLowerCase();
      if (!hay.includes(state.scheduleSearch)) return false;
    }
    return true;
  });

  // Pre-index families by category once (O(N + F) instead of O(N * F))
  const familiesByCat = new Map();
  for (const f of state.families) {
    let arr = familiesByCat.get(f.category);
    if (!arr) {
      arr = [];
      familiesByCat.set(f.category, arr);
    }
    arr.push(f);
  }

  const shownArea = isFiltered ? filtered.reduce((acc, r) => acc + Number(r.area_m2 || 0), 0) : Number(sched.total_area_m2);
  const shownVol = isFiltered ? filtered.reduce((acc, r) => acc + Number(r.volume_m3 || 0), 0) : Number(sched.total_volume_m3);
  const shownCost = isFiltered ? filtered.reduce((acc, r) => acc + Number(r.total_cost_usd || 0), 0) : Number(sched.grand_total_cost_usd);

  // Summary & Export Card
  const sumCard = document.createElement('div');
  sumCard.className = 'card';
  const sh = document.createElement('h4');
  sh.textContent = isFiltered ? 'Live BIM Schedule (Filtered View)' : 'Live BIM Schedule & 5D QTO';
  sumCard.appendChild(sh);
  const kv = document.createElement('div');
  kv.className = 'kv';
  const kvs = [
    ['Scheduled Elements', isFiltered ? filtered.length + ' / ' + sched.total_elements : String(sched.total_elements)],
    ['Total Area', shownArea.toFixed(2) + ' m²'],
    ['Total Volume', shownVol.toFixed(2) + ' m³'],
    ['5D Total', '$' + shownCost.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 })],
  ];
  for (const [k, v] of kvs) {
    const ks = document.createElement('span');
    ks.className = 'k';
    ks.textContent = k;
    const vs = document.createElement('span');
    vs.textContent = v;
    kv.appendChild(ks);
    kv.appendChild(vs);
  }
  sumCard.appendChild(kv);

  const exportRow = document.createElement('div');
  exportRow.style.display = 'flex';
  exportRow.style.gap = '6px';
  const csvBtn = document.createElement('button');
  csvBtn.type = 'button';
  csvBtn.id = 'btn-export-schedule-csv';
  csvBtn.textContent = 'Export CSV';
  csvBtn.addEventListener('click', () => downloadExport('schedule-csv', 'revcraft-schedule-qto.csv'));
  const pdfBtn = document.createElement('button');
  pdfBtn.type = 'button';
  pdfBtn.id = 'btn-export-schedule-pdf';
  pdfBtn.className = 'primary';
  pdfBtn.textContent = 'Export PDF Sheet';
  pdfBtn.addEventListener('click', () => downloadExport('schedule-pdf', 'revcraft-schedule-qto.pdf'));
  exportRow.appendChild(csvBtn);
  exportRow.appendChild(pdfBtn);
  sumCard.appendChild(exportRow);
  box.appendChild(sumCard);

  // Filter bar
  const filterRow = document.createElement('div');
  filterRow.style.display = 'flex';
  filterRow.style.gap = '6px';
  filterRow.style.marginBottom = '6px';
  const catSel = document.createElement('select');
  catSel.setAttribute('aria-label', 'Filter schedule by category');
  const cats = ['ALL', ...Array.from(new Set(sched.rows.map(r => r.category))).sort()];
  for (const c of cats) {
    const opt = document.createElement('option');
    opt.value = c;
    opt.textContent = c === 'ALL' ? 'All Categories' : c;
    if (c === state.scheduleFilterCat) opt.selected = true;
    catSel.appendChild(opt);
  }
  catSel.addEventListener('change', () => {
    state.scheduleFilterCat = catSel.value;
    renderSchedules();
  });
  const searchInp = document.createElement('input');
  searchInp.type = 'text';
  searchInp.placeholder = 'Search mark/type/notes...';
  searchInp.value = state.scheduleSearch;
  searchInp.style.flex = '1';
  searchInp.addEventListener('change', () => {
    state.scheduleSearch = searchInp.value.trim().toLowerCase();
    renderSchedules();
  });
  filterRow.appendChild(catSel);
  filterRow.appendChild(searchInp);
  box.appendChild(filterRow);

  // Live editable table
  const tbl = document.createElement('table');
  tbl.className = 'sched-table';
  const thead = document.createElement('thead');
  const thr = document.createElement('tr');
  for (const col of ['Mark', 'Cat', 'Family Type', 'Qty', '5D $']) {
    const th = document.createElement('th');
    th.textContent = col;
    thr.appendChild(th);
  }
  thead.appendChild(thr);
  tbl.appendChild(thead);

  const tbody = document.createElement('tbody');
  for (const row of filtered) {
    const tr = document.createElement('tr');
    if (row.element_id === state.selectedId) tr.className = 'selected';
    tr.addEventListener('click', () => selectElement(row.element_id));

    const tdMark = document.createElement('td');
    const markInp = document.createElement('input');
    markInp.className = 'sched-input';
    markInp.value = row.mark;
    markInp.style.width = '54px';
    markInp.addEventListener('click', e => e.stopPropagation());
    markInp.addEventListener('change', async () => {
      const next = markInp.value.trim();
      if (!next) {
        markInp.value = row.mark;
        return;
      }
      if (next === row.mark) return;
      try {
        await apiJson('/api/studio/elements/' + row.element_id + '/meta', {
          method: 'PATCH',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ mark: next }),
        });
        await refreshAll();
        setStatus('Updated Mark for #' + row.element_id + ' -> ' + next);
      } catch (e) {
        markInp.value = row.mark;
        setStatus('Schedule edit failed: ' + e.message);
      }
    });
    tdMark.appendChild(markInp);
    tr.appendChild(tdMark);

    const tdCat = document.createElement('td');
    tdCat.textContent = row.category;
    tr.appendChild(tdCat);

    const tdType = document.createElement('td');
    const fams = familiesByCat.get(row.category) || [];
    if (fams.length > 0) {
      const sel = document.createElement('select');
      sel.className = 'sched-input';
      for (const f of fams) {
        const opt = document.createElement('option');
        opt.value = String(f.id);
        opt.textContent = f.name;
        if (f.id === row.type_id) opt.selected = true;
        sel.appendChild(opt);
      }
      sel.addEventListener('click', e => e.stopPropagation());
      sel.addEventListener('change', async () => {
        try {
          await apiJson('/api/studio/elements/' + row.element_id + '/meta', {
            method: 'PATCH',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ type_id: Number(sel.value) }),
          });
          await refreshAll();
          setStatus('Reassigned #' + row.element_id + ' family type');
        } catch (e) {
          sel.value = row.type_id != null ? String(row.type_id) : '';
          setStatus('Type change failed: ' + e.message);
        }
      });
      tdType.appendChild(sel);
    } else {
      tdType.textContent = row.type_name;
    }
    tr.appendChild(tdType);

    const tdQty = document.createElement('td');
    tdQty.textContent = Number(row.quantity).toFixed(1) + ' ' + row.unit;
    tr.appendChild(tdQty);

    const tdCost = document.createElement('td');
    tdCost.textContent = '$' + Number(row.total_cost_usd).toFixed(0);
    tr.appendChild(tdCost);

    tbody.appendChild(tr);
  }
  tbl.appendChild(tbody);
  box.appendChild(tbl);

  // Category subtotals
  if (Array.isArray(sched.category_subtotals) && sched.category_subtotals.length > 0) {
    const subCard = document.createElement('div');
    subCard.className = 'card';
    subCard.style.marginTop = '8px';
    const subH = document.createElement('h4');
    subH.textContent = '5D Cost Subtotals by Category';
    subCard.appendChild(subH);
    const skv = document.createElement('div');
    skv.className = 'kv';
    for (const s of sched.category_subtotals) {
      const k = document.createElement('span');
      k.className = 'k';
      k.textContent = s.category + ' (' + s.count + ')';
      const v = document.createElement('span');
      v.textContent = '$' + Number(s.total_cost_usd).toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
      skv.appendChild(k);
      skv.appendChild(v);
    }
    subCard.appendChild(skv);
    box.appendChild(subCard);
  }
}

function renderFamilies() {
  const box = document.getElementById('tab-families');
  if (!box || box.style.display === 'none') return;
  box.textContent = '';

  const listCard = document.createElement('div');
  listCard.className = 'card';
  const lh = document.createElement('h4');
  lh.textContent = 'Family Type Catalog (' + state.families.length + ')';
  listCard.appendChild(lh);

  for (const fam of state.families) {
    const row = document.createElement('div');
    row.className = 'elem-row' + (fam.id === state.selectedFamilyId ? ' selected' : '');
    const left = document.createElement('span');
    left.textContent = fam.name;
    const right = document.createElement('span');
    right.style.color = 'var(--muted)';
    right.style.fontSize = '11px';
    right.textContent = fam.category + ' · ' + fam.instance_count + ' inst';
    row.appendChild(left);
    row.appendChild(right);
    row.addEventListener('click', () => {
      state.selectedFamilyId = fam.id;
      renderFamilies();
    });
    listCard.appendChild(row);
  }
  box.appendChild(listCard);

  const active = state.families.find(f => f.id === state.selectedFamilyId);
  if (active) {
    const edCard = document.createElement('div');
    edCard.className = 'card';
    const eh = document.createElement('h4');
    eh.textContent = 'Edit Type #' + active.id + ' (' + active.category + ')';
    edCard.appendChild(eh);
    const grid = document.createElement('div');
    grid.className = 'form-grid';

    const mk = (label, id, type, val, full) => {
      const l = document.createElement('label');
      if (full) l.className = 'full';
      l.appendChild(document.createTextNode(label));
      const inp = document.createElement('input');
      inp.type = type;
      inp.id = id;
      if (type === 'number') inp.step = '0.05';
      inp.value = String(val);
      l.appendChild(inp);
      grid.appendChild(l);
    };
    mk('Type Name', 'fam-edit-name', 'text', active.name, true);
    mk('Default L (m)', 'fam-edit-dx', 'number', active.default_dims_m[0].toFixed(2), false);
    mk('Default W (m)', 'fam-edit-dy', 'number', active.default_dims_m[1].toFixed(2), false);
    mk('Default H (m)', 'fam-edit-dz', 'number', active.default_dims_m[2].toFixed(2), false);
    mk('Unit Cost ($/' + active.cost_unit + ')', 'fam-edit-cost', 'number', active.unit_cost_usd.toFixed(2), false);
    mk('Fire Rating', 'fam-edit-fire', 'text', active.fire_rating || '', true);

    const paramPairs = Object.entries(active.parameters || {}).map(([k, v]) => k + '=' + v).join('; ');
    mk('Type Params (k=v; ...)', 'fam-edit-params', 'text', paramPairs, true);

    const applyRow = document.createElement('label');
    applyRow.className = 'toggle-row full';
    const applySpan = document.createElement('span');
    applySpan.textContent = 'Propagate dims to ' + active.instance_count + ' placed instance(s)';
    const applyCb = document.createElement('input');
    applyCb.type = 'checkbox';
    applyCb.id = 'fam-edit-apply';
    applyRow.appendChild(applySpan);
    applyRow.appendChild(applyCb);
    grid.appendChild(applyRow);

    const saveBtn = document.createElement('button');
    saveBtn.type = 'button';
    saveBtn.className = 'primary full';
    saveBtn.textContent = 'Save Family Type';
    saveBtn.addEventListener('click', async () => {
      try {
        const paramsObj = {};
        const rawP = document.getElementById('fam-edit-params').value.trim();
        if (rawP) {
          for (const part of rawP.split(';')) {
            const eq = part.indexOf('=');
            if (eq > 0) {
              const k = part.slice(0, eq).trim();
              const v = part.slice(eq + 1).trim();
              if (k) paramsObj[k] = v;
            }
          }
        }
        const payload = {
          name: document.getElementById('fam-edit-name').value.trim(),
          default_dims_m: [
            parseFiniteInput('fam-edit-dx', 'Default L', 0.01, 500),
            parseFiniteInput('fam-edit-dy', 'Default W', 0.01, 500),
            parseFiniteInput('fam-edit-dz', 'Default H', 0.01, 500),
          ],
          unit_cost_usd: parseFiniteInput('fam-edit-cost', 'Unit Cost', 0, 1000000),
          fire_rating: document.getElementById('fam-edit-fire').value.trim(),
          parameters: paramsObj,
          apply_to_instances: Boolean(document.getElementById('fam-edit-apply').checked),
        };
        await apiJson('/api/studio/families/' + active.id, {
          method: 'PATCH',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(payload),
        });
        await refreshAll();
        setStatus('Updated Family Type #' + active.id + ' (' + payload.name + ')');
      } catch (e) {
        setStatus('Family update failed: ' + e.message);
      }
    });
    grid.appendChild(saveBtn);
    edCard.appendChild(grid);
    box.appendChild(edCard);
  }

  // Create New Family Type Card
  const newCard = document.createElement('div');
  newCard.className = 'card';
  const nh = document.createElement('h4');
  nh.textContent = 'Create New Family Type';
  newCard.appendChild(nh);
  const ng = document.createElement('div');
  ng.className = 'form-grid';

  const catL = document.createElement('label');
  catL.className = 'full';
  catL.appendChild(document.createTextNode('Category'));
  const catSel = document.createElement('select');
  catSel.id = 'fam-new-cat';
  for (const c of ['Wall', 'Floor', 'Roof', 'Door', 'Window', 'Column', 'Beam', 'Pipe', 'Duct']) {
    const o = document.createElement('option');
    o.value = c;
    o.textContent = c;
    catSel.appendChild(o);
  }
  catL.appendChild(catSel);
  ng.appendChild(catL);

  const mkNew = (label, id, type, val, full) => {
    const l = document.createElement('label');
    if (full) l.className = 'full';
    l.appendChild(document.createTextNode(label));
    const inp = document.createElement('input');
    inp.type = type;
    inp.id = id;
    if (type === 'number') inp.step = '0.05';
    inp.value = String(val);
    l.appendChild(inp);
    ng.appendChild(l);
  };
  mkNew('Type Name', 'fam-new-name', 'text', 'Custom Partition 150mm', true);
  mkNew('L (m)', 'fam-new-dx', 'number', '3.0', false);
  mkNew('W (m)', 'fam-new-dy', 'number', '0.15', false);
  mkNew('H (m)', 'fam-new-dz', 'number', '3.0', false);
  mkNew('Unit Cost ($)', 'fam-new-cost', 'number', '210', false);

  const addBtn = document.createElement('button');
  addBtn.type = 'button';
  addBtn.className = 'full';
  addBtn.textContent = 'Add Family Type';
  addBtn.addEventListener('click', async () => {
    try {
      const payload = {
        name: document.getElementById('fam-new-name').value.trim(),
        category: document.getElementById('fam-new-cat').value,
        default_dims_m: [
          parseFiniteInput('fam-new-dx', 'L', 0.01, 500),
          parseFiniteInput('fam-new-dy', 'W', 0.01, 500),
          parseFiniteInput('fam-new-dz', 'H', 0.01, 500),
        ],
        unit_cost_usd: parseFiniteInput('fam-new-cost', 'Unit Cost', 0, 1000000),
        fire_rating: '1HR',
        parameters: {},
      };
      const created = await apiJson('/api/studio/families', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload),
      });
      state.selectedFamilyId = created.id;
      await refreshAll();
      setStatus('Created Family Type #' + created.id + ' (' + created.name + ')');
    } catch (e) {
      setStatus('Create family failed: ' + e.message);
    }
  });
  ng.appendChild(addBtn);
  newCard.appendChild(ng);
  box.appendChild(newCard);

  // Phase 123: Parametric Family Editor (B-rep Solids/Voids, Formulas, Flex & .rfa Export)
  const p123Card = document.createElement('div');
  p123Card.className = 'card';
  p123Card.id = 'p123-family-brep-card';
  const p123H = document.createElement('h4');
  p123H.textContent = 'Parametric Family Editor (B-rep & Formulas)';
  p123Card.appendChild(p123H);

  const p123Grid = document.createElement('div');
  p123Grid.className = 'form-grid';

  state.p123Draft = state.p123Draft || {
    name: 'Parametric Glazed Door',
    width: '1.20',
    height: '2.20',
    depth: '0.12',
    flexWidth: '1.80',
  };

  const mkP123 = (label, id, type, draftKey, full) => {
    const l = document.createElement('label');
    if (full) l.className = 'full';
    l.appendChild(document.createTextNode(label));
    const inp = document.createElement('input');
    inp.type = type;
    inp.id = id;
    if (type === 'number') inp.step = '0.05';
    inp.value = String(state.p123Draft[draftKey]);
    inp.addEventListener('input', () => {
      state.p123Draft[draftKey] = inp.value;
    });
    l.appendChild(inp);
    p123Grid.appendChild(l);
    return inp;
  };

  const p123Name = mkP123('Family Name', 'p123-name', 'text', 'name', true);
  const p123W = mkP123('Width (m)', 'p123-width', 'number', 'width', false);
  const p123Hgt = mkP123('Height (m)', 'p123-height', 'number', 'height', false);
  const p123D = mkP123('Depth (m)', 'p123-depth', 'number', 'depth', false);
  const p123FlexW = mkP123('Flex Width (m)', 'p123-flex-width', 'number', 'flexWidth', false);

  const p123Status = document.createElement('div');
  p123Status.id = 'p123-status';
  p123Status.className = 'muted full';
  p123Status.setAttribute('role', 'status');
  p123Status.setAttribute('aria-live', 'polite');
  if (state.p123LastMsg) {
    p123Status.textContent = state.p123LastMsg;
    p123Status.className = state.p123LastErr ? 'p123-err full' : 'muted full';
    p123Status.setAttribute('role', state.p123LastErr ? 'alert' : 'status');
    p123Status.setAttribute('aria-live', state.p123LastErr ? 'assertive' : 'polite');
  }

  const setP123Status = (msg, isErr) => {
    const text = String(msg || '').slice(0, 240);
    state.p123LastMsg = text;
    state.p123LastErr = !!isErr;
    const target = document.getElementById('p123-status') || p123Status;
    target.textContent = text;
    target.className = isErr ? 'p123-err full' : 'muted full';
    target.setAttribute('role', isErr ? 'alert' : 'status');
    target.setAttribute('aria-live', isErr ? 'assertive' : 'polite');
  };

  const parsePositiveFinite = (raw, label) => {
    const v = Number(String(raw || '').trim());
    if (!Number.isFinite(v) || v <= 0) {
      throw new Error(label + ' must be a positive number');
    }
    return v;
  };

  const authorBtn = document.createElement('button');
  authorBtn.type = 'button';
  authorBtn.id = 'p123-author-btn';
  authorBtn.textContent = 'Author B-rep Family';
  authorBtn.addEventListener('click', async () => {
    try {
      const famName = p123Name.value.trim();
      if (!famName) throw new Error('Family Name must not be empty');
      const wVal = parsePositiveFinite(p123W.value, 'Width');
      const hVal = parsePositiveFinite(p123Hgt.value, 'Height');
      const dVal = parsePositiveFinite(p123D.value, 'Depth');
      const payload = {
        name: famName,
        category: 'Door',
        parameters: { Width: wVal, Height: hVal, Depth: dVal, FrameThick: 0.08 },
        formulas: [
          { parameter_name: 'ClearWidth', expression: 'Width - 2 * FrameThick', unit_label: 'm' },
          { parameter_name: 'ClearHeight', expression: 'Height - 2 * FrameThick', unit_label: 'm' },
          { parameter_name: 'Area', expression: 'Width * Height', unit_label: 'm2' },
        ],
        constraints: [
          { name: 'Width Range', kind: 'min_max_bound', parameter_name: 'Width', min_value: 0.6, max_value: 3.6 },
        ],
        forms: [
          { id: 'frame-solid', kind: 'extrusion', is_void: false, width_param: 'Width', depth_param: 'Depth', height_param: 'Height', origin_m: [0, 0, 0] },
          { id: 'glazing-void', kind: 'extrusion', is_void: true, width_param: 'ClearWidth', depth_param: 'Depth', height_param: 'ClearHeight', origin_m: [0.08, 0, 0.08] },
        ],
      };
      const res = await apiJson('/api/studio/families/parametric', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload),
      });
      state.p123FamilyId = res.id;
      state.p123LastFlexedType = 'Default';
      const b = res.brep_summary || {};
      setP123Status(
        'Authored #' + res.id + ' (' + (b.triangle_count || 0) + ' tris, net ' + (b.net_solid_volume_m3 || 0).toFixed(3) + ' m3, ' + (b.ifc_representation_type || 'SweptSolid') + ')',
        false
      );
    } catch (e) {
      setP123Status('Author failed: ' + (e.message || e), true);
    }
  });

  const flexBtn = document.createElement('button');
  flexBtn.type = 'button';
  flexBtn.id = 'p123-flex-btn';
  flexBtn.textContent = 'Flex Type';
  flexBtn.addEventListener('click', async () => {
    if (!state.p123FamilyId) {
      setP123Status('Author a parametric family first.', true);
      return;
    }
    try {
      const fw = parsePositiveFinite(p123FlexW.value, 'Flex Width');
      const res = await apiJson('/api/studio/families/parametric/' + state.p123FamilyId + '/flex', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          dry_run: false,
          propagate_to_instances: true,
          types: [{ name: 'Flexed Type', overrides: { Width: fw } }],
        }),
      });
      state.p123LastFlexedType = 'Flexed Type';
      const r0 = (res.results && res.results[0]) || {};
      const cw = r0.evaluated_parameters && typeof r0.evaluated_parameters.ClearWidth === 'number' ? r0.evaluated_parameters.ClearWidth.toFixed(2) : '-';
      await refreshAll();
      setP123Status('Flexed #' + state.p123FamilyId + ': ClearWidth=' + cw + 'm, propagated ' + (res.propagated_instance_ids || []).length + ' inst', false);
    } catch (e) {
      setP123Status('Flex failed: ' + (e.message || e), true);
    }
  });

  const placeBtn = document.createElement('button');
  placeBtn.type = 'button';
  placeBtn.id = 'p123-place-btn';
  placeBtn.textContent = 'Place in 3D';
  placeBtn.addEventListener('click', async () => {
    if (!state.p123FamilyId) {
      setP123Status('Author a parametric family first.', true);
      return;
    }
    try {
      const res = await apiJson('/api/studio/families/parametric/' + state.p123FamilyId + '/place', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          type_name: state.p123LastFlexedType || 'Default',
          origin_m: [2.0, 2.0, 0.0],
          yaw_deg: 0.0,
          mark: 'PF-' + state.p123FamilyId,
          level_name: 'Level 1',
        }),
      });
      await refreshAll();
      setP123Status('Placed Element #' + res.element_id + ' (' + res.mark + ')', false);
    } catch (e) {
      setP123Status('Place failed: ' + (e.message || e), true);
    }
  });

  const rfaBtn = document.createElement('button');
  rfaBtn.type = 'button';
  rfaBtn.id = 'p123-rfa-btn';
  rfaBtn.textContent = 'Download .rfa';
  rfaBtn.addEventListener('click', async () => {
    if (!state.p123FamilyId) {
      setP123Status('Author a parametric family first.', true);
      return;
    }
    try {
      const resp = await fetch('/api/studio/families/parametric/' + state.p123FamilyId + '/rfa', { headers: authHeaders() });
      if (resp.status === 401) {
        openAuthModal();
        throw new Error('Authentication required (HTTP 401)');
      }
      if (!resp.ok) throw new Error('HTTP ' + resp.status);
      const cd = resp.headers.get('Content-Disposition') || '';
      const fnMatch = cd.match(/filename="([^"]+)"/);
      const dlName = (fnMatch && fnMatch[1]) || ('parametric_family_' + state.p123FamilyId + '.rfa');
      const blob = await resp.blob();
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = dlName;
      document.body.appendChild(a);
      a.click();
      a.remove();
      URL.revokeObjectURL(url);
      setP123Status('Downloaded ' + dlName + ' (' + blob.size + ' B)', false);
    } catch (e) {
      setP123Status('RFA export failed: ' + (e.message || e), true);
    }
  });

  p123Grid.appendChild(authorBtn);
  p123Grid.appendChild(flexBtn);
  p123Grid.appendChild(placeBtn);
  p123Grid.appendChild(rfaBtn);
  p123Grid.appendChild(p123Status);
  p123Card.appendChild(p123Grid);
  box.appendChild(p123Card);
}

function renderAnalytics() {
  const box = document.getElementById('tab-analytics');
  box.textContent = '';

  const auditCard = document.createElement('div');
  auditCard.className = 'card';
  auditCard.id = 'model-health-card';
  const ah = document.createElement('h4');
  ah.textContent = 'Model Health Audit (Revit QA)';
  auditCard.appendChild(ah);

  const auditBtn = document.createElement('button');
  auditBtn.id = 'btn-run-model-audit';
  auditBtn.type = 'button';
  auditBtn.className = 'primary full';
  auditBtn.textContent = state.modelAudit ? 'Re-Run Model Health Audit' : 'Run Model Health Audit';
  auditBtn.addEventListener('click', runModelHealthAudit);
  auditCard.appendChild(auditBtn);

  if (state.modelAudit) {
    const ma = state.modelAudit;
    const akv = document.createElement('div');
    akv.className = 'kv';
    akv.style.marginTop = '8px';
    const stats = ma.statistics || {};
    const auditRows = [
      ['Health Score', String(ma.health_score) + ' / 100'],
      ['Total / Placed', String(stats.total_elements ?? 0) + ' / ' + String(stats.placed_elements ?? 0)],
      ['Levels / Grids', String(stats.levels ?? 0) + ' / ' + String(stats.grids ?? 0)],
      ['Views (Unplaced)', String(stats.views ?? 0) + ' (' + String(stats.unplaced_views ?? 0) + ')'],
      ['Sheets / Findings', String(stats.sheets ?? 0) + ' / ' + String(Array.isArray(ma.findings) ? ma.findings.length : 0)],
    ];
    for (const [k, v] of auditRows) {
      const ks = document.createElement('span');
      ks.className = 'k';
      ks.textContent = k;
      const vs = document.createElement('span');
      vs.textContent = v;
      akv.appendChild(ks);
      akv.appendChild(vs);
    }
    auditCard.appendChild(akv);

    if (Array.isArray(ma.findings) && ma.findings.length > 0) {
      const list = document.createElement('div');
      list.style.marginTop = '8px';
      list.style.display = 'flex';
      list.style.flexDirection = 'column';
      list.style.gap = '4px';
      for (const f of ma.findings.slice(0, 12)) {
        const item = document.createElement('div');
        item.style.fontSize = '11px';
        item.style.color = 'var(--muted)';
        const sev = String(f.severity || 'INFO').toUpperCase();
        const chk = String(f.check || 'audit_finding');
        const cnt = Number.isFinite(Number(f.count)) ? (' (' + f.count + ')') : '';
        const ids = Array.isArray(f.example_ids) && f.example_ids.length > 0
          ? ' [#' + f.example_ids.slice(0, 5).join(', #') + (f.more_count > 0 ? ' +' + f.more_count + ' more' : '') + ']'
          : '';
        const fix = f.suggested_fix ? (' — ' + f.suggested_fix) : '';
        item.textContent = '[' + sev + '] ' + chk + cnt + ids + fix;
        list.appendChild(item);
      }
      auditCard.appendChild(list);
    }
  }
  box.appendChild(auditCard);

  const a = state.analytics;
  if (!a) return;
  const sections = [
    ['4D CPM & 5D QTO', [
      ['Critical Duration', a.schedule_duration_days + ' days'],
      ['Critical Tasks', a.critical_task_count],
      ['QTO Total Cost', a.qto_total_cost_summary],
    ]],
    ['Scan-to-BIM Point Cloud', [
      ['Total Samples', a.scan_total_points],
      ['Occupied Voxels', a.scan_occupied_voxels],
      ['Out of Tolerance', a.scan_out_of_tolerance_points],
      ['Status', a.scan_all_within_tolerance ? 'PASS' : 'DEVIATION FLAGGED'],
    ]],
    ['Fabrication Spools & Cut Lists', [
      ['Spools / Pieces', a.fabrication_spool_count + ' spools / ' + a.fabrication_piece_count + ' pcs'],
      ['Total Length', a.fabrication_total_length_m.toFixed(2) + ' m'],
      ['Total Mass', a.fabrication_total_mass_kg.toFixed(1) + ' kg'],
      ['Shop / Field Welds', a.fabrication_shop_welds + ' / ' + a.fabrication_field_welds],
    ]],
    ['Phased Renovation Delta', [
      ['Target Phase', a.renovation_phase_name],
      ['Existing / New / Demo', a.renovation_existing + ' / ' + a.renovation_new + ' / ' + a.renovation_demolished],
      ['Net Volume Delta', a.renovation_net_volume_m3.toFixed(2) + ' m³'],
    ]],
    ['Coordination View', [
      ['Checked Elements', a.coordination_checked_elements],
      ['Detected Clashes', a.coordination_clash_count],
      ['Status', a.coordination_clash_free ? 'CLASH-FREE' : 'CLASHES DETECTED'],
    ]],
  ];
  for (const [title, rows] of sections) {
    const card = document.createElement('div');
    card.className = 'card';
    const h = document.createElement('h4');
    h.textContent = title;
    card.appendChild(h);
    const kv = document.createElement('div');
    kv.className = 'kv';
    for (const [k, v] of rows) {
      const ks = document.createElement('span');
      ks.className = 'k';
      ks.textContent = k;
      const vs = document.createElement('span');
      vs.textContent = String(v);
      kv.appendChild(ks);
      kv.appendChild(vs);
    }
    card.appendChild(kv);
    box.appendChild(card);
  }
}

function renderCloud() {
  const box = document.getElementById('tab-cloud');
  box.textContent = '';
  const c = state.cloud;
  if (!c) return;
  const card = document.createElement('div');
  card.className = 'card';
  const h = document.createElement('h4');
  h.textContent = 'Cloud Workshare: ' + c.project_id;
  card.appendChild(h);
  const kv = document.createElement('div');
  kv.className = 'kv';
  const rows = [
    ['Central Revision', '#' + c.revision],
    ['Worksets', c.workset_count],
    ['Open BCF Issues', c.open_issue_count],
    ['Active Presence', c.active_presence_count],
    ['Artifacts Stored', c.artifact_count],
  ];
  for (const [k, v] of rows) {
    const ks = document.createElement('span');
    ks.className = 'k';
    ks.textContent = k;
    const vs = document.createElement('span');
    vs.textContent = String(v);
    kv.appendChild(ks);
    kv.appendChild(vs);
  }
  card.appendChild(kv);
  box.appendChild(card);

  if (state.collab) {
    const presCard = document.createElement('div');
    presCard.className = 'card';
    const ph = document.createElement('h4');
    ph.textContent = 'Live Collaborators (' + state.collab.presence.length + ')';
    presCard.appendChild(ph);
    if (state.collab.presence.length === 0) {
      const none = document.createElement('div');
      none.style.color = 'var(--muted)';
      none.textContent = 'No active collaborators yet.';
      presCard.appendChild(none);
    } else {
      for (const p of state.collab.presence) {
        const line = document.createElement('div');
        line.style.marginBottom = '4px';
        const sw = document.createElement('span');
        sw.className = 'swatch';
        sw.style.background = p.color_hex;
        line.appendChild(sw);
        const desc = p.user + ' · ' + (p.active_workset || 'General') +
          (p.selected_element_id ? ' · #' + p.selected_element_id : '');
        line.appendChild(document.createTextNode(desc));
        presCard.appendChild(line);
      }
    }
    box.appendChild(presCard);

    const lockCard = document.createElement('div');
    lockCard.className = 'card';
    const lh = document.createElement('h4');
    lh.textContent = 'Workset Locks';
    lockCard.appendChild(lh);
    for (const l of state.collab.workset_locks) {
      const line = document.createElement('div');
      line.style.marginBottom = '4px';
      const sw = document.createElement('span');
      sw.className = 'swatch';
      sw.style.background = l.color_hex || '#475569';
      line.appendChild(sw);
      line.appendChild(document.createTextNode(l.workset + ': ' + (l.owner ? 'Locked by ' + l.owner : 'Unlocked')));
      lockCard.appendChild(line);
    }
    box.appendChild(lockCard);
  }

  // Phase 4: 3D BCF Coordination Pins List
  const pinCard = document.createElement('div');
  pinCard.className = 'card';
  const bph = document.createElement('h4');
  bph.textContent = '3D BCF Clash & Coordination Pins (' + state.bcfPins.length + ')';
  pinCard.appendChild(bph);
  if (state.bcfPins.length === 0) {
    const empty = document.createElement('div');
    empty.style.color = 'var(--muted)';
    empty.textContent = 'No BCF pins yet. Click "Pin BCF" in the 3D toolbar to drop a pin.';
    pinCard.appendChild(empty);
  } else {
    for (const pin of state.bcfPins) {
      const row = document.createElement('div');
      row.style.borderTop = '1px solid var(--border)';
      row.style.padding = '6px 0';
      const head = document.createElement('div');
      head.style.display = 'flex';
      head.style.justifyContent = 'space-between';
      head.style.alignItems = 'center';
      head.style.gap = '6px';
      const titleSpan = document.createElement('span');
      const sw = document.createElement('span');
      sw.className = 'swatch';
      sw.style.background = pinColorHex(pin);
      titleSpan.appendChild(sw);
      titleSpan.appendChild(document.createTextNode(pin.title));
      head.appendChild(titleSpan);
      const stBadge = document.createElement('span');
      stBadge.className = 'badge';
      stBadge.textContent = String(pin.status).toUpperCase();
      head.appendChild(stBadge);
      row.appendChild(head);

      const meta = document.createElement('div');
      meta.style.color = 'var(--muted)';
      meta.style.fontSize = '11px';
      meta.style.margin = '2px 0 4px';
      const pCoords = pin.pin_m ? pin.pin_m.map(v => Number(v).toFixed(2)).join(', ') : '0, 0, 0';
      meta.textContent = pin.kind + ' · ' + pin.priority + ' · (' + pCoords + ') m';
      row.appendChild(meta);

      const actions = document.createElement('div');
      actions.style.display = 'flex';
      actions.style.gap = '6px';
      const focusBtn = document.createElement('button');
      focusBtn.type = 'button';
      focusBtn.textContent = 'Focus 3D';
      focusBtn.addEventListener('click', () => focusBcfPin(pin));
      actions.appendChild(focusBtn);

      const nextStatus = (pin.status === 'resolved' || pin.status === 'closed') ? 'open' : 'resolved';
      const toggleBtn = document.createElement('button');
      toggleBtn.type = 'button';
      toggleBtn.textContent = nextStatus === 'resolved' ? 'Resolve' : 'Reopen';
      toggleBtn.addEventListener('click', () => transitionBcfPin(pin.id, nextStatus));
      actions.appendChild(toggleBtn);

      row.appendChild(actions);
      pinCard.appendChild(row);
    }
  }
  box.appendChild(pinCard);
}

async function loadSheetPreview() {
  const box = document.getElementById('tab-sheet');
  box.textContent = 'Rendering 2D SVG 1.1 sheet...';
  try {
    const res = await fetch('/api/studio/export/svg', { headers: authHeaders() });
    if (res.status === 401) {
      openAuthModal();
      box.textContent = 'Unauthorized — enter Bearer JWT or API key.';
      return;
    }
    if (!res.ok) throw new Error(await res.text());
    const svg = await res.text();
    const wrap = document.createElement('div');
    wrap.className = 'svg-frame';
    const img = document.createElement('img');
    img.alt = '2D Architectural Sheet (SVG 1.1)';
    img.style.width = '100%';
    img.style.display = 'block';
    img.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(svg);
    wrap.appendChild(img);
    box.textContent = '';
    box.appendChild(wrap);
  } catch (e) {
    box.textContent = 'Sheet preview error: ' + e.message;
  }
}

function switchTab(name) {
  for (const btn of document.querySelectorAll('.tabs button')) {
    const active = btn.dataset.tab === name;
    btn.classList.toggle('active', active);
    btn.setAttribute('aria-selected', active ? 'true' : 'false');
  }
  for (const id of ['props', 'schedules', 'families', 'clashes', 'analytics', 'sheet', 'cloud', 'mcp']) {
    const panel = document.getElementById('tab-' + id);
    if (panel) panel.style.display = id === name ? 'block' : 'none';
  }
  if (name === 'sheet') loadSheetPreview();
  if (name === 'schedules') renderSchedules();
  if (name === 'families') renderFamilies();
  if (name === 'clashes') renderClashes(true);
  if (name === 'mcp') renderMcpTab();
}

async function probeMcpTools() {
  try {
    setStatus('Probing live MCP 2025-03-26 endpoint...');
    const resp = await fetch('/api/studio/mcp', {
      method: 'POST',
      headers: Object.assign({ 'Content-Type': 'application/json' }, authHeaders()),
      body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list', params: {} }),
    });
    if (resp.status === 401) {
      openAuthModal();
      setStatus('MCP probe unauthorized — enter Bearer JWT or API key');
      return;
    }
    if (!resp.ok) {
      throw new Error('HTTP ' + resp.status);
    }
    const data = await resp.json();
    if (data && data.error) {
      throw new Error((data.error.code || 'RPC') + ': ' + (data.error.message || 'unknown error'));
    }
    const tools = data && data.result && Array.isArray(data.result.tools) ? data.result.tools : [];
    state.mcpTools = tools;
    setStatus('MCP live: ' + tools.length + ' BIM tools ready');
    renderMcpTab();
  } catch (err) {
    setStatus('MCP probe failed: ' + (err && err.message ? err.message : String(err)));
  }
}

function renderMcpTab() {
  const box = document.getElementById('tab-mcp');
  if (!box || box.style.display === 'none') return;
  box.textContent = '';

  const hdr = document.createElement('div');
  hdr.className = 'card';
  const title = document.createElement('h4');
  title.textContent = 'AI-Agent MCP Server (2025-03-26)';
  hdr.appendChild(title);

  const info = document.createElement('p');
  info.className = 'muted';
  info.textContent = 'Streamable HTTP: POST ' + window.location.origin + '/api/studio/mcp · Stdio/CLI: revcraft-studio-mcp serve-stdio';
  hdr.appendChild(info);

  const actions = document.createElement('div');
  actions.className = 'row';
  const btnProbe = document.createElement('button');
  btnProbe.type = 'button';
  btnProbe.textContent = 'Probe Live MCP Tools';
  btnProbe.addEventListener('click', () => probeMcpTools());
  actions.appendChild(btnProbe);

  const btnCopy = document.createElement('button');
  btnCopy.type = 'button';
  btnCopy.textContent = 'Copy MCP Config';
  const cfgSnippet = JSON.stringify({
    mcpServers: {
      'revcraft-studio': {
        url: window.location.origin + '/api/studio/mcp',
        headers: { Authorization: 'Bearer ${REVCRAFT_STUDIO_TOKEN}' },
      },
    },
  }, null, 2);
  btnCopy.addEventListener('click', () => {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(cfgSnippet).then(
        () => setStatus('Copied MCP config snippet (uses REVCRAFT_STUDIO_TOKEN env placeholder)'),
        () => setStatus('Clipboard write unavailable — select and copy the JSON snippet below'),
      );
    } else {
      setStatus('Clipboard API unavailable in this context — select and copy the JSON snippet below');
    }
  });
  actions.appendChild(btnCopy);
  hdr.appendChild(actions);

  const pre = document.createElement('pre');
  pre.className = 'muted';
  pre.style.whiteSpace = 'pre-wrap';
  pre.style.fontSize = '11px';
  pre.textContent = cfgSnippet;
  hdr.appendChild(pre);
  box.appendChild(hdr);

  const toolsCard = document.createElement('div');
  toolsCard.className = 'card';
  const toolsTitle = document.createElement('h4');
  const toolCount = Array.isArray(state.mcpTools) ? state.mcpTools.length : 17;
  toolsTitle.textContent = 'Live BIM MCP Tools (' + toolCount + ')';
  toolsCard.appendChild(toolsTitle);
  if (Array.isArray(state.mcpTools) && state.mcpTools.length > 0) {
    for (const t of state.mcpTools) {
      const row = document.createElement('div');
      row.className = 'kv';
      const k = document.createElement('span');
      k.textContent = t.name;
      const v = document.createElement('span');
      v.className = 'muted';
      const ro = t.annotations && t.annotations.readOnlyHint ? 'RO' : (t.annotations && t.annotations.destructiveHint ? 'DEL' : 'EDIT');
      v.textContent = ro;
      row.appendChild(k);
      row.appendChild(v);
      toolsCard.appendChild(row);
    }
  } else {
    const hint = document.createElement('p');
    hint.className = 'muted';
    hint.textContent = 'Click "Probe Live MCP Tools" to inspect schemas and behavioral annotations from /api/studio/mcp.';
    toolsCard.appendChild(hint);
  }
  box.appendChild(toolsCard);

  const logCard = document.createElement('div');
  logCard.className = 'card';
  const logTitle = document.createElement('h4');
  logTitle.textContent = 'Live AI Agent Activity (' + state.mcpActivity.length + ')';
  logCard.appendChild(logTitle);
  if (state.mcpActivity.length === 0) {
    const empty = document.createElement('p');
    empty.className = 'muted';
    empty.textContent = 'No AI agent mutations recorded in this session yet.';
    logCard.appendChild(empty);
  } else {
    for (const entry of state.mcpActivity) {
      const row = document.createElement('div');
      row.className = 'muted';
      row.style.fontSize = '11px';
      row.style.marginBottom = '4px';
      const ts = entry.timestamp_s ? new Date(entry.timestamp_s * 1000).toLocaleTimeString() : '';
      row.textContent = (ts ? '[' + ts + '] ' : '') + '[' + entry.actor + '] ' + entry.detail;
      logCard.appendChild(row);
    }
  }
  box.appendChild(logCard);
}

function parseFiniteInput(id, label, min, max, unit = ' m') {
  const raw = document.getElementById(id).value.trim();
  if (raw === '') throw new Error(label + ' is required');
  const val = Number(raw);
  if (!Number.isFinite(val) || val < min || val > max) {
    throw new Error(label + ' must be between ' + min + ' and ' + max + unit);
  }
  return val;
}

function readSectionBoxFromInputs() {
  const min_m = [
    parseFiniteInput('sb-min-x', 'Min X', -10000, 10000),
    parseFiniteInput('sb-min-y', 'Min Y', -10000, 10000),
    parseFiniteInput('sb-min-z', 'Min Z', -10000, 10000),
  ];
  const max_m = [
    parseFiniteInput('sb-max-x', 'Max X', -10000, 10000),
    parseFiniteInput('sb-max-y', 'Max Y', -10000, 10000),
    parseFiniteInput('sb-max-z', 'Max Z', -10000, 10000),
  ];
  if (min_m[0] >= max_m[0] || min_m[1] >= max_m[1] || min_m[2] >= max_m[2]) {
    throw new Error('Section box Min must be strictly less than Max on every axis');
  }
  return { enabled: Boolean(document.getElementById('sb-enabled').checked), min_m, max_m };
}

function previewSectionBoxLocal() {
  try {
    state.sectionBox = readSectionBoxFromInputs();
    syncSectionBoxInputs();
    render3d();
  } catch (_e) {
    // Wait for valid user input
  }
}

async function toggleSectionBoxToolbar() {
  const prev = {
    ...state.sectionBox,
    min_m: Array.isArray(state.sectionBox.min_m) ? [...state.sectionBox.min_m] : state.sectionBox.min_m,
    max_m: Array.isArray(state.sectionBox.max_m) ? [...state.sectionBox.max_m] : state.sectionBox.max_m,
  };
  state.sectionBox = { ...state.sectionBox, enabled: !state.sectionBox.enabled };
  syncSectionBoxInputs();
  render3d();
  if (state.token) {
    const ok = await syncSectionBox();
    if (!ok) {
      state.sectionBox = prev;
      syncSectionBoxInputs();
      render3d();
    }
  } else {
    setStatus('3D Section Box ' + (state.sectionBox.enabled ? 'Enabled' : 'Disabled'));
  }
}

async function syncSectionBox() {
  try {
    const sb = readSectionBoxFromInputs();
    state.sectionBox = await apiJson('/api/studio/section-box', {
      method: 'PUT',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(sb),
    });
    syncSectionBoxInputs();
    render3d();
    setStatus('Synced 3D Section Box (' + (state.sectionBox.enabled ? 'Enabled' : 'Disabled') + ')');
    return true;
  } catch (e) {
    setStatus('Section Box error: ' + e.message);
    return false;
  }
}

async function resetSectionBox() {
  state.sectionBox = { enabled: false, min_m: [-1, -1, -1], max_m: [12, 10, 5] };
  syncSectionBoxInputs();
  render3d();
  if (state.token) {
    await syncSectionBox();
  }
}

async function addElement() {
  try {
    setFormError('');
    const payload = {
      category: document.getElementById('add-cat').value,
      x_m: parseFiniteInput('add-x', 'X', -10000, 10000),
      y_m: parseFiniteInput('add-y', 'Y', -10000, 10000),
      z_m: parseFiniteInput('add-z', 'Base Z', -10000, 10000),
      length_x_m: parseFiniteInput('add-dx', 'Len X', 0.01, 500),
      width_y_m: parseFiniteInput('add-dy', 'Wid Y', 0.01, 500),
      height_z_m: parseFiniteInput('add-dz', 'Hgt Z', 0.01, 500),
      yaw_deg: document.getElementById('add-yaw') ? parseFiniteInput('add-yaw', 'Yaw', -360, 360) : 0,
      slope_deg: document.getElementById('add-slope') ? parseFiniteInput('add-slope', 'Slope', -60, 60) : 0,
      arc_sagitta_m: document.getElementById('add-arc') ? parseFiniteInput('add-arc', 'Arc Sagitta', -25, 25) : 0,
      cantilever_m: document.getElementById('add-cantilever') ? parseFiniteInput('add-cantilever', 'Cantilever', 0, 25) : 0,
      material_name: parseMaterialInput('add-material'),
    };
    const lvlSel = document.getElementById('add-level-id');
    if (lvlSel && lvlSel.value) {
      const parsedLvl = Number(lvlSel.value);
      if (Number.isInteger(parsedLvl) && parsedLvl > 0) {
        payload.level_id = parsedLvl;
      }
    }
    const created = await apiJson('/api/studio/elements', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    state.selectedId = created.id;
    await refreshAll();
    setStatus('Placed ' + created.category + ' #' + created.id);
  } catch (e) {
    setFormError(e.message);
    setStatus('Place failed: ' + e.message);
  }
}

async function syncToCloud() {
  try {
    setStatus('Serializing .rvt & syncing to Cloud Workshare...');
    const res = await apiJson('/api/studio/cloud/sync', { method: 'POST' });
    await refreshAll();
    setStatus(
      'Synced Rev #' + res.revision + ' · .rvt ' + res.rvt_bytes + ' B · SHA256 ' +
      res.rvt_sha256.slice(0, 12) + ' · ' + res.clash_count + ' clashes'
    );
  } catch (e) {
    setStatus('Sync failed: ' + e.message);
  }
}

async function importBimFile(file) {
  if (!file) return;
  const lower = (file.name || '').toLowerCase();
  const fmt = lower.endsWith('.ifc') ? 'ifc' : (lower.endsWith('.rvt') ? 'rvt' : null);
  if (!fmt) {
    setStatus('Import failed: please select a .ifc or .rvt file');
    return;
  }
  const MAX_STREAM_BYTES = 256 * 1024 * 1024;
  const CHUNK_SIZE = 16 * 1024 * 1024;
  if (file.size > MAX_STREAM_BYTES) {
    setStatus('Import failed: file exceeds 256 MiB streaming limit');
    return;
  }
  const modeSel = document.getElementById('import-mode');
  const mode = modeSel && modeSel.value === 'replace' ? 'replace' : 'merge';
  let activeStreamSid = null;
  try {
    if (file.size > CHUNK_SIZE) {
      setStatus('Initializing 256 MiB chunked stream for ' + file.name + '...');
      const initRes = await fetch('/api/studio/import/stream/init', {
        method: 'POST',
        headers: { ...authHeaders(), 'Content-Type': 'application/json' },
        body: JSON.stringify({ format: fmt, mode, filename: file.name, expected_bytes: file.size }),
      });
      if (initRes.status === 401) { openAuthModal(); return; }
      if (!initRes.ok) throw new Error(await initRes.text());
      const sess = await initRes.json();
      const sid = sess.session_id;
      activeStreamSid = sid;
      let chunkIdx = 0;
      for (let offset = 0; offset < file.size; offset += CHUNK_SIZE) {
        const slice = file.slice(offset, Math.min(file.size, offset + CHUNK_SIZE));
        const buf = await slice.arrayBuffer();
        const pct = Math.round((Math.min(file.size, offset + CHUNK_SIZE) / file.size) * 100);
        setStatus('Streaming ' + file.name + ' chunk ' + (chunkIdx + 1) + ' (' + pct + '%)...');
        const putRes = await fetch('/api/studio/import/stream/' + encodeURIComponent(sid) + '/chunk?index=' + chunkIdx, {
          method: 'PUT',
          headers: { ...authHeaders(), 'Content-Type': 'application/octet-stream' },
          body: buf,
        });
        if (putRes.status === 401) { activeStreamSid = null; openAuthModal(); return; }
        if (!putRes.ok) {
          throw new Error(await putRes.text());
        }
        chunkIdx += 1;
      }
      setStatus('Committing streamed import ' + file.name + '...');
      activeStreamSid = null;
      const commitRes = await fetch('/api/studio/import/stream/' + encodeURIComponent(sid) + '/commit', {
        method: 'POST',
        headers: { ...authHeaders(), 'Content-Type': 'application/json' },
        body: JSON.stringify({}),
      });
      if (commitRes.status === 401) { openAuthModal(); return; }
      if (!commitRes.ok) throw new Error(await commitRes.text());
      const cdata = await commitRes.json();
      const data = cdata.import;
      await refreshAll();
      setStatus(
        'Stream-imported ' + data.imported_count + ' elements from ' + data.filename +
        ' (' + data.schema + ', ' + cdata.chunk_count + ' chunks, sha256=' + (cdata.sha256 || '').slice(0, 12) + ')'
      );
      return;
    }
    setStatus('Importing ' + file.name + ' (' + mode + ')...');
    const buf = await file.arrayBuffer();
    const qs = '?mode=' + encodeURIComponent(mode) + '&filename=' + encodeURIComponent(file.name);
    const res = await fetch('/api/studio/import/' + fmt + qs, {
      method: 'POST',
      headers: { ...authHeaders(), 'Content-Type': 'application/octet-stream' },
      body: buf,
    });
    if (res.status === 401) {
      openAuthModal();
      return;
    }
    if (!res.ok) throw new Error(await res.text());
    const data = await res.json();
    await refreshAll();
    setStatus(
      'Imported ' + data.imported_count + ' elements from ' + data.filename +
      ' (' + data.schema + ', ' + data.mode + '; ' + data.skipped_count + ' notes)'
    );
  } catch (e) {
    if (activeStreamSid) {
      await fetch('/api/studio/import/stream/' + encodeURIComponent(activeStreamSid), {
        method: 'DELETE',
        headers: authHeaders(),
      }).catch(() => {});
    }
    setStatus('Import failed: ' + (e && e.message ? e.message : String(e)));
  }
}

function setP118Status(msg, isErr) {
  const st = document.getElementById('p118-form-status');
  const er = document.getElementById('p118-form-err');
  if (st) st.textContent = isErr ? '' : (msg || '');
  if (er) er.textContent = isErr ? (msg || '') : '';
}

function renderP118AuditResults(title, lines) {
  const host = document.getElementById('p118-audit-results');
  if (!host) return;
  host.textContent = '';
  const heading = document.createElement('div');
  heading.className = 'p117-list-row';
  const strong = document.createElement('strong');
  strong.textContent = title;
  heading.appendChild(strong);
  host.appendChild(heading);
  for (const line of lines) {
    const row = document.createElement('div');
    row.className = 'p117-list-row';
    const span = document.createElement('span');
    span.textContent = line;
    row.appendChild(span);
    host.appendChild(row);
  }
}

async function refreshP118Streams() {
  const host = document.getElementById('p118-stream-list');
  if (!host) return;
  try {
    const res = await fetch('/api/studio/import/stream/sessions', { headers: authHeaders() });
    if (res.status === 401) { openAuthModal(); return; }
    if (!res.ok) throw new Error(await res.text());
    const data = await res.json();
    host.textContent = '';
    const sessions = Array.isArray(data.sessions) ? data.sessions : [];
    if (sessions.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'muted';
      empty.textContent = 'No active streaming import sessions (limit: 256 MiB assembled / 16 MiB chunks).';
      host.appendChild(empty);
      return;
    }
    for (const s of sessions) {
      const row = document.createElement('div');
      row.className = 'p117-list-row';
      const txt = document.createElement('span');
      txt.textContent = s.session_id + ' | ' + s.filename + ' (' + s.format + '/' + s.mode + ') | ' + s.received_bytes + ' B across ' + s.chunk_count + ' chunk(s)';
      row.appendChild(txt);
      host.appendChild(row);
    }
  } catch (e) {
    setP118Status('Failed to load streaming sessions: ' + e.message, true);
  }
}

async function runP118RoundtripAudit() {
  const fmtEl = document.getElementById('p118-audit-format');
  const format = fmtEl ? fmtEl.value : 'both';
  setP118Status('Running bidirectional round-trip fidelity audit (' + format + ')...', false);
  try {
    const res = await fetch('/api/studio/interop/roundtrip-audit', {
      method: 'POST',
      headers: { ...authHeaders(), 'Content-Type': 'application/json' },
      body: JSON.stringify({ format }),
    });
    if (res.status === 401) { openAuthModal(); return; }
    if (!res.ok) throw new Error(await res.text());
    const d = await res.json();
    const lines = [];
    if (d.rvt) {
      const r = d.rvt;
      lines.push(
        'RVT (' + r.schema + '): score=' + r.fidelity_score_pct + '% | lossless=' + r.lossless +
        ' | elems=' + r.roundtripped_element_count + '/' + r.source_element_count +
        ' | bbox_drift=' + r.max_bbox_drift_mm + 'mm | yaw_drift=' + r.max_yaw_drift_deg + 'deg | sha256=' + r.artifact_sha256.slice(0, 12)
      );
    }
    if (d.ifc4) {
      const r = d.ifc4;
      lines.push(
        'IFC4 (' + r.schema + '): score=' + r.fidelity_score_pct + '% | lossless=' + r.lossless +
        ' | elems=' + r.roundtripped_element_count + '/' + r.source_element_count +
        ' | bbox_drift=' + r.max_bbox_drift_mm + 'mm | yaw_drift=' + r.max_yaw_drift_deg + 'deg | sha256=' + r.artifact_sha256.slice(0, 12)
      );
    }
    renderP118AuditResults('Bidirectional Round-Trip Fidelity Report', lines);
    setP118Status('Round-trip audit complete.', false);
  } catch (e) {
    setP118Status('Round-trip audit failed: ' + e.message, true);
  }
}

async function runP118PreflightInspect() {
  setP118Status('Inspecting active scene IFC4 package (read-only)...', false);
  try {
    const res = await fetch('/api/studio/interop/inspect-ifc4', {
      method: 'POST',
      headers: { ...authHeaders(), 'Content-Type': 'application/json' },
      body: JSON.stringify({ source: 'active_scene' }),
    });
    if (res.status === 401) { openAuthModal(); return; }
    if (!res.ok) throw new Error(await res.text());
    const d = await res.json();
    const lines = [
      'Schema: ' + d.schema + ' | Size: ' + d.payload_bytes + ' B | SHA-256: ' + d.payload_sha256.slice(0, 16),
      'Elements: ' + d.total_elements + ' | Rotated: ' + d.rotated_elements + ' | Sloped: ' + d.sloped_elements + ' | Hosted Openings: ' + d.hosted_openings_detected,
      'Pset_RevCraftGeometry: ' + d.has_revcraft_pset + ' | Levels (' + d.levels_detected + '): ' + (d.level_names || []).join(', '),
    ];
    renderP118AuditResults('Pre-Flight IFC4 Interop Inspection', lines);
    setP118Status('Pre-flight IFC4 inspection complete.', false);
  } catch (e) {
    setP118Status('Pre-flight inspection failed: ' + e.message, true);
  }
}

function openInteropRoundtripModal() {
  const modal = document.getElementById('modal-p118');
  if (!modal) return;
  modal.classList.add('open');
  setP118Status('', false);
  refreshP118Streams();
  const focusTarget = document.getElementById('p118-run-audit');
  if (focusTarget) focusTarget.focus();
}

function closeInteropRoundtripModal() {
  const modal = document.getElementById('modal-p118');
  if (modal) modal.classList.remove('open');
  const trigger = document.getElementById('btn-p118-open');
  if (trigger) trigger.focus();
}

// =========================================================================
// Phase 119: Interactive 3D Viewport Direct Manipulation
// =========================================================================
function setP119Status(msg, isErr) {
  const st = document.getElementById('p119-form-status');
  const er = document.getElementById('p119-form-err');
  if (isErr) {
    if (er) er.textContent = msg || '';
    if (st) st.textContent = '';
  } else {
    if (st) st.textContent = msg || '';
    if (er) er.textContent = '';
  }
}

function handleP119FocusTrap(e) {
  const modal = document.getElementById('modal-p119');
  if (!modal || !modal.classList.contains('open')) return;
  if (e.key === 'Escape') {
    e.preventDefault();
    closeP119Modal();
    return;
  }
  if (e.key !== 'Tab') return;
  const focusables = Array.from(
    modal.querySelectorAll('button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])')
  ).filter(el => el.offsetParent !== null);
  if (!focusables.length) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (e.shiftKey && document.activeElement === first) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
}

function openP119Modal() {
  const modal = document.getElementById('modal-p119');
  if (!modal) return;
  modal.classList.add('open');
  setP119Status('Selected elements: ' + getLiveSelectedIds().length, false);
  const first = document.getElementById('p119-dx');
  if (first) first.focus();
}

function closeP119Modal() {
  const modal = document.getElementById('modal-p119');
  if (modal) modal.classList.remove('open');
  const trigger = document.getElementById('btn-p119-open');
  if (trigger) trigger.focus();
}

async function applyP119BatchTransform() {
  try {
    const ids = getLiveSelectedIds();
    if (!ids.length) {
      setP119Status('Select at least one 3D element first (Ctrl+Click or Marquee Select).', true);
      return;
    }
    const dx = Number(document.getElementById('p119-dx')?.value || 0);
    const dy = Number(document.getElementById('p119-dy')?.value || 0);
    const dz = Number(document.getElementById('p119-dz')?.value || 0);
    const dyaw = Number(document.getElementById('p119-dyaw')?.value || 0);
    if (!Number.isFinite(dx) || !Number.isFinite(dy) || !Number.isFinite(dz) || !Number.isFinite(dyaw)) {
      setP119Status('Enter finite numeric values for ΔX, ΔY, ΔZ, and ΔYaw.', true);
      return;
    }
    const snapMode = document.getElementById('p119-snap-mode')?.value || state.snapMode || 'all';
    const body = {
      element_ids: ids,
      delta_m: [dx, dy, dz],
      delta_yaw_deg: dyaw,
      snap: {
        enabled: !!state.snapEnabled,
        mode: snapMode,
        grid_step_m: Math.max(0.05, Number(state.snapStep) || 0.25),
        snap_tol_m: 0.18,
        angle_step_deg: 15.0,
      },
    };
    const res = await apiJson('/api/studio/viewport/batch-transform', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    });
    await refreshAll();
    const snapText = res.snap_hit ? ' | Snap: ' + res.snap_hit.label : '';
    setP119Status('Transformed ' + res.transformed_count + ' element(s), yaw=' + res.applied_delta_yaw_deg.toFixed(1) + ' deg' + snapText, false);
  } catch (e) {
    if (e && /401|unauthorized/i.test(e.message || '')) openAuthModal();
    setP119Status('Batch transform failed: ' + e.message, true);
  }
}

async function applyP119SectionBoxDrag() {
  try {
    const face = document.getElementById('p119-sb-face')?.value || 'max_x';
    const delta = Number(document.getElementById('p119-sb-delta')?.value || 0);
    if (!Number.isFinite(delta)) {
      setP119Status('Enter a finite numeric value for section-box delta.', true);
      return;
    }
    const res = await apiJson('/api/studio/viewport/section-box/drag', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        face,
        delta_m: delta,
        snap_step_m: state.snapEnabled ? Math.max(0.05, Number(state.snapStep) || 0.25) : null,
        auto_enable: true,
      }),
    });
    if (res && res.section_box) {
      state.sectionBox = res.section_box;
      syncSectionBoxInputs();
      render3d();
    }
    setP119Status(
      'Section box ' + res.face + ' = ' + res.applied_value_m.toFixed(2) + ' m (' +
      res.clipped_element_count + '/' + res.total_element_count + ' clipped)',
      false
    );
  } catch (e) {
    if (e && /401|unauthorized/i.test(e.message || '')) openAuthModal();
    setP119Status('Section box drag failed: ' + e.message, true);
  }
}

async function runP119RaycastDiagnostic() {
  try {
    const mode = document.getElementById('p119-ray-mode')?.value || 'ray';
    const t = state.cam.target || [5, 4, 1.5];
    const payload = mode === 'marquee'
      ? {
          mode: 'marquee',
          marquee_min_m: [t[0] - 8, t[1] - 8, -2],
          marquee_max_m: [t[0] + 8, t[1] + 8, 8],
          marquee_rule: 'crossing',
          respect_section_box: true,
          max_hits: 32,
        }
      : {
          mode: 'ray',
          origin_m: [t[0], t[1], t[2] + 30],
          direction: [0, 0, -1],
          max_distance_m: 100,
          respect_section_box: true,
          max_hits: 16,
        };
    const res = await apiJson('/api/studio/viewport/raycast', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    const host = document.getElementById('p119-raycast-results');
    if (host) {
      host.textContent = '';
      const summary = document.createElement('div');
      summary.className = 'muted';
      summary.textContent = 'Mode: ' + res.mode + ' | Evaluated: ' + res.evaluated_elements + ' | Hits: ' + res.hit_count;
      host.appendChild(summary);
      for (const h of (res.hits || []).slice(0, 8)) {
        const row = document.createElement('div');
        row.className = 'p117-list-row';
        row.textContent = '#' + h.element_id + ' ' + h.category + ' (' + h.name + ') — dist ' + h.distance_m.toFixed(2) + ' m';
        host.appendChild(row);
      }
    }
    setP119Status('3D pick complete: ' + res.hit_count + ' hit(s).', false);
  } catch (e) {
    setP119Status('3D pick failed: ' + e.message, true);
  }
}

function drawSectionBoxHandles(ctx, w, h) {
  state.sectionBoxHandles = [];
  if (!state.sectionBox || !state.sectionBox.enabled) return;
  const mn = state.sectionBox.min_m;
  const mx = state.sectionBox.max_m;
  const cx = 0.5 * (mn[0] + mx[0]);
  const cy = 0.5 * (mn[1] + mx[1]);
  const cz = 0.5 * (mn[2] + mx[2]);
  const faces = [
    { face: 'min_x', pt: [mn[0], cy, cz], vec: [-1, 0, 0], label: '-X' },
    { face: 'max_x', pt: [mx[0], cy, cz], vec: [1, 0, 0], label: '+X' },
    { face: 'min_y', pt: [cx, mn[1], cz], vec: [0, -1, 0], label: '-Y' },
    { face: 'max_y', pt: [cx, mx[1], cz], vec: [0, 1, 0], label: '+Y' },
    { face: 'min_z', pt: [cx, cy, mn[2]], vec: [0, 0, -1], label: '-Z' },
    { face: 'max_z', pt: [cx, cy, mx[2]], vec: [0, 0, 1], label: '+Z' },
  ];
  ctx.save();
  ctx.font = 'bold 10px -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif';
  for (const f of faces) {
    const p2 = projectPoint(f.pt, w, h);
    const active = state.hoveredSectionHandle === f.face || (state.drag && state.drag.sectionFace === f.face);
    ctx.fillStyle = active ? '#ffffff' : '#06b6d4';
    ctx.strokeStyle = '#0f1318';
    ctx.lineWidth = 1.5;
    ctx.beginPath();
    ctx.rect(p2[0] - 8, p2[1] - 8, 16, 16);
    ctx.fill();
    ctx.stroke();
    ctx.fillStyle = active ? '#0e7490' : '#0f1318';
    ctx.fillText(f.label, p2[0] - 6, p2[1] + 3.5);
    state.sectionBoxHandles.push({ face: f.face, x: p2[0], y: p2[1], radius: 12, vec: f.vec });
  }
  ctx.restore();
}

function hitTestSectionBoxHandle(mx, my) {
  for (let i = state.sectionBoxHandles.length - 1; i >= 0; i--) {
    const g = state.sectionBoxHandles[i];
    const dx = mx - g.x;
    const dy = my - g.y;
    if (dx * dx + dy * dy <= g.radius * g.radius) return g;
  }
  return null;
}

function drawMarqueeOverlay(ctx) {
  if (!state.marqueeRect) return;
  const r = state.marqueeRect;
  const isWindow = r.x2 >= r.x1;
  const x = Math.min(r.x1, r.x2);
  const y = Math.min(r.y1, r.y2);
  const rw = Math.abs(r.x2 - r.x1);
  const rh = Math.abs(r.y2 - r.y1);
  ctx.save();
  ctx.fillStyle = isWindow ? 'rgba(59,130,246,0.16)' : 'rgba(34,197,94,0.16)';
  ctx.strokeStyle = isWindow ? '#3b82f6' : '#22c55e';
  ctx.lineWidth = 1.5;
  if (!isWindow) ctx.setLineDash([5, 4]);
  ctx.fillRect(x, y, rw, rh);
  ctx.strokeRect(x, y, rw, rh);
  ctx.setLineDash([]);
  ctx.font = 'bold 11px -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif';
  ctx.fillStyle = isWindow ? '#93c5fd' : '#86efac';
  ctx.fillText(isWindow ? 'WINDOW SELECT' : 'CROSSING SELECT', x + 4, Math.max(14, y - 4));
  ctx.restore();
}

async function downloadExport(kind, filename) {
  try {
    setStatus('Generating ' + filename + '...');
    const url = (kind.startsWith('/api/studio/') && !kind.startsWith('//')) ? kind : ('/api/studio/export/' + kind);
    const res = await fetch(url, { headers: authHeaders() });
    if (res.status === 401) {
      openAuthModal();
      return;
    }
    if (!res.ok) throw new Error(await res.text());
    const blob = await res.blob();
    const a = document.createElement('a');
    a.href = URL.createObjectURL(blob);
    a.download = filename;
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1500);
    setStatus('Downloaded ' + filename + ' (' + blob.size + ' bytes)');
  } catch (e) {
    setStatus('Export failed: ' + e.message);
  }
}

function projectPoint(p, w, h) {
  const c = state.cam;
  const x = p[0] - c.target[0];
  const y = p[1] - c.target[1];
  const z = p[2] - c.target[2];
  const cy = Math.cos(c.yaw), sy = Math.sin(c.yaw);
  const cp = Math.cos(c.pitch), sp = Math.sin(c.pitch);
  const rx = x * cy - y * sy;
  const ry = x * sy + y * cy;
  const rz = z * cp - ry * sp;
  const depth = z * sp + ry * cp;
  return [w * 0.5 + c.panX + rx * c.zoom, h * 0.5 + c.panY - rz * c.zoom, depth];
}

function pointInQuad(px, py, quad) {
  let inside = false;
  for (let i = 0, j = quad.length - 1; i < quad.length; j = i++) {
    const xi = quad[i][0], yi = quad[i][1];
    const xj = quad[j][0], yj = quad[j][1];
    const intersect = ((yi > py) !== (yj > py)) &&
      (px < ((xj - xi) * (py - yi)) / ((yj - yi) || 1e-12) + xi);
    if (intersect) inside = !inside;
  }
  return inside;
}

function clipAabbToSectionBox(minM, maxM, sb) {
  if (!sb || !sb.enabled) return [minM, maxM, false];
  const cmin = [Math.max(minM[0], sb.min_m[0]), Math.max(minM[1], sb.min_m[1]), Math.max(minM[2], sb.min_m[2])];
  const cmax = [Math.min(maxM[0], sb.max_m[0]), Math.min(maxM[1], sb.max_m[1]), Math.min(maxM[2], sb.max_m[2])];
  if (cmin[0] >= cmax[0] || cmin[1] >= cmax[1] || cmin[2] >= cmax[2]) return null;
  const clipped = cmin[0] !== minM[0] || cmin[1] !== minM[1] || cmin[2] !== minM[2] ||
    cmax[0] !== maxM[0] || cmax[1] !== maxM[1] || cmax[2] !== maxM[2];
  return [cmin, cmax, clipped];
}

function pointInSectionBox(pt, sb) {
  if (!sb || !sb.enabled) return true;
  return pt[0] >= sb.min_m[0] && pt[0] <= sb.max_m[0] &&
    pt[1] >= sb.min_m[1] && pt[1] <= sb.max_m[1] &&
    pt[2] >= sb.min_m[2] && pt[2] <= sb.max_m[2];
}

function clipPolyAgainstPlane(poly, axis, bound, keepGreater) {
  if (!poly || poly.length < 3) return [];
  const out = [];
  const inside = p => keepGreater ? p[axis] >= bound : p[axis] <= bound;
  for (let i = 0; i < poly.length; i += 1) {
    const cur = poly[i];
    const prev = poly[(i + poly.length - 1) % poly.length];
    const curIn = inside(cur);
    const prevIn = inside(prev);
    if (curIn !== prevIn) {
      const denom = cur[axis] - prev[axis];
      const t = Math.abs(denom) > 1e-12 ? (bound - prev[axis]) / denom : 0;
      const ix = prev[0] + t * (cur[0] - prev[0]);
      const iy = prev[1] + t * (cur[1] - prev[1]);
      const iz = prev[2] + t * (cur[2] - prev[2]);
      out.push([ix, iy, iz]);
    }
    if (curIn) out.push(cur);
  }
  return out;
}

function clipTriangleToSectionBox(tri, sb) {
  if (!sb || !sb.enabled) return [tri];
  let poly = [tri[0], tri[1], tri[2]];
  poly = clipPolyAgainstPlane(poly, 0, sb.min_m[0], true);
  poly = clipPolyAgainstPlane(poly, 0, sb.max_m[0], false);
  poly = clipPolyAgainstPlane(poly, 1, sb.min_m[1], true);
  poly = clipPolyAgainstPlane(poly, 1, sb.max_m[1], false);
  poly = clipPolyAgainstPlane(poly, 2, sb.min_m[2], true);
  poly = clipPolyAgainstPlane(poly, 2, sb.max_m[2], false);
  if (poly.length < 3) return [];
  const out = [];
  for (let i = 1; i + 1 < poly.length; i += 1) {
    out.push([poly[0], poly[i], poly[i + 1]]);
  }
  return out;
}

function setCam(yaw, pitch, label) {
  state.cam.yaw = yaw;
  state.cam.pitch = pitch;
  if (label) state.activeView = label;
  render3d();
  sendPresenceHeartbeat();
}

function resetCam() {
  state.cam = { yaw: -0.68, pitch: 0.52, zoom: 34, panX: 0, panY: 0, target: [5, 4, 1.5] };
  state.activeView = '3D Isometric';
  render3d();
}

function drawWireBox(ctx, minM, maxM, w, h, strokeStyle) {
  const [x0, y0, z0] = minM;
  const [x1, y1, z1] = maxM;
  const pts = [
    [x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0],
    [x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1],
  ].map(p => projectPoint(p, w, h));
  const edges = [
    [0, 1], [1, 2], [2, 3], [3, 0],
    [4, 5], [5, 6], [6, 7], [7, 4],
    [0, 4], [1, 5], [2, 6], [3, 7],
  ];
  ctx.save();
  ctx.strokeStyle = strokeStyle;
  ctx.lineWidth = 1.5;
  ctx.setLineDash([5, 4]);
  for (const [a, b] of edges) {
    ctx.beginPath();
    ctx.moveTo(pts[a][0], pts[a][1]);
    ctx.lineTo(pts[b][0], pts[b][1]);
    ctx.stroke();
  }
  ctx.restore();
}

function hexToRgb01(hex) {
  const clean = (hex || '#94a3b8').replace('#', '');
  const n = parseInt(clean.length === 3
    ? clean[0] + clean[0] + clean[1] + clean[1] + clean[2] + clean[2]
    : clean.slice(0, 6), 16);
  if (!Number.isFinite(n)) return [0.58, 0.64, 0.72];
  return [((n >> 16) & 255) / 255, ((n >> 8) & 255) / 255, (n & 255) / 255];
}

function pinColorHex(pin) {
  if (!pin) return '#f59e0b';
  if (pin.status === 'resolved' || pin.status === 'closed') return '#22c55e';
  if (pin.priority === 'critical') return '#ef4444';
  if (pin.priority === 'high') return '#f59e0b';
  return '#38bdf8';
}

function cameraWorldPosition() {
  const c = state.cam;
  const dist = Math.max(4.0, 260.0 / Math.max(8.0, c.zoom));
  const cy = Math.cos(c.yaw), sy = Math.sin(c.yaw);
  const cp = Math.cos(c.pitch), sp = Math.sin(c.pitch);
  const vx = sy * cp * dist;
  const vy = cy * cp * dist;
  const vz = sp * dist;
  return [
    Math.max(-9999, Math.min(9999, c.target[0] + vx)),
    Math.max(-9999, Math.min(9999, c.target[1] + vy)),
    Math.max(-9999, Math.min(9999, c.target[2] + vz)),
  ];
}

function unprojectGroundPoint(mx, my, w, h) {
  const c = state.cam;
  const zoom = Math.max(8, c.zoom);
  const cy = Math.cos(c.yaw), sy = Math.sin(c.yaw);
  const spRaw = Math.sin(c.pitch);
  const sp = Math.abs(spRaw) < 0.2 ? (spRaw < 0 ? -0.2 : 0.2) : spRaw;
  const rx = (mx - (w * 0.5 + c.panX)) / zoom;
  const rz = ((h * 0.5 + c.panY) - my) / zoom;
  const ry = -rz / sp;
  const wx = c.target[0] + rx * cy + ry * sy;
  const wy = c.target[1] - rx * sy + ry * cy;
  return [
    Math.max(-10000, Math.min(10000, wx)),
    Math.max(-10000, Math.min(10000, wy)),
    0.0,
  ];
}

function openBcfPinModal(pinM, elementIds) {
  state.pendingPin = {
    pin_m: pinM.map(v => Number(v.toFixed(3))),
    element_ids: elementIds || [],
    camera_position_m: cameraWorldPosition(),
  };
  const coordsEl = document.getElementById('bcf-pin-coords');
  if (coordsEl) {
    const tag = state.pendingPin.element_ids.length > 0 ? ' · ' + state.pendingPin.element_ids.join(', ') : '';
    coordsEl.textContent = 'Point: (' + state.pendingPin.pin_m.map(v => v.toFixed(2)).join(', ') + ') m' + tag;
  }
  const titleEl = document.getElementById('bcf-pin-title');
  const descEl = document.getElementById('bcf-pin-desc');
  if (titleEl) titleEl.value = state.pendingPin.element_ids.length > 0
    ? 'Coordination issue on ' + state.pendingPin.element_ids[0]
    : '';
  if (descEl) descEl.value = '';
  const modal = document.getElementById('bcf-pin-modal');
  if (modal) modal.classList.add('open');
  if (titleEl) {
    titleEl.focus();
    titleEl.select();
  }
}

function closeBcfPinModal() {
  state.pendingPin = null;
  const modal = document.getElementById('bcf-pin-modal');
  if (modal) modal.classList.remove('open');
}

async function submitBcfPinModal() {
  if (!state.pendingPin) return;
  const titleEl = document.getElementById('bcf-pin-title');
  const kindEl = document.getElementById('bcf-pin-kind');
  const prioEl = document.getElementById('bcf-pin-priority');
  const descEl = document.getElementById('bcf-pin-desc');
  const title = titleEl ? titleEl.value.trim() : '';
  if (!title) {
    setStatus('BCF Pin: title is required');
    return;
  }
  const payload = {
    title,
    description: descEl ? descEl.value.trim() : '',
    kind: kindEl ? kindEl.value : 'clash',
    priority: prioEl ? prioEl.value : 'high',
    element_ids: state.pendingPin.element_ids,
    pin_m: state.pendingPin.pin_m,
    camera_position_m: state.pendingPin.camera_position_m,
  };
  try {
    const created = await apiJson('/api/studio/bcf/pins', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    closeBcfPinModal();
    state.bcfPinMode = false;
    updateBcfPinModeButton();
    state.selectedPinId = created.id;
    await refreshAll();
    setStatus('Placed 3D BCF pin "' + created.title + '"');
  } catch (e) {
    setStatus('BCF Pin failed: ' + e.message);
  }
}

async function transitionBcfPin(pinId, nextStatus) {
  try {
    await apiJson('/api/studio/bcf/pins/' + encodeURIComponent(pinId) + '/transition', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ status: nextStatus, note: 'Updated from 3D Studio' }),
    });
    await refreshAll();
    setStatus('BCF pin ' + pinId + ' -> ' + nextStatus);
  } catch (e) {
    setStatus('BCF transition failed: ' + e.message);
  }
}

function focusBcfPin(pin) {
  if (!pin || !pin.pin_m) return;
  state.selectedPinId = pin.id;
  state.cam.target = pin.pin_m.slice();
  state.cam.panX = 0;
  state.cam.panY = 0;
  if (Array.isArray(pin.camera_position_m) && pin.camera_position_m.length === 3) {
    const dx = pin.camera_position_m[0] - pin.pin_m[0];
    const dy = pin.camera_position_m[1] - pin.pin_m[1];
    const dz = pin.camera_position_m[2] - pin.pin_m[2];
    const dist = Math.hypot(dx, dy, dz);
    if (dist > 1e-3) {
      state.cam.yaw = Math.atan2(dx, dy);
      state.cam.pitch = Math.max(-1.45, Math.min(1.55, Math.asin(Math.max(-1, Math.min(1, dz / dist)))));
      state.cam.zoom = Math.max(6, Math.min(160, 260 / Math.max(4, dist)));
    } else {
      state.cam.zoom = Math.max(state.cam.zoom, 42);
    }
  } else {
    state.cam.zoom = Math.max(state.cam.zoom, 42);
  }
  renderCloud();
  render3d();
  setStatus('Focused BCF pin: ' + pin.title);
}

function updateBcfPinModeButton() {
  const btn = document.getElementById('btn-bcf-pin-mode');
  if (!btn) return;
  btn.classList.toggle('active-mode', state.bcfPinMode);
  btn.textContent = state.bcfPinMode ? 'Pin BCF: ON' : 'Pin BCF';
}

function updateRenderModeButton() {
  const btn = document.getElementById('btn-toggle-render');
  if (!btn) return;
  const activeGl = state.useWebGl && state.glState && !state.glState.lost;
  btn.textContent = activeGl ? 'WebGL2' : '2D Fallback';
  btn.classList.toggle('active-mode', activeGl);
}

function compileGlShader(gl, type, src) {
  const sh = gl.createShader(type);
  if (!sh) return null;
  gl.shaderSource(sh, src);
  gl.compileShader(sh);
  if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
    gl.deleteShader(sh);
    return null;
  }
  return sh;
}

function createGlProgram(gl, vsSrc, fsSrc) {
  const vs = compileGlShader(gl, gl.VERTEX_SHADER, vsSrc);
  const fs = compileGlShader(gl, gl.FRAGMENT_SHADER, fsSrc);
  if (!vs || !fs) {
    if (vs) gl.deleteShader(vs);
    if (fs) gl.deleteShader(fs);
    return null;
  }
  const prog = gl.createProgram();
  gl.attachShader(prog, vs);
  gl.attachShader(prog, fs);
  gl.linkProgram(prog);
  gl.deleteShader(vs);
  gl.deleteShader(fs);
  if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
    gl.deleteProgram(prog);
    return null;
  }
  return prog;
}

function initWebGl2() {
  const canvas = document.getElementById('viewport-gl');
  if (!canvas) return null;
  let gl = null;
  try {
    gl = canvas.getContext('webgl2', { antialias: true, alpha: true, depth: true, preserveDrawingBuffer: false });
  } catch (_e) {
    gl = null;
  }
  if (!gl) {
    state.glState = null;
    updateRenderModeButton();
    return null;
  }
  const meshVs = `#version 300 es
    precision highp float;
    in vec3 a_pos;
    in vec3 a_norm;
    in vec4 a_color;
    uniform vec3 u_target;
    uniform float u_yaw;
    uniform float u_pitch;
    uniform float u_zoom;
    uniform vec2 u_pan;
    uniform vec2 u_viewport;
    uniform float u_depth_span;
    out vec3 v_norm;
    out vec4 v_color;
    void main() {
      vec3 d = a_pos - u_target;
      float cy = cos(u_yaw), sy = sin(u_yaw);
      float cp = cos(u_pitch), sp = sin(u_pitch);
      float rx = d.x * cy - d.y * sy;
      float ry = d.x * sy + d.y * cy;
      float rz = d.z * cp - ry * sp;
      float depth = d.z * sp + ry * cp;
      float ndcX = (2.0 * u_pan.x + 2.0 * rx * u_zoom) / max(1.0, u_viewport.x);
      float ndcY = (-2.0 * u_pan.y + 2.0 * rz * u_zoom) / max(1.0, u_viewport.y);
      float ndcZ = clamp(-depth / u_depth_span, -0.999, 0.999);
      gl_Position = vec4(ndcX, ndcY, ndcZ, 1.0);
      gl_PointSize = 6.0;
      v_norm = a_norm;
      v_color = a_color;
    }`;
  const meshFs = `#version 300 es
    precision highp float;
    in vec3 v_norm;
    in vec4 v_color;
    uniform float u_lit;
    out vec4 outColor;
    void main() {
      if (u_lit > 0.5) {
        vec3 n = normalize(v_norm);
        vec3 keyDir = normalize(vec3(0.45, -0.55, 0.72));
        vec3 fillDir = normalize(vec3(-0.60, 0.40, 0.35));
        float key = max(dot(n, keyDir), 0.0);
        float fill = max(dot(n, fillDir), 0.0);
        float shade = clamp(0.40 + 0.50 * key + 0.18 * fill, 0.28, 1.08);
        outColor = vec4(v_color.rgb * shade, v_color.a);
      } else {
        outColor = v_color;
      }
    }`;
  const prog = createGlProgram(gl, meshVs, meshFs);
  if (!prog) {
    state.glState = null;
    updateRenderModeButton();
    return null;
  }

  // Phase 7: GPU-Instanced WebGL2 shader for rotated OBB BIM solids & wireframe edges
  const instVs = `#version 300 es
    precision highp float;
    in vec3 a_unit_pos;
    in vec3 a_unit_norm;
    in vec3 a_inst_center;
    in vec3 a_inst_size;
    in float a_inst_yaw;
    in vec4 a_inst_color;
    uniform vec3 u_target;
    uniform float u_yaw;
    uniform float u_pitch;
    uniform float u_zoom;
    uniform vec2 u_pan;
    uniform vec2 u_viewport;
    uniform float u_depth_span;
    out vec3 v_norm;
    out vec4 v_color;
    void main() {
      vec3 scaled = a_unit_pos * a_inst_size;
      float ic = cos(a_inst_yaw), is = sin(a_inst_yaw);
      vec3 worldPos = vec3(
        scaled.x * ic - scaled.y * is + a_inst_center.x,
        scaled.x * is + scaled.y * ic + a_inst_center.y,
        scaled.z + a_inst_center.z
      );
      vec3 worldNorm = vec3(
        a_unit_norm.x * ic - a_unit_norm.y * is,
        a_unit_norm.x * is + a_unit_norm.y * ic,
        a_unit_norm.z
      );
      vec3 d = worldPos - u_target;
      float cy = cos(u_yaw), sy = sin(u_yaw);
      float cp = cos(u_pitch), sp = sin(u_pitch);
      float rx = d.x * cy - d.y * sy;
      float ry = d.x * sy + d.y * cy;
      float rz = d.z * cp - ry * sp;
      float depth = d.z * sp + ry * cp;
      float ndcX = (2.0 * u_pan.x + 2.0 * rx * u_zoom) / max(1.0, u_viewport.x);
      float ndcY = (-2.0 * u_pan.y + 2.0 * rz * u_zoom) / max(1.0, u_viewport.y);
      float ndcZ = clamp(-depth / u_depth_span, -0.999, 0.999);
      gl_Position = vec4(ndcX, ndcY, ndcZ, 1.0);
      v_norm = worldNorm;
      v_color = a_inst_color;
    }`;
  const instProg = createGlProgram(gl, instVs, meshFs);
  if (!instProg) {
    gl.deleteProgram(prog);
    state.glState = null;
    updateRenderModeButton();
    return null;
  }

  const vbo = gl.createBuffer();
  const vao = gl.createVertexArray();
  gl.bindVertexArray(vao);
  gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
  const stride = 10 * 4;
  const aPos = gl.getAttribLocation(prog, 'a_pos');
  const aNorm = gl.getAttribLocation(prog, 'a_norm');
  const aColor = gl.getAttribLocation(prog, 'a_color');
  gl.enableVertexAttribArray(aPos);
  gl.vertexAttribPointer(aPos, 3, gl.FLOAT, false, stride, 0);
  gl.enableVertexAttribArray(aNorm);
  gl.vertexAttribPointer(aNorm, 3, gl.FLOAT, false, stride, 3 * 4);
  gl.enableVertexAttribArray(aColor);
  gl.vertexAttribPointer(aColor, 4, gl.FLOAT, false, stride, 6 * 4);
  gl.bindVertexArray(null);

  // Build static unit-cube solid (36 verts) and wireframe edge (24 verts) buffers ONCE
  const unitCorners = [
    [-0.5, -0.5, -0.5], [0.5, -0.5, -0.5], [0.5, 0.5, -0.5], [-0.5, 0.5, -0.5],
    [-0.5, -0.5,  0.5], [0.5, -0.5,  0.5], [0.5, 0.5,  0.5], [-0.5, 0.5,  0.5],
  ];
  const unitQuads = [
    [0, 3, 2, 1, 0, 0, -1], [4, 5, 6, 7, 0, 0, 1],
    [0, 1, 5, 4, 0, -1, 0], [2, 3, 7, 6, 0, 1, 0],
    [1, 2, 6, 5, 1, 0, 0], [3, 0, 4, 7, -1, 0, 0],
  ];
  const unitSolidArr = [];
  for (const q of unitQuads) {
    for (const vi of [q[0], q[1], q[2], q[0], q[2], q[3]]) {
      const p = unitCorners[vi];
      unitSolidArr.push(p[0], p[1], p[2], q[4], q[5], q[6]);
    }
  }
  const unitEdgePairs = [
    [0, 1], [1, 2], [2, 3], [3, 0],
    [4, 5], [5, 6], [6, 7], [7, 4],
    [0, 4], [1, 5], [2, 6], [3, 7],
  ];
  const unitEdgeArr = [];
  for (const [a, b] of unitEdgePairs) {
    const pa = unitCorners[a], pb = unitCorners[b];
    unitEdgeArr.push(pa[0], pa[1], pa[2], 0, 0, 1, pb[0], pb[1], pb[2], 0, 0, 1);
  }

  const unitSolidVbo = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, unitSolidVbo);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(unitSolidArr), gl.STATIC_DRAW);

  const unitEdgeVbo = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, unitEdgeVbo);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(unitEdgeArr), gl.STATIC_DRAW);

  const instSolidVbo = gl.createBuffer();
  const instEdgeVbo = gl.createBuffer();
  const bindInstancedVao = (unitVbo, instanceVbo) => {
    const ivao = gl.createVertexArray();
    gl.bindVertexArray(ivao);
    gl.bindBuffer(gl.ARRAY_BUFFER, unitVbo);
    const uPos = gl.getAttribLocation(instProg, 'a_unit_pos');
    const uNorm = gl.getAttribLocation(instProg, 'a_unit_norm');
    gl.enableVertexAttribArray(uPos);
    gl.vertexAttribPointer(uPos, 3, gl.FLOAT, false, 6 * 4, 0);
    gl.enableVertexAttribArray(uNorm);
    gl.vertexAttribPointer(uNorm, 3, gl.FLOAT, false, 6 * 4, 3 * 4);

    gl.bindBuffer(gl.ARRAY_BUFFER, instanceVbo);
    const iStride = 11 * 4;
    const iCenter = gl.getAttribLocation(instProg, 'a_inst_center');
    const iSize = gl.getAttribLocation(instProg, 'a_inst_size');
    const iYaw = gl.getAttribLocation(instProg, 'a_inst_yaw');
    const iColor = gl.getAttribLocation(instProg, 'a_inst_color');
    gl.enableVertexAttribArray(iCenter);
    gl.vertexAttribPointer(iCenter, 3, gl.FLOAT, false, iStride, 0);
    gl.vertexAttribDivisor(iCenter, 1);
    gl.enableVertexAttribArray(iSize);
    gl.vertexAttribPointer(iSize, 3, gl.FLOAT, false, iStride, 3 * 4);
    gl.vertexAttribDivisor(iSize, 1);
    gl.enableVertexAttribArray(iYaw);
    gl.vertexAttribPointer(iYaw, 1, gl.FLOAT, false, iStride, 6 * 4);
    gl.vertexAttribDivisor(iYaw, 1);
    gl.enableVertexAttribArray(iColor);
    gl.vertexAttribPointer(iColor, 4, gl.FLOAT, false, iStride, 7 * 4);
    gl.vertexAttribDivisor(iColor, 1);
    gl.bindVertexArray(null);
    return ivao;
  };
  const instSolidVao = bindInstancedVao(unitSolidVbo, instSolidVbo);
  const instEdgeVao = bindInstancedVao(unitEdgeVbo, instEdgeVbo);

  state.glState = {
    gl,
    prog,
    vbo,
    vao,
    instProg,
    unitSolidVbo,
    unitEdgeVbo,
    instSolidVbo,
    instEdgeVbo,
    instSolidVao,
    instEdgeVao,
    solidScratch: new Float32Array(256 * 11),
    edgeScratch: new Float32Array(256 * 11),
    lost: false,
    uTarget: gl.getUniformLocation(prog, 'u_target'),
    uYaw: gl.getUniformLocation(prog, 'u_yaw'),
    uPitch: gl.getUniformLocation(prog, 'u_pitch'),
    uZoom: gl.getUniformLocation(prog, 'u_zoom'),
    uPan: gl.getUniformLocation(prog, 'u_pan'),
    uViewport: gl.getUniformLocation(prog, 'u_viewport'),
    uDepthSpan: gl.getUniformLocation(prog, 'u_depth_span'),
    uLit: gl.getUniformLocation(prog, 'u_lit'),
    iuTarget: gl.getUniformLocation(instProg, 'u_target'),
    iuYaw: gl.getUniformLocation(instProg, 'u_yaw'),
    iuPitch: gl.getUniformLocation(instProg, 'u_pitch'),
    iuZoom: gl.getUniformLocation(instProg, 'u_zoom'),
    iuPan: gl.getUniformLocation(instProg, 'u_pan'),
    iuViewport: gl.getUniformLocation(instProg, 'u_viewport'),
    iuDepthSpan: gl.getUniformLocation(instProg, 'u_depth_span'),
    iuLit: gl.getUniformLocation(instProg, 'u_lit'),
  };

  if (!canvas.dataset.glListenersBound) {
    canvas.dataset.glListenersBound = '1';
    canvas.addEventListener('webglcontextlost', e => {
      e.preventDefault();
      if (state.glState) state.glState.lost = true;
      updateRenderModeButton();
      render3d();
    });
    canvas.addEventListener('webglcontextrestored', () => {
      initWebGl2();
      render3d();
    });
  }
  updateRenderModeButton();
  return state.glState;
}

function pushBoxTriangles(out, cmin, cmax, rgb, alpha) {
  const [x0, y0, z0] = cmin;
  const [x1, y1, z1] = cmax;
  const p = [
    [x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0],
    [x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1],
  ];
  const quads = [
    [0, 3, 2, 1, 0, 0, -1],
    [4, 5, 6, 7, 0, 0, 1],
    [0, 1, 5, 4, 0, -1, 0],
    [2, 3, 7, 6, 0, 1, 0],
    [1, 2, 6, 5, 1, 0, 0],
    [3, 0, 4, 7, -1, 0, 0],
  ];
  for (const q of quads) {
    const idx = [q[0], q[1], q[2], q[0], q[2], q[3]];
    for (const vi of idx) {
      const v = p[vi];
      out.push(v[0], v[1], v[2], q[4], q[5], q[6], rgb[0], rgb[1], rgb[2], alpha);
    }
  }
}

function pushBoxEdges(out, cmin, cmax, rgb, alpha) {
  const [x0, y0, z0] = cmin;
  const [x1, y1, z1] = cmax;
  const p = [
    [x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0],
    [x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1],
  ];
  const edges = [
    [0, 1], [1, 2], [2, 3], [3, 0],
    [4, 5], [5, 6], [6, 7], [7, 4],
    [0, 4], [1, 5], [2, 6], [3, 7],
  ];
  for (const [a, b] of edges) {
    const pa = p[a], pb = p[b];
    out.push(pa[0], pa[1], pa[2], 0, 0, 1, rgb[0], rgb[1], rgb[2], alpha);
    out.push(pb[0], pb[1], pb[2], 0, 0, 1, rgb[0], rgb[1], rgb[2], alpha);
  }
}

function updateLodHudBadge() {
  const badge = document.getElementById('lod-hud-badge');
  if (!badge) return;
  const s = state.lodStats;
  const modeLabel = state.useWebGl && state.glState && !state.glState.lost ? 'GPU Instanced' : '2D Fallback';
  const drawWord = s.drawCalls === 1 ? 'draw' : 'draws';
  const totalEls = (s.instanced || 0) + (s.customMeshes || 0);
  const meshTag = s.customMeshes > 0 ? (' (' + s.customMeshes + ' mesh)') : '';
  badge.textContent = modeLabel + ' · LOD ' + s.tier.toUpperCase() + ' · ' + totalEls + ' els' + meshTag + ' · ' + s.drawCalls + ' ' + drawWord;
}

function resolveEffectiveLodTier(visibleCount) {
  if (state.lodMode === 'high' || state.lodMode === 'medium' || state.lodMode === 'low') {
    return state.lodMode;
  }
  if (visibleCount > 1200) return 'low';
  if (visibleCount > 300) return 'medium';
  return 'high';
}

function resolvePointCloudStride(tier) {
  if (state.lodStats && Number.isInteger(state.lodStats.pointCloudStride) && state.lodStats.pointCloudStride >= 1) {
    return state.lodStats.pointCloudStride;
  }
  return tier === 'low' ? 4 : (tier === 'medium' ? 2 : 1);
}

async function streamSceneChunks(lodMode) {
  if (!state.token) return;
  cancelActiveSceneStream();
  const seq = state.sceneStreamSeq;
  const ctrl = typeof AbortController === 'function' ? new AbortController() : null;
  state.sceneStreamAbort = ctrl;
  const lod = lodMode || state.lodMode || 'auto';
  const cam = state.cam.target || [5, 4, 1.5];
  let offset = 0;
  const limit = 500;
  const collected = [];
  let total = 0;
  let lastChunk = null;
  try {
    while (true) {
      const qs = new URLSearchParams({
        offset: String(offset),
        limit: String(limit),
        lod,
        cam_x_m: String(Number(cam[0]).toFixed(2)),
        cam_y_m: String(Number(cam[1]).toFixed(2)),
        cam_z_m: String(Number(cam[2]).toFixed(2)),
      });
      const fetchOpts = ctrl ? { signal: ctrl.signal } : {};
      const chunk = await apiJson('/api/studio/scene/chunks?' + qs.toString(), fetchOpts);
      if (seq !== state.sceneStreamSeq) return;
      lastChunk = chunk;
      total = chunk.total_elements;
      if (Array.isArray(chunk.elements)) {
        for (const el of chunk.elements) collected.push(el);
      }
      if (state.scene) {
        state.scene.elements = collected;
        state.lodStats.streamedTotal = total;
        if (Number.isInteger(chunk.point_cloud_stride) && chunk.point_cloud_stride >= 1) {
          state.lodStats.pointCloudStride = chunk.point_cloud_stride;
        }
        if (chunk.lod_summary) {
          state.lodStats.summary = chunk.lod_summary;
        }
        render3d();
      }
      if (!chunk.has_more || chunk.next_offset == null) break;
      offset = chunk.next_offset;
    }
    if (seq === state.sceneStreamSeq && lastChunk) {
      if (state.sceneStreamAbort === ctrl) state.sceneStreamAbort = null;
      renderElementList();
      renderProperties();
      setStatus('Streamed ' + collected.length + '/' + total + ' elements (LOD ' + lastChunk.lod_tier.toUpperCase() + ')');
    }
  } catch (e) {
    if (e && e.name === 'AbortError') return;
    if (seq === state.sceneStreamSeq) {
      if (state.sceneStreamAbort === ctrl) state.sceneStreamAbort = null;
      setStatus('LOD chunk stream failed: ' + e.message);
    }
  }
}

function rotateBoxPointZ(pt, cx, cy, yawRad) {
  if (!yawRad || Math.abs(yawRad) < 1e-6) return pt;
  const c = Math.cos(yawRad), s = Math.sin(yawRad);
  const dx = pt[0] - cx, dy = pt[1] - cy;
  return [cx + dx * c - dy * s, cy + dx * s + dy * c, pt[2]];
}

function renderWebGl2Scene(w, h, dpr, visibleClipped) {
  const st = state.glState;
  const canvas = document.getElementById('viewport-gl');
  if (!st || st.lost || !canvas) return false;
  const gl = st.gl;
  const pw = Math.max(1, Math.floor(w * dpr));
  const ph = Math.max(1, Math.floor(h * dpr));
  if (canvas.width !== pw || canvas.height !== ph) {
    canvas.width = pw;
    canvas.height = ph;
  }
  gl.viewport(0, 0, pw, ph);
  gl.enable(gl.DEPTH_TEST);
  gl.depthFunc(gl.LEQUAL);
  gl.enable(gl.BLEND);
  gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
  gl.clearColor(0, 0, 0, 0);
  gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);

  let drawCalls = 0;

  // 1. Ground grid lines (unlit, blended)
  gl.useProgram(st.prog);
  gl.bindVertexArray(st.vao);
  gl.uniform3f(st.uTarget, state.cam.target[0], state.cam.target[1], state.cam.target[2]);
  gl.uniform1f(st.uYaw, state.cam.yaw);
  gl.uniform1f(st.uPitch, state.cam.pitch);
  gl.uniform1f(st.uZoom, state.cam.zoom);
  gl.uniform2f(st.uPan, state.cam.panX, state.cam.panY);
  gl.uniform2f(st.uViewport, w, h);
  gl.uniform1f(st.uDepthSpan, 40000.0);

  const gridVerts = [];
  for (let i = -4; i <= 16; i += 2) {
    gridVerts.push(i, -4, 0, 0, 0, 1, 0.58, 0.64, 0.72, 0.16);
    gridVerts.push(i, 16, 0, 0, 0, 1, 0.58, 0.64, 0.72, 0.16);
    gridVerts.push(-4, i, 0, 0, 0, 1, 0.58, 0.64, 0.72, 0.16);
    gridVerts.push(16, i, 0, 0, 0, 1, 0.58, 0.64, 0.72, 0.16);
  }
  gl.uniform1f(st.uLit, 0.0);
  gl.bindBuffer(gl.ARRAY_BUFFER, st.vbo);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(gridVerts), gl.DYNAMIC_DRAW);
  gl.drawArrays(gl.LINES, 0, gridVerts.length / 10);
  drawCalls += 1;

  // 2. Phase 7 GPU-Instanced Shaded 3D BIM Elements (1 draw call for all solids + 1 for LOD0 edges)
  const tier = resolveEffectiveLodTier(visibleClipped.length);
  const neededFloats = Math.max(1, visibleClipped.length) * 11;
  if (!st.solidScratch || st.solidScratch.length < neededFloats) {
    st.solidScratch = new Float32Array(Math.max(neededFloats, (st.solidScratch ? st.solidScratch.length : 256 * 11) * 2));
  }
  if (!st.edgeScratch || st.edgeScratch.length < neededFloats) {
    st.edgeScratch = new Float32Array(Math.max(neededFloats, (st.edgeScratch ? st.edgeScratch.length : 256 * 11) * 2));
  }
  const solidData = st.solidScratch;
  const edgeData = st.edgeScratch;
  let solidCount = 0;
  let edgeCount = 0;
  const customTriVerts = [];
  const customEdgeVerts = [];
  let customMeshCount = 0;
  for (const item of visibleClipped) {
    const [x0, y0, z0] = item.cmin;
    const [x1, y1, z1] = item.cmax;
    const rgb = hexToRgb01(item.el.color_hex);
    const isSel = item.el.id === state.selectedId;
    const tris = Array.isArray(item.el.mesh_triangles_m) ? item.el.mesh_triangles_m : null;
    if (tris && tris.length > 0) {
      customMeshCount += 1;
      const edgeRgb = isSel ? [0.98, 0.75, 0.14] : (item.wasClipped ? [0.13, 0.83, 0.93] : [0.06, 0.09, 0.16]);
      const edgeA = isSel ? 1.0 : 0.72;
      for (const rawTri of tris) {
        if (!Array.isArray(rawTri) || rawTri.length < 3) continue;
        const clippedTris = clipTriangleToSectionBox(rawTri, state.sectionBox);
        for (const tri of clippedTris) {
          const a = tri[0], b = tri[1], c = tri[2];
          const ux = b[0] - a[0], uy = b[1] - a[1], uz = b[2] - a[2];
          const vx = c[0] - a[0], vy = c[1] - a[1], vz = c[2] - a[2];
          let nx = uy * vz - uz * vy;
          let ny = uz * vx - ux * vz;
          let nz = ux * vy - uy * vx;
          const nlen = Math.hypot(nx, ny, nz);
          if (nlen > 1e-6) {
            nx /= nlen; ny /= nlen; nz /= nlen;
          } else {
            nx = 0; ny = 0; nz = 1;
          }
          customTriVerts.push(
            a[0], a[1], a[2], nx, ny, nz, rgb[0], rgb[1], rgb[2], 1.0,
            b[0], b[1], b[2], nx, ny, nz, rgb[0], rgb[1], rgb[2], 1.0,
            c[0], c[1], c[2], nx, ny, nz, rgb[0], rgb[1], rgb[2], 1.0
          );
          if (isSel || tier === 'high') {
            customEdgeVerts.push(
              a[0], a[1], a[2], 0, 0, 1, edgeRgb[0], edgeRgb[1], edgeRgb[2], edgeA,
              b[0], b[1], b[2], 0, 0, 1, edgeRgb[0], edgeRgb[1], edgeRgb[2], edgeA,
              b[0], b[1], b[2], 0, 0, 1, edgeRgb[0], edgeRgb[1], edgeRgb[2], edgeA,
              c[0], c[1], c[2], 0, 0, 1, edgeRgb[0], edgeRgb[1], edgeRgb[2], edgeA,
              c[0], c[1], c[2], 0, 0, 1, edgeRgb[0], edgeRgb[1], edgeRgb[2], edgeA,
              a[0], a[1], a[2], 0, 0, 1, edgeRgb[0], edgeRgb[1], edgeRgb[2], edgeA
            );
          }
        }
      }
      continue;
    }
    const elCx = (item.el.bbox_min_m[0] + item.el.bbox_max_m[0]) * 0.5;
    const elCy = (item.el.bbox_min_m[1] + item.el.bbox_max_m[1]) * 0.5;
    const yaw = Number.isFinite(Number(item.el.yaw_rad)) ? Number(item.el.yaw_rad) : 0.0;
    const clippedCenter = rotateBoxPointZ([(x0 + x1) * 0.5, (y0 + y1) * 0.5, (z0 + z1) * 0.5], elCx, elCy, yaw);
    const cx = clippedCenter[0], cy = clippedCenter[1], cz = clippedCenter[2];
    const sx = Math.max(0.005, x1 - x0), sy = Math.max(0.005, y1 - y0), sz = Math.max(0.005, z1 - z0);
    const off = solidCount * 11;
    solidData[off] = cx; solidData[off + 1] = cy; solidData[off + 2] = cz;
    solidData[off + 3] = sx; solidData[off + 4] = sy; solidData[off + 5] = sz;
    solidData[off + 6] = yaw;
    solidData[off + 7] = rgb[0]; solidData[off + 8] = rgb[1]; solidData[off + 9] = rgb[2]; solidData[off + 10] = 1.0;
    solidCount += 1;

    // 3-tier LOD edge culling: always draw edges for selected/clipped, skip distant tiny edges in medium/low
    const screenPx = Math.max(sx, sy, sz) * state.cam.zoom;
    const drawEdge = isSel || item.wasClipped || (tier === 'high' && screenPx >= 4) || (tier === 'medium' && screenPx >= 18);
    if (drawEdge) {
      const edgeRgb = isSel ? [0.98, 0.75, 0.14] : (item.wasClipped ? [0.13, 0.83, 0.93] : [0.06, 0.09, 0.16]);
      const eOff = edgeCount * 11;
      edgeData[eOff] = cx; edgeData[eOff + 1] = cy; edgeData[eOff + 2] = cz;
      edgeData[eOff + 3] = sx; edgeData[eOff + 4] = sy; edgeData[eOff + 5] = sz;
      edgeData[eOff + 6] = yaw;
      edgeData[eOff + 7] = edgeRgb[0]; edgeData[eOff + 8] = edgeRgb[1]; edgeData[eOff + 9] = edgeRgb[2]; edgeData[eOff + 10] = isSel ? 1.0 : 0.7;
      edgeCount += 1;
    }
  }

  gl.useProgram(st.instProg);
  gl.uniform3f(st.iuTarget, state.cam.target[0], state.cam.target[1], state.cam.target[2]);
  gl.uniform1f(st.iuYaw, state.cam.yaw);
  gl.uniform1f(st.iuPitch, state.cam.pitch);
  gl.uniform1f(st.iuZoom, state.cam.zoom);
  gl.uniform2f(st.iuPan, state.cam.panX, state.cam.panY);
  gl.uniform2f(st.iuViewport, w, h);
  gl.uniform1f(st.iuDepthSpan, 40000.0);

  if (solidCount > 0) {
    gl.disable(gl.BLEND);
    gl.enable(gl.POLYGON_OFFSET_FILL);
    gl.polygonOffset(1.0, 1.0);
    gl.uniform1f(st.iuLit, 1.0);
    gl.bindVertexArray(st.instSolidVao);
    gl.bindBuffer(gl.ARRAY_BUFFER, st.instSolidVbo);
    gl.bufferData(gl.ARRAY_BUFFER, solidData.subarray(0, solidCount * 11), gl.DYNAMIC_DRAW);
    gl.drawArraysInstanced(gl.TRIANGLES, 0, 36, solidCount);
    drawCalls += 1;
    gl.disable(gl.POLYGON_OFFSET_FILL);
    gl.enable(gl.BLEND);
  }
  if (edgeCount > 0) {
    gl.uniform1f(st.iuLit, 0.0);
    gl.bindVertexArray(st.instEdgeVao);
    gl.bindBuffer(gl.ARRAY_BUFFER, st.instEdgeVbo);
    gl.bufferData(gl.ARRAY_BUFFER, edgeData.subarray(0, edgeCount * 11), gl.DYNAMIC_DRAW);
    gl.drawArraysInstanced(gl.LINES, 0, 24, edgeCount);
    drawCalls += 1;
  }

  // 2b. Phase 55 custom 3D meshes (curved walls, sloped walls/roofs, cantilevered slabs)
  if (customTriVerts.length > 0) {
    gl.useProgram(st.prog);
    gl.bindVertexArray(st.vao);
    gl.disable(gl.BLEND);
    gl.enable(gl.POLYGON_OFFSET_FILL);
    gl.polygonOffset(1.0, 1.0);
    gl.uniform1f(st.uLit, 1.0);
    gl.bindBuffer(gl.ARRAY_BUFFER, st.vbo);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(customTriVerts), gl.DYNAMIC_DRAW);
    gl.drawArrays(gl.TRIANGLES, 0, customTriVerts.length / 10);
    drawCalls += 1;
    gl.disable(gl.POLYGON_OFFSET_FILL);
    gl.enable(gl.BLEND);
  }
  if (customEdgeVerts.length > 0) {
    gl.useProgram(st.prog);
    gl.bindVertexArray(st.vao);
    gl.uniform1f(st.uLit, 0.0);
    gl.bindBuffer(gl.ARRAY_BUFFER, st.vbo);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(customEdgeVerts), gl.DYNAMIC_DRAW);
    gl.drawArrays(gl.LINES, 0, customEdgeVerts.length / 10);
    drawCalls += 1;
  }

  // 3. Scan-to-BIM point cloud samples (LOD-decimated stride: 1 / 2 / 4)
  const pcCb = document.getElementById('vis-pc');
  const pcStride = resolvePointCloudStride(tier);
  if (pcCb && pcCb.checked && state.scene && state.scene.point_cloud_samples_m) {
    const samples = state.scene.point_cloud_samples_m;
    const ptVerts = [];
    for (let i = 0; i < samples.length; i += pcStride) {
      const pt = samples[i];
      if (!pointInSectionBox(pt, state.sectionBox)) continue;
      ptVerts.push(pt[0], pt[1], pt[2], 0, 0, 1, 0.22, 0.74, 0.97, 0.95);
    }
    if (ptVerts.length > 0) {
      gl.useProgram(st.prog);
      gl.bindVertexArray(st.vao);
      gl.uniform1f(st.uLit, 0.0);
      gl.bindBuffer(gl.ARRAY_BUFFER, st.vbo);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(ptVerts), gl.DYNAMIC_DRAW);
      gl.drawArrays(gl.POINTS, 0, ptVerts.length / 10);
      drawCalls += 1;
    }
  }
  gl.bindVertexArray(null);
  state.lodStats = {
    tier,
    instanced: solidCount,
    customMeshes: customMeshCount,
    edges: edgeCount,
    drawCalls,
    streamedTotal: state.lodStats.streamedTotal || (solidCount + customMeshCount),
    pointCloudStride: state.lodStats.pointCloudStride || null,
    summary: state.lodStats.summary || null,
  };
  updateLodHudBadge();
  return true;
}

function clearWebGl2Canvas() {
  const st = state.glState;
  if (!st || st.lost) return;
  st.gl.clearColor(0, 0, 0, 0);
  st.gl.clear(st.gl.COLOR_BUFFER_BIT | st.gl.DEPTH_BUFFER_BIT);
}

function computeSnapTransform(el, rawMin, rawMax, origMin, mode) {
  const outMin = rawMin.slice();
  const outMax = rawMax.slice();
  const guides = [];
  const threshold = 0.18;
  const step = Math.max(0.05, Number(state.snapStep) || 0.25);

  if (state.snapEnabled && state.scene) {
    const others = state.scene.elements.filter(o => o.id !== el.id && isVisible(o));
    const axes = mode === 'scale' ? [0, 1] : [0, 1, 2];
    for (const axis of axes) {
      let snapped = false;
      let bestDist = threshold;
      let bestDelta = 0;
      let snapVal = null;
      let snapPeer = null;

      if (mode === 'scale') {
        const edge = outMax[axis];
        for (const o of others) {
          for (const target of [o.bbox_min_m[axis], o.bbox_max_m[axis]]) {
            const d = Math.abs(target - edge);
            if (d < bestDist) {
              bestDist = d;
              bestDelta = target - edge;
              snapVal = target;
              snapPeer = o;
              snapped = true;
            }
          }
        }
        if (snapped && (outMax[axis] + bestDelta - outMin[axis]) >= 0.05) {
          outMax[axis] += bestDelta;
        } else {
          const dim = Math.max(0.05, Math.min(500, Math.round((outMax[axis] - outMin[axis]) / step) * step));
          outMax[axis] = outMin[axis] + dim;
          snapped = false;
        }
      } else {
        const span = outMax[axis] - outMin[axis];
        for (const o of others) {
          for (const target of [o.bbox_min_m[axis], o.bbox_max_m[axis]]) {
            for (const edge of [outMin[axis], outMax[axis]]) {
              const d = Math.abs(target - edge);
              if (d < bestDist) {
                bestDist = d;
                bestDelta = target - edge;
                snapVal = target;
                snapPeer = o;
                snapped = true;
              }
            }
          }
        }
        if (snapped) {
          outMin[axis] += bestDelta;
          outMax[axis] = outMin[axis] + span;
        } else {
          const snappedMin = Math.round(outMin[axis] / step) * step;
          outMin[axis] = snappedMin;
          outMax[axis] = snappedMin + span;
        }
      }

      if (snapped && snapPeer && snapVal !== null) {
        const a = [
          axis === 0 ? snapVal : Math.min(outMin[0], snapPeer.bbox_min_m[0]) - 0.6,
          axis === 1 ? snapVal : Math.min(outMin[1], snapPeer.bbox_min_m[1]) - 0.6,
          axis === 2 ? snapVal : outMin[2],
        ];
        const b = [
          axis === 0 ? snapVal : Math.max(outMax[0], snapPeer.bbox_max_m[0]) + 0.6,
          axis === 1 ? snapVal : Math.max(outMax[1], snapPeer.bbox_max_m[1]) + 0.6,
          axis === 2 ? snapVal : Math.max(outMax[2], snapPeer.bbox_max_m[2]),
        ];
        guides.push({ a, b, axis, value: snapVal });
      }
    }
  }

  const tempDims = [];
  const dx = outMax[0] - outMin[0];
  const dy = outMax[1] - outMin[1];
  const dz = outMax[2] - outMin[2];
  tempDims.push({
    a: [outMin[0], outMin[1], outMax[2] + 0.15],
    b: [outMax[0], outMin[1], outMax[2] + 0.15],
    label: dx.toFixed(2) + ' m × ' + dy.toFixed(2) + ' m × ' + dz.toFixed(2) + ' m',
  });
  if (origMin) {
    const mx = outMin[0] - origMin[0];
    const my = outMin[1] - origMin[1];
    const mz = outMin[2] - origMin[2];
    if (Math.abs(mx) + Math.abs(my) + Math.abs(mz) > 0.005) {
      tempDims.push({
        a: [origMin[0], origMin[1], origMin[2]],
        b: [outMin[0], outMin[1], outMin[2]],
        label: 'Δ (' + (mx >= 0 ? '+' : '') + mx.toFixed(2) + ', ' + (my >= 0 ? '+' : '') + my.toFixed(2) + ', ' + (mz >= 0 ? '+' : '') + mz.toFixed(2) + ') m',
      });
    }
  }
  return { min: outMin, max: outMax, guides, tempDims };
}

function drawTemporaryDimensions(ctx, w, h) {
  if ((!state.snapGuides || state.snapGuides.length === 0) && (!state.tempDims || state.tempDims.length === 0)) {
    return;
  }
  ctx.save();
  ctx.font = 'bold 11px -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif';
  // Endpoint snap alignment guides
  ctx.strokeStyle = '#22d3ee';
  ctx.lineWidth = 1.4;
  ctx.setLineDash([4, 4]);
  for (const g of state.snapGuides) {
    const p0 = projectPoint(g.a, w, h);
    const p1 = projectPoint(g.b, w, h);
    ctx.beginPath();
    ctx.moveTo(p0[0], p0[1]);
    ctx.lineTo(p1[0], p1[1]);
    ctx.stroke();
  }
  ctx.setLineDash([]);
  // Temporary dimension callouts
  for (const td of state.tempDims) {
    const p0 = projectPoint(td.a, w, h);
    const p1 = projectPoint(td.b, w, h);
    ctx.strokeStyle = '#38bdf8';
    ctx.lineWidth = 1.6;
    ctx.beginPath();
    ctx.moveTo(p0[0], p0[1]);
    ctx.lineTo(p1[0], p1[1]);
    ctx.stroke();

    const midX = (p0[0] + p1[0]) * 0.5;
    const midY = (p0[1] + p1[1]) * 0.5 - 10;
    const tw = ctx.measureText(td.label).width;
    ctx.fillStyle = 'rgba(15,23,42,0.92)';
    ctx.strokeStyle = '#38bdf8';
    ctx.lineWidth = 1;
    ctx.fillRect(midX - tw * 0.5 - 5, midY - 9, tw + 10, 17);
    ctx.strokeRect(midX - tw * 0.5 - 5, midY - 9, tw + 10, 17);
    ctx.fillStyle = '#e0f2fe';
    ctx.fillText(td.label, midX - tw * 0.5, midY + 3);
  }
  ctx.restore();
}

function drawBcfPins(ctx, w, h) {
  state.renderedPins = [];
  if (!state.bcfPins || state.bcfPins.length === 0) return;
  ctx.save();
  ctx.font = 'bold 10px -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif';
  for (const pin of state.bcfPins) {
    if (!pin.pin_m) continue;
    const proj = projectPoint(pin.pin_m, w, h);
    const color = pinColorHex(pin);
    const isSel = pin.id === state.selectedPinId;
    ctx.fillStyle = color;
    ctx.strokeStyle = isSel ? '#ffffff' : '#0f1318';
    ctx.lineWidth = isSel ? 2.2 : 1.5;
    ctx.beginPath();
    ctx.arc(proj[0], proj[1] - 12, isSel ? 8.5 : 7, 0, Math.PI * 2);
    ctx.fill();
    ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(proj[0] - 4, proj[1] - 6);
    ctx.lineTo(proj[0] + 4, proj[1] - 6);
    ctx.lineTo(proj[0], proj[1]);
    ctx.closePath();
    ctx.fill();

    ctx.fillStyle = '#0f1318';
    ctx.fillText('!', proj[0] - 1.8, proj[1] - 8.5);

    const shortTitle = pin.title.length > 26 ? pin.title.slice(0, 25) + '…' : pin.title;
    const tw = ctx.measureText(shortTitle).width;
    ctx.fillStyle = 'rgba(15,19,24,0.88)';
    ctx.fillRect(proj[0] + 10, proj[1] - 20, tw + 8, 16);
    ctx.fillStyle = color;
    ctx.fillText(shortTitle, proj[0] + 14, proj[1] - 9);

    state.renderedPins.push({ id: pin.id, x: proj[0], y: proj[1] - 10, radius: 13, pin });
  }
  ctx.restore();
}

function hitTestBcfPin(mx, my) {
  for (let i = state.renderedPins.length - 1; i >= 0; i--) {
    const p = state.renderedPins[i];
    const dx = mx - p.x;
    const dy = my - p.y;
    if (dx * dx + dy * dy <= p.radius * p.radius) return p.pin;
  }
  return null;
}

function renderSingleOrtho(canvasId, kind) {
  const canvas = document.getElementById(canvasId);
  if (!canvas || !state.scene) return;
  const dpr = window.devicePixelRatio || 1;
  const w = canvas.clientWidth || 320;
  const h = canvas.clientHeight || 220;
  if (canvas.width !== Math.floor(w * dpr) || canvas.height !== Math.floor(h * dpr)) {
    canvas.width = Math.floor(w * dpr);
    canvas.height = Math.floor(h * dpr);
  }
  const ctx = canvas.getContext('2d');
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);

  const scale = Math.max(10, Math.min(w, h) / 14);
  const cx = w * 0.5;
  const cy = kind === 'plan' ? h * 0.5 : h * 0.78;
  const tx = state.cam.target[0];
  const ty = state.cam.target[1];

  const toScreen = (u, v) => {
    if (kind === 'plan') return [cx + (u - tx) * scale, cy - (v - ty) * scale];
    if (kind === 'section') return [cx + (u - tx) * scale, cy - v * scale];
    return [cx + (u - ty) * scale, cy - v * scale];
  };

  // Grid / Level datum lines
  ctx.strokeStyle = 'rgba(148,163,184,0.14)';
  ctx.lineWidth = 1;
  ctx.font = '10px -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif';
  if (kind === 'plan') {
    for (let i = -4; i <= 16; i += 2) {
      const [x0, y0] = toScreen(i, -4), [x1, y1] = toScreen(i, 16);
      ctx.beginPath(); ctx.moveTo(x0, y0); ctx.lineTo(x1, y1); ctx.stroke();
      const [a0, b0] = toScreen(-4, i), [a1, b1] = toScreen(16, i);
      ctx.beginPath(); ctx.moveTo(a0, b0); ctx.lineTo(a1, b1); ctx.stroke();
    }
  } else {
    for (let z = 0; z <= 8; z += 3.2) {
      const [, sy] = toScreen(0, z);
      ctx.beginPath(); ctx.moveTo(0, sy); ctx.lineTo(w, sy); ctx.stroke();
      ctx.fillStyle = '#64748b';
      ctx.fillText('L ' + z.toFixed(1) + 'm', 6, sy - 3);
    }
  }

  const selElem = state.selectedId != null
    ? state.scene.elements.find(e => e.id === state.selectedId)
    : null;
  const cutY = selElem ? (selElem.bbox_min_m[1] + selElem.bbox_max_m[1]) * 0.5 : ty;

  const hits = [];
  for (const el of state.scene.elements) {
    if (!isVisible(el)) continue;
    const clipped = clipAabbToSectionBox(el.bbox_min_m, el.bbox_max_m, state.sectionBox);
    if (!clipped) continue;
    const [cmin, cmax] = clipped;
    let u0, u1, v0, v1, isCut = false;
    if (kind === 'plan') {
      u0 = cmin[0]; u1 = cmax[0]; v0 = cmin[1]; v1 = cmax[1];
    } else if (kind === 'section') {
      u0 = cmin[0]; u1 = cmax[0]; v0 = cmin[2]; v1 = cmax[2];
      isCut = cmin[1] <= cutY + 1.5 && cmax[1] >= cutY - 1.5;
    } else {
      u0 = cmin[1]; u1 = cmax[1]; v0 = cmin[2]; v1 = cmax[2];
    }
    const [sx0, sy0] = toScreen(u0, v1);
    const [sx1, sy1] = toScreen(u1, v0);
    const rw = Math.max(2, sx1 - sx0);
    const rh = Math.max(2, sy1 - sy0);
    const isSel = el.id === state.selectedId;
    ctx.fillStyle = el.color_hex;
    ctx.globalAlpha = isSel ? 0.92 : (kind === 'section' ? (isCut ? 0.78 : 0.22) : 0.65);
    ctx.fillRect(sx0, sy0, rw, rh);
    ctx.globalAlpha = 1.0;
    ctx.strokeStyle = isSel ? '#fbbf24' : (kind === 'section' && isCut ? '#22d3ee' : 'rgba(226,232,240,0.45)');
    ctx.lineWidth = isSel ? 2.0 : (isCut ? 1.4 : 0.8);
    ctx.strokeRect(sx0, sy0, rw, rh);
    hits.push({ id: el.id, x: sx0, y: sy0, w: rw, h: rh });
  }
  state.orthoHits[kind] = hits;
  state.orthoMeta = state.orthoMeta || {};
  state.orthoMeta[kind] = { cx, cy, scale, tx, ty };

  // Draw BCF pins on synchronized ortho views and record hit targets
  state.orthoPinHits = state.orthoPinHits || {};
  const pinHits = [];
  for (const pin of state.bcfPins) {
    if (!pin.pin_m) continue;
    const [px, py] = kind === 'plan'
      ? toScreen(pin.pin_m[0], pin.pin_m[1])
      : (kind === 'section'
        ? toScreen(pin.pin_m[0], pin.pin_m[2])
        : toScreen(pin.pin_m[1], pin.pin_m[2]));
    const isSelPin = state.selectedPinId === pin.id;
    ctx.fillStyle = pinColorHex(pin);
    ctx.strokeStyle = isSelPin ? '#ffffff' : '#0f1318';
    ctx.lineWidth = isSelPin ? 2.2 : 1.4;
    ctx.beginPath();
    ctx.arc(px, py, isSelPin ? 6.5 : 5, 0, Math.PI * 2);
    ctx.fill();
    ctx.stroke();
    pinHits.push({ pin, x: px, y: py, r: 9 });
  }
  state.orthoPinHits[kind] = pinHits;

  // Phase 5: Interactive 2D Drafting live rubber-band preview + dimension badge
  if (state.draft2dStroke && state.draft2dStroke.kind === kind) {
    const st = state.draft2dStroke;
    const uMin = Math.min(st.startU, st.curU);
    const uMax = Math.max(st.startU, st.curU);
    const vMin = Math.min(st.startV, st.curV);
    const vMax = Math.max(st.startV, st.curV);
    const [p0x, p0y] = toScreen(uMin, vMax);
    const [p1x, p1y] = toScreen(uMax, vMin);
    const rw = Math.max(3, p1x - p0x);
    const rh = Math.max(3, p1y - p0y);
    ctx.save();
    ctx.fillStyle = 'rgba(34,211,238,0.22)';
    ctx.fillRect(p0x, p0y, rw, rh);
    ctx.strokeStyle = '#22d3ee';
    ctx.lineWidth = 2;
    ctx.setLineDash([5, 3]);
    ctx.strokeRect(p0x, p0y, rw, rh);
    ctx.setLineDash([]);
    const du = Math.abs(st.curU - st.startU);
    const dv = Math.abs(st.curV - st.startV);
    const dimText = state.draft2dCategory + ' ' + du.toFixed(2) + 'm × ' + dv.toFixed(2) + 'm';
    ctx.font = 'bold 11px -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif';
    const tw = ctx.measureText(dimText).width;
    const bx = Math.min(w - tw - 12, Math.max(6, p0x));
    const by = Math.max(20, p0y - 6);
    ctx.fillStyle = 'rgba(15,19,24,0.9)';
    ctx.fillRect(bx - 3, by - 12, tw + 8, 15);
    ctx.fillStyle = '#22d3ee';
    ctx.fillText(dimText, bx + 1, by - 1);
    ctx.restore();
  }
}

function snapOrthoScalar(v) {
  if (!state.snapEnabled) return v;
  const step = Math.max(0.05, Number(state.snapStep) || 0.25);
  return Math.round(v / step) * step;
}

function orthoScreenToWorld(kind, mx, my) {
  const meta = state.orthoMeta && state.orthoMeta[kind];
  if (!meta || !(meta.scale > 0)) return null;
  const uRaw = (kind === 'elev' ? meta.ty : meta.tx) + (mx - meta.cx) / meta.scale;
  const vRaw = (kind === 'plan' ? meta.ty : 0) + (meta.cy - my) / meta.scale;
  return [snapOrthoScalar(uRaw), snapOrthoScalar(vRaw)];
}

function updateDraft2dButton() {
  const btn = document.getElementById('btn-draft-2d');
  if (!btn) return;
  btn.classList.toggle('active-mode', state.draft2dMode);
  btn.textContent = state.draft2dMode ? 'Draft 2D: ON' : 'Draft 2D';
}

async function commitDraft2dStroke(stroke) {
  const cat = state.draft2dCategory || 'Wall';
  const fam = state.families.find(f => f.category === cat);
  const defDims = fam ? fam.default_dims_m : [3.0, 0.2, 3.0];
  const u0 = Math.min(stroke.startU, stroke.curU);
  const v0 = Math.min(stroke.startV, stroke.curV);
  const du = Math.abs(stroke.curU - stroke.startU);
  const dv = Math.abs(stroke.curV - stroke.startV);
  if (du < 0.05 && dv < 0.05) {
    setStatus('2D draft stroke too small — drag across a Plan/Section/Elevation pane');
    return;
  }
  const clampCoord = n => Math.max(-10000, Math.min(10000, n));
  const clampDim = n => Math.max(0.05, Math.min(500, n));
  let x = 0, y = 0, z = 0, dx = defDims[0], dy = defDims[1], dz = defDims[2];
  if (stroke.kind === 'plan') {
    x = clampCoord(u0);
    y = clampCoord(v0);
    z = 0.0;
    dx = clampDim(du >= 0.05 ? du : defDims[1]);
    dy = clampDim(dv >= 0.05 ? dv : defDims[1]);
    dz = clampDim(defDims[2]);
  } else if (stroke.kind === 'section') {
    x = clampCoord(u0);
    y = clampCoord(state.cam.target[1] - defDims[1] * 0.5);
    z = clampCoord(v0);
    dx = clampDim(du >= 0.05 ? du : defDims[0]);
    dy = clampDim(defDims[1]);
    dz = clampDim(dv >= 0.05 ? dv : defDims[2]);
  } else {
    x = clampCoord(state.cam.target[0] - defDims[0] * 0.5);
    y = clampCoord(u0);
    z = clampCoord(v0);
    dx = clampDim(defDims[0]);
    dy = clampDim(du >= 0.05 ? du : defDims[1]);
    dz = clampDim(dv >= 0.05 ? dv : defDims[2]);
  }
  const payload = {
    category: cat,
    x_m: x,
    y_m: y,
    z_m: z,
    length_x_m: dx,
    width_y_m: dy,
    height_z_m: dz,
  };
  if (fam) payload.type_id = fam.id;
  try {
    const created = await apiJson('/api/studio/elements', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    state.selectedId = created.id;
    await refreshAll();
    setStatus('Drafted ' + created.category + ' #' + created.id + ' (' + dx.toFixed(2) + '×' + dy.toFixed(2) + '×' + dz.toFixed(2) + 'm)');
  } catch (e) {
    setStatus('2D Draft failed: ' + e.message);
  }
}

function renderOrthoViews() {
  if (!state.splitView) return;
  renderSingleOrtho('view-plan', 'plan');
  renderSingleOrtho('view-section', 'section');
  renderSingleOrtho('view-elev', 'elev');
}

function render3d() {
  const canvas = document.getElementById('viewport');
  const dpr = window.devicePixelRatio || 1;
  const w = canvas.clientWidth || 800;
  const h = canvas.clientHeight || 600;
  if (canvas.width !== Math.floor(w * dpr) || canvas.height !== Math.floor(h * dpr)) {
    canvas.width = Math.floor(w * dpr);
    canvas.height = Math.floor(h * dpr);
  }
  const ctx = canvas.getContext('2d');
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);

  state.renderedQuads = [];
  if (!state.scene) {
    clearWebGl2Canvas();
    return;
  }

  const visibleClipped = [];
  for (const el of state.scene.elements) {
    if (!isVisible(el)) continue;
    const clipped = clipAabbToSectionBox(el.bbox_min_m, el.bbox_max_m, state.sectionBox);
    if (!clipped) continue;
    visibleClipped.push({ el, cmin: clipped[0], cmax: clipped[1], wasClipped: clipped[2] });
  }

  // Always compute sorted 2D pick quads so hit-testing works identically in WebGL2 & 2D modes
  const faces = [
    [0, 1, 2, 3, 0.72], [4, 5, 6, 7, 1.0],
    [0, 1, 5, 4, 0.85], [2, 3, 7, 6, 0.78],
    [1, 2, 6, 5, 0.92], [3, 0, 4, 7, 0.80],
  ];
  const drawList = [];
  for (const item of visibleClipped) {
    const tris = Array.isArray(item.el.mesh_triangles_m) && item.el.mesh_triangles_m.length > 0
      ? item.el.mesh_triangles_m
      : null;
    if (tris) {
      for (const rawTri of tris) {
        if (!Array.isArray(rawTri) || rawTri.length < 3) continue;
        const clippedTris = clipTriangleToSectionBox(rawTri, state.sectionBox);
        for (const tri of clippedTris) {
          const p0 = projectPoint(tri[0], w, h);
          const p1 = projectPoint(tri[1], w, h);
          const p2 = projectPoint(tri[2], w, h);
          const fd = (p0[2] + p1[2] + p2[2]) / 3;
          drawList.push({ el: item.el, quad: [p0, p1, p2], shade: 0.9, depth: fd, wasClipped: item.wasClipped });
        }
      }
      continue;
    }
    const [x0, y0, z0] = item.cmin;
    const [x1, y1, z1] = item.cmax;
    const elCx = (item.el.bbox_min_m[0] + item.el.bbox_max_m[0]) * 0.5;
    const elCy = (item.el.bbox_min_m[1] + item.el.bbox_max_m[1]) * 0.5;
    const yaw = Number.isFinite(Number(item.el.yaw_rad)) ? Number(item.el.yaw_rad) : 0.0;
    const pts = [
      [x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0],
      [x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1],
    ].map(p => projectPoint(rotateBoxPointZ(p, elCx, elCy, yaw), w, h));
    for (const f of faces) {
      const quad = [pts[f[0]], pts[f[1]], pts[f[2]], pts[f[3]]];
      const fd = (quad[0][2] + quad[1][2] + quad[2][2] + quad[3][2]) * 0.25;
      drawList.push({ el: item.el, quad, shade: f[4], depth: fd, wasClipped: item.wasClipped });
    }
  }
  drawList.sort((a, b) => a.depth - b.depth);
  for (const item of drawList) {
    state.renderedQuads.push({ id: item.el.id, quad: item.quad });
  }

  const usedGl = state.useWebGl && state.glState && !state.glState.lost
    ? renderWebGl2Scene(w, h, dpr, visibleClipped)
    : false;

  if (!usedGl) {
    const fbTier = resolveEffectiveLodTier(visibleClipped.length);
    state.lodStats = {
      tier: fbTier,
      instanced: visibleClipped.length,
      edges: visibleClipped.length,
      drawCalls: 1,
      streamedTotal: state.lodStats.streamedTotal || visibleClipped.length,
      pointCloudStride: state.lodStats.pointCloudStride || null,
      summary: state.lodStats.summary || null,
    };
    updateLodHudBadge();
    clearWebGl2Canvas();
    ctx.strokeStyle = 'rgba(148,163,184,0.12)';
    ctx.lineWidth = 1;
    for (let i = -4; i <= 16; i += 2) {
      const a = projectPoint([i, -4, 0], w, h), b = projectPoint([i, 16, 0], w, h);
      ctx.beginPath(); ctx.moveTo(a[0], a[1]); ctx.lineTo(b[0], b[1]); ctx.stroke();
      const c = projectPoint([-4, i, 0], w, h), d = projectPoint([16, i, 0], w, h);
      ctx.beginPath(); ctx.moveTo(c[0], c[1]); ctx.lineTo(d[0], d[1]); ctx.stroke();
    }
    for (const item of drawList) {
      const { el, quad, shade, wasClipped } = item;
      ctx.beginPath();
      ctx.moveTo(quad[0][0], quad[0][1]);
      for (let qi = 1; qi < quad.length; qi += 1) {
        ctx.lineTo(quad[qi][0], quad[qi][1]);
      }
      ctx.closePath();
      ctx.fillStyle = el.color_hex;
      ctx.globalAlpha = el.id === state.selectedId ? 0.95 : 0.72 * shade;
      ctx.fill();
      ctx.globalAlpha = 1.0;
      ctx.strokeStyle = el.id === state.selectedId
        ? '#fbbf24'
        : (wasClipped ? '#22d3ee' : 'rgba(15,23,42,0.55)');
      ctx.lineWidth = el.id === state.selectedId ? 1.8 : (wasClipped ? 1.1 : 0.75);
      ctx.stroke();
    }
    if (document.getElementById('vis-pc').checked && state.scene.point_cloud_samples_m) {
      const fbStride = resolvePointCloudStride(fbTier);
      const samples = state.scene.point_cloud_samples_m;
      ctx.fillStyle = '#38bdf8';
      for (let i = 0; i < samples.length; i += fbStride) {
        const pt = samples[i];
        if (!pointInSectionBox(pt, state.sectionBox)) continue;
        const p = projectPoint(pt, w, h);
        ctx.beginPath(); ctx.arc(p[0], p[1], 3, 0, Math.PI * 2); ctx.fill();
      }
    }
  }

  if (state.sectionBox && state.sectionBox.enabled) {
    drawWireBox(ctx, state.sectionBox.min_m, state.sectionBox.max_m, w, h, '#22d3ee');
    drawSectionBoxHandles(ctx, w, h);
  } else {
    state.sectionBoxHandles = [];
  }

  // Render interactive 3D transform gizmo handles on the selected element(s)
  state.gizmoHandles = [];
  if (state.scene) {
    const liveSelIds = getLiveSelectedIds();
    const selElems = liveSelIds
      .map(id => state.scene.elements.find(el => el.id === id))
      .filter(el => el && isVisible(el));
    if (selElems.length > 0) {
      drawTransformGizmo(ctx, selElems, w, h);
    }
  }

  // Render Revit-style Window/Crossing marquee selection overlay if active
  drawMarqueeOverlay(ctx);

  // Render snap alignment guides & live temporary dimension callouts
  drawTemporaryDimensions(ctx, w, h);

  // Render 3D BCF clash & coordination pins
  drawBcfPins(ctx, w, h);

  // Render highlighted Phase 6 clash intersection centroid marker
  if (state.highlightedClash && Array.isArray(state.highlightedClash.centroid_m)) {
    const hc = state.highlightedClash;
    const p2 = projectPoint(hc.centroid_m, w, h);
    ctx.save();
    ctx.strokeStyle = hc.severity === 'Hard' ? '#ef4444' : '#f59e0b';
    ctx.fillStyle = hc.severity === 'Hard' ? 'rgba(239,68,68,0.28)' : 'rgba(245,158,11,0.28)';
    ctx.lineWidth = 2.5;
    ctx.beginPath();
    ctx.arc(p2[0], p2[1], 14, 0, Math.PI * 2);
    ctx.fill();
    ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(p2[0] - 18, p2[1]);
    ctx.lineTo(p2[0] + 18, p2[1]);
    ctx.moveTo(p2[0], p2[1] - 18);
    ctx.lineTo(p2[0], p2[1] + 18);
    ctx.stroke();
    ctx.font = 'bold 11px -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif';
    const label = hc.severity.toUpperCase() + ' CLASH ' + hc.clash_key;
    const tw = ctx.measureText(label).width;
    ctx.fillStyle = 'rgba(15,19,24,0.92)';
    ctx.fillRect(p2[0] + 16, p2[1] - 10, tw + 10, 18);
    ctx.fillStyle = hc.severity === 'Hard' ? '#fca5a5' : '#fcd34d';
    ctx.fillText(label, p2[0] + 21, p2[1] + 3);
    ctx.restore();
  }

  // Render live remote collaborator 3D cursors & workset badges
  if (state.collab && state.collab.presence) {
    ctx.font = '11px -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif';
    for (const p of state.collab.presence) {
      if (!p.cursor_m) continue;
      const proj = projectPoint(p.cursor_m, w, h);
      ctx.save();
      ctx.fillStyle = p.color_hex;
      ctx.strokeStyle = '#0f1318';
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      ctx.moveTo(proj[0], proj[1] - 7);
      ctx.lineTo(proj[0] + 6, proj[1]);
      ctx.lineTo(proj[0], proj[1] + 7);
      ctx.lineTo(proj[0] - 6, proj[1]);
      ctx.closePath();
      ctx.fill();
      ctx.stroke();
      const label = p.user + (p.active_workset ? ' [' + p.active_workset + ']' : '');
      const tw = ctx.measureText(label).width;
      ctx.fillStyle = 'rgba(15,19,24,0.85)';
      ctx.fillRect(proj[0] + 9, proj[1] - 9, tw + 8, 16);
      ctx.fillStyle = p.color_hex;
      ctx.fillText(label, proj[0] + 13, proj[1] + 3);
      ctx.restore();
    }
  }

  // Keep synchronized Plan / Section / Elevation panes updated
  renderOrthoViews();
}

function drawTransformGizmo(ctx, selElemsInput, w, h) {
  const selElems = Array.isArray(selElemsInput) ? selElemsInput : [selElemsInput];
  if (!selElems.length) return;
  let sx = 0, sy = 0, sz = 0;
  for (const e of selElems) {
    sx += (e.bbox_min_m[0] + e.bbox_max_m[0]) * 0.5;
    sy += (e.bbox_min_m[1] + e.bbox_max_m[1]) * 0.5;
    sz += (e.bbox_min_m[2] + e.bbox_max_m[2]) * 0.5;
  }
  const cx = sx / selElems.length;
  const cy = sy / selElems.length;
  const cz = sz / selElems.length;
  const origin = [cx, cy, cz];
  const o2 = projectPoint(origin, w, h);
  const armLen = Math.max(1.2, Math.min(3.5, 48 / Math.max(8, state.cam.zoom)));

  const axes = [
    { kind: 'x', vec: [1, 0, 0], color: '#ef4444', label: 'X' },
    { kind: 'y', vec: [0, 1, 0], color: '#22c55e', label: 'Y' },
    { kind: 'z', vec: [0, 0, 1], color: '#3b82f6', label: 'Z' },
  ];
  ctx.save();
  ctx.font = 'bold 11px -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif';
  for (const ax of axes) {
    const tipWorld = [origin[0] + ax.vec[0] * armLen, origin[1] + ax.vec[1] * armLen, origin[2] + ax.vec[2] * armLen];
    const t2 = projectPoint(tipWorld, w, h);
    const active = state.hoveredGizmo === ax.kind || (state.drag && state.drag.gizmo === ax.kind);
    ctx.strokeStyle = ax.color;
    ctx.lineWidth = active ? 3.5 : 2.2;
    ctx.beginPath();
    ctx.moveTo(o2[0], o2[1]);
    ctx.lineTo(t2[0], t2[1]);
    ctx.stroke();

    ctx.fillStyle = active ? '#ffffff' : ax.color;
    ctx.strokeStyle = '#0f1318';
    ctx.lineWidth = 1.5;
    ctx.beginPath();
    ctx.arc(t2[0], t2[1], active ? 8 : 6.5, 0, Math.PI * 2);
    ctx.fill();
    ctx.stroke();

    ctx.fillStyle = active ? ax.color : '#ffffff';
    ctx.fillText(ax.label, t2[0] - 3.5, t2[1] + 3.5);
    state.gizmoHandles.push({
      kind: ax.kind,
      x: t2[0],
      y: t2[1],
      radius: 12,
      vec: ax.vec,
      origin,
    });
  }

  // Interactive 3D Yaw Rotation Ring (XY plane around selection centroid)
  const rotRadius = armLen * 0.85;
  const rActive = state.hoveredGizmo === 'rot-z' || (state.drag && state.drag.gizmo === 'rot-z');
  ctx.strokeStyle = rActive ? '#e9d5ff' : '#a855f7';
  ctx.lineWidth = rActive ? 3.0 : 1.8;
  ctx.beginPath();
  for (let i = 0; i <= 36; i++) {
    const a = (i / 36) * Math.PI * 2;
    const rp = projectPoint([cx + Math.cos(a) * rotRadius, cy + Math.sin(a) * rotRadius, cz], w, h);
    if (i === 0) ctx.moveTo(rp[0], rp[1]);
    else ctx.lineTo(rp[0], rp[1]);
  }
  ctx.stroke();
  const handleAngle = state.drag && state.drag.gizmo === 'rot-z' ? (state.drag.appliedYawRad || 0) + Math.PI * 0.25 : Math.PI * 0.25;
  const rHandleWorld = [cx + Math.cos(handleAngle) * rotRadius, cy + Math.sin(handleAngle) * rotRadius, cz];
  const r2 = projectPoint(rHandleWorld, w, h);
  ctx.fillStyle = rActive ? '#ffffff' : '#a855f7';
  ctx.strokeStyle = '#0f1318';
  ctx.lineWidth = 1.5;
  ctx.beginPath();
  ctx.arc(r2[0], r2[1], rActive ? 8.5 : 7, 0, Math.PI * 2);
  ctx.fill();
  ctx.stroke();
  ctx.fillStyle = rActive ? '#7e22ce' : '#ffffff';
  ctx.fillText('R', r2[0] - 3.5, r2[1] + 3.5);
  state.gizmoHandles.push({
    kind: 'rot-z',
    x: r2[0],
    y: r2[1],
    radius: 13,
    vec: [0, 0, 1],
    origin,
  });

  // Corner resize grip ("S") when a single element is selected
  if (selElems.length === 1) {
    const el = selElems[0];
    const elCx = (el.bbox_min_m[0] + el.bbox_max_m[0]) * 0.5;
    const elCy = (el.bbox_min_m[1] + el.bbox_max_m[1]) * 0.5;
    const cornerWorld = rotateBoxPointZ(
      [el.bbox_max_m[0], el.bbox_max_m[1], el.bbox_max_m[2]],
      elCx,
      elCy,
      Number(el.yaw_rad) || 0,
    );
    const c2 = projectPoint(cornerWorld, w, h);
    const sActive = state.hoveredGizmo === 'scale' || (state.drag && state.drag.gizmo === 'scale');
    ctx.fillStyle = sActive ? '#ffffff' : '#f59e0b';
    ctx.strokeStyle = '#0f1318';
    ctx.lineWidth = 1.5;
    ctx.beginPath();
    ctx.moveTo(c2[0], c2[1] - 8);
    ctx.lineTo(c2[0] + 8, c2[1]);
    ctx.lineTo(c2[0], c2[1] + 8);
    ctx.lineTo(c2[0] - 8, c2[1]);
    ctx.closePath();
    ctx.fill();
    ctx.stroke();
    ctx.fillStyle = '#0f1318';
    ctx.fillText('S', c2[0] - 3.5, c2[1] + 3.5);
    state.gizmoHandles.push({
      kind: 'scale',
      x: c2[0],
      y: c2[1],
      radius: 13,
      vec: [1, 1, 0],
      origin: cornerWorld,
    });
  }
  ctx.restore();
}

function hitTestGizmoHandle(mx, my) {
  for (let i = state.gizmoHandles.length - 1; i >= 0; i--) {
    const g = state.gizmoHandles[i];
    const dx = mx - g.x;
    const dy = my - g.y;
    if (dx * dx + dy * dy <= g.radius * g.radius) {
      return g;
    }
  }
  return null;
}

function bindEvents() {
  for (const btn of document.querySelectorAll('[data-export-kind]')) {
    btn.addEventListener('click', () => downloadExport(btn.dataset.exportKind, btn.dataset.exportFilename));
  }
  const importInput = document.getElementById('import-file-input');
  document.getElementById('btn-import-file').addEventListener('click', () => {
    if (importInput) importInput.click();
  });
  if (importInput) {
    importInput.addEventListener('change', () => {
      if (importInput.files && importInput.files[0]) {
        importBimFile(importInput.files[0]);
        importInput.value = '';
      }
    });
  }
  const vpWrap = document.querySelector('.viewport-wrap');
  if (vpWrap) {
    vpWrap.addEventListener('dragover', e => {
      e.preventDefault();
      vpWrap.classList.add('drop-active');
    });
    vpWrap.addEventListener('dragleave', e => {
      if (!e.relatedTarget || !vpWrap.contains(e.relatedTarget)) {
        vpWrap.classList.remove('drop-active');
      }
    });
    vpWrap.addEventListener('drop', e => {
      e.preventDefault();
      vpWrap.classList.remove('drop-active');
      if (e.dataTransfer && e.dataTransfer.files && e.dataTransfer.files[0]) {
        importBimFile(e.dataTransfer.files[0]);
      }
    });
  }
  const newProjBtn = document.getElementById('btn-new-project');
  if (newProjBtn) newProjBtn.addEventListener('click', openResetSceneModal);
  const resetCancelBtn = document.getElementById('btn-reset-cancel');
  if (resetCancelBtn) resetCancelBtn.addEventListener('click', closeResetSceneModal);
  const resetConfirmBtn = document.getElementById('btn-reset-confirm');
  if (resetConfirmBtn) resetConfirmBtn.addEventListener('click', confirmResetScene);
  const resetNameInp = document.getElementById('reset-project-name');
  if (resetNameInp) {
    resetNameInp.addEventListener('keydown', e => {
      if (e.key === 'Enter') {
        e.preventDefault();
        confirmResetScene();
      }
    });
  }
  const delSelBtn = document.getElementById('btn-delete-selected');
  if (delSelBtn) {
    delSelBtn.addEventListener('click', () => {
      deleteActiveSelection();
    });
  }
  const dupSelBtn = document.getElementById('btn-duplicate-selected');
  if (dupSelBtn) dupSelBtn.addEventListener('click', openDuplicateModal);
  const dupCancelBtn = document.getElementById('btn-dup-cancel');
  if (dupCancelBtn) dupCancelBtn.addEventListener('click', closeDuplicateModal);
  const dupConfirmBtn = document.getElementById('btn-dup-confirm');
  if (dupConfirmBtn) dupConfirmBtn.addEventListener('click', confirmDuplicateElements);
  const mirSelBtn = document.getElementById('btn-mirror-selected');
  if (mirSelBtn) mirSelBtn.addEventListener('click', openMirrorModal);
  const mirAxisSel = document.getElementById('mirror-axis');
  if (mirAxisSel) mirAxisSel.addEventListener('change', syncMirrorAxisFields);
  const mirModalEl = document.getElementById('mirror-modal');
  if (mirModalEl) mirModalEl.addEventListener('click', e => { if (e.target === mirModalEl) closeMirrorModal(); });
  const mirCancelBtn = document.getElementById('btn-mirror-cancel');
  if (mirCancelBtn) mirCancelBtn.addEventListener('click', closeMirrorModal);
  const mirConfirmBtn = document.getElementById('btn-mirror-confirm');
  if (mirConfirmBtn) mirConfirmBtn.addEventListener('click', confirmMirrorElements);
  const tfSelBtn = document.getElementById('btn-transform-selected');
  if (tfSelBtn) tfSelBtn.addEventListener('click', openTransformModal);
  const tfModalEl = document.getElementById('transform-modal');
  if (tfModalEl) tfModalEl.addEventListener('click', e => { if (e.target === tfModalEl) closeTransformModal(); });
  const tfCancelBtn = document.getElementById('btn-tf-cancel');
  if (tfCancelBtn) tfCancelBtn.addEventListener('click', closeTransformModal);
  const tfConfirmBtn = document.getElementById('btn-tf-confirm');
  if (tfConfirmBtn) tfConfirmBtn.addEventListener('click', confirmTransformElements);
  const pinSelBtn = document.getElementById('btn-pin-selected');
  if (pinSelBtn) pinSelBtn.addEventListener('click', () => setSelectedPinned(true));
  const unpinSelBtn = document.getElementById('btn-unpin-selected');
  if (unpinSelBtn) unpinSelBtn.addEventListener('click', () => setSelectedPinned(false));
  const alignSelBtn = document.getElementById('btn-align-selected');
  if (alignSelBtn) alignSelBtn.addEventListener('click', openAlignModal);
  const alignModalEl = document.getElementById('align-modal');
  if (alignModalEl) alignModalEl.addEventListener('click', e => { if (e.target === alignModalEl) closeAlignModal(); });
  const alignCancelBtn = document.getElementById('btn-align-cancel');
  if (alignCancelBtn) alignCancelBtn.addEventListener('click', closeAlignModal);
  const alignConfirmBtn = document.getElementById('btn-align-confirm');
  if (alignConfirmBtn) alignConfirmBtn.addEventListener('click', confirmAlignElements);
  const alignModeSel = document.getElementById('align-mode');
  if (alignModeSel) alignModeSel.addEventListener('change', syncAlignRefInputState);
  const matchSelBtn = document.getElementById('btn-match-type-selected');
  if (matchSelBtn) matchSelBtn.addEventListener('click', openMatchTypeModal);
  const matchModalEl = document.getElementById('match-type-modal');
  if (matchModalEl) matchModalEl.addEventListener('click', e => { if (e.target === matchModalEl) closeMatchTypeModal(); });
  const matchCancelBtn = document.getElementById('btn-match-cancel');
  if (matchCancelBtn) matchCancelBtn.addEventListener('click', closeMatchTypeModal);
  const matchConfirmBtn = document.getElementById('btn-match-confirm');
  if (matchConfirmBtn) matchConfirmBtn.addEventListener('click', confirmMatchTypeElements);
  const splitSelBtn = document.getElementById('btn-split-selected');
  if (splitSelBtn) splitSelBtn.addEventListener('click', openSplitModal);
  const splitModalEl = document.getElementById('split-modal');
  if (splitModalEl) splitModalEl.addEventListener('click', e => { if (e.target === splitModalEl) closeSplitModal(); });
  const splitCancelBtn = document.getElementById('btn-split-cancel');
  if (splitCancelBtn) splitCancelBtn.addEventListener('click', closeSplitModal);
  const splitConfirmBtn = document.getElementById('btn-split-confirm');
  if (splitConfirmBtn) splitConfirmBtn.addEventListener('click', confirmSplitElement);
  const offsetSelBtn = document.getElementById('btn-offset-selected');
  if (offsetSelBtn) offsetSelBtn.addEventListener('click', openOffsetModal);
  const offsetModalEl = document.getElementById('offset-modal');
  if (offsetModalEl) offsetModalEl.addEventListener('click', e => { if (e.target === offsetModalEl) closeOffsetModal(); });
  const offsetCancelBtn = document.getElementById('btn-offset-cancel');
  if (offsetCancelBtn) offsetCancelBtn.addEventListener('click', closeOffsetModal);
  const offsetConfirmBtn = document.getElementById('btn-offset-confirm');
  if (offsetConfirmBtn) offsetConfirmBtn.addEventListener('click', confirmOffsetElements);
  const groupSelBtn = document.getElementById('btn-group-selected');
  if (groupSelBtn) groupSelBtn.addEventListener('click', openGroupModal);
  const groupModalEl = document.getElementById('group-modal');
  if (groupModalEl) groupModalEl.addEventListener('click', e => { if (e.target === groupModalEl) closeGroupModal(); });
  const groupCancelBtn = document.getElementById('btn-group-cancel');
  if (groupCancelBtn) groupCancelBtn.addEventListener('click', closeGroupModal);
  const groupConfirmBtn = document.getElementById('btn-group-confirm');
  if (groupConfirmBtn) groupConfirmBtn.addEventListener('click', confirmGroupElements);
  const ungroupSelBtn = document.getElementById('btn-ungroup-selected');
  if (ungroupSelBtn) ungroupSelBtn.addEventListener('click', ungroupActiveSelection);
  const trimSelBtn = document.getElementById('btn-trim-corner-selected');
  if (trimSelBtn) trimSelBtn.addEventListener('click', trimCornerActiveSelection);
  const radialSelBtn = document.getElementById('btn-radial-array-selected');
  if (radialSelBtn) radialSelBtn.addEventListener('click', openRadialArrayModal);
  const radialModalEl = document.getElementById('radial-array-modal');
  if (radialModalEl) radialModalEl.addEventListener('click', e => { if (e.target === radialModalEl) closeRadialArrayModal(); });
  const radialCancelBtn = document.getElementById('btn-radial-cancel');
  if (radialCancelBtn) radialCancelBtn.addEventListener('click', closeRadialArrayModal);
  const radialConfirmBtn = document.getElementById('btn-radial-confirm');
  if (radialConfirmBtn) radialConfirmBtn.addEventListener('click', confirmRadialArray);
  const scaleSelBtn = document.getElementById('btn-scale-selected');
  if (scaleSelBtn) scaleSelBtn.addEventListener('click', openScaleModal);
  const scaleModalEl = document.getElementById('scale-modal');
  if (scaleModalEl) scaleModalEl.addEventListener('click', e => { if (e.target === scaleModalEl) closeScaleModal(); });
  const scaleCancelBtn = document.getElementById('btn-scale-cancel');
  if (scaleCancelBtn) scaleCancelBtn.addEventListener('click', closeScaleModal);
  const scaleConfirmBtn = document.getElementById('btn-scale-confirm');
  if (scaleConfirmBtn) scaleConfirmBtn.addEventListener('click', confirmScaleElements);
  const csSelBtn = document.getElementById('btn-create-similar-selected');
  if (csSelBtn) csSelBtn.addEventListener('click', openCreateSimilarModal);
  const csModalEl = document.getElementById('create-similar-modal');
  if (csModalEl) csModalEl.addEventListener('click', e => { if (e.target === csModalEl) closeCreateSimilarModal(); });
  const csCancelBtn = document.getElementById('btn-cs-cancel');
  if (csCancelBtn) csCancelBtn.addEventListener('click', closeCreateSimilarModal);
  const csConfirmBtn = document.getElementById('btn-cs-confirm');
  if (csConfirmBtn) csConfirmBtn.addEventListener('click', confirmCreateSimilar);
  const tbSelBtn = document.getElementById('btn-trim-boundary-selected');
  if (tbSelBtn) tbSelBtn.addEventListener('click', trimBoundaryActiveSelection);
  const hideSelBtn = document.getElementById('btn-hide-selected');
  if (hideSelBtn) hideSelBtn.addEventListener('click', () => applyVisibilityAction('hide'));
  const isoSelBtn = document.getElementById('btn-isolate-selected');
  if (isoSelBtn) isoSelBtn.addEventListener('click', () => applyVisibilityAction('isolate'));
  const resetVisBtn = document.getElementById('btn-reset-visibility');
  if (resetVisBtn) resetVisBtn.addEventListener('click', () => applyVisibilityAction('reset'));
  const saBtn = document.getElementById('btn-select-similar');
  if (saBtn) saBtn.addEventListener('click', selectSimilarActiveSelection);
  const pasteLvlsBtn = document.getElementById('btn-paste-levels-selected');
  if (pasteLvlsBtn) pasteLvlsBtn.addEventListener('click', openPasteLevelsModal);
  const pasteLvlsModalEl = document.getElementById('paste-levels-modal');
  if (pasteLvlsModalEl) pasteLvlsModalEl.addEventListener('click', e => { if (e.target === pasteLvlsModalEl) closePasteLevelsModal(); });
  const pasteLvlsCancelBtn = document.getElementById('btn-paste-levels-cancel');
  if (pasteLvlsCancelBtn) pasteLvlsCancelBtn.addEventListener('click', closePasteLevelsModal);
  const pasteLvlsConfirmBtn = document.getElementById('btn-paste-levels-confirm');
  if (pasteLvlsConfirmBtn) pasteLvlsConfirmBtn.addEventListener('click', confirmPasteLevels);
  const selSetsBtn = document.getElementById('btn-selection-sets');
  if (selSetsBtn) selSetsBtn.addEventListener('click', openSelectionSetsModal);
  const selSetsModalEl = document.getElementById('selection-sets-modal');
  if (selSetsModalEl) selSetsModalEl.addEventListener('click', e => { if (e.target === selSetsModalEl) closeSelectionSetsModal(); });
  const selSetsCloseBtn = document.getElementById('btn-sel-sets-close');
  if (selSetsCloseBtn) selSetsCloseBtn.addEventListener('click', closeSelectionSetsModal);
  const selSetSaveBtn = document.getElementById('btn-sel-set-save');
  if (selSetSaveBtn) selSetSaveBtn.addEventListener('click', saveCurrentSelectionSet);
  const eodBtn = document.getElementById('btn-override-graphics');
  if (eodBtn) eodBtn.addEventListener('click', openOverrideGraphicsModal);
  const eodModalEl = document.getElementById('override-graphics-modal');
  if (eodModalEl) eodModalEl.addEventListener('click', e => { if (e.target === eodModalEl) closeOverrideGraphicsModal(); });
  const eodCancelBtn = document.getElementById('btn-eod-cancel');
  if (eodCancelBtn) eodCancelBtn.addEventListener('click', closeOverrideGraphicsModal);
  const eodApplyBtn = document.getElementById('btn-eod-apply');
  if (eodApplyBtn) eodApplyBtn.addEventListener('click', () => submitOverrideGraphics(false));
  const eodClearBtn = document.getElementById('btn-eod-clear');
  if (eodClearBtn) eodClearBtn.addEventListener('click', () => submitOverrideGraphics(true));
  const bxBtn = document.getElementById('btn-selection-box-bx');
  if (bxBtn) bxBtn.addEventListener('click', fitSelectionBoxBx);
  const vfBtn = document.getElementById('btn-view-filters');
  if (vfBtn) vfBtn.addEventListener('click', openViewFiltersModal);
  const vfModalEl = document.getElementById('view-filters-modal');
  if (vfModalEl) vfModalEl.addEventListener('click', e => { if (e.target === vfModalEl) closeViewFiltersModal(); });
  const vfCloseBtn = document.getElementById('btn-vf-close');
  if (vfCloseBtn) vfCloseBtn.addEventListener('click', closeViewFiltersModal);
  const vfSaveBtn = document.getElementById('btn-vf-save');
  if (vfSaveBtn) vfSaveBtn.addEventListener('click', saveViewFilter);
  const laBtn = document.getElementById('btn-linear-array');
  if (laBtn) laBtn.addEventListener('click', openLinearArrayModal);
  const laModalEl = document.getElementById('linear-array-modal');
  if (laModalEl) laModalEl.addEventListener('click', e => { if (e.target === laModalEl) closeLinearArrayModal(); });
  const laCancelBtn = document.getElementById('btn-la-cancel');
  if (laCancelBtn) laCancelBtn.addEventListener('click', closeLinearArrayModal);
  const laApplyBtn = document.getElementById('btn-la-apply');
  if (laApplyBtn) laApplyBtn.addEventListener('click', submitLinearArray);
  const tgBtn = document.getElementById('btn-tag-all');
  if (tgBtn) tgBtn.addEventListener('click', openTagAllModal);
  const tgModalEl = document.getElementById('tag-all-modal');
  if (tgModalEl) tgModalEl.addEventListener('click', e => { if (e.target === tgModalEl) closeTagAllModal(); });
  const tgCloseBtn = document.getElementById('btn-tg-close');
  if (tgCloseBtn) tgCloseBtn.addEventListener('click', closeTagAllModal);
  const tgApplyBtn = document.getElementById('btn-tg-apply');
  if (tgApplyBtn) tgApplyBtn.addEventListener('click', submitTagAll);
  const diBtn = document.getElementById('btn-measure-di');
  if (diBtn) diBtn.addEventListener('click', measureSelectedReferencesDi);
  const docBtn = document.getElementById('btn-doc-tools');
  if (docBtn) docBtn.addEventListener('click', openDocToolsModal);
  const docModalEl = document.getElementById('doc-tools-modal');
  if (docModalEl) docModalEl.addEventListener('click', e => { if (e.target === docModalEl) closeDocToolsModal(); });
  const docCloseBtn = document.getElementById('btn-doc-close');
  if (docCloseBtn) docCloseBtn.addEventListener('click', closeDocToolsModal);
  const docAddSpotBtn = document.getElementById('btn-doc-add-spot');
  if (docAddSpotBtn) docAddSpotBtn.addEventListener('click', submitDocAddSpot);
  const docAddRevBtn = document.getElementById('btn-doc-add-rev');
  if (docAddRevBtn) docAddRevBtn.addEventListener('click', submitDocAddRevision);
  const docAddCalloutBtn = document.getElementById('btn-doc-add-callout');
  if (docAddCalloutBtn) docAddCalloutBtn.addEventListener('click', submitDocAddCallout);
  const dnBtn = document.getElementById('btn-datum-notes');
  if (dnBtn) dnBtn.addEventListener('click', openDatumNotesModal);
  const dnModalEl = document.getElementById('datum-notes-modal');
  if (dnModalEl) dnModalEl.addEventListener('click', e => { if (e.target === dnModalEl) closeDatumNotesModal(); });
  const dnCloseBtn = document.getElementById('btn-dn-close');
  if (dnCloseBtn) dnCloseBtn.addEventListener('click', closeDatumNotesModal);
  const dnAddRpBtn = document.getElementById('btn-dn-add-rp');
  if (dnAddRpBtn) dnAddRpBtn.addEventListener('click', submitDnAddRefPlane);
  const dnAddTnBtn = document.getElementById('btn-dn-add-tn');
  if (dnAddTnBtn) dnAddTnBtn.addEventListener('click', submitDnAddTextNote);
  const dnAddMlBtn = document.getElementById('btn-dn-add-ml');
  if (dnAddMlBtn) dnAddMlBtn.addEventListener('click', submitDnAddMatchline);
  const dtBtn = document.getElementById('btn-detail-tools');
  if (dtBtn) dtBtn.addEventListener('click', openDetailToolsModal);
  const dtModalEl = document.getElementById('detail-tools-modal');
  if (dtModalEl) dtModalEl.addEventListener('click', e => { if (e.target === dtModalEl) closeDetailToolsModal(); });
  const dtCloseBtn = document.getElementById('btn-dt-close');
  if (dtCloseBtn) dtCloseBtn.addEventListener('click', closeDetailToolsModal);
  const dtAddFrBtn = document.getElementById('btn-dt-add-fr');
  if (dtAddFrBtn) dtAddFrBtn.addEventListener('click', submitDtAddFilledRegion);
  const dtAddDlBtn = document.getElementById('btn-dt-add-dl');
  if (dtAddDlBtn) dtAddDlBtn.addEventListener('click', submitDtAddDetailLine);
  const dtAddKnBtn = document.getElementById('btn-dt-add-kn');
  if (dtAddKnBtn) dtAddKnBtn.addEventListener('click', submitDtAddKeynote);
  const spBtn = document.getElementById('btn-spatial-tools');
  if (spBtn) spBtn.addEventListener('click', openSpatialToolsModal);
  const spModalEl = document.getElementById('spatial-tools-modal');
  if (spModalEl) spModalEl.addEventListener('click', e => { if (e.target === spModalEl) closeSpatialToolsModal(); });
  const spCloseBtn = document.getElementById('btn-sp-close');
  if (spCloseBtn) spCloseBtn.addEventListener('click', closeSpatialToolsModal);
  const spAddRsBtn = document.getElementById('btn-sp-add-rs');
  if (spAddRsBtn) spAddRsBtn.addEventListener('click', submitSpAddRoomSeparation);
  const spAddAbBtn = document.getElementById('btn-sp-add-ab');
  if (spAddAbBtn) spAddAbBtn.addEventListener('click', submitSpAddAreaBoundary);
  const spAddCsBtn = document.getElementById('btn-sp-add-cs');
  if (spAddCsBtn) spAddCsBtn.addEventListener('click', submitSpAddColorScheme);
  const opBtn = document.getElementById('btn-openings-tools');
  if (opBtn) opBtn.addEventListener('click', openOpeningsToolsModal);
  const opModalEl = document.getElementById('openings-tools-modal');
  if (opModalEl) opModalEl.addEventListener('click', e => { if (e.target === opModalEl) closeOpeningsToolsModal(); });
  const opCloseBtn = document.getElementById('btn-op-close');
  if (opCloseBtn) opCloseBtn.addEventListener('click', closeOpeningsToolsModal);
  const opAddShBtn = document.getElementById('btn-op-add-sh');
  if (opAddShBtn) opAddShBtn.addEventListener('click', submitOpAddShaft);
  const opAddWoBtn = document.getElementById('btn-op-add-wo');
  if (opAddWoBtn) opAddWoBtn.addEventListener('click', submitOpAddWall);
  const opAddFoBtn = document.getElementById('btn-op-add-fo');
  if (opAddFoBtn) opAddFoBtn.addEventListener('click', submitOpAddFloor);
  const faBtn = document.getElementById('btn-facade-tools');
  if (faBtn) faBtn.addEventListener('click', openFacadeToolsModal);
  const faModalEl = document.getElementById('facade-tools-modal');
  if (faModalEl) faModalEl.addEventListener('click', e => { if (e.target === faModalEl) closeFacadeToolsModal(); });
  const faCloseBtn = document.getElementById('btn-fa-close');
  if (faCloseBtn) faCloseBtn.addEventListener('click', closeFacadeToolsModal);
  const faAddCgBtn = document.getElementById('btn-fa-add-cg');
  if (faAddCgBtn) faAddCgBtn.addEventListener('click', submitFaAddCurtainGrid);
  const faAddCmBtn = document.getElementById('btn-fa-add-cm');
  if (faAddCmBtn) faAddCmBtn.addEventListener('click', submitFaAddMullion);
  const faAddWsBtn = document.getElementById('btn-fa-add-ws');
  if (faAddWsBtn) faAddWsBtn.addEventListener('click', submitFaAddWallSweep);
  const ciBtn = document.getElementById('btn-circulation-tools');
  if (ciBtn) ciBtn.addEventListener('click', openCirculationToolsModal);
  const ciModalEl = document.getElementById('circulation-tools-modal');
  if (ciModalEl) ciModalEl.addEventListener('click', e => { if (e.target === ciModalEl) closeCirculationToolsModal(); });
  const ciCloseBtn = document.getElementById('btn-ci-close');
  if (ciCloseBtn) ciCloseBtn.addEventListener('click', closeCirculationToolsModal);
  const ciAddStBtn = document.getElementById('btn-ci-add-st');
  if (ciAddStBtn) ciAddStBtn.addEventListener('click', submitCiAddStair);
  const ciAddRpBtn = document.getElementById('btn-ci-add-rp');
  if (ciAddRpBtn) ciAddRpBtn.addEventListener('click', submitCiAddRamp);
  const ciAddRlBtn = document.getElementById('btn-ci-add-rl');
  if (ciAddRlBtn) ciAddRlBtn.addEventListener('click', submitCiAddRailing);
  const envBtn = document.getElementById('btn-envelope-tools');
  if (envBtn) envBtn.addEventListener('click', openEnvelopeToolsModal);
  const envModalEl = document.getElementById('envelope-tools-modal');
  if (envModalEl) envModalEl.addEventListener('click', e => { if (e.target === envModalEl) closeEnvelopeToolsModal(); });
  const envCloseBtn = document.getElementById('btn-env-close');
  if (envCloseBtn) envCloseBtn.addEventListener('click', closeEnvelopeToolsModal);
  const envAddClBtn = document.getElementById('btn-env-add-cl');
  if (envAddClBtn) envAddClBtn.addEventListener('click', submitEnvAddCeiling);
  const envAddSoBtn = document.getElementById('btn-env-add-so');
  if (envAddSoBtn) envAddSoBtn.addEventListener('click', submitEnvAddSoffit);
  const envAddSkBtn = document.getElementById('btn-env-add-sk');
  if (envAddSkBtn) envAddSkBtn.addEventListener('click', submitEnvAddSkylight);
  const fndBtn = document.getElementById('btn-foundations-tools');
  if (fndBtn) fndBtn.addEventListener('click', openFoundationsToolsModal);
  const fndModalEl = document.getElementById('foundations-tools-modal');
  if (fndModalEl) fndModalEl.addEventListener('click', e => { if (e.target === fndModalEl) closeFoundationsToolsModal(); });
  const fndCloseBtn = document.getElementById('btn-fnd-close');
  if (fndCloseBtn) fndCloseBtn.addEventListener('click', closeFoundationsToolsModal);
  const fndAddFtBtn = document.getElementById('btn-fnd-add-ft');
  if (fndAddFtBtn) fndAddFtBtn.addEventListener('click', submitFndAddFooting);
  const fndAddPlBtn = document.getElementById('btn-fnd-add-pl');
  if (fndAddPlBtn) fndAddPlBtn.addEventListener('click', submitFndAddPile);
  const fndAddRwBtn = document.getElementById('btn-fnd-add-rw');
  if (fndAddRwBtn) fndAddRwBtn.addEventListener('click', submitFndAddRetainingWall);
  const frmBtn = document.getElementById('btn-framing-tools');
  if (frmBtn) frmBtn.addEventListener('click', openFramingToolsModal);
  const frmModalEl = document.getElementById('framing-tools-modal');
  if (frmModalEl) frmModalEl.addEventListener('click', e => { if (e.target === frmModalEl) closeFramingToolsModal(); });
  const frmCloseBtn = document.getElementById('btn-frm-close');
  if (frmCloseBtn) frmCloseBtn.addEventListener('click', closeFramingToolsModal);
  const frmAddBmBtn = document.getElementById('btn-frm-add-bm');
  if (frmAddBmBtn) frmAddBmBtn.addEventListener('click', submitFrmAddBeam);
  const frmAddBrBtn = document.getElementById('btn-frm-add-br');
  if (frmAddBrBtn) frmAddBrBtn.addEventListener('click', submitFrmAddBracing);
  const frmAddTrBtn = document.getElementById('btn-frm-add-tr');
  if (frmAddTrBtn) frmAddTrBtn.addEventListener('click', submitFrmAddTruss);
  const rnfBtn = document.getElementById('btn-reinforcement-tools');
  if (rnfBtn) rnfBtn.addEventListener('click', openReinforcementToolsModal);
  const rnfModalEl = document.getElementById('reinforcement-tools-modal');
  if (rnfModalEl) rnfModalEl.addEventListener('click', e => { if (e.target === rnfModalEl) closeReinforcementToolsModal(); });
  const rnfCloseBtn = document.getElementById('btn-rnf-close');
  if (rnfCloseBtn) rnfCloseBtn.addEventListener('click', closeReinforcementToolsModal);
  const rnfAddRbBtn = document.getElementById('btn-rnf-add-rb');
  if (rnfAddRbBtn) rnfAddRbBtn.addEventListener('click', submitRnfAddRebar);
  const rnfAddScBtn = document.getElementById('btn-rnf-add-sc');
  if (rnfAddScBtn) rnfAddScBtn.addEventListener('click', submitRnfAddConnection);
  const rnfAddPtBtn = document.getElementById('btn-rnf-add-pt');
  if (rnfAddPtBtn) rnfAddPtBtn.addEventListener('click', submitRnfAddTendon);
  const hvacBtn = document.getElementById('btn-mep-hvac-tools');
  if (hvacBtn) hvacBtn.addEventListener('click', openMepHvacToolsModal);
  const hvacModalEl = document.getElementById('mep-hvac-tools-modal');
  if (hvacModalEl) hvacModalEl.addEventListener('click', e => { if (e.target === hvacModalEl) closeMepHvacToolsModal(); });
  const hvacCloseBtn = document.getElementById('btn-hvac-close');
  if (hvacCloseBtn) hvacCloseBtn.addEventListener('click', closeMepHvacToolsModal);
  const hvacAddDtBtn = document.getElementById('btn-hvac-add-dt');
  if (hvacAddDtBtn) hvacAddDtBtn.addEventListener('click', submitHvacAddDuct);
  const hvacAddAtBtn = document.getElementById('btn-hvac-add-at');
  if (hvacAddAtBtn) hvacAddAtBtn.addEventListener('click', submitHvacAddTerminal);
  const hvacAddMeBtn = document.getElementById('btn-hvac-add-me');
  if (hvacAddMeBtn) hvacAddMeBtn.addEventListener('click', submitHvacAddEquipment);
  const plumbBtn = document.getElementById('btn-mep-plumbing-tools');
  if (plumbBtn) plumbBtn.addEventListener('click', openMepPlumbingToolsModal);
  const plumbModalEl = document.getElementById('mep-plumbing-tools-modal');
  if (plumbModalEl) plumbModalEl.addEventListener('click', e => { if (e.target === plumbModalEl) closeMepPlumbingToolsModal(); });
  const plumbCloseBtn = document.getElementById('btn-plumb-close');
  if (plumbCloseBtn) plumbCloseBtn.addEventListener('click', closeMepPlumbingToolsModal);
  const plumbAddPpBtn = document.getElementById('btn-plumb-add-pp');
  if (plumbAddPpBtn) plumbAddPpBtn.addEventListener('click', submitPlumbAddPipe);
  const plumbAddPfBtn = document.getElementById('btn-plumb-add-pf');
  if (plumbAddPfBtn) plumbAddPfBtn.addEventListener('click', submitPlumbAddFixture);
  const plumbAddFsBtn = document.getElementById('btn-plumb-add-fs');
  if (plumbAddFsBtn) plumbAddFsBtn.addEventListener('click', submitPlumbAddSprinkler);
  const elecBtn = document.getElementById('btn-mep-electrical-tools');
  if (elecBtn) elecBtn.addEventListener('click', openMepElectricalToolsModal);
  const elecModalEl = document.getElementById('mep-electrical-tools-modal');
  if (elecModalEl) elecModalEl.addEventListener('click', e => { if (e.target === elecModalEl) closeMepElectricalToolsModal(); });
  const elecCloseBtn = document.getElementById('btn-elec-close');
  if (elecCloseBtn) elecCloseBtn.addEventListener('click', closeMepElectricalToolsModal);
  const elecAddEpBtn = document.getElementById('btn-elec-add-ep');
  if (elecAddEpBtn) elecAddEpBtn.addEventListener('click', submitElecAddPanel);
  const elecAddLtBtn = document.getElementById('btn-elec-add-lt');
  if (elecAddLtBtn) elecAddLtBtn.addEventListener('click', submitElecAddLighting);
  const elecAddCtBtn = document.getElementById('btn-elec-add-ct');
  if (elecAddCtBtn) elecAddCtBtn.addEventListener('click', submitElecAddConduit);
  const coordBtn = document.getElementById('btn-mep-coordination-tools');
  if (coordBtn) coordBtn.addEventListener('click', openMepCoordinationToolsModal);
  const coordModalEl = document.getElementById('mep-coordination-tools-modal');
  if (coordModalEl) coordModalEl.addEventListener('click', e => { if (e.target === coordModalEl) closeMepCoordinationToolsModal(); });
  const coordCloseBtn = document.getElementById('btn-coord-close');
  if (coordCloseBtn) coordCloseBtn.addEventListener('click', closeMepCoordinationToolsModal);
  const coordAddHsBtn = document.getElementById('btn-coord-add-hs');
  if (coordAddHsBtn) coordAddHsBtn.addEventListener('click', submitCoordAddSupport);
  const coordAddInBtn = document.getElementById('btn-coord-add-in');
  if (coordAddInBtn) coordAddInBtn.addEventListener('click', submitCoordAddInsulation);
  const coordAddBmBtn = document.getElementById('btn-coord-add-bm');
  if (coordAddBmBtn) coordAddBmBtn.addEventListener('click', submitCoordAddBms);
  const siteBtn = document.getElementById('btn-site-civil-tools');
  if (siteBtn) siteBtn.addEventListener('click', openSiteCivilToolsModal);
  const siteModalEl = document.getElementById('site-civil-tools-modal');
  if (siteModalEl) siteModalEl.addEventListener('click', e => { if (e.target === siteModalEl) closeSiteCivilToolsModal(); });
  const siteCloseBtn = document.getElementById('btn-site-close');
  if (siteCloseBtn) siteCloseBtn.addEventListener('click', closeSiteCivilToolsModal);
  const siteAddSgBtn = document.getElementById('btn-site-add-sg');
  if (siteAddSgBtn) siteAddSgBtn.addEventListener('click', submitSiteAddGrading);
  const siteAddSwBtn = document.getElementById('btn-site-add-sw');
  if (siteAddSwBtn) siteAddSwBtn.addEventListener('click', submitSiteAddStormwater);
  const siteAddPkBtn = document.getElementById('btn-site-add-pk');
  if (siteAddPkBtn) siteAddPkBtn.addEventListener('click', submitSiteAddParking);
  const constBtn = document.getElementById('btn-construction-tools');
  if (constBtn) constBtn.addEventListener('click', openConstructionToolsModal);
  const constModalEl = document.getElementById('construction-tools-modal');
  if (constModalEl) constModalEl.addEventListener('click', e => { if (e.target === constModalEl) closeConstructionToolsModal(); });
  const constCloseBtn = document.getElementById('btn-const-close');
  if (constCloseBtn) constCloseBtn.addEventListener('click', closeConstructionToolsModal);
  const constAddTcBtn = document.getElementById('btn-const-add-tc');
  if (constAddTcBtn) constAddTcBtn.addEventListener('click', submitConstAddCrane);
  const constAddSfBtn = document.getElementById('btn-const-add-sf');
  if (constAddSfBtn) constAddSfBtn.addEventListener('click', submitConstAddShoring);
  const constAddSlBtn = document.getElementById('btn-const-add-sl');
  if (constAddSlBtn) constAddSlBtn.addEventListener('click', submitConstAddLogistics);
  const fmBtn = document.getElementById('btn-fm-tools');
  if (fmBtn) fmBtn.addEventListener('click', openFmToolsModal);
  const fmModalEl = document.getElementById('fm-tools-modal');
  if (fmModalEl) fmModalEl.addEventListener('click', e => { if (e.target === fmModalEl) closeFmToolsModal(); });
  const fmCloseBtn = document.getElementById('btn-fm-close');
  if (fmCloseBtn) fmCloseBtn.addEventListener('click', closeFmToolsModal);
  const fmAddCxBtn = document.getElementById('btn-fm-add-cx');
  if (fmAddCxBtn) fmAddCxBtn.addEventListener('click', submitFmAddCx);
  const fmAddOmBtn = document.getElementById('btn-fm-add-om');
  if (fmAddOmBtn) fmAddOmBtn.addEventListener('click', submitFmAddOm);
  const fmAddPmBtn = document.getElementById('btn-fm-add-pm');
  if (fmAddPmBtn) fmAddPmBtn.addEventListener('click', submitFmAddPm);
  const sustBtn = document.getElementById('btn-sustainability-tools');
  if (sustBtn) sustBtn.addEventListener('click', openSustainabilityToolsModal);
  const sustModalEl = document.getElementById('sustainability-tools-modal');
  if (sustModalEl) sustModalEl.addEventListener('click', e => { if (e.target === sustModalEl) closeSustainabilityToolsModal(); });
  const sustCloseBtn = document.getElementById('btn-sust-close');
  if (sustCloseBtn) sustCloseBtn.addEventListener('click', closeSustainabilityToolsModal);
  const sustAddEcBtn = document.getElementById('btn-sust-add-ec');
  if (sustAddEcBtn) sustAddEcBtn.addEventListener('click', submitSustAddEc);
  const sustAddBeBtn = document.getElementById('btn-sust-add-be');
  if (sustAddBeBtn) sustAddBeBtn.addEventListener('click', submitSustAddBe);
  const sustAddWdBtn = document.getElementById('btn-sust-add-wd');
  if (sustAddWdBtn) sustAddWdBtn.addEventListener('click', submitSustAddWd);
  const lsBtn = document.getElementById('btn-life-safety-tools');
  if (lsBtn) lsBtn.addEventListener('click', openLifeSafetyToolsModal);
  const lsModalEl = document.getElementById('life-safety-tools-modal');
  if (lsModalEl) lsModalEl.addEventListener('click', e => { if (e.target === lsModalEl) closeLifeSafetyToolsModal(); });
  const lsCloseBtn = document.getElementById('btn-ls-close');
  if (lsCloseBtn) lsCloseBtn.addEventListener('click', closeLifeSafetyToolsModal);
  const lsAddAcBtn = document.getElementById('btn-ls-add-ac');
  if (lsAddAcBtn) lsAddAcBtn.addEventListener('click', submitLsAddAc);
  const lsAddFsBtn = document.getElementById('btn-ls-add-fs');
  if (lsAddFsBtn) lsAddFsBtn.addEventListener('click', submitLsAddFs);
  const lsAddEgBtn = document.getElementById('btn-ls-add-eg');
  if (lsAddEgBtn) lsAddEgBtn.addEventListener('click', submitLsAddEg);
  const slBtn = document.getElementById('btn-structural-loads-tools');
  if (slBtn) slBtn.addEventListener('click', openStructuralLoadsToolsModal);
  const slModalEl = document.getElementById('structural-loads-tools-modal');
  if (slModalEl) slModalEl.addEventListener('click', e => { if (e.target === slModalEl) closeStructuralLoadsToolsModal(); });
  const slCloseBtn = document.getElementById('btn-sl-close');
  if (slCloseBtn) slCloseBtn.addEventListener('click', closeStructuralLoadsToolsModal);
  const slAddSmBtn = document.getElementById('btn-sl-add-sm');
  if (slAddSmBtn) slAddSmBtn.addEventListener('click', submitSlAddSm);
  const slAddWlBtn = document.getElementById('btn-sl-add-wl');
  if (slAddWlBtn) slAddWlBtn.addEventListener('click', submitSlAddWl);
  const slAddFnBtn = document.getElementById('btn-sl-add-fn');
  if (slAddFnBtn) slAddFnBtn.addEventListener('click', submitSlAddFn);
  const hcBtn = document.getElementById('btn-healthcare-tools');
  if (hcBtn) hcBtn.addEventListener('click', openHealthcareToolsModal);
  const hcModalEl = document.getElementById('healthcare-tools-modal');
  if (hcModalEl) hcModalEl.addEventListener('click', e => { if (e.target === hcModalEl) closeHealthcareToolsModal(); });
  const hcCloseBtn = document.getElementById('btn-hc-close');
  if (hcCloseBtn) hcCloseBtn.addEventListener('click', closeHealthcareToolsModal);
  const hcAddMgBtn = document.getElementById('btn-hc-add-mg');
  if (hcAddMgBtn) hcAddMgBtn.addEventListener('click', submitHcAddMg);
  const hcAddCrBtn = document.getElementById('btn-hc-add-cr');
  if (hcAddCrBtn) hcAddCrBtn.addEventListener('click', submitHcAddCr);
  const hcAddFhBtn = document.getElementById('btn-hc-add-fh');
  if (hcAddFhBtn) hcAddFhBtn.addEventListener('click', submitHcAddFh);
  const mcBtn = document.getElementById('btn-mission-critical-tools');
  if (mcBtn) mcBtn.addEventListener('click', openMissionCriticalToolsModal);
  const mcModalEl = document.getElementById('mission-critical-tools-modal');
  if (mcModalEl) mcModalEl.addEventListener('click', e => { if (e.target === mcModalEl) closeMissionCriticalToolsModal(); });
  const mcCloseBtn = document.getElementById('btn-mc-close');
  if (mcCloseBtn) mcCloseBtn.addEventListener('click', closeMissionCriticalToolsModal);
  const mcAddDcBtn = document.getElementById('btn-mc-add-dc');
  if (mcAddDcBtn) mcAddDcBtn.addEventListener('click', submitMcAddDc);
  const mcAddCaBtn = document.getElementById('btn-mc-add-ca');
  if (mcAddCaBtn) mcAddCaBtn.addEventListener('click', submitMcAddCa);
  const mcAddUpBtn = document.getElementById('btn-mc-add-up');
  if (mcAddUpBtn) mcAddUpBtn.addEventListener('click', submitMcAddUp);
  const tiBtn = document.getElementById('btn-transit-infra-tools');
  if (tiBtn) tiBtn.addEventListener('click', openTransitInfraToolsModal);
  const tiModalEl = document.getElementById('transit-infra-tools-modal');
  if (tiModalEl) tiModalEl.addEventListener('click', e => { if (e.target === tiModalEl) closeTransitInfraToolsModal(); });
  const tiCloseBtn = document.getElementById('btn-ti-close');
  if (tiCloseBtn) tiCloseBtn.addEventListener('click', closeTransitInfraToolsModal);
  const tiAddAtBtn = document.getElementById('btn-ti-add-at');
  if (tiAddAtBtn) tiAddAtBtn.addEventListener('click', submitTiAddAt);
  const tiAddTvBtn = document.getElementById('btn-ti-add-tv');
  if (tiAddTvBtn) tiAddTvBtn.addEventListener('click', submitTiAddTv);
  const tiAddPbBtn = document.getElementById('btn-ti-add-pb');
  if (tiAddPbBtn) tiAddPbBtn.addEventListener('click', submitTiAddPb);
  const avBtn = document.getElementById('btn-assembly-venue-tools');
  if (avBtn) avBtn.addEventListener('click', openAssemblyVenueToolsModal);
  const avModalEl = document.getElementById('assembly-venue-tools-modal');
  if (avModalEl) avModalEl.addEventListener('click', e => { if (e.target === avModalEl) closeAssemblyVenueToolsModal(); });
  const avCloseBtn = document.getElementById('btn-av-close');
  if (avCloseBtn) avCloseBtn.addEventListener('click', closeAssemblyVenueToolsModal);
  const avAddSbBtn = document.getElementById('btn-av-add-sb');
  if (avAddSbBtn) avAddSbBtn.addEventListener('click', submitAvAddSb);
  const avAddLrBtn = document.getElementById('btn-av-add-lr');
  if (avAddLrBtn) avAddLrBtn.addEventListener('click', submitAvAddLr);
  const avAddBlBtn = document.getElementById('btn-av-add-bl');
  if (avAddBlBtn) avAddBlBtn.addEventListener('click', submitAvAddBl);
  const wtBtn = document.getElementById('btn-water-treatment-tools');
  if (wtBtn) wtBtn.addEventListener('click', openWaterTreatmentToolsModal);
  const wtModalEl = document.getElementById('water-treatment-tools-modal');
  if (wtModalEl) wtModalEl.addEventListener('click', e => { if (e.target === wtModalEl) closeWaterTreatmentToolsModal(); });
  const wtCloseBtn = document.getElementById('btn-wt-close');
  if (wtCloseBtn) wtCloseBtn.addEventListener('click', closeWaterTreatmentToolsModal);
  const wtAddWcBtn = document.getElementById('btn-wt-add-wc');
  if (wtAddWcBtn) wtAddWcBtn.addEventListener('click', submitWtAddWc);
  const wtAddWwBtn = document.getElementById('btn-wt-add-ww');
  if (wtAddWwBtn) wtAddWwBtn.addEventListener('click', submitWtAddWw);
  const wtAddRoBtn = document.getElementById('btn-wt-add-ro');
  if (wtAddRoBtn) wtAddRoBtn.addEventListener('click', submitWtAddRo);
  const reBtn = document.getElementById('btn-renewable-energy-tools');
  if (reBtn) reBtn.addEventListener('click', openRenewableEnergyToolsModal);
  const reModalEl = document.getElementById('renewable-energy-tools-modal');
  if (reModalEl) reModalEl.addEventListener('click', e => { if (e.target === reModalEl) closeRenewableEnergyToolsModal(); });
  const reCloseBtn = document.getElementById('btn-re-close');
  if (reCloseBtn) reCloseBtn.addEventListener('click', closeRenewableEnergyToolsModal);
  const reAddPvBtn = document.getElementById('pv-create-btn');
  if (reAddPvBtn) reAddPvBtn.addEventListener('click', submitReAddPv);
  const reAddBsBtn = document.getElementById('bs-create-btn');
  if (reAddBsBtn) reAddBsBtn.addEventListener('click', submitReAddBs);
  const reAddStBtn = document.getElementById('st-create-btn');
  if (reAddStBtn) reAddStBtn.addEventListener('click', submitReAddSt);
  const maritimeBtn = document.getElementById('btn-maritime-coastal-tools');
  if (maritimeBtn) maritimeBtn.addEventListener('click', openMaritimeCoastalToolsModal);
  const maritimeModalEl = document.getElementById('maritime-coastal-tools-modal');
  if (maritimeModalEl) maritimeModalEl.addEventListener('click', e => { if (e.target === maritimeModalEl) closeMaritimeCoastalToolsModal(); });
  const maritimeCloseBtn = document.getElementById('btn-maritime-close');
  if (maritimeCloseBtn) maritimeCloseBtn.addEventListener('click', closeMaritimeCoastalToolsModal);
  const maritimeAddBwBtn = document.getElementById('bw-create-btn');
  if (maritimeAddBwBtn) maritimeAddBwBtn.addEventListener('click', submitMcAddBw);
  const maritimeAddQwBtn = document.getElementById('qw-create-btn');
  if (maritimeAddQwBtn) maritimeAddQwBtn.addEventListener('click', submitMcAddQw);
  const maritimeAddDdBtn = document.getElementById('dd-create-btn');
  if (maritimeAddDdBtn) maritimeAddDdBtn.addEventListener('click', submitMcAddDd);
  const highwayBtn = document.getElementById('btn-highway-infra-tools');
  if (highwayBtn) highwayBtn.addEventListener('click', openHighwayInfraToolsModal);
  const highwayModalEl = document.getElementById('highway-infra-tools-modal');
  if (highwayModalEl) highwayModalEl.addEventListener('click', e => { if (e.target === highwayModalEl) closeHighwayInfraToolsModal(); });
  const highwayCloseBtn = document.getElementById('btn-highway-close');
  if (highwayCloseBtn) highwayCloseBtn.addEventListener('click', closeHighwayInfraToolsModal);
  const hwAddHaBtn = document.getElementById('ha-create-btn');
  if (hwAddHaBtn) hwAddHaBtn.addEventListener('click', submitHwAddHa);
  const hwAddBgBtn = document.getElementById('bg-create-btn');
  if (hwAddBgBtn) hwAddBgBtn.addEventListener('click', submitHwAddBg);
  const hwAddPvmBtn = document.getElementById('pvm-create-btn');
  if (hwAddPvmBtn) hwAddPvmBtn.addEventListener('click', submitHwAddPvm);
  const hydroGeoBtn = document.getElementById('btn-hydro-geo-tools');
  if (hydroGeoBtn) hydroGeoBtn.addEventListener('click', openHydroGeoToolsModal);
  const hydroGeoModalEl = document.getElementById('hydro-geo-tools-modal');
  if (hydroGeoModalEl) hydroGeoModalEl.addEventListener('click', e => { if (e.target === hydroGeoModalEl) closeHydroGeoToolsModal(); });
  const hydroGeoCloseBtn = document.getElementById('btn-hydro-geo-close');
  if (hydroGeoCloseBtn) hydroGeoCloseBtn.addEventListener('click', closeHydroGeoToolsModal);
  const hgAddGdBtn = document.getElementById('gd-create-btn');
  if (hgAddGdBtn) hgAddGdBtn.addEventListener('click', submitHgAddGd);
  const hgAddTbBtn = document.getElementById('tb-create-btn');
  if (hgAddTbBtn) hgAddTbBtn.addEventListener('click', submitHgAddTb);
  const hgAddHpBtn = document.getElementById('hp-create-btn');
  if (hgAddHpBtn) hgAddHpBtn.addEventListener('click', submitHgAddHp);
  const offshoreGeoBtn = document.getElementById('btn-offshore-geo-tools');
  if (offshoreGeoBtn) offshoreGeoBtn.addEventListener('click', openOffshoreGeoToolsModal);
  const offshoreGeoModalEl = document.getElementById('offshore-geo-tools-modal');
  if (offshoreGeoModalEl) offshoreGeoModalEl.addEventListener('click', e => { if (e.target === offshoreGeoModalEl) closeOffshoreGeoToolsModal(); });
  const offshoreGeoCloseBtn = document.getElementById('btn-offshore-geo-close');
  if (offshoreGeoCloseBtn) offshoreGeoCloseBtn.addEventListener('click', closeOffshoreGeoToolsModal);
  const ogAddOwBtn = document.getElementById('ow-create-btn');
  if (ogAddOwBtn) ogAddOwBtn.addEventListener('click', submitOgAddOw);
  const ogAddSpBtn = document.getElementById('sp-create-btn');
  if (ogAddSpBtn) ogAddSpBtn.addEventListener('click', submitOgAddSp);
  const ogAddGtBtn = document.getElementById('gt-create-btn');
  if (ogAddGtBtn) ogAddGtBtn.addEventListener('click', submitOgAddGt);
  const miningProcBtn = document.getElementById('btn-mining-processing-tools');
  if (miningProcBtn) miningProcBtn.addEventListener('click', openMiningProcessingToolsModal);
  const miningProcModalEl = document.getElementById('mining-processing-tools-modal');
  if (miningProcModalEl) miningProcModalEl.addEventListener('click', e => { if (e.target === miningProcModalEl) closeMiningProcessingToolsModal(); });
  const miningProcCloseBtn = document.getElementById('btn-mining-processing-close');
  if (miningProcCloseBtn) miningProcCloseBtn.addEventListener('click', closeMiningProcessingToolsModal);
  const mpAddTsBtn = document.getElementById('ts-create-btn');
  if (mpAddTsBtn) mpAddTsBtn.addEventListener('click', submitMpAddTs);
  const mpAddMvBtn = document.getElementById('mv-create-btn');
  if (mpAddMvBtn) mpAddMvBtn.addEventListener('click', submitMpAddMv);
  const mpAddMcBtn = document.getElementById('mc-create-btn');
  if (mpAddMcBtn) mpAddMcBtn.addEventListener('click', submitMpAddMc);
  const cvfBtn = document.getElementById('btn-cryo-vessel-flare-tools');
  if (cvfBtn) cvfBtn.addEventListener('click', openCryoVesselFlareToolsModal);
  const cvfModalEl = document.getElementById('cryo-vessel-flare-tools-modal');
  if (cvfModalEl) cvfModalEl.addEventListener('click', e => { if (e.target === cvfModalEl) closeCryoVesselFlareToolsModal(); });
  const cvfCloseBtn = document.getElementById('btn-cryo-vessel-flare-close');
  if (cvfCloseBtn) cvfCloseBtn.addEventListener('click', closeCryoVesselFlareToolsModal);
  const cvfAddCtBtn = document.getElementById('cvf-ct-create-btn');
  if (cvfAddCtBtn) cvfAddCtBtn.addEventListener('click', submitCvfAddCt);
  const cvfAddPvBtn = document.getElementById('cvf-pv-create-btn');
  if (cvfAddPvBtn) cvfAddPvBtn.addEventListener('click', submitCvfAddPv);
  const cvfAddFsBtn = document.getElementById('cvf-fs-create-btn');
  if (cvfAddFsBtn) cvfAddFsBtn.addEventListener('click', submitCvfAddFs);
  const nsBtn = document.getElementById('btn-nuclear-shielding-tools');
  if (nsBtn) nsBtn.addEventListener('click', openNuclearShieldingToolsModal);
  const nsModalEl = document.getElementById('nuclear-shielding-tools-modal');
  if (nsModalEl) nsModalEl.addEventListener('click', e => { if (e.target === nsModalEl) closeNuclearShieldingToolsModal(); });
  const nsCloseBtn = document.getElementById('btn-nuclear-shielding-close');
  if (nsCloseBtn) nsCloseBtn.addEventListener('click', closeNuclearShieldingToolsModal);
  const nsAddNcBtn = document.getElementById('ns-nc-create-btn');
  if (nsAddNcBtn) nsAddNcBtn.addEventListener('click', submitNsAddNc);
  const nsAddSfBtn = document.getElementById('ns-sf-create-btn');
  if (nsAddSfBtn) nsAddSfBtn.addEventListener('click', submitNsAddSf);
  const nsAddRsBtn = document.getElementById('ns-rs-create-btn');
  if (nsAddRsBtn) nsAddRsBtn.addEventListener('click', submitNsAddRs);
  const alBtn = document.getElementById('btn-aerospace-launch-tools');
  if (alBtn) alBtn.addEventListener('click', openAerospaceLaunchToolsModal);
  const alModalEl = document.getElementById('aerospace-launch-tools-modal');
  if (alModalEl) alModalEl.addEventListener('click', e => { if (e.target === alModalEl) closeAerospaceLaunchToolsModal(); });
  const alCloseBtn = document.getElementById('btn-aerospace-launch-close');
  if (alCloseBtn) alCloseBtn.addEventListener('click', closeAerospaceLaunchToolsModal);
  const alAddLpBtn = document.getElementById('al-lp-create-btn');
  if (alAddLpBtn) alAddLpBtn.addEventListener('click', submitAlAddLp);
  const alAddWtBtn = document.getElementById('al-wt-create-btn');
  if (alAddWtBtn) alAddWtBtn.addEventListener('click', submitAlAddWt);
  const alAddTvBtn = document.getElementById('al-tv-create-btn');
  if (alAddTvBtn) alAddTvBtn.addEventListener('click', submitAlAddTv);
  const p101OpenBtn = document.getElementById('btn-p101-open');
  if (p101OpenBtn) p101OpenBtn.addEventListener('click', openSemiconductorFabToolsModal);
  const p101ModalEl = document.getElementById('modal-p101');
  if (p101ModalEl) p101ModalEl.addEventListener('click', e => { if (e.target === p101ModalEl) closeSemiconductorFabToolsModal(); });
  const p101CloseBtn = document.getElementById('btn-p101-close');
  if (p101CloseBtn) p101CloseBtn.addEventListener('click', closeSemiconductorFabToolsModal);
  const p101UlBtn = document.getElementById('p101-ul-create');
  if (p101UlBtn) p101UlBtn.addEventListener('click', submitP101AddUl);
  const p101VfBtn = document.getElementById('p101-vf-create');
  if (p101VfBtn) p101VfBtn.addEventListener('click', submitP101AddVf);
  const p101ExBtn = document.getElementById('p101-ex-create');
  if (p101ExBtn) p101ExBtn.addEventListener('click', submitP101AddEx);
  const p102OpenBtn = document.getElementById('btn-p102-open');
  if (p102OpenBtn) p102OpenBtn.addEventListener('click', openBiopharmaGmpToolsModal);
  const p102ModalEl = document.getElementById('modal-p102');
  if (p102ModalEl) p102ModalEl.addEventListener('click', e => { if (e.target === p102ModalEl) closeBiopharmaGmpToolsModal(); });
  const p102CloseBtn = document.getElementById('btn-p102-close');
  if (p102CloseBtn) p102CloseBtn.addEventListener('click', closeBiopharmaGmpToolsModal);
  const p102BgBtn = document.getElementById('p102-bg-create');
  if (p102BgBtn) p102BgBtn.addEventListener('click', submitP102AddBg);
  const p102WfBtn = document.getElementById('p102-wf-create');
  if (p102WfBtn) p102WfBtn.addEventListener('click', submitP102AddWf);
  const p102SiBtn = document.getElementById('p102-si-create');
  if (p102SiBtn) p102SiBtn.addEventListener('click', submitP102AddSi);
  const p103OpenBtn = document.getElementById('btn-p103-open');
  if (p103OpenBtn) p103OpenBtn.addEventListener('click', openColdChainFoodToolsModal);
  const p103ModalEl = document.getElementById('modal-p103');
  if (p103ModalEl) p103ModalEl.addEventListener('click', e => { if (e.target === p103ModalEl) closeColdChainFoodToolsModal(); });
  const p103CloseBtn = document.getElementById('btn-p103-close');
  if (p103CloseBtn) p103CloseBtn.addEventListener('click', closeColdChainFoodToolsModal);
  const p103AmBtn = document.getElementById('p103-am-create');
  if (p103AmBtn) p103AmBtn.addEventListener('click', submitP103AddAm);
  const p103BfBtn = document.getElementById('p103-bf-create');
  if (p103BfBtn) p103BfBtn.addEventListener('click', submitP103AddBf);
  const p103CpBtn = document.getElementById('p103-cp-create');
  if (p103CpBtn) p103CpBtn.addEventListener('click', submitP103AddCp);
  const p104OpenBtn = document.getElementById('btn-p104-open');
  if (p104OpenBtn) p104OpenBtn.addEventListener('click', openBatteryGigafactoryToolsModal);
  const p104ModalEl = document.getElementById('modal-p104');
  if (p104ModalEl) p104ModalEl.addEventListener('click', e => { if (e.target === p104ModalEl) closeBatteryGigafactoryToolsModal(); });
  const p104CloseBtn = document.getElementById('btn-p104-close');
  if (p104CloseBtn) p104CloseBtn.addEventListener('click', closeBatteryGigafactoryToolsModal);
  const p104DrBtn = document.getElementById('p104-dr-create');
  if (p104DrBtn) p104DrBtn.addEventListener('click', submitP104AddDr);
  const p104ScBtn = document.getElementById('p104-sc-create');
  if (p104ScBtn) p104ScBtn.addEventListener('click', submitP104AddSc);
  const p104FcBtn = document.getElementById('p104-fc-create');
  if (p104FcBtn) p104FcBtn.addEventListener('click', submitP104AddFc);
  const p105OpenBtn = document.getElementById('btn-p105-open');
  if (p105OpenBtn) p105OpenBtn.addEventListener('click', openGreenHydrogenToolsModal);
  const p105ModalEl = document.getElementById('modal-p105');
  if (p105ModalEl) p105ModalEl.addEventListener('click', e => { if (e.target === p105ModalEl) closeGreenHydrogenToolsModal(); });
  const p105CloseBtn = document.getElementById('btn-p105-close');
  if (p105CloseBtn) p105CloseBtn.addEventListener('click', closeGreenHydrogenToolsModal);
  const p105ElBtn = document.getElementById('p105-el-create');
  if (p105ElBtn) p105ElBtn.addEventListener('click', submitP105AddEl);
  const p105HcBtn = document.getElementById('p105-hc-create');
  if (p105HcBtn) p105HcBtn.addEventListener('click', submitP105AddHc);
  const p105HdBtn = document.getElementById('p105-hd-create');
  if (p105HdBtn) p105HdBtn.addEventListener('click', submitP105AddHd);
  for (const id of ['p105-el-name', 'p105-hc-name', 'p105-hd-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.addEventListener('input', () => inp.setAttribute('aria-invalid', 'false'));
  }
  const p106OpenBtn = document.getElementById('btn-p106-open');
  if (p106OpenBtn) p106OpenBtn.addEventListener('click', openCarbonCaptureToolsModal);
  const p106ModalEl = document.getElementById('modal-p106');
  if (p106ModalEl) p106ModalEl.addEventListener('click', e => { if (e.target === p106ModalEl) closeCarbonCaptureToolsModal(); });
  const p106CloseBtn = document.getElementById('btn-p106-close');
  if (p106CloseBtn) p106CloseBtn.addEventListener('click', closeCarbonCaptureToolsModal);
  const p106CcBtn = document.getElementById('p106-cc-create');
  if (p106CcBtn) p106CcBtn.addEventListener('click', submitP106AddCc);
  const p106CoBtn = document.getElementById('p106-co-create');
  if (p106CoBtn) p106CoBtn.addEventListener('click', submitP106AddCo);
  const p106CsBtn = document.getElementById('p106-cs-create');
  if (p106CsBtn) p106CsBtn.addEventListener('click', submitP106AddCs);
  for (const id of ['p106-cc-name', 'p106-co-name', 'p106-cs-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.addEventListener('input', () => inp.setAttribute('aria-invalid', 'false'));
  }
  const p107OpenBtn = document.getElementById('btn-p107-open');
  if (p107OpenBtn) p107OpenBtn.addEventListener('click', openDistrictEnergyToolsModal);
  const p107ModalEl = document.getElementById('modal-p107');
  if (p107ModalEl) p107ModalEl.addEventListener('click', e => { if (e.target === p107ModalEl) closeDistrictEnergyToolsModal(); });
  const p107CloseBtn = document.getElementById('btn-p107-close');
  if (p107CloseBtn) p107CloseBtn.addEventListener('click', closeDistrictEnergyToolsModal);
  const p107DeBtn = document.getElementById('p107-de-create');
  if (p107DeBtn) p107DeBtn.addEventListener('click', submitP107AddDe);
  const p107TsBtn = document.getElementById('p107-ts-create');
  if (p107TsBtn) p107TsBtn.addEventListener('click', submitP107AddTs);
  const p107DpBtn = document.getElementById('p107-dp-create');
  if (p107DpBtn) p107DpBtn.addEventListener('click', submitP107AddDp);
  for (const id of ['p107-de-name', 'p107-ts-name', 'p107-dp-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.addEventListener('input', () => inp.setAttribute('aria-invalid', 'false'));
  }
  const p108OpenBtn = document.getElementById('btn-p108-open');
  if (p108OpenBtn) p108OpenBtn.addEventListener('click', openControlledAgToolsModal);
  const p108ModalEl = document.getElementById('modal-p108');
  if (p108ModalEl) p108ModalEl.addEventListener('click', e => { if (e.target === p108ModalEl) closeControlledAgToolsModal(); });
  const p108CloseBtn = document.getElementById('btn-p108-close');
  if (p108CloseBtn) p108CloseBtn.addEventListener('click', closeControlledAgToolsModal);
  const p108VfBtn = document.getElementById('p108-vf-create');
  if (p108VfBtn) p108VfBtn.addEventListener('click', submitP108AddVf);
  const p108GhBtn = document.getElementById('p108-gh-create');
  if (p108GhBtn) p108GhBtn.addEventListener('click', submitP108AddGh);
  const p108HfBtn = document.getElementById('p108-hf-create');
  if (p108HfBtn) p108HfBtn.addEventListener('click', submitP108AddHf);
  for (const id of ['p108-vf-name', 'p108-gh-name', 'p108-hf-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.addEventListener('input', () => inp.setAttribute('aria-invalid', 'false'));
  }
  const p109OpenBtn = document.getElementById('btn-p109-open');
  if (p109OpenBtn) p109OpenBtn.addEventListener('click', openAquaticNatatoriumToolsModal);
  const p109ModalEl = document.getElementById('modal-p109');
  if (p109ModalEl) p109ModalEl.addEventListener('click', e => { if (e.target === p109ModalEl) closeAquaticNatatoriumToolsModal(); });
  const p109CloseBtn = document.getElementById('btn-p109-close');
  if (p109CloseBtn) p109CloseBtn.addEventListener('click', closeAquaticNatatoriumToolsModal);
  const p109NhBtn = document.getElementById('p109-nh-create');
  if (p109NhBtn) p109NhBtn.addEventListener('click', submitP109AddNh);
  const p109PfBtn = document.getElementById('p109-pf-create');
  if (p109PfBtn) p109PfBtn.addEventListener('click', submitP109AddPf);
  const p109PhBtn = document.getElementById('p109-ph-create');
  if (p109PhBtn) p109PhBtn.addEventListener('click', submitP109AddPh);
  for (const id of ['p109-nh-name', 'p109-pf-name', 'p109-ph-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.addEventListener('input', () => inp.setAttribute('aria-invalid', 'false'));
  }
  const p110OpenBtn = document.getElementById('btn-p110-open');
  if (p110OpenBtn) p110OpenBtn.addEventListener('click', openIceRinkToolsModal);
  const p110ModalEl = document.getElementById('modal-p110');
  if (p110ModalEl) p110ModalEl.addEventListener('click', e => { if (e.target === p110ModalEl) closeIceRinkToolsModal(); });
  const p110CloseBtn = document.getElementById('btn-p110-close');
  if (p110CloseBtn) p110CloseBtn.addEventListener('click', closeIceRinkToolsModal);
  const p110IsBtn = document.getElementById('p110-is-create');
  if (p110IsBtn) p110IsBtn.addEventListener('click', submitP110AddIs);
  const p110IdBtn = document.getElementById('p110-id-create');
  if (p110IdBtn) p110IdBtn.addEventListener('click', submitP110AddId);
  const p110FhBtn = document.getElementById('p110-fh-create');
  if (p110FhBtn) p110FhBtn.addEventListener('click', submitP110AddFh);
  for (const id of ['p110-is-name', 'p110-id-name', 'p110-fh-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.addEventListener('input', () => inp.setAttribute('aria-invalid', 'false'));
  }
  const p111OpenBtn = document.getElementById('btn-p111-open');
  if (p111OpenBtn) p111OpenBtn.addEventListener('click', openCommercialKitchenToolsModal);
  const p111ModalEl = document.getElementById('modal-p111');
  if (p111ModalEl) p111ModalEl.addEventListener('click', e => { if (e.target === p111ModalEl) closeCommercialKitchenToolsModal(); });
  const p111CloseBtn = document.getElementById('btn-p111-close');
  if (p111CloseBtn) p111CloseBtn.addEventListener('click', closeCommercialKitchenToolsModal);
  const p111KhBtn = document.getElementById('p111-kh-create');
  if (p111KhBtn) p111KhBtn.addEventListener('click', submitP111AddKh);
  const p111GiBtn = document.getElementById('p111-gi-create');
  if (p111GiBtn) p111GiBtn.addEventListener('click', submitP111AddGi);
  const p111KfBtn = document.getElementById('p111-kf-create');
  if (p111KfBtn) p111KfBtn.addEventListener('click', submitP111AddKf);
  for (const id of ['p111-kh-name', 'p111-gi-name', 'p111-kf-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.addEventListener('input', () => {
      inp.setAttribute('aria-invalid', 'false');
      inp.removeAttribute('aria-describedby');
    });
  }
  const p112OpenBtn = document.getElementById('btn-p112-open');
  if (p112OpenBtn) p112OpenBtn.addEventListener('click', openVerticalTransportToolsModal);
  const p112ModalEl = document.getElementById('modal-p112');
  if (p112ModalEl) p112ModalEl.addEventListener('click', e => { if (e.target === p112ModalEl) closeVerticalTransportToolsModal(); });
  const p112CloseBtn = document.getElementById('btn-p112-close');
  if (p112CloseBtn) p112CloseBtn.addEventListener('click', closeVerticalTransportToolsModal);
  const p112ElBtn = document.getElementById('p112-el-create');
  if (p112ElBtn) p112ElBtn.addEventListener('click', submitP112AddEl);
  const p112EsBtn = document.getElementById('p112-es-create');
  if (p112EsBtn) p112EsBtn.addEventListener('click', submitP112AddEs);
  const p112FsBtn = document.getElementById('p112-fs-create');
  if (p112FsBtn) p112FsBtn.addEventListener('click', submitP112AddFs);
  for (const id of ['p112-el-name', 'p112-es-name', 'p112-fs-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.addEventListener('input', () => {
      inp.setAttribute('aria-invalid', 'false');
      inp.removeAttribute('aria-describedby');
    });
  }
  const p113OpenBtn = document.getElementById('btn-p113-open');
  if (p113OpenBtn) p113OpenBtn.addEventListener('click', openParkingEvToolsModal);
  const p113ModalEl = document.getElementById('modal-p113');
  if (p113ModalEl) p113ModalEl.addEventListener('click', e => { if (e.target === p113ModalEl) closeParkingEvToolsModal(); });
  const p113CloseBtn = document.getElementById('btn-p113-close');
  if (p113CloseBtn) p113CloseBtn.addEventListener('click', closeParkingEvToolsModal);
  const p113PgBtn = document.getElementById('p113-pg-create');
  if (p113PgBtn) p113PgBtn.addEventListener('click', submitP113AddPg);
  const p113EvBtn = document.getElementById('p113-ev-create');
  if (p113EvBtn) p113EvBtn.addEventListener('click', submitP113AddEv);
  const p113EfBtn = document.getElementById('p113-ef-create');
  if (p113EfBtn) p113EfBtn.addEventListener('click', submitP113AddEf);
  for (const id of ['p113-pg-name', 'p113-ev-name', 'p113-ef-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.addEventListener('input', () => {
      inp.setAttribute('aria-invalid', 'false');
      inp.removeAttribute('aria-describedby');
    });
  }
  const p114OpenBtn = document.getElementById('btn-p114-open');
  if (p114OpenBtn) p114OpenBtn.addEventListener('click', openSteamPlantToolsModal);
  const p114ModalEl = document.getElementById('modal-p114');
  if (p114ModalEl) p114ModalEl.addEventListener('click', e => { if (e.target === p114ModalEl) closeSteamPlantToolsModal(); });
  const p114CloseBtn = document.getElementById('btn-p114-close');
  if (p114CloseBtn) p114CloseBtn.addEventListener('click', closeSteamPlantToolsModal);
  const p114SbBtn = document.getElementById('p114-sb-create');
  if (p114SbBtn) p114SbBtn.addEventListener('click', submitP114AddSb);
  const p114CrBtn = document.getElementById('p114-cr-create');
  if (p114CrBtn) p114CrBtn.addEventListener('click', submitP114AddCr);
  const p114StBtn = document.getElementById('p114-st-create');
  if (p114StBtn) p114StBtn.addEventListener('click', submitP114AddSt);
  for (const id of ['p114-sb-name', 'p114-cr-name', 'p114-st-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.addEventListener('input', () => {
      inp.setAttribute('aria-invalid', 'false');
      inp.removeAttribute('aria-describedby');
    });
  }
  const p115OpenBtn = document.getElementById('btn-p115-open');
  if (p115OpenBtn) p115OpenBtn.addEventListener('click', openChillerPlantToolsModal);
  const p115ModalEl = document.getElementById('modal-p115');
  if (p115ModalEl) p115ModalEl.addEventListener('click', e => { if (e.target === p115ModalEl) closeChillerPlantToolsModal(); });
  const p115CloseBtn = document.getElementById('btn-p115-close');
  if (p115CloseBtn) p115CloseBtn.addEventListener('click', closeChillerPlantToolsModal);
  const p115CwBtn = document.getElementById('p115-cw-create');
  if (p115CwBtn) p115CwBtn.addEventListener('click', submitP115AddCw);
  const p115CtBtn = document.getElementById('p115-ct-create');
  if (p115CtBtn) p115CtBtn.addEventListener('click', submitP115AddCt);
  const p115HpBtn = document.getElementById('p115-hp-create');
  if (p115HpBtn) p115HpBtn.addEventListener('click', submitP115AddHp);
  for (const id of ['p115-cw-name', 'p115-ct-name', 'p115-hp-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.addEventListener('input', () => {
      inp.setAttribute('aria-invalid', 'false');
      inp.removeAttribute('aria-describedby');
    });
  }
  const p116OpenBtn = document.getElementById('btn-p116-open');
  if (p116OpenBtn) p116OpenBtn.addEventListener('click', openAirHandlingToolsModal);
  const p116ModalEl = document.getElementById('modal-p116');
  if (p116ModalEl) p116ModalEl.addEventListener('click', e => { if (e.target === p116ModalEl) closeAirHandlingToolsModal(); });
  const p116CloseBtn = document.getElementById('btn-p116-close');
  if (p116CloseBtn) p116CloseBtn.addEventListener('click', closeAirHandlingToolsModal);
  const p116AhuBtn = document.getElementById('p116-ahu-create');
  if (p116AhuBtn) p116AhuBtn.addEventListener('click', submitP116AddAhu);
  const p116VavBtn = document.getElementById('p116-vav-create');
  if (p116VavBtn) p116VavBtn.addEventListener('click', submitP116AddVav);
  const p116EcoBtn = document.getElementById('p116-eco-create');
  if (p116EcoBtn) p116EcoBtn.addEventListener('click', submitP116AddEco);
  for (const id of ['p116-ahu-name', 'p116-vav-name', 'p116-eco-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.addEventListener('input', () => {
      inp.setAttribute('aria-invalid', 'false');
      inp.removeAttribute('aria-describedby');
    });
  }
  const p117OpenBtn = document.getElementById('btn-p117-open');
  if (p117OpenBtn) p117OpenBtn.addEventListener('click', openHeatPumpRadiantToolsModal);
  const p117ModalEl = document.getElementById('modal-p117');
  if (p117ModalEl) p117ModalEl.addEventListener('click', e => { if (e.target === p117ModalEl) closeHeatPumpRadiantToolsModal(); });
  const p117CloseBtn = document.getElementById('btn-p117-close');
  if (p117CloseBtn) p117CloseBtn.addEventListener('click', closeHeatPumpRadiantToolsModal);
  const p117VrfBtn = document.getElementById('p117-vrf-create');
  if (p117VrfBtn) p117VrfBtn.addEventListener('click', submitP117AddVrf);
  const p117GshpBtn = document.getElementById('p117-gshp-create');
  if (p117GshpBtn) p117GshpBtn.addEventListener('click', submitP117AddGshp);
  const p117RadBtn = document.getElementById('p117-rad-create');
  if (p117RadBtn) p117RadBtn.addEventListener('click', submitP117AddRad);
  const p118OpenBtn = document.getElementById('btn-p118-open');
  if (p118OpenBtn) p118OpenBtn.addEventListener('click', openInteropRoundtripModal);
  const p118ModalEl = document.getElementById('modal-p118');
  if (p118ModalEl) p118ModalEl.addEventListener('click', e => { if (e.target === p118ModalEl) closeInteropRoundtripModal(); });
  const p118CloseBtn = document.getElementById('btn-p118-close');
  if (p118CloseBtn) p118CloseBtn.addEventListener('click', closeInteropRoundtripModal);
  const p118AuditBtn = document.getElementById('p118-run-audit');
  if (p118AuditBtn) p118AuditBtn.addEventListener('click', runP118RoundtripAudit);
  const p118PreflightBtn = document.getElementById('p118-run-preflight');
  if (p118PreflightBtn) p118PreflightBtn.addEventListener('click', runP118PreflightInspect);
  const p118StreamsBtn = document.getElementById('p118-refresh-streams');
  if (p118StreamsBtn) p118StreamsBtn.addEventListener('click', refreshP118Streams);
  const p119OpenBtn = document.getElementById('btn-p119-open');
  if (p119OpenBtn) p119OpenBtn.addEventListener('click', openP119Modal);
  const p119ModalEl = document.getElementById('modal-p119');
  if (p119ModalEl) p119ModalEl.addEventListener('click', e => { if (e.target === p119ModalEl) closeP119Modal(); });
  document.addEventListener('keydown', handleP119FocusTrap);
  const p119CloseBtn = document.getElementById('btn-p119-close');
  if (p119CloseBtn) p119CloseBtn.addEventListener('click', closeP119Modal);
  const p119ApplyTxBtn = document.getElementById('p119-apply-transform');
  if (p119ApplyTxBtn) p119ApplyTxBtn.addEventListener('click', applyP119BatchTransform);
  const p119ApplySbBtn = document.getElementById('p119-apply-sb');
  if (p119ApplySbBtn) p119ApplySbBtn.addEventListener('click', applyP119SectionBoxDrag);
  const p119RayBtn = document.getElementById('p119-run-raycast');
  if (p119RayBtn) p119RayBtn.addEventListener('click', runP119RaycastDiagnostic);
  const snapModeSel = document.getElementById('snap-mode-select');
  if (snapModeSel) snapModeSel.addEventListener('change', () => {
    state.snapMode = snapModeSel.value || 'all';
    setStatus('Snap mode: ' + state.snapMode);
  });
  const marqueeBtn = document.getElementById('btn-marquee-select');
  if (marqueeBtn) marqueeBtn.addEventListener('click', () => {
    state.marqueeMode = !state.marqueeMode;
    marqueeBtn.classList.toggle('active', state.marqueeMode);
    marqueeBtn.setAttribute('aria-pressed', state.marqueeMode ? 'true' : 'false');
    setStatus('Marquee Multi-Select ' + (state.marqueeMode ? 'ON (L-to-R: Window, R-to-L: Crossing)' : 'OFF'));
  });
  for (const id of ['p117-vrf-name', 'p117-gshp-name', 'p117-rad-name']) {
    const inp = document.getElementById(id);
    if (inp) inp.addEventListener('input', () => {
      inp.setAttribute('aria-invalid', 'false');
      inp.removeAttribute('aria-describedby');
    });
  }
  const selAllBtn = document.getElementById('btn-select-filtered');
  if (selAllBtn) selAllBtn.addEventListener('click', selectFilteredElements);
  const clearSelBtn = document.getElementById('btn-clear-selection');
  if (clearSelBtn) clearSelBtn.addEventListener('click', clearSelection);
  document.getElementById('btn-undo').addEventListener('click', undoAction);
  document.getElementById('btn-redo').addEventListener('click', redoAction);
  const sbToggleBtn = document.getElementById('btn-toggle-section-box');
  if (sbToggleBtn) sbToggleBtn.addEventListener('click', toggleSectionBoxToolbar);
  const elemFilterInp = document.getElementById('elem-filter-input');
  if (elemFilterInp) {
    elemFilterInp.addEventListener('input', () => {
      state.elemFilter = elemFilterInp.value || '';
      renderElementList();
    });
  }
  document.getElementById('btn-sync-cloud').addEventListener('click', syncToCloud);
  document.getElementById('btn-open-auth').addEventListener('click', openAuthModal);
  document.getElementById('btn-auth-cancel').addEventListener('click', closeAuthModal);
  document.getElementById('btn-auth-save').addEventListener('click', saveAuthToken);
  document.getElementById('btn-place-elem').addEventListener('click', addElement);

  document.getElementById('sb-enabled').addEventListener('change', previewSectionBoxLocal);
  for (const id of ['sb-min-x', 'sb-max-x', 'sb-min-y', 'sb-max-y', 'sb-min-z', 'sb-max-z']) {
    document.getElementById(id).addEventListener('input', previewSectionBoxLocal);
  }
  document.getElementById('btn-sb-apply').addEventListener('click', syncSectionBox);
  document.getElementById('btn-sb-reset').addEventListener('click', resetSectionBox);

  for (const id of ['vis-arch', 'vis-struct', 'vis-mep', 'vis-pc']) {
    document.getElementById(id).addEventListener('change', render3d);
  }
  document.getElementById('cam-iso').addEventListener('click', () => setCam(-0.68, 0.52, '3D Isometric'));
  document.getElementById('cam-top').addEventListener('click', () => setCam(0.0, 1.55, 'Top Plan'));
  document.getElementById('cam-front').addEventListener('click', () => setCam(0.0, 0.02, 'Front Elevation'));
  document.getElementById('cam-reset').addEventListener('click', resetCam);

  // Phase 4: WebGL2 toggle, 4-View Split toggle, Snap controls, and BCF Pin controls
  const renderBtn = document.getElementById('btn-toggle-render');
  if (renderBtn) {
    renderBtn.addEventListener('click', () => {
      state.useWebGl = !state.useWebGl;
      if (state.useWebGl && (!state.glState || state.glState.lost)) {
        initWebGl2();
      }
      updateRenderModeButton();
      render3d();
    });
  }
  const lodSel = document.getElementById('lod-mode-select');
  if (lodSel) {
    lodSel.addEventListener('change', () => {
      state.lodMode = lodSel.value || 'auto';
      render3d();
      streamSceneChunks(state.lodMode);
    });
  }
  const splitBtn = document.getElementById('btn-split-view');
  if (splitBtn) {
    splitBtn.addEventListener('click', () => {
      state.splitView = !state.splitView;
      const grid = document.getElementById('viewport-grid');
      if (grid) grid.classList.toggle('split', state.splitView);
      splitBtn.classList.toggle('active-mode', state.splitView);
      splitBtn.textContent = state.splitView ? 'Single 3D' : '4-View Split';
      render3d();
    });
  }
  const snapCb = document.getElementById('snap-enabled');
  if (snapCb) {
    snapCb.addEventListener('change', () => {
      state.snapEnabled = Boolean(snapCb.checked);
      setStatus('Snap ' + (state.snapEnabled ? 'ON (' + state.snapStep + 'm)' : 'OFF'));
    });
  }
  const snapSel = document.getElementById('snap-step');
  if (snapSel) {
    snapSel.addEventListener('change', () => {
      const v = Number(snapSel.value);
      if (Number.isFinite(v) && v >= 0.05 && v <= 10) {
        state.snapStep = v;
        setStatus('Snap grid set to ' + v.toFixed(2) + ' m');
      }
    });
  }
  const pinModeBtn = document.getElementById('btn-bcf-pin-mode');
  if (pinModeBtn) {
    pinModeBtn.addEventListener('click', () => {
      state.bcfPinMode = !state.bcfPinMode;
      if (state.bcfPinMode && state.draft2dMode) {
        state.draft2dMode = false;
        state.draft2dStroke = null;
        updateDraft2dButton();
      }
      updateBcfPinModeButton();
      const vpEl = document.getElementById('viewport');
      if (vpEl) vpEl.style.cursor = state.bcfPinMode ? 'crosshair' : 'grab';
      setStatus(state.bcfPinMode ? 'BCF Pin mode active — click model to drop pin' : 'BCF Pin mode off');
    });
  }
  const draftBtn = document.getElementById('btn-draft-2d');
  if (draftBtn) {
    draftBtn.addEventListener('click', () => {
      state.draft2dMode = !state.draft2dMode;
      state.draft2dStroke = null;
      if (state.draft2dMode) {
        if (state.bcfPinMode) {
          state.bcfPinMode = false;
          updateBcfPinModeButton();
        }
        if (!state.splitView) {
          state.splitView = true;
          const grid = document.getElementById('viewport-grid');
          if (grid) grid.classList.add('split');
          if (splitBtn) {
            splitBtn.classList.add('active-mode');
            splitBtn.textContent = 'Single 3D';
          }
        }
      }
      updateDraft2dButton();
      render3d();
      setStatus(state.draft2dMode
        ? 'Draft 2D active (' + state.draft2dCategory + ') — drag in Plan, Section, or Elevation pane'
        : 'Draft 2D mode off');
    });
  }
  const draftCatSel = document.getElementById('draft-category');
  if (draftCatSel) {
    draftCatSel.addEventListener('change', () => {
      state.draft2dCategory = draftCatSel.value || 'Wall';
      if (state.draft2dMode) {
        setStatus('Draft 2D category set to ' + state.draft2dCategory);
      }
    });
  }
  const bcfCancelBtn = document.getElementById('btn-bcf-cancel');
  if (bcfCancelBtn) bcfCancelBtn.addEventListener('click', closeBcfPinModal);
  const bcfSubmitBtn = document.getElementById('btn-bcf-submit');
  if (bcfSubmitBtn) bcfSubmitBtn.addEventListener('click', submitBcfPinModal);
  const bcfTitleInp = document.getElementById('bcf-pin-title');
  if (bcfTitleInp) {
    bcfTitleInp.addEventListener('keydown', e => {
      if (e.key === 'Enter') { e.preventDefault(); submitBcfPinModal(); }
    });
  }

  for (const [cid, kind] of [['view-plan', 'plan'], ['view-section', 'section'], ['view-elev', 'elev']]) {
    const oc = document.getElementById(cid);
    if (!oc) continue;
    oc.addEventListener('mousedown', e => {
      if (!state.draft2dMode || e.button !== 0) return;
      const rect = oc.getBoundingClientRect();
      const pt = orthoScreenToWorld(kind, e.clientX - rect.left, e.clientY - rect.top);
      if (!pt) return;
      state.draft2dStroke = { kind, cid, startU: pt[0], startV: pt[1], curU: pt[0], curV: pt[1] };
      renderOrthoViews();
    });
    oc.addEventListener('click', e => {
      if (state.draft2dMode) return;
      const rect = oc.getBoundingClientRect();
      const mx = e.clientX - rect.left;
      const my = e.clientY - rect.top;
      if (!state.bcfPinMode) {
        const pinHits = (state.orthoPinHits && state.orthoPinHits[kind]) || [];
        for (let i = pinHits.length - 1; i >= 0; i--) {
          const ph = pinHits[i];
          if (Math.hypot(mx - ph.x, my - ph.y) <= ph.r) {
            focusBcfPin(ph.pin);
            return;
          }
        }
      }
      const hits = state.orthoHits[kind] || [];
      let hitId = null;
      for (let i = hits.length - 1; i >= 0; i--) {
        const b = hits[i];
        if (mx >= b.x && mx <= b.x + b.w && my >= b.y && my <= b.y + b.h) {
          hitId = b.id;
          break;
        }
      }
      if (state.bcfPinMode) {
        if (hitId != null && state.scene) {
          const el = state.scene.elements.find(item => item.id === hitId);
          if (el) {
            openBcfPinModal([
              (el.bbox_min_m[0] + el.bbox_max_m[0]) * 0.5,
              (el.bbox_min_m[1] + el.bbox_max_m[1]) * 0.5,
              el.bbox_max_m[2],
            ], ['el-' + el.id]);
            return;
          }
        }
        const meta = state.orthoMeta && state.orthoMeta[kind];
        if (meta && meta.scale > 0) {
          const u = (mx - meta.cx) / meta.scale;
          const v = (meta.cy - my) / meta.scale;
          const pt = kind === 'plan'
            ? [meta.tx + u, meta.ty + v, 0]
            : (kind === 'section'
              ? [meta.tx + u, meta.ty, v]
              : [meta.tx, meta.ty + u, v]);
          openBcfPinModal(pt, []);
          return;
        }
      }
      selectElement(hitId);
    });
  }

  for (const btn of document.querySelectorAll('.tabs button[data-tab]')) {
    btn.addEventListener('click', () => switchTab(btn.dataset.tab));
  }

  document.getElementById('auth-token-input').addEventListener('keydown', e => {
    if (e.key === 'Enter') { e.preventDefault(); saveAuthToken(); }
  });
  function cancelActiveDrag() {
    if (state.drag && state.drag.sectionFace && state.drag.origSectionBox) {
      state.sectionBox = state.drag.origSectionBox;
      syncSectionBoxInputs();
      setStatus('Section box drag cancelled');
    } else if (state.drag && state.drag.moveElems && state.drag.moveElems.length > 0) {
      for (const item of state.drag.moveElems) {
        item.el.bbox_min_m = item.origMin;
        item.el.bbox_max_m = item.origMax;
        item.el.yaw_rad = item.origYaw;
      }
      renderProperties();
      setStatus('Transform cancelled');
    } else if (state.drag && state.drag.moveElem && state.drag.origMin && state.drag.origMax) {
      state.drag.moveElem.bbox_min_m = state.drag.origMin;
      state.drag.moveElem.bbox_max_m = state.drag.origMax;
      renderProperties();
      setStatus('Transform cancelled');
    }
    state.marqueeRect = null;
    state.snapGuides = [];
    state.tempDims = [];
    state.drag = null;
    render3d();
  }

  window.addEventListener('blur', () => {
    if (state.drag) cancelActiveDrag();
    if (state.draft2dStroke) {
      state.draft2dStroke = null;
      renderOrthoViews();
    }
  });
  window.addEventListener('keydown', e => {
    if (e.key === 'Escape' && state.draft2dStroke) {
      state.draft2dStroke = null;
      renderOrthoViews();
      setStatus('2D draft stroke cancelled');
      return;
    }
    if (e.key === 'Escape' && state.draft2dMode) {
      state.draft2dMode = false;
      updateDraft2dButton();
      setStatus('Draft 2D mode cancelled');
      return;
    }
    if (e.key === 'Escape' && state.drag) {
      cancelActiveDrag();
      return;
    }
    if (e.key === 'Escape' && state.marqueeMode) {
      state.marqueeMode = false;
      const mqBtn = document.getElementById('btn-marquee-select');
      if (mqBtn) {
        mqBtn.classList.remove('active');
        mqBtn.setAttribute('aria-pressed', 'false');
      }
      const vpEl = document.getElementById('viewport');
      if (vpEl) vpEl.style.cursor = 'grab';
      setStatus('Marquee select mode cancelled');
      return;
    }
    const p119Modal = document.getElementById('modal-p119');
    if (e.key === 'Escape' && p119Modal && p119Modal.classList.contains('open')) {
      closeP119Modal();
      return;
    }
    const p120Modal = document.getElementById('modal-p120');
    if (e.key === 'Escape' && p120Modal && p120Modal.classList.contains('open')) {
      if (p121DragState) {
        cancelP121Drag();
        return;
      }
      closeP120Modal();
      return;
    }
    const bcfModal = document.getElementById('bcf-pin-modal');
    if (e.key === 'Escape' && bcfModal && bcfModal.classList.contains('open')) {
      closeBcfPinModal();
      return;
    }
    if (e.key === 'Escape' && state.bcfPinMode) {
      state.bcfPinMode = false;
      updateBcfPinModeButton();
      const vpEl = document.getElementById('viewport');
      if (vpEl) vpEl.style.cursor = 'grab';
      setStatus('BCF Pin mode cancelled');
      return;
    }
    const resetModal = document.getElementById('reset-scene-modal');
    if (e.key === 'Escape' && resetModal && resetModal.classList.contains('open')) {
      closeResetSceneModal();
      return;
    }
    const dupModal = document.getElementById('duplicate-modal');
    if (e.key === 'Escape' && dupModal && dupModal.classList.contains('open')) {
      closeDuplicateModal();
      return;
    }
    const mirModal = document.getElementById('mirror-modal');
    if (e.key === 'Escape' && mirModal && mirModal.classList.contains('open')) {
      closeMirrorModal();
      return;
    }
    const tfModal = document.getElementById('transform-modal');
    if (e.key === 'Escape' && tfModal && tfModal.classList.contains('open')) {
      closeTransformModal();
      return;
    }
    const alignModal = document.getElementById('align-modal');
    if (e.key === 'Escape' && alignModal && alignModal.classList.contains('open')) {
      closeAlignModal();
      return;
    }
    const matchModal = document.getElementById('match-type-modal');
    if (e.key === 'Escape' && matchModal && matchModal.classList.contains('open')) {
      closeMatchTypeModal();
      return;
    }
    const splitModal = document.getElementById('split-modal');
    if (e.key === 'Escape' && splitModal && splitModal.classList.contains('open')) {
      closeSplitModal();
      return;
    }
    const offsetModal = document.getElementById('offset-modal');
    if (e.key === 'Escape' && offsetModal && offsetModal.classList.contains('open')) {
      closeOffsetModal();
      return;
    }
    const groupModal = document.getElementById('group-modal');
    if (e.key === 'Escape' && groupModal && groupModal.classList.contains('open')) {
      closeGroupModal();
      return;
    }
    const radialModal = document.getElementById('radial-array-modal');
    if (e.key === 'Escape' && radialModal && radialModal.classList.contains('open')) {
      closeRadialArrayModal();
      return;
    }
    const scaleModal = document.getElementById('scale-modal');
    if (e.key === 'Escape' && scaleModal && scaleModal.classList.contains('open')) {
      closeScaleModal();
      return;
    }
    const csModal = document.getElementById('create-similar-modal');
    if (e.key === 'Escape' && csModal && csModal.classList.contains('open')) {
      closeCreateSimilarModal();
      return;
    }
    const plModal = document.getElementById('paste-levels-modal');
    if (e.key === 'Escape' && plModal && plModal.classList.contains('open')) {
      closePasteLevelsModal();
      return;
    }
    const ssModal = document.getElementById('selection-sets-modal');
    if (e.key === 'Escape' && ssModal && ssModal.classList.contains('open')) {
      closeSelectionSetsModal();
      return;
    }
    const eodModal = document.getElementById('override-graphics-modal');
    if (e.key === 'Escape' && eodModal && eodModal.classList.contains('open')) {
      closeOverrideGraphicsModal();
      return;
    }
    const vfModal = document.getElementById('view-filters-modal');
    if (e.key === 'Escape' && vfModal && vfModal.classList.contains('open')) {
      closeViewFiltersModal();
      return;
    }
    const laModal = document.getElementById('linear-array-modal');
    if (e.key === 'Escape' && laModal && laModal.classList.contains('open')) {
      closeLinearArrayModal();
      return;
    }
    const tgModal = document.getElementById('tag-all-modal');
    if (e.key === 'Escape' && tgModal && tgModal.classList.contains('open')) {
      closeTagAllModal();
      return;
    }
    const docModal = document.getElementById('doc-tools-modal');
    if (e.key === 'Escape' && docModal && docModal.classList.contains('open')) {
      closeDocToolsModal();
      return;
    }
    const dnModal = document.getElementById('datum-notes-modal');
    if (e.key === 'Escape' && dnModal && dnModal.classList.contains('open')) {
      closeDatumNotesModal();
      return;
    }
    const dtModal = document.getElementById('detail-tools-modal');
    if (e.key === 'Escape' && dtModal && dtModal.classList.contains('open')) {
      closeDetailToolsModal();
      return;
    }
    const spModal = document.getElementById('spatial-tools-modal');
    if (e.key === 'Escape' && spModal && spModal.classList.contains('open')) {
      closeSpatialToolsModal();
      return;
    }
    const opModal = document.getElementById('openings-tools-modal');
    if (e.key === 'Escape' && opModal && opModal.classList.contains('open')) {
      closeOpeningsToolsModal();
      return;
    }
    const faModal = document.getElementById('facade-tools-modal');
    if (e.key === 'Escape' && faModal && faModal.classList.contains('open')) {
      closeFacadeToolsModal();
      return;
    }
    const ciModal = document.getElementById('circulation-tools-modal');
    if (e.key === 'Escape' && ciModal && ciModal.classList.contains('open')) {
      closeCirculationToolsModal();
      return;
    }
    const envModal = document.getElementById('envelope-tools-modal');
    if (e.key === 'Escape' && envModal && envModal.classList.contains('open')) {
      closeEnvelopeToolsModal();
      return;
    }
    const fndModal = document.getElementById('foundations-tools-modal');
    if (e.key === 'Escape' && fndModal && fndModal.classList.contains('open')) {
      closeFoundationsToolsModal();
      return;
    }
    const frmModal = document.getElementById('framing-tools-modal');
    if (e.key === 'Escape' && frmModal && frmModal.classList.contains('open')) {
      closeFramingToolsModal();
      return;
    }
    const rnfModal = document.getElementById('reinforcement-tools-modal');
    if (e.key === 'Escape' && rnfModal && rnfModal.classList.contains('open')) {
      closeReinforcementToolsModal();
      return;
    }
    const hvacModal = document.getElementById('mep-hvac-tools-modal');
    if (e.key === 'Escape' && hvacModal && hvacModal.classList.contains('open')) {
      closeMepHvacToolsModal();
      return;
    }
    const plumbModal = document.getElementById('mep-plumbing-tools-modal');
    if (e.key === 'Escape' && plumbModal && plumbModal.classList.contains('open')) {
      closeMepPlumbingToolsModal();
      return;
    }
    const elecModal = document.getElementById('mep-electrical-tools-modal');
    if (e.key === 'Escape' && elecModal && elecModal.classList.contains('open')) {
      closeMepElectricalToolsModal();
      return;
    }
    const coordModal = document.getElementById('mep-coordination-tools-modal');
    if (e.key === 'Escape' && coordModal && coordModal.classList.contains('open')) {
      closeMepCoordinationToolsModal();
      return;
    }
    const siteModal = document.getElementById('site-civil-tools-modal');
    if (e.key === 'Escape' && siteModal && siteModal.classList.contains('open')) {
      closeSiteCivilToolsModal();
      return;
    }
    const constModal = document.getElementById('construction-tools-modal');
    if (e.key === 'Escape' && constModal && constModal.classList.contains('open')) {
      closeConstructionToolsModal();
      return;
    }
    const fmModal = document.getElementById('fm-tools-modal');
    if (e.key === 'Escape' && fmModal && fmModal.classList.contains('open')) {
      closeFmToolsModal();
      return;
    }
    const sustModal = document.getElementById('sustainability-tools-modal');
    if (e.key === 'Escape' && sustModal && sustModal.classList.contains('open')) {
      closeSustainabilityToolsModal();
      return;
    }
    const lsModal = document.getElementById('life-safety-tools-modal');
    if (e.key === 'Escape' && lsModal && lsModal.classList.contains('open')) {
      closeLifeSafetyToolsModal();
      return;
    }
    const slModal = document.getElementById('structural-loads-tools-modal');
    if (e.key === 'Escape' && slModal && slModal.classList.contains('open')) {
      closeStructuralLoadsToolsModal();
      return;
    }
    const hcModal = document.getElementById('healthcare-tools-modal');
    if (e.key === 'Escape' && hcModal && hcModal.classList.contains('open')) {
      closeHealthcareToolsModal();
      return;
    }
    const mcModal = document.getElementById('mission-critical-tools-modal');
    if (e.key === 'Escape' && mcModal && mcModal.classList.contains('open')) {
      closeMissionCriticalToolsModal();
      return;
    }
    const tiModal = document.getElementById('transit-infra-tools-modal');
    if (e.key === 'Escape' && tiModal && tiModal.classList.contains('open')) {
      closeTransitInfraToolsModal();
      return;
    }
    const avModal = document.getElementById('assembly-venue-tools-modal');
    if (e.key === 'Escape' && avModal && avModal.classList.contains('open')) {
      closeAssemblyVenueToolsModal();
      return;
    }
    const wtModal = document.getElementById('water-treatment-tools-modal');
    if (e.key === 'Escape' && wtModal && wtModal.classList.contains('open')) {
      closeWaterTreatmentToolsModal();
      return;
    }
    const reModal = document.getElementById('renewable-energy-tools-modal');
    if (e.key === 'Escape' && reModal && reModal.classList.contains('open')) {
      closeRenewableEnergyToolsModal();
      return;
    }
    const maritimeModal = document.getElementById('maritime-coastal-tools-modal');
    if (e.key === 'Escape' && maritimeModal && maritimeModal.classList.contains('open')) {
      closeMaritimeCoastalToolsModal();
      return;
    }
    const highwayModal = document.getElementById('highway-infra-tools-modal');
    if (e.key === 'Escape' && highwayModal && highwayModal.classList.contains('open')) {
      closeHighwayInfraToolsModal();
      return;
    }
    const hydroGeoModal = document.getElementById('hydro-geo-tools-modal');
    if (e.key === 'Escape' && hydroGeoModal && hydroGeoModal.classList.contains('open')) {
      closeHydroGeoToolsModal();
      return;
    }
    const offshoreGeoModal = document.getElementById('offshore-geo-tools-modal');
    if (e.key === 'Escape' && offshoreGeoModal && offshoreGeoModal.classList.contains('open')) {
      closeOffshoreGeoToolsModal();
      return;
    }
    const miningProcModal = document.getElementById('mining-processing-tools-modal');
    if (e.key === 'Escape' && miningProcModal && miningProcModal.classList.contains('open')) {
      closeMiningProcessingToolsModal();
      return;
    }
    const cvfModal = document.getElementById('cryo-vessel-flare-tools-modal');
    if (e.key === 'Escape' && cvfModal && cvfModal.classList.contains('open')) {
      closeCryoVesselFlareToolsModal();
      return;
    }
    const nsModal = document.getElementById('nuclear-shielding-tools-modal');
    if (e.key === 'Escape' && nsModal && nsModal.classList.contains('open')) {
      closeNuclearShieldingToolsModal();
      return;
    }
    const alModal = document.getElementById('aerospace-launch-tools-modal');
    if (e.key === 'Escape' && alModal && alModal.classList.contains('open')) {
      closeAerospaceLaunchToolsModal();
      return;
    }
    const p101Modal = document.getElementById('modal-p101');
    if (e.key === 'Escape' && p101Modal && p101Modal.classList.contains('open')) {
      closeSemiconductorFabToolsModal();
      return;
    }
    const p102Modal = document.getElementById('modal-p102');
    if (e.key === 'Escape' && p102Modal && p102Modal.classList.contains('open')) {
      closeBiopharmaGmpToolsModal();
      return;
    }
    const p103Modal = document.getElementById('modal-p103');
    if (e.key === 'Escape' && p103Modal && p103Modal.classList.contains('open')) {
      closeColdChainFoodToolsModal();
      return;
    }
    const p104Modal = document.getElementById('modal-p104');
    if (e.key === 'Escape' && p104Modal && p104Modal.classList.contains('open')) {
      closeBatteryGigafactoryToolsModal();
      return;
    }
    const p105Modal = document.getElementById('modal-p105');
    if (e.key === 'Escape' && p105Modal && p105Modal.classList.contains('open')) {
      closeGreenHydrogenToolsModal();
      return;
    }
    const p106Modal = document.getElementById('modal-p106');
    if (e.key === 'Escape' && p106Modal && p106Modal.classList.contains('open')) {
      closeCarbonCaptureToolsModal();
      return;
    }
    const p107Modal = document.getElementById('modal-p107');
    if (e.key === 'Escape' && p107Modal && p107Modal.classList.contains('open')) {
      closeDistrictEnergyToolsModal();
      return;
    }
    const p108Modal = document.getElementById('modal-p108');
    if (e.key === 'Escape' && p108Modal && p108Modal.classList.contains('open')) {
      closeControlledAgToolsModal();
      return;
    }
    const p109Modal = document.getElementById('modal-p109');
    if (e.key === 'Escape' && p109Modal && p109Modal.classList.contains('open')) {
      closeAquaticNatatoriumToolsModal();
      return;
    }
    const p110Modal = document.getElementById('modal-p110');
    if (e.key === 'Escape' && p110Modal && p110Modal.classList.contains('open')) {
      closeIceRinkToolsModal();
      return;
    }
    const p111Modal = document.getElementById('modal-p111');
    if (e.key === 'Escape' && p111Modal && p111Modal.classList.contains('open')) {
      closeCommercialKitchenToolsModal();
      return;
    }
    const p112Modal = document.getElementById('modal-p112');
    if (e.key === 'Escape' && p112Modal && p112Modal.classList.contains('open')) {
      closeVerticalTransportToolsModal();
      return;
    }
    const p113Modal = document.getElementById('modal-p113');
    if (e.key === 'Escape' && p113Modal && p113Modal.classList.contains('open')) {
      closeParkingEvToolsModal();
      return;
    }
    const p114Modal = document.getElementById('modal-p114');
    if (e.key === 'Escape' && p114Modal && p114Modal.classList.contains('open')) {
      closeSteamPlantToolsModal();
      return;
    }
    const p115Modal = document.getElementById('modal-p115');
    if (e.key === 'Escape' && p115Modal && p115Modal.classList.contains('open')) {
      closeChillerPlantToolsModal();
      return;
    }
    const p116Modal = document.getElementById('modal-p116');
    if (e.key === 'Escape' && p116Modal && p116Modal.classList.contains('open')) {
      closeAirHandlingToolsModal();
      return;
    }
    const p117Modal = document.getElementById('modal-p117');
    if (e.key === 'Escape' && p117Modal && p117Modal.classList.contains('open')) {
      closeHeatPumpRadiantToolsModal();
      return;
    }
    const p118Modal = document.getElementById('modal-p118');
    if (e.key === 'Escape' && p118Modal && p118Modal.classList.contains('open')) {
      closeInteropRoundtripModal();
      return;
    }
    if (e.key === 'Escape' && document.getElementById('auth-modal').classList.contains('open')) {
      closeAuthModal();
      return;
    }
    const tag = e.target && e.target.tagName ? e.target.tagName.toLowerCase() : '';
    if (tag === 'input' || tag === 'textarea' || tag === 'select' || (e.target && e.target.isContentEditable)) return;
    const anyModalOpen = ['reset-scene-modal', 'auth-modal', 'bcf-pin-modal', 'duplicate-modal', 'mirror-modal', 'transform-modal', 'align-modal', 'match-type-modal', 'split-modal', 'offset-modal', 'group-modal', 'radial-array-modal', 'scale-modal', 'create-similar-modal', 'paste-levels-modal', 'selection-sets-modal', 'override-graphics-modal', 'view-filters-modal', 'linear-array-modal', 'tag-all-modal', 'doc-tools-modal', 'datum-notes-modal', 'detail-tools-modal', 'spatial-tools-modal', 'openings-tools-modal', 'facade-tools-modal', 'circulation-tools-modal', 'envelope-tools-modal', 'foundations-tools-modal', 'framing-tools-modal', 'reinforcement-tools-modal', 'mep-hvac-tools-modal', 'mep-plumbing-tools-modal', 'mep-electrical-tools-modal', 'mep-coordination-tools-modal', 'site-civil-tools-modal', 'construction-tools-modal', 'fm-tools-modal', 'sustainability-tools-modal', 'life-safety-tools-modal', 'structural-loads-tools-modal', 'healthcare-tools-modal', 'mission-critical-tools-modal', 'transit-infra-tools-modal', 'assembly-venue-tools-modal', 'water-treatment-tools-modal', 'renewable-energy-tools-modal', 'maritime-coastal-tools-modal', 'highway-infra-tools-modal', 'hydro-geo-tools-modal', 'offshore-geo-tools-modal', 'mining-processing-tools-modal', 'cryo-vessel-flare-tools-modal', 'nuclear-shielding-tools-modal', 'aerospace-launch-tools-modal', 'modal-p101', 'modal-p102', 'modal-p103', 'modal-p104', 'modal-p105', 'modal-p106', 'modal-p107', 'modal-p108', 'modal-p109', 'modal-p110', 'modal-p111', 'modal-p112', 'modal-p113', 'modal-p114', 'modal-p115', 'modal-p116', 'modal-p117', 'modal-p118'].some(id => {
      const m = document.getElementById(id);
      return m && m.classList.contains('open');
    });
    if (anyModalOpen) return;
    if ((e.key === 'Delete' || e.key === 'Backspace') && getLiveSelectedIds().length > 0) {
      e.preventDefault();
      deleteActiveSelection();
      return;
    }
    if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === 'z') {
      e.preventDefault();
      undoAction();
    } else if ((e.ctrlKey || e.metaKey) && (e.key.toLowerCase() === 'y' || (e.shiftKey && e.key.toLowerCase() === 'z'))) {
      e.preventDefault();
      redoAction();
    }
  });

  const vp = document.getElementById('viewport');
  vp.addEventListener('mousedown', e => {
    const rect = vp.getBoundingClientRect();
    const mx = e.clientX - rect.left;
    const my = e.clientY - rect.top;
    const sbHit = !state.bcfPinMode ? hitTestSectionBoxHandle(mx, my) : null;
    if (sbHit && state.sectionBox && state.sectionBox.enabled) {
      state.drag = {
        x: e.clientX,
        y: e.clientY,
        shift: false,
        moved: false,
        sectionFace: sbHit.face,
        sectionVec: sbHit.vec,
        origSectionBox: {
          enabled: state.sectionBox.enabled,
          min_m: state.sectionBox.min_m.slice(),
          max_m: state.sectionBox.max_m.slice(),
        },
        sectionDelta: 0,
      };
      return;
    }
    const gizmoHit = hitTestGizmoHandle(mx, my);
    const liveSelIds = getLiveSelectedIds();
    const selElems = state.scene
      ? liveSelIds.map(id => state.scene.elements.find(el => el.id === id)).filter(Boolean)
      : [];
    const selElem = state.selectedId != null && state.scene
      ? state.scene.elements.find(el => el.id === state.selectedId)
      : (selElems[0] || null);
    if (gizmoHit && selElems.length > 0 && !state.bcfPinMode) {
      const origStates = selElems.map(el => ({
        el,
        origMin: el.bbox_min_m.slice(),
        origMax: el.bbox_max_m.slice(),
        origYaw: Number(el.yaw_rad) || 0,
      }));
      state.drag = {
        x: e.clientX,
        y: e.clientY,
        startClientX: e.clientX,
        startClientY: e.clientY,
        shift: false,
        moved: false,
        gizmo: gizmoHit.kind,
        gizmoVec: gizmoHit.vec,
        gizmoOrigin: gizmoHit.origin ? gizmoHit.origin.slice() : [0, 0, 0],
        moveElem: selElem,
        moveElems: origStates,
        origMin: selElem ? selElem.bbox_min_m.slice() : null,
        origMax: selElem ? selElem.bbox_max_m.slice() : null,
        rawMin: selElem ? selElem.bbox_min_m.slice() : null,
        rawMax: selElem ? selElem.bbox_max_m.slice() : null,
        batchDelta: [0, 0, 0],
        appliedYawRad: 0,
        appliedYawDeg: 0,
      };
      return;
    }
    if ((state.marqueeMode || e.altKey) && !state.bcfPinMode) {
      state.marqueeRect = { x1: mx, y1: my, x2: mx, y2: my };
      state.drag = { x: e.clientX, y: e.clientY, marquee: true, moved: false };
      render3d();
      return;
    }
    const moveElem = e.shiftKey && selElem && !state.bcfPinMode ? selElem : null;
    const origMin = moveElem ? moveElem.bbox_min_m.slice() : null;
    const origMax = moveElem ? moveElem.bbox_max_m.slice() : null;
    state.drag = {
      x: e.clientX,
      y: e.clientY,
      shift: e.shiftKey,
      moved: false,
      gizmo: null,
      moveElem,
      origMin,
      origMax,
      rawMin: origMin ? origMin.slice() : null,
      rawMax: origMax ? origMax.slice() : null,
    };
  });
  window.addEventListener('mousemove', e => {
    if (state.draft2dStroke) {
      const oc = document.getElementById(state.draft2dStroke.cid);
      if (oc) {
        const rect = oc.getBoundingClientRect();
        const pt = orthoScreenToWorld(state.draft2dStroke.kind, e.clientX - rect.left, e.clientY - rect.top);
        if (pt) {
          state.draft2dStroke.curU = pt[0];
          state.draft2dStroke.curV = pt[1];
          const du = Math.abs(pt[0] - state.draft2dStroke.startU);
          const dv = Math.abs(pt[1] - state.draft2dStroke.startV);
          setStatus('Drafting ' + state.draft2dCategory + ': ' + du.toFixed(2) + 'm × ' + dv.toFixed(2) + 'm');
          renderOrthoViews();
        }
      }
      return;
    }
    if (!state.drag) {
      const rect = vp.getBoundingClientRect();
      const mx = e.clientX - rect.left;
      const my = e.clientY - rect.top;
      const sbHit = state.bcfPinMode ? null : hitTestSectionBoxHandle(mx, my);
      const nextSb = sbHit ? sbHit.face : null;
      const hit = (state.bcfPinMode || nextSb) ? null : hitTestGizmoHandle(mx, my);
      const nextHover = hit ? hit.kind : null;
      if (nextHover !== state.hoveredGizmo || nextSb !== state.hoveredSectionHandle) {
        state.hoveredGizmo = nextHover;
        state.hoveredSectionHandle = nextSb;
        vp.style.cursor = state.bcfPinMode
          ? 'crosshair'
          : (nextSb ? 'ns-resize' : (nextHover === 'rot-z' ? 'grabbing' : (nextHover ? 'move' : (state.marqueeMode ? 'crosshair' : 'grab'))));
        render3d();
      }
      return;
    }
    if (state.drag.marquee && state.marqueeRect) {
      const rect = vp.getBoundingClientRect();
      state.marqueeRect.x2 = e.clientX - rect.left;
      state.marqueeRect.y2 = e.clientY - rect.top;
      if (Math.abs(state.marqueeRect.x2 - state.marqueeRect.x1) + Math.abs(state.marqueeRect.y2 - state.marqueeRect.y1) > 4) {
        state.drag.moved = true;
      }
      render3d();
      return;
    }
    const dx = e.clientX - state.drag.x;
    const dy = e.clientY - state.drag.y;
    if (Math.abs(dx) + Math.abs(dy) > 3) state.drag.moved = true;
    if (state.drag.sectionFace && state.sectionBox) {
      const w = vp.clientWidth || 800;
      const h = vp.clientHeight || 600;
      const axis = state.drag.sectionVec;
      const p0 = projectPoint([0, 0, 0], w, h);
      const p1 = projectPoint(axis, w, h);
      const sx = p1[0] - p0[0];
      const sy = p1[1] - p0[1];
      const denom = sx * sx + sy * sy;
      const deltaM = denom >= 36 ? ((dx * sx + dy * sy) / denom) : 0;
      const face = state.drag.sectionFace;
      const isMax = face.startsWith('max_');
      const idx = face.endsWith('x') ? 0 : (face.endsWith('y') ? 1 : 2);
      const signedDelta = isMax ? deltaM : -deltaM;
      state.drag.sectionDelta += signedDelta;
      const origVal = isMax ? state.drag.origSectionBox.max_m[idx] : state.drag.origSectionBox.min_m[idx];
      let nextVal = origVal + state.drag.sectionDelta;
      if (state.snapEnabled) {
        const step = Math.max(0.05, Number(state.snapStep) || 0.25);
        nextVal = Math.round(nextVal / step) * step;
      }
      if (isMax) {
        nextVal = Math.max(state.sectionBox.min_m[idx] + 0.20, nextVal);
        state.sectionBox.max_m[idx] = nextVal;
      } else {
        nextVal = Math.min(state.sectionBox.max_m[idx] - 0.20, nextVal);
        state.sectionBox.min_m[idx] = nextVal;
      }
      syncSectionBoxInputs();
      setStatus('Section Box ' + face + ' = ' + nextVal.toFixed(2) + ' m');
      state.drag.x = e.clientX;
      state.drag.y = e.clientY;
      render3d();
      return;
    }
    if (state.drag.gizmo && state.drag.moveElems && state.drag.moveElems.length > 0) {
      const el = state.drag.moveElem;
      const w = vp.clientWidth || 800;
      const h = vp.clientHeight || 600;
      if (state.drag.gizmo === 'rot-z') {
        const pivot = state.drag.gizmoOrigin;
        const rawDeg = (e.clientX - state.drag.startClientX) * 0.75;
        const snapDeg = state.snapEnabled && !e.altKey ? Math.round(rawDeg / 15) * 15 : Math.round(rawDeg);
        const rotRad = (snapDeg * Math.PI) / 180;
        const cosR = Math.cos(rotRad);
        const sinR = Math.sin(rotRad);
        state.drag.appliedYawDeg = snapDeg;
        state.drag.appliedYawRad = rotRad;
        for (const item of state.drag.moveElems) {
          const hx = 0.5 * (item.origMax[0] - item.origMin[0]);
          const hy = 0.5 * (item.origMax[1] - item.origMin[1]);
          const ocx = 0.5 * (item.origMin[0] + item.origMax[0]);
          const ocy = 0.5 * (item.origMin[1] + item.origMax[1]);
          const rx = ocx - pivot[0];
          const ry = ocy - pivot[1];
          const ncx = pivot[0] + rx * cosR - ry * sinR;
          const ncy = pivot[1] + rx * sinR + ry * cosR;
          item.el.bbox_min_m = [ncx - hx, ncy - hy, item.origMin[2]];
          item.el.bbox_max_m = [ncx + hx, ncy + hy, item.origMax[2]];
          item.el.yaw_rad = item.origYaw + rotRad;
        }
        setStatus('Rotate ' + state.drag.moveElems.length + ' element(s): ' + snapDeg.toFixed(0) + ' deg');
      } else if (state.drag.gizmo === 'scale' && el) {
        const zoom = Math.max(8, state.cam.zoom);
        const cy = Math.cos(state.cam.yaw);
        const sy = Math.sin(state.cam.yaw);
        const spRaw = Math.sin(state.cam.pitch);
        const sp = Math.abs(spRaw) < 0.2 ? (spRaw < 0 ? -0.2 : 0.2) : spRaw;
        const rx = dx / zoom;
        const ry = dy / (zoom * sp);
        const deltaX = rx * cy + ry * sy;
        const deltaY = -rx * sy + ry * cy;
        const curLx = Math.max(0.05, Math.min(500, (state.drag.rawMax[0] - state.drag.rawMin[0]) + deltaX));
        const curWy = Math.max(0.05, Math.min(500, (state.drag.rawMax[1] - state.drag.rawMin[1]) + deltaY));
        state.drag.rawMax[0] = state.drag.rawMin[0] + curLx;
        state.drag.rawMax[1] = state.drag.rawMin[1] + curWy;
        const snapped = computeSnapTransform(el, state.drag.rawMin, state.drag.rawMax, state.drag.origMin, 'scale');
        el.bbox_min_m = snapped.min;
        el.bbox_max_m = snapped.max;
        state.snapGuides = snapped.guides;
        state.tempDims = snapped.tempDims;
        setStatus(
          'Resize #' + el.id + ': ' + (el.bbox_max_m[0] - el.bbox_min_m[0]).toFixed(2) +
          'm x ' + (el.bbox_max_m[1] - el.bbox_min_m[1]).toFixed(2) + 'm'
        );
      } else {
        const axis = state.drag.gizmoVec;
        const p0 = projectPoint([0, 0, 0], w, h);
        const p1 = projectPoint(axis, w, h);
        const sx = p1[0] - p0[0];
        const sy = p1[1] - p0[1];
        const denom = sx * sx + sy * sy;
        const deltaM = denom >= 36 ? ((dx * sx + dy * sy) / denom) : 0;
        const idx = state.drag.gizmo === 'x' ? 0 : (state.drag.gizmo === 'y' ? 1 : 2);
        state.drag.rawMin[idx] += deltaM;
        state.drag.rawMax[idx] += deltaM;
        const snapped = computeSnapTransform(el, state.drag.rawMin, state.drag.rawMax, state.drag.origMin, 'move');
        const bd = [
          snapped.min[0] - state.drag.origMin[0],
          snapped.min[1] - state.drag.origMin[1],
          snapped.min[2] - state.drag.origMin[2],
        ];
        state.drag.batchDelta = bd;
        if (state.drag.moveElems.length > 1) {
          for (const item of state.drag.moveElems) {
            item.el.bbox_min_m = [item.origMin[0] + bd[0], item.origMin[1] + bd[1], item.origMin[2] + bd[2]];
            item.el.bbox_max_m = [item.origMax[0] + bd[0], item.origMax[1] + bd[1], item.origMax[2] + bd[2]];
          }
          setStatus(
            'Move ' + state.drag.moveElems.length + ' elements ' + state.drag.gizmo.toUpperCase() +
            ' (' + (bd[idx] >= 0 ? '+' : '') + bd[idx].toFixed(2) + 'm)'
          );
        } else {
          el.bbox_min_m = snapped.min;
          el.bbox_max_m = snapped.max;
          setStatus('Move #' + el.id + ' ' + state.drag.gizmo.toUpperCase() + ' = ' + el.bbox_min_m[idx].toFixed(2) + 'm');
        }
        state.snapGuides = snapped.guides;
        state.tempDims = snapped.tempDims;
      }
      const editX = document.getElementById('edit-x');
      const editY = document.getElementById('edit-y');
      const editZ = document.getElementById('edit-z');
      const editDx = document.getElementById('edit-dx');
      const editDy = document.getElementById('edit-dy');
      if (editX) editX.value = el.bbox_min_m[0].toFixed(2);
      if (editY) editY.value = el.bbox_min_m[1].toFixed(2);
      if (editZ) editZ.value = el.bbox_min_m[2].toFixed(2);
      if (editDx) editDx.value = (el.bbox_max_m[0] - el.bbox_min_m[0]).toFixed(2);
      if (editDy) editDy.value = (el.bbox_max_m[1] - el.bbox_min_m[1]).toFixed(2);
    } else if (state.drag.moveElem) {
      const el = state.drag.moveElem;
      const zoom = Math.max(8, state.cam.zoom);
      const cy = Math.cos(state.cam.yaw);
      const sy = Math.sin(state.cam.yaw);
      const spRaw = Math.sin(state.cam.pitch);
      const sp = Math.abs(spRaw) < 0.2 ? (spRaw < 0 ? -0.2 : 0.2) : spRaw;
      const rx = dx / zoom;
      const ry = dy / (zoom * sp);
      const wx = rx * cy + ry * sy;
      const wy = -rx * sy + ry * cy;
      state.drag.rawMin[0] += wx;
      state.drag.rawMax[0] += wx;
      state.drag.rawMin[1] += wy;
      state.drag.rawMax[1] += wy;
      const snapped = computeSnapTransform(el, state.drag.rawMin, state.drag.rawMax, state.drag.origMin, 'move');
      el.bbox_min_m = snapped.min;
      el.bbox_max_m = snapped.max;
      state.snapGuides = snapped.guides;
      state.tempDims = snapped.tempDims;
      const editX = document.getElementById('edit-x');
      const editY = document.getElementById('edit-y');
      if (editX) editX.value = el.bbox_min_m[0].toFixed(2);
      if (editY) editY.value = el.bbox_min_m[1].toFixed(2);
    } else if (state.drag.shift) {
      state.cam.panX += dx;
      state.cam.panY += dy;
    } else {
      state.cam.yaw += dx * 0.008;
      state.cam.pitch = Math.max(-1.45, Math.min(1.55, state.cam.pitch + dy * 0.008));
    }
    state.drag.x = e.clientX;
    state.drag.y = e.clientY;
    render3d();
  });
  window.addEventListener('mouseup', e => {
    if (state.draft2dStroke) {
      const finished = state.draft2dStroke;
      state.draft2dStroke = null;
      renderOrthoViews();
      commitDraft2dStroke(finished);
      return;
    }
    state.snapGuides = [];
    state.tempDims = [];
    if (state.drag && state.drag.marquee) {
      const mRect = state.marqueeRect;
      state.marqueeRect = null;
      if (state.drag.moved && mRect && state.scene && Array.isArray(state.scene.elements)) {
        const isCrossing = mRect.x2 < mRect.x1;
        const minX = Math.min(mRect.x1, mRect.x2);
        const maxX = Math.max(mRect.x1, mRect.x2);
        const minY = Math.min(mRect.y1, mRect.y2);
        const maxY = Math.max(mRect.y1, mRect.y2);
        const w = vp.clientWidth || 800;
        const h = vp.clientHeight || 600;
        const hits = [];
        for (const el of state.scene.elements) {
          if (state.hiddenIds && state.hiddenIds.has(el.id)) continue;
          const b0 = el.bbox_min_m;
          const b1 = el.bbox_max_m;
          const cx = 0.5 * (b0[0] + b1[0]);
          const cy = 0.5 * (b0[1] + b1[1]);
          const yaw = Number(el.yaw_rad) || 0;
          const cs = Math.cos(yaw);
          const sn = Math.sin(yaw);
          const rawCorners = [
            [b0[0], b0[1], b0[2]], [b1[0], b0[1], b0[2]], [b1[0], b1[1], b0[2]], [b0[0], b1[1], b0[2]],
            [b0[0], b0[1], b1[2]], [b1[0], b0[1], b1[2]], [b1[0], b1[1], b1[2]], [b0[0], b1[1], b1[2]],
          ];
          const corners = Math.abs(yaw) > 1e-6
            ? rawCorners.map(pt => {
                const rx = pt[0] - cx;
                const ry = pt[1] - cy;
                return [cx + rx * cs - ry * sn, cy + rx * sn + ry * cs, pt[2]];
              })
            : rawCorners;
          let pMinX = Infinity, pMaxX = -Infinity, pMinY = Infinity, pMaxY = -Infinity;
          let allInside = true;
          for (const c of corners) {
            const p = projectPoint(c, w, h);
            if (p[0] < pMinX) pMinX = p[0];
            if (p[0] > pMaxX) pMaxX = p[0];
            if (p[1] < pMinY) pMinY = p[1];
            if (p[1] > pMaxY) pMaxY = p[1];
            if (p[0] < minX || p[0] > maxX || p[1] < minY || p[1] > maxY) allInside = false;
          }
          const overlaps = pMaxX >= minX && pMinX <= maxX && pMaxY >= minY && pMinY <= maxY;
          if (isCrossing ? overlaps : allInside) hits.push(el.id);
        }
        const additive = e.ctrlKey || e.metaKey || e.shiftKey;
        const nextSet = additive ? new Set(getLiveSelectedIds()) : new Set();
        for (const id of hits) nextSet.add(id);
        state.selectedIds = nextSet;
        const arr = Array.from(nextSet);
        state.selectedId = arr.length > 0 ? arr[0] : null;
        renderElementList();
        renderProperties();
        renderSchedules();
        updateDeleteButton();
        sendPresenceHeartbeat();
        setStatus((isCrossing ? 'Crossing' : 'Window') + ' marquee selected ' + arr.length + ' element(s)');
      }
      state.drag = null;
      render3d();
      return;
    }
    if (state.drag && state.drag.sectionFace && state.drag.moved && state.sectionBox) {
      const face = state.drag.sectionFace;
      const deltaM = state.drag.sectionDelta;
      const rollbackBox = state.drag.origSectionBox;
      apiJson('/api/studio/viewport/section-box/drag', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          face,
          delta_m: deltaM,
          snap_step_m: state.snapEnabled ? Math.max(0.05, Number(state.snapStep) || 0.25) : null,
        }),
      }).then(res => {
        if (res && res.section_box) {
          state.sectionBox = res.section_box;
          syncSectionBoxInputs();
        }
        refreshAll();
      }).catch(err => {
        if (rollbackBox) {
          state.sectionBox = rollbackBox;
          syncSectionBoxInputs();
          render3d();
        }
        setStatus('Section box drag failed: ' + err.message);
      });
    } else if (
      state.drag &&
      state.drag.gizmo &&
      state.drag.moved &&
      state.drag.moveElems &&
      (state.drag.gizmo === 'rot-z' || state.drag.moveElems.length > 1)
    ) {
      const moveElems = state.drag.moveElems;
      const bd = state.drag.batchDelta || [0, 0, 0];
      const yawDeg = state.drag.gizmo === 'rot-z' ? (state.drag.appliedYawDeg || 0) : 0;
      // Client mousemove already snapped bd / yawDeg via computeSnapTransform; disable server re-snap to prevent double-snapping.
      const body = {
        element_ids: moveElems.map(item => item.el.id),
        delta_m: state.drag.gizmo === 'rot-z' ? [0, 0, 0] : [bd[0], bd[1], bd[2]],
        delta_yaw_deg: yawDeg,
        snap: {
          enabled: false,
          mode: state.snapMode || 'all',
          grid_step_m: Math.max(0.05, Number(state.snapStep) || 0.25),
        },
      };
      apiJson('/api/studio/viewport/batch-transform', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
      }).then(() => refreshAll()).catch(err => {
        for (const item of moveElems) {
          item.el.bbox_min_m = item.origMin;
          item.el.bbox_max_m = item.origMax;
          item.el.yaw_rad = item.origYaw;
        }
        renderProperties();
        render3d();
        setStatus('Batch transform failed: ' + err.message);
      });
    } else if (state.drag && state.drag.moveElem && state.drag.moved) {
      const el = state.drag.moveElem;
      const rollbackMin = state.drag.origMin;
      const rollbackMax = state.drag.origMax;
      const patchBody = state.drag.gizmo === 'scale'
        ? {
          length_x_m: Math.max(0.05, el.bbox_max_m[0] - el.bbox_min_m[0]),
          width_y_m: Math.max(0.05, el.bbox_max_m[1] - el.bbox_min_m[1]),
        }
        : {
          x_m: el.bbox_min_m[0],
          y_m: el.bbox_min_m[1],
          z_m: el.bbox_min_m[2],
        };
      apiJson('/api/studio/elements/' + el.id, {
        method: 'PATCH',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(patchBody),
      }).then(() => refreshAll()).catch(err => {
        if (rollbackMin && rollbackMax) {
          el.bbox_min_m = rollbackMin;
          el.bbox_max_m = rollbackMax;
          renderProperties();
          render3d();
        }
        setStatus('Transform failed: ' + err.message);
      });
    } else if (state.drag && !state.drag.moved) {
      const rect = vp.getBoundingClientRect();
      const mx = e.clientX - rect.left;
      const my = e.clientY - rect.top;
      if (state.bcfPinMode) {
        let hitId = null;
        for (let i = state.renderedQuads.length - 1; i >= 0; i--) {
          if (pointInQuad(mx, my, state.renderedQuads[i].quad)) {
            hitId = state.renderedQuads[i].id;
            break;
          }
        }
        if (hitId != null && state.scene) {
          const el = state.scene.elements.find(item => item.id === hitId);
          if (el) {
            openBcfPinModal([
              (el.bbox_min_m[0] + el.bbox_max_m[0]) * 0.5,
              (el.bbox_min_m[1] + el.bbox_max_m[1]) * 0.5,
              el.bbox_max_m[2],
            ], ['el-' + el.id]);
          }
        } else {
          const w = vp.clientWidth || 800;
          const h = vp.clientHeight || 600;
          openBcfPinModal(unprojectGroundPoint(mx, my, w, h), []);
        }
      } else {
        const hitPin = hitTestBcfPin(mx, my);
        if (hitPin) {
          focusBcfPin(hitPin);
          switchTab('cloud');
        } else {
          let hitId = null;
          for (let i = state.renderedQuads.length - 1; i >= 0; i--) {
            if (pointInQuad(mx, my, state.renderedQuads[i].quad)) {
              hitId = state.renderedQuads[i].id;
              break;
            }
          }
          selectElement(hitId, { toggle: Boolean(hitId != null && (e.ctrlKey || e.metaKey || e.shiftKey)) });
        }
      }
    }
    state.drag = null;
    render3d();
  });
  vp.addEventListener('wheel', e => {
    e.preventDefault();
    state.cam.zoom = Math.max(6, Math.min(160, state.cam.zoom * (e.deltaY > 0 ? 0.92 : 1.08)));
    render3d();
  }, { passive: false });
  window.addEventListener('resize', render3d);
}

function buildClashQueryUrl(basePath) {
  const params = new URLSearchParams();
  const tol = Number.isFinite(state.clashToleranceM) ? Math.max(0, Math.min(1, state.clashToleranceM)) : 0;
  params.set('tolerance_m', tol.toFixed(3));
  if (state.clashDiscA && state.clashDiscA !== 'ALL') params.set('discipline_a', state.clashDiscA);
  if (state.clashDiscB && state.clashDiscB !== 'ALL') params.set('discipline_b', state.clashDiscB);
  if (state.clashIncludeHosted) params.set('include_hosted_openings', 'true');
  return basePath + '?' + params.toString();
}

function safeHexColor(raw, fallback) {
  return typeof raw === 'string' && /^#[0-9a-fA-F]{3,8}$/.test(raw) ? raw : fallback;
}

function reconcileHighlightedClash(report) {
  if (!state.highlightedClash) return;
  if (!report || !Array.isArray(report.clashes)) {
    state.highlightedClash = null;
    return;
  }
  const match = report.clashes.find(c => c.clash_key === state.highlightedClash.clash_key);
  state.highlightedClash = match || null;
}

function clearStaleWorksetConflictOverride() {
  if (!state.worksetConflictOverride || !state.collab || !Array.isArray(state.collab.workset_locks)) return;
  const me = state.collab.current_user || null;
  const targetWs = state.worksetConflictWorkset || activeWorksetForSelection();
  const stillLocked = state.collab.workset_locks.some(
    l => l.workset === targetWs && l.owner && (!me || l.owner !== me)
  );
  if (!stillLocked) {
    state.worksetConflictOverride = null;
    state.worksetConflictWorkset = null;
  }
}

function renderCollabPresenceBar() {
  const bar = document.getElementById('collab-presence-bar');
  if (!bar) return;
  bar.textContent = '';
  if (!state.collab || !Array.isArray(state.collab.presence) || state.collab.presence.length === 0) {
    return;
  }
  const me = state.collab.current_user || null;
  for (const p of state.collab.presence) {
    const chip = document.createElement('button');
    chip.type = 'button';
    chip.className = 'presence-chip' + (me && p.user === me ? ' self' : '');
    const ws = p.active_workset || 'General';
    const desc = p.user + ' · ' + ws + (p.active_view ? ' · ' + p.active_view : '') +
      (p.selected_element_id != null ? ' · Element #' + p.selected_element_id : '');
    chip.title = desc;
    chip.setAttribute('aria-label', 'Focus collaborator ' + desc);
    const dot = document.createElement('span');
    dot.className = 'presence-dot';
    dot.setAttribute('aria-hidden', 'true');
    dot.style.background = safeHexColor(p.color_hex, '#3b82f6');
    chip.appendChild(dot);
    const label = me && p.user === me ? p.user + ' (you)' : p.user;
    chip.appendChild(document.createTextNode(label));
    chip.addEventListener('click', () => {
      if (p.selected_element_id != null) {
        selectElement(p.selected_element_id);
      }
      if (Array.isArray(p.cursor_m) && p.cursor_m.length === 3 && p.cursor_m.every(Number.isFinite)) {
        state.cam.target = p.cursor_m.slice();
        state.cam.zoom = Math.max(state.cam.zoom, 42);
        render3d();
      }
      setStatus('Focused collaborator ' + p.user + ' [' + ws + ']');
    });
    bar.appendChild(chip);
  }
}

function renderWorksetConflictBanner() {
  const banner = document.getElementById('workset-conflict-banner');
  if (!banner) return;
  banner.textContent = '';

  let conflictMsg = null;
  let isHardError = false;

  if (state.worksetConflictOverride) {
    conflictMsg = state.worksetConflictOverride;
    isHardError = true;
  } else if (state.collab && Array.isArray(state.collab.workset_locks)) {
    const me = state.collab.current_user || null;
    const activeWs = activeWorksetForSelection();
    const lock = state.collab.workset_locks.find(
      l => l.workset === activeWs && l.owner && (!me || l.owner !== me)
    );
    if (lock) {
      const nowS = Math.floor(Date.now() / 1000);
      const remS = lock.expires_at_s ? Math.max(0, lock.expires_at_s - nowS) : 0;
      conflictMsg = 'Workset Conflict: "' + lock.workset + '" is locked by ' + lock.owner +
        (remS > 0 ? ' (' + remS + 's remaining)' : '') +
        ' — edits to elements on this workset will be rejected (409).';
    }
  }

  if (!conflictMsg) {
    banner.style.display = 'none';
    banner.classList.remove('error');
    return;
  }

  banner.style.display = 'flex';
  banner.classList.toggle('error', isHardError);

  const msgSpan = document.createElement('span');
  msgSpan.textContent = conflictMsg;
  banner.appendChild(msgSpan);

  const actions = document.createElement('span');
  actions.style.display = 'inline-flex';
  actions.style.gap = '6px';
  actions.style.flexShrink = '0';

  const wsBtn = document.createElement('button');
  wsBtn.type = 'button';
  wsBtn.textContent = 'View Worksets';
  wsBtn.addEventListener('click', () => switchTab('cloud'));
  actions.appendChild(wsBtn);

  if (state.worksetConflictOverride) {
    const dismissBtn = document.createElement('button');
    dismissBtn.type = 'button';
    dismissBtn.textContent = 'Dismiss';
    dismissBtn.addEventListener('click', () => {
      state.worksetConflictOverride = null;
      state.worksetConflictWorkset = null;
      renderWorksetConflictBanner();
    });
    actions.appendChild(dismissBtn);
  }
  banner.appendChild(actions);
}

async function runClashScan() {
  if (state.clashBusy) return;
  const seq = ++clashScanSeq;
  state.clashBusy = true;
  renderClashes(true);
  try {
    setStatus('Running AABB/SAT 3D clash detection scan...');
    const report = await apiJson(buildClashQueryUrl('/api/studio/clashes'));
    if (seq !== clashScanSeq) return;
    state.clashes = report;
    reconcileHighlightedClash(report);
    render3d();
    setStatus('Clash scan complete: ' + report.total_clashes + ' clash(es) (' +
      report.hard_clashes + ' Hard, ' + report.clearance_clashes + ' Clearance)');
  } catch (e) {
    if (seq !== clashScanSeq) return;
    setStatus('Clash scan failed: ' + e.message);
  } finally {
    state.clashBusy = false;
    renderClashes(true);
  }
}

async function syncClashesToBcf() {
  if (state.clashBusy) return;
  const seq = ++clashScanSeq;
  state.clashBusy = true;
  renderClashes(true);
  try {
    setStatus('Auto-generating deduplicated BCF clash pins...');
    const tol = Number.isFinite(state.clashToleranceM) ? Math.max(0, Math.min(1, state.clashToleranceM)) : 0.0;
    const payload = {
      tolerance_m: tol,
      discipline_a: state.clashDiscA === 'ALL' ? null : state.clashDiscA,
      discipline_b: state.clashDiscB === 'ALL' ? null : state.clashDiscB,
      include_hosted_openings: Boolean(state.clashIncludeHosted),
    };
    const res = await apiJson('/api/studio/clashes/sync-bcf', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    if (seq !== clashScanSeq) return;
    state.clashes = res.report;
    reconcileHighlightedClash(res.report);
    const wsOpen = state.ws && state.ws.readyState === WebSocket.OPEN;
    if (!wsOpen || res.created_count === 0) {
      // Refresh BCF pins + cloud status without redundant clash rescan when WS is offline
      const [bcfPins, cloud] = await Promise.all([
        apiJson('/api/studio/bcf/pins').catch(() => null),
        apiJson('/api/studio/cloud/status').catch(() => null),
      ]);
      if (Array.isArray(bcfPins)) state.bcfPins = bcfPins;
      if (cloud) state.cloud = cloud;
      renderCloud();
      render3d();
    }
    setStatus('BCF Sync complete: ' + res.created_count + ' created, ' +
      res.skipped_existing_count + ' existing deduplicated');
  } catch (e) {
    if (seq !== clashScanSeq) return;
    setStatus('BCF clash sync failed: ' + e.message);
  } finally {
    state.clashBusy = false;
    renderClashes(true);
  }
}

async function downloadClashExport(kind, filename) {
  try {
    setStatus('Generating ' + filename + '...');
    const res = await fetch(buildClashQueryUrl('/api/studio/export/' + kind), { headers: authHeaders() });
    if (res.status === 401) {
      openAuthModal();
      return;
    }
    if (!res.ok) throw new Error(await res.text());
    const blob = await res.blob();
    const a = document.createElement('a');
    a.href = URL.createObjectURL(blob);
    a.download = filename;
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1500);
    setStatus('Downloaded ' + filename + ' (' + blob.size + ' bytes)');
  } catch (e) {
    setStatus('Clash export failed: ' + e.message);
  }
}

function focusClash(clash) {
  if (state.highlightedClash && state.highlightedClash.clash_key === clash.clash_key) {
    state.highlightedClash = null;
    renderClashes(true);
    render3d();
    setStatus('Cleared clash highlight');
    return;
  }
  const prevWs = activeWorksetForSelection();
  state.highlightedClash = clash;
  state.selectedId = clash.element_a_id;
  if (activeWorksetForSelection() !== prevWs) {
    state.worksetConflictOverride = null;
    state.worksetConflictWorkset = null;
  }
  if (Array.isArray(clash.centroid_m) && clash.centroid_m.length === 3 && clash.centroid_m.every(Number.isFinite)) {
    state.cam.target = clash.centroid_m.slice();
    state.cam.zoom = Math.max(state.cam.zoom, 48);
  }
  renderWorksetConflictBanner();
  renderElementList();
  renderProperties();
  renderClashes(true);
  render3d();
  setStatus('Focused ' + clash.severity + ' clash ' + clash.clash_key + ' at (' +
    clash.centroid_m.map(v => Number(v).toFixed(2)).join(', ') + ') m');
}

function renderClashes(force) {
  const box = document.getElementById('tab-clashes');
  if (!box || box.style.display === 'none') return;
  if (!force && document.activeElement && box.contains(document.activeElement) &&
      (document.activeElement.tagName === 'INPUT' || document.activeElement.tagName === 'SELECT')) {
    return;
  }
  box.textContent = '';

  const report = state.clashes;

  const ctrlCard = document.createElement('div');
  ctrlCard.className = 'card';
  const ch = document.createElement('h4');
  ch.textContent = 'AABB / SAT Clash Detection Engine';
  ctrlCard.appendChild(ch);

  const grid = document.createElement('div');
  grid.className = 'form-grid';

  const tolLab = document.createElement('label');
  tolLab.textContent = 'Tolerance (m)';
  const tolInp = document.createElement('input');
  tolInp.type = 'number';
  tolInp.min = '0';
  tolInp.max = '1';
  tolInp.step = '0.02';
  tolInp.value = String(state.clashToleranceM);
  tolInp.addEventListener('input', () => {
    const v = Number(tolInp.value);
    if (Number.isFinite(v)) state.clashToleranceM = Math.max(0, Math.min(1, v));
  });
  tolInp.addEventListener('change', () => {
    const v = Number(tolInp.value);
    state.clashToleranceM = Number.isFinite(v) ? Math.max(0, Math.min(1, v)) : 0;
    tolInp.value = String(state.clashToleranceM);
  });
  tolLab.appendChild(tolInp);
  grid.appendChild(tolLab);

  const hostLab = document.createElement('label');
  hostLab.textContent = 'Hosted Openings';
  const hostSel = document.createElement('select');
  for (const [val, txt] of [['false', 'Skip Door/Win in Wall'], ['true', 'Include All']]) {
    const opt = document.createElement('option');
    opt.value = val;
    opt.textContent = txt;
    if (String(state.clashIncludeHosted) === val) opt.selected = true;
    hostSel.appendChild(opt);
  }
  hostSel.addEventListener('change', () => {
    state.clashIncludeHosted = hostSel.value === 'true';
  });
  hostLab.appendChild(hostSel);
  grid.appendChild(hostLab);

  const discOpts = ['ALL', 'Architecture', 'Structure', 'MEP'];
  const daLab = document.createElement('label');
  daLab.textContent = 'Discipline A';
  const daSel = document.createElement('select');
  for (const d of discOpts) {
    const opt = document.createElement('option');
    opt.value = d;
    opt.textContent = d;
    if (state.clashDiscA === d) opt.selected = true;
    daSel.appendChild(opt);
  }
  daSel.addEventListener('change', () => { state.clashDiscA = daSel.value; });
  daLab.appendChild(daSel);
  grid.appendChild(daLab);

  const dbLab = document.createElement('label');
  dbLab.textContent = 'Discipline B';
  const dbSel = document.createElement('select');
  for (const d of discOpts) {
    const opt = document.createElement('option');
    opt.value = d;
    opt.textContent = d;
    if (state.clashDiscB === d) opt.selected = true;
    dbSel.appendChild(opt);
  }
  dbSel.addEventListener('change', () => { state.clashDiscB = dbSel.value; });
  dbLab.appendChild(dbSel);
  grid.appendChild(dbLab);

  const runBtn = document.createElement('button');
  runBtn.type = 'button';
  runBtn.className = 'primary';
  runBtn.disabled = Boolean(state.clashBusy);
  runBtn.textContent = state.clashBusy ? 'Scanning...' : 'Run Clash Scan';
  runBtn.addEventListener('click', runClashScan);
  grid.appendChild(runBtn);

  const syncBtn = document.createElement('button');
  syncBtn.type = 'button';
  syncBtn.disabled = Boolean(state.clashBusy);
  syncBtn.textContent = 'Sync BCF Pins';
  syncBtn.addEventListener('click', syncClashesToBcf);
  grid.appendChild(syncBtn);

  const csvBtn = document.createElement('button');
  csvBtn.type = 'button';
  csvBtn.textContent = 'Export CSV';
  csvBtn.addEventListener('click', () => downloadClashExport('clash-csv', 'revcraft-clashes.csv'));
  grid.appendChild(csvBtn);

  const pdfBtn = document.createElement('button');
  pdfBtn.type = 'button';
  pdfBtn.textContent = 'Export PDF';
  pdfBtn.addEventListener('click', () => downloadClashExport('clash-pdf', 'revcraft-clashes.pdf'));
  grid.appendChild(pdfBtn);

  ctrlCard.appendChild(grid);
  box.appendChild(ctrlCard);

  if (!report) {
    const empty = document.createElement('div');
    empty.style.color = 'var(--muted)';
    empty.textContent = 'Click "Run Clash Scan" to detect 3D interferences.';
    box.appendChild(empty);
    return;
  }

  const sumCard = document.createElement('div');
  sumCard.className = 'card';
  const sh = document.createElement('h4');
  sh.textContent = 'Clash Summary (' + report.total_clashes + (report.truncated ? '+ capped' : '') + ')';
  sumCard.appendChild(sh);
  const kv = document.createElement('div');
  kv.className = 'kv';
  for (const [k, v] of [
    ['Hard Clashes', String(report.hard_clashes)],
    ['Clearance Clashes', String(report.clearance_clashes)],
    ['BCF Pins Linked', String(report.linked_bcf_count)],
    ['Tolerance', Number(report.tolerance_m).toFixed(3) + ' m'],
  ]) {
    const ks = document.createElement('span');
    ks.className = 'k';
    ks.textContent = k;
    const vs = document.createElement('span');
    vs.textContent = v;
    kv.appendChild(ks);
    kv.appendChild(vs);
  }
  sumCard.appendChild(kv);
  box.appendChild(sumCard);

  if (report.clashes.length === 0) {
    const okCard = document.createElement('div');
    okCard.className = 'card';
    okCard.style.color = 'var(--ok)';
    okCard.textContent = 'Zero clashes detected for current filter and tolerance.';
    box.appendChild(okCard);
    return;
  }

  for (const c of report.clashes) {
    const row = document.createElement('div');
    row.className = 'card';
    row.style.cursor = 'pointer';
    row.setAttribute('role', 'button');
    row.setAttribute('tabindex', '0');
    const isActive = Boolean(state.highlightedClash && state.highlightedClash.clash_key === c.clash_key);
    row.setAttribute('aria-pressed', isActive ? 'true' : 'false');
    if (isActive) {
      row.style.borderColor = 'var(--accent)';
    }
    const top = document.createElement('div');
    top.style.display = 'flex';
    top.style.justifyContent = 'space-between';
    top.style.alignItems = 'center';
    top.style.marginBottom = '4px';

    const title = document.createElement('strong');
    title.style.fontSize = '12px';
    title.textContent = c.element_a_mark + ' (' + c.element_a_category + ') vs ' +
      c.element_b_mark + ' (' + c.element_b_category + ')';
    top.appendChild(title);

    const badge = document.createElement('span');
    badge.className = 'clash-badge ' + (c.severity === 'Hard' ? 'hard' : 'clearance');
    badge.textContent = c.severity;
    top.appendChild(badge);
    row.appendChild(top);

    const meta = document.createElement('div');
    meta.style.fontSize = '11px';
    meta.style.color = 'var(--muted)';
    meta.textContent = c.element_a_workset + ' / ' + c.element_b_workset +
      ' · Pen/Gap ' + Number(c.penetration_m).toFixed(3) + 'm' +
      (c.overlap_volume_m3 > 0 ? ' · Vol ' + Number(c.overlap_volume_m3).toFixed(4) + 'm³' : '') +
      (c.existing_bcf_issue_id ? ' · BCF: ' + c.existing_bcf_issue_id : ' · Unlinked');
    row.appendChild(meta);

    row.addEventListener('click', () => focusClash(c));
    row.addEventListener('keydown', e => {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        focusClash(c);
      }
    });
    box.appendChild(row);
  }
}

// Phase 120: Interactive 2D Construction Document Sheets UI
let p120SheetsCache = [];
let p120TriggerEl = null;

function clampP120Err(msg) {
  const s = String(msg || 'Request failed').trim();
  return s.length > 220 ? s.slice(0, 217) + '...' : s;
}

function setP120Status(msg, isErr) {
  const okEl = document.getElementById('p120-form-status');
  const errEl = document.getElementById('p120-form-err');
  if (okEl) okEl.textContent = isErr ? '' : (msg || '');
  if (errEl) errEl.textContent = isErr ? clampP120Err(msg) : '';
}

function openP120Modal() {
  const modal = document.getElementById('modal-p120');
  if (!modal) return;
  p120TriggerEl = document.activeElement;
  modal.classList.add('open');
  setP120Status('', false);
  refreshP120Sheets();
  const focusTarget = document.getElementById('p120-sheet-select') || document.getElementById('btn-p120-close');
  if (focusTarget && typeof focusTarget.focus === 'function') focusTarget.focus();
}

function cancelP121Drag() {
  if (!p121DragState) return;
  const st = p121DragState;
  p121DragState = null;
  if (st.rubber && st.rubber.parentNode) st.rubber.parentNode.removeChild(st.rubber);
  syncP120ViewportInputs();
}

function closeP120Modal() {
  cancelP121Drag();
  const modal = document.getElementById('modal-p120');
  if (!modal) return;
  modal.classList.remove('open');
  const restore = (p120TriggerEl && typeof p120TriggerEl.focus === 'function')
    ? p120TriggerEl
    : document.getElementById('btn-p120-open');
  p120TriggerEl = null;
  if (restore && typeof restore.focus === 'function') restore.focus();
}

function handleP120FocusTrap(e) {
  const modal = document.getElementById('modal-p120');
  if (!modal || !modal.classList.contains('open') || e.key !== 'Tab') return;
  const focusables = Array.from(modal.querySelectorAll('button, input, select, textarea, [tabindex]:not([tabindex="-1"])'))
    .filter(el => !el.disabled && el.offsetParent !== null);
  if (focusables.length === 0) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (e.shiftKey && document.activeElement === first) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
}

function syncP120ViewportInputs() {
  const shSel = document.getElementById('p120-sheet-select');
  const vpSel = document.getElementById('p120-vp-select');
  if (!shSel || !vpSel) return;
  const sid = Number(shSel.value);
  const vid = Number(vpSel.value);
  const sh = p120SheetsCache.find(s => s.id === sid);
  if (!sh || !Array.isArray(sh.viewports)) {
    renderP121SheetOverlay();
    return;
  }
  const vp = sh.viewports.find(v => v.active && v.viewport_id === vid)
    || sh.viewports.find(v => v.active)
    || sh.viewports[0];
  if (!vp) {
    renderP121SheetOverlay();
    return;
  }
  const setVal = (id, v) => { const el = document.getElementById(id); if (el) el.value = String(v); };
  if (Array.isArray(vp.box_mm) && vp.box_mm.length === 4) {
    setVal('p120-vp-x', vp.box_mm[0]);
    setVal('p120-vp-y', vp.box_mm[1]);
    setVal('p120-vp-w', vp.box_mm[2]);
    setVal('p120-vp-h', vp.box_mm[3]);
  }
  setVal('p120-vp-scale', vp.scale);
  if (Array.isArray(vp.crop_box_m) && vp.crop_box_m.length === 4) {
    setVal('p120-crop-u0', vp.crop_box_m[0]);
    setVal('p120-crop-v0', vp.crop_box_m[1]);
    setVal('p120-crop-u1', vp.crop_box_m[2]);
    setVal('p120-crop-v1', vp.crop_box_m[3]);
  }
  if (typeof vp.cut_plane_m === 'number') setVal('p121-cut-plane', vp.cut_plane_m);
  if (typeof vp.view_depth_m === 'number') setVal('p121-view-depth', vp.view_depth_m);
  const styleEl = document.getElementById('p121-display-style');
  if (styleEl && vp.display_style) styleEl.value = vp.display_style;
  const hidEl = document.getElementById('p121-show-hidden');
  if (hidEl && typeof vp.show_hidden_lines === 'boolean') hidEl.checked = vp.show_hidden_lines;
  const pocheEl = document.getElementById('p121-poche-fill');
  if (pocheEl && typeof vp.poche_cut_fill === 'boolean') pocheEl.checked = vp.poche_cut_fill;
  renderP121SheetOverlay();
}

function populateP120ViewportSelect() {
  const shSel = document.getElementById('p120-sheet-select');
  const vpSel = document.getElementById('p120-vp-select');
  if (!shSel || !vpSel) return;
  const sid = Number(shSel.value);
  const prevVp = vpSel.value;
  const sh = p120SheetsCache.find(s => s.id === sid);
  vpSel.textContent = '';
  if (!sh || !Array.isArray(sh.viewports)) return;
  for (const vp of sh.viewports) {
    if (!vp.active) continue;
    const opt = document.createElement('option');
    opt.value = String(vp.viewport_id);
    opt.textContent = '#' + vp.detail_number + ' ' + vp.title_on_sheet + ' (1:' + vp.scale + ')';
    vpSel.appendChild(opt);
  }
  if (prevVp && sh.viewports.some(v => v.active && String(v.viewport_id) === prevVp)) {
    vpSel.value = prevVp;
  }
  syncP120ViewportInputs();
}

async function refreshP120SvgPreview() {
  const shSel = document.getElementById('p120-sheet-select');
  const img = document.getElementById('p120-svg-preview');
  const empty = document.getElementById('p120-svg-empty');
  if (!shSel || !img || !empty) return;
  const sid = Number(shSel.value);
  if (!Number.isFinite(sid) || sid <= 0) {
    img.style.display = 'none';
    empty.style.display = 'inline';
    renderP121SheetOverlay();
    return;
  }
  try {
    const res = await fetch('/api/studio/sheets/' + sid + '/svg', { headers: authHeaders() });
    if (res.status === 401) {
      openAuthModal();
      return;
    }
    if (!res.ok) {
      setP120Status('Failed to load sheet SVG (' + res.status + ')', true);
      return;
    }
    const svgText = await res.text();
    img.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(svgText);
    img.style.display = 'block';
    empty.style.display = 'none';
    renderP121SheetOverlay();
  } catch (err) {
    setP120Status('SVG preview request failed: ' + (err && err.message ? err.message : String(err)), true);
  }
}

async function refreshP120Sheets() {
  try {
    const res = await fetch('/api/studio/schedules/sheets', { headers: authHeaders() });
    if (res.status === 401) {
      openAuthModal();
      return;
    }
    if (!res.ok) {
      setP120Status('Failed to load sheets (' + res.status + ')', true);
      return;
    }
    const data = await res.json();
    p120SheetsCache = (data.sheets || []).filter(s => s.active);
    const shSel = document.getElementById('p120-sheet-select');
    if (!shSel) return;
    const prev = shSel.value;
    shSel.textContent = '';
    for (const s of p120SheetsCache) {
      const opt = document.createElement('option');
      opt.value = String(s.id);
      opt.textContent = s.sheet_number + ' — ' + s.sheet_name + ' (' + s.active_viewports + ' VPs)';
      shSel.appendChild(opt);
    }
    if (prev && p120SheetsCache.some(s => String(s.id) === prev)) {
      shSel.value = prev;
    }
    populateP120ViewportSelect();
    await refreshP120SvgPreview();
  } catch (err) {
    setP120Status('Failed to refresh sheets: ' + (err && err.message ? err.message : String(err)), true);
  }
}

function nextUniqueP120SheetNumber() {
  const used = new Set(p120SheetsCache.map(s => String(s.sheet_number || '').toUpperCase()));
  let n = 101;
  while (used.has('A' + n) && n < 9999) n += 1;
  return 'A' + n;
}

function p121SvgEl(svg, tag) {
  return document.createElementNS(svg.namespaceURI, tag);
}
let p121DragState = null;

function p121ActiveSheet() {
  const shSel = document.getElementById('p120-sheet-select');
  if (!shSel) return null;
  const sid = Number(shSel.value);
  return p120SheetsCache.find(s => s.id === sid) || null;
}

function p121ClientToSheetMm(svg, sh, clientX, clientY) {
  const rect = svg.getBoundingClientRect();
  if (!rect || rect.width <= 0 || rect.height <= 0) return [0, 0];
  const sw = Number(sh.width_mm) || 841;
  const shH = Number(sh.height_mm) || 594;
  const x = ((clientX - rect.left) / rect.width) * sw;
  const y = ((clientY - rect.top) / rect.height) * shH;
  return [Math.max(0, Math.min(sw, x)), Math.max(0, Math.min(shH, y))];
}

function p121SnapMm(val, step) {
  const s = step || 5;
  return Math.round(val / s) * s;
}

function renderP121SheetOverlay() {
  const svg = document.getElementById('p121-sheet-overlay');
  if (!svg) return;
  while (svg.firstChild) svg.removeChild(svg.firstChild);
  const sh = p121ActiveSheet();
  if (!sh) return;
  const sw = Number(sh.width_mm) || 841;
  const shH = Number(sh.height_mm) || 594;
  svg.setAttribute('viewBox', '0 0 ' + sw + ' ' + shH);
  const vpSel = document.getElementById('p120-vp-select');
  const selectedVpId = vpSel ? Number(vpSel.value) : 0;

  for (const vp of (sh.viewports || [])) {
    if (!vp.active || !Array.isArray(vp.box_mm) || vp.box_mm.length !== 4) continue;
    const [bx, by, bw, bh] = vp.box_mm;
    const isSel = vp.viewport_id === selectedVpId;
    const r = p121SvgEl(svg, 'rect');
    r.setAttribute('x', String(bx));
    r.setAttribute('y', String(by));
    r.setAttribute('width', String(bw));
    r.setAttribute('height', String(bh));
    r.setAttribute('class', isSel ? 'p121-vp-rect selected' : 'p121-vp-rect');
    r.setAttribute('data-vp-id', String(vp.viewport_id));
    r.setAttribute('data-role', 'move');
    svg.appendChild(r);

    if (isSel) {
      const hs = Math.max(6, Math.min(14, sw * 0.012));
      const corners = [
        ['nw', bx, by],
        ['ne', bx + bw, by],
        ['sw', bx, by + bh],
        ['se', bx + bw, by + bh]
      ];
      for (const [corner, cx, cy] of corners) {
        const h = p121SvgEl(svg, 'rect');
        h.setAttribute('x', String(cx - hs / 2));
        h.setAttribute('y', String(cy - hs / 2));
        h.setAttribute('width', String(hs));
        h.setAttribute('height', String(hs));
        h.setAttribute('class', 'p121-vp-handle');
        h.setAttribute('data-vp-id', String(vp.viewport_id));
        h.setAttribute('data-role', 'resize-' + corner);
        svg.appendChild(h);
      }
    }
  }
}

async function applyP121Projection() {
  try {
    const sid = Number(document.getElementById('p120-sheet-select')?.value);
    const vid = Number(document.getElementById('p120-vp-select')?.value);
    const cutPlane = Number(document.getElementById('p121-cut-plane')?.value);
    const viewDepth = Number(document.getElementById('p121-view-depth')?.value);
    const displayStyle = document.getElementById('p121-display-style')?.value || 'hidden_line';
    const showHidden = Boolean(document.getElementById('p121-show-hidden')?.checked);
    const pocheFill = Boolean(document.getElementById('p121-poche-fill')?.checked);
    if (![sid, vid, cutPlane, viewDepth].every(Number.isFinite) || sid <= 0 || vid <= 0) {
      setP120Status('Select a sheet/viewport and enter finite HLR projection values.', true);
      return;
    }
    const res = await fetch('/api/studio/sheets/' + sid + '/viewports/' + vid + '/projection', {
      method: 'POST',
      headers: Object.assign({ 'Content-Type': 'application/json' }, authHeaders()),
      body: JSON.stringify({
        cut_plane_m: cutPlane,
        view_depth_m: viewDepth,
        show_hidden_lines: showHidden,
        poche_cut_fill: pocheFill,
        display_style: displayStyle
      })
    });
    if (res.status === 401) { openAuthModal(); return; }
    if (!res.ok) { setP120Status(await res.text(), true); return; }
    const d = await res.json();
    const p = d.projection || {};
    setP120Status('HLR projection updated (cut=' + (p.cut_count || 0) + ', projected=' + (p.projected_count || 0) + ', hidden=' + (p.hidden_count || 0) + ').', false);
    await refreshP120Sheets();
  } catch (err) {
    setP120Status('HLR projection failed: ' + (err && err.message ? err.message : String(err)), true);
  }
}

async function downloadP121BatchPlot(format) {
  try {
    const sh = p121ActiveSheet();
    const sheetIds = sh ? [sh.id] : p120SheetsCache.map(s => s.id);
    if (!sheetIds.length) {
      setP120Status('Create or select a sheet before plotting.', true);
      return;
    }
    const isPdf = format === 'pdf';
    const url = isPdf ? '/api/studio/sheets/plot/pdf' : '/api/studio/sheets/plot/dxf';
    const res = await fetch(url, {
      method: 'POST',
      headers: Object.assign({ 'Content-Type': 'application/json' }, authHeaders()),
      body: JSON.stringify({
        sheet_ids: sheetIds,
        include_hidden_lines: Boolean(document.getElementById('p121-show-hidden')?.checked),
        include_dimensions: true,
        include_annotations: true
      })
    });
    if (res.status === 401) { openAuthModal(); return; }
    if (!res.ok) { setP120Status(await res.text(), true); return; }
    const blob = await res.blob();
    const dlUrl = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = dlUrl;
    a.download = isPdf ? 'revcraft-cd-sheets.pdf' : 'revcraft-cd-sheets.dxf';
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(dlUrl), 1000);
    setP120Status('Exported ' + sheetIds.length + ' sheet(s) as ' + (isPdf ? 'Vector PDF 1.7' : 'DXF R12') + ' (' + blob.size + ' bytes).', false);
  } catch (err) {
    setP120Status('Plot export failed: ' + (err && err.message ? err.message : String(err)), true);
  }
}

function bindPhase121OverlayInteractions() {
  const svg = document.getElementById('p121-sheet-overlay');
  if (!svg) return;

  svg.addEventListener('pointerdown', e => {
    const sh = p121ActiveSheet();
    if (!sh) return;
    const mode = document.getElementById('p121-drag-mode')?.value || 'drag';
    const target = e.target;
    const vpIdAttr = target && target.getAttribute ? Number(target.getAttribute('data-vp-id')) : 0;
    const roleAttr = target && target.getAttribute ? target.getAttribute('data-role') : '';
    const vpSel = document.getElementById('p120-vp-select');
    const activeVpId = vpIdAttr || (vpSel ? Number(vpSel.value) : 0);
    const vp = (sh.viewports || []).find(v => v.active && v.viewport_id === activeVpId);
    if (!vp || !Array.isArray(vp.box_mm) || vp.box_mm.length !== 4) return;
    if (vpSel && String(vp.viewport_id) !== vpSel.value) {
      vpSel.value = String(vp.viewport_id);
      syncP120ViewportInputs();
    }
    const [sx, sy] = p121ClientToSheetMm(svg, sh, e.clientX, e.clientY);
    if (mode === 'crop') {
      const rubber = p121SvgEl(svg, 'rect');
      rubber.setAttribute('class', 'p121-crop-rubber');
      rubber.setAttribute('x', String(sx));
      rubber.setAttribute('y', String(sy));
      rubber.setAttribute('width', '0');
      rubber.setAttribute('height', '0');
      svg.appendChild(rubber);
      p121DragState = {
        mode: 'crop',
        pointerId: e.pointerId,
        sheetId: sh.id,
        vp,
        startMm: [sx, sy],
        curMm: [sx, sy],
        rubber
      };
    } else if (roleAttr === 'move' || roleAttr.startsWith('resize-')) {
      p121DragState = {
        mode: roleAttr,
        pointerId: e.pointerId,
        sheetId: sh.id,
        vp,
        startMm: [sx, sy],
        origBox: vp.box_mm.slice(),
        curBox: vp.box_mm.slice()
      };
    } else {
      return;
    }
    if (svg.setPointerCapture) {
      try { svg.setPointerCapture(e.pointerId); } catch (_) {}
    }
    e.preventDefault();
  });

  svg.addEventListener('pointermove', e => {
    if (!p121DragState || e.pointerId !== p121DragState.pointerId) return;
    const sh = p121ActiveSheet();
    if (!sh) return;
    const [cx, cy] = p121ClientToSheetMm(svg, sh, e.clientX, e.clientY);
    if (p121DragState.mode === 'crop') {
      const [vbx, vby, vbw, vbh] = p121DragState.vp.box_mm;
      const clx = Math.max(vbx, Math.min(vbx + vbw, cx));
      const cly = Math.max(vby, Math.min(vby + vbh, cy));
      const sxClamped = Math.max(vbx, Math.min(vbx + vbw, p121DragState.startMm[0]));
      const syClamped = Math.max(vby, Math.min(vby + vbh, p121DragState.startMm[1]));
      p121DragState.curMm = [clx, cly];
      const x0 = Math.min(sxClamped, clx);
      const y0 = Math.min(syClamped, cly);
      const w = Math.abs(clx - sxClamped);
      const h = Math.abs(cly - syClamped);
      if (p121DragState.rubber) {
        p121DragState.rubber.setAttribute('x', String(x0));
        p121DragState.rubber.setAttribute('y', String(y0));
        p121DragState.rubber.setAttribute('width', String(w));
        p121DragState.rubber.setAttribute('height', String(h));
      }
      return;
    }
    const dx = cx - p121DragState.startMm[0];
    const dy = cy - p121DragState.startMm[1];
    let [bx, by, bw, bh] = p121DragState.origBox;
    const sw = Number(sh.width_mm) || 841;
    const shH = Number(sh.height_mm) || 594;
    const maxRight = Math.max(60, sw - 120);
    if (p121DragState.mode === 'move') {
      bx = Math.max(10, Math.min(Math.max(10, maxRight - bw), p121SnapMm(bx + dx, 5)));
      by = Math.max(10, Math.min(shH - bh - 10, p121SnapMm(by + dy, 5)));
    } else if (p121DragState.mode === 'resize-se') {
      bw = Math.max(40, Math.min(Math.max(40, maxRight - bx), p121SnapMm(bw + dx, 5)));
      bh = Math.max(30, Math.min(shH - by - 10, p121SnapMm(bh + dy, 5)));
    } else if (p121DragState.mode === 'resize-nw') {
      const nx = Math.max(10, Math.min(bx + bw - 40, p121SnapMm(bx + dx, 5)));
      const ny = Math.max(10, Math.min(by + bh - 30, p121SnapMm(by + dy, 5)));
      bw = (bx + bw) - nx;
      bh = (by + bh) - ny;
      bx = nx;
      by = ny;
    } else if (p121DragState.mode === 'resize-ne') {
      const ny = Math.max(10, Math.min(by + bh - 30, p121SnapMm(by + dy, 5)));
      bw = Math.max(40, Math.min(Math.max(40, maxRight - bx), p121SnapMm(bw + dx, 5)));
      bh = (by + bh) - ny;
      by = ny;
    } else if (p121DragState.mode === 'resize-sw') {
      const nx = Math.max(10, Math.min(bx + bw - 40, p121SnapMm(bx + dx, 5)));
      bw = (bx + bw) - nx;
      bh = Math.max(30, Math.min(shH - by - 10, p121SnapMm(bh + dy, 5)));
      bx = nx;
    }
    p121DragState.curBox = [bx, by, bw, bh];
    const setVal = (id, v) => { const el = document.getElementById(id); if (el) el.value = String(v); };
    setVal('p120-vp-x', bx);
    setVal('p120-vp-y', by);
    setVal('p120-vp-w', bw);
    setVal('p120-vp-h', bh);
    const liveRect = svg.querySelector('rect.p121-vp-rect[data-vp-id="' + p121DragState.vp.viewport_id + '"]');
    if (liveRect) {
      liveRect.setAttribute('x', String(bx));
      liveRect.setAttribute('y', String(by));
      liveRect.setAttribute('width', String(bw));
      liveRect.setAttribute('height', String(bh));
    }
    const hSize = Math.max(6, Math.min(14, shW * 0.012));
    const hCoords = {
      'resize-nw': [bx - hSize / 2, by - hSize / 2],
      'resize-ne': [bx + bw - hSize / 2, by - hSize / 2],
      'resize-sw': [bx - hSize / 2, by + bh - hSize / 2],
      'resize-se': [bx + bw - hSize / 2, by + bh - hSize / 2]
    };
    for (const role of Object.keys(hCoords)) {
      const hEl = svg.querySelector('rect.p121-vp-handle[data-vp-id="' + p121DragState.vp.viewport_id + '"][data-role="' + role + '"]');
      if (hEl) {
        hEl.setAttribute('x', String(hCoords[role][0]));
        hEl.setAttribute('y', String(hCoords[role][1]));
      }
    }
  });

  async function finishP121Drag(e, cancelled) {
    if (!p121DragState || (e && e.pointerId !== undefined && e.pointerId !== p121DragState.pointerId)) return;
    const st = p121DragState;
    p121DragState = null;
    if (st.rubber && st.rubber.parentNode) st.rubber.parentNode.removeChild(st.rubber);
    if (cancelled) {
      syncP120ViewportInputs();
      return;
    }
    try {
      if (st.mode === 'crop') {
        const [bx, by, bw, bh] = st.vp.box_mm;
        if (!Number.isFinite(bw) || !Number.isFinite(bh) || bw <= 0 || bh <= 0) return;
        const x0 = Math.max(bx, Math.min(st.startMm[0], st.curMm[0]));
        const y0 = Math.max(by, Math.min(st.startMm[1], st.curMm[1]));
        const x1 = Math.min(bx + bw, Math.max(st.startMm[0], st.curMm[0]));
        const y1 = Math.min(by + bh, Math.max(st.startMm[1], st.curMm[1]));
        if ((x1 - x0) < 4 || (y1 - y0) < 4) return;
        const curCrop = Array.isArray(st.vp.crop_box_m) && st.vp.crop_box_m.length === 4
          ? st.vp.crop_box_m
          : [0, 0, 20, 14];
        const uSpan = Math.max(0.5, curCrop[2] - curCrop[0]);
        const vSpan = Math.max(0.5, curCrop[3] - curCrop[1]);
        const nu0 = Number((curCrop[0] + ((x0 - bx) / bw) * uSpan).toFixed(3));
        const nu1 = Number((curCrop[0] + ((x1 - bx) / bw) * uSpan).toFixed(3));
        const nv0 = Number((curCrop[1] + ((by + bh - y1) / bh) * vSpan).toFixed(3));
        const nv1 = Number((curCrop[1] + ((by + bh - y0) / bh) * vSpan).toFixed(3));
        if (!(nu1 > nu0 && nv1 > nv0)) return;
        const res = await fetch('/api/studio/sheets/' + st.sheetId + '/viewports/layout', {
          method: 'POST',
          headers: Object.assign({ 'Content-Type': 'application/json' }, authHeaders()),
          body: JSON.stringify({
            action: 'set_crop',
            viewport_id: st.vp.viewport_id,
            crop_active: true,
            crop_min_m: [nu0, nv0],
            crop_max_m: [nu1, nv1]
          })
        });
        if (res.status === 401) { openAuthModal(); return; }
        if (!res.ok) { setP120Status(await res.text(), true); syncP120ViewportInputs(); return; }
        setP120Status('2D Crop dragged to [' + nu0 + ', ' + nv0 + ']..[' + nu1 + ', ' + nv1 + '] m.', false);
        await refreshP120Sheets();
      } else {
        const changed = st.curBox.some((v, i) => Math.abs(v - st.origBox[i]) > 0.1);
        if (!changed) return;
        const res = await fetch('/api/studio/sheets/' + st.sheetId + '/viewports/layout', {
          method: 'POST',
          headers: Object.assign({ 'Content-Type': 'application/json' }, authHeaders()),
          body: JSON.stringify({
            action: 'move_resize',
            viewport_id: st.vp.viewport_id,
            box_mm: st.curBox,
            snap_grid_mm: 5.0
          })
        });
        if (res.status === 401) { openAuthModal(); return; }
        if (!res.ok) { setP120Status(await res.text(), true); syncP120ViewportInputs(); return; }
        setP120Status('Viewport dragged to [' + st.curBox.join(', ') + '] mm.', false);
        await refreshP120Sheets();
      }
    } catch (err) {
      setP120Status('Interactive sheet drag failed: ' + (err && err.message ? err.message : String(err)), true);
      syncP120ViewportInputs();
    }
  }

  svg.addEventListener('pointerup', e => finishP121Drag(e, false));
  svg.addEventListener('pointercancel', e => finishP121Drag(e, true));
}

function bindPhase120Ui() {
  const btnOpen = document.getElementById('btn-p120-open');
  const modal = document.getElementById('modal-p120');
  const btnClose = document.getElementById('btn-p120-close');
  if (btnOpen && modal) {
    btnOpen.addEventListener('click', openP120Modal);
  }
  if (modal) {
    modal.addEventListener('click', e => { if (e.target === modal) closeP120Modal(); });
  }
  document.addEventListener('keydown', handleP120FocusTrap);
  if (btnClose && modal) {
    btnClose.addEventListener('click', closeP120Modal);
  }
  const shSel = document.getElementById('p120-sheet-select');
  if (shSel) {
    shSel.addEventListener('change', () => {
      populateP120ViewportSelect();
      refreshP120SvgPreview();
    });
  }
  const vpSel = document.getElementById('p120-vp-select');
  if (vpSel) {
    vpSel.addEventListener('change', syncP120ViewportInputs);
  }
  const btnRefresh = document.getElementById('p120-refresh-svg');
  if (btnRefresh) btnRefresh.addEventListener('click', () => refreshP120SvgPreview());

  const btnCreate = document.getElementById('p120-create-default-sheet');
  if (btnCreate) {
    btnCreate.addEventListener('click', async () => {
      try {
        const sheetNum = nextUniqueP120SheetNumber();
        const body = {
          sheet_number: sheetNum,
          sheet_name: 'CD Sheet ' + sheetNum,
          paper_size: 'iso_a1',
          discipline: 'architectural',
          viewports: [{
            view_name: 'Floor Plan L1',
            kind: 'floor_plan',
            scale: 100,
            detail_number: '1',
            title_on_sheet: 'FLOOR PLAN',
            box_mm: [30, 30, 300, 230]
          }]
        };
        const res = await fetch('/api/studio/sheets', {
          method: 'POST',
          headers: Object.assign({ 'Content-Type': 'application/json' }, authHeaders()),
          body: JSON.stringify(body)
        });
        if (res.status === 401) { openAuthModal(); return; }
        if (!res.ok) { setP120Status(await res.text(), true); return; }
        setP120Status('Created sheet ' + body.sheet_number, false);
        await refreshP120Sheets();
      } catch (err) {
        setP120Status('Create sheet failed: ' + (err && err.message ? err.message : String(err)), true);
      }
    });
  }

  const btnLayout = document.getElementById('p120-apply-layout');
  if (btnLayout) {
    btnLayout.addEventListener('click', async () => {
      try {
        const sid = Number(document.getElementById('p120-sheet-select')?.value);
        const vid = Number(document.getElementById('p120-vp-select')?.value);
        const x = Number(document.getElementById('p120-vp-x')?.value);
        const y = Number(document.getElementById('p120-vp-y')?.value);
        const w = Number(document.getElementById('p120-vp-w')?.value);
        const h = Number(document.getElementById('p120-vp-h')?.value);
        const sc = Number(document.getElementById('p120-vp-scale')?.value);
        if (![sid, vid, x, y, w, h, sc].every(Number.isFinite)) {
          setP120Status('Enter finite numeric viewport layout values.', true);
          return;
        }
        const res = await fetch('/api/studio/sheets/' + sid + '/viewports/layout', {
          method: 'POST',
          headers: Object.assign({ 'Content-Type': 'application/json' }, authHeaders()),
          body: JSON.stringify({ action: 'move_resize', viewport_id: vid, box_mm: [x, y, w, h], snap_grid_mm: 5.0, scale: Math.round(sc) })
        });
        if (res.status === 401) { openAuthModal(); return; }
        if (!res.ok) { setP120Status(await res.text(), true); return; }
        setP120Status('Viewport layout updated.', false);
        await refreshP120Sheets();
      } catch (err) {
        setP120Status('Viewport layout failed: ' + (err && err.message ? err.message : String(err)), true);
      }
    });
  }

  const btnCrop = document.getElementById('p120-apply-crop');
  if (btnCrop) {
    btnCrop.addEventListener('click', async () => {
      try {
        const sid = Number(document.getElementById('p120-sheet-select')?.value);
        const vid = Number(document.getElementById('p120-vp-select')?.value);
        const u0 = Number(document.getElementById('p120-crop-u0')?.value);
        const v0 = Number(document.getElementById('p120-crop-v0')?.value);
        const u1 = Number(document.getElementById('p120-crop-u1')?.value);
        const v1 = Number(document.getElementById('p120-crop-v1')?.value);
        if (![sid, vid, u0, v0, u1, v1].every(Number.isFinite)) {
          setP120Status('Enter finite numeric crop coordinates.', true);
          return;
        }
        const res = await fetch('/api/studio/sheets/' + sid + '/viewports/layout', {
          method: 'POST',
          headers: Object.assign({ 'Content-Type': 'application/json' }, authHeaders()),
          body: JSON.stringify({ action: 'set_crop', viewport_id: vid, crop_active: true, crop_min_m: [u0, v0], crop_max_m: [u1, v1] })
        });
        if (res.status === 401) { openAuthModal(); return; }
        if (!res.ok) { setP120Status(await res.text(), true); return; }
        const d = await res.json();
        setP120Status('2D Crop applied (' + d.visible_element_count + ' visible, ' + d.clipped_element_count + ' clipped).', false);
        await refreshP120Sheets();
      } catch (err) {
        setP120Status('Apply crop failed: ' + (err && err.message ? err.message : String(err)), true);
      }
    });
  }

  const btnDim = document.getElementById('p120-add-dim');
  if (btnDim) {
    btnDim.addEventListener('click', async () => {
      try {
        const sid = Number(document.getElementById('p120-sheet-select')?.value);
        const vid = Number(document.getElementById('p120-vp-select')?.value);
        const dimInp = document.getElementById('p120-dim-ids');
        const rawIds = (dimInp?.value || '').split(',').map(s => Number(s.trim())).filter(n => Number.isInteger(n) && n > 0);
        if (!Number.isFinite(sid) || !Number.isFinite(vid) || rawIds.length < 2) {
          if (dimInp) dimInp.setAttribute('aria-invalid', 'true');
          setP120Status('Select a sheet/viewport and enter at least 2 element IDs.', true);
          return;
        }
        if (dimInp) dimInp.setAttribute('aria-invalid', 'false');
        const res = await fetch('/api/studio/sheets/' + sid + '/dimensions', {
          method: 'POST',
          headers: Object.assign({ 'Content-Type': 'application/json' }, authHeaders()),
          body: JSON.stringify({
            viewport_id: vid,
            element_ids: rawIds,
            axis: document.getElementById('p120-dim-axis')?.value || 'horizontal',
            unit: document.getElementById('p120-dim-unit')?.value || 'mm',
            eq_mode: Boolean(document.getElementById('p120-dim-eq')?.checked),
            apply_eq_to_model: Boolean(document.getElementById('p120-dim-apply-eq')?.checked)
          })
        });
        if (res.status === 401) { openAuthModal(); return; }
        if (!res.ok) { setP120Status(await res.text(), true); return; }
        const d = await res.json();
        setP120Status('Dimension chain added (span ' + d.dimension_chain.total_span_m + ' m, EQ=' + d.dimension_chain.is_equal + ').', false);
        await refreshP120Sheets();
      } catch (err) {
        setP120Status('Add dimension chain failed: ' + (err && err.message ? err.message : String(err)), true);
      }
    });
  }

  const btnAnn = document.getElementById('p120-add-ann');
  if (btnAnn) {
    btnAnn.addEventListener('click', async () => {
      try {
        const sid = Number(document.getElementById('p120-sheet-select')?.value);
        const vid = Number(document.getElementById('p120-vp-select')?.value);
        const ax = Number(document.getElementById('p120-ann-x')?.value);
        const ay = Number(document.getElementById('p120-ann-y')?.value);
        const kind = document.getElementById('p120-ann-kind')?.value || 'detail_callout';
        const label = (document.getElementById('p120-ann-label')?.value || '').trim();
        if (![sid, ax, ay].every(Number.isFinite) || !label) {
          setP120Status('Select a sheet and provide valid anchor coordinates and label.', true);
          return;
        }
        const payload = {
          viewport_id: Number.isFinite(vid) && vid > 0 ? vid : null,
          kind,
          label,
          reference_detail: (document.getElementById('p120-ann-ref-det')?.value || '').trim() || null,
          reference_sheet: (document.getElementById('p120-ann-ref-sh')?.value || '').trim() || null,
          anchor_mm: [ax, ay]
        };
        const res = await fetch('/api/studio/sheets/' + sid + '/annotations', {
          method: 'POST',
          headers: Object.assign({ 'Content-Type': 'application/json' }, authHeaders()),
          body: JSON.stringify(payload)
        });
        if (res.status === 401) { openAuthModal(); return; }
        if (!res.ok) { setP120Status(await res.text(), true); return; }
        setP120Status('Placed ' + kind + ' annotation.', false);
        await refreshP120Sheets();
      } catch (err) {
        setP120Status('Place annotation failed: ' + (err && err.message ? err.message : String(err)), true);
      }
    });
  }

  const btnProj = document.getElementById('btn-p121-apply-proj');
  if (btnProj) btnProj.addEventListener('click', applyP121Projection);
  const btnPlotPdf = document.getElementById('btn-p121-plot-pdf');
  if (btnPlotPdf) btnPlotPdf.addEventListener('click', () => downloadP121BatchPlot('pdf'));
  const btnPlotDxf = document.getElementById('btn-p121-plot-dxf');
  if (btnPlotDxf) btnPlotDxf.addEventListener('click', () => downloadP121BatchPlot('dxf'));
  bindPhase121OverlayInteractions();

  const setP122Status = (msg, isErr) => {
    const el = document.getElementById('p122-status');
    if (el) {
      el.textContent = isErr ? clampP120Err(msg) : (msg || '');
      el.setAttribute('role', isErr ? 'alert' : 'status');
      el.classList.toggle('p122-err', Boolean(isErr));
      el.classList.toggle('muted', !isErr);
    }
  };

  const btnTagAll = document.getElementById('p122-tag-all-btn');
  if (btnTagAll) {
    btnTagAll.addEventListener('click', async () => {
      try {
        const sid = Number(document.getElementById('p120-sheet-select')?.value);
        const vid = Number(document.getElementById('p120-vp-select')?.value);
        if (!Number.isFinite(sid) || sid <= 0 || !Number.isFinite(vid) || vid <= 0) {
          setP122Status('Select a sheet and viewport first.', true);
          return;
        }
        const rawCats = document.getElementById('p122-tag-cats')?.value || 'all';
        const withLeaders = Boolean(document.getElementById('p122-tag-leaders')?.checked);
        const payload = { viewport_id: vid, with_leaders: withLeaders, leader_offset_mm: 8.0 };
        if (rawCats !== 'all') payload.categories = rawCats.split(',');
        const res = await fetch('/api/studio/sheets/' + sid + '/tags/auto', {
          method: 'POST',
          headers: Object.assign({ 'Content-Type': 'application/json' }, authHeaders()),
          body: JSON.stringify(payload)
        });
        if (res.status === 401) { openAuthModal(); return; }
        if (!res.ok) { setP122Status(await res.text(), true); return; }
        const data = await res.json();
        setP122Status('Tagged ' + data.tagged_count + ' new (' + data.already_tagged_count + ' already tagged).', false);
        await refreshP120Sheets();
      } catch (err) {
        setP122Status('Tag All failed: ' + (err && err.message ? err.message : String(err)), true);
      }
    });
  }

  const btnKeynoteLegend = document.getElementById('p122-keynote-legend-btn');
  if (btnKeynoteLegend) {
    btnKeynoteLegend.addEventListener('click', async () => {
      try {
        const sid = Number(document.getElementById('p120-sheet-select')?.value);
        if (!Number.isFinite(sid) || sid <= 0) {
          setP122Status('Select a sheet first.', true);
          return;
        }
        const scope = document.getElementById('p122-legend-scope')?.value || 'sheet';
        const res = await fetch('/api/studio/sheets/' + sid + '/keynotes/legend', {
          method: 'POST',
          headers: Object.assign({ 'Content-Type': 'application/json' }, authHeaders()),
          body: JSON.stringify({ scope, title: 'KEYNOTE LEGEND' })
        });
        if (res.status === 401) { openAuthModal(); return; }
        if (!res.ok) { setP122Status(await res.text(), true); return; }
        const data = await res.json();
        const cnt = (data.legend && Array.isArray(data.legend.entries)) ? data.legend.entries.length : 0;
        setP122Status('CSI Keynote Legend updated (' + cnt + ' entries).', false);
        await refreshP120Sheets();
      } catch (err) {
        setP122Status('Keynote Legend failed: ' + (err && err.message ? err.message : String(err)), true);
      }
    });
  }

  const btnSyncRefs = document.getElementById('p122-sync-refs-btn');
  if (btnSyncRefs) {
    btnSyncRefs.addEventListener('click', async () => {
      try {
        const sid = Number(document.getElementById('p120-sheet-select')?.value);
        if (!Number.isFinite(sid) || sid <= 0) {
          setP122Status('Select a sheet first.', true);
          return;
        }
        const res = await fetch('/api/studio/sheets/' + sid + '/references/sync', {
          method: 'POST',
          headers: Object.assign({ 'Content-Type': 'application/json' }, authHeaders()),
          body: JSON.stringify({})
        });
        if (res.status === 401) { openAuthModal(); return; }
        if (!res.ok) { setP122Status(await res.text(), true); return; }
        const data = await res.json();
        const broken = Array.isArray(data.broken_references) ? data.broken_references.length : 0;
        const back = Array.isArray(data.back_references) ? data.back_references.length : 0;
        setP122Status('Synced ' + data.synced_count + ' refs (' + broken + ' broken, ' + back + ' back-refs).', false);
        await refreshP120Sheets();
      } catch (err) {
        setP122Status('Sync Refs failed: ' + (err && err.message ? err.message : String(err)), true);
      }
    });
  }
}

function bindRibbonAndAuthoringUi() {
  const tabs = Array.from(document.querySelectorAll('.ribbon-tab[data-ribbon-tab]'));
  const drawers = Array.from(document.querySelectorAll('.ribbon-drawer[data-ribbon-panel]'));
  function closeAllDrawers() {
    tabs.forEach(t => {
      t.classList.remove('active');
      t.setAttribute('aria-expanded', 'false');
    });
    drawers.forEach(d => d.classList.remove('open'));
  }
  tabs.forEach(tab => {
    tab.addEventListener('click', (ev) => {
      ev.stopPropagation();
      const target = tab.getAttribute('data-ribbon-tab');
      const wasOpen = tab.classList.contains('active');
      closeAllDrawers();
      if (!wasOpen) {
        tab.classList.add('active');
        tab.setAttribute('aria-expanded', 'true');
        const panel = drawers.find(d => d.getAttribute('data-ribbon-panel') === target);
        if (panel) panel.classList.add('open');
      }
    });
  });
  drawers.forEach(d => {
    d.addEventListener('click', (ev) => {
      if (ev.target && ev.target.closest('button')) {
        closeAllDrawers();
      }
    });
  });
  document.addEventListener('click', (ev) => {
    if (!ev.target || !ev.target.closest('header')) {
      closeAllDrawers();
    }
  });
  document.addEventListener('keydown', (ev) => {
    if (ev.key === 'Escape') closeAllDrawers();
  });

  function setAcMsg(msg, isErr) {
    const st = document.getElementById('ac-status');
    const er = document.getElementById('ac-err');
    if (st) st.textContent = isErr ? '' : msg;
    if (er) {
      er.textContent = isErr ? msg : '';
      er.style.display = isErr ? 'block' : 'none';
    }
  }

  async function syncLevelDropdownAndAuthoringLists() {
    try {
      const datums = await apiJson('/api/studio/datums');
      const levels = Array.isArray(datums.levels) ? datums.levels : [];
      const grids = Array.isArray(datums.grids) ? datums.grids : [];

      const addSel = document.getElementById('add-level-id');
      if (addSel) {
        const prev = addSel.value;
        while (addSel.firstChild) addSel.removeChild(addSel.firstChild);
        const autoOpt = document.createElement('option');
        autoOpt.value = '';
        autoOpt.textContent = 'Auto (nearest by Z)';
        addSel.appendChild(autoOpt);
        for (const lvl of levels) {
          const opt = document.createElement('option');
          opt.value = String(lvl.id);
          opt.textContent = lvl.name + ' (' + Number(lvl.elevation_m).toFixed(2) + ' m)';
          addSel.appendChild(opt);
        }
        if (prev && Array.from(addSel.options).some(o => o.value === prev)) {
          addSel.value = prev;
        }
      }

      const lvlList = document.getElementById('ac-levels-list');
      if (lvlList) {
        while (lvlList.firstChild) lvlList.removeChild(lvlList.firstChild);
        for (const lvl of levels) {
          const row = document.createElement('div');
          row.className = 'p111-list-row';
          const info = document.createElement('span');
          info.textContent = '#' + lvl.id + ' · ' + lvl.name + ' @ ' + Number(lvl.elevation_m).toFixed(2) + ' m';
          const editWrap = document.createElement('span');
          editWrap.style.display = 'inline-flex';
          editWrap.style.gap = '4px';
          const elevInp = document.createElement('input');
          elevInp.type = 'number';
          elevInp.step = '0.1';
          elevInp.value = String(Number(lvl.elevation_m).toFixed(2));
          elevInp.style.width = '74px';
          elevInp.style.margin = '0';
          const saveBtn = document.createElement('button');
          saveBtn.type = 'button';
          saveBtn.textContent = 'Update Z';
          saveBtn.addEventListener('click', async () => {
            try {
              const newZ = Number(elevInp.value);
              if (!Number.isFinite(newZ)) throw new Error('Elevation must be finite');
              await apiJson('/api/studio/levels/' + lvl.id, {
                method: 'PATCH',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ elevation_m: newZ, propagate_elements: true }),
              });
              setAcMsg('Updated ' + lvl.name + ' to ' + newZ.toFixed(2) + ' m', false);
              await refreshAll();
              await syncLevelDropdownAndAuthoringLists();
            } catch (e) {
              setAcMsg('Update level failed: ' + e.message, true);
            }
          });
          editWrap.appendChild(elevInp);
          editWrap.appendChild(saveBtn);
          row.appendChild(info);
          row.appendChild(editWrap);
          lvlList.appendChild(row);
        }
      }

      const gridList = document.getElementById('ac-grids-list');
      if (gridList) {
        while (gridList.firstChild) gridList.removeChild(gridList.firstChild);
        if (grids.length === 0) {
          const empty = document.createElement('div');
          empty.className = 'muted';
          empty.textContent = 'No structural grids yet.';
          gridList.appendChild(empty);
        } else {
          for (const g of grids) {
            const row = document.createElement('div');
            row.className = 'p111-list-row';
            row.textContent = 'Grid ' + g.label + ' (#' + g.id + '): (' +
              Number(g.start_m[0]).toFixed(1) + ', ' + Number(g.start_m[1]).toFixed(1) + ') → (' +
              Number(g.end_m[0]).toFixed(1) + ', ' + Number(g.end_m[1]).toFixed(1) + ') m';
            gridList.appendChild(row);
          }
        }
      }

      const wallSel = document.getElementById('ac-open-wall');
      if (wallSel) {
        const prevWall = wallSel.value;
        while (wallSel.firstChild) wallSel.removeChild(wallSel.firstChild);
        const walls = (state.scene && Array.isArray(state.scene.elements))
          ? state.scene.elements.filter(e => e.category === 'Wall')
          : [];
        if (walls.length === 0) {
          const opt = document.createElement('option');
          opt.value = '';
          opt.textContent = 'No walls in model yet';
          wallSel.appendChild(opt);
        } else {
          for (const w of walls) {
            const opt = document.createElement('option');
            opt.value = String(w.id);
            opt.textContent = '#' + w.id + ' ' + (w.mark || 'Wall') + ' (' + (w.level_name || 'Level') + ')';
            wallSel.appendChild(opt);
          }
          if (prevWall && Array.from(wallSel.options).some(o => o.value === prevWall)) {
            wallSel.value = prevWall;
          }
        }
      }
    } catch (_) {
      // Non-fatal if unauthenticated before login
    }
  }

  async function refreshRoomScheduleUi() {
    const box = document.getElementById('ac-rooms-schedule');
    if (!box) return;
    while (box.firstChild) box.removeChild(box.firstChild);
    try {
      const sched = await apiJson('/api/studio/schedules/rooms');
      const rooms = Array.isArray(sched.rooms) ? sched.rooms : [];
      if (rooms.length === 0) {
        const p = document.createElement('div');
        p.className = 'muted';
        p.textContent = 'No committed rooms yet. Click "Detect & Commit Rooms".';
        box.appendChild(p);
        return;
      }
      const tbl = document.createElement('table');
      tbl.className = 'sched-table';
      const thead = document.createElement('thead');
      const hr = document.createElement('tr');
      ['Mark', 'Name', 'Level', 'Area (m²)', 'Vol (m³)'].forEach(h => {
        const th = document.createElement('th');
        th.textContent = h;
        hr.appendChild(th);
      });
      thead.appendChild(hr);
      tbl.appendChild(thead);
      const tbody = document.createElement('tbody');
      for (const r of rooms) {
        const tr = document.createElement('tr');
        [r.mark || ('#' + r.element_id), r.name || 'Room', r.level_name || '-', Number(r.area_m2 || 0).toFixed(2), Number(r.volume_m3 || 0).toFixed(2)].forEach(val => {
          const td = document.createElement('td');
          td.textContent = String(val);
          tr.appendChild(td);
        });
        tbody.appendChild(tr);
      }
      tbl.appendChild(tbody);
      box.appendChild(tbl);
    } catch (e) {
      const p = document.createElement('div');
      p.className = 'form-err';
      p.style.display = 'block';
      p.textContent = 'Room schedule error: ' + e.message;
      box.appendChild(p);
    }
  }

  const openBtn = document.getElementById('btn-authoring-core');
  const closeBtn = document.getElementById('btn-ac-close');
  const modal = document.getElementById('authoring-core-modal');
  if (openBtn && modal) {
    openBtn.addEventListener('click', async () => {
      setAcMsg('', false);
      modal.classList.add('open');
      await syncLevelDropdownAndAuthoringLists();
      await refreshRoomScheduleUi();
    });
  }
  if (closeBtn && modal) {
    closeBtn.addEventListener('click', () => modal.classList.remove('open'));
  }

  const btnCreateLvl = document.getElementById('btn-ac-create-level');
  if (btnCreateLvl) {
    btnCreateLvl.addEventListener('click', async () => {
      try {
        const name = (document.getElementById('ac-lvl-name')?.value || '').trim();
        const elev = Number(document.getElementById('ac-lvl-elev')?.value);
        if (!name || !Number.isFinite(elev)) throw new Error('Enter a level name and finite elevation');
        const res = await apiJson('/api/studio/levels', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ name, elevation_m: elev, building_story: true }),
        });
        setAcMsg('Created level ' + res.level.name + ' (#' + res.level.id + ') @ ' + Number(res.level.elevation_m).toFixed(2) + ' m', false);
        await refreshAll();
        await syncLevelDropdownAndAuthoringLists();
      } catch (e) {
        setAcMsg('Create level failed: ' + e.message, true);
      }
    });
  }

  const btnCreateGrid = document.getElementById('btn-ac-create-grid');
  if (btnCreateGrid) {
    btnCreateGrid.addEventListener('click', async () => {
      try {
        const label = (document.getElementById('ac-grid-label')?.value || '').trim();
        const x1 = Number(document.getElementById('ac-grid-x1')?.value);
        const y1 = Number(document.getElementById('ac-grid-y1')?.value);
        const x2 = Number(document.getElementById('ac-grid-x2')?.value);
        const y2 = Number(document.getElementById('ac-grid-y2')?.value);
        if (!label || ![x1, y1, x2, y2].every(Number.isFinite)) throw new Error('Enter a grid label and finite coordinates');
        const res = await apiJson('/api/studio/grids', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ label, start_m: [x1, y1], end_m: [x2, y2] }),
        });
        setAcMsg('Created grid ' + res.grid.label + ' (#' + res.grid.id + ')', false);
        await refreshAll();
        await syncLevelDropdownAndAuthoringLists();
      } catch (e) {
        setAcMsg('Create grid failed: ' + e.message, true);
      }
    });
  }

  const btnCreateOpening = document.getElementById('btn-ac-create-opening');
  if (btnCreateOpening) {
    btnCreateOpening.addEventListener('click', async () => {
      try {
        const hostWallId = Number(document.getElementById('ac-open-wall')?.value);
        const category = document.getElementById('ac-open-cat')?.value || 'Door';
        const offset = Number(document.getElementById('ac-open-offset')?.value);
        const width = Number(document.getElementById('ac-open-width')?.value);
        const height = Number(document.getElementById('ac-open-height')?.value);
        const sill = Number(document.getElementById('ac-open-sill')?.value);
        const markRaw = (document.getElementById('ac-open-mark')?.value || '').trim();
        if (!Number.isInteger(hostWallId) || hostWallId <= 0) throw new Error('Select a valid host wall');
        if (![offset, width, height, sill].every(Number.isFinite)) throw new Error('Enter finite opening dimensions');
        const payload = {
          host_wall_id: hostWallId,
          category,
          offset_along_wall_m: offset,
          sill_height_m: sill,
          width_m: width,
          height_m: height,
        };
        if (markRaw) payload.mark = markRaw;
        const res = await apiJson('/api/studio/openings', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(payload),
        });
        setAcMsg('Placed hosted ' + category + ' #' + res.element.id + ' in Wall #' + res.host_wall_id, false);
        await refreshAll();
      } catch (e) {
        setAcMsg('Place opening failed: ' + e.message, true);
      }
    });
  }

  async function runRoomDetect(apply) {
    try {
      const res = await apiJson('/api/studio/rooms/detect', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ apply, auto_tag: true }),
      });
      setAcMsg((apply ? 'Committed ' : 'Detected ') + res.detected_rooms.length + ' room(s), total ' + Number(res.total_area_m2 || 0).toFixed(2) + ' m²', false);
      if (apply) await refreshAll();
      await refreshRoomScheduleUi();
    } catch (e) {
      setAcMsg('Room detection failed: ' + e.message, true);
    }
  }
  const btnDry = document.getElementById('btn-ac-rooms-dry');
  const btnApply = document.getElementById('btn-ac-rooms-apply');
  const btnRef = document.getElementById('btn-ac-rooms-refresh');
  if (btnDry) btnDry.addEventListener('click', () => runRoomDetect(false));
  if (btnApply) btnApply.addEventListener('click', () => runRoomDetect(true));
  if (btnRef) btnRef.addEventListener('click', refreshRoomScheduleUi);

  window._syncRevCraftLevelsDropdown = syncLevelDropdownAndAuthoringLists;
}

initWebGl2();
bindEvents();
bindPhase120Ui();
bindRibbonAndAuthoringUi();
refreshAll().then(() => {
  if (state.token) {
    connectStudioWs();
    sendPresenceHeartbeat();
  }
});
