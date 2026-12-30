//! Phase 14 — Multi-Story Parametric Stair & Railing Authoring, IBC 2021 §1011 / ADA §504
//! Riser/Tread Code-Compliance Check, Live Stair/Railing Schedule Takeoff & Native IFC4
//! `IFCSTAIR` / `IFCSTAIRFLIGHT` / `IFCSLAB(.LANDING.)` / `IFCRAILING` Export.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{ElementPhaseSpec, ElementSpec, RailingSpec, StairPartSpec, StairSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::{
    DEFAULT_PHASE_ID, MAX_COORD_M, MAX_STUDIO_ELEMENTS, StudioCommand, StudioState, ensure_workset_not_locked_by_other, ft_to_m,
    phase5::{StudioElementMetadata, StudioStairRecord},
    require_studio_role,
};

pub const MAX_STUDIO_STAIRS: usize = 32;
pub const MAX_STAIR_STORIES: usize = 8;
pub const DEFAULT_STORY_HEIGHT_M: f64 = 3.6;
pub const DEFAULT_RUN_WIDTH_M: f64 = 1.20;
pub const DEFAULT_MAX_RISER_M: f64 = 0.175;
pub const DEFAULT_TREAD_DEPTH_M: f64 = 0.280;
pub const DEFAULT_RAILING_HEIGHT_M: f64 = 1.07;
pub const DEFAULT_RAILING_THICKNESS_M: f64 = 0.05;
const LANDING_SLAB_THICKNESS_M: f64 = 0.20;
const SWITCHBACK_WELL_GAP_M: f64 = 0.10;
const MAX_LABEL_LEN: usize = 64;

// IBC 2021 §1011 / §1015.3 / ADA §504 exact inch-to-meter thresholds
const IBC_MAX_RISER_M: f64 = 7.0 * 0.0254; // 0.1778 m (7 in)
const IBC_MIN_RISER_M: f64 = 4.0 * 0.0254; // 0.1016 m (4 in)
const IBC_MIN_TREAD_M: f64 = 11.0 * 0.0254; // 0.2794 m (11 in)
const IBC_MIN_WIDTH_M: f64 = 44.0 * 0.0254; // 1.1176 m (44 in commercial egress)
const IBC_MIN_GUARD_M: f64 = 42.0 * 0.0254; // 1.0668 m (42 in guardrail min, IBC §1015.3)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StairLayout {
    Straight,
    Switchback,
}

