//! NYC DOB NB Construction Document (CD) Engine, Orthographic Elevations/Sections (#10),
//! Multi-Sheet Vector PDF 1.7 + NYC DOB Title Block (#9), NYC BC Ch. 10 Life-Safety &
//! Fire-Rating Symbology (#12), and Zoning Envelope (ZD1) + NYC DEP SCP Takeoff (#13).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::{
    SheetSize, ViewPreset,
    bim::BimModel,
    draw_hlr_custom_section_svg, draw_hlr_section_svg,
    geom::{Aabb3, EdgeKind, HlrConfig, SectionPlane, Vec2, Vec3, VisibilityMode, compute_hlr},
};
use revcraft_rvt_writer::CategoryId;
use serde::{Deserialize, Serialize};

use crate::{StudioState, phase9::build_studio_bim_model, require_studio_role};

const SQM_TO_SQFT: f64 = 10.763_910_416_709_722;
const M_TO_FT: f64 = 3.280_839_895_013_123;

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn pdf_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\\' => out.push_str("\\\\"),
            c if c.is_ascii() && !c.is_control() => out.push(c),
            _ => out.push(' '),
        }
    }
    out
}

fn sanitize_label(raw: &str, max_len: usize, fallback: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(fallback.to_string());
    }
    if trimmed.chars().count() > max_len || trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("text field must be 1..={max_len} non-control characters")));
    }
    Ok(trimmed.to_string())
}

fn round2(v: f64) -> f64 {
    if v.is_finite() { (v * 100.0).round() / 100.0 } else { 0.0 }
}

fn polygon_area_m2(pts: &[Vec2]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        sum += a.x * b.y - b.x * a.y;
    }
    (sum * 0.5).abs()
}

fn polygon_centroid(pts: &[Vec2]) -> Vec2 {
    if pts.is_empty() {
        return Vec2::new(0.0, 0.0);
    }
    let (mut sx, mut sy) = (0.0, 0.0);
    for p in pts {
        sx += p.x;
        sy += p.y;
    }
    let n = pts.len() as f64;
    Vec2::new(sx / n, sy / n)
}

fn wall_point_at(w: &revcraft_engineering::bim::Wall, offset_m: f64) -> Vec2 {
    let dx = w.end.x - w.start.x;
    let dy = w.end.y - w.start.y;
    let len = (dx * dx + dy * dy).sqrt().max(1e-6);
    let t = (offset_m / len).clamp(0.0, 1.0);
    Vec2::new(w.start.x + dx * t, w.start.y + dy * t)
}

fn sorted_levels(model: &BimModel) -> Vec<(String, f64)> {
    let mut lvls: Vec<(String, f64)> = model.levels.values().map(|l| (l.name.clone(), l.elevation_m)).collect();
    lvls.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    if lvls.is_empty() {
        lvls.push(("Level 1".to_string(), 0.0));
    }
    lvls
}

// ============================================================================
// #10: 2D Orthographic Elevations (N/S/E/W) & Arbitrary Vertical Section Cuts
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ElevationQuery {
    pub(crate) direction: Option<String>,
    pub(crate) show_hidden: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SectionQuery {
    pub(crate) axis: Option<String>,
    pub(crate) coord: Option<f64>,
    pub(crate) angle_deg: Option<f64>,
    pub(crate) label: Option<String>,
    pub(crate) show_hidden: Option<bool>,
}

pub(crate) async fn export_studio_elevation_svg(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(query): Query<ElevationQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let dir_raw = query.direction.as_deref().unwrap_or("north").trim().to_ascii_lowercase();
    let preset = match dir_raw.as_str() {
        "north" | "n" => ViewPreset::North,
        "south" | "s" => ViewPreset::South,
        "east" | "e" => ViewPreset::East,
        "west" | "w" => ViewPreset::West,
        _ => {
            return Err((StatusCode::BAD_REQUEST, "direction must be one of north|south|east|west".to_string()));
        }
    };
    let show_hidden = query.show_hidden.unwrap_or(false);
    let model = build_studio_bim_model(&state)?;
    let svg = tokio::task::spawn_blocking(move || draw_hlr_section_svg(&model, preset, show_hidden))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("elevation worker failed: {e}")))?;
    let filename = format!("revcraft-elevation-{dir_raw}.svg");
    Ok((
        [
            (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, format!("inline; filename=\"{filename}\"")),
        ],
        svg,
    )
        .into_response())
}

pub(crate) async fn export_studio_section_svg(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(query): Query<SectionQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let axis = query.axis.as_deref().unwrap_or("y").trim().to_ascii_lowercase();
    if axis != "x" && axis != "y" {
        return Err((StatusCode::BAD_REQUEST, "axis must be 'x' or 'y'".to_string()));
    }
    if let Some(c) = query.coord
        && (!c.is_finite() || c.abs() > 10_000.0)
    {
        return Err((StatusCode::BAD_REQUEST, "coord must be a finite number in [-10000, 10000]".to_string()));
    }
    let angle_deg = query.angle_deg.unwrap_or(0.0);
    if !angle_deg.is_finite() || angle_deg.abs() > 360.0 {
        return Err((StatusCode::BAD_REQUEST, "angle_deg must be a finite number in [-360, 360]".to_string()));
    }
    let label = sanitize_label(query.label.as_deref().unwrap_or("SECTION A-A"), 48, "SECTION A-A")?;
    let show_hidden = query.show_hidden.unwrap_or(false);
    let coord_opt = query.coord;
    let model = build_studio_bim_model(&state)?;

    let svg = tokio::task::spawn_blocking(move || {
        let bbox = model.model_bbox().unwrap_or_else(|| Aabb3::new(Vec3::ZERO, Vec3::new(10.0, 10.0, 3.0)));
        let c = bbox.center();
        let sz = bbox.size();
        let depth = sz.length().max(4.0) * 1.5;
        let rad = angle_deg.to_radians();
        let (base_nx, base_ny) = if axis == "x" { (-1.0, 0.0) } else { (0.0, -1.0) };
        let nx = base_nx * rad.cos() - base_ny * rad.sin();
        let ny = base_nx * rad.sin() + base_ny * rad.cos();
        let origin = if axis == "x" {
            Vec3::new(coord_opt.unwrap_or(c.x), c.y, bbox.min.z)
        } else {
            Vec3::new(c.x, coord_opt.unwrap_or(c.y), bbox.min.z)
        };
        let plane = SectionPlane { name: label, origin, normal: Vec3::new(nx, ny, 0.0), up: Vec3::new(0.0, 0.0, 1.0), cut_depth: depth };
        draw_hlr_custom_section_svg(&model, &plane, true, show_hidden)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("section worker failed: {e}")))?;

    Ok((
        [
            (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, "inline; filename=\"revcraft-section.svg\"".to_string()),
        ],
        svg,
    )
        .into_response())
}

