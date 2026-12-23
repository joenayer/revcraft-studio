// RevCraft Studio — Zero-CDN Interactive 3D BIM & Cloud Workshare Client
'use strict';

const state = {
  token: sessionStorage.getItem('revcraft_token') || '',
  authMode: sessionStorage.getItem('revcraft_auth_mode') === 'api_key' ? 'api_key' : 'bearer',
  scene: null,
  analytics: null,
  cloud: null,
  selectedId: null,
  cam: { yaw: -0.68, pitch: 0.52, zoom: 34, panX: 0, panY: 0, target: [5, 4, 1.5] },
  renderedQuads: [],
  drag: null,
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
  refreshAll();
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

async function refreshAll() {
  try {
    setStatus('Loading live BIM model & Cloud Workshare...');
    const [scene, analytics, cloud] = await Promise.all([
      apiJson('/api/studio/scene'),
      apiJson('/api/studio/analytics/summary'),
      apiJson('/api/studio/cloud/status'),
    ]);
    state.scene = scene;
    state.analytics = analytics;
    state.cloud = cloud;
    document.getElementById('project-badge').textContent = scene.project_name + ' · Revit ' + scene.revit_release;
    document.getElementById('cloud-rev').textContent =
      'Cloud Rev #' + cloud.revision + ' · ' + cloud.workset_count + ' worksets · ' + cloud.open_issue_count + ' BCF issues';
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
    empty.textContent = 'Click any 3D element or list row to inspect its properties.';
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

function setCam(yaw, pitch) {
  state.cam.yaw = yaw;
  state.cam.pitch = pitch;
  render3d();
}

function resetCam() {
  state.cam = { yaw: -0.68, pitch: 0.52, zoom: 34, panX: 0, panY: 0, target: [5, 4, 1.5] };
  render3d();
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

  ctx.strokeStyle = 'rgba(148,163,184,0.12)';
  ctx.lineWidth = 1;
  for (let i = -4; i <= 16; i += 2) {
    const a = projectPoint([i, -4, 0], w, h), b = projectPoint([i, 16, 0], w, h);
    ctx.beginPath(); ctx.moveTo(a[0], a[1]); ctx.lineTo(b[0], b[1]); ctx.stroke();
    const c = projectPoint([-4, i, 0], w, h), d = projectPoint([16, i, 0], w, h);
    ctx.beginPath(); ctx.moveTo(c[0], c[1]); ctx.lineTo(d[0], d[1]); ctx.stroke();
  }

  state.renderedQuads = [];
  if (!state.scene) return;
  const faces = [
    [0, 1, 2, 3, 0.72], [4, 5, 6, 7, 1.0],
    [0, 1, 5, 4, 0.85], [2, 3, 7, 6, 0.78],
    [1, 2, 6, 5, 0.92], [3, 0, 4, 7, 0.80],
  ];
  const drawList = [];

  for (const el of state.scene.elements) {
    if (!isVisible(el)) continue;
    const [x0, y0, z0] = el.bbox_min_m;
    const [x1, y1, z1] = el.bbox_max_m;
    const pts = [
      [x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0],
      [x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1],
    ].map(p => projectPoint(p, w, h));
    for (const f of faces) {
      const quad = [pts[f[0]], pts[f[1]], pts[f[2]], pts[f[3]]];
      const fd = (quad[0][2] + quad[1][2] + quad[2][2] + quad[3][2]) * 0.25;
      drawList.push({ el, quad, shade: f[4], depth: fd });
    }
  }
  drawList.sort((a, b) => a.depth - b.depth);
  for (const item of drawList) {
    const { el, quad, shade } = item;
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
    ctx.strokeStyle = el.id === state.selectedId ? '#fbbf24' : 'rgba(15,23,42,0.55)';
    ctx.lineWidth = el.id === state.selectedId ? 1.8 : 0.75;
    ctx.stroke();
    state.renderedQuads.push({ id: el.id, quad });
  }

  if (document.getElementById('vis-pc').checked && state.scene.point_cloud_samples_m) {
    ctx.fillStyle = '#38bdf8';
    for (const pt of state.scene.point_cloud_samples_m) {
      const p = projectPoint(pt, w, h);
      ctx.beginPath(); ctx.arc(p[0], p[1], 3, 0, Math.PI * 2); ctx.fill();
    }
  }
}

function bindEvents() {
  for (const btn of document.querySelectorAll('[data-export-kind]')) {
    btn.addEventListener('click', () => downloadExport(btn.dataset.exportKind, btn.dataset.exportFilename));
  }
  document.getElementById('btn-sync-cloud').addEventListener('click', syncToCloud);
  document.getElementById('btn-open-auth').addEventListener('click', openAuthModal);
  document.getElementById('btn-auth-cancel').addEventListener('click', closeAuthModal);
  document.getElementById('btn-auth-save').addEventListener('click', saveAuthToken);
  document.getElementById('btn-place-elem').addEventListener('click', addElement);

  for (const id of ['vis-arch', 'vis-struct', 'vis-mep', 'vis-pc']) {
    document.getElementById(id).addEventListener('change', render3d);
  }
  document.getElementById('cam-iso').addEventListener('click', () => setCam(-0.68, 0.52));
  document.getElementById('cam-top').addEventListener('click', () => setCam(0.0, 1.55));
  document.getElementById('cam-front').addEventListener('click', () => setCam(0.0, 0.02));
  document.getElementById('cam-reset').addEventListener('click', resetCam);

  for (const btn of document.querySelectorAll('.tabs button[data-tab]')) {
    btn.addEventListener('click', () => switchTab(btn.dataset.tab));
  }

  document.getElementById('auth-token-input').addEventListener('keydown', e => {
    if (e.key === 'Enter') { e.preventDefault(); saveAuthToken(); }
  });
  window.addEventListener('keydown', e => {
    if (e.key === 'Escape' && document.getElementById('auth-modal').classList.contains('open')) {
      closeAuthModal();
    }
  });

  const vp = document.getElementById('viewport');
  vp.addEventListener('mousedown', e => {
    state.drag = { x: e.clientX, y: e.clientY, shift: e.shiftKey, moved: false };
  });
  window.addEventListener('mousemove', e => {
    if (!state.drag) return;
    const dx = e.clientX - state.drag.x;
    const dy = e.clientY - state.drag.y;
    if (Math.abs(dx) + Math.abs(dy) > 3) state.drag.moved = true;
    if (state.drag.shift) {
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
    if (state.drag && !state.drag.moved) {
      const rect = vp.getBoundingClientRect();
      const mx = e.clientX - rect.left;
      const my = e.clientY - rect.top;
      let hitId = null;
      for (let i = state.renderedQuads.length - 1; i >= 0; i--) {
        if (pointInQuad(mx, my, state.renderedQuads[i].quad)) {
          hitId = state.renderedQuads[i].id;
          break;
        }
      }
      selectElement(hitId);
    }
    state.drag = null;
  });
  vp.addEventListener('wheel', e => {
    e.preventDefault();
    state.cam.zoom = Math.max(6, Math.min(160, state.cam.zoom * (e.deltaY > 0 ? 0.92 : 1.08)));
    render3d();
  }, { passive: false });
  window.addEventListener('resize', render3d);
}

bindEvents();
refreshAll();