impl StairLayout {
    fn parse(raw: Option<&str>) -> Result<Self, (StatusCode, String)> {
        let trimmed = raw.unwrap_or("Switchback").trim();
        let norm: String = trimmed.chars().filter(|c| !matches!(c, '_' | '-' | ' ')).map(|c| c.to_ascii_lowercase()).collect();
        match norm.as_str() {
            "straight" => Ok(Self::Straight),
            "switchback" | "ushaped" | "dogleg" => Ok(Self::Switchback),
            _ => Err((StatusCode::BAD_REQUEST, format!("invalid stair layout '{trimmed}'; expected 'Straight' or 'Switchback'"))),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Straight => "Straight",
            Self::Switchback => "Switchback",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StairDirection {
    PosX,
    NegX,
    PosY,
    NegY,
}

impl StairDirection {
    fn parse(raw: Option<&str>) -> Result<Self, (StatusCode, String)> {
        let trimmed = raw.unwrap_or("PosX").trim();
        let norm: String = trimmed.chars().filter(|c| !matches!(c, '_' | ' ')).map(|c| c.to_ascii_lowercase()).collect();
        match norm.as_str() {
            "posx" | "+x" | "east" => Ok(Self::PosX),
            "negx" | "-x" | "west" => Ok(Self::NegX),
            "posy" | "+y" | "north" => Ok(Self::PosY),
            "negy" | "-y" | "south" => Ok(Self::NegY),
            _ => Err((StatusCode::BAD_REQUEST, format!("invalid stair direction '{trimmed}'; expected 'PosX', 'NegX', 'PosY', or 'NegY'"))),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::PosX => "PosX",
            Self::NegX => "NegX",
            Self::PosY => "PosY",
            Self::NegY => "NegY",
        }
    }

    /// Maps stair-local `(along_m, across_m)` coordinates into world `[x_m, y_m]`.
    fn local_to_world(self, origin: [f64; 2], along: f64, across: f64) -> [f64; 2] {
        match self {
            Self::PosX => [origin[0] + along, origin[1] + across],
            Self::NegX => [origin[0] - along, origin[1] - across],
            Self::PosY => [origin[0] - across, origin[1] + along],
            Self::NegY => [origin[0] + across, origin[1] - along],
        }
    }

    fn local_box_to_world(self, origin: [f64; 2], along: [f64; 2], across: [f64; 2], z: [f64; 2]) -> ([f64; 3], [f64; 3]) {
        let p0 = self.local_to_world(origin, along[0], across[0]);
        let p1 = self.local_to_world(origin, along[1], across[1]);
        ([p0[0].min(p1[0]), p0[1].min(p1[1]), z[0].min(z[1])], [p0[0].max(p1[0]), p0[1].max(p1[1]), z[0].max(z[1])])
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateStairRequest {
    #[serde(default)]
    pub base_level_id: Option<u32>,
    #[serde(default)]
    pub top_level_id: Option<u32>,
    pub origin_m: [f64; 2],
    #[serde(default)]
    pub direction: Option<String>,
    #[serde(default)]
    pub layout: Option<String>,
    #[serde(default)]
    pub story_count: Option<usize>,
    #[serde(default)]
    pub story_height_m: Option<f64>,
    #[serde(default)]
    pub run_width_m: Option<f64>,
    #[serde(default)]
    pub max_riser_m: Option<f64>,
    #[serde(default)]
    pub tread_depth_m: Option<f64>,
    #[serde(default)]
    pub landing_depth_m: Option<f64>,
    #[serde(default)]
    pub include_railings: Option<bool>,
    #[serde(default)]
    pub railing_height_m: Option<f64>,
    #[serde(default)]
    pub railing_thickness_m: Option<f64>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StairScheduleRowDto {
    pub id: u32,
    pub mark: String,
    pub name: String,
    pub level_id: u32,
    pub level_name: String,
    pub layout: String,
    pub direction: String,
    pub origin_m: [f64; 2],
    pub story_count: usize,
    pub story_height_m: f64,
    pub total_rise_m: f64,
    pub total_risers: usize,
    pub actual_riser_m: f64,
    pub tread_depth_m: f64,
    pub blondel_2r_plus_t_m: f64,
    pub run_width_m: f64,
    pub landing_depth_m: f64,
    pub railing_height_m: f64,
    pub code_compliant: bool,
    pub code_warnings: Vec<String>,
    pub active_run_count: usize,
    pub active_landing_count: usize,
    pub active_railing_count: usize,
    pub total_railing_length_m: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioStairResponse {
    pub stair: StairScheduleRowDto,
    pub stair_element_id: u32,
    pub run_ids: Vec<u32>,
    pub landing_ids: Vec<u32>,
    pub railing_ids: Vec<u32>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioStairScheduleResponse {
    pub stairs: Vec<StairScheduleRowDto>,
    pub total_stairs: usize,
    pub compliant_stairs: usize,
    pub total_runs: usize,
    pub total_landings: usize,
    pub total_railings: usize,
    pub total_railing_length_m: f64,
}

fn round4(v: f64) -> f64 {
    let r = (v * 10_000.0).round() / 10_000.0;
    if r == 0.0 { 0.0 } else { r }
}

fn validate_label(field: &str, raw: Option<&str>, default_val: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.unwrap_or(default_val).trim();
    if s.is_empty() || s.chars().count() > MAX_LABEL_LEN || s.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={MAX_LABEL_LEN} printable non-control characters")));
    }
    Ok(s.to_string())
}

fn evaluate_ibc_compliance(
    actual_riser_m: f64,
    tread_depth_m: f64,
    run_width_m: f64,
    include_railings: bool,
    railing_height_m: f64,
) -> (bool, Vec<String>) {
    let mut warnings = Vec::new();
    if actual_riser_m > IBC_MAX_RISER_M + 1e-6 {
        warnings.push(format!("riser height {actual_riser_m:.3} m exceeds IBC §1011.5.2 maximum {IBC_MAX_RISER_M:.3} m"));
    }
    if actual_riser_m < IBC_MIN_RISER_M - 1e-6 {
        warnings.push(format!("riser height {actual_riser_m:.3} m is below IBC §1011.5.2 minimum {IBC_MIN_RISER_M:.3} m"));
    }
    if tread_depth_m < IBC_MIN_TREAD_M - 1e-6 {
        warnings.push(format!("tread depth {tread_depth_m:.3} m is below IBC §1011.5.2 minimum {IBC_MIN_TREAD_M:.3} m"));
    }
    if run_width_m < IBC_MIN_WIDTH_M - 1e-6 {
        warnings.push(format!("run width {run_width_m:.3} m is below IBC §1011.2 commercial egress minimum {IBC_MIN_WIDTH_M:.3} m"));
    }
    if include_railings && railing_height_m < IBC_MIN_GUARD_M - 1e-6 {
        warnings.push(format!("guardrail height {railing_height_m:.3} m is below IBC §1015.3 minimum {IBC_MIN_GUARD_M:.4} m (42 in)"));
    }
    (warnings.is_empty(), warnings)
}

/// Computes true sloped 3D length of an axis-aligned flight guardrail from its bounding box
/// by subtracting `railing_height_m` from vertical `dz` to recover the flight rise.
fn compute_railing_length_m(el: &ElementSpec, railing_height_m: f64) -> f64 {
    let dx = ft_to_m((el.bbox.max[0] - el.bbox.min[0]).max(0.0));
    let dy = ft_to_m((el.bbox.max[1] - el.bbox.min[1]).max(0.0));
    let dz = ft_to_m((el.bbox.max[2] - el.bbox.min[2]).max(0.0));
    let horiz = dx.max(dy);
    let rise_z = (dz - railing_height_m).max(0.0);
    horiz.hypot(rise_z)
}

fn build_stair_schedule_row(rec: &StudioStairRecord, elem_map: &BTreeMap<u32, &ElementSpec>) -> StairScheduleRowDto {
    let active_run_count = rec.run_ids.iter().filter(|id| elem_map.contains_key(id)).count();
    let active_landing_count = rec.landing_ids.iter().filter(|id| elem_map.contains_key(id)).count();
    let mut active_railing_count = 0usize;
    let mut total_railing_length_m = 0.0_f64;
    for rid in &rec.railing_ids {
        if let Some(el) = elem_map.get(rid) {
            active_railing_count += 1;
            total_railing_length_m += compute_railing_length_m(el, rec.railing_height_m);
        }
    }
    StairScheduleRowDto {
        id: rec.id,
        mark: rec.mark.clone(),
        name: rec.name.clone(),
        level_id: rec.level_id,
        level_name: rec.level_name.clone(),
        layout: rec.layout.clone(),
        direction: rec.direction.clone(),
        origin_m: [round4(rec.origin_m[0]), round4(rec.origin_m[1])],
        story_count: rec.story_count,
        story_height_m: round4(rec.story_height_m),
        total_rise_m: round4(rec.total_rise_m),
        total_risers: rec.total_risers,
        actual_riser_m: round4(rec.actual_riser_m),
        tread_depth_m: round4(rec.tread_depth_m),
        blondel_2r_plus_t_m: round4(2.0 * rec.actual_riser_m + rec.tread_depth_m),
        run_width_m: round4(rec.run_width_m),
        landing_depth_m: round4(rec.landing_depth_m),
        railing_height_m: round4(rec.railing_height_m),
        code_compliant: rec.code_compliant,
        code_warnings: rec.code_warnings.clone(),
        active_run_count,
        active_landing_count,
        active_railing_count,
        total_railing_length_m: round4(total_railing_length_m),
    }
}

/// `POST /api/studio/stairs` (`Editor+`) — atomically creates a multi-story parametric stair
/// assembly (`Stair`, `StairRun`, `StairLanding`, and optional `Railing` segments) with IBC/ADA
/// riser/tread compliance check and 1-step Undo/Redo.
pub(crate) async fn create_studio_stair(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateStairRequest>,
) -> Result<(StatusCode, Json<StudioStairResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_stair_inner(&state, &principal.user, req).await?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn create_studio_stair_inner(
    state: &StudioState,
    actor: &str,
    req: CreateStairRequest,
) -> Result<StudioStairResponse, (StatusCode, String)> {
    let layout = StairLayout::parse(req.layout.as_deref())?;
    let direction = StairDirection::parse(req.direction.as_deref())?;
    let run_width_m = req.run_width_m.unwrap_or(DEFAULT_RUN_WIDTH_M);
    let max_riser_m = req.max_riser_m.unwrap_or(DEFAULT_MAX_RISER_M);
    let tread_depth_m = req.tread_depth_m.unwrap_or(DEFAULT_TREAD_DEPTH_M);
    let landing_depth_m = req.landing_depth_m.unwrap_or(run_width_m);
    let include_railings = req.include_railings.unwrap_or(true);
    let railing_height_m = req.railing_height_m.unwrap_or(DEFAULT_RAILING_HEIGHT_M);
    let railing_thickness_m = req.railing_thickness_m.unwrap_or(DEFAULT_RAILING_THICKNESS_M);

    for (field, val) in [
        ("origin_m[0]", req.origin_m[0]),
        ("origin_m[1]", req.origin_m[1]),
        ("run_width_m", run_width_m),
        ("max_riser_m", max_riser_m),
        ("tread_depth_m", tread_depth_m),
        ("landing_depth_m", landing_depth_m),
        ("railing_height_m", railing_height_m),
        ("railing_thickness_m", railing_thickness_m),
    ] {
        if !val.is_finite() {
            return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite")));
        }
    }
    if req.origin_m[0].abs() > MAX_COORD_M || req.origin_m[1].abs() > MAX_COORD_M {
        return Err((StatusCode::BAD_REQUEST, format!("origin_m exceeds +/-{MAX_COORD_M} m studio coordinate bound")));
    }
    if !(0.6..=6.0).contains(&run_width_m) {
        return Err((StatusCode::BAD_REQUEST, "run_width_m must be in [0.6, 6.0] m".to_string()));
    }
    if !(0.10..=0.25).contains(&max_riser_m) {
        return Err((StatusCode::BAD_REQUEST, "max_riser_m must be in [0.10, 0.25] m".to_string()));
    }
    if !(0.20..=0.50).contains(&tread_depth_m) {
        return Err((StatusCode::BAD_REQUEST, "tread_depth_m must be in [0.20, 0.50] m".to_string()));
    }
    if !(0.8..=6.0).contains(&landing_depth_m) {
        return Err((StatusCode::BAD_REQUEST, "landing_depth_m must be in [0.8, 6.0] m".to_string()));
    }
    if !(0.3..=3.0).contains(&railing_height_m) {
        return Err((StatusCode::BAD_REQUEST, "railing_height_m must be in [0.3, 3.0] m".to_string()));
    }
    if !(0.02..=0.30).contains(&railing_thickness_m) {
        return Err((StatusCode::BAD_REQUEST, "railing_thickness_m must be in [0.02, 0.30] m".to_string()));
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    if cat.stairs.len() >= MAX_STUDIO_STAIRS {
        return Err((StatusCode::BAD_REQUEST, format!("stair cap reached (max {MAX_STUDIO_STAIRS})")));
    }

    let base_level = if let Some(lid) = req.base_level_id {
        w.levels.iter().find(|l| l.id == lid).cloned().ok_or_else(|| (StatusCode::NOT_FOUND, format!("base_level_id {lid} not found")))?
    } else {
        w.levels
            .iter()
            .min_by(|a, b| a.elevation_feet.total_cmp(&b.elevation_feet).then_with(|| a.id.cmp(&b.id)))
            .cloned()
            .ok_or_else(|| (StatusCode::BAD_REQUEST, "no levels exist in project; create a level first".to_string()))?
    };

    let base_z_m = ft_to_m(base_level.elevation_feet);
    let (story_count, story_height_m) = if let Some(top_lid) = req.top_level_id {
        if req.story_count.is_some() || req.story_height_m.is_some() {
            return Err((StatusCode::BAD_REQUEST, "top_level_id cannot be combined with story_count or story_height_m".to_string()));
        }
        let top_level = w
            .levels
            .iter()
            .find(|l| l.id == top_lid)
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("top_level_id {top_lid} not found")))?;
        let rise = ft_to_m(top_level.elevation_feet) - base_z_m;
        if !(1.5..=12.0).contains(&rise) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("elevation rise between base_level and top_level ({rise:.2} m) must be in [1.5, 12.0] m"),
            ));
        }
        (1usize, rise)
    } else {
        let sc = req.story_count.unwrap_or(1);
        if sc == 0 || sc > MAX_STAIR_STORIES {
            return Err((StatusCode::BAD_REQUEST, format!("story_count must be in 1..={MAX_STAIR_STORIES}")));
        }
        let sh = req.story_height_m.unwrap_or(DEFAULT_STORY_HEIGHT_M);
        if !sh.is_finite() || !(1.5..=12.0).contains(&sh) {
            return Err((StatusCode::BAD_REQUEST, "story_height_m must be finite and in [1.5, 12.0] m".to_string()));
        }
        (sc, sh)
    };

    let total_rise_m = story_height_m * (story_count as f64);
    let top_z_m = base_z_m + total_rise_m;
    if base_z_m.abs() > MAX_COORD_M || top_z_m.abs() > MAX_COORD_M {
        return Err((StatusCode::BAD_REQUEST, format!("stair vertical bounds [{base_z_m:.2}, {top_z_m:.2}] m exceed +/-{MAX_COORD_M} m")));
    }

    // Compute risers per story: even count for Switchback so both flights match symmetrically.
    let mut risers_per_story = (story_height_m / max_riser_m).ceil() as usize;
    if risers_per_story < 2 {
        risers_per_story = 2;
    }
    if layout == StairLayout::Switchback && !risers_per_story.is_multiple_of(2) {
        risers_per_story += 1;
    }
    let actual_riser_m = story_height_m / (risers_per_story as f64);
    let total_risers = risers_per_story * story_count;
    let (code_compliant, code_warnings) =
        evaluate_ibc_compliance(actual_riser_m, tread_depth_m, run_width_m, include_railings, railing_height_m);

    let next_stair_rec_id = cat
        .stairs
        .keys()
        .next_back()
        .copied()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::CONFLICT, "stair ID space exhausted".to_string()))?;
    let mark = format!("ST-{next_stair_rec_id:03}");
    let default_name = format!("Stair {mark}");
    let name = validate_label("name", req.name.as_deref(), &default_name)?;

    // Allocate collision-free IDs across all writer namespaces.
    let mut next_id = w.max_used_id().max(2000);
    let mut alloc_id = || -> Result<u32, (StatusCode, String)> {
        next_id = next_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;
        Ok(next_id)
    };

    let stair_symbol_id = alloc_id()?;
    let stair_element_id = alloc_id()?;
    let railing_symbol_id = if include_railings { Some(alloc_id()?) } else { None };

    let mut runs = Vec::new();
    let mut landings = Vec::new();
    let mut railing_specs = Vec::new();

    let half_rt = 0.5 * railing_thickness_m;
    let mut add_flight_railings = |a0: f64,
                                   a1: f64,
                                   c0: f64,
                                   c1: f64,
                                   z_start: f64,
                                   z_end: f64,
                                   alloc: &mut dyn FnMut() -> Result<u32, (StatusCode, String)>|
     -> Result<(), (StatusCode, String)> {
        if !include_railings {
            return Ok(());
        }
        for side_c in [c0 + half_rt, c1 - half_rt] {
            let p0 = direction.local_to_world(req.origin_m, a0, side_c);
            let p1 = direction.local_to_world(req.origin_m, a1, side_c);
            let rid = alloc()?;
            let first_railing = railing_specs.is_empty();
            railing_specs.push(RailingSpec {
                id: rid,
                level_id: base_level.id,
                start_m: [p0[0], p0[1], z_start],
                end_m: [p1[0], p1[1], z_end],
                height_m: railing_height_m,
                thickness_m: railing_thickness_m,
                symbol_id: railing_symbol_id,
                type_name: if first_railing { Some("Guardrail - Pipe 1070mm".to_string()) } else { None },
            });
        }
        Ok(())
    };

    match layout {
        StairLayout::Straight => {
            let treads = risers_per_story.saturating_sub(1).max(1);
            let run_len_m = (treads as f64) * tread_depth_m;
            let mut cur_along = 0.0;
            for s_idx in 0..story_count {
                let z0 = base_z_m + (s_idx as f64) * story_height_m;
                let z1 = z0 + story_height_m;
                let (rmin, rmax) =
                    direction.local_box_to_world(req.origin_m, [cur_along, cur_along + run_len_m], [0.0, run_width_m], [z0, z1]);
                runs.push(StairPartSpec { id: alloc_id()?, min_m: rmin, max_m: rmax });
                add_flight_railings(cur_along, cur_along + run_len_m, 0.0, run_width_m, z0, z1, &mut alloc_id)?;
                cur_along += run_len_m;
                if s_idx + 1 < story_count {
                    let (lmin, lmax) = direction.local_box_to_world(
                        req.origin_m,
                        [cur_along, cur_along + landing_depth_m],
                        [0.0, run_width_m],
                        [z1 - LANDING_SLAB_THICKNESS_M, z1],
                    );
                    landings.push(StairPartSpec { id: alloc_id()?, min_m: lmin, max_m: lmax });
                    cur_along += landing_depth_m;
                }
            }
        }
        StairLayout::Switchback => {
            let half_risers = risers_per_story / 2;
            let treads_per_flight = half_risers.saturating_sub(1).max(1);
            let flight_len_m = (treads_per_flight as f64) * tread_depth_m;
            let total_across_m = 2.0 * run_width_m + SWITCHBACK_WELL_GAP_M;
            let second_c0 = run_width_m + SWITCHBACK_WELL_GAP_M;
            let second_c1 = total_across_m;

            for s_idx in 0..story_count {
                let z0 = base_z_m + (s_idx as f64) * story_height_m;
                let z_mid = z0 + 0.5 * story_height_m;
                let z1 = z0 + story_height_m;

                // Flight 1: ascending from along=0 to along=flight_len_m on lane 1 [0..run_width_m]
                let (r1min, r1max) = direction.local_box_to_world(req.origin_m, [0.0, flight_len_m], [0.0, run_width_m], [z0, z_mid]);
                runs.push(StairPartSpec { id: alloc_id()?, min_m: r1min, max_m: r1max });
                add_flight_railings(0.0, flight_len_m, 0.0, run_width_m, z0, z_mid, &mut alloc_id)?;

                // Mid-story switchback landing at z_mid spanning full width
                let (mlmin, mlmax) = direction.local_box_to_world(
                    req.origin_m,
                    [flight_len_m, flight_len_m + landing_depth_m],
                    [0.0, total_across_m],
                    [z_mid - LANDING_SLAB_THICKNESS_M, z_mid],
                );
                landings.push(StairPartSpec { id: alloc_id()?, min_m: mlmin, max_m: mlmax });

                // Flight 2: returning from along=flight_len_m back to along=0 on lane 2 [second_c0..second_c1]
                let (r2min, r2max) = direction.local_box_to_world(req.origin_m, [0.0, flight_len_m], [second_c0, second_c1], [z_mid, z1]);
                runs.push(StairPartSpec { id: alloc_id()?, min_m: r2min, max_m: r2max });
                add_flight_railings(flight_len_m, 0.0, second_c0, second_c1, z_mid, z1, &mut alloc_id)?;

                // Floor transfer landing between stories (for multi-story stacks)
                if s_idx + 1 < story_count {
                    let (flmin, flmax) = direction.local_box_to_world(
                        req.origin_m,
                        [-landing_depth_m, 0.0],
                        [0.0, total_across_m],
                        [z1 - LANDING_SLAB_THICKNESS_M, z1],
                    );
                    landings.push(StairPartSpec { id: alloc_id()?, min_m: flmin, max_m: flmax });
                }
            }
        }
    }

    let run_ids: Vec<u32> = runs.iter().map(|r| r.id).collect();
    let landing_ids: Vec<u32> = landings.iter().map(|l| l.id).collect();
    let railing_ids: Vec<u32> = railing_specs.iter().map(|r| r.id).collect();

    let stair_spec = StairSpec {
        id: stair_element_id,
        level_id: base_level.id,
        runs,
        landings,
        symbol_id: Some(stair_symbol_id),
        type_name: Some(format!("Assembled Stair - {run_width_m:.2}m")),
    };

    // Validate all specs AND generated world bounds (+/-MAX_COORD_M) BEFORE mutating RvtWriter.
    stair_spec.validate_and_boxes().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid stair geometry: {e}")))?;
    for part in stair_spec.runs.iter().chain(stair_spec.landings.iter()) {
        for &c in part.min_m.iter().chain(part.max_m.iter()) {
            if !c.is_finite() || c.abs() > MAX_COORD_M {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("generated stair geometry exceeds +/-{MAX_COORD_M} m studio coordinate bound"),
                ));
            }
        }
    }
    for rspec in &railing_specs {
        rspec.validate_and_box().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid railing geometry: {e}")))?;
        for &c in rspec.start_m.iter().chain(rspec.end_m.iter()) {
            if !c.is_finite() || c.abs() > MAX_COORD_M {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("generated railing geometry exceeds +/-{MAX_COORD_M} m studio coordinate bound"),
                ));
            }
        }
        if (rspec.start_m[2].max(rspec.end_m[2]) + rspec.height_m).abs() > MAX_COORD_M {
            return Err((StatusCode::BAD_REQUEST, format!("generated railing top exceeds +/-{MAX_COORD_M} m studio coordinate bound")));
        }
    }

    let new_element_count = 1usize
        .saturating_add(run_ids.len())
        .saturating_add(landing_ids.len())
        .saturating_add(railing_ids.len())
        .saturating_add(if include_railings { 2 } else { 1 });
    if w.elements.len().saturating_add(new_element_count) > MAX_STUDIO_ELEMENTS {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("creating stair ({new_element_count} elements) would exceed studio cap (max {MAX_STUDIO_ELEMENTS})"),
        ));
    }

    let pre_elem_len = w.elements.len();
    let pre_sym_len = w.symbol_names.len();

    w.add_stair(stair_spec).map_err(|e| (StatusCode::BAD_REQUEST, format!("failed to add stair: {e}")))?;
    for rspec in railing_specs {
        w.add_railing(rspec).map_err(|e| (StatusCode::BAD_REQUEST, format!("failed to add railing: {e}")))?;
    }

    let added_elements: Vec<ElementSpec> = w.elements[pre_elem_len..].to_vec();
    let added_symbol_names = w.symbol_names[pre_sym_len..].to_vec();

    let placed_ids: Vec<(u32, String, String)> = std::iter::once((stair_element_id, mark.clone(), name.clone()))
        .chain(run_ids.iter().enumerate().map(|(i, &id)| (id, format!("{mark}-R{:02}", i + 1), format!("{name} Run {}", i + 1))))
        .chain(landing_ids.iter().enumerate().map(|(i, &id)| (id, format!("{mark}-L{:02}", i + 1), format!("{name} Landing {}", i + 1))))
        .chain(railing_ids.iter().enumerate().map(|(i, &id)| (id, format!("{mark}-RL{:02}", i + 1), format!("{name} Railing {}", i + 1))))
        .collect();

    let mut added_phases = Vec::with_capacity(placed_ids.len());
    let mut added_meta = Vec::with_capacity(placed_ids.len());
    for (eid, emark, ecomment) in placed_ids {
        let ep = ElementPhaseSpec { element_id: eid, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None };
        let meta = StudioElementMetadata {
            type_id: None,
            mark: emark,
            level_name: base_level.name.clone(),
            comments: ecomment,
            unit_cost_override_usd: None,
            yaw_rad: None,
            host_wall_id: None,
        };
        w.element_phases.push(ep);
        cat.element_meta.insert(eid, meta.clone());
        added_phases.push(ep);
        added_meta.push((eid, meta));
    }

    let record = StudioStairRecord {
        id: next_stair_rec_id,
        mark: mark.clone(),
        name: name.clone(),
        level_id: base_level.id,
        level_name: base_level.name.clone(),
        layout: layout.as_str().to_string(),
        direction: direction.as_str().to_string(),
        origin_m: req.origin_m,
        story_count,
        story_height_m,
        total_rise_m,
        total_risers,
        actual_riser_m,
        tread_depth_m,
        run_width_m,
        landing_depth_m,
        railing_height_m,
        code_compliant,
        code_warnings,
        stair_element_id,
        run_ids: run_ids.clone(),
        landing_ids: landing_ids.clone(),
        railing_ids: railing_ids.clone(),
    };
    cat.stairs.insert(record.id, record.clone());

    let elem_map: BTreeMap<u32, &ElementSpec> = w.elements.iter().map(|e| (e.id, e)).collect();
    let row = build_stair_schedule_row(&record, &elem_map);

    hist.push_undo(StudioCommand::StairCreated { record, added_elements, added_symbol_names, added_phases, added_meta });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "stair_created",
        actor,
        Some(stair_element_id),
        Some(format!(
            "{mark} ({} stories, {} runs, {} landings, {} railings, ibc_compliant={})",
            story_count,
            run_ids.len(),
            landing_ids.len(),
            railing_ids.len(),
            code_compliant
        )),
    );

    Ok(StudioStairResponse { stair: row, stair_element_id, run_ids, landing_ids, railing_ids, undo_depth, redo_depth })
}