// ============================================================================
// #12: NYC BC Ch. 10 Life-Safety Occupancy, Egress & Fire-Rating Wall Symbology
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LifeSafetyQuery {
    pub(crate) sprinklered: Option<bool>,
    pub(crate) level: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RoomOccupancyOverride {
    pub(crate) room_name: String,
    pub(crate) occupancy_group: String,
    pub(crate) load_factor_sqft_per_occ: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WallFireRatingOverride {
    pub(crate) wall_id: u64,
    pub(crate) rating_hours: u8,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LifeSafetyAnalyzeRequest {
    pub(crate) sprinklered: Option<bool>,
    pub(crate) level: Option<String>,
    #[serde(default)]
    pub(crate) room_overrides: Vec<RoomOccupancyOverride>,
    #[serde(default)]
    pub(crate) wall_fire_ratings: Vec<WallFireRatingOverride>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NycRoomLifeSafetyRow {
    pub room_id: u64,
    pub number: String,
    pub name: String,
    pub level: String,
    pub occupancy_group: String,
    pub area_m2: f64,
    pub area_sqft: f64,
    pub load_factor_sqft_per_occ: f64,
    pub occupant_load: u32,
    pub place_of_assembly: bool,
    pub min_exits_required: u32,
    pub egress_travel_distance_ft: f64,
    pub travel_compliant: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NycLevelLifeSafetySummary {
    pub level: String,
    pub room_count: usize,
    pub total_area_sqft: f64,
    pub total_occupants: u32,
    pub min_exits_required: u32,
    pub max_travel_distance_ft: f64,
    pub place_of_assembly_rooms: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FireRatedWallEntry {
    pub wall_id: u64,
    pub level: String,
    pub rating_hours: u8,
    pub label: String,
    pub start_m: [f64; 2],
    pub end_m: [f64; 2],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NycLifeSafetyReport {
    pub code_basis: String,
    pub travel_distance_method: String,
    pub sprinklered: bool,
    pub travel_distance_limit_ft: f64,
    pub total_occupants: u32,
    pub place_of_assembly_required: bool,
    pub place_of_assembly_rooms: Vec<String>,
    pub max_travel_distance_ft: f64,
    pub travel_distance_compliant: bool,
    pub rooms: Vec<NycRoomLifeSafetyRow>,
    pub levels: Vec<NycLevelLifeSafetySummary>,
    pub rated_walls: Vec<FireRatedWallEntry>,
}

fn infer_nyc_occupancy(room_name: &str) -> (&'static str, f64) {
    let lower = room_name.to_ascii_lowercase();
    if lower.contains("theater") || lower.contains("auditorium") || lower.contains("ballroom") {
        ("A-1", 7.0)
    } else if lower.contains("dining") || lower.contains("banquet") || lower.contains("restaurant") || lower.contains("cafeteria") {
        ("A-2", 15.0)
    } else if lower.contains("assembly")
        || lower.contains("east room")
        || lower.contains("hall")
        || lower.contains("gallery")
        || lower.contains("lobby")
        || lower.contains("rotunda")
    {
        ("A-3", 15.0)
    } else if lower.contains("classroom") || lower.contains("library") || lower.contains("school") {
        ("E", 20.0)
    } else if lower.contains("residence") || lower.contains("bedroom") || lower.contains("apartment") || lower.contains("suite") {
        ("R-2", 200.0)
    } else if lower.contains("storage") || lower.contains("mechanical") || lower.contains("vault") || lower.contains("boiler") {
        ("S-1", 300.0)
    } else if lower.contains("retail") || lower.contains("shop") || lower.contains("mercantile") {
        ("M", 60.0)
    } else {
        ("B", 150.0)
    }
}

fn default_load_factor(group: &str) -> f64 {
    match group.trim().to_ascii_uppercase().as_str() {
        "A-1" => 7.0,
        "A-2" | "A-3" => 15.0,
        "E" => 20.0,
        "M" => 60.0,
        "F-1" | "F-2" => 100.0,
        "I-2" => 120.0,
        "B" => 150.0,
        "R-2" | "R-3" => 200.0,
        "S-1" | "S-2" => 300.0,
        _ => 150.0,
    }
}

fn detect_fire_rating_hours(text: &str) -> Option<u8> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("3-hr") || lower.contains("3 hr") || lower.contains("3hr") || lower.contains("3-hour") {
        Some(3)
    } else if lower.contains("2-hr")
        || lower.contains("2 hr")
        || lower.contains("2hr")
        || lower.contains("2-hour")
        || lower.contains("stair core")
        || lower.contains("elevator shaft")
        || lower.contains("fire wall")
    {
        Some(2)
    } else if lower.contains("1-hr")
        || lower.contains("1 hr")
        || lower.contains("1hr")
        || lower.contains("1-hour")
        || lower.contains("fire rated")
        || lower.contains("corridor partition")
    {
        Some(1)
    } else {
        None
    }
}

pub(crate) fn compute_nyc_life_safety(
    state: &StudioState,
    model: &BimModel,
    req: &LifeSafetyAnalyzeRequest,
) -> Result<NycLifeSafetyReport, (StatusCode, String)> {
    let sprinklered = req.sprinklered.unwrap_or(true);
    let travel_limit_ft = if sprinklered { 250.0 } else { 200.0 };

    // Collect wall comments/marks from Studio catalog to detect fire ratings
    let wall_notes: BTreeMap<u64, String> = {
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let mut map = BTreeMap::new();
        let trf_mat: BTreeMap<u32, &str> =
            w.element_transforms.iter().filter(|t| !t.material_name.is_empty()).map(|t| (t.element_id, t.material_name.as_str())).collect();
        for el in &w.elements {
            if el.category == CategoryId::Wall {
                let mut combined = String::new();
                if let Some(m) = cat.element_meta.get(&el.id) {
                    combined.push_str(&m.comments);
                    combined.push(' ');
                    combined.push_str(&m.mark);
                }
                if let Some(mat) = trf_mat.get(&el.id) {
                    combined.push(' ');
                    combined.push_str(mat);
                }
                map.insert(u64::from(el.id), combined);
            }
        }
        map
    };

    let override_wall_ratings: BTreeMap<u64, u8> =
        req.wall_fire_ratings.iter().filter(|r| (1..=4).contains(&r.rating_hours)).map(|r| (r.wall_id, r.rating_hours)).collect();

    let mut rated_walls = Vec::new();
    for wall in model.walls.values() {
        let hrs = override_wall_ratings
            .get(&wall.id)
            .copied()
            .or_else(|| wall_notes.get(&wall.id).and_then(|txt| detect_fire_rating_hours(txt)))
            .or_else(|| detect_fire_rating_hours(&wall.assembly_type))
            .or_else(|| detect_fire_rating_hours(&wall.name));
        if let Some(h) = hrs {
            rated_walls.push(FireRatedWallEntry {
                wall_id: wall.id,
                level: wall.level.clone(),
                rating_hours: h,
                label: format!("{h}-HR FIRE BARRIER"),
                start_m: [round2(wall.start.x), round2(wall.start.y)],
                end_m: [round2(wall.end.x), round2(wall.end.y)],
            });
        }
    }

    // Collect exit target points per level (Doors + Stairs)
    let mut exits_by_level: BTreeMap<String, Vec<Vec2>> = BTreeMap::new();
    for door in model.doors.values() {
        if let Some(w) = model.walls.get(&door.host_wall) {
            let p = wall_point_at(w, door.offset_along_wall_m);
            exits_by_level.entry(w.level.clone()).or_default().push(p);
        }
    }
    for st in model.stairs.values() {
        exits_by_level.entry(st.base_level.clone()).or_default().push(st.start);
        exits_by_level.entry(st.top_level.clone()).or_default().push(st.end);
    }

    let mut rooms_out = Vec::new();
    let mut pa_rooms = Vec::new();
    let mut by_level: BTreeMap<String, NycLevelLifeSafetySummary> = BTreeMap::new();
    let mut max_travel_ft = 0.0_f64;

    for room in model.rooms.values() {
        if let Some(ref lf) = req.level
            && !lf.trim().is_empty()
            && room.level != lf.trim()
        {
            continue;
        }
        let area_m2 = polygon_area_m2(&room.boundary).max(1.0);
        let area_sqft = area_m2 * SQM_TO_SQFT;
        let (occ_group, load_factor) = if let Some(ov) = req
            .room_overrides
            .iter()
            .find(|o| o.room_name.eq_ignore_ascii_case(&room.name) || o.room_name.eq_ignore_ascii_case(&room.number))
        {
            let lf = ov
                .load_factor_sqft_per_occ
                .filter(|v| v.is_finite() && *v > 0.5)
                .unwrap_or_else(|| default_load_factor(&ov.occupancy_group));
            (ov.occupancy_group.trim().to_ascii_uppercase(), lf)
        } else {
            let (g, lf) = infer_nyc_occupancy(&room.name);
            (g.to_string(), lf)
        };

        let occ = (area_sqft / load_factor).ceil().max(1.0) as u32;
        let is_pa = occ >= 75;
        if is_pa {
            pa_rooms.push(format!("{} ({})", room.name, occ));
        }
        let min_exits = if occ > 500 {
            3
        } else if occ >= 50 {
            2
        } else {
            1
        };

        // Egress travel distance: max distance from room's farthest boundary corner to nearest exit on same level
        let center = polygon_centroid(&room.boundary);
        let exit_pts = exits_by_level.get(&room.level);
        let travel_m = if let Some(exits) = exit_pts
            && !exits.is_empty()
        {
            let mut farthest_min = 0.0_f64;
            for pt in room.boundary.iter().chain(std::iter::once(&center)) {
                let nearest = exits.iter().map(|e| ((pt.x - e.x).powi(2) + (pt.y - e.y).powi(2)).sqrt()).fold(f64::INFINITY, f64::min);
                if nearest.is_finite() {
                    farthest_min = farthest_min.max(nearest);
                }
            }
            farthest_min
        } else {
            // Conservative diagonal if no exit door/stair modeled on level yet
            let mut max_d = 0.0_f64;
            for pt in &room.boundary {
                let d = ((pt.x - center.x).powi(2) + (pt.y - center.y).powi(2)).sqrt() * 2.0;
                max_d = max_d.max(d);
            }
            max_d
        };
        let travel_ft = round2(travel_m * M_TO_FT);
        max_travel_ft = max_travel_ft.max(travel_ft);

        let entry = by_level.entry(room.level.clone()).or_insert_with(|| NycLevelLifeSafetySummary {
            level: room.level.clone(),
            room_count: 0,
            total_area_sqft: 0.0,
            total_occupants: 0,
            min_exits_required: 1,
            max_travel_distance_ft: 0.0,
            place_of_assembly_rooms: 0,
        });
        entry.room_count += 1;
        entry.total_area_sqft = round2(entry.total_area_sqft + area_sqft);
        entry.total_occupants = entry.total_occupants.saturating_add(occ);
        entry.max_travel_distance_ft = entry.max_travel_distance_ft.max(travel_ft);
        if is_pa {
            entry.place_of_assembly_rooms += 1;
        }
        entry.min_exits_required = if entry.total_occupants > 500 {
            3
        } else if entry.total_occupants >= 50 {
            2
        } else {
            1
        };

        rooms_out.push(NycRoomLifeSafetyRow {
            room_id: room.id,
            number: room.number.clone(),
            name: room.name.clone(),
            level: room.level.clone(),
            occupancy_group: occ_group,
            area_m2: round2(area_m2),
            area_sqft: round2(area_sqft),
            load_factor_sqft_per_occ: load_factor,
            occupant_load: occ,
            place_of_assembly: is_pa,
            min_exits_required: min_exits,
            egress_travel_distance_ft: travel_ft,
            travel_compliant: travel_ft <= travel_limit_ft,
        });
    }

    let total_occupants: u32 = rooms_out.iter().map(|r| r.occupant_load).sum();
    let levels_out: Vec<NycLevelLifeSafetySummary> = by_level.into_values().collect();

    let travel_distance_method = if model.walls.is_empty() {
        "straight_line_euclidean_to_nearest_same_level_exit".to_string()
    } else {
        "straight_line_euclidean_to_nearest_same_level_exit (verify path-of-travel around interior partitions per NYC BC §1017)".to_string()
    };

    Ok(NycLifeSafetyReport {
        code_basis: "NYC Building Code 2022 Ch. 10 (Table 1004.5 / Table 1017.2 / PA >= 75)".to_string(),
        travel_distance_method,
        sprinklered,
        travel_distance_limit_ft: travel_limit_ft,
        total_occupants,
        place_of_assembly_required: !pa_rooms.is_empty(),
        place_of_assembly_rooms: pa_rooms,
        max_travel_distance_ft: round2(max_travel_ft),
        travel_distance_compliant: max_travel_ft <= travel_limit_ft,
        rooms: rooms_out,
        levels: levels_out,
        rated_walls,
    })
}

pub(crate) async fn get_nyc_life_safety(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(query): Query<LifeSafetyQuery>,
) -> Result<Json<NycLifeSafetyReport>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let model = build_studio_bim_model(&state)?;
    let req = LifeSafetyAnalyzeRequest {
        sprinklered: query.sprinklered,
        level: query.level,
        room_overrides: Vec::new(),
        wall_fire_ratings: Vec::new(),
    };
    Ok(Json(compute_nyc_life_safety(&state, &model, &req)?))
}

pub(crate) async fn post_nyc_life_safety(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<LifeSafetyAnalyzeRequest>,
) -> Result<Json<NycLifeSafetyReport>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let model = build_studio_bim_model(&state)?;
    Ok(Json(compute_nyc_life_safety(&state, &model, &req)?))
}

pub(crate) async fn export_nyc_life_safety_svg(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(query): Query<LifeSafetyQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let model = build_studio_bim_model(&state)?;
    let active_level = query
        .level
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| sorted_levels(&model).into_iter().next().map(|(name, _)| name).unwrap_or_default());
    let req = LifeSafetyAnalyzeRequest {
        sprinklered: query.sprinklered,
        level: Some(active_level.clone()),
        room_overrides: Vec::new(),
        wall_fire_ratings: Vec::new(),
    };
    let report = compute_nyc_life_safety(&state, &model, &req)?;
    let out = render_nyc_life_safety_svg(&model, &report, &active_level);
    Ok((
        [
            (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, "inline; filename=\"revcraft-life-safety.svg\"".to_string()),
        ],
        out,
    )
        .into_response())
}

fn render_nyc_life_safety_svg(model: &BimModel, report: &NycLifeSafetyReport, active_level: &str) -> String {
    let width_px = 1200.0_f64;
    let height_px = 820.0_f64;
    let pad = 80.0_f64;
    let tb_h = 70.0_f64;

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for w in model.walls.values().filter(|w| w.level == active_level) {
        min_x = min_x.min(w.start.x).min(w.end.x);
        min_y = min_y.min(w.start.y).min(w.end.y);
        max_x = max_x.max(w.start.x).max(w.end.x);
        max_y = max_y.max(w.start.y).max(w.end.y);
    }
    if !min_x.is_finite() {
        min_x = 0.0;
        min_y = 0.0;
        max_x = 20.0;
        max_y = 14.0;
    }
    let span_x = (max_x - min_x).max(1.0);
    let span_y = (max_y - min_y).max(1.0);
    let vp_w = width_px - 2.0 * pad;
    let vp_h = height_px - 2.0 * pad - tb_h;
    let scale = (vp_w / span_x).min(vp_h / span_y);
    let ox = pad + (vp_w - span_x * scale) * 0.5 - min_x * scale;
    let oy = (height_px - pad - tb_h) - (vp_h - span_y * scale) * 0.5 + min_y * scale;
    let sx = |x: f64| ox + x * scale;
    let sy = |y: f64| oy - y * scale;

    let rated_map: BTreeMap<u64, u8> = report.rated_walls.iter().map(|rw| (rw.wall_id, rw.rating_hours)).collect();

    let mut out = String::with_capacity(8192);
    let _ = writeln!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width_px} {height_px}\" width=\"{width_px}\" height=\"{height_px}\" data-plan-kind=\"life-safety\">"
    );
    let _ = writeln!(
        out,
        "<rect width=\"100%\" height=\"100%\" fill=\"#FAF9F6\"/><rect x=\"16\" y=\"16\" width=\"{}\" height=\"{}\" fill=\"none\" stroke=\"#1E242B\" stroke-width=\"2\"/>",
        width_px - 32.0,
        height_px - 32.0
    );

    // Room fills & occupancy tags
    let room_rows: BTreeMap<u64, &NycRoomLifeSafetyRow> = report.rooms.iter().map(|r| (r.room_id, r)).collect();
    let exit_pt = model
        .doors
        .values()
        .find_map(|d| model.walls.get(&d.host_wall).filter(|w| w.level == active_level).map(|w| wall_point_at(w, d.offset_along_wall_m)))
        .unwrap_or_else(|| Vec2::new((min_x + max_x) * 0.5, min_y));

    for room in model.rooms.values().filter(|r| r.level == active_level) {
        if room.boundary.len() >= 3 {
            let pts: Vec<String> = room.boundary.iter().map(|p| format!("{:.1},{:.1}", sx(p.x), sy(p.y))).collect();
            let is_pa = room_rows.get(&room.id).map(|r| r.place_of_assembly).unwrap_or(false);
            let fill = if is_pa { "#FEE2E2" } else { "#EFF6FF" };
            let _ = writeln!(out, "<polygon points=\"{}\" fill=\"{fill}\" stroke=\"none\" opacity=\"0.65\"/>", pts.join(" "));
        }
        let c = polygon_centroid(&room.boundary);
        if let Some(row) = room_rows.get(&room.id) {
            let pa_tag = if row.place_of_assembly { " | PA" } else { "" };
            let _ = writeln!(
                out,
                "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\" font-family=\"monospace\" font-size=\"11\" font-weight=\"bold\" fill=\"#0F172A\">{} ({})</text>",
                sx(c.x),
                sy(c.y) - 6.0,
                escape_xml(&row.name),
                escape_xml(&row.occupancy_group)
            );
            let _ = writeln!(
                out,
                "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\" font-family=\"monospace\" font-size=\"10\" fill=\"#B91C1C\">OCC: {} | {:.0} ft{}</text>",
                sx(c.x),
                sy(c.y) + 10.0,
                row.occupant_load,
                row.egress_travel_distance_ft,
                pa_tag
            );
            let path_col = if row.travel_compliant { "#15803D" } else { "#DC2626" };
            let _ = writeln!(
                out,
                "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"{path_col}\" stroke-width=\"2\" stroke-dasharray=\"6,4\" data-egress-path=\"true\"/>",
                sx(c.x),
                sy(c.y),
                sx(exit_pt.x),
                sy(exit_pt.y)
            );
        }
    }

    // Walls + Fire-Rating Wall Symbology (1-hr / 2-hr / 3-hr)
    for w in model.walls.values().filter(|w| w.level == active_level) {
        let (x1, y1, x2, y2) = (sx(w.start.x), sy(w.start.y), sx(w.end.x), sy(w.end.y));
        if let Some(&hrs) = rated_map.get(&w.id) {
            let (col, dash) = match hrs {
                1 => ("#D97706", "10,4"),
                2 => ("#DC2626", "14,4,3,4"),
                _ => ("#7C2D12", "16,3,3,3,3,3"),
            };
            let _ = writeln!(
                out,
                "<line x1=\"{x1:.1}\" y1=\"{y1:.1}\" x2=\"{x2:.1}\" y2=\"{y2:.1}\" stroke=\"{col}\" stroke-width=\"5\" stroke-dasharray=\"{dash}\" data-fire-rating=\"{hrs}-hr\"/>"
            );
            let mx = 0.5 * (x1 + x2);
            let my = 0.5 * (y1 + y2);
            let _ = writeln!(
                out,
                "<polygon points=\"{:.1},{:.1} {:.1},{:.1} {:.1},{:.1} {:.1},{:.1}\" fill=\"{col}\" stroke=\"#FFFFFF\" stroke-width=\"1\"/>",
                mx,
                my - 7.0,
                mx + 7.0,
                my,
                mx,
                my + 7.0,
                mx - 7.0,
                my
            );
            let _ = writeln!(
                out,
                "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"monospace\" font-size=\"10\" font-weight=\"bold\" fill=\"{col}\">{hrs}-HR</text>",
                mx + 10.0,
                my + 4.0
            );
        } else {
            let _ =
                writeln!(out, "<line x1=\"{x1:.1}\" y1=\"{y1:.1}\" x2=\"{x2:.1}\" y2=\"{y2:.1}\" stroke=\"#1E293B\" stroke-width=\"3\"/>");
        }
    }

    // Legend & Titleblock
    let tb_y = height_px - tb_h - 16.0;
    let _ = writeln!(
        out,
        "<rect x=\"16\" y=\"{tb_y}\" width=\"{}\" height=\"{tb_h}\" fill=\"#F0EFEA\" stroke=\"#1E242B\" stroke-width=\"1.5\"/>",
        width_px - 32.0
    );
    let _ = writeln!(
        out,
        "<text x=\"32\" y=\"{}\" font-family=\"monospace\" font-size=\"15\" font-weight=\"bold\" fill=\"#1E242B\">{} — LIFE SAFETY PLAN ({})</text>",
        tb_y + 24.0,
        escape_xml(&model.project_name),
        escape_xml(active_level)
    );
    let _ = writeln!(
        out,
        "<text x=\"32\" y=\"{}\" font-family=\"monospace\" font-size=\"11\" fill=\"#4A5568\">TOTAL OCC: {} | PA REQUIRED: {} | MAX TRAVEL: {:.1} ft / {:.0} ft ({}) | RATED WALLS: {}</text>",
        tb_y + 48.0,
        report.total_occupants,
        if report.place_of_assembly_required { "YES" } else { "NO" },
        report.max_travel_distance_ft,
        report.travel_distance_limit_ft,
        if report.sprinklered { "SPRINKLERED" } else { "UNSPRINKLERED" },
        report.rated_walls.len()
    );
    let _ = writeln!(out, "</svg>");
    out
}

// ============================================================================
// #13: Zoning Envelope (ZD1) Prism & NYC DEP SCP Impervious Surface Takeoff
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ZoningZd1Request {
    pub(crate) zoning_district: Option<String>,
    pub(crate) lot_width_m: Option<f64>,
    pub(crate) lot_depth_m: Option<f64>,
    pub(crate) front_yard_m: Option<f64>,
    pub(crate) rear_yard_m: Option<f64>,
    pub(crate) side_yard_m: Option<f64>,
    pub(crate) max_far: Option<f64>,
    pub(crate) max_lot_coverage_pct: Option<f64>,
    pub(crate) base_height_m: Option<f64>,
    pub(crate) sky_exposure_slope: Option<f64>,
    pub(crate) paved_area_m2: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DepScpImperviousTakeoff {
    pub roof_impervious_m2: f64,
    pub paved_impervious_m2: f64,
    pub total_impervious_m2: f64,
    pub pervious_area_m2: f64,
    pub impervious_pct: f64,
    pub weighted_runoff_c: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZoningZd1Report {
    pub zoning_district: String,
    pub lot_width_m: f64,
    pub lot_depth_m: f64,
    pub lot_area_m2: f64,
    pub lot_area_sqft: f64,
    pub front_yard_m: f64,
    pub rear_yard_m: f64,
    pub side_yard_m: f64,
    pub building_footprint_m2: f64,
    pub zfa_source: String,
    pub zoning_floor_area_m2: f64,
    pub zoning_floor_area_sqft: f64,
    pub proposed_far: f64,
    pub max_far: f64,
    pub far_compliant: bool,
    pub lot_coverage_pct: f64,
    pub max_lot_coverage_pct: f64,
    pub lot_coverage_compliant: bool,
    pub max_building_height_m: f64,
    pub base_height_m: f64,
    pub sky_exposure_slope: f64,
    pub zoning_envelope_compliant: bool,
    pub dep_scp_takeoff: DepScpImperviousTakeoff,
}

pub(crate) fn compute_zoning_zd1(model: &BimModel, req: &ZoningZd1Request) -> Result<ZoningZd1Report, (StatusCode, String)> {
    let bbox = model.model_bbox().unwrap_or_else(|| Aabb3::new(Vec3::ZERO, Vec3::new(20.0, 14.0, 8.0)));
    let bldg_w = (bbox.max.x - bbox.min.x).max(1.0);
    let bldg_d = (bbox.max.y - bbox.min.y).max(1.0);
    let bldg_h = (bbox.max.z - bbox.min.z).max(1.0);

    let lot_w = req.lot_width_m.unwrap_or(bldg_w + 16.0);
    let lot_d = req.lot_depth_m.unwrap_or(bldg_d + 16.0);
    let front_y = req.front_yard_m.unwrap_or(4.572);
    let rear_y = req.rear_yard_m.unwrap_or(9.144);
    let side_y = req.side_yard_m.unwrap_or(2.438);
    let max_far = req.max_far.unwrap_or(10.0);
    let max_cov = req.max_lot_coverage_pct.unwrap_or(70.0);
    let base_h = req.base_height_m.unwrap_or(25.908);
    let slope = req.sky_exposure_slope.unwrap_or(2.7);

    if ![lot_w, lot_d, front_y, rear_y, side_y, max_far, max_cov, base_h, slope].iter().all(|v| v.is_finite())
        || !(1.0..=10_000.0).contains(&lot_w)
        || !(1.0..=10_000.0).contains(&lot_d)
        || !(0.0..=1_000.0).contains(&front_y)
        || !(0.0..=1_000.0).contains(&rear_y)
        || !(0.0..=1_000.0).contains(&side_y)
        || !(0.05..=100.0).contains(&max_far)
        || !(1.0..=100.0).contains(&max_cov)
        || !(1.0..=1_000.0).contains(&base_h)
        || !(0.1..=50.0).contains(&slope)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "zoning dimensions and limits must be positive finite numbers within valid bounds".to_string(),
        ));
    }

    let district = sanitize_label(req.zoning_district.as_deref().unwrap_or("R10 / C5-2"), 32, "R10 / C5-2")?;
    let lot_area_m2 = lot_w * lot_d;

    let room_area_sum: f64 = model.rooms.values().map(|r| polygon_area_m2(&r.boundary)).sum();
    let floor_area_sum: f64 = model.floors.values().map(|f| polygon_area_m2(&f.boundary)).sum();
    let (zfa_m2, zfa_source) = if room_area_sum > 1.0 {
        (room_area_sum, "rooms")
    } else if floor_area_sum > 1.0 {
        (floor_area_sum, "floors")
    } else {
        (bldg_w * bldg_d * (model.levels.len().max(1) as f64), "bbox_fallback")
    };

    let roof_footprint =
        model.roofs.values().map(|r| polygon_area_m2(&r.boundary)).fold(0.0_f64, f64::max).max(bldg_w * bldg_d).min(lot_area_m2);

    let proposed_far = zfa_m2 / lot_area_m2;
    let lot_cov_pct = (roof_footprint / lot_area_m2) * 100.0;

    let paved_m2 = req
        .paved_area_m2
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(((lot_area_m2 - roof_footprint).max(0.0) * 0.15).min(lot_area_m2 - roof_footprint));
    let total_imp = (roof_footprint + paved_m2).min(lot_area_m2);
    let pervious_m2 = (lot_area_m2 - total_imp).max(0.0);
    let imp_pct = (total_imp / lot_area_m2) * 100.0;
    let weighted_c = (roof_footprint * 0.95 + paved_m2 * 0.90 + pervious_m2 * 0.25) / lot_area_m2;

    let sky_limit_h = base_h + front_y.max(0.0) * slope;

    Ok(ZoningZd1Report {
        zoning_district: district,
        lot_width_m: round2(lot_w),
        lot_depth_m: round2(lot_d),
        lot_area_m2: round2(lot_area_m2),
        lot_area_sqft: round2(lot_area_m2 * SQM_TO_SQFT),
        front_yard_m: round2(front_y),
        rear_yard_m: round2(rear_y),
        side_yard_m: round2(side_y),
        building_footprint_m2: round2(roof_footprint),
        zfa_source: zfa_source.to_string(),
        zoning_floor_area_m2: round2(zfa_m2),
        zoning_floor_area_sqft: round2(zfa_m2 * SQM_TO_SQFT),
        proposed_far: round2(proposed_far),
        max_far: round2(max_far),
        far_compliant: proposed_far <= max_far + 1e-6,
        lot_coverage_pct: round2(lot_cov_pct),
        max_lot_coverage_pct: round2(max_cov),
        lot_coverage_compliant: lot_cov_pct <= max_cov + 1e-6,
        max_building_height_m: round2(bldg_h),
        base_height_m: round2(base_h),
        sky_exposure_slope: round2(slope),
        zoning_envelope_compliant: bldg_h <= sky_limit_h + 1e-6,
        dep_scp_takeoff: DepScpImperviousTakeoff {
            roof_impervious_m2: round2(roof_footprint),
            paved_impervious_m2: round2(paved_m2),
            total_impervious_m2: round2(total_imp),
            pervious_area_m2: round2(pervious_m2),
            impervious_pct: round2(imp_pct),
            weighted_runoff_c: round2(weighted_c),
        },
    })
}

