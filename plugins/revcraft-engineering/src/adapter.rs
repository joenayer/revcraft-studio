//! Thin, pure-Rust adapter converting BIMCraft host JSON (`inspect` + `elements`)
//! into a `revcraft_bim::BimModel` in SI meters.

use revcraft_bim::{
    BimModel, Door, Duct, Floor, Foundation, Level, MepSystem, Pipe, Roof, Room, Stair, StructuralBeam, StructuralColumn, Wall, Window,
};
use revcraft_geom::{StairTopology, Vec2, Vec3, WallCurve};
use serde_json::Value;
use std::collections::BTreeMap;

/// Metadata about how the BIMCraft model was mapped into RevCraft.
#[derive(Debug, Clone)]
pub struct AdapterSummary {
    pub unit_scale_to_m: f64,
    pub levels: usize,
    pub walls: usize,
    pub doors: usize,
    pub windows: usize,
    pub floors: usize,
    pub roofs: usize,
    pub rooms: usize,
    pub columns: usize,
    pub beams: usize,
    pub footings: usize,
    pub ducts: usize,
    pub pipes: usize,
    pub stairs: usize,
    pub structural_mode: &'static str,
}

/// Returns the multiplicative scale factor from a BIMCraft length unit name to meters.
pub fn unit_to_meters(unit: &str) -> f64 {
    match unit.trim().to_ascii_lowercase().as_str() {
        "mm" | "millimeters" | "millimetres" => 0.001,
        "cm" | "centimeters" | "centimetres" => 0.01,
        "m" | "meters" | "metres" => 1.0,
        "ft" | "feet" => 0.3048,
        "in" | "inches" => 0.0254,
        _ => 0.001,
    }
}

fn f64_field(v: &Value, key: &str, default: f64) -> f64 {
    v.get(key).and_then(Value::as_f64).filter(|x| x.is_finite()).unwrap_or(default)
}

fn str_field<'a>(v: &'a Value, key: &str, default: &'a str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or(default)
}

fn vec2_field(v: &Value, key: &str, scale: f64) -> Option<Vec2> {
    let arr = v.get(key)?.as_array()?;
    let x = arr.first()?.as_f64()?;
    let y = arr.get(1)?.as_f64()?;
    if x.is_finite() && y.is_finite() { Some(Vec2::new(x * scale, y * scale)) } else { None }
}

fn vec3_field(v: &Value, key: &str, scale: f64, fallback_z_m: f64) -> Option<Vec3> {
    let arr = v.get(key)?.as_array()?;
    let x = arr.first()?.as_f64()?;
    let y = arr.get(1)?.as_f64()?;
    let z = arr.get(2).and_then(Value::as_f64).map_or(fallback_z_m, |zv| zv * scale);
    if x.is_finite() && y.is_finite() && z.is_finite() { Some(Vec3::new(x * scale, y * scale, z)) } else { None }
}

fn polygon_field(v: &Value, key: &str, scale: f64) -> Vec<Vec2> {
    let Some(arr) = v.get(key).and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|pt| {
            let p = pt.as_array()?;
            let x = p.first()?.as_f64()?;
            let y = p.get(1)?.as_f64()?;
            if x.is_finite() && y.is_finite() { Some(Vec2::new(x * scale, y * scale)) } else { None }
        })
        .collect()
}

fn elem_name(v: &Value, prefix: &str, idx: usize) -> String {
    if let Some(n) = v.get("name").and_then(Value::as_str)
        && !n.trim().is_empty()
    {
        return n.trim().to_string();
    }
    if let Some(id) = v.get("id").and_then(Value::as_u64) {
        return format!("{prefix}_{id}");
    }
    format!("{prefix}_{}", idx + 1)
}

