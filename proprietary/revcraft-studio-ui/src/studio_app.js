// RevCraft Studio — Zero-CDN Interactive 3D BIM & Cloud Workshare Client (Phase 4)
'use strict';

const state = {
  token: sessionStorage.getItem('revcraft_token') || '',
  authMode: sessionStorage.getItem('revcraft_auth_mode') === 'api_key' ? 'api_key' : 'bearer',
  scene: null,
  analytics: null,
  cloud: null,
  collab: null,
  bcfPins: [],
  selectedPinId: null,
  bcfPinMode: false,
  pendingPin: null,
  renderedPins: [],
  sectionBox: { enabled: false, min_m: [-1, -1, -1], max_m: [12, 10, 5] },
  selectedId: null,
  activeView: '3D Isometric',
  cam: { yaw: -0.68, pitch: 0.52, zoom: 34, panX: 0, panY: 0, target: [5, 4, 1.5] },
  useWebGl: true,
  glState: null,
  splitView: false,
  orthoHits: { plan: [], section: [], elev: [] },
  snapEnabled: true,
  snapStep: 0.25,
  snapGuides: [],
  tempDims: [],
  renderedQuads: [],
  gizmoHandles: [],
  hoveredGizmo: null,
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

function saveAuthToken() {
  const modeSel = document.getElementById('auth-mode-select');
  const input = document.getElementById('auth-token-input');
  state.authMode = modeSel && modeSel.value === 'api_key' ? 'api_key' : 'bearer';
  state.token = input ? input.value.trim() : '';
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
    throw new Error(await res.text());
  }
  return res.json();
}

function syncSectionBoxInputs() {
  const sb = state.sectionBox;
  const en = document.getElementById('sb-enabled');
  if (en) en.checked = Boolean(sb.enabled);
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
}

let refreshSeq = 0;

async function refreshAll() {
  const seq = ++refreshSeq;
  try {
    setStatus('Loading live BIM model & Cloud Workshare...');
    const [scene, analytics, cloud, collab, bcfPins] = await Promise.all([
      apiJson('/api/studio/scene'),
      apiJson('/api/studio/analytics/summary'),
      apiJson('/api/studio/cloud/status'),
      apiJson('/api/studio/collaboration'),
      apiJson('/api/studio/bcf/pins').catch(err => {
        if (err && /401|auth/i.test(String(err.message || ''))) throw err;
        return null;
      }),
    ]);
    if (seq !== refreshSeq) return;
    state.scene = scene;
    state.analytics = analytics;
    state.cloud = cloud;
    state.collab = collab;
    if (Array.isArray(bcfPins)) state.bcfPins = bcfPins;
    if (scene.section_box) {
      state.sectionBox = scene.section_box;
      syncSectionBoxInputs();
    }
    updateUndoRedoButtons();
    document.getElementById('project-badge').textContent = scene.project_name + ' · Revit ' + scene.revit_release;
    document.getElementById('cloud-rev').textContent =
      'Cloud Rev #' + cloud.revision + ' · ' + cloud.workset_count + ' worksets · ' +
      collab.presence.length + ' online · ' + cloud.open_issue_count + ' BCF issues';
    renderElementList();
    renderProperties();
    renderAnalytics();
    renderCloud();
    render3d();
    setStatus('Live dual-engine sync ready (' + scene.elements.length + ' elements)');
  } catch (e) {
    setStatus('Error: ' + e.message);
  }
}