pub(crate) async fn get_zoning_zd1(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(req): Query<ZoningZd1Request>,
) -> Result<Json<ZoningZd1Report>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let model = build_studio_bim_model(&state)?;
    Ok(Json(compute_zoning_zd1(&model, &req)?))
}

pub(crate) async fn post_zoning_zd1(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<ZoningZd1Request>,
) -> Result<Json<ZoningZd1Report>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let model = build_studio_bim_model(&state)?;
    Ok(Json(compute_zoning_zd1(&model, &req)?))
}

pub(crate) async fn export_zoning_zd1_svg(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(req): Query<ZoningZd1Request>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let model = build_studio_bim_model(&state)?;
    let rep = compute_zoning_zd1(&model, &req)?;
    let out = render_zoning_zd1_svg(&model, &rep);
    Ok((
        [
            (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, "inline; filename=\"revcraft-zd1-zoning.svg\"".to_string()),
        ],
        out,
    )
        .into_response())
}

fn render_zoning_zd1_svg(model: &BimModel, rep: &ZoningZd1Report) -> String {
    let width_px = 1200.0_f64;
    let height_px = 820.0_f64;
    let bbox = model.model_bbox().unwrap_or_else(|| Aabb3::new(Vec3::ZERO, Vec3::new(20.0, 14.0, 8.0)));
    let bw = (bbox.max.x - bbox.min.x).max(1.0);
    let bd = (bbox.max.y - bbox.min.y).max(1.0);
    let bh = (bbox.max.z - bbox.min.z).max(1.0);

    // Isometric axonometric projection (30 deg)
    let span = rep.lot_width_m.max(rep.lot_depth_m).max(rep.base_height_m).max(10.0);
    let s = 340.0 / span;
    let cx = 480.0;
    let cy = 560.0;
    let cos30 = 0.866_025_403_78;
    let sin30 = 0.5;
    let iso = |x: f64, y: f64, z: f64| -> (f64, f64) { (cx + (x - y) * cos30 * s, cy + (x + y) * sin30 * s - z * s) };
    let poly_str = |pts: &[(f64, f64)]| -> String { pts.iter().map(|(x, y)| format!("{x:.1},{y:.1}")).collect::<Vec<_>>().join(" ") };

    let lw = rep.lot_width_m;
    let ld = rep.lot_depth_m;
    let eh = rep.base_height_m.min(bh * 1.8).max(bh + 3.0);

    let lot_pts = [iso(0.0, 0.0, 0.0), iso(lw, 0.0, 0.0), iso(lw, ld, 0.0), iso(0.0, ld, 0.0)];
    let env_base = [
        iso(rep.side_yard_m, rep.front_yard_m, 0.0),
        iso((lw - rep.side_yard_m).max(rep.side_yard_m + 1.0), rep.front_yard_m, 0.0),
        iso((lw - rep.side_yard_m).max(rep.side_yard_m + 1.0), (ld - rep.rear_yard_m).max(rep.front_yard_m + 1.0), 0.0),
        iso(rep.side_yard_m, (ld - rep.rear_yard_m).max(rep.front_yard_m + 1.0), 0.0),
    ];
    let env_top = [
        iso(rep.side_yard_m, rep.front_yard_m, eh),
        iso((lw - rep.side_yard_m).max(rep.side_yard_m + 1.0), rep.front_yard_m, eh),
        iso((lw - rep.side_yard_m).max(rep.side_yard_m + 1.0), (ld - rep.rear_yard_m).max(rep.front_yard_m + 1.0), eh),
        iso(rep.side_yard_m, (ld - rep.rear_yard_m).max(rep.front_yard_m + 1.0), eh),
    ];

    let bx0 = (lw - bw) * 0.5;
    let by0 = (ld - bd) * 0.5;
    let bx1 = bx0 + bw;
    let by1 = by0 + bd;
    let b_top = [iso(bx0, by0, bh), iso(bx1, by0, bh), iso(bx1, by1, bh), iso(bx0, by1, bh)];
    let b_front = [iso(bx0, by1, 0.0), iso(bx1, by1, 0.0), iso(bx1, by1, bh), iso(bx0, by1, bh)];
    let b_right = [iso(bx1, by0, 0.0), iso(bx1, by1, 0.0), iso(bx1, by1, bh), iso(bx1, by0, bh)];

    let mut out = String::with_capacity(6144);
    let _ = writeln!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width_px} {height_px}\" width=\"{width_px}\" height=\"{height_px}\" data-diagram=\"zd1-axonometric\">"
    );
    let _ = writeln!(
        out,
        "<rect width=\"100%\" height=\"100%\" fill=\"#FAF9F6\"/><rect x=\"16\" y=\"16\" width=\"{}\" height=\"{}\" fill=\"none\" stroke=\"#1E242B\" stroke-width=\"2\"/>",
        width_px - 32.0,
        height_px - 32.0
    );

    // 1. Site / Lot parcel
    let _ = writeln!(
        out,
        "<polygon points=\"{}\" fill=\"#DCFCE7\" stroke=\"#166534\" stroke-width=\"2\" stroke-dasharray=\"8,4\"/>",
        poly_str(&lot_pts)
    );
    // 2. Zoning Envelope Prism (ZD1)
    let _ = writeln!(
        out,
        "<polygon points=\"{}\" fill=\"#DBEAFE\" fill-opacity=\"0.35\" stroke=\"#1D4ED8\" stroke-width=\"1.5\" stroke-dasharray=\"6,3\"/>",
        poly_str(&env_base)
    );
    let _ = writeln!(
        out,
        "<polygon points=\"{}\" fill=\"#93C5FD\" fill-opacity=\"0.28\" stroke=\"#1D4ED8\" stroke-width=\"1.5\" stroke-dasharray=\"6,3\"/>",
        poly_str(&env_top)
    );
    for i in 0..4 {
        let _ = writeln!(
            out,
            "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#1D4ED8\" stroke-width=\"1.2\" stroke-dasharray=\"5,3\"/>",
            env_base[i].0, env_base[i].1, env_top[i].0, env_top[i].1
        );
    }
    // 3. Committed Building Massing
    let _ = writeln!(out, "<polygon points=\"{}\" fill=\"#94A3B8\" stroke=\"#0F172A\" stroke-width=\"1.8\"/>", poly_str(&b_front));
    let _ = writeln!(out, "<polygon points=\"{}\" fill=\"#CBD5E1\" stroke=\"#0F172A\" stroke-width=\"1.8\"/>", poly_str(&b_right));
    let _ = writeln!(out, "<polygon points=\"{}\" fill=\"#E2E8F0\" stroke=\"#0F172A\" stroke-width=\"1.8\"/>", poly_str(&b_top));

    // 4. Right-hand Zoning & NYC DEP SCP Data Table
    let _ =
        writeln!(out, "<rect x=\"840\" y=\"40\" width=\"330\" height=\"660\" fill=\"#FFFFFF\" stroke=\"#1E242B\" stroke-width=\"1.5\"/>");
    let rows = [
        ("NYC DOB ZD1 ZONING DIAGRAM", true),
        (&format!("DISTRICT: {}", rep.zoning_district), false),
        (&format!("LOT AREA: {:.1} m2 ({:.0} sf)", rep.lot_area_m2, rep.lot_area_sqft), false),
        (&format!("ZFA: {:.1} m2 ({:.0} sf)", rep.zoning_floor_area_m2, rep.zoning_floor_area_sqft), false),
        (&format!("FAR: {:.2} / {:.2} ({})", rep.proposed_far, rep.max_far, if rep.far_compliant { "PASS" } else { "FAIL" }), false),
        (
            &format!(
                "LOT COV: {:.1}% / {:.0}% ({})",
                rep.lot_coverage_pct,
                rep.max_lot_coverage_pct,
                if rep.lot_coverage_compliant { "PASS" } else { "FAIL" }
            ),
            false,
        ),
        (&format!("BLDG HEIGHT: {:.2} m (BASE {:.1} m)", rep.max_building_height_m, rep.base_height_m), false),
        (&format!("SETBACKS F/R/S: {:.1}/{:.1}/{:.1} m", rep.front_yard_m, rep.rear_yard_m, rep.side_yard_m), false),
        ("NYC DEP SCP IMPERVIOUS TAKEOFF", true),
        (&format!("ROOF IMPERVIOUS: {:.1} m2", rep.dep_scp_takeoff.roof_impervious_m2), false),
        (&format!("PAVED IMPERVIOUS: {:.1} m2", rep.dep_scp_takeoff.paved_impervious_m2), false),
        (
            &format!("TOTAL IMPERVIOUS: {:.1} m2 ({:.1}%)", rep.dep_scp_takeoff.total_impervious_m2, rep.dep_scp_takeoff.impervious_pct),
            false,
        ),
        (&format!("PERVIOUS LAWN: {:.1} m2", rep.dep_scp_takeoff.pervious_area_m2), false),
        (&format!("WEIGHTED RUNOFF C: {:.2}", rep.dep_scp_takeoff.weighted_runoff_c), false),
    ];
    let mut ty = 72.0;
    for (text, hdr) in rows {
        let weight = if hdr { "bold" } else { "normal" };
        let size = if hdr { "13" } else { "11" };
        let _ = writeln!(
            out,
            "<text x=\"856\" y=\"{ty:.1}\" font-family=\"monospace\" font-size=\"{size}\" font-weight=\"{weight}\" fill=\"#0F172A\">{}</text>",
            escape_xml(text)
        );
        ty += if hdr { 34.0 } else { 28.0 };
    }

    // Titleblock
    let _ =
        writeln!(out, "<rect x=\"16\" y=\"736\" width=\"1168\" height=\"68\" fill=\"#F0EFEA\" stroke=\"#1E242B\" stroke-width=\"1.5\"/>");
    let _ = writeln!(
        out,
        "<text x=\"32\" y=\"764\" font-family=\"monospace\" font-size=\"15\" font-weight=\"bold\" fill=\"#1E242B\">{} — Z-001.00 ZD1 ZONING ENVELOPE &amp; DEP SCP</text>",
        escape_xml(&model.project_name)
    );
    let _ = writeln!(
        out,
        "<text x=\"32\" y=\"788\" font-family=\"monospace\" font-size=\"11\" fill=\"#4A5568\">FAR {:.2}/{:.2} | IMPERVIOUS {:.1}% | ENVELOPE: {}</text>",
        rep.proposed_far,
        rep.max_far,
        rep.dep_scp_takeoff.impervious_pct,
        if rep.zoning_envelope_compliant { "COMPLIANT" } else { "EXCEEDS SKY EXPOSURE" }
    );
    let _ = writeln!(out, "</svg>");
    out
}

