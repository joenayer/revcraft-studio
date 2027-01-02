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
    pub(crate) include_site_plan: Option<bool>,
    pub(crate) include_rcp: Option<bool>,
    pub(crate) include_elevations: Option<bool>,
    pub(crate) include_sections: Option<bool>,
    pub(crate) include_wall_sections: Option<bool>,
    pub(crate) include_life_safety: Option<bool>,
    pub(crate) include_disciplines: Option<bool>,
    pub(crate) include_energy_envelope: Option<bool>,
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

/// AIA / ISO 128 Architectural PDF Lineweights (in PDF points; 1 mm = 72/25.4 pt).
const AIA_CUT_PT: f64 = 1.42; // 0.50 mm heavy cut
const AIA_PROJ_PT: f64 = 0.71; // 0.25 mm medium projection
const AIA_THIN_PT: f64 = 0.37; // 0.13 mm thin hatch / grid / annotation

/// Fits a single line of text within `max_width_pt` at `font_size_pt` (UTF-8 safe, ellipsizing with `...`).
fn fit_pdf_cell(text: &str, font_size_pt: f64, max_width_pt: f64) -> String {
    let char_w = (font_size_pt * 0.58).max(1.0);
    let max_chars = ((max_width_pt / char_w).floor() as usize).max(3);
    let clean: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let trimmed = clean.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = trimmed.chars().take(keep).collect();
    out.push_str("...");
    out
}

/// Wraps text into at most `max_lines` lines each fitting within `max_width_pt` (UTF-8 safe).
fn wrap_pdf_lines(text: &str, font_size_pt: f64, max_width_pt: f64, max_lines: usize) -> Vec<String> {
    let max_lines = max_lines.max(1);
    let char_w = (font_size_pt * 0.58).max(1.0);
    let max_chars = ((max_width_pt / char_w).floor() as usize).max(4);
    let clean: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return vec![String::new()];
    }
    if trimmed.chars().count() <= max_chars {
        return vec![trimmed.to_string()];
    }

    // Tokenize on spaces, underscores, or hyphens while keeping separators readable
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in trimmed.chars() {
        if ch == ' ' {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
        } else if ch == '_' || ch == '-' || ch == '/' {
            cur.push(ch);
            tokens.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }

    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut idx = 0;
    while idx < tokens.len() {
        let tok = &tokens[idx];
        let sep = if line.is_empty() || line.ends_with('_') || line.ends_with('-') || line.ends_with('/') { "" } else { " " };
        let cand_len = line.chars().count() + sep.len() + tok.chars().count();
        if cand_len <= max_chars {
            line.push_str(sep);
            line.push_str(tok);
            idx += 1;
        } else if line.is_empty() {
            // Single token longer than max_chars: hard-split at char boundary
            let head: String = tok.chars().take(max_chars).collect();
            let rest: String = tok.chars().skip(max_chars).collect();
            lines.push(head);
            if lines.len() == max_lines {
                if (!rest.is_empty() || idx + 1 < tokens.len())
                    && let Some(last) = lines.last_mut()
                {
                    *last = fit_pdf_cell(&format!("{last}..."), font_size_pt, max_width_pt);
                }
                return lines;
            }
            if !rest.is_empty() {
                tokens[idx] = rest;
            } else {
                idx += 1;
            }
        } else {
            lines.push(std::mem::take(&mut line));
            if lines.len() == max_lines {
                if let Some(last) = lines.last_mut() {
                    let keep = max_chars.saturating_sub(3);
                    let mut truncated: String = last.chars().take(keep).collect();
                    truncated.push_str("...");
                    *last = truncated;
                }
                return lines;
            }
        }
    }
    if !line.is_empty() && lines.len() < max_lines {
        lines.push(line);
    }
    lines
}

fn draw_dob_title_block(s: &mut String, w: f64, h: f64, project: &str, sheet_no: &str, sheet_title: &str, meta: &ResolvedDobMeta) {
    let margin = (w.min(h) * 0.025).clamp(14.0, 36.0);
    let tb_w = (w * 0.14).clamp(120.0, 260.0);
    let tb_x = w - margin - tb_w;
    let inner_w = w - 2.0 * margin;
    let inner_h = h - 2.0 * margin;
    let fs_lg = (tb_w * 0.064).clamp(7.5, 13.0);
    let fs_md = (tb_w * 0.046).clamp(6.2, 10.0);
    let fs_sm = (tb_w * 0.036).clamp(5.2, 8.2);
    let cell_w = (tb_w - 16.0).max(40.0);

    // Outer sheet border + titleblock divider
    let _ = writeln!(s, "2.00 w 0 G {margin:.2} {margin:.2} {inner_w:.2} {inner_h:.2} re S");
    let _ = writeln!(s, "1.20 w 0 G {tb_x:.2} {margin:.2} {tb_w:.2} {inner_h:.2} re S");

    // Enforce strict PDF clip rectangle on title block so text never overflows past right border
    let _ = writeln!(s, "q {tb_x:.2} {margin:.2} {tb_w:.2} {inner_h:.2} re W n");

    let x_pad = tb_x + 8.0;
    let top_y = h - margin;

    // 1. Project & Filing Header (wrapped cleanly inside cell_w)
    let y1 = top_y - inner_h * 0.18;
    let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G {tb_x:.2} {y1:.2} m {:.2} {y1:.2} l S", tb_x + tb_w);
    let mut cy = top_y - 16.0;
    for line in wrap_pdf_lines(project, fs_lg, cell_w, 2) {
        if cy < y1 + 28.0 {
            break;
        }
        let _ = writeln!(s, "BT /F2 {fs_lg:.1} Tf {x_pad:.2} {cy:.2} Td ({}) Tj ET", pdf_escape(&line));
        cy -= fs_lg + 2.5;
    }
    for line in wrap_pdf_lines(&meta.address, fs_sm, cell_w, 2) {
        if cy < y1 + 20.0 {
            break;
        }
        let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {cy:.2} Td ({}) Tj ET", pdf_escape(&line));
        cy -= fs_sm + 2.5;
    }
    let bbl = fit_pdf_cell(&format!("BOROUGH: {} | BLK: {} | LOT: {}", meta.borough, meta.block, meta.lot), fs_sm, cell_w);
    if cy >= y1 + 12.0 {
        let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {cy:.2} Td ({}) Tj ET", pdf_escape(&bbl));
        cy -= fs_sm + 3.0;
    }
    let filing = fit_pdf_cell(&format!("FILING: {}", meta.filing_type), fs_md, cell_w);
    if cy >= y1 + 4.0 {
        let _ = writeln!(s, "BT /F2 {fs_md:.1} Tf {x_pad:.2} {cy:.2} Td ({}) Tj ET", pdf_escape(&filing));
    }

    // 2. NYC DOB Job Number Box
    let y2 = y1 - inner_h * 0.10;
    let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G {tb_x:.2} {y2:.2} m {:.2} {y2:.2} l S", tb_x + tb_w);
    let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {:.2} Td (NYC DOB JOB NUMBER) Tj ET", y1 - 12.0);
    let job_fit = fit_pdf_cell(&meta.job_number, fs_lg, cell_w);
    let _ = writeln!(s, "BT /F2 {fs_lg:.1} Tf {x_pad:.2} {:.2} Td ({}) Tj ET", y1 - 28.0, pdf_escape(&job_fit));

    // 3. RDP Seal & Signature Box
    let y3 = y2 - inner_h * 0.17;
    let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G {tb_x:.2} {y3:.2} m {:.2} {y3:.2} l S", tb_x + tb_w);
    let _ = writeln!(s, "BT /F2 {fs_md:.1} Tf {x_pad:.2} {:.2} Td (RDP SEAL & SIGNATURE) Tj ET", y2 - 14.0);
    let mut sy = y2 - 26.0;
    for line in wrap_pdf_lines(&meta.applicant_name, fs_sm, cell_w, 2) {
        if sy < y3 + 16.0 {
            break;
        }
        let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {sy:.2} Td ({}) Tj ET", pdf_escape(&line));
        sy -= fs_sm + 2.5;
    }
    let lic_fit = fit_pdf_cell(&format!("LIC: {}", meta.license_number), fs_sm, cell_w);
    if sy >= y3 + 6.0 {
        let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {sy:.2} Td ({}) Tj ET", pdf_escape(&lic_fit));
    }

    // 4. NYC DOB Approval Stamp Box
    let y4 = y3 - inner_h * 0.16;
    let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G {tb_x:.2} {y4:.2} m {:.2} {y4:.2} l S", tb_x + tb_w);
    let _ = writeln!(s, "BT /F2 {fs_md:.1} Tf {x_pad:.2} {:.2} Td (NYC DOB APPROVAL STAMP) Tj ET", y3 - 14.0);
    let stamp_fit = fit_pdf_cell("RESERVED FOR DEPARTMENT OF BUILDINGS", fs_sm, cell_w);
    let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {:.2} Td ({}) Tj ET", y3 - 26.0, pdf_escape(&stamp_fit));

    // 5. Revision Block
    let y5 = y4 - inner_h * 0.20;
    let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G {tb_x:.2} {y5:.2} m {:.2} {y5:.2} l S", tb_x + tb_w);
    let _ = writeln!(s, "BT /F2 {fs_md:.1} Tf {x_pad:.2} {:.2} Td (REVISION BLOCK) Tj ET", y4 - 14.0);
    let mut ry = y4 - 26.0;
    for (num, dt, desc) in meta.revisions.iter().take(5) {
        if ry < y5 + 8.0 {
            break;
        }
        let rev_fit = fit_pdf_cell(&format!("REV {num} | {dt} | {desc}"), fs_sm, cell_w);
        let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {ry:.2} Td ({}) Tj ET", pdf_escape(&rev_fit));
        ry -= fs_sm + 4.5;
    }

    // 6. Drawing Title, Scale & Sheet Number
    let scale_fit = fit_pdf_cell(&format!("SCALE: {}", meta.scale), fs_sm, cell_w);
    let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {:.2} Td ({}) Tj ET", y5 - 14.0, pdf_escape(&scale_fit));
    let mut ty = y5 - 26.0;
    for line in wrap_pdf_lines(sheet_title, fs_md, cell_w, 2) {
        if ty < margin + 38.0 {
            break;
        }
        let _ = writeln!(s, "BT /F2 {fs_md:.1} Tf {x_pad:.2} {ty:.2} Td ({}) Tj ET", pdf_escape(&line));
        ty -= fs_md + 2.5;
    }
    let _ = writeln!(s, "BT /F1 {fs_sm:.1} Tf {x_pad:.2} {:.2} Td (SHEET NO.) Tj ET", margin + 26.0);
    let sheet_fit = fit_pdf_cell(sheet_no, fs_lg * 1.25, cell_w);
    let _ = writeln!(s, "BT /F2 {:.1} Tf {x_pad:.2} {:.2} Td ({}) Tj ET", fs_lg * 1.25, margin + 10.0, pdf_escape(&sheet_fit));
    let _ = writeln!(s, "Q");
}

fn fmt_imperial_ft_in(meters: f64) -> String {
    if !meters.is_finite() {
        return "0'-0\"".to_string();
    }
    let total_in = (meters.abs() / 0.0254).round() as i64;
    let ft = total_in / 12;
    let inches = total_in % 12;
    format!("{ft}'-{inches}\"")
}

fn fmt_imperial_signed_ft_in(meters: f64) -> String {
    if !meters.is_finite() {
        return "+0'-0\"".to_string();
    }
    let sign = if meters < -1e-4 { "-" } else { "+" };
    format!("{sign}{}", fmt_imperial_ft_in(meters))
}

/// Draws a stroked circle (optionally filled white) in PDF using 4 cubic Bezier segments
/// while preserving the caller's active stroke color, line width, and dash state.
fn draw_pdf_circle_current_style(s: &mut String, cx: f64, cy: f64, r: f64, fill_white: bool) {
    let k = 0.5522847498 * r;
    let path = format!(
        "{:.2} {:.2} m {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c h",
        cx + r,
        cy,
        cx + r,
        cy + k,
        cx + k,
        cy + r,
        cx,
        cy + r,
        cx - k,
        cy + r,
        cx - r,
        cy + k,
        cx - r,
        cy,
        cx - r,
        cy - k,
        cx - k,
        cy - r,
        cx,
        cy - r,
        cx + k,
        cy - r,
        cx + r,
        cy - k,
        cx + r,
        cy,
    );
    if fill_white {
        let _ = writeln!(s, "q 1 g {path} B Q");
    } else {
        let _ = writeln!(s, "q {path} S Q");
    }
}