/// Converts BIMCraft `inspect` (brief) + categorized `elements` responses into a `BimModel`.
#[allow(clippy::too_many_arguments)]
pub fn build_bim_model(
    inspect: &Value,
    level_elems: &[Value],
    walls: &[Value],
    doors: &[Value],
    windows: &[Value],
    floors: &[Value],
    roofs: &[Value],
    rooms: &[Value],
    columns: &[Value],
    beams: &[Value],
    footings: &[Value],
    synthesize_bearing_frame: bool,
) -> (BimModel, AdapterSummary) {
    let project_name = str_field(inspect, "name", "RevCraft Studio Model");
    let units = str_field(inspect, "units", "mm");
    let scale = unit_to_meters(units);

    let mut model = BimModel::new(project_name);

    // Map BIMCraft level GUID -> RevCraft level name, and level name -> elevation_m
    let mut level_guid_to_name: BTreeMap<String, String> = BTreeMap::new();
    let mut default_level = "Level 1".to_string();

    for (idx, lv) in level_elems.iter().enumerate() {
        let name = str_field(lv, "name", "Level").to_string();
        let elev_m = f64_field(lv, "elevation", 0.0) * scale;
        if idx == 0 {
            default_level.clone_from(&name);
        }
        if let Some(guid) = lv.get("guid").and_then(Value::as_str) {
            level_guid_to_name.insert(guid.to_string(), name.clone());
        }
        let id = model.alloc_id();
        model.levels.insert(name.clone(), Level { id, name, elevation_m: elev_m });
    }

    // Fallback to inspect.levels if `elements {"category":"level"}` was empty
    if model.levels.is_empty()
        && let Some(arr) = inspect.get("levels").and_then(Value::as_array)
    {
        for (idx, lv) in arr.iter().enumerate() {
            let name = str_field(lv, "name", "Level 1").to_string();
            let elev_m = f64_field(lv, "elevation", 0.0) * scale;
            if idx == 0 {
                default_level.clone_from(&name);
            }
            let id = model.alloc_id();
            model.levels.insert(name.clone(), Level { id, name, elevation_m: elev_m });
        }
    }
    if model.levels.is_empty() {
        let id = model.alloc_id();
        model.levels.insert(default_level.clone(), Level { id, name: default_level.clone(), elevation_m: 0.0 });
    }

    let level_names: std::collections::BTreeSet<String> = model.levels.keys().cloned().collect();
    let resolve_level = |v: &Value, key: &str| -> String {
        if let Some(raw) = v.get(key).and_then(Value::as_str) {
            if let Some(mapped) = level_guid_to_name.get(raw) {
                return mapped.clone();
            }
            if level_names.contains(raw) {
                return raw.to_string();
            }
        }
        default_level.clone()
    };

    // Walls (also track host GUID -> RevCraft wall name)
    let mut wall_guid_to_name: BTreeMap<String, String> = BTreeMap::new();
    for (idx, w) in walls.iter().enumerate() {
        let Some(start) = vec2_field(w, "start", scale) else {
            continue;
        };
        let Some(end) = vec2_field(w, "end", scale) else {
            continue;
        };
        let name = elem_name(w, "Wall", idx);
        if let Some(guid) = w.get("guid").and_then(Value::as_str) {
            wall_guid_to_name.insert(guid.to_string(), name.clone());
        }
        let level = resolve_level(w, "level");
        let top_level = w.get("top_level").and_then(Value::as_str).and_then(|g| level_guid_to_name.get(g).cloned());
        let height_m = (f64_field(w, "height", 3000.0) * scale).max(0.1);
        let thickness_m = (f64_field(w, "thickness", 200.0) * scale).max(0.05);
        let wall_type = str_field(w, "type", "Basic Wall");
        let is_curtain = w.get("curtain_wall").and_then(Value::as_bool).unwrap_or(false);
        let assembly_type = if wall_type.to_ascii_lowercase().contains("exterior") || thickness_m >= 0.22 {
            "Ext_Brick_300".to_string()
        } else {
            "Int_Partition_120".to_string()
        };
        let id = model.alloc_id();
        model.walls.insert(
            name.clone(),
            Wall {
                id,
                name: name.clone(),
                mark: str_field(w, "mark", &name).to_string(),
                level,
                top_level,
                start,
                end,
                curve: WallCurve::Line,
                height_m,
                thickness_m,
                assembly_type,
                is_curtain,
                structural: thickness_m >= 0.20,
                phase: "New Construction".into(),
                workset: "Architecture".into(),
                params: BTreeMap::new(),
            },
        );
    }

    // Doors (allow "Unassigned" host_wall fallback when walls are not fetched, e.g. fuel-budgeted code_compliance)
    for (idx, d) in doors.iter().enumerate() {
        let host_wall = d
            .get("host")
            .and_then(Value::as_str)
            .and_then(|g| wall_guid_to_name.get(g).cloned())
            .or_else(|| model.walls.keys().next().cloned())
            .unwrap_or_else(|| "Unassigned".to_string());
        let base_name = elem_name(d, "Door", idx);
        let mut name = base_name.clone();
        let mut suffix = 2usize;
        while model.doors.contains_key(&name) {
            name = format!("{base_name}_{suffix}");
            suffix += 1;
        }
        let id = model.alloc_id();
        model.doors.insert(
            name.clone(),
            Door {
                id,
                name: name.clone(),
                mark: str_field(d, "mark", &name).to_string(),
                host_wall,
                offset_along_wall_m: optional_f64_field(d, "offset").map_or(1.0, |v| v * scale).max(0.0),
                width_m: optional_f64_field(d, "width").map_or(0.90, |v| v * scale).max(0.3),
                height_m: optional_f64_field(d, "height").map_or(2.10, |v| v * scale).max(0.5),
                sill_m: optional_f64_field(d, "sill").map_or(0.0, |v| v * scale).max(0.0),
                swing_left: d.get("flip_hand").and_then(Value::as_bool).unwrap_or(false),
                fire_rating: String::new(),
                family_type: str_field(d, "type", "Single Door").to_string(),
                phase: "New Construction".into(),
                params: BTreeMap::new(),
            },
        );
    }

    // Windows
    for (idx, win) in windows.iter().enumerate() {
        let host_wall = win
            .get("host")
            .and_then(Value::as_str)
            .and_then(|g| wall_guid_to_name.get(g).cloned())
            .or_else(|| model.walls.keys().next().cloned());
        let Some(host_wall) = host_wall else {
            continue;
        };
        let name = elem_name(win, "Window", idx);
        let id = model.alloc_id();
        model.windows.insert(
            name.clone(),
            Window {
                id,
                name: name.clone(),
                mark: str_field(win, "mark", &name).to_string(),
                host_wall,
                offset_along_wall_m: (f64_field(win, "offset", 1000.0) * scale).max(0.0),
                width_m: (f64_field(win, "width", 1200.0) * scale).max(0.2),
                height_m: (f64_field(win, "height", 1500.0) * scale).max(0.2),
                sill_m: (f64_field(win, "sill", 900.0) * scale).max(0.0),
                u_value: 1.6,
                family_type: str_field(win, "type", "Fixed Window").to_string(),
                phase: "New Construction".into(),
                params: BTreeMap::new(),
            },
        );
    }

    // Floors
    for (idx, fl) in floors.iter().enumerate() {
        let boundary = polygon_field(fl, "boundary", scale);
        if boundary.len() < 3 {
            continue;
        }
        let name = elem_name(fl, "Floor", idx);
        let id = model.alloc_id();
        model.floors.insert(
            name.clone(),
            Floor {
                id,
                name,
                level: resolve_level(fl, "level"),
                boundary,
                thickness_m: (f64_field(fl, "thickness", 200.0) * scale).max(0.05),
                assembly_type: str_field(fl, "type", "Concrete_Slab_200").to_string(),
                structural: true,
                phase: "New Construction".into(),
            },
        );
    }

    // Roofs
    for (idx, rf) in roofs.iter().enumerate() {
        let mut boundary = polygon_field(rf, "boundary", scale);
        if boundary.len() < 3 {
            boundary = polygon_field(rf, "outline", scale);
        }
        if boundary.len() < 3 {
            continue;
        }
        let name = elem_name(rf, "Roof", idx);
        let id = model.alloc_id();
        model.roofs.insert(
            name.clone(),
            Roof {
                id,
                name,
                level: resolve_level(rf, "level"),
                boundary,
                thickness_m: (f64_field(rf, "thickness", 300.0) * scale).max(0.05),
                slope_deg: f64_field(rf, "slope", 0.0),
                overhang_m: (f64_field(rf, "overhang", 0.0) * scale).max(0.0),
                assembly_type: str_field(rf, "type", "Roof_Insulated_300").to_string(),
                phase: "New Construction".into(),
            },
        );
    }

    // Rooms (construct equivalent rectangle from area_m2 & perimeter_m centered on room.point when no polygon)
    for (idx, rm) in rooms.iter().enumerate() {
        let mut boundary = polygon_field(rm, "boundary", scale);
        if boundary.len() < 3 {
            let area = f64_field(rm, "area_m2", 0.0);
            if area <= 0.0 {
                // Skip unenclosed rooms rather than fabricating a synthetic 1 m² room
                continue;
            }
            let perim = f64_field(rm, "perimeter_m", 4.0 * area.sqrt()).max(4.0 * area.sqrt());
            let half_p = perim * 0.5;
            let disc = (half_p * half_p - 4.0 * area).max(0.0).sqrt();
            let rw = ((half_p + disc) * 0.5).max(0.5);
            let rd = (area / rw).max(0.5);
            let ctr = vec2_field(rm, "point", scale).unwrap_or(Vec2::new(rw * 0.5, rd * 0.5));
            boundary = vec![
                Vec2::new(ctr.x - rw * 0.5, ctr.y - rd * 0.5),
                Vec2::new(ctr.x + rw * 0.5, ctr.y - rd * 0.5),
                Vec2::new(ctr.x + rw * 0.5, ctr.y + rd * 0.5),
                Vec2::new(ctr.x - rw * 0.5, ctr.y + rd * 0.5),
            ];
        }
        let mut name = elem_name(rm, "Room", idx);
        if model.rooms.contains_key(&name) {
            name = format!("{name}_{}", idx + 1);
        }
        let id = model.alloc_id();
        model.rooms.insert(
            name.clone(),
            Room {
                id,
                name,
                number: str_field(rm, "number", "1").to_string(),
                level: resolve_level(rm, "level"),
                department: str_field(rm, "department", "General").to_string(),
                boundary,
                height_m: (f64_field(rm, "unbounded_height", 2700.0) * scale).max(1.5),
                phase: "New Construction".into(),
            },
        );
    }

    // Columns
    for (idx, col) in columns.iter().enumerate() {
        let pos = vec2_field(col, "at", scale).or_else(|| vec2_field(col, "position", scale)).or_else(|| vec2_field(col, "point", scale));
        let Some(position) = pos else {
            continue;
        };
        let name = elem_name(col, "Col", idx);
        let base_level = resolve_level(col, "level");
        let top_level = col.get("top_level").and_then(Value::as_str).and_then(|g| level_guid_to_name.get(g).cloned());
        let height_m = (f64_field(col, "height", 3000.0) * scale).max(0.5);
        let width_m = (f64_field(col, "width", 400.0) * scale).max(0.1);
        let depth_m = (f64_field(col, "depth", 400.0) * scale).max(0.1);
        let id = model.alloc_id();
        model.columns.insert(
            name.clone(),
            StructuralColumn {
                id,
                name: name.clone(),
                mark: str_field(col, "mark", &name).to_string(),
                base_level,
                top_level,
                position,
                width_m,
                depth_m,
                height_m,
                circular: false,
                material: "Concrete".into(),
                phase: "New Construction".into(),
            },
        );
    }

    // Beams (BIMCraft serializes beams with `axis: [[x1,y1,z1],[x2,y2,z2]]`, fallback to `start`/`end`)
    for (idx, bm) in beams.iter().enumerate() {
        let level = resolve_level(bm, "level");
        let lvl_z = model.levels.get(&level).map_or(3.0, |l| l.elevation_m);
        let axis_pts = bm.get("axis").and_then(Value::as_array).filter(|a| a.len() >= 2).and_then(|a| {
            let p0 = a[0].as_array()?;
            let p1 = a[1].as_array()?;
            let x0 = p0.first()?.as_f64()?;
            let y0 = p0.get(1)?.as_f64()?;
            let z0 = p0.get(2).and_then(Value::as_f64).map_or(lvl_z, |z| z * scale);
            let x1 = p1.first()?.as_f64()?;
            let y1 = p1.get(1)?.as_f64()?;
            let z1 = p1.get(2).and_then(Value::as_f64).map_or(lvl_z, |z| z * scale);
            if [x0, y0, z0, x1, y1, z1].iter().all(|v| v.is_finite()) {
                Some((Vec3::new(x0 * scale, y0 * scale, z0), Vec3::new(x1 * scale, y1 * scale, z1)))
            } else {
                None
            }
        });
        let (start, end) = if let Some((s, e)) = axis_pts {
            (s, e)
        } else {
            let Some(s) = vec3_field(bm, "start", scale, lvl_z) else {
                continue;
            };
            let Some(e) = vec3_field(bm, "end", scale, lvl_z) else {
                continue;
            };
            (s, e)
        };
        let mut name = elem_name(bm, "Beam", idx);
        if model.beams.contains_key(&name) {
            name = format!("{name}_{}", idx + 1);
        }
        let id = model.alloc_id();
        model.beams.insert(
            name.clone(),
            StructuralBeam {
                id,
                name: name.clone(),
                mark: str_field(bm, "mark", &name).to_string(),
                level,
                start,
                end,
                width_m: (f64_field(bm, "width", 250.0) * scale).max(0.1),
                depth_m: (f64_field(bm, "depth", 400.0) * scale).max(0.15),
                profile: str_field(bm, "type", "W18x40").to_string(),
                material: "Steel".into(),
                phase: "New Construction".into(),
            },
        );
    }

    // Footings
    for (idx, ftg) in footings.iter().enumerate() {
        let pos = vec2_field(ftg, "at", scale).or_else(|| vec2_field(ftg, "position", scale)).or_else(|| vec2_field(ftg, "point", scale));
        let Some(position) = pos else {
            continue;
        };
        let mut name = elem_name(ftg, "Ftg", idx);
        if model.foundations.contains_key(&name) {
            name = format!("{name}_{}", idx + 1);
        }
        let id = model.alloc_id();
        // BIMCraft serializes footings with `width` and `depth` (plan dimensions) + `height` (thickness)
        let width_m = (f64_field(ftg, "width", 1500.0) * scale).max(0.3);
        let length_raw = ftg
            .get("depth")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or_else(|| f64_field(ftg, "length", 1500.0));
        let thickness_raw = ftg
            .get("height")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or_else(|| f64_field(ftg, "thickness", 500.0));
        model.foundations.insert(
            name.clone(),
            Foundation {
                id,
                name,
                level: resolve_level(ftg, "level"),
                position,
                width_m,
                length_m: (length_raw * scale).max(0.3),
                depth_m: (thickness_raw * scale).max(0.15),
                material: "Concrete".into(),
                phase: "New Construction".into(),
            },
        );
    }

    // Bearing-wall equivalent structural frame synthesis for architectural-only models (e.g. Sample House)
    let mut structural_mode = "explicit_frame";
    if synthesize_bearing_frame && model.columns.is_empty() && !model.walls.is_empty() {
        structural_mode = "bearing_wall_equivalent";
        let mut corners: BTreeMap<(i64, i64), (Vec2, String, f64)> = BTreeMap::new();
        let wall_snapshot: Vec<(Vec2, Vec2, String, f64, f64)> =
            model.walls.values().map(|w| (w.start, w.end, w.level.clone(), w.height_m, w.thickness_m)).collect();

        for &(s, e, ref lvl, h, _) in &wall_snapshot {
            for p in [s, e] {
                let key = ((p.x * 100.0).round() as i64, (p.y * 100.0).round() as i64);
                corners.entry(key).or_insert_with(|| (p, lvl.clone(), h));
            }
        }
        // Create equivalent bearing posts + pad footings at each unique wall junction
        for (i, (_k, (pos, lvl, h))) in corners.into_iter().enumerate() {
            let cid = model.alloc_id();
            let cname = format!("BW_Post_{}", i + 1);
            model.columns.insert(
                cname.clone(),
                StructuralColumn {
                    id: cid,
                    name: cname.clone(),
                    mark: cname,
                    base_level: lvl.clone(),
                    top_level: None,
                    position: pos,
                    width_m: 0.30,
                    depth_m: 0.30,
                    height_m: h,
                    circular: false,
                    material: "Concrete".into(),
                    phase: "New Construction".into(),
                },
            );
            let fid = model.alloc_id();
            let fname = format!("BW_Ftg_{}", i + 1);
            model.foundations.insert(
                fname.clone(),
                Foundation {
                    id: fid,
                    name: fname,
                    level: lvl,
                    position: pos,
                    width_m: 1.2,
                    length_m: 1.2,
                    depth_m: 0.5,
                    material: "Concrete".into(),
                    phase: "New Construction".into(),
                },
            );
        }
        // Create equivalent top-plate tie beams along each wall top
        for (i, (s, e, lvl, h, t)) in wall_snapshot.into_iter().enumerate() {
            let base_z = model.levels.get(&lvl).map_or(0.0, |l| l.elevation_m);
            let top_z = base_z + h;
            let bid = model.alloc_id();
            let bname = format!("BW_TieBeam_{}", i + 1);
            model.beams.insert(
                bname.clone(),
                StructuralBeam {
                    id: bid,
                    name: bname.clone(),
                    mark: bname,
                    level: lvl,
                    start: Vec3::new(s.x, s.y, top_z),
                    end: Vec3::new(e.x, e.y, top_z),
                    width_m: t.max(0.20),
                    depth_m: 0.35,
                    profile: "RC_TieBeam".into(),
                    material: "Concrete".into(),
                    phase: "New Construction".into(),
                },
            );
        }
    }

    let summary = AdapterSummary {
        unit_scale_to_m: scale,
        levels: model.levels.len(),
        walls: model.walls.len(),
        doors: model.doors.len(),
        windows: model.windows.len(),
        floors: model.floors.len(),
        roofs: model.roofs.len(),
        rooms: model.rooms.len(),
        columns: model.columns.len(),
        beams: model.beams.len(),
        footings: model.foundations.len(),
        ducts: model.ducts.len(),
        pipes: model.pipes.len(),
        stairs: model.stairs.len(),
        structural_mode,
    };
    (model, summary)
}