// ============================================================================
// #9: Multi-Sheet CD Layout & NYC DOB Title Block Vector PDF 1.7 Engine
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DobRevisionEntry {
    pub(crate) number: String,
    pub(crate) date: String,
    pub(crate) description: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DobSheetSetConfig {
    pub(crate) sheet_size: Option<String>,
    pub(crate) job_number: Option<String>,
    pub(crate) filing_type: Option<String>,
    pub(crate) address: Option<String>,
    pub(crate) borough: Option<String>,
    pub(crate) block: Option<String>,
    pub(crate) lot: Option<String>,
    pub(crate) applicant_name: Option<String>,
    pub(crate) license_number: Option<String>,
    pub(crate) scale: Option<String>,
    #[serde(default)]
    pub(crate) revisions: Vec<DobRevisionEntry>,
    pub(crate) include_zoning: Option<bool>,
    pub(crate) include_elevations: Option<bool>,
    pub(crate) include_sections: Option<bool>,
    pub(crate) include_life_safety: Option<bool>,
}

struct PdfSheetPage {
    stream: String,
}

struct ResolvedDobMeta {
    size: SheetSize,
    job_number: String,
    filing_type: String,
    address: String,
    borough: String,
    block: String,
    lot: String,
    applicant_name: String,
    license_number: String,
    scale: String,
    revisions: Vec<(String, String, String)>,
}

fn draw_dob_title_block(s: &mut String, w: f64, h: f64, project: &str, sheet_no: &str, sheet_title: &str, meta: &ResolvedDobMeta) {
    let margin = (w.min(h) * 0.025).clamp(14.0, 36.0);
    let tb_w = (w * 0.14).clamp(120.0, 260.0);
    let tb_x = w - margin - tb_w;
    let inner_w = w - 2.0 * margin;
    let inner_h = h - 2.0 * margin;
    let fs_lg = (tb_w * 0.068).clamp(8.0, 14.0);
    let fs_md = (tb_w * 0.048).clamp(6.5, 10.5);
    let fs_sm = (tb_w * 0.038).clamp(5.5, 8.5);

    // Outer sheet border + titleblock divider
    let _ = writeln!(s, "2.00 w 0 G {margin:.2} {margin:.2} {inner_w:.2} {inner_h:.2} re S");
    let _ = writeln!(s, "1.20 w 0 G {tb_x:.2} {margin:.2} {tb_w:.2} {inner_h:.2} re S");

    let x_pad = tb_x + 8.0;
    let top_y = h - margin;

    // 1. Project & Filing Header
    let y1 = top_y - inner_h * 0.16;
    let _ = writeln!(s, "0.80 w {tb_x:.2} {y1:.2} m {:.2} {y1:.2} l S", tb_x + tb_w);
    let _ = writeln!(s, "BT /F2 {fs_lg:.1} Tf {x_pad:.2} {:.2} Td ({}) Tj ET", top_y - 20.0, pdf_escape(project));
    let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {:.2} Td ({}) Tj ET", top_y - 34.0, pdf_escape(&meta.address));
    let _ = writeln!(
        s,
        "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {:.2} Td (BOROUGH: {} | BLK: {} | LOT: {}) Tj ET",
        top_y - 46.0,
        pdf_escape(&meta.borough),
        pdf_escape(&meta.block),
        pdf_escape(&meta.lot)
    );
    let _ = writeln!(s, "BT /F2 {fs_md:.1} Tf {x_pad:.2} {:.2} Td (FILING: {}) Tj ET", top_y - 60.0, pdf_escape(&meta.filing_type));

    // 2. NYC DOB Job Number Box
    let y2 = y1 - inner_h * 0.11;
    let _ = writeln!(s, "0.80 w {tb_x:.2} {y2:.2} m {:.2} {y2:.2} l S", tb_x + tb_w);
    let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {:.2} Td (NYC DOB JOB NUMBER) Tj ET", y1 - 14.0);
    let _ = writeln!(s, "BT /F2 {fs_lg:.1} Tf {x_pad:.2} {:.2} Td ({}) Tj ET", y1 - 32.0, pdf_escape(&meta.job_number));

    // 3. RDP Seal & Signature Box
    let y3 = y2 - inner_h * 0.18;
    let _ = writeln!(s, "0.80 w {tb_x:.2} {y3:.2} m {:.2} {y3:.2} l S", tb_x + tb_w);
    let _ = writeln!(s, "BT /F2 {fs_md:.1} Tf {x_pad:.2} {:.2} Td (RDP SEAL & SIGNATURE) Tj ET", y2 - 14.0);
    let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {:.2} Td ({}) Tj ET", y2 - 28.0, pdf_escape(&meta.applicant_name));
    let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {:.2} Td (LIC: {}) Tj ET", y2 - 40.0, pdf_escape(&meta.license_number));

    // 4. NYC DOB Approval Stamp Box
    let y4 = y3 - inner_h * 0.17;
    let _ = writeln!(s, "0.80 w {tb_x:.2} {y4:.2} m {:.2} {y4:.2} l S", tb_x + tb_w);
    let _ = writeln!(s, "BT /F2 {fs_md:.1} Tf {x_pad:.2} {:.2} Td (NYC DOB APPROVAL STAMP) Tj ET", y3 - 14.0);
    let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {:.2} Td (RESERVED FOR DEPARTMENT OF BUILDINGS) Tj ET", y3 - 28.0);

    // 5. Revision Block
    let y5 = y4 - inner_h * 0.20;
    let _ = writeln!(s, "0.80 w {tb_x:.2} {y5:.2} m {:.2} {y5:.2} l S", tb_x + tb_w);
    let _ = writeln!(s, "BT /F2 {fs_md:.1} Tf {x_pad:.2} {:.2} Td (REVISION BLOCK) Tj ET", y4 - 14.0);
    let mut ry = y4 - 28.0;
    for (num, dt, desc) in meta.revisions.iter().take(5) {
        if ry < y5 + 8.0 {
            break;
        }
        let _ = writeln!(
            s,
            "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {ry:.2} Td (REV {} | {} | {}) Tj ET",
            pdf_escape(num),
            pdf_escape(dt),
            pdf_escape(desc)
        );
        ry -= fs_sm + 5.0;
    }

    // 6. Drawing Title, Scale & Sheet Number
    let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {:.2} Td (SCALE: {}) Tj ET", y5 - 14.0, pdf_escape(&meta.scale));
    let _ = writeln!(s, "BT /F2 {fs_md:.1} Tf {x_pad:.2} {:.2} Td ({}) Tj ET", y5 - 28.0, pdf_escape(sheet_title));
    let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {:.2} Td (SHEET NO.) Tj ET", margin + 26.0);
    let _ = writeln!(s, "BT /F2 {:.1} Tf {x_pad:.2} {:.2} Td ({}) Tj ET", fs_lg * 1.25, margin + 10.0, pdf_escape(sheet_no));
}

fn draw_plan_in_rect(s: &mut String, model: &BimModel, level: &str, rx: f64, ry: f64, rw: f64, rh: f64) {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for w in model.walls.values().filter(|w| w.level == level) {
        min_x = min_x.min(w.start.x).min(w.end.x);
        min_y = min_y.min(w.start.y).min(w.end.y);
        max_x = max_x.max(w.start.x).max(w.end.x);
        max_y = max_y.max(w.start.y).max(w.end.y);
    }
    if !min_x.is_finite() {
        min_x = 0.0;
        min_y = 0.0;
        max_x = 20.0;
        max_y = 14.0;
    }
    let pad = 28.0;
    let span_x = (max_x - min_x).max(1.0);
    let span_y = (max_y - min_y).max(1.0);
    let scale = ((rw - 2.0 * pad) / span_x).min((rh - 2.0 * pad) / span_y).max(0.1);
    let ox = rx + pad + ((rw - 2.0 * pad) - span_x * scale) * 0.5 - min_x * scale;
    let oy = ry + pad + ((rh - 2.0 * pad) - span_y * scale) * 0.5 - min_y * scale;
    let px = |x: f64| ox + x * scale;
    let py = |y: f64| oy + y * scale;

    let _ = writeln!(s, "1.60 w 0 G");
    for w in model.walls.values().filter(|w| w.level == level) {
        let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", px(w.start.x), py(w.start.y), px(w.end.x), py(w.end.y));
    }
    let _ = writeln!(s, "0.80 w 0.25 G");
    for col in model.columns.values().filter(|c| c.base_level == level) {
        let cw = (col.width_m * scale).max(3.0);
        let cd = (col.depth_m * scale).max(3.0);
        let _ = writeln!(s, "{:.2} {:.2} {cw:.2} {cd:.2} re B", px(col.position.x) - cw * 0.5, py(col.position.y) - cd * 0.5);
    }
    for r in model.rooms.values().filter(|r| r.level == level) {
        let c = polygon_centroid(&r.boundary);
        let _ =
            writeln!(s, "BT /F1 8.0 Tf {:.2} {:.2} Td ({} {}) Tj ET", px(c.x) - 18.0, py(c.y), pdf_escape(&r.number), pdf_escape(&r.name));
    }
}

fn draw_hlr_in_rect(s: &mut String, model: &BimModel, preset: ViewPreset, rx: f64, ry: f64, rw: f64, rh: f64) {
    let built = model.build_meshes();
    let mesh_refs: Vec<(String, &revcraft_engineering::geom::PolyMesh)> =
        built.iter().map(|(name, _, _, mesh)| (name.clone(), mesh)).collect();
    let bbox = model.model_bbox().unwrap_or_else(|| Aabb3::new(Vec3::ZERO, Vec3::new(10.0, 10.0, 3.0)));
    let plane = preset.section_plane(bbox);
    let cfg =
        HlrConfig { visibility: VisibilityMode::CullHidden, clip_front: matches!(preset, ViewPreset::SectionAA), ..HlrConfig::default() };
    let hlr = compute_hlr(&mesh_refs, &plane, &cfg);
    let pad = 26.0;
    let span_u = (hlr.max_uv.x - hlr.min_uv.x).max(1.0);
    let span_v = (hlr.max_uv.y - hlr.min_uv.y).max(1.0);
    let scale = ((rw - 2.0 * pad) / span_u).min((rh - 2.0 * pad - 18.0) / span_v).max(0.1);
    let ox = rx + pad + ((rw - 2.0 * pad) - span_u * scale) * 0.5 - hlr.min_uv.x * scale;
    let oy = ry + pad + ((rh - 2.0 * pad - 18.0) - span_v * scale) * 0.5 - hlr.min_uv.y * scale;
    let pu = |u: f64| ox + u * scale;
    let pv = |v: f64| oy + v * scale;

    let _ = writeln!(s, "0.60 w 0.4 G {rx:.2} {ry:.2} {rw:.2} {rh:.2} re S");
    let _ = writeln!(s, "BT /F2 9.5 Tf {:.2} {:.2} Td ({}) Tj ET", rx + 10.0, ry + rh - 16.0, pdf_escape(preset.label()));

    for seg in &hlr.segments {
        if !seg.visible {
            continue;
        }
        let lw = match seg.kind {
            EdgeKind::CutContour => 1.8,
            EdgeKind::Boundary | EdgeKind::Silhouette => 1.0,
            EdgeKind::Crease => 0.6,
        };
        let _ = writeln!(s, "{lw:.2} w 0 G {:.2} {:.2} m {:.2} {:.2} l S", pu(seg.a.x), pv(seg.a.y), pu(seg.b.x), pv(seg.b.y));
    }
}

fn assemble_pdf_1_7(pages: &[PdfSheetPage], w: f64, h: f64) -> Vec<u8> {
    // Object layout:
    // 1 = Catalog, 2 = Pages, 3 = Font Helvetica (/F1), 4 = Font Helvetica-Bold (/F2)
    // For each page i: page_obj = 5 + 2*i, content_obj = 6 + 2*i
    let mut pdf = Vec::<u8>::with_capacity(pages.len() * 4096 + 2048);
    pdf.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<usize> = vec![0]; // 1-indexed

    let mut push_obj = |body: &str| {
        offsets.push(pdf.len());
        let id = offsets.len() - 1;
        let _ = write!(&mut pdf_writer(&mut pdf), "{id} 0 obj\n{body}\nendobj\n");
    };

    let kids: Vec<String> = (0..pages.len()).map(|i| format!("{} 0 R", 5 + 2 * i)).collect();
    push_obj("<< /Type /Catalog /Pages 2 0 R >>");
    push_obj(&format!("<< /Type /Pages /Count {} /Kids [{}] >>", pages.len(), kids.join(" ")));
    push_obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    push_obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>");

    for (i, page) in pages.iter().enumerate() {
        let content_id = 6 + 2 * i;
        push_obj(&format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w:.2} {h:.2}] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {content_id} 0 R >>"
        ));
        let bytes = page.stream.as_bytes();
        push_obj(&format!("<< /Length {} >>\nstream\n{}\nendstream", bytes.len(), page.stream));
    }

    let xref_offset = pdf.len();
    let total_objs = offsets.len();
    let _ = writeln!(&mut pdf_writer(&mut pdf), "xref\n0 {total_objs}\n0000000000 65535 f ");
    for &off in &offsets[1..] {
        let _ = writeln!(&mut pdf_writer(&mut pdf), "{off:010} 00000 n ");
    }
    let _ = write!(&mut pdf_writer(&mut pdf), "trailer\n<< /Size {total_objs} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n");
    pdf
}

