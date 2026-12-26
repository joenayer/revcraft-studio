//! Phase 19 — Parametric Structural Rebar Cage Authoring, BS 8666 / ACI 318-19 / Eurocode 2
//! Bar Bending Schedule (BBS), Native IFC4 `IFCREINFORCINGBAR` Export, and 1-Step Undo/Redo.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{
    CategoryId, ElementPhaseSpec, METERS_PER_FOOT, RebarBarTypeSpec, RebarHookSpec, RebarLayoutRule, RebarSpec,
    rebar_host_category_supported,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    DEFAULT_PHASE_ID, StudioCommand, StudioState, ensure_workset_not_locked_by_other,
    phase5::{StudioRebarCageItemRecord, StudioRebarCageRecord},
    require_studio_role,
};

pub const MAX_STUDIO_REBAR_CAGES: usize = 64;
const MAX_TOTAL_REBAR_CAGE_RECORDS: usize = MAX_STUDIO_REBAR_CAGES * 4;
const MAX_WRITER_REBAR_BAR_TYPES: usize = 4096;
const MAX_WRITER_REBARS: usize = 16384;
const MIN_MAIN_DIAM_MM: f64 = 10.0;
const MAX_MAIN_DIAM_MM: f64 = 40.0;
const MIN_MAIN_BAR_COUNT: u32 = 2;
const MAX_MAIN_BAR_COUNT: u32 = 32;
const MIN_STIRRUP_DIAM_MM: f64 = 6.0;
const MAX_STIRRUP_DIAM_MM: f64 = 20.0;
const MIN_STIRRUP_SPACING_MM: f64 = 50.0;
const MAX_STIRRUP_SPACING_MM: f64 = 500.0;
const MIN_COVER_MM: f64 = 20.0;
const MAX_COVER_MM: f64 = 150.0;
const MAX_TEXT_LEN: usize = 32;

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn validate_text(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_len} characters")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn category_label(cat: CategoryId) -> &'static str {
    match cat {
        CategoryId::Beam => "Beam",
        CategoryId::StructuralColumn => "StructuralColumn",
        CategoryId::StructuralFoundation => "StructuralFoundation",
        CategoryId::Wall => "Wall",
        CategoryId::Floor => "Floor",
        CategoryId::GenericModel => "GenericModel",
        _ => "Other",
    }
}