fn map_duct_system(raw: &str) -> MepSystem {
    let s = raw.trim().to_ascii_lowercase();
    if s.contains("return") {
        MepSystem::ReturnAir
    } else if s.contains("exhaust") {
        MepSystem::ExhaustAir
    } else {
        MepSystem::SupplyAir
    }
}

fn map_pipe_system(raw: &str) -> MepSystem {
    let s = raw.trim().to_ascii_lowercase();
    if s.contains("hot") || s.contains("dhw") {
        MepSystem::DomesticHotWater
    } else if s.contains("sanitary") || s.contains("waste") || s.contains("drain") {
        MepSystem::Sanitary
    } else if s.contains("fire") || s.contains("sprinkler") {
        MepSystem::FireProtection
    } else {
        MepSystem::DomesticColdWater
    }
}

fn optional_f64_field(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64).filter(|x| x.is_finite())
}

fn extract_mep_endpoints(v: &Value, scale: f64, base_z: f64) -> Option<(Vec3, Vec3)> {
    if let Some(axis) = v.get("axis").and_then(Value::as_array)
        && axis.len() >= 2
    {
        let p0 = axis[0].as_array()?;
        let p1 = axis[1].as_array()?;
        let (x0, y0, z0) = (p0.first()?.as_f64()?, p0.get(1)?.as_f64()?, p0.get(2)?.as_f64()?);
        let (x1, y1, z1) = (p1.first()?.as_f64()?, p1.get(1)?.as_f64()?, p1.get(2)?.as_f64()?);
        if [x0, y0, z0, x1, y1, z1].iter().all(|c| c.is_finite()) {
            return Some((Vec3::new(x0 * scale, y0 * scale, z0 * scale), Vec3::new(x1 * scale, y1 * scale, z1 * scale)));
        }
    }
    let s = vec2_field(v, "start", scale)?;
    let e = vec2_field(v, "end", scale)?;
    // Fallback offset is in SI meters (2.4 m); apply `scale` only when the host JSON field is present.
    let offset_m = optional_f64_field(v, "offset").map_or(2.4, |x| x * scale);
    let end_offset_m = optional_f64_field(v, "end_offset").map_or(offset_m, |x| x * scale);
    Some((Vec3::new(s.x, s.y, base_z + offset_m), Vec3::new(e.x, e.y, base_z + end_offset_m)))
}