async function refreshCollaborationOnly() {
  try {
    state.collab = await apiJson('/api/studio/collaboration');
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
  const d = disciplineOf(el.category);
  const cb = document.getElementById('vis-' + d);
  return !cb || cb.checked;
}

function selectElement(id) {
  state.selectedId = id;
  renderElementList();
  renderProperties();
  render3d();
  sendPresenceHeartbeat();
}

function renderElementList() {
  const list = document.getElementById('element-list');
  list.textContent = '';
  if (!state.scene) return;
  document.getElementById('elem-count').textContent = String(state.scene.elements.length);
  for (const el of state.scene.elements) {
    const row = document.createElement('div');
    row.className = 'elem-row' + (el.id === state.selectedId ? ' selected' : '');
    row.setAttribute('role', 'button');
    row.setAttribute('tabindex', '0');
    row.setAttribute('aria-pressed', el.id === state.selectedId ? 'true' : 'false');
    const left = document.createElement('span');
    const sw = document.createElement('span');
    sw.className = 'swatch';
    sw.style.background = el.color_hex;
    left.appendChild(sw);
    left.appendChild(document.createTextNode(el.category + ' #' + el.id));
    const right = document.createElement('span');
    right.style.color = 'var(--muted)';
    right.style.fontSize = '11px';
    const dx = (el.bbox_max_m[0] - el.bbox_min_m[0]).toFixed(1);
    const dy = (el.bbox_max_m[1] - el.bbox_min_m[1]).toFixed(1);
    right.textContent = dx + '×' + dy + 'm';
    row.appendChild(left);
    row.appendChild(right);
    row.addEventListener('click', () => selectElement(el.id));
    row.addEventListener('keydown', e => {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        selectElement(el.id);
      }
    });
    list.appendChild(row);
  }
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

async function deleteSelectedElement(elId) {
  try {
    await apiJson('/api/studio/elements/' + elId, { method: 'DELETE' });
    state.selectedId = null;
    await refreshAll();
    setStatus('Deleted Element #' + elId + ' (Ctrl+Z to undo)');
  } catch (e) {
    setStatus('Delete failed: ' + e.message);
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

function renderProperties() {
  const box = document.getElementById('tab-props');
  box.textContent = '';
  if (!state.scene) return;
  const el = state.selectedId == null
    ? null
    : state.scene.elements.find(e => e.id === state.selectedId);
  if (!el) {
    const empty = document.createElement('div');
    empty.className = 'card';
    empty.textContent = 'Click any 3D element or list row to inspect, transform, or delete it.';
    box.appendChild(empty);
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
}

function renderAnalytics() {
  const box = document.getElementById('tab-analytics');
  box.textContent = '';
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
  for (const id of ['props', 'analytics', 'sheet', 'cloud']) {
    const panel = document.getElementById('tab-' + id);
    if (panel) panel.style.display = id === name ? 'block' : 'none';
  }
  if (name === 'sheet') loadSheetPreview();
}

function parseFiniteInput(id, label, min, max) {
  const raw = document.getElementById(id).value.trim();
  if (raw === '') throw new Error(label + ' is required');
  const val = Number(raw);
  if (!Number.isFinite(val) || val < min || val > max) {
    throw new Error(label + ' must be between ' + min + ' and ' + max + ' m');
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
    render3d();
  } catch (_e) {
    // Wait for valid user input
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
  } catch (e) {
    setStatus('Section Box error: ' + e.message);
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
    };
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
  if (file.size > 4 * 1024 * 1024) {
    setStatus('Import failed: file exceeds 4 MiB limit');
    return;
  }
  const modeSel = document.getElementById('import-mode');
  const mode = modeSel && modeSel.value === 'replace' ? 'replace' : 'merge';
  try {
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
    setStatus('Import failed: ' + e.message);
  }
}

async function downloadExport(kind, filename) {
  try {
    setStatus('Generating ' + filename + '...');
    const res = await fetch('/api/studio/export/' + kind, { headers: authHeaders() });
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

  state.glState = {
    gl,
    prog,
    vbo,
    vao,
    lost: false,
    uTarget: gl.getUniformLocation(prog, 'u_target'),
    uYaw: gl.getUniformLocation(prog, 'u_yaw'),
    uPitch: gl.getUniformLocation(prog, 'u_pitch'),
    uZoom: gl.getUniformLocation(prog, 'u_zoom'),
    uPan: gl.getUniformLocation(prog, 'u_pan'),
    uViewport: gl.getUniformLocation(prog, 'u_viewport'),
    uDepthSpan: gl.getUniformLocation(prog, 'u_depth_span'),
    uLit: gl.getUniformLocation(prog, 'u_lit'),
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

  gl.useProgram(st.prog);
  gl.bindVertexArray(st.vao);
  gl.uniform3f(st.uTarget, state.cam.target[0], state.cam.target[1], state.cam.target[2]);
  gl.uniform1f(st.uYaw, state.cam.yaw);
  gl.uniform1f(st.uPitch, state.cam.pitch);
  gl.uniform1f(st.uZoom, state.cam.zoom);
  gl.uniform2f(st.uPan, state.cam.panX, state.cam.panY);
  gl.uniform2f(st.uViewport, w, h);
  gl.uniform1f(st.uDepthSpan, 40000.0);

  // 1. Ground grid lines (unlit, blended)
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

  // 2. Shaded 3D BIM element boxes (opaque with GPU z-buffer + polygon offset)
  const triVerts = [];
  const edgeVerts = [];
  for (const item of visibleClipped) {
    const rgb = hexToRgb01(item.el.color_hex);
    const isSel = item.el.id === state.selectedId;
    pushBoxTriangles(triVerts, item.cmin, item.cmax, rgb, 1.0);
    const edgeRgb = isSel ? [0.98, 0.75, 0.14] : (item.wasClipped ? [0.13, 0.83, 0.93] : [0.06, 0.09, 0.16]);
    pushBoxEdges(edgeVerts, item.cmin, item.cmax, edgeRgb, isSel ? 1.0 : 0.7);
  }
  if (triVerts.length > 0) {
    gl.disable(gl.BLEND);
    gl.enable(gl.POLYGON_OFFSET_FILL);
    gl.polygonOffset(1.0, 1.0);
    gl.uniform1f(st.uLit, 1.0);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(triVerts), gl.DYNAMIC_DRAW);
    gl.drawArrays(gl.TRIANGLES, 0, triVerts.length / 10);
    gl.disable(gl.POLYGON_OFFSET_FILL);
    gl.enable(gl.BLEND);
  }
  if (edgeVerts.length > 0) {
    gl.uniform1f(st.uLit, 0.0);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(edgeVerts), gl.DYNAMIC_DRAW);
    gl.drawArrays(gl.LINES, 0, edgeVerts.length / 10);
  }

  // 3. Scan-to-BIM point cloud samples
  const pcCb = document.getElementById('vis-pc');
  if (pcCb && pcCb.checked && state.scene && state.scene.point_cloud_samples_m) {
    const ptVerts = [];
    for (const pt of state.scene.point_cloud_samples_m) {
      if (!pointInSectionBox(pt, state.sectionBox)) continue;
      ptVerts.push(pt[0], pt[1], pt[2], 0, 0, 1, 0.22, 0.74, 0.97, 0.95);
    }
    if (ptVerts.length > 0) {
      gl.uniform1f(st.uLit, 0.0);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(ptVerts), gl.DYNAMIC_DRAW);
      gl.drawArrays(gl.POINTS, 0, ptVerts.length / 10);
    }
  }
  gl.bindVertexArray(null);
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
    const [x0, y0, z0] = item.cmin;
    const [x1, y1, z1] = item.cmax;
    const pts = [
      [x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0],
      [x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1],
    ].map(p => projectPoint(p, w, h));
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
      ctx.lineTo(quad[1][0], quad[1][1]);
      ctx.lineTo(quad[2][0], quad[2][1]);
      ctx.lineTo(quad[3][0], quad[3][1]);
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
      ctx.fillStyle = '#38bdf8';
      for (const pt of state.scene.point_cloud_samples_m) {
        if (!pointInSectionBox(pt, state.sectionBox)) continue;
        const p = projectPoint(pt, w, h);
        ctx.beginPath(); ctx.arc(p[0], p[1], 3, 0, Math.PI * 2); ctx.fill();
      }
    }
  }

  if (state.sectionBox && state.sectionBox.enabled) {
    drawWireBox(ctx, state.sectionBox.min_m, state.sectionBox.max_m, w, h, '#22d3ee');
  }

  // Render interactive 3D transform gizmo handles on the selected element
  state.gizmoHandles = [];
  if (state.selectedId != null && state.scene) {
    const sel = state.scene.elements.find(el => el.id === state.selectedId);
    if (sel && isVisible(sel)) {
      drawTransformGizmo(ctx, sel, w, h);
    }
  }

  // Render snap alignment guides & live temporary dimension callouts
  drawTemporaryDimensions(ctx, w, h);

  // Render 3D BCF clash & coordination pins
  drawBcfPins(ctx, w, h);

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

function drawTransformGizmo(ctx, el, w, h) {
  const cx = (el.bbox_min_m[0] + el.bbox_max_m[0]) * 0.5;
  const cy = (el.bbox_min_m[1] + el.bbox_max_m[1]) * 0.5;
  const cz = (el.bbox_min_m[2] + el.bbox_max_m[2]) * 0.5;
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

  // Corner resize grip ("S") at bbox_max_m
  const cornerWorld = [el.bbox_max_m[0], el.bbox_max_m[1], el.bbox_max_m[2]];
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
  document.getElementById('btn-undo').addEventListener('click', undoAction);
  document.getElementById('btn-redo').addEventListener('click', redoAction);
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
      updateBcfPinModeButton();
      const vpEl = document.getElementById('viewport');
      if (vpEl) vpEl.style.cursor = state.bcfPinMode ? 'crosshair' : 'grab';
      setStatus(state.bcfPinMode ? 'BCF Pin mode active — click model to drop pin' : 'BCF Pin mode off');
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
    oc.addEventListener('click', e => {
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
    if (state.drag && state.drag.moveElem && state.drag.origMin && state.drag.origMax) {
      state.drag.moveElem.bbox_min_m = state.drag.origMin;
      state.drag.moveElem.bbox_max_m = state.drag.origMax;
      renderProperties();
      setStatus('Transform cancelled');
    }
    state.snapGuides = [];
    state.tempDims = [];
    state.drag = null;
    render3d();
  }

  window.addEventListener('blur', () => {
    if (state.drag) cancelActiveDrag();
  });
  window.addEventListener('keydown', e => {
    if (e.key === 'Escape' && state.drag) {
      cancelActiveDrag();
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
    if (e.key === 'Escape' && document.getElementById('auth-modal').classList.contains('open')) {
      closeAuthModal();
      return;
    }
    const tag = e.target && e.target.tagName ? e.target.tagName.toLowerCase() : '';
    if (tag === 'input' || tag === 'textarea' || tag === 'select') return;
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
    const gizmoHit = hitTestGizmoHandle(mx, my);
    const selElem = state.selectedId != null && state.scene
      ? state.scene.elements.find(el => el.id === state.selectedId)
      : null;
    if (gizmoHit && selElem && !state.bcfPinMode) {
      state.drag = {
        x: e.clientX,
        y: e.clientY,
        shift: false,
        moved: false,
        gizmo: gizmoHit.kind,
        gizmoVec: gizmoHit.vec,
        moveElem: selElem,
        origMin: selElem.bbox_min_m.slice(),
        origMax: selElem.bbox_max_m.slice(),
        rawMin: selElem.bbox_min_m.slice(),
        rawMax: selElem.bbox_max_m.slice(),
      };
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
    if (!state.drag) {
      const rect = vp.getBoundingClientRect();
      const hit = state.bcfPinMode ? null : hitTestGizmoHandle(e.clientX - rect.left, e.clientY - rect.top);
      const nextHover = hit ? hit.kind : null;
      if (nextHover !== state.hoveredGizmo) {
        state.hoveredGizmo = nextHover;
        vp.style.cursor = state.bcfPinMode ? 'crosshair' : (nextHover ? 'move' : 'grab');
        render3d();
      }
      return;
    }
    const dx = e.clientX - state.drag.x;
    const dy = e.clientY - state.drag.y;
    if (Math.abs(dx) + Math.abs(dy) > 3) state.drag.moved = true;
    if (state.drag.gizmo && state.drag.moveElem) {
      const el = state.drag.moveElem;
      const w = vp.clientWidth || 800;
      const h = vp.clientHeight || 600;
      if (state.drag.gizmo === 'scale') {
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
        el.bbox_min_m = snapped.min;
        el.bbox_max_m = snapped.max;
        state.snapGuides = snapped.guides;
        state.tempDims = snapped.tempDims;
        setStatus('Move #' + el.id + ' ' + state.drag.gizmo.toUpperCase() + ' = ' + el.bbox_min_m[idx].toFixed(2) + 'm');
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
    state.snapGuides = [];
    state.tempDims = [];
    if (state.drag && state.drag.moveElem && state.drag.moved) {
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
          selectElement(hitId);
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

initWebGl2();
bindEvents();
refreshAll().then(() => {
  if (state.token) {
    connectStudioWs();
    sendPresenceHeartbeat();
  }
});