/// `GET /api/studio/schedules/stairs` (`Viewer+`) — returns live stair & railing schedule takeoff
/// reconciled against active scene elements, including IBC/ADA compliance status.
pub(crate) async fn get_studio_stair_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioStairScheduleResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_stair_schedule_inner(&state)?))
}

pub(crate) fn get_studio_stair_schedule_inner(state: &StudioState) -> Result<StudioStairScheduleResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let elem_map: BTreeMap<u32, &ElementSpec> = w.elements.iter().map(|e| (e.id, e)).collect();
    let mut rows = Vec::with_capacity(cat.stairs.len());
    let mut compliant_stairs = 0usize;
    let mut total_runs = 0usize;
    let mut total_landings = 0usize;
    let mut total_railings = 0usize;
    let mut total_railing_length_m = 0.0_f64;

    for rec in cat.stairs.values() {
        let row = build_stair_schedule_row(rec, &elem_map);
        if row.code_compliant {
            compliant_stairs += 1;
        }
        total_runs += row.active_run_count;
        total_landings += row.active_landing_count;
        total_railings += row.active_railing_count;
        total_railing_length_m += row.total_railing_length_m;
        rows.push(row);
    }

    Ok(StudioStairScheduleResponse {
        total_stairs: rows.len(),
        compliant_stairs,
        stairs: rows,
        total_runs,
        total_landings,
        total_railings,
        total_railing_length_m: round4(total_railing_length_m),
    })
}