struct VecWriter<'a>(&'a mut Vec<u8>);
fn pdf_writer(v: &mut Vec<u8>) -> VecWriter<'_> {
    VecWriter(v)
}
impl std::fmt::Write for VecWriter<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
}

fn floor_plan_sheet_number(idx: usize) -> String {
    if idx < 99 { format!("A-{:03}.00", 101 + idx) } else { format!("A-199.{:02}", idx - 98) }
}

struct DobSheetSetPdfOutput {
    bytes: Vec<u8>,
    sheet_numbers: Vec<String>,
    job_number: String,
    sheet_size: String,
}

fn build_dob_sheet_set_pdf(
    state: &StudioState,
    model: &BimModel,
    cfg: &DobSheetSetConfig,
) -> Result<DobSheetSetPdfOutput, (StatusCode, String)> {
    let size = match cfg.sheet_size.as_deref().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("arch-d") | Some("arch_d") | Some("archd") => SheetSize::ArchD,
        Some("ansi-d") | Some("ansi_d") | Some("ansid") => SheetSize::AnsiD,
        Some("letter") | Some("us-letter") | Some("ansi-a") => SheetSize::Letter,
        Some("a1") | Some("iso-a1") => SheetSize::A1,
        Some("a3") | Some("iso-a3") => SheetSize::A3,
        Some(_) => return Err((StatusCode::BAD_REQUEST, "sheet_size must be arch-d|ansi-d|letter|a1|a3".to_string())),
    };

    let meta = ResolvedDobMeta {
        size,
        job_number: sanitize_label(cfg.job_number.as_deref().unwrap_or("NB-2026-00001-I1"), 40, "NB-2026-00001-I1")?,
        filing_type: sanitize_label(cfg.filing_type.as_deref().unwrap_or("NB - NEW BUILDING"), 48, "NB - NEW BUILDING")?,
        address: sanitize_label(cfg.address.as_deref().unwrap_or("NEW YORK, NY"), 96, "NEW YORK, NY")?,
        borough: sanitize_label(cfg.borough.as_deref().unwrap_or("MANHATTAN"), 32, "MANHATTAN")?,
        block: sanitize_label(cfg.block.as_deref().unwrap_or("00001"), 16, "00001")?,
        lot: sanitize_label(cfg.lot.as_deref().unwrap_or("0001"), 16, "0001")?,
        applicant_name: sanitize_label(
            cfg.applicant_name.as_deref().unwrap_or("REGISTERED DESIGN PROFESSIONAL, RA"),
            64,
            "REGISTERED DESIGN PROFESSIONAL, RA",
        )?,
        license_number: sanitize_label(cfg.license_number.as_deref().unwrap_or("NY RA-000000"), 32, "NY RA-000000")?,
        scale: sanitize_label(cfg.scale.as_deref().unwrap_or("1/8\" = 1'-0\""), 24, "1/8\" = 1'-0\"")?,
        revisions: if cfg.revisions.is_empty() {
            vec![("0".to_string(), "2026-12-31".to_string(), "DOB NB FILING (-I1)".to_string())]
        } else {
            cfg.revisions
                .iter()
                .take(8)
                .map(|r| {
                    Ok((
                        sanitize_label(&r.number, 8, "0")?,
                        sanitize_label(&r.date, 16, "2026-12-31")?,
                        sanitize_label(&r.description, 48, "ISSUED FOR DOB")?,
                    ))
                })
                .collect::<Result<Vec<_>, (StatusCode, String)>>()?
        },
    };

    let (w, h) = meta.size.dims_pt();
    let margin = (w.min(h) * 0.025).clamp(14.0, 36.0);
    let tb_w = (w * 0.14).clamp(120.0, 260.0);
    let draw_x = margin + 12.0;
    let draw_y = margin + 12.0;
    let draw_w = w - 2.0 * margin - tb_w - 24.0;
    let draw_h = h - 2.0 * margin - 24.0;

    let lvls = sorted_levels(model);
    let zd1 = compute_zoning_zd1(model, &ZoningZd1Request::default())?;
    let life_safety = compute_nyc_life_safety(state, model, &LifeSafetyAnalyzeRequest::default())?;

    // Build sheet manifest first so T-001.00 Drawing Index lists every sheet verbatim
    let mut sheet_list: Vec<(String, String)> = vec![("T-001.00".to_string(), "TITLE SHEET & DRAWING INDEX".to_string())];
    if cfg.include_zoning.unwrap_or(true) {
        sheet_list.push(("Z-001.00".to_string(), "ZONING DIAGRAM (ZD1) & DEP SCP TAKEOFF".to_string()));
    }
    for (idx, (lvl_name, _)) in lvls.iter().enumerate() {
        sheet_list.push((floor_plan_sheet_number(idx), format!("FLOOR PLAN - {}", lvl_name.to_ascii_uppercase())));
    }
    if cfg.include_elevations.unwrap_or(true) {
        sheet_list.push(("A-201.00".to_string(), "NORTH & SOUTH EXTERIOR ELEVATIONS".to_string()));
        sheet_list.push(("A-202.00".to_string(), "EAST & WEST EXTERIOR ELEVATIONS".to_string()));
    }
    if cfg.include_sections.unwrap_or(true) {
        sheet_list.push(("A-301.00".to_string(), "BUILDING SECTION A-A".to_string()));
    }
    if cfg.include_life_safety.unwrap_or(true) {
        sheet_list.push(("A-601.00".to_string(), "LIFE-SAFETY EGRESS & ARCHITECTURAL SCHEDULES".to_string()));
    }

    let mut pages: Vec<PdfSheetPage> = Vec::with_capacity(sheet_list.len());

    // Sheet 1: T-001.00 Title Sheet & Drawing Index
    {
        let mut s = String::with_capacity(2048);
        draw_dob_title_block(&mut s, w, h, &model.project_name, "T-001.00", "TITLE SHEET & DRAWING INDEX", &meta);
        let _ = writeln!(
            s,
            "BT /F2 18.0 Tf {:.2} {:.2} Td ({} - NYC DOB CONSTRUCTION DOCUMENTS) Tj ET",
            draw_x + 12.0,
            draw_y + draw_h - 30.0,
            pdf_escape(&model.project_name)
        );
        let _ = writeln!(s, "BT /F2 12.0 Tf {:.2} {:.2} Td (DRAWING INDEX) Tj ET", draw_x + 12.0, draw_y + draw_h - 64.0);
        let mut iy = draw_y + draw_h - 86.0;
        for (no, title) in &sheet_list {
            let _ = writeln!(s, "BT /F1 10.0 Tf {:.2} {iy:.2} Td ({:<10}  {}) Tj ET", draw_x + 16.0, pdf_escape(no), pdf_escape(title));
            iy -= 16.0;
        }
        let _ = writeln!(
            s,
            "BT /F1 9.5 Tf {:.2} {:.2} Td (SUMMARY: {} LEVELS | {} WALLS | {} ROOMS | {} TOTAL OCCUPANTS | SHEET SIZE: {}) Tj ET",
            draw_x + 12.0,
            draw_y + 24.0,
            lvls.len(),
            model.walls.len(),
            model.rooms.len(),
            life_safety.total_occupants,
            pdf_escape(meta.size.label())
        );
        pages.push(PdfSheetPage { stream: s });
    }

    // Sheet 2: Z-001.00 Zoning & DEP SCP
    if cfg.include_zoning.unwrap_or(true) {
        let mut s = String::with_capacity(2048);
        draw_dob_title_block(&mut s, w, h, &model.project_name, "Z-001.00", "ZONING DIAGRAM (ZD1) & DEP SCP", &meta);
        let lines = [
            format!("ZONING DISTRICT: {}", zd1.zoning_district),
            format!("LOT AREA: {:.1} m2 ({:.0} sq ft)", zd1.lot_area_m2, zd1.lot_area_sqft),
            format!("ZONING FLOOR AREA (ZFA): {:.1} m2 ({:.0} sq ft)", zd1.zoning_floor_area_m2, zd1.zoning_floor_area_sqft),
            format!(
                "PROPOSED FAR: {:.2} / MAX FAR: {:.2} ({})",
                zd1.proposed_far,
                zd1.max_far,
                if zd1.far_compliant { "COMPLIANT" } else { "EXCEEDS" }
            ),
            format!("LOT COVERAGE: {:.1}% / MAX {:.0}%", zd1.lot_coverage_pct, zd1.max_lot_coverage_pct),
            format!(
                "NYC DEP SCP ROOF IMPERVIOUS: {:.1} m2 | PAVED: {:.1} m2",
                zd1.dep_scp_takeoff.roof_impervious_m2, zd1.dep_scp_takeoff.paved_impervious_m2
            ),
            format!(
                "NYC DEP SCP PERVIOUS LAWN: {:.1} m2 | WEIGHTED C: {:.2}",
                zd1.dep_scp_takeoff.pervious_area_m2, zd1.dep_scp_takeoff.weighted_runoff_c
            ),
        ];
        let mut y = draw_y + draw_h - 40.0;
        for line in &lines {
            let _ = writeln!(s, "BT /F1 10.5 Tf {:.2} {y:.2} Td ({}) Tj ET", draw_x + 16.0, pdf_escape(line));
            y -= 20.0;
        }
        pages.push(PdfSheetPage { stream: s });
    }

    // Floor Plan sheets A-101.00+ (overflowing cleanly to A-199.01+ above 99 levels)
    for (idx, (lvl_name, elev)) in lvls.iter().enumerate() {
        let no = floor_plan_sheet_number(idx);
        let title = format!("FLOOR PLAN - {} ({:+.2}m)", lvl_name.to_ascii_uppercase(), elev);
        let mut s = String::with_capacity(4096);
        draw_dob_title_block(&mut s, w, h, &model.project_name, &no, &title, &meta);
        draw_plan_in_rect(&mut s, model, lvl_name, draw_x, draw_y, draw_w, draw_h);
        pages.push(PdfSheetPage { stream: s });
    }

    // Elevations A-201.00 & A-202.00
    if cfg.include_elevations.unwrap_or(true) {
        let half_h = (draw_h - 16.0) * 0.5;
        let mut s1 = String::with_capacity(4096);
        draw_dob_title_block(&mut s1, w, h, &model.project_name, "A-201.00", "NORTH & SOUTH ELEVATIONS", &meta);
        draw_hlr_in_rect(&mut s1, model, ViewPreset::North, draw_x, draw_y + half_h + 16.0, draw_w, half_h);
        draw_hlr_in_rect(&mut s1, model, ViewPreset::South, draw_x, draw_y, draw_w, half_h);
        pages.push(PdfSheetPage { stream: s1 });

        let mut s2 = String::with_capacity(4096);
        draw_dob_title_block(&mut s2, w, h, &model.project_name, "A-202.00", "EAST & WEST ELEVATIONS", &meta);
        draw_hlr_in_rect(&mut s2, model, ViewPreset::East, draw_x, draw_y + half_h + 16.0, draw_w, half_h);
        draw_hlr_in_rect(&mut s2, model, ViewPreset::West, draw_x, draw_y, draw_w, half_h);
        pages.push(PdfSheetPage { stream: s2 });
    }

    // Section A-301.00
    if cfg.include_sections.unwrap_or(true) {
        let mut s = String::with_capacity(4096);
        draw_dob_title_block(&mut s, w, h, &model.project_name, "A-301.00", "BUILDING SECTION A-A", &meta);
        draw_hlr_in_rect(&mut s, model, ViewPreset::SectionAA, draw_x, draw_y, draw_w, draw_h);
        pages.push(PdfSheetPage { stream: s });
    }

    // Life-Safety & Schedules A-601.00
    if cfg.include_life_safety.unwrap_or(true) {
        let mut s = String::with_capacity(2048);
        draw_dob_title_block(&mut s, w, h, &model.project_name, "A-601.00", "LIFE-SAFETY & SCHEDULES", &meta);
        let _ = writeln!(
            s,
            "BT /F2 12.0 Tf {:.2} {:.2} Td (NYC BC CH. 10 OCCUPANCY & EGRESS SCHEDULE | TOTAL OCC: {} | PA: {}) Tj ET",
            draw_x + 12.0,
            draw_y + draw_h - 30.0,
            life_safety.total_occupants,
            if life_safety.place_of_assembly_required { "REQUIRED" } else { "NO" }
        );
        let mut y = draw_y + draw_h - 56.0;
        for row in life_safety.rooms.iter().take(28) {
            if y < draw_y + 20.0 {
                break;
            }
            let line = format!(
                "{:<6} {:<24} {:<10} GRP:{:<4} AREA:{:>6.0}sf OCC:{:>4} EXITS:{} TRAVEL:{:>5.1}ft {}",
                row.number,
                row.name,
                row.level,
                row.occupancy_group,
                row.area_sqft,
                row.occupant_load,
                row.min_exits_required,
                row.egress_travel_distance_ft,
                if row.place_of_assembly { "[PA]" } else { "" }
            );
            let _ = writeln!(s, "BT /F1 8.5 Tf {:.2} {y:.2} Td ({}) Tj ET", draw_x + 12.0, pdf_escape(&line));
            y -= 14.0;
        }
        pages.push(PdfSheetPage { stream: s });
    }

    let sheet_numbers: Vec<String> = sheet_list.into_iter().map(|(no, _)| no).collect();
    let pdf_bytes = assemble_pdf_1_7(&pages, w, h);
    Ok(DobSheetSetPdfOutput { bytes: pdf_bytes, sheet_numbers, job_number: meta.job_number, sheet_size: meta.size.label().to_string() })
}