fn mandrel_diameter_mm(bar_diameter_mm: f64) -> f64 {
    // BS 8666 / EC2 Table 8.1N: 4*phi for phi <= 16 mm, 7*phi for phi > 16 mm
    if bar_diameter_mm <= 16.0 { 4.0 * bar_diameter_mm } else { 7.0 * bar_diameter_mm }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRebarCageRequest {
    pub host_element_id: u32,
    pub mark: String,
    #[serde(default)]
    pub grade: Option<String>,
    #[serde(default)]
    pub main_bar_diameter_mm: Option<f64>,
    #[serde(default)]
    pub main_bar_count: Option<u32>,
    #[serde(default)]
    pub stirrup_diameter_mm: Option<f64>,
    #[serde(default)]
    pub stirrup_spacing_mm: Option<f64>,
    #[serde(default)]
    pub cover_mm: Option<f64>,
    #[serde(default)]
    pub seismic_hooks: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RebarBbsItemSummary {
    pub bar_mark: String,
    pub rebar_id: u32,
    pub bar_type_id: u32,
    pub role: String,
    pub bs8666_shape_code: String,
    pub grade: String,
    pub bar_diameter_mm: f64,
    pub bar_count: u32,
    pub spacing_mm: Option<f64>,
    pub single_cut_length_m: f64,
    pub total_cut_length_m: f64,
    pub steel_mass_kg: f64,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RebarCageSummary {
    pub id: u32,
    pub mark: String,
    pub host_element_id: u32,
    pub host_category: String,
    pub grade: String,
    pub cover_mm: f64,
    pub seismic_hooks: bool,
    pub main_bar_diameter_mm: f64,
    pub main_bar_count: u32,
    pub stirrup_diameter_mm: f64,
    pub stirrup_spacing_mm: f64,
    pub stirrup_count: u32,
    pub main_steel_area_mm2: f64,
    pub reinforcement_ratio_pct: f64,
    pub total_bar_count: u32,
    pub total_cut_length_m: f64,
    pub total_steel_mass_kg: f64,
    pub total_steel_tonnes: f64,
    pub compliance_ok: bool,
    pub warnings: Vec<String>,
    pub items: Vec<RebarBbsItemSummary>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateRebarCageResponse {
    pub cage: RebarCageSummary,
    pub created_bar_type_ids: Vec<u32>,
    pub created_rebar_ids: Vec<u32>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RebarBbsRow {
    pub cage_id: u32,
    pub cage_mark: String,
    pub host_element_id: u32,
    pub host_category: String,
    pub bar_mark: String,
    pub rebar_id: u32,
    pub role: String,
    pub bs8666_shape_code: String,
    pub grade: String,
    pub bar_diameter_mm: f64,
    pub bar_count: u32,
    pub spacing_mm: Option<f64>,
    pub single_cut_length_m: f64,
    pub total_cut_length_m: f64,
    pub steel_mass_kg: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RebarScheduleResponse {
    pub total_cages: usize,
    pub active_cages: usize,
    pub total_bar_count: u32,
    pub total_cut_length_m: f64,
    pub total_steel_mass_kg: f64,
    pub total_steel_tonnes: f64,
    pub cages: Vec<RebarCageSummary>,
    pub schedule_rows: Vec<RebarBbsRow>,
}

fn build_cage_summary(
    rec: &StudioRebarCageRecord,
    active_host_ids: &BTreeSet<u32>,
    rebar_map: &BTreeMap<u32, &RebarSpec>,
    diam_map: &BTreeMap<u32, f64>,
) -> RebarCageSummary {
    let host_active = active_host_ids.contains(&rec.host_element_id);
    let mut items = Vec::with_capacity(rec.items.len());
    let mut total_bar_count = 0u32;
    let mut total_cut_length_m = 0.0_f64;
    let mut total_steel_mass_kg = 0.0_f64;
    let mut active_item_count = 0usize;
    let mut main_bar_count = 0u32;
    let mut stirrup_count = 0u32;

    for it in &rec.items {
        if let Some(rb) = rebar_map.get(&it.rebar_id) {
            let diam = diam_map.get(&rb.bar_type_id).copied().unwrap_or(it.bar_diameter_mm);
            let cnt = rb.bar_count();
            let single_len = rb.single_bar_length_m();
            let tot_len = rb.total_length_m();
            let mass_kg = rb.total_steel_mass_kg(diam);
            let is_active = host_active;
            if is_active {
                active_item_count += 1;
                total_bar_count = total_bar_count.saturating_add(cnt);
                total_cut_length_m += tot_len;
                total_steel_mass_kg += mass_kg;
            }
            if it.role.starts_with("longitudinal") {
                main_bar_count = main_bar_count.saturating_add(cnt);
            } else {
                stirrup_count = stirrup_count.saturating_add(cnt);
            }
            let spacing_mm = match rb.layout {
                RebarLayoutRule::MaximumSpacing { spacing_mm } | RebarLayoutRule::NumberWithSpacing { spacing_mm, .. } => {
                    Some(round2(spacing_mm))
                }
                _ => None,
            };
            items.push(RebarBbsItemSummary {
                bar_mark: it.bar_mark.clone(),
                rebar_id: it.rebar_id,
                bar_type_id: it.bar_type_id,
                role: it.role.clone(),
                bs8666_shape_code: it.bs8666_shape_code.clone(),
                grade: rec.grade.clone(),
                bar_diameter_mm: round2(diam),
                bar_count: cnt,
                spacing_mm,
                single_cut_length_m: round3(single_len),
                total_cut_length_m: round3(tot_len),
                steel_mass_kg: round2(mass_kg),
                active: is_active,
            });
        } else {
            items.push(RebarBbsItemSummary {
                bar_mark: it.bar_mark.clone(),
                rebar_id: it.rebar_id,
                bar_type_id: it.bar_type_id,
                role: it.role.clone(),
                bs8666_shape_code: it.bs8666_shape_code.clone(),
                grade: rec.grade.clone(),
                bar_diameter_mm: round2(it.bar_diameter_mm),
                bar_count: 0,
                spacing_mm: None,
                single_cut_length_m: 0.0,
                total_cut_length_m: 0.0,
                steel_mass_kg: 0.0,
                active: false,
            });
        }
    }

    let active = host_active && active_item_count > 0;
    RebarCageSummary {
        id: rec.id,
        mark: rec.mark.clone(),
        host_element_id: rec.host_element_id,
        host_category: rec.host_category.clone(),
        grade: rec.grade.clone(),
        cover_mm: round2(rec.cover_mm),
        seismic_hooks: rec.seismic_hooks,
        main_bar_diameter_mm: round2(rec.main_bar_diameter_mm),
        main_bar_count,
        stirrup_diameter_mm: round2(rec.stirrup_diameter_mm),
        stirrup_spacing_mm: round2(rec.stirrup_spacing_mm),
        stirrup_count,
        main_steel_area_mm2: round2(rec.main_steel_area_mm2),
        reinforcement_ratio_pct: round3(rec.reinforcement_ratio_pct),
        total_bar_count,
        total_cut_length_m: round3(total_cut_length_m),
        total_steel_mass_kg: round2(total_steel_mass_kg),
        total_steel_tonnes: round3(total_steel_mass_kg / 1000.0),
        compliance_ok: rec.compliance_ok,
        warnings: rec.warnings.clone(),
        items,
        active,
    }
}

pub async fn create_studio_rebar_cage(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateRebarCageRequest>,
) -> Result<(StatusCode, Json<CreateRebarCageResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_rebar_cage_inner(&state, &principal.user, req).await?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn create_studio_rebar_cage_inner(
    state: &StudioState,
    actor: &str,
    req: CreateRebarCageRequest,
) -> Result<CreateRebarCageResponse, (StatusCode, String)> {
    let mark = validate_text("mark", &req.mark, MAX_TEXT_LEN)?;
    let grade = validate_text("grade", req.grade.as_deref().unwrap_or("B500B"), MAX_TEXT_LEN)?;
    let main_diam_mm = req.main_bar_diameter_mm.unwrap_or(20.0);
    let main_bar_count = req.main_bar_count.unwrap_or(4);
    let stirrup_diam_mm = req.stirrup_diameter_mm.unwrap_or(10.0);
    let stirrup_spacing_mm = req.stirrup_spacing_mm.unwrap_or(150.0);
    let cover_mm = req.cover_mm.unwrap_or(35.0);
    let seismic_hooks = req.seismic_hooks.unwrap_or(true);

    if !main_diam_mm.is_finite() || !(MIN_MAIN_DIAM_MM..=MAX_MAIN_DIAM_MM).contains(&main_diam_mm) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("main_bar_diameter_mm must be finite in [{MIN_MAIN_DIAM_MM}, {MAX_MAIN_DIAM_MM}] mm"),
        ));
    }
    if !(MIN_MAIN_BAR_COUNT..=MAX_MAIN_BAR_COUNT).contains(&main_bar_count) {
        return Err((StatusCode::BAD_REQUEST, format!("main_bar_count must be in {MIN_MAIN_BAR_COUNT}..={MAX_MAIN_BAR_COUNT}")));
    }
    if !stirrup_diam_mm.is_finite() || !(MIN_STIRRUP_DIAM_MM..=MAX_STIRRUP_DIAM_MM).contains(&stirrup_diam_mm) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("stirrup_diameter_mm must be finite in [{MIN_STIRRUP_DIAM_MM}, {MAX_STIRRUP_DIAM_MM}] mm"),
        ));
    }
    if !stirrup_spacing_mm.is_finite() || !(MIN_STIRRUP_SPACING_MM..=MAX_STIRRUP_SPACING_MM).contains(&stirrup_spacing_mm) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("stirrup_spacing_mm must be finite in [{MIN_STIRRUP_SPACING_MM}, {MAX_STIRRUP_SPACING_MM}] mm"),
        ));
    }
    if !cover_mm.is_finite() || !(MIN_COVER_MM..=MAX_COVER_MM).contains(&cover_mm) {
        return Err((StatusCode::BAD_REQUEST, format!("cover_mm must be finite in [{MIN_COVER_MM}, {MAX_COVER_MM}] mm")));
    }

    // Check Structure workset lease BEFORE acquiring writer/history/catalog write locks (synchronous SQLite).
    ensure_workset_not_locked_by_other(state, actor, "Structure")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let host = w
        .elements
        .iter()
        .find(|e| e.id == req.host_element_id && e.placed)
        .cloned()
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("host_element_id {} not found", req.host_element_id)))?;

    if !rebar_host_category_supported(host.category) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("host_element_id {} has unsupported category {:?} for structural rebar", host.id, host.category),
        ));
    }

    let active_host_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed).map(|e| e.id).collect();
    let active_rebar_ids: BTreeSet<u32> = w.rebars.iter().map(|r| r.id).collect();
    let is_rec_active = |r: &StudioRebarCageRecord| {
        active_host_ids.contains(&r.host_element_id) && r.items.iter().any(|it| active_rebar_ids.contains(&it.rebar_id))
    };

    if cat.rebar_cages.len() >= MAX_TOTAL_REBAR_CAGE_RECORDS {
        let inactive_keys: Vec<u32> = cat.rebar_cages.iter().filter(|(_, r)| !is_rec_active(r)).map(|(k, _)| *k).collect();
        for k in inactive_keys {
            cat.rebar_cages.remove(&k);
            if cat.rebar_cages.len() < MAX_TOTAL_REBAR_CAGE_RECORDS {
                break;
            }
        }
    }
    let active_cage_count = cat.rebar_cages.values().filter(|r| is_rec_active(r)).count();
    if active_cage_count >= MAX_STUDIO_REBAR_CAGES {
        return Err((StatusCode::BAD_REQUEST, format!("rebar cage cap reached (max {MAX_STUDIO_REBAR_CAGES})")));
    }

    let mark_key = mark.to_ascii_uppercase();
    if cat.rebar_cages.values().any(|r| is_rec_active(r) && r.mark.to_ascii_uppercase() == mark_key) {
        return Err((StatusCode::CONFLICT, format!("active rebar cage mark '{mark}' already exists")));
    }

    if w.rebar_bar_types.len().saturating_add(2) > MAX_WRITER_REBAR_BAR_TYPES {
        return Err((StatusCode::BAD_REQUEST, "rebar bar type capacity reached".to_string()));
    }
    if w.rebars.len().saturating_add(3) > MAX_WRITER_REBARS {
        return Err((StatusCode::BAD_REQUEST, "rebar capacity reached".to_string()));
    }

    let min_m = [host.bbox.min[0] * METERS_PER_FOOT, host.bbox.min[1] * METERS_PER_FOOT, host.bbox.min[2] * METERS_PER_FOOT];
    let max_m = [host.bbox.max[0] * METERS_PER_FOOT, host.bbox.max[1] * METERS_PER_FOOT, host.bbox.max[2] * METERS_PER_FOOT];
    let dx = max_m[0] - min_m[0];
    let dy = max_m[1] - min_m[1];
    let dz = max_m[2] - min_m[2];
    if !dx.is_finite() || !dy.is_finite() || !dz.is_finite() || dx < 0.10 || dy < 0.10 || dz < 0.10 {
        return Err((StatusCode::BAD_REQUEST, "host element dimensions must be at least 0.10 m on each axis".to_string()));
    }

    let cover_m = cover_mm / 1000.0;
    let main_d_m = main_diam_mm / 1000.0;
    let stirrup_d_m = stirrup_diam_mm / 1000.0;

    // Determine longitudinal axis vs transverse cross-section (b_m, h_m)
    enum CageAxis {
        ZColumn,
        XHorizontal,
        YHorizontal,
    }
    let (axis, span_m, b_m, h_m) = if host.category == CategoryId::StructuralColumn {
        (CageAxis::ZColumn, dz, dx, dy)
    } else if dx >= dy {
        (CageAxis::XHorizontal, dx, dy, dz)
    } else {
        (CageAxis::YHorizontal, dy, dx, dz)
    };

    // Exact centerline-to-centerline span for main bars strictly inside the closed stirrup core
    let main_span_b_m = b_m - 2.0 * cover_m - 2.0 * stirrup_d_m - main_d_m;
    let main_span_h_m = h_m - 2.0 * cover_m - 2.0 * stirrup_d_m - main_d_m;
    let bar_len_m = span_m - 2.0 * cover_m;
    if main_span_b_m < 0.05 || main_span_h_m < 0.05 || bar_len_m < 0.20 {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "cover_mm ({cover_mm:.1}) and bar diameters ({main_diam_mm:.1}/{stirrup_diam_mm:.1} mm) exceed host section ({:.0}x{:.0}x{:.0} mm)",
                b_m * 1000.0,
                h_m * 1000.0,
                span_m * 1000.0
            ),
        ));
    }

    // Split longitudinal bars across 2 opposite faces (bottom/top for beams & slabs, opposite faces for columns)
    let face1_count = main_bar_count.div_ceil(2);
    let face2_count = main_bar_count - face1_count;
    let max_layer_count = face1_count.max(face2_count);
    let clear_spacing_mm =
        if max_layer_count > 1 { (main_span_b_m * 1000.0) / f64::from(max_layer_count - 1) - main_diam_mm } else { main_span_b_m * 1000.0 };
    if clear_spacing_mm < 0.0 {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "{max_layer_count} bars of dia {main_diam_mm:.0} mm per face physically overlap inside {:.0} mm core width",
                main_span_b_m * 1000.0
            ),
        ));
    }

    let main_inset = cover_m + stirrup_d_m + 0.5 * main_d_m;
    let stirrup_inset = cover_m + 0.5 * stirrup_d_m;
    let stirrup_span_m = (bar_len_m - 0.10).max(0.05);

    let (main1_pts, main2_pts, main_dist_dir, main_array_len_m, stirrup_pts, stirrup_dist_dir) = match axis {
        CageAxis::ZColumn => {
            let x0 = min_m[0] + stirrup_inset;
            let x1 = max_m[0] - stirrup_inset;
            let y0 = min_m[1] + stirrup_inset;
            let y1 = max_m[1] - stirrup_inset;
            let z0 = min_m[2] + cover_m;
            let z1 = max_m[2] - cover_m;
            let z_st = (z0 + 0.05).min(0.5 * (z0 + z1));
            let mx = min_m[0] + main_inset;
            let my1 = min_m[1] + main_inset;
            let my2 = max_m[1] - main_inset;
            (
                vec![[mx, my1, z0], [mx, my1, z1]],
                vec![[mx, my2, z0], [mx, my2, z1]],
                [1.0, 0.0, 0.0],
                main_span_b_m,
                vec![[x0, y0, z_st], [x1, y0, z_st], [x1, y1, z_st], [x0, y1, z_st], [x0, y0, z_st]],
                [0.0, 0.0, 1.0],
            )
        }
        CageAxis::XHorizontal => {
            let x0 = min_m[0] + cover_m;
            let x1 = max_m[0] - cover_m;
            let x_st = (x0 + 0.05).min(0.5 * (x0 + x1));
            let y0 = min_m[1] + stirrup_inset;
            let y1 = max_m[1] - stirrup_inset;
            let z0 = min_m[2] + stirrup_inset;
            let z1 = max_m[2] - stirrup_inset;
            let my = min_m[1] + main_inset;
            let mz1 = min_m[2] + main_inset;
            let mz2 = max_m[2] - main_inset;
            (
                vec![[x0, my, mz1], [x1, my, mz1]],
                vec![[x0, my, mz2], [x1, my, mz2]],
                [0.0, 1.0, 0.0],
                main_span_b_m,
                vec![[x_st, y0, z0], [x_st, y1, z0], [x_st, y1, z1], [x_st, y0, z1], [x_st, y0, z0]],
                [1.0, 0.0, 0.0],
            )
        }
        CageAxis::YHorizontal => {
            let y0 = min_m[1] + cover_m;
            let y1 = max_m[1] - cover_m;
            let y_st = (y0 + 0.05).min(0.5 * (y0 + y1));
            let x0 = min_m[0] + stirrup_inset;
            let x1 = max_m[0] - stirrup_inset;
            let z0 = min_m[2] + stirrup_inset;
            let z1 = max_m[2] - stirrup_inset;
            let mx = min_m[0] + main_inset;
            let mz1 = min_m[2] + main_inset;
            let mz2 = max_m[2] - main_inset;
            (
                vec![[mx, y0, mz1], [mx, y1, mz1]],
                vec![[mx, y0, mz2], [mx, y1, mz2]],
                [1.0, 0.0, 0.0],
                main_span_b_m,
                vec![[x0, y_st, z0], [x1, y_st, z0], [x1, y_st, z1], [x0, y_st, z1], [x0, y_st, z0]],
                [0.0, 1.0, 0.0],
            )
        }
    };

    // ACI 318-19 / EC2 reinforcement ratio & detailing compliance checks
    let main_steel_area_mm2 = f64::from(main_bar_count) * std::f64::consts::FRAC_PI_4 * main_diam_mm * main_diam_mm;
    let b_mm = b_m * 1000.0;
    let h_mm = h_m * 1000.0;
    let d_eff_mm = (h_mm - cover_mm - stirrup_diam_mm - 0.5 * main_diam_mm).max(1.0);
    let reinforcement_ratio_pct = if host.category == CategoryId::StructuralColumn {
        (main_steel_area_mm2 / (b_mm * h_mm)) * 100.0
    } else {
        (main_steel_area_mm2 / (b_mm * d_eff_mm)) * 100.0
    };

    let mut warnings = Vec::new();
    let min_clear_spacing_mm = main_diam_mm.max(25.0);
    if max_layer_count > 1 && clear_spacing_mm + 1e-6 < min_clear_spacing_mm {
        warnings.push(format!(
            "clear bar spacing ({clear_spacing_mm:.1} mm) is below ACI 318-19 §25.2.1 minimum ({min_clear_spacing_mm:.1} mm)"
        ));
    }
    if cover_mm < main_diam_mm {
        warnings.push(format!("cover_mm ({cover_mm:.1} mm) is less than main bar diameter ({main_diam_mm:.1} mm)"));
    }
    if host.category == CategoryId::StructuralColumn {
        if main_bar_count < 4 {
            warnings.push("ACI 318-19 §10.7.3.1 requires at least 4 longitudinal bars in rectangular columns".to_string());
        }
        if reinforcement_ratio_pct < 1.0 {
            warnings.push(format!("column reinforcement ratio {reinforcement_ratio_pct:.2}% is below ACI 318-19 1.0% minimum"));
        } else if reinforcement_ratio_pct > 6.0 {
            warnings.push(format!("column reinforcement ratio {reinforcement_ratio_pct:.2}% exceeds 6.0% congestion limit"));
        }
    } else {
        if reinforcement_ratio_pct < 0.15 {
            warnings.push(format!("flexural reinforcement ratio {reinforcement_ratio_pct:.2}% is below 0.15% minimum"));
        } else if reinforcement_ratio_pct > 4.0 {
            warnings.push(format!("flexural reinforcement ratio {reinforcement_ratio_pct:.2}% exceeds EC2 4.0% maximum"));
        }
        let max_s_mm = (0.75 * d_eff_mm).min(300.0);
        if stirrup_spacing_mm > max_s_mm + 1e-6 {
            warnings
                .push(format!("stirrup_spacing_mm ({stirrup_spacing_mm:.0} mm) exceeds ACI 318-19 §9.7.6.2.2 limit ({max_s_mm:.0} mm)"));
        }
    }
    let compliance_ok = warnings.is_empty();

    let next_rec_id = cat
        .rebar_cages
        .keys()
        .next_back()
        .copied()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::CONFLICT, "rebar cage ID space exhausted".to_string()))?;

    let mut next_id = w
        .elements
        .iter()
        .map(|e| e.id)
        .chain(w.levels.iter().map(|l| l.id))
        .chain(w.grids.iter().map(|g| g.id))
        .chain(w.views.iter().map(|v| v.id))
        .chain(w.sheets.iter().map(|s| s.id))
        .chain(w.symbol_names.iter().map(|s| s.symbol_id))
        .chain(w.annotation_tags.iter().map(|t| t.id))
        .chain(w.sketch_lines.iter().map(|sl| sl.id))
        .chain(w.types.iter().map(|t| t.id))
        .chain(w.materials.iter().map(|m| m.id))
        .chain(w.ducts.iter().map(|d| d.id))
        .chain(w.pipes.iter().map(|p| p.id))
        .chain(w.rebar_bar_types.iter().map(|bt| bt.id))
        .chain(w.rebars.iter().map(|r| r.id))
        .chain(w.direct_geometry_elements.iter().map(|d| d.id))
        .max()
        .unwrap_or(2000);
    let mut alloc_id = || -> Result<u32, (StatusCode, String)> {
        next_id = next_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;
        Ok(next_id)
    };

    let main_bt_id = alloc_id()?;
    let stirrup_bt_id = alloc_id()?;
    let main1_rb_id = alloc_id()?;
    let main2_rb_id = alloc_id()?;
    let stirrup_rb_id = alloc_id()?;

    let main_bt = RebarBarTypeSpec {
        id: main_bt_id,
        name: format!("{mark}-H{main_diam_mm:.0} ({grade})"),
        grade: grade.clone(),
        bar_diameter_mm: main_diam_mm,
        standard_bend_diameter_mm: mandrel_diameter_mm(main_diam_mm),
        standard_hook_bend_diameter_mm: mandrel_diameter_mm(main_diam_mm),
        material_id: None,
    };
    let stirrup_bt = RebarBarTypeSpec {
        id: stirrup_bt_id,
        name: format!("{mark}-R{stirrup_diam_mm:.0} ({grade})"),
        grade: grade.clone(),
        bar_diameter_mm: stirrup_diam_mm,
        standard_bend_diameter_mm: mandrel_diameter_mm(stirrup_diam_mm),
        standard_hook_bend_diameter_mm: mandrel_diameter_mm(stirrup_diam_mm),
        material_id: None,
    };

    let hook_angle_deg = if seismic_hooks { 135.0 } else { 90.0 };
    let hook_ext_mm = (6.0 * stirrup_diam_mm).max(75.0);
    let stirrup_hook = RebarHookSpec { angle_deg: hook_angle_deg, extension_mm: hook_ext_mm };

    let main1_layout = if face1_count == 1 { RebarLayoutRule::Single } else { RebarLayoutRule::FixedNumber { count: face1_count } };
    let main2_layout = if face2_count == 1 { RebarLayoutRule::Single } else { RebarLayoutRule::FixedNumber { count: face2_count } };

    let main1_rb = RebarSpec {
        id: main1_rb_id,
        bar_type_id: main_bt_id,
        host_element_id: host.id,
        centerline_pts_m: main1_pts,
        distribution_dir: main_dist_dir,
        array_length_m: main_array_len_m,
        layout: main1_layout,
        start_hook: None,
        end_hook: None,
        cover_mm,
        partition_id: None,
    };
    let main2_rb = RebarSpec {
        id: main2_rb_id,
        bar_type_id: main_bt_id,
        host_element_id: host.id,
        centerline_pts_m: main2_pts,
        distribution_dir: main_dist_dir,
        array_length_m: main_array_len_m,
        layout: main2_layout,
        start_hook: None,
        end_hook: None,
        cover_mm,
        partition_id: None,
    };
    let stirrup_rb = RebarSpec {
        id: stirrup_rb_id,
        bar_type_id: stirrup_bt_id,
        host_element_id: host.id,
        centerline_pts_m: stirrup_pts,
        distribution_dir: stirrup_dist_dir,
        array_length_m: stirrup_span_m,
        layout: RebarLayoutRule::MaximumSpacing { spacing_mm: stirrup_spacing_mm },
        start_hook: Some(stirrup_hook),
        end_hook: Some(stirrup_hook),
        cover_mm,
        partition_id: None,
    };

    // Validate all specs before mutating RvtWriter
    main_bt.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid main bar type: {e}")))?;
    stirrup_bt.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid stirrup bar type: {e}")))?;
    main1_rb.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid main rebar set 1: {e}")))?;
    main2_rb.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid main rebar set 2: {e}")))?;
    stirrup_rb.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid stirrup rebar set: {e}")))?;
    main1_rb.bounds_ft(main_diam_mm).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid main rebar 1 bounds: {e}")))?;
    main2_rb.bounds_ft(main_diam_mm).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid main rebar 2 bounds: {e}")))?;
    stirrup_rb.bounds_ft(stirrup_diam_mm).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid stirrup rebar bounds: {e}")))?;

    let added_bar_types = vec![main_bt, stirrup_bt];
    let added_rebars = vec![main1_rb, main2_rb, stirrup_rb];
    let added_phases = vec![
        ElementPhaseSpec { element_id: main1_rb_id, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None },
        ElementPhaseSpec { element_id: main2_rb_id, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None },
        ElementPhaseSpec { element_id: stirrup_rb_id, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None },
    ];

    for bt in &added_bar_types {
        w.add_rebar_bar_type(bt.clone());
    }
    for rb in &added_rebars {
        w.add_rebar(rb.clone());
    }
    w.element_phases.extend(added_phases.iter().copied());

    let record = StudioRebarCageRecord {
        id: next_rec_id,
        mark: mark.clone(),
        host_element_id: host.id,
        host_category: category_label(host.category).to_string(),
        grade: grade.clone(),
        cover_mm,
        seismic_hooks,
        main_bar_diameter_mm: main_diam_mm,
        stirrup_diameter_mm: stirrup_diam_mm,
        stirrup_spacing_mm,
        main_steel_area_mm2,
        reinforcement_ratio_pct,
        compliance_ok,
        warnings,
        items: vec![
            StudioRebarCageItemRecord {
                bar_mark: format!("{mark}-M1"),
                rebar_id: main1_rb_id,
                bar_type_id: main_bt_id,
                role: "longitudinal_bottom".to_string(),
                bs8666_shape_code: "00".to_string(),
                bar_diameter_mm: main_diam_mm,
            },
            StudioRebarCageItemRecord {
                bar_mark: format!("{mark}-M2"),
                rebar_id: main2_rb_id,
                bar_type_id: main_bt_id,
                role: "longitudinal_top".to_string(),
                bs8666_shape_code: "00".to_string(),
                bar_diameter_mm: main_diam_mm,
            },
            StudioRebarCageItemRecord {
                bar_mark: format!("{mark}-S1"),
                rebar_id: stirrup_rb_id,
                bar_type_id: stirrup_bt_id,
                role: "stirrup".to_string(),
                bs8666_shape_code: "51".to_string(),
                bar_diameter_mm: stirrup_diam_mm,
            },
        ],
    };

    cat.rebar_cages.insert(record.id, record.clone());

    let rebar_map: BTreeMap<u32, &RebarSpec> = w.rebars.iter().map(|r| (r.id, r)).collect();
    let diam_map: BTreeMap<u32, f64> = w.rebar_bar_types.iter().map(|bt| (bt.id, bt.bar_diameter_mm)).collect();
    let summary = build_cage_summary(&record, &active_host_ids, &rebar_map, &diam_map);

    hist.push_undo(StudioCommand::RebarCageCreated { record, added_bar_types, added_rebars, added_phases });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "rebar_cage_created",
        actor,
        Some(main1_rb_id),
        Some(format!("cage {mark} hosted on {} ({:.1} kg)", host.id, summary.total_steel_mass_kg)),
    );

    Ok(CreateRebarCageResponse {
        cage: summary,
        created_bar_type_ids: vec![main_bt_id, stirrup_bt_id],
        created_rebar_ids: vec![main1_rb_id, main2_rb_id, stirrup_rb_id],
        undo_depth,
        redo_depth,
    })
}