fn positive_flow_param(v: &Value, keys: &[&str]) -> Option<f64> {
    for key in keys {
        if let Some(x) = v.get(*key).and_then(Value::as_f64).filter(|x| x.is_finite() && *x > 0.0) {
            return Some(x);
        }
        if let Some(x) = v.get("params").and_then(|p| p.get(*key)).and_then(Value::as_f64).filter(|x| x.is_finite() && *x > 0.0) {
            return Some(x);
        }
    }
    None
}

/// Populates `model.ducts` and `model.pipes` from BIMCraft `elements` JSON slices.
/// Returns `(ducts_added, pipes_added, ducts_used_default_flow, pipes_used_default_flow)`.
pub fn populate_mep_elements(
    model: &mut BimModel,
    inspect: &Value,
    level_elems: &[Value],
    ducts: &[Value],
    pipes: &[Value],
    default_duct_airflow_lps: f64,
    default_pipe_flow_lps: f64,
) -> (usize, usize, usize, usize) {
    let scale = unit_to_meters(str_field(inspect, "units", "mm"));
    let mut level_guid_to_name: BTreeMap<String, String> = BTreeMap::new();
    let level_elevs: BTreeMap<String, f64> = model.levels.iter().map(|(k, v)| (k.clone(), v.elevation_m)).collect();
    let default_level = level_elevs.keys().next().cloned().unwrap_or_else(|| "Level 1".to_string());
    for lv in level_elems {
        if let (Some(guid), Some(name)) = (lv.get("guid").and_then(Value::as_str), lv.get("name").and_then(Value::as_str)) {
            level_guid_to_name.insert(guid.to_string(), name.to_string());
        }
    }
    let resolve_level = |v: &Value| -> (String, f64) {
        let name = v
            .get("level")
            .and_then(Value::as_str)
            .and_then(|raw| level_guid_to_name.get(raw).cloned().or_else(|| level_elevs.contains_key(raw).then(|| raw.to_string())))
            .unwrap_or_else(|| default_level.clone());
        let z = level_elevs.get(&name).copied().unwrap_or(0.0);
        (name, z)
    };

    let mut ducts_added = 0usize;
    let mut ducts_defaulted = 0usize;
    for (idx, d) in ducts.iter().enumerate() {
        let (lvl, base_z) = resolve_level(d);
        let Some((start, end)) = extract_mep_endpoints(d, scale, base_z) else { continue };
        let base_name = elem_name(d, "Duct", idx);
        let mut name = base_name.clone();
        let mut suffix = 2usize;
        while model.ducts.contains_key(&name) {
            name = format!("{base_name}_{suffix}");
            suffix += 1;
        }
        // Fallback dimensions in SI meters (0.40 m x 0.25 m); scale only host-supplied values.
        let width_m = optional_f64_field(d, "width").map_or(0.40, |w| w * scale).max(0.05);
        let height_m = optional_f64_field(d, "depth").map_or(0.25, |h| h * scale).max(0.05);
        let system = map_duct_system(str_field(d, "system", ""));
        let airflow_lps = match positive_flow_param(d, &["airflow_lps", "flow_lps"]) {
            Some(q) => q,
            None => {
                ducts_defaulted += 1;
                default_duct_airflow_lps
            }
        };
        let id = model.alloc_id();
        model.ducts.insert(
            name.clone(),
            Duct { id, name, level: lvl, system, start, end, width_m, height_m, airflow_lps, phase: "New Construction".into() },
        );
        ducts_added += 1;
    }

    let mut pipes_added = 0usize;
    let mut pipes_defaulted = 0usize;
    for (idx, p) in pipes.iter().enumerate() {
        let (lvl, base_z) = resolve_level(p);
        let Some((start, end)) = extract_mep_endpoints(p, scale, base_z) else { continue };
        let base_name = elem_name(p, "Pipe", idx);
        let mut name = base_name.clone();
        let mut suffix = 2usize;
        while model.pipes.contains_key(&name) {
            name = format!("{base_name}_{suffix}");
            suffix += 1;
        }
        // Fallback diameter in SI meters (0.05 m); align 15 mm minimum floor with mep_network solver.
        let w_m = optional_f64_field(p, "width").map(|w| w * scale);
        let d_m = optional_f64_field(p, "depth").map(|h| h * scale);
        let diameter_m = match (w_m, d_m) {
            (Some(w), Some(h)) => w.max(h),
            (Some(w), None) => w,
            (None, Some(h)) => h,
            (None, None) => 0.05,
        }
        .max(0.015);
        let system = map_pipe_system(str_field(p, "system", ""));
        let flow_lps = match positive_flow_param(p, &["flow_lps", "demand_lps"]) {
            Some(q) => q,
            None => {
                pipes_defaulted += 1;
                default_pipe_flow_lps
            }
        };
        let id = model.alloc_id();
        model.pipes.insert(
            name.clone(),
            Pipe { id, name, level: lvl, system, start, end, diameter_m, flow_lps, phase: "New Construction".into() },
        );
        pipes_added += 1;
    }

    (ducts_added, pipes_added, ducts_defaulted, pipes_defaulted)
}