pub(crate) async fn export_dob_sheet_set_pdf_get(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(cfg): Query<DobSheetSetConfig>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let model = build_studio_bim_model(&state)?;
    let state_clone = state.clone();
    let out = tokio::task::spawn_blocking(move || build_dob_sheet_set_pdf(&state_clone, &model, &cfg))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("DOB PDF worker failed: {e}")))??;
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"revcraft-dob-cd-set.pdf\"".to_string()),
            (header::HeaderName::from_static("x-revcraft-sheet-count"), out.sheet_numbers.len().to_string()),
        ],
        out.bytes,
    )
        .into_response())
}

pub(crate) async fn export_dob_sheet_set_pdf_post(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(cfg): Json<DobSheetSetConfig>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let model = build_studio_bim_model(&state)?;
    let state_clone = state.clone();
    let out = tokio::task::spawn_blocking(move || build_dob_sheet_set_pdf(&state_clone, &model, &cfg))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("DOB PDF worker failed: {e}")))??;
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"revcraft-dob-cd-set.pdf\"".to_string()),
            (header::HeaderName::from_static("x-revcraft-sheet-count"), out.sheet_numbers.len().to_string()),
        ],
        out.bytes,
    )
        .into_response())
}

// ============================================================================
// Wave 17: Agent-Native MCP Parity Helpers (Tools 385-388, Role::Viewer+)
// ============================================================================