pub async fn get_studio_rebar_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<RebarScheduleResponse>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_rebar_schedule_inner(&state)?))
}

pub(crate) fn get_studio_rebar_schedule_inner(state: &StudioState) -> Result<RebarScheduleResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let active_host_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed).map(|e| e.id).collect();
    let rebar_map: BTreeMap<u32, &RebarSpec> = w.rebars.iter().map(|r| (r.id, r)).collect();
    let diam_map: BTreeMap<u32, f64> = w.rebar_bar_types.iter().map(|bt| (bt.id, bt.bar_diameter_mm)).collect();

    let mut cages = Vec::with_capacity(cat.rebar_cages.len());
    let mut schedule_rows = Vec::new();
    let mut active_cages = 0usize;
    let mut total_bar_count = 0u32;
    let mut total_cut_length_m = 0.0_f64;
    let mut total_steel_mass_kg = 0.0_f64;

    for rec in cat.rebar_cages.values() {
        let sum = build_cage_summary(rec, &active_host_ids, &rebar_map, &diam_map);
        if sum.active {
            active_cages += 1;
            total_bar_count = total_bar_count.saturating_add(sum.total_bar_count);
            total_cut_length_m += sum.total_cut_length_m;
            total_steel_mass_kg += sum.total_steel_mass_kg;
            for item in &sum.items {
                if item.active {
                    schedule_rows.push(RebarBbsRow {
                        cage_id: sum.id,
                        cage_mark: sum.mark.clone(),
                        host_element_id: sum.host_element_id,
                        host_category: sum.host_category.clone(),
                        bar_mark: item.bar_mark.clone(),
                        rebar_id: item.rebar_id,
                        role: item.role.clone(),
                        bs8666_shape_code: item.bs8666_shape_code.clone(),
                        grade: item.grade.clone(),
                        bar_diameter_mm: item.bar_diameter_mm,
                        bar_count: item.bar_count,
                        spacing_mm: item.spacing_mm,
                        single_cut_length_m: item.single_cut_length_m,
                        total_cut_length_m: item.total_cut_length_m,
                        steel_mass_kg: item.steel_mass_kg,
                    });
                }
            }
        }
        cages.push(sum);
    }

    Ok(RebarScheduleResponse {
        total_cages: cages.len(),
        active_cages,
        total_bar_count,
        total_cut_length_m: round3(total_cut_length_m),
        total_steel_mass_kg: round2(total_steel_mass_kg),
        total_steel_tonnes: round3(total_steel_mass_kg / 1000.0),
        cages,
        schedule_rows,
    })
}