/// Populates `model.stairs` from BIMCraft `elements` JSON slices for IBC 2024 straight-run stair compliance checks.
/// Returns `(stairs_added, stairs_defaulted)` where `stairs_defaulted` counts stairs that fell back to default width/risers.
pub fn populate_stairs(model: &mut BimModel, inspect: &Value, level_elems: &[Value], stairs: &[Value]) -> (usize, usize) {
    let scale = unit_to_meters(str_field(inspect, "units", "mm"));
    let mut level_guid_to_name: BTreeMap<String, String> = BTreeMap::new();
    let level_elevs: BTreeMap<String, f64> = model.levels.iter().map(|(k, v)| (k.clone(), v.elevation_m)).collect();
    let mut ordered_levels: Vec<(String, f64)> = level_elevs.iter().map(|(k, &v)| (k.clone(), v)).collect();
    ordered_levels.sort_by(|a, b| a.1.total_cmp(&b.1));
    for lv in level_elems {
        if let (Some(guid), Some(name)) = (lv.get("guid").and_then(Value::as_str), lv.get("name").and_then(Value::as_str)) {
            level_guid_to_name.insert(guid.to_string(), name.to_string());
        }
    }
    let default_base = ordered_levels.first().map_or_else(|| "Level 1".to_string(), |(n, _)| n.clone());
    let resolve_level = |v: &Value, key: &str| -> Option<String> {
        let raw = v.get(key).and_then(Value::as_str)?;
        level_guid_to_name.get(raw).cloned().or_else(|| level_elevs.contains_key(raw).then(|| raw.to_string()))
    };

    let mut added = 0usize;
    let mut defaulted = 0usize;
    for (idx, st) in stairs.iter().enumerate() {
        let base_level = resolve_level(st, "level").or_else(|| resolve_level(st, "base_level")).unwrap_or_else(|| default_base.clone());
        let base_z = level_elevs.get(&base_level).copied().unwrap_or(0.0);
        let top_level = resolve_level(st, "top_level")
            .or_else(|| ordered_levels.iter().find(|(_, z)| *z > base_z + 0.1).map(|(n, _)| n.clone()))
            .unwrap_or_else(|| base_level.clone());

        let endpoints = vec2_field(st, "start", scale).zip(vec2_field(st, "end", scale)).or_else(|| {
            let pts = st.get("points").or_else(|| st.get("path")).or_else(|| st.get("run")).and_then(Value::as_array)?;
            if pts.len() < 2 {
                return None;
            }
            let p0 = pts.first()?.as_array()?;
            let p1 = pts.last()?.as_array()?;
            let (x0, y0) = (p0.first()?.as_f64()?, p0.get(1)?.as_f64()?);
            let (x1, y1) = (p1.first()?.as_f64()?, p1.get(1)?.as_f64()?);
            if [x0, y0, x1, y1].iter().all(|v| v.is_finite()) {
                Some((Vec2::new(x0 * scale, y0 * scale), Vec2::new(x1 * scale, y1 * scale)))
            } else {
                None
            }
        });
        let (start, end) = match endpoints {
            Some((s, e)) if s.distance(e) > 0.1 => (s, e),
            _ => continue,
        };
        let base_name = elem_name(st, "Stair", idx);
        let mut name = base_name.clone();
        let mut suffix = 2usize;
        while model.stairs.contains_key(&name) {
            name = format!("{base_name}_{suffix}");
            suffix += 1;
        }
        let raw_width = optional_f64_field(st, "width");
        let raw_risers = st.get("risers").and_then(Value::as_u64).and_then(|r| usize::try_from(r).ok()).filter(|&r| (2..=500).contains(&r));
        if raw_width.is_none() || raw_risers.is_none() {
            defaulted += 1;
        }
        let width_m = raw_width.map_or(1.20, |v| v * scale).max(0.5);
        let risers = raw_risers.unwrap_or(16);
        let id = model.alloc_id();
        model.stairs.insert(
            name.clone(),
            Stair {
                id,
                name,
                base_level,
                top_level,
                start,
                end,
                width_m,
                risers,
                phase: "New Construction".into(),
                topology: StairTopology::Straight,
                stories: 1,
                include_railings: true,
            },
        );
        added += 1;
    }
    (added, defaulted)
}