const MCP_SVG_PREVIEW_MAX_CHARS: usize = 16_384;
const MCP_PDF_BASE64_MAX_RAW_BYTES: usize = 512 * 1024;

fn truncate_svg_preview(svg: &str) -> (String, bool) {
    let mut chars = svg.chars();
    let preview: String = chars.by_ref().take(MCP_SVG_PREVIEW_MAX_CHARS).collect();
    let truncated = chars.next().is_some();
    (preview, truncated)
}

fn encode_base64_std(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpOrthographicViewArgs {
    view_type: String,
    direction: Option<String>,
    axis: Option<String>,
    coord: Option<f64>,
    angle_deg: Option<f64>,
    label: Option<String>,
    show_hidden: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpLifeSafetyArgs {
    sprinklered: Option<bool>,
    level: Option<String>,
    #[serde(default)]
    room_overrides: Vec<RoomOccupancyOverride>,
    #[serde(default)]
    wall_fire_ratings: Vec<WallFireRatingOverride>,
    include_svg: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpZoningZd1Args {
    zoning_district: Option<String>,
    lot_width_m: Option<f64>,
    lot_depth_m: Option<f64>,
    front_yard_m: Option<f64>,
    rear_yard_m: Option<f64>,
    side_yard_m: Option<f64>,
    max_far: Option<f64>,
    max_lot_coverage_pct: Option<f64>,
    base_height_m: Option<f64>,
    sky_exposure_slope: Option<f64>,
    paved_area_m2: Option<f64>,
    include_svg: Option<bool>,
}

pub(crate) async fn mcp_export_dob_sheet_set(
    state: &StudioState,
    args: serde_json::Value,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let cfg: DobSheetSetConfig =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid DOB sheet set args: {e}")))?;
    let model = build_studio_bim_model(state)?;
    let state_clone = state.clone();
    let out = tokio::task::spawn_blocking(move || build_dob_sheet_set_pdf(&state_clone, &model, &cfg))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("DOB PDF worker failed: {e}")))??;
    let pdf_truncated = out.bytes.len() > MCP_PDF_BASE64_MAX_RAW_BYTES;
    let encoded_slice = if pdf_truncated { &out.bytes[..MCP_PDF_BASE64_MAX_RAW_BYTES] } else { &out.bytes[..] };
    Ok(serde_json::json!({
        "pdf_version": "1.7",
        "job_number": out.job_number,
        "sheet_size": out.sheet_size,
        "sheet_count": out.sheet_numbers.len(),
        "sheet_numbers": out.sheet_numbers,
        "byte_length": out.bytes.len(),
        "pdf_truncated": pdf_truncated,
        "pdf_base64": encode_base64_std(encoded_slice),
    }))
}

pub(crate) async fn mcp_export_orthographic_view(
    state: &StudioState,
    args: serde_json::Value,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let req: McpOrthographicViewArgs =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid orthographic view args: {e}")))?;
    let view_type = req.view_type.trim().to_ascii_lowercase();
    let show_hidden = req.show_hidden.unwrap_or(false);
    let model = build_studio_bim_model(state)?;

    let (svg, view_label) = match view_type.as_str() {
        "elevation" => {
            let dir_raw = req.direction.as_deref().unwrap_or("north").trim().to_ascii_lowercase();
            let preset = match dir_raw.as_str() {
                "north" | "n" => ViewPreset::North,
                "south" | "s" => ViewPreset::South,
                "east" | "e" => ViewPreset::East,
                "west" | "w" => ViewPreset::West,
                _ => return Err((StatusCode::BAD_REQUEST, "direction must be one of north|south|east|west".to_string())),
            };
            let svg = tokio::task::spawn_blocking(move || draw_hlr_section_svg(&model, preset, show_hidden))
                .await
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("elevation worker failed: {e}")))?;
            (svg, dir_raw)
        }
        "section" => {
            let axis = req.axis.as_deref().unwrap_or("y").trim().to_ascii_lowercase();
            if axis != "x" && axis != "y" {
                return Err((StatusCode::BAD_REQUEST, "axis must be 'x' or 'y'".to_string()));
            }
            if let Some(c) = req.coord
                && (!c.is_finite() || c.abs() > 10_000.0)
            {
                return Err((StatusCode::BAD_REQUEST, "coord must be a finite number in [-10000, 10000]".to_string()));
            }
            let angle_deg = req.angle_deg.unwrap_or(0.0);
            if !angle_deg.is_finite() || angle_deg.abs() > 360.0 {
                return Err((StatusCode::BAD_REQUEST, "angle_deg must be a finite number in [-360, 360]".to_string()));
            }
            let label = sanitize_label(req.label.as_deref().unwrap_or("SECTION A-A"), 48, "SECTION A-A")?;
            let label_for_worker = label.clone();
            let coord_opt = req.coord;
            let svg = tokio::task::spawn_blocking(move || {
                let bbox = model.model_bbox().unwrap_or_else(|| Aabb3::new(Vec3::ZERO, Vec3::new(10.0, 10.0, 3.0)));
                let c = bbox.center();
                let sz = bbox.size();
                let depth = sz.length().max(4.0) * 1.5;
                let rad = angle_deg.to_radians();
                let (base_nx, base_ny) = if axis == "x" { (-1.0, 0.0) } else { (0.0, -1.0) };
                let nx = base_nx * rad.cos() - base_ny * rad.sin();
                let ny = base_nx * rad.sin() + base_ny * rad.cos();
                let origin = if axis == "x" {
                    Vec3::new(coord_opt.unwrap_or(c.x), c.y, bbox.min.z)
                } else {
                    Vec3::new(c.x, coord_opt.unwrap_or(c.y), bbox.min.z)
                };
                let plane = SectionPlane {
                    name: label_for_worker,
                    origin,
                    normal: Vec3::new(nx, ny, 0.0),
                    up: Vec3::new(0.0, 0.0, 1.0),
                    cut_depth: depth,
                };
                draw_hlr_custom_section_svg(&model, &plane, true, show_hidden)
            })
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("section worker failed: {e}")))?;
            (svg, label)
        }
        _ => return Err((StatusCode::BAD_REQUEST, "view_type must be 'elevation' or 'section'".to_string())),
    };

    let (svg_preview, svg_truncated) = truncate_svg_preview(&svg);
    Ok(serde_json::json!({
        "view_type": view_type,
        "label": view_label,
        "svg_bytes": svg.len(),
        "svg_truncated": svg_truncated,
        "svg_preview": svg_preview,
    }))
}

