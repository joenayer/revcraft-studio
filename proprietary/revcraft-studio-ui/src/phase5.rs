//! Phase 5: Interactive Family Type & Parameter Catalog, Live Editable BIM Schedules / 5D QTO,
//! and RFC-4180 CSV + Pure-Rust PDF 1.4 Sheet Export.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{CategoryId, FeetBox, RvtWriter, TypeSpec};
use serde::{Deserialize, Serialize};

use crate::{
    MAX_DIM_M, MIN_DIM_M, StudioCommand, StudioState, ensure_workset_not_locked_by_other, ft_to_m, is_3d_model_category, m_to_ft,
    parse_supported_category as parse_category, require_studio_role, validate_coord, workset_for_category,
};

pub const MAX_STUDIO_FAMILIES: usize = 256;
pub const MAX_FAMILY_NAME_LEN: usize = 128;
pub const MAX_FAMILY_PARAMS: usize = 16;
pub const MAX_FAMILY_PARAM_KEY_LEN: usize = 48;
pub const MAX_FAMILY_PARAM_VAL_LEN: usize = 128;
pub const MAX_META_MARK_LEN: usize = 64;
pub const MAX_META_LEVEL_LEN: usize = 64;
pub const MAX_META_COMMENTS_LEN: usize = 512;
pub const MAX_UNIT_COST_USD: f64 = 1_000_000.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioFamilyType {
    pub id: u32,
    pub name: String,
    pub category: String,
    pub default_dims_m: [f64; 3],
    pub unit_cost_usd: f64,
    pub cost_unit: String,
    pub fire_rating: String,
    #[serde(default)]
    pub parameters: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioFamilyTypeDto {
    #[serde(flatten)]
    pub family: StudioFamilyType,
    pub instance_count: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StudioElementMetadata {
    pub type_id: Option<u32>,
    pub mark: String,
    pub level_name: String,
    pub comments: String,
    pub unit_cost_override_usd: Option<f64>,
    #[serde(default)]
    pub yaw_rad: Option<f64>,
    #[serde(default)]
    pub host_wall_id: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudioScheduleExtraMeta {
    #[serde(default)]
    pub fire_rating: String,
    #[serde(default)]
    pub material_override: Option<String>,
    #[serde(default)]
    pub name_override: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StudioRoomGeometry {
    pub(crate) area_m2: f64,
    pub(crate) perimeter_m: f64,
    pub(crate) height_m: f64,
    pub(crate) polygon_m: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StudioCurtainWallRecord {
    pub(crate) id: u32,
    pub(crate) mark: String,
    pub(crate) name: String,
    pub(crate) level_id: u32,
    pub(crate) level_name: String,
    pub(crate) start_m: [f64; 2],
    pub(crate) end_m: [f64; 2],
    pub(crate) base_offset_m: f64,
    pub(crate) height_m: f64,
    pub(crate) bay_count: usize,
    pub(crate) transom_count: usize,
    pub(crate) mullion_width_m: f64,
    pub(crate) mullion_depth_m: f64,
    pub(crate) panel_thickness_m: f64,
    pub(crate) mullion_type_name: String,
    pub(crate) panel_type_name: String,
    pub(crate) mullion_ids: Vec<u32>,
    pub(crate) panel_ids: Vec<u32>,
}

/// Persisted Phase 14 parametric multi-story stair & railing record in the Studio catalog.
#[derive(Debug, Clone)]
pub(crate) struct StudioStairRecord {
    pub(crate) id: u32,
    pub(crate) mark: String,
    pub(crate) name: String,
    pub(crate) level_id: u32,
    pub(crate) level_name: String,
    pub(crate) layout: String,
    pub(crate) direction: String,
    pub(crate) origin_m: [f64; 2],
    pub(crate) story_count: usize,
    pub(crate) story_height_m: f64,
    pub(crate) total_rise_m: f64,
    pub(crate) total_risers: usize,
    pub(crate) actual_riser_m: f64,
    pub(crate) tread_depth_m: f64,
    pub(crate) run_width_m: f64,
    pub(crate) landing_depth_m: f64,
    pub(crate) railing_height_m: f64,
    pub(crate) code_compliant: bool,
    pub(crate) code_warnings: Vec<String>,
    pub(crate) stair_element_id: u32,
    pub(crate) run_ids: Vec<u32>,
    pub(crate) landing_ids: Vec<u32>,
    pub(crate) railing_ids: Vec<u32>,
}

/// Persisted Phase 15 multi-story structural framing bay record in the Studio catalog.
#[derive(Debug, Clone)]
pub(crate) struct StudioFramingBayRecord {
    pub(crate) id: u32,
    pub(crate) mark: String,
    pub(crate) name: String,
    pub(crate) level_id: u32,
    pub(crate) level_name: String,
    pub(crate) origin_m: [f64; 2],
    pub(crate) bays_x: usize,
    pub(crate) bays_y: usize,
    pub(crate) bay_spacing_x_m: f64,
    pub(crate) bay_spacing_y_m: f64,
    pub(crate) story_count: usize,
    pub(crate) story_height_m: f64,
    pub(crate) max_span_m: f64,
    pub(crate) span_to_depth_ratio: f64,
    pub(crate) serviceability_ok: bool,
    pub(crate) warnings: Vec<String>,
    pub(crate) column_ids: Vec<u32>,
    pub(crate) beam_ids: Vec<u32>,
    pub(crate) slab_ids: Vec<u32>,
    pub(crate) foundation_ids: Vec<u32>,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioRoofRecord {
    pub(crate) id: u32,
    pub(crate) mark: String,
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) ifc_predefined_type: String,
    pub(crate) geometry_representation: String,
    pub(crate) ridge_axis: String,
    pub(crate) level_id: u32,
    pub(crate) level_name: String,
    pub(crate) roof_element_id: u32,
    pub(crate) origin_m: [f64; 2],
    pub(crate) width_x_m: f64,
    pub(crate) depth_y_m: f64,
    pub(crate) eave_overhang_m: f64,
    pub(crate) thickness_m: f64,
    pub(crate) slope_deg: f64,
    pub(crate) slope_ratio_in_12: f64,
    pub(crate) ridge_height_m: f64,
    pub(crate) ridge_length_m: f64,
    pub(crate) eave_perimeter_m: f64,
    pub(crate) plan_area_m2: f64,
    pub(crate) sloped_surface_area_m2: f64,
    pub(crate) roof_volume_m3: f64,
    pub(crate) drainage_ok: bool,
    pub(crate) warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioMepRunRecord {
    pub(crate) id: u32,
    pub(crate) mark: String,
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) system_name: String,
    pub(crate) ifc_entity: String,
    pub(crate) level_id: u32,
    pub(crate) level_name: String,
    pub(crate) segments: Vec<(u32, f64)>,
    pub(crate) width_m: f64,
    pub(crate) height_m: f64,
    pub(crate) equivalent_diameter_m: f64,
    pub(crate) flow_rate_l_s: f64,
    pub(crate) sizing_ok: bool,
    pub(crate) warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioViewportRecord {
    pub(crate) viewport_id: u32,
    pub(crate) view_id: u32,
    pub(crate) detail_number: String,
    pub(crate) view_name: String,
    pub(crate) title_on_sheet: String,
    pub(crate) kind: String,
    pub(crate) scale: u32,
    pub(crate) level_id: Option<u32>,
    pub(crate) box_mm: [f64; 4],
    pub(crate) crop_active: bool,
    pub(crate) crop_box_m: Option<[f64; 4]>,
    pub(crate) cut_plane_m: Option<f64>,
    pub(crate) view_depth_m: f64,
    pub(crate) show_hidden_lines: bool,
    pub(crate) poche_cut_fill: bool,
    pub(crate) display_style: String,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct StudioDimensionChainRecord {
    pub(crate) id: u32,
    pub(crate) viewport_id: u32,
    pub(crate) element_ids: Vec<u32>,
    pub(crate) axis: String,
    pub(crate) anchor_mode: String,
    pub(crate) offset_mm: f64,
    pub(crate) unit: String,
    pub(crate) eq_mode: bool,
    pub(crate) is_equal: bool,
    pub(crate) stations_m: Vec<f64>,
    pub(crate) ref_cross_m: f64,
    pub(crate) segments_m: Vec<f64>,
    pub(crate) segment_labels: Vec<String>,
    pub(crate) total_span_m: f64,
    pub(crate) label_prefix: String,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct StudioSheetAnnotationRecord {
    pub(crate) id: u32,
    pub(crate) viewport_id: Option<u32>,
    pub(crate) kind: String,
    pub(crate) label: String,
    pub(crate) reference_detail: Option<String>,
    pub(crate) reference_sheet: Option<String>,
    pub(crate) revision_seq: Option<String>,
    pub(crate) target_element_id: Option<u32>,
    pub(crate) target_sheet_id: Option<u32>,
    pub(crate) target_viewport_id: Option<u32>,
    pub(crate) anchor_mm: [f64; 2],
    pub(crate) end_mm: Option<[f64; 2]>,
    pub(crate) box_mm: Option<[f64; 4]>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct StudioSheetElementTagRecord {
    pub(crate) id: u32,
    pub(crate) viewport_id: u32,
    pub(crate) element_id: u32,
    pub(crate) category: String,
    pub(crate) shape: String,
    pub(crate) tag_text: String,
    pub(crate) leader: bool,
    pub(crate) offset_mm: [f64; 2],
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct StudioKeynoteEntryRecord {
    pub(crate) code: String,
    pub(crate) division: String,
    pub(crate) description: String,
    pub(crate) count: usize,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct StudioSheetKeynoteLegendRecord {
    pub(crate) title: String,
    pub(crate) scope: String,
    pub(crate) box_mm: [f64; 4],
    pub(crate) entries: Vec<StudioKeynoteEntryRecord>,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioSheetRecord {
    pub(crate) id: u32,
    pub(crate) sheet_element_id: u32,
    pub(crate) sheet_number: String,
    pub(crate) sheet_name: String,
    pub(crate) paper_size: String,
    pub(crate) width_mm: f64,
    pub(crate) height_mm: f64,
    pub(crate) title_block_name: String,
    pub(crate) discipline: String,
    pub(crate) workset: String,
    pub(crate) revision: String,
    pub(crate) drawn_by: String,
    pub(crate) viewports: Vec<StudioViewportRecord>,
    pub(crate) dimension_chains: Vec<StudioDimensionChainRecord>,
    pub(crate) annotations: Vec<StudioSheetAnnotationRecord>,
    pub(crate) element_tags: Vec<StudioSheetElementTagRecord>,
    pub(crate) keynote_legend: Option<StudioSheetKeynoteLegendRecord>,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioRebarCageItemRecord {
    pub(crate) bar_mark: String,
    pub(crate) rebar_id: u32,
    pub(crate) bar_type_id: u32,
    pub(crate) role: String,
    pub(crate) bs8666_shape_code: String,
    pub(crate) bar_diameter_mm: f64,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioRebarCageRecord {
    pub(crate) id: u32,
    pub(crate) mark: String,
    pub(crate) host_element_id: u32,
    pub(crate) host_category: String,
    pub(crate) grade: String,
    pub(crate) cover_mm: f64,
    pub(crate) seismic_hooks: bool,
    pub(crate) main_bar_diameter_mm: f64,
    pub(crate) stirrup_diameter_mm: f64,
    pub(crate) stirrup_spacing_mm: f64,
    pub(crate) main_steel_area_mm2: f64,
    pub(crate) reinforcement_ratio_pct: f64,
    pub(crate) compliance_ok: bool,
    pub(crate) warnings: Vec<String>,
    pub(crate) items: Vec<StudioRebarCageItemRecord>,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioToposurfaceRecord {
    pub(crate) id: u32,
    pub(crate) toposurface_id: u32,
    pub(crate) name: String,
    pub(crate) point_count: usize,
    pub(crate) triangle_count: usize,
    pub(crate) min_elevation_m: f64,
    pub(crate) max_elevation_m: f64,
    pub(crate) projected_area_m2: f64,
    pub(crate) surface_area_m2: f64,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioBuildingPadRecord {
    pub(crate) id: u32,
    pub(crate) pad_id: u32,
    pub(crate) name: String,
    pub(crate) toposurface_id: u32,
    pub(crate) level_id: u32,
    pub(crate) elevation_offset_m: f64,
    pub(crate) thickness_m: f64,
    pub(crate) pad_top_z_m: f64,
    pub(crate) pad_underside_z_m: f64,
    pub(crate) area_m2: f64,
    pub(crate) cut_m3: f64,
    pub(crate) fill_m3: f64,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioScheduleTask4DRecord {
    pub(crate) id: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioCostRateRecord {
    pub(crate) id: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioEnergySpaceRecord {
    pub(crate) id: u32,
    pub(crate) visible_transmittances: Vec<f64>,
    pub(crate) interior_reflectance: f64,
    pub(crate) sky_angle_deg: f64,
    pub(crate) maintenance_factor: f64,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioHvacZoneRecord {
    pub(crate) id: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioPointCloudRecord {
    pub(crate) id: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioFabricationSpoolRecord {
    pub(crate) id: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioCoordinationViewRecord {
    pub(crate) id: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioDesignOptionSetRecord {
    pub(crate) id: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioDesignOptionRecord {
    pub(crate) id: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct StudioRevisionRecord {
    pub(crate) id: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioModelGroup {
    pub id: u32,
    pub name: String,
    pub member_ids: Vec<u32>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct StudioCatalog {
    pub(crate) families: BTreeMap<u32, StudioFamilyType>,
    pub(crate) element_meta: BTreeMap<u32, StudioElementMetadata>,
    pub(crate) schedule_extra_meta: BTreeMap<u32, StudioScheduleExtraMeta>,
    pub(crate) csg_void_meshes: BTreeMap<u32, crate::phase125::StudioCsgVoidMeshRecord>,
    pub(crate) geometry_joins: BTreeMap<(u32, u32), crate::phase126::GeometryJoinRecord>,
    pub(crate) wall_attachments: BTreeMap<(u32, String), crate::phase126::WallAttachmentRecord>,
    pub(crate) compound_assemblies: BTreeMap<u32, crate::phase127::CompoundAssemblyRecord>,
    pub(crate) element_compound_assignments: BTreeMap<u32, u32>,
    pub(crate) next_compound_assembly_id: u32,
    pub(crate) room_geometry: BTreeMap<u32, StudioRoomGeometry>,
    pub(crate) curtain_walls: BTreeMap<u32, StudioCurtainWallRecord>,
    pub(crate) stairs: BTreeMap<u32, StudioStairRecord>,
    pub(crate) framing_bays: BTreeMap<u32, StudioFramingBayRecord>,
    pub(crate) roofs: BTreeMap<u32, StudioRoofRecord>,
    pub(crate) mep_runs: BTreeMap<u32, StudioMepRunRecord>,
    pub(crate) sheets: BTreeMap<u32, StudioSheetRecord>,
    pub(crate) rebar_cages: BTreeMap<u32, StudioRebarCageRecord>,
    pub(crate) toposurfaces: BTreeMap<u32, StudioToposurfaceRecord>,
    pub(crate) building_pads: BTreeMap<u32, StudioBuildingPadRecord>,
    pub(crate) schedule_tasks_4d: BTreeMap<u32, StudioScheduleTask4DRecord>,
    pub(crate) cost_rates: BTreeMap<u32, StudioCostRateRecord>,
    pub(crate) energy_spaces: BTreeMap<u32, StudioEnergySpaceRecord>,
    pub(crate) hvac_zones: BTreeMap<u32, StudioHvacZoneRecord>,
    pub(crate) point_clouds: BTreeMap<u32, StudioPointCloudRecord>,
    pub(crate) fabrication_spools: BTreeMap<u32, StudioFabricationSpoolRecord>,
    pub(crate) coordination_views: BTreeMap<u32, StudioCoordinationViewRecord>,
    pub(crate) design_option_sets: BTreeMap<u32, StudioDesignOptionSetRecord>,
    pub(crate) design_options: BTreeMap<u32, StudioDesignOptionRecord>,
    pub(crate) revisions: BTreeMap<u32, StudioRevisionRecord>,
    pub(crate) scope_boxes: BTreeMap<u32, crate::phase30::ScopeBoxSpec>,
    pub(crate) shared_parameter_defs: BTreeMap<u32, crate::phase30::SharedParameterDef>,
    pub(crate) shared_parameter_values: BTreeMap<(u32, u32), String>,
    pub(crate) project_info: crate::phase30::ProjectInfoSpec,
    pub(crate) linked_models: BTreeMap<u32, crate::phase30::LinkedModelSpec>,
    pub(crate) phase_filters: BTreeMap<u32, crate::phase31::PhaseFilterSpec>,
    pub(crate) element_phases: BTreeMap<u32, crate::phase31::ElementPhaseAssignment>,
    pub(crate) materials: BTreeMap<u32, crate::phase31::MaterialSpec>,
    pub(crate) fill_patterns: BTreeMap<u32, crate::phase31::FillPatternSpec>,
    pub(crate) element_materials: BTreeMap<u32, u32>,
    pub(crate) warning_resolutions: BTreeMap<String, crate::phase31::WarningResolutionSpec>,
    pub(crate) pinned_elements: std::collections::BTreeSet<u32>,
    pub(crate) hidden_elements: std::collections::BTreeSet<u32>,
    pub(crate) selection_sets: BTreeMap<String, Vec<u32>>,
    pub(crate) graphic_overrides: BTreeMap<u32, crate::phase64::ElementGraphicOverride>,
    pub(crate) view_graphic_filters: BTreeMap<String, crate::phase64::StudioViewGraphicFilter>,
    pub(crate) element_tags: BTreeMap<u32, crate::phase65::StudioElementTag>,
    pub(crate) spot_annotations: BTreeMap<u32, crate::phase66::StudioSpotAnnotation>,
    pub(crate) revision_clouds: BTreeMap<u32, crate::phase66::StudioRevisionCloud>,
    pub(crate) callout_views: BTreeMap<u32, crate::phase66::StudioCalloutView>,
    pub(crate) reference_planes: BTreeMap<u32, crate::phase67::StudioReferencePlane>,
    pub(crate) text_notes: BTreeMap<u32, crate::phase67::StudioTextNote>,
    pub(crate) matchlines: BTreeMap<u32, crate::phase67::StudioMatchline>,
    pub(crate) filled_regions: BTreeMap<u32, crate::phase68::StudioFilledRegion>,
    pub(crate) detail_lines: BTreeMap<u32, crate::phase68::StudioDetailLine>,
    pub(crate) keynotes: BTreeMap<u32, crate::phase68::StudioKeynote>,
    pub(crate) room_separations: BTreeMap<u32, crate::phase69::StudioRoomSeparation>,
    pub(crate) area_boundaries: BTreeMap<u32, crate::phase69::StudioAreaBoundary>,
    pub(crate) color_schemes: BTreeMap<u32, crate::phase69::StudioColorScheme>,
    pub(crate) shaft_openings: BTreeMap<u32, crate::phase70::StudioShaftOpening>,
    pub(crate) wall_openings: BTreeMap<u32, crate::phase70::StudioWallOpening>,
    pub(crate) floor_openings: BTreeMap<u32, crate::phase70::StudioFloorOpening>,
    pub(crate) curtain_grids: Vec<crate::phase71::CurtainGridRecord>,
    pub(crate) curtain_mullions: Vec<crate::phase71::CurtainMullionRecord>,
    pub(crate) wall_sweeps: Vec<crate::phase71::WallSweepRecord>,
    pub(crate) circulation_stairs: Vec<crate::phase72::StairRecord>,
    pub(crate) circulation_ramps: Vec<crate::phase72::RampRecord>,
    pub(crate) circulation_railings: Vec<crate::phase72::RailingRecord>,
    pub(crate) envelope_ceilings: Vec<crate::phase73::CeilingRecord>,
    pub(crate) envelope_soffits: Vec<crate::phase73::SoffitRecord>,
    pub(crate) envelope_skylights: Vec<crate::phase73::SkylightRecord>,
    pub(crate) foundation_footings: Vec<crate::phase74::FootingRecord>,
    pub(crate) foundation_piles: Vec<crate::phase74::PileRecord>,
    pub(crate) foundation_retaining_walls: Vec<crate::phase74::RetainingWallRecord>,
    pub(crate) structure_beams: Vec<crate::phase75::BeamRecord>,
    pub(crate) structure_bracing: Vec<crate::phase75::BracingRecord>,
    pub(crate) structure_trusses: Vec<crate::phase75::TrussRecord>,
    pub(crate) structure_rebar: Vec<crate::phase76::RebarSetItem>,
    pub(crate) structure_connections: Vec<crate::phase76::SteelConnectionItem>,
    pub(crate) structure_tendons: Vec<crate::phase76::PtTendonItem>,
    pub(crate) mep_ducts: Vec<crate::phase77::MepDuctRun>,
    pub(crate) mep_air_terminals: Vec<crate::phase77::MepAirTerminal>,
    pub(crate) mep_equipment: Vec<crate::phase77::MepMechanicalEquipment>,
    pub(crate) mep_pipes: Vec<crate::phase78::MepPipeRun>,
    pub(crate) mep_plumbing_fixtures: Vec<crate::phase78::MepPlumbingFixture>,
    pub(crate) mep_fire_sprinklers: Vec<crate::phase78::MepFireSprinkler>,
    pub(crate) mep_panels: Vec<crate::phase79::MepPanelboard>,
    pub(crate) mep_lighting_circuits: Vec<crate::phase79::MepLightingCircuit>,
    pub(crate) mep_conduits: Vec<crate::phase79::MepConduitRun>,
    pub(crate) mep_supports: Vec<crate::phase80::MepSupport>,
    pub(crate) mep_insulation: Vec<crate::phase80::MepInsulation>,
    pub(crate) mep_bms_controls: Vec<crate::phase80::MepBmsControl>,
    pub(crate) site_gradings: Vec<crate::phase81::SiteGrading>,
    pub(crate) site_stormwater: Vec<crate::phase81::SiteStormwater>,
    pub(crate) site_parking: Vec<crate::phase81::SiteParkingAda>,
    pub(crate) tower_cranes: Vec<crate::phase82::TowerCrane>,
    pub(crate) shoring_formwork: Vec<crate::phase82::ShoringFormwork>,
    pub(crate) site_logistics: Vec<crate::phase82::SiteLogisticsZone>,
    pub(crate) commissioning_tests: Vec<crate::phase83::CommissioningTest>,
    pub(crate) cobie_handover_records: Vec<crate::phase83::CobieHandoverRecord>,
    pub(crate) preventive_maintenance_plans: Vec<crate::phase83::PreventiveMaintenancePlan>,
    pub(crate) embodied_carbon_assessments: Vec<crate::phase84::EmbodiedCarbonAssessment>,
    pub(crate) energy_benchmarks: Vec<crate::phase84::EnergyBenchmark>,
    pub(crate) water_circularity_records: Vec<crate::phase84::WaterCircularityRecord>,
    pub(crate) acoustic_assessments: Vec<crate::phase85::AcousticAssessmentRecord>,
    pub(crate) smoke_compartments: Vec<crate::phase85::SmokeCompartmentRecord>,
    pub(crate) egress_simulations: Vec<crate::phase85::EgressSimulationRecord>,
    pub(crate) seismic_analyses: Vec<crate::phase86::SeismicAnalysisRecord>,
    pub(crate) wind_loads: Vec<crate::phase86::WindLoadRecord>,
    pub(crate) foundation_designs: Vec<crate::phase86::FoundationDesignRecord>,
    pub(crate) medical_gas_systems: Vec<crate::phase87::MedicalGasRecord>,
    pub(crate) cleanroom_systems: Vec<crate::phase87::CleanroomRecord>,
    pub(crate) fume_hood_systems: Vec<crate::phase87::FumeHoodRecord>,
    pub(crate) data_center_cooling_systems: Vec<crate::phase88::DataCenterCoolingRecord>,
    pub(crate) compressed_air_systems: Vec<crate::phase88::CompressedAirRecord>,
    pub(crate) ups_generator_systems: Vec<crate::phase88::UpsGeneratorRecord>,
    pub(crate) airport_terminals: Vec<crate::phase89::AirportTerminalRecord>,
    pub(crate) tunnel_ventilations: Vec<crate::phase89::TunnelVentilationRecord>,
    pub(crate) pedestrian_bridges: Vec<crate::phase89::PedestrianBridgeRecord>,
    pub(crate) stadium_sightlines: Vec<crate::phase90::StadiumSightlineRecord>,
    pub(crate) arena_roofs: Vec<crate::phase90::ArenaRoofRecord>,
    pub(crate) venue_broadcast_acoustics: Vec<crate::phase90::VenueBroadcastAcousticsRecord>,
    pub(crate) water_clarifiers: Vec<crate::phase91::WaterClarifierRecord>,
    pub(crate) wastewater_bioreactors: Vec<crate::phase91::WastewaterBioreactorRecord>,
    pub(crate) desalination_ro_trains: Vec<crate::phase91::DesalinationRoRecord>,
    pub(crate) solar_pv_arrays: Vec<crate::phase92::SolarPvArrayRecord>,
    pub(crate) bess_storage_systems: Vec<crate::phase92::BessStorageRecord>,
    pub(crate) substation_transformers: Vec<crate::phase92::SubstationTransformerRecord>,
    pub(crate) breakwater_revetments: Vec<crate::phase93::BreakwaterRevetmentRecord>,
    pub(crate) quay_wall_berths: Vec<crate::phase93::QuayWallBerthRecord>,
    pub(crate) drydock_graving_pumps: Vec<crate::phase93::DrydockGravingPumpRecord>,
    pub(crate) highway_alignments: Vec<crate::phase94::HighwayAlignmentRecord>,
    pub(crate) bridge_girder_decks: Vec<crate::phase94::BridgeGirderDeckRecord>,
    pub(crate) pavement_subgrades: Vec<crate::phase94::PavementSubgradeRecord>,
    pub(crate) gravity_dams: Vec<crate::phase95::GravityDamRecord>,
    pub(crate) tunnel_boring_linings: Vec<crate::phase95::TunnelBoringLiningRecord>,
    pub(crate) hydro_penstocks: Vec<crate::phase95::HydroPenstockTurbineRecord>,
    pub(crate) offshore_monopiles: Vec<crate::phase96::OffshoreMonopileRecord>,
    pub(crate) subsea_pipelines: Vec<crate::phase96::SubseaPipelineRecord>,
    pub(crate) geothermal_plants: Vec<crate::phase96::GeothermalPlantRecord>,
    pub(crate) tailings_embankments: Vec<crate::phase97::TailingsEmbankmentRecord>,
    pub(crate) mine_ventilations: Vec<crate::phase97::MineVentilationRecord>,
    pub(crate) ore_comminutions: Vec<crate::phase97::OreComminutionRecord>,
    pub(crate) cryogenic_tanks: Vec<crate::phase98::CryogenicTankRecord>,
    pub(crate) pressure_vessels: Vec<crate::phase98::PressureVesselRecord>,
    pub(crate) flare_stacks: Vec<crate::phase98::FlareStackRecord>,
    pub(crate) nuclear_containments: Vec<crate::phase99::NuclearContainmentRecord>,
    pub(crate) spent_fuel_pools: Vec<crate::phase99::SpentFuelPoolRecord>,
    pub(crate) radiation_shields: Vec<crate::phase99::RadiationShieldRecord>,
    pub(crate) launch_pads: Vec<crate::phase100::LaunchPadRecord>,
    pub(crate) wind_tunnels: Vec<crate::phase100::WindTunnelRecord>,
    pub(crate) tvac_chambers: Vec<crate::phase100::TvacChamberRecord>,
    pub(crate) upw_loops: Vec<crate::phase101::UpwLoopRecord>,
    pub(crate) lithography_pedestals: Vec<crate::phase101::LithographyPedestalRecord>,
    pub(crate) fab_exhaust_scrubbers: Vec<crate::phase101::FabExhaustScrubberRecord>,
    pub(crate) bioreactor_vessels: Vec<crate::phase102::BioreactorVesselRecord>,
    pub(crate) wfi_still_loops: Vec<crate::phase102::WfiStillLoopRecord>,
    pub(crate) sterile_isolators: Vec<crate::phase102::SterileIsolatorRecord>,
    pub(crate) ammonia_plants: Vec<crate::phase103::AmmoniaRefrigerationPlantRecord>,
    pub(crate) blast_freezers: Vec<crate::phase103::BlastFreezerEnvelopeRecord>,
    pub(crate) cip_skids: Vec<crate::phase103::CipSanitarySkidRecord>,
    pub(crate) dry_rooms: Vec<crate::phase104::GigafactoryDryRoomRecord>,
    pub(crate) coating_lines: Vec<crate::phase104::ElectrodeCoatingLineRecord>,
    pub(crate) formation_racks: Vec<crate::phase104::FormationAgingRackRecord>,
    pub(crate) electrolyzer_bays: Vec<crate::phase105::HydrogenElectrolyzerBayRecord>,
    pub(crate) compression_storage: Vec<crate::phase105::HydrogenCompressionStorageRecord>,
    pub(crate) dispenser_pipelines: Vec<crate::phase105::HydrogenDispenserPipelineRecord>,
    pub(crate) capture_units: Vec<crate::phase106::CarbonCaptureUnitRecord>,
    pub(crate) co2_pipelines: Vec<crate::phase106::Co2PipelineTrunkRecord>,
    pub(crate) injection_wells: Vec<crate::phase106::Co2InjectionWellRecord>,
    pub(crate) district_plants: Vec<crate::phase107::DistrictEnergyPlantRecord>,
    pub(crate) tes_tanks: Vec<crate::phase107::ThermalEnergyStorageRecord>,
    pub(crate) district_piping_runs: Vec<crate::phase107::DistrictPipingRunRecord>,
    pub(crate) vertical_farm_grow_racks: Vec<crate::phase108::VerticalFarmGrowRackRecord>,
    pub(crate) greenhouse_envelopes: Vec<crate::phase108::GreenhouseEnvelopeHvacRecord>,
    pub(crate) hydroponic_fertigation_loops: Vec<crate::phase108::HydroponicFertigationLoopRecord>,
    pub(crate) next_vertical_farm_grow_rack_id: u32,
    pub(crate) next_greenhouse_envelope_id: u32,
    pub(crate) next_hydroponic_fertigation_loop_id: u32,
    pub(crate) natatorium_dehumidifiers: Vec<crate::phase109::NatatoriumDehumidificationRecord>,
    pub(crate) pool_filtration_loops: Vec<crate::phase109::PoolFiltrationLoopRecord>,
    pub(crate) pool_thermal_chemical: Vec<crate::phase109::PoolThermalChemicalRecord>,
    pub(crate) ice_rink_slab_piping: Vec<crate::phase110::IceRinkSlabPipingRecord>,
    pub(crate) ice_arena_dehumidifiers: Vec<crate::phase110::IceArenaDehumidificationRecord>,
    pub(crate) rink_subfloor_heat_recovery: Vec<crate::phase110::RinkSubfloorHeatRecoveryRecord>,
    pub(crate) kitchen_exhaust_hoods: Vec<crate::phase111::KitchenExhaustHoodRecord>,
    pub(crate) grease_interceptors: Vec<crate::phase111::GreaseInterceptorRecord>,
    pub(crate) kitchen_fire_suppression: Vec<crate::phase111::KitchenFireSuppressionRecord>,
    pub(crate) elevator_banks: Vec<crate::phase112::ElevatorBankRecord>,
    pub(crate) escalator_walkways: Vec<crate::phase112::EscalatorWalkwayRecord>,
    pub(crate) fire_service_hoistways: Vec<crate::phase112::FireServiceHoistwayRecord>,
    pub(crate) parking_ventilations: Vec<crate::phase113::ParkingVentilationRecord>,
    pub(crate) ev_charging_systems: Vec<crate::phase113::EvChargingSystemRecord>,
    pub(crate) ev_fire_protections: Vec<crate::phase113::EvFireProtectionRecord>,
    pub(crate) steam_boiler_plants: Vec<crate::phase114::SteamBoilerPlantRecord>,
    pub(crate) condensate_returns: Vec<crate::phase114::CondensateReturnRecord>,
    pub(crate) steam_piping_traps: Vec<crate::phase114::SteamPipingTrapsRecord>,
    pub(crate) chilled_water_plants: Vec<crate::phase115::ChilledWaterPlantRecord>,
    pub(crate) cooling_towers: Vec<crate::phase115::CoolingTowerRecord>,
    pub(crate) hydronic_distributions: Vec<crate::phase115::HydronicDistributionRecord>,
    pub(crate) ahu_doas_units: Vec<crate::phase116::AhuDoasRecord>,
    pub(crate) vav_duct_systems: Vec<crate::phase116::VavDuctRecord>,
    pub(crate) airside_economizers: Vec<crate::phase116::AirsideEconomizerRecord>,
    pub(crate) vrf_heat_recovery_systems: Vec<crate::phase117::VrfSystemRecord>,
    pub(crate) gshp_borefields: Vec<crate::phase117::GshpBorefieldRecord>,
    pub(crate) radiant_chilled_beams: Vec<crate::phase117::RadiantBeamRecord>,
    pub(crate) next_spot_id: u32,
    pub(crate) next_revision_id: u32,
    pub(crate) next_callout_id: u32,
    pub(crate) next_reference_plane_id: u32,
    pub(crate) next_text_note_id: u32,
    pub(crate) next_matchline_id: u32,
    pub(crate) next_filled_region_id: u32,
    pub(crate) next_detail_line_id: u32,
    pub(crate) next_keynote_id: u32,
    pub(crate) next_room_separation_id: u32,
    pub(crate) next_area_boundary_id: u32,
    pub(crate) next_color_scheme_id: u32,
    pub(crate) next_shaft_opening_id: u32,
    pub(crate) next_wall_opening_id: u32,
    pub(crate) next_floor_opening_id: u32,
    pub(crate) next_curtain_grid_id: u32,
    pub(crate) next_curtain_mullion_id: u32,
    pub(crate) next_wall_sweep_id: u32,
    pub(crate) next_circulation_stair_id: u32,
    pub(crate) next_circulation_ramp_id: u32,
    pub(crate) next_circulation_railing_id: u32,
    pub(crate) next_envelope_ceiling_id: u32,
    pub(crate) next_envelope_soffit_id: u32,
    pub(crate) next_envelope_skylight_id: u32,
    pub(crate) model_groups: BTreeMap<u32, StudioModelGroup>,
    pub(crate) next_group_id: u32,
    pub(crate) next_family_id: u32,
    pub(crate) parametric_families: BTreeMap<u32, crate::phase123::ParametricFamilyRecord>,
    pub(crate) parametric_family_instances: BTreeMap<u32, (u32, String)>,
    pub(crate) next_parametric_family_id: u32,
}

impl StudioCatalog {
    pub(crate) fn group_for_element(&self, element_id: u32) -> (Option<u32>, Option<String>) {
        for g in self.model_groups.values() {
            if g.member_ids.contains(&element_id) {
                return (Some(g.id), Some(g.name.clone()));
            }
        }
        (None, None)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateFamilyTypeRequest {
    pub name: String,
    pub category: String,
    pub default_dims_m: [f64; 3],
    pub unit_cost_usd: f64,
    #[serde(default)]
    pub fire_rating: String,
    #[serde(default)]
    pub parameters: BTreeMap<String, String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UpdateFamilyTypeRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub default_dims_m: Option<[f64; 3]>,
    #[serde(default)]
    pub unit_cost_usd: Option<f64>,
    #[serde(default)]
    pub fire_rating: Option<String>,
    #[serde(default)]
    pub parameters: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub apply_to_instances: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UpdateElementMetaRequest {
    #[serde(default)]
    pub type_id: Option<u32>,
    #[serde(default)]
    pub mark: Option<String>,
    #[serde(default)]
    pub level_name: Option<String>,
    #[serde(default)]
    pub comments: Option<String>,
    #[serde(default)]
    pub unit_cost_override_usd: Option<Option<f64>>,
    #[serde(default)]
    pub apply_type_dims: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioScheduleRow {
    pub element_id: u32,
    pub mark: String,
    pub category: String,
    pub workset: String,
    pub type_id: Option<u32>,
    pub type_name: String,
    pub level_name: String,
    pub length_m: f64,
    pub width_m: f64,
    pub height_m: f64,
    pub area_m2: f64,
    pub volume_m3: f64,
    pub quantity: f64,
    pub unit: String,
    pub unit_cost_usd: f64,
    pub total_cost_usd: f64,
    pub comments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleCategorySubtotal {
    pub category: String,
    pub count: usize,
    pub total_area_m2: f64,
    pub total_volume_m3: f64,
    pub total_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioScheduleResponse {
    pub project_name: String,
    pub total_elements: usize,
    pub total_area_m2: f64,
    pub total_volume_m3: f64,
    pub grand_total_cost_usd: f64,
    pub rows: Vec<StudioScheduleRow>,
    pub category_subtotals: Vec<ScheduleCategorySubtotal>,
}

pub(crate) fn canonical_category_name(cat: CategoryId) -> &'static str {
    match cat {
        CategoryId::Wall => "Wall",
        CategoryId::Floor => "Floor",
        CategoryId::Roof => "Roof",
        CategoryId::Door => "Door",
        CategoryId::Window => "Window",
        CategoryId::Column | CategoryId::StructuralColumn => "Column",
        CategoryId::Beam => "Beam",
        CategoryId::Pipe => "Pipe",
        CategoryId::Duct => "Duct",
        CategoryId::Stair => "Stair",
        CategoryId::StairRun => "StairRun",
        CategoryId::StairLanding => "StairLanding",
        CategoryId::Railing => "Railing",
        CategoryId::StructuralFoundation => "Foundation",
        CategoryId::CurtainWallMullion => "CurtainWallMullion",
        CategoryId::CurtainPanel => "CurtainPanel",
        CategoryId::Room => "Room",
        _ => "Element",
    }
}

pub(crate) fn default_type_id_for_category(cat: CategoryId) -> u32 {
    match cat {
        CategoryId::Wall => 101,
        CategoryId::Floor | CategoryId::StructuralFoundation => 201,
        CategoryId::Column | CategoryId::StructuralColumn => 301,
        CategoryId::Beam => 302,
        CategoryId::Door => 401,
        CategoryId::Window => 402,
        CategoryId::Pipe => 501,
        CategoryId::Duct => 502,
        CategoryId::Roof => 601,
        _ => 101,
    }
}

pub(crate) fn cost_unit_for_category(cat: CategoryId) -> &'static str {
    match cat {
        CategoryId::Wall
        | CategoryId::Floor
        | CategoryId::Roof
        | CategoryId::StructuralFoundation
        | CategoryId::CurtainPanel
        | CategoryId::StairLanding => "m2",
        CategoryId::Column
        | CategoryId::StructuralColumn
        | CategoryId::Beam
        | CategoryId::Pipe
        | CategoryId::Duct
        | CategoryId::CurtainWallMullion
        | CategoryId::Railing => "m",
        CategoryId::Door | CategoryId::Window | CategoryId::Stair | CategoryId::StairRun => "ea",
        _ => "m3",
    }
}

pub(crate) fn compute_element_quantity(cat: CategoryId, dx: f64, dy: f64, dz: f64) -> (f64, &'static str, f64, f64) {
    let footprint_area = (dx * dy).max(0.0);
    let wall_face_area = (dx.max(dy) * dz).max(0.0);
    let area_m2 = match cat {
        CategoryId::Wall | CategoryId::Door | CategoryId::Window | CategoryId::CurtainPanel => wall_face_area,
        _ => footprint_area,
    };
    let volume_m3 = (dx * dy * dz).max(0.0);
    let unit = cost_unit_for_category(cat);
    let quantity = match unit {
        "m2" => area_m2,
        "m" => match cat {
            CategoryId::Column | CategoryId::StructuralColumn => dz,
            _ => dx.max(dy).max(dz),
        },
        "ea" => 1.0,
        _ => volume_m3,
    };
    (quantity, unit, area_m2, volume_m3)
}

pub(crate) fn default_level_for_z(z_m: f64) -> String {
    if z_m < 2.8 {
        "Level 1".to_string()
    } else if z_m < 6.0 {
        "Level 2".to_string()
    } else {
        "Roof".to_string()
    }
}

pub(crate) fn default_mark_for_element(cat: CategoryId, id: u32) -> String {
    let prefix = match cat {
        CategoryId::Wall => "W",
        CategoryId::Floor | CategoryId::StructuralFoundation => "FL",
        CategoryId::Roof => "RF",
        CategoryId::Door => "D",
        CategoryId::Window => "WN",
        CategoryId::Column | CategoryId::StructuralColumn => "C",
        CategoryId::Beam => "B",
        CategoryId::Pipe => "P",
        CategoryId::Duct => "DT",
        CategoryId::CurtainWallMullion => "CM",
        CategoryId::CurtainPanel => "CP",
        CategoryId::Stair => "ST",
        CategoryId::StairRun => "SR",
        CategoryId::StairLanding => "SL",
        CategoryId::Railing => "RL",
        _ => "EL",
    };
    format!("{prefix}-{id}")
}

pub(crate) fn seed_default_catalog(writer: &mut RvtWriter) -> StudioCatalog {
    let mut catalog = StudioCatalog {
        families: BTreeMap::new(),
        element_meta: BTreeMap::new(),
        schedule_extra_meta: BTreeMap::new(),
        csg_void_meshes: BTreeMap::new(),
        geometry_joins: BTreeMap::new(),
        wall_attachments: BTreeMap::new(),
        compound_assemblies: BTreeMap::new(),
        element_compound_assignments: BTreeMap::new(),
        next_compound_assembly_id: 1,
        room_geometry: BTreeMap::new(),
        curtain_walls: BTreeMap::new(),
        stairs: BTreeMap::new(),
        framing_bays: BTreeMap::new(),
        roofs: BTreeMap::new(),
        mep_runs: BTreeMap::new(),
        sheets: BTreeMap::new(),
        rebar_cages: BTreeMap::new(),
        toposurfaces: BTreeMap::new(),
        building_pads: BTreeMap::new(),
        schedule_tasks_4d: BTreeMap::new(),
        cost_rates: BTreeMap::new(),
        energy_spaces: BTreeMap::new(),
        hvac_zones: BTreeMap::new(),
        point_clouds: BTreeMap::new(),
        fabrication_spools: BTreeMap::new(),
        coordination_views: BTreeMap::new(),
        design_option_sets: BTreeMap::new(),
        design_options: BTreeMap::new(),
        revisions: BTreeMap::new(),
        scope_boxes: BTreeMap::new(),
        shared_parameter_defs: BTreeMap::new(),
        shared_parameter_values: BTreeMap::new(),
        project_info: crate::phase30::ProjectInfoSpec::default(),
        linked_models: BTreeMap::new(),
        phase_filters: BTreeMap::new(),
        element_phases: BTreeMap::new(),
        materials: BTreeMap::new(),
        fill_patterns: BTreeMap::new(),
        element_materials: BTreeMap::new(),
        warning_resolutions: BTreeMap::new(),
        pinned_elements: std::collections::BTreeSet::new(),
        hidden_elements: std::collections::BTreeSet::new(),
        selection_sets: BTreeMap::new(),
        graphic_overrides: BTreeMap::new(),
        view_graphic_filters: BTreeMap::new(),
        element_tags: BTreeMap::new(),
        spot_annotations: BTreeMap::new(),
        revision_clouds: BTreeMap::new(),
        callout_views: BTreeMap::new(),
        reference_planes: BTreeMap::new(),
        text_notes: BTreeMap::new(),
        matchlines: BTreeMap::new(),
        filled_regions: BTreeMap::new(),
        detail_lines: BTreeMap::new(),
        keynotes: BTreeMap::new(),
        room_separations: BTreeMap::new(),
        area_boundaries: BTreeMap::new(),
        color_schemes: BTreeMap::new(),
        shaft_openings: BTreeMap::new(),
        wall_openings: BTreeMap::new(),
        floor_openings: BTreeMap::new(),
        curtain_grids: Vec::new(),
        curtain_mullions: Vec::new(),
        wall_sweeps: Vec::new(),
        circulation_stairs: Vec::new(),
        circulation_ramps: Vec::new(),
        circulation_railings: Vec::new(),
        envelope_ceilings: Vec::new(),
        envelope_soffits: Vec::new(),
        envelope_skylights: Vec::new(),
        foundation_footings: Vec::new(),
        foundation_piles: Vec::new(),
        foundation_retaining_walls: Vec::new(),
        structure_beams: Vec::new(),
        structure_bracing: Vec::new(),
        structure_trusses: Vec::new(),
        structure_rebar: Vec::new(),
        structure_connections: Vec::new(),
        structure_tendons: Vec::new(),
        mep_ducts: Vec::new(),
        mep_air_terminals: Vec::new(),
        mep_equipment: Vec::new(),
        mep_pipes: Vec::new(),
        mep_plumbing_fixtures: Vec::new(),
        mep_fire_sprinklers: Vec::new(),
        mep_panels: Vec::new(),
        mep_lighting_circuits: Vec::new(),
        mep_conduits: Vec::new(),
        mep_supports: Vec::new(),
        mep_insulation: Vec::new(),
        mep_bms_controls: Vec::new(),
        site_gradings: Vec::new(),
        site_stormwater: Vec::new(),
        site_parking: Vec::new(),
        tower_cranes: Vec::new(),
        shoring_formwork: Vec::new(),
        site_logistics: Vec::new(),
        commissioning_tests: Vec::new(),
        cobie_handover_records: Vec::new(),
        preventive_maintenance_plans: Vec::new(),
        embodied_carbon_assessments: Vec::new(),
        energy_benchmarks: Vec::new(),
        water_circularity_records: Vec::new(),
        acoustic_assessments: Vec::new(),
        smoke_compartments: Vec::new(),
        egress_simulations: Vec::new(),
        seismic_analyses: Vec::new(),
        wind_loads: Vec::new(),
        foundation_designs: Vec::new(),
        medical_gas_systems: Vec::new(),
        cleanroom_systems: Vec::new(),
        fume_hood_systems: Vec::new(),
        data_center_cooling_systems: Vec::new(),
        compressed_air_systems: Vec::new(),
        ups_generator_systems: Vec::new(),
        airport_terminals: Vec::new(),
        tunnel_ventilations: Vec::new(),
        pedestrian_bridges: Vec::new(),
        stadium_sightlines: Vec::new(),
        arena_roofs: Vec::new(),
        venue_broadcast_acoustics: Vec::new(),
        water_clarifiers: Vec::new(),
        wastewater_bioreactors: Vec::new(),
        desalination_ro_trains: Vec::new(),
        solar_pv_arrays: Vec::new(),
        bess_storage_systems: Vec::new(),
        substation_transformers: Vec::new(),
        breakwater_revetments: Vec::new(),
        quay_wall_berths: Vec::new(),
        drydock_graving_pumps: Vec::new(),
        highway_alignments: Vec::new(),
        bridge_girder_decks: Vec::new(),
        pavement_subgrades: Vec::new(),
        gravity_dams: Vec::new(),
        tunnel_boring_linings: Vec::new(),
        hydro_penstocks: Vec::new(),
        offshore_monopiles: Vec::new(),
        subsea_pipelines: Vec::new(),
        geothermal_plants: Vec::new(),
        tailings_embankments: Vec::new(),
        mine_ventilations: Vec::new(),
        ore_comminutions: Vec::new(),
        cryogenic_tanks: Vec::new(),
        pressure_vessels: Vec::new(),
        flare_stacks: Vec::new(),
        nuclear_containments: Vec::new(),
        spent_fuel_pools: Vec::new(),
        radiation_shields: Vec::new(),
        launch_pads: Vec::new(),
        wind_tunnels: Vec::new(),
        tvac_chambers: Vec::new(),
        upw_loops: Vec::new(),
        lithography_pedestals: Vec::new(),
        fab_exhaust_scrubbers: Vec::new(),
        bioreactor_vessels: Vec::new(),
        wfi_still_loops: Vec::new(),
        sterile_isolators: Vec::new(),
        ammonia_plants: Vec::new(),
        blast_freezers: Vec::new(),
        cip_skids: Vec::new(),
        dry_rooms: Vec::new(),
        coating_lines: Vec::new(),
        formation_racks: Vec::new(),
        electrolyzer_bays: Vec::new(),
        compression_storage: Vec::new(),
        dispenser_pipelines: Vec::new(),
        capture_units: Vec::new(),
        co2_pipelines: Vec::new(),
        injection_wells: Vec::new(),
        district_plants: Vec::new(),
        tes_tanks: Vec::new(),
        district_piping_runs: Vec::new(),
        vertical_farm_grow_racks: Vec::new(),
        greenhouse_envelopes: Vec::new(),
        hydroponic_fertigation_loops: Vec::new(),
        next_vertical_farm_grow_rack_id: 1,
        next_greenhouse_envelope_id: 1,
        next_hydroponic_fertigation_loop_id: 1,
        natatorium_dehumidifiers: Vec::new(),
        pool_filtration_loops: Vec::new(),
        pool_thermal_chemical: Vec::new(),
        ice_rink_slab_piping: Vec::new(),
        ice_arena_dehumidifiers: Vec::new(),
        rink_subfloor_heat_recovery: Vec::new(),
        kitchen_exhaust_hoods: Vec::new(),
        grease_interceptors: Vec::new(),
        kitchen_fire_suppression: Vec::new(),
        elevator_banks: Vec::new(),
        escalator_walkways: Vec::new(),
        fire_service_hoistways: Vec::new(),
        parking_ventilations: Vec::new(),
        ev_charging_systems: Vec::new(),
        ev_fire_protections: Vec::new(),
        steam_boiler_plants: Vec::new(),
        condensate_returns: Vec::new(),
        steam_piping_traps: Vec::new(),
        chilled_water_plants: Vec::new(),
        cooling_towers: Vec::new(),
        hydronic_distributions: Vec::new(),
        ahu_doas_units: Vec::new(),
        vav_duct_systems: Vec::new(),
        airside_economizers: Vec::new(),
        vrf_heat_recovery_systems: Vec::new(),
        gshp_borefields: Vec::new(),
        radiant_chilled_beams: Vec::new(),
        next_spot_id: 1,
        next_revision_id: 1,
        next_callout_id: 1,
        next_reference_plane_id: 1,
        next_text_note_id: 1,
        next_matchline_id: 1,
        next_filled_region_id: 1,
        next_detail_line_id: 1,
        next_keynote_id: 1,
        next_room_separation_id: 1,
        next_area_boundary_id: 1,
        next_color_scheme_id: 1,
        next_shaft_opening_id: 1,
        next_wall_opening_id: 1,
        next_floor_opening_id: 1,
        next_curtain_grid_id: 1,
        next_curtain_mullion_id: 1,
        next_wall_sweep_id: 1,
        next_circulation_stair_id: 1,
        next_circulation_ramp_id: 1,
        next_circulation_railing_id: 1,
        next_envelope_ceiling_id: 1,
        next_envelope_soffit_id: 1,
        next_envelope_skylight_id: 1,
        model_groups: BTreeMap::new(),
        next_group_id: 1,
        next_family_id: 700,
        parametric_families: BTreeMap::new(),
        parametric_family_instances: BTreeMap::new(),
        next_parametric_family_id: 1,
    };
    type SeedFamilyRow<'a> = (u32, &'a str, CategoryId, [f64; 3], f64, &'a str, &'a [(&'a str, &'a str)]);
    let defaults: Vec<SeedFamilyRow<'_>> = vec![
        (
            101,
            "Basic Wall - Exterior 300mm Brick",
            CategoryId::Wall,
            [6.0, 0.30, 3.2],
            215.0,
            "2-HR",
            &[("Assembly", "B2010"), ("Material", "Brick/Stud")],
        ),
        (
            102,
            "Basic Wall - Interior 150mm Partition",
            CategoryId::Wall,
            [4.0, 0.15, 3.2],
            118.0,
            "1-HR",
            &[("Assembly", "C1010"), ("Material", "Gypsum/Stud")],
        ),
        (
            201,
            "Concrete Slab - 250mm CIP",
            CategoryId::Floor,
            [10.0, 8.0, 0.25],
            165.0,
            "2-HR",
            &[("Assembly", "B1010"), ("Concrete", "35 MPa")],
        ),
        (
            301,
            "W-Wide Flange - W14x90 Column",
            CategoryId::Column,
            [0.36, 0.36, 3.2],
            420.0,
            "2-HR",
            &[("Steel", "ASTM A992"), ("Weight", "134 kg/m")],
        ),
        (
            302,
            "W-Wide Flange - W18x50 Beam",
            CategoryId::Beam,
            [6.0, 0.20, 0.46],
            360.0,
            "2-HR",
            &[("Steel", "ASTM A992"), ("Weight", "74 kg/m")],
        ),
        (
            401,
            "Single-Flush Door - 915x2134mm",
            CategoryId::Door,
            [0.915, 0.15, 2.134],
            680.0,
            "45-MIN",
            &[("Hardware", "Latchset"), ("Frame", "Hollow Metal")],
        ),
        (
            402,
            "Fixed Glazed Window - 1800x1500mm",
            CategoryId::Window,
            [1.80, 0.20, 1.50],
            920.0,
            "N/A",
            &[("Glazing", "Double Low-E"), ("U-Value", "1.4 W/m2K")],
        ),
        (
            501,
            "Chilled Water Pipe - DN150",
            CategoryId::Pipe,
            [6.0, 0.15, 0.15],
            145.0,
            "N/A",
            &[("System", "Hydronic CHW"), ("Schedule", "Sch 40")],
        ),
        (
            502,
            "Rectangular Supply Duct - 450x300mm",
            CategoryId::Duct,
            [6.0, 0.45, 0.30],
            190.0,
            "N/A",
            &[("System", "Supply Air"), ("Gauge", "22 GA")],
        ),
        (
            601,
            "Standing Seam Metal Roof - 200mm",
            CategoryId::Roof,
            [10.0, 8.0, 0.20],
            195.0,
            "1-HR",
            &[("Assembly", "B3010"), ("R-Value", "R-38")],
        ),
    ];

    let existing_types: BTreeSet<u32> = writer.types.iter().map(|t| t.id).collect();
    for (id, name, cat, dims, cost, fire, params) in defaults {
        if !existing_types.contains(&id) {
            writer.add_type(TypeSpec { id, category: cat });
        }
        let mut param_map = BTreeMap::new();
        for (k, v) in params {
            param_map.insert((*k).to_string(), (*v).to_string());
        }
        catalog.families.insert(
            id,
            StudioFamilyType {
                id,
                name: name.to_string(),
                category: canonical_category_name(cat).to_string(),
                default_dims_m: dims,
                unit_cost_usd: cost,
                cost_unit: cost_unit_for_category(cat).to_string(),
                fire_rating: fire.to_string(),
                parameters: param_map,
            },
        );
    }

    for el in &writer.elements {
        if el.placed && is_3d_model_category(el.category) {
            let z_m = ft_to_m(el.bbox.min[2]);
            catalog.element_meta.insert(
                el.id,
                StudioElementMetadata {
                    type_id: Some(default_type_id_for_category(el.category)),
                    mark: default_mark_for_element(el.category, el.id),
                    level_name: default_level_for_z(z_m),
                    comments: String::new(),
                    unit_cost_override_usd: None,
                    yaw_rad: None,
                    host_wall_id: None,
                },
            );
        }
    }

    catalog
}

fn validate_clean_text(field: &str, raw: &str, max_len: usize, allow_empty: bool) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if !allow_empty && trimmed.is_empty() {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not be empty")));
    }
    if trimmed.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} exceeds max length of {max_len} bytes")));
    }
    if trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_dims(dims: [f64; 3]) -> Result<[f64; 3], (StatusCode, String)> {
    for (axis, d) in dims.iter().enumerate() {
        if !d.is_finite() || *d < MIN_DIM_M || *d > MAX_DIM_M {
            return Err((StatusCode::BAD_REQUEST, format!("default_dims_m[{axis}] must be finite within {MIN_DIM_M}..={MAX_DIM_M} m")));
        }
    }
    Ok(dims)
}

fn validate_unit_cost(cost: f64) -> Result<f64, (StatusCode, String)> {
    if !cost.is_finite() || !(0.0..=MAX_UNIT_COST_USD).contains(&cost) {
        return Err((StatusCode::BAD_REQUEST, format!("unit_cost_usd must be finite within 0..={MAX_UNIT_COST_USD}")));
    }
    Ok(cost)
}

fn validate_family_params(raw: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>, (StatusCode, String)> {
    if raw.len() > MAX_FAMILY_PARAMS {
        return Err((StatusCode::BAD_REQUEST, format!("parameters exceeds max count of {MAX_FAMILY_PARAMS}")));
    }
    let mut out = BTreeMap::new();
    for (k, v) in raw {
        let ck = validate_clean_text("parameter key", k, MAX_FAMILY_PARAM_KEY_LEN, false)?;
        let cv = validate_clean_text("parameter value", v, MAX_FAMILY_PARAM_VAL_LEN, true)?;
        out.insert(ck, cv);
    }
    Ok(out)
}

pub(crate) fn build_schedule_response(writer: &RvtWriter, catalog: &StudioCatalog) -> StudioScheduleResponse {
    let mut rows = Vec::new();
    let mut subtotals_map: BTreeMap<String, ScheduleCategorySubtotal> = BTreeMap::new();
    let mut total_area_m2 = 0.0;
    let mut total_volume_m3 = 0.0;
    let mut grand_total_cost_usd = 0.0;

    for el in &writer.elements {
        if !el.placed || !is_3d_model_category(el.category) || el.category == CategoryId::Room {
            continue;
        }
        let min_x = ft_to_m(el.bbox.min[0]);
        let min_y = ft_to_m(el.bbox.min[1]);
        let min_z = ft_to_m(el.bbox.min[2]);
        let dx = (ft_to_m(el.bbox.max[0]) - min_x).abs();
        let dy = (ft_to_m(el.bbox.max[1]) - min_y).abs();
        let dz = (ft_to_m(el.bbox.max[2]) - min_z).abs();
        let (quantity, unit, area_m2, volume_m3) = compute_element_quantity(el.category, dx, dy, dz);

        let meta = catalog.element_meta.get(&el.id);
        let type_id = meta.and_then(|m| m.type_id).or_else(|| Some(default_type_id_for_category(el.category)));
        let fam = type_id.and_then(|tid| catalog.families.get(&tid));
        let type_name = fam.map(|f| f.name.clone()).unwrap_or_else(|| format!("Standard {}", canonical_category_name(el.category)));
        let unit_cost_usd = meta.and_then(|m| m.unit_cost_override_usd).or_else(|| fam.map(|f| f.unit_cost_usd)).unwrap_or(150.0);
        let total_cost_usd = (quantity * unit_cost_usd * 100.0).round() / 100.0;
        let mark = meta.map(|m| m.mark.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| default_mark_for_element(el.category, el.id));
        let level_name = meta.map(|m| m.level_name.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| default_level_for_z(min_z));
        let comments = meta.map(|m| m.comments.clone()).unwrap_or_default();
        let category = canonical_category_name(el.category).to_string();
        let workset = workset_for_category(el.category).to_string();

        total_area_m2 += area_m2;
        total_volume_m3 += volume_m3;
        grand_total_cost_usd += total_cost_usd;

        let sub = subtotals_map.entry(category.clone()).or_insert_with(|| ScheduleCategorySubtotal {
            category: category.clone(),
            count: 0,
            total_area_m2: 0.0,
            total_volume_m3: 0.0,
            total_cost_usd: 0.0,
        });
        sub.count += 1;
        sub.total_area_m2 += area_m2;
        sub.total_volume_m3 += volume_m3;
        sub.total_cost_usd += total_cost_usd;

        rows.push(StudioScheduleRow {
            element_id: el.id,
            mark,
            category,
            workset,
            type_id,
            type_name,
            level_name,
            length_m: (dx * 1000.0).round() / 1000.0,
            width_m: (dy * 1000.0).round() / 1000.0,
            height_m: (dz * 1000.0).round() / 1000.0,
            area_m2: (area_m2 * 1000.0).round() / 1000.0,
            volume_m3: (volume_m3 * 1000.0).round() / 1000.0,
            quantity: (quantity * 1000.0).round() / 1000.0,
            unit: unit.to_string(),
            unit_cost_usd: (unit_cost_usd * 100.0).round() / 100.0,
            total_cost_usd,
            comments,
        });
    }

    rows.sort_by(|a, b| a.category.cmp(&b.category).then_with(|| a.element_id.cmp(&b.element_id)));
    let category_subtotals = subtotals_map
        .into_values()
        .map(|mut s| {
            s.total_area_m2 = (s.total_area_m2 * 1000.0).round() / 1000.0;
            s.total_volume_m3 = (s.total_volume_m3 * 1000.0).round() / 1000.0;
            s.total_cost_usd = (s.total_cost_usd * 100.0).round() / 100.0;
            s
        })
        .collect();

    StudioScheduleResponse {
        project_name: writer.info.last_save_path.clone(),
        total_elements: rows.len(),
        total_area_m2: (total_area_m2 * 1000.0).round() / 1000.0,
        total_volume_m3: (total_volume_m3 * 1000.0).round() / 1000.0,
        grand_total_cost_usd: (grand_total_cost_usd * 100.0).round() / 100.0,
        rows,
        category_subtotals,
    }
}

pub(crate) fn resolve_element_display_meta(
    cat: &StudioCatalog,
    el: &revcraft_rvt_writer::ElementSpec,
) -> (String, Option<u32>, String, String, String) {
    let z_m = ft_to_m(el.bbox.min[2]);
    let meta = cat.element_meta.get(&el.id);
    let type_id = meta.and_then(|m| m.type_id).or_else(|| Some(default_type_id_for_category(el.category)));
    let type_name = type_id
        .and_then(|tid| cat.families.get(&tid))
        .map(|f| f.name.clone())
        .unwrap_or_else(|| format!("Standard {}", canonical_category_name(el.category)));
    let mark = meta.map(|m| m.mark.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| default_mark_for_element(el.category, el.id));
    let level_name = meta.map(|m| m.level_name.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| default_level_for_z(z_m));
    let comments = meta.map(|m| m.comments.clone()).unwrap_or_default();
    (mark, type_id, type_name, level_name, comments)
}

pub(crate) fn escape_csv_text(raw: &str) -> String {
    let safe = match raw.chars().next() {
        Some('=' | '+' | '-' | '@' | '\t' | '\r') => format!("'{raw}"),
        _ => raw.to_string(),
    };
    if safe.contains([',', '"', '\n', '\r']) { format!("\"{}\"", safe.replace('"', "\"\"")) } else { safe }
}

pub(crate) fn export_schedule_csv(resp: &StudioScheduleResponse) -> String {
    let mut out = String::from(
        "ElementId,Mark,Category,Workset,TypeId,FamilyType,Level,LengthM,WidthM,HeightM,AreaM2,VolumeM3,Quantity,Unit,UnitCostUSD,TotalCostUSD,Comments\r\n",
    );
    for r in &resp.rows {
        let tid = r.type_id.map(|v| v.to_string()).unwrap_or_default();
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{},{:.2},{:.2},{}\r\n",
            r.element_id,
            escape_csv_text(&r.mark),
            escape_csv_text(&r.category),
            escape_csv_text(&r.workset),
            tid,
            escape_csv_text(&r.type_name),
            escape_csv_text(&r.level_name),
            r.length_m,
            r.width_m,
            r.height_m,
            r.area_m2,
            r.volume_m3,
            r.quantity,
            escape_csv_text(&r.unit),
            r.unit_cost_usd,
            r.total_cost_usd,
            escape_csv_text(&r.comments),
        ));
    }
    out
}

pub(crate) fn pdf_escape_ascii(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in s.chars().take(max_chars) {
        let ascii = if ch.is_ascii() && !ch.is_ascii_control() { ch } else { '?' };
        match ascii {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c => out.push(c),
        }
    }
    out
}

/// Generates a clean, standards-compliant pure-Rust PDF 1.4 BIM Schedule & 5D QTO Sheet
/// (US Letter Landscape 792 x 612 pt, multi-page, zero external dependencies).
pub(crate) fn export_schedule_pdf(resp: &StudioScheduleResponse) -> Vec<u8> {
    let rows_per_page = 28usize;
    let total_pages = resp.rows.len().div_ceil(rows_per_page).max(1);
    let mut page_streams: Vec<String> = Vec::with_capacity(total_pages);

    for page_idx in 0..total_pages {
        let mut s = String::new();
        // Title banner
        s.push_str("0.06 0.09 0.16 rg 36 556 720 30 re f\n");
        s.push_str("1 1 1 rg BT /F2 12 Tf 46 567 Td (REVCRAFT STUDIO - BIM SCHEDULE & 5D QTO SHEET) Tj ET\n");
        let meta_line = format!(
            "Project: {}  |  Elements: {}  |  Area: {:.2} m2  |  Vol: {:.2} m3  |  5D Total: ${:.2}  |  Page {}/{}",
            resp.project_name,
            resp.total_elements,
            resp.total_area_m2,
            resp.total_volume_m3,
            resp.grand_total_cost_usd,
            page_idx + 1,
            total_pages
        );
        s.push_str(&format!("0.15 0.18 0.24 rg BT /F1 8.5 Tf 36 540 Td ({}) Tj ET\n", pdf_escape_ascii(&meta_line, 128)));

        // Table header bar
        s.push_str("0.88 0.91 0.95 rg 36 516 720 18 re f\n");
        s.push_str("0.08 0.10 0.14 rg BT /F2 8 Tf 40 522 Td (ID) Tj 42 0 Td (Mark) Tj 52 0 Td (Category) Tj 66 0 Td (Family Type) Tj 176 0 Td (Level) Tj 54 0 Td (Dims LxWxH m) Tj 86 0 Td (Qty) Tj 56 0 Td (Unit $) Tj 60 0 Td (Total $) Tj 66 0 Td (Comments) Tj ET\n");

        let start = page_idx * rows_per_page;
        let end = (start + rows_per_page).min(resp.rows.len());
        let mut y = 502.0f64;
        for (idx, r) in resp.rows[start..end].iter().enumerate() {
            if idx % 2 == 1 {
                s.push_str(&format!("0.96 0.97 0.99 rg 36 {:.1} 720 15 re f\n", y - 3.5));
            }
            let dims = format!("{:.2}x{:.2}x{:.2}", r.length_m, r.width_m, r.height_m);
            let qty = format!("{:.2} {}", r.quantity, r.unit);
            let ucost = format!("${:.2}", r.unit_cost_usd);
            let tcost = format!("${:.2}", r.total_cost_usd);
            s.push_str(&format!(
                "0.10 0.12 0.16 rg BT /F1 7.5 Tf 40 {:.1} Td ({}) Tj 42 0 Td ({}) Tj 52 0 Td ({}) Tj 66 0 Td ({}) Tj 176 0 Td ({}) Tj 54 0 Td ({}) Tj 86 0 Td ({}) Tj 56 0 Td ({}) Tj 60 0 Td ({}) Tj 66 0 Td ({}) Tj ET\n",
                y,
                r.element_id,
                pdf_escape_ascii(&r.mark, 10),
                pdf_escape_ascii(&r.category, 12),
                pdf_escape_ascii(&r.type_name, 34),
                pdf_escape_ascii(&r.level_name, 10),
                pdf_escape_ascii(&dims, 18),
                pdf_escape_ascii(&qty, 12),
                pdf_escape_ascii(&ucost, 12),
                pdf_escape_ascii(&tcost, 13),
                pdf_escape_ascii(&r.comments, 12),
            ));
            y -= 15.0;
        }

        // Grand total footer on final page
        if page_idx + 1 == total_pages {
            let fy = (y - 8.0).max(46.0);
            s.push_str(&format!("0.85 0.93 0.98 rg 36 {:.1} 720 18 re f\n", fy - 4.0));
            let footer = format!(
                "GRAND TOTAL: {} elements  |  Area {:.2} m2  |  Volume {:.2} m3  |  Estimated 5D Cost ${:.2}",
                resp.total_elements, resp.total_area_m2, resp.total_volume_m3, resp.grand_total_cost_usd
            );
            s.push_str(&format!("0.05 0.15 0.25 rg BT /F2 8.5 Tf 42 {:.1} Td ({}) Tj ET\n", fy + 1.5, pdf_escape_ascii(&footer, 120)));
        }

        page_streams.push(s);
    }

    // Assemble valid PDF 1.4 objects:
    // 1 = Catalog, 2 = Pages, 3 = Font F1 (Helvetica), 4 = Font F2 (Helvetica-Bold),
    // then pairs (5 + 2*i = Page, 6 + 2*i = Content stream)
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<usize> = vec![0]; // obj 0 free entry

    let push_obj = |buf: &mut Vec<u8>, offs: &mut Vec<usize>, id: usize, body: &str| {
        offs.push(buf.len());
        buf.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
    };

    let page_kids: Vec<String> = (0..total_pages).map(|i| format!("{} 0 R", 5 + 2 * i)).collect();
    push_obj(&mut pdf, &mut offsets, 1, "<< /Type /Catalog /Pages 2 0 R >>");
    push_obj(&mut pdf, &mut offsets, 2, &format!("<< /Type /Pages /Kids [{}] /Count {} >>", page_kids.join(" "), total_pages));
    push_obj(&mut pdf, &mut offsets, 3, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    push_obj(&mut pdf, &mut offsets, 4, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>");

    for (i, stream) in page_streams.iter().enumerate() {
        let page_id = 5 + 2 * i;
        let content_id = 6 + 2 * i;
        push_obj(
            &mut pdf,
            &mut offsets,
            page_id,
            &format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 792 612] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {content_id} 0 R >>"
            ),
        );
        push_obj(&mut pdf, &mut offsets, content_id, &format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()));
    }

    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes());
    for off in offsets.iter().skip(1) {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n", offsets.len()).as_bytes());
    pdf
}

pub(crate) fn list_studio_families_inner(state: &StudioState) -> Result<Vec<StudioFamilyTypeDto>, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let mut counts: BTreeMap<u32, usize> = BTreeMap::new();
    for el in &w.elements {
        if el.placed && is_3d_model_category(el.category) {
            let tid = cat.element_meta.get(&el.id).and_then(|m| m.type_id).unwrap_or_else(|| default_type_id_for_category(el.category));
            *counts.entry(tid).or_insert(0) += 1;
        }
    }
    let out = cat
        .families
        .values()
        .cloned()
        .map(|f| StudioFamilyTypeDto { instance_count: *counts.get(&f.id).unwrap_or(&0), family: f })
        .collect();
    Ok(out)
}

pub(crate) async fn list_studio_families(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<StudioFamilyTypeDto>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_studio_families_inner(&state)?))
}

pub(crate) fn create_studio_family_inner(
    state: &StudioState,
    actor: &str,
    req: CreateFamilyTypeRequest,
) -> Result<StudioFamilyTypeDto, (StatusCode, String)> {
    let name = validate_clean_text("name", &req.name, MAX_FAMILY_NAME_LEN, false)?;
    let category = parse_category(&req.category)?;
    let default_dims_m = validate_dims(req.default_dims_m)?;
    let unit_cost_usd = validate_unit_cost(req.unit_cost_usd)?;
    let fire_rating = validate_clean_text("fire_rating", &req.fire_rating, MAX_META_MARK_LEN, true)?;
    let parameters = validate_family_params(&req.parameters)?;

    ensure_workset_not_locked_by_other(state, actor, workset_for_category(category))?;
    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.families.len() >= MAX_STUDIO_FAMILIES {
        return Err((StatusCode::CONFLICT, format!("family type catalog limit ({MAX_STUDIO_FAMILIES}) reached")));
    }
    let max_existing = w.types.iter().map(|t| t.id).max().unwrap_or(699).max(cat.next_family_id.saturating_sub(1));
    let new_id = max_existing.saturating_add(1).max(700);
    cat.next_family_id = new_id.saturating_add(1);

    w.add_type(TypeSpec { id: new_id, category });
    let fam = StudioFamilyType {
        id: new_id,
        name,
        category: canonical_category_name(category).to_string(),
        default_dims_m,
        unit_cost_usd,
        cost_unit: cost_unit_for_category(category).to_string(),
        fire_rating,
        parameters,
    };
    cat.families.insert(new_id, fam.clone());
    drop(cat);
    drop(w);

    state.emit_studio_event("family_updated", actor, None, Some(format!("type-{new_id}")));
    Ok(StudioFamilyTypeDto { family: fam, instance_count: 0 })
}

pub(crate) async fn create_studio_family(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateFamilyTypeRequest>,
) -> Result<(StatusCode, Json<StudioFamilyTypeDto>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    Ok((StatusCode::CREATED, Json(create_studio_family_inner(&state, &principal.user, req)?)))
}

pub(crate) async fn update_studio_family(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(type_id): Path<u32>,
    Json(req): Json<UpdateFamilyTypeRequest>,
) -> Result<Json<StudioFamilyTypeDto>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(update_studio_family_inner(&state, &principal.user, type_id, req)?))
}

pub(crate) fn update_studio_family_inner(
    state: &StudioState,
    actor: &str,
    type_id: u32,
    req: UpdateFamilyTypeRequest,
) -> Result<StudioFamilyTypeDto, (StatusCode, String)> {
    // Pre-validate payload fields before taking write locks
    let new_name = match &req.name {
        Some(n) => Some(validate_clean_text("name", n, MAX_FAMILY_NAME_LEN, false)?),
        None => None,
    };
    let new_dims = match req.default_dims_m {
        Some(d) => Some(validate_dims(d)?),
        None => None,
    };
    let new_cost = match req.unit_cost_usd {
        Some(c) => Some(validate_unit_cost(c)?),
        None => None,
    };
    let new_fire = match &req.fire_rating {
        Some(f) => Some(validate_clean_text("fire_rating", f, MAX_META_MARK_LEN, true)?),
        None => None,
    };
    let new_params = match &req.parameters {
        Some(p) => Some(validate_family_params(p)?),
        None => None,
    };

    // Check discipline workset lease outside write locks (synchronous SQLite).
    let target_ws = {
        let cat_ro = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let existing_fam =
            cat_ro.families.get(&type_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("family type {type_id} not found")))?;
        workset_for_category(parse_category(&existing_fam.category)?)
    };
    ensure_workset_not_locked_by_other(state, actor, target_ws)?;

    // Strict lock order: writer -> history -> catalog
    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let existing_fam = cat.families.get(&type_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("family type {type_id} not found")))?;
    let cat_id = parse_category(&existing_fam.category)?;
    if workset_for_category(cat_id) != target_ws {
        return Err((StatusCode::CONFLICT, "family category changed concurrently; retry request".to_string()));
    }
    let candidate_dims = new_dims.unwrap_or(existing_fam.default_dims_m);
    if req.apply_to_instances {
        for el in &w.elements {
            if !el.placed || !is_3d_model_category(el.category) {
                continue;
            }
            let assigned =
                cat.element_meta.get(&el.id).and_then(|m| m.type_id).unwrap_or_else(|| default_type_id_for_category(el.category));
            if assigned == type_id {
                let min_m = [ft_to_m(el.bbox.min[0]), ft_to_m(el.bbox.min[1]), ft_to_m(el.bbox.min[2])];
                validate_coord("max_x_m", min_m[0] + candidate_dims[0])?;
                validate_coord("max_y_m", min_m[1] + candidate_dims[1])?;
                validate_coord("max_z_m", min_m[2] + candidate_dims[2])?;
            }
        }
    }

    let fam = cat.families.get_mut(&type_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("family type {type_id} not found")))?;
    if let Some(n) = new_name {
        fam.name = n;
    }
    if let Some(d) = new_dims {
        fam.default_dims_m = d;
    }
    if let Some(c) = new_cost {
        fam.unit_cost_usd = c;
    }
    if let Some(f) = new_fire {
        fam.fire_rating = f;
    }
    if let Some(p) = new_params {
        fam.parameters = p;
    }
    let updated_fam = fam.clone();

    let mut instance_count = 0usize;
    let mut batch_changes = Vec::new();
    let dims_to_apply = if req.apply_to_instances { Some(updated_fam.default_dims_m) } else { None };
    for el in &mut w.elements {
        if !el.placed || !is_3d_model_category(el.category) {
            continue;
        }
        let assigned = cat.element_meta.get(&el.id).and_then(|m| m.type_id).unwrap_or_else(|| default_type_id_for_category(el.category));
        if assigned == type_id {
            instance_count += 1;
            if let Some([dx, dy, dz]) = dims_to_apply {
                let before = el.clone();
                let min_m = [ft_to_m(el.bbox.min[0]), ft_to_m(el.bbox.min[1]), ft_to_m(el.bbox.min[2])];
                let max_m = [min_m[0] + dx, min_m[1] + dy, min_m[2] + dz];
                el.bbox = FeetBox {
                    min: [m_to_ft(min_m[0]), m_to_ft(min_m[1]), m_to_ft(min_m[2])],
                    max: [m_to_ft(max_m[0]), m_to_ft(max_m[1]), m_to_ft(max_m[2])],
                };
                batch_changes.push((before, el.clone()));
            }
        }
    }
    if !batch_changes.is_empty() {
        h.push_undo(StudioCommand::BatchUpdated { changes: batch_changes, transform_changes: Vec::new() });
    }

    drop(cat);
    drop(h);
    drop(w);

    state.emit_studio_event("family_updated", actor, None, Some(format!("type-{type_id}")));
    Ok(StudioFamilyTypeDto { family: updated_fam, instance_count })
}

pub(crate) async fn update_studio_element_meta(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
    Json(req): Json<UpdateElementMetaRequest>,
) -> Result<Json<StudioElementMetadata>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(update_studio_element_meta_inner(&state, &principal.user, id, req)?))
}

/// Pre-validates an element metadata update (text/cost bounds, family type existence & category match,
/// workset lease, and `apply_type_dims` coordinate bounds) without mutating state so composite
/// geometry+metadata operations can fail atomically before committing geometry.
pub(crate) fn prevalidate_studio_element_meta(
    state: &StudioState,
    actor: &str,
    id: u32,
    req: &UpdateElementMetaRequest,
) -> Result<(), (StatusCode, String)> {
    if let Some(m) = &req.mark {
        let _ = validate_clean_text("mark", m, MAX_META_MARK_LEN, false)?;
    }
    if let Some(l) = &req.level_name {
        let _ = validate_clean_text("level_name", l, MAX_META_LEVEL_LEN, false)?;
    }
    if let Some(c) = &req.comments {
        let _ = validate_clean_text("comments", c, MAX_META_COMMENTS_LEN, true)?;
    }
    if let Some(Some(cost)) = req.unit_cost_override_usd {
        validate_unit_cost(cost)?;
    }
    let (el_cat, el_min_m) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let el = w
            .elements
            .iter()
            .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("element {id} not found")))?;
        (el.category, [ft_to_m(el.bbox.min[0]), ft_to_m(el.bbox.min[1]), ft_to_m(el.bbox.min[2])])
    };
    ensure_workset_not_locked_by_other(state, actor, workset_for_category(el_cat))?;

    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let mut apply_dims: Option<[f64; 3]> = None;
    if let Some(tid) = req.type_id {
        let fam = cat.families.get(&tid).ok_or_else(|| (StatusCode::NOT_FOUND, format!("family type {tid} not found")))?;
        if fam.category != canonical_category_name(el_cat) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("family type {tid} ({}) does not match element category {}", fam.category, canonical_category_name(el_cat)),
            ));
        }
        if req.apply_type_dims {
            apply_dims = Some(fam.default_dims_m);
        }
    } else if req.apply_type_dims {
        let current_tid = cat.element_meta.get(&id).and_then(|m| m.type_id).unwrap_or_else(|| default_type_id_for_category(el_cat));
        if let Some(fam) = cat.families.get(&current_tid) {
            apply_dims = Some(fam.default_dims_m);
        }
    }
    if let Some([dx, dy, dz]) = apply_dims {
        validate_coord("max_x_m", el_min_m[0] + dx)?;
        validate_coord("max_y_m", el_min_m[1] + dy)?;
        validate_coord("max_z_m", el_min_m[2] + dz)?;
    }
    Ok(())
}

pub(crate) fn update_studio_element_meta_inner(
    state: &StudioState,
    actor: &str,
    id: u32,
    req: UpdateElementMetaRequest,
) -> Result<StudioElementMetadata, (StatusCode, String)> {
    let clean_mark = match &req.mark {
        Some(m) => Some(validate_clean_text("mark", m, MAX_META_MARK_LEN, false)?),
        None => None,
    };
    let clean_level = match &req.level_name {
        Some(l) => Some(validate_clean_text("level_name", l, MAX_META_LEVEL_LEN, false)?),
        None => None,
    };
    let clean_comments = match &req.comments {
        Some(c) => Some(validate_clean_text("comments", c, MAX_META_COMMENTS_LEN, true)?),
        None => None,
    };
    if let Some(Some(cost)) = req.unit_cost_override_usd {
        validate_unit_cost(cost)?;
    }

    // Perform synchronous SQLite workset-lease check outside write locks.
    let target_ws = {
        let w_ro = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let el = w_ro
            .elements
            .iter()
            .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("element {id} not found")))?;
        workset_for_category(el.category)
    };
    ensure_workset_not_locked_by_other(state, actor, target_ws)?;

    // Strict lock order: writer -> history -> catalog
    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let el = w
        .elements
        .iter_mut()
        .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("element {id} not found")))?;
    if workset_for_category(el.category) != target_ws {
        return Err((StatusCode::CONFLICT, "element category changed concurrently; retry request".to_string()));
    }

    let mut apply_dims: Option<[f64; 3]> = None;
    if let Some(tid) = req.type_id {
        let fam = cat.families.get(&tid).ok_or_else(|| (StatusCode::NOT_FOUND, format!("family type {tid} not found")))?;
        if fam.category != canonical_category_name(el.category) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("family type {tid} ({}) does not match element category {}", fam.category, canonical_category_name(el.category)),
            ));
        }
        if req.apply_type_dims {
            apply_dims = Some(fam.default_dims_m);
        }
    } else if req.apply_type_dims {
        let current_tid = cat.element_meta.get(&id).and_then(|m| m.type_id).unwrap_or_else(|| default_type_id_for_category(el.category));
        if let Some(fam) = cat.families.get(&current_tid) {
            apply_dims = Some(fam.default_dims_m);
        }
    }

    let new_bbox_opt = if let Some([dx, dy, dz]) = apply_dims {
        let min_m = [ft_to_m(el.bbox.min[0]), ft_to_m(el.bbox.min[1]), ft_to_m(el.bbox.min[2])];
        let max_m = [min_m[0] + dx, min_m[1] + dy, min_m[2] + dz];
        validate_coord("max_x_m", max_m[0])?;
        validate_coord("max_y_m", max_m[1])?;
        validate_coord("max_z_m", max_m[2])?;
        Some(FeetBox {
            min: [m_to_ft(min_m[0]), m_to_ft(min_m[1]), m_to_ft(min_m[2])],
            max: [m_to_ft(max_m[0]), m_to_ft(max_m[1]), m_to_ft(max_m[2])],
        })
    } else {
        None
    };

    let z_m = ft_to_m(el.bbox.min[2]);
    let entry = cat.element_meta.entry(id).or_insert_with(|| StudioElementMetadata {
        type_id: Some(default_type_id_for_category(el.category)),
        mark: default_mark_for_element(el.category, id),
        level_name: default_level_for_z(z_m),
        comments: String::new(),
        unit_cost_override_usd: None,
        yaw_rad: None,
        host_wall_id: None,
    });
    if let Some(tid) = req.type_id {
        entry.type_id = Some(tid);
    }
    if let Some(m) = clean_mark {
        entry.mark = m;
    }
    if let Some(l) = clean_level {
        entry.level_name = l;
    }
    if let Some(c) = clean_comments {
        entry.comments = c;
    }
    if let Some(ov) = req.unit_cost_override_usd {
        entry.unit_cost_override_usd = ov;
    }
    let updated_meta = entry.clone();

    if let Some(new_box) = new_bbox_opt {
        let before = el.clone();
        el.bbox = new_box;
        let after = el.clone();
        let before_transform = w.element_transforms.iter().find(|r| r.element_id == id).cloned();
        let after_transform = before_transform.as_ref().map(|prev| {
            let mut next = prev.clone();
            next.bbox_min_m = [ft_to_m(new_box.min[0]), ft_to_m(new_box.min[1]), ft_to_m(new_box.min[2])];
            next.bbox_max_m = [ft_to_m(new_box.max[0]), ft_to_m(new_box.max[1]), ft_to_m(new_box.max[2])];
            w.add_element_transform(next.clone());
            next
        });
        h.push_undo(StudioCommand::Updated {
            before,
            after,
            before_yaw: updated_meta.yaw_rad,
            after_yaw: updated_meta.yaw_rad,
            before_transform,
            after_transform,
        });
    }

    drop(cat);
    drop(h);
    drop(w);

    state.emit_studio_event("element_updated", actor, Some(id), Some("meta".to_string()));
    Ok(updated_meta)
}

pub(crate) fn get_studio_schedule_qto_inner(state: &StudioState) -> Result<StudioScheduleResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(build_schedule_response(&w, &cat))
}

pub(crate) async fn get_studio_schedule_qto(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioScheduleResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_schedule_qto_inner(&state)?))
}

pub(crate) async fn export_studio_schedule_csv(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        build_schedule_response(&w, &cat)
    };
    let csv = export_schedule_csv(&resp);
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"revcraft-schedule-qto.csv\""),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        csv,
    )
        .into_response())
}

pub(crate) async fn export_studio_schedule_pdf(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        build_schedule_response(&w, &cat)
    };
    let pdf = export_schedule_pdf(&resp);
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/pdf"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"revcraft-schedule-qto.pdf\""),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        pdf,
    )
        .into_response())
}