/// Draws a black-stroked circle (optionally filled white) in PDF using 4 cubic Bezier segments.
fn draw_pdf_circle(s: &mut String, cx: f64, cy: f64, r: f64, fill_white: bool) {
    let _ = writeln!(s, "q 0 G {AIA_PROJ_PT:.2} w");
    draw_pdf_circle_current_style(s, cx, cy, r, fill_white);
    let _ = writeln!(s, "Q");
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
    for r in model.rooms.values().filter(|r| r.level == level) {
        for p in &r.boundary {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
    }
    for st in model.stairs.values().filter(|st| st.base_level == level) {
        min_x = min_x.min(st.start.x).min(st.end.x);
        min_y = min_y.min(st.start.y).min(st.end.y);
        max_x = max_x.max(st.start.x).max(st.end.x);
        max_y = max_y.max(st.start.y).max(st.end.y);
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

    // Strict PDF viewport clip box (P0 #19)
    let _ = writeln!(s, "q {rx:.2} {ry:.2} {rw:.2} {rh:.2} re W n");

    // 1. Structural Grids (AIA thin 0.13mm dash-dot + circular grid bubbles at both ends)
    if !model.grids.is_empty() {
        let _ = writeln!(s, "q [8 3 1.5 3] 0 d {AIA_THIN_PT:.2} w 0.45 G");
        for g in model.grids.values() {
            let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", px(g.start.x), py(g.start.y), px(g.end.x), py(g.end.y));
        }
        let _ = writeln!(s, "Q");
        for g in model.grids.values() {
            for (bx, by) in [(px(g.start.x), py(g.start.y)), (px(g.end.x), py(g.end.y))] {
                let bx_c = bx.clamp(rx + 12.0, rx + rw - 12.0);
                let by_c = by.clamp(ry + 12.0, ry + rh - 12.0);
                draw_pdf_circle(s, bx_c, by_c, 8.5, true);
                let lbl = fit_pdf_cell(&g.name, 7.5, 14.0);
                let _ = writeln!(s, "BT /F2 7.5 Tf {:.2} {:.2} Td ({}) Tj ET", bx_c - 3.5, by_c - 2.5, pdf_escape(&lbl));
            }
        }
    }

    // 2. Cut Walls with double-line thickness + architectural poché fill + AIA heavy cut outline (0.50mm)
    for w in model.walls.values().filter(|w| w.level == level) {
        let v = w.end.minus(w.start);
        let len = v.length();
        if len <= 1e-4 {
            continue;
        }
        let half_t = (0.5 * w.thickness_m.max(0.10) * scale).max(1.8);
        let ax = px(w.start.x);
        let ay = py(w.start.y);
        let bx = px(w.end.x);
        let by = py(w.end.y);
        let dx_pt = bx - ax;
        let dy_pt = by - ay;
        let len_pt = (dx_pt * dx_pt + dy_pt * dy_pt).sqrt().max(1e-4);
        let nx = -dy_pt / len_pt * half_t;
        let ny = dx_pt / len_pt * half_t;

        if (ay - by).abs() < 0.05 {
            // Horizontal axis-aligned wall -> explicit `re f` + heavy cut `re S`
            let x0 = ax.min(bx);
            let rw_w = (bx - ax).abs().max(1.0);
            let y0 = ay - half_t;
            let rh_w = 2.0 * half_t;
            let _ = writeln!(s, "q 0.80 g {x0:.2} {y0:.2} {rw_w:.2} {rh_w:.2} re f Q");
            let _ = writeln!(s, "{AIA_CUT_PT:.2} w 0 G {x0:.2} {y0:.2} {rw_w:.2} {rh_w:.2} re S");
        } else if (ax - bx).abs() < 0.05 {
            // Vertical axis-aligned wall -> explicit `re f` + heavy cut `re S`
            let x0 = ax - half_t;
            let rw_w = 2.0 * half_t;
            let y0 = ay.min(by);
            let rh_w = (by - ay).abs().max(1.0);
            let _ = writeln!(s, "q 0.80 g {x0:.2} {y0:.2} {rw_w:.2} {rh_w:.2} re f Q");
            let _ = writeln!(s, "{AIA_CUT_PT:.2} w 0 G {x0:.2} {y0:.2} {rw_w:.2} {rh_w:.2} re S");
        } else {
            // Angled wall -> filled quad poché + heavy cut outline
            let _ = writeln!(
                s,
                "q 0.80 g 0 G {AIA_CUT_PT:.2} w {:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l {:.2} {:.2} l h B Q",
                ax + nx,
                ay + ny,
                bx + nx,
                by + ny,
                bx - nx,
                by - ny,
                ax - nx,
                ay - ny
            );
        }
        // Subtle thin 45-degree hatch ticks inside wall poché (AIA thin 0.13mm)
        let steps = ((len_pt / 12.0).floor() as usize).clamp(1, 32);
        let _ = writeln!(s, "{AIA_THIN_PT:.2} w 0.45 G");
        for si in 1..steps {
            let f = si as f64 / steps as f64;
            let mx = ax + dx_pt * f;
            let my = ay + dy_pt * f;
            let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", mx - nx, my - ny, mx + nx, my + ny);
        }
    }

    // 3. Doors (wall poché break + jamb caps + 0.25mm door leaf + 90-deg cubic-Bézier swing arc)
    for d in model.doors.values() {
        let Some(w) = model.walls.get(&d.host_wall) else {
            continue;
        };
        if w.level != level {
            continue;
        }
        let Some(dir) = w.end.minus(w.start).normalize() else {
            continue;
        };
        let p0 = w.start.plus(dir.scale(d.offset_along_wall_m));
        let p1 = w.start.plus(dir.scale(d.offset_along_wall_m + d.width_m));
        let perp = dir.perp_left();
        let half_t_pt = (0.5 * w.thickness_m.max(0.10) * scale).max(1.8) + 0.8;
        let (x0, y0) = (px(p0.x), py(p0.y));
        let (x1, y1) = (px(p1.x), py(p1.y));
        let (nx, ny) = (perp.x * half_t_pt, perp.y * half_t_pt);

        // White break masking wall poché
        let _ = writeln!(
            s,
            "q 1 g {:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l {:.2} {:.2} l h f Q",
            x0 + nx,
            y0 + ny,
            x1 + nx,
            y1 + ny,
            x1 - nx,
            y1 - ny,
            x0 - nx,
            y0 - ny
        );
        // Jamb caps
        let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G");
        let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", x0 + nx, y0 + ny, x0 - nx, y0 - ny);
        let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", x1 + nx, y1 + ny, x1 - nx, y1 - ny);

        // Door leaf (90 deg from wall direction)
        let r_pt = (d.width_m * scale).max(4.0);
        let swing_sign = if d.swing_left { 1.0 } else { -1.0 };
        let (tx, ty) = (x0 + perp.x * swing_sign * r_pt, y0 + perp.y * swing_sign * r_pt);
        let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G {x0:.2} {y0:.2} m {tx:.2} {ty:.2} l S");

        // True 90-degree cubic-Bézier quarter-circle swing arc from leaf tip (tx, ty) to strike jamb (x1, y1)
        const KAPPA: f64 = 0.552_284_749_8;
        let (ux, uy) = (dir.x * r_pt, dir.y * r_pt);
        let (vx, vy) = (perp.x * swing_sign * r_pt, perp.y * swing_sign * r_pt);
        let c1x = tx + KAPPA * ux;
        let c1y = ty + KAPPA * uy;
        let c2x = x1 + KAPPA * vx;
        let c2y = y1 + KAPPA * vy;
        let _ = writeln!(
            s,
            "q [3 2] 0 d {AIA_THIN_PT:.2} w 0.25 G {tx:.2} {ty:.2} m {c1x:.2} {c1y:.2} {c2x:.2} {c2y:.2} {x1:.2} {y1:.2} c S Q"
        );
    }

    // 4. Windows (wall break + outer/inner sills + jambs + glazing + mullions)
    for win in model.windows.values() {
        let Some(w) = model.walls.get(&win.host_wall) else {
            continue;
        };
        if w.level != level {
            continue;
        }
        let Some(dir) = w.end.minus(w.start).normalize() else {
            continue;
        };
        let p0 = w.start.plus(dir.scale(win.offset_along_wall_m));
        let p1 = w.start.plus(dir.scale(win.offset_along_wall_m + win.width_m));
        let perp = dir.perp_left();
        let half_t_pt = (0.5 * w.thickness_m.max(0.10) * scale).max(1.8);
        let (x0, y0) = (px(p0.x), py(p0.y));
        let (x1, y1) = (px(p1.x), py(p1.y));
        let (nx, ny) = (perp.x * half_t_pt, perp.y * half_t_pt);

        // White break
        let _ = writeln!(
            s,
            "q 1 g {:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l {:.2} {:.2} l h f Q",
            x0 + nx,
            y0 + ny,
            x1 + nx,
            y1 + ny,
            x1 - nx,
            y1 - ny,
            x0 - nx,
            y0 - ny
        );
        // Sill lines + center glazing (AIA medium projection 0.25mm)
        let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G");
        let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", x0 + nx, y0 + ny, x1 + nx, y1 + ny);
        let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", x0 - nx, y0 - ny, x1 - nx, y1 - ny);
        let _ = writeln!(s, "{x0:.2} {y0:.2} m {x1:.2} {y1:.2} l S");
        // Jambs + mullions
        let divisions = if win.width_m >= 2.4 {
            3
        } else if win.width_m >= 1.2 {
            2
        } else {
            1
        };
        for idx in 0..=divisions {
            let f = idx as f64 / divisions as f64;
            let mx = x0 + (x1 - x0) * f;
            let my = y0 + (y1 - y0) * f;
            let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", mx + nx, my + ny, mx - nx, my - ny);
        }
    }

    // 5. Stairs (outline + treads + diagonal cut line + UP directional arrow & label)
    for st in model.stairs.values().filter(|st| st.base_level == level) {
        let run = st.end.minus(st.start);
        let run_len = run.length();
        if run_len <= 1e-4 {
            continue;
        }
        let dir = run.scale(1.0 / run_len);
        let perp = dir.perp_left();
        let half_w = (0.5 * st.width_m).max(0.4);
        let c0 = st.start.plus(perp.scale(half_w));
        let c1 = st.end.plus(perp.scale(half_w));
        let c2 = st.end.minus(perp.scale(half_w));
        let c3 = st.start.minus(perp.scale(half_w));
        let _ = writeln!(
            s,
            "q 0.96 g 0 G {AIA_PROJ_PT:.2} w {:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l {:.2} {:.2} l h B Q",
            px(c0.x),
            py(c0.y),
            px(c1.x),
            py(c1.y),
            px(c2.x),
            py(c2.y),
            px(c3.x),
            py(c3.y)
        );
        let treads = st.risers.clamp(4, 24);
        let _ = writeln!(s, "{AIA_THIN_PT:.2} w 0.25 G");
        for ti in 1..treads {
            let f = ti as f64 / treads as f64;
            let tp = st.start.plus(dir.scale(run_len * f));
            let ta = tp.plus(perp.scale(half_w));
            let tb = tp.minus(perp.scale(half_w));
            let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", px(ta.x), py(ta.y), px(tb.x), py(tb.y));
        }
        // Diagonal cut break + UP arrow
        let mid = st.start.plus(dir.scale(run_len * 0.5));
        let ca = mid.plus(perp.scale(half_w * 1.1)).minus(dir.scale(run_len * 0.08));
        let cb = mid.minus(perp.scale(half_w * 1.1)).plus(dir.scale(run_len * 0.08));
        let a0 = st.start.plus(dir.scale(run_len * 0.15));
        let a1 = st.start.plus(dir.scale(run_len * 0.82));
        let tip_l = a1.minus(dir.scale((run_len * 0.10).min(0.35))).plus(perp.scale((half_w * 0.35).min(0.22)));
        let tip_r = a1.minus(dir.scale((run_len * 0.10).min(0.35))).minus(perp.scale((half_w * 0.35).min(0.22)));
        let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G {:.2} {:.2} m {:.2} {:.2} l S", px(ca.x), py(ca.y), px(cb.x), py(cb.y));
        let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", px(a0.x), py(a0.y), px(a1.x), py(a1.y));
        let _ = writeln!(
            s,
            "q 0 g {:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l h f Q",
            px(a1.x),
            py(a1.y),
            px(tip_l.x),
            py(tip_l.y),
            px(tip_r.x),
            py(tip_r.y)
        );
        let lbl = st.start.plus(dir.scale(run_len * 0.32));
        let _ = writeln!(s, "BT /F2 7.5 Tf {:.2} {:.2} Td (UP) Tj ET", px(lbl.x) - 5.0, py(lbl.y) + 3.0);
    }

    // 6. Structural Columns (solid dark poché + heavy cut border)
    for col in model.columns.values().filter(|c| c.base_level == level) {
        let cw = (col.width_m * scale).max(3.5);
        let cd = (col.depth_m * scale).max(3.5);
        let cx0 = px(col.position.x) - cw * 0.5;
        let cy0 = py(col.position.y) - cd * 0.5;
        let _ = writeln!(s, "q 0.25 g {cx0:.2} {cy0:.2} {cw:.2} {cd:.2} re f Q");
        let _ = writeln!(s, "{AIA_CUT_PT:.2} w 0 G {cx0:.2} {cy0:.2} {cw:.2} {cd:.2} re S");
    }

    // 7. Readable Room Tags (Room # / Name / Area SF)
    for r in model.rooms.values().filter(|r| r.level == level) {
        let c = polygon_centroid(&r.boundary);
        let area_sf = polygon_area_m2(&r.boundary) * SQM_TO_SQFT;
        let lbl = fit_pdf_cell(&format!("{} {}", r.number, r.name), 8.0, 96.0);
        let area_lbl = format!("{area_sf:.0} SF");
        let cx_p = px(c.x);
        let cy_p = py(c.y);
        let _ = writeln!(s, "q 0.98 g 0.55 G {AIA_THIN_PT:.2} w {:.2} {:.2} 84.00 20.00 re B Q", cx_p - 42.0, cy_p - 9.0);
        let _ = writeln!(s, "BT /F2 7.8 Tf {:.2} {:.2} Td ({}) Tj ET", cx_p - 38.0, cy_p + 2.0, pdf_escape(&lbl));
        let _ = writeln!(s, "BT /F1 6.8 Tf {:.2} {:.2} Td ({}) Tj ET", cx_p - 16.0, cy_p - 6.5, pdf_escape(&area_lbl));
    }

    // 8. Automated Exterior Dimension Chains (Overall + Grid-to-Grid in Imperial Feet-Inches)
    {
        let span_x_m = (max_x - min_x).max(0.0);
        let span_y_m = (max_y - min_y).max(0.0);
        let bx0 = px(min_x);
        let bx1 = px(max_x);
        let by0 = py(min_y);
        let by1 = py(max_y);
        let dim_y = (by1 + 16.0).min(ry + rh - 14.0);
        let _ = writeln!(s, "q {AIA_THIN_PT:.2} w 0.15 G");
        let _ = writeln!(s, "{bx0:.2} {:.2} m {bx0:.2} {:.2} l S", by1 + 4.0, dim_y + 4.0);
        let _ = writeln!(s, "{bx1:.2} {:.2} m {bx1:.2} {:.2} l S", by1 + 4.0, dim_y + 4.0);
        let _ = writeln!(s, "{bx0:.2} {dim_y:.2} m {bx1:.2} {dim_y:.2} l S");
        let _ = writeln!(
            s,
            "{AIA_PROJ_PT:.2} w {:.2} {:.2} m {:.2} {:.2} l S {:.2} {:.2} m {:.2} {:.2} l S",
            bx0 - 3.0,
            dim_y - 3.0,
            bx0 + 3.0,
            dim_y + 3.0,
            bx1 - 3.0,
            dim_y - 3.0,
            bx1 + 3.0,
            dim_y + 3.0
        );
        let _ = writeln!(s, "Q");
        let dim_x_lbl = fmt_imperial_ft_in(span_x_m);
        let _ = writeln!(s, "BT /F2 8.0 Tf {:.2} {:.2} Td ({}) Tj ET", 0.5 * (bx0 + bx1) - 16.0, dim_y + 3.5, pdf_escape(&dim_x_lbl));

        let dim_x = (bx0 - 16.0).max(rx + 18.0);
        let _ = writeln!(s, "q {AIA_THIN_PT:.2} w 0.15 G");
        let _ = writeln!(s, "{:.2} {by0:.2} m {:.2} {by0:.2} l S", bx0 - 4.0, dim_x - 4.0);
        let _ = writeln!(s, "{:.2} {by1:.2} m {:.2} {by1:.2} l S", bx0 - 4.0, dim_x - 4.0);
        let _ = writeln!(s, "{dim_x:.2} {by0:.2} m {dim_x:.2} {by1:.2} l S");
        let _ = writeln!(s, "Q");
        let dim_y_lbl = fmt_imperial_ft_in(span_y_m);
        let _ = writeln!(s, "BT /F2 7.5 Tf {:.2} {:.2} Td ({}) Tj ET", dim_x - 16.0, 0.5 * (by0 + by1), pdf_escape(&dim_y_lbl));

        // Grid-to-grid intermediate X & Y dimension chains (P0 #18)
        let mut v_grids: Vec<f64> =
            model.grids.values().filter(|g| (g.start.x - g.end.x).abs() <= 0.15).map(|g| 0.5 * (g.start.x + g.end.x)).collect();
        v_grids.sort_by(f64::total_cmp);
        v_grids.dedup_by(|a, b| (*a - *b).abs() <= 0.05);
        if v_grids.len() >= 2 {
            let gy_dim = (by1 + 8.0).min(dim_y - 6.0);
            for pair in v_grids.windows(2) {
                let gx0 = px(pair[0]);
                let gx1 = px(pair[1]);
                let d_m = (pair[1] - pair[0]).abs();
                if (gx1 - gx0).abs() >= 18.0 {
                    let _ = writeln!(s, "q {AIA_THIN_PT:.2} w 0.30 G {gx0:.2} {gy_dim:.2} m {gx1:.2} {gy_dim:.2} l S Q");
                    let glbl = fmt_imperial_ft_in(d_m);
                    let _ =
                        writeln!(s, "BT /F1 6.8 Tf {:.2} {:.2} Td ({}) Tj ET", 0.5 * (gx0 + gx1) - 10.0, gy_dim + 2.0, pdf_escape(&glbl));
                }
            }
        }
        let mut h_grids: Vec<f64> =
            model.grids.values().filter(|g| (g.start.y - g.end.y).abs() <= 0.15).map(|g| 0.5 * (g.start.y + g.end.y)).collect();
        h_grids.sort_by(f64::total_cmp);
        h_grids.dedup_by(|a, b| (*a - *b).abs() <= 0.05);
        if h_grids.len() >= 2 {
            let gx_dim = (bx0 - 8.0).max(dim_x + 6.0);
            for pair in h_grids.windows(2) {
                let gy0 = py(pair[0]);
                let gy1 = py(pair[1]);
                let d_m = (pair[1] - pair[0]).abs();
                if (gy1 - gy0).abs() >= 18.0 {
                    let _ = writeln!(s, "q {AIA_THIN_PT:.2} w 0.30 G {gx_dim:.2} {gy0:.2} m {gx_dim:.2} {gy1:.2} l S Q");
                    let glbl = fmt_imperial_ft_in(d_m);
                    let _ =
                        writeln!(s, "BT /F1 6.8 Tf {:.2} {:.2} Td ({}) Tj ET", gx_dim - 14.0, 0.5 * (gy0 + gy1) - 2.0, pdf_escape(&glbl));
                }
            }
        }

        // Section A-A (A-301.00) & South Elevation (A-201.00) Callout Bubbles
        let sec_y = 0.5 * (by0 + by1);
        let call_x = (bx1 + 16.0).min(rx + rw - 16.0);
        let _ = writeln!(
            s,
            "q [10 4 2 4] 0 d {AIA_THIN_PT:.2} w 0 G {:.2} {sec_y:.2} m {call_x:.2} {sec_y:.2} l S Q",
            (bx0 - 12.0).max(rx + 14.0)
        );
        draw_pdf_circle(s, call_x, sec_y, 11.0, true);
        let _ = writeln!(s, "q {AIA_THIN_PT:.2} w 0 G {:.2} {sec_y:.2} m {:.2} {sec_y:.2} l S Q", call_x - 11.0, call_x + 11.0);
        let _ = writeln!(s, "BT /F2 6.5 Tf {:.2} {:.2} Td (A-A) Tj ET", call_x - 6.0, sec_y + 2.5);
        let _ = writeln!(s, "BT /F1 5.5 Tf {:.2} {:.2} Td (A-301.00) Tj ET", call_x - 10.5, sec_y - 7.5);

        let elev_x = 0.5 * (bx0 + bx1);
        let elev_y = (by0 - 18.0).max(ry + 36.0);
        draw_pdf_circle(s, elev_x, elev_y, 10.0, true);
        let _ = writeln!(s, "BT /F2 6.0 Tf {:.2} {:.2} Td (S) Tj ET", elev_x - 2.0, elev_y + 2.0);
        let _ = writeln!(s, "BT /F1 5.2 Tf {:.2} {:.2} Td (A-201.00) Tj ET", elev_x - 9.5, elev_y - 7.0);
    }

    // 9. North Arrow & Graphic Scale Bar in bottom corners of plan viewport
    {
        let nx = rx + rw - 24.0;
        let ny = ry + 24.0;
        draw_pdf_circle(s, nx, ny, 13.0, true);
        let _ = writeln!(s, "q 0 g {nx:.2} {:.2} m {:.2} {:.2} l {nx:.2} {:.2} l h f Q", ny + 12.0, nx - 5.0, ny - 4.0, ny - 1.0);
        let _ = writeln!(s, "BT /F2 8.0 Tf {:.2} {:.2} Td (N) Tj ET", nx - 2.8, ny - 11.5);

        let sb_x = rx + 14.0;
        let sb_y = ry + 14.0;
        let seg_pt = (4.0 * 0.3048 * scale).clamp(18.0, 44.0);
        let _ = writeln!(s, "q 0 g {sb_x:.2} {sb_y:.2} {seg_pt:.2} 5.00 re f Q");
        let _ = writeln!(s, "q 1 g 0 G {AIA_THIN_PT:.2} w {:.2} {sb_y:.2} {seg_pt:.2} 5.00 re B Q", sb_x + seg_pt);
        let _ = writeln!(s, "q 0 g {:.2} {sb_y:.2} {:.2} 5.00 re f Q", sb_x + 2.0 * seg_pt, 2.0 * seg_pt);
        let _ = writeln!(s, "q 0 G {AIA_THIN_PT:.2} w {sb_x:.2} {sb_y:.2} {:.2} 5.00 re S Q", 4.0 * seg_pt);
        let _ = writeln!(s, "BT /F1 6.5 Tf {sb_x:.2} {:.2} Td (0') Tj ET", sb_y + 7.5);
        let _ = writeln!(s, "BT /F1 6.5 Tf {:.2} {:.2} Td (4') Tj ET", sb_x + seg_pt - 2.0, sb_y + 7.5);
        let _ = writeln!(s, "BT /F1 6.5 Tf {:.2} {:.2} Td (8') Tj ET", sb_x + 2.0 * seg_pt - 2.0, sb_y + 7.5);
        let _ = writeln!(s, "BT /F1 6.5 Tf {:.2} {:.2} Td (16' SCALE BAR) Tj ET", sb_x + 4.0 * seg_pt - 4.0, sb_y + 7.5);
    }

    let _ = writeln!(s, "Q");
}

fn draw_hlr_in_rect(s: &mut String, model: &BimModel, preset: ViewPreset, rx: f64, ry: f64, rw: f64, rh: f64) {
    let built = model.build_meshes();
    let mesh_refs: Vec<(String, &revcraft_engineering::geom::PolyMesh)> =
        built.iter().map(|(name, _, _, mesh)| (name.clone(), mesh)).collect();
    let bbox = model.model_bbox().unwrap_or_else(|| Aabb3::new(Vec3::ZERO, Vec3::new(10.0, 10.0, 3.0)));
    let plane = preset.section_plane(bbox);
    let is_section = matches!(preset, ViewPreset::SectionAA);
    let cfg = HlrConfig { visibility: VisibilityMode::CullHidden, clip_front: is_section, ..HlrConfig::default() };
    let hlr = compute_hlr(&mesh_refs, &plane, &cfg);
    let pad = 26.0;
    let span_u = (hlr.max_uv.x - hlr.min_uv.x).max(1.0);
    let span_v = (hlr.max_uv.y - hlr.min_uv.y).max(1.0);
    let scale = ((rw - 2.0 * pad) / span_u).min((rh - 2.0 * pad - 18.0) / span_v).max(0.1);
    let ox = rx + pad + ((rw - 2.0 * pad) - span_u * scale) * 0.5 - hlr.min_uv.x * scale;
    let oy = ry + pad + ((rh - 2.0 * pad - 18.0) - span_v * scale) * 0.5 - hlr.min_uv.y * scale;
    let pu = |u: f64| ox + u * scale;
    let pv = |v: f64| oy + v * scale;

    // Viewport border outside clip, then strict PDF clip box `re W n`
    let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0.4 G {rx:.2} {ry:.2} {rw:.2} {rh:.2} re S");
    let _ = writeln!(s, "q {rx:.2} {ry:.2} {rw:.2} {rh:.2} re W n");
    let _ = writeln!(s, "BT /F2 9.5 Tf {:.2} {:.2} Td ({}) Tj ET", rx + 10.0, ry + rh - 16.0, pdf_escape(preset.label()));

    // 1. Cut-loop poché fills (AIA heavy cut 0.50mm)
    for cl in &hlr.cut_loops {
        if cl.points.len() >= 3 {
            let mut path = format!("q 0.80 g 0 G {AIA_CUT_PT:.2} w {:.2} {:.2} m", pu(cl.points[0].x), pv(cl.points[0].y));
            for p in &cl.points[1..] {
                let _ = write!(path, " {:.2} {:.2} l", pu(p.x), pv(p.y));
            }
            path.push_str(" h B Q");
            let _ = writeln!(s, "{path}");
        }
    }

    // 2. Section cut floor slabs & roof assemblies poché (`re f` + heavy cut outline)
    if is_section {
        let level_elev = |name: &str| model.levels.get(name).map_or(0.0, |l| l.elevation_m);
        for fl in model.floors.values() {
            if fl.boundary.is_empty() {
                continue;
            }
            let z_top = level_elev(&fl.level);
            let z_bot = z_top - fl.thickness_m.max(0.15);
            let (mut u_min, mut u_max) = (f64::INFINITY, f64::NEG_INFINITY);
            for p in &fl.boundary {
                let (u, _, _) = plane.project(Vec3::new(p.x, p.y, z_top));
                u_min = u_min.min(u);
                u_max = u_max.max(u);
            }
            if u_min.is_finite() && u_max > u_min {
                let (_, v_top, _) = plane.project(Vec3::new(plane.origin.x, plane.origin.y, z_top));
                let (_, v_bot, _) = plane.project(Vec3::new(plane.origin.x, plane.origin.y, z_bot));
                let sx0 = pu(u_min);
                let sw = (pu(u_max) - sx0).max(2.0);
                let sy0 = pv(v_bot);
                let sh = (pv(v_top) - sy0).abs().max(2.5);
                let _ = writeln!(s, "q 0.78 g {sx0:.2} {sy0:.2} {sw:.2} {sh:.2} re f Q");
                let _ = writeln!(s, "{AIA_CUT_PT:.2} w 0 G {sx0:.2} {sy0:.2} {sw:.2} {sh:.2} re S");
            }
        }
        for rf in model.roofs.values() {
            if rf.boundary.is_empty() {
                continue;
            }
            let z_bot = level_elev(&rf.level) + 3.0;
            let z_top = z_bot + rf.thickness_m.max(0.20);
            let (mut u_min, mut u_max) = (f64::INFINITY, f64::NEG_INFINITY);
            for p in &rf.boundary {
                let (u, _, _) = plane.project(Vec3::new(p.x, p.y, z_top));
                u_min = u_min.min(u);
                u_max = u_max.max(u);
            }
            if u_min.is_finite() && u_max > u_min {
                let (_, v_top, _) = plane.project(Vec3::new(plane.origin.x, plane.origin.y, z_top));
                let (_, v_bot, _) = plane.project(Vec3::new(plane.origin.x, plane.origin.y, z_bot));
                let sx0 = pu(u_min);
                let sw = (pu(u_max) - sx0).max(2.0);
                let sy0 = pv(v_bot);
                let sh = (pv(v_top) - sy0).abs().max(2.5);
                let _ = writeln!(s, "q 0.72 g {sx0:.2} {sy0:.2} {sw:.2} {sh:.2} re f Q");
                let _ = writeln!(s, "{AIA_CUT_PT:.2} w 0 G {sx0:.2} {sy0:.2} {sw:.2} {sh:.2} re S");
            }
        }
    }

    // 3. Heavy Ground / Grade Line + diagonal earth hatch below grade
    {
        let grade_z = model.levels.values().map(|l| l.elevation_m).fold(f64::INFINITY, f64::min);
        let grade_z = if grade_z.is_finite() { grade_z } else { 0.0 };
        let (_, v_grade, _) = plane.project(Vec3::new(plane.origin.x, plane.origin.y, grade_z));
        let gy = pv(v_grade).clamp(ry + 16.0, ry + rh - 24.0);
        let gx0 = rx + 12.0;
        let gx1 = rx + rw - 12.0;
        let _ = writeln!(s, "2.10 w 0 G {gx0:.2} {gy:.2} m {gx1:.2} {gy:.2} l S");
        let _ = writeln!(s, "{AIA_THIN_PT:.2} w 0.35 G");
        let mut hx = gx0 + 10.0;
        while hx + 10.0 < gx1 {
            let _ = writeln!(s, "{hx:.2} {gy:.2} m {:.2} {:.2} l S", hx - 8.0, gy - 9.0);
            hx += 16.0;
        }
    }

    // 4. Projected HLR segments with AIA lineweight hierarchy
    for seg in &hlr.segments {
        if !seg.visible {
            continue;
        }
        let lw = match seg.kind {
            EdgeKind::CutContour => AIA_CUT_PT,
            EdgeKind::Boundary | EdgeKind::Silhouette => AIA_PROJ_PT,
            EdgeKind::Crease => AIA_THIN_PT,
        };
        let _ = writeln!(s, "{lw:.2} w 0 G {:.2} {:.2} m {:.2} {:.2} l S", pu(seg.a.x), pv(seg.a.y), pu(seg.b.x), pv(seg.b.y));
    }

    // 5. Level Datum Target Markers (EL. +0'-0", EL. +14'-0", T.O. PARAPET) + Vertical Floor-to-Floor Dimension Chains
    {
        let lvls_sorted = sorted_levels(model);
        let mut datum_pts: Vec<(f64, f64)> = Vec::new();
        let datum_x_end = rx + rw - 110.0;
        for (lvl_name, elev_m) in &lvls_sorted {
            let (_, v_lvl, _) = plane.project(Vec3::new(plane.origin.x, plane.origin.y, *elev_m));
            let ly = pv(v_lvl);
            if ly >= ry + 14.0 && ly <= ry + rh - 20.0 {
                let _ =
                    writeln!(s, "q [8 3 1.5 3] 0 d {AIA_THIN_PT:.2} w 0.45 G {:.2} {ly:.2} m {datum_x_end:.2} {ly:.2} l S Q", rx + 36.0);
                draw_pdf_circle(s, datum_x_end + 6.0, ly, 5.0, true);
                let el_lbl = fit_pdf_cell(&format!("{} EL. {}", lvl_name, fmt_imperial_signed_ft_in(*elev_m)), 7.2, 92.0);
                let _ = writeln!(s, "BT /F2 7.2 Tf {:.2} {:.2} Td ({}) Tj ET", datum_x_end + 14.0, ly - 2.5, pdf_escape(&el_lbl));
                datum_pts.push((ly, *elev_m));
            }
        }
        // Vertical floor-to-floor dimension chain on left side
        if datum_pts.len() >= 2 {
            let dim_x = rx + 26.0;
            for pair in datum_pts.windows(2) {
                let (y0, e0) = pair[0];
                let (y1, e1) = pair[1];
                let dh = (e1 - e0).abs();
                if dh > 0.01 && (y1 - y0).abs() >= 10.0 {
                    let _ = writeln!(s, "q {AIA_THIN_PT:.2} w 0.15 G {dim_x:.2} {y0:.2} m {dim_x:.2} {y1:.2} l S Q");
                    let dh_lbl = fmt_imperial_ft_in(dh);
                    let _ = writeln!(s, "BT /F2 7.2 Tf {:.2} {:.2} Td ({}) Tj ET", rx + 4.0, 0.5 * (y0 + y1) - 2.5, pdf_escape(&dh_lbl));
                }
            }
        }
        // Projected vertical grid bubbles along top of elevation/section
        for g in model.grids.values() {
            let mid_g = Vec3::new(0.5 * (g.start.x + g.end.x), 0.5 * (g.start.y + g.end.y), 0.0);
            let (u_g, _, _) = plane.project(mid_g);
            let gx = pu(u_g);
            if gx >= rx + 40.0 && gx <= datum_x_end - 8.0 {
                let gy_top = ry + rh - 26.0;
                let _ =
                    writeln!(s, "q [8 3 1.5 3] 0 d {AIA_THIN_PT:.2} w 0.55 G {gx:.2} {:.2} m {gx:.2} {:.2} l S Q", ry + 14.0, gy_top - 8.0);
                draw_pdf_circle(s, gx, gy_top, 7.0, true);
                let _ = writeln!(
                    s,
                    "BT /F2 6.8 Tf {:.2} {:.2} Td ({}) Tj ET",
                    gx - 3.0,
                    gy_top - 2.5,
                    pdf_escape(&fit_pdf_cell(&g.name, 6.8, 12.0))
                );
            }
        }
    }

    let _ = writeln!(s, "Q");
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

fn rcp_sheet_number(idx: usize, level_count: usize) -> String {
    if level_count <= 10 && idx < 10 { format!("A-{:03}.00", 111 + idx) } else { format!("A-111.R{:02}", idx + 1) }
}

fn life_safety_sheet_number(idx: usize) -> String {
    if idx < 99 { format!("LS-{:03}.00", 101 + idx) } else { format!("LS-199.{:02}", idx - 98) }
}

fn paginated_sheet_entries(prefix: &str, base_title: &str, row_count: usize, rows_per_page: usize) -> Vec<(String, String)> {
    let page_count = row_count.saturating_add(1).div_ceil(rows_per_page.max(1)).max(1);
    (0..page_count)
        .map(|p_idx| {
            let no = format!("{prefix}.{p_idx:02}");
            let title = if page_count == 1 { base_title.to_string() } else { format!("{base_title} (CONT. {}/{})", p_idx + 1, page_count) };
            (no, title)
        })
        .collect()
}

struct PaginatedScheduleSpec<'a> {
    sheet_prefix: &'a str,
    base_title: &'a str,
    banner_prefix: &'a str,
    col_hdrs: &'a [&'a str],
    col_fracs: &'a [f64],
    rows: &'a [Vec<String>],
    total_row: &'a [String],
}

#[allow(clippy::too_many_arguments)]
fn render_paginated_schedule_sheets(
    spec: &PaginatedScheduleSpec<'_>,
    project_name: &str,
    meta: &ResolvedDobMeta,
    w: f64,
    h: f64,
    draw_x: f64,
    draw_y: f64,
    draw_w: f64,
    draw_h: f64,
    sched_cols: usize,
    rows_per_col: usize,
    sched_row_h: f64,
    sched_hdr_h: f64,
    sched_top_reserve: f64,
) -> Vec<PdfSheetPage> {
    let n_cols = spec.col_hdrs.len().min(spec.col_fracs.len());
    if n_cols == 0 {
        return Vec::new();
    }
    let sched_cols = sched_cols.max(1);
    let rows_per_col = rows_per_col.max(1);
    let rows_per_page = sched_cols.saturating_mul(rows_per_col).max(1);
    let total_rows = spec.rows.len();
    let page_count = total_rows.saturating_add(1).div_ceil(rows_per_page).max(1);
    let col_gap: f64 = 20.0;
    let col_w: f64 = (draw_w - 24.0 - col_gap * (sched_cols.saturating_sub(1) as f64)) / (sched_cols as f64);
    let cell_fs: f64 = if draw_h >= 1000.0 { 8.5 } else { 6.5 };

    let mut out = Vec::with_capacity(page_count);
    let mut row_cursor: usize = 0;
    let mut total_emitted = false;

    for p_idx in 0..page_count {
        let sheet_no = format!("{}.{p_idx:02}", spec.sheet_prefix);
        let sheet_title =
            if page_count == 1 { spec.base_title.to_string() } else { format!("{} ({}/{})", spec.base_title, p_idx + 1, page_count) };
        let mut s = String::with_capacity(8192);
        draw_dob_title_block(&mut s, w, h, project_name, &sheet_no, &sheet_title, meta);
        let _ = writeln!(s, "q {draw_x:.2} {draw_y:.2} {draw_w:.2} {draw_h:.2} re W n");

        let hdr_banner = fit_pdf_cell(
            &format!("{} | ITEMS: {} | SHEET {}/{}", spec.banner_prefix, total_rows, p_idx + 1, page_count),
            11.5,
            draw_w - 24.0,
        );
        let _ = writeln!(s, "BT /F2 11.5 Tf {:.2} {:.2} Td ({}) Tj ET", draw_x + 12.0, draw_y + draw_h - 26.0, pdf_escape(&hdr_banner));

        let table_top = draw_y + draw_h - sched_top_reserve;
        for c_idx in 0..sched_cols {
            if row_cursor >= total_rows && total_emitted {
                break;
            }
            let tx = draw_x + 12.0 + (c_idx as f64) * (col_w + col_gap);
            let remaining = total_rows.saturating_sub(row_cursor);
            let take_rows = remaining.min(rows_per_col);
            let include_total_here = !total_emitted && (row_cursor + take_rows >= total_rows) && (take_rows < rows_per_col);

            let mut cx_offs = Vec::with_capacity(n_cols + 1);
            cx_offs.push(tx);
            for ci in 0..n_cols {
                let prev = *cx_offs.last().unwrap_or(&tx);
                cx_offs.push(prev + col_w * spec.col_fracs[ci]);
            }

            let hdr_y = table_top - sched_hdr_h;
            let _ = writeln!(s, "q 0.88 g {tx:.2} {hdr_y:.2} {col_w:.2} {sched_hdr_h:.2} re f Q");
            let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G {tx:.2} {hdr_y:.2} {col_w:.2} {sched_hdr_h:.2} re S");
            for ci in 0..n_cols {
                let lbl = fit_pdf_cell(spec.col_hdrs[ci], cell_fs, (cx_offs[ci + 1] - cx_offs[ci] - 4.0).max(12.0));
                let _ = writeln!(
                    s,
                    "BT /F2 {cell_fs:.1} Tf {:.2} {:.2} Td ({}) Tj ET",
                    cx_offs[ci] + 3.0,
                    hdr_y + (sched_hdr_h - cell_fs) * 0.5 + 1.0,
                    pdf_escape(&lbl)
                );
            }

            let mut cur_y = hdr_y;
            for local_r in 0..take_rows {
                let row = &spec.rows[row_cursor];
                row_cursor += 1;
                cur_y -= sched_row_h;
                if local_r % 2 == 0 {
                    let _ = writeln!(s, "q 0.96 g {tx:.2} {cur_y:.2} {col_w:.2} {sched_row_h:.2} re f Q");
                }
                let _ = writeln!(s, "{AIA_THIN_PT:.2} w 0.45 G {tx:.2} {cur_y:.2} m {:.2} {cur_y:.2} l S", tx + col_w);
                let text_y = cur_y + (sched_row_h - cell_fs) * 0.5 + 1.0;
                for ci in 0..n_cols {
                    let raw = row.get(ci).map(String::as_str).unwrap_or("");
                    let cell_txt = fit_pdf_cell(raw, cell_fs, (cx_offs[ci + 1] - cx_offs[ci] - 5.0).max(10.0));
                    let _ = writeln!(s, "BT /F1 {cell_fs:.1} Tf {:.2} {text_y:.2} Td ({}) Tj ET", cx_offs[ci] + 3.0, pdf_escape(&cell_txt));
                }
            }

            if include_total_here {
                cur_y -= sched_row_h;
                let _ = writeln!(s, "q 0.90 g {tx:.2} {cur_y:.2} {col_w:.2} {sched_row_h:.2} re f Q");
                let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G {tx:.2} {cur_y:.2} {col_w:.2} {sched_row_h:.2} re S");
                let text_y = cur_y + (sched_row_h - cell_fs) * 0.5 + 1.0;
                for ci in 0..n_cols {
                    let raw = spec.total_row.get(ci).map(String::as_str).unwrap_or("");
                    if raw.is_empty() {
                        continue;
                    }
                    let cell_txt = fit_pdf_cell(raw, cell_fs, (cx_offs[ci + 1] - cx_offs[ci] - 5.0).max(10.0));
                    let _ = writeln!(s, "BT /F2 {cell_fs:.1} Tf {:.2} {text_y:.2} Td ({}) Tj ET", cx_offs[ci] + 3.0, pdf_escape(&cell_txt));
                }
                total_emitted = true;
            }

            let table_h = table_top - cur_y;
            let _ = writeln!(s, "{AIA_THIN_PT:.2} w 0.35 G");
            for &vx in &cx_offs[1..n_cols] {
                let _ = writeln!(s, "{vx:.2} {cur_y:.2} m {vx:.2} {table_top:.2} l S");
            }
            let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G {tx:.2} {cur_y:.2} {col_w:.2} {table_h:.2} re S");
        }

        let _ = writeln!(s, "Q");
        out.push(PdfSheetPage { stream: s });
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn render_assembly_type_legend_sheet(
    model: &BimModel,
    meta: &ResolvedDobMeta,
    w: f64,
    h: f64,
    draw_x: f64,
    draw_y: f64,
    draw_w: f64,
    draw_h: f64,
) -> PdfSheetPage {
    let mut s = String::with_capacity(8192);
    draw_dob_title_block(&mut s, w, h, &model.project_name, "A-605.00", "WALL & FLOOR ASSEMBLY TYPE LEGEND", meta);
    let _ = writeln!(s, "q {draw_x:.2} {draw_y:.2} {draw_w:.2} {draw_h:.2} re W n");
    let _ = writeln!(
        s,
        "BT /F2 11.5 Tf {:.2} {:.2} Td (WALL, FLOOR & ROOF ASSEMBLY TYPE LEGEND - GRAPHIC CUT DETAILS & RATINGS) Tj ET",
        draw_x + 12.0,
        draw_y + draw_h - 26.0
    );

    // Collect distinct assembly archetypes from the model (falling back to standard baseline assemblies)
    let mut wall_types: Vec<(String, String, f64, &'static str, &'static str, &'static str, &'static str)> = Vec::new();
    let mut seen_keys: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut sorted_walls: Vec<_> = model.walls.values().collect();
    sorted_walls.sort_by_key(|wl| wl.id);
    for wl in sorted_walls {
        let thick_mm = (wl.thickness_m * 1000.0).round() as i64;
        let upper = format!("{} {}", wl.assembly_type, wl.name).to_ascii_uppercase();
        let key = format!("{}_{thick_mm}", wl.assembly_type);
        if !seen_keys.insert(key) {
            continue;
        }
        let idx = wall_types.len() + 1;
        let (fire, ul, stc, rval, layers) = if upper.contains("2-HR") || upper.contains("FIRE") || thick_mm >= 280 {
            ("2-HR", "UL U419", "STC 56", "R-24", "4\" FACE BRICK + 2\" CAVITY + 3\" RIGID INSUL + 6\" MTL STUD + (2) 5/8\" TYPE X GWB")
        } else if upper.contains("1-HR") || thick_mm >= 180 {
            ("1-HR", "UL U465", "STC 50", "R-13", "5/8\" TYPE X GWB EA. SIDE + 3-5/8\" MTL STUD @ 16\" O.C. + SOUND BATT")
        } else {
            ("NON-RATED", "GA WP 1080", "STC 45", "R-11", "5/8\" GWB EA. SIDE + 3-5/8\" MTL STUD @ 16\" O.C. + ACOUSTIC BATT")
        };
        wall_types.push((format!("W{idx}"), format!("{} — {layers}", wl.assembly_type), wl.thickness_m, fire, ul, stc, rval));
        if wall_types.len() >= 4 {
            break;
        }
    }
    if wall_types.is_empty() {
        wall_types.push((
            "W1".to_string(),
            "EXTERIOR MASONRY CAVITY — 4\" BRICK + 2\" AIR + 3\" XPS + 6\" STUD + (2) 5/8\" TYPE X GWB".to_string(),
            0.30,
            "2-HR",
            "UL U419",
            "STC 56",
            "R-24",
        ));
    }
    // Always include a 2-HR fire-barrier interior shaft/corridor type + concrete floor & insulated roof assemblies
    wall_types.push((
        format!("W{}", wall_types.len() + 1),
        "2-HR FIRE BARRIER CORRIDOR — (2) 5/8\" TYPE X GWB EA. SIDE + 3-5/8\" STUD + MINERAL WOOL".to_string(),
        0.18,
        "2-HR",
        "UL U411",
        "STC 55",
        "R-13",
    ));
    let floor_thick = model.floors.values().next().map(|f| f.thickness_m).unwrap_or(0.25);
    wall_types.push((
        "F1".to_string(),
        "CONCRETE FLOOR SLAB — 8\" NORMAL-WEIGHT CONCRETE SLAB ON COMPOSITE DECK + ACOUSTIC MAT".to_string(),
        floor_thick,
        "2-HR",
        "UL D916",
        "STC 58",
        "R-10",
    ));
    let roof_thick = model.roofs.values().next().map(|r| r.thickness_m).unwrap_or(0.30);
    wall_types.push((
        "R1".to_string(),
        "LOW-SLOPE ROOF ASSEMBLY — TPO MEMBRANE + 5\" POLYISO INSUL + VAPOR BARRIER + CONCRETE DECK".to_string(),
        roof_thick,
        "2-HR",
        "UL P902",
        "STC 52",
        "R-38",
    ));

    let card_h = ((draw_h - 68.0) / (wall_types.len().max(1) as f64)).clamp(58.0, 128.0);
    let fs_hd = if draw_h >= 1000.0 { 9.5 } else { 7.5 };
    let fs_bd = if draw_h >= 1000.0 { 8.0 } else { 6.5 };
    let mut cy = draw_y + draw_h - 46.0;

    for (code, desc, thick_m, fire, ul, stc, rval) in &wall_types {
        let box_y = cy - card_h + 6.0;
        let box_h = card_h - 10.0;
        if box_y < draw_y + 10.0 {
            break;
        }
        let _ = writeln!(s, "q 0.98 g 0 G {AIA_PROJ_PT:.2} w {:.2} {box_y:.2} {:.2} {box_h:.2} re B Q", draw_x + 12.0, draw_w - 24.0);

        // Graphic cut detail on left (width ~110pt): outer finish + hatched core + inner finish + thickness dim
        let gx = draw_x + 24.0;
        let gy = box_y + 10.0;
        let gw: f64 = 92.0;
        let gh = (box_h - 20.0).max(20.0);
        let layer_w = (gw * 0.16).clamp(8.0, 16.0);
        let core_x = gx + layer_w;
        let core_w = gw - 2.0 * layer_w;
        // Finish layers
        let _ = writeln!(s, "q 0.88 g 0 G {AIA_CUT_PT:.2} w {gx:.2} {gy:.2} {layer_w:.2} {gh:.2} re B Q");
        let _ = writeln!(s, "q 0.88 g 0 G {AIA_CUT_PT:.2} w {:.2} {gy:.2} {layer_w:.2} {gh:.2} re B Q", gx + gw - layer_w);
        // Core with 45-degree poché hatch
        let _ = writeln!(s, "q 0.78 g 0 G {AIA_CUT_PT:.2} w {core_x:.2} {gy:.2} {core_w:.2} {gh:.2} re B Q");
        let _ = writeln!(s, "q {AIA_THIN_PT:.2} w 0.35 G");
        let ticks = 5usize;
        for ti in 1..ticks {
            let f = ti as f64 / ticks as f64;
            let hy = gy + gh * f;
            let _ = writeln!(s, "{core_x:.2} {hy:.2} m {:.2} {:.2} l S", core_x + core_w, (hy + 10.0).min(gy + gh));
        }
        let _ = writeln!(s, "Q");

        // Assembly metadata on right
        let tx = gx + gw + 18.0;
        let tw = (draw_w - 24.0 - gw - 42.0).max(120.0);
        let thick_str = format!("{} ({:.0} mm)", fmt_imperial_ft_in(*thick_m), thick_m * 1000.0);
        let title_line =
            fit_pdf_cell(&format!("TYPE {code}  |  THICKNESS: {thick_str}  |  FIRE: {fire}  |  {ul}  |  {stc}  |  {rval}"), fs_hd, tw);
        let _ = writeln!(s, "BT /F2 {fs_hd:.1} Tf {tx:.2} {:.2} Td ({}) Tj ET", box_y + box_h - 18.0, pdf_escape(&title_line));
        let mut ly = box_y + box_h - 32.0;
        for line in wrap_pdf_lines(desc, fs_bd, tw, 2) {
            let _ = writeln!(s, "BT /F1 {fs_bd:.1} Tf {tx:.2} {ly:.2} Td ({}) Tj ET", pdf_escape(&line));
            ly -= fs_bd + 3.5;
        }
        cy -= card_h;
    }

    let _ = writeln!(s, "Q");
    PdfSheetPage { stream: s }
}

#[allow(clippy::too_many_arguments)]
fn draw_egress_overlay_in_rect(
    s: &mut String,
    model: &BimModel,
    life_safety: &NycLifeSafetyReport,
    level: &str,
    rx: f64,
    ry: f64,
    rw: f64,
    rh: f64,
) {
    // 1. Render base architectural plan
    draw_plan_in_rect(s, model, level, rx, ry, rw, rh);

    // Recompute identical transform so egress graphics align 1:1 with the floor plan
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
    for r in model.rooms.values().filter(|r| r.level == level) {
        for p in &r.boundary {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
    }
    for st in model.stairs.values().filter(|st| st.base_level == level) {
        min_x = min_x.min(st.start.x).min(st.end.x);
        min_y = min_y.min(st.start.y).min(st.end.y);
        max_x = max_x.max(st.start.x).max(st.end.x);
        max_y = max_y.max(st.start.y).max(st.end.y);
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

    let _ = writeln!(s, "q {rx:.2} {ry:.2} {rw:.2} {rh:.2} re W n");

    // 2. Highlight fire-rated walls (bold dashed red-orange overlay)
    let _ = writeln!(s, "q [8 4] 0 d 2.20 w 0.78 0.16 0.08 RG");
    for w in model.walls.values().filter(|w| w.level == level) {
        let upper = format!("{} {}", w.assembly_type, w.name).to_ascii_uppercase();
        if upper.contains("FIRE") || upper.contains("2-HR") || upper.contains("1-HR") || w.thickness_m >= 0.25 {
            let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", px(w.start.x), py(w.start.y), px(w.end.x), py(w.end.y));
        }
    }
    let _ = writeln!(s, "Q");

    // 3. Collect exit destinations on this level (stairs + doors)
    let mut exits: Vec<(Vec2, String)> = Vec::new();
    for st in model.stairs.values().filter(|st| st.base_level == level) {
        let cap = ((st.width_m / 0.0254) / 0.2).round().max(110.0) as u32;
        let width_in = (st.width_m / 0.0254).round().max(44.0) as u32;
        exits.push((st.start, format!("EXIT STAIR | CAP {cap} OCC | {width_in}\" CLR")));
    }
    for d in model.doors.values() {
        if let Some(w) = model.walls.get(&d.host_wall)
            && w.level == level
            && let Some(dir) = w.end.minus(w.start).normalize()
        {
            let p = w.start.plus(dir.scale(d.offset_along_wall_m + d.width_m * 0.5));
            exits.push((p, format!("EXIT {}", d.mark)));
        }
    }
    if exits.is_empty() {
        exits.push((Vec2::new(min_x, min_y), "EXIT DISCHARGE".to_string()));
    }

    // 4. Draw bold dashed exit travel-path arrows + CPT / TRAVEL callouts from every room on this level
    let mut level_rooms: Vec<_> = model.rooms.values().filter(|r| r.level == level).collect();
    level_rooms.sort_by_key(|r| r.id);
    for r in &level_rooms {
        let c = polygon_centroid(&r.boundary);
        let (target, _) = exits
            .iter()
            .min_by(|a, b| c.distance(a.0).total_cmp(&c.distance(b.0)))
            .cloned()
            .unwrap_or((Vec2::new(min_x, min_y), "EXIT".to_string()));
        let travel_m = c.distance(target);
        let travel_ft = travel_m * 3.280_839_9;
        let cpt_ft = (travel_ft * 0.60).min(75.0);
        let (ax, ay) = (px(c.x), py(c.y));
        let (bx, by) = (px(target.x), py(target.y));
        let _ = writeln!(s, "q [6 3] 0 d 2.00 w 0.80 0.08 0.08 RG {ax:.2} {ay:.2} m {bx:.2} {by:.2} l S Q");
        // Arrowhead at exit
        let dx = bx - ax;
        let dy = by - ay;
        let len = (dx * dx + dy * dy).sqrt().max(1.0);
        let ux = dx / len;
        let uy = dy / len;
        let lx = bx - ux * 10.0 - uy * 4.5;
        let ly = by - uy * 10.0 + ux * 4.5;
        let rx_a = bx - ux * 10.0 + uy * 4.5;
        let ry_a = by - uy * 10.0 - ux * 4.5;
        let _ = writeln!(s, "q 0.80 0.08 0.08 rg {bx:.2} {by:.2} m {lx:.2} {ly:.2} l {rx_a:.2} {ry_a:.2} l h f Q");
        let mx = 0.5 * (ax + bx);
        let my = 0.5 * (ay + by);
        let lbl = format!("CPT {cpt_ft:.0} FT | TRAVEL {travel_ft:.0} FT");
        let _ = writeln!(s, "q 0.80 0.08 0.08 rg BT /F2 7.5 Tf {:.2} {:.2} Td ({}) Tj ET Q", mx - 38.0, my + 4.0, pdf_escape(&lbl));
    }

    // 5. Stamp EXIT / STAIR CAPACITY badges
    for (pos, badge) in exits.iter().take(12) {
        let (ex, ey) = (px(pos.x), py(pos.y));
        let fit = fit_pdf_cell(badge, 7.5, 130.0);
        let _ = writeln!(s, "q 1 0.94 0.94 rg 0.80 0.08 0.08 RG 1.00 w {:.2} {:.2} 118.00 14.00 re B Q", ex - 59.0, ey - 7.0);
        let _ = writeln!(s, "q 0.72 0.05 0.05 rg BT /F2 7.0 Tf {:.2} {:.2} Td ({}) Tj ET Q", ex - 55.0, ey - 2.5, pdf_escape(&fit));
    }

    // 6. Bordered LIFE SAFETY & EGRESS LEGEND box (top-right inside viewport)
    let leg_w = (rw * 0.28).clamp(180.0, 260.0);
    let leg_h = 92.0;
    let leg_x = rx + rw - leg_w - 14.0;
    let leg_y = ry + rh - leg_h - 14.0;
    let _ = writeln!(s, "q 1 g 0 G 1.00 w {leg_x:.2} {leg_y:.2} {leg_w:.2} {leg_h:.2} re B Q");
    let _ = writeln!(s, "BT /F2 8.5 Tf {:.2} {:.2} Td (LIFE SAFETY & EGRESS LEGEND) Tj ET", leg_x + 8.0, leg_y + leg_h - 15.0);
    let _ = writeln!(
        s,
        "q [8 4] 0 d 2.00 w 0.78 0.16 0.08 RG {:.2} {:.2} m {:.2} {:.2} l S Q",
        leg_x + 8.0,
        leg_y + leg_h - 29.0,
        leg_x + 34.0,
        leg_y + leg_h - 29.0
    );
    let _ = writeln!(s, "BT /F1 7.2 Tf {:.2} {:.2} Td (2-HR FIRE BARRIER / 1-HR PARTITION) Tj ET", leg_x + 40.0, leg_y + leg_h - 32.0);
    let _ = writeln!(
        s,
        "q [6 3] 0 d 2.00 w 0.80 0.08 0.08 RG {:.2} {:.2} m {:.2} {:.2} l S Q",
        leg_x + 8.0,
        leg_y + leg_h - 44.0,
        leg_x + 34.0,
        leg_y + leg_h - 44.0
    );
    let _ = writeln!(s, "BT /F1 7.2 Tf {:.2} {:.2} Td (EXIT TRAVEL PATH & CPT DISTANCE) Tj ET", leg_x + 40.0, leg_y + leg_h - 47.0);
    let occ_lvl: u32 = life_safety.rooms.iter().filter(|r| r.level == level).map(|r| r.occupant_load).sum();
    let max_travel_ft = if life_safety.sprinklered { 250 } else { 200 };
    let line3 = fit_pdf_cell(
        &format!("LEVEL OCC: {occ_lvl} | TOTAL OCC: {} | MAX TRAVEL: {max_travel_ft} FT", life_safety.total_occupants),
        7.2,
        leg_w - 16.0,
    );
    let _ = writeln!(s, "BT /F1 7.2 Tf {:.2} {:.2} Td ({}) Tj ET", leg_x + 8.0, leg_y + leg_h - 63.0, pdf_escape(&line3));
    let line4 = fit_pdf_cell("STAIR CAP: 0.2\"/OCC (SPRINKLERED) | MIN 44\" CLEAR", 7.0, leg_w - 16.0);
    let _ = writeln!(s, "BT /F1 7.0 Tf {:.2} {:.2} Td ({}) Tj ET", leg_x + 8.0, leg_y + leg_h - 78.0, pdf_escape(&line4));

    let _ = writeln!(s, "Q");
}

// ============================================================================
// P0 #21: Core CD Drawing Disciplines (Site Plan, RCP, Wall Sections,
// Enlarged Details, and Multi-Discipline Coordination Sheets S/M/P/E-101.00)
// ============================================================================

fn compute_level_plan_transform(model: &BimModel, level: &str, rx: f64, ry: f64, rw: f64, rh: f64) -> (f64, f64, f64, f64, f64, f64, f64) {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut include_pt = |x: f64, y: f64| {
        if x.is_finite() && y.is_finite() {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    };
    for w in model.walls.values().filter(|w| w.level == level) {
        include_pt(w.start.x, w.start.y);
        include_pt(w.end.x, w.end.y);
    }
    for r in model.rooms.values().filter(|r| r.level == level) {
        for p in &r.boundary {
            include_pt(p.x, p.y);
        }
    }
    for c in model.columns.values().filter(|c| c.base_level == level) {
        include_pt(c.position.x, c.position.y);
    }
    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() || max_x < min_x || max_y < min_y {
        min_x = 0.0;
        min_y = 0.0;
        max_x = 20.0;
        max_y = 14.0;
    }
    let pad = 34.0;
    let span_x = (max_x - min_x).max(1.0);
    let span_y = (max_y - min_y).max(1.0);
    let avail_w = (rw - 2.0 * pad).max(10.0);
    let avail_h = (rh - 2.0 * pad).max(10.0);
    let scale = (avail_w / span_x).min(avail_h / span_y).max(0.1);
    let ox = rx + pad + (avail_w - span_x * scale) * 0.5 - min_x * scale;
    let oy = ry + pad + (avail_h - span_y * scale) * 0.5 - min_y * scale;
    (min_x, min_y, max_x, max_y, scale, ox, oy)
}

#[allow(clippy::too_many_arguments)]
fn draw_halftone_arch_background(
    s: &mut String,
    model: &BimModel,
    level: &str,
    rx: f64,
    ry: f64,
    rw: f64,
    rh: f64,
    ox: f64,
    oy: f64,
    scale: f64,
) {
    let px = |x: f64| ox + x * scale;
    let py = |y: f64| oy + y * scale;
    // Halftone structural gridlines + bubbles
    if !model.grids.is_empty() {
        let _ = writeln!(s, "q [8 3 1.5 3] 0 d {AIA_THIN_PT:.2} w 0.72 G");
        for g in model.grids.values() {
            let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", px(g.start.x), py(g.start.y), px(g.end.x), py(g.end.y));
        }
        let _ = writeln!(s, "Q");
        for g in model.grids.values() {
            let bx = px(g.start.x).clamp(rx + 12.0, rx + rw - 12.0);
            let by = py(g.start.y).clamp(ry + 12.0, ry + rh - 12.0);
            let _ = writeln!(s, "q 0.65 G {AIA_PROJ_PT:.2} w");
            draw_pdf_circle_current_style(s, bx, by, 7.5, true);
            let lbl = fit_pdf_cell(&g.name, 7.0, 12.0);
            let _ = writeln!(s, "0.55 g BT /F2 7.0 Tf {:.2} {:.2} Td ({}) Tj ET Q", bx - 3.0, by - 2.3, pdf_escape(&lbl));
        }
    }
    // Halftone architectural walls
    let _ = writeln!(s, "q 0.72 G 0.90 g {AIA_PROJ_PT:.2} w");
    for w in model.walls.values().filter(|w| w.level == level) {
        let half_t = (0.5 * w.thickness_m.max(0.10) * scale).max(1.2);
        let (ax, ay, bx, by) = (px(w.start.x), py(w.start.y), px(w.end.x), py(w.end.y));
        if (ay - by).abs() < 0.05 {
            let _ = writeln!(s, "{:.2} {:.2} {:.2} {:.2} re B", ax.min(bx), ay - half_t, (bx - ax).abs().max(1.0), 2.0 * half_t);
        } else if (ax - bx).abs() < 0.05 {
            let _ = writeln!(s, "{:.2} {:.2} {:.2} {:.2} re B", ax - half_t, ay.min(by), 2.0 * half_t, (by - ay).abs().max(1.0));
        } else {
            let _ = writeln!(s, "{ax:.2} {ay:.2} m {bx:.2} {by:.2} l S");
        }
    }
    let _ = writeln!(s, "Q");
}

#[allow(clippy::too_many_arguments)]
fn draw_site_plan_in_rect(s: &mut String, model: &BimModel, zd1: &ZoningZd1Report, rx: f64, ry: f64, rw: f64, rh: f64) {
    let _ = writeln!(s, "q {rx:.2} {ry:.2} {rw:.2} {rh:.2} re W n");

    let lw = zd1.lot_width_m.max(10.0);
    let ld = zd1.lot_depth_m.max(10.0);
    let street_band_m = 6.0;
    let total_d = ld + street_band_m;

    let bbox = model.model_bbox().unwrap_or_else(|| Aabb3::new(Vec3::ZERO, Vec3::new(14.0, 10.0, 6.0)));
    let bw = (bbox.max.x - bbox.min.x).clamp(4.0, (lw - 2.0 * zd1.side_yard_m).max(4.0));
    let bd = (bbox.max.y - bbox.min.y).clamp(4.0, (ld - zd1.front_yard_m - zd1.rear_yard_m).max(4.0));

    let pad_l = 42.0;
    let pad_r = (rw * 0.28).clamp(190.0, 280.0) + 24.0;
    let pad_v = 48.0;
    let avail_w = (rw - pad_l - pad_r).max(120.0);
    let avail_h = (rh - 2.0 * pad_v).max(120.0);
    let sc = (avail_w / lw).min(avail_h / total_d).max(0.2);
    let ox = rx + pad_l + (avail_w - lw * sc) * 0.5;
    let oy = ry + pad_v + (avail_h - total_d * sc) * 0.5;
    let sx = |x_m: f64| ox + x_m * sc;
    let sy = |y_m: f64| oy + (y_m + street_band_m) * sc;

    // 1. Public Street & Sidewalk along front edge (y in [-street_band_m, 0])
    let street_y = oy;
    let street_h = street_band_m * sc * 0.62;
    let sw_y = street_y + street_h;
    let sw_h = street_band_m * sc * 0.38;
    let _ = writeln!(s, "q 0.92 g 0.50 G {AIA_THIN_PT:.2} w {ox:.2} {street_y:.2} {:.2} {street_h:.2} re B Q", lw * sc);
    let _ = writeln!(s, "q 0.96 g 0.35 G {AIA_PROJ_PT:.2} w {ox:.2} {sw_y:.2} {:.2} {sw_h:.2} re B Q", lw * sc);
    let _ = writeln!(
        s,
        "BT /F2 8.5 Tf {:.2} {:.2} Td (PUBLIC STREET / RIGHT-OF-WAY) Tj ET",
        ox + lw * sc * 0.5 - 78.0,
        street_y + street_h * 0.42
    );
    let _ = writeln!(
        s,
        "BT /F1 7.5 Tf {:.2} {:.2} Td ({}) Tj ET",
        ox + lw * sc * 0.5 - 66.0,
        sw_y + sw_h * 0.35,
        pdf_escape("CONCRETE SIDEWALK 12'-0\" TYP.")
    );

    // 2. Lot Boundary (Property Line - heavy dash-double-dot)
    let lx0 = sx(0.0);
    let ly0 = sy(0.0);
    let lwp = lw * sc;
    let ldp = ld * sc;
    let _ = writeln!(s, "q 0.97 0.99 0.97 rg {lx0:.2} {ly0:.2} {lwp:.2} {ldp:.2} re f Q");
    let _ = writeln!(s, "q [12 3 2 3 2 3] 0 d {AIA_CUT_PT:.2} w 0 G {lx0:.2} {ly0:.2} {lwp:.2} {ldp:.2} re S Q");
    let _ = writeln!(
        s,
        "BT /F2 8.0 Tf {:.2} {:.2} Td ({}) Tj ET",
        lx0 + 6.0,
        ly0 + ldp + 5.0,
        pdf_escape(&format!("PROPERTY LINE (PL)  {}", fmt_imperial_ft_in(lw)))
    );
    let _ = writeln!(
        s,
        "BT /F2 8.0 Tf {:.2} {:.2} Td (LOT DEPTH {}) Tj ET",
        lx0 + lwp + 5.0,
        ly0 + ldp * 0.5,
        pdf_escape(&fmt_imperial_ft_in(ld))
    );

    // 3. Required Yard Setbacks (dashed blue)
    let sb_x0 = sx(zd1.side_yard_m);
    let sb_y0 = sy(zd1.front_yard_m);
    let sb_w = (lw - 2.0 * zd1.side_yard_m).max(2.0) * sc;
    let sb_h = (ld - zd1.front_yard_m - zd1.rear_yard_m).max(2.0) * sc;
    let _ = writeln!(s, "q [6 4] 0 d 0.90 w 0.12 0.32 0.72 RG {sb_x0:.2} {sb_y0:.2} {sb_w:.2} {sb_h:.2} re S Q");
    let _ = writeln!(
        s,
        "q 0.12 0.32 0.72 rg BT /F1 7.0 Tf {:.2} {:.2} Td (FRONT YARD SETBACK {}) Tj ET Q",
        sb_x0 + 4.0,
        ly0 + (sb_y0 - ly0) * 0.45,
        pdf_escape(&fmt_imperial_ft_in(zd1.front_yard_m))
    );
    let _ = writeln!(
        s,
        "q 0.12 0.32 0.72 rg BT /F1 7.0 Tf {:.2} {:.2} Td (REAR YARD SETBACK {}) Tj ET Q",
        sb_x0 + 4.0,
        sb_y0 + sb_h + ((ly0 + ldp) - (sb_y0 + sb_h)) * 0.45,
        pdf_escape(&fmt_imperial_ft_in(zd1.rear_yard_m))
    );

    // 4. Building Footprint + Dashed Roof Outline Overhang
    let bx_m = (lw - bw) * 0.5;
    let by_m = zd1.front_yard_m + ((ld - zd1.front_yard_m - zd1.rear_yard_m - bd).max(0.0) * 0.5);
    let bxp = sx(bx_m);
    let byp = sy(by_m);
    let bwp = bw * sc;
    let bdp = bd * sc;
    let oh = (0.45 * sc).clamp(3.0, 9.0);
    // Roof outline overhang
    let _ = writeln!(
        s,
        "q [4 3] 0 d {AIA_PROJ_PT:.2} w 0.25 G {:.2} {:.2} {:.2} {:.2} re S Q",
        bxp - oh,
        byp - oh,
        bwp + 2.0 * oh,
        bdp + 2.0 * oh
    );
    // Building footprint fill + heavy outline + diagonal ridge/slope lines
    let _ = writeln!(s, "q 0.84 g 0 G {AIA_CUT_PT:.2} w {bxp:.2} {byp:.2} {bwp:.2} {bdp:.2} re B Q");
    let _ = writeln!(s, "q {AIA_THIN_PT:.2} w 0.40 G {bxp:.2} {:.2} m {:.2} {:.2} l S Q", byp + bdp * 0.5, bxp + bwp, byp + bdp * 0.5);
    let _ = writeln!(s, "BT /F2 8.5 Tf {:.2} {:.2} Td (BUILDING FOOTPRINT) Tj ET", bxp + bwp * 0.5 - 46.0, byp + bdp * 0.5 + 8.0);
    let _ = writeln!(s, "BT /F1 7.2 Tf {:.2} {:.2} Td (ROOF OUTLINE & OVERHANG) Tj ET", bxp + bwp * 0.5 - 50.0, byp + bdp * 0.5 - 10.0);

    // 5. North Arrow & Graphic Scale Bar (bottom-left inside viewport)
    let na_x = rx + 26.0;
    let na_y = ry + rh - 34.0;
    draw_pdf_circle(s, na_x, na_y, 13.0, true);
    let _ = writeln!(
        s,
        "q 0 g {na_x:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l h f Q",
        na_y + 11.0,
        na_x - 5.0,
        na_y - 6.0,
        na_x + 5.0,
        na_y - 6.0
    );
    let _ = writeln!(s, "BT /F2 8.0 Tf {:.2} {:.2} Td (N) Tj ET", na_x - 2.8, na_y + 15.0);

    let sb_bar_x = rx + 16.0;
    let sb_bar_y = ry + 14.0;
    let _ = writeln!(s, "BT /F2 7.5 Tf {sb_bar_x:.2} {:.2} Td ({}) Tj ET", sb_bar_y + 12.0, pdf_escape("GRAPHIC SCALE: 1\" = 20'-0\""));
    for seg in 0..4usize {
        let gx = sb_bar_x + (seg as f64) * 24.0;
        let fill = if seg % 2 == 0 { "0 g" } else { "1 g" };
        let _ = writeln!(s, "q {fill} 0 G {AIA_THIN_PT:.2} w {gx:.2} {sb_bar_y:.2} 24.00 6.00 re B Q");
    }
    let _ = writeln!(s, "BT /F1 6.8 Tf {sb_bar_x:.2} {:.2} Td (0'     10'    20'    40') Tj ET", sb_bar_y - 8.0);

    // 6. Zoning Lot & Site Data Callout Box (right side)
    let box_w = (rw * 0.27).clamp(180.0, 260.0);
    let box_h = 152.0;
    let box_x = rx + rw - box_w - 14.0;
    let box_y = ry + rh - box_h - 16.0;
    let _ = writeln!(s, "q 1 g 0 G 1.10 w {box_x:.2} {box_y:.2} {box_w:.2} {box_h:.2} re B Q");
    let _ = writeln!(s, "q 0.90 g {box_x:.2} {:.2} {box_w:.2} 18.00 re f Q", box_y + box_h - 18.0);
    let _ = writeln!(s, "BT /F2 8.5 Tf {:.2} {:.2} Td (ZONING LOT & SITE DATA) Tj ET", box_x + 8.0, box_y + box_h - 13.0);
    let site_lines = [
        format!("DISTRICT: {}", zd1.zoning_district),
        format!("LOT AREA: {:.0} SF ({:.1} M2)", zd1.lot_area_sqft, zd1.lot_area_m2),
        format!("LOT COVERAGE: {:.1}% (MAX {:.0}%)", zd1.lot_coverage_pct, zd1.max_lot_coverage_pct),
        format!("PROPOSED FAR: {:.2} / {:.2}", zd1.proposed_far, zd1.max_far),
        format!(
            "SETBACKS F/R/S: {} / {} / {}",
            fmt_imperial_ft_in(zd1.front_yard_m),
            fmt_imperial_ft_in(zd1.rear_yard_m),
            fmt_imperial_ft_in(zd1.side_yard_m)
        ),
        format!("IMPERVIOUS: {:.1}% ({:.1} M2)", zd1.dep_scp_takeoff.impervious_pct, zd1.dep_scp_takeoff.total_impervious_m2),
        format!("BLDG FOOTPRINT: {} x {}", fmt_imperial_ft_in(bw), fmt_imperial_ft_in(bd)),
    ];
    let mut ty = box_y + box_h - 32.0;
    for line in &site_lines {
        let fit = fit_pdf_cell(line, 7.2, box_w - 16.0);
        let _ = writeln!(s, "BT /F1 7.2 Tf {:.2} {ty:.2} Td ({}) Tj ET", box_x + 8.0, pdf_escape(&fit));
        ty -= 16.0;
    }

    let _ = writeln!(s, "Q");
}

#[allow(clippy::too_many_arguments)]
fn draw_rcp_in_rect(s: &mut String, model: &BimModel, level: &str, rx: f64, ry: f64, rw: f64, rh: f64) {
    let (_, _, _, _, scale, ox, oy) = compute_level_plan_transform(model, level, rx, ry, rw, rh);
    let px = |x: f64| ox + x * scale;
    let py = |y: f64| oy + y * scale;

    let _ = writeln!(s, "q {rx:.2} {ry:.2} {rw:.2} {rh:.2} re W n");
    draw_halftone_arch_background(s, model, level, rx, ry, rw, rh, ox, oy, scale);

    // Optional level ceiling height override from committed model.ceilings
    let model_clg_h = model.ceilings.values().find(|c| c.level == level).map(|c| c.height_offset_m).filter(|v| v.is_finite() && *v > 1.5);

    let mut level_rooms: Vec<_> = model.rooms.values().filter(|r| r.level == level).collect();
    level_rooms.sort_by_key(|r| r.id);

    for r in &level_rooms {
        if r.boundary.len() < 3 {
            continue;
        }
        let mut rmin_x = f64::INFINITY;
        let mut rmin_y = f64::INFINITY;
        let mut rmax_x = f64::NEG_INFINITY;
        let mut rmax_y = f64::NEG_INFINITY;
        for p in &r.boundary {
            rmin_x = rmin_x.min(p.x);
            rmin_y = rmin_y.min(p.y);
            rmax_x = rmax_x.max(p.x);
            rmax_y = rmax_y.max(p.y);
        }
        let (x0, y0, x1, y1) = (px(rmin_x), py(rmin_y), px(rmax_x), py(rmax_y));
        let rwp = (x1 - x0).max(8.0);
        let rhp = (y1 - y0).max(8.0);

        // 1. 2'x4' ACT Ceiling Grid hatching (0.84 G thin lines)
        let gx_step = (1.2192 * scale).clamp(12.0, 40.0);
        let gy_step = (0.6096 * scale).clamp(8.0, 24.0);
        let _ = writeln!(s, "q {AIA_THIN_PT:.2} w 0.82 G");
        let mut gx = x0 + gx_step;
        while gx < x1 - 2.0 {
            let _ = writeln!(s, "{gx:.2} {y0:.2} m {gx:.2} {y1:.2} l S");
            gx += gx_step;
        }
        let mut gy = y0 + gy_step;
        while gy < y1 - 2.0 {
            let _ = writeln!(s, "{x0:.2} {gy:.2} m {x1:.2} {gy:.2} l S");
            gy += gy_step;
        }
        let _ = writeln!(s, "Q");

        // 2. Perimeter GWB Soffit / Bulkhead dashed line
        let sof = (0.45 * scale).clamp(4.0, 12.0);
        if rwp > 3.0 * sof && rhp > 3.0 * sof {
            let _ = writeln!(
                s,
                "q [4 3] 0 d {AIA_PROJ_PT:.2} w 0.35 G {:.2} {:.2} {:.2} {:.2} re S Q",
                x0 + sof,
                y0 + sof,
                rwp - 2.0 * sof,
                rhp - 2.0 * sof
            );
        }

        // 3. Ceiling Fixtures: LED Troffers (rectangles), HVAC Diffusers (X-in-box), Fire Sprinklers (circle+cross)
        let cx = 0.5 * (x0 + x1);
        let cy = 0.5 * (y0 + y1);
        let fx_off = (rwp * 0.22).clamp(12.0, 60.0);
        let fy_off = (rhp * 0.20).clamp(10.0, 45.0);
        // LED Troffers (2 symmetric)
        for &lx in &[cx - fx_off, cx + fx_off] {
            let _ = writeln!(s, "q 1 0.98 0.82 rg 0.65 0.45 0.05 RG 0.80 w {:.2} {:.2} 16.00 8.00 re B Q", lx - 8.0, cy + fy_off - 4.0);
        }
        // HVAC Supply Diffuser (square with X)
        let dx = cx - fx_off * 0.6;
        let dy = cy - fy_off;
        let _ = writeln!(s, "q 0.90 0.96 1 rg 0.05 0.42 0.72 RG 0.85 w {:.2} {:.2} 10.00 10.00 re B", dx - 5.0, dy - 5.0);
        let _ = writeln!(
            s,
            "{:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} m {:.2} {:.2} l S Q",
            dx - 5.0,
            dy - 5.0,
            dx + 5.0,
            dy + 5.0,
            dx - 5.0,
            dy + 5.0,
            dx + 5.0,
            dy - 5.0
        );
        // Fire Sprinkler Head (circle + cross)
        let spx = cx + fx_off * 0.6;
        let spy = cy - fy_off;
        let _ = writeln!(s, "q 0.78 0.12 0.12 RG 0.80 w");
        draw_pdf_circle_current_style(s, spx, spy, 4.0, true);
        let _ = writeln!(
            s,
            "{:.2} {spy:.2} m {:.2} {spy:.2} l {spx:.2} {:.2} m {spx:.2} {:.2} l S Q",
            spx - 5.5,
            spx + 5.5,
            spy - 5.5,
            spy + 5.5
        );

        // 4. Ceiling Height Tag + Room Name
        let upper = r.name.to_ascii_uppercase();
        let clg_m = model_clg_h.unwrap_or_else(|| {
            if upper.contains("LOBBY") || upper.contains("CORRIDOR") {
                2.8956 // 9'-6"
            } else if upper.contains("RESTROOM") || upper.contains("BATH") {
                2.5908 // 8'-6"
            } else {
                2.7432 // 9'-0"
            }
        });
        let clg_lbl = format!("CLG +{} AFF | SOFFIT +8'-0\"", fmt_imperial_ft_in(clg_m));
        let fit_rm = fit_pdf_cell(&r.name, 7.5, (rwp - 8.0).max(50.0));
        let fit_clg = fit_pdf_cell(&clg_lbl, 6.8, (rwp - 8.0).max(60.0));
        let _ = writeln!(s, "q 1 g 0 G {AIA_THIN_PT:.2} w {:.2} {:.2} 116.00 22.00 re B Q", cx - 58.0, cy - 11.0);
        let _ = writeln!(s, "BT /F2 7.2 Tf {:.2} {:.2} Td ({}) Tj ET", cx - 54.0, cy + 1.5, pdf_escape(&fit_rm));
        let _ = writeln!(s, "BT /F1 6.5 Tf {:.2} {:.2} Td ({}) Tj ET", cx - 54.0, cy - 7.5, pdf_escape(&fit_clg));
    }

    // RCP Legend Box (top-right inside viewport)
    let leg_w = (rw * 0.26).clamp(175.0, 245.0);
    let leg_h = 96.0;
    let leg_x = rx + rw - leg_w - 14.0;
    let leg_y = ry + rh - leg_h - 14.0;
    let _ = writeln!(s, "q 1 g 0 G 1.00 w {leg_x:.2} {leg_y:.2} {leg_w:.2} {leg_h:.2} re B Q");
    let _ = writeln!(s, "BT /F2 8.2 Tf {:.2} {:.2} Td (REFLECTED CEILING PLAN LEGEND) Tj ET", leg_x + 8.0, leg_y + leg_h - 14.0);
    let items = [
        "ACT 2x4 ACOUSTIC CEILING GRID",
        "2x4 RECESSED LED TROFFER (3500K)",
        "HVAC SUPPLY / RETURN DIFFUSER",
        "PENDENT FIRE SPRINKLER (NFPA 13)",
        "GWB SOFFIT / BULKHEAD PERIMETER",
    ];
    let mut ly = leg_y + leg_h - 29.0;
    for item in items {
        let fit = fit_pdf_cell(item, 6.8, leg_w - 16.0);
        let _ = writeln!(s, "BT /F1 6.8 Tf {:.2} {ly:.2} Td ({}) Tj ET", leg_x + 8.0, pdf_escape(&fit));
        ly -= 13.5;
    }

    let _ = writeln!(s, "Q");
}

fn draw_wall_section_in_rect(s: &mut String, model: &BimModel, rx: f64, ry: f64, rw: f64, rh: f64) {
    let _ = writeln!(s, "q {rx:.2} {ry:.2} {rw:.2} {rh:.2} re W n");
    let _ = writeln!(
        s,
        "BT /F2 11.0 Tf {:.2} {:.2} Td ({}) Tj ET",
        rx + 14.0,
        ry + rh - 22.0,
        pdf_escape("TYPICAL EXTERIOR WALL SECTION  |  SCALE: 3/4\" = 1'-0\"")
    );

    let lvls = sorted_levels(model);
    let fl1_elev = lvls.first().map(|(_, e)| *e).unwrap_or(0.0);
    let fl2_elev = lvls.get(1).map(|(_, e)| *e).unwrap_or(fl1_elev + 3.6576);

    // Wall section geometry centered left-of-middle so callout leaders have generous room on the right
    let wx = rx + (rw * 0.24).clamp(110.0, 260.0);
    let sec_bot = ry + 42.0;
    let sec_top = ry + rh - 54.0;
    let sec_h = (sec_top - sec_bot).max(200.0);

    let y_foot = sec_bot;
    let h_foot = sec_h * 0.08;
    let y_sog = y_foot + h_foot;
    let h_sog = sec_h * 0.05;
    let y_win_sill = sec_bot + sec_h * 0.30;
    let y_win_head = sec_bot + sec_h * 0.56;
    let y_fl2 = sec_bot + sec_h * 0.68;
    let h_fl2 = sec_h * 0.06;
    let y_roof = sec_bot + sec_h * 0.86;
    let h_roof = sec_h * 0.06;
    let y_parapet = sec_top;

    // 1. Foundation Footing & Frost Wall
    let _ = writeln!(s, "q 0.72 g 0 G {AIA_CUT_PT:.2} w {:.2} {y_foot:.2} 96.00 {h_foot:.2} re B Q", wx - 24.0);
    // Slab on Grade extending right
    let _ = writeln!(s, "q 0.80 g 0 G {AIA_CUT_PT:.2} w {:.2} {y_sog:.2} 140.00 {h_sog:.2} re B Q", wx + 48.0);

    // 2. Multi-Layer Exterior Cavity Wall (Brick 14pt | Air 6pt | Rigid Insul 10pt | CMU 14pt | GWB 4pt = 48pt)
    let draw_wall_segment = |s: &mut String, yb: f64, yt: f64| {
        let sh = (yt - yb).max(2.0);
        // 4" Face Brick
        let _ = writeln!(s, "q 0.76 g 0 G {AIA_CUT_PT:.2} w {wx:.2} {yb:.2} 14.00 {sh:.2} re B Q");
        // 2" Air Cavity
        let _ = writeln!(s, "q 0.98 g 0.35 G {AIA_THIN_PT:.2} w {:.2} {yb:.2} 6.00 {sh:.2} re B Q", wx + 14.0);
        // 3" Rigid Insulation R-20
        let _ = writeln!(s, "q 0.92 g 0.25 G {AIA_THIN_PT:.2} w {:.2} {yb:.2} 10.00 {sh:.2} re B Q", wx + 20.0);
        // 8" CMU Backup
        let _ = writeln!(s, "q 0.82 g 0 G {AIA_CUT_PT:.2} w {:.2} {yb:.2} 14.00 {sh:.2} re B Q", wx + 30.0);
        // 5/8" GWB
        let _ = writeln!(s, "q 0.95 g 0 G {AIA_PROJ_PT:.2} w {:.2} {yb:.2} 4.00 {sh:.2} re B Q", wx + 44.0);
    };
    draw_wall_segment(s, y_sog, y_win_sill);
    draw_wall_segment(s, y_win_head, y_parapet - 10.0);

    // 3. Punched Window Opening (Sill Flashing, IGU Low-E Glazing, Steel Lintel / Window Head)
    let win_h = (y_win_head - y_win_sill).max(16.0);
    let _ = writeln!(s, "q 0.86 0.94 1 rg 0.10 0.35 0.65 RG {AIA_PROJ_PT:.2} w {:.2} {y_win_sill:.2} 16.00 {win_h:.2} re B Q", wx + 16.0);
    // Steel lintel angle at window head
    let _ = writeln!(s, "q 0.20 g {wx:.2} {y_win_head:.2} 22.00 6.00 re f Q");

    // 4. Intermediate Floor Slab Edge + Roof Slab + Parapet Metal Coping Cap
    let _ = writeln!(s, "q 0.78 g 0 G {AIA_CUT_PT:.2} w {:.2} {y_fl2:.2} 156.00 {h_fl2:.2} re B Q", wx + 30.0);
    let _ = writeln!(s, "q 0.78 g 0 G {AIA_CUT_PT:.2} w {:.2} {y_roof:.2} 156.00 {h_roof:.2} re B Q", wx + 30.0);
    // Metal Parapet Coping Cap
    let _ = writeln!(s, "q 0.55 g 0 G {AIA_CUT_PT:.2} w {:.2} {:.2} 56.00 10.00 re B Q", wx - 4.0, y_parapet - 10.0);

    // 5. Datum Targets on Left & Architectural Layer Callouts on Right
    let callouts: [(f64, &str); 9] = [
        (y_parapet - 4.0, "METAL COPING & PARAPET CAP W/ CANT STRIP"),
        (y_roof + h_roof * 0.5, "EPDM ROOF MEMBRANE & TAPERED INSULATION (R-38)"),
        (y_fl2 + h_fl2 * 0.5, "CONC. FLOOR SLAB EDGE & 2-HR MINERAL WOOL SAFING"),
        (y_win_head + 3.0, "STEEL LINTEL ANGLE & WINDOW HEAD FLASHING"),
        (0.5 * (y_win_sill + y_win_head), "THERMALLY BROKEN ALUM. WINDOW (IGU LOW-E, U-0.28)"),
        (y_win_sill, "CAST STONE SILL & SUB-SILL END DAM FLASHING"),
        (0.5 * (y_sog + y_win_sill), "4\" FACE BRICK / 2\" AIR / 3\" RIGID INSUL R-20 / 8\" CMU / GWB"),
        (y_sog + h_sog * 0.5, "6\" CONC. SLAB ON GRADE OVER 15-MIL VAPOR BARRIER"),
        (y_foot + h_foot * 0.5, "T.O. FOOTING — REINFORCED CONC. STRIP FOOTING (4000 PSI)"),
    ];
    let lx_target = wx + 206.0;
    let max_lbl_w = (rx + rw - lx_target - 14.0).max(120.0);
    for (cy, text) in callouts {
        let _ = writeln!(s, "q {AIA_THIN_PT:.2} w 0.25 G {:.2} {cy:.2} m {:.2} {cy:.2} l S Q", wx + 48.0, lx_target - 6.0);
        let fit = fit_pdf_cell(text, 7.6, max_lbl_w);
        let _ = writeln!(s, "BT /F2 7.6 Tf {lx_target:.2} {:.2} Td ({}) Tj ET", cy - 2.6, pdf_escape(&fit));
    }

    // Left-side Elevation Datum Labels
    let datums = [
        (y_sog + h_sog, format!("L1 FIN. FLR {}", fmt_imperial_signed_ft_in(fl1_elev))),
        (y_fl2 + h_fl2, format!("L2 FIN. FLR {}", fmt_imperial_signed_ft_in(fl2_elev))),
        (y_roof + h_roof, format!("ROOF DECK {}", fmt_imperial_signed_ft_in(fl2_elev + 3.6576))),
    ];
    for (dy, dlbl) in &datums {
        let _ = writeln!(s, "q [6 3] 0 d {AIA_THIN_PT:.2} w 0.40 G {:.2} {dy:.2} m {wx:.2} {dy:.2} l S Q", rx + 14.0);
        let _ = writeln!(s, "BT /F1 7.2 Tf {:.2} {:.2} Td ({}) Tj ET", rx + 14.0, dy + 3.0, pdf_escape(dlbl));
    }

    let _ = writeln!(s, "Q");
}

fn draw_enlarged_details_in_rect(s: &mut String, model: &BimModel, rx: f64, ry: f64, rw: f64, rh: f64) {
    let _ = writeln!(s, "q {rx:.2} {ry:.2} {rw:.2} {rh:.2} re W n");
    let gap = 16.0;
    let half_w = ((rw - gap) * 0.5).max(160.0);

    // ------------------------------------------------------------------------
    // DETAIL 1/A-501.00 (Left): Enlarged Stair Section (1/2" = 1'-0")
    // ------------------------------------------------------------------------
    let (dx1, dy1, dw1, dh1) = (rx, ry, half_w, rh);
    let _ = writeln!(s, "q {AIA_PROJ_PT:.2} w 0 G {dx1:.2} {dy1:.2} {dw1:.2} {dh1:.2} re S Q");
    let _ = writeln!(
        s,
        "BT /F2 9.5 Tf {:.2} {:.2} Td ({}) Tj ET",
        dx1 + 10.0,
        dy1 + dh1 - 20.0,
        pdf_escape("DETAIL 1/A-501.00: ENLARGED STAIR SECTION (1/2\" = 1'-0\")")
    );

    let stair_x0 = dx1 + 36.0;
    let stair_y0 = dy1 + 78.0;
    let steps = 8usize;
    let tread = ((dw1 - 120.0) / (steps as f64 + 3.0)).clamp(12.0, 28.0);
    let riser = ((dh1 - 180.0) / (steps as f64 + 2.0)).clamp(10.0, 22.0);
    let _ = writeln!(s, "q {AIA_CUT_PT:.2} w 0 G {stair_x0:.2} {stair_y0:.2} m");
    let mut cx = stair_x0;
    let mut cy = stair_y0;
    for _ in 0..steps {
        cy += riser;
        let _ = writeln!(s, "{cx:.2} {cy:.2} l");
        cx += tread;
        let _ = writeln!(s, "{cx:.2} {cy:.2} l");
    }
    // Intermediate landing
    let land_w = tread * 2.5;
    let _ = writeln!(
        s,
        "{:.2} {cy:.2} l {:.2} {:.2} l {:.2} {:.2} l {stair_x0:.2} {:.2} l h S Q",
        cx + land_w,
        cx + land_w,
        cy - 12.0,
        cx - 4.0,
        cy - 12.0,
        stair_y0 - 12.0
    );
    // 42" Guard & 34"-38" Continuous Handrail parallel to nosing line
    let _ = writeln!(
        s,
        "q {AIA_PROJ_PT:.2} w 0.10 0.35 0.65 RG {stair_x0:.2} {:.2} m {cx:.2} {:.2} l {:.2} {:.2} l S Q",
        stair_y0 + 36.0,
        cy + 36.0,
        cx + land_w,
        cy + 36.0
    );
    let stair_notes = [
        "7\" MAX RISER / 11\" MIN TREAD (NYC BC 1011.5)",
        "42\" GUARDRAIL & 34\"-38\" CONTINUOUS HANDRAIL",
        "6'-8\" MIN VERTICAL HEADROOM CLEARANCE",
        &format!("MODEL STAIRS COUNTED: {} | MIN 44\" CLEAR WIDTH", model.stairs.len()),
    ];
    let mut ny = dy1 + 54.0;
    for note in stair_notes {
        let fit = fit_pdf_cell(note, 7.2, dw1 - 24.0);
        let _ = writeln!(s, "BT /F1 7.2 Tf {:.2} {ny:.2} Td ({}) Tj ET", dx1 + 12.0, pdf_escape(&fit));
        ny -= 12.5;
    }

    // ------------------------------------------------------------------------
    // DETAIL 2/A-501.00 (Right): ADA Accessible Restroom Plan (1/2" = 1'-0")
    // ------------------------------------------------------------------------
    let (dx2, dy2, dw2, dh2) = (rx + half_w + gap, ry, half_w, rh);
    let _ = writeln!(s, "q {AIA_PROJ_PT:.2} w 0 G {dx2:.2} {dy2:.2} {dw2:.2} {dh2:.2} re S Q");
    let _ = writeln!(
        s,
        "BT /F2 9.5 Tf {:.2} {:.2} Td ({}) Tj ET",
        dx2 + 10.0,
        dy2 + dh2 - 20.0,
        pdf_escape("DETAIL 2/A-501.00: ADA ACCESSIBLE RESTROOM (1/2\" = 1'-0\")")
    );

    let rm_w = (dw2 - 72.0).clamp(130.0, 260.0);
    let rm_h = (dh2 - 150.0).clamp(120.0, 220.0);
    let rm_x = dx2 + (dw2 - rm_w) * 0.5;
    let rm_y = dy2 + 86.0;
    // Enclosing restroom walls
    let _ = writeln!(s, "q 0.96 g 0 G {AIA_CUT_PT:.2} w {rm_x:.2} {rm_y:.2} {rm_w:.2} {rm_h:.2} re B Q");
    // 60" (5'-0") Wheelchair Turning Circle (dashed blue)
    let tc_r = (rm_w.min(rm_h) * 0.30).clamp(26.0, 52.0);
    let tc_x = rm_x + rm_w * 0.52;
    let tc_y = rm_y + rm_h * 0.48;
    let _ = writeln!(s, "q [5 3] 0 d {AIA_PROJ_PT:.2} w 0.12 0.36 0.78 RG");
    draw_pdf_circle_current_style(s, tc_x, tc_y, tc_r, false);
    let _ = writeln!(s, "0.12 0.36 0.78 rg BT /F2 7.2 Tf {:.2} {:.2} Td ({}) Tj ET", tc_x - 24.0, tc_y + 2.0, pdf_escape("60\" DIA. ADA"));
    let _ = writeln!(s, "0.12 0.36 0.78 rg BT /F1 6.8 Tf {:.2} {:.2} Td (TURNING CIRCLE) Tj ET Q", tc_x - 28.0, tc_y - 8.0);
    // Water Closet + 36"/42" Grab Bars (top-left)
    let _ = writeln!(s, "q 1 g 0 G {AIA_PROJ_PT:.2} w {:.2} {:.2} 22.00 30.00 re B Q", rm_x + 14.0, rm_y + rm_h - 34.0);
    let _ = writeln!(s, "q 1.60 w 0.25 G {:.2} {:.2} m {:.2} {:.2} l S Q", rm_x + 4.0, rm_y + rm_h - 46.0, rm_x + 4.0, rm_y + rm_h - 4.0);
    // Accessible Lavatory (top-right)
    let _ = writeln!(s, "q 1 g 0 G {AIA_PROJ_PT:.2} w {:.2} {:.2} 34.00 22.00 re B Q", rm_x + rm_w - 46.0, rm_y + rm_h - 26.0);
    let ada_notes = [
        "60\" (5'-0\") MIN WHEELCHAIR TURNING CIRCLE (ANSI A117.1)",
        "WC CENTERLINE 18\" FROM SIDE WALL | 36\" REAR & 42\" SIDE GRAB BARS",
        "LAVATORY 30\"x48\" CLEAR FLOOR SPACE | 27\" MIN KNEE CLEARANCE",
        "36\" CLEAR DOOR OPENING | 18\" LATCH-SIDE PULL CLEARANCE",
    ];
    let mut ay = dy2 + 54.0;
    for note in ada_notes {
        let fit = fit_pdf_cell(note, 7.2, dw2 - 24.0);
        let _ = writeln!(s, "BT /F1 7.2 Tf {:.2} {ay:.2} Td ({}) Tj ET", dx2 + 12.0, pdf_escape(&fit));
        ay -= 12.5;
    }

    let _ = writeln!(s, "Q");
}

#[derive(Debug, Clone, Copy)]
enum CoordinationDiscipline {
    Structural,
    Mechanical,
    Plumbing,
    Electrical,
}

#[allow(clippy::too_many_arguments)]
fn draw_discipline_plan_in_rect(
    s: &mut String,
    model: &BimModel,
    level: &str,
    discipline: CoordinationDiscipline,
    rx: f64,
    ry: f64,
    rw: f64,
    rh: f64,
) {
    let (min_x, min_y, max_x, max_y, scale, ox, oy) = compute_level_plan_transform(model, level, rx, ry, rw, rh);
    let px = |x: f64| ox + x * scale;
    let py = |y: f64| oy + y * scale;

    let _ = writeln!(s, "q {rx:.2} {ry:.2} {rw:.2} {rh:.2} re W n");
    // 1. Halftone architectural underlay so discipline graphics pop clearly
    draw_halftone_arch_background(s, model, level, rx, ry, rw, rh, ox, oy, scale);

    let (legend_title, rgb_stroke, stats_line, legend_rows): (&str, &str, String, [&str; 3]) = match discipline {
        CoordinationDiscipline::Structural => {
            // Bold structural columns, beams, and foundations filtered to this level
            let _ = writeln!(s, "q 0.08 0.14 0.34 RG 0.12 0.22 0.48 rg");
            let mut footing_count = 0usize;
            for f in model.foundations.values().filter(|f| f.level == level) {
                footing_count += 1;
                let fw = (f.width_m * scale).max(10.0);
                let fl = (f.length_m * scale).max(10.0);
                let _ = writeln!(
                    s,
                    "q [5 3] 0 d 1.10 w {:.2} {:.2} {fw:.2} {fl:.2} re S Q",
                    px(f.position.x) - fw * 0.5,
                    py(f.position.y) - fl * 0.5
                );
            }
            let mut beam_count = 0usize;
            for b in model.beams.values().filter(|b| b.level == level) {
                beam_count += 1;
                let (ax, ay, bx, by) = (px(b.start.x), py(b.start.y), px(b.end.x), py(b.end.y));
                let _ = writeln!(s, "2.10 w {ax:.2} {ay:.2} m {bx:.2} {by:.2} l S");
                let lbl = fit_pdf_cell(&format!("{} {}", b.mark, b.profile), 7.0, 90.0);
                let _ =
                    writeln!(s, "BT /F2 7.0 Tf {:.2} {:.2} Td ({}) Tj ET", 0.5 * (ax + bx) - 20.0, 0.5 * (ay + by) + 4.0, pdf_escape(&lbl));
            }
            let mut col_count = 0usize;
            for c in model.columns.values().filter(|c| c.base_level == level) {
                col_count += 1;
                let cw = (c.width_m * scale).clamp(6.0, 18.0);
                let cd = (c.depth_m * scale).clamp(6.0, 18.0);
                let cx = px(c.position.x);
                let cy = py(c.position.y);
                let _ = writeln!(s, "1.40 w {:.2} {:.2} {cw:.2} {cd:.2} re B", cx - cw * 0.5, cy - cd * 0.5);
                let lbl = fit_pdf_cell(&c.mark, 7.0, 36.0);
                let _ = writeln!(s, "BT /F2 7.0 Tf {:.2} {:.2} Td ({}) Tj ET", cx + cw * 0.5 + 3.0, cy - 2.0, pdf_escape(&lbl));
            }
            let _ = writeln!(s, "Q");
            (
                "STRUCTURAL FRAMING LEGEND",
                "0.08 0.14 0.34",
                format!("COLUMNS: {col_count} | BEAMS: {beam_count} | FOOTINGS: {footing_count}"),
                [
                    "SOLID SQUARE: STRUCTURAL COLUMN (W-SHAPE / CONC.)",
                    "HEAVY LINE: STRUCTURAL BEAM / GIRDER FRAMING",
                    "DASHED BOX: SPREAD / STRIP FOUNDATION FOOTING",
                ],
            )
        }
        CoordinationDiscipline::Mechanical => {
            let _ = writeln!(s, "q 0.04 0.44 0.72 RG 0.04 0.36 0.62 rg");
            let mut duct_count = 0usize;
            for d in model.ducts.values().filter(|d| d.level == level) {
                duct_count += 1;
                let (ax, ay, bx, by) = (px(d.start.x), py(d.start.y), px(d.end.x), py(d.end.y));
                let hw = (0.5 * d.width_m * scale).clamp(2.5, 9.0);
                let dx = bx - ax;
                let dy = by - ay;
                let len = (dx * dx + dy * dy).sqrt().max(1.0);
                let nx = -dy / len * hw;
                let ny = dx / len * hw;
                let _ = writeln!(
                    s,
                    "1.50 w {:.2} {:.2} m {:.2} {:.2} l S {:.2} {:.2} m {:.2} {:.2} l S",
                    ax + nx,
                    ay + ny,
                    bx + nx,
                    by + ny,
                    ax - nx,
                    ay - ny,
                    bx - nx,
                    by - ny
                );
                let lbl = fit_pdf_cell(&format!("{} ({:.0} L/s)", d.name, d.airflow_lps), 6.8, 100.0);
                let _ = writeln!(
                    s,
                    "BT /F2 6.8 Tf {:.2} {:.2} Td ({}) Tj ET",
                    0.5 * (ax + bx) - 24.0,
                    0.5 * (ay + by) + hw + 3.0,
                    pdf_escape(&lbl)
                );
            }
            let mut eq_count = 0usize;
            for inst in
                model.instances.values().filter(|i| i.level == level && i.category == revcraft_engineering::bim::Category::MepEquipment)
            {
                eq_count += 1;
                let (ix, iy) = (px(inst.position.x), py(inst.position.y));
                let _ = writeln!(s, "1.30 w {:.2} {:.2} 18.00 12.00 re S", ix - 9.0, iy - 6.0);
                let lbl = fit_pdf_cell(&inst.name, 6.8, 70.0);
                let _ = writeln!(s, "BT /F2 6.8 Tf {:.2} {:.2} Td ({}) Tj ET", ix + 11.0, iy - 2.0, pdf_escape(&lbl));
            }
            let _ = writeln!(s, "Q");
            (
                "MECHANICAL HVAC LEGEND",
                "0.04 0.44 0.72",
                format!("HVAC DUCT SEGMENTS: {duct_count} | MECH EQUIPMENT: {eq_count}"),
                [
                    "DOUBLE LINE: SUPPLY / RETURN / EXHAUST DUCTWORK",
                    "RECTANGLE: AHU / RTU / VAV MECHANICAL EQUIPMENT",
                    "HALFTONE UNDERLAY: ARCHITECTURAL FLOOR PLAN",
                ],
            )
        }
        CoordinationDiscipline::Plumbing => {
            let _ = writeln!(s, "q 0.06 0.48 0.28 RG 0.05 0.40 0.22 rg");
            let mut pipe_count = 0usize;
            for p in model.pipes.values().filter(|p| p.level == level) {
                pipe_count += 1;
                let (ax, ay, bx, by) = (px(p.start.x), py(p.start.y), px(p.end.x), py(p.end.y));
                let _ = writeln!(s, "1.80 w {ax:.2} {ay:.2} m {bx:.2} {by:.2} l S");
                let dia_in = (p.diameter_m / 0.0254).max(1.0);
                let lbl = fit_pdf_cell(&format!("{} ({dia_in:.1}\")", p.name), 6.8, 100.0);
                let _ =
                    writeln!(s, "BT /F2 6.8 Tf {:.2} {:.2} Td ({}) Tj ET", 0.5 * (ax + bx) - 22.0, 0.5 * (ay + by) + 4.0, pdf_escape(&lbl));
            }
            // Plumbing fixtures on this level (explicit instances or wet-wall fixture group)
            let mut fixture_count = 0usize;
            for inst in model.instances.values().filter(|i| i.level == level) {
                let upper = format!("{} {}", inst.name, inst.family).to_ascii_uppercase();
                if upper.contains("WC")
                    || upper.contains("TOILET")
                    || upper.contains("LAV")
                    || upper.contains("SINK")
                    || upper.contains("SHOWER")
                    || upper.contains("URINAL")
                    || upper.contains("DRAIN")
                    || upper.contains("PLUMB")
                {
                    fixture_count += 1;
                    let (fx, fy) = (px(inst.position.x), py(inst.position.y));
                    draw_pdf_circle_current_style(s, fx, fy, 5.5, true);
                    let lbl = fit_pdf_cell(&inst.name, 6.8, 70.0);
                    let _ = writeln!(s, "BT /F2 6.8 Tf {:.2} {:.2} Td ({}) Tj ET", fx + 8.0, fy - 2.0, pdf_escape(&lbl));
                }
            }
            if fixture_count == 0 {
                // Anchor standard wet-wall plumbing fixture group (WC-1, LAV-1, FD-1) inside plan footprint
                let wx = px(min_x + (max_x - min_x) * 0.22);
                let wy = py(min_y + (max_y - min_y) * 0.72);
                for (dx, tag) in [(0.0, "WC-1"), (26.0, "LAV-1"), (54.0, "FD-1")] {
                    fixture_count += 1;
                    draw_pdf_circle_current_style(s, wx + dx, wy, 5.5, true);
                    let _ = writeln!(s, "BT /F2 6.8 Tf {:.2} {:.2} Td ({}) Tj ET", wx + dx - 8.0, wy - 13.0, pdf_escape(tag));
                }
            }
            let _ = writeln!(s, "Q");
            (
                "PLUMBING PIPING & FIXTURES LEGEND",
                "0.06 0.48 0.28",
                format!("PIPE RUNS: {pipe_count} | FIXTURES: {fixture_count} (WC / LAV / FD)"),
                [
                    "SOLID GREEN LINE: DOMESTIC WATER (DCW/DHW) MAIN",
                    "CIRCLE SYMBOL: PLUMBING FIXTURES (WC / LAV / FD)",
                    "HALFTONE UNDERLAY: ARCHITECTURAL FLOOR PLAN",
                ],
            )
        }
        CoordinationDiscipline::Electrical => {
            let _ = writeln!(s, "q 0.78 0.42 0.04 RG 0.68 0.34 0.02 rg");
            let mut tray_count = 0usize;
            for inst in model.instances.values().filter(|i| {
                i.level == level
                    && matches!(i.category, revcraft_engineering::bim::Category::CableTrays | revcraft_engineering::bim::Category::Conduits)
            }) {
                tray_count += 1;
                let (ix, iy) = (px(inst.position.x), py(inst.position.y));
                let _ = writeln!(s, "1.60 w {:.2} {:.2} 28.00 8.00 re S", ix - 14.0, iy - 4.0);
                let lbl = fit_pdf_cell(&inst.name, 6.8, 80.0);
                let _ = writeln!(s, "BT /F2 6.8 Tf {:.2} {:.2} Td ({}) Tj ET", ix + 16.0, iy - 2.0, pdf_escape(&lbl));
            }
            // Electrical Distribution Panelboard symbol (PANEL LP-1) anchored near building origin
            let pnx = px(min_x + (max_x - min_x) * 0.12);
            let pny = py(min_y + (max_y - min_y) * 0.15);
            let _ = writeln!(s, "1.40 w {pnx:.2} {pny:.2} 14.00 8.00 re B");
            let _ = writeln!(s, "BT /F2 7.2 Tf {:.2} {:.2} Td (PANEL LP-1 208/120V) Tj ET", pnx + 17.0, pny + 1.0);
            // Lighting fixtures (2x4 LED troffers + dashed circuit homerun to LP-1) per room on this level
            let mut light_count = 0usize;
            let mut lvl_rooms: Vec<_> = model.rooms.values().filter(|r| r.level == level && r.boundary.len() >= 3).collect();
            lvl_rooms.sort_by_key(|r| r.id);
            for r in &lvl_rooms {
                let c = r.centroid();
                let (cx, cy) = (px(c.x), py(c.y));
                for dx in [-22.0, 22.0] {
                    light_count += 1;
                    let lx = cx + dx;
                    let _ = writeln!(s, "q 1 0.96 0.80 rg 0.78 0.42 0.04 RG 0.90 w {:.2} {:.2} 14.00 7.00 re B Q", lx - 7.0, cy - 3.5);
                }
                let _ = writeln!(s, "BT /F1 6.5 Tf {:.2} {:.2} Td (LED-2x4 CKT LP-1/1) Tj ET", cx - 32.0, cy + 7.0);
                let _ = writeln!(s, "q [4 3] 0 d 0.75 w {cx:.2} {cy:.2} m {:.2} {:.2} l S Q", pnx + 7.0, pny + 4.0);
            }
            if light_count == 0 {
                for (fx, fy) in [(0.35, 0.55), (0.65, 0.55)] {
                    light_count += 1;
                    let lx = px(min_x + (max_x - min_x) * fx);
                    let ly = py(min_y + (max_y - min_y) * fy);
                    let _ = writeln!(s, "q 1 0.96 0.80 rg 0.78 0.42 0.04 RG 0.90 w {:.2} {:.2} 14.00 7.00 re B Q", lx - 7.0, ly - 3.5);
                    let _ = writeln!(s, "BT /F1 6.5 Tf {:.2} {:.2} Td (LED-2x4) Tj ET", lx - 14.0, ly + 7.0);
                }
            }
            let _ = writeln!(s, "Q");
            (
                "ELECTRICAL POWER & LIGHTING LEGEND",
                "0.78 0.42 0.04",
                format!("TRAYS / CONDUITS: {tray_count} | LIGHTING: {light_count} LED | PANEL LP-1"),
                [
                    "LADDER / TRAY: CABLE TRAY & FEEDER CONDUIT RUNS",
                    "AMBER RECT: 2x4 LED LIGHTING FIXTURE & HOMERUN",
                    "FILLED BOX: ELECTRICAL PANELBOARD (LP-1 / MDP)",
                ],
            )
        }
    };

    // Coordination Legend Box (top-right inside viewport)
    let leg_w = (rw * 0.30).clamp(190.0, 270.0);
    let leg_h = 92.0;
    let leg_x = rx + rw - leg_w - 14.0;
    let leg_y = ry + rh - leg_h - 14.0;
    let _ = writeln!(s, "q 1 g {rgb_stroke} RG 1.10 w {leg_x:.2} {leg_y:.2} {leg_w:.2} {leg_h:.2} re B Q");
    let _ = writeln!(
        s,
        "q {rgb_stroke} rg BT /F2 8.2 Tf {:.2} {:.2} Td ({}) Tj ET Q",
        leg_x + 8.0,
        leg_y + leg_h - 15.0,
        pdf_escape(legend_title)
    );
    let st_fit = fit_pdf_cell(&stats_line, 7.0, leg_w - 16.0);
    let _ = writeln!(s, "BT /F2 7.0 Tf {:.2} {:.2} Td ({}) Tj ET", leg_x + 8.0, leg_y + leg_h - 30.0, pdf_escape(&st_fit));
    let mut ly = leg_y + leg_h - 45.0;
    for row in legend_rows {
        let fit = fit_pdf_cell(row, 6.8, leg_w - 16.0);
        let _ = writeln!(s, "BT /F1 6.8 Tf {:.2} {ly:.2} Td ({}) Tj ET", leg_x + 8.0, pdf_escape(&fit));
        ly -= 14.0;
    }

    let _ = writeln!(s, "Q");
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

    // Pre-compute A-601.xx schedule pagination so T-001.00 Drawing Index lists every continuation sheet verbatim
    let sched_row_h: f64 = if draw_h >= 1000.0 { 18.0 } else { 14.0 };
    let sched_hdr_h: f64 = sched_row_h + 4.0;
    let sched_top_reserve: f64 = 52.0;
    let sched_bot_reserve: f64 = 32.0;
    let sched_cols: usize = if draw_w >= 1100.0 { 2 } else { 1 };
    let rows_per_col: usize = (((draw_h - sched_top_reserve - sched_bot_reserve - sched_hdr_h) / sched_row_h).floor() as usize).max(1);
    // Reserve 1 slot on the final column for the TOTAL summary footer row
    let rows_per_page: usize = (rows_per_col * sched_cols).max(1);
    let total_schedule_rows = life_safety.rooms.len();
    let sched_page_count: usize = if cfg.include_life_safety.unwrap_or(true) {
        // Ensure TOTAL footer fits on the last page (if exact multiple, still fits in extra footer row below or next page)
        let needed_slots = total_schedule_rows + 1;
        needed_slots.div_ceil(rows_per_page).max(1)
    } else {
        0
    };

    // Pre-compute P0 #20 schedule rows deterministically so T-001.00 Drawing Index lists every sheet verbatim
    let include_ls = cfg.include_life_safety.unwrap_or(true);
    let mut sorted_doors: Vec<_> = model.doors.values().collect();
    sorted_doors.sort_by(|a, b| {
        let la = model.walls.get(&a.host_wall).map(|w| w.level.as_str()).unwrap_or("");
        let lb = model.walls.get(&b.host_wall).map(|w| w.level.as_str()).unwrap_or("");
        la.cmp(lb).then_with(|| a.id.cmp(&b.id))
    });
    let door_rows: Vec<Vec<String>> = sorted_doors
        .iter()
        .map(|d| {
            let host = model.walls.get(&d.host_wall);
            let lvl = host.map(|w| w.level.as_str()).unwrap_or("Level 1");
            let host_upper = host.map(|w| format!("{} {}", w.assembly_type, w.name).to_ascii_uppercase()).unwrap_or_default();
            let fire = if !d.fire_rating.trim().is_empty() {
                d.fire_rating.clone()
            } else if host_upper.contains("2-HR") || host_upper.contains("FIRE") {
                "90 MIN".to_string()
            } else if host_upper.contains("1-HR") {
                "45 MIN".to_string()
            } else {
                "NON-RATED".to_string()
            };
            let hw = if fire != "NON-RATED" { "HW-01 CLOSER/LATCH" } else { "HW-02 PASSAGE" };
            let swing = if d.swing_left { "LH" } else { "RH" };
            vec![
                d.mark.clone(),
                lvl.to_string(),
                fmt_imperial_ft_in(d.width_m),
                fmt_imperial_ft_in(d.height_m),
                format!("{} ({swing})", d.family_type),
                fire,
                hw.to_string(),
                d.name.clone(),
            ]
        })
        .collect();

    let mut sorted_windows: Vec<_> = model.windows.values().collect();
    sorted_windows.sort_by(|a, b| {
        let la = model.walls.get(&a.host_wall).map(|w| w.level.as_str()).unwrap_or("");
        let lb = model.walls.get(&b.host_wall).map(|w| w.level.as_str()).unwrap_or("");
        la.cmp(lb).then_with(|| a.id.cmp(&b.id))
    });
    let window_rows: Vec<Vec<String>> = sorted_windows
        .iter()
        .map(|win| {
            let lvl = model.walls.get(&win.host_wall).map(|w| w.level.as_str()).unwrap_or("Level 1");
            let u_imp = (win.u_value * 0.176_110_18).clamp(0.18, 0.55);
            vec![
                win.mark.clone(),
                lvl.to_string(),
                fmt_imperial_ft_in(win.width_m),
                fmt_imperial_ft_in(win.height_m),
                fmt_imperial_ft_in(win.sill_m),
                "IGU LOW-E".to_string(),
                format!("{u_imp:.2}"),
                "0.36".to_string(),
            ]
        })
        .collect();

    let finish_rows: Vec<Vec<String>> = life_safety
        .rooms
        .iter()
        .map(|r| {
            let upper = r.name.to_ascii_uppercase();
            let (floor, base, walls, ceiling) = if upper.contains("RESTROOM") || upper.contains("BATH") || upper.contains("WC") {
                ("PORCELAIN TILE", "CERAMIC 4\"", "MOISTURE GWB", "PAINTED GWB 8'-6\"")
            } else if upper.contains("LOBBY") || upper.contains("CORRIDOR") || upper.contains("HALL") {
                ("TERRAZZO", "STONE 4\"", "LEVEL 5 GWB", "ACT 9'-6\"")
            } else if upper.contains("MECH") || upper.contains("UTIL") || upper.contains("STAIR") {
                ("SEALED CONC.", "RUBBER 4\"", "PAINTED CMU", "EXPOSED STRUCT.")
            } else {
                ("CARPET TILE", "RUBBER 4\"", "PAINTED GWB", "ACT 9'-0\"")
            };
            vec![
                r.number.clone(),
                r.name.clone(),
                r.level.clone(),
                format!("{:.0}", r.area_sqft),
                floor.to_string(),
                base.to_string(),
                walls.to_string(),
                ceiling.to_string(),
            ]
        })
        .collect();

    // Build sheet manifest first so T-001.00 Drawing Index lists every sheet verbatim
    let include_site_plan = cfg.include_site_plan.unwrap_or(true);
    let include_rcp = cfg.include_rcp.unwrap_or(true);
    let include_wall_sections = cfg.include_wall_sections.unwrap_or(true);
    let include_disciplines = cfg.include_disciplines.unwrap_or(true);
    let include_energy_envelope = cfg.include_energy_envelope.unwrap_or(true);

    let mut sheet_list: Vec<(String, String)> = vec![("T-001.00".to_string(), "TITLE SHEET & DRAWING INDEX".to_string())];
    if cfg.include_zoning.unwrap_or(true) {
        sheet_list.push(("Z-001.00".to_string(), "ZONING DIAGRAM (ZD1) & DEP SCP TAKEOFF".to_string()));
    }
    if include_site_plan {
        sheet_list.push(("A-001.00".to_string(), "SITE PLAN & ZONING LOT CONTEXT".to_string()));
    }
    for (idx, (lvl_name, _)) in lvls.iter().enumerate() {
        sheet_list.push((floor_plan_sheet_number(idx), format!("FLOOR PLAN - {}", lvl_name.to_ascii_uppercase())));
    }
    if include_rcp {
        for (idx, (lvl_name, _)) in lvls.iter().enumerate() {
            sheet_list.push((rcp_sheet_number(idx, lvls.len()), format!("REFLECTED CEILING PLAN - {}", lvl_name.to_ascii_uppercase())));
        }
    }
    if cfg.include_elevations.unwrap_or(true) {
        sheet_list.push(("A-201.00".to_string(), "NORTH & SOUTH EXTERIOR ELEVATIONS".to_string()));
        sheet_list.push(("A-202.00".to_string(), "EAST & WEST EXTERIOR ELEVATIONS".to_string()));
    }
    if cfg.include_sections.unwrap_or(true) {
        sheet_list.push(("A-301.00".to_string(), "BUILDING SECTION A-A".to_string()));
    }
    if include_wall_sections {
        sheet_list.push(("A-401.00".to_string(), "TYPICAL EXTERIOR WALL SECTION (3/4\" = 1'-0\")".to_string()));
        sheet_list.push(("A-501.00".to_string(), "ENLARGED STAIR SECTION & ADA RESTROOM DETAIL".to_string()));
    }
    for p_idx in 0..sched_page_count {
        let no = format!("A-601.{p_idx:02}");
        let title = if sched_page_count == 1 {
            "LIFE-SAFETY EGRESS & ARCHITECTURAL SCHEDULES".to_string()
        } else {
            format!("LIFE-SAFETY EGRESS & SCHEDULES (CONT. {}/{})", p_idx + 1, sched_page_count)
        };
        sheet_list.push((no, title));
    }
    if include_ls {
        sheet_list.extend(paginated_sheet_entries("A-602", "DOOR SCHEDULE", door_rows.len(), rows_per_page));
        sheet_list.extend(paginated_sheet_entries("A-603", "WINDOW SCHEDULE", window_rows.len(), rows_per_page));
        sheet_list.extend(paginated_sheet_entries("A-604", "ROOM FINISH SCHEDULE", finish_rows.len(), rows_per_page));
        sheet_list.push(("A-605.00".to_string(), "WALL & FLOOR ASSEMBLY TYPE LEGEND".to_string()));
        for (idx, (lvl_name, _)) in lvls.iter().enumerate() {
            sheet_list.push((life_safety_sheet_number(idx), format!("LIFE SAFETY & EGRESS PLAN - {}", lvl_name.to_ascii_uppercase())));
        }
    }
    if include_disciplines {
        sheet_list.push(("S-101.00".to_string(), "STRUCTURAL FRAMING & FOUNDATION PLAN".to_string()));
        sheet_list.push(("M-101.00".to_string(), "MECHANICAL HVAC DUCTWORK & EQUIPMENT PLAN".to_string()));
        sheet_list.push(("P-101.00".to_string(), "PLUMBING PIPING & FIXTURE PLAN".to_string()));
        sheet_list.push(("E-101.00".to_string(), "ELECTRICAL POWER, LIGHTING & CABLE TRAY PLAN".to_string()));
    }
    if include_energy_envelope {
        sheet_list.push(("EN-001.00".to_string(), "NYCECC 2020 ENERGY ENVELOPE COMPLIANCE (CLIMATE ZONE 4A)".to_string()));
    }

    let mut pages: Vec<PdfSheetPage> = Vec::with_capacity(sheet_list.len());

    // Sheet 1: T-001.00 Title Sheet & Drawing Index (flows cleanly into 2 columns if index exceeds viewport height)
    {
        let mut s = String::with_capacity(4096);
        draw_dob_title_block(&mut s, w, h, &model.project_name, "T-001.00", "TITLE SHEET & DRAWING INDEX", &meta);
        let _ = writeln!(s, "q {draw_x:.2} {draw_y:.2} {draw_w:.2} {draw_h:.2} re W n");
        let _ = writeln!(
            s,
            "BT /F2 18.0 Tf {:.2} {:.2} Td ({} - NYC DOB CONSTRUCTION DOCUMENTS) Tj ET",
            draw_x + 12.0,
            draw_y + draw_h - 30.0,
            pdf_escape(&model.project_name)
        );
        let _ = writeln!(s, "BT /F2 12.0 Tf {:.2} {:.2} Td (DRAWING INDEX) Tj ET", draw_x + 12.0, draw_y + draw_h - 64.0);
        let idx_fs: f64 = if draw_h >= 1000.0 { 10.0 } else { 7.5 };
        let idx_step: f64 = if draw_h >= 1000.0 { 16.0 } else { 11.5 };
        let start_y = draw_y + draw_h - 86.0;
        let min_y = draw_y + 44.0;
        let max_rows_col = if start_y > min_y { (((start_y - min_y) / idx_step).floor() as usize).max(1) } else { 1 };
        let idx_cols = sheet_list.len().div_ceil(max_rows_col).clamp(1, 4);
        let col_stride = (draw_w - 32.0) / (idx_cols as f64);
        let max_entries = max_rows_col.saturating_mul(idx_cols);
        for (i, (no, title)) in sheet_list.iter().take(max_entries).enumerate() {
            let col = i / max_rows_col;
            let row = i % max_rows_col;
            let ix = draw_x + 16.0 + (col as f64) * col_stride;
            let iy = start_y - (row as f64) * idx_step;
            let line = fit_pdf_cell(&format!("{no:<10}  {title}"), idx_fs, (col_stride - 12.0).max(40.0));
            let _ = writeln!(s, "BT /F1 {idx_fs:.1} Tf {ix:.2} {iy:.2} Td ({}) Tj ET", pdf_escape(&line));
        }
        let _ = writeln!(
            s,
            "BT /F1 9.5 Tf {:.2} {:.2} Td (SUMMARY: {} LEVELS | {} WALLS | {} ROOMS | {} DOORS | {} WINDOWS | {} TOTAL OCCUPANTS | SHEET SIZE: {}) Tj ET",
            draw_x + 12.0,
            draw_y + 24.0,
            lvls.len(),
            model.walls.len(),
            model.rooms.len(),
            model.doors.len(),
            model.windows.len(),
            life_safety.total_occupants,
            pdf_escape(meta.size.label())
        );
        let _ = writeln!(s, "Q");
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

    // Site Plan A-001.00 (P0 #21)
    if include_site_plan {
        let mut s = String::with_capacity(4096);
        draw_dob_title_block(&mut s, w, h, &model.project_name, "A-001.00", "SITE PLAN & ZONING LOT CONTEXT", &meta);
        draw_site_plan_in_rect(&mut s, model, &zd1, draw_x, draw_y, draw_w, draw_h);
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

    // Reflected Ceiling Plans A-111.00+ (P0 #21)
    if include_rcp {
        for (idx, (lvl_name, elev)) in lvls.iter().enumerate() {
            let no = rcp_sheet_number(idx, lvls.len());
            let title = format!("REFLECTED CEILING PLAN - {} ({:+.2}m)", lvl_name.to_ascii_uppercase(), elev);
            let mut s = String::with_capacity(4096);
            draw_dob_title_block(&mut s, w, h, &model.project_name, &no, &title, &meta);
            draw_rcp_in_rect(&mut s, model, lvl_name, draw_x, draw_y, draw_w, draw_h);
            pages.push(PdfSheetPage { stream: s });
        }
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

    // Wall Sections & Enlarged Details A-401.00 & A-501.00 (P0 #21)
    if include_wall_sections {
        let mut s401 = String::with_capacity(4096);
        draw_dob_title_block(&mut s401, w, h, &model.project_name, "A-401.00", "TYPICAL EXTERIOR WALL SECTION (3/4\" = 1'-0\")", &meta);
        draw_wall_section_in_rect(&mut s401, model, draw_x, draw_y, draw_w, draw_h);
        pages.push(PdfSheetPage { stream: s401 });

        let mut s501 = String::with_capacity(4096);
        draw_dob_title_block(&mut s501, w, h, &model.project_name, "A-501.00", "ENLARGED STAIR SECTION & ADA RESTROOM DETAIL", &meta);
        draw_enlarged_details_in_rect(&mut s501, model, draw_x, draw_y, draw_w, draw_h);
        pages.push(PdfSheetPage { stream: s501 });
    }

    // Life-Safety & Architectural Schedules A-601.00, A-601.01+ (multi-column & multi-page bordered tables, 0 dropped rooms)
    if sched_page_count > 0 {
        let total_area_sqft: f64 = life_safety.rooms.iter().map(|r| r.area_sqft).sum();
        let col_gap: f64 = 20.0;
        let col_w: f64 = (draw_w - 24.0 - col_gap * (sched_cols.saturating_sub(1) as f64)) / (sched_cols as f64);
        let cell_fs: f64 = if draw_h >= 1000.0 { 8.5 } else { 6.5 };
        // Relative column fractions summing to 1.0: NO | ROOM NAME | LEVEL | GRP | AREA | OCC | EXITS | TRAVEL | PA
        const COL_FRACS: [f64; 9] = [0.09, 0.28, 0.15, 0.08, 0.11, 0.07, 0.07, 0.10, 0.05];
        const COL_HDRS: [&str; 9] = ["NO.", "ROOM NAME", "LEVEL", "GRP", "AREA SF", "OCC", "EXITS", "TRAVEL", "PA"];

        let mut row_cursor: usize = 0;
        let mut total_emitted = false;
        for p_idx in 0..sched_page_count {
            let sheet_no = format!("A-601.{p_idx:02}");
            let sheet_title = if sched_page_count == 1 {
                "LIFE-SAFETY & SCHEDULES".to_string()
            } else {
                format!("LIFE-SAFETY & SCHEDULES ({}/{})", p_idx + 1, sched_page_count)
            };
            let mut s = String::with_capacity(8192);
            draw_dob_title_block(&mut s, w, h, &model.project_name, &sheet_no, &sheet_title, &meta);

            // Strict PDF clip box for schedule drawing area
            let _ = writeln!(s, "q {draw_x:.2} {draw_y:.2} {draw_w:.2} {draw_h:.2} re W n");
            let hdr_banner = fit_pdf_cell(
                &format!(
                    "NYC BC CH. 10 OCCUPANCY & EGRESS SCHEDULE | ROOMS: {} | TOTAL OCC: {} | PA: {} | SHEET {}/{}",
                    total_schedule_rows,
                    life_safety.total_occupants,
                    if life_safety.place_of_assembly_required { "REQUIRED" } else { "NO" },
                    p_idx + 1,
                    sched_page_count
                ),
                11.5,
                draw_w - 24.0,
            );
            let _ = writeln!(s, "BT /F2 11.5 Tf {:.2} {:.2} Td ({}) Tj ET", draw_x + 12.0, draw_y + draw_h - 26.0, pdf_escape(&hdr_banner));

            let table_top = draw_y + draw_h - sched_top_reserve;
            for c_idx in 0..sched_cols {
                if row_cursor >= total_schedule_rows && total_emitted {
                    break;
                }
                let tx = draw_x + 12.0 + (c_idx as f64) * (col_w + col_gap);
                let remaining_rows = total_schedule_rows.saturating_sub(row_cursor);
                let take_rows = remaining_rows.min(rows_per_col);
                let include_total_here = !total_emitted && (row_cursor + take_rows >= total_schedule_rows) && (take_rows < rows_per_col);

                // Compute column X offsets
                let mut cx_offs = [0.0_f64; 10];
                cx_offs[0] = tx;
                for ci in 0..9 {
                    cx_offs[ci + 1] = cx_offs[ci] + col_w * COL_FRACS[ci];
                }

                // Header row shaded bar (0.88 g) + bold labels
                let hdr_y = table_top - sched_hdr_h;
                let _ = writeln!(s, "q 0.88 g {tx:.2} {hdr_y:.2} {col_w:.2} {sched_hdr_h:.2} re f Q");
                let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G {tx:.2} {hdr_y:.2} {col_w:.2} {sched_hdr_h:.2} re S");
                for ci in 0..9 {
                    let lbl = fit_pdf_cell(COL_HDRS[ci], cell_fs, (cx_offs[ci + 1] - cx_offs[ci] - 4.0).max(12.0));
                    let _ = writeln!(
                        s,
                        "BT /F2 {cell_fs:.1} Tf {:.2} {:.2} Td ({}) Tj ET",
                        cx_offs[ci] + 3.0,
                        hdr_y + (sched_hdr_h - cell_fs) * 0.5 + 1.0,
                        pdf_escape(&lbl)
                    );
                }

                let mut cur_y = hdr_y;
                for local_r in 0..take_rows {
                    let row = &life_safety.rooms[row_cursor];
                    row_cursor += 1;
                    cur_y -= sched_row_h;
                    // Alternating row shading (0.96 g on even rows)
                    if local_r % 2 == 0 {
                        let _ = writeln!(s, "q 0.96 g {tx:.2} {cur_y:.2} {col_w:.2} {sched_row_h:.2} re f Q");
                    }
                    let _ = writeln!(s, "{AIA_THIN_PT:.2} w 0.45 G {tx:.2} {cur_y:.2} m {:.2} {cur_y:.2} l S", tx + col_w);
                    let cells = [
                        row.number.clone(),
                        row.name.clone(),
                        row.level.clone(),
                        row.occupancy_group.clone(),
                        format!("{:.0}", row.area_sqft),
                        format!("{}", row.occupant_load),
                        format!("{}", row.min_exits_required),
                        format!("{:.1}ft", row.egress_travel_distance_ft),
                        if row.place_of_assembly { "PA".to_string() } else { "-".to_string() },
                    ];
                    let text_y = cur_y + (sched_row_h - cell_fs) * 0.5 + 1.0;
                    for ci in 0..9 {
                        let cell_txt = fit_pdf_cell(&cells[ci], cell_fs, (cx_offs[ci + 1] - cx_offs[ci] - 5.0).max(10.0));
                        let _ =
                            writeln!(s, "BT /F1 {cell_fs:.1} Tf {:.2} {text_y:.2} Td ({}) Tj ET", cx_offs[ci] + 3.0, pdf_escape(&cell_txt));
                    }
                }

                if include_total_here {
                    cur_y -= sched_row_h;
                    let _ = writeln!(s, "q 0.90 g {tx:.2} {cur_y:.2} {col_w:.2} {sched_row_h:.2} re f Q");
                    let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G {tx:.2} {cur_y:.2} {col_w:.2} {sched_row_h:.2} re S");
                    let text_y = cur_y + (sched_row_h - cell_fs) * 0.5 + 1.0;
                    let total_cells = [
                        "TOTAL".to_string(),
                        format!("{} / {} ROOMS (0 DROPPED)", total_schedule_rows, total_schedule_rows),
                        String::new(),
                        String::new(),
                        format!("{total_area_sqft:.0}"),
                        format!("{}", life_safety.total_occupants),
                        String::new(),
                        String::new(),
                        if life_safety.place_of_assembly_required { "PA".to_string() } else { "NO".to_string() },
                    ];
                    for ci in 0..9 {
                        if total_cells[ci].is_empty() {
                            continue;
                        }
                        let cell_txt = fit_pdf_cell(&total_cells[ci], cell_fs, (cx_offs[ci + 1] - cx_offs[ci] - 5.0).max(10.0));
                        let _ =
                            writeln!(s, "BT /F2 {cell_fs:.1} Tf {:.2} {text_y:.2} Td ({}) Tj ET", cx_offs[ci] + 3.0, pdf_escape(&cell_txt));
                    }
                    total_emitted = true;
                }

                // Vertical column dividers + outer table border
                let table_h = table_top - cur_y;
                let _ = writeln!(s, "{AIA_THIN_PT:.2} w 0.35 G");
                for &vx in &cx_offs[1..9] {
                    let _ = writeln!(s, "{vx:.2} {cur_y:.2} m {vx:.2} {table_top:.2} l S");
                }
                let _ = writeln!(s, "{AIA_PROJ_PT:.2} w 0 G {tx:.2} {cur_y:.2} {col_w:.2} {table_h:.2} re S");
            }

            let _ = writeln!(s, "Q");
            pages.push(PdfSheetPage { stream: s });
        }
    }

    // P0 #20 Core CD Schedules & Graphic Life-Safety Egress Plans (A-602.00+, A-603.00+, A-604.00+, A-605.00, LS-101.00+)
    if include_ls {
        // A-602.00+ Door Schedule
        let door_total = vec![
            "TOTAL".to_string(),
            format!("{} / {} DOORS (0 DROPPED)", door_rows.len(), door_rows.len()),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ];
        pages.extend(render_paginated_schedule_sheets(
            &PaginatedScheduleSpec {
                sheet_prefix: "A-602",
                base_title: "DOOR SCHEDULE",
                banner_prefix: "ARCHITECTURAL DOOR SCHEDULE (AIA / NYC DOB)",
                col_hdrs: &["MARK", "LEVEL", "WIDTH", "HEIGHT", "TYPE / LEAF", "FIRE", "HARDWARE", "REMARKS"],
                col_fracs: &[0.10, 0.13, 0.09, 0.09, 0.17, 0.11, 0.17, 0.14],
                rows: &door_rows,
                total_row: &door_total,
            },
            &model.project_name,
            &meta,
            w,
            h,
            draw_x,
            draw_y,
            draw_w,
            draw_h,
            sched_cols,
            rows_per_col,
            sched_row_h,
            sched_hdr_h,
            sched_top_reserve,
        ));

        // A-603.00+ Window Schedule
        let win_total = vec![
            "TOTAL".to_string(),
            format!("{} / {} WINDOWS (0 DROPPED)", window_rows.len(), window_rows.len()),
            String::new(),
            String::new(),
            String::new(),
            "IGU LOW-E".to_string(),
            String::new(),
            String::new(),
        ];
        pages.extend(render_paginated_schedule_sheets(
            &PaginatedScheduleSpec {
                sheet_prefix: "A-603",
                base_title: "WINDOW SCHEDULE",
                banner_prefix: "ARCHITECTURAL WINDOW & GLAZING SCHEDULE",
                col_hdrs: &["MARK", "LEVEL", "WIDTH", "HEIGHT", "SILL HT", "GLAZING", "U-VAL", "SHGC"],
                col_fracs: &[0.11, 0.15, 0.11, 0.11, 0.11, 0.19, 0.11, 0.11],
                rows: &window_rows,
                total_row: &win_total,
            },
            &model.project_name,
            &meta,
            w,
            h,
            draw_x,
            draw_y,
            draw_w,
            draw_h,
            sched_cols,
            rows_per_col,
            sched_row_h,
            sched_hdr_h,
            sched_top_reserve,
        ));

        // A-604.00+ Room Finish Schedule
        let total_finish_sf: f64 = life_safety.rooms.iter().map(|r| r.area_sqft).sum();
        let finish_total = vec![
            "TOTAL".to_string(),
            format!("{} / {} ROOMS (0 DROPPED)", finish_rows.len(), finish_rows.len()),
            String::new(),
            format!("{total_finish_sf:.0}"),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ];
        pages.extend(render_paginated_schedule_sheets(
            &PaginatedScheduleSpec {
                sheet_prefix: "A-604",
                base_title: "ROOM FINISH SCHEDULE",
                banner_prefix: "ARCHITECTURAL ROOM FINISH SCHEDULE",
                col_hdrs: &["NO.", "ROOM NAME", "LEVEL", "AREA SF", "FLOOR", "BASE", "WALLS", "CEILING"],
                col_fracs: &[0.08, 0.20, 0.12, 0.09, 0.13, 0.11, 0.13, 0.14],
                rows: &finish_rows,
                total_row: &finish_total,
            },
            &model.project_name,
            &meta,
            w,
            h,
            draw_x,
            draw_y,
            draw_w,
            draw_h,
            sched_cols,
            rows_per_col,
            sched_row_h,
            sched_hdr_h,
            sched_top_reserve,
        ));

        // A-605.00 Wall & Floor Assembly Type Legend
        pages.push(render_assembly_type_legend_sheet(model, &meta, w, h, draw_x, draw_y, draw_w, draw_h));

        // LS-101.00+ Graphic Life-Safety Egress Plans (one per level)
        for (idx, (lvl_name, elev)) in lvls.iter().enumerate() {
            let no = life_safety_sheet_number(idx);
            let title = format!("LIFE SAFETY & EGRESS PLAN - {} ({:+.2}m)", lvl_name.to_ascii_uppercase(), elev);
            let mut s = String::with_capacity(8192);
            draw_dob_title_block(&mut s, w, h, &model.project_name, &no, &title, &meta);
            draw_egress_overlay_in_rect(&mut s, model, &life_safety, lvl_name, draw_x, draw_y, draw_w, draw_h);
            pages.push(PdfSheetPage { stream: s });
        }
    }

    // Multi-Discipline Coordination Sheets S-101.00 / M-101.00 / P-101.00 / E-101.00 (P0 #21)
    if include_disciplines {
        let base_lvl = lvls.first().map(|(n, _)| n.as_str()).unwrap_or("Level 1");
        let discipline_sheets = [
            ("S-101.00", "STRUCTURAL FRAMING & FOUNDATION PLAN", CoordinationDiscipline::Structural),
            ("M-101.00", "MECHANICAL HVAC DUCTWORK & EQUIPMENT PLAN", CoordinationDiscipline::Mechanical),
            ("P-101.00", "PLUMBING PIPING & FIXTURE PLAN", CoordinationDiscipline::Plumbing),
            ("E-101.00", "ELECTRICAL POWER, LIGHTING & CABLE TRAY PLAN", CoordinationDiscipline::Electrical),
        ];
        for (sheet_no, title, disc) in discipline_sheets {
            let mut s = String::with_capacity(4096);
            draw_dob_title_block(&mut s, w, h, &model.project_name, sheet_no, title, &meta);
            draw_discipline_plan_in_rect(&mut s, model, base_lvl, disc, draw_x, draw_y, draw_w, draw_h);
            pages.push(PdfSheetPage { stream: s });
        }
    }

    // NYCECC 2020 Energy Envelope Compliance Sheet EN-001.00 (P1 #22)
    if include_energy_envelope {
        let en_summary = crate::wave26_deliverables::compute_energy_envelope_summary(state)?;
        let mut s = String::with_capacity(4096);
        draw_dob_title_block(
            &mut s,
            w,
            h,
            &model.project_name,
            "EN-001.00",
            "NYCECC 2020 ENERGY ENVELOPE COMPLIANCE (CLIMATE ZONE 4A)",
            &meta,
        );
        crate::wave26_deliverables::draw_en001_sheet_in_rect(&mut s, &en_summary, draw_x, draw_y, draw_w, draw_h);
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