pub(crate) async fn mcp_analyze_nyc_life_safety(
    state: &StudioState,
    args: serde_json::Value,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let parsed: McpLifeSafetyArgs =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid life-safety args: {e}")))?;
    let model = build_studio_bim_model(state)?;
    let state_clone = state.clone();
    tokio::task::spawn_blocking(move || {
        let req = LifeSafetyAnalyzeRequest {
            sprinklered: parsed.sprinklered,
            level: parsed.level.clone(),
            room_overrides: parsed.room_overrides,
            wall_fire_ratings: parsed.wall_fire_ratings,
        };
        let report = compute_nyc_life_safety(&state_clone, &model, &req)?;
        let mut out = serde_json::json!({ "report": report });
        if parsed.include_svg.unwrap_or(false) {
            let active_level = parsed
                .level
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| sorted_levels(&model).into_iter().next().map(|(name, _)| name).unwrap_or_default());
            let svg = render_nyc_life_safety_svg(&model, &report, &active_level);
            let (svg_preview, svg_truncated) = truncate_svg_preview(&svg);
            out["svg_bytes"] = serde_json::json!(svg.len());
            out["svg_truncated"] = serde_json::json!(svg_truncated);
            out["svg_preview"] = serde_json::json!(svg_preview);
        }
        Ok(out)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("life-safety worker failed: {e}")))?
}

pub(crate) async fn mcp_analyze_zoning_zd1(
    state: &StudioState,
    args: serde_json::Value,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let parsed: McpZoningZd1Args =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid zoning ZD1 args: {e}")))?;
    let model = build_studio_bim_model(state)?;
    tokio::task::spawn_blocking(move || {
        let req = ZoningZd1Request {
            zoning_district: parsed.zoning_district,
            lot_width_m: parsed.lot_width_m,
            lot_depth_m: parsed.lot_depth_m,
            front_yard_m: parsed.front_yard_m,
            rear_yard_m: parsed.rear_yard_m,
            side_yard_m: parsed.side_yard_m,
            max_far: parsed.max_far,
            max_lot_coverage_pct: parsed.max_lot_coverage_pct,
            base_height_m: parsed.base_height_m,
            sky_exposure_slope: parsed.sky_exposure_slope,
            paved_area_m2: parsed.paved_area_m2,
        };
        let report = compute_zoning_zd1(&model, &req)?;
        let mut out = serde_json::json!({ "report": report });
        if parsed.include_svg.unwrap_or(false) {
            let svg = render_zoning_zd1_svg(&model, &report);
            let (svg_preview, svg_truncated) = truncate_svg_preview(&svg);
            out["svg_bytes"] = serde_json::json!(svg.len());
            out["svg_truncated"] = serde_json::json!(svg_truncated);
            out["svg_preview"] = serde_json::json!(svg_preview);
        }
        Ok(out)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("zoning ZD1 worker failed: {e}")))?
}
